// ratatui 기반 Herdr식 TUI: 상태 사이드바, 세션 전환, 주의 점프, prefix 명령
pub mod keys;
pub mod review;
pub mod term_widget;

use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::Context;
use hfc_client::Client;
use hfc_proto::types::{AgentState, ProjectInfo, SessionInfo, SpawnParams, WorkspaceInfo};
use ratatui::crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use serde_json::json;
use tokio::sync::mpsc;

#[derive(Debug, Default)]
pub struct TuiOptions {
    /// 붙을 기존 세션. 없으면 새 세션을 만든다.
    pub session: Option<u64>,
    /// 새 세션 실행 파라미터
    pub spawn: SpawnParams,
}

enum Exit {
    Detached(u64),
    Closed,
    Disconnected,
}

const SIDEBAR_W: u16 = 32;

#[derive(PartialEq)]
enum Mode {
    Pass,
    Prefix,
    /// 사이드바 탐색 (선택 줄 인덱스)
    Nav(usize),
    /// 리뷰 화면
    Review,
    /// 파일 빠른 열기 (질의, 결과, 선택)
    Quick(String, Vec<String>, usize),
}

/// 사이드바 한 줄
struct Row {
    text: Vec<Span<'static>>,
    session: Option<u64>,
    workspace: Option<u64>,
}

pub fn state_glyph(s: Option<AgentState>) -> (&'static str, Color) {
    match s {
        Some(AgentState::Working) => ("●", Color::Blue),
        Some(AgentState::Blocked) => ("▲", Color::Yellow),
        Some(AgentState::Done) => ("◆", Color::Green),
        Some(AgentState::Idle) => ("○", Color::DarkGray),
        Some(AgentState::Exited) => ("✕", Color::Red),
        Some(AgentState::Unknown) | None => (" ", Color::DarkGray),
    }
}

fn rank(s: AgentState) -> u8 {
    match s {
        AgentState::Blocked => 0,
        AgentState::Done => 1,
        AgentState::Exited => 2,
        AgentState::Working => 3,
        AgentState::Idle => 4,
        AgentState::Unknown => 5,
    }
}

fn worst<'a>(it: impl Iterator<Item = &'a SessionInfo>) -> Option<AgentState> {
    it.filter_map(|s| s.status.as_ref().map(|x| x.state)).filter(|s| *s != AgentState::Unknown).min_by_key(|s| rank(*s))
}

struct App {
    client: Client,
    projects: Vec<ProjectInfo>,
    workspaces: Vec<WorkspaceInfo>,
    sessions: Vec<SessionInfo>,
    current: u64,
    out: mpsc::UnboundedReceiver<Vec<u8>>,
    parser: vt100::Parser,
    mode: Mode,
    sidebar: bool,
    message: Option<(String, Instant)>,
    pane: Rect,
    review: Option<review::Review>,
}

fn nz(v: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(v.max(1)).unwrap()
}

impl App {
    fn layout(&self, full: Rect) -> (Option<Rect>, Rect, Rect) {
        let body = Rect { height: full.height.saturating_sub(1), ..full };
        let status = Rect { y: full.height.saturating_sub(1), height: 1, ..full };
        if self.sidebar && body.width > SIDEBAR_W + 20 {
            let side = Rect { width: SIDEBAR_W, ..body };
            let pane = Rect { x: body.x + SIDEBAR_W + 1, width: body.width - SIDEBAR_W - 1, ..body };
            (Some(side), pane, status)
        } else {
            (None, body, status)
        }
    }

    async fn refresh(&mut self) -> anyhow::Result<()> {
        self.projects = self.client.call("project.list", json!({})).await?;
        self.workspaces = self.client.call("workspace.list", json!({})).await?;
        self.sessions = self.client.call("session.list", json!({})).await?;
        Ok(())
    }

    fn current_ws_path(&self) -> Option<String> {
        let wid = self.current_info()?.workspace_id?;
        self.workspaces.iter().find(|w| w.id == wid).map(|w| w.path.clone())
    }

