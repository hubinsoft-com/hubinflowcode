// 원격 접속(hfc serve) 통합 테스트: 가짜 tailscale로 루프백에 열고 실제 TLS로 등록·접속·거부를 확인
#![cfg(unix)]
mod common;

use std::time::Duration;

use common::{TestDaemon, eventually};
use hfc_client::{Client, ClientError};
use hfc_net::{Fingerprint, Identity, NetError, PairCode};
use serde_json::{Value, json};

/// Tailscale 대신 루프백 주소를 알려 주는 스크립트를 쓰고, 포트는 OS가 고르게 한다.
fn fake_tailscale(d: &TestDaemon) {
    std::fs::create_dir_all(d.paths.home()).unwrap();
    let script = d.paths.home().join("fake-tailscale");
    std::fs::write(&script, "#!/bin/sh\necho '{\"BackendState\":\"Running\",\"TailscaleIPs\":[\"127.0.0.1\"]}'\n").unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::write(d.paths.config(), format!("[serve]\nport = 0\ntailscale = \"{}\"\n", script.display())).unwrap();
}

/// 원격 접속을 켜고 열린 주소를 돌려준다.
async fn serve_on(local: &Client) -> String {
    local.call_value("serve.enable", json!({ "on": true })).await.unwrap();
    for _ in 0..250 {
        let st = local.call_value("serve.status", json!({})).await.unwrap();
        if let Some(a) = st["listening"].as_str() {
            return a.to_string();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("serve did not open");
}

async fn pair_code(local: &Client) -> PairCode {
    let r = local.call_value("serve.pair", json!({})).await.unwrap();
    r["code"].as_str().unwrap().parse().unwrap()
}

fn identity() -> (tempfile::TempDir, Identity) {
    let dir = tempfile::tempdir().unwrap();
    let id = Identity::load_or_create(dir.path()).unwrap();
    (dir, id)
}

#[tokio::test(flavor = "multi_thread")]
async fn paired_device_controls_the_daemon_and_others_are_refused() {
    let d = TestDaemon::start().await;
    fake_tailscale(&d);
    let local = d.client().await;
    let addr = serve_on(&local).await;
    let server_fp: Fingerprint = Identity::load_or_create(d.paths.home()).unwrap().fingerprint();

    // 미등록 기기: 코드가 없을 때는 바로 거부
    let (_s, stranger) = identity();
    assert!(matches!(Client::connect_tls(&addr, &stranger, server_fp, "gui").await, Err(ClientError::Net(NetError::Denied))));

    // 틀린 코드는 등록되지 않는다
    let (_l, laptop) = identity();
    let code = pair_code(&local).await;
    let mut wrong = code.clone();
    wrong.secret[0] ^= 1;
    assert!(matches!(hfc_net::pair(&addr, &laptop, &wrong, "laptop").await, Err(NetError::WrongCode)));

    // 다른 서버 지문이 든 코드: TLS에서 끊기고 비밀을 보내지 않는다 (서버의 코드는 그대로 남아 있다)
    let mut other = code.clone();
    other.server[0] ^= 1;
    assert!(matches!(hfc_net::pair(&addr, &laptop, &other, "laptop").await, Err(NetError::Fingerprint)));

    // 맞는 코드로 등록 → 지문 고정 접속
    let fp = hfc_net::pair(&addr, &laptop, &code, "laptop").await.unwrap();
    assert_eq!(fp, server_fp);
    // 코드는 한 번만 쓴다
    let (_o, other_dev) = identity();
    assert!(hfc_net::pair(&addr, &other_dev, &code, "other").await.is_err());

    let remote = Client::connect_tls(&addr, &laptop, fp, "gui").await.unwrap();
    assert!(!remote.hello.host_name.is_empty());
    // 원격에서 워크스페이스를 만들고 셸을 띄워 출력까지 받는다
    let ws_dir = tempfile::tempdir().unwrap();
    let path = std::fs::canonicalize(ws_dir.path()).unwrap();
    let opened: Value = remote.call_value("open", json!({ "path": path, "target": "none" })).await.unwrap();
    let ws_id = opened["workspace"]["id"].as_u64().unwrap();
    let wss = local.call_value("workspace.list", json!({})).await.unwrap();
    assert!(wss.as_array().unwrap().iter().any(|w| w["id"] == ws_id), "{wss}");
    let s = remote.call_value("session.spawn", json!({ "workspace_id": ws_id, "kind": "shell", "argv": ["sh"], "cols": 80, "rows": 24 })).await.unwrap();
    let sid = s["id"].as_u64().unwrap();
    let mut out = remote.pty_output(sid);
    remote.call_value("session.attach", json!({ "session_id": sid })).await.unwrap();
    remote.send_pty_input(sid, b"echo remote-$((40+2))\n").unwrap();
    let mut seen = String::new();
    let got = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(b) = out.recv().await {
            seen.push_str(&String::from_utf8_lossy(&b));
            if seen.contains("remote-42") {
                return true;
            }
        }
        false
    })
    .await;
    assert!(matches!(got, Ok(true)), "{seen}");

    // 원격 접속 설정은 원격에서 바꿀 수 없다
    assert!(remote.call_value("serve.pair", json!({})).await.is_err());
    assert!(remote.call_value("serve.enable", json!({ "on": false })).await.is_err());

    // 등록된 기기가 목록에 있고 접속 중으로 보인다
    let st = local.call_value("serve.status", json!({})).await.unwrap();
    let dev = &st["devices"][0];
    assert_eq!(dev["name"], "laptop");
    assert_eq!(dev["connections"], 1);

    // 서버 지문이 다르면(다른 컴퓨터) 접속하지 않는다
    assert!(matches!(Client::connect_tls(&addr, &laptop, Fingerprint([7; 32]), "gui").await, Err(ClientError::Net(NetError::Fingerprint))));

    // 해제하면 열린 연결이 끊기고 다시 붙을 수 없다
    local.call_value("serve.revoke", json!({ "device": "laptop" })).await.unwrap();
    assert!(eventually(|| async { matches!(remote.call_value("ping", json!({})).await, Err(ClientError::Closed)) }).await);
    assert!(matches!(Client::connect_tls(&addr, &laptop, fp, "gui").await, Err(ClientError::Net(NetError::Denied))));

    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_serve_off_cuts_connections_and_closes_the_port() {
    let d = TestDaemon::start().await;
    fake_tailscale(&d);
    let local = d.client().await;
    let addr = serve_on(&local).await;
    let (_l, laptop) = identity();
    let fp = hfc_net::pair(&addr, &laptop, &pair_code(&local).await, "laptop").await.unwrap();
    let remote = Client::connect_tls(&addr, &laptop, fp, "gui").await.unwrap();

    local.call_value("serve.enable", json!({ "on": false })).await.unwrap();
    assert!(eventually(|| async { matches!(remote.call_value("ping", json!({})).await, Err(ClientError::Closed)) }).await);
    assert!(eventually(|| async { Client::connect_tls(&addr, &laptop, fp, "gui").await.is_err() }).await);
    // 등록은 남아 있어 다시 켜면 코드 없이 붙는다
    let addr2 = serve_on(&local).await;
    let again = Client::connect_tls(&addr2, &laptop, fp, "gui").await.unwrap();
    assert_eq!(again.call_value("ping", json!({})).await.unwrap(), "pong");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lan_mode_listens_without_tailscale() {
    let d = TestDaemon::start().await;
    // Tailscale이 없는 컴퓨터. 모든 주소(0.0.0.0)에 열면 macOS 방화벽이 허용을 물으므로 테스트는 루프백에만 연다
    // (0.0.0.0일 때 알려 주는 LAN 주소 목록은 serve.rs 단위 테스트가 본다)
    std::fs::create_dir_all(d.paths.home()).unwrap();
    std::fs::write(d.paths.config(), "[serve]\nport = 0\ntailscale = \"/nonexistent/tailscale\"\nlan_bind = \"127.0.0.1\"\n").unwrap();
    let local = d.client().await;

    // Tailscale만: 열지 못하고 이유를 알린다
    local.call_value("serve.enable", json!({ "on": true })).await.unwrap();
    let st = eventually_status(&local, |st| !st["error"].is_null()).await;
    assert!(st["listening"].is_null() && st["lan"] == false, "{st}");

    // LAN 허용: Tailscale 없이 열고, 상대가 넣을 주소를 알려 준다
    local.call_value("serve.enable", json!({ "on": true, "lan": true })).await.unwrap();
    let st = eventually_status(&local, |st| !st["listening"].is_null()).await;
    assert_eq!(st["lan"], true);
    assert!(st["error"].is_null(), "{st}");
    let r = local.call_value("serve.pair", json!({})).await.unwrap();
    let addrs: Vec<String> = r["addrs"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect();
    assert!(!addrs.is_empty() && addrs[0] == r["addr"], "{r}");
    assert!(addrs.iter().all(|a| !a.starts_with("0.0.0.0")), "{addrs:?}");
    let code: PairCode = r["code"].as_str().unwrap().parse().unwrap();

    // 알려 준 첫 주소로 등록하고 접속한다
    let (_l, laptop) = identity();
    let fp = hfc_net::pair(&addrs[0], &laptop, &code, "laptop").await.unwrap();
    let remote = Client::connect_tls(&addrs[0], &laptop, fp, "gui").await.unwrap();
    assert_eq!(remote.call_value("ping", json!({})).await.unwrap(), "pong");

    // 설정은 다시 켜도 남는다
    local.call_value("serve.enable", json!({ "on": false })).await.unwrap();
    local.call_value("serve.enable", json!({ "on": true })).await.unwrap();
    let st = eventually_status(&local, |st| !st["listening"].is_null()).await;
    assert_eq!(st["lan"], true);

    // Tailscale만으로 되돌리면 LAN 포트를 닫는다
    local.call_value("serve.enable", json!({ "on": true, "lan": false })).await.unwrap();
    eventually_status(&local, |st| st["listening"].is_null() && !st["error"].is_null()).await;
    assert!(Client::connect_tls(&addrs[0], &laptop, fp, "gui").await.is_err());
}

async fn eventually_status(local: &Client, ok: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..250 {
        let st = local.call_value("serve.status", json!({})).await.unwrap();
        if ok(&st) {
            return st;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("serve status never matched: {}", local.call_value("serve.status", json!({})).await.unwrap());
}
