//! The search experience as a person meets it (D177), driven by real input
//! through GPUI: keys typed, the mouse clicked where things are drawn.
//! Nothing here calls a search function; the model is only read.

use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::{Mailbox, View};
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::class::MailClass;
use fini_core::label::Label;
use gpui::{point, px, size, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;

fn open_at(cx: &mut TestAppContext, mb: Mailbox, w: f32) -> (Entity<MainView>, &mut VisualTestContext) {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(shared, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(w), px(800.)));
    vcx.run_until_parked();
    (view, vcx)
}

fn open(cx: &mut TestAppContext, mb: Mailbox) -> (Entity<MainView>, &mut VisualTestContext) {
    open_at(cx, mb, 1300.)
}

/// Eight inbox threads, two of them invoices.
fn mail() -> Mailbox {
    let mut b = Builder::default().account("a", "A", "pat@a.example").account("b", "B", "pat@b.example");
    for i in 0..8 {
        let subject = if i % 4 == 1 { format!("Invoice {i}") } else { format!("Subject {i}") };
        b = b.thread(if i % 2 == 0 { "a" } else { "b" }, &format!("t{i}"), "sender", &subject, MailClass::Important, &[Label::Unread]);
    }
    b.build()
}

/// Patrick's window: nothing in the inbox, mail elsewhere.
fn inbox_zero() -> Mailbox {
    Builder::default().account("a", "A", "pat@a.example").thread("a", "s1", "pat", "Subscription renewal", MailClass::Important, &[]).build()
}

fn at(cx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is not drawn"))
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let b = at(cx, id);
    cx.simulate_click(b.center(), Modifiers::default());
    cx.run_until_parked();
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn type_in(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    cx.run_until_parked();
}

fn text(v: &Entity<MainView>, cx: &mut VisualTestContext) -> String {
    v.read_with(cx, |v, _| v.model.search.text.clone())
}

fn view(v: &Entity<MainView>, cx: &mut VisualTestContext) -> View {
    v.read_with(cx, |v, _| v.model.view.clone())
}

fn focus(v: &Entity<MainView>, cx: &mut VisualTestContext) -> Pane {
    v.read_with(cx, |v, _| v.model.focus)
}

fn subjects(v: &Entity<MainView>, cx: &mut VisualTestContext) -> Vec<String> {
    v.read_with(cx, |v, _| {
        let s = v.model.shared.borrow();
        v.model.rows().iter().map(|r| s.mailbox.thread(&r.thread).unwrap().subject.clone()).collect()
    })
}

fn gone(cx: &mut VisualTestContext, id: &'static str) -> bool {
    cx.debug_bounds(id).is_none()
}

#[gpui::test]
fn suggestions_hang_from_the_field_clear_of_toolbar_and_tabs(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, mail());
    click(cx, "search");
    type_in(cx, "sub");
    // From the widest window to the smallest it can be: the box is under the
    // field, on its edges, and over neither the toolbar nor a tab.
    for w in [1440., 1300., 1000., 900., 640.] {
        cx.simulate_resize(size(px(w), px(800.)));
        cx.run_until_parked();
        let (field, pop, bar) = (at(cx, "search"), at(cx, "search-dropdown"), at(cx, "toolbar"));
        assert!((pop.left() - field.left()).abs() < px(1.) && (pop.right() - field.right()).abs() < px(1.), "{w}: {pop:?} on the field's edges {field:?}");
        assert!(pop.top() >= bar.bottom(), "{w}: below the toolbar");
        assert!(pop.top() - field.bottom() < px(60.), "{w}: under the field");
        press(cx, "backspace backspace backspace");
        type_in(cx, "sub");
    }
    assert_eq!(text(&v, cx), "sub");
}

#[gpui::test]
fn suggestions_clear_the_list_tabs_at_every_width(cx: &mut TestAppContext) {
    let (_v, cx) = open(cx, mail());
    for w in [1440., 1300., 1000., 900., 760., 640.] {
        cx.simulate_resize(size(px(w), px(800.)));
        // Over the mailbox's tabs: recent searches, the field still empty.
        press(cx, "/");
        type_in(cx, "invoice");
        press(cx, "enter escape /");
        let (tabs, pop) = (at(cx, "list-header"), at(cx, "search-dropdown"));
        assert!(!pop.intersects(&tabs), "{w}: {pop:?} covers the tabs {tabs:?}");
        // Over a search's own tabs.
        type_in(cx, "sub");
        let pop = at(cx, "search-dropdown");
        for id in ["list-search-hint", "toolbar"] {
            let b = at(cx, id);
            assert!(!pop.intersects(&b), "{w}: {pop:?} covers {id} {b:?}");
        }
        press(cx, "escape");
    }
}

