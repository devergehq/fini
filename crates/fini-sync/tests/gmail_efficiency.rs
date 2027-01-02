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
    // The clock reads the real time, as in the app: the mock's mail is dated by it.
    harness_over(mock, Arc::new(MemorySyncStore::new()), Arc::new(MemoryRawCache::new()), ManualClock::new(now_ms() as u64 + 60_000)).await
}

async fn harness_over(mock: Arc<MockGmail>, store: Arc<MemorySyncStore>, raw: Arc<MemoryRawCache>, clock: Arc<ManualClock>) -> H {
    mock.register_client(CLIENT_ID, SECRET);
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    let account = AccountId::new("pat");
    let rt = mock.issue_refresh_token(CLIENT_ID);
    secrets.put(&fini_gmail::onboarding::refresh_token_key(&account), &SecretValue::from(rt.as_str())).unwrap();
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
        self.store.messages(&self.account()).unwrap().messages.iter().filter(|m| m.mailboxes.contains("INBOX")).count()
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
/// now) shows its first 50 inbox rows after at most N = 56 Gmail calls. N is
/// labels.list + profile (cursor) + profile (total) + one messages.list page of 50 inbox
/// messages + 50 gets of the whole message (row and source in one) + sendAs:
/// 1 + 2 + 1 + 50 + 1 = 55, plus one for slack. Before 0.1.6, the first cycle listed and
/// fetched the whole mailbox (5,000 metadata + 5,000 sources) before any row showed.
#[tokio::test]
async fn prv_42_first_sync_of_5000_shows_inbox_rows_within_56_calls() {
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
    assert!(calls <= 56, "{calls} Gmail calls before the first inbox rows");
    // Newest first: the newest message is among the first loaded.
    assert!(h.store.message(&h.account(), &ids[0]).unwrap().is_some());
    // Progress is visible: 50 of 5,000.
    assert_eq!(h.sync.status().first_sync, Some((50, 5000)));
}

/// Nothing can be saved during a first sync: Fini stops fetching before the whole mailbox
/// is on the list of mail to ask for again, and asks for a few a round. When it can save
/// again, all mail comes.
#[tokio::test]
async fn prv_42_a_first_sync_that_cannot_save_does_not_go_on_for_ever() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_mailbox(1300, 40, now_ms());
    let mut h = harness(mock).await;
    h.store.fail_reads(Some(Arc::new(|k| k.starts_with("write/"))));
    for _ in 0..1800 {
        h.tick().await;
    }
    assert!(matches!(h.sync.status().state, fini_sync::SyncState::Stopped { .. }), "{:?}", h.sync.status().state);
    let list: Vec<String> = serde_json::from_slice(&h.store.saved_state(&h.account(), "resync/unlisted").unwrap().unwrap()).unwrap();
    let unique: std::collections::HashSet<&String> = list.iter().collect();
    assert!(list.len() <= 1000 + 2 * FETCH_PER_CYCLE as usize && unique.len() == list.len(), "{}", list.len());
    h.mock.clear_requests();
    for _ in 0..600 {
        h.tick().await;
    }
    assert!(h.metadata_gets() <= 20 * 3 && h.raw_gets().is_empty(), "three a round, not {}", h.metadata_gets());
    h.store.fail_reads(None);
    for _ in 0..1500 {
        h.tick().await;
    }
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), ids.len());
    assert_eq!(h.sync.status().state, fini_sync::SyncState::Ok);
}

/// With so much mail that can't be saved, the account still says what Gmail answers: that a
/// sign-in is needed, or that it is offline.
#[tokio::test]
async fn prv_08_a_sign_in_that_is_needed_shows_also_when_nothing_can_be_saved() {
    for offline in [false, true] {
        let mock = MockGmail::start_empty().await;
        mock.add_mailbox(1300, 40, now_ms());
        let mut h = harness(mock).await;
        h.store.fail_reads(Some(Arc::new(|k| k.starts_with("write/"))));
        for _ in 0..1800 {
            h.tick().await;
        }
        assert!(matches!(h.sync.status().state, fini_sync::SyncState::Stopped { .. }));
        match offline {
            true => h.mock.go_offline(),
            false => h.mock.revoke_grant(),
        }
        for _ in 0..90 {
            h.tick().await;
        }
        match h.sync.status().state {
            fini_sync::SyncState::Offline => assert!(offline),
            fini_sync::SyncState::NeedsReauth { .. } => assert!(!offline),
            ref s => panic!("offline {offline}: {s:?}"),
        }
    }
}

