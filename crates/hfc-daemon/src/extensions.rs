// VS Code 확장(Open VSX) 검색·설치·제거 — 이 앱이 쓰는 기여(색 테마·파일 아이콘 테마·스니펫)만 꺼내 쓴다. 확장 코드는 실행하지 않는다
use std::path::{Component, Path, PathBuf};

use hfc_proto::rpc::RpcError;
use serde::Serialize;
use serde_json::{Value, json};

fn err(code: i64, m: impl std::fmt::Display) -> RpcError {
    RpcError::new(code, m.to_string())
}

/// Open VSX 주소 (테스트·사내 미러는 HFC_OPENVSX_URL)
pub fn registry() -> String {
    std::env::var("HFC_OPENVSX_URL").unwrap_or_else(|_| "https://open-vsx.org".into()).trim_end_matches('/').to_string()
}

/// curl로 받는다 (file:// 도 된다)
fn fetch(url: &str) -> Result<Vec<u8>, RpcError> {
    let o = std::process::Command::new("curl")
        .args(["-sSL", "--fail", "--max-time", "120", "--proto", "=https,file", url])
        .output()
        .map_err(|e| err(RpcError::INTERNAL, format!("curl: {e}")))?;
    if !o.status.success() {
        return Err(err(RpcError::CONFLICT, format!("download failed ({url}): {}", String::from_utf8_lossy(&o.stderr).trim())));
    }
    Ok(o.stdout)
}

fn fetch_json(url: &str) -> Result<Value, RpcError> {
    serde_json::from_slice(&fetch(url)?).map_err(|e| err(RpcError::CONFLICT, format!("bad response from {url}: {e}")))
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// 검색 결과 한 줄
pub fn search(query: &str, category: Option<&str>, offset: u64, size: u64) -> Result<Value, RpcError> {
    // 검색어가 없으면 많이 받은 순 (처음 열었을 때 인기 테마 목록)
    let sort = if query.trim().is_empty() { "downloadCount&sortOrder=desc" } else { "relevance" };
    let mut url = format!("{}/api/-/search?query={}&offset={offset}&size={size}&sortBy={sort}", registry(), enc(query.trim()));
    if let Some(c) = category.filter(|c| !c.is_empty()) {
        url.push_str(&format!("&category={}", enc(c)));
    }
    // file:// 레지스트리(테스트·오프라인 미러)는 쿼리를 쓸 수 없으므로 고정 목록 api/-/search.json
    if registry().starts_with("file://") {
        url = format!("{}/api/-/search.json", registry());
    }
    let r = fetch_json(&url)?;
    let items: Vec<Value> = r["extensions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|e| {
            json!({
                "namespace": e["namespace"], "name": e["name"], "version": e["version"],
                "displayName": e["displayName"].as_str().or(e["name"].as_str()),
                "description": e["description"], "downloadCount": e["downloadCount"],
                "icon": e["files"]["icon"], "verified": e["verified"],
            })
        })
        .collect();
    Ok(json!({ "total": r["totalSize"], "extensions": items }))
}

/// package.json의 contributes 중 이 앱이 쓰는 것이 있는지
pub fn supported(manifest: &Value) -> bool {
    let c = &manifest["contributes"];
    ["themes", "iconThemes", "snippets"].iter().any(|k| c[*k].as_array().is_some_and(|a| !a.is_empty()))
}

fn safe_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !s.starts_with('.')
}

/// 확장 폴더 안의 상대 경로만 허용 (../, 절대 경로 거부)
fn inside(dir: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    if rel.is_absolute() || rel.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_))) {
        return None;
    }
    Some(dir.join(rel))
}

fn sha256_hex(file: &Path) -> Option<String> {
    crate::platform::sha256_hex(file)
}

