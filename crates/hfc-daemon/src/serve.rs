// `hfc serve`: Tailscale 주소(또는 허용하면 같은 LAN)에서 원격 접속을 받고, 상호 TLS 지문으로 등록된 기기만 들여보낸다
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hfc_net::{Acceptor, Fingerprint, Greeting, Identity, NetError, PREAUTH_TIMEOUT, PairCode, PairReply, PairRequest, ServerStream, recv_msg, send_msg};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore, oneshot};
use tracing::{info, warn};

use crate::server::{Origin, handle_conn};
use crate::state::DaemonState;
use crate::user_config::{ServeSection, UserConfig};

/// 인증이 끝나지 않은 연결을 동시에 이만큼만 받는다
const MAX_PREAUTH: usize = 16;
/// 거부한 뒤 자리를 잡고 쉬는 시간 (마구잡이 시도를 늦춘다)
const DENY_DELAY: Duration = Duration::from_secs(1);
/// Tailscale 상태를 다시 보는 간격
const PROBE: Duration = Duration::from_secs(10);
const PAIR_TTL_SECS: i64 = 5 * 60;
const PAIR_TRIES: u8 = 5;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    pub fingerprint: Fingerprint,
    pub paired_at: i64,
    pub last_seen: Option<i64>,
}

/// ~/.hfc/serve.json
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Saved {
    enabled: bool,
    /// 같은 LAN(사설망 주소)에서 오는 접속도 받는다. 끄면 Tailscale 주소에서만 받는다
    #[serde(default)]
    lan: bool,
    devices: Vec<Device>,
}

struct Pairing {
    secret: [u8; 5],
    expires: i64,
    tries: u8,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    pairing: Option<Pairing>,
    /// 연결 번호 → (기기, 보내거나 버리면 끊긴다)
    conns: HashMap<u64, (Fingerprint, oneshot::Sender<()>)>,
    listening: Option<SocketAddr>,
    error: Option<String>,
    /// 거부 기록을 주소마다 1분에 한 번만 남긴다
    denied_at: HashMap<IpAddr, i64>,
}

pub struct Serve {
    path: PathBuf,
    inner: Mutex<Inner>,
    wake: Notify,
    next_conn: AtomicU64,
}

/// 들여보낸 연결. 버리면 목록에서 빠진다.
struct Admitted {
    serve: Arc<Serve>,
    id: u64,
    cancel: Option<oneshot::Receiver<()>>,
}

impl Drop for Admitted {
    fn drop(&mut self) {
        self.serve.inner.lock().unwrap().conns.remove(&self.id);
    }
}

enum Verdict {
    Ok(Admitted),
    Pair,
    Denied,
}