#[gpui::test]
fn a_clicked_suggestion_goes_into_the_query(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, mail());
    click(cx, "search");
    type_in(cx, "invoice sub");
    click(cx, "search-suggestion-0");
    assert_eq!(text(&v, cx), "invoice subject:");
    assert_eq!(focus(&v, cx), Pane::Search, "still typing");
    assert!(gone(cx, "search-dropdown"), "nothing completes subject:");
    // A value finishes its term; the next word can follow at once.
    press(cx, "cmd-backspace");
    type_in(cx, "has:att");
    click(cx, "search-suggestion-0");
    assert_eq!(text(&v, cx), "has:attachment ");
    type_in(cx, "x");
    assert_eq!(text(&v, cx), "has:attachment x");
}

#[gpui::test]
fn arrows_and_return_take_a_suggestion(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, mail());
    press(cx, "/");
    type_in(cx, "is:");
    press(cx, "down down down up enter");
    assert_eq!(text(&v, cx), "is:read ", "the second of unread, read, starred");
    assert_eq!(focus(&v, cx), Pane::Search);
    // ↑ from the first row lets go, so Return runs the words typed.
    press(cx, "cmd-backspace");
    type_in(cx, "sub");
    press(cx, "down up enter");
    assert_eq!(view(&v, cx), View::Search("sub".into()));
    assert_eq!(focus(&v, cx), Pane::List);
}

#[gpui::test]
fn no_box_without_anything_to_suggest(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, mail());
    click(cx, "search");
    assert_eq!(focus(&v, cx), Pane::Search);
    assert!(gone(cx, "search-dropdown"), "no recent searches: no box");
    type_in(cx, "zebra");
    assert!(gone(cx, "search-dropdown"), "nothing completes zebra");
    press(cx, "cmd-backspace");
    type_in(cx, "has:attachment");
    assert!(gone(cx, "search-dropdown"), "already whole");
}

#[gpui::test]
fn a_click_outside_closes_the_box_and_stays_in_search(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, mail());
    click(cx, "search");
    type_in(cx, "sub");
    assert!(!gone(cx, "search-dropdown"));
    // An empty part of the reading pane.
    cx.simulate_click(point(px(1000.), px(600.)), Modifiers::default());
    cx.run_until_parked();
    assert!(gone(cx, "search-dropdown"));
    assert_eq!((view(&v, cx), text(&v, cx)), (View::Search("sub".into()), "sub".into()), "search goes on");
    // ↓ brings it back, and so does typing on.
    press(cx, "down");
    assert!(!gone(cx, "search-dropdown"));
}

#[gpui::test]
fn typing_answers_in_the_list_never_with_the_inbox_zero_card(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, inbox_zero());
    let card = |v: &Entity<MainView>, cx: &mut VisualTestContext| v.read_with(cx, |v, _| v.model.empty_card().map(|c| c.eyebrow));
    press(cx, "e");
    assert_eq!(card(&v, cx).as_deref(), Some("INBOX ZERO"), "its one thread is done");
    click(cx, "search");
    for (i, key) in ["s", "u", "b", "s", "c"].into_iter().enumerate() {
        type_in(cx, key);
        assert_eq!(subjects(&v, cx), ["Subscription renewal"], "after {} keys", i + 1);
        assert!(gone(cx, "empty-state"));
    }
    // Half an operator, or a query that cannot run, keeps the last results.
    press(cx, "cmd-backspace");
    type_in(cx, "sub \"re");
    assert_eq!(subjects(&v, cx), ["Subscription renewal"]);
    // Pasted whole over the inbox, it still is not "All clear".
    press(cx, "escape /");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("from:(alice".into()));
    press(cx, "cmd-v");
    assert_eq!(card(&v, cx).as_deref(), Some("SEARCH"));
}

#[gpui::test]
fn typing_selects_and_reads_nothing_until_return(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, mail());
    press(cx, "/");
    type_in(cx, "invoice");
    assert_eq!(subjects(&v, cx).len(), 2);
    v.read_with(cx, |v, _| assert_eq!(v.model.focused_thread(), None, "no row is open while typing"));
    press(cx, "enter");
    v.read_with(cx, |v, _| {
        assert_eq!(v.model.focused_thread(), v.model.rows().first().map(|r| r.thread.clone()), "Return opens the first");
        assert_eq!(v.model.focus, Pane::List);
    });
    press(cx, "j");
    v.read_with(cx, |v, _| assert_eq!(v.model.cursor, 1, "the list keys work on results"));
}

#[gpui::test]
fn a_clicked_result_opens_from_the_field(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, mail());
    click(cx, "search");
    type_in(cx, "invoice");
    let second = v.read_with(cx, |v, _| v.model.rows()[1].thread.clone());
    click(cx, "row-1");
    v.read_with(cx, |v, _| {
        assert_eq!(v.model.focused_thread(), Some(second));
        assert_eq!((v.model.focus, v.model.search.text.as_str()), (Pane::List, "invoice"));
    });
    // It counts as a search made: Esc leaves, and it is there to run again.
    press(cx, "escape /");
    click(cx, "search-recent-0");
    assert_eq!(view(&v, cx), View::Search("invoice".into()));
}

