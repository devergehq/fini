//! Drawing for the compose area (see `crate::compose`). Owned by the compose area worker.
//!
//! The composer (inline, compose window or full-screen card), the From
//! picker, recipient suggestions, the quit and overdue prompts, and the
//! undo-send toast's countdown tick. Colours, fonts, sizes and radii come
//! only from `crate::theme` (REQ-APP-01); every control has a role and a
//! label (REQ-PLT-05).

use crate::areas::Slot;
use crate::compose::composer::{Composer, Field, SigState};
use crate::compose::engine::{PickerKind, QuitCase, QuitState};
use crate::views::question;
use crate::compose::store::SendState;
use crate::compose::{addr, engine, mime, spell, ComposeArea, EngineRef};
use crate::theme::{Theme, RADIUS_CHIP, RADIUS_INPUT, RADIUS_POPOVER, SPACING};
use crate::views::main::model::{Placement, WindowModel};
use crate::views::main::MainView;
use accesskit::Role;
use gpui::prelude::*;
use crate::state::compose::ComposeFocus;
use crate::state::text::TextBuffer;
use crate::views::main::model::Pane;
use crate::views::probe::Probe;
use gpui::{canvas, deferred, div, fill, point, px, size, AnyElement, Bounds, ClickEvent, Context, ExternalPaths, Hsla, SharedString, StyledText};
use fini_core::guard::caught_now;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

fn h(t: &Theme, name: &str) -> Hsla {
    t.hsla(name)
}

thread_local! {
    static UNDERLINES: RefCell<Vec<(String, Bounds<gpui::Pixels>)>> = const { RefCell::new(Vec::new()) };
}

/// The spelling underlines the last paint of a compose body drew: each
/// misspelt word and the bounds of its row of dots, in window coordinates
/// (the tests read them; the dots are painted, not elements).
pub fn spelling_underlines() -> Vec<(String, Bounds<gpui::Pixels>)> {
    UNDERLINES.with(|u| u.borrow().clone())
}

/// The open spelling menu (a right-click on a misspelt word).
#[derive(Clone)]
struct SpellMenu {
    composer: crate::compose::composer::ComposerId,
    range: std::ops::Range<usize>,
    suggestions: Vec<String>,
    at: gpui::Point<gpui::Pixels>,
}

thread_local! {
    static SPELL_MENU: RefCell<Option<SpellMenu>> = const { RefCell::new(None) };
}

/// The laid-out boxes of a byte range, one per visual line: x from the
/// range's first char on that line to the end of its last.
fn segments(layout: &gpui::TextLayout, text: &str, r: std::ops::Range<usize>) -> Vec<Bounds<gpui::Pixels>> {
    let mut out: Vec<Bounds<gpui::Pixels>> = vec![];
    let mut idx: Vec<usize> = text[r.clone()].char_indices().map(|(b, _)| r.start + b).collect();
    idx.push(r.end);
    for w in idx.windows(2) {
        let (Some(p), q) = (layout.position_for_index(w[0]), layout.position_for_index(w[1])) else { continue };
        if text[w[0]..w[1]].starts_with('\n') {
            continue;
        }
        // The char's right edge: the next char's left on the same line,
        // else (it ends a line) an average width.
        let right = match q {
            Some(q) if q.y == p.y && q.x > p.x => q.x,
            _ => p.x + px(7.5),
        };
        match out.last_mut() {
            Some(b) if b.origin.y == p.y => b.size.width = right - b.origin.x,
            _ => out.push(Bounds::new(p, size(right - p.x, px(22.)))),
        }
    }
    out
}

/// The spelling menu at the right-click: each correction, or "No Guesses
/// Found" (REQ-CMP-51).
fn spelling_menu(t: &Theme, body: &str, m: SpellMenu, cx: &mut Context<MainView>) -> AnyElement {
    let word = body.get(m.range.clone()).unwrap_or("").to_string();
    let mut list = div()
        .id("spelling-menu")
        .debug_selector(|| "spelling-menu".into())
        .role(Role::Menu)
        .aria_label(SharedString::from(format!("Spelling: {word}")))
        .flex()
        .flex_col()
        .min_w(px(160.))
        .py(px(4.))
        .rounded(px(RADIUS_POPOVER))
        .bg(h(t, "bg.raised"))
        .border_1()
        .border_color(h(t, "border.subtle"))
        .shadow_md()
        .on_mouse_down_out(cx.listener(|_, _, _, cx| {
            SPELL_MENU.with(|m| *m.borrow_mut() = None);
            cx.notify();
        }));
    if m.suggestions.is_empty() {
        list = list.child(div().px(px(10.)).py(px(3.)).child(label(t, "No Guesses Found", "text.tertiary", "font.ui")));
    }
    for (i, s) in m.suggestions.iter().take(5).enumerate() {
        let arg = format!("{}:{}:{s}", m.range.start, m.range.end);
        let sel = format!("spelling-menu-{i}");
        list = list.child(
            div()
                .id(SharedString::from(format!("spelling-menu-{i}")))
                .debug_selector(move || sel.clone())
                .role(Role::MenuItem)
                .aria_label(SharedString::from(format!("Replace with {s}")))
                .px(px(10.))
                .py(px(3.))
                .hover(|d| d.bg(crate::theme::to_hsla(t.sheet_row_lit())))
                .child(label(t, s.clone(), "text.primary", "font.ui"))
                .on_click(cx.listener(move |v, _, window, cx| {
                    SPELL_MENU.with(|m| *m.borrow_mut() = None);
                    v.run("fini.compose.spelling", Some(&arg), window, cx);
                })),
        );
    }
    deferred(gpui::anchored().position(m.at).snap_to_window().child(list)).with_priority(2).into_any_element()
}

thread_local! {
    static PREVIEW: RefCell<Option<PreviewCache>> = const { RefCell::new(None) };
    static PREVIEW_FAILED: Cell<Option<(crate::compose::composer::ComposerId, u64)>> = const { Cell::new(None) };
    static PREVIEW_WIDTH: Cell<f32> = const { Cell::new(0.0) };
}

struct PreviewCache {
    html: String,
    width: u32,
    image: std::sync::Arc<gpui::RenderImage>,
    height: f32,
}

/// What the preview shows: its HTML with the pictures, and its text.
fn preview_parts(c: &Composer) -> (crate::compose::sig_render::Prepared, String) {
    let html = if c.plain_only {
        format!("<pre style=\"white-space:pre-wrap;font:14px -apple-system,sans-serif;margin:0\">{}</pre>", html_escape(&mime::plain_part(c)))
    } else {
        mime::html_part(c)
    };
    let mut cids = std::collections::HashMap::new();
    if let Some(q) = c.live_quote() {
        for p in &q.cids {
            cids.insert(p.content_id.clone(), p.bytes.clone());
        }
    }
    for a in c.attachments.iter() {
        if let Some(cid) = &a.inline_cid {
            cids.insert(cid.clone(), a.bytes.clone());
        }
    }
    (crate::compose::sig_render::prepare(&html, &c.signature_parts, cids), mime::plain_part(c))
}

const NO_PREVIEW: &str = "Fini couldn't show the preview.";

