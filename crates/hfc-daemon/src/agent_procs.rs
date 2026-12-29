// 에이전트가 실행한 프로세스(활성 프로세스)와 그 프로세스가 연 TCP 포트를 찾는다
//
// 세션의 프로세스 트리에서 에이전트 프로세스(claude, codex …)를 찾고, 그 바로 아래의 `셸 -c 명령` 자식을
// "에이전트가 실행한 명령"으로 본다 (claude의 Bash 도구, codex의 명령 실행). MCP 서버처럼 셸이 아닌 자식은 뺀다.
// 포트는 그 명령과 하위 프로세스 전체가 LISTEN 중인 TCP 포트다.
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub elapsed_secs: u64,
    pub args: String,
}

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct AgentTask {
    pub session_id: u64,
    pub pid: i32,
    /// 에이전트가 실행한 명령 (셸 래퍼를 벗긴 것)
    pub command: String,
    pub elapsed_secs: u64,
    pub ports: Vec<u16>,
}

/// 너무 짧게 도는 명령(ls, grep …)은 목록이 깜빡이지 않게 뺀다
const MIN_SECS: u64 = 2;

pub fn snapshot() -> Vec<Proc> {
    crate::platform::snapshot()
}

pub fn parse_ps(out: &str) -> Vec<Proc> {
    out.lines()
        .filter_map(|l| {
            // 앞의 세 필드(pid, ppid, etime) 뒤 나머지가 args (공백 그대로)
            let mut rest = l.trim_start();
            let mut f = [""; 3];
            for x in f.iter_mut() {
                let (w, r) = rest.split_once(char::is_whitespace)?;
                *x = w;
                rest = r.trim_start();
            }
            Some(Proc {
                pid: f[0].parse().ok()?,
                ppid: f[1].parse().ok()?,
                elapsed_secs: crate::agent_resume::parse_etime(f[2]).map(|d| d.as_secs()).unwrap_or(0),
                args: rest.trim_end().to_string(),
            })
        })
        .collect()
}

fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// 명령줄이 에이전트 프로세스인가: 실행 파일 이름(또는 node/bun 뒤 스크립트 이름)이 감지 이름과 같거나 '이름-'으로 시작
pub fn is_agent(args: &str, names: &[String]) -> bool {
    let mut words = args.split_whitespace();
    let Some(first) = words.next() else { return false };
    let mut exe = base(first);
    // 인터프리터로 도는 에이전트 (npm 설치 codex: node …/codex, 스크립트: /bin/sh …/claude). 옵션(-lic 등)이 오면 래퍼 셸이다
    if matches!(exe, "node" | "bun" | "deno" | "sh" | "bash" | "zsh" | "python3" | "python") {
        exe = words.next().filter(|w| !w.starts_with('-')).map(base).unwrap_or("");
    }
    let exe = exe.to_lowercase();
    names.iter().any(|n| exe == *n || exe.starts_with(&format!("{n}-")))
}

/// `sh|bash|zsh|dash|fish ... -c 명령` 이면 명령 부분
pub fn shell_command(args: &str) -> Option<String> {
    let mut words = args.split(' ');
    let first = words.next()?;
    if cfg!(windows) && matches!(base(first).to_lowercase().as_str(), "powershell" | "pwsh") {
        return powershell_command(&args[first.len()..]);
    }
    if !matches!(base(first).trim_start_matches('-'), "sh" | "bash" | "zsh" | "dash" | "fish") {
        return None;
    }
    // -c, -lc, -lic … 플래그 다음이 명령 (ps는 인용부호를 벗겨 공백으로 이어 붙여 보여 준다)
    let mut rest = args[first.len()..].trim_start();
    loop {
        let (w, after) = rest.split_once(' ').unwrap_or((rest, ""));
        if w.starts_with('-') && !w.starts_with("--") {
            rest = after.trim_start();
            if w.contains('c') {
                return Some(unwrap_claude(rest));
            }
        } else {
            return None;
        }
    }
}

