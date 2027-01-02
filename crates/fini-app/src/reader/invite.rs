//! Invite cards (REQ-ATT-22, REQ-ATT-23, REQ-ATT-41; D178, D179, D182),
//! without GPUI: what each invite's card says, what its buttons ask Google
//! Calendar to do, and the answers Fini remembers. `views::reader::invite`
//! draws a [`Face`] and hands clicks to [`Desk`].
//!
//! Every write starts at [`Desk::click`], which only a click on a card or on
//! the consent sheet calls, or at [`Desk::answer`], which only a click or a key
//! in the Calendar view calls (D204), and needs the app's one `HumanCaller` to
//! run (REQ-ATT-23). No menu, palette entry or MCP tool reaches it.

use crate::calendar::answers::{self, Ask, Kept};
use fini_core::ids::AccountId;
use fini_core::HumanCaller;
use fini_mime::invite::{Answer, Invite, Join, Method, Person, When};
use fini_mime::ParsedMessage;
use fini_provider::calendar::{CalendarApi, CalendarError, CalendarEvent, Consent, EventTime, NewEvent, Response};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

/// Every account's calendar, by account.
pub type Calendars = BTreeMap<AccountId, Arc<dyn CalendarApi>>;

/// What an invite's key in the account's stored state starts with.
const STATE: &str = "invite:";

/// One invite: the account the mail is in, the event, and the instance of a
/// series when it is about one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub account: AccountId,
    pub uid: String,
    pub instance: String,
}

impl Key {
    pub fn new(account: &AccountId, i: &Invite) -> Key {
        let instance = match &i.recurrence_id {
            None => String::new(),
            Some(When::At { ms, .. }) => ms.to_string(),
            Some(When::Day(d)) => d.to_string(),
        };
        Key { account: account.clone(), uid: i.uid.clone(), instance }
    }

    fn state(&self) -> String {
        format!("{STATE}{}|{}", self.uid, self.instance)
    }
}

/// The invite in a message, if it has one a card is for: a request or a
/// cancellation (a guest's reply is only a chip).
pub fn of_message(m: &ParsedMessage, zone: &TimeZone) -> Option<Rc<Invite>> {
    let (parts, _) = fini_mime::message::parts_and_html(&m.raw);
    let part = parts.iter().find(|p| p.mime_type == "text/calendar")?;
    let mut i = fini_mime::invite::parse(&part.bytes, zone)?;
    if !matches!(i.method, Method::Request | Method::Cancel) {
        return None;
    }
    if i.join.is_none() {
        let texts: Vec<&str> = m.text_bodies.iter().map(|b| b.text.as_str()).chain(m.html_bodies.iter().map(String::as_str)).collect();
        i.join = fini_mime::invite::join_link(&texts);
    }
    Some(Rc::new(i))
}

/// What Fini remembers of an invite, in the account's encrypted store.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Remembered {
    /// `yes` | `maybe` | `no`
    answer: Option<String>,
    at_ms: i64,
    /// The time answered for.
    start: String,
    /// The calendar it was added to, when not the mail account's own.
    calendar: Option<String>,
    /// Google told the organiser: not of an event Fini added (D182).
    told: bool,
    /// "Email my answer": the send's key, the answer it carries and whether it went.
    email: Option<(String, String, bool)>,
}

fn word(a: Answer) -> &'static str {
    match a {
        Answer::Yes => "yes",
        Answer::Maybe => "maybe",
        Answer::No => "no",
    }
}

fn said(r: Response) -> Option<Answer> {
    [Answer::Yes, Answer::Maybe, Answer::No].into_iter().find(|a| response(*a) == r)
}

fn answer_of(w: &str) -> Option<Answer> {
    [Answer::Yes, Answer::Maybe, Answer::No].into_iter().find(|a| word(*a) == w)
}

impl Remembered {
    /// The calendar the event is in, for an invite in `mail`'s mail.
    pub fn calendar_of(&self, mail: &AccountId) -> AccountId {
        self.calendar.as_deref().map(AccountId::new).unwrap_or_else(|| mail.clone())
    }

    /// The send that carries the emailed answer.
    pub fn email_key(&self) -> Option<&str> {
        self.email.as_ref().map(|(k, ..)| k.as_str())
    }

    /// The email went, or was taken back and may be offered again.
    fn email_ended(&mut self, sent: bool) {
        match &mut self.email {
            Some(e) if sent => e.2 = true,
            e => *e = None,
        }
    }

    /// As if this answer had been given in Fini then (captures).
    pub fn set(&mut self, a: Answer, at_ms: i64, told: bool) {
        (self.answer, self.at_ms, self.told) = (Some(word(a).into()), at_ms, told);
    }

    /// When this answer was given in Fini, and whether the organiser was told.
    pub fn given(&self, r: Response) -> Option<(i64, bool)> {
        (self.at_ms > 0 && self.answer().is_some_and(|a| response(a) == r)).then_some((self.at_ms, self.told))
    }

    pub fn answer(&self) -> Option<Answer> {
        self.answer.as_deref().and_then(answer_of)
    }
}

/// What the calendar says about an invite.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Lookup {
    #[default]
    NotAsked,
    Asking,
    Found(CalendarEvent),
    /// The calendar has no event with this UID.
    Missing,
    /// It has the series, but not the instance the invite is about.
    NoInstance,
    Failed(CalendarError),
}

/// What a card has folded out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Fold {
    #[default]
    None,
    /// Change answer: the three buttons.
    Answers,
    /// The account picker.
    Accounts,
}

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub lookup: Lookup,
    pub busy: bool,
    /// What went wrong with the last click.
    pub error: Option<String>,
    pub remembered: Remembered,
    /// What is remembered of it could not be read.
    pub unread: bool,
    /// The answer on its way was given in the Calendar view: offline it waits.
    pub ask: Option<Ask>,
    pub fold: Fold,
}

/// A click the calendar permission has to come before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Answer(Answer),
    Add,
    /// Connect in the Calendar view: the events, and nothing after that.
    Show,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Explain,
    Waiting,
    Declined,
}

/// The consent sheet (REQ-PRV-31): one per account, before Google's own page.
#[derive(Clone, Debug)]
pub struct Sheet {
    /// The invite clicked on; `None` when the Calendar view asks (`Want::Show`).
    pub about: Option<(Key, Rc<Invite>)>,
    /// The account whose calendar needs the permission.
    pub calendar: AccountId,
    pub want: Want,
    pub step: Step,
    /// Why it was not given, when it was not simply refused.
    pub why: Option<String>,
    ticket: u64,
}

impl Sheet {
    pub fn is_for(&self, key: &Key) -> bool {
        self.about.as_ref().is_some_and(|(k, _)| k == key)
    }
}

