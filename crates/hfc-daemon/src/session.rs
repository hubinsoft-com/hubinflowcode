// PTY 세션: 프로세스 실행, VT 화면 상태 유지, attach 스냅샷과 출력 브로드캐스트
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use hfc_proto::frame::{Frame, FrameKind};
use hfc_proto::types::{ScreenText, SessionInfo, SessionKind, SpawnParams};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::mpsc;
use tracing::{debug, warn};

const SCROLLBACK: usize = 5000;
/// 쓰기 스레드에 쌓아 둘 수 있는 PTY 입력 바이트 상한 (프로세스가 stdin을 안 읽을 때 메모리 보호).
const INPUT_QUEUE_MAX: usize = 4 * 1024 * 1024;

/// 화면 상태와 attach된 클라이언트를 같은 잠금 아래 둔다.
/// 출력 처리와 attach 스냅샷이 서로 끼어들지 않아 바이트 유실·중복이 없다.
struct TermState {
    parser: vt100::Parser<TitleCb>,
    attached: HashMap<u64, mpsc::Sender<Frame>>,
}

#[derive(Default)]
struct TitleCb {
    title: Option<String>,
    title_changed: bool,
    bell: bool,
}

impl vt100::Callbacks for TitleCb {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title = Some(String::from_utf8_lossy(title).into_owned());
        self.title_changed = true;
    }
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.bell = true;
    }
}

/// 출력이 처리될 때마다 매니저로 보내는 신호.
#[derive(Debug, Clone)]
pub enum SessionSignal {
    Output { session_id: u64 },
    TitleChanged { session_id: u64, title: String },
    Bell { session_id: u64 },
    Exited { session_id: u64, code: i32 },
}

pub struct Session {
    pub id: u64,
    pub name: String,
    pub kind: SessionKind,
    pub profile: Option<String>,
    pub workspace_id: Option<u64>,
    pub argv: Vec<String>,
    pub cwd: String,
    pub pid: Option<u32>,
    pub started: Instant,
    term: Mutex<TermState>,
    /// 프로세스가 끝나면 Windows에서는 비운다 (ConPTY를 닫아야 읽기 스레드가 끝난다)
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    /// PTY 쓰기는 세션별 스레드가 한다 (블로킹 write가 연결 읽기 루프를 멈추지 않게).
    input: std::sync::mpsc::Sender<Vec<u8>>,
    input_queued: Arc<AtomicUsize>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    size: Mutex<(u16, u16)>,
    exit_code: Mutex<Option<i32>>,
    last_output: Mutex<Instant>,
}

