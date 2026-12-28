//! What Fini keeps of an account's calendars, and when each part is read
//! again (D178, D204): the list of calendars, and per calendar the events of
//! today and the next 7 days, and of the days after that up to day 30.
//!
//! Stored in the encrypted store, a row for each part, so a launch without a
//! connection has them. Past days go with the first read after midnight.

use super::months::{self, Months};
use fini_core::ids::AccountId;
use fini_provider::calendar::{CalendarApi, CalendarError, CalendarInfo, Event, Response, Upcoming, When};
use jiff::tz::TimeZone;
use jiff::ToSpan;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

const DAY: i64 = 24 * 60 * 60_000;
/// How often the list of calendars and the later days are read again.
const HOURLY: i64 = 60 * 60_000;
/// Today and the next 7 days.
pub(super) const NEAR_DAYS: i64 = 8;
/// Today and the next 30 days.
const ALL_DAYS: i64 = 31;

const LIST: &str = "calendar:list";
const EVENTS: &str = "calendar:events|";
/// When each range was last read. Apart, so that events that did not change
/// are not written again.
const TIMES: &str = "calendar:times";
const SAID: &str = "calendar:answered";
/// The reminders' own row, up to 0.1.32.
const OLD: &str = "calendar:upcoming";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Range {
    Near,
    Later,
}

impl Range {
    fn row(self, calendar: &str) -> String {
        format!("{EVENTS}{}|{calendar}", if self == Range::Near { "near" } else { "later" })
    }

    fn of_row(key: &str) -> Option<(Range, String)> {
        let (range, calendar) = key.strip_prefix(EVENTS)?.split_once('|')?;
        let range = match range {
            "near" => Range::Near,
            "later" => Range::Later,
            _ => return None,
        };
        Some((range, calendar.into()))
    }
}

/// The events of one calendar and range, as last read. A copy is cheap.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Read {
    pub read_ms: i64,
    /// The end of the range that was asked for.
    pub to_ms: i64,
    pub events: Arc<Vec<Event>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Listed {
    read_ms: i64,
    calendars: Vec<CalendarInfo>,
}

/// An account's calendars. A copy is cheap: the events are shared.
#[derive(Clone, Debug, Default)]
pub struct Agenda {
    listed: Option<Listed>,
    reads: BTreeMap<(Range, String), Read>,
    /// What an earlier version stored of the owned calendars, until each of
    /// them has been read.
    old: Option<Vec<Upcoming>>,
    said: Said,
    /// The days Week and Month show around these.
    pub(crate) months: Months,
}

/// One range of one calendar, read.
#[derive(Debug)]
pub struct Part {
    pub range: Range,
    pub calendar: String,
    pub read: Read,
    /// What to store; `None` when it is as it was, with the same `events`.
    row: Option<Vec<u8>>,
}

impl Part {
    /// Compare with what was there, and make the row. This takes time: not on
    /// the window's thread.
    pub fn new(range: Range, calendar: &str, read: Read, before: Option<&Read>) -> Part {
        let (read, row) = match before {
            Some(b) if b.events == read.events && b.to_ms == read.to_ms => (Read { events: b.events.clone(), ..read }, None),
            _ => {
                let row = serde_json::to_vec(&read).expect("plain data");
                (read, Some(row))
            }
        };
        Part { range, calendar: calendar.into(), read, row }
    }
}

/// A row of the store to put, or to delete.
#[derive(Debug)]
pub struct Row {
    pub key: String,
    value: Option<Vec<u8>>,
    /// The events it takes the place of. Freeing them takes time too, so they
    /// go along.
    replaced: Option<Read>,
}

impl Row {
    pub(super) fn new(key: impl Into<String>, value: Option<Vec<u8>>) -> Row {
        Row { key: key.into(), value, replaced: None }
    }

    pub fn holds_events(&self) -> bool {
        self.key.starts_with(EVENTS)
    }
}

enum Job {
    Put(Arc<fini_store::Store>, Row),
    /// Says when all that was queued before is done.
    Mark(std::sync::mpsc::Sender<()>),
}

/// What is still to be stored of an account.
struct Writes {
    on: Arc<AtomicBool>,
    queue: tokio::sync::mpsc::UnboundedSender<Job>,
}

thread_local! {
    static WRITES: RefCell<BTreeMap<AccountId, Writes>> = const { RefCell::new(BTreeMap::new()) };
}

