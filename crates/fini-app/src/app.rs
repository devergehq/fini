//! App-level glue: the shared state global, keystroke interception, the
//! menu bar and Dock menu, and opening windows.
//!
//! Every key reaches Fini's own keymap engine through a keystroke
//! interceptor ([`crate::keymap`] owns resolution, chords and the text-context
//! rule). GPUI key bindings are registered only so the macOS menu bar can show
//! modifier shortcuts as key equivalents (REQ-MNU-19): their context never
//! matches, so they never dispatch on their own.

use crate::keymap::{Keymap, Stroke};
use crate::menus::{self, BuiltItem, Node};
use crate::state::compose::Draft;
use crate::state::layout::{Frame, WindowKind};
use crate::state::session::{SavedWindow, Session};
use crate::keymap::user::KeymapFile;
use crate::views::question;
use crate::views::main::model::{Request, SharedRef, WindowModel};
use crate::views::main::MainView;
use fini_platform::appevents::{AppEvent, NativeWindow};
use gpui::{
    point, px, size, Action, AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Global, KeyBinding, Menu, MenuItem, SystemMenuType, TaskExt, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions,
};
use std::time::Instant;

/// Runs a Fini command from a menu item. The same dispatcher as keys and the palette.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = fini, no_json)]
pub struct RunCommand {
    pub id: String,
    pub arg: Option<String>,
}

/// A menu item whose "Enabled when" rule is false: no listener is ever
/// registered for it, so AppKit's validation greys it out.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = fini, no_json)]
pub struct DisabledCommand {
    pub id: String,
    pub arg: Option<String>,
}

/// Fini › Hide Fini (`app.hide`) and Hide Others (`app.hide_others`). An action
/// of their own, handled by the app, so they work from every window, Settings
/// included, and from none.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = fini, no_json)]
pub struct HideApp {
    pub others: bool,
}

/// Fini › Quit Fini (`app.quit`). An action of its own, as [`HideApp`] is:
/// one listener for every [`RunCommand`] would offer the other items too in
/// windows that do nothing with them (D251).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = fini, no_json)]
pub struct QuitApp;

/// A menu or Dock item of [`APP_ITEMS`]: a mail window runs it itself, and
/// [`app_item`] does where none is in front (D252).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = fini, no_json)]
pub struct AppItem {
    pub id: String,
}

/// A menu item of [`WINDOW_ITEMS`]. Every kind of window listens for it.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = fini, no_json)]
pub struct WindowItem {
    pub id: String,
}

/// What Fini does without a mail window too: [`app_item`] has an arm for each.
pub const APP_ITEMS: [&str; 13] = [
    "fini.compose",
    "fini.window.new_viewer",
    "fini.settings",
    "fini.settings.accounts",
    "fini.account.add",
    "fini.make_default_mail_app",
    "fini.check_updates",
    "fini.about",
    "fini.window.sync_activity",
    "fini.sync_status",
    "fini.sync_now",
    "fini.toggle_offline",
    "agents.toggle_pause",
];

/// What every kind of window does: [`window_item`] has an arm for each.
pub const WINDOW_ITEMS: [&str; 4] = ["window.close", "window.minimize", "window.minimize_all", "window.close_all"];

/// Edit › Undo, Redo, Cut, Copy, Paste and Select All. A mail window and
/// Settings listen for it, each for the field that has the cursor (D272, D273).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = fini, no_json)]
pub struct EditItem {
    pub id: String,
}

/// The ids of [`EditItem`].
pub const EDIT_ITEMS: [&str; 6] = ["fini.undo", "fini.redo", "text.cut", "fini.copy_thread", "text.paste", "fini.select_all"];

/// Edit › Cut and Paste are system items in 11's table, and the windows do them.
fn item_id(i: &BuiltItem) -> Option<&str> {
    i.command.as_deref().or(match i.title.as_str() {
        "Cut" if i.system => Some("text.cut"),
        "Paste" if i.system => Some("text.paste"),
        _ => None,
    })
}

/// The action of a menu item. Its type says where the item can be chosen: the
/// menu bar greys one that nothing in front of the person listens for.
fn action_of(id: &str, arg: Option<String>) -> Box<dyn Action> {
    match id {
        "app.hide" => Box::new(HideApp { others: false }),
        "app.hide_others" => Box::new(HideApp { others: true }),
        "app.quit" => Box::new(QuitApp),
        _ if APP_ITEMS.contains(&id) => Box::new(AppItem { id: id.into() }),
        _ if WINDOW_ITEMS.contains(&id) => Box::new(WindowItem { id: id.into() }),
        _ if EDIT_ITEMS.contains(&id) => Box::new(EditItem { id: id.into() }),
        _ => Box::new(RunCommand { id: id.into(), arg }),
    }
}

/// A context no element ever declares: bindings in it only label menus.
pub const MENU_ONLY_CONTEXT: &str = "FiniMenuOnly";

/// The traffic lights' origin: 14 pt buttons centred 26 pt from the top of the
/// 52 pt band (REQ-WIN-01).
pub const TRAFFIC_LIGHTS: (f32, f32) = (16.0, 15.0);
pub const TRAFFIC_LIGHT_SIZE: f32 = 14.0;

pub struct FiniGlobal {
    pub shared: SharedRef,
    pub last_menus: Option<Vec<menus::BuiltMenu>>,
    /// What `last_menus` was built from, but for the keys.
    pub menus_of: Option<(menus::model::MenuState, menus::Dynamic)>,
    /// The field of a window that is not a mail window (D273): the Edit menu
    /// is about it while that window is in front.
    pub field_of: Option<(gpui::WindowId, FieldState)>,
    pub menu_keys: Vec<(String, String)>,
    /// The last viewer window closed, as relaunch would save it: a Dock
    /// click reopens it as it was (D173).
    pub last_viewer: Option<SavedWindow>,
    /// A reopened viewer is on its way (`open_window` is asynchronous): a
    /// second reopen meanwhile opens nothing (D173).
    pub reopening: bool,
    /// Threads a notification click asked for with no viewer open: the viewer
    /// on its way shows them (REQ-TRI-42).
    pub open_when_ready: Vec<fini_triage::ThreadKey>,
}

impl Global for FiniGlobal {}

pub fn shared(cx: &App) -> SharedRef {
    cx.global::<FiniGlobal>().shared.clone()
}

