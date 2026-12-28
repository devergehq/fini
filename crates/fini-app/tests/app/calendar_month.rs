//! Month, a full day's card, and Week and Month in a narrow window (REQ-WIN-31,
//! REQ-WIN-35, D210): over the frame's fixture and over in-memory calendars, with no
//! network and no account.

use super::calendar_view::*;
use fini_app::calendar::area::Mode;
use fini_app::design_capture as dc;
use fini_app::views::calendar::{subtitle, title};
use fini_provider::calendar::{Event, Guest, Person, Response};
use gpui::{px, size, TestAppContext};

const ME: &str = "patrick@client.example";
const DAY: i64 = 24 * HOUR;

/// The frame's December, 1440 by 944.
fn december(cx: &mut TestAppContext) -> Win {
    let shared = dc::shared("calendar-month", false);
    let mut w = window(cx, shared, "calendar-month");
    w.draw();
    assert_eq!(w.page().mode, Mode::Month);
    w
}

fn heading(w: &Win) -> String {
    title(&w.page(), false)
}

fn state(w: &Win) -> (Mode, String, Option<Mode>) {
    let p = w.page();
    (p.mode, title(&p, false), p.back)
}

fn opened(w: &Win) -> Option<String> {
    w.page().detail.map(|d| d.entry.title.to_string())
}

/// The place in the month of a date, `12-22`.
fn cell(w: &Win, date: &str) -> usize {
    let p = w.page();
    p.week.clone().position(|d| p.book.days[d].date.strftime("%m-%d").to_string() == date).unwrap_or_else(|| panic!("{date} is not on screen"))
}

/// The selector of an event on a date.
fn event_at(w: &Win, date: &str, name: &str) -> String {
    let (p, n) = (w.page(), cell(w, date));
    let d = p.week.start + n;
    let i = p.drawn.month.cells[n].iter().find(|i| p.entry((d, **i)).title.starts_with(name)).unwrap_or_else(|| panic!("{name} is not on {date}"));
    format!("cal-month-event-{d}-{i}")
}

fn resize(w: &mut Win, wide: f32, high: f32) {
    w.vcx.simulate_resize(size(px(wide), px(high)));
    w.draw();
}

#[gpui::test]
fn win_35_month_shows_whole_weeks_and_the_arrows_stop_at_the_ends(cx: &mut TestAppContext) {
    let mut w = december(cx);
    assert_eq!((heading(&w), subtitle(&w.page())), ("December 2026".into(), "This month · 42 events · next: Design review in 25 min".into()));
    assert!(w.has("cal-month-cell-34") && !w.has("cal-month-cell-35") && !w.has("cal-grid") && !w.has("cal-week"));
    assert_eq!(w.on().0, "Design review: onboarding");
    w.click("cal-next");
    assert_eq!((heading(&w), w.page().month_days().len()), ("January 2027".into(), 31));
    assert_eq!(w.on().0, "Beach, Ana", "not one of December in its first week");
    w.keys("right right right right");
    assert_eq!((heading(&w), w.page().leads(1)), ("March 2027".into(), false));
    w.keys("left left left");
    assert_eq!((heading(&w), w.page().day), ("December 2026".into(), w.page().today), "this month is looked at as today is");
    w.keys("left left left");
    assert_eq!((heading(&w), w.page().leads(-1)), ("November 2026".into(), false));
    // The days before the range do nothing.
    assert!(w.has("cal-month-cell-0") && !w.has("cal-month-day-0") && w.has("cal-month-day-6"));
    w.keys("t");
    assert_eq!((heading(&w), w.on().0), ("December 2026".into(), "Design review: onboarding".into()));
}

/// The event that was clicked opens in Agenda, also where the two hold
/// different days, and Back finds the month again.
#[gpui::test]
fn win_35_an_event_opens_in_agenda_and_back_returns(cx: &mut TestAppContext) {
    let mut w = december(cx);
    for (date, name, day) in [("12-23", "Contract walkthrough", "Wednesday 23 December"), ("12-03", "Northwind kickoff", "Thursday 3 December"), ("11-30", "Budget call", "Monday 30 November"), ("01-03", "Beach, Ana", "Sunday 3 January")] {
        let sel = event_at(&w, date, name);
        w.click(&sel);
        assert_eq!((state(&w), opened(&w)), ((Mode::Agenda, day.into(), Some(Mode::Month)), Some(name.into())));
        w.click("cal-back-to");
        assert_eq!(state(&w), (Mode::Month, "December 2026".into(), None), "from {date}");
    }
    w.keys("t enter");
    assert_eq!(opened(&w).as_deref(), Some("Design review: onboarding"));
    w.keys("escape");
    assert_eq!((w.page().mode, w.page().open), (Mode::Agenda, false));
    w.keys("escape");
    assert_eq!(w.page().mode, Mode::Month);
    w.click("cal-month-day-9");
    assert_eq!((state(&w), w.gridded().len()), ((Mode::Agenda, "Wednesday 9 December".into(), Some(Mode::Month)), 2));
}

