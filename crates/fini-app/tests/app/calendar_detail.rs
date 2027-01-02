//! An open event and the answers given in the Calendar view (REQ-WIN-29 to
//! REQ-WIN-31, D204, D208), over in-memory calendars: no network, no account.

use super::calendar_view::*;
use fini_app::calendar::area::Panel;
use fini_app::calendar::{answers, detail, live};
use fini_app::design_capture as dc;
use fini_app::integration::offline::OfflineCalendar;
use fini_app::integration::runtime::CalendarLoop;
use fini_app::state::mailbox::View;
use fini_app::views::calendar::block_note;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_provider::calendar::{CalendarError, Event, Guest, Person, Response, When};
use gpui::{point, px, size, TestAppContext};
use std::sync::Arc;

const ME: &str = "patrick@client.example";
const DAY: i64 = 24 * HOUR;

fn client() -> AccountId {
    AccountId::new("client")
}

fn invite(id: &str, from: i64) -> Event {
    let g = |name: &str, address: &str, answer, me: bool| Guest { person: Person { name: name.into(), address: address.into() }, answer, organizer: !me, optional: false, me };
    let guests = vec![g("Ava Lindqvist", "ava@northwind.example", Response::Accepted, false), g("Patrick", ME, Response::NeedsAction, true)];
    Event { mine: false, organizer: guests[0].person.clone(), guests, ..event(id, from) }
}

/// One date of the series `weekly`.
fn weekly(from: i64) -> Event {
    let at = jiff::Timestamp::from_millisecond(from).unwrap().strftime("%Y%m%dT%H%M%SZ");
    Event { id: format!("weekly_{at}"), ical_uid: "weekly@example.test".into(), series: Some("weekly".into()), title: "Weekly".into(), ..invite("x", from) }
}

fn sent(cal: &OfflineCalendar) -> Vec<String> {
    cal.calls.lock().unwrap().iter().filter(|c| c.starts_with("answer")).cloned().collect()
}

fn started(cx: &mut TestAppContext, events: Vec<Event>) -> (Win, Arc<OfflineCalendar>) {
    let (mut w, cal) = looped(cx, true, events);
    w.settle();
    calendar(&mut w);
    (w, cal)
}

/// Google can't be reached, and Fini has noticed.
fn cut(w: &mut Win, cal: &OfflineCalendar) {
    *cal.failing.lock().unwrap() = Some(CalendarError::Offline("no route".into()));
    let now = w.shared.borrow().now_ms;
    w.clock(now + 6 * MIN);
    w.settle();
    assert!(matches!(w.panel(), Some(Panel::Offline { .. })), "{:?}", w.panel());
}

/// The network is back: the account's mail comes through again.
fn restore(w: &mut Win, cal: &OfflineCalendar) {
    *cal.failing.lock().unwrap() = None;
    mail_came(w);
}

fn mail_came(w: &mut Win) {
    let hub = fini_app::integration::hub().unwrap();
    let mut all = hub.status.lock().unwrap();
    let s = all.entry(client()).or_default();
    s.last_ok_ms = Some(s.last_ok_ms.unwrap_or(0) + 1);
    drop(all);
    w.settle();
}

fn waiting(w: &Win) -> usize {
    match w.panel() {
        Some(Panel::Offline { waiting, .. }) => waiting,
        p => panic!("{p:?}"),
    }
}

fn line(w: &Win, title: &str, nth: usize) -> String {
    let p = w.page();
    let at = p.drawn.list.lines.iter().enumerate().filter(|(_, l)| l.item().is_some_and(|i| &*p.entry(i).title == title)).nth(nth);
    format!("cal-line-{}", at.unwrap_or_else(|| panic!("no {title}")).0)
}

fn answer_of(w: &Win, title: &str, nth: usize) -> Option<Response> {
    let p = w.page();
    let at = p.drawn.list.lines.iter().filter_map(|l| l.item()).filter(|i| &*p.entry(*i).title == title).nth(nth)?;
    p.entry(at).answer(p.shown)
}

fn notices(w: &Win) -> Vec<String> {
    w.shared.borrow().mailbox.notices.clone()
}

fn asks() -> usize {
    live::summary(dc::CALENDAR_NOW).asks
}

/// REQ-WIN-29, D204: in the strip an answer is to every date of a series, in
/// the detail of one date to that date, and its line says so.
#[gpui::test]
fn win_29_the_strip_answers_a_series_and_the_detail_one_date(cx: &mut TestAppContext) {
    let (mut w, cal) = started(cx, vec![weekly(LATER), weekly(LATER + DAY), event("Mine", LATER + HOUR)]);
    assert_eq!(asks(), 1);
    w.click("cal-ask-0-yes");
    assert_eq!(sent(&cal), [format!("answer weekly {ME} accepted")]);
    assert!(!w.has("cal-ask-0") && asks() == 0);
    assert_eq!((answer_of(&w, "Weekly", 0), answer_of(&w, "Weekly", 1)), (Some(Response::Accepted), Some(Response::Accepted)));
    let l = line(&w, "Weekly", 1);
    w.click(&l);
    assert!(w.has("cal-detail") && w.has("cal-answer-0-note"));
    // The answer it has is not given again.
    w.click("cal-answer-0-yes");
    assert_eq!(sent(&cal).len(), 1);
    w.click("cal-answer-0-maybe");
    assert_eq!(sent(&cal)[1..], [format!("answer {} {ME} tentative", weekly(LATER + DAY).id)]);
    assert_eq!((answer_of(&w, "Weekly", 0), answer_of(&w, "Weekly", 1)), (Some(Response::Accepted), Some(Response::Tentative)));
    // One's own event has nothing to answer.
    let l = line(&w, "Mine", 0);
    w.click(&l);
    assert!(w.has("cal-detail") && !w.has("cal-answer-0"));
}

