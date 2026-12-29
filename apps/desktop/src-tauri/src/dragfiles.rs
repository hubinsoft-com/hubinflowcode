// Finder 등에서 끌어 온 파일의 전체 경로를 macOS 드래그 페이스트보드에서 읽는다
//
// 웹뷰의 HTML5 drop은 보안상 파일 이름만 주고 경로는 주지 않는다. Tauri 파일 드롭 가로채기는 탭 끌기를 막아 꺼 두었으므로,
// drop을 받은 순간 웹뷰가 이 명령을 불러 드래그 페이스트보드(NSPasteboardNameDrag)에 있는 파일 URL을 경로로 바꿔 받는다.

/// 지금(또는 마지막) 끌기에 든 파일 경로들. 파일이 아니면 빈 목록
#[cfg(target_os = "macos")]
pub fn dragged_files() -> Vec<String> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardNameDrag};
    file_paths(&NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag }))
}

/// 페이스트보드 항목들의 파일 URL → 전체 경로 (끌기·붙여넣기 공용)
#[cfg(target_os = "macos")]
pub fn file_paths(pb: &objc2_app_kit::NSPasteboard) -> Vec<String> {
    use objc2_app_kit::NSPasteboardTypeFileURL;
    use objc2_foundation::NSURL;
    let Some(items) = pb.pasteboardItems() else { return vec![] };
    let mut out = Vec::new();
    for item in items.iter() {
        let Some(s) = item.stringForType(unsafe { NSPasteboardTypeFileURL }) else { continue };
        // Finder는 file:///.file/id=… 참조 URL을 줄 수 있으므로 실제 경로 URL로 바꾼다
        let Some(url) = NSURL::URLWithString(&s) else { continue };
        // macOS는 한글 경로를 자모를 푼 NFD로 준다 → NFC로 (APFS는 정규화와 무관하게 찾는다)
        if let Some(path) = url.filePathURL().and_then(|u| u.path()) {
            out.push(path.precomposedStringWithCanonicalMapping().to_string());
        }
    }
    out
}

#[cfg(not(target_os = "macos"))]
pub fn dragged_files() -> Vec<String> {
    vec![]
}

/// 자가 테스트용: 드래그 페이스트보드에 파일 URL을 써서 Finder에서 끌어 온 것처럼 만든다
#[cfg(target_os = "macos")]
pub fn set_dragged_files(paths: &[String]) {
    use objc2_app_kit::{NSPasteboard, NSPasteboardNameDrag};
    let pb = NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag });
    pb.clearContents();
    write_file_urls(&pb, paths);
}

/// 페이스트보드에 파일 URL 항목들을 쓴다 (비우는 것은 부르는 쪽)
#[cfg(target_os = "macos")]
pub fn write_file_urls(pb: &objc2_app_kit::NSPasteboard, paths: &[String]) {
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardWriting};
    use objc2_foundation::{NSArray, NSString, NSURL};
    let items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
        .iter()
        .filter_map(|p| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(p));
            let s = url.absoluteString()?;
            let item = NSPasteboardItem::new();
            item.setString_forType(&s, unsafe { NSPasteboardTypeFileURL });
            Some(ProtocolObject::from_retained(item))
        })
        .collect();
    pb.writeObjects(&NSArray::from_retained_slice(&items));
}

#[cfg(not(target_os = "macos"))]
pub fn set_dragged_files(_: &[String]) {}

/// 자가 테스트용: Finder에서 끌어 놓는 것과 같은 순서로 WKWebView의 네이티브 드래그 메서드를 부른다
/// (draggingEntered → draggingUpdated → prepare/performDragOperation). JS 이벤트를 흉내 내는 것과 달리
/// WebKit이 웹 페이지에 dragover/drop을 실제로 넘기는지, Tauri/wry 가로채기가 꺼져 있는지까지 확인한다.
#[cfg(target_os = "macos")]
pub mod native_drop {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
    use objc2_app_kit::{NSPasteboard, NSPasteboardNameDrag};
    use objc2_foundation::{NSObject, NSPoint};
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::ptr::null_mut;

    pub struct Ivars {
        pasteboard: Retained<NSPasteboard>,
        location: NSPoint,
        window: *mut AnyObject,
        valid_items: Cell<isize>,
        formation: Cell<isize>,
    }

