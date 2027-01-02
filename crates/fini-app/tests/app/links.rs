//! `mailto:` links from macOS (REQ-PLT-10, REQ-CMP-50) and the default mail
//! app. Every link here goes in where `Application::on_open_urls` puts it. No
//! test reads or changes which app this Mac opens mail links with.

use fini_app::app;
use fini_app::compose;
use fini_app::integration::engine::{Hub, Integration};
use fini_app::integration::runtime::{UiLoop, UI_TICK};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::launch::links;
use fini_app::platform::default_mail;
use fini_app::settings::schema::Pane;
use fini_app::state::fixture;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::Mailbox;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_app::views::settings as sv;
use fini_platform::fake::FakePlatform;
use fini_platform::MailHandler;
use fini_triage::{AccountInfo, Triage};
use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

struct Mac {
    shared: SharedRef,
    receive: Box<dyn FnMut(Vec<String>)>,
    _dir: tempfile::TempDir,
}

/// Fini has started, with its main window open or not.
fn mac(cx: &mut TestAppContext, mailbox: Mailbox, main: bool) -> Mac {
    let m = starting(cx, mailbox);
    if main {
        main_window(cx, &m);
    }
    cx.update(links::ready);
    cx.run_until_parked();
    m
}

fn main_window(cx: &mut TestAppContext, m: &Mac) {
    let s = m.shared.clone();
    cx.add_window(move |window, cx| MainView::new(WindowModel::new(s, WindowKind::Viewer), None, window, cx));
}

/// Fini starts: its mail is there, its windows are not yet.
fn starting(cx: &mut TestAppContext, mailbox: Mailbox) -> Mac {
    let dir = tempfile::tempdir().unwrap();
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mailbox, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let (receive, queue) = links::receiver();
    let (s, d) = (shared.clone(), dir.path().to_path_buf());
    cx.update(|cx| {
        links::watch(cx, queue);
        app::init(cx, s);
        sv::init_in(cx, d.clone(), d.join("keymap.json"));
    });
    fini_app::views::compose::set_driver(Rc::new(|_| {}));
    Mac { shared, receive: Box::new(receive), _dir: dir }
}

impl Mac {
    fn link(&mut self, cx: &mut TestAppContext, urls: &[&str]) {
        (self.receive)(urls.iter().map(|u| u.to_string()).collect());
        wait(cx, Duration::from_secs(1));
    }

    /// To, Cc, Subject, Body and From of each draft.
    fn drafts(&self) -> Vec<[String; 5]> {
        let eng = compose::engine(&self.shared);
        let e = eng.borrow();
        let mut all: Vec<_> = e.composers.iter().collect();
        all.sort_by_key(|(id, _)| **id);
        all.into_iter().map(|(_, c)| [c.to.clone(), c.cc.clone(), c.subject.clone(), c.body.clone(), c.from.clone()]).collect()
    }
}

/// The app's own loop, as it runs from the start on.
fn app_loop(cx: &mut TestAppContext, m: &Mac) -> Arc<Hub> {
    let hub = Integration::new(Triage::with_defaults()).hub.clone();
    let mut ui = UiLoop::new(hub.clone(), m.shared.clone());
    cx.update(|cx| {
        cx.spawn(async move |cx| loop {
            cx.background_executor().timer(UI_TICK).await;
            cx.update(|cx| ui.pass(cx, 0));
        })
        .detach()
    });
    hub
}

/// Sync has the account now; the window gets it from there.
fn account_comes(hub: &Hub, id: &str) {
    let a = fini_core::account::Account::new(id.into(), format!("{id}@x.example"), fini_core::account::ProviderKind::Gmail, fini_core::account::Ownership::Mine);
    hub.triage.lock().unwrap().add_account(AccountInfo::new(a, id, "account.1"));
    hub.bump();
}

fn looks(cx: &mut TestAppContext) -> usize {
    cx.update(|cx| links::looks(cx))
}

fn wait(cx: &mut TestAppContext, d: Duration) {
    for _ in 0..10 {
        cx.executor().advance_clock(d / 10);
        cx.run_until_parked();
    }
}

fn windows(cx: &mut TestAppContext, kind: WindowKind) -> Vec<WindowHandle<MainView>> {
    let all: Vec<_> = cx.windows().into_iter().filter_map(|w| w.downcast::<MainView>()).collect();
    all.into_iter().filter(|w| w.read_with(cx, |v, _| v.model.kind == kind).unwrap()).collect()
}

