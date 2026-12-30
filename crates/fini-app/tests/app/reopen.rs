//! A Dock click after the last window closed (REQ-WIN-26, D173): the
//! viewer comes back on the running hub, as it was, and only once.

use fini_app::app;
use fini_app::integration::runtime::open_threads;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::compose::Draft;
use fini_app::state::fixture;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::View;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::ids::AccountId;
use fini_platform::appevents::AppEvent;
use fini_platform::log::ActivityRing;
use gpui::{px, size, Entity, TestAppContext, VisualTestContext, WindowHandle};
use std::cell::RefCell;
use std::rc::Rc;

fn viewers(cx: &mut TestAppContext) -> Vec<WindowHandle<MainView>> {
    cx.update(app::viewer_windows)
}

fn main_windows(cx: &mut TestAppContext) -> usize {
    cx.update(|cx| cx.windows().into_iter().filter_map(|w| w.downcast::<MainView>()).count())
}

/// The running app with one viewer: a view other than Inbox, filtered to
/// DEV, its second row selected, resized to 1200 × 800.
fn running(cx: &mut TestAppContext) -> (SharedRef, Entity<MainView>, VisualTestContext) {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(fixture::demo(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let s3 = shared.clone();
    let handle = cx.add_window(move |window, cx| {
        let mut m = WindowModel::new(s3, WindowKind::Viewer);
        m.filter = vec![AccountId::new("dev")];
        // The first view past Inbox with two or more DEV rows, so view,
        // filter and selection all differ from a fresh viewer's.
        let v = View::SIDEBAR[1..].iter().find(|v| {
            m.view = (*v).clone();
            m.rows().iter().filter(|r| !r.critical_band).count() > 1
        });
        m.view = v.cloned().expect("a view with two DEV rows");
        let band = m.rows().iter().take_while(|r| r.critical_band).count();
        m.put_cursor(band + 1);
        MainView::new(m, None, window, cx)
    });
    let view = handle.root(cx).unwrap();
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_resize(size(px(1200.), px(800.)));
    vcx.run_until_parked();
    (shared, view, vcx)
}

/// ⌘W, File › Close Window's key, on the only viewer.
fn close_with_cmd_w(vcx: &mut VisualTestContext, cx: &mut TestAppContext) {
    vcx.simulate_keystrokes("cmd-w");
    vcx.run_until_parked();
    cx.run_until_parked();
    assert_eq!(main_windows(cx), 0, "⌘W closes the only viewer");
}

#[gpui::test]
fn win_26_dock_reopen_after_cmd_w_gives_one_viewer_on_the_same_hub(cx: &mut TestAppContext) {
    let (shared, view, mut vcx) = running(cx);
    let before = view.read_with(&vcx, |v, _| (v.model.view.clone(), v.model.filter.clone(), v.model.focused_thread()));
    assert!(before.2.is_some(), "the fixture has a selected thread to restore");
    assert!(!before.1.is_empty(), "the fixture has an account filter to restore");
    let bounds = vcx.update(|w, _| w.bounds());
    close_with_cmd_w(&mut vcx, cx);
    // The app is still running: the hub is the global's, untouched.
    let hub = cx.update(|cx| app::shared(cx));
    assert!(Rc::ptr_eq(&hub, &shared), "closing the last window keeps the hub");

    cx.update(app::reopen_main);
    cx.run_until_parked();
    let open = viewers(cx);
    assert_eq!(open.len(), 1, "a Dock click opens exactly one viewer");
    assert_eq!(main_windows(cx), 1);
    let h = open[0];
    let (same_hub, after) = h
        .read_with(cx, |v, _| (Rc::ptr_eq(&v.model.shared, &shared), (v.model.view.clone(), v.model.filter.clone(), v.model.focused_thread())))
        .unwrap();
    assert!(same_hub, "the reopened viewer runs on the running hub, not a second one");
    assert!(Rc::ptr_eq(&cx.update(|cx| app::shared(cx)), &shared), "no second hub was installed");
    assert_eq!(after, before, "the reopened viewer has the closed one's view, account filter and selection");
    let reopened = VisualTestContext::from_window(h.into(), cx).update(|w, _| w.bounds());
    assert_eq!(reopened.size, bounds.size, "the reopened viewer comes back at its saved frame");
    assert_eq!(reopened.origin, bounds.origin, "the reopened viewer comes back where it was");
}

#[gpui::test]
fn win_26_two_dock_reopens_give_one_viewer_not_two(cx: &mut TestAppContext) {
    let (_shared, _view, mut vcx) = running(cx);
    close_with_cmd_w(&mut vcx, cx);
    // Two clicks before the first window has opened (open_window is async).
    cx.update(|cx| {
        app::reopen_main(cx);
        app::reopen_main(cx);
    });
    cx.run_until_parked();
    assert_eq!(viewers(cx).len(), 1, "two reopens back to back open one viewer");
    // And a third once it is open only brings it forward.
    cx.update(app::reopen_main);
    cx.run_until_parked();
    assert_eq!(viewers(cx).len(), 1, "a reopen with a viewer open opens no second one");
    assert_eq!(main_windows(cx), 1);
}

#[gpui::test]
fn win_26_dock_reopen_with_a_viewer_open_brings_it_forward(cx: &mut TestAppContext) {
    let (shared, _view, _vcx) = running(cx);
    let first = viewers(cx)[0];
    // A thread window in front of the viewer (GPUI's test platform cannot
    // minimise; macOS restores a minimised one through the same call).
    let thread = cx.add_window(move |window, cx| {
        MainView::new(WindowModel::thread_window(shared, fini_core::ids::ThreadId::new("t1")), None, window, cx)
    });
    thread.update(cx, |_, window, _| window.activate_window()).unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.active_window()), Some(thread.into()));
    cx.update(app::reopen_main);
    cx.run_until_parked();
    assert_eq!(viewers(cx), vec![first], "the open viewer is the one brought back; none is added");
    assert_eq!(cx.update(|cx| cx.active_window()), Some(first.into()), "the viewer is made active");
}

