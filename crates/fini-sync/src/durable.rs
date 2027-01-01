//! `SyncStore` over `fini_store::Store`: the durable outbox, cursors, full-sync progress,
//! send-as list, label names and message cache live in the SQLCipher store, so they survive
//! a quit mid-cycle and a relaunch (REQ-PLT-16, REQ-PRV-13).
//!
//! Layout, all per account:
//! - outbox: the store's `outbox` table, one JSON `QueuedOp` per row, `seq` its rowid;
//! - sync state: `account_state` keys under `sync.` (JSON values);
//! - each synced message: its full `MessageMeta` under `sync.msg:<id>`, **and** the core
//!   `messages` row (via `upsert_synced_message`), which the views read and which carries the
//!   sync-time authentication verdict (`set_auth_verdict`, REQ-SEC-14).
//!
//! A read that fails is an error, never "nothing there" (decisions.md D250, D254). What is
//! read and not understood, another version's, counts as not there: it is fetched anew. A
//! write that fails is logged, apart from those that answer whether they worked.

use crate::store::{FullSyncProgress, Listed, OutboxEntry, QueuedOp, Read, SyncStore, Unreadable};
use fini_mime::localauth::LocalAuthResult;
use fini_provider::model::{to_core_message, MessageMeta, SendAsAlias, SyncCursor};
use fini_provider::AccountId;
use fini_store::{Store, StoreError};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const CURSOR: &str = "sync.cursor";
const FULL_SYNC: &str = "sync.full_sync";
const SEND_AS: &str = "sync.send_as";
const LABELS: &str = "sync.labels";
const MSG: &str = "sync.msg:";

fn log(what: &str, e: StoreError) {
    tracing::error!(error = %e, "sync store: {what} failed");
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn unreadable(what: &str, e: impl std::fmt::Display) -> Unreadable {
    // At debug level: it is tried again and again, and the store has told of it once.
    tracing::debug!(error = %e, "sync store: {what} not read");
    Unreadable(e.to_string())
}

fn get<T: DeserializeOwned>(s: &Store, a: &AccountId, key: &str) -> Read<Option<T>> {
    let bytes = s.get_state(a, key).map_err(|e| unreadable("a value", e))?;
    Ok(bytes.and_then(|b| serde_json::from_slice(&b).map_err(|_| tracing::debug!("sync store: a value not understood")).ok()))
}

fn put<T: Serialize>(s: &Store, a: &AccountId, key: &str, v: Option<&T>) {
    let r = match v {
        Some(v) => s.put_state(a, key, &serde_json::to_vec(v).expect("serialisable")),
        None => s.delete_state(a, key),
    };
    if let Err(e) = r {
        log("write", e);
    }
}

/// The ids of an account's messages, to delete what is kept for them elsewhere.
pub fn message_ids(s: &Store, a: &AccountId) -> Result<HashSet<String>, StoreError> {
    s.message_ids(a, MSG)
}

/// The ids of every account's messages.
pub fn all_message_ids(s: &Store) -> Result<HashSet<String>, StoreError> {
    s.all_message_ids(MSG)
}

/// Those of `ids` that some account has.
pub fn held_ids<'a>(s: &Store, ids: impl IntoIterator<Item = &'a str>) -> Result<HashSet<String>, StoreError> {
    s.held_ids(ids, MSG)
}

/// The account's first full sync is done and no other is under way: what the
/// provider has, the store has. `false` for an account the store does not know.
pub fn fully_synced(s: &Store, a: &AccountId) -> Result<bool, StoreError> {
    Ok(s.get_state(a, CURSOR)?.is_some() && s.get_state(a, FULL_SYNC)?.is_none())
}

impl SyncStore for Store {
    fn message(&self, a: &AccountId, id: &str) -> Read<Option<MessageMeta>> {
        get(self, a, &format!("{MSG}{id}"))
    }

    fn held(&self, a: &AccountId, id: &str) -> Read<bool> {
        self.has_message(a, id, MSG).map_err(|e| unreadable("whether a message is there", e))
    }

    fn ids(&self, a: &AccountId) -> Read<HashSet<String>> {
        self.message_ids(a, MSG).map_err(|e| unreadable("the ids", e))
    }

    fn put_message(&self, a: &AccountId, meta: MessageMeta) {
        put(self, a, &format!("{MSG}{}", meta.provider_message_id), Some(&meta));
        // Without the names, labels would be saved by their ids.
        let Ok(names) = self.label_names(a) else { return };
        if let Err(e) = self.upsert_synced_message(&to_core_message(&meta, a, |id| names.get(id).cloned())) {
            log("message write", e);
        }
    }

    fn add_messages(&self, a: &AccountId, metas: Vec<MessageMeta>, on: &Arc<AtomicBool>) -> Result<(), String> {
        let names = self.label_names(a).map_err(|e| e.to_string())?;
        let row = |m: &MessageMeta| (format!("{MSG}{}", m.provider_message_id), serde_json::to_vec(m).expect("serialisable"), to_core_message(m, a, |id| names.get(id).cloned()));
        self.add_synced_messages(a, metas.iter().map(row).collect(), on).map_err(|e| e.to_string())
    }

    fn remove_message(&self, a: &AccountId, id: &str) {
        put::<MessageMeta>(self, a, &format!("{MSG}{id}"), None);
        if let Err(e) = self.delete_message(a, &id.into()) {
            log("message delete", e);
        }
    }