/// New mail whose row could not be saved has its DKIM result once the row is here, and its
/// source is fetched once.
#[tokio::test]
async fn sec_14_mail_saved_late_is_verified() {
    for key in ["write", "half"] {
        let mock = MockGmail::start_empty().await;
        mock.add_synthetic(3, "example.org");
        let mut h = harness(mock).await;
        for _ in 0..40 {
            h.tick().await;
        }
        let new = h.mock.add_synthetic(1, "new.example").remove(0);
        let fails = format!("{key}/{new}");
        h.store.fail_reads(Some(Arc::new(move |k| k == fails)));
        h.mock.clear_requests();
        for _ in 0..40 {
            h.tick().await;
        }
        assert_eq!(h.store.held(&h.account(), &new), Ok(key == "half"));
        assert!(h.store.local_auth(&h.account(), &new).unwrap().is_none());
        h.sync.take_arrivals();
        h.store.fail_reads(None);
        for _ in 0..130 {
            h.tick().await;
        }
        assert_eq!(h.store.held(&h.account(), &new), Ok(true));
        assert!(h.store.local_auth(&h.account(), &new).unwrap().is_some(), "{key}");
        assert!(h.sync.take_arrivals().contains(&new), "{key}");
        assert!(h.mock.requests().iter().filter(|r| r.path.ends_with(&new) && r.query.contains("format=raw")).count() <= 1);
    }
}

/// The rest backfills: recent inbox mail whole, in one call each, everything else as
/// metadata only. No message is asked for twice.
#[tokio::test]
async fn prv_42_backfill_is_metadata_only_and_each_source_is_fetched_once() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_mailbox(5000, 200, now_ms());
    let mut h = harness(mock).await;
    h.mock.clear_requests();
    let mut ticks = 0;
    let mut progress = vec![];
    while h.store.full_sync(&h.account()).unwrap().is_some() || ticks == 0 {
        h.tick().await;
        progress.push(h.sync.status().first_sync);
        ticks += 1;
        assert!(ticks < 500, "first sync never finished");
    }
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), 5000);
    assert_eq!(h.metadata_gets(), 4800, "a row of its own only for mail outside the inbox");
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
    assert!(h.store.cursor(&h.account()).unwrap().is_some());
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
        if h.store.full_sync(&h.account()).unwrap().is_some_and(|p| p.phase == FullSyncPhase::Backfill) {
            break;
        }
    }
    assert!(h.store.full_sync(&h.account()).unwrap().is_some_and(|p| p.phase == FullSyncPhase::Backfill));
    assert_eq!(h.sync.status().state, SyncState::Ok, "usable while it backfills");
    let loaded: Vec<String> = h.sync.take_new_mail();
    assert!(loaded.is_empty(), "first-sync mail is not new mail: {}", loaded.len());
    let new = h.mock.add_synthetic(1, "example.org").remove(0);
    let mut seen = None;
    for s in 1..=DEFAULT_POLL_MS / 1000 + 1 {
        h.tick().await;
        if h.store.message(&h.account(), &new).unwrap().is_some() {
            seen = Some(s);
            break;
        }
    }
    assert!(seen.is_some(), "new mail did not arrive within a poll interval");
    assert!(h.store.full_sync(&h.account()).unwrap().is_some(), "the backfill was still running");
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
    assert!(h.store.full_sync(&h.account()).unwrap().is_some_and(|p| p.phase == FullSyncPhase::RecentInbox), "still loading the inbox");
    assert!(h.sync.take_new_mail().is_empty());
    // Delivered now, after the sync began: the inbox listing (newest first) meets it.
    let late = h.mock.add_mailbox(1, 1, now_ms() + 120_000).remove(0);
    let mut new = vec![];
    for _ in 0..40 {
        h.tick().await;
        new.extend(h.sync.take_new_mail());
        if h.store.message(&h.account(), &late).unwrap().is_some() && new.contains(&late) {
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
    assert!(h.store.cursor(&h.account()).unwrap().is_none());
    for _ in 0..20 {
        h.tick().await;
        if h.store.full_sync(&h.account()).unwrap().is_none() {
            break;
        }
    }
    assert!(h.store.full_sync(&h.account()).unwrap().is_none(), "never finished");
    assert!(h.store.cursor(&h.account()).unwrap().is_some(), "finished without a cursor");
    h.mock.clear_requests();
    h.clock.advance(DEFAULT_POLL_MS);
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
        assert!(h.store.full_sync(&a).unwrap().is_none(), "the first sync is done");
        let inbox: Vec<String> = h.store.messages(&a).unwrap().messages.iter().filter(|m| m.mailboxes.contains("INBOX")).map(|m| m.provider_message_id.clone()).collect();
        assert!(inbox.iter().all(|id| h.raw.contains(&a, id)));
        h.mock.external_delete(&inbox[0]);
        if expired {
            h.mock.expire_history();
        }
        h.clock.advance(DEFAULT_POLL_MS);
        for _ in 0..20 {
            h.tick().await;
        }
        assert!(h.store.message(&a, &inbox[0]).unwrap().is_none(), "gone (expired: {expired})");
        assert!(!h.raw.contains(&a, &inbox[0]), "its source is still here (expired: {expired})");
        assert!(inbox[1..].iter().all(|id| h.raw.contains(&a, id)), "the others stay");
    }
}