/// A click on a card or the sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    Answer(Answer),
    Add,
    /// Open or close a fold.
    Fold(Fold),
    /// The calendar Add to Google Calendar adds to.
    Calendar(AccountId),
    Open(String),
    /// Email my answer (REQ-ATT-41).
    Email,
}

/// Work for the I/O runtime ([`run`]).
#[derive(Clone, Debug)]
pub enum Job {
    Lookup { key: Key, calendar: AccountId },
    Answer { key: Key, calendar: AccountId, event: Option<CalendarEvent>, answer: Answer, start: String },
    Add { key: Key, calendar: AccountId, event: NewEvent },
    Consent { calendar: AccountId, ticket: u64 },
    /// An answer that waited. `left_ms`: until its event begins.
    Waited { ask: Ask, left_ms: u64 },
}

#[derive(Debug)]
pub enum Done {
    Lookup { key: Key, found: Lookup },
    /// `Err` holds what the lookup before the answer found, when there was no event to answer.
    Answered { key: Key, answer: Answer, start: String, result: Result<CalendarEvent, Lookup> },
    Added { key: Key, calendar: AccountId, result: Result<CalendarEvent, CalendarError> },
    Consent { calendar: AccountId, ticket: u64, result: Consent },
    Waited { ask: Ask, result: Result<CalendarEvent, Kept> },
}

async fn find(api: &dyn CalendarApi, key: &Key) -> Lookup {
    let events = match api.events_by_uid(&key.uid).await {
        Ok(e) => e,
        Err(e) => return Lookup::Failed(e),
    };
    if events.is_empty() {
        return Lookup::Missing;
    }
    // About one date of a series: that instance only, never the whole series.
    let hit = match key.instance.parse::<i64>() {
        Ok(ms) => events.iter().find(|e| e.original_start_ms == Some(ms)),
        Err(_) if !key.instance.is_empty() => None,
        Err(_) => events.iter().find(|e| e.original_start_ms.is_none()).or(if events.len() == 1 { events.first() } else { None }),
    };
    hit.cloned().map_or(Lookup::NoInstance, Lookup::Found)
}

fn response(a: Answer) -> Response {
    match a {
        Answer::Yes => Response::Accepted,
        Answer::Maybe => Response::Tentative,
        Answer::No => Response::Declined,
    }
}

/// The address an answer is given with. Of an event of Week or Month Fini has
/// none, for guests' addresses are not kept there: then Google is asked.
async fn guest(api: &dyn CalendarApi, id: &str, me: String) -> Result<String, CalendarError> {
    if !me.is_empty() {
        return Ok(me);
    }
    let e = api.event("primary", id).await?;
    let address = e.and_then(|e| e.guests.into_iter().find(|g| g.me)).map(|g| g.person.address).filter(|a| !a.is_empty());
    address.ok_or_else(|| CalendarError::Other("Google Calendar doesn't list you as a guest of this event any more.".into()))
}

/// Do one job. The writes need the app's `HumanCaller` (REQ-ATT-23).
pub async fn run(job: Job, calendars: Calendars, human: Option<&HumanCaller>) -> Done {
    let not_ready = || CalendarError::Other("Fini is still starting. Try again in a moment.".into());
    let gone = || CalendarError::Other("This account has no calendar in Fini.".into());
    match job {
        Job::Lookup { key, calendar } => {
            let found = match calendars.get(&calendar) {
                Some(api) => find(api.as_ref(), &key).await,
                None => Lookup::Failed(gone()),
            };
            Done::Lookup { key, found }
        }
        Job::Answer { key, calendar, event, answer, start } => {
            let (Some(api), Some(human)) = (calendars.get(&calendar), human) else {
                return Done::Answered { key, answer, start, result: Err(Lookup::Failed(if human.is_none() { not_ready() } else { gone() })) };
            };
            let found = match event {
                Some(e) => Lookup::Found(e),
                None => find(api.as_ref(), &key).await,
            };
            let result = match found {
                Lookup::Found(e) => match e.me.clone() {
                    // Not a guest, or the organiser: there is no answer to set.
                    Some((me, _)) if !e.mine => match guest(api.as_ref(), &e.id, me).await {
                        Ok(me) => api.answer(human, &e.id, &me, response(answer)).await.map_err(Lookup::Failed),
                        Err(e) => Err(Lookup::Failed(e)),
                    },
                    _ => Err(Lookup::Found(e)),
                },
                other => Err(other),
            };
            Done::Answered { key, answer, start, result }
        }
        Job::Add { key, calendar, event } => {
            let result = match (calendars.get(&calendar), human) {
                // Added elsewhere since the card looked: use that one.
                (Some(api), Some(h)) => match find(api.as_ref(), &key).await {
                    Lookup::Found(e) => Ok(e),
                    Lookup::Failed(e) => Err(e),
                    _ => api.import(h, &event).await,
                },
                (_, None) => Err(not_ready()),
                (None, _) => Err(gone()),
            };
            Done::Added { key, calendar, result }
        }
        Job::Waited { ask, left_ms } => {
            // The first clock stands still while the Mac sleeps, and the second can be set back.
            let (began, at) = (std::time::Instant::now(), std::time::SystemTime::now());
            let late = || began.elapsed().max(at.elapsed().unwrap_or_default()).as_millis() as u64 >= left_ms;
            let result = match (calendars.get(&ask.account), human) {
                (Some(api), Some(h)) => match answers::check(api.as_ref(), &ask).await {
                    Ok(true) => Ok(CalendarEvent { me: ask.event().me.map(|(me, _)| (me, ask.answer)), ..ask.event() }),
                    Ok(false) => {
                        let (id, me) = (&ask.target, ask.event().me.map(|x| x.0).unwrap_or_default());
                        match guest(api.as_ref(), id, me).await {
                            Ok(_) if late() => Err(Kept::Started),
                            Ok(me) => api.answer(h, id, &me, ask.answer).await.map_err(Kept::Failed),
                            Err(e) => Err(Kept::Failed(e)),
                        }
                    }
                    Err(k) => Err(k),
                },
                (_, None) => Err(Kept::Failed(not_ready())),
                (None, _) => Err(Kept::Failed(gone())),
            };
            Done::Waited { ask, result }
        }
        Job::Consent { calendar, ticket } => {
            let result = match calendars.get(&calendar) {
                Some(api) => api.request_access().await,
                None => Consent::Failed(gone().to_string()),
            };
            Done::Consent { calendar, ticket, result }
        }
    }
}

/// An account as a card needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Who {
    pub id: AccountId,
    pub label: String,
    pub address: String,
    /// 1–8, the Settings swatches.
    pub colour: u8,
    /// It has a calendar, and the permission for it.
    pub granted: bool,
}