/// claude Bash 도구는 `source 스냅샷 && … && eval '명령' < /dev/null && pwd -P >| …` 로 감싼다 → 명령만 꺼낸다
/// `powershell … -Command 명령` 이면 명령 부분 (Windows에서 에이전트가 PowerShell로 실행한 명령)
fn powershell_command(rest: &str) -> Option<String> {
    let mut rest = rest.trim_start();
    while rest.starts_with('-') {
        let (flag, after) = rest.split_once(' ').unwrap_or((rest, ""));
        rest = after.trim_start();
        match flag.to_lowercase().as_str() {
            "-command" | "-c" => return Some(rest.trim().to_string()).filter(|c| !c.is_empty()),
            // 값을 받는 옵션은 값까지 건너뛴다
            "-executionpolicy" | "-ep" | "-windowstyle" | "-workingdirectory" | "-wd" => rest = rest.split_once(' ').map_or("", |x| x.1).trim_start(),
            "-file" | "-f" | "-encodedcommand" | "-e" | "-ec" => return None,
            _ => {}
        }
    }
    None
}

fn unwrap_claude(cmd: &str) -> String {
    let Some(i) = cmd.find("eval '") else { return cmd.trim().to_string() };
    let s = &cmd[i + 6..];
    let mut out = String::new();
    let mut rest = s;
    while let Some(j) = rest.find('\'') {
        out.push_str(&rest[..j]);
        if rest[j..].starts_with("'\\''") {
            out.push('\'');
            rest = &rest[j + 4..];
        } else {
            return out.trim().to_string();
        }
    }
    cmd.trim().to_string()
}

fn children(procs: &[Proc]) -> HashMap<i32, Vec<&Proc>> {
    let mut kids: HashMap<i32, Vec<&Proc>> = HashMap::new();
    for p in procs {
        kids.entry(p.ppid).or_default().push(p);
    }
    kids
}

/// pid와 그 하위 프로세스 전체 (pid가 맨 앞)
fn subtree(kids: &HashMap<i32, Vec<&Proc>>, pid: i32) -> Vec<i32> {
    let mut out = vec![pid];
    let mut i = 0;
    while i < out.len() {
        if let Some(ks) = kids.get(&out[i]) {
            out.extend(ks.iter().map(|k| k.pid));
        }
        i += 1;
    }
    out
}

/// 에이전트가 실행한 명령 하나와 그 하위 프로세스의 pid (명령이 맨 앞). 활성 프로세스 목록에 없는 pid면 None — 아무 프로세스나 끝내지 못하게 한다
pub fn task_tree(procs: &[Proc], roots: &[(u64, i32)], names: &[String], pid: i32) -> Option<Vec<i32>> {
    agent_tasks(procs, roots, names, &Default::default()).iter().find(|t| t.pid == pid)?;
    Some(subtree(&children(procs), pid))
}

/// 세션 루트 pid들 아래에서 에이전트가 실행 중인 명령들. listen: pid → LISTEN 포트
pub fn agent_tasks(procs: &[Proc], roots: &[(u64, i32)], names: &[String], listen: &HashMap<i32, Vec<u16>>) -> Vec<AgentTask> {
    let kids = children(procs);
    let subtree = |pid: i32| subtree(&kids, pid);
    let by_pid: HashMap<i32, &Proc> = procs.iter().map(|p| (p.pid, p)).collect();
    let mut tasks = Vec::new();
    for &(sid, root) in roots {
        for pid in subtree(root) {
            let Some(p) = by_pid.get(&pid) else { continue };
            if !is_agent(&p.args, names) {
                continue;
            }
            for c in kids.get(&pid).into_iter().flatten() {
                let Some(command) = shell_command(&c.args) else { continue };
                if c.elapsed_secs < MIN_SECS || command.is_empty() {
                    continue;
                }
                let ports: BTreeSet<u16> = subtree(c.pid).iter().filter_map(|p| listen.get(p)).flatten().copied().collect();
                tasks.push(AgentTask { session_id: sid, pid: c.pid, command, elapsed_secs: c.elapsed_secs, ports: ports.into_iter().collect() });
            }
        }
    }
    tasks
}

/// LISTEN 중인 TCP 포트 전체 (pid → 포트들)
pub fn listening_ports() -> HashMap<i32, Vec<u16>> {
    crate::platform::listening_ports()
}

