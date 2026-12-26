//! Each account's triage state in its store (REQ-TRI-47, D187): Screener
//! decisions, "Always for this sender", thread classes, snooze times and a
//! Local-only account's `Fini/*` labels. Read when the account is added,
//! before its mail loads; written as soon as a decision is made, so a crash
//! right after it loses nothing.

use super::engine::Hub;
use fini_core::ids::AccountId;
use fini_sync::SyncStore;
use fini_triage::state::AccountState;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Where the state is kept in the account's store.
pub const STATE_KEY: &str = "triage.state";
/// A copy of saved state Fini could not read, kept under this and the time.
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

    /// Restore the account's saved state. State that cannot be used is moved to
    /// a copy, never dropped, and Fini goes on without it.
    fn restore(&mut self, account: &AccountId, hub: &Hub) {
        let bytes = match self.store.saved_state(account, STATE_KEY) {
            Ok(b) => b,
            Err(why) => return self.failed(account, "read", &why),
        };
        if let Some(bytes) = bytes {
            match AccountState::from_bytes(&bytes) {
                Ok(s) => {
                    let (senders, threads) = (s.screener.decisions.len() + s.memory.len(), s.overrides.len());
                    tracing::info!(account = %account.as_str(), senders, threads, "triage state: restored");
                    hub.triage.lock().unwrap().restore_account(account, s);
                }
                Err(why) => {
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                    let kept = format!("{KEPT_PREFIX}{now}");
                    if let Err(e) = self.store.save_state(account, &kept, Some(&bytes)) {
                        return self.failed(account, "keeping a copy", &e);
                    }
                    tracing::error!(account = %account.as_str(), %why, copy = %kept, "triage state: unreadable; kept a copy and started without it");
                    // Best effort: left in place, it is copied again next launch.
                    let _ = self.store.save_state(account, STATE_KEY, None);
                }
            }
        }
        (self.read, self.failing) = (true, false);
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
        let changed: Vec<(AccountId, AccountState)> = {
            let mut t = self.triage.lock().unwrap();
            let ids = t.take_unsaved();
            ids.into_iter().map(|id| (id.clone(), t.snapshot_account(&id))).collect()
        };
        for (id, state) in changed {
            // A removed account has no store here: its state is not written back.
            let Some(s) = saved.get_mut(&id) else { continue };
            let done = if s.read { s.store.save_state(&id, STATE_KEY, Some(&state.to_bytes())) } else { Err("the saved state is not read yet".into()) };
            match done {
                Ok(()) => s.failing = false,
                Err(why) => {
                    s.failed(&id, "write", &why);
                    self.triage.lock().unwrap().mark_unsaved(&id);
                }
            }
        }
    }
}
