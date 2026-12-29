// clap 서브커맨드 정의와 실행
use std::path::Path;
#[cfg(unix)]
use std::process::{Command, Stdio};

use anyhow::Context;
use clap::{Parser, Subcommand};
use hfc_client::{Client, ClientError};
use hfc_daemon::HfcPaths;
use hfc_proto::types::{DaemonStatus, ProjectInfo, SessionInfo, SpawnParams, WorkspaceInfo, WorkspaceKind};
use hfc_tui::TuiOptions;
use serde_json::json;

#[derive(Parser)]
#[command(name = "hfc", version, about = "HubInFlowCode — agentic development environment")]
pub struct Cli {
    /// 원격 호스트의 hfcd에 SSH로 붙는다 (`ssh -T <host> hfc proxy`). 환경변수 HFC_REMOTE와 같다
    #[arg(long, global = true)]
    pub remote: Option<String>,
    /// 원격 연결 명령을 직접 지정 (공백 구분, 예: "ssh -p 2222 dev hfc proxy"). 환경변수 HFC_REMOTE_COMMAND
    #[arg(long, global = true)]
    pub remote_command: Option<String>,
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
}

/// 원격 연결 명령 (설정되면 모든 데몬 연결이 이것을 쓴다)
static REMOTE: std::sync::OnceLock<Option<Vec<String>>> = std::sync::OnceLock::new();

pub fn remote_argv(remote: Option<&str>, command: Option<&str>) -> Option<Vec<String>> {
    if let Some(c) = command.map(str::to_string).or_else(|| std::env::var("HFC_REMOTE_COMMAND").ok()).filter(|c| !c.trim().is_empty()) {
        return Some(c.split_whitespace().map(str::to_string).collect());
    }
    let host = remote.map(str::to_string).or_else(|| std::env::var("HFC_REMOTE").ok()).filter(|h| !h.trim().is_empty())?;
    Some(vec!["ssh".into(), "-T".into(), host, "hfc".into(), "proxy".into()])
}

fn is_remote() -> bool {
    REMOTE.get().map(|r| r.is_some()).unwrap_or(false)
}

#[derive(Subcommand)]
pub enum Cmd {
    /// 데몬 관리
    Daemon {
        #[command(subcommand)]
        cmd: DaemonCmd,
    },
    /// Herdr식 TUI 실행 (새 셸 세션)
    Tui {
        /// 워크스페이스에서 시작
        #[arg(long)]
        workspace: Option<u64>,
        /// 실행할 명령 (기본: 로그인 셸)
        #[arg(trailing_var_arg = true)]
        argv: Vec<String>,
    },
    /// 폴더·파일을 hfc 워크스페이스로 열기 (`code .`에 대응)
    Open {
        /// 경로 (파일이면 path:line 가능). 기본 현재 디렉터리
        path: Option<String>,
        /// 새 worktree 브랜치로 열기
        #[arg(long = "new")]
        new_branch: Option<String>,
        /// 함께 띄울 에이전트 프로필
        #[arg(long)]
        agent: Option<String>,
        /// TUI로 열기
        #[arg(long)]
        tui: bool,
        /// GUI 앱으로 열기
        #[arg(long, conflicts_with = "tui")]
        gui: bool,
        #[arg(long)]
        new_window: bool,
        /// 창을 열지 않고 등록만 하고 워크스페이스 ID를 출력 (스크립트용)
        #[arg(long, conflicts_with_all = ["tui", "gui"])]
        no_ui: bool,
    },
    /// 워크스페이스 관리
    Ws {
        #[command(subcommand)]
        cmd: WsCmd,
    },
    /// OS 통합 설치
    Integrate {
        #[command(subcommand)]
        cmd: IntegrateCmd,
    },
    /// 에이전트·세션 제어 (에이전트가 다른 에이전트를 부릴 때도 쓴다)
    Agent {
        #[command(subcommand)]
        cmd: AgentCmd,
    },
    /// 에이전트 훅 진입점 (에이전트가 호출한다). 아무것도 출력하지 않고 항상 0으로 끝난다.
    #[command(hide = true)]
    Hook { agent: String, event: Option<String> },
    /// 에이전트 상태
    Status {
        #[command(subcommand)]
        cmd: StatusCmd,
    },
    /// 원격 연결용 중계: 표준 입출력 ↔ 이 머신의 hfcd 소켓 (ssh가 실행한다)
    #[command(hide = true)]
    Proxy,
    /// 작업 → 검증 → 실패 시 결과를 돌려보내 반복 (종료 코드: 0 성공, 3 포기, 4 사람 필요)
    Loop {
        #[arg(long)]
        profile: String,
        #[arg(long)]
        prompt: String,
        #[arg(long)]
        workspace: Option<u64>,
        /// 검증 셸 명령 (종료 코드 0이면 통과)
        #[arg(long)]
        verify_check: Option<String>,
        /// 검증 에이전트에게 줄 기준 (VERDICT: PASS/FAIL)
        #[arg(long)]
        verify: Option<String>,
        /// 검증 에이전트 프로필 (기본: 작업 프로필)
        #[arg(long)]
        verifier: Option<String>,
        #[arg(long, default_value_t = 5)]
        max_iterations: u32,
        #[arg(long, default_value = "1h")]
        max_time: String,
    },
    /// cron마다 새 에이전트를 띄워 프롬프트 실행
    Schedule {
        #[command(subcommand)]
        cmd: ScheduleCmd,
    },
    /// cron마다 기존 에이전트에 프롬프트를 다시 보냄 (일하는 중이면 건너뜀)
    Heartbeat {
        /// 대상 세션
        session_id: u64,
        #[arg(long)]
        cron: String,
        #[arg(long)]
        prompt: String,
    },
    /// MCP 서버(stdio) — 에이전트에게 hfc 도구(spawn/send/read/wait)를 제공
    Mcp,
    /// 다른 컴퓨터의 hfc 앱이 이 컴퓨터에 접속하도록 허용 (Tailscale, 또는 --lan이면 같은 LAN도. 기본 꺼짐)
    Serve {
        #[command(subcommand)]
        cmd: ServeCmd,
    },
    /// 기존 세션에 TUI로 붙기
    Attach { session_id: u64 },
    /// 세션 목록
    Ls,
}

