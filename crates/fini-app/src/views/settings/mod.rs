//! The Settings window (12): one 900 pt window with ten toolbar panes, a
//! search field, controls that apply at once, and Restore Defaults per pane.
//! Logic lives in `crate::settings`; this module only draws and routes clicks.
//!
//! The shell calls [`init`] once after `app::init` (it starts the live reload
//! of `settings.json`) and [`open`] for `Request::Settings` (⌘,).

mod calendar;
pub mod sig_editor;

use gpui::Focusable as _;

use crate::views::probe::Probe;
use crate::app;
use crate::keymap::{Keymap, Stroke};
use crate::state::text::{one_line, TextBuffer, TextEdit, TextOp};
use crate::settings::model::VIEWS;
use crate::settings::rules::{self, Field, Preview, RuleDraft};
use crate::settings::schema::{self, Control, Kind, Pane};
use crate::settings::store::{SettingsStore, POLL_MS};
use crate::compose::copies;
use crate::settings::unread::Unread;
use crate::settings::{keys, Settings};
use crate::theme::{tokens::ACCOUNT_COLORS, AccentRole, Theme, RADIUS_CHIP, RADIUS_INPUT, SPACING};
use crate::views::main::model::SharedRef;
use crate::views::question::{self, Press, Question};
use accesskit::Role;
use gpui::prelude::*;
use gpui::{
    canvas, div, px, size, AnyElement, App, Bounds, Context, FocusHandle, Global, KeyDownEvent, Point, Pixels, SharedString, Window, WindowBounds,
    WindowHandle, WindowOptions,
};
use fini_core::account::Ownership;
use fini_core::MailClass;
use fini_rules::{MailItem, Pipeline};
use serde_json::Value;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// REQ-SET-01: the window is 900 pt wide, fixed, as every settings frame
/// draws it (P6, 2026-12-16).
pub const WIDTH: f32 = 900.0;
const TOOLBAR_H: f32 = 85.0;
/// The settings-accounts frame's height, and the account chooser under it.
const ACCOUNTS_H: f32 = 674.0 + 56.0;
const ROW_H: f32 = 37.0;
const FOOTER_H: f32 = 44.0;
/// A line of help under a row.
const HELP_H: f32 = 15.0;

/// The toolbar icon for each pane (settings frames).
pub fn pane_icon(p: Pane) -> &'static str {
    match p {
        Pane::General => "settings",
        Pane::Accounts => "at-sign",
        Pane::InboxTriage => "inbox",
        Pane::AgentsMcp => "bot",
        Pane::Keyboard => "keyboard",
        Pane::Appearance => "palette",
        Pane::SignaturesCompose => "pen-line",
        Pane::Calendar => "calendar",
        Pane::Notifications => "bell",
        Pane::PrivacySecurity => "shield",
        Pane::Advanced => "sliders-horizontal",
    }
}

/// One segment of a segmented control: the chosen one sits raised on the
/// window colour inside the tinted track (settings frames).
fn segment(t: &Theme, id: impl Into<SharedString>, label: impl Into<SharedString>, on: bool) -> gpui::Stateful<gpui::Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let sel = id.to_string();
    div()
        .id(id)
        .debug_selector(move || sel.clone())
        .role(Role::Button)
        .aria_label(label.clone())
        .h(px(22.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .border_1()
        .border_color(if on { t.hsla("border.subtle") } else { gpui::transparent_black() })
        .when(on, |d| d.bg(t.hsla("bg.window")))
        .cursor_pointer()
        .child(div().text_size(px(12.5)).text_color(t.hsla(if on { "text.primary" } else { "text.secondary" })).child(label))
}

/// The track that holds a row of segments.
fn track(t: &Theme) -> gpui::Div {
    div().flex().flex_row().items_center().p(px(2.)).rounded(px(7.)).bg(t.hsla("bg.raised")).border_1().border_color(t.hsla("border.subtle"))
}

/// A pop-up button: the value and the up-down chevrons.
fn popup_button(t: &Theme, id: impl Into<SharedString>, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let sel = id.to_string();
    div()
        .id(id)
        .debug_selector(move || sel.clone())
        .role(Role::ComboBox)
        .aria_label(label.clone())
        .h(px(24.))
        .pl(px(10.))
        .pr(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(6.))
        .bg(t.hsla("bg.raised"))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .cursor_pointer()
        .child(div().text_size(px(12.5)).text_color(t.hsla("text.primary")).child(label))
        .child(crate::icons::icon("chevrons-up-down", 11.0, t.hsla("text.secondary")))
}

/// The settings-accounts frame's Control Box: raised, hairline, 6 pt corners,
/// 4 × 10 pt padding, 12/15 text: 23 pt tall.
fn control_box(t: &Theme, value: impl Into<SharedString>) -> gpui::Div {
    control_box_of(t, div().text_size(px(12.)).line_height(px(15.)).text_color(t.hsla("text.primary")).whitespace_nowrap().child(value.into()))
}

/// The Control Box around any content (an edited field's line, D164).
fn control_box_of(t: &Theme, content: impl IntoElement) -> gpui::Div {
    div()
        .h(px(23.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(6.))
        .bg(t.hsla("bg.raised"))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .child(content)
}

/// A pop-up drawn as a Control Box with the frame's chevron.
fn acct_popup(t: &Theme, id: &'static str, value: &str) -> gpui::Stateful<gpui::Div> {
    control_box(t, value.to_string())
        .id(id)
        .debug_selector(move || id.to_string())
        .role(Role::ComboBox)
        .aria_label(SharedString::from(value.to_string()))
        .cursor_pointer()
        .child(crate::icons::icon("chevrons-up-down", 11.0, t.hsla("text.tertiary")))
}

/// The frame's Button: raised, hairline, 4 × 12 pt padding, 12/15 label.
fn acct_button(t: &Theme, id: String, label: &'static str, danger: bool) -> gpui::Stateful<gpui::Div> {
    let sel = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || sel.clone())
        .role(Role::Button)
        .aria_label(label)
        .h(px(23.))
        .px(px(12.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .bg(t.hsla("bg.raised"))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .cursor_pointer()
        .child(div().text_size(px(12.)).line_height(px(15.)).text_color(t.hsla(if danger { "critical.text" } else { "text.primary" })).child(label))
}

/// The frame's Info Value: 12/15, secondary, right-aligned.
fn info(t: &Theme, s: impl Into<SharedString>) -> gpui::Div {
    div().text_size(px(12.)).line_height(px(15.)).text_color(t.hsla("text.secondary")).child(s.into())
}

fn provider_name(kind: &str) -> &'static str {
    match kind {
        "gmail" => "Gmail",
        "microsoft" | "graph" => "Microsoft 365",
        "jmap" => "JMAP",
        _ => "IMAP",
    }
}

/// The Status row: the account's sync state from the running engine, in
/// words that do not change from one second to the next.
pub fn account_status(a: &crate::settings::model::AccountSettings) -> String {
    let name = provider_name(&a.kind);
    // *Sync this account* is greyed: nothing stops an account's sync in this version.
    let name = if a.sync_enabled { name.to_string() } else { format!("Stored as off, but still syncs in this version. {name}") };
    let Some(hub) = crate::integration::runtime::hub() else {
        return format!("{name}: not connected");
    };
    let st = hub.status.lock().unwrap().get(&fini_core::AccountId::new(a.id.as_str())).cloned();
    // The values the UI loop compares, so that a change here redraws the line.
    let Some(st) = st.map(|s| crate::integration::mirror::ShownStatus::of(&s)) else {
        return format!("{name}: waiting for the first sync");
    };
    let mut parts = vec![];
    if let Some((got, of)) = st.first_sync {
        parts.push(format!("first sync, {got} of {of} messages"));
    } else if st.catching_up {
        parts.push("catching up".to_string());
    } else if st.synced {
        parts.push("synced".to_string());
    } else {
        parts.push("not synced yet".to_string());
    }
    parts.push(if st.pending == 0 { "no changes waiting".to_string() } else { format!("{} changes waiting", st.pending) });
    format!("{name}: {}", parts.join(" · "))
}

/// Where the Rules Preview gets the pipeline and the cached mail (the store's
/// last 30 days) and the time; the app wires this to the triage engine.
pub type PreviewSource = Rc<dyn Fn(&App) -> (Pipeline, Vec<MailItem>, i64)>;

pub struct SettingsGlobal {
    pub store: Rc<RefCell<SettingsStore>>,
    pub window: Option<WindowHandle<SettingsView>>,
    /// A window is being opened (opening is asynchronous): a second ⌘, waits for it.
    pub opening: bool,
    pub keymap_path: PathBuf,
    pub preview: PreviewSource,
    /// Signatures with text that is not saved and whose editor is not open, in
    /// memory only (D258).
    unsaved: Vec<sig_editor::Unsaved>,
}

impl Global for SettingsGlobal {}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The folder of `settings.json`, and of the other files of this Fini.
pub fn dir(cx: &App) -> Option<PathBuf> {
    cx.try_global::<SettingsGlobal>().map(|g| g.store.borrow().dir().to_path_buf())
}

/// Change the settings model with a function, then save it.
pub fn change(cx: &App, shared: &SharedRef, f: impl FnOnce(&mut Settings) -> Result<(), String>) -> Result<(), String> {
    let store = cx.try_global::<SettingsGlobal>().map(|g| g.store.clone()).ok_or("Settings are not loaded")?;
    let mut sh = shared.borrow_mut();
    let r = f(&mut sh.settings);
    let n = sh.settings.clone().normalised();
    sh.settings = n;
    r.and_then(|_| store.borrow_mut().save(&sh.settings).map_err(|e| e.to_string()))
}

/// Start the settings store for the settings the shell loaded, and poll the
/// file every [`POLL_MS`]: outside edits apply live, and shell-side changes
/// (View › Density) are written (REQ-SET-02, REQ-SET-04).
pub fn init(cx: &mut App) {
    init_in(cx, crate::settings::support_dir(), crate::keymap::user::default_path());
}

/// [`init`] with explicit paths (tests, profiles).
pub fn init_in(cx: &mut App, dir: PathBuf, keymap_path: PathBuf) {
    let shared = app::shared(cx);
    // Signature images live beside settings.json (D175).
    crate::compose::engine(&shared).borrow_mut().set_signature_images(crate::compose::sig_images::SigImages::new(crate::compose::sig_images::dir_for(&dir)));
    let (store, changed) = {
        let mut s = shared.borrow_mut();
        let (st, loaded) = SettingsStore::open(&dir);
        // The launch may have read it, and now it can't be opened: what was read counts.
        let changed = Settings::path_in(&dir).exists() && !loaded.unopened && s.settings != loaded;
        let opened = s.settings.unopened && !loaded.unopened;
        s.folder.get_or_insert_with(|| dir.clone());
        if changed {
            s.settings = loaded;
        }
        if opened {
            s.unread_settings = Unread::after_read(&dir, &s.settings);
        }
        (st, changed)
    };
    if changed {
        connect_accounts(&shared);
    }
    let preview: PreviewSource = Rc::new(|_| (Pipeline::shipped(), vec![], now_ms()));
    cx.set_global(SettingsGlobal { store: Rc::new(RefCell::new(store)), window: None, opening: false, keymap_path, preview, unsaved: vec![] });
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(Duration::from_millis(POLL_MS)).await;
        let _ = cx.update(poll);
    })
    .detach();
}

/// settings.json says something else than before: connect the accounts that the launch
/// did not find in it. Once for each change, so one without a sign-in is not tried again
/// and again.
fn connect_accounts(shared: &SharedRef) {
    if let (Some(c), Some(hub)) = (crate::accounts::connector(), crate::integration::runtime::hub()) {
        let settings = shared.borrow().settings.clone();
        crate::accounts::reconnect_all(&c, &settings, &hub, &crate::compose::engine(shared));
    }
}

/// One poll: sync the model and the file, then redraw every window if anything changed.
pub fn poll(cx: &mut App) {
    if !cx.has_global::<SettingsGlobal>() {
        return;
    }
    let shared = app::shared(cx);
    let store = cx.global::<SettingsGlobal>().store.clone();
    keep_signature_images(cx, &shared, &store);
    app::menus_follow(cx);
    let banner_before = store.borrow().banner.clone();
    let unopened = shared.borrow().settings.unopened;
    let out = store.borrow_mut().sync(&mut shared.borrow_mut().settings, now_ms());
    if out.reloaded {
        connect_accounts(&shared);
    }
    let whole = store.borrow().banner.is_none();
    {
        let s = &mut *shared.borrow_mut();
        if unopened && !s.settings.unopened {
            s.unread_settings = Unread::after_read(store.borrow().dir(), &s.settings);
        } else if banner_before.is_some() && whole {
            s.unread_settings.repaired();
        }
    }
    if out.reloaded || out.wrote || store.borrow().banner != banner_before {
        cx.refresh_windows();
    }
}

/// Keep a copy of every remote image in Settings' signatures (D183): rows
/// just seeded, already there at launch, or just saved. Each link is
/// downloaded once, in the background; a kept image replaces its link in
/// the rows, and open composers show and send it.
fn keep_signature_images(cx: &mut App, shared: &SharedRef, store: &Rc<RefCell<SettingsStore>>) {
    use crate::compose::{sig_fetch, sig_images};
    let mut jobs = vec![];
    let mut changed = false;
    for r in &mut shared.borrow_mut().settings.compose.signatures {
        jobs.extend(sig_fetch::begin(&r.html));
        if let Some(html) = sig_fetch::localise(&r.html) {
            r.html = html;
            changed = true;
        }
    }
    if changed {
        crate::compose::sync_signatures(shared, &crate::compose::engine(shared));
    }
    let images = sig_images::SigImages::new(sig_images::dir_for(store.borrow().dir()));
    for (url, f) in jobs {
        let images = images.clone();
        cx.spawn(async move |cx| {
            let u = url.clone();
            let got = cx.background_executor().spawn(async move { f.get(&u) }).await;
            sig_fetch::finish(&url, got, &images);
        })
        .detach();
    }
}

/// The stored pictures of an open signature editor, and of the texts that wait
/// for theirs. What `removed`, an account that is no longer here, has of them
/// goes instead.
pub fn editor_pictures(cx: &mut App, removed: Option<&str>) -> Vec<String> {
    if !cx.has_global::<SettingsGlobal>() {
        return vec![];
    }
    let g = cx.global_mut::<SettingsGlobal>();
    g.unsaved.retain(|u| Some(u.account.as_str()) != removed);
    let waiting: Vec<String> = g.unsaved.iter().flat_map(|u| u.pictures()).collect();
    let Some(h) = g.window else { return waiting };
    let open = h.update(cx, |v, window, cx| {
        if v.sig_editor.as_ref().is_some_and(|e| Some(e.account.as_str()) == removed) {
            v.cancel_signature(window, cx);
        }
        v.sig_editor.as_ref().map(|e| e.pictures()).unwrap_or_default()
    });
    waiting.into_iter().chain(open.unwrap_or_default()).collect()
}

/// An editor goes: its text stays until it is saved or cancelled, or Fini ends.
fn keep_unsaved(cx: &mut App, ed: sig_editor::SigEditor, open: bool) {
    let Some(u) = ed.unsaved(open) else { return };
    if cx.has_global::<SettingsGlobal>() {
        cx.global_mut::<SettingsGlobal>().unsaved.push(u);
    }
}

/// The text that waits for this signature. Not when `html`, the stored one, is
/// another than the editing began with: then it is gone.
fn take_unsaved(cx: &mut App, account: &str, address: &str, html: &str) -> Option<sig_editor::Unsaved> {
    let all = &mut cx.global_mut::<SettingsGlobal>().unsaved;
    let u = all.remove(all.iter().position(|u| u.is_of(account, address))?);
    let same = u.began_as(html);
    if !same {
        tracing::info!("settings: the signature being edited is another by now; the typed text is gone");
    }
    same.then_some(u)
}

