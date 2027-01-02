//! Settings › Calendar (REQ-SET-27) by clicks, with in-memory calendars:
//! no network, no real account.

use fini_app::design_capture as dc;
use fini_app::integration::offline::OfflineCalendar;
use fini_app::settings::schema::{self, Pane};
use fini_app::settings::Settings;
use fini_app::views::main::model::SharedRef;
use fini_app::views::settings::{self as sv, SettingsView};
use fini_core::ids::AccountId;
use fini_provider::calendar::Consent;
use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

struct Rig {
    vcx: VisualTestContext,
    view: WindowHandle<SettingsView>,
    shared: SharedRef,
    cal: Arc<OfflineCalendar>,
    dir: PathBuf,
}

/// Settings on the Calendar pane: Personal and Deverge connected, Client not
/// asked yet, `cal` as Client's calendar.
fn open(cx: &mut TestAppContext, name: &str, cal: OfflineCalendar) -> Rig {
    let shared = dc::shared("settings-calendar", false);
    let cal = Arc::new(cal);
    let _ = fini_app::integration::runtime::spawn(async {});
    fini_app::integration::hub().expect("the offline hub").calendars.lock().unwrap().insert(AccountId::new("client"), cal.clone());
    let dir = crate::scratch::dir().join(format!("fini-settings-calendar-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    shared.borrow().settings.save(&dir).unwrap();
    let (s2, d2) = (shared.clone(), dir.clone());
    cx.update(|cx| {
        fini_app::app::init(cx, s2);
        sv::init_in(cx, d2.clone(), d2.join("keymap.json"));
        sv::open(cx);
    });
    cx.run_until_parked();
    let view = cx.update(|cx| sv::window(cx)).expect("settings window");
    let mut vcx = VisualTestContext::from_window(view.into(), cx);
    vcx.simulate_resize(size(px(sv::WIDTH), px(1000.)));
    vcx.run_until_parked();
    Rig { vcx, view, shared, cal, dir }
}

impl Rig {
    fn click(&mut self, sel: &'static str) {
        let b = self.vcx.debug_bounds(sel).unwrap_or_else(|| panic!("`{sel}` is not drawn"));
        self.vcx.simulate_click(b.center(), Modifiers::none());
        self.settle();
    }
    fn key(&mut self, k: &str) {
        self.vcx.simulate_keystrokes(k);
        self.settle();
    }
    fn settle(&mut self) {
        for _ in 0..12 {
            crate::calendar_view::work_done();
            self.vcx.executor().advance_clock(Duration::from_millis(60));
            self.vcx.run_until_parked();
        }
    }
    fn drawn(&mut self, sel: &'static str) -> bool {
        self.vcx.debug_bounds(sel).is_some()
    }
    fn calls(&self) -> Vec<String> {
        self.cal.calls.lock().unwrap().clone()
    }
    fn on(&self, id: &str) -> bool {
        fini_app::calendar::calendar_on(&self.shared.borrow().settings, id)
    }
    fn file(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join("settings.json")).unwrap()).unwrap()
    }
}

#[gpui::test]
fn set_27_turning_an_account_on_explains_then_asks_google_once(cx: &mut TestAppContext) {
    let mut r = open(cx, "on", OfflineCalendar::new(false, vec![]));
    assert!(!r.on("client"));
    r.click("calendar-on-client");
    assert!(r.drawn("calendar-consent") && r.calls().is_empty(), "Fini explains before Google is asked");
    assert!(!r.drawn("consent-pending"), "no answer is waiting here");
    r.click("consent-continue");
    assert_eq!(r.calls(), ["consent"]);
    assert!(r.on("client") && !r.drawn("calendar-consent") && !r.drawn("consent-waiting"));
    // Off and on again needs no second permission, and other accounts stay as they were.
    r.click("calendar-on-client");
    assert!(!r.on("client") && r.on("personal"));
    assert_eq!(r.file()["calendar"]["accounts"]["client"], false);
    r.click("calendar-on-client");
    assert!(r.on("client"));
    assert_eq!(r.calls(), ["consent"], "one consent per account");
}

