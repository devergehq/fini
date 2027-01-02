//! REQ-PLT-25 over the real store: the app schedules a send into the SQLCipher queue and
//! quits; `fini-sendd`'s run takes writer.lock, opens the store on that lock
//! (`StoreQueue`), refreshes an access token from the Keychain's refresh token, sends the due
//! message through fini-send, records the result in the store, and releases the lock.

use std::sync::Arc;

use fini_core::secret::MemorySecretStore;
use fini_core::{HumanCaller, OutgoingMessage, SecretStore, SecretValue};
use fini_gmail::mock::MockGmail as GoogleMock;
use fini_gmail::onboarding::{refresh_token_key, GoogleClientRegistry};
use fini_gmail::GoogleOAuthClient;
use fini_platform::fake::FakePlatform;
use fini_platform::lock::WriterLock;
use fini_platform::ServiceStatus;
use fini_send::mock::MockGmail as SendMock;
use fini_send::GmailSendProvider;
use fini_sendd::{run, GoogleTokens, RunOutcome, StoreQueue};
use fini_store::queue::ScheduledRow;
use fini_store::{Store, StorePaths};

const MIN_MS: i64 = 60_000;

#[tokio::test]
async fn plt_25_sendd_sends_due_send_from_the_store_queue_and_records_it() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = StorePaths { data_dir: tmp.path().join("Application Support/Fini"), cache_dir: tmp.path().join("Caches/Fini") };
    let secrets = Arc::new(MemorySecretStore::new());
    let google = GoogleMock::start().await;
    google.register_client("cid.example", "csecret");
    GoogleClientRegistry::new(&*secrets).set_shared(&GoogleOAuthClient::new("cid.example", "csecret").unwrap());
    secrets.put(&refresh_token_key(&"acct-gmail".into()), &SecretValue::from(google.issue_refresh_token("cid.example").as_str())).unwrap();

    let now = 1_800_000_000_000i64;
    // The app schedules three sends and quits.
    {
        let app = Store::open(paths.clone(), &*secrets).unwrap();
        for (id, due) in [("s1", now - MIN_MS), ("late", now - 20 * MIN_MS), ("future", now + 60 * MIN_MS)] {
            app.schedule_send(&ScheduledRow {
                id: id.into(),
                provider: "gmail".into(),
                message: OutgoingMessage { account: "acct-gmail".into(), draft: Some(format!("draft-{id}").as_str().into()), thread: None, rfc822: vec![] },
                due_at_ms: due,
            })
            .unwrap();
        }
    }

    let send = SendMock::start();
    let provider = GmailSendProvider::with_base_url(send.url.clone(), Arc::new(GoogleTokens::with_endpoints(secrets.clone(), google.endpoints())));
    let platform = FakePlatform::default();
    platform.state.lock().unwrap().send_agent = ServiceStatus::Enabled;
    let human = HumanCaller::for_tests();
    let dyn_secrets: Arc<dyn SecretStore> = secrets.clone();
    let r = run(&paths.data_dir, |lock| StoreQueue::open(paths.clone(), &*dyn_secrets, lock), &human, &provider, &platform, now).await.unwrap();
    assert_eq!(r, RunOutcome::Ran { sent: vec!["s1".into()], overdue: vec!["late".into()], failed: vec![], retry: vec![], remaining: 2 });
    let sent = send.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body["id"], "draft-s1");
    // The access token came from a refresh against Google's token endpoint.
    assert!(google.requests().iter().any(|q| q.path == "/token"));
    // The lock was released with the run; the app reopens and sees the results.
    assert!(WriterLock::try_acquire(&paths.data_dir).unwrap().is_some());
    let app = Store::open(paths.clone(), &*secrets).unwrap();
    assert!(app.due_sends(now).unwrap().is_empty(), "s1 sent, late left overdue for the app");
    assert_eq!(app.remaining_scheduled("gmail").unwrap(), 2);
    let events = app.events().unwrap();
    assert!(events.iter().any(|(k, d)| k == "scheduled_sent" && d.starts_with("s1: ")), "{events:?}");
    assert!(events.iter().any(|(k, d)| k == "scheduled_overdue" && d == "late"), "{events:?}");
    // A send remains (the future one and the overdue one): the agent stays registered.
    assert_eq!(platform.state.lock().unwrap().send_agent, ServiceStatus::Enabled);
}

