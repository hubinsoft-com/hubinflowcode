// 스케줄(cron마다 새 에이전트)·하트비트(cron마다 기존 에이전트에 다시 지시) 실행기
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local, TimeZone};
use croner::Cron;
use hfc_proto::rpc::RpcError;
use hfc_proto::types::{AgentState, CreateWorkspaceParams};
use serde_json::{Value, json};

use crate::state::DaemonState;

/// cron 식 검증 + 다음 실행 시각 (5필드 분 단위, 6필드 초 단위 모두 허용)
pub fn next_run(expr: &str, after: DateTime<Local>) -> Result<DateTime<Local>, RpcError> {
    let cron = Cron::from_str(expr).map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, format!("bad cron '{expr}': {e}")))?;
    cron.find_next_occurrence(&after, false).map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, e.to_string()))
}

fn ts(dt: DateTime<Local>) -> i64 {
    dt.timestamp()
}

/// 주기적으로(기본 15초, HFC_SCHED_TICK_MS로 변경) 실행할 것을 찾는다.
pub async fn run(state: Arc<DaemonState>) {
    let ms = std::env::var("HFC_SCHED_TICK_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(15_000u64);
    let mut tick = tokio::time::interval(Duration::from_millis(ms));
    loop {
        tick.tick().await;
        let now = Local::now();
        let due = state.store.due_schedules(ts(now)).unwrap_or_default();
        for s in due {
            let id = s["id"].as_u64().unwrap_or(0);
            // 다음 실행 시각을 먼저 기록해 중복 실행을 막는다
            let next = next_run(s["cron"].as_str().unwrap_or(""), now).map(ts).unwrap_or(i64::MAX);
            let _ = state.store.schedule_ran(id, ts(now), next);
            let st = state.clone();
            tokio::spawn(async move {
                let res = fire(&st, &s).await;
                let msg = match &res {
                    Ok(v) if v.get("prompt_not_sent").is_some() || v.get("skipped").is_some() => format!("warn {v}"),
                    Ok(v) => format!("ok {v}"),
                    Err(e) => format!("error {}", e.message),
                };
                let _ = st.store.schedule_log(id, &msg);
                st.store.log_event("schedule.fire", &format!("schedule:{id}"), &json!({ "result": msg }));
                st.broadcast("schedule.updated", json!({ "id": id }));
            });
        }
    }
}

/// 한 번 실행한다 (스케줄: 새 에이전트 / 하트비트: 기존 세션에 프롬프트).
pub async fn fire(state: &Arc<DaemonState>, s: &Value) -> Result<Value, RpcError> {
    let prompt = s["prompt"].as_str().unwrap_or("").to_string();
    match s["kind"].as_str() {
        Some("heartbeat") => {
            let sid = s["session_id"].as_u64().ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "heartbeat without session"))?;
            let sess = state.sessions.get(sid).filter(|x| x.is_running()).ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, format!("session {sid} is not running")))?;
            // 입력을 기다리는 대기 상태일 때만 보낸다. 일하는 중이면 방해하고, 권한·확인 대화상자(blocked)에
            // 보내면 프롬프트와 Enter가 승인으로 들어가며, 에이전트가 아닌 셸이면 명령으로 실행된다.
            match crate::status_engine::status_of(state, sid).map(|x| x.state) {
                Some(AgentState::Idle) | Some(AgentState::Done) => {}
                Some(AgentState::Working) => return Ok(json!({ "skipped": "agent is working" })),
                Some(AgentState::Blocked) => return Ok(json!({ "skipped": "agent is waiting for a human (blocked)" })),
                other => return Ok(json!({ "skipped": format!("not an idle agent ({other:?})") })),
            }
            let p = prompt.clone();
            tokio::task::spawn_blocking(move || sess.send_text(&p, true)).await.map_err(|e| RpcError::new(RpcError::INTERNAL, e.to_string()))?.map_err(|e| RpcError::new(RpcError::INTERNAL, e.to_string()))?;
            Ok(json!({ "session_id": sid }))
        }
        _ => {
            // 스케줄: (선택) 새 worktree → 에이전트 실행 → 준비되면 프롬프트
            let mut ws_id = s["workspace_id"].as_u64();
            if s["new_worktree"].as_bool().unwrap_or(false) {
                let base_ws = state.workspaces().workspace(ws_id.unwrap_or(0))?;
                let n = s["runs"].as_u64().unwrap_or(0) + 1;
                let branch = format!("hfc/sched-{}-{}", s["id"].as_u64().unwrap_or(0), n);
                let st = state.clone();
                let p = CreateWorkspaceParams { project_id: base_ws.project_id, branch: Some(branch), base: None };
                let ws = tokio::task::spawn_blocking(move || {
                    let w = st.workspaces();
                    let project = w.project(p.project_id)?;
                    w.create_worktree(&project, p.branch.as_deref().unwrap(), None)
                })
                .await
                .map_err(|e| RpcError::new(RpcError::INTERNAL, e.to_string()))??;
                state.broadcast(hfc_proto::types::ws_events::WORKSPACE_UPDATED, serde_json::to_value(&ws).unwrap());
                ws_id = Some(ws.id);
            }
            let spawn = json!({ "workspace_id": ws_id, "profile": s["profile"], "kind": "agent", "name": format!("sched-{}", s["id"]), "cols": 120, "rows": 40 });
            let info = crate::dispatch::spawn_internal(state, spawn).await?;
            let sid = info.id;
            // 에이전트가 입력을 기다리는 대기 상태가 될 때까지 기다렸다가 보낸다 (최대 60초).
            // 시작 화면에서 신뢰·권한 대화상자(blocked)에 걸리면 프롬프트를 보내지 않는다 — Enter가 승인으로 들어가기 때문.
            let started = std::time::Instant::now();
            let ready = loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let Some(sess) = state.sessions.get(sid) else { break Err("agent exited at startup") };
                if !sess.is_running() {
                    break Err("agent exited at startup");
                }
                let quiet = sess.last_output().elapsed() > Duration::from_secs(2);
                match crate::status_engine::status_of(state, sid).map(|x| x.state) {
                    Some(AgentState::Idle) | Some(AgentState::Done) => break Ok(()),
                    Some(AgentState::Blocked) if started.elapsed() > Duration::from_secs(2) => break Err("agent is waiting for a human at startup (blocked)"),
                    // 시작 화면이 아무것도 안 그리는 에이전트는 상태가 생기지 않는다 — 조용하면 준비된 것으로 본다
                    None | Some(AgentState::Unknown) if quiet && started.elapsed() > Duration::from_secs(3) => break Ok(()),
                    _ => {}
                }
                if started.elapsed() > Duration::from_secs(60) {
                    break Err("agent did not become idle within 60s");
                }
            };
            match ready {
                Ok(()) if !prompt.is_empty() => {
                    if let Some(sess) = state.sessions.get(sid) {
                        let p = prompt.clone();
                        let _ = tokio::task::spawn_blocking(move || sess.send_text(&p, true)).await;
                    }
                    Ok(json!({ "session_id": sid, "workspace_id": ws_id }))
                }
                Ok(()) => Ok(json!({ "session_id": sid, "workspace_id": ws_id })),
                Err(why) => Ok(json!({ "session_id": sid, "workspace_id": ws_id, "prompt_not_sent": why })),
            }
        }
    }
}

/// 사람이 읽을 다음 실행 시각
pub fn fmt_ts(t: i64) -> String {
    Local.timestamp_opt(t, 0).single().map(|d| d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_next() {
        let base = Local.with_ymd_and_hms(2026, 12, 10, 9, 7, 0).unwrap();
        let n = next_run("*/15 * * * *", base).unwrap();
        assert_eq!(n.format("%H:%M").to_string(), "09:15");
        let n = next_run("0 9 * * 1-5", base).unwrap();
        assert_eq!(n.format("%m-%d %H:%M").to_string(), "12-11 09:00");
        assert!(next_run("not a cron", base).is_err());
    }
}