#[derive(Subcommand)]
pub enum WsCmd {
    /// 워크스페이스 목록
    Ls {
        #[arg(long)]
        all: bool,
    },
    /// 현재 레포에 새 worktree 워크스페이스
    New {
        branch: String,
        #[arg(long)]
        base: Option<String>,
        /// 레포 경로 (기본 현재 디렉터리)
        #[arg(long)]
        path: Option<String>,
    },
    /// hfc.toml이 실행·주입할 것([env]·setup·teardown·services)을 보고 승인
    Trust {
        workspace_id: u64,
        /// 묻지 않고 승인
        #[arg(long)]
        yes: bool,
    },
    /// 워크스페이스 이름 바꾸기 (표시 이름만, 경로·브랜치는 그대로)
    Rename {
        workspace_id: u64,
        name: String,
    },
    /// 프로젝트 이름 바꾸기 (사이드바 맨 위 줄, 표시 이름만 — 폴더·worktree 경로는 그대로). id는 `hfc ws ls`의 [n]
    RenameProject {
        project_id: u64,
        name: String,
    },
    /// 워크스페이스 아카이브 (worktree 제거)
    Archive {
        workspace_id: u64,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        delete_branch: bool,
    },
}

#[derive(Subcommand)]
pub enum AgentCmd {
    /// 세션 목록 (JSON)
    List,
    /// 워크스페이스에 에이전트 세션 시작 → session id 출력
    Spawn {
        #[arg(long)]
        workspace: Option<u64>,
        /// 작업 디렉터리 (워크스페이스가 없을 때)
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        profile: Option<String>,
        /// 시작 후 보낼 프롬프트
        #[arg(long)]
        prompt: Option<String>,
        /// 직접 실행할 명령
        #[arg(trailing_var_arg = true)]
        argv: Vec<String>,
    },
    /// 세션에 텍스트 보내기
    Send {
        session_id: u64,
        text: String,
        /// Enter까지 보내기
        #[arg(long)]
        submit: bool,
        /// 붙여넣기로 감싸지 않고 키 바이트 그대로 보내기 (\e \r \n \t \xNN 해석)
        #[arg(long)]
        raw: bool,
    },
    /// 세션 화면 텍스트 읽기
    Read {
        session_id: u64,
        /// 마지막 N줄만
        #[arg(long)]
        lines: Option<usize>,
    },
    /// 세션 종료
    Kill { session_id: u64 },
    /// 상태가 될 때까지 기다리기 (폴링 없이 이벤트 구독). 성공 0, 시간 초과 2
    Wait {
        session_id: u64,
        /// 쉼표 구분: working,blocked,done,idle,exited
        #[arg(long, default_value = "done,blocked,idle,exited")]
        until: String,
        /// 예: 30s, 10m, 1h
        #[arg(long, default_value = "30m")]
        timeout: String,
    },
}

#[derive(Subcommand)]
pub enum StatusCmd {
    /// 세션 상태를 직접 보고 (스크립트·도구의 자가 보고). 세션 안이면 HFC_SESSION_ID를 쓴다
    Set {
        /// working | blocked | done | idle
        state: String,
        #[arg(long)]
        session: Option<u64>,
        #[arg(long)]
        detail: Option<String>,
    },
    /// 판정 근거 설명
    Explain { session_id: u64 },
    /// 주의가 필요한 세션 (blocked → done 순)
    Attention,
    /// 화면 규칙 다시 읽기 (~/.hfc/rules)
    ReloadRules,
}

