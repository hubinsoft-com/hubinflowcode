// git CLI 호출 도우미 (사용자 git 설정·훅·자격 증명을 그대로 따르기 위해 CLI를 쓴다)
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("git {args}: {stderr}")]
    Failed { args: String, stderr: String },
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String, GitError> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").output()?;
    if !out.status.success() {
        return Err(GitError::Failed { args: args.join(" "), stderr: String::from_utf8_lossy(&out.stderr).trim().to_string() });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches(['\n', '\r']).to_string())
}

/// dir이 속한 작업 트리의 루트 (worktree면 그 worktree 경로). git이 아니면 None.
pub fn toplevel(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"]).ok().map(PathBuf::from)
}

/// 메인 저장소 루트 (worktree 안에서 불러도 원래 저장소 경로).
pub fn main_root(dir: &Path) -> Option<PathBuf> {
    let common = git(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).ok()?;
    let common = PathBuf::from(common);
    if common.file_name().map(|n| n == ".git").unwrap_or(false) {
        common.parent().map(Path::to_path_buf)
    } else {
        // bare 저장소 등은 toplevel로 대신한다.
        toplevel(dir)
    }
}

pub fn current_branch(dir: &Path) -> Option<String> {
    git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok().filter(|s| !s.is_empty())
}

/// git을 띄우지 않고 HEAD 파일만 읽어 현재 브랜치를 얻는다 (주기적 확인용).
/// git 작업 트리가 아니거나 읽을 수 없으면 None, detached HEAD면 Some(None).
pub fn head_branch(dir: &Path) -> Option<Option<String>> {
    let dot = dir.join(".git");
    let gitdir = if dot.is_dir() {
        dot
    } else {
        // worktree: .git 파일에 "gitdir: <경로>"
        let s = std::fs::read_to_string(&dot).ok()?;
        let p = PathBuf::from(s.strip_prefix("gitdir:")?.trim());
        if p.is_absolute() { p } else { dir.join(p) }
    };
    let head = std::fs::read_to_string(gitdir.join("HEAD")).ok()?;
    Some(head.trim().strip_prefix("ref: refs/heads/").map(str::to_string))
}

pub fn branch_exists(dir: &Path, branch: &str) -> bool {
    git(dir, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok()
}

pub fn is_dirty(dir: &Path) -> Result<bool, GitError> {
    Ok(!git(dir, &["status", "--porcelain"])?.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_branch_reads_repo_worktree_and_detached() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("r");
        std::fs::create_dir(&repo).unwrap();
        let g = |dir: &Path, args: &[&str]| assert!(Command::new("git").arg("-C").arg(dir).args(args).status().unwrap().success());
        g(&repo, &["init", "-q", "-b", "main"]);
        g(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "i"]);
        assert_eq!(head_branch(&repo), Some(Some("main".into())));

        let wt = d.path().join("wt");
        g(&repo, &["worktree", "add", "-q", "-b", "feat/a", wt.to_str().unwrap()]);
        assert_eq!(head_branch(&wt), Some(Some("feat/a".into())), "worktree .git file");

        g(&repo, &["checkout", "-q", "--detach"]);
        assert_eq!(head_branch(&repo), Some(None), "detached");
        assert_eq!(head_branch(d.path()), None, "not a git dir");
    }
}
