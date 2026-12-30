//! How Fini talks to Gmail (REQ-PRV-39, REQ-PRV-40, REQ-PRV-43), against the local mock
//! Gmail (127.0.0.1:0). Every request the mock receives is logged, so these count calls
//! and quota units. No network, no real credentials.

use fini_gmail::mock::{fixtures, MockGmail};
use fini_gmail::pace::{with_priority, Pacer, Priority, GMAIL_QUOTA_UNITS_PER_MIN};
use fini_gmail::provider::plan_batch_modify;
use fini_gmail::{http_client, GmailProvider, GoogleCredentials, GoogleOAuthClient};
use fini_core::secret::MemorySecretStore;
use fini_core::{SecretStore, SecretValue};
use fini_provider::model::{AccountId, LabelOp};
use fini_provider::{Provider, ProviderError};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CLIENT_ID: &str = "000000000000-test.example";
const SECRET: &str = "test-secret";

fn provider(mock: &Arc<MockGmail>) -> GmailProvider {
    mock.register_client(CLIENT_ID, SECRET);
    let secrets = Arc::new(MemorySecretStore::new());
    let key = fini_gmail::onboarding::refresh_token_key(&AccountId::new("acct-1"));
    let rt = mock.issue_refresh_token(CLIENT_ID);
    secrets.put(&key, &SecretValue::from(rt.as_str())).unwrap();
    let creds = Arc::new(GoogleCredentials::new(GoogleOAuthClient::new(CLIENT_ID, SECRET).unwrap(), secrets, key));
    GmailProvider::new(http_client(), mock.endpoints(), creds, "pat@example.com")
}

#[test]
fn prv_39_google_gets_the_quota_of_may_2026() {
    assert_eq!(GMAIL_QUOTA_UNITS_PER_MIN, 6_000);
    assert_eq!(fini_gmail::GoogleEndpoints::default().units_per_min, 6_000);
}

/// What Fini counts for its requests is what the mock charges by its own list: each
/// request goes by its format.
#[tokio::test]
async fn prv_39_every_request_is_counted_at_its_cost() {
    let mock = MockGmail::start_empty().await;
    mock.with(|s| s.quota_per_min = Some(GMAIL_QUOTA_UNITS_PER_MIN));
    let ids = mock.add_synthetic(3, "example.org");
    let p = provider(&mock).with_pacer(Arc::new(Pacer::new(GMAIL_QUOTA_UNITS_PER_MIN)));
    let units = || p.api_usage().unwrap().units;
    p.get_messages(&ids).await.unwrap();
    assert_eq!(units(), 60, "metadata: 20 each");
    p.get_raw(&ids[0]).await.unwrap();
    assert_eq!(units(), 120, "raw: 60");
    p.message_parts(&ids[0]).await.unwrap();
    assert_eq!(units(), 180, "full: 60");
    let never = std::sync::atomic::AtomicBool::new(false);
    let _ = p.fetch_attachment(&ids[0], "a1", 0, &|_| {}, &never).await;
    assert_eq!(units(), 200, "an attachment: 20");
    let cursor = p.current_cursor().await.unwrap();
    p.changes_since(&cursor).await.unwrap();
    p.list_messages(None).await.unwrap();
    let d = p.create_draft(&fini_provider::model::DraftContent { rfc822: b"Subject: a\r\n\r\nb".to_vec(), thread_id: None }).await.unwrap();
    p.get_draft(&d.provider_draft_id).await.unwrap();
    assert_eq!(units(), mock.units_spent(), "as the mock counts");
}

/// A backfill has used up its share: a message the user opens is still fetched at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prv_39_backfill_never_starves_an_interactive_fetch() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_synthetic(300, "example.org");
    let p = Arc::new(provider(&mock).with_pacer(Arc::new(Pacer::new(1_200))));
    let (bp, old) = (p.clone(), ids[1..].to_vec());
    let backfill = tokio::spawn(with_priority(Priority::Backfill, async move { bp.get_messages(&old).await }));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(p.api_usage().unwrap().units >= 600, "the backfill is at work");
    let t0 = Instant::now();
    assert!(!p.get_raw(&ids[0]).await.unwrap().is_empty());
    assert!(t0.elapsed() < Duration::from_millis(500), "waited {:?} behind the backfill", t0.elapsed());
    assert!(!backfill.is_finished());
    backfill.abort();
}

/// Gmail refuses in the middle of a page: what it had answered is kept, and only the rest
/// is left to ask for.
#[tokio::test]
async fn prv_28_answers_before_a_refusal_are_kept() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_synthetic(30, "example.org");
    mock.with(|s| s.quota_per_min = Some(200));
    let p = provider(&mock);
    let (kept, err) = with_priority(Priority::Sync, p.get_messages_kept(&ids)).await;
    assert_eq!(kept.len(), 10, "200 units are ten messages");
    assert!(kept.iter().all(|(id, m)| m.as_ref().is_some_and(|m| m.provider_message_id == *id)));
    assert!(matches!(err, Some(ProviderError::RateLimited { .. })), "{err:?}");
    let asked = mock.requests().iter().filter(|r| r.path.contains("/messages/")).count();
    assert!(asked <= 18, "{asked} asked: those on their way finish, no more are sent");
}

