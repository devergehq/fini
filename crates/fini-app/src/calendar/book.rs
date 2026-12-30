//! The days the Calendar view shows (REQ-WIN-28, D204): the events of every
//! account put together, each meeting once, on each day it touches.
//!
//! A [`Book`] is made beside the window whenever the events change; the view
//! only picks from it ([`Shown`], [`grid`]). Nothing here reads a clock.

use super::agenda::{Agenda, Range, NEAR_DAYS};
use super::months;
use fini_core::ids::AccountId;
use fini_provider::calendar::{Event, Response, When};
use gpui::SharedString;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Today and the next 30 days.
pub const DAYS: usize = 31;
const HOUR: i64 = 60 * 60_000;
const MIN: i64 = 60_000;

/// An account whose calendar is on, in the order of Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    pub name: String,
    pub color: u8,
}

/// One calendar's copy of a meeting. Cheap: the events are shared.
#[derive(Clone, Debug)]
pub struct Copy {
    /// Position in [`Book::accounts`].
    pub account: usize,
    pub calendar: Arc<str>,
    pub primary: bool,
    pub owned: bool,
    events: Arc<Vec<Event>>,
    at: usize,
    /// Answered in Fini since the read.
    said: Option<Response>,
    /// Of a month: Google has more of it than Fini keeps ([`fini_provider::calendar::Brief`]).
    pub brief: bool,
}

impl Copy {
    pub fn event(&self) -> &Event {
        &self.events[self.at]
    }

    /// The user's own answer. Fini answers on the primary calendar only, and
    /// not for an event the account organises; on a shared calendar the answer
    /// is someone else's.
    pub fn answer(&self) -> Option<Response> {
        let e = self.event();
        e.answer().filter(|_| self.primary && !e.mine).map(|a| self.said.unwrap_or(a))
    }
}

/// A meeting, however many of the user's calendars have it.
#[derive(Clone, Debug)]
pub struct Entry {
    /// The user's own calendars first, then as the accounts are in Settings.
    pub copies: Vec<Copy>,
    pub title: SharedString,
    pub start_ms: i64,
    pub end_ms: i64,
    /// In the all-day band: a date, or a day or longer.
    pub band: bool,
    /// Has a start on the clock.
    pub timed: bool,
    accounts: u64,
}

/// When it is, whether it has a start on the clock, and whether it is in the
/// all-day band. `None` for dates that are none.
fn time(e: &Event, zone: &TimeZone) -> Option<(i64, i64, bool, bool)> {
    let (start_ms, end_ms, timed) = match &e.when {
        When::At { start_ms, end_ms, .. } => (*start_ms, *end_ms.max(start_ms), true),
        When::Days { from, to } => {
            let (from, to) = (from.parse::<Date>().ok()?, to.parse::<Date>().ok()?);
            // The last day is not included; one day at least.
            let to = to.max(from.checked_add(1.day()).unwrap_or(from));
            (midnight(from, zone), midnight(to, zone), false)
        }
    };
    Some((start_ms, end_ms, timed, !timed || end_ms - start_ms >= 24 * HOUR))
}

fn title(e: &Event) -> SharedString {
    let title = e.title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() { "(No title)".into() } else { title.into() }
}

impl Entry {
    /// The same meeting as Google says it is now, for one of its copies. The
    /// answer stays the one the days show: it may be newer.
    pub fn told(&self, copy: usize, e: Event, answer: Option<Response>, zone: &TimeZone) -> Entry {
        let mut out = self.clone();
        if let Some((start_ms, end_ms, timed, band)) = time(&e, zone) {
            (out.start_ms, out.end_ms, out.timed, out.band) = (start_ms, end_ms, timed, band);
        }
        out.title = title(&e);
        let c = &mut out.copies[copy];
        (c.said, c.brief, c.at, c.events) = (answer, false, 0, Arc::new(vec![e]));
        out
    }

    /// The copy that gives the colour while only the accounts in `shown` are.
    pub fn copy(&self, shown: Accounts) -> &Copy {
        self.copies.iter().find(|c| shown.has(c.account)).unwrap_or(&self.copies[0])
    }

    /// What is still to be answered comes before what was.
    pub fn answer(&self, shown: Accounts) -> Option<Response> {
        let mut all = self.copies.iter().filter(|c| shown.has(c.account)).filter_map(Copy::answer);
        let first = all.next()?;
        Some(if all.any(|a| a == Response::NeedsAction) { Response::NeedsAction } else { first })
    }
}

/// A set of accounts, by position in [`Book::accounts`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accounts(u64);

impl Accounts {
    pub const ALL: Accounts = Accounts(u64::MAX);

    pub fn of(shown: impl IntoIterator<Item = usize>) -> Accounts {
        Accounts(shown.into_iter().fold(0, |m, i| m | bit(i)))
    }

    pub fn has(self, i: usize) -> bool {
        self.0 & bit(i) != 0
    }
}

fn bit(i: usize) -> u64 {
    1 << (i % 64)
}

/// A meeting on one day.
#[derive(Clone, Debug)]
pub struct Item {
    /// Position in [`Book::entries`].
    pub entry: usize,
    /// `10:30 – 11:30`, `1:00 – 2:00 pm`, `From 10:00 pm`, `All day`.
    pub time: SharedString,
    /// Within the day.
    pub start_ms: i64,
    pub end_ms: i64,
}

#[derive(Clone, Debug)]
pub struct Day {
    pub date: Date,
    /// From local midnight to local midnight: 23 to 25 hours.
    pub start_ms: i64,
    pub end_ms: i64,
    /// All-day ones first, then by start.
    pub items: Vec<Item>,
    /// Before last month or after the third month ahead: never read.
    pub outside: bool,
    /// The accounts of which a calendar has not been read for this day.
    unread: u64,
}

impl Day {
    /// It may have events that Fini does not know: it must not look free.
    pub fn is_unread(&self, shown: Accounts) -> bool {
        self.unread & shown.0 != 0
    }
}

/// An invite without an answer.
#[derive(Clone, Debug)]
struct Ask {
    entry: usize,
    copy: usize,
    /// The same for every date of a series.
    group: usize,
}

#[derive(Clone, Debug)]
pub struct Book {
    pub accounts: Vec<Account>,
    pub zone: TimeZone,
    pub days: Vec<Day>,
    /// By start.
    pub entries: Vec<Entry>,
    asks: Vec<Ask>,
}

impl Default for Book {
    fn default() -> Book {
        Book { accounts: vec![], zone: TimeZone::UTC, days: vec![], entries: vec![], asks: vec![] }
    }
}

fn zoned(ms: i64, zone: &TimeZone) -> Zoned {
    Timestamp::from_millisecond(ms).unwrap_or_default().to_zoned(zone.clone())
}

pub fn date(now: i64, zone: &TimeZone) -> Date {
    zoned(now, zone).date()
}

fn midnight(d: Date, zone: &TimeZone) -> i64 {
    d.to_zoned(zone.clone()).map_or(0, |z| z.timestamp().as_millisecond())
}

/// `9:05`, and whether it is after noon.
fn clock(ms: i64, zone: &TimeZone) -> (String, bool) {
    let z = zoned(ms, zone);
    let h = z.hour() % 12;
    (format!("{}:{:02}", if h == 0 { 12 } else { h }, z.minute()), z.hour() >= 12)
}

/// `9:05`, as the now line and the grid say it.
pub fn short_clock(ms: i64, zone: &TimeZone) -> String {
    clock(ms, zone).0
}

