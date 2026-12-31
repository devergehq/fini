//! The months Week and Month show around Agenda's days (Stage 4b, D210): when
//! each is read, what is kept of it, when it goes, and what it must not touch.

use super::*;
use fini_app::calendar::live;
use fini_app::calendar::months::{range, read as read_months, Came, Month, Months, Want};
use fini_provider::calendar::{Brief, Guest};
use jiff::civil::{date as day, Date};

const NOV: Date = day(2026, 11, 1);
const DEC: Date = day(2026, 12, 1);
const FEB: Date = day(2027, 2, 1);

fn client() -> AccountId {
    AccountId::new("client")
}

fn on(id: &str, start: &str) -> Event {
    let s = at(start);
    Event { when: When::At { start_ms: s, end_ms: s + 3_600_000, zone: None }, ..event(id, "10:00") }
}

fn invite(id: &str, start: &str) -> Event {
    let me = Guest { person: Default::default(), answer: Response::NeedsAction, organizer: false, optional: false, me: true };
    Event { mine: false, guests: vec![me], ..on(id, start) }
}

fn put(cal: &OfflineCalendar, calendar: &str, events: Vec<Event>) {
    cal.agenda.lock().unwrap().insert(calendar.into(), events);
}

/// A center that has read Agenda's days.
fn center_of(cal: &OfflineCalendar, now: i64) -> Center {
    let mut c = Center::default();
    for (a, have) in c.refresh(now, &settings()) {
        c.read_ended(&a, whole(cal, have, now), now);
    }
    background(cal);
    c
}

/// Read what is due of `wanted`, and say what was asked for.
fn page_in(c: &mut Center, cal: &OfflineCalendar, wanted: &[Date], now: i64, zone: &TimeZone) -> Vec<(Date, String)> {
    let mut asked = vec![];
    for (a, wants) in c.months_due(wanted, now, zone) {
        asked.extend(wants.iter().map(|w| w.key.clone()));
        let came = std::cell::RefCell::new(vec![]);
        let failed = futures::executor::block_on(read_months(cal, wants, now, |m| came.borrow_mut().push(m)));
        came.into_inner().into_iter().for_each(|m| c.month_came(&a, m));
        c.months_ended(&a, failed.is_some(), now);
    }
    asked
}

fn page(c: &mut Center, cal: &OfflineCalendar, wanted: &[Date], now: i64) -> Vec<Date> {
    page_in(c, cal, wanted, now, &dc::melbourne()).into_iter().map(|k| k.0).collect()
}

fn months(c: &Center) -> &Months {
    c.agenda(&client()).unwrap().months()
}

fn all(m: &Months) -> Vec<Brief> {
    m.events("primary", i64::MIN, i64::MAX, &dc::melbourne())
}

fn ids(v: &[Brief]) -> Vec<&str> {
    v.iter().map(|b| b.id.as_str()).collect()
}

#[test]
fn win_33_the_range_is_last_month_to_three_months_ahead() {
    assert_eq!(range(day(2026, 12, 28)), (NOV, day(2027, 4, 1)));
    assert_eq!(range(day(2027, 1, 31)), (DEC, day(2027, 5, 1)));
}

/// A month is read while it is on screen: once an hour, or once a day when it
/// is over. Without one on screen nothing more is asked than before.
#[test]
fn win_33_a_month_is_read_only_while_it_is_shown() {
    let cal = OfflineCalendar::new(true, vec![]);
    let mut hidden = info("side", true);
    hidden.shown = false;
    cal.calendars.lock().unwrap().extend([info("team", false), hidden]);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    assert_eq!(page(&mut c, &cal, &[], now), []);
    assert_eq!(page_in(&mut c, &cal, &[NOV], now, &dc::melbourne()), [(NOV, "primary".to_string()), (NOV, "team".to_string())], "of the calendars that show");
    assert_eq!(background(&cal), ["month primary", "month team"]);
    assert_eq!(page(&mut c, &cal, &[NOV, FEB], now), [FEB, FEB]);
    assert_eq!(page(&mut c, &cal, &[NOV, FEB], now + 59 * 60_000), []);
    assert_eq!(page(&mut c, &cal, &[NOV, FEB], now + 60 * 60_000), [FEB, FEB], "an hour");
    assert_eq!(page(&mut c, &cal, &[NOV], now + 24 * 60 * 60_000), [NOV, NOV], "a day");
    assert_eq!(page(&mut c, &cal, &[day(2026, 10, 1), day(2027, 4, 1)], now), [], "never outside the range");
}