#[gpui::test]
fn win_26_cmd_w_on_a_thread_window_closes_only_it(cx: &mut TestAppContext) {
    let (shared, _view, _vcx) = running(cx);
    let first = viewers(cx)[0];
    let thread = cx.add_window(move |window, cx| {
        MainView::new(WindowModel::thread_window(shared, fini_core::ids::ThreadId::new("t1")), None, window, cx)
    });
    let mut tcx = VisualTestContext::from_window(thread.into(), cx);
    tcx.simulate_keystrokes("cmd-w");
    tcx.run_until_parked();
    assert_eq!(main_windows(cx), 1, "⌘W closes the thread window only");
    assert_eq!(viewers(cx), vec![first], "the viewer stays open");
    assert!(cx.update(|cx| cx.global::<app::FiniGlobal>().last_viewer.is_none()), "closing a thread window is not a viewer closing");
}

// ---------------- other windows, hidden, minimised, notifications, the log ----------------

fn compose_only(cx: &mut TestAppContext) -> (fini_core::ids::ThreadId, WindowHandle<MainView>) {
    let (shared, view, mut vcx) = running(cx);
    let want = some_thread(&shared, &view, cx);
    let s = shared.clone();
    let compose = cx.add_window(move |window, cx| MainView::new(WindowModel::compose_window(s, Draft::new(AccountId::new("dev"), None)), None, window, cx));
    vcx.simulate_keystrokes("cmd-w");
    vcx.run_until_parked();
    cx.run_until_parked();
    assert!(viewers(cx).is_empty(), "the viewer is closed");
    assert_eq!(main_windows(cx), 1, "the compose window is still open");
    (want, compose)
}

/// A click on the notification for `thread`, as the boot loop passes it on.
fn click_notification(cx: &mut TestAppContext, thread: &fini_core::ids::ThreadId) {
    let key = fini_triage::ThreadKey { account: AccountId::new("dev"), thread: thread.clone() };
    cx.update(|cx| open_threads(cx, &[key]));
}

/// A thread the fixture's Inbox lists, and neither a new viewer nor the one
/// `running` closes would show by itself.
fn some_thread(shared: &SharedRef, closed: &Entity<MainView>, cx: &mut TestAppContext) -> fini_core::ids::ThreadId {
    let m = WindowModel::new(shared.clone(), WindowKind::Viewer);
    let shown = [m.focused_thread(), closed.read_with(cx, |v, _| v.model.focused_thread())];
    let row = m.rows().into_iter().rev().find(|r| !shown.contains(&Some(r.thread.clone())));
    row.expect("more mail in the fixture's Inbox").thread.clone()
}

