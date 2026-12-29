// M7 완료 조건 검증: 같은 레포 워크스페이스 2개가 각자 포트·환경·서비스를 충돌 없이 동시에 띄운다
#![cfg(unix)] // sh·zsh로 만든 가짜 에이전트를 쓴다. Windows는 win_port.rs
mod common;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use common::{TestDaemon, eventually};
use hfc_proto::types::{OpenResult, ScreenText, SessionInfo, WorkspaceInfo};
use serde_json::{Value, json};

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

const HFC_TOML: &str = r#"
[worktree]
include = [".env"]

[scripts]
setup = "echo setup-ran > .setup-marker"
teardown = "echo bye > ../teardown-$HFC_WORKSPACE.txt"

[ports]
names = ["web", "api"]

[env]
COMPOSE_PROJECT_NAME = "myapp-${HFC_WORKSPACE}"
DATABASE_URL = "postgres://localhost:${HFC_PORT_API}/app_${HFC_WORKSPACE}"

[services.web]
command = "python3 -m http.server ${HFC_PORT_WEB} --bind 127.0.0.1"
ready = { http = "http://127.0.0.1:${HFC_PORT_WEB}/" }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn two_workspaces_isolated() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = d._dir.path().join("myapp");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@e"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("hfc.toml"), HFC_TOML).unwrap();
    std::fs::write(repo.join(".gitignore"), ".env\n.setup-marker\n").unwrap();
    std::fs::write(repo.join("index.html"), "hi\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();

    let r: OpenResult = c.call("open", json!({ "path": repo, "target": "none" })).await.unwrap();
    let a: WorkspaceInfo = c.call("workspace.create", json!({ "project_id": r.project.id, "branch": "feat/a" })).await.unwrap();

    // 승인 전에는 setup이 돌지 않고, 서비스도 거부된다
    let ts = c.call_value("repo.trust_status", json!({ "workspace_id": a.id })).await.unwrap();
    assert_eq!(ts["trusted"], false);
    // 승인 목록: setup·teardown·서비스 명령 + 준비 확인 대상 + [env] 값 (env도 실행 환경을 바꾸므로 승인 대상)
    let cmds: Vec<String> = ts["commands"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
    assert_eq!(cmds.len(), 6, "{cmds:?}");
    assert!(cmds.iter().any(|c| c.starts_with("env COMPOSE_PROJECT_NAME")));
    assert!(cmds.iter().any(|c| c.contains("ready http")));
    assert!(!Path::new(&a.path).join(".setup-marker").exists());
    assert!(c.call_value("service.start", json!({ "workspace_id": a.id, "name": "web" })).await.is_err());

    // 승인 (프로젝트 단위) → 두 번째 worktree는 생성과 동시에 setup
    c.call_value("repo.trust", json!({ "workspace_id": a.id, "hash": ts["hash"] })).await.unwrap();
    let b: WorkspaceInfo = c.call("workspace.create", json!({ "project_id": r.project.id, "branch": "feat/b" })).await.unwrap();
    assert!(eventually(|| async { Path::new(&b.path).join(".setup-marker").exists() }).await, "setup ran for b");
    c.call_value("workspace.setup", json!({ "workspace_id": a.id })).await.unwrap();
    assert!(eventually(|| async { Path::new(&a.path).join(".setup-marker").exists() }).await, "setup ran for a");

    // 포트: 서로 다르고 이름별로 2개씩
    let pa = c.call_value("ports.list", json!({ "workspace_id": a.id })).await.unwrap();
    let pb = c.call_value("ports.list", json!({ "workspace_id": b.id })).await.unwrap();
    let ports = |v: &Value| v.as_array().unwrap().iter().map(|x| x["port"].as_u64().unwrap()).collect::<Vec<_>>();
    assert_eq!(ports(&pa).len(), 2);
    assert!(ports(&pa).iter().all(|p| !ports(&pb).contains(p)), "{pa} vs {pb}");

    // 환경변수: 워크스페이스마다 다른 이름·포트
    let s: SessionInfo = c.call("session.spawn", json!({ "workspace_id": a.id, "argv": ["/bin/sh", "-c", "env | grep -E '^(COMPOSE|DATABASE|HFC_PORT)' | sort; sleep 5"] })).await.unwrap();
    let ok = eventually(|| async {
        let t: ScreenText = c.call("session.read", json!({ "session_id": s.id })).await.unwrap();
        t.text.contains("COMPOSE_PROJECT_NAME=myapp-feat-a")
    })
    .await;
    let t: ScreenText = c.call("session.read", json!({ "session_id": s.id })).await.unwrap();
    assert!(ok, "{}", t.text);
    let api_a = pa.as_array().unwrap().iter().find(|x| x["name"] == "api").unwrap()["port"].as_u64().unwrap();
    let t: ScreenText = c.call("session.read", json!({ "session_id": s.id })).await.unwrap();
    assert!(t.text.contains(&format!("DATABASE_URL=postgres://localhost:{api_a}/app_feat-a")), "{}", t.text);

    // 서비스: 두 워크스페이스에서 동시에 같은 서비스가 각자 포트로 준비된다
    for ws in [&a, &b] {
        c.call_value("service.start", json!({ "workspace_id": ws.id, "name": "web" })).await.unwrap();
    }
    for ws in [&a, &b] {
        assert!(
            eventually(|| async {
                let l = c.call_value("service.list", json!({ "workspace_id": ws.id })).await.unwrap();
                l[0]["state"] == "ready"
            })
            .await,
            "web ready in {}",
            ws.name
        );
    }
    let la = c.call_value("service.list", json!({ "workspace_id": a.id })).await.unwrap();
    let lb = c.call_value("service.list", json!({ "workspace_id": b.id })).await.unwrap();
    assert_ne!(la[0]["url"], lb[0]["url"]);

    // 서비스를 죽이면 crashed
    let sid = lb[0]["session_id"].as_u64().unwrap();
    c.call_value("session.kill", json!({ "session_id": sid })).await.unwrap();
    assert!(
        eventually(|| async {
            let l = c.call_value("service.list", json!({ "workspace_id": b.id })).await.unwrap();
            l[0]["state"] == "crashed"
        })
        .await
    );

    // 아카이브: 서비스 정지 → teardown → 포트 반납
    c.call_value("workspace.archive", json!({ "workspace_id": a.id, "force": true })).await.unwrap();
    let td = Path::new(&a.path).parent().unwrap().join("teardown-feat-a.txt");
    assert!(td.exists(), "teardown ran");
    let pa2 = c.call_value("ports.list", json!({ "workspace_id": a.id })).await.unwrap();
    assert!(pa2.as_array().unwrap().is_empty());
    tokio::time::sleep(Duration::from_millis(300)).await;
    d.stop().await;
}
