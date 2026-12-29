// Windows 구현: PowerShell, sysinfo·TCP 테이블, 휴지통, junction, 토스트 알림
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use portable_pty::MasterPty;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::agent_procs::Proc;

/// PowerShell 7이 있으면 그것을, 없으면 Windows에 들어 있는 PowerShell을 쓴다
fn powershell() -> String {
    let path = std::env::var("PATH").unwrap_or_default();
    if which("pwsh", &path).is_some() { "pwsh.exe".into() } else { "powershell.exe".into() }
}

/// 새 터미널 탭에서 띄울 셸
pub fn default_shell() -> Vec<String> {
    vec![powershell(), "-NoLogo".into()]
}

/// 명령 한 줄을 사용자의 PowerShell에서 돌린다 (프로필을 읽으므로 사용자의 함수·별칭이 적용된다)
pub fn shell_argv(line: &str) -> Vec<String> {
    vec![powershell(), "-NoLogo".into(), "-Command".into(), line.into()]
}

/// 인자 목록을 그대로 실행하는 argv. 실행 파일(.exe)이면 셸 없이 바로 띄우고(인용 문제가 없다),
/// 스크립트(.cmd·.ps1)나 PowerShell 함수면 PowerShell의 호출 연산자로 띄운다.
pub fn command_argv(command: &[String]) -> Vec<String> {
    let Some(first) = command.first() else { return default_shell() };
    let path = std::env::var("PATH").unwrap_or_default();
    match which(first, &path) {
        Some(exe) if exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("com")) => {
            let mut argv = vec![exe.to_string_lossy().into_owned()];
            argv.extend(command[1..].iter().cloned());
            argv
        }
        _ => shell_argv(&format!("& {}", command.iter().map(|a| ps_quote(a)).collect::<Vec<_>>().join(" "))),
    }
}

/// PowerShell 작은따옴표 문자열 (안의 '는 두 번)
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// 화면 없이 돌리는 스크립트 (teardown 등)
pub fn script_command(line: &str) -> Command {
    let mut c = Command::new(powershell());
    c.args(["-NoLogo", "-NonInteractive", "-Command", line]);
    c
}

/// 터미널 편집기로 파일을 여는 argv. 파일·줄은 HFC_EDIT_FILE·HFC_EDIT_LINE으로 받는다. $VISUAL/$EDITOR, 없으면 hx·nvim·micro·vim, 끝으로 메모장
pub fn editor_argv() -> Vec<String> {
    let script = r#"$f = $env:HFC_EDIT_FILE; $l = $env:HFC_EDIT_LINE
$e = if ($env:VISUAL) { $env:VISUAL } elseif ($env:EDITOR) { $env:EDITOR } else { $null }
if (-not $e) { foreach ($c in 'hx','nvim','micro','vim') { if (Get-Command $c -ErrorAction SilentlyContinue) { $e = $c; break } } }
if (-not $e) { $e = 'notepad' }
switch -Regex ([IO.Path]::GetFileNameWithoutExtension(($e -split ' ')[0])) {
  '^(hx|helix|micro)$' { & $e "${f}:$l"; break }
  '^(vim|nvim|vi|emacs|nano)$' { & $e "+$l" $f; break }
  default { & $e $f }
}"#;
    shell_argv(script)
}

/// Windows에서는 데몬이 사용자 환경의 PATH를 그대로 물려받는다
pub fn login_path() -> String {
    std::env::var("PATH").unwrap_or_default()
}

/// PATH에서 실행 파일을 찾는다 (PATHEXT의 확장자를 붙여 본다)
pub fn which(cmd: &str, path: &str) -> Option<PathBuf> {
    let exts: Vec<String> = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()).split(';').filter(|e| !e.is_empty()).map(str::to_string).collect();
    let try_file = |base: PathBuf| -> Option<PathBuf> {
        if base.extension().is_some() && base.is_file() {
            return Some(base);
        }
        exts.iter().map(|e| PathBuf::from(format!("{}{e}", base.display()))).find(|p| p.is_file())
    };
    if cmd.contains('/') || cmd.contains('\\') {
        return try_file(PathBuf::from(cmd));
    }
    std::env::split_paths(path).filter(|d| !d.as_os_str().is_empty()).find_map(|d| try_file(d.join(cmd)))
}

