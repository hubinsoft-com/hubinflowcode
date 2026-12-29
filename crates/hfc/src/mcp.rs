// `hfc mcp` — MCP(stdio) 서버: 에이전트가 다른 에이전트를 띄우고·지시하고·기다리게 하는 도구 제공
use std::time::Duration;

use hfc_client::Client;
use hfc_proto::types::{ScreenText, SessionInfo};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn tools() -> Value {
    json!([
        { "name": "hfc_sessions", "description": "List hfc sessions (agents, shells, services) with their workspace and agent status.",
          "inputSchema": { "type": "object", "properties": {} } },
        { "name": "hfc_spawn", "description": "Start a new agent session in an hfc workspace. Returns the session id. Uses the caller's workspace (HFC_WORKSPACE_ID) when workspace_id is omitted.",
          "inputSchema": { "type": "object", "properties": {
              "profile": { "type": "string", "description": "agent profile name, e.g. claude or codex" },
              "prompt": { "type": "string", "description": "first message to send once the agent is up" },
              "workspace_id": { "type": "integer" },
              "argv": { "type": "array", "items": { "type": "string" }, "description": "explicit command instead of a profile" } } } },
        { "name": "hfc_send", "description": "Send text to a session's input (bracketed paste). submit=true presses Enter.",
          "inputSchema": { "type": "object", "required": ["session_id", "text"], "properties": {
              "session_id": { "type": "integer" }, "text": { "type": "string" }, "submit": { "type": "boolean", "default": true } } } },
        { "name": "hfc_read", "description": "Read the current screen text of a session (last N lines).",
          "inputSchema": { "type": "object", "required": ["session_id"], "properties": {
              "session_id": { "type": "integer" }, "lines": { "type": "integer", "default": 60 } } } },
        { "name": "hfc_wait", "description": "Wait until a session reaches one of the given states (done, blocked, idle, exited, working). Event-driven, no polling.",
          "inputSchema": { "type": "object", "required": ["session_id"], "properties": {
              "session_id": { "type": "integer" },
              "until": { "type": "array", "items": { "type": "string" }, "default": ["done", "blocked", "idle", "exited"] },
              "timeout_secs": { "type": "integer", "default": 1800 } } } },
        { "name": "hfc_attention", "description": "Sessions that need a human or orchestrator: blocked first, then done.",
          "inputSchema": { "type": "object", "properties": {} } }
    ])
}

fn text(s: impl Into<String>) -> Value {
    json!({ "content": [{ "type": "text", "text": s.into() }] })
}

fn state_name(info: &SessionInfo) -> String {
    if info.exit_code.is_some() {
        return "exited".into();
    }
    info.status.as_ref().map(|s| serde_json::to_value(s.state).unwrap().as_str().unwrap_or("").to_string()).unwrap_or_else(|| "none".into())
}

async fn call_tool(c: &Client, name: &str, a: &Value) -> anyhow::Result<Value> {
    Ok(match name {
        "hfc_sessions" => {
            let list: Vec<SessionInfo> = c.call("session.list", json!({})).await?;
            let rows: Vec<Value> = list
                .iter()
                .map(|s| json!({ "id": s.id, "name": s.name, "kind": s.kind, "workspace_id": s.workspace_id, "state": state_name(s), "cwd": s.cwd }))
                .collect();
            text(serde_json::to_string_pretty(&rows)?)
        }
        "hfc_spawn" => {
            let ws = a.get("workspace_id").and_then(Value::as_u64).or_else(|| std::env::var("HFC_WORKSPACE_ID").ok().and_then(|s| s.parse().ok()));
            let argv: Vec<String> = a.get("argv").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            let profile = a.get("profile").and_then(Value::as_str);
            let s: SessionInfo = c
                .call("session.spawn", json!({ "workspace_id": ws, "profile": profile, "argv": argv, "kind": "agent", "cols": 120, "rows": 40 }))
                .await?;
            if let Some(p) = a.get("prompt").and_then(Value::as_str) {
                tokio::time::sleep(Duration::from_millis(2500)).await;
                c.call_value("session.send_text", json!({ "session_id": s.id, "text": p, "submit": true })).await?;
            }
            text(format!("started session {} ({})", s.id, s.name))
        }
        "hfc_send" => {
            let sid = a["session_id"].as_u64().unwrap_or(0);
            let submit = a.get("submit").and_then(Value::as_bool).unwrap_or(true);
            c.call_value("session.send_text", json!({ "session_id": sid, "text": a["text"], "submit": submit })).await?;
            text("sent")
        }
        "hfc_read" => {
            let sid = a["session_id"].as_u64().unwrap_or(0);
            let n = a.get("lines").and_then(Value::as_u64).unwrap_or(60) as usize;
            let s: ScreenText = c.call("session.read", json!({ "session_id": sid })).await?;
            let lines: Vec<&str> = s.text.trim_end().lines().collect();
            text(lines[lines.len().saturating_sub(n)..].join("\n"))
        }
        "hfc_wait" => {
            let sid = a["session_id"].as_u64().unwrap_or(0);
            let want: Vec<String> = a.get("until").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_else(|| vec!["done".into(), "blocked".into(), "idle".into(), "exited".into()]);
            let timeout = Duration::from_secs(a.get("timeout_secs").and_then(Value::as_u64).unwrap_or(1800));
            let mut ev = c.subscribe();
            // 이벤트 구독 + 1초마다 재확인: 연결이 끊기면 session.get 이 실패해 에러로 끝난다
            let end = std::time::Instant::now() + timeout;
            loop {
                let info: SessionInfo = c.call("session.get", json!({ "session_id": sid })).await?;
                let st = state_name(&info);
                if want.contains(&st) {
                    break text(st);
                }
                let left = end.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    break text("timeout");
                }
                let _ = tokio::time::timeout(left.min(Duration::from_secs(1)), ev.recv()).await;
            }
        }
        "hfc_attention" => {
            let v = c.call_value("attention.list", json!({})).await?;
            text(serde_json::to_string_pretty(&v)?)
        }
        other => anyhow::bail!("unknown tool {other}"),
    })
}

pub async fn run(c: Client) -> anyhow::Result<()> {
    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("");
        let result: Option<Result<Value, String>> = match method {
            "initialize" => Some(Ok(json!({
                "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "hfc", "version": hfc_proto::BUILD_VERSION },
                "instructions": "hfc tools let you start other coding agents in isolated workspaces, send them instructions, read their screens and wait for them to finish."
            }))),
            "ping" => Some(Ok(json!({}))),
            "tools/list" => Some(Ok(json!({ "tools": tools() }))),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or("");
                let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
                Some(match call_tool(&c, name, &args).await {
                    Ok(v) => Ok(v),
                    Err(e) => Ok(json!({ "content": [{ "type": "text", "text": format!("error: {e}") }], "isError": true })),
                })
            }
            _ if id.is_none() => None, // 알림 (notifications/initialized 등)
            _ => Some(Err(format!("method not found: {method}"))),
        };
        if let (Some(id), Some(r)) = (id, result) {
            let resp = match r {
                Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": e } }),
            };
            out.write_all(format!("{resp}\n").as_bytes()).await?;
            out.flush().await?;
        }
    }
    Ok(())
}
