// `hfc open` — 경로를 워크스페이스로 해석하고 GUI 앱 또는 TUI로 라우팅
use std::path::PathBuf;
use std::process::Command;

use hfc_client::Client;
use hfc_daemon::HfcPaths;
use hfc_daemon::user_config::UserConfig;
use hfc_proto::types::{OpenParams, OpenResult};

pub struct OpenArgs {
    pub path: Option<String>,
    pub new_branch: Option<String>,
    pub agent: Option<String>,
    pub tui: bool,
    pub gui: bool,
    pub new_window: bool,
}

/// "src/main.rs:42" → (경로, Some(42))
pub fn split_line(spec: &str) -> (String, Option<u32>) {
    if let Some((p, l)) = spec.rsplit_once(':') {
        if let Ok(n) = l.parse::<u32>() {
            if !p.is_empty() {
                return (p.to_string(), Some(n));
            }
        }
    }
    (spec.to_string(), None)
}

pub async fn run(paths: &HfcPaths, client: &Client, args: OpenArgs) -> anyhow::Result<Option<u64>> {
    let cfg = UserConfig::load(paths);
    let spec = args.path.unwrap_or_else(|| ".".into());
    let (p, line) = split_line(&spec);
    let abs = hfc_daemon::platform::canonicalize(std::path::Path::new(&p)).unwrap_or_else(|_| PathBuf::from(&p));
    let target = if args.tui {
        "tui"
    } else if args.gui {
        "gui"
    } else {
        cfg.os.open_target.as_str()
    };

    let params = OpenParams {
        path: hfc_daemon::platform::path_str(&abs),
        line,
        new_branch: args.new_branch,
        agent: args.agent,
        new_window: args.new_window,
        target: Some(target.to_string()),
    };
    let r: OpenResult = client.call("open", &params).await?;
    let label = format!("{} ▸ {}", r.project.name, r.workspace.name);
    // hfc.toml에 승인 안 된 항목이 있으면 알린다 ([env]·setup·services는 승인 전에는 적용·실행되지 않는다)
    if let Ok(t) = client.call_value("repo.trust_status", serde_json::json!({ "workspace_id": r.workspace.id })).await {
        if t["trusted"] == false && t["commands"].as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            eprintln!("알림: hfc.toml의 [env]·setup·services는 승인 전에는 적용되지 않습니다 — `hfc ws trust {}`", r.workspace.id);
        }
    }

    if target == "gui" {
        if r.delivered > 0 {
            // 실행 중인 앱으로 전달됨 → 앞으로 가져오기
            focus_app(&cfg.os.app_name);
            println!("opened {label} in {}", cfg.os.app_name);
            return Ok(None);
        }
        // 앱이 꺼져 있으면 인자와 함께 실행한다. 앱은 시작 후 같은 open을 다시 호출한다.
        let mut args = vec!["open".to_string(), params.path.clone()];
        if let Some(l) = line {
            args.extend(["--line".to_string(), l.to_string()]);
        }
        if launch_app(&cfg.os.app_name, &args) {
            println!("launching {} with {label}", cfg.os.app_name);
            return Ok(None);
        }
        eprintln!("{} not found — falling back to TUI", cfg.os.app_name);
    }

    // TUI 대상
    if r.delivered > 0 && target == "tui" {
        println!("switched running TUI to {label}");
        return Ok(None);
    }
    if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        // 지금 터미널에서 TUI를 띄운다.
        return Ok(Some(r.workspace.id));
    }
    open_terminal_window(&cfg.os.terminal, r.workspace.id)?;
    println!("opened {label} in a new {} window", cfg.os.terminal);
    Ok(None)
}

/// 실행 중인 앱을 앞으로 가져온다
#[cfg(unix)]
fn focus_app(app: &str) {
    let _ = Command::new("open").args(["-a", app]).status();
}

/// 앱을 인자와 함께 띄운다
#[cfg(unix)]
fn launch_app(app: &str, args: &[String]) -> bool {
    Command::new("open").args(["-a", app, "--args"]).args(args).status().is_ok_and(|st| st.success())
}

/// 설치 폴더에서 hfc.exe 옆에 있는 앱 실행 파일
#[cfg(windows)]
fn app_exe() -> PathBuf {
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
    dir.join("hfc-desktop.exe")
}

/// 앱은 한 번만 뜨므로, 다시 실행하면 이미 떠 있는 창이 앞으로 온다
#[cfg(windows)]
fn focus_app(app: &str) {
    launch_app(app, &[]);
}

#[cfg(windows)]
fn launch_app(_app: &str, args: &[String]) -> bool {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    hfc_daemon::platform::spawn_detached(&app_exe(), &args, None, 0).is_ok()
}

/// Windows Terminal이 있으면 그 새 창에서, 없으면 기본 콘솔 창에서 TUI를 실행한다.
#[cfg(windows)]
pub fn open_terminal_window(_terminal: &str, workspace_id: u64) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let id = workspace_id.to_string();
    if Command::new("wt.exe").arg("--").arg(&exe).args(["tui", "--workspace", &id]).spawn().is_ok() {
        return Ok(());
    }
    let status = Command::new("cmd").args(["/d", "/c", "start", ""]).arg(&exe).args(["tui", "--workspace", &id]).status()?;
    anyhow::ensure!(status.success(), "failed to open a console window");
    Ok(())
}

/// 설정된 터미널 앱으로 새 창을 열어 TUI를 실행한다.
#[cfg(unix)]
pub fn open_terminal_window(terminal: &str, workspace_id: u64) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let cmdline = format!("'{}' tui --workspace {}", exe.display(), workspace_id);
    let status = match terminal {
        "ghostty" => Command::new("open").args(["-na", "Ghostty", "--args", "-e", &exe.to_string_lossy(), "tui", "--workspace", &workspace_id.to_string()]).status(),
        "wezterm" => Command::new("wezterm").args(["start", "--", &exe.to_string_lossy(), "tui", "--workspace", &workspace_id.to_string()]).status(),
        "kitty" => Command::new("kitty").args(["--single-instance", &exe.to_string_lossy(), "tui", "--workspace", &workspace_id.to_string()]).status(),
        "iterm2" => Command::new("osascript")
            .args(["-e", &format!("tell application \"iTerm2\" to create window with default profile command \"{}\"", cmdline.replace('"', "\\\""))])
            .status(),
        _ => Command::new("osascript")
            .args(["-e", &format!("tell application \"Terminal\" to do script \"{}\"", cmdline.replace('"', "\\\"")), "-e", "tell application \"Terminal\" to activate"])
            .status(),
    }?;
    anyhow::ensure!(status.success(), "failed to open terminal window ({terminal})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::split_line;

    #[test]
    fn line_suffix() {
        assert_eq!(split_line("src/main.rs:42"), ("src/main.rs".into(), Some(42)));
        assert_eq!(split_line("src/main.rs"), ("src/main.rs".into(), None));
        assert_eq!(split_line("a:b"), ("a:b".into(), None));
    }
}
