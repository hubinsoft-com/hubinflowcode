// 에이전트 상태 엔진: 훅 > 자가 보고 > 화면 규칙 > 추정 순으로 상태를 판정한다
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hfc_proto::types::{AgentState, SessionStatus, StatusSource};
use regex::Regex;
use serde::Deserialize;

use crate::paths::HfcPaths;

/// 훅·자가 보고가 이 시간 안에 있었으면 낮은 순위 근거(규칙·추정)로 덮지 않는다.
const STRONG_TTL: Duration = Duration::from_secs(30);
/// 출력이 이 시간 안에 있었으면 "일하는 중"으로 추정한다.
const ACTIVE_WINDOW: Duration = Duration::from_millis(1500);
/// 추정 working이 이 시간 이상 조용하면 턴이 끝난 것으로 본다.
const QUIET_DONE: Duration = Duration::from_secs(3);
/// 이보다 짧게 일하고 조용해지면 done 대신 idle
const MIN_WORK: Duration = Duration::from_secs(2);

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ---------------- 화면 규칙 ----------------

#[derive(Debug, Deserialize)]
struct RuleFile {
    #[serde(default)]
    rule: Vec<RuleDef>,
    /// 이 규칙 세트를 쓸 프로세스 이름·명령 일부 (자동 감지용)
    #[serde(default)]
    detect: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RuleDef {
    state: String,
    #[serde(default = "default_region")]
    region: String,
    pattern: String,
}

fn default_region() -> String {
    "bottom:12".into()
}

#[derive(Debug)]
pub struct Rule {
    pub state: AgentState,
    pub lines: u16,
    pub re: Regex,
    pub src: String,
}

#[derive(Debug)]
pub struct RuleSet {
    pub name: String,
    pub detect: Vec<String>,
    pub rules: Vec<Rule>,
}

const BUILTIN: &[(&str, &str)] = &[
    (
        "claude",
        r#"
detect = ["claude"]
[[rule]]
state = "blocked"
region = "bottom:20"
pattern = '(?im)(Do you want to (proceed|make this edit|create|allow|run)|Would you like to|❯ 1\. Yes|\b1\. Yes\b.*\n.*\b2\. (Yes|No)|enter to confirm|trust this folder|Do you trust)'
[[rule]]
state = "working"
region = "bottom:8"
pattern = '(?i)esc to interrupt'
[[rule]]
state = "idle"
region = "bottom:8"
pattern = '(?m)^\s*[│|]?\s*>\s'
"#,
    ),
    (
        "codex",
        r#"
detect = ["codex"]
[[rule]]
state = "blocked"
region = "bottom:20"
pattern = '(?i)(allow (command|this)|approve|would you like to run|\bYes, proceed\b|press enter to confirm|\(y/n\))'
[[rule]]
state = "working"
region = "bottom:8"
pattern = '(?i)(esc to interrupt|working|thinking)'
"#,
    ),
    (
        "gemini",
        r#"
detect = ["gemini"]
[[rule]]
state = "blocked"
region = "bottom:20"
pattern = '(?i)(allow execution|apply this change|waiting for user confirmation|\byes, allow once\b)'
[[rule]]
state = "working"
region = "bottom:8"
pattern = '(?i)esc to cancel'
"#,
    ),
    (
        "generic",
        r#"
detect = ["aider", "opencode", "amp", "goose", "cursor-agent", "copilot", "droid", "kiro", "qwen", "crush"]
# 줄 단위 CLI의 (y/n) 프롬프트는 답한 뒤에도 화면에 남으므로 마지막 줄만 본다
[[rule]]
state = "blocked"
region = "bottom:1"
pattern = '(?i)(\(y/n\)|\[y/n\]|\[Y/n\]|allow\?|approve\?|do you want to|press enter to continue)'
[[rule]]
state = "working"
region = "bottom:8"
pattern = '(?i)(esc to (interrupt|cancel)|ctrl\+c to (interrupt|cancel))'
"#,
    ),
];

fn parse_state(s: &str) -> Option<AgentState> {
    Some(match s {
        "working" => AgentState::Working,
        "blocked" => AgentState::Blocked,
        "done" => AgentState::Done,
        "idle" => AgentState::Idle,
        _ => return None,
    })
}

fn compile(name: &str, text: &str) -> anyhow::Result<RuleSet> {
    let f: RuleFile = toml::from_str(text)?;
    let mut rules = Vec::new();
    for r in f.rule {
        let state = parse_state(&r.state).ok_or_else(|| anyhow::anyhow!("bad state {}", r.state))?;
        let lines = r.region.strip_prefix("bottom:").and_then(|n| n.parse().ok()).unwrap_or(12);
        rules.push(Rule { state, lines, re: Regex::new(&r.pattern)?, src: r.pattern });
    }
    Ok(RuleSet { name: name.into(), detect: f.detect, rules })
}

/// 내장 규칙을 읽고, ~/.hfc/rules/<name>.toml이 있으면 그것으로 덮는다.
pub fn load_rules(paths: &HfcPaths) -> Vec<RuleSet> {
    let mut sets = Vec::new();
    let mut names = Vec::new();
    for (name, text) in BUILTIN {
        let user = paths.rules().join(format!("{name}.toml"));
        let text = std::fs::read_to_string(&user).unwrap_or_else(|_| text.to_string());
        match compile(name, &text) {
            Ok(rs) => sets.push(rs),
            Err(e) => tracing::warn!("rules {name}: {e}"),
        }
        names.push(name.to_string());
    }
    // 사용자가 추가한 규칙 세트
    if let Ok(rd) = std::fs::read_dir(paths.rules()) {
        for e in rd.flatten() {
            let p = e.path();
            let Some(stem) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
            if p.extension().map(|x| x == "toml").unwrap_or(false) && !names.contains(&stem) {
                if let Ok(text) = std::fs::read_to_string(&p) {
                    match compile(&stem, &text) {
                        Ok(rs) => sets.push(rs),
                        Err(e) => tracing::warn!("rules {stem}: {e}"),
                    }
                }
            }
        }
    }
    sets
}

/// 명령줄 문자열로 규칙 세트를 고른다.
pub fn detect_set<'a>(sets: &'a [RuleSet], cmdline: &str) -> Option<&'a RuleSet> {
    let lower = cmdline.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| c.is_whitespace() || c == '/').collect();
    sets.iter().find(|s| s.detect.iter().any(|d| words.iter().any(|w| w == d || w.starts_with(&format!("{d}-")))))
}

