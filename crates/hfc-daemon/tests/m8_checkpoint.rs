// M8 검증: 턴 시작 훅 → 체크포인트, "이번 턴" 리뷰 범위, 되돌리기, 데몬 재시작 후 세션 재개
#![cfg(unix)] // sh·zsh로 만든 가짜 에이전트를 쓴다. Windows는 win_port.rs
mod common;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use common::{TestDaemon, eventually};
use hfc_client::Client;
use hfc_daemon::HfcPaths;
use hfc_proto::types::{OpenResult, ScreenText, SessionInfo};
use serde_json::json;

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

#[tokio::test(flavor = "multi_thread")]
async fn turn_checkpoint_review_restore() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = d._dir.path().join("app");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@e"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("a.txt"), "v1\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    // 지난 턴의 미커밋 변경 (이번 턴 범위에는 안 보여야 한다)
    std::fs::write(repo.join("a.txt"), "v2 (previous turn)\n").unwrap();

    let r: OpenResult = c.call("open", json!({ "path": repo, "target": "none" })).await.unwrap();
    let ws = r.workspace.id;
    let s: SessionInfo = c.call("session.spawn", json!({ "workspace_id": ws, "argv": ["/bin/sh", "-c", "sleep 60"] })).await.unwrap();
    c.call_value("hook.report", json!({ "session_id": s.id, "agent": "claude", "event": "UserPromptSubmit", "payload": { "session_id": "agent-xyz" } })).await.unwrap();
    assert!(
        eventually(|| async { c.call_value("checkpoint.list", json!({ "workspace_id": ws })).await.unwrap().as_array().unwrap().len() == 1 }).await,
        "checkpoint at turn start"
    );
    // 에이전트 턴: b.txt 추가, a.txt 수정
    std::fs::write(repo.join("b.txt"), "new\n").unwrap();
    std::fs::write(repo.join("a.txt"), "v3 (this turn)\n").unwrap();
    let turn = c.call_value("review.files", json!({ "workspace_id": ws, "scope": "turn" })).await.unwrap();
    let files: Vec<(&str, &str)> = turn["files"].as_array().unwrap().iter().map(|f| (f["path"].as_str().unwrap(), f["status"].as_str().unwrap())).collect();
    assert_eq!(files, vec![("a.txt", "M"), ("b.txt", "A")], "{turn}");
    let pair = c.call_value("review.file", json!({ "workspace_id": ws, "base": turn["base"], "path": "a.txt" })).await.unwrap();
    assert_eq!(pair["original"], "v2 (previous turn)\n", "turn diff starts from the previous turn's state");

    // 되돌리기: 이번 턴 이전 상태로
    let res = c.call_value("checkpoint.restore", json!({ "workspace_id": ws, "commit": turn["base"] })).await.unwrap();
    assert_eq!(res["restored"].as_array().unwrap().len(), 2);
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "v2 (previous turn)\n");
    assert!(!repo.join("b.txt").exists());
    // 되돌리기 전 상태도 체크포인트로 남아 있다
    let cps = c.call_value("checkpoint.list", json!({ "workspace_id": ws })).await.unwrap();
    assert_eq!(cps.as_array().unwrap().len(), 2);
    assert!(cps[0]["label"].as_str().unwrap().contains("before restore"));
    // 사용자 브랜치는 그대로
    let head = Command::new("git").arg("-C").arg(&repo).args(["rev-list", "--count", "HEAD"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&head.stdout).trim(), "1");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_agent_can_resume_after_daemon_restart() {
    let dir = tempfile::Builder::new().prefix("hfc").tempdir_in("/tmp").unwrap();
    let paths = HfcPaths::new(dir.path().join("home"));
    std::fs::create_dir_all(paths.home()).unwrap();
    // 재개 명령이 세션 ID를 출력하는 가짜 에이전트
    std::fs::write(
        paths.config(),
        "[agent.fake]\ncommand = [\"/bin/sh\", \"-c\", \"echo fresh; sleep 60\"]\nresume = [\"/bin/sh\", \"-c\", \"echo resumed {agent_session_id}; sleep 60\"]\n",
    )
    .unwrap();
    let start = |p: HfcPaths| tokio::spawn(async move { hfc_daemon::run(p).await });
    let wait_sock = |p: &HfcPaths| {
        let p = p.clone();
        async move {
            for _ in 0..300 {
                if p.socket().exists() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    };

    let h = start(paths.clone());
    wait_sock(&paths).await;
    let c = Client::connect(&paths.socket(), "test").await.unwrap();
    let s: SessionInfo = c.call("session.spawn", json!({ "profile": "fake", "cwd": "/tmp" })).await.unwrap();
    c.call_value("hook.report", json!({ "session_id": s.id, "agent": "fake", "event": "SessionStart", "payload": { "session_id": "conv-42" } })).await.unwrap();
    let _ = c.call_value("daemon.shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(5), h).await.unwrap().unwrap().unwrap();

    let h = start(paths.clone());
    wait_sock(&paths).await;
    let c = Client::connect(&paths.socket(), "test").await.unwrap();
    let list = c.call_value("session.resumable", json!({})).await.unwrap();
    assert_eq!(list[0]["agent_session_id"], "conv-42", "{list}");
    assert_eq!(list[0]["id"], s.id);
    let resumed: SessionInfo = c.call("session.resume", json!({ "id": s.id })).await.unwrap();
    assert!(resumed.id > s.id, "session ids continue after restart");
    assert!(
        eventually(|| async {
            let t: ScreenText = c.call("session.read", json!({ "session_id": resumed.id })).await.unwrap();
            t.text.contains("resumed conv-42")
        })
        .await
    );
    assert!(c.call_value("session.resumable", json!({})).await.unwrap().as_array().unwrap().is_empty());
    let _ = c.call_value("daemon.shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
}

/// 셸 탭에서 직접 띄운 에이전트도, 일하는 중이 아니어도 데몬이 꺼질 때 떠 있었으면 재개 후보가 된다.
/// 에이전트를 끝내고 셸로 돌아온 탭은 후보가 아니다.
#[tokio::test(flavor = "multi_thread")]
async fn agent_started_inside_shell_is_resumable_after_restart() {
    let dir = tempfile::Builder::new().prefix("hfc").tempdir_in("/tmp").unwrap();
    let paths = HfcPaths::new(dir.path().join("home"));
    std::fs::create_dir_all(paths.home()).unwrap();
    std::fs::write(
        paths.config(),
        "[agent.claude]\ncommand = [\"/bin/sh\", \"-c\", \"echo fresh; sleep 60\"]\nresume = [\"/bin/sh\", \"-c\", \"echo resumed {agent_session_id}; sleep 60\"]\n",
    )
    .unwrap();
    // 이름이 claude인 가짜 에이전트 (CLAUDE_T초 뒤 끝남)
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("claude");
    std::fs::write(&fake, "#!/bin/sh\nsleep ${CLAUDE_T:-60}\n").unwrap();
    std::process::Command::new("chmod").arg("+x").arg(&fake).status().unwrap();
    let start = |p: HfcPaths| tokio::spawn(async move { hfc_daemon::run(p).await });
    let wait_sock = |p: &HfcPaths| {
        let p = p.clone();
        async move {
            for _ in 0..300 {
                if p.socket().exists() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    };

    let h = start(paths.clone());
    wait_sock(&paths).await;
    let c = Client::connect(&paths.socket(), "test").await.unwrap();
    // 작업 제어가 있는 대화형 셸: 실행한 프로그램이 포그라운드 프로세스 그룹이 된다
    let zsh = |n: &str| json!({ "argv": ["/bin/zsh", "-f", "-i"], "cwd": "/tmp", "name": n });
    let a: SessionInfo = c.call("session.spawn", zsh("zsh")).await.unwrap();
    let b: SessionInfo = c.call("session.spawn", zsh("zsh")).await.unwrap();
    let agent_of = |id: u64| {
        let c = &c;
        async move {
            let l: Vec<SessionInfo> = c.call("session.list", json!({})).await.unwrap();
            l.into_iter().find(|s| s.id == id).and_then(|s| s.status).and_then(|st| st.agent)
        }
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    c.call_value("session.send_text", json!({ "session_id": a.id, "text": format!("{} --session-id conv-7", fake.display()), "submit": true })).await.unwrap();
    c.call_value("session.send_text", json!({ "session_id": b.id, "text": format!("CLAUDE_T=2 {} --session-id gone", fake.display()), "submit": true })).await.unwrap();
    assert!(eventually(|| async { agent_of(a.id).await.as_deref() == Some("claude") }).await, "agent in shell a detected");
    assert!(eventually(|| async { agent_of(b.id).await.as_deref() == Some("claude") }).await, "agent in shell b detected");
    // b의 에이전트는 끝나고 셸로 돌아온다
    assert!(eventually(|| async { agent_of(b.id).await.is_none() }).await, "agent in shell b finished");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let _ = c.call_value("daemon.shutdown", json!({})).await;
    tokio::time::timeout(Duration::from_secs(5), h).await.unwrap().unwrap().unwrap();

    let h = start(paths.clone());
    wait_sock(&paths).await;
    let c = Client::connect(&paths.socket(), "test").await.unwrap();
    let list = c.call_value("session.resumable", json!({})).await.unwrap();
    let items = list.as_array().unwrap();
    assert_eq!(items.len(), 1, "only the shell whose agent was still running: {list}");
    assert_eq!((items[0]["id"].as_u64(), items[0]["agent_session_id"].as_str(), items[0]["name"].as_str()), (Some(a.id), Some("conv-7"), Some("claude (zsh)")));
    let resumed: SessionInfo = c.call("session.resume", json!({ "id": a.id })).await.unwrap();
    assert!(
        eventually(|| async {
            let t: ScreenText = c.call("session.read", json!({ "session_id": resumed.id })).await.unwrap();
            t.text.contains("resumed conv-7")
        })
        .await
    );
    let _ = c.call_value("daemon.shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
}
