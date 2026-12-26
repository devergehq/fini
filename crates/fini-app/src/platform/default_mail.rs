//! Which app opens `mailto:` links (12 General "Default mail app", 14
//! REQ-PLT-10). Only main.rs installs the system: without it nothing is read,
//! and nothing on this Mac can be changed, as in tests and design captures.

use crate::app;
use crate::views::main::MainView;
use fini_platform::{MailHandler, PlatformServices};
use gpui::App;
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

thread_local! {
    static SYSTEM: RefCell<Option<Arc<dyn PlatformServices>>> = const { RefCell::new(None) };
}

/// After "Make Default" macOS asks the user in a window of its own and does
/// not tell Fini when that closed: look again this often, this many times.
const AGAIN: Duration = Duration::from_millis(500);
const TIMES: usize = 120;

pub fn install(cx: &mut App, system: Arc<dyn PlatformServices>) {
    SYSTEM.with(|s| *s.borrow_mut() = Some(system));
    look(cx);
}

fn system() -> Option<Arc<dyn PlatformServices>> {
    SYSTEM.with(|s| s.borrow().clone())
}

/// Read it again: it changes outside Fini too.
pub fn look(cx: &mut App) {
    let Some(system) = system() else { return };
    cx.spawn(async move |cx| {
        let now = cx.background_executor().spawn(async move { system.default_mail_handler() }).await;
        cx.update(|cx| show(cx, now.ok().flatten()));
    })
    .detach();
}

fn show(cx: &mut App, now: Option<MailHandler>) {
    let shared = app::shared(cx);
    if shared.borrow().default_mail == now {
        return;
    }
    shared.borrow_mut().default_mail = now;
    // The menu bar is the front main window's.
    let front = cx.active_window().and_then(|w| w.downcast::<MainView>()).or_else(|| app::viewer_windows(cx).into_iter().next());
    if let Some(w) = front {
        let _ = w.update(cx, |v, _, cx| app::refresh_menus(cx, &v.model));
    }
    cx.refresh_windows();
}

/// Settings' "Make Default" and the menu item: macOS asks the user, and only
/// that answer changes anything.
pub fn make(cx: &mut App) {
    let Some(system) = system() else { return };
    if app::shared(cx).borrow().is_default_mail() {
        return;
    }
    if let Err(e) = system.make_default_mail_handler() {
        tracing::warn!(error = %e, "Fini could not ask to be the default mail app");
        return;
    }
    cx.spawn(async move |cx| {
        for _ in 0..TIMES {
            cx.background_executor().timer(AGAIN).await;
            let done = cx.update(|cx| {
                look(cx);
                app::shared(cx).borrow().is_default_mail()
            });
            if done {
                return;
            }
        }
    })
    .detach();
}