    define_class!(
        // NSDraggingInfo를 흉내 내는 객체 (WebKit은 메서드를 그대로 부를 뿐 프로토콜 채택은 보지 않는다)
        #[unsafe(super(NSObject))]
        #[name = "HfcSelftestDraggingInfo"]
        #[ivars = Ivars]
        struct FakeDraggingInfo;

        impl FakeDraggingInfo {
            #[unsafe(method(draggingDestinationWindow))]
            fn window(&self) -> *mut AnyObject { self.ivars().window }
            #[unsafe(method(draggingSourceOperationMask))]
            fn mask(&self) -> usize { 1 | 2 | 4 | 16 } // Finder: copy·link·generic·move
            #[unsafe(method(draggingLocation))]
            fn location(&self) -> NSPoint { self.ivars().location }
            #[unsafe(method(draggedImageLocation))]
            fn image_location(&self) -> NSPoint { self.ivars().location }
            #[unsafe(method(draggedImage))]
            fn image(&self) -> *mut AnyObject { null_mut() }
            #[unsafe(method(draggingPasteboard))]
            fn pasteboard(&self) -> *mut AnyObject { Retained::as_ptr(&self.ivars().pasteboard) as *mut AnyObject }
            #[unsafe(method(draggingSource))]
            fn source(&self) -> *mut AnyObject { null_mut() }
            #[unsafe(method(draggingSequenceNumber))]
            fn seq(&self) -> isize { 4242 }
            #[unsafe(method(slideDraggedImageTo:))]
            fn slide(&self, _p: NSPoint) {}
            #[unsafe(method(namesOfPromisedFilesDroppedAtDestination:))]
            fn promised(&self, _url: *mut AnyObject) -> *mut AnyObject { null_mut() }
            #[unsafe(method(draggingFormation))]
            fn formation(&self) -> isize { self.ivars().formation.get() }
            #[unsafe(method(setDraggingFormation:))]
            fn set_formation(&self, v: isize) { self.ivars().formation.set(v) }
            #[unsafe(method(animatesToDestination))]
            fn animates(&self) -> Bool { Bool::NO }
            #[unsafe(method(setAnimatesToDestination:))]
            fn set_animates(&self, _v: Bool) {}
            #[unsafe(method(numberOfValidItemsForDrop))]
            fn valid_items(&self) -> isize { self.ivars().valid_items.get() }
            #[unsafe(method(setNumberOfValidItemsForDrop:))]
            fn set_valid_items(&self, v: isize) { self.ivars().valid_items.set(v) }
            #[unsafe(method(enumerateDraggingItemsWithOptions:forView:classes:searchOptions:usingBlock:))]
            fn enumerate(&self, _o: usize, _v: *mut AnyObject, _c: *mut AnyObject, _s: *mut AnyObject, _b: *mut c_void) {}
            #[unsafe(method(springLoadingHighlight))]
            fn spring(&self) -> isize { 0 }
            #[unsafe(method(resetSpringLoading))]
            fn reset_spring(&self) {}
        }
    );

    /// 웹뷰 좌표(CSS px, 왼쪽 위 원점)의 한 점에 끌기 한 단계를 보낸다. 반환: 웹뷰가 답한 NSDragOperation (놓기는 1=받음)
    ///
    /// # Safety
    /// `webview`는 메인 스레드에서 살아 있는 WKWebView여야 한다
    pub unsafe fn step(webview: *mut c_void, phase: &str, x: f64, y: f64, count: usize) -> usize {
        let view = unsafe { &*(webview as *const AnyObject) };
        let flipped: Bool = msg_send![view, isFlipped];
        let bounds: objc2_foundation::NSRect = msg_send![view, bounds];
        let local = NSPoint::new(x, if flipped.as_bool() { y } else { bounds.size.height - y });
        let location: NSPoint = msg_send![view, convertPoint: local, toView: null_mut::<AnyObject>()];
        let window: *mut AnyObject = msg_send![view, window];
        let info = FakeDraggingInfo::alloc().set_ivars(Ivars {
            pasteboard: NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag }),
            location,
            window,
            valid_items: Cell::new(count as isize),
            formation: Cell::new(0),
        });
        let info: Retained<FakeDraggingInfo> = msg_send![super(info), init];
        let info = &*info;
        match phase {
            "enter" => msg_send![view, draggingEntered: info],
            "over" => msg_send![view, draggingUpdated: info],
            "drop" => {
                let ok: Bool = msg_send![view, prepareForDragOperation: info];
                if !ok.as_bool() {
                    return 0;
                }
                let done: Bool = msg_send![view, performDragOperation: info];
                let _: () = msg_send![view, concludeDragOperation: info];
                done.as_bool() as usize
            }
            _ => {
                let _: () = msg_send![view, draggingExited: info];
                0
            }
        }
    }

    /// Finder처럼 파일 URL(NSURL)을 드래그 페이스트보드에 쓴다 — NSFilenamesPboardType 등 옛 형식도 함께 생긴다
    pub fn set_files(paths: &[String]) {
        use objc2::runtime::ProtocolObject;
        use objc2_app_kit::NSPasteboardWriting;
        use objc2_foundation::{NSArray, NSString, NSURL};
        let pb = NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag });
        pb.clearContents();
        let urls: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
            paths.iter().map(|p| ProtocolObject::from_retained(NSURL::fileURLWithPath(&NSString::from_str(p)))).collect();
        pb.writeObjects(&NSArray::from_retained_slice(&urls));
    }
}
