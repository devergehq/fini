//! What the Calendar view and the sidebar draw from: the [`Book`] made last,
//! and how each account's calendar stands. The calendar loop keeps it up to
//! date; every window reads it.

use super::book::{Account, Accounts, Book};
use super::{answers, calendar_on};
use crate::settings::Settings;
use fini_core::ids::AccountId;
use fini_provider::calendar::{CalendarError, Event};
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

/// How an account's calendar stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// The account has not given the permission, or Google took it away.
    NotConnected,
    /// The first read is out, with so many events fetched.
    Loading { fetched: usize },
    /// Shown as read at `as_of`; `failed` is why the last read ended early.
    Shown { as_of: i64, failed: Option<CalendarError> },
    /// Nothing could be read yet.
    Failed(CalendarError),
}

/// What Fini does about a read that failed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attempt {
    /// A read is out.
    pub trying: bool,
    /// When the person's Retry ended, without success.
    pub tried: Option<i64>,
    /// Google asked Fini to wait until then.
    pub next: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub account: Account,
    pub state: State,
    /// Empty unless the last read failed.
    pub attempt: Attempt,
}

impl Status {
    /// Why the last read failed.
    pub fn failed(&self) -> Option<&CalendarError> {
        match &self.state {
            State::Shown { failed: Some(e), .. } | State::Failed(e) => Some(e),
            _ => None,
        }
    }
}

/// What a window's Calendar view needs from the calendar loop. A window that
/// closes lets go of its own.
#[derive(Debug, Default)]
pub struct Wants {
    /// The view is on screen: the days of Week and Month are kept made.
    pub open: bool,
    /// The months it shows days of outside Agenda's, by their first days.
    pub months: Vec<Date>,
    /// The event of a month whose detail is open.
    pub event: Option<Opened>,
}

/// What Google says of an opened event.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    Is(Box<Event>),
    Gone,
    Failed(CalendarError),
}

/// An event of a month, opened. Fini keeps only its short form, so Google is
/// asked for the rest, and that is held only here, while its detail is open.
#[derive(Clone, Debug, PartialEq)]
pub struct Opened {
    pub account: AccountId,
    pub calendar: String,
    pub id: String,
    /// When Google was asked last.
    asked: Option<i64>,
    pub told: Option<Told>,
}

impl Opened {
    pub fn asked(&self) -> i64 {
        self.asked.unwrap_or_default()
    }

    pub fn new(account: AccountId, calendar: &str, id: &str) -> Opened {
        Opened { account, calendar: calendar.into(), id: id.into(), asked: None, told: None }
    }
}

/// One that could not be read is asked for again after this, or on Retry.
const ASK_AGAIN: i64 = 60_000;

#[derive(Default)]
struct Live {
    book: Arc<Book>,
    /// The days of Week and Month, while a window has the view open.
    wide: Option<Arc<Book>>,
    windows: Vec<Weak<RefCell<Wants>>>,
    status: Vec<Status>,
    ask: Option<i64>,
    /// The person clicked Retry since the loop's last pass.
    retry: bool,
    /// The sidebar asks on every frame: worked out once a minute.
    summary: Option<((usize, i64, u64), Summary)>,
}

/// The sidebar's rows (REQ-WIN-27).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Invites with no answer.
    pub asks: usize,
    /// Position in [`Book::entries`].
    pub next: Option<usize>,
}

thread_local! {
    static LIVE: RefCell<Live> = RefCell::default();
}

pub fn book() -> Arc<Book> {
    LIVE.with_borrow(|l| l.book.clone())
}

/// Put a new book in place; the one before comes back, for it takes time to
/// free.
pub fn publish(book: Arc<Book>) -> Arc<Book> {
    LIVE.with_borrow_mut(|l| {
        l.summary = None;
        std::mem::replace(&mut l.book, book)
    })
}

pub fn wide() -> Option<Arc<Book>> {
    LIVE.with_borrow(|l| l.wide.clone())
}

pub fn publish_wide(book: Option<Arc<Book>>) -> Option<Arc<Book>> {
    LIVE.with_borrow_mut(|l| std::mem::replace(&mut l.wide, book))
}