#[gpui::test]
fn set_27_not_now_or_a_refusal_leaves_it_off(cx: &mut TestAppContext) {
    let mut r = open(cx, "refused", OfflineCalendar::new(false, vec![]));
    r.click("calendar-on-client");
    r.click("consent-not-now");
    assert!(!r.on("client") && !r.drawn("calendar-consent") && r.calls().is_empty());
    *r.cal.consent.lock().unwrap() = Consent::Declined;
    r.click("calendar-on-client");
    r.click("consent-continue");
    assert!(!r.on("client") && r.drawn("consent-declined"));
    assert!(!r.shared.borrow().settings.account("client").unwrap().calendar_access);
    *r.cal.consent.lock().unwrap() = Consent::WrongAccount("someone@else.example".into());
    r.click("consent-try-again");
    assert!(!r.on("client") && r.drawn("consent-declined"), "another account's yes is not this one's");
    r.vcx.simulate_keystrokes("escape");
    r.vcx.run_until_parked();
    assert!(!r.drawn("consent-declined"));
}

/// Reminders that Settings › Notifications silences say so beside their
/// heading, and no row moves for it (D198).
#[gpui::test]
fn set_27_silenced_reminders_say_so(cx: &mut TestAppContext) {
    let mut r = open(cx, "silenced", OfflineCalendar::new(false, vec![]));
    let row = |r: &mut Rig| r.vcx.debug_bounds("ctl-calendar.reminders.lead_minutes").unwrap();
    assert!(!r.drawn("calendar-silenced"));
    let before = row(&mut r);
    let set = |r: &mut Rig, f: &dyn Fn(&mut Settings)| {
        f(&mut r.shared.borrow_mut().settings);
        TestAppContext::update(&mut r.vcx, |cx| cx.refresh_windows());
        r.vcx.run_until_parked();
    };
    set(&mut r, &|s| s.notify.enabled = false);
    assert!(r.drawn("calendar-silenced") && row(&mut r) == before);
    set(&mut r, &|s| s.notify.enabled = true);
    assert!(!r.drawn("calendar-silenced"));
    // An account whose calendar is off has nothing to silence.
    set(&mut r, &|s| { s.notify.accounts.insert("client".into(), false); });
    assert!(!r.drawn("calendar-silenced"));
    set(&mut r, &|s| { s.notify.accounts.insert("personal".into(), false); });
    assert!(r.drawn("calendar-silenced") && row(&mut r) == before);
}

/// The sheet in Settings answers to the keys as in a mail window: no button is
/// chosen for the user, Tab goes round them, Escape is Not now (D197).
#[gpui::test]
fn set_27_the_sheet_answers_to_enter_escape_and_tab(cx: &mut TestAppContext) {
    let mut r = open(cx, "keys", OfflineCalendar::new(false, vec![]));
    r.click("calendar-on-client");
    r.key("enter");
    assert!(r.drawn("calendar-consent") && r.calls().is_empty(), "Enter asks Google nothing by itself");
    assert!(!r.drawn("ring-consent-not-now") && !r.drawn("ring-consent-continue"));
    r.key("escape");
    assert!(!r.drawn("calendar-consent") && !r.on("client") && r.calls().is_empty());
    r.click("calendar-on-client");
    r.key("tab");
    assert!(r.drawn("ring-consent-not-now"));
    r.key("tab");
    assert!(r.drawn("ring-consent-continue"));
    r.key("enter");
    assert!(r.calls() == ["consent"] && r.on("client"));
}