const DAY_MS: i64 = 86_400_000;

/// `inbox` messages of the inbox and one other from each of today and 200 days ago.
fn old_and_new(mock: &MockGmail, inbox: usize) -> (Vec<String>, Vec<String>) {
    let recent = mock.add_mailbox(inbox + 1, inbox, now_ms() - 3_600_000);
    let older = mock.add_mailbox(inbox + 1, inbox, now_ms() - 200 * DAY_MS);
    (recent, older)
}

impl H {
    /// Every `messages.get`, in order: the id and the format.
    fn gets(&self) -> Vec<(String, String)> {
        let get = |r: fini_gmail::mock::LoggedRequest| {
            let id = r.path.strip_prefix("/gmail/v1/users/me/messages/")?.to_string();
            let format = r.query.split('&').find_map(|q| q.strip_prefix("format="))?.to_string();
            (r.method == "GET").then_some((id, format))
        };
        self.mock.requests().into_iter().filter_map(get).collect()
    }
    fn formats_of(&self, id: &str) -> Vec<String> {
        self.gets().into_iter().filter(|(i, _)| i == id).map(|(_, f)| f).collect()
    }
    /// Ticks until `done`, and fails when it takes too long.
    async fn until(&mut self, what: &str, mut done: impl FnMut(&mut H) -> bool) {
        for _ in 0..200 {
            if done(self) {
                return;
            }
            self.tick().await;
        }
        panic!("waited too long for {what}");
    }
    /// Ticks until every row is in.
    async fn rows(&mut self) {
        for _ in 0..200 {
            self.tick().await;
            if self.store.full_sync(&self.account()).unwrap().is_none() && self.store.cursor(&self.account()).unwrap().is_some() {
                return;
            }
        }
        panic!("the first sync never finished");
    }
    /// Takes what came late and says that it is worked in, as the app does.
    fn work_in(&mut self) -> Vec<String> {
        let ids: Vec<String> = self.sync.take_late().into_iter().map(|(id, _)| id).collect();
        self.sync.late_done(&ids);
        ids
    }
    fn marks(&self) -> Vec<String> {
        self.store.saved_keys(&self.account()).into_iter().filter_map(|k| Some(k.strip_prefix("late/")?.to_string())).collect()
    }
    /// Fini quits and starts again over the same store, sources and Gmail.
    async fn relaunch(self) -> H {
        drop(self.sync);
        harness_over(self.mock, self.store, self.raw, self.clock).await
    }
}

