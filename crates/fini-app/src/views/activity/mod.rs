//! The Sync Activity window (Window › Sync Activity, ⌥⌘Y, REQ-WIN-24): what sync is
//! doing, shown to the person instead of left in `fini.log`.
//!
//! The top half is one status block per account, read from the sync status the Hub
//! keeps (`Hub::status`, fini-sync's `AccountStatus`). The bottom half is the live
//! activity feed: every event Fini logs at INFO and above, from the same subscriber
//! and filter as the log file ([`fini_platform::log::activity`]). Copy puts the
//! status and the feed on the clipboard as plain text, ready to paste to an agent.
//!
//! Logic (the status words, the copy text, following the feed) is plain functions so
//! tests check it without a window; the view only draws and routes keys and clicks.

use crate::app::{self, RunCommand};
use crate::theme::{Theme, RADIUS_INPUT, SPACING};
use crate::views::main::model::SharedRef;
use accesskit::Role;
use fini_core::AccountId;
use fini_platform::log::{ActivityLine, ActivityRing};
use fini_sync::{AccountStatus, SyncState};
use gpui::prelude::*;
use gpui::{
    div, point, px, size, AnyWindowHandle, App, Bounds, ClipboardItem, Context, FocusHandle, Global, KeyDownEvent, Pixels, ScrollHandle,
    SharedString, Window, WindowBounds, WindowHandle, WindowOptions,
};
use std::rc::Rc;
use std::time::Duration;

/// The window's default size (points).
pub const WIDTH: f32 = 760.0;
pub const HEIGHT: f32 = 600.0;
/// How far from the window it was opened from (down and right), in points.
pub const CASCADE: f32 = 36.0;
/// How often the window looks for new lines and refreshes its relative times.
pub const REFRESH_MS: u64 = 500;

/// Where the window reads each account's sync status. The app reads the Hub; tests and
/// design captures give fixtures.
pub type StatusSource = Rc<dyn Fn(&App) -> Vec<(AccountId, AccountStatus)>>;

/// The Hub's statuses, when sync is running.
fn hub_statuses(_: &App) -> Vec<(AccountId, AccountStatus)> {
    crate::integration::runtime::hub().map(|h| h.status.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default()
}

pub struct ActivityGlobal {
    pub window: Option<WindowHandle<SyncActivityView>>,
    /// A window is being opened (opening is asynchronous): a second ⌥⌘Y waits for it.
    pub opening: bool,
    pub source: StatusSource,
    pub ring: ActivityRing,
}

impl Global for ActivityGlobal {}

fn ensure_global(cx: &mut App) {
    if !cx.has_global::<ActivityGlobal>() {
        cx.set_global(ActivityGlobal { window: None, opening: false, source: Rc::new(hub_statuses), ring: fini_platform::log::activity().clone() });
    }
}

/// Use other statuses and another ring (tests, design captures).
pub fn set_sources(cx: &mut App, source: StatusSource, ring: ActivityRing) {
    ensure_global(cx);
    let g = cx.global_mut::<ActivityGlobal>();
    g.source = source;
    g.ring = ring;
}

/// The open Sync Activity window, if any.
pub fn window(cx: &App) -> Option<WindowHandle<SyncActivityView>> {
    cx.try_global::<ActivityGlobal>().and_then(|g| g.window)
}

/// The window's frame: cascaded from the window it was invoked from, so it opens on that
/// window's screen beside it, or centred on the main screen when there is none.
pub fn placement(origin: Option<Bounds<Pixels>>, cx: &App) -> Bounds<Pixels> {
    match origin {
        Some(o) => Bounds::new(point(o.origin.x + px(CASCADE), o.origin.y + px(CASCADE)), size(px(WIDTH), px(HEIGHT))),
        None => Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx),
    }
}

/// Open Sync Activity near `origin`, or bring it forward when it is already open: it is
/// a single window.
pub fn open(cx: &mut App, origin: Option<AnyWindowHandle>) {
    ensure_global(cx);
    if cx.global::<ActivityGlobal>().opening {
        return;
    }
    if let Some(h) = cx.global::<ActivityGlobal>().window {
        let shown = h.update(cx, |v, window, cx| {
            window.activate_window();
            window.focus(&v.focus, cx);
            cx.notify();
        });
        if shown.is_ok() {
            return;
        }
    }
    let from = origin.and_then(|o| o.update(cx, |_, w, _| w.bounds()).ok());
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(placement(from, cx))),
        titlebar: Some(gpui::TitlebarOptions { title: Some(TITLE.into()), appears_transparent: false, traffic_light_position: None }),
        window_min_size: Some(size(px(480.), px(320.))),
        tabbing_identifier: None,
        ..Default::default()
    };
    cx.global_mut::<ActivityGlobal>().opening = true;
    let task = cx.open_window(opts, |window, cx| cx.new(|cx| SyncActivityView::new(window, cx)));
    cx.spawn(async move |cx| {
        let h = task.await.ok();
        cx.update(|cx| {
            let g = cx.global_mut::<ActivityGlobal>();
            g.opening = false;
            g.window = h;
        })
    })
    .detach();
}