/// The keys go through the weeks on screen, and a day of another month in them
/// does not turn the page.
#[gpui::test]
fn win_35_the_keys_stay_in_the_month_on_screen(cx: &mut TestAppContext) {
    let mut w = december(cx);
    for _ in 0..60 {
        w.keys("up");
    }
    assert_eq!((w.on().0, heading(&w), subtitle(&w.page()).starts_with("This month · 42 events")), ("Standup".into(), "December 2026".into(), true));
    assert_eq!(w.page().day, w.page().week.start, "30 November");
    for _ in 0..60 {
        w.keys("down");
    }
    assert_eq!((w.on().0, heading(&w)), ("Beach, Ana".into(), "December 2026".into()));
    w.keys("right");
    assert_eq!(heading(&w), "January 2027", "the month after the one on screen");
}

#[gpui::test]
fn win_35_a_full_day_opens_its_card(cx: &mut TestAppContext) {
    let mut w = december(cx);
    let n = cell(&w, "12-22");
    let more = format!("cal-month-more-{n}");
    let on = |w: &Win| w.page().card.map(|d| w.page().book.days[d].date.to_string());
    w.click(&more);
    assert_eq!(on(&w).as_deref(), Some("2026-12-22"));
    let (card, body) = (w.at("cal-card").unwrap(), w.at("cal-month").unwrap());
    assert!(card.top() >= body.top() && card.bottom() <= body.bottom() && card.right() <= body.right(), "{card:?} in {body:?}");
    assert!((0..7).all(|i| w.has(&format!("cal-card-event-{i}"))), "all seven are there");
    // Escape, the cross and a click outside close it, and that click does no more.
    w.keys("escape");
    assert_eq!((on(&w), w.page().mode), (None, Mode::Month));
    w.click(&more);
    w.click("cal-card-close");
    assert_eq!(on(&w), None);
    w.click(&more);
    let other = event_at(&w, "12-04", "Demo");
    w.click(&other);
    assert_eq!((on(&w), w.page().mode), (None, Mode::Month));
    // An event in it opens, and so does the day.
    w.click(&more);
    w.click("cal-card-event-6");
    assert_eq!((state(&w).0, opened(&w).as_deref()), (Mode::Agenda, Some("Dentist")));
    w.click("cal-back-to");
    assert_eq!((state(&w).0, on(&w)), (Mode::Month, None));
    w.click(&more);
    w.click("cal-card-agenda");
    assert_eq!(state(&w), (Mode::Agenda, "Tuesday 22 December".into(), Some(Mode::Month)));
}

/// An event behind "+ N more" cannot be chosen unseen: the keys open the card,
/// and close it when they leave the day.
#[gpui::test]
fn win_35_the_keys_open_the_card_for_an_event_behind_more(cx: &mut TestAppContext) {
    let mut w = december(cx);
    let at = |w: &Win| (w.on().0, w.page().card.is_some());
    assert_eq!(at(&w), ("Design review: onboarding".into(), false));
    w.keys("down");
    assert_eq!(at(&w), ("Northwind weekly sync".into(), true));
    w.keys("up");
    assert_eq!(at(&w), ("Design review: onboarding".into(), true), "still that day");
    w.keys("down down down down");
    assert_eq!(at(&w), ("Dentist".into(), true));
    w.keys("down");
    assert_eq!(at(&w), ("Standup".into(), false));
}

