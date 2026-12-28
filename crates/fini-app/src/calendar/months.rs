//! The months that Week and Month show around Agenda's days (Stage 4b, D210):
//! from the start of last month to the end of the third month after this one,
//! each read only while one of its days is on screen, and kept as [`Brief`]s.
//!
//! Nothing here reminds or counts: reminders, the strip and the sidebar go by
//! [`super::agenda`]'s own ranges alone.

use super::agenda::Row;
use fini_provider::calendar::{Brief, CalendarApi, CalendarError, CalendarInfo, Event, Response, When};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::ToSpan;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

const MONTHS: &str = "calendar:month|";
const HOUR: i64 = 60 * 60_000;
/// How long a month that is over is good for.
const OVER: i64 = 24 * HOUR;
/// A month that could not be read is tried again after this, or on Retry.
const AGAIN: i64 = 5 * 60_000;
/// How long Google may take to show an answer it took.
const LAG: i64 = 10_000;

/// The first of last month, and the first day after the range.
pub fn range(today: Date) -> (Date, Date) {
    let first = today.first_of_month();
    (first.saturating_sub(1.month()), first.saturating_add(4.months()))
}

/// A month, by its first day, of one calendar.
pub type Key = (Date, String);

pub(super) fn row(k: &Key) -> String {
    format!("{MONTHS}{}|{}", k.0, k.1)
}

pub(super) fn of_row(key: &str) -> Option<Key> {
    let (month, calendar) = key.strip_prefix(MONTHS)?.split_once('|')?;
    Some((month.parse().ok()?, calendar.into()))
}

/// One month of one calendar, as last read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Month {
    pub read_ms: i64,
    /// The first instant asked for, and the one after the last. With another
    /// time zone the month has other edges, and is read again.
    pub from_ms: i64,
    pub to_ms: i64,
    pub events: Arc<Vec<Brief>>,
}

/// A month to read.
#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub key: Key,
    pub from_ms: i64,
    pub to_ms: i64,
}

/// A month that was read, or could not be. Google's words are not kept.
#[derive(Clone, Debug)]
pub struct Came {
    pub key: Key,
    pub month: Option<Month>,
    /// When it was asked for.
    pub at: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Months {
    have: BTreeMap<Key, Month>,
    /// Those that could not be read, and when that was tried. What was there
    /// before stays in `have`.
    refused: BTreeMap<Key, i64>,
    /// Answers given since the launch, for a read that began before them. The
    /// rows have them too, so they need not be stored.
    said: BTreeMap<String, (Response, i64)>,
}

fn midnight(d: Date, zone: &TimeZone) -> i64 {
    d.to_zoned(zone.clone()).map_or(0, |z| z.timestamp().as_millisecond())
}

/// When it is, in Unix ms; an event without a length still takes a moment.
fn span(when: &When, zone: &TimeZone) -> Option<(i64, i64)> {
    let (from, to) = match when {
        When::At { start_ms, end_ms, .. } => (*start_ms, *end_ms),
        When::Days { from, to } => (midnight(from.parse().ok()?, zone), midnight(to.parse().ok()?, zone)),
    };
    Some((from, to.max(from + 1)))
}

impl Month {
    fn touches(&self, (from, to): (i64, i64)) -> bool {
        from < self.to_ms && to > self.from_ms
    }
}

/// An answer to an event, or to its whole series: a date with an answer of its
/// own may keep it, and the next read tells.
fn put_answer(b: &mut Brief, id: &str, to: Response) -> bool {
    let own = b.id == id && b.answer.is_some();
    let series = b.series.as_deref() == Some(id) && b.answer == Some(Response::NeedsAction);
    let changes = (own || series) && b.answer != Some(to);
    if changes {
        b.answer = Some(to);
    }
    changes
}

impl Months {
    /// A row of the store. One that cannot be read counts as a month that
    /// could not be: it is read again, and still deleted when its time comes.
    pub(super) fn add_stored(&mut self, key: Key, bytes: &[u8]) {
        match serde_json::from_slice(bytes) {
            Ok(m) => drop(self.have.insert(key, m)),
            Err(_) => drop(self.refused.insert(key, 0)),
        }
    }