pub const TITLE: &str = "Sync Activity";

// ---------------- the status words (pure) ----------------

/// `hh:mm:ss` in local time, `tz_min` minutes east of UTC.
pub fn clock(ms: i64, tz_min: i32) -> String {
    let s = (ms.div_euclid(1000) + i64::from(tz_min) * 60).rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
}

/// "12 s ago", "4 min ago", "2 h ago", "3 days ago".
pub fn ago(ms: i64, now_ms: i64) -> String {
    let s = (now_ms - ms).max(0) / 1000;
    match s {
        0..=4 => "just now".into(),
        5..=59 => format!("{s} s ago"),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86_400),
    }
}

/// "in 25 s", "in 3 min", "now".
pub fn due_in(ms: i64, now_ms: i64) -> String {
    let s = (ms - now_ms) / 1000;
    match s {
        i64::MIN..=0 => "now".into(),
        1..=59 => format!("in {s} s"),
        60..=3599 => format!("in {} min", (s + 30) / 60),
        _ => format!("in {} h", s / 3600),
    }
}

/// How bad an account's state is, for its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Fine,
    Busy,
    Warning,
    Error,
}

/// The state line: Syncing, Up to date, Catching up, Rate limited (with when it retries),
/// Offline, Error with the provider's own words, or Needs sign-in.
pub fn state_text(s: &AccountStatus, tz_min: i32) -> (String, Tone) {
    match &s.state {
        SyncState::NeedsReauth { .. } => ("Needs sign-in".into(), Tone::Error),
        SyncState::BlockedByAdmin { code, .. } => (format!("Error: blocked by your admin ({code})"), Tone::Error),
        SyncState::ClientInvalid { code } => (format!("Error: OAuth client invalid ({code})"), Tone::Error),
        SyncState::Error { reason } => (format!("Error: {reason}"), Tone::Error),
        SyncState::Stopped { address } => (fini_sync::status::stopped_text(address), Tone::Error),
        _ if s.catching_up && !s.short_wait => match s.next_due_ms {
            Some(at) => (format!("Rate limited, retrying at {}", clock(at as i64, tz_min)), Tone::Warning),
            None => ("Rate limited, retrying soon".into(), Tone::Warning),
        },
        SyncState::Offline => ("Offline".into(), Tone::Warning),
        SyncState::FullResync { .. } => ("Catching up".into(), Tone::Busy),
        SyncState::Syncing => ("Syncing".into(), Tone::Busy),
        SyncState::Ok => ("Up to date".into(), Tone::Fine),
    }
}

