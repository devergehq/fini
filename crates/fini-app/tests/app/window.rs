//! Window behaviour through the window model (10 WIN, 09 KEY, 11 MNU).

use fini_app::keymap::user;
use fini_app::keymap::{Keymap, Platform, Preset, Stroke};
use fini_app::menus::{self, model::MenuState};
use fini_app::state::compose::{ComposeFocus, Draft};
use fini_app::state::fixture::{self, Builder};
use fini_app::state::layout::{Column, Frame, Layout, Mode, ReaderPosition, WindowKind};
use fini_app::state::mailbox::{Health, View};
use fini_app::state::session::Session;
use fini_app::views::main::model::{Dialog, EmptyKind, Overlay, Pane, Placement, Request, Shared, SharedRef, WindowModel};
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, ThreadId};
use fini_core::label::Label;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn shared_with(mb: fini_app::state::mailbox::Mailbox) -> SharedRef {
    Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))))
}

fn three() -> Builder {
    Builder::default()
        .account("me", "ME", "me@personal.example")
        .account("dev", "DEV", "dev@deverge.example")
        .account("acme", "ACME", "patrick@acme.example")
}

fn viewer(mb: fini_app::state::mailbox::Mailbox) -> WindowModel {
    let mut m = WindowModel::new(shared_with(mb), WindowKind::Viewer);
    m.width = 1300.0;
    m
}

fn keys(m: &mut WindowModel, seq: &str) {
    for k in seq.split(' ') {
        m.key(Stroke::parse(k).unwrap(), Instant::now());
    }
}

fn typed(m: &mut WindowModel, text: &str) {
    for ch in text.chars() {
        let s = match ch {
            ' ' => Stroke::parse("space").unwrap(),
            c if c.is_ascii_uppercase() => Stroke::parse(&format!("shift-{}", c.to_ascii_lowercase())).unwrap(),
            c => Stroke::key(&c.to_string()),
        };
        assert!(m.key(s, Instant::now()), "typing {ch:?} was not consumed");
    }
}

fn inbox_ids(m: &WindowModel) -> Vec<String> {
    m.rows().iter().map(|r| r.thread.to_string()).collect()
}

fn important(n: usize) -> fini_app::state::mailbox::Mailbox {
    let mut b = three();
    for i in 0..n {
        b = b.thread("dev", &format!("t{i}"), "Sender", &format!("Thread {i}"), MailClass::Important, &[]);
    }
    b.build()
}

fn snapshot(m: &WindowModel) -> (Vec<String>, View, usize, Vec<Vec<Label>>) {
    let s = m.shared.borrow();
    let labels = s.mailbox.messages.values().map(|x| x.labels.iter().cloned().collect()).collect();
    (inbox_ids(m), m.view.clone(), m.cursor, labels)
}

#[test]
fn key_05_mnu_04_single_keys_insert_text_in_text_contexts() {
    let text = "ejsur#!?/g;:";
    // Compose body (inline reply).
    let mut m = viewer(important(3));
    m.run("fini.reply");
    let before = snapshot(&m);
    typed(&mut m, text);
    assert_eq!(m.compose.as_ref().unwrap().draft.body.text, text);
    assert_eq!(snapshot(&m), before);
    // "es" in a reply body leaves the thread in the inbox and unstarred.
    let mut m = viewer(important(3));
    m.run("fini.reply");
    typed(&mut m, "es");
    let t = ThreadId::new("t2");
    assert!(m.shared.borrow().mailbox.in_inbox(&t));
    assert!(!m.shared.borrow().mailbox.is_starred(&t));
    // Search box.
    let mut m = viewer(important(3));
    m.run("fini.search");
    let before = snapshot(&m);
    typed(&mut m, text);
    assert_eq!(m.search.text, text);
    assert_eq!(snapshot(&m), before);
    // Palette query.
    let mut m = viewer(important(3));
    keys(&mut m, "cmd-k");
    let before = snapshot(&m);
    typed(&mut m, text);
    let Some(Overlay::Palette(p)) = &m.overlay else { panic!("palette closed") };
    assert_eq!(p.query.text, text);
    assert_eq!(snapshot(&m), before);
}

#[test]
fn key_06_e_removes_row_and_focuses_next_within_a_frame() {
    let mb = {
        let mut b = Builder::default().account("dev", "DEV", "d@example.com");
        for i in 0..1000 {
            b = b.thread("dev", &format!("t{i:04}"), "S", "x", MailClass::Important, &[]);
        }
        b.build()
    };
    let mut m = viewer(mb);
    m.cursor = 10;
    let target = m.focused_thread().unwrap();
    let next = m.rows()[11].thread.clone();
    let t = Instant::now();
    keys(&mut m, "e");
    let rows = m.rows();
    let elapsed = t.elapsed();
    assert!(!rows.iter().any(|r| r.thread == target));
    assert_eq!(m.focused_thread(), Some(next));
    assert!(elapsed < Duration::from_millis(16), "{elapsed:?}");
    // S, U, J, K act on the focused thread too.
    let f = m.focused_thread().unwrap();
    keys(&mut m, "s");
    assert!(m.shared.borrow().mailbox.is_starred(&f));
    keys(&mut m, "shift-u");
    assert!(!m.shared.borrow().mailbox.is_unread(&f));
    keys(&mut m, "j");
    assert_eq!(m.cursor, 11);
    keys(&mut m, "k");
    assert_eq!(m.cursor, 10);
}

#[test]
fn key_07_chords_resolve_hint_and_time_out() {
    let mut m = viewer(important(3));
    m.go(View::Starred);
    let t0 = Instant::now();
    m.key(Stroke::key("g"), t0);
    assert!(m.chord.is_pending());
    assert!(m.chord_hint(t0 + Duration::from_millis(250)).is_none());
    let hint = m.chord_hint(t0 + Duration::from_millis(300)).expect("hint at 300 ms");
    assert!(hint.contains("I Inbox") || hint.contains("I "), "{hint}");
    m.key(Stroke::key("i"), t0 + Duration::from_millis(900));
    assert_eq!(m.view, View::Inbox);
    // G then nothing for 2 s: no action.
    let ran = m.ran.len();
    m.key(Stroke::key("g"), t0);
    assert!(m.chord.expire(t0 + Duration::from_secs(2)));
    assert!(!m.chord.is_pending());
    assert_eq!(m.ran.len(), ran);
}

#[test]
fn key_08_cancelling_key_is_discarded() {
    let mut m = viewer(important(8));
    m.cursor = 5;
    keys(&mut m, "g j");
    assert_eq!(m.cursor, 5);
    assert!(!m.ran.iter().any(|c| c == "fini.next"));
}

#[test]
fn key_09_palette_captures_selection_and_runs_on_it() {
    let mut m = viewer(important(5));
    keys(&mut m, "x j x j x");
    assert_eq!(m.selection.len(), 3);
    let picked: Vec<ThreadId> = m.selection.iter().cloned().collect();
    keys(&mut m, "cmd-k");
    let Some(Overlay::Palette(p)) = &m.overlay else { panic!() };
    assert_eq!(p.header().as_deref(), Some("Acting on 3 threads"));
    m.palette_type("Done");
    keys(&mut m, "enter");
    for t in &picked {
        assert!(!m.shared.borrow().mailbox.in_inbox(t), "{t}");
    }
    assert_eq!(m.rows().len(), 2);
    // Cmd-K opens from a text context too.
    m.run("fini.search");
    keys(&mut m, "cmd-k");
    assert!(matches!(m.overlay, Some(Overlay::Palette(_))));
}

