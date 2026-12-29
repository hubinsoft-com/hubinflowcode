// Tauri 백엔드: hfcd 연결 중계(invoke·Channel·이벤트), 열기 요청 처리, 창 관리
mod clipboard;
mod dragfiles;
mod hosts;
mod voice;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hfc_client::Client;
use hfc_daemon::HfcPaths;
use hfc_proto::types::{OpenParams, OpenWorkspaceEvent};
use serde_json::{Value, json};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::OnceCell;

/// 웹뷰 하나가 구독 중인 PTY 출력 채널
struct Sub {
    id: u64,
    channel: Channel<InvokeResponseBody>,
}

#[derive(Default)]
struct AppState {
    client: OnceCell<Client>,
    /// (컴퓨터, session_id) → 구독자 목록. 데몬에는 세션당 한 번만 attach한다.
    subs: Mutex<HashMap<(String, u64), Vec<Sub>>>,
    /// 연결한 다른 컴퓨터들
    hosts: hosts::Hosts,
    next_sub: AtomicU64,
    /// 프론트엔드가 준비되기 전에 도착한 열기 요청
    pending_open: Mutex<Vec<OpenWorkspaceEvent>>,
    frontend_ready: Mutex<bool>,
    window_seq: AtomicU64,
    voice: voice::Voice,
}

type St = Arc<AppState>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// 데몬 실행에 쓸 hfc CLI 경로: 앱 실행 파일 옆 → PATH 순.
fn find_hfc() -> PathBuf {
    let name = if cfg!(windows) { "hfc.exe" } else { "hfc" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for sub in ["", "../Resources"] {
                let p = dir.join(sub).join(name);
                if p.is_file() {
                    return p;
                }
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&path) {
            let p = d.join(name);
            if p.is_file() {
                return p;
            }
        }
    }
    if cfg!(windows) { PathBuf::from(name) } else { PathBuf::from("/usr/local/bin/hfc") }
}

#[cfg(windows)]
fn spawn_daemon(hfc: &PathBuf, home: &std::path::Path) -> std::io::Result<()> {
    hfc_daemon::platform::spawn_daemon(hfc, home)
}

#[cfg(unix)]
fn spawn_daemon(hfc: &PathBuf, home: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new(hfc);
    cmd.args(["daemon", "run"])
        .env("HFC_HOME", home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            unsafe extern "C" {
                fn setsid() -> i32;
            }
            if setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()?;
    Ok(())
}

/// CREATE_NO_WINDOW: 창이 있는 앱에서 콘솔 프로그램을 실행할 때 검은 창이 깜빡이지 않게 한다
#[cfg(windows)]
pub(crate) const NO_WINDOW: u32 = 0x0800_0000;

/// 콘솔 창 없이 실행하도록 표시한다 (Windows에서만 의미가 있다)
pub(crate) fn quiet(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(NO_WINDOW);
    }
    cmd
}

async fn client(app: &AppHandle) -> Result<Client, String> {
    let st = app.state::<St>().inner().clone();
    let app2 = app.clone();
    st.client
        .get_or_try_init(|| async move {
            // 원격: HFC_REMOTE_COMMAND(전체 명령) 또는 HFC_REMOTE(호스트 → ssh -T host hfc proxy)
            let remote = std::env::var("HFC_REMOTE_COMMAND")
                .ok()
                .filter(|c| !c.trim().is_empty())
                .map(|c| c.split_whitespace().map(str::to_string).collect::<Vec<_>>())
                .or_else(|| std::env::var("HFC_REMOTE").ok().filter(|h| !h.trim().is_empty()).map(|h| vec!["ssh".into(), "-T".into(), h, "hfc".into(), "proxy".into()]));
            if let Some(argv) = remote {
                let c = Client::connect_command(&argv, "gui").await.map_err(err)?;
                start_event_pump(app2, hosts::LOCAL.into(), c.clone());
                return Ok::<Client, String>(c);
            }
            let paths = HfcPaths::from_env();
            let hfc = find_hfc();
            let home = paths.home().to_path_buf();
            let c = hfc_client::connect_or_spawn(&paths.socket(), "gui", move || spawn_daemon(&hfc, &home))
                .await
                .map_err(err)?;
            start_event_pump(app2, hosts::LOCAL.into(), c.clone());
            Ok::<Client, String>(c)
        })
        .await
        .cloned()
}