/// One account's block: its name, its state and the detail rows under it.
#[derive(Clone, Debug, PartialEq)]
pub struct AccountBlock {
    pub id: AccountId,
    pub name: String,
    pub state: String,
    pub tone: Tone,
    /// (label, value), in order.
    pub rows: Vec<(&'static str, String)>,
}

pub fn account_block(id: &AccountId, name: &str, s: &AccountStatus, now_ms: i64, tz_min: i32) -> AccountBlock {
    let (state, tone) = state_text(s, tz_min);
    let mut rows = vec![
        ("Last synced", s.last_ok_ms.map(|t| ago(t as i64, now_ms)).unwrap_or_else(|| "not yet".into())),
        ("Next sync", match (&s.state, s.next_due_ms) {
            (st, _) if !st.allows_network() => "waits for you".into(),
            (_, Some(t)) => format!("{} ({})", due_in(t as i64, now_ms), clock(t as i64, tz_min)),
            (_, None) => "—".into(),
        }),
    ];
    // The bounded first sync's progress, of the mailbox's total (10 "First sync", REQ-PRV-42).
    if let Some((done, total)) = s.first_sync {
        rows.push(("First sync", format!("{} of {}", thousands(done as u64), thousands(total as u64))));
    }
    if let SyncState::FullResync { pages_done, messages_fetched } = s.state {
        rows.push(("Full sync", format!("{} messages fetched, {} pages", thousands(messages_fetched as u64), pages_done)));
    }
    rows.push(("Outbox", if s.pending == 0 { "empty".into() } else { format!("{} pending", thousands(s.pending as u64)) }));
    rows.push(("Set aside", if s.set_aside == 0 { "none".into() } else { format!("{} refused", thousands(s.set_aside as u64)) }));
    AccountBlock { id: id.clone(), name: name.to_string(), state, tone, rows }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The text Copy puts on the clipboard: each account's block, then the feed as shown.
pub fn copy_text(blocks: &[AccountBlock], lines: &[ActivityLine], tz_min: i32) -> String {
    let mut out = String::new();
    for b in blocks {
        out.push_str(&format!("{} — {}\n", b.name, b.state));
        for (k, v) in &b.rows {
            out.push_str(&format!("  {k}: {v}\n"));
        }
    }
    if !blocks.is_empty() {
        out.push('\n');
    }
    for l in lines {
        out.push_str(&l.format(tz_min));
        out.push('\n');
    }
    out
}

/// Whether the feed follows new lines: only while it is scrolled to the bottom (or does
/// not scroll at all). `offset_y` is GPUI's (zero or negative); `max_y` the furthest it goes.
pub fn at_bottom(offset_y: f32, max_y: f32) -> bool {
    max_y <= 0.5 || -offset_y >= max_y - 4.0
}

// ---------------- the view ----------------

pub struct SyncActivityView {
    pub shared: SharedRef,
    pub focus: FocusHandle,
    pub scroll: ScrollHandle,
    /// `ActivityRing::pushed` when last drawn.
    seen: u64,
    /// What Copy last did, shown beside the button for a moment.
    pub copied: Option<usize>,
}

impl SyncActivityView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let me = cx.entity().downgrade();
        cx.spawn(async move |_, cx| loop {
            cx.background_executor().timer(Duration::from_millis(REFRESH_MS)).await;
            if me.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        })
        .detach();
        let scroll = ScrollHandle::new();
        // Open at the newest line.
        scroll.scroll_to_bottom();
        SyncActivityView { shared: app::shared(cx), focus, scroll, seen: 0, copied: None }
    }

    fn ring(cx: &App) -> ActivityRing {
        cx.global::<ActivityGlobal>().ring.clone()
    }

    /// The account blocks, in the sidebar's account order; statuses for accounts the
    /// mailbox does not know yet follow, under their ids.
    pub fn blocks(&self, cx: &App) -> Vec<AccountBlock> {
        let statuses = (cx.global::<ActivityGlobal>().source)(cx);
        let s = self.shared.borrow();
        let (now, tz) = (s.clock_ms(), s.tz_offset_min);
        let mut out = Vec::new();
        for a in &s.mailbox.accounts {
            if let Some((_, st)) = statuses.iter().find(|(id, _)| id == a.id()) {
                let name = if a.account.display_name.is_empty() { a.account.email.clone() } else { a.account.display_name.clone() };
                out.push(account_block(a.id(), &name, st, now, tz));
            }
        }
        for (id, st) in &statuses {
            if !out.iter().any(|b| &b.id == id) {
                out.push(account_block(id, id.as_str(), st, now, tz));
            }
        }
        out
    }

    /// Copy the status and the feed to the clipboard.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let lines = Self::ring(cx).lines();
        let text = copy_text(&self.blocks(cx), &lines, self.shared.borrow().tz_offset_min);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(lines.len());
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let m = &k.modifiers;
        if m.platform && !m.alt && !m.control && !m.shift {
            match k.key.as_str() {
                "w" => return window.remove_window(),
                "c" => return self.copy(cx),
                _ => {}
            }
        }
        if k.key == "escape" {
            window.remove_window();
        }
    }

    fn run(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match id {
            "window.close" => window.remove_window(),
            "window.minimize" => window.minimize_window(),
            "app.quit" => cx.defer(|cx| {
                crate::compose::quit::quit(cx);
            }),
            // Everything else belongs to a mail window.
            _ => {}
        }
    }
}

fn text(t: &Theme, s: impl Into<SharedString>, token: &str, font: &str) -> gpui::Div {
    let f = t.font(font);
    div().font_family(f.family).font_weight(gpui::FontWeight(f.weight as f32)).text_size(px(f.size)).line_height(px(f.line)).text_color(t.hsla(token)).child(s.into())
}

fn tone_token(tone: Tone) -> &'static str {
    match tone {
        Tone::Fine => "success.text",
        Tone::Busy => "text.primary",
        Tone::Warning => "warning.text",
        Tone::Error => "critical.text",
    }
}

