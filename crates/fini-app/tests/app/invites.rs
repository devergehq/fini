//! Invite cards end to end (REQ-ATT-22, REQ-ATT-23, REQ-ATT-41, REQ-PRV-31):
//! the live offline path with an in-memory calendar, driven by clicks. No
//! network, no real account, no real send.

use fini_app::design_capture::{self as dc, INVITES};
use fini_app::integration::offline::OfflineCalendar;
use fini_app::reader::invite::{self, desk, face, Act, Button, Entry, Face, Facts, Lookup, Who};
use fini_app::views::main::model::SharedRef;
use fini_app::views::main::MainView;
use fini_core::ids::AccountId;
use fini_core::HumanCaller;
use fini_mime::invite::When;
use fini_provider::calendar::{CalendarError, CalendarEvent, Consent, Response};
use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};
use std::sync::Arc;
use std::time::Duration;

fn event(uid: &str, me: &str, r: Response) -> CalendarEvent {
    CalendarEvent { id: format!("e-{uid}"), ical_uid: uid.into(), cancelled: false, me: Some((me.into(), r)), link: None, imported: false, original_start_ms: None }
}

struct Rig<'a> {
    vcx: &'a mut VisualTestContext,
    shared: SharedRef,
    cal: Arc<OfflineCalendar>,
}

/// The reader showing fixture invite `n` in Client's mail, with `cal` as Client's calendar.
fn open<'a>(cx: &'a mut TestAppContext, n: usize, cal: OfflineCalendar) -> Rig<'a> {
    fini_app::compose::install_human(HumanCaller::for_tests());
    let shared = dc::shared_with_invite(n);
    let cal = Arc::new(cal);
    fini_app::integration::hub().unwrap().calendars.lock().unwrap().insert(AccountId::new("client"), cal.clone());
    let s2 = shared.clone();
    cx.update(|cx| fini_app::app::init(cx, s2));
    dc::prepare_reader("invite");
    let s3 = shared.clone();
    let handle = cx.add_window(move |window, cx| MainView::new(dc::scene_model(s3, "invite"), None, window, cx));
    let vcx = Box::leak(Box::new(VisualTestContext::from_window(handle.into(), cx)));
    vcx.simulate_resize(size(px(1440.), px(944.)));
    vcx.run_until_parked();
    let mut r = Rig { vcx, shared, cal };
    r.settle();
    r
}

impl Rig<'_> {
    /// Let the I/O runtime finish what was asked and the UI take it.
    fn settle(&mut self) {
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(5));
            self.vcx.executor().advance_clock(Duration::from_millis(60));
            self.vcx.run_until_parked();
        }
        self.vcx.update(|w, _| w.refresh());
        self.vcx.run_until_parked();
    }
    fn click(&mut self, sel: &'static str) {
        let b = self.vcx.debug_bounds(sel).unwrap_or_else(|| panic!("`{sel}` is not drawn"));
        self.vcx.simulate_click(b.center(), Modifiers::default());
        self.settle();
    }
    fn drawn(&mut self, sel: &'static str) -> bool {
        self.vcx.debug_bounds(sel).is_some()
    }
    fn calls(&self) -> Vec<String> {
        self.cal.calls.lock().unwrap().clone()
    }
    fn entry(&self, n: usize) -> Entry {
        desk().borrow_mut().entry(&invite::Key::new(&AccountId::new("client"), &INVITES[n].invite())).clone()
    }
    fn sends(&self) -> usize {
        fini_app::compose::engine(&self.shared).borrow().sends.len()
    }
}

#[gpui::test]
fn att_23_opening_an_invite_only_looks_and_yes_is_one_patch(cx: &mut TestAppContext) {
    let mut r = open(cx, 0, OfflineCalendar::new(true, vec![event("quarterly", "patrick@client.example", Response::NeedsAction)]));
    assert_eq!(r.calls(), ["list quarterly"], "opening the message writes nothing");
    r.click("invite-0-button-0");
    assert_eq!(r.calls(), ["list quarterly", "answer e-quarterly patrick@client.example accepted"]);
    assert_eq!(r.entry(0).remembered.answer(), Some(fini_mime::invite::Answer::Yes));
    assert_eq!(r.sends(), 0, "no mail is sent");
    // Change answer folds the three out; No replaces Yes.
    r.click("invite-0-button-0");
    assert_eq!(r.calls().len(), 2, "Change answer alone writes nothing");
    r.click("invite-0-button-2");
    assert_eq!(r.calls()[2], "answer e-quarterly patrick@client.example declined");
}