/// The message as it will be sent, rendered by the reader's engine (Blitz)
/// at the body's width, light: a picture of the `text/html` part, or the
/// `text/plain` part when sending plain text only. Nothing is fetched: the
/// signature's logo is a stored image (D175, D183), and the quote's remote
/// content stays unloaded.
fn preview(t: &Theme, c: &Composer, tight: bool) -> AnyElement {
    let (prepared, plain) = match caught_now(|| preview_parts(c)) {
        Ok(p) => p,
        Err(place) => {
            // Once for a text, not each time it is drawn.
            if PREVIEW_FAILED.with(|f| f.replace(Some((c.id, c.rev)))) != Some((c.id, c.rev)) {
                tracing::warn!(place, "compose: the preview could not be built");
            }
            return div()
                .id("compose-preview")
                .debug_selector(|| "compose-preview".into())
                .role(Role::Alert)
                .aria_label(NO_PREVIEW)
                .w_full()
                .pt(px(if tight { 10. } else { 20. }))
                .pb(px(14.))
                .child(label(t, NO_PREVIEW, "text.primary", "font.ui").debug_selector(|| "compose-no-preview".into()))
                .into_any_element();
        }
    };
    let key = prepared.html.clone();
    let measured = PREVIEW_WIDTH.with(|w| w.get());
    let width = if measured > 0.0 { measured.floor() as u32 } else { 600 };
    let cached = PREVIEW.with(|p| p.borrow().as_ref().filter(|p| p.html == key && p.width == width).map(|p| (p.image.clone(), p.height)));
    let rendered = cached.or_else(|| {
        // The mail as it will be sent: the reader's own stylesheet (D166) is not part of it.
        let (image, height) = caught_now(|| crate::compose::sig_render::render(&prepared, width.max(200), fini_render::render::Scheme::Light, None)).ok()??;
        PREVIEW.with(|p| *p.borrow_mut() = Some(PreviewCache { html: key.clone(), width, image: image.clone(), height }));
        Some((image, height))
    });
    let mut d = div()
        .id("compose-preview")
        .debug_selector(|| "compose-preview".into())
        .role(Role::Document)
        .aria_label(SharedString::from(format!("Preview of the message as sent: {}", plain.trim())))
        .relative()
        .w_full()
        .pt(px(if tight { 10. } else { 20. }))
        .pb(px(14.))
        // The body's width, measured where it is drawn; a change renders again.
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let w = f32::from(bounds.size.width);
                    if w > 0.0 && (PREVIEW_WIDTH.with(|p| p.get()) - w).abs() >= 1.0 {
                        PREVIEW_WIDTH.with(|p| p.set(w));
                        window.refresh();
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(1.)),
        );
    d = match rendered {
        Some((image, height)) => d.child(
            gpui::img(gpui::ImageSource::Render(image))
                .debug_selector(|| "compose-preview-render".into())
                .w(px(width as f32))
                .h(px(height)),
        ),
        // No engine (it timed out): the text as sent, never the HTML source.
        None => d.child(div().debug_selector(|| "compose-preview-render".into()).child(label(t, plain, "text.primary", "font.reader.body"))),
    };
    d.into_any_element()
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn label(t: &Theme, text: impl Into<SharedString>, token: &str, size: &str) -> gpui::Div {
    let f = t.font(size);
    div().font_family(f.family).font_weight(gpui::FontWeight(f.weight as f32)).text_size(px(f.size)).line_height(px(f.line)).text_color(h(t, token)).child(text.into())
}

thread_local! {
    static DRIVER: RefCell<Option<Rc<dyn Fn(&EngineRef)>>> = const { RefCell::new(None) };
}

/// The app's async executor runs compose's provider calls: it is handed the
/// engine whenever jobs are queued and should run `compose::pump` on it
/// (the one place a later executor swap touches).
/// Shows the file picker and calls back with the chosen paths. The default
/// is the system open panel (`cx.prompt_for_paths`); tests replace it.
pub type FilePicker = Rc<dyn Fn(&mut gpui::Window, &mut Context<MainView>, Box<dyn FnOnce(Vec<std::path::PathBuf>, &mut MainView, &mut gpui::Window, &mut Context<MainView>)>)>;

thread_local! {
    static PICKER: std::cell::RefCell<Option<FilePicker>> = const { std::cell::RefCell::new(None) };
}

pub fn set_file_picker(f: FilePicker) {
    PICKER.with(|p| *p.borrow_mut() = Some(f));
}

/// Show the picker for `fini.compose.attach` and attach what is chosen.
pub fn pick_files(window: &mut gpui::Window, cx: &mut Context<MainView>) {
    let done: Box<dyn FnOnce(Vec<std::path::PathBuf>, &mut MainView, &mut gpui::Window, &mut Context<MainView>)> = Box::new(|paths, v, w, cx| {
        if paths.is_empty() {
            return;
        }
        let arg = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
        v.run("fini.compose.attach", Some(&arg), w, cx);
    });
    if let Some(p) = PICKER.with(|p| p.borrow().clone()) {
        return p(window, cx, done);
    }
    let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
    cx.spawn_in(window, async move |this, cx| {
        if let Ok(Ok(Some(paths))) = rx.await {
            let _ = this.update_in(cx, |v, w, cx| done(paths, v, w, cx));
        }
    })
    .detach();
}

pub fn set_driver(f: Rc<dyn Fn(&EngineRef)>) {
    DRIVER.with(|d| *d.borrow_mut() = Some(f));
}

/// Hand queued provider calls to the driver.
pub fn kick(eng: &EngineRef) {
    if eng.borrow().jobs.is_empty() {
        return;
    }
    let d = DRIVER.with(|d| d.borrow().clone());
    if let Some(d) = d {
        d(eng);
    }
}

/// How often the engine ticks while it is busy.
pub const TICK: std::time::Duration = std::time::Duration::from_millis(500);

/// Start the app's compose ticker (D168). The engine wakes it whenever
/// something starts to wait on time (a send held or queued, an edit to
/// autosave, a quit, holds loaded at launch); it then ticks every
/// [`TICK`] until nothing waits, whether or not any composer is drawn.
/// Until 0.1.15 the tick was scheduled only while a composer was drawn, so a
/// send whose composer had closed stayed in its hold for good.
pub fn start_ticker(cx: &mut gpui::App, shared: &crate::views::main::model::SharedRef) {
    let eng = crate::compose::engine(shared);
    let acx = cx.to_async();
    let weak = Rc::downgrade(shared);
    let ticking = Rc::new(Cell::new(false));
    let wake: Rc<dyn Fn()> = Rc::new(move || {
        // Never touches the engine or the app here: the engine may be
        // borrowed by the caller. The loop runs on the next turn.
        if ticking.replace(true) {
            return;
        }
        let weak = weak.clone();
        let ticking = ticking.clone();
        acx.spawn(async move |cx| loop {
            cx.background_executor().timer(TICK).await;
            let busy = cx.update(|cx| match weak.upgrade() {
                Some(shared) => tick_app(cx, &shared),
                None => false,
            });
            if !busy {
                ticking.set(false);
                break;
            }
        })
        .detach();
    });
    eng.borrow_mut().set_waker(wake);
    // Holds left by the last run wait to be looked at (REQ-CMP-40).
    eng.borrow().wake();
}

/// Bring the window of an open composer to the front (REQ-CMP-47). One that
/// no window shows any more gets a compose window.
fn bring_forward(cx: &mut gpui::App, shared: &crate::views::main::model::SharedRef, eng: &EngineRef) {
    let wanted = std::mem::take(&mut eng.borrow_mut().focus_requests);
    for id in wanted {
        let windows: Vec<_> = cx.windows().into_iter().filter_map(|w| w.downcast::<MainView>()).collect();
        let ours: Vec<_> = windows.into_iter().filter(|h| h.read(cx).is_ok_and(|v| Rc::ptr_eq(&v.model.shared, shared))).collect();
        let shows = |v: &MainView| v.model.compose.as_ref().is_some_and(|c| eng.borrow().hosts.get(&c.draft.id) == Some(&id));
        if let Some(h) = ours.iter().find(|h| h.read(cx).is_ok_and(shows)) {
            let _ = h.update(cx, |v, _, cx| {
                v.model.focus = crate::views::main::model::Pane::Compose;
                cx.notify();
            });
            crate::app::bring_forward(cx, *h, "its draft was asked for");
            continue;
        }
        let Some(d) = eng.borrow().get(id).map(crate::compose::host_draft) else { continue };
        if let Some(h) = ours.first() {
            {
                let mut e = eng.borrow_mut();
                e.closed.remove(&id);
                e.hosts.insert(d.id, id);
            }
            let _ = h.update(cx, |v, window, cx| {
                v.model.requests.push(crate::views::main::model::Request::OpenCompose(Box::new(d)));
                v.after_change(window, cx);
            });
        } else if crate::app::main_is_opening(cx) {
            eng.borrow_mut().focus_requests.push(id);
        }
    }
}

/// One tick of the app (D168): every main window runs `fini.compose.tick`
/// (the first one does the engine's work, each keeps its own toast); with no
/// window open the engine ticks alone. Returns whether the engine still waits.
pub fn tick_app(cx: &mut gpui::App, shared: &crate::views::main::model::SharedRef) -> bool {
    let eng = crate::compose::engine(shared);
    let mut ran = false;
    for h in cx.windows().into_iter().filter_map(|w| w.downcast::<MainView>()) {
        let r = h.update(cx, |v, window, cx| {
            if !Rc::ptr_eq(&v.model.shared, shared) {
                return false;
            }
            let toast = v.model.toast.clone();
            v.model.run_arg("fini.compose.tick", None);
            // A window draws again only for what it shows: any send that was
            // held, released, queued, failed or gone since its last tick
            // (here or between ticks), its composer, or its toast.
            let waiting = {
                let e = eng.borrow();
                Some((e.sends.iter().map(|s| (s.key.clone(), s.state.clone())).collect(), e.quit.clone().map(|q| (q, e.quit_case()))))
            };
            let changed = waiting != v.waiting;
            v.waiting = waiting;
            if changed || v.model.compose.is_some() || v.model.view == crate::state::mailbox::View::Outbox || !v.model.requests.is_empty() {
                v.after_change(window, cx);
            } else if v.model.toast != toast {
                cx.notify();
            }
            true
        });
        ran |= r.unwrap_or(false);
    }
    bring_forward(cx, shared, &eng);
    if !ran {
        crate::compose::tick_engine(shared, &eng);
        let ready = {
            let mut e = eng.borrow_mut();
            let now = e.now();
            if let Some(QuitState::Sending { until_ms }) = e.quit {
                if !e.sends.iter().any(|s| s.state == SendState::Sending) || now >= until_ms {
                    e.quit = Some(QuitState::Ready);
                }
            }
            e.quit == Some(QuitState::Ready)
        };
        if ready {
            eng.borrow_mut().quit = None;
            crate::compose::quit::quit(cx);
        }
    }
    let busy = eng.borrow().busy();
    busy
}