#[derive(Subcommand)]
pub enum ScheduleCmd {
    /// 스케줄 추가
    Add {
        /// cron 식 (예: "0 9 * * 1-5", "*/30 * * * *")
        #[arg(long)]
        cron: String,
        #[arg(long)]
        profile: String,
        #[arg(long)]
        prompt: String,
        #[arg(long)]
        workspace: Option<u64>,
        /// 실행마다 새 worktree에서
        #[arg(long)]
        worktree: bool,
        #[arg(long)]
        max_runs: Option<u64>,
    },
    /// 스케줄·하트비트 목록
    Ls,
    /// 삭제
    Rm { id: u64 },
    /// 일시정지
    Pause { id: u64 },
    /// 재개
    Resume { id: u64 },
    /// 지금 한 번 실행
    Run { id: u64 },
}

#[derive(Subcommand)]
pub enum IntegrateCmd {
    /// Finder 빠른 동작 "hfc에서 열기"
    Finder {
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Subcommand)]
pub enum ServeCmd {
    /// 원격 접속 켜기 (네트워크를 지정하지 않으면 지난번 설정 그대로)
    On {
        /// 같은 LAN(사설망 주소)의 컴퓨터도 받는다
        #[arg(long)]
        lan: bool,
        /// Tailscale 주소에서만 받는다
        #[arg(long, conflicts_with = "lan")]
        tailscale_only: bool,
    },
    /// 원격 접속 끄기 (열린 연결도 끊는다)
    Off,
    /// 켜짐 여부·주소·등록된 기기
    Status,
    /// 다른 컴퓨터에서 입력할 일회용 연결 코드 만들기 (5분 유효)
    Pair,
    /// 등록된 기기 해제 (이름 또는 지문 앞 8자 이상)
    Revoke { device: String },
}

#[derive(Subcommand)]
pub enum DaemonCmd {
    /// 포그라운드로 데몬 실행
    Run,
    /// 백그라운드로 데몬 시작 (이미 있으면 아무것도 안 함)
    Start,
    /// 데몬 종료
    Stop,
    /// 데몬 재시작 (실행 중인 세션은 종료됨)
    Restart,
    /// 데몬 상태
    Status,
}

