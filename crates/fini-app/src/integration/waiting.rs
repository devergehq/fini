//! What triage's queue still holds, kept in each account's store (REQ-TRI-24,
//! D242): written right after the press, on a thread of its own, so that a slow
//! disk holds up neither the window nor sync. One write at a time, and the
//! newest list wins. A quit waits for it (`compose::quit`).
//!
//! The list goes back into the queue when the account is added
//! ([`super::saved`]). What sync's outbox took by then is told by
//! [`TAKEN_KEY`], which the outbox writes together with the change.

use super::engine::Hub;
use super::guard::{caught_now, Mutex};
use fini_core::ids::AccountId;
use fini_sync::SyncStore;
use fini_triage::queue::Kept;
use fini_triage::Triage;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, MutexGuard};
use std::time::{Duration, Instant};

/// The account's waiting changes, oldest first: message ids and label names.
pub const WAITING_KEY: &str = "triage.waiting";
/// The number of the last change the account's outbox took.
pub const TAKEN_KEY: &str = "triage.taken";

/// An account's list as it is stored; `None` when nothing waits.
pub fn to_bytes(kept: &[Kept]) -> Option<Vec<u8>> {
    (!kept.is_empty()).then(|| serde_json::to_vec(kept).expect("serialisable"))
}

struct Slot {
    store: Arc<dyn SyncStore>,
    /// Off once the account is removed: no write lands after its store is wiped.
    on: Arc<AtomicBool>,
    want: Option<Vec<u8>>,
    written: Option<Vec<u8>>,
    /// The write failed; the next change, pass or quit tries again.
    failed: bool,
    /// The failure was logged.
    told: bool,
}

#[derive(Default)]
struct Slots {
    of: BTreeMap<AccountId, Slot>,
    /// The queue's [`fini_triage::OpQueue::rev`] the lists are from.
    rev: Option<u64>,
    writing: bool,
}

/// The lists and their writer. Lock order: `Hub::triage`, then this.
#[derive(Default)]
pub struct Waiting(Arc<Inner>);

#[derive(Default)]
struct Inner {
    slots: Mutex<Slots>,
    idle: Condvar,
}

impl Waiting {
    /// The account's list was read, and is `stored` now: from here on it is written.
    pub(super) fn open(&self, id: &AccountId, store: Arc<dyn SyncStore>, stored: Option<Vec<u8>>) {
        let mut s = self.0.slots.lock().unwrap();
        s.rev = None;
        let slot = Slot { store, on: Arc::new(AtomicBool::new(true)), want: stored.clone(), written: stored, failed: false, told: false };
        if let Some(old) = s.of.insert(id.clone(), slot) {
            old.on.store(false, Ordering::SeqCst);
        }
    }

    /// Write nothing more for the account.
    pub(super) fn close(&self, id: &AccountId) {
        if let Some(s) = self.0.slots.lock().unwrap().of.remove(id) {
            s.on.store(false, Ordering::SeqCst);
        }
    }

    /// The account's store, and the switch that is off once it is removed.
    pub(super) fn store_of(&self, id: &AccountId) -> Option<(Arc<dyn SyncStore>, Arc<AtomicBool>)> {
        self.0.slots.lock().unwrap().of.get(id).map(|s| (s.store.clone(), s.on.clone()))
    }

    /// The account's list was read.
    pub fn is_open(&self, id: &AccountId) -> bool {
        self.0.slots.lock().unwrap().of.contains_key(id)
    }
}

impl Inner {
    /// Write until every list is written or has failed.
    fn run(&self) {
        loop {
            let mut s = self.slots.lock().unwrap();
            let next = s.of.iter().find(|(_, s)| !s.failed && s.want != s.written);
            let Some((id, store, on, list)) = next.map(|(id, s)| (id.clone(), s.store.clone(), s.on.clone(), s.want.clone())) else {
                s.writing = false;
                self.idle.notify_all();
                return;
            };
            drop(s);
            // A panic in one account's store is a write that failed, and no more.
            let done = caught_now(|| store.save_state_while(&id, WAITING_KEY, list.clone(), &on)).unwrap_or_else(|place| Err(format!("panicked at {place}")));
            let mut s = self.slots.lock().unwrap();
            // Unless the account was removed or connected again meanwhile.
            let Some(slot) = s.of.get_mut(&id).filter(|s| Arc::ptr_eq(&s.on, &on)) else { continue };
            match done {
                Ok(()) => (slot.written, slot.told) = (list, false),
                Err(why) => {
                    slot.failed = true;
                    if !std::mem::replace(&mut slot.told, true) {
                        tracing::error!(account = %id.as_str(), %why, "triage: waiting changes could not be saved; Fini will try again");
                    }
                }
            }
        }
    }
}

impl Hub {
    /// Have the changes that wait for the outbox written, if they are not what
    /// the stores have. It doesn't wait for the disk.
    pub fn keep_waiting(&self) {
        self.write_waiting(self.triage.lock().unwrap());
    }

    /// [`Hub::keep_waiting`], unless someone holds the model. Whether it was free.
    pub fn try_keep_waiting(&self) -> bool {
        self.triage.try_lock().map(|t| self.write_waiting(t)).is_ok()
    }

    fn write_waiting(&self, t: MutexGuard<'_, Triage>) {
        let inner = &self.waiting.0;
        let mut s = inner.slots.lock().unwrap();
        if s.rev != Some(t.queue.rev()) {
            for (id, slot) in s.of.iter_mut() {
                slot.want = to_bytes(&t.queue.to_keep(id));
            }
            s.rev = Some(t.queue.rev());
        }
        drop(t);
        s.of.values_mut().for_each(|s| s.failed = false);
        if s.writing || s.of.values().all(|s| s.want == s.written) {
            return;
        }
        s.writing = true;
        drop(s);
        let run = inner.clone();
        if let Err(e) = std::thread::Builder::new().name("fini-waiting".into()).spawn(move || run.run()) {
            tracing::error!(kind = ?e.kind(), "triage: no thread to save the waiting changes on");
            inner.run();
        }
    }

    /// At a quit: have what waits written, and wait for it until `until`.
    /// Whether every change is in its store.
    ///
    /// Sync holds the model while the outbox's store takes a change, and a disk
    /// that hangs there never gives it back. The queue is then still in the list
    /// written last. Only what was pressed since, whose own write the same disk
    /// holds up, is lost.
    pub fn finish_waiting(&self, until: Instant) -> bool {
        while !self.try_keep_waiting() {
            if Instant::now() >= until {
                tracing::error!("quit: sync is still in a write; changes since the last saved list are not saved on this Mac");
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let inner = &self.waiting.0;
        let mut s = inner.slots.lock().unwrap();
        while s.writing {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            s = inner.idle.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        let left = s.of.values().filter(|s| s.want != s.written).count();
        if left > 0 {
            tracing::error!(accounts = left, still_writing = s.writing, "quit: waiting changes are not saved on this Mac");
        }
        left == 0
    }
}