impl Serve {
    pub fn load(home: &Path) -> Serve {
        let path = home.join("serve.json");
        let saved = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                warn!("invalid {}: {e} — serve stays off", path.display());
                Saved::default()
            }),
            Err(_) => Saved::default(),
        };
        Serve { path, inner: Mutex::new(Inner { saved, ..Default::default() }), wake: Notify::new(), next_conn: AtomicU64::new(1) }
    }

    /// 파일에 먼저 쓰고 성공했을 때만 메모리를 바꾼다 (해제한 기기가 재시작 뒤 되살아나지 않도록).
    fn update(&self, inner: &mut Inner, f: impl FnOnce(&mut Saved)) -> anyhow::Result<()> {
        let mut next = inner.saved.clone();
        f(&mut next);
        let tmp = self.path.with_extension("json.tmp");
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        std::io::Write::write_all(&mut o.open(&tmp)?, &serde_json::to_vec_pretty(&next)?)?;
        std::fs::rename(&tmp, &self.path)?;
        inner.saved = next;
        Ok(())
    }

    pub fn set_enabled(&self, on: bool) -> anyhow::Result<()> {
        let mut i = self.inner.lock().unwrap();
        self.update(&mut i, |s| s.enabled = on)?;
        if !on {
            i.pairing = None;
            i.conns.clear();
        }
        i.error = None;
        drop(i);
        self.wake.notify_one();
        Ok(())
    }

    /// LAN 접속 허용을 바꾼다. 열린 서버는 새 주소로 다시 연다.
    pub fn set_lan(&self, lan: bool) -> anyhow::Result<()> {
        let mut i = self.inner.lock().unwrap();
        self.update(&mut i, |s| s.lan = lan)?;
        drop(i);
        self.wake.notify_one();
        Ok(())
    }

    /// 일회용 연결 코드와 상대가 넣을 주소들을 만든다. 이전 코드는 못 쓰게 된다.
    pub fn start_pairing(&self, server: &Fingerprint) -> Result<(PairCode, Vec<SocketAddr>), String> {
        let mut i = self.inner.lock().unwrap();
        let addr = i.listening.ok_or_else(|| i.error.clone().unwrap_or_else(|| "원격 접속이 꺼져 있습니다. 먼저 접속을 허용하세요".into()))?;
        let code = PairCode::new(server);
        i.pairing = Some(Pairing { secret: code.secret, expires: now() + PAIR_TTL_SECS, tries: 0 });
        Ok((code, reachable(addr, i.saved.lan)))
    }

    /// 연결 코드를 확인하고 맞으면 기기를 등록한다. 코드는 한 번 맞거나 5번 틀리면 버린다.
    fn finish_pairing(&self, device: Fingerprint, req: &PairRequest, at: i64) -> bool {
        let mut i = self.inner.lock().unwrap();
        let Some(p) = i.pairing.as_mut().filter(|p| p.expires > at) else {
            i.pairing = None;
            return false;
        };
        let want: String = p.secret.iter().map(|b| format!("{b:02x}")).collect();
        // 길이와 내용이 시간으로 새지 않도록 해시끼리 비교한다
        if Fingerprint::of(req.secret.as_bytes()) != Fingerprint::of(want.as_bytes()) {
            p.tries += 1;
            if p.tries >= PAIR_TRIES {
                i.pairing = None;
            }
            return false;
        }
        i.pairing = None;
        let dev = Device { name: clean_name(&req.name), fingerprint: device, paired_at: at, last_seen: None };
        let r = self.update(&mut i, |s| {
            s.devices.retain(|d| d.fingerprint != device);
            s.devices.push(dev);
        });
        if let Err(e) = &r {
            warn!("cannot save paired device: {e}");
        }
        r.is_ok()
    }

    /// 기기를 등록 해제하고 열린 연결을 끊는다. `which`는 이름 또는 지문 앞부분(8자 이상).
    pub fn revoke(&self, which: &str) -> Result<Device, String> {
        let mut i = self.inner.lock().unwrap();
        let hit = |d: &&Device| d.name == which || (which.len() >= 8 && d.fingerprint.to_string().starts_with(&which.to_lowercase()));
        let found: Vec<Device> = i.saved.devices.iter().filter(hit).cloned().collect();
        let dev = match found.as_slice() {
            [d] => d.clone(),
            [] => return Err(format!("등록된 기기가 아닙니다: {which}")),
            _ => return Err(format!("'{which}'에 맞는 기기가 여러 대입니다. 지문 앞 8자 이상으로 지정하세요")),
        };
        self.update(&mut i, |s| s.devices.retain(|d| d.fingerprint != dev.fingerprint)).map_err(|e| e.to_string())?;
        i.conns.retain(|_, (f, _)| *f != dev.fingerprint);
        Ok(dev)
    }

    /// 등록 확인과 연결 목록 추가를 한 잠금 안에서 한다 — 그 사이 해제된 기기가 남지 않는다.
    fn admit(self: &Arc<Self>, device: Fingerprint, at: i64) -> Verdict {
        let mut i = self.inner.lock().unwrap();
        if !i.saved.enabled {
            return Verdict::Denied;
        }
        if i.saved.devices.iter().any(|d| d.fingerprint == device) {
            let _ = self.update(&mut i, |s| {
                for d in s.devices.iter_mut().filter(|d| d.fingerprint == device) {
                    d.last_seen = Some(at);
                }
            });
            let id = self.next_conn.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            i.conns.insert(id, (device, tx));
            return Verdict::Ok(Admitted { serve: self.clone(), id, cancel: Some(rx) });
        }
        if i.pairing.as_ref().is_some_and(|p| p.expires > at) { Verdict::Pair } else { Verdict::Denied }
    }

    pub fn disconnect_all(&self) {
        self.inner.lock().unwrap().conns.clear();
    }

    pub fn status(&self) -> Value {
        let i = self.inner.lock().unwrap();
        let at = now();
        json!({
            "enabled": i.saved.enabled,
            "lan": i.saved.lan,
            "listening": i.listening,
            "addrs": i.listening.map(|a| reachable(a, i.saved.lan)).unwrap_or_default(),
            "error": i.error,
            "pairing": i.pairing.as_ref().is_some_and(|p| p.expires > at),
            "devices": i.saved.devices.iter().map(|d| json!({
                "name": d.name, "fingerprint": d.fingerprint, "paired_at": d.paired_at, "last_seen": d.last_seen,
                "connections": i.conns.values().filter(|(f, _)| *f == d.fingerprint).count(),
            })).collect::<Vec<_>>(),
        })
    }

    fn should_log_denied(&self, ip: IpAddr, at: i64) -> bool {
        let mut i = self.inner.lock().unwrap();
        i.denied_at.retain(|_, t| at - *t < 60);
        match i.denied_at.entry(ip) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(at);
                true
            }
            _ => false,
        }
    }
}

