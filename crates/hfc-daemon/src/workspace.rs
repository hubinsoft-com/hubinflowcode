// 프로젝트·워크스페이스 관리: 등록, worktree 생성/아카이브, 경로 → 워크스페이스 해석
use std::path::{Path, PathBuf};

use hfc_proto::rpc::RpcError;
use hfc_proto::types::{ProjectInfo, ProjectKind, WorkspaceInfo, WorkspaceKind};

use crate::git;
use crate::paths::HfcPaths;
use crate::repo_config::RepoConfig;
use crate::store::Store;

pub type WsResult<T> = Result<T, RpcError>;

fn internal(e: impl std::fmt::Display) -> RpcError {
    RpcError::new(RpcError::INTERNAL, e.to_string())
}

fn not_found(what: &str) -> RpcError {
    RpcError::new(RpcError::NOT_FOUND, what.to_string())
}

/// 브랜치·폴더 이름을 파일 시스템·환경변수에 안전한 slug로 바꾼다.
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() { "ws".into() } else { out }
}

fn canonical(p: &Path) -> PathBuf {
    crate::platform::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn dir_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
}

pub struct Workspaces<'a> {
    pub store: &'a Store,
    pub paths: &'a HfcPaths,
}

/// open 해석 결과
pub struct Resolved {
    pub project: ProjectInfo,
    pub workspace: WorkspaceInfo,
    /// 워크스페이스 기준 상대 파일 경로 (경로가 파일이었을 때)
    pub file: Option<String>,
    pub created: bool,
}

impl<'a> Workspaces<'a> {
    pub fn project(&self, id: u64) -> WsResult<ProjectInfo> {
        self.store.project(id).map_err(internal)?.ok_or_else(|| not_found(&format!("no project {id}")))
    }

    pub fn workspace(&self, id: u64) -> WsResult<WorkspaceInfo> {
        self.store.workspace(id).map_err(internal)?.ok_or_else(|| not_found(&format!("no workspace {id}")))
    }