/// 그 컴퓨터의 데몬 연결 (없으면 붙는다)
async fn client_for(app: &AppHandle, host: Option<&str>) -> Result<Client, String> {
    let host = host.unwrap_or(hosts::LOCAL);
    if host == hosts::LOCAL {
        return client(app).await;
    }
    let st = app.state::<St>().inner().clone();
    let (c, fresh) = st.hosts.connect(host).await?;
    if fresh {
        on_connected(app, host, &c);
    }
    Ok(c)
}

/// 다른 컴퓨터에 (다시) 붙었을 때: 알림 구독, 보고 있던 터미널 다시 attach, 화면에 알림
fn on_connected(app: &AppHandle, host: &str, c: &Client) {
    start_event_pump(app.clone(), host.to_string(), c.clone());
    let st = app.state::<St>().inner().clone();
    let sessions: Vec<u64> = st.subs.lock().unwrap().keys().filter(|(h, _)| h == host).map(|(_, id)| *id).collect();
    for id in sessions {
        start_pty_pump(&st, host, id, c.pty_output(id));
        let c = c.clone();
        tauri::async_runtime::spawn(async move {
            let _ = c.call_value("session.attach", json!({ "session_id": id })).await;
        });
    }
    emit_host(app, host);
}

fn emit_host(app: &AppHandle, host: &str) {
    let st = app.state::<St>().inner().clone();
    let (state, error) = st.hosts.state(host);
    let _ = app.emit("hfc-host", json!({ "key": host, "state": state, "error": error }));
}

/// 끊긴 다른 컴퓨터에 1·2·5·10·30초 간격으로 다시 붙는다. 목록에서 지우거나 등록이 해제되면 멈춘다.
fn reconnect_loop(app: AppHandle, host: String) {
    tauri::async_runtime::spawn(async move {
        let st = app.state::<St>().inner().clone();
        let mut delays = [1u64, 2, 5, 10].into_iter().chain(std::iter::repeat(30));
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(delays.next().unwrap_or(30))).await;
            if !st.hosts.contains(&host) {
                break;
            }
            let ok = client_for(&app, Some(&host)).await.is_ok();
            let (state, _) = st.hosts.state(&host);
            if ok || state == hosts::HostState::Error {
                emit_host(&app, &host);
                break;
            }
        }
        st.hosts.retry_done(&host);
    });
}

/// 데몬 알림을 웹뷰 이벤트로 넘긴다 (어느 컴퓨터의 것인지 `host`를 붙여서). 이 컴퓨터의 열기 요청은 창으로 라우팅한다.
fn start_event_pump(app: AppHandle, host: String, c: Client) {
    let mut rx = c.subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            // 구독은 Client가 모두 drop돼야 닫히므로 끊김은 closed()로 바로 안다 (등록 해제·상대 데몬 종료)
            let next = tokio::select! {
                m = rx.recv() => m,
                _ = c.closed() => Err(tokio::sync::broadcast::error::RecvError::Closed),
            };
            match next {
                Ok(msg) => {
                    if msg.method.as_deref() == Some("ui.open_workspace") {
                        // 다른 컴퓨터에서 실행한 `hfc open`은 그 컴퓨터의 창 일이라 여기서 열지 않는다
                        if host == hosts::LOCAL {
                            if let Some(p) = msg.params.clone() {
                                if let Ok(ev) = serde_json::from_value::<OpenWorkspaceEvent>(p) {
                                    route_open(&app, ev);
                                }
                            }
                        }
                        continue;
                    }
                    let mut v = serde_json::to_value(&msg).unwrap_or(Value::Null);
                    if let Value::Object(m) = &mut v {
                        m.insert("host".into(), Value::String(host.clone()));
                    }
                    let _ = app.emit("hfc-event", &v);
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => {
                    let _ = app.emit("hfc-connection", json!({ "host": host, "connected": false }));
                    if host != hosts::LOCAL {
                        let st = app.state::<St>().inner().clone();
                        let start = st.hosts.mark_lost(&host);
                        emit_host(&app, &host);
                        if start {
                            reconnect_loop(app.clone(), host.clone());
                        }
                    }
                    break;
                }
            }
        }
    });
}