/// D204: the keys answer a chosen invite that has no answer yet, once.
#[gpui::test]
fn win_29_y_m_and_n_answer_only_what_has_no_answer(cx: &mut TestAppContext) {
    let (mut w, cal) = started(cx, vec![event("Mine", LATER), weekly(LATER + HOUR), invite("Two", LATER + 3 * HOUR), invite("Three", LATER + 5 * HOUR)]);
    w.keys("t y m n");
    assert_eq!((w.on().0.as_str(), sent(&cal).len()), ("Mine", 0));
    w.keys("down y");
    assert_eq!(sent(&cal), [format!("answer {} {ME} accepted", weekly(LATER + HOUR).id)], "of a series, this date");
    w.keys("n m y");
    assert_eq!(sent(&cal).len(), 1, "changing an answer takes a click");
    // In the open detail as well.
    w.keys("down enter m");
    assert_eq!(sent(&cal)[1..], [format!("answer Two {ME} tentative")]);
    // A No takes the event out of the view, and Fini says where it went.
    w.keys("down n");
    assert_eq!(sent(&cal)[2..], [format!("answer Three {ME} declined")]);
    assert_eq!(w.listed(), ["Mine", "Weekly", "Two"]);
    assert_eq!(notices(&w), ["You said No to “Three”. Settings › Calendar can show events you declined."]);
    assert!(!w.has("cal-detail"));
    // Not from the palette, and not with another account's events hidden behind the chip.
    for c in ["yes", "maybe", "no"] {
        let id = format!("fini.calendar.{c}");
        assert!(!fini_app::commands::registry()[id.as_str()].in_palette(), "{id}");
    }
}

/// Past events are not there, but one that is on may still be answered; one
/// that has ended meanwhile is not answered by a key.
#[gpui::test]
fn win_29_a_key_does_not_answer_what_is_over(cx: &mut TestAppContext) {
    let (mut w, cal) = started(cx, vec![invite("Now", dc::CALENDAR_NOW - 30 * MIN), event("Mine", LATER)]);
    w.keys("up");
    w.shared.borrow_mut().now_ms = dc::CALENDAR_NOW + 31 * MIN;
    w.keys("y");
    assert!(sent(&cal).is_empty(), "{:?}", w.on());
}

/// REQ-WIN-30: offline an answer waits, is counted, can be changed and taken
/// back, and goes once when Google can be reached.
#[gpui::test]
fn win_30_an_answer_waits_offline_and_goes_once(cx: &mut TestAppContext) {
    let (mut w, cal) = started(cx, vec![invite("A", LATER), invite("B", LATER + 2 * HOUR), invite("C", LATER + 4 * HOUR)]);
    cut(&mut w, &cal);
    assert_eq!((waiting(&w), asks()), (0, 3));
    w.click("cal-ask-0-yes");
    assert_eq!((waiting(&w), asks()), (1, 2));
    assert!(w.has("cal-ask-0-back") && !w.has("cal-ask-0-yes") && w.has("cal-line-2-tag"));
    let p = w.page();
    let notes: Vec<_> = p.drawn.blocks.iter().map(|b| block_note(&p, p.entry((p.day, b.item))).unwrap()).collect();
    assert_eq!(notes, ["Yes waits", "needs your answer", "needs your answer"], "the grid says it too");
    // Another word before it went: only the last counts.
    let l = line(&w, "A", 0);
    w.click(&l);
    w.click("cal-answer-0-maybe");
    assert_eq!(waiting(&w), 1);
    // B is taken back in the strip, C in its detail.
    w.click("cal-ask-1-no");
    assert_eq!(waiting(&w), 2);
    w.click("cal-ask-1-back");
    assert_eq!(waiting(&w), 1);
    let l = line(&w, "C", 0);
    w.click(&l);
    w.keys("y");
    assert_eq!(waiting(&w), 2);
    w.keys("m");
    assert_eq!(answers::waiting(&client(), &invite("C", 0)).unwrap().answer, Response::Accepted, "a key changes no answer");
    w.click("cal-answer-0-back");
    assert_eq!(waiting(&w), 1);
    assert!(sent(&cal).is_empty(), "nothing was asked of Google");
    let calls = cal.calls.lock().unwrap().len();
    w.settle();
    assert_eq!(cal.calls.lock().unwrap().len(), calls, "nor is it asked again and again");
    // The mail comes through while the calendar does not: still nothing.
    mail_came(&mut w);
    assert_eq!((sent(&cal).len(), waiting(&w)), (0, 1));
    restore(&mut w, &cal);
    assert_eq!(sent(&cal), [format!("answer A {ME} tentative")]);
    assert_eq!((w.panel(), answers::count(|_| true), asks()), (None, 0, 2));
    assert!(!w.has("cal-bar") && !w.has("cal-ask-0-back") && w.has("cal-ask-1"), "drawn again by itself");
    assert_eq!(answer_of(&w, "A", 0), Some(Response::Tentative));
    w.settle();
    mail_came(&mut w);
    assert_eq!(sent(&cal).len(), 1);
    assert!(notices(&w).is_empty());
}