/// Use a different preview source (the app's store and pipeline; tests' fixtures).
pub fn set_preview_source(cx: &mut App, source: PreviewSource) {
    cx.global_mut::<SettingsGlobal>().preview = source;
}

/// Open Settings, or focus it when it is already open: it is a single window (REQ-SET-01).
pub fn open(cx: &mut App) {
    if !cx.has_global::<SettingsGlobal>() {
        init(cx);
    }
    if cx.global::<SettingsGlobal>().opening {
        return;
    }
    if let Some(h) = cx.global::<SettingsGlobal>().window {
        if h.update(cx, |v, window, cx| {
            window.focus(&v.focus, cx);
            cx.notify();
        })
        .is_ok()
        {
            app::bring_forward(cx, h, "Settings");
            return;
        }
    }
    let pane = current_pane(&app::shared(cx).borrow().settings);
    let bounds = Bounds::centered(None, size(px(WIDTH), px(window_height(pane))), cx);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions { title: Some(pane.title().into()), appears_transparent: true, traffic_light_position: Some(Point::new(px(20.), px(19.))) }),
        is_resizable: false,
        window_min_size: Some(size(px(WIDTH), px(200.))),
        ..Default::default()
    };
    cx.global_mut::<SettingsGlobal>().opening = true;
    let task = cx.open_window(opts, |window, cx| {
        cx.new(|cx| {
            let mut v = SettingsView::new(window, cx);
            v.edit_signature_again(window, cx);
            v
        })
    });
    cx.spawn(async move |cx| {
        let h = task.await.ok();
        cx.update(|cx| {
            let g = cx.global_mut::<SettingsGlobal>();
            g.opening = false;
            g.window = h;
        })
    })
    .detach();
}

fn remember_pane(cx: &mut App, pane: Pane) {
    let shared = crate::app::shared(cx);
    let mut s = shared.borrow_mut();
    let ui = s.settings.extra.entry("ui").or_insert_with(|| serde_json::Value::Object(Default::default()));
    if let Some(o) = ui.as_object_mut() {
        o.insert("settings_pane".into(), serde_json::Value::from(pane.id()));
    }
}

/// Settings › Accounts, in the open window or a new one.
pub fn open_accounts(cx: &mut App) {
    if let Some(h) = window(cx) {
        let shown = h.update(cx, |v, window, cx| {
            v.select_pane(Pane::Accounts, window, cx);
            window.focus(&v.focus, cx);
            cx.notify();
        });
        if shown.is_ok() {
            app::bring_forward(cx, h, "Settings");
            return;
        }
    }
    remember_pane(cx, Pane::Accounts);
    open(cx);
}

/// File › Add Account…, and a launch with no accounts (10 "No accounts"): Settings › Accounts with the
/// add-account picker open, the onboarding frame (D151). The window opens on a
/// later turn of the loop, so the sheet is opened once it exists.
pub fn open_add_account(cx: &mut App) {
    open_accounts(cx);
    cx.spawn(async move |cx| {
        for _ in 0..80 {
            cx.background_executor().timer(std::time::Duration::from_millis(25)).await;
            let done = cx.update(|cx| match window(cx) {
                Some(w) => w
                    .update(cx, |v, _, cx| {
                        if v.adding.is_none() {
                            v.adding = Some(crate::accounts::AddAccount::new());
                        }
                        cx.notify();
                    })
                    .is_ok(),
                None => false,
            });
            if done {
                break;
            }
        }
    })
    .detach();
}

/// The open Settings window, if any.
pub fn window(cx: &App) -> Option<WindowHandle<SettingsView>> {
    cx.try_global::<SettingsGlobal>().and_then(|g| g.window)
}

/// The remembered pane (`ui.settings_pane`).
pub fn current_pane(s: &Settings) -> Pane {
    s.extra.get("ui").and_then(|u| u.get("settings_pane")).and_then(Value::as_str).and_then(Pane::from_id).unwrap_or(Pane::General)
}

/// Height fitted to the pane's rows (12 "The window").
pub fn window_height(pane: Pane) -> f32 {
    if pane == Pane::Accounts {
        return ACCOUNTS_H;
    }
    if pane == Pane::Calendar {
        // The settings-calendar frame, and Restore Defaults under it.
        return 831.0 + 36.0;
    }
    let rows = schema::controls(pane).count() as f32;
    let lines = schema::controls(pane).filter(|c| c.help.is_some()).count() + pane.note().is_some() as usize;
    (TOOLBAR_H + rows * ROW_H + lines as f32 * HELP_H + FOOTER_H + SPACING[5] * 2.0).min(900.0)
}

/// A dragged account row.
#[derive(Clone)]
pub struct DraggedAccount {
    pub id: String,
    pub label: SharedString,
}

impl Render for DraggedAccount {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px(px(SPACING[2])).child(self.label.clone())
    }
}

/// The text field being typed into.
#[derive(Clone, PartialEq, Debug)]
pub enum EditTarget {
    Key(&'static str),
    AccountName(String),
    NewAlias(String),
    /// The name an address of the account is sent under (D183).
    FromName(String, String),
    NewKeyword,
    RuleHeader,
    RuleValue,
    ShortcutFilter,
    /// Add Account: the client step's fields and the confirm screen's name.
    AddClientId,
    AddClientSecret,
    AddName,
}

pub struct SettingsView {
    pub shared: SharedRef,
    pub focus: FocusHandle,
    pub pane: Pane,
    /// The search field (focused when Settings opens).
    pub query: TextBuffer,
    pub editing: Option<(EditTarget, TextBuffer)>,
    /// What the field said when the editing began.
    began: String,
    /// What the Edit menu was told of the field here.
    menu_field: Option<app::FieldState>,
    pub open_popup: Option<String>,
    pub selected_account: Option<String>,
    /// Keyboard pane: the command waiting for its new keys.
    pub recording: Option<String>,
    pub conflicts: Vec<(String, keys::Conflict)>,
    pub shortcut_filter: String,
    /// The Rules editor sheet, when open.
    pub rule: Option<RuleDraft>,
    pub preview: Option<Result<Preview, String>>,
    pub error: Option<String>,
    /// The row the keyboard focus ring is on, an index into
    /// [`SettingsView::kb_controls`] (REQ-USR-06).
    pub kb: Option<usize>,
    /// The Add Account sheet, while open (REQ-PRV-29).
    pub adding: Option<crate::accounts::AddAccount>,
    /// The account whose removal waits for confirmation.
    pub removing: Option<String>,
    /// The focus ring of the question on screen ([`SettingsView::question`]).
    ring: question::Ring,
    /// What the last account action reported (removal, re-authentication).
    pub account_note: Option<String>,
    /// The signature editor, while one From address's signature is open (D175).
    pub sig_editor: Option<sig_editor::SigEditor>,
    /// Google's calendar consent, while its sheet is open (REQ-SET-27).
    pub asking: Option<calendar::Asking>,
}

/// A control the generic form edits that the keyboard can change.
fn kb_editable(c: &Control) -> bool {
    c.key.is_some() && matches!(c.kind, Kind::Toggle | Kind::Popup(_) | Kind::Segmented(_) | Kind::Radio(_) | Kind::Stepper { .. } | Kind::Slider { .. })
}

/// Controls drawn but not settable: nothing acts on them yet, or their value
/// is fixed (trackers are blocked in every mode, D167).
fn control_disabled(c: &Control) -> bool {
    c.not_yet || c.key == Some("privacy.block_trackers")
}

/// The line above a pane's rows ([`Pane::note`]).
fn pane_note(t: &Theme, n: &'static str) -> gpui::Div {
    text(t, n, "text.secondary", "font.footer").pb(px(6.)).debug_selector(|| "settings-pane-note".into())
}

/// Any control drawn greyed: faded, under a sheet that takes the mouse.
fn greyed(control: AnyElement, row: String) -> AnyElement {
    div()
        .relative()
        .child(div().opacity(0.4).child(control))
        .child(div().absolute().top_0().left_0().size_full().occlude().cursor_default().debug_selector(move || format!("greyed-{row}")))
        .into_any_element()
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shared = app::shared(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.observe_window_activation(window, |v, window, cx| {
            if window.is_window_active() {
                v.menu_field = None;
                cx.notify();
                app::default_mail_again(cx);
            }
        })
        .detach();
        // Settings closes, or Fini quits.
        cx.on_release(|v, cx| v.leave_edit(cx)).detach();
        let pane = current_pane(&shared.borrow().settings);
        let selected_account = shared.borrow().settings.accounts.first().map(|a| a.id.clone());
        SettingsView {
            shared,
            focus,
            pane,
            query: TextBuffer::default(),
            editing: None,
            began: String::new(),
            menu_field: None,
            open_popup: None,
            selected_account,
            recording: None,
            conflicts: vec![],
            shortcut_filter: String::new(),
            rule: None,
            preview: None,
            error: None,
            kb: None,
            adding: None,
            removing: None,
            ring: Default::default(),
            account_note: None,
            sig_editor: None,
            asking: None,
        }
    }

    /// The keyboard-reachable controls in drawn order: the search hits
    /// grouped by pane, or the current pane's controls.
    pub fn kb_controls(&self) -> Vec<&'static Control> {
        if !self.query.text.trim().is_empty() {
            let hits = schema::search(&self.query.text);
            Pane::ALL.iter().flat_map(|p| hits.iter().filter(move |m| m.control.pane == *p).map(|m| m.control)).filter(|c| kb_editable(c)).collect()
        } else {
            schema::controls(self.pane).filter(|c| kb_editable(c)).collect()
        }
    }

