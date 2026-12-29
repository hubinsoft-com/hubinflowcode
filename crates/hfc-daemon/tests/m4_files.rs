// M4 완료 조건 검증: 파일 변경 감시 알림, 색인 갱신, 10만 파일 빠른 열기 성능
mod common;

use std::time::{Duration, Instant};

use common::{TestDaemon, eventually};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn watch_emits_changes_and_refreshes_index() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let root = hfc_daemon::platform::canonicalize(d._dir.path()).unwrap().join("proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.rs"), "fn a() {}\n").unwrap();
    c.call_value("fs.watch", json!({ "root": root })).await.unwrap();
    let mut ev = c.subscribe();
    tokio::time::sleep(Duration::from_millis(300)).await;

    std::fs::write(root.join("src/new_file.rs"), "// agent wrote this\n").unwrap();
    let got = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let m = ev.recv().await.unwrap();
            if m.method.as_deref() == Some("fs.changed") {
                let p = m.params.unwrap();
                if p["paths"].as_array().unwrap().iter().any(|x| x.as_str().unwrap().ends_with("new_file.rs")) {
                    return true;
                }
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(got, "fs.changed for new_file.rs");
    assert!(
        eventually(|| async {
            let v = c.call_value("files.find", json!({ "root": root, "query": "newfile" })).await.unwrap();
            v.as_array().unwrap().iter().any(|x| x == "src/new_file.rs")
        })
        .await
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "성능 측정 (10만 파일 생성) — cargo test -- --ignored"]
async fn quick_open_100k_files_under_100ms() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let root = std::fs::canonicalize(d._dir.path()).unwrap().join("big");
    for i in 0..1000 {
        let dir = root.join(format!("pkg{i:04}/src"));
        std::fs::create_dir_all(&dir).unwrap();
        for j in 0..100 {
            std::fs::write(dir.join(format!("module_{j:03}.ts")), "").unwrap();
        }
    }
    c.call_value("fs.watch", json!({ "root": root })).await.unwrap();
    // 색인 준비를 기다린다
    tokio::time::sleep(Duration::from_secs(3)).await;
    let t = Instant::now();
    let v = c.call_value("files.find", json!({ "root": root, "query": "pkg0500 mod042", "limit": 50 })).await.unwrap();
    let ms = t.elapsed().as_millis();
    println!("files.find over 100k files: {ms}ms, top={}", v[0]);
    assert!(v[0].as_str().unwrap().contains("pkg0500"));
    assert!(ms < 100, "took {ms}ms");
    d.stop().await;
}
