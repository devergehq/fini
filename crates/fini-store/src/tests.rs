use super::*;
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::secret::{AccessToken, MemorySecretStore, SecretKey, SecretKind, SecretStoreError, SecretValue};
use fini_core::triage::TriageAction;
use fini_core::wipe::RevokeOutcome;
use std::path::Path;
use std::sync::Arc;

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

fn gmail(id: &str, email: &str) -> Account {
    Account::new(id.into(), email, ProviderKind::Gmail, Ownership::Mine)
}

fn msg(account: &str, id: &str, subject: &str) -> Message {
    let mut m = Message::fixture(id, &format!("t-{id}"), account);
    m.subject = subject.into();
    m.rfc822_id = Some(format!("<{id}.unique-msgid@mail.example.com>"));
    m
}

/// Every file under `dir`, recursively.
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(files_under(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

/// `grep -a`/`strings`-style search: does any file contain `needle`?
fn any_file_contains(dirs: &[&Path], needle: &[u8]) -> Option<PathBuf> {
    for d in dirs {
        for f in files_under(d) {
            let bytes = std::fs::read(&f).unwrap_or_default();
            if !needle.is_empty() && bytes.windows(needle.len()).any(|w| w == needle) {
                return Some(f);
            }
        }
    }
    None
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

const SUBJECT: &str = "Quarterly zanzibarite invoice";

fn seeded() -> (Env, Store) {
    let e = env();
    let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
    s.upsert_account(&gmail("acct-p", "sam.sample@personal.example")).unwrap();
    s.upsert_message(&msg("acct-p", "m1", SUBJECT), "Please pay the zanzibarite amount by Friday.", "").unwrap();
    (e, s)
}

// ---------------------------------------------------------------- SEC-05

/// REQ-SEC-05: the store is SQLCipher, keyed from the SecretStore; plain
/// sqlite cannot read it, `strings` finds no subject, the key is not on disk.
#[test]
fn sec_05_store_is_sqlcipher_and_key_never_on_disk() {
    let (e, s) = seeded();
    let db = e.paths.db();
    // `sqlite3 fini.db .tables` fails with "file is not a database".
    let plain = rusqlite::Connection::open(&db).unwrap();
    let err = plain.query_row("SELECT name FROM sqlite_master", [], |r| r.get::<_, String>(0)).unwrap_err();
    assert!(err.to_string().contains("file is not a database"), "{err}");
    if Path::new("/usr/bin/sqlite3").exists() {
        let out = std::process::Command::new("/usr/bin/sqlite3").arg(&db).arg(".tables").output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("file is not a database"));
    }
    drop(s); // checkpoint the WAL into the main file
    // `strings fini.db` returns no known subject line.
    assert_eq!(any_file_contains(&[&e.paths.data_dir], SUBJECT.as_bytes()), None);
    assert_eq!(any_file_contains(&[&e.paths.data_dir], b"zanzibarite"), None);
    // The key is in the SecretStore, and neither it nor any derived key is on disk.
    let root = e.secrets.get(&SecretKey::cache_root()).unwrap().expect("root key in SecretStore");
    assert_eq!(root.len(), 32);
    let derived = StoreKeys::derive(root.expose());
    for k in [root.expose().to_vec(), derived.db.to_vec(), keys::hex(&derived.db).into_bytes(), keys::hex(root.expose()).into_bytes()] {
        assert_eq!(any_file_contains(&[&e.paths.data_dir, &e.paths.cache_dir], &k), None);
    }
    // A different root key cannot open the file.
    let other = StoreKeys::derive(&[9u8; 32]);
    assert!(matches!(schema::open_keyed(&db, &other), Err(StoreError::WrongKey)));
    // The right one reopens it with the data intact.
    let s2 = Store::open(e.paths.clone(), &*e.secrets).unwrap();
    assert_eq!(s2.message(&"acct-p".into(), &"m1".into()).unwrap().unwrap().subject, SUBJECT);
}

/// A `SecretStore` that says for the first `n` times that it has no such item.
struct SaysNone {
    real: Arc<MemorySecretStore>,
    left: std::sync::atomic::AtomicUsize,
}

impl SaysNone {
    fn times(n: usize, real: &Arc<MemorySecretStore>) -> SaysNone {
        SaysNone { real: real.clone(), left: n.into() }
    }
}

impl SecretStore for SaysNone {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
        use std::sync::atomic::Ordering::SeqCst;
        if self.left.load(SeqCst) > 0 {
            self.left.fetch_sub(1, SeqCst);
            return Ok(None);
        }
        self.real.get(key)
    }
    fn put(&self, key: &SecretKey, value: &SecretValue) -> Result<(), SecretStoreError> {
        self.real.put(key, value)
    }
    fn add(&self, key: &SecretKey, value: &SecretValue) -> Result<bool, SecretStoreError> {
        self.real.add(key, value)
    }
    fn delete(&self, key: &SecretKey) -> Result<bool, SecretStoreError> {
        self.real.delete(key)
    }
    fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
        self.real.keys()
    }
}

fn root_key(e: &Env) -> Option<Vec<u8>> {
    e.secrets.get(&SecretKey::cache_root()).unwrap().map(|k| k.expose().to_vec())
}

fn refused(r: Result<Store, StoreError>) -> String {
    r.err().expect("the store must not open").to_string()
}

const NO_KEY: &str = "the key of fini.db is missing";
/// The secret store contradicts itself: that is never a missing key (D270).
const DISAGREES: &str = "store key: secret store error: it has the key of fini.db and does not give it";

/// REQ-SEC-05: beside a store no key is made. Each start looks for the store's
/// own again, and opens it once it is there.
#[test]
fn sec_05_no_new_key_beside_a_store() {
    let (e, s) = seeded();
    drop(s);
    let key = root_key(&e).unwrap();
    let file = std::fs::read(e.paths.db()).unwrap();
    e.secrets.delete(&SecretKey::cache_root()).unwrap();
    for start in 1..=3 {
        assert_eq!(refused(Store::open(e.paths.clone(), &*e.secrets)), NO_KEY, "start {start}");
        assert!(e.secrets.is_empty(), "start {start}");
        assert_eq!(std::fs::read(e.paths.db()).unwrap(), file, "start {start}");
    }
    e.secrets.put(&SecretKey::cache_root(), &SecretValue::new(key)).unwrap();
    let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
    assert_eq!(s.message(&"acct-p".into(), &"m1".into()).unwrap().unwrap().subject, SUBJECT);
}