fn in_front(cx: &mut TestAppContext) -> Option<WindowKind> {
    let w = cx.update(|cx| cx.active_window())?.downcast::<MainView>()?;
    w.read_with(cx, |v, _| v.model.kind).ok()
}

const LINK: &str = "mailto:a@x.com?cc=b@x.com&subject=Hi%20there&body=Line1%0ALine2&from=evil@x.com";

#[gpui::test]
fn plt_10_cmp_50_a_link_from_macos_opens_a_filled_window_and_sends_nothing(cx: &mut TestAppContext) {
    let mut m = mac(cx, fixture::demo(), true);
    m.link(cx, &[LINK]);
    let me = m.shared.borrow().mailbox.registry.default_compose_account().unwrap().id.clone();
    let from = m.shared.borrow().mailbox.accounts.iter().find(|a| *a.id() == me).unwrap().account.email.clone();
    assert_eq!(m.drafts(), [["a@x.com".to_string(), "b@x.com".into(), "Hi there".into(), "Line1\nLine2".into(), from]]);
    assert_eq!((windows(cx, WindowKind::Viewer).len(), windows(cx, WindowKind::Compose).len()), (1, 1));
    assert_eq!(in_front(cx), Some(WindowKind::Compose));
    wait(cx, Duration::from_secs(60));
    let eng = compose::engine(&m.shared);
    compose::tick_engine(&m.shared, &eng);
    assert!(eng.borrow().sends.is_empty(), "nothing in the Outbox after a minute");
    assert!(eng.borrow().jobs.is_empty(), "and no draft in Gmail before an edit");
}

#[gpui::test]
fn plt_10_a_link_with_no_window_open_brings_the_main_window_behind_it(cx: &mut TestAppContext) {
    let mut m = mac(cx, fixture::demo(), false);
    assert!(cx.windows().is_empty());
    m.link(cx, &[LINK]);
    assert_eq!((windows(cx, WindowKind::Viewer).len(), windows(cx, WindowKind::Compose).len()), (1, 1));
    assert_eq!(in_front(cx), Some(WindowKind::Compose));
}

/// Whether the main window is on its way at the start or after a click, a link
/// waits for it: it opens no second one, and none comes in front of the link.
#[gpui::test]
fn plt_10_a_link_waits_for_the_main_window_that_is_opening(cx: &mut TestAppContext) {
    let mut m = starting(cx, fixture::demo());
    m.link(cx, &[LINK]);
    assert!(cx.windows().is_empty(), "the start opens its windows itself");
    main_window(cx, &m);
    cx.update(links::ready);
    wait(cx, Duration::from_secs(1));
    assert_eq!((windows(cx, WindowKind::Viewer).len(), windows(cx, WindowKind::Compose).len()), (1, 1));

    let reopening = |cx: &mut TestAppContext, on| cx.update(|cx| cx.global_mut::<app::FiniGlobal>().reopening = on);
    reopening(cx, true);
    m.link(cx, &[LINK]);
    assert_eq!(windows(cx, WindowKind::Compose).len(), 1);
    reopening(cx, false);
    wait(cx, Duration::from_secs(1));
    assert_eq!((windows(cx, WindowKind::Viewer).len(), windows(cx, WindowKind::Compose).len()), (1, 2));
}

#[gpui::test]
fn plt_10_without_an_account_a_link_opens_add_account_and_is_kept(cx: &mut TestAppContext) {
    let mut m = mac(cx, Mailbox::empty(), true);
    let hub = app_loop(cx, &m);
    let adding = |cx: &mut TestAppContext| cx.update(|cx| sv::window(cx).is_some_and(|w| w.read(cx).is_ok_and(|v| v.adding.is_some())));
    m.link(cx, &[&format!("mailto:{}@x.example", "a".repeat(200_000)), "https://x.example/"]);
    assert!(!adding(cx), "a link that is not opened asks for nothing");
    m.link(cx, &[LINK]);
    wait(cx, Duration::from_secs(3));
    assert!(adding(cx));
    assert!(windows(cx, WindowKind::Compose).is_empty() && m.drafts().is_empty());

    // Closed: it does not come back by itself.
    let settings = cx.update(|cx| sv::window(cx)).unwrap();
    settings.update(cx, |_, w, _| w.remove_window()).unwrap();
    wait(cx, Duration::from_secs(60));
    assert!(!adding(cx));

    // More come while there is no account: only so many are kept.
    for i in 0..3 {
        m.link(cx, &[&format!("mailto:q{i}@x.example"), "mailto:r@x.example"]);
        wait(cx, links::WITHIN);
    }

    // The account is there: the link still is too.
    account_comes(&hub, "me");
    wait(cx, Duration::from_secs(2));
    assert_eq!(windows(cx, WindowKind::Compose).len(), links::MOST);
    assert_eq!(m.drafts()[0][0], "a@x.com");
    assert_eq!(in_front(cx), Some(WindowKind::Compose));
}

