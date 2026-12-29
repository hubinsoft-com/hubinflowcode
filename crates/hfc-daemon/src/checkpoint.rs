// 턴별 체크포인트: 임시 인덱스로 작업 트리 스냅샷을 숨은 ref(refs/hfc/ws-<id>/<ms>)에 남긴다
// 사용자의 인덱스·스테이징·브랜치는 건드리지 않는다. 원격으로 push되지 않는다.
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use hfc_proto::rpc::RpcError;
use serde::Serialize;

const KEEP: usize = 50;

fn gerr(e: impl std::fmt::Display) -> RpcError {
    RpcError::new(RpcError::INTERNAL, e.to_string())
}

fn git_env(root: &Path, index: &Path, args: &[&str]) -> Result<String, RpcError> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_INDEX_FILE", index)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(gerr)?;
    if !out.status.success() {
        return Err(gerr(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// 현재 작업 트리(추적 안 된 파일 포함, .gitignore 제외)의 트리 객체를 만든다.
pub fn snapshot_tree(root: &Path) -> Result<String, RpcError> {
    // 동시 호출(턴 체크포인트·review.files·restore)이 같은 임시 인덱스를 지우거나 덮어쓰지 않도록 호출마다 다른 파일을 쓴다
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let git_dir = crate::git::git(root, &["rev-parse", "--absolute-git-dir"]).map_err(gerr)?;
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let index = Path::new(&git_dir).join(format!("hfc-index-{}-{n}", std::process::id()));
    let _ = std::fs::remove_file(&index);
    // HEAD가 있으면 그 트리에서 시작 (빠름), 없으면 빈 인덱스
    let _ = git_env(root, &index, &["read-tree", "HEAD"]);
    let res = git_env(root, &index, &["add", "-A", "--", "."]).and_then(|_| git_env(root, &index, &["write-tree"]));
    let _ = std::fs::remove_file(&index);
    res
}

#[derive(Debug, Serialize, Clone)]
pub struct Checkpoint {
    pub r#ref: String,
    pub commit: String,
    pub created_ms: u64,
    pub label: String,
}

fn prefix(ws: u64) -> String {
    format!("refs/hfc/ws-{ws}/")
}

pub fn list(root: &Path, ws: u64) -> Vec<Checkpoint> {
    let out = crate::git::git(root, &["for-each-ref", "--sort=-refname", "--format=%(refname) %(objectname) %(contents:subject)", &prefix(ws)]).unwrap_or_default();
    out.lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, ' ');
            let r = it.next()?.to_string();
            let commit = it.next()?.to_string();
            let label = it.next().unwrap_or("").to_string();
            let created_ms = r.rsplit('/').next()?.parse().ok()?;
            Some(Checkpoint { r#ref: r, commit, created_ms, label })
        })
        .collect()
}

/// 체크포인트를 만든다. 마지막 체크포인트와 트리가 같으면 만들지 않는다.
pub fn create(root: &Path, ws: u64, label: &str) -> Result<Option<Checkpoint>, RpcError> {
    let tree = snapshot_tree(root)?;
    if let Some(last) = list(root, ws).first() {
        let last_tree = crate::git::git(root, &["rev-parse", &format!("{}^{{tree}}", last.commit)]).unwrap_or_default();
        if last_tree == tree {
            return Ok(None);
        }
    }
    let mut args = vec!["commit-tree".to_string(), tree.clone(), "-m".into(), format!("hfc checkpoint: {label}")];
    if let Ok(head) = crate::git::git(root, &["rev-parse", "--verify", "-q", "HEAD"]) {
        if !head.is_empty() {
            args.insert(2, "-p".into());
            args.insert(3, head);
        }
    }
    // commit-tree는 작성자 정보가 필요하다 (사용자 설정이 없어도 동작하도록 기본값)
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(&args)
        .env("GIT_AUTHOR_NAME", "hfc")
        .env("GIT_AUTHOR_EMAIL", "hfc@localhost")
        .env("GIT_COMMITTER_NAME", "hfc")
        .env("GIT_COMMITTER_EMAIL", "hfc@localhost")
        .output()
        .map_err(gerr)?;
    if !out.status.success() {
        return Err(gerr(String::from_utf8_lossy(&out.stderr)));
    }
    let commit = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let ms = crate::status::now_ms();
    let r = format!("{}{ms}", prefix(ws));
    crate::git::git(root, &["update-ref", &r, &commit]).map_err(gerr)?;
    // 오래된 체크포인트 정리
    for old in list(root, ws).into_iter().skip(KEEP) {
        let _ = crate::git::git(root, &["update-ref", "-d", &old.r#ref]);
    }
    Ok(Some(Checkpoint { r#ref: r, commit, created_ms: ms, label: label.to_string() }))
}

/// 워크스페이스의 체크포인트를 모두 지운다 (아카이브 시).
pub fn clear(root: &Path, ws: u64) {
    for c in list(root, ws) {
        let _ = crate::git::git(root, &["update-ref", "-d", &c.r#ref]);
    }
}

/// diff-tree --raw 한 줄: 상태, 경로, 체크포인트 쪽 모드·blob
struct RawChange {
    status: String,
    path: String,
    old_mode: String,
    old_sha: String,
}

fn changed_raw(root: &Path, commit: &str) -> Result<Vec<RawChange>, RpcError> {
    let now = snapshot_tree(root)?;
    let out = crate::git::git(root, &["diff-tree", "-r", "--raw", "--no-abbrev", "--no-renames", "-z", commit, &now]).map_err(gerr)?;
    let mut v = Vec::new();
    let mut it = out.split('\0').filter(|s| !s.is_empty());
    // 형식: ":<옛 모드> <새 모드> <옛 sha> <새 sha> <상태>\0<경로>\0"
    while let (Some(head), Some(path)) = (it.next(), it.next()) {
        let f: Vec<&str> = head.trim_start_matches(':').split(' ').collect();
        if f.len() < 5 {
            continue;
        }
        v.push(RawChange { status: f[4].to_string(), path: path.to_string(), old_mode: f[0].to_string(), old_sha: f[2].to_string() });
    }
    Ok(v)
}

/// 체크포인트 이후 바뀐 파일 (name-status) — 체크포인트 트리 ↔ 현재 스냅샷 트리
pub fn changed_since(root: &Path, commit: &str) -> Result<Vec<(String, String)>, RpcError> {
    Ok(changed_raw(root, commit)?.into_iter().map(|c| (c.status, c.path)).collect())
}

/// 체크포인트의 blob 하나를 파일 종류(일반·실행·심볼릭 링크)에 맞춰 되살린다.
fn restore_entry(root: &Path, abs: &Path, mode: &str, sha: &str) -> std::io::Result<()> {
    let out = Command::new("git").arg("-C").arg(root).args(["cat-file", "blob", sha]).output()?;
    if !out.status.success() {
        return Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    // 지금 자리에 있는 것(심볼릭 링크·다른 파일·빈 디렉터리)을 먼저 치운다 — 링크를 따라가 바깥 파일을 덮어쓰지 않도록
    if let Ok(meta) = std::fs::symlink_metadata(abs) {
        if meta.is_dir() { std::fs::remove_dir(abs)? } else { std::fs::remove_file(abs)? }
    }
    if let Some(p) = abs.parent() {
        std::fs::create_dir_all(p)?;
    }
    if mode == "120000" {
        crate::platform::restore_symlink(&out.stdout, abs)?;
    } else {
        std::fs::write(abs, &out.stdout)?;
        if mode == "100755" {
            crate::platform::make_executable(abs)?;
        }
    }
    Ok(())
}

/// 파일들을 체크포인트 시점으로 되돌린다 (인덱스·HEAD는 그대로). 되돌린 경로 목록을 돌려준다.
/// 한 파일이 실패해도 나머지는 계속 처리하고, 실패가 있으면 마지막에 모아서 오류로 알린다.
pub fn restore(root: &Path, commit: &str, only: Option<&[String]>) -> Result<Vec<String>, RpcError> {
    let mut changed: Vec<RawChange> =
        changed_raw(root, commit)?.into_iter().filter(|c| only.is_none_or(|only| only.iter().any(|p| p == &c.path))).collect();
    // 새로 생긴 파일을 먼저 지운다 (파일 `foo` → 디렉터리 `foo/` 처럼 자리가 바뀐 경우 되살릴 자리를 비우기 위해)
    changed.sort_by_key(|c| c.status != "A");
    let mut done = Vec::new();
    let mut errors = Vec::new();
    for c in changed {
        let abs = root.join(&c.path);
        let res = if c.status == "A" {
            // 체크포인트 이후 새로 생긴 파일 → 지운다
            let _ = std::fs::remove_file(&abs);
            Ok(())
        } else if c.old_mode == "160000" {
            // 서브모듈(gitlink)은 되돌리지 않는다
            continue;
        } else {
            restore_entry(root, &abs, &c.old_mode, &c.old_sha)
        };
        match res {
            Ok(()) => done.push(c.path),
            Err(e) => errors.push(format!("{}: {e}", c.path)),
        }
    }
    if !errors.is_empty() {
        return Err(gerr(format!("restored {} file(s); failed: {}", done.len(), errors.join("; "))));
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        assert!(Command::new("git").arg("-C").arg(dir).args(args).status().unwrap().success());
    }

    #[test]
    fn checkpoint_diff_restore_keeps_user_index() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        sh(r, &["init", "-q", "-b", "main"]);
        sh(r, &["config", "user.email", "t@e"]);
        sh(r, &["config", "user.name", "t"]);
        std::fs::write(r.join("a.txt"), "one\n").unwrap();
        sh(r, &["add", "."]);
        sh(r, &["commit", "-qm", "init"]);
        // 사용자가 스테이징해 둔 변경
        std::fs::write(r.join("staged.txt"), "staged\n").unwrap();
        sh(r, &["add", "staged.txt"]);
        let index_before = crate::git::git(r, &["diff", "--cached", "--name-only"]).unwrap();

        let c1 = create(r, 1, "turn 1").unwrap().unwrap();
        assert!(create(r, 1, "same").unwrap().is_none(), "no-op checkpoint skipped");
        // 에이전트 턴: 수정 + 새 파일
        std::fs::write(r.join("a.txt"), "two\n").unwrap();
        std::fs::write(r.join("new.txt"), "new\n").unwrap();
        let ch = changed_since(r, &c1.commit).unwrap();
        assert_eq!(ch, vec![("M".into(), "a.txt".into()), ("A".into(), "new.txt".into())]);
        // 사용자 인덱스·브랜치 그대로
        assert_eq!(crate::git::git(r, &["diff", "--cached", "--name-only"]).unwrap(), index_before);
        assert_eq!(crate::git::git(r, &["rev-list", "--count", "HEAD"]).unwrap(), "1");
        // 되돌리기
        let restored = restore(r, &c1.commit, None).unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap(), "one\n");
        assert!(!r.join("new.txt").exists());
        assert!(r.join("staged.txt").exists());
        assert_eq!(list(r, 1).len(), 1);
        clear(r, 1);
        assert!(list(r, 1).is_empty());
    }

    fn init_repo(r: &Path) {
        sh(r, &["init", "-q", "-b", "main"]);
        sh(r, &["config", "user.email", "t@e"]);
        sh(r, &["config", "user.name", "t"]);
    }

    #[test]
    fn concurrent_snapshots_use_separate_indexes() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        init_repo(r);
        for i in 0..20 {
            std::fs::write(r.join(format!("f{i}.txt")), format!("{i}\n")).unwrap();
        }
        sh(r, &["add", "."]);
        sh(r, &["commit", "-qm", "init"]);
        std::fs::write(r.join("untracked.txt"), "u\n").unwrap();
        let expected = snapshot_tree(r).unwrap();
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let r = r.to_path_buf();
                std::thread::spawn(move || (0..5).map(|_| snapshot_tree(&r).unwrap()).collect::<Vec<_>>())
            })
            .collect();
        for h in handles {
            for t in h.join().unwrap() {
                assert_eq!(t, expected, "동시 스냅샷이 빈 트리·HEAD 트리로 깨지지 않아야 한다");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn restore_handles_symlinks_exec_bit_and_file_to_dir() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        init_repo(r);
        std::fs::write(r.join("AGENTS.md"), "agents\n").unwrap();
        std::fs::create_dir_all(r.join("docs")).unwrap();
        std::fs::write(r.join("docs/AGENTS.md"), "docs agents\n").unwrap();
        std::os::unix::fs::symlink("AGENTS.md", r.join("CLAUDE.md")).unwrap();
        std::os::unix::fs::symlink("AGENTS.md", r.join("gone-link")).unwrap();
        std::fs::write(r.join("run.sh"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(r.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(r.join("foo"), "foo file\n").unwrap();
        sh(r, &["add", "."]);
        sh(r, &["commit", "-qm", "init"]);
        let c = create(r, 1, "turn").unwrap().unwrap();

        // 에이전트 턴: 링크 대상 변경, 링크 삭제, 실행 파일 삭제, 파일 → 디렉터리
        std::fs::remove_file(r.join("CLAUDE.md")).unwrap();
        std::os::unix::fs::symlink("docs/AGENTS.md", r.join("CLAUDE.md")).unwrap();
        std::fs::remove_file(r.join("gone-link")).unwrap();
        std::fs::remove_file(r.join("run.sh")).unwrap();
        std::fs::remove_file(r.join("foo")).unwrap();
        std::fs::create_dir_all(r.join("foo")).unwrap();
        std::fs::write(r.join("foo/bar.txt"), "bar\n").unwrap();

        let restored = restore(r, &c.commit, None).unwrap();
        assert_eq!(restored.len(), 5, "{restored:?}");
        // 링크를 따라가 다른 파일을 덮어쓰지 않는다
        assert_eq!(std::fs::read_to_string(r.join("docs/AGENTS.md")).unwrap(), "docs agents\n");
        assert_eq!(std::fs::read_link(r.join("CLAUDE.md")).unwrap(), Path::new("AGENTS.md"));
        assert_eq!(std::fs::read_link(r.join("gone-link")).unwrap(), Path::new("AGENTS.md"));
        assert_eq!(std::fs::metadata(r.join("run.sh")).unwrap().permissions().mode() & 0o111, 0o111);
        assert_eq!(std::fs::read_to_string(r.join("foo")).unwrap(), "foo file\n");
        assert!(changed_since(r, &c.commit).unwrap().is_empty());
    }
}