/// Claude Code 훅 명령. Windows의 기본 훅 셸은 Git Bash(없으면 PowerShell)라 인용이 갈리므로 PowerShell로 고정한다.
pub fn claude_hook_command(exe: &str) -> serde_json::Value {
    serde_json::json!({ "type": "command", "shell": "powershell", "command": format!("& {} hook claude", ps_quote(exe)), "timeout": 5 })
}

/// `--settings`에 JSON을 그대로 넘기면 PowerShell을 거칠 때 큰따옴표가 깨진다 → 파일에 쓰고 그 경로를 넘긴다
pub fn claude_settings_arg(home: &Path, json: String) -> String {
    let file = home.join("claude-hooks.json");
    match std::fs::write(&file, &json) {
        Ok(()) => file.to_string_lossy().into_owned(),
        Err(_) => json,
    }
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from).or_else(dirs::home_dir)
}

/// 경로를 프로토콜에 싣는 글로: `\\?\`를 떼고 `/`로 통일한다 (화면의 경로 처리와 git 출력이 `/`를 쓴다)
pub fn path_str(p: &Path) -> String {
    let s = p.to_string_lossy();
    let s = match s.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
    };
    s.replace('\\', "/")
}

/// 프로토콜로 받은 경로를 Windows API에 넘길 경로로
pub fn native_path(p: &str) -> PathBuf {
    PathBuf::from(p.replace('/', "\\"))
}

/// 실제 경로. `\\?\`가 붙은 꼴은 git 출력과 비교되지 않으므로 path_str과 같은 꼴로 돌려준다.
pub fn canonicalize(p: &Path) -> std::io::Result<PathBuf> {
    Ok(PathBuf::from(path_str(&std::fs::canonicalize(p)?)))
}

// ---------------- 프로세스 ----------------

fn file_stem(arg: &std::ffi::OsStr) -> String {
    Path::new(arg).file_stem().unwrap_or(arg).to_string_lossy().into_owned()
}

/// ps의 args처럼 한 줄로. 실행 파일은 경로·확장자를 떼어 이름만 남긴다(`C:\…\claude.exe` → `claude`).
/// 인터프리터가 돌리는 스크립트(`node C:\…\codex.js`)도 이름만 남겨 에이전트 감지가 macOS와 같게 된다.
fn cmdline(cmd: &[OsString]) -> String {
    let mut words: Vec<String> = Vec::with_capacity(cmd.len());
    for (i, a) in cmd.iter().enumerate() {
        let interpreter = i == 1 && matches!(words[0].to_lowercase().as_str(), "node" | "bun" | "deno" | "python" | "python3");
        if i == 0 || (interpreter && !a.to_string_lossy().starts_with('-')) {
            words.push(file_stem(a));
        } else {
            words.push(a.to_string_lossy().into_owned());
        }
    }
    words.join(" ")
}

fn system(pids: Option<&[Pid]>, kind: ProcessRefreshKind) -> Option<System> {
    let mut sys = System::new().ok()?;
    sys.refresh_processes_specifics(pids.map_or(ProcessesToUpdate::All, ProcessesToUpdate::Some), true, kind);
    Some(sys)
}

pub fn snapshot() -> Vec<Proc> {
    let Some(sys) = system(None, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always)) else { return vec![] };
    sys.processes()
        .iter()
        .map(|(pid, p)| Proc { pid: pid.as_u32() as i32, ppid: p.parent().map_or(0, |x| x.as_u32() as i32), elapsed_secs: p.run_time(), args: cmdline(p.cmd()) })
        .collect()
}