/// The accounts are in a settings file that can't be opened (D257): neither a link nor
/// New Message opens Add Account. The mail window comes, and its banner says why.
#[gpui::test]
fn set_04_add_account_does_not_open_while_the_settings_cannot_be_opened(cx: &mut TestAppContext) {
    let mut m = mac(cx, Mailbox::empty(), false);
    let _hub = app_loop(cx, &m);
    m.shared.borrow_mut().settings.unopened = true;
    m.link(cx, &[LINK]);
    wait(cx, Duration::from_secs(3));
    let adding = |cx: &mut TestAppContext| cx.update(|cx| sv::window(cx).is_some());
    assert!(!adding(cx), "a link");
    assert_eq!(windows(cx, WindowKind::Viewer).len(), 1);
    let w = windows(cx, WindowKind::Viewer)[0];
    w.update(cx, |_, w, _| w.remove_window()).unwrap();
    wait(cx, Duration::from_secs(1));
    cx.update(|cx| app::app_item(cx, "fini.compose"));
    wait(cx, Duration::from_secs(1));
    assert!(!adding(cx), "New Message");
    let said = windows(cx, WindowKind::Viewer)[0].read_with(cx, |v, _| v.model.banners()).unwrap();
    assert!(said.iter().any(|b| b.text == fini_app::settings::unread::CLOSED), "{said:?}");
    // The person may still choose it.
    cx.update(|cx| app::app_item(cx, "fini.account.add"));
    wait(cx, Duration::from_secs(1));
    assert!(adding(cx));
}

/// Fini does not wake up for a link that has nothing new to look at: with no
/// account it may wait for days.
#[gpui::test]
fn plt_10_a_link_that_waits_for_an_account_costs_nothing_and_opens_once(cx: &mut TestAppContext) {
    let mut m = mac(cx, Mailbox::empty(), true);
    let hub = app_loop(cx, &m);
    wait(cx, Duration::from_secs(60));
    assert_eq!(looks(cx), 0, "no link, nothing to look at");
    m.link(cx, &[LINK]);
    wait(cx, Duration::from_secs(60));
    let before = looks(cx);
    assert!(before <= 4, "{before} looks in the first minute");
    for _ in 0..60 {
        wait(cx, Duration::from_secs(60));
    }
    assert_eq!(looks(cx), before, "none in the next hour");
    assert!(m.drafts().is_empty());

    account_comes(&hub, "me");
    wait(cx, Duration::from_secs(1));
    let me = "me@x.example".to_string();
    assert_eq!(m.drafts(), [["a@x.com".to_string(), "b@x.com".into(), "Hi there".into(), "Line1\nLine2".into(), me]]);
    let opened = looks(cx);
    // More comes in, and nothing waits any more.
    account_comes(&hub, "other");
    wait(cx, Duration::from_secs(60));
    assert_eq!((windows(cx, WindowKind::Viewer).len(), windows(cx, WindowKind::Compose).len()), (1, 1));
    assert_eq!((m.drafts().len(), looks(cx)), (1, opened));
}

/// The accounts Settings names come from sync a moment after the start.
#[gpui::test]
fn plt_10_a_link_waits_for_the_default_account_but_not_for_ever(cx: &mut TestAppContext) {
    let mut m = mac(cx, fixture::demo(), true);
    let started = cx.executor().now();
    compose::engine(&m.shared).borrow_mut().settings.default_account = Some("late".into());
    m.shared.borrow_mut().settings.accounts.push(serde_json::from_value(serde_json::json!({"id": "late"})).unwrap());
    m.link(cx, &[LINK]);
    wait(cx, Duration::from_millis(13_900));
    assert_eq!(cx.executor().now() - started, Duration::from_millis(14_900));
    assert!(m.drafts().is_empty() && cx.update(|cx| sv::window(cx).is_none()), "it waits, and asks for no other account");
    assert!(looks(cx) <= 2, "{} looks", looks(cx));
    wait(cx, Duration::from_millis(500));
    assert_eq!(m.drafts().len(), 1, "15 s after the start");
    assert!(!m.drafts()[0][4].is_empty(), "from an account that is there");
    wait(cx, Duration::from_secs(60));
    assert_eq!((m.drafts().len(), windows(cx, WindowKind::Compose).len()), (1, 1), "once");
}