    /// The control under the keyboard focus ring.
    pub fn kb_control(&self) -> Option<&'static Control> {
        self.kb.and_then(|i| self.kb_controls().get(i).copied())
    }

    fn kb_move(&mut self, by: i64) {
        let n = self.kb_controls().len() as i64;
        if n == 0 {
            self.kb = None;
            return;
        }
        self.kb = Some(match self.kb {
            None if by < 0 => (n - 1) as usize,
            None => 0,
            Some(i) => (i as i64 + by).rem_euclid(n) as usize,
        });
    }

    /// Change the focused control by one step: `space` (dir 0) flips a
    /// toggle or picks the next choice; `←`/`→` (dir ∓1) step it.
    fn kb_change(&mut self, dir: i64, cx: &mut Context<Self>) {
        let Some(c) = self.kb_control() else { return };
        let Some(key) = c.key else { return };
        if control_disabled(c) {
            return;
        }
        let s = self.settings();
        let v = c.value(&s).unwrap_or(Value::Null);
        let next = match c.kind {
            Kind::Toggle => Value::from(!v.as_bool().unwrap_or(false)),
            Kind::Popup(_) | Kind::Segmented(_) | Kind::Radio(_) => {
                let opts = c.options();
                if opts.is_empty() {
                    return;
                }
                let n = opts.len() as i64;
                let at = opts.iter().position(|(o, _)| *o == v).map(|i| i as i64).unwrap_or(-1);
                let step = if dir == 0 { 1 } else { dir };
                opts[(at + step).rem_euclid(n) as usize].0.clone()
            }
            Kind::Stepper { step, .. } if dir != 0 => c.clamp(Value::from(v.as_i64().unwrap_or(0) + dir * step)),
            Kind::Slider { step, .. } if dir != 0 => c.clamp(Value::from(v.as_f64().unwrap_or(0.0) + dir as f64 * step)),
            _ => return,
        };
        self.set(key, next, cx);
    }

    fn store(cx: &App) -> Rc<RefCell<SettingsStore>> {
        cx.global::<SettingsGlobal>().store.clone()
    }

    /// Change one key: applied to the model, written to disk, every window redrawn.
    /// A greyed control changes nothing, whatever asked for it.
    pub fn set(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        if schema::control(key).is_some_and(control_disabled) {
            return;
        }
        let store = Self::store(cx);
        let r = store.borrow_mut().set(&mut self.shared.borrow_mut().settings, key, value, now_ms());
        self.error = r.err();
        self.open_popup = None;
        cx.refresh_windows();
        cx.notify();
    }

    /// Change the model with a function (accounts, tables), then save.
    pub fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings) -> Result<(), String>) {
        self.error = change(cx, &self.shared, f).err();
        cx.refresh_windows();
        cx.notify();
    }

    pub fn select_pane(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_edit(cx);
        self.pane = pane;
        self.open_popup = None;
        self.recording = None;
        window.set_window_title(pane.title());
        window.resize(size(px(WIDTH), px(window_height(pane))));
        self.edit(cx, |s| {
            let ui = s.extra.entry("ui").or_insert_with(|| Value::Object(Default::default()));
            if let Some(o) = ui.as_object_mut() {
                o.insert("settings_pane".into(), Value::from(pane.id()));
            }
            Ok(())
        });
    }

    /// Restore Defaults for the current pane (REQ-SET-06).
    pub fn restore_defaults(&mut self, cx: &mut Context<Self>) {
        let pane = self.pane;
        self.edit(cx, |s| {
            schema::restore_pane(s, pane);
            Ok(())
        });
    }

    /// Drop a dragged account at a 1-based position (REQ-PRV-27).
    pub fn drop_account(&mut self, id: &str, position: usize, cx: &mut Context<Self>) {
        let id = id.to_string();
        self.edit(cx, move |s| s.move_account(&id, position));
    }

    /// The Rules editor's Preview button (REQ-AGT-25).
    pub fn press_preview(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.rule.clone() else { return };
        let src = cx.global::<SettingsGlobal>().preview.clone();
        let (pipeline, cached, now) = src(cx);
        let s = self.shared.borrow().settings.clone();
        self.preview = Some(rules::preview(&s, &pipeline, &draft, &cached, now).map_err(|e| e.to_string()));
        cx.notify();
    }

    /// Keyboard pane: record keys for the waiting command (REQ-SET-12).
    pub fn record_keys(&mut self, keys_text: &str, cx: &mut Context<Self>) {
        let Some(cmd) = self.recording.take() else { return };
        let path = cx.global::<SettingsGlobal>().keymap_path.clone();
        let km = self.shared.borrow().keymap.clone();
        match keys::record(&path, &km, &cmd, keys_text) {
            Ok(r) => {
                self.conflicts.retain(|(c, _)| *c != cmd);
                self.conflicts.extend(r.conflicts.into_iter().map(|c| (cmd.clone(), c)));
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// Type into a field that says `value`. In the field being edited, the text stays.
    fn begin_edit(&mut self, target: EditTarget, value: &str, cx: &mut Context<Self>) {
        if self.editing.as_ref().is_none_or(|(e, _)| *e != target) {
            self.editing = Some((target, TextBuffer::new(value)));
            self.began = value.into();
        }
        cx.notify();
    }

    /// Enter: what was typed counts.
    fn commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some((target, buf)) = self.editing.take() else { return };
        if let Some(r) = self.put(target, buf.text, cx) {
            self.error = r.err();
            cx.refresh_windows();
        }
        cx.notify();
    }

    /// The field is left without Enter or Escape: a changed text counts (D269).
    /// A new alias or keyword is added with Enter only.
    fn leave_edit(&mut self, cx: &mut App) {
        let Some((target, buf)) = self.editing.take() else { return };
        let counts = match &target {
            EditTarget::NewAlias(_) | EditTarget::NewKeyword => false,
            EditTarget::AccountName(id) | EditTarget::FromName(id, _) => self.shared.borrow().settings.account(id).is_some(),
            _ => true,
        };
        if counts && buf.text != self.began {
            // An error already shown stays: the rows don't move under the click.
            if let Some(Err(e)) = self.put(target, buf.text, cx) {
                self.error = Some(e);
            }
        }
        cx.refresh_windows();
    }

    /// Put a field's text where it belongs: in the settings, with what saving
    /// them said, or in the sheet or the list that has the field.
    fn put(&mut self, target: EditTarget, buf: String, cx: &mut App) -> Option<Result<(), String>> {
        match target {
            EditTarget::Key(k) => {
                if schema::control(k).is_some_and(control_disabled) {
                    return None;
                }
                let store = Self::store(cx);
                let r = store.borrow_mut().set(&mut self.shared.borrow_mut().settings, k, Value::from(buf), now_ms());
                return Some(r);
            }
            EditTarget::AccountName(id) => {
                return Some(change(cx, &self.shared, move |s| {
                    s.account_mut(&id).ok_or("no account")?.name = buf;
                    Ok(())
                }))
            }
            EditTarget::FromName(id, address) => {
                let r = change(cx, &self.shared, move |s| s.set_from_name(&id, &address, &buf));
                crate::compose::sync_signatures(&self.shared, &crate::compose::engine(&self.shared));
                return Some(r);
            }
            EditTarget::NewAlias(id) => return Some(change(cx, &self.shared, move |s| s.add_alias(&id, buf.trim(), ""))),
            EditTarget::NewKeyword => {
                return Some(change(cx, &self.shared, move |s| {
                    let w = buf.trim().to_lowercase();
                    if !w.is_empty() && !s.inbox.possibly_critical_keywords.contains(&w) {
                        s.inbox.possibly_critical_keywords.push(w);
                    }
                    Ok(())
                }))
            }
            EditTarget::RuleHeader => {
                if let Some(r) = &mut self.rule {
                    r.header = buf;
                }
            }
            EditTarget::RuleValue => {
                if let Some(r) = &mut self.rule {
                    r.value = buf;
                }
            }
            EditTarget::ShortcutFilter => self.shortcut_filter = buf,
            EditTarget::AddClientId | EditTarget::AddClientSecret => {
                if let Some(crate::accounts::Step::Client { client_id, client_secret }) = self.adding.as_mut().map(|a| &mut a.step) {
                    *(if target == EditTarget::AddClientId { client_id } else { client_secret }) = buf;
                }
            }
            EditTarget::AddName => {
                if let Some(f) = self.adding.as_mut().and_then(|a| a.form_mut()) {
                    f.name = buf;
                }
            }
        }
        None
    }

    /// Open the signature editor on one From address (D175), with the text that
    /// was typed there and not saved. The one that was open keeps its own (D258).
    pub fn open_signature_editor(&mut self, account: &str, address: &str, html: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ed) = self.sig_editor.take() {
            keep_unsaved(cx, ed, false);
        }
        let typed = take_unsaved(cx, account, address, html);
        self.show_signature_editor(account, address, html, typed, window, cx);
        if let Some(nv) = self.sig_editor.as_ref().and_then(|e| e.native.as_ref()) {
            window.focus(&nv.focus_handle(cx), cx);
        }
    }

    /// The editor's page posts to an inbox; each post wakes this view to handle it.
    fn show_signature_editor(&mut self, account: &str, address: &str, html: &str, typed: Option<sig_editor::Unsaved>, window: &mut Window, cx: &mut Context<Self>) {
        use futures::StreamExt;
        let t = self.shared.borrow().theme();
        let dir = crate::compose::sig_images::dir_for(Self::store(cx).borrow().dir());
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let wake: Rc<dyn Fn()> = Rc::new(move || {
            let _ = tx.unbounded_send(());
        });
        let mut ed = sig_editor::SigEditor::open(account, address, html, crate::compose::sig_images::SigImages::new(dir), &t, wake);
        if let Some(ptr) = ed.host.as_ref().and_then(|h| h.view()) {
            // SAFETY: a live WKWebView the host just made and nothing else holds in a view hierarchy.
            match unsafe { gpui::NativeView::new(ptr, window, cx) } {
                Ok(nv) => {
                    nv.set_background(t.hsla("bg.raised"), cx);
                    ed.native = Some(nv);
                }
                Err(e) => tracing::warn!(error = %e, "signature editor: no native view"),
            }
        }
        cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                if this.update(cx, |v, cx| v.signature_editor_wake(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        if let Some(u) = typed {
            ed.again(u);
        }
        self.leave_edit(cx);
        self.sig_editor = Some(ed);
        cx.notify();
    }

    /// The signature that was being edited when Settings closed, in the editor
    /// again. Not when the stored one is another by now, or its address gone.
    fn edit_signature_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_release(|v, cx| {
            if let Some(ed) = v.sig_editor.take() {
                keep_unsaved(cx, ed, true);
            }
        })
        .detach();
        let Some(u) = cx.global_mut::<SettingsGlobal>().unsaved.iter_mut().find(|u| u.open) else { return };
        u.open = false;
        let (account, address) = (u.account.clone(), u.address.clone());
        let stored = self.settings().signature_table().into_iter().find(|(a, _, x, _)| *a == account && x.eq_ignore_ascii_case(&address)).map(|t| t.3);
        let Some(html) = stored else {
            cx.global_mut::<SettingsGlobal>().unsaved.retain(|u| !u.is_of(&account, &address));
            return;
        };
        if let Some(u) = take_unsaved(cx, &account, &address, &html) {
            self.show_signature_editor(&account, &address, &html, Some(u), window, cx);
        }
    }

    /// Handle what the editor's page posted (tests call this after
    /// putting messages in the editor's inbox).
    pub fn signature_editor_wake(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.sig_editor.as_mut() else { return };
        for id in ed.drain() {
            self.pick_signature_image(id, cx);
        }
        cx.notify();
    }

    /// *Upload from file…*: the open panel, then the image into the page.
    fn pick_signature_image(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(of) = self.sig_editor.as_ref().map(|e| e.inbox.clone()) else { return };
        if let Some(p) = sig_editor::image_picker() {
            let path = p();
            if let Some(ed) = self.sig_editor.as_mut() {
                ed.picked(&id, path);
            }
            return;
        }
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Insert".into()) });
        cx.spawn(async move |this, cx| {
            let path = rx.await.ok().and_then(|r| r.ok()).flatten().and_then(|v| v.into_iter().next());
            let _ = this.update(cx, |v, cx| {
                // Another signature may be open by now: the picture is not for it.
                if let Some(ed) = v.sig_editor.as_mut().filter(|e| Rc::ptr_eq(&e.inbox, &of)) {
                    ed.picked(&id, path);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Save: the page's HTML, sanitised, its images as files (D175); new
    /// composers take it at once.
    pub fn save_signature(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut ed) = self.sig_editor.take() else { return };
        let html = ed.stored_html();
        let (account, address) = (ed.account.clone(), ed.address.clone());
        crate::compose::sig_fetch::retry(&html);
        self.edit(cx, move |s| s.set_signature(&account, &address, &html));
        crate::compose::sync_signatures(&self.shared, &crate::compose::engine(&self.shared));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn cancel_signature(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sig_editor = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The question this window shows, if any: its keys are the ones of the mail
    /// windows' questions. A field being edited keeps its own keys.
    pub fn question(&self) -> Option<Question> {
        use crate::accounts::Step;
        // Not drawn any more once its account is removed.
        if let Some(a) = self.asking.as_ref().filter(|a| self.shared.borrow().settings.account(&a.account).is_some()) {
            return Some(crate::views::reader::invite::question(&a.step));
        }
        if self.recording.is_some() || !self.query.text.trim().is_empty() {
            return None;
        }
        if self.rule.is_some() {
            return Some(Question::new("rule-sheet", &["rule-preview", "rule-cancel"], Some("rule-preview"), "rule-cancel"));
        }
        if self.pane != Pane::Accounts {
            return None;
        }
        if let Some(a) = &self.adding {
            return Some(match &a.step {
                Step::Picker | Step::Failed(_) => Question::new("add-picker", &["add-cancel", "add-continue"], Some("add-continue"), "add-cancel"),
                Step::Client { .. } => Question::new("add-client", &["add-cancel", "add-client-continue"], Some("add-client-continue"), "add-cancel"),
                // Enter would break off the sign-in that has just begun.
                Step::Waiting { .. } => Question::new("add-waiting", &["add-cancel"], None, "add-cancel"),
                Step::Confirm(_) => Question::new("add-confirm-screen", &["add-cancel", "add-confirm"], Some("add-confirm"), "add-cancel"),
            });
        }
        self.removing.as_ref().map(|id| {
            let buttons = [copies::buttons(&self.shared.borrow(), id), vec!["remove-cancel", "remove-confirm-button"]].concat();
            Question::new("remove-confirm", &buttons, Some("remove-cancel"), "remove-cancel")
        })
    }

    /// Whether the question took the key. Shortcuts with ⌘ go on to the menus,
    /// except those that would change the pane behind.
    fn question_key(&mut self, q: &Question, k: &gpui::Keystroke, held: bool, cx: &mut Context<Self>) -> bool {
        let m = &k.modifiers;
        if m.platform {
            return matches!(k.key.as_str(), "[" | "]");
        }
        if self.editing.is_some() && k.key != "tab" {
            return false;
        }
        // The account picker's own keys choose a row.
        if q.name == "add-picker" && matches!(k.key.as_str(), "1" | "2" | "3" | "4" | "up" | "down") {
            return false;
        }
        if held && k.key == "enter" {
            return true;
        }
        match self.ring.key(q, &Stroke::from_gpui(k)) {
            Press::Button(id) => self.press(id, cx),
            Press::Moved => {
                self.leave_edit(cx);
                cx.notify();
            }
            Press::Type | Press::Nothing => {}
        }
        true
    }

    /// Press a question's button, by mouse or key.
    fn press(&mut self, id: &str, cx: &mut Context<Self>) {
        self.ring.clear();
        match id {
            "rule-preview" => {
                if self.editing.is_some() {
                    self.commit_edit(cx);
                }
                self.press_preview(cx);
            }
            "rule-cancel" => {
                self.rule = None;
                self.preview = None;
                self.editing = None;
            }
            "add-cancel" => {
                self.adding = None;
                self.editing = None;
            }
            "add-continue" => {
                let kind = self.adding.as_ref().and_then(|a| a.tiles.get(a.selected)).filter(|t| t.enabled).map(|t| t.kind);
                if let Some(kind) = kind {
                    self.choose_tile(kind, cx);
                }
            }
            "add-client-continue" => self.submit_client(cx),
            "add-confirm" => self.confirm_add(cx),
            "remove-cancel" => self.removing = None,
            id if id.starts_with("copy-") => {
                if let Some(account) = &self.removing {
                    copies::choose(&self.shared, account, id);
                }
            }
            "remove-confirm-button" => self.confirm_remove(cx),
            "consent-continue" | "consent-try-again" => self.ask_google(cx),
            "consent-open-google" => {
                cx.open_url(crate::views::reader::invite::GOOGLE_CALENDAR);
                self.asking = None;
            }
            id if id.starts_with("consent-") => self.asking = None,
            _ => {}
        }
        cx.notify();
    }

    /// `button` with the focus ring when Enter would press it.
    fn ringed(&self, t: &Theme, id: &'static str, button: impl IntoElement) -> gpui::Div {
        let at = self.question().filter(|_| self.editing.is_none()).and_then(|q| self.ring.at(&q));
        question::framed(t, at == Some(id), id, button)
    }

    /// A question's button, drawn as a chip.
    fn choice(&self, t: &Theme, id: &'static str, label: &'static str, cx: &mut Context<Self>) -> gpui::Div {
        self.ringed(t, id, chip(t, id, label, false).on_click(cx.listener(move |this, _, _, cx| this.press(id, cx))))
    }

    /// The signature editor's page, while it has the keys.
    fn page(&self, window: &Window, cx: &App) -> Option<Rc<dyn sig_editor::EditorHost>> {
        self.sig_editor.as_ref().filter(|e| e.native.as_ref().is_some_and(|n| n.focus_handle(cx).is_focused(window))).and_then(|e| e.host.clone())
    }

    /// Select All, Copy and Cut: the signature page's while it has the keys, else
    /// the field being edited, else the search field (D272).
    fn field_edit(&mut self, e: TextEdit, window: &Window, cx: &mut Context<Self>) {
        if let Some(h) = self.page(window, cx) {
            return h.edit_action(match e {
                TextEdit::SelectAll => "selectAll:",
                TextEdit::Copy => "copy:",
                TextEdit::Cut => "cut:",
            });
        }
        if let Some(text) = self.field().and_then(|b| b.edit(e)) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            if e == TextEdit::Cut {
                self.field_changed(cx);
            }
        }
        cx.notify();
    }

    /// The field that typing goes to: the one being edited, else the search
    /// field. None while a question waits or a shortcut is recorded.
    fn field(&mut self) -> Option<&mut TextBuffer> {
        let asks = self.question().is_some() || self.recording.is_some();
        match &mut self.editing {
            Some((_, b)) => Some(b),
            None => (!asks).then_some(&mut self.query),
        }
    }

    /// The text of the field changed. A search starts the focus ring over.
    fn field_changed(&mut self, cx: &mut Context<Self>) {
        if self.editing.is_none() {
            self.kb = None;
        }
        cx.notify();
    }

    /// Paste text, on one line (D273), or into the signature editor's page.
    fn field_paste(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(h) = self.page(window, cx) {
            return h.paste();
        }
        let text = cx.read_from_clipboard().and_then(|c| app::plain_text(&c)).map(|t| one_line(&t)).unwrap_or_default();
        if let Some(b) = self.field().filter(|_| !text.is_empty()) {
            b.insert(&text);
            self.field_changed(cx);
        }
    }

    /// Undo or Redo of what was typed in the field (D273).
    fn field_undo(&mut self, undo: bool, window: &Window, cx: &mut Context<Self>) {
        if self.page(window, cx).is_none() && self.field().is_some_and(|b| if undo { b.undo() } else { b.redo() }) {
            self.field_changed(cx);
        }
    }

    /// What the Edit menu offers for the field. The signature editor's page
    /// takes Paste and Select All.
    fn field_state(&mut self, window: &Window, cx: &App) -> app::FieldState {
        if self.page(window, cx).is_some() {
            return app::FieldState { editable: true, ..Default::default() };
        }
        self.field().map_or_else(Default::default, |b| app::FieldState {
            editable: true,
            selected: b.selection().is_some(),
            undo: b.can_undo(),
            redo: b.can_redo(),
        })
    }

    /// Typing: into the field being edited, else the search field.
    pub fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        // In the signature editor, ⌘V pastes into the page (WebKit leaves
        // it to the app's Edit commands), as do ⌘C, ⌘X and ⌘A (D175).
        if let Some(h) = self.page(window, cx) {
            let m = &k.modifiers;
            if m.platform && !m.alt && !m.control && !m.shift && k.key == "v" {
                h.paste();
                return cx.stop_propagation();
            }
            if let Some(e) = TextEdit::from_stroke(&Stroke::from_gpui(k)) {
                self.field_edit(e, window, cx);
                return cx.stop_propagation();
            }
        }
        if self.recording.is_some() {
            // The menu bar does not get the key too (D251).
            cx.stop_propagation();
            if k.key == "escape" {
                self.recording = None;
                cx.notify();
            } else if !matches!(k.key.as_str(), "shift" | "control" | "alt" | "platform" | "function") {
                let s = Stroke::from_gpui(k).norm();
                self.record_keys(&s, cx);
            }
            return;
        }
        if let Some(e) = TextEdit::from_stroke(&Stroke::from_gpui(k)) {
            cx.stop_propagation();
            return self.field_edit(e, window, cx);
        }
        let m = &k.modifiers;
        if m.platform && !m.control && !m.alt && (k.key == "z" || k.key == "v" && !m.shift) && self.page(window, cx).is_none() {
            cx.stop_propagation();
            return match k.key.as_str() {
                "v" => self.field_paste(window, cx),
                _ => self.field_undo(!m.shift, window, cx),
            };
        }
        if let Some(q) = self.question() {
            if self.question_key(&q, k, ev.is_held, cx) {
                cx.stop_propagation();
                return;
            }
        }
        // The add-account picker (D151): 1–4 pick a row, ↑ ↓ move. Return
        // and Escape are the question's.
        if let Some(a) = self.adding.as_mut().filter(|a| matches!(a.step, crate::accounts::Step::Picker | crate::accounts::Step::Failed(_))) {
            let m = &k.modifiers;
            if !m.platform && !m.control && !m.alt {
                let handled = match k.key.as_str() {
                    d @ ("1" | "2" | "3" | "4") => {
                        a.select(d.parse::<usize>().unwrap() - 1);
                        true
                    }
                    "down" => {
                        a.step_selection(1);
                        true
                    }
                    "up" => {
                        a.step_selection(-1);
                        true
                    }
                    _ => false,
                };
                if handled {
                    cx.notify();
                    return;
                }
            }
        }
        // Keyboard navigation (REQ-USR-06): panes with ⌘] / ⌘[ (and
        // ctrl-tab), rows with tab / ↑ ↓, values with space and ← →.
        if self.editing.is_none() && self.rule.is_none() {
            let m = &k.modifiers;
            let pane_step = match k.key.as_str() {
                "]" if m.platform => Some(1),
                "[" if m.platform => Some(-1),
                "tab" if m.control => Some(if m.shift { -1 } else { 1 }),
                _ => None,
            };
            if let Some(d) = pane_step {
                let i = Pane::ALL.iter().position(|p| *p == self.pane).unwrap_or(0) as i64;
                let next = Pane::ALL[(i + d).rem_euclid(Pane::ALL.len() as i64) as usize];
                self.query.clear();
                self.kb = None;
                self.select_pane(next, window, cx);
                return;
            }
            if !m.platform && !m.control && !m.alt {
                match k.key.as_str() {
                    "tab" => return { self.kb_move(if m.shift { -1 } else { 1 }); cx.notify() },
                    "down" => return { self.kb_move(1); cx.notify() },
                    "up" => return { self.kb_move(-1); cx.notify() },
                    "space" if self.kb.is_some() => return self.kb_change(0, cx),
                    "left" if self.kb.is_some() => return self.kb_change(-1, cx),
                    "right" if self.kb.is_some() => return self.kb_change(1, cx),
                    _ => {}
                }
            }
        }
        let typed = (!k.modifiers.platform && !k.modifiers.control).then(|| k.key_char.clone()).flatten();
        if k.key == "enter" && self.editing.is_some() {
            return self.commit_edit(cx);
        }
        let buf = match &mut self.editing {
            Some((_, b)) => b,
            None => &mut self.query,
        };
        // The macOS text-editing keys, the same as every Fini field (D164).
        if let Some(op) = TextOp::from_stroke(&Stroke::from_gpui(k)) {
            buf.apply(op);
            cx.notify();
            return;
        }
        match k.key.as_str() {
            "backspace" => {
                buf.backspace();
            }
            "escape" => {
                if self.editing.take().is_none() {
                    self.query.clear();
                    self.kb = None;
                }
            }
            _ => match typed {
                Some(c) if !c.chars().any(char::is_control) => {
                    buf.insert(&c);
                    // Typing a search starts the focus ring over.
                    self.kb = None;
                }
                _ => return,
            },
        }
        cx.notify();
    }
}

// ------------------------------------------------------------------ drawing helpers

fn text(t: &Theme, s: impl Into<SharedString>, token: &str, font: &str) -> gpui::Div {
    let f = t.font(font);
    div().font_family(f.family).font_weight(gpui::FontWeight(f.weight as f32)).text_size(px(f.size)).line_height(px(f.line)).text_color(t.hsla(token)).child(s.into())
}

/// A label with the search matches highlighted (REQ-SET-05).
fn highlighted(t: &Theme, label: &'static str, ranges: &[std::ops::Range<usize>]) -> gpui::Div {
    let mut row = div().flex().flex_row();
    let mut at = 0;
    for r in ranges {
        if r.start > at {
            row = row.child(text(t, &label[at..r.start], "text.primary", "font.ui"));
        }
        row = row.child(
            text(t, &label[r.clone()], "text.primary", "font.ui.emphasis").bg(t.accent_hsla(AccentRole::Selection)).rounded(px(RADIUS_CHIP)).debug_selector(|| "search-highlight".into()),
        );
        at = r.end;
    }
    if at < label.len() {
        row = row.child(text(t, &label[at..], "text.primary", "font.ui"));
    }
    row
}

/// An account in a list that shows the address too: never the address twice.
fn name_then_address(s: &crate::settings::Settings, a: &crate::settings::model::AccountSettings) -> String {
    let name = s.shown_name_of(&a.id);
    if name == a.address {
        name
    } else {
        format!("{} {}", fini_core::account::brief_name(&name), a.address)
    }
}

fn chip(t: &Theme, id: impl Into<SharedString>, label: impl Into<SharedString>, on: bool) -> gpui::Stateful<gpui::Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let sel = id.to_string();
    div()
        .id(id)
        .debug_selector(move || sel.clone())
        .role(Role::Button)
        .aria_label(label.clone())
        .px(px(SPACING[2]))
        .py(px(SPACING[0]))
        .rounded(px(RADIUS_INPUT))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .when(on, |d| d.bg(t.accent_hsla(AccentRole::Selection)))
        .cursor_pointer()
        .child(text(t, label, "text.primary", "font.ui"))
}

fn toggle_views(this: &mut SettingsView, e: &gpui::ClickEvent, w: &mut Window, cx: &mut Context<SettingsView>) {
    toggle_open("views")(this, e, w, cx)
}

/// Opens or closes the summarised table `name` (settings frames, D147).
fn toggle_open(name: &'static str) -> impl Fn(&mut SettingsView, &gpui::ClickEvent, &mut Window, &mut Context<SettingsView>) + 'static {
    move |this, _, _, cx| {
        this.open_popup = if this.open_popup.as_deref() == Some(name) { None } else { Some(name.into()) };
        cx.notify();
    }
}

/// A table's one-line summary; clicking it opens the table.
fn summary_line(t: &Theme, id: String, what: String) -> gpui::Stateful<gpui::Div> {
    let sel = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || sel.clone())
        .role(Role::Button)
        .aria_label(SharedString::from(what.clone()))
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(t.hsla("text.secondary"))
        .child(what)
}

/// The "Done" that closes an opened table.
fn collapse_link(t: &Theme, id: String) -> gpui::Stateful<gpui::Div> {
    let sel = id.clone();
    div().id(SharedString::from(id)).debug_selector(move || sel.clone()).role(Role::Button).aria_label("Done").cursor_pointer().text_size(px(12.)).text_color(t.hsla("text.tertiary")).child("Done")
}

/// A bordered button whose label is destructive.
fn danger_chip(t: &Theme, id: String, label: &'static str) -> gpui::Stateful<gpui::Div> {
    let sel = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || sel.clone())
        .role(Role::Button)
        .aria_label(label)
        .px(px(SPACING[2]))
        .py(px(SPACING[0]))
        .rounded(px(RADIUS_INPUT))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .cursor_pointer()
        .child(text(t, label, "critical.text", "font.ui"))
}

/// A path with the home folder written `~`, as Finder and the frames do.
pub fn tilde(p: &std::path::Path) -> String {
    let s = p.display().to_string();
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && s.starts_with(&h) => format!("~{}", &s[h.len()..]),
        _ => s,
    }
}

/// A macOS switch: accent track when on, a white knob in both states.
fn switch(t: &Theme, id: String, label: impl Into<SharedString>, on: bool, disabled: bool) -> gpui::Stateful<gpui::Div> {
    let sel = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || sel.clone())
        .role(Role::Switch)
        .aria_label(label.into())
        .w(px(34.))
        .h(px(20.))
        .rounded(px(10.))
        .bg(if on { t.accent_hsla(AccentRole::DefaultButton) } else { t.hsla("border.strong") })
        .when(disabled, |d| d.opacity(0.4))
        .flex()
        .when(on, |d| d.justify_end())
        .p(px(2.))
        .child(div().w(px(16.)).h(px(16.)).rounded(px(8.)).bg(gpui::white()).shadow_sm())
        .when(!disabled, |d| d.cursor_pointer())
}

impl SettingsView {
    fn settings(&self) -> Settings {
        self.shared.borrow().settings.clone()
    }

    fn toolbar(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = div().id("settings-panes").debug_selector(|| "settings-panes".into()).role(Role::TabList).aria_label("Settings panes").flex().flex_row().justify_center().gap(px(4.));
        for p in Pane::ALL {
            let on = p == self.pane;
            let id = format!("pane-{}", p.id());
            let sel = id.clone();
            let ico = format!("pane-icon-{}", p.id());
            tabs = tabs.child(
                div()
                    .id(SharedString::from(id))
                    .debug_selector(move || sel.clone())
                    .role(Role::Tab)
                    .aria_label(p.title())
                    // The frame's Pane Tab: 74 × 43 with eleven panes (D180), an 18 pt
                    // icon over a 10/12 label, raised when chosen.
                    .w(px(74.))
                    .h(px(43.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(3.))
                    .rounded(px(7.))
                    .when(on, |d| d.bg(t.hsla("bg.raised")))
                    .cursor_pointer()
                    .child(div().debug_selector(move || ico.clone()).child(crate::icons::icon(pane_icon(p), 18.0, if on { t.accent_hsla(AccentRole::DefaultButton) } else { t.hsla("text.secondary") })))
                    .child(div().whitespace_nowrap().text_size(px(10.)).line_height(px(12.)).font_weight(gpui::FontWeight(400.)).text_color(t.hsla(if on { "text.primary" } else { "text.secondary" })).probe(format!("pane-label-{}", p.id())).child(p.short()))
                    .on_click(cx.listener(move |this, _, window, cx| this.select_pane(p, window, cx))),
            );
        }
        let focused = self.editing.is_none();
        let sel = t.accent_hsla(AccentRole::Selection).opacity(0.35);
        let q = if self.query.text.is_empty() && !focused {
            div().text_size(px(12.)).text_color(t.hsla("text.tertiary")).child("Search")
        } else if self.query.text.is_empty() {
            // Focused and empty: the caret, then the placeholder.
            div().flex().items_center().child(div().debug_selector(|| "settings-caret".into()).w(px(1.)).h(px(13.)).bg(t.hsla("text.primary"))).child(div().text_size(px(12.)).text_color(t.hsla("text.tertiary")).child("Search"))
        } else {
            let colour = t.hsla("text.primary");
            crate::views::textline::buffer(&self.query, focused.then_some(colour), 13., "settings-caret", sel, |s| div().text_size(px(12.)).text_color(colour).child(s))
        };
        // The title row: the pane's name centred as the window title, the
        // settings search (REQ-SET-05) at its right.
        // The frame's toolbar: 10 pt down, the 16 pt title row, 8 pt, the tabs.
        // The title sits between the traffic lights' 52 pt and a balancing
        // 52 pt, centred in what is left (the frame's Title Row).
        let title = div()
            .w_full()
            .h(px(16.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(div().w(px(52.)).flex_none())
            .child(div().flex_1().text_center().text_size(px(13.)).line_height(px(16.)).font_weight(gpui::FontWeight(600.)).text_color(t.hsla("text.primary")).probe("settings-title").child(self.pane.title()))
            .child(div().w(px(52.)).flex_none());
        let search = 
                div()
                    .id("settings-search")
                    .debug_selector(|| "settings-search".into())
                    .role(Role::SearchInput)
                    .aria_label("Search settings")
                    .absolute()
                    .right(px(14.))
                    .top(px(5.))
                    .w(px(150.))
                    .h(px(22.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(6.))
                    .bg(t.hsla("bg.raised"))
                    .border_1()
                    .border_color(if focused { t.accent_hsla(AccentRole::FocusRing) } else { t.hsla("border.subtle") })
                    .child(crate::icons::icon("search", 11.0, t.hsla("text.tertiary")))
                    .child(q)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.leave_edit(cx);
                        cx.notify();
                    }));
        div()
            .id("settings-toolbar")
            .debug_selector(|| "settings-toolbar".into())
            .relative()
            .flex_none()
            .h(px(TOOLBAR_H))
            .pt(px(10.))
            .px(px(16.))
            .gap(px(8.))
            .flex()
            .flex_col()
            .items_center()
            .child(search)
            .bg(t.hsla("bg.toolbar"))
            .border_b_1()
            .border_color(t.hsla("border.subtle"))
            .child(title)
            .child(tabs)
            .into_any_element()
    }

    fn row(&self, t: &Theme, c: &Control, label: AnyElement, control: AnyElement) -> gpui::Div {
        let id = c.row_id();
        // Rows sit on hairlines (settings frames).
        let mut col = div().flex().flex_col().py(px(6.)).border_b_1().border_color(t.hsla("border.subtle"));
        // A table control (the shortcut list) takes the row's full width
        // under its label rather than squeezing into the control column.
        if c.pane == Pane::Keyboard && c.label == "Shortcuts" {
            col = col.gap(px(6.)).child(label).child(div().w_full().child(control));
        } else if c.pane == Pane::SignaturesCompose && c.label == "Signatures" {
            // The signature table takes the row's width under its label (D174).
            let note = text(t, "Added to new mail, replies and forwards", "text.secondary", "font.footer").debug_selector(|| "signatures-note".into());
            col = col
                .gap(px(4.))
                .child(div().flex().flex_row().items_center().justify_between().gap(px(SPACING[3])).min_h(px(ROW_H - 12.)).child(div().flex_1().child(label)).child(note))
                .child(div().w_full().child(control));
        } else {
            col = col.child(div().flex().flex_row().items_center().justify_between().gap(px(SPACING[3])).min_h(px(ROW_H - 12.)).child(div().flex_1().child(label)).child(control));
        }
        if let Some(hp) = c.help {
            col = col.child(text(t, hp, "text.secondary", "font.footer"));
        }
        if self.kb_control().is_some_and(|k| k.row_id() == id) {
            let ring = div().rounded(px(RADIUS_INPUT)).border_2().border_color(t.accent_hsla(AccentRole::FocusRing)).px(px(SPACING[1])).debug_selector(|| "settings-kb-focus".into());
            return ring.child(col.debug_selector(move || id.clone()));
        }
        col.debug_selector(move || id.clone())
    }

    /// The control of a row, greyed when nothing can change it.
    fn control(&self, t: &Theme, c: &'static Control, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        let drawn = self.live_control(t, c, s, cx);
        if control_disabled(c) { greyed(drawn, c.row_id()) } else { drawn }
    }

    /// The control for a keyed setting, drawn from its kind.
    fn live_control(&self, t: &Theme, c: &'static Control, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        let Some(key) = c.key else { return self.special(t, c, s, cx) };
        let v = c.value(s).unwrap_or(Value::Null);
        match c.kind {
            Kind::Toggle => {
                let on = v.as_bool().unwrap_or(false);
                switch(t, format!("ctl-{key}"), c.label, on, false)
                    .on_click(cx.listener(move |this, _, _, cx| this.set(key, Value::Bool(!on), cx)))
                    .into_any_element()
            }
            // Accent colour is a row of swatches (settings-appearance frame);
            // Follow system is the hollow one at the end.
            Kind::Popup(_) if key == "appearance.accent" => {
                let mut row = div().id("ctl-appearance.accent").debug_selector(|| "ctl-appearance.accent".into()).role(Role::RadioGroup).aria_label(c.label).flex().flex_row().items_center().gap(px(6.));
                for (i, (ov, title)) in c.options().into_iter().enumerate() {
                    let on = ov == v;
                    let fill = ov.as_str().and_then(crate::theme::accent_set).map(|a| crate::theme::to_hsla(if t.dark() { a.dark_fill } else { a.light_fill }));
                    let sel = format!("opt-{key}-{i}");
                    let sel2 = sel.clone();
                    row = row.child(
                        div()
                            .id(SharedString::from(sel))
                            .debug_selector(move || sel2.clone())
                            .role(Role::RadioButton)
                            .aria_label(title)
                            .size(px(16.))
                            .rounded(px(8.))
                            .map(|d| match fill {
                                Some(f) => d.bg(f),
                                None => d.border_1().border_color(t.hsla("text.tertiary")),
                            })
                            .when(on, |d| d.border_2().border_color(t.hsla("text.primary")))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| this.set(key, ov.clone(), cx))),
                    );
                }
                row.into_any_element()
            }
            // Radio choices draw as a pop-up, as in the settings frames (D147).
            Kind::Popup(_) | Kind::Radio(_) => {
                let title = c.value_title(s).map(str::to_string).unwrap_or_else(|| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()));
                let open = self.open_popup.as_deref() == Some(key);
                let mut col = div().flex().flex_col().items_end();
                let button = popup_button(t, format!("ctl-{key}"), title);
                col = col.child(button.on_click(cx.listener(move |this, _, _, cx| {
                    this.open_popup = if this.open_popup.as_deref() == Some(key) { None } else { Some(key.to_string()) };
                    cx.notify();
                })));
                if open {
                    let mut list = div().id(SharedString::from(format!("popup-{key}"))).role(Role::ListBox).aria_label(c.label).flex().flex_col().bg(t.hsla("bg.raised")).border_1().border_color(t.hsla("border.subtle")).rounded(px(RADIUS_INPUT));
                    for (i, (ov, title)) in c.options().into_iter().enumerate() {
                        let on = ov == v;
                        list = list.child(chip(t, format!("opt-{key}-{i}"), title, on).role(Role::ListBoxOption).on_click(cx.listener(move |this, _, _, cx| this.set(key, ov.clone(), cx))));
                    }
                    col = col.child(list);
                }
                col.into_any_element()
            }
            Kind::Segmented(_) => {
                let mut g = track(t).id(SharedString::from(format!("ctl-{key}"))).role(Role::RadioGroup).aria_label(c.label);
                for (i, (ov, title)) in c.options().into_iter().enumerate() {
                    let on = ov == v;
                    let el = segment(t, format!("opt-{key}-{i}"), title, on);
                    g = g.child(el.role(Role::RadioButton).on_click(cx.listener(move |this, _, _, cx| this.set(key, ov.clone(), cx))));
                }
                g.into_any_element()
            }
            Kind::Stepper { min, max, step } => {
                let n = v.as_i64().unwrap_or(min);
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACING[2]))
                    .child(chip(t, format!("dec-{key}"), "−", false).when(n > min, |d| d.on_click(cx.listener(move |this, _, _, cx| this.set(key, Value::from(n - step), cx)))))
                    .child(text(t, n.to_string(), "text.primary", "font.ui").debug_selector(move || format!("val-{key}")))
                    .child(chip(t, format!("inc-{key}"), "+", false).when(n < max, |d| d.on_click(cx.listener(move |this, _, _, cx| this.set(key, Value::from(n + step), cx)))))
                    .into_any_element()
            }
            Kind::Slider { min, max, step } => {
                let n = v.as_f64().unwrap_or(min);
                let frac = ((n - min) / (max - min)).clamp(0.0, 1.0) as f32;
                let shown = if step < 1.0 { format!("{n:.2}") } else { format!("{n:.0}") };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACING[2]))
                    .child(chip(t, format!("dec-{key}"), "−", false).on_click(cx.listener(move |this, _, _, cx| this.set(key, Value::from(n - step), cx))))
                    .child(
                        div()
                            .id(SharedString::from(format!("ctl-{key}")))
                            .role(Role::Slider)
                            .aria_label(c.label)
                            .w(px(120.))
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(t.hsla("border.strong"))
                            .child(div().w(px(120. * frac)).h(px(4.)).rounded(px(2.)).bg(t.accent_hsla(AccentRole::DefaultButton))),
                    )
                    .child(text(t, shown, "text.primary", "font.ui").debug_selector(move || format!("val-{key}")))
                    .child(chip(t, format!("inc-{key}"), "+", false).on_click(cx.listener(move |this, _, _, cx| this.set(key, Value::from(n + step), cx))))
                    .into_any_element()
            }
            Kind::Text | Kind::Path => self.text_field(t, EditTarget::Key(key), v.as_str().unwrap_or(""), c.label, cx),
            _ => text(t, v.to_string(), "text.secondary", "font.ui").into_any_element(),
        }
    }

    fn text_field(&self, t: &Theme, target: EditTarget, value: &str, label: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let editing = self.editing.as_ref().filter(|(e, _)| *e == target).map(|(_, b)| b.clone());
        let id = format!("field-{target:?}").replace(|c: char| !c.is_ascii_alphanumeric(), "-");
        let sel = id.clone();
        let init = value.to_string();
        let left = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| this.leave_edit(cx));
        let shown = match &editing {
            Some(b) => {
                let f = t.font("font.ui");
                let colour = t.hsla("text.primary");
                crate::views::textline::buffer(b, Some(colour), f.line as f32 - 2., "settings-caret", t.accent_hsla(AccentRole::Selection).opacity(0.35), |s| text(t, s, "text.primary", "font.ui"))
                    .font_family(f.family)
            }
            None => text(t, value.to_string(), "text.primary", "font.ui"),
        };
        div()
            .id(SharedString::from(id))
            .debug_selector(move || sel.clone())
            .role(Role::TextInput)
            .aria_label(label)
            .min_w(px(160.))
            .px(px(SPACING[2]))
            .rounded(px(RADIUS_INPUT))
            .bg(t.hsla("bg.raised"))
            .border_1()
            .border_color(if editing.is_some() { t.accent_hsla(AccentRole::FocusRing) } else { t.hsla("border.subtle") })
            .cursor_text()
            .child(shown)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.begin_edit(target.clone(), &init, cx);
            }))
            .when(editing.is_some(), |d| d.on_mouse_down_out(left))
            .into_any_element()
    }

    /// The app that opens mail links, and "Make Default" while that is not Fini.
    fn default_mail(&self, t: &Theme, info: impl Fn(String) -> AnyElement) -> AnyElement {
        let s = self.shared.borrow();
        let name = s.default_mail.as_ref().map_or_else(|| "Not set".into(), |m| m.name.clone());
        let row = div().flex().flex_row().items_center().gap(px(SPACING[2])).child(div().debug_selector(|| "default-mail-app".into()).child(info(name)));
        if s.is_default_mail() {
            return row.into_any_element();
        }
        let button = control_box(t, "Make Default").id("make-default-mail").debug_selector(|| "make-default-mail".into());
        let button = button.role(Role::Button).aria_label("Make Default").cursor_pointer().on_click(|_, _, cx| crate::platform::default_mail::make(cx));
        row.child(button).into_any_element()
    }

    /// Controls without a generic key.
    fn special(&self, t: &Theme, c: &'static Control, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        // Long values (paths) end in an ellipsis rather than pushing the label.
        let info = |v: String| text(t, v, "text.secondary", "font.ui").max_w(px(380.)).truncate().into_any_element();
        match (c.pane, c.label) {
            // Drawn here only by a search: an account's settings belong to an account.
            (Pane::Accounts, _) => info("In the Accounts pane, for each account".into()),
            (Pane::General, "Default mail app") => self.default_mail(t, info),
            (Pane::AgentsMcp, "Local socket and stdio") => info("Unix socket mcp.sock, mode 0600 · stdio".into()),
            (Pane::AgentsMcp, "Agent label prefix") => info("ai/".into()),
            (Pane::PrivacySecurity, "Encrypt local mail cache") => info("On: key stored in Keychain".into()),
            (Pane::PrivacySecurity, "Usage analytics") => info("Fini collects no usage analytics.".into()),
            (Pane::Advanced, "Data folder") => info(tilde(&Self::store(cx).borrow().dir())),
            (Pane::Advanced, "Settings file") => info(tilde(&Self::store(cx).borrow().path())),
            // Search results name them; the pane itself has the rows.
            (Pane::Calendar, _) => info("In the Calendar pane".into()),
            (Pane::Notifications, "Allow notifications") => info(if s.accounts.is_empty() { "Not asked until the first account is added".into() } else { "See System Settings".into() }),
            (Pane::InboxTriage, "Views in the sidebar") => self.views_table(t, s, cx),
            (Pane::InboxTriage, "Screener") => self.per_account_toggles(t, s, "screener", |s, id| s.screener_on(id), |s, id, on| s.set_screener(id, on), cx),
            (Pane::InboxTriage, "Possibly-critical keywords") => self.keywords(t, s, cx),
            (Pane::InboxTriage, "Rules…") => chip(t, "rules-open", "Rules…", false)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.rule = Some(RuleDraft { field: Field::Header, header: "List-Id".into(), value: String::new(), class: MailClass::Notification });
                    this.preview = None;
                    cx.notify();
                }))
                .into_any_element(),
            (Pane::Notifications, "Per-account") => self.per_account_toggles(
                t,
                s,
                "notify",
                |s, id| s.notify.accounts.get(id).copied().unwrap_or(true),
                |s, id, on| {
                    s.notify.accounts.insert(id.into(), on);
                },
                cx,
            ),
            (Pane::PrivacySecurity, "Also load for people I have written to") => self.per_account_toggles(
                t,
                s,
                "sentto",
                |s, id| s.account(id).is_some_and(|a| a.remote_content_sent_to),
                |s, id, on| {
                    if let Some(a) = s.account_mut(id) {
                        a.remote_content_sent_to = on;
                    }
                },
                cx,
            ),
            (Pane::PrivacySecurity, "Remote content exceptions") => self.exceptions(t, s, cx),
            (Pane::SignaturesCompose, "Signatures") => self.signatures(t, s, cx),
            (Pane::Keyboard, "Shortcuts") => self.shortcuts(t, cx),
            (Pane::Keyboard, "Conflicts") => {
                let list: Vec<String> = self.conflicts.iter().map(|(_, c)| c.marker()).collect();
                info(if list.is_empty() { "None".into() } else { list.join(" · ") })
            }
            (Pane::Keyboard, "Restore Preset Shortcuts") => chip(t, "restore-shortcuts", "Restore Preset Shortcuts", false)
                .on_click(cx.listener(|this, _, _, cx| {
                    let path = cx.global::<SettingsGlobal>().keymap_path.clone();
                    this.error = keys::restore_preset(&path).err().map(|e| e.to_string());
                    this.conflicts.clear();
                    cx.notify();
                }))
                .into_any_element(),
            (_, label) if matches!(c.kind, Kind::Button) && (label.starts_with("Reset All") || label.starts_with("Remove")) => danger_chip(t, format!("btn-{}", c.row_id()), label).into_any_element(),
            (_, label) if matches!(c.kind, Kind::Button) => chip(t, format!("btn-{}", c.row_id()), label, false).into_any_element(),
            _ => info(String::new()),
        }
    }

    fn views_table(&self, t: &Theme, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        // One line ("all on", "8 of 10 on") that opens to the checklist
        // (settings-inbox-and-triage frame, D147).
        let open = self.open_popup.as_deref() == Some("views");
        if !open {
            let n = VIEWS.iter().filter(|(id, _)| s.inbox.views.iter().any(|v| v == id)).count();
            let what = if n == VIEWS.len() { "all on".to_string() } else { format!("{n} of {} on", VIEWS.len()) };
            return div()
                .id("views-summary")
                .debug_selector(|| "views-summary".into())
                .role(Role::Button)
                .aria_label(SharedString::from(format!("Views in the sidebar: {what}")))
                .cursor_pointer()
                .text_size(px(12.5))
                .text_color(t.hsla("text.secondary"))
                .child(what)
                .on_click(cx.listener(toggle_views))
                .into_any_element();
        }
        let mut col = div().flex().flex_col().items_end();
        col = col.child(div().id("views-collapse").debug_selector(|| "views-collapse".into()).cursor_pointer().text_size(px(12.)).text_color(t.hsla("text.tertiary")).child("Done").on_click(cx.listener(toggle_views)));
        for (id, title) in VIEWS {
            let on = s.inbox.views.iter().any(|v| v == id);
            let locked = id == "inbox";
            col = col.child(chip(t, format!("view-{id}"), format!("{} {title}", if on { "☑" } else { "☐" }), on).role(Role::CheckBox).when(!locked, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.edit(cx, |s| {
                        if s.inbox.views.iter().any(|v| v == id) {
                            s.inbox.views.retain(|v| v != id);
                        } else {
                            let order: Vec<&str> = VIEWS.iter().map(|v| v.0).collect();
                            s.inbox.views.push(id.into());
                            s.inbox.views.sort_by_key(|v| order.iter().position(|o| o == v));
                        }
                        Ok(())
                    })
                }))
            }));
        }
        col.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn per_account_toggles(
        &self,
        t: &Theme,
        s: &Settings,
        prefix: &'static str,
        get: fn(&Settings, &str) -> bool,
        set: fn(&mut Settings, &str, bool),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if s.accounts.is_empty() {
            return text(t, "No accounts", "text.tertiary", "font.ui").into_any_element();
        }
        // One line naming the accounts it is on for; opens to the checklist.
        if self.open_popup.as_deref() != Some(prefix) {
            let on: Vec<String> = s.accounts.iter().filter(|a| get(s, &a.id)).map(|a| fini_core::account::brief_name(&s.shown_name_of(&a.id))).collect();
            let what = if on.is_empty() {
                "Off for every account".to_string()
            } else if on.len() == s.accounts.len() {
                "On for every account".to_string()
            } else {
                format!("On for {}", on.join(", "))
            };
            return summary_line(t, format!("{prefix}-summary"), what).on_click(cx.listener(toggle_open(prefix))).into_any_element();
        }
        let mut col = div().flex().flex_col().items_end();
        col = col.child(collapse_link(t, format!("{prefix}-collapse")).on_click(cx.listener(toggle_open(prefix))));
        for a in &s.accounts {
            let on = get(s, &a.id);
            let id = a.id.clone();
            col = col.child(chip(t, format!("{prefix}-{}", a.id), format!("{} {}", if on { "☑" } else { "☐" }, name_then_address(s, a)), on).role(Role::CheckBox).on_click(cx.listener(
                move |this, _, _, cx| {
                    let id = id.clone();
                    this.edit(cx, move |s| {
                        set(s, &id, !on);
                        Ok(())
                    })
                },
            )));
        }
        col.into_any_element()
    }

    fn keywords(&self, t: &Theme, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        if self.open_popup.as_deref() != Some("keywords") {
            let kw = &s.inbox.possibly_critical_keywords;
            let what = if kw.is_empty() { "None".to_string() } else { kw.join(", ") };
            return summary_line(t, "keywords-summary".into(), what).max_w(px(320.)).truncate().on_click(cx.listener(toggle_open("keywords"))).into_any_element();
        }
        let mut col = div().flex().flex_col().items_end().gap(px(SPACING[0]));
        col = col.child(collapse_link(t, "keywords-collapse".into()).on_click(cx.listener(toggle_open("keywords"))));
        for (i, w) in s.inbox.possibly_critical_keywords.iter().enumerate() {
            let w2 = w.clone();
            col = col.child(div().flex().flex_row().gap(px(SPACING[1])).child(text(t, w.clone(), "text.primary", "font.ui")).child(chip(t, format!("kw-remove-{i}"), "−", false).on_click(
                cx.listener(move |this, _, _, cx| {
                    let w = w2.clone();
                    this.edit(cx, move |s| {
                        s.inbox.possibly_critical_keywords.retain(|x| *x != w);
                        Ok(())
                    })
                }),
            )));
        }
        col.child(self.text_field(t, EditTarget::NewKeyword, "", "Add keyword", cx)).into_any_element()
    }

    fn exceptions(&self, t: &Theme, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        if s.privacy.remote_content_exceptions.is_empty() {
            return text(t, "None", "text.tertiary", "font.ui").into_any_element();
        }
        let mut col = div().id("exceptions").debug_selector(|| "exceptions".into()).role(Role::Table).aria_label("Remote content exceptions").flex().flex_col().items_end();
        for (i, e) in s.privacy.remote_content_exceptions.iter().enumerate() {
            let kind = if e.kind == "domain" { "Domain" } else { "Sender" };
            let acct = fini_core::account::brief_name(&s.shown_name_of(&e.account));
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(SPACING[2]))
                    .debug_selector(move || format!("exception-{i}"))
                    .child(text(t, format!("{kind} · {} · {acct} · {}", e.value, e.added), "text.primary", "font.ui"))
                    .child(chip(t, format!("exception-remove-{i}"), "−", false).on_click(cx.listener(move |this, _, _, cx| {
                        this.edit(cx, move |s| {
                            s.remove_remote_exception(i);
                            Ok(())
                        })
                    }))),
            );
        }
        col.into_any_element()
    }

    /// Signatures (D175, REQ-SET-13): every account's From addresses, each
    /// with its signature drawn as recipients will see it and an Edit
    /// button; the row being edited opens the editor in place.
    fn signatures(&self, t: &Theme, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        let table = s.signature_table();
        if table.is_empty() {
            return text(t, "Add an account to write its signatures", "text.tertiary", "font.ui").into_any_element();
        }
        let images = crate::compose::sig_images::SigImages::new(crate::compose::sig_images::dir_for(Self::store(cx).borrow().dir()));
        let mut col = div().id("signatures").debug_selector(|| "signatures".into()).role(Role::Table).aria_label("Signatures").w_full().flex().flex_col().gap(px(2.));
        let mut last: Option<String> = None;
        for (i, (account, name, address, html)) in table.into_iter().enumerate() {
            if last.as_deref() != Some(account.as_str()) {
                let sel = format!("signature-account-{account}");
                col = col.child(text(t, name, "text.secondary", "font.footer").font_weight(gpui::FontWeight(600.)).pt(px(6.)).debug_selector(move || sel.clone()));
                last = Some(account.clone());
            }
            if self.sig_editor.as_ref().is_some_and(|e| e.account == account && e.address.eq_ignore_ascii_case(&address)) {
                col = col.child(self.signature_editor(t, i, &address, cx));
                continue;
            }
            let shown: AnyElement = if crate::compose::signature::is_empty(Some(&html)) {
                text(t, "No signature", "text.tertiary", "font.ui").into_any_element()
            } else {
                signature_picture(t, &html, &images, format!("signature-preview-{i}")).into_any_element()
            };
            let (acc, addr, init) = (account.clone(), address.clone(), html.clone());
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(SPACING[3]))
                    .py(px(4.))
                    .debug_selector(move || format!("signature-{i}"))
                    .child(text(t, address.clone(), "text.primary", "font.ui").w(px(220.)).flex_none().truncate().pt(px(4.)))
                    .child(div().flex_1().min_w_0().child(shown))
                    .child(chip(t, format!("sig-edit-{i}"), "Edit", false).on_click(cx.listener(move |this, _, window, cx| {
                        this.open_signature_editor(&acc, &addr, &init, window, cx);
                    }))),
            );
        }
        col.into_any_element()
    }

    /// The signature editor (D175): Gmail's toolbar and the signature as it
    /// will look, in a web view, then Cancel and Save.
    fn signature_editor(&self, t: &Theme, i: usize, address: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some(ed) = self.sig_editor.as_ref() else { return div().into_any_element() };
        let frame = div()
            .id("signature-editor-surface")
            .debug_selector(|| "signature-editor-surface".into())
            .role(Role::Group)
            .aria_label(SharedString::from(format!("Signature editor for {address}")))
            .w_full()
            .h(px(sig_editor::HEIGHT))
            .rounded(px(RADIUS_INPUT))
            .overflow_hidden()
            .bg(t.hsla("bg.raised"))
            .border_1()
            .border_color(t.accent_hsla(AccentRole::FocusRing))
            .relative()
            .child(canvas(|_, _, _| (), |bounds, _, _, _| sig_editor::note_surface(bounds)).absolute().top_0().left_0().size_full());
        let surface: AnyElement = match &ed.native {
            Some(nv) => frame.child(nv.clone()).into_any_element(),
            // No web view (tests, or a platform without one): the frame it would fill.
            None => frame.into_any_element(),
        };
        let mut col = div()
            .id(SharedString::from(format!("signature-editor-{i}")))
            .debug_selector(|| "signature-editor".into())
            .flex()
            .flex_col()
            .gap(px(SPACING[2]))
            .my(px(4.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.hsla("bg.sidebar"))
            .border_1()
            .border_color(t.hsla("border.subtle"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(text(t, format!("Signature for {address}"), "text.primary", "font.ui").font_weight(gpui::FontWeight(600.)).debug_selector(|| "signature-editor-title".into()))
                    .child(text(t, "Paste or drop a logo, or use Insert image", "text.tertiary", "font.footer").debug_selector(|| "signature-editor-hint".into())),
            )
            .child(surface);
        if let Some(e) = &ed.error {
            col = col.child(text(t, e.clone(), "text.secondary", "font.footer").debug_selector(|| "signature-editor-error".into()));
        }
        col.child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(SPACING[2]))
                .child(chip(t, "sig-cancel", "Cancel", false).on_click(cx.listener(|this, _, window, cx| this.cancel_signature(window, cx))))
                .child(chip(t, "sig-save", "Save", true).on_click(cx.listener(|this, _, window, cx| this.save_signature(window, cx)))),
        )
        .into_any_element()
    }

    fn shortcuts(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let km: Keymap = self.shared.borrow().keymap.clone();
        let mut cmds: Vec<String> = crate::keymap::known_commands().iter().filter(|c| !crate::commands::UNSHIPPED.contains(&c.as_str())).cloned().collect();
        let typing = self.editing.as_ref().filter(|(e, _)| *e == EditTarget::ShortcutFilter).map(|(_, b)| b.text.clone());
        let f = typing.unwrap_or_else(|| self.shortcut_filter.clone()).to_lowercase();
        cmds.retain(|c| f.is_empty() || c.contains(&f) || crate::commands::title(c).to_lowercase().contains(&f));
        let mut col = div().id("shortcuts").debug_selector(|| "shortcuts".into()).role(Role::Table).aria_label("Shortcuts").w_full().flex().flex_col();
        col = col.child(div().pb(px(6.)).child(self.text_field(t, EditTarget::ShortcutFilter, &self.shortcut_filter.clone(), "Filter shortcuts", cx)));
        for c in cmds.into_iter().take(12) {
            let keys = km.shortcut_label(&c).unwrap_or_else(|| "—".into());
            let rec = self.recording.as_deref() == Some(c.as_str());
            let marker: Vec<String> = self.conflicts.iter().filter(|(x, _)| *x == c).map(|(_, k)| k.marker()).collect();
            let c2 = c.clone();
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACING[2]))
                    .py(px(4.))
                    .border_b_1()
                    .border_color(t.hsla("border.subtle"))
                    .child(div().flex_1().min_w_0().text_size(px(12.5)).text_color(t.hsla("text.secondary")).child(crate::commands::title(&c)))
                    .child(chip(t, format!("bind-{c}"), if rec { "Type keys…".into() } else { keys }, rec).on_click(cx.listener(move |this, _, window, cx| {
                        this.recording = Some(c2.clone());
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })))
                    .when(!marker.is_empty(), |d| d.child(text(t, marker.join(" · "), "warning.text", "font.footer").debug_selector(move || format!("conflict-{c}")))),
            );
        }
        col.into_any_element()
    }

    /// Settings › Accounts as the settings-accounts frame draws it (P6,
    /// 2026-12-16): the chosen account's settings as full-width rows on
    /// hairlines, Status among them, then the account chooser (drag to
    /// reorder, + and −) under the rows. The frame draws one account and no
    /// chooser; the chooser sits below its last row so the rows keep the
    /// frame's places.
    fn accounts_pane(&self, t: &Theme, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        // Adding an account takes the whole pane, as the onboarding frames
        // draw it as a window of its own (D151).
        if let Some(a) = &self.adding {
            return self.add_account_sheet(t, a, cx);
        }
        let mut list = div().id("accounts-list").debug_selector(|| "accounts-list".into()).role(Role::List).aria_label("Accounts").flex().flex_row().flex_wrap().items_center().gap(px(6.));
        for (i, a) in s.accounts.iter().enumerate() {
            let sel = self.selected_account.as_deref() == Some(a.id.as_str());
            let id = a.id.clone();
            let id2 = a.id.clone();
            let colour = t.account_color((a.color as usize).saturating_sub(1));
            let drag = DraggedAccount { id: a.id.clone(), label: fini_core::account::brief_name(&s.shown_name_of(&a.id)).into() };
            let rowsel = format!("account-row-{}", a.id);
            let marker = format!("account-marker-{}", a.id);
            list = list.child(
                div()
                    .id(SharedString::from(rowsel.clone()))
                    .debug_selector(move || rowsel.clone())
                    .role(Role::ListItem)
                    .aria_label(name_then_address(s, a))
                    .aria_selected(sel)
                    .h(px(23.))
                    .px(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t.hsla("border.subtle"))
                    .bg(if sel { t.accent_hsla(AccentRole::Selection) } else { t.hsla("bg.raised") })
                    .cursor_pointer()
                    .child(div().w(px(8.)).h(px(8.)).rounded(px(4.)).bg(crate::theme::to_hsla(colour)).debug_selector(move || marker.clone()))
                    .child(div().text_size(px(12.)).line_height(px(15.)).max_w(px(160.)).truncate().text_color(t.hsla("text.primary")).child(s.shown_name_of(&a.id)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_account = Some(id.clone());
                        this.removing = None;
                        cx.notify();
                    }))
                    .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
                    .drag_over::<DraggedAccount>(|st, _, _, _| st.bg(gpui::transparent_black()))
                    .on_drop(cx.listener(move |this, d: &DraggedAccount, _, cx| {
                        if d.id != id2 {
                            this.drop_account(&d.id, i + 1, cx);
                        }
                    })),
            );
        }
        let sel = self.selected_account.clone().filter(|id| s.account(id).is_some());
        list = list
            .child(acct_button(t, "account-add".into(), "+", false).aria_label("Add Account…").on_click(cx.listener(|this, _, _, cx| this.open_add_account(cx))))
            .child(acct_button(t, "account-remove".into(), "−", false).aria_label("Remove Account…").when_some(sel, |d, id| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    copies::look(&this.shared, &id);
                    this.removing = Some(id.clone());
                    cx.notify();
                }))
            }));
        let chooser = div()
            .id("account-chooser")
            .debug_selector(|| "account-chooser".into())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .pt(px(16.))
            .child(list)
            .child(
                div()
                    .id("restore-defaults")
                    .debug_selector(|| "restore-defaults".into())
                    .role(Role::Button)
                    .aria_label("Restore Defaults")
                    .flex_none()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(t.hsla("text.secondary"))
                    .child("Restore Defaults")
                    .on_click(cx.listener(|this, _, _, cx| this.restore_defaults(cx))),
            );
        let detail = if let Some(id) = self.removing.clone() {
            self.remove_confirm(t, s, id, cx)
        } else {
            match self.selected_account.as_deref().and_then(|id| s.account(id)) {
                Some(a) => self.account_detail(t, s, a.clone(), cx),
                None => div().py(px(8.)).child(text(t, self.account_note.clone().unwrap_or_else(|| "Add an account with +".into()), "text.tertiary", "font.ui")).into_any_element(),
            }
        };
        let note = text(t, format!("Greyed settings: {}.", schema::NOT_YET.to_lowercase()), "text.secondary", "font.footer").pt(px(8.)).debug_selector(|| "accounts-not-yet".into());
        div().flex().flex_col().child(detail).child(chooser).child(note).into_any_element()
    }

    fn account_detail(&self, t: &Theme, s: &Settings, a: crate::settings::model::AccountSettings, cx: &mut Context<Self>) -> AnyElement {
        let id = a.id.clone();
        // Each line is named for the parity manifests: `set-row-…`, `set-label-…`
        // after the schema's row id ("Full Resync…" → `full-resync-`). The
        // frame's Setting Row: 8 pt above and below, 16 pt between the label
        // and its control, a hairline under it; 13/16 labels.
        let line = |label: &'static str, ctl: AnyElement| {
            let key = label.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "-");
            let row = format!("set-row-{key}");
            div()
                .debug_selector(move || row.clone())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(16.))
                // The frame strokes its hairline inside the row; GPUI's border
                // adds to the box, so the bottom padding gives that 1 pt back.
                .pt(px(8.))
                .pb(px(7.))
                .border_b_1()
                .border_color(t.hsla("border.subtle"))
                .child(div().flex_1().min_w_0().text_size(px(13.)).line_height(px(16.)).font_weight(gpui::FontWeight(400.)).text_color(t.hsla("text.primary")).probe(format!("set-label-{key}")).child(label))
                .child(div().flex_none().flex().justify_end().child(ctl))
        };
        let mut col = div().flex().flex_col();
        col = col.child(line("Description", self.box_field(t, EditTarget::AccountName(id.clone()), &a.shown_name(), "Description", cx)));
        let mut sw = div().id("swatches").role(Role::RadioGroup).aria_label("Colour").flex().flex_row().gap(px(6.));
        for (n, ac) in ACCOUNT_COLORS.iter().enumerate() {
            let num = n as u8 + 1;
            let on = a.color == num;
            let id2 = id.clone();
            let sel = format!("swatch-{}", ac.name);
            sw = sw.child(
                div()
                    .id(SharedString::from(sel.clone()))
                    .debug_selector(move || sel.clone())
                    .role(Role::RadioButton)
                    .aria_label(ac.name)
                    .w(px(16.))
                    .h(px(16.))
                    .rounded(px(8.))
                    .bg(crate::theme::to_hsla(t.account_color(n)))
                    .when(on, |d| d.border_2().border_color(t.hsla("text.primary")))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = id2.clone();
                        this.edit(cx, move |s| s.set_account_colour(&id, num))
                    })),
            );
        }
        col = col.child(line("Colour", sw.into_any_element()));
        // Ownership is a pop-up (settings-accounts frame).
        let owns = [(Ownership::Mine, "Mine"), (Ownership::Administered, "I administer this Workspace"), (Ownership::Client, "Client's Workspace")];
        let cur_own = owns.iter().find(|(o, _)| *o == a.ownership()).map(|(_, t)| *t).unwrap_or("Mine");
        let mut own = div().flex().flex_col().items_end().gap(px(4.));
        own = own.child(acct_popup(t, "ctl-ownership", cur_own).on_click(cx.listener(toggle_open("ownership"))));
        let own_open = self.open_popup.as_deref() == Some("ownership");
        for (o, title) in owns.into_iter().filter(|_| own_open) {
            let id2 = id.clone();
            own = own.child(chip(t, format!("ownership-{}", o.as_str()), title, a.ownership() == o).role(Role::RadioButton).on_click(cx.listener(move |this, _, _, cx| {
                let id = id2.clone();
                this.edit(cx, move |s| s.set_ownership(&id, o))
            })));
        }
        col = col.child(line("Ownership", own.into_any_element()));
        // The greyed rows keep the frame's height: one line under the chooser says why.
        let off = |label: &'static str, ctl: AnyElement| line(label, greyed(ctl, format!("set-row-{}", label.to_lowercase().replace(' ', "-"))));
        col = col.child(off("Include in unified views", switch(t, "acct-toggle-0".into(), "Include in unified views", a.unified, false).into_any_element()));
        col = col.child(off("Sync this account", switch(t, "acct-toggle-1".into(), "Sync this account", a.sync_enabled, false).into_any_element()));
        // Send-as: read from the provider (two quiet lines, as the frame's
        // Info Value), or aliases added by hand on Graph and IMAP accounts.
        let mut send_as = div().id("send-as").debug_selector(|| "send-as".into()).role(Role::Table).aria_label("Send-as addresses").flex().flex_col().items_end();
        if a.aliases_editable() {
            for (i, al) in a.aliases.iter().enumerate() {
                let addr = al.address.clone();
                let id2 = id.clone();
                send_as = send_as.child(div().flex().flex_row().gap(px(SPACING[1])).debug_selector(move || format!("send-as-{i}")).child(info(t, al.address.clone())).child(
                    chip(t, format!("alias-remove-{i}"), "−", false).on_click(cx.listener(move |this, _, _, cx| {
                        let (id, addr) = (id2.clone(), addr.clone());
                        this.edit(cx, move |s| {
                            s.remove_alias(&id, &addr);
                            Ok(())
                        })
                    })),
                ));
            }
            send_as = send_as.child(self.text_field(t, EditTarget::NewAlias(id.clone()), "", "Add alias", cx));
        } else {
            let id2 = id.clone();
            let mut addrs = div().w(px(320.)).flex().flex_row().justify_end().overflow_hidden().whitespace_nowrap();
            for (i, al) in a.send_as.iter().enumerate() {
                let sep = if i > 0 { ", " } else { "" };
                addrs = addrs.child(info(t, format!("{sep}{}", al.address)).debug_selector(move || format!("send-as-{i}")));
            }
            if a.send_as.is_empty() {
                addrs = addrs.child(info(t, "none loaded yet"));
            }
            send_as = send_as
                .child(
                    div().flex().flex_row().gap(px(4.)).child(info(t, format!("{}: read-only, from the provider ·", provider_name(&a.kind)))).child(
                        div()
                            .id("send-as-refresh")
                            .debug_selector(|| "send-as-refresh".into())
                            .role(Role::Button)
                            .aria_label("Refresh send-as addresses")
                            .cursor_pointer()
                            .text_size(px(12.))
                            .line_height(px(15.))
                            .text_color(t.accent_hsla(AccentRole::Link))
                            .child("Refresh")
                            .on_click(cx.listener(move |this, _, _, cx| this.refresh_send_as(&id2, cx))),
                    ),
                )
                .child(addrs);
        }
        col = col.child(line("Send-as addresses", send_as.into_any_element()));
        // The name each address is sent under, editable (D183).
        let mut names = div().flex().flex_col().items_end().gap(px(4.));
        for (i, addr) in a.from_addresses().into_iter().enumerate() {
            let name = a.from_name(&addr).unwrap_or_default();
            let field = self.box_field(t, EditTarget::FromName(id.clone(), addr.clone()), &name, format!("Name for {addr}"), cx);
            names = names.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(info(t, addr).font_weight(gpui::FontWeight(400.)).probe(format!("from-name-address-{i}")))
                    .child(div().debug_selector(move || format!("from-name-{i}")).child(field)),
            );
        }
        col = col.child(line("Name", names.into_any_element()));
        let (screened, id2) = (s.screener_on(&a.id), id.clone());
        let screener = switch(t, "acct-toggle-2".into(), "Screen first-time senders", screened, false).on_click(cx.listener(move |this, _, _, cx| {
            let id = id2.clone();
            this.edit(cx, move |s| {
                s.set_screener(&id, !screened);
                Ok(())
            })
        }));
        col = col.child(line("Screen first-time senders", screener.into_any_element()));
        col = col.child(off("Default From address", acct_popup(t, "ctl-from", &a.default_from()).into_any_element()));
        col = col.child(line("OAuth client", control_box(t, a.oauth_client.clone().unwrap_or_else(|| "The client used at sign-in".into())).into_any_element()));
        col = col.child(line("Status", div().w(px(320.)).flex().justify_end().child(info(t, account_status(&a))).debug_selector(|| "account-status".into()).into_any_element()));
        for (n, b) in ["Re-authenticate…", "Full Resync…", "Revoke Access and Remove…"].into_iter().enumerate() {
            let id2 = id.clone();
            // The destructive one reads in the critical colour (settings-accounts frame).
            let c = acct_button(t, format!("btn-{b}"), b, n == 2).on_click(cx.listener(move |this, _, _, cx| match n {
                0 => this.account_cmd(crate::integration::engine::Cmd::Reauth(fini_core::AccountId::new(id2.as_str())), "Signing in again in your browser…", cx),
                1 => this.account_cmd(crate::integration::engine::Cmd::FullResync(fini_core::AccountId::new(id2.as_str())), "Full resync started", cx),
                _ => {
                    copies::look(&this.shared, &id2);
                    this.removing = Some(id2.clone());
                    cx.notify();
                }
            }));
            col = col.child(line(b, c.into_any_element()));
        }
        if let Some(n) = &self.account_note {
            col = col.child(text(t, n.clone(), "text.secondary", "font.footer").debug_selector(|| "account-note".into()));
        }
        col.into_any_element()
    }

    /// A text field drawn as the frame's Control Box: 23 pt, 12/15 text.
    fn box_field(&self, t: &Theme, target: EditTarget, value: &str, label: impl Into<SharedString>, cx: &mut Context<Self>) -> AnyElement {
        let editing = self.editing.as_ref().filter(|(e, _)| *e == target).map(|(_, b)| b.clone());
        let id = format!("field-{target:?}").replace(|c: char| !c.is_ascii_alphanumeric(), "-");
        let sel = id.clone();
        let init = value.to_string();
        let left = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| this.leave_edit(cx));
        let b = match &editing {
            Some(buf) => {
                let colour = t.hsla("text.primary");
                control_box_of(t, crate::views::textline::buffer(buf, Some(colour), 14., "settings-caret", t.accent_hsla(AccentRole::Selection).opacity(0.35), |s| {
                    div().text_size(px(12.)).line_height(px(15.)).text_color(colour).whitespace_nowrap().child(s)
                }))
            }
            None => control_box(t, value.to_string()),
        };
        b
            .id(SharedString::from(id))
            .debug_selector(move || sel.clone())
            .role(Role::TextInput)
            .aria_label(label)
            .min_w(px(160.))
            .when(editing.is_some(), |d| d.border_color(t.accent_hsla(AccentRole::FocusRing)))
            .cursor_text()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.begin_edit(target.clone(), &init, cx);
            }))
            .when(editing.is_some(), |d| d.on_mouse_down_out(left))
            .into_any_element()
    }

    fn rule_sheet(&self, t: &Theme, r: &RuleDraft, cx: &mut Context<Self>) -> AnyElement {
        let mut fields = div().flex().flex_row().gap(px(SPACING[1]));
        for (f, title) in [(Field::Sender, "Sender"), (Field::Domain, "Domain"), (Field::Header, "Header"), (Field::Subject, "Subject"), (Field::Keyword, "Keyword")] {
            fields = fields.child(chip(t, format!("rule-field-{title}"), title, r.field == f).role(Role::RadioButton).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(r) = &mut this.rule {
                    r.field = f;
                }
                cx.notify();
            })));
        }
        let mut classes = div().flex().flex_row().gap(px(SPACING[1]));
        for c in MailClass::ALL {
            classes = classes.child(chip(t, format!("rule-class-{}", rules::class_title(c)), rules::class_title(c), r.class == c).role(Role::RadioButton).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(r) = &mut this.rule {
                    r.class = c;
                }
                cx.notify();
            })));
        }
        let mut sheet = div()
            .id("rule-sheet")
            .debug_selector(|| "rule-sheet".into())
            .role(Role::Dialog)
            .aria_label("Rules")
            .flex()
            .flex_col()
            .gap(px(SPACING[2]))
            .p(px(SPACING[4]))
            .bg(t.hsla("bg.raised"))
            .border_1()
            .border_color(t.hsla("border.subtle"))
            .rounded(px(RADIUS_INPUT))
            .child(text(t, "New rule", "text.primary", "font.ui.emphasis"))
            .child(fields)
            .when(r.field == Field::Header, |d| d.child(self.text_field(t, EditTarget::RuleHeader, &r.header, "Header name", cx)))
            .child(self.text_field(t, EditTarget::RuleValue, &r.value, "contains", cx))
            .child(classes)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(SPACING[2]))
                    .child(self.choice(t, "rule-preview", "Preview", cx))
                    .child(self.choice(t, "rule-cancel", "Cancel", cx)),
            );
        match &self.preview {
            Some(Ok(p)) => {
                let mut list = div().id("rule-preview-list").debug_selector(|| "rule-preview-list".into()).role(Role::List).aria_label("Matching messages").flex().flex_col();
                list = list.child(text(t, p.summary.clone(), "text.secondary", "font.footer").debug_selector(|| "rule-preview-summary".into()));
                for (i, row) in p.rows.iter().enumerate() {
                    list = list.child(
                        text(t, format!("{} — {} · {} → {}", row.subject, row.from, row.current, row.new), if row.changes { "text.primary" } else { "text.secondary" }, "font.ui")
                            .debug_selector(move || format!("rule-preview-row-{i}")),
                    );
                }
                sheet = sheet.child(list);
            }
            Some(Err(e)) => sheet = sheet.child(text(t, e.clone(), "critical.text", "font.ui")),
            None => {}
        }
        sheet.into_any_element()
    }

    fn body(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let s = self.settings();
        let mut col = div().id("settings-body").debug_selector(|| "settings-body".into()).flex().flex_col().px(px(40.)).pt(px(12.)).pb(px(20.)).overflow_y_scroll().flex_1();
        if !self.query.text.trim().is_empty() {
            let hits = schema::search(&self.query.text);
            if hits.is_empty() {
                return col.child(text(t, format!("No settings match “{}”", self.query.text), "text.tertiary", "font.ui")).into_any_element();
            }
            for p in Pane::ALL {
                let in_pane: Vec<_> = hits.iter().filter(|m| m.control.pane == p).collect();
                if in_pane.is_empty() {
                    continue;
                }
                col = col.child(text(t, p.title(), "text.secondary", "font.ui.emphasis").debug_selector(move || format!("search-pane-{}", p.id())));
                if let Some(n) = p.note() {
                    col = col.child(pane_note(t, n));
                }
                for m in in_pane {
                    let ctl = self.control(t, m.control, &s, cx);
                    col = col.child(self.row(t, m.control, highlighted(t, m.control.label, &m.ranges).into_any_element(), ctl));
                }
            }
            return col.into_any_element();
        }
        if let Some(r) = &self.rule {
            return col.child(self.rule_sheet(t, &r.clone(), cx)).into_any_element();
        }
        if self.pane == Pane::Accounts {
            col = col.child(self.accounts_pane(t, &s, cx));
        } else if self.pane == Pane::Calendar {
            col = col.child(self.calendar_pane(t, &s, cx));
        } else {
            if let Some(n) = self.pane.note() {
                col = col.child(pane_note(t, n));
            }
            for c in schema::controls(self.pane) {
                let ctl = self.control(t, c, &s, cx);
                col = col.child(self.row(t, c, div().text_size(px(13.)).text_color(t.hsla("text.primary")).child(c.label).into_any_element(), ctl));
            }
        }
        col.into_any_element()
    }
}