/// What an invite's card is drawn from, besides its [`Entry`].
pub struct Facts<'a> {
    pub invite: &'a Invite,
    /// The mail's account first, then the others with a calendar.
    pub accounts: &'a [Who],
    /// The address the invite was sent to.
    pub sent_to: &'a str,
    /// The time an earlier message of the thread gave this event.
    pub earlier: Option<(When, Option<When>)>,
    pub now_ms: i64,
    pub zone: &'a TimeZone,
    /// Where "Email my answer" is: its send is still held, or in the Outbox.
    pub email: Option<Email>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Email {
    Held,
    Outbox,
}

/// A colour by its place in the design, for the view to look up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Warn,
    Danger,
    Ok,
    Muted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Primary,
    Plain,
    /// The answer already given.
    Given,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub label: String,
    pub act: Act,
    pub look: Look,
    /// Before the label.
    pub icon: Option<&'static str>,
    /// After it.
    pub trail: Option<&'static str>,
}

/// One invite's card, in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Face {
    pub month: String,
    pub day: String,
    pub title: String,
    pub time: String,
    pub was: Option<String>,
    pub sub: String,
    /// The event is off: its title and time are drawn faint.
    pub faint: bool,
    pub chip: (&'static str, String, Tone),
    pub buttons: Vec<Button>,
    /// The account picker, with the account it is on.
    pub picker: Option<Who>,
    pub picking: bool,
    pub join: Option<Join>,
    pub note: (&'static str, String, Tone),
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn zoned(ms: i64, zone: &TimeZone) -> Zoned {
    Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH).to_zoned(zone.clone())
}

fn date_of(w: &When, zone: &TimeZone) -> Date {
    match w {
        When::At { ms, .. } => zoned(*ms, zone).date(),
        When::Day(d) => *d,
    }
}

/// `Tue 22 Dec`, with the year when it is not this one.
fn day_label(d: Date, today: Date) -> String {
    let base = format!("{} {} {}", d.strftime("%a"), d.day(), MONTHS[d.month() as usize - 1]);
    if d.year() == today.year() { base } else { format!("{base} {}", d.year()) }
}

/// (`3:00`, `pm`)
fn clock(z: &Zoned) -> (String, &'static str) {
    let h = z.hour();
    (format!("{}:{:02}", if h % 12 == 0 { 12 } else { h % 12 }, z.minute()), if h < 12 { "am" } else { "pm" })
}

/// `3:00 – 3:30 pm`, `11:30 am – 1:00 pm`, or across days with the second day.
fn span(start: &Zoned, end: Option<&Zoned>, today: Date) -> String {
    let (a, am) = clock(start);
    let Some(end) = end.filter(|e| *e > start) else { return format!("{a} {am}") };
    let (b, pm) = clock(end);
    if end.date() != start.date() {
        format!("{a} {am} – {} {b} {pm}", day_label(end.date(), today))
    } else if am == pm {
        format!("{a} – {b} {pm}")
    } else {
        format!("{a} {am} – {b} {pm}")
    }
}

/// The zone's city, as macOS names it: `Australia/Melbourne` → `Melbourne`.
pub(crate) fn city(zone: &TimeZone) -> Option<String> {
    let n = zone.iana_name()?;
    n.contains('/').then(|| n.rsplit('/').next().unwrap_or(n).replace('_', " "))
}

/// The card's time line, in the user's own zone (REQ-ATT-22).
pub fn time_line(start: &When, end: Option<&When>, now_ms: i64, zone: &TimeZone) -> String {
    let today = zoned(now_ms, zone).date();
    let day = |d: Date| if d == today { "Today".to_string() } else { day_label(d, today) };
    match start {
        When::At { ms, .. } => {
            let s = zoned(*ms, zone);
            let e = match end {
                Some(When::At { ms, .. }) => Some(zoned(*ms, zone)),
                _ => None,
            };
            let place = city(zone).map(|c| format!(" ({c})")).unwrap_or_default();
            format!("{} · {}{place}", day(s.date()), span(&s, e.as_ref(), today))
        }
        When::Day(d) => {
            // DTEND is the day after the last one.
            let last = match end {
                Some(When::Day(e)) => e.checked_sub(1.day()).ok().filter(|l| l > d),
                _ => None,
            };
            match last {
                Some(l) => format!("{} – {} · All day", day(*d), day_label(l, today)),
                None => format!("{} · All day", day(*d)),
            }
        }
    }
}

/// `3:00 – 3:30 pm` in the user's zone.
pub fn clock_span(start_ms: i64, end_ms: i64, zone: &TimeZone) -> String {
    let s = zoned(start_ms, zone);
    span(&s, Some(&zoned(end_ms, zone)), s.date())
}

/// `Today 3:00 – 3:30 pm`, for a banner.
pub fn when_short(start: &When, end: Option<&When>, now_ms: i64, zone: &TimeZone) -> String {
    let full = time_line(start, end, now_ms, zone);
    full.split(" (").next().unwrap_or(&full).replace(" · ", " ")
}

/// Whether a one-off event has ended. A series is never over by its first date.
pub fn is_over(i: &Invite, now_ms: i64, zone: &TimeZone) -> bool {
    !i.recurring
        && match i.end.as_ref().unwrap_or(&i.start) {
            When::At { ms, .. } => *ms < now_ms,
            When::Day(d) => *d < zoned(now_ms, zone).date(),
        }
}

/// `1:00 – 1:30 pm in Tokyo`: the organiser's own clock, when it reads
/// differently from the user's (REQ-ATT-22). The day leads when that differs.
fn there_line(start: &When, end: Option<&When>, now_ms: i64, zone: &TimeZone) -> Option<String> {
    let When::At { ms, zone: Some(name) } = start else { return None };
    let theirs = TimeZone::get(name).ok()?;
    let place = city(&theirs)?;
    let (s, here) = (zoned(*ms, &theirs), zoned(*ms, zone));
    if s.offset() == here.offset() {
        return None;
    }
    let e = match end {
        Some(When::At { ms, .. }) => Some(zoned(*ms, &theirs)),
        _ => None,
    };
    let times = span(&s, e.as_ref(), s.date());
    let day = if s.date() == here.date() { String::new() } else { format!("{} ", day_label(s.date(), zoned(now_ms, zone).date())) };
    Some(format!("{day}{times} in {place}"))
}

/// `was 7:00 – 9:30 pm`, with the day when that changed too.
fn was_line(old: &(When, Option<When>), new: &When, now_ms: i64, zone: &TimeZone) -> String {
    let full = time_line(&old.0, old.1.as_ref(), now_ms, zone);
    let full = full.split(" (").next().unwrap_or(&full).to_string();
    match full.split_once(" · ") {
        Some((_, t)) if date_of(&old.0, zone) == date_of(new, zone) => format!("was {t}"),
        _ => format!("was {full}"),
    }
}

/// How a start is remembered, to tell a changed time from a changed title.
fn stamp(w: &When) -> String {
    match w {
        When::At { ms, .. } => ms.to_string(),
        When::Day(d) => d.to_string(),
    }
}

fn first(p: Option<&Person>) -> String {
    let n = p.map(|p| p.display()).unwrap_or_default();
    if n.is_empty() {
        "the organiser".into()
    } else if n.contains('@') {
        n.into()
    } else {
        n.split_whitespace().next().unwrap_or(n).trim_end_matches(',').into()
    }
}

/// A meeting service by its own name.
fn service(j: &Join) -> &str {
    if j.service == "Teams meeting" { "Microsoft Teams" } else { j.service }
}

fn capital(s: String) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn answers(primary: bool, given: Option<Answer>) -> Vec<Button> {
    [Answer::Yes, Answer::Maybe, Answer::No]
        .into_iter()
        .map(|a| Button {
            label: a.label().into(),
            act: Act::Answer(a),
            look: if given == Some(a) {
                Look::Given
            } else if primary && a == Answer::Yes {
                Look::Primary
            } else {
                Look::Plain
            },
            icon: None,
            trail: None,
        })
        .collect()
}

fn plain(label: &str, act: Act) -> Button {
    Button { label: label.into(), act, look: Look::Plain, icon: None, trail: None }
}

/// The event's page, or its day in Google Calendar.
fn calendar_url(e: &Entry, f: &Facts) -> String {
    match &e.lookup {
        Lookup::Found(CalendarEvent { link: Some(l), .. }) => l.clone(),
        _ => {
            let d = date_of(&f.invite.start, f.zone);
            format!("https://calendar.google.com/calendar/r/day/{}/{}/{}", d.year(), d.month(), d.day())
        }
    }
}

/// What went wrong, for a person.
pub fn trouble(e: &CalendarError) -> String {
    match e {
        CalendarError::NotGranted => "Fini doesn't have calendar permission on this account.".into(),
        CalendarError::ApiDisabled => "The Google Calendar API is off in your Google Cloud project. Turn it on there, then try again.".into(),
        CalendarError::Offline(_) => "Couldn't reach Google Calendar.".into(),
        CalendarError::Busy { .. } => "Google Calendar is busy. Try again in a few minutes.".into(),
        CalendarError::Other(m) => m.clone(),
    }
}

/// The card for an invite in its present state.
pub fn face(e: &Entry, f: &Facts) -> Face {
    let i = f.invite;
    let org = first(i.organizer.as_ref());
    let today = zoned(f.now_ms, f.zone).date();
    let date = date_of(&i.start, f.zone);
    let mail = &f.accounts[0];
    let target = e.remembered.calendar.as_deref().and_then(|c| f.accounts.iter().find(|w| w.id.as_str() == c)).unwrap_or(mail);

    let found = match &e.lookup {
        Lookup::Found(ev) => Some(ev),
        _ => None,
    };
    let cancelled = i.cancelled || found.is_some_and(|ev| ev.cancelled);
    let now_says = found.and_then(|ev| ev.me.as_ref()).and_then(|(_, r)| match r {
        Response::Accepted => Some(Answer::Yes),
        Response::Tentative => Some(Answer::Maybe),
        Response::Declined => Some(Answer::No),
        Response::NeedsAction => None,
    });
    // Another account picked for Add shows the button before it has the permission.
    let missing = matches!(e.lookup, Lookup::Missing) && (target.granted || target.id != mail.id);
    let old = f.earlier.clone().filter(|(s, en)| *s != i.start || *en != i.end);
    let said = e.remembered.answer();
    let moved = old.is_some() || (said.is_some() && !e.remembered.start.is_empty() && e.remembered.start != stamp(&i.start));

    let mut sub: Vec<String> = there_line(&i.start, i.end.as_ref(), f.now_ms, f.zone).into_iter().collect();
    match &i.join {
        Some(j) => sub.push(service(j).into()),
        None if !i.location.trim().is_empty() && !i.location.contains("://") => sub.push(i.location.trim().replace('\n', ", ")),
        None => {}
    }
    if let Some(o) = &i.organizer {
        sub.push(format!("{} organised", o.display()));
    }
    let alias = !f.sent_to.is_empty() && !f.sent_to.eq_ignore_ascii_case(&mail.address);
    if missing && alias && !cancelled {
        sub.push(format!("sent to {}", f.sent_to));
    } else if !cancelled && !i.attendees.is_empty() {
        let n = i.attendees.len();
        sub.push(format!("{n} guest{}", if n == 1 { "" } else { "s" }));
    }
    let mut face = Face {
        month: MONTHS[date.month() as usize - 1].to_uppercase(),
        day: date.day().to_string(),
        title: if i.summary.trim().is_empty() { "(No title)".into() } else { i.summary.trim().into() },
        time: time_line(&i.start, i.end.as_ref(), f.now_ms, f.zone),
        was: old.as_ref().filter(|_| !cancelled).map(|o| was_line(o, &i.start, f.now_ms, f.zone)),
        sub: sub.join(" · "),
        faint: cancelled,
        chip: ("calendar-plus", "New invite".into(), Tone::Accent),
        buttons: answers(true, None),
        picker: None,
        picking: false,
        join: i.join.clone(),
        note: ("info", format!("Your answer updates the event in Google Calendar, and Google tells {org}."), Tone::Muted),
    };
    let open = |label: &str| plain(label, Act::Open(calendar_url(e, f)));

    if cancelled {
        face.chip = ("calendar-x", "Cancelled".into(), Tone::Danger);
        face.buttons = vec![open("Open in Google Calendar")];
        face.join = None;
        let who = if i.cancelled { format!("{} cancelled it.", capital(org.clone())) } else { "This event was cancelled.".into() };
        let gone = target.granted && (matches!(e.lookup, Lookup::Missing) || found.is_some_and(|ev| ev.cancelled));
        let rest = if gone {
            " Google Calendar has already removed it."
        } else if found.is_some() {
            " It is still in Google Calendar."
        } else {
            ""
        };
        face.note = ("check", format!("{who}{rest}"), Tone::Muted);
    } else if missing {
        let several = f.accounts.len() > 1;
        face.chip = ("calendar-search", "Not in your calendar".into(), Tone::Warn);
        face.buttons = vec![Button { label: "Add to Google Calendar".into(), act: Act::Add, look: Look::Primary, icon: Some("calendar-plus"), trail: None }];
        face.picker = several.then(|| target.clone());
        face.picking = several && e.fold == Fold::Accounts;
        face.join = None;
        let why = if alias { "This went to an alias Google Calendar doesn't see." } else { "Google Calendar doesn't have this event." };
        face.note = ("info", format!("{why} Add it first, then answer. Fini never replies by email on its own."), Tone::Muted);
    } else if matches!(e.lookup, Lookup::NoInstance) && target.granted {
        face.buttons = vec![open("Open in Google Calendar")];
        face.note = ("info", "This invite is for one date of a repeating event, and Fini couldn't tell which one. Answer it in Google Calendar.".into(), Tone::Muted);
    } else if found.is_some_and(|ev| ev.mine) {
        face.chip = ("calendar-check", "In your calendar".into(), Tone::Muted);
        face.buttons = vec![open("Open in Google Calendar")];
        face.note = ("info", "You organise this event, so there is no answer to send. Change it in Google Calendar.".into(), Tone::Muted);
    } else if found.is_some_and(|ev| ev.me.is_none()) {
        face.chip = ("calendar-check", "In your calendar".into(), Tone::Muted);
        face.buttons = vec![open("Open in Google Calendar")];
        face.note = ("info", "The event doesn't list this account as a guest, so there is no answer to set.".into(), Tone::Muted);
    } else if let Some(a) = now_says {
        let imported = found.is_some_and(|ev| ev.imported);
        face.chip = match a {
            Answer::Yes => ("circle-check", "Going".into(), Tone::Ok),
            Answer::Maybe => ("circle-check", "Maybe".into(), Tone::Muted),
            Answer::No => ("x", "Not going".into(), Tone::Muted),
        };
        let changing = e.fold == Fold::Answers;
        face.buttons = if changing {
            answers(false, Some(a))
        } else {
            vec![Button { label: "Change answer".into(), act: Act::Fold(Fold::Answers), look: Look::Plain, icon: None, trail: Some("chevron-down") }]
        };
        // The day is known only for an answer given in Fini.
        let head = if said == Some(a) && e.remembered.at_ms > 0 {
            let d = zoned(e.remembered.at_ms, f.zone).date();
            if d == today { format!("You answered {} today.", a.label()) } else { format!("You answered {} on {}.", a.label(), day_label(d, today)) }
        } else {
            format!("Your answer in Google Calendar is {}.", a.label())
        };
        let mailed = e.remembered.email.as_ref().filter(|(_, w, _)| w == word(a));
        let tail = match (imported, mailed, f.email) {
            (false, ..) if said == Some(a) => format!("Google told {org}."),
            (false, ..) => String::new(),
            (true, Some((_, _, true)), _) => format!("You emailed {org} your answer."),
            (true, Some(_), Some(Email::Held)) => format!("Emailing {org} in a moment. Undo stops it."),
            (true, Some(_), Some(Email::Outbox)) => format!("Your email to {org} is in the Outbox."),
            _ => {
                let base = format!("You added this event yourself, so Google doesn't tell {org}.");
                match &i.organizer {
                    Some(o) if !changing => {
                        face.buttons.push(Button { label: "Email my answer".into(), act: Act::Email, look: Look::Plain, icon: Some("send"), trail: None });
                        // The name is the sender's choice; the address is where it goes.
                        format!("{base} Email my answer goes to {}.", o.email)
                    }
                    _ => base,
                }
            }
        };
        face.note = ("check", format!("{head} {tail}").trim_end().into(), Tone::Muted);
    } else {
        if moved {
            face.chip = ("calendar-sync", "Time changed".into(), Tone::Warn);
            face.join = None;
            if let Some(a) = said {
                face.buttons = answers(false, Some(a));
                face.note = ("history", format!("You said {0} before the time changed. Tap {0} to confirm it.", a.label()), Tone::Muted);
            }
        }
        if !target.granted {
            face.join = None;
            face.note = ("key-round", format!("First answer on {}: Fini explains, then Google asks once for calendar permission.", target.label), Tone::Muted);
        } else if found.is_some_and(|ev| ev.imported) {
            face.note = ("info", format!("Added. Your answer is saved in your calendar, but Google doesn't tell {org}. You can email it after you answer."), Tone::Muted);
        } else if let Lookup::Failed(err) = &e.lookup {
            face.note = ("circle-alert", trouble(err), Tone::Warn);
        }
    }
    if e.busy {
        face.note = ("send", if missing { "Adding it to Google Calendar…".into() } else { "Sending your answer to Google Calendar…".into() }, Tone::Muted);
    } else if let Some(m) = &e.error {
        face.note = ("circle-alert", m.clone(), Tone::Warn);
    }
    face
}

/// "Email my answer" (REQ-ATT-41): who it goes to, its subject and text, and
/// the iTIP reply for the organiser's calendar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    pub to: String,
    pub subject: String,
    pub body: String,
    pub calendar: String,
}

