// 데몬 단일 인스턴스 보장을 위한 잠금 파일 (flock)
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("another hfcd is already running (lock held: {0})")]
    AlreadyRunning(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// 잡고 있는 동안만 유효한 잠금. drop 시 OS가 해제한다.
pub struct DaemonLock {
    _file: File,
}

impl DaemonLock {
    pub fn acquire(path: &Path, proto: u32) -> Result<Self, LockError> {
        let mut file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let info = std::fs::read_to_string(path).unwrap_or_default();
                return Err(LockError::AlreadyRunning(info.trim().to_string()));
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        file.set_len(0)?;
        writeln!(file, "pid={} proto={}", std::process::id(), proto)?;
        file.flush()?;
        Ok(DaemonLock { _file: file })
    }
}
