// Claude·ChatGPT(Codex) 구독 요금제 한도 사용률을 각 CLI의 로그인 토큰으로 가져와 정리한다
//
// 토큰은 Claude Code(키체인 'Claude Code-credentials' 또는 ~/.claude/.credentials.json)와
// Codex(~/.codex/auth.json)가 저장해 둔 것을 읽기만 한다. 갱신(refresh)은 하지 않는다 — 각 CLI가 다음 실행 때 한다.
// 토큰은 curl 명령줄이 아니라 stdin 설정으로 넘겨 ps에 보이지 않게 한다.
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CLAUDE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const CODEX_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
/// 여러 창이 동시에 물어도 이 간격 안에서는 한 번만 가져온다
const CACHE_FOR: Duration = Duration::from_secs(120);

static CACHE: Mutex<Option<(Instant, Value)>> = Mutex::new(None);

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// 상태 표시줄용 요약: { providers: [{id, label, plan, windows: [{label, percent, resets_at}], error}], fetched_at }
pub fn get(force: bool) -> Value {
    let mut c = CACHE.lock().unwrap();
    if let Some((at, v)) = c.as_ref() {
        if !force && at.elapsed() < CACHE_FOR {
            return v.clone();
        }
    }
    let v = fetch_all();
    *c = Some((Instant::now(), v.clone()));
    v
}

fn fetch_all() -> Value {
    // 테스트·자가 테스트용: 실제 API 대신 {claude: 응답, codex: 응답} 파일을 쓴다
    if let Ok(p) = std::env::var("HFC_USAGE_FIXTURE") {
        let f: Value = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        let mut ps = Vec::new();
        if !f["claude"].is_null() {
            ps.push(provider("claude", "Claude", Ok(f["claude"].clone()), parse_claude, None));
        }
        if !f["codex"].is_null() {
            ps.push(provider("codex", "ChatGPT", Ok(f["codex"].clone()), parse_codex, None));
        }
        return json!({ "providers": ps, "fetched_at": now_ms() });
    }
    let mut ps = Vec::new();
    if let Some(cred) = claude_credentials() {
        let o = &cred["claudeAiOauth"];
        let plan = o["subscriptionType"].as_str().map(str::to_string);
        let r = match o["accessToken"].as_str() {
            None => Err("로그인 정보가 없습니다".to_string()),
            Some(_) if o["expiresAt"].as_i64().is_some_and(|e| e < now_ms()) => Err("토큰이 만료되었습니다. claude를 한 번 실행하면 갱신됩니다".to_string()),
            Some(tok) => request(CLAUDE_URL, &[format!("Authorization: Bearer {tok}"), "anthropic-beta: oauth-2025-04-20".into()]),
        };
        ps.push(provider("claude", "Claude", r, parse_claude, plan));
    }
    if let Some(auth) = codex_auth() {
        let t = &auth["tokens"];
        let r = match (t["access_token"].as_str(), t["account_id"].as_str()) {
            (Some(tok), Some(acc)) => request(CODEX_URL, &[format!("Authorization: Bearer {tok}"), format!("ChatGPT-Account-Id: {acc}"), "User-Agent: codex_cli_rs".into()]),
            _ => Err("ChatGPT 로그인이 아닙니다 (API 키 사용)".to_string()),
        };
        ps.push(provider("codex", "ChatGPT", r, parse_codex, None));
    }
    json!({ "providers": ps, "fetched_at": now_ms() })
}

fn provider(id: &str, label: &str, r: Result<Value, String>, parse: fn(&Value) -> (Option<String>, Vec<Value>), plan: Option<String>) -> Value {
    match r {
        Ok(v) => {
            let (p, windows) = parse(&v);
            json!({ "id": id, "label": label, "plan": p.or(plan), "windows": windows, "error": null })
        }
        Err(e) => json!({ "id": id, "label": label, "plan": plan, "windows": [], "error": e }),
    }
}

fn window(label: impl Into<String>, percent: f64, resets_at: Option<i64>) -> Value {
    json!({ "label": label.into(), "percent": percent, "resets_at": resets_at })
}

fn iso_ms(v: &Value) -> Option<i64> {
    v.as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.timestamp_millis())
}

/// api.anthropic.com/api/oauth/usage 응답 → 5시간·주간·모델별 주간
pub fn parse_claude(v: &Value) -> (Option<String>, Vec<Value>) {
    let mut out = Vec::new();
    for (key, label) in [("five_hour", "5시간"), ("seven_day", "주간")] {
        let w = &v[key];
        if let Some(p) = w["utilization"].as_f64() {
            out.push(window(label, p, iso_ms(&w["resets_at"])));
        }
    }
    // 모델별 주간 한도 (예: 주간 (Opus))
    for l in v["limits"].as_array().into_iter().flatten().filter(|l| l["kind"] == "weekly_scoped") {
        let Some(p) = l["percent_precise"].as_f64().or(l["percent"].as_f64()) else { continue };
        let name = l["scope"]["model"]["display_name"].as_str().unwrap_or("모델");
        out.push(window(format!("주간 ({name})"), p, iso_ms(&l["resets_at"])));
    }
    (None, out)
}

