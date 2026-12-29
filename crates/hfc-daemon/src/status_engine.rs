// 상태 엔진 런타임: 출력·훅 신호를 받아 판정하고, 변경을 알리고, OS 알림을 보낸다
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hfc_proto::types::{AgentState, SessionStatus, StatusSource, events};
use serde_json::json;

use crate::session::Session;
use crate::state::DaemonState;
use crate::status::{Tracker, claude_hook_state, detect_set, match_rules, process_cmdline};
use crate::user_config::UserConfig;

/// 출력이 들어와 다시 판정해야 하는 세션들
#[derive(Default)]
pub struct Dirty(pub Mutex<HashSet<u64>>);

pub fn status_of(state: &DaemonState, session_id: u64) -> Option<SessionStatus> {
    let map = state.status.map.lock().unwrap();
    let t = map.get(&session_id)?;
    if t.agent.is_none() && t.state == AgentState::Unknown {
        return None;
    }
    Some(t.snapshot())
}

/// 새 세션의 추적기를 만든다 (프로필이 있으면 그 에이전트로 시작).
pub fn register(state: &DaemonState, session_id: u64, profile_agent: Option<String>) {
    let mut t = Tracker::new(profile_agent.clone());
    t.pinned = profile_agent.is_some();
    state.status.map.lock().unwrap().insert(session_id, t);
}

pub fn forget(state: &DaemonState, session_id: u64) {
    state.status.map.lock().unwrap().remove(&session_id);
}

/// 주기적으로 세션을 판정하는 루프 (출력이 있던 세션은 250ms, 나머지는 1초마다).
pub async fn run(state: Arc<DaemonState>) {
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut n: u64 = 0;
    loop {
        tick.tick().await;
        n += 1;
        let dirty: HashSet<u64> = std::mem::take(&mut *state.dirty.0.lock().unwrap());
        let full = n % 4 == 0;
        let sessions = state.sessions.list();
        let st = state.clone();
        let targets: Vec<Arc<Session>> = sessions.into_iter().filter(|s| s.is_running() && (full || dirty.contains(&s.id))).collect();
        if targets.is_empty() {
            continue;
        }
        let _ = tokio::task::spawn_blocking(move || {
            for s in targets {
                evaluate(&st, &s);
            }
        })
        .await;
    }
}

/// 셸 세션 안에서 직접 띄운 에이전트를 저장소에 기록한다 — 데몬이 꺼질 때(종료·재부팅) 떠 있던 에이전트는
/// 일하는 중이 아니어도 다음 실행에서 "중단된 에이전트"로 재개할 수 있게. 재개 명령이 있는 프로필과 이름이 같을 때만.
/// claude는 대화 ID를 10초마다 다시 찾는다 (새 대화·/clear로 바뀔 수 있다).
fn track_shell_agent(state: &Arc<DaemonState>, s: &Arc<Session>, detected: Option<&str>, fg: Option<&(i32, String)>) {
    let recorded = state.status.map.lock().unwrap().get(&s.id).map(|t| t.recorded_agent.clone());
    let Some(recorded) = recorded else { return };
    if recorded.as_deref() != detected {
        let resumable = detected.filter(|name| UserConfig::load(&state.paths).agent.get(*name).map(|p| !p.resume.is_empty()).unwrap_or(false));
        if recorded.as_deref() != resumable {
            let _ = state.store.set_shell_agent(s.id, resumable);
        }
        if let Some(t) = state.status.map.lock().unwrap().get_mut(&s.id) {
            // 재개할 수 없는 에이전트면 감지 결과를 기록한 것으로 보고 매번 설정을 다시 읽지 않는다
            t.recorded_agent = detected.map(str::to_string);
            t.agent_session_id = None;
            t.resume_probe = None;
        }
    }
    let (Some("claude"), Some((pid, cmd))) = (detected, fg) else { return };
    let exclude: std::collections::HashSet<String> = {
        let mut map = state.status.map.lock().unwrap();
        let Some(t) = map.get_mut(&s.id) else { return };
        if t.resume_probe.is_some_and(|p| p.elapsed() < Duration::from_secs(10)) {
            return;
        }
        t.resume_probe = Some(std::time::Instant::now());
        map.iter().filter(|(id, _)| **id != s.id).filter_map(|(_, t)| t.agent_session_id.clone()).collect()
    };
    let Some(id) = crate::agent_resume::discover_claude_session(*pid, cmd, &exclude) else { return };
    let mut map = state.status.map.lock().unwrap();
    if let Some(t) = map.get_mut(&s.id) {
        if t.agent_session_id.as_deref() != Some(id.as_str()) {
            t.agent_session_id = Some(id.clone());
            let _ = state.store.set_agent_session_id(s.id, &id);
        }
    }
}

