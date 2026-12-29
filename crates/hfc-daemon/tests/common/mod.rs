// 통합 테스트 공용: 임시 HFC_HOME으로 데몬을 띄우고 종료하는 도우미
#![allow(dead_code)]
use std::time::Duration;

use hfc_client::Client;
use hfc_daemon::HfcPaths;
use serde_json::json;

pub struct TestDaemon {
    pub _dir: tempfile::TempDir,
    pub paths: HfcPaths,
    pub handle: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl TestDaemon {
    pub async fn start() -> Self {
        let dir = tempfile::Builder::new().prefix("hfc").tempdir_in(if cfg!(unix) { "/tmp".into() } else { std::env::temp_dir() }).unwrap();
        let paths = HfcPaths::new(dir.path().join("home"));
        let p = paths.clone();
        let handle = tokio::spawn(async move { hfc_daemon::run(p).await });
        for _ in 0..200 {
            if hfc_proto::ipc::exists(&paths.socket()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        TestDaemon { _dir: dir, paths, handle }
    }

    pub async fn client(&self) -> Client {
        Client::connect(&self.paths.socket(), "test").await.unwrap()
    }

    pub async fn stop(self) {
        let c = self.client().await;
        let _ = c.call_value("daemon.shutdown", json!({})).await;
        tokio::time::timeout(Duration::from_secs(5), self.handle).await.unwrap().unwrap().unwrap();
    }
}

/// 조건이 참이 될 때까지 기다린다 (최대 5초).
pub async fn eventually<F, Fut>(mut f: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..250 {
        if f().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}
