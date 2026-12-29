// 파일 서비스: 읽기·쓰기(etag 충돌 감지), 목록, 휴지통 삭제, 빠른 열기 색인, 전체 검색, 변경 감시
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, UNIX_EPOCH};

use grep_matcher::Matcher as _;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{SearcherBuilder, sinks::UTF8};
use hfc_proto::rpc::RpcError;
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use serde::{Deserialize, Serialize};

const MAX_READ: u64 = 20 * 1024 * 1024;

fn io_err(e: std::io::Error) -> RpcError {
    let code = if e.kind() == std::io::ErrorKind::NotFound { RpcError::NOT_FOUND } else { RpcError::INTERNAL };
    RpcError::new(code, e.to_string())
}

fn abs(p: &str) -> Result<PathBuf, RpcError> {
    let pb = PathBuf::from(p);
    if !pb.is_absolute() {
        return Err(RpcError::new(RpcError::INVALID_PARAMS, format!("path must be absolute: {p}")));
    }
    Ok(pb)
}

pub fn etag(meta: &std::fs::Metadata) -> String {
    let m = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{m:x}-{:x}", meta.len())
}

#[derive(Debug, Serialize)]
pub struct ReadResult {
    pub content: Option<String>,
    pub binary: bool,
    pub too_large: bool,
    pub etag: String,
    pub size: u64,
}

pub fn read(path: &str) -> Result<ReadResult, RpcError> {
    let p = abs(path)?;
    let meta = std::fs::metadata(&p).map_err(io_err)?;
    if meta.is_dir() {
        return Err(RpcError::new(RpcError::INVALID_PARAMS, "is a directory"));
    }
    let tag = etag(&meta);
    if meta.len() > MAX_READ {
        return Ok(ReadResult { content: None, binary: false, too_large: true, etag: tag, size: meta.len() });
    }
    let bytes = std::fs::read(&p).map_err(io_err)?;
    let sniff = &bytes[..bytes.len().min(8192)];
    if sniff.contains(&0) {
        return Ok(ReadResult { content: None, binary: true, too_large: false, etag: tag, size: meta.len() });
    }
    match String::from_utf8(bytes) {
        Ok(s) => Ok(ReadResult { content: Some(s), binary: false, too_large: false, etag: tag, size: meta.len() }),
        Err(e) => {
            // UTF-8이 아니면 손실 변환 (편집 시 인코딩 경고는 클라이언트가 띄운다)
            let s = String::from_utf8_lossy(e.as_bytes()).into_owned();
            Ok(ReadResult { content: Some(s), binary: false, too_large: false, etag: tag, size: meta.len() })
        }
    }
}

/// 파일을 쓴다. if_etag가 있고 디스크의 etag와 다르면 CONFLICT (에이전트가 그사이 고친 경우).
pub fn write(path: &str, content: &str, if_etag: Option<&str>) -> Result<String, RpcError> {
    let p = abs(path)?;
    let existing = std::fs::metadata(&p).ok();
    if let (Some(want), Some(meta)) = (if_etag, &existing) {
        let cur = etag(meta);
        if cur != want {
            let mut e = RpcError::new(RpcError::CONFLICT, "file changed on disk");
            e.data = Some(serde_json::json!({ "etag": cur }));
            return Err(e);
        }
    }
    // 같은 디렉터리의 임시 파일에 쓰고 rename (원자적 교체). 권한은 원본을 따른다.
    let dir = p.parent().ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "no parent"))?;
    std::fs::create_dir_all(dir).map_err(io_err)?;
    // 호출마다 다른 임시 이름: 같은 파일을 동시에 저장해도 서로의 임시 파일을 덮지 않는다.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!(".{}.hfc-{}-{seq}.tmp", p.file_name().unwrap().to_string_lossy(), std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp).map_err(io_err)?;
        f.write_all(content.as_bytes()).map_err(io_err)?;
        f.sync_all().map_err(io_err)?;
    }
    if let Some(meta) = &existing {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, &p).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        io_err(e)
    })?;
    Ok(etag(&std::fs::metadata(&p).map_err(io_err)?))
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    /// .gitignore로 무시되는 항목 (탐색기에서 흐리게)
    pub ignored: bool,
}