/// How many events a day shows follows the window, with no frame in between.
#[gpui::test]
fn win_35_a_day_shows_as_many_events_as_it_has_room_for(cx: &mut TestAppContext) {
    let mut w = december(cx);
    let n = cell(&w, "12-22");
    let seen = |w: &mut Win| {
        let d = w.page().week.start + n;
        ((0..7).filter(|i| w.has(&format!("cal-month-event-{d}-{i}"))).count(), w.has(&format!("cal-month-more-{n}")))
    };
    assert_eq!(seen(&mut w), (3, true));
    resize(&mut w, 1440., 1500.);
    assert_eq!(seen(&mut w), (7, false));
    resize(&mut w, 1440., 760.);
    assert_eq!(seen(&mut w), (1, true));
    // So low that no event fits: "+ 7 more" is still there.
    resize(&mut w, 1440., 420.);
    assert_eq!(seen(&mut w), (0, true));
    let (day, last) = (w.at(&format!("cal-month-cell-{n}")).unwrap(), w.at(&format!("cal-month-more-{n}")).unwrap());
    assert!(last.bottom() <= day.bottom(), "{last:?} in {day:?}");
}

/// A month that was not read must not look like a free one.
#[gpui::test]
fn win_33_a_month_that_was_not_read_says_so(cx: &mut TestAppContext) {
    // Agenda's fixture: of its months only December was read.
    let mut w = open(cx);
    w.click("cal-view-month");
    assert!(w.has("cal-month-unread-0") && !w.has("cal-month-unread-1"), "30 November, 1 December");
    assert!(subtitle(&w.page()).starts_with("This month · 16 events"), "{}", subtitle(&w.page()));
    w.keys("left");
    assert_eq!((heading(&w), subtitle(&w.page())), ("November 2026".into(), "Last month · not read yet".into()));
    let (last, first) = (cell(&w, "11-30"), cell(&w, "11-01"));
    assert!((first..=last).all(|n| w.has(&format!("cal-month-unread-{n}"))));
    assert!(!w.has(&format!("cal-month-unread-{}", last + 1)));
    assert!(!w.has("cal-month-unread-0"), "a day outside the range is never read");
    // Narrow, in the words under the days.
    resize(&mut w, 760., 944.);
    w.click(&format!("cal-dots-day-{last}"));
    assert!(w.has("cal-dots-said") && w.has(&format!("cal-dots-unread-{last}")));
}

/// Only the months on screen are read, and none ahead.
#[gpui::test]
fn win_33_month_reads_the_months_on_screen_and_no_others(cx: &mut TestAppContext) {
    let far = event("Far", dc::CALENDAR_NOW + 85 * DAY);
    let (mut w, cal) = looped(cx, true, vec![far]);
    w.settle();
    calendar(&mut w);
    let asked = |cal: &fini_app::integration::offline::OfflineCalendar| -> Vec<String> { std::mem::take(&mut *cal.background.lock().unwrap()).into_iter().filter(|c| c.starts_with("month")).collect() };
    asked(&cal);
    w.click("cal-view-month");
    w.settle();
    let now = asked(&cal);
    assert_eq!(now.len(), 2, "November's last day, and December: {now:?}");
    for _ in 0..3 {
        w.keys("right");
    }
    w.settle();
    assert_eq!(heading(&w), "March 2027");
    let p = w.page();
    assert_eq!(p.order().iter().map(|at| p.entry(*at).title.to_string()).collect::<Vec<_>>(), ["Far"]);
    let sel = event_at(&w, "03-17", "Far");
    w.click(&sel);
    w.settle();
    assert_eq!((state(&w), opened(&w)), ((Mode::Agenda, "Wednesday 17 March".into(), Some(Mode::Month)), Some("Far".into())));
}

/// Narrow: a dot for each account, the chosen day's events below, and a click
/// on another day changes them.
#[gpui::test]
fn win_31_narrow_a_click_on_a_day_changes_the_list_below(cx: &mut TestAppContext) {
    let mut w = december(cx);
    resize(&mut w, 760., 944.);
    assert!(w.has("cal-dots") && !w.has("cal-month") && w.has("cal-dots-day-34"));
    assert_eq!(w.listed().len(), 7);
    let n = cell(&w, "12-10");
    w.click(&format!("cal-dots-day-{n}"));
    assert_eq!((w.listed(), heading(&w)), (vec!["Standup".to_string(), "Hiring sync".into(), "Contract terms".into()], "December 2026".into()));
    assert_eq!(w.on().0, "Standup", "Return opens one that is listed");
    // A day of the month before: the month stays.
    w.click("cal-dots-day-0");
    assert_eq!((w.listed(), heading(&w)), (vec!["Standup".to_string(), "Budget call".into()], "December 2026".into()));
    let n = cell(&w, "12-05");
    w.click(&format!("cal-dots-day-{n}"));
    assert!(w.listed().is_empty() && w.has("cal-dots-said"), "a free day says so");

    // An event has the pane, and Back finds the month and the day.
    let n = cell(&w, "12-10");
    w.click(&format!("cal-dots-day-{n}"));
    for back in ["cal-back", "escape"] {
        w.keys("down enter");
        assert_eq!(opened(&w).as_deref(), Some("Hiring sync"));
        if back == "escape" { w.keys(back) } else { w.click(back) }
        assert_eq!((state(&w), w.listed().len()), ((Mode::Month, "December 2026".into(), None), 3), "{back}");
        w.click(&format!("cal-dots-day-{n}"));
    }
}

