//! fini-sync driving the Gmail provider against the local mock Gmail server. Time is a
//! `ManualClock` advanced by hand; the network is 127.0.0.1 only.

use fini_core::secret::MemorySecretStore;
use fini_core::{SecretStore, SecretValue};
use fini_gmail::mock::{fixtures, MockGmail};
use fini_gmail::oauth::BrowserOpener;
use fini_gmail::{GoogleCredentials, GoogleOAuthClient};
use fini_provider::also_in::AlsoInIndex;
use fini_provider::model::*;
use fini_provider::{AccountId, ProviderKind, ProviderResult};
use fini_sync::status::{BannerAction, TESTING_HINT};
use fini_sync::store::SyncStore;
use fini_sync::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const CLIENT_ID: &str = "000000000000-test.example";
const SECRET: &str = "test-secret";
const T0: u64 = 1_765_400_000_000; // 2025-12-10, ms
const DAY: u64 = 24 * 3600 * 1000;

/// A fake browser that follows the mock's authorization redirect, counting opens.
#[derive(Default)]
struct Browser {
    opens: AtomicUsize,
}

#[async_trait::async_trait]
impl BrowserOpener for Browser {
    async fn open(&self, url: &url::Url) {
        self.opens.fetch_add(1, Ordering::SeqCst);
        let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::limited(3)).build().unwrap();
        let _ = c.get(url.clone()).send().await;
    }
}

struct H {
    mock: Arc<MockGmail>,
    clock: Arc<ManualClock>,
    store: Arc<MemorySyncStore>,
    browser: Arc<Browser>,
    creds: Arc<GoogleCredentials>,
    sync: AccountSync,
}

async fn harness_with(mock: Arc<MockGmail>, id: &str, clock: Arc<ManualClock>) -> H {
    mock.register_client(CLIENT_ID, SECRET);
    // The person signs in to this account unless a test says otherwise.
    mock.with(|s| s.consent_email = Some(format!("{id}@example.com")));
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    let account = AccountId::new(id);
    let rt = mock.issue_refresh_token(CLIENT_ID);
    secrets.put(&fini_gmail::onboarding::refresh_token_key(&account), &SecretValue::from(rt.as_str())).unwrap();
    let store = Arc::new(MemorySyncStore::new());
    let browser = Arc::new(Browser::default());
    let (mut sync, creds) = gmail_account(GmailAccountConfig {
        account,
        display_name: format!("{id}@example.com"),
        address: format!("{id}@example.com"),
        client: GoogleOAuthClient::new(CLIENT_ID, SECRET).unwrap(),
        endpoints: mock.endpoints(),
        secrets,
        opener: browser.clone(),
        clock: clock.clone(),
        store: store.clone(),
    });
    // The refresh token was issued 30 days ago unless a test says otherwise.
    creds.set_grant_info(fini_gmail::GrantInfo { refresh_issued_at: (T0 - 30 * DAY) / 1000, refresh_token_expires_in: None });
    // These tests sync a whole (small) mailbox per tick; the per-cycle limit that lets
    // the app show rows as they load has tests of its own (gmail_efficiency.rs).
    sync.fetch_per_cycle = u32::MAX;
    H { mock, clock, store, browser, creds, sync }
}

async fn harness() -> H {
    harness_with(MockGmail::start().await, "pat", ManualClock::new(T0)).await
}

impl H {
    /// Advances the clock one second at a time for `secs`, ticking; returns the clock
    /// times at which a cycle ran.
    async fn run(&mut self, secs: u64) -> Vec<u64> {
        let mut ran = vec![];
        for _ in 0..secs {
            self.clock.advance(1000);
            if self.sync.tick().await {
                ran.push(self.clock.now_ms());
            }
        }
        ran
    }

    /// Ticks until `pred` holds; returns the seconds it took, or panics after `max`.
    async fn until(&mut self, max: u64, pred: impl Fn(&H) -> bool) -> u64 {
        for s in 0..=max {
            if pred(self) {
                return s;
            }
            self.clock.advance(1000);
            self.sync.tick().await;
        }
        panic!("condition not met within {max}s; status {:?}", self.sync.status());
    }

    fn account(&self) -> AccountId {
        self.sync.account.clone()
    }

    fn cached_labels(&self, id: &str) -> Vec<String> {
        self.store.message(&self.account(), id).unwrap().map(|m| m.mailboxes.iter().cloned().collect()).unwrap_or_default()
    }

    fn done(&self, id: &str) -> LabelOp {
        LabelOp { message_ids: vec![id.into()], add: vec![], remove: vec!["INBOX".into()] }
    }
}

// ---------------- REQ-PRV-12 ----------------

/// The seconds, from now on, at which `history.list` was asked.
async fn polls(h: &mut H, secs: u64) -> Vec<u64> {
    let mut at = vec![];
    for s in 1..=secs {
        let before = h.mock.count("GET", "/history");
        h.run(1).await;
        if h.mock.count("GET", "/history") > before {
            at.push(s);
        }
    }
    at
}

#[tokio::test]
async fn prv_12_history_list_at_the_chosen_interval_and_label_within_35s() {
    for secs in [30, 60, 120, 300] {
        let mut h = harness().await;
        h.sync.set_poll_interval_ms(secs * 1000);
        assert!(h.sync.tick().await, "initial full sync");
        assert_eq!(h.sync.status().state, SyncState::Ok);
        assert_eq!(h.mock.count("GET", "/history"), 1, "the first sync ends with a question");
        h.mock.clear_requests();
        assert_eq!(polls(&mut h, 4 * secs).await, [secs, 2 * secs, 3 * secs, 4 * secs]);
        assert_eq!(h.mock.requests().len(), 4, "each poll is one history.list, and nothing else is asked");
    }
    // A label added in Gmail web appears within 35 s at 30 s.
    let mut h = harness().await;
    h.sync.tick().await;
    h.run(7).await;
    h.mock.external_modify("18c1a0000000a005", &["Label_2"], &[]);
    let took = h.until(60, |h| h.cached_labels("18c1a0000000a005").contains(&"Label_2".to_string())).await;
    assert!(took <= 35, "label took {took}s");
}

// ---------------- REQ-SET-21, D247: what does not wait for the poll ----------------

/// Synced, with new mail asked for only by Refresh, and no request counted yet.
async fn manually() -> H {
    let mut h = harness().await;
    h.sync.set_poll_interval_ms(NEVER_MS);
    h.sync.tick().await;
    h.run(31).await;
    assert_eq!(h.sync.status().state, SyncState::Ok);
    h.mock.clear_requests();
    h
}

#[tokio::test]
async fn set_21_manually_asks_for_nothing_until_refresh() {
    let mut h = manually().await;
    let synced = h.sync.status().last_ok_ms;
    h.run(3 * 3600).await;
    assert!(h.mock.requests().is_empty(), "{:?}", h.mock.requests().len());
    assert_eq!(h.sync.status().last_ok_ms, synced, "nothing was read, so it is no newer");
    assert_eq!(h.sync.status().next_due_ms, None, "no next sync");
    h.sync.poll_now();
    assert_eq!(polls(&mut h, 120).await, [1], "Refresh asks once, at once");
    assert!(h.sync.status().last_ok_ms > synced);
}

#[tokio::test]
async fn set_21_a_change_is_sent_within_30s_at_every_interval() {
    for ms in [60_000, 300_000, NEVER_MS] {
        let mut h = manually().await;
        h.sync.set_poll_interval_ms(ms);
        h.run(7).await;
        h.mock.clear_requests();
        h.sync.apply_local(vec![h.done("18c1a0000000a005")]);
        let took = h.until(40, |h| h.sync.status().pending == 0).await;
        assert!(took <= 30, "{ms}: {took} s");
        assert_eq!(h.mock.count("POST", "batchModify"), 1);
        assert_eq!(h.mock.count("GET", "/history"), 0, "{ms}: sending asks for no mail");
        assert!(h.sync.unread_since_send(), "a stale answer can still come");
        h.sync.poll_now();
        h.run(1).await;
        assert!(!h.sync.unread_since_send());
    }
}

#[tokio::test]
async fn set_21_trouble_is_tried_again_at_every_interval() {
    // Offline, found by Refresh or by a change: back within 30 s of the network, then quiet.
    for change in [false, true] {
        let mut h = manually().await;
        h.mock.go_offline();
        match change {
            true => drop(h.sync.apply_local(vec![h.done("18c1a0000000a005")])),
            false => h.sync.poll_now(),
        }
        h.until(31, |h| h.sync.status().state == SyncState::Offline).await;
        h.run(100).await;
        assert_eq!(h.sync.status().state, SyncState::Offline, "a round alone does not make it well");
        let new = h.mock.add_synthetic(1, "example.org").remove(0);
        h.mock.go_online().await;
        let took = h.until(40, |h| h.sync.status().state == SyncState::Ok).await;
        assert!(took <= 30, "{took} s");
        assert_eq!(h.sync.status().pending, 0);
        assert!(h.store.message(&h.account(), &new).unwrap().is_some(), "with what came meanwhile");
        h.mock.clear_requests();
        h.run(600).await;
        assert!(h.mock.requests().is_empty());
    }
    // A server error: the same waits as at 30 s.
    let mut h = manually().await;
    h.mock.script(Some("GET"), "/history", 500, "{}", None, 2);
    h.sync.poll_now();
    h.run(1).await;
    assert!(matches!(h.sync.status().state, SyncState::Error { .. }), "{:?}", h.sync.status());
    let took = h.until(200, |h| h.sync.status().state == SyncState::Ok).await;
    assert!(took <= 65, "{took} s");
}

/// A resync ends with a question for what changed while it ran, however long it took; a
/// sign-in begins with one.
#[tokio::test]
async fn set_21_a_resync_and_a_sign_in_are_finished_manually_too() {
    // Done within one round.
    let mut h = manually().await;
    h.mock.expire_history();
    h.sync.poll_now();
    assert_eq!(polls(&mut h, 600).await, [1, 31], "the one that failed, and the one at the end");

    // Page by page.
    let mock = MockGmail::start().await;
    mock.add_synthetic(1600, "example.org");
    let mut h = harness_with(mock, "pat", ManualClock::new(T0)).await;
    h.sync.set_poll_interval_ms(NEVER_MS);
    h.sync.tick().await;
    h.mock.expire_history();
    h.sync.pages_per_cycle = 1;
    h.sync.poll_now();
    h.run(1).await;
    assert!(matches!(h.sync.status().state, SyncState::FullResync { .. }));
    h.mock.clear_requests();
    h.until(200, |h| h.store.full_sync(&h.account()).unwrap().is_none()).await;
    assert_eq!(h.mock.count("GET", "/history"), 0, "not while it runs");
    assert_eq!(polls(&mut h, 600).await, [30], "once at the end");

    // Google refused a change, long after the last question.
    let mut h = manually().await;
    h.mock.revoke_grant();
    h.sync.apply_local(vec![h.done("18c1a0000000a005")]);
    h.until(90, |h| matches!(h.sync.status().state, SyncState::NeedsReauth { .. })).await;
    let new = h.mock.add_synthetic(1, "example.org").remove(0);
    assert_eq!(h.sync.reauthenticate().await, ReauthOutcome::Completed);
    assert!(h.store.message(&h.account(), &new).unwrap().is_some(), "asked at once after the sign-in");
}

#[tokio::test]
async fn set_21_a_changed_interval_counts_from_the_change() {
    let mut h = harness().await;
    h.sync.set_poll_interval_ms(120_000);
    h.sync.tick().await;
    polls(&mut h, 30).await;
    // Longer: put off. The same again: nothing moves.
    h.run(100).await;
    h.sync.set_poll_interval_ms(300_000);
    h.run(50).await;
    h.sync.set_poll_interval_ms(300_000);
    assert_eq!(polls(&mut h, 300).await, [250]);
    // Shorter: pulled in, and never put off.
    h.sync.set_poll_interval_ms(60_000);
    assert_eq!(polls(&mut h, 100).await, [60]);
    // Manually and back.
    h.sync.set_poll_interval_ms(NEVER_MS);
    assert_eq!(polls(&mut h, 1000).await, [0u64; 0]);
    h.sync.set_poll_interval_ms(30_000);
    assert_eq!(polls(&mut h, 70).await, [30, 60]);
}

// ---------------- REQ-PRV-13 ----------------

