// 셸 안에서 직접 띄운 에이전트(claude)의 대화 ID 찾기 — 데몬이 꺼졌다 켜져도 그 대화를 재개할 수 있게
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// 명령줄의 `--resume <id>` · `-r <id>` · `--session-id <id>`
pub fn session_from_cmdline(cmdline: &str) -> Option<String> {
    let words: Vec<&str> = cmdline.split_whitespace().collect();
    words.windows(2).find_map(|w| match w[0] {
        "--resume" | "-r" | "--session-id" if !w[1].starts_with('-') => Some(w[1].to_string()),
        _ => None,
    })
}

/// Claude Code가 대화 기록을 두는 곳: ~/.claude/projects/<cwd의 영숫자 외 문자를 '-'로>
pub fn claude_project_dir(home: &Path, cwd: &Path) -> PathBuf {
    let slug: String = cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    home.join(".claude").join("projects").join(slug)
}

/// since 이후에 고쳐진 대화 기록(*.jsonl) 중 가장 최근 것의 ID. 다른 세션이 이미 쓰는 ID는 뺀다.
pub fn latest_transcript(dir: &Path, since: SystemTime, exclude: &HashSet<String>) -> Option<String> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension()? != "jsonl" {
                return None;
            }
            let id = p.file_stem()?.to_string_lossy().into_owned();
            let m = e.metadata().ok()?.modified().ok()?;
            (m >= since && !exclude.contains(&id)).then_some((m, id))
        })
        .max_by_key(|(m, _)| *m)
        .map(|(_, id)| id)
}

/// 프로세스의 현재 디렉터리
pub fn process_cwd(pid: i32) -> Option<PathBuf> {
    crate::platform::process_cwd(pid)
}

/// `ps -o etime` ([[dd-]hh:]mm:ss) → 경과 시간
pub fn parse_etime(s: &str) -> Option<Duration> {
    let s = s.trim();
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, s),
    };
    let parts: Vec<u64> = rest.split(':').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let secs = match parts.as_slice() {
        [m, s] => m * 60 + s,
        [h, m, s] => h * 3600 + m * 60 + s,
        _ => return None,
    };
    Some(Duration::from_secs(days * 86400 + secs))
}

pub fn process_start(pid: i32) -> Option<SystemTime> {
    crate::platform::process_start(pid)
}

/// 셸 안 claude 프로세스의 대화 ID: 그 프로세스가 시작된 뒤 고쳐진 가장 최근 대화 기록 → 없으면 명령줄의 ID.
pub fn discover_claude_session(pid: i32, cmdline: &str, exclude: &HashSet<String>) -> Option<String> {
    let from_files = (|| {
        let home = crate::platform::home()?;
        let cwd = process_cwd(pid)?;
        // 시각 오차(etime은 초 단위) 여유
        let since = process_start(pid)?.checked_sub(Duration::from_secs(2))?;
        latest_transcript(&claude_project_dir(&home, &cwd), since, exclude)
    })();
    from_files.or_else(|| session_from_cmdline(cmdline).filter(|id| !exclude.contains(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmdline_session_ids() {
        assert_eq!(session_from_cmdline("claude --resume abc-1").as_deref(), Some("abc-1"));
        assert_eq!(session_from_cmdline("/usr/bin/claude -r x --verbose").as_deref(), Some("x"));
        assert_eq!(session_from_cmdline("claude --session-id 1234").as_deref(), Some("1234"));
        assert_eq!(session_from_cmdline("claude --resume --verbose"), None);
        assert_eq!(session_from_cmdline("claude"), None);
    }

    #[test]
    fn project_dir_slug_matches_claude_code() {
        let d = claude_project_dir(Path::new("/h"), Path::new("/Users/me/Project/My_SiteCms"));
        assert_eq!(d, Path::new("/h/.claude/projects/-Users-me-Project-My-SiteCms"));
    }

    #[test]
    fn etime_formats() {
        assert_eq!(parse_etime("04:48"), Some(Duration::from_secs(288)));
        assert_eq!(parse_etime(" 01:02:03\n"), Some(Duration::from_secs(3723)));
        assert_eq!(parse_etime("2-00:00:01"), Some(Duration::from_secs(172801)));
        assert_eq!(parse_etime("x"), None);
    }

    #[test]
    fn latest_transcript_after_start_excluding_claimed() {
        let d = tempfile::tempdir().unwrap();
        let w = |n: &str| std::fs::write(d.path().join(n), "{}\n").unwrap();
        w("old.jsonl");
        std::thread::sleep(Duration::from_millis(1100));
        let start = SystemTime::now();
        std::thread::sleep(Duration::from_millis(50));
        w("a.jsonl");
        std::thread::sleep(Duration::from_millis(50));
        w("b.jsonl");
        w("notes.txt");
        assert_eq!(latest_transcript(d.path(), start, &HashSet::new()).as_deref(), Some("b"));
        let claimed: HashSet<String> = ["b".to_string()].into();
        assert_eq!(latest_transcript(d.path(), start, &claimed).as_deref(), Some("a"), "b belongs to another session");
        assert_eq!(latest_transcript(d.path(), SystemTime::now() + Duration::from_secs(60), &HashSet::new()), None);
        assert_eq!(latest_transcript(&d.path().join("nope"), start, &HashSet::new()), None);
    }
}