/// It comes in time: the link opens from it, and not again when the time is up.
#[gpui::test]
fn plt_10_a_link_opens_from_the_default_account_that_comes_in_time(cx: &mut TestAppContext) {
    let mut m = mac(cx, Mailbox::empty(), true);
    let hub = app_loop(cx, &m);
    compose::engine(&m.shared).borrow_mut().settings.default_account = Some("late".into());
    m.shared.borrow_mut().settings.accounts.push(serde_json::from_value(serde_json::json!({"id": "late"})).unwrap());
    account_comes(&hub, "first");
    m.link(cx, &[LINK]);
    wait(cx, Duration::from_secs(4));
    assert!(m.drafts().is_empty(), "another account is there, and it waits");
    account_comes(&hub, "late");
    wait(cx, Duration::from_secs(1));
    let from = |m: &Mac| m.drafts().into_iter().map(|d| d[4].clone()).collect::<Vec<_>>();
    assert_eq!(from(&m), ["late@x.example"]);
    wait(cx, Duration::from_secs(60));
    assert_eq!((from(&m).len(), windows(cx, WindowKind::Compose).len()), (1, 1));
}

#[gpui::test]
fn plt_10_a_page_cannot_fill_the_screen_with_windows(cx: &mut TestAppContext) {
    let mut m = mac(cx, fixture::demo(), true);
    let many: Vec<String> = (0..40).map(|i| format!("mailto:p{i}@x.example")).collect();
    // All in one delivery, and one by one.
    (m.receive)(many[..20].to_vec());
    for url in &many[20..] {
        m.link(cx, &[]);
        (m.receive)(vec![url.clone()]);
        if m.drafts().len() >= links::MOST {
            break;
        }
    }
    wait(cx, Duration::from_secs(5));
    assert_eq!(windows(cx, WindowKind::Compose).len(), links::MOST);
    let to: Vec<_> = m.drafts().into_iter().map(|d| d[0].clone()).collect();
    assert_eq!(to, ["p0@x.example", "p1@x.example", "p2@x.example", "p3@x.example", "p4@x.example"], "the first ones");
    wait(cx, links::WITHIN);
    m.link(cx, &["mailto:later@x.example"]);
    assert_eq!(windows(cx, WindowKind::Compose).len(), links::MOST + 1, "later links open again");
}

#[gpui::test]
fn plt_10_a_link_that_reaches_an_ending_fini_leaves_one_line_without_its_content(cx: &mut TestAppContext) {
    let logs = tempfile::tempdir().unwrap();
    // One waits for an account when the quit comes.
    let mut m = mac(cx, Mailbox::empty(), true);
    m.link(cx, &["mailto:first@x.example?subject=Secret"]);
    let (ring, _on) = crate::reopen::log_ring(logs.path());
    let lines = || ring.lines().into_iter().map(|l| l.text).filter(|t| t.contains("mailto")).collect::<Vec<_>>();
    assert!(cx.update(compose::quit::quit));
    assert_eq!(lines().len(), 1, "{:?}", lines());
    // macOS ends Fini a moment later, and still hands it links.
    m.shared.borrow_mut().mailbox = fixture::demo();
    m.link(cx, &["mailto:second@x.example?subject=Secret"]);
    assert!(windows(cx, WindowKind::Compose).is_empty() && m.drafts().is_empty());
    let all = lines();
    assert_eq!(all.len(), 2, "one line for each delivery: {all:?}");
    assert!(all.iter().all(|l| l.contains("Fini is ending") && !l.contains("x.example") && !l.contains("Secret")), "{all:?}");
}

// ------------------------------------------------------ the default mail app

fn handler(name: &str) -> Option<MailHandler> {
    Some(MailHandler { name: name.into(), is_fini: name == "Fini" })
}

fn button(cx: &mut TestAppContext) -> Option<(VisualTestContext, gpui::Bounds<gpui::Pixels>)> {
    let w = cx.update(|cx| sv::window(cx)).unwrap();
    let mut v = VisualTestContext::from_window(w.into(), cx);
    v.run_until_parked();
    assert!(v.debug_bounds("default-mail-app").is_some(), "the row is drawn");
    let b = v.debug_bounds("make-default-mail")?;
    Some((v, b))
}

