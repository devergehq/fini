//! Search in a rendered window through GPUI's VisualTestContext (SRC).

use gpui::{px, size, Modifiers, MouseButton, TestAppContext, VisualTestContext};
use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::search::{self, merge::Merge, source::{ErrorKind, Hit, Page, SearchError}};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::{Mailbox, View};
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use std::cell::RefCell;
use std::rc::Rc;

fn open(cx: &mut TestAppContext, mb: Mailbox) -> (gpui::Entity<MainView>, &mut VisualTestContext) {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(shared, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.run_until_parked();
    (view, vcx)
}

fn inbox(n: usize) -> Mailbox {
    let mut b = Builder::default().account("a", "A", "pat@a.example").account("b", "B", "pat@b.example");
    for i in 0..n {
        b = b.thread(if i % 2 == 0 { "a" } else { "b" }, &format!("t{i}"), "sender", &format!("Subject {i}"), MailClass::Important, &[]);
    }
    b.build()
}

#[gpui::test]
fn src_01_slash_then_escape_restores_view_and_selection(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx, inbox(8));
    vcx.simulate_keystrokes("j j j j");
    let fifth = view.read_with(vcx, |v, _| {
        assert_eq!(v.model.cursor, 4, "the fifth row");
        v.model.focused_thread().unwrap()
    });
    vcx.simulate_keystrokes("/");
    view.read_with(vcx, |v, _| assert_eq!(v.model.focus, Pane::Search));
    assert!(vcx.debug_bounds("search-dropdown").is_none(), "nothing to suggest: no empty box (D177)");
    vcx.simulate_keystrokes("escape");
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.view, View::Inbox);
        assert_eq!(v.model.focused_thread(), Some(fifth.clone()), "the fifth row is still selected");
        assert_eq!(v.model.focus, Pane::List);
    });
    assert!(vcx.debug_bounds("search-dropdown").is_none());

    // From a run search, Esc returns to the inbox with its selection.
    vcx.simulate_keystrokes("/");
    view.update(vcx, |v, _| v.model.search.insert("Subject"));
    vcx.simulate_keystrokes("enter");
    view.read_with(vcx, |v, _| assert_eq!(v.model.view, View::Search("Subject".into())));
    vcx.simulate_keystrokes("/ escape");
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.view, View::Inbox, "Esc leaves search, back to where it was entered (D177)");
        assert_eq!(v.model.focused_thread(), Some(fifth.clone()), "with its row");
    });

    // From the reader too.
    view.update(vcx, |v, _| v.model.go(View::Inbox));
    vcx.simulate_keystrokes("j j enter");
    view.read_with(vcx, |v, _| assert_eq!(v.model.focus, Pane::Reader));
    vcx.simulate_keystrokes("/ escape");
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.focus, Pane::Reader, "the reader keeps focus");
        assert_eq!(v.model.cursor, 2);
    });
}

#[gpui::test]
fn src_07_parse_error_is_underlined_in_the_box(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx, inbox(3));
    vcx.simulate_keystrokes("/");
    view.update(vcx, |v, _| v.model.search.insert("from:(alice"));
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    let u = vcx.debug_bounds("search-error-underline").expect("underline drawn");
    let row = vcx.debug_bounds("search-error").expect("error row");
    assert!(u.origin.x > row.origin.x, "the underline sits at the parenthesis, after `from:`");
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.view, View::Inbox, "not run");
        assert_eq!(v.model.focus, Pane::Search);
    });
}

#[gpui::test]
fn src_10_recent_searches_drawn_with_the_arrow_selection(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx, inbox(3));
    for q in ["alpha", "beta", "gamma"] {
        view.update(vcx, |v, _| v.model.search.clear());
        vcx.simulate_keystrokes("/");
        view.update(vcx, |v, _| v.model.search.insert(q));
        vcx.simulate_keystrokes("enter");
    }
    view.update(vcx, |v, _| v.model.search.clear());
    vcx.simulate_keystrokes("/");
    vcx.run_until_parked();
    for id in ["search-recent-0", "search-recent-1", "search-recent-2"] {
        assert!(vcx.debug_bounds(id).is_some(), "{id}");
    }
    let (a, b) = (vcx.debug_bounds("search-recent-0").unwrap(), vcx.debug_bounds("search-recent-1").unwrap());
    assert!(a.origin.y < b.origin.y, "newest first");
    vcx.simulate_keystrokes("down enter");
    view.read_with(vcx, |v, _| assert_eq!(v.model.view, View::Search("beta".into())));
}

