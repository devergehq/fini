//! Each account's triage state in its store (REQ-TRI-47, D187): Screener
//! decisions, "Always for this sender", thread classes, snooze times and a
//! Local-only account's `Fini/*` labels, until the account gets them (D207).
//! Read when the account is added,
//! before its mail loads; written as soon as a decision is made, so a crash
//! right after it loses nothing.

use super::engine::Hub;
use super::waiting::{to_bytes, TAKEN_KEY, WAITING_KEY};
use fini_core::ids::{AccountId, MessageId};
use fini_sync::SyncStore;
use fini_triage::state::{AccountState, Unsaved};
use fini_triage::queue::Kept;
use fini_triage::Triage;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Where the state is kept in the account's store.
pub const STATE_KEY: &str = "triage.state";
/// A Local-only message's `Fini/*` labels, kept under this and its id.
pub const LABELS_PREFIX: &str = "triage.labels:";
/// A copy of what Fini could not read, kept under this, the time and its key.
pub const KEPT_PREFIX: &str = "triage.state.unreadable.";

/// One account's store, and whether its saved state has been read.
pub struct SavedState {
    store: Arc<dyn SyncStore>,
    /// Nothing is written until the old state is restored, or safe in a copy.
    read: bool,
    /// The last failure was logged; the next pass tries again without a line.
    failing: bool,
}

pub type SavedStates = BTreeMap<AccountId, SavedState>;

impl SavedState {
    fn failed(&mut self, account: &AccountId, what: &str, why: &str) {
        if !std::mem::replace(&mut self.failing, true) {
            tracing::error!(account = %account.as_str(), %why, "triage state: {what} failed; Fini will try again");
        }
    }

    /// Restore the account's saved state. What cannot be used is moved to a
    /// copy, never dropped, and Fini goes on without it.
    fn restore(&mut self, account: &AccountId, hub: &Hub) {
        let read = (|| {
            let of = |key| self.store.saved_state(account, key);
            Ok::<_, String>((of(STATE_KEY)?, self.store.saved_states(account, LABELS_PREFIX)?, of(WAITING_KEY)?, of(TAKEN_KEY)?))
        })();
        let (state, rows, waiting, taken) = match read {
            Ok(r) => r,
            Err(why) => return self.failed(account, "read", &why),
        };
        let mut unreadable = vec![];
        let state = state.and_then(|b| match AccountState::from_bytes(&b) {
            Ok(s) => Some(s),
            Err(why) => {
                unreadable.push((STATE_KEY.to_string(), b, why));
                None
            }
        });
        let mut labels = vec![];
        for (key, b) in rows {
            match serde_json::from_slice::<Vec<String>>(&b) {
                Ok(names) => labels.push((MessageId::new(&key[LABELS_PREFIX.len()..]), names)),
                Err(e) => unreadable.push((key, b, e.to_string())),
            }
        }
        // A list without the number of the last change taken could hand one over
        // again long after, so then neither is used.
        let list = waiting.as_deref().map_or(Ok(vec![]), serde_json::from_slice::<Vec<Kept>>).map_err(|e| e.to_string());
        let number = taken.as_deref().map_or(Ok(0), serde_json::from_slice::<u64>).map_err(|e| e.to_string());
        let taken_now = *number.as_ref().unwrap_or(&0);
        let bad = list.as_ref().err().or(number.as_ref().err()).cloned();
        let (mut waiting_now, mut stored) = (list.unwrap_or_default(), waiting);
        if let Some(why) = bad {
            waiting_now.clear();
            unreadable.extend(stored.take().map(|b| (WAITING_KEY.to_string(), b, why.clone())));
            unreadable.extend(taken.filter(|_| number.is_err()).map(|b| (TAKEN_KEY.to_string(), b, why)));
        }
        // Mail that is gone has nothing to change. What can't be read has: the provider
        // needs the ids and the labels only.
        for k in &mut waiting_now {
            k.ids.retain(|m| self.store.held(account, m.as_str()) != Ok(false));
        }
        if !unreadable.is_empty() {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
            let mut moves = vec![];
            for (key, bytes, why) in unreadable {
                let kept = format!("{KEPT_PREFIX}{now}.{key}");
                tracing::error!(account = %account.as_str(), %key, %why, copy = %kept, "triage state: unreadable; going on without it");
                moves.extend([(kept, Some(bytes)), (key, None)]);
            }
            if let Err(why) = self.store.save_states(account, moves) {
                return self.failed(account, "keeping a copy", &why);
            }
        }
        let mut t = hub.triage.lock().unwrap();
        if let Some(s) = state {
            let (senders, threads) = (s.screener.decisions.len() + s.memory.len(), s.overrides.len());
            tracing::info!(account = %account.as_str(), senders, threads, labels = labels.len(), "triage state: restored");
            t.restore_account(account, s);
        }
        t.restore_records(account, labels);
        // An account connected again still has its changes in the queue.
        if !hub.waiting.is_open(account) {
            if to_bytes(&waiting_now).is_some() {
                tracing::info!(account = %account.as_str(), changes = waiting_now.iter().filter(|k| k.number > taken_now).count(), "triage: changes from before the last quit put back");
            }
            t.show_kept(account, waiting_now.iter().filter(|k| k.number > taken_now));
            t.queue.put_back(account, waiting_now, taken_now);
        }
        hub.waiting.open(account, self.store.clone(), stored);
        (self.read, self.failing) = (true, false);
    }

