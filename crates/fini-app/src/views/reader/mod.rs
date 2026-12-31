//! Drawing for the reader area (see `crate::reader`). Owned by the reader area worker.
//!
//! The HTML body is the bitmap `RenderedBody::paint` produces, drawn as a GPUI
//! image in the window's own scene: overlays draw above it (REQ-RDR-07) and
//! clicks in it go to `link_at` → `links::classify` without moving key focus
//! (REQ-RDR-06, REQ-RDR-17, REQ-RDR-18). Every colour, font, size and radius
//! comes from `crate::theme` (REQ-APP-01).

mod find;
pub mod invite;
mod select;
pub mod strips;

use crate::views::probe::Probe;
use crate::areas::Slot;
use crate::reader::state::{plain_paragraphs, scrolls_sideways, Card, Effect, ReaderState};
use crate::reader::{raw_mode_label, ReaderArea, ORIGINAL_COLOURS};
use crate::state::layout::READER_BODY_MAX;
use crate::state::mailbox::ReaderChip;
use crate::theme::{AccentRole, Appearance, Theme, RADIUS_CARD, RADIUS_CHIP, SPACING};
use crate::views::main::model::{Placement, WindowModel};
use crate::views::main::MainView;
use accesskit::Role;
use gpui::prelude::*;
use gpui::{canvas, div, px, AnyElement, Hsla, Bounds, ClickEvent, Context, CursorStyle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, RenderImage, ScrollEvent, SharedString, Window};
use fini_core::ids::{MessageId, ThreadId};
use fini_core::security::phishing::{Auth, SenderNotice};
use fini_mime::metadata::Method;
use fini_store::attachments::Risk;
use fini_mime::raw::RawMode;
use fini_render::darkmode::DarkToggle;
use crate::views::question;
use fini_render::export::BROWSER_WARNING;
use fini_render::links::LinkAction;
use fini_render::reader::Body;
use fini_render::readstate::{MarkRead, MARK_READ_DELAY};
use fini_render::render::{Bitmap, Hover};
use fini_render::simplified::SIMPLIFIED_CHIP;
use fini_render::thread::CardState;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

/// For each alpha, 255/alpha in 65536ths: a premultiplied colour times this is
/// the colour itself.
const OWN_COLOUR: [u32; 256] = {
    let mut k = [0; 256];
    let mut a = 1;
    while a < 256 {
        k[a] = (255u32 * 65536).div_ceil(a as u32);
        a += 1;
    }
    k
};

/// Premultiplied RGBA → the BGRA GPUI images hold. The window multiplies by
/// alpha itself, so each pixel gets its own colour back. Without a branch, so
/// that a strip costs the same whatever is in it.
pub fn to_render_image(b: &Bitmap) -> Arc<RenderImage> {
    let mut px = b.rgba.clone();
    for p in px.chunks_exact_mut(4) {
        let k = OWN_COLOUR[p[3] as usize];
        let own = |c: u8| ((c as u32 * k + 32768) >> 16).min(255) as u8;
        (p[0], p[1], p[2]) = (own(p[2]), own(p[1]), own(p[0]));
    }
    let buf = image::RgbaImage::from_raw(b.width, b.height, px).unwrap_or_else(|| image::RgbaImage::new(1, 1));
    Arc::new(RenderImage::new(vec![image::Frame::new(buf)]))
}

pub(crate) fn text(t: &Theme, s: impl Into<SharedString>, colour: &str, font: &str) -> gpui::Div {
    let f = t.font(font);
    div().font_family(f.family).font_weight(gpui::FontWeight(f.weight as f32)).text_size(px(f.size)).line_height(px(f.line)).text_color(t.hsla(colour)).child(s.into())
}

pub(crate) fn button(t: &Theme, id: impl Into<gpui::ElementId>, selector: String, label: String) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || selector.clone())
        .role(Role::Button)
        .aria_label(label.clone())
        .px(px(SPACING[2]))
        .py(px(SPACING[0]))
        .rounded(px(RADIUS_CHIP))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .cursor_pointer()
        .child(text(t, label, "text.primary", "font.ui").text_color(t.accent_hsla(AccentRole::Link)))
}

/// Apply what a click asked for.
fn apply(this: &mut MainView, e: Effect, window: &mut Window, cx: &mut Context<MainView>) {
    match e {
        Effect::OpenUrl(u) => cx.open_url(&u),
        Effect::Compose(m) => this.run("fini.mailto", Some(&m), window, cx),
        Effect::Redraw => cx.notify(),
        Effect::None => {}
    }
}

/// Mark messages read through the mailbox, off the undo stack so `Cmd-Z`
/// after Done undoes the Done; `U` restores `UNREAD` (REQ-RDR-29, D127).
fn mark_read(w: &WindowModel, ids: &[String]) -> bool {
    let Some(t) = w.focused_thread() else { return false };
    if ids.is_empty() {
        return false;
    }
    // Live mail: the change goes through triage, which queues it for Gmail
    // and is what the window is mirrored from. Marking only the shell's
    // mailbox sent nothing to Gmail, and the next mirror put UNREAD back.
    if let Some(hub) = crate::inbox::live_hub() {
        return crate::inbox::mark_read_quietly(&hub, w, &t);
    }
    match w.shared.try_borrow_mut() {
        Ok(mut s) => s.mailbox.mark_read_quietly(&[t]),
        Err(_) => false,
    }
}

/// A drawing given up on runs on for a while (`RENDER_DEADLINE` is 2 s), so
/// a conversation counts as drawn this long after its first frame.
const OPENED_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