/// chatgpt.com/backend-api/wham/usage 응답 → 5시간(primary)·주간(secondary)
pub fn parse_codex(v: &Value) -> (Option<String>, Vec<Value>) {
    let mut out = Vec::new();
    for key in ["primary_window", "secondary_window"] {
        let w = &v["rate_limit"][key];
        let Some(p) = w["used_percent"].as_f64() else { continue };
        let secs = w["limit_window_seconds"].as_i64().unwrap_or(0);
        let label = match secs {
            18000 => "5시간".to_string(),
            604800 => "주간".to_string(),
            s if s >= 86400 => format!("{}일", s / 86400),
            s => format!("{}시간", (s / 3600).max(1)),
        };
        out.push(window(label, p, w["reset_at"].as_i64().map(|s| s * 1000)));
    }
    (v["plan_type"].as_str().map(str::to_string), out)
}

fn request(url: &str, headers: &[String]) -> Result<Value, String> {
    let cfg: String = headers.iter().map(|h| format!("header = \"{}\"\n", h.replace('\\', "\\\\").replace('"', "\\\""))).collect();
    let mut child = Command::new("curl")
        .args(["-sS", "--max-time", "15", "--proto", "=https", "-w", "\n%{http_code}", "--config", "-", url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl: {e}"))?;
    child.stdin.take().unwrap().write_all(cfg.as_bytes()).map_err(|e| format!("curl: {e}"))?;
    let o = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
    if !o.status.success() {
        return Err(format!("연결 실패: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    let out = String::from_utf8_lossy(&o.stdout);
    let (body, code) = out.rsplit_once('\n').unwrap_or(("", &out));
    match code.trim() {
        "200" => serde_json::from_str(body).map_err(|_| "응답을 읽지 못했습니다".to_string()),
        "401" | "403" => Err("로그인이 만료되었습니다. CLI에서 다시 로그인하세요".to_string()),
        c => Err(format!("가져오지 못했습니다 (HTTP {c})")),
    }
}

fn home() -> std::path::PathBuf {
    crate::platform::home().unwrap_or_default()
}

fn claude_credentials() -> Option<Value> {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| home().join(".claude"));
    if let Some(v) = std::fs::read(dir.join(".credentials.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        return Some(v);
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let o = Command::new("security").args(["find-generic-password", "-s", "Claude Code-credentials", "-w"]).stderr(Stdio::null()).output().ok()?;
    if !o.status.success() {
        return None;
    }
    serde_json::from_slice(&o.stdout).ok()
}

fn codex_auth() -> Option<Value> {
    let dir = std::env::var_os("CODEX_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| home().join(".codex"));
    std::fs::read(dir.join("auth.json")).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_windows() {
        let v = json!({
            "five_hour": null,
            "seven_day": { "utilization": 47.0, "resets_at": "2026-12-16T11:00:00+00:00" },
            "limits": [
                { "kind": "weekly_all", "percent": 47 },
                { "kind": "weekly_scoped", "percent": 13, "percent_precise": 13.5, "resets_at": "2026-12-16T11:00:00+00:00", "scope": { "model": { "display_name": "Opus" } } }
            ]
        });
        let (_, w) = parse_claude(&v);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0]["label"], "주간");
        assert_eq!(w[0]["percent"], 47.0);
        assert_eq!(w[0]["resets_at"], 1797418800000i64);
        assert_eq!(w[1]["label"], "주간 (Opus)");
        assert_eq!(w[1]["percent"], 13.5);
    }

    #[test]
    fn codex_windows() {
        let v = json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 9, "limit_window_seconds": 18000, "reset_at": 1797095441 },
                "secondary_window": { "used_percent": 1, "limit_window_seconds": 604800, "reset_at": 1797682241 }
            }
        });
        let (plan, w) = parse_codex(&v);
        assert_eq!(plan.as_deref(), Some("plus"));
        assert_eq!(w[0]["label"], "5시간");
        assert_eq!(w[0]["percent"], 9.0);
        assert_eq!(w[0]["resets_at"], 1797095441000i64);
        assert_eq!(w[1]["label"], "주간");
    }

    /// 실제 로그인 토큰으로 두 API를 부른다: cargo test -p hfc-daemon --lib real_usage -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_usage() {
        println!("{}", serde_json::to_string_pretty(&get(true)).unwrap());
    }
}
