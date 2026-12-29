// M0 완료 조건 검증: 단일 인스턴스, hello 버전 협상, status, shutdown
use std::time::Duration;

use hfc_client::{Client, ClientError};
use hfc_daemon::HfcPaths;
use hfc_proto::frame::{Frame, read_frame, write_frame};
use hfc_proto::rpc::{RpcError, RpcMessage};
use hfc_proto::types::DaemonStatus;
use serde_json::json;

async fn start_daemon() -> (tempfile::TempDir, HfcPaths, tokio::task::JoinHandle<anyhow::Result<()>>) {
    let dir = tempfile::Builder::new().prefix("hfc").tempdir_in(if cfg!(unix) { "/tmp".into() } else { std::env::temp_dir() }).unwrap();
    let paths = HfcPaths::new(dir.path().join("home"));
    let p = paths.clone();
    let handle = tokio::spawn(async move { hfc_daemon::run(p).await });
    for _ in 0..200 {
        if hfc_proto::ipc::exists(&paths.socket()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (dir, paths, handle)
}

#[tokio::test]
async fn hello_status_and_shutdown() {
    let (_dir, paths, handle) = start_daemon().await;
    let c = Client::connect(&paths.socket(), "test").await.unwrap();
    assert_eq!(c.hello.proto, hfc_proto::PROTO_VERSION);
    assert_eq!(c.hello.pid, std::process::id());

    let c2 = Client::connect(&paths.socket(), "test").await.unwrap();
    assert_ne!(c.hello.client_id, c2.hello.client_id);

    let s: DaemonStatus = c.call("daemon.status", json!({})).await.unwrap();
    assert_eq!(s.clients, 2);

    let err = c.call_value("no.such.method", json!({})).await.unwrap_err();
    assert!(matches!(err, ClientError::Rpc(RpcError { code: RpcError::METHOD_NOT_FOUND, .. })));

    let _ = c.call_value("daemon.shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(3), handle).await.unwrap().unwrap().unwrap();
    // Windows의 파이프는 붙어 있는 클라이언트가 닫힐 때까지 이름이 남는다
    #[cfg(unix)]
    assert!(!paths.socket().exists());
}

#[tokio::test]
async fn second_daemon_refuses_while_first_holds_lock() {
    let (_dir, paths, handle) = start_daemon().await;
    let err = hfc_daemon::run(paths.clone()).await.unwrap_err();
    assert!(err.to_string().contains("already running"), "{err}");
    // 첫 데몬은 계속 살아 있어야 한다.
    Client::connect(&paths.socket(), "test").await.unwrap();
    let c = Client::connect(&paths.socket(), "test").await.unwrap();
    let _ = c.call_value("daemon.shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(3), handle).await.unwrap().unwrap().unwrap();
}

async fn raw_first_call(paths: &HfcPaths, msg: RpcMessage) -> RpcMessage {
    let (mut rd, mut wr) = hfc_proto::ipc::connect(&paths.socket()).await.unwrap();
    write_frame(&mut wr, &Frame::rpc(msg.to_bytes())).await.unwrap();
    let f = read_frame(&mut rd).await.unwrap().unwrap();
    serde_json::from_slice(&f.payload).unwrap()
}

#[tokio::test]
async fn rejects_version_mismatch_and_missing_hello() {
    let (_dir, paths, handle) = start_daemon().await;

    let reply = raw_first_call(
        &paths,
        RpcMessage::request(1, "hello", json!({"proto": 999, "client": "old", "build": "0.0.0"})),
    )
    .await;
    let err = reply.error.unwrap();
    assert_eq!(err.code, RpcError::VERSION_MISMATCH);
    assert!(err.message.contains("hfc daemon restart"));

    let reply = raw_first_call(&paths, RpcMessage::request(1, "daemon.status", json!({}))).await;
    assert_eq!(reply.error.unwrap().code, RpcError::NOT_HANDSHAKEN);

    let c = Client::connect(&paths.socket(), "test").await.unwrap();
    let _ = c.call_value("daemon.shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(3), handle).await.unwrap().unwrap().unwrap();
}
