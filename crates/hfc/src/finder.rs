// macOS Finder 빠른 동작 "hfc에서 열기" 설치·제거 (Automator 서비스 번들 생성)
use std::path::{Path, PathBuf};

pub const SERVICE_NAME: &str = "hfc에서 열기";

pub fn service_dir() -> PathBuf {
    dirs_home().join("Library/Services").join(format!("{SERVICE_NAME}.workflow"))
}

fn dirs_home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn info_plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>NSServices</key>
	<array>
		<dict>
			<key>NSBackgroundColorName</key>
			<string>background</string>
			<key>NSIconName</key>
			<string>NSActionTemplate</string>
			<key>NSMenuItem</key>
			<dict>
				<key>default</key>
				<string>{name}</string>
			</dict>
			<key>NSMessage</key>
			<string>runWorkflowAsService</string>
			<key>NSRequiredContext</key>
			<dict>
				<key>NSApplicationIdentifier</key>
				<string>com.apple.finder</string>
			</dict>
			<key>NSSendFileTypes</key>
			<array>
				<string>public.item</string>
			</array>
		</dict>
	</array>
</dict>
</plist>
"#,
        name = xml_escape(SERVICE_NAME)
    )
}

fn document_wflow(command: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>AMApplicationBuild</key>
	<string>528</string>
	<key>AMApplicationVersion</key>
	<string>2.10</string>
	<key>AMDocumentVersion</key>
	<string>2</string>
	<key>actions</key>
	<array>
		<dict>
			<key>action</key>
			<dict>
				<key>AMAccepts</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Optional</key>
					<true/>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>AMActionVersion</key>
				<string>2.0.3</string>
				<key>AMApplication</key>
				<array>
					<string>Automator</string>
				</array>
				<key>AMParameterProperties</key>
				<dict>
					<key>COMMAND_STRING</key>
					<dict/>
					<key>CheckedForUserDefaultShell</key>
					<dict/>
					<key>inputMethod</key>
					<dict/>
					<key>shell</key>
					<dict/>
					<key>source</key>
					<dict/>
				</dict>
				<key>AMProvides</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>ActionBundlePath</key>
				<string>/System/Library/Automator/Run Shell Script.action</string>
				<key>ActionName</key>
				<string>Run Shell Script</string>
				<key>ActionParameters</key>
				<dict>
					<key>COMMAND_STRING</key>
					<string>{command}</string>
					<key>CheckedForUserDefaultShell</key>
					<true/>
					<key>inputMethod</key>
					<integer>1</integer>
					<key>shell</key>
					<string>/bin/zsh</string>
					<key>source</key>
					<string></string>
				</dict>
				<key>BundleIdentifier</key>
				<string>com.apple.RunShellScript</string>
				<key>CFBundleVersion</key>
				<string>2.0.3</string>
				<key>CanShowSelectedItemsWhenRun</key>
				<false/>
				<key>CanShowWhenRun</key>
				<true/>
				<key>Category</key>
				<array>
					<string>AMCategoryUtilities</string>
				</array>
				<key>Class Name</key>
				<string>RunShellScriptAction</string>
				<key>InputUUID</key>
				<string>6C0F5B2A-8E1D-4C7B-9A43-2F1E5D7C8B01</string>
				<key>Keywords</key>
				<array>
					<string>Shell</string>
					<string>Script</string>
				</array>
				<key>OutputUUID</key>
				<string>6C0F5B2A-8E1D-4C7B-9A43-2F1E5D7C8B02</string>
				<key>UUID</key>
				<string>6C0F5B2A-8E1D-4C7B-9A43-2F1E5D7C8B03</string>
				<key>UnlocalizedApplications</key>
				<array>
					<string>Automator</string>
				</array>
				<key>arguments</key>
				<dict/>
				<key>isViewVisible</key>
				<integer>1</integer>
			</dict>
			<key>isViewVisible</key>
			<integer>1</integer>
		</dict>
	</array>
	<key>connectors</key>
	<dict/>
	<key>workflowMetaData</key>
	<dict>
		<key>applicationBundleID</key>
		<string>com.apple.finder</string>
		<key>applicationBundleIDsByPath</key>
		<dict>
			<key>/System/Library/CoreServices/Finder.app</key>
			<string>com.apple.finder</string>
		</dict>
		<key>applicationPath</key>
		<string>/System/Library/CoreServices/Finder.app</string>
		<key>inputTypeIdentifier</key>
		<string>com.apple.Automator.fileSystemObject</string>
		<key>outputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>presentationMode</key>
		<integer>15</integer>
		<key>processesInput</key>
		<false/>
		<key>serviceApplicationBundleID</key>
		<string>com.apple.finder</string>
		<key>serviceApplicationPath</key>
		<string>/System/Library/CoreServices/Finder.app</string>
		<key>serviceInputTypeIdentifier</key>
		<string>com.apple.Automator.fileSystemObject</string>
		<key>serviceOutputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>serviceProcessesInput</key>
		<false/>
		<key>systemImageName</key>
		<string>NSActionTemplate</string>
		<key>useAutomaticInputType</key>
		<false/>
		<key>workflowTypeIdentifier</key>
		<string>com.apple.Automator.servicesMenu</string>
	</dict>
</dict>
</plist>
"#,
        command = xml_escape(command)
    )
}

