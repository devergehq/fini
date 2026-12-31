//! fini-sync over the real SQLCipher store (`impl SyncStore for fini_store::Store`), the
//! sync-time local DKIM/DMARC verification (REQ-SEC-14), the Google revoke on removal
//! (REQ-SEC-28) and per-operation rejections. Network: the local mock on 127.0.0.1 only;
//! DNS: a fake `TxtSource` that counts queries.

use fini_core::secret::MemorySecretStore;
use fini_core::wipe::RevokeOutcome;
use fini_core::{SecretStore, SecretValue};
use fini_gmail::mock::{MockGmail, MockMessage};
use fini_mime::authres::AuthStatus;
use fini_mime::headers::parse_header_section;
use fini_mime::localauth::{LocalAuthResult, TxtSource};
use fini_mime::metadata::{Method, MetadataPanel, ProviderFacts};
use fini_provider::model::LabelOp;
use fini_provider::trust_boundary::trust_rule;
use fini_provider::{AccountId, ProviderKind};
use fini_store::{Store, StorePaths};
use fini_sync::store::SyncStore;
use fini_sync::test_support::{NoBrowser, MOCK_CLIENT_ID, MOCK_CLIENT_SECRET};
use fini_sync::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const T0: u64 = 1_765_400_000_000;

struct Env {
    _tmp: tempfile::TempDir,
    paths: StorePaths,
    secrets: Arc<MemorySecretStore>,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let paths = StorePaths { data_dir: tmp.path().join("Application Support/Fini"), cache_dir: tmp.path().join("Caches/Fini") };
    Env { _tmp: tmp, paths, secrets: Arc::new(MemorySecretStore::new()) }
}

/// Opens the store (a launch) and builds the account's engine over it.
fn launch(e: &Env, mock: &MockGmail, clock: &Arc<ManualClock>, dns: Option<SharedTxtSource>) -> (Arc<Store>, AccountSync) {
    let store = Arc::new(Store::open(e.paths.clone(), &*e.secrets).unwrap());
    let account = AccountId::new("pat");
    let (provider, auth) = google_account(GoogleAccountSpec {
        account: account.clone(),
        address: "pat@example.com".into(),
        client_id: MOCK_CLIENT_ID.into(),
        client_secret: MOCK_CLIENT_SECRET.into(),
        origin: GoogleOrigin::Local(mock.origin()),
        secrets: e.secrets.clone(),
        opener: Arc::new(NoBrowser),
        clock: clock.clone(),
        calendar_granted: false,
    })
    .unwrap();
    let mut sync = AccountSync::new(account, "pat@example.com", provider, store.clone(), auth, clock.clone());
    if let Some(d) = dns {
        sync = sync.with_local_auth(d);
    }
    (store, sync)
}

async fn mock_with_token(e: &Env) -> Arc<MockGmail> {
    let mock = MockGmail::start().await;
    mock.register_client(MOCK_CLIENT_ID, MOCK_CLIENT_SECRET);
    let rt = mock.issue_refresh_token(MOCK_CLIENT_ID);
    e.secrets.put(&google_refresh_token_key(&AccountId::new("pat")), &SecretValue::from(rt.as_str())).unwrap();
    mock
}

async fn run(sync: &mut AccountSync, clock: &ManualClock, secs: u64) {
    for _ in 0..secs {
        clock.advance(1000);
        sync.tick().await;
    }
}

fn done(id: &str) -> LabelOp {
    LabelOp { message_ids: vec![id.into()], add: vec![], remove: vec!["INBOX".into()] }
}

// ---------------- REQ-PLT-16 ----------------