pub fn status() -> Vec<Status> {
    LIVE.with_borrow(|l| l.status.clone())
}

/// Whether anything changed.
pub fn set_status(status: Vec<Status>) -> bool {
    LIVE.with_borrow_mut(|l| {
        let changed = l.status != status;
        l.status = status;
        changed
    })
}

/// Have the calendars read again at the loop's next pass, those read longer
/// than `older_ms` ago.
pub fn read_again(older_ms: i64) {
    LIVE.with_borrow_mut(|l| l.ask = Some(l.ask.map_or(older_ms, |a| a.min(older_ms))));
}

/// The person's Retry: read now, and say how that ended.
pub fn retry() {
    read_again(0);
    LIVE.with_borrow_mut(|l| l.retry = true);
}

pub fn take_retry() -> bool {
    LIVE.with_borrow_mut(|l| std::mem::take(&mut l.retry))
}

/// A window's place to say what it needs.
pub fn window() -> Rc<RefCell<Wants>> {
    let w = Rc::default();
    LIVE.with_borrow_mut(|l| l.windows.push(Rc::downgrade(&w)));
    w
}

fn windows() -> Vec<Rc<RefCell<Wants>>> {
    LIVE.with_borrow_mut(|l| {
        l.windows.retain(|w| w.strong_count() > 0);
        l.windows.iter().filter_map(Weak::upgrade).collect()
    })
}

/// Whether a window has the view on screen.
pub fn is_open() -> bool {
    windows().iter().any(|w| w.borrow().open)
}

/// The months on screen, each once.
pub fn shown_months() -> Vec<Date> {
    let mut all: Vec<Date> = vec![];
    for m in windows().iter().flat_map(|w| w.borrow().months.clone()) {
        if !all.contains(&m) {
            all.push(m);
        }
    }
    all
}

/// How many windows hold what Google said of an event.
pub fn held() -> usize {
    windows().iter().filter(|w| w.borrow().event.as_ref().is_some_and(|o| o.told.is_some())).count()
}

/// The opened events to ask Google for now, and marked as asked.
pub fn events_due(now: i64, retried: bool) -> Vec<Opened> {
    let mut out: Vec<Opened> = vec![];
    for w in windows() {
        let mut w = w.borrow_mut();
        let Some(o) = &mut w.event else { continue };
        let again = matches!(o.told, Some(Told::Failed(_))) && (retried || !o.asked.is_some_and(|t| (0..ASK_AGAIN).contains(&(now - t))));
        if o.asked.is_none() || again {
            o.asked = Some(now);
            // What failed is said until the next try ends.
            if !out.iter().any(|x| (&x.account, &x.calendar, &x.id) == (&o.account, &o.calendar, &o.id)) {
                out.push(o.clone());
            }
        }
    }
    out
}

/// Google said so of an event, asked for at `asked`. Closed meanwhile, nobody
/// keeps it.
pub fn told(of: &Opened, told: &Told) {
    for w in windows() {
        let mut w = w.borrow_mut();
        if let Some(o) = w.event.as_mut().filter(|o| (&o.account, &o.calendar, &o.id, o.asked) == (&of.account, &of.calendar, &of.id, of.asked)) {
            o.told = Some(told.clone());
        }
    }
}

pub fn take_ask() -> Option<i64> {
    LIVE.with_borrow_mut(|l| l.ask.take())
}

/// Whether an invite of [`Book::asks`] has an answer that waits to be sent.
pub fn waits(b: &Book, (entry, copy): (usize, usize)) -> bool {
    let c = &b.entries[entry].copies[copy];
    answers::waiting(&b.accounts[c.account].id, c.event()).is_some()
}

pub fn summary(now: i64) -> Summary {
    let minute = now.div_euclid(60_000);
    LIVE.with_borrow_mut(|l| {
        let which = (Arc::as_ptr(&l.book) as usize, minute, answers::version());
        match &l.summary {
            Some((of, s)) if *of == which => s.clone(),
            _ => {
                let b = &l.book;
                let next = b.next(now, Accounts::ALL).and_then(|e| b.entries.iter().position(|x| std::ptr::eq(x, e)));
                let s = Summary { asks: b.asks(now, Accounts::ALL).into_iter().filter(|a| !waits(b, *a)).count(), next };
                l.summary = Some((which, s.clone()));
                s
            }
        }
    })
}

