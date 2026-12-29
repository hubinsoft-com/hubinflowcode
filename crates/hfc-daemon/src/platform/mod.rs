// OS에 따라 다른 동작을 한곳에 모은다 (셸, 프로세스 정보, 파일 링크·휴지통, 알림). 바깥에서는 이 모듈의 함수만 쓴다.
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