/// REQ-PLT-16 over the SQLCipher store: Done on 5 messages offline applies at once and
/// shows "Offline · 5 pending"; Fini quits and relaunches still offline, and the 5
/// operations are still queued (in the store, not in memory) and the list still reflects
/// them; on reconnect they replay and Gmail shows the 5 without INBOX within 60 s.
#[tokio::test]
async fn plt_16_label_outbox_survives_relaunch_through_sync_over_store() {
    let e = env();
    let mock = mock_with_token(&e).await;
    let clock = ManualClock::new(T0);
    let a = AccountId::new("pat");
    let five: Vec<String>;
    {
        let (store, mut sync) = launch(&e, &mock, &clock, None);
        sync.tick().await;
        five = sync.inbox().iter().take(5).map(|m| m.provider_message_id.clone()).collect();
        assert_eq!(five.len(), 5);
        // The views' core rows were written with the sync cache.
        assert!(store.message(&a, &five[0].as_str().into()).unwrap().is_some());
        mock.go_offline();
        run(&mut sync, &clock, 61).await;
        assert_eq!(sync.status().state, SyncState::Offline);
        let before = sync.inbox().len();
        sync.apply_local(five.iter().map(|i| done(i)).collect());
        assert_eq!(sync.inbox().len(), before - 5);
        assert_eq!(sync.status().status_line(), "Offline · 5 pending");
    } // quit: engine and store dropped, writer.lock released
    let (store, mut sync) = launch(&e, &mock, &clock, None);
    assert_eq!(SyncStore::outbox(&*store, &a).len(), 5, "outbox survived relaunch");
    assert_eq!(sync.status().pending, 5);
    assert!(five.iter().all(|i| !sync.inbox().iter().any(|m| &m.provider_message_id == i)), "local Done survived relaunch");
    assert!(store.cursor(&a).is_some(), "cursor survived relaunch");
    assert!(!store.label_names(&a).is_empty(), "label names survived relaunch");
    mock.go_online().await;
    let mut took = 0;
    while !five.iter().all(|i| !mock.labels_of(i).contains("INBOX")) {
        assert!(took <= 60, "not replayed within 60 s");
        clock.advance(1000);
        sync.tick().await;
        took += 1;
    }
    assert_eq!(sync.status().pending, 0);
    assert!(SyncStore::outbox(&*store, &a).is_empty());
    // An incremental sync over the durable store converges with Gmail.
    run(&mut sync, &clock, 61).await;
    assert!(five.iter().all(|i| !store.message(&a, &i.as_str().into()).unwrap().unwrap().labels.iter().any(|l| l.name() == "INBOX")));
}

/// One refused operation (a 4xx) no longer blocks the queue: it is acknowledged, reported
/// for revert, and the rest replay.
#[tokio::test]
async fn plt_16_refused_operation_is_reported_and_the_rest_replay() {
    let e = env();
    let mock = mock_with_token(&e).await;
    let clock = ManualClock::new(T0);
    let (store, mut sync) = launch(&e, &mock, &clock, None);
    sync.tick().await;
    let ids: Vec<String> = sync.inbox().iter().take(2).map(|m| m.provider_message_id.clone()).collect();
    sync.apply_local(vec![done(&ids[0]), LabelOp { message_ids: vec![ids[1].clone()], add: vec!["STARRED".into()], remove: vec![] }]);
    // The batch and then the first single replay are refused.
    let refused = r#"{"error":{"code":400,"message":"Invalid label","status":"INVALID_ARGUMENT"}}"#;
    mock.script(Some("POST"), "batchModify", 400, refused, None, 2);
    run(&mut sync, &clock, 31).await;
    let r = sync.take_rejections();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].op, done(&ids[0]));
    assert_eq!(r[0].status, 400);
    assert!(sync.take_rejections().is_empty(), "reported once");
    assert!(SyncStore::outbox(&*store, &AccountId::new("pat")).is_empty());
    assert!(mock.labels_of(&ids[1]).contains("STARRED"), "the rest replayed");
    assert_eq!(sync.status().pending, 0);
}

// ---------------- REQ-SEC-14 ----------------

const ED_SEED: &str = "nWGxne/9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A=";
const ED_PUB: &str = "11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=";

fn signed(body: &str) -> String {
    use base64::Engine;
    use mail_auth::crypto::Ed25519Key;
    use mail_auth::headers::HeaderWriter;
    use mail_auth::dkim::DkimSigner;
    let b64 = base64::engine::general_purpose::STANDARD;
    let key = Ed25519Key::from_seed_and_public_key(&b64.decode(ED_SEED).unwrap(), &b64.decode(ED_PUB).unwrap()).unwrap();
    let unsigned = format!(
        "From: Billing <billing@newsender.example>\r\nTo: pat@example.com\r\nSubject: Invoice 42\r\nMessage-ID: <inv42@newsender.example>\r\nDate: Tue, 08 Dec 2026 09:14:00 -0800\r\n\r\n{body}"
    );
    let sig = DkimSigner::from_key(key).domain("newsender.example").selector("ed1").headers(["From", "To", "Subject"]).sign(unsigned.as_bytes()).unwrap();
    format!("{}{}", sig.to_header(), unsigned)
}

