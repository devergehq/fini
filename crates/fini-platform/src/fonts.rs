//! Fonts installed or removed while the app runs.

/// Call `f` on the main thread whenever the fonts this app can use change.
/// From another app, Font Book for one, macOS holds the news back while this
/// one is not in front, and tells it when it comes to the front. Elsewhere
/// than on macOS nothing is told.
pub fn on_change(f: impl Fn() + 'static) {
    #[cfg(target_os = "macos")]
    mac::on_change(f);
    #[cfg(not(target_os = "macos"))]
    drop(f);
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2_core_foundation::CFString;
    use objc2_core_text::kCTFontManagerRegisteredFontsChangedNotification;
    use objc2_foundation::{NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSString};
    use std::ptr::NonNull;

    pub fn on_change(f: impl Fn() + 'static) {
        let block = block2::RcBlock::new(move |_: NonNull<NSNotification>| f());
        // SAFETY: CoreText's own constant, and a CFString is an NSString. The
        // block is called on the main thread: the distributed centre does so
        // by itself, and only the main thread registers fonts in this app.
        // Both centres keep the block for the life of the process.
        unsafe {
            let name: &'static CFString = kCTFontManagerRegisteredFontsChangedNotification;
            let name = &*(name as *const CFString).cast::<NSString>();
            // Fonts of the login session and of the user, then of this app.
            let _ = NSDistributedNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(Some(name), None, None, &block);
            let _ = NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(Some(name), None, None, &block);
        }
    }
}

/// Fonts that come and go in a test.
#[cfg(all(target_os = "macos", feature = "test-support"))]
pub mod testing {
    use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRunLoop, CFURL};
    use objc2_core_text::{CTFontManagerRegisterFontsForURL, CTFontManagerScope, CTFontManagerUnregisterFontsForURL};
    use std::path::Path;
    use std::time::Duration;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum For {
        /// This program only.
        Program,
        /// Every app until the user logs out. Not on a person's Mac.
        LoginSession,
    }

    impl For {
        fn scope(self) -> CTFontManagerScope {
            match self {
                For::Program => CTFontManagerScope::Process,
                For::LoginSession => CTFontManagerScope::Session,
            }
        }
    }

    /// Install the font in `file`, and take it away again.
    pub fn install(file: &Path, whom: For) -> bool {
        // SAFETY: a file URL, and no error asked for.
        CFURL::from_file_path(file).is_some_and(|u| unsafe { CTFontManagerRegisterFontsForURL(&u, whom.scope(), std::ptr::null_mut()) })
    }

    pub fn remove(file: &Path, whom: For) -> bool {
        // SAFETY: as above.
        CFURL::from_file_path(file).is_some_and(|u| unsafe { CTFontManagerUnregisterFontsForURL(&u, whom.scope(), std::ptr::null_mut()) })
    }

    /// Let macOS tell the main thread its news.
    pub fn listen(most: Duration) {
        // SAFETY: CoreFoundation's own constant.
        CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, most.as_secs_f64(), false);
    }
}
