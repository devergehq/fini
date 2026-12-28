//! What a window's Calendar view shows and does (REQ-WIN-28 to REQ-WIN-31):
//! the day looked at, the event chosen, the accounts hidden. Drawing is in
//! `views/calendar`; the days come ready-made from [`super::live`].

use super::book::{self, Accounts, Block, Book, Entry, Line, Month, Shown, Week};
use super::answers::{self, Ask};
use super::live::{self, Attempt, Opened, State, Told, Wants};
use crate::areas::Area;
use crate::reader::invite;
use crate::state::mailbox::{Row, View};
use crate::views::main::model::{Pane, WindowModel};
use fini_core::ids::AccountId;
use fini_provider::calendar::{CalendarError, Response};
use gpui::{point, px, ScrollHandle};
use jiff::civil::Date;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::{Arc, Weak};

/// The frame's points for an hour of the grid.
pub const HOUR: f32 = 56.;
/// The same in the week's grid.
pub const WEEK_HOUR: f32 = 48.;
/// Above the day's first hour.
pub const GRID_TOP: f32 = 12.;
/// Above the list's first line.
pub const LIST_TOP: f32 = 8.;
/// The most that all-day events take from the grid below them.
const BANDS: f32 = 91.;
/// Under this the day grid is hidden (REQ-WIN-31).
pub const NARROW: f32 = 900.;

/// How the view shows the calendar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    #[default]
    Agenda,
    Week,
    Month,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Agenda, Mode::Week, Mode::Month];

    pub fn name(self) -> &'static str {
        match self {
            Mode::Agenda => "Agenda",
            Mode::Week => "Week",
            Mode::Month => "Month",
        }
    }
}

/// The event the person chose. It is found again in the next book.
#[derive(Clone, Debug, PartialEq)]
struct Pick {
    day: Date,
    uid: String,
    start_ms: i64,
}

/// Of one book, kept until the book, the minute or what is shown changes.
#[derive(Debug, Default)]
pub struct Drawn {
    /// Agenda's, or in the others the day looked at: a narrow window has it
    /// under the days.
    pub list: Shown,
    /// The day's grid.
    pub blocks: Vec<Block>,
    /// In Week, the days on screen.
    pub week: Week,
    pub month: Month,
    /// (entry, copy)
    pub asks: Vec<(usize, usize)>,
    /// Position in [`Book::entries`] of the next meeting.
    pub next: Option<usize>,
}

type Of = (Accounts, usize, i64, Mode, bool, usize);

/// Where the person came to Agenda from.
#[derive(Clone, Copy, Debug)]
struct Place {
    mode: Mode,
    day: Option<Date>,
    far: bool,
    month: Option<Date>,
}

#[derive(Default)]
pub struct CalendarArea {
    mode: Mode,
    back: Option<Place>,
    /// The first day of the month on screen, when the day looked at is one of
    /// another month in its weeks. Else it is that day's month.
    month: Option<Date>,
    /// The day whose card is open in Month.
    card: Cell<Option<Date>>,
    /// The menu of views in a narrow window.
    menu: Cell<bool>,
    narrow: Cell<bool>,
    /// So many events a day of the month had room for when it was last drawn.
    lines: Cell<usize>,
    /// The day looked at; `None` is today, whichever day that is.
    day: Option<Date>,
    /// It was none of Agenda's own days when it was chosen. Without this a day
    /// that has passed gives way to today.
    far: bool,
    pick: Option<Pick>,
    /// The chosen event's detail is in the grid's place.
    open: bool,
    /// The open event as it was in the days, for when they have it no more:
    /// Google may say that it moved or is gone.
    kept: Option<(Vec<book::Account>, Entry)>,
    wants: Wanted,
    pub detail: ScrollHandle,
    hidden: BTreeSet<AccountId>,
    /// The strip shows every invite.
    pub more: bool,
    pub list: ScrollHandle,
    pub grid: ScrollHandle,
    pub week: ScrollHandle,
    /// The room the list had when it was last drawn.
    room: Rc<Cell<f32>>,
    /// The day the grid was last scrolled for, and the week's first day.
    placed: Cell<Option<Date>>,
    placed_week: Cell<Option<Date>>,
    drawn: RefCell<Option<(Weak<Book>, Of, Rc<Drawn>)>>,
}

/// This window's place in [`live`].
struct Wanted(Rc<RefCell<Wants>>);

impl Default for Wanted {
    fn default() -> Wanted {
        Wanted(live::window())
    }
}

/// What the detail shows.
pub struct Detail {
    pub entry: Entry,
    /// What is missing, and why.
    pub note: Option<&'static str>,
    /// Google has the event no more: there is nothing to answer.
    pub gone: bool,
}