    pub(super) fn set_times(&mut self, times: &BTreeMap<String, i64>) {
        for (k, m) in &mut self.have {
            m.read_ms = times.get(&row(k)).copied().unwrap_or(m.read_ms);
        }
    }

    pub(super) fn times(&self) -> impl Iterator<Item = (String, i64)> + '_ {
        self.have.iter().map(|(k, m)| (row(k), m.read_ms))
    }

    pub fn get(&self, month: Date, calendar: &str) -> Option<&Month> {
        self.have.get(&(month, calendar.to_string()))
    }

    /// Whether the last try to read it failed: it must not look like a month
    /// without events.
    pub fn refused(&self, month: Date, calendar: &str) -> bool {
        self.refused.contains_key(&(month, calendar.to_string()))
    }

    /// Whether all of a time was read. A month read in another time zone has
    /// other edges: until it is read again, the days there were not.
    pub fn covers(&self, calendar: &str, from_ms: i64, to_ms: i64) -> bool {
        self.have.iter().any(|(k, m)| k.1 == calendar && m.from_ms <= from_ms && to_ms <= m.to_ms)
    }

    pub fn has(&self, id: &str) -> bool {
        self.have.values().any(|m| m.events.iter().any(|b| b.id == id))
    }

    /// Which of the months in `wanted` to read now, in that order.
    pub fn due(&self, wanted: &[Date], calendars: &[CalendarInfo], today: Date, zone: &TimeZone, now: i64) -> Vec<Want> {
        let (first, end) = range(today);
        let within = |since: i64, wait: i64| (0..wait).contains(&(now - since));
        let mut out: Vec<Want> = vec![];
        for month in wanted.iter().map(|d| d.first_of_month()).filter(|m| (first..end).contains(m)) {
            let (from_ms, to_ms) = (midnight(month, zone), midnight(month.saturating_add(1.month()), zone));
            let good = if to_ms <= now { OVER } else { HOUR };
            for c in calendars.iter().filter(|c| c.shown) {
                let key = (month, c.id.clone());
                let fresh = self.have.get(&key).is_some_and(|m| (m.from_ms, m.to_ms) == (from_ms, to_ms) && within(m.read_ms, good));
                let waits = self.refused.get(&key).is_some_and(|t| within(*t, AGAIN));
                if !fresh && !waits && !out.iter().any(|w| w.key == key) {
                    out.push(Want { key, from_ms, to_ms });
                }
            }
        }
        out
    }

    /// The person's Retry: those that failed need not wait.
    pub fn retry(&mut self) {
        self.refused.values_mut().for_each(|t| *t = 0);
    }

    /// Take in a month that came. The row to store, and whether what is shown
    /// changes.
    pub(crate) fn take(&mut self, came: Came) -> (Option<Row>, bool) {
        let Came { key, month, at } = came;
        let Some(mut month) = month else {
            return (None, self.refused.insert(key, at).is_none());
        };
        let was_refused = self.refused.remove(&key).is_some();
        self.put_said(Arc::make_mut(&mut month.events).as_mut_slice(), at);
        let same = self.have.get(&key).is_some_and(|m| m.events == month.events && (m.from_ms, m.to_ms) == (month.from_ms, month.to_ms));
        let row = (!same).then(|| self.row_of(&key, &month));
        self.have.insert(key, month);
        (row, !same || was_refused)
    }

    /// What was asked for at `asked` may not know the answers given since.
    fn put_said(&self, events: &mut [Brief], asked: i64) {
        for (id, (to, _)) in self.said.iter().filter(|(_, (_, given))| asked <= given + LAG) {
            for b in events.iter_mut() {
                put_answer(b, id, *to);
            }
        }
    }

    fn row_of(&self, key: &Key, m: &Month) -> Row {
        Row::new(row(key), Some(serde_json::to_vec(m).expect("plain data")))
    }

    fn change(&mut self, mut f: impl FnMut(&Key, &mut Month) -> bool) -> Vec<Row> {
        let keys: Vec<Key> = self.have.iter_mut().filter_map(|(k, m)| f(k, m).then(|| k.clone())).collect();
        keys.iter().map(|k| self.row_of(k, &self.have[k])).collect()
    }