/// What Gmail stores: its boundary hop and verdict (dkim=pass, computed before the body was
/// altered in this fixture) on top of what the sender wrote.
fn as_delivered(signed: &str) -> String {
    let hop = trust_hop();
    format!(
        "Received: from mail.newsender.example (mail.newsender.example. [198.51.100.7])\r\n        by {hop} with ESMTPS id z;\r\n        Tue, 08 Dec 2026 09:14:03 -0800 (PST)\r\nReceived-SPF: pass (domain of billing@newsender.example designates 198.51.100.7) client-ip=198.51.100.7;\r\nAuthentication-Results: {hop};\r\n       dkim=pass header.i=@newsender.example header.s=ed1 header.b=AAAA;\r\n       spf=pass smtp.mailfrom=billing@newsender.example;\r\n       dmarc=pass (p=REJECT sp=REJECT dis=NONE) header.from=newsender.example\r\n{signed}"
    )
}

/// The Gmail boundary host, from the trust-boundary table (the one place that names it).
fn trust_hop() -> String {
    match fini_provider::trust_boundary::trust_boundary(ProviderKind::Gmail).inbound_boundary {
        fini_provider::trust_boundary::BoundaryHost::Exact(h) => h,
        other => panic!("{other:?}"),
    }
}

/// A DNS stand-in that logs every TXT query (REQ-SEC-14's "DNS query logging").
struct LoggingDns {
    map: HashMap<String, Vec<String>>,
    log: std::sync::Mutex<Vec<String>>,
    count: AtomicUsize,
}

impl TxtSource for LoggingDns {
    fn txt(&self, name: &str) -> Option<Vec<String>> {
        self.count.fetch_add(1, Ordering::SeqCst);
        self.log.lock().unwrap().push(name.to_string());
        self.map.get(name).cloned()
    }
}

fn dns() -> Arc<LoggingDns> {
    let mut map = HashMap::new();
    map.insert("ed1._domainkey.newsender.example".into(), vec![format!("v=DKIM1; k=ed25519; p={ED_PUB}")]);
    map.insert("_dmarc.newsender.example".into(), vec!["v=DMARC1; p=reject".into()]);
    Arc::new(LoggingDns { map, log: Default::default(), count: AtomicUsize::new(0) })
}