/// 설치: 상세 → package.json으로 쓸 수 있는 기여가 있는지 먼저 확인 → .vsix 받기 → sha256 확인 → extension/만 풀기
pub fn install(root: &Path, namespace: &str, name: &str) -> Result<Installed, RpcError> {
    if !safe_name(namespace) || !safe_name(name) {
        return Err(err(RpcError::INVALID_PARAMS, "bad extension id"));
    }
    let detail = fetch_json(&format!("{}/api/{namespace}/{name}", registry()))?;
    let files = &detail["files"];
    let manifest_url = files["manifest"].as_str().ok_or_else(|| err(RpcError::CONFLICT, "no manifest"))?;
    let manifest = fetch_json(manifest_url)?;
    if !supported(&manifest) {
        return Err(err(RpcError::CONFLICT, "이 확장에는 이 앱에서 쓸 수 있는 색 테마·아이콘 테마·스니펫이 없습니다 (확장 코드는 실행되지 않습니다)"));
    }
    let vsix_url = files["download"].as_str().ok_or_else(|| err(RpcError::CONFLICT, "no download"))?;
    std::fs::create_dir_all(root).map_err(|e| err(RpcError::INTERNAL, e))?;
    let tmp = tempdir_in(root)?;
    let vsix = tmp.join("ext.vsix");
    std::fs::write(&vsix, fetch(vsix_url)?).map_err(|e| err(RpcError::INTERNAL, e))?;
    if let Some(u) = files["sha256"].as_str() {
        let want = String::from_utf8_lossy(&fetch(u)?).split_whitespace().next().unwrap_or("").to_lowercase();
        if sha256_hex(&vsix).as_deref() != Some(want.as_str()) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(err(RpcError::CONFLICT, "checksum mismatch — download corrupted"));
        }
    }
    let out = crate::platform::unzip_dir(&vsix, "extension", &tmp).map_err(|e| err(RpcError::INTERNAL, e))?;
    let extracted = tmp.join("extension");
    if !out.status.success() || !extracted.join("package.json").is_file() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(err(RpcError::CONFLICT, format!("unzip failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    let meta = json!({
        "namespace": namespace, "name": name, "version": detail["version"], "displayName": detail["displayName"],
        "description": detail["description"], "icon": files["icon"], "installed_at": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
    });
    std::fs::write(extracted.join(".hfc.json"), serde_json::to_vec_pretty(&meta).unwrap()).map_err(|e| err(RpcError::INTERNAL, e))?;
    let dest = root.join(format!("{namespace}.{name}"));
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&extracted, &dest).map_err(|e| err(RpcError::INTERNAL, e))?;
    let _ = std::fs::remove_dir_all(&tmp);
    read_installed(&dest).ok_or_else(|| err(RpcError::INTERNAL, "installed extension unreadable"))
}