/// `9:05 am`
pub fn full_clock(ms: i64, zone: &TimeZone) -> String {
    let (t, pm) = clock(ms, zone);
    format!("{t} {}", if pm { "pm" } else { "am" })
}

/// When events were read: `9:58 am`, and another day by its name, `yesterday,
/// 9:58 am` or `Mon 21 Dec, 9:58 am`.
pub fn as_of(ms: i64, now: i64, zone: &TimeZone) -> String {
    let (day, time) = (date(ms, zone), full_clock(ms, zone));
    match (date(now, zone) - day).get_days() {
        0 => time,
        1 => format!("yesterday, {time}"),
        _ => format!("{}, {time}", day.strftime("%a %-d %b")),
    }
}

/// The frame's times: `9:00 – 9:30`, `1:00 – 2:00 pm`; the first is named too
/// when the two are on different sides of noon.
pub fn span(start: i64, end: i64, zone: &TimeZone) -> String {
    let ((a, a_pm), (b, b_pm)) = (clock(start, zone), clock(end, zone));
    match (a_pm, b_pm) {
        _ if end <= start => full_clock(start, zone),
        (false, false) => format!("{a} – {b}"),
        (true, true) => format!("{a} – {b} pm"),
        (false, true) => format!("{a} am – {b} pm"),
        (true, false) => format!("{a} pm – {b} am"),
    }
}

/// The same with am or pm always: `10:30 – 11:30 am`.
pub fn full_span(start: i64, end: i64, zone: &TimeZone) -> String {
    let s = span(start, end, zone);
    if s.ends_with('m') { s } else { format!("{s} am") }
}

/// Which copies of one calendar count: both ranges hold an event that crosses
/// from one to the other, and the later days are read less often, so for what
/// begins in the near days the near read decides.
fn of_calendar<'a>(a: &'a Agenda, id: &str, zone: &TimeZone) -> Vec<(&'a Arc<Vec<Event>>, usize, i64)> {
    let (near, later) = (a.read(Range::Near, id), a.read(Range::Later, id));
    let mut out: Vec<_> = near.iter().flat_map(|r| (0..r.events.len()).map(|i| (&r.events, i, r.read_ms))).collect();
    let known: HashSet<&str> = out.iter().map(|(v, i, _)| v[*i].id.as_str()).collect();
    let begins = |e: &Event| match &e.when {
        When::At { start_ms, .. } => *start_ms,
        When::Days { from, .. } => from.parse().map_or(0, |d| midnight(d, zone)),
    };
    let more: Vec<_> = later
        .iter()
        .flat_map(|r| (0..r.events.len()).map(|i| (&r.events, i, r.read_ms)))
        .filter(|(v, i, _)| !known.contains(v[*i].id.as_str()) && near.is_none_or(|n| begins(&v[*i]) >= n.to_ms))
        .collect();
    out.extend(more);
    out
}

/// The time that the near and the later days of a calendar cover together.
fn covered(a: &Agenda, id: &str, zone: &TimeZone, today: Date) -> Option<(i64, i64)> {
    let near = a.read(Range::Near, id)?;
    // The near days may have been read before midnight: then they have yesterday.
    let first = Timestamp::from_millisecond(near.to_ms).ok().and_then(|t| t.to_zoned(zone.clone()).date().checked_sub(NEAR_DAYS.days()).ok());
    let from = first.map_or(today, |d| d.min(today));
    Some((midnight(from, zone), a.read(Range::Later, id).map_or(near.to_ms, |r| r.to_ms.max(near.to_ms))))
}

impl Book {
    /// Agenda's days: today and the next 30.
    pub fn new(accounts: Vec<(Account, Agenda)>, zone: TimeZone, today: Date, declined: bool) -> Book {
        let dates: Vec<Date> = (0..=DAYS as i64).filter_map(|n| today.checked_add(n.days()).ok()).collect();
        Book::over(accounts, zone, today, &dates, declined, false)
    }

    /// The days of Week and Month: whole weeks around the months they reach.
    pub fn wide(accounts: Vec<(Account, Agenda)>, zone: TimeZone, today: Date, declined: bool, first: Weekday) -> Book {
        let (from, end) = months::range(today);
        let from = week_of(from, first);
        let end = week_of(end.yesterday().unwrap_or(end), first).saturating_add(7.days());
        let dates: Vec<Date> = (0..).map_while(|n: i64| from.checked_add(n.days()).ok()).take_while(|d| *d <= end).collect();
        Book::over(accounts, zone, today, &dates, declined, true)
    }