fn menu_item(m: &Mac) -> bool {
    let w = WindowModel::new(m.shared.clone(), WindowKind::Viewer);
    let km = m.shared.borrow().keymap.clone();
    let menus = fini_app::menus::build(&w.menu_state(), &w.dynamic(), &km);
    menus[0].find("Make Fini the Default Mail App").expect("in the Fini menu").enabled
}

fn asked(p: &FakePlatform) -> usize {
    p.calls().iter().filter(|c| *c == "make_default_mail_handler").count()
}

#[gpui::test]
fn plt_10_settings_names_the_default_mail_app_and_offers_fini(cx: &mut TestAppContext) {
    let m = mac(cx, fixture::demo(), true);
    let p = Arc::new(FakePlatform::default());
    p.state.lock().unwrap().mail_handler = handler("Mail");
    let name = |m: &Mac| m.shared.borrow().default_mail.clone().map(|h| h.name);
    assert_eq!(name(&m), None);
    let system = p.clone();
    cx.update(|cx| default_mail::install(cx, system));
    cx.run_until_parked();
    assert_eq!(name(&m).as_deref(), Some("Mail"));
    assert!(menu_item(&m));
    m.shared.borrow_mut().settings.extra.insert("ui".into(), serde_json::json!({"settings_pane": Pane::General.id()}));
    cx.update(sv::open);
    cx.run_until_parked();

    let (mut v, b) = button(cx).expect("Make Default");
    assert_eq!(asked(&p), 0, "Fini never asks by itself");
    v.simulate_click(b.center(), Modifiers::none());
    v.run_until_parked();
    assert_eq!(asked(&p), 1);
    // macOS asks the user; until they answer nothing has changed.
    wait(cx, Duration::from_secs(5));
    assert!(button(cx).is_some() && menu_item(&m));
    p.state.lock().unwrap().mail_handler = handler("Fini");
    wait(cx, Duration::from_secs(2));
    assert_eq!(name(&m).as_deref(), Some("Fini"));
    assert!(button(cx).is_none(), "nothing left to offer");
    assert!(!menu_item(&m));
    let built = cx.update(|cx| cx.global::<app::FiniGlobal>().last_menus.clone()).expect("a menu bar");
    assert!(!built[0].find("Make Fini the Default Mail App").unwrap().enabled, "the menu bar on screen follows");

    // Changed in another app meanwhile: seen when Fini comes to the front.
    p.state.lock().unwrap().mail_handler = None;
    let main = windows(cx, WindowKind::Viewer)[0];
    main.update(cx, |_, w, _| w.activate_window()).unwrap();
    cx.run_until_parked();
    assert_eq!(name(&m), None);
    assert!(button(cx).is_some());
    assert_eq!(asked(&p), 1);
}

#[gpui::test]
fn mnu_08_the_menu_item_asks_macos_to_make_fini_the_default(cx: &mut TestAppContext) {
    let _m = mac(cx, fixture::demo(), true);
    let p = Arc::new(FakePlatform::default());
    let system = p.clone();
    cx.update(|cx| default_mail::install(cx, system));
    cx.run_until_parked();
    let main = windows(cx, WindowKind::Viewer)[0];
    let run = |cx: &mut TestAppContext| {
        main.update(cx, |v, window, cx| {
            v.model.run("fini.make_default_mail_app");
            v.after_change(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    run(cx);
    assert_eq!(asked(&p), 1);
    p.state.lock().unwrap().mail_handler = handler("Fini");
    wait(cx, Duration::from_secs(1));
    run(cx);
    assert_eq!(asked(&p), 1, "it is the default already");
}

/// Only a click may ask macOS, and only the app itself is connected to it.
#[test]
fn plt_10_only_main_connects_the_links_and_the_default_mail_app() {
    fn sources(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                sources(&p, out);
            } else {
                out.push((p.file_name().unwrap().to_string_lossy().into(), std::fs::read_to_string(&p).unwrap_or_default()));
            }
        }
    }
    let mut all = vec![];
    sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
    let having = |what: &str| all.iter().filter(|(_, s)| s.contains(what)).map(|(f, _)| f.clone()).collect::<Vec<_>>();
    assert_eq!(having("make_default_mail_handler("), ["default_mail.rs"]);
    assert_eq!(having("default_mail::install("), ["main.rs"]);
    let main = &all.iter().find(|(f, _)| f == "main.rs").unwrap().1;
    let at = |what: &str| main.find(what).unwrap_or_else(|| panic!("{what}"));
    assert!(at("application.on_open_urls(") < at("application.run("), "a link that starts Fini comes during the launch");
    assert!(at("links::watch(") < at("handover::when_free("));
}