#[gpui::test]
fn win_26_dock_click_with_only_a_compose_window_brings_the_viewer_back(cx: &mut TestAppContext) {
    let (_, compose) = compose_only(cx);
    // Two quick clicks: macOS reports each while the first window opens.
    cx.update(|cx| {
        app::on_app_event(cx, AppEvent::DockClickWithWindowShowing);
        app::on_app_event(cx, AppEvent::DockClickWithWindowShowing);
    });
    cx.run_until_parked();
    let open = viewers(cx);
    assert_eq!(open.len(), 1, "one viewer comes back");
    assert_eq!(cx.update(|cx| cx.active_window()), Some(open[0].into()), "in front");
    assert!(compose.read_with(cx, |v, _| v.model.compose.is_some()).unwrap(), "the message being written is untouched");
}

#[gpui::test]
fn win_26_dock_click_with_only_settings_brings_the_viewer_back(cx: &mut TestAppContext) {
    let (_shared, _view, mut vcx) = running(cx);
    // Its files go in a folder of the test's own, never the real settings.
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        fini_app::views::settings::init_in(cx, dir.path().into(), dir.path().join("keymap.json"));
        fini_app::views::settings::open(cx);
    });
    cx.run_until_parked();
    vcx.simulate_keystrokes("cmd-w");
    vcx.run_until_parked();
    cx.run_until_parked();
    assert!(viewers(cx).is_empty(), "the viewer is closed");
    assert_eq!(cx.windows().len(), 1, "Settings is open");
    cx.update(|cx| app::on_app_event(cx, AppEvent::DockClickWithWindowShowing));
    cx.run_until_parked();
    assert_eq!(viewers(cx).len(), 1, "the viewer comes back");
    assert_eq!(cx.windows().len(), 2, "beside Settings");
}

/// Revoke Access with every account shown opens Settings › Accounts, also when
/// Settings is already open on another pane.
#[gpui::test]
fn mnu_12_settings_open_at_accounts(cx: &mut TestAppContext) {
    use fini_app::settings::schema::Pane;
    use fini_app::views::settings as sv;
    let (_shared, _view, _vcx) = running(cx);
    let dir = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        sv::init_in(cx, dir.path().into(), dir.path().join("keymap.json"));
        sv::open_accounts(cx);
    });
    cx.run_until_parked();
    let pane = |cx: &mut TestAppContext| cx.update(|cx| sv::window(cx).unwrap().read(cx).unwrap().pane);
    assert_eq!(pane(cx), Pane::Accounts);
    cx.update(|cx| sv::window(cx).unwrap().update(cx, |v, w, cx| v.select_pane(Pane::General, w, cx)).unwrap());
    assert_eq!(pane(cx), Pane::General);
    cx.update(sv::open_accounts);
    cx.run_until_parked();
    assert_eq!(pane(cx), Pane::Accounts);
}

/// macOS brings a showing viewer forward itself; Fini must not add one, nor
/// take the front from a compose window the user is writing in.
#[gpui::test]
fn win_26_dock_click_with_a_viewer_open_changes_nothing(cx: &mut TestAppContext) {
    let (shared, _view, _vcx) = running(cx);
    let first = viewers(cx);
    let compose = cx.add_window(move |window, cx| MainView::new(WindowModel::compose_window(shared, Draft::new(AccountId::new("dev"), None)), None, window, cx));
    compose.update(cx, |_, window, _| window.activate_window()).unwrap();
    cx.run_until_parked();
    cx.update(|cx| app::on_app_event(cx, AppEvent::DockClickWithWindowShowing));
    cx.run_until_parked();
    assert_eq!(viewers(cx), first, "no second viewer");
    assert_eq!(cx.update(|cx| cx.active_window()), Some(compose.into()), "the compose window keeps the front");
}

/// With other windows showing, a Dock click brings a viewer back when none is
/// showing: every one closed or minimised. GPUI's test platform cannot
/// minimise, so this is the decision alone.
#[test]
fn win_26_a_minimised_viewer_does_not_count_as_showing() {
    assert!(app::no_viewer_showing(&[]), "all closed");
    assert!(app::no_viewer_showing(&[true]), "the only one is minimised");
    assert!(app::no_viewer_showing(&[true, true]), "both are minimised");
    assert!(!app::no_viewer_showing(&[false]), "one is showing");
    assert!(!app::no_viewer_showing(&[true, false]), "one of two is showing");
}

