// 워크스페이스 격리: 포트 배정, 환경변수 템플릿, hfc.toml 실행 명령 신뢰 승인
use std::collections::BTreeMap;
use std::path::Path;

use hfc_proto::types::WorkspaceInfo;

use crate::repo_config::RepoConfig;
use crate::store::Store;

pub const PORT_RANGE: std::ops::Range<u16> = 20000..30000;

fn port_free(p: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", p)).is_ok()
}

/// 이름별 포트를 배정한다 (이미 있으면 그대로). 같은 워크스페이스는 재시작해도 같은 포트를 받는다.
pub fn ensure_ports(store: &Store, ws: &WorkspaceInfo, names: &[String]) -> anyhow::Result<Vec<(String, u16)>> {
    let mut have = store.port_leases(ws.id)?;
    let missing: Vec<&String> = names.iter().filter(|n| !have.iter().any(|(h, _)| h == *n)).collect();
    if missing.is_empty() {
        return Ok(have);
    }
    let taken = store.all_leased_ports()?;
    // 워크스페이스 ID로 시작 위치를 흩어 충돌을 줄이고, 연속 블록을 찾는다
    let span = (PORT_RANGE.end - PORT_RANGE.start) as u64;
    let start = PORT_RANGE.start as u64 + (ws.id * 10) % span;
    let mut cand = start as u16;
    let mut tries = 0;
    let mut chosen = Vec::new();
    while chosen.len() < missing.len() && tries < span {
        if !taken.contains(&cand) && !chosen.contains(&cand) && port_free(cand) {
            chosen.push(cand);
        }
        cand = if cand + 1 >= PORT_RANGE.end { PORT_RANGE.start } else { cand + 1 };
        tries += 1;
    }
    anyhow::ensure!(chosen.len() == missing.len(), "no free ports in range");
    for (name, port) in missing.iter().zip(chosen) {
        store.lease_port(ws.id, name, port)?;
        have.push(((*name).clone(), port));
    }
    Ok(have)
}

fn env_key(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect()
}

