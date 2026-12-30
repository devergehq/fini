//! What an open event says (REQ-WIN-29), in words, and the mail its invite
//! came in. `views/calendar/detail.rs` draws it.

use super::book::{self, Entry};
use crate::reader::invite::city;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_provider::calendar::{Event, Person, Response, When};
use jiff::tz::TimeZone;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

/// `Today, Tue 22 Dec · 10:30 – 11:30 am (Melbourne)`
pub fn time_line(e: &Entry, now: i64, zone: &TimeZone) -> String {
    let today = book::date(now, zone);
    let (from, to) = (book::date(e.start_ms, zone), book::date(e.end_ms.max(e.start_ms + 1) - 1, zone));
    let day = |d: jiff::civil::Date| d.strftime("%a %-d %b").to_string();
    let near = match (from - today).get_days() {
        0 => "Today, ",
        1 => "Tomorrow, ",
        _ => "",
    };
    if !e.timed {
        let days = if to > from { format!("{} – {}", day(from), day(to)) } else { format!("{near}{}", day(from)) };
        return format!("{days} · All day");
    }
    let place = city(zone).map(|c| format!(" ({c})")).unwrap_or_default();
    match to > from {
        true => format!("{} {} – {} {}{place}", day(from), book::full_clock(e.start_ms, zone), day(book::date(e.end_ms, zone)), book::full_clock(e.end_ms, zone)),
        false => format!("{near}{} · {}{place}", day(from), book::full_span(e.start_ms, e.end_ms, zone)),
    }
}

/// `8:30 – 9:30 am in Tokyo (JST), the event's time zone`, when a clock there
/// shows another time. Google gives the zone of the event, not of a person.
pub fn zone_line(e: &Event, zone: &TimeZone) -> Option<String> {
    let When::At { start_ms, end_ms, zone: Some(name) } = &e.when else { return None };
    let theirs = TimeZone::get(name).ok()?;
    let place = city(&theirs)?;
    let at = jiff::Timestamp::from_millisecond(*start_ms).ok()?;
    if theirs.to_offset(at) == zone.to_offset(at) {
        return None;
    }
    let info = theirs.to_offset_info(at);
    let short = Some(info.abbreviation()).filter(|a| a.chars().all(char::is_alphabetic)).map(|a| format!(" ({a})")).unwrap_or_default();
    let there = book::date(*start_ms, &theirs);
    let day = if there == book::date(*start_ms, zone) { String::new() } else { format!("{} ", there.strftime("%a %-d %b")) };
    Some(format!("{day}{} in {place}{short}, the event's time zone", book::full_span(*start_ms, *end_ms, &theirs)))
}

/// `6 guests · 3 yes · 1 maybe · 1 no · 1 waiting`. `own`: the user's answer.
pub fn guest_line(e: &Event, own: Option<Response>) -> String {
    let n = e.guests.len();
    let answer = |g: &fini_provider::calendar::Guest| own.filter(|_| g.me).unwrap_or(g.answer);
    let count = |r: Response, word: &str| Some(e.guests.iter().filter(|g| answer(g) == r).count()).filter(|n| *n > 0).map(|n| format!("{n} {word}"));
    let all = if n == 1 { "1 guest".into() } else { format!("{n} guests") };
    let rest = [count(Response::Accepted, "yes"), count(Response::Tentative, "maybe"), count(Response::Declined, "no"), count(Response::NeedsAction, "waiting")];
    [Some(all), rest[0].clone(), rest[1].clone(), rest[2].clone(), rest[3].clone(), e.guests_omitted.then(|| "more in Google Calendar".into())].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

pub fn name(p: &Person) -> &str {
    Some(p.name.trim()).filter(|n| !n.is_empty()).unwrap_or(p.address.trim())
}

/// `KA`
pub fn initials(p: &Person) -> String {
    name(p).split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric())).take(2).collect::<String>().to_uppercase()
}

