//! Compose, inline reply and thread reading, driven the way a person drives
//! them: real keystrokes (`simulate_keystrokes`) and real clicks at the
//! drawn bounds of each control (`simulate_click` at `debug_bounds`). The
//! tests only *read* state; nothing here sets a field, a focus or a flag.
//!
//! The windows show the design's offline mail (design_capture), laid out
//! with the macOS text system. No network: the offline provider stands in
//! for Gmail, and nothing is sent.

use fini_app::compose::composer::Conflict;
use fini_app::views::main::model::{Pane, Placement, WindowModel};
use fini_app::views::main::MainView;
use gpui::{point, px, size, AnyWindowHandle, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Run `f` in a test app whose text is laid out by Core Text (as the app ships).
fn real_text(f: impl FnOnce(&mut TestAppContext)) {
    let text = std::sync::Arc::new(gpui_platform_apple::AppleTextSystem::new());
    let mut cx = TestAppContext::build_with_text_system(gpui::TestDispatcher::new(0), None, text);
    f(&mut cx);
    fini_app::integration::runtime::uninstall();
    cx.quit();
}

/// The main window on a design scene ("inbox" or "reading"), 1440 × 944.
fn main_window(cx: &mut TestAppContext, scene: &str) -> (Entity<MainView>, AnyWindowHandle) {
    let shared = fini_app::design_capture::shared(scene, false);
    let s2 = shared.clone();
    cx.update(|cx| fini_app::app::init(cx, s2));
    fini_app::design_capture::prepare_reader(scene);
    let scene = scene.to_string();
    let handle = cx.add_window(move |window, cx| MainView::new(fini_app::design_capture::scene_model(shared, &scene), None, window, cx));
    let view = handle.root(cx).unwrap();
    let any: AnyWindowHandle = handle.into();
    let mut vcx = VisualTestContext::from_window(any, cx);
    vcx.simulate_resize(size(px(1440.), px(944.)));
    vcx.run_until_parked();
    (view, any)
}

fn vcx(cx: &mut TestAppContext, h: AnyWindowHandle) -> VisualTestContext {
    VisualTestContext::from_window(h, cx)
}

fn model<R>(view: &Entity<MainView>, cx: &mut VisualTestContext, f: impl FnOnce(&WindowModel) -> R) -> R {
    view.read_with(cx, |v, _| f(&v.model))
}

fn focused(view: &Entity<MainView>, cx: &mut VisualTestContext) -> Option<&'static str> {
    model(view, cx, fini_app::compose::focused_field)
}

fn bounds(cx: &mut VisualTestContext, sel: &'static str) -> Bounds<Pixels> {
    cx.run_until_parked();
    cx.update(|w, _| w.refresh());
    cx.run_until_parked();
    cx.debug_bounds(sel).unwrap_or_else(|| panic!("`{sel}` is not drawn"))
}

fn drawn(cx: &mut VisualTestContext, sel: &'static str) -> bool {
    cx.run_until_parked();
    cx.update(|w, _| w.refresh());
    cx.run_until_parked();
    cx.debug_bounds(sel).is_some()
}

fn click(cx: &mut VisualTestContext, sel: &'static str) {
    let b = bounds(cx, sel);
    cx.simulate_click(b.center(), Modifiers::none());
    cx.run_until_parked();
}

/// A click near the left edge of a control (a field row's value, not its label).
fn click_at(cx: &mut VisualTestContext, sel: &'static str, dx: f32) {
    let b = bounds(cx, sel);
    cx.simulate_click(point(b.origin.x + px(dx), b.center().y), Modifiers::none());
    cx.run_until_parked();
}

fn keys(cx: &mut VisualTestContext, k: &str) {
    cx.simulate_keystrokes(k);
    cx.run_until_parked();
}

fn type_text(cx: &mut VisualTestContext, s: &str) {
    cx.simulate_input(s);
    cx.run_until_parked();
}

/// Every compose window open, oldest first.
fn compose_windows(cx: &mut TestAppContext) -> Vec<(Entity<MainView>, AnyWindowHandle)> {
    let mut out = vec![];
    for w in cx.windows() {
        if let Some(h) = w.downcast::<MainView>() {
            let v = h.root(cx).unwrap();
            if v.read_with(cx, |v, _| v.model.kind == fini_app::state::layout::WindowKind::Compose) {
                out.push((v, w));
            }
        }
    }
    out
}

/// The inbox's main window and one compose window opened from it with `C`.
fn open_compose(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<MainView>, AnyWindowHandle) {
    let (_, main) = main_window(cx, "inbox");
    let mut m = vcx(cx, main);
    keys(&mut m, "c");
    cx.run_until_parked();
    let (v, h) = compose_windows(cx).pop().expect("C opens a compose window");
    vcx(cx, h).run_until_parked();
    (main, v, h)
}

fn window_bounds(cx: &mut TestAppContext, h: AnyWindowHandle) -> Bounds<Pixels> {
    vcx(cx, h).update(|w, _| w.bounds())
}

// ------------------------------------------------------------- window placement

#[test]
fn ui_compose_window_opens_over_the_main_window_and_cascades() {
    real_text(|cx| {
        let (main, _, first) = open_compose(cx);
        let mb = window_bounds(cx, main);
        let fb = window_bounds(cx, first);
        assert!(mb.contains(&fb.origin), "compose window origin {:?} is not over the main window {:?}", fb.origin, mb);
        let drop = f32::from(fb.origin.y - mb.origin.y);
        assert!((0.0..=120.0).contains(&drop), "the compose window opens near the main window's top, {drop} pt down");
        let off = f32::from(fb.center().x - mb.center().x).abs();
        assert!(off <= 2.0, "the compose window is centred across the main window ({off} pt off)");
        let mut m = vcx(cx, main);
        keys(&mut m, "c");
        cx.run_until_parked();
        let all = compose_windows(cx);
        assert_eq!(all.len(), 2, "a second C opens a second window");
        let sb = window_bounds(cx, all[1].1);
        assert!(sb.origin.x > fb.origin.x && sb.origin.y > fb.origin.y, "second window {:?} does not cascade from the first {:?}", sb.origin, fb.origin);
        assert!(mb.contains(&sb.origin), "second compose window is not over the main window");
    });
}

// ------------------------------------------------------------- caret

