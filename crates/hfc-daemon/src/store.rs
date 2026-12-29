// SQLite 저장소: 프로젝트·워크스페이스 테이블과 추가 전용 이벤트 로그
use std::path::Path;
use std::sync::Mutex;

use hfc_proto::types::{ProjectInfo, ProjectKind, WorkspaceInfo, WorkspaceKind};
use rusqlite::{Connection, OptionalExtension, params};

const SCHEMA_VERSION: i64 = 6;

pub struct Store {
    conn: Mutex<Connection>,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn project_kind(s: &str) -> ProjectKind {
    if s == "git" { ProjectKind::Git } else { ProjectKind::Folder }
}

fn ws_kind(s: &str) -> WorkspaceKind {
    if s == "worktree" { WorkspaceKind::Worktree } else { WorkspaceKind::Local }
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Store> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn in_memory() -> anyhow::Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> anyhow::Result<Store> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version < 1 {
            conn.execute_batch(
                r#"
                CREATE TABLE projects (
                    id INTEGER PRIMARY KEY,
                    name TEXT NOT NULL,
                    root TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    created_at INTEGER NOT NULL
                );
                CREATE TABLE workspaces (
                    id INTEGER PRIMARY KEY,
                    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                    name TEXT NOT NULL,
                    slug TEXT NOT NULL,
                    branch TEXT,
                    path TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    archived INTEGER NOT NULL DEFAULT 0,
                    layout TEXT,
                    created_at INTEGER NOT NULL
                );
                CREATE INDEX workspaces_path ON workspaces(path);
                CREATE TABLE events (
                    seq INTEGER PRIMARY KEY,
                    ts INTEGER NOT NULL,
                    kind TEXT NOT NULL,
                    entity TEXT,
                    payload TEXT
                );
                "#,
            )?;
        }
        if version < 2 {
            conn.execute_batch(
                r#"
                CREATE TABLE comments (
                    id INTEGER PRIMARY KEY,
                    workspace_id INTEGER NOT NULL,
                    path TEXT NOT NULL,
                    line_start INTEGER NOT NULL,
                    line_end INTEGER NOT NULL,
                    quote TEXT NOT NULL DEFAULT '',
                    body TEXT NOT NULL,
                    state TEXT NOT NULL DEFAULT 'draft',
                    sent_to INTEGER,
                    created_at INTEGER NOT NULL
                );
                CREATE INDEX comments_ws ON comments(workspace_id, state);
                "#,
            )?;
        }
        if version < 3 {
            conn.execute_batch(
                r#"
                CREATE TABLE port_leases (
                    workspace_id INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    port INTEGER NOT NULL UNIQUE,
                    PRIMARY KEY (workspace_id, name)
                );
                CREATE TABLE trust (
                    root TEXT PRIMARY KEY,
                    hash TEXT NOT NULL,
                    trusted_at INTEGER NOT NULL
                );
                "#,
            )?;
        }
        if version < 4 {
            conn.execute_batch(
                r#"
                CREATE TABLE sessions_meta (
                    id INTEGER PRIMARY KEY,
                    workspace_id INTEGER,
                    profile TEXT,
                    name TEXT NOT NULL,
                    cwd TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    agent_session_id TEXT,
                    state TEXT NOT NULL DEFAULT 'running',
                    created_at INTEGER NOT NULL
                );
                "#,
            )?;
        }
        if version < 5 {
            conn.execute_batch(
                r#"
                CREATE TABLE schedules (
                    id INTEGER PRIMARY KEY,
                    kind TEXT NOT NULL,
                    cron TEXT NOT NULL,
                    prompt TEXT NOT NULL,
                    profile TEXT,
                    workspace_id INTEGER,
                    session_id INTEGER,
                    new_worktree INTEGER NOT NULL DEFAULT 0,
                    max_runs INTEGER,
                    runs INTEGER NOT NULL DEFAULT 0,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    next_run INTEGER NOT NULL,
                    last_run INTEGER,
                    last_result TEXT,
                    created_at INTEGER NOT NULL
                );
                "#,
            )?;
        }
        if version < 6 {
            // 지운 프로젝트·워크스페이스 id를 SQLite가 다시 쓰지 않도록 AUTOINCREMENT로 테이블을 다시 만든다.
            // (comments·port_leases·schedules·sessions_meta가 옛 workspace_id를 들고 있어 새 워크스페이스가 이어받던 문제)
            // 재생성 중 DROP이 workspaces를 연쇄 삭제하지 않도록 외래 키를 잠시 끈다 (트랜잭션 밖에서만 바뀐다).
            conn.pragma_update(None, "foreign_keys", "OFF")?;
            conn.execute_batch(
                r#"
                BEGIN;
                CREATE TABLE projects_new (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL,
                    root TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    created_at INTEGER NOT NULL
                );
                INSERT INTO projects_new (id, name, root, kind, created_at) SELECT id, name, root, kind, created_at FROM projects;
                DROP TABLE projects;
                ALTER TABLE projects_new RENAME TO projects;
                CREATE TABLE workspaces_new (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                    name TEXT NOT NULL,
                    slug TEXT NOT NULL,
                    branch TEXT,
                    path TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    archived INTEGER NOT NULL DEFAULT 0,
                    layout TEXT,
                    created_at INTEGER NOT NULL
                );
                INSERT INTO workspaces_new (id, project_id, name, slug, branch, path, kind, archived, layout, created_at)
                    SELECT id, project_id, name, slug, branch, path, kind, archived, layout, created_at FROM workspaces;
                DROP TABLE workspaces;
                ALTER TABLE workspaces_new RENAME TO workspaces;
                CREATE INDEX workspaces_path ON workspaces(path);
                -- 이미 고아가 된 행이 가리키는 id보다 큰 값부터 발급한다
                INSERT INTO sqlite_sequence (name, seq) SELECT 'workspaces', 0 WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'workspaces');
                UPDATE sqlite_sequence SET seq = MAX(seq, (SELECT COALESCE(MAX(m), 0) FROM (
                    SELECT MAX(workspace_id) AS m FROM comments
                    UNION ALL SELECT MAX(workspace_id) FROM port_leases
                    UNION ALL SELECT MAX(workspace_id) FROM schedules
                    UNION ALL SELECT MAX(workspace_id) FROM sessions_meta
                ))) WHERE name = 'workspaces';
                COMMIT;
                "#,
            )?;
            conn.pragma_update(None, "foreign_keys", "ON")?;
        }
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(Store { conn: Mutex::new(conn) })
    }

    pub fn log_event(&self, kind: &str, entity: &str, payload: &serde_json::Value) {
        let c = self.conn.lock().unwrap();
        let _ = c.execute(
            "INSERT INTO events (ts, kind, entity, payload) VALUES (?1, ?2, ?3, ?4)",
            params![now(), kind, entity, payload.to_string()],
        );
    }

    // ---------- projects ----------

    pub fn insert_project(&self, name: &str, root: &str, kind: ProjectKind) -> anyhow::Result<ProjectInfo> {
        let c = self.conn.lock().unwrap();
        let k = match kind {
            ProjectKind::Git => "git",
            ProjectKind::Folder => "folder",
        };
        c.execute("INSERT INTO projects (name, root, kind, created_at) VALUES (?1, ?2, ?3, ?4)", params![name, root, k, now()])?;
        Ok(ProjectInfo { id: c.last_insert_rowid() as u64, name: name.into(), root: root.into(), kind })
    }

    fn project_row(r: &rusqlite::Row) -> rusqlite::Result<ProjectInfo> {
        Ok(ProjectInfo { id: r.get::<_, i64>(0)? as u64, name: r.get(1)?, root: r.get(2)?, kind: project_kind(&r.get::<_, String>(3)?) })
    }

    pub fn project(&self, id: u64) -> anyhow::Result<Option<ProjectInfo>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row("SELECT id, name, root, kind FROM projects WHERE id = ?1", [id as i64], Self::project_row).optional()?)
    }

    pub fn project_by_root(&self, root: &str) -> anyhow::Result<Option<ProjectInfo>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row("SELECT id, name, root, kind FROM projects WHERE root = ?1", [root], Self::project_row).optional()?)
    }

    pub fn projects(&self) -> anyhow::Result<Vec<ProjectInfo>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT id, name, root, kind FROM projects ORDER BY name")?;
        let rows = st.query_map([], Self::project_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 프로젝트를 지운다. 워크스페이스는 외래 키로 함께 지워지고, 워크스페이스에 딸린 코멘트·포트·스케줄도 지운다.
    pub fn set_project_name(&self, id: u64, name: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE projects SET name = ?2 WHERE id = ?1", params![id as i64, name])?;
        Ok(())
    }

    pub fn delete_project(&self, id: u64) -> anyhow::Result<()> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        for table in ["comments", "port_leases", "schedules"] {
            tx.execute(&format!("DELETE FROM {table} WHERE workspace_id IN (SELECT id FROM workspaces WHERE project_id = ?1)"), [id as i64])?;
        }
        // 지운 프로젝트의 중단된 에이전트는 재개 목록에 남기지 않는다
        tx.execute("UPDATE sessions_meta SET state = 'dismissed' WHERE state = 'interrupted' AND workspace_id IN (SELECT id FROM workspaces WHERE project_id = ?1)", [id as i64])?;
        tx.execute("DELETE FROM projects WHERE id = ?1", [id as i64])?;
        tx.commit()?;
        Ok(())
    }

    // ---------- workspaces ----------

    #[allow(clippy::too_many_arguments)]
    pub fn insert_workspace(
        &self,
        project_id: u64,
        name: &str,
        slug: &str,
        branch: Option<&str>,
        path: &str,
        kind: WorkspaceKind,
    ) -> anyhow::Result<WorkspaceInfo> {
        let c = self.conn.lock().unwrap();
        let k = match kind {
            WorkspaceKind::Local => "local",
            WorkspaceKind::Worktree => "worktree",
        };
        c.execute(
            "INSERT INTO workspaces (project_id, name, slug, branch, path, kind, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![project_id as i64, name, slug, branch, path, k, now()],
        )?;
        Ok(WorkspaceInfo {
            id: c.last_insert_rowid() as u64,
            project_id,
            name: name.into(),
            slug: slug.into(),
            branch: branch.map(Into::into),
            path: path.into(),
            kind,
            archived: false,
        })
    }

    fn ws_row(r: &rusqlite::Row) -> rusqlite::Result<WorkspaceInfo> {
        Ok(WorkspaceInfo {
            id: r.get::<_, i64>(0)? as u64,
            project_id: r.get::<_, i64>(1)? as u64,
            name: r.get(2)?,
            slug: r.get(3)?,
            branch: r.get(4)?,
            path: r.get(5)?,
            kind: ws_kind(&r.get::<_, String>(6)?),
            archived: r.get::<_, i64>(7)? != 0,
        })
    }

    const WS_COLS: &'static str = "id, project_id, name, slug, branch, path, kind, archived";

    pub fn workspace(&self, id: u64) -> anyhow::Result<Option<WorkspaceInfo>> {
        let c = self.conn.lock().unwrap();
        let q = format!("SELECT {} FROM workspaces WHERE id = ?1", Self::WS_COLS);
        Ok(c.query_row(&q, [id as i64], Self::ws_row).optional()?)
    }

    pub fn workspaces(&self, include_archived: bool) -> anyhow::Result<Vec<WorkspaceInfo>> {
        let c = self.conn.lock().unwrap();
        let q = format!(
            "SELECT {} FROM workspaces {} ORDER BY project_id, kind DESC, name",
            Self::WS_COLS,
            if include_archived { "" } else { "WHERE archived = 0" }
        );
        let mut st = c.prepare(&q)?;
        let rows = st.query_map([], Self::ws_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn active_workspace_by_path(&self, path: &str) -> anyhow::Result<Option<WorkspaceInfo>> {
        let c = self.conn.lock().unwrap();
        let q = format!("SELECT {} FROM workspaces WHERE path = ?1 AND archived = 0", Self::WS_COLS);
        Ok(c.query_row(&q, [path], Self::ws_row).optional()?)
    }

    pub fn local_workspace(&self, project_id: u64) -> anyhow::Result<Option<WorkspaceInfo>> {
        let c = self.conn.lock().unwrap();
        let q = format!("SELECT {} FROM workspaces WHERE project_id = ?1 AND kind = 'local' AND archived = 0", Self::WS_COLS);
        Ok(c.query_row(&q, [project_id as i64], Self::ws_row).optional()?)
    }

    pub fn set_archived(&self, id: u64, archived: bool) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE workspaces SET archived = ?2 WHERE id = ?1", params![id as i64, archived as i64])?;
        Ok(())
    }

    pub fn set_workspace_name(&self, id: u64, name: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE workspaces SET name = ?2 WHERE id = ?1", params![id as i64, name])?;
        Ok(())
    }

    pub fn set_branch(&self, id: u64, branch: Option<&str>) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE workspaces SET branch = ?2 WHERE id = ?1", params![id as i64, branch])?;
        Ok(())
    }

    // ---------- review comments ----------

    #[allow(clippy::too_many_arguments)]
    pub fn add_comment(&self, ws: u64, path: &str, start: u32, end: u32, quote: &str, body: &str) -> anyhow::Result<u64> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO comments (workspace_id, path, line_start, line_end, quote, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![ws as i64, path, start, end, quote, body, now()],
        )?;
        Ok(c.last_insert_rowid() as u64)
    }

    pub fn comments(&self, ws: u64, state: Option<&str>) -> anyhow::Result<Vec<serde_json::Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, path, line_start, line_end, quote, body, state, sent_to, created_at FROM comments WHERE workspace_id = ?1 AND (?2 IS NULL OR state = ?2) ORDER BY path, line_start, id",
        )?;
        let rows = st.query_map(params![ws as i64, state], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?, "path": r.get::<_, String>(1)?, "line_start": r.get::<_, i64>(2)?, "line_end": r.get::<_, i64>(3)?,
                "quote": r.get::<_, String>(4)?, "body": r.get::<_, String>(5)?, "state": r.get::<_, String>(6)?,
                "sent_to": r.get::<_, Option<i64>>(7)?, "created_at": r.get::<_, i64>(8)?,
            }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn update_comment(&self, id: u64, body: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE comments SET body = ?2 WHERE id = ?1", params![id as i64, body])?;
        Ok(())
    }

    pub fn delete_comment(&self, id: u64) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("DELETE FROM comments WHERE id = ?1", params![id as i64])?;
        Ok(())
    }

    pub fn mark_sent(&self, ids: &[u64], session: u64) -> anyhow::Result<()> {
        let c = self.conn.lock().unwrap();
        for id in ids {
            c.execute("UPDATE comments SET state = 'sent', sent_to = ?2 WHERE id = ?1", params![*id as i64, session as i64])?;
        }
        Ok(())
    }

    // ---------- ports ----------

    pub fn port_leases(&self, ws: u64) -> anyhow::Result<Vec<(String, u16)>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT name, port FROM port_leases WHERE workspace_id = ?1 ORDER BY port")?;
        let rows = st.query_map([ws as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u16)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn all_leased_ports(&self) -> anyhow::Result<std::collections::HashSet<u16>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare("SELECT port FROM port_leases")?;
        let rows = st.query_map([], |r| Ok(r.get::<_, i64>(0)? as u16))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn lease_port(&self, ws: u64, name: &str, port: u16) -> anyhow::Result<()> {
        self.conn
            .lock()
            .unwrap()
            .execute("INSERT OR REPLACE INTO port_leases (workspace_id, name, port) VALUES (?1, ?2, ?3)", params![ws as i64, name, port as i64])?;
        Ok(())
    }

    pub fn release_ports(&self, ws: u64) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("DELETE FROM port_leases WHERE workspace_id = ?1", [ws as i64])?;
        Ok(())
    }

    // ---------- trust ----------

    pub fn trusted_hash(&self, root: &str) -> anyhow::Result<Option<String>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row("SELECT hash FROM trust WHERE root = ?1", [root], |r| r.get(0)).optional()?)
    }

    pub fn set_trust(&self, root: &str, hash: &str) -> anyhow::Result<()> {
        self.conn
            .lock()
            .unwrap()
            .execute("INSERT OR REPLACE INTO trust (root, hash, trusted_at) VALUES (?1, ?2, ?3)", params![root, hash, now()])?;
        Ok(())
    }

    // ---------- 세션 기록 (재개용) ----------

    pub fn record_session(&self, id: u64, ws: Option<u64>, profile: Option<&str>, name: &str, cwd: &str, kind: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO sessions_meta (id, workspace_id, profile, name, cwd, kind, state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'running', ?7)",
            params![id as i64, ws.map(|w| w as i64), profile, name, cwd, kind, now()],
        )?;
        Ok(())
    }

    pub fn set_session_state(&self, id: u64, state: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE sessions_meta SET state = ?2 WHERE id = ?1", params![id as i64, state])?;
        Ok(())
    }

    /// 셸 세션 안에서 돌고 있는 에이전트를 기록한다 (None = 셸로 돌아옴). 대화 ID는 비운다.
    pub fn set_shell_agent(&self, id: u64, profile: Option<&str>) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE sessions_meta SET profile = ?2, agent_session_id = NULL WHERE id = ?1 AND kind = 'shell'", params![id as i64, profile])?;
        Ok(())
    }

    pub fn set_agent_session_id(&self, id: u64, agent_sid: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE sessions_meta SET agent_session_id = ?2 WHERE id = ?1", params![id as i64, agent_sid])?;
        Ok(())
    }

    pub fn mark_running_interrupted(&self) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE sessions_meta SET state = 'interrupted' WHERE state = 'running'", [])?;
        Ok(())
    }

    pub fn max_session_id(&self) -> anyhow::Result<u64> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row("SELECT COALESCE(MAX(id), 0) FROM sessions_meta", [], |r| r.get::<_, i64>(0))? as u64)
    }

    /// 재개할 수 있는 중단된 에이전트 세션
    pub fn resumable(&self) -> anyhow::Result<Vec<serde_json::Value>> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            // 셸 세션은 그 안에서 에이전트가 돌고 있을 때만 profile이 채워진다 (데몬이 꺼질 때 에이전트가 떠 있었으면 재개 후보)
            "SELECT id, workspace_id, profile, CASE WHEN kind = 'shell' THEN profile || ' (' || name || ')' ELSE name END, cwd, agent_session_id, created_at FROM sessions_meta WHERE state = 'interrupted' AND kind IN ('agent', 'shell') AND profile IS NOT NULL ORDER BY id DESC LIMIT 50",
        )?;
        let rows = st.query_map([], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?, "workspace_id": r.get::<_, Option<i64>>(1)?, "profile": r.get::<_, Option<String>>(2)?,
                "name": r.get::<_, String>(3)?, "cwd": r.get::<_, String>(4)?, "agent_session_id": r.get::<_, Option<String>>(5)?,
                "created_at": r.get::<_, i64>(6)?,
            }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn session_meta(&self, id: u64) -> anyhow::Result<Option<serde_json::Value>> {
        Ok(self.resumable()?.into_iter().find(|v| v["id"].as_u64() == Some(id)))
    }

    // ---------- 스케줄·하트비트 ----------

    #[allow(clippy::too_many_arguments)]
    pub fn add_schedule(
        &self,
        kind: &str,
        cron: &str,
        prompt: &str,
        profile: Option<&str>,
        ws: Option<u64>,
        session: Option<u64>,
        new_worktree: bool,
        max_runs: Option<u64>,
        next_run: i64,
    ) -> anyhow::Result<u64> {
        let c = self.conn.lock().unwrap();
        c.execute(
            "INSERT INTO schedules (kind, cron, prompt, profile, workspace_id, session_id, new_worktree, max_runs, next_run, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![kind, cron, prompt, profile, ws.map(|v| v as i64), session.map(|v| v as i64), new_worktree as i64, max_runs.map(|v| v as i64), next_run, now()],
        )?;
        Ok(c.last_insert_rowid() as u64)
    }

    fn schedule_rows(&self, where_: &str, p: &[&dyn rusqlite::ToSql]) -> anyhow::Result<Vec<serde_json::Value>> {
        let c = self.conn.lock().unwrap();
        let q = format!(
            "SELECT id, kind, cron, prompt, profile, workspace_id, session_id, new_worktree, max_runs, runs, enabled, next_run, last_run, last_result FROM schedules {where_} ORDER BY id"
        );
        let mut st = c.prepare(&q)?;
        let rows = st.query_map(p, |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?, "kind": r.get::<_, String>(1)?, "cron": r.get::<_, String>(2)?, "prompt": r.get::<_, String>(3)?,
                "profile": r.get::<_, Option<String>>(4)?, "workspace_id": r.get::<_, Option<i64>>(5)?, "session_id": r.get::<_, Option<i64>>(6)?,
                "new_worktree": r.get::<_, i64>(7)? != 0, "max_runs": r.get::<_, Option<i64>>(8)?, "runs": r.get::<_, i64>(9)?,
                "enabled": r.get::<_, i64>(10)? != 0, "next_run": r.get::<_, i64>(11)?, "last_run": r.get::<_, Option<i64>>(12)?,
                "last_result": r.get::<_, Option<String>>(13)?,
            }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn schedules(&self) -> anyhow::Result<Vec<serde_json::Value>> {
        self.schedule_rows("", &[])
    }

    pub fn schedule(&self, id: u64) -> anyhow::Result<Option<serde_json::Value>> {
        Ok(self.schedule_rows("WHERE id = ?1", &[&(id as i64)])?.into_iter().next())
    }

    pub fn due_schedules(&self, now_ts: i64) -> anyhow::Result<Vec<serde_json::Value>> {
        self.schedule_rows("WHERE enabled = 1 AND next_run <= ?1 AND (max_runs IS NULL OR runs < max_runs)", &[&now_ts])
    }

    pub fn schedule_ran(&self, id: u64, at: i64, next: i64) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE schedules SET runs = runs + 1, last_run = ?2, next_run = ?3 WHERE id = ?1", params![id as i64, at, next])?;
        Ok(())
    }

    pub fn schedule_log(&self, id: u64, msg: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE schedules SET last_result = ?2 WHERE id = ?1", params![id as i64, msg])?;
        Ok(())
    }

    pub fn set_schedule_enabled(&self, id: u64, enabled: bool, next: i64) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE schedules SET enabled = ?2, next_run = ?3 WHERE id = ?1", params![id as i64, enabled as i64, next])?;
        Ok(())
    }

    pub fn delete_schedule(&self, id: u64) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("DELETE FROM schedules WHERE id = ?1", [id as i64])?;
        Ok(())
    }

    pub fn layout(&self, id: u64) -> anyhow::Result<Option<String>> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row("SELECT layout FROM workspaces WHERE id = ?1", [id as i64], |r| r.get(0)).optional()?.flatten())
    }

    pub fn set_layout(&self, id: u64, layout: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute("UPDATE workspaces SET layout = ?2 WHERE id = ?1", params![id as i64, layout])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_project_ids_are_not_reused() {
        let s = Store::in_memory().unwrap();
        let p1 = s.insert_project("p1", "/p1", ProjectKind::Git).unwrap();
        let w1 = s.insert_workspace(p1.id, "main", "p1", Some("main"), "/p1", WorkspaceKind::Local).unwrap();
        s.add_comment(w1.id, "a.rs", 1, 1, "", "고쳐").unwrap();
        s.lease_port(w1.id, "web", 4100).unwrap();
        s.add_schedule("agent", "* * * * *", "hi", None, Some(w1.id), None, false, None, 0).unwrap();
        s.delete_project(p1.id).unwrap();
        assert!(s.comments(w1.id, None).unwrap().is_empty());
        assert!(s.port_leases(w1.id).unwrap().is_empty());
        assert!(s.schedules().unwrap().is_empty());

        let p2 = s.insert_project("p2", "/p2", ProjectKind::Git).unwrap();
        let w2 = s.insert_workspace(p2.id, "main", "p2", Some("main"), "/p2", WorkspaceKind::Local).unwrap();
        assert_ne!(p2.id, p1.id);
        assert_ne!(w2.id, w1.id);
        assert!(s.comments(w2.id, None).unwrap().is_empty());
    }

    #[test]
    fn migrates_v5_tables_to_autoincrement() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("state.db");
        {
            let c = Connection::open(&db).unwrap();
            c.execute_batch(
                r#"
                CREATE TABLE projects (id INTEGER PRIMARY KEY, name TEXT NOT NULL, root TEXT NOT NULL UNIQUE, kind TEXT NOT NULL, created_at INTEGER NOT NULL);
                CREATE TABLE workspaces (id INTEGER PRIMARY KEY, project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                    name TEXT NOT NULL, slug TEXT NOT NULL, branch TEXT, path TEXT NOT NULL, kind TEXT NOT NULL,
                    archived INTEGER NOT NULL DEFAULT 0, layout TEXT, created_at INTEGER NOT NULL);
                CREATE INDEX workspaces_path ON workspaces(path);
                CREATE TABLE comments (id INTEGER PRIMARY KEY, workspace_id INTEGER NOT NULL, path TEXT NOT NULL, line_start INTEGER NOT NULL,
                    line_end INTEGER NOT NULL, quote TEXT NOT NULL DEFAULT '', body TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'draft',
                    sent_to INTEGER, created_at INTEGER NOT NULL);
                CREATE TABLE port_leases (workspace_id INTEGER NOT NULL, name TEXT NOT NULL, port INTEGER NOT NULL UNIQUE, PRIMARY KEY (workspace_id, name));
                CREATE TABLE sessions_meta (id INTEGER PRIMARY KEY, workspace_id INTEGER, profile TEXT, name TEXT NOT NULL, cwd TEXT NOT NULL,
                    kind TEXT NOT NULL, agent_session_id TEXT, state TEXT NOT NULL DEFAULT 'running', created_at INTEGER NOT NULL);
                CREATE TABLE schedules (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, cron TEXT NOT NULL, prompt TEXT NOT NULL, profile TEXT,
                    workspace_id INTEGER, session_id INTEGER, new_worktree INTEGER NOT NULL DEFAULT 0, max_runs INTEGER,
                    runs INTEGER NOT NULL DEFAULT 0, enabled INTEGER NOT NULL DEFAULT 1, next_run INTEGER NOT NULL, last_run INTEGER,
                    last_result TEXT, created_at INTEGER NOT NULL);
                INSERT INTO projects VALUES (1, 'p', '/p', 'git', 0);
                INSERT INTO workspaces (id, project_id, name, slug, path, kind, layout, created_at) VALUES (1, 1, 'main', 'p', '/p', 'local', 'L', 0);
                INSERT INTO workspaces (id, project_id, name, slug, path, kind, created_at) VALUES (2, 1, 'feat', 'feat', '/wt', 'worktree', 0);
                -- 지워진 워크스페이스 5를 가리키는 고아 코멘트
                INSERT INTO comments (workspace_id, path, line_start, line_end, body, created_at) VALUES (5, 'a.rs', 1, 1, 'old', 0);
                PRAGMA user_version = 5;
                "#,
            )
            .unwrap();
        }
        let s = Store::open(&db).unwrap();
        assert_eq!(s.workspaces(true).unwrap().len(), 2);
        assert_eq!(s.layout(1).unwrap().as_deref(), Some("L"));
        let w = s.insert_workspace(1, "x", "x", None, "/x", WorkspaceKind::Worktree).unwrap();
        assert_eq!(w.id, 6, "고아 행이 가리키는 id 다음부터 발급");
        // 외래 키 연쇄 삭제가 그대로 동작한다
        s.delete_project(1).unwrap();
        assert!(s.workspaces(true).unwrap().is_empty());
        drop(s);
        // 다시 열어도 마이그레이션이 반복되지 않는다
        let s = Store::open(&db).unwrap();
        assert!(s.projects().unwrap().is_empty());
    }
}