/// 원격이 보낸 이름은 터미널에 그대로 출력되므로 제어 문자를 빼고 줄인다.
fn clean_name(s: &str) -> String {
    let n: String = s.chars().filter(|c| !c.is_control()).take(64).collect();
    let n = n.trim();
    if n.is_empty() { "이름 없음".into() } else { n.into() }
}

/// 열어도 되는 주소: Tailscale 대역(100.64.0.0/10). 루프백은 이 컴퓨터 안에서만 닿으므로 함께 허용한다(테스트용).
fn allowed(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_loopback() || (v.octets()[0] == 100 && v.octets()[1] & 0xC0 == 64),
        IpAddr::V6(_) => false,
    }
}

/// LAN 모드에서 들여보내는 상대: 사설망·링크 로컬·Tailscale·루프백 주소 (공인 IP에서 온 접속은 TLS 전에 끊는다)
fn private(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_link_local() || allowed(ip),
        IpAddr::V6(v) => v.to_ipv4_mapped().is_some_and(|m| private(&IpAddr::V4(m))),
    }
}

/// 다른 컴퓨터가 넣을 주소들. LAN 모드는 모든 주소에서 받으므로 이 컴퓨터의 사설망 주소들을 알려 준다
/// (기본 경로의 주소 먼저, 가상 장치 등 나머지, Tailscale 나중).
fn reachable(listening: SocketAddr, lan: bool) -> Vec<SocketAddr> {
    if !lan || !listening.ip().is_unspecified() {
        return vec![listening];
    }
    let main = primary_ip();
    let mut ips: Vec<IpAddr> = interface_ips().into_iter().chain(main).filter(|ip| private(ip) && !ip.is_loopback()).collect();
    ips.sort_by_key(|ip| (Some(*ip) != main, allowed(ip), *ip));
    ips.dedup();
    if ips.is_empty() {
        return vec![SocketAddr::new(Ipv4Addr::LOCALHOST.into(), listening.port())];
    }
    ips.into_iter().map(|ip| SocketAddr::new(ip, listening.port())).collect()
}

/// 켜져 있는 네트워크 장치들의 IPv4 주소
#[cfg(unix)]
fn interface_ips() -> Vec<IpAddr> {
    let mut out = Vec::new();
    // SAFETY: getifaddrs가 준 목록을 읽기만 하고 끝에서 한 번 돌려준다
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return out;
        }
        let mut p = ifap;
        while !p.is_null() {
            let a = (*p).ifa_addr;
            let up = (*p).ifa_flags & libc::IFF_UP as libc::c_uint != 0;
            if up && !a.is_null() && i32::from((*a).sa_family) == libc::AF_INET {
                let sin = &*(a as *const libc::sockaddr_in);
                out.push(IpAddr::V4(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr))));
            }
            p = (*p).ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    out
}

#[cfg(windows)]
fn interface_ips() -> Vec<IpAddr> {
    Vec::new()
}

/// 기본 경로의 주소 (UDP connect는 경로만 고르고 패킷은 보내지 않는다)
fn primary_ip() -> Option<IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    Some(s.local_addr().ok()?.ip())
}

fn find_tailscale(cfg: &ServeSection) -> Option<PathBuf> {
    if let Some(p) = &cfg.tailscale {
        return Some(PathBuf::from(p));
    }
    let name = if cfg!(windows) { "tailscale.exe" } else { "tailscale" };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin", r"C:\Program Files\Tailscale"].map(PathBuf::from));
    let mut all: Vec<PathBuf> = dirs.into_iter().map(|d| d.join(name)).collect();
    all.push("/Applications/Tailscale.app/Contents/MacOS/Tailscale".into());
    all.into_iter().find(|p| p.is_file())
}

