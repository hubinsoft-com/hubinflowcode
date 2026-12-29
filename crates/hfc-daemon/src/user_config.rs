// 사용자 전역 설정 ~/.hfc/config.toml 읽기
use std::collections::BTreeMap;

use serde::Deserialize;

use crate::paths::HfcPaths;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct UserConfig {
    pub os: OsSection,
    /// 에이전트 프로필 (이름 → 정의)
    pub agent: BTreeMap<String, AgentProfile>,
    pub notify: NotifySection,
    /// 언어 서버 (언어 ID → 명령)
    pub lsp: BTreeMap<String, LspSection>,
    /// 원격 접속 받기 (`hfc serve`)
    pub serve: ServeSection,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ServeSection {
    pub port: u16,
    /// tailscale 명령 경로 (보통은 자동으로 찾는다)
    pub tailscale: Option<String>,
    /// LAN 허용 때 열 주소 (기본 0.0.0.0 = 모든 장치). 장치 하나로 좁힐 때 그 장치의 IP
    pub lan_bind: Option<std::net::IpAddr>,
}

impl Default for ServeSection {
    fn default() -> Self {
        ServeSection { port: hfc_net::DEFAULT_PORT, tailscale: None, lan_bind: None }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct LspSection {
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct OsSection {
    /// "gui" | "tui"
    pub open_target: String,
    /// TUI 대상일 때 새 창을 열 터미널: terminal | iterm2 | ghostty | wezterm | kitty
    pub terminal: String,
    /// GUI 앱 이름 (open -a)
    pub app_name: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct AgentProfile {
    pub command: Vec<String>,
    /// 메뉴에 보일 이름 (없으면 프로필 이름)
    pub label: Option<String>,
    /// 내장 훅 어댑터 이름 (claude, codex)
    pub hooks: Option<String>,
    /// 화면 규칙 세트 이름
    pub rules: Option<String>,
    /// 세션 재개 명령 템플릿 ({agent_session_id} 치환)
    pub resume: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct NotifySection {
    pub os: bool,
}

impl Default for OsSection {
    fn default() -> Self {
        OsSection { open_target: "gui".into(), terminal: "terminal".into(), app_name: "HubInFlowCode".into() }
    }
}

impl Default for NotifySection {
    fn default() -> Self {
        NotifySection { os: true }
    }
}

impl Default for UserConfig {
    fn default() -> Self {
        let mut agent = BTreeMap::new();
        agent.insert(
            "claude".into(),
            AgentProfile {
                command: vec!["claude".into()],
                label: None,
                hooks: Some("claude".into()),
                rules: Some("claude".into()),
                resume: vec!["claude".into(), "--resume".into(), "{agent_session_id}".into()],
            },
        );
        // 권한 확인 없이 도는 claude (이름순으로 claude 바로 아래). 재개할 때도 같은 옵션을 붙인다
        agent.insert(
            "claude-skip".into(),
            AgentProfile {
                command: vec!["claude".into(), "--dangerously-skip-permissions".into()],
                label: Some("claude (권한 건너뛰기)".into()),
                hooks: Some("claude".into()),
                rules: Some("claude".into()),
                resume: vec!["claude".into(), "--dangerously-skip-permissions".into(), "--resume".into(), "{agent_session_id}".into()],
            },
        );
        agent.insert(
            "codex".into(),
            AgentProfile {
                command: vec!["codex".into()],
                label: None,
                hooks: Some("codex".into()),
                rules: Some("codex".into()),
                resume: vec!["codex".into(), "resume".into(), "{agent_session_id}".into()],
            },
        );
        // 승인·샌드박스 없이 도는 codex (이름순으로 codex 바로 아래)
        agent.insert(
            "codex-skip".into(),
            AgentProfile {
                command: vec!["codex".into(), "--dangerously-bypass-approvals-and-sandbox".into()],
                label: Some("codex (권한 건너뛰기)".into()),
                hooks: Some("codex".into()),
                rules: Some("codex".into()),
                resume: vec!["codex".into(), "resume".into(), "--dangerously-bypass-approvals-and-sandbox".into(), "{agent_session_id}".into()],
            },
        );
        // 지난 대화를 골라 이어서 하기: 인자 없는 --resume / resume은 각 에이전트의 세션 목록(이 폴더 기준)을 띄운다.
        // 고른 뒤에는 훅이 알려 준 대화 ID로 재개하므로 재개 명령은 원래 프로필과 같다
        let resume_of = |name: &str, label: &str, command: &[&str], resume: Vec<String>| {
            let base = &agent[name];
            AgentProfile {
                command: command.iter().map(|s| s.to_string()).collect(),
                label: Some(label.into()),
                hooks: base.hooks.clone(),
                rules: base.rules.clone(),
                resume,
            }
        };
        let picks = [
            ("claude-resume", resume_of("claude", "claude (이전 세션 이어서)", &["claude", "--resume"], agent["claude"].resume.clone())),
            (
                "claude-skip-resume",
                resume_of("claude-skip", "claude (권한 건너뛰기, 이전 세션 이어서)", &["claude", "--dangerously-skip-permissions", "--resume"], agent["claude-skip"].resume.clone()),
            ),
            ("codex-resume", resume_of("codex", "codex (이전 세션 이어서)", &["codex", "resume"], agent["codex"].resume.clone())),
            (
                "codex-skip-resume",
                resume_of("codex-skip", "codex (권한 건너뛰기, 이전 세션 이어서)", &["codex", "resume", "--dangerously-bypass-approvals-and-sandbox"], agent["codex-skip"].resume.clone()),
            ),
        ];
        for (name, p) in picks {
            agent.insert(name.into(), p);
        }
        UserConfig { os: OsSection::default(), agent, notify: NotifySection::default(), lsp: BTreeMap::new(), serve: ServeSection::default() }
    }
}

impl UserConfig {
    /// 파일이 없으면 기본값. 사용자 프로필은 내장 프로필에 더해지거나 덮어쓴다.
    pub fn load(paths: &HfcPaths) -> UserConfig {
        let mut cfg = UserConfig::default();
        let Ok(s) = std::fs::read_to_string(paths.config()) else { return cfg };
        match toml::from_str::<UserConfig>(&s) {
            Ok(user) => {
                let builtin = std::mem::take(&mut cfg.agent);
                cfg = user;
                for (k, v) in builtin {
                    cfg.agent.entry(k).or_insert(v);
                }
            }
            Err(e) => tracing::warn!("invalid {}: {e}", paths.config().display()),
        }
        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_skip_permissions_profile_follows_claude() {
        let cfg = UserConfig::default();
        let names: Vec<_> = cfg.agent.keys().map(String::as_str).collect();
        assert_eq!(names, ["claude", "claude-resume", "claude-skip", "claude-skip-resume", "codex", "codex-resume", "codex-skip", "codex-skip-resume"]);
        let p = &cfg.agent["claude-skip"];
        assert_eq!(p.command, ["claude", "--dangerously-skip-permissions"]);
        assert!(p.resume.contains(&"--dangerously-skip-permissions".to_string()) && p.resume.contains(&"{agent_session_id}".to_string()));
        assert_eq!(p.label.as_deref(), Some("claude (권한 건너뛰기)"));
        assert_eq!(p.hooks.as_deref(), Some("claude"));
        let p = &cfg.agent["codex-skip"];
        assert_eq!(p.command, ["codex", "--dangerously-bypass-approvals-and-sandbox"]);
        assert_eq!(p.resume, ["codex", "resume", "--dangerously-bypass-approvals-and-sandbox", "{agent_session_id}"]);
        assert_eq!(p.label.as_deref(), Some("codex (권한 건너뛰기)"));
        assert_eq!(p.hooks.as_deref(), Some("codex"));
    }

    #[test]
    fn builtin_resume_profiles_open_the_session_picker_and_keep_skip_flags() {
        let cfg = UserConfig::default();
        let p = &cfg.agent["claude-resume"];
        assert_eq!(p.command, ["claude", "--resume"]);
        assert_eq!(p.resume, ["claude", "--resume", "{agent_session_id}"]);
        assert_eq!(p.hooks.as_deref(), Some("claude"));
        let p = &cfg.agent["claude-skip-resume"];
        assert_eq!(p.command, ["claude", "--dangerously-skip-permissions", "--resume"]);
        assert_eq!(p.resume, cfg.agent["claude-skip"].resume);
        assert_eq!(p.label.as_deref(), Some("claude (권한 건너뛰기, 이전 세션 이어서)"));
        let p = &cfg.agent["codex-resume"];
        assert_eq!(p.command, ["codex", "resume"]);
        assert_eq!(p.hooks.as_deref(), Some("codex"));
        let p = &cfg.agent["codex-skip-resume"];
        assert_eq!(p.command, ["codex", "resume", "--dangerously-bypass-approvals-and-sandbox"]);
        assert_eq!(p.resume, cfg.agent["codex-skip"].resume);
    }
}