pub fn list(dir: &str) -> Result<Vec<Entry>, RpcError> {
    let d = abs(dir)?;
    // ignore 워커가 돌려주는 것 = 무시되지 않은 항목
    let mut visible = std::collections::HashSet::new();
    for e in WalkBuilder::new(&d).max_depth(Some(1)).hidden(false).git_ignore(true).git_exclude(true).parents(true).build().flatten() {
        visible.insert(e.path().to_path_buf());
    }
    let mut out = Vec::new();
    for e in std::fs::read_dir(&d).map_err(io_err)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".git" || name == ".DS_Store" {
            continue;
        }
        let path = e.path();
        let is_dir = std::fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false);
        out.push(Entry { ignored: !visible.contains(&path), path: crate::platform::path_str(&path), name, is_dir });
    }
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(out)
}

pub fn create(path: &str, is_dir: bool) -> Result<(), RpcError> {
    let p = abs(path)?;
    if p.exists() {
        return Err(RpcError::new(RpcError::CONFLICT, "already exists"));
    }
    if is_dir {
        std::fs::create_dir_all(&p).map_err(io_err)
    } else {
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(io_err)?;
        }
        std::fs::File::create(&p).map(|_| ()).map_err(io_err)
    }
}

pub fn rename(from: &str, to: &str) -> Result<(), RpcError> {
    let (f, t) = (abs(from)?, abs(to)?);
    // 대소문자만 바꾸는 경우(대소문자 무시 볼륨에서 같은 파일)는 허용한다
    let same_file = crate::platform::same_file;
    if std::fs::symlink_metadata(&t).is_ok() && !same_file(&f, &t) {
        return Err(RpcError::new(RpcError::CONFLICT, "target exists"));
    }
    std::fs::rename(f, t).map_err(io_err)
}

/// `from`을 `to_dir` 안으로 복사한다 (폴더는 재귀, 심볼릭 링크는 링크로). 같은 이름이 있으면
/// VS Code처럼 "이름 copy.확장자", "이름 copy 2.확장자"로 짓는다. 새 경로를 돌려준다.
pub fn copy_into(from: &str, to_dir: &str) -> Result<String, RpcError> {
    let (src, dir) = (abs(from)?, abs(to_dir)?);
    let meta = std::fs::symlink_metadata(&src).map_err(io_err)?;
    if !dir.is_dir() {
        return Err(RpcError::new(RpcError::INVALID_PARAMS, "target is not a folder"));
    }
    // 실제 경로로 비교한다 (심볼릭 링크 폴더를 거쳐 자기 안으로 복사하면 끝없이 재귀한다)
    if meta.is_dir() {
        let (csrc, cdir) = (std::fs::canonicalize(&src).map_err(io_err)?, std::fs::canonicalize(&dir).map_err(io_err)?);
        if cdir.starts_with(&csrc) {
            return Err(RpcError::new(RpcError::CONFLICT, "cannot copy a folder into itself"));
        }
    }
    let name = src.file_name().ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "no file name"))?.to_string_lossy().into_owned();
    let dest = free_copy_name(&dir, &name, meta.is_dir());
    if let Err(e) = copy_rec(&src, &dest) {
        // 반쯤 만든 사본을 남기지 않는다
        if std::fs::symlink_metadata(&dest).map(|m| m.is_dir()).unwrap_or(false) {
            let _ = std::fs::remove_dir_all(&dest);
        } else {
            let _ = std::fs::remove_file(&dest);
        }
        return Err(io_err(e));
    }
    Ok(crate::platform::path_str(&dest))
}

/// VS Code와 같은 사본 이름: "a.txt" → "a copy.txt" → "a copy 2.txt" …, "a copy.txt"를 다시 복사하면 "a copy 2.txt"
fn free_copy_name(dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    let first = dir.join(name);
    if std::fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    // 이미 "… copy" / "… copy N"이면 그 번호부터 잇는다
    let (base, mut n) = if let Some(b) = stem.strip_suffix(" copy") {
        (b, 2)
    } else if let Some((b, num)) = stem.rsplit_once(" copy ").and_then(|(b, num)| num.parse::<u32>().ok().map(|n| (b, n + 1))) {
        (b, num)
    } else {
        (stem, 1)
    };
    loop {
        let cand = dir.join(if n == 1 { format!("{base} copy{ext}") } else { format!("{base} copy {n}{ext}") });
        if std::fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
        n += 1;
    }
}