/// A refused month says so, keeps what was there, and is tried again after
/// five minutes or on Retry. The other calendar's month still comes.
#[test]
fn win_33_a_refused_month_does_not_look_empty() {
    let cal = OfflineCalendar::new(true, vec![]);
    cal.calendars.lock().unwrap().push(info("team", false));
    put(&cal, "primary", vec![on("trip", "2026-11-10T10:00:00+11:00")]);
    put(&cal, "team", vec![on("theirs", "2026-11-11T10:00:00+11:00")]);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    cal.broken.lock().unwrap().push("month primary".into());
    page(&mut c, &cal, &[NOV], now);
    assert!(months(&c).refused(NOV, "primary") && months(&c).get(NOV, "primary").is_none());
    assert!(!months(&c).refused(NOV, "team") && months(&c).get(NOV, "team").is_some());
    assert_eq!(page(&mut c, &cal, &[NOV], now + 60_000), []);
    c.retry_months();
    assert_eq!(page(&mut c, &cal, &[NOV], now + 60_000), [NOV], "Retry");
    assert_eq!(page(&mut c, &cal, &[NOV], now + 6 * 60_000), [NOV], "five minutes later");
    cal.broken.lock().unwrap().clear();
    assert_eq!(page(&mut c, &cal, &[NOV], now + 11 * 60_000), [NOV]);
    assert!(!months(&c).refused(NOV, "primary"));
    cal.broken.lock().unwrap().push("month primary".into());
    page(&mut c, &cal, &[NOV], now + 25 * 60 * 60_000);
    assert!(months(&c).refused(NOV, "primary"));
    assert_eq!(ids(&all(months(&c))), ["trip"], "what was read before stays");
}

/// Google's wait holds for months as for the other reads, both ways.
#[test]
fn win_33_months_wait_when_google_asks() {
    let cal = OfflineCalendar::new(true, vec![]);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    c.refused(&client(), now, Some(20 * 60_000));
    assert_eq!(page(&mut c, &cal, &[NOV], now + 19 * 60_000), []);
    assert_eq!(page(&mut c, &cal, &[NOV], now + 20 * 60_000), [NOV]);
    *cal.failing.lock().unwrap() = Some(CalendarError::Offline(String::new()));
    let t = now + 21 * 60_000;
    assert_eq!(page(&mut c, &cal, &[FEB], t), [FEB]);
    assert!(c.months_stopped(&client()) && months(&c).get(FEB, "primary").is_none());
    assert_eq!(page(&mut c, &cal, &[FEB], t + 4 * 60_000), [], "not at every pass");
    c.retry_months();
    *cal.failing.lock().unwrap() = None;
    assert_eq!(page(&mut c, &cal, &[FEB], t + 4 * 60_000), [FEB]);
    assert!(!c.months_stopped(&client()));
}

/// Reminders, the sidebar's count and next event, and the time of the last
/// read go by Agenda's days alone.
#[gpui::test]
fn win_33_months_neither_remind_nor_count(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    r.shared.borrow_mut().settings = settings();
    let now = clock("10:00");
    r.tick(cx, now);
    let agenda = |r: &Rig| {
        let _ = r;
        (live::summary(now), live::book().entries.len(), live::book().asks(now, fini_app::calendar::book::Accounts::ALL).len())
    };
    let before = agenda(&r);
    // Not in the days Agenda has read: they come with the months alone.
    put(&r.cal, "primary", vec![invite("last month", "2026-11-10T10:00:00+11:00"), invite("in two months", "2027-02-10T10:00:00+11:00"), invite("today", "2026-12-22T10:10:00+11:00")]);
    background(&r.cal);
    let window = live::window();
    window.borrow_mut().months = vec![NOV, DEC, FEB];
    r.tick(cx, now + 60_000);
    drop(window);
    assert_eq!(background(&r.cal), ["month primary"; 3]);
    let stored = kept("client", "calendar:month|");
    assert_eq!(stored, ["calendar:month|2026-11-01|primary", "calendar:month|2026-12-01|primary", "calendar:month|2027-02-01|primary"]);
    assert_eq!(agenda(&r), before);
    assert!(r.posted().is_empty(), "{:?}", r.posted());
    assert!(!r.cal.calls.lock().unwrap().iter().any(|c| c.starts_with("answer")));
}

