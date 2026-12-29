// GitHub Desktop식 Changes·기록 뷰용 git 작업: 골라 커밋, 커밋 기록·파일, 원격 동기화 상태·fetch·pull, 변경 버리기
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use hfc_proto::rpc::RpcError;
use serde::Serialize;

use crate::git::git;
use crate::review::{ChangedFile, apply_numstat};

fn conflict(e: impl std::fmt::Display) -> RpcError {
    RpcError::new(RpcError::CONFLICT, e.to_string())
}

/// 커밋한다. paths가 있으면 그 경로만 (다른 스테이징은 그대로 남는다), 없으면 전부.
pub fn commit(root: &Path, message: &str, paths: Option<&[String]>) -> Result<String, RpcError> {
    if message.trim().is_empty() {
        return Err(RpcError::new(RpcError::INVALID_PARAMS, "commit message required"));
    }
    match paths {
        None => {
            git(root, &["add", "-A"]).map_err(conflict)?;
            git(root, &["commit", "-m", message]).map_err(conflict)
        }
        Some([]) => Err(RpcError::new(RpcError::INVALID_PARAMS, "no files selected")),
        Some(paths) => {
            // 스테이징된 이름 변경의 옛 경로처럼 작업 트리·인덱스 어디에도 없는 경로는 add가 거부하므로 빼고 add 한다
            let addable: Vec<&str> = paths
                .iter()
                .map(String::as_str)
                .filter(|p| root.join(p).symlink_metadata().is_ok() || git(root, &["ls-files", "--", p]).map(|s| !s.is_empty()).unwrap_or(false))
                .collect();
            if !addable.is_empty() {
                let mut add = vec!["add", "-A", "--"];
                add.extend(addable);
                git(root, &add).map_err(conflict)?;
            }
            let mut c = vec!["commit", "-m", message, "--only", "--"];
            c.extend(paths.iter().map(String::as_str));
            git(root, &c).map_err(conflict)
        }
    }
}

#[derive(Debug, Serialize)]
pub struct CommitInfo {
    pub hash: String,
    pub short: String,
    pub subject: String,
    pub body: String,
    pub author: String,
    /// 커밋 시각 (유닉스 초)
    pub time: i64,
    /// 아직 원격 어디에도 없는 커밋 (GitHub Desktop의 ↑ 표시)
    pub unpushed: bool,
}

/// HEAD에서 거슬러 올라가는 커밋 목록 (skip부터 limit개). 커밋이 없는 저장소면 빈 목록.
pub fn log(root: &Path, skip: usize, limit: usize) -> Result<Vec<CommitInfo>, RpcError> {
    if git(root, &["rev-parse", "--verify", "-q", "HEAD"]).is_err() {
        return Ok(vec![]);
    }
    let unpushed: HashSet<String> = git(root, &["rev-list", "HEAD", "--not", "--remotes"])
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default();
    let (skip, limit) = (format!("--skip={skip}"), format!("-n{limit}"));
    let out = git(root, &["log", &skip, &limit, "--format=%H%x1f%h%x1f%s%x1f%an%x1f%at%x1f%b%x1e"]).map_err(conflict)?;
    Ok(out
        .split('\x1e')
        .filter_map(|rec| {
            let f: Vec<&str> = rec.trim_start_matches(['\n', '\r']).splitn(6, '\x1f').collect();
            if f.len() < 6 {
                return None;
            }
            Some(CommitInfo {
                hash: f[0].into(),
                short: f[1].into(),
                subject: f[2].into(),
                author: f[3].into(),
                time: f[4].parse().unwrap_or(0),
                body: f[5].trim().into(),
                unpushed: unpushed.contains(f[0]),
            })
        })
        .collect())
}

/// 커밋의 첫 부모(없으면 None = 첫 커밋)
fn parent(root: &Path, commit: &str) -> Option<String> {
    git(root, &["rev-parse", "--verify", "-q", &format!("{commit}^1")]).ok()
}