/// A field in another pane was still being edited. Going to the calendar ends
/// that, so the sheet has Escape and the letters.
#[gpui::test]
fn set_27_no_field_is_edited_behind_the_sheet(cx: &mut TestAppContext) {
    let mut r = open(cx, "editing", OfflineCalendar::new(false, vec![]));
    let name = r.shared.borrow().settings.account("client").unwrap().name.clone();
    r.view.update(&mut r.vcx, |v, w, cx| v.select_pane(Pane::Accounts, w, cx)).unwrap();
    r.settle();
    r.view.update(&mut r.vcx, |v, _, cx| {
        v.editing = Some((sv::EditTarget::AccountName("client".into()), fini_app::state::text::TextBuffer::new(&name)));
        cx.notify();
    }).unwrap();
    r.key("x");
    let editing = |r: &mut Rig| r.view.update(&mut r.vcx, |v, _, _| v.editing.as_ref().map(|(_, b)| b.text.clone())).unwrap();
    assert_eq!(editing(&mut r), Some(format!("{name}x")), "the key went to the field");
    r.click("pane-calendar");
    assert_eq!(editing(&mut r), None);
    r.click("calendar-on-client");
    r.key("y");
    assert!(r.drawn("calendar-consent") && editing(&mut r).is_none());
    assert_eq!(r.view.update(&mut r.vcx, |v, _, _| v.query.text.clone()).unwrap(), "", "nor does a letter go to the search");
    r.key("escape");
    assert!(!r.drawn("calendar-consent") && r.calls().is_empty(), "Escape is Not now");
    assert_eq!(r.shared.borrow().settings.account("client").unwrap().name, format!("{name}x"), "the other pane saved it (D269)");
}

#[gpui::test]
fn set_27_removing_the_permission_forgets_it_and_the_next_on_asks_again(cx: &mut TestAppContext) {
    let mut r = open(cx, "remove", OfflineCalendar::new(false, vec![]));
    r.click("calendar-on-client");
    r.click("consent-continue");
    r.click("ctl-calendar-remove");
    r.click("opt-calendar-remove-2"); // Personal, Deverge, Client
    assert_eq!(r.calls(), ["consent", "forget"]);
    assert!(!r.on("client") && r.on("personal") && r.on("deverge"));
    r.click("calendar-on-client");
    assert!(r.drawn("calendar-consent"), "asked again");
}

#[gpui::test]
fn set_27_lead_time_menu_saves_and_restore_defaults_returns_to_15(cx: &mut TestAppContext) {
    let mut r = open(cx, "lead", OfflineCalendar::new(false, vec![]));
    let lead = |r: &Rig| r.shared.borrow().settings.calendar.reminders.lead_minutes;
    assert_eq!(lead(&r), 15);
    let c = schema::controls(Pane::Calendar).find(|c| c.key == Some("calendar.reminders.lead_minutes")).unwrap();
    assert_eq!(c.options().into_iter().map(|o| o.1).collect::<Vec<_>>(), ["5 minutes", "10 minutes", "15 minutes", "20 minutes", "30 minutes", "1 hour"]);
    r.click("ctl-calendar.reminders.lead_minutes");
    r.click("opt-calendar.reminders.lead_minutes-5");
    assert_eq!((lead(&r), r.file()["calendar"]["reminders"]["lead_minutes"].clone()), (60, 60.into()));
    assert!(!r.drawn("popup-calendar.reminders.lead_minutes"));
    r.click("ctl-calendar.reminders.at_start");
    assert!(!r.shared.borrow().settings.calendar.reminders.at_start);
    r.click("restore-defaults");
    assert!(lead(&r) == 15 && r.shared.borrow().settings.calendar.reminders.at_start);
}

/// The settings of the Calendar view work: its two switches, and the day a
/// week starts on.
#[gpui::test]
fn set_27_the_views_switches_and_week_start_work(cx: &mut TestAppContext) {
    let mut r = open(cx, "dimmed", OfflineCalendar::new(false, vec![]));
    let before = r.shared.borrow().settings.calendar.clone();
    r.click("ctl-calendar.show_in_sidebar");
    r.click("ctl-calendar.week_start");
    assert!(r.drawn("popup-calendar.week_start"));
    r.click("opt-calendar.week_start-1");
    r.click("ctl-calendar.show_declined");
    let want = fini_app::settings::model::Calendar { show_in_sidebar: false, show_declined: true, week_start: "sunday".into(), ..before };
    assert_eq!(r.shared.borrow().settings.calendar, want);
}