/// 화면 하단 텍스트에 규칙을 적용한다. 첫 번째로 일치한 규칙을 돌려준다.
pub fn match_rules<'a>(set: &'a RuleSet, bottom: impl Fn(u16) -> String) -> Option<&'a Rule> {
    set.rules.iter().find(|r| r.re.is_match(&bottom(r.lines)))
}

// ---------------- 세션별 상태 ----------------

#[derive(Debug, Clone)]
pub struct Tracker {
    pub state: AgentState,
    pub source: StatusSource,
    pub since: Instant,
    pub since_ms: u64,
    pub agent: Option<String>,
    pub detail: Option<String>,
    /// 마지막 강한 근거(훅·자가 보고) 시각
    pub last_strong: Option<Instant>,
    pub last_hook_event: Option<String>,
    pub agent_session_id: Option<String>,
    /// working으로 들어온 시각 (Done 알림 판단용)
    pub working_since: Option<Instant>,
    /// 포그라운드 프로세스 캐시 (pid, 명령줄)
    pub fg_cache: Option<(i32, String)>,
    /// 에이전트가 프로필·훅·자가 보고로 정해졌으면 프로세스 감지로 지우지 않는다
    pub pinned: bool,
    /// 셸 세션에서 지금 돌고 있다고 기록해 둔 에이전트 (재개 후보용, 저장소의 profile 열과 같다)
    pub recorded_agent: Option<String>,
    /// 셸 안 에이전트의 대화 ID를 마지막으로 찾아본 시각
    pub resume_probe: Option<Instant>,
}

impl Tracker {
    pub fn new(agent: Option<String>) -> Self {
        Tracker {
            state: AgentState::Unknown,
            source: StatusSource::Guess,
            since: Instant::now(),
            since_ms: now_ms(),
            agent,
            detail: None,
            last_strong: None,
            last_hook_event: None,
            agent_session_id: None,
            working_since: None,
            fg_cache: None,
            pinned: false,
            recorded_agent: None,
            resume_probe: None,
        }
    }

    pub fn snapshot(&self) -> SessionStatus {
        SessionStatus { state: self.state, source: self.source, since_ms: self.since_ms, agent: self.agent.clone(), detail: self.detail.clone() }
    }

    fn strong_recent(&self) -> bool {
        self.last_strong.map(|t| t.elapsed() < STRONG_TTL).unwrap_or(false)
    }

    /// 상태를 바꾼다. 바뀌었으면 (이전 상태, working 지속 시간)을 돌려준다.
    pub fn set(&mut self, state: AgentState, source: StatusSource, detail: Option<String>) -> Option<(AgentState, Duration)> {
        if matches!(source, StatusSource::Hook | StatusSource::Report) {
            self.last_strong = Some(Instant::now());
        }
        self.detail = detail;
        if self.state == state {
            self.source = source;
            return None;
        }
        let prev = self.state;
        let worked = self.working_since.map(|t| t.elapsed()).unwrap_or_default();
        self.working_since = if state == AgentState::Working { Some(Instant::now()) } else { None };
        self.state = state;
        self.source = source;
        self.since = Instant::now();
        self.since_ms = now_ms();
        Some((prev, worked))
    }

