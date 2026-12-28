//! Google Calendar over REST (D179, D182): `events.list` by `iCalUID`,
//! `events.patch` of the user's own attendee, `events.import`. No mail is sent here.

use fini_mime::invite::{join_link, one_line};
use crate::credentials::GoogleCredentials;
use crate::oauth::{self, AuthFlowError, AuthRequestOptions, BrowserOpener, GoogleEndpoints, TokenError};
use async_trait::async_trait;
use fini_core::HumanCaller;
use fini_provider::calendar::{Brief, CalendarApi, CalendarError, CalendarEvent, CalendarInfo, Consent, Event, EventTime, Guest, NewEvent, Person, Response, When};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;

/// Marks an event Fini added with Add to Google Calendar (a private property
/// of the user's own copy), so the card still knows after a relaunch.
const IMPORTED: &str = "finiImported";

pub struct GoogleCalendar {
    pub http: reqwest::Client,
    pub endpoints: GoogleEndpoints,
    pub creds: Arc<GoogleCredentials>,
    pub opener: Arc<dyn BrowserOpener>,
    /// The account's address: the login hint, and the only account a consent may be for.
    pub address: String,
    /// Unix seconds.
    pub now: Arc<dyn Fn() -> u64 + Send + Sync>,
}

fn event(v: &Value) -> Option<CalendarEvent> {
    let s = |v: &Value| v.as_str().map(str::to_string);
    Some(CalendarEvent {
        id: s(&v["id"])?,
        ical_uid: s(&v["iCalUID"]).unwrap_or_default(),
        cancelled: v["status"] == "cancelled",
        me: v["attendees"]
            .as_array()
            .and_then(|a| a.iter().find(|a| a["self"] == true))
            .and_then(|a| Some((s(&a["email"])?, Response::parse(a["responseStatus"].as_str().unwrap_or_default())))),
        mine: v["organizer"]["self"] == true || v["attendees"].as_array().is_some_and(|a| a.iter().any(|a| a["self"] == true && a["organizer"] == true)),
        link: google_link(&v["htmlLink"]),
        imported: v["extendedProperties"]["private"][IMPORTED] == "1",
        original_start_ms: v["originalStartTime"]["dateTime"].as_str().and_then(rfc3339_ms),
    })
}

/// Only Google's own https page is ever opened from here.
fn google_link(v: &Value) -> Option<String> {
    let own = |u: url::Url| u.scheme() == "https" && u.host_str().is_some_and(|h| h == "google.com" || h.ends_with(".google.com"));
    v.as_str().filter(|l| url::Url::parse(l).is_ok_and(own)).map(str::to_string)
}

/// `None` for a calendar Fini does not read.
fn listed(v: &Value) -> Option<CalendarInfo> {
    let role = v["accessRole"].as_str()?;
    let (primary, owned, ticked) = (v["primary"] == true, role == "owner", v["selected"] == true);
    if role == "freeBusyReader" || !(owned || ticked) {
        return None;
    }
    let name = [&v["summaryOverride"], &v["summary"]].into_iter().filter_map(Value::as_str).map(one_line).find(|n| !n.is_empty()).unwrap_or_default();
    Some(CalendarInfo { id: v["id"].as_str()?.into(), name, primary, owned, shown: primary || ticked })
}

fn when(v: &Value) -> Option<When> {
    let day = |k: &str| v[k]["date"].as_str().filter(|d| rfc3339_ms(&format!("{d}T00:00:00Z")).is_some()).map(str::to_string);
    if let (Some(from), Some(to)) = (day("start"), day("end")) {
        return Some(When::Days { from, to });
    }
    let time = |k: &str| v[k]["dateTime"].as_str().and_then(rfc3339_ms);
    Some(When::At { start_ms: time("start")?, end_ms: time("end")?, zone: v["start"]["timeZone"].as_str().map(str::to_string) })
}