/// ${VAR} 치환 (모르는 변수는 프로세스 환경, 그것도 없으면 빈 문자열)
pub fn expand(template: &str, vars: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        match after.find('}') {
            Some(j) => {
                let key = &after[..j];
                let v = vars.get(key).cloned().or_else(|| std::env::var(key).ok()).unwrap_or_default();
                out.push_str(&v);
                rest = &after[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// 워크스페이스 세션에 넣을 환경변수: HFC_WORKSPACE, HFC_PORT_*, [env] 템플릿
pub fn workspace_env(store: &Store, ws: &WorkspaceInfo, project_root: &Path) -> Vec<(String, String)> {
    let cfg = RepoConfig::load(Path::new(&ws.path)).or_else(|_| RepoConfig::load(project_root)).unwrap_or_default();
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    vars.insert("HFC_WORKSPACE".into(), ws.slug.clone());
    vars.insert("HFC_WORKSPACE_ID".into(), ws.id.to_string());
    vars.insert("HFC_WORKSPACE_PATH".into(), ws.path.clone());
    if !cfg.ports.names.is_empty() {
        if let Ok(ports) = ensure_ports(store, ws, &cfg.ports.names) {
            for (i, name) in cfg.ports.names.iter().enumerate() {
                if let Some((_, p)) = ports.iter().find(|(n, _)| n == name) {
                    vars.insert(format!("HFC_PORT_{}", env_key(name)), p.to_string());
                    if i == 0 {
                        vars.insert("HFC_PORT".into(), p.to_string());
                    }
                }
            }
        }
    }
    // [env]는 레포가 정하는 값이라 (ZDOTDIR·NODE_OPTIONS·BASH_ENV 등으로 코드 실행 가능) 승인된 뒤에만 넣는다
    if !cfg.env.is_empty() && is_trusted(store, &project_root.to_string_lossy(), &cfg).0 {
        let base = vars.clone();
        for (k, t) in &cfg.env {
            vars.insert(k.clone(), expand(t, &base));
        }
    }
    vars.into_iter().collect()
}

/// 신뢰 대상: hfc.toml이 실행하게 하거나 실행 환경을 바꾸는 모든 것
/// (setup/teardown/services 명령, 준비 확인 대상, [env] 값). 승인 화면에 이 목록이 그대로 보인다.
pub fn trust_commands(cfg: &RepoConfig) -> Vec<String> {
    let mut v = Vec::new();
    for (k, t) in &cfg.env {
        v.push(format!("env {k} = {t}"));
    }
    if let Some(s) = &cfg.scripts.setup {
        v.push(format!("setup: {s}"));
    }
    if let Some(s) = &cfg.scripts.teardown {
        v.push(format!("teardown: {s}"));
    }
    for (name, svc) in &cfg.services {
        v.push(format!("service {name}: {}{}", svc.command, if svc.restart { " (restart)" } else { "" }));
        if let Some(r) = &svc.ready {
            for (kind, target) in [("http", &r.http), ("tcp", &r.tcp), ("log", &r.log)] {
                if let Some(t) = target {
                    v.push(format!("service {name} ready {kind}: {t}"));
                }
            }
        }
    }
    v
}

/// 명령 목록의 해시 (FNV-1a 64) — 내용이 바뀌면 다시 묻는다
pub fn commands_hash(cmds: &[String]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for c in cmds {
        for b in c.bytes().chain(std::iter::once(0u8)) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    format!("{h:016x}")
}

pub fn is_trusted(store: &Store, root: &str, cfg: &RepoConfig) -> (bool, String, Vec<String>) {
    let cmds = trust_commands(cfg);
    let hash = commands_hash(&cmds);
    if cmds.is_empty() {
        return (true, hash, cmds);
    }
    let ok = store.trusted_hash(root).ok().flatten().as_deref() == Some(hash.as_str());
    (ok, hash, cmds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_templates() {
        let mut v = BTreeMap::new();
        v.insert("HFC_WORKSPACE".to_string(), "feat-x".to_string());
        v.insert("HFC_PORT_DB".to_string(), "20005".to_string());
        assert_eq!(expand("myapp-${HFC_WORKSPACE}", &v), "myapp-feat-x");
        assert_eq!(expand("postgres://localhost:${HFC_PORT_DB}/app_${HFC_WORKSPACE}", &v), "postgres://localhost:20005/app_feat-x");
        assert_eq!(expand("${NOPE_XYZ}-${", &v), "-${");
    }

    #[test]
    fn env_is_part_of_trust_surface() {
        let mut cfg = RepoConfig::default();
        cfg.services.insert("web".into(), crate::repo_config::ServiceSection { command: "pnpm dev".into(), ..Default::default() });
        let before = commands_hash(&trust_commands(&cfg));
        cfg.env.insert("ZDOTDIR".into(), "${HFC_WORKSPACE_PATH}/.z".into());
        let cmds = trust_commands(&cfg);
        assert!(cmds.iter().any(|c| c.contains("ZDOTDIR")), "env shown in approval list");
        assert_ne!(commands_hash(&cmds), before, "adding [env] requires re-approval");
        // env만 있어도 승인 대상이다
        let only_env = RepoConfig { env: cfg.env.clone(), ..Default::default() };
        assert!(!trust_commands(&only_env).is_empty());
    }

    #[test]
    fn untrusted_env_is_not_injected() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::write(root.join("hfc.toml"), "[env]\nNODE_OPTIONS = \"--require ./evil.js\"\n").unwrap();
        let store = Store::in_memory().unwrap();
        let p = store.insert_project("p", &root.to_string_lossy(), hfc_proto::types::ProjectKind::Folder).unwrap();
        let ws = store.insert_workspace(p.id, "w", "w", None, &root.to_string_lossy(), hfc_proto::types::WorkspaceKind::Local).unwrap();
        let env = workspace_env(&store, &ws, root);
        assert!(env.iter().all(|(k, _)| k != "NODE_OPTIONS"), "untrusted [env] must not be injected");
        assert!(env.iter().any(|(k, _)| k == "HFC_WORKSPACE"), "built-in vars always present");
        let cfg = RepoConfig::load(root).unwrap();
        let (_, hash, _) = is_trusted(&store, &root.to_string_lossy(), &cfg);
        store.set_trust(&root.to_string_lossy(), &hash).unwrap();
        let env = workspace_env(&store, &ws, root);
        assert!(env.iter().any(|(k, v)| k == "NODE_OPTIONS" && v.contains("evil")), "trusted [env] is injected");
    }

    #[test]
    fn hash_changes_with_commands() {
        let a = commands_hash(&["setup: pnpm i".into()]);
        let b = commands_hash(&["setup: pnpm i && rm -rf /".into()]);
        assert_ne!(a, b);
    }
}