/// REQ-SEC-05: a key that is there is never replaced, also when the secret
/// store said that there is none: beside a store, and without one.
#[test]
fn sec_05_a_key_is_never_replaced() {
    let (e, s) = seeded();
    drop(s);
    let key = root_key(&e);
    let secrets = SaysNone::times(1, &e.secrets);
    assert_eq!(refused(Store::open(e.paths.clone(), &secrets)), DISAGREES);
    assert_eq!(root_key(&e), key);
    drop(Store::open(e.paths.clone(), &secrets).unwrap());

    std::fs::remove_dir_all(&e.paths.data_dir).unwrap();
    // It is found at the second look: the new store gets it.
    drop(Store::open(e.paths.clone(), &SaysNone::times(1, &e.secrets)).unwrap());
    assert_eq!(root_key(&e), key);
    drop(Store::open(e.paths.clone(), &*e.secrets).unwrap());
    std::fs::remove_dir_all(&e.paths.data_dir).unwrap();
    // It is not: no store is made with a key that nobody keeps.
    assert_eq!(refused(Store::open(e.paths.clone(), &SaysNone::times(2, &e.secrets))), DISAGREES);
    assert_eq!(root_key(&e), key);
    assert!(!e.paths.db().exists());
}

/// What a `SecretStore` was asked, in order, and what it fails at.
struct Asked {
    real: Arc<MemorySecretStore>,
    asked: std::sync::Mutex<Vec<&'static str>>,
    fails: Option<&'static str>,
}

impl Asked {
    fn of(real: &Arc<MemorySecretStore>, fails: Option<&'static str>) -> Asked {
        Asked { real: real.clone(), asked: Default::default(), fails }
    }
    fn ask(&self, what: &'static str) -> Result<(), SecretStoreError> {
        self.asked.lock().unwrap().push(what);
        if self.fails == Some(what) { Err(SecretStoreError::Platform("keychain locked".into())) } else { Ok(()) }
    }
    fn take(&self) -> Vec<&'static str> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

impl SecretStore for Asked {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
        self.ask("get")?;
        self.real.get(key)
    }
    fn put(&self, key: &SecretKey, value: &SecretValue) -> Result<(), SecretStoreError> {
        self.ask("put")?;
        self.real.put(key, value)
    }
    fn add(&self, key: &SecretKey, value: &SecretValue) -> Result<bool, SecretStoreError> {
        self.ask("add")?;
        self.real.add(key, value)
    }
    fn delete(&self, key: &SecretKey) -> Result<bool, SecretStoreError> {
        self.ask("delete")?;
        self.real.delete(key)
    }
    fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
        self.ask("keys")?;
        self.real.keys()
    }
}

/// REQ-SEC-05: a new store gets its key with one look and one key made, and a
/// start that finds the key asks nothing more (D270).
#[test]
fn sec_05_a_start_asks_no_more_than_it_needs() {
    let e = env();
    let secrets = Asked::of(&e.secrets, None);
    drop(Store::open(e.paths.clone(), &secrets).unwrap());
    assert_eq!(secrets.take(), ["get", "add"], "a new store");
    let key = root_key(&e);
    drop(Store::open(e.paths.clone(), &secrets).unwrap());
    assert_eq!(secrets.take(), ["get"], "the key is there");
    assert_eq!(root_key(&e), key);
}

/// REQ-SEC-05: the key is missing only when the secret store says so twice, in
/// two ways. One that is locked, at either question, has not said so (D270).
#[test]
fn sec_05_a_key_is_missing_only_when_that_is_said_twice() {
    for (gone, fails, says, asked) in [
        (true, None, NO_KEY, &["get", "keys"][..]),
        (true, Some("get"), "store key: secret store error: keychain locked", &["get"]),
        (true, Some("keys"), "store key: secret store error: keychain locked", &["get", "keys"]),
        (false, Some("get"), "store key: secret store error: keychain locked", &["get"]),
    ] {
        let (e, s) = seeded();
        drop(s);
        // Another item of Fini's is no sign of this one.
        e.secrets.put(&SecretKey::new(SecretKind::McpClientToken).named("other"), &SecretValue::from("x")).unwrap();
        if gone {
            e.secrets.delete(&SecretKey::cache_root()).unwrap();
        }
        let (key, n, file) = (root_key(&e), e.secrets.len(), std::fs::read(e.paths.db()).unwrap());
        let secrets = Asked::of(&e.secrets, fails);
        assert_eq!(refused(Store::open(e.paths.clone(), &secrets)), says, "{gone} {fails:?}");
        assert_eq!(secrets.take(), asked, "{gone} {fails:?}");
        assert_eq!((root_key(&e), e.secrets.len(), std::fs::read(e.paths.db()).unwrap()), (key, n, file), "{gone} {fails:?}: nothing changed");
    }
}

/// REQ-SEC-05: an empty `fini.db` holds nothing that an older key sealed.
#[test]
fn sec_05_an_empty_file_is_no_store() {
    let e = env();
    std::fs::create_dir_all(&e.paths.data_dir).unwrap();
    std::fs::write(e.paths.db(), b"").unwrap();
    drop(Store::open(e.paths.clone(), &*e.secrets).unwrap());
    assert!(root_key(&e).is_some());
}

/// A store whose first page can't be read says the same as one under another
/// key. Either way the key stays, and so does the file.
#[test]
fn sec_05_a_store_that_does_not_open_keeps_its_key_and_file() {
    for (what, at) in [("salt", 3), ("first page", 700)] {
        let (e, s) = seeded();
        drop(s);
        let key = root_key(&e);
        let mut file = std::fs::read(e.paths.db()).unwrap();
        file[at] ^= 0xff;
        std::fs::write(e.paths.db(), &file).unwrap();
        for _ in 0..2 {
            assert!(matches!(Store::open(e.paths.clone(), &*e.secrets), Err(StoreError::WrongKey)), "{what}");
        }
        assert_eq!(root_key(&e), key, "{what}");
        assert_eq!(std::fs::read(e.paths.db()).unwrap(), file, "{what}");
    }
}

