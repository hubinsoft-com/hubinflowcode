// `hfc loop` — 작업 에이전트가 끝날 때마다 검증(셸 명령 또는 검증 에이전트)하고, 실패하면 결과를 돌려보내 반복
use std::time::{Duration, Instant};

use hfc_client::Client;
use hfc_proto::types::{ScreenText, SessionInfo};
use serde_json::json;

pub struct LoopArgs {
    pub profile: String,
    pub prompt: String,
    pub workspace: Option<u64>,
    pub verify_check: Option<String>,
    pub verify: Option<String>,
    pub verifier: Option<String>,
    pub max_iterations: u32,
    pub max_time: Duration,
}

/// 제한 시간(max_time)이 다 됐음을 나타내는 에러 — `run` 이 종료 코드 3(gave up)으로 바꾼다
#[derive(Debug)]
pub struct TimedOut(String);

impl std::fmt::Display for TimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TimedOut {}

fn state_of(info: &SessionInfo) -> String {
    if info.exit_code.is_some() {
        return "exited".into();
    }
    info.status.as_ref().map(|s| serde_json::to_value(s.state).unwrap().as_str().unwrap_or("").to_string()).unwrap_or_default()
}

/// 세션이 원하는 상태 중 하나가 될 때까지 기다린다 (이벤트 구독 + 1초 재확인)
pub async fn wait_for(c: &Client, sid: u64, want: &[&str], timeout: Duration) -> anyhow::Result<String> {
    let mut ev = c.subscribe();
    let end = Instant::now() + timeout;
    loop {
        let info: SessionInfo = c.call("session.get", json!({ "session_id": sid })).await?;
        let st = state_of(&info);
        if want.contains(&st.as_str()) {
            return Ok(st);
        }
        if Instant::now() > end {
            return Err(TimedOut(format!("timeout waiting for {want:?} (now {st})")).into());
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), ev.recv()).await;
    }
}