/// The day a week starts on (Settings › Calendar).
pub fn week_start(s: &Settings) -> Weekday {
    match s.calendar.week_start.as_str() {
        "sunday" => Weekday::Sunday,
        "saturday" => Weekday::Saturday,
        _ => Weekday::Monday,
    }
}

/// Whether the sidebar has its CALENDAR section, the only way to the view.
pub fn offered(s: &Settings) -> bool {
    s.calendar.show_in_sidebar && s.accounts.iter().any(|a| calendar_on(s, &a.id))
}

fn account(a: &crate::settings::model::AccountSettings) -> Account {
    Account { id: a.account_id(), name: a.name.clone(), color: a.color }
}

/// The accounts whose calendar shows, in the order of Settings.
pub fn accounts(s: &Settings) -> Vec<Account> {
    s.accounts.iter().filter(|a| calendar_on(s, &a.id)).map(account).collect()
}

/// Whether every calendar that is on was read when it was last tried.
pub fn healthy() -> bool {
    LIVE.with_borrow(|l| !l.status.iter().any(|x| x.failed().is_some()))
}

/// The footer's right side in the Calendar view.
pub fn footer(s: &Settings, now: i64, zone: &TimeZone) -> String {
    let status = status();
    let count = |n: usize| format!("{n} calendar{}", if n == 1 { "" } else { "s" });
    let good = status.iter().filter(|x| matches!(x.state, State::Shown { failed: None, .. })).count();
    let bad: Vec<_> = status.iter().filter_map(|x| Some((x, x.failed()?))).collect();
    let on = status.iter().filter(|x| x.state != State::NotConnected).count();
    let synced = if bad.iter().any(|b| matches!(b.1, CalendarError::Offline(_))) {
        let read = bad.iter().filter_map(|(x, _)| match x.state {
            State::Shown { as_of, .. } => Some(as_of),
            _ => None,
        });
        read.min().map_or("Offline · calendars not read yet".into(), |t| format!("Offline · calendars as of {}", super::book::as_of(t, now, zone)))
    } else if !bad.is_empty() {
        format!("{} of {} not read", bad.len(), count(on))
    } else if good == 0 && on > 0 {
        "Loading calendars".into()
    } else {
        format!("{} synced", count(good))
    };
    match &s.calendar.reminders {
        r if r.enabled => format!("{synced} · reminders {} min before", r.lead_minutes),
        _ => synced,
    }
}

/// How each account stands: those shown, and those that could be connected.
/// An account whose calendar the user turned off is not mentioned.
pub fn states(s: &Settings, read_at: impl Fn(&AccountId) -> Option<i64>, fetched: impl Fn(&AccountId) -> usize, failed: impl Fn(&AccountId) -> Option<CalendarError>, attempt: impl Fn(&AccountId) -> Attempt) -> Vec<Status> {
    s.accounts
        .iter()
        .filter(|a| a.kind == "gmail" && s.calendar.accounts.get(&a.id) != Some(&false))
        .map(|a| {
            let id = a.account_id();
            let state = match (a.calendar_access, read_at(&id)) {
                (false, _) => State::NotConnected,
                (true, Some(as_of)) => State::Shown { as_of, failed: failed(&id) },
                (true, None) => failed(&id).map_or_else(|| State::Loading { fetched: fetched(&id) }, State::Failed),
            };
            let mut s = Status { account: account(a), state, attempt: Attempt::default() };
            // Of a calendar that is well, reads come and go unseen.
            if s.failed().is_some() {
                s.attempt = attempt(&id);
            }
            s
        })
        .collect()
}

/// What a book is made of: with the same, it need not be made again.
#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    /// [`super::Center::changes`].
    pub changes: u64,
    pub accounts: Vec<Account>,
    pub zone: TimeZone,
    pub today: Date,
    pub declined: bool,
    /// Of the days of Week and Month: [`super::Center::month_changes`], and
    /// where the weeks begin.
    pub wide: Option<(u64, Weekday)>,
}
