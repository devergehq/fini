//! What sync persists per account: the message cache, the cursor, the full-resync
//! progress, the outbox of label operations and the send-as list.
//!
//! `fini_store::Store` (SQLCipher) implements `SyncStore` in [`crate::durable`]; the
//! in-memory `MemorySyncStore` serves tests. A test "relaunch" builds a new engine over the
//! same store (or reopens the SQLCipher store), so everything here must survive the engine
//! being dropped mid-cycle.

use fini_mime::localauth::LocalAuthResult;
use fini_provider::model::{LabelOp, MessageMeta, SendAsAlias, SyncCursor};
use serde::{Deserialize, Serialize};
use fini_provider::AccountId;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// What is asked for is there, or may be, and can't be read: never "not there" and never
/// "empty" (decisions.md D250). Holds the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable(pub String);

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not read from the store: {}", self.0)
    }
}

pub type Read<T> = Result<T, Unreadable>;

/// An account's messages.
#[derive(Clone, Debug, Default)]
pub struct Listed {
    /// All that can be read.
    pub messages: Vec<MessageMeta>,
    /// There are others, which can't be read.
    pub incomplete: bool,
    /// The store is still looking for what can be read: the next list may have more.
    pub looking: bool,
}

/// Why a full sync is running.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FullSyncReason {
    /// The account was just added.
    Initial,
    /// `history.list` returned 404 (REQ-PRV-13).
    CursorExpired,
}

/// Which part of the mailbox a full sync is listing (REQ-PRV-42). A first sync lists the
/// last 90 days, first their inbox mail with its sources, then the rest; then the older
/// inbox and everything else at backfill priority, rows only, while new mail keeps
/// arriving through `history.list`. The older inbox's sources come after all of it. A
/// resync after an expired cursor lists everything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FullSyncPhase {
    /// The whole inbox with its sources: how Fini 0.1.30 and earlier began. One it left
    /// half done goes on as it was, then takes the same way as the others.
    Inbox,
    RecentInbox,
    Recent,
    OlderInbox,
    /// All mail. Progress saved before phases existed resumes here.
    #[default]
    Backfill,
}

impl FullSyncPhase {
    /// The provider search the phase lists by (`None`: all mail).
    pub fn query(self) -> Option<&'static str> {
        match self {
            FullSyncPhase::Inbox | FullSyncPhase::OlderInbox => Some("in:inbox"),
            FullSyncPhase::RecentInbox => Some("in:inbox newer_than:90d"),
            FullSyncPhase::Recent => Some("newer_than:90d"),
            FullSyncPhase::Backfill => None,
        }
    }

    /// Whether the phase fetches each message whole.
    pub fn with_source(self) -> bool {
        matches!(self, FullSyncPhase::Inbox | FullSyncPhase::RecentInbox)
    }

    /// Whether the account is in use already, with new mail arriving beside the phase.
    pub fn in_background(self) -> bool {
        matches!(self, FullSyncPhase::OlderInbox | FullSyncPhase::Backfill)
    }
}

/// Resumable full-sync progress, saved after every completed page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FullSyncProgress {
    pub reason: FullSyncReason,
    /// The cursor taken before the first page; it becomes the stored cursor once the
    /// priority phases are done (or at the end of a resync).
    pub cursor_at_start: SyncCursor,
    /// `None` before the first page of the current phase.
    pub next_page_token: Option<String>,
    pub pages_done: u32,
    pub messages_fetched: u32,
    #[serde(default)]
    pub phase: FullSyncPhase,
    /// Messages in the mailbox when the sync began, if the provider said.
    #[serde(default)]
    pub total: Option<u64>,
    /// When the sync began (ms since the epoch): mail dated later arrived during it and
    /// is new mail, not history.
    #[serde(default)]
    pub started_ms: Option<u64>,
}

/// One queued label operation (REQ-PLT-16). Label operations are idempotent, so a replay
/// after a crash or a failed batch is safe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboxEntry {
    pub seq: u64,
    pub queued: QueuedOp,
}

/// What is saved of a queued operation.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueuedOp {
    #[serde(flatten)]
    pub op: LabelOp,
    /// Message and label, as in `op`, where the operation changed nothing: the message
    /// had the label it adds, or lacked the one it removes. If the provider refuses the
    /// operation, these stay as they are. Entries saved before 0.1.41 have none (D216).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<(String, String)>,
    /// The provider refused the operation, with this status and message. It is undone and
    /// never sent again; it stays until the user has been told, over a relaunch too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<(u16, String)>,
}

