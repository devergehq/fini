//! The provider queue behind optimistic triage (REQ-TRI-24, REQ-TRI-34).
//!
//! Every triage action is applied to the local model at once, then queued
//! here as provider label changes. The queue drains in order; transient
//! failures (offline, 5xx, 429) are retried with backoff; a rejection (4xx
//! such as 403) reverts the affected messages locally and raises an error
//! banner. Changes are batched like Gmail's `messages.batchModify`: one
//! batch carries up to 1,000 message ids that share the same add and remove
//! sets.
//!
//! The queue is synchronous and clock-free: the caller passes `now_ms` and
//! a [`LabelSink`]. fini-sync drives it against the Gmail client; tests
//! drive it against a mock.

use crate::model::ThreadKey;
use fini_core::{AccountId, Label, LabelDelta, MessageId};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

/// Gmail's `messages.batchModify` limit.
pub const MAX_BATCH_IDS: usize = 1000;
/// Bulk actions over this many threads show progress (REQ-TRI-34).
pub const BULK_PROGRESS_THRESHOLD: usize = 100;

/// Messages that can share one `batchModify` call.
type BatchKey = (AccountId, BTreeSet<Label>, BTreeSet<Label>);

/// Why a provider call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    /// No network: wait, do not count as an attempt.
    Offline,
    /// 5xx or a dropped connection: retry with backoff.
    Transient(String),
    /// 429: retry after the given delay.
    RateLimited { retry_after_ms: i64 },
    /// The provider refused the change (403, 404, 400): revert.
    Rejected { status: u16, message: String },
    /// The account takes no changes for now: its changes wait, and no try is counted.
    NotNow,
}

/// Where queued label changes go: one `batchModify`-shaped call.
pub trait LabelSink {
    fn batch_modify(&mut self, account: &AccountId, ids: &[MessageId], add: &BTreeSet<Label>, remove: &BTreeSet<Label>) -> Result<(), ProviderError>;

    /// The same for a batch of the queue, for a sink that notes its number.
    fn take(&mut self, b: &Batch) -> Result<(), ProviderError> {
        self.batch_modify(&b.account, &b.ids, &b.add, &b.remove)
    }
}

/// What Fini calls the sorting of mail into classes. The next start works a
/// class out again, so [`OpQueue::to_keep`] leaves it out.
pub const CLASSIFY: &str = "Classify";

/// What Fini queues by itself: sorting, and snoozed mail that is due. Every other
/// change is the person's.
const OWN: [&str; 2] = [CLASSIFY, "Unsnooze"];

/// A waiting batch as it is kept on this Mac (D242): its number, message ids
/// and label names, nothing of the mail itself.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Kept {
    pub number: u64,
    pub ids: Vec<MessageId>,
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

/// One provider call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub op: u64,
    /// Rises with every batch, across starts too: an account's sink has taken
    /// every batch up to the last number it took (D242).
    pub number: u64,
    pub account: AccountId,
    pub ids: Vec<MessageId>,
    pub add: BTreeSet<Label>,
    pub remove: BTreeSet<Label>,
    pub attempts: u32,
    pub not_before_ms: i64,
    /// The person made this change just now: it does not wait for the next round (D246).
    pub pressed: bool,
}

/// A queued action: its batches and how to revert it locally.
#[derive(Clone, Debug)]
struct Op {
    label: String,
    /// The local deltas applied optimistically, per account, for revert.
    local: Vec<(AccountId, LabelDelta)>,
    /// message → thread, for revert and progress.
    thread_of: HashMap<MessageId, ThreadKey>,
    /// Batches still pending per thread.
    remaining_per_thread: BTreeMap<ThreadKey, usize>,
    threads_total: usize,
    threads_done: usize,
    failed: bool,
}

/// Progress of a large bulk action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub op: u64,
    pub applied: usize,
    pub total: usize,
}

/// A rejected change, for the error banner. `revert` is the local undo of
/// the rejected messages' optimistic change, already computed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub op: u64,
    pub label: String,
    pub status: u16,
    pub message: String,
    pub threads: Vec<ThreadKey>,
    pub revert: Vec<(AccountId, LabelDelta)>,
}