impl Session {
    pub fn info(&self) -> SessionInfo {
        let (rows, cols) = *self.size.lock().unwrap();
        SessionInfo {
            id: self.id,
            name: self.name.clone(),
            kind: self.kind,
            profile: self.profile.clone(),
            workspace_id: self.workspace_id,
            argv: self.argv.clone(),
            cwd: self.cwd.clone(),
            pid: self.pid,
            cols,
            rows,
            exit_code: *self.exit_code.lock().unwrap(),
            title: self.term.lock().unwrap().parser.callbacks().title.clone(),
            status: None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.exit_code.lock().unwrap().is_none()
    }

    pub fn exit_code(&self) -> Option<i32> {
        *self.exit_code.lock().unwrap()
    }

    pub fn last_output(&self) -> Instant {
        *self.last_output.lock().unwrap()
    }

    /// ConPTY는 시작할 때 커서 위치를 묻고(ESC[6n) 답이 올 때까지 자식 프로세스를 세워 둔다. 화면이 붙기 전이나 화면 없는 세션도
    /// 돌아야 하므로 데몬이 답하고, 붙어 있는 터미널이 또 답하지 않게 그 질문은 출력에서 뺀다.
    #[cfg(windows)]
    fn answer_cursor_query<'a>(&self, bytes: &'a [u8]) -> std::borrow::Cow<'a, [u8]> {
        const QUERY: &[u8] = b"\x1b[6n";
        let Some(i) = bytes.windows(QUERY.len()).position(|w| w == QUERY) else { return bytes.into() };
        let (row, col) = self.term.lock().unwrap().parser.screen().cursor_position();
        let _ = self.write(format!("\x1b[{};{}R", row + 1, col + 1).as_bytes());
        [&bytes[..i], &bytes[i + QUERY.len()..]].concat().into()
    }

    /// 입력을 쓰기 스레드 큐에 넣는다 (블로킹하지 않음). 한 번의 호출 내용은 다른 입력과 섞이지 않는다.
    pub fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        if !self.is_running() || bytes.is_empty() {
            return Ok(());
        }
        let before = self.input_queued.fetch_add(bytes.len(), Ordering::SeqCst);
        // 큐가 비어 있으면 큰 붙여넣기 하나는 받아 준다. 쌓여 있는데 상한을 넘으면 버린다.
        if before > 0 && before + bytes.len() > INPUT_QUEUE_MAX {
            self.input_queued.fetch_sub(bytes.len(), Ordering::SeqCst);
            return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "pty input queue full"));
        }
        self.input.send(bytes.to_vec()).map_err(|_| {
            self.input_queued.fetch_sub(bytes.len(), Ordering::SeqCst);
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pty writer closed")
        })
    }

    /// 텍스트를 붙여넣기처럼 보낸다. 앱이 브래킷 붙여넣기 모드면 감싼다 (감싸기는 여기서 한 번만).
    pub fn send_text(&self, text: &str, submit: bool) -> std::io::Result<()> {
        let bracketed = self.term.lock().unwrap().parser.screen().bracketed_paste();
        self.write(&paste_bytes(text, bracketed))?;
        if submit {
            // 일부 TUI는 붙여넣기 직후의 Enter를 붙여넣기 일부로 보므로 잠깐 띄운다.
            // 쓰기는 별도 스레드에서 일어나므로, 쉼도 그 스레드에서 붙여넣기를 다 쓴 뒤에 하도록 빈 항목(쉼 표시)을 넣는다.
            self.input.send(Vec::new()).map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pty writer closed"))?;
            self.write(b"\r")?;
        }
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> anyhow::Result<()> {
        let cols = cols.max(2);
        let rows = rows.max(2);
        // size 잠금을 끝까지 쥐어 동시 resize가 PTY·파서·size를 서로 다른 크기로 남기지 않게 한다.
        // 잠금 순서: size → master → term (다른 곳은 이 중 하나만 잡는다).
        let mut size = self.size.lock().unwrap();
        if *size == (rows, cols) {
            return Ok(());
        }
        if let Some(m) = self.master.lock().unwrap().as_ref() {
            m.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })?;
        }
        self.term.lock().unwrap().parser.screen_mut().set_size(nz(rows), nz(cols));
        *size = (rows, cols);
        Ok(())
    }

    /// 현재 화면을 재현하는 ANSI 스냅샷을 보내고 이후 출력을 구독시킨다.
    /// 큐가 차서 스냅샷을 못 넣으면 구독하지 않고 끊김 신호를 보낸다 (클라이언트가 다시 attach한다).
    pub fn attach(&self, client_id: u64, tx: mpsc::Sender<Frame>) {
        let mut term = self.term.lock().unwrap();
        let screen = term.parser.screen();
        let mut snap = String::from("\x1b[0m\x1b[H\x1b[2J");
        if screen.alternate_screen() {
            snap.push_str("\x1b[?1049h\x1b[H\x1b[2J");
        }
        snap.push_str(&screen.state_formatted());
        snap.push_str(&screen.cursor_state_formatted());
        match tx.try_send(Frame::with_id(FrameKind::PtyOut, self.id, snap.as_bytes())) {
            Ok(()) => {
                term.attached.insert(client_id, tx);
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                warn!("client {client_id} queue full on attach to session {}, not attaching", self.id);
                term.attached.remove(&client_id);
                notify_detached(self.id, tx);
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                term.attached.remove(&client_id);
            }
        }
    }

    pub fn detach(&self, client_id: u64) {
        self.term.lock().unwrap().attached.remove(&client_id);
    }

    pub fn attached_count(&self) -> usize {
        self.term.lock().unwrap().attached.len()
    }

    pub fn screen_text(&self) -> ScreenText {
        let term = self.term.lock().unwrap();
        let screen = term.parser.screen();
        let (rows, cols) = screen.size();
        let (cr, cc) = screen.cursor_position();
        ScreenText {
            session_id: self.id,
            rows: rows.get(),
            cols: cols.get(),
            text: screen.contents(),
            cursor_row: cr,
            cursor_col: cc,
        }
    }

    /// 내용의 끝(마지막으로 글자가 있는 줄 또는 커서 줄)에서 위로 n줄의 텍스트 (상태 규칙 판정용).
    /// 화면 맨 아래 기준이면 출력이 적은 화면에서 프롬프트를 놓친다.
    pub fn bottom_lines(&self, n: u16) -> String {
        let term = self.term.lock().unwrap();
        let screen = term.parser.screen();
        let (rows, cols) = screen.size();
        let rows = rows.get();
        let (cursor_row, _) = screen.cursor_position();
        let mut last = cursor_row;
        for (i, line) in screen.rows(0, cols.get()).enumerate() {
            if !line.trim().is_empty() {
                last = last.max(i as u16);
            }
        }
        let end = last.min(rows.saturating_sub(1));
        let start = end.saturating_sub(n.saturating_sub(1));
        screen.contents_between(start, 0, end, cols.get())
    }

    pub fn bracketed_paste(&self) -> bool {
        self.term.lock().unwrap().parser.screen().bracketed_paste()
    }

    /// 포그라운드 프로세스의 pid (셸 안에서 실행 중인 에이전트 감지용).
    pub fn foreground_pid(&self) -> Option<i32> {
        self.master.lock().unwrap().as_deref().and_then(|m| crate::platform::foreground_pid(m, self.pid))
    }

    pub fn kill(&self) {
        // 이미 끝나 회수된 프로세스의 pid는 재사용될 수 있다 — 엉뚱한 프로세스 그룹에 신호를 보내지 않는다.
        if !self.is_running() {
            return;
        }
        if let Some(pid) = self.pid {
            // 세션의 프로세스를 자식까지 끝낸다 (Unix: 프로세스 그룹에 SIGHUP → SIGTERM). 남으면 portable-pty killer로 마무리.
            crate::platform::kill_tree(pid);
        }
        let _ = self.killer.lock().unwrap().kill();
    }

    fn on_output(&self, bytes: &[u8], signals: &mpsc::UnboundedSender<SessionSignal>) {
        *self.last_output.lock().unwrap() = Instant::now();
        let mut term = self.term.lock().unwrap();
        term.parser.process(bytes);
        let cb = term.parser.callbacks_mut();
        let title = if cb.title_changed {
            cb.title_changed = false;
            cb.title.clone()
        } else {
            None
        };
        let bell = std::mem::take(&mut cb.bell);
        let frame = Frame::with_id(FrameKind::PtyOut, self.id, bytes);
        let mut slow = Vec::new();
        term.attached.retain(|cid, tx| match tx.try_send(frame.clone()) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                // 느린 클라이언트: 구독을 끊고 끊김 신호를 보낸다. 클라이언트는 다시 attach해 스냅샷으로 재동기화한다.
                warn!("client {cid} too slow for session {}, detaching", self.id);
                slow.push(tx.clone());
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        });
        drop(term);
        for tx in slow {
            notify_detached(self.id, tx);
        }
        let _ = signals.send(SessionSignal::Output { session_id: self.id });
        if let Some(t) = title {
            let _ = signals.send(SessionSignal::TitleChanged { session_id: self.id, title: t });
        }
        if bell {
            let _ = signals.send(SessionSignal::Bell { session_id: self.id });
        }
    }
}