/// Google sends the description as plain text or as HTML, where a line break
/// may be either's.
fn description(s: &str) -> String {
    let html = s.contains("</") || s.contains("<br") || s.contains("<p>");
    let text = if html { fini_mime::text::html_to_text(&s.replace('\n', "<br>")) } else { s.to_string() };
    text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect::<String>().trim().to_string()
}

/// `None` for a cancelled event, and for a working location.
fn agenda_event(v: &Value) -> Option<Event> {
    if v["status"] == "cancelled" || v["eventType"] == "workingLocation" {
        return None;
    }
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let person = |v: &Value| Person { name: one_line(&s(&v["displayName"])), address: one_line(&s(&v["email"])) };
    let guests = v["attendees"].as_array().into_iter().flatten().filter(|g| g["resource"] != true).map(|g| Guest {
        person: person(g),
        answer: Response::parse(g["responseStatus"].as_str().unwrap_or_default()),
        organizer: g["organizer"] == true,
        optional: g["optional"] == true,
        me: g["self"] == true,
    });
    let guests: Vec<Guest> = guests.collect();
    let video = v["conferenceData"]["entryPoints"].as_array().and_then(|e| e.iter().find(|e| e["entryPointType"] == "video")).map(|e| s(&e["uri"])).unwrap_or_default();
    Some(Event {
        id: s(&v["id"]),
        ical_uid: s(&v["iCalUID"]),
        series: v["recurringEventId"].as_str().map(str::to_string),
        when: when(v)?,
        title: one_line(&s(&v["summary"])),
        location: one_line(&s(&v["location"])),
        description: description(&s(&v["description"])),
        organizer: person(&v["organizer"]),
        mine: v["organizer"]["self"] == true || guests.iter().any(|g| g.me && g.organizer),
        guests,
        guests_omitted: v["attendeesOmitted"] == true,
        join: join_link(&[&s(&v["hangoutLink"]), &video, &s(&v["location"]), &s(&v["description"])]).map(|j| (j.service.to_string(), j.url)),
        link: google_link(&v["htmlLink"]),
    })
}

/// All that is asked for of the days outside today and the next 30: no guest's
/// name or address, no description, no meeting link. Of the guests only who is
/// the calendar's own, and each answer.
const BRIEF: &str = "nextPageToken,items(id,iCalUID,recurringEventId,status,eventType,summary,location,start,end,htmlLink,organizer(self),attendees(self,responseStatus))";

/// `None` for a cancelled event, and for a working location.
fn brief(v: &Value) -> Option<Brief> {
    if v["status"] == "cancelled" || v["eventType"] == "workingLocation" {
        return None;
    }
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let me = v["attendees"].as_array().into_iter().flatten().find(|g| g["self"] == true);
    Some(Brief {
        id: s(&v["id"]),
        ical_uid: s(&v["iCalUID"]),
        series: v["recurringEventId"].as_str().map(str::to_string),
        when: when(v)?,
        title: one_line(&s(&v["summary"])),
        location: one_line(&s(&v["location"])),
        mine: v["organizer"]["self"] == true,
        answer: me.and_then(|g| g["responseStatus"].as_str()).map(Response::parse),
        link: google_link(&v["htmlLink"]),
    })
}

/// Which fields the events came with, names alone: `attendees.self, id, …`.
fn field_names(items: &[Value]) -> String {
    let mut names = std::collections::BTreeSet::new();
    for (k, v) in items.iter().filter_map(Value::as_object).flatten() {
        let inner: Vec<&Value> = v.as_array().map_or_else(|| vec![v], |a| a.iter().collect());
        let before = names.len();
        names.extend(inner.iter().filter_map(|x| x.as_object()).flat_map(|o| o.keys()).map(|i| format!("{k}.{i}")));
        if names.len() == before && !inner.iter().any(|x| x.is_object()) {
            names.insert(k.clone());
        }
    }
    names.into_iter().collect::<Vec<_>>().join(", ")
}

/// Unix ms as RFC 3339, UTC, to the second.
fn rfc3339(ms: i64) -> String {
    let (days, secs) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000) / 1000);
    // Howard Hinnant's algorithm, the inverse of `rfc3339_ms`.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs / 60 % 60, secs % 60)
}