// ------------------------------------------------------------- accounts: + and −

impl SettingsView {
    pub fn open_add_account(&mut self, cx: &mut Context<Self>) {
        self.adding = Some(crate::accounts::AddAccount::new());
        self.removing = None;
        self.leave_edit(cx);
        cx.notify();
    }

    /// A picker tile: Google signs in (after the client step the first time).
    pub fn choose_tile(&mut self, kind: fini_core::ProviderKind, cx: &mut Context<Self>) {
        let Some(c) = crate::accounts::connector() else {
            self.error = Some(crate::accounts::cannot_add().into());
            return cx.notify();
        };
        let settings = self.shared.borrow().settings.clone();
        let account = self.adding.as_mut().and_then(|a| a.choose(kind, c.secrets.as_ref(), &settings));
        if let Some(account) = account {
            self.start_sign_in(account, cx);
        }
        cx.notify();
    }

    pub fn submit_client(&mut self, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        let Some(c) = crate::accounts::connector() else { return };
        let settings = self.shared.borrow().settings.clone();
        match self.adding.as_mut().map(|a| a.submit_client(c.secrets.as_ref(), &settings)) {
            Some(Ok(account)) => {
                crate::accounts::opening::client_is_here(&self.shared);
                self.start_sign_in(account, cx)
            }
            Some(Err(e)) => self.error = Some(e),
            None => {}
        }
        cx.notify();
    }

