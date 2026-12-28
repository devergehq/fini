//! Week, and what opens from it (REQ-WIN-33, REQ-WIN-34, D210, D211): over the frames'
//! fixture and over in-memory calendars, with no network and no account.

use super::calendar_view::*;
use fini_app::calendar::area::Mode;
use fini_app::calendar::live::{self, Told};
use fini_app::design_capture as dc;
use fini_app::integration::offline::OfflineCalendar;
use fini_app::state::mailbox::View;
use fini_app::views::calendar::{subtitle, title};
use fini_core::ids::AccountId;
use fini_provider::calendar::{CalendarError, Event, Guest, Person, Response, When};
use gpui::TestAppContext;
use std::sync::Arc;

const ME: &str = "patrick@client.example";
const DAY: i64 = 24 * HOUR;
/// 10:05 on Wednesday 10 February 2027.
const FEB: i64 = dc::CALENDAR_NOW + 50 * DAY;

fn invite(id: &str, from: i64) -> Event {
    let g = |name: &str, address: &str, answer, me: bool| Guest { person: Person { name: name.into(), address: address.into() }, answer, organizer: !me, optional: false, me };
    let guests = vec![g("Ava Lindqvist", "ava@northwind.example", Response::Accepted, false), g("Patrick", ME, Response::NeedsAction, true)];
    Event { mine: false, organizer: guests[0].person.clone(), guests, description: "Bring the numbers.".into(), ..event(id, from) }
}

/// Client's calendar, in Week.
fn week(cx: &mut TestAppContext, events: Vec<Event>) -> (Win, Arc<OfflineCalendar>) {
    let (mut w, cal) = looped(cx, true, events);
    w.settle();
    calendar(&mut w);
    w.click("cal-view-week");
    w.settle();
    assert_eq!(w.page().mode, Mode::Week);
    (w, cal)
}

fn heading(w: &Win) -> String {
    title(&w.page(), false)
}

fn weekly(w: &Win) -> Vec<String> {
    let p = w.page();
    p.drawn.week.order.iter().map(|at| p.entry(*at).title.to_string()).collect()
}

/// `n` weeks on, or back.
fn weeks(w: &mut Win, n: i32) {
    for _ in 0..n.abs() {
        w.keys(if n < 0 { "left" } else { "right" });
    }
}

/// The selector of an event in the week.
fn block(w: &Win, name: &str) -> String {
    let p = w.page();
    let at = p.drawn.week.order.iter().find(|at| &*p.entry(**at).title == name).unwrap_or_else(|| panic!("{name} is not in {:?}", weekly(w)));
    format!("cal-week-block-{}-{}", at.0, at.1)
}

fn answer_of(w: &Win, name: &str) -> Option<Response> {
    let p = w.page();
    p.book.entries.iter().find(|e| &*e.title == name).and_then(|e| e.answer(p.shown))
}

fn sent(cal: &OfflineCalendar) -> Vec<String> {
    cal.calls.lock().unwrap().iter().filter(|c| c.starts_with("answer")).cloned().collect()
}

fn asked(cal: &OfflineCalendar) -> Vec<String> {
    std::mem::take(&mut *cal.background.lock().unwrap()).into_iter().filter(|c| c.starts_with("event") || c.starts_with("month")).collect()
}

fn note(w: &Win) -> Option<&'static str> {
    w.page().detail.expect("open").note
}

fn mail_came(w: &mut Win) {
    let hub = fini_app::integration::hub().unwrap();
    let mut all = hub.status.lock().unwrap();
    let s = all.entry(AccountId::new("client")).or_default();
    s.last_ok_ms = Some(s.last_ok_ms.unwrap_or(0) + 1);
    drop(all);
    w.settle();
}