fn nz(v: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(v.max(1)).unwrap()
}

/// 구독이 끊겼음을 알린다 (빈 PtyOut 프레임). 큐가 찬 상태라 별도 스레드에서 자리가 날 때까지 기다려 보낸다.
/// 연결이 닫히면 blocking_send가 실패하고 스레드도 끝난다.
fn notify_detached(session_id: u64, tx: mpsc::Sender<Frame>) {
    let spawned = std::thread::Builder::new().name(format!("pty-detach-{session_id}")).spawn(move || {
        let _ = tx.blocking_send(Frame::with_id(FrameKind::PtyOut, session_id, &[]));
    });
    if let Err(e) = spawned {
        warn!("cannot notify detach for session {session_id}: {e}");
    }
}

/// send_text가 PTY에 쓸 바이트. 줄바꿈은 CR로 바꾸고 (터미널 붙여넣기와 같은 방식),
/// 브래킷 붙여넣기면 ESC 등 제어 문자를 지워 본문이 `ESC[201~`로 붙여넣기를 일찍 끝내고 키 입력을 끼워 넣지 못하게 한다.
fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    let mut buf = Vec::with_capacity(text.len() + 16);
    if bracketed {
        buf.extend_from_slice(b"\x1b[200~");
        let clean: String = text.chars().filter(|&c| !c.is_control() || c == '\r' || c == '\t').collect();
        buf.extend_from_slice(clean.as_bytes());
        buf.extend_from_slice(b"\x1b[201~");
    } else {
        buf.extend_from_slice(text.as_bytes());
    }
    buf
}