/// Install the global, the keystroke interceptor and the menus.
pub fn init(cx: &mut App, shared: SharedRef) {
    crate::icons::register_fonts(cx);
    // Held, queued and overdue sends are ticked by the app, not by drawing (D168).
    crate::views::compose::start_ticker(cx, &shared);
    cx.set_global(FiniGlobal { shared, last_menus: None, menus_of: None, field_of: None, menu_keys: vec![], last_viewer: None, reopening: false, open_when_ready: vec![] });
    cx.on_action(|a: &HideApp, cx| if a.others { cx.hide_other_apps() } else { cx.hide() });
    // Not from inside the window that had the key.
    cx.on_action(|_: &QuitApp, cx| {
        cx.defer(|cx| {
            crate::compose::quit::ask(cx);
        });
    });
    cx.on_action(|a: &AppItem, cx| {
        let id = a.id.clone();
        cx.defer(move |cx| app_item(cx, &id));
    });
    cx.intercept_keystrokes(|ev, window, cx| {
        let Some(Some(view)) = window.root::<MainView>() else { return };
        if keys_go_on(&view, &ev.keystroke, cx) || view.update(cx, |v, cx| press(v, &ev.keystroke, window, cx)) {
            cx.stop_propagation();
        }
    })
    .detach();
}

/// A key press in a window. Whether it was for something.
fn press(v: &mut MainView, key: &gpui::Keystroke, window: &mut Window, cx: &mut gpui::Context<MainView>) -> bool {
    let stroke = Stroke::from_gpui(key);
    // An open context menu takes the keys first (D150).
    let menu_key = v.model.row_menu.is_some() && !stroke.cmd && !stroke.alt && !stroke.ctrl;
    // Then a question on screen: nothing goes past it.
    if !menu_key {
        if is_paste(&stroke) && question::asked(&v.model).is_some_and(|q| q.typing) {
            paste(v, &stroke, cx);
            v.after_change(window, cx);
            return true;
        }
        if v.question_key(&stroke, window, cx).is_some() {
            return true;
        }
    }
    let h = (menu_key && v.model.row_menu_key(&stroke.key)) || paste(v, &stroke, cx) || raw_copy(v, &stroke, cx) || reader_keys(v, &stroke, cx) || v.model.key(stroke, Instant::now());
    reader_keys_end(v, key);
    v.after_change(window, cx);
    h
}

/// The reply that was typed in this window goes on in one of its own (D205),
/// which opens a moment later. What is typed until it has the keyboard is
/// text for it, never a command here.
pub enum ReplyKeys {
    Held(Vec<gpui::Keystroke>),
    To(WindowHandle<MainView>),
}

/// Whether a key press in `view` was for the reply that left it.
fn keys_go_on(view: &gpui::Entity<MainView>, key: &gpui::Keystroke, cx: &mut App) -> bool {
    let to = match view.update(cx, |v, _| match v.reply_keys.as_mut()? {
        ReplyKeys::Held(keys) => {
            keys.push(key.clone());
            Some(None)
        }
        ReplyKeys::To(w) => Some(Some(*w)),
    }) {
        None => return false,
        Some(None) => return true,
        Some(Some(w)) => w,
    };
    let there = to.update(cx, |v, window, cx| press(v, key, window, cx)).is_ok();
    if !there {
        view.update(cx, |v, _| v.reply_keys = None);
    }
    there
}

/// Open the window of a reply whose conversation is gone.
fn open_reply(cx: &mut App, draft: Draft, me: gpui::AnyWindowHandle, from: gpui::WeakEntity<MainView>, keys: bool) {
    let opened = opening_as(cx, move |s| WindowModel::compose_window(s, draft), Some(me), keys);
    cx.spawn(async move |cx| -> gpui::Result<()> {
        let w = opened.await;
        cx.update(|cx| {
            let held = from.update(cx, |v, _| std::mem::replace(&mut v.reply_keys, w.as_ref().ok().filter(|_| keys).map(|w| ReplyKeys::To(*w)))).ok().flatten();
            let w = w?;
            if keys {
                w.update(cx, |v, window, cx| {
                    window.activate_window();
                    if let Some(ReplyKeys::Held(held)) = held {
                        held.iter().for_each(|k| {
                            press(v, k, window, cx);
                        });
                    }
                })?;
            }
            Ok(())
        })
    })
    .detach_and_log_err(cx);
}

/// ⌘C over the raw source view copies the tab showing (window-metadata-and-raw-source).
fn raw_copy(v: &mut MainView, s: &Stroke, cx: &mut gpui::Context<MainView>) -> bool {
    if s.key != "c" || !s.cmd || s.shift || s.alt || s.ctrl {
        return false;
    }
    if crate::keymap::Contexts::get().in_text(&v.model.context()) {
        return false;
    }
    for a in &v.model.areas {
        let Some(r) = a.as_any().and_then(|x| x.downcast_ref::<crate::reader::ReaderArea>()) else { continue };
        let text = r.state.borrow().raw.as_ref().map(|raw| raw.copy_text());
        if let Some(text) = text {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            return true;
        }
    }
    false
}

/// ⌘C copies the text selected in the reader and ⌘A selects the message being
/// read (REQ-RDR-37): when the last press was on a message body, whatever has
/// key focus, or the reading pane has it. Otherwise they stay with the list
/// and the text fields.
fn reader_keys(v: &mut MainView, s: &Stroke, cx: &mut gpui::Context<MainView>) -> bool {
    s.cmd && !s.shift && !s.alt && !s.ctrl && matches!(s.key.as_str(), "c" | "a") && reader_text(v, s.key == "a", cx)
}

/// Select the message being read (`all`), or copy what is selected in it, if
/// that is the reader's to do now. False leaves it to the list or the field.
pub fn reader_text(v: &mut MainView, all: bool, cx: &mut gpui::Context<MainView>) -> bool {
    let ctx = v.model.context();
    for a in &v.model.areas {
        let Some(r) = a.as_any().and_then(|x| x.downcast_ref::<crate::reader::ReaderArea>()) else { continue };
        if all {
            let ours = r.state.borrow().keys || ctx == "Reader";
            if ours && r.text_showing(&v.model) {
                r.state.borrow_mut().select_message();
                cx.notify();
                return true;
            }
        } else if let Some(text) = r.text_to_copy(&v.model) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            return true;
        }
    }
    false
}

/// Typing in a text field takes ⌘C and ⌘A back from the reader.
fn reader_keys_end(v: &MainView, k: &gpui::Keystroke) {
    let ours = k.modifiers.platform && matches!(k.key.as_str(), "c" | "a");
    if ours || !crate::keymap::Contexts::get().in_text(&v.model.context()) {
        return;
    }
    for a in &v.model.areas {
        if let Some(r) = a.as_any().and_then(|x| x.downcast_ref::<crate::reader::ReaderArea>()) {
            r.state.borrow_mut().keys = false;
        }
    }
}

