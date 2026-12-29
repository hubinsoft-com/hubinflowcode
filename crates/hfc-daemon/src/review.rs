// 리뷰: 범위별 변경 파일 목록, 원본/수정본 내용, 코멘트를 에이전트에 보낼 텍스트로 만들기
use std::path::Path;

use hfc_proto::rpc::RpcError;
use serde::Serialize;

use crate::git::git;
use crate::repo_config::RepoConfig;

#[derive(Debug, Serialize)]
pub struct ChangedFile {
    pub path: String,
    /// A(추가) M(수정) D(삭제) R(이름 변경) U(추적 안 됨)
    pub status: String,
    pub added: Option<u64>,
    pub removed: Option<u64>,
    /// 이름 변경(R)·복사(C)의 원래 경로 — 골라 커밋·버리기 때 같이 다뤄야 한다
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
}

fn gerr(e: impl std::fmt::Display) -> RpcError {
    RpcError::new(RpcError::INTERNAL, e.to_string())
}

/// 범위의 기준 커밋: uncommitted → HEAD, branch → merge-base(기준 브랜치, HEAD)
pub fn base_ref(root: &Path, scope: &str) -> Result<String, RpcError> {
    match scope {
        "uncommitted" => Ok("HEAD".into()),
        "branch" => {
            let cfg = RepoConfig::load(root).unwrap_or_default();
            let mut candidates: Vec<String> = vec![];
            if let Some(b) = cfg.workspace.base {
                candidates.push(b);
            }
            if let Ok(h) = git(root, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]) {
                candidates.push(h);
            }
            candidates.extend(["origin/main", "origin/master", "main", "master"].map(String::from));
            for c in candidates {
                if let Ok(mb) = git(root, &["merge-base", &c, "HEAD"]) {
                    return Ok(mb);
                }
            }
            Ok("HEAD".into())
        }
        other => Err(RpcError::new(RpcError::INVALID_PARAMS, format!("unknown scope {other}"))),
    }
}

pub fn changed_files(root: &Path, scope: &str, ws_id: u64) -> Result<(String, Vec<ChangedFile>), RpcError> {
    if scope == "turn" {
        // 이번 턴 = 마지막 체크포인트 ↔ 현재 작업 트리
        let Some(cp) = crate::checkpoint::list(root, ws_id).into_iter().next() else { return Ok((String::new(), vec![])) };
        let now = crate::checkpoint::snapshot_tree(root)?;
        let mut out: Vec<ChangedFile> = crate::checkpoint::changed_since(root, &cp.commit)?
            .into_iter()
            .map(|(st, p)| ChangedFile { path: p, status: if st == "A" { "A".into() } else { st }, added: None, removed: None, orig_path: None })
            .collect();
        let num = git(root, &["diff-tree", "-r", "--numstat", "--no-renames", "-z", &cp.commit, &now]).map_err(gerr)?;
        apply_numstat(&mut out, &num);
        return Ok((cp.commit, out));
    }
    let base = base_ref(root, scope)?;
    let mut out: Vec<ChangedFile> = Vec::new();
    // 상태 (이름 변경 감지)
    let ns = git(root, &["diff", "--name-status", "-M", "-z", &base]).map_err(gerr)?;
    let mut it = ns.split('\0').filter(|s| !s.is_empty());
    while let Some(st) = it.next() {
        let code = &st[..1];
        let (path, orig_path) = if code == "R" || code == "C" {
            let orig = it.next().map(str::to_string);
            (it.next().unwrap_or(""), orig)
        } else {
            (it.next().unwrap_or(""), None)
        };
        out.push(ChangedFile { path: path.to_string(), status: code.to_string(), added: None, removed: None, orig_path });
    }
    // 줄 수
    let num = git(root, &["diff", "--numstat", "-M", "-z", &base]).map_err(gerr)?;
    apply_numstat(&mut out, &num);
    // 추적 안 된 새 파일
    let untracked = git(root, &["ls-files", "--others", "--exclude-standard", "-z"]).map_err(gerr)?;
    for p in untracked.split('\0').filter(|s| !s.is_empty()) {
        let lines = std::fs::read_to_string(root.join(p)).map(|s| s.lines().count() as u64).ok();
        out.push(ChangedFile { path: p.to_string(), status: "U".into(), added: lines, removed: Some(0), orig_path: None });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((base, out))
}

/// `--numstat -z` 출력을 (추가, 삭제, 경로)로 푼다. 이름 변경은 "a\tr\t\0옛 경로\0새 경로\0" 형식이라 새 경로를 쓴다.
fn parse_numstat_z(s: &str) -> Vec<(Option<u64>, Option<u64>, String)> {
    let mut v = Vec::new();
    let mut it = s.split('\0');
    while let Some(rec) = it.next() {
        if rec.is_empty() {
            continue;
        }
        let mut p = rec.splitn(3, '\t');
        let (a, r, path) = (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or(""));
        let path = if path.is_empty() {
            it.next();
            it.next().unwrap_or("")
        } else {
            path
        };
        v.push((a.parse().ok(), r.parse().ok(), path.to_string()));
    }
    v
}

/// 줄 수를 경로가 정확히 같은 파일에만 붙인다.
pub(crate) fn apply_numstat(out: &mut [ChangedFile], num: &str) {
    for (a, r, path) in parse_numstat_z(num) {
        if let Some(f) = out.iter_mut().find(|f| f.path == path) {
            f.added = a;
            f.removed = r;
        }
    }
}

/// (원본, 수정본) 내용. 없으면 None. 원본은 git 객체 바이트 그대로 (끝 줄바꿈 보존).
pub fn file_pair(root: &Path, base: &str, path: &str) -> (Option<String>, Option<String>) {
    let original = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "-p", &format!("{base}:{path}")])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let modified = std::fs::read_to_string(root.join(path)).ok();
    (original, modified)
}