pub fn letter(i: &Invite, me: &Person, a: Answer, now_ms: i64, zone: &TimeZone) -> Option<Letter> {
    let to = i.organizer.as_ref()?.email.clone();
    let (head, said) = match a {
        Answer::Yes => ("Accepted", "accepted"),
        Answer::Maybe => ("Tentative", "tentatively accepted"),
        Answer::No => ("Declined", "declined"),
    };
    Some(Letter {
        to,
        subject: format!("{head}: {}", i.summary.trim()),
        body: format!("{} has {said} this invitation.\n\n{}\n{}\n", me.display(), i.summary.trim(), time_line(&i.start, i.end.as_ref(), now_ms, zone)),
        calendar: fini_mime::invite::reply(i, me, a, now_ms),
    })
}

fn event_time(w: &When) -> EventTime {
    match w {
        When::At { ms, .. } => EventTime::At(Timestamp::from_millisecond(*ms).unwrap_or(Timestamp::UNIX_EPOCH).to_string()),
        When::Day(d) => EventTime::Day(d.to_string()),
    }
}

fn new_event(i: &Invite, me: &str) -> NewEvent {
    let end = i.end.clone().unwrap_or_else(|| match &i.start {
        When::Day(d) => When::Day(d.checked_add(1.day()).unwrap_or(*d)),
        at => at.clone(),
    });
    let o = i.organizer.clone().unwrap_or_default();
    NewEvent {
        ical_uid: i.uid.clone(),
        sequence: i.sequence,
        summary: i.summary.clone(),
        location: if i.location.is_empty() { i.join.as_ref().map(|j| j.url.clone()).unwrap_or_default() } else { i.location.clone() },
        start: event_time(&i.start),
        end: event_time(&end),
        organizer: (o.name, o.email),
        me: me.into(),
    }
}