/// A month read last week neither makes the calendar look old, nor keeps the
/// marks of answers.
#[test]
fn win_33_an_old_month_does_not_age_the_rest() {
    let cal = OfflineCalendar::new(true, vec![]);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    page(&mut c, &cal, &[NOV], now);
    c.answered(&client(), "e", Response::Accepted, now + 60_000);
    let later = now + 2 * 60 * 60_000;
    for (a, have) in c.refresh(later, &settings()) {
        c.read_ended(&a, whole(&cal, have, later), later);
    }
    let a = c.agenda(&client()).unwrap();
    assert_eq!(a.read_at(), Some(later));
    assert!(!a.has_said());
}

/// An answer to an invite after day 30 shows at once, is there after a
/// relaunch, and a month read that began before it does not take it back.
#[gpui::test]
fn win_33_an_answer_to_a_far_invite_stays(cx: &mut TestAppContext) {
    let _r = Rig::new(cx, true);
    let cal = OfflineCalendar::new(true, vec![]);
    let dated = |id: &str, start: &str| Event { series: Some("weekly".into()), ..invite(id, start) };
    let mut own = dated("weekly_2", "2027-02-17T10:00:00+11:00");
    own.guests[0].answer = Response::Declined;
    put(&cal, "primary", vec![invite("far", "2027-02-10T10:00:00+11:00"), dated("weekly_1", "2027-02-10T12:00:00+11:00"), own]);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    page(&mut c, &cal, &[FEB], now);
    let answers = |m: &Months| all(m).into_iter().map(|b| b.answer.unwrap()).collect::<Vec<_>>();
    assert_eq!(answers(months(&c)), [Response::NeedsAction, Response::NeedsAction, Response::Declined]);

    // A read is out when the answers are given.
    let out = now + 2 * 60 * 60_000;
    let wants = c.months_due(&[FEB], out, &dc::melbourne()).pop().unwrap().1;
    let came = std::cell::RefCell::new(vec![]);
    futures::executor::block_on(read_months(&cal, wants, out, |m| came.borrow_mut().push(m)));
    c.answered(&client(), "far", Response::Accepted, out + 60_000);
    c.answered(&client(), "weekly", Response::Tentative, out + 60_000);
    let given = [Response::Accepted, Response::Tentative, Response::Declined];
    assert_eq!(answers(months(&c)), given, "at once, and a date's own answer stays");
    wait_stored();
    assert_eq!(answers(Agenda::stored(&store(), &client()).months()), given, "after a relaunch");
    // Agenda's days are read meanwhile, and need the marks no more.
    let near = out + 2 * 60_000;
    for (a, have) in c.refresh(near, &settings()) {
        c.read_ended(&a, whole(&cal, have, near), near);
    }
    came.into_inner().into_iter().for_each(|m| c.month_came(&client(), m));
    c.months_ended(&client(), false, near);
    assert_eq!(answers(months(&c)), given, "the read had the old ones");
    wait_stored();
    assert_eq!(answers(Agenda::stored(&store(), &client()).months()), given);
    // A later read is Google's word: answered again somewhere else.
    page(&mut c, &cal, &[FEB], out + 2 * 60 * 60_000);
    assert_eq!(answers(months(&c))[0], Response::NeedsAction);
}