    /// 화면 규칙·추정으로 갱신. 강한 근거가 최근에 있으면 blocked 승격만 허용한다.
    pub fn apply_weak(&mut self, rule: Option<(&Rule, &str)>, last_output: Instant) -> Option<(AgentState, Duration)> {
        if self.state == AgentState::Exited {
            return None;
        }
        let strong = self.strong_recent();
        if let Some((r, set)) = rule {
            if strong && r.state != AgentState::Blocked {
                return None;
            }
            // 규칙이 idle이라고 하면, 방금까지 일했으면 done(미확인)으로 둔다.
            let state = if r.state == AgentState::Idle && self.state == AgentState::Working { AgentState::Done } else { r.state };
            if state == AgentState::Idle && self.state == AgentState::Done {
                return None;
            }
            return self.set(state, StatusSource::Rule, Some(format!("rule {set}: /{}/", r.src)));
        }
        if strong {
            // 훅이 blocked라 했는데 규칙이 더 이상 blocked를 보지 못하면 그대로 둔다 (훅이 다음 이벤트를 보낸다).
            return None;
        }
        if self.agent.is_none() {
            return None;
        }
        let quiet = last_output.elapsed();
        // 규칙이 blocked라 했는데 더 이상 일치하지 않으면 (답했거나 화면이 바뀜) 풀어 준다.
        if self.state == AgentState::Blocked && self.source == StatusSource::Rule {
            let next = if quiet < ACTIVE_WINDOW { AgentState::Working } else { AgentState::Idle };
            return self.set(next, StatusSource::Guess, Some("prompt gone".into()));
        }
        if quiet < ACTIVE_WINDOW {
            if matches!(self.state, AgentState::Unknown | AgentState::Idle | AgentState::Done) && self.source == StatusSource::Guess
                || self.state == AgentState::Unknown
            {
                return self.set(AgentState::Working, StatusSource::Guess, Some("recent output".into()));
            }
        } else if quiet > QUIET_DONE && self.state == AgentState::Working && self.source == StatusSource::Report {
            // 자가 보고한 working은 보고가 끊기고(STRONG_TTL) 조용하면 idle로 내려온다 — "끝남" 알림은 보내지 않는다
            return self.set(AgentState::Idle, StatusSource::Guess, Some("self-report expired".into()));
        } else if quiet > QUIET_DONE && self.state == AgentState::Working && matches!(self.source, StatusSource::Guess | StatusSource::Rule) {
            // 훅·자가 보고로 working이 된 것은 그 근거가 끝을 알린다 — 조용하다고 done으로 바꾸지 않는다
            // 짧게 출력하고 멈춘 것(시작 화면 등)은 "완료"가 아니라 대기로 본다.
            let active = self.working_since.map(|ws| last_output.saturating_duration_since(ws)).unwrap_or_default();
            let next = if active >= MIN_WORK { AgentState::Done } else { AgentState::Idle };
            return self.set(next, StatusSource::Guess, Some(format!("quiet for {}s after {}s of output", quiet.as_secs(), active.as_secs())));
        }
        None
    }
}

/// Claude Code 훅 이벤트 → 상태
pub fn claude_hook_state(event: &str, payload: &serde_json::Value) -> Option<AgentState> {
    Some(match event {
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "SubagentStart" => AgentState::Working,
        "PermissionRequest" => AgentState::Blocked,
        "Notification" => {
            let msg = payload.get("message").and_then(|m| m.as_str()).unwrap_or("").to_lowercase();
            let kind = payload.get("notification_type").and_then(|m| m.as_str()).unwrap_or("");
            if msg.contains("permission") || kind.contains("permission") || msg.contains("waiting for your input") {
                AgentState::Blocked
            } else {
                return None;
            }
        }
        "Stop" | "StopFailure" => AgentState::Done,
        "SessionStart" => AgentState::Idle,
        "SessionEnd" => AgentState::Exited,
        _ => return None,
    })
}

/// 세션 ID → 추적기
#[derive(Default)]
pub struct StatusTable {
    pub map: Mutex<HashMap<u64, Tracker>>,
}