/// 세션 하나를 판정한다: 에이전트 감지 → 화면 규칙 → 추정.
pub fn evaluate(state: &Arc<DaemonState>, s: &Arc<Session>) {
    // 포그라운드 프로세스로 에이전트를 감지한다 (셸에서 직접 실행한 경우).
    let fg = s.foreground_pid();
    let profile_agent = s.profile.clone();
    let mut detected: Option<String> = None;
    let mut fg_cmd: Option<(i32, String)> = None;
    if let Some(pid) = fg {
        let cached = state.status.map.lock().unwrap().get(&s.id).and_then(|t| t.fg_cache.clone());
        let cmdline = match cached {
            Some((p, c)) if p == pid => Some(c),
            _ => {
                let c = process_cmdline(pid);
                if let Some(c) = &c {
                    if let Some(t) = state.status.map.lock().unwrap().get_mut(&s.id) {
                        t.fg_cache = Some((pid, c.clone()));
                    }
                }
                c
            }
        };
        if let Some(c) = cmdline {
            let rules = state.rules.lock().unwrap();
            detected = detect_set(&rules, &c).map(|r| r.name.clone());
            fg_cmd = Some((pid, c));
        }
    }
    if profile_agent.is_none() {
        track_shell_agent(state, s, detected.as_deref(), fg_cmd.as_ref());
    }

    let change = {
        let mut map = state.status.map.lock().unwrap();
        let Some(t) = map.get_mut(&s.id) else { return };
        // 프로필·훅으로 정해진 에이전트가 우선. 셸 세션은 포그라운드 감지 결과를 따른다.
        let agent = if t.pinned { t.agent.clone() } else { profile_agent.clone().or(detected.clone()) };
        if t.agent != agent && !t.pinned {
            t.agent = agent.clone();
            if agent.is_none() {
                // 에이전트가 끝나고 셸로 돌아옴
                let ch = t.set(AgentState::Unknown, StatusSource::Guess, None);
                drop(map);
                if ch.is_some() {
                    publish(state, s, None);
                }
                return;
            }
        }
        let rules_name = t.agent.as_deref().and_then(|a| {
            let rules = state.rules.lock().unwrap();
            if rules.iter().any(|r| r.name == a) { Some(a.to_string()) } else { detected.clone() }
        });
        let rules = state.rules.lock().unwrap();
        let set = rules_name.as_deref().and_then(|n| rules.iter().find(|r| r.name == n));
        let matched = set.and_then(|set| match_rules(set, |lines| s.bottom_lines(lines)).map(|r| (r, set.name.as_str())));
        t.apply_weak(matched, s.last_output())
    };
    if let Some((prev, worked)) = change {
        on_change(state, s, prev, worked);
    }
}

/// 훅 이벤트를 반영한다.
pub fn hook_report(state: &Arc<DaemonState>, session_id: u64, agent: &str, event: &str, payload: &serde_json::Value) {
    let Some(s) = state.sessions.get(session_id) else { return };
    let new_state = match agent {
        "claude" => claude_hook_state(event, payload),
        _ => None,
    };
    let change = {
        let mut map = state.status.map.lock().unwrap();
        let t = map.entry(session_id).or_insert_with(|| Tracker::new(Some(agent.to_string())));
        if t.agent.is_none() || !t.pinned {
            t.agent = Some(agent.to_string());
        }
        t.pinned = true;
        t.last_hook_event = Some(event.to_string());
        if let Some(id) = payload.get("session_id").and_then(|v| v.as_str()) {
            if t.agent_session_id.as_deref() != Some(id) {
                let _ = state.store.set_agent_session_id(session_id, id);
            }
            t.agent_session_id = Some(id.to_string());
        }
        match new_state {
            Some(ns) => t.set(ns, StatusSource::Hook, Some(format!("hook {event}"))),
            None => None,
        }
    };
    // 턴 시작 → 체크포인트 ("이번 턴" 리뷰·되돌리기 기준)
    if event == "UserPromptSubmit" {
        if let Some(ws) = s.workspace_id.and_then(|id| state.store.workspace(id).ok().flatten()) {
            let label = format!("turn start ({})", s.name);
            std::thread::spawn(move || {
                let _ = crate::checkpoint::create(std::path::Path::new(&ws.path), ws.id, &label);
            });
        }
    }
    if let Some((prev, worked)) = change {
        on_change(state, &s, prev, worked);
    }
}

/// 프로그램 자가 보고 (`hfc status set`)
pub fn self_report(state: &Arc<DaemonState>, session_id: u64, new_state: AgentState, detail: Option<String>) {
    let Some(s) = state.sessions.get(session_id) else { return };
    let change = {
        let mut map = state.status.map.lock().unwrap();
        let t = map.entry(session_id).or_insert_with(|| Tracker::new(None));
        if t.agent.is_none() {
            t.agent = Some(s.name.clone());
        }
        t.pinned = true;
        t.set(new_state, StatusSource::Report, detail)
    };
    if let Some((prev, worked)) = change {
        on_change(state, &s, prev, worked);
    }
}

pub fn exited(state: &Arc<DaemonState>, session_id: u64, code: i32) {
    let Some(s) = state.sessions.get(session_id) else { return };
    let change = {
        let mut map = state.status.map.lock().unwrap();
        let Some(t) = map.get_mut(&session_id) else { return };
        if t.agent.is_none() {
            return;
        }
        t.set(AgentState::Exited, StatusSource::Guess, Some(format!("exit {code}")))
    };
    if change.is_some() {
        publish(state, &s, status_of(state, session_id));
    }
}

