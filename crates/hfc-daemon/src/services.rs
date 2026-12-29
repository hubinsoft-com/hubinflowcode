// 서비스 감독: hfc.toml [services.*]를 워크스페이스 세션으로 띄우고 준비 상태·크래시를 추적한다
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hfc_proto::rpc::RpcError;
use hfc_proto::types::{SessionKind, SpawnParams};
use serde::Serialize;
use serde_json::json;

use crate::isolation::{expand, workspace_env};
use crate::repo_config::{ReadySection, RepoConfig};
use crate::state::DaemonState;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SvcState {
    Stopped,
    Starting,
    Ready,
    Crashed,
}

#[derive(Debug, Clone)]
struct Svc {
    session_id: Option<u64>,
    state: SvcState,
    exit_code: Option<i32>,
    restarts: u32,
    /// 사용자가 멈췄는지 (멈춘 서비스는 크래시로 보지 않는다)
    stopping: bool,
    /// 시작·정지마다 올라가는 세대. 늦게 끝난 시작·재시작 대기는 세대가 다르면 자기 결과를 버린다.
    generation: u64,
}

#[derive(Default)]
pub struct Services {
    map: Mutex<HashMap<(u64, String), Svc>>,
}

#[derive(Debug, Serialize)]
pub struct ServiceView {
    pub name: String,
    pub command: String,
    pub state: SvcState,
    pub session_id: Option<u64>,
    pub exit_code: Option<i32>,
    pub url: Option<String>,
}

fn login_shell(cmd: &str) -> Vec<String> {
    crate::platform::shell_argv(cmd)
}

fn ws_ctx(state: &DaemonState, ws_id: u64) -> Result<(hfc_proto::types::WorkspaceInfo, RepoConfig, Vec<(String, String)>), RpcError> {
    let ws = state.workspaces().workspace(ws_id)?;
    let project = state.workspaces().project(ws.project_id)?;
    let cfg = RepoConfig::load(Path::new(&ws.path)).unwrap_or_default();
    let env = workspace_env(&state.store, &ws, Path::new(&project.root));
    Ok((ws, cfg, env))
}

/// 신뢰는 프로젝트 루트 + 명령 해시 단위 (같은 프로젝트의 worktree마다 다시 묻지 않는다)
pub fn trusted(state: &DaemonState, ws: &hfc_proto::types::WorkspaceInfo, cfg: &RepoConfig) -> bool {
    let root = state.workspaces().project(ws.project_id).map(|p| p.root).unwrap_or_else(|_| ws.path.clone());
    crate::isolation::is_trusted(&state.store, &root, cfg).0
}

fn vars(env: &[(String, String)]) -> std::collections::BTreeMap<String, String> {
    env.iter().cloned().collect()
}

impl Services {
    pub fn list(&self, state: &DaemonState, ws_id: u64) -> Result<Vec<ServiceView>, RpcError> {
        let (_, cfg, env) = ws_ctx(state, ws_id)?;
        let v = vars(&env);
        let map = self.map.lock().unwrap();
        Ok(cfg
            .services
            .iter()
            .map(|(name, s)| {
                let st = map.get(&(ws_id, name.clone()));
                ServiceView {
                    name: name.clone(),
                    command: expand(&s.command, &v),
                    state: st.map(|x| x.state.clone()).unwrap_or(SvcState::Stopped),
                    session_id: st.and_then(|x| x.session_id),
                    exit_code: st.and_then(|x| x.exit_code),
                    url: s.ready.as_ref().and_then(|r| r.http.as_ref()).map(|u| expand(u, &v)),
                }
            })
            .collect())
    }