/// What each message costs, by the mock's own count of Google's units: 60 for inbox mail
/// of the last 90 days, 80 for older inbox mail, 20 for the rest. All rows come before
/// the first source of an older message, and those come newest first.
#[tokio::test]
async fn prv_40_a_message_costs_60_80_or_20_units() {
    let mock = MockGmail::start_empty().await;
    let (recent, older) = old_and_new(&mock, 3);
    let mut h = harness(mock).await;
    h.mock.with(|s| s.quota_per_min = Some(100_000));
    h.mock.clear_requests();
    h.rows().await;
    h.until("the older sources", |h| {
        h.work_in();
        h.marks().is_empty()
    })
    .await;
    for id in &recent[..3] {
        assert_eq!(h.formats_of(id), ["raw"]);
    }
    for id in &older[..3] {
        assert_eq!(h.formats_of(id), ["metadata", "raw"]);
    }
    for id in [&recent[3], &older[3]] {
        assert_eq!(h.formats_of(id), ["metadata"]);
    }
    let last: Vec<(String, String)> = h.gets().split_off(8);
    assert_eq!(last, older[..3].iter().map(|id| (id.clone(), "raw".to_string())).collect::<Vec<_>>());
    let of = |end: &str| h.mock.requests().iter().filter(|r| r.path.ends_with(end)).count() as u32;
    let others = of("/profile") + 2 * of("/history") + 5 * (of("/messages") + of("/labels") + of("/sendAs"));
    assert_eq!(h.mock.units_spent() - others, 3 * 60 + 3 * 80 + 2 * 20);
}

/// Fini quits in the middle of the older sources: the rest come after the next start,
/// each once. A source that was here but not worked in is handed over again, unpaid.
#[tokio::test]
async fn prv_42_the_older_sources_go_on_after_a_quit() {
    let mock = MockGmail::start_empty().await;
    let (_, older) = old_and_new(&mock, 25);
    let mut h = harness(mock).await;
    h.rows().await;
    assert_eq!(h.marks().len(), 25, "a mark for each older inbox message");
    h.until("ten sources", |h| h.raw_gets().len() >= 25 + 10).await;
    let first: Vec<String> = h.sync.take_late().into_iter().map(|(id, _)| id).collect();
    assert!(h.marks().len() == 25, "a mark stays until its message is worked in");
    h.sync.late_done(&first[..4]);
    assert_eq!(h.marks().len(), 21);
    let mut h = h.relaunch().await;
    let mut late = vec![];
    for _ in 0..40 {
        h.tick().await;
        late.extend(h.work_in());
    }
    late.sort();
    let mut rest: Vec<String> = older[..25].iter().filter(|id| !first[..4].contains(id)).cloned().collect();
    rest.sort();
    assert_eq!(late, rest);
    assert!(h.marks().is_empty());
    let raws = h.raw_gets();
    assert_eq!(raws.len(), 50);
    assert_eq!(raws.iter().collect::<std::collections::BTreeSet<_>>().len(), 50, "a source paid for again");
}

/// Mail that left the inbox before its turn is not asked for; mail the user opened has
/// its source already and costs nothing; mail deleted in Gmail loses its mark.
#[tokio::test]
async fn prv_42_a_late_source_is_asked_for_only_if_it_is_still_wanted() {
    let mock = MockGmail::start_empty().await;
    let (_, older) = old_and_new(&mock, 30);
    let mut h = harness(mock).await;
    h.rows().await;
    let a = h.account();
    // The last three in line; none of them has come yet.
    let [done, opened, deleted] = [&older[27], &older[28], &older[29]];
    assert!(h.raw_gets().iter().all(|id| ![done, opened, deleted].contains(&id)));
    h.sync.apply_local(vec![fini_provider::LabelOp { message_ids: vec![done.clone()], add: vec![], remove: vec!["INBOX".into()] }]);
    h.raw.put(&a, opened, b"Subject: opened\r\n\r\nb\r\n");
    h.mock.external_delete(deleted);
    h.sync.poll_now();
    let mut late = vec![];
    for _ in 0..40 {
        h.tick().await;
        late.extend(h.work_in());
    }
    assert!(h.marks().is_empty(), "{:?}", h.marks());
    for id in [done, opened, deleted] {
        assert!(!h.raw_gets().contains(id));
    }
    assert!(late.contains(opened) && !late.contains(done) && !late.contains(deleted));
    assert_eq!(late.len(), 28);
}

