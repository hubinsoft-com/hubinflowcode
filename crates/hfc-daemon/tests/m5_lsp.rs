// M5 검증: 언어 서버(clangd) 중계 — initialize 왕복, 진단(publishDiagnostics) 수신, 클라이언트 종료 시 서버 정리
#![cfg(unix)] // sh·zsh로 만든 가짜 에이전트를 쓴다. Windows는 win_port.rs
mod common;

use std::time::Duration;

use common::TestDaemon;
use serde_json::{Value, json};

fn frame(msg: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(msg).unwrap();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend(body);
    out
}

/// 바이트 스트림에서 LSP 메시지를 꺼낸다
fn parse(buf: &mut Vec<u8>) -> Vec<Value> {
    let mut out = vec![];
    loop {
        let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { break };
        let hdr = String::from_utf8_lossy(&buf[..hdr_end]).to_string();
        let len: usize = hdr.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|v| v.trim().parse().ok()).unwrap();
        if buf.len() < hdr_end + 4 + len {
            break;
        }
        let body = buf[hdr_end + 4..hdr_end + 4 + len].to_vec();
        buf.drain(..hdr_end + 4 + len);
        out.push(serde_json::from_slice(&body).unwrap());
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn clangd_roundtrip_and_diagnostics() {
    if !std::path::Path::new("/usr/bin/clangd").exists() {
        eprintln!("clangd not available, skipping");
        return;
    }
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let root = std::fs::canonicalize(d._dir.path()).unwrap().join("cproj");
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("main.c");
    std::fs::write(root.join("util.h"), "int add(int a, int b);\n").unwrap();
    std::fs::write(&file, "#include \"util.h\"\nint main(void) { int x = add(1, 2); return x + undefined_symbol; }\n").unwrap();

    let r = c.call_value("lsp.start", json!({ "root": root, "language": "c" })).await.unwrap();
    let sid = r["stream_id"].as_u64().unwrap();
    assert_eq!(r["server"], "clangd");
    let mut rx = c.stream_output(sid);
    let uri = format!("file://{}", file.display());
    c.send_stream(sid, &frame(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "processId": null, "rootUri": format!("file://{}", root.display()), "capabilities": {} } })))
        .unwrap();

    let mut buf = Vec::new();
    let mut inited = false;
    let mut diag = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline && diag.is_none() {
        let Ok(Some(bytes)) = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await else { continue };
        buf.extend(bytes);
        for m in parse(&mut buf) {
            if m["id"] == 1 && !inited {
                inited = true;
                assert!(m["result"]["capabilities"].is_object());
                c.send_stream(sid, &frame(&json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }))).unwrap();
                c.send_stream(
                    sid,
                    &frame(&json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri, "languageId": "c", "version": 1, "text": std::fs::read_to_string(&file).unwrap() } } })),
                )
                .unwrap();
            }
            if m["method"] == "textDocument/publishDiagnostics" && !m["params"]["diagnostics"].as_array().unwrap().is_empty() {
                diag = Some(m);
            }
        }
    }
    assert!(inited, "initialize response");
    let diag = diag.expect("diagnostics");
    let msg = diag["params"]["diagnostics"][0]["message"].as_str().unwrap();
    assert!(msg.contains("undefined_symbol"), "{msg}");

    // hover on `add` (line 1, char 26)
    c.send_stream(sid, &frame(&json!({ "jsonrpc": "2.0", "id": 7, "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": 1, "character": 26 } } })))
        .unwrap();
    let mut hover = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && hover.is_none() {
        let Ok(Some(bytes)) = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await else { continue };
        buf.extend(bytes);
        for m in parse(&mut buf) {
            if m["id"] == 7 {
                hover = Some(m);
            }
        }
    }
    let hover = hover.expect("hover response");
    eprintln!("hover: {hover}");
    assert!(hover["result"].to_string().contains("add"), "{hover}");
    // 클라이언트가 끊기면 서버도 정리된다
    drop(rx);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "rust-analyzer 필요 (cargo test -- --ignored)"]
async fn rust_analyzer_hover() {
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let root = std::fs::canonicalize(d._dir.path()).unwrap().join("ws");
    let proj = root.join(std::env::var("RA_SUB").unwrap_or_default());
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]\nname = \"ra_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
    let file = proj.join("src/main.rs");
    let text = "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\nfn main() {\n    let x = add(1, 2);\n    println!(\"{x}\");\n}\n";
    std::fs::write(&file, text).unwrap();
    let r = c.call_value("lsp.start", json!({ "root": root, "language": "rust" })).await.unwrap();
    let sid = r["stream_id"].as_u64().unwrap();
    let mut rx = c.stream_output(sid);
    let uri = format!("file://{}", file.display());
    let send = |m: Value| c.send_stream(sid, &frame(&m)).unwrap();
    send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "processId": null, "rootUri": format!("file://{}", root.display()), "capabilities": { "workspace": { "configuration": true } } } }));
    let mut buf = Vec::new();
    let start = std::time::Instant::now();
    let mut next_id = 100;
    let mut got = None;
    let mut last_hover = tokio::time::Instant::now();
    while start.elapsed() < Duration::from_secs(120) && got.is_none() {
        if let Ok(Some(b)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            buf.extend(b);
        }
        for m in parse(&mut buf) {
            if m["id"] == 1 {
                send(json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));
                send(json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri, "languageId": "rust", "version": 1, "text": text } } }));
            } else if m.get("method").is_some() && m.get("id").is_some() {
                let res = if m["method"] == "workspace/configuration" { json!(m["params"]["items"].as_array().map(|a| a.iter().map(|_| Value::Null).collect::<Vec<_>>()).unwrap_or_default()) } else { Value::Null };
                send(json!({ "jsonrpc": "2.0", "id": m["id"], "result": res }));
            } else if m["id"].as_u64().map(|i| i >= 100).unwrap_or(false) {
                if m["result"].to_string().contains("fn add") {
                    got = Some(start.elapsed());
                }
            } else if m.get("method").is_some() && m["method"] != "$/progress" {
                eprintln!("note: {} {}", m["method"], m["params"].to_string().chars().take(150).collect::<String>());
            }
        }
        if last_hover.elapsed() > Duration::from_secs(2) {
            last_hover = tokio::time::Instant::now();
            next_id += 1;
            send(json!({ "jsonrpc": "2.0", "id": next_id, "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": 4, "character": 13 } } }));
        }
    }
    eprintln!("hover after {got:?}");
    assert!(got.is_some());
    d.stop().await;
}

