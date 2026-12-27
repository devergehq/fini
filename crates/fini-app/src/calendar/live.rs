//! What the Calendar view and the sidebar draw from: the [`Book`] made last,
//! and how each account's calendar stands. The calendar loop keeps it up to
//! date; every window reads it.

use super::agenda::Agenda;
use super::book::{Account, Accounts, Book};
use super::calendar_on;
use crate::settings::Settings;
use fini_core::ids::AccountId;
use fini_provider::calendar::CalendarError;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use std::cell::RefCell;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub account: Account,
    pub state: State,
}

#[derive(Default)]
struct Live {
    book: Arc<Book>,
    status: Vec<Status>,
    ask: Option<i64>,
    /// The sidebar asks on every frame: worked out once a minute.
    summary: Option<(usize, i64, Summary)>,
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

pub fn take_ask() -> Option<i64> {
    LIVE.with_borrow_mut(|l| l.ask.take())
}

pub fn summary(now: i64) -> Summary {
    let minute = now.div_euclid(60_000);
    LIVE.with_borrow_mut(|l| {
        let which = Arc::as_ptr(&l.book) as usize;
        match &l.summary {
            Some((b, m, s)) if (*b, *m) == (which, minute) => s.clone(),
            _ => {
                let b = &l.book;
                let next = b.next(now, Accounts::ALL).and_then(|e| b.entries.iter().position(|x| std::ptr::eq(x, e)));
                let s = Summary { asks: b.asks(now, Accounts::ALL).len(), next };
                l.summary = Some((which, minute, s.clone()));
                s
            }
        }
    })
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
    LIVE.with_borrow(|l| !l.status.iter().any(|x| matches!(x.state, State::Failed(_) | State::Shown { failed: Some(_), .. })))
}

/// The footer's right side in the Calendar view.
pub fn footer(s: &Settings) -> String {
    let n = LIVE.with_borrow(|l| l.status.iter().filter(|x| matches!(x.state, State::Shown { failed: None, .. })).count());
    let synced = format!("{n} calendar{} synced", if n == 1 { "" } else { "s" });
    match &s.calendar.reminders {
        r if r.enabled => format!("{synced} · reminders {} min before", r.lead_minutes),
        _ => synced,
    }
}

/// How each account stands: those shown, and those that could be connected.
/// An account whose calendar the user turned off is not mentioned.
pub fn states(s: &Settings, agenda: impl Fn(&AccountId) -> Option<Agenda>, fetched: impl Fn(&AccountId) -> usize, failed: impl Fn(&AccountId) -> Option<CalendarError>) -> Vec<Status> {
    s.accounts
        .iter()
        .filter(|a| a.kind == "gmail" && s.calendar.accounts.get(&a.id) != Some(&false))
        .map(|a| {
            let id = a.account_id();
            let state = match (a.calendar_access, agenda(&id).and_then(|x| x.read_at())) {
                (false, _) => State::NotConnected,
                (true, Some(as_of)) => State::Shown { as_of, failed: failed(&id) },
                (true, None) => failed(&id).map_or_else(|| State::Loading { fetched: fetched(&id) }, State::Failed),
            };
            Status { account: account(a), state }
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
}