/// A source that never comes does not keep the list from emptying: one that Gmail does
/// not have is dropped at once, one that fails is asked for five times, a poll apart,
/// and the others come meanwhile.
#[tokio::test]
async fn prv_42_a_source_that_never_comes_is_given_up() {
    let mock = MockGmail::start_empty().await;
    let (_, older) = old_and_new(&mock, 25);
    let mut h = harness(mock).await;
    // The first ten may come in the pass that lists the last rows.
    let [missing, broken] = [&older[10], &older[11]];
    h.until("the marks", |h| h.marks().len() >= 25).await;
    assert!(h.raw_gets().iter().all(|id| ![missing, broken].contains(&id)));
    h.mock.script(Some("GET"), &format!("messages/{missing}"), 404, fini_gmail::mock::fixtures::ERROR_404, None, 99);
    h.mock.script(Some("GET"), &format!("messages/{broken}"), 400, "{}", None, 99);
    let mut late = vec![];
    for _ in 0..400 {
        h.tick().await;
        late.extend(h.work_in());
    }
    assert!(h.marks().is_empty(), "{:?}", h.marks());
    let asked = |id: &String| h.raw_gets().iter().filter(|i| *i == id).count();
    assert_eq!((asked(missing), asked(broken)), (1, 5));
    assert_eq!(late.len(), 23);
    assert!(h.store.message(&h.account(), missing).unwrap().is_some(), "its row stays");
    assert_eq!(h.sync.status().state, SyncState::Ok);
}

/// New mail is asked for at the poll interval while the older sources come, not before
/// each of them.
#[tokio::test]
async fn prv_42_new_mail_is_polled_as_ever_while_sources_come() {
    let mock = MockGmail::start_empty().await;
    old_and_new(&mock, 300);
    let mut h = harness(mock).await;
    h.until("the marks", |h| h.marks().len() >= 300).await;
    h.rows().await;
    h.mock.clear_requests();
    let new = h.mock.add_mailbox(1, 1, now_ms()).remove(0);
    let mut came = None;
    for s in 1..=25 {
        h.tick().await;
        h.work_in();
        if h.store.message(&h.account(), &new).unwrap().is_some() {
            came.get_or_insert(s);
        }
    }
    let polls = h.mock.requests().iter().filter(|r| r.path.ends_with("/history")).count();
    assert!(polls <= 2, "{polls} polls in 25 seconds");
    assert!(!h.marks().is_empty(), "the sources are still coming");
    for _ in 0..10 {
        h.tick().await;
    }
    assert!(h.store.message(&h.account(), &new).unwrap().is_some(), "new mail did not come within a poll interval");
    assert_eq!(h.formats_of(&new), ["raw"], "new mail in one call");
    assert!(h.sync.take_new_mail().contains(&new));
}

/// A first sync that 0.1.30 or earlier left in the middle of the inbox goes on from the
/// page it had reached, with the sources as it began, and ends with everything once.
#[tokio::test]
async fn prv_42_a_first_sync_left_by_0_1_30_goes_on() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_mailbox(130, 120, now_ms() - 80 * DAY_MS);
    let mut h = harness(mock).await;
    let old = serde_json::json!({
        "reason": "Initial",
        "cursor_at_start": "1000",
        "next_page_token": "50",
        "pages_done": 1,
        "messages_fetched": 50,
        "phase": "Inbox"
    });
    h.store.set_full_sync(&h.account(), Some(serde_json::from_value(old).unwrap()));
    h.mock.clear_requests();
    h.tick().await;
    assert!(h.gets().iter().all(|(id, f)| ids[50..].contains(id) && f == "raw"), "{:?}", h.gets());
    h.rows().await;
    for _ in 0..40 {
        h.tick().await;
        h.work_in();
    }
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), 130);
    assert!(ids[..120].iter().all(|id| h.raw.contains(&h.account(), id)));
    let raws = h.raw_gets();
    assert_eq!(raws.len(), 120);
    assert_eq!(raws.iter().collect::<std::collections::BTreeSet<_>>().len(), 120);
}