/// What one frame shows.
pub struct Page {
    pub book: Arc<Book>,
    pub now: i64,
    pub shown: Accounts,
    pub today: usize,
    pub day: usize,
    pub drawn: Rc<Drawn>,
    /// (day, item)
    pub selected: Option<(usize, usize)>,
    /// The chosen event is open.
    pub open: bool,
    pub detail: Option<Detail>,
    pub mode: Mode,
    /// Back leads there.
    pub back: Option<Mode>,
    /// `day` is not one of Agenda's own.
    pub far: bool,
    /// The first day of the month on screen.
    pub month: Option<usize>,
    /// The day whose card is open.
    pub card: Option<usize>,
    /// The day grid is hidden, and Week and Month are dots above a list.
    pub narrow: bool,
    /// The days on screen in Week and Month.
    pub week: std::ops::Range<usize>,
    pub panel: Option<Panel>,
}

impl Page {
    pub fn entry(&self, (day, item): (usize, usize)) -> &Entry {
        &self.book.entries[self.book.days[day].items[item].entry]
    }

    /// Nothing but the state is there to see: it has the pane. Else it is a bar
    /// above the list.
    pub fn alone(&self) -> bool {
        let none = match self.mode {
            Mode::Agenda => !self.drawn.list.lines.iter().any(|l| l.item().is_some()),
            // An empty week is drawn as one, unless nothing was read yet.
            Mode::Week | Mode::Month => self.unread() && self.order().is_empty(),
        };
        // An open event stays, also one that has left the days.
        self.panel.is_some() && none && !self.open
    }

    /// The events on screen in Week and Month, each once, by the arrow keys.
    pub fn order(&self) -> &[(usize, usize)] {
        if self.mode == Mode::Month { &self.drawn.month.order } else { &self.drawn.week.order }
    }

    /// The days of the month on screen, without those of others in its weeks.
    pub fn month_days(&self) -> std::ops::Range<usize> {
        self.month.map_or(0..0, |m| m..(self.month_end(m) + 1).min(self.book.days.len()))
    }

    /// How many events are on `days`, each counted once.
    pub fn count(&self, days: &std::ops::Range<usize>) -> usize {
        let on = self.book.days[days.clone()].iter().flat_map(|d| &d.items).filter(|i| self.book.is_shown(i, self.shown));
        on.map(|i| i.entry).collect::<BTreeSet<_>>().len()
    }

    /// The last day of the month that `first` begins.
    fn month_end(&self, first: usize) -> usize {
        first + self.book.days[first].date.days_in_month() as usize - 1
    }

    /// Nothing has been read yet: Fini cannot say that there are no events.
    pub fn unread(&self) -> bool {
        matches!(self.panel, Some(Panel::Loading { .. } | Panel::Offline { as_of: None, .. } | Panel::Failed { as_of: None, .. } | Panel::Connect { .. }))
    }

    /// The first and the last day that can be looked at from here.
    fn reach(&self) -> (usize, usize) {
        let days = &self.book.days;
        match self.far || self.mode != Mode::Agenda {
            true => (days.iter().position(|d| !d.outside).unwrap_or(0), days.iter().rposition(|d| !d.outside).unwrap_or(0)),
            false => (self.today, (self.today + book::DAYS - 1).min(days.len() - 1)),
        }
    }

    /// Whether `‹` (-1) or `›` (1) leads anywhere.
    pub fn leads(&self, by: isize) -> bool {
        let (first, last) = self.reach();
        match (self.mode, by < 0) {
            (Mode::Agenda, true) => self.day > first,
            (Mode::Agenda, false) => self.day < last,
            (Mode::Week, true) => self.week.start > first,
            (Mode::Week, false) => self.week.end <= last,
            (Mode::Month, true) => self.month.is_some_and(|m| m > first),
            (Mode::Month, false) => self.month.is_some_and(|m| self.month_end(m) < last),
        }
    }
}

/// The States frame's panels (REQ-WIN-30).
#[derive(Clone, Debug, PartialEq)]
pub enum Panel {
    Empty { names: Vec<String> },
    Loading { name: String, fetched: usize, others: bool },
    /// `waiting`: answers not sent yet.
    Offline { as_of: Option<i64>, waiting: usize, attempt: Attempt },
    /// Google answered, but not with events.
    Failed { name: String, why: String, as_of: Option<i64>, attempt: Attempt },
    Connect { account: AccountId, name: String, connected: Vec<String> },
}

/// `Personal, Deverge and Client`
pub fn names(all: &[String], last: &str) -> String {
    match all {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., end] => format!("{} {last} {end}", first.join(", ")),
    }
}

