//! Calendar invites (REQ-ATT-22): the `text/calendar` part of a message as
//! the invite card needs it (RFC 5545, iTIP methods from RFC 5546), and the
//! iTIP `REPLY` that "Email my answer" sends (REQ-ATT-41).
//!
//! Reads only what the card shows. Anything malformed is skipped, never a
//! panic: the bytes come from a stranger.

use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::{Offset, TimeZone};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Request,
    Cancel,
    Reply,
    /// `PUBLISH`, `COUNTER`, … or none: shown, never answered.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    Maybe,
    No,
}

impl Answer {
    /// iTIP's `PARTSTAT`.
    pub fn partstat(self) -> &'static str {
        match self {
            Answer::Yes => "ACCEPTED",
            Answer::Maybe => "TENTATIVE",
            Answer::No => "DECLINED",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Answer::Yes => "Yes",
            Answer::Maybe => "Maybe",
            Answer::No => "No",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Person {
    pub name: String,
    /// Lower case, without `mailto:`.
    pub email: String,
}

impl Person {
    /// The name, or the address when there is none.
    pub fn display(&self) -> &str {
        if self.name.is_empty() { &self.email } else { &self.name }
    }
}

/// A start or end time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum When {
    /// An instant (Unix ms) and the IANA zone it was written in, when known.
    At { ms: i64, zone: Option<String> },
    /// An all-day date.
    Day(Date),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub method: Method,
    pub uid: String,
    pub sequence: i64,
    pub summary: String,
    pub location: String,
    pub organizer: Option<Person>,
    pub attendees: Vec<Person>,
    pub start: When,
    pub end: Option<When>,
    /// `METHOD:CANCEL` or `STATUS:CANCELLED`.
    pub cancelled: bool,
    pub recurring: bool,
    /// Set when the invite is about one instance of a series.
    pub recurrence_id: Option<When>,
    /// An `https` meeting link of a known service.
    pub join: Option<Join>,
    /// The raw `ORGANIZER`, `DTSTART`, `DTEND` and `RECURRENCE-ID` lines, for the reply.
    echo: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    pub service: &'static str,
    pub url: String,
}

/// Largest calendar part read; a real invite is a few KB.
const MAX_BYTES: usize = 1024 * 1024;

struct Line {
    raw: String,
    name: String,
    params: Vec<(String, String)>,
    value: String,
}

impl Line {
    fn param(&self, k: &str) -> Option<&str> {
        self.params.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }
}

/// Without control characters. Tabs stay: they are legal in a value.
fn printable(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() || *c == '\t').collect()
}

/// A stranger's title or name on one line, for a subject, a card, a banner and a reminder.
pub fn one_line(s: &str) -> String {
    s.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Unfolded content lines (RFC 5545 §3.1), without control characters: a lone
/// CR in one would start a new line for whoever reads our reply.
fn lines(text: &str) -> Vec<Line> {
    let mut out: Vec<String> = vec![];
    for l in text.split('\n') {
        let l = l.strip_suffix('\r').unwrap_or(l);
        match (l.strip_prefix([' ', '\t']), out.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ => out.push(l.to_string()),
        }
    }
    out.into_iter().map(|l| printable(&l)).filter_map(parse_line).collect()
}

fn parse_line(raw: String) -> Option<Line> {
    // Split at the first ':' and at each ';' before it, outside quotes.
    let (mut quoted, mut cuts, mut colon) = (false, vec![], None);
    for (i, c) in raw.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => cuts.push(i),
            ':' if !quoted => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    cuts.push(colon);
    let name = raw[..cuts[0]].trim().to_ascii_uppercase();
    let params = cuts
        .windows(2)
        .filter_map(|w| raw[w[0] + 1..w[1]].split_once('='))
        .map(|(k, v)| (k.trim().to_ascii_uppercase(), v.trim().trim_matches('"').to_string()))
        .collect();
    let value = raw[colon + 1..].to_string();
    Some(Line { raw, name, params, value })
}

fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(c) => out.push(c),
                None => {}
            },
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

