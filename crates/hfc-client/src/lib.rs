// hfcd에 붙는 비동기 클라이언트 (TUI·Tauri·CLI·훅이 공유)
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hfc_proto::frame::{Frame, FrameKind, read_frame, write_frame};
use hfc_proto::rpc::{RpcError, RpcMessage};
use hfc_proto::types::{HelloParams, HelloResult};
use hfc_proto::{BUILD_VERSION, PROTO_VERSION};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("cannot connect to hfcd at {0}: {1}")]
    Connect(PathBuf, std::io::Error),
    #[error(transparent)]
    Rpc(#[from] RpcError),
    #[error("connection closed")]
    Closed,
    #[error("decode: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("frame: {0}")]
    Frame(#[from] hfc_proto::frame::FrameError),
    #[error(transparent)]
    Net(#[from] hfc_net::NetError),
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>;
type ByteSinks = Arc<Mutex<HashMap<u64, mpsc::UnboundedSender<Vec<u8>>>>>;

/// 데몬 연결 하나. clone해서 여러 태스크에서 써도 된다.
#[derive(Clone)]
pub struct Client {
    tx: mpsc::UnboundedSender<Frame>,
    pending: Pending,
    /// 연결이 끊겼음 (읽기·쓰기 태스크 중 하나가 끝남). 이후 호출은 바로 Closed. `closed()`로 기다릴 수 있다.
    closed: Arc<watch::Sender<bool>>,
    next_id: Arc<AtomicU64>,
    events: broadcast::Sender<RpcMessage>,
    pty_sinks: ByteSinks,
    stream_sinks: ByteSinks,
    pub hello: HelloResult,
    /// 원격 연결이면 ssh 등 중계 프로세스 (Client가 모두 drop되면 종료)
    _relay: Option<Arc<tokio::sync::Mutex<tokio::process::Child>>>,
}

impl Client {
    /// 소켓에 연결하고 hello 핸드셰이크까지 끝낸다.
    pub async fn connect(socket: &Path, client_kind: &str) -> Result<Client, ClientError> {
        let (rd, wr) = hfc_proto::ipc::connect(socket).await.map_err(|e| ClientError::Connect(socket.to_path_buf(), e))?;
        Self::connect_io(rd, wr, client_kind, None).await
    }

    /// 명령의 표준 입출력으로 데몬에 붙는다 (예: `ssh -T host hfc proxy`).
    pub async fn connect_command(argv: &[String], client_kind: &str) -> Result<Client, ClientError> {
        let label = PathBuf::from(argv.join(" "));
        let mut child = tokio::process::Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| ClientError::Connect(label.clone(), e))?;
        let wr = child.stdin.take().unwrap();
        let rd = child.stdout.take().unwrap();
        Self::connect_io(rd, wr, client_kind, Some(Arc::new(tokio::sync::Mutex::new(child)))).await
    }

    /// 다른 컴퓨터의 hfcd에 상호 TLS로 붙는다 (`hfc serve`). 서버 지문이 `server`와 다르면 거절한다.
    pub async fn connect_tls(addr: &str, id: &hfc_net::Identity, server: hfc_net::Fingerprint, client_kind: &str) -> Result<Client, ClientError> {
        let s = hfc_net::connect(&hfc_net::with_default_port(addr), id, server).await?;
        let (rd, wr) = tokio::io::split(s);
        Self::connect_io(rd, wr, client_kind, None).await
    }

    async fn connect_io<R, W>(
        mut rd: R,
        mut wr: W,
        client_kind: &str,
        relay: Option<Arc<tokio::sync::Mutex<tokio::process::Child>>>,
    ) -> Result<Client, ClientError>
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {

        let (tx, mut out_rx) = mpsc::unbounded_channel::<Frame>();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(watch::Sender::new(false));
        let next_id = Arc::new(AtomicU64::new(1));
        let pty_sinks: ByteSinks = Arc::new(Mutex::new(HashMap::new()));
        let stream_sinks: ByteSinks = Arc::new(Mutex::new(HashMap::new()));
        let (events, _) = broadcast::channel(1024);

        {
            let (pending, closed) = (pending.clone(), closed.clone());
            tokio::spawn(async move {
                while let Some(f) = out_rx.recv().await {
                    if write_frame(&mut wr, &f).await.is_err() {
                        break;
                    }
                }
                // 쓰기 실패: 보낸 요청의 답을 받을 수 없으니 대기 중인 호출을 모두 실패시킨다.
                close_pending(&closed, &pending);
            });
        }

        {
            let (pending, closed, next_id) = (pending.clone(), closed.clone(), next_id.clone());
            let pty_sinks = pty_sinks.clone();
            let stream_sinks = stream_sinks.clone();
            let events = events.clone();
            // 약한 참조: 읽기 태스크가 쓰기 채널을 살려 두면 Client를 모두 drop해도 연결이 안 닫힌다.
            let weak_tx = tx.downgrade();
            tokio::spawn(async move {
                while let Ok(Some(frame)) = read_frame(&mut rd).await {
                    match frame.kind {
                        FrameKind::Rpc => {
                            let Ok(msg) = serde_json::from_slice::<RpcMessage>(&frame.payload) else { continue };
                            if msg.is_notification() {
                                let _ = events.send(msg);
                            } else if let Some(id) = msg.id {
                                if let Some(waiter) = pending.lock().unwrap().remove(&id) {
                                    let res = match msg.error {
                                        Some(e) => Err(e),
                                        None => Ok(msg.result.unwrap_or(Value::Null)),
                                    };
                                    let _ = waiter.send(res);
                                }
                            } else if let Some(e) = msg.error {
                                // id 없는 에러 (hello 이전 거절 등): 대기 중인 모든 호출에 전달
                                for (_, w) in pending.lock().unwrap().drain() {
                                    let _ = w.send(Err(e.clone()));
                                }
                            }
                        }
                        FrameKind::PtyOut if frame.payload.len() == 8 => {
                            // 빈 PtyOut = 데몬이 느린 클라이언트로 보고 구독을 끊음. 받는 중이면 다시 attach해 스냅샷으로 재동기화한다.
                            let Ok((id, _)) = frame.split_id() else { continue };
                            if pty_sinks.lock().unwrap().contains_key(&id) {
                                if let Some(tx) = weak_tx.upgrade() {
                                    // 답은 기다리지 않는다 (pending에 없는 id라 읽기 루프가 버린다).
                                    let rid = next_id.fetch_add(1, Ordering::Relaxed);
                                    let msg = RpcMessage::request(rid, "session.attach", serde_json::json!({ "session_id": id }));
                                    let _ = tx.send(Frame::rpc(msg.to_bytes()));
                                }
                            }
                        }
                        FrameKind::PtyOut | FrameKind::Stream => {
                            let Ok((id, bytes)) = frame.split_id() else { continue };
                            let sinks = if frame.kind == FrameKind::PtyOut { &pty_sinks } else { &stream_sinks };
                            if let Some(s) = sinks.lock().unwrap().get(&id) {
                                let _ = s.send(bytes.to_vec());
                            }
                        }
                        FrameKind::PtyIn => {}
                    }
                }
                // 연결 종료: 대기 중인 호출을 모두 실패시킨다.
                close_pending(&closed, &pending);
                pty_sinks.lock().unwrap().clear();
                stream_sinks.lock().unwrap().clear();
            });
        }

        let mut client = Client {
            tx,
            pending,
            closed,
            next_id,
            events,
            pty_sinks,
            stream_sinks,
            hello: HelloResult { proto: 0, daemon_build: String::new(), pid: 0, client_id: 0, host_name: String::new() },
            _relay: relay,
        };
        let params = HelloParams {
            proto: PROTO_VERSION,
            client: client_kind.to_string(),
            build: BUILD_VERSION.to_string(),
            term_program: std::env::var("TERM_PROGRAM").ok(),
        };
        client.hello = client.call("hello", params).await?;
        Ok(client)
    }

    /// 요청을 보내고 결과를 원하는 타입으로 받는다.
    pub async fn call<P: Serialize, R: DeserializeOwned>(&self, method: &str, params: P) -> Result<R, ClientError> {
        let v = self.call_value(method, serde_json::to_value(params)?).await?;
        Ok(serde_json::from_value(v)?)
    }

    pub async fn call_value(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (wtx, wrx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, wtx);
        // 끊김 표시는 pending 비우기보다 먼저 세워진다. 넣은 뒤에 확인하면 비우기 이후에 넣은 대기자도 놓치지 않는다.
        if *self.closed.borrow() {
            self.pending.lock().unwrap().remove(&id);
            return Err(ClientError::Closed);
        }
        let msg = RpcMessage::request(id, method, params);
        if self.tx.send(Frame::rpc(msg.to_bytes())).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(ClientError::Closed);
        }
        match wrx.await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(ClientError::Rpc(e)),
            Err(_) => Err(ClientError::Closed),
        }
    }

    /// 연결이 끊겼는지 (끊긴 뒤의 호출은 모두 Closed)
    pub fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    /// 연결이 끊길 때까지 기다린다 (이미 끊겼으면 바로 돌아온다). 이벤트 구독은 Client가 모두 drop돼야 닫히므로 끊김은 이것으로 안다.
    pub async fn closed(&self) {
        let _ = self.closed.subscribe().wait_for(|c| *c).await;
    }

    /// 데몬이 보내는 알림(event 등)을 구독한다.
    pub fn subscribe(&self) -> broadcast::Receiver<RpcMessage> {
        self.events.subscribe()
    }

    /// 세션 PTY 출력을 받을 채널을 등록한다. attach 호출 전에 등록해야 스냅샷을 놓치지 않는다.
    pub fn pty_output(&self, session: u64) -> mpsc::UnboundedReceiver<Vec<u8>> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.pty_sinks.lock().unwrap().insert(session, tx);
        rx
    }

    pub fn drop_pty_output(&self, session: u64) {
        self.pty_sinks.lock().unwrap().remove(&session);
    }

    pub fn send_pty_input(&self, session: u64, bytes: &[u8]) -> Result<(), ClientError> {
        self.tx.send(Frame::with_id(FrameKind::PtyIn, session, bytes)).map_err(|_| ClientError::Closed)
    }

    pub fn stream_output(&self, stream: u64) -> mpsc::UnboundedReceiver<Vec<u8>> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.stream_sinks.lock().unwrap().insert(stream, tx);
        rx
    }

    pub fn send_stream(&self, stream: u64, bytes: &[u8]) -> Result<(), ClientError> {
        self.tx.send(Frame::with_id(FrameKind::Stream, stream, bytes)).map_err(|_| ClientError::Closed)
    }
}

