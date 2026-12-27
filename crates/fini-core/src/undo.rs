//! The single session undo stack (03 REQ-TRI-25, 05 REQ-CMP-29/39/46).
//!
//! One stack across every account. It holds triage actions (with the exact
//! label deltas applied, possibly over several accounts for a bulk action),
//! a send still in its undo-send hold, and a discarded draft.

use crate::ids::{AccountId, DraftId};
use crate::triage::{LabelDelta, TriageAction};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

/// REQ-TRI-25: at least the last 50 actions.
pub const UNDO_CAPACITY: usize = 50;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum UndoEntry {
    /// A triage action, possibly bulk; deltas grouped by account.
    Triage { action: TriageAction, deltas: Vec<(AccountId, LabelDelta)> },
    /// A send in its undo-send hold (05 D5). Undo cancels the send.
    SendHold { account: AccountId, draft: DraftId, release_at_ms: i64 },
    /// A discarded draft whose MIME is kept while this entry lives (05 D4).
    DiscardedDraft { account: AccountId, draft: DraftId },
}

impl UndoEntry {
    /// The toast text for undoing this entry.
    pub fn describe(&self) -> String {
        match self {
            UndoEntry::Triage { action, deltas } => {
                let n = deltas.iter().map(|(_, d)| &d.message).collect::<std::collections::BTreeSet<_>>().len();
                format!("Undid {} ({n} message{})", action.toast_name(), if n == 1 { "" } else { "s" })
            }
            UndoEntry::SendHold { .. } => "Send cancelled".into(),
            UndoEntry::DiscardedDraft { .. } => "Draft restored".into(),
        }
    }

    /// The label deltas that reverse a triage entry, newest change first.
    pub fn inverse_deltas(&self) -> Vec<(AccountId, LabelDelta)> {
        match self {
            UndoEntry::Triage { deltas, .. } => deltas.iter().rev().map(|(a, d)| (a.clone(), d.inverse())).collect(),
            _ => vec![],
        }
    }
}

/// Bounded LIFO; the oldest entry falls off past capacity. An entry that
/// falls off or is popped for good is returned, so its owner can finalise
/// it (a held send is released, a discarded draft's MIME dropped).
///
/// `X` is caller state attached to each entry (fini-triage keeps its
/// per-action extras here), carried in lockstep with the entry.
///
/// Each push has an id that only grows, across every stack in the process:
/// of two stacks' newest entries, the one with the greater id came last.
#[derive(Debug)]
pub struct UndoStack<X = ()> {
    entries: VecDeque<(UndoEntry, X, u64)>,
    capacity: usize,
}

impl<X> Default for UndoStack<X> {
    fn default() -> Self {
        Self::with_capacity(UNDO_CAPACITY)
    }
}

impl<X> UndoStack<X> {
    pub fn with_capacity(capacity: usize) -> Self {
        UndoStack { entries: VecDeque::new(), capacity: capacity.max(1) }
    }