fn copy_rec(src: &Path, dest: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        crate::platform::symlink(&std::fs::read_link(src)?, dest)
    } else if ft.is_dir() {
        std::fs::create_dir(dest)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_rec(&e.path(), &dest.join(e.file_name()))?;
        }
        Ok(())
    } else if ft.is_file() {
        std::fs::copy(src, dest).map(|_| ())
    } else {
        // FIFO·소켓·장치 파일은 열면 멈추거나 의미가 없다
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, format!("cannot copy special file {}", src.display())))
    }
}

/// 휴지통으로 옮긴다 (macOS ~/.Trash, 그 외 ~/.local/share/Trash/files).
pub fn trash(path: &str) -> Result<String, RpcError> {
    let p = abs(path)?;
    if !p.exists() {
        return Err(RpcError::new(RpcError::NOT_FOUND, "no such path"));
    }
    // HFC_TRASH_DIR: 자가 테스트가 사용자 휴지통을 더럽히지 않도록 다른 곳으로 보낸다
    let bin = match std::env::var_os("HFC_TRASH_DIR").map(PathBuf::from).or_else(crate::platform::trash_dir) {
        Some(d) => d,
        // 휴지통이 폴더가 아닌 OS(Windows): 어디로 갔는지는 알 수 없다
        None => return crate::platform::recycle(&p).map(|()| String::new()).map_err(io_err),
    };
    std::fs::create_dir_all(&bin).map_err(io_err)?;
    let name = p.file_name().unwrap().to_string_lossy().into_owned();
    let mut dest = bin.join(&name);
    let mut n = 1;
    while dest.exists() {
        dest = bin.join(format!("{name} {n}"));
        n += 1;
    }
    if std::fs::rename(&p, &dest).is_err() {
        // 다른 볼륨이면 복사 후 삭제 대신 그냥 삭제를 거부한다 (데이터 보호)
        return Err(RpcError::new(RpcError::INTERNAL, "cannot move to trash (different volume)"));
    }
    Ok(crate::platform::path_str(&dest))
}

// ---------------- 빠른 열기 색인 ----------------

#[allow(dead_code)]
struct Index {
    files: std::sync::Arc<Vec<String>>,
    built: Instant,
    stale: bool,
}

#[derive(Default)]
pub struct FileIndex {
    map: Mutex<HashMap<PathBuf, Index>>,
}

fn walk_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in WalkBuilder::new(root).hidden(false).git_ignore(true).filter_entry(|e| e.file_name() != ".git").build().flatten() {
        if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            if let Ok(rel) = e.path().strip_prefix(root) {
                out.push(crate::platform::path_str(rel));
            }
        }
    }
    out
}

impl FileIndex {
    /// 변경이 생겼음을 표시한다. 색인이 있으면 true (호출자가 백그라운드로 rebuild한다).
    pub fn invalidate(&self, root: &Path) -> bool {
        match self.map.lock().unwrap().get_mut(root) {
            Some(i) => {
                i.stale = true;
                true
            }
            None => false,
        }
    }

    /// 색인을 다시 만든다 (블로킹 — 백그라운드에서 부른다).
    pub fn rebuild(&self, root: &Path) {
        let files = std::sync::Arc::new(walk_files(root));
        self.map.lock().unwrap().insert(root.to_path_buf(), Index { files, built: Instant::now(), stale: false });
    }

    /// 색인이 있으면 (오래됐어도) 그것을 쓰고, 없을 때만 동기로 만든다.
    /// 변경으로 인한 재색인은 fs 이벤트 루프가 백그라운드에서 한다.
    fn files(&self, root: &Path) -> std::sync::Arc<Vec<String>> {
        if let Some(i) = self.map.lock().unwrap().get(root) {
            return i.files.clone();
        }
        self.rebuild(root);
        self.map.lock().unwrap().get(root).map(|i| i.files.clone()).unwrap_or_default()
    }

