//! Invite banners and meeting reminders (REQ-SET-28), with a fake clock, the
//! fake platform and an in-memory calendar. Nothing reaches macOS or Google.

mod months;

use fini_app::calendar::{Arrived, Center, Post};
use fini_app::design_capture::{self as dc, INVITES};
use fini_app::integration::offline::OfflineCalendar;
use fini_app::integration::runtime::{CalendarLoop, UiLoop};
use fini_app::settings::Settings;
use fini_app::views::main::model::SharedRef;
use fini_app::views::main::MainView;
use fini_core::ids::{AccountId, ThreadId};
use fini_core::HumanCaller;
use fini_platform::fake::FakePlatform;
use fini_platform::{Sound, UserNotification};
use fini_provider::calendar::{CalendarApi, CalendarError, CalendarEvent, Consent, Response, Upcoming};
use gpui::{TestAppContext, VisualTestContext};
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
        quiet: false,
        mail: Some(fini_triage::NotificationRequest { thread: key, message: "m-invite".into(), standing: Default::default(), account: "Client".into(), sender: "Ava".into(), subject: "Invitation".into(), sound: None }),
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

#[test]
fn set_28_a_quiet_invite_posts_no_banner_and_no_badge() {
    let (mut s, zone, now) = (settings(), dc::melbourne(), clock("09:00"));
    let quiet = |n: usize, s: &Settings| Center::default().arrived(Arrived { quiet: true, ..arrived(n) }, s, now, &zone);
    assert_eq!((quiet(0, &s), quiet(2, &s)), (Post::Nothing, Post::Nothing));
    s.calendar.notify.new_invite = "badge".into();
    assert_eq!(quiet(0, &s), Post::Nothing);
    // The account's calendar off: ordinary mail, whose own rules know the Screener.
    s.calendar.accounts.insert("client".into(), false);
    assert!(matches!(quiet(0, &s), Post::AsMail(_)));
}

/// Read as it arrives, with nothing opened: told of as the mail it came in.
#[gpui::test]
fn rdr_41_an_invite_that_cannot_be_read_is_told_of_as_mail(cx: &mut TestAppContext) {
    let (s, zone, now) = (settings(), dc::melbourne(), clock("09:00"));
    let raw = |step: &str| String::from_utf8(INVITES[0].raw()).unwrap().replace("UID:quarterly", &format!("X-NOTE:fini-test-fault:{step};\r\nUID:quarterly")).into_bytes();
    for step in ["parse", "parts", "invite"] {
        let post = Center::default().arrived(Arrived { raw: raw(step), ..arrived(0) }, &s, now, &zone);
        assert!(matches!(post, Post::AsMail(_)), "{step}: {post:?}");
    }
    // The next one of the same pass has its banner.
    let mut r = Rig::new(cx, false);
    r.window(cx);
    let hub = fini_app::integration::hub().unwrap();
    hub.invites_arrived.lock().unwrap().extend([Arrived { raw: raw("invite"), mail: None, ..arrived(0) }, arrived(0)]);
    r.tick(cx, clock("09:00"));
    assert_eq!(r.posted().len(), 1);
}

/// *Show message preview* off: what it is and the account, with the buttons,
/// and no word of the event in anything that is shown.
#[test]
fn set_28_with_the_preview_off_nothing_of_the_event_is_shown() {
    let (mut s, zone, now) = (settings(), dc::melbourne(), clock("09:00"));
    s.set("notify.preview", "never".into()).unwrap();
    // The second mail about an invite is known by what was stored at the first.
    let dir = tempfile::tempdir().unwrap();
    let paths = fini_store::StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = fini_store::Store::open(paths, &fini_core::secret::MemorySecretStore::new()).unwrap();
    store.upsert_account(&fini_core::Account::new(AccountId::new("client"), "patrick@client.example", fini_core::ProviderKind::Gmail, fini_core::Ownership::Client)).unwrap();
    fini_app::storage::Storage::new(Arc::new(store), Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), dir.path().join("dl")).install(None);
    let words = |n: &UserNotification| (n.title.clone(), n.subtitle.clone().unwrap(), n.body.clone());
    let own = |a: &str, b: &str| (a.to_string(), b.to_string(), String::new());
    let mut c = Center::default();
    let mut invite = |n: usize| match c.arrived(arrived(n), &s, now, &zone) {
        Post::Banner(b) => b,
        p => panic!("{p:?}"),
    };
    let b = invite(0);
    assert_eq!(words(&b), own("New invite", "Client"));
    assert_eq!(b.actions.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["Yes", "Maybe", "No", "Open in Fini"]);
    assert_eq!(words(&invite(0)), own("Updated invite", "Client"));
    assert_eq!(words(&invite(2)), own("Cancelled invite", "Client"));

    let r = run(&mut center(vec![meeting("m", "10:30")], &s), &s, "09:00", "12:00");
    assert_eq!(r.iter().map(|x| words(&x.1)).collect::<Vec<_>>(), [own("Meeting in 15 min", "Client"), own("Meeting starting now", "Client")]);
    assert_eq!(r[0].1.actions.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["Join Google Meet", "Snooze 5 min"]);

    let thread = fini_triage::ThreadKey { account: AccountId::new("client"), thread: ThreadId::new("t-invite") };
    let failed = |s: &Settings| words(&fini_app::calendar::not_sent(s, &thread, "u", "Quarterly numbers", "Ava's calendar said no".into()));
    assert_eq!(failed(&s), ("Your answer wasn't sent".into(), "Client".into(), "Click to see why in the message.".into()));
    s.set("notify.preview", "always".into()).unwrap();
    assert_eq!(failed(&s), ("Quarterly numbers".into(), "Your answer wasn't sent".into(), "Ava's calendar said no".into()));
    fini_app::storage::uninstall();
}

/// An account is removed with a meeting ahead, one snoozed, a read of its
/// calendar out and an invite waiting: nothing reminds, nothing is posted, and
/// nothing is stored for it after the wipe.
#[test]
fn sec_29_a_removed_account_reminds_and_stores_nothing_more() {
    let (mut s, zone) = (settings(), dc::melbourne());
    s.calendar.accounts.insert("client".into(), true);
    let client = AccountId::new("client");
    let dir = tempfile::tempdir().unwrap();
    let paths = fini_store::StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = Arc::new(fini_store::Store::open(paths, &fini_core::secret::MemorySecretStore::new()).unwrap());
    fini_app::storage::Storage::new(store.clone(), Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), dir.path().join("dl")).install(None);
    let rows = || store.state_with_prefix(&client, "").unwrap();
    let mut c = center(vec![meeting("m", "10:30"), meeting("n", "11:00")], &s);
    let lead = run(&mut c, &s, "10:15", "10:15");
    c.click(&lead[0].1.id, Some("snooze"), clock("10:16"));
    assert!(!rows().is_empty(), "what was read and reminded is kept");

    s.remove_account("client");
    fini_app::reader::invite::forget(&client, &[]);
    for (k, _) in rows() {
        store.delete_state(&client, &k).unwrap();
    }
    c.loaded(&client, vec![meeting("late", "10:40")]);
    assert_eq!(c.arrived(arrived(0), &s, clock("10:17"), &zone), Post::Nothing);
    fini_app::calendar::keep_badged(&client, &Default::default());
    assert!(c.refresh(clock("10:17"), &s).is_empty(), "nor is its calendar read again");
    assert!(run(&mut c, &s, "10:17", "12:00").is_empty(), "neither the snoozed one nor the next");
    assert!(rows().is_empty(), "{:?}", rows());
    assert!(!s.calendar.accounts.contains_key("client"), "nor in Settings");
    fini_app::storage::uninstall();
}

/// Notifications off, for all or for one account, holds for its calendar too
/// (D198). Turned on again, what is still ahead reminds.
#[test]
fn set_28_notifications_off_silences_invites_and_reminders() {
    let (zone, now) = (dc::melbourne(), clock("09:00"));
    let all = |s: &mut Settings, on: bool| s.notify.enabled = on;
    let one = |s: &mut Settings, on: bool| { s.notify.accounts.insert("client".into(), on); };
    for set in [&all as &dyn Fn(&mut Settings, bool), &one] {
        let mut s = settings();
        let mut c = center(vec![meeting("m", "10:30")], &s);
        let lead = run(&mut c, &s, "10:15", "10:15");
        c.click(&lead[0].1.id, Some("snooze"), clock("10:16"));
        set(&mut s, false);
        assert!(run(&mut c, &s, "10:16", "12:00").is_empty(), "the snoozed one too");
        assert!(run(&mut center(vec![meeting("m", "10:30")], &s), &s, "09:00", "12:00").is_empty());
        for n in [0, 2] {
            assert_eq!(Center::default().arrived(arrived(n), &s, now, &zone), Post::Nothing);
        }
        s.calendar.notify.new_invite = "badge".into();
        assert_eq!(Center::default().arrived(arrived(0), &s, now, &zone), Post::Nothing);
        let mut c = center(vec![meeting("m", "10:30")], &s);
        assert!(run(&mut c, &s, "10:15", "10:19").is_empty());
        set(&mut s, true);
        assert_eq!(times(&run(&mut c, &s, "10:20", "10:30")), ["10:20", "10:30"]);
    }
    let mut s = settings();
    s.notify.accounts.insert("personal".into(), false);
    assert_eq!(run(&mut center(vec![meeting("m", "10:30")], &s), &s, "09:00", "12:00").len(), 2, "another account's switch");
}