    async fn find_files(&self, q: &str) -> Vec<String> {
        let Some(root) = self.current_ws_path() else { return vec![] };
        // "파일:줄" 형식이면 줄 번호는 떼고 찾는다
        let (q, line) = match q.rsplit_once(':') {
            Some((a, b)) if b.parse::<u32>().is_ok() => (a, Some(b)),
            _ => (q, None),
        };
        let v: Vec<String> = self.client.call("files.find", json!({ "root": root, "query": q, "limit": 30 })).await.unwrap_or_default();
        match line {
            Some(l) => v.into_iter().map(|f| format!("{f}:{l}")).collect(),
            None => v,
        }
    }

    fn current_info(&self) -> Option<&SessionInfo> {
        self.sessions.iter().find(|s| s.id == self.current)
    }

    fn flash(&mut self, m: impl Into<String>) {
        self.message = Some((m.into(), Instant::now()));
    }

    /// 다른 세션으로 화면을 바꾼다.
    async fn switch_to(&mut self, id: u64) -> anyhow::Result<()> {
        if id == self.current {
            return Ok(());
        }
        let _ = self.client.call_value("session.detach", json!({ "session_id": self.current })).await;
        self.client.drop_pty_output(self.current);
        self.current = id;
        self.out = self.client.pty_output(id);
        self.parser = vt100::Parser::new(nz(self.pane.height), nz(self.pane.width), 2000);
        let _: SessionInfo = self
            .client
            .call("session.attach", json!({ "session_id": id, "cols": self.pane.width, "rows": self.pane.height }))
            .await?;
        let _ = self.client.call_value("client.focus", json!({ "session_id": id, "app_active": true })).await;
        Ok(())
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for p in &self.projects {
            let pws: Vec<&WorkspaceInfo> = self.workspaces.iter().filter(|w| w.project_id == p.id).collect();
            let w = worst(self.sessions.iter().filter(|s| pws.iter().any(|w| Some(w.id) == s.workspace_id)));
            let (g, c) = state_glyph(w);
            rows.push(Row {
                text: vec![Span::styled(p.name.to_uppercase(), Style::default().fg(Color::Gray).add_modifier(Modifier::BOLD)), Span::raw(" "), Span::styled(g, Style::default().fg(c))],
                session: None,
                workspace: None,
            });
            for ws in pws {
                let ss: Vec<&SessionInfo> = self.sessions.iter().filter(|s| s.workspace_id == Some(ws.id)).collect();
                let (g, c) = state_glyph(worst(ss.iter().copied()));
                let icon = if ws.kind == hfc_proto::types::WorkspaceKind::Worktree { "⎇ " } else { "▢ " };
                rows.push(Row {
                    text: vec![Span::raw(" "), Span::raw(icon), Span::raw(ws.name.clone()), Span::raw(" "), Span::styled(g, Style::default().fg(c))],
                    session: None,
                    workspace: Some(ws.id),
                });
                for s in ss {
                    rows.push(self.session_row(s, 3));
                }
            }
        }
        let loose: Vec<&SessionInfo> = self.sessions.iter().filter(|s| s.workspace_id.is_none()).collect();
        if !loose.is_empty() {
            rows.push(Row { text: vec![Span::styled("SESSIONS", Style::default().fg(Color::Gray).add_modifier(Modifier::BOLD))], session: None, workspace: None });
            for s in loose {
                rows.push(self.session_row(s, 1));
            }
        }
        rows
    }

    fn session_row(&self, s: &SessionInfo, indent: usize) -> Row {
        let st = s.status.as_ref().map(|x| x.state);
        let (g, c) = if s.exit_code.is_some() && st.is_none() { ("✕", Color::DarkGray) } else { state_glyph(st) };
        let mut style = Style::default();
        if s.id == self.current {
            style = style.add_modifier(Modifier::BOLD).fg(Color::White);
        } else {
            style = style.fg(Color::Gray);
        }
        let src = s.status.as_ref().map(|x| format!(" {:?}", x.source).to_lowercase()).unwrap_or_default();
        Row {
            text: vec![
                Span::raw(" ".repeat(indent)),
                Span::styled(g, Style::default().fg(c)),
                Span::raw(" "),
                Span::styled(format!("{}:{}", s.id, s.name), style),
                Span::styled(src, Style::default().fg(Color::DarkGray)),
            ],
            session: Some(s.id),
            workspace: s.workspace_id,
        }
    }