    /// Run `fut` on the app's I/O runtime and hand its result to `done` on
    /// the UI thread. The UI polls for it every 50 ms rather than awaiting
    /// the I/O thread's wake-up, as the integration's mirror loop does.
    fn on_io<T: Send + 'static>(
        cx: &mut Context<Self>,
        fut: impl std::future::Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let this = cx.weak_entity();
        crate::integration::runtime::then(cx, fut, move |r, cx| {
            let _ = this.update(cx, |v, cx| {
                done(v, r, cx);
                cx.notify();
            });
        });
    }

    /// The provider's own screens, in the browser; the sheet waits, then shows Confirm.
    fn start_sign_in(&mut self, account: fini_core::AccountId, cx: &mut Context<Self>) {
        let Some(c) = crate::accounts::connector() else { return };
        Self::on_io(cx, crate::accounts::sign_in(&c, account), |v, r, _| {
            let settings = v.shared.borrow().settings.clone();
            let compose = crate::compose::engine(&v.shared);
            if let Some(a) = v.adding.as_mut() {
                a.signed_in(r, &settings, &compose);
            }
        });
    }

    /// Confirm: the account joins Settings, sync and compose; the sheet closes.
    pub fn confirm_add(&mut self, cx: &mut Context<Self>) {
        self.commit_edit(cx);
        let Some(form) = self.adding.as_mut().and_then(|a| a.form_mut()).cloned() else { return };
        let (Some(c), Some(hub)) = (crate::accounts::connector(), crate::integration::runtime::hub()) else {
            self.error = Some("Sync is not running".into());
            return cx.notify();
        };
        let compose = crate::compose::engine(&self.shared);
        let mut added = None;
        self.edit(cx, |s| {
            added = Some(crate::accounts::commit(&form, &c, s, &hub, &compose)?);
            Ok(())
        });
        if let Some(id) = added {
            self.adding = None;
            self.selected_account = Some(id.to_string());
            // The Google client may be new: those that had none connect too.
            let settings = self.shared.borrow().settings.clone();
            crate::accounts::reconnect_all(&c, &settings, &hub, &compose);
        }
        cx.notify();
    }

    /// −, or Revoke Access and Remove…, confirmed.
    pub fn confirm_remove(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.removing.take() else { return };
        let this = cx.weak_entity();
        let r = crate::accounts::remove_everywhere(cx, &self.shared, &fini_core::AccountId::new(id.as_str()), move |r, cx| {
            let _ = this.update(cx, |v, cx| {
                v.account_note = Some(match r {
                    Ok(Some(rep)) => format!("Removed. {}", rep.to_text()),
                    Ok(None) => "Removed.".into(),
                    Err(e) => format!("Removed from Fini; cleanup failed: {e}"),
                });
                cx.notify();
            });
        });
        if r.is_ok() {
            self.selected_account = self.shared.borrow().settings.accounts.first().map(|a| a.id.clone());
        }
        self.error = r.err();
        cx.notify();
    }

    /// Re-authenticate… and Full Resync…: requests to the sync side.
    pub fn account_cmd(&mut self, c: crate::integration::engine::Cmd, note: &str, cx: &mut Context<Self>) {
        match crate::integration::runtime::hub() {
            Some(h) => {
                h.request(c);
                self.account_note = Some(note.into());
            }
            None => self.error = Some("Sync is not running".into()),
        }
        cx.notify();
    }

    /// Send-as › Refresh: sync re-reads `users.settings.sendAs`, and compose
    /// refetches aliases and signatures (REQ-CMP-14).
    pub fn refresh_send_as(&mut self, id: &str, cx: &mut Context<Self>) {
        crate::compose::engine(&self.shared).borrow_mut().refresh_signatures();
        crate::views::compose::kick(&crate::compose::engine(&self.shared));
        self.account_cmd(crate::integration::engine::Cmd::RefreshSendAs(fini_core::AccountId::new(id)), "Refreshing send-as addresses…", cx);
    }

    fn remove_confirm(&self, t: &Theme, s: &Settings, id: String, cx: &mut Context<Self>) -> AnyElement {
        let unsent = crate::compose::engine(&self.shared).borrow().unsent_of(&fini_core::AccountId::new(id.as_str())).line();
        let address = s.account(&id).map(|a| a.address.clone()).unwrap_or_default();
        div()
            .id("remove-confirm")
            .debug_selector(|| "remove-confirm".into())
            .role(Role::AlertDialog)
            .aria_label("Remove account")
            .flex()
            .flex_col()
            .gap(px(SPACING[2]))
            .child(text(t, format!("Remove {address}?"), "text.primary", "font.ui.emphasis"))
            .child(text(t, "Fini revokes its access at Google and deletes this account's mail, drafts and Keychain items from this Mac. Mail in Gmail is not touched.", "text.secondary", "font.ui"))
            .children(unsent.map(|l| div().debug_selector(|| "remove-unsent".into()).child(text(t, l, "text.primary", "font.ui"))))
            .children(s.signatures_line(&id).map(|l| div().debug_selector(|| "remove-signatures".into()).child(text(t, l, "text.primary", "font.ui"))))
            .children(copies::asked(&self.shared.borrow(), &id).into_iter().enumerate().map(|(i, a)| {
                let pair = [(copies::KEEP[i], "Keep it", !a.delete), (copies::DELETE[i], "Delete it too", a.delete)];
                div()
                    .debug_selector(move || format!("remove-copy-{i}"))
                    .flex()
                    .flex_col()
                    .gap(px(SPACING[1]))
                    .child(text(t, a.line, "text.primary", "font.ui"))
                    .child(div().flex().flex_row().gap(px(SPACING[1])).children(pair.map(|(id, label, on)| {
                        self.ringed(t, id, chip(t, id, label, on).aria_selected(on).on_click(cx.listener(move |this, _, _, cx| this.press(id, cx))))
                    })))
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(SPACING[1]))
                    .child(self.choice(t, "remove-cancel", "Cancel", cx))
                    .child(self.choice(t, "remove-confirm-button", "Revoke and Remove", cx)),
            )
            .into_any_element()
    }

    fn add_account_sheet(&self, t: &Theme, a: &crate::accounts::AddAccount, cx: &mut Context<Self>) -> AnyElement {
        use crate::accounts::Step;
        let mut col = div().id("add-account").debug_selector(|| "add-account".into()).role(Role::Dialog).aria_label("Add Account").flex().flex_col().gap(px(SPACING[2]));
        let cancel = self.choice(t, "add-cancel", "Cancel", cx);
        match &a.step {
            Step::Picker | Step::Failed(_) => {
                // onboarding-add-account-provider-picker (D151): a title, one
                // line, a bordered row per provider (icon, name, what it is,
                // what it syncs or "Coming later", its number key), then a
                // note and the primary Continue.
                col = col
                    .debug_selector(|| "add-picker".into())
                    .gap(px(12.))
                    .child(text(t, "Add an account", "text.primary", "font.ui.emphasis").text_size(px(22.)).line_height(px(28.)))
                    .child(text(t, "Fini connects directly to your provider. Your mail and tokens stay on this Mac.", "text.secondary", "font.ui"));
                if let Step::Failed(e) = &a.step {
                    col = col.child(text(t, e.clone(), "critical.text", "font.footer"));
                }
                let mut rows = div().flex().flex_col().gap(px(10.));
                for (i, tile) in a.tiles.iter().enumerate() {
                    let kind = tile.kind;
                    let (icon, name, what, syncs, _) = provider_copy(kind);
                    let on = i == a.selected && tile.enabled;
                    let sel = format!("add-tile-{}", crate::settings::accounts::kind_str(kind));
                    let fg = if tile.enabled { "text.primary" } else { "text.tertiary" };
                    let tag = if tile.enabled { syncs.to_string() } else { "Coming later".to_string() };
                    let mut row = div()
                        .id(SharedString::from(sel.clone()))
                        .debug_selector(move || sel.clone())
                        .role(Role::RadioButton)
                        .aria_label(if tile.enabled { name.to_string() } else { format!("{name}, coming later") })
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .px(px(16.))
                        .h(px(62.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if on { t.accent_hsla(AccentRole::DefaultButton) } else { t.hsla("border.subtle") })
                        .when(on, |d| d.bg(t.hsla("bg.raised")))
                        .child(crate::icons::icon(icon, 18.0, t.hsla(fg)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(text(t, name, fg, "font.ui.emphasis"))
                                .child(text(t, what, if tile.enabled { "text.secondary" } else { "text.tertiary" }, "font.footer")),
                        )
                        .child(
                            div()
                                .debug_selector(move || format!("add-tile-tag-{i}"))
                                .px(px(8.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(t.hsla("border.subtle"))
                                .child(text(t, tag, "text.secondary", "font.footer").text_size(px(11.))),
                        )
                        .child(text(t, (i + 1).to_string(), "text.tertiary", "font.footer").font_family(t.font("font.mono").family));
                    row = if tile.enabled {
                        row.cursor_pointer().on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                            let _ = ev;
                            if let Some(a) = this.adding.as_mut() {
                                a.select(i);
                            }
                            // A click continues with that provider, as Return does.
                            this.choose_tile(kind, cx);
                        }))
                    } else {
                        row
                    };
                    rows = rows.child(row);
                }
                let chosen = a.tiles.get(a.selected).filter(|t| t.enabled).map(|t| t.kind);
                let cont = div()
                    .id("add-continue")
                    .debug_selector(|| "add-continue".into())
                    .role(Role::Button)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(t.accent_hsla(AccentRole::DefaultButton))
                    .child(text(t, format!("Continue with {}", chosen.map(|k| provider_copy(k).4).unwrap_or("provider")), "accent.on", "font.ui.emphasis"))
                    .child(text(t, "⏎", "accent.on", "font.footer").font_family(t.font("font.mono").family).opacity(0.7))
                    .when_some(chosen, |d, kind| d.cursor_pointer().aria_label(format!("Continue with {}", provider_copy(kind).4)).on_click(cx.listener(|this, _, _, cx| this.press("add-continue", cx))));
                col = col.child(rows).child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .pt(px(4.))
                        .child(div().flex_1().child(text(t, "Name, colour and Mine or Client are set on the next step.", "text.tertiary", "font.footer")))
                        .child(cancel)
                        .child(self.ringed(t, "add-continue", cont)),
                );
            }
            Step::Client { client_id, client_secret } => {
                col = col
                    .child(text(t, "Your Google OAuth client", "text.primary", "font.ui.emphasis"))
                    .child(text(t, "Fini signs in with your own Desktop OAuth client. You enter it once; every Google account you add later uses it.", "text.secondary", "font.ui"))
                    .child(self.text_field(t, EditTarget::AddClientId, client_id, "Client ID", cx))
                    .child(self.text_field(t, EditTarget::AddClientSecret, client_secret, "Client secret", cx))
                    .child(div().flex().flex_row().gap(px(SPACING[1])).child(cancel).child(self.choice(t, "add-client-continue", "Continue", cx)));
            }
            Step::Waiting { .. } => {
                // onboarding-oauth-and-re-auth-states, "Waiting for browser"
                // (D151). The details are the flow's real parameters
                // (REQ-PRV-04): base scopes only, never an optional one.
                let mono = t.font("font.mono").family;
                let mut details = div().debug_selector(|| "add-waiting-details".into()).flex().flex_col().gap(px(4.)).p(px(12.)).rounded(px(6.)).bg(t.hsla("bg.raised"));
                for l in ["redirect: http://127.0.0.1 (loopback, port from macOS)", "PKCE S256 · state checked", "scopes: gmail.modify · openid · email"] {
                    details = details.child(text(t, l, "text.secondary", "font.footer").font_family(mono.clone()).text_size(px(11.)));
                }
                col = col
                    .debug_selector(|| "add-waiting".into())
                    .gap(px(12.))
                    .max_w(px(420.))
                    .child(div().flex().items_center().gap(px(8.)).child(crate::icons::icon("globe", 14.0, t.hsla("text.secondary"))).child(text(t, "Waiting for browser", "text.secondary", "font.footer")))
                    .child(text(t, "Finish signing in in your browser", "text.primary", "font.ui.emphasis").text_size(px(17.)).line_height(px(22.)))
                    .child(text(t, "Fini opened accounts.google.com. Come back here when you're done.", "text.secondary", "font.ui"))
                    .child(details)
                    .child(div().flex().child(cancel));
            }
            Step::Confirm(f) => {
                col = col
                    .debug_selector(|| "add-confirm-screen".into())
                    .child(text(t, f.address.clone(), "text.primary", "font.ui.emphasis"))
                    .child(self.text_field(t, EditTarget::AddName, &f.name, "Name", cx));
                let mut sw = div().id("add-swatches").role(Role::RadioGroup).aria_label("Colour").flex().flex_row().gap(px(SPACING[1]));
                for (n, ac) in ACCOUNT_COLORS.iter().enumerate() {
                    let num = n as u8 + 1;
                    let sel = format!("add-swatch-{}", ac.name);
                    sw = sw.child(
                        div()
                            .id(SharedString::from(sel.clone()))
                            .debug_selector(move || sel.clone())
                            .role(Role::RadioButton)
                            .aria_label(ac.name)
                            .w(px(16.))
                            .h(px(16.))
                            .rounded(px(8.))
                            .bg(crate::theme::to_hsla(t.account_color(n)))
                            .when(f.colour == num, |d| d.border_2().border_color(t.accent_hsla(AccentRole::FocusRing)))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(f) = this.adding.as_mut().and_then(|a| a.form_mut()) {
                                    f.colour = num;
                                }
                                cx.notify();
                            })),
                    );
                }
                let mut own = div().flex().flex_row().gap(px(SPACING[1]));
                for (o, title) in [(Ownership::Mine, "Mine"), (Ownership::Client, "Client's Workspace")] {
                    own = own.child(chip(t, format!("add-ownership-{}", o.as_str()), title, f.ownership == o).role(Role::RadioButton).on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(f) = this.adding.as_mut().and_then(|a| a.form_mut()) {
                            f.ownership = o;
                        }
                        cx.notify();
                    })));
                }
                col = col.child(sw).child(own).child(div().flex().flex_row().gap(px(SPACING[1])).child(cancel).child(self.choice(t, "add-confirm", "Add Account", cx)));
            }
        }
        col.into_any_element()
    }
}