/// An answer Google took.
pub struct Answered {
    pub account: AccountId,
    pub event: String,
    pub to: Response,
    /// The event's title, when it was answered in the Calendar view.
    pub title: Option<String>,
}

/// The invites this window's thread knows: shared by every window.
#[derive(Default)]
pub struct Desk {
    entries: BTreeMap<Key, Entry>,
    pub sheet: Option<Sheet>,
    jobs: Vec<Job>,
    tickets: u64,
    /// Accounts the permission was given to or taken from since the last
    /// [`Desk::take_grants`], for Settings to keep.
    grants: Vec<(AccountId, bool)>,
    /// Answers Google took, by account and event, for the Calendar's days.
    answered: Vec<Answered>,
    /// What became of answers that waited, for the window to say.
    news: Vec<String>,
    /// Accounts whose permission Google took away, until it is given again. Not
    /// those the user removed it from: their reminders stop at once.
    pub lost: BTreeSet<AccountId>,
    /// The user's time zone; the system's unless a test or capture set it.
    zone: Option<TimeZone>,
}

/// What the window does after a click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// Nothing, or a job is waiting in [`Desk::take_jobs`].
    Redraw,
    OpenUrl(String),
    /// Put this in the undo-send hold, then tell [`Desk::mailed`] its key.
    Mail(Answer),
}