/// 데몬의 PTY 출력을 그 세션을 보는 웹뷰 채널들로 나눠 보낸다
fn start_pty_pump(st: &St, host: &str, session_id: u64, mut rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) {
    let st2 = st.clone();
    let key = (host.to_string(), session_id);
    tauri::async_runtime::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            let subs = st2.subs.lock().unwrap();
            let Some(list) = subs.get(&key) else { break };
            for s in list {
                let _ = s.channel.send(InvokeResponseBody::Raw(bytes.clone()));
            }
        }
    });
}

fn route_open(app: &AppHandle, ev: OpenWorkspaceEvent) {
    let st = app.state::<St>().inner().clone();
    if !*st.frontend_ready.lock().unwrap() {
        st.pending_open.lock().unwrap().push(ev);
        return;
    }
    if ev.new_window {
        open_window(app, Some(ev.workspace_id), Some(&ev), None);
        return;
    }
    // 그 워크스페이스를 보고 있는 창이 있으면 프론트엔드가 판단하도록 모든 창에 보낸다.
    // 각 창은 자기 워크스페이스면 앞으로 나오고, 아니면 "main"(또는 가장 최근 창)만 전환한다.
    let _ = app.emit("hfc-open", &ev);
    if let Some(w) = app.get_webview_window("main").or_else(|| app.webview_windows().into_values().next()) {
        let _ = w.unminimize();
        let _ = w.set_focus();
    } else {
        open_window(app, Some(ev.workspace_id), Some(&ev), None);
    }
}

fn open_window(app: &AppHandle, workspace: Option<u64>, ev: Option<&OpenWorkspaceEvent>, host: Option<&str>) {
    let st = app.state::<St>().inner().clone();
    let n = st.window_seq.fetch_add(1, Ordering::Relaxed);
    let label = format!("w{n}");
    let mut url = String::from("index.html");
    let mut q: Vec<String> = vec![];
    if let Some(h) = host.filter(|h| *h != hosts::LOCAL) {
        q.push(format!("host={}", urlencode(h)));
    }
    if !q.is_empty() || workspace.is_some() {
        url.push('?');
    }
    url.push_str(&q.join("&"));
    if let Some(id) = workspace {
        url.push_str(&format!("{}workspace={id}", if q.is_empty() { "" } else { "&" }));
        if let Some(f) = ev.and_then(|e| e.file.as_ref()) {
            url.push_str(&format!("&file={}", urlencode(f)));
        }
    }
    let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url.into())).title("HubInFlowCode").inner_size(1400.0, 900.0).min_inner_size(800.0, 500.0);
    #[cfg(target_os = "macos")]
    let builder = builder.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
    let _ = builder
        // Tauri의 파일 드롭 가로채기를 끈다: 켜 두면 macOS에서 웹뷰가 HTML5 dragenter·dragover·drop을 받지 못해 탭 끌기(dockview·격자 정리)가 동작하지 않는다
        .disable_drag_drop_handler()
        .build();
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// argv에서 `open <path> [--line N] [--new-window]`를 찾아 데몬에 열기 요청을 보낸다.
fn handle_open_args(app: &AppHandle, argv: Vec<String>, cwd: Option<String>) {
    let Some(pos) = argv.iter().position(|a| a == "open") else { return };
    let rest = &argv[pos + 1..];
    let Some(path) = rest.first().cloned() else { return };
    let line = rest.iter().position(|a| a == "--line").and_then(|i| rest.get(i + 1)).and_then(|s| s.parse().ok());
    let new_window = rest.iter().any(|a| a == "--new-window");
    let path = match cwd {
        Some(c) if std::path::Path::new(&path).is_relative() => format!("{c}/{path}"),
        _ => path,
    };
    request_open(app, path, line, new_window);
}

