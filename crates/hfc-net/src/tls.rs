// 상호 TLS 1.3: 인증기관 대신 인증서 지문으로 상대를 확인한다
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig, SignatureScheme};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::code::PairCode;
use crate::identity::{Fingerprint, Identity, to_hex};
use crate::{Greeting, NetError, PREAUTH_TIMEOUT, PairReply, PairRequest, recv_msg, send_msg};

pub type ClientStream = tokio_rustls::client::TlsStream<TcpStream>;
pub type ServerStream = tokio_rustls::server::TlsStream<TcpStream>;

/// 연결하려는 서버의 지문
#[derive(Debug, Clone, Copy)]
pub enum Expect {
    /// 등록해 둔 전체 지문
    Exact(Fingerprint),
    /// 연결 코드에 든 앞 80비트 (등록할 때만)
    Prefix([u8; 10]),
}

impl Expect {
    fn matches(&self, f: &Fingerprint) -> bool {
        match self {
            Expect::Exact(e) => e == f,
            Expect::Prefix(p) => f.0[..10] == p[..],
        }
    }
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// 지문이 맞는 서버만 받는다. 개인 키를 가졌는지는 핸드셰이크 서명으로 확인한다.
#[derive(Debug)]
struct PinnedServer {
    expect: Expect,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedServer {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if self.expect.matches(&Fingerprint::of(end_entity)) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure))
        }
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 only".into()))
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// 어떤 기기 인증서든 받되 개인 키를 가졌는지만 확인한다. 등록된 기기인지는 호출자가 지문으로 판단한다
/// (미등록 기기도 연결 코드를 낼 수 있어야 하므로).
#[derive(Debug)]
struct AnyDevice {
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for AnyDevice {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 only".into()))
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// 응답이 없는 상대를 OS가 45초 안에 알아채게 하고, 키 입력이 모였다 나가지 않게 한다.
fn tune(tcp: &TcpStream) {
    let _ = tcp.set_nodelay(true);
    let t = Duration::from_secs(15);
    let ka = socket2::TcpKeepalive::new().with_time(t).with_interval(t);
    #[cfg(not(windows))]
    let ka = ka.with_retries(2);
    let _ = socket2::SockRef::from(tcp).set_tcp_keepalive(&ka);
}

/// 서버 쪽 TLS
#[derive(Clone)]
pub struct Acceptor(TlsAcceptor);

impl Acceptor {
    pub fn new(id: &Identity) -> Result<Acceptor, Error> {
        let provider = provider();
        let mut cfg = ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(Arc::new(AnyDevice { provider }))
            .with_single_cert(vec![id.cert_der()], id.key_der())?;
        // 세션 재개를 쓰지 않는다: 매번 기기 서명을 확인한다
        cfg.send_tls13_tickets = 0;
        Ok(Acceptor(TlsAcceptor::from(Arc::new(cfg))))
    }

    /// TLS를 맺고 상대 기기의 지문을 돌려준다. 제한 시간은 호출자가 건다.
    pub async fn accept(&self, tcp: TcpStream) -> std::io::Result<(ServerStream, Fingerprint)> {
        tune(&tcp);
        let s = self.0.accept(tcp).await?;
        let cert = s.get_ref().1.peer_certificates().and_then(|c| c.first()).ok_or_else(|| std::io::Error::other("no client certificate"))?;
        let fp = Fingerprint::of(cert);
        Ok((s, fp))
    }
}

/// 서버에 TLS로 붙어 지문을 확인하고 인사말까지 받는다.
async fn open(addr: &str, id: &Identity, expect: Expect) -> Result<(ClientStream, Greeting), NetError> {
    let tls = |e: Error| NetError::Tls(std::io::Error::other(e));
    let provider = provider();
    let mut cfg = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(tls)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedServer { expect, provider }))
        .with_client_auth_cert(vec![id.cert_der()], id.key_der())
        .map_err(tls)?;
    cfg.resumption = rustls::client::Resumption::disabled();
    cfg.enable_sni = false;
    let work = async {
        let tcp = TcpStream::connect(addr).await.map_err(|e| NetError::Connect(addr.to_string(), e))?;
        tune(&tcp);
        let name = ServerName::try_from("hfc").expect("static name");
        let mut s = TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await.map_err(|e| {
            let pinned = matches!(
                e.get_ref().and_then(|i| i.downcast_ref::<Error>()),
                Some(Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure))
            );
            if pinned { NetError::Fingerprint } else { NetError::Tls(e) }
        })?;
        let g: Greeting = recv_msg(&mut s).await?;
        Ok((s, g))
    };
    tokio::time::timeout(PREAUTH_TIMEOUT, work).await.map_err(|_| NetError::Timeout)?
}

/// 등록해 둔 서버에 연결한다. 성공하면 바로 hello를 보낼 수 있다.
pub async fn connect(addr: &str, id: &Identity, server: Fingerprint) -> Result<ClientStream, NetError> {
    match open(addr, id, Expect::Exact(server)).await? {
        (s, Greeting::Ok) => Ok(s),
        _ => Err(NetError::Denied),
    }
}

/// 연결 코드로 이 기기를 등록하고 서버의 전체 지문을 돌려준다.
/// 서버 지문이 코드와 다르면 TLS 단계에서 끝나므로 비밀은 나가지 않는다.
pub async fn pair(addr: &str, id: &Identity, code: &PairCode, name: &str) -> Result<Fingerprint, NetError> {
    let (mut s, greeting) = open(addr, id, Expect::Prefix(code.server)).await?;
    let cert = s.get_ref().1.peer_certificates().and_then(|c| c.first()).ok_or_else(|| NetError::Protocol("no server certificate".into()))?;
    let server = Fingerprint::of(cert);
    match greeting {
        Greeting::Ok => Ok(server), // 이미 등록된 기기
        Greeting::Denied => Err(NetError::Denied),
        Greeting::Pair => {
            send_msg(&mut s, &PairRequest { secret: to_hex(&code.secret), name: name.to_string() }).await?;
            let r: PairReply = tokio::time::timeout(PREAUTH_TIMEOUT, recv_msg(&mut s)).await.map_err(|_| NetError::Timeout)??;
            if r.ok { Ok(server) } else { Err(NetError::WrongCode) }
        }
    }
}
