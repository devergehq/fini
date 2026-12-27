//! What a window's Calendar view shows and does (REQ-WIN-28 to REQ-WIN-31):
//! the day looked at, the event chosen, the accounts hidden. Drawing is in
//! `views/calendar`; the days come ready-made from [`super::live`].

use super::book::{self, Accounts, Block, Book, Entry, Line, Shown, DAYS, WEEK};
use super::answers::{self, Ask};
use super::live::{self, Attempt, State};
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
/// Above the day's first hour.
pub const GRID_TOP: f32 = 12.;
/// Above the list's first line.
pub const LIST_TOP: f32 = 8.;
/// The most that all-day events take from the grid below them.
const BANDS: f32 = 91.;
/// Under this the day grid is hidden (REQ-WIN-31).
pub const NARROW: f32 = 900.;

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
    pub list: Shown,
    /// The day's grid.
    pub blocks: Vec<Block>,
    /// (entry, copy)
    pub asks: Vec<(usize, usize)>,
    /// Position in [`Book::entries`] of the next meeting.
    pub next: Option<usize>,
}

type Of = (Accounts, usize, usize, i64);

#[derive(Default)]
pub struct CalendarArea {
    /// The day looked at; `None` is today, whichever day that is.
    day: Option<Date>,
    pick: Option<Pick>,
    /// The chosen event's detail is in the grid's place.
    open: bool,
    pub detail: ScrollHandle,
    hidden: BTreeSet<AccountId>,
    /// All 30 days in the list, not just the next 7.
    month: bool,
    /// The strip shows every invite.
    pub more: bool,
    pub list: ScrollHandle,
    pub grid: ScrollHandle,
    /// The room the list had when it was last drawn.
    room: Rc<Cell<f32>>,
    /// The day the grid was last scrolled for.
    placed: Cell<Option<Date>>,
    drawn: RefCell<Option<(Weak<Book>, Of, Rc<Drawn>)>>,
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
    /// `selected` is open.
    pub open: bool,
    pub panel: Option<Panel>,
    pub month: bool,
}

impl Page {
    pub fn entry(&self, (day, item): (usize, usize)) -> &Entry {
        &self.book.entries[self.book.days[day].items[item].entry]
    }

    /// Nothing but the state is there to see: it has the pane. Else it is a bar
    /// above the list.
    pub fn alone(&self) -> bool {
        self.panel.is_some() && !self.drawn.list.lines.iter().any(|l| l.item().is_some())
    }
}