    /// Put the accounts' events together, for the days from the first of
    /// `dates` up to the last, which is not one of them. This takes time: not
    /// on the window's thread. `declined`: with the events the user declined.
    /// `months`: with what Fini has of whole months; Agenda goes without.
    fn over(accounts: Vec<(Account, Agenda)>, zone: TimeZone, today: Date, dates: &[Date], declined: bool, months: bool) -> Book {
        let range = months::range(today);
        let starts: Vec<i64> = dates.iter().map(|d| midnight(*d, &zone)).collect();
        let (first, end) = (starts[0], *starts.last().expect("a day"));

        let mut entries: Vec<Entry> = vec![];
        let mut met: HashMap<(String, String), usize> = HashMap::new();
        for (n, (_, agenda)) in accounts.iter().enumerate() {
            for c in agenda.calendars().iter().filter(|c| c.shown) {
                let calendar: Arc<str> = c.id.as_str().into();
                let near = of_calendar(agenda, &c.id, &zone);
                // Where Agenda's days have been read they decide: they are read
                // more often, and a meeting that left them is not in both.
                let known: HashSet<&str> = near.iter().map(|(v, i, _)| v[*i].id.as_str()).collect();
                let apart = |e: &Event| {
                    let touches = |(from, to)| time(e, &zone).is_some_and(|(start, end, ..)| start < to && end.max(start + 1) > from);
                    !known.contains(e.id.as_str()) && !covered(agenda, &c.id, &zone, today).is_some_and(touches)
                };
                let far = if months { agenda.months().events(&c.id, first, end, &zone) } else { vec![] };
                let far = Arc::new(far.iter().map(fini_provider::calendar::Brief::event).filter(apart).collect::<Vec<_>>());
                // The months know the answers given since.
                let far = (0..far.len()).map(|i| (&far, i, i64::MAX));
                for (events, at, read_ms) in near.iter().copied().chain(far) {
                    let e = &events[at];
                    let Some((start_ms, end_ms, timed, band)) = time(e, &zone) else { continue };
                    if start_ms >= end || end_ms.max(start_ms + 1) <= first {
                        continue;
                    }
                    let copy = Copy { account: n, calendar: calendar.clone(), primary: c.primary, owned: c.owned, events: events.clone(), at, said: agenda.said(e, read_ms), brief: read_ms == i64::MAX };
                    // The same date of the same meeting on another calendar.
                    let key = (e.ical_uid.clone(), if timed { start_ms.to_string() } else { format!("{:?}", e.when) });
                    let same = met.get(&key).filter(|i| !e.ical_uid.is_empty() && !entries[**i].copies.iter().any(|c| c.account == n && c.calendar == calendar));
                    if let Some(i) = same {
                        entries[*i].accounts |= bit(n);
                        entries[*i].copies.push(copy);
                        continue;
                    }
                    met.insert(key, entries.len());
                    entries.push(Entry { copies: vec![copy], title: title(e), start_ms, end_ms, band, timed, accounts: bit(n) });
                }
            }
        }
        for e in &mut entries {
            e.copies.sort_by_key(|c| (!c.owned, c.account, !c.primary));
        }
        if !declined {
            // On two accounts it goes once both said no.
            entries.retain(|e| {
                let mut answers = e.copies.iter().filter_map(Copy::answer).peekable();
                answers.peek().is_none() || answers.any(|a| a != Response::Declined)
            });
        }
        entries.sort_by(|a, b| (a.start_ms, a.end_ms, &a.title).cmp(&(b.start_ms, b.end_ms, &b.title)));

        // What was read of each shown calendar. One that Google refuses for
        // today too is passed over, as in Agenda.
        let mut read = vec![];
        for (n, (_, agenda)) in accounts.iter().enumerate() {
            let any = agenda.read_at().is_some();
            let all = agenda.calendars().iter().filter(|c| c.shown).map(|c| (c.id.as_str(), covered(agenda, &c.id, &zone, today)));
            read.push((n, agenda, all.filter(|(_, near)| near.is_some() || !any).collect::<Vec<_>>()));
        }
        let unread = |from: i64, to: i64| {
            let known = |agenda: &Agenda, id: &str, near: &Option<(i64, i64)>| near.is_some_and(|n| n.0 <= from && to <= n.1) || months && agenda.months().covers(id, from, to);
            let of = read.iter().filter(|(_, agenda, all)| agenda.calendars().is_empty() || !all.iter().all(|(id, near)| known(agenda, id, near)));
            of.fold(0, |m, (n, ..)| m | bit(*n))
        };
        let day = |(d, s): (&Date, &[i64])| {
            let outside = !(range.0..range.1).contains(d);
            Day { date: *d, start_ms: s[0], end_ms: s[1], items: vec![], outside, unread: if outside { 0 } else { unread(s[0], s[1]) } }
        };
        let mut days: Vec<Day> = dates.iter().zip(starts.windows(2)).map(day).collect();
        for (n, e) in entries.iter().enumerate() {
            // One that ends at midnight is not on the day that begins there.
            let from = starts.partition_point(|s| *s <= e.start_ms).saturating_sub(1);
            for day in days[from..].iter_mut().take_while(|d| d.start_ms < e.end_ms.max(e.start_ms + 1)) {
                let (starts_here, ends_here) = (e.start_ms >= day.start_ms, e.end_ms <= day.end_ms);
                let time = match (starts_here, ends_here) {
                    _ if e.band => "All day".into(),
                    (true, true) => span(e.start_ms, e.end_ms, &zone),
                    (true, false) => format!("From {}", full_clock(e.start_ms, &zone)),
                    (false, _) => format!("Until {}", full_clock(e.end_ms, &zone)),
                };
                day.items.push(Item { entry: n, time: time.into(), start_ms: e.start_ms.max(day.start_ms), end_ms: e.end_ms.min(day.end_ms) });
            }
        }
        for d in &mut days {
            d.items.sort_by_key(|i| !entries[i.entry].band);
        }

        let mut groups: HashMap<(usize, &str), usize> = HashMap::new();
        let mut asks = vec![];
        for (entry, e) in entries.iter().enumerate() {
            for (copy, c) in e.copies.iter().enumerate().filter(|(_, c)| !c.brief && c.answer() == Some(Response::NeedsAction)) {
                let (next, ev) = (groups.len(), c.event());
                let group = *groups.entry((c.account, ev.series.as_deref().unwrap_or(&ev.id))).or_insert(next);
                asks.push(Ask { entry, copy, group });
            }
        }
        Book { accounts: accounts.into_iter().map(|a| a.0).collect(), zone, days, entries, asks }
    }

    /// The invites with no answer whose meeting is not over, a series once,
    /// by its next date: (entry, copy), the earliest first.
    pub fn asks(&self, now: i64, shown: Accounts) -> Vec<(usize, usize)> {
        let mut seen = HashSet::new();
        self.asks
            .iter()
            .filter(|a| self.entries[a.entry].end_ms > now && shown.has(self.entries[a.entry].copies[a.copy].account) && seen.insert(a.group))
            .map(|a| (a.entry, a.copy))
            .collect()
    }

    /// The user's next meeting: on a calendar of theirs, and not declined.
    pub fn next(&self, now: i64, shown: Accounts) -> Option<&Entry> {
        let from = self.entries.partition_point(|e| e.start_ms <= now);
        self.entries[from..].iter().find(|e| e.timed && e.copies.iter().any(|c| c.owned && shown.has(c.account)) && e.answer(shown) != Some(Response::Declined))
    }

    pub fn is_shown(&self, i: &Item, shown: Accounts) -> bool {
        self.entries[i.entry].accounts & shown.0 != 0
    }

    /// Today, or `None` before the first read and in a book of yesterday's.
    pub fn day_of(&self, ms: i64) -> Option<usize> {
        self.days.iter().position(|d| (d.start_ms..d.end_ms).contains(&ms))
    }
}

/// The first day of the week that `d` is in.
pub fn week_of(d: Date, first: Weekday) -> Date {
    d.saturating_sub(i64::from(d.weekday().since(first)).days())
}

/// An event of the week's all-day band, from one column to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Band {
    /// (day, item) in the first of its days that the week has.
    pub at: (usize, usize),
    pub from: usize,
    /// The last column, included.
    pub to: usize,
    pub lane: usize,
}

/// A week, laid out.
#[derive(Clone, Debug, Default)]
pub struct Week {
    pub bands: Vec<Band>,
    /// Each day's timed events.
    pub blocks: Vec<Vec<Block>>,
    /// Each event once, on its first day here: in this order by the arrow keys.
    pub order: Vec<(usize, usize)>,
}

impl Week {
    pub fn new(b: &Book, days: std::ops::Range<usize>, shown: Accounts) -> Week {
        let mut out = Week { blocks: days.clone().map(|d| grid(b, d, shown)).collect(), ..Week::default() };
        let mut met = HashSet::new();
        // Until which column each lane is taken.
        let mut lanes: Vec<usize> = vec![];
        for (column, day) in days.clone().enumerate() {
            for (n, i) in b.days[day].items.iter().enumerate().filter(|(_, i)| b.is_shown(i, shown)) {
                if !met.insert(i.entry) {
                    continue;
                }
                out.order.push((day, n));
                let e = &b.entries[i.entry];
                if e.band {
                    let to = column + b.days[day + 1..days.end].iter().take_while(|d| d.start_ms < e.end_ms).count();
                    let lane = lanes.iter().position(|t| *t <= column).unwrap_or(lanes.len());
                    lanes.resize(lanes.len().max(lane + 1), 0);
                    lanes[lane] = to + 1;
                    out.bands.push(Band { at: (day, n), from: column, to, lane });
                }
            }
        }
        out
    }

    pub fn lanes(&self) -> usize {
        self.bands.iter().map(|b| b.lane + 1).max().unwrap_or(0)
    }
}

/// A month in whole weeks, laid out.
#[derive(Clone, Debug, Default)]
pub struct Month {
    /// The days on screen, whole weeks.
    pub days: std::ops::Range<usize>,
    /// Each day's items, as the list has them.
    pub cells: Vec<Vec<usize>>,
    /// Each event once, on its first day here: in this order by the arrow keys.
    pub order: Vec<(usize, usize)>,
}

/// The weeks of the month that `day` is in. The book begins with a week's first day.
pub fn weeks_of_month(b: &Book, day: usize) -> std::ops::Range<usize> {
    let date = b.days[day].date;
    let first = day.saturating_sub(date.day() as usize - 1);
    let last = day + (date.days_in_month() - date.day()) as usize;
    first / 7 * 7..((last / 7 + 1) * 7).min(b.days.len())
}

