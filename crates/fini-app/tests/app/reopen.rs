//! A Dock click after the last window closed (REQ-WIN-26, D173): the
//! viewer comes back on the running hub, as it was, and only once.

use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::View;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::ids::AccountId;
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
