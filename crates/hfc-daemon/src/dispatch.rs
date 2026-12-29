// RPC 메서드 이름 → 처리 함수 연결, 세션 신호 → 클라이언트 알림 변환
use std::sync::Arc;

use hfc_proto::rpc::RpcError;
use hfc_proto::types::{
    ArchiveWorkspaceParams, AttachParams, CreateWorkspaceParams, DaemonStatus, OpenParams, OpenResult, OpenWorkspaceEvent,
    ResizeParams, SendTextParams, SessionRef, SpawnParams, events, ws_events,
};
use hfc_proto::{BUILD_VERSION, PROTO_VERSION};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::server::{Conn, Origin};
use crate::session::{Session, SessionSignal};
use crate::state::DaemonState;
use crate::user_config::UserConfig;
use crate::status_engine;

pub type RpcResult = Result<Value, RpcError>;

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, e.to_string()))
}

fn internal(e: impl std::fmt::Display) -> RpcError {
    RpcError::new(RpcError::INTERNAL, e.to_string())
}

fn session(state: &DaemonState, id: u64) -> Result<Arc<Session>, RpcError> {
    state.sessions.get(id).ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, format!("no session {id}")))
}

/// 상태를 포함한 세션 정보
pub fn info(state: &DaemonState, s: &Session) -> hfc_proto::types::SessionInfo {
    let mut i = s.info();
    i.status = status_engine::status_of(state, s.id);
    i
}

fn to_value<T: serde::Serialize>(v: T) -> RpcResult {
    serde_json::to_value(v).map_err(internal)
}