#[gpui::test]
fn src_05_error_chip_drawn_and_retry_clickable(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx, inbox(3));
    vcx.simulate_keystrokes("/");
    view.update(vcx, |v, _| v.model.search.insert("hello"));
    vcx.simulate_keystrokes("enter");
    let mut m = Merge::new([AccountId::new("a"), AccountId::new("b")]);
    let h = Hit { account: AccountId::new("a"), thread: ThreadId::new("t0"), message: MessageId::new("t0-m1"), date_ms: 5, subject: "hello".into(), from: "x".into(), snippet: "hello".into() };
    m.page(&AccountId::new("a"), Page { hits: vec![h], next: None });
    m.fail(&AccountId::new("b"), SearchError { kind: ErrorKind::Auth, reason: "invalid_grant".into() });
    view.update(vcx, |v, cx| {
        search::area(&mut v.model, |s, _| {
            s.account_names.insert("a".into(), "A".into());
            s.account_names.insert("b".into(), "B".into());
        });
        search::deliver(&mut v.model, "hello", &m);
        cx.notify();
    });
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert_eq!(v.model.rows().len(), 1, "account A's result displays"));
    assert!(vcx.debug_bounds("search-chip-0").is_some());
    let chip = vcx.debug_bounds("search-chip-1").expect("error chip for B");
    vcx.simulate_click(chip.center(), Modifiers::default());
    let _ = MouseButton::Left;
    view.update(vcx, |v, _| {
        let r = search::area(&mut v.model, |s, _| (s.chips("hello"), s.retries.clone())).unwrap();
        assert!(r.0[1].text.contains("Sign-in failed"), "{}", r.0[1].text);
        assert_eq!(r.1, vec![("hello".to_string(), "b".to_string())], "retry requested");
    });
}

// ---- Search results header and footer (window-search-results, D141) -------

#[gpui::test]
fn search_results_header_tabs_operator_chips_and_footer(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx, inbox(4));
    vcx.simulate_keystrokes("/");
    view.update(vcx, |v, _| v.model.search.insert("from:sender after:2026/11/01"));
    vcx.simulate_keystrokes("enter");
    let hit = |acct: &str, t: &str, d: i64| Hit { account: AccountId::new(acct), thread: ThreadId::new(t), message: MessageId::new(format!("{t}-m1")), date_ms: d, subject: "s".into(), from: "x".into(), snippet: "s".into() };
    let mut m = Merge::new([AccountId::new("a"), AccountId::new("b")]);
    m.page(&AccountId::new("a"), Page { hits: vec![hit("a", "t0", 9), hit("a", "t2", 7)], next: None });
    m.state(&AccountId::new("b")).pending = true;
    view.update(vcx, |v, cx| {
        search::deliver(&mut v.model, "from:sender after:2026/11/01", &m);
        cx.notify();
    });
    vcx.run_until_parked();
    // While B is loading its status chip sits in the chip row, after the operators.
    let op0 = vcx.debug_bounds("search-operator-0").expect("first operator chip");
    let op1 = vcx.debug_bounds("search-operator-1").expect("second operator chip");
    assert!(op0.origin.x < op1.origin.x, "operators in query order");
    let add = vcx.debug_bounds("search-add-operator").expect("+ operator");
    let pending = vcx.debug_bounds("search-chip-1").expect("B's loading chip while pending");
    assert!(add.origin.x < pending.origin.x, "status chips after + operator");
    // The header sits above the rows, never over them.
    let chips = vcx.debug_bounds("search-chips").unwrap();
    let rows = vcx.debug_bounds("list-rows").unwrap();
    assert!(chips.origin.y + chips.size.height <= rows.origin.y + px(1.), "chip row above the results");
    for id in ["search-tab-0", "search-tab-1", "search-tab-2"] {
        assert!(vcx.debug_bounds(id).is_some(), "{id}");
    }
    // Once every account has answered, the chips give way to the footer line.
    m.page(&AccountId::new("b"), Page { hits: vec![hit("b", "t1", 8)], next: None });
    view.update(vcx, |v, cx| {
        search::deliver(&mut v.model, "from:sender after:2026/11/01", &m);
        cx.notify();
    });
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("search-chip-0").is_none(), "no status chips once settled");
    assert!(vcx.debug_bounds("search-operator-0").is_some(), "operators stay");
    view.update(vcx, |v, _| {
        let line = search::area(&mut v.model, |s, _| search::footer_line(s, "from:sender after:2026/11/01", &[fini_core::account::ProviderKind::Gmail; 2])).unwrap();
        assert_eq!(line, "3 results · Gmail server search (2 accounts)");
    });
    // + operator reopens the search box.
    let add = vcx.debug_bounds("search-add-operator").unwrap();
    vcx.simulate_click(add.center(), Modifiers::default());
    view.read_with(vcx, |v, _| assert_eq!(v.model.focus, Pane::Search));
}