/// Narrow: the menu changes the view, and Week is a row of days.
#[gpui::test]
fn win_31_narrow_the_menu_changes_the_view(cx: &mut TestAppContext) {
    let mut w = december(cx);
    resize(&mut w, 760., 944.);
    assert!(!w.has("cal-view-week"));
    w.click("cal-view-menu");
    w.click("cal-view-week");
    assert_eq!((w.page().mode, title(&w.page(), true)), (Mode::Week, "21 – 27 Dec".into()));
    assert!(w.has("cal-dots-day-6") && !w.has("cal-dots-day-7") && !w.has("cal-week") && !w.has("cal-views-list"));
    w.click("cal-dots-day-2");
    assert_eq!(w.listed(), ["Standup", "Contract walkthrough"]);
    w.click("cal-view-menu");
    w.keys("escape");
    assert!(!w.has("cal-views-list") && w.page().mode == Mode::Week);
    w.click("cal-view-menu");
    w.click("cal-view-agenda");
    assert!(w.page().mode == Mode::Agenda && w.has("cal-list") && !w.has("cal-dots"));
}

#[gpui::test]
fn set_27_a_months_weeks_start_on_the_day_in_settings(cx: &mut TestAppContext) {
    let (mut w, _cal) = looped(cx, true, vec![event("Review", dc::CALENDAR_NOW + HOUR)]);
    w.settle();
    calendar(&mut w);
    w.click("cal-view-month");
    w.settle();
    for (day, want) in [("sunday", "2026-11-29"), ("saturday", "2026-11-28"), ("monday", "2026-11-30")] {
        w.shared.borrow_mut().settings.calendar.week_start = day.into();
        w.settle();
        let p = w.page();
        assert_eq!((heading(&w), p.book.days[p.week.start].date.to_string(), p.order().len()), ("December 2026".into(), want.into(), 1), "{day}");
    }
}

/// Abroad the month begins at the midnight of the Mac's zone.
#[gpui::test]
fn win_33_another_time_zone_moves_the_months_events(cx: &mut TestAppContext) {
    // 12:30 am on 1 January in Melbourne, still 2:30 pm on 31 December in Paris.
    let at = "2027-01-01T00:30:00+11:00".parse::<jiff::Timestamp>().unwrap().as_millisecond();
    let (mut w, _cal) = looped(cx, true, vec![event("Party", at)]);
    w.settle();
    calendar(&mut w);
    w.click("cal-view-month");
    w.settle();
    let on = |w: &Win| {
        let p = w.page();
        p.order().iter().map(|at| p.book.days[at.0].date.to_string()).collect::<Vec<_>>()
    };
    assert_eq!((on(&w), subtitle(&w.page())), (vec!["2027-01-01".to_string()], "This month · No events".into()));
    fini_app::reader::invite::desk().borrow_mut().set_zone(jiff::tz::TimeZone::get("Europe/Paris").unwrap());
    let now = w.shared.borrow().now_ms;
    w.clock(now + 6 * MIN);
    w.settle();
    assert_eq!(on(&w), ["2026-12-31"]);
    assert!(subtitle(&w.page()).starts_with("This month · 1 event"), "{}", subtitle(&w.page()));
}