/// Draw the reading pane.
pub fn render(area: &ReaderArea, w: &WindowModel, cx: &mut Context<MainView>) -> AnyElement {
    let t = w.shared.borrow().theme();
    let dark = t.appearance == Appearance::Dark;
    let thread = w.focused_thread();
    let messages = thread.as_ref().map(|id| w.shared.borrow().mailbox.thread_messages(id).into_iter().cloned().collect()).unwrap_or_default();
    let now = Instant::now();
    let broken;
    ensure_quit_hook(cx);
    crate::reader::set_ink(t.reader_ink());
    // Banner choices to keep: settings takes them, and its store writes the file (REQ-SET-22).
    let rows = crate::reader::take_new_exceptions();
    if !rows.is_empty() {
        let mut sh = w.shared.borrow_mut();
        let date = crate::timefmt::iso_date(sh.clock_ms(), sh.tz_offset_min);
        for mut r in rows {
            r.added = date.clone();
            sh.settings.add_remote_exception_row(r);
        }
    }
    {
        let mut s = area.state.borrow_mut();
        s.file_note = w.areas.iter().find_map(|a| a.as_any()?.downcast_ref::<crate::attachments::AttachmentsArea>()?.note.clone());
        let opened = s.thread != thread;
        let mut marked = s.show_in(thread.clone(), messages, w.view.there(), dark, now);
        if opened && s.raw.is_none() && crate::reader::shared().borrow().raw_on_open {
            s.toggle_raw();
        }
        crate::reader::sender::refresh(&mut s, &w.shared);
        marked.extend(s.tick(now));
        s.set_dark(dark);
        s.take_pictures(now);
        // The launch's first conversation, whole: its sources are there, and
        // the pictures are painted with this frame.
        let whole = !s.cards.is_empty() && !s.cards.iter().any(|c| c.missing && c.state == CardState::Expanded);
        let opening = whole.then(|| crate::reader::shared().borrow_mut().opening.take()).flatten();
        if let Some(dir) = opening {
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(OPENED_AFTER).await;
                crate::state::session::opened(&dir);
            })
            .detach();
        }
        if mark_read(w, &marked) {
            cx.notify();
        }
        if opened && thread.is_some() && crate::reader::shared().borrow().mark_read == MarkRead::After2s {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(MARK_READ_DELAY + std::time::Duration::from_millis(50)).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        // The per-message Original/Adapted toggle lives in the shell (REQ-RDR-14).
        let default = crate::reader::shared().borrow().dark_default;
        for i in 0..s.cards.len() {
            let flipped = w.original.is_original(s.cards[i].id.as_str());
            let want = match (default, flipped) {
                (d, false) => d,
                (DarkToggle::Original, true) => DarkToggle::Adapted,
                (DarkToggle::Adapted, true) => DarkToggle::Original,
            };
            s.set_toggle(i, want);
        }
        // What was typed in the Find bar since.
        if let (true, Some(id)) = (s.find.as_ref().is_some_and(|f| f.query != w.find.text), &thread) {
            s.find_open(id.clone(), Some(&w.find.text));
        }
        s.find_settle();
        let zone = crate::reader::invite::desk().borrow().zone();
        s.work_out(&zone);
        broken = s.broken();
        find::read_on(&area.state, &mut s, cx);
    }
    look_for_pictures(&area.state, cx);

    // Layout from the inbox design frame ("Reading Pane", D134): the
    // message scrolls in a 28/40-padded column; the metadata panel (H) docks
    // under it at full width. Open full width in stacked mode, the column is
    // the thread-reading frame's 976 pt, centred (D140).
    let wide = w.mode() == crate::state::layout::Mode::Stacked && w.stacked_open;
    let pane_w = w.width - w.layout.sidebar_drawn(w.width);
    let pad_x = if wide { t.metrics().reader_padding_x.max((pane_w - THREAD_COLUMN) / 2.0) } else { t.metrics().reader_padding_x };
    let body_max = if wide { THREAD_COLUMN } else { READER_BODY_MAX };
    // An HTML body fills the column (the email's own max-width centres it,
    // as in Apple Mail); 0 until the reader's width is first measured.
    let reader_w = area.state.borrow().reader_w;
    let html_w = if reader_w > 0.0 { (reader_w - 2.0 * pad_x).max(0.0) } else { 0.0 };
    let scroll = area.state.borrow().scroll.clone();
    let mut col = div()
        .id("reader-scroll")
        .track_scroll(&scroll)
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(20.))
        .overflow_y_scroll()
        // Beside a body that scrolls sideways, a sideways swipe is the body's
        // alone; GPUI would otherwise turn it into a vertical scroll here.
        .when(scrolls_sideways(html_w), |d| d.restrict_scroll_to_axis())
        .px(px(pad_x))
        .pt(px(28.))
        .pb(px(SPACING[3]));
    let mut panel = None;
    let mut inline_compose = false;
    if let Some(c) = &w.compose {
        if c.placement == Placement::Inline {
            inline_compose = true;
        }
    }
    if let Some(tid) = &thread {
        let raw_open = area.state.borrow().raw.is_some();
        if raw_open {
            col = col.child(raw_view(area, &t, cx));
        } else {
            let n = area.state.borrow().cards.len();
            let class = w.shared.borrow().mailbox.class(tid);
            let clock = {
                let s = w.shared.borrow();
                (s.clock_ms(), s.tz_offset_min)
            };
            // The thread-reading frame: the newest message's from-row under
            // the subject, the summary, the earlier messages, then its body.
            let lift = n > 0 && area.state.borrow().cards[n - 1].state == CardState::Expanded;
            let from_row = lift.then(|| card(area, w, n - 1, &t, dark, clock, (body_max, html_w), Part::Header, cx));
            col = col.child(message_header(w, tid, &t, from_row));
            let summary = w.shared.borrow().mailbox.summaries.get(tid).cloned();
            if let Some(sm) = summary {
                col = col.child(summary_block(&t, &sm));
            }
            if n == 0 && result_failed(tid) {
                col = col.child(notice(&t, "reader-load-failed-0".into(), LOAD_FAILED.into(), true));
            }
            let earlier = if lift { n - 1 } else { n };
            if earlier > 0 {
                let mut stack = div().id("thread-stack").debug_selector(|| "thread-stack".into()).flex().flex_col().gap(px(8.));
                for i in 0..earlier {
                    stack = stack.child(card(area, w, i, &t, dark, clock, (body_max, html_w), Part::Whole, cx));
                }
                col = col.child(stack);
            }
            if lift {
                col = col.child(card(area, w, n - 1, &t, dark, clock, (body_max, html_w), Part::Body, cx));
            }
            // The full-width thread's reply prompt; the inbox frame's
            // reading pane draws none (D140).
            if wide && !inline_compose && n > 0 {
                let to = area.state.borrow().cards[n - 1].sender.clone();
                col = col.child(reply_prompt(w, &t, to, cx));
            }
            if area.state.borrow().metadata {
                panel = Some(metadata_panel(area, &t, w, class, cx));
            }
        }
    }
    if area.state.borrow().broken() != broken {
        // One could not be fitted to its column: draw once more, with the line that says so.
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }
    if inline_compose {
        if let Some(e) = w.areas.iter().find_map(|a| a.render(Slot::Compose, w, cx)) {
            col = col.child(e);
        }
        // A reply just opened: bring its card, Send included, into view.
        let draft = w.compose.as_ref().map(|c| c.draft.id);
        let rows = w.compose.as_ref().is_some_and(|c| matches!(c.draft.focus, crate::state::compose::ComposeFocus::Recipients | crate::state::compose::ComposeFocus::From));
        let mut st = area.state.borrow_mut();
        if st.scrolled_for != draft || st.scrolled_rows != rows {
            st.scrolled_for = draft;
            st.scrolled_rows = rows;
            st.scroll.scroll_to_bottom();
        }
    } else {
        area.state.borrow_mut().scrolled_for = None;
    }
    // Measure the pane: when its width changes, lay HTML bodies out again
    // on the next frame (fit_width in body_view).
    let st = area.state.clone();
    let measure = canvas(
        move |b, window, cx| {
            let w = f32::from(b.size.width);
            let mut s = st.borrow_mut();
            if (s.reader_w - w).abs() >= 0.5 {
                s.reader_w = w;
                window.defer(cx, |window, _| window.refresh());
            }
        },
        select::press_elsewhere(area.state.clone(), cx.entity()),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    // What lies over the message lies under Find's bar.
    let mut below = div().relative().flex_1().min_h_0().flex().flex_col().child(find::leave_field(col, w, cx));
    if let Some(p) = panel {
        below = below.child(p);
    }
    if let Some(d) = crate::views::attachments::sheet::sheet(w, &t, cx) {
        below = below.child(d);
    }
    // One question at a time, and only one that is drawn has the keys.
    if question::over(w).is_none() {
        area.asking.set(true);
        if let Some(d) = confirm_sheet(area, &t, w, cx).or_else(|| export_sheet(area, &t, w, cx)) {
            below = below.child(d);
        }
    }
    div()
        .id("reader")
        .debug_selector(|| "reader".into())
        .role(Role::Document)
        .aria_label("Reader")
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .child(measure)
        .children(find::bar(area, w, &t, cx))
        .child(below)
        .into_any_element()
}

/// While messages on screen wait for remote pictures, draw again whenever a
/// group of them is there.
fn look_for_pictures(state: &Rc<std::cell::RefCell<crate::reader::state::ReaderState>>, cx: &mut Context<MainView>) {
    {
        let mut s = state.borrow_mut();
        if s.looking || !s.waits_for_pictures() {
            return;
        }
        s.looking = true;
    }
    let state = Rc::downgrade(state);
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(crate::reader::pictures::LOOK).await;
            let Some(state) = state.upgrade() else { return };
            let waits = state.borrow().waits_for_pictures();
            if waits && state.borrow().pictures_due(Instant::now()) && this.update(cx, |_, cx| cx.notify()).is_err() {
                return;
            }
            if !waits {
                state.borrow_mut().looking = false;
                return;
            }
        }
    })
    .detach();
}

