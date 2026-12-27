//! What Fini keeps of an account's calendars, and when each part is read
//! again (D178, D204): the list of calendars, and per calendar the events of
//! today and the next 7 days, and of the days after that up to day 30.
//!
//! Stored in the encrypted store, a row for each part, so a launch without a
//! connection has them. Past days go with the first read after midnight.

use fini_core::ids::AccountId;
use fini_provider::calendar::{CalendarApi, CalendarError, CalendarInfo, Event, Response, Upcoming, When};
use jiff::tz::TimeZone;
use jiff::ToSpan;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const DAY: i64 = 24 * 60 * 60_000;
/// How often the list of calendars and the later days are read again.
const HOURLY: i64 = 60 * 60_000;
/// Today and the next 7 days.
const NEAR_DAYS: i64 = 8;
/// Today and the next 30 days.
const ALL_DAYS: i64 = 31;

const LIST: &str = "calendar:list";
const EVENTS: &str = "calendar:events|";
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

/// The events of one calendar and range, as last read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Read {
    pub read_ms: i64,
    /// The end of the range that was asked for.
    pub to_ms: i64,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Listed {
    read_ms: i64,
    calendars: Vec<CalendarInfo>,
}

/// An account's calendars.
#[derive(Clone, Debug, Default)]
pub struct Agenda {
    listed: Option<Listed>,
    reads: BTreeMap<(Range, String), Read>,
    /// What an earlier version stored, until the first read.
    old: Option<Vec<Upcoming>>,
}

/// What to read of an account now, besides the near events of every calendar.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ask {
    /// The calendars as last listed; `None` to list them first.
    pub calendars: Option<Vec<CalendarInfo>>,
    /// The calendars whose later days are fresh enough.
    pub fresh: BTreeSet<String>,
}

/// What a read brought. A failure keeps what came before it.
#[derive(Debug, Default)]
pub struct Outcome {
    pub calendars: Option<Vec<CalendarInfo>>,
    pub reads: Vec<(Range, String, Read)>,
    /// Why it stopped early. One calendar that Google refuses is passed over
    /// and is no failure.
    pub failed: Option<CalendarError>,
}

fn fresh(now: i64, read_ms: i64) -> bool {
    // A clock set back must not stop the reads.
    (0..HOURLY).contains(&(now - read_ms))
}

impl Agenda {
    /// What the store holds. A row that cannot be read counts as not there:
    /// the next read replaces it.
    pub fn stored(account: &AccountId) -> Agenda {
        let mut a = Agenda::default();
        let Some(s) = crate::storage::installed() else { return a };
        let rows = s.store.state_with_prefix(account, "calendar:").unwrap_or_else(|e| {
            tracing::warn!(error = %e, "calendar: stored events not read");
            vec![]
        });
        for (key, bytes) in rows {
            if key == LIST {
                a.listed = serde_json::from_slice(&bytes).ok();
            } else if key == OLD {
                a.old = Some(serde_json::from_slice(&bytes).unwrap_or_default());
            } else if let (Some(k), Ok(r)) = (Range::of_row(&key), serde_json::from_slice(&bytes)) {
                a.reads.insert(k, r);
            }
        }
        a
    }

    pub fn calendars(&self) -> &[CalendarInfo] {
        self.listed.as_ref().map_or(&[], |l| &l.calendars)
    }

    pub fn read(&self, range: Range, calendar: &str) -> Option<&Read> {
        self.reads.get(&(range, calendar.to_string()))
    }

    pub fn ask(&self, now: i64) -> Ask {
        Ask {
            calendars: self.listed.as_ref().filter(|l| fresh(now, l.read_ms)).map(|l| l.calendars.clone()),
            // Its end is a midnight, so after the next one it is short of 30 days.
            fresh: self.reads.iter().filter(|((r, _), x)| *r == Range::Later && fresh(now, x.read_ms) && x.to_ms > now + (ALL_DAYS - 1) * DAY).map(|((_, c), _)| c.clone()).collect(),
        }
    }

    /// Take in what a read brought, and say which rows change.
    pub fn take(&mut self, out: Outcome, now: i64) -> Vec<(String, Option<Vec<u8>>)> {
        let mut rows = vec![];
        let json = |v: serde_json::Result<Vec<u8>>| Some(v.expect("plain data"));
        if let Some(calendars) = out.calendars {
            self.reads.retain(|(range, id), _| {
                let there = calendars.iter().any(|c| c.id == *id);
                if !there {
                    rows.push((range.row(id), None));
                }
                there
            });
            let listed = Listed { read_ms: now, calendars };
            rows.push((LIST.into(), json(serde_json::to_vec(&listed))));
            self.listed = Some(listed);
        }
        if !out.reads.is_empty() && self.old.take().is_some() {
            rows.push((OLD.into(), None));
        }
        for (range, id, read) in out.reads {
            rows.push((range.row(&id), json(serde_json::to_vec(&read))));
            self.reads.insert((range, id), read);
        }
        rows
    }

    /// The timed events that may remind: those of the calendars the account
    /// owns, earliest first. A calendar someone else shares holds their
    /// meetings, and one the user is invited to is on their own calendar too.
    /// A meeting on two of the user's calendars is here twice; the mark of its
    /// reminder makes it remind once.
    pub fn upcoming(&self) -> Vec<Upcoming> {
        if let Some(old) = &self.old {
            return old.clone();
        }
        let owned = self.calendars().iter().filter(|c| c.owned).filter_map(|c| self.read(Range::Near, &c.id));
        let mut out: Vec<Upcoming> = owned.flat_map(|r| r.events.iter().filter_map(upcoming)).collect();
        out.sort_by(|a, b| (a.start_ms, &a.id).cmp(&(b.start_ms, &b.id)));
        out
    }
}

/// `None` for an all-day event: it never reminds.
fn upcoming(e: &Event) -> Option<Upcoming> {
    let When::At { start_ms, end_ms, .. } = e.when else { return None };
    let answer = e.answer();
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

/// Read what `ask` wants, one call after the other: the near events of every
/// calendar first, for they remind.
pub async fn read(api: &dyn CalendarApi, ask: Ask, now: i64, zone: &TimeZone) -> Outcome {
    let mut out = Outcome::default();
    let calendars = match ask.calendars {
        Some(c) => c,
        None => match api.calendars().await {
            Ok(c) => out.calendars.insert(c).clone(),
            Err(e) => return Outcome { failed: Some(e), ..out },
        },
    };
    let [from, week, end] = [0, NEAR_DAYS, ALL_DAYS].map(|d| midnight(now, d, zone));
    for (range, from_ms, to_ms) in [(Range::Near, from, week), (Range::Later, week, end)] {
        for c in calendars.iter().filter(|c| range == Range::Near || !ask.fresh.contains(&c.id)) {
            match api.events(&c.id, from_ms, to_ms).await {
                Ok(events) => out.reads.push((range, c.id.clone(), Read { read_ms: now, to_ms, events })),
                // This calendar's own trouble, such as one no longer shared.
                Err(CalendarError::Other(why)) => tracing::warn!(why, "calendar: one calendar not read"),
                Err(e) => return Outcome { failed: Some(e), ..out },
            }
        }
    }
    out
}