pub async fn call(state: &Arc<DaemonState>, conn: &Arc<Conn>, method: &str, params: Value) -> RpcResult {
    if method.starts_with("serve.") && conn.origin != Origin::Local {
        return Err(RpcError::new(RpcError::INVALID_REQUEST, "원격 접속 설정은 그 컴퓨터에서만 바꿀 수 있습니다"));
    }
    match method {
        "ping" => Ok(json!("pong")),
        "daemon.status" => to_value(status(state)),
        "daemon.shutdown" => {
            let st = state.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                st.trigger_shutdown();
            });
            Ok(json!({ "ok": true }))
        }

        "serve.status" => Ok(state.serve.status()),
        "serve.enable" => {
            let on = params.get("on").and_then(Value::as_bool).ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "on required"))?;
            // lan을 주면 함께 바꾼다 (없으면 그대로)
            let lan = params.get("lan").and_then(Value::as_bool);
            if let Some(lan) = lan {
                state.serve.set_lan(lan).map_err(internal)?;
            }
            state.serve.set_enabled(on).map_err(internal)?;
            state.store.log_event("serve.enable", "", &json!({ "on": on, "lan": lan }));
            Ok(json!({}))
        }
        "serve.pair" => {
            let me = hfc_net::Identity::load_or_create(state.paths.home()).map_err(internal)?.fingerprint();
            let (code, addrs) = state.serve.start_pairing(&me).map_err(|e| RpcError::new(RpcError::CONFLICT, e))?;
            Ok(json!({ "code": code.to_string(), "addr": addrs[0], "addrs": addrs, "name": hfc_net::device_name() }))
        }
        "serve.revoke" => {
            let d = state.serve.revoke(&str_param(&params, "device")?).map_err(|e| RpcError::new(RpcError::NOT_FOUND, e))?;
            state.store.log_event("serve.revoked", &d.fingerprint.to_string(), &json!({ "name": d.name }));
            to_value(d)
        }

        "session.spawn" => to_value(spawn_internal(state, params).await?),
        "session.list" => to_value(state.sessions.list().iter().map(|s| info(state, s)).collect::<Vec<_>>()),
        "session.get" => {
            let p: SessionRef = parse(params)?;
            let s = session(state, p.session_id)?;
            to_value(info(state, &s))
        }
        "session.attach" => {
            let p: AttachParams = parse(params)?;
            let s = session(state, p.session_id)?;
            if let (Some(c), Some(r)) = (p.cols, p.rows) {
                s.resize(c, r).map_err(internal)?;
            }
            s.attach(conn.client_id, conn.tx.clone());
            to_value(info(state, &s))
        }
        "session.detach" => {
            let p: SessionRef = parse(params)?;
            session(state, p.session_id)?.detach(conn.client_id);
            Ok(json!({}))
        }
        "session.resize" => {
            let p: ResizeParams = parse(params)?;
            session(state, p.session_id)?.resize(p.cols, p.rows).map_err(internal)?;
            Ok(json!({}))
        }
        "session.send_text" => {
            let p: SendTextParams = parse(params)?;
            let s = session(state, p.session_id)?;
            tokio::task::spawn_blocking(move || s.send_text(&p.text, p.submit))
                .await
                .map_err(internal)?
                .map_err(internal)?;
            Ok(json!({}))
        }
        "session.read" => {
            let p: SessionRef = parse(params)?;
            to_value(session(state, p.session_id)?.screen_text())
        }
        "session.kill" => {
            let p: SessionRef = parse(params)?;
            session(state, p.session_id)?.kill();
            Ok(json!({}))
        }
        "session.busy" => {
            // 탭을 닫기 전에 물어볼지: 에이전트이거나, 셸 말고 다른 프로그램이 포그라운드에서 돌고 있으면 바쁨
            let p: SessionRef = parse(params)?;
            let s = session(state, p.session_id)?;
            if !s.is_running() {
                return Ok(json!({ "busy": false }));
            }
            let fg = s.foreground_pid();
            let child = fg.filter(|f| s.pid.map(|p| p as i32) != Some(*f));
            let command = child.and_then(crate::status::process_cmdline);
            let agent = s.profile.is_some() || status_engine::status_of(state, s.id).and_then(|st| st.agent).is_some();
            Ok(json!({ "busy": agent || child.is_some(), "command": command }))
        }
        "session.close" => {
            // 프로세스를 끝내고 목록에서도 지운다.
            let p: SessionRef = parse(params)?;
            let s = session(state, p.session_id)?;
            if s.is_running() {
                s.kill();
            }
            state.sessions.remove(p.session_id);
            status_engine::forget(state, p.session_id);
            state.broadcast(events::SESSION_UPDATED, json!({ "session_id": p.session_id, "removed": true }));
            Ok(json!({}))
        }
        "hook.report" => {
            let sid = params["session_id"].as_u64().ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "session_id"))?;
            let agent = params["agent"].as_str().unwrap_or("").to_string();
            let event = params["event"].as_str().unwrap_or("").to_string();
            let payload = params.get("payload").cloned().unwrap_or(Value::Null);
            status_engine::hook_report(state, sid, &agent, &event, &payload);
            Ok(json!({}))
        }
        "status.set" => {
            let sid = params["session_id"].as_u64().ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "session_id"))?;
            let st: hfc_proto::types::AgentState = serde_json::from_value(params["state"].clone()).map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, e.to_string()))?;
            status_engine::self_report(state, sid, st, params["detail"].as_str().map(str::to_string));
            Ok(json!({}))
        }
        "status.explain" => {
            let p: SessionRef = parse(params)?;
            let s = session(state, p.session_id)?;
            Ok(json!({ "text": status_engine::explain(state, &s) }))
        }
        "rules.reload" => {
            *state.rules.lock().unwrap() = crate::status::load_rules(&state.paths);
            Ok(json!({ "sets": state.rules.lock().unwrap().iter().map(|r| r.name.clone()).collect::<Vec<_>>() }))
        }
        "session.seen" => {
            let p: SessionRef = parse(params)?;
            status_engine::seen(state, p.session_id);
            Ok(json!({}))
        }
        "client.focus" => {
            let sid = params.get("session_id").and_then(Value::as_u64);
            let active = params.get("app_active").and_then(Value::as_bool).unwrap_or(true);
            state.set_focus(conn.client_id, sid, active);
            if let (Some(sid), true) = (sid, active) {
                status_engine::seen(state, sid);
            }
            Ok(json!({}))
        }
        "attention.list" => {
            let list = status_engine::attention(state);
            to_value(
                list.into_iter()
                    .filter_map(|(id, st, since)| {
                        let s = state.sessions.get(id)?;
                        Some(json!({ "session_id": id, "state": st, "since_ms": since, "workspace_id": s.workspace_id, "name": s.name }))
                    })
                    .collect::<Vec<_>>(),
            )
        }
        "fs.read" => {
            let path = str_param(&params, "path")?;
            to_value(blocking(move || crate::fs::read(&path)).await?)
        }
        "fs.write" => {
            let path = str_param(&params, "path")?;
            let content = str_param(&params, "content")?;
            let if_etag = params.get("if_etag").and_then(Value::as_str).map(str::to_string);
            let etag = blocking(move || crate::fs::write(&path, &content, if_etag.as_deref())).await?;
            Ok(json!({ "etag": etag }))
        }
        "fs.list" => {
            let path = str_param(&params, "path")?;
            to_value(blocking(move || crate::fs::list(&path)).await?)
        }
        "fs.create" => {
            let path = str_param(&params, "path")?;
            let is_dir = params.get("is_dir").and_then(Value::as_bool).unwrap_or(false);
            blocking(move || crate::fs::create(&path, is_dir)).await?;
            Ok(json!({}))
        }
        "fs.rename" => {
            let from = str_param(&params, "from")?;
            let to = str_param(&params, "to")?;
            blocking(move || crate::fs::rename(&from, &to)).await?;
            Ok(json!({}))
        }
        "fs.copy" => {
            let from = str_param(&params, "from")?;
            let to_dir = str_param(&params, "to_dir")?;
            let path = blocking(move || crate::fs::copy_into(&from, &to_dir)).await?;
            Ok(json!({ "path": path }))
        }
        "fs.trash" => {
            let path = str_param(&params, "path")?;
            let dest = blocking(move || crate::fs::trash(&path)).await?;
            Ok(json!({ "trashed_to": dest }))
        }
        "fs.watch" => {
            let root = std::path::PathBuf::from(str_param(&params, "root")?);
            state.watchers.watch(&root, state.fs_events.clone())?;
            // 빠른 열기 색인을 미리 만든다 (첫 ⌘P가 바로 뜨도록)
            let st = state.clone();
            tokio::task::spawn_blocking(move || st.file_index.find(&root, "", 1));
            Ok(json!({}))
        }
        "files.find" => {
            let root = std::path::PathBuf::from(str_param(&params, "root")?);
            let query = params.get("query").and_then(Value::as_str).unwrap_or("").to_string();
            let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            let st = state.clone();
            to_value(blocking(move || Ok(st.file_index.find(&root, &query, limit))).await?)
        }
        "search" => {
            let p: crate::fs::SearchParams = parse(params)?;
            to_value(blocking(move || crate::fs::search(p)).await?)
        }
        "git.status" => {
            let root = str_param(&params, "root")?;
            let out = blocking(move || {
                crate::git::git(std::path::Path::new(&root), &["status", "--porcelain=v1", "-z", "--untracked-files=all"])
                    .map_err(|e| RpcError::new(RpcError::INTERNAL, e.to_string()))
            })
            .await
            .unwrap_or_default();
            // "XY path\0" 항목들 → { path: "XY" }
            let mut map = serde_json::Map::new();
            let mut it = out.split('\0').peekable();
            while let Some(ent) = it.next() {
                if ent.len() < 4 {
                    continue;
                }
                let (code, path) = ent.split_at(3);
                if code.starts_with('R') || code.starts_with('C') {
                    it.next(); // 원래 이름
                }
                map.insert(path.to_string(), json!(code.trim()));
            }
            Ok(Value::Object(map))
        }
        "lsp.start" => {
            let root = str_param(&params, "root")?;
            let language = str_param(&params, "language")?;
            let cfg = UserConfig::load(&state.paths);
            let st = state.clone();
            let (client_id, tx) = (conn.client_id, conn.tx.clone());
            let (id, server) = blocking(move || st.lsp.start(&cfg, client_id, tx, &root, &language)).await?;
            Ok(json!({ "stream_id": id, "server": server }))
        }
        "lsp.stop" => {
            let id = params["stream_id"].as_u64().unwrap_or(0);
            state.lsp.stop(id);
            Ok(json!({}))
        }
        "review.files" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let scope = params.get("scope").and_then(Value::as_str).unwrap_or("uncommitted").to_string();
            let wid = ws.id;
            let (base, files) = blocking(move || crate::review::changed_files(std::path::Path::new(&ws.path), &scope, wid)).await?;
            Ok(json!({ "base": base, "files": files }))
        }
        "review.file" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let base = str_param(&params, "base")?;
            let path = str_param(&params, "path")?;
            let (o, m) = blocking(move || Ok(crate::review::file_pair(std::path::Path::new(&ws.path), &base, &path))).await?;
            Ok(json!({ "original": o, "modified": m }))
        }
        "comment.add" => {
            let ws = params["workspace_id"].as_u64().unwrap_or(0);
            let id = state
                .store
                .add_comment(
                    ws,
                    &str_param(&params, "path")?,
                    params["line_start"].as_u64().unwrap_or(1) as u32,
                    params["line_end"].as_u64().unwrap_or(1) as u32,
                    params.get("quote").and_then(Value::as_str).unwrap_or(""),
                    &str_param(&params, "body")?,
                )
                .map_err(internal)?;
            state.broadcast("comment.updated", json!({ "workspace_id": ws }));
            Ok(json!({ "id": id }))
        }
        "comment.list" => {
            let ws = params["workspace_id"].as_u64().unwrap_or(0);
            to_value(state.store.comments(ws, params.get("state").and_then(Value::as_str)).map_err(internal)?)
        }
        "comment.update" => {
            state.store.update_comment(params["id"].as_u64().unwrap_or(0), &str_param(&params, "body")?).map_err(internal)?;
            state.broadcast("comment.updated", json!({ "workspace_id": params.get("workspace_id") }));
            Ok(json!({}))
        }
        "comment.delete" => {
            state.store.delete_comment(params["id"].as_u64().unwrap_or(0)).map_err(internal)?;
            state.broadcast("comment.updated", json!({ "workspace_id": params.get("workspace_id") }));
            Ok(json!({}))
        }
        "review.submit" => {
            // 초안 코멘트를 묶어 에이전트 세션에 붙여 넣고 sent로 표시한다
            let ws = params["workspace_id"].as_u64().unwrap_or(0);
            let sid = params["session_id"].as_u64().ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "session_id required"))?;
            let s = session(state, sid)?;
            let drafts = state.store.comments(ws, Some("draft")).map_err(internal)?;
            if drafts.is_empty() {
                return Err(RpcError::new(RpcError::CONFLICT, "no draft comments"));
            }
            let text = crate::review::format_comments(&drafts);
            let submit = params.get("submit").and_then(Value::as_bool).unwrap_or(true);
            // 턴 경계: 코멘트를 보내기 직전 상태를 체크포인트로 남긴다 (훅 없는 에이전트도 "이번 턴" 리뷰 가능)
            if let Ok(w) = state.workspaces().workspace(ws) {
                let p = std::path::PathBuf::from(&w.path);
                let _ = tokio::task::spawn_blocking(move || crate::checkpoint::create(&p, ws, "review submit")).await;
            }
            let s2 = s.clone();
            let t2 = text.clone();
            tokio::task::spawn_blocking(move || s2.send_text(&t2, submit)).await.map_err(internal)?.map_err(internal)?;
            let ids: Vec<u64> = drafts.iter().filter_map(|c| c["id"].as_u64()).collect();
            state.store.mark_sent(&ids, sid).map_err(internal)?;
            state.store.log_event("review.submit", &format!("ws:{ws}"), &json!({ "session": sid, "count": ids.len() }));
            state.broadcast("comment.updated", json!({ "workspace_id": ws }));
            Ok(json!({ "sent": ids.len(), "text": text }))
        }
        "checkpoint.list" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let id = ws.id;
            to_value(blocking(move || Ok(crate::checkpoint::list(std::path::Path::new(&ws.path), id))).await?)
        }
        "checkpoint.create" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let label = params.get("label").and_then(Value::as_str).unwrap_or("manual").to_string();
            let id = ws.id;
            to_value(blocking(move || crate::checkpoint::create(std::path::Path::new(&ws.path), id, &label)).await?)
        }
        "checkpoint.restore" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let commit = str_param(&params, "commit")?;
            let only: Option<Vec<String>> = params.get("paths").and_then(|v| serde_json::from_value(v.clone()).ok());
            let id = ws.id;
            let restored = blocking(move || {
                let root = std::path::Path::new(&ws.path);
                // 되돌리기 전 상태도 체크포인트로 남겨 되돌리기를 되돌릴 수 있게 한다
                let _ = crate::checkpoint::create(root, id, "before restore");
                crate::checkpoint::restore(root, &commit, only.as_deref())
            })
            .await?;
            state.store.log_event("checkpoint.restore", &format!("ws:{id}"), &json!({ "files": restored.len() }));
            Ok(json!({ "restored": restored }))
        }
        "session.resumable" => to_value(state.store.resumable().map_err(internal)?),
        "session.dismiss" => {
            let id = params["id"].as_u64().unwrap_or(0);
            state.store.set_session_state(id, "dismissed").map_err(internal)?;
            state.broadcast(events::SESSION_UPDATED, json!({ "resumable_changed": true }));
            Ok(json!({}))
        }
        "session.resume" => {
            // 중단된 에이전트를 같은 워크스페이스에서 재개 명령으로 다시 띄운다
            let id = params["id"].as_u64().unwrap_or(0);
            let meta = state.store.session_meta(id).map_err(internal)?.ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, "not resumable"))?;
            let profile = meta["profile"].as_str().unwrap_or("").to_string();
            let cfg = UserConfig::load(&state.paths);
            let prof = cfg.agent.get(&profile).ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, format!("no agent profile '{profile}'")))?;
            let mut command = match meta["agent_session_id"].as_str() {
                Some(sid) if !prof.resume.is_empty() => prof.resume.iter().map(|a| a.replace("{agent_session_id}", sid)).collect::<Vec<_>>(),
                _ => prof.command.clone(),
            };
            if prof.hooks.as_deref() == Some("claude") {
                command.push("--settings".into());
                command.push(crate::platform::claude_settings_arg(state.paths.home(), claude_hook_settings()));
            }
            state.store.set_session_state(id, "resumed").map_err(internal)?;
            let p = SpawnParams {
                argv: login_shell_argv(&command),
                cwd: meta["cwd"].as_str().map(str::to_string),
                kind: hfc_proto::types::SessionKind::Agent,
                profile: Some(profile.clone()),
                workspace_id: meta["workspace_id"].as_u64(),
                name: Some(profile.clone()),
                cols: params["cols"].as_u64().unwrap_or(120) as u16,
                rows: params["rows"].as_u64().unwrap_or(40) as u16,
                env: vec![],
            };
            Box::pin(call(state, conn, "session.spawn", serde_json::to_value(p).unwrap())).await
        }
        "git.commit" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let message = str_param(&params, "message")?;
            // paths가 있으면 그 파일만 커밋 (GitHub Desktop식 체크박스)
            let paths: Option<Vec<String>> = params.get("paths").filter(|v| !v.is_null()).map(|v| serde_json::from_value(v.clone())).transpose().map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, e.to_string()))?;
            let out = blocking(move || crate::gitview::commit(std::path::Path::new(&ws.path), &message, paths.as_deref())).await?;
            Ok(json!({ "output": out }))
        }
        "git.log" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let skip = params.get("skip").and_then(Value::as_u64).unwrap_or(0) as usize;
            let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(100).min(1000) as usize;
            to_value(blocking(move || crate::gitview::log(std::path::Path::new(&ws.path), skip, limit)).await?)
        }
        "git.commit_files" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let commit = str_param(&params, "commit")?;
            to_value(blocking(move || crate::gitview::commit_files(std::path::Path::new(&ws.path), &commit)).await?)
        }
        "git.commit_file" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let commit = str_param(&params, "commit")?;
            let path = str_param(&params, "path")?;
            let orig = params.get("orig_path").and_then(Value::as_str).map(str::to_string);
            let (o, m) = blocking(move || Ok(crate::gitview::commit_file(std::path::Path::new(&ws.path), &commit, &path, orig.as_deref()))).await?;
            Ok(json!({ "original": o, "modified": m }))
        }
        "git.sync_status" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            to_value(blocking(move || Ok(crate::gitview::sync_status(std::path::Path::new(&ws.path)))).await?)
        }
        "git.fetch" | "git.pull" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let pull = method == "git.pull";
            let out = blocking(move || {
                let root = std::path::Path::new(&ws.path);
                if pull { crate::gitview::pull(root) } else { crate::gitview::fetch(root) }
            })
            .await?;
            Ok(json!({ "output": out }))
        }
        "git.discard" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let paths: Vec<String> = serde_json::from_value(params.get("paths").cloned().unwrap_or(Value::Null)).map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, e.to_string()))?;
            let done = blocking(move || crate::gitview::discard(std::path::Path::new(&ws.path), &paths)).await?;
            Ok(json!({ "discarded": done }))
        }
        "git.push" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let out = blocking(move || {
                let root = std::path::Path::new(&ws.path);
                let branch = crate::git::current_branch(root).ok_or_else(|| RpcError::new(RpcError::CONFLICT, "detached HEAD"))?;
                crate::git::git(root, &["push", "-u", "origin", &branch]).map_err(|e| RpcError::new(RpcError::CONFLICT, e.to_string()))
            })
            .await?;
            Ok(json!({ "output": out }))
        }
        "pr.create" => {
            // GitHub CLI(gh)가 있을 때만
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let title = str_param(&params, "title")?;
            let body = params.get("body").and_then(Value::as_str).unwrap_or("").to_string();
            let draft = params.get("draft").and_then(Value::as_bool).unwrap_or(false);
            let out = blocking(move || {
                let path = crate::lsp::login_path();
                let mut cmd = std::process::Command::new("gh");
                cmd.current_dir(&ws.path).env("PATH", path).args(["pr", "create", "--title", &title, "--body", &body]);
                if draft {
                    cmd.arg("--draft");
                }
                let o = cmd.output().map_err(|e| RpcError::new(RpcError::NOT_FOUND, format!("gh: {e}")))?;
                if !o.status.success() {
                    return Err(RpcError::new(RpcError::CONFLICT, String::from_utf8_lossy(&o.stderr).trim().to_string()));
                }
                Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
            })
            .await?;
            Ok(json!({ "url": out }))
        }
        "editor.open" => {
            // 터미널 편집기 세션으로 파일 열기 (TUI용)
            let ws_id = params.get("workspace_id").and_then(Value::as_u64);
            let path = str_param(&params, "path")?;
            let line = params.get("line").and_then(Value::as_u64).unwrap_or(1);
            let name = std::path::Path::new(&path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let p = SpawnParams {
                argv: crate::platform::editor_argv(),
                cwd: None,
                kind: hfc_proto::types::SessionKind::Editor,
                profile: None,
                workspace_id: ws_id,
                name: Some(name),
                cols: params["cols"].as_u64().unwrap_or(120) as u16,
                rows: params["rows"].as_u64().unwrap_or(40) as u16,
                env: vec![("HFC_EDIT_FILE".into(), path), ("HFC_EDIT_LINE".into(), line.to_string())],
            };
            Box::pin(call(state, conn, "session.spawn", serde_json::to_value(p).unwrap())).await
        }
        "schedule.add" => {
            let kind = params.get("kind").and_then(Value::as_str).unwrap_or("schedule").to_string();
            let cron = str_param(&params, "cron")?;
            let next = crate::scheduler::next_run(&cron, chrono::Local::now())?.timestamp();
            let prompt = params.get("prompt").and_then(Value::as_str).unwrap_or("").to_string();
            let session = params.get("session_id").and_then(Value::as_u64);
            if kind == "heartbeat" && session.is_none() {
                return Err(RpcError::new(RpcError::INVALID_PARAMS, "heartbeat needs session_id"));
            }
            if kind == "schedule" && params.get("profile").and_then(Value::as_str).is_none() {
                return Err(RpcError::new(RpcError::INVALID_PARAMS, "schedule needs profile"));
            }
            let id = state
                .store
                .add_schedule(
                    &kind,
                    &cron,
                    &prompt,
                    params.get("profile").and_then(Value::as_str),
                    params.get("workspace_id").and_then(Value::as_u64),
                    session,
                    params.get("new_worktree").and_then(Value::as_bool).unwrap_or(false),
                    params.get("max_runs").and_then(Value::as_u64),
                    next,
                )
                .map_err(internal)?;
            state.broadcast("schedule.updated", json!({ "id": id }));
            Ok(json!({ "id": id, "next_run": next, "next_run_text": crate::scheduler::fmt_ts(next) }))
        }
        "schedule.list" => to_value(state.store.schedules().map_err(internal)?),
        "schedule.remove" => {
            state.store.delete_schedule(params["id"].as_u64().unwrap_or(0)).map_err(internal)?;
            state.broadcast("schedule.updated", json!({}));
            Ok(json!({}))
        }
        "schedule.enable" => {
            let id = params["id"].as_u64().unwrap_or(0);
            let s = state.store.schedule(id).map_err(internal)?.ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, "no schedule"))?;
            let on = params.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let next = crate::scheduler::next_run(s["cron"].as_str().unwrap_or(""), chrono::Local::now())?.timestamp();
            state.store.set_schedule_enabled(id, on, next).map_err(internal)?;
            state.broadcast("schedule.updated", json!({ "id": id }));
            Ok(json!({}))
        }
        "schedule.run" => {
            let id = params["id"].as_u64().unwrap_or(0);
            let s = state.store.schedule(id).map_err(internal)?.ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, "no schedule"))?;
            let r = crate::scheduler::fire(state, &s).await?;
            let _ = state.store.schedule_log(id, &format!("ok {r} (manual)"));
            state.broadcast("schedule.updated", json!({ "id": id }));
            Ok(r)
        }
        "config.paths" => Ok(json!({
            "home": state.paths.home(),
            "config": state.paths.config(),
            "keybindings": state.paths.home().join("keybindings.json"),
            "rules": state.paths.rules(),
        })),
        "agent.profiles" => {
            let cfg = UserConfig::load(&state.paths);
            to_value(cfg.agent.iter().map(|(k, v)| json!({ "name": k, "label": v.label.as_deref().unwrap_or(k), "command": v.command })).collect::<Vec<_>>())
        }
        "agent.tasks" => {
            // 에이전트가 실행 중인 명령(활성 프로세스)과 연 포트
            let (roots, names) = agent_scope(state);
            blocking(move || {
                let procs = crate::agent_procs::snapshot();
                let mut tasks = crate::agent_procs::agent_tasks(&procs, &roots, &names, &Default::default());
                if !tasks.is_empty() {
                    // 포트는 명령이 있을 때만 lsof로 본다
                    let listen = crate::agent_procs::listening_ports();
                    tasks = crate::agent_procs::agent_tasks(&procs, &roots, &names, &listen);
                }
                to_value(tasks)
            })
            .await
        }
        "agent.task_kill" => {
            // 활성 프로세스 하나를 하위 프로세스까지 끝낸다. 지금 agent.tasks에 나오는 pid만 받는다
            let pid = params.get("pid").and_then(Value::as_i64).ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "pid required"))? as i32;
            let (roots, names) = agent_scope(state);
            blocking(move || {
                let procs = crate::agent_procs::snapshot();
                let tree = crate::agent_procs::task_tree(&procs, &roots, &names, pid).ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, "no such agent task"))?;
                crate::platform::kill_procs(&tree);
                Ok(json!({}))
            })
            .await
        }
        "usage.get" => {
            let force = params.get("force").and_then(Value::as_bool).unwrap_or(false);
            blocking(move || Ok(crate::usage::get(force))).await
        }
        "ext.search" => {
            let q = params.get("query").and_then(Value::as_str).unwrap_or("").to_string();
            let cat = params.get("category").and_then(Value::as_str).map(str::to_string);
            let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0);
            let size = params.get("size").and_then(Value::as_u64).unwrap_or(30).min(100);
            blocking(move || crate::extensions::search(&q, cat.as_deref(), offset, size)).await
        }
        "ext.list" => {
            let root = state.paths.extensions();
            to_value(blocking(move || Ok(crate::extensions::list(&root))).await?)
        }
        "ext.install" => {
            let ns = str_param(&params, "namespace")?;
            let name = str_param(&params, "name")?;
            let root = state.paths.extensions();
            let got = blocking(move || crate::extensions::install(&root, &ns, &name)).await?;
            state.broadcast("ext.updated", json!({ "id": got.id }));
            to_value(got)
        }
        "ext.uninstall" => {
            let id = str_param(&params, "id")?;
            let root = state.paths.extensions();
            let id2 = id.clone();
            blocking(move || crate::extensions::uninstall(&root, &id2)).await?;
            state.broadcast("ext.updated", json!({ "id": id, "removed": true }));
            Ok(json!({}))
        }
        "ext.icons" => {
            let paths: Vec<String> = serde_json::from_value(params.get("paths").cloned().unwrap_or(Value::Null)).map_err(|e| RpcError::new(RpcError::INVALID_PARAMS, e.to_string()))?;
            let root = state.paths.extensions();
            Ok(Value::Object(blocking(move || Ok(crate::extensions::icons(&root, &paths))).await?))
        }
        "project.list" => to_value(state.store.projects().map_err(internal)?),
        "project.add" => {
            let path = params["path"].as_str().ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "path required"))?.to_string();
            let st = state.clone();
            let p = blocking(move || st.workspaces().add_project(std::path::Path::new(&path))).await?;
            let (ws, _) = state.workspaces().ensure_local(&p)?;
            state.broadcast(ws_events::PROJECT_UPDATED, to_value(&p)?);
            state.broadcast(ws_events::WORKSPACE_UPDATED, to_value(&ws)?);
            to_value(p)
        }
        "project.rename" => {
            let id = params["project_id"].as_u64().unwrap_or(0);
            let name = str_param(&params, "name")?;
            let p = state.workspaces().rename_project(id, &name)?;
            state.broadcast(ws_events::PROJECT_UPDATED, to_value(&p)?);
            to_value(p)
        }
        "project.remove" => {
            let id = params["project_id"].as_u64().ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, "project_id required"))?;
            let wss = state.store.workspaces(false).map_err(internal)?;
            if wss.iter().any(|w| w.project_id == id && w.kind == hfc_proto::types::WorkspaceKind::Worktree) {
                return Err(RpcError::new(RpcError::CONFLICT, "archive the project's worktree workspaces first"));
            }
            // 목록에서만 지운다 (폴더·파일은 그대로). 그 워크스페이스의 서비스·세션은 끝낸다
            let mine: Vec<u64> = wss.iter().filter(|w| w.project_id == id).map(|w| w.id).collect();
            for wid in &mine {
                state.services.stop_all(state, *wid);
            }
            for s in state.sessions.list() {
                if s.workspace_id.is_some_and(|w| mine.contains(&w)) {
                    if s.is_running() {
                        s.kill();
                    }
                    state.sessions.remove(s.id);
                    status_engine::forget(state, s.id);
                    state.broadcast(events::SESSION_UPDATED, json!({ "session_id": s.id, "removed": true }));
                }
            }
            state.store.delete_project(id).map_err(internal)?;
            state.broadcast(ws_events::PROJECT_UPDATED, json!({ "project_id": id, "removed": true }));
            state.broadcast(events::SESSION_UPDATED, json!({ "resumable_changed": true }));
            Ok(json!({}))
        }
        "workspace.list" => {
            let all = params.get("include_archived").and_then(Value::as_bool).unwrap_or(false);
            to_value(state.store.workspaces(all).map_err(internal)?)
        }
        "workspace.get" => {
            let id = params["workspace_id"].as_u64().unwrap_or(0);
            to_value(state.workspaces().workspace(id)?)
        }
        "workspace.create" => {
            let p: CreateWorkspaceParams = parse(params)?;
            let st = state.clone();
            let ws = blocking(move || {
                let w = st.workspaces();
                let project = w.project(p.project_id)?;
                match p.branch.as_deref() {
                    Some(b) => w.create_worktree(&project, b, p.base.as_deref()),
                    None => w.ensure_local(&project).map(|(ws, _)| ws),
                }
            })
            .await?;
            state.broadcast(ws_events::WORKSPACE_UPDATED, to_value(&ws)?);
            // 신뢰된 hfc.toml이면 setup을 바로 실행 (아니면 클라이언트가 승인 후 workspace.setup)
            if ws.kind == hfc_proto::types::WorkspaceKind::Worktree {
                let st = state.clone();
                let id = ws.id;
                let _ = blocking(move || crate::services::run_setup(&st, id)).await;
            }
            to_value(ws)
        }
        "workspace.rename" => {
            let id = params["workspace_id"].as_u64().unwrap_or(0);
            let name = str_param(&params, "name")?;
            let ws = state.workspaces().rename(id, &name)?;
            state.broadcast(ws_events::WORKSPACE_UPDATED, to_value(&ws)?);
            to_value(ws)
        }
        "workspace.setup" => {
            let id = params["workspace_id"].as_u64().unwrap_or(0);
            let st = state.clone();
            let sid = blocking(move || crate::services::run_setup(&st, id)).await?;
            Ok(json!({ "session_id": sid }))
        }
        "repo.trust_status" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let cfg = crate::repo_config::RepoConfig::load(std::path::Path::new(&ws.path)).unwrap_or_default();
            let root = state.workspaces().project(ws.project_id)?.root;
            let (trusted, hash, commands) = crate::isolation::is_trusted(&state.store, &root, &cfg);
            Ok(json!({ "trusted": trusted, "hash": hash, "commands": commands }))
        }
        "repo.trust" => {
            let ws = state.workspaces().workspace(params["workspace_id"].as_u64().unwrap_or(0))?;
            let hash = str_param(&params, "hash")?;
            let root = state.workspaces().project(ws.project_id)?.root;
            state.store.set_trust(&root, &hash).map_err(internal)?;
            state.store.log_event("repo.trust", &root, &json!({ "hash": hash }));
            Ok(json!({}))
        }
        "ports.list" => {
            let id = params["workspace_id"].as_u64().unwrap_or(0);
            to_value(state.store.port_leases(id).map_err(internal)?.into_iter().map(|(n, p)| json!({ "name": n, "port": p })).collect::<Vec<_>>())
        }
        "service.list" => {
            let id = params["workspace_id"].as_u64().unwrap_or(0);
            to_value(state.services.list(state, id)?)
        }
        "service.start" | "service.restart" => {
            let id = params["workspace_id"].as_u64().unwrap_or(0);
            let name = str_param(&params, "name")?;
            if method == "service.restart" {
                state.services.stop(state, id, &name);
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
            let st = state.clone();
            let sid = blocking(move || st.services.start(&st, id, &name)).await?;
            Ok(json!({ "session_id": sid }))
        }
        "service.stop" => {
            let id = params["workspace_id"].as_u64().unwrap_or(0);
            state.services.stop(state, id, &str_param(&params, "name")?);
            Ok(json!({}))
        }
        "os.open_url" => {
            let url = str_param(&params, "url")?;
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(RpcError::new(RpcError::INVALID_PARAMS, "only http(s) urls"));
            }
            crate::platform::open_url(&url);
            Ok(json!({}))
        }
        "workspace.archive" => {
            let p: ArchiveWorkspaceParams = parse(params)?;
            let ws = state.workspaces().workspace(p.workspace_id)?;
            // 서비스 정지 → teardown → worktree 제거 → 포트 반납
            state.services.stop_all(state, ws.id);
            let st = state.clone();
            let ws2 = ws.clone();
            let force = p.force;
            blocking(move || {
                if !force && ws2.kind == hfc_proto::types::WorkspaceKind::Worktree && crate::git::is_dirty(std::path::Path::new(&ws2.path)).unwrap_or(false) {
                    return Err(RpcError::new(RpcError::CONFLICT, format!("workspace '{}' has uncommitted changes (use force to discard)", ws2.name)));
                }
                // Windows는 프로세스가 작업 폴더로 쓰거나 감시 중인 폴더를 지울 수 없다 → 세션과 파일 감시를 먼저 끝낸다
                #[cfg(windows)]
                if ws2.kind == hfc_proto::types::WorkspaceKind::Worktree {
                    let running: Vec<_> = st.sessions.list().into_iter().filter(|s| s.workspace_id == Some(ws2.id) && s.is_running()).collect();
                    running.iter().for_each(|s| s.kill());
                    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while running.iter().any(|s| s.is_running()) && std::time::Instant::now() < end {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    st.watchers.unwatch(std::path::Path::new(&ws2.path));
                }
                let _ = crate::services::run_teardown(&st, ws2.id);
                st.workspaces().archive(&ws2, p.force, p.delete_branch)?;
                // 아카이브가 끝난 뒤에만 체크포인트를 지운다 (실패하면 되돌릴 수 있게 남긴다)
                if let Ok(proj) = st.workspaces().project(ws2.project_id) {
                    crate::checkpoint::clear(std::path::Path::new(&proj.root), ws2.id);
                }
                st.store.release_ports(ws2.id).map_err(internal)
            })
            .await?;
            // 워크스페이스의 세션을 정리한다.
            for s in state.sessions.list() {
                if s.workspace_id == Some(ws.id) {
                    if s.is_running() {
                        s.kill();
                    }
                    state.sessions.remove(s.id);
                    state.broadcast(events::SESSION_UPDATED, json!({ "session_id": s.id, "removed": true }));
                }
            }
            let ws = state.workspaces().workspace(ws.id)?;
            state.broadcast(ws_events::WORKSPACE_UPDATED, to_value(&ws)?);
            to_value(ws)
        }
        "workspace.layout.get" => {
            let id = params["workspace_id"].as_u64().unwrap_or(0);
            let layout = state.store.layout(id).map_err(internal)?;
            Ok(json!({ "layout": layout }))
        }
        "workspace.layout.set" => {
            let id = params["workspace_id"].as_u64().unwrap_or(0);
            let layout = params["layout"].as_str().unwrap_or("");
            state.store.set_layout(id, layout).map_err(internal)?;
            Ok(json!({}))
        }
        "open" => {
            let p: OpenParams = parse(params)?;
            let st = state.clone();
            let path = p.path.clone();
            let nb = p.new_branch.clone();
            let r = blocking(move || st.workspaces().resolve_open(std::path::Path::new(&path), nb.as_deref())).await?;
            if r.created {
                state.broadcast(ws_events::PROJECT_UPDATED, to_value(&r.project)?);
                state.broadcast(ws_events::WORKSPACE_UPDATED, to_value(&r.workspace)?);
            }
            let ev = OpenWorkspaceEvent {
                workspace_id: r.workspace.id,
                file: r.file.clone(),
                line: p.line,
                new_window: p.new_window,
                agent: p.agent.clone(),
            };
            let target = p.target.as_deref().unwrap_or("gui");
            let delivered = state.notify_kind(target, target == "tui", ws_events::OPEN_WORKSPACE, to_value(&ev)?);
            to_value(OpenResult { project: r.project, workspace: r.workspace, file: r.file, line: p.line, delivered })
        }
        other => Err(RpcError::new(RpcError::METHOD_NOT_FOUND, format!("unknown method: {other}"))),
    }
}