/// Quiet hours: an invite is its mail, which notifies only when it is
/// Critical; the Dock count and meeting reminders do not wait.
#[test]
fn set_28_quiet_hours_hold_back_invites_and_not_reminders() {
    let (mut s, zone, now) = (settings(), dc::melbourne(), clock("09:00"));
    s.set("notify.quiet_hours.enabled", true.into()).unwrap();
    let post = |s: &Settings, a: Arrived| Center::default().arrived(a, s, now, &zone);
    assert!(matches!(post(&s, arrived(0)), Post::Banner(_)), "09:00 is outside 22:00 to 07:00");
    (s.notify.quiet_hours.from, s.notify.quiet_hours.to) = ("08:30".into(), "11:00".into());
    assert_eq!(post(&s, Arrived { mail: None, ..arrived(0) }), Post::Nothing);
    assert!(matches!(post(&s, arrived(0)), Post::AsMail(_)), "Critical mail still notifies");
    assert_eq!(times(&run(&mut center(vec![meeting("m", "10:30")], &s), &s, "09:00", "12:00")), ["10:15", "10:30"]);
    s.calendar.notify.new_invite = "badge".into();
    assert!(matches!(post(&s, Arrived { mail: None, ..arrived(0) }), Post::Badge(_)));
}

#[test]
fn set_28_the_sound_setting_names_the_sound() {
    let mut s = settings();
    let sound = |s: &Settings| run(&mut center(vec![meeting("m", "10:30")], s), s, "10:15", "10:15")[0].1.sound.clone();
    assert_eq!(sound(&s), Some(Sound::Named("Glass".into())));
    s.calendar.reminders.sound = "none".into();
    assert_eq!(sound(&s), None);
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
        let cal = Arc::new(OfflineCalendar::new(granted, vec![CalendarEvent { id: "e".into(), ical_uid: uid.into(), cancelled: false, me: Some(("patrick@client.example".into(), Response::NeedsAction)), mine: false, link: None, imported: false, original_start_ms: None }]));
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
            crate::calendar_view::work_done();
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

/// Google takes every calendar request and never answers. The read ends by itself as
/// one that failed, so Retry reads again at once, with no restart.
#[gpui::test]
fn prv_44_the_calendar_is_read_again_after_a_silent_server(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    for a in &mut r.shared.borrow_mut().settings.accounts {
        a.calendar_access = a.id == "client";
    }
    let (mock, account) = fini_app::integration::runtime::runtime().block_on(async {
        let mock = fini_sync::test_support::MockGmail::start_empty().await;
        let limits = fini_http::Limits { silence: Duration::from_millis(300), ..Default::default() };
        let account = fini_sync::test_support::google_account_with(&mock, "client", "patrick@client.example", limits);
        (mock, account)
    });
    mock.with(|s| s.events.push(serde_json::json!({"id": "m", "iCalUID": "m", "summary": "Design review: onboarding", "status": "confirmed",
        "start": {"dateTime": "2026-12-22T10:30:00+11:00"}, "end": {"dateTime": "2026-12-22T11:30:00+11:00"}})));
    fini_app::integration::hub().unwrap().calendars.lock().unwrap().insert(AccountId::new("client"), account.calendar.clone());
    let asked = |m: &fini_sync::test_support::MockGmail| m.requests().iter().filter(|r| r.path.contains("/calendar/")).count();
    mock.stall(Some("GET"), "/calendar/", 100);
    let until = |r: &mut Rig, cx: &mut TestAppContext, hm: &str, done: &dyn Fn(&Rig) -> bool| {
        for _ in 0..200 {
            r.tick(cx, clock(hm));
            if done(r) {
                return true;
            }
        }
        false
    };
    assert!(until(&mut r, cx, "09:00", &|_| asked(&mock) >= 1), "{:?}", mock.requests());
    // Well past the limit.
    std::thread::sleep(Duration::from_millis(500));
    r.tick(cx, clock("09:00"));
    let before = asked(&mock);
    mock.with(|s| s.clear_scripts());
    fini_app::calendar::live::retry();
    assert!(until(&mut r, cx, "09:01", &|_| asked(&mock) > before), "Retry asked again");
    assert!(until(&mut r, cx, "10:15", &|r| !r.posted().is_empty()), "the meeting came");
}

impl Rig {
    /// A banner for the invite, clicked on `action`.
    fn answer(&mut self, cx: &mut TestAppContext, action: &str) -> String {
        fini_app::integration::hub().unwrap().invites_arrived.lock().unwrap().push(arrived(0));
        self.tick(cx, clock("09:00"));
        let id = self.posted().pop().unwrap().id;
        assert!(self.platform.click_action(&id, Some(action)));
        id
    }
    /// The notices that an answer was not sent.
    fn failures(&self) -> Vec<String> {
        self.posted().into_iter().filter(|n| n.subtitle.as_deref() == Some("Your answer wasn't sent")).map(|n| n.body).collect()
    }
    fn window(&self, cx: &mut TestAppContext) -> gpui::WindowHandle<MainView> {
        let s = self.shared.clone();
        cx.add_window(move |window, cx| MainView::new(dc::scene_model(s, "inbox"), None, window, cx))
    }
}

fn sheet(f: impl FnOnce(&mut fini_app::reader::invite::Desk)) {
    f(&mut fini_app::reader::invite::desk().borrow_mut());
}

fn sheet_open() -> bool {
    fini_app::reader::invite::desk().borrow().sheet.is_some()
}

#[gpui::test]
fn set_28_with_no_window_the_permission_is_asked_in_a_new_one(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, false);
    let dir = tempfile::tempdir().unwrap();
    let (ring, _on) = crate::reopen::log_ring(dir.path());
    r.answer(cx, "yes");
    r.tick(cx, clock("09:00"));
    let w = cx.update(fini_app::app::viewer_windows);
    assert_eq!(w.len(), 1, "a window opened for the question");
    assert_eq!(w[0].update(cx, |v, _, _| v.model.focused_thread()).unwrap(), Some(ThreadId::new("t-invite")), "on its message");
    let lines = crate::reopen::window_lines(&ring);
    assert!(lines[0].contains("main window: opened") && lines[0].contains("calendar permission to ask for"), "{lines:#?}");
    let mut v = gpui::VisualTestContext::from_window(w[0].into(), cx);
    v.simulate_resize(gpui::size(gpui::px(1440.), gpui::px(944.)));
    v.run_until_parked();
    assert!(v.debug_bounds("calendar-consent").is_some());
    assert!(r.failures().is_empty() && r.cal.calls.lock().unwrap().is_empty());
    // The window closed on the open question: the answer is not lost in silence.
    w[0].update(cx, |_, window, _| window.remove_window()).unwrap();
    r.tick(cx, clock("09:00"));
    assert_eq!(r.failures(), ["Fini needs your permission to use this calendar, so your Yes wasn't sent. Answer in the message to give it."]);
    assert!(!sheet_open());
}

/// A main window is open, maybe in the Dock: it comes with the question.
#[gpui::test]
fn set_28_an_open_window_is_fetched_for_the_permission(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, false);
    let w = r.window(cx);
    cx.run_until_parked();
    let dir = tempfile::tempdir().unwrap();
    let (ring, _on) = crate::reopen::log_ring(dir.path());
    r.answer(cx, "yes");
    r.tick(cx, clock("09:00"));
    assert_eq!(cx.update(fini_app::app::viewer_windows).len(), 1);
    assert_eq!(cx.update(|cx| cx.active_window()), Some(w.into()));
    assert!(sheet_open());
    let lines = crate::reopen::window_lines(&ring);
    assert!(lines.iter().any(|l| l.contains("brought forward") && l.contains("calendar permission to ask for")), "{lines:#?}");
}

/// The invite's mail banner or message was clicked too, with no window open.
#[gpui::test]
fn set_28_the_question_and_a_clicked_thread_share_one_new_window(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, false);
    r.answer(cx, "yes");
    let thread = fini_triage::ThreadKey { account: AccountId::new("client"), thread: ThreadId::new("t-invite") };
    let hub = fini_app::integration::hub().unwrap();
    // One turn of the UI loop: both ask for a window before either has opened.
    cx.update(|cx| {
        fini_app::integration::runtime::open_threads(cx, &[thread.clone()]);
        r.calendar.tick(&hub, &r.shared, clock("09:00"), cx);
    });
    r.tick(cx, clock("09:00"));
    let w = cx.update(fini_app::app::viewer_windows);
    assert_eq!(w.len(), 1, "one window for both");
    let mut v = gpui::VisualTestContext::from_window(w[0].into(), cx);
    v.simulate_resize(gpui::size(gpui::px(1440.), gpui::px(944.)));
    v.run_until_parked();
    assert!(v.debug_bounds("calendar-consent").is_some(), "the question is up");
    assert_eq!(w[0].update(cx, |v, _, _| v.model.focused_thread()).unwrap(), Some(thread.thread), "over the clicked message");
}