/// 사용자가 세션을 봤다 → done을 idle로.
pub fn seen(state: &Arc<DaemonState>, session_id: u64) {
    let Some(s) = state.sessions.get(session_id) else { return };
    let changed = {
        let mut map = state.status.map.lock().unwrap();
        let Some(t) = map.get_mut(&session_id) else { return };
        if t.state == AgentState::Done {
            let src = t.source;
            t.set(AgentState::Idle, src, Some("seen".into())).is_some()
        } else {
            false
        }
    };
    if changed {
        publish(state, &s, status_of(state, session_id));
    }
}

fn publish(state: &DaemonState, s: &Session, status: Option<SessionStatus>) {
    state.broadcast(events::SESSION_STATUS, json!({ "session_id": s.id, "status": status }));
}

fn on_change(state: &Arc<DaemonState>, s: &Arc<Session>, prev: AgentState, worked: Duration) {
    let snap = status_of(state, s.id);
    let Some(cur) = snap.clone() else {
        publish(state, s, None);
        return;
    };
    state.store.log_event("status", &format!("session:{}", s.id), &json!({ "from": format!("{prev:?}"), "to": format!("{:?}", cur.state) }));

    // 지금 보고 있으면 done은 바로 idle로, 알림도 없음
    let watched = state.is_watched(s.id);
    if watched && cur.state == AgentState::Done {
        seen(state, s.id);
        return;
    }
    publish(state, s, snap);
    if watched {
        return;
    }
    let notify = match cur.state {
        AgentState::Blocked => Some(("입력이 필요합니다", "Glass")),
        AgentState::Done if worked >= Duration::from_secs(3) || cur.source == StatusSource::Hook => Some(("작업을 마쳤습니다", "")),
        _ => None,
    };
    if let Some((msg, sound)) = notify {
        let cfg = UserConfig::load(&state.paths);
        if cfg.notify.os {
            let ws = s.workspace_id.and_then(|id| state.store.workspace(id).ok().flatten()).map(|w| w.name).unwrap_or_default();
            let agent = cur.agent.clone().unwrap_or_else(|| s.name.clone());
            os_notify(&format!("{agent} — {msg}"), &ws, sound);
        }
    }
}

/// OS 알림 (macOS 알림 센터, Windows 토스트)
pub fn os_notify(title: &str, subtitle: &str, sound: &str) {
    crate::platform::os_notify(title, subtitle, sound)
}

/// 주의가 필요한 세션 목록: blocked 먼저, 그다음 done, 각각 오래된 순.
pub fn attention(state: &DaemonState) -> Vec<(u64, AgentState, u64)> {
    let map = state.status.map.lock().unwrap();
    let mut v: Vec<(u64, AgentState, u64)> = map
        .iter()
        .filter(|(_, t)| matches!(t.state, AgentState::Blocked | AgentState::Done))
        .map(|(id, t)| (*id, t.state, t.since_ms))
        .collect();
    v.sort_by_key(|(_, st, since)| (if *st == AgentState::Blocked { 0 } else { 1 }, *since));
    v
}

pub fn explain(state: &DaemonState, s: &Session) -> String {
    let mut out = String::new();
    let map = state.status.map.lock().unwrap();
    let t = map.get(&s.id);
    out.push_str(&format!("session {} ({}) profile={:?}\n", s.id, s.name, s.profile));
    if let Some(pid) = s.foreground_pid() {
        out.push_str(&format!("foreground pid {pid}: {}\n", process_cmdline(pid).unwrap_or_default()));
    }
    match t {
        Some(t) => {
            out.push_str(&format!("agent: {:?}\nstate: {:?} (source {:?}, {}s ago)\n", t.agent, t.state, t.source, t.since.elapsed().as_secs()));
            out.push_str(&format!("detail: {}\n", t.detail.clone().unwrap_or_default()));
            out.push_str(&format!("last hook event: {:?}\nagent session id: {:?}\n", t.last_hook_event, t.agent_session_id));
            out.push_str(&format!("last strong signal: {:?}\n", t.last_strong.map(|x| format!("{}s ago", x.elapsed().as_secs()))));
        }
        None => out.push_str("no tracker\n"),
    }
    out.push_str(&format!("last output: {}ms ago\n", s.last_output().elapsed().as_millis()));
    let rules = state.rules.lock().unwrap();
    if let Some(name) = t.and_then(|t| t.agent.clone()) {
        if let Some(set) = rules.iter().find(|r| r.name == name) {
            out.push_str(&format!("rules: {name}\n"));
            for r in &set.rules {
                let hit = r.re.is_match(&s.bottom_lines(r.lines));
                out.push_str(&format!("  [{}] {:?} bottom:{} /{}/\n", if hit { "x" } else { " " }, r.state, r.lines, r.src));
            }
        }
    }
    out
}