#[gpui::test]
fn no_match_shows_the_no_results_state_and_its_way_out(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, mail());
    click(cx, "search");
    type_in(cx, "zebra");
    press(cx, "enter");
    let c = v.read_with(cx, |v, _| v.model.empty_card().unwrap());
    assert_eq!((c.eyebrow.as_str(), c.title.as_str(), c.body.as_str()), ("NO RESULTS", "No matching mail", "Nothing in 2 accounts matches “zebra”."));
    assert_eq!((c.actions[0].0.as_str(), c.actions[0].1.as_str()), ("Clear search", "Esc"));
    // Go Offline holds only sending: the servers were asked. A lost network is another matter.
    let eyebrow = |cx: &mut VisualTestContext| v.read_with(cx, |v, _| v.model.empty_card().unwrap().eyebrow);
    v.update(cx, |v, _| v.model.shared.borrow_mut().mailbox.set_online(false));
    assert_eq!(eyebrow(cx), "NO RESULTS");
    v.update(cx, |v, _| v.model.shared.borrow_mut().mailbox.network_lost = true);
    assert_eq!(eyebrow(cx), "OFFLINE");
    v.update(cx, |v, _| {
        let mb = &mut v.model.shared.borrow_mut().mailbox;
        mb.network_lost = false;
        mb.set_online(true);
    });
    at(cx, "empty-card");
    at(cx, "search-tab-0");
    click(cx, "empty-action-0");
    assert_eq!((view(&v, cx), text(&v, cx)), (View::Inbox, String::new()));
}

#[gpui::test]
fn esc_goes_back_to_the_tab_row_and_history_search_began_from(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, mail());
    click(cx, "list-tab-1");
    press(cx, "j j j");
    let before = v.read_with(cx, |v, _| (v.model.view.clone(), v.model.unread_only, v.model.cursor, v.model.focused_thread(), v.model.back.clone()));
    assert!(before.1 && before.3.is_some());
    let now = |v: &Entity<MainView>, cx: &mut VisualTestContext| v.read_with(cx, |v, _| (v.model.view.clone(), v.model.unread_only, v.model.cursor, v.model.focused_thread(), v.model.back.clone()));
    // From the field, half typed; from the results; from a second search.
    for keys in [&["escape"][..], &["enter", "escape"], &["enter", "j", "/", "z", "enter", "escape"]] {
        press(cx, "/");
        type_in(cx, "invoice");
        for k in keys {
            press(cx, k);
        }
        assert_eq!(now(&v, cx), before, "after {keys:?}");
        assert_eq!((text(&v, cx), focus(&v, cx)), (String::new(), Pane::List));
        assert!(gone(cx, "search-dropdown"));
    }
    // From the reader, one Esc for the reader, one for search.
    press(cx, "/");
    type_in(cx, "invoice");
    press(cx, "enter enter");
    assert_eq!(focus(&v, cx), Pane::Reader);
    press(cx, "escape escape");
    assert_eq!(now(&v, cx), before);
    // Emptying the field shows the list again, still in the field.
    press(cx, "/");
    type_in(cx, "in");
    press(cx, "backspace backspace");
    assert_eq!((view(&v, cx), focus(&v, cx)), (View::Inbox, Pane::Search));
}

#[gpui::test]
fn the_field_and_the_list_agree(cx: &mut TestAppContext) {
    let (v, cx) = open(cx, mail());
    // The hint over the list opens the field; it holds a caret.
    click(cx, "list-search-hint");
    assert_eq!(focus(&v, cx), Pane::Search);
    at(cx, "search-caret");
    type_in(cx, "invoice");
    press(cx, "enter");
    // Coming back to it, typing replaces the query.
    press(cx, "/");
    type_in(cx, "subject");
    assert_eq!(text(&v, cx), "subject");
    press(cx, "enter");
    // "+ operator" offers operators after what is there; one can be clicked.
    click(cx, "search-add-operator");
    click(cx, "search-suggestion-0");
    let q = text(&v, cx);
    assert!(q.starts_with("subject ") && q.ends_with(':'), "{q}");
    press(cx, "escape");
    // Going elsewhere empties the field.
    press(cx, "g i");
    assert_eq!((view(&v, cx), text(&v, cx)), (View::Inbox, String::new()));
    press(cx, "escape");
    assert_eq!(view(&v, cx), View::Inbox, "Esc has no search left to leave");
}

/// A name with spaces and quote marks goes into the query as one value (D215).
#[gpui::test]
fn a_clicked_account_name_is_one_value(cx: &mut TestAppContext) {
    let mb = Builder::default().account("a", "Jo \"Work\" Mail", "pat@a.example").thread("a", "t", "sender", "Hi", MailClass::Important, &[]).build();
    let (v, cx) = open(cx, mb);
    click(cx, "search");
    type_in(cx, "account:jo");
    click(cx, "search-suggestion-0");
    assert_eq!(text(&v, cx), "account:\"Jo Work Mail\" ");
}