pub fn parse_lsof(out: &str) -> HashMap<i32, Vec<u16>> {
    let mut m: HashMap<i32, Vec<u16>> = HashMap::new();
    let mut pid = 0;
    for l in out.lines() {
        if let Some(p) = l.strip_prefix('p') {
            pid = p.parse().unwrap_or(0);
        } else if let Some(n) = l.strip_prefix('n') {
            if let Some(port) = n.rsplit(':').next().and_then(|s| s.parse::<u16>().ok()) {
                let v = m.entry(pid).or_default();
                if !v.contains(&port) {
                    v.push(port);
                }
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        vec!["claude".into(), "codex".into()]
    }

    #[test]
    fn unwraps_shell_commands() {
        let claude = "/bin/zsh -c source /Users/me/.claude/shell-snapshots/snapshot-zsh-1.sh 2>/dev/null || true && \\builtin setopt NO_EXTENDED_GLOB 2>/dev/null || true && eval 'npm run dev -- --port 5173 && echo '\\''done'\\''' \\< /dev/null && pwd -P >| /var/folders/x/claude-1-cwd";
        assert_eq!(shell_command(claude).as_deref(), Some("npm run dev -- --port 5173 && echo 'done'"));
        assert_eq!(shell_command("/bin/zsh -lc cargo test --workspace").as_deref(), Some("cargo test --workspace"));
        assert_eq!(shell_command("bash -c sleep 30").as_deref(), Some("sleep 30"));
        assert_eq!(shell_command("/bin/zsh -l"), None);
        assert_eq!(shell_command("node server.js"), None);
    }

    #[test]
    fn detects_agents() {
        assert!(is_agent("claude --resume abc --settings {}", &names()));
        assert!(is_agent("/Users/me/.local/bin/claude", &names()));
        assert!(is_agent("node /opt/homebrew/bin/codex exec", &names()));
        assert!(!is_agent("/bin/zsh -lic claude --resume abc", &names()));
        assert!(is_agent("/bin/sh /tmp/bin/claude", &names()));
        assert!(!is_agent("npm exec @wonderwhy-er/desktop-commander@latest", &names()));
    }

    #[test]
    fn tasks_under_agents_with_ports() {
        let ps = "\
  100     1   10:00 /bin/zsh -lic claude --settings {}
  101   100   10:00 claude --settings {}
  102   101   09:00 npm exec @wonderwhy-er/desktop-commander@latest
  103   101   05:00 /bin/zsh -c source /x.sh && eval 'npm run dev' \\< /dev/null && pwd -P >| /tmp/c
  104   103   05:00 node /repo/node_modules/.bin/vite
  105   104   04:59 esbuild --service
  106   101   00:01 /bin/zsh -c source /x.sh && eval 'ls' \\< /dev/null
  200     1   01:00 /bin/zsh -l
  201   200   00:30 python3 -m http.server 8000
";
        let procs = parse_ps(ps);
        assert_eq!(procs.len(), 9);
        assert_eq!(procs[3].args, "/bin/zsh -c source /x.sh && eval 'npm run dev' \\< /dev/null && pwd -P >| /tmp/c");
        let listen = parse_lsof("p104\nf20\nn*:5173\nf21\nn[::1]:5173\np105\nf3\nn127.0.0.1:24678\np201\nf3\nn*:8000\n");
        let t = agent_tasks(&procs, &[(7, 100), (8, 200)], &names(), &listen);
        // MCP 서버(102)와 1초 된 ls(106), 사람이 셸에서 띄운 서버(201)는 빠진다
        assert_eq!(t, vec![AgentTask { session_id: 7, pid: 103, command: "npm run dev".into(), elapsed_secs: 300, ports: vec![5173, 24678] }]);
        // 끝낼 수 있는 것은 목록에 있는 명령뿐이고, 그 하위 프로세스까지 함께다
        let roots = [(7, 100), (8, 200)];
        assert_eq!(task_tree(&procs, &roots, &names(), 103), Some(vec![103, 104, 105]));
        for other in [101, 102, 104, 106, 201, 999] {
            assert_eq!(task_tree(&procs, &roots, &names(), other), None, "pid {other}");
        }
    }
}