/// Claude Code에 실행 시점 인자(--settings)로 넣을 훅 설정. 사용자 설정 파일은 건드리지 않는다.
pub fn claude_hook_settings() -> String {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "hfc".into());
    let events = [
        "SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PermissionRequest", "Notification", "Stop", "StopFailure", "SessionEnd",
    ];
    let mut hooks = serde_json::Map::new();
    for e in events {
        hooks.insert(e.into(), json!([{ "hooks": [crate::platform::claude_hook_command(&exe)] }]));
    }
    json!({ "hooks": hooks }).to_string()
}

/// 프로필 명령을 사용자 로그인·대화형 셸로 감싼다. GUI에서 뜬 데몬에도 사용자의 PATH·셸 함수·별칭이 적용된다.
pub fn login_shell_argv(command: &[String]) -> Vec<String> {
    crate::platform::command_argv(command)
}

fn str_param(params: &Value, key: &str) -> Result<String, RpcError> {
    params.get(key).and_then(Value::as_str).map(str::to_string).ok_or_else(|| RpcError::new(RpcError::INVALID_PARAMS, format!("{key} required")))
}

/// 파일 변경 이벤트를 150ms 단위로 묶어 색인을 무효화하고 클라이언트에 알린다.
pub async fn fs_event_loop(state: Arc<DaemonState>, mut rx: mpsc::UnboundedReceiver<(std::path::PathBuf, std::path::PathBuf)>) {
    use std::collections::{BTreeSet, HashMap};
    loop {
        let Some(first) = rx.recv().await else { break };
        let mut batch: HashMap<std::path::PathBuf, BTreeSet<String>> = HashMap::new();
        batch.entry(first.0).or_default().insert(first.1.to_string_lossy().into_owned());
        let deadline = tokio::time::sleep(std::time::Duration::from_millis(150));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => break,
                m = rx.recv() => match m {
                    Some((root, p)) => { batch.entry(root).or_default().insert(p.to_string_lossy().into_owned()); }
                    None => return,
                }
            }
        }
        for (root, paths) in batch {
            if state.file_index.invalidate(&root) {
                // 파일 생성·삭제·이름 변경이 있었을 때만 재색인 (내용 수정은 목록에 영향 없음)
                let structural = paths.iter().any(|p| !std::path::Path::new(p).is_file() || is_new_file(p));
                if structural {
                    let st = state.clone();
                    let r = root.clone();
                    tokio::task::spawn_blocking(move || st.file_index.rebuild(&r));
                }
            }
            let paths: Vec<String> = paths.into_iter().take(500).collect();
            state.broadcast("fs.changed", json!({ "root": root, "paths": paths }));
        }
    }
}