    /// Google took an answer: the stored months say so at once.
    pub(super) fn answered(&mut self, id: &str, to: Response, now: i64) -> Vec<Row> {
        self.said.insert(id.into(), (to, now));
        self.change(|_, m| {
            let of = |b: &Brief| b.id == id || b.series.as_deref() == Some(id);
            m.events.iter().any(of) && Arc::make_mut(&mut m.events).iter_mut().fold(false, |any, b| put_answer(b, id, to) | any)
        })
    }

    /// What Google says now of one event that was opened: `None` when it is
    /// gone. A stored month never keeps the old one, but an answer given, or a
    /// month read, after it was asked for at `asked` is newer.
    pub(super) fn correct(&mut self, calendar: &str, id: &str, now_is: Option<&Event>, asked: i64, zone: &TimeZone) -> Vec<Row> {
        let mut new = now_is.map(Brief::of);
        self.put_said(new.as_mut_slice(), asked);
        let at = new.as_ref().and_then(|b| span(&b.when, zone));
        self.change(|k, m| {
            if k.1 != calendar || m.read_ms > asked {
                return false;
            }
            let there = m.events.iter().position(|b| b.id == id);
            let new = new.as_ref().filter(|_| at.is_some_and(|at| m.touches(at)));
            match (there, new) {
                (None, None) => return false,
                (Some(i), Some(b)) if m.events[i] == *b => return false,
                (Some(i), Some(b)) => Arc::make_mut(&mut m.events)[i] = b.clone(),
                (Some(i), None) => drop(Arc::make_mut(&mut m.events).remove(i)),
                (None, Some(b)) => Arc::make_mut(&mut m.events).push(b.clone()),
            }
            true
        })
    }

    /// Months that are over by the Mac's date go, without asking Google, and
    /// so do those of calendars no longer shown.
    pub(super) fn clear(&mut self, keep: impl Fn(&Key) -> bool) -> Vec<Row> {
        let mut gone: Vec<Key> = self.have.keys().chain(self.refused.keys()).filter(|k| !keep(k)).cloned().collect();
        gone.sort();
        gone.dedup();
        for k in &gone {
            self.have.remove(k);
            self.refused.remove(k);
        }
        gone.iter().map(|k| Row::new(row(k), None)).collect()
    }

    /// One calendar's events between two instants, each once. An event that
    /// touches two months is in both, and may have moved between their reads:
    /// the newest read of a time it touches decides whether it is there.
    pub fn events(&self, calendar: &str, from_ms: i64, to_ms: i64, zone: &TimeZone) -> Vec<Brief> {
        let mut months: Vec<&Month> = self.have.iter().filter(|(k, _)| k.1 == calendar).map(|(_, m)| m).collect();
        months.sort_by_key(|m| std::cmp::Reverse(m.read_ms));
        let (mut out, mut there): (Vec<Brief>, HashSet<&str>) = (vec![], HashSet::new());
        for (i, m) in months.iter().enumerate() {
            for b in m.events.iter() {
                let Some(at) = span(&b.when, zone) else { continue };
                let newer = months[..i].iter().any(|n| n.read_ms > m.read_ms && n.touches(at));
                if at.0 < to_ms && at.1 > from_ms && !newer && there.insert(&b.id) {
                    out.push(b.clone());
                }
            }
        }
        out
    }
}

/// Read months one after the other, each handed over as it comes. What one
/// calendar refuses is that month's own trouble; the rest ends the reading.
pub async fn read(api: &dyn CalendarApi, wants: Vec<Want>, now: i64, came: impl Fn(Came)) -> Option<CalendarError> {
    for Want { key, from_ms, to_ms } in wants {
        let month = match api.briefs(&key.1, from_ms, to_ms).await {
            Ok(events) => Some(Month { read_ms: now, from_ms, to_ms, events: Arc::new(events) }),
            // As in `agenda::read`: not logged in Google's words.
            Err(CalendarError::Other(_)) => {
                tracing::warn!("calendar: one month of one calendar not read");
                None
            }
            Err(e) => return Some(e),
        };
        came(Came { key, month, at: now });
    }
    None
}