fn is_paste(s: &Stroke) -> bool {
    s.key == "v" && (s.cmd || s.ctrl) && !s.shift && !s.alt
}

/// ⌘V in a text field: an image on the pasteboard becomes an inline part of
/// the composer (REQ-CMP-22); text is typed into the field.
fn paste(v: &mut MainView, s: &Stroke, cx: &mut gpui::Context<MainView>) -> bool {
    is_paste(s) && paste_here(v, cx)
}

/// Paste into the field that has the cursor, or the one of the question on
/// screen. False: there is none, or nothing to paste.
pub fn paste_here(v: &mut MainView, cx: &mut gpui::Context<MainView>) -> bool {
    let ctx = v.model.context();
    let field = crate::keymap::Contexts::get().in_text(&ctx) || ctx == "Overlay";
    if !field || question::asked(&v.model).is_some_and(|q| !q.typing) {
        return false;
    }
    let Some(item) = cx.read_from_clipboard() else { return false };
    for e in item.entries() {
        match e {
            gpui::ClipboardEntry::Image(img) if ctx == "ComposeText" => {
                return crate::compose::paste_image(&mut v.model, img.format.mime_type(), img.bytes.clone()).is_some();
            }
            gpui::ClipboardEntry::String(t) => {
                v.model.edit(Some(t.text()));
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Options for a window of `kind` (REQ-WIN-01, REQ-WIN-07, REQ-WIN-11).
pub fn window_options(kind: WindowKind, bounds: Bounds<gpui::Pixels>) -> WindowOptions {
    let (mw, mh) = kind.min_size();
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Fini".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(TRAFFIC_LIGHTS.0), px(TRAFFIC_LIGHTS.1))),
        }),
        window_min_size: Some(size(px(mw), px(mh))),
        // Native window tabbing off: no tab bar, no Merge All Windows.
        tabbing_identifier: None,
        ..Default::default()
    }
}

/// Where a compose window opens: over the window it was opened from,
/// centred across it and near its top, each further compose window open
/// stepping down and right so none hides another (Apple Mail's cascade).
pub fn compose_frame(over: Bounds<gpui::Pixels>, w: f32, h: f32, open: usize) -> Bounds<gpui::Pixels> {
    const STEP: f32 = 24.0;
    let n = (open % 8) as f32;
    let (ox, oy, ow) = (f32::from(over.origin.x), f32::from(over.origin.y), f32::from(over.size.width));
    let x = ox + ((ow - w) / 2.0).max(0.0) + n * STEP;
    let y = oy + 48.0 + n * STEP;
    Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
}

/// The compose windows open now.
fn compose_windows(cx: &mut App) -> usize {
    cx.windows()
        .into_iter()
        .filter_map(|w| w.downcast::<MainView>())
        .filter(|h| h.read(cx).is_ok_and(|v| v.model.kind == WindowKind::Compose))
        .count()
}

thread_local! {
    static PLACED: std::cell::RefCell<Vec<(WindowKind, Bounds<gpui::Pixels>, Option<gpui::DisplayId>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Where each window `open` placed went, oldest first: its kind, bounds and
/// the display they are on (None: the primary display). GPUI's test
/// platform puts every window on its first display, so the tests read the
/// placement Fini asked for here.
pub fn placements() -> Vec<(WindowKind, Bounds<gpui::Pixels>, Option<gpui::DisplayId>)> {
    PLACED.with(|p| p.borrow().clone())
}

pub fn open(cx: &mut App, model: impl FnOnce(SharedRef) -> WindowModel + 'static, origin: Option<gpui::AnyWindowHandle>) {
    opening(cx, model, origin).detach_and_log_err(cx);
}

/// [`open`], for who needs the window.
pub fn opening(cx: &mut App, model: impl FnOnce(SharedRef) -> WindowModel + 'static, origin: Option<gpui::AnyWindowHandle>) -> gpui::Task<gpui::Result<WindowHandle<MainView>>> {
    opening_as(cx, model, origin, true)
}

/// [`opening`]; the window takes the keyboard if `keys`.
fn opening_as(cx: &mut App, model: impl FnOnce(SharedRef) -> WindowModel + 'static, origin: Option<gpui::AnyWindowHandle>, keys: bool) -> gpui::Task<gpui::Result<WindowHandle<MainView>>> {
    let shared = shared(cx);
    let m = model(shared);
    let (w, h) = m.kind.default_size();
    // The origin window as it is now: its bounds, which are relative to the
    // display it is on, and that display. Without the display macOS puts
    // the new window on the primary one at the same relative position.
    let over = origin.and_then(|o| o.update(cx, |_, window, cx| (window.bounds(), window.display(cx).map(|d| d.id()))).ok());
    let (bounds, display) = match over {
        Some((b, d)) if m.kind == WindowKind::Compose => {
            let n = compose_windows(cx);
            (compose_frame(b, w, h, n), d)
        }
        Some((_, d)) => (Bounds::centered(d, size(px(w), px(h)), cx), d),
        None => (Bounds::centered(None, size(px(w), px(h)), cx), None),
    };
    let mut opts = window_options(m.kind, bounds);
    opts.display_id = display;
    opts.focus = keys;
    let viewer = m.kind == WindowKind::Viewer;
    PLACED.with(|p| p.borrow_mut().push((m.kind, bounds, opts.display_id)));
    cx.open_window(opts, move |window, cx| {
        if viewer {
            log_opened(window, "New Viewer Window");
        }
        cx.new(|cx| MainView::new(m, origin, window, cx))
    })
}

/// Carry out what a window asked for.
pub fn handle_requests(view: &mut MainView, window: &mut Window, cx: &mut gpui::Context<MainView>) {
    let reqs = std::mem::take(&mut view.model.requests);
    let me = window.window_handle();
    for r in reqs {
        if matches!(r, Request::Close) {
            hand_over_toast(view, me, cx);
        }
        match r {
            Request::OpenCompose(d) => {
                let d: Draft = *d;
                cx.defer(move |cx| open(cx, move |s| WindowModel::compose_window(s, d), Some(me)));
            }
            Request::ReplyAlone { draft, typing } => {
                let d: Draft = *draft;
                // Not from another window of Fini either.
                let keys = typing && cx.active_window().is_none_or(|w| w == me);
                view.reply_keys = keys.then(|| ReplyKeys::Held(vec![]));
                let from = cx.entity().downgrade();
                cx.defer(move |cx| open_reply(cx, d, me, from, keys));
            }
            Request::OpenViewer => cx.defer(move |cx| new_viewer(cx, Some(me))),
            Request::OpenThread(t) => cx.defer(move |cx| open(cx, move |s| WindowModel::thread_window(s, t), Some(me))),
            Request::Close if view.platform_closing => {}
            Request::Close => {
                if view.model.kind == WindowKind::Viewer {
                    view.close_reason = Some("Close Window command");
                    remember_viewer(cx, &view.model, window);
                }
                window.remove_window()
            }
            Request::FocusOrigin => {
                if let Some(o) = view.origin {
                    cx.defer(move |cx| {
                        let _ = o.update(cx, |_, w, _| w.activate_window());
                    });
                }
            }
            Request::ToggleFullScreen => window.toggle_fullscreen(),
            Request::Copy(text) => cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)),
            Request::Minimize => window.minimize_window(),
            Request::Hide => cx.hide(),
            Request::HideOthers => cx.hide_other_apps(),
            Request::Quit => cx.defer(|cx| {
                crate::compose::quit::quit(cx);
            }),
            // OAuth runs through fini-sync's AccountSync::reauthenticate once
            // sync is wired in; the request is recorded on the provider meanwhile.
            Request::Settings => cx.defer(|cx| crate::views::settings::open(cx)),
            Request::AddAccount => cx.defer(|cx| crate::views::settings::open_add_account(cx)),
            Request::OpenUrl(u) => cx.open_url(&u),
            Request::CloseAll => cx.defer(close_all),
            Request::MinimizeAll => cx.defer(|cx| minimise_all(cx, |w| w.minimize_window())),
            Request::PastePlain => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| plain_text(&c)) {
                    view.model.edit(Some(&t));
                }
            }
            Request::Accounts => cx.defer(|cx| crate::views::settings::open_accounts(cx)),
            Request::RemoveAccount { account, address } => {
                let shared = view.model.shared.clone();
                let s2 = shared.clone();
                let r = crate::accounts::remove_everywhere(cx, &shared, &account, move |r, cx| notice(cx, &s2, crate::accounts::removal_line(&address, &r)));
                match r {
                    Ok(()) => view.model.filter.retain(|a| a != &account),
                    Err(e) => notice(cx, &shared, e),
                }
            }
            Request::SyncActivity => cx.defer(move |cx| crate::views::activity::open(cx, Some(me))),
            Request::CheckForUpdates => cx.defer(move |cx| crate::update::check_now(cx, me)),
            Request::MakeDefaultMail => cx.defer(crate::platform::default_mail::make),
            Request::About => about(window, cx),
            Request::OAuth(_) | Request::AgentActivity => {}
        }
    }
}