/// Store the rows beside the window, in order and one at a time: all days of an
/// account are megabytes, and a click that needs the store must not wait for
/// them. What a quit cuts off is read again at the next launch.
pub fn store(store: &Arc<fini_store::Store>, account: &AccountId, rows: Vec<Row>) {
    WRITES.with_borrow_mut(|w| {
        let w = w.entry(account.clone()).or_insert_with(|| {
            let (queue, mut jobs) = tokio::sync::mpsc::unbounded_channel();
            let (on, a) = (Arc::new(AtomicBool::new(true)), account.clone());
            let still = on.clone();
            crate::integration::runtime::spawn(async move {
                while let Some(job) = jobs.recv().await {
                    let (a, still) = (a.clone(), still.clone());
                    let done = tokio::task::spawn_blocking(move || match job {
                        Job::Put(store, row) => {
                            if let Err(e) = store.put_state_while(&a, &row.key, row.value, &still) {
                                tracing::warn!(error = %e, "calendar: events not stored");
                            }
                            drop(row.replaced);
                        }
                        Job::Mark(done) => drop(done.send(())),
                    });
                    let _ = done.await;
                }
            });
            Writes { on, queue }
        });
        for row in rows {
            let _ = w.queue.send(Job::Put(store.clone(), row));
        }
    });
}

/// The account's calendar goes off, or the account goes: nothing queued is
/// stored any more. Call it before its rows are deleted.
pub fn stop_storing(account: &AccountId) {
    if let Some(w) = WRITES.with_borrow_mut(|w| w.remove(account)) {
        w.on.store(false, Ordering::SeqCst);
    }
}

/// Wait until all that is queued is stored (tests).
pub fn wait_stored() {
    let (tx, rx) = std::sync::mpsc::channel();
    WRITES.with_borrow(|w| w.values().for_each(|w| drop(w.queue.send(Job::Mark(tx.clone())))));
    drop(tx);
    while rx.recv().is_ok() {}
}

/// What a read brought. A failure keeps what came before it.
#[derive(Debug, Default)]
pub struct Outcome {
    pub calendars: Option<Vec<CalendarInfo>>,
    pub reads: Vec<Part>,
    /// Why it stopped early. One calendar that Google refuses is passed over
    /// and is no failure.
    pub failed: Option<CalendarError>,
}

/// What comes back to the window's thread.
#[derive(Debug)]
pub enum Came {
    /// What the store holds, once after the calendar goes on.
    Stored(Agenda),
    Read(Outcome),
    /// One month of one calendar.
    Month(months::Came),
    /// No more months come; why, when it stopped early.
    MonthsEnded(Option<CalendarError>),
    /// An event that was opened; `None` when Google has it no more.
    Event(super::live::Opened, Result<Option<Event>, CalendarError>),
}

/// Answers given in Fini that a read may not show yet.
type Said = BTreeMap<String, (Response, i64)>;

/// How long Google may take to show an answer it took.
const LAG: i64 = 10_000;

fn fresh(now: i64, read_ms: i64) -> bool {
    // A clock set back must not stop the reads.
    (0..HOURLY).contains(&(now - read_ms))
}

impl Agenda {
    /// What the store holds. A row that cannot be read counts as not there:
    /// the next read replaces it. This takes time: not on the window's thread.
    pub fn stored(store: &fini_store::Store, account: &AccountId) -> Agenda {
        let mut a = Agenda::default();
        let mut times: BTreeMap<String, i64> = BTreeMap::new();
        let rows = store.state_with_prefix(account, "calendar:").unwrap_or_else(|e| {
            tracing::warn!(error = %e, "calendar: stored events not read");
            vec![]
        });
        for (key, bytes) in rows {
            if key == LIST {
                a.listed = serde_json::from_slice(&bytes).ok();
            } else if key == SAID {
                a.said = serde_json::from_slice(&bytes).unwrap_or_default();
            } else if key == TIMES {
                times = serde_json::from_slice(&bytes).unwrap_or_default();
            } else if key == OLD {
                a.old = Some(serde_json::from_slice(&bytes).unwrap_or_default());
            } else if let Some(k) = months::of_row(&key) {
                a.months.add_stored(k, &bytes);
            } else if let (Some(k), Ok(r)) = (Range::of_row(&key), serde_json::from_slice(&bytes)) {
                a.reads.insert(k, r);
            }
        }
        for ((range, id), r) in &mut a.reads {
            r.read_ms = times.get(&range.row(id)).copied().unwrap_or(r.read_ms);
        }
        a.months.set_times(&times);
        a
    }

