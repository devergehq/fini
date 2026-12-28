//! The Google Calendar client against the local mock (REQ-PRV-31, REQ-ATT-23,
//! D182). Nothing here reaches Google.

use fini_core::secret::MemorySecretStore;
use fini_core::HumanCaller;
use fini_gmail::mock::MockGmail;
use fini_gmail::oauth::{BASE_SCOPES, CALENDAR_SCOPES};
use fini_provider::calendar::{CalendarError, Consent, EventTime, NewEvent, Response, When};
use fini_provider::AccountId;
use fini_sync::{google_account_parts, BrowserOpener, GoogleAccount, GoogleAccountSpec, GoogleOrigin, SystemClock};
use serde_json::json;
use std::sync::Arc;

struct Browser;

#[async_trait::async_trait]
impl BrowserOpener for Browser {
    async fn open(&self, url: &url::Url) {
        let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let r = c.get(url.clone()).send().await.unwrap();
        let to = r.headers()["location"].to_str().unwrap().to_string();
        let _ = c.get(to).send().await;
    }
}

const ME: &str = "pat@client.example";

/// The account as a launch composes it: `granted` is what Settings remembers.
fn compose(mock: &MockGmail, secrets: Arc<MemorySecretStore>, granted: bool) -> GoogleAccount {
    google_account_parts(GoogleAccountSpec {
        account: AccountId::new("client"),
        address: ME.into(),
        client_id: "client-1".into(),
        client_secret: "secret".into(),
        origin: GoogleOrigin::Local(mock.origin()),
        secrets,
        opener: Arc::new(Browser),
        clock: Arc::new(SystemClock),
        calendar_granted: granted,
    })
    .unwrap()
}

async fn account() -> (Arc<MockGmail>, GoogleAccount) {
    account_in(Arc::new(MemorySecretStore::default())).await
}

async fn account_in(secrets: Arc<MemorySecretStore>) -> (Arc<MockGmail>, GoogleAccount) {
    let mock = MockGmail::start_empty().await;
    mock.register_client("client-1", "secret");
    // Google names the account whenever `openid email` is granted.
    mock.with(|s| s.consent_email = Some(ME.into()));
    let a = compose(&mock, secrets, false);
    a.auth.reauthenticate().await.unwrap();
    mock.with(|s| {
        s.events.push(json!({"id":"ev1","iCalUID":"u-1","htmlLink":"https://www.google.com/calendar/event?eid=1","attendees":[
            {"email":"ava@example.com","responseStatus":"accepted"},{"email":ME,"self":true,"responseStatus":"needsAction"}]}));
    });
    mock.clear_requests();
    (mock, a)
}

fn asked(mock: &MockGmail) -> Vec<String> {
    let r = mock.requests().into_iter().rfind(|r| r.path == "/o/oauth2/v2/auth").expect("a consent page");
    let q: std::collections::HashMap<String, String> = url::form_urlencoded::parse(r.query.as_bytes()).into_owned().collect();
    assert!(!q.contains_key("include_granted_scopes"), "not supported for installed apps");
    q["scope"].split(' ').map(String::from).collect()
}

#[tokio::test]
async fn consent_asks_for_every_scope_and_reauthentication_keeps_them() {
    let (mock, a) = account().await;
    assert!(!a.calendar.granted());
    assert_eq!(a.calendar.events_by_uid("u-1").await, Err(CalendarError::NotGranted));
    assert_eq!(mock.count_prefix("GET", "/calendar/"), 0, "no call without the permission");
    assert_eq!(a.calendar.request_access().await, Consent::Granted);
    let all: Vec<&str> = BASE_SCOPES.into_iter().chain(CALENDAR_SCOPES).collect();
    assert_eq!(asked(&mock), all);
    assert!(a.calendar.granted());
    mock.clear_requests();
    a.auth.reauthenticate().await.unwrap();
    assert_eq!(asked(&mock), all, "signing in again keeps the calendar");
}