fn about(window: &mut Window, cx: &mut App) {
    let _ = window.prompt(gpui::PromptLevel::Info, &about_title(), Some(&about_detail()), &["OK"], cx);
}

fn new_viewer(cx: &mut App, origin: Option<AnyWindowHandle>) {
    open(cx, |s| WindowModel::new(s, WindowKind::Viewer), origin);
}

/// Do one of [`APP_ITEMS`] with no mail window in front: from Settings, from
/// Sync Activity, from the Dock, or with no window open.
pub fn app_item(cx: &mut App, id: &str) {
    let shared = shared(cx);
    let front = cx.active_window();
    match id {
        "fini.compose" => match crate::compose::new_message(&shared) {
            Some(d) => open_compose(cx, d, front),
            // Its accounts are not known: the banner says why (D257).
            None if shared.borrow().settings.unopened => show_main(cx, "New Message, and the settings can't be opened"),
            None => crate::views::settings::open_add_account(cx),
        },
        "fini.window.new_viewer" => new_viewer(cx, front),
        "fini.settings" => crate::views::settings::open(cx),
        "fini.settings.accounts" => crate::views::settings::open_accounts(cx),
        "fini.account.add" => crate::views::settings::open_add_account(cx),
        "fini.make_default_mail_app" => crate::platform::default_mail::make(cx),
        "fini.check_updates" => in_a_window(cx, "it checks for updates", |h, cx| crate::update::check_now(cx, h)),
        "fini.about" => in_a_window(cx, "About Fini", |h, cx| {
            let _ = h.update(cx, |_, window, cx| about(window, cx));
        }),
        "fini.window.sync_activity" | "fini.sync_status" => crate::views::activity::open(cx, front),
        "fini.sync_now" => crate::views::main::model::sync_now(),
        "fini.toggle_offline" => crate::compose::toggle_offline(&shared),
        "agents.toggle_pause" => crate::views::main::model::toggle_agents(&shared),
        _ => tracing::error!(id, "an app item that the app does not do"),
    }
    // These open nothing; the others come to the front, also from the Dock.
    if matches!(id, "fini.sync_now" | "fini.toggle_offline" | "agents.toggle_pause") {
        cx.refresh_windows();
    } else {
        cx.activate(true);
    }
    menus_follow(cx);
}

/// Do one of [`WINDOW_ITEMS`] in a window that is not a mail window.
pub fn window_item(id: &str, window: &mut Window, cx: &mut App) {
    match id {
        "window.close" => window.remove_window(),
        "window.minimize" => window.minimize_window(),
        "window.minimize_all" => cx.defer(|cx| minimise_all(cx, |w| w.minimize_window())),
        "window.close_all" => cx.defer(close_all),
        _ => tracing::error!(id, "a window item that the window does not do"),
    }
}

/// A new compose window with `draft`, in front and with the keyboard.
pub fn open_compose(cx: &mut App, draft: Draft, origin: Option<AnyWindowHandle>) {
    let opening = opening(cx, move |s| WindowModel::compose_window(s, draft), origin);
    cx.spawn(async move |cx| match opening.await {
        Ok(w) => cx.update(|cx| {
            let _ = w.update(cx, |_, window, _| window.activate_window());
            cx.activate(true);
        }),
        Err(e) => tracing::warn!(error = %e, "compose: no window"),
    })
    .detach();
}

/// Run `f` with the window in front, or else with the main window, which comes
/// to the front: the others may all be in the Dock.
fn in_a_window(cx: &mut App, why: &'static str, f: impl FnOnce(AnyWindowHandle, &mut App) + 'static) {
    match cx.active_window() {
        Some(h) => f(h, cx),
        None => in_main(cx, why, |h, cx| f(h.into(), cx)),
    }
}

/// Run `f` with the main window in front, which opens if there is none.
pub fn in_main(cx: &mut App, why: &'static str, f: impl FnOnce(WindowHandle<MainView>, &mut App) + 'static) {
    if let Some(h) = viewer_windows(cx).first().copied() {
        bring_forward(cx, h, why);
        return f(h, cx);
    }
    show_main(cx, why);
    cx.spawn(async move |cx| {
        while cx.update(|cx| main_is_opening(cx)) {
            cx.background_executor().timer(std::time::Duration::from_millis(25)).await;
        }
        cx.update(|cx| {
            if let Some(h) = viewer_windows(cx).first().copied() {
                f(h, cx);
            }
        });
    })
    .detach();
}

