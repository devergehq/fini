//! fini-store: Fini's local store (14 "Local store", 15 D2).
//!
//! - **SQLCipher** through `rusqlite` (`bundled-sqlcipher`), keyed with a
//!   key derived from the cache root key held in the `SecretStore`
//!   ([`keys`]); the key is never written to disk (REQ-SEC-05).
//! - **Migrations** embedded in the binary, run at open ([`schema`]).
//! - **One writer**: in-process, the [`writer::Writer`] actor owns the only
//!   write connection; across processes, an exclusive lock on
//!   `writer.lock` (fini-sendd takes it non-blocking, 14 "Process model").
//! - **Encrypted blob cache** for bodies, attachments, rendered HTML and raw
//!   source ([`blob`], REQ-SEC-06).
//! - **FTS5 search tables** inside the encrypted file ([`search`], decisions
//!   D39/D60, REQ-SEC-38).
//! - The **decrypt directory** for hand-offs ([`decrypt`], REQ-SEC-07/37).
//! - **Account wipe** ([`wipe`], REQ-SEC-29/30).

pub mod attachments;
pub mod blob;
pub mod decrypt;
mod damage;
mod ids;
pub mod keys;
pub mod queue;
pub mod schema;
pub mod search;
pub mod swap;
pub mod wipe;
pub mod writer;

use fini_core::account::{Account, Ownership, ProviderKind, StateStorage};
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::label::Label;
use fini_core::mail::{Address, Message};
use fini_core::secret::{SecretStore, SecretStoreError};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
pub use fini_platform::lock::WriterLock;

pub use blob::{BlobCache, BlobKind};
pub use damage::Rows;
pub use decrypt::{DecryptDir, HandOff};
pub use keys::StoreKeys;
pub use writer::Writer;

/// File name of the database inside the store directory.
pub const DB_FILE: &str = "fini.db";
/// Cross-process writer lock (14 "Process model"), held through
/// `fini_platform::lock::WriterLock`.
pub const LOCK_FILE: &str = fini_platform::lock::LOCK_FILE;

#[derive(Debug)]
pub enum StoreError {
    Sql(rusqlite::Error),
    Io(std::io::Error),
    Secret(SecretStoreError),
    /// The key does not open the database.
    WrongKey,
    /// There is a `fini.db` and no root key: the secret store said so twice, in two
    /// ways (D270). No new one is made (D262).
    KeyMissing,
    /// Another store is taking the place of this one: [`swap::settle`] comes first.
    Swapping,
    /// The Keychain's root key is not 32 bytes.
    BadRootKey,
    /// Another process (the app, or fini-sendd) holds `writer.lock`.
    Locked,
    Crypto,
    Random(String),
    WriterGone,
    Other(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Sql(e) => write!(f, "store: {e}"),
            StoreError::Io(e) => write!(f, "store io: {e}"),
            StoreError::Secret(e) => write!(f, "store key: {e}"),
            StoreError::WrongKey => f.write_str("store key does not open fini.db"),
            StoreError::KeyMissing => f.write_str("the key of fini.db is missing"),
            StoreError::Swapping => f.write_str("the store is being replaced"),
            StoreError::BadRootKey => f.write_str("cache root key has the wrong length"),
            StoreError::Locked => f.write_str("another Fini process holds the store"),
            StoreError::Crypto => f.write_str("blob failed authentication"),
            StoreError::Random(e) => write!(f, "random: {e}"),
            StoreError::WriterGone => f.write_str("store writer stopped"),
            StoreError::Other(m) => f.write_str(m),
        }
    }
}
impl std::error::Error for StoreError {}

impl StoreError {
    /// For the log: SQLite's own text can name the folder, and so the person.
    pub fn without_path(&self) -> String {
        match self {
            StoreError::Sql(e) => format!("store: {:?}", e.sqlite_error_code()),
            StoreError::Io(e) => format!("store io: {:?}", e.kind()),
            e => e.to_string(),
        }
    }