/// The accounts' states as one panel: what is wrong first, then what is on its
/// way, then what could be connected.
fn panel(states: &[live::Status]) -> Option<Panel> {
    let shown = |s: &live::Status| matches!(s.state, State::Shown { .. });
    let read = |s: &live::Status| match s.state {
        State::Shown { as_of, .. } => Some(as_of),
        _ => None,
    };
    let off: Vec<_> = states.iter().filter(|s| matches!(s.failed(), Some(CalendarError::Offline(_)))).collect();
    if !off.is_empty() {
        let attempt = Attempt { trying: off.iter().any(|s| s.attempt.trying), tried: off.iter().filter_map(|s| s.attempt.tried).max(), next: None };
        return Some(Panel::Offline { as_of: off.iter().filter_map(|s| read(s)).min(), waiting: answers::count(|a| states.iter().any(|s| s.account.id == *a)), attempt });
    }
    if let Some((s, e)) = states.iter().find_map(|s| Some((s, s.failed()?))) {
        return Some(Panel::Failed { name: s.account.name.clone(), why: invite::trouble(e), as_of: read(s), attempt: s.attempt });
    }
    let loading = states.iter().find_map(|s| match s.state {
        State::Loading { fetched } => Some(Panel::Loading { name: s.account.name.clone(), fetched, others: states.iter().any(shown) }),
        _ => None,
    });
    loading.or_else(|| {
        let s = states.iter().find(|s| s.state == State::NotConnected)?;
        Some(Panel::Connect { account: s.account.id.clone(), name: s.account.name.clone(), connected: states.iter().filter(|s| shown(s)).map(|s| s.account.name.clone()).collect() })
    })
}

impl CalendarArea {
    fn is_shown(&self, w: &WindowModel, a: &AccountId) -> bool {
        (w.filter.is_empty() || w.filter.contains(a)) && !self.hidden.contains(a)
    }

    pub fn is_hidden(&self, a: &AccountId) -> bool {
        self.hidden.contains(a)
    }

    /// A click on an account's chip.
    pub fn toggle(&mut self, a: &AccountId) {
        if !self.hidden.remove(a) {
            self.hidden.insert(a.clone());
        }
    }

    /// What there is to see. `None` until the first days are made.
    pub fn page(&self, w: &WindowModel) -> Option<Page> {
        let near = live::book();
        if near.days.is_empty() {
            return None;
        }
        let now = w.shared.borrow().clock_ms();
        // The day one of Agenda's own again when time has made it that.
        let known = |d| near.days.iter().any(|x| x.date == d && !x.is_unread(Accounts::ALL));
        let far = self.day.is_some_and(|d| self.far && !known(d));
        let b = if far || self.mode != Mode::Agenda { live::wide().filter(|b| !b.days.is_empty())? } else { near };
        let shown = Accounts::of(b.accounts.iter().enumerate().filter(|(_, a)| self.is_shown(w, &a.id)).map(|(n, _)| n));
        let today = b.day_of(now).unwrap_or(0);
        let own = |d: &usize| far || self.mode != Mode::Agenda || *d >= today;
        let day = self.day.and_then(|d| b.days.iter().position(|x| x.date == d)).filter(own).unwrap_or(today);
        let at = |d: Date| b.days.iter().position(|x| x.date == d && !x.outside);
        let kept = self.month.and_then(at).filter(|m| book::weeks_of_month(&b, *m).contains(&day));
        let month = (self.mode == Mode::Month).then(|| kept.or_else(|| at(b.days[day].date.first_of_month())).unwrap_or(day));
        let week = match self.mode {
            Mode::Agenda => 0..0,
            Mode::Month => book::weeks_of_month(&b, month.unwrap_or(day)),
            // The book begins with a week's first day.
            Mode::Week => day / 7 * 7..(day / 7 * 7 + 7).min(b.days.len()),
        };
        let of: Of = (shown, day, now.div_euclid(60_000), self.mode, far, week.start);
        let kept = self.drawn.borrow().as_ref().filter(|(k, o, _)| *o == of && std::ptr::eq(k.as_ptr(), Arc::as_ptr(&b))).map(|(.., d)| d.clone());
        let drawn = kept.unwrap_or_else(|| {
            let next = b.next(now, shown).and_then(|e| b.entries.iter().position(|x| std::ptr::eq(x, e)));
            let own = today..(today + book::DAYS).min(b.days.len());
            let extra = Some(day).filter(|d| !own.contains(d));
            let (before, after) = (extra.filter(|d| *d < today), extra.filter(|d| *d > today));
            let days = before.into_iter().chain(own).chain(after);
            let mut d = Drawn { asks: b.asks(now, shown), next, ..Drawn::default() };
            match self.mode {
                Mode::Agenda => (d.list, d.blocks) = (Shown::with(&b, days, extra, shown, now), book::grid(&b, day, shown)),
                Mode::Week => d.week = Week::new(&b, week.clone(), shown),
                Mode::Month => d.month = Month::new(&b, week.clone(), shown),
            }
            if self.mode != Mode::Agenda {
                d.list = Shown::with(&b, [day], Some(day), shown, now);
            }
            let d = Rc::new(d);
            *self.drawn.borrow_mut() = Some((Arc::downgrade(&b), of, d.clone()));
            d
        });
        let back = self.back.map(|b| b.mode).filter(|_| self.mode == Mode::Agenda);
        let narrow = self.narrow.get();
        let card = self.card.get().and_then(at).filter(|d| self.mode == Mode::Month && !narrow && week.contains(d));
        let mut page = Page { now, shown, today, day, drawn, selected: None, open: false, detail: None, mode: self.mode, back, far, month, card, narrow, week, panel: None, book: b };
        let picked = self.picked(&page).filter(|(d, _)| page.mode == Mode::Agenda || page.week.contains(d));
        page.detail = if self.open { self.opened(&page, picked) } else { None };
        // One that was cancelled or hidden meanwhile closes.
        page.open = page.detail.is_some();
        page.selected = picked.or_else(|| by_itself(&page).filter(|_| !page.open));
        let states: Vec<_> = live::status().into_iter().filter(|s| self.is_shown(w, &s.account.id)).collect();
        page.panel = panel(&states).or_else(|| {
            let none = page.mode == Mode::Agenda && !page.open && !page.drawn.list.lines.iter().any(|l| l.item().is_some());
            none.then(|| Panel::Empty { names: states.into_iter().map(|s| s.account.name).collect() })
        });
        Some(page)
    }