#[gpui::test]
fn set_28_a_failure_after_the_permission_is_told_and_opens_its_message(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, false);
    r.window(cx);
    r.answer(cx, "yes");
    r.tick(cx, clock("09:00"));
    *r.cal.failing.lock().unwrap() = Some(CalendarError::Offline(String::new()));
    sheet(|d| d.consent_continue());
    cx.update(|cx| fini_app::views::reader::invite::kick(&r.shared, cx));
    r.tick(cx, clock("09:00"));
    let f = r.failures();
    assert!(f.len() == 1 && f[0].contains("Your Yes wasn't sent"), "{f:?}");
    let id = r.posted().pop().unwrap().id;
    let opens = Center::default().click(&id, None, 0);
    assert_eq!(opens, fini_app::calendar::Click::OpenThread(fini_triage::ThreadKey { account: AccountId::new("client"), thread: ThreadId::new("t-invite") }));
}

#[gpui::test]
fn set_28_closing_the_question_is_not_a_failure(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, false);
    r.window(cx);
    *r.cal.consent.lock().unwrap() = Consent::Declined;
    r.answer(cx, "yes");
    r.tick(cx, clock("09:00"));
    sheet(|d| d.consent_close());
    r.tick(cx, clock("09:00"));
    assert!(r.failures().is_empty());
}

#[gpui::test]
fn set_28_a_second_invite_does_not_replace_an_open_question(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, false);
    r.window(cx);
    r.answer(cx, "yes");
    r.tick(cx, clock("09:00"));
    let first = fini_app::reader::invite::desk().borrow().sheet.clone().unwrap().about.unwrap().0;
    let raw = String::from_utf8(INVITES[0].raw()).unwrap().replace("UID:quarterly", "UID:other");
    fini_app::integration::hub().unwrap().invites_arrived.lock().unwrap().push(Arrived { raw: raw.into_bytes(), ..arrived(0) });
    r.tick(cx, clock("09:00"));
    let id = r.posted().pop().unwrap().id;
    assert!(id.contains("other"));
    r.platform.click_action(&id, Some("no"));
    r.tick(cx, clock("09:00"));
    let f = r.failures();
    assert!(f.len() == 1 && f[0].contains("your No wasn't sent"), "{f:?}");
    assert_eq!(fini_app::reader::invite::desk().borrow().sheet.clone().unwrap().about.unwrap().0, first, "the first answer still waits");
}

#[gpui::test]
fn set_28_an_answer_during_another_one_is_told(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    let id = r.answer(cx, "yes");
    // Both clicks reach one tick, so the first is still going at the second.
    r.platform.click_action(&id, Some("yes"));
    r.platform.click_action(&id, Some("no"));
    r.tick(cx, clock("09:00"));
    assert_eq!(r.failures(), ["Fini was still sending your earlier answer, so your No wasn't sent. Change it in the message."]);
    assert_eq!(*r.cal.calls.lock().unwrap(), ["list quarterly", "answer e patrick@client.example accepted"]);
}

#[gpui::test]
fn set_28_an_answer_on_a_banner_from_before_a_relaunch_is_told(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    let id = r.answer(cx, "open");
    r.tick(cx, clock("09:00"));
    let hub = fini_app::integration::hub().unwrap();
    r.calendar = CalendarLoop::new(&hub, r.platform.clone());
    r.platform.click_action(&id, Some("maybe"));
    r.tick(cx, clock("09:00"));
    assert_eq!(r.failures(), ["Fini restarted after this notification, so your Maybe wasn't sent. Answer in the message."]);
    // The message opens in a new window, whose card looks the event up.
    assert_eq!(*r.cal.calls.lock().unwrap(), ["list quarterly"], "nothing is answered");
}

#[gpui::test]
fn set_28_an_answer_for_a_removed_account_is_told(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, false);
    r.window(cx);
    r.answer(cx, "yes");
    r.shared.borrow_mut().settings.accounts.retain(|a| a.id != "client");
    r.tick(cx, clock("09:00"));
    assert_eq!(r.failures(), ["This account is no longer in Fini, so your Yes wasn't sent."]);
    assert!(!sheet_open());
}

#[gpui::test]
fn set_28_badge_only_counts_the_invite_on_the_dock_until_it_is_read(cx: &mut TestAppContext) {
    use fini_platform::badge::{BadgeController, MailClass};
    let mut r = Rig::new(cx, true);
    let hub = fini_app::integration::hub().unwrap();
    let k = fini_triage::ThreadKey { account: AccountId::new("client"), thread: ThreadId::new("t-invite") };
    let shown = |r: &Rig| r.platform.state.lock().unwrap().badge.as_deref().map_or(0, |b| b.parse::<u32>().unwrap());
    *hub.badge.lock().unwrap() = Some(BadgeController::for_platform(&[MailClass::Critical], r.platform.clone()));
    hub.triage.lock().unwrap().settings.badge = fini_triage::BadgeSource::CriticalOnly;
    assert!(hub.triage.lock().unwrap().inbox.is_unread(&k), "the fixture is unread, and not Critical");
    hub.update_badge();
    let before = shown(&r);
    r.shared.borrow_mut().settings.calendar.notify.new_invite = "badge".into();
    hub.invites_arrived.lock().unwrap().push(arrived(0));
    r.tick(cx, clock("09:00"));
    assert!(r.posted().is_empty(), "no banner");
    assert_eq!(shown(&r), before + 1);
    // A class the Dock counts already is not counted twice.
    hub.triage.lock().unwrap().settings.badge = fini_triage::BadgeSource::CriticalAndImportant;
    hub.update_badge();
    let both = shown(&r);
    let kept = std::mem::take(&mut *hub.badged_invites.lock().unwrap());
    hub.update_badge();
    assert_eq!(shown(&r), both);
    hub.triage.lock().unwrap().settings.badge = fini_triage::BadgeSource::None;
    *hub.badged_invites.lock().unwrap() = kept;
    hub.update_badge();
    assert_eq!(shown(&r), 0, "Dock badge shows: Nothing");
    // Relaunched: still counted, until it is read.
    hub.triage.lock().unwrap().settings.badge = fini_triage::BadgeSource::CriticalOnly;
    hub.badged_invites.lock().unwrap().clear();
    hub.update_badge();
    assert_eq!(shown(&r), before);
    r.calendar = CalendarLoop::new(&hub, r.platform.clone());
    r.tick(cx, clock("09:00"));
    assert_eq!(shown(&r), before + 1);
    hub.triage.lock().unwrap().mark_read_quietly(std::slice::from_ref(&k));
    r.tick(cx, clock("09:00"));
    assert_eq!(shown(&r), before);
    assert!(hub.badged_invites.lock().unwrap().is_empty());
}

/// The app's own loop over an open window nobody touches.
struct Idle<'a> {
    ui: UiLoop,
    shared: SharedRef,
    vcx: &'a mut VisualTestContext,
}

impl Idle<'_> {
    /// The invite open in the reader, and the loop, both at `now`.
    fn new(cx: &mut TestAppContext, r: &Rig, now: i64) -> Idle<'static> {
        r.shared.borrow_mut().now_ms = now;
        dc::prepare_reader("invite");
        let s = r.shared.clone();
        let w = cx.add_window(move |window, cx| MainView::new(dc::scene_model(s, "invite"), None, window, cx));
        let vcx = Box::leak(Box::new(VisualTestContext::from_window(w.into(), cx)));
        vcx.simulate_resize(gpui::size(gpui::px(1440.), gpui::px(944.)));
        let hub = fini_app::integration::hub().unwrap();
        let ui = UiLoop::new(hub.clone(), r.shared.clone()).with_calendar(CalendarLoop::new(&hub, r.platform.clone()));
        let mut i = Idle { ui, shared: r.shared.clone(), vcx };
        i.pass();
        i
    }
    /// Passes of the loop at the window's time; whether the last asked for a redraw.
    fn pass(&mut self) -> bool {
        let mut drew = false;
        for _ in 0..8 {
            drew = TestAppContext::update(self.vcx, |cx| self.ui.pass(cx, 660));
            crate::calendar_view::work_done();
            self.vcx.executor().advance_clock(Duration::from_millis(60));
            self.vcx.run_until_parked();
        }
        drew
    }
}

