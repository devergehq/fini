//! The start waits for `writer.lock` (14 "Hand-over"). A Fini that is ending
//! keeps it for up to 5 s, while it saves drafts, and a `fini-sendd` run keeps
//! it too. Until this Fini has it, it reads and writes nothing in the support
//! directory, and none of its quit hooks exist: ⌘Q ends it and leaves no trace.

use crate::integration::engine::thread_of_notification;
use crate::theme::{Appearance, Theme};
use fini_platform::lock::{WriterLock, HANDOVER_LINE_AFTER};
use fini_platform::PlatformServices;
use gpui::{
    actions, div, px, size, App, AppContext, Bounds, Context, Global, IntoElement, KeyBinding, Menu, MenuItem, ParentElement, Render, Styled, Window, WindowAppearance,
    WindowBounds, WindowHandle, WindowOptions,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const LINE: &str = "Waiting for Fini to finish…";
/// How often a held lock is tried again.
const TRY: Duration = Duration::from_millis(50);
/// Mail comes back from the store a moment after the start. A notification
/// clicked before that waits for its thread this long.
const THREAD_WITHIN: Duration = Duration::from_secs(15);
const LOOK: Duration = Duration::from_millis(250);

actions!(fini_handover, [Quit, Close]);

/// Exists only while this Fini waits.
#[derive(Default)]
pub struct Waiting {
    /// ⌘Q, or the window was closed: this Fini is ending and starts nothing.
    ended: bool,
    pub window: Option<WindowHandle<Line>>,
}
impl Global for Waiting {}

type Clicks = Arc<Mutex<Vec<String>>>;

/// Run `start` with the lock of `dir`: at once if it is free, otherwise as
/// soon as its holder lets go, however long that takes.
pub fn when_free(cx: &mut App, dir: PathBuf, start: impl FnOnce(&mut App, WriterLock) + 'static) {
    when_free_on(cx, fini_platform::host().as_ref(), dir, start);
}

pub fn when_free_on(cx: &mut App, platform: &dyn PlatformServices, dir: PathBuf, start: impl FnOnce(&mut App, WriterLock) + 'static) {
    if let Some(lock) = take(&dir) {
        return start(cx, lock);
    }
    let clicks = Clicks::default();
    let held = clicks.clone();
    // The start puts its own handler in this one's place.
    let _ = platform.set_notification_click_handler(Arc::new(move |id: &str| held.lock().unwrap().push(id.into())));
    cx.set_global(Waiting::default());
    cx.on_action(|_: &Quit, cx| end(cx));
    cx.on_action(|_: &Close, cx| end(cx));
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None), KeyBinding::new("cmd-w", Close, None)]);
    cx.set_menus([Menu::new("Fini").items([MenuItem::action("Quit Fini", Quit)])]);
    let began = cx.background_executor().now();
    cx.spawn(async move |cx| {
        let mut start = Some(start);
        let mut line = false;
        loop {
            cx.background_executor().timer(TRY).await;
            let over = cx.update(|cx| {
                if cx.global::<Waiting>().ended {
                    return true;
                }
                if let Some(lock) = take(&dir) {
                    let window = cx.remove_global::<Waiting>().window;
                    cx.clear_key_bindings();
                    if let Some(start) = start.take() {
                        start(cx, lock);
                    }
                    if let Some(w) = window {
                        let _ = w.update(cx, |_, window, _| window.remove_window());
                    }
                    open_clicked(cx, std::mem::take(&mut *clicks.lock().unwrap()));
                    return true;
                }
                if !line && cx.background_executor().now().duration_since(began) >= HANDOVER_LINE_AFTER {
                    line = true;
                    show_line(cx);
                }
                false
            });
            if over {
                return;
            }
        }
    })
    .detach();
}

fn take(dir: &Path) -> Option<WriterLock> {
    WriterLock::try_acquire(dir).ok().flatten()
}

fn end(cx: &mut App) {
    if cx.has_global::<Waiting>() {
        cx.global_mut::<Waiting>().ended = true;
        cx.quit();
    }
}

/// Hand clicked notifications to the hub once their mail is there.
fn open_clicked(cx: &mut App, ids: Vec<String>) {
    let mut keys: Vec<_> = ids.iter().filter_map(|id| thread_of_notification(id)).collect();
    if keys.is_empty() {
        return;
    }
    let until = cx.background_executor().now() + THREAD_WITHIN;
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(LOOK).await;
        let over = cx.update(|cx| {
            let Some(hub) = crate::integration::runtime::hub() else { return true };
            if !cx.has_global::<crate::app::FiniGlobal>() {
                return true;
            }
            let late = cx.background_executor().now() >= until;
            let shared = crate::app::shared(cx);
            let ready: Vec<_> = keys.extract_if(.., |k| late || shared.borrow().mailbox.thread(&k.thread).is_some()).collect();
            if !ready.is_empty() {
                hub.open_requests.lock().unwrap().extend(ready);
                hub.bump();
            }
            keys.is_empty()
        });
        if over {
            return;
        }
    })
    .detach();
}

fn show_line(cx: &mut App) {
    crate::icons::register_fonts(cx);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(320.), px(96.)), cx))),
        titlebar: Some(gpui::TitlebarOptions { title: Some("Fini".into()), appears_transparent: false, traffic_light_position: None }),
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let opening = cx.open_window(opts, |window, cx| {
        window.on_window_should_close(cx, |_, cx| {
            end(cx);
            true
        });
        cx.new(|_| Line)
    });
    cx.spawn(async move |cx| {
        let Ok(w) = opening.await else { return };
        cx.update(|cx| {
            if cx.has_global::<Waiting>() {
                cx.global_mut::<Waiting>().window = Some(w);
            } else {
                // The lock came while the window was opening.
                let _ = w.update(cx, |_, window, _| window.remove_window());
            }
        });
    })
    .detach();
}

/// The small window. Settings are not read yet, so it follows the system's
/// appearance.
pub struct Line;

impl Render for Line {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
        line(&Theme { appearance: if dark { Appearance::Dark } else { Appearance::Light }, ..Default::default() })
    }
}

pub fn line(t: &Theme) -> impl IntoElement {
    let f = t.font("font.ui");
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(t.hsla("bg.window"))
        .font_family(f.family)
        .text_size(px(f.size))
        .text_color(t.hsla("text.primary"))
        .child(LINE)
}