    /// The open event: as the days have it, or for one of a month as Google
    /// says it is now.
    fn opened(&self, p: &Page, picked: Option<(usize, usize)>) -> Option<Detail> {
        let found = picked.map(|at| p.entry(at));
        let wants = self.wants.0.borrow();
        let plain = |entry: &Entry, note, gone| Some(Detail { entry: entry.clone(), note, gone });
        let Some(o) = &wants.event else { return plain(found?, None, false) };
        // The accounts are known by their places: with others it closes.
        let entry = found.or_else(|| self.kept.as_ref().filter(|(a, _)| *a == p.book.accounts).map(|(_, e)| e))?;
        let copy = entry.copies.iter().position(|c| p.book.accounts[c.account].id == o.account && *c.calendar == *o.calendar && c.event().id == o.id);
        let Some(copy) = copy else { return plain(found?, None, false) };
        // It has come into Agenda's days since, with all there is.
        if !entry.copies[copy].brief {
            return plain(entry, None, false);
        }
        match &o.told {
            // The days have the newest answer: one given a moment ago too.
            Some(Told::Is(e)) => Some(Detail { entry: entry.told(copy, (**e).clone(), found.and_then(|e| e.copies[copy].answer()), &p.book.zone), note: None, gone: false }),
            Some(Told::Gone) => plain(entry, Some("This event is no longer in Google Calendar."), true),
            Some(Told::Failed(CalendarError::Offline(_))) => plain(entry, Some("The guests, the description and the meeting link need a connection."), false),
            Some(Told::Failed(_)) => plain(entry, Some("Fini couldn't read the rest of this event, and tries again."), false),
            None => plain(entry, Some("Reading the rest of this event…"), false),
        }
    }

    /// The panel while there are no days yet.
    pub fn first(&self, w: &WindowModel) -> Option<Panel> {
        let states: Vec<_> = live::status().into_iter().filter(|s| self.is_shown(w, &s.account.id)).collect();
        panel(&states)
    }

    /// The event the person chose, not one that is only marked.
    pub fn picked(&self, p: &Page) -> Option<(usize, usize)> {
        let k = self.pick.as_ref()?;
        let day = p.book.days.iter().position(|d| d.date == k.day)?;
        let same = |i: &book::Item| {
            let e = &p.book.entries[i.entry];
            e.start_ms == k.start_ms && e.copies.iter().any(|c| uid(c.event()) == k.uid)
        };
        let item = p.book.days[day].items.iter().position(|i| p.book.is_shown(i, p.shown) && same(i))?;
        Some((day, item))
    }

    /// Choose an event, by a click or an arrow key.
    pub fn choose(&mut self, w: &WindowModel, at: (usize, usize)) {
        let Some(p) = self.page(w) else { return };
        let Some(i) = p.book.days.get(at.0).and_then(|d| d.items.get(at.1)) else { return };
        let (e, day) = (&p.book.entries[i.entry], p.book.days[at.0].date);
        // Also a day of the next month, in this one's last week.
        self.month = p.month.map(|m| p.book.days[m].date);
        if p.mode == Mode::Month && p.card != Some(at.0) {
            self.card.set((!p.narrow && self.is_behind(&p, at)).then_some(day));
        }
        self.pick = Some(Pick { day, uid: uid(e.copy(p.shown).event()).into(), start_ms: e.start_ms });
        self.look_at(&p, at.0);
        // Agenda's own days do not have it.
        self.far |= e.copy(p.shown).brief;
        self.bring_into_sight(w, at.0 != p.day);
    }