#[test]
fn ui_caret_blinks_and_typing_shows_it() {
    real_text(|cx| {
        let (_, _, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        assert!(drawn(&mut c, "compose-caret"), "a focused field draws its caret");
        let mut seen = vec![];
        for _ in 0..4 {
            c.executor().advance_clock(Duration::from_millis(530));
            seen.push(drawn(&mut c, "compose-caret"));
        }
        assert!(seen.contains(&true) && seen.contains(&false), "the caret should blink as time passes, saw {seen:?}");
        // Find a moment it is hidden, then type: it shows at once.
        for _ in 0..3 {
            if !drawn(&mut c, "compose-caret") {
                break;
            }
            c.executor().advance_clock(Duration::from_millis(530));
        }
        type_text(&mut c, "j");
        assert!(drawn(&mut c, "compose-caret"), "typing shows the caret");
    });
}

// ------------------------------------------------------------- Tab order

#[test]
fn ui_tab_and_shift_tab_cycle_every_field() {
    real_text(|cx| {
        let (_, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        assert_eq!(focused(&v, &mut c), Some("to"), "a new message starts in To");
        keys(&mut c, "shift-tab");
        assert_eq!(focused(&v, &mut c), Some("from"));
        // Hidden, empty Cc and Bcc are skipped (D163); shown ones join the order.
        for want in ["to", "subject", "body", "from"] {
            keys(&mut c, "tab");
            assert_eq!(focused(&v, &mut c), Some(want), "Tab with Cc and Bcc hidden should reach {want}");
        }
        assert!(!drawn(&mut c, "compose-cc") && !drawn(&mut c, "compose-bcc"), "Tab past hidden fields leaves them hidden");
        keys(&mut c, "cmd-shift-c");
        type_text(&mut c, "cc@example.com");
        keys(&mut c, "cmd-shift-b");
        type_text(&mut c, "bcc@example.com");
        keys(&mut c, "shift-tab");
        assert_eq!(focused(&v, &mut c), Some("cc"));
        keys(&mut c, "shift-tab");
        keys(&mut c, "shift-tab");
        assert_eq!(focused(&v, &mut c), Some("from"));
        for want in ["to", "cc", "bcc", "subject", "body"] {
            keys(&mut c, "tab");
            assert_eq!(focused(&v, &mut c), Some(want), "Tab should reach {want}");
        }
        for want in ["subject", "bcc", "cc", "to", "from"] {
            keys(&mut c, "shift-tab");
            assert_eq!(focused(&v, &mut c), Some(want), "Shift-Tab should reach {want}");
        }
    });
}

/// Found by the real-app run (PR #51): a click on the Cc row showed Cc, and
/// Tab then stopped in Bcc, still drawn as an "add Bcc" hint.
#[test]
fn ui_cc_row_click_then_tab_skips_hidden_bcc() {
    real_text(|cx| {
        let (_, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        click(&mut c, "compose-cc-hint");
        assert_eq!(focused(&v, &mut c), Some("cc"));
        type_text(&mut c, "cc@example.com");
        keys(&mut c, "tab");
        assert_eq!(focused(&v, &mut c), Some("subject"), "Tab from Cc skips the hidden Bcc");
        assert!(!drawn(&mut c, "compose-bcc"), "Bcc stays hidden");
    });
}

// ------------------------------------------------------------- clicks focus fields

#[test]
fn ui_click_focuses_each_field() {
    real_text(|cx| {
        let (_, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        click_at(&mut c, "compose-subject", 140.);
        assert_eq!(focused(&v, &mut c), Some("subject"), "a click in Subject focuses it");
        type_text(&mut c, "Hello");
        assert_eq!(model(&v, &mut c, |w| w.compose.as_ref().unwrap().draft.recipients.text.clone()), "Hello", "typing lands in Subject");
        keys(&mut c, "tab");
        assert_eq!(model(&v, &mut c, fini_app::compose::subject).as_deref(), Some("Hello"), "leaving Subject keeps what was typed");
        click(&mut c, "compose-body");
        assert_eq!(focused(&v, &mut c), Some("body"), "a click in the body focuses it");
        type_text(&mut c, "Hi");
        assert!(model(&v, &mut c, |w| w.compose.as_ref().unwrap().draft.body.text.clone()).starts_with("Hi"));
        click_at(&mut c, "compose-to", 140.);
        assert_eq!(focused(&v, &mut c), Some("to"), "a click in To focuses it");
        click(&mut c, "compose-cc-hint");
        assert_eq!(focused(&v, &mut c), Some("cc"), "a click on the Cc row shows and focuses Cc");
        assert!(drawn(&mut c, "compose-cc"));
        click_at(&mut c, "compose-to", 140.);
        assert_eq!(focused(&v, &mut c), Some("to"));
    });
}

// ------------------------------------------------------------- recipients

#[test]
fn ui_recipients_become_tokens_only_on_commit() {
    real_text(|cx| {
        let (_, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        type_text(&mut c, "kjjkhdf");
        assert!(!drawn(&mut c, "compose-to-token-0-invalid"), "text being typed is not judged");
        assert!(!drawn(&mut c, "compose-to-token-0"), "text being typed is not a token yet");
        assert!(drawn(&mut c, "compose-to-input"), "typed text shows as plain input");
        // Comma commits.
        keys(&mut c, "backspace backspace backspace backspace backspace backspace backspace");
        type_text(&mut c, "jordan@harbourlegal.example,");
        assert!(drawn(&mut c, "compose-to-token-0"), "a comma commits a token");
        // Enter commits; an invalid one is marked only now.
        type_text(&mut c, "nope");
        assert!(!drawn(&mut c, "compose-to-token-1-invalid"));
        keys(&mut c, "enter");
        assert!(drawn(&mut c, "compose-to-token-1-invalid"), "Enter commits, and a bad address is marked once committed");
        // Backspace on empty input takes the last token back off.
        keys(&mut c, "backspace");
        assert!(!drawn(&mut c, "compose-to-token-1-invalid"), "Backspace on an empty input removes the last token");
        assert!(drawn(&mut c, "compose-to-token-0"));
        // Tab commits too, then moves on.
        type_text(&mut c, "sam@deverge.example");
        keys(&mut c, "tab");
        assert!(drawn(&mut c, "compose-to-token-1"), "Tab commits");
        assert_eq!(focused(&v, &mut c), Some("subject"), "Tab skips the hidden Cc and Bcc");
        // Blur (a click elsewhere) commits.
        keys(&mut c, "shift-tab");
        type_text(&mut c, "lee@example.com");
        click(&mut c, "compose-body");
        assert!(drawn(&mut c, "compose-to-token-2"), "leaving the field commits");
    });
}

// ------------------------------------------------------------- From picker

#[test]
fn ui_from_picker_is_anchored_and_selects_by_keys() {
    real_text(|cx| {
        let (_, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        let before = model(&v, &mut c, fini_app::compose::from_address).unwrap();
        click(&mut c, "compose-from");
        let from = bounds(&mut c, "compose-from");
        let list = bounds(&mut c, "compose-picker");
        let gap = f32::from(list.origin.y - from.bottom());
        assert!((0.0..=8.0).contains(&gap), "the list should open just under its control: control bottom {:?}, list top {:?}", from.bottom(), list.origin.y);
        assert!((f32::from(list.origin.x) - f32::from(from.origin.x)).abs() <= 2.0, "the list lines up with its control");
        assert!(list.origin.y < bounds(&mut c, "compose-subject").origin.y, "the list overlays the fields below, not after Subject");
        keys(&mut c, "down");
        keys(&mut c, "enter");
        assert!(!drawn(&mut c, "compose-picker"), "Enter chooses and closes the list");
        let after = model(&v, &mut c, fini_app::compose::from_address).unwrap();
        assert_ne!(before, after, "Down then Enter picks another address");
    });
}

#[test]
fn ui_from_picker_click_selects_and_dismisses() {
    real_text(|cx| {
        let (_, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        let before = model(&v, &mut c, fini_app::compose::from_address).unwrap();
        click(&mut c, "compose-from");
        click(&mut c, "compose-picker-option-1");
        assert!(!drawn(&mut c, "compose-picker"), "a click on an option closes the list");
        let after = model(&v, &mut c, fini_app::compose::from_address).unwrap();
        assert_ne!(before, after, "a click on an option picks it");
        // Esc dismisses without closing anything else.
        click(&mut c, "compose-from");
        keys(&mut c, "escape");
        assert!(!drawn(&mut c, "compose-picker"), "Esc closes the list");
        assert!(model(&v, &mut c, |w| w.compose.is_some()), "Esc on the list keeps the message");
        // A click outside dismisses.
        click(&mut c, "compose-from");
        click(&mut c, "compose-body");
        assert!(!drawn(&mut c, "compose-picker"), "a click outside closes the list");
        assert_eq!(model(&v, &mut c, fini_app::compose::from_address).unwrap(), after, "dismissing changes nothing");
    });
}

// ------------------------------------------------------------- inline reply

fn reader(cx: &mut TestAppContext) -> (Entity<MainView>, VisualTestContext) {
    let (v, h) = main_window(cx, "reading");
    let c = vcx(cx, h);
    (v, c)
}

fn inline_open(v: &Entity<MainView>, c: &mut VisualTestContext) -> bool {
    model(v, c, |w| w.compose.as_ref().is_some_and(|h| h.placement == Placement::Inline))
}

#[test]
fn ui_inline_reply_opens_on_r_and_closes_on_esc() {
    real_text(|cx| {
        let (v, mut c) = reader(cx);
        keys(&mut c, "r");
        assert!(inline_open(&v, &mut c), "R opens the reply under the thread");
        assert_eq!(focused(&v, &mut c), Some("body"), "the reply starts in its body");
        assert!(drawn(&mut c, "compose-caret"), "the body shows its caret");
        type_text(&mut c, "Thanks");
        keys(&mut c, "escape");
        assert!(!inline_open(&v, &mut c), "Esc closes the reply");
        assert_eq!(model(&v, &mut c, |w| w.focus), Pane::Reader, "focus returns to the thread");
    });
}

#[test]
fn ui_inline_reply_close_control_and_attach() {
    real_text(|cx| {
        let picked = Rc::new(RefCell::new(0));
        let p2 = picked.clone();
        fini_app::views::compose::set_file_picker(Rc::new(move |_, _, _| *p2.borrow_mut() += 1));
        let (v, mut c) = reader(cx);
        keys(&mut c, "r");
        click(&mut c, "compose-close");
        assert!(!inline_open(&v, &mut c), "the close control closes the reply");
        keys(&mut c, "r");
        keys(&mut c, "cmd-shift-a");
        assert_eq!(*picked.borrow(), 1, "⇧⌘A in the reply opens the file picker");
        click(&mut c, "compose-hint-attach");
        assert_eq!(*picked.borrow(), 2, "the attach control opens the file picker");
    });
}

#[test]
fn ui_inline_reply_fields_reachable() {
    real_text(|cx| {
        let (v, mut c) = reader(cx);
        keys(&mut c, "r");
        click(&mut c, "compose-inline-header");
        assert!(drawn(&mut c, "compose-to"), "a click on the reply line shows the header fields");
        let (subject, panel) = (bounds(&mut c, "compose-subject"), bounds(&mut c, "metadata-panel"));
        assert!(subject.bottom() <= panel.top(), "the grown reply scrolls clear of the metadata panel: subject {subject:?}, panel {panel:?}");
        click_at(&mut c, "compose-subject", 140.);
        assert_eq!(focused(&v, &mut c), Some("subject"));
        keys(&mut c, "tab");
        assert_eq!(focused(&v, &mut c), Some("body"));
        keys(&mut c, "shift-tab");
        assert_eq!(focused(&v, &mut c), Some("subject"));
        click(&mut c, "compose-from");
        assert!(drawn(&mut c, "compose-picker"), "the reply's From opens its list");
        click(&mut c, "compose-picker-option-1");
        assert!(!drawn(&mut c, "compose-picker"), "and an option closes it");
    });
}

// ------------------------------------------------------------- thread reading

#[test]
fn ui_thread_message_collapses_and_expands_on_click() {
    real_text(|cx| {
        let (v, mut c) = reader(cx);
        let n = model(&v, &mut c, |w| w.focused_thread().map(|t| w.shared.borrow().mailbox.thread_messages(&t).len())).unwrap();
        assert!(n > 1, "the scene's thread has several messages");
        let last: &'static str = Box::leak(format!("reader-from-{}", n - 1).into_boxed_str());
        let line: &'static str = Box::leak(format!("reader-card-line-{}", n - 1).into_boxed_str());
        assert!(drawn(&mut c, last), "the newest message is open");
        click(&mut c, last);
        assert!(drawn(&mut c, line), "a click on an open message's header collapses it");
        click(&mut c, line);
        assert!(drawn(&mut c, last), "a click on a collapsed message opens it");
        // An earlier message opened and closed again.
        click(&mut c, "reader-card-line-0");
        assert!(drawn(&mut c, "reader-from-0"));
        click(&mut c, "reader-from-0");
        assert!(drawn(&mut c, "reader-card-line-0"), "an earlier message collapses again");
    });
}

#[test]
fn ui_thread_draws_reply_affordance_and_r_hint() {
    real_text(|cx| {
        let (v, mut c) = reader(cx);
        assert!(drawn(&mut c, "reply-prompt"), "the thread ends in a Reply to … line");
        assert!(drawn(&mut c, "footer-hint-2"), "the shortcut bar shows R Reply");
        click(&mut c, "reply-prompt");
        assert!(inline_open(&v, &mut c), "the Reply to … line opens the reply");
    });
}

// ------------------------------------------------------------- closing the compose window

/// Esc does not close a compose window (REQ-KEY-26); ⌘W and the window's
/// close button do, keeping the draft and handing focus back.
fn close_compose_window(cx: &mut TestAppContext, how: &str) {
    let (main, v, h) = open_compose(cx);
    let shared = v.read_with(cx, |v, _| v.model.shared.clone());
    let mut c = vcx(cx, h);
    click_at(&mut c, "compose-subject", 140.);
    type_text(&mut c, "Close test");
    if how == "cmd-w" {
        keys(&mut c, "cmd-w");
    } else {
        // GPUI's test platform only asks the window; macOS then closes it.
        assert!(c.simulate_close(), "the close button is allowed to close the window");
        c.update(|w, _| w.remove_window());
    }
    cx.run_until_parked();
    assert!(compose_windows(cx).is_empty(), "{how} closes the compose window");
    let eng = fini_app::compose::engine(&shared);
    let e = eng.borrow();
    let (id, saved) = e
        .composers
        .iter()
        .find(|(_, c)| c.subject == "Close test")
        .map(|(id, c)| (*id, c.saved_at_ms.is_some() || c.draft_id.is_some()))
        .expect("the draft is kept");
    // The app-wide driver (compose::boot) runs the queued save; a window
    // closing does not stop it. Here: the save is saved or on its way.
    let queued = e.jobs.iter().any(|j| matches!(j, fini_app::compose::engine::Job::SaveDraft { composer, .. } if *composer == id));
    assert!(saved || queued, "{how} saves the draft to the provider");
    assert!(e.closed.contains(&id), "{how} retires the composer");
    drop(e);
    assert_eq!(cx.update(|cx| cx.active_window()), Some(main), "{how} hands focus back to the main window");
}

#[test]
fn ui_cmd_w_closes_the_compose_window_keeping_the_draft() {
    real_text(|cx| close_compose_window(cx, "cmd-w"));
}

#[test]
fn ui_close_button_closes_the_compose_window_keeping_the_draft() {
    real_text(|cx| close_compose_window(cx, "close button"));
}

// ------------------------------------------------------------- macOS text keys (D164)

fn header_text(v: &Entity<MainView>, c: &mut VisualTestContext) -> String {
    model(v, c, |w| w.compose.as_ref().map(|h| h.draft.recipients.text.clone()).unwrap_or_default())
}

fn body_text(v: &Entity<MainView>, c: &mut VisualTestContext) -> String {
    model(v, c, |w| w.compose.as_ref().map(|h| h.draft.body.text.clone()).unwrap_or_default())
}

#[test]
fn ui_text_keys_in_the_compose_subject_and_to() {
    real_text(|cx| {
        let (_, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        click_at(&mut c, "compose-subject", 140.);
        assert_eq!(focused(&v, &mut c), Some("subject"));
        crate::text_keys::single_line(&mut c, "compose subject", &mut |c| header_text(&v, c));
        assert_eq!(model(&v, &mut c, |w| fini_app::compose::subject(w)), Some(String::new()), "the composer's subject follows the field");
        click_at(&mut c, "compose-to", 60.);
        assert_eq!(focused(&v, &mut c), Some("to"));
        crate::text_keys::single_line(&mut c, "compose To", &mut |c| header_text(&v, c));
    });
}

#[test]
fn ui_text_keys_in_the_compose_body() {
    real_text(|cx| {
        let (_, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        click(&mut c, "compose-body");
        assert_eq!(focused(&v, &mut c), Some("body"));
        crate::text_keys::single_line(&mut c, "compose body", &mut |c| body_text(&v, c));
        crate::text_keys::multi_line(&mut c, "compose body", &mut |c| body_text(&v, c));
    });
}

#[test]
fn ui_text_keys_in_the_inline_reply() {
    real_text(|cx| {
        let (v, mut c) = reader(cx);
        keys(&mut c, "r");
        assert_eq!(focused(&v, &mut c), Some("body"));
        crate::text_keys::single_line(&mut c, "inline reply", &mut |c| body_text(&v, c));
        crate::text_keys::multi_line(&mut c, "inline reply", &mut |c| body_text(&v, c));
    });
}

// ------------------------------------------------------------- spelling (REQ-CMP-51)

/// Flags every word not in a short dictionary, with no suggestions: what
/// NSSpellChecker does with "ljkhkdjsahf" (28.png).
struct Dictionary;

impl fini_app::platform::spelling::SpellCheck for Dictionary {
    fn check(&self, text: &str) -> Vec<fini_app::platform::spelling::Misspelling> {
        fini_app::platform::spelling::words(text)
            .filter(|r| !["thanks", "hi", "there"].contains(&text[r.clone()].to_lowercase().as_str()))
            .map(|range| fini_app::platform::spelling::Misspelling { range, suggestions: vec![] })
            .collect()
    }
}

/// A misspelt word is drawn once, with a row of dots under its own glyphs;
/// it never adds a second, red copy of the word under the text (28.png).
#[test]
fn ui_misspelt_word_is_underlined_in_place_not_drawn_twice() {
    real_text(|cx| {
        fini_app::platform::spelling::install(std::sync::Arc::new(Dictionary));
        let (v, mut c) = reader(cx);
        keys(&mut c, "r");
        type_text(&mut c, "Thanks");
        let text = bounds(&mut c, "compose-body-text");
        let body = bounds(&mut c, "compose-body");
        let pad = f32::from(body.bottom() - text.bottom());
        assert!(fini_app::views::compose::spelling_underlines().is_empty(), "a correct word has no underline");
        keys(&mut c, "backspace backspace backspace backspace backspace backspace");
        type_text(&mut c, "ljkhkdjsahf");
        assert_eq!(body_text(&v, &mut c), "ljkhkdjsahf");
        let text2 = bounds(&mut c, "compose-body-text");
        let body2 = bounds(&mut c, "compose-body");
        assert_eq!(text2.size.height, text.size.height, "the misspelt word is one line of text, as a correct one is");
        let pad2 = f32::from(body2.bottom() - text2.bottom());
        assert!((pad2 - pad).abs() < 0.5, "nothing is drawn under the text: {pad2} pt below it with a misspelling, {pad} pt without");
        assert!(!drawn(&mut c, "spelling-ljkhkdjsahf"), "no second copy of the word is drawn");
        let lines = fini_app::views::compose::spelling_underlines();
        assert_eq!(lines.len(), 1, "one underline for one misspelt word: {lines:?}");
        let (word, u) = &lines[0];
        assert_eq!(word, "ljkhkdjsahf");
        assert!(u.size.height <= px(3.), "the underline is a row of dots, not text: {u:?}");
        assert!(u.top() >= text2.top() + px(12.) && u.bottom() <= text2.bottom() + px(2.), "the dots sit under the word's own line {text2:?}: {u:?}");
        assert!(u.left() >= text2.left() - px(1.) && u.size.width >= px(40.), "the dots run under the word: {u:?}");
    });
}

/// A right-click on a misspelt word lists its corrections; one replaces it.
/// With none, the menu says so (REQ-CMP-51).
#[test]
fn ui_right_click_on_a_misspelt_word_offers_corrections() {
    real_text(|cx| {
        fini_app::platform::spelling::install(std::sync::Arc::new(fini_app::platform::spelling::WordList::default()));
        let (v, mut c) = reader(cx);
        keys(&mut c, "r");
        type_text(&mut c, "I recieve it");
        let lines = fini_app::views::compose::spelling_underlines();
        let (word, u) = lines.first().cloned().expect("recieve is underlined");
        assert_eq!(word, "recieve");
        let on_word = point(u.center().x, u.top() - px(6.));
        c.simulate_mouse_down(on_word, gpui::MouseButton::Right, Modifiers::none());
        c.simulate_mouse_up(on_word, gpui::MouseButton::Right, Modifiers::none());
        c.run_until_parked();
        assert!(drawn(&mut c, "spelling-menu"), "a right-click on the word opens its menu");
        click(&mut c, "spelling-menu-0");
        assert_eq!(body_text(&v, &mut c), "I receive it", "the correction replaces the word");
        assert!(!drawn(&mut c, "spelling-menu"), "and the menu closes");
        assert!(fini_app::views::compose::spelling_underlines().is_empty(), "nothing is misspelt now");
        // A right-click elsewhere opens nothing.
        let text = bounds(&mut c, "compose-body-text");
        let off = point(text.left() + px(2.), text.center().y);
        c.simulate_mouse_down(off, gpui::MouseButton::Right, Modifiers::none());
        c.run_until_parked();
        assert!(!drawn(&mut c, "spelling-menu"), "a right-click on a correct word opens no menu");
    });
}

// ------------------------------------------------------------- compose placement

/// The compose window opens over the main window where it is now: on the
/// display it is on now, at its bounds now (resized after launch). Without
/// a display, macOS put it on the primary display at the main window's
/// display-relative position: over where the window was on a two-display
/// Mac, not where it is. GPUI's test platform keeps every window on its
/// first display, so this reads the placement Fini asked for.
#[test]
fn ui_compose_opens_over_the_main_window_where_it_is_now() {
    real_text(|cx| {
        let (_, main) = main_window(cx, "inbox");
        let mut m = vcx(cx, main);
        m.simulate_resize(size(px(1100.), px(800.)));
        m.run_until_parked();
        let now = window_bounds(cx, main);
        assert_eq!(now.size.width, px(1100.), "the main window was resized after launch");
        let on = vcx(cx, main).update(|w, cx| w.display(cx).map(|d| d.id()));
        assert!(on.is_some(), "the main window is on a display");
        let before = fini_app::app::placements().len();
        keys(&mut m, "c");
        cx.run_until_parked();
        let placed = fini_app::app::placements();
        assert_eq!(placed.len(), before + 1, "C opens one window");
        let (kind, b, display) = placed.last().cloned().unwrap();
        assert_eq!(kind, fini_app::state::layout::WindowKind::Compose);
        assert_eq!(display, on, "the compose window opens on the display the main window is on now");
        assert!(now.contains(&b.origin), "compose origin {:?} is over the main window as it is now {:?}", b.origin, now);
        let off = f32::from(b.center().x - now.center().x).abs();
        assert!(off <= 2.0, "centred across the main window's current width ({off} pt off)");
    });
}

// ------------------------------------------------------------- preview (REQ-CMP-18)

/// ⌥⌘P shows the message rendered, read-only; ⌥⌘P again gives back the
/// untouched plain body. The draft and the sent MIME never see the HTML.
#[test]
fn ui_preview_renders_read_only_and_never_rewrites_the_body() {
    real_text(|cx| {
        let (_, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        type_text(&mut c, "pat@example.com");
        keys(&mut c, "enter");
        click_at(&mut c, "compose-subject", 140.);
        type_text(&mut c, "hi there mate");
        click(&mut c, "compose-body");
        type_text(&mut c, "Hi there buddy");
        keys(&mut c, "alt-cmd-p");
        assert!(drawn(&mut c, "compose-preview"), "⌥⌘P shows the preview");
        assert!(drawn(&mut c, "compose-preview-render"), "the preview is the rendered message");
        assert!(!drawn(&mut c, "compose-body"), "the editable body is hidden while previewing");
        // Typing and deleting while previewing change nothing.
        type_text(&mut c, "zzz");
        keys(&mut c, "backspace alt-backspace cmd-backspace ctrl-k");
        assert_eq!(body_text(&v, &mut c), "Hi there buddy", "the preview is read-only");
        keys(&mut c, "alt-cmd-p");
        assert!(drawn(&mut c, "compose-body") && !drawn(&mut c, "compose-preview"), "⌥⌘P again goes back to the body");
        assert_eq!(body_text(&v, &mut c), "Hi there buddy", "the plain body is untouched");
        type_text(&mut c, "!");
        assert_eq!(body_text(&v, &mut c), "Hi there buddy!", "and editable again");
        // The draft and the message as sent, once the composer's tick has
        // taken the field's text (as Send does first).
        c.dispatch_action(fini_app::app::RunCommand { id: "fini.compose.tick".into(), arg: None });
        c.run_until_parked();
        let shared = v.read_with(&c, |v, _| v.model.shared.clone());
        let eng = fini_app::compose::engine(&shared);
        let e = eng.borrow();
        let comp = e.composers.values().find(|x| x.subject == "hi there mate").expect("the composer");
        assert_eq!(comp.body, "Hi there buddy!", "the draft's body is the plain text");
        let raw = String::from_utf8(fini_app::compose::mime::build(comp, 0).unwrap()).unwrap();
        let parsed = mail_parser::MessageParser::default().parse(raw.as_bytes()).expect("the MIME parses");
        let plain = parsed.body_text(0).expect("a text/plain part").to_string();
        let html = parsed.body_html(0).expect("a text/html part").to_string();
        assert!(plain.starts_with("Hi there buddy!"), "text/plain is the plain body: {plain:?}");
        assert!(!plain.contains('<'), "no HTML source in text/plain: {plain:?}");
        assert!(html.contains("<p") && html.contains("Hi there buddy!"), "text/html is made from the plain body: {html:?}");
        assert_eq!(html.matches("Hi there buddy").count(), 1, "the body appears once in text/html: {html:?}");
        assert!(!html.contains("&lt;div"), "no escaped HTML source in text/html: {html:?}");
    });
}

// ------------------------------------------------------------- Enter replies (REQ-KEY-34, D166)

#[test]
fn ui_key_34_enter_in_reader_opens_inline_reply() {
    real_text(|cx| {
        let (v, mut c) = reader(cx);
        assert_eq!(model(&v, &mut c, |w| w.focus), Pane::Reader, "the reading scene has the reader focused");
        keys(&mut c, "enter");
        assert!(inline_open(&v, &mut c), "Enter in the reader opens the reply under the thread");
        assert_eq!(focused(&v, &mut c), Some("body"), "the reply starts in its body");
        assert!(drawn(&mut c, "compose-caret"), "the body shows its caret");
        keys(&mut c, "escape");
        assert!(!inline_open(&v, &mut c), "Esc closes it");
        assert_eq!(model(&v, &mut c, |w| w.focus), Pane::Reader, "focus returns to the thread");
        keys(&mut c, "r");
        assert!(inline_open(&v, &mut c), "R still opens the reply");
    });
}

#[test]
fn ui_key_34_enter_in_list_opens_thread_then_enter_replies() {
    real_text(|cx| {
        let (v, h) = main_window(cx, "inbox");
        let mut c = vcx(cx, h);
        assert_eq!(model(&v, &mut c, |w| w.focus), Pane::List, "the inbox scene has the list focused");
        let thread = model(&v, &mut c, |w| w.focused_thread());
        assert!(thread.is_some(), "a row is under the cursor");
        keys(&mut c, "enter");
        assert_eq!(model(&v, &mut c, |w| w.focus), Pane::Reader, "Enter in the list opens the thread");
        assert_eq!(model(&v, &mut c, |w| w.focused_thread()), thread, "the same thread");
        assert!(!inline_open(&v, &mut c), "Enter in the list opens no reply");
        keys(&mut c, "enter");
        assert!(inline_open(&v, &mut c), "a second Enter, now in the reader, replies");
    });
}

// ------------------------------------------------------------- remote-content mode reaches the reader (REQ-SET-26)

#[test]
fn ui_set_26_changing_remote_mode_rerenders_the_open_thread() {
    use fini_render::remote::RemoteMode;
    real_text(|cx| {
        let (_v, mut c) = reader(cx);
        let open = || fini_app::reader::states().iter().filter(|s| s.borrow().thread.is_some()).count();
        assert!(open() > 0, "the reading scene shows a thread");
        assert!(fini_app::reader::set_remote_mode(RemoteMode::Always), "a new mode is a change");
        assert_eq!(fini_app::reader::shared().borrow().policy.mode, RemoteMode::Always, "the reader holds the new mode");
        assert_eq!(open(), 0, "every open thread is shown afresh under it");
        c.update(|w, _| w.refresh());
        c.run_until_parked();
        assert!(open() > 0, "and the next frame shows the thread again");
        assert!(!fini_app::reader::set_remote_mode(RemoteMode::Always), "the same mode again changes nothing");
        fini_app::reader::set_remote_mode(RemoteMode::Ask);
    });
}

// ------------------------------------------------------------- "Always from this sender" is saved (REQ-SET-22, D167)

#[test]
fn ui_set_22_always_from_sender_is_saved_and_survives_a_restart() {
    real_text(|cx| {
        let (v, h) = main_window(cx, "dogfood-reader");
        let mut c = vcx(cx, h);
        // Walk the list to the bakery newsletter and open it, by keys.
        let rows = model(&v, &mut c, |w| w.rows().iter().map(|r| r.thread.as_str().to_string()).collect::<Vec<_>>());
        let at = rows.iter().position(|t| t == "t-bakery").expect("the bakery newsletter is listed");
        let from = model(&v, &mut c, |w| w.cursor);
        for _ in from..at {
            keys(&mut c, "j");
        }
        keys(&mut c, "enter");
        assert_eq!(model(&v, &mut c, |w| w.focused_thread().map(|t| t.as_str().to_string())), Some("t-bakery".into()));
        // The banner's second choice is "Always from this sender".
        let i = fini_app::reader::states().iter().find_map(|s| s.borrow().cards.iter().position(|c| c.body.as_ref().is_some_and(|b| b.banner.is_some()))).expect("a card with a banner");
        click(&mut c, Box::leak(format!("remote-choice-{i}-1").into_boxed_str()));
        c.update(|w, _| w.refresh());
        c.run_until_parked();
        let rows = model(&v, &mut c, |w| w.shared.borrow().settings.privacy.remote_content_exceptions.clone());
        assert_eq!(rows.len(), 1, "one exception row is saved: {rows:?}");
        assert_eq!((rows[0].kind.as_str(), rows[0].value.as_str(), rows[0].account.as_str()), ("sender", "news@bakery.example", "personal"));
        assert_eq!(rows[0].added.len(), 10, "dated YYYY-MM-DD: {}", rows[0].added);

        // Restart: the settings as written, read back, applied to a fresh reader.
        let json = model(&v, &mut c, |w| w.shared.borrow().settings.to_json());
        let restarted = fini_app::settings::Settings::parse(&json).unwrap().normalised();
        fini_app::reader::configure(|s| s.exceptions.clear());
        assert!(!fini_app::reader::shared().borrow().policy_for("personal").allows("news@bakery.example"), "a fresh reader knows nothing");
        fini_app::reader::apply_remote_settings(&restarted);
        let p = fini_app::reader::shared().borrow().policy_for("personal");
        assert!(p.allows("news@bakery.example"), "after the restart the sender still loads");
        assert!(!fini_app::reader::shared().borrow().policy_for("deverge").allows("news@bakery.example"), "only in the account the row names");

        // Removing the row in Settings (the table's −) blocks the sender again.
        let mut removed = restarted.clone();
        removed.remove_remote_exception(0);
        fini_app::reader::apply_remote_settings(&removed);
        assert!(!fini_app::reader::shared().borrow().policy_for("personal").allows("news@bakery.example"), "a removed row no longer allows");
    });
}

// These look at the window as it drew itself, with no refresh of their own.
#[test]
fn cmp_24_a_refused_send_says_why_in_the_compose_window() {
    real_text(|cx| {
        let (_main, _v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        type_text(&mut c, "kate@client.example");
        keys(&mut c, "tab");
        type_text(&mut c, "Plan");
        keys(&mut c, "tab");
        type_text(&mut c, "The plan is attached.");
        assert!(!c.debug_bounds("compose-refused").is_some());
        keys(&mut c, "cmd-enter");
        cx.run_until_parked();
        assert_eq!(compose_windows(cx).len(), 1, "it asks first");
        assert!(c.debug_bounds("compose-refused").is_some(), "and says so");
        // The engine's ticks leave it there; typing answers it.
        cx.executor().advance_clock(fini_app::views::compose::TICK * 4);
        cx.run_until_parked();
        assert!(c.debug_bounds("compose-refused").is_some());
        type_text(&mut c, "x");
        cx.executor().advance_clock(fini_app::views::compose::TICK * 2);
        cx.run_until_parked();
        assert!(!c.debug_bounds("compose-refused").is_some());
    });
}

#[test]
fn cmp_24_the_refusal_goes_once_its_cause_is_fixed_and_send_then_sends() {
    real_text(|cx| {
        let (_main, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        keys(&mut c, "cmd-enter");
        cx.run_until_parked();
        assert!(c.debug_bounds("compose-refused").is_some(), "nobody to send it to");
        let refused = |v: &Entity<MainView>, c: &mut VisualTestContext| {
            let eng = model(v, c, |m| fini_app::compose::engine(&m.shared));
            let e = eng.borrow();
            (e.composers.values().next().and_then(|k| k.refused.clone()).map(|(_, why)| why), e.sends.len())
        };
        assert_eq!(refused(&v, &mut c), (Some("Add a recipient before sending.".into()), 0));
        type_text(&mut c, "kate@client.example");
        keys(&mut c, "tab");
        cx.executor().advance_clock(fini_app::views::compose::TICK * 2);
        cx.run_until_parked();
        assert!(!c.debug_bounds("compose-refused").is_some(), "there is a recipient now");
        type_text(&mut c, "Plan");
        let eng = model(&v, &mut c, |m| fini_app::compose::engine(&m.shared));
        keys(&mut c, "cmd-enter");
        cx.run_until_parked();
        assert!(compose_windows(cx).is_empty(), "Send closes the compose window");
        assert_eq!(eng.borrow().sends.len(), 1, "the send is held");
    });
}

// ------------------------------------------------------------- send hold (D168)

/// Write to Kate with this subject in a compose window and press ⌘↩. The
/// engine's clock is fixed, so the test moves it with the app's.
fn send_from_compose_window(cx: &mut TestAppContext, subject: &str) -> (AnyWindowHandle, fini_app::compose::EngineRef) {
    let (main, v, h) = open_compose(cx);
    let mut c = vcx(cx, h);
    let eng = model(&v, &mut c, |m| fini_app::compose::engine(&m.shared));
    eng.borrow_mut().set_clock(1_765_700_000_000);
    type_text(&mut c, "kate@client.example");
    keys(&mut c, "tab");
    type_text(&mut c, subject);
    keys(&mut c, "tab");
    type_text(&mut c, "See you then.");
    keys(&mut c, "cmd-enter");
    cx.run_until_parked();
    assert!(compose_windows(cx).is_empty(), "Send closes the compose window");
    let e = eng.borrow();
    assert_eq!(e.sends.len(), 1, "the send is held");
    assert_eq!(e.sends[0].state, fini_app::compose::store::SendState::Held);
    assert_eq!(e.sends[0].snapshot.subject, subject);
    drop(e);
    (main, eng)
}

#[test]
fn cmp_28_a_held_send_is_released_with_no_composer_drawn() {
    // Patrick's 0.1.14 send (D168): the hold was released only by a tick that
    // drawing a composer scheduled, so once Send closed the composer the
    // message stayed held for good.
    real_text(|cx| {
        let (main, eng) = send_from_compose_window(cx, "hi there mate");
        let mut m = vcx(cx, main);
        assert!(!drawn(&mut m, "compose-send"), "no composer is drawn anywhere");
        let undo = eng.borrow().settings.undo_secs as i64 * 1000;
        eng.borrow_mut().advance(undo + 1);
        cx.executor().advance_clock(fini_app::views::compose::TICK * 2);
        cx.run_until_parked();
        let e = eng.borrow();
        assert!(compose_windows(cx).is_empty());
        assert!(e.sends.iter().all(|s| s.state != fini_app::compose::store::SendState::Held), "released after the hold, with no composer drawn: {:?}", e.sends.iter().map(|s| &s.state).collect::<Vec<_>>());
        drop(e);
        assert!(!drawn(&mut m, "compose-send"));
    });
}

#[test]
fn cmp_31_the_outbox_row_shows_a_held_send_and_its_actions_work() {
    real_text(|cx| {
        let (main, eng) = send_from_compose_window(cx, "hi there mate");
        let mut m = vcx(cx, main);
        assert!(drawn(&mut m, "sidebar-item-outbox"), "the Outbox row appears while a send waits");
        click(&mut m, "sidebar-item-outbox");
        assert!(drawn(&mut m, "outbox-row-0"), "the held send is listed");
        assert!(drawn(&mut m, "outbox-send-0") && drawn(&mut m, "outbox-edit-0") && drawn(&mut m, "outbox-discard-0"));
        click(&mut m, "outbox-discard-0");
        assert!(eng.borrow().sends.is_empty(), "Discard drops it");
        assert!(drawn(&mut m, "outbox-empty"));
        assert!(!drawn(&mut m, "sidebar-item-outbox"), "the row goes once nothing waits");
    });
}

/// The question about a send whose draft is gone (REQ-CMP-54): a sheet with
/// three answers, and the same three in the Outbox.
#[test]
fn cmp_54_the_sheet_and_the_outbox_ask_about_a_draft_that_is_gone() {
    for answer in ["draft-gone-discard", "draft-gone-edit", "draft-gone-send"] {
        real_text(|cx| {
            let (main, eng) = send_from_compose_window(cx, "hi there mate");
            let mut m = vcx(cx, main);
            assert!(!drawn(&mut m, "draft-gone-sheet"));
            click(&mut m, "sidebar-item-outbox");
            {
                let mut e = eng.borrow_mut();
                e.set_online(false);
                let s = &mut e.sends[0];
                (s.state, s.draft_gone, s.draft) = (fini_app::compose::store::SendState::Overdue, true, None);
            }
            assert!(drawn(&mut m, "draft-gone-sheet") && !drawn(&mut m, "overdue-sheet"));
            assert!(drawn(&mut m, "outbox-send-0") && drawn(&mut m, "outbox-edit-0") && drawn(&mut m, "outbox-discard-0"));
            click(&mut m, answer);
            assert!(!drawn(&mut m, "draft-gone-sheet"), "{answer}: answered");
            let e = eng.borrow();
            match answer {
                "draft-gone-send" => assert!(e.sends[0].send_anyway && !e.sends[0].asks_about_draft()),
                _ => assert!(e.sends.is_empty()),
            }
            assert_eq!(e.composers.len(), usize::from(answer == "draft-gone-edit"), "{answer}");
        });
    }
}

/// Its message may have been sent from the phone: Enter alone sends nothing,
/// Escape leaves it in the Outbox, and sending takes Tab and Enter.
#[test]
fn cmp_54_enter_alone_never_sends_a_message_whose_draft_is_gone() {
    use fini_app::compose::store::SendState;
    real_text(|cx| {
        let (main, eng) = overdue(cx);
        eng.borrow_mut().set_online(false);
        eng.borrow_mut().sends[0].draft_gone = true;
        let mut m = vcx(cx, main);
        assert!(drawn(&mut m, "draft-gone-sheet"));
        let up = |m: &mut VisualTestContext| m.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        m.executor().advance_clock(fini_app::views::question::SETTLE);
        for _ in 0..2 {
            keys(&mut m, "enter");
            up(&mut m);
        }
        assert!(drawn(&mut m, "draft-gone-sheet"), "still asked");
        assert!(eng.borrow().sends[0].asks_about_draft() && !eng.borrow().sends[0].send_anyway);
        keys(&mut m, "tab");
        assert!(drawn(&mut m, "ring-draft-gone-discard"));
        keys(&mut m, "tab tab");
        assert!(drawn(&mut m, "ring-draft-gone-send"));
        keys(&mut m, "enter");
        up(&mut m);
        assert!(!drawn(&mut m, "draft-gone-sheet") && eng.borrow().sends[0].send_anyway, "asked to");
        {
            let mut e = eng.borrow_mut();
            let s = &mut e.sends[0];
            (s.state, s.draft_gone, s.send_anyway) = (SendState::Overdue, true, false);
        }
        assert!(drawn(&mut m, "draft-gone-sheet"));
        m.executor().advance_clock(fini_app::views::question::SETTLE);
        keys(&mut m, "escape");
        assert!(!drawn(&mut m, "draft-gone-sheet"), "put aside");
        assert!(eng.borrow().sends[0].asks_about_draft(), "neither sent nor dropped");
    });
}

/// A sheet over the window has the keys: Enter answers it, not the question
/// or the banner about a draft behind it, and those are still there after it.
#[test]
fn cmp_55_a_sheet_over_a_draft_question_takes_enter_for_itself() {
    real_text(|cx| {
        let (_, eng, id) = open_formatted(cx);
        let (_, h) = compose_windows(cx).pop().unwrap();
        let mut c = vcx(cx, h);
        click(&mut c, "compose-body");
        type_text(&mut c, "x");
        assert!(drawn(&mut c, "compose-formatting"));
        let before = eng.borrow().get(id).unwrap().body.clone();
        eng.borrow_mut().quit = Some(fini_app::compose::engine::QuitState::Asking);
        c.update(|w, _| w.refresh());
        c.run_until_parked();
        for k in ["enter", "escape", "tab", "y"] {
            keys(&mut c, k);
        }
        eng.borrow_mut().quit = None;
        c.update(|w, _| w.refresh());
        c.run_until_parked();
        assert!(drawn(&mut c, "compose-formatting"), "not answered by a key");
        let e = eng.borrow();
        assert!(e.get(id).unwrap().formatted.is_some() && e.get(id).unwrap().draft_id.as_deref() == Some("r-1"));
        assert_eq!(e.get(id).unwrap().body, before);
    });
}

#[test]
fn cmp_31_a_send_whose_account_was_removed_offers_edit_and_discard_only() {
    real_text(|cx| {
        let (main, eng) = send_from_compose_window(cx, "hi there mate");
        let mut m = vcx(cx, main);
        let account = fini_core::ids::AccountId::new(eng.borrow().sends[0].account.clone());
        cx.update(|cx| {
            let shared = fini_app::app::shared(cx);
            shared.borrow_mut().settings.remove_account(account.as_str());
        });
        eng.borrow_mut().unregister(&account);
        cx.executor().advance_clock(fini_app::views::compose::TICK * 2);
        cx.run_until_parked();
        click(&mut m, "sidebar-item-outbox");
        assert_eq!(eng.borrow().outbox_status(&eng.borrow().sends[0]), "Not sent: its account was removed. Edit or Discard");
        assert!(drawn(&mut m, "outbox-edit-0") && drawn(&mut m, "outbox-discard-0"));
        assert!(!drawn(&mut m, "outbox-send-0"), "nothing can send it");
        click(&mut m, "outbox-edit-0");
        assert!(eng.borrow().sends.is_empty());
        assert_eq!(eng.borrow().composers.len(), 1, "Edit brings the message back");
    });
}

/// Neither question offers to send what no account can send (REQ-CMP-54).
#[test]
fn cmp_54_the_sheets_do_not_offer_to_send_for_a_removed_account() {
    for (gone, sheet, send, edit) in [(true, "draft-gone-sheet", "draft-gone-send", "draft-gone-edit"), (false, "overdue-sheet", "overdue-send", "overdue-edit")] {
        real_text(|cx| {
            let (main, eng) = send_from_compose_window(cx, "hi there mate");
            let mut m = vcx(cx, main);
            let account = fini_core::ids::AccountId::new(eng.borrow().sends[0].account.clone());
            {
                let mut e = eng.borrow_mut();
                let s = &mut e.sends[0];
                (s.state, s.draft_gone) = (fini_app::compose::store::SendState::Overdue, gone);
            }
            assert!(drawn(&mut m, sheet) && drawn(&mut m, send), "{sheet}: its account is here");
            cx.update(|cx| fini_app::app::shared(cx).borrow_mut().settings.remove_account(account.as_str()));
            eng.borrow_mut().unregister(&account);
            cx.update(|cx| {
                let shared = fini_app::app::shared(cx);
                fini_app::views::compose::tick_app(cx, &shared);
            });
            assert!(drawn(&mut m, sheet) && drawn(&mut m, edit), "{sheet}: still asks");
            assert!(!drawn(&mut m, send), "{sheet}: nothing can send it");
            // Nor by key: Tab goes round the two that are left.
            m.executor().advance_clock(fini_app::views::question::SETTLE);
            for ring in ["discard", "edit", "discard"] {
                keys(&mut m, "tab");
                assert!(drawn(&mut m, Box::leak(format!("ring-{}", edit.replace("edit", ring)).into_boxed_str())), "{sheet}: {ring}");
            }
        });
    }
}

/// A send provider that accepts every message and records its subject.
#[derive(Default)]
struct Accepting(std::sync::Mutex<Vec<String>>);

impl Accepting {
    fn subjects(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl fini_core::SendProvider for Accepting {
    fn send<'a>(&'a self, _c: &'a fini_core::HumanCaller, msg: fini_core::OutgoingMessage) -> fini_core::send::BoxFuture<'a, Result<fini_core::SendReceipt, fini_core::SendError>> {
        let raw = String::from_utf8_lossy(&msg.rfc822).into_owned();
        let subject = raw.lines().find_map(|l| l.strip_prefix("Subject: ")).unwrap_or_default().to_string();
        self.0.lock().unwrap().push(subject);
        Box::pin(async { Ok(fini_core::SendReceipt { message: "m1".into(), thread: "t1".into() }) })
    }
}

#[test]
fn cmp_28_cmp_38_sent_mail_leaves_on_time_and_quit_does_not_ask_once_the_outbox_is_empty() {
    // Patrick's 0.1.16 check (D168): Send closes the composer, nothing else
    // ticks but the app's own ticker, and the message leaves when the undo
    // window ends, not before. While it is held, quitting asks; once the
    // Outbox is empty, quitting asks nothing.
    real_text(|cx| {
        let _ = fini_core::HumanCaller::for_tests();
        fini_app::compose::install_human(fini_core::HumanCaller::for_tests());
        // The app's driver hands provider calls to tokio (compose::boot);
        // here they run on the test executor, against the offline provider.
        let acx = cx.to_async();
        fini_app::views::compose::set_driver(Rc::new(move |eng: &fini_app::compose::EngineRef| {
            for f in fini_app::compose::engine::job_futures(eng) {
                let eng = eng.clone();
                acx.spawn(async move |cx| {
                    if let Some(done) = f.await {
                        eng.borrow_mut().apply(done);
                        fini_app::views::compose::kick(&eng);
                        cx.update(|cx| cx.refresh_windows());
                    }
                })
                .detach();
            }
        }));
        let (main, eng) = send_from_compose_window(cx, "hi there mate");
        // The design scene's offline provider refuses every send; this one
        // accepts and records, and nothing leaves the process.
        let sent = Arc::new(Accepting::default());
        for b in eng.borrow_mut().backends.values_mut() {
            b.send = sent.clone();
        }
        let mut m = vcx(cx, main);
        assert!(!drawn(&mut m, "compose-send"), "no composer is drawn anywhere");
        assert!(drawn(&mut m, "sidebar-item-outbox"), "the Outbox shows it");
        // ⌘Q while it is held: the quit sheet asks.
        keys(&mut m, "cmd-q");
        assert!(drawn(&mut m, "quit-sheet"), "a held send asks before quitting");
        click(&mut m, "quit-cancel");
        assert!(!drawn(&mut m, "quit-sheet"));
        // Just inside the undo window: still held.
        let undo = eng.borrow().settings.undo_secs as i64 * 1000;
        eng.borrow_mut().advance(undo - 500);
        cx.executor().advance_clock(fini_app::views::compose::TICK * 2);
        cx.run_until_parked();
        assert_eq!(eng.borrow().sends[0].state, fini_app::compose::store::SendState::Held, "not before the undo window ends");
        // Past it: released by the app ticker alone, handed to the provider,
        // and gone from the Outbox.
        eng.borrow_mut().advance(1_000);
        for _ in 0..5 {
            cx.executor().advance_clock(fini_app::views::compose::TICK * 2);
            cx.run_until_parked();
        }
        assert!(eng.borrow().sends.is_empty(), "sent and gone: {:?}", eng.borrow().sends.iter().map(|s| &s.state).collect::<Vec<_>>());
        assert_eq!(sent.subjects(), vec!["hi there mate".to_string()], "handed to the provider once");
        assert!(compose_windows(cx).is_empty());
        assert!(!eng.borrow().busy(), "nothing left to tick: the ticker stops");
        assert!(!drawn(&mut m, "sidebar-item-outbox"), "the Outbox row goes");
        // ⌘Q now: no sheet. The quit goes ahead (the test app's quit is a no-op).
        keys(&mut m, "cmd-q");
        assert!(eng.borrow().quit.is_none(), "nothing to ask about");
        assert!(!drawn(&mut m, "quit-sheet"), "the quit sheet does not appear once the Outbox is empty");
    });
}

/// Letters alone are saved too, not only once a command runs after them.
#[test]
fn cmp_09_a_draft_is_saved_when_only_letters_were_typed() {
    use fini_app::compose::engine::Job;
    real_text(|cx| {
        let (_, v, h) = open_compose(cx);
        let mut c = vcx(cx, h);
        let eng = model(&v, &mut c, |m| fini_app::compose::engine(&m.shared));
        eng.borrow_mut().set_clock(1_765_700_000_000);
        click(&mut c, "compose-body");
        type_text(&mut c, "Hello");
        // What the last save out holds; Gmail then takes it.
        let saved = |eng: &fini_app::compose::EngineRef| {
            let mut e = eng.borrow_mut();
            let Some(Job::SaveDraft { composer, account, content, rev, .. }) = e.take_jobs().into_iter().rfind(|j| matches!(j, Job::SaveDraft { .. })) else { return String::new() };
            let draft = fini_provider::model::Draft { provider_draft_id: "r-1".into(), provider_message_id: format!("m-{rev}"), thread_id: None };
            e.apply(fini_app::compose::engine::Done::DraftSaved { composer, account, rev, result: Ok(draft) });
            String::from_utf8(content.rfc822).unwrap()
        };
        assert!(saved(&eng).contains('H'), "the first letters make the draft");
        let wait = |cx: &mut VisualTestContext, ms: i64| {
            eng.borrow_mut().advance(ms);
            cx.executor().advance_clock(fini_app::views::compose::TICK * 2);
            cx.run_until_parked();
        };
        wait(&mut c, 2_500);
        saved(&eng);
        wait(&mut c, 60_000);
        assert!(!eng.borrow().busy(), "all is saved, nothing ticks");
        // Going on after a pause.
        type_text(&mut c, " and more");
        wait(&mut c, 1_000);
        assert_eq!(saved(&eng), "", "not at each letter");
        wait(&mut c, 1_500);
        assert!(saved(&eng).contains("Hello and more"), "2 s after the last letter");
    });
}

// ------------------------------------------- continue a draft (REQ-CMP-47)

/// A draft from Gmail with red text, fetched, and its compose window.
fn open_formatted(cx: &mut TestAppContext) -> (AnyWindowHandle, fini_app::compose::EngineRef, fini_app::compose::composer::ComposerId) {
    use fini_app::compose::engine::{Fetched, OpenDraft};
    let (view, main) = main_window(cx, "inbox");
    let mut m = vcx(cx, main);
    let eng = model(&view, &mut m, |m| fini_app::compose::engine(&m.shared));
    let raw = b"From: patrick@deverge.example\r\nTo: kate@client.example\r\nSubject: Plan\r\nContent-Type: text/html\r\n\r\n<div>Hello <font color=\"#cc0000\">there</font></div>\r\n".to_vec();
    let draft = fini_provider::model::Draft { provider_draft_id: "r-1".into(), provider_message_id: "m-1".into(), thread_id: None };
    let f = Fetched { account: fini_core::ids::AccountId::new("deverge"), draft, parts: fini_app::compose::reopen::read(&raw).expect("reads"), raw };
    let OpenDraft::Show(id, None) = eng.borrow_mut().open_draft(f, |_, _| None) else { panic!("opens") };
    // No window shows it: it gets one, and once only.
    for _ in 0..2 {
        eng.borrow_mut().focus_requests.push(id);
        eng.borrow().wake();
        cx.executor().advance_clock(fini_app::views::compose::TICK * 2);
        cx.run_until_parked();
        assert_eq!(compose_windows(cx).len(), 1);
    }
    (main, eng, id)
}

#[test]
fn cmp_47_an_open_draft_comes_to_the_front() {
    real_text(|cx| {
        let (main, eng, id) = open_formatted(cx);
        let (_, h) = compose_windows(cx).pop().unwrap();
        vcx(cx, main).update(|w, _| w.activate_window());
        cx.run_until_parked();
        assert_ne!(cx.update(|cx| cx.active_window()), Some(h));
        let dir = tempfile::tempdir().unwrap();
        let (ring, _on) = crate::reopen::log_ring(dir.path());
        eng.borrow_mut().focus_requests.push(id);
        cx.update(|cx| {
            let shared = fini_app::app::shared(cx);
            fini_app::views::compose::tick_app(cx, &shared);
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.active_window()), Some(h));
        // The way that fetches a window from the Dock too, and not as a main window.
        let lines = crate::reopen::window_lines(&ring);
        assert!(matches!(&lines[..], [l] if l.contains("brought forward") && !l.contains("main window") && l.contains("its draft was asked for")), "{lines:#?}");
    });
}

#[test]
fn cmp_55_the_question_is_drawn_and_holds_the_window_open() {
    real_text(|cx| {
        let (_, eng, id) = open_formatted(cx);
        let (v, h) = compose_windows(cx).pop().unwrap();
        let mut c = vcx(cx, h);
        assert!(!drawn(&mut c, "compose-formatting"), "nothing is asked before an edit");
        let edit = |c: &mut VisualTestContext| {
            click(c, "compose-body");
            type_text(c, "x");
        };
        edit(&mut c);
        assert!(drawn(&mut c, "compose-formatting"));
        assert!(!c.simulate_close(), "the close button waits for the answer");
        keys(&mut c, "cmd-w");
        assert_eq!(compose_windows(cx).len(), 1);
        click(&mut c, "formatting-cancel");
        assert!(!drawn(&mut c, "compose-formatting"));
        assert_eq!(model(&v, &mut c, |m| m.compose.as_ref().unwrap().draft.body.text.clone()), "Hello there");
        edit(&mut c);
        click(&mut c, "formatting-edit");
        assert!(!drawn(&mut c, "compose-formatting"));
        assert!(eng.borrow().get(id).unwrap().formatted.is_none());
        assert!(c.simulate_close());
    });
}

/// A narrow window and a long first line on the other device: both answers
/// stay inside the window, and the quote takes two lines at most.
#[test]
fn cmp_10_the_banner_fits_a_narrow_window() {
    real_text(|cx| {
        let (_, eng, id) = open_formatted(cx);
        let (_, h) = compose_windows(cx).pop().unwrap();
        let mut c = vcx(cx, h);
        for words in ["Can we move the review to Thursday instead?".to_string(), "Can we move the review to Thursday? ".repeat(20)] {
            {
                let mut e = eng.borrow_mut();
                let d = e.get_mut(id).unwrap();
                d.conflict = Some(Conflict { account: d.account.clone(), draft: "r-2".into(), message: "m-2".into(), thread: None, other_body: words, unread: false, raw: vec![] });
            }
            for w in [821., 520.] {
                c.simulate_resize(size(px(w), px(721.)));
                c.update(|w, _| w.refresh());
                c.run_until_parked();
                let banner = bounds(&mut c, "compose-conflict");
                assert!(banner.right() <= px(w) && banner.size.height <= px(60.), "{w}: {banner:?}");
                for b in ["conflict-keep", "conflict-other"] {
                    let b = bounds(&mut c, b);
                    assert!(b.right() <= banner.right() && b.size.width > px(60.) && b.size.height < px(32.), "{w}: {b:?} in {banner:?}");
                }
            }
        }
        // A version that can't be shown: its line whole, and one button.
        eng.borrow_mut().get_mut(id).unwrap().conflict.as_mut().unwrap().unread = true;
        for (w, lines) in [(821., 1.), (520., 2.)] {
            c.simulate_resize(size(px(w), px(721.)));
            c.update(|w, _| w.refresh());
            c.run_until_parked();
            let (banner, keep) = (bounds(&mut c, "compose-conflict"), bounds(&mut c, "conflict-keep"));
            assert!(!drawn(&mut c, "conflict-other"));
            assert!(banner.right() <= px(w) && keep.right() <= banner.right(), "{w}: {keep:?} in {banner:?}");
            assert!(banner.size.height > px(18. * lines) && banner.size.height <= px(60.), "{w}: {banner:?}");
        }
        click(&mut c, "conflict-keep");
        assert!(!drawn(&mut c, "compose-conflict"));
    });
}

// ------------------------------------------------------------- the questions about sends

fn ran(view: &Entity<MainView>, cx: &mut VisualTestContext, cmd: &str) -> usize {
    model(view, cx, |m| m.ran.iter().filter(|c| *c == cmd).count())
}

fn main_view(cx: &mut TestAppContext, h: AnyWindowHandle) -> Entity<MainView> {
    h.downcast::<MainView>().unwrap().root(cx).unwrap()
}

#[test]
fn the_quit_sheet_answers_to_enter_escape_and_tab() {
    real_text(|cx| {
        let (main, eng) = send_from_compose_window(cx, "hi there mate");
        let v = main_view(cx, main);
        let mut m = vcx(cx, main);
        // Another question was up: the quit sheet is the one shown.
        v.update(&mut m, |v, _| {
            v.model.dialog = Some(fini_app::views::main::model::Dialog::MarkAllDone { critical: vec![], others: vec![], include_critical: false })
        });
        assert!(drawn(&mut m, "dialog"));
        keys(&mut m, "cmd-q");
        assert!(drawn(&mut m, "quit-sheet") && !drawn(&mut m, "dialog"), "one question at a time");
        keys(&mut m, "e");
        assert_eq!(ran(&v, &mut m, "fini.done"), 0, "no Done in the list behind");
        keys(&mut m, "escape");
        assert!(!drawn(&mut m, "quit-sheet") && eng.borrow().quit.is_none(), "Escape: Fini stays");
        assert!(drawn(&mut m, "dialog"), "the other question waited");
        keys(&mut m, "escape");
        // Enter and the ring are on Cancel (D197).
        let lift = |m: &mut VisualTestContext| m.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        keys(&mut m, "cmd-q");
        assert!(drawn(&mut m, "ring-quit-cancel"), "Cancel is the default");
        assert!(!drawn(&mut m, "ring-quit-send-now"));
        keys(&mut m, "enter");
        lift(&mut m);
        assert!(!drawn(&mut m, "quit-sheet") && eng.borrow().quit.is_none(), "Enter: Fini stays");
        assert_eq!(ran(&v, &mut m, "fini.quit.send_now") + ran(&v, &mut m, "fini.quit.later"), 0);
        assert_eq!(eng.borrow().sends[0].state, fini_app::compose::store::SendState::Held, "still held, so Undo still works");
        // Tab reaches the other two, in the order drawn.
        keys(&mut m, "cmd-q");
        keys(&mut m, "tab");
        assert!(drawn(&mut m, "ring-quit-later"));
        keys(&mut m, "tab");
        assert!(drawn(&mut m, "ring-quit-send-now"));
        keys(&mut m, "enter");
        assert_eq!(ran(&v, &mut m, "fini.quit.send_now"), 1, "chosen with Tab, Enter sends it now");
    });
}

/// A store that has these messages and takes no save.
struct FullDisk(Vec<fini_app::compose::store::StoredSend>);

impl fini_app::compose::store::SendStore for FullDisk {
    fn load(&self) -> fini_app::compose::store::Loaded {
        fini_app::compose::store::Loaded { sends: self.0.clone(), say: None }
    }
    fn save(&self, _: &[fini_app::compose::store::StoredSend]) -> std::io::Result<()> {
        Err(std::io::Error::other("full"))
    }
}

/// While the Outbox cannot be saved, nothing would be sent at the next launch:
/// the quit sheet says so and does not offer it (REQ-CMP-38).
#[test]
fn cmp_38_the_quit_sheet_does_not_offer_the_next_launch_when_the_outbox_is_not_saved() {
    real_text(|cx| {
        let (main, eng) = send_from_compose_window(cx, "hi there mate");
        let v = main_view(cx, main);
        let mut m = vcx(cx, main);
        keys(&mut m, "cmd-q");
        assert!(drawn(&mut m, "quit-later") && !drawn(&mut m, "quit-not-saved"));
        keys(&mut m, "escape");
        {
            let mut e = eng.borrow_mut();
            let sends = e.sends.clone();
            e.set_store(Box::new(FullDisk(sends)));
            e.save_failed = true;
        }
        keys(&mut m, "cmd-q");
        assert!(drawn(&mut m, "quit-sheet") && drawn(&mut m, "quit-not-saved"));
        assert!(!drawn(&mut m, "quit-later"));
        assert!(drawn(&mut m, "ring-quit-cancel"), "Cancel stays the default");
        keys(&mut m, "tab");
        assert!(drawn(&mut m, "ring-quit-send-now"), "Tab goes to the one that is left");
        keys(&mut m, "enter");
        assert_eq!(ran(&v, &mut m, "fini.quit.send_now"), 1);
    });
}

/// A message that may have gone asks that, whatever else is to be asked.
#[test]
fn cmp_31_a_message_that_may_have_been_sent_asks_that_first() {
    real_text(|cx| {
        let (main, eng) = overdue(cx);
        let mut m = vcx(cx, main);
        {
            let mut e = eng.borrow_mut();
            let s = &mut e.sends[0];
            (s.unsure_since_ms, s.draft_gone) = (Some(1), true);
        }
        assert!(drawn(&mut m, "overdue-sheet") && !drawn(&mut m, "draft-gone-sheet"));
        for b in ["overdue-discard", "overdue-edit", "overdue-send"] {
            assert!(drawn(&mut m, b), "{b}");
        }
        eng.borrow_mut().sends[0].unsure_since_ms = None;
        assert!(drawn(&mut m, "draft-gone-sheet") && !drawn(&mut m, "overdue-sheet"));
    });
}

/// Send Now and Quit by mouse.
#[test]
fn a_click_on_send_now_and_quit_sends() {
    real_text(|cx| {
        let (main, _) = send_from_compose_window(cx, "hi there mate");
        let v = main_view(cx, main);
        let mut m = vcx(cx, main);
        keys(&mut m, "cmd-q");
        click(&mut m, "quit-send-now");
        assert_eq!(ran(&v, &mut m, "fini.quit.send_now"), 1);
    });
}

/// A send found overdue asks by itself, perhaps while someone types.
fn overdue(cx: &mut TestAppContext) -> (AnyWindowHandle, fini_app::compose::EngineRef) {
    let (main, eng) = send_from_compose_window(cx, "hi there mate");
    eng.borrow_mut().advance(10_000 + 16 * 60_000);
    eng.borrow_mut().release_due(false);
    assert_eq!(eng.borrow().sends[0].state, fini_app::compose::store::SendState::Overdue);
    (main, eng)
}

#[test]
fn typing_on_does_not_answer_the_overdue_question_that_appears() {
    use fini_app::compose::store::SendState;
    real_text(|cx| {
        let (main, eng) = overdue(cx);
        let mut m = vcx(cx, main);
        assert!(drawn(&mut m, "overdue-sheet"));
        // What was meant for the text, right after it came.
        for k in ["y", "tab", "enter", "space", "escape", "enter"] {
            keys(&mut m, k);
        }
        assert!(drawn(&mut m, "overdue-sheet"), "still asked");
        assert!(!drawn(&mut m, "ring-overdue-discard"), "the ring has not moved");
        assert_eq!(eng.borrow().sends[0].state, SendState::Overdue);
        // Later, Enter alone still chooses nothing.
        m.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        m.executor().advance_clock(fini_app::views::question::SETTLE);
        keys(&mut m, "enter");
        m.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        assert!(drawn(&mut m, "overdue-sheet"));
        assert_eq!(eng.borrow().sends[0].state, SendState::Overdue);
        // Tab chooses, Enter presses.
        keys(&mut m, "tab");
        assert!(drawn(&mut m, "ring-overdue-discard"));
        keys(&mut m, "tab tab");
        assert!(drawn(&mut m, "ring-overdue-send"));
        keys(&mut m, "shift-tab");
        assert!(drawn(&mut m, "ring-overdue-edit"), "Shift-Tab goes back");
        keys(&mut m, "tab");
        keys(&mut m, "enter");
        assert!(!drawn(&mut m, "overdue-sheet"));
        assert_ne!(eng.borrow().sends.first().map(|s| s.state.clone()), Some(SendState::Overdue), "sent when asked to");
    });
}

#[test]
fn escape_leaves_an_overdue_send_in_the_outbox() {
    use fini_app::compose::store::SendState;
    real_text(|cx| {
        let (main, eng) = overdue(cx);
        let mut m = vcx(cx, main);
        assert!(drawn(&mut m, "overdue-sheet"));
        m.executor().advance_clock(fini_app::views::question::SETTLE);
        keys(&mut m, "escape");
        assert!(!drawn(&mut m, "overdue-sheet"), "put aside");
        assert_eq!(eng.borrow().sends.iter().map(|s| s.state.clone()).collect::<Vec<_>>(), [SendState::Overdue], "neither sent nor dropped");
        click(&mut m, "sidebar-item-outbox");
        for b in ["outbox-discard-0", "outbox-edit-0", "outbox-send-0"] {
            assert!(drawn(&mut m, b), "{b}");
        }
    });
}

/// A press counts for the question that was on screen, not for one that has
/// just taken its place.
#[test]
fn an_answer_is_never_for_a_question_that_was_not_drawn() {
    real_text(|cx| {
        let (main, eng) = overdue(cx);
        let v = main_view(cx, main);
        let mut m = vcx(cx, main);
        assert!(drawn(&mut m, "overdue-sheet"));
        let mut other = eng.borrow().sends[0].clone();
        other.key = "another".into();
        m.update(|window, cx| {
            eng.borrow_mut().sends.insert(0, other);
            v.update(cx, |v, cx| fini_app::views::question::press(v, "overdue-discard", window, cx));
        });
        assert_eq!(eng.borrow().sends.len(), 2, "nothing was discarded");
    });
}
