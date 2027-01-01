//! What Fini keeps as text in its store, as the first version that had it wrote it: every
//! later one has to read it. A row it can't read would be a message, or a change, that is
//! not there (decisions.md D250). A field added later takes a default.

use fini_core::secret::MemorySecretStore;
use fini_gmail::mock::MockGmail;
use fini_provider::AccountId;
use fini_store::{Store, StorePaths};
use fini_sync::store::{FullSyncPhase, FullSyncReason, SyncStore};
use fini_sync::test_support::{NoBrowser, MOCK_CLIENT_ID, MOCK_CLIENT_SECRET};
use fini_sync::*;
use std::sync::Arc;

const MESSAGE: &str = r#"{"provider_message_id":"18c1","provider_thread_id":"18c0","rfc822_message_id":"<a@mail.example>","mailboxes":{"shape":"Label","ids":["INBOX","Label_7","UNREAD"]},"from":{"name":"Kate","email":"kate@people.example"},"to":[{"name":null,"email":"pat@example.com"}],"cc":[],"delivered_to":["pat@example.com"],"subject":"Plans","snippet":"See you","internal_date_ms":1765400000000}"#;
const FIRST_SYNC: &str = r#"{"reason":"Initial","cursor_at_start":"41","next_page_token":"p2","pages_done":1,"messages_fetched":100}"#;
const RESYNC: &str = r#"{"reason":"CursorExpired","cursor_at_start":"41","next_page_token":null,"pages_done":3,"messages_fetched":300,"phase":"Backfill","total":900,"started_ms":1765400000000}"#;
const CHANGE: &str = r#"{"message_ids":["18c1"],"add":["Fini/Critical"],"remove":["INBOX"]}"#;
const REFUSED: &str = r#"{"message_ids":["18c1"],"add":[],"remove":["INBOX"],"unchanged":[["18c1","INBOX"]],"refused":[400,"Invalid label"]}"#;
const SEND_AS: &str = r#"[[{"email":"pat@example.com","display_name":"Pat","reply_to":null,"signature_html":"<b>P</b>","is_primary":true,"is_default":true,"verified":true}],1765400000000]"#;
const VERDICT: &str = r#"{"dkim":[{"domain":"people.example","selector":"s1","status":"Pass"}],"dmarc":"Pass","dmarc_domain":"people.example"}"#;

#[test]
fn plt_15_text_of_earlier_versions_is_read() {
    let tmp = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let s = Arc::new(Store::open(StorePaths { data_dir: tmp.path().join("d"), cache_dir: tmp.path().join("c") }, &*secrets).unwrap());
    let a = AccountId::new("pat");
    let put = |key: &str, text: &str| s.put_state(&a, key, text.as_bytes()).unwrap();
    put("sync.msg:18c1", MESSAGE);
    put("sync.cursor", r#""42""#);
    put("sync.labels", r#"{"Label_7":"Fini/Critical"}"#);
    put("sync.send_as", SEND_AS);

    let m = SyncStore::message(&*s, &a, "18c1").unwrap().expect("a message");
    assert_eq!((m.provider_thread_id.as_str(), m.subject.as_deref(), m.internal_date_ms), ("18c0", Some("Plans"), 1_765_400_000_000));
    assert!(m.mailboxes.contains("INBOX") && m.mailboxes.contains("Label_7"));
    assert_eq!(SyncStore::messages(&*s, &a).unwrap().messages, std::slice::from_ref(&m));
    assert_eq!(s.cursor(&a).unwrap().unwrap().0, "42");
    assert_eq!(s.label_names(&a).unwrap()["Label_7"], "Fini/Critical");
    let (aliases, at) = s.send_as(&a).unwrap();
    assert_eq!((aliases[0].email.as_str(), aliases[0].is_default, at), ("pat@example.com", true, Some(1_765_400_000_000)));

    put("sync.full_sync", FIRST_SYNC);
    let p = s.full_sync(&a).unwrap().expect("a first sync from before phases");
    assert_eq!((p.reason, p.phase, p.pages_done), (FullSyncReason::Initial, FullSyncPhase::Backfill, 1));
    put("sync.full_sync", RESYNC);
    assert_eq!(s.full_sync(&a).unwrap().expect("a resync").total, Some(900));
    s.delete_state(&a, "sync.full_sync").unwrap();

    for text in [CHANGE, REFUSED] {
        s.outbox_push(&a, text.as_bytes(), 1).unwrap();
    }
    let outbox = SyncStore::outbox(&*s, &a).unwrap();
    assert_eq!(outbox.len(), 2);
    assert_eq!((outbox[0].queued.op.add[0].as_str(), &outbox[0].queued.refused), ("Fini/Critical", &None));
    assert_eq!(outbox[1].queued.refused, Some((400, "Invalid label".into())));

    s.upsert_synced_message(&fini_provider::model::to_core_message(&m, &a, |_| None)).unwrap();
    s.set_auth_verdict(&a, &"18c1".into(), VERDICT).unwrap();
    assert_eq!(s.local_auth(&a, "18c1").unwrap().expect("a verdict").dmarc_domain.as_deref(), Some("people.example"));
}

/// The marks of sources still to come, and the ids a resync has to ask for.
#[tokio::test]
async fn plt_15_marks_of_earlier_versions_are_read() {
    let mock = MockGmail::start_empty().await;
    let (a, clock, secrets) = (AccountId::new("pat"), ManualClock::new(1_765_400_000_000), Arc::new(MemorySecretStore::new()));
    let store = Arc::new(MemorySyncStore::new());
    for (key, text) in [("late/18c1", r#"{"at":1765400000000}"#), ("late/18c2", r#"{"at":1,"class":"Fini/Important","tries":2}"#), ("resync/unlisted", r#"["18c1","18c2"]"#)] {
        store.save_state(&a, key, Some(text.as_bytes())).unwrap();
    }
    let spec = GoogleAccountSpec {
        account: a.clone(),
        address: "pat@example.com".into(),
        client_id: MOCK_CLIENT_ID.into(),
        client_secret: MOCK_CLIENT_SECRET.into(),
        origin: GoogleOrigin::Local(mock.origin()),
        secrets,
        opener: Arc::new(NoBrowser),
        clock: clock.clone(),
        calendar_granted: false,
    };
    let (provider, auth) = google_account(spec).unwrap();
    let mut sync = AccountSync::new(a.clone(), "Pat", provider, store.clone(), auth, clock);
    assert_eq!(sync.sources_to_come(), 2);
    // Both are on the list already, so nothing is added or saved.
    store.save_state(&a, "resync/unlisted", None).unwrap();
    sync.ask_again(["18c1".to_string(), "18c2".to_string()]);
    assert_eq!(store.saved_state(&a, "resync/unlisted").unwrap(), None);
}