impl Desk {
    pub fn zone(&self) -> TimeZone {
        self.zone.clone().unwrap_or_else(TimeZone::system)
    }

    pub fn set_zone(&mut self, z: TimeZone) {
        self.zone = Some(z);
    }

    /// The invite's entry, its remembered answer read from the store the first time.
    pub fn entry(&mut self, key: &Key) -> &mut Entry {
        self.entries.entry(key.clone()).or_insert_with(|| {
            let was = recall(key);
            Entry { unread: was.is_err(), remembered: was.unwrap_or_default(), ..Entry::default() }
        })
    }

    /// An answer to this meeting, one of its dates or its series, is on its way.
    /// The next one waits for it, or Google could take them in the wrong order.
    fn sending(&self, key: &Key) -> bool {
        self.entries.iter().any(|(k, e)| e.busy && k.account == key.account && k.uid == key.uid)
    }

    /// The entry, when this invite was looked at or answered since the launch.
    pub fn known(&self, key: &Key) -> Option<&Entry> {
        self.entries.get(key)
    }

    /// A person answered in the Calendar view, by a click or a key (D204). The
    /// events are there, so the permission is too. `offline`: Google can't be
    /// reached, so the answer waits.
    pub fn answer(&mut self, ask: Ask, offline: bool, now_ms: i64) {
        let key = ask.key();
        if self.sending(&key) {
            return;
        }
        self.entry(&key).error = None;
        answers::superseded(&key);
        if offline || answers::before(&key).is_some() {
            return self.keep(ask, now_ms);
        }
        let Some(answer) = said(ask.answer) else { return };
        let e = self.entry(&key);
        e.busy = true;
        e.ask = Some(ask.clone());
        self.jobs.push(Job::Answer { key, calendar: ask.account.clone(), event: Some(ask.event()), answer, start: String::new() });
    }

    fn keep(&mut self, ask: Ask, now_ms: i64) {
        let key = ask.key();
        if let Err(k) = answers::hold(ask.clone(), now_ms) {
            self.entry(&key).error = Some(ask.why(&k));
        }
        // Google may be back already.
        crate::calendar::live::read_again(0);
    }

    /// Send the answers that waited, one of an account at a time.
    pub fn send_waiting(&mut self, now_ms: i64) {
        for ask in answers::due() {
            let out = self.entries.iter().any(|(k, e)| k.account == ask.account && e.busy);
            if !out && ask.start_ms > now_ms {
                self.entry(&ask.key()).busy = true;
                self.jobs.push(Job::Waited { left_ms: (ask.start_ms - now_ms) as u64, ask });
            }
        }
        for ask in answers::begun(now_ms) {
            if !self.entry(&ask.key()).busy {
                self.give_up(&ask, &Kept::Started);
            }
        }
    }

    fn give_up(&mut self, ask: &Ask, k: &Kept) {
        answers::ended(ask);
        let why = ask.why(k);
        self.entry(&ask.key()).error = Some(why.clone());
        self.news.push(why);
    }

    pub fn take_answered(&mut self) -> Vec<Answered> {
        std::mem::take(&mut self.answered)
    }

    pub fn take_news(&mut self) -> Vec<String> {
        std::mem::take(&mut self.news)
    }

    /// The account whose calendar this invite is answered in.
    fn calendar(&mut self, key: &Key) -> AccountId {
        self.entry(key).remembered.calendar_of(&key.account)
    }

    /// An invite's card is on screen: look its event up once, when Fini may.
    pub fn seen(&mut self, key: &Key, granted: bool) {
        let calendar = self.calendar(key);
        let e = self.entry(key);
        if granted && e.lookup == Lookup::NotAsked {
            e.lookup = Lookup::Asking;
            self.jobs.push(Job::Lookup { key: key.clone(), calendar });
        }
    }

    /// A person clicked on an invite's card. `accounts` is [`Facts::accounts`].
    pub fn click(&mut self, key: &Key, invite: &Rc<Invite>, accounts: &[Who], act: Act) -> Next {
        let calendar = self.calendar(key);
        let out = self.sending(&Key { account: calendar.clone(), ..key.clone() });
        let e = self.entry(key);
        if e.busy {
            return Next::Redraw;
        }
        if let Act::Answer(a) = &act {
            if out {
                e.error = Some(format!("Fini is still sending another answer to this meeting, so your {} wasn't sent. Try again in a moment.", a.label()));
                return Next::Redraw;
            }
        }
        e.error = None;
        match act {
            Act::Open(u) => return Next::OpenUrl(u),
            Act::Fold(x) => e.fold = if e.fold == x { Fold::None } else { x },
            Act::Calendar(id) => {
                e.fold = Fold::None;
                if id != calendar {
                    e.remembered.calendar = Some(id.to_string());
                    // The other calendar may have it already.
                    e.lookup = if accounts.iter().any(|w| w.id == id && w.granted) { Lookup::NotAsked } else { Lookup::Missing };
                }
            }
            Act::Email => {
                if let Lookup::Found(CalendarEvent { me: Some((_, r)), mine: false, .. }) = &e.lookup {
                    if let Some(a) = said(*r) {
                        return Next::Mail(a);
                    }
                }
            }
            Act::Answer(a) => self.want(key, invite, accounts, calendar, Want::Answer(a)),
            Act::Add => self.want(key, invite, accounts, calendar, Want::Add),
        }
        Next::Redraw
    }

