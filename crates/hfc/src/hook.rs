// 에이전트 훅 진입점: stdin JSON을 읽어 데몬에 hook.report로 전달 (실패해도 에이전트를 막지 않는다)
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

pub async fn run(agent: &str, event: Option<&str>) {
    let mut input = String::new();
    let _ = std::io::stdin().take(4 * 1024 * 1024).read_to_string(&mut input);
    let (Ok(sock), Ok(sid)) = (std::env::var("HFC_SOCKET"), std::env::var("HFC_SESSION_ID")) else { return };
    let Ok(sid) = sid.parse::<u64>() else { return };
    let payload: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let event = event
        .map(str::to_string)
        .or_else(|| payload.get("hook_event_name").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_default();
    // 큰 필드(도구 입력·출력)는 보내지 않는다.
    let slim = json!({
        "session_id": payload.get("session_id"),
        "message": payload.get("message"),
        "notification_type": payload.get("notification_type"),
        "tool_name": payload.get("tool_name"),
    });
    let _ = tokio::time::timeout(Duration::from_millis(800), async {
        let c = hfc_client::Client::connect(&PathBuf::from(sock), "hook").await.ok()?;
        c.call_value("hook.report", json!({ "session_id": sid, "agent": agent, "event": event, "payload": slim })).await.ok()
    })
    .await;
}