    /// 워크스페이스의 표시 이름만 바꾼다 (경로·slug·브랜치는 그대로).
    pub fn rename(&self, id: u64, name: &str) -> WsResult<WorkspaceInfo> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
            return Err(RpcError::new(RpcError::INVALID_PARAMS, "workspace name must be 1-100 characters without control characters"));
        }
        self.workspace(id)?;
        self.store.set_workspace_name(id, name).map_err(internal)?;
        self.workspace(id)
    }

    /// 프로젝트의 표시 이름만 바꾼다 (루트·worktree 경로는 폴더 이름 기준이라 그대로).
    pub fn rename_project(&self, id: u64, name: &str) -> WsResult<ProjectInfo> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
            return Err(RpcError::new(RpcError::INVALID_PARAMS, "project name must be 1-100 characters without control characters"));
        }
        self.store.project(id).map_err(internal)?.ok_or_else(|| not_found(&format!("no project {id}")))?;
        self.store.set_project_name(id, name).map_err(internal)?;
        self.store.project(id).map_err(internal)?.ok_or_else(|| not_found(&format!("no project {id}")))
    }

    /// 브랜치가 바뀌었으면 기록한다. 이름이 이전 브랜치 그대로(사용자가 바꾸지 않음)면 이름도 새 브랜치로 따라간다.
    /// 바뀐 것이 있으면 갱신된 워크스페이스를 돌려준다.
    pub fn apply_branch(&self, ws: &WorkspaceInfo, branch: Option<String>) -> WsResult<Option<WorkspaceInfo>> {
        if branch == ws.branch {
            return Ok(None);
        }
        self.store.set_branch(ws.id, branch.as_deref()).map_err(internal)?;
        if let (Some(old), Some(new)) = (&ws.branch, &branch) {
            if &ws.name == old {
                self.store.set_workspace_name(ws.id, new).map_err(internal)?;
            }
        }
        Ok(Some(self.workspace(ws.id)?))
    }

    /// 디렉터리를 프로젝트로 등록한다 (이미 있으면 그대로 반환). git이면 메인 저장소 루트를 쓴다.
    pub fn add_project(&self, dir: &Path) -> WsResult<ProjectInfo> {
        let dir = canonical(dir);
        if !dir.is_dir() {
            return Err(RpcError::new(RpcError::INVALID_PARAMS, format!("not a directory: {}", dir.display())));
        }
        let (root, kind) = match git::main_root(&dir) {
            Some(r) => (canonical(&r), ProjectKind::Git),
            None => (dir.clone(), ProjectKind::Folder),
        };
        let root_s = root.to_string_lossy().into_owned();
        if let Some(p) = self.store.project_by_root(&root_s).map_err(internal)? {
            return Ok(p);
        }
        self.store.insert_project(&dir_name(&root), &root_s, kind).map_err(internal)
    }

    /// 프로젝트의 local 워크스페이스 (없으면 만든다).
    pub fn ensure_local(&self, project: &ProjectInfo) -> WsResult<(WorkspaceInfo, bool)> {
        if let Some(ws) = self.store.local_workspace(project.id).map_err(internal)? {
            // 브랜치가 바뀌었을 수 있으니 갱신
            let branch = git::current_branch(Path::new(&ws.path));
            return Ok((self.apply_branch(&ws, branch)?.unwrap_or(ws), false));
        }
        let root = Path::new(&project.root);
        let branch = if project.kind == ProjectKind::Git { git::current_branch(root) } else { None };
        let name = branch.clone().unwrap_or_else(|| project.name.clone());
        let ws = self
            .store
            .insert_workspace(project.id, &name, &slugify(&dir_name(Path::new(&project.root))), branch.as_deref(), &project.root, WorkspaceKind::Local)
            .map_err(internal)?;
        Ok((ws, true))
    }

    /// 새 브랜치로 worktree 워크스페이스를 만든다.
    pub fn create_worktree(&self, project: &ProjectInfo, branch: &str, base: Option<&str>) -> WsResult<WorkspaceInfo> {
        if project.kind != ProjectKind::Git {
            return Err(RpcError::new(RpcError::INVALID_PARAMS, "worktree requires a git project"));
        }
        let root = PathBuf::from(&project.root);
        let cfg = RepoConfig::load(&root).map_err(internal)?;
        let slug = slugify(branch);
        // 프로젝트 이름은 바꿀 수 있으므로 경로는 폴더 이름에서 만든다 (처음 등록할 때 이름 = 폴더 이름)
        let path = self.paths.worktrees().join(slugify(&dir_name(&root))).join(&slug);
        if path.exists() {
            return Err(RpcError::new(RpcError::CONFLICT, format!("path already exists: {}", path.display())));
        }
        std::fs::create_dir_all(path.parent().unwrap()).map_err(internal)?;
        let path_s = path.to_string_lossy().into_owned();

        let new_branch = !git::branch_exists(&root, branch);
        let res = if !new_branch {
            git::git(&root, &["worktree", "add", &path_s, branch])
        } else {
            let base = base.map(str::to_string).or(cfg.workspace.base.clone()).unwrap_or_else(|| "HEAD".into());
            git::git(&root, &["worktree", "add", "-b", branch, &path_s, &base])
        };
        res.map_err(|e| RpcError::new(RpcError::CONFLICT, e.to_string()))?;
        let path = canonical(&path);

        // worktree add 이후 실패하면 worktree(와 이번에 만든 브랜치)를 되돌려 같은 이름으로 다시 시도할 수 있게 한다
        let rollback = |e: RpcError| {
            let _ = git::git(&root, &["worktree", "remove", "--force", &path_s]);
            if new_branch {
                let _ = git::git(&root, &["branch", "-D", branch]);
            }
            e
        };
        bootstrap(&root, &path, &cfg).map_err(internal).map_err(rollback)?;

        let ws = self
            .store
            .insert_workspace(project.id, branch, &slug, Some(branch), &path.to_string_lossy(), WorkspaceKind::Worktree)
            .map_err(internal)
            .map_err(rollback)?;
        self.store.log_event("workspace.created", &format!("ws:{}", ws.id), &serde_json::json!({ "branch": branch }));
        Ok(ws)
    }

    /// 워크스페이스를 아카이브한다. worktree면 미커밋 변경을 확인하고 제거한다.
    pub fn archive(&self, ws: &WorkspaceInfo, force: bool, delete_branch: bool) -> WsResult<()> {
        // hfc가 만든 worktree(~/.hfc/worktrees 아래)만 지운다. 사용자가 직접 만든 worktree는 등록만 해제한다.
        let owned = Path::new(&ws.path).starts_with(self.paths.worktrees())
            || crate::platform::canonicalize(&self.paths.worktrees()).map(|w| Path::new(&ws.path).starts_with(w)).unwrap_or(false);
        if ws.kind == WorkspaceKind::Worktree && owned {
            let path = Path::new(&ws.path);
            let project = self.project(ws.project_id)?;
            let root = Path::new(&project.root);
            if path.exists() {
                if !force && git::is_dirty(path).unwrap_or(false) {
                    return Err(RpcError::new(
                        RpcError::CONFLICT,
                        format!("workspace '{}' has uncommitted changes (use force to discard)", ws.name),
                    ));
                }
                let mut args = vec!["worktree", "remove"];
                if force {
                    args.push("--force");
                }
                args.push(&ws.path);
                if let Err(e) = git::git(root, &args) {
                    // 서브모듈이 있는 worktree는 깨끗해도 git이 --force 없이 지우지 않는다 — 변경이 없음을 확인했으면 --force로 다시 시도
                    let clean_submodules = !force && e.to_string().contains("submodule") && matches!(git::is_dirty(path), Ok(false));
                    if !clean_submodules || git::git(root, &["worktree", "remove", "--force", &ws.path]).is_err() {
                        return Err(RpcError::new(RpcError::CONFLICT, e.to_string()));
                    }
                }
            } else {
                let _ = git::git(root, &["worktree", "prune"]);
            }
            if delete_branch {
                if let Some(b) = &ws.branch {
                    let _ = git::git(root, &["branch", if force { "-D" } else { "-d" }, b]);
                }
            }
        }
        self.store.set_archived(ws.id, true).map_err(internal)?;
        self.store.log_event("workspace.archived", &format!("ws:{}", ws.id), &serde_json::json!({ "force": force }));
        Ok(())
    }

    /// 경로를 프로젝트·워크스페이스로 해석한다 (`hfc open`의 핵심).
    pub fn resolve_open(&self, path: &Path, new_branch: Option<&str>) -> WsResult<Resolved> {
        let path = canonical(path);
        if !path.exists() {
            return Err(RpcError::new(RpcError::NOT_FOUND, format!("no such path: {}", path.display())));
        }
        let (dir, file_abs) = if path.is_file() { (path.parent().unwrap().to_path_buf(), Some(path.clone())) } else { (path.clone(), None) };

        let mut created = false;
        // 1) 이미 아는 워크스페이스(특히 hfc worktree) 안이면 그것.
        let top = git::toplevel(&dir).map(|p| canonical(&p));
        let existing = match &top {
            Some(t) => self.store.active_workspace_by_path(&t.to_string_lossy()).map_err(internal)?,
            None => None,
        };
        let (project, mut workspace) = match existing {
            Some(ws) => (self.project(ws.project_id)?, ws),
            None => {
                let before = self.store.projects().map_err(internal)?.len();
                let project = match &top {
                    Some(t) => self.add_project(t)?,
                    None => self.add_project(&dir)?,
                };
                created |= self.store.projects().map_err(internal)?.len() != before;
                let (ws, c) = match &top {
                    // hfc가 만들지 않은 git worktree 안이면 메인 체크아웃이 아니라 그 worktree를 워크스페이스로 등록한다
                    Some(t) if t.to_string_lossy() != project.root => {
                        let branch = git::current_branch(t);
                        let name = branch.clone().unwrap_or_else(|| dir_name(t));
                        let ws = self
                            .store
                            .insert_workspace(project.id, &name, &slugify(&name), branch.as_deref(), &t.to_string_lossy(), WorkspaceKind::Worktree)
                            .map_err(internal)?;
                        (ws, true)
                    }
                    _ => self.ensure_local(&project)?,
                };
                created |= c;
                (project, ws)
            }
        };
        if let Some(b) = new_branch {
            workspace = self.create_worktree(&project, b, None)?;
            created = true;
        }
        let file = file_abs.and_then(|f| {
            // 새 worktree로 열었으면 같은 상대 경로를 그쪽에서 쓴다.
            let base = top.clone().unwrap_or_else(|| PathBuf::from(&project.root));
            f.strip_prefix(&base).ok().map(crate::platform::path_str)
        });
        Ok(Resolved { project, workspace, file, created })
    }
}