    /// 퍼지 파일 찾기. 빈 질의면 앞쪽 파일들.
    pub fn find(&self, root: &Path, query: &str, limit: usize) -> Vec<String> {
        let files = self.files(root);
        if query.trim().is_empty() {
            return files.iter().take(limit).cloned().collect();
        }
        let pat = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
        // 코어 수만큼 나눠서 점수를 매긴다 (10만 파일 100ms 목표)
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
        let chunk = files.len().div_ceil(threads).max(1);
        let mut scored: Vec<(u32, &String)> = std::thread::scope(|sc| {
            let handles: Vec<_> = files
                .chunks(chunk)
                .map(|part| {
                    let pat = &pat;
                    sc.spawn(move || {
                        let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
                        let mut buf = Vec::new();
                        part.iter().filter_map(|f| pat.score(Utf32Str::new(f, &mut buf), &mut matcher).map(|s| (s, f))).collect::<Vec<_>>()
                    })
                })
                .collect();
            handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));
        scored.into_iter().take(limit).map(|(_, f)| f.clone()).collect()
    }
}

// ---------------- 전체 검색 ----------------

#[derive(Debug, Deserialize)]
pub struct SearchParams {
    pub root: String,
    pub pattern: String,
    #[serde(default)]
    pub regex: bool,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub whole_word: bool,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default = "default_max")]
    pub max_results: usize,
}

fn default_max() -> usize {
    2000
}

#[derive(Debug, Serialize)]
pub struct SearchMatch {
    pub line: u64,
    pub text: String,
    /// 줄 안의 일치 범위 [start, end) (UTF-16 오프셋 — Monaco 열과 맞춘다)
    pub ranges: Vec<(usize, usize)>,
}

#[derive(Debug, Serialize)]
pub struct SearchFile {
    pub path: String,
    pub matches: Vec<SearchMatch>,
}

#[derive(Debug, Serialize)]
pub struct SearchResult {
    pub files: Vec<SearchFile>,
    pub total: usize,
    pub truncated: bool,
}

fn utf16_col(s: &str, byte: usize) -> usize {
    s[..byte.min(s.len())].encode_utf16().count()
}

pub fn search(p: SearchParams) -> Result<SearchResult, RpcError> {
    let root = abs(&p.root)?;
    if p.pattern.is_empty() {
        return Ok(SearchResult { files: vec![], total: 0, truncated: false });
    }
    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(!p.case_sensitive)
        .word(p.whole_word)
        .fixed_strings(!p.regex)
        .build(&p.pattern)
        .map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, e.to_string()))?;
    let mut ob = OverrideBuilder::new(&root);
    for g in &p.include {
        ob.add(g).map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, e.to_string()))?;
    }
    for g in &p.exclude {
        ob.add(&format!("!{g}")).map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, e.to_string()))?;
    }
    let overrides = ob.build().map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, e.to_string()))?;
    let mut searcher = SearcherBuilder::new().line_number(true).build();
    let mut files = Vec::new();
    let mut total = 0;
    let mut truncated = false;
    for e in WalkBuilder::new(&root).hidden(false).git_ignore(true).overrides(overrides).filter_entry(|e| e.file_name() != ".git").build().flatten() {
        if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let mut matches = Vec::new();
        let _ = searcher.search_path(
            &matcher,
            e.path(),
            UTF8(|ln, line| {
                let text = line.trim_end_matches(['\n', '\r']).to_string();
                let mut ranges = Vec::new();
                let _ = matcher.find_iter(text.as_bytes(), |m| {
                    ranges.push((utf16_col(&text, m.start()), utf16_col(&text, m.end())));
                    true
                });
                // 너무 긴 줄은 잘라서 보낸다
                let text = if text.chars().count() > 500 { text.chars().take(500).collect() } else { text };
                matches.push(SearchMatch { line: ln, text, ranges });
                Ok(true)
            }),
        );
        if !matches.is_empty() {
            total += matches.len();
            let rel = crate::platform::path_str(e.path().strip_prefix(&root).unwrap_or(e.path()));
            files.push(SearchFile { path: rel, matches });
            if total >= p.max_results {
                truncated = true;
                break;
            }
        }
    }
    Ok(SearchResult { files, total, truncated })
}

// ---------------- 변경 감시 ----------------

/// 루트별 감시자. 이벤트는 (루트, 바뀐 경로들)로 묶어 콜백에 넘긴다.
pub struct Watchers {
    map: Mutex<HashMap<PathBuf, notify::RecommendedWatcher>>,
}