    /// Whether an event of the month stands behind "+ N more".
    fn is_behind(&self, p: &Page, at: (usize, usize)) -> bool {
        let Some(items) = at.0.checked_sub(p.week.start).and_then(|n| p.drawn.month.cells.get(n)) else { return false };
        // 0: not drawn yet.
        self.lines.get() > 0 && !book::in_cell(items, self.lines.get()).0.contains(&at.1)
    }

    /// Open an event: a click on it, or Return. From Week and Month it opens in Agenda.
    pub fn open(&mut self, w: &WindowModel, at: (usize, usize)) {
        self.shut();
        // Chosen where it was clicked: Agenda has other days, so there its
        // place is another.
        self.choose(w, at);
        if self.leave_for_agenda() {
            self.bring_into_sight(w, true);
        }
        let Some(p) = self.page(w) else { return };
        let Some(e) = self.picked(&p).map(|at| p.entry(at)) else { return };
        let c = e.copy(p.shown);
        self.wants.0.borrow_mut().event = c.brief.then(|| Opened::new(p.book.accounts[c.account].id.clone(), &c.calendar, &c.event().id));
        self.kept = c.brief.then(|| (p.book.accounts.clone(), e.clone()));
        self.open = true;
        self.detail.set_offset(point(px(0.), px(0.)));
        if let Some(e) = self.page(w).and_then(|p| Some((p.detail?.entry, p.book))) {
            let (e, b) = e;
            super::detail::look(e.copies.iter().map(|c| (b.accounts[c.account].id.clone(), uid(c.event()).to_string())));
        }
    }

    /// Back to the day's grid, or the list in a narrow window.
    pub fn close(&mut self) -> bool {
        let was = self.open;
        self.shut();
        was
    }

    /// Back from an open event. In a narrow window it had the whole pane: what
    /// was there before it comes again, also a week or month.
    pub fn leave(&mut self) -> bool {
        let was = self.close();
        if was && self.narrow.get() {
            self.back();
        }
        was
    }

    /// What Google said of the open event is held no longer.
    fn shut(&mut self) {
        self.kept = None;
        self.open = false;
        self.wants.0.borrow_mut().event = None;
    }

    /// Something of Week or Month opens in Agenda, and Back returns.
    fn leave_for_agenda(&mut self) -> bool {
        if self.mode == Mode::Agenda {
            return false;
        }
        self.back = Some(Place { mode: self.mode, day: self.day, far: self.far, month: self.month });
        self.card.set(None);
        self.mode = Mode::Agenda;
        true
    }

    /// A click on the switch: the same day in the other view.
    pub fn turn(&mut self, w: &WindowModel, to: Mode) {
        let day = self.page(w).map(|p| p.book.days[p.day].date);
        self.shut();
        (self.back, self.month) = (None, None);
        self.card.set(None);
        self.menu.set(false);
        self.mode = to;
        self.placed_week.set(None);
        if let (Mode::Agenda, Some(day)) = (to, day) {
            self.show_day(w, day);
        }
    }

    /// Back to the week or month the person came from.
    pub fn back(&mut self) -> bool {
        let Some(b) = self.back.take() else { return false };
        self.shut();
        (self.mode, self.day, self.far, self.month) = (b.mode, b.day, b.far, b.month);
        true
    }

    /// A day's heading in Week, or its number in Month, was clicked.
    pub fn open_day(&mut self, w: &WindowModel, day: usize) {
        let Some(date) = self.page(w).and_then(|p| Some(p.book.days.get(day)?.date)) else { return };
        self.leave_for_agenda();
        self.show_day(w, date);
    }

    /// A click on a day in a narrow window: its events are listed below.
    pub fn list_day(&mut self, w: &WindowModel, day: usize) {
        let Some(p) = self.page(w).filter(|p| p.week.contains(&day) && !p.book.days[day].outside) else { return };
        self.month = p.month.map(|m| p.book.days[m].date);
        self.pick = None;
        self.look_at(&p, day);
        self.list.set_offset(point(px(0.), px(0.)));
    }

    /// "+ N more" in a day of the month was clicked.
    pub fn open_card(&mut self, w: &WindowModel, day: usize) {
        self.card.set(self.page(w).and_then(|p| Some(p.book.days.get(day)?.date)));
    }

    pub fn close_card(&mut self) -> bool {
        self.card.take().is_some()
    }

    /// Whether the window is under [`NARROW`]. Only then there is the menu of
    /// views, and only else a day's card: the one that is no longer drawn is
    /// closed, for Escape and for the day the width returns.
    pub fn set_narrow(&self, narrow: bool) {
        self.narrow.set(narrow);
        if narrow {
            self.card.set(None);
        } else {
            self.menu.set(false);
        }
    }

    pub fn menu_is_open(&self) -> bool {
        self.menu.get()
    }

    pub fn set_menu(&mut self, open: bool) {
        self.menu.set(open);
    }