fn level_token(l: &tracing::Level) -> &'static str {
    match *l {
        tracing::Level::ERROR => "critical.text",
        tracing::Level::WARN => "warning.text",
        _ => "text.primary",
    }
}

impl Render for SyncActivityView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.shared.borrow().theme();
        window.set_window_title(TITLE);
        let ring = Self::ring(cx);
        let pushed = ring.pushed();
        // Follow the feed unless the person scrolled up to read.
        if pushed != self.seen {
            if at_bottom(f32::from(self.scroll.offset().y), f32::from(self.scroll.max_offset().y)) {
                self.scroll.scroll_to_bottom();
            }
            self.seen = pushed;
        }
        let tz = self.shared.borrow().tz_offset_min;
        let blocks = self.blocks(cx);
        let lines = ring.lines();

        let mut status = div().id("activity-status").debug_selector(|| "activity-status".into()).flex_none().flex().flex_row().flex_wrap().gap(px(SPACING[4])).px(px(SPACING[4])).py(px(SPACING[3]));
        if blocks.is_empty() {
            status = status.child(text(&t, "No accounts are syncing.", "text.secondary", "font.ui"));
        }
        for (i, b) in blocks.iter().enumerate() {
            let mut col = div()
                .id(("activity-account", i))
                .debug_selector(move || format!("activity-account-{i}"))
                .role(Role::Group)
                .aria_label(format!("{}: {}", b.name, b.state))
                .flex()
                .flex_col()
                .gap(px(2.))
                .flex_1()
                .min_w(px(200.))
                .child(text(&t, b.name.clone(), "text.primary", "font.ui.emphasis"))
                .child(text(&t, b.state.clone(), tone_token(b.tone), "font.ui"));
            for (k, v) in &b.rows {
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(SPACING[2]))
                        .child(div().flex_none().w(px(68.)).child(text(&t, *k, "text.secondary", "font.footer")))
                        .child(text(&t, v.clone(), "text.primary", "font.footer").flex_1().min_w(px(0.))),
                );
            }
            status = status.child(col);
        }

        let mono = t.font("font.mono");
        let mut feed = div()
            .id("activity-feed")
            .debug_selector(|| "activity-feed".into())
            .role(Role::Log)
            .aria_label("Sync activity")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(SPACING[4]))
            .py(px(SPACING[2]))
            .bg(t.hsla("bg.sidebar"))
            .font_family(mono.family)
            .text_size(px(mono.size))
            .line_height(px(mono.size + 5.0));
        if lines.is_empty() {
            feed = feed.child(div().text_color(t.hsla("text.secondary")).child("Nothing logged yet."));
        }
        for (i, l) in lines.iter().enumerate() {
            // Time and level in a fixed column; a long line wraps under its own text.
            let mut head = l.format(tz);
            let rest = head.split_off(15);
            feed = feed.child(
                div()
                    .id(("activity-line", i))
                    .flex()
                    .flex_row()
                    .text_color(t.hsla(level_token(&l.level)))
                    .child(div().flex_none().w(px(mono.size * 9.2)).child(head))
                    .child(div().flex_1().min_w(px(0.)).child(rest)),
            );
        }

        let note = match self.copied {
            Some(n) => format!("Copied {n} lines"),
            None => format!("{} lines, newest last", lines.len()),
        };
        let footer = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(SPACING[4]))
            .py(px(SPACING[2]))
            .border_t_1()
            .border_color(t.hsla("border.subtle"))
            .child(text(&t, note, "text.secondary", "font.footer"))
            .child(
                div()
                    .id("activity-copy")
                    .debug_selector(|| "activity-copy".into())
                    .role(Role::Button)
                    .aria_label("Copy")
                    .px(px(SPACING[3]))
                    .py(px(SPACING[0]))
                    .rounded(px(RADIUS_INPUT))
                    .border_1()
                    .border_color(t.hsla("border.subtle"))
                    .bg(t.hsla("bg.raised"))
                    .cursor_pointer()
                    .child(text(&t, "Copy", "text.primary", "font.ui"))
                    .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
            );

        div()
            .id("activity-root")
            .debug_selector(|| "activity-root".into())
            .role(Role::Window)
            .aria_label(TITLE)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| this.key_down(ev, window, cx)))
            .on_action(cx.listener(|this, a: &RunCommand, window, cx| this.run(&a.id, window, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(t.hsla("bg.window"))
            .font_family(t.font("font.ui").family)
            .text_color(t.hsla("text.primary"))
            .child(status)
            .child(div().flex_none().h(px(1.)).bg(t.hsla("border.subtle")))
            .child(feed)
            .child(footer)
    }
}