#[tokio::test]
async fn removing_the_permission_signs_in_for_mail_alone() {
    let secrets = Arc::new(MemorySecretStore::default());
    let (mock, a) = account_in(secrets.clone()).await;
    assert_eq!(a.calendar.request_access().await, Consent::Granted);
    a.calendar.forget();
    assert!(!a.calendar.granted());
    // The next launch, before the new sign-in finished: its first token refresh
    // names the scopes Google still has, which must not undo the removal.
    let next = compose(&mock, secrets, false);
    next.tokens.access_token().await.unwrap();
    assert!(!next.calendar.granted());
    mock.clear_requests();
    assert_eq!(a.calendar.events_by_uid("u-1").await, Err(CalendarError::NotGranted));
    assert_eq!(mock.count_prefix("GET", "/calendar/"), 0);
    a.auth.reauthenticate().await.unwrap();
    assert_eq!(asked(&mock), BASE_SCOPES);
    assert!(!a.calendar.granted());
}

#[tokio::test]
async fn an_answer_is_one_list_and_one_patch_of_my_row_only() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    mock.clear_requests();
    let human = HumanCaller::for_tests();
    let found = a.calendar.events_by_uid("u-1").await.unwrap();
    assert_eq!(found[0].me, Some((ME.into(), Response::NeedsAction)));
    let e = a.calendar.answer(&human, "ev1", ME, Response::Accepted).await.unwrap();
    assert_eq!(e.me, Some((ME.into(), Response::Accepted)));
    assert_eq!((mock.count_prefix("GET", "/calendar/"), mock.count_prefix("PATCH", "/calendar/"), mock.requests().len()), (1, 1, 2));
    let patch = mock.requests().into_iter().find(|r| r.method == "PATCH").unwrap();
    assert_eq!(patch.query, "sendUpdates=all");
    let body: serde_json::Value = serde_json::from_str(&patch.body).unwrap();
    assert_eq!(body, json!({"attendeesOmitted": true, "attendees": [{"email": ME, "responseStatus": "accepted"}]}));
    assert_eq!(mock.with(|s| s.events[0]["attendees"][0]["responseStatus"].clone()), "accepted", "Ava's answer is untouched");
}

/// Google leaves out the other guests of a long or hidden list. Fini never
/// sends back the list it was given, so they all keep their place and answer.
#[tokio::test]
async fn an_answer_to_an_event_with_guests_left_out_changes_only_my_row() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    let guest = |i: usize| json!({"email": format!("guest{i}@example.com"), "responseStatus": (["accepted", "declined", "tentative"][i % 3]), "comment": format!("note {i}")});
    let mut before: Vec<_> = (0..250).map(guest).collect();
    before.push(json!({"email": ME, "self": true, "responseStatus": "needsAction"}));
    mock.with(|s| {
        s.events[0]["attendees"] = before.clone().into();
        s.events[0]["attendeesOmitted"] = true.into();
    });
    let found = a.calendar.events_by_uid("u-1").await.unwrap();
    assert_eq!(found[0].me, Some((ME.into(), Response::NeedsAction)), "my own row is always sent");
    let e = a.calendar.answer(&HumanCaller::for_tests(), "ev1", ME, Response::Tentative).await.unwrap();
    assert_eq!(e.me, Some((ME.into(), Response::Tentative)));
    before[250]["responseStatus"] = "tentative".into();
    assert_eq!(mock.with(|s| s.events[0]["attendees"].clone()), json!(before), "251 rows, and only mine changed");
}

#[tokio::test]
async fn a_declined_partial_or_wrong_account_consent_leaves_mail_signed_in() {
    let (mock, a) = account().await;
    mock.set_authorize_error(Some("access_denied"));
    assert_eq!(a.calendar.request_access().await, Consent::Declined);
    mock.set_authorize_error(None);
    let calendar_only = CALENDAR_SCOPES.join(" ");
    for ticked in [BASE_SCOPES.join(" "), calendar_only] {
        mock.with(|s| s.consent_scope = Some(ticked));
        assert_eq!(a.calendar.request_access().await, Consent::Declined);
    }
    mock.with(|s| (s.consent_scope, s.consent_email) = (None, Some("someone@else.example".into())));
    assert_eq!(a.calendar.request_access().await, Consent::WrongAccount("someone@else.example".into()));
    // No ID token: it cannot be told whose tokens these are.
    mock.with(|s| s.consent_email = None);
    assert!(matches!(a.calendar.request_access().await, Consent::Failed(m) if m.contains("which account")));
    assert!(!a.calendar.granted());
    a.provider.list_mailboxes().await.expect("mail still works on its own grant");
    mock.with(|s| s.consent_email = Some(ME.to_uppercase()));
    assert_eq!(a.calendar.request_access().await, Consent::Granted);
}