impl Rejection {
    /// The banner text.
    pub fn banner(&self) -> String {
        let n = self.threads.len();
        format!("Couldn't apply {} to {n} thread{}: the server refused it ({})", self.label, if n == 1 { "" } else { "s" }, self.status)
    }
}

/// What one drain pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrainReport {
    pub calls: usize,
    pub applied_batches: usize,
    pub retried: usize,
    /// 429s seen (each is retried, never dropped).
    pub rate_limited: usize,
    pub rejections: Vec<Rejection>,
    pub offline: bool,
}

#[derive(Debug, Default)]
pub struct OpQueue {
    next_op: u64,
    last_number: u64,
    /// Changes when the batches do.
    rev: u64,
    batches: VecDeque<Batch>,
    ops: BTreeMap<u64, Op>,
}

/// Exponential backoff: 1 s, 2 s, 4 s … capped at 5 minutes.
pub fn backoff_ms(attempts: u32) -> i64 {
    (1000i64 << attempts.saturating_sub(1).min(9)).min(300_000)
}

impl OpQueue {
    /// Queue one action's provider changes. `local` are the deltas already
    /// applied locally (kept for revert); `provider` is what goes to the
    /// provider (for Local-only accounts, without `fini/*` labels).
    /// Returns the op id, or `None` when nothing goes to the provider.
    pub fn enqueue(
        &mut self,
        label: &str,
        local: Vec<(AccountId, LabelDelta)>,
        provider: Vec<(AccountId, LabelDelta)>,
        thread_of: HashMap<MessageId, ThreadKey>,
    ) -> Option<u64> {
        let provider: Vec<_> = provider.into_iter().filter(|(_, d)| !d.is_empty()).collect();
        if provider.is_empty() {
            return None;
        }
        let op = self.next_op;
        self.next_op += 1;
        self.rev += 1;
        // Group by (account, add, remove), preserving first-seen order.
        let mut groups: Vec<(BatchKey, Vec<MessageId>)> = vec![];
        for (acct, d) in &provider {
            let key = (acct.clone(), d.add.clone(), d.remove.clone());
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, ids)) => ids.push(d.message.clone()),
                None => groups.push((key, vec![d.message.clone()])),
            }
        }
        let mut remaining: BTreeMap<ThreadKey, usize> = BTreeMap::new();
        for ((account, add, remove), ids) in groups {
            for chunk in ids.chunks(MAX_BATCH_IDS) {
                let threads: BTreeSet<&ThreadKey> = chunk.iter().filter_map(|id| thread_of.get(id)).collect();
                for t in threads {
                    *remaining.entry(t.clone()).or_default() += 1;
                }
                self.last_number += 1;
                self.batches.push_back(Batch {
                    op,
                    number: self.last_number,
                    account: account.clone(),
                    ids: chunk.to_vec(),
                    add: add.clone(),
                    remove: remove.clone(),
                    attempts: 0,
                    not_before_ms: i64::MIN,
                    pressed: !OWN.contains(&label),
                });
            }
        }
        let threads_total = remaining.len();
        self.ops.insert(
            op,
            Op { label: label.into(), local, thread_of, remaining_per_thread: remaining, threads_total, threads_done: 0, failed: false },
        );
        Some(op)
    }

    pub fn is_idle(&self) -> bool {
        self.batches.is_empty()
    }

    pub fn pending_batches(&self) -> usize {
        self.batches.len()
    }

    /// The labels of one message that waiting batches change.
    pub fn waiting_labels(&self, account: &AccountId, message: &MessageId) -> BTreeSet<Label> {
        let of = self.batches.iter().filter(|b| b.account == *account && b.ids.contains(message));
        of.flat_map(|b| b.add.iter().chain(&b.remove)).cloned().collect()
    }

    /// Whether a change waits for `account`.
    pub fn waits_for(&self, account: &AccountId) -> bool {
        self.batches.iter().any(|b| b.account == *account)
    }

    /// Thread changes not yet confirmed by the provider ("5 changes
    /// waiting").
    pub fn waiting_changes(&self) -> usize {
        self.ops.values().map(|o| o.threads_total - o.threads_done).sum()
    }

    /// Status-bar text while changes wait, e.g. "5 changes waiting".
    pub fn waiting_text(&self) -> Option<String> {
        match self.waiting_changes() {
            0 => None,
            1 => Some("1 change waiting".into()),
            n => Some(format!("{n} changes waiting")),
        }
    }

    /// Progress of every op large enough to show it.
    pub fn progress(&self) -> Vec<Progress> {
        self.ops
            .iter()
            .filter(|(_, o)| o.threads_total > BULK_PROGRESS_THRESHOLD)
            .map(|(id, o)| Progress { op: *id, applied: o.threads_done, total: o.threads_total })
            .collect()
    }

    pub fn op_progress(&self, op: u64) -> Option<Progress> {
        self.ops.get(&op).map(|o| Progress { op, applied: o.threads_done, total: o.threads_total })
    }

    /// Send what is due, in order. An account's changes stop at its first batch
    /// that must wait, so changes to one message never reorder; the other
    /// accounts' go on. Offline stops them all.
    pub fn drain(&mut self, now_ms: i64, sink: &mut dyn LabelSink, max_calls: usize) -> DrainReport {
        let mut r = DrainReport::default();
        let mut waiting: BTreeSet<AccountId> = BTreeSet::new();
        let mut at = 0;
        while r.calls < max_calls {
            let Some(b) = self.batches.get_mut(at) else { break };
            if b.not_before_ms > now_ms || waiting.contains(&b.account) {
                waiting.insert(b.account.clone());
                at += 1;
                continue;
            }
            r.calls += 1;
            match sink.take(b) {
                Ok(()) => {
                    let b = self.batches.remove(at).unwrap();
                    self.rev += 1;
                    r.applied_batches += 1;
                    self.batch_done(&b);
                }
                Err(ProviderError::Offline) => {
                    r.offline = true;
                    break;
                }
                Err(ProviderError::Transient(_)) => {
                    b.attempts += 1;
                    b.not_before_ms = now_ms + backoff_ms(b.attempts);
                    r.retried += 1;
                }
                Err(ProviderError::RateLimited { retry_after_ms }) => {
                    b.attempts += 1;
                    b.not_before_ms = now_ms + retry_after_ms.max(backoff_ms(b.attempts));
                    r.retried += 1;
                    r.rate_limited += 1;
                }
                Err(ProviderError::NotNow) => {
                    waiting.insert(b.account.clone());
                    at += 1;
                }
                Err(ProviderError::Rejected { status, message }) => {
                    let b = self.batches.remove(at).unwrap();
                    self.rev += 1;
                    r.rejections.push(self.reject(&b, status, message));
                }
            }
        }
        r
    }

    /// Take the labels `gone` names out of what waits for `account`, and answer
    /// which messages that touched. A batch with nothing left goes away; the
    /// others keep their place, and how to revert them locally.
    pub fn strip(&mut self, account: &AccountId, gone: impl Fn(&Label) -> bool) -> BTreeSet<MessageId> {
        let mut touched = BTreeSet::new();
        let (mut kept, mut empty) = (VecDeque::new(), vec![]);
        for mut b in std::mem::take(&mut self.batches) {
            if &b.account == account && b.add.iter().chain(&b.remove).any(&gone) {
                touched.extend(b.ids.iter().cloned());
                b.add.retain(|l| !gone(l));
                b.remove.retain(|l| !gone(l));
                if b.add.is_empty() && b.remove.is_empty() {
                    empty.push(b);
                    continue;
                }
            }
            kept.push_back(b);
        }
        self.batches = kept;
        self.rev += 1;
        empty.iter().for_each(|b| self.batch_done(b));
        touched
    }

    /// Changes when what waits does.
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// What waits for `account` and would be lost with this process, oldest
    /// first: all but mere sorting into classes.
    pub fn to_keep(&self, account: &AccountId) -> Vec<Kept> {
        let sorting = |b: &Batch| b.add.iter().chain(&b.remove).all(|l| matches!(l, Label::Class(_))) && self.ops.get(&b.op).is_some_and(|o| o.label == CLASSIFY);
        let names = |l: &BTreeSet<Label>| l.iter().map(Label::name).collect();
        let mine = self.batches.iter().filter(|b| b.account == *account && !sorting(b));
        mine.map(|b| Kept { number: b.number, ids: b.ids.clone(), add: names(&b.add), remove: names(&b.remove) }).collect()
    }

    /// Put back what [`OpQueue::to_keep`] gave before the last quit, but what the
    /// sink took after that: everything up to the number `taken`. It goes before
    /// what waits for the account already, which gets new numbers.
    pub fn put_back(&mut self, account: &AccountId, kept: Vec<Kept>, taken: u64) {
        self.last_number = kept.iter().map(|k| k.number).fold(self.last_number.max(taken), u64::max);
        for b in self.batches.iter_mut().filter(|b| b.account == *account) {
            self.last_number += 1;
            b.number = self.last_number;
            b.not_before_ms = i64::MIN;
        }
        let labels = |names: &[String]| names.iter().map(|n| Label::parse(n)).collect::<BTreeSet<_>>();
        for k in kept.into_iter().rev().filter(|k| k.number > taken && !k.ids.is_empty()) {
            let op = self.next_op;
            self.next_op += 1;
            let (add, remove) = (labels(&k.add), labels(&k.remove));
            self.batches.push_front(Batch { op, number: k.number, account: account.clone(), ids: k.ids, add, remove, attempts: 0, not_before_ms: i64::MIN, pressed: false });
            // The mail is not loaded yet: it comes with the change already made.
            self.ops.insert(
                op,
                Op { label: "a change".into(), local: vec![], thread_of: HashMap::new(), remaining_per_thread: BTreeMap::new(), threads_total: 0, threads_done: 0, failed: false },
            );
        }
        self.rev += 1;
    }

    /// The account is gone: nothing waits for it any more.
    pub fn drop_account(&mut self, account: &AccountId) {
        let (gone, kept): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.batches).into_iter().partition(|b| b.account == *account);
        self.batches = kept;
        self.rev += 1;
        gone.iter().for_each(|b| self.batch_done(b));
    }

    /// The time the next batch may be sent, if any is waiting.
    pub fn next_due_ms(&self) -> Option<i64> {
        // Of each account, the first: the others wait behind it.
        let mut seen = BTreeSet::new();
        self.batches.iter().filter(|b| seen.insert(&b.account)).map(|b| b.not_before_ms).min()
    }

    fn batch_done(&mut self, b: &Batch) {
        let Some(op) = self.ops.get_mut(&b.op) else { return };
        let threads: BTreeSet<ThreadKey> = b.ids.iter().filter_map(|id| op.thread_of.get(id).cloned()).collect();
        for t in threads {
            if let Some(n) = op.remaining_per_thread.get_mut(&t) {
                *n -= 1;
                if *n == 0 {
                    op.threads_done += 1;
                }
            }
        }
        if op.threads_done == op.threads_total && !self.batches.iter().any(|x| x.op == b.op) {
            self.ops.remove(&b.op);
        }
    }

    fn reject(&mut self, b: &Batch, status: u16, message: String) -> Rejection {
        let ids: BTreeSet<&MessageId> = b.ids.iter().collect();
        let op = self.ops.get_mut(&b.op).expect("op of a queued batch");
        op.failed = true;
        let revert: Vec<(AccountId, LabelDelta)> =
            op.local.iter().rev().filter(|(a, d)| *a == b.account && ids.contains(&d.message)).map(|(a, d)| (a.clone(), d.inverse())).collect();
        let threads: Vec<ThreadKey> = b.ids.iter().filter_map(|id| op.thread_of.get(id).cloned()).collect::<BTreeSet<_>>().into_iter().collect();
        let label = op.label.clone();
        // The rejected threads are no longer waiting.
        self.batch_done(b);
        Rejection { op: b.op, label, status, message, threads, revert }
    }
}
