// 메서드별 파라미터·결과 타입 (ts-rs로 웹뷰 TypeScript 타입을 생성한다)
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct HelloParams {
    pub proto: u32,
    /// "tui" | "gui" | "cli" | "hook"
    pub client: String,
    pub build: String,
    /// 클라이언트 환경 (TERM_PROGRAM 등). 창 라우팅에 쓴다.
    #[serde(default)]
    pub term_program: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct HelloResult {
    pub proto: u32,
    pub daemon_build: String,
    pub pid: u32,
    #[ts(type = "number")]
    pub client_id: u64,
    /// 데몬이 도는 컴퓨터의 이름 (원격 목록에 보인다). 이전 데몬은 보내지 않는다
    #[serde(default)]
    pub host_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct DaemonStatus {
    pub pid: u32,
    pub proto: u32,
    pub build: String,
    #[ts(type = "number")]
    pub uptime_secs: u64,
    pub clients: u32,
    pub sessions: u32,
}

/// 세션 종류. 에이전트도 PTY 세션이고 프로필만 붙는다.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SessionKind {
    #[default]
    Shell,
    Agent,
    Editor,
    Service,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Default)]
#[ts(export)]
pub struct SpawnParams {
    /// 실행할 명령. 비우면 사용자 로그인 셸.
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub kind: SessionKind,
    /// 에이전트 프로필 이름 (claude, codex …)
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub workspace_id: Option<u64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_cols")]
    pub cols: u16,
    #[serde(default = "default_rows")]
    pub rows: u16,
    /// 추가 환경변수
    #[serde(default)]
    pub env: Vec<(String, String)>,
}

fn default_cols() -> u16 {
    80
}
fn default_rows() -> u16 {
    24
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct SessionInfo {
    #[ts(type = "number")]
    pub id: u64,
    pub name: String,
    pub kind: SessionKind,
    pub profile: Option<String>,
    #[ts(type = "number | null")]
    pub workspace_id: Option<u64>,
    pub argv: Vec<String>,
    pub cwd: String,
    pub pid: Option<u32>,
    pub cols: u16,
    pub rows: u16,
    /// 종료됐으면 exit code
    pub exit_code: Option<i32>,
    pub title: Option<String>,
    /// 에이전트 상태 (에이전트로 감지되지 않은 셸이면 None)
    pub status: Option<SessionStatus>,
}

/// 에이전트 상태 머신
#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum AgentState {
    /// 일하는 중
    Working,
    /// 사용자 입력·권한 승인을 기다림
    Blocked,
    /// 턴이 끝났고 사용자가 아직 안 봄
    Done,
    /// 끝났고 사용자가 봤음, 또는 프롬프트 대기
    Idle,
    /// 프로세스 종료
    Exited,
    /// 판정 근거 없음
    Unknown,
}

/// 상태 판정 근거 (신뢰도 순)
#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StatusSource {
    Hook,
    Report,
    Rule,
    Guess,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct SessionStatus {
    pub state: AgentState,
    pub source: StatusSource,
    /// 상태가 바뀐 시각 (unix ms)
    #[ts(type = "number")]
    pub since_ms: u64,
    /// 감지된 에이전트 (claude, codex …)
    pub agent: Option<String>,
    /// 판정 근거 설명 (일치한 규칙, 훅 이벤트 등)
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct SessionRef {
    #[ts(type = "number")]
    pub session_id: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct AttachParams {
    #[ts(type = "number")]
    pub session_id: u64,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct ResizeParams {
    #[ts(type = "number")]
    pub session_id: u64,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct SendTextParams {
    #[ts(type = "number")]
    pub session_id: u64,
    pub text: String,
    /// true면 텍스트 뒤에 Enter를 보낸다
    #[serde(default)]
    pub submit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct ScreenText {
    #[ts(type = "number")]
    pub session_id: u64,
    pub rows: u16,
    pub cols: u16,
    pub text: String,
    pub cursor_row: u16,
    pub cursor_col: u16,
}

/// 데몬 → 클라이언트 알림의 method 이름
pub mod events {
    pub const SESSION_STATUS: &str = "session.status";
    pub const SESSION_CREATED: &str = "session.created";
    pub const SESSION_EXITED: &str = "session.exited";
    pub const SESSION_UPDATED: &str = "session.updated";
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ProjectKind {
    Git,
    Folder,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct ProjectInfo {
    #[ts(type = "number")]
    pub id: u64,
    pub name: String,
    pub root: String,
    pub kind: ProjectKind,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum WorkspaceKind {
    /// 프로젝트 체크아웃을 그대로 사용
    Local,
    /// hfc가 만든 git worktree
    Worktree,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct WorkspaceInfo {
    #[ts(type = "number")]
    pub id: u64,
    #[ts(type = "number")]
    pub project_id: u64,
    pub name: String,
    pub slug: String,
    pub branch: Option<String>,
    pub path: String,
    pub kind: WorkspaceKind,
    pub archived: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct CreateWorkspaceParams {
    #[ts(type = "number")]
    pub project_id: u64,
    /// 새 브랜치 이름 (worktree). 없으면 local 워크스페이스.
    #[serde(default)]
    pub branch: Option<String>,
    /// 기준 ref. 없으면 hfc.toml의 workspace.base, 그것도 없으면 HEAD.
    #[serde(default)]
    pub base: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct ArchiveWorkspaceParams {
    #[ts(type = "number")]
    pub workspace_id: u64,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub delete_branch: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Default)]
#[ts(export)]
pub struct OpenParams {
    pub path: String,
    #[serde(default)]
    pub line: Option<u32>,
    /// 새 worktree 브랜치로 열기
    #[serde(default)]
    pub new_branch: Option<String>,
    /// 함께 띄울 에이전트 프로필
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub new_window: bool,
    /// "gui" | "tui" — 알림을 받을 클라이언트 종류
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct OpenResult {
    pub project: ProjectInfo,
    pub workspace: WorkspaceInfo,
    /// 열 파일 (워크스페이스 기준 상대 경로)
    pub file: Option<String>,
    pub line: Option<u32>,
    /// 알림을 받은 클라이언트 수. 0이면 호출자가 앱/터미널을 띄워야 한다.
    pub delivered: u32,
}

/// `ui.open_workspace` 알림 내용
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct OpenWorkspaceEvent {
    #[ts(type = "number")]
    pub workspace_id: u64,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub new_window: bool,
    pub agent: Option<String>,
}

pub mod ws_events {
    pub const PROJECT_UPDATED: &str = "project.updated";
    pub const WORKSPACE_UPDATED: &str = "workspace.updated";
    pub const OPEN_WORKSPACE: &str = "ui.open_workspace";
}