fn request_open(app: &AppHandle, path: String, line: Option<u32>, new_window: bool) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Ok(c) = client(&app).await {
            let p = OpenParams { path, line, new_window, target: Some("gui".into()), ..Default::default() };
            if let Err(e) = c.call_value("open", serde_json::to_value(p).unwrap()).await {
                let _ = app.emit("hfc-error", e.to_string());
            }
        }
    });
}

// ---------------- commands ----------------

#[tauri::command]
async fn rpc(app: AppHandle, host: Option<String>, method: String, params: Value) -> Result<Value, String> {
    let c = client_for(&app, host.as_deref()).await?;
    c.call_value(&method, params).await.map_err(err)
}

#[tauri::command]
async fn frontend_ready(app: AppHandle, st: tauri::State<'_, St>) -> Result<Vec<OpenWorkspaceEvent>, String> {
    client(&app).await?;
    *st.frontend_ready.lock().unwrap() = true;
    Ok(std::mem::take(&mut *st.pending_open.lock().unwrap()))
}

#[tauri::command]
async fn pty_attach(
    app: AppHandle,
    st: tauri::State<'_, St>,
    host: Option<String>,
    session_id: u64,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<u64, String> {
    let c = client_for(&app, host.as_deref()).await?;
    let host = host.unwrap_or_else(|| hosts::LOCAL.into());
    let sub_id = st.next_sub.fetch_add(1, Ordering::Relaxed) + 1;
    let first = {
        let mut subs = st.subs.lock().unwrap();
        let list = subs.entry((host.clone(), session_id)).or_default();
        list.push(Sub { id: sub_id, channel: on_data });
        list.len() == 1
    };
    if first {
        start_pty_pump(st.inner(), &host, session_id, c.pty_output(session_id));
    }
    // 매번 다시 attach해 새 스냅샷을 받는다 (스냅샷은 화면 전체를 다시 그리므로 기존 구독자에게도 무해).
    c.call_value("session.attach", json!({ "session_id": session_id, "cols": cols, "rows": rows }))
        .await
        .map_err(err)?;
    Ok(sub_id)
}

#[tauri::command]
async fn pty_detach(app: AppHandle, st: tauri::State<'_, St>, host: Option<String>, session_id: u64, sub_id: u64) -> Result<(), String> {
    let key = (host.clone().unwrap_or_else(|| hosts::LOCAL.into()), session_id);
    let empty = {
        let mut subs = st.subs.lock().unwrap();
        if let Some(list) = subs.get_mut(&key) {
            list.retain(|s| s.id != sub_id);
            if list.is_empty() {
                subs.remove(&key);
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if empty {
        let c = client_for(&app, host.as_deref()).await?;
        c.drop_pty_output(session_id);
        let _ = c.call_value("session.detach", json!({ "session_id": session_id })).await;
    }
    Ok(())
}

#[tauri::command]
async fn pty_input(app: AppHandle, host: Option<String>, session_id: u64, data: String) -> Result<(), String> {
    let c = client_for(&app, host.as_deref()).await?;
    c.send_pty_input(session_id, data.as_bytes()).map_err(err)
}

/// xterm onBinary 데이터 (각 문자가 바이트 하나)
#[tauri::command]
async fn pty_input_binary(app: AppHandle, host: Option<String>, session_id: u64, data: String) -> Result<(), String> {
    let c = client_for(&app, host.as_deref()).await?;
    let bytes: Vec<u8> = data.chars().map(|ch| ch as u32 as u8).collect();
    c.send_pty_input(session_id, &bytes).map_err(err)
}

/// 설치 폴더(hfc.exe가 있는 곳)를 사용자 PATH에 넣는다. 새로 여는 터미널부터 `hfc`를 쓸 수 있다.
#[cfg(windows)]
#[tauri::command]
fn install_cli() -> Result<String, String> {
    let src = find_hfc();
    if !src.is_file() {
        return Err(format!("hfc not found next to the app ({})", src.display()));
    }
    let dir = src.parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
    let script = "$d = $env:HFC_CLI_DIR; $p = [Environment]::GetEnvironmentVariable('Path', 'User'); \
                  if (($p -split ';') -notcontains $d) { [Environment]::SetEnvironmentVariable('Path', ((\"$p\".TrimEnd(';') + ';' + $d).TrimStart(';')), 'User') }";
    let st = quiet(std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]).env("HFC_CLI_DIR", &dir)).status().map_err(err)?;
    if st.success() { Ok(format!("{} (PATH에 추가 — 터미널을 새로 여세요)", dir.display())) } else { Err("PATH를 바꾸지 못했습니다".into()) }
}

/// 앱 번들의 hfc를 PATH에 심볼릭 링크로 설치한다 (VS Code의 "Install 'code' command in PATH").
#[cfg(unix)]
#[tauri::command]
fn install_cli() -> Result<String, String> {
    let src = find_hfc();
    if !src.is_file() {
        return Err(format!("hfc not found next to the app ({})", src.display()));
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let local_bin = PathBuf::from(&home).join(".local/bin");
    let in_path = std::env::var("PATH").unwrap_or_default().split(':').any(|d| PathBuf::from(d) == local_bin);
    let target = if in_path { local_bin.join("hfc") } else { PathBuf::from("/usr/local/bin/hfc") };
    let _ = std::fs::create_dir_all(target.parent().unwrap());
    let _ = std::fs::remove_file(&target);
    if std::os::unix::fs::symlink(&src, &target).is_ok() {
        return Ok(target.display().to_string());
    }
    // 권한이 없으면 관리자 권한으로 시도
    let script = format!(
        "do shell script \"mkdir -p /usr/local/bin && ln -sf '{}' '/usr/local/bin/hfc'\" with administrator privileges",
        src.display()
    );
    let st = std::process::Command::new("osascript").args(["-e", &script]).status().map_err(err)?;
    if st.success() { Ok("/usr/local/bin/hfc".into()) } else { Err("installation cancelled".into()) }
}

/// 언어 서버를 띄우고 stdout을 채널로 넘긴다
#[tauri::command]
async fn lsp_start(app: AppHandle, host: Option<String>, root: String, language: String, on_data: Channel<InvokeResponseBody>) -> Result<Value, String> {
    let c = client_for(&app, host.as_deref()).await?;
    let r = c.call_value("lsp.start", json!({ "root": root, "language": language })).await.map_err(err)?;
    let id = r["stream_id"].as_u64().ok_or("no stream id")?;
    let mut rx = c.stream_output(id);
    tauri::async_runtime::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if on_data.send(InvokeResponseBody::Raw(bytes)).is_err() {
                break;
            }
        }
    });
    Ok(r)
}