#[tokio::test]
async fn an_unknown_invite_is_imported_marked_and_answerable() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    let human = HumanCaller::for_tests();
    assert_eq!(a.calendar.events_by_uid("nope").await, Ok(vec![]));
    let new = NewEvent {
        ical_uid: "nope".into(),
        sequence: 0,
        summary: "Vendor onboarding".into(),
        location: String::new(),
        start: EventTime::At("2026-12-29T22:00:00Z".into()),
        end: EventTime::At("2026-12-29T22:45:00Z".into()),
        organizer: ("Omar".into(), "omar@vendor.example".into()),
        me: ME.into(),
    };
    let e = a.calendar.import(&human, &new).await.unwrap();
    assert!(e.imported);
    a.calendar.answer(&human, &e.id, ME, Response::Declined).await.unwrap();
    let back = a.calendar.events_by_uid("nope").await.unwrap();
    assert!(back[0].imported && back[0].me == Some((ME.into(), Response::Declined)));
    assert_eq!(mock.count_prefix("POST", "/messages/send"), 0);
}

#[tokio::test]
async fn an_event_the_account_organises_is_marked_as_its_own() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    let me = |organizer: bool| json!([{"email":ME,"self":true,"organizer":organizer,"responseStatus":"accepted"}]);
    mock.with(|s| {
        s.events.push(json!({"id":"a","iCalUID":"by-organizer","organizer":{"email":ME,"self":true},"attendees":me(false)}));
        s.events.push(json!({"id":"b","iCalUID":"by-row","organizer":{"email":"alias@client.example"},"attendees":me(true)}));
        s.events.push(json!({"id":"c","iCalUID":"guest","organizer":{"email":"ava@example.com"},"attendees":me(false)}));
    });
    for (uid, mine) in [("by-organizer", true), ("by-row", true), ("guest", false)] {
        assert_eq!(a.calendar.events_by_uid(uid).await.unwrap()[0].mine, mine, "{uid}");
    }
}

#[tokio::test]
async fn a_disabled_calendar_api_is_named() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    mock.script(None, "/calendar/", 403, r#"{"error":{"message":"Google Calendar API has not been used","errors":[{"reason":"accessNotConfigured"}]}}"#, None, 1);
    assert_eq!(a.calendar.events_by_uid("u-1").await, Err(CalendarError::ApiDisabled));
    assert!(a.calendar.granted(), "the permission itself is fine");
}

/// Its own calendars, ticked or not, and the shared ones ticked in Google
/// Calendar; never one that shares only free or busy (D204).
#[tokio::test]
async fn the_calendars_read_are_my_own_and_the_ticked_shared_ones() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    mock.with(|s| {
        s.calendar_page = Some(2);
        s.calendar_list = Some(vec![
            json!({"id": ME, "summary": ME, "summaryOverride": "Work\nday", "primary": true, "accessRole": "owner"}),
            json!({"id": "side", "summary": "Side", "accessRole": "owner"}),
            json!({"id": "team", "summary": "Team", "accessRole": "reader", "selected": true}),
            json!({"id": "write", "summary": "Write", "accessRole": "writer", "selected": true}),
            json!({"id": "unticked", "summary": "Unticked", "accessRole": "reader"}),
            json!({"id": "busy", "summary": "Busy", "accessRole": "freeBusyReader", "selected": true}),
        ]);
    });
    let got = a.calendar.calendars().await.unwrap();
    let row = |c: &fini_provider::calendar::CalendarInfo| (c.id.clone(), c.name.clone(), c.primary, c.owned, c.shown);
    assert_eq!(
        got.iter().map(row).collect::<Vec<_>>(),
        [
            (ME.into(), "Work day".into(), true, true, true),
            ("side".into(), "Side".into(), false, true, false),
            ("team".into(), "Team".into(), false, false, true),
            ("write".into(), "Write".into(), false, false, true),
        ]
    );
}