/// 포그라운드 프로세스 그룹이 없다 → 세션 루트(셸)의 자식 중 가장 늦게 뜬 것을 포그라운드로 본다. 없으면 셸 자신.
/// 프로세스 목록은 비싸므로 2초 동안 다시 쓴다.
pub fn foreground_pid(_master: &(dyn MasterPty + Send), root: Option<u32>) -> Option<i32> {
    static CACHE: Mutex<Option<(Instant, Vec<Proc>)>> = Mutex::new(None);
    let root = root? as i32;
    let mut cache = CACHE.lock().unwrap();
    if cache.as_ref().is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(2)) {
        *cache = Some((Instant::now(), snapshot()));
    }
    let procs = &cache.as_ref().unwrap().1;
    let child = procs.iter().filter(|p| p.ppid == root && !p.args.to_lowercase().starts_with("conhost")).min_by_key(|p| p.elapsed_secs);
    Some(child.map_or(root, |p| p.pid))
}

/// 데몬을 띄운다. 창 없는 콘솔과 새 프로세스 그룹: 터미널을 닫아도 살아남고, 데몬이 실행하는 git 등의 콘솔 창이 뜨지 않는다.
pub fn spawn_daemon(exe: &Path, home: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
    spawn_detached(exe, &["daemon", "run"], Some(home), CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
}

/// 오래 사는 프로그램(데몬, 앱)을 띄우고 기다리지 않는다. 핸들은 물려주지 않는다 (std의 Command는 상속 가능한 핸들을 모두 넘긴다):
/// 부모의 출력 파이프를 자식이 쥐고 있으면 `$x = hfc open .`처럼 출력을 받는 쪽이 그 자식이 끝날 때까지 돌아오지 않는다.
/// hfc_home: 주면 HFC_HOME을 그 값으로 바꿔서 넘긴다
pub fn spawn_detached(exe: &Path, args: &[&str], hfc_home: Option<&Path>, flags: u32) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{CREATE_UNICODE_ENVIRONMENT, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW};
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut line = OsString::from("\"");
    line.push(exe);
    line.push("\"");
    for a in args {
        line.push(" ");
        line.push(quote_arg(a));
    }
    let mut line: Vec<u16> = line.encode_wide().chain(Some(0)).collect();
    // 환경 블록 ("이름=값\0" … 끝에 "\0"). 없으면 지금 환경을 그대로 쓴다
    let env: Option<Vec<u16>> = hfc_home.map(|home| {
        let mut env = Vec::new();
        let vars = std::env::vars_os().filter(|(k, _)| !k.eq_ignore_ascii_case("HFC_HOME")).chain([(OsString::from("HFC_HOME"), home.as_os_str().to_os_string())]);
        for (k, v) in vars {
            env.extend(k.encode_wide());
            env.push(b'=' as u16);
            env.extend(v.encode_wide());
            env.push(0);
        }
        env.push(0);
        env
    });
    // SAFETY: 모든 포인터는 이 함수가 가진 버퍼를 가리키고, 구조체는 0으로 채운 뒤 크기만 적는다
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let env_ptr = env.as_ref().map_or(std::ptr::null(), |e| e.as_ptr().cast());
        if CreateProcessW(app.as_ptr(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, flags | CREATE_UNICODE_ENVIRONMENT, env_ptr, std::ptr::null(), &si, &mut pi) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }
    Ok(())
}

/// 명령줄 인자 하나를 Windows 규칙(CommandLineToArgvW)대로 인용한다
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            // 따옴표 앞의 역슬래시는 두 배로, 따옴표는 \"로
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                slashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(slashes));
                slashes = 0;
            }
        }
        if c != '\\' {
            out.push(c);
        }
    }
    // 닫는 따옴표 앞의 역슬래시도 두 배로
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