pub trait SyncStore: Send + Sync {
    fn message(&self, account: &AccountId, id: &str) -> Read<Option<MessageMeta>>;
    /// Whether the account has the message, also if it can't be read.
    fn held(&self, account: &AccountId, id: &str) -> Read<bool>;
    /// The ids of all messages, also of those that can't be read.
    fn ids(&self, account: &AccountId) -> Read<HashSet<String>>;
    /// `false`: it could not be saved, or not whole. It is to be saved again.
    fn put_message(&self, account: &AccountId, meta: MessageMeta) -> bool;
    /// Adds the messages the account does not have; one that is here stays as it
    /// is. All of them or none, and on disk when this returns. Nothing once `on`
    /// is off, as for [`SyncStore::save_state_while`].
    fn add_messages(&self, account: &AccountId, metas: Vec<MessageMeta>, on: &Arc<AtomicBool>) -> Result<(), String>;
    fn remove_message(&self, account: &AccountId, id: &str);
    fn messages(&self, account: &AccountId) -> Read<Listed>;

    fn cursor(&self, account: &AccountId) -> Read<Option<SyncCursor>>;
    fn set_cursor(&self, account: &AccountId, cursor: Option<SyncCursor>);

    fn full_sync(&self, account: &AccountId) -> Read<Option<FullSyncProgress>>;
    fn set_full_sync(&self, account: &AccountId, p: Option<FullSyncProgress>);

    /// Appends to the outbox and returns the entry's sequence number. An error: the
    /// outbox does not have it.
    fn enqueue(&self, account: &AccountId, op: QueuedOp) -> Result<u64, String>;
    /// [`SyncStore::enqueue`] that also keeps `value` under `key`: both are on
    /// disk when this returns, or neither.
    fn enqueue_with(&self, account: &AccountId, op: QueuedOp, key: &str, value: &[u8]) -> Result<u64, String>;
    /// The outbox, oldest first.
    fn outbox(&self, account: &AccountId) -> Read<Vec<OutboxEntry>>;
    /// Gives entries another operation, in their place, or takes them out
    /// (`None`). All of them or none, and on disk when this returns.
    fn rewrite_outbox(&self, account: &AccountId, changes: Vec<(u64, Option<QueuedOp>)>) -> Result<(), String>;

    fn send_as(&self, account: &AccountId) -> Read<(Vec<SendAsAlias>, Option<u64>)>;
    fn set_send_as(&self, account: &AccountId, aliases: Vec<SendAsAlias>, refreshed_at_ms: u64);

    /// Label id → name, from the last mailbox listing.
    fn label_names(&self, account: &AccountId) -> Read<HashMap<String, String>>;
    fn set_label_names(&self, account: &AccountId, names: HashMap<String, String>);

    /// The sync-time local DKIM/DMARC result stored with the message (REQ-SEC-14). Stores
    /// that keep no verdicts answer `None`, and sync then verifies again next time.
    fn local_auth(&self, _account: &AccountId, _id: &str) -> Read<Option<LocalAuthResult>> {
        Ok(None)
    }
    /// Stores the sync-time result with the message (REQ-SEC-14).
    fn set_local_auth(&self, _account: &AccountId, _id: &str, _result: &LocalAuthResult) {}