/// Exactly one plain address. "Email my answer" sends to it, so a list, a
/// `?cc=`, a display name or an escape is refused rather than guessed at.
fn is_one_address(v: &str) -> bool {
    let Some((local, domain)) = v.split_once('@') else { return false };
    let dotted = |s: &str, ok: fn(char) -> bool| s.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || ok(c)));
    v.len() <= 254 && dotted(local, |c| "!#$&'*+-/=^_`{|}~".contains(c)) && domain.contains('.') && dotted(domain, |c| c == '-')
}

fn person(l: &Line) -> Option<Person> {
    let v = l.value.trim();
    let email = v.get(..7).filter(|p| p.eq_ignore_ascii_case("mailto:")).map(|_| &v[7..]).unwrap_or(v).trim().to_lowercase();
    is_one_address(&email).then(|| Person { name: l.param("CN").map(|n| one_line(&unescape(n))).filter(|n| !n.eq_ignore_ascii_case(&email)).unwrap_or_default(), email })
}

/// `20261222T150000` (a trailing `Z` is handled by the caller) or `20261222`.
fn civil(v: &str) -> Option<(Date, Option<DateTime>)> {
    let n = |r: std::ops::Range<usize>| v.get(r).filter(|s| s.bytes().all(|b| b.is_ascii_digit())).and_then(|s| s.parse::<i16>().ok());
    let d = Date::new(n(0..4)?, n(4..6)? as i8, n(6..8)? as i8).ok()?;
    if v.as_bytes().get(8) != Some(&b'T') {
        return Some((d, None));
    }
    // `new` checks the ranges (`at` would panic); a leap second reads as :59.
    let t = jiff::civil::Time::new(n(9..11)? as i8, n(11..13)? as i8, n(13..15)?.min(59) as i8, 0).ok()?;
    Some((d, Some(d.to_datetime(t))))
}

/// One STANDARD or DAYLIGHT block of a VTIMEZONE.
#[derive(Debug, Clone, Default)]
struct Rule {
    offset_s: i32,
    start: Option<DateTime>,
    month: Option<i8>,
    /// (week, weekday): 1 = first, -1 = last.
    day: Option<(i8, Weekday)>,
}

impl Rule {
    /// When this rule starts in `year`, in local time.
    fn onset(&self, year: i16) -> Option<DateTime> {
        let s = self.start?;
        match (self.month, self.day) {
            (Some(m), Some((nth, wd))) => Some(Date::new(year, m, 1).ok()?.nth_weekday_of_month(nth, wd).ok()?.to_datetime(s.time())),
            _ => (s.year() <= year).then_some(s),
        }
    }
}

struct Zone {
    tzid: String,
    rules: Vec<Rule>,
}

fn utc_offset(v: &str) -> Option<i32> {
    let v = v.trim();
    let (sign, d) = match v.as_bytes().first()? {
        b'-' => (-1, &v[1..]),
        b'+' => (1, &v[1..]),
        _ => (1, v),
    };
    let n = |r: std::ops::Range<usize>| d.get(r).and_then(|s| s.parse::<i32>().ok());
    Some(sign * (n(0..2)? * 3600 + n(2..4)? * 60 + n(4..6).unwrap_or(0)))
}

fn by_day(v: &str) -> Option<(i8, Weekday)> {
    let (n, d) = v.split_at_checked(v.len().checked_sub(2)?)?;
    let wd = match d {
        "MO" => Weekday::Monday,
        "TU" => Weekday::Tuesday,
        "WE" => Weekday::Wednesday,
        "TH" => Weekday::Thursday,
        "FR" => Weekday::Friday,
        "SA" => Weekday::Saturday,
        "SU" => Weekday::Sunday,
        _ => return None,
    };
    n.parse().ok().filter(|n: &i8| *n != 0).map(|n| (n, wd))
}