/// 세션의 프로세스를 자식까지 끝낸다
pub fn kill_tree(pid: u32) {
    let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// 에이전트가 실행한 명령과 그 하위 프로세스를 끝낸다. taskkill /T가 하위까지 따라가므로 맨 앞(명령)만 넘긴다
pub fn kill_procs(pids: &[i32]) {
    if let Some(&root) = pids.first() {
        kill_tree(root as u32);
    }
}

fn one(pid: i32, kind: ProcessRefreshKind) -> Option<System> {
    system(Some(&[Pid::from_u32(pid as u32)]), kind)
}

pub fn process_cwd(pid: i32) -> Option<PathBuf> {
    let sys = one(pid, ProcessRefreshKind::nothing().with_cwd(UpdateKind::Always))?;
    sys.process(Pid::from_u32(pid as u32))?.cwd().map(Path::to_path_buf)
}

pub fn process_start(pid: i32) -> Option<SystemTime> {
    let sys = one(pid, ProcessRefreshKind::nothing())?;
    let secs = sys.process(Pid::from_u32(pid as u32))?.start_time();
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
}

pub fn process_cmdline(pid: i32) -> Option<String> {
    let sys = one(pid, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always))?;
    let s = cmdline(sys.process(Pid::from_u32(pid as u32))?.cmd());
    if s.is_empty() { None } else { Some(s) }
}

/// LISTEN 중인 TCP 포트 전체 (pid → 포트들). IPv4·IPv6 테이블을 모두 본다.
pub fn listening_ports() -> HashMap<i32, Vec<u16>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER};
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    /// 테이블을 u32 배열(정렬 4)로 받는다
    fn table(family: u16) -> Option<Vec<u32>> {
        let mut size = 0u32;
        // SAFETY: 크기만 묻는 호출과, 그 크기만큼 잡은 버퍼에 받는 호출
        unsafe {
            GetExtendedTcpTable(std::ptr::null_mut(), &mut size, 0, family as u32, TCP_TABLE_OWNER_PID_LISTENER, 0);
            // 묻는 사이에 늘 수 있어 여유를 둔다
            let mut buf = vec![0u32; size as usize / 4 + 64];
            size = (buf.len() * 4) as u32;
            (GetExtendedTcpTable(buf.as_mut_ptr().cast(), &mut size, 0, family as u32, TCP_TABLE_OWNER_PID_LISTENER, 0) == 0).then_some(buf)
        }
    }
    let mut m: HashMap<i32, Vec<u16>> = HashMap::new();
    let mut add = |pid: u32, port: u32| {
        // 포트는 네트워크 바이트 순서로 아래 16비트에 있다
        let port = u16::from_be(port as u16);
        let v = m.entry(pid as i32).or_default();
        if !v.contains(&port) {
            v.push(port);
        }
    };
    // SAFETY: 버퍼는 OS가 채운 테이블이고, 행 수(dwNumEntries)만큼만 읽는다
    unsafe {
        if let Some(buf) = table(AF_INET) {
            let t = buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
            let rows = std::ptr::addr_of!((*t).table) as *const MIB_TCPROW_OWNER_PID;
            for i in 0..(*t).dwNumEntries as usize {
                let r = &*rows.add(i);
                add(r.dwOwningPid, r.dwLocalPort);
            }
        }
        if let Some(buf) = table(AF_INET6) {
            let t = buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID;
            let rows = std::ptr::addr_of!((*t).table) as *const MIB_TCP6ROW_OWNER_PID;
            for i in 0..(*t).dwNumEntries as usize {
                let r = &*rows.add(i);
                add(r.dwOwningPid, r.dwLocalPort);
            }
        }
    }
    m
}

// ---------------- 파일 ----------------

/// 심볼릭 링크는 개발자 모드나 관리자 권한이 있어야 만들 수 있다 → 안 되면 폴더는 junction, 파일은 하드 링크, 그것도 안 되면 복사
pub fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    let is_dir = target.is_dir();
    let made = if is_dir { std::os::windows::fs::symlink_dir(target, link) } else { std::os::windows::fs::symlink_file(target, link) };
    if made.is_ok() {
        return Ok(());
    }
    if is_dir {
        let out = Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(native_path(&link.to_string_lossy())).arg(native_path(&target.to_string_lossy())).stdin(Stdio::null()).output()?;
        return if out.status.success() { Ok(()) } else { Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string())) };
    }
    std::fs::hard_link(target, link).or_else(|_| std::fs::copy(target, link).map(|_| ()))
}

