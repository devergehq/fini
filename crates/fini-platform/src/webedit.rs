//! The signature editor's web view (05 D3, D175): a `WKWebView` showing a
//! contenteditable page, which posts strings to Fini through the `fini`
//! message handler and loads Fini's stored signature images through the
//! `fini-sig:` scheme. The app shows it in a GPUI window as a native view.
//!
//! macOS only; [`WebEditor::new`] is `None` elsewhere. Everything here runs
//! on the main thread.

use std::ffi::c_void;
use std::path::PathBuf;

/// Called with each string the page posts (`webkit.messageHandlers.fini.postMessage`).
pub type OnMessage = Box<dyn Fn(String)>;

pub struct WebEditor {
    #[cfg(target_os = "macos")]
    imp: mac::Imp,
}

impl WebEditor {
    /// A web view of `width`×`height` points showing `page`, serving
    /// `fini-sig:<file>` from `image_dir` and nothing else locally. Remote
    /// `https:` images load as in any web view unless the page's own
    /// Content-Security-Policy forbids them.
    pub fn new(page: &str, image_dir: PathBuf, width: f64, height: f64, on_message: OnMessage) -> Option<WebEditor> {
        #[cfg(target_os = "macos")]
        {
            mac::Imp::new(page, image_dir, width, height, on_message).map(|imp| WebEditor { imp })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (page, image_dir, width, height, on_message);
            None
        }
    }

    /// The `NSView` (a `WKWebView`), for embedding.
    pub fn view_ptr(&self) -> *mut c_void {
        #[cfg(target_os = "macos")]
        {
            self.imp.view_ptr()
        }
        #[cfg(not(target_os = "macos"))]
        {
            std::ptr::null_mut()
        }
    }

    /// Run script in the page; `done` gets its result as a string (`None`
    /// on error or a non-string result).
    pub fn eval(&self, js: &str, done: Option<Box<dyn FnOnce(Option<String>)>>) {
        #[cfg(target_os = "macos")]
        self.imp.eval(js, done);
        #[cfg(not(target_os = "macos"))]
        let _ = (js, done);
    }

    /// Paste from the general pasteboard into the page (`paste:`), as
    /// Edit › Paste does in any web view: the page sees a paste event.
    pub fn paste(&self) {
        #[cfg(target_os = "macos")]
        self.imp.send("paste:");
    }

    /// Copy, cut or select all in the page, as Edit's items do.
    pub fn edit_action(&self, selector: &str) {
        #[cfg(target_os = "macos")]
        self.imp.send(selector);
        #[cfg(not(target_os = "macos"))]
        let _ = selector;
    }

    /// Resize (used when the view is not embedded, as in tests).
    pub fn set_size(&self, width: f64, height: f64) {
        #[cfg(target_os = "macos")]
        self.imp.set_size(width, height);
        #[cfg(not(target_os = "macos"))]
        let _ = (width, height);
    }

    /// A PNG of what the view shows; `done` gets `None` if it can't be taken.
    pub fn snapshot_png(&self, done: Box<dyn FnOnce(Option<Vec<u8>>)>) {
        #[cfg(target_os = "macos")]
        self.imp.snapshot(done);
        #[cfg(not(target_os = "macos"))]
        done(None);
    }

    /// Offer the view a ⌘-key as AppKit does for a key press (tests: the
    /// page's own ⌘B/⌘I/⌘U/⌘Z handling, through WebKit). `true` if taken.
    pub fn key_equivalent(&self, chars: &str, key_code: u16, shift: bool) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.imp.key_equivalent(chars, key_code, shift)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (chars, key_code, shift);
            false
        }
    }

    /// Draw in the dark or light appearance.
    pub fn set_dark(&self, dark: bool) {
        #[cfg(target_os = "macos")]
        self.imp.set_dark(dark);
        #[cfg(not(target_os = "macos"))]
        let _ = dark;
    }
}

/// AppKit for a process with no app around it (the editor's tests): the
/// shared application, never shown in the Dock, and an offscreen window
/// (never ordered in) for views that draw only inside one.
pub fn init_headless() {
    #[cfg(target_os = "macos")]
    mac::init_headless();
}

/// Put the editor's view in an offscreen window (never shown), as its
/// tests need for drawing and key handling.
pub fn host_offscreen(editor: &WebEditor) {
    #[cfg(target_os = "macos")]
    mac::host_offscreen(&editor.imp);
    #[cfg(not(target_os = "macos"))]
    let _ = editor;
}

/// Run the main thread's run loop for `secs` (tests drive the page this way).
pub fn pump(secs: f64) {
    #[cfg(target_os = "macos")]
    mac::pump(secs);
    #[cfg(not(target_os = "macos"))]
    let _ = secs;
}