/// An attachment Gmail refuses for its quota makes the account wait like any other call.
#[tokio::test]
async fn prv_39_a_refused_attachment_holds_the_account() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_synthetic(1, "example.org");
    let p = provider(&mock);
    mock.script(Some("GET"), "attachments", 429, fixtures::ERROR_429, Some(30), 1);
    let never = std::sync::atomic::AtomicBool::new(false);
    let e = p.fetch_attachment(&ids[0], "a1", 0, &|_| {}, &never).await.unwrap_err();
    assert!(matches!(e, fini_provider::model::AttachmentFetchError::Interrupted(_)), "{e:?}");
    let next = with_priority(Priority::Sync, p.get_raw(&ids[0])).await.unwrap_err();
    assert!(matches!(next, ProviderError::RateLimited { retry_after_ms: Some(ms) } if ms > 25_000), "{next:?}");
}

/// A 429 with Retry-After stops every call of the account for that long.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prv_39_429_with_retry_after_waits_that_long() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_synthetic(2, "example.org");
    let p = provider(&mock);
    p.get_raw(&ids[0]).await.unwrap(); // sign in first
    mock.script(Some("GET"), &format!("messages/{}", ids[0]), 429, fixtures::ERROR_429, Some(2), 1);
    let e = p.get_raw(&ids[0]).await.unwrap_err();
    assert_eq!(e, ProviderError::RateLimited { retry_after_ms: Some(2000) });
    mock.clear_requests();
    let t0 = Instant::now();
    p.get_raw(&ids[1]).await.unwrap();
    assert!(t0.elapsed() >= Duration::from_millis(1900), "next call went after {:?}", t0.elapsed());
}

/// `ensure_label` reads the cached label list; `labels.list` runs once, and again only
/// for a label the cache does not know (REQ-PRV-43).
#[tokio::test]
async fn prv_43_ensure_label_lists_labels_once() {
    let mock = MockGmail::start().await;
    let p = provider(&mock);
    let names: Vec<String> = p.list_mailboxes().await.unwrap().into_iter().filter(|m| m.kind == fini_provider::model::MailboxKind::User).map(|m| m.name).collect();
    assert!(!names.is_empty());
    mock.clear_requests();
    for _ in 0..3 {
        for n in &names {
            p.ensure_label(n).await.unwrap();
        }
    }
    assert_eq!(mock.count("GET", "/labels"), 0, "known labels come from the cache");
    // A new label: one list on the miss, then its `Fini` parent and the label are
    // created (REQ-TRI-14), and both are cached.
    p.ensure_label("fini/class/critical").await.unwrap();
    p.ensure_label("fini/class/critical").await.unwrap();
    assert_eq!(mock.count("GET", "/labels"), 1);
    assert_eq!(mock.count("POST", "/labels"), 2);
}

/// A first sync's classification writes, one per message and alternating classes,
/// become one `batchModify` per class (50 units each), not one per message (REQ-PRV-40).
#[test]
fn prv_40_classification_writes_coalesce_per_class() {
    let classes = ["fini/class/critical", "fini/class/important", "fini/class/notification", "fini/class/marketing"];
    let ops: Vec<LabelOp> = (0..400)
        .map(|i| LabelOp { message_ids: vec![format!("m{i}")], add: vec![classes[i % 4].into()], remove: vec![] })
        .collect();
    let reqs = plan_batch_modify(&ops);
    assert_eq!(reqs.len(), 4, "one batchModify per class");
    assert!(reqs.iter().all(|r| r.ids.len() == 100));
}

/// Coalescing never reorders one message's changes: Done, Undone, Done ends archived.
#[test]
fn prv_40_coalescing_keeps_each_message_in_order() {
    let done = |id: &str| LabelOp { message_ids: vec![id.into()], add: vec![], remove: vec!["INBOX".into()] };
    let undone = |id: &str| LabelOp { message_ids: vec![id.into()], add: vec!["INBOX".into()], remove: vec![] };
    let reqs = plan_batch_modify(&[done("a"), done("b"), undone("a"), done("c"), done("a")]);
    // Replaying the plan on one message's labels must end without INBOX.
    let mut inbox = true;
    for r in &reqs {
        if r.ids.contains(&"a".to_string()) {
            if r.add_label_ids.contains(&"INBOX".to_string()) {
                inbox = true;
            }
            if r.remove_label_ids.contains(&"INBOX".to_string()) {
                inbox = false;
            }
        }
    }
    assert!(!inbox, "{reqs:?}");
    // b and c still share one call with a's first Done.
    assert_eq!(reqs.len(), 3, "{reqs:?}");
}

/// A write Gmail refuses (a label deleted in Gmail web) clears the label cache, so the
/// next `ensure_label` lists again and recreates the label (REQ-PRV-43).
#[tokio::test]
async fn prv_43_refused_write_clears_the_label_cache() {
    let mock = MockGmail::start().await;
    let p = provider(&mock);
    let id = p.ensure_label("fini/class/critical").await.unwrap();
    mock.clear_requests();
    mock.script(Some("POST"), "batchModify", 400, r#"{"error":{"code":400,"message":"Invalid label","errors":[{"reason":"invalidArgument"}]}}"#, None, 1);
    let op = LabelOp { message_ids: vec!["18c1a0000000a001".into()], add: vec![id], remove: vec![] };
    assert!(p.apply_label_ops(&[op]).await.is_err());
    p.ensure_label("fini/class/critical").await.unwrap();
    assert_eq!(mock.count("GET", "/labels"), 1, "listed again after the refusal");
}