#[tauri::command]
async fn lsp_send(app: AppHandle, host: Option<String>, stream_id: u64, data: String) -> Result<(), String> {
    let c = client_for(&app, host.as_deref()).await?;
    c.send_stream(stream_id, data.as_bytes()).map_err(err)
}

/// 자가 테스트 모드 (HFC_SELFTEST=<워크스페이스 경로>) — 화면 없이 GUI 흐름을 검증한다
fn is_remote_env() -> bool {
    ["HFC_REMOTE_COMMAND", "HFC_REMOTE"].iter().any(|k| std::env::var(k).map(|v| !v.trim().is_empty()).unwrap_or(false))
}

/// 원격 데몬에 붙어 있는지 (원격이면 경로가 이 Mac의 것이 아니다)
#[tauri::command]
fn is_remote() -> bool {
    is_remote_env()
}

/// Finder에서 보기 (open -R), Windows는 탐색기에서 선택
#[tauri::command]
fn reveal_path(path: String) -> Result<(), String> {
    if is_remote_env() {
        return Err("원격 워크스페이스는 Finder에서 볼 수 없습니다".into());
    }
    // explorer는 성공해도 종료 코드가 1이라 결과를 보지 않는다
    #[cfg(windows)]
    return std::process::Command::new("explorer.exe").arg("/select,").arg(path.replace('/', "\\")).spawn().map(|_| ()).map_err(err);
    #[cfg(not(windows))]
    reveal_with_open(path)
}