/// `Answered Mon 21 Dec · Google told Kenji`
pub fn answered(at: i64, told: bool, e: &Event, now: i64, zone: &TimeZone) -> String {
    let day = book::date(at, zone);
    let when = if day == book::date(now, zone) { "today".to_string() } else { day.strftime("%a %-d %b").to_string() };
    let who = book::organiser(e).filter(|_| told).map(|n| if n.contains('@') { n } else { n.split_whitespace().next().unwrap_or(n) });
    [Some(format!("Answered {when}")), who.map(|w| format!("Google told {w}"))].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// The event's own page, else its day.
pub fn link(e: &Entry, ev: &Event, zone: &TimeZone) -> String {
    let d = book::date(e.start_ms, zone);
    ev.link.clone().filter(|l| l.starts_with("https://")).unwrap_or_else(|| format!("https://calendar.google.com/calendar/r/day/{}/{}/{}", d.year(), d.month(), d.day()))
}

/// Where the https links in a description are. Nothing else in it opens.
pub fn links(text: &str) -> Vec<(std::ops::Range<usize>, String)> {
    let mut at = 0;
    let mut out = vec![];
    for s in fini_mime::text::linkify(text) {
        let (t, url) = match &s {
            fini_mime::text::Span::Text(t) => (t, None),
            fini_mime::text::Span::Link { text, url } => (text, Some(url)),
        };
        if let Some(u) = url.filter(|u| u.starts_with("https://")) {
            out.push((at..at + t.len(), u.clone()));
        }
        at += t.len();
    }
    out
}

type Uid = (AccountId, String);

#[derive(Default)]
struct Mails {
    /// `None`: Fini has no such mail, or still looks.
    found: BTreeMap<Uid, Option<ThreadId>>,
    wanted: Vec<Uid>,
}

thread_local! {
    static MAILS: RefCell<Mails> = RefCell::default();
}

/// An event was opened: look for the mail with its invite, beside the window.
pub fn look(events: impl Iterator<Item = Uid>) {
    MAILS.with_borrow_mut(|m| {
        for e in events {
            if !matches!(m.found.get(&e), Some(Some(_))) && !m.wanted.contains(&e) {
                m.wanted.push(e);
            }
        }
    });
}

pub fn take_wanted() -> Vec<Uid> {
    MAILS.with_borrow_mut(|m| std::mem::take(&mut m.wanted))
}

pub fn looked(e: Uid, thread: Option<ThreadId>) {
    if !crate::reader::invite::is_gone(&e.0) {
        MAILS.with_borrow_mut(|m| m.found.insert(e, thread));
    }
}

/// The account is gone, and its mail with it.
pub fn forget(a: &AccountId) {
    SEEN.lock().unwrap().remove(a);
    MAILS.with_borrow_mut(|m| {
        m.found.retain(|(x, _), _| x != a);
        m.wanted.retain(|(x, _)| x != a);
    });
}

/// The conversation with the event's invite, when Fini found one.
pub fn mail(a: &AccountId, uid: &str) -> Option<ThreadId> {
    MAILS.with_borrow(|m| m.found.get(&(a.clone(), uid.to_string())).cloned().flatten())
}

/// The meeting each mail with a calendar file invites to, so that a mail is
/// read once. `None`: it is no invite.
type Seen = Arc<Mutex<HashMap<MessageId, Option<String>>>>;

static SEEN: Mutex<BTreeMap<AccountId, Seen>> = Mutex::new(BTreeMap::new());

/// The newest mail that invites to `uid`. This reads mail from the disk: not
/// on the window's thread.
pub fn find(s: &fini_store::Store, raw: &fini_render::rawcache::RawSourceCache, (account, uid): &Uid, zone: &TimeZone) -> Option<ThreadId> {
    let files = s.invites(account).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "calendar: invite's mail not looked for");
        vec![]
    });
    // An account removed meanwhile takes this away: what comes late goes nowhere.
    let seen = SEEN.lock().unwrap().entry(account.clone()).or_default().clone();
    let invites_to = |message: &MessageId| -> Option<String> {
        if let Some(u) = seen.lock().unwrap().get(message) {
            return u.clone();
        }
        // Its source may still be on the way: then the next look reads it.
        let source = raw.get(message.as_str()).ok().flatten()?;
        // One that can't be read is not the one looked for.
        let read = crate::integration::guard::caught_now(|| {
            let (parts, _) = fini_mime::message::parts_and_html(&source);
            parts.iter().find(|p| p.mime_type == "text/calendar").and_then(|p| fini_mime::invite::parse(&p.bytes, zone))
        });
        let i = read.inspect_err(|place| tracing::warn!(account = %account.as_str(), place, "calendar: an invite can't be read")).ok().flatten();
        let u = i.filter(|i| i.method == fini_mime::invite::Method::Request).map(|i| i.uid);
        seen.lock().unwrap().insert(message.clone(), u.clone());
        u
    };
    files.into_iter().find_map(|(message, thread)| (invites_to(&message)? == *uid).then_some(thread))
}


#[cfg(test)]
mod tests {
    use super::super::agenda::{Agenda, Outcome, Part, Range, Read};
    use super::super::book::{Account, Accounts, Book};
    use super::*;
    use fini_provider::calendar::{CalendarInfo, Guest};

    fn melbourne() -> TimeZone {
        TimeZone::get("Australia/Melbourne").unwrap()
    }

    fn ms(s: &str) -> i64 {
        s.parse::<jiff::Timestamp>().unwrap().as_millisecond()
    }