    pub fn months(&self) -> &Months {
        &self.months
    }

    /// When each part was read, as a row.
    pub(super) fn times(&self) -> Row {
        let times: BTreeMap<String, i64> = self.reads.iter().map(|((range, id), r)| (range.row(id), r.read_ms)).chain(self.months.times()).collect();
        Row::new(TIMES, Some(serde_json::to_vec(&times).expect("plain data")))
    }

    pub fn calendars(&self) -> &[CalendarInfo] {
        self.listed.as_ref().map_or(&[], |l| &l.calendars)
    }

    /// Google took an answer to an event, or to a whole series. The row to store.
    pub fn answered(&mut self, id: &str, to: Response, now: i64) -> Row {
        self.said.insert(id.into(), (to, now));
        Row::new(SAID, Some(serde_json::to_vec(&self.said).expect("plain data")))
    }

    /// The user's answer to an event of a read made at `read_ms`, when it is
    /// later than what the read says.
    pub fn said(&self, e: &Event, read_ms: i64) -> Option<Response> {
        let of = |id: &str| self.said.get(id).filter(|(_, at)| read_ms <= at + LAG).map(|(r, _)| *r);
        // A date with an answer of its own may keep it: the next read tells.
        of(&e.id).or_else(|| of(e.series.as_deref()?).filter(|_| e.answer() == Some(Response::NeedsAction)))
    }

    pub fn read(&self, range: Range, calendar: &str) -> Option<&Read> {
        self.reads.get(&(range, calendar.to_string()))
    }

    pub fn has_said(&self) -> bool {
        !self.said.is_empty()
    }

    /// Whether one of the events has this id.
    pub fn has(&self, id: &str) -> bool {
        self.reads.values().any(|r| r.events.iter().any(|e| e.id == id))
    }

    /// When the near events of the shown calendars were read: the longest ago.
    /// `None` until one has been.
    pub fn read_at(&self) -> Option<i64> {
        self.calendars().iter().filter(|c| c.shown).filter_map(|c| self.read(Range::Near, &c.id)).map(|r| r.read_ms).min()
    }

    /// Take in what a read brought, and say which rows change.
    pub fn take(&mut self, out: Outcome, now: i64) -> Vec<Row> {
        let mut rows = vec![];
        let small = |v: serde_json::Result<Vec<u8>>| Some(v.expect("plain data"));
        let came = !out.reads.is_empty();
        if let Some(calendars) = out.calendars {
            self.reads.retain(|(range, id), _| {
                let there = calendars.iter().any(|c| c.id == *id);
                if !there {
                    rows.push(Row::new(range.row(id), None));
                }
                there
            });
            rows.extend(self.months.clear(|(_, id)| calendars.iter().any(|c| c.id == *id && c.shown)));
            let listed = Listed { read_ms: now, calendars };
            rows.push(Row::new(LIST, small(serde_json::to_vec(&listed))));
            self.listed = Some(listed);
        }
        for Part { range, calendar, read, row } in out.reads {
            let name = range.row(&calendar);
            let key = (range, calendar);
            match row {
                Some(row) => rows.push(Row { replaced: self.reads.remove(&key), ..Row::new(name, Some(row)) }),
                // The same as what was here when the read began. When that has
                // gone or changed since, the next read decides.
                None if self.reads.get(&key).is_none_or(|r| !Arc::ptr_eq(&r.events, &read.events)) => continue,
                None => {}
            }
            self.reads.insert(key, read);
        }
        if came {
            rows.push(self.times());
            let oldest = self.reads.values().map(|r| r.read_ms).min().unwrap_or(now);
            let had = self.said.len();
            self.said.retain(|_, (_, at)| oldest <= *at + LAG);
            if self.said.len() != had {
                rows.push(Row::new(SAID, small(serde_json::to_vec(&self.said))));
            }
            // Last, so that a quit in between loses no reminder.
            let read = self.listed.is_some() && self.calendars().iter().filter(|c| c.owned).all(|c| self.read(Range::Near, &c.id).is_some());
            if self.old.take_if(|old| read || old.iter().all(|e| e.end_ms <= now)).is_some() {
                rows.push(Row::new(OLD, None));
            }
        }
        rows
    }