/// Every keyed control of the pane reads and writes a real setting, and each
/// of its options is one the settings accept.
#[gpui::test]
fn set_27_every_option_round_trips(cx: &mut TestAppContext) {
    let r = open(cx, "options", OfflineCalendar::new(false, vec![]));
    let mut s = r.shared.borrow().settings.clone();
    for c in schema::controls(Pane::Calendar) {
        let Some(key) = c.key else { continue };
        assert!(s.get(key).is_some(), "{key} exists");
        assert!(matches!(c.kind, schema::Kind::Toggle) || c.value_title(&s).is_some(), "{key}'s default is one of its options");
        for (v, _) in c.options() {
            s.set(key, v.clone()).unwrap();
            assert_eq!(s.get(key), Some(v));
        }
    }
    let _ = &r.view;
}

/// Settings stays open and untouched while the permission is given on an
/// invite's card, and while the Mac changes its time zone.
#[gpui::test]
fn set_27_an_idle_pane_follows_the_permission_and_the_time_zone(cx: &mut TestAppContext) {
    use fini_app::reader::invite::{desk, Act};
    let mut r = open(cx, "idle", OfflineCalendar::new(false, vec![]));
    let hub = fini_app::integration::hub().unwrap();
    let mut ui = fini_app::integration::runtime::UiLoop::new(hub.clone(), r.shared.clone())
        .with_calendar(fini_app::integration::runtime::CalendarLoop::new(&hub, Arc::new(fini_platform::fake::FakePlatform::default())));
    let mut idle = |r: &mut Rig| {
        for _ in 0..12 {
            TestAppContext::update(&mut r.vcx, |cx| ui.pass(cx, 0));
            crate::calendar_view::work_done();
            r.vcx.executor().advance_clock(Duration::from_millis(60));
            r.vcx.run_until_parked();
        }
        assert!(!TestAppContext::update(&mut r.vcx, |cx| ui.pass(cx, 0)), "an idle window is left alone");
    };
    let width = |r: &mut Rig, sel: &'static str| r.vcx.debug_bounds(sel).unwrap().size.width;
    idle(&mut r);
    let asks = width(&mut r, "calendar-state-client");

    let client = AccountId::new("client");
    let i = dc::INVITES[0].invite();
    let key = fini_app::reader::invite::Key::new(&client, &i);
    let who = fini_app::views::reader::invite::accounts(&r.shared, &client);
    desk().borrow_mut().click(&key, &i, &who, Act::Answer(fini_mime::invite::Answer::Yes));
    desk().borrow_mut().consent_continue();
    let shared = r.shared.clone();
    TestAppContext::update(&mut r.vcx, |cx| fini_app::views::reader::invite::kick(&shared, cx));
    idle(&mut r);
    assert!(r.on("client"));
    assert!(width(&mut r, "calendar-state-client") < asks, "Connected, not Asks Google when turned on");

    // Google drops it: the next read of the events finds out.
    fini_provider::calendar::CalendarApi::forget(&*r.cal);
    r.shared.borrow_mut().now_ms += 6 * 60_000;
    idle(&mut r);
    assert_eq!(width(&mut r, "calendar-state-client"), asks, "no longer Connected");

    let melbourne = width(&mut r, "calendar-zone");
    desk().borrow_mut().set_zone(jiff::tz::TimeZone::get("Asia/Tokyo").unwrap());
    idle(&mut r);
    assert!(width(&mut r, "calendar-zone") < melbourne, "Tokyo (JST), from macOS");
}

/// The account is removed from the main window while Settings asks about its
/// calendar: the sheet goes, and Settings has its keys back.
#[gpui::test]
fn sec_29_the_sheet_of_a_removed_account_leaves_settings_usable(cx: &mut TestAppContext) {
    let mut r = open(cx, "removed", OfflineCalendar::new(false, vec![]));
    r.click("calendar-on-client");
    assert!(r.drawn("calendar-consent"));
    r.shared.borrow_mut().settings.remove_account("client");
    r.vcx.update(|_, cx| cx.refresh_windows());
    r.settle();
    assert!(!r.drawn("calendar-consent"));
    r.key("d");
    assert_eq!(r.view.update(&mut r.vcx, |v, _, _| v.query.text.clone()).unwrap(), "d", "a letter searches again");
}