    fn ordered_sessions(&self) -> Vec<u64> {
        self.rows().into_iter().filter_map(|r| r.session).collect()
    }

    async fn cycle(&mut self, dir: i32) -> anyhow::Result<()> {
        let ids = self.ordered_sessions();
        if ids.is_empty() {
            return Ok(());
        }
        let i = ids.iter().position(|x| *x == self.current).unwrap_or(0) as i32;
        let n = ids.len() as i32;
        let next = ids[((i + dir).rem_euclid(n)) as usize];
        self.switch_to(next).await
    }

    async fn jump_attention(&mut self) -> anyhow::Result<()> {
        let list = self.client.call_value("attention.list", json!({})).await?;
        let ids: Vec<u64> = list.as_array().cloned().unwrap_or_default().iter().filter_map(|a| a["session_id"].as_u64()).collect();
        if ids.is_empty() {
            self.flash("주의가 필요한 에이전트가 없습니다");
            return Ok(());
        }
        let i = ids.iter().position(|x| *x == self.current).map(|i| (i + 1) % ids.len()).unwrap_or(0);
        self.switch_to(ids[i]).await
    }

    async fn spawn_here(&mut self, profile: Option<&str>) -> anyhow::Result<()> {
        let ws = self.current_info().and_then(|s| s.workspace_id);
        let cwd = if ws.is_none() { self.current_info().map(|s| s.cwd.clone()) } else { None };
        let s: SessionInfo = self
            .client
            .call(
                "session.spawn",
                json!({ "workspace_id": ws, "cwd": cwd, "profile": profile, "kind": if profile.is_some() { "agent" } else { "shell" }, "cols": self.pane.width, "rows": self.pane.height }),
            )
            .await?;
        self.refresh().await?;
        self.switch_to(s.id).await
    }
}

pub async fn run(client: Client, opts: TuiOptions) -> anyhow::Result<()> {
    let mut terminal = ratatui::init();
    execute!(std::io::stdout(), EnableBracketedPaste)?;
    let result = event_loop(client, &mut terminal, opts).await;
    let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    match result? {
        Exit::Detached(id) => println!("[detached — `hfc attach {id}` to return; agents keep running in hfcd]"),
        Exit::Closed => println!("[session closed]"),
        Exit::Disconnected => println!("[lost connection to hfcd]"),
    }
    let _ = std::io::stdout().flush();
    Ok(())
}