impl Month {
    pub fn new(b: &Book, days: std::ops::Range<usize>, shown: Accounts) -> Month {
        let cells: Vec<Vec<usize>> = days.clone().map(|d| b.days[d].items.iter().enumerate().filter(|(_, i)| b.is_shown(i, shown)).map(|(n, _)| n).collect()).collect();
        let mut met = HashSet::new();
        let all = days.clone().zip(&cells).flat_map(|(d, items)| items.iter().map(move |n| (d, *n)));
        let order = all.filter(|(d, n)| met.insert(b.days[*d].items[*n].entry)).collect();
        Month { days, cells, order }
    }
}

/// Of a day's `items` as many as `lines` have room for, and how many are left
/// for "+ N more", which takes a line itself.
pub fn in_cell(items: &[usize], lines: usize) -> (&[usize], usize) {
    let seen = if items.len() <= lines { items.len() } else { lines.saturating_sub(1) };
    (&items[..seen], items.len() - seen)
}

/// A line of the agenda list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    Day(usize),
    AllDay { day: usize, item: usize },
    Event { day: usize, item: usize, overlaps: bool },
    Now,
}

impl Line {
    /// The frame's heights.
    pub fn height(self) -> f32 {
        match self {
            Line::Day(_) => 33.,
            Line::AllDay { .. } => 31.,
            Line::Event { .. } => 45.,
            Line::Now => 17.,
        }
    }

    pub fn item(self) -> Option<(usize, usize)> {
        match self {
            Line::AllDay { day, item } | Line::Event { day, item, .. } => Some((day, item)),
            _ => None,
        }
    }
}

/// The agenda list's lines, and where each begins.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub lines: Vec<Line>,
    pub tops: Vec<f32>,
    pub height: f32,
}

impl Shown {
    /// The list of `days`. A day without events is left out, but not today.
    pub fn new(b: &Book, days: std::ops::Range<usize>, shown: Accounts, now: i64) -> Shown {
        Shown::with(b, days, None, shown, now)
    }

    /// The same, with the day `keep` in it also when it has no events.
    pub fn with(b: &Book, days: impl IntoIterator<Item = usize>, keep: Option<usize>, shown: Accounts, now: i64) -> Shown {
        let mut out = Shown::default();
        for n in days {
            let Some(day) = b.days.get(n) else { break };
            let today = (day.start_ms..day.end_ms).contains(&now);
            let items: Vec<usize> = (0..day.items.len()).filter(|i| b.is_shown(&day.items[*i], shown)).collect();
            if items.is_empty() && !today && keep != Some(n) {
                continue;
            }
            out.lines.push(Line::Day(n));
            let (mut until, mut marked) = (i64::MIN, !today);
            for item in items {
                let i = &day.items[item];
                if b.entries[i.entry].band {
                    out.lines.push(Line::AllDay { day: n, item });
                    continue;
                }
                if !marked && i.start_ms > now {
                    out.lines.push(Line::Now);
                    marked = true;
                }
                out.lines.push(Line::Event { day: n, item, overlaps: i.start_ms < until });
                until = until.max(i.end_ms);
            }
            if !marked {
                out.lines.push(Line::Now);
            }
        }
        for l in &out.lines {
            out.tops.push(out.height);
            out.height += l.height();
        }
        out
    }

    /// The lines that touch `from..to`.
    pub fn within(&self, from: f32, to: f32) -> std::ops::Range<usize> {
        let first = self.tops.partition_point(|t| *t <= from).saturating_sub(1);
        first..self.tops.partition_point(|t| *t < to).max(first)
    }
}

/// An event in the day grid: its column of `columns` beside the ones it
/// overlaps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    pub item: usize,
    pub column: usize,
    pub columns: usize,
}

/// What a short event takes in the grid at least, so that it can be read.
pub const SHORTEST: i64 = 20 * MIN;

/// The day's timed events in columns.
pub fn grid(b: &Book, day: usize, shown: Accounts) -> Vec<Block> {
    let Some(d) = b.days.get(day) else { return vec![] };
    let mut out: Vec<Block> = vec![];
    // Where the group of events that overlap each other begins in `out`, and
    // until when each of its columns is taken.
    let (mut group, mut taken): (usize, Vec<i64>) = (0, vec![]);
    let close = |out: &mut Vec<Block>, from: usize, columns: usize| out[from..].iter_mut().for_each(|b| b.columns = columns);
    for (item, i) in d.items.iter().enumerate().filter(|(_, i)| !b.entries[i.entry].band && b.is_shown(i, shown)) {
        if taken.iter().all(|t| *t <= i.start_ms) {
            close(&mut out, group, taken.len());
            (group, taken) = (out.len(), vec![]);
        }
        let end = i.end_ms.max(i.start_ms + SHORTEST);
        let column = taken.iter().position(|t| *t <= i.start_ms).unwrap_or(taken.len());
        match taken.get_mut(column) {
            Some(t) => *t = end,
            None => taken.push(end),
        }
        out.push(Block { item, column, columns: 1 });
    }
    close(&mut out, group, taken.len());
    out
}

/// The hours of a day with their names: a day that puts the clocks back has
/// one of them twice, one that puts them forward leaves one out.
pub fn hours(d: &Day, zone: &TimeZone) -> Vec<(i64, String)> {
    (0..)
        .map(|n| d.start_ms + n * HOUR)
        .take_while(|ms| *ms < d.end_ms)
        .map(|ms| {
            let h = zoned(ms, zone).hour();
            (ms, format!("{} {}", if h % 12 == 0 { 12 } else { h % 12 }, if h < 12 { "am" } else { "pm" }))
        })
        .collect()
}

/// How far down the grid a time is, with `hour` points for an hour.
pub fn offset(d: &Day, ms: i64, hour: f32) -> f32 {
    (ms - d.start_ms) as f32 / HOUR as f32 * hour
}

/// How far down a week's grid a time of the day is. Its days share one scale,
/// so where the clocks change the time on the clock counts, not the hours since
/// midnight.
pub fn by_clock(d: &Day, ms: i64, zone: &TimeZone, hour: f32) -> f32 {
    if ms >= d.end_ms {
        return 24. * hour;
    }
    let t = zoned(ms, zone);
    (f32::from(t.hour()) + f32::from(t.minute()) / 60.) * hour
}

/// Where an event of a day begins in a week's grid, and how high it is.
pub fn in_week(d: &Day, i: &Item, zone: &TimeZone, hour: f32) -> (f32, f32) {
    let (from, to) = (by_clock(d, i.start_ms, zone, hour), by_clock(d, i.end_ms, zone, hour));
    (from, (to - from).max(SHORTEST as f32 / HOUR as f32 * hour))
}

/// `in 25 min`, `in 2 h`, and by its day when it is not today's.
pub fn how_soon(start: i64, now: i64, zone: &TimeZone) -> String {
    let (today, day) = (date(now, zone), date(start, zone));
    let mins = (start - now + MIN - 1).div_euclid(MIN);
    match (day - today).get_days() {
        0 if mins < 60 => format!("in {mins} min"),
        0 if mins % 60 == 0 => format!("in {} h", mins / 60),
        0 => format!("in {} h {} min", mins / 60, mins % 60),
        1 => "tomorrow".into(),
        2..=6 => day.strftime("%A").to_string(),
        _ => day.strftime("%a %-d %b").to_string(),
    }
}