#[gpui::test]
fn win_34_week_shows_seven_days_and_the_arrows_stop_at_the_ends(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.click("cal-view-week");
    assert_eq!((heading(&w), subtitle(&w.page())), ("21 – 27 December".into(), "This week · 14 events · next: Design review in 25 min".into()));
    assert!(w.has("cal-week") && !w.has("cal-grid") && w.has("cal-week-day-6") && w.has("cal-week-now"));
    // The keys go through all of the week in the order of time.
    assert_eq!(w.on().0, "Design review: onboarding");
    w.keys("up up up");
    assert_eq!(w.on().0, "Gym with Ana");
    w.click("cal-next");
    assert_eq!((heading(&w), w.has("cal-week-now")), ("28 December – 3 January".into(), false));
    w.click("cal-previous");
    w.keys("left");
    assert_eq!(heading(&w), "14 – 20 December");
    for _ in 0..12 {
        w.keys("left");
    }
    assert_eq!(heading(&w), "26 October – 1 November");
    let p = w.page();
    assert!(p.book.days[p.week.start].outside && !p.book.days[p.week.end - 1].outside && !p.leads(-1));
    assert!(w.has("cal-week-unknown-0"), "a day outside the range is shaded");
    for _ in 0..40 {
        w.keys("right");
    }
    assert_eq!((heading(&w), w.page().leads(1)), ("29 March – 4 April".into(), false));
    w.keys("t");
    assert_eq!((heading(&w), w.on().0), ("21 – 27 December".into(), "Design review: onboarding".into()));
}

/// An event opens in Agenda, and Back finds the week again: by the button, or
/// by Escape, which closes the event first.
#[gpui::test]
fn win_34_an_event_opens_in_agenda_and_back_returns(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.click("cal-view-week");
    for (name, day) in [("Contract walkthrough", 1), ("Lunch with Mia", 0)] {
        let sel = block(&w, name);
        w.click(&sel);
        let p = w.page();
        assert_eq!((p.mode, p.open, p.day, p.back), (Mode::Agenda, true, day, Some(Mode::Week)), "{name}");
        assert_eq!(p.detail.unwrap().entry.title.to_string(), name);
        assert_eq!(w.on().0, name, "marked in the list");
        w.click("cal-back-to");
        assert_eq!((w.page().mode, heading(&w)), (Mode::Week, "21 – 27 December".into()));
    }
    w.keys("enter");
    assert!(w.page().open);
    w.keys("escape");
    assert_eq!((w.page().mode, w.page().open), (Mode::Agenda, false));
    w.keys("escape");
    assert_eq!(w.page().mode, Mode::Week);
    // One of Monday, which Agenda does not list by itself.
    let sel = block(&w, "Sprint planning");
    w.click(&sel);
    assert_eq!((heading(&w), w.on().0), ("Monday 21 December".into(), "Sprint planning".into()));
    assert!(w.page().far && w.listed().starts_with(&["Standup".to_string(), "Sprint planning".into(), "Gym with Ana".into(), "Sam Ortiz — annual leave".into()]));
    // The switch goes there without a way back.
    w.click("cal-back-to");
    w.click("cal-view-agenda");
    assert!(w.page().mode == Mode::Agenda && !w.has("cal-back-to"));
}

#[gpui::test]
fn win_34_a_days_name_opens_that_day(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.click("cal-view-week");
    w.click("cal-week-day-2");
    assert_eq!((heading(&w), w.page().day, w.page().open, w.page().far), ("Wednesday 23 December".into(), 1, false, false));
    w.click("cal-back-to");
    w.keys("left");
    w.click("cal-week-day-3");
    assert_eq!((heading(&w), subtitle(&w.page())), ("Thursday 17 December".into(), "5 days ago · 2 events".into()));
    assert_eq!(w.gridded(), ["Standup", "Team lunch"]);
    assert_eq!(w.listed()[..3], ["Standup", "Team lunch", "Sam Ortiz — annual leave"]);
    // A day without events is in the list too.
    w.keys("right");
    assert_eq!((heading(&w), subtitle(&w.page())), ("Friday 18 December".into(), "4 days ago · No events".into()));
    let p = w.page();
    assert!(p.drawn.list.lines[0] == fini_app::calendar::book::Line::Day(p.day) && w.listed()[0] == "Sam Ortiz — annual leave");
    w.click("cal-back-to");
    assert_eq!(heading(&w), "14 – 20 December");
    // A week that is cut off by the range: its days outside do nothing.
    w.keys("left left left left left left left left left");
    w.click("cal-week-day-0");
    assert_eq!(w.page().mode, Mode::Week);
    // Nor do the arrows go there from the first day of the range.
    w.click("cal-week-day-6");
    w.keys("left");
    assert_eq!((heading(&w), w.page().leads(-1)), ("Sunday 1 November".into(), false));
}

