//! Answers a person gives in the Calendar view (REQ-WIN-29, REQ-WIN-30, D204,
//! D208). Each starts at [`give`], which only a click or `Y`, `M`, `N` calls,
//! and goes the way of an invite card's: [`crate::reader::invite::Desk`].
//!
//! While Google can't be reached, an answer waits here, in the account's
//! encrypted store. It is sent only while it is the person's last word, the
//! event is as it was, and it has not begun; else Fini says why not.

use super::book::{Copy, Entry};
use super::live;
use crate::reader::invite::{self, desk, Key};
use fini_core::ids::AccountId;
use fini_provider::calendar::{CalendarApi, CalendarError, CalendarEvent, Event, Response, When};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

/// Goes with the calendar's other rows when it is turned off.
const WAITING: &str = "calendar:waiting";

/// An answer to an event, as it was when the person gave it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub account: AccountId,
    calendar: String,
    /// What Google is told to answer: one date, or the whole series.
    pub target: String,
    /// The date it was given at. It has to be as it was when this is sent.
    event: String,
    uid: String,
    /// [`Key::instance`]: empty for the whole series.
    instance: String,
    pub title: String,
    me: String,
    was: Response,
    /// What Fini has answered to the whole series since: that is no answer given
    /// somewhere else.
    #[serde(default)]
    series: Option<Response>,
    pub answer: Response,
    when: When,
    pub start_ms: i64,
}

/// Which date of a series an event is, as an invite's `RECURRENCE-ID` says it.
fn instance(e: &Event) -> String {
    if e.series.is_none() {
        return String::new();
    }
    // Google's id of one date ends in its first start, also when it moved.
    let first = e.id.rsplit_once('_').map(|(_, t)| t).unwrap_or_default();
    if let Ok(z) = jiff::fmt::strtime::parse("%Y%m%dT%H%M%SZ", first).and_then(|t| t.to_datetime()) {
        return z.to_zoned(jiff::tz::TimeZone::UTC).map(|z| z.timestamp().as_millisecond().to_string()).unwrap_or_default();
    }
    if let Ok(d) = jiff::civil::Date::strptime("%Y%m%d", first) {
        return d.to_string();
    }
    match &e.when {
        When::At { start_ms, .. } => start_ms.to_string(),
        When::Days { from, .. } => from.clone(),
    }
}

/// The keys an event's answers are remembered under: its own date, its series.
pub fn keys(account: &AccountId, e: &Event) -> Vec<Key> {
    let key = |instance: String| Key { account: account.clone(), uid: e.ical_uid.clone(), instance };
    let own = instance(e);
    if own.is_empty() { vec![key(own)] } else { vec![key(own), key(String::new())] }
}

impl Ask {
    /// The answer `to` on one calendar's copy, or `None` when there is none to
    /// give there. `whole`: to every date of a series.
    pub fn new(account: &AccountId, e: &Entry, c: &Copy, whole: bool, to: Response) -> Option<Ask> {
        let (ev, was) = (c.event(), c.answer()?);
        let me = ev.guests.iter().find(|g| g.me)?.person.address.clone();
        let series = ev.series.clone().filter(|_| whole);
        Some(Ask {
            account: account.clone(),
            calendar: c.calendar.to_string(),
            instance: if series.is_some() { String::new() } else { instance(ev) },
            target: series.unwrap_or_else(|| ev.id.clone()),
            event: ev.id.clone(),
            uid: ev.ical_uid.clone(),
            title: e.title.to_string(),
            me,
            was,
            series: None,
            answer: to,
            when: ev.when.clone(),
            start_ms: e.start_ms,
        })
    }

    pub fn key(&self) -> Key {
        Key { account: self.account.clone(), uid: self.uid.clone(), instance: self.instance.clone() }
    }

    /// To every date of a series.
    pub fn whole(&self) -> bool {
        self.target != self.event
    }

    /// As the invite's card would have found it.
    pub fn event(&self) -> CalendarEvent {
        CalendarEvent {
            id: self.target.clone(),
            ical_uid: self.uid.clone(),
            cancelled: false,
            me: Some((self.me.clone(), self.was)),
            mine: false,
            link: None,
            imported: false,
            original_start_ms: self.instance.parse().ok(),
        }
    }

    fn end_ms(&self) -> i64 {
        match self.when {
            When::At { end_ms, .. } => end_ms.max(self.start_ms + 1),
            When::Days { .. } => self.start_ms + 24 * 60 * 60_000,
        }
    }
}

pub fn label(r: Response) -> &'static str {
    match r {
        Response::Accepted => "Yes",
        Response::Tentative => "Maybe",
        Response::Declined => "No",
        Response::NeedsAction => "Waiting",
    }
}

/// Why a waiting answer was not sent.
#[derive(Clone, Debug, PartialEq)]
pub enum Kept {
    /// It is moved or cancelled.
    Changed,
    /// The person answered it somewhere else.
    Elsewhere(Response),
    Started,
    Failed(CalendarError),
}

