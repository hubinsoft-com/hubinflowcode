// 연결한 다른 컴퓨터 목록(~/.hfc/hosts.json)과 컴퓨터별 데몬 연결: 연결 코드로 등록하고, 끊기면 다시 붙는다
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hfc_client::{Client, ClientError};
use hfc_net::{Fingerprint, Identity, NetError, PairCode};
use serde::{Deserialize, Serialize};

/// 이 컴퓨터의 데몬 (유닉스 소켓·명명된 파이프)
pub const LOCAL: &str = "local";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostEntry {
    /// 앱 안에서 컴퓨터를 가리키는 이름 (서버 지문 앞 16자)
    pub key: String,
    pub name: String,
    pub addr: String,
    pub fingerprint: Fingerprint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostState {
    /// 아직 붙어 본 적 없음
    Idle,
    Connected,
    /// 끊겨서 다시 붙는 중
    Reconnecting,
    /// 등록 해제·지문 불일치: 저절로 다시 시도하지 않는다
    Error,
}

struct Link {
    client: Option<Client>,
    state: HostState,
    error: Option<String>,
    /// 다시 붙기 반복이 돌고 있음 (하나만 돌게)
    retrying: bool,
}

impl Default for Link {
    fn default() -> Self {
        Link { client: None, state: HostState::Idle, error: None, retrying: false }
    }
}

pub struct Hosts {
    home: PathBuf,
    list: Mutex<Vec<HostEntry>>,
    links: Mutex<HashMap<String, Link>>,
    /// 컴퓨터마다 연결 시도를 하나씩만 한다
    gates: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Default for Hosts {
    fn default() -> Self {
        Hosts::load(hfc_daemon::HfcPaths::from_env().home())
    }
}

/// 저절로 다시 시도해도 소용없는 실패 (등록 해제·지문 불일치·버전 차이)
fn is_permanent(e: &ClientError) -> bool {
    match e {
        ClientError::Net(NetError::Denied | NetError::Fingerprint) => true,
        ClientError::Rpc(r) => r.code == hfc_proto::rpc::RpcError::VERSION_MISMATCH,
        _ => false,
    }
}

fn message(e: &ClientError) -> String {
    match e {
        ClientError::Net(n) => n.to_string(),
        ClientError::Rpc(r) if r.code == hfc_proto::rpc::RpcError::VERSION_MISMATCH => format!("hfc 버전이 다릅니다. 두 컴퓨터의 HubInFlowCode를 같은 버전으로 맞추세요 ({})", r.message),
        e => e.to_string(),
    }
}

impl Hosts {
    pub fn load(home: &Path) -> Hosts {
        let list = std::fs::read(home.join("hosts.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Hosts { home: home.to_path_buf(), list: Mutex::new(list), links: Mutex::default(), gates: Mutex::default() }
    }

    fn save(&self, list: &[HostEntry]) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.home)?;
        let tmp = self.home.join("hosts.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(list)?)?;
        std::fs::rename(tmp, self.home.join("hosts.json"))
    }

    pub fn entries(&self) -> Vec<HostEntry> {
        self.list.lock().unwrap().clone()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.list.lock().unwrap().iter().any(|h| h.key == key)
    }

    pub fn state(&self, key: &str) -> (HostState, Option<String>) {
        let links = self.links.lock().unwrap();
        match links.get(key) {
            Some(l) => (l.state, l.error.clone()),
            None => (HostState::Idle, None),
        }
    }

    fn gate(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.gates.lock().unwrap().entry(key.to_string()).or_default().clone()
    }

    fn live(&self, key: &str) -> Option<Client> {
        self.links.lock().unwrap().get(key).and_then(|l| l.client.clone()).filter(|c| !c.is_closed())
    }

    /// 붙어 있으면 그 연결을, 아니면 새로 붙는다. 새로 붙었으면 `fresh`가 참이다 (이벤트 구독·터미널 재attach는 호출자가).
    pub async fn connect(&self, key: &str) -> Result<(Client, bool), String> {
        if let Some(c) = self.live(key) {
            return Ok((c, false));
        }
        let gate = self.gate(key);
        let _g = gate.lock().await;
        if let Some(c) = self.live(key) {
            return Ok((c, false));
        }
        let entry = self.list.lock().unwrap().iter().find(|h| h.key == key).cloned().ok_or_else(|| "등록되지 않은 컴퓨터입니다".to_string())?;
        let id = Identity::load_or_create(&self.home).map_err(|e| e.to_string())?;
        let r = Client::connect_tls(&entry.addr, &id, entry.fingerprint, "gui").await;
        let mut links = self.links.lock().unwrap();
        let link = links.entry(key.to_string()).or_default();
        match r {
            Ok(c) => {
                link.client = Some(c.clone());
                link.state = HostState::Connected;
                link.error = None;
                Ok((c, true))
            }
            Err(e) => {
                link.client = None;
                link.state = if is_permanent(&e) { HostState::Error } else { HostState::Reconnecting };
                link.error = Some(message(&e));
                Err(format!("{}: {}", entry.name, message(&e)))
            }
        }
    }

    /// 연결이 끊겼다고 표시한다. 다시 붙기 반복을 시작해야 하면 참 (이미 돌고 있거나 오류 상태면 거짓).
    pub fn mark_lost(&self, key: &str) -> bool {
        let mut links = self.links.lock().unwrap();
        let link = links.entry(key.to_string()).or_default();
        link.client = None;
        if link.state != HostState::Error {
            link.state = HostState::Reconnecting;
        }
        if link.retrying || link.state == HostState::Error || !self.contains(key) {
            return false;
        }
        link.retrying = true;
        true
    }

    pub fn retry_done(&self, key: &str) {
        if let Some(l) = self.links.lock().unwrap().get_mut(key) {
            l.retrying = false;
        }
    }

    /// 연결 코드로 이 컴퓨터를 상대에게 등록하고 목록에 넣는다. 같은 컴퓨터를 다시 넣으면 주소만 바꾼다.
    pub async fn add(&self, addr: &str, code: &str) -> Result<(HostEntry, Client), String> {
        let code: PairCode = code.trim().parse().map_err(|_| "연결 코드 형식이 아닙니다 (예: XAW7-NHK4-43C3-NTY9-PDAC-MT8Z)".to_string())?;
        let addr = hfc_net::with_default_port(addr);
        let id = Identity::load_or_create(&self.home).map_err(|e| e.to_string())?;
        let fp = hfc_net::pair(&addr, &id, &code, &hfc_net::device_name()).await.map_err(|e| e.to_string())?;
        let c = Client::connect_tls(&addr, &id, fp, "gui").await.map_err(|e| message(&e))?;
        let key = fp.to_string()[..16].to_string();
        let name = if c.hello.host_name.trim().is_empty() { addr.clone() } else { c.hello.host_name.clone() };
        let entry = HostEntry { key: key.clone(), name, addr, fingerprint: fp };
        {
            let mut list = self.list.lock().unwrap();
            let mut next = list.clone();
            next.retain(|h| h.key != key);
            next.push(entry.clone());
            self.save(&next).map_err(|e| e.to_string())?;
            *list = next;
        }
        let mut links = self.links.lock().unwrap();
        let link = links.entry(key).or_default();
        link.client = Some(c.clone());
        link.state = HostState::Connected;
        link.error = None;
        Ok((entry, c))
    }

    /// 목록에서 지우고 연결을 끊는다 (상대 컴퓨터의 등록은 그쪽에서 `hfc serve revoke`로 지운다).
    pub fn remove(&self, key: &str) -> Result<(), String> {
        let mut list = self.list.lock().unwrap();
        let mut next = list.clone();
        next.retain(|h| h.key != key);
        self.save(&next).map_err(|e| e.to_string())?;
        *list = next;
        drop(list);
        self.links.lock().unwrap().remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_survives_reload_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let h = Hosts::load(dir.path());
        assert!(h.entries().is_empty());
        let e = HostEntry { key: "abcd".into(), name: "mini".into(), addr: "100.64.0.2:47600".into(), fingerprint: Fingerprint([3; 32]) };
        h.save(&[e]).unwrap();
        let h = Hosts::load(dir.path());
        assert_eq!(h.entries()[0].name, "mini");
        assert!(h.contains("abcd"));
        h.remove("abcd").unwrap();
        assert!(Hosts::load(dir.path()).entries().is_empty());
    }

    #[test]
    fn lost_link_retries_once_and_not_after_permanent_error() {
        let dir = tempfile::tempdir().unwrap();
        let h = Hosts::load(dir.path());
        let e = HostEntry { key: "k".into(), name: "mini".into(), addr: "127.0.0.1:1".into(), fingerprint: Fingerprint([3; 32]) };
        h.save(&[e.clone()]).unwrap();
        *h.list.lock().unwrap() = vec![e];
        assert!(h.mark_lost("k"));
        assert!(!h.mark_lost("k"), "second loop while one is running");
        h.retry_done("k");
        h.links.lock().unwrap().get_mut("k").unwrap().state = HostState::Error;
        assert!(!h.mark_lost("k"), "no retry after denied/fingerprint");
        assert!(!h.mark_lost("unknown"));
    }

    #[tokio::test]
    async fn unknown_host_and_bad_code_are_explained() {
        let dir = tempfile::tempdir().unwrap();
        let h = Hosts::load(dir.path());
        assert!(h.connect("nope").await.err().unwrap().contains("등록되지 않은"));
        assert!(h.add("127.0.0.1", "hello").await.err().unwrap().contains("연결 코드"));
    }
}