/// worktree 부트스트랩: include 복사, share 심볼릭 링크.
fn bootstrap(root: &Path, wt: &Path, cfg: &RepoConfig) -> std::io::Result<()> {
    for rel in &cfg.worktree.include {
        let src = root.join(rel);
        let dst = wt.join(rel);
        if !src.exists() || dst.exists() {
            continue;
        }
        if let Some(p) = dst.parent() {
            std::fs::create_dir_all(p)?;
        }
        if src.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    for rel in &cfg.worktree.share {
        let src = root.join(rel);
        let dst = wt.join(rel);
        if !src.exists() || dst.exists() || dst.is_symlink() {
            continue;
        }
        if let Some(p) = dst.parent() {
            std::fs::create_dir_all(p)?;
        }
        crate::platform::symlink(&src, &dst)?;
    }
    Ok(())
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &to)?;
        } else {
            std::fs::copy(e.path(), to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::slugify;

    #[test]
    fn slugs() {
        assert_eq!(slugify("feat/login"), "feat-login");
        assert_eq!(slugify("Fix  Cache!!"), "fix-cache");
        assert_eq!(slugify("한글"), "ws");
    }

    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        let o = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }

    fn make_repo(base: &Path, name: &str) -> PathBuf {
        let r = base.join(name);
        std::fs::create_dir_all(r.join("src")).unwrap();
        sh(&r, &["init", "-q", "-b", "main"]);
        sh(&r, &["config", "user.email", "t@e"]);
        sh(&r, &["config", "user.name", "t"]);
        std::fs::write(r.join("src/x.rs"), "fn x() {}\n").unwrap();
        sh(&r, &["add", "."]);
        sh(&r, &["commit", "-qm", "init"]);
        crate::platform::canonicalize(&r).unwrap()
    }

    #[test]
    fn open_in_foreign_worktree_uses_that_worktree() {
        let d = tempfile::tempdir().unwrap();
        let base = crate::platform::canonicalize(d.path()).unwrap();
        let repo = make_repo(&base, "repo");
        sh(&repo, &["worktree", "add", "-q", "-b", "other", base.join("repo-wt2").to_str().unwrap()]);
        let wt2 = base.join("repo-wt2");
        let (store, paths) = (Store::in_memory().unwrap(), HfcPaths::new(base.join("hfc")));
        let w = Workspaces { store: &store, paths: &paths };

        let r = w.resolve_open(&wt2.join("src/x.rs"), None).unwrap();
        assert_eq!(r.project.root, crate::platform::path_str(&repo));
        assert_eq!(r.workspace.path, crate::platform::path_str(&wt2));
        assert_eq!(r.workspace.kind, WorkspaceKind::Worktree);
        assert_eq!(r.workspace.branch.as_deref(), Some("other"));
        assert_eq!(r.file.as_deref(), Some("src/x.rs"));
        assert!(r.created);
        // 다시 열면 같은 워크스페이스, 메인 체크아웃은 local 워크스페이스
        assert_eq!(w.resolve_open(&wt2, None).unwrap().workspace.id, r.workspace.id);
        let main = w.resolve_open(&repo.join("src/x.rs"), None).unwrap();
        assert_eq!(main.workspace.kind, WorkspaceKind::Local);
        assert_eq!(main.workspace.path, repo.to_string_lossy());
    }

    #[cfg(unix)]
    #[test]
    fn failed_bootstrap_rolls_back_worktree_and_branch() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return; // root는 권한 없는 파일도 읽을 수 있어 실패를 재현할 수 없다
        }
        let d = tempfile::tempdir().unwrap();
        let base = crate::platform::canonicalize(d.path()).unwrap();
        let repo = make_repo(&base, "repo");
        std::fs::write(repo.join("hfc.toml"), "[worktree]\ninclude = [\".secret\"]\n").unwrap();
        std::fs::write(repo.join(".secret"), "s\n").unwrap();
        std::fs::set_permissions(repo.join(".secret"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let (store, paths) = (Store::in_memory().unwrap(), HfcPaths::new(base.join("hfc")));
        let w = Workspaces { store: &store, paths: &paths };
        let p = w.add_project(&repo).unwrap();

        assert!(w.create_worktree(&p, "feat/x", None).is_err());
        let wt = paths.worktrees().join("repo").join("feat-x");
        assert!(!wt.exists(), "실패한 worktree 폴더가 남지 않는다");
        assert!(!git::branch_exists(&repo, "feat/x"), "이번에 만든 브랜치도 지운다");
        assert!(store.workspaces(true).unwrap().is_empty());

        // 원인을 고치면 같은 브랜치 이름으로 다시 만들 수 있다
        std::fs::set_permissions(repo.join(".secret"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let ws = w.create_worktree(&p, "feat/x", None).unwrap();
        assert_eq!(std::fs::read_to_string(Path::new(&ws.path).join(".secret")).unwrap(), "s\n");
    }

    #[test]
    fn archive_clean_worktree_with_submodule() {
        let d = tempfile::tempdir().unwrap();
        let base = crate::platform::canonicalize(d.path()).unwrap();
        let sub = make_repo(&base, "sub");
        let repo = make_repo(&base, "repo");
        sh(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", sub.to_str().unwrap(), "sub"]);
        sh(&repo, &["commit", "-qm", "add sub"]);
        let (store, paths) = (Store::in_memory().unwrap(), HfcPaths::new(base.join("hfc")));
        let w = Workspaces { store: &store, paths: &paths };
        let p = w.add_project(&repo).unwrap();
        let ws = w.create_worktree(&p, "feat/sub", None).unwrap();
        sh(Path::new(&ws.path), &["-c", "protocol.file.allow=always", "submodule", "update", "--init", "-q"]);
        assert!(!git::is_dirty(Path::new(&ws.path)).unwrap());

        w.archive(&ws, false, false).unwrap();
        assert!(!Path::new(&ws.path).exists());
        assert!(store.workspace(ws.id).unwrap().unwrap().archived);
    }
}

/// 워크스페이스의 브랜치를 주기적으로(기본 2초, HFC_BRANCH_TICK_MS) 확인한다.
/// 에이전트·터미널에서 checkout·merge 후 브랜치를 바꿔도 사이드바·제목줄이 따라가도록.
pub async fn branch_watch_loop(state: std::sync::Arc<crate::state::DaemonState>) {
    let ms = std::env::var("HFC_BRANCH_TICK_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2_000u64);
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(ms));
    loop {
        tick.tick().await;
        let st = state.clone();
        let changed = tokio::task::spawn_blocking(move || {
            let w = st.workspaces();
            let mut out = Vec::new();
            for ws in st.store.workspaces(false).unwrap_or_default() {
                // 일반 폴더 등 git이 아니면 건드리지 않는다
                let Some(branch) = git::head_branch(Path::new(&ws.path)) else { continue };
                if let Ok(Some(u)) = w.apply_branch(&ws, branch) {
                    out.push(u);
                }
            }
            out
        })
        .await
        .unwrap_or_default();
        for ws in changed {
            if let Ok(v) = serde_json::to_value(&ws) {
                state.broadcast(hfc_proto::types::ws_events::WORKSPACE_UPDATED, v);
            }
        }
    }
}