/// What Google says of an opened event takes the place of the stored one.
#[gpui::test]
fn win_33_an_opened_event_corrects_the_stored_month(cx: &mut TestAppContext) {
    let _r = Rig::new(cx, true);
    let cal = OfflineCalendar::new(true, vec![]);
    let e = on("e", "2027-02-10T10:00:00+11:00");
    put(&cal, "primary", vec![e.clone(), on("other", "2027-02-11T10:00:00+11:00")]);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    page(&mut c, &cal, &[NOV, FEB], now);
    let zone = dc::melbourne();
    let title = |c: &Center| all(months(c)).iter().find(|b| b.id == "e").map(|b| b.title.clone());
    let before = c.month_changes;
    c.opened(&client(), "primary", "e", Some(&e), now, &zone);
    assert_eq!(c.month_changes, before, "as it was");
    c.opened(&client(), "primary", "e", Some(&Event { title: "Renamed".into(), ..e.clone() }), now, &zone);
    assert_eq!(title(&c).as_deref(), Some("Renamed"));
    c.opened(&client(), "primary", "e", Some(&Event { title: "Moved".into(), ..on("e", "2026-11-10T10:00:00+11:00") }), now, &zone);
    let held = |c: &Center, m: Date| months(c).get(m, "primary").unwrap().events.iter().any(|b| b.id == "e");
    assert!(held(&c, NOV) && !held(&c, FEB), "moved to another month");
    c.opened(&client(), "primary", "e", None, now, &zone);
    assert_eq!(title(&c), None, "gone");
    wait_stored();
    assert_eq!(ids(&all(Agenda::stored(&store(), &client()).months())), ["other"]);
}

/// What Google said of an opened event before an answer was given does not
/// undo that answer, nor a month that was read since.
#[gpui::test]
fn win_33_an_opened_event_does_not_undo_a_newer_answer(cx: &mut TestAppContext) {
    let _r = Rig::new(cx, true);
    let cal = OfflineCalendar::new(true, vec![]);
    let own = invite("own", "2027-02-10T10:00:00+11:00");
    let date = Event { series: Some("standup".into()), ..invite("standup_1", "2027-02-11T10:00:00+11:00") };
    put(&cal, "primary", vec![own.clone(), date.clone()]);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    page(&mut c, &cal, &[FEB], now);
    let zone = dc::melbourne();
    let answers = |m: &Months| all(m).iter().map(|b| b.answer.unwrap()).collect::<Vec<_>>();
    let given = [Response::Accepted, Response::Declined];
    let said = now + 60_000;
    c.answered(&client(), "own", given[0], said);
    c.answered(&client(), "standup", given[1], said);
    // Asked for before the answers, and within Google's lag after them.
    for asked in [now, said + 9_000] {
        for e in [&own, &date] {
            c.opened(&client(), "primary", &e.id, Some(e), asked, &zone);
        }
        assert_eq!(answers(months(&c)), given);
    }
    wait_stored();
    assert_eq!(answers(Agenda::stored(&store(), &client()).months()), given, "and in the row");
    // Later it is Google's word: answered again somewhere else.
    c.opened(&client(), "primary", "own", Some(&own), said + 60_000, &zone);
    assert_eq!(answers(months(&c))[0], Response::NeedsAction);
    // A month read after the event was asked for is newer.
    page(&mut c, &cal, &[FEB], now + 2 * 60 * 60_000);
    c.opened(&client(), "primary", "own", None, now + 60 * 60_000, &zone);
    assert_eq!(all(months(&c)).len(), 2);
}

/// Months that are over go by the Mac's date, also when Google cannot be
/// reached and when a row cannot be read.
#[gpui::test]
fn win_33_old_months_go_without_google(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    r.shared.borrow_mut().settings = settings();
    let last = at("2026-12-31T23:50:00+11:00");
    r.tick(cx, last);
    let window = live::window();
    window.borrow_mut().months = vec![NOV, DEC];
    r.tick(cx, last);
    drop(window);
    store().put_state(&client(), "calendar:month|2026-10-01|primary", b"not json").unwrap();
    assert_eq!(kept("client", "calendar:month|").len(), 3);
    *r.cal.failing.lock().unwrap() = Some(CalendarError::Offline(String::new()));
    r.calendar = CalendarLoop::new(&fini_app::integration::hub().unwrap(), r.platform.clone());
    r.tick(cx, last + 60_000);
    assert_eq!(kept("client", "calendar:month|"), ["calendar:month|2026-11-01|primary", "calendar:month|2026-12-01|primary"], "still last month");
    r.tick(cx, last + 10 * 60_000);
    assert_eq!(kept("client", "calendar:month|"), ["calendar:month|2026-12-01|primary"], "on the 1st");
}