pub fn render(area: &ComposeArea, slot: Slot, w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let eng = crate::compose::engine(&w.shared);
    kick(&eng);
    let t = w.shared.borrow().theme();
    match slot {
        Slot::List if w.view == crate::state::mailbox::View::Outbox => Some(outbox_list(&t, &eng, cx)),
        Slot::Compose => {
            let host = w.compose.as_ref()?;
            // A compose window drawn before any command ran: its Draft.id names the composer.
            let id = area.active().or_else(|| eng.borrow().hosts.get(&host.draft.id).copied())?;
            let e = eng.borrow();
            let c = e.get(id)?;
            Some(composer(&t, w, &e, c, cx))
        }
        Slot::Overlay => overlay(&t, &eng, w, cx),
        _ => None,
    }
}

fn button(t: &Theme, id: &'static str, text: &str, cmd: &'static str, arg: Option<String>, cx: &mut Context<MainView>) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(SharedString::from(text.to_string()))
        .px(px(SPACING[3]))
        .py(px(SPACING[1]))
        .rounded(px(RADIUS_CHIP))
        .bg(h(t, "bg.badge"))
        .child(label(t, text.to_string(), "text.primary", "font.ui"))
        .on_click(cx.listener(move |v, _, window, cx| v.run(cmd, arg.as_deref(), window, cx)))
        .into_any_element()
}

/// A quiet × that removes something (the frames draw no remove control,
/// so it stays tertiary until hovered).
fn remove_x(t: &Theme, id: &'static str, aria: &str, cmd: &'static str, arg: Option<String>, cx: &mut Context<MainView>) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(SharedString::from(aria.to_string()))
        .px(px(5.))
        .rounded(px(4.))
        .hover(|d| d.bg(h(t, "bg.row.hover")))
        .child(txt(t, "×", 13.0, 400.0, h(t, "text.tertiary")))
        .on_click(cx.listener(move |v, _, window, cx| v.run(cmd, arg.as_deref(), window, cx)))
        .into_any_element()
}

/// UI text at a size and weight (the design frames' sizes, D144).
fn txt(t: &Theme, text: impl Into<SharedString>, size: f32, weight: f32, color: Hsla) -> gpui::Div {
    let f = t.font("font.ui");
    div().font_family(f.family).font_weight(gpui::FontWeight(weight)).text_size(px(size)).line_height(px((size * 1.35).round())).text_color(color).child(text.into())
}

/// A header row of the compose-new-message frame: the field name in a 76 pt
/// column, the value after it, a hairline under it.
fn header_row(t: &Theme, name: &str, min_h: f32) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .min_h(px(min_h))
        .pt(px(6.))
        .pb(px(3.))
        .border_b_1()
        .border_color(h(t, "border.subtle"))
        .child(div().w(px(76.)).flex_none().child(txt(t, name.to_string(), 13.0, 400.0, h(t, "text.tertiary")).probe(format!("compose-label-{}", name.to_lowercase()))))
}

/// A token's chip text: the display name, else the address.
fn chip_text(tok: &addr::Token) -> String {
    match tok {
        addr::Token::Valid(a) => a.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| a.email.clone()),
        addr::Token::Invalid(s) => s.clone(),
    }
}

/// One line of field text with the caret at `cursor` (chars) and the
/// selection back to `anchor`, when focused (D164).
fn caret_line(t: &Theme, text: &str, cursor: Option<usize>, anchor: Option<usize>, caret_on: bool, size: f32, weight: f32) -> gpui::Div {
    let f = t.font("font.ui");
    let row = div().flex().items_center().min_w_0().font_family(f.family).text_size(px(size)).font_weight(gpui::FontWeight(weight)).text_color(h(t, "text.primary"));
    match cursor {
        Some(c) => {
            let sel = t.accent_hsla(crate::theme::AccentRole::Selection).opacity(0.35);
            let colour = h(t, "text.primary");
            row.child(crate::views::textline::line(text, c, anchor, caret_on.then_some(colour), 17., "compose-caret", sel, |s| txt(t, s, size, weight, colour)))
        }
        None if !text.is_empty() => row.child(txt(t, text.to_string(), size, weight, h(t, "text.primary")).probe("compose-field-text")),
        None => row,
    }
}

fn field_name(f: Field) -> &'static str {
    match f {
        Field::To => "to",
        Field::Cc => "cc",
        Field::Bcc => "bcc",
        Field::Subject => "subject",
    }
}

/// A header field. `buf` is the shell's buffer when this field is being
/// edited (it has focus): then what follows the last comma is the text
/// being typed, shown plain and never judged until it is committed.
fn field_row(t: &Theme, c: &Composer, f: Field, buf: Option<&TextBuffer>, caret_on: bool, picker: Option<AnyElement>, cx: &mut Context<MainView>) -> AnyElement {
    let (id, name): (&'static str, &str) = match f {
        Field::To => ("compose-to", "To"),
        Field::Cc => ("compose-cc", "Cc"),
        Field::Bcc => ("compose-bcc", "Bcc"),
        Field::Subject => ("compose-subject", "Subject"),
    };
    let text = buf.map(|b| b.text.clone()).unwrap_or_else(|| c.field_text(f).to_string());
    let focused = buf.is_some();
    let which = field_name(f);
    let row = header_row(t, name, if f == Field::To { 41. } else if f == Field::Subject { 36. } else { 37. })
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::TextInput)
        .aria_label(name)
        .relative()
        .cursor_text()
        .on_click(cx.listener(move |v, _, window, cx| v.run("fini.compose.field", Some(which), window, cx)));
    if f == Field::Subject {
        let cursor = buf.map(|b| b.cursor);
        let line = caret_line(t, &text, cursor, buf.and_then(|b| b.anchor), caret_on, 13.0, 500.0).flex_1().probe("compose-subject-value");
        return row.child(line).into_any_element();
    }
    let (committed, pending) = if focused { addr::split_pending(&text) } else { (text.as_str(), "") };
    let mut chips = div().flex().flex_wrap().items_center().gap(px(12.)).flex_1().min_w_0();
    // Committed recipients are chips; an invalid one is red (REQ-CMP-26).
    for (i, tok) in addr::parse_list(committed).into_iter().enumerate() {
        let tid = SharedString::from(format!("{id}-token-{i}"));
        let sel = format!("{id}-token-{i}{}", if tok.is_valid() { "" } else { "-invalid" });
        chips = chips.child(
            div()
                .id(tid)
                .debug_selector(move || sel.clone())
                .role(Role::ListItem)
                .aria_label(SharedString::from(format!("{}{}", tok.text(), if tok.is_valid() { "" } else { ", invalid address" })))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(12.))
                .bg(h(t, if tok.is_valid() { "bg.row.hover" } else { "bg.critical.tint" }))
                .child(txt(t, chip_text(&tok), 12.0, 400.0, h(t, if tok.is_valid() { "text.primary" } else { "critical.text" })).probe(format!("{id}-token-text-{i}"))),
        );
    }
    if focused {
        // What is being typed, with the caret: plain text until committed.
        let skip = committed.chars().count();
        let lead = pending.len() - pending.trim_start().len();
        let typed = pending.trim_start();
        let off = skip + pending[..lead].chars().count();
        let n = typed.chars().count();
        let cursor = buf.map(|b| b.cursor.saturating_sub(off).min(n));
        let anchor = buf.and_then(|b| b.anchor).map(|a| a.saturating_sub(off).min(n));
        let input = format!("{id}-input");
        chips = chips.child(caret_line(t, typed, cursor, anchor, caret_on, 13.0, 400.0).debug_selector(move || input.clone()));
    }
    let mut row = row.child(chips);
    if let Some(p) = picker {
        row = row.child(p);
    }
    row.into_any_element()
}