    /// The timed events that may remind: those of the calendars the account
    /// owns, earliest first. A calendar someone else shares holds their
    /// meetings, and one the user is invited to is on their own calendar too.
    /// A meeting on two of the user's calendars is here twice; the mark of its
    /// reminder makes it remind once.
    pub fn upcoming(&self) -> Vec<Upcoming> {
        let owned = self.calendars().iter().filter(|c| c.owned).filter_map(|c| self.read(Range::Near, &c.id));
        let mut out: Vec<Upcoming> = owned.flat_map(|r| r.events.iter().filter_map(|e| upcoming(e, self.said(e, r.read_ms)))).collect();
        // What was read says it better: the meeting may have moved.
        let old = self.old.iter().flatten().filter(|o| !out.iter().any(|e| e.id == o.id)).cloned().collect::<Vec<_>>();
        out.extend(old);
        out.sort_by(|a, b| (a.start_ms, &a.id).cmp(&(b.start_ms, &b.id)));
        out
    }
}

/// `None` for an all-day event: it never reminds.
fn upcoming(e: &Event, said: Option<Response>) -> Option<Upcoming> {
    let When::At { start_ms, end_ms, .. } = e.when else { return None };
    let answer = said.filter(|_| e.answer().is_some()).or_else(|| e.answer());
    Some(Upcoming {
        id: e.id.clone(),
        title: e.title.clone(),
        start_ms,
        end_ms,
        organizer: if e.organizer.name.is_empty() { e.organizer.address.clone() } else { e.organizer.name.clone() },
        guests: e.guests.len(),
        location: e.location.clone(),
        declined: answer == Some(Response::Declined),
        accepted: answer.is_none_or(|a| a == Response::Accepted),
        join: e.join.clone(),
    })
}

/// The first instant of the day `days` after today, in `zone`.
fn midnight(now: i64, days: i64, zone: &TimeZone) -> i64 {
    let today = jiff::Timestamp::from_millisecond(now).unwrap_or_default().to_zoned(zone.clone()).date();
    let day = today.checked_add(days.days()).unwrap_or(today);
    day.to_zoned(zone.clone()).map_or(now + days * DAY, |z| z.timestamp().as_millisecond())
}

/// Read what is due, one call after the other: the near events of every
/// calendar first, for they remind. `have` is what was there before, and
/// `fetched` counts the events as they come.
pub async fn read(api: &dyn CalendarApi, have: &Agenda, now: i64, zone: &TimeZone, fetched: &AtomicUsize) -> Outcome {
    let mut out = Outcome::default();
    let calendars = match have.listed.as_ref().filter(|l| fresh(now, l.read_ms)) {
        Some(l) => l.calendars.clone(),
        None => match api.calendars().await {
            Ok(c) => out.calendars.insert(c).clone(),
            Err(e) => return Outcome { failed: Some(e), ..out },
        },
    };
    let [from, week, end] = [0, NEAR_DAYS, ALL_DAYS].map(|d| midnight(now, d, zone));
    let mut refused = vec![];
    for (range, from_ms, to_ms) in [(Range::Near, from, week), (Range::Later, week, end)] {
        for c in &calendars {
            let before = have.read(range, &c.id);
            // After midnight the later days end a day further on.
            if range == Range::Later && before.is_some_and(|r| fresh(now, r.read_ms) && r.to_ms == to_ms) {
                continue;
            }
            // Without the new near days they stay as they are, or the day that
            // goes from one to the other at midnight would be in neither.
            if range == Range::Later && before.is_some() && refused.contains(&&c.id) {
                continue;
            }
            match api.events(&c.id, from_ms, to_ms).await {
                Ok(events) => {
                    fetched.fetch_add(events.len(), Ordering::SeqCst);
                    out.reads.push(Part::new(range, &c.id, Read { read_ms: now, to_ms, events: Arc::new(events) }, before))
                }
                // This calendar's own trouble, such as one no longer shared.
                // Google's words are not logged: they may name the calendar,
                // and its id is often someone's address.
                Err(CalendarError::Other(_)) => {
                    tracing::warn!("calendar: one calendar not read");
                    refused.push(&c.id);
                }
                Err(e) => return Outcome { failed: Some(e), ..out },
            }
        }
    }
    out
}