/// 커밋에서 바뀐 파일 (병합 커밋은 첫 부모와 비교)
pub fn commit_files(root: &Path, commit: &str) -> Result<Vec<ChangedFile>, RpcError> {
    let range: Vec<String> = match parent(root, commit) {
        Some(p) => vec![p, commit.into()],
        None => vec!["--root".into(), commit.into()],
    };
    let run = |extra: &[&str]| {
        let mut a = vec!["diff-tree", "-r", "-M", "-z", "--no-commit-id"];
        a.extend_from_slice(extra);
        a.extend(range.iter().map(String::as_str));
        git(root, &a).map_err(conflict)
    };
    let ns = run(&["--name-status"])?;
    let mut out = Vec::new();
    let mut it = ns.split('\0').filter(|s| !s.is_empty());
    while let Some(st) = it.next() {
        let code = &st[..1];
        let (path, orig_path) = if code == "R" || code == "C" {
            let orig = it.next().map(str::to_string);
            (it.next().unwrap_or(""), orig)
        } else {
            (it.next().unwrap_or(""), None)
        };
        out.push(ChangedFile { path: path.into(), status: code.into(), added: None, removed: None, orig_path });
    }
    apply_numstat(&mut out, &run(&["--numstat"])?);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn blob(root: &Path, rev: &str, path: &str) -> Option<String> {
    std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "-p", &format!("{rev}:{path}")])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// 커밋 전후 파일 내용 (원본은 첫 부모의 orig_path 또는 path). 없으면 None.
pub fn commit_file(root: &Path, commit: &str, path: &str, orig_path: Option<&str>) -> (Option<String>, Option<String>) {
    let original = parent(root, commit).and_then(|p| blob(root, &p, orig_path.unwrap_or(path)));
    (original, blob(root, commit, path))
}

#[derive(Debug, Serialize, PartialEq)]
pub struct SyncStatus {
    pub branch: Option<String>,
    /// 추적 원격 브랜치 (예: origin/main). 없으면 아직 게시 안 함
    pub upstream: Option<String>,
    pub ahead: u64,
    pub behind: u64,
    pub has_remote: bool,
    /// 마지막 fetch 시각 (FETCH_HEAD 수정 시각, ms)
    pub last_fetch_ms: Option<u64>,
    /// HEAD 커밋 — 바뀌면 화면이 목록·기록을 다시 읽는다
    pub head: Option<String>,
}

fn git_dir(root: &Path) -> Option<PathBuf> {
    git(root, &["rev-parse", "--absolute-git-dir"]).ok().map(PathBuf::from)
}

pub fn sync_status(root: &Path) -> SyncStatus {
    let upstream = git(root, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]).ok();
    let (ahead, behind) = upstream
        .as_ref()
        .and_then(|_| git(root, &["rev-list", "--left-right", "--count", "HEAD...@{u}"]).ok())
        .and_then(|s| {
            let mut n = s.split_whitespace().map(|x| x.parse::<u64>().unwrap_or(0));
            Some((n.next()?, n.next()?))
        })
        .unwrap_or((0, 0));
    let last_fetch_ms = git_dir(root)
        .and_then(|d| std::fs::metadata(d.join("FETCH_HEAD")).ok())
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64);
    SyncStatus {
        branch: crate::git::current_branch(root),
        upstream,
        ahead,
        behind,
        has_remote: git(root, &["remote"]).map(|s| !s.trim().is_empty()).unwrap_or(false),
        last_fetch_ms,
        head: git(root, &["rev-parse", "--verify", "-q", "HEAD"]).ok(),
    }
}

pub fn fetch(root: &Path) -> Result<String, RpcError> {
    git(root, &["fetch", "--prune"]).map_err(conflict)
}

/// 사용자 설정(pull.rebase)을 따르고, 설정이 없으면 병합 (GitHub Desktop 기본과 같음).
pub fn pull(root: &Path) -> Result<String, RpcError> {
    if git(root, &["config", "--get", "pull.rebase"]).is_ok() {
        git(root, &["pull"]).map_err(conflict)
    } else {
        git(root, &["pull", "--no-rebase"]).map_err(conflict)
    }
}

/// 변경을 버린다. 지금 파일은 먼저 휴지통으로 옮겨 되살릴 수 있게 한다.
/// HEAD에 있던 경로는 HEAD 내용으로(스테이징도), 없던 경로(새 파일)는 인덱스에서 빼고 지운다. 버린 경로를 돌려준다.
pub fn discard(root: &Path, paths: &[String]) -> Result<Vec<String>, RpcError> {
    discard_with(root, paths, |p| crate::fs::trash(&p.to_string_lossy()).map(|_| ()))
}