    /// What SQLCipher says of a page it can't read, and what it goes on saying on that
    /// connection. Another connection may well read it, or at least all the others. Not a
    /// wrong key, a full disk or a file that can't be opened.
    pub(crate) fn is_bad_read(&self) -> bool {
        use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase, SystemIoFailure};
        matches!(self, StoreError::Sql(e) if matches!(e.sqlite_error_code(), Some(DatabaseCorrupt | NotADatabase | SystemIoFailure)))
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sql(e)
    }
}
impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}
impl From<SecretStoreError> for StoreError {
    fn from(e: SecretStoreError) -> Self {
        StoreError::Secret(e)
    }
}

/// Where the store lives.
#[derive(Clone, Debug)]
pub struct StorePaths {
    /// `~/Library/Application Support/Fini` (fini.db, writer.lock).
    pub data_dir: PathBuf,
    /// `~/Library/Caches/Fini` (blobs/, decrypt/).
    pub cache_dir: PathBuf,
}

impl StorePaths {
    pub fn db(&self) -> PathBuf {
        self.data_dir.join(DB_FILE)
    }
    pub fn blobs(&self) -> PathBuf {
        self.cache_dir.join("blobs")
    }
    pub fn decrypt_parent(&self) -> PathBuf {
        self.cache_dir.join("decrypt")
    }
}

/// The open store. Holds `writer.lock` for its whole life.
pub struct Store {
    paths: StorePaths,
    keys: StoreKeys,
    writer: Writer,
    readers: Mutex<Vec<Connection>>,
    /// The accounts whose list has rows that can't be read.
    damaged: Mutex<std::collections::HashMap<AccountId, damage::Damage>>,
    /// See [`Store::keep_for_run`].
    kept: Mutex<std::collections::HashMap<(AccountId, String), Vec<u8>>>,
    /// The log has a failed read.
    told: AtomicBool,
    blobs: BlobCache,
    /// `None` when the caller holds the lock and lends it ([`Store::open_under_lock`]).
    _lock: Option<WriterLock>,
}

impl Store {
    /// Open (creating on first launch), taking `writer.lock` without
    /// waiting. Fails with [`StoreError::Locked`] if another process holds it.
    pub fn open(paths: StorePaths, secrets: &dyn SecretStore) -> Result<Store, StoreError> {
        Self::open_waiting(paths, secrets, Duration::ZERO)
    }

    /// As [`Store::open`], waiting up to `wait` for the lock.
    pub fn open_waiting(paths: StorePaths, secrets: &dyn SecretStore, wait: Duration) -> Result<Store, StoreError> {
        std::fs::create_dir_all(&paths.data_dir)?;
        let lock = WriterLock::acquire_within(&paths.data_dir, wait, || {})?.ok_or(StoreError::Locked)?;
        Self::open_with_lock(paths, secrets, lock)
    }

    /// Open while already holding `writer.lock` (fini-sendd's `run` takes
    /// the lock first, then opens the queue). A second `flock` from the same
    /// process on a new descriptor would conflict with the first.
    pub fn open_with_lock(paths: StorePaths, secrets: &dyn SecretStore, lock: WriterLock) -> Result<Store, StoreError> {
        Self::open_inner(paths, secrets, Some(lock))
    }

    /// Open while the caller holds `writer.lock` and keeps it: fini-sendd's
    /// `run` takes the lock, lends it to the queue opener, and drops the
    /// queue before the lock. The borrow is the proof the lock is held; the
    /// caller must drop the store before releasing the lock.
    pub fn open_under_lock(paths: StorePaths, secrets: &dyn SecretStore, _held: &WriterLock) -> Result<Store, StoreError> {
        Self::open_inner(paths, secrets, None)
    }