/// The clipboard's text alone.
pub fn plain_text(c: &gpui::ClipboardItem) -> Option<String> {
    c.entries().iter().find_map(|e| match e {
        gpui::ClipboardEntry::String(t) => Some(t.text().clone()),
        _ => None,
    })
}

/// Window › Minimize All: `minimise` for every open window, Settings and Sync
/// Activity too (GPUI's test window cannot be minimised).
pub fn minimise_all(cx: &mut App, minimise: impl Fn(&mut Window)) {
    for w in cx.windows() {
        let _ = w.update(cx, |_, window, _| minimise(window));
    }
}

/// Window › Close All: each mail window closes as ⌘W closes it, so a draft is
/// saved first, the front one last, so that it is the one a Dock click opens again.
fn close_all(cx: &mut App) {
    let front = cx.window_stack();
    for w in front_first(front, cx.windows()).into_iter().rev() {
        let Some(h) = w.downcast::<MainView>() else {
            let _ = w.update(cx, |_, window, _| window.remove_window());
            continue;
        };
        // An open palette, picker or card takes a close of its own.
        for _ in 0..CLOSES {
            if h.update(cx, |v, window, cx| v.run("window.close", None, window, cx)).is_err() {
                break;
            }
        }
    }
}

/// The most that ⌘W closes in one window before the window itself.
const CLOSES: usize = 5;

/// A thread or compose window closing with its action (Done, Send, Discard)
/// leaves its toast to the window it came from, or else to a main window. A
/// countdown goes to every main window: each of them carries it.
fn hand_over_toast(view: &mut MainView, me: AnyWindowHandle, cx: &mut App) {
    if view.model.kind == WindowKind::Viewer {
        return;
    }
    if let Some(key) = view.model.awaits_toast.take() {
        // Its countdown is still to come, and replaces what is shown.
        view.model.toast = None;
        cx.defer(move |cx| {
            for w in cx.windows().into_iter().filter(|w| *w != me).filter_map(|w| w.downcast::<MainView>()) {
                let _ = w.update(cx, |v, _, _| {
                    if v.model.kind == WindowKind::Viewer {
                        v.model.awaits_toast = Some(key.clone());
                    }
                });
            }
        });
        return;
    }
    let Some(toast) = view.model.toast.take() else { return };
    let origin = view.origin;
    cx.defer(move |cx| {
        let open: Vec<_> = cx.windows().into_iter().filter(|w| *w != me).filter_map(|w| Some((w, w.downcast::<MainView>()?))).collect();
        let kind = |w: &gpui::WindowHandle<MainView>, cx: &App| w.read(cx).ok().map(|v| v.model.kind);
        let mut to: Vec<_> = open.iter().filter(|(_, w)| kind(w, cx) == Some(WindowKind::Viewer)).map(|(_, w)| *w).collect();
        if toast.send_key().is_none() {
            let from = open.iter().find(|(w, h)| Some(*w) == origin && kind(h, cx) != Some(WindowKind::Compose)).map(|(_, h)| *h);
            to = from.or(to.first().copied()).into_iter().collect();
        }
        for w in to {
            let _ = w.update(cx, |v, _, cx| {
                v.model.toast = Some(toast.clone());
                cx.notify();
            });
        }
    });
}

/// Say `line` in the main windows' banner until it is clicked. With sync
/// running, triage holds the notices and each mirror copies them out.
fn notice(cx: &mut App, shared: &SharedRef, line: String) {
    crate::views::main::model::notice(shared, line);
    cx.refresh_windows();
}

/// "Fini 0.1.3": the About alert's title, from the version Cargo built.
pub fn about_title() -> String {
    format!("Fini {}", env!("CARGO_PKG_VERSION"))
}

/// The About alert's detail line: the update channel this build checks, if any.
pub fn about_detail() -> String {
    match fini_platform::update::channel() {
        Some(c) => format!("Version {} ({c} channel). Deverge.", env!("CARGO_PKG_VERSION")),
        None => format!("Version {} (development build, no updates). Deverge.", env!("CARGO_PKG_VERSION")),
    }
}

fn gpui_item(i: &BuiltItem) -> MenuItem {
    let Some(id) = item_id(i).map(str::to_string) else { return MenuItem::separator() };
    let arg = i.arg.clone();
    let title = i.display_title();
    let item = if i.enabled {
        MenuItem::Action { name: title.into(), action: action_of(&id, arg), os_action: None, checked: false, disabled: false }
    } else {
        MenuItem::action(title, DisabledCommand { id, arg }).disabled(true)
    };
    item.checked(i.checked)
}

fn gpui_nodes(nodes: &[Node]) -> Vec<MenuItem> {
    nodes
        .iter()
        .filter_map(|n| match n {
            Node::Separator => Some(MenuItem::separator()),
            Node::Item(i) if item_id(i).is_none() => None,
            Node::Item(i) => Some(gpui_item(i)),
            Node::Submenu { title, items } if title == "Services" => Some(MenuItem::os_submenu(title.clone(), SystemMenuType::Services)),
            Node::Submenu { title, items } => Some(MenuItem::submenu(Menu::new(title.clone()).items(gpui_nodes(items)))),
        })
        .collect()
}

/// Register menu-only key bindings for every modifier shortcut, so menu items
/// show the live keymap's key equivalents (REQ-MNU-02, REQ-MNU-05).
fn sync_menu_keys(cx: &mut App, keymap: &Keymap, built: &[menus::BuiltMenu]) {
    let mut keys: Vec<(String, String, Option<String>)> = Vec::new();
    for m in built {
        for i in m.flat() {
            if let (Some(k), Some(c)) = (&i.key_equivalent, item_id(i)) {
                keys.push((k.first().gpui_source(), c.to_string(), i.arg.clone()));
            }
        }
    }
    let sig: Vec<(String, String)> = keys.iter().map(|(k, c, a)| (k.clone(), format!("{c}:{a:?}"))).collect();
    if cx.global::<FiniGlobal>().menu_keys == sig {
        return;
    }
    let _ = keymap;
    cx.clear_key_bindings();
    let menu_only = gpui::KeyBindingContextPredicate::parse(MENU_ONLY_CONTEXT).ok().map(std::rc::Rc::new);
    let bindings: Vec<KeyBinding> = keys
        .into_iter()
        .filter_map(|(k, id, arg)| {
            let b = KeyBinding::load(&k, action_of(&id, arg), menu_only.clone(), false, None, cx);
            b.inspect_err(|e| tracing::warn!(key = k, error = %e, "menu: a key that cannot be shown")).ok()
        })
        .collect();
    cx.bind_keys(bindings);
    cx.global_mut::<FiniGlobal>().menu_keys = sig;
}