    /// So many events a day of the month has room for.
    pub fn set_lines(&self, lines: usize) {
        self.lines.set(lines);
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Tell the loop what this window has on screen.
    fn want(&mut self, w: &WindowModel) {
        let open = w.view == View::Calendar;
        if !open {
            self.card.set(None);
            self.menu.set(false);
        }
        let page = if open { self.page(w) } else { None };
        let mut months: Vec<Date> = vec![];
        if let Some(p) = &page {
            let days = if p.mode != Mode::Agenda { p.week.clone() } else if p.far { p.day..p.day + 1 } else { 0..0 };
            // Agenda's own days are read anyway.
            for d in days.filter(|d| !(p.today..p.today + book::DAYS).contains(d) && !p.book.days[*d].outside) {
                let first = p.book.days[d].date.first_of_month();
                if !months.contains(&first) {
                    months.push(first);
                }
            }
        }
        let left = {
            let mut wants = self.wants.0.borrow_mut();
            (wants.open, wants.months) = (open, months);
            wants.event.is_some() && (!open || page.is_some_and(|p| !p.open))
        };
        if left {
            self.shut();
        }
    }

    /// `Y`, `M` or `N`: answers the selected invite when it has no answer yet,
    /// for its date only. Changing an answer takes a click (D204).
    fn key(&mut self, w: &WindowModel, to: Response) {
        let Some(p) = self.page(w) else { return };
        let Some(e) = p.selected.map(|at| p.entry(at)) else { return };
        let free = |c: &&book::Copy| {
            let s = answers::stand(&p.book.accounts[c.account].id, c.event());
            c.answer() == Some(Response::NeedsAction) && !s.busy && s.waits.is_none()
        };
        let copy = e.copies.iter().filter(|c| p.shown.has(c.account)).find(free);
        let ask = copy.filter(|_| e.end_ms > p.now).and_then(|c| Ask::new(&p.book.accounts[c.account].id, e, c, false, to));
        if let Some(a) = ask {
            answers::give(a, p.now);
        }
    }

    /// An event of the sidebar's row was clicked: position in the book's entries.
    pub fn show(&mut self, w: &WindowModel, entry: usize) {
        // It is Agenda's: also when a week is on screen.
        self.shut();
        (self.mode, self.back, self.day, self.far) = (Mode::Agenda, None, None, false);
        self.card.set(None);
        let Some(p) = self.page(w) else { return };
        let at = p.book.days.iter().enumerate().find_map(|(d, x)| x.items.iter().position(|i| i.entry == entry).map(|i| (d, i)));
        if let Some(at) = at {
            self.choose(w, at);
        }
    }

    fn look_at(&mut self, p: &Page, day: usize) {
        self.day = (day != p.today).then(|| p.book.days[day].date);
        self.far = !(p.today..p.today + book::DAYS).contains(&day);
    }

    /// The previous or the next day, week or month.
    fn turn_page(&mut self, w: &WindowModel, by: isize) {
        let Some(p) = self.page(w).filter(|p| p.leads(by)) else { return };
        if p.mode == Mode::Agenda {
            return self.go(w, |p| p.day.saturating_add_signed(by));
        }
        let (first, last) = p.reach();
        if let Some(m) = p.month {
            // One day before the month, or after it.
            let into = if by < 0 { m.saturating_sub(1) } else { p.month_end(m) + 1 };
            let date = p.book.days[into.clamp(first, last)].date.first_of_month();
            let to = p.book.days.iter().position(|d| d.date == date).unwrap_or(first);
            // This month is looked at as today is.
            let day = if (to..=p.month_end(to)).contains(&p.today) { p.today } else { to };
            (self.pick, self.month) = (None, None);
            self.card.set(None);
            return self.look_at(&p, day);
        }
        let start = p.week.start.saturating_add_signed(by * 7);
        // This week is looked at as today is.
        let day = if (start..start + 7).contains(&p.today) { p.today } else { start.clamp(first, last) };
        self.pick = None;
        self.look_at(&p, day);
    }

    /// Go to a day, with none of its events chosen.
    fn go(&mut self, w: &WindowModel, to: impl Fn(&Page) -> usize) {
        let Some(p) = self.page(w) else { return };
        let (first, last) = p.reach();
        let day = to(&p).clamp(first, last);
        self.show_day(w, p.book.days[day].date);
    }

    /// The same by its date, whichever days the page has.
    fn show_day(&mut self, w: &WindowModel, date: Date) {
        (self.pick, self.month) = (None, None);
        self.card.set(None);
        self.shut();
        let near = live::book();
        let today = book::date(w.shared.borrow().clock_ms(), &near.zone);
        self.day = (date != today).then_some(date);
        self.far = !(0..book::DAYS as i32).contains(&(date - today).get_days());
        let Some(p) = self.page(w).filter(|p| p.mode == Mode::Agenda) else { return };
        let day = p.book.days.iter().position(|d| d.date == date).unwrap_or(p.today);
        let list = &p.drawn.list;
        // A day without events has no line: the next one that has some.
        let line = list.lines.iter().position(|l| matches!(l, Line::Day(d) if *d >= day));
        let top = match line {
            Some(0) | None if day == p.today => 0.,
            Some(n) => list.tops[n],
            None => LIST_TOP + list.height,
        };
        self.list.set_offset(point(px(0.), px(-top)));
    }

    /// What the list needs once its new room is known, before it is drawn in
    /// it. The bar of a state takes room above the list, and a window gets
    /// smaller: the scroll position stays, unless the chosen event was in
    /// sight and would not be.
    pub fn fit(&self, p: &Page) -> impl FnOnce(f32) + 'static {
        let (s, was) = (self.list.clone(), self.room.clone());
        let at = p.selected.and_then(|at| row(&p.drawn.list, at));
        move |room| {
            let was = was.replace(room);
            let top = -f32::from(s.offset().y);
            if let Some((from, to)) = at.filter(|(_, to)| *to <= top + was + 0.5 && *to > top + room) {
                s.set_offset(point(px(0.), px(-(to - room).min(from))));
            }
        }
    }

