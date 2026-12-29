// ~/.hfc 아래 데몬 파일 경로 모음 (HFC_HOME 환경변수로 바꿀 수 있음)
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct HfcPaths {
    pub home: PathBuf,
}

impl HfcPaths {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        HfcPaths { home: home.into() }
    }

    /// HFC_HOME이 있으면 그것을, 없으면 ~/.hfc를 쓴다.
    pub fn from_env() -> Self {
        if let Some(h) = std::env::var_os("HFC_HOME") {
            return HfcPaths::new(PathBuf::from(h));
        }
        let home = dirs::home_dir().expect("home directory");
        HfcPaths::new(home.join(".hfc"))
    }

    pub fn socket(&self) -> PathBuf {
        hfc_proto::ipc::endpoint(&self.home)
    }
    pub fn lock(&self) -> PathBuf {
        self.home.join("hfcd.lock")
    }
    pub fn db(&self) -> PathBuf {
        self.home.join("state.db")
    }
    pub fn logs(&self) -> PathBuf {
        self.home.join("logs")
    }
    pub fn config(&self) -> PathBuf {
        self.home.join("config.toml")
    }
    pub fn rules(&self) -> PathBuf {
        self.home.join("rules")
    }
    pub fn worktrees(&self) -> PathBuf {
        self.home.join("worktrees")
    }
    /// 설치한 VS Code 확장 (테마·아이콘 테마·스니펫)
    pub fn extensions(&self) -> PathBuf {
        self.home.join("extensions")
    }
    pub fn home(&self) -> &Path {
        &self.home
    }
}