fn zones(ls: &[Line]) -> Vec<Zone> {
    let (mut out, mut tzid, mut rules, mut rule): (Vec<Zone>, String, Vec<Rule>, Option<Rule>) = (vec![], String::new(), vec![], None);
    for l in ls {
        match (l.name.as_str(), l.value.trim()) {
            ("BEGIN", "VTIMEZONE") => (tzid, rules) = (String::new(), vec![]),
            ("END", "VTIMEZONE") => out.push(Zone { tzid: std::mem::take(&mut tzid), rules: std::mem::take(&mut rules) }),
            ("TZID", v) => tzid = v.to_string(),
            ("BEGIN", "STANDARD" | "DAYLIGHT") => rule = Some(Rule::default()),
            ("END", "STANDARD" | "DAYLIGHT") => rules.extend(rule.take()),
            (name, v) => {
                let Some(r) = rule.as_mut() else { continue };
                match name {
                    "TZOFFSETTO" => r.offset_s = utc_offset(v).unwrap_or(0),
                    "DTSTART" => r.start = civil(v).and_then(|c| c.1),
                    "RRULE" => {
                        for (k, v) in v.split(';').filter_map(|p| p.split_once('=')) {
                            match k {
                                "BYMONTH" => r.month = v.parse().ok(),
                                "BYDAY" => r.day = by_day(v),
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

impl Zone {
    /// Unix ms of a local time, by the zone's own rules.
    fn ms(&self, dt: DateTime) -> Option<i64> {
        let r = self
            .rules
            .iter()
            .flat_map(|r| [dt.year() - 1, dt.year()].into_iter().filter_map(move |y| Some((r.onset(y)?, r))))
            .filter(|(on, _)| *on <= dt)
            .max_by_key(|(on, _)| *on)
            .map(|(_, r)| r)
            .or(self.rules.first())?;
        Offset::from_seconds(r.offset_s).ok()?.to_timestamp(dt).ok().map(|t| t.as_millisecond())
    }
}

/// Outlook and Exchange write Windows zone names (Unicode CLDR windowsZones,
/// the territory-neutral mapping).
fn windows_zone(name: &str) -> Option<&'static str> {
    Some(match name {
        "AUS Eastern Standard Time" => "Australia/Sydney",
        "AUS Central Standard Time" => "Australia/Darwin",
        "Cen. Australia Standard Time" => "Australia/Adelaide",
        "E. Australia Standard Time" => "Australia/Brisbane",
        "W. Australia Standard Time" => "Australia/Perth",
        "Tasmania Standard Time" => "Australia/Hobart",
        "New Zealand Standard Time" => "Pacific/Auckland",
        "Tokyo Standard Time" => "Asia/Tokyo",
        "Korea Standard Time" => "Asia/Seoul",
        "China Standard Time" => "Asia/Shanghai",
        "Singapore Standard Time" => "Asia/Singapore",
        "SE Asia Standard Time" => "Asia/Bangkok",
        "India Standard Time" => "Asia/Kolkata",
        "Arabian Standard Time" => "Asia/Dubai",
        "Israel Standard Time" => "Asia/Jerusalem",
        "South Africa Standard Time" => "Africa/Johannesburg",
        "GMT Standard Time" => "Europe/London",
        "Greenwich Standard Time" => "Atlantic/Reykjavik",
        "W. Europe Standard Time" => "Europe/Berlin",
        "Romance Standard Time" => "Europe/Paris",
        "Central Europe Standard Time" => "Europe/Budapest",
        "Central European Standard Time" => "Europe/Warsaw",
        "FLE Standard Time" => "Europe/Kiev",
        "GTB Standard Time" => "Europe/Bucharest",
        "E. South America Standard Time" => "America/Sao_Paulo",
        "Atlantic Standard Time" => "America/Halifax",
        "Eastern Standard Time" => "America/New_York",
        "Central Standard Time" => "America/Chicago",
        "Mountain Standard Time" => "America/Denver",
        "US Mountain Standard Time" => "America/Phoenix",
        "Pacific Standard Time" => "America/Los_Angeles",
        "Alaskan Standard Time" => "America/Anchorage",
        "Hawaiian Standard Time" => "Pacific/Honolulu",
        "UTC" => "UTC",
        _ => return None,
    })
}

/// A date-time line's value. `local` places floating times and unknown zones.
fn when(l: &Line, zones: &[Zone], local: &TimeZone) -> Option<When> {
    let v = l.value.trim();
    let (day, time) = civil(v)?;
    let Some(dt) = time else { return Some(When::Day(day)) };
    if v.ends_with(['Z', 'z']) {
        return Some(When::At { ms: Offset::UTC.to_timestamp(dt).ok()?.as_millisecond(), zone: None });
    }
    let in_zone = |tz: &TimeZone| tz.to_ambiguous_zoned(dt).compatible().ok().map(|z| z.timestamp().as_millisecond());
    let tzid = l.param("TZID").unwrap_or_default();
    let iana = windows_zone(tzid).unwrap_or(tzid.trim_start_matches('/'));
    if let Some(ms) = (!iana.is_empty()).then(|| TimeZone::get(iana).ok()).flatten().and_then(|tz| in_zone(&tz)) {
        return Some(When::At { ms, zone: Some(iana.to_string()) });
    }
    let ms = zones.iter().find(|z| z.tzid == tzid && !tzid.is_empty()).and_then(|z| z.ms(dt)).or_else(|| in_zone(local))?;
    Some(When::At { ms, zone: None })
}

/// `PT1H30M`, `P1D`: milliseconds.
fn duration_ms(v: &str) -> Option<i64> {
    let (mut total, mut n) = (0i64, String::new());
    for c in v.trim().trim_start_matches('+').strip_prefix('P')?.chars() {
        if c.is_ascii_digit() {
            n.push(c);
            continue;
        }
        let unit = match c {
            'T' => continue,
            'W' => 604_800,
            'D' => 86_400,
            'H' => 3600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        total = total.checked_add(std::mem::take(&mut n).parse::<i64>().ok()?.checked_mul(unit)?)?;
    }
    total.checked_mul(1000)
}

const SERVICES: [(&str, &str); 5] =
    [("teams.microsoft.com", "Teams meeting"), ("teams.live.com", "Teams meeting"), ("meet.google.com", "Google Meet"), ("zoom.us", "Zoom"), ("webex.com", "Webex")];

/// The first `https` link of a known meeting service. The host itself must be
/// the service's (or under it), so a lookalike never gets a Join button.
pub fn join_link(texts: &[&str]) -> Option<Join> {
    texts.iter().flat_map(|t| t.split(|c: char| c.is_whitespace() || "<>\"'()[]\\".contains(c))).find_map(|w| {
        let w = w.trim_end_matches(['.', ',', ';']);
        let host = w.strip_prefix("https://")?.split(['/', '?', '#']).next()?.to_ascii_lowercase();
        let (_, service) = SERVICES.iter().find(|(h, _)| host == *h || host.strip_suffix(h).is_some_and(|p| p.ends_with('.')))?;
        Some(Join { service, url: w.to_string() })
    })
}

/// The invite in a `text/calendar` part, or `None` when it holds no usable event.
/// Of several events (a series with changed instances) the series itself wins.
pub fn parse(bytes: &[u8], local: &TimeZone) -> Option<Invite> {
    crate::fault::at("invite", bytes);
    let text = String::from_utf8_lossy(bytes.get(..MAX_BYTES).unwrap_or(bytes));
    let ls = lines(text.trim_start_matches('\u{feff}'));
    let zones = zones(&ls);
    let mut method = Method::Other;
    let (mut events, mut cur, mut nested): (Vec<Vec<&Line>>, Option<Vec<&Line>>, u32) = (vec![], None, 0);
    for l in &ls {
        match (l.name.as_str(), l.value.trim()) {
            ("METHOD", v) if cur.is_none() => {
                method = match v.to_ascii_uppercase().as_str() {
                    "REQUEST" => Method::Request,
                    "CANCEL" => Method::Cancel,
                    "REPLY" => Method::Reply,
                    _ => Method::Other,
                }
            }
            ("BEGIN", "VEVENT") => (cur, nested) = (Some(vec![]), 0),
            ("END", "VEVENT") => events.extend(cur.take()),
            // An alarm inside the event has its own DESCRIPTION and times.
            ("BEGIN", _) => nested += 1,
            ("END", _) => nested = nested.saturating_sub(1),
            _ => {
                if let (Some(c), 0) = (cur.as_mut(), nested) {
                    c.push(l);
                }
            }
        }
    }
    let has = |e: &[&Line], n: &str| e.iter().any(|l| l.name == n);
    let e = events.iter().find(|e| !has(e, "RECURRENCE-ID")).or(events.first())?;
    let find = |n: &str| e.iter().find(|l| l.name == n).copied();
    let text_of = |n: &str| find(n).map(|l| unescape(&l.value)).unwrap_or_default();
    let start = when(find("DTSTART")?, &zones, local)?;
    let end = find("DTEND").and_then(|l| when(l, &zones, local)).or_else(|| match (&start, find("DURATION")) {
        (When::At { ms, zone }, Some(d)) => Some(When::At { ms: ms.checked_add(duration_ms(&d.value)?)?, zone: zone.clone() }),
        _ => None,
    });
    let uid = find("UID")?.value.trim().to_string();
    let (location, description) = (text_of("LOCATION"), text_of("DESCRIPTION"));
    let links: Vec<String> = ["X-GOOGLE-CONFERENCE", "X-MICROSOFT-SKYPETEAMSMEETINGURL", "URL"].iter().map(|n| text_of(n)).collect();
    let join = join_link(&[&links[0], &links[1], &location, &links[2], &description]);
    Some(Invite {
        method,
        sequence: text_of("SEQUENCE").parse().unwrap_or(0),
        summary: one_line(&text_of("SUMMARY")),
        organizer: find("ORGANIZER").and_then(person),
        attendees: e.iter().filter(|l| l.name == "ATTENDEE").filter_map(|l| person(l)).collect(),
        cancelled: method == Method::Cancel || text_of("STATUS").eq_ignore_ascii_case("CANCELLED"),
        recurring: has(e, "RRULE"),
        recurrence_id: find("RECURRENCE-ID").and_then(|l| when(l, &zones, local)),
        echo: ["ORGANIZER", "DTSTART", "DTEND", "RECURRENCE-ID"].iter().filter_map(|n| find(n)).map(|l| l.raw.clone()).collect(),
        uid,
        location,
        start,
        end,
        join,
    })
    .filter(|i| !i.uid.is_empty())
}

fn escape(v: &str) -> String {
    v.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace('\r', "").replace('\n', "\\n")
}

/// Fold at 75 octets, on character boundaries.
fn fold(line: &str, out: &mut String) {
    let mut n = 0;
    for c in line.chars() {
        if n + c.len_utf8() > 73 {
            out.push_str("\r\n ");
            n = 1;
        }
        out.push(c);
        n += c.len_utf8();
    }
    out.push_str("\r\n");
}

/// The iTIP `REPLY` (RFC 5546 §3.2.3): the user's answer and nobody else's.
/// Times are written in UTC, so no VTIMEZONE is needed.
pub fn reply(inv: &Invite, me: &Person, answer: Answer, now_ms: i64) -> String {
    let utc = |ms: i64| jiff::Timestamp::from_millisecond(ms).map(|t| t.strftime("%Y%m%dT%H%M%SZ").to_string()).unwrap_or_default();
    let time = |name: &str, w: &When| match w {
        When::At { ms, .. } => format!("{name}:{}", utc(*ms)),
        When::Day(d) => format!("{name};VALUE=DATE:{}", d.strftime("%Y%m%d")),
    };
    let mut ls: Vec<String> = ["BEGIN:VCALENDAR", "PRODID:-//Fini//Fini//EN", "VERSION:2.0", "METHOD:REPLY", "BEGIN:VEVENT"].map(String::from).to_vec();
    ls.push(format!("UID:{}", inv.uid));
    ls.push(format!("SEQUENCE:{}", inv.sequence));
    ls.push(format!("DTSTAMP:{}", utc(now_ms)));
    ls.extend(inv.echo.iter().filter(|l| l.to_ascii_uppercase().starts_with("ORGANIZER")).cloned());
    ls.push(time("DTSTART", &inv.start));
    ls.extend(inv.end.as_ref().map(|e| time("DTEND", e)));
    ls.extend(inv.recurrence_id.as_ref().map(|r| time("RECURRENCE-ID", r)));
    ls.push(format!("SUMMARY:{}", escape(&inv.summary)));
    let cn = me.name.replace('"', "");
    let cn = if cn.is_empty() { String::new() } else { format!(";CN=\"{cn}\"") };
    ls.push(format!("ATTENDEE;PARTSTAT={}{cn}:mailto:{}", answer.partstat(), me.email));
    ls.extend(["END:VEVENT", "END:VCALENDAR"].map(String::from));
    let mut out = String::new();
    // Whatever a line was made from, it stays one line.
    ls.iter().for_each(|l| fold(&printable(l), &mut out));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mel() -> TimeZone {
        TimeZone::get("Australia/Melbourne").unwrap()
    }

    fn ics(method: &str, body: &str) -> String {
        format!("BEGIN:VCALENDAR\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\nUID:u-1\r\n{body}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")
    }

    fn at(s: &str) -> i64 {
        s.parse::<jiff::Timestamp>().unwrap().as_millisecond()
    }

    #[test]
    fn a_tokyo_request_keeps_its_instant_and_zone() {
        let i = parse(ics("REQUEST", "SEQUENCE:2\r\nSUMMARY:Plan\\, part 2\r\nDTSTART;TZID=Asia/Tokyo:20261222T130000\r\nDURATION:PT30M\r\nORGANIZER;CN=\"Abe, Kenji\":MAILTO:Kenji@example.jp\r\nATTENDEE;CN=Pat:mailto:pat@example.com\r\nATTENDEE:mailto:sam@exam\r\n ple.com").as_bytes(), &mel()).unwrap();
        assert_eq!(i.start, When::At { ms: at("2026-12-22T04:00:00Z"), zone: Some("Asia/Tokyo".into()) });
        assert_eq!(i.end, Some(When::At { ms: at("2026-12-22T04:30:00Z"), zone: Some("Asia/Tokyo".into()) }));
        assert_eq!((i.method, i.sequence, i.summary.as_str()), (Method::Request, 2, "Plan, part 2"));
        assert_eq!(i.organizer, Some(Person { name: "Abe, Kenji".into(), email: "kenji@example.jp".into() }));
        assert_eq!(i.attendees[1].email, "sam@example.com", "folded lines are joined");
    }

    #[test]
    fn outlook_zone_names_and_custom_vtimezones_resolve() {
        let i = parse(ics("REQUEST", "DTSTART;TZID=AUS Eastern Standard Time:20261222T150000").as_bytes(), &TimeZone::UTC).unwrap();
        assert_eq!(i.start, When::At { ms: at("2026-12-22T04:00:00Z"), zone: Some("Australia/Sydney".into()) });
        let vtz = "BEGIN:VTIMEZONE\r\nTZID:Custom\r\nBEGIN:STANDARD\r\nDTSTART:16010101T030000\r\nTZOFFSETTO:+1000\r\nRRULE:FREQ=YEARLY;BYDAY=1SU;BYMONTH=4\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETTO:+1100\r\nRRULE:FREQ=YEARLY;BYDAY=1SU;BYMONTH=10\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n";
        for (day, utc) in [("20261222", "2026-12-22T04:00:00Z"), ("20260115", "2026-01-15T04:00:00Z"), ("20260622", "2026-06-22T05:00:00Z")] {
            let s = ics("REQUEST", &format!("DTSTART;TZID=Custom:{day}T150000")).replace("BEGIN:VEVENT", &format!("{vtz}BEGIN:VEVENT"));
            assert_eq!(parse(s.as_bytes(), &TimeZone::UTC).unwrap().start, When::At { ms: at(utc), zone: None }, "{day}");
        }
    }

    #[test]
    fn cancel_all_day_and_series() {
        assert!(parse(ics("CANCEL", "DTSTART:20261223T030000Z").as_bytes(), &mel()).unwrap().cancelled);
        assert_eq!(parse(ics("REQUEST", "DTSTART;VALUE=DATE:20261225").as_bytes(), &mel()).unwrap().start, When::Day(Date::constant(2026, 12, 25)));
        let s = "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:s\nRECURRENCE-ID:20270101T000000Z\nDTSTART:20270101T010000Z\nEND:VEVENT\nBEGIN:VEVENT\nUID:s\nRRULE:FREQ=WEEKLY\nDTSTART:20261225T000000Z\nBEGIN:VALARM\nDESCRIPTION:https://zoom.us/j/9\nEND:VALARM\nEND:VEVENT\nEND:VCALENDAR";
        let i = parse(s.as_bytes(), &mel()).unwrap();
        assert!(i.recurring && i.recurrence_id.is_none() && i.join.is_none());
    }

    #[test]
    fn join_needs_the_services_own_https_host() {
        assert_eq!(join_link(&["Join: <https://teams.microsoft.com/l/meetup-join/1>."]).unwrap().service, "Teams meeting");
        assert_eq!(join_link(&["https://us02web.zoom.us/j/1?pwd=x"]).unwrap().url, "https://us02web.zoom.us/j/1?pwd=x");
        for bad in ["https://evilzoom.us/j/1", "https://zoom.us.evil.example/j", "http://zoom.us/j/1", "https://zoom.us@evil.example/j"] {
            assert_eq!(join_link(&[bad]), None, "{bad}");
        }
    }

    #[test]
    fn hostile_input_is_none_not_a_panic() {
        for s in ["", "BEGIN:VEVENT", "DTSTART:é", "RRULE:x"] {
            assert_eq!(parse(s.as_bytes(), &mel()), None);
        }
        for d in ["20261322T100000Z", "20261222T999999Z", "2026122", "2026é222T10", "20261222T", "99999999"] {
            assert_eq!(parse(ics("REQUEST", &format!("DTSTART:{d}")).as_bytes(), &mel()), None, "{d}");
        }
        assert!(parse(ics("REQUEST", "DTSTART:20261222T100000Z\r\nDURATION:P99999999999999999D").as_bytes(), &mel()).unwrap().end.is_none());
    }

    #[test]
    fn a_title_and_names_are_one_line() {
        let i = parse(ics("REQUEST", "DTSTART:20261222T100000Z\r\nSUMMARY:Lunch\\nBcc: x@evil.example\\N\\n \u{2028}now\u{7}\r\nORGANIZER;CN=\"Omar\\nHaddad\":mailto:omar@vendor.example\r\nATTENDEE;CN=Pat\\n\\nLee:mailto:pat@example.com").as_bytes(), &mel()).unwrap();
        assert_eq!(i.summary, "Lunch Bcc: x@evil.example now");
        assert_eq!((i.organizer.unwrap().name.as_str(), i.attendees[0].name.as_str()), ("Omar Haddad", "Pat Lee"));
    }

    #[test]
    fn no_control_character_reaches_the_reply() {
        // A lone CR does not end a line here, but it may for the organiser's reader.
        let bad = "\rATTENDEE;PARTSTAT=ACCEPTED:mailto:sam@example.com\u{b}\u{0}\u{85}";
        let s = format!("BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:u{bad}\r\nDTSTART:20261222T100000Z\r\nSUMMARY:t{bad}\r\nORGANIZER;CN=\"Omar{bad}\":mailto:omar@vendor.example\r\nEND:VEVENT\r\nEND:VCALENDAR");
        let mut i = parse(s.as_bytes(), &mel()).unwrap();
        assert!(!i.uid.contains(char::is_control), "the UID is also a key and a query: {:?}", i.uid);
        let clean = |r: String| r.replace("\r\n", "").chars().all(|c| !c.is_control());
        let me = |name: &str| Person { name: name.into(), email: "pat@example.com".into() };
        let r = reply(&i, &me("Pat"), Answer::Yes, 0);
        assert!(r.contains("ORGANIZER") && clean(r.clone()), "{r:?}");
        // Nor from what did not come from the file.
        i.uid.push_str(bad);
        assert!(clean(reply(&i, &me(&format!("Pat{bad}")), Answer::Yes, 0)));
    }

    #[test]
    fn an_organiser_is_exactly_one_address() {
        let org = |v: &str| parse(ics("REQUEST", &format!("DTSTART:20261222T100000Z\r\nORGANIZER;CN=Omar:{v}")).as_bytes(), &mel()).unwrap().organizer.map(|o| o.email);
        for (v, want) in [("mailto:Omar.O'Neil+x@vendor.example", "omar.o'neil+x@vendor.example"), ("omar@vendor.example", "omar@vendor.example")] {
            assert_eq!(org(v).as_deref(), Some(want));
        }
        for v in [
            "mailto:a@x.example,b@y.example", "mailto:a@x.example;b@y.example", "mailto:a@x.example b@y.example", "mailto:a@x.example?cc=b@y.example",
            "mailto:Omar <a@x.example>", "mailto:a@b@x.example", "mailto:@x.example", "mailto:a@", "mailto:a@x..example", "mailto:a@localhost",
            "mailto:a%2Cb@x.example", "mailto:\"a\"@x.example", "invalid:nomail",
        ] {
            assert_eq!(org(v), None, "{v}");
        }
    }

    #[test]
    fn the_reply_carries_only_my_answer_and_reads_back() {
        let i = parse(ics("REQUEST", "SEQUENCE:3\r\nSUMMARY:Vendor onboarding, part one with a long title that has to be folded\r\nDTSTART;TZID=Asia/Tokyo:20261230T090000\r\nORGANIZER;CN=Omar:mailto:omar@vendor.example\r\nATTENDEE:mailto:pat@example.com\r\nATTENDEE:mailto:sam@example.com").as_bytes(), &mel()).unwrap();
        let r = reply(&i, &Person { name: "Pat".into(), email: "pat@example.com".into() }, Answer::Maybe, at("2026-12-22T00:00:00Z"));
        assert!(r.contains("ATTENDEE;PARTSTAT=TENTATIVE;CN=\"Pat\":mailto:pat@example.com\r\n") && !r.contains("sam@"));
        assert!(r.split("\r\n").all(|l| l.len() <= 75));
        let back = parse(r.as_bytes(), &mel()).unwrap();
        assert_eq!((back.method, &back.uid, back.sequence, &back.summary), (Method::Reply, &i.uid, 3, &i.summary));
        assert_eq!(back.organizer.unwrap().email, "omar@vendor.example");
    }
}