impl Default for Watchers {
    fn default() -> Self {
        Watchers { map: Mutex::new(HashMap::new()) }
    }
}

impl Watchers {
    pub fn watch(&self, root: &Path, tx: tokio::sync::mpsc::UnboundedSender<(PathBuf, PathBuf)>) -> Result<(), RpcError> {
        use notify::Watcher;
        let mut map = self.map.lock().unwrap();
        if map.contains_key(root) {
            return Ok(());
        }
        let r = root.to_path_buf();
        let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                for p in ev.paths {
                    if p.components().any(|c| c.as_os_str() == ".git") {
                        continue;
                    }
                    let _ = tx.send((r.clone(), p));
                }
            }
        })
        .map_err(|e| RpcError::new(RpcError::INTERNAL, e.to_string()))?;
        w.watch(root, notify::RecursiveMode::Recursive).map_err(|e| RpcError::new(RpcError::INTERNAL, e.to_string()))?;
        map.insert(root.to_path_buf(), w);
        Ok(())
    }

    pub fn unwatch(&self, root: &Path) {
        self.map.lock().unwrap().remove(root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn write_conflict_and_atomic() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.txt");
        let path = f.to_string_lossy().into_owned();
        let e1 = write(&path, "한글 1\n", None).unwrap();
        let r = read(&path).unwrap();
        assert_eq!(r.content.as_deref(), Some("한글 1\n"));
        assert_eq!(r.etag, e1);
        std::thread::sleep(Duration::from_millis(20));
        // 다른 프로세스(에이전트)가 고침
        std::fs::write(&f, "agent edit\n").unwrap();
        let err = write(&path, "my edit\n", Some(&e1)).unwrap_err();
        assert_eq!(err.code, RpcError::CONFLICT);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "agent edit\n");
        // 강제 저장
        write(&path, "my edit\n", None).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "my edit\n");
    }

    #[test]
    fn concurrent_writes_do_not_mix() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("c.txt").to_string_lossy().into_owned();
        let contents: Vec<String> = (0..16).map(|i| format!("{i}:").repeat(20_000 - i * 1000)).collect();
        for _ in 0..5 {
            std::thread::scope(|sc| {
                for c in &contents {
                    let path = &path;
                    sc.spawn(move || write(path, c, None).unwrap());
                }
            });
            let got = std::fs::read_to_string(&path).unwrap();
            assert!(contents.contains(&got), "file holds mixed content ({} bytes)", got.len());
        }
        // 임시 파일이 남지 않는다
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn binary_detection() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("b.bin");
        std::fs::write(&f, [0u8, 1, 2, 3]).unwrap();
        assert!(read(&f.to_string_lossy()).unwrap().binary);
    }

    #[test]
    fn list_find_search() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::process::Command::new("git").arg("init").arg("-q").arg(root).status().unwrap();
        std::fs::create_dir_all(root.join("src/auth")).unwrap();
        std::fs::write(root.join("src/auth/login.rs"), "fn login() {\n    let token = \"한글 토큰\";\n}\n").unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() { login(); }\n").unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(root.join("target/junk.rs"), "fn login() {}\n").unwrap();

        let entries = list(&root.to_string_lossy()).unwrap();
        let names: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.is_dir, e.ignored)).collect();
        assert!(names.contains(&("src", true, false)));
        assert!(names.contains(&("target", true, true)));

        let idx = FileIndex::default();
        let found = idx.find(root, "lgn", 10);
        assert_eq!(found.first().map(String::as_str), Some("src/auth/login.rs"));
        assert!(!idx.find(root, "junk", 10).iter().any(|f| f.contains("target")));

        let r = search(SearchParams {
            root: root.to_string_lossy().into_owned(),
            pattern: "login".into(),
            regex: false,
            case_sensitive: false,
            whole_word: false,
            include: vec![],
            exclude: vec![],
            max_results: 100,
        })
        .unwrap();
        assert_eq!(r.files.len(), 2, "gitignored target/ excluded");
        let r = search(SearchParams {
            root: root.to_string_lossy().into_owned(),
            pattern: "토큰".into(),
            regex: false,
            case_sensitive: true,
            whole_word: false,
            include: vec!["*.rs".into()],
            exclude: vec![],
            max_results: 100,
        })
        .unwrap();
        let m = &r.files[0].matches[0];
        assert_eq!(m.line, 2);
        // "    let token = "한글 " 다음 위치 (UTF-16)
        let col = m.text.find("토큰").map(|b| utf16_col(&m.text, b)).unwrap();
        assert_eq!(m.ranges[0], (col, col + 2));
    }
}