impl Ask {
    pub fn why(&self, k: &Kept) -> String {
        let (said, title) = (label(self.answer), &self.title);
        match k {
            Kept::Changed => format!("“{title}” was moved or cancelled, so your {said} wasn't sent. If it still needs an answer, give it again."),
            Kept::Elsewhere(r) => format!("You answered “{title}” somewhere else since: {}. Your {said} wasn't sent.", label(*r)),
            Kept::Started => format!("“{title}” started before Fini could send your {said}, so it wasn't sent."),
            Kept::Failed(e) => format!("{} Your {said} to “{title}” wasn't sent.", invite::trouble(e)),
        }
    }
}

/// Look whether a waiting answer may still go. `Ok(true)`: Google has it already.
pub async fn check(api: &dyn CalendarApi, a: &Ask) -> Result<bool, Kept> {
    let there = api.events(&a.calendar, a.start_ms, a.end_ms()).await.map_err(Kept::Failed)?;
    let e = there.iter().find(|e| e.id == a.event).ok_or(Kept::Changed)?;
    let same = match (&e.when, &a.when) {
        // The zone it is written in says nothing of when it is.
        (When::At { start_ms, end_ms, .. }, When::At { start_ms: s, end_ms: n, .. }) => (start_ms, end_ms) == (s, n),
        (x, y) => x == y,
    };
    match e.answer() {
        _ if !same => Err(Kept::Changed),
        Some(r) if r == a.answer => Ok(true),
        Some(r) if r == a.was || Some(r) == a.series => Ok(false),
        Some(r) => Err(Kept::Elsewhere(r)),
        None => Err(Kept::Changed),
    }
}

const AGAIN_MS: i64 = 30_000;

#[derive(Default)]
struct Waiting {
    asks: BTreeMap<AccountId, Vec<Ask>>,
    /// Accounts not read since an answer had to wait.
    away: BTreeSet<AccountId>,
    /// What waited at the last quit can't be read: it is not written over, and tried again
    /// at this time.
    unread: BTreeMap<AccountId, i64>,
    changes: u64,
}

thread_local! {
    static STATE: RefCell<Waiting> = RefCell::default();
}

fn store(a: &AccountId, asks: &[Ask]) {
    if invite::is_gone(a) {
        return;
    }
    let Some(s) = crate::storage::installed() else { return };
    let done = if asks.is_empty() { s.store.delete_states(a, WAITING, None).map(drop) } else { s.store.put_state(a, WAITING, &serde_json::to_vec(asks).expect("plain data")) };
    if let Err(e) = done {
        tracing::warn!(error = %e, "calendar: waiting answers not stored");
    }
}

fn change<R>(a: &AccountId, f: impl FnOnce(&mut Vec<Ask>) -> R) -> R {
    STATE.with_borrow_mut(|w| {
        let asks = w.asks.entry(a.clone()).or_default();
        let before = asks.clone();
        let out = f(asks);
        if *asks != before {
            if !w.unread.contains_key(a) {
                store(a, asks);
            }
            w.changes += 1;
        }
        out
    })
}

/// Read what waited when Fini quit, once for each account. What can't be read is tried
/// again every 30 s.
pub fn load(accounts: impl IntoIterator<Item = AccountId>, now: i64) {
    let Some(s) = crate::storage::installed() else { return };
    for a in accounts {
        STATE.with_borrow_mut(|w| {
            if w.unread.get(&a).map_or(w.asks.contains_key(&a), |at| (at - AGAIN_MS..*at).contains(&now)) {
                return;
            }
            let stored = match s.store.get_state(&a, WAITING) {
                Ok(b) => b,
                Err(e) => {
                    if w.unread.insert(a, now + AGAIN_MS).is_none() {
                        tracing::warn!(error = %e, "calendar: waiting answers not read; tried again");
                    }
                    return;
                }
            };
            let mut asks: Vec<Ask> = stored.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            // What was answered meanwhile is newer.
            if w.unread.remove(&a).is_some() {
                let new = w.asks.remove(&a).unwrap_or_default();
                asks.retain(|x| !new.iter().any(|n| (&n.calendar, &n.event) == (&x.calendar, &x.event)));
                if !new.is_empty() {
                    asks.extend(new);
                    store(&a, &asks);
                }
            }
            if !asks.is_empty() {
                w.away.insert(a.clone());
                w.changes += 1;
            }
            w.asks.insert(a, asks);
        });
    }
}

/// The calendar is off, or the account is gone: its rows go with it.
pub fn forget(a: &AccountId) {
    STATE.with_borrow_mut(|w| {
        w.changes += u64::from(w.asks.remove(a).is_some_and(|x| !x.is_empty()));
        w.away.remove(a);
        w.unread.remove(a);
    });
}