// ---------------------------------------------------------------- PLT-15

/// REQ-PLT-15: WAL through the keyed connection, one writer across
/// processes via writer.lock, sealed blobs that zstd cannot read, evicted
/// blobs fall back to re-fetch, and migrations upgrade without data loss.
#[test]
fn plt_15_wal_writer_lock_sealed_blobs_and_migration() {
    let (e, s) = seeded();
    assert_eq!(s.journal_mode().unwrap(), "wal");
    // A second opener (fini-sendd) cannot take the lock while the app holds it.
    assert!(matches!(Store::open(e.paths.clone(), &*e.secrets), Err(StoreError::Locked)));
    assert!(Store::try_open(e.paths.clone(), &*e.secrets).unwrap().is_none());
    // Blobs: not zstd frames on disk (zstd magic 28 B5 2F FD), no subject.
    let body = format!("Subject: {SUBJECT}\r\n\r\nbody text").into_bytes();
    let p = s.blobs().put(&"acct-p".into(), &"m1".into(), &BlobKind::Body, &body).unwrap();
    let raw = std::fs::read(&p).unwrap();
    assert_ne!(&raw[..4], &[0x28, 0xB5, 0x2F, 0xFD]);
    assert!(blob::zstd_decode(&raw).is_err());
    assert_eq!(any_file_contains(&[s.blobs().root()], SUBJECT.as_bytes()), None);
    assert_eq!(&**s.blobs().get(&"acct-p".into(), &"m1".into(), &BlobKind::Body).unwrap().unwrap(), &body[..]);
    // Deleting the blob cache: the body is reported missing so sync re-fetches it.
    std::fs::remove_dir_all(s.blobs().root()).unwrap();
    assert!(s.blobs().get(&"acct-p".into(), &"m1".into(), &BlobKind::Body).unwrap().is_none());
    // After the app closes, the lock is free again.
    drop(s);
    let s = Store::try_open(e.paths.clone(), &*e.secrets).unwrap().expect("lock released");
    drop(s);
    // Migration: a v1 file opened by a build with a v2 migration keeps its data.
    let keys = StoreKeys::load_or_create(&*e.secrets, &e.paths.db()).unwrap();
    let mut c = schema::open_keyed(&e.paths.db(), &keys).unwrap();
    let mut v2: Vec<&str> = schema::MIGRATIONS.to_vec();
    v2.push("ALTER TABLE messages ADD COLUMN importance INTEGER NOT NULL DEFAULT 0;");
    assert_eq!(schema::migrate_with(&mut c, &v2).unwrap(), v2.len() as u32);
    let (subj, imp): (String, i64) = c.query_row("SELECT subject, importance FROM messages WHERE id='m1'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((subj.as_str(), imp), (SUBJECT, 0));
}

/// The writer actor serialises concurrent writes from many threads.
#[test]
fn plt_15_single_writer_actor_serialises_concurrent_writes() {
    let (_e, s) = seeded();
    let s = Arc::new(s);
    let hs: Vec<_> = (0..8)
        .map(|t| {
            let s = s.clone();
            std::thread::spawn(move || {
                for i in 0..25 {
                    s.upsert_message(&msg("acct-p", &format!("w{t}-{i}"), "concurrent"), "", "").unwrap();
                }
            })
        })
        .collect();
    hs.into_iter().for_each(|h| h.join().unwrap());
    let n: i64 = s.read(|c| Ok(c.query_row("SELECT count(*) FROM messages WHERE subject='concurrent'", [], |r| r.get(0))?)).unwrap();
    assert_eq!(n, 200);
}

/// Triage label deltas round-trip through the store.
#[test]
fn store_applies_and_reverts_triage_deltas() {
    let (_e, s) = seeded();
    let a: AccountId = "acct-p".into();
    let before = s.thread_messages(&a, &"t-m1".into()).unwrap();
    let plan = TriageAction::Done.plan(&before);
    s.apply_label_deltas(&a, &plan).unwrap();
    assert!(!s.message(&a, &"m1".into()).unwrap().unwrap().in_inbox());
    let inv: Vec<_> = plan.iter().map(|d| d.inverse()).collect();
    s.apply_label_deltas(&a, &inv).unwrap();
    assert_eq!(s.thread_messages(&a, &"t-m1".into()).unwrap(), before);
}

// ---------------------------------------------------------------- SEC-06

/// REQ-SEC-06: a cached PDF attachment and the raw source are sealed: the
/// PDF does not start `%PDF`, and no cache file contains the Message-ID or
/// subject, nor names the account. The app keeps raw source in a second cache:
/// fini-app's `sec_06_…` test has both.
#[test]
fn sec_06_blob_cache_encrypted_pdf_and_raw_source() {
    let (e, s) = seeded();
    let (a, m): (AccountId, MessageId) = ("acct-p".into(), "m1".into());
    let mid = "<m1.unique-msgid@mail.example.com>";
    let pdf = format!("%PDF-1.7\n1 0 obj << /Title ({SUBJECT}) >> endobj\n%%EOF").into_bytes();
    let raw = format!("Message-ID: {mid}\r\nSubject: {SUBJECT}\r\n\r\nhello").into_bytes();
    let pdf_path = s.blobs().put(&a, &m, &BlobKind::Attachment("2".into()), &pdf).unwrap();
    s.blobs().put(&a, &m, &BlobKind::RawSource, &raw).unwrap();
    s.blobs().put(&a, &m, &BlobKind::RenderedHtml, format!("<h1>{SUBJECT}</h1>").as_bytes()).unwrap();
    s.blobs().put(&a, &m, &BlobKind::Body, format!("{SUBJECT}: hello").as_bytes()).unwrap();
    let files = files_under(&e.paths.cache_dir);
    assert_eq!(files.len(), 4, "one for each kind: {files:?}");
    assert_ne!(&std::fs::read(&pdf_path).unwrap()[..4], b"%PDF");
    for needle in [mid.as_bytes(), SUBJECT.as_bytes(), b"m1.unique-msgid", b"%PDF", b"hello"] {
        assert_eq!(any_file_contains(&[&e.paths.cache_dir], needle), None);
    }
    for f in &files {
        // Below the cache folder only: the folder it is in may have any name.
        let p = f.strip_prefix(&e.paths.cache_dir).unwrap().to_string_lossy();
        assert!(!p.contains("acct-p") && !p.contains("m1"), "{p}");
    }
    // Only the key from this root opens them.
    let other = BlobCache::new(s.blobs().root().into(), StoreKeys { names: s.keys.names, ..StoreKeys::derive(&[9u8; 32]) }).unwrap();
    for (kind, plain) in [(BlobKind::Attachment("2".into()), &pdf), (BlobKind::RawSource, &raw)] {
        assert_eq!(&**s.blobs().get(&a, &m, &kind).unwrap().unwrap(), &plain[..]);
        assert!(matches!(other.get(&a, &m, &kind), Err(StoreError::Crypto)));
    }
    // Tampering is detected.
    let mut bytes = std::fs::read(&pdf_path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&pdf_path, bytes).unwrap();
    assert!(matches!(s.blobs().get(&a, &m, &BlobKind::Attachment("2".into())), Err(StoreError::Crypto)));
}

// ---------------------------------------------------------- SEC-07, SEC-37

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

/// REQ-SEC-07: every hand-off lands in the 0700 decrypt dir as a 0400 file;
/// closing Quick Look removes only its copy; quit empties the directory; a
/// crash (no wipe) is cleaned at the next launch before anything else.
#[cfg(unix)]
#[test]
fn sec_07_decrypt_dir_handoffs_modes_and_lifecycle() {
    let e = env();
    let parent = e.paths.decrypt_parent();
    let mut d = DecryptDir::start_session(&parent).unwrap();
    let ql = d.hand_off(HandOff::QuickLook, "report.pdf", b"%PDF-1", "a@example.com").unwrap();
    let drag = d.hand_off(HandOff::DragOut, "../../etc/evil.pdf", b"%PDF-2", "a@example.com").unwrap();
    let copy = d.hand_off(HandOff::Copy, "sheet.xlsx", b"PK", "a@example.com").unwrap();
    let with = d.hand_off(HandOff::OpenWith, "notes.txt", b"notes", "a@example.com").unwrap();
    let web = d.hand_off(HandOff::OpenInBrowser, "message.html", b"<p>hi</p>", "a@example.com").unwrap();
    // Every path handed out (the log) is inside the decrypt directory.
    assert_eq!(d.handed_out().len(), 5);
    for (_, p) in d.handed_out() {
        assert!(p.starts_with(d.path()), "{p:?}");
    }
    assert_eq!(drag.file_name().unwrap(), "evil.pdf");
    assert_eq!(mode(d.path()), 0o700);
    for p in [&ql, &drag, &copy, &with, &web] {
        assert_eq!(mode(p), 0o400, "{p:?}");
    }
    // Quick Look closes: its copy goes, the others stay readable.
    assert_eq!(d.close_quick_look().unwrap(), 1);
    assert!(!ql.exists());
    assert_eq!(std::fs::read(&with).unwrap(), b"notes");
    // Quit: the directory is empty.
    d.wipe().unwrap();
    assert!(files_under(d.path()).is_empty());
    drop(d);
    // kill -9: the session never wipes. The next launch cleans it first.
    let mut crashed = DecryptDir::start_session(&parent).unwrap();
    crashed.hand_off(HandOff::Open, "a.pdf", b"x", "a@example.com").unwrap();
    std::mem::forget(crashed);
    assert_eq!(files_under(&parent).len(), 1);
    let next = DecryptDir::start_session(&parent).unwrap();
    assert!(files_under(&parent).is_empty());
    assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 1); // only the new, empty session dir
    drop(next);
}