/// Laid over a card the reader was sent to: once the card's place is known, the
/// column scrolls to put its top at the top.
fn bring_to_top(st: std::rc::Rc<std::cell::RefCell<crate::reader::state::ReaderState>>) -> impl IntoElement {
    canvas(
        move |b, window, cx| {
            let mut s = st.borrow_mut();
            s.bring = None;
            let mut o = s.scroll.offset();
            let y = (o.y + s.scroll.bounds().top() + px(SPACING[2]) - b.top()).clamp(-s.scroll.max_offset().y, px(0.));
            if (o.y - y).abs() > px(0.5) {
                o.y = y;
                s.scroll.set_offset(o);
                window.defer(cx, |window, _| window.refresh());
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// What the reader says when a message's source could not be fetched.
const LOAD_FAILED: &str = "This message could not be loaded";

/// What it says when the source is here and can't be shown (REQ-RDR-41).
pub const SHOW_FAILED: &str = "Fini couldn't show this message.";

/// Whether the search result `t` could not be fetched, from any account.
fn result_failed(t: &ThreadId) -> bool {
    let sh = crate::reader::shared();
    let s = sh.borrow();
    s.remote.results.any_failed(t)
}

/// One plain line about a message; a failure has the remote-content banner's colours.
fn notice(t: &Theme, selector: String, line: String, failed: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .role(Role::Status)
        .aria_label(line.clone())
        .when(failed, |d| d.p(px(SPACING[2])).rounded(px(RADIUS_CHIP)).bg(t.hsla("bg.warning.tint")))
        .child(text(t, line, if failed { "warning.text" } else { "text.secondary" }, "font.ui"))
}

/// Text in the design's own type: Inter, or JetBrains Mono for header values.
pub(crate) fn tx(s: impl Into<SharedString>, size: f32, line: f32, weight: f32, colour: Hsla, mono: bool) -> gpui::Div {
    div()
        .font_family(if mono { "JetBrains Mono" } else { "Inter" })
        .text_size(px(size))
        .line_height(px(line))
        .font_weight(gpui::FontWeight(weight))
        .text_color(colour)
        .child(s.into())
}

/// A grey chip above the subject: account, Important, Starred.
fn chip(t: &Theme, lead: AnyElement, label: impl Into<SharedString>) -> gpui::Div {
    div().flex().items_center().gap(px(6.)).px(px(8.)).py(px(4.)).rounded(px(5.)).bg(t.hsla("bg.row.hover")).child(lead).child(tx(label, 12., 15., 400., t.hsla("text.secondary"), false))
}

/// The thread-reading frame's content column (D140).
const THREAD_COLUMN: f32 = 976.0;
/// The focused card's left rule and indent in a thread (2 pt rule, 12 pt pad).
const FOCUS_RING_INDENT: f32 = 14.0;

/// Which part of a message card to draw: the whole card, or (for the newest
/// message under the subject) its from-row and the rest apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Whole,
    Header,
    Body,
}

/// Chips, subject and (when lifted) the newest message's from-row over the
/// thread (the frame's "Message Header").
fn message_header(w: &WindowModel, tid: &ThreadId, t: &Theme, from_row: Option<AnyElement>) -> AnyElement {
    let s = w.shared.borrow();
    let mb = &s.mailbox;
    let thread = mb.thread(tid);
    let subject = thread.map(|th| th.subject.clone()).unwrap_or_default();
    let link = t.accent_hsla(AccentRole::Link);
    let mut chips = div().id("reader-chips").debug_selector(|| "reader-chips".into()).self_start().flex().items_center().gap(px(8.));
    for c in mb.reader_chips(tid) {
        chips = chips.child(match c {
            // The account's name, as the design draws it ("Deverge"); the
            // address is in the tooltip (D158).
            ReaderChip::Account { name, email, color } => {
                let dot = div().size(px(7.)).rounded_full().bg(crate::theme::to_hsla(t.account_color(color)));
                div()
                    .id("reader-account-chip")
                    .debug_selector(|| "reader-account-chip".into())
                    .tooltip(crate::views::main::a11y::tooltip(t, email))
                    .child(chip(t, dot.into_any_element(), name))
                    .into_any_element()
            }
            ReaderChip::Important => div().debug_selector(|| "reader-important-chip".into()).child(chip(t, crate::icons::icon("zap", 12., link).into_any_element(), "Important")).into_any_element(),
            // "Starred by Bob" when an agent starred it (the thread-reading frame).
            ReaderChip::Starred { by } => {
                let l = by.map(|who| format!("Starred by {who}")).unwrap_or_else(|| "Starred".into());
                div().child(chip(t, crate::icons::icon("star", 12., link).into_any_element(), l)).into_any_element()
            }
        });
    }
    let mut head = div()
        .debug_selector(|| "reader-header".into())
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(chips)
        .child(div().id("reader-subject").w_full().child(text(t, subject, "text.primary", "font.reader.subject").probe("reader-subject")));
    if let Some(f) = from_row {
        head = head.child(f);
    }
    head.into_any_element()
}

/// The summary block (REQ-RDR-26): its own tinted card above the messages,
/// labelled as untrusted, plain text only (the thread-reading frame).
fn summary_block(t: &Theme, s: &crate::state::mailbox::ThreadSummary) -> AnyElement {
    let label = format!("Summary · by {} · untrusted content", s.by);
    div()
        .id("thread-summary")
        .debug_selector(|| "thread-summary".into())
        .role(Role::Note)
        .aria_label(format!("{label}: {}", s.text))
        .w_full()
        .flex()
        .gap(px(10.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(8.))
        .bg(t.hsla("bg.row.hover"))
        .child(div().flex_none().pt(px(0.)).child(crate::icons::icon("sparkles", 14., t.accent_hsla(AccentRole::Link))))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(tx(label, 11., 13., 400., t.hsla("text.tertiary"), false))
                .child(tx(s.text.clone(), 13., 20., 400., t.hsla("text.sender.read"), false)),
        )
        .into_any_element()
}

/// The inline reply prompt under the thread: "Reply to Jordan…" and the
/// reply keys from the live keymap; a click starts the reply.
fn reply_prompt(w: &WindowModel, t: &Theme, to: String, cx: &mut Context<MainView>) -> AnyElement {
    let keys = {
        let s = w.shared.borrow();
        [("fini.reply", "reply"), ("fini.reply_all", "all"), ("fini.forward", "forward")]
            .iter()
            .filter_map(|(c, l)| s.keymap.bindings_for(c).into_iter().find(|b| b.context == "Mail").or_else(|| s.keymap.bindings_for(c).into_iter().next()).map(|b| format!("{} {l}", b.keys.display(s.keymap.platform))))
            .collect::<Vec<_>>()
            .join(" · ")
    };
    div()
        .id("reply-prompt")
        .debug_selector(|| "reply-prompt".into())
        .role(Role::Button)
        .aria_label(format!("Reply to {to}"))
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(13.))
        .py(px(11.))
        .rounded(px(8.))
        .bg(t.hsla("bg.sidebar"))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .cursor_pointer()
        .child(crate::icons::icon("reply", 14., t.hsla("text.secondary")))
        .child(div().flex_1().min_w_0().child(tx(format!("Reply to {to}…"), 13., 16., 400., t.hsla("text.tertiary"), false)))
        .child(tx(keys, 11., 15., 400., t.hsla("text.tertiary"), true))
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.run("fini.reply", None, window, cx)))
        .into_any_element()
}

/// "412 KB", as the attachment card shows a size.
pub(crate) fn size_label(b: usize) -> String {
    if b >= 1024 * 1024 {
        format!("{:.1} MB", b as f64 / 1_048_576.0)
    } else if b >= 1024 {
        format!("{} KB", (b as f64 / 1024.0).round())
    } else {
        format!("{b} B")
    }
}

fn ensure_quit_hook(cx: &mut Context<MainView>) {
    let sh = crate::reader::shared();
    if sh.borrow().quit_hook {
        return;
    }
    sh.borrow_mut().quit_hook = true;
    // App-level, not tied to this window: closing the first window must not
    // drop the cleanup (REQ-RDR-32).
    let app: &mut gpui::App = cx;
    app.on_app_quit(|_| {
        crate::reader::quit_cleanup();
        async {}
    })
    .detach();
}