/// 셸 스크립트 본문. Finder는 셸 PATH를 로드하지 않으므로 절대 경로를 쓴다.
pub fn service_command(hfc: &Path) -> String {
    format!("for f in \"$@\"; do\n  '{}' open \"$f\" >/dev/null 2>&1 &\ndone\n", hfc.display())
}

pub fn install(hfc: &Path) -> anyhow::Result<PathBuf> {
    let dir = service_dir();
    let contents = dir.join("Contents");
    std::fs::create_dir_all(&contents)?;
    std::fs::write(contents.join("Info.plist"), info_plist())?;
    std::fs::write(contents.join("document.wflow"), document_wflow(&service_command(hfc)))?;
    // 우클릭 "빠른 동작"·미리보기 패널에 보이게 켠다 (파일만 두면 서비스 메뉴에만 나온다)
    set_service_status("pbs", true)?;
    refresh_services();
    Ok(dir)
}

pub fn remove() -> anyhow::Result<bool> {
    let dir = service_dir();
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
        let _ = set_service_status("pbs", false);
        refresh_services();
        return Ok(true);
    }
    Ok(false)
}

/// pbs의 NSServicesStatus에 이 서비스의 표시 위치(우클릭·미리보기·서비스 메뉴·터치바)를 켜거나 지운다.
/// 다른 서비스 항목은 그대로 둔다. `domain`은 테스트에서 임시 plist 경로로 바꾼다.
fn set_service_status(domain: &str, enable: bool) -> anyhow::Result<()> {
    use std::process::Command;
    let key = format!("NSServicesStatus.(null) - {SERVICE_NAME} - runWorkflowAsService");
    let tmp = std::env::temp_dir().join(format!("hfc-pbs-{}.plist", std::process::id()));
    let exported = Command::new("defaults").args(["export", domain, "-"]).output()?;
    let body = if exported.status.success() && !exported.stdout.is_empty() {
        exported.stdout
    } else {
        br#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict/></plist>"#.to_vec()
    };
    std::fs::write(&tmp, body)?;
    let plutil = |args: &[&str]| Command::new("plutil").args(args).arg(&tmp).output();
    let _ = plutil(&["-insert", "NSServicesStatus", "-dictionary"]); // 이미 있으면 실패 — 무시
    let r = if enable {
        plutil(&["-replace", &key, "-json", r#"{"presentation_modes":{"ContextMenu":1,"FinderPreview":1,"ServicesMenu":1,"TouchBar":1}}"#])?
    } else {
        plutil(&["-remove", &key])?
    };
    if enable && !r.status.success() {
        let _ = std::fs::remove_file(&tmp);
        anyhow::bail!("plutil: {}", String::from_utf8_lossy(&r.stderr));
    }
    let st = Command::new("defaults").args(["import", domain]).arg(&tmp).status()?;
    let _ = std::fs::remove_file(&tmp);
    anyhow::ensure!(st.success(), "defaults import {domain} failed");
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod status_tests {
    #[test]
    fn service_status_added_and_removed_without_touching_others() {
        let dir = tempfile::tempdir().unwrap();
        let domain = dir.path().join("pbs-test").to_string_lossy().to_string();
        let other = "(null) - Other - runWorkflowAsService";
        let f = format!("{domain}.plist");
        std::fs::write(&f, format!(r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>NSServicesStatus</key><dict><key>{other}</key><dict><key>presentation_modes</key><dict><key>ContextMenu</key><integer>1</integer></dict></dict></dict></dict></plist>"#)).unwrap();
        super::set_service_status(&domain, true).unwrap();
        let read = || String::from_utf8(std::process::Command::new("defaults").args(["export", &domain, "-"]).output().unwrap().stdout).unwrap();
        let v = read();
        assert!(v.contains("hfc에서 열기") && v.contains("FinderPreview") && v.contains(other), "{v}");
        super::set_service_status(&domain, false).unwrap();
        let v = read();
        assert!(!v.contains("hfc에서 열기") && v.contains(other), "{v}");
    }
}

fn refresh_services() {
    let _ = std::process::Command::new("/System/Library/CoreServices/pbs").arg("-update").status();
}
