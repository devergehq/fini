//! Shell handoffs (build-shell-usr): the account filter across relaunch
//! (REQ-TRI-03), sidebar unread counts from the live hub (REQ-TRI-28) and
//! the Ctrl-Tab pane order (10 "Focus", REQ-PRV-10's banner).

use gpui::{px, size, TestAppContext};
use fini_app::app;
use fini_app::integration::engine::Hub;
use fini_app::integration::mirror::mirror;
use fini_app::integration::runtime;
use fini_app::keymap::{Keymap, Platform, Preset, Stroke};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::{Frame, WindowKind};
use fini_app::state::mailbox::{Health, Mailbox, View};
use fini_app::state::session::Session;
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::class::MailClass;
use fini_core::ids::AccountId;
use fini_core::label::Label;
use fini_core::mail::{Address, Message};
use fini_rules::{AuthResults, MailItem};
use fini_triage::{AccountInfo, Triage};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

fn shared_with(mb: Mailbox) -> SharedRef {
    Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))))
}

fn three() -> Builder {
    Builder::default()
        .account("me", "ME", "me@personal.example")
        .account("dev", "DEV", "dev@deverge.example")
        .account("acme", "ACME", "patrick@acme.example")
}

/// A debug selector built at run time (GPUI wants `&'static str`).
fn sel(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn keys(m: &mut WindowModel, seq: &str) {
    for k in seq.split(' ') {
        m.key(Stroke::parse(k).unwrap(), Instant::now());
    }
}

fn accounts_of(m: &WindowModel) -> Vec<String> {
    let s = m.shared.borrow();
    m.rows().iter().map(|r| s.mailbox.thread(&r.thread).unwrap().account_id.to_string()).collect()
}

// ───────────────────────── REQ-TRI-03 ─────────────────────────

/// Selecting one account in the sidebar limits Important, Other and the
/// Screener to it; after quitting (session saved) and relaunching
/// (session loaded into a fresh model) the same filter is active and shown
/// in the toolbar token and the title.
#[test]
fn tri_03_sidebar_account_filter_limits_views_and_survives_relaunch() {
    let mut b = three();
    for a in ["me", "dev", "acme"] {
        b = b
            .thread(a, &format!("{a}-i"), "Ann", "Important", MailClass::Important, &[])
            .thread(a, &format!("{a}-o"), "CI", "Build", MailClass::Notification, &[])
            .thread(a, &format!("{a}-s"), "New", "Hello", MailClass::Important, &[Label::Screener]);
    }
    let shared = shared_with(b.build());
    let mut m = WindowModel::new(shared.clone(), WindowKind::Viewer);
    m.width = 1300.0;
    let dev_row = m.sidebar().iter().position(|(l, v)| l == "DEV" && v.is_none()).expect("DEV account row");
    m.click_sidebar(dev_row);
    assert_eq!(m.filter, vec![AccountId::new("dev")]);
    for v in [View::Important, View::Other, View::Screener] {
        m.go(v.clone());
        let acc = accounts_of(&m);
        assert!(!acc.is_empty(), "{v:?} has DEV mail");
        assert!(acc.iter().all(|a| a == "dev"), "{v:?}: {acc:?}");
    }
    m.go(View::Inbox);
    assert_eq!(m.filter_tokens()[0].name, "DEV");

    // Quit: the session is written; relaunch: read back into a new model.
    let dir = std::env::temp_dir().join(format!("fini-tri03-{}", std::process::id()));
    let frame = Frame { x: 0.0, y: 0.0, w: 1300.0, h: 800.0 };
    Session { windows: vec![m.saved(frame)] }.save(&dir).unwrap();
    drop(m);
    let back = Session::load(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    let r = WindowModel::restore(shared.clone(), &back.windows[0]);
    assert_eq!(r.filter, vec![AccountId::new("dev")], "same filter active after relaunch");
    assert_eq!(r.filter_tokens()[0].name, "DEV", "shown in the toolbar");
    assert_eq!(r.title(), "Inbox · DEV — Fini");
    assert!(accounts_of(&r).iter().all(|a| a == "dev"));
    // ⌘0 clears it, and that clearing persists too.
    let mut r = r;
    keys(&mut r, "cmd-0");
    assert!(r.filter.is_empty());
    assert!(r.saved(frame).filter.is_empty());
}

/// The disclosure triangle, not the name, reveals an account's folders.
#[test]
fn tri_03_account_name_filters_and_disclosure_reveals_folders() {
    let mut m = WindowModel::new(shared_with(three().build()), WindowKind::Viewer);
    let dev = m.sidebar().iter().position(|(l, _)| l == "DEV").unwrap();
    m.click_disclosure(dev);
    assert!(m.filter.is_empty(), "the triangle does not filter");
    assert!(m.sidebar().iter().any(|(l, _)| l == "DEV › Sent"));
    m.click_sidebar(dev);
    assert_eq!(m.filter, vec![AccountId::new("dev")]);
}

// ───────────────────────── REQ-TRI-28 ─────────────────────────

const NOW: i64 = 1_765_400_000_000;

fn item(account: &str, thread: &str, from: &str, subject: &str, date: i64) -> MailItem {
    let mut m = Message::fixture(&format!("{thread}-m"), thread, account);
    m.from = Address::new(None, from);
    m.subject = subject.into();
    m.date_ms = date;
    MailItem::new(m)
}

/// 2 unread critical, 7 unread important and 41 unread other threads in a
/// live `fini_triage::Triage` behind the hub.
fn counts_hub() -> Arc<Hub> {
    let mut t = Triage::with_defaults();
    for (id, name) in [("me", "Personal"), ("dev", "Deverge")] {
        let mut account = Account::new(AccountId::new(id), format!("{id}@example.com"), ProviderKind::Gmail, Ownership::Mine);
        account.display_name = name.into();
        let info = AccountInfo::new(account, name, "#3b82f6");
        t.add_account(info);
    }
    for i in 0..2 {
        let mut it = item("dev", &format!("c{i}"), "no-reply@accounts.google.com", "Security alert: new sign-in", NOW - i);
        it.auth = AuthResults::dkim_pass("accounts.google.com");
        t.ingest(it, NOW);
    }
    for i in 0..7 {
        let mut it = item("me", &format!("i{i}"), "notifications@github.com", "Review requested", NOW - 100 - i).with_header("X-GitHub-Reason", "review_requested");
        it.auth = AuthResults::dkim_pass("github.com");
        t.ingest(it, NOW);
    }
    for i in 0..41 {
        let mut it = item("dev", &format!("o{i}"), "notifications@github.com", "Run failed: CI", NOW - 1000 - i).with_header("X-GitHub-Reason", "ci_activity");
        it.auth = AuthResults::dkim_pass("github.com");
        t.ingest(it, NOW);
    }
    Hub::new(t)
}

/// The sidebar shows 2 (Critical, in `critical.text`, on the Inbox row), 7
/// and 41 against Inbox, Important and Other from
/// `live_hub() → triage.inbox.sidebar_counts()`, and marking one critical
/// thread done changes 2 to 1 in the next frame.
#[gpui::test]
fn tri_28_sidebar_counts_from_live_hub_and_done_updates_in_one_frame(cx: &mut TestAppContext) {
    // Counts only: the window opening shows the first critical thread in the
    // reader, which would mark it read (REQ-RDR-29) and change the count.
    fini_app::reader::configure(|s| s.mark_read = fini_render::readstate::MarkRead::Manually);
    let hub = counts_hub();
    runtime::install(hub.clone());
    let shared = shared_with(Mailbox::default());
    mirror(&hub, &mut shared.borrow_mut().mailbox);
    shared.borrow_mut().now_ms = NOW;
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let s3 = shared.clone();
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.run_until_parked();

    let (labels, counts, critical) = view.update(vcx, |v, _| {
        (v.model.sidebar().into_iter().map(|(l, _)| l).collect::<Vec<_>>(), v.model.sidebar_counts(), v.model.sidebar_critical())
    });
    let at = |name: &str| labels.iter().position(|l| l == name).unwrap();
    assert_eq!(critical, 2);
    assert_eq!(counts[at("Important")], Some(7));
    assert_eq!(counts[at("Other")], Some(41));
    assert_eq!(counts[at("Inbox")], Some(9), "Inbox: the band plus Important");
    assert_eq!(counts[at("Deverge")], Some(2 + 41), "per account, by the account's name (D158)");
    assert_eq!(counts[at("Personal")], Some(7));
    // Drawn: the critical count on the Inbox row, the others as counts.
    let inbox = at("Inbox");
    assert!(vcx.debug_bounds(sel(format!("sidebar-critical-{inbox}"))).is_some(), "critical count drawn");
    assert!(vcx.debug_bounds(sel(format!("sidebar-count-{}", at("Important")))).is_some());
    assert!(vcx.debug_bounds(sel(format!("sidebar-count-{}", at("Other")))).is_some());
    let token = view.update(vcx, |v, _| v.current_theme().color("critical.text"));
    assert_ne!(token, view.update(vcx, |v, _| v.current_theme().color("text.secondary")), "critical.text is its own colour");

    // Done on the first critical row: one frame later the sidebar reads 1.
    view.update(vcx, |v, cx| {
        v.model.focus = Pane::List;
        v.model.cursor = 0;
        assert!(v.model.rows()[0].critical_band);
        v.model.run("fini.done");
        cx.notify();
    });
    vcx.run_until_parked();
    assert_eq!(view.update(vcx, |v, _| v.model.sidebar_critical()), 1);
    assert!(vcx.debug_bounds(sel(format!("sidebar-critical-{inbox}"))).is_some());

    // The window goes first, then the app (GPUI 0.3 quit with a window open).
    vcx.update(|w, _| w.remove_window());
    vcx.run_until_parked();
    runtime::uninstall();
    fini_app::reader::configure(|s| s.mark_read = fini_render::readstate::MarkRead::default());
}

/// One account with 47 conversations in the inbox, 4 of them read: 1
/// critical, 1 important and 2 of the 45 other ones.
pub fn one_account_some_read() -> SharedRef {
    let mut t = Triage::with_defaults();
    let mut account = Account::new(AccountId::new("me"), "me@example.com".to_string(), ProviderKind::Gmail, Ownership::Mine);
    account.display_name = "Personal".into();
    t.add_account(AccountInfo::new(account, "Personal", "#3b82f6"));
    let mut add = |id: String, from: &str, subject: &str, reason: Option<&str>, read: bool, n: i64| {
        let mut it = item("me", &id, from, subject, NOW - n);
        if let Some(r) = reason {
            it = it.with_header("X-GitHub-Reason", r);
        }
        it.auth = AuthResults::dkim_pass(from.split_once('@').unwrap().1);
        if read {
            it.message.labels.remove(&Label::Unread);
        }
        t.ingest(it, NOW);
    };
    add("c".into(), "no-reply@accounts.google.com", "Security alert: new sign-in", None, true, 0);
    add("i".into(), "notifications@github.com", "Review requested", Some("review_requested"), true, 1);
    for i in 0..45 {
        add(format!("o{i}"), "notifications@github.com", "Run failed: CI", Some("ci_activity"), i < 2, 10 + i);
    }
    let hub = Hub::new(t);
    runtime::install(hub.clone());
    let shared = shared_with(Mailbox::default());
    mirror(&hub, &mut shared.borrow_mut().mailbox);
    shared.borrow_mut().now_ms = NOW;
    shared
}

/// "All accounts" counts unread conversations, as each account's row does:
/// with one account both rows say the same. The number itself, as drawn, is
/// `pixels_all_accounts_and_the_only_account_draw_the_same_number`.
#[gpui::test]
fn tri_28_all_accounts_is_the_sum_of_the_accounts(cx: &mut TestAppContext) {
    let shared = one_account_some_read();
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(shared, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.run_until_parked();
    vcx.simulate_accessibility_activation();
    vcx.run_until_parked();
    let tree = vcx.update(|w, _| w.debug_a11y_tree_json()).expect("a11y tree");
    let footer = view.update(vcx, |v, _| v.footer_counts());
    vcx.update(|w, _| w.remove_window());
    vcx.run_until_parked();
    runtime::uninstall();
    assert!(tree.contains("\"Personal, 43 unread\""), "the account");
    assert!(tree.contains("\"All accounts, 43 unread\""), "all accounts");
    // The footer says what the list holds, read or not.
    assert_eq!(footer, "1 important · 45 other");
}

/// Counting goes through every thread, so the first frame after a change does
/// it once, for the counts and the Critical figure together, and the frames
/// after it not at all.
#[gpui::test]
fn tri_28_a_change_is_counted_once(cx: &mut TestAppContext) {
    let hub = counts_hub();
    runtime::install(hub.clone());
    let shared = shared_with(Mailbox::default());
    mirror(&hub, &mut shared.borrow_mut().mailbox);
    shared.borrow_mut().now_ms = NOW;
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let (_view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(shared, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.run_until_parked();
    let times = || hub.triage.lock().unwrap().inbox.times_counted();
    let frame = |vcx: &mut gpui::VisualTestContext| {
        let before = times();
        vcx.update(|w, _| w.refresh());
        vcx.run_until_parked();
        times() - before
    };
    for _ in 0..3 {
        let k = hub.triage.lock().unwrap().inbox.messages().next().unwrap().0.clone();
        let star = fini_core::LabelDelta { message: k.message, add: [fini_core::Label::Starred].into(), remove: Default::default() };
        hub.triage.lock().unwrap().inbox.apply_delta(&k.account, &star);
        assert_eq!([frame(vcx), frame(vcx), frame(vcx)], [1, 0, 0]);
    }
    vcx.update(|w, _| w.remove_window());
    vcx.run_until_parked();
    runtime::uninstall();
}

/// One data path: without the integration the sidebar draws no counts and
/// no Critical figure. The shell's mailbox mirrors the hub and is never a
/// second source of numbers (docs/design/PARITY.md).
#[test]
fn tri_28_no_sidebar_counts_without_integration() {
    let mut b = three().saved_search("Invoices");
    for i in 0..2 {
        b = b.thread("dev", &format!("c{i}"), "Google", "Alert", MailClass::Critical, &[]);
    }
    let m = WindowModel::new(shared_with(b.build()), WindowKind::Viewer);
    assert_eq!(m.sidebar_critical(), 0);
    assert!(m.sidebar_counts().iter().all(Option::is_none));
    assert_eq!(m.sidebar_counts().len(), m.sidebar().len());
}

// ───────────────────────── Ctrl-Tab order ─────────────────────────

/// 10 "Focus": Ctrl-Tab cycles sidebar → list → reader → account banner,
/// so cycling from the list reaches the banner (REQ-PRV-10), and the
/// banner only joins the cycle while one is showing.
#[test]
fn prv_10_ctrl_tab_cycles_sidebar_list_reader_banner() {
    let mb = three().health("acme", Health::AuthExpired).thread("dev", "t", "S", "s", MailClass::Important, &[]).build();
    let mut m = WindowModel::new(shared_with(mb), WindowKind::Viewer);
    m.width = 1300.0;
    m.focus = Pane::Sidebar;
    let mut seen = vec![m.focus];
    for _ in 0..4 {
        keys(&mut m, "ctrl-tab");
        seen.push(m.focus);
    }
    assert_eq!(seen, vec![Pane::Sidebar, Pane::List, Pane::Reader, Pane::Banner, Pane::Sidebar]);
    keys(&mut m, "ctrl-shift-tab");
    assert_eq!(m.focus, Pane::Banner, "backwards wraps to the banner");
    // No banner: it leaves the cycle.
    let mut m = WindowModel::new(shared_with(three().thread("dev", "t", "S", "s", MailClass::Important, &[]).build()), WindowKind::Viewer);
    m.width = 1300.0;
    m.focus = Pane::Reader;
    keys(&mut m, "ctrl-tab");
    assert_eq!(m.focus, Pane::Sidebar);
}

/// The sidebar's account rows carry the account's name, as the sidebar frame
/// draws them ("Personal", "Deverge", "Client"; D158), and its address while two
/// share a name (D215). A row filters to its own account.
#[test]
fn win_sidebar_account_rows_show_the_account_name() {
    use fini_app::state::fixture::Builder;
    let mut mb = Builder::default()
        .account("me", "ME", "pat@gmail.com")
        .account("dev", "DEV", "patrick.dorival@deverge.com.au")
        .account("me2", "ME2", "pat.two@gmail.com")
        .build();
    // The names Settings shows them by: what onboarding stored before D158 (the
    // address) is no name, so two of them would both be "Personal" (D215).
    let mut settings = fini_app::settings::Settings::default();
    for a in &mb.accounts {
        settings.add_account(a.id().as_str(), fini_core::ProviderKind::Gmail, &a.account.email, &a.account.email, fini_core::Ownership::Mine);
    }
    for (a, (_, name)) in mb.accounts.iter_mut().zip(settings.shown_names()) {
        a.name = name;
    }
    let s: fini_app::views::main::model::SharedRef = std::rc::Rc::new(std::cell::RefCell::new(fini_app::views::main::model::Shared::new(
        mb,
        fini_app::keymap::Keymap::defaults(fini_app::keymap::Platform::Mac, fini_app::keymap::Preset::Fini),
    )));
    let mut w = fini_app::views::main::model::WindowModel::new(s, fini_app::state::layout::WindowKind::Viewer);
    let rows = w.sidebar();
    let accounts: Vec<(usize, String)> = rows.iter().enumerate().filter(|(i, _)| w.sidebar_account(*i).is_some()).map(|(i, (l, _))| (i, l.clone())).collect();
    let names: Vec<&str> = accounts.iter().map(|(_, l)| l.as_str()).collect();
    assert_eq!(names, ["pat@gmail.com", "Deverge", "pat.two@gmail.com"]);
    let ids: Vec<String> = accounts.iter().map(|(i, _)| w.sidebar_account(*i).unwrap().to_string()).collect();
    assert_eq!(ids, ["me", "dev", "me2"], "each row is its own account");
    w.click_sidebar(accounts[2].0);
    assert_eq!(w.filter, vec![fini_core::ids::AccountId::new("me2")]);
}