/// Fini learns that Google is away only from the answer itself: it is kept too.
#[gpui::test]
fn win_30_an_answer_that_finds_no_network_is_kept(cx: &mut TestAppContext) {
    let (mut w, cal) = started(cx, vec![invite("A", LATER), invite("B", LATER + HOUR)]);
    *cal.failing.lock().unwrap() = Some(CalendarError::Offline("no route".into()));
    w.click("cal-ask-0-yes");
    assert_eq!((sent(&cal).len(), waiting(&w)), (1, 1));
    w.click("cal-ask-1-no");
    assert_eq!((sent(&cal).len(), waiting(&w)), (1, 2), "now it knows");
    cal.calls.lock().unwrap().clear();
    restore(&mut w, &cal);
    assert_eq!(sent(&cal), [format!("answer A {ME} accepted"), format!("answer B {ME} declined")], "in the order given");
}

/// Never after the event began, nor when it moved, was cancelled or was
/// answered somewhere else. Fini says which.
#[gpui::test]
fn win_30_an_answer_that_waited_too_long_is_not_sent(cx: &mut TestAppContext) {
    type Change = fn(&mut Vec<Event>);
    let cases: [(&str, i64, Change, &str); 6] = [
        ("begun, still offline", LATER + 1, |_| (), "“A” started before Fini could send your Yes, so it wasn't sent."),
        ("moved", 0, |e| e[0].when = When::At { start_ms: LATER + HOUR, end_ms: LATER + 2 * HOUR, zone: None }, "“A” was moved or cancelled, so your Yes wasn't sent. If it still needs an answer, give it again."),
        ("moved by half an hour", 0, |e| e[0].when = When::At { start_ms: LATER + 30 * MIN, end_ms: LATER + 90 * MIN, zone: None }, "“A” was moved or cancelled, so your Yes wasn't sent. If it still needs an answer, give it again."),
        ("moved far", 0, |e| e[0].when = When::At { start_ms: LATER + DAY, end_ms: LATER + DAY + HOUR, zone: None }, "“A” was moved or cancelled, so your Yes wasn't sent. If it still needs an answer, give it again."),
        ("cancelled", 0, |e| drop(e.remove(0)), "“A” was moved or cancelled, so your Yes wasn't sent. If it still needs an answer, give it again."),
        ("answered elsewhere", 0, |e| e[0].guests[1].answer = Response::Declined, "You answered “A” somewhere else since: No. Your Yes wasn't sent."),
    ];
    for (what, now, change, says) in cases {
        let (mut w, cal) = started(cx, vec![invite("A", LATER), event("Mine", LATER + 6 * HOUR)]);
        cut(&mut w, &cal);
        w.click("cal-ask-0-yes");
        assert_eq!(waiting(&w), 1, "{what}");
        change(cal.agenda.lock().unwrap().get_mut(PRIMARY).unwrap());
        if now > 0 {
            w.clock(now);
            w.settle();
            assert_eq!(answers::count(|_| true), 0, "{what}");
        }
        restore(&mut w, &cal);
        assert!(sent(&cal).is_empty(), "{what}");
        assert_eq!(answers::count(|_| true), 0, "{what}");
        assert_eq!(notices(&w), [says], "{what}");
        assert!(!w.has("cal-ask-0-back"), "{what}: drawn again by itself");
        answers::forget(&client());
        *fini_app::reader::invite::desk().borrow_mut() = Default::default();
        fini_app::reader::invite::desk().borrow_mut().set_zone(dc::melbourne());
        fini_app::integration::hub().unwrap().status.lock().unwrap().clear();
    }
}

/// An event of Week or Month has no address to answer with, so Google is asked
/// for it. If the event begins meanwhile, the answer is not sent.
#[gpui::test]
fn win_30_an_answer_is_not_sent_when_the_event_begins_during_the_last_look(cx: &mut TestAppContext) {
    for (left, takes, goes) in [(300, 400, false), (HOUR, 50, true)] {
        let mut a = invite("A", LATER);
        a.guests[1].person.address.clear();
        let (mut w, cal) = started(cx, vec![a]);
        cut(&mut w, &cal);
        w.click("cal-ask-0-yes");
        assert_eq!(waiting(&w), 1, "{left}");
        cal.agenda.lock().unwrap().get_mut(PRIMARY).unwrap()[0].guests[1].person.address = ME.into();
        *cal.event_takes.lock().unwrap() = std::time::Duration::from_millis(takes);
        w.clock(LATER - left);
        restore(&mut w, &cal);
        assert!(cal.background.lock().unwrap().iter().any(|c| c == "event primary A"), "{left}: Google was asked");
        assert_eq!(answers::count(|_| true), 0, "{left}");
        if goes {
            assert_eq!((sent(&cal), notices(&w)), (vec![format!("answer A {ME} accepted")], vec![]));
        } else {
            assert_eq!((sent(&cal), notices(&w)), (vec![], vec!["“A” started before Fini could send your Yes, so it wasn't sent.".to_string()]));
        }
        answers::forget(&client());
        *fini_app::reader::invite::desk().borrow_mut() = Default::default();
        fini_app::reader::invite::desk().borrow_mut().set_zone(dc::melbourne());
        fini_app::integration::hub().unwrap().status.lock().unwrap().clear();
    }
}