/// The events are read and the reminders posted though nothing in the window
/// changes, and the text says how long is left when each is posted.
#[gpui::test]
fn set_28_an_idle_window_still_reminds_and_is_left_alone(cx: &mut TestAppContext) {
    let r = Rig::new(cx, true);
    for a in &mut r.shared.borrow_mut().settings.accounts {
        a.calendar_access = a.id == "client";
    }
    r.cal.ahead.lock().unwrap().push(meeting("m", "10:30"));
    let mut i = Idle::new(cx, &r, clock("10:10"));
    assert!(!i.pass() && r.posted().is_empty());
    // Each takes the earlier one's place, so there is one at a time.
    let says = |r: &Rig| r.posted().iter().map(|n| n.subtitle.clone().unwrap()).collect::<Vec<_>>();
    i.shared.borrow_mut().now_ms = clock("10:15");
    assert!(!i.pass(), "a reminder is not in the window");
    assert_eq!(says(&r), ["In 15 min · Client"]);
    assert!(r.platform.click_action(&r.posted()[0].id, Some("snooze")));
    i.pass();
    assert_eq!(says(&r), ["In 15 min · Client"], "snoozed for five minutes");
    i.shared.borrow_mut().now_ms = clock("10:20");
    i.pass();
    assert_eq!(says(&r), ["In 10 min · Client"]);
    i.shared.borrow_mut().now_ms = clock("10:30");
    assert!(!i.pass());
    assert_eq!(says(&r), ["Starting now · Client"]);
}

/// Client's calendar on, a meeting at 10:30 read and nothing said yet.
fn waiting_for_a_meeting<'a>(cx: &mut TestAppContext) -> (Rig, Idle<'a>) {
    let r = Rig::new(cx, true);
    for a in &mut r.shared.borrow_mut().settings.accounts {
        a.calendar_access = a.id == "client";
    }
    r.cal.ahead.lock().unwrap().push(meeting("m", "10:30"));
    let mut i = Idle::new(cx, &r, clock("10:00"));
    i.pass();
    (r, i)
}

fn connected(r: &Rig) -> bool {
    fini_app::calendar::calendar_on(&r.shared.borrow().settings, "client")
}

const WITHDRAWN: &str = "Calendar access for Client was withdrawn. Reminders will stop until you allow it again in Settings.";

fn notices(r: &Rig) -> Vec<String> {
    r.shared.borrow().mailbox.notices.clone()
}

fn reads(r: &Rig) -> usize {
    r.cal.calls.lock().unwrap().iter().filter(|c| *c == "upcoming").count()
}

/// Google dropped the permission: Settings stops saying Connected by itself,
/// nothing more is asked, and the meeting already read still reminds.
#[gpui::test]
fn set_28_a_permission_google_dropped_shows_and_kept_reminders_still_come(cx: &mut TestAppContext) {
    let (r, mut i) = waiting_for_a_meeting(cx);
    assert!(connected(&r));
    r.cal.forget();
    i.shared.borrow_mut().now_ms = clock("10:06");
    i.pass();
    assert!(!connected(&r), "Settings and the card ask Google again");
    assert_eq!(notices(&r), [WITHDRAWN]);
    assert!(i.vcx.debug_bounds("banner-0").is_some(), "drawn without a click");
    let asked = reads(&r);
    i.shared.borrow_mut().now_ms = clock("10:15");
    assert!(!i.pass());
    assert_eq!(r.posted().len(), 1, "the reminder already kept");
    assert_eq!(reads(&r), asked, "nothing more is read");
    assert_eq!(notices(&r).len(), 1, "said once");
    // Given again, then removed by the user: that stops them at once.
    let access = |on: bool| r.shared.borrow_mut().settings.account_mut("client").unwrap().calendar_access = on;
    fini_app::integration::runtime::spawn_calendar({
        let cal = r.cal.clone();
        async move { let _ = cal.request_access().await; }
    });
    access(true);
    i.pass();
    assert!(connected(&r) && reads(&r) > asked, "read again at once");
    r.cal.forget();
    access(false);
    i.shared.borrow_mut().now_ms = clock("10:30");
    i.pass();
    assert!(r.posted().is_empty(), "no start reminder after Remove, and the earlier one is gone: {:?}", r.posted());
}

/// Withdrawn while Fini was not running: the first read after the launch finds
/// it and says so, and what the last run had read still reminds.
#[gpui::test]
fn set_28_a_permission_withdrawn_while_fini_was_closed_is_said_at_launch(cx: &mut TestAppContext) {
    let (r, mut i) = waiting_for_a_meeting(cx);
    r.cal.forget();
    let hub = fini_app::integration::hub().unwrap();
    *fini_app::reader::invite::desk().borrow_mut() = Default::default();
    fini_app::reader::invite::desk().borrow_mut().set_zone(dc::melbourne());
    i.ui = UiLoop::new(hub.clone(), r.shared.clone()).with_calendar(CalendarLoop::new(&hub, r.platform.clone()));
    i.pass();
    assert!(!connected(&r));
    assert_eq!(notices(&r), [WITHDRAWN]);
    i.shared.borrow_mut().now_ms = clock("10:15");
    i.pass();
    assert_eq!((r.posted().len(), notices(&r).len()), (1, 1));
}

/// Said in the last run: the next one does not ask Google again, so the banner
/// is not repeated and nothing reminds. Settings shows the account as not connected.
#[gpui::test]
fn set_28_a_loss_said_before_a_relaunch_is_not_said_again(cx: &mut TestAppContext) {
    let (r, mut i) = waiting_for_a_meeting(cx);
    r.cal.forget();
    i.shared.borrow_mut().now_ms = clock("10:06");
    i.pass();
    i.pass();
    assert_eq!(notices(&r), [WITHDRAWN]);
    let asked = reads(&r);
    // A relaunch: what only memory held is gone.
    let hub = fini_app::integration::hub().unwrap();
    hub.triage.lock().unwrap().banners.clear();
    r.shared.borrow_mut().mailbox.notices.clear();
    *fini_app::reader::invite::desk().borrow_mut() = Default::default();
    fini_app::reader::invite::desk().borrow_mut().set_zone(dc::melbourne());
    i.ui = UiLoop::new(hub.clone(), r.shared.clone()).with_calendar(CalendarLoop::new(&hub, r.platform.clone()));
    i.pass();
    i.shared.borrow_mut().now_ms = clock("10:15");
    i.pass();
    i.pass();
    assert!(!connected(&r), "Settings shows it as not connected");
    assert_eq!(reads(&r), asked, "Google is not asked");
    assert!(notices(&r).is_empty() && r.posted().is_empty());
}

/// A card that finds the loss says the same, once.
#[gpui::test]
fn set_28_a_loss_a_card_finds_is_said_in_the_banner(cx: &mut TestAppContext) {
    let (r, mut i) = waiting_for_a_meeting(cx);
    r.cal.forget();
    let shared = r.shared.clone();
    let client = AccountId::new("client");
    let found = fini_app::reader::invite::Lookup::Failed(CalendarError::NotGranted);
    let key = fini_app::reader::invite::Key::new(&client, &INVITES[0].invite());
    fini_app::views::reader::invite::finish(&shared, fini_app::reader::invite::Done::Lookup { key, found });
    i.pass();
    i.pass();
    assert_eq!(notices(&r), [WITHDRAWN]);
    // With reminders off there is none to stop.
    let mut s = r.shared.borrow().settings.clone();
    s.calendar.reminders.enabled = false;
    assert_eq!(fini_app::calendar::withdrawn(&s, &client), "Calendar access for Client was withdrawn. You can allow it again in Settings.");
}

/// No network, or Google in trouble, is not a lost permission.
#[gpui::test]
fn set_28_a_read_that_failed_otherwise_keeps_the_calendar_connected(cx: &mut TestAppContext) {
    let (r, mut i) = waiting_for_a_meeting(cx);
    for (at, e) in [("10:06", CalendarError::Offline("no network".into())), ("10:12", CalendarError::Other("Google Calendar answered 503".into())), ("10:18", CalendarError::ApiDisabled)] {
        *r.cal.failing.lock().unwrap() = Some(e);
        let before = reads(&r);
        i.shared.borrow_mut().now_ms = clock(at);
        assert!(!i.pass());
        assert_eq!(reads(&r), before + 1, "{at}: asked and failed");
        assert!(connected(&r) && notices(&r).is_empty(), "{at}");
    }
    assert_eq!(r.posted().len(), 1, "and the reminder came");
}

/// Yes on a banner reaches the open card without a click in the window.
#[gpui::test]
fn set_28_an_idle_card_follows_an_answer_given_on_a_banner(cx: &mut TestAppContext) {
    let r = Rig::new(cx, true);
    let mut i = Idle::new(cx, &r, clock("09:00"));
    assert!(!i.pass());
    assert!(i.vcx.debug_bounds("invite-0-button-2").is_some(), "Yes, Maybe and No");
    fini_app::integration::hub().unwrap().invites_arrived.lock().unwrap().push(arrived(0));
    i.pass();
    assert!(r.platform.click_action(&r.posted()[0].id, Some("yes")));
    assert!(!i.pass(), "and then idle again");
    assert!(r.cal.calls.lock().unwrap().iter().any(|c| c.ends_with("accepted")));
    assert!(i.vcx.debug_bounds("invite-0-button-2").is_none(), "Change answer alone");
}

