//! What macOS tells an app about its windows and GPUI does not pass on
//! (REQ-WIN-26): a Dock click while some window is showing, the app being
//! hidden or shown, and a window minimised to the Dock or restored.
//!
//! macOS only: elsewhere [`watch`] does nothing and [`NativeWindow::of`] is
//! `None`. Everything here runs on the main thread.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEvent {
    /// The Dock icon was clicked while at least one window was showing.
    /// (With none showing, GPUI's own `on_reopen` is called instead.)
    DockClickWithWindowShowing,
    /// The app was hidden: ⌘H, the Dock menu, or another app's Hide Others.
    Hidden,
    Shown,
    /// Some window of the app was minimised, or came back from it.
    Minimised,
    Restored,
}

/// Call `handler` for each [`AppEvent`] from now on. Once per process, after
/// the app has started. AppKit may be in the middle of something when it
/// calls: the handler should only pass the event on.
pub fn watch(handler: impl Fn(AppEvent) + 'static) {
    #[cfg(target_os = "macos")]
    mac::watch(std::rc::Rc::new(handler));
    #[cfg(not(target_os = "macos"))]
    let _ = handler;
}

/// Fini ends itself now: macOS is told yes without asking `may_end`.
pub fn ending() {
    #[cfg(target_os = "macos")]
    mac::ENDING.set(true);
}

/// From now on `may_end` answers macOS when it wants to end Fini: the Dock's
/// Quit, or another app that asks for it. Not at a log out, a restart or a
/// shutdown, where a "no" would stop the Mac, and not after [`ending`]. It is
/// called on the main thread, outside of GPUI, and answers at once.
pub fn answer_quits(may_end: impl Fn() -> bool + 'static) {
    #[cfg(target_os = "macos")]
    mac::answer_quits(std::rc::Rc::new(may_end));
    #[cfg(not(target_os = "macos"))]
    let _ = may_end;
}

/// Whether the class `name` is one [`watch`] can hear Dock clicks through.
#[cfg(target_os = "macos")]
pub fn answers_dock_clicks(name: &std::ffi::CStr) -> bool {
    let Some(class) = objc2::runtime::AnyClass::get(name) else { return false };
    class.instance_method(objc2::sel!(applicationShouldHandleReopen:hasVisibleWindows:)).is_some()
}

/// The platform's own window behind a GPUI one, kept alive while held.
pub struct NativeWindow {
    #[cfg(target_os = "macos")]
    window: objc2::rc::Retained<objc2_app_kit::NSWindow>,
}

impl NativeWindow {
    pub fn of(window: &impl raw_window_handle::HasWindowHandle) -> Option<NativeWindow> {
        #[cfg(target_os = "macos")]
        {
            let raw_window_handle::RawWindowHandle::AppKit(h) = window.window_handle().ok()?.as_raw() else { return None };
            // SAFETY: the handle borrows a live window, whose `ns_view` is an NSView.
            let view: &objc2_app_kit::NSView = unsafe { h.ns_view.cast().as_ref() };
            view.window().map(|window| NativeWindow { window })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = window;
            None
        }
    }

    pub fn is_minimised(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.window.isMiniaturized()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Bring the window back from the Dock. AppKit calls the window's
    /// delegate meanwhile, so not from inside a GPUI update.
    pub fn restore(&self) {
        #[cfg(target_os = "macos")]
        self.window.deminiaturize(None);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::AppEvent;
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::{sel, MainThreadMarker};
    use objc2_app_kit::{
        NSApplication, NSApplicationTerminateReply, NSApplicationDidHideNotification, NSApplicationDidUnhideNotification, NSWindowDidDeminiaturizeNotification,
        NSWindowDidMiniaturizeNotification,
    };
    use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSNotification, NSNotificationCenter};
    use std::cell::{Cell, RefCell};
    use std::ptr::NonNull;
    use std::rc::Rc;

    type Handler = Rc<dyn Fn(AppEvent)>;
    type MayEnd = Rc<dyn Fn() -> bool>;
    type Terminate = unsafe extern "C-unwind" fn(NonNull<AnyObject>, Sel, *mut AnyObject) -> NSApplicationTerminateReply;
    type Reopen = unsafe extern "C-unwind" fn(NonNull<AnyObject>, Sel, *mut AnyObject, Bool) -> Bool;

    thread_local! {
        static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
        static MAY_END: RefCell<Option<MayEnd>> = const { RefCell::new(None) };
        pub(super) static ENDING: Cell<bool> = const { Cell::new(false) };
        static ORIGINAL: Cell<Option<Reopen>> = const { Cell::new(None) };
    }

    fn tell(e: AppEvent) {
        let handler = HANDLER.with(|h| h.borrow().clone());
        if let Some(h) = handler {
            h(e);
        }
    }

    pub fn watch(handler: Handler) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let first = HANDLER.with(|h| h.borrow_mut().replace(handler)).is_none();
        if !first {
            return;
        }
        // SAFETY: AppKit's own constants; the block runs on this thread, where
        // the app posts these.
        unsafe {
            for (name, event) in [
                (NSApplicationDidHideNotification, AppEvent::Hidden),
                (NSApplicationDidUnhideNotification, AppEvent::Shown),
                (NSWindowDidMiniaturizeNotification, AppEvent::Minimised),
                (NSWindowDidDeminiaturizeNotification, AppEvent::Restored),
            ] {
                let block = block2::RcBlock::new(move |_: NonNull<NSNotification>| tell(event));
                // The centre keeps the block for the life of the process.
                let _ = NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(Some(name), None, None, &block);
            }
        }
        let class = NSApplication::sharedApplication(mtm).delegate().map(|d| {
            let d: &AnyObject = (*d).as_ref();
            d.class()
        });
        if !class.is_some_and(hear_dock_clicks) {
            tracing::warn!("window: Dock clicks with a window showing cannot be heard");
        }
    }