/// ⌘H and ⌥⌘H reach the app from the mail window, and Fini › Hide Fini and
/// Hide Others are actions the app itself handles, so they also work from
/// Settings.
#[gpui::test]
fn win_26_hide_keys_and_menu_items_hide_fini_or_the_others(cx: &mut TestAppContext) {
    let (shared, view, vcx) = running(cx);
    let mut m = WindowModel::new(shared, WindowKind::Viewer);
    m.key(fini_app::keymap::Stroke::parse("cmd-h").unwrap(), std::time::Instant::now());
    assert!(m.requests.iter().any(|r| matches!(r, fini_app::views::main::model::Request::Hide)), "⌘H asks the app to hide: {:?}", m.requests);
    m.requests.clear();
    m.key(fini_app::keymap::Stroke::parse("cmd-alt-h").unwrap(), std::time::Instant::now());
    assert!(m.requests.iter().any(|r| matches!(r, fini_app::views::main::model::Request::HideOthers)), "⌥⌘H asks for the others to hide: {:?}", m.requests);
    let _ = (view, vcx);
    let menus = cx.update(|cx| {
        app::refresh_menus(cx, &m);
        cx.get_menus()
    });
    let items: Vec<_> = menus.expect("menus").into_iter().flat_map(|m| m.items).collect();
    for (title, others) in [("Hide Fini", false), ("Hide Others", true)] {
        let action = items.iter().find_map(|i| match i {
            gpui::OwnedMenuItem::Action { name, action, .. } if name == title => Some(action),
            _ => None,
        });
        let action = action.unwrap_or_else(|| panic!("Fini › {title}"));
        assert_eq!(action.as_any().downcast_ref::<app::HideApp>(), Some(&app::HideApp { others }), "{title}");
    }
    // Hidden, then a Dock click: macOS reports no window showing.
    let before = viewers(cx);
    cx.update(|cx| app::on_app_event(cx, AppEvent::Hidden));
    cx.update(app::reopen_main);
    cx.run_until_parked();
    assert_eq!(viewers(cx), before, "the hidden viewer comes back; none is added");
}

/// A minimised viewer may be missing from macOS's front-to-back list; it
/// must not look closed, or a Dock click would open a second one.
#[gpui::test]
fn win_26_a_window_missing_from_the_front_to_back_order_still_counts(cx: &mut TestAppContext) {
    let (shared, _view, _vcx) = running(cx);
    let minimised: gpui::AnyWindowHandle = viewers(cx)[0].into();
    let front: gpui::AnyWindowHandle = cx.add_window(move |window, cx| MainView::new(WindowModel::compose_window(shared, Draft::new(AccountId::new("dev"), None)), None, window, cx)).into();
    let all = vec![minimised, front];
    assert_eq!(app::front_first(Some(vec![front]), all.clone()), [front, minimised]);
    assert_eq!(app::front_first(Some(vec![front, minimised]), all.clone()), [front, minimised], "listed once");
    assert_eq!(app::front_first(None, all.clone()), all);
}

#[gpui::test]
fn win_26_notification_click_with_no_window_opens_the_viewer_on_that_mail(cx: &mut TestAppContext) {
    notification_with_no_window(cx, false);
}

#[gpui::test]
fn win_26_a_dock_click_right_after_a_notification_click_adds_no_window(cx: &mut TestAppContext) {
    notification_with_no_window(cx, true);
}

fn notification_with_no_window(cx: &mut TestAppContext, and_dock_click: bool) {
    let (shared, view, mut vcx) = running(cx);
    let want = some_thread(&shared, &view, cx);
    drop(view);
    close_with_cmd_w(&mut vcx, cx);
    click_notification(cx, &want);
    if and_dock_click {
        cx.update(app::reopen_main);
    }
    cx.run_until_parked();
    let open = viewers(cx);
    assert_eq!(open.len(), 1, "one viewer opens");
    assert_eq!(open[0].read_with(cx, |v, _| v.model.focused_thread()).unwrap(), Some(want), "showing the mail clicked");
}

#[gpui::test]
fn win_26_notification_click_with_only_a_compose_window_leaves_it_alone(cx: &mut TestAppContext) {
    let (want, compose) = compose_only(cx);
    let state = |cx: &mut TestAppContext| compose.read_with(cx, |v, _| (v.model.focus, v.model.view.clone(), v.model.compose.is_some())).unwrap();
    let before = state(cx);
    click_notification(cx, &want);
    cx.run_until_parked();
    assert_eq!(state(cx), before, "the compose window is not switched to the mail");
    let open = viewers(cx);
    assert_eq!(open.len(), 1, "a viewer opens for it");
    assert_eq!(open[0].read_with(cx, |v, _| v.model.focused_thread()).unwrap(), Some(want));
}