fn discard_with(root: &Path, paths: &[String], trash: impl Fn(&Path) -> Result<(), RpcError>) -> Result<Vec<String>, RpcError> {
    let has_head = git(root, &["rev-parse", "--verify", "-q", "HEAD"]).is_ok();
    let mut done = Vec::new();
    for p in paths {
        let abs = root.join(p);
        // 작업 트리 밖으로 나가는 경로는 거부
        if p.is_empty() || Path::new(p).is_absolute() || Path::new(p).components().any(|c| c == std::path::Component::ParentDir) {
            return Err(RpcError::new(RpcError::INVALID_PARAMS, format!("bad path: {p}")));
        }
        if abs.is_file() || abs.is_symlink() {
            trash(&abs)?;
        }
        let in_head = has_head && git(root, &["cat-file", "-e", &format!("HEAD:{p}")]).is_ok();
        if in_head {
            git(root, &["restore", "--source=HEAD", "--staged", "--worktree", "--", p]).map_err(conflict)?;
        } else {
            git(root, &["rm", "--cached", "-q", "--ignore-unmatch", "--", p]).map_err(conflict)?;
        }
        done.push(p.clone());
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn sh(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git").arg("-C").arg(dir).args(args).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn repo(d: &Path, name: &str) -> PathBuf {
        let r = d.join(name);
        std::fs::create_dir_all(&r).unwrap();
        sh(&r, &["init", "-q", "-b", "main"]);
        sh(&r, &["config", "user.name", "t"]);
        sh(&r, &["config", "user.email", "t@t"]);
        // Git for Windows의 기본값(줄 끝을 CRLF로 바꿈)이면 내용 비교가 어긋난다
        sh(&r, &["config", "core.autocrlf", "false"]);
        r
    }

    fn write(r: &Path, p: &str, s: &str) {
        std::fs::write(r.join(p), s).unwrap();
    }

    fn uncommitted(r: &Path) -> Vec<(String, String)> {
        let (_, f) = crate::review::changed_files(r, "uncommitted", 0).unwrap();
        f.into_iter().map(|f| (f.status, f.path)).collect()
    }

    #[test]
    fn selective_commit_handles_new_deleted_renamed_and_keeps_the_rest() {
        let d = tempfile::tempdir().unwrap();
        let r = repo(d.path(), "r");
        for f in ["a.txt", "b.txt", "old.txt", "keep.txt"] {
            write(&r, f, &format!("{f}\n"));
        }
        sh(&r, &["add", "-A"]);
        sh(&r, &["commit", "-q", "-m", "init"]);

        write(&r, "a.txt", "a changed\n");
        write(&r, "keep.txt", "not selected\n");
        write(&r, "new.txt", "new\n");
        std::fs::remove_file(r.join("b.txt")).unwrap();
        sh(&r, &["mv", "old.txt", "renamed.txt"]); // 스테이징된 이름 변경
        let (_, files) = crate::review::changed_files(&r, "uncommitted", 0).unwrap();
        let ren = files.iter().find(|f| f.path == "renamed.txt").unwrap();
        assert_eq!((ren.status.as_str(), ren.orig_path.as_deref()), ("R", Some("old.txt")));

        let paths: Vec<String> = ["a.txt", "new.txt", "b.txt", "renamed.txt", "old.txt"].map(String::from).to_vec();
        commit(&r, "pick\n\nbody line", Some(&paths)).unwrap();
        assert_eq!(uncommitted(&r), vec![("M".into(), "keep.txt".into())], "only the unselected file remains");
        assert_eq!(sh(&r, &["log", "-1", "--format=%s|%b"]), "pick|body line");

        let files: Vec<(String, String)> = commit_files(&r, "HEAD").unwrap().into_iter().map(|f| (f.status, f.path)).collect();
        assert_eq!(files, [("M", "a.txt"), ("D", "b.txt"), ("A", "new.txt"), ("R", "renamed.txt")].map(|(a, b)| (a.to_string(), b.to_string())).to_vec());
        let (o, m) = commit_file(&r, "HEAD", "renamed.txt", Some("old.txt"));
        assert_eq!((o.as_deref(), m.as_deref()), (Some("old.txt\n"), Some("old.txt\n")));
        let (o, m) = commit_file(&r, "HEAD", "new.txt", None);
        assert_eq!((o, m.as_deref()), (None, Some("new\n")));

        // 첫 커밋도 파일 목록이 나온다
        let first = sh(&r, &["rev-list", "--max-parents=0", "HEAD"]);
        assert_eq!(commit_files(&r, &first).unwrap().len(), 4);
        assert!(commit(&r, "x", Some(&[])).is_err());
        assert!(commit(&r, "  ", None).is_err());
    }

    #[test]
    fn sync_status_log_fetch_pull_against_a_remote() {
        let d = tempfile::tempdir().unwrap();
        let bare = d.path().join("origin.git");
        sh(d.path(), &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
        let a = repo(d.path(), "a");
        assert_eq!(log(&a, 0, 10).unwrap().len(), 0, "empty repo");
        write(&a, "f", "1\n");
        sh(&a, &["add", "-A"]);
        sh(&a, &["commit", "-q", "-m", "one"]);
        let s = sync_status(&a);
        assert_eq!((s.has_remote, s.upstream.as_deref(), s.branch.as_deref()), (false, None, Some("main")));
        sh(&a, &["remote", "add", "origin", bare.to_str().unwrap()]);
        assert!(log(&a, 0, 10).unwrap()[0].unpushed, "not on any remote yet");
        sh(&a, &["push", "-q", "-u", "origin", "main"]);
        let s = sync_status(&a);
        assert_eq!((s.has_remote, s.upstream.as_deref(), s.ahead, s.behind), (true, Some("origin/main"), 0, 0));
        assert!(!log(&a, 0, 10).unwrap()[0].unpushed);

        // 다른 클론이 올린 커밋 → fetch 후 behind 1 → pull 후 0
        let b = d.path().join("b");
        sh(d.path(), &["clone", "-q", bare.to_str().unwrap(), b.to_str().unwrap()]);
        sh(&b, &["config", "user.name", "t"]);
        sh(&b, &["config", "user.email", "t@t"]);
        write(&b, "g", "2\n");
        sh(&b, &["add", "-A"]);
        sh(&b, &["commit", "-q", "-m", "two"]);
        sh(&b, &["push", "-q"]);
        write(&a, "h", "3\n");
        sh(&a, &["add", "-A"]);
        sh(&a, &["commit", "-q", "-m", "three\n\nwith body"]);
        assert_eq!(sync_status(&a).behind, 0, "not fetched yet");
        fetch(&a).unwrap();
        let s = sync_status(&a);
        assert_eq!((s.ahead, s.behind), (1, 1));
        assert!(s.last_fetch_ms.is_some());
        let l = log(&a, 0, 10).unwrap();
        assert_eq!((l[0].subject.as_str(), l[0].body.as_str(), l[0].unpushed, l[1].unpushed), ("three", "with body", true, false));
        assert_eq!(log(&a, 1, 1).unwrap()[0].subject, "one", "skip/limit");
        pull(&a).unwrap(); // 갈라졌으면 병합
        let s = sync_status(&a);
        assert_eq!((s.ahead, s.behind), (2, 0), "own commit + merge commit");
        assert!(a.join("g").exists());
    }

    #[test]
    fn discard_restores_tracked_removes_new_and_keeps_copy_in_trash() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("trash");
        std::fs::create_dir_all(&bin).unwrap();
        let to_bin = |p: &Path| {
            std::fs::rename(p, bin.join(p.file_name().unwrap())).unwrap();
            Ok(())
        };
        let r = repo(d.path(), "r");
        write(&r, "a.txt", "a\n");
        write(&r, "gone.txt", "g\n");
        sh(&r, &["add", "-A"]);
        sh(&r, &["commit", "-q", "-m", "init"]);
        write(&r, "a.txt", "edited\n");
        std::fs::remove_file(r.join("gone.txt")).unwrap();
        write(&r, "new.txt", "n\n");
        write(&r, "staged.txt", "s\n");
        sh(&r, &["add", "staged.txt"]);
        let all: Vec<String> = ["a.txt", "gone.txt", "new.txt", "staged.txt"].map(String::from).to_vec();
        assert_eq!(discard_with(&r, &all, to_bin).unwrap().len(), 4);
        assert_eq!(uncommitted(&r), vec![], "clean");
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap(), "a\n");
        assert!(r.join("gone.txt").exists() && !r.join("new.txt").exists() && !r.join("staged.txt").exists());
        let mut kept: Vec<String> = std::fs::read_dir(&bin).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        kept.sort();
        assert_eq!(kept, ["a.txt", "new.txt", "staged.txt"], "current versions kept in trash");
        assert_eq!(std::fs::read_to_string(bin.join("a.txt")).unwrap(), "edited\n");
        assert!(discard(&r, &["../x".to_string()]).is_err());
    }
}