    /// Put [`reopen`] in front of `class`'s answer to a Dock click. GPUI's
    /// answer calls the app only when no window is showing, and has no way
    /// to ask for the others.
    pub(super) fn hear_dock_clicks(class: &AnyClass) -> bool {
        let Some(method) = class.instance_method(sel!(applicationShouldHandleReopen:hasVisibleWindows:)) else { return false };
        // SAFETY: both are the implementation of this selector, whose
        // signature AppKit fixes: (id, SEL, NSApplication *, BOOL) -> BOOL.
        unsafe {
            let ours: Imp = std::mem::transmute::<Reopen, Imp>(reopen);
            let theirs = method.set_implementation(ours);
            ORIGINAL.set(Some(std::mem::transmute::<Imp, Reopen>(theirs)));
        }
        true
    }

    unsafe extern "C-unwind" fn reopen(this: NonNull<AnyObject>, cmd: Sel, app: *mut AnyObject, showing: Bool) -> Bool {
        if showing.as_bool() {
            tell(AppEvent::DockClickWithWindowShowing);
        }
        match ORIGINAL.get() {
            // SAFETY: the arguments AppKit called with, passed on as they are.
            Some(original) => unsafe { original(this, cmd, app, showing) },
            None => Bool::YES,
        }
    }

    pub fn answer_quits(may_end: MayEnd) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let class = NSApplication::sharedApplication(mtm).delegate().map(|d| {
            let d: &AnyObject = (*d).as_ref();
            d.class()
        });
        if !class.is_some_and(|c| hear_quits(c, may_end)) {
            tracing::warn!("quit: the Dock's Quit cannot be answered");
        }
    }

    /// Give `class` an answer to "may the app end?". GPUI's has none, which
    /// macOS takes for a yes. Whether `class` has it now.
    pub(super) fn hear_quits(class: &AnyClass, may_end: MayEnd) -> bool {
        MAY_END.with(|m| *m.borrow_mut() = Some(may_end));
        // SAFETY: the selector's implementation, whose signature AppKit fixes:
        // (id, SEL, NSApplication *) -> NSUInteger. A class that has a method
        // of its own keeps it.
        unsafe {
            let ours: Imp = std::mem::transmute::<Terminate, Imp>(should_terminate);
            objc2::ffi::class_addMethod(std::ptr::from_ref(class).cast_mut(), sel!(applicationShouldTerminate:), ours, c"Q@:@".as_ptr()).as_bool()
        }
    }

    unsafe extern "C-unwind" fn should_terminate(_this: NonNull<AnyObject>, _: Sel, _app: *mut AnyObject) -> NSApplicationTerminateReply {
        let event = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent();
        if ENDING.get() || event.is_some_and(|e| the_mac_ends(&e)) {
            return NSApplicationTerminateReply::TerminateNow;
        }
        let may_end = MAY_END.with(|m| m.borrow().clone());
        // A panic must not reach AppKit, which called this.
        let may = may_end.is_none_or(|f| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f())).unwrap_or_else(|_| {
                tracing::error!("quit: could not find out whether Fini may end");
                false
            })
        });
        if may {
            NSApplicationTerminateReply::TerminateNow
        } else {
            NSApplicationTerminateReply::TerminateCancel
        }
    }

    /// `kAEQuitReason` (AERegistry.h): a log out, a restart and a shutdown
    /// give a reason with the quit; the Dock gives none.
    pub(super) const QUIT_REASON: u32 = u32::from_be_bytes(*b"why?");

    pub(super) fn the_mac_ends(event: &NSAppleEventDescriptor) -> bool {
        event.paramDescriptorForKeyword(QUIT_REASON).is_some()
    }

    #[cfg(test)]
    pub(super) fn set_may_end(m: MayEnd) {
        MAY_END.with(|c| *c.borrow_mut() = Some(m));
    }

    #[cfg(test)]
    pub(super) fn set_handler(h: Handler) {
        HANDLER.with(|c| *c.borrow_mut() = Some(h));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObject};
    use objc2::{define_class, msg_send, AllocAnyThread, ClassType};
    use std::cell::RefCell;
    use std::rc::Rc;

    thread_local! {
        static GPUI: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    }

    define_class!(
        /// Answers a Dock click as GPUI's delegate does.
        #[unsafe(super(NSObject))]
        #[name = "FiniTestReopenDelegate"]
        struct Delegate;

        impl Delegate {
            #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
            fn reopen(&self, _app: *mut AnyObject, showing: Bool) -> Bool {
                GPUI.with(|g| g.borrow_mut().push(showing.as_bool()));
                Bool::YES
            }
        }
    );

    #[test]
    fn win_26_a_dock_click_with_a_window_showing_is_heard_and_passed_on() {
        let heard = Rc::new(RefCell::new(Vec::new()));
        let h = heard.clone();
        mac::set_handler(Rc::new(move |e| h.borrow_mut().push(e)));
        assert!(mac::hear_dock_clicks(Delegate::class()));
        // SAFETY: a plain NSObject subclass with no ivars, and the method's own types.
        let click = |showing: bool| -> bool {
            unsafe {
                let d: Retained<Delegate> = msg_send![Delegate::alloc(), init];
                let answer: Bool = msg_send![&*d, applicationShouldHandleReopen: std::ptr::null_mut::<AnyObject>(), hasVisibleWindows: Bool::new(showing)];
                answer.as_bool()
            }
        };
        assert!(click(true), "macOS still brings the windows forward");
        assert_eq!(*heard.borrow(), [AppEvent::DockClickWithWindowShowing]);
        assert!(click(false));
        assert_eq!(heard.borrow().len(), 1, "with none showing GPUI calls on_reopen; it is not told twice");
        assert_eq!(GPUI.with(|g| g.borrow().clone()), [true, false], "GPUI's own answer always runs");
    }

    define_class!(
        /// Has no say in a quit, as GPUI's delegate.
        #[unsafe(super(NSObject))]
        #[name = "FiniTestQuitDelegate"]
        struct QuitDelegate;
    );

    #[test]
    fn plt_12_macos_asks_before_it_ends_fini() {
        use objc2_app_kit::NSApplicationTerminateReply as Reply;
        let may = Rc::new(std::cell::Cell::new(false));
        let asked = Rc::new(std::cell::Cell::new(0));
        let (m, a) = (may.clone(), asked.clone());
        assert!(mac::hear_quits(QuitDelegate::class(), Rc::new(move || {
            a.set(a.get() + 1);
            m.get()
        })));
        // SAFETY: a plain NSObject subclass with no ivars, and the method's own types.
        let end = || -> Reply {
            unsafe {
                let d: Retained<QuitDelegate> = msg_send![QuitDelegate::alloc(), init];
                msg_send![&*d, applicationShouldTerminate: std::ptr::null_mut::<AnyObject>()]
            }
        };
        assert_eq!(end(), Reply::TerminateCancel, "something is asked: Fini stays");
        may.set(true);
        assert_eq!(end(), Reply::TerminateNow);
        assert_eq!(asked.get(), 2);
        may.set(false);
        ending();
        assert_eq!(end(), Reply::TerminateNow, "Fini ends itself");
        assert_eq!(asked.get(), 2, "and is not asked again");
        mac::ENDING.set(false);

        mac::set_may_end(Rc::new(|| panic!("already borrowed")));
        assert_eq!(end(), Reply::TerminateCancel, "a panic stays out of AppKit");
    }

    #[test]
    fn plt_12_a_log_out_is_told_from_the_docks_quit() {
        use objc2_foundation::NSAppleEventDescriptor as Event;
        let code = |c: &[u8; 4]| u32::from_be_bytes(*c);
        let quit = || Event::appleEventWithEventClass_eventID_targetDescriptor_returnID_transactionID(code(b"aevt"), code(b"quit"), None, -1, 0);
        assert!(!mac::the_mac_ends(&quit()), "the Dock gives no reason");
        for why in [b"logo", b"rlgo", b"rrst", b"rsdn", b"rest", b"shut"] {
            let e = quit();
            e.setParamDescriptor_forKeyword(&Event::descriptorWithEnumCode(code(why)), mac::QUIT_REASON);
            assert!(mac::the_mac_ends(&e), "{}", String::from_utf8_lossy(why));
        }
    }
}