#[gpui::test]
fn prv_31_first_answer_explains_then_asks_google_once_then_answers(cx: &mut TestAppContext) {
    let mut r = open(cx, 0, OfflineCalendar::new(false, vec![event("quarterly", "patrick@client.example", Response::NeedsAction)]));
    assert!(r.calls().is_empty(), "nothing is asked of Google before the permission");
    r.click("invite-0-button-0");
    assert!(r.drawn("calendar-consent") && r.calls().is_empty(), "Fini explains first");
    r.click("consent-continue");
    assert_eq!(r.calls(), ["consent", "list quarterly", "answer e-quarterly patrick@client.example accepted"]);
    assert!(!r.drawn("calendar-consent") && !r.drawn("consent-waiting"));
    assert!(r.shared.borrow().settings.account("client").unwrap().calendar_access, "Settings keeps the permission");
    r.click("invite-0-button-0");
    r.click("invite-0-button-1");
    assert_eq!(r.calls().iter().filter(|c| *c == "consent").count(), 1, "once per account");
}

#[gpui::test]
fn prv_31_declined_or_closed_consent_sends_no_answer(cx: &mut TestAppContext) {
    let mut r = open(cx, 0, OfflineCalendar::new(false, vec![event("quarterly", "patrick@client.example", Response::NeedsAction)]));
    r.click("invite-0-button-1");
    r.click("consent-not-now");
    assert!(!r.drawn("calendar-consent") && r.calls().is_empty());
    for how in [Consent::Declined, Consent::WrongAccount("other@example.com".into()), Consent::Failed("no".into())] {
        *r.cal.consent.lock().unwrap() = how;
        r.click("invite-0-button-1");
        r.click("consent-continue");
        assert!(r.drawn("consent-declined"));
        r.vcx.update(|_, cx| cx.refresh_windows());
        desk().borrow_mut().consent_close();
        r.settle();
    }
    assert!(r.calls().iter().all(|c| c == "consent"), "{:?}", r.calls());
    assert!(!r.shared.borrow().settings.account("client").unwrap().calendar_access);
}

#[test]
fn prv_31_cancel_while_waiting_drops_the_answer_even_if_google_says_yes() {
    let (mut d, i, account) = (invite::Desk::default(), INVITES[0].invite(), AccountId::new("client"));
    let key = invite::Key::new(&account, &i);
    let who = [who("client", false)];
    d.click(&key, &i, &who, Act::Answer(fini_mime::invite::Answer::Yes));
    d.consent_continue();
    let jobs = d.take_jobs();
    let invite::Job::Consent { ticket, .. } = jobs[0] else { panic!("{jobs:?}") };
    d.consent_close();
    d.done(invite::Done::Consent { calendar: account.clone(), ticket, result: Consent::Granted }, |_| String::new(), 0);
    assert!(d.take_jobs().is_empty(), "the answer is not sent");
    assert_eq!(d.take_grants(), [(account, true)], "the permission itself is kept");
}

#[gpui::test]
fn att_41_add_then_answer_then_email_only_on_a_click_and_undo_takes_it_back(cx: &mut TestAppContext) {
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    r.click("invite-0-button-0");
    assert_eq!(r.calls().last().unwrap(), "import vendor patrick@client.example");
    r.click("invite-0-button-0");
    assert_eq!(r.calls().last().unwrap(), "answer imported-vendor patrick@client.example accepted");
    assert_eq!(r.sends(), 0, "answering an added event emails nobody");
    // Change answer, then Email my answer beside it.
    r.click("invite-0-button-1");
    let eng = fini_app::compose::engine(&r.shared);
    let raw = {
        let e = eng.borrow();
        assert_eq!(e.sends.len(), 1);
        assert_eq!(e.sends[0].state, fini_app::compose::store::SendState::Held, "it waits in the undo-send hold");
        String::from_utf8(e.sends[0].rfc822.clone()).unwrap()
    };
    let m = fini_mime::ParsedMessage::parse(raw.as_bytes());
    let (parts, _) = fini_mime::message::parts_and_html(&m.raw);
    let ics = parts.iter().find(|p| p.mime_type == "text/calendar").map(|p| String::from_utf8(p.bytes.clone()).unwrap()).expect("a calendar part").replace("\r\n ", "");
    assert!(ics.contains("METHOD:REPLY") && ics.contains("UID:vendor"), "{ics}");
    assert!(ics.contains("PARTSTAT=ACCEPTED") && ics.contains("mailto:billing@deverge.example"), "the invited address answers: {ics}");
    assert_eq!(ics.matches("ATTENDEE").count(), 1, "nobody else's answer");
    assert!(m.header("To").unwrap().value.contains("omar@suppliers.example"));
    assert!(raw.contains("method=REPLY") || raw.contains("method=\"REPLY\""), "{raw}");
    // Undo: gone, and no composer is left behind.
    r.vcx.update(|w, cx| {
        let v = w.root::<MainView>().flatten().unwrap();
        v.update(cx, |v, cx| v.run("fini.undo", None, w, cx));
    });
    r.settle();
    assert_eq!(eng.borrow().sends.len(), 0);
    assert_eq!(eng.borrow().composers.len(), 0);
    assert!(r.drawn("invite-0-button-1"), "Email my answer is offered again");
}