pub async fn run(cli: Cli) -> anyhow::Result<()> {
    let paths = HfcPaths::from_env();
    let _ = REMOTE.set(if matches!(cli.cmd, Some(Cmd::Proxy) | Some(Cmd::Hook { .. })) { None } else { remote_argv(cli.remote.as_deref(), cli.remote_command.as_deref()) });
    match cli.cmd.unwrap_or(Cmd::Tui { workspace: None, argv: vec![] }) {
        Cmd::Daemon { cmd } => daemon_cmd(cmd, &paths).await,
        Cmd::Proxy => proxy(&paths).await,
        Cmd::Loop { profile, prompt, workspace, verify_check, verify, verifier, max_iterations, max_time } => {
            let c = connect(&paths, "cli").await?;
            let args = crate::loop_cmd::LoopArgs { profile, prompt, workspace, verify_check, verify, verifier, max_iterations, max_time: parse_duration(&max_time)? };
            let code = crate::loop_cmd::run(&c, args).await?;
            std::process::exit(code);
        }
        Cmd::Schedule { cmd } => {
            let c = connect(&paths, "cli").await?;
            match cmd {
                ScheduleCmd::Add { cron, profile, prompt, workspace, worktree, max_runs } => {
                    let workspace = workspace.or_else(|| std::env::var("HFC_WORKSPACE_ID").ok().and_then(|s| s.parse().ok()));
                    let r = c
                        .call_value("schedule.add", json!({ "kind": "schedule", "cron": cron, "profile": profile, "prompt": prompt, "workspace_id": workspace, "new_worktree": worktree, "max_runs": max_runs }))
                        .await?;
                    println!("schedule {} — next {}", r["id"], r["next_run_text"].as_str().unwrap_or(""));
                }
                ScheduleCmd::Ls => {
                    let v = c.call_value("schedule.list", json!({})).await?;
                    for s in v.as_array().cloned().unwrap_or_default() {
                        let target = if s["kind"] == "heartbeat" { format!("session {}", s["session_id"]) } else { format!("{} ws={}", s["profile"].as_str().unwrap_or(""), s["workspace_id"]) };
                        println!(
                            "{:<4} {:<9} {:<16} {:<5} runs={:<3} next={} {}  last={}",
                            s["id"], s["kind"].as_str().unwrap_or(""), s["cron"].as_str().unwrap_or(""), if s["enabled"] == true { "on" } else { "off" },
                            s["runs"], fmt_ts(s["next_run"].as_i64().unwrap_or(0)), target, s["last_result"].as_str().unwrap_or("-")
                        );
                    }
                }
                ScheduleCmd::Rm { id } => { c.call_value("schedule.remove", json!({ "id": id })).await?; }
                ScheduleCmd::Pause { id } => { c.call_value("schedule.enable", json!({ "id": id, "enabled": false })).await?; }
                ScheduleCmd::Resume { id } => { c.call_value("schedule.enable", json!({ "id": id, "enabled": true })).await?; }
                ScheduleCmd::Run { id } => {
                    let r = c.call_value("schedule.run", json!({ "id": id })).await?;
                    println!("{r}");
                }
            }
            Ok(())
        }
        Cmd::Heartbeat { session_id, cron, prompt } => {
            let c = connect(&paths, "cli").await?;
            let r = c.call_value("schedule.add", json!({ "kind": "heartbeat", "cron": cron, "prompt": prompt, "session_id": session_id })).await?;
            println!("heartbeat {} — next {}", r["id"], r["next_run_text"].as_str().unwrap_or(""));
            Ok(())
        }
        Cmd::Tui { workspace, argv } => {
            let client = connect(&paths, "tui").await?;
            let cwd = if workspace.is_some() || is_remote() { None } else { std::env::current_dir().ok().map(|p| p.to_string_lossy().into_owned()) };
            let spawn = SpawnParams { argv, cwd, workspace_id: workspace, ..Default::default() };
            hfc_tui::run(client, TuiOptions { session: None, spawn }).await
        }
        Cmd::Open { path, new_branch, agent, tui, gui, new_window, no_ui } => {
            let client = connect(&paths, "cli").await?;
            if no_ui {
                let (p, line) = crate::open::split_line(path.as_deref().unwrap_or("."));
                let abs = hfc_daemon::platform::canonicalize(Path::new(&p))?;
                let r: hfc_proto::types::OpenResult =
                    client.call("open", json!({ "path": abs, "line": line, "new_branch": new_branch, "target": "none" })).await?;
                println!("{}", r.workspace.id);
                return Ok(());
            }
            let args = crate::open::OpenArgs { path, new_branch, agent, tui, gui, new_window };
            if let Some(ws) = crate::open::run(&paths, &client, args).await? {
                let client = connect(&paths, "tui").await?;
                let spawn = SpawnParams { workspace_id: Some(ws), ..Default::default() };
                hfc_tui::run(client, TuiOptions { session: None, spawn }).await?;
            }
            Ok(())
        }
        Cmd::Ws { cmd } => ws_cmd(cmd, &paths).await,
        Cmd::Serve { cmd } => serve_cmd(cmd, &paths).await,
        Cmd::Agent { cmd } => agent_cmd(cmd, &paths).await,
        Cmd::Hook { agent, event } => {
            crate::hook::run(&agent, event.as_deref()).await;
            Ok(())
        }
        Cmd::Status { cmd } => status_cmd(cmd, &paths).await,
        Cmd::Mcp => {
            let client = connect(&paths, "mcp").await?;
            crate::mcp::run(client).await
        }
        Cmd::Integrate { cmd: IntegrateCmd::Finder { remove } } => integrate_finder(remove),
        Cmd::Attach { session_id } => {
            let client = connect(&paths, "tui").await?;
            hfc_tui::run(client, TuiOptions { session: Some(session_id), ..Default::default() }).await
        }
        Cmd::Ls => {
            let client = connect(&paths, "cli").await?;
            let list: Vec<SessionInfo> = client.call("session.list", json!({})).await?;
            println!("{:<5} {:<10} {:<8} {:<8} {}", "ID", "NAME", "PID", "STATE", "CWD");
            for s in list {
                let state = match s.exit_code { Some(c) => format!("exit {c}"), None => "running".into() };
                println!("{:<5} {:<10} {:<8} {:<8} {}", s.id, s.name, s.pid.map(|p| p.to_string()).unwrap_or_default(), state, s.cwd);
            }
            Ok(())
        }
    }
}