/// The months on screen come back within 30 s of the connection, though no mail was asked
/// for (REQ-SET-21, D247).
#[gpui::test]
fn set_21_offline_months_come_back_without_the_mail(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx, true);
    r.shared.borrow_mut().settings = settings();
    quiet_mail();
    let start = clock("10:00");
    r.tick(cx, start);
    tries(&r.cal);
    // The calendar itself was read a moment ago and is not due.
    *r.cal.failing.lock().unwrap() = Some(CalendarError::Offline(String::new()));
    let window = live::window();
    window.borrow_mut().months = vec![FEB];
    let mut at = vec![];
    for s in (1..=71).step_by(5) {
        r.tick(cx, start + s * 1000);
        let (calendars, months) = tries(&r.cal);
        assert_eq!(calendars, 0);
        at.extend(std::iter::repeat_n(s, months));
    }
    assert_eq!(at, [1, 31, 61], "one try every 30 s, no more");
    assert!(kept("client", "calendar:month|").is_empty());
    *r.cal.failing.lock().unwrap() = None;
    r.tick(cx, start + 91_000);
    assert_eq!(tries(&r.cal).1, 1);
    assert_eq!(kept("client", "calendar:month|"), ["calendar:month|2027-02-01|primary"]);
    r.tick(cx, start + 125_000);
    assert_eq!(tries(&r.cal).1, 0, "read, so not asked for again");
}

/// Off or removed: the months go too, and one that comes after is not stored.
#[gpui::test]
fn sec_29_months_do_not_outlive_the_calendar_or_the_account(cx: &mut TestAppContext) {
    for removed in [false, true] {
        let _r = Rig::new(cx, true);
        let cal = OfflineCalendar::new(true, vec![]);
        let now = clock("08:00");
        let mut s = settings();
        let mut c = Center::default();
        c.put_away(&s, &Default::default());
        for (a, have) in c.refresh(now, &s) {
            c.read_ended(&a, whole(&cal, have, now), now);
        }
        page(&mut c, &cal, &[NOV], now);
        assert_eq!(kept("client", "calendar:month|").len(), 1);
        let wants = c.months_due(&[FEB], now, &dc::melbourne()).pop().unwrap().1;
        let late = std::cell::RefCell::new(vec![]);
        futures::executor::block_on(read_months(&cal, wants, now, |m| late.borrow_mut().push(m)));
        if removed {
            fini_app::reader::invite::forget(&client(), &[]);
            store().wipe_late(&client()).unwrap();
        } else {
            s.calendar.accounts.insert("client".into(), false);
            c.put_away(&s, &Default::default());
        }
        late.into_inner().into_iter().for_each(|m| c.month_came(&client(), m));
        fini_app::reader::invite::connected(&client());
        assert!(kept("client", "calendar:").is_empty(), "removed: {removed}: {:?}", kept("client", "calendar:"));
    }
}

/// A calendar unticked in Google loses its months at the next read of the list.
#[test]
fn win_33_a_calendar_no_longer_shown_loses_its_months() {
    let cal = OfflineCalendar::new(true, vec![]);
    cal.calendars.lock().unwrap().push(info("side", true));
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    page(&mut c, &cal, &[NOV], now);
    assert!(months(&c).get(NOV, "side").is_some());
    cal.calendars.lock().unwrap()[1].shown = false;
    let later = now + 61 * 60_000;
    for (a, have) in c.refresh(later, &settings()) {
        c.read_ended(&a, whole(&cal, have, later), later);
    }
    assert!(months(&c).get(NOV, "side").is_none() && months(&c).get(NOV, "primary").is_some());
}

