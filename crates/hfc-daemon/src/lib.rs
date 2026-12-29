// hfcd 데몬 본체: 잠금 획득, 소켓 바인딩, 수락 루프 실행
pub mod checkpoint;
pub mod dispatch;
pub mod fs;
pub mod agent_resume;
pub mod agent_procs;
pub mod extensions;
pub mod git;
pub mod gitview;
pub mod isolation;
pub mod lock;
pub mod lsp;
pub mod paths;
pub mod platform;
pub mod repo_config;
pub mod review;
pub mod scheduler;
pub mod serve;
pub mod server;
pub mod services;
pub mod session;
pub mod state;
pub mod status;
pub mod status_engine;
pub mod store;
pub mod usage;
pub mod user_config;
pub mod workspace;

use std::sync::Arc;

use hfc_proto::PROTO_VERSION;
use tracing::info;

pub use lock::LockError;
pub use paths::HfcPaths;
use state::DaemonState;

/// 데몬을 실행하고 종료 신호(daemon.shutdown 또는 SIGTERM/SIGINT)까지 기다린다.
pub async fn run(paths: HfcPaths) -> anyhow::Result<()> {
    std::fs::create_dir_all(paths.home())?;
    #[cfg(unix)]
    std::fs::set_permissions(paths.home(), std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let _lock = lock::DaemonLock::acquire(&paths.lock(), PROTO_VERSION)?;

    // 잠금을 잡았으므로 남아 있는 소켓 파일은 죽은 데몬의 것이다 (bind가 지우고 다시 만든다).
    let sock = paths.socket();
    let listener = hfc_proto::ipc::Listener::bind(&sock)?;
    info!("hfcd listening on {}", sock.display());

    let (sig_tx, sig_rx) = tokio::sync::mpsc::unbounded_channel();
    let store = store::Store::open(&paths.db())?;
    // 지난 실행에서 살아 있던 세션은 "중단됨"으로 (재개 후보), 세션 번호는 이어서 쓴다
    store.mark_running_interrupted()?;
    let next_session_id = store.max_session_id()? + 1;
    let (fs_tx, fs_rx) = tokio::sync::mpsc::unbounded_channel();
    let state = Arc::new(DaemonState::new(paths.clone(), store, sig_tx, fs_tx));
    state.sessions.set_next_id(next_session_id);
    tokio::spawn(dispatch::fs_event_loop(state.clone(), fs_rx));
    tokio::spawn(dispatch::signal_loop(state.clone(), sig_rx));
    tokio::spawn(status_engine::run(state.clone()));
    tokio::spawn(scheduler::run(state.clone()));
    tokio::spawn(workspace::branch_watch_loop(state.clone()));
    let accept = tokio::spawn(server::accept_loop(listener, state.clone()));
    tokio::spawn(serve::run(state.clone()));

    let st = state.clone();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
            tokio::select! {
                _ = term.recv() => {},
                _ = tokio::signal::ctrl_c() => {},
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        st.trigger_shutdown();
    });

    state.wait_shutdown().await;
    accept.abort();
    state.serve.disconnect_all();
    state.shutting_down.store(true, std::sync::atomic::Ordering::SeqCst);
    state.sessions.kill_all();
    state.lsp.stop_all();
    hfc_proto::ipc::remove(&sock);
    info!("hfcd stopped");
    Ok(())
}