    fn open_inner(paths: StorePaths, secrets: &dyn SecretStore, lock: Option<WriterLock>) -> Result<Store, StoreError> {
        std::fs::create_dir_all(&paths.data_dir)?;
        blob::set_mode(&paths.data_dir, 0o700)?;
        std::fs::create_dir_all(&paths.cache_dir)?;
        if let Err(e) = keys::forget_looks(&paths.data_dir) {
            tracing::warn!(error = %e.kind(), "store: an old copy could not be deleted; the next start tries again");
        }
        if swap::under_way(&paths)? {
            return Err(StoreError::Swapping);
        }
        let keys = StoreKeys::load_or_create(secrets, &paths.db())?;
        let mut conn = schema::open_keyed(&paths.db(), &keys)?;
        schema::migrate(&mut conn)?;
        blob::set_mode(&paths.db(), 0o600)?;
        let blobs = BlobCache::new(paths.blobs(), keys.clone())?;
        let (db, k) = (paths.db(), keys.clone());
        // Not one in place of a file that is gone.
        let open = move || db.exists().then(|| schema::open_keyed(&db, &k)).unwrap_or_else(|| Err(StoreError::Other("the store is gone".into())));
        Ok(Store { writer: Writer::spawn(conn, Box::new(open)), readers: Mutex::new(vec![]), damaged: Mutex::default(), kept: Mutex::default(), told: AtomicBool::new(false), blobs, keys, paths, _lock: lock })
    }