/// Week and Agenda hold different days, so the same place in the two is another
/// event: what was clicked is what opens.
#[gpui::test]
fn win_34_the_event_that_was_clicked_opens(cx: &mut TestAppContext) {
    // 5 November is the tenth day of the weeks, 1 January that of Agenda.
    let (past, ahead) = (dc::CALENDAR_NOW - 47 * DAY, dc::CALENDAR_NOW + 10 * DAY);
    let (mut w, _cal) = week(cx, vec![event("Past", past), event("Ahead", ahead)]);
    let place = |b: &fini_app::calendar::book::Book, name: &str| b.days.iter().position(|d| d.items.iter().any(|i| &*b.entries[i.entry].title == name));
    weeks(&mut w, -7);
    assert_eq!((heading(&w), weekly(&w)), ("2 – 8 November".into(), vec!["Past".to_string()]));
    assert_eq!((place(&w.page().book, "Past"), place(&live::book(), "Ahead")), (Some(10), Some(10)), "the test needs the same place");
    let title = |w: &Win| w.page().detail.expect("open").entry.title.to_string();
    let sel = block(&w, "Past");
    w.click(&sel);
    assert_eq!((title(&w), heading(&w)), ("Past".into(), "Thursday 5 November".into()));
    // The same for a day's name, and for the switch.
    w.click("cal-back-to");
    w.click("cal-week-day-3");
    assert_eq!((heading(&w), w.gridded()), ("Thursday 5 November".into(), vec!["Past".to_string()]));
    w.click("cal-back-to");
    w.keys("t right");
    let sel = block(&w, "Ahead");
    w.click(&sel);
    assert_eq!((title(&w), heading(&w), w.page().day), ("Ahead".into(), "Friday 1 January".into(), 10));
}

/// The sidebar's meeting is Agenda's, whatever is on screen.
#[gpui::test]
fn win_34_the_sidebars_meeting_opens_from_a_week(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.click("cal-view-week");
    w.keys("left left");
    w.click("sidebar-next-meeting");
    assert_eq!((w.page().mode, w.on(), w.page().back), (Mode::Agenda, ("Design review: onboarding".into(), 0), None));
}

#[gpui::test]
fn set_27_a_week_starts_on_the_day_in_settings(cx: &mut TestAppContext) {
    let (mut w, _cal) = week(cx, vec![event("Review", LATER)]);
    assert_eq!(heading(&w), "21 – 27 December");
    for (day, want) in [("sunday", "20 – 26 December"), ("saturday", "19 – 25 December"), ("monday", "21 – 27 December")] {
        w.shared.borrow_mut().settings.calendar.week_start = day.into();
        w.settle();
        assert_eq!((heading(&w), weekly(&w)), (want.into(), vec!["Review".to_string()]), "{day}");
    }
}

/// Only the months on screen are read. Until then a week does not look free,
/// and a refused one never does.
#[gpui::test]
fn win_33_a_week_that_was_not_read_says_so(cx: &mut TestAppContext) {
    let (mut w, cal) = week(cx, vec![event("Review", LATER), event("Far", FEB)]);
    assert_eq!(asked(&cal), ["month primary"], "this week's Monday");
    cal.broken.lock().unwrap().push("month primary".into());
    weeks(&mut w, 7);
    assert_eq!(heading(&w), "8 – 14 February");
    assert_eq!(subtitle(&w.page()), "In 7 weeks · not read yet");
    assert!(w.has("cal-week-unknown-0") && w.has("cal-week-sub-0") && weekly(&w).is_empty());
    cal.broken.lock().unwrap().clear();
    let now = w.shared.borrow().now_ms;
    w.clock(now + 6 * MIN);
    w.settle();
    assert_eq!((weekly(&w), subtitle(&w.page())), (vec!["Far".to_string()], "In 7 weeks · 1 event".into()));
    assert!(!w.has("cal-week-unknown-0") && !w.has("cal-week-sub-0"));
    // Left, nothing more is read, and the days are let go.
    asked(&cal);
    assert!(live::wide().is_some() && live::is_open());
    w.click("sidebar-item-inbox");
    w.clock(now + 3 * HOUR);
    w.settle();
    assert!(live::wide().is_none() && !live::is_open() && asked(&cal).is_empty());
}