/// 코멘트 묶음을 에이전트에게 붙여 넣을 텍스트로 만든다.
pub fn format_comments(comments: &[serde_json::Value]) -> String {
    let mut out = String::from("다음 리뷰 코멘트를 반영해 줘.\n");
    for (i, c) in comments.iter().enumerate() {
        let path = c["path"].as_str().unwrap_or("");
        let (s, e) = (c["line_start"].as_i64().unwrap_or(0), c["line_end"].as_i64().unwrap_or(0));
        let loc = if s == e { format!("{path}:{s}") } else { format!("{path}:{s}-{e}") };
        out.push_str(&format!("\n{}. {loc}\n", i + 1));
        let quote = c["quote"].as_str().unwrap_or("");
        for l in quote.lines().take(5) {
            out.push_str(&format!("   > {l}\n"));
        }
        if quote.lines().count() > 5 {
            out.push_str("   > …\n");
        }
        for l in c["body"].as_str().unwrap_or("").lines() {
            out.push_str(&format!("   {l}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_comments() {
        let cs = vec![
            serde_json::json!({ "path": "src/a.rs", "line_start": 42, "line_end": 48, "quote": "let t = x.unwrap();", "body": "unwrap 대신 401 반환" }),
            serde_json::json!({ "path": "src/b.rs", "line_start": 10, "line_end": 10, "quote": "1\n2\n3\n4\n5\n6", "body": "삭제" }),
        ];
        let t = format_comments(&cs);
        assert!(t.starts_with("다음 리뷰 코멘트를 반영해 줘.\n"));
        assert!(t.contains("1. src/a.rs:42-48\n   > let t = x.unwrap();\n   unwrap 대신 401 반환\n"));
        assert!(t.contains("2. src/b.rs:10\n"));
        assert!(t.contains("   > …\n"));
    }

    fn sh(dir: &Path, args: &[&str]) {
        assert!(std::process::Command::new("git").arg("-C").arg(dir).args(args).status().unwrap().success());
    }

    #[test]
    fn numstat_matches_exact_paths_renames_and_unicode() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        sh(r, &["init", "-q", "-b", "main"]);
        sh(r, &["config", "user.email", "t@e"]);
        sh(r, &["config", "user.name", "t"]);
        std::fs::create_dir_all(r.join("src/old")).unwrap();
        std::fs::write(r.join("a.rs"), "1\n").unwrap();
        std::fs::write(r.join("data.rs"), "1\n").unwrap();
        std::fs::write(r.join("한글.txt"), "1\n").unwrap();
        std::fs::write(r.join("src/old/f.rs"), "a\nb\nc\nd\ne\nf\ng\nh\n").unwrap();
        sh(r, &["add", "."]);
        sh(r, &["commit", "-qm", "init"]);
        std::fs::write(r.join("a.rs"), "1\n2\n").unwrap();
        std::fs::write(r.join("data.rs"), "1\n2\n3\n").unwrap();
        std::fs::write(r.join("한글.txt"), "1\n2\n3\n4\n").unwrap();
        std::fs::create_dir_all(r.join("src/new")).unwrap();
        sh(r, &["mv", "src/old/f.rs", "src/new/f.rs"]);
        std::fs::write(r.join("src/new/f.rs"), "a\nb\nc\nd\ne\nf\ng\nh\ni\n").unwrap();

        let (_, files) = changed_files(r, "uncommitted", 0).unwrap();
        let get = |p: &str| files.iter().find(|f| f.path == p).unwrap_or_else(|| panic!("{p} missing: {files:?}"));
        assert_eq!((get("a.rs").added, get("a.rs").removed), (Some(1), Some(0)));
        assert_eq!((get("data.rs").added, get("data.rs").removed), (Some(2), Some(0)));
        assert_eq!((get("한글.txt").added, get("한글.txt").removed), (Some(3), Some(0)));
        let f = get("src/new/f.rs");
        assert_eq!(f.status, "R");
        assert_eq!((f.added, f.removed), (Some(1), Some(0)));
    }

    #[test]
    fn parses_numstat_z_records() {
        let v = parse_numstat_z("1\t0\ta.rs\0-\t-\tbin.png\x002\t1\t\0old/f.rs\0new/f.rs\0");
        assert_eq!(v, vec![(Some(1), Some(0), "a.rs".into()), (None, None, "bin.png".into()), (Some(2), Some(1), "new/f.rs".into())]);
    }
}