#[allow(clippy::too_many_arguments)]
/// `widths` is (text body max, HTML column width or 0 before the first measure).
fn card(area: &ReaderArea, w: &WindowModel, i: usize, t: &Theme, dark: bool, clock: (i64, i32), widths: (f32, f32), part: Part, cx: &mut Context<MainView>) -> AnyElement {
    let (body_max, html_w) = widths;
    let st = area.state.clone();
    let mut s = area.state.borrow_mut();
    let focus = s.focus;
    let bring = s.bring == Some(i);
    let multi = s.cards.len() > 1;
    let s_thread = s.thread.clone();
    let c = &mut s.cards[i];
    if c.state == CardState::Collapsed {
        // The thread-reading frame's "Collapsed Message": a bordered row of
        // sender (180 pt), snippet and day-and-time.
        let label = format!("{}, {}", c.sender, c.snippet);
        let when = crate::timefmt::card_time(c.date_ms, clock.0, clock.1);
        return div()
            .id(("reader-card-line", i))
            .debug_selector(move || format!("reader-card-line-{i}"))
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(false)
            .w_full()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(13.))
            .py(px(9.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.hsla("border.subtle"))
            .cursor_pointer()
            .child(div().w(px(180.)).flex_none().overflow_hidden().child(tx(c.sender.clone(), 13., 16., 500., t.hsla("text.primary"), false)))
            .child(div().flex_1().min_w_0().overflow_hidden().child(tx(c.snippet.clone(), 13., 16., 400., t.hsla("text.secondary"), false)))
            .child(div().flex_none().child(tx(when, 12., 15., 400., t.hsla("text.tertiary"), false)))
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                st.borrow_mut().expand(i, dark);
                cx.notify();
            }))
            .into_any_element();
    }
    // The frame's "From Row": initials avatar, name and address, then
    // "to … · 9:41 am".
    let from = c.parsed.header("From").map(|h| h.value.clone()).unwrap_or_default();
    let email = from.rsplit_once('<').map(|(_, r)| r.trim().trim_end_matches('>').to_string()).unwrap_or_default();
    let to = c.parsed.header("To").map(|h| h.value.trim().to_string()).unwrap_or_default();
    let initials = c.sender.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase();
    let name_line = if email.is_empty() { c.sender.clone() } else { format!("{}  <{email}>", c.sender) };
    let time = crate::timefmt::reader_time(c.date_ms, clock.0, clock.1);
    // In a narrow pane each line stays one line and ellipsises; the To list
    // gives way before the time does. The full text is in the label and the
    // column's tooltip.
    let mut full = if to.is_empty() { format!("{name_line}\n{time}") } else { format!("{name_line}\nto {to} · {time}") };
    // One line about the sender at most: amber or plain here, red above the
    // body (D192).
    let (red, amber) = match c.notice.clone() {
        Some(n) if n.is_red() => (Some(n.text()), None),
        n => (None, n),
    };
    if let Some(n) = &amber {
        full = format!("{full}\n{}", n.text());
    }
    let mut to_line = div().font_family("Inter").text_size(px(12.)).line_height(px(15.)).font_weight(gpui::FontWeight(400.)).text_color(t.hsla("text.tertiary")).flex().flex_row().min_w_0().overflow_hidden().whitespace_nowrap();
    if !to.is_empty() {
        to_line = to_line.child(div().min_w_0().truncate().debug_selector(move || format!("reader-to-list-{i}")).child(format!("to {to}"))).child(div().flex_none().child(" · "));
    }
    let to_line = to_line.child(div().flex_none().debug_selector(move || format!("reader-to-time-{i}")).child(time.clone()));
    let label = if to.is_empty() { format!("{name_line}, {time}, open; collapse") } else { format!("{name_line}, to {to}, {time}, open; collapse") };
    // A click on an open message's header folds it back to its line.
    let st_fold = st.clone();
    let mut column = div()
        .id(("reader-from-column", i))
        .tooltip(crate::views::main::a11y::tooltip(t, full))
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(tx(name_line, 13., 16., 500., t.hsla("text.primary"), false).truncate().probe(format!("reader-from-name-{i}")))
        .child(to_line.probe(format!("reader-to-{i}")));
    if let Some(n) = amber {
        // Its own line under the to-line, inside the text column, so it never
        // squeezes the addresses beside it.
        let l = n.text();
        let (sel, says) = match &n {
            // The address alone is drawn: a long name must not push it out of sight.
            SenderNotice::ReplyToElsewhere { .. } => ("reply-to-mismatch", format!("Reply goes to another domain: {}", c.parsed.header("Reply-To").map_or("", |h| &h.value))),
            SenderNotice::ServiceReplyTo { .. } => ("reply-to-service", l.clone()),
            _ => ("sender-notice", l.clone()),
        };
        let plain = n.is_plain();
        column = column.child(
            div()
                .id((sel, i))
                .debug_selector(move || format!("{sel}-{i}"))
                .role(if plain { Role::Label } else { Role::Alert })
                .aria_label(says)
                .mt(px(2.))
                .self_start()
                .max_w_full()
                .min_w_0()
                .when(!plain, |d| d.px(px(SPACING[1])).rounded(px(RADIUS_CHIP)).bg(t.hsla("bg.warning.tint")))
                .child(text(t, l, if plain { "text.secondary" } else { "warning.text" }, "font.ui").truncate()),
        );
    }
    let header = div()
        .id(("reader-from", i))
        .debug_selector(move || format!("reader-from-{i}"))
        .role(Role::Button)
        .aria_label(label)
        .aria_expanded(true)
        .cursor_pointer()
        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
            st_fold.borrow_mut().collapse(i);
            cx.notify();
        }))
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .child(div().size(px(30.)).flex_none().rounded_full().bg(t.hsla("border.subtle")).flex().items_center().justify_center().child(tx(initials, 11., 13., 600., t.hsla("text.secondary"), false)))
        .child(column);
    if part == Part::Header {
        return header.into_any_element();
    }
    let html = c.is_html();
    let has_plain = !c.parsed.text_bodies.is_empty() && !c.parsed.html_bodies.is_empty();
    let showing_plain = c.body.as_ref().is_some_and(|b| b.showing_plain);
    let mut actions = div().flex().flex_row().gap(px(SPACING[2]));
    let has_actions = html || has_plain;
    if html {
        let st2 = st.clone();
        actions = actions.child(button(t, ("open-in-browser", i), format!("open-in-browser-{i}"), "Open in browser".into()).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            let e = st2.borrow_mut().open_in_browser(i);
            apply(this, e, window, cx);
        })));
    }
    if html && dark {
        let l = if c.toggle == DarkToggle::Original { "Adapt colours" } else { "Show original colours" };
        let st2 = st.clone();
        actions = actions.child(button(t, ("original-colours", i), format!("original-colours-{i}"), l.into()).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            st2.borrow_mut().focus = i;
            this.run(ORIGINAL_COLOURS, None, window, cx);
        })));
    }
    if has_plain {
        let l = if showing_plain { "Show HTML" } else { "Show plain text" };
        let st2 = st.clone();
        actions = actions.child(button(t, ("plain-toggle", i), format!("plain-toggle-{i}"), l.into()).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
            st2.borrow_mut().show_plain(i, !showing_plain);
            cx.notify();
        })));
    }
    let thread_id = s_thread.clone().unwrap_or_else(|| ThreadId::new(""));
    let atts = c.chips.clone().unwrap_or_default();
    let unconfirmed = c.facts.as_ref().is_some_and(|f| f.auth == Auth::Fail);
    let in_screener = c.in_screener;
    let msg_id = c.id.clone();
    // Flat on the pane as the frame draws one message; in a longer thread
    // the focused message carries a focus-ring rule at its left.
    let mut card = div()
        .id(("reader-card", i))
        .debug_selector(move || format!("reader-card-{i}"))
        .relative()
        .flex()
        .flex_col()
        .gap(px(20.))
        .when(bring, |d| d.child(bring_to_top(st.clone())))
        .when(i == 0 && part == Part::Whole, |d| d.mt(px(-8.)))
        .when(multi && i == focus && part == Part::Whole, |d| d.pl(px(FOCUS_RING_INDENT - 2.)).border_l_2().border_color(t.accent_hsla(AccentRole::FocusRing)))
        .when(part == Part::Whole, |d| d.child(header));
    if let Some(l) = red {
        let bg = crate::theme::tokens::COMPOSITES.iter().find(|c| c.0 == "banner.critical").map_or("bg.critical.tint", |c| c.2);
        card = card.child(
            div()
                .id(("sender-banner", i))
                .debug_selector(move || format!("sender-banner-{i}"))
                .role(Role::Alert)
                .aria_label(l.clone())
                .p(px(SPACING[2]))
                .rounded(px(RADIUS_CHIP))
                .bg(t.hsla(bg))
                .child(text(t, l, "critical.text", "font.ui")),
        );
    }
    if has_actions {
        card = card.child(actions);
    }
    if let Some(b) = c.body.as_ref().and_then(|b| b.banner.clone()) {
        let mut banner = div()
            .id(("remote-banner", i))
            .debug_selector(move || format!("remote-banner-{i}"))
            .role(Role::Alert)
            .aria_label(format!("{} {}", b.text, b.ip_note.unwrap_or("")))
            .flex()
            .flex_col()
            .gap(px(SPACING[1]))
            .p(px(SPACING[2]))
            .rounded(px(RADIUS_CHIP))
            .bg(t.hsla("bg.warning.tint"))
            .child(text(t, b.text.clone(), "warning.text", "font.ui"));
        if let Some(note) = b.ip_note {
            banner = banner.child(text(t, note, "text.secondary", "font.ui"));
        }
        let mut row = div().flex().flex_row().gap(px(SPACING[2]));
        for (k, choice) in b.choices.iter().copied().enumerate() {
            let st2 = st.clone();
            row = row.child(button(t, ("remote-choice", i * 8 + k), format!("remote-choice-{i}-{k}"), choice.label().into()).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                st2.borrow_mut().choose(i, choice);
                cx.notify();
            })));
        }
        card = card.child(banner.child(row));
    }
    if c.body.as_ref().is_some_and(|b| b.simplified_chip()) {
        card = card.child(
            div()
                .id(("simplified-chip", i))
                .debug_selector(move || format!("simplified-chip-{i}"))
                .role(Role::Status)
                .aria_label(SIMPLIFIED_CHIP)
                .px(px(SPACING[1]))
                .rounded(px(RADIUS_CHIP))
                .bg(t.hsla("bg.badge"))
                .child(text(t, SIMPLIFIED_CHIP, "text.secondary", "font.ui")),
        );
    }
    if c.missing && crate::reader::shared().borrow().remote.bodies.has_failed(&(c.account.clone(), c.id.clone())) {
        card = card.child(notice(t, format!("reader-load-failed-{i}"), LOAD_FAILED.into(), true));
    }
    if c.broken {
        let link = w.shared.borrow().mailbox.account(&c.account).and_then(|a| crate::views::main::copy::gmail_link(&a.account, &thread_id));
        let line = if link.is_some() { format!("{SHOW_FAILED} It is still in Gmail.") } else { SHOW_FAILED.to_string() };
        let open = link.map(|url| div().flex().flex_row().child(button(t, ("open-in-gmail", i), format!("open-in-gmail-{i}"), "Open in Gmail".into()).on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url))));
        card = card.child(notice(t, format!("reader-show-failed-{i}"), line, true).flex().flex_col().gap(px(SPACING[1])).children(open));
    }
    let body_text = c.body_text();
    let invite = invite::for_message(&mut s, i, &w.shared, t, cx);
    // In a thread every card keeps room for the focus ring's indent, so
    // moving focus never lays an email out again.
    let html_w = if multi && html_w > 0.0 { html_w - FOCUS_RING_INDENT } else { html_w };
    let body = body_view(&mut s, i, t, area, body_text, (body_max, html_w), cx);
    let file_note = s.file_note.clone().filter(|n| n.message == msg_id);
    drop(s);
    let mut body_col = div().flex().flex_col().gap(px(14.)).children(invite).child(body);
    if !atts.is_empty() {
        let mut row = div().flex().flex_wrap().gap(px(8.));
        for (k, (name, size, invite, risk)) in atts.into_iter().enumerate() {
            let size = size_label(size as usize);
            // What the file is, raised for its message (REQ-ATT-12, REQ-ATT-38).
            let risk = crate::attachments::risk::raised(&risk, unconfirmed, in_screener);
            let why = risk.tooltip();
            let mark = match risk.level {
                Risk::Dangerous => Some(("critical.text", "bg.critical.tint")),
                Risk::Caution => Some(("warning.text", "bg.warning.tint")),
                Risk::None => None,
            };
            let icon = if mark.is_some() { "triangle-alert" } else if invite { "calendar" } else { "file-text" };
            let (t1, m1, t2, m2) = (thread_id.clone(), msg_id.clone(), thread_id.clone(), msg_id.clone());
            let full = name.clone();
            row = row.child(
                div()
                    .id(("attachment", i * 100 + k))
                    .debug_selector(move || format!("attachment-{i}-{k}"))
                    .role(Role::Button)
                    .aria_label(if mark.is_some() { format!("{name}, {size}, {why}") } else { format!("{name}, {size}") })
                    .when_some(mark, |d, (_, bg)| d.bg(t.hsla(bg)))
                    .tooltip(crate::views::main::a11y::tooltip(t, if mark.is_some() { format!("{full}\n{why}") } else { full }))
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    // The design strokes inside the box; GPUI's border sits
                    // outside the padding, so pad 1 pt less.
                    .px(px(11.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.hsla("border.subtle"))
                    .cursor_pointer()
                    .child(div().flex_none().when(mark.is_some(), |d| d.debug_selector(move || format!("attachment-risk-{i}-{k}"))).child(crate::icons::icon(icon, 16., t.hsla(mark.map_or("text.secondary", |m| m.0)))))
                    .child(crate::views::attachments::chip_name(tx(name, 12., 15., 400., t.hsla(mark.map_or("text.primary", |m| m.0)), false)).probe(format!("attachment-name-{i}-{k}")))
                    .child(tx(size, 12., 15., 400., t.hsla("text.tertiary"), false).flex_none().probe(format!("attachment-size-{i}-{k}")))
                    // A click opens the file, through the risk check (REQ-ATT-12,
                    // REQ-ATT-39); the chip keeps focus, so Space is Quick Look
                    // and Enter opens again (D166).
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if focus_chip(this, &t1, &m1, k) {
                            this.run("fini.attachment.open", None, window, cx);
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if focus_chip(this, &t2, &m2, k) {
                                let apps = crate::attachments::area(&mut this.model, |a, _| a.open_with_apps()).unwrap_or_default();
                                let n = crate::attachments::area(&mut this.model, |a, _| a.strip.chips().len()).unwrap_or(0);
                                let items = crate::menus::attachment_chip_menu(&this.model.shared.borrow().keymap, n, &apps);
                                this.model.row_menu = (!items.is_empty()).then(|| crate::views::main::model::RowMenu { items, at: (f32::from(e.position.x), f32::from(e.position.y)), highlight: None, submenu: None });
                            }
                            cx.notify();
                        }),
                    ),
            );
        }
        body_col = body_col.child(row);
    }
    if let Some(n) = file_note {
        body_col = body_col.child(notice(t, format!("attachment-note-{i}"), n.line, false));
    }
    card = card.child(body_col);
    card.into_any_element()
}

