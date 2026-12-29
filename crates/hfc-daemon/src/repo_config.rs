// 레포 루트의 hfc.toml (및 .worktreeinclude 호환) 읽기
use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct RepoConfig {
    pub workspace: WorkspaceSection,
    pub worktree: WorktreeSection,
    pub scripts: ScriptsSection,
    pub ports: PortsSection,
    pub env: BTreeMap<String, String>,
    pub services: BTreeMap<String, ServiceSection>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct WorkspaceSection {
    pub base: Option<String>,
    pub default_agent: Option<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct WorktreeSection {
    /// worktree로 복사할 gitignore 파일·디렉터리
    pub include: Vec<String>,
    /// 원본을 심볼릭 링크로 공유할 디렉터리
    pub share: Vec<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct ScriptsSection {
    pub setup: Option<String>,
    pub teardown: Option<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct PortsSection {
    pub names: Vec<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct ServiceSection {
    pub command: String,
    pub ready: Option<ReadySection>,
    /// 크래시하면 자동으로 다시 시작 (최대 5회)
    pub restart: bool,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct ReadySection {
    pub http: Option<String>,
    pub tcp: Option<String>,
    pub log: Option<String>,
}

impl RepoConfig {
    /// hfc.toml을 읽는다. 없으면 기본값. `.worktreeinclude`가 있으면 include에 더한다.
    pub fn load(root: &Path) -> anyhow::Result<RepoConfig> {
        let mut cfg: RepoConfig = match std::fs::read_to_string(root.join("hfc.toml")) {
            Ok(s) => toml::from_str(&s)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => RepoConfig::default(),
            Err(e) => return Err(e.into()),
        };
        if let Ok(s) = std::fs::read_to_string(root.join(".worktreeinclude")) {
            for line in s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
                if !cfg.worktree.include.iter().any(|x| x == line) {
                    cfg.worktree.include.push(line.to_string());
                }
            }
        }
        Ok(cfg)
    }
}