// ---- a calendar that is off, and Google asking to wait ---------------------

fn store() -> Arc<fini_store::Store> {
    fini_app::storage::installed().unwrap().store.clone()
}

/// The keys kept for an account under `prefix`.
fn kept(id: &str, prefix: &str) -> Vec<String> {
    wait_stored();
    in_store(id, prefix)
}

/// As [`kept`], with what is still queued left out.
fn in_store(id: &str, prefix: &str) -> Vec<String> {
    store().state_with_prefix(&AccountId::new(id), prefix).unwrap().into_iter().map(|(k, _)| k).collect()
}

fn dock(r: &Rig) -> u32 {
    r.platform.state.lock().unwrap().badge.as_deref().map_or(0, |b| b.parse().unwrap())
}

/// Turned off, or its permission removed: what was read of the calendar, the
/// marks, the banners and the count on the Dock go. The answers given and the
/// invites seen stay, and so does the banner of ordinary mail.
#[gpui::test]
fn set_28_a_calendar_that_goes_off_leaves_nothing_behind(cx: &mut TestAppContext) {
    use fini_platform::badge::{BadgeController, MailClass};
    let off = |s: &mut Settings| s.calendar.accounts.extend([("client".into(), false)]);
    let remove = |s: &mut Settings| s.account_mut("client").unwrap().calendar_access = false;
    for (how, go) in [("off", &off as &dyn Fn(&mut Settings)), ("removed", &remove)] {
        let mut r = Rig::new(cx, true);
        let hub = fini_app::integration::hub().unwrap();
        *hub.badge.lock().unwrap() = Some(BadgeController::for_platform(&[MailClass::Critical], r.platform.clone()));
        hub.triage.lock().unwrap().settings.badge = fini_triage::BadgeSource::CriticalOnly;
        hub.update_badge();
        let before = dock(&r);
        r.shared.borrow_mut().settings = settings();
        r.shared.borrow_mut().settings.calendar.notify.changed_invite = "badge".into();
        store().put_state(&AccountId::new("client"), "invite:quarterly|", b"{}").unwrap();
        let mail = UserNotification { id: "client\u{1f}t-mail".into(), title: "Mail".into(), subtitle: None, body: String::new(), sound: None, actions: vec![], note: None };
        fini_platform::PlatformServices::post_notification(r.platform.as_ref(), &mail).unwrap();
        r.cal.ahead.lock().unwrap().push(meeting("m", "10:30"));
        r.tick(cx, clock("10:10"));
        // An invite with its banner, then an update of it that counts on the Dock.
        for _ in 0..2 {
            hub.invites_arrived.lock().unwrap().push(arrived(0));
            r.tick(cx, clock("10:15"));
        }
        assert_eq!(r.posted().len(), 3, "{how}: the mail, the reminder and the invite");
        assert_eq!(kept("client", "calendar:"), ["calendar:badged", "calendar:events|later|primary", "calendar:events|near|primary", "calendar:list", "calendar:reminded", "calendar:times"]);
        assert_eq!(dock(&r), before + 1);
        let invites = kept("client", "invite");
        assert_eq!(invites.len(), 2, "{invites:?}");

        go(&mut r.shared.borrow_mut().settings);
        r.tick(cx, clock("10:16"));
        assert_eq!(r.posted(), [mail], "{how}");
        assert!(kept("client", "calendar:").is_empty(), "{how}: {:?}", kept("client", "calendar:"));
        assert_eq!(dock(&r), before, "{how}");
        assert_eq!(kept("client", "invite"), invites, "{how}: the answers and the invites seen");
        r.tick(cx, clock("10:30"));
        assert_eq!(r.posted().len(), 1, "{how}: nothing reminds");
    }
}

/// Turned off by an earlier version, which left the rows: they go at the
/// launch. An account that never had a calendar keeps its counted invites.
#[gpui::test]
fn set_28_rows_of_a_calendar_that_was_off_already_go_at_the_launch(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    r.shared.borrow_mut().settings = settings();
    r.shared.borrow_mut().settings.calendar.accounts.insert("client".into(), false);
    let never = r.shared.borrow().settings.accounts.iter().find(|a| a.id != "client").unwrap().id.clone();
    let m = meeting("m", "10:30");
    let reminded = format!("{{\"lead|m|{}\":{}}}", m.start_ms, m.start_ms);
    for id in ["client", &never] {
        let a = AccountId::new(id);
        store().put_state(&a, "calendar:upcoming", b"[]").unwrap();
        store().put_state(&a, "calendar:reminded", reminded.as_bytes()).unwrap();
        store().put_state(&a, "calendar:badged", b"[\"t-1\"]").unwrap();
    }
    let left = UserNotification { id: format!("fini-reminder\u{1f}client\u{1f}m\u{1f}{}", m.start_ms), title: "Left over".into(), subtitle: None, body: String::new(), sound: None, actions: vec![], note: None };
    fini_platform::PlatformServices::post_notification(r.platform.as_ref(), &left).unwrap();
    r.tick(cx, clock("10:20"));
    assert!(kept("client", "calendar:").is_empty(), "{:?}", kept("client", "calendar:"));
    assert_eq!(kept(&never, "calendar:"), ["calendar:badged"]);
    assert!(r.posted().is_empty(), "the reminder of the last run too");
}

/// A read that ends after the calendar went off is not stored.
#[gpui::test]
fn set_28_a_read_that_ends_after_the_calendar_went_off_is_not_stored(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    r.shared.borrow_mut().settings = settings();
    r.cal.ahead.lock().unwrap().push(meeting("m", "10:30"));
    let hub = fini_app::integration::hub().unwrap();
    // One pass sends the read; its result waits for the next pass.
    cx.update(|cx| r.calendar.tick(&hub, &r.shared, clock("10:10"), cx));
    crate::calendar_view::work_done();
    assert_eq!(reads(&r), 1);
    r.shared.borrow_mut().settings.calendar.accounts.insert("client".into(), false);
    r.tick(cx, clock("10:15"));
    assert!(kept("client", "calendar:").is_empty(), "{:?}", kept("client", "calendar:"));
    assert!(r.posted().is_empty());
}

/// The minutes after 08:00 at which `id` is read, when Google answers each
/// read of Client's with `says`.
fn read_at(c: &mut Center, s: &Settings, id: &str, until: i64, says: impl Fn(usize) -> Option<Option<u64>>) -> Vec<i64> {
    let (mut out, mut n) = (vec![], 0);
    for m in 0..=until {
        let now = clock("08:00") + m * 60_000;
        for (a, ..) in c.refresh(now, s) {
            if a.as_str() == id {
                out.push(m);
            }
            if a.as_str() == "client" {
                match says(n) {
                    Some(retry) => c.refused(&a, now, retry),
                    None => c.loaded(&a, vec![]),
                }
                n += 1;
            }
        }
    }
    out
}

#[test]
fn set_28_reads_google_refuses_wait_longer_each_time() {
    let mut s = settings();
    let min = |m: u64| Some(Some(m * 60_000));
    let read = |s: &Settings, until, says: &dyn Fn(usize) -> Option<Option<u64>>| read_at(&mut Center::default(), s, "client", until, says);
    assert_eq!(read(&s, 160, &|_| Some(None)), [0, 5, 15, 35, 95, 155]);
    assert_eq!(read(&s, 40, &|_| min(15)), [0, 15, 30], "Google's own time when it is longer");
    assert_eq!(read(&s, 20, &|_| Some(Some(1))), [0, 5, 15], "and never sooner than Fini's");
    assert_eq!(read(&s, 60, &|n| (n != 2).then_some(None)), [0, 5, 15, 20, 25, 35, 55], "a read that worked starts it over");
    // Off and on again does not cut the wait short.
    let mut c = Center::default();
    let client = AccountId::new("client");
    assert_eq!(c.refresh(clock("08:00"), &s).len(), 1);
    c.refused(&client, clock("08:00"), Some(3_600_000));
    let mut off = s.clone();
    off.calendar.accounts.insert("client".into(), false);
    c.put_away(&off, &Default::default());
    assert!(c.refresh(clock("08:10"), &s).is_empty());
    assert_eq!(c.refresh(clock("09:00"), &s).len(), 1);
    // The other account is read as ever.
    let other = s.accounts.iter().find(|a| a.id != "client").unwrap().id.clone();
    s.account_mut(&other).unwrap().calendar_access = true;
    assert_eq!(read_at(&mut Center::default(), &s, &other, 20, |_| Some(None)), [0, 5, 10, 15, 20]);
}

