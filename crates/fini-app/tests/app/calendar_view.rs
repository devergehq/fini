//! The Calendar view (REQ-WIN-27 to REQ-WIN-32) by keys and clicks, over the
//! frames' fixture and over in-memory calendars: no network, no account.

use fini_app::calendar::area::{CalendarArea, Page, Panel};
use fini_app::calendar::live::{self, Attempt};
use fini_app::design_capture as dc;
use fini_app::integration::offline::OfflineCalendar;
use fini_app::integration::runtime::{CalendarLoop, UiLoop};
use fini_app::state::mailbox::View;
use fini_app::views::calendar::{next_row, subtitle, words};
use fini_app::views::main::model::SharedRef;
use fini_app::views::main::MainView;
use fini_core::ids::AccountId;
use fini_core::HumanCaller;
use fini_platform::fake::FakePlatform;
use fini_provider::calendar::{CalendarError, Consent, Event, Response, When};
use gpui::{point, px, size, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, TestAppContext, VisualTestContext};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// The account's own calendar, in the in-memory one.
pub(super) const PRIMARY: &str = "primary";
pub(super) const MIN: i64 = 60_000;
pub(super) const HOUR: i64 = 60 * MIN;

pub(super) struct Win {
    pub(super) vcx: &'static mut VisualTestContext,
    pub(super) shared: SharedRef,
    pub(super) view: gpui::Entity<MainView>,
    pub(super) ui: Option<UiLoop>,
}

/// The frames' window: three accounts at 10:05 on 22 December.
pub(super) fn open(cx: &mut TestAppContext) -> Win {
    fini_app::compose::install_human(HumanCaller::for_tests());
    window(cx, dc::shared("calendar", false), "calendar")
}

pub(super) fn window(cx: &mut TestAppContext, shared: SharedRef, scene: &'static str) -> Win {
    let (s2, s3) = (shared.clone(), shared.clone());
    cx.update(|cx| fini_app::app::init(cx, s2));
    let w = cx.add_window(move |window, cx| MainView::new(dc::scene_model(s3, scene), None, window, cx));
    let view = w.root(cx).unwrap();
    let vcx = Box::leak(Box::new(VisualTestContext::from_window(w.into(), cx)));
    vcx.simulate_resize(size(px(1440.), px(944.)));
    vcx.run_until_parked();
    Win { vcx, shared, view, ui: None }
}