/// git은 Windows에서 심볼릭 링크를 "가리키는 곳이 적힌 글 파일"로 꺼낸다(core.symlinks=false) → 같은 꼴로 되살린다
pub fn restore_symlink(target: &[u8], link: &Path) -> std::io::Result<()> {
    std::fs::write(link, target)
}

/// 실행 권한 비트가 없다
pub fn make_executable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// 이름의 대소문자만 다른가 (NTFS는 대소문자를 무시한다)
pub fn same_file(a: &Path, b: &Path) -> bool {
    path_str(a).to_lowercase() == path_str(b).to_lowercase()
}

/// 옮겨 넣는 휴지통 폴더가 없다 → recycle을 쓴다
pub fn trash_dir() -> Option<PathBuf> {
    None
}

/// 휴지통으로 보낸다 (확인 창·진행 창 없이)
pub fn recycle(path: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW};
    // 전체 경로를 `\`로, 0 두 개로 끝낸다
    let from: Vec<u16> = native_path(&path_str(path)).as_os_str().encode_wide().chain([0, 0]).collect();
    // SAFETY: 구조체를 0으로 채운 뒤 필요한 칸만 넣는다. from은 호출이 끝날 때까지 살아 있다.
    let (code, aborted) = unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16;
        (SHFileOperationW(&mut op), op.fAnyOperationsAborted != 0)
    };
    if code == 0 && !aborted { Ok(()) } else { Err(std::io::Error::other(format!("cannot move to the recycle bin (code {code})"))) }
}

// ---------------- 그 밖 ----------------

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Windows 알림 (토스트). 설치한 앱의 시작 메뉴 바로 가기가 있어야 보인다. 글은 환경 변수로 넘겨 인용 문제를 피한다.
pub fn os_notify(title: &str, subtitle: &str, sound: &str) {
    let audio = if sound.is_empty() { "<audio silent=\"true\"/>" } else { "" };
    let toast = format!("<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual>{audio}</toast>", xml(title), xml(subtitle));
    let script = "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null; \
$x = New-Object Windows.Data.Xml.Dom.XmlDocument; $x.LoadXml($env:HFC_TOAST); \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('com.hubinsoft.hubinflowcode').Show([Windows.UI.Notifications.ToastNotification]::new($x))";
    // WinRT 형식은 Windows PowerShell(5.1)에서만 이렇게 불러올 수 있다
    let _ = Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script])
        .env("HFC_TOAST", toast)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

pub fn open_url(url: &str) {
    let _ = Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
}

/// certutil 출력에서 16진수 64자인 줄을 찾는다
pub fn sha256_hex(file: &Path) -> Option<String> {
    let o = Command::new("certutil").arg("-hashfile").arg(file).arg("SHA256").stdin(Stdio::null()).output().ok()?;
    String::from_utf8_lossy(&o.stdout).lines().map(|l| l.replace(' ', "").trim().to_lowercase()).find(|l| l.len() == 64 && l.chars().all(|c| c.is_ascii_hexdigit()))
}