/// A read that Google refuses half way keeps what came, and is a refusal all
/// the same: the waits still grow.
#[test]
fn set_28_a_read_refused_half_way_does_not_end_the_wait() {
    let (s, client) = (settings(), AccountId::new("client"));
    let mut c = Center::default();
    let mut read = vec![];
    for m in 0..=40 {
        let now = clock("08:00") + m * 60_000;
        if c.refresh(now, &s).is_empty() {
            continue;
        }
        read.push(m);
        let near = Part::new(Range::Near, "primary", Read { read_ms: now, to_ms: now, events: Arc::new(vec![event("own", "09:00")]) }, None);
        let out = Outcome { calendars: Some(vec![info("primary", true)]), reads: vec![near], failed: Some(CalendarError::Busy { retry_after_ms: None }) };
        c.read_ended(&client, out, now);
        c.refused(&client, now, None);
    }
    assert_eq!(read, [0, 5, 15, 35]);
    assert_eq!(times(&run(&mut c, &s, "08:41", "08:50")), ["08:45"]);
}

/// While Google asks to wait, the calendar stays connected, what was read
/// reminds, and an answer the user clicks goes out. A permission that is gone
/// is seen by the read after the wait.
#[gpui::test]
fn set_28_reminders_and_answers_do_not_wait_with_the_reads(cx: &mut TestAppContext) {
    let (r, mut i) = waiting_for_a_meeting(cx);
    let first = reads(&r);
    *r.cal.failing.lock().unwrap() = Some(CalendarError::Busy { retry_after_ms: Some(20 * 60_000) });
    let mut to = |i: &mut Idle, at: &str| {
        i.shared.borrow_mut().now_ms = clock(at);
        i.pass();
    };
    to(&mut i, "10:06");
    assert_eq!(reads(&r), first + 1, "asked and refused");
    *r.cal.failing.lock().unwrap() = None;
    to(&mut i, "10:15");
    assert_eq!(r.posted().len(), 1, "the reminder came");
    fini_app::integration::hub().unwrap().invites_arrived.lock().unwrap().push(arrived(0));
    to(&mut i, "10:16");
    let banner = r.posted().pop().unwrap().id;
    assert!(r.platform.click_action(&banner, Some("yes")));
    to(&mut i, "10:17");
    assert!(r.cal.calls.lock().unwrap().iter().any(|c| c.ends_with("accepted")), "{:?}", r.cal.calls.lock().unwrap());
    assert_eq!(reads(&r), first + 1, "and nothing was read meanwhile");
    assert!(connected(&r) && notices(&r).is_empty());
    r.cal.forget();
    to(&mut i, "10:25");
    assert!(connected(&r), "still waiting");
    to(&mut i, "10:26");
    assert!(!connected(&r));
    assert_eq!(notices(&r), [WITHDRAWN]);
}

// ---- the calendars read (D204) ---------------------------------------------

use fini_app::calendar::agenda::{read as read_agenda, wait_stored, Agenda, Outcome, Part, Range, Read};
use fini_app::calendar::book::{date, Account, Book};
use fini_provider::calendar::{CalendarInfo, Event, When};
use jiff::tz::TimeZone;
use jiff::ToSpan;

fn info(id: &str, owned: bool) -> CalendarInfo {
    CalendarInfo { id: id.into(), name: id.into(), primary: id == "primary", owned, shown: true }
}

fn event(id: &str, start: &str) -> Event {
    let s = clock(start);
    Event {
        id: id.into(),
        ical_uid: format!("{id}@google.com"),
        series: None,
        when: When::At { start_ms: s, end_ms: s + 3_600_000, zone: None },
        title: id.into(),
        location: String::new(),
        description: String::new(),
        organizer: Default::default(),
        mine: true,
        guests: vec![],
        guests_omitted: false,
        join: None,
        link: None,
    }
}

/// Reads until everything that is due has come, on this thread.
fn whole(cal: &OfflineCalendar, have: Option<Agenda>, now: i64) -> Outcome {
    futures::executor::block_on(read_agenda(cal, &have.unwrap_or_default(), now, &dc::melbourne(), &Default::default()))
}

fn background(cal: &OfflineCalendar) -> Vec<String> {
    std::mem::take(&mut *cal.background.lock().unwrap())
}

/// Today and the next 7 days every five minutes; the list and the days up to
/// 30 every hour, and those days again after midnight.
#[test]
fn win_28_the_near_days_are_read_often_and_the_rest_hourly() {
    let s = settings();
    let cal = OfflineCalendar::new(true, vec![]);
    cal.calendars.lock().unwrap().push(info("team", false));
    let mut c = Center::default();
    let mut pass = |now: i64| {
        for (a, have) in c.refresh(now, &s) {
            c.read_ended(&a, whole(&cal, have, now), now);
        }
        (std::mem::take(&mut *cal.calls.lock().unwrap()).len(), background(&cal))
    };
    assert_eq!(pass(clock("08:00")), (1, ["calendars", "near team", "later primary", "later team"].map(String::from).to_vec()));
    assert_eq!(pass(clock("08:04")), (0, vec![]));
    assert_eq!(pass(clock("08:05")), (1, vec!["near team".to_string()]));
    assert_eq!(pass(clock("08:59")), (1, vec!["near team".to_string()]));
    assert_eq!(pass(clock("09:04")).1.len(), 4, "an hour after the first");
    assert_eq!(pass(clock("23:58")).1.len(), 4);
    assert_eq!(pass(clock("23:58") + 6 * 60_000).1, ["near team", "later primary", "later team"], "a new day");
}

/// An hour of every day and a date of every day, from 15 December to 15 March.
fn every_day(zone: &TimeZone) -> Vec<Event> {
    let first: jiff::civil::Date = "2026-12-15".parse().unwrap();
    (0..90i64)
        .flat_map(|n| {
            let d = first.checked_add(n.days()).unwrap();
            let start_ms = d.at(9, 0, 0, 0).to_zoned(zone.clone()).unwrap().timestamp().as_millisecond();
            let timed = When::At { start_ms, end_ms: start_ms + 3_600_000, zone: None };
            [("hour", timed), ("date", When::Days { from: d.to_string(), to: d.tomorrow().unwrap().to_string() })].map(|(k, when)| Event { when, title: format!("{k} {d}"), ..event(&format!("{k}-{d}"), "10:00") })
        })
        .collect()
}

/// The days of the book that lack one of [`every_day`]'s two events.
fn lacking(a: &Agenda, now: i64, zone: &TimeZone) -> Vec<String> {
    let account = Account { id: AccountId::new("client"), name: "Client".into(), color: 1 };
    let b = Book::new(vec![(account, a.clone())], zone.clone(), date(now, zone), false);
    assert_eq!(b.days.len(), 31);
    let has = |d: &fini_app::calendar::book::Day, k: &str| d.items.iter().any(|i| b.entries[i.entry].title == format!("{k} {}", d.date));
    b.days.iter().filter(|d| !has(d, "hour") || !has(d, "date")).map(|d| d.date.to_string()).collect()
}

/// Read as the loop does, over the turn of the year: today and each of the
/// next 30 days have their events, also right after midnight, while the later
/// days are still those of the evening before.
#[test]
fn win_28_no_day_is_left_out_over_the_new_year() {
    for name in ["Australia/Melbourne", "UTC", "America/Los_Angeles"] {
        let zone = TimeZone::get(name).unwrap();
        let cal = OfflineCalendar::new(true, vec![]);
        cal.agenda.lock().unwrap().insert("primary".into(), every_day(&zone));
        let mut kept = Agenda::default();
        for day in 0..20i64 {
            let midnight = "2026-12-20".parse::<jiff::civil::Date>().unwrap().checked_add(day.days()).unwrap();
            let midnight = midnight.to_zoned(zone.clone()).unwrap().timestamp().as_millisecond();
            for min in [1, 6, 10 * 60 + 5, 10 * 60 + 10, 23 * 60 + 58] {
                let now = midnight + min * 60_000;
                for have in [Agenda::default(), kept.clone()] {
                    let out = futures::executor::block_on(read_agenda(&cal, &have, now, &zone, &Default::default()));
                    assert!(out.failed.is_none());
                    kept = have;
                    kept.take(out, now);
                    assert_eq!(lacking(&kept, now, &zone), [""; 0], "{name}, day {day}, minute {min}");
                }
            }
        }
    }
}

/// Google refuses the near days of a calendar in the first read after
/// midnight: its later days must not move on without them, or the day between
/// the two is in neither.
#[test]
fn win_28_a_refused_read_after_midnight_leaves_no_gap() {
    let (zone, evening) = (dc::melbourne(), at("2026-12-28T23:58:00+11:00"));
    let cal = OfflineCalendar::new(true, vec![]);
    cal.agenda.lock().unwrap().insert("primary".into(), every_day(&zone));
    let mut a = Agenda::default();
    a.take(whole(&cal, None, evening), evening);
    cal.broken.lock().unwrap().push("near primary".into());
    let now = evening + 5 * 60_000;
    a.take(whole(&cal, Some(a.clone()), now), now);
    // The new last day is not read yet; nothing else is missing.
    assert_eq!(lacking(&a, now, &zone), ["2027-01-28"]);
    cal.broken.lock().unwrap().clear();
    let now = now + 5 * 60_000;
    a.take(whole(&cal, Some(a.clone()), now), now);
    assert_eq!(lacking(&a, now, &zone), [""; 0]);
}

