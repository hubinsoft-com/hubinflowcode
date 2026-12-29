// 자동화 검증: 스케줄(cron마다 새 에이전트, max_runs), 하트비트(기존 에이전트에 재지시, 일시정지)
#![cfg(unix)] // sh·zsh로 만든 가짜 에이전트를 쓴다. Windows는 win_port.rs
mod common;

use std::time::Duration;

use common::{TestDaemon, eventually};
use hfc_proto::types::{ScreenText, SessionInfo};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn schedules_and_heartbeats_fire() {
    // SAFETY: 테스트 시작 시 한 번, 데몬 스레드가 읽기 전에 설정한다
    unsafe { std::env::set_var("HFC_SCHED_TICK_MS", "300") };
    let d = TestDaemon::start().await;
    std::fs::write(d.paths.config(), "[agent.fake]\ncommand = [\"/bin/sh\", \"-c\", \"while read l; do echo got:$l; done\"]\nrules = \"generic\"\n").unwrap();
    let c = d.client().await;

    // 잘못된 cron은 거절
    assert!(c.call_value("schedule.add", json!({ "kind": "schedule", "cron": "nope", "profile": "fake", "prompt": "x" })).await.is_err());

    let r = c.call_value("schedule.add", json!({ "kind": "schedule", "cron": "*/2 * * * * *", "profile": "fake", "prompt": "hello-sched", "max_runs": 1 })).await.unwrap();
    let id = r["id"].as_u64().unwrap();
    let name = format!("sched-{id}");
    // 에이전트가 대기 상태가 된 뒤에 보내므로 몇 초 걸린다
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        eventually(|| async {
            let list: Vec<SessionInfo> = c.call("session.list", json!({})).await.unwrap();
            let Some(s) = list.iter().find(|s| s.name == name) else { return false };
            let t: ScreenText = c.call("session.read", json!({ "session_id": s.id })).await.unwrap();
            t.text.contains("got:hello-sched")
        })
        .await,
        "scheduled agent received prompt"
    );
    tokio::time::sleep(Duration::from_secs(5)).await;
    let list = c.call_value("schedule.list", json!({})).await.unwrap();
    let me = list.as_array().unwrap().iter().find(|s| s["id"] == id).unwrap();
    assert_eq!(me["runs"], 1, "max_runs respected: {me}");
    let sessions: Vec<SessionInfo> = c.call("session.list", json!({})).await.unwrap();
    assert_eq!(sessions.iter().filter(|s| s.name == name).count(), 1);

    // 하트비트: 기존 세션에 주기적으로 프롬프트
    let target: SessionInfo = c.call("session.spawn", json!({ "profile": "fake", "cwd": "/tmp" })).await.unwrap();
    // 로그인 셸 시작 출력이 끝나 대기 상태가 될 때까지 (하트비트는 일하는 중이면 건너뛴다)
    assert!(
        eventually(|| async {
            let s: SessionInfo = c.call("session.get", json!({ "session_id": target.id })).await.unwrap();
            s.status.map(|x| x.state) == Some(hfc_proto::types::AgentState::Idle)
        })
        .await
    );
    assert!(c.call_value("schedule.add", json!({ "kind": "heartbeat", "cron": "*/2 * * * * *", "prompt": "x" })).await.is_err(), "heartbeat needs session");
    let hb = c.call_value("schedule.add", json!({ "kind": "heartbeat", "cron": "*/2 * * * * *", "prompt": "ping-hb", "session_id": target.id })).await.unwrap();
    let hb_id = hb["id"].as_u64().unwrap();
    let ok = eventually(|| async {
        let t: ScreenText = c.call("session.read", json!({ "session_id": target.id })).await.unwrap();
        t.text.contains("got:ping-hb")
    })
    .await;
    let dbg = c.call_value("schedule.list", json!({})).await.unwrap();
    let t: ScreenText = c.call("session.read", json!({ "session_id": target.id })).await.unwrap();
    let ex = c.call_value("status.explain", json!({ "session_id": target.id })).await.unwrap();
    assert!(ok, "heartbeat: {dbg}\nscreen: {}\nexplain: {}", t.text.trim(), ex["text"].as_str().unwrap_or(""));
    c.call_value("schedule.enable", json!({ "id": hb_id, "enabled": false })).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = c.call_value("schedule.list", json!({})).await.unwrap().as_array().unwrap().iter().find(|s| s["id"] == hb_id).unwrap()["runs"].as_u64().unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    let after = c.call_value("schedule.list", json!({})).await.unwrap().as_array().unwrap().iter().find(|s| s["id"] == hb_id).unwrap()["runs"].as_u64().unwrap();
    assert_eq!(before, after, "paused heartbeat does not fire");

    // 수동 실행
    let manual = c.call_value("schedule.run", json!({ "id": hb_id })).await.unwrap();
    assert_eq!(manual["session_id"], target.id);
    c.call_value("schedule.remove", json!({ "id": hb_id })).await.unwrap();
    d.stop().await;
}