/// REQ-SEC-37: previewed, dragged-out and saved files carry
/// `com.apple.quarantine` naming Fini.
#[cfg(target_os = "macos")]
#[test]
fn sec_37_quarantine_on_preview_drag_and_save() {
    let e = env();
    let mut d = DecryptDir::start_session(e.paths.decrypt_parent()).unwrap();
    let preview = d.hand_off(HandOff::QuickLook, "a.pdf", b"x", "sender@example.com").unwrap();
    let drag = d.hand_off(HandOff::DragOut, "b.zip", b"PK", "sender@example.com").unwrap();
    let saved = e.paths.cache_dir.join("saved.zip");
    std::fs::create_dir_all(&e.paths.cache_dir).unwrap();
    decrypt::write_external(&saved, b"PK", "sender@example.com").unwrap();
    for p in [&preview, &drag, &saved] {
        let q = decrypt::read_quarantine(p).unwrap_or_else(|| panic!("no quarantine on {p:?}"));
        assert!(q.starts_with("0081;"), "{q}");
        assert!(q.contains(";Fini;"), "{q}");
    }
    // The xattr tool agrees.
    let out = std::process::Command::new("/usr/bin/xattr").args(["-p", "com.apple.quarantine"]).arg(&saved).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("Fini"));
}

// ---------------------------------------------------------------- SEC-09

/// REQ-SEC-09: "Always for this sender" / domain / message choices persist,
/// apply to a second message, and are revocable from Settings.
#[test]
fn sec_09_remote_content_allow_per_message_sender_domain_and_revoke() {
    let (_e, s) = seeded();
    assert!(!s.remote_allowed("<m1@x>", "news@shop.example").unwrap());
    s.allow_remote(RemoteAllowKind::Message, "<m1@x>").unwrap();
    assert!(s.remote_allowed("<m1@x>", "news@shop.example").unwrap());
    assert!(!s.remote_allowed("<m2@x>", "news@shop.example").unwrap());
    s.allow_remote(RemoteAllowKind::Sender, "News@Shop.example").unwrap();
    assert!(s.remote_allowed("<m2@x>", "news@shop.example").unwrap(), "second message from the sender loads without asking");
    assert!(!s.remote_allowed("<m3@x>", "other@shop.example").unwrap());
    s.allow_remote(RemoteAllowKind::Domain, "shop.example").unwrap();
    assert!(s.remote_allowed("<m3@x>", "other@shop.example").unwrap());
    assert_eq!(s.remote_allows().unwrap().len(), 3);
    // Removing the entries in Settings blocks them again on the next open.
    assert!(s.revoke_remote(RemoteAllowKind::Sender, "news@shop.example").unwrap());
    assert!(s.revoke_remote(RemoteAllowKind::Domain, "shop.example").unwrap());
    assert!(!s.remote_allowed("<m2@x>", "news@shop.example").unwrap());
}

