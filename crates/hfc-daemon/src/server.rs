// 소켓 수락 루프와 연결별 프레임 처리 (hello 핸드셰이크 → RPC 디스패치)
use std::sync::Arc;

use hfc_proto::frame::{Frame, FrameError, FrameKind, MAX_FRAME_LEN, read_frame, write_frame};
use hfc_proto::rpc::{RpcError, RpcMessage};
use hfc_proto::types::{HelloParams, HelloResult};
use hfc_proto::{BUILD_VERSION, PROTO_VERSION};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use hfc_proto::ipc::Listener;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, warn};

use crate::dispatch;
use crate::state::{ClientHandle, DaemonState};

/// 클라이언트별 송신 큐 길이. 넘치면 그 클라이언트는 느린 것으로 본다.
const CLIENT_QUEUE: usize = 4096;

pub async fn accept_loop(mut listener: Listener, state: Arc<DaemonState>) {
    loop {
        tokio::select! {
            res = listener.accept() => match res {
                Ok((rd, wr)) => {
                    let st = state.clone();
                    tokio::spawn(async move {
                        // 로컬 연결은 강제로 끊을 일이 없다
                        let (_keep, never) = oneshot::channel();
                        if let Err(e) = handle_conn(rd, wr, st, Origin::Local, never).await {
                            debug!("connection ended: {e:#}");
                        }
                    });
                }
                Err(e) => warn!("accept failed: {e}"),
            },
            _ = state.wait_shutdown() => break,
        }
    }
}

/// 연결이 들어온 곳. 원격에서는 접속 허용 설정(`serve.*`)을 바꿀 수 없다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Local,
    Remote,
}

/// 연결 하나의 문맥.
pub struct Conn {
    pub client_id: u64,
    pub origin: Origin,
    pub tx: mpsc::Sender<Frame>,
}

impl Conn {
    pub async fn send(&self, msg: &RpcMessage) {
        let _ = self.tx.send(rpc_frame(msg)).await;
    }
}

/// RPC 메시지를 프레임으로 만든다. 최대 프레임 크기를 넘으면 같은 id의 에러 응답으로 바꾼다
/// (쓰기에서 거부되면 응답이 사라져 클라이언트가 답을 기다리며 멈춘다).
fn rpc_frame(msg: &RpcMessage) -> Frame {
    let bytes = msg.to_bytes();
    if bytes.len() as u64 + 1 <= MAX_FRAME_LEN as u64 {
        return Frame::rpc(bytes);
    }
    warn!("rpc message too large ({} bytes), replying with error", bytes.len());
    let err = RpcError::new(RpcError::INTERNAL, format!("response too large ({} bytes)", bytes.len()));
    Frame::rpc(RpcMessage::error_response(msg.id, err).to_bytes())
}