/// 연결을 끊긴 것으로 표시하고 대기 중인 호출을 모두 실패시킨다 (표시를 먼저 세운다 — call_value가 이 순서에 기댄다).
fn close_pending(closed: &watch::Sender<bool>, pending: &Pending) {
    closed.send_replace(true);
    pending.lock().unwrap().clear();
}

/// 데몬에 연결하되, 없으면 `daemon_cmd`로 띄우고 소켓이 생길 때까지 기다린다.
pub async fn connect_or_spawn(
    socket: &Path,
    client_kind: &str,
    daemon_cmd: impl FnOnce() -> std::io::Result<()>,
) -> Result<Client, ClientError> {
    match Client::connect(socket, client_kind).await {
        Ok(c) => return Ok(c),
        Err(ClientError::Connect(..)) => {}
        Err(e) => return Err(e),
    }
    daemon_cmd().map_err(|e| ClientError::Connect(socket.to_path_buf(), e))?;
    let mut last = None;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(30)).await;
        match Client::connect(socket, client_kind).await {
            Ok(c) => return Ok(c),
            Err(e @ ClientError::Connect(..)) => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or(ClientError::Closed))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 가짜 데몬: hello에 답한 뒤 클라이언트와 데몬 쪽 읽기·쓰기 끝을 돌려준다.
    async fn fake_daemon() -> (Client, tokio::io::DuplexStream, tokio::io::DuplexStream) {
        let (c_rd, mut d_wr) = tokio::io::duplex(1 << 16);
        let (mut d_rd, c_wr) = tokio::io::duplex(1 << 16);
        let daemon = async move {
            let hello = read_frame(&mut d_rd).await.unwrap().unwrap();
            let msg: RpcMessage = serde_json::from_slice(&hello.payload).unwrap();
            let res = HelloResult { proto: PROTO_VERSION, daemon_build: "t".into(), pid: 1, client_id: 1, host_name: "t".into() };
            let reply = RpcMessage::response(msg.id.unwrap(), serde_json::to_value(res).unwrap());
            write_frame(&mut d_wr, &Frame::rpc(reply.to_bytes())).await.unwrap();
            (d_rd, d_wr)
        };
        let (client, (d_rd, d_wr)) = tokio::join!(Client::connect_io(c_rd, c_wr, "test", None), daemon);
        (client.unwrap(), d_rd, d_wr)
    }

    #[tokio::test]
    async fn call_after_disconnect_returns_closed() {
        let (client, d_rd, d_wr) = fake_daemon().await;
        drop((d_rd, d_wr));
        // 읽기 태스크가 EOF를 보고 pending을 비운 뒤에 호출해도 멈추지 않아야 한다.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let r = tokio::time::timeout(Duration::from_secs(2), client.call_value("ping", Value::Null)).await;
        assert!(matches!(r, Ok(Err(ClientError::Closed))), "{r:?}");
    }

    #[tokio::test]
    async fn closed_resolves_when_the_daemon_goes_away_even_with_clones_alive() {
        let (client, d_rd, d_wr) = fake_daemon().await;
        let _keep = client.clone();
        let _events = client.subscribe();
        let waiting = tokio::spawn({
            let c = client.clone();
            async move { c.closed().await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        drop((d_rd, d_wr));
        tokio::time::timeout(Duration::from_secs(2), waiting).await.unwrap().unwrap();
        // 이미 끊긴 뒤에 기다려도 바로 돌아온다
        tokio::time::timeout(Duration::from_secs(1), client.closed()).await.unwrap();
    }

    #[tokio::test]
    async fn empty_pty_out_triggers_reattach() {
        let (client, mut d_rd, mut d_wr) = fake_daemon().await;
        let _out = client.pty_output(7);
        write_frame(&mut d_wr, &Frame::with_id(FrameKind::PtyOut, 7, &[])).await.unwrap();
        let f = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut d_rd)).await.unwrap().unwrap().unwrap();
        let msg: RpcMessage = serde_json::from_slice(&f.payload).unwrap();
        assert_eq!(msg.method.as_deref(), Some("session.attach"));
        assert_eq!(msg.params.unwrap()["session_id"], 7);
    }
}