/// Wait until the calendar's reads, its answers and its days are done beside the
/// window, however busy the Mac is. The next pass of the loop takes them.
pub(crate) fn work_done() {
    let limit = std::time::Instant::now() + Duration::from_secs(5);
    while fini_app::integration::runtime::calendar_at_work() {
        assert!(std::time::Instant::now() < limit, "the calendar's work beside the window was not done after 5 s");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Work that panics is not waited for, and work that is out is.
#[test]
fn win_27_calendar_work_that_panics_is_over() {
    use fini_app::integration::runtime::{calendar_at_work, spawn_calendar};
    let (go, wait) = tokio::sync::oneshot::channel::<()>();
    spawn_calendar(async move {
        let _ = wait.await;
        panic!("on purpose");
    });
    assert!(calendar_at_work());
    go.send(()).unwrap();
    work_done();
}

impl Win {
    pub(super) fn at(&mut self, sel: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.vcx.debug_bounds(Box::leak(sel.to_string().into_boxed_str()))
    }
    pub(super) fn has(&mut self, sel: &str) -> bool {
        self.at(sel).is_some()
    }
    pub(super) fn click(&mut self, sel: &str) {
        let b = self.at(sel).unwrap_or_else(|| panic!("`{sel}` is not drawn"));
        self.vcx.simulate_click(b.center(), Modifiers::none());
        self.settle();
    }
    /// A click, and nothing after it.
    pub(super) fn press(&mut self, sel: &str) {
        let b = self.at(sel).unwrap_or_else(|| panic!("`{sel}` is not drawn"));
        self.vcx.simulate_click(b.center(), Modifiers::none());
        self.vcx.run_until_parked();
    }
    pub(super) fn keys(&mut self, k: &str) {
        self.vcx.simulate_keystrokes(k);
        self.settle();
    }
    pub(super) fn draw(&mut self) {
        self.view.update(self.vcx, |_, cx| cx.notify());
        self.vcx.run_until_parked();
    }
    /// Passes of the loop, if there is one, and what they draw.
    pub(super) fn settle(&mut self) {
        self.vcx.run_until_parked();
        if self.ui.is_some() {
            for _ in 0..10 {
                self.pass();
                work_done();
                self.vcx.executor().advance_clock(Duration::from_millis(60));
                self.vcx.run_until_parked();
            }
        }
    }
    pub(super) fn pass(&mut self) -> bool {
        let ui = self.ui.as_mut().unwrap();
        let drew = TestAppContext::update(self.vcx, |cx| ui.pass(cx, 660));
        self.vcx.run_until_parked();
        drew
    }
    pub(super) fn shown(&self) -> View {
        self.view.read_with(self.vcx, |v, _| v.model.view.clone())
    }
    pub(super) fn page(&self) -> Page {
        self.view.read_with(self.vcx, |v, _| area(v).page(&v.model)).expect("the days are made")
    }
    pub(super) fn panel(&self) -> Option<Panel> {
        self.view.read_with(self.vcx, |v, _| match area(v).page(&v.model) {
            Some(p) => p.panel,
            None => area(v).first(&v.model),
        })
    }
    /// The chosen or marked event, and the day of the grid.
    pub(super) fn on(&self) -> (String, usize) {
        let p = self.page();
        (p.selected.map(|s| p.entry(s).title.to_string()).unwrap_or_default(), p.day)
    }
    pub(super) fn listed(&self) -> Vec<String> {
        let p = self.page();
        p.drawn.list.lines.iter().filter_map(|l| l.item()).map(|i| p.entry(i).title.to_string()).collect()
    }
    pub(super) fn gridded(&self) -> Vec<String> {
        let p = self.page();
        p.drawn.blocks.iter().map(|b| p.entry((p.day, b.item)).title.to_string()).collect()
    }
    /// The state's bar: its line, and the smaller one.
    pub(super) fn bar(&self) -> (String, String) {
        let w = words(&self.panel().expect("a state"), self.shared.borrow().clock_ms());
        (w.short, w.detail.unwrap_or_default())
    }
    pub(super) fn footer(&self) -> (String, bool) {
        self.view.read_with(self.vcx, |v, _| (v.model.footer_status(), v.model.footer_healthy()))
    }
    pub(super) fn clock(&mut self, ms: i64) {
        self.shared.borrow_mut().now_ms = ms;
        self.draw();
    }
}

pub(super) fn area(v: &MainView) -> &CalendarArea {
    fini_app::areas::area_ref::<CalendarArea>(&v.model).expect("the calendar's area")
}

#[gpui::test]
fn win_27_the_sidebar_counts_invites_and_names_the_next_meeting(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let count = |w: &Win| w.view.read_with(w.vcx, |v, _| {
        let at = v.model.sidebar().iter().position(|(_, x)| *x == Some(View::Calendar)).expect("the row");
        v.model.sidebar_counts()[at]
    });
    assert_eq!(count(&w), Some(2));
    let row = |w: &Win| next_row(w.shared.borrow().clock_ms()).map(|(_, a, b)| (a, b));
    assert_eq!(row(&w), Some(("Next · 10:30 Design review".into(), "in 25 min · Google Meet".into())));
    assert!(w.has("sidebar-heading-calendar") && w.has("sidebar-next-meeting"));
    w.clock(dc::CALENDAR_NOW + 6 * MIN);
    assert_eq!(row(&w).unwrap().1, "in 19 min · Google Meet");
    // Begun: the one after it.
    w.clock(dc::CALENDAR_NOW + 26 * MIN);
    assert_eq!(row(&w).unwrap().0, "Next · 11:00 Northwind weekly sync");

    // The row opens the view, its meeting opens the view on that meeting.
    w.clock(dc::CALENDAR_NOW);
    w.click("sidebar-item-inbox");
    assert_eq!(w.shown(), View::Inbox);
    assert!(!w.has("calendar"));
    w.click("sidebar-item-calendar");
    assert_eq!(w.shown(), View::Calendar);
    w.keys("right");
    w.click("sidebar-item-inbox");
    w.click("sidebar-next-meeting");
    assert_eq!((w.shown(), w.on()), (View::Calendar, ("Design review: onboarding".into(), 0)));
}

/// Every account's calendar off, or the switch in Settings: no section, and
/// the view that was open leaves.
#[gpui::test]
fn win_27_without_a_calendar_there_is_no_section_and_no_view(cx: &mut TestAppContext) {
    let mut w = open(cx);
    for off in ["switch", "accounts", "permission"] {
        let was = w.shared.borrow().settings.clone();
        {
            let s = &mut w.shared.borrow_mut().settings;
            match off {
                "switch" => s.calendar.show_in_sidebar = false,
                "accounts" => s.calendar.accounts = s.accounts.iter().map(|a| (a.id.clone(), false)).collect(),
                _ => s.accounts.iter_mut().for_each(|a| a.calendar_access = false),
            }
        }
        w.draw();
        assert_eq!(w.shown(), View::Inbox, "{off}");
        assert!(!w.has("sidebar-item-calendar") && !w.has("sidebar-heading-calendar") && !w.has("sidebar-next-meeting") && !w.has("calendar"), "{off}");
        assert!(!w.view.read_with(w.vcx, |v, _| v.model.back.contains(&View::Calendar)), "{off}: Back does not lead there");
        w.shared.borrow_mut().settings = was;
        w.draw();
        w.click("sidebar-item-calendar");
        assert_eq!(w.shown(), View::Calendar);
    }
}

#[gpui::test]
fn win_28_an_accounts_chip_hides_its_events_in_list_grid_and_strip(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let all = w.listed();
    assert!(w.has("cal-band-0"));
    // Deverge: the all-day event, Standup, Design review, Office closed, Team dinner.
    w.click("cal-chip-1");
    assert_eq!(w.listed(), ["Northwind weekly sync", "Lunch with Mia", "Quarterly numbers review", "Dentist", "Contract walkthrough"]);
    assert_eq!(w.gridded(), ["Northwind weekly sync", "Lunch with Mia", "Quarterly numbers review", "Dentist"]);
    let p = w.page();
    assert!(p.drawn.blocks.iter().all(|b| b.columns == 1), "nothing overlaps any more");
    assert_eq!(p.drawn.asks.len(), 1);
    assert!(!w.has("cal-band-0"));
    w.click("cal-chip-1");
    assert_eq!(w.listed(), all);
    // The sidebar's account filter holds here too, and leaves its chip alone.
    w.view.update(w.vcx, |v, cx| {
        v.model.filter = [AccountId::new("personal")].into();
        cx.notify();
    });
    w.vcx.run_until_parked();
    assert_eq!(w.listed(), ["Lunch with Mia", "Dentist"]);
    assert!(w.has("cal-chip-0") && !w.has("cal-chip-1"));
}

#[gpui::test]
fn win_28_overlapping_events_share_the_width(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let (a, b) = (w.at("cal-block-2").unwrap(), w.at("cal-block-3").unwrap());
    assert!(a.right() < b.left() && b.top() < a.bottom(), "side by side at the same time");
    assert!((f32::from(a.size.width) - f32::from(b.size.width)).abs() < 1.);
    let alone = w.at("cal-block-4").unwrap();
    assert!(alone.size.width > a.size.width * 1.9);
}

#[gpui::test]
fn win_28_the_days_go_from_today_to_the_thirtieth(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.click("cal-previous");
    w.keys("left");
    assert_eq!(w.on(), ("Design review: onboarding".into(), 0), "no days before today");
    w.click("cal-next");
    assert_eq!(w.on(), ("Standup".into(), 1));
    assert!(!w.has("cal-grid-now") && w.has("cal-now"), "the now line is today's");
    w.keys("right right");
    // A day without events: an empty grid, and no event marked.
    assert_eq!(w.on(), (String::new(), 3));
    w.keys("left");
    assert_eq!(w.on(), ("Team dinner".into(), 2));
    // Its one timed event is in the evening: the grid opens where it shows.
    let (grid, dinner) = (w.at("cal-grid").unwrap(), w.at("cal-block-1").unwrap());
    assert!(dinner.top() >= grid.top() && dinner.bottom() <= grid.bottom(), "{dinner:?} in {grid:?}");
    w.keys("t");
    assert_eq!(w.on(), ("Design review: onboarding".into(), 0));
    // The event chosen on one day is not chosen on the next.
    w.keys("down right");
    assert_eq!(w.on(), ("Standup".into(), 1));
    // That day passes before new days are made: today's grid, not a past one.
    let was = w.shared.borrow().now_ms;
    w.clock(was + 48 * HOUR);
    assert_eq!(w.on().1, 2);
    w.clock(was);
    w.keys("t");
    for _ in 0..40 {
        w.vcx.simulate_keystrokes("right");
    }
    assert_eq!(w.on().1, 30);
    w.click("cal-next");
    assert_eq!(w.on().1, 30);
    w.click("cal-today");
    assert_eq!(w.on().1, 0);
}

/// The list has all 31 days when the view opens, and going from day to day
/// scrolls it and adds nothing.
#[gpui::test]
fn win_28_the_list_holds_30_days_from_the_first_look(cx: &mut TestAppContext) {
    let day = |n: i64| event(&format!("Day {n}"), dc::CALENDAR_NOW + HOUR + n * 24 * HOUR);
    // Today is 22 December. The days from the 1st to the 4th have nothing.
    let some: Vec<i64> = (0..=30).filter(|n| !(10..=13).contains(n)).collect();
    let (mut w, _cal) = looped(cx, true, (0..=32).filter(|n| !(10..=13).contains(n)).map(day).collect());
    w.settle();
    calendar(&mut w);
    let all: Vec<String> = some.iter().map(|n| format!("Day {n}")).collect();
    assert_eq!(w.listed(), all);
    let lines = |w: &Win| w.page().drawn.list.lines.clone();
    let was = lines(&w);
    let list = w.at("cal-list").unwrap();
    for n in 1..=30i64 {
        w.keys("right");
        assert_eq!((w.on().1, lines(&w) == was), (n as usize, true), "day {n}");
        // The day is at the top, or the next one that has events, until the
        // list's end is in sight.
        let next = some.iter().find(|x| **x >= n).unwrap();
        let p = w.page();
        let line = p.drawn.list.lines.iter().position(|l| matches!(l, fini_app::calendar::book::Line::Day(d) if *d as i64 == *next)).unwrap();
        let left = p.drawn.list.height - p.drawn.list.tops[line];
        let at = w.at(&format!("cal-line-{line}-title")).unwrap_or_else(|| panic!("day {n} is not in sight"));
        assert!(at.top() >= list.top() && at.bottom() <= list.bottom(), "day {n}");
        if left > f32::from(list.size.height) {
            assert!(at.top() - list.top() < px(33.), "day {n}: {at:?} in {list:?}");
        }
    }
}

#[gpui::test]
fn win_29_arrow_keys_choose_events_and_keep_the_grid(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.keys("down");
    assert_eq!(w.on(), ("Northwind weekly sync".into(), 0));
    w.keys("down down down");
    assert_eq!(w.on(), ("Dentist".into(), 0));
    w.keys("down");
    assert_eq!(w.on(), ("Standup".into(), 1), "on into the next day, the grid with it");
    assert!(w.has("cal-grid"));
    w.keys("up");
    assert_eq!(w.on(), ("Dentist".into(), 0));
    for _ in 0..20 {
        w.vcx.simulate_keystrokes("up");
    }
    assert_eq!(w.on(), ("Sam Ortiz — annual leave".into(), 0), "all-day events are in the row of events");
    for _ in 0..20 {
        w.vcx.simulate_keystrokes("down");
    }
    assert_eq!(w.on(), ("Team dinner".into(), 2));
    assert!(!w.has("cal-detail"), "the arrow keys choose, they open nothing");
    // A click opens: in the list, in the grid, in the all-day band. Escape goes back.
    for (sel, title) in [("cal-line-1", "Sam Ortiz — annual leave"), ("cal-block-3", "Northwind weekly sync"), ("cal-band-0", "Sam Ortiz — annual leave")] {
        w.click(sel);
        assert_eq!(w.on(), (title.into(), 0), "{sel}");
        assert!(w.has("cal-detail") && !w.has("cal-grid"), "{sel}");
        w.keys("escape");
        assert!(!w.has("cal-detail") && w.has("cal-grid"), "{sel}");
        assert_eq!(w.on(), (title.into(), 0), "{sel}");
    }
    // Return opens the chosen event, and the open detail follows the arrow keys.
    w.keys("enter");
    assert!(w.has("cal-detail"));
    w.keys("down");
    assert!(w.has("cal-detail") && w.on().0 == "Standup", "{:?}", w.on());
    w.keys("up escape");
    // Its join mark opens the meeting and chooses nothing.
    w.click("cal-line-4-join");
    assert_eq!(w.vcx.opened_url().as_deref(), Some("https://meet.google.com/abc-defg-hij"));
    assert_eq!(w.on().0, "Sam Ortiz — annual leave");
}

/// The chosen event stays in sight, in a list and a grid that both scroll.
#[gpui::test]
fn win_29_the_chosen_event_is_scrolled_into_sight(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.vcx.simulate_resize(size(px(1440.), px(500.)));
    w.draw();
    for (key, n) in [("down", 14), ("up", 14)] {
        for _ in 0..n {
            w.keys(key);
            let p = w.page();
            let at = p.selected.unwrap();
            let line = p.drawn.list.lines.iter().position(|l| l.item() == Some(at)).unwrap();
            let (list, row) = (w.at("cal-list").unwrap(), w.at(&format!("cal-line-{line}")).unwrap());
            assert!(row.top() >= list.top() - px(0.5) && row.bottom() <= list.bottom() + px(0.5), "{key} {line}: {row:?} in {list:?}");
            if !p.entry(at).band {
                let (grid, block) = (w.at("cal-grid").unwrap(), w.at(&format!("cal-block-{}", at.1)).unwrap());
                assert!(block.top() >= grid.top() - px(0.5) && block.bottom() <= grid.bottom() + px(0.5), "{key} {line}: {block:?} in {grid:?}");
            }
        }
    }
}

#[gpui::test]
fn win_31_below_900_points_the_agenda_has_the_pane(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let wide = |w: &mut Win, pane: f32| {
        // The sidebar's width depends on the window's: again with what it has now.
        let mut window = pane + 60.;
        for _ in 0..3 {
            w.vcx.simulate_resize(size(px(window), px(944.)));
            w.draw();
            window += pane - f32::from(w.at("calendar").unwrap().size.width);
        }
        assert_eq!(w.at("calendar").unwrap().size.width, px(pane));
    };
    wide(&mut w, 900.);
    assert!(w.has("cal-grid") && w.has("cal-ask-1") && w.has("cal-next"));
    w.click("cal-line-14");
    w.keys("escape");
    let scrolled = w.on();
    wide(&mut w, 899.);
    assert!(!w.has("cal-grid") && !w.has("cal-band") && w.has("cal-view-menu"));
    assert_eq!(w.at("cal-list").unwrap().size.width, px(899.));
    // One invite, and the rest on asking, one under the other.
    assert!(w.has("cal-ask-0") && !w.has("cal-ask-1"));
    w.click("cal-more");
    let (a, b) = (w.at("cal-ask-0").unwrap(), w.at("cal-ask-1").unwrap());
    assert!(b.top() > a.bottom() && !w.has("cal-more"));
    wide(&mut w, 900.);
    assert!(w.has("cal-grid"));
    assert_eq!(w.on(), scrolled);
}

/// REQ-WIN-32: the day grid makes nothing, whatever the mouse does on it.
#[gpui::test]
fn win_32_dragging_and_double_clicking_the_grid_do_nothing(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let cal = Arc::new(OfflineCalendar::new(true, vec![]));
    let hub = fini_app::integration::hub().unwrap();
    for a in ["personal", "deverge", "client"] {
        hub.calendars.lock().unwrap().insert(AccountId::new(a), cal.clone());
    }
    let book = live::book();
    let was = (w.listed(), w.gridded(), w.on());
    // 2 pm, where nothing is; and the block of 1 pm.
    let grid = w.at("cal-grid").unwrap();
    let empty = point(grid.center().x, w.at("cal-hour-line-13").unwrap().top() + px(20.));
    let none = Modifiers::none();
    for n in 1..=2 {
        w.vcx.simulate_event(MouseDownEvent { button: MouseButton::Left, position: empty, modifiers: none, click_count: n, first_mouse: false });
        w.vcx.simulate_event(MouseUpEvent { button: MouseButton::Left, position: empty, modifiers: none, click_count: n });
    }
    let block = w.at("cal-block-4").unwrap().center();
    for from in [empty, block] {
        let to = from + point(px(0.), px(120.));
        w.vcx.simulate_event(MouseDownEvent { button: MouseButton::Left, position: from, modifiers: none, click_count: 1, first_mouse: false });
        w.vcx.simulate_event(MouseMoveEvent { position: to, pressed_button: Some(MouseButton::Left), modifiers: none });
        w.vcx.simulate_event(MouseUpEvent { button: MouseButton::Left, position: to, modifiers: none, click_count: 1 });
    }
    w.settle();
    assert_eq!((w.listed(), w.gridded(), w.on()), was);
    assert!(Arc::ptr_eq(&book, &live::book()));
    assert!(cal.calls.lock().unwrap().is_empty() && cal.background.lock().unwrap().is_empty());
    // No command makes or changes an event either.
    for c in fini_app::commands::registry().values().filter(|c| c.id.contains("calendar") || c.id.contains("event")) {
        let known = ["today", "previous_day", "next_day", "open", "yes", "maybe", "no"];
        assert!(known.iter().any(|k| c.id == format!("fini.calendar.{k}")), "{}", c.id);
    }
}

/// The view shows no mail, so no mail command finds a conversation.
#[gpui::test]
fn win_28_no_conversation_is_focused(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let mail = |w: &Win| w.shared.borrow().mailbox.threads.iter().map(|t| format!("{t:?}")).collect::<Vec<_>>();
    let was = mail(&w);
    assert!(!was.is_empty());
    for k in ["e", "s", "m", "shift-u", "enter", "y", "n"] {
        w.keys(k);
        assert_eq!(w.shown(), View::Calendar, "{k}");
        assert_eq!(mail(&w), was, "{k}");
        assert!(w.view.read_with(w.vcx, |v, _| v.model.focused_thread().is_none() && v.model.compose.is_none()), "{k}");
    }
}

/// Client's calendar in the app's own loop; the other accounts' are off.
pub(super) fn looped(cx: &mut TestAppContext, granted: bool, events: Vec<Event>) -> (Win, Arc<OfflineCalendar>) {
    fini_app::compose::install_human(HumanCaller::for_tests());
    let shared = dc::shared("calendar", false);
    let cal = Arc::new(OfflineCalendar::new(granted, vec![]));
    cal.agenda.lock().unwrap().insert(PRIMARY.into(), events);
    let hub = fini_app::integration::hub().unwrap();
    hub.calendars.lock().unwrap().insert(AccountId::new("client"), cal.clone());
    {
        let mut s = shared.borrow_mut();
        for a in &mut s.settings.accounts {
            a.calendar_access = granted && a.id == "client";
        }
        for id in ["personal", "deverge"] {
            s.settings.calendar.accounts.insert(id.into(), false);
        }
    }
    let mut w = window(cx, shared.clone(), "inbox");
    {
        let mut s = shared.borrow_mut();
        (s.now_ms, s.live_clock) = (dc::CALENDAR_NOW, false);
    }
    let platform = Arc::new(FakePlatform::default());
    w.ui = Some(UiLoop::new(hub.clone(), shared).with_calendar(CalendarLoop::new(&hub, platform)));
    (w, cal)
}

pub(super) fn event(id: &str, from: i64) -> Event {
    Event {
        id: id.into(),
        ical_uid: format!("{id}@example.test"),
        series: None,
        when: When::At { start_ms: from, end_ms: from + HOUR, zone: None },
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

pub(super) fn calendar(w: &mut Win) {
    w.view.update(w.vcx, |v, cx| {
        v.model.go(View::Calendar);
        cx.notify();
    });
    w.settle();
}

pub(super) const LATER: i64 = dc::CALENDAR_NOW + 2 * HOUR;

/// REQ-WIN-30: offline what was read stays, with its time, and Retry reads.
#[gpui::test]
fn win_30_offline_keeps_the_events_and_retry_reads_again(cx: &mut TestAppContext) {
    let (mut w, cal) = looped(cx, true, vec![event("Review", LATER)]);
    w.settle();
    calendar(&mut w);
    assert_eq!((w.listed(), w.panel()), (vec!["Review".to_string()], None));
    assert_eq!(w.footer(), ("1 calendar synced · reminders 15 min before".into(), true));
    let read = dc::CALENDAR_NOW;
    *cal.failing.lock().unwrap() = Some(CalendarError::Offline("no route".into()));
    w.clock(read + 6 * MIN);
    w.settle();
    assert_eq!(w.panel(), Some(Panel::Offline { as_of: Some(read), waiting: 0, attempt: Attempt::default() }));
    assert_eq!(w.bar(), ("You're offline · events as of 10:05 am".into(), String::new()));
    assert_eq!(w.listed(), ["Review"]);
    assert_eq!(w.footer(), ("Offline · calendars as of 10:05 am · reminders 15 min before".into(), false));
    assert_eq!(subtitle(&w.page()), "Today · 1 event · next: Review in 1 h 54 min");
    assert!(w.has("cal-bar") && !w.has("cal-panel") && w.has("cal-line-2"), "a bar, and the events");
    // Retry says that it is trying, and that it tried.
    w.press("cal-retry");
    w.pass();
    assert!(w.has("cal-trying") && !w.has("cal-retry"));
    w.settle();
    assert!(w.has("cal-retry") && !w.has("cal-trying"));
    assert_eq!(w.bar().1, "Tried again at 10:11 am.");
    // The next night it is another day.
    let was = w.shared.borrow().now_ms;
    w.clock(was + 24 * HOUR);
    assert_eq!(w.bar(), ("You're offline · events as of yesterday, 10:05 am".into(), "Tried again yesterday, 10:11 am.".into()));
    w.clock(was);
    w.settle();
    // Back online: nothing by itself for a while, at once on Retry.
    *cal.failing.lock().unwrap() = None;
    cal.agenda.lock().unwrap().get_mut(PRIMARY).unwrap().push(event("New", LATER + 2 * HOUR));
    let calls = || cal.calls.lock().unwrap().len();
    let before = calls();
    w.pass();
    assert_eq!(calls(), before);
    w.click("cal-retry");
    assert!(calls() > before);
    assert_eq!((w.listed(), w.panel()), (vec!["Review".to_string(), "New".to_string()], None));
}

/// Nothing read yet, and an answer that is not events, each say what is wrong.
#[gpui::test]
fn win_30_with_nothing_read_the_panel_is_alone(cx: &mut TestAppContext) {
    let (mut w, cal) = looped(cx, true, vec![]);
    *cal.failing.lock().unwrap() = Some(CalendarError::Offline("no route".into()));
    w.settle();
    calendar(&mut w);
    assert_eq!(w.panel(), Some(Panel::Offline { as_of: None, waiting: 0, attempt: Attempt::default() }));
    assert!(w.has("cal-panel") && !w.has("cal-list"));
    assert_eq!(subtitle(&w.page()), "Today", "not that there are no events");
    assert_eq!(w.footer().0, "Offline · calendars not read yet · reminders 15 min before");
    *cal.failing.lock().unwrap() = None;
    w.click("cal-retry");
    assert_eq!(w.panel(), Some(Panel::Empty { names: vec!["Client".into()] }));
    assert_eq!(subtitle(&w.page()), "Today · No events");
    let now = w.shared.borrow().clock_ms();
    assert_eq!(words(&w.panel().unwrap(), now).title, "Nothing in the next 30 days");
}

/// Connect: Fini's sheet, Google's question, then the events. Client is the
/// one account to connect, with Personal's calendar on so that the view is there.
#[gpui::test]
fn win_30_connect_asks_and_then_shows_the_events(cx: &mut TestAppContext) {
    let (mut w, cal) = looped(cx, false, vec![event("Review", LATER)]);
    let mine = Arc::new(OfflineCalendar::new(true, vec![]));
    fini_app::integration::hub().unwrap().calendars.lock().unwrap().insert(AccountId::new("personal"), mine);
    {
        let s = &mut w.shared.borrow_mut().settings;
        s.calendar.accounts.remove("personal");
        s.accounts.iter_mut().for_each(|a| a.calendar_access = a.id == "personal");
    }
    w.settle();
    calendar(&mut w);
    let ask = Panel::Connect { account: AccountId::new("client"), name: "Client".into(), connected: vec!["Personal".into()] };
    assert_eq!(w.panel(), Some(ask.clone()));
    // Closed without an answer: nothing was asked of Google.
    w.click("cal-connect");
    assert!(sheet_open() && w.has("consent-continue"));
    assert!(cal.calls.lock().unwrap().is_empty());
    w.keys("escape");
    assert!(!sheet_open());
    assert_eq!((w.shown(), w.panel()), (View::Calendar, Some(ask.clone())));
    // Declined at Google: the sheet says so, and nothing is on.
    *cal.consent.lock().unwrap() = Consent::Declined;
    w.click("cal-connect");
    w.click("consent-continue");
    assert!(sheet_open());
    assert!(!w.shared.borrow().settings.accounts.iter().any(|a| a.id == "client" && a.calendar_access));
    w.keys("escape");
    *cal.consent.lock().unwrap() = Consent::Granted;
    w.click("cal-connect");
    w.click("consent-continue");
    assert!(!sheet_open());
    assert_eq!((w.listed(), w.panel()), (vec!["Review".to_string()], None));
    // It asked for the permission and read: no invite was looked up or answered.
    assert!(cal.calls.lock().unwrap().iter().all(|c| c == "consent" || c == "upcoming"), "{:?}", cal.calls);
}

fn sheet_open() -> bool {
    fini_app::reader::invite::desk().borrow().sheet.is_some()
}

/// Hide turns the account's calendar off in Settings, and the question goes.
#[gpui::test]
fn win_30_hide_is_the_accounts_switch_in_settings(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.shared.borrow_mut().settings.accounts.iter_mut().for_each(|a| a.calendar_access = a.id != "client");
    let again = |w: &Win| {
        let s = &w.shared.borrow().settings;
        live::set_status(live::states(s, |a| dc::calendar_agendas().into_iter().find(|(id, _)| *id == a.as_str())?.1.read_at(), |_| 0, |_| None, |_| Attempt::default()));
    };
    again(&w);
    w.draw();
    assert_eq!(w.bar(), ("Client's calendar isn't connected".into(), "Hide turns it off in Settings › Calendar.".into()));
    w.click("cal-hide");
    assert_eq!(w.shared.borrow().settings.calendar.accounts.get("client"), Some(&false));
    again(&w);
    w.draw();
    assert!(!w.has("cal-bar") && !w.has("cal-panel"));
    w.shared.borrow_mut().settings.calendar.accounts.remove("client");
    again(&w);
    w.draw();
    assert!(w.has("cal-hide"));
}

/// The days are made again only when something in them changed, beside the
/// window, and an idle view is drawn once a minute.
#[gpui::test]
fn win_28_the_days_are_made_once_and_the_minute_redraws(cx: &mut TestAppContext) {
    let (mut w, cal) = looped(cx, true, vec![event("Review", LATER)]);
    w.settle();
    calendar(&mut w);
    let (book, drawn) = (live::book(), w.page().drawn);
    for _ in 0..5 {
        assert!(!w.pass(), "an idle window is left alone");
    }
    w.keys("down up");
    assert!(Rc::ptr_eq(&drawn, &w.page().drawn), "an arrow key works nothing out again");
    // A minute later the line moves by itself, though nothing was read.
    let drew = |w: &mut Win| {
        fini_app::views::probe::clear();
        w.pass();
        fini_app::views::probe::text_style("cal-now").is_some()
    };
    assert!(!drew(&mut w));
    w.shared.borrow_mut().now_ms += MIN;
    assert!(drew(&mut w) && !drew(&mut w));
    // The same events read again: nothing new.
    w.clock(dc::CALENDAR_NOW + 6 * MIN);
    w.settle();
    assert!(Arc::ptr_eq(&book, &live::book()));
    assert!(!Rc::ptr_eq(&drawn, &w.page().drawn), "the now line moved");
    let row = next_row(w.shared.borrow().clock_ms()).unwrap().2;
    assert_eq!(row, "in 1 h 54 min");
    // A change makes new days.
    cal.agenda.lock().unwrap().get_mut(PRIMARY).unwrap()[0].title = "Moved review".into();
    w.clock(dc::CALENDAR_NOW + 12 * MIN);
    w.settle();
    assert_eq!(w.listed(), ["Moved review"]);
    assert!(!Arc::ptr_eq(&book, &live::book()));
    // So does midnight.
    let today = live::book().days[0].date;
    w.clock(dc::CALENDAR_NOW + 14 * HOUR);
    w.settle();
    assert_eq!(live::book().days[0].date, today.tomorrow().unwrap());
}

/// Show events you declined, in Settings › Calendar.
#[gpui::test]
fn win_28_declined_events_show_when_settings_says_so(cx: &mut TestAppContext) {
    use fini_provider::calendar::{Guest, Person};
    let mut no = event("Not going", LATER);
    no.mine = false;
    no.guests = vec![Guest { person: Person::default(), answer: Response::Declined, organizer: false, optional: false, me: true }];
    let (mut w, _cal) = looped(cx, true, vec![no, event("Review", LATER)]);
    w.settle();
    calendar(&mut w);
    assert_eq!(w.listed(), ["Review"]);
    w.shared.borrow_mut().settings.calendar.show_declined = true;
    w.settle();
    assert_eq!(w.listed().len(), 2);
    assert!(w.has("cal-line-1-tag") != w.has("cal-line-2-tag"), "one is marked Declined");
}

fn fail(w: &mut Win, account: usize, e: Option<CalendarError>, attempt: Attempt) {
    let mut all = live::status();
    all[account].state = live::State::Shown { as_of: dc::CALENDAR_NOW - 7 * MIN, failed: e };
    all[account].attempt = attempt;
    live::set_status(all);
    w.draw();
}

/// The bar comes above the list and goes: the list stays scrolled as it was,
/// and an event at the list's end that was chosen stays in sight.
#[gpui::test]
fn win_30_the_bar_leaves_the_list_where_it_was(cx: &mut TestAppContext) {
    let mut w = open(cx);
    w.vcx.simulate_resize(size(px(1440.), px(560.)));
    w.draw();
    let offset = |w: &Win| w.view.read_with(w.vcx, |v, _| area(v).list.offset().y);
    let offline = || Some(CalendarError::Offline("no route".into()));
    // In the middle, with the chosen event in sight either way.
    w.keys("down down down down");
    w.view.update(w.vcx, |v, _| area(v).list.set_offset(point(px(0.), px(-150.))));
    w.draw();
    let was = offset(&w);
    fail(&mut w, 0, offline(), Attempt::default());
    let (bar, list) = (w.at("cal-bar").unwrap(), w.at("cal-list").unwrap());
    assert!(bar.size.height >= px(40.) && bar.size.height <= px(56.), "{bar:?}");
    assert_eq!(bar.bottom(), list.top());
    assert_eq!(offset(&w), was);
    fail(&mut w, 0, None, Attempt::default());
    assert!(!w.has("cal-bar"));
    assert_eq!(offset(&w), was);
    // Chosen, but scrolled away since: the bar does not bring it back.
    w.keys("t down down down down down down down down down");
    w.view.update(w.vcx, |v, _| area(v).list.set_offset(point(px(0.), px(0.))));
    w.draw();
    fail(&mut w, 0, offline(), Attempt::default());
    assert_eq!(offset(&w), px(0.));
    fail(&mut w, 0, None, Attempt::default());
    // Chosen as the last one in sight: the bar would push it out.
    w.view.update(w.vcx, |v, _| area(v).list.set_offset(point(px(0.), px(0.))));
    w.keys("t down down down down");
    let p = w.page();
    let line = p.drawn.list.lines.iter().position(|l| l.item() == p.selected).unwrap();
    let row = |w: &mut Win| w.at(&format!("cal-line-{line}")).unwrap().bottom();
    assert!(row(&mut w) > w.at("cal-list").unwrap().bottom() - px(20.), "at the end of the list");
    fail(&mut w, 0, offline(), Attempt::default());
    assert!(row(&mut w) <= w.at("cal-list").unwrap().bottom() + px(0.5));
}

/// An error's reason can be read to its end, however long, and the footer says
/// how many calendars it is about.
#[gpui::test]
fn win_30_an_error_is_read_in_full_and_counted(cx: &mut TestAppContext) {
    let mut w = open(cx);
    fail(&mut w, 1, Some(CalendarError::ApiDisabled), Attempt::default());
    let (bar, detail) = (w.at("cal-bar").unwrap(), w.at("cal-bar-detail").unwrap());
    assert!(detail.size.height >= px(32.), "it goes on in a second line: {detail:?}");
    assert!(detail.top() > bar.top() && detail.bottom() < bar.bottom() && detail.right() < bar.right());
    assert_eq!(w.bar(), ("Couldn't read Deverge's calendar".into(), "The Google Calendar API is off in your Google Cloud project. Turn it on there, then try again. Showing events as of 9:58 am.".into()));
    assert_eq!(w.footer(), ("1 of 3 calendars not read · reminders 15 min before".into(), false));
    // Google asked to wait: when Fini tries again, and no button that would do nothing.
    let next = Some(dc::CALENDAR_NOW + 10 * MIN);
    fail(&mut w, 1, Some(CalendarError::Busy { retry_after_ms: None }), Attempt { next, ..Default::default() });
    assert_eq!(w.bar().1, "Google asked Fini to wait. Fini tries again at 10:15 am. Showing events as of 9:58 am.");
    assert!(!w.has("cal-retry"));
}

/// The time Fini names is the time it reads.
#[gpui::test]
fn win_30_after_googles_wait_fini_reads_when_it_said(cx: &mut TestAppContext) {
    let (mut w, cal) = looped(cx, true, vec![event("Review", LATER)]);
    *cal.failing.lock().unwrap() = Some(CalendarError::Busy { retry_after_ms: Some(20 * MIN as u64) });
    w.settle();
    calendar(&mut w);
    let next = live::status().iter().find_map(|s| s.attempt.next).expect("a time");
    assert_eq!(next, dc::CALENDAR_NOW + 20 * MIN);
    *cal.failing.lock().unwrap() = None;
    let calls = cal.calls.lock().unwrap().len();
    w.clock(next - 1);
    w.settle();
    assert_eq!(cal.calls.lock().unwrap().len(), calls);
    w.clock(next);
    w.settle();
    assert_eq!(w.listed(), ["Review"]);
}