/// 지금 켜져 있는 Tailscale의 이 컴퓨터 주소
async fn tailscale_ip(cfg: &ServeSection) -> Result<IpAddr, String> {
    let cli = find_tailscale(cfg).ok_or("Tailscale을 찾을 수 없습니다. 설치하고 로그인하세요")?;
    let out = tokio::process::Command::new(&cli)
        .args(["status", "--json", "--peers=false"])
        // macOS 앱 실행 파일이 화면 대신 명령줄로 동작하게 한다
        .env("TAILSCALE_BE_CLI", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(5), out)
        .await
        .map_err(|_| "Tailscale이 응답하지 않습니다".to_string())?
        .map_err(|e| format!("{}: {e}", cli.display()))?;
    parse_status(&out.stdout)
}

fn parse_status(json: &[u8]) -> Result<IpAddr, String> {
    let v: Value = serde_json::from_slice(json).map_err(|_| "Tailscale 상태를 읽을 수 없습니다. 켜져 있는지 확인하세요".to_string())?;
    if v["BackendState"] != "Running" {
        return Err(format!("Tailscale이 연결되어 있지 않습니다 ({})", v["BackendState"].as_str().unwrap_or("?")));
    }
    let ips = v["TailscaleIPs"].as_array().cloned().unwrap_or_default();
    ips.iter()
        .filter_map(|i| i.as_str()?.parse::<IpAddr>().ok())
        .find(allowed)
        .ok_or_else(|| "Tailscale 주소(100.64.0.0/10)가 없습니다".into())
}

/// 켜져 있는 동안 Tailscale 주소를 지켜보며 서버를 열고 닫는다(LAN 모드는 모든 IPv4 주소에서 연다). 로컬 소켓과는 무관하다.
pub async fn run(state: Arc<DaemonState>) {
    let serve = state.serve.clone();
    let mut open: Option<(SocketAddr, tokio::task::JoinHandle<()>)> = None;
    loop {
        let (enabled, lan) = {
            let i = serve.inner.lock().unwrap();
            (i.saved.enabled, i.saved.lan)
        };
        let cfg = UserConfig::load(&state.paths).serve;
        let want = match (enabled, lan) {
            (false, _) => Ok(None),
            (true, true) => Ok(Some(SocketAddr::new(cfg.lan_bind.unwrap_or(Ipv4Addr::UNSPECIFIED.into()), cfg.port))),
            (true, false) => tailscale_ip(&cfg).await.map(|ip| Some(SocketAddr::new(ip, cfg.port))),
        };
        let target = want.as_ref().ok().copied().flatten();
        let keep = matches!(&open, Some((a, t)) if Some(*a) == target && !t.is_finished());
        if !keep {
            if let Some((a, t)) = open.take() {
                t.abort();
                let _ = t.await;
                info!("serve: closed {a}");
            }
            let mut listening = None;
            let mut error = want.err();
            if let Some(addr) = target {
                match listen(&state, addr, lan).await {
                    Ok((real, task)) => {
                        info!("serve: listening on {real}");
                        listening = Some(real);
                        open = Some((addr, task));
                    }
                    Err(e) => error = Some(format!("{addr}를 열 수 없습니다: {e}")),
                }
            }
            let mut i = serve.inner.lock().unwrap();
            if error.is_some() && i.error != error {
                warn!("serve: {}", error.as_deref().unwrap_or(""));
            }
            i.listening = listening;
            i.error = error;
        }
        tokio::select! {
            _ = serve.wake.notified() => {}
            _ = tokio::time::sleep(PROBE), if enabled => {}
            _ = state.wait_shutdown() => break,
        }
    }
    if let Some((_, t)) = open {
        t.abort();
    }
    serve.disconnect_all();
}

async fn listen(state: &Arc<DaemonState>, addr: SocketAddr, lan: bool) -> anyhow::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    anyhow::ensure!(lan || allowed(&addr.ip()), "Tailscale 주소가 아닙니다");
    let acceptor = Acceptor::new(&Identity::load_or_create(state.paths.home())?)?;
    let listener = TcpListener::bind(addr).await?;
    let real = listener.local_addr()?;
    Ok((real, tokio::spawn(accept_loop(listener, acceptor, state.clone(), lan))))
}

