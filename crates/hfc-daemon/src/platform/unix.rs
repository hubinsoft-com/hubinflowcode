// macOS·Linux 구현: 로그인 셸, ps·lsof, 심볼릭 링크, osascript 알림
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use portable_pty::MasterPty;

use crate::agent_procs::{Proc, parse_lsof, parse_ps};

fn shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into())
}

/// 새 터미널 탭에서 띄울 셸
pub fn default_shell() -> Vec<String> {
    vec![shell(), "-l".into()]
}

/// 명령 한 줄을 사용자의 로그인·대화형 셸에서 돌린다 (GUI에서 뜬 데몬에도 사용자의 PATH·셸 함수·별칭이 적용된다)
pub fn shell_argv(line: &str) -> Vec<String> {
    vec![shell(), "-lic".into(), line.into()]
}

/// 인자 목록을 그대로 실행하는 argv (셸을 거친다)
pub fn command_argv(command: &[String]) -> Vec<String> {
    shell_argv(&command.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" "))
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// 화면 없이 돌리는 스크립트 (teardown 등)
pub fn script_command(line: &str) -> Command {
    let mut c = Command::new(shell());
    c.args(["-lc", line]);
    c
}

/// 터미널 편집기로 파일을 여는 argv. 파일·줄은 HFC_EDIT_FILE·HFC_EDIT_LINE으로 받는다. $VISUAL/$EDITOR, 없으면 hx·nvim·micro·vim 순
pub fn editor_argv() -> Vec<String> {
    let script = r#"f="$HFC_EDIT_FILE"; l="$HFC_EDIT_LINE"; e="${VISUAL:-${EDITOR:-}}"
if [ -z "$e" ]; then for c in hx nvim micro vim vi; do if command -v "$c" >/dev/null 2>&1; then e="$c"; break; fi; done; fi
case "$(basename "${e%% *}")" in
  hx|helix|micro) exec $e "$f:$l" ;;
  vim|nvim|vi|emacs|nano) exec $e +"$l" "$f" ;;
  *) exec $e "$f" ;;
esac"#;
    shell_argv(script)
}

/// 사용자 로그인 셸의 PATH (GUI에서 뜬 데몬은 PATH가 짧다)
pub fn login_path() -> String {
    let out = Command::new(shell()).args(["-lic", "printf '\\n__HFC_PATH__%s' \"$PATH\""]).stdin(Stdio::null()).stderr(Stdio::null()).output();
    out.ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).rsplit("__HFC_PATH__").next().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default())
}

pub fn which(cmd: &str, path: &str) -> Option<PathBuf> {
    if cmd.contains('/') {
        let p = PathBuf::from(cmd);
        return p.is_file().then_some(p);
    }
    path.split(':').map(|d| Path::new(d).join(cmd)).find(|p| p.is_file())
}

/// Claude Code에 `--settings`로 넘길 값: 훅 명령과 그것을 담은 인자
pub fn claude_hook_command(exe: &str) -> serde_json::Value {
    serde_json::json!({ "type": "command", "command": format!("'{}' hook claude", exe.replace('\'', "'\\''")), "timeout": 5 })
}