/// What waits is in the account's store: it goes after a relaunch, and it goes
/// with the calendar when that is turned off.
#[gpui::test]
fn win_30_a_waiting_answer_survives_a_relaunch_and_goes_with_the_calendar(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let paths = fini_store::StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = Arc::new(fini_store::Store::open(paths, &fini_core::secret::MemorySecretStore::new()).unwrap());
    store.upsert_account(&fini_core::Account::new(client(), ME, fini_core::ProviderKind::Gmail, fini_core::Ownership::Client)).unwrap();
    let (mut w, cal) = looped(cx, true, vec![invite("A", LATER), invite("B", LATER + HOUR)]);
    fini_app::storage::Storage::new(store.clone(), Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), dir.path().join("dl")).install(None);
    let kept = || store.get_state(&client(), "calendar:waiting").unwrap().is_some();
    w.settle();
    calendar(&mut w);
    cut(&mut w, &cal);
    w.click("cal-ask-0-yes");
    assert!(kept());
    // Quit, and started again with the network still away.
    answers::forget(&client());
    let hub = fini_app::integration::hub().unwrap();
    *fini_app::reader::invite::desk().borrow_mut() = Default::default();
    fini_app::reader::invite::desk().borrow_mut().set_zone(dc::melbourne());
    let platform = Arc::new(fini_platform::fake::FakePlatform::default());
    let again = |w: &mut Win| w.ui = Some(fini_app::integration::runtime::UiLoop::new(hub.clone(), w.shared.clone()).with_calendar(CalendarLoop::new(&hub, platform.clone())));
    again(&mut w);
    w.settle();
    assert_eq!((waiting(&w), sent(&cal).len()), (1, 0));
    restore(&mut w, &cal);
    assert_eq!(sent(&cal), [format!("answer A {ME} accepted")]);
    assert!(!kept());
    // One more, and then the calendar goes off.
    cut(&mut w, &cal);
    w.click("cal-ask-0-no");
    assert!(kept());
    w.shared.borrow_mut().settings.calendar.accounts.insert("client".into(), false);
    w.settle();
    assert_eq!((answers::count(|_| true), kept()), (0, false));
    w.shared.borrow_mut().settings.calendar.accounts.remove("client");
    restore(&mut w, &cal);
    assert_eq!(sent(&cal).len(), 1, "it is forgotten, not sent later");
    fini_app::storage::uninstall();
}

/// Offline: Yes to the series in the strip, then No to its second date.
fn yes_but_not_tomorrow(cx: &mut TestAppContext) -> (Win, Arc<OfflineCalendar>, [String; 2]) {
    let (mut w, cal) = started(cx, vec![weekly(LATER), weekly(LATER + DAY)]);
    cut(&mut w, &cal);
    w.click("cal-ask-0-yes");
    let l = line(&w, "Weekly", 1);
    w.click(&l);
    w.click("cal-answer-0-no");
    assert_eq!((waiting(&w), sent(&cal).len()), (2, 0));
    (w, cal, [format!("answer weekly {ME} accepted"), format!("answer {} {ME} declined", weekly(LATER + DAY).id)])
}

fn relaunch(w: &mut Win) {
    let hub = fini_app::integration::hub().unwrap();
    answers::forget(&client());
    *fini_app::reader::invite::desk().borrow_mut() = Default::default();
    fini_app::reader::invite::desk().borrow_mut().set_zone(dc::melbourne());
    w.ui = Some(fini_app::integration::runtime::UiLoop::new(hub.clone(), w.shared.clone()).with_calendar(CalendarLoop::new(&hub, Arc::new(fini_platform::fake::FakePlatform::default()))));
}

/// D208: Fini's own answer to the series, sent just before, is no answer given
/// somewhere else. The date's own answer is the last word on that date.
#[gpui::test]
fn win_30_a_dates_answer_goes_after_its_series(cx: &mut TestAppContext) {
    let (mut w, cal, both) = yes_but_not_tomorrow(cx);
    restore(&mut w, &cal);
    assert_eq!((sent(&cal), notices(&w).len()), (both.to_vec(), 1));
    assert!(notices(&w)[0].starts_with("You said No to"), "{:?}", notices(&w));
    let there = cal.agenda.lock().unwrap()[PRIMARY].iter().map(|e| e.answer()).collect::<Vec<_>>();
    assert_eq!(there, [Some(Response::Accepted), Some(Response::Declined)]);
}

/// Google has the series' answer already: Fini quit before it heard so.
#[gpui::test]
fn win_30_a_dates_answer_goes_when_google_has_the_series(cx: &mut TestAppContext) {
    let (mut w, cal, both) = yes_but_not_tomorrow(cx);
    for e in cal.agenda.lock().unwrap().get_mut(PRIMARY).unwrap() {
        e.guests[1].answer = Response::Accepted;
    }
    restore(&mut w, &cal);
    assert_eq!(sent(&cal), both[1..]);
    assert_eq!(answers::count(|_| true), 0);
}