/// zip에서 `dir/` 아래만 dest에 푼다 (Windows 10부터 들어 있는 tar는 zip을 푼다)
pub fn unzip_dir(zip: &Path, dir: &str, dest: &Path) -> std::io::Result<std::process::Output> {
    let tar = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32").join("tar.exe")).filter(|p| p.is_file()).unwrap_or_else(|| "tar".into());
    Command::new(tar).arg("-xf").arg(zip).arg("-C").arg(dest).arg(format!("{dir}/*")).stdin(Stdio::null()).output()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_use_forward_slashes_without_verbatim_prefix() {
        assert_eq!(path_str(Path::new(r"\\?\C:\Users\me\proj")), "C:/Users/me/proj");
        assert_eq!(path_str(Path::new(r"\\?\UNC\server\share\x")), "//server/share/x");
        assert_eq!(path_str(Path::new(r"C:/a\b")), "C:/a/b");
        assert_eq!(native_path("C:/a/b"), PathBuf::from(r"C:\a\b"));
        let tmp = canonicalize(&std::env::temp_dir()).unwrap();
        assert!(!tmp.to_string_lossy().contains('\\') && tmp.is_dir(), "{tmp:?}");
    }

    #[test]
    fn command_lines_look_like_unix_ones() {
        let os = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(cmdline(&os(&[r"C:\Users\me\.local\bin\claude.exe", "--resume", "abc"])), "claude --resume abc");
        assert_eq!(cmdline(&os(&[r"C:\Program Files\nodejs\node.exe", r"C:\npm\node_modules\@openai\codex\bin\codex.js", "exec"])), "node codex exec");
        assert_eq!(cmdline(&os(&["node.exe", "--inspect", r"C:\x\server.js"])), r"node --inspect C:\x\server.js");
        assert_eq!(cmdline(&[]), "");
    }

    #[test]
    fn quotes_arguments_like_command_line_to_argv() {
        assert_eq!(quote_arg("open"), "open");
        assert_eq!(quote_arg(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_arg(""), r#""""#);
    }

    #[test]
    fn finds_programs_and_quotes_for_powershell() {
        let path = std::env::var("PATH").unwrap();
        let cmd = which("cmd", &path).unwrap();
        assert!(cmd.to_string_lossy().to_lowercase().ends_with("cmd.exe"));
        assert!(which("no-such-program-hfc", &path).is_none());
        // 실행 파일은 셸 없이, 없는 이름은 PowerShell로
        assert_eq!(command_argv(&["cmd".into(), "/c".into(), "echo hi".into()])[1..], ["/c".to_string(), "echo hi".to_string()]);
        let via = command_argv(&["no-such-program-hfc".into(), "it's".into()]);
        assert_eq!(via.last().unwrap(), "& 'no-such-program-hfc' 'it''s'");
        assert_eq!(claude_hook_command(r"C:\a b\hfc.exe")["command"], r"& 'C:\a b\hfc.exe' hook claude");
    }

    #[test]
    fn sees_this_process_and_its_ports() {
        let me = std::process::id() as i32;
        let procs = snapshot();
        assert!(procs.iter().any(|p| p.pid == me), "self not in snapshot of {}", procs.len());
        assert!(process_cmdline(me).is_some());
        assert_eq!(canonicalize(&process_cwd(me).unwrap()).unwrap(), canonicalize(&std::env::current_dir().unwrap()).unwrap());
        assert!(process_start(me).unwrap() <= SystemTime::now());
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(listening_ports().get(&me).is_some_and(|v| v.contains(&port)), "port {port} not found");
    }

    #[test]
    fn links_hashes_and_recycles() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("dir")).unwrap();
        std::fs::write(d.path().join("dir/a.txt"), "abc").unwrap();
        symlink(&d.path().join("dir"), &d.path().join("dirlink")).unwrap();
        assert_eq!(std::fs::read_to_string(d.path().join("dirlink/a.txt")).unwrap(), "abc");
        symlink(&d.path().join("dir/a.txt"), &d.path().join("filelink")).unwrap();
        assert_eq!(std::fs::read_to_string(d.path().join("filelink")).unwrap(), "abc");
        assert_eq!(sha256_hex(&d.path().join("dir/a.txt")).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(same_file(&d.path().join("dir/A.TXT"), &d.path().join("dir/a.txt")));
        std::fs::write(d.path().join("gone.txt"), "x").unwrap();
        recycle(&d.path().join("gone.txt")).unwrap();
        assert!(!d.path().join("gone.txt").exists());
    }
}