#[tokio::test]
async fn prv_13_history_404_runs_resumable_full_resync_with_triage_working() {
    let mock = MockGmail::start().await;
    mock.add_synthetic(1600, "example.org"); // 1,608 messages: 4 pages of 500
    let mut h = harness_with(mock, "pat", ManualClock::new(T0)).await;
    h.sync.tick().await;
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), 1608);
    // The stored historyId ages out of the retention window.
    h.mock.expire_history();
    h.sync.pages_per_cycle = 1;
    h.clock.advance(DEFAULT_POLL_MS);
    h.mock.clear_requests();
    h.sync.tick().await;
    assert!(h.mock.count("GET", "/history") >= 1);
    match h.sync.status().state {
        SyncState::FullResync { pages_done, messages_fetched } => {
            assert_eq!(pages_done, 1);
            assert_eq!(messages_fetched, 500);
        }
        ref s => panic!("expected full_resync, got {s:?}"),
    }
    let d = SyncState::FullResync { pages_done: 1, messages_fetched: 500 }.descriptor("pat");
    assert!(d.tooltip.contains("500 messages"), "progress shown: {}", d.tooltip);
    // The cache stays readable during the resync.
    assert!(!h.sync.inbox().is_empty());
    // Second page, then quit.
    h.clock.advance(DEFAULT_POLL_MS);
    h.sync.tick().await;
    let progress = h.store.full_sync(&h.account()).unwrap().unwrap();
    assert_eq!(progress.pages_done, 2);
    assert_eq!(progress.next_page_token.as_deref(), Some("1000"));
    let H { mock, clock, store, browser: _, creds, sync } = h;
    drop(sync);
    // Relaunch over the same store: the engine resumes from the last completed page.
    let provider = Arc::new(fini_gmail::GmailProvider::new(fini_gmail::http_client(), mock.endpoints(), creds.clone(), "pat@example.com"));
    let auth = Arc::new(GmailAuth {
        creds,
        http: fini_gmail::http_client(),
        endpoints: mock.endpoints(),
        opener: Arc::new(Browser::default()),
        clock: clock.clone(),
        login_hint: None,
    });
    let mut sync = AccountSync::new(AccountId::new("pat"), "pat", provider, store.clone(), auth, clock.clone());
    assert!(matches!(sync.status().state, SyncState::FullResync { pages_done: 2, .. }));
    // E (Done) on a cached message during the resync succeeds.
    sync.apply_local(vec![LabelOp { message_ids: vec!["18c1a0000000a001".into()], add: vec![], remove: vec!["INBOX".into()] }]);
    assert!(!sync.inbox().iter().any(|m| m.provider_message_id == "18c1a0000000a001"));
    mock.clear_requests();
    sync.pages_per_cycle = u32::MAX;
    sync.fetch_per_cycle = u32::MAX;
    sync.tick().await;
    let lists: Vec<_> = mock.requests().into_iter().filter(|r| r.method == "GET" && r.path.ends_with("/messages")).collect();
    assert!(lists[0].query.contains("pageToken=1000"), "resumed at page 3: {}", lists[0].query);
    // Trash and Spam are listed after all mail, by their label.
    assert!(!lists.iter().any(|r| !r.query.contains("pageToken") && !r.query.contains("labelIds=")), "did not restart from page 1");
    assert!(!mock.labels_of("18c1a0000000a001").contains("INBOX"), "Done reached Gmail");
    assert_eq!(sync.status().state, SyncState::Ok);
    assert!(store.full_sync(&AccountId::new("pat")).unwrap().is_none());
    assert!(store.cursor(&AccountId::new("pat")).unwrap().is_some());
}

// ---------------- mail deleted while Fini was away (REQ-PRV-13) ----------------

/// `n` messages, all synced; the calls so far are forgotten.
async fn away(n: usize) -> (H, Vec<String>) {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_synthetic(n, "example.org");
    let mut h = harness_with(mock, "pat", ManualClock::new(T0)).await;
    h.sync.tick().await;
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), n);
    h.sync.take_new_mail();
    h.mock.clear_requests();
    (h, ids)
}

impl H {
    /// The next sync finds the history gone, and lists all mail.
    async fn back(&mut self) {
        self.mock.expire_history();
        self.clock.advance(DEFAULT_POLL_MS);
        self.sync.tick().await;
    }

    fn held(&self, id: &str) -> bool {
        self.store.message(&self.account(), id).unwrap().is_some()
    }

    /// How often Gmail was asked for this one message.
    fn asked(&self, id: &str) -> usize {
        self.mock.count("GET", &format!("/messages/{id}"))
    }

    fn unlisted(&self) -> Vec<String> {
        let b = self.store.saved_state(&self.account(), "resync/unlisted").unwrap();
        b.map(|b| serde_json::from_slice(&b).unwrap()).unwrap_or_default()
    }

    /// Fini starts again over the same store.
    fn relaunched(&mut self) {
        let provider = Arc::new(fini_gmail::GmailProvider::new(fini_gmail::http_client(), self.mock.endpoints(), self.creds.clone(), "pat@example.com"));
        let auth = Arc::new(GmailAuth {
            creds: self.creds.clone(),
            http: fini_gmail::http_client(),
            endpoints: self.mock.endpoints(),
            opener: Arc::new(Browser::default()),
            clock: self.clock.clone(),
            login_hint: None,
        });
        self.sync = AccountSync::new(self.account(), "pat", provider, self.store.clone(), auth, self.clock.clone());
        self.sync.fetch_per_cycle = u32::MAX;
    }
}

#[tokio::test]
async fn prv_13_mail_deleted_while_the_history_was_gone_leaves() {
    let (mut h, ids) = away(20).await;
    for id in &ids[..4] {
        h.mock.external_delete(id);
    }
    h.back().await;
    assert_eq!(h.sync.status().state, SyncState::Ok);
    assert!(h.held(&ids[0]), "a list alone removes nothing");
    let newest_first: Vec<String> = ids[..4].iter().rev().cloned().collect();
    assert_eq!(h.unlisted(), newest_first);
    let polls = h.run(3).await;
    assert!(polls.is_empty(), "between two syncs");
    assert!(ids[..4].iter().all(|id| !h.held(id)) && ids[4..].iter().all(|id| h.held(id)));
    let mut gone = h.sync.take_removed();
    gone.sort();
    let mut want = ids[..4].to_vec();
    want.sort();
    assert_eq!(gone, want, "the app is told");
    assert!(h.unlisted().is_empty());
    assert!(h.sync.take_new_mail().is_empty());
}

/// Only Gmail's own "not found" for that message removes it.
#[tokio::test]
async fn prv_13_a_message_the_list_leaves_out_stays() {
    let (mut h, ids) = away(10).await;
    h.mock.with(|s| s.unlisted.insert(ids[0].clone()));
    h.back().await;
    h.run(5).await;
    assert_eq!(h.asked(&ids[0]), 1);
    assert!(h.held(&ids[0]) && h.sync.take_removed().is_empty());
}

#[tokio::test]
async fn prv_13_an_error_removes_nothing_and_is_asked_again_after_the_next_sync() {
    for (status, times) in [(500, 1), (403, 1), (429, 1), (400, 1)] {
        let (mut h, ids) = away(10).await;
        h.mock.external_delete(&ids[0]);
        h.back().await;
        h.mock.script(Some("GET"), &format!("/messages/{}", ids[0]), status, "{}", None, times);
        h.run(20).await;
        assert!(h.held(&ids[0]), "{status}: kept");
        assert_eq!(h.asked(&ids[0]), 1, "{status}: not asked over and over");
        assert_eq!(h.sync.status().state, SyncState::Ok, "{status}: the account is well");
        if status == 429 {
            // The wait after a refusal runs on tokio's clock, not on this test's.
            tokio::time::sleep(std::time::Duration::from_millis(1_050)).await;
        }
        h.run(15).await;
        assert!(!h.held(&ids[0]), "{status}: asked again");
    }
}

#[tokio::test]
async fn prv_13_going_offline_while_messages_are_asked_for_removes_nothing() {
    let (mut h, ids) = away(20).await;
    ids[..9].iter().for_each(|id| h.mock.external_delete(id));
    h.back().await;
    h.run(1).await;
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), 17);
    h.mock.go_offline();
    h.run(65).await;
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), 17);
    h.mock.go_online().await;
    h.run(65).await;
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), 11);
}

/// Mail in Trash and Spam is not in Gmail's list of all mail. What Fini knows to
/// be there costs no question; what moved there meanwhile is brought up to date.
#[tokio::test]
async fn prv_13_trash_and_spam_are_told_from_deleted_mail() {
    let (mut h, ids) = away(20).await;
    h.mock.external_modify(&ids[0], &["TRASH"], &["INBOX"]);
    h.mock.external_modify(&ids[1], &["SPAM"], &["INBOX"]);
    h.mock.external_modify(&ids[4], &["SPAM"], &["INBOX"]);
    h.clock.advance(DEFAULT_POLL_MS);
    h.sync.tick().await;
    assert!(h.cached_labels(&ids[0]).contains(&"TRASH".to_string()));
    // While Fini is away: one more each, and one is deleted from Trash for good.
    h.mock.external_modify(&ids[2], &["TRASH"], &["INBOX"]);
    h.mock.external_modify(&ids[3], &["SPAM"], &["INBOX"]);
    h.mock.external_delete(&ids[1]);
    h.mock.with(|s| s.modify("not-held", &["TRASH".into()], &[]));
    h.mock.clear_requests();
    h.back().await;
    h.run(5).await;
    assert_eq!((h.asked(&ids[0]), h.asked(&ids[4])), (0, 0), "known to be in Trash, and in Spam");
    assert!(h.held(&ids[0]) && !h.held(&ids[1]));
    for (id, label) in [(&ids[2], "TRASH"), (&ids[3], "SPAM")] {
        let labels = h.cached_labels(id);
        assert!(labels.contains(&label.to_string()) && !labels.contains(&"INBOX".to_string()), "{label}: {labels:?}");
    }
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), 19, "nothing was added");
}

/// Mail in Trash that Fini never held is not brought in.
#[tokio::test]
async fn prv_13_a_list_of_trash_adds_nothing() {
    let (mut h, _) = away(5).await;
    let new = h.mock.add_synthetic(1, "example.org").remove(0);
    h.mock.external_modify(&new, &["TRASH"], &["INBOX"]);
    h.back().await;
    h.run(5).await;
    assert!(!h.held(&new));
}

/// Without the list of Trash its messages are asked for one by one, and stay.
#[tokio::test]
async fn prv_13_a_list_of_trash_that_fails_removes_nothing() {
    let (mut h, ids) = away(10).await;
    h.mock.external_modify(&ids[0], &["TRASH"], &["INBOX"]);
    h.clock.advance(DEFAULT_POLL_MS);
    h.sync.tick().await;
    h.mock.external_delete(&ids[1]);
    h.mock.clear_requests();
    h.mock.with(|s| s.label_list_fails = Some("TRASH".into()));
    h.back().await;
    assert_eq!(h.sync.status().state, SyncState::Ok);
    assert_eq!(h.unlisted().len(), 2);
    h.run(5).await;
    assert_eq!(h.asked(&ids[0]), 1);
    assert!(h.held(&ids[0]) && !h.held(&ids[1]));
}

#[tokio::test]
async fn prv_13_a_quit_during_the_list_or_the_questions_forgets_nothing() {
    let (mut h, ids) = away(1_200).await;
    let gone: Vec<&String> = ids.iter().step_by(100).collect();
    gone.iter().for_each(|id| h.mock.external_delete(id));
    h.sync.pages_per_cycle = 1;
    h.back().await;
    assert_eq!(h.store.full_sync(&h.account()).unwrap().unwrap().pages_done, 1);
    h.relaunched();
    h.sync.tick().await;
    assert!(h.store.full_sync(&h.account()).unwrap().is_none(), "listed to the end");
    assert_eq!(h.unlisted().len(), gone.len(), "the pages before the quit count");
    h.run(2).await;
    h.relaunched();
    h.sync.tick().await;
    h.run(10).await;
    assert!(gone.iter().all(|id| !h.held(id)));
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), 1_200 - gone.len());
    assert!(h.store.saved_states(&h.account(), "resync/").unwrap().is_empty(), "nothing is left behind");
}

/// New mail comes in time while old messages are still asked for, and one the
/// history deletes meanwhile is not asked for.
#[tokio::test]
async fn prv_13_new_mail_and_the_history_come_first() {
    let (mut h, ids) = away(200).await;
    h.mock.with(|s| s.unlisted.extend(ids[..150].iter().cloned()));
    h.back().await;
    h.run(5).await;
    let asked = h.unlisted().len();
    assert_eq!(asked, 150, "saved with each sync, not with each question");
    let last = h.unlisted().last().unwrap().clone();
    h.mock.external_delete(&last);
    let new = h.mock.add_synthetic(1, "example.org").remove(0);
    let took = h.until(40, |h| h.held(&new)).await;
    assert!(took <= 30, "{took}s");
    assert!((1..100).contains(&h.unlisted().len()), "still asking, and a quit now goes on from here: {}", h.unlisted().len());
    let before = h.mock.requests().len();
    h.run(1).await;
    assert!(h.mock.requests().len() - before <= fini_sync::engine::LOOK_UPS_PER_TICK, "a few at a time");
    h.run(60).await;
    assert!(h.unlisted().is_empty());
    assert_eq!(h.asked(&last), 0);
    assert_eq!(h.sync.take_removed(), [last]);
}

/// A label change in the history says only what changed: the message moved to
/// Trash before that, so it is still asked for.
#[tokio::test]
async fn prv_13_a_label_change_meanwhile_does_not_end_the_question() {
    let (mut h, ids) = away(60).await;
    h.mock.with(|s| s.unlisted.extend(ids.iter().cloned()));
    h.back().await;
    let last = h.unlisted().last().unwrap().clone();
    h.mock.with(|s| {
        // Moved in the gap, without a word in the history.
        s.messages.get_mut(&last).unwrap().labels = ["TRASH".to_string()].into_iter().collect();
    });
    h.mock.external_modify(&last, &["STARRED"], &[]);
    h.run(65).await;
    assert_eq!(h.cached_labels(&last), ["STARRED", "TRASH"]);
}

