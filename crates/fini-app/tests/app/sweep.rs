//! Message sources that belong to no message on this Mac (REQ-SEC-29). Real
//! store and real files, in a folder of the test's own.

use fini_app::storage::sweep::{sweep, Swept};
use fini_core::secret::MemorySecretStore;
use fini_provider::model::{MailboxShape, Memberships, MessageMeta, SyncCursor};
use fini_provider::AccountId;
use fini_render::rawcache::RawSourceCache;
use fini_store::{Store, StorePaths};
use fini_sync::store::FullSyncProgress;
use fini_sync::SyncStore;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

struct Folder {
    store: Store,
    raw: RawSourceCache,
    dir: PathBuf,
    _tmp: tempfile::TempDir,
}

/// Accounts a and b, both synced: a has m1 and m2, b has m3; each with its
/// source. No message has the sources x1 and x2.
fn folder() -> Folder {
    let tmp = tempfile::tempdir().unwrap();
    let paths = StorePaths { data_dir: tmp.path().join("data"), cache_dir: tmp.path().join("cache") };
    let store = Store::open(paths, &MemorySecretStore::new()).unwrap();
    let dir = tmp.path().join("cache/raw");
    let raw = RawSourceCache::new(dir.clone(), &store.raw_source_key());
    for (a, id) in [("a", "m1"), ("a", "m2"), ("b", "m3")] {
        store.put_message(&a.into(), meta(id));
        store.set_cursor(&a.into(), Some(SyncCursor("1".into())));
    }
    for id in ["m1", "m2", "m3", "x1", "x2"] {
        raw.put(id, id.as_bytes()).unwrap();
    }
    Folder { store, raw, dir, _tmp: tmp }
}

fn meta(id: &str) -> MessageMeta {
    MessageMeta {
        provider_message_id: id.into(),
        provider_thread_id: id.into(),
        rfc822_message_id: None,
        mailboxes: Memberships::from_ids(MailboxShape::Label, ["INBOX"]).unwrap(),
        from: None,
        to: vec![],
        cc: vec![],
        delivered_to: vec![],
        subject: None,
        snippet: String::new(),
        internal_date_ms: 0,
    }
}

impl Folder {
    fn sweep(&self, accounts: &[&str], before: SystemTime) -> Result<Swept, fini_store::StoreError> {
        let accounts: Vec<AccountId> = accounts.iter().map(|a| (*a).into()).collect();
        sweep(&self.store, &self.raw, &accounts, before)
    }
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }
}

fn soon() -> SystemTime {
    SystemTime::now() + Duration::from_secs(60)
}

#[test]
fn sec_29_sources_of_no_message_go() {
    let f = folder();
    // A write that never finished, of a message that is here.
    std::fs::write(f.dir.join(".6d31.raw.tmp"), b"half").unwrap();
    for other in ["notes.txt", "7a.raw.bak", "ZZ.raw"] {
        std::fs::write(f.dir.join(other), b"not Fini's").unwrap();
    }
    assert_eq!(f.sweep(&["a", "b"], soon()).unwrap(), Swept::Done { files: 6, deleted: 3, failed: 0 });
    assert_eq!(f.names(), ["6d31.raw", "6d32.raw", "6d33.raw", "7a.raw.bak", "ZZ.raw", "notes.txt"]);
    assert_eq!(f.sweep(&["a", "b"], soon()).unwrap(), Swept::Done { files: 3, deleted: 0, failed: 0 });
}

#[test]
fn sec_29_a_source_written_since_the_launch_stays() {
    let f = folder();
    let before = SystemTime::now() - Duration::from_secs(60);
    assert_eq!(f.sweep(&["a", "b"], before).unwrap(), Swept::Done { files: 5, deleted: 0, failed: 0 });
}

/// Signed out, or left over from a removal that was cut short: an account's
/// messages keep their sources as long as the store has them.
#[test]
fn sec_29_accounts_outside_settings_keep_their_sources() {
    let f = folder();
    assert_eq!(f.sweep(&["a"], soon()).unwrap(), Swept::Done { files: 5, deleted: 2, failed: 0 });
    assert_eq!(f.names(), ["6d31.raw", "6d32.raw", "6d33.raw"]);
    let g = folder();
    g.sweep(&[], soon()).unwrap();
    assert_eq!(g.names(), f.names(), "Settings that could not be read are no reason either");
}

/// While mail is still loading, a source without its message says nothing.
#[test]
fn sec_29_nothing_goes_until_every_account_is_in_the_store() {
    let progress = || {
        let p = serde_json::json!({ "reason": "Initial", "cursor_at_start": "1", "next_page_token": null, "pages_done": 0, "messages_fetched": 0 });
        serde_json::from_value::<FullSyncProgress>(p).unwrap()
    };
    let unknown = folder();
    assert_eq!(unknown.sweep(&["a", "b", "c"], soon()).unwrap(), Swept::NotNow);
    let first = folder();
    first.store.set_cursor(&"b".into(), None);
    assert_eq!(first.sweep(&["a", "b"], soon()).unwrap(), Swept::NotNow, "no first sync yet");
    let backfill = folder();
    backfill.store.set_full_sync(&"b".into(), Some(progress()));
    assert_eq!(backfill.sweep(&["a", "b"], soon()).unwrap(), Swept::NotNow, "a full sync is under way");
    for f in [unknown, first, backfill] {
        assert_eq!(f.names().len(), 5);
    }
}

#[test]
fn sec_29_nothing_goes_when_the_store_cannot_be_read() {
    for table in ["messages", "account_state"] {
        let f = folder();
        f.store.writer().call(move |c| Ok(c.execute_batch(&format!("ALTER TABLE {table} RENAME TO elsewhere"))?)).unwrap();
        assert!(f.sweep(&[], soon()).is_err(), "{table}");
        assert!(f.sweep(&["a", "b"], soon()).is_err(), "{table}");
        assert_eq!(f.names().len(), 5, "{table}");
    }
}