async fn event_loop(client: Client, terminal: &mut ratatui::DefaultTerminal, opts: TuiOptions) -> anyhow::Result<Exit> {
    let size = terminal.size()?;
    let mut app = App {
        client: client.clone(),
        projects: vec![],
        workspaces: vec![],
        sessions: vec![],
        current: 0,
        out: mpsc::unbounded_channel().1,
        parser: vt100::Parser::new(nz(1), nz(1), 0),
        mode: Mode::Pass,
        sidebar: true,
        message: None,
        pane: Rect::default(),
        review: None,
    };
    let (_, pane, _) = app.layout(Rect::new(0, 0, size.width, size.height));
    app.pane = pane;

    let first: SessionInfo = match opts.session {
        Some(id) => client.call("session.get", json!({ "session_id": id })).await.context("session.get")?,
        None => {
            let mut p = opts.spawn;
            p.cols = pane.width;
            p.rows = pane.height;
            client.call("session.spawn", p).await.context("session.spawn")?
        }
    };
    app.refresh().await?;
    app.current = u64::MAX;
    app.switch_to(first.id).await?;

    let mut events = client.subscribe();
    let (in_tx, mut in_rx) = mpsc::unbounded_channel::<Event>();
    std::thread::spawn(move || {
        while let Ok(ev) = event::read() {
            if in_tx.send(ev).is_err() {
                break;
            }
        }
    });

    let mut dirty = true;
    let mut need_refresh = false;
    let mut tick = tokio::time::interval(Duration::from_millis(16));
    let mut last_refresh = Instant::now();

    loop {
        tokio::select! {
            Some(ev) = in_rx.recv() => {
                dirty = true;
                match ev {
                    Event::Key(k) if k.kind != KeyEventKind::Release => {
                        let ctrl_b = k.code == KeyCode::Char('b') && k.modifiers.contains(KeyModifiers::CONTROL);
                        match app.mode {
                            Mode::Prefix => {
                                app.mode = Mode::Pass;
                                match k.code {
                                    KeyCode::Char('d') => {
                                        let _ = client.call_value("session.detach", json!({ "session_id": app.current })).await;
                                        return Ok(Exit::Detached(app.current));
                                    }
                                    KeyCode::Char('x') => {
                                        let closing = app.current;
                                        let _ = client.call_value("session.close", json!({ "session_id": closing })).await;
                                        app.refresh().await?;
                                        match app.ordered_sessions().into_iter().next() {
                                            Some(next) => { app.current = u64::MAX; app.switch_to(next).await?; }
                                            None => return Ok(Exit::Closed),
                                        }
                                    }
                                    KeyCode::Char('a') => app.jump_attention().await?,
                                    KeyCode::Char('n') => app.cycle(1).await?,
                                    KeyCode::Char('p') => app.cycle(-1).await?,
                                    KeyCode::Char('t') => app.spawn_here(None).await?,
                                    KeyCode::Char('c') => {
                                        if let Err(e) = app.spawn_here(Some("claude")).await { app.flash(format!("{e}")); }
                                    }
                                    KeyCode::Char('z') => {
                                        app.sidebar = !app.sidebar;
                                        let size = terminal.size()?;
                                        resize(&mut app, size.width, size.height).await;
                                    }
                                    KeyCode::Char('s') | KeyCode::Char('w') => {
                                        let rows = app.rows();
                                        let i = rows.iter().position(|r| r.session == Some(app.current)).unwrap_or(0);
                                        if !app.sidebar {
                                            // 숨겨 둔 사이드바를 다시 보이면 패널 폭이 줄어드니 PTY 크기도 맞춘다
                                            app.sidebar = true;
                                            let size = terminal.size()?;
                                            resize(&mut app, size.width, size.height).await;
                                        }
                                        app.mode = Mode::Nav(i);
                                    }
                                    KeyCode::Char('o') => {
                                        if app.current_ws_path().is_some() {
                                            let res = app.find_files("").await;
                                            app.mode = Mode::Quick(String::new(), res, 0);
                                        } else {
                                            app.flash("워크스페이스 세션에서만 파일을 열 수 있습니다");
                                        }
                                    }
                                    KeyCode::Char('r') => {
                                        match app.current_info().and_then(|s| s.workspace_id) {
                                            Some(wid) => match review::Review::open(&client, wid).await {
                                                Ok(r) => { app.review = Some(r); app.mode = Mode::Review; }
                                                Err(e) => app.flash(format!("{e}")),
                                            },
                                            None => app.flash("워크스페이스 세션에서만 리뷰할 수 있습니다"),
                                        }
                                    }
                                    KeyCode::Char('?') => app.flash("^b: a 주의점프  n/p 세션  s 사이드바  o 파일 열기  r 리뷰  t 셸  c claude  x 닫기  z 사이드바 토글  d detach"),
                                    _ if ctrl_b => client.send_pty_input(app.current, &[0x02])?,
                                    _ => {}
                                }
                            }
                            Mode::Nav(i) => {
                                let rows = app.rows();
                                let max = rows.len().saturating_sub(1);
                                match k.code {
                                    KeyCode::Char('j') | KeyCode::Down => app.mode = Mode::Nav((i + 1).min(max)),
                                    KeyCode::Char('k') | KeyCode::Up => app.mode = Mode::Nav(i.saturating_sub(1)),
                                    KeyCode::Enter => {
                                        app.mode = Mode::Pass;
                                        if let Some(r) = rows.get(i) {
                                            if let Some(sid) = r.session {
                                                app.switch_to(sid).await?;
                                            } else if let Some(wid) = r.workspace {
                                                // 워크스페이스 줄: 그 워크스페이스의 첫 세션, 없으면 새 셸
                                                match app.sessions.iter().find(|s| s.workspace_id == Some(wid)).map(|s| s.id) {
                                                    Some(sid) => app.switch_to(sid).await?,
                                                    None => {
                                                        let s: SessionInfo = client.call("session.spawn", json!({ "workspace_id": wid, "cols": app.pane.width, "rows": app.pane.height })).await?;
                                                        app.refresh().await?;
                                                        app.switch_to(s.id).await?;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    KeyCode::Esc | KeyCode::Char('q') => app.mode = Mode::Pass,
                                    _ => {}
                                }
                            }
                            Mode::Quick(ref q, ref res, sel) => {
                                let (mut q, res, sel) = (q.clone(), res.clone(), sel);
                                match k.code {
                                    KeyCode::Esc => app.mode = Mode::Pass,
                                    KeyCode::Down => app.mode = Mode::Quick(q, res.clone(), (sel + 1).min(res.len().saturating_sub(1))),
                                    KeyCode::Up => app.mode = Mode::Quick(q, res, sel.saturating_sub(1)),
                                    KeyCode::Enter => {
                                        app.mode = Mode::Pass;
                                        if let (Some(rel), Some(root)) = (res.get(sel), app.current_ws_path()) {
                                            let ws = app.current_info().and_then(|s| s.workspace_id);
                                            let (rel, line) = match rel.rsplit_once(':') { Some((a, b)) if b.parse::<u32>().is_ok() => (a.to_string(), b.parse().unwrap()), _ => (rel.clone(), 1u32) };
                                            let path = format!("{root}/{rel}");
                                            match client.call::<_, SessionInfo>("editor.open", json!({ "workspace_id": ws, "path": path, "line": line, "cols": app.pane.width, "rows": app.pane.height })).await {
                                                Ok(s) => { app.refresh().await?; app.switch_to(s.id).await?; }
                                                Err(e) => app.flash(format!("{e}")),
                                            }
                                        }
                                    }
                                    KeyCode::Backspace => { q.pop(); let r = app.find_files(&q).await; app.mode = Mode::Quick(q, r, 0); }
                                    KeyCode::Char(ch) => { q.push(ch); let r = app.find_files(&q).await; app.mode = Mode::Quick(q, r, 0); }
                                    _ => {}
                                }
                            }
                            Mode::Review => {
                                let current = app.current;
                                if let Some(r) = app.review.as_mut() {
                                    r.message = None;
                                    if let Some(text) = r.input.as_mut() {
                                        match k.code {
                                            KeyCode::Esc => r.input = None,
                                            KeyCode::Enter => {
                                                let body = r.input.take().unwrap_or_default();
                                                if !body.trim().is_empty() { r.save_comment(&client, body).await?; }
                                            }
                                            KeyCode::Backspace => { text.pop(); }
                                            KeyCode::Char(ch) => text.push(ch),
                                            _ => {}
                                        }
                                    } else {
                                        match k.code {
                                            KeyCode::Char('q') | KeyCode::Esc => { app.review = None; app.mode = Mode::Pass; }
                                            KeyCode::Char('j') | KeyCode::Down => r.move_cursor(1),
                                            KeyCode::Char('k') | KeyCode::Up => r.move_cursor(-1),
                                            KeyCode::PageDown => r.move_cursor(20),
                                            KeyCode::PageUp => r.move_cursor(-20),
                                            KeyCode::Char('n') => r.next_hunk(true),
                                            KeyCode::Char('N') => r.next_hunk(false),
                                            KeyCode::Char(']') => { if r.file + 1 < r.files.len() { r.file += 1; r.load_file(&client).await?; } }
                                            KeyCode::Char('[') => { if r.file > 0 { r.file -= 1; r.load_file(&client).await?; } }
                                            KeyCode::Tab => { r.scope = (r.scope + 1) % 3; r.file = 0; r.reload(&client).await?; }
                                            KeyCode::Char('c') => r.input = Some(String::new()),
                                            KeyCode::Char('S') => match r.submit(&client, current).await {
                                                Ok(n) => r.message = Some(format!("코멘트 {n}개를 세션 {current}에 보냈습니다")),
                                                Err(e) => r.message = Some(format!("{e}")),
                                            },
                                            _ => {}
                                        }
                                    }
                                }
                            }
                            Mode::Pass => {
                                if ctrl_b {
                                    app.mode = Mode::Prefix;
                                } else if let Some(bytes) = keys::encode_key(&k, app.parser.screen().application_cursor()) {
                                    client.send_pty_input(app.current, &bytes)?;
                                }
                            }
                        }
                    }
                    Event::Paste(text) if app.mode == Mode::Review => {
                        if let Some(inp) = app.review.as_mut().and_then(|r| r.input.as_mut()) { inp.push_str(&text.replace('\n', " ")); }
                    }
                    Event::Paste(text) if app.mode == Mode::Pass => {
                        let bytes = keys::encode_paste(&text, app.parser.screen().bracketed_paste());
                        client.send_pty_input(app.current, &bytes)?;
                    }
                    Event::Resize(w, h) => resize(&mut app, w, h).await,
                    Event::FocusGained => { let _ = client.call_value("client.focus", json!({ "session_id": app.current, "app_active": true })).await; }
                    Event::FocusLost => { let _ = client.call_value("client.focus", json!({ "session_id": app.current, "app_active": false })).await; }
                    _ => {}
                }
            },
            bytes = app.out.recv() => match bytes {
                Some(b) => { app.parser.process(&b); dirty = true; }
                None => {
                    // 구독이 끊김(느린 클라이언트로 분리됨 등): 다시 붙는다.
                    // 데몬이 사라졌으면 ping 응답이 영영 안 올 수 있으니 시간 제한을 둔다.
                    let ping = tokio::time::timeout(Duration::from_secs(3), app.client.call_value("ping", json!({}))).await;
                    if !matches!(ping, Ok(Ok(_))) { return Ok(Exit::Disconnected); }
                    let id = app.current; app.current = u64::MAX; app.switch_to(id).await?;
                }
            },
            ev = events.recv() => {
                if let Ok(m) = ev {
                    if m.method.as_deref().map(|x| x.starts_with("session.") || x.starts_with("workspace.") || x.starts_with("project.")).unwrap_or(false) {
                        need_refresh = true;
                    }
                }
            },
            _ = tick.tick() => {}
        }

        if need_refresh && last_refresh.elapsed() > Duration::from_millis(100) {
            need_refresh = false;
            last_refresh = Instant::now();
            app.refresh().await?;
            dirty = true;
        }
        if let Some((_, t)) = &app.message {
            if t.elapsed() > Duration::from_secs(5) {
                app.message = None;
                dirty = true;
            }
        }
        if dirty {
            dirty = false;
            draw(terminal, &app)?;
        }
    }
}

async fn resize(app: &mut App, w: u16, h: u16) {
    let (_, pane, _) = app.layout(Rect::new(0, 0, w, h));
    app.pane = pane;
    app.parser.screen_mut().set_size(nz(pane.height), nz(pane.width));
    let _ = app.client.call_value("session.resize", json!({ "session_id": app.current, "cols": pane.width, "rows": pane.height })).await;
}

fn draw(terminal: &mut ratatui::DefaultTerminal, app: &App) -> anyhow::Result<()> {
    terminal.draw(|f| {
        let full = f.area();
        let (side, pane, status) = app.layout(full);
        if let Some(side) = side {
            let rows = app.rows();
            let sel = if let Mode::Nav(i) = app.mode { Some(i) } else { None };
            let lines: Vec<Line> = rows
                .into_iter()
                .enumerate()
                .map(|(i, r)| {
                    let mut l = Line::from(r.text);
                    if Some(i) == sel {
                        l = l.style(Style::default().bg(Color::Rgb(4, 57, 94)));
                    } else if r.session == Some(app.current) {
                        l = l.style(Style::default().bg(Color::Rgb(40, 40, 46)));
                    }
                    l
                })
                .collect();
            let title = if sel.is_some() { " WORKSPACES  j/k ⏎ esc " } else { " WORKSPACES " };
            let block = Block::default().borders(Borders::RIGHT).border_style(Style::default().fg(Color::DarkGray)).title(Span::styled(title, Style::default().fg(Color::Gray)));
            f.render_widget(Paragraph::new(lines).block(block), Rect { width: side.width + 1, ..side });
        }
        if let (Mode::Review, Some(r)) = (&app.mode, &app.review) {
            r.draw(f, pane);
        } else {
            term_widget::render_screen(app.parser.screen(), pane, f.buffer_mut());
        }

        let att_blocked = app.sessions.iter().filter(|s| s.status.as_ref().map(|x| x.state) == Some(AgentState::Blocked)).count();
        let att_done = app.sessions.iter().filter(|s| s.status.as_ref().map(|x| x.state) == Some(AgentState::Done)).count();
        let (mode, color) = match app.mode {
            Mode::Pass => (" PASS ", Color::Blue),
            Mode::Prefix => (" PREFIX ", Color::Yellow),
            Mode::Nav(_) => (" NAV ", Color::Magenta),
            Mode::Review => (" REVIEW ", Color::Green),
            Mode::Quick(..) => (" OPEN ", Color::Cyan),
        };
        let cur = app.current_info();
        let ws = cur.and_then(|s| s.workspace_id).and_then(|id| app.workspaces.iter().find(|w| w.id == id)).map(|w| w.name.clone()).unwrap_or_default();
        let mut spans = vec![
            Span::styled(mode, Style::default().bg(color).fg(Color::Black)),
            Span::raw(format!(" {} {}:{} ", ws, app.current, cur.map(|s| s.name.as_str()).unwrap_or(""))),
        ];
        if let Some(code) = cur.and_then(|s| s.exit_code) {
            spans.push(Span::styled(format!("[exited {code}] "), Style::default().fg(Color::Red)));
        }
        if att_blocked > 0 {
            spans.push(Span::styled(format!("▲{att_blocked} "), Style::default().fg(Color::Yellow)));
        }
        if att_done > 0 {
            spans.push(Span::styled(format!("◆{att_done} "), Style::default().fg(Color::Green)));
        }
        let hint = match &app.message {
            Some((m, _)) => m.clone(),
            None => "^b a:주의  n/p:세션  s:목록  o:파일  r:리뷰  t:셸  c:claude  d:detach  ?:도움".into(),
        };
        spans.push(Span::styled(hint, Style::default().fg(Color::DarkGray)));
        f.render_widget(Line::from(spans), status);

        if let Mode::Quick(q, res, sel) = &app.mode {
            let w = (pane.width * 2 / 3).max(30).min(pane.width);
            let h = (res.len() as u16 + 3).min(pane.height).max(4);
            let area = Rect { x: pane.x + (pane.width - w) / 2, y: pane.y + 1, width: w, height: h };
            f.render_widget(ratatui::widgets::Clear, area);
            let mut lines = vec![Line::from(vec![Span::styled(" › ", Style::default().fg(Color::Cyan)), Span::raw(q.clone())])];
            for (i, r) in res.iter().enumerate() {
                let mut l = Line::from(format!("  {r}"));
                if i == *sel {
                    l = l.style(Style::default().bg(Color::Rgb(4, 57, 94)));
                }
                lines.push(l);
            }
            f.render_widget(Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(" 파일 열기 (파일:줄) ")), area);
            // 한글 조합창 위치
            let qw: u16 = q.chars().map(|c| if (c as u32) >= 0xAC00 && (c as u32) <= 0xD7A3 { 2 } else { 1 }).sum();
            f.set_cursor_position(Position { x: area.x + 4 + qw, y: area.y + 1 });
        }
        if app.mode == Mode::Pass {
            let screen = app.parser.screen();
            if !screen.hide_cursor() {
                let (r, c) = screen.cursor_position();
                f.set_cursor_position(Position { x: pane.x + c.min(pane.width.saturating_sub(1)), y: pane.y + r.min(pane.height.saturating_sub(1)) });
            }
        }
    })?;
    Ok(())
}