/// What the person said of that date somewhere else still counts.
#[gpui::test]
fn win_30_a_date_answered_elsewhere_keeps_that_answer(cx: &mut TestAppContext) {
    let (mut w, cal, both) = yes_but_not_tomorrow(cx);
    restore_when(&mut w, &cal, |cal| sent(cal).len() == 1, |cal| cal.agenda.lock().unwrap().get_mut(PRIMARY).unwrap()[1].guests[1].answer = Response::Tentative);
    assert_eq!(sent(&cal), both[..1]);
    assert_eq!(notices(&w), ["You answered “Weekly” somewhere else since: Maybe. Your No wasn't sent."]);
}

/// The network comes back, and at the first pass after `when` something happens.
fn restore_when(w: &mut Win, cal: &OfflineCalendar, when: impl Fn(&OfflineCalendar) -> bool, then: impl FnOnce(&OfflineCalendar)) {
    *cal.failing.lock().unwrap() = None;
    let hub = fini_app::integration::hub().unwrap();
    hub.status.lock().unwrap().entry(client()).or_default().last_ok_ms = Some(77);
    for _ in 0..400 {
        if when(cal) {
            then(cal);
            return w.settle();
        }
        w.pass();
        work_done();
        w.vcx.executor().advance_clock(std::time::Duration::from_millis(60));
        w.vcx.run_until_parked();
    }
    panic!("it did not happen");
}

/// Quit between the two: the date's answer goes after the relaunch.
#[gpui::test]
fn win_30_a_dates_answer_goes_after_a_relaunch_in_between(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let paths = fini_store::StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = Arc::new(fini_store::Store::open(paths, &fini_core::secret::MemorySecretStore::new()).unwrap());
    store.upsert_account(&fini_core::Account::new(client(), ME, fini_core::ProviderKind::Gmail, fini_core::Ownership::Client)).unwrap();
    fini_app::storage::Storage::new(store, Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), dir.path().join("dl")).install(None);
    let (mut w, cal, both) = yes_but_not_tomorrow(cx);
    // The series has gone and Fini knows it; then the network goes again.
    restore_when(&mut w, &cal, |_| answers::count(|_| true) == 1, |cal| *cal.failing.lock().unwrap() = Some(CalendarError::Offline("no route".into())));
    assert_eq!((sent(&cal), answers::count(|_| true)), (both[..1].to_vec(), 1));
    relaunch(&mut w);
    w.settle();
    assert_eq!(answers::count(|_| true), 1);
    restore(&mut w, &cal);
    assert_eq!(sent(&cal), both);
    fini_app::storage::uninstall();
}

/// The series' answer waits, and Fini no longer counts as offline: an answer
/// to one date goes behind it, not before it.
#[gpui::test]
fn win_30_no_answer_overtakes_one_that_waits(cx: &mut TestAppContext) {
    let (mut w, cal) = started(cx, vec![weekly(LATER), weekly(LATER + DAY)]);
    cut(&mut w, &cal);
    w.click("cal-ask-0-yes");
    *cal.failing.lock().unwrap() = Some(CalendarError::Busy { retry_after_ms: Some(MIN as u64) });
    mail_came(&mut w);
    assert!(!matches!(w.panel(), Some(Panel::Offline { .. })) && answers::count(|_| true) == 1, "{:?}", w.panel());
    *cal.failing.lock().unwrap() = None;
    let l = line(&w, "Weekly", 1);
    w.click(&l);
    w.click("cal-answer-0-no");
    let now = w.shared.borrow().now_ms;
    w.clock(now + 6 * MIN);
    w.settle();
    assert_eq!(sent(&cal), [format!("answer weekly {ME} accepted"), format!("answer {} {ME} declined", weekly(LATER + DAY).id)]);
}

/// The series' answer waits; one date has another answer already. Clicking that
/// one keeps it for the date, and takes nothing back from the series.
#[gpui::test]
fn win_30_keeping_a_dates_answer_leaves_the_series_alone(cx: &mut TestAppContext) {
    let mut maybe = weekly(LATER + DAY);
    maybe.guests[1].answer = Response::Tentative;
    let (mut w, cal) = started(cx, vec![weekly(LATER), maybe]);
    cut(&mut w, &cal);
    w.click("cal-ask-0-yes");
    let l = line(&w, "Weekly", 1);
    w.click(&l);
    w.click("cal-answer-0-maybe");
    assert_eq!(waiting(&w), 2);
    restore(&mut w, &cal);
    let there = cal.agenda.lock().unwrap()[PRIMARY].iter().map(|e| e.answer()).collect::<Vec<_>>();
    assert_eq!(there, [Some(Response::Accepted), Some(Response::Tentative)]);
}