/// Stopped for want of a connection, the months on screen are read when it
/// returns, not up to five minutes later.
#[gpui::test]
fn win_33_back_online_the_weeks_months_are_read_at_once(cx: &mut TestAppContext) {
    let (mut w, cal) = week(cx, vec![event("Far", FEB)]);
    *cal.failing.lock().unwrap() = Some(CalendarError::Offline("no route".into()));
    weeks(&mut w, 7);
    assert_eq!(subtitle(&w.page()), "In 7 weeks · not read yet");
    asked(&cal);
    w.settle();
    assert!(asked(&cal).is_empty(), "it waits");
    *cal.failing.lock().unwrap() = None;
    w.settle();
    assert!(asked(&cal).is_empty(), "nobody has noticed yet");
    mail_came(&mut w);
    assert_eq!(weekly(&w), ["Far"]);
}

/// Of a month Fini keeps little: an opened event asks Google for the rest, and
/// that is held only while it is open.
#[gpui::test]
fn win_34_an_opened_far_event_shows_what_google_says_now(cx: &mut TestAppContext) {
    let (mut w, cal) = week(cx, vec![invite("Board", FEB)]);
    weeks(&mut w, 7);
    asked(&cal);
    let sel = block(&w, "Board");
    w.press(&sel);
    assert_eq!(note(&w), Some("Reading the rest of this event…"));
    assert!(w.has("cal-detail-missing") && !w.has("cal-guests") && w.has("cal-detail"));
    w.settle();
    assert_eq!((asked(&cal), note(&w)), (vec!["event primary Board".to_string()], None), "asked once");
    let guests = |w: &Win| w.page().detail.unwrap().entry.copies[0].event().guests.len();
    assert_eq!((guests(&w), w.has("cal-detail-missing"), w.has("cal-guests"), w.has("cal-answer-0")), (2, false, true, true));
    assert_eq!(answer_of(&w, "Board"), Some(Response::NeedsAction));
    assert_eq!(live::held(), 1);
    w.keys("escape");
    assert_eq!(live::held(), 0, "closed, it is held no longer");
    // It moved to another day meanwhile: the detail says so, and so do the days.
    cal.agenda.lock().unwrap().get_mut(PRIMARY).unwrap()[0].when = When::At { start_ms: FEB + DAY, end_ms: FEB + DAY + HOUR, zone: None };
    w.keys("escape enter");
    let p = w.page();
    assert_eq!(p.detail.expect("still open").entry.start_ms, FEB + DAY);
    w.click("cal-back-to");
    let p = w.page();
    assert_eq!(p.book.days[p.drawn.week.order[0].0].date.to_string(), "2027-02-11");
    // Cancelled.
    cal.agenda.lock().unwrap().get_mut(PRIMARY).unwrap().clear();
    let sel = block(&w, "Board");
    w.click(&sel);
    let d = w.page().detail.expect("still open");
    assert_eq!((d.gone, d.note), (true, Some("This event is no longer in Google Calendar.")));
    assert!(w.has("cal-detail") && !w.has("cal-answer-0"), "nothing to answer");
    // With nothing else to show, an old state does not take its place.
    *cal.failing.lock().unwrap() = Some(CalendarError::Offline("no route".into()));
    let now = w.shared.borrow().now_ms;
    w.clock(now + 6 * MIN);
    w.settle();
    assert!(w.panel().is_some() && w.has("cal-detail"));
    w.click("cal-back-to");
    assert!(weekly(&w).is_empty());
}

#[gpui::test]
fn win_34_offline_a_far_event_says_what_is_missing(cx: &mut TestAppContext) {
    let (mut w, cal) = week(cx, vec![invite("Board", FEB)]);
    weeks(&mut w, 7);
    *cal.failing.lock().unwrap() = Some(CalendarError::Offline("no route".into()));
    let sel = block(&w, "Board");
    w.click(&sel);
    assert_eq!(note(&w), Some("The guests, the description and the meeting link need a connection."));
    *cal.failing.lock().unwrap() = None;
    let now = w.shared.borrow().now_ms;
    w.clock(now + 2 * MIN);
    w.settle();
    assert_eq!(note(&w), None, "asked again by itself");
    // Leaving the view closes it: nothing of it stays.
    w.click("sidebar-item-inbox");
    assert_eq!(w.shown(), View::Inbox);
    assert_eq!(live::held(), 0);
    w.click("sidebar-item-calendar");
    assert!(!w.page().open);
}