/// What a read brings takes the place of what is stored, so one that stops
/// before the last page must not count as done.
#[tokio::test]
async fn a_read_that_does_not_reach_its_last_page_fails() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    let ev = |n: usize| json!({"id": format!("e{n}"), "start": {"dateTime": "2026-12-22T10:30:00+11:00"}, "end": {"dateTime": "2026-12-22T11:30:00+11:00"}});
    let from = 1_797_890_400_000;
    let day = (from, from + 4 * 3_600_000);
    mock.with(|s| (s.calendar_page, s.events) = (Some(1), (0..20).map(ev).collect()));
    mock.clear_requests();
    assert_eq!(a.calendar.events("primary", day.0, day.1).await.unwrap().len(), 20, "as many pages as are read");
    assert!(mock.requests().iter().all(|r| r.query.contains("maxResults=2500")), "few and large pages");
    mock.with(|s| s.events.push(ev(20)));
    mock.clear_requests();
    assert!(matches!(a.calendar.events("primary", day.0, day.1).await, Err(CalendarError::Other(_))), "one event more is not left out in silence");
    assert_eq!(mock.requests().len(), 20, "and it does end");
    let one = |n: usize| json!({"id": format!("c{n}"), "accessRole": "owner"});
    mock.with(|s| s.calendar_list = Some((0..21).map(one).collect()));
    assert!(matches!(a.calendar.calendars().await, Err(CalendarError::Other(_))), "a calendar left out would lose its stored events");
}

#[tokio::test]
async fn events_are_read_whole_and_by_the_range_asked_for() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    let ev = |id: &str, extra: serde_json::Value| {
        let mut e = json!({"id": id, "iCalUID": format!("{id}@google.com"), "summary": id, "start": {"dateTime": "2026-12-22T10:30:00+11:00", "timeZone": "Australia/Melbourne"}, "end": {"dateTime": "2026-12-22T11:30:00+11:00"}, "organizer": {"email": "kenji@example.com"}});
        e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e
    };
    let guests = json!([
        {"email": "kenji@example.com", "displayName": "Kenji\nMori", "organizer": true, "responseStatus": "accepted"},
        {"email": ME, "self": true, "responseStatus": "declined"},
        {"email": "lena@example.com", "optional": true, "responseStatus": "tentative"},
        {"email": "room@example.com", "resource": true, "responseStatus": "accepted"},
    ]);
    mock.with(|s| {
        s.calendar_page = Some(2);
        s.events = vec![
            ev("own", json!({"summary": "Board\r\n\u{2028} pack\u{7}", "location": "Level 2\nRoom 5", "organizer": {"email": ME, "self": true}, "hangoutLink": "https://meet.google.com/abc-defg-hij", "htmlLink": "https://www.google.com/calendar/event?eid=1"})),
            ev("guest_20261222", json!({"recurringEventId": "guest", "attendees": guests, "location": "https://evil.example/zoom.us", "htmlLink": "https://evil.example/", "description": "<p>Agenda &amp; notes</p>One\nTwo\u{7}<br>Three"})),
            ev("long", json!({"attendeesOmitted": true, "attendees": [{"email": ME, "self": true, "responseStatus": "needsAction"}], "description": "a < b\nc"})),
            ev("day", json!({"start": {"date": "2026-12-22"}, "end": {"date": "2026-12-23"}})),
            ev("off", json!({"status": "cancelled"})),
            ev("home", json!({"eventType": "workingLocation"})),
            ev("tomorrow", json!({"start": {"dateTime": "2026-12-23T10:30:00+11:00"}, "end": {"dateTime": "2026-12-23T11:30:00+11:00"}})),
        ];
        s.other_events.insert("en.holidays#holiday@example.com".into(), vec![ev("theirs", json!({}))]);
    });
    mock.clear_requests();
    let from = 1_797_890_400_000;
    let got = a.calendar.events("primary", from, from + 4 * 3_600_000).await.unwrap();
    assert_eq!(got.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["own", "guest_20261222", "long", "day"], "from every page");
    assert_eq!(mock.requests().len(), 3, "six in range, two to a page");
    assert!(mock.requests()[0].query.contains("singleEvents=true"));
    let at = When::At { start_ms: 1_797_895_800_000, end_ms: 1_797_899_400_000, zone: Some("Australia/Melbourne".into()) };
    let own = &got[0];
    assert_eq!((&*own.title, &*own.location, &own.when, own.mine, own.answer()), ("Board pack", "Level 2 Room 5", &at, true, None), "each on one line");
    assert_eq!((own.join.as_ref().map(|j| &*j.0), own.link.as_deref()), (Some("Google Meet"), Some("https://www.google.com/calendar/event?eid=1")));
    let e = &got[1];
    assert_eq!((e.series.as_deref(), &*e.ical_uid, e.mine, e.answer()), (Some("guest"), "guest_20261222@google.com", false, Some(Response::Declined)));
    assert_eq!((&e.join, &e.link), (&None, &None), "only a known service and Google's own page");
    let row = |g: &fini_provider::calendar::Guest| (g.person.name.clone(), g.person.address.clone(), g.answer, g.organizer, g.optional, g.me);
    assert_eq!(
        e.guests.iter().map(row).collect::<Vec<_>>(),
        [
            ("Kenji Mori".into(), "kenji@example.com".into(), Response::Accepted, true, false, false),
            (String::new(), ME.into(), Response::Declined, false, false, true),
            (String::new(), "lena@example.com".into(), Response::Tentative, false, true, false),
        ],
        "a room is not a guest"
    );
    let words: Vec<&str> = e.description.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    assert_eq!(words, ["Agenda & notes", "One", "Two", "Three"]);
    assert_eq!((&*got[2].description, got[2].guests_omitted), ("a < b\nc", true));
    assert_eq!(got[3].when, When::Days { from: "2026-12-22".into(), to: "2026-12-23".into() });
    let theirs = a.calendar.events("en.holidays#holiday@example.com", from, from + 4 * 3_600_000).await.unwrap();
    assert_eq!(theirs.len(), 1);
    assert!(matches!(a.calendar.events("gone@example.com", from, from + 1).await, Err(CalendarError::Other(_))));
}