/// The edges are midnights where the Mac is, also when the clocks change
/// within the month; in another zone a stored month is read again, and an
/// event just before midnight on the 1st is then in the other month.
#[test]
fn win_33_the_edges_of_a_month_follow_the_macs_zone() {
    let cal = OfflineCalendar::new(true, vec![]);
    // 23:30 on 31 January in Melbourne, 21:30 in Perth; 00:30 on the 1st in Auckland.
    let e = Event { when: When::At { start_ms: at("2027-01-31T23:30:00+11:00"), end_ms: at("2027-01-31T23:45:00+11:00"), zone: None }, ..on("edge", "2027-01-31T23:30:00+11:00") };
    put(&cal, "primary", vec![e]);
    let jan = day(2027, 1, 1);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    let held = |c: &Center| [jan, FEB].map(|m| months(c).get(m, "primary").unwrap().events.len());
    assert_eq!(page(&mut c, &cal, &[jan, FEB], now), [jan, FEB]);
    assert_eq!(held(&c), [1, 0]);
    let auckland = TimeZone::get("Pacific/Auckland").unwrap();
    assert_eq!(page_in(&mut c, &cal, &[jan, FEB], now + 60_000, &auckland).len(), 2, "other edges");
    assert_eq!(held(&c), [0, 1]);
    assert_eq!(page_in(&mut c, &cal, &[jan, FEB], now + 120_000, &auckland).len(), 0);

    let october = at("2026-10-20T08:00:00+11:00");
    let wants: Vec<Want> = Months::default().due(&[day(2026, 10, 14)], &[info("primary", true)], day(2026, 10, 20), &dc::melbourne(), october);
    assert_eq!((wants[0].from_ms, wants[0].to_ms), (at("2026-10-01T00:00:00+10:00"), at("2026-11-01T00:00:00+11:00")), "an hour less than 31 days");
}

/// An event in two months is there once, and the newest read of a time it
/// touches says whether it still is.
#[test]
fn win_33_the_newest_read_decides_between_two_months() {
    let cal = OfflineCalendar::new(true, vec![]);
    let trip = |from: &str, to: &str| Event { when: When::Days { from: from.into(), to: to.into() }, ..on("trip", "2026-11-30T10:00:00+11:00") };
    put(&cal, "primary", vec![trip("2026-11-29", "2026-12-03")]);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    page(&mut c, &cal, &[NOV, DEC], now);
    assert_eq!(ids(&all(months(&c))), ["trip"], "once");
    assert!(months(&c).events("primary", at("2026-12-04T00:00:00+11:00"), i64::MAX, &dc::melbourne()).is_empty());
    // It moves into January, and only December is read again.
    put(&cal, "primary", vec![trip("2027-01-04", "2027-01-05")]);
    assert_eq!(page(&mut c, &cal, &[NOV, DEC], now + 61 * 60_000), [DEC], "November is over");
    assert!(all(months(&c)).is_empty(), "November's row does not bring it back");
}

/// Nothing is written when a month is as it was, but when it was read is.
#[gpui::test]
fn win_33_a_month_that_did_not_change_is_not_written_again(cx: &mut TestAppContext) {
    let _r = Rig::new(cx, true);
    let cal = OfflineCalendar::new(true, vec![]);
    put(&cal, "primary", vec![on("e", "2027-02-10T10:00:00+11:00")]);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    page(&mut c, &cal, &[FEB], now);
    let row = |k: &str| {
        wait_stored();
        store().get_state(&client(), k).unwrap().unwrap()
    };
    let (before, changes) = (row("calendar:month|2027-02-01|primary"), c.month_changes);
    let later = now + 61 * 60_000;
    assert_eq!(page(&mut c, &cal, &[FEB], later), [FEB]);
    assert_eq!((row("calendar:month|2027-02-01|primary"), c.month_changes), (before, changes));
    let stored = Agenda::stored(&store(), &client());
    assert_eq!(stored.months().get(FEB, "primary").map(|m: &Month| m.read_ms), Some(later));
}

/// A month that came for a calendar that is not listed any more has no place.
#[test]
fn win_33_a_month_of_an_unlisted_calendar_is_left() {
    let cal = OfflineCalendar::new(true, vec![]);
    let now = clock("08:00");
    let mut c = center_of(&cal, now);
    c.month_came(&client(), Came { key: (NOV, "gone".into()), month: Some(Month { read_ms: now, from_ms: 0, to_ms: 1, events: Default::default() }), at: now });
    assert!(months(&c).get(NOV, "gone").is_none());
}