/// `cancel`이 오거나 보내는 쪽이 사라지면 연결을 끊는다 (기기 등록 해제).
pub async fn handle_conn<R, W>(mut rd: R, mut wr: W, state: Arc<DaemonState>, origin: Origin, mut cancel: oneshot::Receiver<()>) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::channel::<Frame>(CLIENT_QUEUE);

    let writer = tokio::spawn(async move {
        while let Some(f) = rx.recv().await {
            match write_frame(&mut wr, &f).await {
                Ok(()) => {}
                // 크기 초과는 아무것도 쓰기 전에 거부된다 — 그 프레임만 버리고 연결은 살린다.
                Err(FrameError::TooLarge(n)) => warn!("dropping oversized frame ({n} bytes)"),
                Err(_) => break,
            }
        }
    });

    // 첫 프레임은 반드시 hello여야 한다.
    let first = tokio::select! {
        f = read_frame(&mut rd) => f?,
        _ = &mut cancel => None,
    };
    let Some(first) = first else { return Ok(()) };
    let conn = match handshake(&first, &state, tx.clone(), origin).await {
        Ok(c) => c,
        Err((id, err)) => {
            let _ = tx.send(Frame::rpc(RpcMessage::error_response(id, err).to_bytes())).await;
            drop(tx);
            let _ = writer.await;
            return Ok(());
        }
    };
    let conn = Arc::new(conn);

    let result = async {
        loop {
            // 끊을 때만 읽기를 버리므로 프레임이 중간에 잘려도 된다
            let frame = tokio::select! {
                f = read_frame(&mut rd) => f?,
                _ = &mut cancel => None,
            };
            let Some(frame) = frame else { break };
            match frame.kind {
                FrameKind::Rpc => {
                    let msg: RpcMessage = match serde_json::from_slice(&frame.payload) {
                        Ok(m) => m,
                        Err(e) => {
                            conn.send(&RpcMessage::error_response(None, RpcError::new(RpcError::PARSE, e.to_string()))).await;
                            continue;
                        }
                    };
                    if msg.is_request() {
                        let st = state.clone();
                        let c = conn.clone();
                        tokio::spawn(async move {
                            let id = msg.id.unwrap();
                            let method = msg.method.clone().unwrap();
                            let params = msg.params.clone().unwrap_or(Value::Null);
                            let reply = match dispatch::call(&st, &c, &method, params).await {
                                Ok(v) => RpcMessage::response(id, v),
                                Err(e) => RpcMessage::error_response(Some(id), e),
                            };
                            c.send(&reply).await;
                        });
                    }
                }
                FrameKind::PtyIn => {
                    let (sid, bytes) = frame.split_id()?;
                    dispatch::pty_input(&state, sid, bytes);
                }
                FrameKind::Stream => {
                    let (sid, bytes) = frame.split_id()?;
                    dispatch::stream_input(&state, conn.client_id, sid, bytes);
                }
                FrameKind::PtyOut => {}
            }
        }
        anyhow::Ok(())
    }
    .await;

    dispatch::client_disconnected(&state, conn.client_id);
    state.remove_client(conn.client_id);
    drop(conn);
    drop(tx);
    writer.abort();
    result
}

async fn handshake(
    first: &Frame,
    state: &Arc<DaemonState>,
    tx: mpsc::Sender<Frame>,
    origin: Origin,
) -> Result<Conn, (Option<u64>, RpcError)> {
    let bad = |id, m: &str| (id, RpcError::new(RpcError::NOT_HANDSHAKEN, m));
    if first.kind != FrameKind::Rpc {
        return Err(bad(None, "first frame must be hello"));
    }
    let msg: RpcMessage = serde_json::from_slice(&first.payload).map_err(|e| (None, RpcError::new(RpcError::PARSE, e.to_string())))?;
    let id = msg.id;
    if msg.method.as_deref() != Some("hello") || id.is_none() {
        return Err(bad(id, "first call must be hello"));
    }
    let params: HelloParams = serde_json::from_value(msg.params.unwrap_or(Value::Null))
        .map_err(|e| (id, RpcError::new(RpcError::INVALID_PARAMS, e.to_string())))?;
    if params.proto != PROTO_VERSION {
        let mut err = RpcError::new(
            RpcError::VERSION_MISMATCH,
            format!(
                "protocol mismatch: client {} ({}), daemon {} ({}). Run `hfc daemon restart`.",
                params.proto, params.build, PROTO_VERSION, BUILD_VERSION
            ),
        );
        err.data = Some(serde_json::json!({ "daemon_proto": PROTO_VERSION, "daemon_build": BUILD_VERSION }));
        return Err((id, err));
    }
    let client_id = state.next_client_id();
    state.register_client(ClientHandle {
        id: client_id,
        kind: params.client.clone(),
        term_program: params.term_program.clone(),
        tx: tx.clone(),
    });
    let result = HelloResult { proto: PROTO_VERSION, daemon_build: BUILD_VERSION.into(), pid: std::process::id(), client_id, host_name: hfc_net::device_name() };
    let reply = RpcMessage::response(id.unwrap(), serde_json::to_value(result).unwrap());
    let _ = tx.send(Frame::rpc(reply.to_bytes())).await;
    Ok(Conn { client_id, origin, tx })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_response_becomes_error() {
        let big = RpcMessage::response(5, Value::String("x".repeat(MAX_FRAME_LEN as usize)));
        let f = rpc_frame(&big);
        assert!(f.payload.len() < 1024);
        let msg: RpcMessage = serde_json::from_slice(&f.payload).unwrap();
        assert_eq!(msg.id, Some(5));
        assert_eq!(msg.error.unwrap().code, RpcError::INTERNAL);

        let small = RpcMessage::response(6, Value::String("ok".into()));
        assert_eq!(rpc_frame(&small).payload, small.to_bytes());
    }
}