    /// Do what was clicked, after the consent sheet if this account has not
    /// given the calendar permission.
    fn want(&mut self, key: &Key, invite: &Rc<Invite>, accounts: &[Who], calendar: AccountId, want: Want) {
        let who = accounts.iter().find(|w| w.id == calendar);
        if !who.is_some_and(|w| w.granted) {
            self.tickets += 1;
            self.sheet = Some(Sheet { about: Some((key.clone(), invite.clone())), calendar, want, step: Step::Explain, why: None, ticket: self.tickets });
            return;
        }
        let me = who.map(|w| w.address.clone()).unwrap_or_default();
        if let Want::Answer(a) = want {
            let there = Key { account: calendar.clone(), ..key.clone() };
            answers::superseded(&there);
            if let Some(x) = answers::before(&there) {
                let why = format!("Your {} to “{}” still waits to be sent, so your {} wasn't sent. Answer again once it has gone, or take it back in Calendar.", answers::label(x.answer), x.title, a.label());
                self.entry(key).error = Some(why);
                return;
            }
        }
        let e = self.entry(key);
        e.busy = true;
        e.ask = None;
        e.fold = Fold::None;
        let job = match want {
            Want::Answer(answer) => {
                let event = match &e.lookup {
                    Lookup::Found(ev) => Some(ev.clone()),
                    _ => None,
                };
                Job::Answer { key: key.clone(), calendar, event, answer, start: stamp(&invite.start) }
            }
            Want::Add => Job::Add { key: key.clone(), calendar, event: new_event(invite, &me) },
            Want::Show => return,
        };
        self.jobs.push(job);
    }

    /// Connect in the Calendar view: the permission alone, to show the events.
    pub fn ask_to_show(&mut self, calendar: &AccountId) {
        self.tickets += 1;
        self.sheet = Some(Sheet { about: None, calendar: calendar.clone(), want: Want::Show, step: Step::Explain, why: None, ticket: self.tickets });
    }

    /// Continue to Google, or Try again.
    pub fn consent_continue(&mut self) {
        self.tickets += 1;
        let ticket = self.tickets;
        if let Some(s) = self.sheet.as_mut().filter(|s| s.step != Step::Waiting) {
            (s.step, s.why, s.ticket) = (Step::Waiting, None, ticket);
            self.jobs.push(Job::Consent { calendar: s.calendar.clone(), ticket });
        }
    }

    /// Not now, or Cancel: nothing is sent, whatever Google says later.
    pub fn consent_close(&mut self) {
        self.sheet = None;
    }

    pub fn take_jobs(&mut self) -> Vec<Job> {
        std::mem::take(&mut self.jobs)
    }

    pub fn take_grants(&mut self) -> Vec<(AccountId, bool)> {
        std::mem::take(&mut self.grants)
    }

    /// A job finished. `accounts` as in [`Desk::click`], and the time.
    pub fn done(&mut self, d: Done, address: impl Fn(&AccountId) -> String, now_ms: i64) {
        match d {
            Done::Lookup { key, found } => {
                self.noticed(&key, &found);
                self.entry(&key).lookup = found;
            }
            Done::Answered { key, answer, start, result } => {
                if let Err(l) = &result {
                    self.noticed(&key, l);
                }
                let calendar = self.calendar(&key);
                let e = self.entry(&key);
                e.busy = false;
                let ask = e.ask.take();
                match result {
                    Ok(ev) => {
                        self.answered.push(Answered { account: calendar, event: ev.id.clone(), to: response(answer), title: ask.as_ref().map(|a| a.title.clone()) });
                        let e = self.entry(&key);
                        e.remembered.told = !ev.imported;
                        e.lookup = Lookup::Found(ev);
                        e.remembered.answer = Some(word(answer).into());
                        e.remembered.at_ms = now_ms;
                        e.remembered.start = start;
                        remember(&key, e);
                    }
                    Err(Lookup::Failed(CalendarError::Offline(_))) if ask.is_some() => ask.into_iter().for_each(|a| self.keep(a, now_ms)),
                    Err(l) => {
                        let said = answer.label();
                        e.error = Some(match &l {
                            Lookup::Missing => format!("Google Calendar doesn't have this event, so your {said} wasn't sent. Add it first, then answer."),
                            Lookup::Found(ev) if ev.mine => format!("You organise this event, so your {said} wasn't sent. Change it in Google Calendar."),
                            Lookup::Failed(x) => format!("{} Your {said} wasn't sent.", trouble(x)),
                            _ => format!("Your {said} wasn't sent. Answer this one in Google Calendar."),
                        });
                        // What was known stays known when Google was out of reach.
                        if !matches!(l, Lookup::Failed(_)) {
                            e.lookup = l;
                        }
                    }
                }
            }
            Done::Waited { ask, result } => {
                let key = ask.key();
                self.entry(&key).busy = false;
                match result {
                    Ok(ev) => {
                        answers::went(&ask);
                        self.answered.push(Answered { account: ask.account.clone(), event: ask.target.clone(), to: ask.answer, title: Some(ask.title.clone()) });
                        let e = self.entry(&key);
                        e.remembered.answer = said(ask.answer).map(|a| word(a).into());
                        (e.remembered.at_ms, e.remembered.start, e.remembered.told) = (now_ms, String::new(), !ev.imported);
                        e.lookup = Lookup::Found(ev);
                        remember(&key, e);
                    }
                    // It goes on waiting for the next good read.
                    Err(Kept::Failed(CalendarError::Offline(_) | CalendarError::Busy { .. })) => answers::unreached(&ask.account),
                    Err(k) => {
                        if k == Kept::Failed(CalendarError::NotGranted) {
                            self.grants.push((ask.account.clone(), false));
                        }
                        self.give_up(&ask, &k);
                    }
                }
            }
            Done::Added { key, calendar, result } => {
                if let Err(CalendarError::NotGranted) = &result {
                    self.grants.push((calendar.clone(), false));
                }
                let e = self.entry(&key);
                e.busy = false;
                match result {
                    Ok(ev) => {
                        e.lookup = Lookup::Found(ev);
                        e.remembered.calendar = (calendar != key.account).then(|| calendar.to_string());
                        remember(&key, e);
                    }
                    Err(x) => e.error = Some(format!("{} The event wasn't added.", trouble(&x))),
                }
            }
            Done::Consent { calendar, ticket, result } => {
                if result == Consent::Granted {
                    self.grants.push((calendar.clone(), true));
                    // Cards waiting for the permission can look their event up now.
                    for (k, e) in self.entries.iter_mut() {
                        let on = e.remembered.calendar.as_deref().unwrap_or(k.account.as_str());
                        if on == calendar.as_str() && !matches!(e.lookup, Lookup::Found(_)) {
                            e.lookup = Lookup::NotAsked;
                        }
                    }
                }
                // Cancelled, or asked again since: the click is not carried out.
                let Some(s) = self.sheet.as_mut().filter(|s| s.ticket == ticket && s.step == Step::Waiting) else { return };
                match result {
                    Consent::Granted => {
                        let Some(s) = self.sheet.take() else { return };
                        let who = Who { address: address(&calendar), id: calendar.clone(), label: String::new(), colour: 1, granted: true };
                        if let Some((key, invite)) = &s.about {
                            self.want(key, invite, &[who], calendar, s.want);
                        }
                    }
                    Consent::Declined => s.step = Step::Declined,
                    Consent::WrongAccount(other) => (s.step, s.why) = (Step::Declined, Some(format!("You signed in as {other}. Choose {} on Google's page.", address(&calendar)))),
                    Consent::Failed(m) => (s.step, s.why) = (Step::Declined, Some(m)),
                }
            }
        }
    }

