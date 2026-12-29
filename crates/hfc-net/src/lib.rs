// 원격 연결 공용: 기기 신원·지문, 연결 코드, 상호 TLS 접속·수락, 인증 인사말
mod code;
mod identity;
mod tls;

use std::time::Duration;

use hfc_proto::frame::{Frame, FrameError, read_frame_max, write_frame};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};

pub use code::PairCode;
pub use identity::{Fingerprint, Identity};
pub use tls::{Acceptor, ClientStream, Expect, ServerStream, connect, pair};

/// `hfc serve` 기본 포트
pub const DEFAULT_PORT: u16 = 47600;
/// 인증이 끝나기 전에 받는 프레임의 최대 크기
pub const PREAUTH_MAX_FRAME: u32 = 4 * 1024;
/// TLS와 인증을 합친 제한 시간
pub const PREAUTH_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("{0}에 연결할 수 없습니다: {1}")]
    Connect(String, std::io::Error),
    #[error("연결 시간이 초과됐습니다")]
    Timeout,
    #[error("상대 컴퓨터의 지문이 등록된 것과 다릅니다. 다른 컴퓨터이거나 hfc를 새로 설치한 컴퓨터입니다")]
    Fingerprint,
    #[error("등록되지 않았거나 등록이 해제된 기기입니다. 상대 컴퓨터에서 `hfc serve pair`로 다시 등록하세요")]
    Denied,
    #[error("연결 코드가 맞지 않습니다")]
    WrongCode,
    #[error("tls: {0}")]
    Tls(std::io::Error),
    #[error("{0}")]
    Protocol(String),
}

impl From<FrameError> for NetError {
    fn from(e: FrameError) -> Self {
        NetError::Protocol(e.to_string())
    }
}

/// TLS 직후 서버가 가장 먼저 보내는 한 마디. 미등록 기기에는 이 밖의 정보를 주지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Greeting {
    /// 등록된 기기 — 이어서 hello
    Ok,
    /// 미등록이지만 지금 기기 등록을 받는 중 — 이어서 PairRequest
    Pair,
    /// 거부
    Denied,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PairRequest {
    /// 연결 코드의 일회용 비밀 (16진수)
    pub secret: String,
    /// 등록 목록에 보일 이 기기의 이름
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PairReply {
    pub ok: bool,
}

pub async fn send_msg<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, msg: &T) -> Result<(), NetError> {
    write_frame(w, &Frame::rpc(serde_json::to_vec(msg).expect("serialize"))).await?;
    Ok(tokio::io::AsyncWriteExt::flush(w).await.map_err(FrameError::Io)?)
}

/// 인증 단계의 작은 메시지를 받는다.
pub async fn recv_msg<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R) -> Result<T, NetError> {
    let f = read_frame_max(r, PREAUTH_MAX_FRAME).await?.ok_or_else(|| NetError::Protocol("연결이 닫혔습니다".into()))?;
    serde_json::from_slice(&f.payload).map_err(|e| NetError::Protocol(e.to_string()))
}

/// 이 컴퓨터의 이름 (상대 컴퓨터의 등록 목록에 보인다)
pub fn device_name() -> String {
    gethostname::gethostname().to_string_lossy().trim_end_matches(".local").to_string()
}

/// "host", "host:port", "[v6]:port" → 포트까지 있는 주소
pub fn with_default_port(addr: &str) -> String {
    let addr = addr.trim();
    let has_port = match addr.rsplit_once(':') {
        Some((h, p)) => p.parse::<u16>().is_ok() && (!h.contains(':') || h.ends_with(']')),
        None => false,
    };
    if has_port {
        addr.to_string()
    } else if addr.contains(':') && !addr.starts_with('[') {
        format!("[{addr}]:{DEFAULT_PORT}")
    } else {
        format!("{addr}:{DEFAULT_PORT}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_port() {
        assert_eq!(with_default_port("mini"), "mini:47600");
        assert_eq!(with_default_port(" 100.64.0.1:9 "), "100.64.0.1:9");
        assert_eq!(with_default_port("fd7a::1"), "[fd7a::1]:47600");
        assert_eq!(with_default_port("[fd7a::1]"), "[fd7a::1]:47600");
        assert_eq!(with_default_port("[fd7a::1]:9"), "[fd7a::1]:9");
    }
}
