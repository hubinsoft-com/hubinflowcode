// Windows판 검증: ConPTY 세션(PowerShell), 종료 코드, 프로세스 정리, 워크트리, 파일 경로, 에이전트 실행과 상태 판정
#![cfg(windows)]
mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{TestDaemon, eventually};
use hfc_proto::types::{AgentState, OpenResult, ScreenText, SessionInfo, WorkspaceInfo};
use serde_json::{Value, json};

const PS: &str = "powershell.exe";

/// 셸이 처음 글을 낼 때까지 기다린다 (최대 30초). PowerShell이 뜨는 시간은 PC마다 크게 다르다 (ARM64 러너에서 3초 이상).
async fn started<F, Fut>(mut f: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..6 {
        if eventually(&mut f).await {
            return true;
        }
    }
    false
}

async fn screen(c: &hfc_client::Client, id: u64) -> String {
    let s: ScreenText = c.call("session.read", json!({ "session_id": id })).await.unwrap();
    s.text
}

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git").args(args).current_dir(dir).status().unwrap().success(), "git {args:?}");
}

fn make_repo(base: &Path) -> PathBuf {
    let repo = base.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(repo.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
    std::fs::write(repo.join("hfc.toml"), "[worktree]\ninclude = [\".env\"]\nshare = [\"node_modules\"]\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
    std::fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
    hfc_daemon::platform::canonicalize(&repo).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn default_shell_echoes_korean_resizes_and_dies_with_its_children() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    // argv 없이 → 기본 셸(PowerShell)
    let s: SessionInfo = c.call("session.spawn", json!({ "cols": 100, "rows": 30 })).await.unwrap();
    assert!(s.pid.is_some());
    assert!(s.argv[0].to_lowercase().contains("pwsh") || s.argv[0].to_lowercase().contains("powershell"), "{:?}", s.argv);
    assert!(!s.cwd.contains('\\'), "경로는 /로 통일: {}", s.cwd);

    // 프롬프트가 뜬 뒤 한글이 섞인 명령을 보낸다
    assert!(started(|| async { screen(&c, s.id).await.contains("PS ") }).await, "prompt: {}", screen(&c, s.id).await);
    c.call_value("session.send_text", json!({ "session_id": s.id, "text": "echo ('hfc-' + '안녕' + (6*7))", "submit": true })).await.unwrap();
    assert!(eventually(|| async { screen(&c, s.id).await.contains("hfc-안녕42") }).await, "echo: {}", screen(&c, s.id).await);

    c.call_value("session.resize", json!({ "session_id": s.id, "cols": 120, "rows": 40 })).await.unwrap();
    let r: ScreenText = c.call("session.read", json!({ "session_id": s.id })).await.unwrap();
    assert_eq!((r.cols, r.rows), (120, 40));

    // 셸 안에서 오래 도는 자식 → busy로 보이고, 세션을 끝내면 자식도 같이 끝난다
    c.call_value("session.send_text", json!({ "session_id": s.id, "text": "ping -n 60 127.0.0.1", "submit": true })).await.unwrap();
    let busy = || async { c.call_value("session.busy", json!({ "session_id": s.id })).await.unwrap() };
    assert!(eventually(|| async { busy().await["busy"] == true }).await, "busy: {}", busy().await);
    assert!(busy().await["command"].as_str().unwrap_or("").to_lowercase().contains("ping"), "{}", busy().await);
    let ping = hfc_daemon::agent_procs::snapshot().into_iter().find(|p| p.ppid == s.pid.unwrap() as i32 && p.args.to_lowercase().contains("ping")).expect("ping under the shell");

    let mut ev = c.subscribe();
    c.call_value("session.kill", json!({ "session_id": s.id })).await.unwrap();
    let exited = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let m = ev.recv().await.unwrap();
            if m.method.as_deref() == Some("session.exited") && m.params.as_ref().unwrap()["session_id"] == s.id {
                return true;
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(exited, "session.exited after kill");
    assert!(eventually(|| async { !hfc_daemon::agent_procs::snapshot().iter().any(|p| p.pid == ping.pid) }).await, "child killed with the session");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_code_and_output_arrive_after_the_process_ends() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let s: SessionInfo = c.call("session.spawn", json!({ "argv": ["cmd.exe", "/d", "/c", "echo last-words& exit 3"] })).await.unwrap();
    let get = || async {
        let i: SessionInfo = c.call("session.get", json!({ "session_id": s.id })).await.unwrap();
        i
    };
    assert!(eventually(|| async { get().await.exit_code == Some(3) }).await, "exit code: {:?}", get().await.exit_code);
    assert!(eventually(|| async { screen(&c, s.id).await.contains("last-words") }).await, "{}", screen(&c, s.id).await);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn worktree_files_and_paths() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let repo = make_repo(d._dir.path());
    let repo_s = hfc_daemon::platform::path_str(&repo);

    // 역슬래시 경로로 열어도 /로 통일된 워크스페이스가 나온다
    let r: OpenResult = c.call("open", json!({ "path": repo.join("src") })).await.unwrap();
    assert_eq!(r.workspace.path, repo_s, "{:?}", r.workspace);
    let again: OpenResult = c.call("open", json!({ "path": repo_s })).await.unwrap();
    assert_eq!(again.workspace.id, r.workspace.id);

    // worktree: include는 복사, share는 링크(junction)
    let ws: WorkspaceInfo = c.call("workspace.create", json!({ "project_id": r.project.id, "branch": "feat/win" })).await.unwrap();
    let wt = PathBuf::from(&ws.path);
    assert!(!ws.path.contains('\\') && wt.join("src/main.rs").is_file(), "{}", ws.path);
    assert_eq!(std::fs::read_to_string(wt.join(".env")).unwrap(), "SECRET=1\n");
    assert!(wt.join("node_modules/pkg").is_dir(), "shared folder reachable through the link");
    let inside: OpenResult = c.call("open", json!({ "path": wt.join("src") })).await.unwrap();
    assert_eq!(inside.workspace.id, ws.id);

    // 세션은 그 폴더에서 시작한다
    let s: SessionInfo = c.call("session.spawn", json!({ "workspace_id": ws.id, "argv": [PS, "-NoProfile", "-Command", "\"ws=$env:HFC_WORKSPACE\"; $PWD.Path; [Threading.Thread]::Sleep(20000)"] })).await.unwrap();
    assert_eq!(s.cwd, ws.path);
    assert!(started(|| async { screen(&c, s.id).await.contains("ws=") && screen(&c, s.id).await.to_lowercase().contains("feat") }).await, "{}", screen(&c, s.id).await);

    // 파일: 목록·쓰기·읽기·대소문자만 바꾸는 이름 변경·복사
    let list: Value = c.call_value("fs.list", json!({ "path": ws.path })).await.unwrap();
    let names: Vec<&str> = list.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"src") && names.contains(&"hfc.toml"), "{names:?}");
    assert!(list.as_array().unwrap().iter().all(|e| !e["path"].as_str().unwrap().contains('\\')), "{list}");
    let file = format!("{}/src/note.txt", ws.path);
    c.call_value("fs.write", json!({ "path": file, "content": "한글 메모\n" })).await.unwrap();
    assert_eq!(c.call_value("fs.read", json!({ "path": file })).await.unwrap()["content"], "한글 메모\n");
    c.call_value("fs.rename", json!({ "from": file, "to": format!("{}/src/Note.txt", ws.path) })).await.unwrap();
    let cased: Vec<String> = std::fs::read_dir(wt.join("src")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(cased.contains(&"Note.txt".to_string()), "{cased:?}");
    let found = c.call_value("files.find", json!({ "root": ws.path, "query": "main" })).await.unwrap();
    assert!(found.as_array().unwrap().iter().any(|x| x == "src/main.rs"), "{found}");
    let status = c.call_value("git.status", json!({ "root": ws.path })).await.unwrap();
    assert!(status.to_string().contains("src/Note.txt"), "{status}");

    // 변경이 있으면 아카이브를 거부하고, force면 세션까지 정리하고 지운다 (공유 폴더 원본은 남는다)
    assert!(c.call_value("workspace.archive", json!({ "workspace_id": ws.id })).await.is_err());
    let archived: WorkspaceInfo = c.call("workspace.archive", json!({ "workspace_id": ws.id, "force": true })).await.unwrap();
    assert!(archived.archived && !wt.exists());
    assert!(repo.join("node_modules/pkg").is_dir(), "link removal must not delete the shared folder");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_profiles_start_directly_or_through_powershell_and_rules_see_the_prompt() {
    let d = TestDaemon::start().await;
    let dir = hfc_daemon::platform::canonicalize(d._dir.path()).unwrap();
    // 가짜 에이전트: 일하는 척 출력하다가 (y/n)에서 멈춘다
    // Start-Sleep·Read-Host 같은 모듈 명령은 쓰지 않는다: Windows PowerShell이 그 모듈을 읽는 데 20초 넘게 걸리는 PC가 있다 (ARM64 러너에서 확인)
    let script = dir.join("fake agent.ps1");
    std::fs::write(&script, "param($who)\n1..6 | ForEach-Object { \"working $_ for $who\"; [Threading.Thread]::Sleep(200) }\n[Console]::Write('Apply changes? (y/n): ')\n$a = [Console]::ReadLine()\n\"got $a\"\n[Threading.Thread]::Sleep(30000)\n").unwrap();
    // npm이 까는 것 같은 .cmd 껍데기 (PATH에 없으므로 전체 경로로 부른다)
    let shim = dir.join("fake-agent.cmd");
    std::fs::write(&shim, format!("@echo off\r\n{PS} -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n", script.display())).unwrap();
    std::fs::create_dir_all(d.paths.home()).unwrap();
    let toml_str = |p: &Path| p.display().to_string().replace('\\', "\\\\");
    std::fs::write(
        d.paths.config(),
        format!(
            "[agent.direct]\ncommand = [\"{PS}\", \"-NoProfile\", \"-ExecutionPolicy\", \"Bypass\", \"-File\", \"{}\", \"it's me\"]\nrules = \"generic\"\n\n[agent.shim]\ncommand = [\"{}\", \"it's me\"]\nrules = \"generic\"\n",
            toml_str(&script),
            toml_str(&shim.with_extension(""))
        ),
    )
    .unwrap();
    let c = d.client().await;
    let state = |id: u64| {
        let c = &c;
        async move {
            let i: SessionInfo = c.call("session.get", json!({ "session_id": id })).await.unwrap();
            i.status.map(|s| s.state)
        }
    };
    for profile in ["direct", "shim"] {
        let s: SessionInfo = c.call("session.spawn", json!({ "profile": profile })).await.unwrap();
        assert_eq!(s.kind, hfc_proto::types::SessionKind::Agent);
        // 인자의 공백과 작은따옴표가 그대로 전달된다
        assert!(started(|| async { screen(&c, s.id).await.contains("for it's me") }).await, "{profile}: {:?} → {}", s.argv, screen(&c, s.id).await);
        assert!(eventually(|| async { state(s.id).await == Some(AgentState::Blocked) }).await, "{profile}: {:?} {}", state(s.id).await, screen(&c, s.id).await);
        c.call_value("session.send_text", json!({ "session_id": s.id, "text": "y", "submit": true })).await.unwrap();
        assert!(eventually(|| async { screen(&c, s.id).await.contains("got y") }).await, "{profile}: {}", screen(&c, s.id).await);
        c.call_value("session.kill", json!({ "session_id": s.id })).await.unwrap();
    }
    d.stop().await;
}