    fn step(&mut self, w: &WindowModel, by: isize) {
        let Some(p) = self.page(w) else { return };
        let all: Vec<_> = match p.mode {
            Mode::Agenda => p.drawn.list.lines.iter().filter_map(|l| l.item()).collect(),
            Mode::Week | Mode::Month => p.order().to_vec(),
        };
        let to = match p.selected.and_then(|s| all.iter().position(|a| *a == s)) {
            Some(n) => n.saturating_add_signed(by).min(all.len() - 1),
            // From a day without events: the nearest event that way.
            None if by > 0 => all.iter().position(|a| a.0 >= p.day).unwrap_or(all.len().saturating_sub(1)),
            None => all.iter().rposition(|a| a.0 <= p.day).unwrap_or(0),
        };
        if let Some(at) = all.get(to) {
            self.choose(w, *at);
        }
    }

    /// Scroll the list and the grid just as far as the chosen event needs.
    fn bring_into_sight(&self, w: &WindowModel, new_day: bool) {
        let Some(p) = self.page(w) else { return };
        let Some(at) = p.selected else { return };
        if p.mode == Mode::Month && !p.narrow {
            return;
        }
        if p.mode == Mode::Week && !p.narrow {
            self.place_week(&p);
            let (d, i) = (&p.book.days[at.0], &p.book.days[at.0].items[at.1]);
            if !p.book.entries[i.entry].band {
                let (y, high) = book::in_week(d, i, &p.book.zone, WEEK_HOUR);
                reveal(&self.week, 0., y, GRID_TOP + y + high);
            }
            return;
        }
        let list = &p.drawn.list;
        if let Some((from, to)) = row(list, at) {
            reveal(&self.list, 0., from, to);
        }
        if p.mode != Mode::Agenda {
            return;
        }
        self.place(&p);
        let (d, i) = (&p.book.days[at.0], &p.book.days[at.0].items[at.1]);
        if !p.book.entries[i.entry].band {
            let y = |ms| GRID_TOP + book::offset(d, ms, HOUR);
            // Another day may have more all-day events than the one drawn last.
            reveal(&self.grid, if new_day { BANDS } else { 0. }, y(i.start_ms) - GRID_TOP, y(i.end_ms.max(i.start_ms + book::SHORTEST)));
        }
    }

    /// A day's grid opens at 8 am, or where its first event is in sight, and
    /// where the time is when that is late in the day.
    pub fn place(&self, p: &Page) {
        let d = &p.book.days[p.day];
        if self.placed.replace(Some(d.date)) == Some(d.date) {
            return;
        }
        let first = p.drawn.blocks.first().map(|b| book::offset(d, d.items[b.item].start_ms, 1.).floor());
        let mut hour = first.map_or(8., |f| f.min((f - 5.).max(8.)));
        if p.day == p.today {
            hour = hour.max(book::offset(d, p.now, 1.).floor() - 8.);
        }
        self.grid.set_offset(point(px(0.), px(-hour * HOUR)));
    }

    /// The same for a week: from 8 am, or its earliest event, and in this week
    /// where the time is when that is late.
    pub fn place_week(&self, p: &Page) {
        let monday = p.book.days[p.week.start].date;
        if self.placed_week.replace(Some(monday)) == Some(monday) {
            return;
        }
        let firsts = p.week.clone().zip(&p.drawn.week.blocks).filter_map(|(d, all)| {
            let d = &p.book.days[d];
            all.first().map(|b| book::by_clock(d, d.items[b.item].start_ms, &p.book.zone, 1.).floor())
        });
        let mut hour = firsts.fold(8f32, f32::min);
        if p.week.contains(&p.today) {
            hour = hour.max(book::by_clock(&p.book.days[p.today], p.now, &p.book.zone, 1.).floor() - 8.);
        }
        self.week.set_offset(point(px(0.), px(-hour * WEEK_HOUR)));
    }