    /// Write one account's changes, all in one transaction.
    fn write(&self, account: &AccountId, changes: Vec<(String, Option<Vec<u8>>)>) -> Result<(), String> {
        if !self.read {
            return Err("the saved state is not read yet".into());
        }
        self.store.save_states(account, changes)
    }
}

impl Hub {
    /// The account's store is open: put its triage state back.
    pub fn restore_triage(&self, account: &AccountId, store: Arc<dyn SyncStore>) {
        let mut saved = self.saved.lock().unwrap();
        let mut s = SavedState { store, read: false, failing: false };
        s.restore(account, self);
        saved.insert(account.clone(), s);
    }

    /// Write the triage state of every account it changed for. The lock is held
    /// from the snapshot to the write, so an older one never lands last.
    pub fn save_triage(&self) {
        let mut saved = self.saved.lock().unwrap();
        for (id, s) in saved.iter_mut().filter(|(_, s)| !s.read) {
            s.restore(id, self);
        }
        let changed: Vec<_> = {
            let mut t = self.triage.lock().unwrap();
            let unsaved = t.take_unsaved();
            unsaved.into_iter().map(|(id, u)| (changes(&t, &id, &u), id, u)).collect()
        };
        for (changes, id, unsaved) in changed {
            // A removed account has no store here: its state is not written back.
            let Some(s) = saved.get_mut(&id) else { continue };
            // A panic in one account's store is a write that failed, and no more.
            match super::guard::caught_now(|| s.write(&id, changes)).unwrap_or_else(|place| Err(format!("panicked at {place}"))) {
                Ok(()) => s.failing = false,
                Err(why) => {
                    s.failed(&id, "write", &why);
                    self.triage.lock().unwrap().still_unsaved(&id, unsaved);
                }
            }
        }
        drop(saved);
        self.keep_waiting();
    }
}

/// The keys to write for what changed in an account. Labels go one message to a
/// key, so an action writes only the messages it touched.
fn changes(t: &Triage, id: &AccountId, u: &Unsaved) -> Vec<(String, Option<Vec<u8>>)> {
    let state = u.decisions.then(|| (STATE_KEY.to_string(), Some(t.snapshot_account(id).to_bytes())));
    let labels = u.labels.iter().map(|m| {
        let names = t.labels_to_save(id, m);
        (format!("{LABELS_PREFIX}{}", m.as_str()), (!names.is_empty()).then(|| serde_json::to_vec(&names).expect("serialisable")))
    });
    state.into_iter().chain(labels).collect()
}