/// Changes whenever an answer begins or ends to wait.
pub fn version() -> u64 {
    STATE.with_borrow(|w| w.changes)
}

/// The answer that waits for an event: its own date's, else its series'.
pub fn waiting(a: &AccountId, e: &Event) -> Option<Ask> {
    waiting_for(a, &e.id, e.series.as_deref())
}

/// The same for an event of a month, known by its ids.
pub fn waiting_for(a: &AccountId, id: &str, series: Option<&str>) -> Option<Ask> {
    STATE.with_borrow(|w| {
        let asks = w.asks.get(a)?;
        let of = |id: &str| asks.iter().rev().find(|x| x.target == id);
        of(id).or_else(|| of(series?)).cloned()
    })
}

pub fn count(of: impl Fn(&AccountId) -> bool) -> usize {
    STATE.with_borrow(|w| w.asks.iter().filter(|(a, _)| of(a)).map(|(_, x)| x.len()).sum())
}

/// The person takes a waiting answer back. Not once it is on its way.
pub fn take_back(x: &Ask) {
    if !desk().borrow_mut().entry(&x.key()).busy {
        change(&x.account, |all| all.retain(|y| y.target != x.target));
    }
}

/// The person answers again, here, on the invite's card or on a banner: what
/// waited is no longer their last word. An answer to the whole series takes the
/// place of those to its dates.
pub fn superseded(k: &Key) {
    if STATE.with_borrow(|w| w.asks.get(&k.account).is_some_and(|x| !x.is_empty())) {
        change(&k.account, |all| all.retain(|x| x.uid != k.uid || !(k.instance.is_empty() || x.instance == k.instance)));
    }
}

/// Google could not be reached: keep the answer. An event that has begun is
/// not answered later, so there is nothing to keep.
pub fn hold(x: Ask, now: i64) -> Result<(), Kept> {
    if x.start_ms <= now {
        return Err(Kept::Started);
    }
    STATE.with_borrow_mut(|w| w.away.insert(x.account.clone()));
    change(&x.account.clone(), |all| all.push(x));
    Ok(())
}

/// The account's calendar was read: Google can be reached.
pub fn reached(a: &AccountId) {
    STATE.with_borrow_mut(|w| w.away.remove(a));
}

pub fn unreached(a: &AccountId) {
    STATE.with_borrow_mut(|w| w.away.insert(a.clone()));
}

/// The first waiting answer of each account that may go now, in the order given.
pub fn due() -> Vec<Ask> {
    STATE.with_borrow(|w| w.asks.iter().filter(|(a, _)| !w.away.contains(*a)).filter_map(|(_, x)| x.first().cloned()).collect())
}

/// It is not to be sent any more.
pub fn ended(x: &Ask) {
    change(&x.account, |all| all.retain(|y| y != x));
}

/// Google has it. Answers to dates of the same series that still wait learn of
/// it in the same write, so a quit in between leaves them nothing to mistake.
pub fn went(x: &Ask) {
    change(&x.account, |all| {
        all.retain(|y| y != x);
        if x.whole() {
            all.iter_mut().filter(|y| y.uid == x.uid).for_each(|y| y.series = Some(x.answer));
        }
    });
}

/// An older answer to the same meeting that still waits: a new one may not
/// overtake it, or it would be written over.
pub fn before(k: &Key) -> Option<Ask> {
    STATE.with_borrow(|w| w.asks.get(&k.account)?.iter().find(|x| x.uid == k.uid).cloned())
}

/// Those whose event has begun: they are not sent any more.
pub fn begun(now: i64) -> Vec<Ask> {
    STATE.with_borrow(|w| w.asks.values().flatten().filter(|x| x.start_ms <= now).cloned().collect())
}

/// A person clicked an answer, or pressed its key.
pub fn give(x: Ask, now: i64) {
    let offline = live::status().iter().any(|s| s.account.id == x.account && matches!(s.failed(), Some(CalendarError::Offline(_))));
    desk().borrow_mut().answer(x, offline, now);
}

/// When the answer `r` was given in Fini, and whether the organiser was told.
pub fn given(a: &AccountId, e: &Event, r: Response) -> Option<(i64, bool)> {
    let desk = desk();
    let mut d = desk.borrow_mut();
    keys(a, e).iter().filter_map(|k| d.entry(k).remembered.given(r)).max()
}

/// How an event's answer stands, for the view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stand {
    /// On its way to Google.
    pub busy: bool,
    pub waits: Option<Ask>,
    /// Why the last answer did not go.
    pub error: Option<String>,
}

pub fn stand(a: &AccountId, e: &Event) -> Stand {
    let desk = desk();
    let d = desk.borrow();
    let known = keys(a, e);
    let all: Vec<_> = known.iter().filter_map(|k| d.known(k)).collect();
    Stand { busy: all.iter().any(|x| x.busy), waits: waiting(a, e), error: all.iter().find_map(|x| x.error.clone()) }
}
