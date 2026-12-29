// M3 완료 조건 검증: 화면 규칙 판정, 훅 이벤트 상태, 주의 목록 순서, 보면 done→idle
#![cfg(unix)] // sh·zsh로 만든 가짜 에이전트를 쓴다. Windows는 win_port.rs
mod common;

use std::time::Duration;

use common::{TestDaemon, eventually};
use hfc_proto::types::{AgentState, SessionInfo, StatusSource};
use serde_json::json;

async fn state_of(c: &hfc_client::Client, id: u64) -> Option<(AgentState, StatusSource)> {
    let s: SessionInfo = c.call("session.get", json!({ "session_id": id })).await.unwrap();
    s.status.map(|st| (st.state, st.source))
}

#[tokio::test(flavor = "multi_thread")]
async fn screen_rules_detect_blocked_prompt() {
    let d = TestDaemon::start().await;
    // 가짜 에이전트 프로필: 일하는 척 출력하다가 (y/n) 프롬프트에서 멈춘다
    let script = d._dir.path().join("fake-agent.sh");
    std::fs::write(&script, "for i in 1 2 3 4 5 6; do echo working $i; sleep 0.2; done\nprintf 'Apply changes? (y/n) '\nread ans\necho \"got $ans\"\nsleep 30\n").unwrap();
    std::fs::create_dir_all(d.paths.home()).unwrap();
    std::fs::write(
        d.paths.config(),
        format!("[agent.fake]\ncommand = [\"/bin/sh\", \"{}\"]\nrules = \"generic\"\n", script.display()),
    )
    .unwrap();
    let c = d.client().await;
    let s: SessionInfo = c.call("session.spawn", json!({ "profile": "fake", "cwd": "/tmp" })).await.unwrap();
    assert_eq!(s.kind, hfc_proto::types::SessionKind::Agent);

    let mut ev = c.subscribe();
    assert!(eventually(|| async { state_of(&c, s.id).await.map(|x| x.0) == Some(AgentState::Working) }).await, "should guess working");
    assert!(
        eventually(|| async { state_of(&c, s.id).await == Some((AgentState::Blocked, StatusSource::Rule)) }).await,
        "should detect blocked via rule"
    );
    // 상태 변경 알림이 왔는지
    let mut saw = false;
    while let Ok(Ok(m)) = tokio::time::timeout(Duration::from_millis(50), ev.recv()).await {
        if m.method.as_deref() == Some("session.status") {
            saw = true;
        }
    }
    assert!(saw);

    let explain = c.call_value("status.explain", json!({ "session_id": s.id })).await.unwrap();
    assert!(explain["text"].as_str().unwrap().contains("[x] Blocked"), "{}", explain["text"]);

    // 답하면 blocked에서 벗어난다 (출력 → working 추정 → 조용해지면 done)
    let _: serde_json::Value = c.call("session.send_text", json!({ "session_id": s.id, "text": "y", "submit": true })).await.unwrap();
    assert!(eventually(|| async { state_of(&c, s.id).await.map(|x| x.0) != Some(AgentState::Blocked) }).await);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hook_events_attention_and_seen() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let a: SessionInfo = c.call("session.spawn", json!({ "argv": ["/bin/sh", "-c", "sleep 30"] })).await.unwrap();
    let b: SessionInfo = c.call("session.spawn", json!({ "argv": ["/bin/sh", "-c", "sleep 30"] })).await.unwrap();
    // 셸은 에이전트가 아니므로 상태 없음
    assert_eq!(state_of(&c, a.id).await, None);

    let hook = |sid: u64, ev: &str| json!({ "session_id": sid, "agent": "claude", "event": ev, "payload": { "session_id": "abc-123" } });
    c.call_value("hook.report", hook(a.id, "UserPromptSubmit")).await.unwrap();
    assert_eq!(state_of(&c, a.id).await, Some((AgentState::Working, StatusSource::Hook)));
    c.call_value("hook.report", hook(a.id, "Stop")).await.unwrap();
    c.call_value("hook.report", hook(b.id, "PermissionRequest")).await.unwrap();
    assert_eq!(state_of(&c, a.id).await.unwrap().0, AgentState::Done);
    assert_eq!(state_of(&c, b.id).await.unwrap().0, AgentState::Blocked);

    // 주의 목록: blocked가 done보다 먼저
    let att = c.call_value("attention.list", json!({})).await.unwrap();
    let ids: Vec<u64> = att.as_array().unwrap().iter().map(|x| x["session_id"].as_u64().unwrap()).collect();
    assert_eq!(ids, vec![b.id, a.id]);

    // 화면 규칙(추정)이 훅 상태를 덮지 않는다
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(state_of(&c, b.id).await, Some((AgentState::Blocked, StatusSource::Hook)));

    // 사용자가 a를 보면 done → idle
    c.call_value("client.focus", json!({ "session_id": a.id, "app_active": true })).await.unwrap();
    assert_eq!(state_of(&c, a.id).await.unwrap().0, AgentState::Idle);
    // 보고 있는 세션의 새 done은 바로 idle
    c.call_value("hook.report", hook(a.id, "UserPromptSubmit")).await.unwrap();
    c.call_value("hook.report", hook(a.id, "Stop")).await.unwrap();
    assert_eq!(state_of(&c, a.id).await.unwrap().0, AgentState::Idle);

    let explain = c.call_value("status.explain", json!({ "session_id": a.id })).await.unwrap();
    assert!(explain["text"].as_str().unwrap().contains("abc-123"));

    // 자가 보고
    c.call_value("status.set", json!({ "session_id": b.id, "state": "working", "detail": "build" })).await.unwrap();
    assert_eq!(state_of(&c, b.id).await, Some((AgentState::Working, StatusSource::Report)));
    d.stop().await;
}