    /// "+ N more" was clicked.
    pub fn show_all(&mut self) {
        self.more = true;
    }
}

fn uid(e: &fini_provider::calendar::Event) -> &str {
    if e.ical_uid.is_empty() { &e.id } else { &e.ical_uid }
}

/// Where the list draws an event, with its day's name above a day's first.
fn row(list: &Shown, at: (usize, usize)) -> Option<(f32, f32)> {
    let n = list.lines.iter().position(|l| l.item() == Some(at))?;
    let above = if n > 0 && matches!(list.lines[n - 1], Line::Day(_)) { list.lines[n - 1].height() } else { 0. };
    let top = LIST_TOP + list.tops[n];
    Some((top - above, top + list.lines[n].height()))
}

/// Scroll so that `from` to `to` is in sight, in what was drawn last `less` the
/// points that may be gone.
fn reveal(s: &ScrollHandle, less: f32, from: f32, to: f32) {
    let (at, seen) = (-f32::from(s.offset().y), f32::from(s.bounds().size.height));
    // Not drawn yet.
    let seen = if seen > 0. { (seen - less).max(0.) } else { 500. };
    let to = if from < at { from } else if to > at + seen { (to - seen).min(from) } else { return };
    s.set_offset(point(px(0.), px(-to.max(0.))));
}

/// The event marked while none is chosen: today the one that is on or comes
/// next, on another day its first.
fn by_itself(p: &Page) -> Option<(usize, usize)> {
    if p.mode != Mode::Agenda && !p.narrow {
        let item = |at: &&(usize, usize)| &p.book.days[at.0].items[at.1];
        let timed = |at: &&(usize, usize)| !p.entry(**at).band;
        let all = p.order();
        // Not one of the month before, in this one's first week.
        let from = p.month.unwrap_or(0);
        let ahead = all.iter().filter(timed).find(|at| p.week.contains(&p.today) && item(at).end_ms > p.now);
        return ahead.or_else(|| all.iter().filter(timed).find(|at| at.0 >= from)).or_else(|| all.iter().find(|at| at.0 >= from)).or(all.first()).copied();
    }
    let d = &p.book.days[p.day];
    let mut all = d.items.iter().enumerate().filter(|(_, i)| p.book.is_shown(i, p.shown));
    let timed = |i: &book::Item| !p.book.entries[i.entry].band;
    let at = match p.day == p.today {
        true => all.find(|(_, i)| timed(i) && i.end_ms > p.now),
        false => all.clone().find(|(_, i)| timed(i)).or_else(|| all.next()),
    };
    at.map(|(n, _)| (p.day, n))
}

impl Area for CalendarArea {
    fn name(&self) -> &'static str {
        "calendar"
    }

    /// No mail: nothing is focused, and no mail command finds anything to do.
    /// Said here, so that no frame looks through the mailbox for it.
    fn rows(&self, view: &View, _w: &WindowModel) -> Option<Vec<Row>> {
        (*view == View::Calendar).then(Vec::new)
    }

    fn run(&mut self, w: &mut WindowModel, cmd: &str, _arg: Option<&str>) -> bool {
        if w.view != View::Calendar || !matches!(w.focus, Pane::List) {
            return false;
        }
        match cmd {
            "fini.next" => self.step(w, 1),
            "fini.previous" => self.step(w, -1),
            "fini.calendar.open" => {
                if let Some(at) = self.page(w).and_then(|p| p.selected) {
                    self.open(w, at);
                }
            }
            "fini.back" => return self.menu.take() || self.close_card() || self.leave() || self.back(),
            "fini.calendar.yes" => self.key(w, Response::Accepted),
            "fini.calendar.maybe" => self.key(w, Response::Tentative),
            "fini.calendar.no" => self.key(w, Response::Declined),
            "fini.calendar.today" => {
                // Also when the day was today: back to where it opens.
                self.placed.set(None);
                self.placed_week.set(None);
                self.go(w, |p| p.today)
            }
            "fini.calendar.previous_day" => self.turn_page(w, -1),
            "fini.calendar.next_day" => self.turn_page(w, 1),
            _ => return false,
        }
        true
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

/// Before each frame: the loop learns what is on screen, and a view whose
/// section left the sidebar leaves too.
pub fn settle(w: &mut WindowModel) {
    crate::areas::with_area(w, |a: &mut CalendarArea, w| a.want(w));
    if w.view != View::Calendar || live::offered(&w.shared.borrow().settings) {
        return;
    }
    w.go(View::Inbox);
    w.back.retain(|v| *v != View::Calendar);
}