/// Guests' addresses are not kept, the user's own neither: Google is asked for
/// it before an answer goes.
#[gpui::test]
fn win_33_a_far_invite_is_answered_from_the_week(cx: &mut TestAppContext) {
    let theirs = Event { guests: vec![], mine: false, ..event("Theirs", FEB + 2 * HOUR) };
    let own = Event { mine: true, ..invite("Own", FEB + 4 * HOUR) };
    let (mut w, cal) = week(cx, vec![invite("Board", FEB), theirs, own]);
    weeks(&mut w, 7);
    assert_eq!((answer_of(&w, "Board"), answer_of(&w, "Theirs"), answer_of(&w, "Own")), (Some(Response::NeedsAction), None, None));
    assert_eq!(w.on().0, "Board");
    w.keys("y");
    assert_eq!(sent(&cal), [format!("answer Board {ME} accepted")]);
    assert_eq!(answer_of(&w, "Board"), Some(Response::Accepted));
    w.keys("n");
    assert_eq!(sent(&cal).len(), 1, "a key does not change an answer");
    // Still so when the view is opened again.
    w.click("sidebar-item-inbox");
    w.click("sidebar-item-calendar");
    assert_eq!(answer_of(&w, "Board"), Some(Response::Accepted));
}

/// Agenda's later days could not be read, but the month was: what opens from the
/// week is there all the same.
#[gpui::test]
fn win_34_an_event_only_the_month_has_opens_too(cx: &mut TestAppContext) {
    let (mut w, cal) = looped(cx, true, vec![event("Soon", dc::CALENDAR_NOW + 15 * DAY)]);
    cal.broken.lock().unwrap().push("later primary".into());
    w.settle();
    calendar(&mut w);
    assert!(w.listed().is_empty());
    w.click("cal-view-week");
    // The end of January is past Agenda's days: that week reads the month.
    weeks(&mut w, 5);
    weeks(&mut w, -3);
    let sel = block(&w, "Soon");
    w.click(&sel);
    let p = w.page();
    assert_eq!((p.mode, p.open, w.on().0), (Mode::Agenda, true, "Soon".into()));
    assert!(w.has("cal-detail"));
}

/// Offline the answer waits, shows at once, and goes with the right address.
#[gpui::test]
fn win_33_a_far_invites_answer_waits_offline(cx: &mut TestAppContext) {
    let (mut w, cal) = week(cx, vec![invite("Board", FEB)]);
    weeks(&mut w, 7);
    *cal.failing.lock().unwrap() = Some(CalendarError::Offline("no route".into()));
    let now = w.shared.borrow().now_ms;
    w.clock(now + 6 * MIN);
    w.settle();
    w.keys("m");
    assert!(sent(&cal).is_empty());
    let p = w.page();
    let e = p.entry(p.drawn.week.order[0]);
    assert!(fini_app::views::calendar::block_note(&p, e).is_some_and(|n| n.ends_with("waits")));
    *cal.failing.lock().unwrap() = None;
    mail_came(&mut w);
    assert_eq!(sent(&cal), [format!("answer Board {ME} tentative")]);
    assert_eq!(answer_of(&w, "Board"), Some(Response::Tentative));
}

/// All that is on disk and holds `word`: the rows of every table, read through
/// the store because the file is encrypted, and the bytes of every file.
fn on_disk(root: &std::path::Path, word: &str) -> Vec<String> {
    fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() { files(&e.path(), out) } else { out.push(e.path()) }
        }
    }
    let store = fini_app::storage::installed().unwrap().store;
    let mut found = store
        .read(|c| {
            let list = |sql: &str| -> Result<Vec<String>, fini_store::StoreError> { Ok(c.prepare(sql)?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?) };
            let mut found = vec![];
            for table in list("SELECT name FROM sqlite_master WHERE type = 'table'")? {
                for column in list(&format!("SELECT name FROM pragma_table_info('{table}')"))? {
                    let n: i64 = c.query_row(&format!("SELECT count(*) FROM \"{table}\" WHERE instr(lower(CAST(\"{column}\" AS TEXT)), lower(?1)) > 0"), [word], |r| r.get(0))?;
                    if n > 0 {
                        found.push(format!("{table}.{column}"));
                    }
                }
            }
            Ok(found)
        })
        .unwrap();
    let mut all = vec![];
    files(root, &mut all);
    assert!(all.iter().any(|f| f.ends_with("fini.db")) && all.iter().any(|f| f.starts_with(root.join("logs"))), "{all:?}");
    let has = |f: &&std::path::PathBuf| String::from_utf8_lossy(&std::fs::read(f).unwrap()).to_lowercase().contains(&word.to_lowercase());
    found.extend(all.iter().filter(has).map(|f| f.display().to_string()));
    found
}