    /// For fini-sendd: `Ok(None)` when the app holds the lock, so the
    /// helper exits without opening the database.
    pub fn try_open(paths: StorePaths, secrets: &dyn SecretStore) -> Result<Option<Store>, StoreError> {
        match Self::open(paths, secrets) {
            Ok(s) => Ok(Some(s)),
            Err(StoreError::Locked) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn paths(&self) -> &StorePaths {
        &self.paths
    }
    pub fn writer(&self) -> &Writer {
        &self.writer
    }
    pub fn blobs(&self) -> &BlobCache {
        &self.blobs
    }
    /// Key for fini-render's `RawSourceCache::new` (see [`StoreKeys::raw_source_key`]).
    pub fn raw_source_key(&self) -> zeroize::Zeroizing<[u8; 32]> {
        self.keys.raw_source_key()
    }

    /// Run a read on a pooled read connection. One that failed for want of a page is run
    /// once more, on a new connection.
    pub fn read<R>(&self, f: impl Fn(&Connection) -> Result<R, StoreError>) -> Result<R, StoreError> {
        match self.read_once(&f) {
            Err(e) if e.is_bad_read() && self.paths.db().exists() => {
                if !self.told.swap(true, Ordering::SeqCst) {
                    tracing::error!(error = %e, "store: a read failed and is tried once more; said once per launch");
                }
                // The others opened the same file: they may have met the same page.
                self.readers.lock().unwrap().clear();
                self.read_once(&f)
            }
            r => r,
        }
    }

    /// A connection that failed goes on failing, also for what is whole: it is not used again.
    fn read_once<R>(&self, f: impl FnOnce(&Connection) -> Result<R, StoreError>) -> Result<R, StoreError> {
        let had = self.readers.lock().unwrap().pop();
        let conn = match had {
            Some(c) => c,
            None => {
                let c = schema::open_keyed(&self.paths.db(), &self.keys)?;
                c.pragma_update(None, "query_only", true)?;
                c
            }
        };
        let r = f(&conn);
        if !r.as_ref().is_err_and(StoreError::is_bad_read) {
            self.readers.lock().unwrap().push(conn);
        }
        r
    }

    // ---- accounts ----

    pub fn upsert_account(&self, a: &Account) -> Result<(), StoreError> {
        let a = a.clone();
        self.writer.call(move |c| {
            c.execute(
                "INSERT INTO accounts (id,email,display_name,provider,ownership,state_storage,screener_on)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(id) DO UPDATE SET email=?2, display_name=?3, provider=?4, ownership=?5,
                   state_storage=?6, screener_on=?7",
                params![
                    a.id.as_str(),
                    a.email,
                    a.display_name,
                    provider_str(a.provider),
                    a.ownership.as_str(),
                    match a.state_storage {
                        StateStorage::OnAccount => "on_account",
                        StateStorage::LocalOnly => "local_only",
                    },
                    a.screener_on
                ],
            )?;
            Ok(())
        })
    }

    pub fn accounts(&self) -> Result<Vec<Account>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare("SELECT id,email,display_name,provider,ownership,state_storage,screener_on FROM accounts ORDER BY id")?;
            let rows = st.query_map([], |r| {
                Ok(Account {
                    id: AccountId::new(r.get::<_, String>(0)?),
                    email: r.get(1)?,
                    display_name: r.get(2)?,
                    provider: parse_provider(&r.get::<_, String>(3)?),
                    ownership: Ownership::parse(&r.get::<_, String>(4)?).unwrap_or(Ownership::Client),
                    state_storage: if r.get::<_, String>(5)? == "on_account" { StateStorage::OnAccount } else { StateStorage::LocalOnly },
                    screener_on: r.get(6)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// The accounts that are or were at this address, the one with the most mail first.
    pub fn accounts_at(&self, address: &str, provider: ProviderKind) -> Result<Vec<Account>, StoreError> {
        let mut at: Vec<Account> = self.accounts()?;
        at.retain(|a| a.provider == provider && !a.email.is_empty() && a.email.eq_ignore_ascii_case(address));
        if at.len() > 1 {
            let count = |a: &Account| self.read(|c| Ok(c.query_row("SELECT count(*) FROM messages WHERE account_id=?1", params![a.id.as_str()], |r| r.get::<_, i64>(0))?));
            let mut counted = at.into_iter().map(|a| Ok((count(&a)?, a))).collect::<Result<Vec<_>, StoreError>>()?;
            counted.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
            at = counted.into_iter().map(|(_, a)| a).collect();
        }
        Ok(at)
    }

    /// The account is on its way out: nobody gets it back by its address.
    pub fn forget_address(&self, account: &AccountId) -> Result<(), StoreError> {
        let a = account.clone();
        self.writer.call(move |c| {
            c.execute("UPDATE accounts SET email='' WHERE id=?1", params![a.as_str()])?;
            Ok(())
        })
    }

    // ---- messages ----

    /// Insert or replace a message, its labels and its search entry in one
    /// transaction (decisions D60: the index is written with the message).
    /// `body_text` and `attachment_text` feed only the FTS index.
    pub fn upsert_message(&self, m: &Message, body_text: &str, attachment_text: &str) -> Result<(), StoreError> {
        let (m, body, att) = (m.clone(), body_text.to_owned(), attachment_text.to_owned());
        self.writer.transaction(move |tx| {
            write_message(tx, &m)?;
            search::index_message(tx, &m, &body, &att)?;
            Ok(())
        })
    }

    /// Batch form of [`Store::upsert_message`]: one transaction for the
    /// whole batch (what sync uses for a page of messages).
    pub fn upsert_messages(&self, batch: Vec<(Message, String, String)>) -> Result<(), StoreError> {
        self.writer.transaction(move |tx| {
            for (m, body, att) in &batch {
                write_message(tx, m)?;
                search::index_message(tx, m, body, att)?;
            }
            Ok(())
        })
    }

    pub fn message(&self, account: &AccountId, id: &MessageId) -> Result<Option<Message>, StoreError> {
        let (a, i) = (account.clone(), id.clone());
        self.read(move |c| read_message(c, &a, &i))
    }

    pub fn thread_messages(&self, account: &AccountId, thread: &ThreadId) -> Result<Vec<Message>, StoreError> {
        let (a, t) = (account.clone(), thread.clone());
        self.read(move |c| {
            let ids: Vec<String> = c
                .prepare("SELECT id FROM messages WHERE account_id=?1 AND thread_id=?2 ORDER BY date_ms")?
                .query_map(params![a.as_str(), t.as_str()], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            let mut out = Vec::new();
            for id in ids {
                if let Some(m) = read_message(c, &a, &MessageId::new(id))? {
                    out.push(m);
                }
            }
            Ok(out)
        })
    }

    /// Write a message as sync cached it (row and labels), without touching
    /// a body already indexed: the FTS row is created from the headers and
    /// snippet only when none exists, so a later full-body index is kept.
    /// Creates a placeholder account row if the account is not registered
    /// yet (the app's `upsert_account` fills it in), so a synced message
    /// always has a row for its sync-time verdict (REQ-SEC-14).
    pub fn upsert_synced_message(&self, m: &Message) -> Result<(), StoreError> {
        let m = m.clone();
        self.writer.transaction(move |tx| write_synced(tx, &m))
    }

    /// Add messages the account does not have, each with its bytes under its key,
    /// unless `on` is off by the time the writer comes to it. All of them or none.
    /// One that is here already stays as it is.
    pub fn add_synced_messages(&self, account: &AccountId, batch: Vec<(String, Vec<u8>, Message)>, on: &Arc<AtomicBool>) -> Result<(), StoreError> {
        let (a, on) = (account.clone(), on.clone());
        self.writer.transaction(move |tx| {
            if !on.load(Ordering::SeqCst) {
                return Ok(());
            }
            for (key, value, m) in &batch {
                if tx.execute("INSERT OR IGNORE INTO account_state VALUES (?1,?2,?3)", params![a.as_str(), key, value])? > 0 {
                    write_synced(tx, m)?;
                }
            }
            Ok(())
        })
    }

    /// Delete one message, its labels, search entry, attachment rows and
    /// cached files
    /// (sync saw it deleted at the provider).
    pub fn delete_message(&self, account: &AccountId, id: &MessageId) -> Result<bool, StoreError> {
        let (a, i) = (account.clone(), id.clone());
        let (there, parts) = self.writer.transaction(move |tx| {
            // A cached file is found by its part id, which goes with the row.
            let parts: Vec<String> = tx
                .prepare("SELECT part_id FROM attachments WHERE account_id=?1 AND message_id=?2")?
                .query_map(params![a.as_str(), i.as_str()], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            tx.execute(
                "DELETE FROM message_fts WHERE rowid=(SELECT rowid FROM messages WHERE account_id=?1 AND id=?2)",
                params![a.as_str(), i.as_str()],
            )?;
            tx.execute("DELETE FROM attachments WHERE account_id=?1 AND message_id=?2", params![a.as_str(), i.as_str()])?;
            tx.execute("DELETE FROM message_labels WHERE account_id=?1 AND message_id=?2", params![a.as_str(), i.as_str()])?;
            Ok((tx.execute("DELETE FROM messages WHERE account_id=?1 AND id=?2", params![a.as_str(), i.as_str()])? > 0, parts))
        })?;
        self.blobs.remove_message(account, id, &parts)?;
        Ok(there)
    }

    /// Apply label deltas (a triage action) atomically.
    pub fn apply_label_deltas(&self, account: &AccountId, deltas: &[fini_core::triage::LabelDelta]) -> Result<(), StoreError> {
        let (a, ds) = (account.clone(), deltas.to_vec());
        self.writer.transaction(move |tx| {
            for d in &ds {
                for l in &d.remove {
                    tx.execute("DELETE FROM message_labels WHERE account_id=?1 AND message_id=?2 AND label=?3", params![a.as_str(), d.message.as_str(), l.name()])?;
                }
                for l in &d.add {
                    tx.execute("INSERT OR IGNORE INTO message_labels VALUES (?1,?2,?3)", params![a.as_str(), d.message.as_str(), l.name()])?;
                }
            }
            Ok(())
        })
    }

    // ---- remote content (REQ-SEC-09) ----

    pub fn allow_remote(&self, kind: RemoteAllowKind, value: &str) -> Result<(), StoreError> {
        let v = value.to_ascii_lowercase();
        self.writer.call(move |c| {
            c.execute("INSERT OR IGNORE INTO remote_content_allow VALUES (?1,?2)", params![kind.as_str(), v])?;
            Ok(())
        })
    }

    pub fn revoke_remote(&self, kind: RemoteAllowKind, value: &str) -> Result<bool, StoreError> {
        let v = value.to_ascii_lowercase();
        self.writer.call(move |c| Ok(c.execute("DELETE FROM remote_content_allow WHERE kind=?1 AND value=?2", params![kind.as_str(), v])? > 0))
    }

    /// Every allow entry, for Settings → Privacy & Security.
    pub fn remote_allows(&self) -> Result<Vec<(RemoteAllowKind, String)>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare("SELECT kind, value FROM remote_content_allow ORDER BY kind, value")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            let mut out = vec![];
            for row in rows {
                let (k, v) = row?;
                if let Some(k) = RemoteAllowKind::parse(&k) {
                    out.push((k, v));
                }
            }
            Ok(out)
        })
    }

    /// Whether remote content may load for this message (REQ-SEC-09):
    /// allowed for the message, its sender address, or its sender domain.
    pub fn remote_allowed(&self, rfc822_id: &str, sender: &str) -> Result<bool, StoreError> {
        let id = rfc822_id.to_ascii_lowercase();
        let s = sender.to_ascii_lowercase();
        let d = fini_core::account::domain_of(&s).to_owned();
        self.read(move |c| {
            let n: i64 = c.query_row(
                "SELECT count(*) FROM remote_content_allow WHERE (kind='message' AND value=?1) OR (kind='sender' AND value=?2) OR (kind='domain' AND value=?3)",
                params![id, s, d],
                |r| r.get(0),
            )?;
            Ok(n > 0)
        })
    }

    /// Store the sync-time authentication verdict JSON (REQ-SEC-14).
    pub fn set_auth_verdict(&self, account: &AccountId, id: &MessageId, json: &str) -> Result<(), StoreError> {
        let (a, i, j) = (account.clone(), id.clone(), json.to_owned());
        self.writer.call(move |c| {
            c.execute("UPDATE messages SET auth=?3 WHERE account_id=?1 AND id=?2", params![a.as_str(), i.as_str(), j])?;
            Ok(())
        })
    }

    pub fn auth_verdict(&self, account: &AccountId, id: &MessageId) -> Result<Option<String>, StoreError> {
        let (a, i) = (account.clone(), id.clone());
        self.read(move |c| Ok(c.query_row("SELECT auth FROM messages WHERE account_id=?1 AND id=?2", params![a.as_str(), i.as_str()], |r| r.get(0)).optional()?.flatten()))
    }

    /// `PRAGMA journal_mode` through the keyed connection (REQ-PLT-15).
    pub fn journal_mode(&self) -> Result<String, StoreError> {
        self.read(|c| Ok(c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?))
    }
}

/// What a remote-content allow entry covers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RemoteAllowKind {
    Message,
    Sender,
    Domain,
}

impl RemoteAllowKind {
    fn as_str(self) -> &'static str {
        match self {
            RemoteAllowKind::Message => "message",
            RemoteAllowKind::Sender => "sender",
            RemoteAllowKind::Domain => "domain",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s {
            "message" => Some(RemoteAllowKind::Message),
            "sender" => Some(RemoteAllowKind::Sender),
            "domain" => Some(RemoteAllowKind::Domain),
            _ => None,
        }
    }
}

fn provider_str(p: ProviderKind) -> &'static str {
    match p {
        ProviderKind::Gmail => "gmail",
        ProviderKind::Microsoft => "microsoft",
        ProviderKind::Imap => "imap",
        ProviderKind::Jmap => "jmap",
    }
}
fn parse_provider(s: &str) -> ProviderKind {
    match s {
        "microsoft" => ProviderKind::Microsoft,
        "imap" => ProviderKind::Imap,
        "jmap" => ProviderKind::Jmap,
        _ => ProviderKind::Gmail,
    }
}

// Addresses are stored as `name \x1f email` records joined by `\x1e`.
fn enc_addrs(a: &[Address]) -> String {
    a.iter().map(enc_addr).collect::<Vec<_>>().join("\u{1e}")
}
fn enc_addr(a: &Address) -> String {
    format!("{}\u{1f}{}", a.name.as_deref().unwrap_or(""), a.email)
}
fn dec_addr(s: &str) -> Address {
    let (n, e) = s.split_once('\u{1f}').unwrap_or(("", s));
    Address { name: if n.is_empty() { None } else { Some(n.into()) }, email: e.into() }
}
fn dec_addrs(s: &str) -> Vec<Address> {
    if s.is_empty() {
        vec![]
    } else {
        s.split('\u{1e}').map(dec_addr).collect()
    }
}

/// A message as sync cached it, see [`Store::upsert_synced_message`].
fn write_synced(tx: &rusqlite::Transaction<'_>, m: &Message) -> Result<(), StoreError> {
    tx.execute(
        "INSERT OR IGNORE INTO accounts (id,email,display_name,provider,ownership,state_storage,screener_on)
         VALUES (?1,'','','gmail','mine','on_account',0)",
        params![m.account_id.as_str()],
    )?;
    write_message(tx, m)?;
    let indexed: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM message_fts WHERE rowid=(SELECT rowid FROM messages WHERE account_id=?1 AND id=?2))",
        params![m.account_id.as_str(), m.id.as_str()],
        |r| r.get(0),
    )?;
    if !indexed {
        search::index_message(tx, m, &m.snippet, "")?;
    }
    Ok(())
}

fn write_message(tx: &rusqlite::Transaction<'_>, m: &Message) -> Result<(), StoreError> {
    let a = m.account_id.as_str();
    tx.execute(
        "INSERT INTO threads (account_id,id,subject,last_date_ms) VALUES (?1,?2,?3,?4)
         ON CONFLICT(account_id,id) DO UPDATE SET last_date_ms=max(last_date_ms, ?4)",
        params![a, m.thread_id.as_str(), m.subject, m.date_ms],
    )?;
    tx.execute(
        "INSERT INTO messages (account_id,id,thread_id,rfc822_id,from_addr,reply_to,to_addrs,cc_addrs,subject,snippet,date_ms,history_id)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
         ON CONFLICT(account_id,id) DO UPDATE SET thread_id=?3, rfc822_id=?4, from_addr=?5, reply_to=?6, to_addrs=?7,
           cc_addrs=?8, subject=?9, snippet=?10, date_ms=?11, history_id=?12",
        params![
            a,
            m.id.as_str(),
            m.thread_id.as_str(),
            m.rfc822_id,
            enc_addr(&m.from),
            enc_addrs(&m.reply_to),
            enc_addrs(&m.to),
            enc_addrs(&m.cc),
            m.subject,
            m.snippet,
            m.date_ms,
            m.history_id.map(|h| h as i64)
        ],
    )?;
    tx.execute("DELETE FROM message_labels WHERE account_id=?1 AND message_id=?2", params![a, m.id.as_str()])?;
    for l in &m.labels {
        tx.execute("INSERT INTO message_labels VALUES (?1,?2,?3)", params![a, m.id.as_str(), l.name()])?;
    }
    Ok(())
}

fn read_message(c: &Connection, a: &AccountId, id: &MessageId) -> Result<Option<Message>, StoreError> {
    let row = c
        .query_row(
            "SELECT thread_id,rfc822_id,from_addr,reply_to,to_addrs,cc_addrs,subject,snippet,date_ms,history_id FROM messages WHERE account_id=?1 AND id=?2",
            params![a.as_str(), id.as_str()],
            |r| {
                Ok(Message {
                    id: id.clone(),
                    thread_id: ThreadId::new(r.get::<_, String>(0)?),
                    account_id: a.clone(),
                    rfc822_id: r.get(1)?,
                    from: dec_addr(&r.get::<_, String>(2)?),
                    reply_to: dec_addrs(&r.get::<_, String>(3)?),
                    to: dec_addrs(&r.get::<_, String>(4)?),
                    cc: dec_addrs(&r.get::<_, String>(5)?),
                    subject: r.get(6)?,
                    snippet: r.get(7)?,
                    date_ms: r.get(8)?,
                    labels: Default::default(),
                    history_id: r.get::<_, Option<i64>>(9)?.map(|h| h as u64),
                })
            },
        )
        .optional()?;
    let Some(mut m) = row else { return Ok(None) };
    let mut st = c.prepare("SELECT label FROM message_labels WHERE account_id=?1 AND message_id=?2")?;
    m.labels = st.query_map(params![a.as_str(), id.as_str()], |r| r.get::<_, String>(0))?.map(|l| l.map(|l| Label::parse(&l))).collect::<Result<_, _>>()?;
    Ok(Some(m))
}

#[cfg(test)]
mod tests;
