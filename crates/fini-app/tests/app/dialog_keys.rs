//! Fini's own dialogs from the keyboard: Enter presses the button with the
//! ring, Escape cancels, Tab moves the ring, and no key goes past the dialog.
//! The quit and overdue questions are in compose_ui.rs, the reader's in
//! reader.rs and those of Settings in settings_ui.rs.

use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture;
use fini_app::state::layout::WindowKind;
use fini_app::views::main::model::{Dialog, Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use gpui::{px, size, ClipboardItem, Entity, KeyUpEvent, Keystroke, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;

struct Win<'a> {
    view: Entity<MainView>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext) -> Win<'_> {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(fixture::demo(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let (view, cx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(shared, WindowKind::Viewer), None, window, cx));
    cx.simulate_resize(size(px(1300.), px(800.)));
    cx.run_until_parked();
    Win { view, cx }
}

impl Win<'_> {
    fn ask(&mut self, d: Dialog) {
        self.view.update(self.cx, |v, cx| {
            v.model.dialog = Some(d);
            cx.notify();
        });
        self.cx.run_until_parked();
    }

    /// Press and let go.
    fn key(&mut self, k: &'static str) {
        self.hold(k);
        let keystroke = Keystroke::parse(k).unwrap();
        self.cx.simulate_event(KeyUpEvent { keystroke });
        self.cx.run_until_parked();
    }

    /// Press, or the repeat of a key held down.
    fn hold(&mut self, k: &str) {
        self.cx.simulate_keystrokes(k);
        self.cx.run_until_parked();
    }

    fn drawn(&mut self, sel: &'static str) -> bool {
        self.cx.update(|w, _| w.refresh());
        self.cx.run_until_parked();
        self.cx.debug_bounds(sel).is_some()
    }

    fn asked(&mut self) -> Option<Dialog> {
        self.view.read_with(self.cx, |v, _| v.model.dialog.clone())
    }

    /// The cursor, the inbox and the commands run: what a key could change behind.
    fn behind(&mut self) -> String {
        self.view.read_with(self.cx, |v, _| {
            let m = &v.model;
            format!("{} {:?} {:?} {:?} {:?} {}", m.cursor, m.rows().iter().map(|r| r.thread.clone()).collect::<Vec<_>>(), m.ran, m.focus, m.view, m.overlay.is_some())
        })
    }
}

fn mark_all(w: &mut Win) -> Dialog {
    let t = w.view.read_with(w.cx, |v, _| v.model.rows().iter().map(|r| r.thread.clone()).take(2).collect::<Vec<_>>());
    Dialog::MarkAllDone { critical: vec![], others: t, include_critical: false }
}

fn revoke() -> Dialog {
    Dialog::Revoke { account: "me".into(), address: "me@example.com".into(), typed: String::new() }
}

#[gpui::test]
fn enter_presses_the_default_and_escape_cancels(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let rows = |w: &mut Win| w.view.read_with(w.cx, |v, _| v.model.rows().len());
    let n = rows(&mut w);
    let d = mark_all(&mut w);
    w.ask(d.clone());
    assert!(w.drawn("ring-dialog-confirm"), "the ring shows what Enter does");
    w.key("escape");
    assert_eq!((w.asked(), rows(&mut w)), (None, n), "Escape changes nothing");
    w.ask(d);
    w.key("enter");
    assert_eq!((w.asked(), rows(&mut w)), (None, n - 2), "Enter marks them done");
}

#[gpui::test]
fn a_button_that_deletes_is_never_the_default(cx: &mut TestAppContext) {
    let mut w = open(cx);
    for d in [
        Dialog::EmptyTrash { account: "me".into(), label: "Personal".into(), count: 3 },
        Dialog::EmptySpam { account: "me".into(), label: "Personal".into(), count: 3 },
    ] {
        let count = |w: &mut Win| {
            w.view.read_with(w.cx, |v, _| {
                let s = v.model.shared.borrow();
                let a = &s.mailbox.accounts[0];
                (a.trash, a.spam)
            })
        };
        w.view.update(w.cx, |v, _| {
            let mut s = v.model.shared.borrow_mut();
            (s.mailbox.accounts[0].trash, s.mailbox.accounts[0].spam) = (3, 3);
        });
        w.ask(d);
        assert!(w.drawn("ring-dialog-cancel"));
        w.key("enter");
        assert_eq!((w.asked(), count(&mut w)), (None, (3, 3)));
    }
}