async fn daemon_cmd(cmd: DaemonCmd, paths: &HfcPaths) -> anyhow::Result<()> {
    match cmd {
        DaemonCmd::Run => {
            init_daemon_logging(paths)?;
            hfc_daemon::run(paths.clone()).await
        }
        DaemonCmd::Start => {
            let c = connect(paths, "cli").await?;
            println!("hfcd running (pid {})", c.hello.pid);
            Ok(())
        }
        DaemonCmd::Stop => stop(paths).await,
        DaemonCmd::Restart => {
            stop(paths).await?;
            let c = connect(paths, "cli").await?;
            println!("hfcd restarted (pid {})", c.hello.pid);
            Ok(())
        }
        DaemonCmd::Status => match try_connect(paths).await {
            Ok(c) => {
                let s: DaemonStatus = c.call("daemon.status", json!({})).await?;
                println!(
                    "hfcd running\n  pid      {}\n  build    {}\n  proto    {}\n  uptime   {}s\n  clients  {}\n  sessions {}",
                    s.pid, s.build, s.proto, s.uptime_secs, s.clients, s.sessions
                );
                Ok(())
            }
            Err(ClientError::Connect(..)) => {
                println!("hfcd not running");
                Ok(())
            }
            Err(e) => Err(e.into()),
        },
    }
}

async fn status_cmd(cmd: StatusCmd, paths: &HfcPaths) -> anyhow::Result<()> {
    let c = connect(paths, "cli").await?;
    match cmd {
        StatusCmd::Set { state, session, detail } => {
            let sid = session
                .or_else(|| std::env::var("HFC_SESSION_ID").ok().and_then(|s| s.parse().ok()))
                .ok_or_else(|| anyhow::anyhow!("--session required outside an hfc session"))?;
            c.call_value("status.set", json!({ "session_id": sid, "state": state, "detail": detail })).await?;
        }
        StatusCmd::Explain { session_id } => {
            let v = c.call_value("status.explain", json!({ "session_id": session_id })).await?;
            print!("{}", v["text"].as_str().unwrap_or(""));
        }
        StatusCmd::Attention => {
            let v = c.call_value("attention.list", json!({})).await?;
            for a in v.as_array().cloned().unwrap_or_default() {
                println!("{:<5} {:<8} ws={:<4} {}", a["session_id"], a["state"].as_str().unwrap_or(""), a["workspace_id"], a["name"].as_str().unwrap_or(""));
            }
        }
        StatusCmd::ReloadRules => {
            let v = c.call_value("rules.reload", json!({})).await?;
            println!("rule sets: {}", v["sets"]);
        }
    }
    Ok(())
}

async fn agent_cmd(cmd: AgentCmd, paths: &HfcPaths) -> anyhow::Result<()> {
    let c = connect(paths, "cli").await?;
    match cmd {
        AgentCmd::List => {
            let v = c.call_value("session.list", json!({})).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        AgentCmd::Spawn { workspace, cwd, profile, prompt, argv } => {
            let workspace = workspace.or_else(|| std::env::var("HFC_WORKSPACE_ID").ok().and_then(|s| s.parse().ok()));
            let kind = if profile.is_some() || !argv.is_empty() { "agent" } else { "shell" };
            let s: SessionInfo = c
                .call("session.spawn", json!({ "workspace_id": workspace, "cwd": cwd, "profile": profile, "argv": argv, "kind": kind, "cols": 120, "rows": 40 }))
                .await?;
            if let Some(p) = prompt {
                // 에이전트 TUI가 뜰 시간을 준 뒤 보낸다.
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                c.call_value("session.send_text", json!({ "session_id": s.id, "text": p, "submit": true })).await?;
            }
            println!("{}", s.id);
        }
        AgentCmd::Send { session_id, text, submit, raw } => {
            if raw {
                let mut bytes = unescape(&text);
                if submit {
                    bytes.push(b'\r');
                }
                c.send_pty_input(session_id, &bytes)?;
                // 프레임이 나가기 전에 끝나지 않게 왕복 한 번
                c.call_value("ping", json!({})).await?;
            } else {
                c.call_value("session.send_text", json!({ "session_id": session_id, "text": text, "submit": submit })).await?;
            }
        }
        AgentCmd::Read { session_id, lines } => {
            let s: hfc_proto::types::ScreenText = c.call("session.read", json!({ "session_id": session_id })).await?;
            let text = s.text.trim_end();
            match lines {
                Some(n) => {
                    let all: Vec<&str> = text.lines().collect();
                    println!("{}", all[all.len().saturating_sub(n)..].join("\n"));
                }
                None => println!("{text}"),
            }
        }
        AgentCmd::Kill { session_id } => {
            c.call_value("session.kill", json!({ "session_id": session_id })).await?;
        }
        AgentCmd::Wait { session_id, until, timeout } => {
            let want: Vec<String> = until.split(',').map(|s| s.trim().to_string()).collect();
            let dur = parse_duration(&timeout)?;
            let mut ev = c.subscribe();
            let check = |info: &SessionInfo| -> Option<String> {
                if info.exit_code.is_some() && want.iter().any(|w| w == "exited") {
                    return Some("exited".into());
                }
                let st = info.status.as_ref().map(|s| serde_json::to_value(s.state).unwrap().as_str().unwrap_or("").to_string())?;
                want.contains(&st).then_some(st)
            };
            // 이벤트 구독 + 1초마다 재확인: 연결이 끊기면 session.get 이 실패해 바로 에러로 끝난다
            let end = std::time::Instant::now() + dur;
            loop {
                let info: SessionInfo = c.call("session.get", json!({ "session_id": session_id })).await?;
                if let Some(st) = check(&info) {
                    println!("{st}");
                    break;
                }
                let left = end.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    eprintln!("timeout waiting for {until}");
                    std::process::exit(2);
                }
                let _ = tokio::time::timeout(left.min(std::time::Duration::from_secs(1)), ev.recv()).await;
            }
        }
    }
    Ok(())
}