/// Too many calls is not a lost permission, whichever way Google says it, and
/// its own time to wait comes with it.
#[tokio::test]
async fn a_limit_is_a_wait_and_not_a_lost_permission() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    let reason = |domain: &str, r: &str| json!({"error": {"message": "no", "errors": [{"domain": domain, "reason": r}]}}).to_string();
    let detail = json!({"error": {"message": "no", "details": [{"reason": "RATE_LIMIT_EXCEEDED"}]}}).to_string();
    for (status, body, secs) in [
        (429, "{}".to_string(), Some(90)),
        (429, reason("global", "insufficientPermissions"), None),
        (403, reason("usageLimits", "rateLimitExceeded"), None),
        (403, reason("usageLimits", "userRateLimitExceeded"), Some(7)),
        (403, reason("usageLimits", "quotaExceeded"), None),
        (403, detail, None),
        (503, "{}".into(), Some(30)),
    ] {
        mock.script(None, "/calendar/", status, &body, secs, 1);
        let busy = CalendarError::Busy { retry_after_ms: secs.map(|s| s * 1000) };
        assert_eq!(a.calendar.events("primary", 0, 1).await, Err(busy), "{status} {body}");
        assert!(a.calendar.granted(), "{status} {body}");
    }
    mock.script(None, "/calendar/", 503, "{}", None, 1);
    assert!(matches!(a.calendar.events("primary", 0, 1).await, Err(CalendarError::Other(_))));
    mock.script(None, "/calendar/", 403, &reason("usageLimits", "accessNotConfigured"), None, 1);
    assert_eq!(a.calendar.events("primary", 0, 1).await, Err(CalendarError::ApiDisabled));
    mock.script(None, "/calendar/", 403, &reason("global", "insufficientPermissions"), None, 1);
    assert_eq!(a.calendar.events("primary", 0, 1).await, Err(CalendarError::NotGranted));
    assert!(!a.calendar.granted(), "gone is still seen");
}