/// 최근 2초 안에 만들어진 파일인지 (생성 이벤트 추정)
fn is_new_file(p: &str) -> bool {
    std::fs::metadata(p)
        .and_then(|m| m.created())
        .map(|c| c.elapsed().map(|e| e.as_secs() < 2).unwrap_or(false))
        .unwrap_or(false)
}

/// 활성 프로세스를 찾을 범위: 살아 있는 세션의 (id, 루트 pid)와 에이전트 프로세스 이름들
fn agent_scope(state: &DaemonState) -> (Vec<(u64, i32)>, Vec<String>) {
    let roots = state.sessions.list().iter().filter(|s| s.exit_code().is_none()).filter_map(|s| Some((s.id, s.pid? as i32))).collect();
    let names = state.rules.lock().unwrap().iter().flat_map(|r| r.detect.clone()).collect();
    (roots, names)
}

/// git 호출처럼 블로킹 작업을 별도 스레드에서 실행한다.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, RpcError> + Send + 'static) -> Result<T, RpcError> {
    tokio::task::spawn_blocking(f).await.map_err(internal)?
}

/// 세션 생성 (RPC·스케줄러 공용): 워크스페이스 격리 환경, 프로필 해석, 훅 주입, 기록, 상태 추적 등록
pub async fn spawn_internal(state: &Arc<DaemonState>, params: Value) -> Result<hfc_proto::types::SessionInfo, RpcError> {
            let mut p: SpawnParams = parse(params)?;
            if let Some(wid) = p.workspace_id {
                let ws = state.workspaces().workspace(wid)?;
                if p.cwd.is_none() {
                    p.cwd = Some(ws.path.clone());
                }
                // 워크스페이스 격리 환경: HFC_WORKSPACE, HFC_PORT_*, hfc.toml [env]
                let project = state.workspaces().project(ws.project_id)?;
                let mut env = crate::isolation::workspace_env(&state.store, &ws, std::path::Path::new(&project.root));
                env.append(&mut p.env);
                p.env = env;
            }
            let mut agent_name = None;
            if p.argv.is_empty() {
                if let Some(name) = p.profile.clone() {
                    let cfg = UserConfig::load(&state.paths);
                    let prof = cfg.agent.get(&name).ok_or_else(|| RpcError::new(RpcError::NOT_FOUND, format!("no agent profile '{name}'")))?;
                    let mut command = prof.command.clone();
                    if prof.hooks.as_deref() == Some("claude") {
                        command.push("--settings".into());
                        command.push(crate::platform::claude_settings_arg(state.paths.home(), claude_hook_settings()));
                    }
                    agent_name = Some(prof.rules.clone().unwrap_or(name.clone()));
                    p.argv = login_shell_argv(&command);
                    if p.kind == hfc_proto::types::SessionKind::Shell {
                        p.kind = hfc_proto::types::SessionKind::Agent;
                    }
                }
            }
            let s = tokio::task::block_in_place(|| state.sessions.spawn(p)).map_err(internal)?;
            let kind = match s.kind {
                hfc_proto::types::SessionKind::Agent => "agent",
                hfc_proto::types::SessionKind::Shell => "shell",
                hfc_proto::types::SessionKind::Editor => "editor",
                hfc_proto::types::SessionKind::Service => "service",
            };
            let _ = state.store.record_session(s.id, s.workspace_id, s.profile.as_deref(), &s.name, &s.cwd, kind);
            status_engine::register(state, s.id, agent_name);
            let info = info(state, &s);
            state.broadcast(events::SESSION_CREATED, to_value(&info)?);
            Ok(info)
        }