/// Rebuild the menu bar and Dock menu from a window's state, if changed.
pub fn refresh_menus(cx: &mut App, model: &WindowModel) {
    model.shared.borrow_mut().windows_open = cx.windows().len();
    let (state, dynamic) = (model.menu_state(), model.dynamic());
    let (state, dynamic) = match model.field_undo() {
        Some((undo, redo)) => FieldState { editable: state.editable_focus, selected: state.text_selection, undo, redo }.in_menus(state, dynamic),
        None => (state, dynamic),
    };
    put_menus(cx, state, dynamic);
}

fn put_menus(cx: &mut App, state: menus::model::MenuState, dynamic: menus::Dynamic) {
    let shared = shared(cx);
    let front = cx.active_window().map(|w| w.window_id());
    let field = cx.global::<FiniGlobal>().field_of.filter(|(w, _)| Some(*w) == front);
    let built = {
        let s = shared.borrow();
        match field {
            Some((_, f)) => {
                let (state, dynamic) = f.in_menus(state.clone(), dynamic.clone());
                menus::build(&state, &dynamic, &s.keymap)
            }
            None => menus::build(&state, &dynamic, &s.keymap),
        }
    };
    if cx.global::<FiniGlobal>().last_menus.as_ref() == Some(&built) {
        cx.global_mut::<FiniGlobal>().menus_of = Some((state, dynamic));
        return;
    }
    {
        let s = shared.borrow();
        sync_menu_keys(cx, &s.keymap, &built);
    }
    let gm: Vec<Menu> = built.iter().map(|m| Menu::new(m.title.clone()).items(gpui_nodes(&m.items))).collect();
    cx.set_menus(gm);
    let dock: Vec<MenuItem> = menus::dock(&state, &dynamic).iter().map(gpui_item).collect();
    cx.set_dock_menu(dock);
    let g = cx.global_mut::<FiniGlobal>();
    g.last_menus = Some(built);
    g.menus_of = Some((state, dynamic));
}

/// Keep what the menus say of the accounts, the windows and the connection right
/// while no mail window is there to draw it. Whether one of these has changed.
pub fn menus_follow(cx: &mut App) -> bool {
    let Some((mut state, mut dynamic)) = cx.try_global::<FiniGlobal>().and_then(|g| g.menus_of.clone()) else { return false };
    let facts = |s: &menus::model::MenuState, d: &menus::Dynamic| (s.accounts, s.windows_open, s.online, s.default_mailto, d.offline, d.agents_paused);
    let was = facts(&state, &dynamic);
    let windows = cx.windows().len();
    {
        let shared = shared(cx);
        let s = shared.borrow();
        state.accounts = s.mailbox.accounts.len();
        state.windows_open = windows;
        state.online = !s.mailbox.unreachable();
        state.default_mailto = s.is_default_mail();
        dynamic.offline = s.mailbox.offline_by_choice;
        dynamic.agents_paused = s.mailbox.agents_paused;
    }
    let changed = was != facts(&state, &dynamic);
    if changed {
        put_menus(cx, state, dynamic);
    }
    changed
}

/// The field of a window that is not a mail window, for the Edit menu.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct FieldState {
    pub editable: bool,
    pub selected: bool,
    pub undo: bool,
    pub redo: bool,
}

impl FieldState {
    /// The menus' state with the Edit menu's items about this field.
    fn in_menus(self, mut state: menus::model::MenuState, mut dynamic: menus::Dynamic) -> (menus::model::MenuState, menus::Dynamic) {
        state.editable_focus = self.editable;
        state.text_selection = self.selected;
        (state.undo, state.text_undo, state.redo) = (false, self.undo, self.redo);
        (dynamic.undo_title, dynamic.redo_title) = ("Undo".into(), "Redo".into());
        (state, dynamic)
    }
}

/// The field of `window` changed, or the window came to the front.
pub fn field_in_front(cx: &mut App, window: gpui::WindowId, f: FieldState) {
    let Some(g) = cx.has_global::<FiniGlobal>().then(|| cx.global_mut::<FiniGlobal>()) else { return };
    g.field_of = Some((window, f));
    if let Some((state, dynamic)) = g.menus_of.clone() {
        put_menus(cx, state, dynamic);
    }
}

/// The shortcuts changed: the menu bar has the new ones at once, whichever
/// window is in front, and with none open (REQ-MNU-05).
pub fn use_keymap(cx: &mut App, keymap: Keymap, issues: Vec<crate::keymap::user::KeymapIssue>) {
    let shared = shared(cx);
    {
        let mut s = shared.borrow_mut();
        s.keymap = keymap;
        s.keymap_issues = issues;
    }
    let g = cx.global_mut::<FiniGlobal>();
    g.last_menus = None;
    if let Some((state, dynamic)) = g.menus_of.take() {
        put_menus(cx, state, dynamic);
    }
    cx.refresh_windows();
}

/// Fini came to the front: the default mail app may have changed meanwhile.
pub fn default_mail_again(cx: &mut App) {
    cx.defer(crate::platform::default_mail::look);
}

/// Open a window at its saved frame. `why` is what the log says opened it, if
/// it is a main window.
pub fn open_main(cx: &mut App, model: WindowModel, why: &'static str) -> gpui::Task<gpui::Result<WindowHandle<MainView>>> {
    let (w, h) = model.kind.default_size();
    let mut bounds = Bounds::centered(None, size(px(w), px(h)), cx);
    if let Some(f) = model.frame {
        // A frame less than half on a connected screen moves to the main one.
        let screens: Vec<Frame> = cx.displays().iter().map(|d| to_frame(d.bounds())).collect();
        let main = cx.primary_display().map(|d| to_frame(d.bounds())).unwrap_or(Frame { x: 0.0, y: 0.0, w: 1440.0, h: 900.0 });
        let r = f.rescue(&screens, main, model.kind);
        bounds = Bounds::new(point(px(r.x), px(r.y)), size(px(r.w), px(r.h)));
    }
    let opts = window_options(model.kind, bounds);
    cx.open_window(opts, move |window, cx| {
        // Relaunch opens saved thread and compose windows here too.
        if model.kind == WindowKind::Viewer {
            log_opened(window, why);
        }
        let view = cx.new(|cx| MainView::new(model, None, window, cx));
        // The menu bar is built from a window's state. Build it as the window opens,
        // not on the first change: 0.1.2 showed an empty menu bar until a click.
        let v = view.clone();
        cx.defer(move |cx| v.update(cx, |v, cx| refresh_menus(cx, &v.model)));
        view
    })
}

