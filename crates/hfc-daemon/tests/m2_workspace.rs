// M2 완료 조건 검증: 프로젝트 등록, worktree 생성·부트스트랩, 아카이브 보호, open 경로 해석·알림
#![cfg(unix)] // sh·zsh로 만든 가짜 에이전트를 쓴다. Windows는 win_port.rs
mod common;

use std::path::Path;
use std::process::Command;

use common::TestDaemon;
use hfc_client::{Client, ClientError};
use hfc_proto::rpc::RpcError;
use hfc_proto::types::{OpenResult, ProjectInfo, ProjectKind, SessionInfo, WorkspaceInfo, WorkspaceKind};
use serde_json::json;

fn sh(dir: &Path, args: &[&str]) {
    let ok = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(ok.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&ok.stderr));
}

fn make_repo(root: &Path) -> std::path::PathBuf {
    let repo = root.join("myapp");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    sh(&repo, &["init", "-q", "-b", "main"]);
    sh(&repo, &["config", "user.email", "t@example.com"]);
    sh(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(repo.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
    std::fs::write(repo.join("hfc.toml"), "[worktree]\ninclude = [\".env\"]\nshare = [\"node_modules\"]\n").unwrap();
    sh(&repo, &["add", "."]);
    sh(&repo, &["commit", "-q", "-m", "init"]);
    std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
    std::fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
    std::fs::canonicalize(repo).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn worktree_lifecycle_and_open() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = make_repo(d._dir.path());

    // open: 레포 안의 파일 → 프로젝트·local 워크스페이스 자동 생성
    let r: OpenResult = c.call("open", json!({ "path": repo.join("src/main.rs"), "line": 1 })).await.unwrap();
    assert_eq!(r.project.kind, ProjectKind::Git);
    assert_eq!(r.workspace.kind, WorkspaceKind::Local);
    assert_eq!(r.workspace.branch.as_deref(), Some("main"));
    assert_eq!(r.file.as_deref(), Some("src/main.rs"));
    assert_eq!(r.delivered, 0, "no gui client yet");

    // 같은 경로를 다시 열면 같은 워크스페이스
    let r2: OpenResult = c.call("open", json!({ "path": repo })).await.unwrap();
    assert_eq!(r2.workspace.id, r.workspace.id);

    // worktree 생성 + include 복사 + share 심볼릭 링크
    let ws: WorkspaceInfo = c
        .call("workspace.create", json!({ "project_id": r.project.id, "branch": "feat/login" }))
        .await
        .unwrap();
    assert_eq!(ws.kind, WorkspaceKind::Worktree);
    assert_eq!(ws.slug, "feat-login");
    let wt = Path::new(&ws.path);
    assert_eq!(std::fs::read_to_string(wt.join(".env")).unwrap(), "SECRET=1\n");
    assert!(wt.join("node_modules").is_symlink());
    assert!(wt.join("src/main.rs").exists());

    // worktree 안 경로를 open → 그 워크스페이스로 해석
    let r3: OpenResult = c.call("open", json!({ "path": wt.join("src") })).await.unwrap();
    assert_eq!(r3.workspace.id, ws.id);

    // GUI 클라이언트가 있으면 ui.open_workspace 알림이 간다
    let gui = Client::connect(&d.paths.socket(), "gui").await.unwrap();
    let mut ev = gui.subscribe();
    let r4: OpenResult = c.call("open", json!({ "path": wt, "agent": "claude" })).await.unwrap();
    assert_eq!(r4.delivered, 1);
    let m = loop {
        let m = ev.recv().await.unwrap();
        if m.method.as_deref() == Some("ui.open_workspace") {
            break m;
        }
    };
    assert_eq!(m.params.unwrap()["workspace_id"], ws.id);

    // 워크스페이스 세션은 그 경로에서 시작하고 HFC_WORKSPACE를 받는다
    let s: SessionInfo = c
        .call("session.spawn", json!({ "workspace_id": ws.id, "argv": ["/bin/sh", "-c", "echo $HFC_WORKSPACE; pwd; sleep 5"] }))
        .await
        .unwrap();
    assert_eq!(s.cwd, ws.path);

    // 미커밋 변경이 있으면 아카이브 거부
    std::fs::write(wt.join("src/new.rs"), "// new\n").unwrap();
    let err = c.call_value("workspace.archive", json!({ "workspace_id": ws.id })).await.unwrap_err();
    assert!(matches!(err, ClientError::Rpc(RpcError { code: RpcError::CONFLICT, .. })), "{err}");
    assert!(wt.exists());

    // force면 제거되고 세션도 정리된다
    let archived: WorkspaceInfo = c.call("workspace.archive", json!({ "workspace_id": ws.id, "force": true })).await.unwrap();
    assert!(archived.archived);
    assert!(!wt.exists());
    let sessions: Vec<SessionInfo> = c.call("session.list", json!({})).await.unwrap();
    assert!(sessions.iter().all(|x| x.id != s.id));

    let list: Vec<WorkspaceInfo> = c.call("workspace.list", json!({})).await.unwrap();
    assert_eq!(list.len(), 1);
    let projects: Vec<ProjectInfo> = c.call("project.list", json!({})).await.unwrap();
    assert_eq!(projects.len(), 1);

    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn open_plain_folder_and_persist() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let dir = d._dir.path().join("notes");
    std::fs::create_dir_all(&dir).unwrap();
    let r: OpenResult = c.call("open", json!({ "path": dir })).await.unwrap();
    assert_eq!(r.project.kind, ProjectKind::Folder);
    assert_eq!(r.workspace.branch, None);
    let _: serde_json::Value = c.call("workspace.layout.set", json!({ "workspace_id": r.workspace.id, "layout": "{\"a\":1}" })).await.unwrap();
    let paths = d.paths.clone();
    d.handle.abort();
    // 같은 홈으로 다시 시작해도 남아 있어야 한다 → 저장소 파일로 직접 확인
    let store = hfc_daemon::store::Store::open(&paths.db()).unwrap();
    assert_eq!(store.projects().unwrap().len(), 1);
    assert_eq!(store.layout(r.workspace.id).unwrap().as_deref(), Some("{\"a\":1}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_foreign_worktree_keeps_users_checkout() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = make_repo(d._dir.path());
    // 사용자가 hfc 밖에서 직접 만든 worktree
    let foreign = d._dir.path().join("my-own-wt");
    sh(&repo, &["worktree", "add", "-q", "-b", "mine", foreign.to_str().unwrap()]);
    let r: OpenResult = c.call("open", json!({ "path": foreign, "target": "none" })).await.unwrap();
    assert_eq!(r.workspace.kind, WorkspaceKind::Worktree);
    let _: WorkspaceInfo = c.call("workspace.archive", json!({ "workspace_id": r.workspace.id, "force": true, "delete_branch": true })).await.unwrap();
    assert!(foreign.join("src/main.rs").exists(), "user's own worktree must not be removed");
    let branches = Command::new("git").arg("-C").arg(&repo).args(["branch", "--list", "mine"]).output().unwrap();
    assert!(!String::from_utf8_lossy(&branches.stdout).trim().is_empty(), "user's branch must not be deleted");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_workspace_keeps_path_and_survives_branch_refresh() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = make_repo(d._dir.path());
    let r: OpenResult = c.call("open", json!({ "path": repo })).await.unwrap();
    let ws = r.workspace;

    let gui = Client::connect(&d.paths.socket(), "gui").await.unwrap();
    let mut ev = gui.subscribe();
    let w: WorkspaceInfo = c.call("workspace.rename", json!({ "workspace_id": ws.id, "name": "  메인 작업  " })).await.unwrap();
    assert_eq!(w.name, "메인 작업", "trimmed");
    assert_eq!((w.path.as_str(), w.slug.as_str(), w.branch.as_deref()), (ws.path.as_str(), ws.slug.as_str(), Some("main")));
    let m = loop {
        let m = ev.recv().await.unwrap();
        if m.method.as_deref() == Some("workspace.updated") {
            break m;
        }
    };
    assert_eq!(m.params.unwrap()["name"], "메인 작업");

    // 잘못된 이름·없는 워크스페이스는 거부하고 이름을 바꾸지 않는다
    for bad in [json!(""), json!("   "), json!("a\nb"), json!("x".repeat(101))] {
        let err = c.call_value("workspace.rename", json!({ "workspace_id": ws.id, "name": bad })).await.unwrap_err();
        assert!(matches!(err, ClientError::Rpc(RpcError { code: RpcError::INVALID_PARAMS, .. })), "{err}");
    }
    let err = c.call_value("workspace.rename", json!({ "workspace_id": 9999, "name": "x" })).await.unwrap_err();
    assert!(matches!(err, ClientError::Rpc(RpcError { code: RpcError::NOT_FOUND, .. })), "{err}");

    // 브랜치가 바뀌어 다시 열어도 사용자가 정한 이름은 유지된다
    sh(&repo, &["checkout", "-q", "-b", "dev"]);
    let w2: WorkspaceInfo = c.call("workspace.create", json!({ "project_id": r.project.id })).await.unwrap();
    assert_eq!(w2.id, ws.id);
    assert_eq!(w2.branch.as_deref(), Some("dev"));
    assert_eq!(w2.name, "메인 작업");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_project_changes_display_name_only() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = make_repo(d._dir.path());
    let r: OpenResult = c.call("open", json!({ "path": repo })).await.unwrap();

    let gui = Client::connect(&d.paths.socket(), "gui").await.unwrap();
    let mut ev = gui.subscribe();
    let p: ProjectInfo = c.call("project.rename", json!({ "project_id": r.project.id, "name": "  허브 앱  " })).await.unwrap();
    assert_eq!((p.name.as_str(), p.root.as_str()), ("허브 앱", r.project.root.as_str()), "trimmed, root unchanged");
    let m = loop {
        let m = ev.recv().await.unwrap();
        if m.method.as_deref() == Some("project.updated") {
            break m;
        }
    };
    assert_eq!(m.params.unwrap()["name"], "허브 앱");
    let list: Vec<ProjectInfo> = c.call("project.list", json!({})).await.unwrap();
    assert_eq!(list[0].name, "허브 앱");

    for bad in [json!(""), json!("  "), json!("a\tb"), json!("x".repeat(101))] {
        let err = c.call_value("project.rename", json!({ "project_id": r.project.id, "name": bad })).await.unwrap_err();
        assert!(matches!(err, ClientError::Rpc(RpcError { code: RpcError::INVALID_PARAMS, .. })), "{err}");
    }
    let err = c.call_value("project.rename", json!({ "project_id": 9999, "name": "x" })).await.unwrap_err();
    assert!(matches!(err, ClientError::Rpc(RpcError { code: RpcError::NOT_FOUND, .. })), "{err}");

    // 다시 열어도 이름 유지, 새 worktree 경로는 폴더 이름(myapp) 기준
    let r2: OpenResult = c.call("open", json!({ "path": repo })).await.unwrap();
    assert_eq!(r2.project.name, "허브 앱");
    let wt: WorkspaceInfo = c.call("workspace.create", json!({ "project_id": r.project.id, "branch": "feat/x" })).await.unwrap();
    assert!(wt.path.ends_with("/myapp/feat-x"), "{}", wt.path);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn workspace_follows_branch_change_without_reopen() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = make_repo(d._dir.path());
    let r: OpenResult = c.call("open", json!({ "path": repo })).await.unwrap();
    assert_eq!((r.workspace.name.as_str(), r.workspace.branch.as_deref()), ("main", Some("main")));

    let current = || async {
        let list: Vec<WorkspaceInfo> = c.call("workspace.list", json!({})).await.unwrap();
        list.into_iter().find(|w| w.id == r.workspace.id).unwrap()
    };
    let wait_for = |want: &'static str| async move {
        for _ in 0..50 {
            let w = current().await;
            if w.branch.as_deref() == Some(want) {
                return w;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        panic!("branch never became {want}");
    };

    // 이름이 브랜치 그대로면 따라간다 (merge 후 main으로 돌아가는 경우 등)
    sh(&repo, &["checkout", "-q", "-b", "feature/x"]);
    let w = wait_for("feature/x").await;
    assert_eq!(w.name, "feature/x");
    sh(&repo, &["checkout", "-q", "main"]);
    assert_eq!(wait_for("main").await.name, "main");

    // 사용자가 정한 이름은 유지
    let _: WorkspaceInfo = c.call("workspace.rename", json!({ "workspace_id": r.workspace.id, "name": "내 작업" })).await.unwrap();
    sh(&repo, &["checkout", "-q", "-b", "dev"]);
    assert_eq!(wait_for("dev").await.name, "내 작업");
    d.stop().await;
}

/// 프로젝트를 목록에서 지우면 그 세션은 끝나고 목록·워크스페이스가 사라지지만 폴더·파일은 그대로
#[tokio::test(flavor = "multi_thread")]
async fn remove_project_ends_sessions_and_keeps_files() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = make_repo(d._dir.path());
    let r: OpenResult = c.call("open", json!({ "path": repo })).await.unwrap();
    let s: SessionInfo = c.call("session.spawn", json!({ "workspace_id": r.workspace.id, "argv": ["/bin/sh", "-c", "sleep 60"] })).await.unwrap();

    // worktree가 있으면 먼저 아카이브하라고 거부
    let wt: WorkspaceInfo = c.call("workspace.create", json!({ "project_id": r.project.id, "branch": "feat/rm" })).await.unwrap();
    let err = c.call_value("project.remove", json!({ "project_id": r.project.id })).await.unwrap_err();
    assert!(matches!(err, ClientError::Rpc(RpcError { code: RpcError::CONFLICT, .. })), "{err}");
    let _: WorkspaceInfo = c.call("workspace.archive", json!({ "workspace_id": wt.id, "force": true, "delete_branch": true })).await.unwrap();

    c.call_value("project.remove", json!({ "project_id": r.project.id })).await.unwrap();
    let projects: Vec<ProjectInfo> = c.call("project.list", json!({})).await.unwrap();
    assert!(projects.is_empty());
    let wss: Vec<WorkspaceInfo> = c.call("workspace.list", json!({})).await.unwrap();
    assert!(wss.is_empty(), "{wss:?}");
    let sessions: Vec<SessionInfo> = c.call("session.list", json!({})).await.unwrap();
    assert!(sessions.iter().all(|x| x.id != s.id), "session ended");
    assert!(repo.join("src/main.rs").exists(), "files untouched");
    // 다시 열면 새 프로젝트로 등록된다
    let r2: OpenResult = c.call("open", json!({ "path": repo })).await.unwrap();
    assert_eq!(r2.project.root, r.project.root);
    d.stop().await;
}