    /// Push an entry with attached state; returns the evicted oldest pair.
    pub fn push_with(&mut self, e: UndoEntry, x: X) -> Option<(UndoEntry, X)> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.entries.push_back((e, x, NEXT.fetch_add(1, Ordering::Relaxed)));
        if self.entries.len() > self.capacity {
            self.entries.pop_front().map(|(e, x, _)| (e, x))
        } else {
            None
        }
    }

    /// Take the most recent entry and its state.
    pub fn pop_with(&mut self) -> Option<(UndoEntry, X)> {
        self.entries.pop_back().map(|(e, x, _)| (e, x))
    }

    /// Push with default state; returns the evicted oldest entry, if any.
    pub fn push(&mut self, e: UndoEntry) -> Option<UndoEntry>
    where
        X: Default,
    {
        self.push_with(e, X::default()).map(|(e, _)| e)
    }

    /// Take the most recent entry to undo it.
    pub fn pop(&mut self) -> Option<UndoEntry> {
        self.pop_with().map(|(e, _)| e)
    }

    pub fn peek(&self) -> Option<&UndoEntry> {
        self.entries.back().map(|(e, _, _)| e)
    }

    /// The id of the most recent entry.
    pub fn peek_id(&self) -> Option<u64> {
        self.entries.back().map(|(_, _, id)| *id)
    }

    pub fn peek_with(&self) -> Option<(&UndoEntry, &X)> {
        self.entries.back().map(|(e, x, _)| (e, x))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Remove a specific send hold once it is released to the provider.
    pub fn remove_send_hold(&mut self, draft: &DraftId) -> Option<UndoEntry> {
        let i = self.entries.iter().position(|(e, _, _)| matches!(e, UndoEntry::SendHold { draft: d, .. } if d == draft))?;
        self.entries.remove(i).map(|(e, _, _)| e)
    }

    /// The account is removed: its held sends and discarded drafts are gone.
    pub fn remove_texts_of(&mut self, account: &AccountId) {
        self.entries.retain(|(e, _, _)| !matches!(e, UndoEntry::SendHold { account: a, .. } | UndoEntry::DiscardedDraft { account: a, .. } if a == account));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::Message;

    #[test]
    fn keeps_fifty_and_pops_lifo() {
        let mut s: UndoStack = UndoStack::default();
        let m = Message::fixture("m", "t", "a");
        for i in 0..60 {
            let deltas = TriageAction::Done.plan(std::slice::from_ref(&m)).into_iter().map(|d| (AccountId::new(format!("a{i}")), d)).collect();
            let evicted = s.push(UndoEntry::Triage { action: TriageAction::Done, deltas });
            assert_eq!(evicted.is_some(), i >= 50);
        }
        assert_eq!(s.len(), 50);
        match s.pop().unwrap() {
            UndoEntry::Triage { deltas, .. } => assert_eq!(deltas[0].0, AccountId::new("a59")),
            _ => panic!(),
        }
    }

    #[test]
    fn a_removed_account_takes_its_texts_out_of_undo() {
        let mut s: UndoStack = UndoStack::default();
        let triage = UndoEntry::Triage { action: TriageAction::Done, deltas: vec![] };
        s.push(triage.clone());
        for a in ["a", "b"] {
            s.push(UndoEntry::DiscardedDraft { account: a.into(), draft: "d".into() });
            s.push(UndoEntry::SendHold { account: a.into(), draft: "d".into(), release_at_ms: 0 });
        }
        s.remove_texts_of(&"b".into());
        assert_eq!(s.len(), 3);
        assert!(matches!(s.pop().unwrap(), UndoEntry::SendHold { account, .. } if account.as_str() == "a"));
    }

    #[test]
    fn extras_travel_with_entries() {
        let mut s: UndoStack<u32> = UndoStack::with_capacity(2);
        let e = |d: &str| UndoEntry::DiscardedDraft { account: "a".into(), draft: d.into() };
        assert!(s.push_with(e("1"), 10).is_none());
        s.push_with(e("2"), 20);
        let (ev, x) = s.push_with(e("3"), 30).unwrap();
        assert_eq!((ev, x), (e("1"), 10));
        assert_eq!(s.pop_with(), Some((e("3"), 30)));
        assert_eq!(s.peek_with(), Some((&e("2"), &20)));
    }

    #[test]
    fn ids_order_the_entries_of_two_stacks() {
        let e = |d: &str| UndoEntry::DiscardedDraft { account: "a".into(), draft: d.into() };
        let (mut a, mut b): (UndoStack, UndoStack) = Default::default();
        assert_eq!(a.peek_id(), None);
        a.push(e("1"));
        b.push(e("2"));
        assert!(b.peek_id() > a.peek_id());
        let first = a.peek_id();
        a.push(e("3"));
        assert!(a.peek_id() > b.peek_id());
        a.pop();
        assert_eq!(a.peek_id(), first, "an entry keeps its id");
    }

    #[test]
    fn send_hold_removed_on_release() {
        let mut s: UndoStack = UndoStack::default();
        s.push(UndoEntry::SendHold { account: "a".into(), draft: "d1".into(), release_at_ms: 10 });
        s.push(UndoEntry::DiscardedDraft { account: "a".into(), draft: "d2".into() });
        assert!(s.remove_send_hold(&"d1".into()).is_some());
        assert_eq!(s.len(), 1);
        assert_eq!(s.peek().unwrap().describe(), "Draft restored");
    }
}
