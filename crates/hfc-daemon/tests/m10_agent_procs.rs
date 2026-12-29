// 활성 프로세스: 에이전트가 실행한 명령과 그 명령이 연 포트를 agent.tasks로 보여 주고, agent.task_kill로 끝낸다
#![cfg(unix)] // sh·zsh로 만든 가짜 에이전트를 쓴다. Windows는 win_port.rs
mod common;

use std::time::Duration;

use common::{TestDaemon, eventually};
use hfc_proto::types::SessionInfo;
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn agent_tasks_list_commands_and_ports() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    // 비어 있는 포트를 하나 골라 둔다
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    // 가짜 에이전트 'claude': 셸 -c로 서버를 띄우고(에이전트가 실행한 명령), 셸이 아닌 자식(MCP 서버 같은 것)도 하나 둔다
    let bin = d._dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let agent = bin.join("claude");
    std::fs::write(&agent, format!("#!/bin/sh\n/bin/sh -c 'python3 -m http.server {port} --bind 127.0.0.1; true' &\nsleep 60 &\nwait\n")).unwrap();
    std::fs::set_permissions(&agent, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let s: SessionInfo = c.call("session.spawn", json!({ "argv": ["/bin/sh", agent], "cwd": "/tmp" })).await.unwrap();

    let found = eventually(|| async {
        let t = c.call_value("agent.tasks", json!({})).await.unwrap();
        t.as_array().unwrap().iter().any(|x| x["session_id"] == s.id && x["ports"].as_array().unwrap().contains(&Value::from(port)))
    })
    .await;
    let tasks = c.call_value("agent.tasks", json!({})).await.unwrap();
    assert!(found, "server task with port {port}: {tasks}");
    let mine: Vec<&Value> = tasks.as_array().unwrap().iter().filter(|x| x["session_id"] == s.id).collect();
    assert_eq!(mine.len(), 1, "only the shell -c command, not `sleep` (not a shell): {tasks}");
    assert_eq!(mine[0]["command"], format!("python3 -m http.server {port} --bind 127.0.0.1; true"));

    // 목록에 없는 pid(세션의 셸)는 끝내 주지 않는다
    let err = c.call_value("agent.task_kill", json!({ "pid": s.pid })).await.unwrap_err();
    assert!(err.to_string().contains("no such agent task"), "{err}");
    // 명령을 끝내면 하위 프로세스(서버)까지 사라져 포트가 닫히고, 에이전트 세션은 남는다
    c.call_value("agent.task_kill", json!({ "pid": mine[0]["pid"] })).await.unwrap();
    assert!(
        eventually(|| async { !c.call_value("agent.tasks", json!({})).await.unwrap().as_array().unwrap().iter().any(|x| x["session_id"] == s.id) }).await,
        "task gone after kill"
    );
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "server still listening on {port}");
    let live: Vec<SessionInfo> = c.call("session.list", json!({})).await.unwrap();
    assert!(live.iter().any(|x| x.id == s.id && x.exit_code.is_none()), "agent session should survive");

    // 세션을 끝내면 목록에서 사라진다
    c.call_value("session.close", json!({ "session_id": s.id })).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        eventually(|| async { !c.call_value("agent.tasks", json!({})).await.unwrap().as_array().unwrap().iter().any(|x| x["session_id"] == s.id) }).await,
        "gone after close"
    );
}