pub fn status(state: &DaemonState) -> DaemonStatus {
    DaemonStatus {
        pid: std::process::id(),
        proto: PROTO_VERSION,
        build: BUILD_VERSION.into(),
        uptime_secs: state.started.elapsed().as_secs(),
        clients: state.client_count() as u32,
        sessions: state.sessions.count() as u32,
    }
}

pub fn pty_input(state: &Arc<DaemonState>, session: u64, bytes: &[u8]) {
    if let Some(s) = state.sessions.get(session) {
        let _ = s.write(bytes);
    }
}

pub fn stream_input(state: &Arc<DaemonState>, client: u64, stream: u64, bytes: &[u8]) {
    state.lsp.write(client, stream, bytes);
}

pub fn client_disconnected(state: &Arc<DaemonState>, client: u64) {
    state.sessions.detach_client(client);
    state.lsp.client_gone(client);
}

/// 세션 스레드가 보내는 신호를 클라이언트 알림으로 바꾼다.
pub async fn signal_loop(state: Arc<DaemonState>, mut rx: mpsc::UnboundedReceiver<SessionSignal>) {
    while let Some(sig) = rx.recv().await {
        match sig {
            SessionSignal::Output { session_id } => {
                state.dirty.0.lock().unwrap().insert(session_id);
            }
            SessionSignal::TitleChanged { session_id, title } => {
                state.broadcast(events::SESSION_UPDATED, json!({ "session_id": session_id, "title": title }));
            }
            SessionSignal::Bell { .. } => {}
            SessionSignal::Exited { session_id, code } => {
                status_engine::exited(&state, session_id, code);
                if !state.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                    let _ = state.store.set_session_state(session_id, "exited");
                }
                let st = state.clone();
                tokio::task::spawn_blocking(move || st.services.on_exit(&st, session_id, code));
                state.broadcast(events::SESSION_EXITED, json!({ "session_id": session_id, "exit_code": code }));
            }
        }
    }
}