/// Put chip `k` of message `message` in focus, the strip built from the raw
/// source in memory; key focus moves to the reader so the strip's keys apply.
fn focus_chip(this: &mut MainView, thread: &ThreadId, message: &MessageId, k: usize) -> bool {
    let ok = crate::attachments::area(&mut this.model, |a, w| {
        let same = a.strip.records.first().is_some_and(|r| &r.message == message);
        // Chip k here is chip k of the message's source, not of the store's records.
        let shown = (same && a.has_source()) || a.show_message(w, thread, message) || same;
        if shown && k < a.strip.chips().len() {
            a.strip.focused = Some(k);
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if ok {
        this.model.focus = crate::views::main::model::Pane::Reader;
    }
    ok
}

fn body_view(s: &mut ReaderState, i: usize, t: &Theme, area: &ReaderArea, body_text: String, widths: (f32, f32), cx: &mut Context<MainView>) -> AnyElement {
    let (body_max, html_w) = widths;
    let base = div()
        .id(("reader-body", i))
        .debug_selector(move || format!("reader-body-{i}"))
        .role(Role::Document)
        .aria_label("Message body")
        .aria_value(body_text.clone());
    if html_w > 0.0 && s.cards[i].is_html() {
        s.fit_width(i, html_w);
    }
    let c: &Card = &s.cards[i];
    let (scroll_x, hover) = (c.scroll_x.clone(), c.hover);
    // The column the body was laid out for; an email wider than it was laid
    // out at its own width and is drawn shrunk to this.
    let fit_w = c.body.as_ref().map(|b| b.width() as f32).unwrap_or(f32::MAX);
    match c.body.as_ref().map(|b| &b.body) {
        // Drawn at its full laid-out size: the card is as tall as the email
        // and scrolls with the reader; there is no inner scroll or clip.
        Some(Body::Html(_)) => {
            let Some((cols, rows)) = c.painted_size() else { return base.into_any_element() };
            let scale = crate::reader::shared().borrow().scale.max(0.01);
            let laid_w = cols as f32 / scale;
            // A column too narrow for mail: full size, scrolled sideways (D176).
            let sideways = scrolls_sideways(html_w);
            // Logical px drawn per laid-out px: 1, or less for a shrunk email.
            let zoom = if laid_w > fit_w && !sideways { fit_w / laid_w } else { 1.0 };
            let (w_px, h_px) = (laid_w * zoom, rows as f32 / scale * zoom);
            let bounds: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds::default()));
            let b3 = bounds.clone();
            let st = area.state.clone();
            let picture = strips::layer(&st, i, rows, scale / zoom);
            let layer = select::layer(&st, s, i, zoom, bounds.clone(), t, cx);
            let found = s.find.is_some().then(|| find::layer(&st, i, zoom, sideways, t));
            let (hv, hv_out) = (area.state.clone(), area.state.clone());
            // The cursor says what is under it (REQ-RDR-36): a pointing hand
            // only over a link, an I-beam over text, an arrow elsewhere.
            let cursor = match hover {
                Hover::Link => CursorStyle::PointingHand,
                Hover::Text => CursorStyle::IBeam,
                Hover::Empty => CursorStyle::Arrow,
            };
            let body = base
                .relative()
                .flex_none()
                .w(px(w_px))
                .h(px(h_px))
                .cursor(cursor)
                .child(picture)
                .children(found)
                .child(layer)
                // A hit test per move on the render thread; no layout or paint.
                // Drawn again only when what is under the mouse changes.
                .on_mouse_move(cx.listener(move |_, e: &MouseMoveEvent, _, cx| {
                    let b = b3.get();
                    let (x, y) = (f32::from(e.position.x - b.origin.x) / zoom, f32::from(e.position.y - b.origin.y) / zoom);
                    if hv.borrow_mut().hover(i, x, y) {
                        cx.notify();
                    }
                }))
                .on_hover(cx.listener(move |_, over: &bool, _, cx| {
                    if !*over && hv_out.borrow_mut().unhover(i) {
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    // A link opens when the button comes up without a drag (REQ-RDR-37).
                    cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                        st.borrow_mut().press_body(i, select::to_body(bounds.get(), e.position, zoom), e.click_count);
                        cx.notify();
                    }),
                );
            if sideways { sideways_scroll(i, t, body.into_any_element(), html_w, w_px, scroll_x, cx) } else { body.into_any_element() }
        }
        Some(Body::Simplified(_)) => {
            let label = text_with_hits(s, area, i, None, t, body_text, "text.primary");
            base.max_w(px(body_max)).child(label).into_any_element()
        }
        Some(Body::Plain(blocks)) => {
            // A text body is one paragraph per line: lines sit flush and a
            // blank line is the 14 pt gap between paragraphs (D134).
            let mut d = base.max_w(px(body_max)).flex().flex_col();
            for (j, (depth, p)) in plain_paragraphs(blocks).into_iter().enumerate() {
                if depth == 0 && p.trim().is_empty() {
                    d = d.child(selectable(&*s, area, i, j, div().h(px(14.)).into_any_element(), t, cx));
                    continue;
                }
                let para = text_with_hits(s, area, i, Some(j), t, p, if depth > 0 { "text.secondary" } else { "text.primary" });
                let para = if depth > 0 { para.pl(px(SPACING[3] * depth as f32)).border_l_2().border_color(t.hsla("border.subtle")) } else { para };
                d = d.child(selectable(&*s, area, i, j, para.into_any_element(), t, cx));
            }
            d.into_any_element()
        }
        None => base.max_w(px(body_max)).into_any_element(),
    }
}

/// Text of a body, with what Find found in it tinted, or else the words of the
/// search it was opened from (REQ-SRC-12).
fn text_with_hits(s: &ReaderState, area: &ReaderArea, i: usize, para: Option<usize>, t: &Theme, text: String, token: &str) -> gpui::Div {
    let hits = s.find_in_text(i, para, &text);
    if hits.is_empty() {
        let hl = s.highlights(&text);
        return crate::views::main::label_hl(t, text, hl, token, "font.reader.body");
    }
    find::text(&area.state, s.find_bringing(), t, text, hits, token, "font.reader.body")
}

/// An HTML body `body_w` pt wide in a column only `col_w` pt wide (REQ-RDR-35,
/// D176): clipped to the column and scrolled sideways, with a scroll bar
/// under it. A vertical wheel over it still scrolls the reader.
fn sideways_scroll(i: usize, t: &Theme, body: AnyElement, col_w: f32, body_w: f32, scroll: gpui::ScrollHandle, cx: &mut Context<MainView>) -> AnyElement {
    let max = (body_w - col_w).max(0.0);
    let at = (-f32::from(scroll.offset().x)).clamp(0.0, max);
    let thumb = (col_w * col_w / body_w.max(1.0)).min(col_w);
    let left = if max > 0.0 { at / max * (col_w - thumb) } else { 0.0 };
    let wheel = scroll.clone();
    div()
        .w(px(col_w))
        .flex()
        .flex_col()
        .gap(px(SPACING[1]))
        .child(
            div()
                .id(("reader-body-scroll", i))
                .debug_selector(move || format!("reader-body-scroll-{i}"))
                .w_full()
                .flex()
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .track_scroll(&scroll)
                // macOS reports shift+wheel as a sideways delta, handled
                // above; a device that reports it as vertical scrolls the same.
                .on_scroll(cx.listener(move |_, e: &ScrollEvent, window, cx| {
                    let d = e.delta.pixel_delta(window.line_height());
                    if e.modifiers.shift && d.x == px(0.) && d.y != px(0.) {
                        let mut o = wheel.offset();
                        o.x = (o.x + d.y).clamp(px(-max), px(0.));
                        wheel.set_offset(o);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(body),
        )
        .child(
            div().relative().w_full().h(px(6.)).child(
                div()
                    .debug_selector(move || format!("reader-body-scrollbar-{i}"))
                    .absolute()
                    .top_0()
                    .left(px(left))
                    .w(px(thumb))
                    .h_full()
                    .rounded_full()
                    .bg(t.hsla("text.tertiary").opacity(0.5)),
            ),
        )
        .into_any_element()
}

/// One paragraph of a text body: drag across paragraphs (or double-click
/// one) to select text that R/A/F then quote (REQ-CMP-21). Never takes key focus.
fn selectable(s: &ReaderState, area: &ReaderArea, card: usize, para: usize, child: AnyElement, t: &Theme, cx: &mut Context<MainView>) -> AnyElement {
    let (down, up) = (area.state.clone(), area.state.clone());
    let mut d = div()
        .id(("reader-para", card * 10_000 + para))
        .debug_selector(move || format!("reader-para-{card}-{para}"))
        .child(child)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                let mut st = down.borrow_mut();
                if e.click_count >= 2 {
                    st.select_paragraphs(card, para..=para);
                } else {
                    st.press_paragraph(card, para);
                }
                cx.notify();
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |_, _: &MouseUpEvent, _, cx| {
                up.borrow_mut().release_paragraph(card, para);
                cx.notify();
            }),
        );
    if s.is_selected(card, para) {
        d = d.bg(t.accent_hsla(crate::theme::AccentRole::Selection)).rounded(px(RADIUS_CHIP));
    }
    d.into_any_element()
}

/// The metadata panel (H, REQ-RDR-19 to 24) as the frame docks it under the
/// message: auth badges, then a key/value grid of the headers present. Copy
/// buttons show on hover; each hop is a segment of the Received line.
fn metadata_panel(area: &ReaderArea, t: &Theme, w: &WindowModel, class: Option<fini_core::class::MailClass>, cx: &mut Context<MainView>) -> AnyElement {
    let Some(p) = area.state.borrow().metadata_panel() else { return div().into_any_element() };
    let (n_msgs, msg_id) = {
        let s = area.state.borrow();
        (s.cards.len(), s.cards.get(s.focus).map(|c| c.id.clone()))
    };
    let key = {
        let s = w.shared.borrow();
        s.keymap.bindings_for(crate::reader::METADATA).into_iter().next().map(|b| b.keys.display(s.keymap.platform)).unwrap_or_default()
    };
    let (sec, ter, val) = (t.hsla("text.secondary"), t.hsla("text.tertiary"), t.hsla("text.sender.read"));
    let aria = format!("Metadata: {}", p.verdict_label());
    // The frames size the panel to end under its Thread row (D153): 209 pt
    // in the inbox's narrow reader, where two rows wrap, 178 pt in a thread
    // window. Two markers measure the panel's top and the grid's bottom.
    let fit = area.metadata_fit.clone();
    let top: Rc<std::cell::Cell<f32>> = Rc::default();
    let top2 = top.clone();
    let mut d = div()
        .relative()
        .child(canvas(move |b, _, _| top2.set(f32::from(b.origin.y)), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .px(px(t.metrics().reader_padding_x))
        .pt(px(16.))
        .pb(px(METADATA_PAD_BOTTOM))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(crate::icons::icon("scan-search", 14., sec))
                .child(tx("Message metadata", 12., 15., 600., sec, false).probe("metadata-title"))
                .child(div().flex_1())
                .child(tx(format!("{key}  raw headers"), 11., 15., 400., ter, true)),
        );
    // Auth badges: the provider's verdict per method, with Fini's local
    // result named when it differs (REQ-RDR-20).
    let rows = p.auth_rows.clone().unwrap_or_else(|| p.local_only.clone());
    // One row, clipped at the pane's edge as the frame draws it; each badge
    // carries its full result in its accessibility label.
    // The badges run on to the panel's edge and are clipped there, as in the
    // design frame (D137).
    let mut badges = div().mr(px(-t.metrics().reader_padding_x)).flex().gap(px(8.)).overflow_hidden();
    for (k, r) in rows.iter().enumerate() {
        let method = format!("{:?}", r.method).to_uppercase();
        let mut short = format!("{method} {}", r.provider.label());
        let mut full = format!("{method} {}", r.provider.label().to_uppercase());
        match r.method {
            Method::Dkim => {
                if let Some(dm) = &r.domain {
                    short.push_str(&format!(" · d={dm}"));
                    full.push_str(&format!(" d={dm}"));
                }
                if let Some(sel) = &r.selector {
                    full.push_str(&format!(" s={sel}"));
                }
            }
            Method::Dmarc => {
                if let Some(pol) = &r.policy {
                    short.push_str(&format!(" · p={}", pol.to_lowercase()));
                }
                if let Some(dm) = &r.domain {
                    full.push_str(&format!(" header.from={dm}"));
                }
            }
            Method::Spf => {
                if let Some(dm) = &r.domain {
                    full.push_str(&format!(" smtp.mailfrom={dm}"));
                }
            }
            _ => {}
        }
        if let Some(loc) = r.local {
            full.push_str(&format!(" · local {}", loc.label().to_uppercase()));
            if r.disagrees {
                short.push_str(&format!(" · local {}", loc.label()));
            }
        }
        if let Some(n) = r.note {
            full.push_str(&format!(" · {n}"));
        }
        let pass = r.provider == fini_mime::authres::AuthStatus::Pass && !r.disagrees;
        let (fg, border, bg) = if r.disagrees || !pass && r.provider != fini_mime::authres::AuthStatus::None {
            (t.hsla("critical.text"), t.hsla("critical.bar"), Some(t.hsla("bg.critical.tint")))
        } else if pass {
            (t.hsla("success.text"), t.hsla("border.success"), None)
        } else {
            (sec, t.hsla("border.subtle"), None)
        };
        badges = badges.child(
            div()
                .id(("auth-row", k))
                .debug_selector(move || format!("auth-row-{k}"))
                .role(Role::Label)
                .aria_label(full)
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(7.))
                .py(px(3.))
                .flex_none()
                .rounded(px(5.))
                .border_1()
                .border_color(border)
                .when_some(bg, |e, bg| e.bg(bg))
                .child(crate::icons::icon(if pass { "check" } else { "triangle-alert" }, 12., fg))
                .child(tx(short, 11., 15., 400., fg, true)),
        );
    }
    if !p.received.is_empty() {
        let tls: Vec<Option<String>> = p.received.iter().map(|h| h.tls.clone()).collect();
        let all = tls.iter().all(Option::is_some);
        let ver = |v: &str| v.to_uppercase().trim_start_matches("TLSV").trim_start_matches("TLS").replace('_', ".").trim_start_matches('V').to_string();
        let (label, ok) = match tls.first().cloned().flatten() {
            Some(v) if all && tls.iter().all(|x| x.as_deref() == Some(v.as_str())) => (format!("TLS {} all hops", ver(&v)), true),
            _ if all => ("TLS all hops".to_string(), true),
            _ => (format!("No TLS on {} of {} hops", tls.iter().filter(|x| x.is_none()).count(), tls.len()), false),
        };
        let fg = if ok { t.hsla("success.text") } else { t.hsla("warning.text") };
        badges = badges.child(
            div()
                .id("tls-badge")
                .debug_selector(|| "tls-badge".into())
                .role(Role::Label)
                .aria_label(label.clone())
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(7.))
                .py(px(3.))
                .flex_none()
                .rounded(px(5.))
                .border_1()
                .border_color(if ok { t.hsla("border.success") } else { t.hsla("border.subtle") })
                .when(!ok, |e| e.bg(t.hsla("bg.warning.tint")))
                .child(crate::icons::icon(if ok { "check" } else { "triangle-alert" }, 12., fg))
                .child(tx(label, 11., 15., 400., fg, true)),
        );
    }
    d = d.child(badges);
    // The header grid: fields that are present (the panel's data keeps the
    // absent ones as "none"), then Received, then Gmail's thread facts.
    let grid_row = |key: &str, value: AnyElement, copies: Vec<(usize, &'static str, String)>, highlighted: bool, cx: &mut Context<MainView>| -> AnyElement {
        let group: SharedString = format!("meta-row-{key}").into();
        let mut row = div()
            .group(group.clone())
            .relative()
            .w_full()
            .flex()
            .items_start()
            .gap(px(16.))
            .when(highlighted, |e| e.bg(t.hsla("bg.warning.tint")))
            .child(div().w(px(96.)).flex_none().child(tx(key.to_string(), 12., 16., 400., ter, true)))
            .child(div().flex_1().min_w_0().child(value));
        // Copy buttons float over the row's right end on hover and take no
        // width, so values wrap where the design frame wraps them (D137).
        let mut tools = div().absolute().top_0().right_0().flex().gap(px(4.)).pl(px(6.)).bg(t.hsla("bg.sidebar"));
        let any = !copies.is_empty();
        for (k, lab, copy) in copies {
            let g = group.clone();
            tools = tools.child(
                div()
                    .id(("copy-field", k))
                    .debug_selector(move || format!("copy-{lab}"))
                    .role(Role::Button)
                    .aria_label(format!("Copy {lab}"))
                    .flex_none()
                    .cursor_pointer()
                    .opacity(0.)
                    .group_hover(g, |s| s.opacity(1.))
                    .child(crate::icons::icon("copy", 12., ter))
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()));
                    })),
            );
        }
        if any {
            row = row.child(tools.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.)));
        }
        row.into_any_element()
    };
    let mut grid = div().debug_selector(|| "metadata-grid".into()).w_full().flex().flex_col().gap(px(6.));
    let mut k = 0usize;
    for f in p.identity.iter().chain(&p.lists) {
        if f.display == "none" {
            k += 1;
            continue;
        }
        let colour = if f.highlighted { t.hsla("warning.text") } else { val };
        // Return-Path reads as the bare address, as in the design frame; the
        // copy button still copies the header as received (D137).
        let shown = if f.label == "Return-Path" { f.display.trim_start_matches('<').trim_end_matches('>').to_string() } else { f.display.clone() };
        let v = tx(shown, 12., 16., 400., colour, true).into_any_element();
        grid = grid.child(grid_row(f.label, v, vec![(k, f.label, f.copy.clone())], f.highlighted, cx));
        k += 1;
    }
    if !p.received.is_empty() {
        let n = p.received.len();
        let mut line = div().flex().flex_wrap().child(tx(format!("{n} hop{} · ", if n == 1 { "" } else { "s" }), 12., 16., 400., val, true));
        for (hk, h) in p.received.iter().enumerate().rev() {
            let host = h.by_host.clone().unwrap_or_else(|| "?".into());
            let detail = format!(
                "{} {} {}",
                host,
                h.ip.clone().unwrap_or_default(),
                h.delay_secs.map(|s| format!("+{s}s")).unwrap_or_default()
            );
            line = line.child(
                div()
                    .id(("hop-row", hk))
                    .debug_selector(move || format!("hop-row-{hk}"))
                    .role(Role::Label)
                    .aria_label(detail)
                    .when(h.slow, |e| e.bg(t.hsla("bg.warning.tint")))
                    .child(tx(host, 12., 16., 400., if h.slow { t.hsla("warning.text") } else { val }, true)),
            );
            line = line.child(tx(" ← ", 12., 16., 400., val, true));
        }
        let origin = p.received.first().and_then(|h| h.ip.clone().or_else(|| h.from_host.clone())).unwrap_or_default();
        line = line.child(tx(origin, 12., 16., 400., val, true));
        grid = grid.child(grid_row("Received", line.into_any_element(), vec![], false, cx));
    }
    let fact = |l: &str| p.provider.iter().find(|f| f.label == l && f.display != "none");
    let (labels, tid) = (fact("Labels"), fact("Provider thread ID"));
    if labels.is_some() || tid.is_some() {
        let mut parts = Vec::new();
        if let Some(f) = tid {
            parts.push(format!("threadId {}", f.display));
        }
        parts.push(format!("{n_msgs} message{}", if n_msgs == 1 { "" } else { "s" }));
        if let Some(f) = labels {
            parts.push(format!("gmail labels: {}", f.display));
        }
        let copies = [tid, labels].into_iter().flatten().enumerate().map(|(j, f)| (100 + j, f.label, f.copy.clone())).collect();
        grid = grid.child(grid_row("Thread", tx(parts.join(" · "), 12., 16., 400., val, true).into_any_element(), copies, false, cx));
    }
    for (j, f) in p.provider.iter().enumerate() {
        if f.display == "none" || f.label == "Labels" || f.label == "Provider thread ID" {
            continue;
        }
        let v = tx(f.display.clone(), 12., 16., 400., val, true).into_any_element();
        grid = grid.child(grid_row(f.label, v, vec![(200 + j, f.label, f.copy.clone())], false, cx));
    }
    let fit2 = fit.clone();
    d = d.child(grid.relative().child(
        canvas(
            move |b, window, _| {
                let h = f32::from(b.origin.y + b.size.height) - top.get() + METADATA_PAD_BOTTOM;
                if (h - fit2.get()).abs() > 0.5 {
                    fit2.set(h);
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    ));
    if let Some(line) = msg_id.and_then(|id| crate::reader::classified_as(&id, class)) {
        // Starts exactly at the fold: the column's 12 pt gap plus this
        // margin equals the panel's bottom padding (D153).
        d = d.child(div().id("classified-as").debug_selector(|| "classified-as".into()).mt(px(METADATA_PAD_BOTTOM - 12.)).role(Role::Label).aria_label(line.clone()).child(tx(line, 12., 16., 400., sec, false)));
    }
    // The panel ends under the Thread row, at most 210 pt (D137, D153);
    // anything below (the Classified as line, extra provider fields) scrolls.
    let cap = match fit.get() {
        h if h > 0. => h.min(METADATA_PANEL_H),
        _ => METADATA_PANEL_H,
    };
    div()
        .id("metadata-panel")
        .debug_selector(|| "metadata-panel".into())
        .role(Role::Group)
        .aria_label(aria)
        .flex_none()
        .w_full()
        .max_h(px(cap))
        .overflow_y_scroll()
        .bg(t.hsla("bg.sidebar"))
        .border_t_1()
        .border_color(t.hsla("border.subtle"))
        .child(d)
        .into_any_element()
}

/// The Downloads folder from Settings, `~` expanded.
pub fn downloads_folder(setting: &str) -> std::path::PathBuf {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    match (setting.strip_prefix("~/").or_else(|| (setting == "~").then_some("")), home) {
        (Some(rest), Some(h)) => h.join(rest),
        (Some(_), None) => crate::storage::downloads_dir(),
        (None, _) if setting.is_empty() => crate::storage::downloads_dir(),
        (None, _) => std::path::PathBuf::from(setting),
    }
}

/// The metadata panel's docked height in the inbox design frame.
const METADATA_PANEL_H: f32 = 210.;
const METADATA_PAD_BOTTOM: f32 = 18.;

/// The raw source view (REQ-RDR-25) as the design frame
/// window-metadata-and-raw-source draws it (D142): tabs for the header
/// section, the whole source, the MIME tree and the authentication results
/// over one bordered monospaced card; the decoded/exact toggle and copy on
/// the right.
fn raw_view(area: &ReaderArea, t: &Theme, cx: &mut Context<MainView>) -> AnyElement {
    use crate::reader::state::RawTab;
    let s = area.state.borrow();
    let Some(r) = s.raw.as_ref() else { return div().into_any_element() };
    let other = if r.mode == RawMode::Exact { RawMode::Decoded } else { RawMode::Exact };
    let body = r.source.view(r.mode);
    let exact = r.source.exact().to_vec();
    let tab = r.tab;
    let mono = t.font("font.mono").family;
    let link = t.accent_hsla(AccentRole::Link);
    let line = {
        let mono = mono.clone();
        move |s: String, c: Hsla| div().font_family(mono.clone()).text_size(px(12.)).line_height(px(19.)).text_color(c).whitespace_normal().child(s)
    };
    let hint = {
        let mono = mono.clone();
        move |s: String, c: Hsla| div().font_family(mono.clone()).text_size(px(11.)).text_color(c).child(s)
    };

    let mut tabs = div().flex().items_center().gap(px(4.));
    for (k, rt) in RawTab::ALL.into_iter().enumerate() {
        let on = rt == tab;
        let st = area.state.clone();
        tabs = tabs.child(
            div()
                .id(("raw-tab", k))
                .debug_selector(move || format!("raw-tab-{k}"))
                .role(Role::Tab)
                .aria_label(rt.title())
                .aria_selected(on)
                .px(px(10.))
                .py(px(5.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(t.hsla("bg.row.hover")))
                .child(div().text_size(px(13.)).font_weight(gpui::FontWeight(if on { 500.0 } else { 400.0 })).text_color(t.hsla(if on { "text.primary" } else { "text.secondary" })).child(rt.title()))
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    st.borrow_mut().set_raw_tab(rt);
                    cx.notify();
                })),
        );
    }
    let st = area.state.clone();
    let copy_text = r.copy_text();
    let tertiary = t.hsla("text.tertiary");
    let hints = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .id("raw-mode")
                .debug_selector(|| "raw-mode".into())
                .role(Role::Button)
                .aria_label(format!("Show {}", raw_mode_label(other)))
                .cursor_pointer()
                .child(hint(format!("{} ⇄ {}", raw_mode_label(r.mode).to_lowercase(), raw_mode_label(other).to_lowercase()), tertiary))
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    st.borrow_mut().set_raw_mode(other);
                    cx.notify();
                })),
        )
        .child(hint("·".into(), tertiary))
        .child(
            div()
                .id("raw-copy")
                .debug_selector(|| "raw-copy".into())
                .role(Role::Button)
                .aria_label(format!("Copy {}", tab.title()))
                .cursor_pointer()
                .child(hint("⌘C copy".into(), tertiary))
                .on_click(move |_: &ClickEvent, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()))),
        )
        .child(hint("·".into(), tertiary))
        .child({
            // Save as .eml (REQ-RDR-25): the exact bytes into the Downloads
            // folder from Settings; the line then names the file.
            let st = area.state.clone();
            let label = match &r.saved {
                Some(Ok(p)) => format!("saved {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                Some(Err(_)) => "could not save".to_string(),
                None => "save .eml".to_string(),
            };
            div()
                .id("raw-save")
                .debug_selector(|| "raw-save".into())
                .role(Role::Button)
                .aria_label("Save as .eml")
                .cursor_pointer()
                .child(hint(label, tertiary))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let dir = crate::views::reader::downloads_folder(&this.model.shared.borrow().settings.general.downloads_dir);
                    if let Some(raw) = st.borrow_mut().raw.as_mut() {
                        let _ = raw.save_eml(&dir);
                    }
                    cx.notify();
                }))
        })
        .child(hint("· ⌥⌘U close".into(), tertiary));

    let mut card = div()
        .id("raw-card")
        .debug_selector(|| "raw-card".into())
        .flex_1()
        .min_h(px(240.))
        .flex()
        .flex_col()
        .p(px(14.))
        .rounded(px(8.))
        .border_1()
        .border_color(t.hsla("border.subtle"))
        .bg(t.hsla("bg.sidebar"));
    let primary = t.hsla("text.primary");
    match tab {
        RawTab::Headers => {
            for (i, h) in fini_mime::headers::parse_header_section(&exact).into_iter().enumerate() {
                let auth = h.is("Authentication-Results") || h.is("ARC-Authentication-Results");
                let mut vals = div().flex_1().min_w_0().flex().flex_col();
                for (j, l) in h.raw_value.split('\n').map(|l| l.trim_end_matches('\r').trim_start()).enumerate() {
                    let lower = l.to_ascii_lowercase();
                    let c = if auth && j > 0 && lower.contains("=pass") {
                        t.hsla("success.text")
                    } else if auth && j > 0 && (lower.contains("=fail") || lower.contains("=softfail")) {
                        t.hsla("critical.text")
                    } else {
                        primary
                    };
                    vals = vals.child(line(l.to_string(), c));
                }
                card = card.child(
                    div()
                        .debug_selector(move || format!("raw-header-{i}"))
                        .flex()
                        .gap(px(16.))
                        .child(div().w(px(176.)).flex_none().child(line(h.name.clone(), link)))
                        .child(vals),
                );
            }
        }
        RawTab::Source => card = card.child(line(body.clone(), primary)),
        RawTab::MimeTree => {
            for (i, n) in fini_mime::raw::mime_tree(&exact).into_iter().enumerate() {
                card = card.child(
                    div()
                        .debug_selector(move || format!("raw-part-{i}"))
                        .flex()
                        .gap(px(16.))
                        .pl(px(20. * n.depth as f32))
                        .child(line(n.content_type, link))
                        .child(line(n.detail, t.hsla("text.secondary"))),
                );
            }
        }
        RawTab::Auth => {
            let headers = fini_mime::headers::parse_header_section(&exact);
            let mut any = false;
            for h in headers.iter().filter(|h| h.is("Authentication-Results")) {
                let ar = fini_mime::authres::parse_auth_results(&h.value);
                card = card.child(line(format!("Authentication-Results · {}", ar.authserv_id.clone().unwrap_or_else(|| "(no authserv-id)".into())), link));
                for m in &ar.results {
                    any = true;
                    let c = match m.status {
                        fini_mime::authres::AuthStatus::Pass => t.hsla("success.text"),
                        fini_mime::authres::AuthStatus::Fail | fini_mime::authres::AuthStatus::SoftFail => t.hsla("critical.text"),
                        _ => primary,
                    };
                    let props: Vec<String> = m.props.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    card = card.child(
                        div()
                            .flex()
                            .gap(px(16.))
                            .child(div().w(px(176.)).flex_none().child(line(format!("{} {}", m.method, m.status.label()), c)))
                            .child(div().flex_1().min_w_0().child(line(props.join(" "), primary))),
                    );
                }
            }
            if !any {
                card = card.child(line("No Authentication-Results header in this message.".into(), t.hsla("text.secondary")));
            }
        }
    }
    div()
        .id("raw-source")
        .debug_selector(|| "raw-source".into())
        .role(Role::Document)
        .aria_label(format!("Raw source, {}", raw_mode_label(r.mode)))
        .aria_value(body.clone())
        .flex_1()
        .mt(px(-3.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(div().flex().items_center().justify_between().child(tabs).child(hints))
        .child(card)
        .into_any_element()
}

/// Answer the reader's question.
pub fn answer(this: &mut MainView, id: &str, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(state) = crate::areas::area_ref::<ReaderArea>(&this.model).map(|r| r.state.clone()) else { return };
    let e = match id {
        "link-confirm-open" | "link-confirm-cancel" => state.borrow_mut().resolve_confirm(id == "link-confirm-open"),
        "export-open" | "export-cancel" => state.borrow_mut().accept_export_warning(id == "export-open"),
        _ => return,
    };
    apply(this, e, window, cx);
}

pub(crate) fn sheet(t: &Theme, id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .role(Role::AlertDialog)
        .absolute()
        .top(px(SPACING[5]))
        .left(px(SPACING[5]))
        .right(px(SPACING[5]))
        .flex()
        .flex_col()
        .gap(px(SPACING[2]))
        .p(px(SPACING[4]))
        .rounded(px(RADIUS_CARD))
        .bg(t.hsla("bg.raised"))
        .border_1()
        .border_color(t.hsla("border.strong"))
}

fn confirm_sheet(area: &ReaderArea, t: &Theme, w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let (real, shown) = match &area.state.borrow().confirm {
        Some(LinkAction::Confirm { real_host, shown, .. }) => (real_host.clone(), shown.clone()),
        _ => return None,
    };
    let msg = format!("This link goes to {real}, not {shown}.");
    Some(
        sheet(t, "link-confirm")
            .aria_label(msg.clone())
            .child(text(t, msg, "warning.text", "font.ui.emphasis"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(SPACING[2]))
                    .child(question::ringed(t, w, "link-confirm-open", button(t, "link-confirm-open", "link-confirm-open".into(), format!("Open {real}")).on_click(cx.listener(|this, _: &ClickEvent, window, cx| question::press(this, "link-confirm-open", window, cx)))))
                    .child(question::ringed(t, w, "link-confirm-cancel", button(t, "link-confirm-cancel", "link-confirm-cancel".into(), "Cancel".into()).on_click(cx.listener(|this, _: &ClickEvent, window, cx| question::press(this, "link-confirm-cancel", window, cx))))),
            )
            .into_any_element(),
    )
}

fn export_sheet(area: &ReaderArea, t: &Theme, w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
    area.state.borrow().export_warning?;
    Some(
        sheet(t, "export-warning")
            .aria_label(BROWSER_WARNING)
            .child(text(t, BROWSER_WARNING, "warning.text", "font.ui"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(SPACING[2]))
                    .child(question::ringed(t, w, "export-open", button(t, "export-open", "export-open".into(), "Open in browser".into()).on_click(cx.listener(|this, _: &ClickEvent, window, cx| question::press(this, "export-open", window, cx)))))
                    .child(question::ringed(t, w, "export-cancel", button(t, "export-cancel", "export-cancel".into(), "Cancel".into()).on_click(cx.listener(|this, _: &ClickEvent, window, cx| question::press(this, "export-cancel", window, cx))))),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a window makes of each pixel is what the drawing meant; whole and
    /// clear pixels are handed on as they are.
    #[test]
    fn a_drawings_pixels_reach_the_window_with_their_own_colour() {
        for a in 0..=255u32 {
            let rgba: Vec<u8> = (0..=255u32).flat_map(|c| [(c * a + 127) / 255, 0, (255 * a + 127) / 255, a].map(|v| v as u8)).collect();
            let img = to_render_image(&Bitmap { width: 256, height: 1, rgba: rgba.clone() });
            for (p, was) in img.as_bytes(0).unwrap().chunks_exact(4).zip(rgba.chunks_exact(4)) {
                assert_eq!(p[3], was[3]);
                for (got, meant) in [(p[2], was[0]), (p[1], was[1]), (p[0], was[2])] {
                    // The window multiplies by the pixel's own alpha.
                    assert!((got as f32 * a as f32 / 255.0 - meant as f32).abs() <= 0.51, "alpha {a}: {got} for {meant}");
                    assert!((a > 0 && a < 255) || got == meant, "alpha {a}: {got} for {meant}");
                }
            }
        }
    }
}
