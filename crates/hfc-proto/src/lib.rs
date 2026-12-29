// 데몬·클라이언트·훅이 공유하는 프로토콜 타입, 프레이밍, 버전 상수
pub mod frame;
pub mod ipc;
pub mod rpc;
pub mod types;

/// 클라이언트-데몬 프로토콜 메이저 버전. 다르면 연결을 거절한다.
pub const PROTO_VERSION: u32 = 1;

/// 빌드 버전 (Cargo 패키지 버전).
pub const BUILD_VERSION: &str = env!("CARGO_PKG_VERSION");