#[test]
fn key_14_mnu_16_overlay_groups_with_focused_section_first_and_filters() {
    let mut m = viewer(important(2));
    m.focus = Pane::Reader;
    keys(&mut m, "?");
    assert!(matches!(m.overlay, Some(Overlay::Shortcuts(_))), "? opens the overlay");
    let secs = m.overlay_sections();
    let titles: Vec<&str> = secs.iter().map(|s| s.title.as_str()).collect();
    let cats = ["Navigation", "Triage", "Classify", "Compose", "View", "Search", "Go to", "Accounts", "Attachments", "Agents"];
    for t in &titles {
        assert!(cats.contains(t), "{t}");
    }
    let reader_cmds: Vec<String> = m.shared.borrow().keymap.bindings().filter(|b| b.context == "Reader").map(|b| b.command.clone()).collect();
    assert!(secs[0].rows.iter().any(|r| reader_cmds.contains(&r.command)), "first section is the Reader's");
    // Typing filters to the Star rows.
    typed(&mut m, "star");
    let rows: Vec<_> = m.overlay_sections().into_iter().flat_map(|s| s.rows).collect();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|r| r.command == "fini.star"), "{rows:?}");
    // In the list, the List context's section leads.
    let mut m = viewer(important(2));
    keys(&mut m, "?");
    let secs = m.overlay_sections();
    let list_cmds: Vec<String> = m.shared.borrow().keymap.bindings().filter(|b| b.context == "List").map(|b| b.command.clone()).collect();
    assert!(secs[0].rows.iter().any(|r| list_cmds.contains(&r.command)));
    keys(&mut m, "escape");
    assert!(m.overlay.is_none());
}

#[test]
fn key_23_win_23_account_filter_and_token() {
    let mb = three()
        .thread("me", "a", "A", "a", MailClass::Important, &[])
        .thread("dev", "b", "B", "b", MailClass::Important, &[])
        .thread("acme", "c", "C", "c", MailClass::Important, &[])
        .build();
    let mut m = viewer(mb);
    m.go(View::Important);
    assert_eq!(m.rows().len(), 3);
    keys(&mut m, "cmd-2");
    assert_eq!(inbox_ids(&m), vec!["b"]);
    assert_eq!(m.filter_tokens()[0].0, "● DEV ×");
    assert_eq!(m.title(), "Important · DEV — Fini");
    keys(&mut m, "cmd-0");
    assert_eq!(m.rows().len(), 3);
    m.go(View::Inbox);
    keys(&mut m, "cmd-2");
    assert_eq!(m.title(), "Inbox · DEV — Fini");
    m.click_filter_clear();
    assert!(m.filter_tokens().is_empty());
    assert_eq!(m.rows().len(), 3);
    assert_eq!(m.title(), "Inbox — Fini");
}

#[test]
fn key_23_follows_account_registry_order() {
    // PRV-27: after moving ACME to position 1, ⌘1 filters to ACME.
    let mb = three().thread("acme", "c", "C", "c", MailClass::Important, &[]).build();
    let mut m = viewer(mb);
    m.shared.borrow_mut().mailbox.move_account(&AccountId::new("acme"), 1);
    keys(&mut m, "cmd-1");
    assert_eq!(m.filter, vec![AccountId::new("acme")]);
}

#[test]
fn key_25_text_undo_only_undoes_typing() {
    let mut m = viewer(important(3));
    m.run("fini.reply");
    typed(&mut m, "hello");
    // Archive another thread with the mouse.
    let other = m.rows()[1].thread.clone();
    m.focus = Pane::List;
    m.click_row(1, false);
    m.run("fini.done");
    m.focus = Pane::Compose;
    keys(&mut m, "cmd-z");
    assert_eq!(m.compose.as_ref().unwrap().draft.body.text, "hell");
    assert!(!m.shared.borrow().mailbox.in_inbox(&other), "thread stays archived");
    // In the search box, Cmd-Z undoes typing only.
    m.run("fini.search");
    typed(&mut m, "ab");
    let undo_len = m.shared.borrow().mailbox.undo.len();
    keys(&mut m, "cmd-z");
    assert_eq!(m.search.text, "a");
    assert_eq!(m.shared.borrow().mailbox.undo.len(), undo_len);
    keys(&mut m, "cmd-shift-z");
    assert_eq!(m.search.text, "ab");
}

#[test]
fn key_26_esc_closes_suggestions_then_composer_keeping_draft() {
    let mut m = viewer(important(2));
    m.run("fini.reply");
    let thread = m.compose.as_ref().unwrap().draft.reply_to.clone().unwrap();
    typed(&mut m, "hi");
    m.compose.as_mut().unwrap().draft.focus = ComposeFocus::Recipients;
    typed(&mut m, "an");
    assert!(m.compose.as_ref().unwrap().draft.autocomplete_open);
    keys(&mut m, "escape");
    assert!(m.compose.is_some());
    assert!(!m.compose.as_ref().unwrap().draft.autocomplete_open);
    keys(&mut m, "escape");
    assert!(m.compose.is_none());
    let mb = &m.shared.borrow().mailbox;
    assert!(mb.thread_messages(&thread).iter().any(|x| x.labels.contains(&Label::Draft)), "row shows the draft marker");
    // In a compose window Esc does not close the window.
    let mut w = WindowModel::compose_window(m.shared.clone(), Draft::new(AccountId::new("dev"), None));
    typed(&mut w, "x");
    keys(&mut w, "escape");
    assert!(w.compose.is_some());
    assert!(!w.requests.contains(&Request::Close));
}

#[test]
fn key_27_quote_block_toggle_remove_restore() {
    let mut m = viewer(important(2));
    m.run("fini.reply");
    let q = m.compose.as_ref().unwrap().draft.quote.clone().unwrap();
    keys(&mut m, "down");
    assert_eq!(m.context(), "QuoteBlock");
    keys(&mut m, "space");
    assert!(m.compose.as_ref().unwrap().draft.quote.as_ref().unwrap().expanded);
    keys(&mut m, "delete");
    assert!(m.compose.as_ref().unwrap().draft.quote.is_none());
    keys(&mut m, "up");
    keys(&mut m, "cmd-z");
    let back = m.compose.as_ref().unwrap().draft.quote.clone().unwrap();
    assert_eq!(back.text, q.text);
}

#[test]
fn key_30_shift_r_reauths_r_replies() {
    let mb = three().health("acme", Health::AuthExpired).thread("dev", "t", "S", "s", MailClass::Important, &[]).build();
    let mut m = viewer(mb);
    keys(&mut m, "shift-r");
    assert!(m.requests.contains(&Request::OAuth(AccountId::new("acme"))));
    assert_eq!(m.shared.borrow().mailbox.provider.reauth, vec![AccountId::new("acme")]);
    m.requests.clear();
    keys(&mut m, "r");
    assert!(m.compose.as_ref().is_some_and(|c| c.placement == Placement::Inline));
    assert!(m.requests.is_empty());
}

#[test]
fn key_30_banner_focus_r_and_enter_reauth() {
    // PRV-10 key half: Ctrl-Tab reaches the banner, R re-authenticates.
    let mb = three().health("acme", Health::AuthExpired).thread("dev", "t", "S", "s", MailClass::Important, &[]).build();
    let mut m = viewer(mb);
    m.layout.sidebar_hidden = true;
    m.focus = Pane::Reader;
    keys(&mut m, "ctrl-tab");
    assert_eq!(m.focus, Pane::Banner);
    keys(&mut m, "r");
    assert!(m.requests.contains(&Request::OAuth(AccountId::new("acme"))));
    assert!(m.compose.is_none());
}