/// REQ-SEC-14: a message from a new sender domain, its body altered after signing, arrives.
/// Syncing it makes the DKIM key and DMARC TXT lookups and stores the local result with the
/// message (local DKIM fail beside the stored provider `dkim=pass`, "verdict differs").
/// Opening it later, including after a relaunch, makes no DNS query: the panel is built
/// from the stored result.
#[tokio::test]
async fn sec_14_local_dkim_dmarc_verified_at_sync_stored_and_no_lookup_on_open_after_relaunch() {
    let e = env();
    let mock = mock_with_token(&e).await;
    let clock = ManualClock::new(T0);
    let d = dns();
    let a = AccountId::new("pat");
    let raw = as_delivered(&signed("Amount due: $42.00\r\n").replace("$42.00", "$4200.00"));
    let id = "18c1aSEC14000001";
    {
        let (store, mut sync) = launch(&e, &mock, &clock, Some(d.clone()));
        sync.tick().await; // initial full sync of the fixture mailbox
        let after_full = d.count.load(Ordering::SeqCst);
        mock.with(|s| {
            s.insert_message(MockMessage {
                id: id.into(),
                thread_id: id.into(),
                labels: ["INBOX".to_string(), "UNREAD".to_string()].into_iter().collect(),
                raw: raw.clone().into_bytes(),
                internal_date: (T0 / 1000) as i64 * 1000,
                snippet: "Amount due".into(),
            })
        });
        run(&mut sync, &clock, 31).await; // the next poll picks it up
        assert!(sync.inbox().iter().any(|m| m.provider_message_id == id), "synced");
        let log = d.log.lock().unwrap().clone();
        let new_lookups = &log[after_full..];
        assert!(new_lookups.contains(&"ed1._domainkey.newsender.example".to_string()), "{new_lookups:?}");
        assert!(new_lookups.contains(&"_dmarc.newsender.example".to_string()), "{new_lookups:?}");
        // Stored with the message, in the SQLCipher messages row.
        let json = store.auth_verdict(&a, &id.into()).unwrap().expect("verdict stored at sync");
        let stored: LocalAuthResult = serde_json::from_str(&json).unwrap();
        assert_eq!(stored.dkim.len(), 1);
        assert_eq!(stored.dkim[0].status, AuthStatus::Fail);
        // A second poll does not verify (or look up) again.
        let n = d.count.load(Ordering::SeqCst);
        run(&mut sync, &clock, 31).await;
        assert_eq!(d.count.load(Ordering::SeqCst), n);
    }
    // Relaunch, then open the message: build the metadata panel from what is stored.
    let queries_before_open = d.count.load(Ordering::SeqCst);
    let (store, _sync) = launch(&e, &mock, &clock, Some(d.clone()));
    let local = SyncStore::local_auth(&*store, &a, id).expect("verdict survived relaunch");
    let headers = parse_header_section(raw.as_bytes());
    let panel = MetadataPanel::build(&headers, &fini_mime::trust::ProviderBoundary::for_kind(ProviderKind::Gmail), &local, &ProviderFacts::default());
    assert_eq!(d.count.load(Ordering::SeqCst), queries_before_open, "opening made a DNS query");
    let rows = panel.auth_rows.unwrap();
    let dkim = rows.iter().find(|r| r.method == Method::Dkim).unwrap();
    assert_eq!(dkim.provider, AuthStatus::Pass, "provider dkim=pass from the stored header");
    assert_eq!(dkim.local, Some(AuthStatus::Fail));
    assert!(dkim.disagrees, "verdict differs");
    // The parser rule the app builds from the trust-boundary table finds Google's verdict.
    let rule = trust_rule(ProviderKind::Gmail, None).unwrap();
    let v = fini_core::security::auth::provider_verdict(&fini_core::security::auth::parse_headers(&raw), &rule);
    assert_eq!(v.results().unwrap().dkim, Some(fini_core::security::auth::AuthResult::Pass));
}

/// Answers for slow.example only once the other message's key was asked for.
struct WaitsForTheOther {
    dns: Arc<LoggingDns>,
    gave_up: AtomicUsize,
}

