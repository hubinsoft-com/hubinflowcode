// 이 컴퓨터의 기기 신원: 자체 서명 인증서와 개인 키 (~/.hfc/identity.json, 0600), SHA-256 지문
use std::io::Write;
use std::path::Path;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};

/// 인증서 전체의 SHA-256. 기기를 가리키는 이름이자 신뢰의 기준이다.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint(pub [u8; 32]);

impl Fingerprint {
    pub fn of(cert: &[u8]) -> Self {
        let d = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, cert);
        Fingerprint(d.as_ref().try_into().expect("sha256"))
    }
}

impl std::fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&to_hex(&self.0))
    }
}

impl std::fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Fingerprint({self})")
    }
}

impl Serialize for Fingerprint {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Fingerprint {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        from_hex(&s).and_then(|b| b.try_into().ok()).map(Fingerprint).ok_or_else(|| serde::de::Error::custom("bad fingerprint"))
    }
}

pub(crate) fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.is_ascii() || s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

#[derive(Serialize, Deserialize)]
struct Stored {
    cert: String,
    key: String,
}

pub struct Identity {
    cert: Vec<u8>,
    key: Vec<u8>,
}

impl Identity {
    fn generate() -> std::io::Result<Identity> {
        let mk = || -> Result<Identity, rcgen::Error> {
            let mut p = rcgen::CertificateParams::new(vec!["hfc".to_string()])?;
            // 미등록 상대에게도 보이는 값이므로 컴퓨터 이름을 넣지 않는다
            p.distinguished_name = rcgen::DistinguishedName::new();
            p.distinguished_name.push(rcgen::DnType::CommonName, "hfc");
            let key = rcgen::KeyPair::generate()?;
            let cert = p.self_signed(&key)?;
            Ok(Identity { cert: cert.der().to_vec(), key: key.serialize_der() })
        };
        mk().map_err(std::io::Error::other)
    }

    /// `<home>/identity.json`을 읽고, 없으면 만든다. 깨진 파일은 다시 만들지 않고 실패한다
    /// (새로 만들면 등록해 둔 모든 컴퓨터와의 연결이 조용히 끊긴다).
    pub fn load_or_create(home: &Path) -> std::io::Result<Identity> {
        let path = home.join("identity.json");
        if !path.exists() {
            std::fs::create_dir_all(home)?;
            let id = Self::generate()?;
            let body = serde_json::to_vec(&Stored { cert: to_hex(&id.cert), key: to_hex(&id.key) })?;
            // 데몬과 CLI가 동시에 만들어도 먼저 놓인 하나만 쓰이게: 임시 파일에 다 쓴 뒤 link (이미 있으면 실패)
            let tmp = home.join(format!("identity.{}.{}.tmp", std::process::id(), to_hex(&Fingerprint::of(&id.cert).0[..4])));
            write_private(&tmp, &body)?;
            let linked = std::fs::hard_link(&tmp, &path);
            let _ = std::fs::remove_file(&tmp);
            match linked {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
                _ => {}
            }
        }
        let bad = || std::io::Error::other(format!("{}를 읽을 수 없습니다 (손상됨)", path.display()));
        let s: Stored = serde_json::from_slice(&std::fs::read(&path)?).map_err(|_| bad())?;
        Ok(Identity { cert: from_hex(&s.cert).ok_or_else(bad)?, key: from_hex(&s.key).ok_or_else(bad)? })
    }

    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::of(&self.cert)
    }

    pub(crate) fn cert_der(&self) -> CertificateDer<'static> {
        CertificateDer::from(self.cert.clone())
    }

    pub(crate) fn key_der(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()))
    }
}

/// 본인만 읽을 수 있는 새 파일을 쓴다.
fn write_private(path: &Path, body: &[u8]) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(path)?;
    f.write_all(body)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn created_once_private_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let a = Identity::load_or_create(dir.path()).unwrap().fingerprint();
        assert_eq!(a, Identity::load_or_create(dir.path()).unwrap().fingerprint());
        let path = dir.path().join("identity.json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "임시 파일이 남지 않는다");
        std::fs::write(&path, "{").unwrap();
        assert!(Identity::load_or_create(dir.path()).is_err(), "깨진 신원을 조용히 새로 만들지 않는다");
    }

    #[test]
    fn concurrent_create_agrees() {
        let dir = tempfile::tempdir().unwrap();
        let ids: Vec<_> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..8).map(|_| s.spawn(|| Identity::load_or_create(dir.path()).unwrap().fingerprint())).collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(ids.iter().all(|f| *f == ids[0]));
    }
}