fn to_frame(b: Bounds<gpui::Pixels>) -> Frame {
    Frame { x: f32::from(b.origin.x), y: f32::from(b.origin.y), w: f32::from(b.size.width), h: f32::from(b.size.height) }
}

/// The windows of the last quit, or one viewer (REQ-WIN-20). If the last
/// start ended before its first conversation was drawn, with nothing selected.
pub fn open_windows(cx: &mut App, shared: &SharedRef, dir: &std::path::Path) {
    let (mut saved, nothing_open) = crate::state::session::at_launch(dir);
    let on_disk = saved.clone();
    if nothing_open {
        tracing::warn!("the last start ended while opening a conversation: starting with none open");
    } else {
        crate::reader::shared().borrow_mut().opening = Some(dir.into());
    }
    // Drafts that were open or not saved at the last quit: each in the window
    // it had, a reply in one of its own (REQ-CMP-56). One the file had and
    // has no more went on in Gmail: its window would start a second draft.
    let mut kept = crate::compose::kept_hosts(shared);
    let read = crate::compose::engine(shared).borrow().kept_read;
    let set_aside = crate::compose::keeps_drafts(shared);
    let mut models: Vec<_> = saved
        .windows
        .iter_mut()
        .filter_map(|w| {
            let mut m = WindowModel::restore(shared.clone(), w);
            if let Some(key) = w.kept.as_ref().filter(|_| w.kind == WindowKind::Compose) {
                let words = w.draft_body.take();
                match kept.iter().position(|(k, _)| k == key) {
                    Some(i) => m.compose.as_mut()?.draft = kept.remove(i).1,
                    None if read || words.is_none() => return None,
                    // Nowhere else: the next start has them from here too. The
                    // name goes if no kept draft will have it again.
                    None => (w.draft_body, w.kept) = (words, w.kept.take().filter(|_| !set_aside)),
                }
            } else if w.kind != WindowKind::Compose {
                w.draft_body = None;
            }
            Some((m, "launch, as at the last quit"))
        })
        .collect();
    // The kept drafts have the words of the others: they go from this file now,
    // not at the next quit (D264).
    if saved != on_disk {
        if let Err(e) = saved.save(dir) {
            tracing::warn!(kind = ?e.kind(), "windows: drafts' words stay in the file until the next quit");
        }
    }
    if models.is_empty() {
        models.push((WindowModel::new(shared.clone(), WindowKind::Viewer), "launch"));
    }
    let mut opening = vec![];
    for (mut m, why) in models {
        m.nothing_open = nothing_open;
        opening.push(open_main(cx, m, why));
    }
    cx.spawn(async move |cx| {
        futures::future::join_all(opening).await;
        cx.update(crate::launch::links::ready);
    })
    .detach();
    for (_, d) in kept {
        open(cx, move |s| WindowModel::compose_window(s, d), None);
    }
}

/// Save every open window for relaunch (REQ-WIN-20). With none open, the
/// last viewer closed is saved, so the next launch opens it where it was.
pub fn save_session(cx: &mut App) {
    let mut session = Session::default();
    for w in cx.windows() {
        if let Some(h) = w.downcast::<MainView>() {
            let _ = h.update(cx, |v, window, _| session.windows.push(v.model.saved(to_frame(window.bounds()))));
        }
    }
    if session.windows.is_empty() {
        if let Some(last) = cx.try_global::<FiniGlobal>().and_then(|g| g.last_viewer.clone()) {
            session.windows.push(last);
        }
    }
    let dir = crate::settings::support_dir();
    if let Err(e) = session.save(&dir) {
        tracing::warn!(kind = ?e.kind(), "windows: the file could not be written");
    }
    crate::state::session::opened(&dir);
}

/// A viewer window is closing: keep what reopening it needs (D173).
pub fn remember_viewer(cx: &mut App, model: &WindowModel, window: &Window) {
    let saved = model.saved(frame_of(window));
    if cx.has_global::<FiniGlobal>() {
        cx.global_mut::<FiniGlobal>().last_viewer = Some(saved);
    }
}

/// A window's frame as the session saves it.
pub fn frame_of(window: &Window) -> Frame {
    to_frame(window.bounds())
}

/// The number the log gives a window, the same in each of its lines.
pub fn log_id(window: &Window) -> u64 {
    window.window_handle().window_id().as_u64()
}

fn log_opened(window: &Window, why: &'static str) {
    tracing::info!(window = log_id(window), reason = why, "main window: opened");
}