/// A meeting service, long and short: (`Google Meet`, `Meet`).
fn service(e: &Event) -> Option<(&str, &str)> {
    let name = e.join.as_ref()?.0.as_str();
    Some(match name {
        "Teams meeting" => ("Microsoft Teams", "Teams"),
        "Google Meet" => ("Google Meet", "Meet"),
        n => (n, n),
    })
}

fn place(e: &Event) -> Option<&str> {
    e.location.lines().map(str::trim).find(|l| !l.is_empty())
}

/// Where it is: the meeting service, else the place.
pub fn at(e: &Event) -> Option<&str> {
    service(e).map(|s| s.0).or_else(|| place(e))
}

/// The same, as short as the grid needs it.
pub fn at_short(e: &Event) -> Option<&str> {
    service(e).map(|s| s.1).or_else(|| place(e))
}

/// Who invites; nobody when it is the calendar's own event.
pub fn organiser(e: &Event) -> Option<&str> {
    let p = &e.organizer;
    Some(if p.name.trim().is_empty() { p.address.trim() } else { p.name.trim() }).filter(|n| !e.mine && !n.is_empty())
}

/// The second line of an event in the list. One with a tag says first who asks.
pub fn about(e: &Event, tagged: bool, overlaps: bool) -> String {
    let people = match e.guests.len() {
        0 | 1 => None,
        n => Some(format!("{n} people")),
    };
    let who = organiser(e).map(str::to_string);
    let parts = match tagged {
        true => [who, at_short(e).map(str::to_string)],
        false if overlaps => [at(e).map(str::to_string), Some("overlaps".into())],
        false => [at(e).map(str::to_string), who.or(people)],
    };
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

#[cfg(test)]
mod tests {
    use super::super::agenda::{Outcome, Part, Read};
    use super::*;
    use fini_provider::calendar::{CalendarInfo, Guest, Person};

    fn melbourne() -> TimeZone {
        TimeZone::get("Australia/Melbourne").unwrap()
    }

    fn ms(s: &str) -> i64 {
        s.parse::<Timestamp>().unwrap().as_millisecond()
    }

    fn event(id: &str, start: &str, end: &str) -> Event {
        let when = match start.len() {
            10 => When::Days { from: start.into(), to: end.into() },
            _ => When::At { start_ms: ms(start), end_ms: ms(end), zone: None },
        };
        Event { id: id.into(), ical_uid: format!("{id}@x"), series: None, when, title: id.into(), location: String::new(), description: String::new(), organizer: Person::default(), mine: true, guests: vec![], guests_omitted: false, join: None, link: None }
    }

    fn asked(mut e: Event, answer: Response) -> Event {
        e.mine = false;
        e.guests = vec![Guest { person: Person::default(), answer, organizer: false, optional: false, me: true }];
        e
    }

    fn calendar(id: &str, primary: bool) -> CalendarInfo {
        CalendarInfo { id: id.into(), name: id.into(), primary, owned: primary, shown: true }
    }

    /// (range, calendar, read at, up to, events)
    type Came<'a> = (Range, &'a str, i64, i64, Vec<Event>);

    fn agenda(calendars: Vec<CalendarInfo>, reads: Vec<Came>) -> Agenda {
        let mut a = Agenda::default();
        let reads = reads.into_iter().map(|(r, c, read_ms, to_ms, e)| Part::new(r, c, Read { read_ms, to_ms, events: Arc::new(e) }, None)).collect();
        a.take(Outcome { calendars: Some(calendars), reads, failed: None }, 0);
        a
    }

    fn own(events: Vec<Event>) -> Agenda {
        agenda(vec![calendar("primary", true)], vec![(Range::Near, "primary", 1, i64::MAX, events)])
    }

    fn book(all: Vec<Agenda>, today: &str, declined: bool) -> Book {
        let account = |n: usize| Account { id: AccountId::new(format!("a{n}")), name: format!("A{n}"), color: n as u8 + 1 };
        Book::new(all.into_iter().enumerate().map(|(n, a)| (account(n), a)).collect(), melbourne(), today.parse().unwrap(), declined)
    }

    /// Day by day: `title time`.
    fn lines(b: &Book) -> Vec<(usize, String)> {
        b.days.iter().enumerate().flat_map(|(n, d)| d.items.iter().map(move |i| (n, format!("{} {}", b.entries[i.entry].title, i.time)))).collect()
    }

    fn said(v: &[(usize, &str)]) -> Vec<(usize, String)> {
        v.iter().map(|(n, s)| (*n, s.to_string())).collect()
    }

    #[test]
    fn win_28_an_event_across_the_end_of_day_7_shows_once() {
        // Today is 22 Dec: the near days end with the 29th, at 13:00 UTC.
        let edge = ms("2026-12-29T13:00:00Z");
        let over = event("late", "2026-12-29T11:00:00Z", "2026-12-29T15:00:00Z");
        let leave = event("leave", "2026-12-28", "2027-01-02");
        let both = vec![over, leave];
        let b = book(vec![agenda(vec![calendar("primary", true)], vec![(Range::Near, "primary", 5, edge, both.clone()), (Range::Later, "primary", 5, i64::MAX, both)])], "2026-12-22", false);
        assert_eq!(b.entries.len(), 2);
        assert_eq!(lines(&b), said(&[(6, "leave All day"), (7, "leave All day"), (7, "late From 10:00 pm"), (8, "leave All day"), (8, "late Until 2:00 am"), (9, "leave All day"), (10, "leave All day")]));
    }

    #[test]
    fn win_28_the_near_read_decides_for_the_near_days() {
        let edge = ms("2026-12-29T13:00:00Z");
        let moved = event("moved", "2027-01-05T00:00:00Z", "2027-01-05T01:00:00Z");
        let cancelled = event("cancelled", "2026-12-29T12:00:00Z", "2026-12-29T14:00:00Z");
        let near = vec![event("moved", "2026-12-23T00:00:00Z", "2026-12-23T01:00:00Z")];
        let b = book(vec![agenda(vec![calendar("primary", true)], vec![(Range::Near, "primary", 9, edge, near), (Range::Later, "primary", 5, i64::MAX, vec![cancelled, moved])])], "2026-12-22", false);
        assert_eq!(lines(&b), said(&[(1, "moved 11:00 am – 12:00 pm")]), "not on its old day too, and not the one that has gone");
    }

    #[test]
    fn win_28_one_meeting_on_two_accounts_is_one_entry() {
        let e = asked(event("m", "2026-12-22T00:00:00Z", "2026-12-22T01:00:00Z"), Response::NeedsAction);
        let mut yes = asked(e.clone(), Response::Accepted);
        yes.id = "other-id".into();
        // A colleague's calendar that has it too, listed first.
        let shared = agenda(vec![calendar("team@x", false), calendar("primary", true)], vec![(Range::Near, "team@x", 1, i64::MAX, vec![e.clone()]), (Range::Near, "primary", 1, i64::MAX, vec![yes])]);
        let b = book(vec![shared, own(vec![e])], "2026-12-22", false);
        assert_eq!(b.entries.len(), 1);
        let m = &b.entries[0];
        assert_eq!(m.copies.iter().map(|c| (c.account, &*c.calendar)).collect::<Vec<_>>(), [(0, "primary"), (1, "primary"), (0, "team@x")]);
        assert_eq!((m.copy(Accounts::ALL).account, m.copy(Accounts::of([1])).account), (0, 1), "hidden, the other account gives the colour");
        assert_eq!((m.answer(Accounts::ALL), m.answer(Accounts::of([0]))), (Some(Response::NeedsAction), Some(Response::Accepted)));
        assert_eq!(b.asks(0, Accounts::ALL), [(0, 1)], "the account that said yes is not asked again, and the colleague's is not the user's");
    }

    #[test]
    fn win_28_other_dates_and_other_meetings_stay_apart() {
        let (a, mut b2) = (event("m", "2026-12-22T00:00:00Z", "2026-12-22T01:00:00Z"), event("n", "2026-12-23T00:00:00Z", "2026-12-23T01:00:00Z"));
        b2.ical_uid = a.ical_uid.clone();
        let (mut c, mut d) = (a.clone(), a.clone());
        (c.id, c.ical_uid, d.id, d.ical_uid) = ("c".into(), String::new(), "d".into(), String::new());
        assert_eq!(book(vec![own(vec![a, b2, c, d])], "2026-12-22", false).entries.len(), 4);
    }

    #[test]
    fn win_28_days_across_midnight_and_long_events() {
        let b = book(
            vec![own(vec![
                event("night", "2026-12-22T11:00:00Z", "2026-12-22T15:00:00Z"),
                // 9 am to 9 am: 24 hours.
                event("trip", "2026-12-22T22:00:00Z", "2026-12-23T22:00:00Z"),
                event("to midnight", "2026-12-25T11:00:00Z", "2026-12-25T13:00:00Z"),
                event("moment", "2026-12-26T04:00:00Z", "2026-12-26T04:00:00Z"),
                event("yesterday", "2026-12-21T01:00:00Z", "2026-12-21T02:00:00Z"),
                event("since yesterday", "2026-12-20", "2026-12-23"),
            ])],
            "2026-12-22",
            false,
        );
        assert_eq!(
            lines(&b),
            said(&[(0, "since yesterday All day"), (0, "night From 10:00 pm"), (1, "trip All day"), (1, "night Until 2:00 am"), (2, "trip All day"), (3, "to midnight 10:00 pm – 12:00 am"), (4, "moment 3:00 pm")])
        );
        let night = &b.days[0].items[1];
        assert_eq!((night.end_ms, b.days[1].items[1].start_ms), (b.days[0].end_ms, b.days[1].start_ms), "cut at midnight");
    }

    #[test]
    fn win_28_dates_do_not_move_with_the_zone() {
        let day = || vec![own(vec![event("leave", "2026-12-23", "2026-12-24")])];
        for zone in ["Pacific/Auckland", "Australia/Melbourne", "America/Los_Angeles"] {
            let a = Account { id: AccountId::new("a"), name: "A".into(), color: 1 };
            let b = Book::new(vec![(a, day().remove(0))], TimeZone::get(zone).unwrap(), "2026-12-22".parse().unwrap(), false);
            assert_eq!(lines(&b), said(&[(1, "leave All day")]), "{zone}");
        }
    }

    #[test]
    fn win_28_the_grid_on_the_days_the_clocks_change() {
        // Back at 3 am on 4 April 2027: 2 am comes twice.
        let b = book(vec![own(vec![event("noon", "2027-04-04T02:00:00Z", "2027-04-04T03:00:00Z")])], "2027-04-03", false);
        let d = &b.days[1];
        let names: Vec<String> = hours(d, &b.zone).into_iter().map(|h| h.1).collect();
        assert_eq!((names.len(), &names[..5]), (25, &["12 am", "1 am", "2 am", "2 am", "3 am"].map(String::from)[..]));
        assert_eq!((offset(d, d.items[0].start_ms, 56.), d.items[0].time.as_ref()), (13. * 56., "12:00 – 1:00 pm"));
        // Forward at 2 am on 3 October 2027.
        let b = book(vec![own(vec![event("noon", "2027-10-03T01:00:00Z", "2027-10-03T02:00:00Z"), event("next", "2027-10-04", "2027-10-05")])], "2027-10-02", false);
        let d = &b.days[1];
        let names: Vec<String> = hours(d, &b.zone).into_iter().map(|h| h.1).collect();
        assert_eq!((names.len(), &names[..4]), (23, &["12 am", "1 am", "3 am", "4 am"].map(String::from)[..]));
        assert_eq!((offset(d, d.items[0].start_ms, 56.), d.items.len(), b.days[2].items.len()), (11. * 56., 1, 1));
    }

    #[test]
    fn win_28_events_that_overlap_are_side_by_side() {
        let at = |id: &str, from: &str, to: &str| event(id, &format!("2026-12-22T{from}:00+11:00"), &format!("2026-12-22T{to}:00+11:00"));
        let b = book(vec![own(vec![at("a", "09:00", "09:30"), at("b", "10:30", "11:30"), at("c", "11:00", "11:45"), at("d", "11:30", "12:00"), at("e", "12:00", "12:05"), at("f", "12:10", "13:00")])], "2026-12-22", false);
        let g: Vec<_> = grid(&b, 0, Accounts::ALL).iter().map(|x| (x.column, x.columns)).collect();
        // `d` takes the column `b` left; `e` is drawn longer than it is.
        assert_eq!(g, [(0, 1), (0, 2), (1, 2), (0, 2), (0, 2), (1, 2)]);
        let overlaps: Vec<_> = Shown::new(&b, 0..1, Accounts::ALL, 0).lines.iter().filter_map(|l| if let Line::Event { overlaps, .. } = l { Some(*overlaps) } else { None }).collect();
        assert_eq!(overlaps, [false, false, true, true, false, false], "said of the later one, and of real times");
    }

    #[test]
    fn win_28_declined_events_and_invites_to_answer() {
        let mut series: Vec<Event> = (22..25).map(|d| asked(event(&format!("s{d}"), &format!("2026-12-{d}T00:00:00Z"), &format!("2026-12-{d}T01:00:00Z")), Response::NeedsAction)).collect();
        series.iter_mut().for_each(|e| e.series = Some("s".into()));
        let no = asked(event("no", "2026-12-22T03:00:00Z", "2026-12-22T04:00:00Z"), Response::Declined);
        let one = asked(event("one", "2026-12-23T03:00:00Z", "2026-12-23T04:00:00Z"), Response::NeedsAction);
        let all = || own(series.iter().cloned().chain([no.clone(), one.clone()]).collect());
        let titles = |b: &Book, v: Vec<(usize, usize)>| v.iter().map(|a| b.entries[a.0].title.to_string()).collect::<Vec<_>>();
        let b = book(vec![all()], "2026-12-22", false);
        assert_eq!(b.entries.len(), 4);
        assert_eq!(titles(&b, b.asks(ms("2026-12-22T00:30:00Z"), Accounts::ALL)), ["s22", "one"], "a series is one invite");
        assert_eq!(titles(&b, b.asks(ms("2026-12-22T02:00:00Z"), Accounts::ALL)), ["s23", "one"], "by its next date");
        assert_eq!(titles(&b, b.asks(0, Accounts::of([]))), [""; 0]);
        let b = book(vec![all()], "2026-12-22", true);
        assert_eq!(b.entries.len(), 5, "shown when the setting says so");
        assert_eq!(b.next(ms("2026-12-22T02:00:00Z"), Accounts::ALL).unwrap().title, "s23", "but never the next meeting");
    }

    #[test]
    fn win_28_the_now_line_and_the_lines_in_sight() {
        let at = |id: &str, from: &str, to: &str| event(id, &format!("2026-12-22T{from}:00+11:00"), &format!("2026-12-22T{to}:00+11:00"));
        let b = book(vec![own(vec![at("a", "09:00", "09:30"), at("b", "10:30", "11:30"), event("x", "2026-12-24", "2026-12-25")])], "2026-12-22", false);
        let now = |t: &str| Shown::new(&b, 0..8, Accounts::ALL, ms(&format!("2026-12-22T{t}:00+11:00")));
        let (d, e) = (Line::Day, |item| Line::Event { day: 0, item, overlaps: false });
        let tail = [d(2), Line::AllDay { day: 2, item: 0 }];
        assert_eq!(now("08:00").lines, [&[d(0), Line::Now, e(0), e(1)][..], &tail].concat());
        assert_eq!(now("10:05").lines, [&[d(0), e(0), Line::Now, e(1)][..], &tail].concat());
        assert_eq!(now("12:00").lines, [&[d(0), e(0), e(1), Line::Now][..], &tail].concat());
        let s = now("10:05");
        assert_eq!((s.height, s.within(0., 40.), s.within(33., 78.), s.within(90., 1e6)), (204., 0..2, 1..2, 2..6));
        assert_eq!(Shown::new(&b, 0..8, Accounts::of([]), ms("2026-12-22T10:05:00+11:00")).lines, [d(0), Line::Now], "today stays");
    }

    #[test]
    fn win_27_how_soon_the_next_meeting_is() {
        let now = ms("2026-12-22T10:05:00+11:00");
        let soon = |t: &str| how_soon(ms(t), now, &melbourne());
        assert_eq!(["2026-12-22T10:30:00+11:00", "2026-12-22T12:05:00+11:00", "2026-12-22T13:00:00+11:00", "2026-12-23T00:10:00+11:00", "2026-12-24T09:00:00+11:00", "2027-01-02T09:00:00+11:00"].map(soon), ["in 25 min", "in 2 h", "in 2 h 55 min", "tomorrow", "Thursday", "Sat 2 Jan"]);
    }

    #[test]
    fn win_28_what_a_line_says_of_an_event() {
        let mut e = event("m", "2026-12-22T00:00:00Z", "2026-12-22T01:00:00Z");
        assert_eq!(about(&e, false, false), "");
        e.location = "\n Lygon St \nCarlton".into();
        assert_eq!(about(&e, false, false), "Lygon St");
        (e.mine, e.organizer.name, e.join) = (false, "Ava Lindqvist".into(), Some(("Teams meeting".into(), "https://x".into())));
        assert_eq!([about(&e, false, false), about(&e, false, true), about(&e, true, true)], ["Microsoft Teams · Ava Lindqvist", "Microsoft Teams · overlaps", "Ava Lindqvist · Teams"]);
        let g = Guest { person: Person::default(), answer: Response::Accepted, organizer: false, optional: false, me: false };
        (e.mine, e.guests, e.join) = (true, vec![g; 6], Some(("Google Meet".into(), "https://x".into())));
        assert_eq!(about(&e, false, false), "Google Meet · 6 people");
    }

    #[test]
    fn a_read_is_dated_when_it_was_not_today() {
        let zone = TimeZone::get("Australia/Melbourne").unwrap();
        let at = |s: &str| format!("2026-12-{s}+11:00").parse::<jiff::Timestamp>().unwrap().as_millisecond();
        let said = |s: &str| as_of(at(s), at("22T00:10:00"), &zone);
        assert_eq!(said("22T00:05:00"), "12:05 am");
        assert_eq!(said("21T23:58:00"), "yesterday, 11:58 pm");
        assert_eq!(said("19T09:58:00"), "Sat 19 Dec, 9:58 am");
    }

    fn wide(a: Agenda, today: &str, first: Weekday) -> Book {
        Book::wide(vec![(Account { id: AccountId::new("a0"), name: "A0".into(), color: 1 }, a)], melbourne(), today.parse().unwrap(), false, first)
    }

    /// The month of `first` in `zone`, read with `events`.
    fn month(a: &mut Agenda, first: &str, zone: &str, events: &[Event]) {
        use months::{Came, Month};
        let (first, zone): (Date, _) = (first.parse().unwrap(), TimeZone::get(zone).unwrap());
        let (from_ms, to_ms) = (midnight(first, &zone), midnight(first.checked_add(1.month()).unwrap(), &zone));
        let events = Arc::new(events.iter().map(fini_provider::calendar::Brief::of).collect());
        a.months.take(Came { key: (first, "primary".into()), month: Some(Month { read_ms: 1, from_ms, to_ms, events }), at: 1 });
    }

    fn day(b: &Book, d: &str) -> usize {
        b.days.iter().position(|x| x.date.to_string() == d).unwrap()
    }

    /// Near days read up to 30 December.
    fn short(events: Vec<Event>) -> Agenda {
        agenda(vec![calendar("primary", true)], vec![(Range::Near, "primary", 1, ms("2026-12-30T00:00:00+11:00"), events)])
    }

    #[test]
    fn win_34_the_weeks_reach_whole_around_the_range() {
        for (first, from, to) in [(Weekday::Monday, "2026-10-26", "2027-04-04"), (Weekday::Sunday, "2026-11-01", "2027-04-03"), (Weekday::Saturday, "2026-10-31", "2027-04-02")] {
            let b = wide(own(vec![]), "2026-12-22", first);
            assert_eq!((b.days[0].date.to_string(), b.days.last().unwrap().date.to_string()), (from.into(), to.into()), "{first:?}");
            assert_eq!(b.days.len() % 7, 0);
            assert!(b.days.iter().step_by(7).all(|d| d.date.weekday() == first));
            let inside: Vec<_> = b.days.iter().filter(|d| !d.outside).map(|d| d.date.to_string()).collect();
            assert_eq!((inside[0].as_str(), inside.last().unwrap().as_str(), inside.len()), ("2026-11-01", "2027-03-31", 151));
        }
    }

    /// A day is free only when it was read: not in a month that was not, and
    /// not at the edge of one that was read in another time zone.
    #[test]
    fn win_33_a_day_that_was_not_read_is_not_empty() {
        let mut a = short(vec![]);
        let unread = |a: &Agenda, d: &str| {
            let b = wide(a.clone(), "2026-12-22", Weekday::Monday);
            b.days[day(&b, d)].is_unread(Accounts::ALL)
        };
        assert!(!unread(&a, "2026-12-22") && !unread(&a, "2026-12-29"), "Agenda's days");
        assert!(unread(&a, "2026-12-30") && unread(&a, "2026-12-21") && unread(&a, "2027-02-10"));
        assert!(!unread(&a, "2026-10-31"), "outside the range is something else");
        month(&mut a, "2027-02-01", "Australia/Melbourne", &[]);
        assert!(!unread(&a, "2027-02-01") && !unread(&a, "2027-02-28") && unread(&a, "2027-03-01"));
        month(&mut a, "2027-02-01", "Asia/Tokyo", &[]);
        assert!(unread(&a, "2027-02-01") && !unread(&a, "2027-02-02"), "its first two hours were not read");
        assert!(!wide(a, "2026-12-22", Weekday::Monday).days[60].is_unread(Accounts::of([])), "of an account that is hidden");
    }

    /// Where Agenda's days were read they alone decide.
    #[test]
    fn win_33_months_add_only_what_agenda_does_not_know() {
        let moved = event("moved", "2026-12-23T10:00:00+11:00", "2026-12-23T11:00:00+11:00");
        let mut a = short(vec![moved]);
        month(&mut a, "2026-12-01", "Australia/Melbourne", &[
            event("moved", "2026-12-10T10:00:00+11:00", "2026-12-10T11:00:00+11:00"),
            event("cancelled", "2026-12-24T10:00:00+11:00", "2026-12-24T11:00:00+11:00"),
            event("past", "2026-12-11T10:00:00+11:00", "2026-12-11T11:00:00+11:00"),
            asked(event("later", "2026-12-31T10:00:00+11:00", "2026-12-31T11:00:00+11:00"), Response::NeedsAction),
        ]);
        let b = wide(a.clone(), "2026-12-22", Weekday::Monday);
        let all: Vec<_> = lines(&b).into_iter().map(|(d, l)| format!("{} {l}", b.days[d].date.day())).collect();
        assert_eq!(all, ["11 past 10:00 – 11:00", "23 moved 10:00 – 11:00", "31 later 10:00 – 11:00"]);
        assert_eq!(b.entries.iter().map(|e| e.copies[0].brief).collect::<Vec<_>>(), [true, false, true]);
        // It is an invite without an answer, but only Agenda's days count.
        let later = &b.entries[2];
        assert_eq!(later.answer(Accounts::ALL), Some(Response::NeedsAction));
        assert!(b.asks(ms("2026-12-22T10:00:00+11:00"), Accounts::ALL).is_empty());
        assert!(lines(&Book::new(vec![(Account { id: AccountId::new("a0"), name: "A0".into(), color: 1 }, a)], melbourne(), "2026-12-22".parse().unwrap(), false)).iter().all(|(_, l)| l.starts_with("moved")), "and Agenda has none of them");
    }

    #[test]
    fn win_34_all_day_events_lie_across_their_days_without_covering_another() {
        let b = wide(own(vec![event("trip", "2026-12-19", "2026-12-24"), event("fair", "2026-12-23", "2026-12-25"), event("off", "2026-12-24", "2026-12-25"), event("long", "2026-12-27", "2027-01-02")]), "2026-12-14", Weekday::Monday);
        let from = day(&b, "2026-12-21");
        let w = Week::new(&b, from..from + 7, Accounts::ALL);
        let bands: Vec<_> = w.bands.iter().map(|x| (b.entries[b.days[x.at.0].items[x.at.1].entry].title.to_string(), x.from, x.to, x.lane)).collect();
        assert_eq!(bands, [("trip".to_string(), 0, 2, 0), ("fair".into(), 2, 3, 1), ("off".into(), 3, 3, 0), ("long".into(), 6, 6, 0)]);
        assert_eq!((w.lanes(), w.order.len()), (2, 4), "each once for the arrow keys");
    }

    #[test]
    fn win_35_a_month_is_shown_in_whole_weeks() {
        let weeks = |first, d: &str| {
            let b = wide(short(vec![]), "2026-12-22", first);
            let r = weeks_of_month(&b, day(&b, d));
            assert_eq!(r.len() % 7, 0);
            (b.days[r.start].date.to_string(), b.days[r.end - 1].date.to_string())
        };
        let said = |a: &str, z: &str| (a.to_string(), z.to_string());
        for d in ["2026-12-01", "2026-12-22", "2026-12-31"] {
            assert_eq!(weeks(Weekday::Monday, d), said("2026-11-30", "2027-01-03"), "{d}");
        }
        assert_eq!(weeks(Weekday::Sunday, "2026-12-22"), said("2026-11-29", "2027-01-02"));
        // The first and the last month of the range, one of just four weeks.
        assert_eq!(weeks(Weekday::Monday, "2026-11-30"), said("2026-10-26", "2026-12-06"));
        assert_eq!(weeks(Weekday::Monday, "2027-02-10"), said("2027-02-01", "2027-02-28"));
        assert_eq!(weeks(Weekday::Monday, "2027-03-31"), said("2027-03-01", "2027-04-04"));
    }

    #[test]
    fn win_35_a_full_day_says_how_many_more_there_are() {
        let all = [0, 1, 2, 3, 4];
        assert_eq!(in_cell(&all[..4], 4), (&all[..4], 0), "they just fit: no line is lost");
        assert_eq!(in_cell(&all, 4), (&all[..3], 2));
        assert_eq!(in_cell(&all, 1), (&all[..0], 5));
        assert_eq!(in_cell(&all, 0), (&all[..0], 5), "none may vanish without a word");
        assert_eq!(in_cell(&[], 4), (&all[..0], 0));
    }

    #[test]
    fn win_35_an_event_over_days_is_in_each_but_once_by_the_keys() {
        let b = wide(short(vec![event("leave", "2026-12-23", "2026-12-26"), event("sync", "2026-12-24T00:00:00Z", "2026-12-24T01:00:00Z")]), "2026-12-22", Weekday::Monday);
        let m = Month::new(&b, weeks_of_month(&b, day(&b, "2026-12-22")), Accounts::ALL);
        let name = |(d, n): &(usize, usize)| (b.days[*d].date.day(), b.entries[b.days[*d].items[*n].entry].title.to_string());
        let cells: Vec<_> = m.days.clone().zip(&m.cells).flat_map(|(d, c)| c.iter().map(move |n| (d, *n))).map(|at| name(&at)).collect();
        assert_eq!(cells, [(23, "leave".to_string()), (24, "leave".into()), (24, "sync".into()), (25, "leave".into())]);
        assert_eq!(m.order.iter().map(name).collect::<Vec<_>>(), [(23, "leave".to_string()), (24, "sync".into())]);
        assert!(Month::new(&b, m.days.clone(), Accounts::of([])).order.is_empty(), "hidden accounts");
    }

    /// October has a day of 23 hours, April one of 25: each date is there once,
    /// and an event at either end of the day stays on it.
    #[test]
    fn win_35_a_month_in_which_the_clocks_change_has_every_day_once() {
        for (d, today, before, after) in [("2026-10-04", "2026-10-01", "+10:00", "+11:00"), ("2027-04-04", "2027-04-01", "+11:00", "+10:00")] {
            let at = |t: &str, z: &str| format!("{d}T{t}:00{z}");
            let b = wide(own(vec![event("early", &at("00:10", before), &at("00:40", before)), event("late", &at("23:10", after), &at("23:50", after))]), today, Weekday::Monday);
            let m = Month::new(&b, weeks_of_month(&b, day(&b, d)), Accounts::ALL);
            let dates: Vec<_> = m.days.clone().map(|n| b.days[n].date).collect();
            assert!(dates.windows(2).all(|w| w[0].tomorrow().unwrap() == w[1]), "{dates:?}");
            assert_eq!(m.cells.iter().zip(&dates).filter(|(c, _)| !c.is_empty()).map(|(c, d)| (d.to_string(), c.len())).collect::<Vec<_>>(), [(d.to_string(), 2)]);
        }
    }

    /// The days of a week share one scale: on the day the clocks change an
    /// event stands at its time on the clock, as on the other days.
    #[test]
    fn win_34_events_stand_by_the_clock_when_the_clocks_change() {
        for (d, today, hours, offset) in [("2026-10-04", "2026-10-01", 23, "+11:00"), ("2027-04-04", "2027-04-01", 25, "+10:00")] {
            let at = |t: &str| format!("{d}T{t}:00{offset}");
            let b = wide(own(vec![event("e", &at("10:00"), &at("11:30"))]), today, Weekday::Monday);
            let day = &b.days[day(&b, d)];
            assert_eq!((day.end_ms - day.start_ms) / HOUR, hours);
            assert_eq!(in_week(day, &day.items[0], &b.zone, 48.), (480., 72.));
            assert_eq!(by_clock(day, day.end_ms, &b.zone, 48.), 24. * 48.);
        }
    }
}