    fn messages(&self, a: &AccountId) -> Read<Listed> {
        let r = self.readable_with_prefix(a, MSG).map_err(|e| unreadable("the list", e))?;
        if let Some(rows) = r.unreadable.filter(|_| r.news) {
            tracing::error!(account = %a.as_str(), rows, readable = r.rows.len(), "sync store: messages that can't be read; the others are listed");
        }
        let n = r.rows.len();
        let messages: Vec<MessageMeta> = r.rows.into_iter().filter_map(|(_, v)| serde_json::from_slice(&v).ok()).collect();
        Ok(Listed { incomplete: r.looking || r.unreadable.is_some_and(|n| n > 0) || messages.len() < n, messages, looking: r.looking })
    }

    fn cursor(&self, a: &AccountId) -> Read<Option<SyncCursor>> {
        get(self, a, CURSOR)
    }
    fn set_cursor(&self, a: &AccountId, c: Option<SyncCursor>) {
        put(self, a, CURSOR, c.as_ref())
    }

    fn full_sync(&self, a: &AccountId) -> Read<Option<FullSyncProgress>> {
        get(self, a, FULL_SYNC)
    }
    fn set_full_sync(&self, a: &AccountId, p: Option<FullSyncProgress>) {
        put(self, a, FULL_SYNC, p.as_ref())
    }

    fn enqueue(&self, a: &AccountId, op: QueuedOp) -> u64 {
        let payload = serde_json::to_vec(&op).expect("serialisable");
        // A failed write must not be mistaken for a queued one: retry once, then report it.
        match self.outbox_push(a, &payload, now_ms()).or_else(|_| self.outbox_push(a, &payload, now_ms())) {
            Ok(seq) => seq,
            Err(e) => {
                log("outbox write", e);
                0
            }
        }
    }

    fn enqueue_with(&self, a: &AccountId, op: QueuedOp, key: &str, value: &[u8]) -> Result<u64, String> {
        let payload = serde_json::to_vec(&op).expect("serialisable");
        self.outbox_push_with(a, &payload, now_ms(), key, value).map_err(|e| e.to_string())
    }

    fn outbox(&self, a: &AccountId) -> Read<Vec<OutboxEntry>> {
        let rows = Store::outbox(self, a).map_err(|e| unreadable("the outbox", e))?;
        // One that is not understood stays in its place and is not sent; the others go on.
        static TOLD: AtomicBool = AtomicBool::new(false);
        let n = rows.len();
        let known: Vec<OutboxEntry> = rows.into_iter().filter_map(|(seq, p)| Some(OutboxEntry { seq, queued: serde_json::from_slice(&p).ok()? })).collect();
        if known.len() < n && !TOLD.swap(true, Ordering::Relaxed) {
            tracing::error!(account = %a.as_str(), changes = n - known.len(), "sync store: waiting changes not understood; they stay and are not sent, said once");
        }
        Ok(known)
    }

    fn rewrite_outbox(&self, a: &AccountId, changes: Vec<(u64, Option<QueuedOp>)>) -> Result<(), String> {
        let bytes = |op: QueuedOp| serde_json::to_vec(&op).expect("serialisable");
        self.outbox_rewrite(a, changes.into_iter().map(|(seq, op)| (seq, op.map(bytes))).collect()).map_err(|e| e.to_string())
    }

    fn send_as(&self, a: &AccountId) -> Read<(Vec<SendAsAlias>, Option<u64>)> {
        get(self, a, SEND_AS).map(Option::unwrap_or_default)
    }
    fn set_send_as(&self, a: &AccountId, aliases: Vec<SendAsAlias>, at: u64) {
        put(self, a, SEND_AS, Some(&(aliases, Some(at))))
    }

    fn label_names(&self, a: &AccountId) -> Read<HashMap<String, String>> {
        if let Some(names) = self.kept_for_run(a, LABELS).and_then(|b| serde_json::from_slice(&b).ok()) {
            return Ok(names);
        }
        match self.get_state(a, LABELS).map_err(|e| unreadable("the label names", e))? {
            // Not "no names": mail would be loaded without its class. They are asked for.
            Some(b) if serde_json::from_slice::<HashMap<String, String>>(&b).is_err() => Err(unreadable("the label names", "not understood")),
            b => Ok(b.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()),
        }
    }
    fn set_label_names(&self, a: &AccountId, names: HashMap<String, String>) {
        put(self, a, LABELS, Some(&names));
        // If the store doesn't give back just these, they could not be saved: kept until
        // Fini quits.
        let stored: Option<HashMap<String, String>> = self.get_state(a, LABELS).ok().flatten().and_then(|b| serde_json::from_slice(&b).ok());
        let lost = stored.as_ref() != Some(&names);
        self.keep_for_run(a, LABELS, lost.then(|| serde_json::to_vec(&names).expect("serialisable")));
    }

    fn local_auth(&self, a: &AccountId, id: &str) -> Read<Option<LocalAuthResult>> {
        let json = self.auth_verdict(a, &id.into()).map_err(|e| unreadable("a verdict", e))?;
        Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
    }
    fn set_local_auth(&self, a: &AccountId, id: &str, r: &LocalAuthResult) {
        let json = serde_json::to_string(r).expect("serialisable");
        if let Err(e) = self.set_auth_verdict(a, &id.into(), &json) {
            log("verdict write", e);
        }
    }

    fn saved_state(&self, a: &AccountId, key: &str) -> Result<Option<Vec<u8>>, String> {
        self.get_state(a, key).map_err(|e| e.to_string())
    }
    fn saved_states(&self, a: &AccountId, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
        self.state_with_prefix(a, prefix).map_err(|e| e.to_string())
    }
    fn save_state_while(&self, a: &AccountId, key: &str, value: Option<Vec<u8>>, on: &Arc<AtomicBool>) -> Result<(), String> {
        self.put_state_while(a, key, value, on).map_err(|e| e.to_string())
    }

    fn save_states(&self, a: &AccountId, changes: Vec<(String, Option<Vec<u8>>)>) -> Result<(), String> {
        self.put_states(a, changes).map_err(|e| e.to_string())
    }
}
