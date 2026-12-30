//! The calendar half of an account (D178, D179, D182): find an invite's event,
//! set the user's own answer, add an invite the calendar does not have.
//!
//! The two writes take a [`HumanCaller`], as sending does (D119): the crates
//! agents reach (fini-mcp, fini-agent) cannot make one, so no tool can answer
//! an invite (REQ-ATT-23).

use async_trait::async_trait;
use fini_core::HumanCaller;

/// An attendee's answer, as Google names it (`responseStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Response {
    NeedsAction,
    Accepted,
    Tentative,
    Declined,
}

impl Response {
    pub fn as_str(self) -> &'static str {
        match self {
            Response::NeedsAction => "needsAction",
            Response::Accepted => "accepted",
            Response::Tentative => "tentative",
            Response::Declined => "declined",
        }
    }

    pub fn parse(s: &str) -> Response {
        match s {
            "accepted" => Response::Accepted,
            "tentative" => Response::Tentative,
            "declined" => Response::Declined,
            _ => Response::NeedsAction,
        }
    }
}

/// An event of the account's primary calendar, as far as an invite needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarEvent {
    pub id: String,
    pub ical_uid: String,
    pub cancelled: bool,
    /// The account's own attendee row: its address and answer. `None` when the
    /// event is in the calendar but does not list the account as a guest.
    pub me: Option<(String, Response)>,
    /// The account organises it: its row is not a guest's answer, so Fini
    /// never patches the event.
    pub mine: bool,
    /// Opens the event in Google Calendar.
    pub link: Option<String>,
    /// Added by Fini's Add to Google Calendar: the organiser is not told of answers (D182).
    pub imported: bool,
    /// Set on a changed instance of a series: its original start, Unix ms.
    pub original_start_ms: Option<i64>,
}

/// A timed event ahead, as far as a reminder needs it (REQ-SET-28).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Upcoming {
    pub id: String,
    pub title: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub organizer: String,
    pub guests: usize,
    pub location: String,
    /// The user declined it.
    pub declined: bool,
    /// The user said yes, or it is their own event.
    pub accepted: bool,
    /// The meeting service and its https link.
    pub join: Option<(String, String)>,
}

/// A calendar of the account's Google list that Fini reads: its own, and
/// those shared with it that are ticked in Google Calendar (D204). One that
/// shares only free or busy is not read.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CalendarInfo {
    pub id: String,
    pub name: String,
    /// The calendar invites come to, and the only one Fini answers on.
    pub primary: bool,
    /// The account owns it. Only these remind (REQ-SET-28).
    pub owned: bool,
    /// Ticked in Google Calendar, or the primary one. The user's own calendar
    /// that is not ticked still reminds, but the Calendar view leaves it out.
    pub shown: bool,
}

/// When an event is.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum When {
    /// Instants, Unix ms, and the zone the event was made in.
    At { start_ms: i64, end_ms: i64, zone: Option<String> },
    /// Dates (`YYYY-MM-DD`), the same in every zone. `to` is not included.
    Days { from: String, to: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Person {
    pub name: String,
    pub address: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Guest {
    pub person: Person,
    pub answer: Response,
    pub organizer: bool,
    pub optional: bool,
    /// The calendar's own row.
    pub me: bool,
}

/// An event as the Calendar view shows it; read-only (REQ-WIN-32).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Event {
    /// Of this date alone, when the event repeats.
    pub id: String,
    pub ical_uid: String,
    /// The whole series, when the event repeats.
    pub series: Option<String>,
    pub when: When,
    pub title: String,
    pub location: String,
    /// Plain text.
    pub description: String,
    pub organizer: Person,
    /// This calendar's owner organises it.
    pub mine: bool,
    pub guests: Vec<Guest>,
    /// Google left guests out: a long list, or one the organiser hides.
    pub guests_omitted: bool,
    /// The meeting service and its https link.
    pub join: Option<(String, String)>,
    /// Opens the event in Google Calendar.
    pub link: Option<String>,
}

impl Event {
    /// The calendar's own answer; `None` when it is not a guest.
    pub fn answer(&self) -> Option<Response> {
        self.guests.iter().find(|g| g.me).map(|g| g.answer)
    }
}

/// An event as Fini keeps it for the days outside today and the next 30: what
/// Week and Month draw. It has no place for guests, a description or a meeting
/// link, so none can be stored; [`CalendarApi::event`] has them.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Brief {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ical_uid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    pub when: When,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub location: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mine: bool,
    /// The calendar's own answer. `None` when it is not a guest, and when
    /// Google did not say: never a guess.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Response>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

impl Brief {
    pub fn of(e: &Event) -> Brief {
        Brief {
            id: e.id.clone(),
            ical_uid: e.ical_uid.clone(),
            series: e.series.clone(),
            when: e.when.clone(),
            title: e.title.clone(),
            location: e.location.clone(),
            mine: e.mine,
            answer: e.answer(),
            link: e.link.clone(),
        }
    }

    /// As the views draw it, with nothing in the places Fini knows nothing of.
    /// The answer is that of a guest without an address.
    pub fn event(&self) -> Event {
        let me = |answer| Guest { person: Person::default(), answer, organizer: false, optional: false, me: true };
        Event {
            id: self.id.clone(),
            ical_uid: self.ical_uid.clone(),
            series: self.series.clone(),
            when: self.when.clone(),
            title: self.title.clone(),
            location: self.location.clone(),
            description: String::new(),
            organizer: Person::default(),
            mine: self.mine,
            guests: self.answer.map(me).into_iter().collect(),
            guests_omitted: false,
            join: None,
            link: self.link.clone(),
        }
    }
}

/// A start or end in the shape the API takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventTime {
    /// RFC 3339, UTC.
    At(String),
    /// `YYYY-MM-DD`.
    Day(String),
}