async fn tail(c: &Client, sid: u64, n: usize) -> String {
    let s: Result<ScreenText, _> = c.call("session.read", json!({ "session_id": sid })).await;
    let text = s.map(|s| s.text).unwrap_or_default();
    let lines: Vec<&str> = text.trim_end().lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// 프롬프트를 보내고, 일을 시작했다가 끝날 때까지 기다린다.
async fn instruct(c: &Client, sid: u64, text: &str, deadline: Instant) -> anyhow::Result<String> {
    c.call_value("session.send_text", json!({ "session_id": sid, "text": text, "submit": true })).await?;
    // 일을 시작하는 것을 잠깐 기다린다 (아주 빠른 에이전트는 놓쳐도 된다)
    let _ = wait_for(c, sid, &["working"], Duration::from_secs(8)).await;
    let left = deadline.saturating_duration_since(Instant::now());
    wait_for(c, sid, &["done", "idle", "blocked", "exited"], left).await
}

async fn run_check(c: &Client, ws: Option<u64>, cmd: &str, deadline: Instant) -> anyhow::Result<(bool, String)> {
    // 셸은 데몬 쪽 $SHELL 로 정한다 (--remote 일 때 로컬 셸 경로가 원격에 없을 수 있다)
    #[cfg(unix)]
    let argv = ["/bin/sh", "-c", "exec \"${SHELL:-/bin/sh}\" -lc \"$1\"", "sh", cmd];
    #[cfg(windows)]
    let argv = hfc_daemon::platform::shell_argv(cmd);
    let s: SessionInfo = c
        .call("session.spawn", json!({ "workspace_id": ws, "argv": argv, "kind": "service", "name": "verify", "cols": 160, "rows": 50 }))
        .await?;
    let left = deadline.saturating_duration_since(Instant::now());
    let end = Instant::now() + left;
    let code = loop {
        let info: SessionInfo = c.call("session.get", json!({ "session_id": s.id })).await?;
        if let Some(code) = info.exit_code {
            break code;
        }
        if Instant::now() >= end {
            let _ = c.call_value("session.close", json!({ "session_id": s.id })).await;
            return Err(TimedOut("verify check timed out".into()).into());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    };
    let out = tail(c, s.id, 40).await;
    let _ = c.call_value("session.close", json!({ "session_id": s.id })).await;
    Ok((code == 0, out))
}

async fn run_verifier(c: &Client, ws: Option<u64>, profile: &str, criteria: &str, deadline: Instant) -> anyhow::Result<(bool, String)> {
    let s: SessionInfo = c.call("session.spawn", json!({ "workspace_id": ws, "profile": profile, "kind": "agent", "name": "verifier", "cols": 140, "rows": 50 })).await?;
    let _ = wait_for(c, s.id, &["idle", "done"], Duration::from_secs(30)).await;
    // 화면에 되풀이된 프롬프트가 판정으로 읽히지 않게, 판정 문자열을 그대로 쓰지 않는다
    let prompt = format!(
        "다음 기준으로 현재 작업 트리를 검증해 줘. 파일은 고치지 마.\n기준: {criteria}\n마지막 줄에는 `VERDICT:` 다음에 한 칸 띄고, 통과면 PASS / 실패면 FAIL - <이유> 만 출력해."
    );
    let st = instruct(c, s.id, &prompt, deadline).await;
    let out = if st.is_ok() { tail(c, s.id, 60).await } else { String::new() };
    let _ = c.call_value("session.close", json!({ "session_id": s.id })).await;
    // 검증 에이전트가 막히거나(blocked) 끝나 버리면(exited) 판정이 없는 것으로 보고 실패로 친다
    let finished = matches!(st?.as_str(), "done" | "idle");
    Ok((finished && verdict_passed(&out), out))
}

/// 화면 마지막 쪽 `VERDICT:` 줄이 정확히 PASS 인지 본다 (앞의 글머리·뒤의 백틱 등은 무시)
fn verdict_passed(out: &str) -> bool {
    out.lines()
        .rev()
        .find_map(|l| l.trim_start_matches(|ch: char| !ch.is_alphanumeric()).strip_prefix("VERDICT:"))
        .map(|rest| rest.trim_end_matches(|ch: char| !ch.is_alphanumeric()).trim() == "PASS")
        .unwrap_or(false)
}

pub async fn run(c: &Client, a: LoopArgs) -> anyhow::Result<i32> {
    anyhow::ensure!(a.verify_check.is_some() || a.verify.is_some(), "--verify-check 또는 --verify 중 하나가 필요합니다");
    let deadline = Instant::now() + a.max_time;
    let ws = a.workspace.or_else(|| std::env::var("HFC_WORKSPACE_ID").ok().and_then(|s| s.parse().ok()));
    let worker: SessionInfo = c.call("session.spawn", json!({ "workspace_id": ws, "profile": a.profile, "kind": "agent", "name": "loop-worker", "cols": 140, "rows": 50 })).await?;
    println!("worker session {}", worker.id);
    // 에이전트 화면이 준비될 때까지 (상태 idle 또는 조용해질 때까지)
    let _ = wait_for(c, worker.id, &["idle", "done"], Duration::from_secs(30)).await;
    match iterate(c, &a, ws, worker.id, deadline).await {
        // 반복 도중 max_time 이 다 되면 문서대로 3(gave up)
        Err(e) if e.is::<TimedOut>() => {
            println!("time limit reached ({e}) — giving up");
            Ok(3)
        }
        r => r,
    }
}

async fn iterate(c: &Client, a: &LoopArgs, ws: Option<u64>, worker: u64, deadline: Instant) -> anyhow::Result<i32> {
    let mut msg = a.prompt.clone();
    for i in 1..=a.max_iterations {
        let st = instruct(c, worker, &msg, deadline).await?;
        if st == "blocked" {
            println!("iteration {i}: worker is blocked (needs a human) — stopping");
            return Ok(4);
        }
        if st == "exited" {
            anyhow::bail!("worker exited");
        }
        let (ok, out) = match (&a.verify_check, &a.verify) {
            (Some(cmd), _) => run_check(c, ws, cmd, deadline).await?,
            (None, Some(criteria)) => run_verifier(c, ws, a.verifier.as_deref().unwrap_or(&a.profile), criteria, deadline).await?,
            _ => unreachable!(),
        };
        if ok {
            println!("iteration {i}: verified ✓");
            return Ok(0);
        }
        println!("iteration {i}: verification failed");
        msg = format!("검증이 실패했어 ({i}/{}). 아래 출력을 보고 고쳐 줘.\n```\n{out}\n```", a.max_iterations);
        if Instant::now() > deadline {
            break;
        }
    }
    println!("gave up after {} iterations", a.max_iterations);
    Ok(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_needs_exact_pass_line() {
        // 화면에 되풀이된 지시문(옛/새 프롬프트 모두)은 판정이 아니다
        assert!(!verdict_passed("마지막 줄에 정확히 `VERDICT: PASS` 또는 `VERDICT: FAIL - <이유>` 를 출력해."));
        assert!(!verdict_passed("`VERDICT: PASS` 또는 `VERDICT: FAIL - <이유>` 를 출력해.\n> Allow `cargo test`? (y/n)"));
        assert!(!verdict_passed("`VERDICT:` 다음에 한 칸 띄고, 통과면 PASS / 실패면 FAIL - <이유> 만 출력해."));
        assert!(!verdict_passed("⏺ VERDICT: FAIL - tests fail"));
        assert!(!verdict_passed(""));
        assert!(verdict_passed("작업 확인\n⏺ VERDICT: PASS"));
        assert!(verdict_passed("**VERDICT: PASS**\n\n> "));
        assert!(verdict_passed("`VERDICT: PASS`."));
    }

    #[test]
    fn timed_out_is_detectable() {
        let e: anyhow::Error = TimedOut("verify check timed out".into()).into();
        assert!(e.is::<TimedOut>());
        assert!(!anyhow::anyhow!("worker exited").is::<TimedOut>());
    }
}