/// pid의 명령줄
pub fn process_cmdline(pid: i32) -> Option<String> {
    crate::platform::process_cmdline(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sets() -> Vec<RuleSet> {
        BUILTIN.iter().map(|(n, t)| compile(n, t).unwrap()).collect()
    }

    #[test]
    fn builtin_rules_compile_and_detect() {
        let s = sets();
        assert_eq!(detect_set(&s, "/Users/me/.local/bin/claude --settings {}").unwrap().name, "claude");
        assert_eq!(detect_set(&s, "node /opt/codex/bin/codex").unwrap().name, "codex");
        assert_eq!(detect_set(&s, "aider --model x").unwrap().name, "generic");
        assert!(detect_set(&s, "/bin/zsh -l").is_none());
    }

    #[test]
    fn claude_permission_prompt_is_blocked() {
        let s = sets();
        let claude = s.iter().find(|x| x.name == "claude").unwrap();
        let screen = "╭───╮\n│ Edit file src/a.rs │\nDo you want to make this edit to a.rs?\n❯ 1. Yes\n  2. No\n";
        let r = match_rules(claude, |_| screen.to_string()).unwrap();
        assert_eq!(r.state, AgentState::Blocked);
        let trust = " Quick safety check: Is this a project you created or one you trust?\n ❯ No, exit\n   Yes, I trust this folder\n enter to confirm · esc to cancel\n";
        assert_eq!(match_rules(claude, |_| trust.to_string()).unwrap().state, AgentState::Blocked);
        let working = "✻ Thinking… (12s · esc to interrupt)\n";
        assert_eq!(match_rules(claude, |_| working.to_string()).unwrap().state, AgentState::Working);
    }

    #[test]
    fn tracker_priority() {
        let mut t = Tracker::new(Some("claude".into()));
        // 훅이 working이라 하면 규칙 idle은 무시
        t.set(AgentState::Working, StatusSource::Hook, None);
        let s = sets();
        let claude = s.iter().find(|x| x.name == "claude").unwrap();
        let idle = &claude.rules[2];
        assert!(t.apply_weak(Some((idle, "claude")), Instant::now()).is_none());
        assert_eq!(t.state, AgentState::Working);
        // 하지만 규칙 blocked는 승격
        let blocked = &claude.rules[0];
        t.apply_weak(Some((blocked, "claude")), Instant::now());
        assert_eq!(t.state, AgentState::Blocked);
        assert_eq!(t.source, StatusSource::Rule);
    }

    #[test]
    fn guess_working_then_done() {
        let mut t = Tracker::new(Some("aider".into()));
        t.apply_weak(None, Instant::now());
        assert_eq!(t.state, AgentState::Working);
        // 짧은 출력 뒤 조용해지면 idle
        t.apply_weak(None, Instant::now() - Duration::from_secs(5));
        assert_eq!(t.state, AgentState::Idle);
        // 오래 일한 뒤 조용해지면 done
        let mut t = Tracker::new(Some("aider".into()));
        t.apply_weak(None, Instant::now());
        t.working_since = Some(Instant::now() - Duration::from_secs(20));
        t.apply_weak(None, Instant::now() - Duration::from_secs(5));
        assert_eq!(t.state, AgentState::Done);
    }

    #[test]
    fn rule_blocked_released_when_prompt_gone() {
        let s = sets();
        let generic = s.iter().find(|x| x.name == "generic").unwrap();
        let mut t = Tracker::new(Some("generic".into()));
        t.apply_weak(Some((&generic.rules[0], "generic")), Instant::now() - Duration::from_secs(5));
        assert_eq!(t.state, AgentState::Blocked);
        t.apply_weak(None, Instant::now());
        assert_eq!(t.state, AgentState::Working);
    }

    #[test]
    fn self_reported_working_is_not_flipped_by_quiet() {
        let mut t = Tracker::new(Some("tool".into()));
        t.set(AgentState::Working, StatusSource::Report, None);
        // 강한 근거의 유효 시간이 지나도 조용함만으로 done이 되지 않는다
        t.apply_weak(None, Instant::now() - Duration::from_secs(60));
        assert_eq!(t.state, AgentState::Working, "within STRONG_TTL the report holds");
        // 보고가 끊긴 뒤에는 idle(알림 없음)로 내려온다 — done(끝남 알림)이 아니다
        t.last_strong = Some(Instant::now() - Duration::from_secs(120));
        t.apply_weak(None, Instant::now() - Duration::from_secs(60));
        assert_eq!(t.state, AgentState::Idle);
    }

    #[test]
    fn hook_mapping() {
        assert_eq!(claude_hook_state("Stop", &serde_json::json!({})), Some(AgentState::Done));
        assert_eq!(claude_hook_state("PermissionRequest", &serde_json::json!({})), Some(AgentState::Blocked));
        assert_eq!(
            claude_hook_state("Notification", &serde_json::json!({"message": "Claude needs your permission to use Bash"})),
            Some(AgentState::Blocked)
        );
        assert_eq!(claude_hook_state("Notification", &serde_json::json!({"message": "hello"})), None);
    }
}
