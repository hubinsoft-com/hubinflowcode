// 터미널 ⌘V: 클립보드에 글 대신 이미지·파일이 있으면 붙여 넣을 경로를 만든다
//
// - Finder에서 복사한 파일 → 그 전체 경로들
// - 스크린샷 등 이미지(PNG·TIFF) → 임시 폴더에 PNG로 저장한 경로 (claude·codex는 붙여 넣은 이미지 경로를 첨부로 바꾼다)
// - 둘 다 없으면 빈 목록 (웹뷰가 평소처럼 글을 붙여 넣는다)
use std::path::{Path, PathBuf};

/// 자가 테스트에서는 사용자 클립보드를 건드리지 않게 따로 이름 붙인 페이스트보드를 쓴다
#[cfg(target_os = "macos")]
fn pasteboard() -> objc2::rc::Retained<objc2_app_kit::NSPasteboard> {
    use objc2_app_kit::NSPasteboard;
    if std::env::var("HFC_SELFTEST").is_ok() {
        NSPasteboard::pasteboardWithName(&objc2_foundation::NSString::from_str(SELFTEST_BOARD))
    } else {
        NSPasteboard::generalPasteboard()
    }
}

pub const SELFTEST_BOARD: &str = "com.hubinsoft.hfc.selftest.clipboard";

/// 붙여 넣을 경로들 (파일이면 그 경로, 이미지면 저장한 PNG 경로). dir: 이미지를 저장할 폴더
#[cfg(target_os = "macos")]
pub fn paste_paths(dir: &Path) -> Result<Vec<String>, String> {
    paths_from(&pasteboard(), dir)
}

/// 클립보드의 글 (경로가 없을 때 평소 붙여넣기용)
#[cfg(target_os = "macos")]
pub fn paste_text() -> Option<String> {
    pasteboard().stringForType(unsafe { objc2_app_kit::NSPasteboardTypeString }).map(|s| s.to_string())
}

#[cfg(windows)]
pub fn paste_text() -> Option<String> {
    win::text()
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn paste_text() -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
pub fn paths_from(pb: &objc2_app_kit::NSPasteboard, dir: &Path) -> Result<Vec<String>, String> {
    let files = crate::dragfiles::file_paths(pb);
    if !files.is_empty() {
        return Ok(files);
    }
    let Some(png) = image_png(pb) else { return Ok(vec![]) };
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = unique(dir);
    std::fs::write(&path, png).map_err(|e| e.to_string())?;
    Ok(vec![path.to_string_lossy().into_owned()])
}

#[cfg(target_os = "macos")]
fn image_png(pb: &objc2_app_kit::NSPasteboard) -> Option<Vec<u8>> {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSPasteboardTypePNG, NSPasteboardTypeTIFF};
    if let Some(d) = pb.dataForType(unsafe { NSPasteboardTypePNG }) {
        return Some(d.to_vec());
    }
    // 스크린샷·미리보기 복사는 TIFF로 오는 경우가 많다 → PNG로 바꾼다
    let tiff = pb.dataForType(unsafe { NSPasteboardTypeTIFF })?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &objc2_foundation::NSDictionary::new()) }?;
    Some(png.to_vec())
}

/// image-20261213-142501.png (같은 초에 또 붙이면 -2, -3 …)
fn unique(dir: &Path) -> PathBuf {
    let stamp = chrono_like_stamp();
    let mut p = dir.join(format!("image-{stamp}.png"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("image-{stamp}-{n}.png"));
        n += 1;
    }
    p
}

fn chrono_like_stamp() -> String {
    let o = std::process::Command::new("date").arg("+%Y%m%d-%H%M%S").output();
    o.ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs().to_string()).unwrap_or_default()
    })
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn paste_paths(_: &Path) -> Result<Vec<String>, String> {
    Ok(vec![])
}

