// 소켓 위의 길이 접두 프레임: [u32 길이][u8 종류][payload]
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// 한 프레임의 최대 크기 (종류 바이트 + payload).
pub const MAX_FRAME_LEN: u32 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameKind {
    /// JSON-RPC 2.0 메시지
    Rpc = 0,
    /// PTY 출력 (데몬 → 클라이언트): [u64 session_id][bytes]
    /// bytes가 비어 있으면 "구독이 끊김"(느린 클라이언트) 신호다. 클라이언트는 다시 attach한다.
    PtyOut = 1,
    /// PTY 입력 (클라이언트 → 데몬): [u64 session_id][bytes]
    PtyIn = 2,
    /// 일반 바이트 스트림 (LSP 중계 등): [u64 stream_id][bytes]
    Stream = 3,
}

impl TryFrom<u8> for FrameKind {
    type Error = FrameError;
    fn try_from(v: u8) -> Result<Self, FrameError> {
        Ok(match v {
            0 => FrameKind::Rpc,
            1 => FrameKind::PtyOut,
            2 => FrameKind::PtyIn,
            3 => FrameKind::Stream,
            other => return Err(FrameError::UnknownKind(other)),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub payload: Vec<u8>,
}

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("frame too large: {0}")]
    TooLarge(u32),
    #[error("empty frame")]
    Empty,
    #[error("unknown frame kind {0}")]
    UnknownKind(u8),
    #[error("payload too short for id prefix")]
    ShortPayload,
}

impl Frame {
    pub fn rpc(json: Vec<u8>) -> Self {
        Frame { kind: FrameKind::Rpc, payload: json }
    }

    /// session/stream id를 앞에 붙인 바이트 프레임을 만든다.
    pub fn with_id(kind: FrameKind, id: u64, bytes: &[u8]) -> Self {
        let mut payload = Vec::with_capacity(8 + bytes.len());
        payload.extend_from_slice(&id.to_be_bytes());
        payload.extend_from_slice(bytes);
        Frame { kind, payload }
    }

    /// id 접두 프레임을 (id, bytes)로 나눈다.
    pub fn split_id(&self) -> Result<(u64, &[u8]), FrameError> {
        if self.payload.len() < 8 {
            return Err(FrameError::ShortPayload);
        }
        let id = u64::from_be_bytes(self.payload[..8].try_into().unwrap());
        Ok((id, &self.payload[8..]))
    }
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> Result<Option<Frame>, FrameError> {
    read_frame_max(r, MAX_FRAME_LEN).await
}

/// 크기 상한을 정해 읽는다 (인증 전 상대에게 큰 메모리를 내주지 않도록).
pub async fn read_frame_max<R: AsyncRead + Unpin>(r: &mut R, max: u32) -> Result<Option<Frame>, FrameError> {
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(len_buf);
    if len == 0 {
        return Err(FrameError::Empty);
    }
    if len > max {
        return Err(FrameError::TooLarge(len));
    }
    let mut kind = [0u8; 1];
    r.read_exact(&mut kind).await?;
    let kind = FrameKind::try_from(kind[0])?;
    let mut payload = vec![0u8; (len - 1) as usize];
    r.read_exact(&mut payload).await?;
    Ok(Some(Frame { kind, payload }))
}

pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, frame: &Frame) -> Result<(), FrameError> {
    let len = frame.payload.len() as u64 + 1;
    if len > MAX_FRAME_LEN as u64 {
        return Err(FrameError::TooLarge(len as u32));
    }
    let mut buf = Vec::with_capacity(5 + frame.payload.len());
    buf.extend_from_slice(&(len as u32).to_be_bytes());
    buf.push(frame.kind as u8);
    buf.extend_from_slice(&frame.payload);
    w.write_all(&buf).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        let f1 = Frame::rpc(br#"{"a":1}"#.to_vec());
        let f2 = Frame::with_id(FrameKind::PtyOut, 42, "한글 bytes".as_bytes());
        write_frame(&mut a, &f1).await.unwrap();
        write_frame(&mut a, &f2).await.unwrap();
        drop(a);
        assert_eq!(read_frame(&mut b).await.unwrap().unwrap(), f1);
        let got = read_frame(&mut b).await.unwrap().unwrap();
        let (id, bytes) = got.split_id().unwrap();
        assert_eq!(id, 42);
        assert_eq!(bytes, "한글 bytes".as_bytes());
        assert!(read_frame(&mut b).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_unknown_kind() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&[0, 0, 0, 1, 9]).await.unwrap();
        assert!(matches!(read_frame(&mut b).await, Err(FrameError::UnknownKind(9))));
    }
}