fn fmt_ts(t: i64) -> String {
    hfc_daemon::scheduler::fmt_ts(t)
}

fn parse_duration(s: &str) -> anyhow::Result<std::time::Duration> {
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: u64 = num.parse()?;
    Ok(std::time::Duration::from_secs(match unit {
        "" | "s" => n,
        "m" => n * 60,
        "h" => n * 3600,
        _ => anyhow::bail!("bad duration {s}"),
    }))
}

/// \e \r \n \t \\ \xNN 이스케이프를 바이트로 바꾼다.
fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            match b[i + 1] {
                b'e' => { out.push(0x1b); i += 2; continue; }
                b'r' => { out.push(b'\r'); i += 2; continue; }
                b'n' => { out.push(b'\n'); i += 2; continue; }
                b't' => { out.push(b'\t'); i += 2; continue; }
                b'\\' => { out.push(b'\\'); i += 2; continue; }
                b'x' if i + 3 < b.len() => {
                    // 바이트로 본다: \x 뒤가 멀티바이트 문자여도 str 경계에서 패닉하지 않게
                    if let Some(v) = std::str::from_utf8(&b[i + 2..i + 4]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) { out.push(v); i += 4; continue; }
                }
                _ => {}
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// 원격 접속 설정은 이 컴퓨터의 데몬에만 한다 (--remote로 다른 컴퓨터를 바꾸지 않는다)
async fn serve_cmd(cmd: ServeCmd, paths: &HfcPaths) -> anyhow::Result<()> {
    anyhow::ensure!(!is_remote(), "원격 접속 설정은 그 컴퓨터에서 직접 하세요");
    let c = connect_local(paths, "cli").await?;
    // 켜고 나서 Tailscale 주소를 열기까지 잠깐 걸린다
    let wait_open = |c: Client| async move {
        let mut st = json!({});
        for _ in 0..30 {
            st = c.call_value("serve.status", json!({})).await?;
            if !st["listening"].is_null() || !st["error"].is_null() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        anyhow::Ok(st)
    };
    match cmd {
        ServeCmd::On { lan, tailscale_only } => {
            let mut p = json!({ "on": true });
            if lan || tailscale_only {
                p["lan"] = json!(lan);
            }
            c.call_value("serve.enable", p).await?;
            let st = wait_open(c).await?;
            match (st["listening"].as_str(), st["error"].as_str()) {
                (Some(_), _) => println!("원격 접속을 켰습니다: {}\n다른 컴퓨터를 등록하려면 `hfc serve pair`", addr_list(&st["addrs"])),
                (_, Some(e)) => println!("원격 접속을 켰지만 아직 열지 못했습니다: {e}\nTailscale이 연결되면 자동으로 엽니다 (같은 LAN이면 `hfc serve on --lan`)"),
                _ => println!("원격 접속을 켰습니다"),
            }
        }
        ServeCmd::Off => {
            c.call_value("serve.enable", json!({ "on": false })).await?;
            println!("원격 접속을 껐습니다");
        }
        ServeCmd::Status => print_serve_status(&c.call_value("serve.status", json!({})).await?),
        ServeCmd::Pair => {
            let r = c.call_value("serve.pair", json!({})).await?;
            println!("다른 컴퓨터의 hfc 앱에서 '컴퓨터 추가'를 누르고 아래 두 가지를 넣으세요 (5분 안에, 한 번만 쓸 수 있음)");
            println!("  주소       {}", addr_list(&r["addrs"]));
            println!("  연결 코드  {}", r["code"].as_str().unwrap_or("?"));
        }
        ServeCmd::Revoke { device } => {
            let d = c.call_value("serve.revoke", json!({ "device": device })).await?;
            println!("등록을 해제했습니다: {}", d["name"].as_str().unwrap_or("?"));
        }
    }
    Ok(())
}

/// 주소 목록을 "a 또는 b"로
fn addr_list(v: &serde_json::Value) -> String {
    let all: Vec<&str> = v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    if all.is_empty() { "?".into() } else { all.join(" 또는 ") }
}

fn print_serve_status(st: &serde_json::Value) {
    let on = st["enabled"].as_bool().unwrap_or(false);
    println!("원격 접속  {}", if on { "켜짐" } else { "꺼짐" });
    println!("네트워크   {}", if st["lan"].as_bool().unwrap_or(false) { "같은 LAN + Tailscale" } else { "Tailscale만" });
    if !st["listening"].is_null() {
        println!("주소       {}", addr_list(&st["addrs"]));
    }
    if let Some(e) = st["error"].as_str() {
        println!("문제       {e}");
    }
    let devices = st["devices"].as_array().cloned().unwrap_or_default();
    if devices.is_empty() {
        println!("등록된 기기 없음");
    }
    for d in devices {
        let fp = d["fingerprint"].as_str().unwrap_or("");
        let conn = d["connections"].as_u64().unwrap_or(0);
        println!("  {:<24} {}  {}", d["name"].as_str().unwrap_or("?"), &fp[..fp.len().min(16)], if conn > 0 { "접속 중" } else { "" });
    }
}

async fn ws_cmd(cmd: WsCmd, paths: &HfcPaths) -> anyhow::Result<()> {
    let c = connect(paths, "cli").await?;
    match cmd {
        WsCmd::Ls { all } => {
            let projects: Vec<ProjectInfo> = c.call("project.list", json!({})).await?;
            let wss: Vec<WorkspaceInfo> = c.call("workspace.list", json!({ "include_archived": all })).await?;
            for p in projects {
                println!("[{}] {} ({})", p.id, p.name, p.root);
                for w in wss.iter().filter(|w| w.project_id == p.id) {
                    let kind = match w.kind { WorkspaceKind::Local => "local", WorkspaceKind::Worktree => "worktree" };
                    let arch = if w.archived { " [archived]" } else { "" };
                    println!("  {:<4} {:<24} {:<9} {}{}", w.id, w.name, kind, w.path, arch);
                }
            }
        }
        WsCmd::New { branch, base, path } => {
            let dir = path.unwrap_or_else(|| ".".into());
            let dir = hfc_daemon::platform::canonicalize(Path::new(&dir))?;
            let p: ProjectInfo = c.call("project.add", json!({ "path": dir })).await?;
            let w: WorkspaceInfo = c.call("workspace.create", json!({ "project_id": p.id, "branch": branch, "base": base })).await?;
            println!("created workspace {} at {}", w.id, w.path);
        }
        WsCmd::Trust { workspace_id, yes } => {
            let t = c.call_value("repo.trust_status", json!({ "workspace_id": workspace_id })).await?;
            let cmds: Vec<String> = t["commands"].as_array().cloned().unwrap_or_default().iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
            if t["trusted"] == true || cmds.is_empty() {
                println!("이미 승인됨 (또는 승인할 항목 없음)");
                return Ok(());
            }
            println!("이 레포의 hfc.toml이 실행하거나 모든 세션에 넣을 항목입니다:");
            for c in &cmds {
                println!("  {c}");
            }
            if !yes {
                use std::io::Write as _;
                print!("승인할까요? [y/N] ");
                std::io::stdout().flush()?;
                let mut ans = String::new();
                std::io::stdin().read_line(&mut ans)?;
                if !matches!(ans.trim(), "y" | "Y" | "yes") {
                    println!("승인하지 않았습니다");
                    return Ok(());
                }
            }
            c.call_value("repo.trust", json!({ "workspace_id": workspace_id, "hash": t["hash"] })).await?;
            let _ = c.call_value("workspace.setup", json!({ "workspace_id": workspace_id })).await;
            println!("승인했습니다 (새 세션부터 [env]가 적용되고 setup이 실행됩니다)");
        }
        WsCmd::Rename { workspace_id, name } => {
            let w: WorkspaceInfo = c.call("workspace.rename", json!({ "workspace_id": workspace_id, "name": name })).await?;
            println!("renamed workspace {} to {}", w.id, w.name);
        }
        WsCmd::RenameProject { project_id, name } => {
            let p: ProjectInfo = c.call("project.rename", json!({ "project_id": project_id, "name": name })).await?;
            println!("renamed project {} to {}", p.id, p.name);
        }
        WsCmd::Archive { workspace_id, force, delete_branch } => {
            let w: WorkspaceInfo = c
                .call("workspace.archive", json!({ "workspace_id": workspace_id, "force": force, "delete_branch": delete_branch }))
                .await?;
            println!("archived workspace {} ({})", w.id, w.name);
        }
    }
    Ok(())
}

async fn stop(paths: &HfcPaths) -> anyhow::Result<()> {
    let c = match try_connect(paths).await {
        Ok(c) => c,
        Err(ClientError::Connect(..)) => {
            println!("hfcd not running");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    let pid = c.hello.pid;
    let _ = c.call_value("daemon.shutdown", json!({})).await;
    if is_remote() {
        println!("hfcd stop requested (remote pid {pid})");
        return Ok(());
    }
    for _ in 0..100 {
        if !hfc_proto::ipc::exists(&paths.socket()) {
            println!("hfcd stopped (pid {pid})");
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    anyhow::bail!("hfcd (pid {pid}) did not stop in time")
}

/// 표준 입출력과 로컬 hfcd 소켓을 잇는다 (원격 클라이언트의 ssh 반대편).
async fn proxy(paths: &HfcPaths) -> anyhow::Result<()> {
    // 데몬이 없으면 띄운다
    let _ = connect_local(paths, "cli").await?;
    let (mut srd, mut swr) = hfc_proto::ipc::connect(&paths.socket()).await?;
    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    tokio::select! {
        _ = tokio::io::copy(&mut stdin, &mut swr) => {},
        _ = async { let _ = tokio::io::copy(&mut srd, &mut stdout).await; } => {},
    }
    Ok(())
}

/// 데몬에 연결한다. 원격 설정이 있으면 ssh 등의 중계 명령으로, 아니면 로컬 소켓(없으면 데몬을 띄움).
pub async fn connect(paths: &HfcPaths, kind: &str) -> anyhow::Result<Client> {
    if let Some(Some(argv)) = REMOTE.get() {
        return Client::connect_command(argv, kind).await.map_err(|e| anyhow::anyhow!("remote: {e}"));
    }
    connect_local(paths, kind).await
}

/// 데몬을 띄우지 않고 연결만 시도한다 (status·stop용). 원격이면 원격 데몬.
async fn try_connect(paths: &HfcPaths) -> Result<Client, ClientError> {
    if let Some(Some(argv)) = REMOTE.get() {
        return Client::connect_command(argv, "cli").await;
    }
    Client::connect(&paths.socket(), "cli").await
}

async fn connect_local(paths: &HfcPaths, kind: &str) -> anyhow::Result<Client> {
    let exe = std::env::current_exe().context("current exe")?;
    let home = paths.home().to_path_buf();
    hfc_client::connect_or_spawn(&paths.socket(), kind, move || spawn_daemon(&exe, &home))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))
}

#[cfg(unix)]
fn integrate_finder(remove: bool) -> anyhow::Result<()> {
    if remove {
        if crate::finder::remove()? { println!("removed Finder quick action"); } else { println!("not installed"); }
    } else {
        let exe = std::fs::canonicalize(std::env::current_exe()?)?;
        let dir = crate::finder::install(&exe)?;
        println!("installed Finder quick action: {}", dir.display());
        println!("Finder에서 폴더·파일을 우클릭 → 빠른 동작(또는 서비스) → \"{}\"", crate::finder::SERVICE_NAME);
        println!("단축키: 시스템 설정 → 키보드 → 키보드 단축키 → 서비스에서 지정할 수 있습니다.");
    }
    Ok(())
}

#[cfg(not(unix))]
fn integrate_finder(_remove: bool) -> anyhow::Result<()> {
    anyhow::bail!("Finder 빠른 동작은 macOS 전용입니다")
}

#[cfg(unix)]
fn spawn_daemon(exe: &Path, home: &Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(exe);
    cmd.args(["daemon", "run"])
        .env("HFC_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // 새 세션으로 분리해 터미널이 닫혀도 데몬이 살아남게 한다.
    unsafe {
        cmd.pre_exec(|| {
            if libc_setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()?;
    Ok(())
}

#[cfg(unix)]
unsafe extern "C" {
    #[link_name = "setsid"]
    fn c_setsid() -> i32;
}

#[cfg(unix)]
fn libc_setsid() -> i32 {
    unsafe { c_setsid() }
}

#[cfg(windows)]
fn spawn_daemon(exe: &Path, home: &Path) -> std::io::Result<()> {
    hfc_daemon::platform::spawn_daemon(exe, home)
}

fn init_daemon_logging(paths: &HfcPaths) -> anyhow::Result<()> {
    std::fs::create_dir_all(paths.logs())?;
    let file = std::fs::OpenOptions::new().create(true).append(true).open(paths.logs().join("hfcd.log"))?;
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("HFC_LOG").unwrap_or_else(|_| "info".into()))
        .with_writer(std::sync::Mutex::new(file))
        .with_ansi(false)
        .init();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::unescape;

    #[test]
    fn unescape_hex_and_multibyte() {
        assert_eq!(unescape(r"\e[A\x41\r"), b"\x1b[AA\r");
        // \x 뒤가 멀티바이트 문자여도 패닉 없이 그대로 남는다
        assert_eq!(unescape("\\x가"), "\\x가".as_bytes());
        assert_eq!(unescape("\\xa한"), "\\xa한".as_bytes());
        assert_eq!(unescape("\\xzz"), b"\\xzz");
    }
}