pub fn claude_settings_arg(_home: &Path, json: String) -> String {
    json
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// 경로를 프로토콜에 싣는 글로
pub fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// 프로토콜로 받은 경로를 이 OS의 경로로
pub fn native_path(p: &str) -> PathBuf {
    PathBuf::from(p)
}

pub fn canonicalize(p: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(p)
}

/// 포그라운드 프로세스 그룹 리더의 pid
pub fn foreground_pid(master: &(dyn MasterPty + Send), _root: Option<u32>) -> Option<i32> {
    master.process_group_leader()
}

/// 세션 프로세스 그룹 전체에 SIGHUP → SIGTERM
pub fn kill_tree(pid: u32) {
    unsafe {
        libc::killpg(pid as i32, libc::SIGHUP);
        libc::killpg(pid as i32, libc::SIGTERM);
    }
}

/// 에이전트가 실행한 명령과 그 하위 프로세스를 끝낸다: SIGTERM을 보내고 3초 뒤에도 남은 것은 SIGKILL.
/// 세션과 달리 프로세스 그룹이 따로 있다는 보장이 없어 pid마다 보낸다
pub fn kill_procs(pids: &[i32]) {
    let signal = |sig| {
        for &p in pids {
            unsafe { libc::kill(p, sig) };
        }
    };
    signal(libc::SIGTERM);
    for _ in 0..30 {
        if !pids.iter().any(|&p| unsafe { libc::kill(p, 0) } == 0) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    signal(libc::SIGKILL);
}

/// `ps -axo pid=,ppid=,etime=,args=` 출력
pub fn snapshot() -> Vec<Proc> {
    let Ok(o) = Command::new("ps").args(["-axo", "pid=,ppid=,etime=,args="]).output() else { return vec![] };
    parse_ps(&String::from_utf8_lossy(&o.stdout))
}

/// LISTEN 중인 TCP 포트 전체 (pid → 포트들, lsof -Fpn)
pub fn listening_ports() -> HashMap<i32, Vec<u16>> {
    let Ok(o) = Command::new("lsof").args(["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpn"]).output() else { return HashMap::new() };
    parse_lsof(&String::from_utf8_lossy(&o.stdout))
}

/// 프로세스의 현재 디렉터리 (lsof)
pub fn process_cwd(pid: i32) -> Option<PathBuf> {
    let out = Command::new("lsof").args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| l.strip_prefix('n').map(PathBuf::from))
}

pub fn process_start(pid: i32) -> Option<SystemTime> {
    let out = Command::new("ps").args(["-o", "etime=", "-p", &pid.to_string()]).output().ok()?;
    let age = crate::agent_resume::parse_etime(&String::from_utf8_lossy(&out.stdout))?;
    SystemTime::now().checked_sub(age)
}

/// pid의 명령줄 (macOS·Linux 공통: ps 사용)
pub fn process_cmdline(pid: i32) -> Option<String> {
    let out = Command::new("ps").args(["-o", "args=", "-p", &pid.to_string()]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

pub fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// git이 기록한 심볼릭 링크(내용 = 가리키는 곳)를 되살린다
pub fn restore_symlink(target: &[u8], link: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), link)
}

pub fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// 두 경로가 같은 파일인가 (대소문자를 무시하는 볼륨에서 이름의 대소문자만 바꿀 때)
pub fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}

/// 휴지통 폴더 (macOS ~/.Trash, 그 외 ~/.local/share/Trash/files). 여기로 옮기면 휴지통에 들어간 것이다.
pub fn trash_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()));
    Some(if cfg!(target_os = "macos") { home.join(".Trash") } else { home.join(".local/share/Trash/files") })
}

/// 휴지통 폴더가 없는 OS에서 휴지통으로 보낸다
pub fn recycle(_path: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("no recycle bin"))
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// macOS 알림 센터 (osascript). 다른 OS는 무시.
pub fn os_notify(title: &str, subtitle: &str, sound: &str) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let mut script = format!("display notification \"{}\" with title \"HubInFlowCode\" subtitle \"{}\"", esc(title), esc(subtitle));
    if !sound.is_empty() {
        script.push_str(&format!(" sound name \"{sound}\""));
    }
    let _ = Command::new("osascript").args(["-e", &script]).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

pub fn open_url(url: &str) {
    let _ = Command::new("open").arg(url).spawn();
}

pub fn sha256_hex(file: &Path) -> Option<String> {
    let o = Command::new("shasum").args(["-a", "256"]).arg(file).output().ok()?;
    String::from_utf8_lossy(&o.stdout).split_whitespace().next().map(str::to_lowercase)
}

/// zip에서 `dir/` 아래만 dest에 푼다
pub fn unzip_dir(zip: &Path, dir: &str, dest: &Path) -> std::io::Result<std::process::Output> {
    Command::new("unzip").args(["-q", "-o"]).arg(zip).arg(format!("{dir}/*")).arg("-d").arg(dest).output()
}