    pub fn start(self: &Arc<Self>, state: &Arc<DaemonState>, ws_id: u64, name: &str) -> Result<u64, RpcError> {
        let (ws, cfg, env) = ws_ctx(state, ws_id)?;
        if !trusted(state, &ws, &cfg) {
            return Err(RpcError::new(RpcError::CONFLICT, "hfc.toml commands are not trusted yet"));
        }
        let svc = cfg.services.get(name).ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, format!("no service {name}")))?;
        let key = (ws_id, name.to_string());
        // 확인과 자리 잡기를 한 잠금 안에서 한다 (동시 start가 프로세스를 두 개 띄우지 않게)
        let generation_no = {
            let mut map = self.map.lock().unwrap();
            let cur = map.get(&key).cloned();
            if let Some(cur) = &cur {
                if matches!(cur.state, SvcState::Starting | SvcState::Ready) {
                    return cur.session_id.ok_or_else(|| RpcError::new(RpcError::CONFLICT, "service is starting"));
                }
            }
            // crashed로 표시됐지만 아직 살아 있는 옛 프로세스(준비 시간 초과 등)는 정리한다 — 포트를 쥔 채 남지 않게
            if let Some(old) = cur.as_ref().and_then(|c| c.session_id) {
                if let Some(sess) = state.sessions.get(old).filter(|x| x.is_running()) {
                    sess.kill();
                }
            }
            let generation_no = cur.as_ref().map(|c| c.generation + 1).unwrap_or(1);
            let restarts = cur.map(|c| c.restarts).unwrap_or(0);
            map.insert(key.clone(), Svc { session_id: None, state: SvcState::Starting, exit_code: None, restarts, stopping: false, generation: generation_no });
            generation_no
        };
        let v = vars(&env);
        let command = expand(&svc.command, &v);
        let spawned = state.sessions.spawn(SpawnParams {
            argv: login_shell(&command),
            cwd: Some(ws.path.clone()),
            kind: SessionKind::Service,
            workspace_id: Some(ws_id),
            name: Some(name.to_string()),
            cols: 120,
            rows: 30,
            env,
            ..Default::default()
        });
        let s = match spawned {
            Ok(s) => s,
            Err(e) => {
                let mut map = self.map.lock().unwrap();
                if let Some(x) = map.get_mut(&key).filter(|x| x.generation == generation_no) {
                    x.state = SvcState::Crashed;
                }
                return Err(RpcError::new(RpcError::INTERNAL, e.to_string()));
            }
        };
        crate::status_engine::register(state, s.id, None);
        // 그사이 stop()이 불렸으면 (세대가 바뀜) 방금 띄운 프로세스를 정리한다
        let still_mine = {
            let mut map = self.map.lock().unwrap();
            match map.get_mut(&key) {
                Some(x) if x.generation == generation_no && !x.stopping => {
                    x.session_id = Some(s.id);
                    true
                }
                _ => false,
            }
        };
        if !still_mine {
            s.kill();
            return Err(RpcError::new(RpcError::CONFLICT, "service was stopped while starting"));
        }
        state.broadcast(hfc_proto::types::events::SESSION_CREATED, serde_json::to_value(crate::dispatch::info(state, &s)).unwrap());
        self.notify(state, ws_id, name);

        // 준비 확인
        let me = self.clone();
        let st = state.clone();
        let ready = svc.ready.clone().map(|r| ReadySection { http: r.http.map(|u| expand(&u, &v)), tcp: r.tcp.map(|u| expand(&u, &v)), log: r.log });
        let name = name.to_string();
        let sid = s.id;
        std::thread::spawn(move || {
            let generation_no = generation_no;
            let started = Instant::now();
            let re = ready.as_ref().and_then(|r| r.log.as_ref()).and_then(|p| regex::Regex::new(p).ok());
            loop {
                std::thread::sleep(Duration::from_millis(400));
                let cur = me.map.lock().unwrap().get(&(ws_id, name.clone())).cloned();
                let Some(cur) = cur else { return };
                if cur.generation != generation_no || cur.session_id != Some(sid) || cur.state != SvcState::Starting {
                    return;
                }
                let Some(sess) = st.sessions.get(sid) else { return };
                if !sess.is_running() {
                    return; // on_exit이 처리
                }
                let ok = match &ready {
                    None => started.elapsed() > Duration::from_secs(1),
                    Some(r) => {
                        r.http.as_deref().map(http_ok).unwrap_or(false)
                            || r.tcp.as_deref().map(tcp_ok).unwrap_or(false)
                            || re.as_ref().map(|re| re.is_match(&sess.screen_text().text)).unwrap_or(false)
                            || (r.http.is_none() && r.tcp.is_none() && re.is_none() && started.elapsed() > Duration::from_secs(1))
                    }
                };
                if ok {
                    if let Some(x) = me.map.lock().unwrap().get_mut(&(ws_id, name.clone())).filter(|x| x.generation == generation_no) {
                        x.state = SvcState::Ready;
                    }
                    me.notify(&st, ws_id, &name);
                    // 30초 동안 안정적으로 살아 있으면 자동 재시작 횟수를 되돌린다 (곧바로 되돌리면 금방 죽는 서비스가 무한 재시작)
                    std::thread::sleep(Duration::from_secs(30));
                    if let Some(x) = me.map.lock().unwrap().get_mut(&(ws_id, name.clone())).filter(|x| x.generation == generation_no && x.state == SvcState::Ready) {
                        x.restarts = 0;
                    }
                    return;
                }
                if started.elapsed() > Duration::from_secs(180) {
                    // 준비되지 않은 채 시간 초과 — starting으로 남겨 두면 start가 영영 옛 세션을 돌려준다
                    let timed_out = me.map.lock().unwrap().get_mut(&(ws_id, name.clone())).filter(|x| x.generation == generation_no).map(|x| {
                        x.state = SvcState::Crashed;
                        x.stopping = true; // 이 프로세스의 종료를 크래시·자동 재시작으로 보지 않는다
                    });
                    if timed_out.is_some() {
                        sess.kill();
                    }
                    me.notify(&st, ws_id, &name);
                    return;
                }
            }
        });
        Ok(s.id)
    }

    pub fn stop(&self, state: &DaemonState, ws_id: u64, name: &str) {
        let sid = {
            let mut map = self.map.lock().unwrap();
            let Some(x) = map.get_mut(&(ws_id, name.to_string())) else { return };
            x.stopping = true;
            x.state = SvcState::Stopped;
            x.restarts = 0;
            // 진행 중인 start·재시작 대기를 무효로 만든다
            x.generation += 1;
            x.session_id
        };
        if let Some(sid) = sid {
            if let Some(s) = state.sessions.get(sid) {
                s.kill();
            }
        }
        self.notify(state, ws_id, name);
    }

    pub fn stop_all(&self, state: &DaemonState, ws_id: u64) {
        let names: Vec<String> = self.map.lock().unwrap().keys().filter(|(w, _)| *w == ws_id).map(|(_, n)| n.clone()).collect();
        for n in names {
            self.stop(state, ws_id, &n);
        }
    }

    /// 세션 종료 → 서비스면 crashed (자동 재시작 설정 시 재시작)
    pub fn on_exit(self: &Arc<Self>, state: &Arc<DaemonState>, session_id: u64, code: i32) {
        let found = {
            let mut map = self.map.lock().unwrap();
            map.iter_mut().find(|(_, v)| v.session_id == Some(session_id)).map(|(k, v)| {
                v.exit_code = Some(code);
                if !v.stopping {
                    v.state = SvcState::Crashed;
                }
                (k.clone(), v.stopping, v.restarts, v.generation)
            })
        };
        let Some(((ws_id, name), stopping, restarts, generation_no)) = found else { return };
        self.notify(state, ws_id, &name);
        if stopping {
            return;
        }
        if state.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let restart = ws_ctx(state, ws_id).ok().and_then(|(_, cfg, _)| cfg.services.get(&name).map(|s| s.restart)).unwrap_or(false);
        if restart && restarts < 5 {
            if let Some(x) = self.map.lock().unwrap().get_mut(&(ws_id, name.clone())) {
                x.restarts += 1;
            }
            std::thread::sleep(Duration::from_millis(500 * (restarts as u64 + 1)));
            // 기다리는 사이 사용자가 멈췄거나 다시 시작했으면 (세대가 바뀜) 되살리지 않는다
            let still = self.map.lock().unwrap().get(&(ws_id, name.clone())).map(|x| x.generation == generation_no && !x.stopping && x.state == SvcState::Crashed).unwrap_or(false);
            if still && !state.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = self.start(state, ws_id, &name);
            }
        }
    }

    fn notify(&self, state: &DaemonState, ws_id: u64, name: &str) {
        state.broadcast("service.updated", json!({ "workspace_id": ws_id, "name": name }));
    }
}

