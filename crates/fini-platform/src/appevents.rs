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
        NSApplication, NSApplicationDidHideNotification, NSApplicationDidUnhideNotification, NSWindowDidDeminiaturizeNotification,
        NSWindowDidMiniaturizeNotification,
    };
    use objc2_foundation::{NSNotification, NSNotificationCenter};
    use std::cell::{Cell, RefCell};
    use std::ptr::NonNull;
    use std::rc::Rc;

    type Handler = Rc<dyn Fn(AppEvent)>;
    type Reopen = unsafe extern "C-unwind" fn(NonNull<AnyObject>, Sel, *mut AnyObject, Bool) -> Bool;

    thread_local! {
        static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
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
}