/// Each range ends at a local midnight, also over a change of the clocks.
#[test]
fn win_28_the_days_read_are_local_days() {
    let cal = OfflineCalendar::new(true, vec![]);
    // 30 March 2027, 20:00 in Melbourne; the clocks go back on 4 April.
    let now = at("2027-03-30T20:00:00+11:00");
    let out = whole(&cal, None, now);
    let ends: Vec<i64> = out.reads.iter().map(|r| r.read.to_ms).collect();
    assert_eq!(ends, [at("2027-04-07T00:00:00+10:00"), at("2027-04-30T00:00:00+10:00")]);
    let mut a = Agenda::default();
    a.take(out, now);
    assert_eq!(whole(&cal, Some(a), now + 60_000).reads.len(), 1, "the near days alone");
}

/// With reminders off the calendar is read all the same.
#[test]
fn win_28_the_calendar_is_read_with_reminders_off() {
    let mut s = settings();
    s.calendar.reminders.enabled = false;
    let mut c = Center::default();
    assert_eq!(c.refresh(clock("08:00"), &s).len(), 1);
    c.loaded(&AccountId::new("client"), vec![meeting("m", "10:30")]);
    assert!(run(&mut c, &s, "09:00", "11:00").is_empty());
}

/// A shared calendar is read and never reminds, nor does an all-day event.
/// The user's own calendar reminds though it is not ticked.
#[test]
fn set_28_only_timed_events_of_owned_calendars_remind() {
    let (s, client) = (settings(), AccountId::new("client"));
    let cal = OfflineCalendar::new(true, vec![]);
    cal.calendars.lock().unwrap().extend([info("team", false), CalendarInfo { shown: false, ..info("side", true) }]);
    let day = Event { when: When::Days { from: "2026-12-22".into(), to: "2026-12-23".into() }, ..event("day", "10:00") };
    cal.agenda.lock().unwrap().extend([("primary".to_string(), vec![event("own", "10:30"), day]), ("team".into(), vec![event("theirs", "10:30")]), ("side".into(), vec![event("side", "10:40"), event("own", "10:30")])]);
    let mut c = Center::default();
    let have = c.refresh(clock("09:00"), &s).pop().unwrap().1;
    let out = whole(&cal, have, clock("09:00"));
    assert_eq!(out.reads.iter().filter(|r| r.range == Range::Near).map(|r| r.read.events.len()).collect::<Vec<_>>(), [2, 1, 2]);
    c.read_ended(&client, out, clock("09:00"));
    let r = run(&mut c, &s, "09:00", "10:29");
    assert_eq!(r.iter().map(|x| (x.0.as_str(), x.1.title.as_str())).collect::<Vec<_>>(), [("10:15", "own"), ("10:25", "side")]);
}

/// One calendar that Google refuses leaves the others as fresh as ever and its
/// own events as they were. A calendar that is no longer listed goes.
#[gpui::test]
fn win_28_one_calendar_in_trouble_does_not_stop_the_others(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    r.shared.borrow_mut().settings = settings();
    r.cal.calendars.lock().unwrap().insert(0, info("team", false));
    r.cal.agenda.lock().unwrap().insert("team".into(), vec![event("theirs", "10:30")]);
    let client = AccountId::new("client");
    // What an earlier version stored goes with the first read.
    store().put_state(&client, "calendar:upcoming", b"[]").unwrap();
    r.tick(cx, clock("10:00"));
    let all = ["calendar:events|later|primary", "calendar:events|later|team", "calendar:events|near|primary", "calendar:events|near|team", "calendar:list", "calendar:times"];
    assert_eq!(kept("client", "calendar:"), all);
    r.cal.broken.lock().unwrap().push("team".into());
    r.tick(cx, clock("10:06"));
    wait_stored();
    let a = Agenda::stored(&store(), &client);
    let near = |id: &str| a.read(Range::Near, id).unwrap();
    assert_eq!((near("primary").read_ms, near("team").read_ms), (clock("10:06"), clock("10:00")));
    assert_eq!(near("team").events[0].title, "theirs");
    r.cal.calendars.lock().unwrap().remove(0);
    r.tick(cx, clock("11:01"));
    assert_eq!(kept("client", "calendar:"), ["calendar:events|later|primary", "calendar:events|near|primary", "calendar:list", "calendar:times"]);
}

/// How often the calendar and the months were read since the last look. A read asks for
/// the list of calendars, the events of the next days, or both.
fn tries(cal: &OfflineCalendar) -> (usize, usize) {
    let all = std::mem::take(&mut *cal.background.lock().unwrap());
    let of = |what: &str| all.iter().filter(|c| c.starts_with(what)).count();
    let events = std::mem::take(&mut *cal.calls.lock().unwrap()).iter().filter(|c| *c == "upcoming").count();
    (events.max(of("calendars")), of("month"))
}

/// The mail is there and stays as it was: it is only asked for by Refresh.
fn quiet_mail() {
    let hub = fini_app::integration::hub().unwrap();
    hub.status.lock().unwrap().entry(AccountId::new("client")).or_default().last_ok_ms = Some(1);
}

/// "Check for new mail" does not hold the calendar back: without a connection it is tried
/// every 30 s, and it comes back though no mail was asked for (REQ-SET-21, D247).
#[gpui::test]
fn set_21_an_offline_calendar_comes_back_without_the_mail(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    r.shared.borrow_mut().settings = settings();
    quiet_mail();
    let start = clock("10:00");
    r.tick(cx, start);
    assert_eq!(tries(&r.cal).0, 1);
    *r.cal.failing.lock().unwrap() = Some(CalendarError::Offline(String::new()));
    let off = start + 6 * 60_000;
    r.tick(cx, off);
    assert_eq!(tries(&r.cal).0, 1, "the read that failed");
    let mut at = vec![];
    for s in (5..=100).step_by(5) {
        r.tick(cx, off + s * 1000);
        at.extend(std::iter::repeat_n(s, tries(&r.cal).0));
    }
    assert_eq!(at, [30, 60, 90], "one try every 30 s, no more");
    *r.cal.failing.lock().unwrap() = None;
    let mut at = vec![];
    for s in (105..=240).step_by(5) {
        r.tick(cx, off + s * 1000);
        at.extend(std::iter::repeat_n(s, tries(&r.cal).0));
    }
    assert_eq!(at, [120], "back, and then as ever");
    // Google's own errors wait as they did.
    *r.cal.failing.lock().unwrap() = Some(CalendarError::Other("503".into()));
    let bad = off + 10 * 60_000;
    r.tick(cx, bad);
    assert_eq!(tries(&r.cal).0, 1);
    r.tick(cx, bad + 35_000);
    r.tick(cx, bad + 70_000);
    assert_eq!(tries(&r.cal).0, 0);
}

/// A read that takes long is not asked for a second time.
#[gpui::test]
fn set_21_an_offline_calendar_is_read_once_at_a_time(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    r.shared.borrow_mut().settings = settings();
    quiet_mail();
    *r.cal.failing.lock().unwrap() = Some(CalendarError::Offline(String::new()));
    let off = clock("10:00");
    r.tick(cx, off);
    assert_eq!(tries(&r.cal).0, 1);
    let cal = r.cal.clone();
    // The fake looks here before it answers, so it gives no answer now.
    let hangs = cal.failing.lock().unwrap();
    let hub = fini_app::integration::hub().unwrap();
    for s in [30, 60, 90, 120] {
        cx.update(|cx| r.calendar.tick(&hub, &r.shared, off + s * 1000, cx));
    }
    drop(hangs);
    // Every read that was begun has asked by now.
    crate::calendar_view::work_done();
    assert_eq!(tries(&cal).0, 1);
    r.tick(cx, off + 121_000);
}

/// Launched without a connection: the stored events remind, those of an
/// earlier version too. A row that cannot be read is as if it were not there.
#[gpui::test]
fn set_28_a_launch_without_a_connection_reminds_from_the_store(cx: &mut TestAppContext) {
    let client = AccountId::new("client");
    for old in [false, true] {
        let mut r = Rig::new(cx, true);
        r.shared.borrow_mut().settings = settings();
        if old {
            store().put_state(&client, "calendar:upcoming", &serde_json::to_vec(&[meeting("m", "10:30")]).unwrap()).unwrap();
        } else {
            r.cal.ahead.lock().unwrap().push(meeting("m", "10:30"));
            r.tick(cx, clock("10:00"));
            wait_stored();
            store().put_state(&client, "calendar:events|later|primary", b"not json").unwrap();
        }
        // Google has not answered yet.
        let mut c = Center::default();
        assert!(c.refresh(clock("10:01"), &settings())[0].1.is_none(), "the store has not been looked at");
        c.stored(&client, Agenda::stored(&store(), &client));
        assert_eq!(c.due(clock("10:15"), &settings(), &dc::melbourne()).len(), 1, "earlier version: {old}");
        store().delete_state(&client, "calendar:reminded").unwrap();
        *r.cal.failing.lock().unwrap() = Some(CalendarError::Offline(String::new()));
        r.calendar = CalendarLoop::new(&fini_app::integration::hub().unwrap(), r.platform.clone());
        r.tick(cx, clock("10:15"));
        assert_eq!(r.posted().len(), 1, "earlier version: {old}");
    }
}