#[test]
fn search_operator_chips_read_like_the_frame() {
    assert_eq!(search::operator_chips("from:harbourlegal has:attachment after:2026/11/01"), ["from: harbourlegal", "has: attachment", "after: 1 Nov"]);
    assert_eq!(search::operator_chips(r#"invoice "due date" before:2026-02-28"#), ["invoice", "\"due date\"", "before: 28 Feb"]);
    assert_eq!(search::operator_chips("after:yesterday"), ["after: yesterday"]);
}

// ---- Command palette and shortcut overlay (command-palette, keyboard-shortcuts-overlay, D143)

#[gpui::test]
fn palette_and_shortcut_overlay_follow_the_frames(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx, inbox(4));
    vcx.simulate_keystrokes("cmd-k");
    view.update(vcx, |v, cx| {
        v.model.palette_type("go to");
        cx.notify();
    });
    vcx.run_until_parked();
    let sheet = vcx.debug_bounds("palette").expect("palette drawn");
    assert_eq!(f32::from(sheet.size.width).round(), 600.0, "the frame's 600 pt sheet");
    let query = vcx.debug_bounds("palette-query").expect("query row");
    let rows = vcx.debug_bounds("palette-rows").expect("result rows");
    assert!(query.bottom_left().y <= rows.origin.y + px(1.), "query row above the results");
    // A row: title, then its group label, then its shortcut, at the right.
    let group = vcx.debug_bounds("palette-group-0").expect("group label");
    let keys = vcx.debug_bounds("palette-keys-0").expect("shortcut keycap");
    assert!(group.origin.x < keys.origin.x, "group label before the keycap");
    assert!(sheet.top_right().x - keys.top_right().x < px(24.), "keycap at the right edge");
    let hints = vcx.debug_bounds("palette-hints").expect("hint row");
    assert!(hints.origin.y >= rows.bottom_left().y - px(1.), "hints below the rows");
    let (gl, title) = view.read_with(vcx, |v, _| {
        let Some(fini_app::views::main::model::Overlay::Palette(p)) = &v.model.overlay else { panic!("palette") };
        let e = p.row(0).unwrap();
        (fini_app::views::main::model::palette_group(&e.kind).0, e.title.clone())
    });
    assert!(title.starts_with("Go to"), "{title}");
    assert_eq!(gl, "Go to");
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    // The overlay: a wide sheet, the close hint, sections in four columns.
    vcx.simulate_keystrokes("?");
    vcx.run_until_parked();
    let sheet = vcx.debug_bounds("shortcut-overlay").expect("overlay drawn");
    assert!(f32::from(sheet.size.width) >= 1000.0, "wide sheet: {sheet:?}");
    let hint = vcx.debug_bounds("overlay-hint").expect("close hint");
    assert!(hint.origin.x > sheet.origin.x + sheet.size.width / 2., "hint at the right");
    let cols: Vec<_> = ["overlay-column-0", "overlay-column-1", "overlay-column-2", "overlay-column-3"].iter().map(|id| vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"))).collect();
    for w in cols.windows(2) {
        assert!(w[0].origin.x < w[1].origin.x, "columns left to right");
        assert_eq!(w[0].origin.y, w[1].origin.y, "columns share a top edge");
    }
}

/// The macOS text-editing keys in the search box (D164).
#[gpui::test]
fn search_box_takes_the_macos_text_keys(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx, inbox(2));
    vcx.simulate_keystrokes("/");
    view.read_with(vcx, |v, _| assert_eq!(v.model.focus, Pane::Search));
    crate::text_keys::single_line(vcx, "search box", &mut |c| view.read_with(c, |v, _| v.model.search.text.clone()));
}

/// ⌘C on search results copies them too, older mail that is only on the server
/// included: Fini holds its row, not the mail (REQ-MNU-24).
#[gpui::test]
fn mnu_24_cmd_c_copies_search_results_held_only_on_the_server(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx, inbox(2));
    vcx.simulate_keystrokes("/");
    view.update(vcx, |v, _| v.model.search.insert("from:sender"));
    vcx.simulate_keystrokes("enter");
    let old = Hit { account: AccountId::new("b"), thread: ThreadId::new("old"), message: MessageId::new("old-m1"), date_ms: 5, subject: "Old invoice".into(), from: "Kate <kate@x.example>".into(), snippet: "".into() };
    let mut m = Merge::new([AccountId::new("a"), AccountId::new("b")]);
    m.page(&AccountId::new("a"), Page { hits: vec![], next: None });
    m.page(&AccountId::new("b"), Page { hits: vec![old], next: None });
    view.update(vcx, |v, cx| {
        search::deliver(&mut v.model, "from:sender", &m);
        v.model.focus = Pane::List;
        v.model.selection = [ThreadId::new("old")].into_iter().collect();
        cx.notify();
    });
    vcx.run_until_parked();
    vcx.simulate_keystrokes("cmd-c");
    let text = vcx.update(|_, cx| cx.read_from_clipboard()).and_then(|i| i.text());
    assert_eq!(text.as_deref(), Some("Old invoice\nKate <kate@x.example>\nhttps://mail.google.com/mail/?authuser=pat%40b.example#all/old"));
}