fn http_ok(url: &str) -> bool {
    let rest = url.strip_prefix("http://").unwrap_or(url);
    let (hostport, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    let hp = if hostport.contains(':') { hostport.to_string() } else { format!("{hostport}:80") };
    let Some(mut s) = connect_any(&hp) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
    let host = hostport.split(':').next().unwrap_or("localhost");
    if s.write_all(format!("GET {path} HTTP/1.0\r\nHost: {host}\r\n\r\n").as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 12];
    matches!(s.read(&mut buf), Ok(n) if n >= 5 && &buf[..5] == b"HTTP/")
}

fn tcp_ok(addr: &str) -> bool {
    connect_any(addr.strip_prefix("tcp://").unwrap_or(addr)).is_some()
}

/// 해석된 모든 주소에 차례로 연결해 본다 ('localhost'가 ::1을 먼저 주는데 서버가 IPv4만 들을 때 등)
fn connect_any(hostport: &str) -> Option<TcpStream> {
    hostport.to_socket_addrs().ok()?.find_map(|a| TcpStream::connect_timeout(&a, Duration::from_millis(300)).ok())
}

/// teardown 스크립트를 동기로 실행한다 (최대 120초). 출력은 로그로만.
pub fn run_teardown(state: &DaemonState, ws_id: u64) -> Result<Option<i32>, RpcError> {
    let (ws, cfg, env) = ws_ctx(state, ws_id)?;
    let Some(td) = cfg.scripts.teardown.clone() else { return Ok(None) };
    if !trusted(state, &ws, &cfg) || !Path::new(&ws.path).exists() {
        return Ok(None);
    }
    let mut child = crate::platform::script_command(&td)
        .current_dir(&ws.path)
        .envs(env)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| RpcError::new(RpcError::INTERNAL, e.to_string()))?;
    let start = Instant::now();
    loop {
        if let Ok(Some(st)) = child.try_wait() {
            return Ok(st.code());
        }
        if start.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            return Ok(Some(-1));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// setup 스크립트를 워크스페이스의 "setup" 세션으로 실행한다 (출력을 터미널처럼 볼 수 있다).
pub fn run_setup(state: &Arc<DaemonState>, ws_id: u64) -> Result<Option<u64>, RpcError> {
    let (ws, cfg, env) = ws_ctx(state, ws_id)?;
    let Some(setup) = cfg.scripts.setup.clone() else { return Ok(None) };
    if !trusted(state, &ws, &cfg) {
        return Err(RpcError::new(RpcError::CONFLICT, "hfc.toml commands are not trusted yet"));
    }
    let s = state
        .sessions
        .spawn(SpawnParams {
            argv: login_shell(&setup),
            cwd: Some(ws.path.clone()),
            kind: SessionKind::Service,
            workspace_id: Some(ws_id),
            name: Some("setup".into()),
            cols: 120,
            rows: 30,
            env,
            ..Default::default()
        })
        .map_err(|e| RpcError::new(RpcError::INTERNAL, e.to_string()))?;
    crate::status_engine::register(state, s.id, None);
    state.broadcast(hfc_proto::types::events::SESSION_CREATED, serde_json::to_value(crate::dispatch::info(state, &s)).unwrap());
    Ok(Some(s.id))
}