#[gpui::test]
fn att_22_a_narrow_pane_keeps_the_card_readable(cx: &mut TestAppContext) {
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    r.vcx.simulate_resize(size(px(1000.), px(944.)));
    r.settle();
    let card = r.vcx.debug_bounds("invite-0").unwrap();
    for s in ["title", "time", "sub", "chip", "button-0", "picker", "note"] {
        let b = r.vcx.debug_bounds(Box::leak(format!("invite-0-{s}").into_boxed_str())).unwrap();
        assert!(b.right() <= card.right() && b.left() >= card.left(), "{s} {b:?} leaves the card {card:?}");
    }
    assert!(r.vcx.debug_bounds("invite-0-title").unwrap().size.width > px(100.), "the title is not squeezed to nothing");
}

fn who(id: &str, granted: bool) -> Who {
    Who { id: AccountId::new(id), label: "Client".into(), address: format!("patrick@{id}.example"), colour: 3, granted }
}

fn at(s: &str) -> i64 {
    s.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

fn shown(n: usize, lookup: Lookup, accounts: &[Who]) -> Face {
    let e = Entry { lookup, ..Entry::default() };
    let i = INVITES[n].invite();
    face(&e, &Facts { invite: &i, accounts, sent_to: "patrick@client.example", earlier: None, now_ms: at("2026-12-21T00:00:00Z"), zone: &dc::melbourne(), email: None })
}

fn labels(f: &Face) -> Vec<&str> {
    f.buttons.iter().map(|b: &Button| b.label.as_str()).collect()
}

#[test]
fn att_23_the_card_never_claims_more_than_google_said() {
    let ok = [who("client", true)];
    let me = "patrick@client.example";
    // An event Fini added: Google does not tell the organiser.
    let mut added = event("quarterly", me, Response::Accepted);
    added.imported = true;
    let f = shown(0, Lookup::Found(added), &ok);
    assert!(f.note.1.contains("Google doesn't tell Ava") && !f.note.1.contains("told"), "{}", f.note.1);
    assert_eq!(labels(&f), ["Change answer", "Email my answer"]);
    // An ordinary answer offers no email.
    assert_eq!(labels(&shown(0, Lookup::Found(event("quarterly", me, Response::Accepted)), &ok)), ["Change answer"]);
    // Not a guest, or one date of a series that cannot be told: no answer buttons.
    let mut stranger = event("quarterly", me, Response::Accepted);
    stranger.me = None;
    for l in [Lookup::Found(stranger), Lookup::NoInstance] {
        assert_eq!(labels(&shown(0, l, &ok)), ["Open in Google Calendar"]);
    }
    // A cancellation claims removal only once Google Calendar was asked.
    assert_eq!(shown(2, Lookup::NotAsked, &[who("client", false)]).note.1, "Lena cancelled it.");
    assert!(shown(2, Lookup::Found(event("contract", me, Response::Accepted)), &ok).note.1.contains("still in Google Calendar"));
    // The API switched off is named, and offline does not lose the buttons.
    assert!(shown(0, Lookup::Failed(CalendarError::ApiDisabled), &ok).note.1.contains("Google Calendar API is off"));
    assert_eq!(labels(&shown(0, Lookup::Failed(CalendarError::Offline(String::new())), &ok)), ["Yes", "Maybe", "No"]);
}

#[test]
fn att_22_times_are_the_users_own() {
    let mel = dc::melbourne();
    let now = at("2026-12-21T00:00:00Z");
    let t = |a: &str, b: &str| invite::time_line(&When::At { ms: at(a), zone: None }, Some(&When::At { ms: at(b), zone: None }), now, &mel);
    assert_eq!(t("2026-12-22T04:00:00Z", "2026-12-22T04:30:00Z"), "Tue 22 Dec · 3:00 – 3:30 pm (Melbourne)");
    assert_eq!(t("2026-12-21T00:30:00Z", "2026-12-21T02:00:00Z"), "Today · 11:30 am – 1:00 pm (Melbourne)");
    assert_eq!(t("2026-12-22T11:00:00Z", "2026-12-22T14:00:00Z"), "Tue 22 Dec · 10:00 pm – Wed 23 Dec 1:00 am (Melbourne)");
    // Past the end of daylight saving, and in another year.
    assert_eq!(t("2027-06-22T05:00:00Z", "2027-06-22T05:30:00Z"), "Tue 22 Jun 2027 · 3:00 – 3:30 pm (Melbourne)");
    let day = |d: i8| When::Day(jiff::civil::date(2026, 12, d));
    assert_eq!(invite::time_line(&day(24), Some(&day(25)), now, &mel), "Thu 24 Dec · All day");
    assert_eq!(invite::time_line(&day(24), Some(&day(27)), now, &mel), "Thu 24 Dec – Sat 26 Dec · All day");
}

#[test]
fn att_22_another_time_zone_shows_both_clocks() {
    let sub = |start: &str, end: &str, tz: &str| {
        let mut i = (*INVITES[0].invite()).clone();
        i.start = When::At { ms: at(start), zone: Some(tz.into()) };
        i.end = Some(When::At { ms: at(end), zone: Some(tz.into()) });
        let e = Entry::default();
        face(&e, &Facts { invite: &i, accounts: &[who("client", true)], sent_to: "", earlier: None, now_ms: at("2026-12-21T00:00:00Z"), zone: &dc::melbourne(), email: None })
    };
    let f = sub("2026-12-22T04:00:00Z", "2026-12-22T04:30:00Z", "Asia/Tokyo");
    assert_eq!(f.time, "Tue 22 Dec · 3:00 – 3:30 pm (Melbourne)");
    assert!(f.sub.starts_with("1:00 – 1:30 pm in Tokyo · "), "{}", f.sub);
    // The day before, there.
    let f = sub("2026-12-22T04:00:00Z", "2026-12-22T04:30:00Z", "America/New_York");
    assert!(f.sub.starts_with("Mon 21 Dec 11:00 – 11:30 pm in New York · "), "{}", f.sub);
    // Sydney's clock reads the same as Melbourne's.
    assert!(!sub("2026-12-22T04:00:00Z", "2026-12-22T04:30:00Z", "Australia/Sydney").sub.contains(" in "));
}

#[test]
fn att_23_one_date_of_a_series_never_answers_the_series() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let account = AccountId::new("client");
    let mut one = event("weekly", "patrick@client.example", Response::NeedsAction);
    (one.id, one.original_start_ms) = ("one-date".into(), Some(at("2026-12-22T04:00:00Z")));
    let run = |events: Vec<CalendarEvent>| {
        let cal = Arc::new(OfflineCalendar::new(true, events));
        let all: invite::Calendars = [(account.clone(), cal.clone() as Arc<dyn fini_provider::calendar::CalendarApi>)].into();
        let key = invite::Key { account: account.clone(), uid: "weekly".into(), instance: at("2026-12-22T04:00:00Z").to_string() };
        let job = invite::Job::Answer { key, calendar: account.clone(), event: None, answer: fini_mime::invite::Answer::No, start: String::new() };
        rt.block_on(invite::run(job, all, Some(&HumanCaller::for_tests())));
        let calls = cal.calls.lock().unwrap().clone();
        calls
    };
    let series = event("weekly", "patrick@client.example", Response::Accepted);
    assert_eq!(run(vec![series.clone()]), ["list weekly"], "the series is left alone");
    assert_eq!(run(vec![series, one])[1], "answer one-date patrick@client.example declined");
}
