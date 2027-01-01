//! The Sync Activity window (REQ-WIN-24): ⌥⌘Y opens it from a mail window, it shows
//! each account's sync state in words and the live log feed, Copy puts both on the
//! clipboard, and ⌘W closes it. Statuses and the feed are fixtures: no sync, no network.

use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture;
use fini_app::state::layout::WindowKind;
use fini_app::views::activity::{self as av, account_block, at_bottom, copy_text, state_text, Tone};
use fini_app::views::main::model::{Request, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::AccountId;
use fini_platform::log::{ActivityLine, ActivityRing};
use fini_sync::{AccountStatus, SyncState};
use gpui::{px, Modifiers, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;

/// 02:03:04 UTC on the design day; 13:03:04 at UTC+11.
const T: i64 = 1_796_954_584_000;
const TZ: i32 = 660;

fn st(state: SyncState) -> AccountStatus {
    AccountStatus { state, ..Default::default() }
}

#[test]
fn win_24_state_text_names_every_state() {
    let cases: Vec<(AccountStatus, &str, Tone)> = vec![
        (st(SyncState::Syncing), "Syncing", Tone::Busy),
        (st(SyncState::Ok), "Up to date", Tone::Fine),
        (st(SyncState::FullResync { pages_done: 3, messages_fetched: 1204 }), "Catching up", Tone::Busy),
        (st(SyncState::Offline), "Offline", Tone::Warning),
        (st(SyncState::NeedsReauth { testing_hint: false }), "Needs sign-in", Tone::Error),
        (st(SyncState::Error { reason: "400 Invalid request".into() }), "Error: 400 Invalid request", Tone::Error),
        (st(SyncState::ClientInvalid { code: "invalid_client".into() }), "Error: OAuth client invalid (invalid_client)", Tone::Error),
        (st(SyncState::BlockedByAdmin { code: "admin_policy_enforced".into(), conditional_access: false }), "Error: blocked by your admin (admin_policy_enforced)", Tone::Error),
    ];
    for (s, want, tone) in cases {
        assert_eq!(state_text(&s, TZ), (want.to_string(), tone), "{:?}", s.state);
    }
}

#[test]
fn win_24_rate_limited_says_when_it_retries() {
    let s = AccountStatus { state: SyncState::Syncing, catching_up: true, next_due_ms: Some(T as u64), ..Default::default() };
    assert_eq!(state_text(&s, TZ), ("Rate limited, retrying at 13:03:04".to_string(), Tone::Warning));
    let soon = AccountStatus { catching_up: true, ..Default::default() };
    assert_eq!(state_text(&soon, TZ).0, "Rate limited, retrying soon");
    // A wait of a few seconds is not worth a mention.
    let short = AccountStatus { short_wait: true, ..s.clone() };
    assert_eq!(state_text(&short, TZ), ("Syncing".to_string(), Tone::Busy));
    // An auth or provider error outranks backing off.
    let err = AccountStatus { state: SyncState::Error { reason: "403 Insufficient Permission".into() }, catching_up: true, ..Default::default() };
    assert_eq!(state_text(&err, TZ).0, "Error: 403 Insufficient Permission");
}

#[test]
fn win_24_account_block_rows() {
    let s = AccountStatus {
        state: SyncState::FullResync { pages_done: 7, messages_fetched: 3_480 },
        pending: 2,
        catching_up: false,
        last_ok_ms: Some((T - 95_000) as u64),
        next_due_ms: Some((T + 25_000) as u64),
        set_aside: 40,
        ..Default::default()
    };
    let b = account_block(&AccountId::new("google-1"), "Deverge", &s, T, TZ);
    assert_eq!(b.state, "Catching up");
    let rows: Vec<(&str, &str)> = b.rows.iter().map(|(k, v)| (*k, v.as_str())).collect();
    assert_eq!(
        rows,
        [
            ("Last synced", "1 min ago"),
            ("Next sync", "in 25 s (13:03:29)"),
            ("Full sync", "3,480 messages fetched, 7 pages"),
            ("Outbox", "2 pending"),
            ("Set aside", "40 refused"),
        ]
    );
    let fresh = account_block(&AccountId::new("g"), "G", &AccountStatus::default(), T, TZ);
    assert_eq!(fresh.rows.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>(), ["not yet", "—", "empty", "none"]);
    let reauth = account_block(&AccountId::new("g"), "G", &st(SyncState::NeedsReauth { testing_hint: false }), T, TZ);
    assert_eq!(reauth.rows[1].1, "waits for you");
}

/// A first sync in progress shows how far it has got, of the mailbox's total (REQ-PRV-42).
#[test]
fn win_24_prv_42_first_sync_row() {
    let s = AccountStatus { first_sync: Some((1_240, 8_000)), ..Default::default() };
    let b = account_block(&AccountId::new("google-1"), "Deverge", &s, T, TZ);
    assert!(b.rows.iter().any(|(k, v)| *k == "First sync" && v == "1,240 of 8,000"), "{:?}", b.rows);
    let done = account_block(&AccountId::new("google-1"), "Deverge", &AccountStatus::default(), T, TZ);
    assert!(!done.rows.iter().any(|(k, _)| *k == "First sync"));
}

#[test]
fn win_24_feed_follows_only_at_the_bottom() {
    assert!(at_bottom(0.0, 0.0), "a feed that does not scroll follows");
    assert!(at_bottom(-400.0, 400.0));
    assert!(at_bottom(-398.0, 400.0));
    assert!(!at_bottom(-200.0, 400.0), "scrolled up to read: stays put");
}

#[test]
fn win_24_sync_activity_command_asks_for_the_window() {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(fixture::demo(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let mut m = WindowModel::new(shared, WindowKind::Viewer);
    assert!(m.run("fini.window.sync_activity"));
    assert_eq!(m.requests, [Request::SyncActivity]);
}

fn line(at_ms: i64, level: tracing::Level, target: &str, text: &str) -> ActivityLine {
    ActivityLine { at_ms, level, target: target.into(), text: text.into() }
}

fn fixture_ring() -> ActivityRing {
    let ring = ActivityRing::new(100);
    ring.push(line(T - 9_000, tracing::Level::INFO, "fini_sync::engine", "sync: cycle account=dev state=ok ms=812 pending=0"));
    ring.push(line(T - 4_000, tracing::Level::WARN, "fini_sync::engine", "sync: label refused, changes needing it set aside account=acme label=fini/class/critical status=400 Invalid request"));
    ring.push(line(T, tracing::Level::WARN, "fini_sync::engine", "sync: cycle failed account=acme error=RateLimited { retry_after_ms: None }"));
    ring
}

fn statuses() -> av::StatusSource {
    Rc::new(|_| {
        vec![
            (AccountId::new("dev"), AccountStatus { state: SyncState::Ok, last_ok_ms: Some((T - 12_000) as u64), next_due_ms: Some((T + 48_000) as u64), ..Default::default() }),
            (AccountId::new("acme"), AccountStatus { state: SyncState::Syncing, catching_up: true, next_due_ms: Some((T + 30_000) as u64), pending: 3, set_aside: 1, ..Default::default() }),
        ]
    })
}

struct Opened<'a> {
    main: gpui::Entity<MainView>,
    vcx: &'a mut VisualTestContext,
}

fn open_main(cx: &mut TestAppContext) -> Opened<'_> {
    let mut s = Shared::new(fixture::demo(), Keymap::defaults(Platform::Mac, Preset::Fini));
    s.now_ms = T;
    s.tz_offset_min = TZ;
    let shared: SharedRef = Rc::new(RefCell::new(s));
    let s2 = shared.clone();
    cx.update(|cx| {
        app::init(cx, s2);
        av::set_sources(cx, statuses(), fixture_ring());
    });
    let s3 = shared.clone();
    let (main, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    vcx.run_until_parked();
    Opened { main, vcx }
}

fn sel(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

#[gpui::test]
fn win_24_cmd_alt_y_opens_one_window_beside_its_origin(cx: &mut TestAppContext) {
    let mut o = open_main(cx);
    let main_bounds = o.vcx.update(|w, _| w.bounds());
    o.vcx.simulate_keystrokes("cmd-alt-y");
    o.vcx.run_until_parked();
    assert!(o.main.read_with(o.vcx, |v, _| v.model.ran.contains(&"fini.window.sync_activity".to_string())));
    let h = o.vcx.update(|_, cx| av::window(cx)).expect("Sync Activity opened");
    let mut avcx = VisualTestContext::from_window(h.into(), o.vcx);
    let b = avcx.update(|w, _| w.bounds());
    assert_eq!(b.origin.x, main_bounds.origin.x + px(av::CASCADE), "opens beside the window it came from");
    assert_eq!(b.origin.y, main_bounds.origin.y + px(av::CASCADE));
    // A second ⌥⌘Y brings the same window forward.
    o.vcx.simulate_keystrokes("cmd-alt-y");
    o.vcx.run_until_parked();
    assert_eq!(o.vcx.update(|_, cx| av::window(cx)), Some(h));
    assert_eq!(o.vcx.update(|_, cx| cx.windows().len()), 2);
    // Close Window closes it; its key is the menu bar's (D252).
    avcx.dispatch_action(fini_app::app::WindowItem { id: "window.close".into() });
    avcx.run_until_parked();
    assert_eq!(o.vcx.update(|_, cx| cx.windows().len()), 1);
}

#[gpui::test]
fn win_24_window_draws_status_and_feed_and_copies_both(cx: &mut TestAppContext) {
    let _o = open_main(cx);
    cx.update(|cx| av::open(cx, None));
    cx.run_until_parked();
    let h = cx.update(|cx| av::window(cx)).expect("Sync Activity opened");
    let mut avcx = VisualTestContext::from_window(h.into(), cx);
    avcx.simulate_resize(gpui::size(px(av::WIDTH), px(av::HEIGHT)));
    avcx.run_until_parked();
    for s in ["activity-root", "activity-status", "activity-account-0", "activity-account-1", "activity-feed", "activity-copy"] {
        assert!(avcx.debug_bounds(sel(s)).is_some(), "{s} drawn");
    }
    let blocks = h.update(&mut avcx, |v, _, cx| v.blocks(cx)).unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks.iter().map(|b| b.state.as_str()).collect::<Vec<_>>(), ["Up to date", "Rate limited, retrying at 13:03:34"]);
    let copy = avcx.debug_bounds("activity-copy").unwrap();
    avcx.simulate_click(copy.center(), Modifiers::none());
    avcx.run_until_parked();
    let clip = cx.read_from_clipboard().and_then(|c| c.text()).expect("copied text");
    let want = copy_text(&blocks, &fixture_ring().lines(), TZ);
    assert_eq!(clip, want);
    assert!(clip.contains("Rate limited, retrying at 13:03:34"), "{clip}");
    assert!(clip.contains("13:03:00 WARN  fini_sync::engine: sync: label refused"), "{clip}");
    assert!(clip.ends_with("13:03:04 WARN  fini_sync::engine: sync: cycle failed account=acme error=RateLimited { retry_after_ms: None }\n"), "{clip}");
}

/// The design-capture scene draws headless before anything screenshots it.
#[gpui::test]
fn win_24_capture_scene_renders_headless(cx: &mut TestAppContext) {
    let shared: SharedRef = fini_app::design_capture::shared("sync-activity", false);
    cx.update(|cx| {
        app::init(cx, shared.clone());
        fini_app::design_capture::sync_activity(cx);
        av::open(cx, None);
    });
    cx.run_until_parked();
    let h = cx.update(|cx| av::window(cx)).expect("Sync Activity opened");
    let mut avcx = VisualTestContext::from_window(h.into(), cx);
    avcx.simulate_resize(gpui::size(px(av::WIDTH), px(av::HEIGHT)));
    avcx.run_until_parked();
    for s in ["activity-account-0", "activity-account-1", "activity-account-2", "activity-feed", "activity-copy"] {
        assert!(avcx.debug_bounds(sel(s)).is_some(), "{s} drawn");
    }
    let blocks: Vec<(String, String)> = h.update(&mut avcx, |v, _, cx| v.blocks(cx)).unwrap().into_iter().map(|b| (b.name, b.state)).collect();
    // In the sidebar's order, whatever it is (the mirror's account order is
    // fini-dogfood-bugs' to settle), each account named with its own state.
    let state = |id: &str| match id {
        "personal" => ("Personal", "Catching up"),
        "deverge" => ("Deverge", "Up to date"),
        _ => ("Client", "Rate limited, retrying at 09:41:25"),
    };
    let want: Vec<(String, String)> = shared.borrow().mailbox.accounts.iter().map(|a| state(a.id().as_str())).map(|(a, b)| (a.to_string(), b.to_string())).collect();
    assert_eq!(blocks, want, "named, in the sidebar's order");
}