    /// Bytes the app keeps for the account under `key` (its triage state,
    /// D187). A failed read is an error, never "nothing saved": the caller must
    /// not write over what it could not read.
    fn saved_state(&self, account: &AccountId, key: &str) -> Result<Option<Vec<u8>>, String>;
    /// Every key saved under `prefix`, with its bytes. Fails like `saved_state`.
    fn saved_states(&self, account: &AccountId, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, String>;
    /// Keeps each value under its key; `None` deletes it. All of them or none,
    /// and on disk when this returns.
    fn save_states(&self, account: &AccountId, changes: Vec<(String, Option<Vec<u8>>)>) -> Result<(), String>;
    /// One key of [`SyncStore::save_states`].
    fn save_state(&self, account: &AccountId, key: &str, value: Option<&[u8]>) -> Result<(), String> {
        self.save_states(account, vec![(key.into(), value.map(<[u8]>::to_vec))])
    }
    /// [`SyncStore::save_state`], unless `on` is off by the time the store comes
    /// to it: turn it off, wipe the account, and no write lands after that.
    fn save_state_while(&self, account: &AccountId, key: &str, value: Option<Vec<u8>>, on: &Arc<AtomicBool>) -> Result<(), String>;
}

#[derive(Default)]
struct AccountData {
    messages: BTreeMap<String, MessageMeta>,
    cursor: Option<SyncCursor>,
    full_sync: Option<FullSyncProgress>,
    outbox: VecDeque<OutboxEntry>,
    next_seq: u64,
    send_as: Vec<SendAsAlias>,
    send_as_at: Option<u64>,
    labels: HashMap<String, String>,
    local_auth: HashMap<String, LocalAuthResult>,
    saved: BTreeMap<String, Vec<u8>>,
}

/// See [`MemorySyncStore::before_state_while`].
pub type BeforeSave = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// See [`MemorySyncStore::fail_reads`].
pub type ReadFails = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// In-memory `SyncStore`. Shared through an `Arc`, it outlives any one engine.
#[derive(Default)]
pub struct MemorySyncStore {
    data: Mutex<HashMap<AccountId, AccountData>>,
    state_reads_fail: AtomicBool,
    state_writes_fail: Mutex<Option<&'static str>>,
    panics: Mutex<Option<&'static str>>,
    /// How many more times the outbox can be saved, and whether it panics after that.
    outbox_saves: Mutex<Option<(usize, bool)>>,
    pushes_fail: AtomicBool,
    before_state_while: Mutex<Option<BeforeSave>>,
    read_fails: Mutex<Option<ReadFails>>,
    /// Label names that could not be saved.
    names_kept: Mutex<HashMap<AccountId, HashMap<String, String>>>,
}

impl MemorySyncStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn with<R>(&self, a: &AccountId, f: impl FnOnce(&mut AccountData) -> R) -> R {
        let mut g = self.data.lock().unwrap();
        f(g.entry(a.clone()).or_default())
    }

    /// Makes reading saved state fail while writes still work, so a caller that
    /// writes over what it could not read is caught.
    pub fn fail_state_reads(&self, fails: bool) {
        self.state_reads_fail.store(fails, Ordering::SeqCst);
    }

    /// Makes [`SyncStore::save_states`] fail for this key; `None` ends it.
    pub fn fail_state_writes(&self, key: Option<&'static str>) {
        *self.state_writes_fail.lock().unwrap() = key;
    }

    /// Asks `fails` at every read whether it fails. It gets the key: `cursor`, `full_sync`,
    /// `outbox`, `send_as`, `labels`, `messages`, `ids`, `saved/<key>`, or for one message
    /// `msg/<id>`, `held/<id>`, `auth/<id>`. In a list, the messages that fail by `msg/<id>`
    /// are left out. A damaged page can't be written to either: `write/<id>`, for a message
    /// saved or deleted. `half/<id>`: a message is saved, but not whole. `old/<id>`: its row is read and not understood. `None` ends it.
    pub fn fail_reads(&self, fails: Option<ReadFails>) {
        *self.read_fails.lock().unwrap() = fails;
    }

    fn can_read(&self, key: &str) -> Read<()> {
        let fails = self.read_fails.lock().unwrap().clone();
        match fails.is_some_and(|f| f(key)) {
            true => Err(Unreadable("database disk image is malformed".into())),
            false => Ok(()),
        }
    }

    /// Makes every call of one method panic, for tests of what goes on after it:
    /// `enqueue`, `rewrite_outbox`, `save_states` or `saved_state`; `None` ends it.
    pub fn panic_in(&self, method: Option<&'static str>) {
        *self.panics.lock().unwrap() = method;
    }

    /// Lets the outbox be saved `after` more times; then each save fails with an error, or
    /// panics. `None` ends it.
    pub fn fail_outbox_saves(&self, after: Option<usize>, panics: bool) {
        *self.outbox_saves.lock().unwrap() = after.map(|n| (n, panics));
    }

    fn trip(&self, method: &str) {
        let hit = *self.panics.lock().unwrap() == Some(method);
        assert!(!hit, "the store stopped in {method}");
    }

    /// Nothing can be put into the outbox, until this is turned off.
    pub fn fail_pushes(&self, on: bool) {
        self.pushes_fail.store(on, Ordering::SeqCst);
    }

    /// Run `f` first in every [`SyncStore::save_state_while`]: it may wait, fail or panic.
    pub fn before_state_while(&self, f: Option<BeforeSave>) {
        *self.before_state_while.lock().unwrap() = f;
    }