/// The privacy page's promise: of an event opened outside today and the next 30
/// days, the description, the guests and the meeting link are never saved.
#[gpui::test]
fn sec_29_an_opened_far_event_leaves_nothing_on_disk(cx: &mut TestAppContext) {
    let mut e = invite("Echidna board", FEB);
    e.guests[0].person = Person { name: "Quokka Bandicoot".into(), address: "quokka7719@guest.example".into() };
    e.organizer = e.guests[0].person.clone();
    e.description = "Numbat agenda 7719".into();
    e.join = Some(("Google Meet".into(), "https://meet.example.test/wombat-7719".into()));
    let secret = ["quokka", "bandicoot", "guest.example", "numbat", "wombat", "meet.example.test"];

    let (mut w, cal) = looped(cx, true, vec![e]);
    let store = fini_app::storage::installed().unwrap().store;
    let root = store.paths().data_dir.ancestors().nth(2).unwrap().to_path_buf();
    // The app's own log, of this thread.
    let log = fini_platform::log::RotatingRedactedWriter::new(&root.join("logs")).unwrap();
    let _log = tracing::subscriber::set_default(fini_platform::log::subscriber(log));
    tracing::info!("the log is on");
    w.settle();
    calendar(&mut w);
    w.click("cal-view-week");
    weeks(&mut w, 7);

    let cached = || -> Vec<_> {
        let mut dirs = vec![store.paths().cache_dir.clone()];
        let mut out = vec![];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                if e.path().is_dir() { dirs.push(e.path()) } else { out.push(e.path()) }
            }
        }
        out.sort();
        out
    };
    let before = cached();
    let clean = |when: &str| {
        fini_app::calendar::agenda::wait_stored();
        assert!(on_disk(&root, "Echidna board").iter().any(|f| f.starts_with("account_state")), "{when}: the search finds what is kept");
        for word in secret {
            assert_eq!(on_disk(&root, word), Vec::<String>::new(), "{when}: {word}");
        }
        // The caches are encrypted file by file: nothing may have come there.
        assert_eq!(cached(), before, "{when}");
    };
    clean("the month was read");
    w.keys("enter");
    let d = w.page().detail.unwrap().entry;
    assert_eq!((d.copies[0].event().guests.len(), d.copies[0].event().join.is_some()), (2, true), "all of it is on screen");
    clean("it is open");

    *cal.failing.lock().unwrap() = Some(CalendarError::Offline("no route".into()));
    let now = w.shared.borrow().now_ms;
    w.clock(now + 6 * MIN);
    w.settle();
    w.click("cal-answer-0-yes");
    assert!(sent(&cal).is_empty());
    clean("the answer waits");
    let waiting = store.state_with_prefix(&AccountId::new("client"), "calendar:waiting").unwrap();
    assert!(waiting.len() == 1 && String::from_utf8_lossy(&waiting[0].1).contains("Echidna board"));

    *cal.failing.lock().unwrap() = None;
    mail_came(&mut w);
    assert_eq!(sent(&cal), [format!("answer Echidna board {ME} accepted")]);
    clean("the answer went");
    w.click("cal-back-to");
    w.click("sidebar-item-inbox");
    clean("the view is left");
}

/// Each window says what it shows, and one that closed lets go.
#[test]
fn win_33_every_window_has_its_own_months() {
    let d = |m| jiff::civil::date(2027, m, 1);
    let (a, b) = (live::window(), live::window());
    a.borrow_mut().months = vec![d(1), d(2)];
    (b.borrow_mut().months, b.borrow_mut().open) = (vec![d(2), d(3)], true);
    assert_eq!((live::shown_months(), live::is_open()), (vec![d(1), d(2), d(3)], true));
    // Both have the same event open: one question, and both are told.
    let x = live::Opened::new(AccountId::new("client"), PRIMARY, "x");
    (a.borrow_mut().event, b.borrow_mut().event) = (Some(x.clone()), Some(x));
    let due = live::events_due(5, false);
    assert_eq!((due.len(), live::events_due(5, false).len()), (1, 0));
    live::told(&due[0], &Told::Gone);
    assert!([&a, &b].iter().all(|w| w.borrow().event.as_ref().unwrap().told == Some(Told::Gone)));
    drop(b);
    assert_eq!((live::shown_months(), live::is_open()), (vec![d(1), d(2)], false));
}