/// An invite to add with Add to Google Calendar (`events.import`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEvent {
    pub ical_uid: String,
    pub sequence: i64,
    pub summary: String,
    pub location: String,
    pub start: EventTime,
    pub end: EventTime,
    /// (name, address)
    pub organizer: (String, String),
    /// The account's own address, added as the one guest who can answer.
    pub me: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CalendarError {
    /// The account has not given the calendar permission (REQ-PRV-31).
    #[error("no calendar permission")]
    NotGranted,
    /// The Calendar API is off in the OAuth client's Google Cloud project.
    #[error("the Google Calendar API is not enabled for this OAuth client")]
    ApiDisabled,
    #[error("offline: {0}")]
    Offline(String),
    /// Google asks for fewer calls. The permission is as it was.
    #[error("Google Calendar asks Fini to wait")]
    Busy { retry_after_ms: Option<u64> },
    #[error("{0}")]
    Other(String),
}

/// How a request for the calendar permission ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Consent {
    Granted,
    /// Refused, unticked or abandoned. The account's sign-in is as it was.
    Declined,
    /// Signed in to a Google account other than this one. Nothing was stored.
    WrongAccount(String),
    Failed(String),
}

#[async_trait]
pub trait CalendarApi: Send + Sync {
    /// Whether the account has the calendar permission, as last seen.
    fn granted(&self) -> bool;
    /// Google's consent for the calendar scopes, in the browser.
    async fn request_access(&self) -> Consent;
    /// Stop using the permission: no more calls, and later sign-ins ask for mail alone.
    fn forget(&self);
    /// The primary calendar's events with this iCalendar `UID`: the event, or
    /// a series and its changed instances. Empty when the calendar has none.
    async fn events_by_uid(&self, uid: &str) -> Result<Vec<CalendarEvent>, CalendarError>;
    /// The calendars Fini reads.
    async fn calendars(&self) -> Result<Vec<CalendarInfo>, CalendarError>;
    /// The events of one calendar that overlap `from_ms..to_ms`, each date of
    /// a series on its own. Cancelled ones and working locations are left out.
    async fn events(&self, calendar: &str, from_ms: i64, to_ms: i64) -> Result<Vec<Event>, CalendarError>;
    /// The same for days further off, without what [`Brief`] leaves out.
    async fn briefs(&self, calendar: &str, from_ms: i64, to_ms: i64) -> Result<Vec<Brief>, CalendarError>;
    /// One event as it is now; `None` when it was cancelled or is gone.
    async fn event(&self, calendar: &str, id: &str) -> Result<Option<Event>, CalendarError>;
    /// Set the account's own answer on an event; Google tells the guests it tells.
    async fn answer(&self, human: &HumanCaller, event: &str, me: &str, response: Response) -> Result<CalendarEvent, CalendarError>;
    /// Add an invite to the primary calendar.
    async fn import(&self, human: &HumanCaller, event: &NewEvent) -> Result<CalendarEvent, CalendarError>;
}