impl TxtSource for WaitsForTheOther {
    fn txt(&self, name: &str) -> Option<Vec<String>> {
        if name.ends_with("slow.example") {
            let started = std::time::Instant::now();
            while !self.dns.log.lock().unwrap().iter().any(|n| n == "ed1._domainkey.newsender.example") {
                if started.elapsed().as_secs() >= 5 {
                    self.gave_up.fetch_add(1, Ordering::SeqCst);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        self.dns.txt(name)
    }
}

/// REQ-SEC-14: messages whose sender's domain answers slowly, or cannot exist,
/// do not hold up the one between them.
#[tokio::test]
async fn sec_14_a_slow_sender_domain_does_not_hold_up_other_messages() {
    let e = env();
    let mock = mock_with_token(&e).await;
    let clock = ManualClock::new(T0);
    let d = Arc::new(WaitsForTheOther { dns: dns(), gave_up: AtomicUsize::new(0) });
    let (store, mut sync) = launch(&e, &mock, &clock, Some(d.clone()));
    sync.tick().await;
    let slow = "From: a@slow.example\r\nTo: pat@example.com\r\nSubject: Slow\r\n\r\nhi\r\n".to_string();
    let long = format!("From: a@{}example.com\r\nTo: pat@example.com\r\nSubject: Long\r\n\r\nhi\r\n", "a.".repeat(20_000));
    let good = as_delivered(&signed("Amount due: $42.00\r\n"));
    let all = [("18c1aSLOW0000001", &slow), ("18c1aSLOW0000002", &long), ("18c1aSLOW0000003", &good), ("18c1aSLOW0000004", &long), ("18c1aSLOW0000005", &slow)];
    mock.with(|s| {
        for (i, (id, raw)) in all.iter().enumerate() {
            s.insert_message(MockMessage {
                id: id.to_string(),
                thread_id: id.to_string(),
                labels: ["INBOX".to_string()].into_iter().collect(),
                raw: raw.as_bytes().to_vec(),
                internal_date: (T0 / 1000) as i64 * 1000 + i as i64,
                snippet: "hi".into(),
            });
        }
    });
    run(&mut sync, &clock, 31).await;
    assert_eq!(d.gave_up.load(Ordering::SeqCst), 0, "checked one after another");
    let a = AccountId::new("pat");
    let result = |id: &str| SyncStore::local_auth(&*store, &a, id).unwrap_or_else(|| panic!("{id} has a result"));
    assert_eq!(result("18c1aSLOW0000003").dmarc, Some(AuthStatus::Pass));
    for id in ["18c1aSLOW0000001", "18c1aSLOW0000002", "18c1aSLOW0000004", "18c1aSLOW0000005"] {
        assert_ne!(result(id).dmarc, Some(AuthStatus::Pass), "{id}");
    }
}

/// While set, a look-up stops Fini's code.
struct Stops {
    dns: Arc<LoggingDns>,
    on: std::sync::atomic::AtomicBool,
}

impl TxtSource for Stops {
    fn txt(&self, name: &str) -> Option<Vec<String>> {
        assert!(!self.on.load(Ordering::SeqCst), "stopped");
        self.dns.txt(name)
    }
}

/// REQ-SEC-14: a message whose check stops half-way is listed, and its sender is not
/// confirmed. The same message is confirmed when the check runs to its end.
#[tokio::test]
async fn sec_14_a_check_that_stops_confirms_nobody() {
    let e = env();
    let mock = mock_with_token(&e).await;
    let clock = ManualClock::new(T0);
    let d = Arc::new(Stops { dns: dns(), on: false.into() });
    let (store, mut sync) = launch(&e, &mock, &clock, Some(d.clone()));
    sync.tick().await;
    let a = AccountId::new("pat");
    for (i, (id, stops)) in [("18c1aSTOP0000001", true), ("18c1aSTOP0000002", false)].into_iter().enumerate() {
        d.on.store(stops, Ordering::SeqCst);
        mock.with(|s| {
            s.insert_message(MockMessage {
                id: id.into(),
                thread_id: id.into(),
                labels: ["INBOX".to_string()].into(),
                raw: as_delivered(&signed("Amount due: $42.00\r\n")).into_bytes(),
                internal_date: (T0 / 1000) as i64 * 1000 + i as i64,
                snippet: "Amount due".into(),
            })
        });
        run(&mut sync, &clock, 31).await;
        assert!(sync.inbox().iter().any(|m| m.provider_message_id == id), "{id} is listed");
        let result = SyncStore::local_auth(&*store, &a, id);
        assert_eq!(result.is_none(), stops, "{id}: {result:?}");
        assert_eq!(result.and_then(|r| r.dmarc), (!stops).then_some(AuthStatus::Pass), "{id}");
    }
}

// ---------------- REQ-SEC-28 ----------------

/// REQ-SEC-28: "Remove account and wipe" revokes the grant at Google's revoke endpoint:
/// afterwards a refresh with the old token returns `invalid_grant` and Fini's entry is
/// gone from the account's third-party access; the wipe report says "Access revoked", and
/// the Keychain item is deleted.
#[tokio::test]
async fn sec_28_remove_google_account_revokes_grant_then_wipes() {
    let e = env();
    let mock = mock_with_token(&e).await;
    let clock = ManualClock::new(T0);
    let a = AccountId::new("pat");
    let old_rt = String::from_utf8(e.secrets.get(&google_refresh_token_key(&a)).unwrap().unwrap().expose().to_vec()).unwrap();
    let (store, mut sync) = launch(&e, &mock, &clock, None);
    sync.tick().await;
    assert!(!sync.inbox().is_empty());
    drop(sync);
    assert!(mock.has_grant(MOCK_CLIENT_ID));
    let report = remove_google_account(&store, &*e.secrets, &GoogleOrigin::Local(mock.origin()), &a, false).await.unwrap();
    assert_eq!(report.revoke, Some(RevokeOutcome::Revoked));
    assert!(report.to_text().contains("Access revoked at the provider"));
    assert!(mock.requests().iter().any(|r| r.path == "/revoke" && r.method == "POST"));
    assert!(!mock.has_grant(MOCK_CLIENT_ID), "Fini's entry is gone from third-party access");
    // A refresh with the old token now fails with invalid_grant.
    let resp = reqwest::Client::new()
        .post(mock.origin().join("/token").unwrap())
        .form(&[("grant_type", "refresh_token"), ("refresh_token", old_rt.as_str()), ("client_id", MOCK_CLIENT_ID), ("client_secret", MOCK_CLIENT_SECRET)])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 400);
    assert!(resp.text().await.unwrap().contains("invalid_grant"));
    // The wipe ran with it: the Keychain item and the account's rows are gone.
    assert!(e.secrets.get(&google_refresh_token_key(&a)).unwrap().is_none());
    assert!(SyncStore::messages(&*store, &a).is_empty());
    assert!(store.cursor(&a).is_none());
}

/// Offline at removal: the revoke fails, the wipe still deletes everything, and the report
/// says the revoke failed so the user removes the grant themselves.
#[tokio::test]
async fn sec_28_revoke_failure_is_reported_and_wipe_still_runs() {
    let e = env();
    let mock = mock_with_token(&e).await;
    let a = AccountId::new("pat");
    let store = Store::open(e.paths.clone(), &*e.secrets).unwrap();
    mock.go_offline();
    let report = remove_google_account(&store, &*e.secrets, &GoogleOrigin::Local(mock.origin()), &a, false).await.unwrap();
    assert!(matches!(report.revoke, Some(RevokeOutcome::Failed(_))), "{:?}", report.revoke);
    assert!(report.to_text().contains("Revoke failed"));
    assert!(e.secrets.get(&google_refresh_token_key(&a)).unwrap().is_none(), "tokens deleted anyway");
    // No token stored at all: nothing to revoke.
    let again = remove_google_account(&store, &*e.secrets, &GoogleOrigin::Local(mock.origin()), &a, false).await.unwrap();
    assert_eq!(again.revoke, None);
}

// ---------------- REQ-SET-21 ----------------

/// REQ-SET-21: the chosen polling interval is a parameter of the engine, and it is the
/// interval used while the window is not focused (hidden or closed), not a fixed 60 s; a
/// focused window still polls at least every 30 s (REQ-PRV-12).
#[tokio::test]
async fn set_21_configured_poll_interval_used_while_unfocused() {
    let e = env();
    let mock = mock_with_token(&e).await;
    let clock = ManualClock::new(T0);
    let (_store, sync) = launch(&e, &mock, &clock, None);
    let mut sync = sync.with_poll_interval_ms(120_000);
    sync.set_focused(false);
    sync.tick().await; // first cycle runs at once
    let mut ran = vec![];
    for _ in 0..360 {
        clock.advance(1000);
        if sync.tick().await {
            ran.push(clock.now_ms());
        }
    }
    let gaps: Vec<u64> = ran.windows(2).map(|w| w[1] - w[0]).collect();
    assert_eq!(ran.len(), 3, "{ran:?}");
    assert!(gaps.iter().all(|g| *g == 120_000), "{gaps:?}");
    assert_eq!(sync.poll_interval_ms(), 120_000);
    // A shorter interval chosen in Settings applies at once: the next poll is pulled in.
    sync.set_poll_interval_ms(15_000);
    let start = clock.now_ms();
    let mut first = None;
    for _ in 0..20 {
        clock.advance(1000);
        if sync.tick().await {
            first = Some(clock.now_ms() - start);
            break;
        }
    }
    assert!(first.is_some_and(|t| t <= 15_000), "{first:?}");
    // Focused: 30 s at most, or the chosen interval when shorter.
    sync.set_focused(true);
    assert_eq!(sync.poll_interval_ms(), 15_000);
    sync.set_poll_interval_ms(300_000);
    assert_eq!(sync.poll_interval_ms(), FOCUSED_POLL_MS);
    sync.set_focused(false);
    assert_eq!(sync.poll_interval_ms(), 300_000);
}

/// The app's saved state (D187) is on disk when `save_state` returns, comes back
/// from a reopened store per account and key, and `None` deletes it.
#[test]
fn tri_47_saved_state_survives_reopening_the_store() {
    let e = env();
    let open = || Store::open(e.paths.clone(), &*e.secrets).unwrap();
    let (a, b) = (AccountId::new("pat"), AccountId::new("other"));
    {
        let s = open();
        assert_eq!(s.saved_state(&a, "k"), Ok(None), "nothing saved is not an error");
        s.save_state(&a, "k", Some(b"one")).unwrap();
        s.save_state(&a, "k", Some(b"two")).unwrap();
        s.save_state(&a, "gone", Some(b"x")).unwrap();
        s.save_state(&a, "gone", None).unwrap();
    }
    let s = open();
    assert_eq!(s.saved_state(&a, "k"), Ok(Some(b"two".to_vec())));
    assert_eq!(s.saved_state(&a, "gone"), Ok(None));
    assert_eq!(s.saved_state(&b, "k"), Ok(None));
    // Several keys at once, and every key under a prefix.
    s.save_states(&a, vec![("p:1".into(), Some(b"1".to_vec())), ("p:2".into(), Some(b"2".to_vec())), ("k".into(), None)]).unwrap();
    assert_eq!(s.saved_states(&a, "p:"), Ok(vec![("p:1".into(), b"1".to_vec()), ("p:2".into(), b"2".to_vec())]));
    assert_eq!(s.saved_state(&a, "k"), Ok(None));
}

/// Labels can be taken out of what waits for the provider (REQ-TRI-47, D207), over the
/// store on disk: an operation of nothing else goes away, the others keep their order,
/// the cache says again what Gmail has, and a relaunch sends the rest.
#[tokio::test]
async fn tri_47_labels_taken_out_of_the_outbox_are_never_sent() {
    let e = env();
    let mock = mock_with_token(&e).await;
    let clock = ManualClock::new(T0);
    let a = AccountId::new("pat");
    let op = |id: &str, add: &[&str], remove: &[&str]| LabelOp { message_ids: vec![id.into()], add: add.iter().map(|s| s.to_string()).collect(), remove: remove.iter().map(|s| s.to_string()).collect() };
    let id;
    {
        let (store, mut sync) = launch(&e, &mock, &clock, None);
        sync.tick().await;
        id = sync.inbox()[0].provider_message_id.clone();
        mock.go_offline();
        sync.apply_local(vec![op(&id, &["Fini/Muted"], &["INBOX"]), op(&id, &["Fini/Important"], &[]), op(&id, &["INBOX"], &["Fini/Muted"]), op(&id, &["STARRED"], &[])]);
        assert_eq!(sync.waiting_with(fini_core::label::is_fini_name).len(), 3);
        sync.drop_waiting(fini_core::label::is_fini_name).unwrap();
        let left: Vec<LabelOp> = SyncStore::outbox(&*store, &a).into_iter().map(|e| e.queued.op).collect();
        assert_eq!(left, [op(&id, &[], &["INBOX"]), op(&id, &["INBOX"], &[]), op(&id, &["STARRED"], &[])]);
        assert_eq!(sync.status().pending, 3);
        let cached = SyncStore::message(&*store, &a, &id).unwrap().mailboxes;
        assert!(cached.contains("INBOX") && cached.contains("STARRED") && !cached.contains("Fini/Important") && !cached.contains("Fini/Muted"), "{cached:?}");
    }
    let (_store, mut sync) = launch(&e, &mock, &clock, None);
    mock.go_online().await;
    run(&mut sync, &clock, 61).await;
    assert_eq!(sync.status().pending, 0);
    let at_gmail = mock.labels_of(&id);
    assert!(at_gmail.contains("INBOX") && at_gmail.contains("STARRED"), "{at_gmail:?}");
    assert!(!mock.requests().iter().any(|r| r.method == "POST" && r.path.ends_with("/labels")), "no Fini label is made at Gmail");
}

/// An outbox saved before 0.1.41 loads and is sent, and a refused change in it is undone
/// as a real one (REQ-TRI-24, D216). What a mail had already is saved since, over a
/// relaunch, and so is a refusal the user has not been told of.
#[tokio::test]
async fn tri_24_an_outbox_of_an_older_fini_is_sent_and_a_refusal_survives_a_relaunch() {
    let e = env();
    let mock = mock_with_token(&e).await;
    let clock = ManualClock::new(T0);
    let a = AccountId::new("pat");
    let row = |store: &Store, id: &str, change: &dyn Fn(&mut fini_provider::model::Memberships)| {
        let mut m = SyncStore::message(store, &a, id).unwrap();
        change(&mut m.mailboxes);
        SyncStore::put_message(store, &a, m);
    };
    let ids: Vec<String>;
    {
        let (store, mut sync) = launch(&e, &mock, &clock, None);
        sync.tick().await;
        ids = sync.inbox().iter().take(3).map(|m| m.provider_message_id.clone()).collect();
        // The third has the star at Gmail before Fini sets it.
        mock.external_modify(&ids[2], &["STARRED"], &[]);
        run(&mut sync, &clock, 31).await;
        // As 0.1.40 saved them, with the cache changed at once.
        store.outbox_push(&a, format!(r#"{{"message_ids":["{}"],"add":["STARRED"],"remove":[]}}"#, ids[0]).as_bytes(), 0).unwrap();
        row(&store, &ids[0], &|m| drop(m.insert("STARRED")));
        sync.apply_local(vec![LabelOp { message_ids: vec![ids[2].clone()], add: vec!["STARRED".into()], remove: vec![] }]);
        store.outbox_push(&a, format!(r#"{{"message_ids":["{}"],"add":[],"remove":["INBOX"]}}"#, ids[1]).as_bytes(), 0).unwrap();
        row(&store, &ids[1], &|m| drop(m.remove("INBOX")));
    }
    let has = |store: &Store, id: &str, l: &str| (SyncStore::message(store, &a, id).unwrap().mailboxes.contains(l), mock.labels_of(id).contains(l));
    {
        let (store, mut sync) = launch(&e, &mock, &clock, None);
        assert_eq!(sync.status().pending, 3, "none lost");
        // All together, then each star alone.
        mock.script(Some("POST"), "batchModify", 400, r#"{"error":{"code":400,"message":"no","status":"INVALID_ARGUMENT"}}"#, None, 3);
        run(&mut sync, &clock, 1).await;
        assert_eq!(sync.status().pending, 0);
        assert_eq!(has(&store, &ids[0], "STARRED"), (false, false), "undone");
        assert_eq!(has(&store, &ids[2], "STARRED"), (true, true), "it had the star before");
        assert_eq!(has(&store, &ids[1], "INBOX"), (false, false), "sent");
    } // quit before the user is told
    {
        let (_store, mut sync) = launch(&e, &mock, &clock, None);
        run(&mut sync, &clock, 31).await;
        assert_eq!(sync.status().pending, 0, "a refused change does not wait");
        let told: Vec<_> = sync.take_rejections().into_iter().map(|r| (r.op.message_ids, r.status)).collect();
        assert_eq!(told, [(vec![ids[0].clone()], 400), (vec![ids[2].clone()], 400)]);
    }
    let (_store, sync) = launch(&e, &mock, &clock, None);
    assert!(sync.rejections().is_empty(), "said once");
}

/// Mail a command takes in (D240): added where the account has none, with its row
/// in the core store; what is here stays, and a removed account gets nothing.
#[tokio::test]
async fn src_11_messages_are_added_only_where_there_is_none() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let e = env();
    let mock = mock_with_token(&e).await;
    let (store, mut sync) = launch(&e, &mock, &ManualClock::new(T0), None);
    sync.tick().await;
    let (a, on) = (AccountId::new("pat"), Arc::new(AtomicBool::new(true)));
    let held = SyncStore::messages(&*store, &a)[0].clone();
    let mut other = held.clone();
    other.snippet = "another".into();
    let mut new = other.clone();
    new.provider_message_id = "new-1".into();
    store.add_messages(&a, vec![other, new.clone()], &on).unwrap();
    assert_eq!(SyncStore::message(&*store, &a, &held.provider_message_id), Some(held));
    assert_eq!(SyncStore::message(&*store, &a, "new-1"), Some(new.clone()));
    assert!(store.message(&a, &"new-1".into()).unwrap().is_some());
    on.store(false, Ordering::SeqCst);
    new.provider_message_id = "new-2".into();
    store.add_messages(&a, vec![new], &on).unwrap();
    assert_eq!(SyncStore::message(&*store, &a, "new-2"), None);
}