/// Nor does a click on the card of that date's mail: it says what waits.
#[gpui::test]
fn att_23_a_card_does_not_overtake_an_answer_that_waits(cx: &mut TestAppContext) {
    use fini_app::reader::invite::{desk, Act, Job, Key, Who};
    use fini_mime::invite::Answer;
    let (mut w, cal) = started(cx, vec![weekly(LATER), weekly(LATER + DAY)]);
    cut(&mut w, &cal);
    w.click("cal-ask-0-yes");
    let at = |ms: i64| jiff::Timestamp::from_millisecond(ms).unwrap().strftime("%Y%m%dT%H%M%SZ").to_string();
    let ics = |one: &str| format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:weekly@example.test\r\nDTSTAMP:20261221T000000Z\r\n{one}DTSTART:{}\r\nDTEND:{}\r\nSUMMARY:Weekly\r\nORGANIZER:mailto:ava@northwind.example\r\nATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:{ME}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n", at(LATER + DAY), at(LATER + DAY + HOUR));
    let who = [Who { id: client(), label: "Client".into(), address: ME.into(), colour: 1, granted: true }];
    let answers_out = |ics: String| {
        let i = std::rc::Rc::new(fini_mime::invite::parse(ics.as_bytes(), &dc::melbourne()).unwrap());
        let key = Key::new(&client(), &i);
        let d = desk();
        let mut d = d.borrow_mut();
        d.click(&key, &i, &who, Act::Answer(Answer::No));
        let out = d.take_jobs().iter().filter(|j| matches!(j, Job::Answer { .. })).count();
        (out, d.entry(&key).error.clone())
    };
    let (out, why) = answers_out(ics(&format!("RECURRENCE-ID:{}\r\n", at(LATER + DAY))));
    assert_eq!((out, why.as_deref()), (0, Some("Your Yes to “Weekly” still waits to be sent, so your No wasn't sent. Answer again once it has gone, or take it back in Calendar.")));
    assert_eq!(answers::count(|_| true), 1);
    // To the whole series it is the new last word.
    assert_eq!(answers_out(ics("")), (1, None));
    assert_eq!(answers::count(|_| true), 0);
}

/// D204: the same meeting on two accounts is one row. The detail names both,
/// and each keeps its own answer.
#[gpui::test]
fn win_29_two_accounts_keep_their_own_answers(cx: &mut TestAppContext) {
    let (mut w, cal) = looped(cx, true, vec![invite("Both", LATER)]);
    let other = Arc::new(OfflineCalendar::new(true, vec![]));
    other.agenda.lock().unwrap().insert(PRIMARY.into(), vec![invite("Both", LATER)]);
    fini_app::integration::hub().unwrap().calendars.lock().unwrap().insert(AccountId::new("personal"), other.clone());
    {
        let s = &mut w.shared.borrow_mut().settings;
        s.calendar.accounts.remove("personal");
        s.accounts.iter_mut().for_each(|a| a.calendar_access = a.id != "deverge");
    }
    w.settle();
    calendar(&mut w);
    assert_eq!(w.listed(), ["Both"]);
    let l = line(&w, "Both", 0);
    w.click(&l);
    assert!(w.has("cal-detail-chip-0") && w.has("cal-detail-chip-1") && w.has("cal-answer-0") && w.has("cal-answer-1"));
    w.click("cal-answer-1-yes");
    assert_eq!(sent(&cal).len() + sent(&other).len(), 1);
    let second = if sent(&cal).is_empty() { &cal } else { &other };
    w.keys("m");
    assert_eq!(sent(second), [format!("answer Both {ME} tentative")], "a key answers the one still open");
    assert_eq!(sent(&cal).len() + sent(&other).len(), 2);
}

/// REQ-WIN-29's acceptance on the frame's event.
#[gpui::test]
fn win_29_the_detail_opens_its_links_and_the_invites_mail(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let l = line(&w, "Design review: onboarding", 0);
    w.click(&l);
    for s in ["cal-detail-when", "cal-detail-zone", "cal-detail-place", "cal-detail-organiser", "cal-guest-5", "cal-answer-0", "cal-detail-text", "cal-detail-web"] {
        assert!(w.has(s), "{s}");
    }
    assert!(!w.has("cal-guest-6"));
    assert!(!w.has("cal-detail-mail"), "no link before the mail is found");
    w.click("cal-detail-join-button");
    assert_eq!(w.vcx.opened_url().as_deref(), Some("https://meet.google.com/abc-defg-hij"));
    w.click("cal-detail-copy");
    assert_eq!(w.vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("https://meet.google.com/abc-defg-hij"));
    w.click("cal-detail-web");
    assert_eq!(w.vcx.opened_url().as_deref(), Some("https://calendar.google.com/calendar/r/day/2026/12/22"));
    let thread = w.shared.borrow().mailbox.threads.iter().map(|t| t.id.clone()).next().unwrap();
    let wanted = detail::take_wanted();
    assert_eq!(wanted, [(AccountId::new("deverge"), "Design review: onboarding@example.test".to_string())]);
    detail::looked(wanted[0].clone(), Some(thread.clone()));
    w.draw();
    w.click("cal-detail-mail");
    assert_ne!(w.shown(), View::Calendar);
    assert_eq!(w.view.read_with(w.vcx, |v, _| v.model.focused_thread()), Some(thread));
}

fn file(message: &MessageId, thread: &ThreadId, n: i64) -> fini_store::attachments::AttachmentRecord {
    use fini_store::attachments::*;
    AttachmentRecord {
        id: message.as_str().into(),
        account: client(),
        message: message.clone(),
        thread: thread.clone(),
        part_id: "1".into(),
        filename: "invite.ics".into(),
        declared_type: "text/calendar".into(),
        sniffed_type: None,
        size: 1,
        sha256: None,
        disposition: Disposition::Attachment,
        content_id: None,
        sender: "ava@northwind.example".into(),
        date_ms: n,
        subject: "Invite".into(),
        state: AttachmentState::MetadataOnly,
        risk: Risk::None,
        pinned: false,
        last_used_ms: None,
    }
}

