//! The first sync of a large mailbox (REQ-PRV-42) and fetching each source once
//! (REQ-PRV-40), against the local mock Gmail. The mock logs every request, so these
//! count calls. No network, no real credentials.

use fini_core::secret::MemorySecretStore;
use fini_core::{SecretStore, SecretValue};
use fini_gmail::mock::MockGmail;
use fini_gmail::oauth::BrowserOpener;
use fini_gmail::GoogleOAuthClient;
use fini_provider::AccountId;
use fini_sync::engine::FETCH_PER_CYCLE;
use fini_sync::store::SyncStore;
use fini_sync::*;
use std::sync::Arc;

const CLIENT_ID: &str = "000000000000-test.example";
const SECRET: &str = "test-secret";

struct NoBrowser;

#[async_trait::async_trait]
impl BrowserOpener for NoBrowser {
    async fn open(&self, _url: &url::Url) {}
}

struct NoDns;

impl TxtSource for NoDns {
    fn txt(&self, _name: &str) -> Option<Vec<String>> {
        None
    }
}

struct H {
    mock: Arc<MockGmail>,
    clock: Arc<ManualClock>,
    store: Arc<MemorySyncStore>,
    raw: Arc<MemoryRawCache>,
    sync: AccountSync,
}

/// One account as the app builds it: DKIM checked at sync, sources kept in the raw cache.
async fn harness(mock: Arc<MockGmail>) -> H {
    mock.register_client(CLIENT_ID, SECRET);
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    let account = AccountId::new("pat");
    let rt = mock.issue_refresh_token(CLIENT_ID);
    secrets.put(&fini_gmail::onboarding::refresh_token_key(&account), &SecretValue::from(rt.as_str())).unwrap();
    let store = Arc::new(MemorySyncStore::new());
    let raw = Arc::new(MemoryRawCache::new());
    // The clock reads the real time, as in the app: the mock's mail is dated by it.
    let clock = ManualClock::new(now_ms() as u64 + 60_000);
    let (sync, _creds) = gmail_account(GmailAccountConfig {
        account,
        display_name: "pat@example.com".into(),
        address: "pat@example.com".into(),
        client: GoogleOAuthClient::new(CLIENT_ID, SECRET).unwrap(),
        endpoints: mock.endpoints(),
        secrets,
        opener: Arc::new(NoBrowser),
        clock: clock.clone(),
        store: store.clone(),
    });
    let sync = sync.with_local_auth(Arc::new(NoDns)).with_raw_cache(raw.clone());
    H { mock, clock, store, raw, sync }
}