#[gpui::test]
fn tab_moves_the_ring_both_ways_and_enter_presses_it(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let d = mark_all(&mut w);
    w.ask(d.clone());
    w.key("tab");
    assert!(w.drawn("ring-dialog-cancel") && !w.drawn("ring-dialog-confirm"), "round to the first");
    w.key("shift-tab");
    assert!(w.drawn("ring-dialog-confirm"));
    w.key("shift-tab");
    let before = w.view.read_with(w.cx, |v, _| v.model.rows().len());
    w.key("enter");
    assert_eq!((w.asked(), w.view.read_with(w.cx, |v, _| v.model.rows().len())), (None, before), "Cancel had the ring");
    // The next question starts at its own default.
    w.ask(d);
    assert!(w.drawn("ring-dialog-confirm"));
}

#[gpui::test]
fn no_key_goes_past_a_dialog_but_quit_does(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let d = mark_all(&mut w);
    w.ask(d.clone());
    let before = w.behind();
    for k in ["e", "j", "down", "space", "shift-u", "/", "g", "cmd-k", "cmd-2", "cmd-z", "cmd-enter", "ctrl-tab", "cmd-w", "backspace"] {
        w.key(k);
        assert_eq!((w.behind(), w.asked()), (before.clone(), Some(d.clone())), "{k}");
    }
    w.key("cmd-q");
    assert!(w.view.read_with(w.cx, |v, _| v.model.ran.contains(&"app.quit".to_string())), "Quit is the app's");
    // Without a dialog the same keys work.
    w.key("escape");
    w.key("j");
    assert_ne!(w.behind(), before);
}

#[gpui::test]
fn the_first_key_of_a_chord_does_not_wait_behind_a_dialog(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.key("g");
    let d = mark_all(&mut w);
    w.ask(d);
    w.key("escape");
    let before = w.behind();
    // G S goes to Starred; S alone stars.
    w.key("s");
    let view = w.view.read_with(w.cx, |v, _| v.model.view.clone());
    assert_ne!(view, fini_app::state::mailbox::View::Starred, "{before}");
}

#[gpui::test]
fn revoke_takes_the_typed_address_and_remove_only_when_it_is_right(cx: &mut TestAppContext) {
    let mut w = open(cx);
    // The keys were in the search field: typing must not land there.
    w.key("/");
    assert_eq!(w.view.read_with(w.cx, |v, _| v.model.focus), Pane::Search);
    w.ask(revoke());
    let typed = |w: &mut Win| match w.asked() {
        Some(Dialog::Revoke { typed, .. }) => typed,
        d => panic!("{d:?}"),
    };
    w.cx.simulate_input("me@examplex");
    w.key("backspace");
    assert_eq!(typed(&mut w), "me@example");
    w.key("enter");
    assert_eq!(typed(&mut w), "me@example", "Enter in the field does nothing");
    // Remove is off: Tab goes to Cancel and back to the field.
    w.key("tab");
    assert!(w.drawn("ring-dialog-cancel"));
    w.key("tab");
    assert!(!w.drawn("ring-dialog-cancel") && !w.drawn("ring-dialog-confirm"));
    w.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(".com".into())));
    w.key("cmd-v");
    assert_eq!(typed(&mut w), "me@example.com");
    w.key("enter");
    assert!(w.asked().is_some(), "still not from the field");
    w.key("tab");
    w.key("tab");
    assert!(w.drawn("ring-dialog-confirm"), "the address is right: Remove can be reached");
    assert!(w.view.read_with(w.cx, |v, _| v.model.search.text.is_empty()), "nothing was typed behind");
    w.key("escape");
    assert_eq!(w.asked(), None);
}

/// Enter runs "Mark all done" in the palette. Held down a little too long, its
/// repeats must not answer the question that comes up.
#[gpui::test]
fn enter_held_down_does_not_answer_the_question_it_opened(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.hold("enter");
    let d = mark_all(&mut w);
    w.ask(d.clone());
    w.hold("enter");
    w.hold("enter");
    assert_eq!(w.asked(), Some(d.clone()));
    w.cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse("enter").unwrap() });
    w.key("enter");
    assert_eq!(w.asked(), None, "let go and pressed again");
}

#[gpui::test]
fn the_help_sheet_closes_with_enter_or_escape(cx: &mut TestAppContext) {
    let mut w = open(cx);
    for k in ["enter", "escape"] {
        w.view.update_in(w.cx, |v, window, cx| v.run("fini.help.phone", None, window, cx));
        assert!(w.drawn("ring-help-close"));
        w.key(k);
        assert!(!w.drawn("help-phone"), "{k}");
    }
}