/// The history can be gone a second time while messages are still asked for.
#[tokio::test]
async fn prv_13_a_second_gap_while_messages_are_asked_for() {
    let (mut h, ids) = away(100).await;
    ids[..60].iter().for_each(|id| h.mock.external_delete(id));
    h.back().await;
    h.run(3).await;
    ids[60..70].iter().for_each(|id| h.mock.external_delete(id));
    h.back().await;
    h.run(40).await;
    let mut left: Vec<String> = h.store.messages(&h.account()).unwrap().messages.into_iter().map(|m| m.provider_message_id).collect();
    left.sort();
    let mut want = ids[70..].to_vec();
    want.sort();
    assert_eq!(left, want);
    let gone = h.sync.take_removed();
    assert_eq!((gone.len(), gone.iter().collect::<std::collections::BTreeSet<_>>().len()), (70, 70), "each is said once");
}

/// The last sync failed: the questions wait for one that works.
#[tokio::test]
async fn prv_13_nothing_is_asked_after_a_sync_that_failed() {
    let (mut h, ids) = away(200).await;
    h.mock.with(|s| s.unlisted.extend(ids.iter().cloned()));
    h.back().await;
    h.mock.script(Some("GET"), "/history", 500, "{}", None, 1);
    h.until(31, |h| matches!(h.sync.status().state, SyncState::Error { .. })).await;
    assert!(matches!(h.sync.status().state, SyncState::Error { .. }), "{:?}", h.sync.status().state);
    assert!(!h.unlisted().is_empty(), "some are still to be asked for");
    h.mock.clear_requests();
    h.run(15).await;
    assert_eq!(h.mock.requests().len(), 0);
    h.run(120).await;
    assert!(h.unlisted().is_empty(), "and then go on");
}

/// Notes at which priority it is asked for a message; nothing else is used.
#[derive(Default)]
struct Asked(std::sync::Mutex<Vec<fini_gmail::pace::Priority>>);

#[async_trait::async_trait]
impl fini_provider::Provider for Asked {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gmail
    }
    async fn look_up(&self, _: &str) -> ProviderResult<Option<MessageMeta>> {
        self.0.lock().unwrap().push(fini_gmail::pace::current_priority());
        Ok(None)
    }
    async fn changes_since(&self, c: &SyncCursor) -> ProviderResult<ChangeSet> {
        Ok(ChangeSet { changes: vec![], new_cursor: c.clone() })
    }
    async fn list_send_as(&self) -> ProviderResult<Vec<SendAsAlias>> {
        Ok(vec![])
    }
    async fn list_mailboxes(&self) -> ProviderResult<Vec<Mailbox>> {
        unreachable!("this test asks for one message only")
    }
    async fn list_messages(&self, _: Option<&str>) -> ProviderResult<Page<MessageRef>> {
        unreachable!("this test asks for one message only")
    }
    async fn get_messages(&self, _: &[String]) -> ProviderResult<Vec<MessageMeta>> {
        unreachable!("this test asks for one message only")
    }
    async fn get_raw(&self, _: &str) -> ProviderResult<Vec<u8>> {
        unreachable!("this test asks for one message only")
    }
    async fn current_cursor(&self) -> ProviderResult<SyncCursor> {
        unreachable!("this test asks for one message only")
    }
    fn translate(&self, _: &str, _: &TriageVerb) -> LabelOp {
        unreachable!("this test asks for one message only")
    }
    async fn apply_label_ops(&self, _: &[LabelOp]) -> ProviderResult<()> {
        unreachable!("this test asks for one message only")
    }
    async fn ensure_label(&self, _: &str) -> ProviderResult<String> {
        unreachable!("this test asks for one message only")
    }
    async fn list_drafts(&self) -> ProviderResult<Vec<Draft>> {
        unreachable!("this test asks for one message only")
    }
    async fn create_draft(&self, _: &DraftContent) -> ProviderResult<Draft> {
        unreachable!("this test asks for one message only")
    }
    async fn update_draft(&self, _: &str, _: &DraftContent) -> ProviderResult<Draft> {
        unreachable!("this test asks for one message only")
    }
    async fn delete_draft(&self, _: &str) -> ProviderResult<()> {
        unreachable!("this test asks for one message only")
    }
    async fn get_draft(&self, _: &str) -> ProviderResult<(Draft, Vec<u8>)> {
        unreachable!("this test asks for one message only")
    }
    async fn draft_now(&self, _: &str) -> ProviderResult<Option<Draft>> {
        unreachable!("this test asks for one message only")
    }
    async fn read_state_record(&self) -> ProviderResult<Option<serde_json::Value>> {
        unreachable!("this test asks for one message only")
    }
    async fn write_state_record(&self, _: &serde_json::Value) -> ProviderResult<()> {
        unreachable!("this test asks for one message only")
    }
}

/// Opening a message goes before these questions in the queue to Gmail.
#[tokio::test]
async fn prv_13_the_questions_have_the_lowest_priority() {
    let (h, ids) = away(2).await;
    h.store.save_state(&h.account(), "resync/unlisted", Some(&serde_json::to_vec(&ids).unwrap())).unwrap();
    let asked = Arc::new(Asked::default());
    let auth = Arc::new(GmailAuth {
        creds: h.creds.clone(),
        http: fini_gmail::http_client(),
        endpoints: h.mock.endpoints(),
        opener: Arc::new(Browser::default()),
        clock: h.clock.clone(),
        login_hint: None,
    });
    let mut sync = AccountSync::new(h.account(), "pat", asked.clone(), h.store.clone(), auth, h.clock.clone());
    sync.tick().await;
    sync.tick().await;
    assert_eq!(*asked.0.lock().unwrap(), [fini_gmail::pace::Priority::Backfill; 2]);
}

/// A store that cannot keep what was listed: nothing is taken for deleted.
#[tokio::test]
async fn prv_13_pages_that_cannot_be_read_back_remove_nothing() {
    let (mut h, ids) = away(10).await;
    h.mock.external_delete(&ids[0]);
    h.store.fail_state_reads(true);
    h.back().await;
    h.run(20).await;
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), 10);
    assert_eq!(h.mock.count_prefix("GET", "/messages/"), 0);
    h.store.fail_state_reads(false);
    h.run(700).await;
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), 9, "the next try finds it");
}

// ---------------- REQ-PRV-28 ----------------

#[tokio::test]
async fn prv_28_bulk_done_batches_and_429_backs_off_then_completes_without_error() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_synthetic(2000, "example.org");
    let mut h = harness_with(mock, "pat", ManualClock::new(T0)).await;
    h.sync.tick().await;
    h.sync.apply_local(ids.iter().map(|i| h.done(i)).collect());
    assert_eq!(h.sync.status().pending, 2000);
    // The first batchModify is rate limited.
    h.mock.script(Some("POST"), "batchModify", 429, fixtures::ERROR_429, Some(3), 1);
    h.mock.clear_requests();
    h.clock.advance(DEFAULT_POLL_MS);
    h.sync.tick().await;
    let st = h.sync.status().clone();
    assert!(st.catching_up, "shows catching up");
    assert!(!matches!(st.state, SyncState::Error { .. }), "not an error: {st:?}");
    assert!(h.sync.banner().is_none(), "no error banner or toast");
    assert_eq!(st.status_line(), "Catching up · 2000 pending");
    let retry_at = h.sync.next_due_ms();
    assert!(retry_at >= h.clock.now_ms() + 3000, "honours Retry-After");
    assert!(retry_at < h.clock.now_ms() + DEFAULT_POLL_MS, "backoff, not the poll interval");
    // After the backoff the operation completes.
    h.until(60, |h| h.sync.status().pending == 0).await;
    assert!(!h.sync.status().catching_up);
    assert_eq!(h.mock.count("POST", "messages/batchModify"), 3, "1 rate-limited + 2 for 2,000 ids");
    assert!(ids.iter().all(|i| !h.mock.labels_of(i).contains("INBOX")));
}

// ---------------- REQ-PRV-09 / REQ-PRV-05 ----------------

#[tokio::test]
async fn prv_09_revoked_grant_shows_needs_reauth_within_90s_and_no_retry_loop() {
    let mut h = harness().await;
    h.sync.set_poll_interval_ms(60_000);
    h.sync.tick().await;
    h.run(13).await;
    h.mock.revoke_grant(); // the user revokes at myaccount.google.com
    let took = h.until(90, |h| matches!(h.sync.status().state, SyncState::NeedsReauth { .. })).await;
    assert!(took <= 90, "{took}s");
    // No silent retry loop: over the next 10 minutes nothing hits Google.
    h.mock.clear_requests();
    h.run(600).await;
    assert!(h.mock.requests().is_empty(), "requests after needs_reauth: {:?}", h.mock.requests().len());
    let b = h.sync.banner().unwrap();
    assert!(b.offers_reauth());
    assert!(!b.body.contains(TESTING_HINT), "30-day-old token: plain banner");
}

#[tokio::test]
async fn prv_05_invalid_grant_within_8_days_of_issue_shows_testing_hint() {
    // Six days after issue, no refresh_token_expires_in in the token response.
    let mut h = harness().await;
    h.creds.set_grant_info(fini_gmail::GrantInfo { refresh_issued_at: (T0 - 6 * DAY) / 1000, refresh_token_expires_in: None });
    h.sync.tick().await;
    h.mock.revoke_grant();
    h.until(60, |h| matches!(h.sync.status().state, SyncState::NeedsReauth { .. })).await;
    assert_eq!(h.sync.status().state, SyncState::NeedsReauth { testing_hint: true });
    let b = h.sync.banner().unwrap();
    assert!(b.body.to_lowercase().contains("your project may be in testing; set it to in production"), "{}", b.body);
    // Thirty days after issue: the plain banner.
    let mut h = harness().await;
    h.sync.tick().await;
    h.mock.revoke_grant();
    h.until(60, |h| matches!(h.sync.status().state, SyncState::NeedsReauth { .. })).await;
    assert_eq!(h.sync.status().state, SyncState::NeedsReauth { testing_hint: false });
    assert!(!h.sync.banner().unwrap().body.contains("Testing"));
}

// ---------------- REQ-PRV-08 ----------------