impl H {
    fn account(&self) -> AccountId {
        self.sync.account.clone()
    }
    /// Gmail API calls the mock saw (OAuth token requests excluded).
    fn api_calls(&self) -> usize {
        self.mock.requests().iter().filter(|r| r.path.starts_with("/gmail/")).count()
    }
    fn raw_gets(&self) -> Vec<String> {
        self.mock
            .requests()
            .into_iter()
            .filter(|r| r.method == "GET" && r.path.contains("/messages/") && r.query.contains("format=raw"))
            .map(|r| r.path.rsplit('/').next().unwrap().to_string())
            .collect()
    }
    fn metadata_gets(&self) -> usize {
        self.mock.requests().iter().filter(|r| r.method == "GET" && r.path.contains("/messages/") && r.query.contains("format=metadata")).count()
    }
    fn cached_inbox(&self) -> usize {
        self.store.messages(&self.account()).iter().filter(|m| m.mailboxes.contains("INBOX")).count()
    }
    async fn tick(&mut self) {
        self.clock.advance(1000);
        self.sync.tick().await;
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

/// The first sync of a 5,000-message mailbox (200 in the inbox, one an hour back from
/// now) shows its first 50 inbox rows after at most N = 106 Gmail calls. N is
/// labels.list + profile (cursor) + profile (total) + one messages.list page of 50 inbox
/// messages + 50 metadata gets + 50 source gets (the DKIM check, REQ-SEC-14) + sendAs:
/// 1 + 2 + 1 + 50 + 50 + 1 = 105, plus one for slack. Before, the first cycle listed and
/// fetched the whole mailbox (5,000 metadata + 5,000 sources) before any row showed.
#[tokio::test]
async fn prv_42_first_sync_of_5000_shows_inbox_rows_within_106_calls() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_mailbox(5000, 200, now_ms());
    let mut h = harness(mock).await;
    h.mock.clear_requests();
    h.tick().await;
    assert_eq!(h.cached_inbox(), FETCH_PER_CYCLE as usize, "the first cycle already shows rows");
    while h.cached_inbox() < 50 {
        h.tick().await;
    }
    let calls = h.api_calls();
    assert!(calls <= 106, "{calls} Gmail calls before the first inbox rows");
    // Newest first: the newest message is among the first loaded.
    assert!(h.store.message(&h.account(), &ids[0]).is_some());
    // Progress is visible: 50 of 5,000.
    assert_eq!(h.sync.status().first_sync, Some((50, 5000)));
}

/// The rest backfills: the inbox and the last 90 days at interactive priority with
/// sources for inbox mail, everything older as metadata only. Every message's metadata
/// is fetched once and every source at most once.
#[tokio::test]
async fn prv_42_backfill_is_metadata_only_and_each_source_is_fetched_once() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_mailbox(5000, 200, now_ms());
    let mut h = harness(mock).await;
    h.mock.clear_requests();
    let mut ticks = 0;
    let mut progress = vec![];
    while h.store.full_sync(&h.account()).is_some() || ticks == 0 {
        h.tick().await;
        progress.push(h.sync.status().first_sync);
        ticks += 1;
        assert!(ticks < 500, "first sync never finished");
    }
    assert_eq!(h.store.messages(&h.account()).len(), 5000);
    assert_eq!(h.metadata_gets(), 5000, "each message's metadata once");
    let raws = h.raw_gets();
    let unique: std::collections::BTreeSet<_> = raws.iter().collect();
    assert_eq!(raws.len(), unique.len(), "a source fetched twice");
    assert_eq!(raws.len(), 200, "sources for inbox mail only");
    assert!(raws.iter().all(|id| ids[..200].contains(id)));
    assert_eq!(h.raw.len(), 200, "every fetched source is kept");
    // The progress line counted up to the total, then went away.
    assert!(progress.windows(2).all(|w| match (w[0], w[1]) {
        (Some((a, _)), Some((b, _))) => b >= a,
        _ => true,
    }));
    assert_eq!(progress.last().copied(), Some(None));
    assert_eq!(h.sync.status().state, SyncState::Ok);
    assert!(h.store.cursor(&h.account()).is_some());
}

/// New mail during a long backfill arrives within a poll interval, as new mail, with its
/// source fetched once; backfilled mail never counts as new.
#[tokio::test]
async fn prv_42_new_mail_arrives_during_backfill() {
    let mock = MockGmail::start_empty().await;
    mock.add_mailbox(6000, 20, now_ms());
    let mut h = harness(mock).await;
    // Through the inbox and recent mail, into the backfill.
    for _ in 0..100 {
        h.tick().await;
        if h.store.full_sync(&h.account()).is_some_and(|p| p.phase == FullSyncPhase::Backfill) {
            break;
        }
    }
    assert!(h.store.full_sync(&h.account()).is_some_and(|p| p.phase == FullSyncPhase::Backfill));
    assert_eq!(h.sync.status().state, SyncState::Ok, "usable while it backfills");
    let loaded: Vec<String> = h.sync.take_new_mail();
    assert!(loaded.is_empty(), "first-sync mail is not new mail: {}", loaded.len());
    let new = h.mock.add_synthetic(1, "example.org").remove(0);
    let mut seen = None;
    for s in 1..=FOCUSED_POLL_MS / 1000 + 1 {
        h.tick().await;
        if h.store.message(&h.account(), &new).is_some() {
            seen = Some(s);
            break;
        }
    }
    assert!(seen.is_some(), "new mail did not arrive within a poll interval");
    assert!(h.store.full_sync(&h.account()).is_some(), "the backfill was still running");
    assert_eq!(h.sync.take_new_mail(), vec![new.clone()]);
    assert!(h.raw.contains(&h.account(), &new), "new inbox mail's source kept for the DKIM check");
    assert_eq!(h.raw_gets().iter().filter(|id| **id == new).count(), 1);
}