/// REQ-CMP-54: a send whose draft is gone stays in the store for the app, and
/// no later run takes it up again.
#[tokio::test]
async fn cmp_54_a_scheduled_send_whose_draft_is_gone_stays_and_is_not_retried() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = StorePaths { data_dir: tmp.path().join("Application Support/Fini"), cache_dir: tmp.path().join("Caches/Fini") };
    let secrets = Arc::new(MemorySecretStore::new());
    let now = 1_800_000_000_000i64;
    Store::open(paths.clone(), &*secrets)
        .unwrap()
        .schedule_send(&ScheduledRow {
            id: "s1".into(),
            provider: "gmail".into(),
            message: OutgoingMessage { account: "acct-gmail".into(), draft: Some("draft-s1".into()), thread: None, rfc822: vec![] },
            due_at_ms: now - MIN_MS,
        })
        .unwrap();
    let send = SendMock::start();
    *send.fail_status.lock().unwrap() = Some(404);
    let provider = GmailSendProvider::with_base_url(send.url.clone(), Arc::new(fini_send::mock::StaticTokens("ya29.fake")));
    let platform = FakePlatform::default();
    let human = HumanCaller::for_tests();
    let dyn_secrets: Arc<dyn SecretStore> = secrets.clone();
    for (at, failed) in [(now, vec!["s1".to_string()]), (now + MIN_MS, vec![])] {
        let r = run(&paths.data_dir, |lock| StoreQueue::open(paths.clone(), &*dyn_secrets, lock), &human, &provider, &platform, at).await.unwrap();
        assert_eq!(r, RunOutcome::Ran { sent: vec![], overdue: vec![], failed, retry: vec![], remaining: 1 });
        // Gmail would take it now: still nobody has said to send it.
        *send.fail_status.lock().unwrap() = None;
    }
    assert!(send.sent().is_empty(), "nothing was accepted");
    let events = Store::open(paths, &*secrets).unwrap().events().unwrap();
    assert!(events.iter().any(|(k, _)| k == "scheduled_draft_gone"), "{events:?}");
}

/// REQ-SEC-05: the helper makes no key beside the store either (D262).
#[test]
fn sec_05_sendd_makes_no_key_beside_a_store() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = StorePaths { data_dir: tmp.path().join("data"), cache_dir: tmp.path().join("cache") };
    drop(Store::open(paths.clone(), &MemorySecretStore::new()).unwrap());
    let lock = WriterLock::try_acquire(&paths.data_dir).unwrap().unwrap();
    let secrets = MemorySecretStore::new();
    for _ in 0..2 {
        assert_eq!(StoreQueue::open(paths.clone(), &secrets, &lock).err().unwrap(), "the key of fini.db is missing");
        assert!(secrets.is_empty());
    }
}

/// Another store is taking the place of this one (D271): only the app finishes that. Nothing
/// is sent, nothing is changed, and it is no error.
#[tokio::test]
async fn cmp_40_sendd_sends_nothing_while_the_store_is_being_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = StorePaths { data_dir: tmp.path().join("data"), cache_dir: tmp.path().join("cache") };
    let secrets = Arc::new(MemorySecretStore::new());
    let now = 1_800_000_000_000i64;
    Store::open(paths.clone(), &*secrets)
        .unwrap()
        .schedule_send(&ScheduledRow {
            id: "s1".into(),
            provider: "gmail".into(),
            message: OutgoingMessage { account: "acct-gmail".into(), draft: Some("draft-s1".into()), thread: None, rfc822: vec![] },
            due_at_ms: now - MIN_MS,
        })
        .unwrap();
    // The app's own Outbox is beside it, and sendd does not read it.
    std::fs::write(paths.data_dir.join("outbox-2.json"), "the app's messages").unwrap();
    let send = SendMock::start();
    let provider = GmailSendProvider::with_base_url(send.url.clone(), Arc::new(fini_send::mock::StaticTokens("ya29.fake")));
    let (platform, human) = (FakePlatform::default(), HumanCaller::for_tests());
    let dyn_secrets: Arc<dyn SecretStore> = secrets.clone();
    let open = |lock: &WriterLock| StoreQueue::open(paths.clone(), &*dyn_secrets, lock);

    std::fs::write(paths.data_dir.join("store-swap.json"), "{}").unwrap();
    let r = run(&paths.data_dir, open, &human, &provider, &platform, now).await.unwrap();
    assert_eq!(r, RunOutcome::Later);
    assert!(send.sent().is_empty() && paths.data_dir.join("store-swap.json").exists());

    // Start Again is done: the new store has nothing due, and the Outbox is as it was.
    std::fs::remove_file(paths.data_dir.join("store-swap.json")).unwrap();
    secrets.delete(&fini_core::secret::SecretKey::cache_root()).unwrap();
    {
        use fini_store::swap::{begin, go, Settled, Swap};
        let lock = WriterLock::try_acquire(&paths.data_dir).unwrap().unwrap();
        assert_eq!(begin(&paths, &*secrets, &lock, Swap::StartAgain, &go).unwrap(), Settled::Done);
    }
    let r = run(&paths.data_dir, open, &human, &provider, &platform, now).await.unwrap();
    assert_eq!(r, RunOutcome::Ran { sent: vec![], overdue: vec![], failed: vec![], retry: vec![], remaining: 0 });
    assert!(send.sent().is_empty());
    assert_eq!(std::fs::read(paths.data_dir.join("outbox-2.json")).unwrap(), b"the app's messages");
}