/// The compose window's title and draft status for the toolbar
/// ("New message" … "Draft saved 9:52", compose-new-message, D144).
pub fn window_title(w: &WindowModel) -> Option<(String, Option<String>)> {
    let host = w.compose.as_ref()?;
    let eng = crate::compose::engine(&w.shared);
    let e = eng.borrow();
    let id = e.hosts.get(&host.draft.id).copied()?;
    let c = e.get(id)?;
    let title = match c.kind {
        crate::compose::composer::Kind::New => "New message".to_string(),
        crate::compose::composer::Kind::Reply | crate::compose::composer::Kind::ReplyAll => {
            if c.subject.is_empty() { "Reply".into() } else { c.subject.clone() }
        }
        crate::compose::composer::Kind::Forward => {
            if c.subject.is_empty() { "Forward".into() } else { c.subject.clone() }
        }
    };
    let s = w.shared.borrow();
    let status = if e.tries_again(id) { Some(crate::compose::rest::TRIES_AGAIN.into()) } else { c.save_status(s.tz_offset_min) };
    Some((title, status))
}

fn composer(t: &Theme, w: &WindowModel, e: &engine::ComposeEngine, c: &Composer, cx: &mut Context<MainView>) -> AnyElement {
    let host = w.compose.as_ref();
    let card = host.is_some_and(|h| h.placement == Placement::Card);
    let window = host.is_some_and(|h| h.placement == Placement::Window);
    let inline = host.is_some_and(|h| h.placement == Placement::Inline);
    // Inline, the header rows give way to one line while the body has focus
    // (compose-reply-inline, D145); they return for editing recipients.
    let focus = host.filter(|_| w.focus == Pane::Compose).map(|h| h.draft.focus);
    let rows = !inline || c.show_cc || c.show_bcc || matches!(focus, Some(ComposeFocus::Recipients | ComposeFocus::From));
    let caret_on = w.caret_on;
    let mono = t.font("font.mono").family;
    let keys = |cmd: &str| w.shared.borrow().keymap.shortcut_label(cmd);
    let acc = e.identities.account(&c.account);
    let colour = acc.map(|a| t.account_color(a.colour)).map(crate::theme::to_hsla).unwrap_or_else(|| h(t, "text.secondary"));
    let mut outer = div()
        .id("composer")
        .debug_selector(|| "composer".into())
        .role(Role::Form)
        .aria_label(if card { "Compose message, full-screen card" } else { "Compose message" })
        .flex()
        .flex_col()
        .on_drop(cx.listener(|v, paths: &ExternalPaths, window, cx| {
            let list: Vec<String> = paths.paths().iter().map(|p| p.to_string_lossy().into_owned()).collect();
            v.run("fini.compose.attach", Some(&list.join("\n")), window, cx);
        }));
    outer = if window {
        // The compose window is the composer, edge to edge (compose-new-message).
        outer.size_full().bg(h(t, "bg.window"))
    } else if inline {
        // The reply card at the foot of the thread, ringed in the focus colour.
        outer.flex_none().rounded(px(8.)).bg(h(t, "bg.window")).border_1().border_color(t.accent_hsla(crate::theme::AccentRole::FocusRing)).overflow_hidden()
    } else {
        outer.rounded(px(RADIUS_POPOVER)).bg(h(t, "bg.raised")).border_1().border_color(h(t, "border.subtle")).overflow_hidden().when(card, |d| d.size_full())
    };
    let mut col = div().id("compose-scroll").flex().flex_col().px(px(if inline { 16. } else { 24. }));
    if window || card {
        // The frame's fields start 4 pt under the title bar.
        col = col.flex_1().min_h_0().overflow_y_scroll().pt(px(4.));
    }
    // From: always visible, in the account colour (REQ-CMP-12).
    let from_text = match &c.from_name {
        _ if e.needs_from(c.id) => "Choose an address".into(),
        Some(n) => format!("{n} <{}>", c.from),
        None => c.from.clone(),
    };
    // The open list (From addresses or recipient suggestions), anchored
    // under its control and drawn over the fields below it.
    let picker = e.picker.as_ref().filter(|p| p.composer == c.id).map(|p| {
        let items: Vec<(String, String, Option<usize>)> = match p.kind {
            PickerKind::From => e
                .identities
                .picker()
                .into_iter()
                .map(|(a, al)| (format!("{}  ·  {}", al.email, e.identities.account(&a).map(|x| x.name.clone()).unwrap_or_default()), al.email.clone(), e.identities.account(&a).map(|x| x.colour)))
                .collect(),
            PickerKind::Recipients => {
                let typed = addr::split_pending(c.field_text(c.field)).1.trim().to_string();
                let book = e.contacts(&w.shared.borrow().mailbox);
                if typed.is_empty() { vec![] } else { book.suggest(&typed, 8) }
                    .into_iter()
                    .map(|k| (addr::display(&k.address), addr::display(&k.address), k.account().and_then(|a| e.identities.account(a)).map(|x| x.colour)))
                    .collect()
            }
        };
        let from = p.kind == PickerKind::From;
        let mut list = div()
            .id("compose-picker")
            .debug_selector(|| "compose-picker".into())
            .role(Role::ListBox)
            .aria_label(if from { "From addresses" } else { "Suggestions" })
            .absolute()
            .top(px(if from { 26. } else { 38. }))
            .left(px(if from { 0. } else { 76. }))
            .min_w(px(320.))
            .p(px(4.))
            .bg(h(t, "bg.raised"))
            .rounded(px(RADIUS_POPOVER))
            .border_1()
            .border_color(h(t, "border.subtle"))
            .shadow_md()
            .occlude()
            .on_mouse_down_out(cx.listener(|v, _, window, cx| v.run("autocomplete.dismiss", None, window, cx)));
        for (i, (text, value, col_i)) in items.into_iter().enumerate() {
            let sel = i == p.index;
            let dot = col_i.map(|n| crate::theme::to_hsla(t.account_color(n))).unwrap_or_else(|| h(t, "text.secondary"));
            let oid = format!("compose-picker-option-{i}");
            list = list.child(
                div()
                    .id(SharedString::from(oid.clone()))
                    .debug_selector(move || oid.clone())
                    .role(Role::ListBoxOption)
                    .aria_label(SharedString::from(text.clone()))
                    .aria_selected(sel)
                    .flex()
                    .items_center()
                    .gap(px(SPACING[2]))
                    .h(px(28.))
                    .px(px(SPACING[2]))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|d| d.bg(crate::theme::to_hsla(t.sheet_row_lit())))
                    .when(sel, |d| d.bg(crate::theme::to_hsla(t.sheet_row_lit())))
                    .child(div().size(px(8.)).rounded_full().bg(dot))
                    .child(txt(t, text, 13.0, 400.0, h(t, "text.primary")))
                    .on_click(cx.listener(move |v, _, window, cx| {
                        cx.stop_propagation();
                        if from {
                            v.run("fini.compose.from.choose", Some(&value), window, cx);
                        } else {
                            v.run("autocomplete.accept", Some(&i.to_string()), window, cx);
                        }
                    })),
            );
        }
        (from, deferred(list).with_priority(1).into_any_element())
    });
    let (from_picker, field_picker) = match picker {
        Some((true, el)) => (Some(el), None),
        Some((false, el)) => (None, Some(el)),
        None => (None, None),
    };
    if inline {
        // The reply card's top line (compose-reply-inline): who it goes to
        // and from; a click opens the header fields. Then pop out and close.
        let to = addr::parse_list(&c.to).first().map(chip_text).unwrap_or_default();
        let what = match c.kind {
            crate::compose::composer::Kind::Forward => "Forward",
            crate::compose::composer::Kind::ReplyAll => "Reply all to",
            _ => "Reply to",
        };
        let lead = if to.is_empty() { what.to_string() } else { format!("{what} {to}") };
        let line = format!("{lead} · from {}", c.from);
        // From stays in view (REQ-CMP-12): the address, and its list on a click.
        let from_inline = div()
            .id("compose-from-inline")
            .when(!rows, |d| d.debug_selector(|| "compose-from".into()))
            .role(Role::ComboBox)
            .aria_label(SharedString::from(format!("From {}, {}", c.from, acc.map(|a| a.name.clone()).unwrap_or_default())))
            .flex_none()
            .cursor_pointer()
            .child(txt(t, format!(" · from {}", c.from), 12.0, 400.0, h(t, "text.secondary")))
            .on_click(cx.listener(|v, _, window, cx| {
                cx.stop_propagation();
                v.run("fini.compose.from", None, window, cx)
            }));
        col = col.child(
            div()
                .debug_selector(|| "compose-inline-line".into())
                .flex()
                .items_center()
                .gap(px(8.))
                .pt(px(12.))
                .pb(px(if rows { 6. } else { 0. }))
                .child(crate::icons::icon("reply", 13.0, h(t, "text.tertiary")))
                .child(
                    div()
                        .id("compose-inline-header")
                        .debug_selector(|| "compose-inline-header".into())
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!("{line}. Edit recipients")))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .cursor_pointer()
                        .child(txt(t, lead, 12.0, 400.0, h(t, "text.secondary")).probe("compose-inline-to"))
                        .child(from_inline)
                        .on_click(cx.listener(|v, _, window, cx| v.run("fini.compose.field", Some("to"), window, cx))),
                )
                .child(div().font_family(mono).text_size(px(11.)).line_height(px(15.)).font_weight(gpui::FontWeight(400.)).text_color(h(t, "text.tertiary")).probe("compose-popout-hint").child(format!("{} pop out", keys("fini.compose.pop_out").unwrap_or_default())))
                .child(
                    div()
                        .id("compose-close")
                        .debug_selector(|| "compose-close".into())
                        .role(Role::Button)
                        .aria_label("Close reply, keep draft")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|d| d.bg(h(t, "bg.row.hover")))
                        .child(crate::icons::icon("x", 12.0, h(t, "text.tertiary")))
                        .on_click(cx.listener(|v, _, window, cx| v.run("fini.compose.close", None, window, cx))),
                ),
        );
    }
    if !window && e.not_saved_yet(c.id) {
        // In a mail window no toolbar says it (REQ-CMP-09, D268).
        const LINE: &str = crate::compose::rest::TRIES_AGAIN;
        col = col.child(div().id("compose-not-saved").role(Role::Status).aria_label(LINE).pt(px(6.)).child(txt(t, LINE, 12.0, 400.0, h(t, "text.secondary")).probe("compose-not-saved")));
    }
    if rows {
        let focus_from = focus == Some(ComposeFocus::From);
        let mut from_wrap = div().relative().child(
            div()
                .id("compose-from")
                .debug_selector(|| "compose-from".into())
                .role(Role::ComboBox)
                .aria_label(SharedString::from(format!("From {from_text}, {}", acc.map(|a| a.name.clone()).unwrap_or_default())))
                .aria_expanded(from_picker.is_some())
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(22.))
                .px(px(7.))
                .rounded(px(6.))
                .bg(h(t, "bg.row.hover"))
                .border_1()
                .border_color(if focus_from { t.accent_hsla(crate::theme::AccentRole::FocusRing) } else { gpui::transparent_black() })
                .cursor_pointer()
                .child(div().size(px(8.)).rounded_full().bg(colour))
                .child(txt(t, from_text.clone(), 13.0, 400.0, h(t, "text.primary")).probe("compose-from-address"))
                .child(crate::icons::icon("chevrons-up-down", 12.0, h(t, "text.tertiary")))
                .on_click(cx.listener(|v, _, window, cx| v.run("fini.compose.from", None, window, cx))),
        );
        if let Some(p) = from_picker {
            from_wrap = from_wrap.child(p);
        }
        col = col.child(header_row(t, "From", 42.).debug_selector(|| "compose-from-row".into()).child(from_wrap));
        let edit = |f: Field| host.filter(|_| focus == Some(ComposeFocus::Recipients) && c.field == f).map(|h| &h.draft.recipients);
        let mut field_picker = field_picker;
        let mut picker_for = |f: Field| if c.field == f { field_picker.take() } else { None };
        if let Some(a) = &c.awaits {
            a.drawn.set(true);
        }
        col = col.child(field_row(t, c, Field::To, edit(Field::To), caret_on, picker_for(Field::To), cx));
        let cc = c.show_cc || !c.cc.is_empty();
        let bcc = c.show_bcc || !c.bcc.is_empty();
        if cc {
            col = col.child(field_row(t, c, Field::Cc, edit(Field::Cc), caret_on, picker_for(Field::Cc), cx));
        }
        if bcc {
            col = col.child(field_row(t, c, Field::Bcc, edit(Field::Bcc), caret_on, picker_for(Field::Bcc), cx));
        }
        if !cc || !bcc {
            // The hidden fields, and the keys that show them (the frame's Cc
            // row); a click shows the first hidden one.
            let mut hints = vec![];
            if !cc {
                hints.push(format!("{} add Cc", keys("fini.compose.cc").unwrap_or_default()));
            }
            if !bcc {
                hints.push(format!("{} add Bcc", keys("fini.compose.bcc").unwrap_or_default()));
            }
            let reveal = if cc { "bcc" } else { "cc" };
            col = col.child(
                header_row(t, if cc { "Bcc" } else { "Cc" }, 37.)
                    .id("compose-cc-hint")
                    .debug_selector(|| "compose-cc-hint".into())
                    .role(Role::Button)
                    .aria_label(SharedString::from(hints.join(", ")))
                    .cursor_pointer()
                    .child(txt(t, hints.join(" · "), 12.0, 400.0, h(t, "text.tertiary")).probe("compose-cc-hint-text"))
                    .on_click(cx.listener(move |v, _, window, cx| v.run("fini.compose.field", Some(reveal), window, cx))),
            );
        }
        col = col.child(field_row(t, c, Field::Subject, edit(Field::Subject), caret_on, None, cx));
    }
    let lines = c.original_line().map(str::to_string).into_iter().chain(c.warnings.iter().cloned());
    for (i, warn) in lines.enumerate() {
        col = col.child(div().id(SharedString::from(format!("compose-warning-{i}"))).debug_selector(move || format!("compose-warning-{i}")).role(Role::Alert).aria_label(SharedString::from(warn.clone())).mt(px(8.)).p(px(SPACING[2])).rounded(px(RADIUS_INPUT)).bg(h(t, "bg.warning.tint")).child(label(t, warn.clone(), "warning.text", "font.ui")));
    }
    // A compose window has no footer to say why Send did not go ahead.
    if let Some((_, why)) = c.refused.as_ref().filter(|(rev, _)| window && *rev == c.rev) {
        col = col.child(
            div()
                .id("compose-refused")
                .debug_selector(|| "compose-refused".into())
                .role(Role::Alert)
                .aria_label(SharedString::from(why.clone()))
                .mt(px(8.))
                .p(px(SPACING[2]))
                .rounded(px(RADIUS_INPUT))
                .bg(h(t, "bg.warning.tint"))
                .child(label(t, why.clone(), "warning.text", "font.ui")),
        );
    }
    if c.asks() {
        const ASK: &str = "This draft has formatting that Fini cannot keep.";
        col = col.child(
            div()
                .id("compose-formatting")
                .debug_selector(|| "compose-formatting".into())
                .role(Role::Alert)
                .aria_label(ASK)
                .flex()
                .items_center()
                .gap(px(SPACING[2]))
                .mt(px(8.))
                .p(px(SPACING[2]))
                .rounded(px(RADIUS_INPUT))
                .bg(h(t, "bg.warning.tint"))
                .child(div().flex_1().min_w(px(0.)).child(label(t, ASK.to_string(), "warning.text", "font.ui")))
                .child(button(t, "formatting-edit", "Edit anyway", "fini.compose.formatting.edit", None, cx))
                .child(button(t, "formatting-cancel", "Cancel", "fini.compose.formatting.cancel", None, cx)),
        );
    }
    if let Some(conf) = &c.conflict {
        use crate::compose::elsewhere::UNREAD_OTHER;
        let (says, line) = match conf.unread {
            true => (UNREAD_OTHER, UNREAD_OTHER.to_string()),
            false => ("This draft was changed on another device", format!("Changed on another device: “{}”", conf.other_body.lines().next().unwrap_or(""))),
        };
        col = col.child(
            div()
                .id("compose-conflict")
                .debug_selector(|| "compose-conflict".into())
                .role(Role::Alert)
                .aria_label(says)
                .flex()
                .items_center()
                .gap(px(SPACING[2]))
                .mt(px(8.))
                .p(px(SPACING[2]))
                .bg(h(t, "bg.warning.tint"))
                .child(div().flex_1().min_w(px(0.)).child(label(t, line, "text.primary", "font.ui").line_clamp(2)))
                .child(div().flex_none().child(button(t, "conflict-keep", "Keep this", "fini.compose.keep_this", None, cx)))
                .when(!conf.unread, |d| d.child(div().flex_none().child(button(t, "conflict-other", "Use other", "fini.compose.use_other", None, cx)))),
        );
    }
    // Body, or the preview of the message as it will be sent (REQ-CMP-18):
    // rendered, read-only, drawn in place of the body and never written
    // back into it (D165).
    if c.preview {
        col = col.child(preview(t, c, inline && !rows));
    } else {
        let body = host.map(|h| h.draft.body.text.clone()).unwrap_or_else(|| c.body.clone());
        let misspelt = spell::check(crate::platform::spelling::current().as_ref(), &body, e.settings.spellcheck && w.spellcheck);
        // The body text, laid out once; the caret, the selection and the
        // spelling dots are painted from that layout, and a click places
        // the cursor where it lands.
        let styled = StyledText::new(body.clone());
        let layout = styled.layout().clone();
        let byte_of = |ch: usize| body.char_indices().nth(ch).map(|(b, _)| b).unwrap_or(body.len());
        let cursor_byte = host.map(|h| byte_of(h.draft.body.cursor)).unwrap_or(body.len());
        let selection = host.filter(|_| focus == Some(ComposeFocus::Body)).and_then(|h| h.draft.body.selection()).map(|r| byte_of(r.start)..byte_of(r.end));
        let click_layout = layout.clone();
        let menu_layout = layout.clone();
        let menu_marks: Vec<(std::ops::Range<usize>, Vec<String>)> = misspelt.iter().map(|m| (m.range.clone(), m.suggestions.clone())).collect();
        let composer_id = c.id;
        let mut b = div()
            .id("compose-body")
            .debug_selector(|| "compose-body".into())
            .role(Role::MultilineTextInput)
            .aria_label("Message body")
            .relative()
            .cursor_text()
            .pt(px(if inline && !rows { 10. } else { 20. }))
            .pb(px(14.))
            .min_h(px(if inline { 24. } else { 120. }))
            .child({
                let f = t.font("font.ui");
                div().font_family(f.family).font_weight(gpui::FontWeight(400.)).text_size(px(14.)).line_height(px(22.)).text_color(h(t, "text.body")).probe("compose-body-text").child(styled)
            })
            .on_click(cx.listener(move |v, ev: &ClickEvent, window, cx| {
                v.run("fini.compose.field", Some("body"), window, cx);
                let at = click_layout.index_for_position(ev.position()).unwrap_or_else(|i| i);
                if let Some(h) = v.model.compose.as_mut() {
                    let text = &h.draft.body.text;
                    let at = at.min(text.len());
                    if text.is_char_boundary(at) {
                        let ch = text[..at].chars().count();
                        h.draft.body.set_cursor(ch);
                    }
                }
                cx.notify();
            }))
            // A right-click on a misspelt word offers its corrections (REQ-CMP-51).
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |_, ev: &gpui::MouseDownEvent, _, cx| {
                    let at = menu_layout.index_for_position(ev.position).unwrap_or_else(|i| i);
                    let hit = menu_marks.iter().find(|(r, _)| r.start <= at && at <= r.end).cloned();
                    SPELL_MENU.with(|m| *m.borrow_mut() = hit.map(|(range, suggestions)| SpellMenu { composer: composer_id, range, suggestions, at: ev.position }));
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let colour = h(t, "text.primary");
        let red = h(t, "critical.text");
        let sel_colour = t.accent_hsla(crate::theme::AccentRole::Selection).opacity(0.35);
        let show_caret = focus == Some(ComposeFocus::Body) && caret_on;
        let top = px(if inline && !rows { 10. } else { 20. });
        let marks: Vec<(String, std::ops::Range<usize>)> = misspelt.iter().map(|m| (body[m.range.clone()].to_string(), m.range.clone())).collect();
        let text_for_paint = body.clone();
        b = b.child(
            div().debug_selector(|| "compose-body-paint".into()).absolute().top_0().left_0().size_full().child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let line_h = px(22.);
                        if let Some(r) = &selection {
                            for seg in segments(&layout, &text_for_paint, r.clone()) {
                                window.paint_quad(fill(Bounds::new(seg.origin, size(seg.size.width, line_h)), sel_colour));
                            }
                        }
                        // macOS's spelling mark: a row of round red dots
                        // under the word's own glyphs, below the baseline.
                        let mut painted = vec![];
                        for (word, r) in &marks {
                            for seg in segments(&layout, &text_for_paint, r.clone()) {
                                let y = seg.origin.y + px(18.);
                                let mut x = seg.origin.x;
                                while x + px(2.) <= seg.origin.x + seg.size.width + px(0.5) {
                                    window.paint_quad(fill(Bounds::new(point(x, y), size(px(2.), px(2.))), red).corner_radii(px(1.)));
                                    x += px(3.);
                                }
                                painted.push((word.clone(), Bounds::new(point(seg.origin.x, y), size(seg.size.width, px(2.)))));
                            }
                        }
                        UNDERLINES.with(|u| *u.borrow_mut() = painted);
                        if show_caret {
                            let at = layout.position_for_index(cursor_byte).unwrap_or(point(bounds.origin.x, bounds.origin.y + top));
                            window.paint_quad(fill(Bounds::new(point(at.x, at.y + px(2.5)), size(px(1.), px(17.))), colour));
                        }
                    },
                )
                .size_full(),
            ),
        );
        if show_caret {
            // The caret's selector, for the tests and the blink.
            b = b.child(div().debug_selector(|| "compose-caret".into()).absolute().top_0().left_0().size(px(1.)));
        }
        if let Some(menu) = SPELL_MENU.with(|m| m.borrow().clone()).filter(|m| m.composer == c.id) {
            b = b.child(spelling_menu(t, &body, menu, cx));
        }
        col = col.child(b);
    }
    // Signature block (05 D3): read-only, removable, convertible. Its
    // caption names the account; the signature is drawn as recipients will
    // see it (D175), logo included, on the white of a message.
    if let (SigState::Block, Some(sig)) = (c.sig, c.live_signature()) {
        let from = acc.map(|a| a.name.clone()).unwrap_or_default();
        let sig_text = crate::compose::signature::html_to_text(sig);
        let prepared = crate::compose::sig_render::prepare(&crate::compose::sig_images::to_cid(sig), &c.signature_parts, Default::default());
        let measured = PREVIEW_WIDTH.with(|w| w.get());
        let width = (if measured > 0.0 { measured.floor() as u32 } else { 520 }).clamp(200, 560) - 24;
        let ink = crate::compose::sig_render::Ink { dark: t.dark(), bg: crate::views::probe::hex(h(t, "bg.window")), text: crate::views::probe::hex(h(t, "text.secondary")), link: crate::views::probe::hex(t.accent_hsla(crate::theme::AccentRole::Link)) };
        let drawn: AnyElement = match crate::compose::sig_render::picture(&prepared, width, &ink) {
            (Some((image, height)), paper) => div()
                .debug_selector(|| "compose-signature-render".into())
                .when(paper, |d| d.p(px(8.)).rounded(px(6.)).bg(gpui::white()))
                .child(gpui::img(gpui::ImageSource::Render(image)).w(px(width as f32)).h(px(height)))
                .into_any_element(),
            (None, _) => txt(t, sig_text.clone(), 13.0, 400.0, h(t, "text.secondary")).line_height(px(20.)).into_any_element(),
        };
        col = col.child(
            div()
                .id("compose-signature")
                .debug_selector(|| "compose-signature".into())
                .role(Role::Group)
                .aria_label(SharedString::from(format!("Signature: {sig_text}")))
                .flex()
                .items_start()
                .pt(px(9.))
                .border_t_1()
                .border_color(h(t, "border.subtle"))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(txt(t, format!("Signature · {from}"), 11.0, 400.0, h(t, "text.tertiary")).line_height(px(13.)).probe("compose-signature-caption"))
                        .child(drawn),
                )
                .child(remove_x(t, "signature-remove", "Remove signature", "fini.signature.remove", None, cx)),
        );
    }
    if let Some(q) = c.live_quote() {
        let text = if q.expanded { q.text.clone() } else { "•••".into() };
        col = col.child(div().id("quote").debug_selector(|| "quote".into()).role(Role::Button).aria_label(if q.expanded { "Quoted text, expanded" } else { "Quoted text, collapsed" }).pt(px(8.)).child(label(t, text, "text.secondary", "font.ui")));
    }
    // Attachments, each removable (REQ-CMP-08), and the running size (REQ-CMP-23).
    let files: Vec<_> = c.attachments.iter().filter(|a| a.inline_cid.is_none()).collect();
    if !files.is_empty() {
        let mut row = div().id("compose-attachments").role(Role::List).aria_label("Attachments").flex().flex_wrap().gap(px(SPACING[2])).pt(px(12.));
        for (i, a) in files.iter().enumerate() {
            let (sel, full) = (format!("attachment-{}", a.name), a.name.clone());
            row = row.child(
                div()
                    .id(SharedString::from(format!("attachment-{i}")))
                    .debug_selector(move || sel.clone())
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(a.name.clone()))
                    .tooltip(crate::views::main::a11y::tooltip(t, full))
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(28.))
                    .pl(px(10.))
                    .pr(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(h(t, "border.subtle"))
                    .child(crate::icons::icon("paperclip", 13.0, h(t, "text.secondary")))
                    .child(crate::views::attachments::chip_name(txt(t, a.name.clone(), 12.0, 400.0, h(t, "text.primary"))))
                    .child(txt(t, fini_mime::raw::size_label(a.bytes.len()), 11.0, 400.0, h(t, "text.tertiary")).flex_none())
                    .child(remove_x(t, "attachment-remove", &format!("Remove {}", a.name), "fini.compose.remove_attachment", Some(i.to_string()), cx)),
            );
        }
        col = col.child(row);
    }
    let size = c.encoded_attachment_bytes();
    if size > 0 {
        let over = size > engine::GMAIL_LIMIT;
        col = col.child(div().id("compose-size").debug_selector(|| "compose-size".into()).role(Role::Status).aria_label(SharedString::from(engine::size_line(size))).pt(px(6.)).child(label(t, engine::size_line(size), if over { "critical.text" } else { "text.secondary" }, "font.footer")));
    }
    if c.plain_only {
        col = col.child(div().pt(px(6.)).child(label(t, "Plain text only", "text.secondary", "font.footer")));
    }
    col = col.child(div().h(px(if inline { 4. } else { 16. })).flex_none());
    if window || card {
        // The empty space under the message is the body's too: a click there writes.
        col = col.child(
            div()
                .id("compose-body-rest")
                .flex_grow(1.)
                .min_h(px(24.))
                .cursor_text()
                .on_click(cx.listener(|v, _, window, cx| {
                    v.run("fini.compose.field", Some("body"), window, cx);
                    if let Some(h) = v.model.compose.as_mut() {
                        let n = h.draft.body.text.chars().count();
                        h.draft.body.set_cursor(n);
                    }
                    cx.notify();
                })),
        );
    }
    // The action bar: Send with its keys, the working shortcuts, and the
    // undo-send window at the right (the frame's bottom bar, D144).
    let hint = |id: &'static str, k: Option<String>, what: &'static str, cmd: &'static str, cx: &mut Context<MainView>| {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .role(Role::Button)
            .aria_label(what)
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().font_family(mono).text_size(px(10.)).text_color(h(t, "text.tertiary")).child(k.unwrap_or_default()))
            .child(txt(t, what, 12.0, 400.0, h(t, "text.secondary")))
            .on_click(cx.listener(move |v, _, window, cx| v.run(cmd, None, window, cx)))
    };
    if inline {
        // The reply card's bar: Send, then its keys in one mono line.
        let k = |cmd: &str, what: &str| keys(cmd).map(|k| format!("{k} {what}"));
        let hint_el = |id: &'static str, text: String, cmd: &'static str, cx: &mut Context<MainView>| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Button)
                .aria_label(SharedString::from(text.clone()))
                .cursor_pointer()
                .hover(|d| d.text_color(h(t, "text.secondary")))
                .child(text)
                .on_click(cx.listener(move |v, _, window, cx| v.run(cmd, None, window, cx)))
        };
        let dot = || div().child(" · ");
        let mut line = div().flex().items_center().child(hint_el("compose-hint-close", "Esc close".into(), "fini.compose.close", cx));
        if let Some(a) = k("fini.compose.attach", "attach") {
            line = line.child(dot()).child(hint_el("compose-hint-attach", a, "fini.compose.attach", cx));
        }
        if let Some(d) = k("fini.send_and_done", "send + done") {
            line = line.child(dot()).child(hint_el("compose-hint-send-done", d, "fini.send_and_done", cx));
        }
        let bar = div()
            .debug_selector(|| "compose-actions".into())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .pb(px(14.))
            .child(
                div()
                    .id("compose-send")
                    .debug_selector(|| "compose-send".into())
                    .role(Role::Button)
                    .aria_label("Send")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(27.))
                    .px(px(12.))
                    .rounded(px(5.))
                    .bg(t.accent_hsla(crate::theme::AccentRole::DefaultButton))
                    .child(txt(t, "Send", 12.0, 600.0, h(t, "accent.on")).probe("compose-send-label"))
                    .child(div().font_family(mono).text_size(px(11.)).line_height(px(15.)).text_color(h(t, "accent.on")).opacity(0.8).child(keys("fini.send").unwrap_or_default()))
                    .on_click(cx.listener(|v, _, window, cx| v.run("fini.send", None, window, cx))),
            )
            .child(div().font_family(mono).text_size(px(11.)).line_height(px(15.)).font_weight(gpui::FontWeight(400.)).text_color(h(t, "text.tertiary")).probe("compose-inline-hints").child(line));
        return outer.child(col).child(bar).into_any_element();
    }
    let bar = div()
        .debug_selector(|| "compose-actions".into())
        .flex_none()
        .flex()
        .items_center()
        .gap(px(14.))
        .h(px(54.))
        .px(px(24.))
        .border_t_1()
        .border_color(h(t, "border.subtle"))
        .child(
            div()
                .id("compose-send")
                .debug_selector(|| "compose-send".into())
                .role(Role::Button)
                .aria_label("Send")
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(30.))
                .px(px(14.))
                .rounded(px(6.))
                .bg(t.accent_hsla(crate::theme::AccentRole::DefaultButton))
                .child(txt(t, "Send", 13.0, 600.0, h(t, "accent.on")).probe("compose-send-label"))
                .child(div().font_family(mono).text_size(px(11.)).line_height(px(15.)).text_color(h(t, "accent.on")).opacity(0.8).child(keys("fini.send").unwrap_or_default()))
                .on_click(cx.listener(|v, _, window, cx| v.run("fini.send", None, window, cx))),
        )
        .child(hint("compose-hint-attach", keys("fini.compose.attach"), "Attach", "fini.compose.attach", cx))
        .child(hint("compose-hint-preview", keys("fini.compose.preview"), "Preview", "fini.compose.preview", cx))
        .child(div().flex_1())
        .child(txt(t, format!("Undo send: {} s", e.settings.undo_secs), 12.0, 400.0, h(t, "text.tertiary")).probe("compose-undo"));
    outer.child(col).child(bar).into_any_element()
}