// ---------------------------------------------------------- FTS5 (S3)

/// S3 / REQ-PLT-26 / REQ-SEC-38: FTS5 inside SQLCipher: MATCH finds subject,
/// body and attachment text; nothing readable outside the encrypted file.
#[test]
fn sec_38_plt_26_fts5_inside_sqlcipher() {
    let (e, s) = seeded();
    s.upsert_message(&msg("acct-p", "m2", "Lunch plans"), "Meet at the café", "Statement of work: quixotically scoped").unwrap();
    let hits = s.search("zanzibarite", &[], 10).unwrap();
    assert_eq!(hits.iter().map(|h| h.message.as_str()).collect::<Vec<_>>(), vec!["m1"]);
    assert_eq!(s.search("quixotically", &[], 10).unwrap()[0].message.as_str(), "m2");
    assert_eq!(s.search("cafe", &[], 10).unwrap().len(), 1, "diacritics folded");
    assert!(s.search("zanzibarite", &["other".into()], 10).unwrap().is_empty());
    assert!(s.search("\"unbalanced OR NEAR(", &[], 10).is_ok(), "operators in input are inert");
    // Reindexing replaces, never duplicates.
    s.upsert_message(&msg("acct-p", "m1", SUBJECT), "Please pay the zanzibarite amount by Friday.", "").unwrap();
    assert_eq!(s.search("zanzibarite", &[], 10).unwrap().len(), 1);
    // Trigram autocomplete.
    let ac = s.autocomplete("ende", 5).unwrap();
    assert!(ac.iter().any(|a| a.email == "sender@example.com"));
    drop(s);
    for w in [&b"zanzibarite"[..], b"quixotically", b"Lunch plans"] {
        assert_eq!(any_file_contains(&[&e.paths.data_dir, &e.paths.cache_dir], w), None);
    }
    assert!(files_under(&e.paths.data_dir).iter().all(|f| {
        let n = f.file_name().unwrap().to_string_lossy();
        n.starts_with("fini.db") || n == LOCK_FILE
    }));
}

// ---------------------------------------------------------- SEC-28/29/30

