// hfc hook 실행 파일 검증: stdin JSON → 데몬 상태 반영, 출력 없음, 데몬이 없어도 0으로 종료
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use hfc_daemon::HfcPaths;
use hfc_proto::types::{AgentState, SessionInfo};
use serde_json::json;

fn tmp() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("hfc").tempdir_in(if cfg!(unix) { "/tmp".into() } else { std::env::temp_dir() }).unwrap()
}

/// 30초 동안 가만히 있는 명령
fn sleeper() -> Vec<String> {
    greeter("")
}

/// 한마디 찍고 30초 동안 가만히 있는 명령
fn greeter(word: &str) -> Vec<String> {
    // Windows: 새로 켠 PC에서 PowerShell은 첫 명령까지 10초 넘게 걸릴 때가 있어(러너에서 확인) 바로 뜨는 cmd를 쓴다
    let (argv, wait): (&[&str], &str) = if cfg!(unix) { (&["/bin/sh", "-c"], "sleep 30") } else { (&["cmd.exe", "/d", "/c"], "ping -n 30 127.0.0.1 >nul") };
    let line = if word.is_empty() { wait.to_string() } else if cfg!(unix) { format!("echo {word}; {wait}") } else { format!("echo {word}& {wait}") };
    argv.iter().map(|s| s.to_string()).chain([line]).collect()
}