/// The States frame's panels (REQ-WIN-30).
#[derive(Clone, Debug, PartialEq)]
pub enum Panel {
    Empty { names: Vec<String>, month: bool },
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
        let b = live::book();
        if b.days.is_empty() {
            return None;
        }
        let now = w.shared.borrow().clock_ms();
        let shown = Accounts::of(b.accounts.iter().enumerate().filter(|(_, a)| self.is_shown(w, &a.id)).map(|(n, _)| n));
        let today = b.day_of(now).unwrap_or(0);
        let day = self.day.and_then(|d| b.days.iter().position(|x| x.date == d)).filter(|d| *d >= today).unwrap_or(today);
        let end = if self.month { DAYS } else { (today + WEEK).min(DAYS) };
        let of: Of = (shown, day, end, now.div_euclid(60_000));
        let kept = self.drawn.borrow().as_ref().filter(|(k, o, _)| *o == of && std::ptr::eq(k.as_ptr(), Arc::as_ptr(&b))).map(|(.., d)| d.clone());
        let drawn = kept.unwrap_or_else(|| {
            let next = b.next(now, shown).and_then(|e| b.entries.iter().position(|x| std::ptr::eq(x, e)));
            let d = Rc::new(Drawn { list: Shown::new(&b, today..end, shown, now), blocks: book::grid(&b, day, shown), asks: b.asks(now, shown), next });
            *self.drawn.borrow_mut() = Some((Arc::downgrade(&b), of, d.clone()));
            d
        });
        let mut page = Page { now, shown, today, day, drawn, selected: None, open: false, panel: None, month: self.month, book: b };
        let picked = self.picked(&page);
        // One that was cancelled or hidden meanwhile closes.
        page.open = self.open && picked.is_some();
        page.selected = picked.or_else(|| by_itself(&page));
        let states: Vec<_> = live::status().into_iter().filter(|s| self.is_shown(w, &s.account.id)).collect();
        page.panel = panel(&states).or_else(|| {
            let none = !page.drawn.list.lines.iter().any(|l| l.item().is_some());
            none.then(|| Panel::Empty { names: states.into_iter().map(|s| s.account.name).collect(), month: self.month })
        });
        Some(page)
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
        self.pick = Some(Pick { day, uid: uid(e.copy(p.shown).event()).into(), start_ms: e.start_ms });
        self.look_at(&p, at.0);
        self.bring_into_sight(w, at.0 != p.day);
    }

    /// Open an event: a click on it, or Return.
    pub fn open(&mut self, w: &WindowModel, at: (usize, usize)) {
        self.choose(w, at);
        self.open = self.pick.is_some();
        self.detail.set_offset(point(px(0.), px(0.)));
        if let Some(p) = self.page(w).filter(|p| p.open) {
            let e = p.entry(at);
            super::detail::look(e.copies.iter().map(|c| (p.book.accounts[c.account].id.clone(), uid(c.event()).to_string())));
        }
    }

    /// Back to the day's grid, or the list in a narrow window.
    pub fn close(&mut self) -> bool {
        std::mem::take(&mut self.open)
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
        let Some(p) = self.page(w) else { return };
        let at = p.book.days.iter().enumerate().find_map(|(d, x)| x.items.iter().position(|i| i.entry == entry).map(|i| (d, i)));
        if let Some(at) = at {
            self.choose(w, at);
        }
    }

    fn look_at(&mut self, p: &Page, day: usize) {
        self.day = (day != p.today).then(|| p.book.days[day].date);
        self.month |= day >= p.today + WEEK;
    }

    /// Go to a day, with none of its events chosen.
    fn go(&mut self, w: &WindowModel, to: impl Fn(&Page) -> usize) {
        let Some(p) = self.page(w) else { return };
        let day = to(&p).clamp(p.today, p.book.days.len() - 1);
        self.pick = None;
        self.look_at(&p, day);
        let Some(p) = self.page(w) else { return };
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

    pub fn is_month(&self) -> bool {
        self.month
    }

    pub fn thirty_days(&mut self) {
        self.month = true;
    }

    fn step(&mut self, w: &WindowModel, by: isize) {
        let Some(p) = self.page(w) else { return };
        let all: Vec<_> = p.drawn.list.lines.iter().filter_map(|l| l.item()).collect();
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
        let list = &p.drawn.list;
        if let Some((from, to)) = row(list, at) {
            reveal(&self.list, 0., from, to);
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
            "fini.back" => return self.close(),
            "fini.calendar.yes" => self.key(w, Response::Accepted),
            "fini.calendar.maybe" => self.key(w, Response::Tentative),
            "fini.calendar.no" => self.key(w, Response::Declined),
            "fini.calendar.today" => {
                // Also when the day was today: back to where it opens.
                self.placed.set(None);
                self.go(w, |p| p.today)
            }
            "fini.calendar.previous_day" => self.go(w, |p| p.day.saturating_sub(1)),
            "fini.calendar.next_day" => self.go(w, |p| p.day + 1),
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

/// Before each frame: a view whose section left the sidebar leaves too.
pub fn settle(w: &mut WindowModel) {
    if w.view != View::Calendar || live::offered(&w.shared.borrow().settings) {
        return;
    }
    w.go(View::Inbox);
    w.back.retain(|v| *v != View::Calendar);
}
