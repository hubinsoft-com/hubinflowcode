// M6 검증: 미커밋·브랜치 범위 변경 목록, 원본/수정본, 코멘트 → 에이전트 일괄 전송(브래킷 붙여넣기)
#![cfg(unix)] // sh·zsh로 만든 가짜 에이전트를 쓴다. Windows는 win_port.rs
mod common;

use std::path::Path;
use std::process::Command;

use common::{TestDaemon, eventually};
use hfc_proto::types::{OpenResult, ScreenText, SessionInfo, WorkspaceInfo};
use serde_json::{Value, json};

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

#[tokio::test(flavor = "multi_thread")]
async fn review_scopes_and_submit() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = d._dir.path().join("app");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@e"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("src/a.rs"), "fn a() {}\n").unwrap();
    std::fs::write(repo.join("src/old.rs"), "// old\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);

    let r: OpenResult = c.call("open", json!({ "path": repo, "target": "none" })).await.unwrap();
    let ws: WorkspaceInfo = c.call("workspace.create", json!({ "project_id": r.project.id, "branch": "feat/x" })).await.unwrap();
    let wt = Path::new(&ws.path);
    // 브랜치에서 커밋 1개 + 미커밋 변경
    std::fs::write(wt.join("src/a.rs"), "fn a() {\n    let t = x.unwrap();\n}\n").unwrap();
    git(wt, &["commit", "-qam", "edit a"]);
    std::fs::write(wt.join("src/b.rs"), "fn b() {}\n").unwrap();
    std::fs::remove_file(wt.join("src/old.rs")).unwrap();

    let un = c.call_value("review.files", json!({ "workspace_id": ws.id, "scope": "uncommitted" })).await.unwrap();
    let files: Vec<(String, String)> = un["files"].as_array().unwrap().iter().map(|f| (f["path"].as_str().unwrap().into(), f["status"].as_str().unwrap().into())).collect();
    assert_eq!(files, vec![("src/b.rs".into(), "U".into()), ("src/old.rs".into(), "D".into())], "{un}");

    let br = c.call_value("review.files", json!({ "workspace_id": ws.id, "scope": "branch" })).await.unwrap();
    let paths: Vec<&str> = br["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(paths, vec!["src/a.rs", "src/b.rs", "src/old.rs"], "{br}");
    let a = br["files"].as_array().unwrap().iter().find(|f| f["path"] == "src/a.rs").unwrap();
    assert_eq!(a["added"], 3);
    assert_eq!(a["removed"], 1);

    let pair = c.call_value("review.file", json!({ "workspace_id": ws.id, "base": br["base"], "path": "src/a.rs" })).await.unwrap();
    assert_eq!(pair["original"], "fn a() {}\n");
    assert!(pair["modified"].as_str().unwrap().contains("unwrap"));
    let gone = c.call_value("review.file", json!({ "workspace_id": ws.id, "base": "HEAD", "path": "src/old.rs" })).await.unwrap();
    assert_eq!(gone["modified"], Value::Null);

    // 코멘트 2개 → 에이전트(cat)로 전송
    for (line, body) in [(2, "unwrap 대신 401을 반환"), (1, "함수 이름을 바꿔 줘")] {
        c.call_value(
            "comment.add",
            json!({ "workspace_id": ws.id, "path": "src/a.rs", "line_start": line, "line_end": line, "quote": "    let t = x.unwrap();", "body": body }),
        )
        .await
        .unwrap();
    }
    let agent: SessionInfo = c.call("session.spawn", json!({ "workspace_id": ws.id, "argv": ["/bin/sh", "-c", "printf '\\033[?2004h'; cat"] })).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let res = c.call_value("review.submit", json!({ "workspace_id": ws.id, "session_id": agent.id, "submit": false })).await.unwrap();
    assert_eq!(res["sent"], 2);
    assert!(eventually(|| async {
        let s: ScreenText = c.call("session.read", json!({ "session_id": agent.id })).await.unwrap();
        s.text.contains("다음 리뷰 코멘트를 반영해 줘.") && s.text.contains("unwrap 대신 401을 반환")
    })
    .await);
    let left = c.call_value("comment.list", json!({ "workspace_id": ws.id, "state": "draft" })).await.unwrap();
    assert_eq!(left.as_array().unwrap().len(), 0);
    let sent = c.call_value("comment.list", json!({ "workspace_id": ws.id, "state": "sent" })).await.unwrap();
    assert_eq!(sent[0]["sent_to"], agent.id);
    // 초안이 없으면 다시 보낼 수 없다
    assert!(c.call_value("review.submit", json!({ "workspace_id": ws.id, "session_id": agent.id })).await.is_err());
    d.stop().await;
}

/// GitHub Desktop식 Changes·기록 뷰 RPC: 골라 커밋, 기록·커밋 파일·전후 내용, 동기화 상태, 변경 버리기
#[tokio::test(flavor = "multi_thread")]
async fn changes_history_rpcs() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = d._dir.path().join("gh");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@e"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    let r: OpenResult = c.call("open", json!({ "path": repo, "target": "none" })).await.unwrap();
    let id = r.workspace.id;

    std::fs::write(repo.join("a.txt"), "a2\n").unwrap();
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    std::fs::write(repo.join("c.txt"), "c\n").unwrap();
    c.call_value("git.commit", json!({ "workspace_id": id, "message": "pick a,b\n\ndetail", "paths": ["a.txt", "b.txt"] })).await.unwrap();
    let un = c.call_value("review.files", json!({ "workspace_id": id, "scope": "uncommitted" })).await.unwrap();
    assert_eq!(un["files"].as_array().unwrap().len(), 1, "c.txt left: {un}");
    let err = c.call_value("git.commit", json!({ "workspace_id": id, "message": "x", "paths": [] })).await;
    assert!(err.is_err(), "empty selection rejected");

    let log = c.call_value("git.log", json!({ "workspace_id": id, "limit": 10 })).await.unwrap();
    assert_eq!((log[0]["subject"].as_str(), log[0]["body"].as_str(), log[0]["unpushed"].as_bool()), (Some("pick a,b"), Some("detail"), Some(true)));
    let h = log[0]["hash"].as_str().unwrap();
    let files = c.call_value("git.commit_files", json!({ "workspace_id": id, "commit": h })).await.unwrap();
    let names: Vec<&str> = files.as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(names, ["a.txt", "b.txt"]);
    let pair = c.call_value("git.commit_file", json!({ "workspace_id": id, "commit": h, "path": "a.txt" })).await.unwrap();
    assert_eq!((pair["original"].as_str(), pair["modified"].as_str()), (Some("a\n"), Some("a2\n")));

    let st = c.call_value("git.sync_status", json!({ "workspace_id": id })).await.unwrap();
    assert_eq!((st["branch"].as_str(), st["has_remote"].as_bool(), st["upstream"].is_null()), (Some("main"), Some(false), true));
    assert_eq!(st["head"].as_str(), Some(h));

    // 실제 버리기는 휴지통(실제 HOME)을 건드리므로 단위 테스트(gitview)에서 확인하고, 여기서는 경로 검증만
    let err = c.call_value("git.discard", json!({ "workspace_id": id, "paths": ["../x"] })).await;
    assert!(err.is_err());
    assert!(repo.join("c.txt").exists());
    d.stop().await;
}