/// The Outbox (REQ-CMP-31, D168): every send the engine holds, in its hold,
/// on its way, queued after a failure or overdue, each with its state and
/// *Send now*, *Edit* and *Discard* (none while it is on its way).
fn outbox_list(t: &Theme, eng: &EngineRef, cx: &mut Context<MainView>) -> AnyElement {
    let e = eng.borrow();
    let n = e.sends.len();
    let mut rows = div().flex().flex_col().gap(px(2.)).px(px(8.)).pt(px(6.));
    if n == 0 {
        rows = rows.child(div().px(px(12.)).py(px(10.)).child(txt(t, "Nothing is waiting to send.", 13.0, 400.0, h(t, "text.tertiary")).probe("outbox-empty")));
    }
    for (i, s) in e.sends.iter().enumerate() {
        let subject = if s.snapshot.subject.trim().is_empty() { "(no subject)".to_string() } else { s.snapshot.subject.clone() };
        let status = e.outbox_status(s);
        let to = s.snapshot.to.trim().to_string();
        // Waiting for the network is not failing: only a refusal or an overdue send is red.
        let attention = match &s.state {
            SendState::Overdue => true,
            SendState::Queued { .. } => !status.starts_with("Offline") && !status.ends_with(crate::compose::engine::UNREACHED) && status != crate::compose::engine::UNSURE,
            _ => false,
        };
        let mut row = div()
            .id(("outbox-row", i))
            .debug_selector(move || format!("outbox-row-{i}"))
            .role(Role::ListItem)
            .aria_label(SharedString::from(format!("{subject}, {status}")))
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(6.))
            .hover(|d| d.bg(h(t, "bg.row.hover")))
            .child(crate::icons::icon(if attention { "triangle-alert" } else { "clock-4" }, 14.0, h(t, if attention { "critical.text" } else { "text.secondary" })))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(txt(t, subject, 13.0, 600.0, h(t, "text.primary")).whitespace_nowrap().probe(format!("outbox-subject-{i}")))
                    .when(!to.is_empty(), |d| d.child(txt(t, format!("To {to}"), 12.0, 400.0, h(t, "text.secondary")).whitespace_nowrap()))
                    .child(txt(t, status, 12.0, 400.0, h(t, if attention { "critical.text" } else { "text.tertiary" })).probe(format!("outbox-status-{i}"))),
            );
        if s.state != SendState::Sending {
            let send = if s.asks_about_draft() { "Send anyway" } else { "Send now" };
            for (name, text, cmd) in [("discard", "Discard", "fini.outbox.discard"), ("edit", "Edit", "fini.outbox.edit"), ("send", send, "fini.outbox.send_now")] {
                // Nothing can send it: its account is gone.
                if name == "send" && e.cannot_go(s) {
                    continue;
                }
                let key = s.key.clone();
                let sel = format!("outbox-{name}-{i}");
                row = row.child(
                    div()
                        .id(SharedString::from(sel.clone()))
                        .debug_selector(move || sel.clone())
                        .role(Role::Button)
                        .aria_label(SharedString::from(text))
                        .px(px(SPACING[3]))
                        .py(px(SPACING[1]))
                        .rounded(px(RADIUS_CHIP))
                        .bg(h(t, "bg.badge"))
                        .child(label(t, text, "text.primary", "font.ui"))
                        .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| v.run(cmd, Some(&key), window, cx))),
                );
            }
        }
        rows = rows.child(row);
    }
    div()
        .id("outbox")
        .debug_selector(|| "outbox".into())
        .role(Role::List)
        .aria_label(SharedString::from(format!("Outbox, {n} message{}", if n == 1 { "" } else { "s" })))
        .size_full()
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .child(div().px(px(20.)).pt(px(14.)).pb(px(6.)).child(txt(t, "Outbox", 15.0, 700.0, h(t, "text.primary"))))
        .child(rows)
        .into_any_element()
}

