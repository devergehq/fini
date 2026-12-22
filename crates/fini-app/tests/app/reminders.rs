//! Invite banners and meeting reminders (REQ-SET-28), with a fake clock, the
//! fake platform and an in-memory calendar. Nothing reaches macOS or Google.

use fini_app::calendar::{Arrived, Center, Post};
use fini_app::design_capture::{self as dc, INVITES};
use fini_app::integration::offline::OfflineCalendar;
use fini_app::integration::runtime::CalendarLoop;
use fini_app::settings::Settings;
use fini_app::views::main::model::SharedRef;
use fini_app::views::main::MainView;
use fini_core::ids::{AccountId, ThreadId};
use fini_core::HumanCaller;
use fini_platform::fake::FakePlatform;
use fini_platform::UserNotification;
use fini_provider::calendar::{CalendarError, CalendarEvent, Response, Upcoming};
use gpui::TestAppContext;
use std::sync::Arc;
use std::time::Duration;

fn at(s: &str) -> i64 {
    s.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

/// A Melbourne wall-clock time on 22 Dec 2026.
fn clock(hm: &str) -> i64 {
    at(&format!("2026-12-22T{hm}:00+11:00"))
}

fn meeting(id: &str, start: &str) -> Upcoming {
    let s = clock(start);
    Upcoming {
        id: id.into(),
        title: "Design review: onboarding".into(),
        start_ms: s,
        end_ms: s + 3_600_000,
        organizer: "Kenji Abe".into(),
        guests: 5,
        location: String::new(),
        declined: false,
        accepted: true,
        join: Some(("Google Meet".into(), "https://meet.google.com/abc-defg-hij".into())),
    }
}

fn settings() -> Settings {
    let mut s = dc::settings("inbox", false);
    for a in &mut s.accounts {
        a.calendar_access = a.id == "client";
    }
    s
}

fn center(events: Vec<Upcoming>, s: &Settings) -> Center {
    let mut c = Center::default();
    let asked = c.refresh(clock("08:00"), s);
    assert_eq!(asked.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["client"], "only accounts with the permission are read");
    c.loaded(&AccountId::new("client"), events);
    c
}

/// Every minute from `from` to `to`: when each reminder was posted.
fn run(c: &mut Center, s: &Settings, from: &str, to: &str) -> Vec<(String, UserNotification)> {
    let mut out = vec![];
    let mut now = clock(from);
    while now <= clock(to) {
        for n in c.due(now, s, &dc::melbourne()) {
            let t = jiff::Timestamp::from_millisecond(now).unwrap().to_zoned(dc::melbourne());
            out.push((format!("{:02}:{:02}", t.hour(), t.minute()), n));
        }
        now += 60_000;
    }
    out
}

fn times(v: &[(String, UserNotification)]) -> Vec<&str> {
    v.iter().map(|x| x.0.as_str()).collect()
}

#[test]
fn set_28_reminds_at_the_lead_time_and_at_the_start() {
    let s = settings();
    let r = run(&mut center(vec![meeting("m", "10:30")], &s), &s, "09:00", "12:00");
    assert_eq!(times(&r), ["10:15", "10:30"]);
    let (lead, start) = (&r[0].1, &r[1].1);
    assert_eq!(lead.title, "Design review: onboarding");
    assert_eq!(lead.subtitle.as_deref(), Some("In 15 min · Client"));
    assert_eq!(lead.body, "10:30 – 11:30 am · Google Meet · Kenji Abe + 4");
    let labels = |n: &UserNotification| n.actions.iter().map(|a| a.label.clone()).collect::<Vec<_>>();
    assert_eq!(labels(lead), ["Join Google Meet", "Snooze 5 min"]);
    assert_eq!((start.subtitle.as_deref(), labels(start)), (Some("Starting now · Client"), vec!["Join Google Meet".to_string()]));
    assert_eq!(lead.id, start.id, "the start takes the earlier banner's place");
}

#[test]
fn set_28_follows_the_settings() {
    let mut s = settings();
    for (lead, first) in [(5, "10:25"), (10, "10:20"), (20, "10:10"), (30, "10:00"), (60, "09:30")] {
        s.calendar.reminders.lead_minutes = lead;
        assert_eq!(times(&run(&mut center(vec![meeting("m", "10:30")], &s), &s, "09:00", "11:00")), [first, "10:30"]);
    }
    s.calendar.reminders.at_start = false;
    assert_eq!(times(&run(&mut center(vec![meeting("m", "10:30")], &s), &s, "09:00", "11:00")), ["09:30"]);
    let (mut no, mut maybe) = (meeting("no", "10:30"), meeting("maybe", "10:30"));
    (no.declined, no.accepted, maybe.accepted) = (true, false, false);
    assert_eq!(run(&mut center(vec![no.clone(), maybe.clone()], &s), &s, "09:00", "11:00").len(), 1, "declined never reminds");
    s.calendar.reminders.scope = "accepted".into();
    assert!(run(&mut center(vec![no, maybe], &s), &s, "09:00", "11:00").is_empty());
    let mut c = center(vec![meeting("m", "10:30")], &s);
    s.calendar.reminders.enabled = false;
    assert!(run(&mut c, &s, "09:00", "11:00").is_empty());
}

#[test]
fn set_28_an_account_turned_off_is_not_read_and_does_not_remind() {
    let mut s = settings();
    let mut c = center(vec![meeting("m", "10:30")], &s);
    s.calendar.accounts.insert("client".into(), false);
    assert!(c.refresh(clock("08:06"), &s).is_empty());
    c.loaded(&AccountId::new("client"), vec![meeting("m", "10:30")]);
    assert!(run(&mut c, &s, "09:00", "11:00").is_empty(), "a read that was already out is dropped");
}

#[test]
fn set_28_late_moved_and_snoozed_meetings() {
    let s = settings();
    // Woken at 10:22: the time that is left, not the lead time.
    let r = run(&mut center(vec![meeting("m", "10:30")], &s), &s, "10:22", "10:22");
    assert_eq!(r[0].1.subtitle.as_deref(), Some("In 8 min · Client"));
    // Woken long after it began: nothing.
    assert!(run(&mut center(vec![meeting("m", "10:30")], &s), &s, "10:40", "11:00").is_empty());
    // Moved after its reminder: it reminds for the new time.
    let mut c = center(vec![meeting("m", "10:30")], &s);
    assert_eq!(times(&run(&mut c, &s, "10:00", "10:16")), ["10:15"]);
    c.loaded(&AccountId::new("client"), vec![meeting("m", "11:00")]);
    assert_eq!(times(&run(&mut c, &s, "10:17", "11:30")), ["10:45", "11:00"]);
    // Snoozed at 10:16: again at 10:21, then the start.
    let mut c = center(vec![meeting("m", "10:30")], &s);
    let id = run(&mut c, &s, "10:15", "10:15")[0].1.id.clone();
    c.click(&id, Some("snooze"), clock("10:16"));
    let r = run(&mut c, &s, "10:16", "11:00");
    assert_eq!(times(&r), ["10:21", "10:30"]);
    assert_eq!(r[0].1.subtitle.as_deref(), Some("In 9 min · Client"));
    // Cancelled while snoozed: silent.
    let mut c = center(vec![meeting("m", "10:30")], &s);
    let id = run(&mut c, &s, "10:15", "10:15")[0].1.id.clone();
    c.click(&id, Some("snooze"), clock("10:16"));
    c.loaded(&AccountId::new("client"), vec![]);
    assert!(run(&mut c, &s, "10:16", "11:00").is_empty());
}

fn arrived(n: usize) -> Arrived {
    let key = fini_triage::ThreadKey { account: AccountId::new("client"), thread: ThreadId::new("t-invite") };
    Arrived {
        account: AccountId::new("client"),
        thread: ThreadId::new("t-invite"),
        raw: INVITES[n].raw(),
        mail: Some(fini_triage::NotificationRequest { thread: key, account: "Client".into(), sender: "Ava".into(), subject: "Invitation".into(), sound: false }),
    }
}

#[test]
fn set_28_invite_banners_say_what_happened() {
    let (s, zone, now) = (settings(), dc::melbourne(), clock("09:00"));
    let banner = |n: usize, s: &Settings, now: i64| Center::default().arrived(arrived(n), s, now, &zone);
    let Post::Banner(b) = banner(0, &s, now) else { panic!() };
    assert_eq!((b.title.as_str(), b.subtitle.as_deref()), ("Quarterly numbers review", Some("Invite · Client")));
    assert_eq!(b.body, "Ava Lindqvist invited you · Today 3:00 – 3:30 pm · Teams");
    assert_eq!(b.actions.iter().map(|a| (a.label.as_str(), a.opens_app)).collect::<Vec<_>>(), [("Yes", false), ("Maybe", false), ("No", false), ("Open in Fini", true)]);
    let Post::Banner(b) = banner(2, &s, now) else { panic!() };
    assert_eq!(b.subtitle.as_deref(), Some("Cancelled · Client"));
    assert!(b.actions.is_empty() && b.body.starts_with("Lena Okoye cancelled · "), "{b:?}");
    // Over already, or turned off: no banner, and not a mail banner either.
    assert_eq!(banner(0, &s, clock("16:00")), Post::Nothing);
    let mut off = s.clone();
    off.calendar.notify.new_invite = "none".into();
    assert_eq!(banner(0, &off, now), Post::Nothing);
    // The account's calendar off: ordinary mail.
    let mut off = s.clone();
    off.calendar.accounts.insert("client".into(), false);
    assert!(matches!(banner(0, &off, now), Post::AsMail(_)));
}

struct Rig {
    shared: SharedRef,
    cal: Arc<OfflineCalendar>,
    platform: Arc<FakePlatform>,
    calendar: CalendarLoop,
}

impl Rig {
    fn new(cx: &mut TestAppContext, granted: bool) -> Rig {
        fini_app::compose::install_human(HumanCaller::for_tests());
        let shared = dc::shared_with_invite(0);
        let uid = "quarterly";
        let cal = Arc::new(OfflineCalendar::new(granted, vec![CalendarEvent { id: "e".into(), ical_uid: uid.into(), cancelled: false, me: Some(("patrick@client.example".into(), Response::NeedsAction)), link: None, imported: false, original_start_ms: None }]));
        let hub = fini_app::integration::hub().unwrap();
        hub.calendars.lock().unwrap().insert(AccountId::new("client"), cal.clone());
        let s2 = shared.clone();
        cx.update(|cx| fini_app::app::init(cx, s2));
        let platform = Arc::new(FakePlatform::default());
        fini_app::integration::engine::route_notification_clicks(platform.as_ref(), &hub);
        let calendar = CalendarLoop::new(&hub, platform.clone());
        Rig { shared, cal, platform, calendar }
    }
    fn tick(&mut self, cx: &mut TestAppContext, now: i64) {
        let hub = fini_app::integration::hub().unwrap();
        for _ in 0..8 {
            cx.update(|cx| self.calendar.tick(&hub, &self.shared, now, cx));
            std::thread::sleep(Duration::from_millis(5));
            cx.executor().advance_clock(Duration::from_millis(60));
            cx.run_until_parked();
        }
    }
    fn posted(&self) -> Vec<UserNotification> {
        self.platform.state.lock().unwrap().posted.clone()
    }
}

#[gpui::test]
fn set_28_yes_on_a_banner_answers_once_with_no_window_open(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    let now = clock("09:00");
    let hub = fini_app::integration::hub().unwrap();
    hub.invites_arrived.lock().unwrap().push(arrived(0));
    r.tick(cx, now);
    let b = r.posted();
    assert_eq!(b.len(), 1, "one banner, and none for the mail");
    assert!(r.cal.calls.lock().unwrap().is_empty(), "a banner alone asks Google nothing");
    assert!(r.platform.click_action(&b[0].id, Some("yes")));
    r.tick(cx, now);
    assert_eq!(*r.cal.calls.lock().unwrap(), ["list quarterly", "answer e patrick@client.example accepted"]);
    assert_eq!(r.posted().len(), 1, "it worked, so nothing more is said");
    // Out of reach: the answer's failure is told, not lost.
    *r.cal.failing.lock().unwrap() = Some(CalendarError::Offline(String::new()));
    r.platform.click_action(&b[0].id, Some("no"));
    r.tick(cx, now);
    let last = r.posted().pop().unwrap();
    assert_eq!(last.subtitle.as_deref(), Some("Your answer wasn't sent"));
    assert!(last.body.contains("Your No wasn't sent"), "{}", last.body);
}

#[gpui::test]
fn set_28_yes_without_the_permission_opens_the_sheet_and_calls_nothing(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, false);
    let s2 = r.shared.clone();
    let w = cx.add_window(move |window, cx| MainView::new(dc::scene_model(s2, "inbox"), None, window, cx));
    fini_app::integration::hub().unwrap().invites_arrived.lock().unwrap().push(arrived(0));
    r.tick(cx, clock("09:00"));
    r.platform.click_action(&r.posted()[0].id, Some("yes"));
    r.tick(cx, clock("09:00"));
    let mut v = gpui::VisualTestContext::from_window(w.into(), cx);
    v.simulate_resize(gpui::size(gpui::px(1440.), gpui::px(944.)));
    v.run_until_parked();
    assert!(v.debug_bounds("calendar-consent").is_some(), "the explanation sheet is open");
    assert!(r.cal.calls.lock().unwrap().is_empty());
}

#[gpui::test]
fn set_28_reminders_come_from_the_synced_events(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    for a in &mut r.shared.borrow_mut().settings.accounts {
        a.calendar_access = a.id == "client";
    }
    r.cal.ahead.lock().unwrap().push(meeting("m", "10:30"));
    r.tick(cx, clock("10:10"));
    assert!(r.posted().is_empty());
    r.tick(cx, clock("10:15"));
    assert_eq!(r.posted().len(), 1);
    assert_eq!(*r.cal.calls.lock().unwrap(), ["upcoming", "upcoming"], "read every five minutes, not every tick");
}
