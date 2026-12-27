//! The calendar half of an account (D178, D179, D182): find an invite's event,
//! set the user's own answer, add an invite the calendar does not have.
//!
//! The two writes take a [`HumanCaller`], as sending does (D119): the crates
//! agents reach (fini-mcp, fini-agent) cannot make one, so no tool can answer
//! an invite (REQ-ATT-23).

use async_trait::async_trait;
use fini_core::HumanCaller;

/// An attendee's answer, as Google names it (`responseStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    /// The timed events that overlap `from_ms..to_ms` on the calendars the
    /// account owns, each date of a series on its own, earliest first. A
    /// calendar someone else shares is left out: its events are theirs, and one
    /// the user is invited to is on their own calendar too.
    async fn upcoming(&self, from_ms: i64, to_ms: i64) -> Result<Vec<Upcoming>, CalendarError>;
    /// Set the account's own answer on an event; Google tells the guests it tells.
    async fn answer(&self, human: &HumanCaller, event: &str, me: &str, response: Response) -> Result<CalendarEvent, CalendarError>;
    /// Add an invite to the primary calendar.
    async fn import(&self, human: &HumanCaller, event: &NewEvent) -> Result<CalendarEvent, CalendarError>;
}