#[cfg(test)]
mod watch_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn watcher_reports_new_file() {
        let d = tempfile::Builder::new().prefix("hfcw").tempdir_in(if cfg!(unix) { "/tmp".into() } else { std::env::temp_dir() }).unwrap();
        let root = crate::platform::canonicalize(d.path()).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let w = Watchers::default();
        w.watch(&root, tx).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(root.join("x.txt"), "1").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = vec![];
        while Instant::now() < deadline {
            while let Ok((_, p)) = rx.try_recv() {
                got.push(p);
            }
            if got.iter().any(|p| p.ends_with("x.txt")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(got.iter().any(|p| p.ends_with("x.txt")), "events: {got:?}");
    }
}

#[cfg(all(test, unix))]
mod copy_tests {
    use super::*;

    #[test]
    fn copy_into_names_like_vscode_and_copies_folders() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().canonicalize().unwrap();
        std::fs::write(d.join("a.txt"), "hi").unwrap();
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let c1 = copy_into(&s(&d.join("a.txt")), &s(&d)).unwrap();
        let c2 = copy_into(&s(&d.join("a.txt")), &s(&d)).unwrap();
        assert!(c1.ends_with("/a copy.txt") && c2.ends_with("/a copy 2.txt"), "{c1} {c2}");
        std::fs::create_dir_all(d.join("dir/sub")).unwrap();
        std::fs::write(d.join("dir/sub/x.rs"), "fn x() {}").unwrap();
        std::os::unix::fs::symlink("sub/x.rs", d.join("dir/link")).unwrap();
        std::fs::create_dir(d.join("other")).unwrap();
        let c = copy_into(&s(&d.join("dir")), &s(&d.join("other"))).unwrap();
        assert!(c.ends_with("/other/dir"));
        assert_eq!(std::fs::read_to_string(d.join("other/dir/sub/x.rs")).unwrap(), "fn x() {}");
        assert!(std::fs::symlink_metadata(d.join("other/dir/link")).unwrap().file_type().is_symlink());
        let c = copy_into(&s(&d.join("dir")), &s(&d)).unwrap();
        assert!(c.ends_with("/dir copy"), "{c}");
        assert!(copy_into(&s(&d.join("dir")), &s(&d.join("dir/sub"))).is_err(), "into itself");
        // 심볼릭 링크 폴더를 거쳐 자기 안으로
        std::os::unix::fs::symlink(d.join("dir"), d.join("alias")).unwrap();
        assert!(copy_into(&s(&d.join("dir")), &s(&d.join("alias/sub"))).is_err(), "into itself via symlink");
        // 사본을 다시 복사하면 번호가 이어진다
        let c3 = copy_into(&s(&d.join("a copy.txt")), &s(&d)).unwrap();
        assert!(c3.ends_with("/a copy 3.txt"), "{c3}");
        // 특수 파일은 실패하고 반쯤 만든 사본을 남기지 않는다
        std::fs::create_dir(d.join("withfifo")).unwrap();
        std::fs::write(d.join("withfifo/ok.txt"), "x").unwrap();
        assert!(std::process::Command::new("mkfifo").arg(d.join("withfifo/pipe")).status().unwrap().success());
        assert!(copy_into(&s(&d.join("withfifo")), &s(&d)).is_err());
        assert!(!d.join("withfifo copy").exists(), "partial copy removed");
    }
}

#[cfg(test)]
mod rename_tests {
    #[test]
    fn case_only_rename_allowed_but_other_targets_conflict() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().canonicalize().unwrap();
        std::fs::write(d.join("readme.md"), "x").unwrap();
        std::fs::write(d.join("other.md"), "y").unwrap();
        let s = |n: &str| d.join(n).to_string_lossy().into_owned();
        assert!(super::rename(&s("readme.md"), &s("other.md")).is_err());
        super::rename(&s("readme.md"), &s("README.md")).unwrap();
        assert!(std::fs::read_dir(&d).unwrap().any(|e| e.unwrap().file_name() == "README.md"));
    }
}
