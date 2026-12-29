// JSON-RPC 2.0 메시지 구조와 생성 헬퍼
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub const PARSE: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL: i64 = -32603;
    /// hello 전에 다른 메서드를 호출함
    pub const NOT_HANDSHAKEN: i64 = -32001;
    /// 프로토콜 버전 불일치
    pub const VERSION_MISMATCH: i64 = -32002;
    /// 대상이 없음 (세션, 워크스페이스 등)
    pub const NOT_FOUND: i64 = -32003;
    /// 상태 충돌 (etag 불일치, 미커밋 변경 등)
    pub const CONFLICT: i64 = -32004;

    pub fn new(code: i64, message: impl Into<String>) -> Self {
        RpcError { code, message: message.into(), data: None }
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "rpc error {}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

/// 요청·응답·알림을 모두 담는 단일 메시지 구조.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcMessage {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcMessage {
    fn base() -> Self {
        RpcMessage { jsonrpc: "2.0".into(), id: None, method: None, params: None, result: None, error: None }
    }

    pub fn request(id: u64, method: impl Into<String>, params: Value) -> Self {
        RpcMessage { id: Some(id), method: Some(method.into()), params: Some(params), ..Self::base() }
    }

    pub fn notification(method: impl Into<String>, params: Value) -> Self {
        RpcMessage { method: Some(method.into()), params: Some(params), ..Self::base() }
    }

    pub fn response(id: u64, result: Value) -> Self {
        RpcMessage { id: Some(id), result: Some(result), ..Self::base() }
    }

    pub fn error_response(id: Option<u64>, error: RpcError) -> Self {
        RpcMessage { id, error: Some(error), ..Self::base() }
    }

    pub fn is_request(&self) -> bool {
        self.id.is_some() && self.method.is_some()
    }

    pub fn is_notification(&self) -> bool {
        self.id.is_none() && self.method.is_some()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("RpcMessage serialize")
    }
}