fn restore_link(t: &Theme, cx: &mut Context<SettingsView>) -> impl IntoElement {
    div()
        .id("restore-defaults")
        .debug_selector(|| "restore-defaults".into())
        .role(Role::Button)
        .aria_label("Restore Defaults")
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(t.hsla("text.secondary"))
        .child("Restore Defaults")
        .on_click(cx.listener(|this, _, _, cx| this.restore_defaults(cx)))
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.shared.borrow().theme();
        window.set_window_title(self.pane.title());
        if window.is_window_active() {
            let field = self.field_state(window, cx);
            if self.menu_field.replace(field) != Some(field) {
                let at = window.window_handle().window_id();
                cx.defer(move |cx| app::field_in_front(cx, at, field));
            }
        }
        let banner = Self::store(cx).borrow().banner.clone();
        div()
            .id("settings-root")
            .debug_selector(|| "settings-root".into())
            .role(Role::Window)
            .aria_label("Settings")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| this.key_down(ev, window, cx)))
            .on_action(|a: &app::WindowItem, window, cx| app::window_item(&a.id, window, cx))
            .on_action(cx.listener(|this, a: &app::EditItem, window, cx| {
                match a.id.as_str() {
                    "text.paste" => this.field_paste(window, cx),
                    "fini.undo" => this.field_undo(true, window, cx),
                    "fini.redo" => this.field_undo(false, window, cx),
                    id => {
                        if let Some(e) = TextEdit::from_command(id) {
                            this.field_edit(e, window, cx);
                        }
                    }
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(t.hsla("bg.window"))
            .text_color(t.hsla("text.primary"))
            .child(self.toolbar(&t, cx))
            .when_some(banner, |d, b| {
                d.child(div().id("settings-banner").debug_selector(|| "settings-banner".into()).role(Role::Alert).aria_label(b.clone()).px(px(SPACING[4])).py(px(SPACING[2])).bg(t.hsla("bg.warning.tint")).child(text(&t, b, "warning.text", "font.ui")))
            })
            .when_some(self.error.clone(), |d, e| d.child(div().px(px(SPACING[4])).child(text(&t, e, "critical.text", "font.footer"))))
            .child(self.body(&t, cx))
            .when(!matches!(self.pane, Pane::Accounts | Pane::Calendar) || !self.query.text.trim().is_empty(), |d| d.child(
                // Restore Defaults (REQ-SET-06), quiet at the pane's foot.
                div().flex_none().flex().flex_row().justify_end().px(px(32.)).py(px(10.)).child(
                    restore_link(&t, cx),
                ),
            ))
            .children(self.consent_sheet(&t, cx))
    }
}

/// The onboarding picker's copy per provider (D151): icon, name, what it
/// uses, what it syncs, and the short name for "Continue with …". Generic
/// IMAP signs in with an app password at launch (D42).
fn provider_copy(kind: fini_core::ProviderKind) -> (&'static str, &'static str, &'static str, &'static str, &'static str) {
    use fini_core::ProviderKind::*;
    match kind {
        Gmail => ("mail", "Google — Gmail & Workspace", "Gmail API · OAuth with your own Google Cloud client", "Labels, threads, push", "Google"),
        Microsoft => ("building-2", "Microsoft 365 & Outlook.com", "Microsoft Graph · OAuth (work accounts may need admin consent)", "Labels, threads, push", "Microsoft"),
        Jmap => ("server", "Fastmail & JMAP", "JMAP with app password or OAuth", "Labels, threads, push", "Fastmail"),
        Imap => ("at-sign", "iCloud, Yahoo & other IMAP", "IMAP/SMTP · app password", "Folders, IDLE", "IMAP"),
    }
}

/// Pixels helper for tests: the 900 pt width as GPUI pixels.
pub fn width_px() -> Pixels {
    px(WIDTH)
}

/// The width Settings draws a signature at, in points.
const SIG_PICTURE_WIDTH: u32 = 360;

/// A signature drawn as recipients will see it (D175): the reader's engine
/// on a white card, logo included (its stored images, from `images`).
fn signature_picture(t: &Theme, html: &str, images: &crate::compose::sig_images::SigImages, id: String) -> gpui::Div {
    use crate::compose::sig_render;
    let prepared = sig_render::prepare_stored(html, Some(images));
    let ink = sig_render::Ink { dark: t.dark(), bg: crate::views::probe::hex(t.hsla("bg.raised")), text: crate::views::probe::hex(t.hsla("text.primary")), link: crate::views::probe::hex(t.accent_hsla(AccentRole::Link)) };
    let (pic, paper) = sig_render::picture(&prepared, SIG_PICTURE_WIDTH, &ink);
    let card = div()
        .debug_selector(move || id.clone())
        .p(px(8.))
        .rounded(px(6.))
        .bg(if paper { gpui::white() } else { t.hsla("bg.raised") })
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .w(px(SIG_PICTURE_WIDTH as f32 + 16.));
    match pic {
        Some((image, h)) => card.child(gpui::img(gpui::ImageSource::Render(image)).w(px(SIG_PICTURE_WIDTH as f32)).h(px(h))),
        None => card.child(text(t, crate::compose::signature::html_to_text(html), "text.primary", "font.ui")),
    }
}