/// `2026-12-22T15:00:00+11:00` or `…Z` as Unix ms.
pub(crate) fn rfc3339_ms(s: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| s.get(r).and_then(|x| x.parse::<i64>().ok());
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    // Days since 1970-01-01 (Howard Hinnant's algorithm).
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let zone = s.get(19..)?;
    let zone = &zone[zone.find(['Z', 'z', '+', '-'])?..];
    let offset = match zone.as_bytes()[0] {
        b'Z' | b'z' => 0,
        sign => {
            let mins = zone.get(1..3)?.parse::<i64>().ok()? * 60 + zone.get(4..6)?.parse::<i64>().ok()?;
            if sign == b'-' { -mins } else { mins }
        }
    };
    Some((days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)? - offset * 60) * 1000)
}

impl GoogleCalendar {
    /// On the primary calendar.
    async fn call(&self, method: Method, path: &[&str], query: &[(&str, &str)], body: Option<Value>) -> Result<Value, CalendarError> {
        self.send(method, &[&["calendars", "primary"], path].concat(), query, body).await
    }

    /// Every page's items, or an error: never the first pages alone, for what
    /// is read takes the place of what is stored.
    async fn all(&self, path: &[&str], query: &[(&str, &str)]) -> Result<Vec<Value>, CalendarError> {
        let (mut out, mut page) = (vec![], String::new());
        // A bound, so a server that never ends its pages cannot hold the loop.
        for _ in 0..20 {
            let mut q = query.to_vec();
            if !page.is_empty() {
                q.push(("pageToken", &page));
            }
            let mut v = self.send(Method::GET, path, &q, None).await?;
            if let Value::Array(items) = v["items"].take() {
                out.extend(items);
            }
            match v["nextPageToken"].as_str() {
                Some(n) => page = n.to_string(),
                None => return Ok(out),
            }
        }
        Err(CalendarError::Other("Google Calendar sent more pages than Fini reads".into()))
    }

    async fn send(&self, method: Method, path: &[&str], query: &[(&str, &str)], body: Option<Value>) -> Result<Value, CalendarError> {
        self.ask(method, path, query, body).await.map_err(|(_, e)| e)
    }

    /// With the status of a refusal.
    async fn ask(&self, method: Method, path: &[&str], query: &[(&str, &str)], body: Option<Value>) -> Result<Value, (Option<StatusCode>, CalendarError)> {
        let none = |e| (None, e);
        let offline = |e: reqwest::Error| (None, CalendarError::Offline(e.without_url().to_string()));
        let mut url = self.endpoints.calendar.clone();
        url.path_segments_mut().expect("https url").pop_if_empty().extend(["calendar", "v3"]).extend(path);
        for retried in [false, true] {
            let token = self.creds.access_token(&self.http, &self.endpoints).await.map_err(|e| match e {
                TokenError::Offline(e) => none(CalendarError::Offline(e)),
                e => none(CalendarError::Other(e.to_string())),
            })?;
            // The refresh that made this token may have said the permission is gone.
            if !self.creds.calendar_granted() {
                return Err(none(CalendarError::NotGranted));
            }
            let mut req = self.http.request(method.clone(), url.clone()).bearer_auth(&token).query(query);
            if let Some(b) = &body {
                req = req.json(b);
            }
            let resp = req.send().await.map_err(offline)?;
            let status = resp.status();
            let retry_after_ms = crate::provider::retry_after_ms(&resp);
            let text = resp.text().await.map_err(offline)?;
            if status.is_success() {
                return serde_json::from_str(&text).map_err(|e| none(CalendarError::Other(e.to_string())));
            }
            if status == StatusCode::UNAUTHORIZED && !retried {
                self.creds.invalidate().await;
                continue;
            }
            return Err((Some(status), self.refusal(status, &text, retry_after_ms)));
        }
        unreachable!("the second pass returns")
    }