/// A read that ends after its account was removed stores nothing.
#[gpui::test]
fn sec_29_a_calendar_read_that_ends_after_the_removal_is_not_stored(cx: &mut TestAppContext) {
    let _r = Rig::new(cx, true);
    let (s, client) = (settings(), AccountId::new("client"));
    let cal = OfflineCalendar::new(true, vec![]);
    let mut c = Center::default();
    let have = c.refresh(clock("09:00"), &s).pop().unwrap().1;
    let out = whole(&cal, have, clock("09:00"));
    fini_app::reader::invite::forget(&client, &[]);
    c.read_ended(&client, out, clock("09:01"));
    fini_app::reader::invite::connected(&client);
    assert!(kept("client", "calendar:").is_empty(), "{:?}", kept("client", "calendar:"));
}

/// The row of an earlier version covers every calendar the user owns. It stays
/// until each of those has been read, and reminds beside what has come.
#[test]
fn set_28_the_old_row_stays_until_every_owned_calendar_was_read() {
    let _keep = dc::shared_with_invite(0);
    let (s, client) = (settings(), AccountId::new("client"));
    store().put_state(&client, "calendar:upcoming", &serde_json::to_vec(&[meeting("own", "10:30"), meeting("side", "10:40")]).unwrap()).unwrap();
    let cal = OfflineCalendar::new(true, vec![]);
    cal.calendars.lock().unwrap().extend([info("side", true), info("team", false)]);
    // The meeting on the user's own calendar moved; Side is in trouble.
    cal.agenda.lock().unwrap().extend([("primary".to_string(), vec![event("own", "11:30")]), ("side".into(), vec![event("side", "10:40")])]);
    cal.broken.lock().unwrap().extend(["side".to_string(), "team".into()]);
    let mut c = Center::default();
    c.refresh(clock("09:00"), &s);
    let have = Agenda::stored(&store(), &client);
    c.stored(&client, have.clone());
    c.read_ended(&client, whole(&cal, Some(have), clock("09:00")), clock("09:00"));
    assert_eq!(kept("client", "calendar:upcoming").len(), 1);
    assert_eq!(times(&run(&mut c, &s, "10:15", "10:26")), ["10:25"], "Side's, and not the moved one");
    // Team is someone else's: it never reminded, and does not hold the row.
    cal.broken.lock().unwrap().remove(0);
    let have = c.refresh(clock("10:27"), &s).pop().unwrap().1;
    c.read_ended(&client, whole(&cal, have, clock("10:27")), clock("10:27"));
    assert!(kept("client", "calendar:upcoming").is_empty());
    assert_eq!(times(&run(&mut c, &s, "10:27", "11:20")), ["10:40", "11:15"]);
}

/// Events that did not change are not written again; when they were read is.
#[test]
fn win_28_a_calendar_that_did_not_change_is_not_written_again() {
    let _keep = dc::shared_with_invite(0);
    let (s, client) = (settings(), AccountId::new("client"));
    let cal = OfflineCalendar::new(true, vec![]);
    let events = |t: &str| cal.agenda.lock().unwrap().insert("primary".into(), vec![event("own", t)]);
    let mut c = Center::default();
    let mut pass = |t: &str| {
        let now = clock(t);
        let have = c.refresh(now, &s).pop().unwrap().1;
        c.read_ended(&client, whole(&cal, have, now), now);
        wait_stored();
        store().get_state(&client, "calendar:events|near|primary").unwrap()
    };
    events("10:30");
    assert!(pass("09:00").is_some());
    store().put_state(&client, "calendar:events|near|primary", b"mark").unwrap();
    assert_eq!(pass("09:05").unwrap(), b"mark");
    events("10:45");
    assert_ne!(pass("09:10").unwrap(), b"mark");
    let near = |a: &Agenda| a.read(Range::Near, "primary").unwrap().read_ms;
    pass("09:15");
    assert_eq!(near(&Agenda::stored(&store(), &client)), clock("09:15"));
}

/// A read compared with events that have gone or changed since is passed over:
/// taken in, the store would be left without them.
#[test]
fn win_28_a_read_that_says_unchanged_counts_only_against_what_is_there() {
    let _keep = dc::shared_with_invite(0);
    let now = clock("09:00");
    let cal = OfflineCalendar::new(true, vec![]);
    cal.agenda.lock().unwrap().insert("primary".into(), vec![event("own", "10:30")]);
    let mut a = Agenda::default();
    a.take(whole(&cal, None, now), now);
    let late = whole(&cal, Some(a.clone()), now + 300_000);
    // The calendar went off and on again: nothing is stored any more.
    let mut again = Agenda::default();
    let rows = again.take(late, now + 300_000);
    assert!(rows.iter().all(|r| !r.key.starts_with("calendar:events")), "{rows:?}");
    assert!(again.read(Range::Near, "primary").is_none());
}

/// Rows still queued when the calendar goes off, or the account is removed, go
/// too, and nothing is written after that.
#[gpui::test]
fn sec_29_queued_events_do_not_outlive_the_calendar_or_the_account(cx: &mut TestAppContext) {
    let client = AccountId::new("client");
    for removed in [false, true] {
        let _r = Rig::new(cx, true);
        let mut s = settings();
        let cal = OfflineCalendar::new(true, vec![]);
        let mut c = Center::default();
        c.put_away(&s, &Default::default());
        c.refresh(clock("09:00"), &s);
        let (first, late) = (whole(&cal, None, clock("09:00")), whole(&cal, None, clock("09:01")));
        // The writer is busy, so what follows waits in the queue.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let _busy = store().writer().submit(move |_| {
            let _ = wait.recv();
            Ok(())
        });
        c.read_ended(&client, first, clock("09:00"));
        assert!(in_store("client", "calendar:").is_empty(), "still queued");
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let _ = go.send(());
        });
        if removed {
            fini_app::reader::invite::forget(&client, &[]);
            store().wipe_late(&client).unwrap();
        } else {
            s.calendar.accounts.insert("client".into(), false);
            c.put_away(&s, &Default::default());
        }
        c.read_ended(&client, late, clock("09:01"));
        fini_app::reader::invite::connected(&client);
        assert!(kept("client", "calendar:").is_empty(), "removed: {removed}: {:?}", kept("client", "calendar:"));
    }
}

/// The later days end 30 days from today in local days, also in the last hour
/// of a day in the 30 days before the clocks go forward.
#[test]
fn win_28_the_later_days_stay_hourly_before_the_clocks_change() {
    let cal = OfflineCalendar::new(true, vec![]);
    // The clocks go forward on 4 October 2026.
    let now = at("2026-09-20T23:10:00+10:00");
    let mut a = Agenda::default();
    a.take(whole(&cal, None, now), now);
    assert_eq!(whole(&cal, Some(a), now + 300_000).reads.len(), 1, "the near days alone");
}

/// What the store held comes too late when Google was quicker.
#[test]
fn set_28_the_stored_events_do_not_replace_a_read() {
    let (s, client) = (settings(), AccountId::new("client"));
    let cal = OfflineCalendar::new(true, vec![]);
    cal.agenda.lock().unwrap().insert("primary".into(), vec![event("own", "10:30")]);
    let mut c = Center::default();
    c.refresh(clock("09:00"), &s);
    c.read_ended(&client, whole(&cal, None, clock("09:00")), clock("09:00"));
    c.stored(&client, Agenda::default());
    assert_eq!(times(&run(&mut c, &s, "10:00", "10:20")), ["10:15"]);
}

/// Join on a banner starts Fini: the click comes before the stored events.
#[gpui::test]
fn set_28_join_works_when_the_click_started_fini(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    r.shared.borrow_mut().settings = settings();
    r.cal.ahead.lock().unwrap().push(meeting("m", "10:30"));
    r.tick(cx, clock("10:15"));
    wait_stored();
    let id = r.posted()[0].id.clone();
    let clicked = Center::default().click(&id, Some("join"), clock("10:16"));
    assert!(matches!(&clicked, fini_app::calendar::Click::Join(url) if url == "https://meet.google.com/abc-defg-hij"));
}

/// An account that is not connected yet, or cannot be, reminds from the store.
#[gpui::test]
fn set_28_an_account_that_is_not_connected_reminds_from_the_store(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    r.shared.borrow_mut().settings = settings();
    r.cal.ahead.lock().unwrap().push(meeting("m", "10:30"));
    r.tick(cx, clock("10:00"));
    wait_stored();
    let hub = fini_app::integration::hub().unwrap();
    hub.calendars.lock().unwrap().remove(&AccountId::new("client"));
    r.calendar = CalendarLoop::new(&hub, r.platform.clone());
    r.tick(cx, clock("10:15"));
    assert_eq!(r.posted().len(), 1);
}