/// The mail with the same `UID`, and an invite, not a reply to one.
#[test]
fn win_29_the_invites_mail_is_found_by_its_uid() {
    let dir = tempfile::tempdir().unwrap();
    let paths = fini_store::StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = Arc::new(fini_store::Store::open(paths, &fini_core::secret::MemorySecretStore::new()).unwrap());
    store.upsert_account(&fini_core::Account::new(client(), ME, fini_core::ProviderKind::Gmail, fini_core::Ownership::Client)).unwrap();
    let s = fini_app::storage::Storage::new(store, Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), dir.path().join("dl"));
    for (n, uid, method) in [(1, "u-1", "REQUEST"), (2, "u-2", "REQUEST"), (3, "u-1", "REPLY")] {
        let id = MessageId::new(format!("m-{n}"));
        let raw = format!("From: ava@northwind.example\r\nTo: {ME}\r\nSubject: Invite\r\nMIME-Version: 1.0\r\nContent-Type: text/calendar; method={method}; charset=utf-8\r\n\r\nBEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261221T000000Z\r\nDTSTART:20261222T010500Z\r\nDTEND:20261222T020500Z\r\nSUMMARY:A\r\nORGANIZER:mailto:ava@northwind.example\r\nATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:{ME}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
        s.raw.put(id.as_str(), raw.as_bytes()).unwrap();
        s.store.upsert_attachment(&file(&id, &ThreadId::new(format!("t-{n}")), n)).unwrap();
    }
    // One that can't be read, looked at first: the others are still found (REQ-RDR-41).
    s.raw.put("m-9", b"Subject: Invite\r\n\r\nfini-test-fault:parts;").unwrap();
    s.store.upsert_attachment(&file(&MessageId::new("m-9"), &ThreadId::new("t-9"), 9)).unwrap();
    let find = |account: &str, uid: &str| detail::find(&s.store, &s.raw, &(AccountId::new(account), uid.into()), &dc::melbourne());
    assert_eq!(find("client", "u-1"), Some(ThreadId::new("t-1")));
    assert_eq!(find("client", "u-2"), Some(ThreadId::new("t-2")));
    assert_eq!((find("client", "u-3"), find("personal", "u-1")), (None, None));
    // Each mail was read once: the next look needs none of them.
    for n in 1..4 {
        s.raw.remove(&format!("m-{n}")).unwrap();
    }
    assert_eq!((find("client", "u-1"), find("client", "u-3")), (Some(ThreadId::new("t-1")), None));
    // Gone with the account.
    detail::forget(&client());
    assert_eq!(find("client", "u-1"), None);
}

/// REQ-WIN-31: narrow, the detail has the pane, and Back finds the list as it was.
#[gpui::test]
fn win_31_narrow_the_detail_has_the_pane_and_back_finds_the_place(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.vcx.simulate_resize(size(px(860.), px(420.)));
    w.draw();
    w.view.update(w.vcx, |v, _| area(v).list.set_offset(point(px(0.), px(-190.))));
    w.draw();
    let offset = |w: &Win| w.view.read_with(w.vcx, |v, _| area(v).list.offset().y);
    let was = offset(&w);
    assert!(was < px(-100.), "{was:?}");
    let l = line(&w, "Quarterly numbers review", 0);
    w.click(&l);
    assert!(w.has("cal-detail") && w.has("cal-back") && !w.has("cal-list"));
    assert_eq!(w.at("cal-detail").unwrap().size.width, w.at("calendar").unwrap().size.width);
    w.click("cal-back");
    assert!(w.has("cal-list") && !w.has("cal-detail"));
    assert_eq!(offset(&w), was);
    // Wide, the list stays beside it, without Back.
    w.vcx.simulate_resize(size(px(1440.), px(944.)));
    w.draw();
    let l = line(&w, "Quarterly numbers review", 0);
    w.click(&l);
    assert!(w.has("cal-list") && w.has("cal-detail") && !w.has("cal-back"));
}

/// An open event that is cancelled closes; so do the day's arrows and Today.
#[gpui::test]
fn win_29_the_detail_closes_with_its_event_or_its_day(cx: &mut TestAppContext) {
    let (mut w, cal) = started(cx, vec![event("A", LATER), event("B", LATER + 2 * HOUR)]);
    for k in ["right", "t"] {
        let l = line(&w, "A", 0);
        w.click(&l);
        assert!(w.has("cal-detail"));
        w.keys(k);
        assert!(!w.has("cal-detail"), "{k}");
        w.keys("t");
    }
    let l = line(&w, "A", 0);
    w.click(&l);
    cal.agenda.lock().unwrap().get_mut(PRIMARY).unwrap().remove(0);
    w.clock(dc::CALENDAR_NOW + 6 * MIN);
    w.settle();
    assert!(!w.has("cal-detail") && w.has("cal-grid"));
    assert_eq!(w.listed(), ["B"]);
}

/// A store with `value` under `key` of the account, on a page of its own, which `flip`
/// damages and repairs.
pub(crate) struct Damaged {
    dir: tempfile::TempDir,
    secrets: fini_core::secret::MemorySecretStore,
    page: usize,
}