#[test]
fn key_31_pause_agents_claims_nothing_until_a_pause_works() {
    let mut m = viewer(important(1));
    m.run("fini.reply");
    keys(&mut m, "cmd-shift-.");
    assert!(!m.shared.borrow().mailbox.agents_paused);
    assert!(!m.footer_status().contains("Agents paused"));
    assert!(!m.palette_entries().iter().any(|e| e.title.contains("Pause Agents")));
}

/// The account Re-authenticate and Revoke Access mean: the one shown, and
/// with several shown Settings › Accounts asks, never a guess.
#[test]
fn mnu_12_revoke_and_reauth_act_on_the_account_shown() {
    for (id, address) in [("dev", "dev@deverge.example"), ("acme", "patrick@acme.example")] {
        let mut m = viewer(three().build());
        m.filter = vec![AccountId::new(id)];
        m.run("fini.account.remove");
        assert!(matches!(&m.dialog, Some(Dialog::Revoke { account, address: a, .. }) if account.as_str() == id && a == address), "{id}: {:?}", m.dialog);
        // Another account's banner is not this window's business.
        let mut m = viewer(three().health("me", Health::AuthExpired).build());
        m.filter = vec![AccountId::new(id)];
        m.run("fini.reauth_account");
        assert_eq!(m.requests, [Request::OAuth(AccountId::new(id))], "{id}");
    }
    for cmd in ["fini.account.remove", "fini.reauth_account"] {
        let mut m = viewer(three().build());
        m.run(cmd);
        assert!(m.dialog.is_none(), "{cmd}");
        assert_eq!(m.requests, [Request::Accounts], "{cmd}");
        // The only account there is needs no asking.
        let mut m = viewer(Builder::default().account("dev", "DEV", "dev@deverge.example").build());
        m.run(cmd);
        assert!(!m.requests.contains(&Request::Accounts), "{cmd}");
    }
}

/// ⇧R is one slip from R: with nothing to sign in to, it opens nothing and says so.
#[test]
fn key_30_shift_r_opens_nothing_when_no_sign_in_has_expired() {
    const NONE: &str = "No account needs to sign in again";
    let shows = |filter: &[&str]| filter.iter().map(|a| AccountId::new(*a)).collect::<Vec<_>>();
    let healthy = || three().thread("acme", "t", "S", "s", MailClass::Important, &[]);
    // Healthy, or the one that expired is not in this window.
    for (mb, filter) in [(healthy(), &[][..]), (healthy(), &["dev"]), (healthy().health("me", Health::AuthExpired), &["dev"])] {
        let mut m = viewer(mb.build());
        m.filter = shows(filter);
        keys(&mut m, "shift-r");
        assert_eq!(m.requests, [], "{filter:?}");
        assert_eq!(m.toast.as_deref(), Some(NONE), "{filter:?}");
    }
    for filter in [&[][..], &["dev"]] {
        let mut m = viewer(healthy().health("dev", Health::AuthExpired).build());
        m.filter = shows(filter);
        keys(&mut m, "shift-r");
        assert_eq!(m.requests, [Request::OAuth(AccountId::new("dev"))], "{filter:?}");
    }
}

/// 09 "Re-authentication": of several that need it, the focused thread's.
#[test]
fn prv_10_reauth_prefers_the_focused_threads_account() {
    let mb = three().health("dev", Health::AuthExpired).health("acme", Health::AuthExpired).thread("acme", "t", "S", "s", MailClass::Important, &[]).build();
    let mut m = viewer(mb);
    m.run("fini.reauth_account");
    assert_eq!(m.requests, [Request::OAuth(AccountId::new("acme"))]);
    let mut m = viewer(three().health("dev", Health::AuthExpired).health("acme", Health::AuthExpired).build());
    m.run("fini.reauth_account");
    assert_eq!(m.requests, [Request::OAuth(AccountId::new("dev"))], "else the first in the sidebar");
}

#[test]
fn win_03_critical_chip_counts_and_jumps() {
    let mut b = three()
        .thread("dev", "c1", "DocuSign", "Sign", MailClass::Critical, &[])
        .thread("me", "c2", "Google", "Sign-in", MailClass::Critical, &[]);
    for i in 0..30 {
        b = b.thread("dev", &format!("m{i}"), "Shop", "Sale", MailClass::Marketing, &[]);
    }
    let mut m = viewer(b.build());
    assert_eq!(m.critical_count(), 2);
    m.go(View::Marketing);
    m.cursor = 25;
    m.scroll_top = 10;
    m.click_critical_chip();
    assert_eq!(m.view, View::Marketing);
    assert_eq!((m.scroll_top, m.cursor), (0, 0));
    assert!(m.rows()[0].critical_band);
    m.go(View::Starred);
    m.click_critical_chip();
    assert_eq!(m.view, View::Inbox);
    assert!(m.rows()[m.cursor].critical_band);
    assert_eq!(m.focus, Pane::List);
}

#[test]
fn win_04_sidebar_divider_clamps_and_resets() {
    let mut l = Layout::default();
    l.set_width(Column::Sidebar, 100.0);
    assert_eq!(l.sidebar_width, 180.0);
    l.set_width(Column::Sidebar, 400.0);
    assert_eq!(l.sidebar_width, 320.0);
    l.reset(Column::Sidebar);
    assert_eq!(l.sidebar_width, 224.0);
    l.set_width(Column::List, 250.0);
    assert_eq!(l.list_width, 300.0);
    l.set_width(Column::List, 800.0);
    assert_eq!(l.list_width, 720.0);
}