/// 탐색기에서 복사한 파일 → 그 경로들, 글이 없고 그림만 있으면(캡처 등) PNG로 저장한 경로
#[cfg(windows)]
pub fn paste_paths(dir: &Path) -> Result<Vec<String>, String> {
    let files = win::files();
    if !files.is_empty() || win::text().is_some() || !win::has_image() {
        return Ok(files);
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = unique(dir);
    // 그림 변환은 드문 일이라 PowerShell(.NET)에 맡긴다
    let script = "Add-Type -AssemblyName System.Windows.Forms, System.Drawing; $i = [Windows.Forms.Clipboard]::GetImage(); \
                  if ($i) { $i.Save($env:HFC_PASTE_PNG, [Drawing.Imaging.ImageFormat]::Png) }";
    let _ = crate::quiet(std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script]).env("HFC_PASTE_PNG", &path)).status();
    Ok(if path.is_file() { vec![path.to_string_lossy().into_owned()] } else { vec![] })
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard};
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows_sys::Win32::UI::Shell::DragQueryFileW;

    const CF_DIB: u32 = 8;
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;

    /// 열어 둔 동안만 클립보드를 읽을 수 있다
    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            unsafe { CloseClipboard() };
        }
    }

    fn open() -> Option<Open> {
        // 다른 프로그램이 잠깐 잡고 있을 수 있어 몇 번 다시 해 본다
        for _ in 0..10 {
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return Some(Open);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }

    pub fn text() -> Option<String> {
        let _open = open()?;
        unsafe {
            let h = GetClipboardData(CF_UNICODETEXT);
            if h.is_null() {
                return None;
            }
            let p = GlobalLock(h) as *const u16;
            if p.is_null() {
                return None;
            }
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            GlobalUnlock(h);
            Some(s).filter(|s| !s.is_empty())
        }
    }

    pub fn files() -> Vec<String> {
        let Some(_open) = open() else { return vec![] };
        unsafe {
            let h = GetClipboardData(CF_HDROP);
            if h.is_null() {
                return vec![];
            }
            let count = DragQueryFileW(h, u32::MAX, std::ptr::null_mut(), 0);
            (0..count)
                .map(|i| {
                    let len = DragQueryFileW(h, i, std::ptr::null_mut(), 0) as usize;
                    let mut buf = vec![0u16; len + 1];
                    DragQueryFileW(h, i, buf.as_mut_ptr(), buf.len() as u32);
                    String::from_utf16_lossy(&buf[..len])
                })
                .collect()
        }
    }

    pub fn has_image() -> bool {
        unsafe { IsClipboardFormatAvailable(CF_DIB) != 0 }
    }
}

/// 자가 테스트용: 테스트 페이스트보드에 PNG 이미지, 파일 URL들, 또는 글을 넣는다
#[cfg(target_os = "macos")]
pub fn selftest_set(png: Option<&[u8]>, files: &[String], text: Option<&str>) {
    use objc2_app_kit::{NSPasteboardTypePNG, NSPasteboardTypeString};
    let pb = pasteboard();
    pb.clearContents();
    if let Some(b) = png {
        pb.setData_forType(Some(&objc2_foundation::NSData::with_bytes(b)), unsafe { NSPasteboardTypePNG });
    } else if !files.is_empty() {
        crate::dragfiles::write_file_urls(&pb, files);
    } else if let Some(t) = text {
        pb.setString_forType(&objc2_foundation::NSString::from_str(t), unsafe { NSPasteboardTypeString });
    }
}

#[cfg(not(target_os = "macos"))]
pub fn selftest_set(_: Option<&[u8]>, _: &[String], _: Option<&str>) {}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeTIFF};

    fn board(name: &str) -> objc2::rc::Retained<NSPasteboard> {
        let pb = NSPasteboard::pasteboardWithName(&objc2_foundation::NSString::from_str(name));
        pb.clearContents();
        pb
    }

    /// 1×1 PNG를 sips로 TIFF로 바꿔 넣으면 PNG로 저장되어 나온다
    #[test]
    fn tiff_image_becomes_png_file() {
        let tmp = std::env::temp_dir().join(format!("hfc-clip-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 0x0D,
            0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0, 0x05, 0, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0, 0, 0, 0, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60,
            0x82,
        ];
        std::fs::write(tmp.join("a.png"), png).unwrap();
        let st = std::process::Command::new("sips").args(["-s", "format", "tiff"]).arg(tmp.join("a.png")).arg("--out").arg(tmp.join("a.tiff")).output().unwrap();
        assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
        let pb = board(&format!("com.hubinsoft.hfc.test.tiff.{}", std::process::id()));
        let tiff = std::fs::read(tmp.join("a.tiff")).unwrap();
        pb.setData_forType(Some(&objc2_foundation::NSData::with_bytes(&tiff)), unsafe { NSPasteboardTypeTIFF });
        let out = paths_from(&pb, &tmp.join("out")).unwrap();
        assert_eq!(out.len(), 1);
        assert!(out[0].ends_with(".png"), "{out:?}");
        assert_eq!(&std::fs::read(&out[0]).unwrap()[..8], &png[..8], "PNG signature");
        // 두 번째 붙여넣기는 다른 이름
        let again = paths_from(&pb, &tmp.join("out")).unwrap();
        assert_ne!(again, out);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn copied_files_give_their_paths_and_text_gives_nothing() {
        let pb = board(&format!("com.hubinsoft.hfc.test.files.{}", std::process::id()));
        crate::dragfiles::write_file_urls(&pb, &["/tmp/a b.txt".into(), "/tmp/한글.png".into()]);
        let out = paths_from(&pb, Path::new("/nonexistent")).unwrap();
        assert_eq!(out, vec!["/tmp/a b.txt".to_string(), "/tmp/한글.png".to_string()]);
        let pb = board(&format!("com.hubinsoft.hfc.test.text.{}", std::process::id()));
        pb.setString_forType(&objc2_foundation::NSString::from_str("hello"), unsafe { objc2_app_kit::NSPasteboardTypeString });
        assert!(paths_from(&pb, Path::new("/nonexistent")).unwrap().is_empty());
    }
}