/// `front` (the windows in the platform's front-to-back order), then any of
/// `all` it leaves out: macOS promises an order only for windows on screen,
/// and a minimised viewer missing from it must not look closed.
pub fn front_first(front: Option<Vec<AnyWindowHandle>>, all: Vec<AnyWindowHandle>) -> Vec<AnyWindowHandle> {
    let mut out = front.unwrap_or_default();
    for w in all {
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// The open viewer (main) windows, frontmost first where the platform
/// knows the order; minimised ones included.
pub fn viewer_windows(cx: &mut App) -> Vec<WindowHandle<MainView>> {
    front_first(cx.window_stack(), cx.windows())
        .into_iter()
        .filter_map(|w| w.downcast::<MainView>())
        .filter(|h| h.read(cx).is_ok_and(|v| v.model.kind == WindowKind::Viewer))
        .collect()
}

/// A Dock click with no window showing (REQ-WIN-26, D173).
pub fn reopen_main(cx: &mut App) {
    let viewers = viewer_windows(cx).len();
    tracing::info!(viewers, "Dock click with no window showing");
    show_main(cx, "Dock click");
}

/// Bring the frontmost viewer back if one is open, minimised or not, or
/// reopen one. It reopens the last viewer closed, at its frame, with its
/// view, account filter and selection, on the running hub: sync, the send
/// ticker and the update check never stopped, so nothing starts twice and
/// nobody is asked to sign in again. `why` goes to the log.
pub fn show_main(cx: &mut App, why: &'static str) {
    if let Some(h) = viewer_windows(cx).into_iter().next() {
        bring_forward(cx, h, why);
        return;
    }
    let Some(g) = cx.try_global::<FiniGlobal>() else { return };
    if g.reopening {
        return;
    }
    let shared = g.shared.clone();
    let model = match &g.last_viewer {
        Some(w) => WindowModel::restore(shared, w),
        None => WindowModel::new(shared, WindowKind::Viewer),
    };
    cx.global_mut::<FiniGlobal>().reopening = true;
    let opening = open_main(cx, model, why);
    cx.spawn(async move |cx| {
        let opened = opening.await;
        cx.update(|cx| {
            let g = cx.global_mut::<FiniGlobal>();
            g.reopening = false;
            let threads = std::mem::take(&mut g.open_when_ready);
            match opened {
                Ok(h) => {
                    let _ = h.update(cx, |_, window, _| window.activate_window());
                    crate::integration::runtime::open_threads(cx, &threads);
                }
                Err(e) => tracing::error!(reason = why, error = %e, "main window: could not be opened"),
            }
            cx.activate(true);
        });
    })
    .detach();
}

/// Bring an open window to the front, out of the Dock if it is minimised.
pub fn bring_forward(cx: &mut App, h: impl Into<AnyWindowHandle>, why: &'static str) {
    let h = h.into();
    let viewer = h.downcast::<MainView>().is_some_and(|m| m.read(cx).is_ok_and(|v| v.model.kind == WindowKind::Viewer));
    let minimised = h.update(cx, |_, window, _| {
        window.activate_window();
        let native = NativeWindow::of(window).filter(|n| n.is_minimised());
        let (window, minimised) = (log_id(window), native.is_some());
        if viewer {
            tracing::info!(window, reason = why, minimised, "main window: brought forward");
        } else {
            tracing::info!(window, reason = why, minimised, "window: brought forward");
        }
        native
    });
    if let Ok(Some(native)) = minimised {
        // Outside this update: AppKit calls back into the window as it restores.
        cx.spawn(async move |_| native.restore()).detach();
    }
    cx.activate(true);
}

/// Whether a main window is on its way ([`show_main`]).
pub fn main_is_opening(cx: &App) -> bool {
    cx.try_global::<FiniGlobal>().is_some_and(|g| g.reopening)
}

/// The Dock's Quit, and a quit that another app asks for, ask what ⌘Q asks
/// (D251). A log out, a restart and a shutdown are not asked about.
pub fn answer_quits(cx: &mut App) {
    let cx = cx.to_async();
    fini_platform::appevents::answer_quits(move || macos_asks(&cx));
}

/// Once a quit's last saves are done, the process is gone at once (D259): sync's
/// threads may still be writing to the store, which takes an end at any moment.
pub fn end_at_once(cx: &mut App) {
    cx.on_app_quit(|_| {
        // Registered now, so after every library's own: macOS calls `exit` next.
        fini_platform::contain::leave_at_exit();
        async {}
    })
    .detach();
}

/// macOS asks whether Fini may end. Should it do so while GPUI is in the middle
/// of an update, the answer is no, and Fini quits by itself once that is over.
pub fn macos_asks(cx: &AsyncApp) -> bool {
    if is_free(cx) {
        return cx.update(crate::compose::quit::may_end);
    }
    tracing::info!("quit: macOS asks during an update; Fini quits after it");
    cx.spawn(async move |cx| {
        while !is_free(cx) {
            cx.background_executor().timer(std::time::Duration::from_millis(50)).await;
        }
        cx.update(|cx| {
            crate::compose::quit::ask(cx);
        });
    })
    .detach();
    false
}

/// Whether [`AsyncApp::update`] would work now: inside another update it
/// panics. An update of a window that does not exist only says what is wrong.
fn is_free(cx: &AsyncApp) -> bool {
    let nowhere = WindowHandle::<MainView>::new(gpui::WindowId::from(u64::MAX));
    cx.clone().update_window(nowhere.into(), |_, _, _| ()).is_err_and(|e| e.to_string() == "window not found")
}

/// Hear what macOS says about the app's windows and GPUI does not pass on.
pub fn watch_app_events(cx: &mut App) {
    use futures::StreamExt;
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    fini_platform::appevents::watch(move |e| {
        let _ = tx.unbounded_send(e);
    });
    cx.spawn(async move |cx| {
        while let Some(e) = rx.next().await {
            cx.update(|cx| on_app_event(cx, e));
        }
    })
    .detach();
}

fn is_minimised(window: &Window) -> bool {
    NativeWindow::of(window).is_some_and(|n| n.is_minimised())
}

/// Whether a Dock click has to bring a viewer back, given which of the open
/// viewers are minimised: none is showing.
pub fn no_viewer_showing(minimised: &[bool]) -> bool {
    minimised.iter().all(|m| *m)
}

pub fn on_app_event(cx: &mut App, e: AppEvent) {
    let viewers = viewer_windows(cx);
    match e {
        // macOS brings what is showing forward. That is enough unless it is
        // only Settings, a compose window or the like: the click is also how
        // a closed or minimised viewer comes back (D173).
        AppEvent::DockClickWithWindowShowing => {
            let minimised: Vec<bool> = viewers.iter().map(|h| h.update(cx, |_, window, _| is_minimised(window)).unwrap_or(false)).collect();
            tracing::info!(viewers = viewers.len(), minimised = minimised.iter().filter(|m| **m).count(), "Dock click with a window showing");
            if no_viewer_showing(&minimised) {
                show_main(cx, "Dock click");
            }
        }
        AppEvent::Hidden => tracing::info!(viewers = viewers.len(), reason = "app hidden", "main window: hidden"),
        AppEvent::Shown => tracing::info!(viewers = viewers.len(), reason = "app shown again", "main window: restored"),
        // Which window it was is not said, and it may not be a viewer.
        AppEvent::Minimised | AppEvent::Restored => {
            for h in viewers {
                let _ = h.update(cx, |v, window, _| {
                    v.note_minimised(is_minimised(window), log_id(window));
                });
            }
        }
    }
}

/// `keyboard.preset` as a [`crate::keymap::Preset`].
pub fn preset_of(name: &str) -> crate::keymap::Preset {
    if name.eq_ignore_ascii_case("superhuman") {
        crate::keymap::Preset::Superhuman
    } else {
        crate::keymap::Preset::Fini
    }
}

/// Apply the user keymap within 1 s of a save (REQ-KEY-16): poll its mtime
/// every 250 ms; a malformed file keeps the previous keymap and shows a banner.
pub fn watch_keymap(cx: &mut App, mut file: KeymapFile) {
    cx.on_app_quit(|cx| {
        save_session(cx);
        async {}
    })
    .detach();
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
        // Settings › Keyboard › Preset rebuilds the keymap under the user file.
        let want = Some(cx.update(|cx| preset_of(&shared(cx).borrow().settings.keyboard_preset)));
        let preset_changed = match want {
            Some(p) if p != file.preset => {
                file.set_preset(p);
                true
            }
            _ => false,
        };
        if file.poll() || preset_changed {
            let (keymap, issues) = (file.keymap.clone(), file.issues.clone());
            let _ = cx.update(|cx| use_keymap(cx, keymap, issues));
        }
    })
    .detach();
}