/// Fini writes a class before Gmail has given its label an id, so the row has the label by
/// name, and then by id too. Taken off again, here or in Gmail, it is gone under both.
#[tokio::test]
async fn prv_20_a_label_taken_off_leaves_no_name_behind() {
    for in_gmail in [false, true] {
        let mock = MockGmail::start_empty().await;
        let id = mock.add_mailbox(1, 1, now_ms() - 3_600_000).remove(0);
        let mut h = harness(mock).await;
        h.rows().await;
        let label = |add: &[&str], remove: &[&str]| fini_provider::LabelOp {
            message_ids: vec![id.clone()],
            add: add.iter().map(|l| l.to_string()).collect(),
            remove: remove.iter().map(|l| l.to_string()).collect(),
        };
        h.sync.apply_local(vec![label(&["Fini/Important"], &[])]);
        let poll = async |h: &mut H| {
            h.sync.poll_now();
            h.tick().await;
        };
        poll(&mut h).await;
        poll(&mut h).await;
        let names = h.store.label_names(&h.account()).unwrap();
        let lid = names.iter().find(|(_, n)| *n == "Fini/Important").unwrap().0.clone();
        let row = |h: &H| h.store.message(&h.account(), &id).unwrap().unwrap().mailboxes;
        assert!(row(&h).contains(&lid));
        match in_gmail {
            true => h.mock.external_modify(&id, &[], &[&lid]),
            false => drop(h.sync.apply_local(vec![label(&[], &[&lid])])),
        }
        poll(&mut h).await;
        assert!(!row(&h).contains(&lid) && !row(&h).contains("Fini/Important"), "in Gmail: {in_gmail}, {:?}", row(&h));
    }
}

/// Keeps sources, and notes each one that came before its message's row.
struct RowFirst {
    raw: MemoryRawCache,
    store: Arc<MemorySyncStore>,
    early: std::sync::Mutex<Vec<String>>,
}

impl RawCache for RowFirst {
    fn get(&self, account: &AccountId, id: &str) -> Option<Vec<u8>> {
        self.raw.get(account, id)
    }
    fn put(&self, account: &AccountId, id: &str, raw: &[u8]) {
        if self.store.message(account, id).unwrap().is_none() {
            self.early.lock().unwrap().push(id.into());
        }
        self.raw.put(account, id, raw)
    }
    fn remove(&self, account: &AccountId, id: &str) -> std::io::Result<bool> {
        self.raw.remove(account, id)
    }
}

/// A source is kept only once its message's row is stored, for recent, older and new
/// mail: a source without a row would belong to no account's mail.
#[tokio::test]
async fn prv_40_a_row_is_stored_before_its_source() {
    let mock = MockGmail::start_empty().await;
    let (recent, older) = old_and_new(&mock, 12);
    let mut h = harness(mock).await;
    let cache = Arc::new(RowFirst { raw: MemoryRawCache::new(), store: h.store.clone(), early: Default::default() });
    h.sync = h.sync.with_raw_cache(cache.clone());
    h.rows().await;
    let new = h.mock.add_mailbox(1, 1, now_ms()).remove(0);
    h.sync.poll_now();
    h.until("every source", |h| {
        h.work_in();
        h.marks().is_empty() && cache.contains(&h.account(), &new)
    })
    .await;
    assert!(recent[..12].iter().chain(&older[..12]).all(|id| cache.contains(&h.account(), id)));
    assert_eq!(*cache.early.lock().unwrap(), Vec::<String>::new());
}

/// With new mail asked for only by Refresh, a first sync still loads everything: the older
/// mail, the sources that come later, and one that failed at first (REQ-SET-21, D247).
#[tokio::test]
async fn set_21_a_first_sync_is_finished_manually_too() {
    let mock = MockGmail::start_empty().await;
    let (_, older) = old_and_new(&mock, 25);
    mock.add_mailbox(1500, 20, now_ms());
    let mut h = harness(mock).await;
    h.sync.set_poll_interval_ms(NEVER_MS);
    h.until("the marks", |h| h.marks().len() >= 25).await;
    let broken = &older[11];
    h.mock.script(Some("GET"), &format!("messages/{broken}"), 400, "{}", None, 2);
    let mut late = vec![];
    for _ in 0..400 {
        h.tick().await;
        late.extend(h.work_in());
    }
    assert!(h.store.full_sync(&h.account()).unwrap().is_none(), "every row is in");
    assert!(h.marks().is_empty(), "{:?}", h.marks());
    assert!(late.iter().any(|id| id == broken), "the source that failed twice came");
    // It has nothing left to do: quiet.
    h.mock.clear_requests();
    for _ in 0..600 {
        h.tick().await;
    }
    assert_eq!(h.api_calls(), 0);
}