    /// The reminders' read of `account`'s events found the permission gone.
    pub fn permission_gone(&mut self, account: AccountId) {
        self.grants.push((account, false));
    }

    /// A lookup that found the permission gone: Settings must forget it too.
    fn noticed(&mut self, key: &Key, l: &Lookup) {
        if let Lookup::Failed(CalendarError::NotGranted) = l {
            let c = self.calendar(key);
            self.grants.push((c, false));
        }
    }

    /// "Email my answer" went into the undo-send hold under `send`.
    pub fn mailed(&mut self, key: &Key, a: Answer, send: String) {
        let e = self.entry(key);
        e.remembered.email = Some((send, word(a).into(), false));
        remember(key, e);
    }

    /// Undo took the email back (`sent` false), or it went. An invite not
    /// opened since the launch is known only to the store.
    fn mail_ended(&mut self, m: &MailEnd) {
        if let Some((k, e)) = self.entries.iter_mut().find(|(k, e)| k.account == m.account && e.remembered.email_key() == Some(&m.send)) {
            e.remembered.email_ended(m.sent);
            remember(k, e);
            return;
        }
        let Some(s) = crate::storage::installed() else { return };
        let stored = s.store.state_with_prefix(&m.account, STATE).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "invite: emailed answer not looked up");
            vec![]
        });
        for (state, bytes) in stored {
            let Ok(mut r) = serde_json::from_slice::<Remembered>(&bytes) else { continue };
            if r.email_key() == Some(&m.send) {
                r.email_ended(m.sent);
                put(&m.account, &state, &r);
            }
        }
    }
}

/// How an "Email my answer" send ended.
struct MailEnd {
    account: AccountId,
    send: String,
    sent: bool,
}

fn recall(key: &Key) -> Result<Remembered, fini_store::StoreError> {
    let Some(s) = crate::storage::installed() else { return Ok(Remembered::default()) };
    let stored = s.store.get_state(&key.account, &key.state())?;
    Ok(stored.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default())
}

/// What could not be read before is read first: it is not written over.
fn remember(key: &Key, e: &mut Entry) {
    if e.unread {
        let was = match recall(key) {
            Ok(was) => was,
            Err(why) => return tracing::warn!(error = %why, "invite: answer not remembered"),
        };
        let r = &mut e.remembered;
        if r.answer.is_none() {
            (r.answer, r.at_ms, r.start, r.told) = (was.answer, was.at_ms, was.start, was.told);
        }
        r.calendar = r.calendar.take().or(was.calendar);
        r.email = r.email.take().or(was.email);
        e.unread = false;
    }
    put(&key.account, &key.state(), &e.remembered);
}

fn put(account: &AccountId, state: &str, r: &Remembered) {
    if is_gone(account) {
        return;
    }
    if let (Some(s), Ok(b)) = (crate::storage::installed(), serde_json::to_vec(r)) {
        if let Err(e) = s.store.put_state(account, state, &b) {
            tracing::warn!(error = %e, "invite: answer not remembered");
        }
    }
}

thread_local! {
    static DESK: Rc<RefCell<Desk>> = Rc::default();
    /// Ended sends the desk has not taken yet.
    static ENDED: RefCell<Vec<MailEnd>> = const { RefCell::new(Vec::new()) };
    /// Accounts removed since the launch: nothing is stored for them any more.
    static GONE: RefCell<BTreeSet<AccountId>> = const { RefCell::new(BTreeSet::new()) };
}

/// Whether the account was removed. What Google or the Outbox answers after
/// that must not write a row the wipe has already passed.
pub fn is_gone(account: &AccountId) -> bool {
    GONE.with_borrow(|g| g.contains(account))
}

/// The account is connected.
pub fn connected(account: &AccountId) {
    GONE.with_borrow_mut(|g| g.remove(account));
}

/// An account is being removed: its invites go, and so does the open question
/// about it. An invite in the mail of `others` whose event is in its calendar
/// is as new again: that calendar cannot be asked any more. (The removed
/// account's own rows go with the wipe.)
pub fn forget(account: &AccountId, others: &[AccountId]) {
    GONE.with_borrow_mut(|g| g.insert(account.clone()));
    crate::calendar::agenda::stop_storing(account);
    answers::forget(account);
    crate::calendar::detail::forget(account);
    let desk = desk();
    let mut d = desk.borrow_mut();
    let here = |k: &Key, calendar: &AccountId| k.account == *account || calendar == account;
    d.sheet.take_if(|s| s.calendar == *account || s.about.as_ref().is_some_and(|(k, _)| k.account == *account));
    d.jobs.retain(|j| match j {
        Job::Lookup { key, calendar } | Job::Answer { key, calendar, .. } | Job::Add { key, calendar, .. } => !here(key, calendar),
        Job::Consent { calendar, .. } => calendar != account,
        Job::Waited { ask, .. } => ask.account != *account,
    });
    d.grants.retain(|(a, _)| a != account);
    d.entries.retain(|k, e| !here(k, &e.remembered.calendar_of(&k.account)));
    let Some(s) = crate::storage::installed() else { return };
    for a in others {
        let stored = s.store.state_with_prefix(a, STATE).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "invite: answers in a removed calendar not looked up");
            vec![]
        });
        for (state, bytes) in stored {
            let Ok(r) = serde_json::from_slice::<Remembered>(&bytes) else { continue };
            if r.calendar.as_deref() == Some(account.as_str()) {
                // The emailed answer stays: it went to the organiser.
                put(a, &state, &Remembered { email: r.email, ..Default::default() });
            }
        }
    }
}

/// The app's invites (GPUI runs on one thread).
pub fn desk() -> Rc<RefCell<Desk>> {
    let desk = DESK.with(Rc::clone);
    if let Ok(mut d) = desk.try_borrow_mut() {
        for m in ENDED.take() {
            d.mail_ended(&m);
        }
    }
    desk
}

/// The send engine delivered `send` from `account`, or its undo took it back.
/// If the desk is in use now, its next user finds this first.
pub fn mail_ended(account: &AccountId, send: &str, sent: bool) {
    ENDED.with_borrow_mut(|v| v.push(MailEnd { account: account.clone(), send: send.into(), sent }));
    desk();
}
