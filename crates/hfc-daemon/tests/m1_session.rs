// M1 완료 조건 검증: PTY 세션 실행, attach 스냅샷, 입력·한글, 재접속, resize, 종료 알림
#![cfg(unix)] // sh·zsh로 만든 가짜 에이전트를 쓴다. Windows는 win_port.rs
mod common;

use std::time::Duration;

use common::{TestDaemon, eventually};
use hfc_proto::types::{ScreenText, SessionInfo};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn spawn_attach_input_and_reattach() {
    let d = TestDaemon::start().await;
    let c = d.client().await;

    let info: SessionInfo = c
        .call("session.spawn", json!({ "argv": ["/bin/cat"], "cols": 40, "rows": 10, "cwd": "/tmp" }))
        .await
        .unwrap();
    assert!(info.pid.is_some());

    let mut out = c.pty_output(info.id);
    let _: SessionInfo = c.call("session.attach", json!({ "session_id": info.id })).await.unwrap();
    // 첫 프레임은 스냅샷이다.
    let snap = tokio::time::timeout(Duration::from_secs(2), out.recv()).await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&snap).starts_with("\x1b[0m"));

    c.send_pty_input(info.id, "안녕 hfc\r".as_bytes()).unwrap();
    let ok = eventually(|| async {
        let s: ScreenText = c.call("session.read", json!({ "session_id": info.id })).await.unwrap();
        s.text.matches("안녕 hfc").count() >= 2 // 에코 + cat 출력
    })
    .await;
    assert!(ok, "korean input should echo");

    // 원본 바이트 스트림도 받았는지
    let mut got = Vec::new();
    while let Ok(Some(b)) = tokio::time::timeout(Duration::from_millis(200), out.recv()).await {
        got.extend(b);
    }
    assert!(String::from_utf8_lossy(&got).contains("안녕 hfc"));

    // 다른 클라이언트가 붙으면 스냅샷에 지난 화면이 들어 있어야 한다.
    let c2 = d.client().await;
    let mut out2 = c2.pty_output(info.id);
    let _: SessionInfo = c2.call("session.attach", json!({ "session_id": info.id })).await.unwrap();
    let snap2 = tokio::time::timeout(Duration::from_secs(2), out2.recv()).await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&snap2).contains("안녕 hfc"));

    // resize
    let _: serde_json::Value = c.call("session.resize", json!({ "session_id": info.id, "cols": 100, "rows": 30 })).await.unwrap();
    let s: ScreenText = c.call("session.read", json!({ "session_id": info.id })).await.unwrap();
    assert_eq!((s.cols, s.rows), (100, 30));

    // kill → exited 알림
    let mut ev = c.subscribe();
    let _: serde_json::Value = c.call("session.kill", json!({ "session_id": info.id })).await.unwrap();
    let exited = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let m = ev.recv().await.unwrap();
            if m.method.as_deref() == Some("session.exited") {
                return m;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(exited.params.unwrap()["session_id"], info.id);

    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn send_text_wraps_bracketed_paste_only_when_enabled() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    // 브래킷 붙여넣기를 켜고 입력을 그대로 hexdump 한다.
    let script = r#"printf '\033[?2004h'; stty raw -echo; head -c 40 | od -An -c; sleep 5"#;
    let info: SessionInfo = c.call("session.spawn", json!({ "argv": ["/bin/sh", "-c", script] })).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _: serde_json::Value = c
        .call("session.send_text", json!({ "session_id": info.id, "text": "a\nb", "submit": false }))
        .await
        .unwrap();
    // 40바이트를 채우도록 더 보낸다.
    c.send_pty_input(info.id, &[b'x'; 40]).unwrap();
    let ok = eventually(|| async {
        let s: ScreenText = c.call("session.read", json!({ "session_id": info.id })).await.unwrap();
        s.text.contains("2   0   0   ~")
    })
    .await;
    let s: ScreenText = c.call("session.read", json!({ "session_id": info.id })).await.unwrap();
    assert!(ok, "expected bracketed paste start marker, got:\n{}", s.text);
    assert!(s.text.contains("a  \\r   b"), "newline should become CR:\n{}", s.text);
    d.stop().await;
}

/// 탭을 닫기 전 확인용: 셸 프롬프트면 한가함, 셸에서 프로그램이 돌면 바쁨(명령 포함), 끝난 세션은 한가함
#[tokio::test(flavor = "multi_thread")]
async fn session_busy_reflects_foreground_program() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let s: SessionInfo = c.call("session.spawn", json!({ "argv": ["/bin/zsh", "-f", "-i"], "cwd": "/tmp" })).await.unwrap();
    let busy = |id: u64| {
        let c = &c;
        async move { c.call_value("session.busy", json!({ "session_id": id })).await.unwrap() }
    };
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(busy(s.id).await["busy"], false, "idle prompt");
    c.call_value("session.send_text", json!({ "session_id": s.id, "text": "sleep 30", "submit": true })).await.unwrap();
    assert!(eventually(|| async { busy(s.id).await["busy"] == true }).await, "running sleep");
    assert!(busy(s.id).await["command"].as_str().unwrap_or("").contains("sleep"));
    let done: SessionInfo = c.call("session.spawn", json!({ "argv": ["/bin/sh", "-c", "exit 3"], "cwd": "/tmp" })).await.unwrap();
    assert!(eventually(|| async { busy(done.id).await["busy"] == false }).await);
    d.stop().await;
}
