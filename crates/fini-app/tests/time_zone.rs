//! Invites follow the Mac's time zone while the app runs. Alone in this
//! program, because it changes the process's `TZ`.

use fini_app::design_capture as dc;
use fini_app::integration::runtime::UiLoop;
use fini_app::reader::invite;
use gpui::TestAppContext;

#[gpui::test]
fn att_22_invites_follow_a_new_time_zone_at_once(cx: &mut TestAppContext) {
    std::env::set_var("TZ", "Australia/Melbourne");
    let shared = dc::shared_with_invite(0);
    shared.borrow_mut().live_clock = true;
    *invite::desk().borrow_mut() = invite::Desk::default();
    let zone = || invite::desk().borrow().zone().iana_name().map(String::from);
    let mut ui = UiLoop::new(fini_app::integration::hub().unwrap(), shared);
    cx.update(|cx| ui.pass(cx, 660));
    assert_eq!(zone().as_deref(), Some("Australia/Melbourne"));
    std::env::set_var("TZ", "Asia/Tokyo");
    assert!(cx.update(|cx| ui.pass(cx, 540)), "the window is drawn again");
    assert_eq!(zone().as_deref(), Some("Asia/Tokyo"));
}