/// This thread's log from now until the second value is dropped.
pub fn log_ring(dir: &std::path::Path) -> (ActivityRing, (tracing::subscriber::DefaultGuard, tracing::Dispatch)) {
    let subscriber = |ring: &ActivityRing| fini_platform::log::subscriber_with(fini_platform::log::RotatingRedactedWriter::new(dir).unwrap(), ring.clone());
    let ring = ActivityRing::new(500);
    // With a single subscriber, tracing settles a callsite's interest from
    // whichever test's thread meets it first. A second one alive stops that.
    let second = tracing::Dispatch::new(subscriber(&ActivityRing::new(1)));
    let on = tracing::subscriber::set_default(subscriber(&ring));
    (ring, (on, second))
}

pub(crate) fn window_lines(ring: &ActivityRing) -> Vec<String> {
    ring.lines().into_iter().map(|l| l.text).filter(|t| t.contains("window")).collect()
}

/// Relaunch reopens saved compose and thread windows the way it does the
/// main one; only the main window is logged as one.
#[gpui::test]
fn win_26_reopened_compose_and_thread_windows_are_not_logged_as_main_windows(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (shared, _view, _vcx) = running(cx);
    let (ring, _on) = log_ring(dir.path());
    let s = shared.clone();
    cx.update(|cx| {
        app::open_main(cx, WindowModel::compose_window(s.clone(), Draft::new(AccountId::new("dev"), None)), "launch").detach();
        app::open_main(cx, WindowModel::thread_window(s, fini_core::ids::ThreadId::new("t1")), "launch").detach();
    });
    cx.run_until_parked();
    assert_eq!(main_windows(cx), 3, "both opened");
    assert_eq!(window_lines(&ring), Vec::<String>::new());
    cx.update(|cx| app::open_main(cx, WindowModel::new(shared, WindowKind::Viewer), "launch").detach());
    cx.run_until_parked();
    let lines = window_lines(&ring);
    assert!(lines.len() == 1 && lines[0].contains("main window: opened"), "a viewer is: {lines:#?}");
}

/// Every way a main window comes and goes leaves one line with its reason,
/// and none of them says anything about the mail (REQ-WIN-26).
#[gpui::test]
fn win_26_the_log_says_why_the_main_window_came_and_went(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (ring, _on) = log_ring(dir.path());

    let (shared, view, mut vcx) = running(cx);
    let want = some_thread(&shared, &view, cx);
    view.update(&mut vcx, |v, _| {
        v.note_minimised(true, 1);
        v.note_minimised(true, 1);
        v.note_minimised(false, 1);
    });
    drop(view);
    close_with_cmd_w(&mut vcx, cx);
    cx.update(app::reopen_main);
    cx.run_until_parked();
    cx.update(|cx| {
        app::on_app_event(cx, AppEvent::Hidden);
        app::on_app_event(cx, AppEvent::Shown);
    });
    let h = viewers(cx)[0];
    assert!(VisualTestContext::from_window(h.into(), cx).simulate_close(), "the close button closes it");
    h.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
    click_notification(cx, &want);
    cx.run_until_parked();

    let lines = window_lines(&ring);
    let steps = [
        ("main window: hidden", "reason=minimised"),
        ("main window: restored", "no longer minimised"),
        ("main window: closed", "Close Window command"),
        ("Dock click with no window showing", "viewers=0"),
        ("main window: opened", "Dock click"),
        ("main window: hidden", "app hidden"),
        ("main window: restored", "app shown again"),
        ("main window: closed", "close button"),
        ("main window: opened", "notification click"),
        ("main window: brought forward", "notification click"),
    ];
    assert_eq!(lines.len(), steps.len(), "one line each: {lines:#?}");
    for (line, (what, why)) in lines.iter().zip(steps) {
        assert!(line.contains(what) && line.contains(why), "{what} / {why}: {line}");
        assert!(!line.contains(want.as_str()), "no mail in the log: {line}");
    }
}

/// The Dock-click hook goes into GPUI's own app delegate. If an upgrade
/// renames it or drops the method, this says so before a user does.
#[cfg(target_os = "macos")]
#[test]
fn win_26_gpuis_app_delegate_still_answers_dock_clicks() {
    let _links_it = gpui_platform::application as fn() -> _;
    assert!(fini_platform::appevents::answers_dock_clicks(c"GPUIApplicationDelegate"));
}