fn overlay(t: &Theme, eng: &EngineRef, w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let e = eng.borrow();
    if question::draws(w, "quit-sheet") {
        let n = e.quit_waits();
        let case = e.quit_case();
        let why = match case {
            QuitCase::Later => None,
            QuitCase::Drafts => Some(QUIT_AS_DRAFTS),
            QuitCase::Lost => Some(QUIT_NOT_SAVED),
        };
        let sheet = div()
            .id("quit-sheet")
            .debug_selector(|| "quit-sheet".into())
            .role(Role::AlertDialog)
            .aria_label("A message is waiting to send")
            .flex()
            .flex_col()
            .gap(px(SPACING[3]))
            .p(px(SPACING[4]))
            .rounded(px(RADIUS_POPOVER))
            .bg(h(t, "bg.raised"))
            .border_1()
            .border_color(h(t, "border.subtle"))
            .child(label(t, quit_title(n), "text.primary", "font.ui"))
            .children(why.map(|text| label(t, text, "text.primary", "font.ui").debug_selector(move || if case == QuitCase::Lost { "quit-not-saved" } else { "quit-as-drafts" }.into())))
            .child(
                div()
                    .flex()
                    .gap(px(SPACING[2]))
                    .child(choice(t, w, "quit-cancel", "Cancel", cx))
                    .when(case == QuitCase::Later, |d| d.child(choice(t, w, "quit-later", "Quit and Send at Next Launch", cx)))
                    .when(case == QuitCase::Drafts, |d| d.child(choice(t, w, "quit-keep-draft", "Quit and Keep as Draft", cx)))
                    .child(choice(t, w, "quit-send-now", "Send Now and Quit", cx)),
            );
        return Some(sheet.into_any_element());
    }
    if question::draws(w, "start-again-sheet") {
        use crate::accounts::opening::{TEXT, TITLE};
        let sheet = div()
            .id("start-again-sheet")
            .debug_selector(|| "start-again-sheet".into())
            .role(Role::AlertDialog)
            .aria_label(SharedString::from(format!("{TITLE} {}", TEXT.join(" "))))
            .w(px(420.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(SPACING[3]))
            .p(px(SPACING[4]))
            .rounded(px(RADIUS_POPOVER))
            .bg(h(t, "bg.raised"))
            .child(label(t, TITLE, "text.primary", "font.ui").font_weight(gpui::FontWeight::SEMIBOLD))
            .children(TEXT.map(|l| label(t, l, "text.primary", "font.ui")))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(SPACING[2]))
                    .child(choice(t, w, "start-again", "Start Again", cx))
                    .child(choice(t, w, "start-again-not-now", "Not Now", cx)),
            );
        return Some(sheet.into_any_element());
    }
    // Nothing can send it once its account is gone, as in the Outbox.
    let sendable = e.overdue_asked().is_some_and(|s| !e.cannot_go(s));
    if question::draws(w, "draft-gone-sheet") {
        // Its draft is no longer in Gmail (REQ-CMP-54).
        let s = e.overdue_asked()?;
        let subject = if s.snapshot.subject.trim().is_empty() { "(no subject)" } else { s.snapshot.subject.trim() };
        let why = "Its draft is no longer in Gmail. It may have been sent from another device.";
        let sheet = div()
            .id("draft-gone-sheet")
            .debug_selector(|| "draft-gone-sheet".into())
            .role(Role::AlertDialog)
            .aria_label(SharedString::from(format!("“{subject}” was not sent. {why}")))
            .flex()
            .flex_col()
            .gap(px(SPACING[3]))
            .p(px(SPACING[4]))
            .max_w_full()
            .rounded(px(RADIUS_POPOVER))
            .bg(h(t, "bg.raised"))
            .child(label(t, format!("“{subject}” was not sent."), "text.primary", "font.ui").truncate())
            .child(
                div()
                    .self_start()
                    .max_w_full()
                    .px(px(SPACING[1]))
                    .rounded(px(RADIUS_CHIP))
                    .bg(h(t, "bg.warning.tint"))
                    .child(label(t, why, "warning.text", "font.ui").truncate()),
            )
            .child(
                div()
                    .flex()
                    .gap(px(SPACING[2]))
                    .child(choice(t, w, "draft-gone-discard", "Discard", cx))
                    .child(choice(t, w, "draft-gone-edit", "Edit", cx))
                    .when(sendable, |d| d.child(choice(t, w, "draft-gone-send", "Send anyway", cx))),
            );
        return Some(sheet.into_any_element());
    }
    if question::draws(w, "overdue-sheet") {
        let s = e.overdue_asked()?;
        let subject = &s.snapshot.subject;
        let (title, text) = match s.asks_if_sent() {
            true => ("A message may already have been sent", format!("“{subject}” may already have been sent.")),
            false => ("A message was not sent on time", format!("“{subject}” was due to send more than 15 minutes ago and has not been sent.")),
        };
        let sheet = div()
            .id("overdue-sheet")
            .debug_selector(|| "overdue-sheet".into())
            .role(Role::AlertDialog)
            .aria_label(title)
            .flex()
            .flex_col()
            .gap(px(SPACING[3]))
            .p(px(SPACING[4]))
            .rounded(px(RADIUS_POPOVER))
            .bg(h(t, "bg.raised"))
            .child(label(t, text, "text.primary", "font.ui"))
            .child(
                div()
                    .flex()
                    .gap(px(SPACING[2]))
                    .child(choice(t, w, "overdue-discard", "Discard", cx))
                    .child(choice(t, w, "overdue-edit", "Edit", cx))
                    .when(sendable, |d| d.child(choice(t, w, "overdue-send", "Send now", cx))),
            );
        return Some(sheet.into_any_element());
    }
    None
}

/// Under the quit question while the Outbox cannot be saved (REQ-CMP-38, D237).
pub const QUIT_AS_DRAFTS: &str =
    "Fini could not save its Outbox. A message that has not gone when Fini closes will not be sent. It opens as a draft next time.";
pub const QUIT_NOT_SAVED: &str = "Fini could not save its Outbox, so a message that has not gone when Fini closes is lost.";

pub fn quit_title(n: usize) -> String {
    format!("{n} message{} waiting to send.", if n == 1 { " is" } else { "s are" })
}

/// A button of the quit or the overdue question.
fn choice(t: &Theme, w: &WindowModel, id: &'static str, text: &'static str, cx: &mut Context<MainView>) -> gpui::Div {
    let button = div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(text)
        .px(px(SPACING[3]))
        .py(px(SPACING[1]))
        .rounded(px(RADIUS_CHIP))
        .bg(h(t, "bg.badge"))
        .child(label(t, text, "text.primary", "font.ui"))
        .on_click(cx.listener(move |v, _, window, cx| question::press(v, id, window, cx)));
    question::ringed(t, w, id, button)
}