#[tokio::test]
async fn prv_08_admin_policy_enforced_shows_blocked_by_admin_with_copy_client_id_and_no_retry() {
    let mut h = harness().await;
    h.sync.tick().await;
    // The Workspace admin blocks the client: the refresh is refused with admin_policy_enforced.
    h.mock.set_client_error(CLIENT_ID, "admin_policy_enforced");
    h.creds.invalidate().await;
    h.until(60, |h| matches!(h.sync.status().state, SyncState::BlockedByAdmin { .. })).await;
    let b = h.sync.banner().unwrap();
    assert!(b.actions.contains(&BannerAction::CopyClientId(CLIENT_ID.into())), "{b:?}");
    assert!(b.actions.iter().any(|a| matches!(a, BannerAction::CopyAdminRequest(t) if t.contains(CLIENT_ID) && t.contains("Trusted"))));
    assert!(!b.offers_reauth());
    h.mock.clear_requests();
    h.run(600).await;
    assert!(h.mock.requests().is_empty(), "no automatic sign-in or refresh retries");
    assert_eq!(h.browser.opens.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn prv_08_interactive_admin_block_moves_needs_reauth_to_blocked_by_admin() {
    let mut h = harness().await;
    h.sync.tick().await;
    h.mock.revoke_grant();
    h.until(60, |h| matches!(h.sync.status().state, SyncState::NeedsReauth { .. })).await;
    h.mock.set_authorize_error(Some("admin_policy_enforced"));
    let out = h.sync.reauthenticate().await;
    assert!(matches!(out, ReauthOutcome::Failed(SyncState::BlockedByAdmin { .. })), "{out:?}");
    assert!(h.sync.banner().unwrap().actions.contains(&BannerAction::CopyClientId(CLIENT_ID.into())));
    h.mock.clear_requests();
    h.run(600).await;
    assert!(h.mock.requests().is_empty());
    assert_eq!(h.browser.opens.load(Ordering::SeqCst), 1, "only the user's own attempt");
}

// ---------------- REQ-PRV-30 ----------------

#[tokio::test]
async fn prv_30_invalid_or_deleted_client_shows_recovery_banner_and_r_opens_no_browser() {
    for code in ["invalid_client", "deleted_client"] {
        let mut h = harness().await;
        h.sync.tick().await;
        h.mock.set_client_error(CLIENT_ID, code);
        h.creds.invalidate().await;
        h.until(60, |h| matches!(h.sync.status().state, SyncState::ClientInvalid { .. })).await;
        let b = h.sync.banner().unwrap();
        assert!(b.actions.iter().any(|a| matches!(a, BannerAction::RestoreDeletedClient { .. })), "{code}");
        assert!(b.actions.contains(&BannerAction::EnterNewClientId));
        assert!(!b.offers_reauth());
        // `R` with the banner focused runs fini.reauth_account: refused, no browser.
        assert_eq!(h.sync.reauthenticate().await, ReauthOutcome::Refused);
        assert_eq!(h.browser.opens.load(Ordering::SeqCst), 0);
        // No repeated sign-in attempts over 10 minutes.
        h.mock.clear_requests();
        h.run(600).await;
        assert_eq!(h.mock.count("POST", "/token"), 0, "{code}");
        assert_eq!(h.mock.count("GET", "/auth"), 0, "{code}");
    }
}

// ---------------- REQ-PRV-10 (sync half) ----------------

#[tokio::test]
async fn prv_10_reauth_replays_three_queued_actions_without_redownloading() {
    let mut h = harness().await;
    h.sync.tick().await;
    h.mock.revoke_grant();
    h.until(60, |h| matches!(h.sync.status().state, SyncState::NeedsReauth { .. })).await;
    // Three triage actions while in needs_reauth: held, not dropped, not sent.
    h.mock.clear_requests();
    let p = |id: &str, v: TriageVerb| {
        let (add, remove) = match v {
            TriageVerb::Done => (vec![], vec!["INBOX".to_string()]),
            TriageVerb::Star => (vec!["STARRED".to_string()], vec![]),
            TriageVerb::AddLabel(l) => (vec![l], vec![]),
            _ => unreachable!(),
        };
        LabelOp { message_ids: vec![id.into()], add, remove }
    };
    h.sync.apply_local(vec![
        p("18c1a0000000a001", TriageVerb::Done),
        p("18c1a0000000a008", TriageVerb::Star),
        p("18c1a0000000a006", TriageVerb::AddLabel("Label_2".into())),
    ]);
    h.run(120).await;
    assert_eq!(h.sync.status().pending, 3);
    assert!(h.mock.requests().is_empty());
    let cached_before = h.store.messages(&h.account()).unwrap().messages.len();
    // One keystroke: fini.reauth_account, then consent completes in the browser.
    assert_eq!(h.sync.reauthenticate().await, ReauthOutcome::Completed);
    assert_eq!(h.browser.opens.load(Ordering::SeqCst), 1);
    assert_eq!(h.sync.status().pending, 0);
    assert!(!h.mock.labels_of("18c1a0000000a001").contains("INBOX"));
    assert!(h.mock.labels_of("18c1a0000000a008").contains("STARRED"));
    assert!(h.mock.labels_of("18c1a0000000a006").contains("Label_2"));
    // The local cache was kept: no message fetched again.
    let refetched = h.mock.requests().iter().filter(|r| r.method == "GET" && r.path.contains("/messages/")).count();
    assert_eq!(refetched, 0);
    assert_eq!(h.store.messages(&h.account()).unwrap().messages.len(), cached_before);
    assert_eq!(h.sync.status().state, SyncState::Ok);
}

/// Sign-in again keeps the account it is for, and says so when it can't.
#[tokio::test]
async fn prv_10_reauth_installs_only_this_accounts_tokens() {
    for (signed_in_as, says) in [(Some("sam@example.com"), "You signed in as sam@example.com"), (None, "didn't say which account")] {
        let mut h = harness().await;
        h.sync.tick().await;
        let http = fini_gmail::http_client();
        let before = (h.creds.access_token(&http, &h.mock.endpoints()).await.unwrap(), h.creds.grant_info(), h.sync.status().state.clone());
        h.mock.with(|s| s.consent_email = signed_in_as.map(String::from));
        let ReauthOutcome::OtherAccount(why) = h.sync.reauthenticate().await else { panic!("{signed_in_as:?}") };
        assert!(why.contains(says) && why.contains("nothing was changed") && why.contains("choose pat@example.com"), "{why}");
        let after = (h.creds.access_token(&http, &h.mock.endpoints()).await.unwrap(), h.creds.grant_info(), h.sync.status().state.clone());
        assert_eq!(after, before, "the access token, the grant and the state are as they were");
        // The stored refresh token is the old one too: Google still takes it.
        h.creds.invalidate().await;
        h.mock.clear_requests();
        h.clock.advance(DEFAULT_POLL_MS);
        h.sync.tick().await;
        assert_eq!(h.sync.status().state, SyncState::Ok);
        assert_eq!(h.creds.grant_info(), before.1);
    }
}

/// The same account in other letters, over a grant stored before Fini asked who
/// signed in: the request itself asks (`openid email`), so Google always answers.
#[tokio::test]
async fn prv_10_reauth_takes_the_address_in_any_case_and_asks_who_it_is() {
    let mut h = harness().await;
    h.sync.tick().await;
    h.mock.revoke_grant();
    h.until(60, |h| matches!(h.sync.status().state, SyncState::NeedsReauth { .. })).await;
    h.mock.with(|s| s.consent_email = Some("Pat@Example.COM".into()));
    h.mock.clear_requests();
    assert_eq!(h.sync.reauthenticate().await, ReauthOutcome::Completed);
    assert_eq!(h.sync.status().state, SyncState::Ok);
    let asked = h.mock.requests().into_iter().find(|r| r.path.ends_with("/auth")).unwrap().query;
    let url = url::Url::parse(&format!("http://x/?{asked}")).unwrap();
    let get = |k: &str| url.query_pairs().find(|(q, _)| q == k).map(|(_, v)| v.into_owned()).unwrap_or_default();
    assert!(get("scope").split(' ').any(|s| s == "openid") && get("scope").split(' ').any(|s| s == "email"), "{asked}");
    assert_eq!((get("prompt"), get("login_hint")), ("consent".into(), "pat@example.com".into()));
}

// ---------------- REQ-PRV-11 ----------------

#[tokio::test]
async fn prv_11_each_state_has_distinct_icon_tooltip_and_named_accessibility_label() {
    let states = [
        SyncState::Ok,
        SyncState::Syncing,
        SyncState::FullResync { pages_done: 1, messages_fetched: 500 },
        SyncState::NeedsReauth { testing_hint: false },
        SyncState::BlockedByAdmin { code: "admin_policy_enforced".into(), conditional_access: false },
        SyncState::ClientInvalid { code: "deleted_client".into() },
        SyncState::Offline,
    ];
    let ds: Vec<_> = states.iter().map(|s| s.descriptor("Work")).collect();
    let ids: Vec<_> = ds.iter().map(|d| d.id).collect();
    assert_eq!(ids, ["ok", "syncing", "full_resync", "needs_reauth", "blocked_by_admin", "client_invalid", "offline"]);
    for (i, a) in ds.iter().enumerate() {
        for b in &ds[i + 1..] {
            assert_ne!(a.icon, b.icon, "{} vs {}", a.id, b.id);
            assert_ne!(a.tooltip, b.tooltip);
        }
        assert!(a.accessibility_label.starts_with("Work: "));
    }
    let words = ["up to date", "syncing", "full resync", "needs re-authentication", "blocked by admin", "OAuth client invalid", "offline"];
    for (d, w) in ds.iter().zip(words) {
        assert!(d.accessibility_label.contains(w), "{} lacks {w}", d.accessibility_label);
    }
    // Forcing each state from provider responses on a live engine (the error table).
    let mut h = harness().await;
    assert_eq!(h.sync.status().state, SyncState::Syncing, "before the first sync");
    h.sync.tick().await;
    assert_eq!(h.sync.status().state.id(), "ok");
    h.mock.go_offline();
    h.run(31).await;
    assert_eq!(h.sync.status().state.id(), "offline");
    h.mock.go_online().await;
    h.run(31).await;
    assert_eq!(h.sync.status().state.id(), "ok");
    h.mock.expire_history();
    h.sync.pages_per_cycle = 0; // stop after the first page
    h.mock.add_synthetic(600, "example.org");
    // The resync carries on at every tick (REQ-PRV-42), so catch it mid-way.
    h.until(31, |h| h.sync.status().state.id() == "full_resync").await;
}

// ---------------- REQ-PRV-22 ----------------

#[tokio::test]
async fn prv_22_message_in_two_accounts_shows_once_each_with_marker_and_done_is_per_account() {
    let clock = ManualClock::new(T0);
    let ma = MockGmail::start_empty().await;
    let mb = MockGmail::start_empty().await;
    let ida = ma.add_synthetic(1, "shared.example").remove(0);
    let idb = mb.add_synthetic(1, "shared.example").remove(0);
    let mut a = harness_with(ma, "gmail", clock.clone()).await;
    let mut b = harness_with(mb, "workspace", clock.clone()).await;
    a.sync.tick().await;
    b.sync.tick().await;
    let mut idx = AlsoInIndex::new();
    for h in [&a, &b] {
        for m in h.store.messages(&h.account()).unwrap().messages {
            idx.insert(&h.account(), m.rfc822_message_id.as_deref().unwrap());
        }
    }
    let ra = a.store.message(&a.account(), &ida).unwrap().unwrap();
    let rb = b.store.message(&b.account(), &idb).unwrap().unwrap();
    assert_eq!(a.sync.inbox().len(), 1, "one row in account A");
    assert_eq!(b.sync.inbox().len(), 1, "one row in account B");
    assert_eq!(idx.also_in(&a.account(), ra.rfc822_message_id.as_deref().unwrap()), vec![b.account()]);
    assert_eq!(idx.also_in(&b.account(), rb.rfc822_message_id.as_deref().unwrap()), vec![a.account()]);
    // E on A's row leaves B's copy in its inbox.
    a.sync.apply_local(vec![a.done(&ida)]);
    clock.advance(DEFAULT_POLL_MS);
    a.sync.tick().await;
    b.sync.tick().await;
    assert!(!a.mock.labels_of(&ida).contains("INBOX"));
    assert!(b.mock.labels_of(&idb).contains("INBOX"));
    assert_eq!(b.sync.inbox().len(), 1);
    assert!(a.sync.inbox().is_empty());
}

// ---------------- REQ-PRV-23 ----------------

#[tokio::test]
async fn prv_23_send_as_imported_on_add_refreshed_daily_and_on_refresh() {
    let mut h = harness().await;
    h.sync.tick().await;
    let emails = |h: &H| h.sync.send_as().into_iter().map(|a| a.email).collect::<Vec<_>>();
    assert_eq!(emails(&h), ["pat@example.com", "alias@example.com"], "imported when the account is added");
    // A new alias with a signature is created in Gmail settings.
    h.mock.with(|s| {
        s.send_as.push(fini_gmail::wire::SendAs {
            send_as_email: "desk@example.com".into(),
            display_name: Some("Pat (Desk)".into()),
            reply_to_address: None,
            signature: Some("<b>Desk</b>".into()),
            is_primary: false,
            is_default: false,
            treat_as_alias: true,
            verification_status: Some("accepted".into()),
        })
    });
    // Refresh button: appears with its signature, no restart.
    h.sync.refresh_send_as().await.unwrap();
    let desk = h.sync.send_as().into_iter().find(|a| a.email == "desk@example.com").unwrap();
    assert_eq!(desk.signature_html.as_deref(), Some("<b>Desk</b>"));
    // Daily: an alias added later appears after 24 h of normal polling.
    h.mock.with(|s| s.send_as.retain(|a| a.send_as_email != "alias@example.com"));
    h.mock.clear_requests();
    h.run(3600).await;
    assert_eq!(h.mock.count("GET", "settings/sendAs"), 0, "not refreshed every poll");
    h.clock.advance(DAY);
    h.run(31).await;
    assert_eq!(h.mock.count("GET", "settings/sendAs"), 1);
    assert!(!emails(&h).contains(&"alias@example.com".to_string()));
}

// ---------------- REQ-PRV-02 ----------------

#[tokio::test]
async fn prv_02_full_sync_and_triage_use_only_gmail_rest_and_token_endpoints() {
    let mut h = harness().await;
    h.sync.tick().await;
    h.sync.apply_local(vec![h.done("18c1a0000000a001")]);
    h.run(31).await;
    h.sync.refresh_send_as().await.unwrap();
    let origin = h.mock.origin();
    let host = format!("{}:{}", origin.host_str().unwrap(), origin.port().unwrap());
    let reqs = h.mock.requests();
    assert!(reqs.iter().any(|r| r.path.starts_with("/gmail/v1/users/me/")));
    for r in &reqs {
        assert_eq!(r.host, host);
        assert!(r.path.starts_with("/gmail/v1/users/me/") || r.path == "/token", "unexpected endpoint {}", r.path);
    }
    // In production those two endpoints are the Gmail API and Google's token host.
    let prod = fini_gmail::GoogleEndpoints::default();
    assert_eq!(prod.api.host_str(), Some("gmail.googleapis.com"));
    assert_eq!(prod.token.host_str(), Some("oauth2.googleapis.com"));
    // There is no IMAP code path for Google: the provider and sync crates never name an
    // IMAP host or port.
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for c in ["fini-gmail", "fini-sync", "fini-provider"] {
        for f in walk(&crates.join(c).join("src")) {
            let t = std::fs::read_to_string(&f).unwrap();
            assert!(!t.contains(&format!("{}.gmail.com", "imap")), "{}", f.display());
            assert!(!t.contains(":993"), "{}", f.display());
        }
    }
}

fn walk(d: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(d).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
    out
}

// ---------------- REQ-PLT-16 ----------------

/// Gmail takes a request and never answers, whichever of the first ones it is:
/// that cycle ends as offline by itself, and a later one gets the mail.
#[tokio::test]
async fn prv_44_mail_sync_goes_on_after_a_silent_server() {
    for path in ["/token", "/labels", "/messages"] {
        let H { mock, clock, store, creds, .. } = harness().await;
        let http = fini_gmail::Http::new(fini_http::Limits { silence: std::time::Duration::from_millis(300), ..Default::default() });
        let provider = Arc::new(fini_gmail::GmailProvider::new(http.clone(), mock.endpoints(), creds.clone(), "pat@example.com"));
        let auth = Arc::new(GmailAuth { creds, http, endpoints: mock.endpoints(), opener: Arc::new(Browser::default()), clock: clock.clone(), login_hint: None });
        let mut sync = AccountSync::new(AccountId::new("pat"), "pat", provider, store, auth, clock.clone());
        mock.stall(None, path, 1);
        tokio::time::timeout(std::time::Duration::from_secs(20), sync.tick()).await.unwrap_or_else(|_| panic!("{path}: the cycle never ended"));
        assert_eq!(sync.status().state, SyncState::Offline, "{path}");
        assert!(sync.inbox().is_empty(), "{path}");
        for _ in 0..600 {
            clock.advance(1000);
            sync.tick().await;
        }
        assert_eq!(sync.status().state, SyncState::Ok, "{path}");
        assert!(!sync.inbox().is_empty(), "{path}");
    }
}

#[tokio::test]
async fn plt_16_offline_done_applies_at_once_and_replays_in_order_on_reconnect() {
    let mut h = harness().await;
    h.sync.set_poll_interval_ms(60_000);
    h.sync.tick().await;
    let five: Vec<String> = h.sync.inbox().iter().take(5).map(|m| m.provider_message_id.clone()).collect();
    assert_eq!(five.len(), 5);
    h.mock.go_offline();
    h.run(61).await;
    assert_eq!(h.sync.status().state, SyncState::Offline);
    // Done on 5 messages: gone from the list at once.
    let before = h.sync.inbox().len();
    h.sync.apply_local(five.iter().map(|i| h.done(i)).collect());
    assert_eq!(h.sync.inbox().len(), before - 5);
    assert!(five.iter().all(|i| !h.sync.inbox().iter().any(|m| &m.provider_message_id == i)));
    assert_eq!(h.sync.status().status_line(), "Offline · 5 pending");
    assert_eq!(h.sync.status().to_core(), fini_core::AccountState::Offline { pending: 5 });
    // Still offline: nothing lost.
    h.run(61).await;
    assert_eq!(h.sync.status().pending, 5);
    // Reconnect: Gmail shows the 5 without INBOX within 60 s.
    h.mock.go_online().await;
    let took = h.until(60, |h| five.iter().all(|i| !h.mock.labels_of(i).contains("INBOX"))).await;
    assert!(took <= 60, "{took}s");
    assert_eq!(h.sync.status().pending, 0);
    assert_eq!(h.sync.status().state, SyncState::Ok);
}

/// A change that waited counts when it reaches Gmail, whatever came first (REQ-PLT-16):
/// the history read after it is the same in both orders.
async fn done_and_moved_back_at_gmail(done_first: bool) {
    let id = "18c1a0000000a005";
    let mut h = harness().await;
    h.sync.tick().await;
    h.mock.go_offline();
    if done_first {
        h.sync.apply_local(vec![h.done(id)]);
    }
    h.mock.external_modify(id, &[], &["INBOX"]);
    h.mock.external_modify(id, &["INBOX"], &[]);
    if !done_first {
        h.sync.apply_local(vec![h.done(id)]);
    }
    h.run(31).await;
    assert_eq!((&h.sync.status().state, h.sync.status().pending), (&SyncState::Offline, 1));
    h.mock.go_online().await;
    h.run(65).await;
    assert_eq!((&h.sync.status().state, h.sync.status().pending), (&SyncState::Ok, 0));
    assert!(!h.mock.labels_of(id).contains("INBOX") && !h.cached_labels(id).contains(&"INBOX".to_string()));
}

#[tokio::test]
async fn plt_16_a_done_that_waited_counts_when_the_mail_was_moved_back_at_gmail_meanwhile() {
    done_and_moved_back_at_gmail(true).await;
}

#[tokio::test]
async fn plt_16_a_done_pressed_after_the_mail_was_moved_back_at_gmail_counts() {
    done_and_moved_back_at_gmail(false).await;
}

#[tokio::test]
async fn plt_16_outbox_replays_in_order_and_survives_relaunch() {
    let mut h = harness().await;
    h.sync.tick().await;
    let id = "18c1a0000000a005";
    h.mock.go_offline();
    let inbox = |add: bool| LabelOp {
        message_ids: vec![id.into()],
        add: if add { vec!["INBOX".into()] } else { vec![] },
        remove: if add { vec![] } else { vec!["INBOX".into()] },
    };
    // Done, undo (Move to Inbox), Done again: the final state must be "not in INBOX".
    h.sync.apply_local(vec![inbox(false), inbox(true), inbox(false)]);
    assert_eq!(h.store.outbox(&h.account()).unwrap().len(), 3);
    h.mock.go_online().await;
    h.until(60, |h| h.sync.status().pending == 0).await;
    assert!(!h.mock.labels_of(id).contains("INBOX"), "replayed in order");
    let mods: Vec<_> = h.mock.requests().into_iter().filter(|r| r.path.ends_with("batchModify")).collect();
    assert_eq!(mods.len(), 3, "consecutive runs only are merged");
}

// ---------------- REQ-PLT-18 ----------------

#[tokio::test]
async fn plt_18_explicit_states_and_a_revoked_account_prompts_while_others_keep_syncing() {
    let clock = ManualClock::new(T0);
    let a = harness_with(MockGmail::start().await, "personal", clock.clone()).await;
    let b = harness_with(MockGmail::start().await, "work", clock.clone()).await;
    let (ma, mb) = (a.mock.clone(), b.mock.clone());
    let (sa, sb) = (a.store.clone(), b.store.clone());
    let mut mgr = SyncManager::new();
    mgr.add(a.sync);
    mgr.add(b.sync);
    mgr.tick_all().await;
    let core = |m: &SyncManager, i: usize| m.accounts[i].status().to_core();
    assert_eq!(core(&mgr, 0), fini_core::AccountState::UpToDate);
    assert_eq!(core(&mgr, 1), fini_core::AccountState::UpToDate);
    // Revoke Fini's access for account A.
    ma.revoke_grant();
    mb.external_modify("18c1a0000000a001", &["Label_1"], &[]);
    for _ in 0..30 {
        clock.advance(1000);
        mgr.tick_all().await;
    }
    // A shows the re-authenticate prompt within one poll interval.
    assert_eq!(core(&mgr, 0), fini_core::AccountState::AuthExpired);
    let banner = mgr.accounts[0].banner().unwrap();
    assert!(banner.offers_reauth(), "one-key re-auth prompt");
    // B keeps syncing.
    assert_eq!(core(&mgr, 1), fini_core::AccountState::UpToDate);
    assert!(sb.message(&AccountId::new("work"), "18c1a0000000a001").unwrap().unwrap().mailboxes.contains("Label_1"));
    // No silent retry loop for A, B keeps polling.
    ma.clear_requests();
    mb.clear_requests();
    for _ in 0..120 {
        clock.advance(1000);
        mgr.tick_all().await;
    }
    assert!(ma.requests().is_empty());
    assert!(mb.count("GET", "/history") >= 4);
    let _ = sa;
    // The five explicit labels.
    use fini_core::AccountState as C;
    assert_eq!(SyncState::Syncing.to_core(0), C::Syncing);
    assert_eq!(SyncState::Ok.to_core(0), C::UpToDate);
    assert_eq!(SyncState::Offline.to_core(2), C::Offline { pending: 2 });
    assert_eq!(SyncState::NeedsReauth { testing_hint: false }.to_core(0), C::AuthExpired);
    assert_eq!(SyncState::Error { reason: "503 backend".into() }.to_core(0), C::Error("503 backend".into()));
}

#[tokio::test]
async fn core_label_deltas_are_queued_with_resolved_label_ids() {
    let mut h = harness().await;
    h.sync.tick().await;
    let msg = fini_core::Message::fixture("18c1a0000000a002", "18c1a0000000a002", "pat");
    let mut msg = msg;
    msg.labels.insert(fini_core::Label::User("Finance".into()));
    let delta = fini_core::LabelDelta::effective(&msg, &[fini_core::Label::User("Clients/Acme".into())], &[fini_core::Label::Inbox]);
    let op = h.sync.op_for_delta(&delta);
    assert_eq!(op.add, ["Label_1"], "user label name resolved to its Gmail id");
    assert_eq!(op.remove, ["INBOX"]);
    h.sync.apply_local(vec![op]);
    h.run(31).await;
    assert!(h.mock.labels_of("18c1a0000000a002").contains("Label_1"));
    assert!(!h.mock.labels_of("18c1a0000000a002").contains("INBOX"));
}

/// Patrick's 0.1.2: a 400 every cycle and no new mail. A label Gmail refuses to create
/// must set that one change aside, not fail the cycle forever: new mail still arrives,
/// the outbox empties, and the refusal is reported once.
#[tokio::test]
async fn prv_28_one_refused_label_is_asked_for_once_per_cycle_not_once_per_change() {
    let mut h = harness().await;
    h.until(60, |h| h.sync.status().state == SyncState::Ok).await;
    // Refused on every attempt, including the name-only retry.
    h.mock.script(Some("POST"), "/labels", 400, r#"{"error":{"code":400,"message":"Invalid request"}}"#, None, 1000);
    h.mock.clear_requests();
    let ops: Vec<LabelOp> = (0..40)
        .map(|i| LabelOp { message_ids: vec![format!("18c1a00000{i:06x}")], add: vec!["fini/class/critical".into()], remove: vec![] })
        .collect();
    h.sync.apply_local(ops);
    let new = h.mock.add_synthetic(1, "after.example");
    h.until(120, |h| h.store.message(&h.account(), &new[0]).unwrap().is_some()).await;
    assert_eq!(h.sync.status().pending, 0);
    assert_eq!(h.sync.take_rejections().len(), 40, "every change needing the label is set aside");
    // The Sync Activity window reads these.
    let st = h.sync.status();
    assert_eq!(st.set_aside, 40);
    assert!(st.last_ok_ms.is_some(), "a successful cycle is recorded");
    assert!(st.next_due_ms.is_some_and(|d| d > st.last_ok_ms.unwrap_or(0)), "next sync is in the future: {st:?}");
    let creates = h.mock.count("POST", "/labels");
    assert!(creates <= 2, "one create and its name-only retry, not one per change: {creates}");
}

#[tokio::test]
async fn prv_28_refused_label_creation_sets_change_aside_and_sync_continues() {
    let mut h = harness().await;
    h.until(60, |h| h.sync.status().state == SyncState::Ok).await;
    let id = "18c1a0000000a005";
    h.mock.script(Some("POST"), "/labels", 400, r#"{"error":{"code":400,"message":"Invalid label name"}}"#, None, 1000);
    h.sync.apply_local(vec![LabelOp { message_ids: vec![id.into()], add: vec!["fini/refused".into()], remove: vec![] }]);
    let new = h.mock.add_synthetic(1, "after.example");
    h.until(120, |h| h.store.message(&h.account(), &new[0]).unwrap().is_some()).await;
    assert_eq!(h.sync.status().pending, 0, "the refused change left the outbox");
    assert_ne!(h.sync.status().state, SyncState::Error { reason: String::new() });
    let r = h.sync.take_rejections();
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0].status, 400);
    assert!(r[0].message.contains("Invalid label name"), "{}", r[0].message);
}

// ---------------- labels held by name in a cached row (REQ-TRI-48) ----------------

const MARK: &str = "rows/names-checked";
const MUTED: &str = "Fini/Muted";

impl H {
    fn marked(&self) -> bool {
        self.store.saved_state(&self.account(), MARK).unwrap().is_some()
    }

    /// (by id, by name): how the row of `id` holds `Fini/Muted`.
    fn muted(&self, id: &str) -> (bool, bool) {
        let (names, row) = (self.store.label_names(&self.account()).unwrap(), self.cached_labels(id));
        (row.iter().any(|l| names.get(l).is_some_and(|n| n == MUTED)), row.iter().any(|l| l == MUTED))
    }
}

fn mute(id: &str) -> LabelOp {
    LabelOp { message_ids: vec![id.into()], add: vec![MUTED.into()], remove: vec![] }
}

/// A change waits offline over a relaunch with the label's name in the row. However it
/// ends, no name is left: the row has the id once Gmail took the change, and neither when
/// it refused it (D216), whether the rows were marked as checked before the change or not.
#[tokio::test]
async fn tri_48_a_name_in_a_row_becomes_the_id_however_its_change_ends() {
    for marked in [true, false] {
        for end in ["accepted", "label refused", "change refused"] {
            let at = format!("{end}, marked before: {marked}");
            let mut h = harness().await;
            h.until(60, |h| h.sync.status().state == SyncState::Ok).await;
            let ids: Vec<String> = h.sync.inbox().into_iter().map(|m| m.provider_message_id).collect();
            assert!(h.marked(), "no row holds a name");
            if !marked {
                h.store.save_state(&h.account(), MARK, None).unwrap();
            }
            h.mock.go_offline();
            h.sync.apply_local(vec![mute(&ids[0])]);
            h.relaunched();
            h.run(61).await;
            assert_eq!((h.muted(&ids[0]), h.marked()), ((false, true), marked), "{at}: still waiting");

            match end {
                "label refused" => h.mock.script(Some("POST"), "/labels", 400, r#"{"error":{"code":400,"message":"no"}}"#, None, 1000),
                "change refused" => h.mock.script(Some("POST"), "/messages/batchModify", 400, r#"{"error":{"code":400,"message":"no"}}"#, None, 1000),
                _ => {}
            }
            h.mock.go_online().await;
            h.run(121).await;
            assert_eq!(h.sync.status().pending, 0, "{at}");
            assert_eq!(h.sync.take_rejections().len(), usize::from(end != "accepted"), "{at}");
            if end == "label refused" {
                assert_eq!((h.muted(&ids[0]), h.marked()), ((false, false), true), "{at}: undone, so no name is left");
                // Later the label can be made, for other mail.
                h.mock.with(|s| s.clear_scripts());
                h.sync.apply_local(vec![mute(&ids[1])]);
                h.run(61).await;
                h.relaunched();
                h.run(61).await;
                assert_eq!(h.muted(&ids[1]), (true, false), "{at}: the other mail");
            }
            assert_eq!(h.muted(&ids[0]), (end == "accepted", false), "{at}");
            h.relaunched();
            h.run(31).await;
            assert!(h.marked(), "{at}: done");
        }
    }
}

/// Taking a change back out of what waits can leave the name it was written with.
#[tokio::test]
async fn tri_48_a_name_left_by_a_dropped_change_becomes_the_id() {
    let mut h = harness().await;
    h.until(60, |h| h.sync.status().state == SyncState::Ok).await;
    let id = h.sync.inbox()[0].provider_message_id.clone();
    h.sync.apply_local(vec![mute(&id)]);
    h.run(31).await;
    assert_eq!((h.muted(&id), h.marked()), ((true, false), true));
    h.mock.go_offline();
    h.sync.apply_local(vec![LabelOp { message_ids: vec![id.clone()], add: vec![], remove: vec![MUTED.into()] }]);
    h.sync.drop_waiting(fini_core::label::is_fini_name).unwrap();
    assert_eq!((h.muted(&id), h.marked()), ((false, true), false));
    h.relaunched();
    h.run(61).await;
    assert_eq!((h.muted(&id), h.marked()), ((true, false), true));
}

/// Of two accounts, the one whose label ids are not known is looked through again at the
/// next launch, and the other is not.
#[tokio::test]
async fn tri_48_rows_are_marked_as_checked_per_account_and_only_with_the_ids_known() {
    let mut h = harness().await;
    h.until(60, |h| h.sync.status().state == SyncState::Ok).await;
    let (pat, other) = (h.account(), AccountId::new("other"));
    let mut row = h.store.messages(&pat).unwrap().messages[0].clone();
    let id = row.provider_message_id.clone();
    row.mailboxes.insert(MUTED).unwrap();
    for a in [&pat, &other] {
        h.store.put_message(a, row.clone());
        h.store.save_state(a, MARK, None).unwrap();
    }
    let mut names = h.store.label_names(&pat).unwrap();
    names.insert("Label_77".into(), MUTED.into());
    h.store.set_label_names(&pat, names.clone());
    h.mock.go_offline();
    let state = |h: &H, a: &AccountId| {
        let m = h.store.message(a, &id).unwrap().unwrap().mailboxes;
        (m.contains("Label_77"), m.contains(MUTED), h.store.saved_state(a, MARK).unwrap().is_some())
    };
    for known in [false, true] {
        if known {
            h.store.set_label_names(&other, names.clone());
        }
        for a in [&pat, &other] {
            h.sync.account = a.clone();
            h.relaunched();
            h.run(61).await;
        }
        assert_eq!(state(&h, &pat), (true, false, true), "{known}");
        assert_eq!(state(&h, &other), (known, !known, known));
    }
}

// ---------------------------------------------------------------- D250

impl H {
    /// Every read of a key for which `bad` holds fails, until this is called with `None`.
    fn unreadable(&self, bad: Option<&'static str>, id: &str) {
        let key = bad.map(|b| format!("{b}{id}"));
        self.store.fail_reads(key.map(|key| Arc::new(move |k: &str| k == key) as fini_sync::store::ReadFails));
    }

    /// The rows are what Gmail has.
    fn same_as_gmail(&self, ids: &[String], at: &str) {
        for id in ids {
            let there: Vec<String> = self.mock.labels_of(id).into_iter().collect();
            assert_eq!(self.cached_labels(id), there, "{at}: {id}");
        }
    }

    fn lists(&self) -> usize {
        self.mock.count("GET", "/messages")
    }
}

/// Whichever read fails once in rounds with new mail, a star, a deletion and a change of the
/// user's: nothing of it is lost, no mail is announced twice and no first sync begins.
#[tokio::test]
async fn prv_12_a_read_that_fails_once_loses_nothing() {
    let (mut n, mut failed) = (0, true);
    while failed {
        n += 1;
        let (mut h, ids) = away(6).await;
        h.run(40).await;
        h.sync.take_new_mail();
        let lists = h.lists();
        let reads = Arc::new(AtomicUsize::new(0));
        let count = reads.clone();
        h.store.fail_reads(Some(Arc::new(move |k| !k.starts_with("write/") && count.fetch_add(1, Ordering::SeqCst) + 1 == n)));
        h.mock.external_modify(&ids[0], &["STARRED"], &["UNREAD"]);
        h.mock.external_delete(&ids[1]);
        let new = h.mock.add_synthetic(1, "new.example").remove(0);
        h.sync.apply_local(vec![h.done(&ids[2])]);
        h.run(130).await;
        h.store.fail_reads(None);
        failed = reads.load(Ordering::SeqCst) >= n;
        let at = format!("read {n}");
        h.run(1).await;
        let mut all = vec![new.clone()];
        all.extend(ids.iter().filter(|id| **id != ids[1]).cloned());
        h.same_as_gmail(&all, &at);
        assert!(!h.mock.labels_of(&ids[2]).contains("INBOX"), "{at}: the change was sent");
        // A round that ended reads the same history again: the app takes the ids as a set.
        let told: std::collections::BTreeSet<String> = h.sync.take_removed().into_iter().collect();
        assert!(!h.held(&ids[1]) && told.into_iter().eq([ids[1].clone()]), "{at}: the deletion");
        assert!(!h.sync.is_gone(&ids[1]), "{at}: and nothing of it is left");
        assert_eq!(h.sync.take_new_mail(), [new], "{at}: announced once");
        assert!(h.sync.waiting().unwrap().is_empty() && h.unlisted().is_empty(), "{at}: nothing left to do");
        assert_eq!(h.lists(), lists, "{at}: no sync from the start");
        assert_eq!(h.sync.status().state, SyncState::Ok, "{at}");
        if n > 400 {
            break;
        }
    }
    assert!((30..400).contains(&n), "{n} reads tried");
}

/// What Gmail says and the user does about a message that can't be read is kept over a
/// relaunch, and done when it can be read.
#[tokio::test]
async fn prv_12_a_message_that_cannot_be_read_is_brought_up_to_date_later() {
    for relaunch in [false, true] {
        let (mut h, ids) = away(6).await;
        h.run(40).await;
        h.sync.take_new_mail();
        let (bad, lost) = (ids[0].clone(), ids[1].clone());
        let keys = [format!("msg/{bad}"), format!("msg/{lost}"), format!("write/{bad}"), format!("write/{lost}")];
        h.store.fail_reads(Some(Arc::new(move |k| keys.iter().any(|x| x == k))));
        h.mock.external_modify(&bad, &["STARRED"], &[]);
        h.mock.external_delete(&lost);
        h.run(40).await;
        h.sync.apply_local(vec![h.done(&bad)]);
        h.run(40).await;
        assert!(!h.mock.labels_of(&bad).contains("INBOX"), "the change was sent, without the row");
        assert_eq!(h.sync.status().state, SyncState::Ok);
        assert_eq!(h.sync.take_removed(), [lost.clone()], "the window is told at once");
        assert!(h.sync.is_gone(&lost) && !h.sync.is_gone(&bad));
        assert_eq!(h.unlisted(), [bad.clone()]);
        let asked = h.asked(&bad);
        h.run(200).await;
        assert_eq!(h.asked(&bad), asked, "not asked while the answer can't be saved");
        if relaunch {
            h.relaunched();
            h.run(2).await;
            assert!(h.sync.is_gone(&lost), "known after a relaunch");
        }
        h.store.fail_reads(None);
        h.run(130).await;
        h.same_as_gmail(&[bad.clone()], "can be read again");
        assert!(!h.held(&lost) && !h.sync.is_gone(&lost));
        assert!(h.unlisted().is_empty());
        assert!(h.sync.take_new_mail().is_empty(), "neither is new");
        assert_eq!(h.store.saved_state(&h.account(), "resync/gone").unwrap(), None);
    }
}

/// While the cursor, the outbox or the progress can't be read: no sync from the start and no
/// error of Gmail's. One round shows nothing; from the second the account says that Fini
/// couldn't sync it, and it goes on by itself.
#[tokio::test]
async fn prv_12_a_cursor_that_cannot_be_read_starts_no_first_sync() {
    for key in ["cursor", "full_sync", "outbox"] {
        for relaunch in [false, true] {
            let (mut h, ids) = away(4).await;
            h.run(40).await;
            h.sync.take_new_mail();
            let lists = h.lists();
            h.unreadable(Some(key), "");
            if relaunch {
                h.relaunched();
            }
            h.mock.external_modify(&ids[0], &["STARRED"], &[]);
            let new = h.mock.add_synthetic(1, "new.example").remove(0);
            let before = h.sync.status().state.clone();
            let mut rounds = 0;
            while rounds < 1 {
                rounds += h.run(1).await.len();
            }
            assert_eq!(h.sync.status().state, before, "{key}: one bad moment shows nothing");
            rounds += h.run(95).await.len();
            assert!((3..=5).contains(&rounds), "{key}: {rounds} rounds");
            assert!(matches!(h.sync.status().state, SyncState::Stopped { .. }), "{key}: {:?}", h.sync.status().state);
            assert_eq!(h.lists(), lists, "{key}: no sync from the start");
            assert!(!h.held(&new), "{key}: nothing is taken in");
            h.unreadable(None, "");
            h.run(65).await;
            h.same_as_gmail(&[ids[0].clone(), new.clone()], key);
            assert_eq!(h.sync.take_new_mail(), [new], "{key}");
            assert_eq!((h.lists(), &h.sync.status().state), (lists, &SyncState::Ok), "{key}");
        }
    }
}

/// Label names that can't be read are asked for once and kept while Fini runs: the account
/// goes on.
#[tokio::test]
async fn prv_12_label_names_that_cannot_be_read_are_asked_for() {
    let (mut h, ids) = away(4).await;
    h.run(40).await;
    h.sync.take_new_mail();
    let (lists, names) = (h.lists(), h.store.label_names(&h.account()).unwrap());
    h.unreadable(Some("labels"), "");
    h.relaunched();
    let asked = h.mock.count("GET", "/labels");
    h.mock.external_modify(&ids[0], &["STARRED"], &[]);
    let new = h.mock.add_synthetic(1, "new.example").remove(0);
    h.run(95).await;
    assert_eq!(h.mock.count("GET", "/labels"), asked + 1, "once");
    assert_eq!(h.store.label_names(&h.account()).unwrap(), names);
    h.same_as_gmail(&[ids[0].clone(), new.clone()], "goes on");
    assert_eq!(h.sync.take_new_mail(), [new]);
    assert_eq!((h.lists(), &h.sync.status().state), (lists, &SyncState::Ok));
}

/// A row that is read and not understood, another version's, is there: it is not new mail,
/// and it is asked for when something changes in it.
#[tokio::test]
async fn prv_12_a_row_that_is_not_understood_is_asked_for_again() {
    let (mut h, ids) = away(4).await;
    h.run(40).await;
    h.sync.take_new_mail();
    h.unreadable(Some("old/"), &ids[0]);
    h.mock.external_modify(&ids[0], &["STARRED"], &[]);
    let asked = h.asked(&ids[0]);
    h.run(100).await;
    assert_eq!(h.asked(&ids[0]), asked + 1);
    h.unreadable(None, "");
    h.same_as_gmail(&ids[..1], "the answer replaced it");
    assert!(h.sync.take_new_mail().is_empty() && h.unlisted().is_empty());
}

/// In the store on disk: what is not understood counts as not there, a waiting change that
/// is not understood stays in its place while the others go on, and names on a damaged page
/// are kept while the store is open.
#[test]
fn prv_12_the_store_tells_not_understood_from_not_read() {
    let tmp = tempfile::tempdir().unwrap();
    let secrets = fini_core::secret::MemorySecretStore::new();
    let paths = || fini_store::StorePaths { data_dir: tmp.path().join("d"), cache_dir: tmp.path().join("c") };
    let open = || fini_store::Store::open(paths(), &secrets).unwrap();
    let a = AccountId::new("pat");
    let s = open();
    for key in ["sync.cursor", "sync.full_sync", "sync.labels", "sync.msg:x"] {
        s.put_state(&a, key, b"[from another version").unwrap();
    }
    assert!(matches!((s.cursor(&a), s.full_sync(&a), SyncStore::message(&s, &a, "x")), (Ok(None), Ok(None), Ok(None))));
    assert_eq!(s.held(&a, "x"), Ok(true));
    // Of the names it says so: without them mail would be loaded without its class.
    assert!(s.label_names(&a).is_err());
    s.set_label_names(&a, Default::default());
    assert_eq!(s.label_names(&a), Ok(Default::default()), "asked for");
    assert!(s.messages(&a).unwrap().incomplete);
    let op = |id: &str| fini_sync::store::QueuedOp { op: LabelOp { message_ids: vec![id.into()], add: vec!["STARRED".into()], remove: vec![] }, unchanged: vec![], refused: None };
    s.enqueue(&a, op("m1")).unwrap();
    s.outbox_push(&a, b"[from another version", 0).unwrap();
    s.enqueue(&a, op("m2")).unwrap();
    let known: Vec<String> = SyncStore::outbox(&s, &a).unwrap().into_iter().flat_map(|e| e.queued.op.message_ids).collect();
    assert_eq!((known, fini_store::Store::outbox(&s, &a).unwrap().len()), (vec!["m1".to_string(), "m2".into()], 3));

    let names = std::collections::HashMap::from([("Label_1".to_string(), "Work".to_string())]);
    s.put_states(&a, (0..40).map(|i| (format!("other{i:02}"), Some(vec![b'x'; 900]))).collect()).unwrap();
    s.put_state(&a, "sync.labels", &[&serde_json::to_vec(&names).unwrap()[..], &[b' '; 3000]].concat()).unwrap();
    let pages: Vec<usize> = s.read(|c| Ok(c.prepare("SELECT pageno FROM dbstat WHERE name='account_state' AND pagetype='leaf'")?.query_map([], |r| r.get::<_, i64>(0))?.map(|p| p.unwrap() as usize).collect())).unwrap();
    drop(s);
    let flip = |page: usize| {
        let mut b = std::fs::read(paths().db()).unwrap();
        b[(page - 1) * 4096 + 2000] ^= 0xff;
        std::fs::write(paths().db(), b).unwrap();
    };
    let page = pages.into_iter().find(|p| {
        flip(*p);
        let bad = open().label_names(&a).is_err();
        if !bad {
            flip(*p);
        }
        bad
    });
    let page = page.expect("the page of the names");
    let s = open();
    assert!(s.label_names(&a).is_err());
    let newer = std::collections::HashMap::from([("Label_1".to_string(), "Office".to_string())]);
    s.set_label_names(&a, newer.clone());
    assert_eq!(s.label_names(&a), Ok(newer), "kept");
    drop(s);
    assert!(open().label_names(&a).is_err(), "only while it is open");
    flip(page);
    assert_eq!(open().label_names(&a), Ok(names));
}

/// Label names that can't be saved are kept until Fini quits, also where the store can
/// still be read: with what is there not understood, or older.
#[tokio::test]
async fn prv_12_label_names_that_cannot_be_saved_are_kept() {
    let (h, ids) = away(1).await;
    let long = MessageMeta { delivered_to: vec!["x".repeat(50_000)], ..h.store.message(&h.account(), &ids[0]).unwrap().unwrap() };
    let tmp = tempfile::tempdir().unwrap();
    let secrets = fini_core::secret::MemorySecretStore::new();
    let paths = || fini_store::StorePaths { data_dir: tmp.path().join("d"), cache_dir: tmp.path().join("c") };
    let open = || fini_store::Store::open(paths(), &secrets);
    let a = AccountId::new("pat");
    let older = std::collections::HashMap::from([("Label_1".to_string(), "Work".to_string())]);
    // So many that they need the store's free pages.
    let newer: std::collections::HashMap<String, String> = (0..2000).map(|i| (format!("Label_{i}"), format!("Name {i}"))).collect();
    for understood in [false, true] {
        let s = open().unwrap();
        s.put_state(&a, "big", &[b'x'; 200_000]).unwrap();
        let stored = if understood { serde_json::to_vec(&older).unwrap() } else { b"[from another version".to_vec() };
        s.put_state(&a, "sync.labels", &stored).unwrap();
        s.delete_state(&a, "big").unwrap();
        drop(s);
        let whole = std::fs::read(paths().db()).unwrap();
        // The first free page is damaged: what is there can be read, and nothing is saved.
        let damaged = (1..whole.len() / 4096).find(|page| {
            let mut b = whole.clone();
            b[page * 4096 + 2000] ^= 0xff;
            std::fs::write(paths().db(), &b).unwrap();
            let fails = open().is_ok_and(|s| s.get_state(&a, "sync.labels").is_ok_and(|v| v.is_some()) && s.put_state(&a, "big", &[b'x'; 50_000]).is_err());
            std::fs::write(paths().db(), if fails { &b } else { &whole }).unwrap();
            fails
        });
        assert!(damaged.is_some(), "a page that only writing needs");
        let s = open().unwrap();
        assert_eq!(s.label_names(&a).ok(), understood.then(|| older.clone()));
        s.set_label_names(&a, newer.clone());
        assert_eq!(s.get_state(&a, "sync.labels").unwrap(), Some(stored), "not saved");
        // The store says so of a message and of a change.
        let big = fini_sync::store::QueuedOp { op: LabelOp { message_ids: vec!["m".repeat(50_000)], add: vec![], remove: vec![] }, unchanged: vec![], refused: None };
        assert!(s.enqueue(&a, big).is_err());
        assert!(!SyncStore::put_message(&s, &a, long.clone()));
        assert_eq!(s.label_names(&a), Ok(newer.clone()), "kept, understood {understood}");
        drop(s);
        std::fs::write(paths().db(), &whole).unwrap();
        let s = open().unwrap();
        s.set_label_names(&a, newer.clone());
        drop(s);
        assert_eq!(open().unwrap().label_names(&a), Ok(newer.clone()), "saved");
    }
}

/// The history says a change once. What it says of a message that can't be read is saved
/// before the cursor moves on: a stop in between loses nothing.
#[tokio::test]
async fn prv_12_a_change_to_unreadable_mail_is_saved_before_the_cursor() {
    use futures::FutureExt as _;
    let (mut h, ids) = away(4).await;
    h.run(40).await;
    let cursor = h.store.cursor(&h.account()).unwrap();
    let keys = [format!("msg/{}", ids[0]), format!("write/{}", ids[0])];
    h.store.fail_reads(Some(Arc::new(move |k| keys.iter().any(|x| x == k))));
    h.mock.external_modify(&ids[0], &["STARRED"], &[]);
    h.store.panic_in(Some("save_states"));
    h.clock.advance(DEFAULT_POLL_MS);
    let stopped = std::panic::AssertUnwindSafe(h.sync.tick()).catch_unwind().await;
    assert!(stopped.is_err(), "it stopped while it saved");
    h.store.panic_in(None);
    assert_eq!(h.store.cursor(&h.account()).unwrap(), cursor);
    h.relaunched();
    h.run(40).await;
    assert_ne!(h.store.cursor(&h.account()).unwrap(), cursor);
    h.store.fail_reads(None);
    h.run(130).await;
    h.same_as_gmail(&ids[..1], "after a stop");
}

/// What Gmail said of a message and could not be saved is asked for again, also after a
/// relaunch: a change, new mail, and mail a first sync or a resync lists.
#[tokio::test]
async fn prv_12_a_row_that_cannot_be_saved_is_asked_for_again() {
    for by in ["the history", "a first sync", "a resync"] {
        for relaunch in [false, true] {
            let at = format!("{by}, relaunch {relaunch}");
            let (mut h, ids) = away(4).await;
            h.run(40).await;
            h.sync.take_new_mail();
            let new = h.mock.add_synthetic(5, "example.net").into_iter().find(|id| !ids.contains(id)).unwrap();
            let keys = [format!("write/{}", ids[0]), format!("write/{new}")];
            h.store.fail_reads(Some(Arc::new(move |k| keys.iter().any(|x| x == k))));
            h.mock.external_modify(&ids[0], &["STARRED"], &[]);
            match by {
                "a first sync" => h.store.set_cursor(&h.account(), None),
                "a resync" => h.back().await,
                _ => {}
            }
            h.run(40).await;
            assert_eq!(h.sync.status().state, SyncState::Ok, "{at}: the others go on");
            assert!(!h.held(&new), "{at}");
            h.mock.clear_requests();
            h.run(300).await;
            assert!((1..=6).contains(&h.asked(&new)), "{at}: once a minute, not {} times", h.asked(&new));
            if relaunch {
                h.relaunched();
                h.run(1).await;
            }
            h.store.fail_reads(None);
            h.run(130).await;
            assert!(h.held(&new), "{at}: new mail is here");
            if by != "a first sync" {
                h.same_as_gmail(&ids[..1], &at);
            }
            h.mock.clear_requests();
            h.run(200).await;
            assert_eq!(h.asked(&new), 0, "{at}: done");
        }
    }
}

/// A resync finds two new messages, one of which can't be saved, and the list of such mail
/// can't be saved in that round: both are new mail afterwards.
#[tokio::test]
async fn prv_13_new_mail_of_a_resync_stays_new_when_nothing_can_be_noted() {
    let (mut h, _) = away(3).await;
    h.run(40).await;
    h.sync.take_new_mail();
    let new = h.mock.add_synthetic(2, "new.example");
    let key = format!("write/{}", new[1]);
    h.store.fail_reads(Some(Arc::new(move |k| k == key)));
    h.mock.expire_history();
    h.clock.advance(DEFAULT_POLL_MS);
    h.store.fail_state_writes(Some("resync/unlisted"));
    h.sync.tick().await;
    assert!(h.held(&new[0]) && !h.held(&new[1]));
    h.store.fail_state_writes(None);
    h.store.fail_reads(None);
    h.run(130).await;
    assert!(h.held(&new[1]));
    let told: std::collections::BTreeSet<String> = h.sync.take_new_mail().into_iter().collect();
    assert_eq!(told, new.into_iter().collect());
}

/// A message that could not be saved and is deleted at Gmail is not asked for any more.
#[tokio::test]
async fn prv_12_deleted_mail_that_was_never_saved_is_not_asked_for() {
    let (mut h, _) = away(2).await;
    h.run(40).await;
    let new = h.mock.add_synthetic(1, "new.example").remove(0);
    let key = format!("write/{new}");
    h.store.fail_reads(Some(Arc::new(move |k| k == key)));
    h.run(32).await;
    h.mock.external_delete(&new);
    h.run(31).await;
    h.mock.clear_requests();
    h.run(200).await;
    assert_eq!(h.asked(&new), 0);
}

/// A change that is undone, taken back or given its label's id, and whose row can't be
/// saved then: the row is brought up to date later.
#[tokio::test]
async fn plt_16_a_row_that_cannot_be_saved_is_put_right_later() {
    for case in ["refused", "taken back", "the label's id"] {
        let (mut h, ids) = away(2).await;
        h.run(40).await;
        h.mock.go_offline();
        h.sync.apply_local(vec![mute(&ids[0])]);
        assert_eq!(h.muted(&ids[0]), (false, true), "{case}");
        let key = format!("write/{}", ids[0]);
        h.store.fail_reads(Some(Arc::new(move |k| k == key)));
        match case {
            "refused" => h.mock.script(Some("POST"), "/labels", 400, r#"{"error":{"code":400,"message":"Invalid label name"}}"#, None, 1000),
            "taken back" => h.sync.drop_waiting(fini_core::label::is_fini_name).unwrap(),
            _ => {}
        }
        h.mock.go_online().await;
        h.run(121).await;
        assert_eq!(h.sync.status().pending, 0, "{case}");
        assert_eq!(h.muted(&ids[0]), (false, true), "{case}: it could not be saved");
        h.store.fail_reads(None);
        h.run(130).await;
        h.same_as_gmail(&ids[..1], case);
    }
}

/// The label's id could not be saved in the row just when the label was made: it is asked
/// for again, and no name is left.
#[tokio::test]
async fn tri_48_a_name_in_a_row_that_cannot_be_saved_once_becomes_the_id() {
    let (mut h, ids) = away(2).await;
    h.run(40).await;
    h.mock.go_offline();
    h.sync.apply_local(vec![mute(&ids[0])]);
    let (key, once) = (format!("write/{}", ids[0]), AtomicUsize::new(0));
    h.store.fail_reads(Some(Arc::new(move |k| k == key && once.fetch_add(1, Ordering::SeqCst) == 0)));
    h.mock.go_online().await;
    h.run(200).await;
    assert_eq!(h.muted(&ids[0]), (true, false));
}

/// If not even the list of them can be saved, the history is asked for the same again.
#[tokio::test]
async fn prv_12_the_cursor_waits_while_nothing_can_be_saved() {
    use futures::FutureExt as _;
    let (mut h, ids) = away(4).await;
    h.run(40).await;
    let cursor = h.store.cursor(&h.account()).unwrap();
    let key = format!("write/{}", ids[0]);
    h.store.fail_reads(Some(Arc::new(move |k| k == key)));
    h.mock.external_modify(&ids[0], &["STARRED"], &[]);
    h.store.panic_in(Some("save_states"));
    h.clock.advance(DEFAULT_POLL_MS);
    assert!(std::panic::AssertUnwindSafe(h.sync.tick()).catch_unwind().await.is_err());
    h.store.panic_in(None);
    assert_eq!(h.store.cursor(&h.account()).unwrap(), cursor);
    h.store.fail_reads(None);
    h.relaunched();
    h.run(40).await;
    h.same_as_gmail(&ids[..1], "asked again");
}

/// A change the outbox does not take changes nothing here, and its caller is told.
#[tokio::test]
async fn plt_16_a_change_the_outbox_does_not_take_is_not_made() {
    let (mut h, ids) = away(2).await;
    h.store.fail_pushes(true);
    let before = h.cached_labels(&ids[0]);
    assert!(h.sync.apply_local(vec![h.done(&ids[0])])[0].is_err());
    assert_eq!((h.cached_labels(&ids[0]), h.sync.status().pending), (before, 0));
    h.store.fail_pushes(false);
    assert!(h.sync.apply_local(vec![h.done(&ids[0])])[0].is_ok());
}

/// A resync does not take a message that can't be read for new, and asks for it later.
#[tokio::test]
async fn prv_13_a_resync_knows_mail_that_cannot_be_read() {
    let (mut h, ids) = away(6).await;
    h.run(40).await;
    h.sync.take_new_mail();
    let keys = [format!("msg/{}", ids[0]), format!("write/{}", ids[0])];
    h.store.fail_reads(Some(Arc::new(move |k| keys.iter().any(|x| x == k))));
    h.mock.external_modify(&ids[0], &["STARRED"], &[]);
    h.back().await;
    h.run(40).await;
    assert!(h.sync.take_new_mail().is_empty(), "known mail");
    assert_eq!(h.unlisted(), [ids[0].clone()]);
    h.unreadable(None, "");
    h.run(100).await;
    h.same_as_gmail(&ids[..1], "can be read again");
}

/// What is still to be done and can't be read at the start is not written over.
#[tokio::test]
async fn prv_13_a_list_that_cannot_be_read_is_kept() {
    let (mut h, ids) = away(6).await;
    h.run(40).await;
    let list = serde_json::to_vec(&ids[..1]).unwrap();
    h.store.save_state(&h.account(), "resync/unlisted", Some(&list)).unwrap();
    h.mock.external_delete(&ids[0]);
    h.unreadable(Some("saved/"), "resync/unlisted");
    h.relaunched();
    h.sync.ask_again([ids[1].clone()]);
    h.run(10).await;
    h.unreadable(None, "");
    assert_eq!(h.unlisted(), ids[..1], "as it was");
    h.run(60).await;
    assert!(h.asked(&ids[1]) > 0 && !h.held(&ids[0]), "both were asked for");
}

/// Only Fini's own labels are made at Gmail. Another label by a name or an id that Gmail
/// does not have is looked for once; to add it is refused, and there is nothing to take off.
#[tokio::test]
async fn tri_51_a_label_that_is_not_finis_is_never_made() {
    let mut h = harness().await;
    h.until(60, |h| h.sync.status().state == SyncState::Ok).await;
    h.mock.clear_requests();
    let id = "18c1a0000000a002";
    let op = |add: &[&str], remove: &[&str]| {
        let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        LabelOp { message_ids: vec![id.into()], add: v(add), remove: v(remove) }
    };
    h.sync.apply_local(vec![op(&["Gone"], &["INBOX"]), op(&["Label_404"], &[]), op(&[], &["Label_405"]), op(&["STARRED"], &["Label_406"]), op(&["Fini/Done"], &[]), op(&["Clients/Acme"], &[])]);
    h.run(31).await;
    let refused = h.sync.take_rejections();
    assert_eq!(refused.iter().map(|r| (r.op.add[0].as_str(), r.status)).collect::<Vec<_>>(), [("Gone", 404), ("Label_404", 404)]);
    assert_eq!(h.sync.status().pending, 0);
    let there = h.mock.labels_of(id);
    assert!(there.contains("INBOX"), "a refused change is refused whole: {there:?}");
    assert!(there.contains("STARRED") && there.contains("Label_1"), "{there:?}");
    let made: Vec<String> = h.mock.requests().into_iter().filter(|r| r.method == "POST" && r.path.ends_with("/labels")).map(|r| r.body).collect();
    assert!(!made.is_empty() && made.iter().all(|b| b.contains("Fini")), "{made:?}");
    assert!(h.mock.count("GET", "/labels") <= 2, "looked for once, not once per change");
}

// ---------------- A press does not wait for the poll (D246) ----------------

const MAIL: &str = "18c1a0000000a005";

/// Synced, the next poll 30 s away, and no request counted yet.
async fn synced() -> H {
    let mut h = harness().await;
    h.sync.tick().await;
    assert_eq!(h.sync.status().state, SyncState::Ok);
    h.mock.clear_requests();
    h
}

impl H {
    fn press(&mut self, op: LabelOp) {
        self.sync.apply_local(vec![op]);
        self.sync.send_soon();
    }

    fn calls(&self) -> Vec<String> {
        self.mock.requests().into_iter().map(|r| format!("{} {}", r.method, r.path.rsplit('/').next().unwrap())).collect()
    }

    fn undone(&self, id: &str) -> LabelOp {
        LabelOp { message_ids: vec![id.into()], add: vec!["INBOX".into()], remove: vec![] }
    }
}

#[tokio::test]
async fn tri_24_a_press_is_sent_a_second_later_and_nothing_else_is_asked() {
    let mut h = synced().await;
    let poll = h.sync.next_due_ms();
    h.press(h.done(MAIL));
    h.sync.tick().await;
    assert!(h.calls().is_empty(), "another press may follow");
    assert!(h.run(1).await.is_empty(), "no cycle");
    assert_eq!(h.calls(), ["POST batchModify"]);
    assert!(!h.mock.labels_of(MAIL).contains("INBOX"));
    assert_eq!(h.sync.status().pending, 0);
    assert_eq!(h.sync.next_due_ms(), poll, "the poll stays where it was");
    h.run(10).await;
    assert_eq!(h.calls().len(), 1, "sent once");
    // What nobody pressed waits for the poll.
    h.sync.apply_local(vec![h.undone(MAIL)]);
    h.run(10).await;
    assert_eq!(h.calls().len(), 1);
}

/// One of the person's own labels: Gmail's list of labels is read first, and no mail (D229).
#[tokio::test]
async fn tri_24_a_label_is_sent_a_second_after_the_press_too() {
    let mut h = synced().await;
    let round = h.sync.next_due_ms();
    h.press(LabelOp { message_ids: vec![MAIL.into()], add: vec!["Label_2".into()], remove: vec![] });
    h.run(1).await;
    assert_eq!(h.calls(), ["GET labels", "POST batchModify"]);
    assert!(h.mock.labels_of(MAIL).contains("Label_2"));
    assert_eq!((h.sync.status().pending, h.sync.next_due_ms()), (0, round));
}

#[tokio::test]
async fn tri_24_presses_in_a_row_go_together_and_wait_four_seconds_at_most() {
    let mut h = synced().await;
    let star = |id: &str| LabelOp { message_ids: vec![id.into()], add: vec!["STARRED".into()], remove: vec![] };
    let mut sent_at = None;
    for s in 0..8u64 {
        for half in 0..2 {
            h.press(star(["18c1a0000000a002", MAIL][half]));
            h.clock.advance(500);
        }
        h.sync.tick().await;
        if sent_at.is_none() && !h.calls().is_empty() {
            sent_at = Some(s + 1);
        }
    }
    assert_eq!(sent_at, Some(4), "seconds after the first press");
    assert_eq!(h.calls(), ["POST batchModify"; 2], "one request for each four seconds");
}

#[tokio::test]
async fn tri_24_an_undo_right_after_goes_out_behind_the_change() {
    // The Undo comes before the send, or right after it.
    for (between, together) in [(0, true), (2, false)] {
        let mut h = synced().await;
        h.press(h.done(MAIL));
        h.run(between).await;
        assert_eq!(h.calls().is_empty(), together);
        h.press(h.undone(MAIL));
        h.run(2).await;
        assert_eq!(h.calls(), ["POST batchModify"; 2]);
        assert!(h.mock.labels_of(MAIL).contains("INBOX"), "the Undo is the last word");
        h.run(40).await;
        assert!(h.mock.labels_of(MAIL).contains("INBOX"));
        assert!(h.cached_labels(MAIL).contains(&"INBOX".to_string()));
    }
}

#[tokio::test]
async fn tri_24_a_press_shortens_no_wait() {
    // Refused as too much: the next request comes after Gmail's 20 s.
    let mut h = synced().await;
    h.mock.script(Some("POST"), "batchModify", 429, fixtures::ERROR_429, Some(20), 1);
    h.press(h.done(MAIL));
    h.run(1).await;
    assert_eq!(h.calls().len(), 1);
    let until = h.sync.next_due_ms();
    assert!(until >= h.clock.now_ms() + 20_000 && h.sync.status().catching_up, "waits as after any refusal");
    while h.clock.now_ms() + 1000 < until {
        h.press(h.done(MAIL));
        h.run(1).await;
        assert_eq!(h.calls().len(), 1, "at {}", h.clock.now_ms() - T0);
        assert_eq!(h.sync.next_due_ms(), until);
    }
    h.run(2).await;
    assert_eq!(h.sync.status().pending, 0);

    // Offline: the failed send changes nothing about the poll that was to come.
    let mut h = synced().await;
    let poll = h.sync.next_due_ms();
    h.mock.go_offline();
    h.press(h.done(MAIL));
    h.run(1).await;
    assert_eq!((&h.sync.status().state, h.sync.next_due_ms()), (&SyncState::Offline, poll));
    h.mock.go_online().await;
    h.mock.clear_requests();
    while h.clock.now_ms() + 1000 < poll {
        h.press(h.done(MAIL));
        h.run(1).await;
        assert!(h.calls().is_empty());
    }
    h.run(2).await;
    assert_eq!(h.sync.status().pending, 0, "sent with the poll");
}

/// A press sends under Manually too, and asks for no mail; neither time moves (D247).
#[tokio::test]
async fn set_21_a_press_is_sent_a_second_later_at_every_interval() {
    for ms in [300_000, NEVER_MS] {
        let mut h = manually().await;
        h.sync.set_poll_interval_ms(ms);
        h.run(7).await;
        h.mock.clear_requests();
        let (round, next, synced) = (h.sync.next_due_ms(), h.sync.status().next_due_ms, h.sync.status().last_ok_ms);
        h.press(h.done(MAIL));
        h.run(1).await;
        assert_eq!(h.calls(), ["POST batchModify"], "{ms}");
        assert_eq!((h.sync.next_due_ms(), h.sync.status().next_due_ms, h.sync.status().last_ok_ms), (round, next, synced), "{ms}");
        assert_eq!(next.is_none(), ms == NEVER_MS);
        assert!(h.sync.unread_since_send(), "a stale answer can still come");
        h.run(60).await;
        assert_eq!(h.calls().len(), 1, "{ms}: nothing more");
    }
}

/// An outbox that can't be read at a press is no error yet: the rounds find out (D254).
#[tokio::test]
async fn tri_24_an_outbox_that_cannot_be_read_at_a_press_waits_for_the_round() {
    let mut h = synced().await;
    let round = h.sync.next_due_ms();
    h.press(h.done(MAIL));
    h.unreadable(Some("outbox"), "");
    h.run(3).await;
    assert!(h.calls().is_empty());
    assert_eq!((&h.sync.status().state, h.sync.next_due_ms()), (&SyncState::Ok, round));
    h.run(28).await;
    assert_eq!(h.sync.status().state, SyncState::Ok, "one bad round shows nothing");
    h.unreadable(None, "");
    h.run(31).await;
    assert_eq!((&h.sync.status().state, h.sync.status().pending), (&SyncState::Ok, 0));
    assert!(!h.mock.labels_of(MAIL).contains("INBOX"));
}

/// An error that lasts, and a sign-in that ended, keep their times too.
#[tokio::test]
async fn tri_24_a_press_sends_nothing_from_an_account_in_trouble() {
    for (status, body) in [(500, "{}"), (403, r#"{"error":{"code":403,"message":"no","errors":[{"reason":"domainPolicy"}]}}"#)] {
        let mut h = synced().await;
        h.mock.script(Some("GET"), "/history", status, body, None, 100);
        h.run(31).await;
        assert_ne!(h.sync.status().state, SyncState::Ok, "{status}");
        h.mock.clear_requests();
        let due = h.sync.next_due_ms();
        for _ in 0..5 {
            h.press(h.done(MAIL));
            h.run(1).await;
        }
        assert!(h.calls().is_empty(), "{status}: {:?}", h.calls());
        assert_eq!(h.sync.next_due_ms(), due);
    }
}