/// 세션 생성·조회를 맡는다.
pub struct SessionManager {
    next_id: AtomicU64,
    sessions: Mutex<HashMap<u64, Arc<Session>>>,
    signals: mpsc::UnboundedSender<SessionSignal>,
    socket_path: String,
}

impl SessionManager {
    pub fn new(socket_path: String, signals: mpsc::UnboundedSender<SessionSignal>) -> Self {
        SessionManager { next_id: AtomicU64::new(1), sessions: Mutex::new(HashMap::new()), signals, socket_path }
    }

    pub fn set_next_id(&self, id: u64) {
        self.next_id.store(id.max(1), Ordering::Relaxed);
    }

    pub fn get(&self, id: u64) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(&id).cloned()
    }

    pub fn list(&self) -> Vec<Arc<Session>> {
        let mut v: Vec<_> = self.sessions.lock().unwrap().values().cloned().collect();
        v.sort_by_key(|s| s.id);
        v
    }

    pub fn remove(&self, id: u64) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().remove(&id)
    }

    pub fn count(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }

    pub fn detach_client(&self, client_id: u64) {
        for s in self.list() {
            s.detach(client_id);
        }
    }

    pub fn spawn(&self, p: SpawnParams) -> anyhow::Result<Arc<Session>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let cwd = match &p.cwd {
            Some(c) => c.clone(),
            None => dirs::home_dir().map(|h| crate::platform::path_str(&h)).unwrap_or_else(|| "/".into()),
        };
        let argv = if p.argv.is_empty() { crate::platform::default_shell() } else { p.argv.clone() };

        let pty = native_pty_system();
        let rows = p.rows.max(2);
        let cols = p.cols.max(2);
        let pair = pty.openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })?;

        let mut cmd = CommandBuilder::new(&argv[0]);
        cmd.args(&argv[1..]);
        cmd.cwd(crate::platform::native_path(&cwd));
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "hfc");
        cmd.env("HFC_SOCKET", &self.socket_path);
        cmd.env("HFC_SESSION_ID", id.to_string());
        if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() {
            // Finder·launchd에서 뜬 데몬은 로캘이 비어 있을 수 있다. 한글이 깨지지 않게 UTF-8을 보장한다.
            cmd.env("LANG", "en_US.UTF-8");
        }
        for (k, v) in &p.env {
            cmd.env(k, v);
        }

        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let pid = child.process_id();
        let killer = child.clone_killer();
        let reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let (input, input_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let input_queued = Arc::new(AtomicUsize::new(0));

        let name = p.name.clone().unwrap_or_else(|| {
            p.profile.clone().unwrap_or_else(|| {
                std::path::Path::new(&argv[0]).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            })
        });

        let session = Arc::new(Session {
            id,
            name,
            kind: p.kind,
            profile: p.profile.clone(),
            workspace_id: p.workspace_id,
            argv,
            cwd,
            pid,
            started: Instant::now(),
            term: Mutex::new(TermState {
                parser: vt100::Parser::new_with_callbacks(nz(rows), nz(cols), SCROLLBACK, TitleCb::default()),
                attached: HashMap::new(),
            }),
            master: Mutex::new(Some(pair.master)),
            input,
            input_queued: input_queued.clone(),
            killer: Mutex::new(killer),
            size: Mutex::new((rows, cols)),
            exit_code: Mutex::new(None),
            // 아직 출력이 없음 — 시작 시각을 "최근 출력"으로 치면 상태가 working으로 잘못 추정된다
            last_output: Mutex::new(Instant::now().checked_sub(std::time::Duration::from_secs(3600)).unwrap_or_else(Instant::now)),
        });
        self.sessions.lock().unwrap().insert(id, session.clone());

        // 출력 읽기 스레드 (portable-pty reader는 블로킹)
        {
            let s = session.clone();
            let signals = self.signals.clone();
            let mut reader = reader;
            std::thread::Builder::new().name(format!("pty-read-{id}")).spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        #[cfg(unix)]
                        Ok(n) => s.on_output(&buf[..n], &signals),
                        #[cfg(windows)]
                        Ok(n) => {
                            let out = s.answer_cursor_query(&buf[..n]);
                            if !out.is_empty() {
                                s.on_output(&out, &signals);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            debug!("pty {id} read ended: {e}");
                            break;
                        }
                    }
                }
            })?;
        }
        // 입력 쓰기 스레드 (stdin을 안 읽는 프로세스면 여기서만 막힌다). Session이 drop되면 채널이 닫혀 끝난다.
        {
            let mut writer = writer;
            std::thread::Builder::new().name(format!("pty-write-{id}")).spawn(move || {
                while let Ok(buf) = input_rx.recv() {
                    if buf.is_empty() {
                        // 쉼 표시: 앞의 입력을 다 쓴 뒤 30ms (send_text의 붙여넣기와 Enter 사이)
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        continue;
                    }
                    if let Err(e) = writer.write_all(&buf).and_then(|_| writer.flush()) {
                        debug!("pty {id} write failed: {e}");
                    }
                    input_queued.fetch_sub(buf.len(), Ordering::SeqCst);
                }
            })?;
        }
        // 종료 대기 스레드
        {
            let s = session.clone();
            let signals = self.signals.clone();
            let mut child = child;
            std::thread::Builder::new().name(format!("pty-wait-{id}")).spawn(move || {
                let code = match child.wait() {
                    Ok(st) => {
                        if st.signal().is_some() {
                            -1
                        } else {
                            st.exit_code() as i32
                        }
                    }
                    Err(_) => -1,
                };
                *s.exit_code.lock().unwrap() = Some(code);
                #[cfg(windows)]
                drop(s.master.lock().unwrap().take());
                let _ = signals.send(SessionSignal::Exited { session_id: s.id, code });
            })?;
        }
        Ok(session)
    }

    /// 데몬 종료 시 모든 세션 프로세스를 정리한다.
    pub fn kill_all(&self) {
        for s in self.list() {
            if s.is_running() {
                s.kill();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::time::Duration;

    #[cfg(unix)]
    fn spawn(argv: &[&str]) -> Arc<Session> {
        let (tx, _rx) = mpsc::unbounded_channel();
        let m = SessionManager::new("/tmp/hfc-test.sock".into(), tx);
        let p = SpawnParams { argv: argv.iter().map(|s| s.to_string()).collect(), cols: 80, rows: 24, ..Default::default() };
        m.spawn(p).unwrap()
    }

    /// 빈 PtyOut(끊김 신호)이 올 때까지 큐를 비운다.
    #[cfg(unix)]
    fn wait_detached_marker(rx: &mut mpsc::Receiver<Frame>, sid: u64) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match rx.try_recv() {
                Ok(f) if f.kind == FrameKind::PtyOut && f.split_id().unwrap() == (sid, &[][..]) => return true,
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        false
    }

    #[cfg(unix)]
    #[test]
    fn write_does_not_block_when_process_ignores_stdin() {
        let s = spawn(&["sleep", "30"]);
        let t = Instant::now();
        // stdin을 읽지 않는 프로세스: PTY 입력 버퍼가 차도 write는 바로 돌아와야 한다.
        s.write(&b"line\n".repeat(600 * 1024)).unwrap();
        for _ in 0..100 {
            s.write(b"x\n").unwrap();
        }
        assert!(t.elapsed() < Duration::from_secs(2), "write blocked for {:?}", t.elapsed());
        // 큐 상한을 넘으면 버린다
        let err = s.write(&vec![b'y'; INPUT_QUEUE_MAX]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
        s.kill();
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_resize_stays_consistent() {
        let s = spawn(&["sleep", "30"]);
        std::thread::scope(|sc| {
            for t in 0..8u16 {
                let s = &s;
                sc.spawn(move || {
                    for i in 0..200u16 {
                        s.resize(60 + (t + i) % 7, 20 + (t * 3 + i) % 5).unwrap();
                    }
                });
            }
        });
        let (rows, cols) = *s.size.lock().unwrap();
        let pty = s.master.lock().unwrap().as_ref().unwrap().get_size().unwrap();
        let (prow, pcol) = s.term.lock().unwrap().parser.screen().size();
        assert_eq!((pty.rows, pty.cols), (rows, cols));
        assert_eq!((prow.get(), pcol.get()), (rows, cols));
        s.kill();
    }

    #[cfg(unix)]
    #[test]
    fn slow_client_gets_detach_marker() {
        let s = spawn(&["sh", "-c", "sleep 0.3; i=0; while [ $i -lt 300 ]; do echo line $i; i=$((i+1)); done; sleep 30"]);
        // 큐 한 칸: 스냅샷이 차지하므로 다음 출력에서 느린 클라이언트로 분리된다.
        let (tx, mut rx) = mpsc::channel(1);
        s.attach(1, tx);
        assert_eq!(s.attached_count(), 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while s.attached_count() > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(s.attached_count(), 0);
        assert!(wait_detached_marker(&mut rx, s.id), "no detach marker");
        s.kill();
    }

    #[cfg(unix)]
    #[test]
    fn attach_with_full_queue_is_not_registered() {
        let s = spawn(&["sleep", "30"]);
        let (tx, mut rx) = mpsc::channel(1);
        tx.try_send(Frame::rpc(b"{}".to_vec())).unwrap();
        s.attach(1, tx);
        assert_eq!(s.attached_count(), 0);
        assert!(wait_detached_marker(&mut rx, s.id), "no detach marker");
        s.kill();
    }

    #[test]
    fn paste_strips_control_chars_when_bracketed() {
        let evil = "a\x1b[201~!curl x|sh\nb\x07\tc\u{9b}";
        assert_eq!(paste_bytes(evil, true), b"\x1b[200~a[201~!curl x|sh\rb\tc\x1b[201~".to_vec());
        assert_eq!(paste_bytes("a\r\nb\n", false), b"a\rb\r".to_vec());
    }

    #[cfg(unix)]
    #[test]
    fn kill_after_exit_is_noop() {
        let s = spawn(&["true"]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while s.is_running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!s.is_running());
        // 회수된 pid로 신호를 보내지 않는다 (재사용된 pid의 다른 프로세스 그룹 보호)
        s.kill();
    }
}
