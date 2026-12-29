// 언어 서버 중계: 워크스페이스 디렉터리에서 서버를 띄우고 stdio를 스트림 프레임으로 클라이언트에 잇는다
use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use hfc_proto::frame::{Frame, FrameKind};
use hfc_proto::rpc::RpcError;
use tokio::sync::mpsc;

use crate::user_config::UserConfig;

struct LspProc {
    client_id: u64,
    child: Child,
    stdin: ChildStdin,
}

#[derive(Default)]
pub struct LspManager {
    procs: Mutex<HashMap<u64, LspProc>>,
    next: AtomicU64,
}

/// 기본 언어 서버 명령 (사용자 config.toml의 [lsp.<언어>] command가 우선)
pub fn default_command(language: &str) -> Option<Vec<String>> {
    let v: &[&str] = match language {
        "rust" => &["rust-analyzer"],
        "typescript" | "javascript" | "typescriptreact" | "javascriptreact" => &["typescript-language-server", "--stdio"],
        "python" => &["pyright-langserver", "--stdio"],
        "go" => &["gopls"],
        "c" | "cpp" | "objective-c" => &["clangd"],
        _ => return None,
    };
    Some(v.iter().map(|s| s.to_string()).collect())
}

/// 사용자 로그인 셸의 PATH (GUI에서 뜬 데몬은 PATH가 짧다). 한 번만 구한다.
pub fn login_path() -> &'static str {
    static P: OnceLock<String> = OnceLock::new();
    P.get_or_init(crate::platform::login_path)
}


impl LspManager {
    /// 서버를 띄우고 stream id를 돌려준다. stdout은 클라이언트의 Stream 프레임으로 간다.
    pub fn start(&self, cfg: &UserConfig, client_id: u64, tx: mpsc::Sender<Frame>, root: &str, language: &str) -> Result<(u64, String), RpcError> {
        let command = cfg
            .lsp
            .get(language)
            .map(|l| l.command.clone())
            .filter(|c| !c.is_empty())
            .or_else(|| default_command(language))
            .ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, format!("no language server configured for {language}")))?;
        let path = login_path();
        let exe = crate::platform::which(&command[0], path).ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, format!("language server '{}' not found in PATH", command[0])))?;
        let mut child = Command::new(&exe)
            .args(&command[1..])
            .current_dir(root)
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| RpcError::new(RpcError::INTERNAL, format!("spawn {}: {e}", exe.display())))?;
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        std::thread::Builder::new()
            .name(format!("lsp-{id}"))
            .spawn(move || {
                let mut buf = [0u8; 32 * 1024];
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        // 언어 서버 출력은 버리면 안 되므로 blocking_send로 기다린다
                        Ok(n) => {
                            if tx.blocking_send(Frame::with_id(FrameKind::Stream, id, &buf[..n])).is_err() {
                                return;
                            }
                        }
                    }
                }
                // 서버가 끝났음을 알린다 (예: rustup 프록시만 있고 실제 서버가 없는 경우 바로 종료)
                let msg = hfc_proto::rpc::RpcMessage::notification("lsp.exited", serde_json::json!({ "stream_id": id }));
                let _ = tx.blocking_send(Frame::rpc(msg.to_bytes()));
            })
            .map_err(|e| RpcError::new(RpcError::INTERNAL, e.to_string()))?;
        self.procs.lock().unwrap().insert(id, LspProc { client_id, child, stdin });
        Ok((id, command[0].clone()))
    }

    pub fn write(&self, client_id: u64, stream: u64, bytes: &[u8]) {
        let mut procs = self.procs.lock().unwrap();
        if let Some(p) = procs.get_mut(&stream) {
            if p.client_id == client_id {
                let _ = p.stdin.write_all(bytes);
                let _ = p.stdin.flush();
            }
        }
    }

    pub fn stop(&self, stream: u64) {
        if let Some(mut p) = self.procs.lock().unwrap().remove(&stream) {
            let _ = p.child.kill();
            let _ = p.child.wait();
        }
    }

    /// 클라이언트가 끊기면 그 클라이언트의 서버를 모두 끈다.
    pub fn client_gone(&self, client_id: u64) {
        let ids: Vec<u64> = self.procs.lock().unwrap().iter().filter(|(_, p)| p.client_id == client_id).map(|(id, _)| *id).collect();
        for id in ids {
            self.stop(id);
        }
    }

    pub fn stop_all(&self) {
        let ids: Vec<u64> = self.procs.lock().unwrap().keys().copied().collect();
        for id in ids {
            self.stop(id);
        }
    }
}

pub type Shared = Arc<LspManager>;