    /// The keys saved for one account.
    pub fn saved_keys(&self, a: &AccountId) -> Vec<String> {
        self.with(a, |d| d.saved.keys().cloned().collect())
    }

    /// Wipes one account's local data (a reinstall).
    pub fn wipe(&self, a: &AccountId) {
        self.data.lock().unwrap().remove(a);
    }
}

impl SyncStore for MemorySyncStore {
    fn message(&self, a: &AccountId, id: &str) -> Read<Option<MessageMeta>> {
        self.can_read(&format!("msg/{id}"))?;
        if self.can_read(&format!("old/{id}")).is_err() {
            return Ok(None);
        }
        Ok(self.with(a, |d| d.messages.get(id).cloned()))
    }
    fn held(&self, a: &AccountId, id: &str) -> Read<bool> {
        self.can_read(&format!("held/{id}"))?;
        Ok(self.with(a, |d| d.messages.contains_key(id)))
    }
    fn ids(&self, a: &AccountId) -> Read<HashSet<String>> {
        self.can_read("ids")?;
        Ok(self.with(a, |d| d.messages.keys().cloned().collect()))
    }
    fn put_message(&self, a: &AccountId, meta: MessageMeta) -> bool {
        // A damaged page can't be written to either.
        if self.can_read(&format!("write/{}", meta.provider_message_id)).is_err() {
            return false;
        }
        let whole = self.can_read(&format!("half/{}", meta.provider_message_id)).is_ok();
        self.with(a, |d| d.messages.insert(meta.provider_message_id.clone(), meta));
        whole
    }
    fn remove_message(&self, a: &AccountId, id: &str) {
        if self.can_read(&format!("write/{id}")).is_err() {
            return;
        }
        self.with(a, |d| {
            d.messages.remove(id);
            d.local_auth.remove(id);
        })
    }
    fn add_messages(&self, a: &AccountId, metas: Vec<MessageMeta>, on: &Arc<AtomicBool>) -> Result<(), String> {
        if on.load(Ordering::SeqCst) {
            self.with(a, |d| {
                for m in metas {
                    d.messages.entry(m.provider_message_id.clone()).or_insert(m);
                }
            });
        }
        Ok(())
    }
    fn messages(&self, a: &AccountId) -> Read<Listed> {
        self.can_read("messages")?;
        let all: Vec<MessageMeta> = self.with(a, |d| d.messages.values().cloned().collect());
        let n = all.len();
        let messages: Vec<_> = all.into_iter().filter(|m| ["msg", "old"].iter().all(|k| self.can_read(&format!("{k}/{}", m.provider_message_id)).is_ok())).collect();
        Ok(Listed { incomplete: messages.len() < n, messages, looking: false })
    }
    fn cursor(&self, a: &AccountId) -> Read<Option<SyncCursor>> {
        self.can_read("cursor")?;
        Ok(self.with(a, |d| d.cursor.clone()))
    }
    fn set_cursor(&self, a: &AccountId, c: Option<SyncCursor>) {
        self.with(a, |d| d.cursor = c)
    }
    fn full_sync(&self, a: &AccountId) -> Read<Option<FullSyncProgress>> {
        self.can_read("full_sync")?;
        Ok(self.with(a, |d| d.full_sync.clone()))
    }
    fn set_full_sync(&self, a: &AccountId, p: Option<FullSyncProgress>) {
        self.with(a, |d| d.full_sync = p)
    }
    fn enqueue(&self, a: &AccountId, op: QueuedOp) -> Result<u64, String> {
        self.trip("enqueue");
        if self.pushes_fail.load(Ordering::SeqCst) {
            return Err("database or disk is full".into());
        }
        Ok(self.with(a, |d| {
            d.next_seq += 1;
            let seq = d.next_seq;
            d.outbox.push_back(OutboxEntry { seq, queued: op });
            seq
        }))
    }
    fn enqueue_with(&self, a: &AccountId, op: QueuedOp, key: &str, value: &[u8]) -> Result<u64, String> {
        let seq = self.enqueue(a, op)?;
        self.with(a, |d| d.saved.insert(key.into(), value.to_vec()));
        Ok(seq)
    }
    fn outbox(&self, a: &AccountId) -> Read<Vec<OutboxEntry>> {
        self.can_read("outbox")?;
        Ok(self.with(a, |d| d.outbox.iter().cloned().collect()))
    }
    fn rewrite_outbox(&self, a: &AccountId, changes: Vec<(u64, Option<QueuedOp>)>) -> Result<(), String> {
        self.trip("rewrite_outbox");
        let fails = match &mut *self.outbox_saves.lock().unwrap() {
            Some((0, panics)) => Some(*panics),
            Some((left, _)) => {
                *left -= 1;
                None
            }
            None => None,
        };
        match fails {
            Some(true) => panic!("the outbox could not be saved"),
            Some(false) => return Err("database or disk is full".into()),
            None => {}
        }
        self.with(a, |d| {
            for (seq, op) in changes {
                match op {
                    Some(op) => d.outbox.iter_mut().filter(|e| e.seq == seq).for_each(|e| e.queued = op.clone()),
                    None => d.outbox.retain(|e| e.seq != seq),
                }
            }
        });
        Ok(())
    }
    fn send_as(&self, a: &AccountId) -> Read<(Vec<SendAsAlias>, Option<u64>)> {
        self.can_read("send_as")?;
        Ok(self.with(a, |d| (d.send_as.clone(), d.send_as_at)))
    }
    fn set_send_as(&self, a: &AccountId, aliases: Vec<SendAsAlias>, at: u64) {
        self.with(a, |d| {
            d.send_as = aliases;
            d.send_as_at = Some(at);
        })
    }
    fn label_names(&self, a: &AccountId) -> Read<HashMap<String, String>> {
        if let Some(names) = self.names_kept.lock().unwrap().get(a) {
            return Ok(names.clone());
        }
        self.can_read("labels")?;
        Ok(self.with(a, |d| d.labels.clone()))
    }
    fn set_label_names(&self, a: &AccountId, names: HashMap<String, String>) {
        let lost = self.can_read("labels").is_err();
        let mut kept = self.names_kept.lock().unwrap();
        if lost {
            kept.insert(a.clone(), names);
            return;
        }
        kept.remove(a);
        self.with(a, |d| d.labels = names)
    }
    fn local_auth(&self, a: &AccountId, id: &str) -> Read<Option<LocalAuthResult>> {
        self.trip("local_auth");
        self.can_read(&format!("auth/{id}"))?;
        Ok(self.with(a, |d| d.local_auth.get(id).cloned()))
    }
    fn set_local_auth(&self, a: &AccountId, id: &str, r: &LocalAuthResult) {
        if ["write", "half"].iter().any(|k| self.can_read(&format!("{k}/{id}")).is_err()) {
            return;
        }
        self.with(a, |d| {
            d.local_auth.insert(id.to_string(), r.clone());
        })
    }
    fn saved_state(&self, a: &AccountId, key: &str) -> Result<Option<Vec<u8>>, String> {
        self.trip("saved_state");
        if self.state_reads_fail.load(Ordering::SeqCst) {
            return Err("saved state unavailable".into());
        }
        self.can_read(&format!("saved/{key}")).map_err(|e| e.0)?;
        Ok(self.with(a, |d| d.saved.get(key).cloned()))
    }
    fn saved_states(&self, a: &AccountId, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
        if self.state_reads_fail.load(Ordering::SeqCst) {
            return Err("saved state unavailable".into());
        }
        self.can_read(&format!("saved/{prefix}")).map_err(|e| e.0)?;
        Ok(self.with(a, |d| d.saved.iter().filter(|(k, _)| k.starts_with(prefix)).map(|(k, v)| (k.clone(), v.clone())).collect()))
    }
    fn save_state_while(&self, a: &AccountId, key: &str, value: Option<Vec<u8>>, on: &Arc<AtomicBool>) -> Result<(), String> {
        let before = self.before_state_while.lock().unwrap().clone();
        if let Some(f) = before {
            f()?;
        }
        if on.load(Ordering::SeqCst) {
            self.with(a, |d| match value {
                Some(v) => d.saved.insert(key.into(), v),
                None => d.saved.remove(key),
            });
        }
        Ok(())
    }
    fn save_states(&self, a: &AccountId, changes: Vec<(String, Option<Vec<u8>>)>) -> Result<(), String> {
        self.trip("save_states");
        let fails = *self.state_writes_fail.lock().unwrap();
        if changes.iter().any(|(k, _)| Some(k.as_str()) == fails) {
            return Err("database or disk is full".into());
        }
        self.with(a, |d| {
            for (k, v) in changes {
                match v {
                    Some(v) => d.saved.insert(k, v),
                    None => d.saved.remove(&k),
                };
            }
        });
        Ok(())
    }
}