#[cfg(target_os = "macos")]
mod mac {
    use super::OnMessage;
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    use objc2_foundation::{NSData, NSDate, NSDictionary, NSError, NSPoint, NSRect, NSRunLoop, NSSize, NSString, NSURLResponse, NSURL};
    use objc2_web_kit::{WKScriptMessage, WKScriptMessageHandler, WKURLSchemeHandler, WKURLSchemeTask, WKUserContentController, WKWebView, WKWebViewConfiguration};
    use std::ffi::c_void;
    use std::path::PathBuf;

    pub struct BridgeIvars {
        on_message: OnMessage,
        dir: PathBuf,
    }

    define_class!(
        /// The page's `fini` message handler and the `fini-sig:` scheme handler.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "FiniSignatureEditorBridge"]
        #[ivars = BridgeIvars]
        struct Bridge;

        unsafe impl NSObjectProtocol for Bridge {}

        unsafe impl WKScriptMessageHandler for Bridge {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn did_receive(&self, _c: &WKUserContentController, message: &WKScriptMessage) {
                let body = unsafe { message.body() };
                if let Some(s) = body.downcast_ref::<NSString>() {
                    (self.ivars().on_message)(s.to_string());
                }
            }
        }

        unsafe impl WKURLSchemeHandler for Bridge {
            #[unsafe(method(webView:startURLSchemeTask:))]
            fn start(&self, _web: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
                serve(&self.ivars().dir, task);
            }

            #[unsafe(method(webView:stopURLSchemeTask:))]
            fn stop(&self, _web: &WKWebView, _task: &ProtocolObject<dyn WKURLSchemeTask>) {}
        }
    );