async fn accept_loop(listener: TcpListener, acceptor: Acceptor, state: Arc<DaemonState>, lan: bool) {
    let slots = Arc::new(Semaphore::new(MAX_PREAUTH));
    loop {
        let (tcp, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                warn!("serve: accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        if lan && !private(&peer.ip()) {
            if state.serve.should_log_denied(peer.ip(), now()) {
                state.store.log_event("serve.denied", "", &json!({ "peer": peer.ip(), "why": "not a private address" }));
            }
            continue;
        }
        let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
        let (acceptor, state) = (acceptor.clone(), state.clone());
        tokio::spawn(async move {
            match tokio::time::timeout(PREAUTH_TIMEOUT, authenticate(&acceptor, tcp, peer, &state)).await {
                Ok(Ok(Some((stream, mut conn)))) => {
                    drop(slot);
                    let cancel = conn.cancel.take().expect("fresh connection");
                    let (rd, wr) = tokio::io::split(stream);
                    if let Err(e) = handle_conn(rd, wr, state, Origin::Remote, cancel).await {
                        info!("serve: {peer} ended: {e:#}");
                    }
                }
                Ok(Ok(None)) => {} // 등록을 마친 연결
                r => {
                    if let Ok(Err(e)) = r {
                        info!("serve: {peer} rejected: {e}");
                    }
                    tokio::time::sleep(DENY_DELAY).await;
                    drop(slot);
                }
            }
        });
    }
}

/// TLS → 지문 확인 → 인사말. 등록된 기기면 연결을, 방금 등록을 마쳤으면 None을 돌려준다.
async fn authenticate(acceptor: &Acceptor, tcp: TcpStream, peer: SocketAddr, state: &Arc<DaemonState>) -> Result<Option<(ServerStream, Admitted)>, NetError> {
    let serve = &state.serve;
    let (mut s, device) = acceptor.accept(tcp).await.map_err(NetError::Tls)?;
    let deny = |why: &str| {
        if serve.should_log_denied(peer.ip(), now()) {
            state.store.log_event("serve.denied", &device.to_string(), &json!({ "peer": peer.ip(), "why": why }));
        }
    };
    match serve.admit(device, now()) {
        Verdict::Ok(conn) => {
            send_msg(&mut s, &Greeting::Ok).await?;
            state.store.log_event("serve.connected", &device.to_string(), &json!({ "peer": peer.ip() }));
            Ok(Some((s, conn)))
        }
        Verdict::Pair => {
            send_msg(&mut s, &Greeting::Pair).await?;
            let req: PairRequest = recv_msg(&mut s).await?;
            let ok = serve.finish_pairing(device, &req, now());
            send_msg(&mut s, &PairReply { ok }).await?;
            let _ = s.shutdown().await;
            if !ok {
                deny("wrong code");
                return Err(NetError::WrongCode);
            }
            info!("serve: paired {} from {peer}", clean_name(&req.name));
            state.store.log_event("serve.paired", &device.to_string(), &json!({ "peer": peer.ip(), "name": clean_name(&req.name) }));
            Ok(None)
        }
        Verdict::Denied => {
            deny("unknown device");
            send_msg(&mut s, &Greeting::Denied).await?;
            let _ = s.shutdown().await;
            Err(NetError::Denied)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Fingerprint = Fingerprint([1; 32]);
    const B: Fingerprint = Fingerprint([2; 32]);

    fn open_serve(dir: &Path) -> Arc<Serve> {
        let s = Arc::new(Serve::load(dir));
        s.set_enabled(true).unwrap();
        s.inner.lock().unwrap().listening = Some("127.0.0.1:1".parse().unwrap());
        s
    }

    fn req(code: &PairCode) -> PairRequest {
        PairRequest { secret: code.secret.iter().map(|b| format!("{b:02x}")).collect(), name: "\x1b[31m맥북\n".into() }
    }

    #[test]
    fn only_tailscale_addresses() {
        for ok in ["100.64.0.1", "100.127.255.254", "127.0.0.1"] {
            assert!(allowed(&ok.parse().unwrap()), "{ok}");
        }
        for bad in ["0.0.0.0", "192.168.0.2", "10.8.0.1", "100.63.0.1", "100.128.0.1", "8.8.8.8", "::", "::1"] {
            assert!(!allowed(&bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn lan_mode_takes_private_addresses_only() {
        for ok in ["192.168.0.2", "10.8.0.1", "172.16.5.5", "172.31.255.1", "169.254.1.1", "100.64.0.1", "127.0.0.1", "::ffff:192.168.1.9"] {
            assert!(private(&ok.parse().unwrap()), "{ok}");
        }
        for bad in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "1.1.1.1", "::", "2001:db8::1", "::ffff:8.8.8.8"] {
            assert!(!private(&bad.parse().unwrap()), "{bad}");
        }
        let any: SocketAddr = "0.0.0.0:47600".parse().unwrap();
        let addrs = reachable(any, true);
        assert!(!addrs.is_empty() && addrs.iter().all(|a| a.port() == 47600 && !a.ip().is_unspecified()), "{addrs:?}");
        assert_eq!(reachable("100.64.0.1:9".parse().unwrap(), false), vec!["100.64.0.1:9".parse::<SocketAddr>().unwrap()]);
    }

    #[test]
    fn parses_tailscale_status() {
        let up = br#"{"BackendState":"Running","TailscaleIPs":["fd7a:115c:a1e0::1","100.101.2.3"]}"#;
        assert_eq!(parse_status(up).unwrap().to_string(), "100.101.2.3");
        assert!(parse_status(br#"{"BackendState":"Stopped","TailscaleIPs":["100.101.2.3"]}"#).is_err());
        assert!(parse_status(br#"{"BackendState":"Running","TailscaleIPs":["192.168.0.2"]}"#).is_err());
        assert!(parse_status(b"").is_err());
    }

    #[test]
    fn code_is_single_use_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let s = open_serve(dir.path());
        assert!(matches!(s.admit(A, now()), Verdict::Denied));
        let (code, _) = s.start_pairing(&B).unwrap();
        assert!(matches!(s.admit(A, now()), Verdict::Pair));
        // 만료 뒤에는 맞는 코드도, 등록 단계 진입도 안 된다
        assert!(matches!(s.admit(A, now() + PAIR_TTL_SECS + 1), Verdict::Denied));
        assert!(!s.finish_pairing(A, &req(&code), now() + PAIR_TTL_SECS + 1));
        assert!(!s.finish_pairing(A, &req(&code), now()), "만료로 버린 코드는 되살아나지 않는다");
        let (code, _) = s.start_pairing(&B).unwrap();
        assert!(s.finish_pairing(A, &req(&code), now()));
        assert!(!s.finish_pairing(B, &req(&code), now()), "한 번 쓴 코드");
        assert!(matches!(s.admit(A, now()), Verdict::Ok(_)));
        assert_eq!(s.status()["devices"][0]["name"], "[31m맥북", "제어 문자는 빠진다");
    }

    #[test]
    fn five_wrong_codes_burn_the_code() {
        let dir = tempfile::tempdir().unwrap();
        let s = open_serve(dir.path());
        let (code, _) = s.start_pairing(&B).unwrap();
        let wrong = PairRequest { secret: "00".into(), name: "x".into() };
        for _ in 0..PAIR_TRIES {
            assert!(!s.finish_pairing(A, &wrong, now()));
        }
        assert!(!s.finish_pairing(A, &req(&code), now()));
        assert!(matches!(s.admit(A, now()), Verdict::Denied));
    }

    #[test]
    fn revoke_and_off_cut_connections_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let s = open_serve(dir.path());
        let pair = |f| {
            let (code, _) = s.start_pairing(&B).unwrap();
            assert!(s.finish_pairing(f, &req(&code), now()));
        };
        let cut = |v: &mut Verdict| match v {
            Verdict::Ok(c) => c.cancel.as_mut().unwrap().try_recv() == Err(oneshot::error::TryRecvError::Closed),
            _ => panic!("not admitted"),
        };
        pair(A);
        pair(B);
        let (mut a, mut b) = (s.admit(A, now()), s.admit(B, now()));
        assert!(s.revoke("[31m맥북").is_err(), "이름이 겹치면 고르지 않는다");
        s.revoke(&A.to_string()[..8]).unwrap();
        assert!(cut(&mut a) && !cut(&mut b));
        assert!(matches!(s.admit(A, now()), Verdict::Denied));
        s.set_enabled(false).unwrap();
        assert!(cut(&mut b));
        assert!(matches!(s.admit(B, now()), Verdict::Denied), "꺼져 있으면 등록된 기기도 거부");
        let again = Arc::new(Serve::load(dir.path()));
        assert_eq!(again.status()["enabled"], false);
        assert_eq!(again.status()["devices"].as_array().unwrap().len(), 1);
    }
}