#[cfg(not(windows))]
fn reveal_with_open(path: String) -> Result<(), String> {
    let st = std::process::Command::new("open").arg("-R").arg(&path).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err(format!("open -R 실패: {path}")) }
}

/// 터미널에 끌어다 놓은 파일들의 전체 경로 (macOS 드래그 페이스트보드)
#[tauri::command]
fn dragged_files() -> Vec<String> {
    dragfiles::dragged_files()
}

/// Workspaces 뷰에 끌어다 놓은 것 중 폴더만 (파일은 워크스페이스가 될 수 없다)
#[tauri::command]
fn dragged_folders() -> Vec<String> {
    dragfiles::dragged_files().into_iter().filter(|p| std::path::Path::new(p).is_dir()).collect()
}

/// 자가 테스트에서만: Finder에서 끌어 온 것처럼 드래그 페이스트보드를 채운다
#[tauri::command]
fn selftest_set_dragged_files(paths: Vec<String>) -> Result<(), String> {
    if std::env::var("HFC_SELFTEST").is_err() {
        return Err("selftest only".into());
    }
    dragfiles::set_dragged_files(&paths);
    Ok(())
}

/// 자가 테스트에서만: Finder에서 끌어 놓는 것처럼 웹뷰 (x, y) 지점에 네이티브 드래그를 보낸다.
/// 반환: [들어옴, 위에서 1, 위에서 2, 놓기] 각 단계에서 웹뷰가 답한 값 (위에서 0이면 페이지가 받지 않음)
#[tauri::command]
async fn selftest_native_drop(window: tauri::WebviewWindow, paths: Vec<String>, x: f64, y: f64) -> Result<Vec<usize>, String> {
    if std::env::var("HFC_SELFTEST").is_err() {
        return Err("selftest only".into());
    }
    #[cfg(target_os = "macos")]
    {
        let count = paths.len();
        let (tx, rx) = std::sync::mpsc::channel();
        window.run_on_main_thread(move || dragfiles::native_drop::set_files(&paths)).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for phase in ["enter", "over", "over", "drop"] {
            let tx = tx.clone();
            window
                .with_webview(move |w| {
                    // SAFETY: with_webview는 메인 스레드에서 살아 있는 WKWebView를 준다
                    let _ = tx.send(unsafe { dragfiles::native_drop::step(w.inner(), phase, x, y, count) });
                })
                .map_err(|e| e.to_string())?;
            out.push(rx.recv_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?);
            // WebKit은 웹 프로세스의 dragover 답을 비동기로 받아 다음 draggingUpdated에 돌려준다
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        Ok(out)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, paths, x, y);
        Err("macOS only".into())
    }
}

/// 임시 진단: 실제 앱에서 끌어 놓기 이벤트가 어디까지 오는지 ~/.hfc/logs/drop-trace.log에 남긴다
#[tauri::command]
fn drop_trace(line: String) {
    use std::io::Write;
    let Some(home) = hfc_daemon::platform::home() else { return };
    let path = home.join(".hfc/logs/drop-trace.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let _ = writeln!(f, "{t} {line}");
    }
}

