//! The Google Calendar client against the local mock (REQ-PRV-31, REQ-ATT-23,
//! D182). Nothing here reaches Google.

use fini_core::secret::MemorySecretStore;
use fini_core::HumanCaller;
use fini_gmail::mock::MockGmail;
use fini_gmail::oauth::{BASE_SCOPES, CALENDAR_SCOPES};
use fini_provider::calendar::{CalendarError, Consent, EventTime, NewEvent, Response};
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

async fn account() -> (Arc<MockGmail>, GoogleAccount) {
    let mock = MockGmail::start_empty().await;
    mock.register_client("client-1", "secret");
    // Google names the account whenever `openid email` is granted.
    mock.with(|s| s.consent_email = Some(ME.into()));
    let a = google_account_parts(GoogleAccountSpec {
        account: AccountId::new("client"),
        address: ME.into(),
        client_id: "client-1".into(),
        client_secret: "secret".into(),
        origin: GoogleOrigin::Local(mock.origin()),
        secrets: Arc::new(MemorySecretStore::default()),
        opener: Arc::new(Browser),
        clock: Arc::new(SystemClock),
        calendar_granted: false,
    })
    .unwrap();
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