    /// Answer `fini-sig:<file>` from the image directory: a raster image
    /// by its first bytes, or a 404-like failure.
    fn serve(dir: &std::path::Path, task: &ProtocolObject<dyn WKURLSchemeTask>) {
        let request = unsafe { task.request() };
        let Some(url) = request.URL() else { return };
        let text = url.absoluteString().map(|s| s.to_string()).unwrap_or_default();
        let name = text.trim_start_matches("fini-sig:").trim_start_matches("//").to_string();
        let ok = !name.is_empty() && !name.contains('/') && !name.contains('\\') && !name.starts_with('.');
        let bytes = if ok { std::fs::read(dir.join(&name)).ok() } else { None };
        let mime = bytes.as_deref().and_then(|b| {
            if b.starts_with(&[0x89, b'P', b'N', b'G']) {
                Some("image/png")
            } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
                Some("image/jpeg")
            } else if b.starts_with(b"GIF8") {
                Some("image/gif")
            } else if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
                Some("image/webp")
            } else {
                None
            }
        });
        unsafe {
            match (bytes, mime) {
                (Some(b), Some(m)) => {
                    let resp = NSURLResponse::initWithURL_MIMEType_expectedContentLength_textEncodingName(NSURLResponse::alloc(), &url, Some(&NSString::from_str(m)), b.len() as isize, None);
                    task.didReceiveResponse(&resp);
                    task.didReceiveData(&NSData::with_bytes(&b));
                    task.didFinish();
                }
                _ => {
                    let err = NSError::new(-1100, &NSString::from_str("NSURLErrorDomain"));
                    task.didFailWithError(&err);
                }
            }
        }
    }

    pub struct Imp {
        web: Retained<WKWebView>,
        _bridge: Retained<Bridge>,
    }

    impl Imp {
        pub fn new(page: &str, dir: PathBuf, width: f64, height: f64, on_message: OnMessage) -> Option<Imp> {
            let mtm = MainThreadMarker::new()?;
            let bridge: Retained<Bridge> = {
                let this = Bridge::alloc(mtm).set_ivars(BridgeIvars { on_message, dir });
                unsafe { msg_send![super(this), init] }
            };
            unsafe {
                let config = WKWebViewConfiguration::new(mtm);
                config.userContentController().addScriptMessageHandler_name(ProtocolObject::from_ref(&*bridge), &NSString::from_str("fini"));
                config.setURLSchemeHandler_forURLScheme(Some(ProtocolObject::from_ref(&*bridge)), &NSString::from_str("fini-sig"));
                let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
                let web = WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &config);
                // The page draws its own background (theme colours).
                let _: () = msg_send![&*web, setValue: &*objc2_foundation::NSNumber::new_bool(false), forKey: &*NSString::from_str("drawsBackground")];
                let base = NSURL::URLWithString(&NSString::from_str("fini-sig://editor/"));
                web.loadHTMLString_baseURL(&NSString::from_str(page), base.as_deref());
                Some(Imp { web, _bridge: bridge })
            }
        }

        pub fn view_ptr(&self) -> *mut c_void {
            Retained::as_ptr(&self.web) as *mut c_void
        }

        pub fn eval(&self, js: &str, done: Option<Box<dyn FnOnce(Option<String>)>>) {
            let cell = std::cell::RefCell::new(done);
            let block = RcBlock::new(move |result: *mut AnyObject, _err: *mut NSError| {
                let text = unsafe { result.as_ref() }.and_then(|o| o.downcast_ref::<NSString>()).map(|s| s.to_string());
                if let Some(f) = cell.borrow_mut().take() {
                    f(text);
                }
            });
            unsafe { self.web.evaluateJavaScript_completionHandler(&NSString::from_str(js), Some(&block)) };
        }

        pub fn send(&self, selector: &str) {
            let none: Option<&AnyObject> = None;
            unsafe {
                match selector {
                    "paste:" => {
                        let _: () = msg_send![&*self.web, paste: none];
                    }
                    "copy:" => {
                        let _: () = msg_send![&*self.web, copy: none];
                    }
                    "cut:" => {
                        let _: () = msg_send![&*self.web, cut: none];
                    }
                    "selectAll:" => {
                        let _: () = msg_send![&*self.web, selectAll: none];
                    }
                    _ => {}
                }
            }
            let _ = sel!(paste:);
        }

        pub fn set_size(&self, width: f64, height: f64) {
            self.web.setFrameSize(NSSize::new(width, height));
        }

        pub fn key_equivalent(&self, chars: &str, key_code: u16, shift: bool) -> bool {
            use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
            let mut flags = NSEventModifierFlags::Command;
            if shift {
                flags |= NSEventModifierFlags::Shift;
            }
            let window_number = self.web.window().map(|w| w.windowNumber()).unwrap_or(0);
            let c = NSString::from_str(chars);
            let ev = {
                NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    NSEventType::KeyDown,
                    NSPoint::new(0.0, 0.0),
                    flags,
                    0.0,
                    window_number,
                    None,
                    &c,
                    &c,
                    false,
                    key_code,
                )
            };
            match ev {
                Some(e) => self.web.performKeyEquivalent(&e),
                None => false,
            }
        }

        pub fn set_dark(&self, dark: bool) {
            let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
            let appearance = NSAppearance::appearanceNamed(name);
            self.web.setAppearance(appearance.as_deref());
        }

        pub fn snapshot(&self, done: Box<dyn FnOnce(Option<Vec<u8>>)>) {
            let cell = std::cell::RefCell::new(Some(done));
            let block = RcBlock::new(move |image: *mut NSImage, _err: *mut NSError| {
                let png = unsafe { image.as_ref() }.and_then(|img| {
                    let tiff = img.TIFFRepresentation()?;
                    let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
                    let props: Retained<NSDictionary<_, AnyObject>> = NSDictionary::new();
                    let data = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) }?;
                    Some(data.to_vec())
                });
                if let Some(f) = cell.borrow_mut().take() {
                    f(png);
                }
            });
            // At twice the view's width: a Retina picture, as the app draws.
            let cfg = MainThreadMarker::new().map(|mtm| {
                let c = unsafe { objc2_web_kit::WKSnapshotConfiguration::new(mtm) };
                let w = objc2_foundation::NSNumber::new_f64(self.web.frame().size.width * 2.0);
                unsafe { c.setSnapshotWidth(Some(&w)) };
                c
            });
            unsafe { self.web.takeSnapshotWithConfiguration_completionHandler(cfg.as_deref(), &block) };
        }
    }

    pub fn init_headless() {
        use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
        if let Some(mtm) = MainThreadMarker::new() {
            let app = NSApplication::sharedApplication(mtm);
            app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        }
    }

    thread_local! {
        static WINDOWS: std::cell::RefCell<Vec<Retained<objc2_app_kit::NSWindow>>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    pub fn host_offscreen(imp: &Imp) {
        use objc2_app_kit::{NSBackingStoreType, NSWindow, NSWindowStyleMask};
        let Some(mtm) = MainThreadMarker::new() else { return };
        let frame = imp.web.frame();
        let rect = NSRect::new(NSPoint::new(-20000.0, -20000.0), frame.size);
        let win = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, false) };
        unsafe { win.setReleasedWhenClosed(false) };
        win.setContentView(Some(&imp.web));
        win.makeFirstResponder(Some(&imp.web));
        WINDOWS.with(|w| w.borrow_mut().push(win));
    }

    pub fn pump(secs: f64) {
        let until = NSDate::dateWithTimeIntervalSinceNow(secs);
        NSRunLoop::currentRunLoop().runUntilDate(&until);
    }
}