    fn entry(when: When) -> Entry {
        let e = Event { id: "e".into(), ical_uid: "e@x".into(), series: None, when, title: "T".into(), location: String::new(), description: String::new(), organizer: Person::default(), mine: true, guests: vec![], guests_omitted: false, join: None, link: None };
        let c = CalendarInfo { id: "p".into(), name: "p".into(), primary: true, owned: true, shown: true };
        let mut a = Agenda::default();
        a.take(Outcome { calendars: Some(vec![c]), reads: vec![Part::new(Range::Near, "p", Read { read_ms: 0, to_ms: i64::MAX, events: Arc::new(vec![e]) }, None)], failed: None }, 0);
        let b = Book::new(vec![(Account { id: AccountId::new("a"), name: "A".into(), color: 1 }, a)], melbourne(), jiff::civil::date(2026, 12, 22), false);
        assert!(b.entries[0].copy(Accounts::ALL).primary);
        b.entries[0].clone()
    }

    #[test]
    fn win_29_the_time_in_words() {
        let now = ms("2026-12-22T10:05:00+11:00");
        let at = |a: &str, b: &str| time_line(&entry(When::At { start_ms: ms(a), end_ms: ms(b), zone: None }), now, &melbourne());
        assert_eq!(at("2026-12-22T10:30:00+11:00", "2026-12-22T11:30:00+11:00"), "Today, Tue 22 Dec · 10:30 – 11:30 am (Melbourne)");
        assert_eq!(at("2026-12-23T11:30:00+11:00", "2026-12-23T13:00:00+11:00"), "Tomorrow, Wed 23 Dec · 11:30 am – 1:00 pm (Melbourne)");
        assert_eq!(at("2026-12-24T22:00:00+11:00", "2026-12-25T02:00:00+11:00"), "Thu 24 Dec 10:00 pm – Fri 25 Dec 2:00 am (Melbourne)");
        // One that ends at midnight is not on the next day.
        assert_eq!(at("2026-12-24T22:00:00+11:00", "2026-12-25T00:00:00+11:00"), "Thu 24 Dec · 10:00 pm – 12:00 am (Melbourne)");
        let days = |a: &str, b: &str| time_line(&entry(When::Days { from: a.into(), to: b.into() }), now, &melbourne());
        assert_eq!(days("2026-12-22", "2026-12-23"), "Today, Tue 22 Dec · All day");
        assert_eq!(days("2026-12-24", "2026-12-27"), "Thu 24 Dec – Sat 26 Dec · All day");
    }

    #[test]
    fn win_29_the_events_zone_is_named_when_its_clock_differs() {
        let of = |zone: Option<&str>, a: &str, b: &str| zone_line(entry(When::At { start_ms: ms(a), end_ms: ms(b), zone: zone.map(Into::into) }).copies[0].event(), &melbourne());
        let ten = ("2026-12-22T10:30:00+11:00", "2026-12-22T11:30:00+11:00");
        assert_eq!(of(Some("Asia/Tokyo"), ten.0, ten.1).unwrap(), "8:30 – 9:30 am in Tokyo (JST), the event's time zone");
        assert_eq!(of(Some("America/New_York"), ten.0, ten.1).unwrap(), "Mon 21 Dec 6:30 – 7:30 pm in New York (EST), the event's time zone");
        // The same clock under another name, in summer; not in winter.
        assert_eq!(of(Some("Australia/Sydney"), ten.0, ten.1), None);
        assert_eq!(of(Some("Australia/Brisbane"), ten.0, ten.1).unwrap(), "9:30 – 10:30 am in Brisbane (AEST), the event's time zone");
        assert_eq!(of(None, ten.0, ten.1), None);
        assert_eq!(of(Some("No/Where"), ten.0, ten.1), None);
    }

    #[test]
    fn win_29_the_guests_are_counted_with_the_users_new_answer() {
        let g = |answer, me| Guest { person: Person { name: "Mia Lin".into(), address: "mia@example.test".into() }, answer, organizer: false, optional: false, me };
        let mut e = entry(When::Days { from: "2026-12-22".into(), to: "2026-12-23".into() }).copies[0].event().clone();
        e.guests = vec![g(Response::Accepted, false), g(Response::NeedsAction, true), g(Response::Tentative, false)];
        assert_eq!(guest_line(&e, None), "3 guests · 1 yes · 1 maybe · 1 waiting");
        assert_eq!(guest_line(&e, Some(Response::Declined)), "3 guests · 1 yes · 1 maybe · 1 no");
        assert_eq!(initials(&e.guests[0].person), "ML");
        assert_eq!(initials(&Person { name: String::new(), address: "kenji@x".into() }), "K");
    }

    #[test]
    fn win_29_only_https_links_open() {
        let text = "Läs https://a.example/x, http://b.example or file:///etc/hosts, me@c.example javascript:alert(1)";
        let l = links(text);
        assert_eq!(l.iter().map(|(r, u)| (&text[r.clone()], u.as_str())).collect::<Vec<_>>(), [("https://a.example/x", "https://a.example/x")]);
    }
}