fn run_hook(sock: &str, sid: u64, payload: &str) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hfc"))
        .args(["hook", "claude"])
        .env("HFC_SOCKET", sock)
        .env("HFC_SESSION_ID", sid.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn hook_binary_reports_state() {
    let dir = tmp();
    let paths = HfcPaths::new(dir.path().join("home"));
    let p = paths.clone();
    let h = tokio::spawn(async move { hfc_daemon::run(p).await });
    for _ in 0..200 {
        if hfc_proto::ipc::exists(&paths.socket()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let c = hfc_client::Client::connect(&paths.socket(), "test").await.unwrap();
    let s: SessionInfo = c.call("session.spawn", json!({ "argv": sleeper() })).await.unwrap();
    let sock = paths.socket().to_string_lossy().into_owned();

    let out = tokio::task::spawn_blocking({
        let sock = sock.clone();
        move || run_hook(&sock, s.id, r#"{"session_id":"x1","hook_event_name":"PermissionRequest","tool_name":"Bash"}"#)
    })
    .await
    .unwrap();
    assert!(out.status.success());
    assert!(out.stdout.is_empty(), "hook must not print (stdout feeds the agent)");
    let info: SessionInfo = c.call("session.get", json!({ "session_id": s.id })).await.unwrap();
    assert_eq!(info.status.unwrap().state, AgentState::Blocked);

    // 데몬이 없는 소켓이어도 조용히 성공
    let out = tokio::task::spawn_blocking(move || run_hook("/tmp/does-not-exist.sock", 1, "{}")).await.unwrap();
    assert!(out.status.success());
    assert!(out.stdout.is_empty());

    let _ = c.call_value("daemon.shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_wait_returns_on_state() {
    let dir = tmp();
    let paths = HfcPaths::new(dir.path().join("home"));
    let p = paths.clone();
    let h = tokio::spawn(async move { hfc_daemon::run(p).await });
    for _ in 0..200 {
        if hfc_proto::ipc::exists(&paths.socket()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let c = hfc_client::Client::connect(&paths.socket(), "test").await.unwrap();
    let s: SessionInfo = c.call("session.spawn", json!({ "argv": sleeper() })).await.unwrap();
    c.call_value("hook.report", json!({ "session_id": s.id, "agent": "claude", "event": "UserPromptSubmit", "payload": {} })).await.unwrap();
    let home = paths.home().to_path_buf();
    let sid = s.id;
    let waiter = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_hfc"))
            .args(["agent", "wait", &sid.to_string(), "--until", "done", "--timeout", "10s"])
            .env("HFC_HOME", &home)
            .output()
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    c.call_value("hook.report", json!({ "session_id": s.id, "agent": "claude", "event": "Stop", "payload": {} })).await.unwrap();
    let out = waiter.await.unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "done");
    // 시간 초과는 종료 코드 2
    let home = paths.home().to_path_buf();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_hfc")).args(["agent", "wait", &sid.to_string(), "--until", "blocked", "--timeout", "1s"]).env("HFC_HOME", &home).output().unwrap()
    })
    .await
    .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let _ = c.call_value("daemon.shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_server_tools() {
    use std::io::{BufRead, BufReader, Write as _};
    let dir = tmp();
    let paths = HfcPaths::new(dir.path().join("home"));
    let p = paths.clone();
    let h = tokio::spawn(async move { hfc_daemon::run(p).await });
    for _ in 0..200 {
        if hfc_proto::ipc::exists(&paths.socket()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let home = paths.home().to_path_buf();
    let out = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hfc")).arg("mcp").env("HFC_HOME", &home).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut rd = BufReader::new(child.stdout.take().unwrap());
        let mut ask = |stdin: &mut std::process::ChildStdin, v: serde_json::Value| -> serde_json::Value {
            writeln!(stdin, "{v}").unwrap();
            let mut line = String::new();
            rd.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        };
        let init = ask(&mut stdin, json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } } }));
        writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).unwrap();
        let list = ask(&mut stdin, json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
        let spawn = ask(&mut stdin, json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "hfc_spawn", "arguments": { "argv": greeter("worker-ready") } } }));
        let sid: u64 = spawn["result"]["content"][0]["text"].as_str().unwrap().split_whitespace().nth(2).unwrap().parse().unwrap();
        // 셸이 뜨는 데 걸리는 시간은 OS마다 다르다 (PowerShell은 1초 안팎) → 글이 보일 때까지 다시 읽는다
        let mut read = serde_json::Value::Null;
        for i in 0..40 {
            std::thread::sleep(Duration::from_millis(300));
            read = ask(&mut stdin, json!({ "jsonrpc": "2.0", "id": 4 + i, "method": "tools/call", "params": { "name": "hfc_read", "arguments": { "session_id": sid } } }));
            if read["result"]["content"][0]["text"].as_str().is_some_and(|t| t.contains("worker-ready")) {
                break;
            }
        }
        drop(stdin);
        let _ = child.wait();
        (init, list, read)
    })
    .await
    .unwrap();
    assert_eq!(out.0["result"]["serverInfo"]["name"], "hfc");
    let names: Vec<&str> = out.1["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"hfc_spawn") && names.contains(&"hfc_wait"));
    assert!(out.2["result"]["content"][0]["text"].as_str().unwrap().contains("worker-ready"), "{}", out.2);
    let c = hfc_client::Client::connect(&paths.socket(), "test").await.unwrap();
    let _ = c.call_value("daemon.shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_command_relays_through_proxy() {
    // ssh 대신 같은 머신의 `hfc proxy`로 원격 경로를 검증한다
    let dir = tmp();
    let home = dir.path().join("home");
    let exe = env!("CARGO_BIN_EXE_hfc");
    let relay = format!("{exe} proxy");
    let run = move |args: &[&str]| {
        let out = Command::new(exe).args(["--remote-command", &relay]).args(args).env("HFC_HOME", &home).output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let (ok, sid) = tokio::task::spawn_blocking({
        let run = run.clone();
        move || {
            let argv = greeter("via-relay");
            let mut args = vec!["agent", "spawn", "--"];
            args.extend(argv.iter().map(String::as_str));
            run(&args)
        }
    })
    .await
    .unwrap();
    assert!(ok);
    let sid = sid.trim().to_string();
    // 셸이 뜨는 데 걸리는 시간은 OS마다 다르다 → 글이 보일 때까지 다시 읽는다
    let (mut ok, mut text) = (false, String::new());
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        (ok, text) = tokio::task::spawn_blocking({
            let (run, sid) = (run.clone(), sid.clone());
            move || run(&["agent", "read", &sid])
        })
        .await
        .unwrap();
        if ok && text.contains("via-relay") {
            break;
        }
    }
    assert!(ok && text.contains("via-relay"), "{text}");
    let (_, st) = tokio::task::spawn_blocking(move || run(&["daemon", "stop"])).await.unwrap();
    assert!(st.contains("stop requested"), "{st}");
}

#[cfg(unix)] // 가짜 작업 에이전트가 sh 스크립트다
#[tokio::test(flavor = "multi_thread")]
async fn loop_retries_until_verified() {
    let dir = tmp();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    // 두 번째 지시에서야 고치는 가짜 작업 에이전트
    std::fs::write(
        home.join("config.toml"),
        "[agent.fixer]\ncommand = [\"/bin/sh\", \"-c\", \"n=0; while read l; do n=$((n+1)); echo attempt $n; if [ $n -ge 2 ]; then touch fixed; fi; done\"]\nrules = \"generic\"\n",
    )
    .unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap().success());
    let exe = env!("CARGO_BIN_EXE_hfc");
    let ws = Command::new(exe).args(["open", repo.to_str().unwrap(), "--no-ui"]).env("HFC_HOME", &home).output().unwrap();
    let ws = String::from_utf8_lossy(&ws.stdout).trim().to_string();
    let home2 = home.clone();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(exe)
            .args(["loop", "--profile", "fixer", "--prompt", "fix it", "--workspace", &ws, "--verify-check", "test -f fixed", "--max-iterations", "3", "--max-time", "120s"])
            .env("HFC_HOME", &home2)
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("iteration 1: verification failed"), "{stdout}");
    assert!(stdout.contains("iteration 2: verified"), "{stdout}");
    let _ = Command::new(exe).args(["daemon", "stop"]).env("HFC_HOME", &home).output();
}