/// Mail that arrives while the inbox and recent mail are still loading is new mail
/// (screened, may notify), even when the listing reaches it before history.list does.
#[tokio::test]
async fn prv_42_mail_arriving_during_the_first_sync_is_new_mail() {
    let mock = MockGmail::start_empty().await;
    mock.add_mailbox(400, 300, now_ms() - 3_600_000);
    let mut h = harness(mock).await;
    h.tick().await;
    assert!(h.store.full_sync(&h.account()).is_some_and(|p| p.phase == FullSyncPhase::Inbox), "still loading the inbox");
    assert!(h.sync.take_new_mail().is_empty());
    // Delivered now, after the sync began: the inbox listing (newest first) meets it.
    let late = h.mock.add_mailbox(1, 1, now_ms() + 120_000).remove(0);
    let mut new = vec![];
    for _ in 0..40 {
        h.tick().await;
        new.extend(h.sync.take_new_mail());
        if h.store.message(&h.account(), &late).is_some() && new.contains(&late) {
            break;
        }
    }
    assert!(new.contains(&late), "mail delivered during the first sync was loaded as history");
    assert_eq!(new.iter().filter(|i| **i == late).count(), 1);
}

/// A first sync saved by 0.1.6 (no phase recorded) resumes as a backfill, takes its
/// starting cursor so new mail polls, and ends with a cursor instead of starting over.
#[tokio::test]
async fn prv_42_first_sync_saved_before_phases_resumes_and_keeps_a_cursor() {
    let mock = MockGmail::start_empty().await;
    mock.add_mailbox(120, 10, now_ms() - 3_600_000);
    let mut h = harness(mock).await;
    let old = serde_json::json!({
        "reason": "Initial",
        "cursor_at_start": "1",
        "next_page_token": null,
        "pages_done": 0,
        "messages_fetched": 0
    });
    let p: fini_sync::store::FullSyncProgress = serde_json::from_value(old).unwrap();
    assert_eq!(p.phase, FullSyncPhase::Backfill);
    h.store.set_full_sync(&h.account(), Some(p));
    assert!(h.store.cursor(&h.account()).is_none());
    for _ in 0..20 {
        h.tick().await;
        if h.store.full_sync(&h.account()).is_none() {
            break;
        }
    }
    assert!(h.store.full_sync(&h.account()).is_none(), "never finished");
    assert!(h.store.cursor(&h.account()).is_some(), "finished without a cursor");
    h.mock.clear_requests();
    h.clock.advance(FOCUSED_POLL_MS);
    h.sync.tick().await;
    assert_eq!(h.metadata_gets(), 0, "started the first sync over");
}

/// REQ-PRV-12: a message deleted at the provider takes its source along,
/// whether the history says so or, after the history expired, a look-up.
#[tokio::test]
async fn prv_12_a_deleted_message_takes_its_source() {
    for expired in [false, true] {
        let mock = MockGmail::start_empty().await;
        mock.add_mailbox(20, 10, now_ms() - 3_600_000);
        let mut h = harness(mock).await;
        for _ in 0..20 {
            h.tick().await;
        }
        let a = h.account();
        assert!(h.store.full_sync(&a).is_none(), "the first sync is done");
        let inbox: Vec<String> = h.store.messages(&a).iter().filter(|m| m.mailboxes.contains("INBOX")).map(|m| m.provider_message_id.clone()).collect();
        assert!(inbox.iter().all(|id| h.raw.contains(&a, id)));
        h.mock.external_delete(&inbox[0]);
        if expired {
            h.mock.expire_history();
        }
        h.clock.advance(FOCUSED_POLL_MS);
        for _ in 0..20 {
            h.tick().await;
        }
        assert!(h.store.message(&a, &inbox[0]).is_none(), "gone (expired: {expired})");
        assert!(!h.raw.contains(&a, &inbox[0]), "its source is still here (expired: {expired})");
        assert!(inbox[1..].iter().all(|id| h.raw.contains(&a, id)), "the others stay");
    }
}