/// REQ-SEC-28 (Keychain part), REQ-SEC-29, REQ-SEC-30: wiping an account
/// deletes its SecretStore items, every row, FTS entries and cache files,
/// keeps audit rows redacted, and produces the report.
#[test]
fn sec_30_wipe_account_and_report_also_sec_28_29() {
    let (e, s) = seeded();
    let (p, d): (AccountId, AccountId) = ("acct-p".into(), "acct-d".into());
    s.upsert_account(&gmail("acct-d", "sam.sample@deverge.example")).unwrap();
    s.upsert_message(&msg("acct-d", "d1", "Deverge board pack"), "keep this", "").unwrap();
    e.secrets.put(&SecretKey::for_account(SecretKind::GoogleRefreshToken, p.clone()), &"1//refresh-p".into()).unwrap();
    e.secrets.put(&SecretKey::for_account(SecretKind::GoogleRefreshToken, d.clone()), &"1//refresh-d".into()).unwrap();
    s.blobs().put(&p, &"m1".into(), &BlobKind::Body, b"body").unwrap();
    s.blobs().put(&p, &"m1".into(), &BlobKind::Attachment("1".into()), b"att").unwrap();
    s.writer()
        .call(|c| {
            c.execute("INSERT INTO audit (ts_ms,client,tool,account_id,message_ids,before,after,outcome,prev_hash,hash) VALUES (1,'bob','set_labels','acct-p','[\"m1\"]','[\"INBOX\"]','[\"ai/x\"]','applied','0','h')", [])?;
            c.execute("INSERT INTO snoozes VALUES ('acct-p','t-m1',5)", [])?;
            Ok(())
        })
        .unwrap();
    let report = s.wipe_account(&p, &*e.secrets, Some(RevokeOutcome::Revoked)).unwrap();
    // Keychain items for the account are gone; the other account's remain.
    assert!(e.secrets.get(&SecretKey::for_account(SecretKind::GoogleRefreshToken, p.clone())).unwrap().is_none());
    assert!(e.secrets.get(&SecretKey::for_account(SecretKind::GoogleRefreshToken, d.clone())).unwrap().is_some());
    // Zero rows for the account in every table, except redacted audit rows.
    let counts = s
        .read(|c| {
            let tables: Vec<String> = c
                .prepare("SELECT name FROM sqlite_master WHERE type='table' AND sql LIKE '%account_id%' AND name NOT LIKE 'message_fts_%' AND name NOT LIKE 'address_trigram_%'")?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            let mut out = vec![];
            for t in tables {
                let n: i64 = c.query_row(&format!("SELECT count(*) FROM {t} WHERE account_id='acct-p'"), [], |r| r.get(0))?;
                out.push((t, n));
            }
            out.push(("accounts".into(), c.query_row("SELECT count(*) FROM accounts WHERE id='acct-p'", [], |r| r.get(0))?));
            let red: (String, String) = c.query_row("SELECT message_ids, before FROM audit WHERE account_id='acct-p'", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok((out, red))
        })
        .unwrap();
    for (t, n) in &counts.0 {
        assert_eq!(*n, if t == "audit" { 1 } else { 0 }, "{t}");
    }
    assert_eq!(counts.1, ("[]".to_string(), "[redacted]".to_string()));
    // MATCH for a word only that account had returns nothing; the other account is intact.
    assert!(s.search("zanzibarite", &[], 10).unwrap().is_empty());
    assert_eq!(s.search("board", &[], 10).unwrap().len(), 1);
    assert!(s.blobs().get(&p, &"m1".into(), &BlobKind::Body).unwrap().is_none());
    // The report (REQ-SEC-30).
    assert_eq!(report.files_deleted, 2);
    assert_eq!(report.secrets_deleted, 1);
    assert_eq!(report.audit_kept_redacted, 1);
    let text = report.to_text();
    assert!(text.contains("Access revoked at the provider"), "{text}");
    assert!(text.contains("Rows deleted: "));
    assert!(text.contains("Cache files deleted: 2"));
    assert!(text.contains("Audit entries kept (redacted): 1"));
    let ms = fini_core::wipe::WipeReport { revoke: Some(RevokeOutcome::TokensDeletedRemoveGrantAt("https://account.live.com/consent/Manage".into())), ..report };
    assert!(ms.to_text().contains("Tokens deleted; remove Fini's access at https://account.live.com/consent/Manage"));
}

// ------------------------------------------------- SEC-01, SEC-02 (Google half)

/// REQ-SEC-01, Google half: with two Google accounts and one MCP client,
/// every secret is only in the SecretStore. A recursive search of Fini's
/// Application Support and Caches directories for each value and its base64
/// form finds nothing. A store whose SecretStore refuses (release build
/// without its profile) stores nothing and fails to open.
#[test]
fn sec_01_google_half_secrets_only_in_secret_store() {
    let e = env();
    let secrets: Vec<(SecretKey, &str)> = vec![
        (SecretKey::for_account(SecretKind::GoogleRefreshToken, "acct-p".into()), "1//0gPersonalRefreshTokenValueAAAA"),
        (SecretKey::for_account(SecretKind::GoogleRefreshToken, "acct-d".into()), "1//0gDevergeRefreshTokenValueBBBBB"),
        (SecretKey::new(SecretKind::GoogleClientSecret).named("byo-client"), "GOCSPX-clientSecretValueCCCC"),
        (SecretKey::new(SecretKind::McpClientToken).named("claude-code"), "rmcp_ClientTokenValueDDDDDDDD"),
    ];
    for (k, v) in &secrets {
        e.secrets.put(k, &SecretValue::from(*v)).unwrap();
    }
    {
        let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
        s.upsert_account(&gmail("acct-p", "sam.sample@personal.example")).unwrap();
        s.upsert_account(&gmail("acct-d", "sam.sample@deverge.example")).unwrap();
        for i in 0..5 {
            s.upsert_message(&msg("acct-p", &format!("p{i}"), "hello"), "body", "").unwrap();
            s.blobs().put(&"acct-d".into(), &format!("d{i}").into(), &BlobKind::Body, b"Subject: x\r\n\r\nbody").unwrap();
        }
        let _d = DecryptDir::start_session(e.paths.decrypt_parent()).unwrap();
    }
    let root = e.secrets.get(&SecretKey::cache_root()).unwrap().unwrap();
    let mut needles: Vec<Vec<u8>> = secrets.iter().flat_map(|(_, v)| [v.as_bytes().to_vec(), b64(v.as_bytes()).into_bytes()]).collect();
    needles.push(root.expose().to_vec());
    needles.push(b64(root.expose()).into_bytes());
    for n in &needles {
        assert_eq!(any_file_contains(&[&e.paths.data_dir, &e.paths.cache_dir], n), None, "secret found on disk");
    }
    // Release build without the profile: refuses, stores nothing.
    let e2 = env();
    let refusing = MemorySecretStore::without_entitlement();
    assert!(matches!(Store::open(e2.paths.clone(), &refusing), Err(StoreError::Secret(SecretStoreError::MissingEntitlement))));
    assert!(!e2.paths.db().exists());
}

/// REQ-SEC-02, Google half: the access-token type zeroizes on drop, and
/// after a session that used Google access tokens and quit, no file Fini
/// wrote contains the exact token values the harness captured.
#[test]
fn sec_02_google_half_access_token_zeroized_and_never_on_disk() {
    fn assert_zeroize_on_drop<T: zeroize::ZeroizeOnDrop + zeroize::Zeroize>() {}
    assert_zeroize_on_drop::<AccessToken>();
    let mut t = AccessToken::new("ya29.a0AfB_byCapturedGoogleTokenOne", 0);
    zeroize::Zeroize::zeroize(&mut t);
    assert_eq!(t.expose(), "");

    let captured = ["ya29.a0AfB_byCapturedGoogleTokenOne", "ya29.a0AfB_byCapturedGoogleTokenTwo"];
    let e = env();
    {
        let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
        s.upsert_account(&gmail("acct-p", "sam.sample@personal.example")).unwrap();
        for (i, tok) in captured.iter().enumerate() {
            // A sync session: the token authorises requests and is dropped.
            let token = AccessToken::new(*tok, 3_600_000);
            let header = token.bearer_header();
            assert!(header.starts_with("Bearer ya29."));
            let mut m = msg("acct-p", &format!("s{i}"), "synced");
            m.snippet = format!("{token:?}"); // even a careless Debug write leaks nothing
            s.upsert_message(&m, "synced body", "").unwrap();
        }
        let mut d = DecryptDir::start_session(e.paths.decrypt_parent()).unwrap();
        d.hand_off(HandOff::Open, "x.txt", b"x", "a@example.com").unwrap();
    } // quit
    for tok in captured {
        assert_eq!(any_file_contains(&[&e.paths.data_dir, &e.paths.cache_dir], tok.as_bytes()), None);
        assert_eq!(any_file_contains(&[&e.paths.data_dir, &e.paths.cache_dir], &tok.as_bytes()[5..]), None);
    }
}

/// S3 spike facts, printed for docs/spikes/fts5-sqlcipher.md.
#[test]
fn s3_spike_reports_cipher_provider_and_fts5() {
    let (_e, s) = seeded();
    let (prov, ver, sqlite, fts5): (String, String, String, i64) = s
        .read(|c| {
            Ok((
                c.query_row("PRAGMA cipher_provider", [], |r| r.get(0))?,
                c.query_row("PRAGMA cipher_version", [], |r| r.get(0))?,
                c.query_row("SELECT sqlite_version()", [], |r| r.get(0))?,
                c.query_row("SELECT sqlite_compileoption_used('ENABLE_FTS5')", [], |r| r.get(0))?,
            ))
        })
        .unwrap();
    println!("S3: cipher_provider={prov} cipher_version={ver} sqlite={sqlite} fts5={fts5}");
    assert_eq!(fts5, 1);
    assert!(!prov.is_empty());
}

// ---------------------------------------- sync state, outbox, scheduled sends

/// REQ-PLT-16's durable outbox and the sync cursors survive a relaunch.
#[test]
fn plt_16_outbox_and_sync_state_survive_relaunch() {
    let e = env();
    let a: AccountId = "acct-p".into();
    {
        let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
        s.put_state(&a, "cursor", b"history:1234").unwrap();
        s.put_state(&a, "label:Label_1", b"Receipts").unwrap();
        s.put_state(&a, "label:Label_2", b"Travel").unwrap();
        let s1 = s.outbox_push(&a, b"op1", 1).unwrap();
        let s2 = s.outbox_push(&a, b"op2", 2).unwrap();
        s.outbox_push(&"other".into(), b"x", 3).unwrap();
        let s3 = s.outbox_push(&a, b"op3", 4).unwrap();
        assert!(s1 < s2 && s2 < s3);
        assert_eq!(s.outbox_ack(&a, s2).unwrap(), 2);
    } // quit mid-cycle
    let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
    assert_eq!(s.get_state(&a, "cursor").unwrap().as_deref(), Some(&b"history:1234"[..]));
    assert_eq!(s.state_with_prefix(&a, "label:").unwrap().len(), 2);
    assert_eq!(s.outbox(&a).unwrap().into_iter().map(|(_, p)| p).collect::<Vec<_>>(), vec![b"op3".to_vec()]);
    assert_eq!(s.outbox(&"other".into()).unwrap().len(), 1);
    s.delete_state(&a, "cursor").unwrap();
    assert!(s.get_state(&a, "cursor").unwrap().is_none());
}

/// Entries of the outbox can be changed in their place or taken out (REQ-TRI-47,
/// D207): the order stays, and another account's entries are not touched.
#[test]
fn tri_47_outbox_entries_are_rewritten_in_their_place() {
    let e = env();
    let (a, b): (AccountId, AccountId) = ("a".into(), "b".into());
    let left = |s: &Store, id: &AccountId| s.outbox(id).unwrap().into_iter().map(|(_, p)| String::from_utf8(p).unwrap()).collect::<Vec<_>>();
    {
        let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
        let seqs: Vec<u64> = ["1", "2", "3"].iter().map(|p| s.outbox_push(&a, p.as_bytes(), 1).unwrap()).collect();
        let other = s.outbox_push(&b, b"x", 1).unwrap();
        s.outbox_rewrite(&a, vec![(seqs[0], Some(b"one".to_vec())), (seqs[1], None), (other, None)]).unwrap();
        assert_eq!(left(&s, &a), ["one", "3"]);
    }
    let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
    assert_eq!((left(&s, &a), left(&s, &b)), (vec!["one".to_string(), "3".to_string()], vec!["x".to_string()]));
}

/// fini-sendd's path: it takes writer.lock itself, then opens the store
/// on that lock; the queue yields due sends and records results.
#[test]
fn plt_25_scheduled_queue_with_sendd_lock() {
    let e = env();
    {
        let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
        // While the app holds the store, sendd cannot take the lock.
        assert!(WriterLock::try_acquire(&e.paths.data_dir).unwrap().is_none());
        for (id, due) in [("s1", 1_000), ("s2", 2_000), ("s3", 9_000)] {
            s.schedule_send(&queue::ScheduledRow {
                id: id.into(),
                provider: "gmail".into(),
                message: fini_core::send::OutgoingMessage { account: "acct-p".into(), draft: Some(format!("d-{id}").into()), thread: None, rfc822: b"Subject: x\r\n\r\ny".to_vec() },
                due_at_ms: due,
            })
            .unwrap();
        }
    }
    let lock = WriterLock::try_acquire(&e.paths.data_dir).unwrap().expect("app quit");
    let s = Store::open_with_lock(e.paths.clone(), &*e.secrets, lock).unwrap();
    let due = s.due_sends(5_000).unwrap();
    assert_eq!(due.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["s1", "s2"]);
    assert_eq!(due[0].message.draft.as_ref().unwrap().as_str(), "d-s1");
    s.record_send("s1", &queue::ScheduledStatus::Sent("m-99".into()), 5_000).unwrap();
    s.record_send("s2", &queue::ScheduledStatus::Retry("503".into()), 5_000).unwrap();
    assert_eq!(s.due_sends(5_000).unwrap().len(), 1, "a retry stays pending");
    s.record_send("s2", &queue::ScheduledStatus::Overdue, 6_000).unwrap();
    assert_eq!(s.remaining_scheduled("gmail").unwrap(), 2, "s2 overdue + s3 pending");
    assert!(s.events().unwrap().iter().any(|(k, d)| k == "scheduled_sent" && d == "s1: m-99"));
    assert!(s.record_send("nope", &queue::ScheduledStatus::Overdue, 1).is_err());
}

/// The raw-source cache key for fini-render is derived from the root key:
/// stable across opens, distinct from the store's other keys.
#[test]
fn raw_source_key_derived_from_root() {
    let (e, s) = seeded();
    let k1 = *s.raw_source_key();
    drop(s);
    let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
    assert_eq!(*s.raw_source_key(), k1);
    let root = e.secrets.get(&SecretKey::cache_root()).unwrap().unwrap();
    let keys = StoreKeys::derive(root.expose());
    assert!(k1 != keys.db && k1 != keys.blob && k1 != keys.names);
    assert_ne!(&k1[..], root.expose());
}

// ------------------------------------------------------- attachment metadata

fn att(id: &str, msg: &str, part: &str, date: i64) -> attachments::AttachmentRecord {
    use attachments::*;
    AttachmentRecord {
        id: id.into(),
        account: "acct-p".into(),
        message: msg.into(),
        thread: format!("t-{msg}").into(),
        part_id: part.into(),
        filename: format!("{id}.pdf"),
        declared_type: "application/pdf".into(),
        sniffed_type: None,
        size: 12_345,
        sha256: None,
        disposition: Disposition::Attachment,
        content_id: None,
        sender: "billing@example.com".into(),
        date_ms: date,
        subject: "Invoice".into(),
        state: AttachmentState::MetadataOnly,
        risk: Risk::None,
        pinned: false,
        last_used_ms: None,
    }
}

/// 06 "Model": attachment metadata recorded at sync survives reopening the
/// store; upsert updates in place; list by message and list all.
#[test]
fn att_model_attachment_metadata_survives_reopen() {
    use attachments::*;
    let e = env();
    {
        let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
        s.upsert_attachment(&att("a1", "m1", "1", 10)).unwrap();
        s.upsert_attachment(&att("a2", "m1", "2", 10)).unwrap();
        s.upsert_attachment(&att("a3", "m2", "1", 20)).unwrap();
        // Downloaded later: sniffed type, actual size, hash, cached and pinned.
        let mut a1 = att("a1", "m1", "1", 10);
        a1.sniffed_type = Some("application/pdf".into());
        a1.size = 12_000;
        a1.sha256 = Some("ab".repeat(32));
        a1.state = AttachmentState::Pinned;
        a1.pinned = true;
        a1.risk = Risk::Caution;
        a1.disposition = Disposition::Inline;
        a1.content_id = Some("img1@x".into());
        a1.last_used_ms = Some(99);
        s.upsert_attachment(&a1).unwrap();
    }
    let s = Store::open(e.paths.clone(), &*e.secrets).unwrap();
    let m1 = s.attachments_for_message(&"acct-p".into(), &"m1".into()).unwrap();
    assert_eq!(m1.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["a1", "a2"]);
    assert_eq!(m1[0].size, 12_000);
    assert_eq!(m1[0].state, AttachmentState::Pinned);
    assert!(m1[0].pinned);
    assert_eq!(m1[0].risk, Risk::Caution);
    assert_eq!(m1[0].disposition, Disposition::Inline);
    assert_eq!(m1[0].content_id.as_deref(), Some("img1@x"));
    assert_eq!(m1[0].last_used_ms, Some(99));
    assert_eq!(m1[1], att("a2", "m1", "2", 10));
    let all = s.attachments().unwrap();
    assert_eq!(all.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["a3", "a1", "a2"], "newest first");
}

/// Sync's message write keeps a body already indexed, creates a placeholder
/// account when needed, and delete removes the row, labels and FTS entry.
#[test]
fn plt_16_synced_message_upsert_keeps_body_index_and_delete_cleans_up() {
    let (_e, s) = seeded();
    let mut m = msg("acct-p", "m1", SUBJECT);
    m.snippet = "short".into();
    s.upsert_synced_message(&m).unwrap();
    assert_eq!(s.search("zanzibarite", &[], 10).unwrap().len(), 1, "body index kept");
    // An account sync has not registered yet.
    s.upsert_synced_message(&msg("acct-new", "n1", "Hello quokka")).unwrap();
    assert!(s.message(&"acct-new".into(), &"n1".into()).unwrap().is_some());
    assert_eq!(s.search("quokka", &[], 10).unwrap().len(), 1);
    s.set_auth_verdict(&"acct-new".into(), &"n1".into(), "{}").unwrap();
    assert_eq!(s.auth_verdict(&"acct-new".into(), &"n1".into()).unwrap().as_deref(), Some("{}"));
    assert!(s.delete_message(&"acct-new".into(), &"n1".into()).unwrap());
    assert!(s.message(&"acct-new".into(), &"n1".into()).unwrap().is_none());
    assert!(s.search("quokka", &[], 10).unwrap().is_empty());
}

// ------------------------------------------------- what a message leaves behind

/// REQ-PRV-12: a message deleted at the provider takes its cached files along,
/// also those found only through its attachment rows. Nobody else's go.
#[test]
fn prv_12_a_deleted_message_takes_its_cached_files() {
    let (_e, s) = seeded();
    s.upsert_account(&gmail("acct-d", "d@example.com")).unwrap();
    s.upsert_message(&msg("acct-p", "m2", "Other"), "x", "").unwrap();
    s.upsert_message(&msg("acct-d", "m1", "Same id"), "x", "").unwrap();
    let (p, d): (AccountId, AccountId) = ("acct-p".into(), "acct-d".into());
    let part = || BlobKind::Attachment("0.7".into());
    for (a, m) in [(&p, "m1"), (&p, "m2"), (&d, "m1")] {
        s.upsert_attachment(&crate::attachments::AttachmentRecord { account: a.clone(), ..att(&format!("{a}-{m}"), m, "0.7", 10) }).unwrap();
        for k in [BlobKind::Body, BlobKind::RenderedHtml, part()] {
            s.blobs().put(a, &m.into(), &k, b"bytes").unwrap();
        }
    }
    assert!(s.delete_message(&p, &"m1".into()).unwrap());
    for k in [BlobKind::Body, BlobKind::RenderedHtml, part()] {
        assert!(!s.blobs().contains(&p, &"m1".into(), &k), "{k:?} is still here");
        assert!(s.blobs().contains(&p, &"m2".into(), &k), "{k:?} of another message");
        assert!(s.blobs().contains(&d, &"m1".into(), &k), "{k:?} of another account");
    }
    assert!(!s.delete_message(&p, &"m1".into()).unwrap(), "gone already");
}

/// A message is known by its row or by sync's own record, in any account.
#[test]
fn sec_29_message_ids_are_those_of_every_account() {
    let (_e, s) = seeded();
    s.upsert_account(&gmail("acct-d", "d@example.com")).unwrap();
    s.upsert_message(&msg("acct-d", "d1", "Row"), "x", "").unwrap();
    // No accounts row: one whose removal was cut short, or only synced.
    s.put_state(&"acct-z".into(), "sync.msg:z1", b"{}").unwrap();
    s.put_state(&"acct-z".into(), "sync.cursor", b"1").unwrap();
    s.put_state(&"acct-z".into(), "sync.msh", b"1").unwrap();
    let set = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<std::collections::HashSet<_>>();
    assert_eq!(s.all_message_ids("sync.msg:").unwrap(), set(&["m1", "d1", "z1"]));
    assert_eq!(s.message_ids(&"acct-z".into(), "sync.msg:").unwrap(), set(&["z1"]));
    assert_eq!(s.held_ids(["m1", "z1", "gone", "cursor"], "sync.msg:").unwrap(), set(&["m1", "z1"]));
    s.writer().call(|c| Ok(c.execute_batch("ALTER TABLE messages RENAME TO elsewhere")?)).unwrap();
    assert!(s.all_message_ids("sync.msg:").is_err() && s.held_ids(["z1"], "sync.msg:").is_err(), "a failed read is no answer");
}
