// 데몬 전역 상태: 클라이언트 목록, 종료 신호, 시작 시각
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use hfc_proto::frame::Frame;
use tokio::sync::{mpsc, watch};

use hfc_proto::rpc::RpcMessage;

use crate::paths::HfcPaths;
use crate::session::{SessionManager, SessionSignal};
use crate::status::{RuleSet, StatusTable};
use crate::status_engine::Dirty;
use crate::fs::{FileIndex, Watchers};
use crate::store::Store;
use crate::workspace::Workspaces;

/// 연결된 클라이언트 하나에 대한 핸들.
#[derive(Clone)]
pub struct ClientHandle {
    pub id: u64,
    pub kind: String,
    pub term_program: Option<String>,
    pub tx: mpsc::Sender<Frame>,
}

pub struct DaemonState {
    pub paths: HfcPaths,
    pub started: Instant,
    pub sessions: SessionManager,
    pub store: Store,
    pub status: StatusTable,
    pub dirty: Dirty,
    pub rules: Mutex<Vec<RuleSet>>,
    pub file_index: FileIndex,
    pub lsp: crate::lsp::LspManager,
    pub services: std::sync::Arc<crate::services::Services>,
    pub watchers: Watchers,
    pub serve: std::sync::Arc<crate::serve::Serve>,
    pub fs_events: mpsc::UnboundedSender<(std::path::PathBuf, std::path::PathBuf)>,
    /// client_id → (보고 있는 세션, 앱이 활성 상태인지)
    focus: Mutex<HashMap<u64, (Option<u64>, bool)>>,
    shutdown: watch::Sender<bool>,
    /// 종료 중이면 세션 종료를 "exited"로 기록하지 않는다 (다음 실행에서 재개 후보로 남긴다)
    pub shutting_down: std::sync::atomic::AtomicBool,
    next_client_id: AtomicU64,
    clients: Mutex<HashMap<u64, ClientHandle>>,
}

impl DaemonState {
    pub fn new(
        paths: HfcPaths,
        store: Store,
        signals: mpsc::UnboundedSender<SessionSignal>,
        fs_events: mpsc::UnboundedSender<(std::path::PathBuf, std::path::PathBuf)>,
    ) -> Self {
        let sock = paths.socket().to_string_lossy().into_owned();
        DaemonState {
            sessions: SessionManager::new(sock, signals),
            rules: Mutex::new(crate::status::load_rules(&paths)),
            store,
            status: StatusTable::default(),
            file_index: FileIndex::default(),
            lsp: crate::lsp::LspManager::default(),
            services: std::sync::Arc::new(crate::services::Services::default()),
            watchers: Watchers::default(),
            serve: std::sync::Arc::new(crate::serve::Serve::load(paths.home())),
            fs_events,
            dirty: Dirty::default(),
            focus: Mutex::new(HashMap::new()),
            paths,
            started: Instant::now(),
            shutdown: watch::channel(false).0,
            shutting_down: std::sync::atomic::AtomicBool::new(false),
            next_client_id: AtomicU64::new(1),
            clients: Mutex::new(HashMap::new()),
        }
    }

    /// 종료를 요청한다. 이미 기다리는 쪽과 나중에 기다리는 쪽 모두 깨어난다.
    pub fn trigger_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    pub async fn wait_shutdown(&self) {
        let mut rx = self.shutdown.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }

    pub fn next_client_id(&self) -> u64 {
        self.next_client_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn register_client(&self, handle: ClientHandle) {
        self.clients.lock().unwrap().insert(handle.id, handle);
    }

    pub fn remove_client(&self, id: u64) {
        self.clients.lock().unwrap().remove(&id);
        self.focus.lock().unwrap().remove(&id);
    }

    pub fn set_focus(&self, client_id: u64, session: Option<u64>, app_active: bool) {
        self.focus.lock().unwrap().insert(client_id, (session, app_active));
    }

    /// 활성 상태인 클라이언트가 이 세션을 보고 있는지
    pub fn is_watched(&self, session_id: u64) -> bool {
        self.focus.lock().unwrap().values().any(|(s, active)| *active && *s == Some(session_id))
    }

    pub fn client_count(&self) -> usize {
        self.clients.lock().unwrap().len()
    }

    pub fn clients(&self) -> Vec<ClientHandle> {
        self.clients.lock().unwrap().values().cloned().collect()
    }

    /// 모든 클라이언트에 알림을 보낸다. 큐가 가득 찬 클라이언트는 건너뛴다.
    pub fn broadcast(&self, method: &str, params: serde_json::Value) {
        let frame = Frame::rpc(RpcMessage::notification(method, params).to_bytes());
        for c in self.clients() {
            let _ = c.tx.try_send(frame.clone());
        }
    }

    pub fn workspaces(&self) -> Workspaces<'_> {
        Workspaces { store: &self.store, paths: &self.paths }
    }

    /// 특정 종류의 클라이언트에만 알림을 보낸다. `latest_only`면 가장 최근에 붙은 하나에만.
    pub fn notify_kind(&self, kind: &str, latest_only: bool, method: &str, params: serde_json::Value) -> u32 {
        let frame = Frame::rpc(RpcMessage::notification(method, params).to_bytes());
        let mut targets: Vec<ClientHandle> = self.clients().into_iter().filter(|c| c.kind == kind).collect();
        targets.sort_by_key(|c| c.id);
        if latest_only {
            targets = targets.into_iter().last().into_iter().collect();
        }
        let mut n = 0;
        for c in targets {
            if c.tx.try_send(frame.clone()).is_ok() {
                n += 1;
            }
        }
        n
    }

    pub fn client(&self, id: u64) -> Option<ClientHandle> {
        self.clients.lock().unwrap().get(&id).cloned()
    }
}