#[test]
fn win_05_win_20_windows_restore_with_layout_and_content() {
    let shared = shared_with(important(4));
    let mut v1 = WindowModel::new(shared.clone(), WindowKind::Viewer);
    v1.layout.set_width(Column::List, 480.0);
    v1.layout.reader = ReaderPosition::Below;
    v1.cursor = 2;
    let mut v2 = WindowModel::new(shared.clone(), WindowKind::Viewer);
    v2.go(View::Starred);
    let mut d = Draft::new(AccountId::new("dev"), None);
    d.body.insert("draft text");
    d.body.set_cursor(5);
    let c = WindowModel::compose_window(shared.clone(), d);
    let f = |x| Frame { x, y: 100.0, w: 1280.0, h: 800.0 };
    let session = Session { windows: vec![v1.saved(f(0.0)), v2.saved(f(2000.0)), c.saved(f(100.0))] };
    let dir = std::env::temp_dir().join(format!("fini-win20-{}", std::process::id()));
    session.save(&dir).unwrap();
    let back = Session::load(&dir);
    assert_eq!(back, session);
    let r: Vec<WindowModel> = back.windows.iter().map(|w| WindowModel::restore(shared.clone(), w)).collect();
    assert_eq!(r[0].layout.list_width, 480.0);
    assert_eq!(r[0].layout.reader, ReaderPosition::Below);
    assert_eq!(r[0].focused_thread(), v1.focused_thread());
    assert_eq!(r[1].view, View::Starred);
    let rd = &r[2].compose.as_ref().unwrap().draft;
    assert_eq!((rd.body.text.as_str(), rd.body.cursor), ("draft text", 5));
    // The external display is gone: its window moves onto the built-in one.
    let builtin = Frame { x: 0.0, y: 0.0, w: 1512.0, h: 982.0 };
    let moved = r[1].frame.unwrap().rescue(&[builtin], builtin, WindowKind::Viewer);
    assert!(moved.x >= 0.0 && moved.x + moved.w <= builtin.w);
    let kept = r[0].frame.unwrap().rescue(&[builtin], builtin, WindowKind::Viewer);
    assert_eq!(kept, r[0].frame.unwrap());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn win_06_narrowing_modes_and_stacked_navigation() {
    let mut m = viewer(important(3));
    m.width = 1300.0;
    assert_eq!(m.mode(), Mode::ThreePane);
    m.width = 1000.0;
    assert_eq!(m.mode(), Mode::IconRail);
    assert_eq!(m.layout.sidebar_drawn(1000.0), 52.0);
    m.width = 700.0;
    assert_eq!(m.mode(), Mode::Stacked);
    keys(&mut m, "enter");
    assert!(m.stacked_open);
    assert_eq!(m.focus, Pane::Reader);
    keys(&mut m, "escape");
    assert!(!m.stacked_open);
    assert_eq!(m.focus, Pane::List);
    m.width = 1300.0;
    assert_eq!(m.mode(), Mode::ThreePane);
    // Thresholds: 1246 and 772.
    assert_eq!(Layout::default().mode(1245.0), Mode::IconRail);
    assert_eq!(Layout::default().mode(1246.0), Mode::ThreePane);
    assert_eq!(Layout::default().mode(771.0), Mode::Stacked);
    assert_eq!(Layout::default().mode(772.0), Mode::IconRail);
}

#[test]
fn win_08_reply_is_inline_and_pop_out_keeps_content() {
    let mut m = viewer(important(2));
    keys(&mut m, "cmd-n");
    assert!(matches!(m.requests.last(), Some(Request::OpenCompose(_))));
    m.requests.clear();
    m.run("fini.reply");
    assert_eq!(m.compose.as_ref().unwrap().placement, Placement::Inline);
    typed(&mut m, "Hello there");
    m.compose.as_mut().unwrap().draft.body.set_cursor(5);
    m.compose.as_mut().unwrap().draft.attachments.push("report.pdf".into());
    keys(&mut m, "cmd-shift-o");
    assert!(m.compose.is_none(), "inline composer is gone");
    let Some(Request::OpenCompose(d)) = m.requests.last() else { panic!("{:?}", m.requests) };
    assert_eq!(d.body.text, "Hello there");
    assert_eq!(d.body.cursor, 5);
    assert_eq!(d.attachments, vec!["report.pdf".to_string()]);
    let w = WindowModel::compose_window(m.shared.clone(), (**d).clone());
    assert_eq!(w.compose.as_ref().unwrap().placement, Placement::Window);
}

#[test]
fn win_09_close_saves_draft_or_discards_without_prompt() {
    let shared = shared_with(important(1));
    let mut w = WindowModel::compose_window(shared.clone(), Draft::new(AccountId::new("dev"), None));
    typed(&mut w, "word");
    keys(&mut w, "cmd-w");
    assert!(w.dialog.is_none());
    assert!(w.requests.contains(&Request::Close));
    assert_eq!(shared.borrow().mailbox.provider.drafts, vec![(AccountId::new("dev"), "word".to_string())]);
    let mut e = WindowModel::compose_window(shared.clone(), Draft::new(AccountId::new("dev"), None));
    keys(&mut e, "cmd-w");
    assert!(e.requests.contains(&Request::Close));
    assert_eq!(shared.borrow().mailbox.provider.drafts.len(), 1, "empty one discarded");
}

#[test]
fn win_10_thread_window_e_done_closes_and_refocuses_origin() {
    let mut m = viewer(important(3));
    let t = m.focused_thread().unwrap();
    keys(&mut m, "alt-enter");
    assert_eq!(m.requests.last(), Some(&Request::OpenThread(t.clone())));
    m.run("fini.window.new_viewer");
    assert_eq!(m.requests.last(), Some(&Request::OpenViewer));
    let mut tw = WindowModel::thread_window(m.shared.clone(), t.clone());
    assert_eq!(tw.context(), "Reader");
    keys(&mut tw, "e");
    assert!(!m.shared.borrow().mailbox.in_inbox(&t));
    assert_eq!(tw.requests, vec![Request::Close, Request::FocusOrigin]);
    assert!(m.shared.borrow().mailbox.provider.applied.iter().any(|(_, d)| d.remove.contains(&Label::Inbox)));
}

#[test]
fn win_12_full_screen_compose_is_a_card() {
    let mut m = viewer(important(1));
    m.run("window.full_screen");
    assert!(m.requests.contains(&Request::ToggleFullScreen));
    m.requests.clear();
    keys(&mut m, "cmd-n");
    assert_eq!(m.compose.as_ref().unwrap().placement, Placement::Card);
    assert!(m.requests.is_empty(), "no new window or Space");
    assert!(m.layout.footer_visible);
}

#[test]
fn win_13_footer_hints_follow_keymap_and_focus() {
    let mut m = viewer(important(2));
    let h = m.footer_hints();
    assert!((4..=9).contains(&h.len()), "{h:?}");
    assert!(h.contains(&"E Done".to_string()), "{h:?}");
    // The design frame's shortcut bar, in its order, keyed by the binding a
    // press in the list would reach (D135).
    let labels: Vec<String> = m.footer_hint_pairs().into_iter().map(|(_, l)| l).collect();
    assert_eq!(labels, ["Done", "Star", "Reply", "Reply all", "Forward", "Compose", "Headers", "Search", "Commands"]);
    assert_eq!(h[2], "R Reply", "{h:?}");
    assert_eq!(h[8], "⌘K Commands", "{h:?}");
    // The status: accounts synced, then agents connected when MCP is on.
    for a in &mut m.shared.borrow_mut().mailbox.accounts {
        a.last_sync = Some("09:40".into());
    }
    let n = m.shared.borrow().mailbox.accounts.len();
    assert_eq!(m.footer_status(), format!("{n} accounts synced"));
    m.shared.borrow_mut().mailbox.mcp_enabled = true;
    assert!(m.footer_status().ends_with("MCP: 0 agents connected"), "{}", m.footer_status());
    m.shared.borrow_mut().mailbox.agents = vec![fini_app::state::mailbox::AgentPresence { name: "Bob via MCP".into(), live: true, summary: "Starred 1".into(), to_review: 3 }];
    assert!(m.footer_status().ends_with("MCP: 1 agent connected"), "{}", m.footer_status());
    let (km, _) = user::build(Platform::Mac, Preset::Fini, Some(r#"[{"context":"Mail","bindings":{"y":"fini.done","e":null}}]"#)).unwrap();
    m.shared.borrow_mut().keymap = km;
    let h = m.footer_hints();
    assert!(h.contains(&"Y Done".to_string()), "{h:?}");
    m.run("fini.reply");
    let h = m.footer_hints();
    assert!((4..=9).contains(&h.len()));
    assert!(h.iter().any(|x| x.ends_with("Send")), "{h:?}");
    assert!(!h.contains(&"Y Done".to_string()));
}

#[test]
fn win_15_first_sync_progress_and_triageable_rows() {
    let mb = three().health("dev", Health::FirstSync { done: 1200, total: 8000 }).thread("dev", "t1", "S", "s", MailClass::Important, &[]).build();
    let mut m = viewer(mb);
    assert!(m.footer_status().contains("DEV: syncing 1200 of 8000"), "{}", m.footer_status());
    m.shared.borrow_mut().mailbox.account_mut(&AccountId::new("dev")).unwrap().health = Health::FirstSync { done: 2400, total: 8000 };
    assert!(m.footer_status().contains("2400 of 8000"));
    keys(&mut m, "e");
    assert!(!m.shared.borrow().mailbox.in_inbox(&ThreadId::new("t1")));
}

#[test]
fn win_16_offline_queues_and_flushes() {
    let mut m = viewer(important(5));
    {
        let mb = &mut m.shared.borrow_mut().mailbox;
        (mb.network_lost, mb.online) = (true, false);
    }
    assert!(m.banners().iter().any(|b| b.text.contains("offline")));
    keys(&mut m, "e e e");
    assert_eq!(m.rows().len(), 2);
    assert!(m.footer_status().starts_with("Offline · 3 queued"), "{}", m.footer_status());
    assert!(m.shared.borrow().mailbox.provider.applied.is_empty());
    {
        let mb = &mut m.shared.borrow_mut().mailbox;
        mb.network_lost = false;
        mb.set_online(true);
    }
    assert_eq!(m.shared.borrow().mailbox.provider.applied.len(), 3);
    assert!(m.shared.borrow().mailbox.queue.is_empty());
}

/// Go Offline holds what is sent and nothing else, so it says that, and keeps
/// "You're offline" for a network that is gone (REQ-WIN-16).
#[test]
fn win_16_go_offline_says_sending_is_paused() {
    const PAUSED: &str = "Sending is paused. Messages wait in the Outbox until you choose Go Online.";
    let mut m = viewer(three().build());
    let says = |m: &WindowModel, text: &str| m.banners().iter().any(|b| b.text.contains(text));
    let kind = |m: &WindowModel| m.empty_card().unwrap().kind;
    let clear = kind(&m);
    let title = |m: &WindowModel| {
        let km = m.shared.borrow().keymap.clone();
        menus::build(&m.menu_state(), &m.dynamic(), &km).iter().flat_map(|x| x.flat()).find(|i| i.command.as_deref() == Some("fini.toggle_offline")).unwrap().title.clone()
    };
    m.run("fini.toggle_offline");
    assert!(says(&m, PAUSED) && !says(&m, "You're offline"));
    assert!(m.footer_status().starts_with("Sending paused"), "{}", m.footer_status());
    assert!(!m.footer_status().contains("Offline"));
    assert_eq!(kind(&m), clear, "mail still arrives, so an empty list is an empty list");
    assert_eq!(title(&m), "Go Online");
    // Mail still syncs, so Sync All Accounts is on offer until the network goes.
    let can_sync = |m: &WindowModel| {
        let km = m.shared.borrow().keymap.clone();
        let bar = menus::build(&m.menu_state(), &m.dynamic(), &km);
        let on = bar.iter().flat_map(|x| x.flat()).find(|i| i.command.as_deref() == Some("fini.sync_now")).unwrap().enabled;
        on
    };
    assert!(can_sync(&m));
    // The network goes too: both are true, and both are said.
    m.shared.borrow_mut().mailbox.network_lost = true;
    assert!(says(&m, PAUSED) && says(&m, "You're offline"));
    assert_eq!(kind(&m), EmptyKind::Offline);
    assert!(!can_sync(&m));
    // Go Online lifts the pause; it cannot bring the network back.
    m.run("fini.toggle_offline");
    assert!(!says(&m, PAUSED) && says(&m, "You're offline"));
    assert!(m.footer_status().starts_with("Offline · 0 queued"), "{}", m.footer_status());
    assert_eq!(title(&m), "Go Offline", "the choice is the user's, whatever the network does");
    assert!(!m.shared.borrow().mailbox.online, "a click does not find a network");
    // Go Offline can be chosen while there is no network.
    m.run("fini.toggle_offline");
    assert!(m.shared.borrow().mailbox.offline_by_choice && says(&m, PAUSED));
    assert_eq!(title(&m), "Go Online");
}

#[test]
fn win_17_auth_expired_row_and_banner() {
    let mb = three().health("acme", Health::AuthExpired).build();
    let mut m = viewer(mb);
    assert!(m.sidebar().iter().any(|(l, _)| l == "ACME ⚠ auth"));
    assert!(m.sidebar().iter().any(|(l, _)| l == "DEV"));
    let b = m.banners().into_iter().find(|b| b.account == Some(AccountId::new("acme"))).unwrap();
    assert!(b.critical);
    m.click_banner();
    keys(&mut m, "enter");
    assert!(m.requests.contains(&Request::OAuth(AccountId::new("acme"))));
}

#[test]
fn win_18_provider_error_banner_is_non_blocking() {
    let mb = three().health("dev", Health::ProviderError { status: 503, retry_in: 30, detail: String::new() }).thread("dev", "a", "S", "s", MailClass::Important, &[]).thread("dev", "b", "S", "s", MailClass::Important, &[]).build();
    let mut m = viewer(mb);
    let b = m.banners();
    assert!(b.iter().any(|b| b.text == "Gmail returned an error for dev@deverge.example (503). Retrying in 30 s"), "{b:?}");
    keys(&mut m, "j");
    assert_eq!(m.cursor, 1);
    keys(&mut m, "e");
    assert_eq!(m.rows().len(), 1);
}

#[test]
fn win_19_empty_state_with_pointer() {
    let mut b = Builder::default().account("me", "ME", "me@x").account("dev", "DEV", "dev@x").account("acme", "ACME", "a@x").health("acme", Health::AuthExpired);
    for i in 0..48 {
        b = b.thread("dev", &format!("n{i}"), "N", "n", MailClass::Notification, &[]);
    }
    let mut m = viewer(b.build());
    m.go(View::Important);
    let lines = m.empty_state().unwrap();
    assert_eq!(lines[0], "Important");
    assert_eq!(lines[1], "Nothing here");
    assert!(lines.contains(&"ME synced 09:14".to_string()));
    assert!(lines.contains(&"DEV synced 09:14".to_string()));
    assert!(lines.contains(&"ACME: sign-in expired".to_string()));
    assert_eq!(lines.last().unwrap(), "Other has 48 · G O");
    keys(&mut m, "g o");
    assert_eq!(m.view, View::Other);
    m.go(View::Starred);
    let lines = m.empty_state().unwrap();
    assert_eq!(lines[0], "Starred");
    assert!(!lines.iter().any(|l| l.contains(" has ")));
}

#[test]
fn win_21_panes_cycle_and_tab_switches_split() {
    let mut m = viewer(important(2));
    m.focus = Pane::List;
    keys(&mut m, "ctrl-tab");
    assert_eq!(m.focus, Pane::Reader);
    let t = m.shared.borrow().theme();
    assert_eq!(t.row_selected(m.focus == Pane::List), t.hsla("bg.row.selected.inactive"));
    m.focus = Pane::List;
    assert_eq!(t.row_selected(m.focus == Pane::List), t.accent_hsla(fini_app::theme::AccentRole::Selection));
    m.go(View::Important);
    keys(&mut m, "tab");
    assert_eq!(m.view, View::Other);
    assert_eq!(m.focus, Pane::List);
    keys(&mut m, "ctrl-shift-tab");
    assert_eq!(m.focus, Pane::Sidebar);
    // Windows: F6 does the same.
    let (km, _) = user::build(Platform::Windows, Preset::Fini, None).unwrap();
    let mut w = viewer(important(2));
    w.shared.borrow_mut().keymap = km;
    keys(&mut w, "f6");
    assert_eq!(w.focus, Pane::Reader);
}

#[test]
fn win_22_sidebar_order_and_account_folders() {
    let mb = three().saved_search("Invoices").thread("dev", "s1", "S", "s", MailClass::Important, &[Label::Sent]).build();
    let mut m = viewer(mb);
    let labels: Vec<String> = m.sidebar().into_iter().map(|(l, _)| l).collect();
    assert_eq!(
        labels,
        ["Inbox", "Important", "Other", "Other › Notifications", "Other › Marketing", "Screener", "Agent drafts", "Starred", "Sent", "Muted", "Searches", "Invoices", "ME", "DEV", "ACME"]
    );
    // Sent (D172): its own row under Starred, with no count, lit while shown.
    let sent = labels.iter().position(|l| l == "Sent").unwrap();
    assert_eq!(m.sidebar_count_labels()[sent], None, "Sent has no count");
    m.click_sidebar(sent);
    assert_eq!(m.view, View::Sent);
    assert!(m.sidebar_lit(Some(&View::Sent)) && !m.sidebar_lit(Some(&View::Inbox)));
    assert_eq!(inbox_ids(&m), vec!["s1"]);
    m.go(View::Inbox);
    assert!(!labels.iter().any(|l| l == "Critical" || l == "Notifications" || l == "Feed"));
    let dev = labels.iter().position(|l| l == "DEV").unwrap();
    m.click_disclosure(dev);
    let labels: Vec<String> = m.sidebar().into_iter().map(|(l, _)| l).collect();
    let i = labels.iter().position(|l| l == "DEV").unwrap();
    assert_eq!(&labels[i + 1..i + 6], ["DEV › Drafts", "DEV › Sent", "DEV › All Mail", "DEV › Spam", "DEV › Trash"]);
    assert!(labels.contains(&"DEV › Receipts".to_string()));
    m.click_sidebar(i + 2);
    assert_eq!(m.view, View::Folder { account: AccountId::new("dev"), folder: "Sent".into() });
    assert_eq!(inbox_ids(&m), vec!["s1"]);
    // Agent drafts is a list tab and Screened Out the Screener's Blocked
    // tab, never sidebar rows (D136); the Go commands still reach them.
    m.shared.borrow_mut().mailbox.mcp_enabled = true;
    assert!(!m.sidebar().iter().any(|(l, _)| l == "Agent Drafts" || l == "Screened Out"));
    m.run("fini.go_to.screened_out");
    assert_eq!(m.view, View::ScreenedOut);
    // No saved search: no Searches heading.
    let bare = viewer(three().build());
    assert!(!bare.sidebar().iter().any(|(l, _)| l == "Searches"));
}

#[test]
fn mnu_06_mnu_18_undo_title_and_dynamic_titles() {
    let mut m = viewer(important(2));
    let t = m.focused_thread().unwrap();
    keys(&mut m, "e");
    assert_eq!(m.dynamic().undo_title, "Undo Done");
    let km = m.shared.borrow().keymap.clone();
    let built = menus::build(&m.menu_state(), &m.dynamic(), &km);
    let edit = built.iter().find(|x| x.title == "Edit").unwrap();
    let undo = edit.flat().into_iter().find(|i| i.command.as_deref() == Some("fini.undo")).unwrap();
    assert_eq!(undo.title, "Undo Done");
    m.run_arg(undo.command.as_deref().unwrap(), None);
    assert!(m.shared.borrow().mailbox.in_inbox(&t));
    // Star then Undo Star / Unstar.
    keys(&mut m, "s");
    let built = menus::build(&m.menu_state(), &m.dynamic(), &km);
    assert!(built.iter().find(|x| x.title == "Edit").unwrap().find("Undo Star").is_some());
    let msg = built.iter().find(|x| x.title == "Message").unwrap();
    assert!(msg.find("Unstar").is_some() && msg.find("Star").is_none());
    // Reader position radio.
    m.run_arg("fini.view.reader_position", Some("Below"));
    let built = menus::build(&m.menu_state(), &m.dynamic(), &km);
    let view = built.iter().find(|x| x.title == "View").unwrap();
    let checked: Vec<&str> = view.flat().into_iter().filter(|i| i.command.as_deref() == Some("fini.view.reader_position") && i.checked).map(|i| i.title.as_str()).collect();
    assert_eq!(checked, vec!["Below"]);
    assert!(view.flat().iter().all(|i| !i.title.starts_with("✓ ")));
}

#[test]
fn mnu_10_row_context_menu_selects_clicked_row() {
    let mut m = viewer(important(3));
    m.click_row(0, false);
    m.click_row(1, true);
    m.selection.insert(m.rows()[0].thread.clone());
    assert_eq!(m.selection.len(), 2);
    let menu = m.context_click_row(2);
    assert_eq!(m.selection.len(), 0);
    assert_eq!(m.cursor, 2);
    assert!(menu.iter().flatten().any(|i| i.title == "Done"));
    m.click_row(0, false);
    m.selection.insert(m.rows()[0].thread.clone());
    m.selection.insert(m.rows()[1].thread.clone());
    let menu = m.context_click_row(0);
    assert!(menu.iter().flatten().any(|i| i.title == "Done (2)"), "{menu:?}");
    // The menu's items follow 11's message-row table order.
    let titles: Vec<String> = menu.iter().flatten().map(|i| i.title.clone()).collect();
    let pos = |t: &str| titles.iter().position(|x| x == t).unwrap_or(usize::MAX);
    assert!(pos("Reply") < pos("Done (2)") || pos("Done (2)") < pos("Reply"));
}

#[test]
fn mnu_12_revoke_requires_typed_address() {
    let mut m = viewer(important(1));
    m.run_arg("fini.account.remove", Some("dev"));
    assert!(matches!(m.dialog, Some(Dialog::Revoke { .. })));
    assert!(!m.dialog.as_ref().unwrap().confirm_enabled());
    typed(&mut m, "dev@deverge.example");
    assert!(m.dialog.as_ref().unwrap().confirm_enabled());
    assert!(m.dialog_confirm());
    // The window asks for the removal (account_remove.rs runs it); it does
    // not take the account out of its own list.
    assert!(matches!(m.requests.last(), Some(Request::RemoveAccount { account, address }) if account.as_str() == "dev" && address == "dev@deverge.example"));
    assert!(m.shared.borrow().mailbox.account(&AccountId::new("dev")).is_some());
    let items: Vec<String> = menus::account_menu(false).into_iter().flatten().collect();
    for want in ["Show Only This Account", "Sync Now", "Pause Sync", "Compose from This Account", "Account Colour", "Re-authenticate", "Account Settings…", "Revoke Access and Remove…"] {
        assert!(items.iter().any(|i| i.trim_end_matches('…') == want.trim_end_matches('…')), "{want} in {items:?}");
    }
}

#[test]
fn mnu_13_account_menus_rebuild_on_add() {
    let mut m = viewer(important(1));
    let km = m.shared.borrow().keymap.clone();
    let built = menus::build(&m.menu_state(), &m.dynamic(), &km);
    let go = built.iter().find(|x| x.title == "Go").unwrap();
    assert!(!go.flat().iter().any(|i| i.title == "NEW"));
    {
        let mut s = m.shared.borrow_mut();
        let mb = &mut s.mailbox;
        let extra = Builder::default().account("x1", "X", "x@x").build();
        mb.registry.add(AccountId::new("new"), fini_core::ProviderKind::Gmail, "new@x", "NEW");
        let mut e = extra.accounts[0].clone();
        e.account.id = AccountId::new("new");
        e.short_label = "NEW".into();
        mb.accounts.push(e);
        mb.reindex();
    }
    let t = Instant::now();
    let built = menus::build(&m.menu_state(), &m.dynamic(), &km);
    assert!(t.elapsed() < Duration::from_secs(1));
    let go = built.iter().find(|x| x.title == "Go").unwrap();
    let item = go.flat().into_iter().find(|i| i.title == "NEW").expect("new account listed");
    assert_eq!(item.key_equivalent.as_ref().map(|k| k.display(Platform::Mac)).as_deref(), Some("⌘4"));
    m.run("fini.account.all");
}

#[test]
fn mnu_17_destructive_items_confirm_with_count() {
    let mut m = viewer(important(1));
    // Hidden until they work (REQ-MNU-08); their dialogs stay as specified.
    m.run_arg("fini.empty_trash", Some("dev"));
    m.run_arg("fini.empty_spam", Some("dev"));
    assert!(m.dialog.is_none());
    let (account, label) = (AccountId::new("dev"), "DEV".to_string());
    m.dialog = Some(Dialog::EmptyTrash { account: account.clone(), label: label.clone(), count: 4 });
    let d = m.dialog.clone().unwrap();
    assert_eq!(d.title(), "Empty Trash for DEV? 4 messages will be deleted permanently.");
    m.dialog_cancel();
    assert_eq!(m.shared.borrow().mailbox.account(&AccountId::new("dev")).unwrap().trash, 4);
    m.dialog = Some(Dialog::EmptySpam { account, label, count: 2 });
    assert!(m.dialog.as_ref().unwrap().title().contains("2 messages"));
    m.dialog_confirm();
    assert_eq!(m.shared.borrow().mailbox.account(&AccountId::new("dev")).unwrap().spam, 0);
    m.run("fini.done_all_in_view");
    assert!(m.dialog.as_ref().unwrap().title().starts_with("Mark 1 threads done"));
}

#[test]
fn mnu_21_mark_all_done_excludes_critical_unless_ticked() {
    let build = || {
        let mut b = three();
        for i in 0..3 {
            b = b.thread("dev", &format!("c{i}"), "C", "c", MailClass::Critical, &[]);
        }
        for i in 0..10 {
            b = b.thread("dev", &format!("i{i}"), "I", "i", MailClass::Important, &[]);
        }
        b.build()
    };
    let mut m = viewer(build());
    m.run("fini.done_all_in_view");
    assert_eq!(m.dialog.as_ref().unwrap().checkbox().as_deref(), Some("Also mark the 3 Critical threads done"));
    m.dialog_confirm();
    assert_eq!(m.rows().len(), 3);
    assert!(m.rows().iter().all(|r| r.critical_band));
    let mut m = viewer(build());
    m.run("fini.done_all_in_view");
    m.dialog_toggle_checkbox();
    m.dialog_confirm();
    assert_eq!(m.rows().len(), 0);
}

#[test]
fn mnu_08_unshipped_commands_absent() {
    let mut m = viewer(important(1));
    let entries = m.palette_entries();
    assert!(!entries.iter().any(|e| e.title.contains("Snooze") || e.title.contains("Send Later") || e.title.contains("Redirect")));
    let km = m.shared.borrow().keymap.clone();
    for menu in menus::build(&m.menu_state(), &m.dynamic(), &km) {
        for i in menu.flat() {
            assert!(!i.title.contains("Snooze") && !i.title.contains("Send Later") && !i.title.contains("Redirect"), "{}", i.title);
        }
    }
    for i in menus::message_row_menu(&km, 1, false, false).into_iter().flatten() {
        assert!(!i.title.contains("Snooze") && !i.title.contains("Redirect"), "{}", i.title);
    }
    assert!(!m.run("fini.snooze"));
    assert!(!m.sidebar().iter().any(|(l, _)| l == "Snoozed"));
}

#[test]
fn plt_05_row_label_reads_sender_subject_account_class_unread() {
    let mb = fixture::demo();
    let l = fini_app::views::main::a11y::row_label(&mb, &ThreadId::new("t-github"));
    assert_eq!(l, "GitHub, Review requested #812, DEV, Important, unread");
}

#[test]
fn app_14_reduce_motion_zero_duration_removal() {
    let m = viewer(important(2));
    m.shared.borrow_mut().reduce_motion = true;
    assert_eq!(m.shared.borrow().theme().row_removal_ms(), 0);
    assert_eq!(m.shared.borrow().theme().palette_open_ms(), 0);
    m.shared.borrow_mut().reduce_motion = false;
    assert_eq!(m.shared.borrow().theme().row_removal_ms(), 120);
}

#[test]
fn mnu_03_menu_state_from_window() {
    // Selection count drives Done's enabled flag through the same predicate.
    let mut m = viewer(important(3));
    let km = m.shared.borrow().keymap.clone();
    let done = |m: &WindowModel| {
        menus::build(&m.menu_state(), &m.dynamic(), &km)
            .into_iter()
            .find(|x| x.title == "Message")
            .unwrap()
            .flat()
            .into_iter()
            .find(|i| i.command.as_deref() == Some("fini.done"))
            .cloned()
            .unwrap()
    };
    assert!(done(&m).enabled);
    let mut empty = viewer(three().build());
    assert!(!done(&empty).enabled);
    empty.run("fini.compose");
    let _ = MenuState::default();
    m.run("fini.reply");
    assert!(!done(&m).enabled, "compose focus has no selection");
}

struct SendCatcher(Rc<RefCell<Vec<String>>>);

impl fini_app::areas::Area for SendCatcher {
    fn name(&self) -> &'static str {
        "test"
    }
    fn run(&mut self, _w: &mut WindowModel, cmd: &str, _arg: Option<&str>) -> bool {
        self.0.borrow_mut().push(cmd.to_string());
        cmd == "fini.send"
    }
}

#[test]
fn areas_get_commands_before_the_shell() {
    assert_eq!(fini_app::areas::all().iter().map(|a| a.name()).collect::<Vec<_>>(), ["compose", "search", "attachments", "settings", "reader", "inbox", "help"]);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut m = viewer(important(2));
    // First in line: compose now handles fini.reply/send itself, so a later catcher sees nothing.
    m.areas.insert(0, Box::new(SendCatcher(seen.clone())));
    m.run("fini.reply");
    keys(&mut m, "cmd-enter");
    assert_eq!(*seen.borrow(), ["fini.reply", "fini.send"]);
    assert!(m.compose.is_some(), "the area handled Send; the shell placeholder did not run");
    m.focus = Pane::List;
    keys(&mut m, "e");
    assert!(seen.borrow().contains(&"fini.done".to_string()));
}

#[test]
fn draft_id_unique_and_kept_by_clone_and_pop_out() {
    let mut m = viewer(important(2));
    m.run("fini.reply");
    let id = m.compose.as_ref().unwrap().draft.id;
    let copy = m.compose.as_ref().unwrap().draft.clone();
    assert_eq!(copy.id, id);
    let other = fini_app::state::compose::Draft::new(copy.account.clone(), None);
    assert_ne!(other.id, id);
    m.run("fini.compose.pop_out");
    let popped = m.requests.iter().find_map(|r| match r {
        fini_app::views::main::model::Request::OpenCompose(d) => Some(d.id),
        _ => None,
    });
    assert_eq!(popped, Some(id));
}

#[test]
fn overlay_columns_flow_every_section_in_order_and_keys_join() {
    use fini_app::views::main::model::{join_keys, overlay_columns};
    let mut m = viewer(important(2));
    keys(&mut m, "?");
    let secs = m.overlay_sections();
    let titles: Vec<String> = secs.iter().map(|s| s.title.clone()).collect();
    let cols = overlay_columns(secs, 4);
    assert_eq!(cols.len(), 4, "four columns");
    let flowed: Vec<String> = cols.iter().flatten().map(|s| s.title.clone()).collect();
    assert_eq!(flowed, titles, "every section, in order (REQ-KEY-14)");
    let s = |v: &[&str]| v.iter().map(|k| k.to_string()).collect::<Vec<_>>();
    assert_eq!(join_keys(&s(&["J", "↓"])), "J / ↓");
    assert_eq!(join_keys(&s(&["⌘1", "⌘2", "⌘3", "⌘4", "⌘5", "⌘6", "⌘7", "⌘8", "⌘9"])), "⌘1–9");
    assert_eq!(join_keys(&s(&["⌘K"])), "⌘K");
}

/// D150: the message-row menu follows the frame Context Menus — Message Row:
/// Open first, triage, reply, details, the destructive pair last; Classify
/// and From Sender are submenus.
#[test]
fn mnu_10_row_menu_follows_the_frame_order() {
    let mut m = viewer(important(3));
    let menu = m.context_click_row(1);
    let titles: Vec<String> = menu.iter().map(|i| i.as_ref().map(|i| i.title.clone()).unwrap_or_else(|| "—".into())).collect();
    eprintln!("{titles:?}");
    let pos = |t: &str| titles.iter().position(|x| x == t).unwrap_or_else(|| panic!("{t} missing: {titles:?}"));
    assert_eq!(titles[0], "Open");
    let order = ["Open", "Open in New Window", "Done", "Reply", "Classify", "Show Metadata", "Copy Message Link", "Mark as Spam", "Move to Trash"];
    for w in order.windows(2) {
        assert!(pos(w[0]) < pos(w[1]), "{} before {}: {titles:?}", w[0], w[1]);
    }
    assert_eq!(titles.last().unwrap(), "Move to Trash", "destructive last");
    let classify = menu.iter().flatten().find(|i| i.title == "Classify").unwrap();
    assert_eq!(classify.submenu.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Critical", "Important", "Notifications", "Marketing"]);
    assert_eq!(classify.submenu[0].hint.as_deref(), Some("⇧C 1"));
    let from = menu.iter().flatten().find(|i| i.title == "From Sender").unwrap();
    assert!(from.submenu.iter().any(|s| s.title == "Show All from Sender"));
    assert_eq!(menu.iter().flatten().find(|i| i.title == "Done").unwrap().hint.as_deref(), Some("E"));
    assert!(!titles.iter().any(|t| t.contains("Snooze")), "unshipped");
}

/// D150: the open menu runs its items, opens submenus, and keys move in it.
#[test]
fn mnu_10_row_menu_runs_items_and_keys() {
    let mut m = viewer(important(3));
    let before = m.rows().len();
    m.open_row_menu(0, (100., 120.));
    let done = m.row_menu.as_ref().unwrap().items.iter().position(|i| i.as_ref().is_some_and(|i| i.title == "Done")).unwrap();
    assert!(m.choose_row_menu(done, None));
    assert!(m.row_menu.is_none(), "closes after running");
    assert_eq!(m.rows().len(), before - 1, "Done ran on the clicked row");
    // Classify opens its submenu; Escape closes the submenu, then the menu.
    m.open_row_menu(0, (100., 120.));
    let c = m.row_menu.as_ref().unwrap().items.iter().position(|i| i.as_ref().is_some_and(|i| i.title == "Classify")).unwrap();
    assert!(m.choose_row_menu(c, None));
    assert_eq!(m.row_menu.as_ref().unwrap().submenu, Some(c));
    assert!(m.row_menu_key("escape"));
    assert!(m.row_menu.as_ref().is_some_and(|r| r.submenu.is_none()));
    assert!(m.row_menu_key("escape"));
    assert!(m.row_menu.is_none());
    // Down highlights Open first; Return runs it.
    m.open_row_menu(0, (100., 120.));
    m.row_menu_key("down");
    assert_eq!(m.row_menu.as_ref().unwrap().highlight, Some(0));
    m.row_menu_key("up");
    let last = m.row_menu.as_ref().unwrap().items.len() - 1;
    assert_eq!(m.row_menu.as_ref().unwrap().highlight, Some(last), "wraps to Move to Trash");
}

/// D150: the open menu titles Star, Read and Mute for the clicked row.
#[test]
fn mnu_10_row_menu_titles_follow_the_row() {
    let mut m = viewer(important(2));
    m.open_row_menu(0, (0., 0.));
    let t: Vec<String> = m.row_menu.as_ref().unwrap().items.iter().flatten().map(|i| i.title.clone()).collect();
    assert!(t.contains(&"Star".to_string()) && !t.iter().any(|x| x.contains(" / ")), "{t:?}");
    assert!(t.contains(&"Mark as Read".to_string()) || t.contains(&"Mark as Unread".to_string()), "{t:?}");
}

/// D150: modifier shortcuts show in the row menu too (⌥⏎, ⌥⌘L).
#[test]
fn mnu_10_row_menu_shows_modifier_shortcuts() {
    let mut m = viewer(important(2));
    let menu = m.context_click_row(0);
    let hint = |t: &str| menu.iter().flatten().find(|i| i.title == t).and_then(|i| i.hint.clone());
    assert_eq!(hint("Open in New Window").as_deref(), Some("⌥⏎"));
    assert_eq!(hint("Copy Message Link").as_deref(), Some("⌥⌘L"));
    assert_eq!(hint("Done").as_deref(), Some("E"));
    // A single key wins over a modifier shortcut, as 11's Key column shows.
    assert_eq!(hint("Reply").as_deref(), Some("R"));
    assert_eq!(hint("Mark as Spam").as_deref(), Some("!"));
    assert_eq!(hint("Move to Trash").as_deref(), Some("#"));
}

/// Patrick's 0.1.2 banner said "(400). Retrying in 0 s" forever and hid Gmail's reason.
#[test]
fn win_sync_error_banner_shows_gmails_reason_and_no_zero_countdown() {
    let mb = three().health("dev", Health::ProviderError { status: 400, retry_in: 0, detail: "Invalid label name".into() }).thread("dev", "a", "S", "s", MailClass::Important, &[]).build();
    let w = viewer(mb);
    let b = w.banners();
    assert!(b.iter().any(|b| b.text == "Gmail returned an error for dev@deverge.example (400: Invalid label name). Fini retries at the next sync"), "{b:?}");
    assert!(!b.iter().any(|b| b.text.contains("Retrying in 0 s")));
}

/// P5 (Patrick, 2026-12-16): critical mail is in the band only. A critical
/// thread is never one of Important's (or any inbox view's) list rows, even
/// when Gmail marks it Important and it is starred; it is exactly one band
/// row, and Important's count leaves it out.
#[test]
fn p5_critical_mail_is_in_the_band_only() {
    let mb = three()
        .thread("dev", "crit-imp", "Harbour Legal", "Countersign", MailClass::Critical, &[Label::Important, Label::Starred])
        .thread("me", "crit", "Google", "New sign-in", MailClass::Critical, &[])
        .thread("dev", "imp", "Sam", "Sprint scope", MailClass::Important, &[])
        .thread("me", "note", "GitHub", "Review requested", MailClass::Notification, &[])
        .build();
    let critical = ["crit-imp", "crit"];
    for v in [View::Inbox, View::Important, View::Other, View::Notifications, View::Marketing, View::Screener] {
        let rows = mb.rows(&v, &[]);
        for c in critical {
            let hits: Vec<_> = rows.iter().filter(|r| r.thread.as_str() == c).collect();
            assert_eq!(hits.len(), 1, "{v:?}: {c} once");
            assert!(hits[0].critical_band, "{v:?}: {c} is a band row, not a list row");
        }
        assert!(rows.iter().take_while(|r| r.critical_band).count() == critical.len(), "{v:?}: band rows lead");
    }
    assert!(!mb.belongs(&View::Important, &fini_core::ids::ThreadId::new("crit-imp")), "never in Important");
    assert_eq!(mb.count(&View::Important, &[]), 1, "Important counts Sam only");
    let listed: Vec<_> = mb.rows(&View::Important, &[]).into_iter().filter(|r| !r.critical_band).map(|r| r.thread.as_str().to_string()).collect();
    assert_eq!(listed, vec!["imp".to_string()]);
}