/// 터미널 ⌘V: 클립보드의 파일 경로들, 또는 이미지를 임시 PNG로 저장한 경로. 경로가 없으면 글
#[tauri::command]
fn clipboard_paste() -> Result<Value, String> {
    let paths = clipboard::paste_paths(&std::env::temp_dir().join("hfc-paste"))?;
    let text = if paths.is_empty() { clipboard::paste_text() } else { None };
    Ok(json!({ "paths": paths, "text": text }))
}

/// 음성 입력 작업을 화면을 막지 않는 스레드에서 돌린다
async fn voice_task<T: Send + 'static>(st: tauri::State<'_, St>, f: impl FnOnce(&voice::Voice, &std::path::Path) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let st = st.inner().clone();
    tauri::async_runtime::spawn_blocking(move || f(&st.voice, HfcPaths::from_env().home())).await.map_err(err)?
}

/// 음성 모델을 받아 두었는지
#[tauri::command]
fn voice_ready() -> bool {
    voice::model_ready(HfcPaths::from_env().home())
}

#[tauri::command]
async fn voice_download(st: tauri::State<'_, St>, on_progress: Channel<f64>) -> Result<(), String> {
    voice_task(st, move |v, home| v.download(home, |p| drop(on_progress.send(p)))).await
}

#[tauri::command]
fn voice_download_cancel(st: tauri::State<'_, St>) {
    st.voice.cancel_download();
}

/// 녹음을 시작하고 번호를 돌려준다. 채널로 소리 크기(0~1)를 보낸다.
#[tauri::command]
async fn voice_start(st: tauri::State<'_, St>, on_level: Channel<f32>) -> Result<u64, String> {
    voice_task(st, move |v, home| {
        // 자가 테스트는 마이크 대신 음성 파일을 쓴다
        if std::env::var("HFC_SELFTEST").is_ok() {
            let wav = std::env::var("HFC_VOICE_WAV").map_err(|_| "자가 테스트에는 HFC_VOICE_WAV가 필요합니다")?;
            let (pcm, rate) = voice::read_wav(wav.as_ref())?;
            return Ok(v.start_with(home, pcm, rate));
        }
        if !voice::microphone_allowed() {
            return Err("마이크를 쓸 수 없습니다. 시스템 설정 → 개인정보 보호 및 보안 → 마이크에서 HubInFlowCode를 켜 주세요".into());
        }
        v.start(home, move |l| drop(on_level.send(l)))
    })
    .await
}

/// 녹음을 끝내고 받아 적은 글을 돌려준다
#[tauri::command]
async fn voice_stop(st: tauri::State<'_, St>, id: u64) -> Result<String, String> {
    voice_task(st, move |v, _| v.finish(id)).await
}

#[tauri::command]
fn voice_cancel(st: tauri::State<'_, St>, id: u64) {
    st.voice.cancel(id);
}

/// 자가 테스트에서만: 테스트 페이스트보드에 PNG(base64), 파일 경로들, 또는 글을 넣는다
#[tauri::command]
fn selftest_set_clipboard(png_base64: Option<String>, files: Vec<String>, text: Option<String>) -> Result<(), String> {
    if std::env::var("HFC_SELFTEST").is_err() {
        return Err("selftest only".into());
    }
    let png = png_base64.map(|b| decode_b64(&b)).transpose()?;
    clipboard::selftest_set(png.as_deref(), &files, text.as_deref());
    Ok(())
}