/// Of days outside today and the next 30 no guest, description or meeting link
/// is asked for, and none is kept (Stage 4b).
#[tokio::test]
async fn far_days_are_read_without_guests_or_descriptions() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    let ev = |id: &str, extra: serde_json::Value| {
        let mut e = json!({"id": id, "iCalUID": format!("{id}@google.com"), "summary": id, "start": {"dateTime": "2026-12-22T10:30:00+11:00"}, "end": {"dateTime": "2026-12-22T11:30:00+11:00"}, "organizer": {"email": "kenji@example.com", "displayName": "Kenji"}, "description": "A long text", "hangoutLink": "https://meet.google.com/abc-defg-hij", "htmlLink": "https://www.google.com/calendar/event?eid=1"});
        e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e
    };
    let lena = json!({"email": "lena@example.com", "displayName": "Lena", "responseStatus": "accepted"});
    mock.with(|s| {
        s.calendar_page = Some(2);
        s.events = vec![
            ev("asked", json!({"recurringEventId": "series", "location": "Level 2", "attendees": [lena, {"email": ME, "self": true, "responseStatus": "needsAction"}]})),
            ev("unknown", json!({"attendees": [lena]})),
            ev("own", json!({"organizer": {"email": ME, "self": true}})),
            ev("day", json!({"start": {"date": "2026-12-22"}, "end": {"date": "2026-12-23"}})),
            ev("off", json!({"status": "cancelled"})),
            ev("home", json!({"eventType": "workingLocation"})),
        ];
    });
    mock.clear_requests();
    let from = 1_797_890_400_000;
    let got = a.calendar.briefs("primary", from, from + 4 * 3_600_000).await.unwrap();
    let row = |b: &fini_provider::calendar::Brief| (b.id.clone(), b.answer, b.mine);
    assert_eq!(
        got.iter().map(row).collect::<Vec<_>>(),
        [("asked".into(), Some(Response::NeedsAction), false), ("unknown".into(), None, false), ("own".into(), None, true), ("day".into(), None, false)],
        "without my own row the answer is not known"
    );
    let first = &got[0];
    assert_eq!((&*first.title, &*first.location, first.series.as_deref(), &*first.ical_uid), ("asked", "Level 2", Some("series"), "asked@google.com"));
    assert_eq!(first.link.as_deref(), Some("https://www.google.com/calendar/event?eid=1"));
    let kept = serde_json::to_string(&got).unwrap();
    for never in ["lena", "Lena", "kenji", "Kenji", "long text", "meet.google"] {
        assert!(!kept.contains(never), "{never} in {kept}");
    }
    let asked = mock.requests();
    assert_eq!(asked.len(), 3, "every page");
    for r in &asked {
        assert!(r.query.contains("maxResults=2500"), "few and large pages: {}", r.query);
        assert!(r.query.contains("attendees%28self%2CresponseStatus%29") && r.query.contains("organizer%28self%29"), "{}", r.query);
        assert!(["description", "hangoutLink", "conferenceData", "email", "displayName"].iter().all(|f| !r.query.contains(f)), "{}", r.query);
    }
    // A list of fields Google does not take is a failed read, not empty days.
    mock.script(None, "/calendar/", 400, r#"{"error":{"message":"Invalid field selection"}}"#, None, 1);
    assert!(matches!(a.calendar.briefs("primary", from, from + 4 * 3_600_000).await, Err(CalendarError::Other(_))));
}

#[tokio::test]
async fn one_event_is_read_as_it_is_now() {
    let (mock, a) = account().await;
    a.calendar.request_access().await;
    let ev = |id: &str, status: &str| json!({"id": id, "status": status, "summary": id, "description": "Notes", "start": {"dateTime": "2026-12-22T10:30:00+11:00"}, "end": {"dateTime": "2026-12-22T11:30:00+11:00"}, "attendees": [{"email": "lena@example.com", "responseStatus": "accepted"}]});
    mock.with(|s| {
        s.events = vec![ev("here", "confirmed"), ev("off", "cancelled")];
        s.other_events.insert("team@example.com".into(), vec![ev("theirs", "confirmed")]);
    });
    let e = a.calendar.event("primary", "here").await.unwrap().expect("there");
    assert_eq!((&*e.description, e.guests.len()), ("Notes", 1), "with all its details");
    assert!(a.calendar.event("team@example.com", "theirs").await.unwrap().is_some(), "on a shared calendar");
    assert_eq!(a.calendar.event("primary", "off").await, Ok(None), "cancelled");
    assert_eq!(a.calendar.event("primary", "never").await, Ok(None), "gone");
    mock.script(None, "/calendar/", 410, r#"{"error":{"message":"Resource has been deleted"}}"#, None, 1);
    assert_eq!(a.calendar.event("primary", "here").await, Ok(None), "deleted");
    mock.script(None, "/calendar/", 500, "", None, 1);
    assert!(a.calendar.event("primary", "here").await.is_err(), "trouble is not the same as gone");
}