/// 데몬을 거쳐 언어 서버를 띄우고 진단 메시지와 호버 결과를 받는다 (서버가 없으면 None)
async fn diag_and_hover(language: &str, server: &str, files: &[(&str, &str)], open: &str, hover: (u32, u32)) -> Option<(String, String)> {
    let path = hfc_daemon::lsp::login_path();
    if !path.split(':').any(|d| std::path::Path::new(d).join(server).is_file()) {
        eprintln!("{server} not available, skipping");
        return None;
    }
    let d = TestDaemon::start().await;
    let c = d.client().await;
    let root = std::fs::canonicalize(d._dir.path()).unwrap().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    for (name, text) in files {
        std::fs::write(root.join(name), text).unwrap();
    }
    let file = root.join(open);
    let r = c.call_value("lsp.start", json!({ "root": root, "language": language })).await.unwrap();
    let sid = r["stream_id"].as_u64().unwrap();
    let mut rx = c.stream_output(sid);
    let uri = format!("file://{}", file.display());
    let root_uri = format!("file://{}", root.display());
    c.send_stream(sid, &frame(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "processId": null, "rootUri": root_uri, "workspaceFolders": [{ "uri": root_uri, "name": "proj" }], "capabilities": { "textDocument": { "hover": { "contentFormat": ["markdown", "plaintext"] }, "publishDiagnostics": {} } } } })))
        .unwrap();
    let (mut buf, mut diag, mut hov) = (Vec::new(), None, None);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while tokio::time::Instant::now() < deadline && (diag.is_none() || hov.is_none()) {
        let Ok(Some(bytes)) = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await else { continue };
        buf.extend(bytes);
        for m in parse(&mut buf) {
            // 서버가 보내는 요청(설정 조회·진행 표시 등)에는 빈 응답
            if m.get("method").is_some() && m.get("id").is_some() {
                let result = if m["method"] == "workspace/configuration" { json!(m["params"]["items"].as_array().map(|a| vec![Value::Null; a.len()]).unwrap_or_default()) } else { Value::Null };
                c.send_stream(sid, &frame(&json!({ "jsonrpc": "2.0", "id": m["id"], "result": result }))).unwrap();
            }
            if m["id"] == 1 && m.get("method").is_none() {
                c.send_stream(sid, &frame(&json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }))).unwrap();
                c.send_stream(sid, &frame(&json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri, "languageId": language, "version": 1, "text": std::fs::read_to_string(&file).unwrap() } } }))).unwrap();
                c.send_stream(sid, &frame(&json!({ "jsonrpc": "2.0", "id": 7, "method": "textDocument/hover", "params": { "textDocument": { "uri": uri }, "position": { "line": hover.0, "character": hover.1 } } }))).unwrap();
            }
            if m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri && !m["params"]["diagnostics"].as_array().unwrap().is_empty() {
                diag = Some(m["params"]["diagnostics"][0]["message"].as_str().unwrap_or_default().to_string());
            }
            if m["id"] == 7 && m.get("method").is_none() {
                hov = Some(m["result"].to_string());
            }
        }
    }
    drop(rx);
    d.stop().await;
    Some((diag.expect("diagnostics"), hov.expect("hover response")))
}

#[tokio::test(flavor = "multi_thread")]
async fn typescript_language_server_diagnostics_and_hover() {
    let files = [
        ("util.ts", "export function add(a: number, b: number): number {\n  return a + b;\n}\n"),
        ("main.ts", "import { add } from './util';\nconst x: string = add(1, 2);\nconsole.log(x);\n"),
        ("tsconfig.json", "{ \"compilerOptions\": { \"strict\": true } }\n"),
    ];
    let Some((diag, hover)) = diag_and_hover("typescript", "typescript-language-server", &files, "main.ts", (1, 19)).await else { return };
    assert!(diag.contains("not assignable"), "{diag}");
    assert!(hover.contains("add"), "{hover}");
}

#[tokio::test(flavor = "multi_thread")]
async fn pyright_diagnostics_and_hover() {
    let files = [("util.py", "def add(a: int, b: int) -> int:\n    return a + b\n"), ("main.py", "from util import add\nx: str = add(1, 2)\nprint(x)\n")];
    let Some((diag, hover)) = diag_and_hover("python", "pyright-langserver", &files, "main.py", (1, 9)).await else { return };
    assert!(diag.contains("int") && diag.contains("str"), "{diag}");
    assert!(hover.contains("add"), "{hover}");
}
