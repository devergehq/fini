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
//! Apart from the app's saved state (`saved_state` and the rest), `SyncStore` is infallible, so a store error here is logged and the operation reads as
//! empty: sync then re-fetches, and label operations are idempotent, so nothing is lost
//! that a later cycle does not restore.

use crate::store::{FullSyncProgress, OutboxEntry, QueuedOp, SyncStore};
use fini_mime::localauth::LocalAuthResult;
use fini_provider::model::{to_core_message, MessageMeta, SendAsAlias, SyncCursor};
use fini_provider::AccountId;
use fini_store::{Store, StoreError};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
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

fn get<T: DeserializeOwned>(s: &Store, a: &AccountId, key: &str) -> Option<T> {
    match s.get_state(a, key) {
        Ok(v) => v.and_then(|b| serde_json::from_slice(&b).ok()),
        Err(e) => {
            log("read", e);
            None
        }
    }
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
    fn message(&self, a: &AccountId, id: &str) -> Option<MessageMeta> {
        get(self, a, &format!("{MSG}{id}"))
    }

    fn put_message(&self, a: &AccountId, meta: MessageMeta) {
        let names = self.label_names(a);
        let core = to_core_message(&meta, a, |id| names.get(id).cloned());
        put(self, a, &format!("{MSG}{}", meta.provider_message_id), Some(&meta));
        if let Err(e) = self.upsert_synced_message(&core) {
            log("message write", e);
        }
    }

    fn add_messages(&self, a: &AccountId, metas: Vec<MessageMeta>, on: &Arc<AtomicBool>) -> Result<(), String> {
        let names = self.label_names(a);
        let row = |m: &MessageMeta| (format!("{MSG}{}", m.provider_message_id), serde_json::to_vec(m).expect("serialisable"), to_core_message(m, a, |id| names.get(id).cloned()));
        self.add_synced_messages(a, metas.iter().map(row).collect(), on).map_err(|e| e.to_string())
    }

    fn remove_message(&self, a: &AccountId, id: &str) {
        put::<MessageMeta>(self, a, &format!("{MSG}{id}"), None);
        if let Err(e) = self.delete_message(a, &id.into()) {
            log("message delete", e);
        }
    }

    fn messages(&self, a: &AccountId) -> Vec<MessageMeta> {
        match self.readable_with_prefix(a, MSG) {
            Ok(r) => {
                if let Some(rows) = r.unreadable.filter(|_| r.news) {
                    tracing::error!(account = %a.as_str(), rows, readable = r.rows.len(), "sync store: messages that can't be read; the others are listed");
                }
                r.rows.into_iter().filter_map(|(_, v)| serde_json::from_slice(&v).ok()).collect()
            }
            Err(e) => {
                log("message list", e);
                vec![]
            }
        }
    }

    fn cursor(&self, a: &AccountId) -> Option<SyncCursor> {
        get(self, a, CURSOR)
    }
    fn set_cursor(&self, a: &AccountId, c: Option<SyncCursor>) {
        put(self, a, CURSOR, c.as_ref())
    }

    fn full_sync(&self, a: &AccountId) -> Option<FullSyncProgress> {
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

    fn outbox(&self, a: &AccountId) -> Vec<OutboxEntry> {
        match Store::outbox(self, a) {
            Ok(rows) => rows
                .into_iter()
                .filter_map(|(seq, p)| serde_json::from_slice::<QueuedOp>(&p).ok().map(|queued| OutboxEntry { seq, queued }))
                .collect(),
            Err(e) => {
                log("outbox read", e);
                vec![]
            }
        }
    }

    fn rewrite_outbox(&self, a: &AccountId, changes: Vec<(u64, Option<QueuedOp>)>) -> Result<(), String> {
        let bytes = |op: QueuedOp| serde_json::to_vec(&op).expect("serialisable");
        self.outbox_rewrite(a, changes.into_iter().map(|(seq, op)| (seq, op.map(bytes))).collect()).map_err(|e| e.to_string())
    }

    fn send_as(&self, a: &AccountId) -> (Vec<SendAsAlias>, Option<u64>) {
        get::<(Vec<SendAsAlias>, Option<u64>)>(self, a, SEND_AS).unwrap_or_default()
    }
    fn set_send_as(&self, a: &AccountId, aliases: Vec<SendAsAlias>, at: u64) {
        put(self, a, SEND_AS, Some(&(aliases, Some(at))))
    }

    fn label_names(&self, a: &AccountId) -> HashMap<String, String> {
        get(self, a, LABELS).unwrap_or_default()
    }
    fn set_label_names(&self, a: &AccountId, names: HashMap<String, String>) {
        put(self, a, LABELS, Some(&names))
    }

    fn local_auth(&self, a: &AccountId, id: &str) -> Option<LocalAuthResult> {
        match self.auth_verdict(a, &id.into()) {
            Ok(v) => v.and_then(|j| serde_json::from_str(&j).ok()),
            Err(e) => {
                log("verdict read", e);
                None
            }
        }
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