    fn refusal(&self, status: StatusCode, body: &str, retry_after_ms: Option<u64>) -> CalendarError {
        let v: Value = serde_json::from_str(body).unwrap_or_default();
        let said = |code: &str| {
            let has = |list: &Value| list.as_array().is_some_and(|a| a.iter().any(|e| e["reason"] == code));
            has(&v["error"]["errors"]) || has(&v["error"]["details"])
        };
        if status == StatusCode::FORBIDDEN && (said("accessNotConfigured") || said("SERVICE_DISABLED")) {
            return CalendarError::ApiDisabled;
        }
        // Before the permission: a limit must never read as a lost one. (An
        // API that is off has the domain `usageLimits` too.)
        let limit = said("RATE_LIMIT_EXCEEDED") || v["error"]["errors"].as_array().is_some_and(|a| a.iter().any(|e| e["domain"] == "usageLimits"));
        if status == StatusCode::TOO_MANY_REQUESTS || (status == StatusCode::FORBIDDEN && limit) || (status.is_server_error() && retry_after_ms.is_some()) {
            return CalendarError::Busy { retry_after_ms };
        }
        if status == StatusCode::FORBIDDEN && (said("insufficientPermissions") || said("ACCESS_TOKEN_SCOPE_INSUFFICIENT")) {
            self.creds.set_calendar_granted(false);
            return CalendarError::NotGranted;
        }
        // The status alone: the message may hold a calendar's id, an address.
        tracing::warn!(status = status.as_u16(), "calendar: refused");
        CalendarError::Other(format!("Google Calendar answered {}: {}", status.as_u16(), v["error"]["message"].as_str().unwrap_or("no reason given")))
    }
}

#[async_trait]
impl CalendarApi for GoogleCalendar {
    fn granted(&self) -> bool {
        self.creds.calendar_granted()
    }

    async fn request_access(&self) -> Consent {
        let opts = AuthRequestOptions {
            login_hint: (!self.address.is_empty()).then(|| self.address.clone()),
            extra_scopes: oauth::CALENDAR_SCOPES.map(String::from).to_vec(),
        };
        let r = match oauth::sign_in(&self.http, &self.endpoints, &self.creds.client(), self.opener.as_ref(), &opts, oauth::LOOPBACK_TIMEOUT).await {
            Ok(r) => r.tokens,
            Err(AuthFlowError::TimedOut) => return Consent::Declined,
            Err(AuthFlowError::Refused(f)) if f.code() == "access_denied" => return Consent::Declined,
            Err(e) => return Consent::Failed(e.to_string()),
        };
        // Installing tokens replaces the ones mail runs on, so they must be
        // this account's and still cover mail (REQ-PRV-31).
        let email = r.id_token.as_deref().and_then(oauth::id_token_email);
        if let Some(e) = email.as_ref().filter(|e| **e != self.address.to_lowercase()) {
            return Consent::WrongAccount(e.clone());
        }
        let scope = r.scope.clone().unwrap_or_default();
        if !oauth::has_scope(&scope, oauth::CALENDAR_EVENTS) || !oauth::has_scope(&scope, oauth::BASE_SCOPES[0]) {
            return Consent::Declined;
        }
        if email.is_none() {
            return Consent::Failed("Google didn't say which account you signed in to, so Fini changed nothing. Try again.".into());
        }
        self.creds.install(&r, (self.now)()).await;
        Consent::Granted
    }

    fn forget(&self) {
        self.creds.set_calendar_granted(false);
    }

    async fn events_by_uid(&self, uid: &str) -> Result<Vec<CalendarEvent>, CalendarError> {
        let v = self.call(Method::GET, &["events"], &[("iCalUID", uid)], None).await?;
        Ok(v["items"].as_array().map(|a| a.iter().filter_map(event).collect()).unwrap_or_default())
    }

    async fn calendars(&self) -> Result<Vec<CalendarInfo>, CalendarError> {
        Ok(self.all(&["users", "me", "calendarList"], &[("minAccessRole", "reader")]).await?.iter().filter_map(listed).collect())
    }