/// A key answers the chosen invite that has no answer yet, and no other.
#[gpui::test]
fn win_35_a_key_answers_the_chosen_invite(cx: &mut TestAppContext) {
    let guest = |name: &str, address: &str, answer, me: bool| Guest { person: Person { name: name.into(), address: address.into() }, answer, organizer: !me, optional: false, me };
    let guests = vec![guest("Ava Lindqvist", "ava@northwind.example", Response::Accepted, false), guest("Patrick", ME, Response::NeedsAction, true)];
    let asked = Event { mine: false, organizer: guests[0].person.clone(), guests, ..event("Board", dc::CALENDAR_NOW + 3 * HOUR) };
    let (mut w, cal) = looped(cx, true, vec![event("Own", dc::CALENDAR_NOW + HOUR), asked]);
    w.settle();
    calendar(&mut w);
    w.click("cal-view-month");
    w.settle();
    let mut sent = || std::mem::take(&mut *cal.calls.lock().unwrap()).into_iter().filter(|c| c.starts_with("answer")).collect::<Vec<_>>();
    assert_eq!(w.on().0, "Own");
    w.keys("y");
    assert!(sent().is_empty());
    w.keys("down m");
    assert_eq!((w.on().0, sent()), ("Board".into(), vec![format!("answer Board {ME} tentative")]));
    w.keys("n");
    assert!(sent().is_empty(), "a key does not change an answer");
    assert_eq!(w.page().mode, Mode::Month);
}

#[gpui::test]
fn win_35_a_click_on_empty_space_does_nothing(cx: &mut TestAppContext) {
    let mut w = december(cx);
    let before = (w.on(), state(&w), w.page().day);
    for n in [11, 21, 34] {
        let b = w.at(&format!("cal-month-cell-{n}")).unwrap();
        w.vcx.simulate_click(gpui::point(b.right() - px(8.), b.bottom() - px(8.)), gpui::Modifiers::none());
        w.settle();
        assert_eq!((w.on(), state(&w), w.page().day, w.page().card), (before.0.clone(), before.1.clone(), before.2, None), "{n}");
    }
}

/// A click outside the menu closes it and does no more; one on its button does
/// not open it again.
#[gpui::test]
fn win_31_narrow_a_click_outside_the_menu_closes_it(cx: &mut TestAppContext) {
    let mut w = december(cx);
    resize(&mut w, 760., 944.);
    let n = cell(&w, "12-10");
    let day = format!("cal-dots-day-{n}");
    let before = (state(&w), w.page().day, w.listed());
    for outside in [day.as_str(), "cal-view-menu", "cal-today", "cal-title"] {
        w.click("cal-view-menu");
        assert!(w.has("cal-views-list"), "{outside}");
        w.click(outside);
        assert!(!w.has("cal-views-list"), "{outside}");
        assert_eq!((state(&w), w.page().day, w.listed()), before, "{outside}");
    }
    // Closed, a click works again; and the menu's own rows always do.
    w.click(&day);
    assert_eq!(w.listed().len(), 3);
    w.click("cal-view-menu");
    w.click("cal-view-month");
    assert!(!w.has("cal-views-list") && w.page().mode == Mode::Month);
    // Outside the calendar too: on the window's title bar.
    w.click("cal-view-menu");
    assert!(w.has("cal-views-list"));
    w.vcx.simulate_click(gpui::point(px(300.), px(22.)), gpui::Modifiers::none());
    w.draw();
    assert!(!w.has("cal-views-list"));
}

/// What a change of width takes off the screen is closed: Escape is not spent
/// on it, and it is not there when the width returns.
#[gpui::test]
fn win_31_the_menu_and_the_card_close_with_the_width_that_has_them(cx: &mut TestAppContext) {
    let mut w = december(cx);
    let from_agenda = |w: &mut Win| {
        w.click("cal-month-day-9");
        assert_eq!(w.page().mode, Mode::Agenda);
    };
    // The menu, open in Agenda with the month to go back to.
    from_agenda(&mut w);
    resize(&mut w, 760., 944.);
    w.click("cal-view-menu");
    assert!(w.has("cal-views-list"));
    resize(&mut w, 1440., 944.);
    w.keys("escape");
    assert_eq!(w.page().mode, Mode::Month, "the first Escape goes back");
    resize(&mut w, 760., 944.);
    assert!(!w.has("cal-views-list"));
    resize(&mut w, 1440., 944.);
    // The card.
    let more = format!("cal-month-more-{}", cell(&w, "12-22"));
    w.click(&more);
    assert!(w.has("cal-card"));
    resize(&mut w, 760., 944.);
    assert!(!w.has("cal-card"));
    resize(&mut w, 1440., 944.);
    assert!(!w.has("cal-card") && w.page().card.is_none());
}