fn decode_b64(s: &str) -> Result<Vec<u8>, String> {
    let val = |c: u8| -> Result<u32, String> {
        Ok(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("bad base64".into()),
        } as u32)
    };
    let bytes: Vec<u8> = s.bytes().filter(|c| *c != b'=' && !c.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= val(c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

#[tauri::command]
fn selftest_target() -> Option<String> {
    std::env::var("HFC_SELFTEST").ok()
}

/// 자가 테스트용 다른 컴퓨터: HFC_SELFTEST_REMOTE=<주소>::<연결 코드>::<그 컴퓨터의 워크스페이스 경로>
#[tauri::command]
fn selftest_remote() -> Option<String> {
    std::env::var("HFC_SELFTEST_REMOTE").ok().filter(|v| !v.is_empty())
}

#[tauri::command]
fn selftest_exit(app: AppHandle, code: i32) {
    app.exit(code);
}

/// 웹뷰 오류를 앱 로그(stderr)로 남긴다
#[tauri::command]
fn frontend_log(level: String, message: String) {
    eprintln!("[webview {level}] {message}");
}

#[tauri::command]
fn new_window(app: AppHandle, workspace_id: Option<u64>, host: Option<String>) {
    open_window(&app, workspace_id, None, host.as_deref());
}

/// 이 컴퓨터와 연결한 다른 컴퓨터들 (이 컴퓨터가 맨 앞)
#[tauri::command]
fn hosts_list(st: tauri::State<'_, St>) -> Vec<Value> {
    let mut out = vec![json!({ "key": hosts::LOCAL, "name": hfc_net::device_name(), "addr": "", "state": "connected", "error": null, "local": true })];
    for h in st.hosts.entries() {
        let (state, error) = st.hosts.state(&h.key);
        out.push(json!({ "key": h.key, "name": h.name, "addr": h.addr, "state": state, "error": error, "local": false }));
    }
    out
}

/// 주소와 연결 코드로 다른 컴퓨터를 추가한다
#[tauri::command]
async fn host_add(app: AppHandle, addr: String, code: String) -> Result<Value, String> {
    let st = app.state::<St>().inner().clone();
    let (entry, c) = st.hosts.add(&addr, &code).await?;
    on_connected(&app, &entry.key, &c);
    Ok(json!({ "key": entry.key, "name": entry.name, "addr": entry.addr }))
}

#[tauri::command]
fn host_remove(app: AppHandle, key: String) -> Result<(), String> {
    let st = app.state::<St>().inner().clone();
    st.hosts.remove(&key)?;
    st.subs.lock().unwrap().retain(|(h, _), _| *h != key);
    let _ = app.emit("hfc-host", json!({ "key": key, "state": "removed", "error": null }));
    Ok(())
}

pub fn run() {
    let state: St = Arc::new(AppState::default());
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            handle_open_args(app, argv, Some(cwd));
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.set_focus();
            }
        }))
        .manage(state)
        .invoke_handler(tauri::generate_handler![rpc, frontend_ready, pty_attach, pty_detach, pty_input, pty_input_binary, new_window, install_cli, frontend_log, selftest_target, selftest_exit, lsp_start, lsp_send, is_remote, reveal_path, dragged_files, dragged_folders, selftest_set_dragged_files, selftest_native_drop, drop_trace, clipboard_paste, selftest_set_clipboard, voice_ready, voice_download, voice_download_cancel, voice_start, voice_stop, voice_cancel, hosts_list, host_add, host_remove, selftest_remote])
        .setup(|app| {
            let handle = app.handle().clone();
            // 시작 인자에 open이 있으면 처리 (hfc open이 앱을 띄운 경우)
            let argv: Vec<String> = std::env::args().collect();
            let cwd = std::env::current_dir().ok().map(|p| p.to_string_lossy().into_owned());
            handle_open_args(&handle, argv, cwd);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|handle, event| {
        #[cfg(not(target_os = "macos"))]
        let _ = (handle, event);
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Opened { urls } = event {
            // Dock 아이콘에 폴더·파일을 끌어 놓거나 "다음으로 열기"
            for u in urls {
                if let Ok(p) = u.to_file_path() {
                    request_open(handle, p.to_string_lossy().into_owned(), None, false);
                }
            }
        }
    });
}