    async fn events(&self, calendar: &str, from_ms: i64, to_ms: i64) -> Result<Vec<Event>, CalendarError> {
        let (from, to) = (rfc3339(from_ms), rfc3339(to_ms));
        // The most Google puts on a page; it may still send several.
        let q = [("maxResults", "2500"), ("singleEvents", "true"), ("orderBy", "startTime"), ("timeMin", from.as_str()), ("timeMax", to.as_str())];
        Ok(self.all(&["calendars", calendar, "events"], &q).await?.iter().filter_map(agenda_event).collect())
    }

    async fn briefs(&self, calendar: &str, from_ms: i64, to_ms: i64) -> Result<Vec<Brief>, CalendarError> {
        let (from, to) = (rfc3339(from_ms), rfc3339(to_ms));
        let q = [("fields", BRIEF), ("maxResults", "2500"), ("singleEvents", "true"), ("orderBy", "startTime"), ("timeMin", from.as_str()), ("timeMax", to.as_str())];
        let items = self.all(&["calendars", calendar, "events"], &q).await?;
        tracing::debug!(fields = %field_names(&items), "calendar: fields of a month");
        Ok(items.iter().filter_map(brief).collect())
    }

    async fn event(&self, calendar: &str, id: &str) -> Result<Option<Event>, CalendarError> {
        match self.ask(Method::GET, &["calendars", calendar, "events", id], &[], None).await {
            Ok(v) => Ok(agenda_event(&v)),
            Err((Some(StatusCode::NOT_FOUND | StatusCode::GONE), _)) => Ok(None),
            Err((_, e)) => Err(e),
        }
    }

    async fn answer(&self, _human: &HumanCaller, id: &str, me: &str, response: Response) -> Result<CalendarEvent, CalendarError> {
        // `attendeesOmitted`: "used to only update the participant's response" (D182).
        let body = json!({ "attendeesOmitted": true, "attendees": [{ "email": me, "responseStatus": response.as_str() }] });
        let v = self.call(Method::PATCH, &["events", id], &[("sendUpdates", "all")], Some(body)).await?;
        event(&v).ok_or_else(|| CalendarError::Other("Google Calendar returned no event".into()))
    }

    async fn import(&self, _human: &HumanCaller, e: &NewEvent) -> Result<CalendarEvent, CalendarError> {
        let time = |t: &EventTime| match t {
            EventTime::At(s) => json!({ "dateTime": s }),
            EventTime::Day(s) => json!({ "date": s }),
        };
        let body = json!({
            "iCalUID": e.ical_uid,
            "sequence": e.sequence,
            "summary": e.summary,
            "location": e.location,
            "start": time(&e.start),
            "end": time(&e.end),
            "organizer": { "displayName": e.organizer.0, "email": e.organizer.1 },
            "attendees": [{ "email": e.me, "responseStatus": "needsAction" }],
            "extendedProperties": { "private": { IMPORTED: "1" } },
        });
        let v = self.call(Method::POST, &["events", "import"], &[], Some(body)).await?;
        event(&v).ok_or_else(|| CalendarError::Other("Google Calendar returned no event".into()))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rfc3339_times_are_instants() {
        for s in ["1970-01-01T00:00:00Z", "2028-02-29T23:59:59Z", "2026-12-31T13:00:00Z", "2027-01-01T00:00:00Z"] {
            assert_eq!(super::rfc3339(super::rfc3339_ms(s).unwrap()), s);
        }
        assert_eq!(super::rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(super::rfc3339_ms("2026-12-22T15:00:00+11:00"), super::rfc3339_ms("2026-12-22T04:00:00.000Z"));
        assert_eq!(super::rfc3339_ms("2026-12-22T04:00:00Z"), Some(1_797_912_000_000));
        for bad in ["", "2026-12-22", "2026-12-22T15:00:00", "2026-12-22T15:00:00+1"] {
            assert_eq!(super::rfc3339_ms(bad), None, "{bad}");
        }
    }
}