impl Damaged {
    pub(crate) fn new(key: &str, value: &[u8]) -> Damaged {
        let mut d = Damaged { dir: tempfile::tempdir().unwrap(), secrets: fini_core::secret::MemorySecretStore::new(), page: 0 };
        let s = d.open();
        s.upsert_account(&fini_core::Account::new(client(), ME, fini_core::ProviderKind::Gmail, fini_core::Ownership::Client)).unwrap();
        s.put_states(&client(), (0..40).map(|i| (format!("other{i:02}"), Some(vec![b'x'; 900]))).collect()).unwrap();
        s.put_state(&client(), key, &[value, &[b' '; 3000]].concat()).unwrap();
        let pages: Vec<usize> = s.read(|c| Ok(c.prepare("SELECT pageno FROM dbstat WHERE name='account_state' AND pagetype='leaf'")?.query_map([], |r| r.get::<_, i64>(0))?.map(|p| p.unwrap() as usize).collect())).unwrap();
        drop(s);
        let holds_it = |page: &usize| {
            d.page = *page;
            d.flip();
            let bad = d.open().get_state(&client(), key).is_err();
            d.flip();
            bad
        };
        d.page = pages.into_iter().find(holds_it).expect("the page of the value");
        d
    }

    fn paths(&self) -> fini_store::StorePaths {
        fini_store::StorePaths { data_dir: self.dir.path().join("data"), cache_dir: self.dir.path().join("cache") }
    }

    fn open(&self) -> fini_store::Store {
        fini_store::Store::open(self.paths(), &self.secrets).unwrap()
    }

    pub(crate) fn flip(&self) {
        let mut b = std::fs::read(self.paths().db()).unwrap();
        b[(self.page - 1) * 4096 + 2000] ^= 0xff;
        std::fs::write(self.paths().db(), b).unwrap();
    }

    /// Opens it as the app's.
    pub(crate) fn install(&self) -> Arc<fini_store::Store> {
        let s = Arc::new(self.open());
        fini_app::storage::Storage::new(s.clone(), Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), self.dir.path().join("dl")).install(None);
        s
    }
}

/// Answers that waited at the last quit and can't be read are not written over by a new
/// one: when they can be read, all of them wait (D254).
#[gpui::test]
fn plt_15_waiting_answers_that_cannot_be_read_are_kept(cx: &mut TestAppContext) {
    let (mut w, cal) = looped(cx, true, vec![invite("A", LATER), invite("B", LATER + HOUR)]);
    let first = Damaged::new("none", b"");
    let store = first.install();
    w.settle();
    calendar(&mut w);
    cut(&mut w, &cal);
    w.click("cal-ask-0-yes");
    let asks = store.get_state(&client(), "calendar:waiting").unwrap().expect("an answer waits");
    let d = Damaged::new("calendar:waiting", &asks);
    d.flip();
    let store = d.install();
    answers::forget(&client());
    answers::load([client()], 0);
    assert_eq!(answers::count(|_| true), 0, "not read");
    // It can be read again, and no one has looked yet: another answer, to another event.
    d.flip();
    let mut other: serde_json::Value = serde_json::from_slice(&asks).unwrap();
    for key in ["event", "uid", "target", "title"] {
        other[0][key] = "another".into();
    }
    let other: answers::Ask = serde_json::from_value(other[0].clone()).unwrap();
    assert!(answers::hold(other, dc::CALENDAR_NOW).is_ok());
    answers::load([client()], 29_999);
    assert_eq!(answers::count(|_| true), 1, "the new one waits; not tried before 30 s");
    assert_eq!(store.get_state(&client(), "calendar:waiting").unwrap().unwrap()[..asks.len()], asks[..], "as it was");
    answers::load([client()], 30_000);
    let n = answers::count(|_| true);
    let kept = String::from_utf8(store.get_state(&client(), "calendar:waiting").unwrap().unwrap()).unwrap();
    answers::forget(&client());
    fini_app::storage::uninstall();
    assert_eq!((n, kept.matches("\"title\"").count()), (2, 2), "the one from before and the new one: {kept}");
}

/// What Fini remembers of an invite and can't read is not written over: it is read again
/// before the next answer is saved, and nothing is saved while it can't be (D254).
#[test]
fn plt_15_an_invite_answer_that_cannot_be_read_is_kept() {
    use fini_app::reader::invite::{Desk, Key};
    use fini_mime::invite::Answer;
    for readable in [true, false] {
        let key = Key { account: client(), uid: "u1".into(), instance: String::new() };
        let was = br#"{"answer":"maybe","at_ms":5,"start":"s","calendar":"work","told":true,"email":null}"#;
        let d = Damaged::new("invite:u1|", was);
        d.flip();
        let store = d.install();
        let mut desk = Desk::default();
        assert_eq!(desk.entry(&key).remembered.answer(), None, "not read");
        if readable {
            d.flip();
        }
        desk.mailed(&key, Answer::Maybe, "send1".into());
        if !readable {
            d.flip();
        }
        let now: serde_json::Value = serde_json::from_slice(&store.get_state(&client(), "invite:u1|").unwrap().unwrap()).unwrap();
        fini_app::storage::uninstall();
        assert_eq!((&now["answer"], &now["at_ms"], &now["calendar"]), (&"maybe".into(), &5.into(), &"work".into()), "readable {readable}: {now}");
        assert_eq!(now["email"][0] == "send1", readable, "{now}");
    }
}