fn tempdir_in(root: &Path) -> Result<PathBuf, RpcError> {
    let p = root.join(format!(".tmp-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
    std::fs::create_dir_all(&p).map_err(|e| err(RpcError::INTERNAL, e))?;
    Ok(p)
}

#[derive(Debug, Serialize, Clone, PartialEq)]
pub struct Contribution {
    /// 테마 이름(label) 또는 스니펫 언어
    pub label: String,
    /// 아이콘 테마 id / 색 테마 uiTheme(vs, vs-dark, hc-black, hc-light)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// 절대 경로 (확장 폴더 안)
    pub path: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct Installed {
    pub id: String,
    pub namespace: String,
    pub name: String,
    pub version: String,
    pub display_name: String,
    pub description: String,
    pub dir: String,
    pub icon: Option<String>,
    pub themes: Vec<Contribution>,
    pub icon_themes: Vec<Contribution>,
    pub snippets: Vec<Contribution>,
    /// 실행 코드(main·browser)가 있는 확장 — 그 부분은 이 앱에서 동작하지 않는다
    pub has_code: bool,
}

fn read_installed(dir: &Path) -> Option<Installed> {
    let pkg: Value = serde_json::from_slice(&std::fs::read(dir.join("package.json")).ok()?).ok()?;
    let meta: Value = std::fs::read(dir.join(".hfc.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let c = &pkg["contributes"];
    let list = |key: &str, label: &dyn Fn(&Value) -> Option<String>, kind: &dyn Fn(&Value) -> Option<String>| -> Vec<Contribution> {
        c[key]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|t| {
                        let p = inside(dir, t["path"].as_str()?)?;
                        Some(Contribution { label: label(t)?, kind: kind(t), path: p.to_string_lossy().into_owned() })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let s = |v: &Value| v.as_str().map(str::to_string);
    let namespace = s(&meta["namespace"]).or(s(&pkg["publisher"])).unwrap_or_default();
    let name = s(&meta["name"]).or(s(&pkg["name"])).unwrap_or_default();
    Some(Installed {
        id: format!("{namespace}.{name}"),
        version: s(&pkg["version"]).unwrap_or_default(),
        display_name: s(&meta["displayName"]).or(s(&pkg["displayName"])).unwrap_or_else(|| name.clone()),
        description: s(&meta["description"]).or(s(&pkg["description"])).unwrap_or_default(),
        dir: dir.to_string_lossy().into_owned(),
        icon: s(&pkg["icon"]).and_then(|i| inside(dir, &i)).filter(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned()),
        themes: list("themes", &|t| s(&t["label"]).or(s(&t["id"])), &|t| s(&t["uiTheme"])),
        icon_themes: list("iconThemes", &|t| s(&t["label"]).or(s(&t["id"])), &|t| s(&t["id"])),
        snippets: list("snippets", &|t| s(&t["language"]).or(Some("*".into())), &|_| None),
        has_code: pkg.get("main").is_some() || pkg.get("browser").is_some(),
        namespace,
        name,
    })
}

pub fn list(root: &Path) -> Vec<Installed> {
    let mut v: Vec<Installed> = std::fs::read_dir(root)
        .map(|d| d.flatten().filter(|e| !e.file_name().to_string_lossy().starts_with('.')).filter_map(|e| read_installed(&e.path())).collect())
        .unwrap_or_default();
    v.sort_by(|a, b| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()));
    v
}

pub fn uninstall(root: &Path, id: &str) -> Result<(), RpcError> {
    if !safe_name(id) {
        return Err(err(RpcError::INVALID_PARAMS, "bad extension id"));
    }
    let dir = root.join(id);
    if !dir.is_dir() {
        return Err(err(RpcError::NOT_FOUND, format!("not installed: {id}")));
    }
    std::fs::remove_dir_all(dir).map_err(|e| err(RpcError::INTERNAL, e))
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for ch in data.chunks(3) {
        let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= ch.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// 아이콘 파일(svg·png 등, 확장 폴더 안)을 data URL로. 웹뷰가 로컬 파일을 직접 읽지 못하므로
pub fn icons(root: &Path, paths: &[String]) -> serde_json::Map<String, Value> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut out = serde_json::Map::new();
    for p in paths {
        let Ok(abs) = Path::new(p).canonicalize() else { continue };
        if !abs.starts_with(&root) {
            continue;
        }
        let mime = match abs.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
            Some("svg") => "image/svg+xml",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("woff") => "font/woff",
            Some("woff2") => "font/woff2",
            Some("ttf") => "font/ttf",
            _ => continue,
        };
        let Ok(bytes) = std::fs::read(&abs) else { continue };
        if bytes.len() > 2 * 1024 * 1024 {
            continue;
        }
        out.insert(p.clone(), Value::String(format!("data:{mime};base64,{}", base64(&bytes))));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    /// file:// 가짜 레지스트리를 만든다: api/<ns>/<name> 상세, package.json, .vsix, .sha256
    #[cfg(unix)]
    pub fn fake_registry(base: &Path, ns: &str, name: &str, package: &Value, files: &[(&str, &str)], bad_sha: bool) {
        let src = base.join("src").join(name).join("extension");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("package.json"), package.to_string()).unwrap();
        for (p, c) in files {
            let f = src.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, c).unwrap();
        }
        let dl = base.join("dl");
        std::fs::create_dir_all(&dl).unwrap();
        let vsix = dl.join(format!("{name}.vsix"));
        let st = std::process::Command::new("zip").arg("-qr").arg(&vsix).arg("extension").current_dir(src.parent().unwrap()).status().unwrap();
        assert!(st.success());
        let sha = if bad_sha { "0".repeat(64) } else { sha256_hex(&vsix).unwrap() };
        std::fs::write(dl.join(format!("{name}.sha256")), format!("{sha}  x.vsix\n")).unwrap();
        std::fs::write(dl.join(format!("{name}.package.json")), package.to_string()).unwrap();
        let api = base.join("api").join(ns);
        std::fs::create_dir_all(&api).unwrap();
        let u = |f: PathBuf| format!("file://{}", f.display());
        let detail = json!({ "version": package["version"], "displayName": package["displayName"], "description": "d", "files": {
            "manifest": u(dl.join(format!("{name}.package.json"))), "download": u(vsix), "sha256": u(dl.join(format!("{name}.sha256"))) } });
        std::fs::write(api.join(name), detail.to_string()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn install_list_uninstall_from_fake_registry() {
        let d = tempfile::tempdir().unwrap();
        let reg = d.path().join("reg");
        // 이 테스트만 레지스트리 주소를 쓴다
        unsafe { std::env::set_var("HFC_OPENVSX_URL", format!("file://{}", reg.display())) };
        let pkg = json!({ "name": "nice-theme", "publisher": "acme", "version": "1.2.0", "displayName": "Nice", "main": "./out/x.js",
            "contributes": {
                "themes": [{ "label": "Nice Dark", "uiTheme": "vs-dark", "path": "./themes/dark.json" }, { "label": "Evil", "path": "../../../etc/passwd" }],
                "iconThemes": [{ "id": "nice-icons", "label": "Nice Icons", "path": "./icons/icons.json" }],
                "snippets": [{ "language": "rust", "path": "./snippets/rust.json" }] } });
        fake_registry(&reg, "acme", "nice-theme", &pkg, &[("themes/dark.json", "{}"), ("icons/icons.json", "{}"), ("icons/f.svg", "<svg/>"), ("snippets/rust.json", "{}")], false);
        let root = d.path().join("extensions");
        let got = install(&root, "acme", "nice-theme").unwrap();
        assert_eq!((got.id.as_str(), got.version.as_str(), got.display_name.as_str(), got.has_code), ("acme.nice-theme", "1.2.0", "Nice", true));
        assert_eq!(got.themes.len(), 1, "path escaping the extension is dropped");
        assert_eq!((got.themes[0].label.as_str(), got.themes[0].kind.as_deref()), ("Nice Dark", Some("vs-dark")));
        assert!(Path::new(&got.themes[0].path).is_file());
        assert_eq!(got.icon_themes[0].kind.as_deref(), Some("nice-icons"));
        assert_eq!(got.snippets[0].label, "rust");
        assert_eq!(list(&root).len(), 1);
        assert!(std::fs::read_dir(&root).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".tmp")), "temp cleaned");

        let svg = format!("{}/icons/f.svg", got.dir);
        let m = icons(&root, &[svg.clone(), "/etc/hosts".into()]);
        assert_eq!(m.len(), 1, "outside paths refused");
        assert_eq!(m[&svg], format!("data:image/svg+xml;base64,{}", base64(b"<svg/>")));

        // 다시 설치하면 덮어쓴다
        install(&root, "acme", "nice-theme").unwrap();
        assert_eq!(list(&root).len(), 1);

        // 쓸 수 있는 기여가 없으면 받지 않는다, 체크섬이 틀리면 거부
        fake_registry(&reg, "acme", "code-only", &json!({ "name": "code-only", "version": "1.0.0", "main": "x.js", "contributes": { "commands": [] } }), &[], false);
        assert!(install(&root, "acme", "code-only").unwrap_err().message.contains("쓸 수 있는"));
        fake_registry(&reg, "acme", "tampered", &json!({ "name": "tampered", "version": "1.0.0", "contributes": { "snippets": [{ "language": "go", "path": "s.json" }] } }), &[("s.json", "{}")], true);
        assert!(install(&root, "acme", "tampered").unwrap_err().message.contains("checksum"));
        assert_eq!(list(&root).len(), 1);

        uninstall(&root, "acme.nice-theme").unwrap();
        assert!(list(&root).is_empty());
        assert!(uninstall(&root, "../x").is_err());
    }

    /// 실제 Open VSX (네트워크 필요, 수동: cargo test -p hfc-daemon real_open_vsx -- --ignored)
    #[test]
    #[ignore]
    fn real_open_vsx_install() {
        unsafe { std::env::remove_var("HFC_OPENVSX_URL") };
        let r = search("dracula", Some("Themes"), 0, 5).unwrap();
        assert!(r["extensions"].as_array().unwrap().len() > 0);
        let d = tempfile::tempdir().unwrap();
        let t = install(d.path(), "dracula-theme", "theme-dracula").unwrap();
        assert!(!t.themes.is_empty(), "{t:?}");
        let i = install(d.path(), "PKief", "material-icon-theme").unwrap();
        assert!(!i.icon_themes.is_empty(), "{i:?}");
        println!("{} themes={:?}\n{} icon_themes={:?} has_code={}", t.id, t.themes, i.id, i.icon_themes, i.has_code);
    }

    #[cfg(unix)]
    #[test]
    fn path_and_id_guards() {
        let d = Path::new("/x/ext");
        assert_eq!(inside(d, "./themes/a.json"), Some(PathBuf::from("/x/ext/./themes/a.json")));
        assert_eq!(inside(d, "../../etc/passwd"), None);
        assert_eq!(inside(d, "/etc/passwd"), None);
        assert!(safe_name("dracula-theme.theme-dracula") && !safe_name("../x") && !safe_name("a/b") && !safe_name(".tmp"));
        assert!(supported(&json!({ "contributes": { "snippets": [{ "language": "rust", "path": "s.json" }] } })));
        assert!(!supported(&json!({ "contributes": { "commands": [{}] }, "main": "./out/ext.js" })));
    }
}
