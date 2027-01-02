//! A draft whose save failed rests before Fini tries again (REQ-CMP-09,
//! decisions.md D225). A rest belongs to one text in one place: it ends when
//! Gmail has the text, when the text becomes a draft of its own or moves to
//! another account, and when its composer goes.

use super::composer::ComposerId;
use super::engine::{ComposeEngine, AUTOSAVE_MS};
use fini_core::ids::AccountId;

/// A draft that can't be built.
pub const NOT_BUILT: &str = "Fini couldn't save this draft to Gmail. Change the text to try again. If you quit, Fini keeps it on this Mac.";
/// In place of the time of the last save, while a failed one is tried again.
pub const TRIES_AGAIN: &str = "Not saved to Gmail yet. Fini tries again.";

/// The first wait after a failure; each later one is twice as long.
const FIRST_MS: i64 = 30_000;
/// The longest wait of a draft.
pub const MOST_MS: i64 = 5 * 60 * 1000;
/// An account that comes and goes ends a rest at most once in this time.
const RETURN_MS: i64 = 30_000;

/// The growing wait of a send and of a draft: 30 s doubled `n` times.
pub(super) fn growing(n: u32, most: i64) -> i64 {
    (FIRST_MS << n.min(5)).min(most)
}

#[derive(Clone, Debug)]
pub(super) struct Rest {
    /// The revision that was not saved.
    rev: u64,
    /// The next try by itself. `None`: only an edit, Save or the next start
    /// brings one (D224).
    until: Option<i64>,
    /// Failures before this one.
    before: u32,
    /// The next try goes at once: it was asked for, or is under way.
    now: bool,
    /// When the last try began, and when the account's return last ended a rest.
    began: i64,
    returned: Option<i64>,
}

impl Rest {
    /// The account is back.
    fn hurry(&mut self, now: i64) {
        let Some(until) = self.until else { return };
        let at = self.returned.map_or(now, |t| now.max(t + RETURN_MS));
        if at < until {
            self.until = Some(at);
            self.returned = Some(at);
        }
    }
}

impl ComposeEngine {
    /// Whether this text is left alone for now. An edit ends that once typing
    /// has stopped.
    pub(super) fn rests_now(&self, id: ComposerId) -> bool {
        let (Some(r), Some(c)) = (self.rests.get(&id), self.composers.get(&id)) else { return false };
        let now = self.now();
        if r.now {
            false
        } else if r.rev != c.rev {
            c.edited_at_ms.is_some_and(|t| now - t < AUTOSAVE_MS)
        } else {
            r.until.is_none_or(|t| now < t)
        }
    }

    /// A save of `rev` failed; `again`: it is tried again by itself.
    pub(super) fn rest(&mut self, id: ComposerId, rev: u64, again: bool) {
        let now = self.now();
        let old = self.rests.get(&id);
        let before = old.map_or(0, |r| r.before + 1);
        let (began, returned) = old.map_or((now, None), |r| (r.began, r.returned));
        let mut r = Rest { rev, until: again.then(|| now + growing(before, MOST_MS)), before, now: false, began, returned };
        let back = self.composers.get(&id).and_then(|c| self.back.get(&c.account));
        if back.is_some_and(|t| *t > r.began) {
            // It came back while this try was under way.
            r.hurry(now);
        }
        self.rests.insert(id, r);
    }

    /// The text can't be built as a message: it waits for an edit or Save,
    /// says so, and is kept on this Mac (D235).
    pub(super) fn not_built(&mut self, id: ComposerId) {
        let Some(c) = self.composers.get_mut(&id) else { return };
        if !c.warnings.iter().any(|w| w == NOT_BUILT) {
            c.warnings.push(NOT_BUILT.into());
        }
        let rev = c.rev;
        self.rest(id, rev, false);
        self.keep_waiting(id);
    }

    /// Its save failed, and Fini tries again by itself.
    pub fn tries_again(&self, id: ComposerId) -> bool {
        self.not_saved_yet(id) && self.composers.get(&id).is_some_and(|c| !c.saving)
    }

    /// The same, and also while such a try is under way: a line in the text's
    /// own card does not come and go with each.
    pub fn not_saved_yet(&self, id: ComposerId) -> bool {
        self.rests.get(&id).is_some_and(|r| r.until.is_some()) && self.composers.get(&id).is_some_and(|c| c.dirty() && !c.asks())
    }

    /// A try begins and uses up its rest: what follows from its answer, such
    /// as a new draft for one that is gone, does not wait.
    pub(super) fn rest_used(&mut self, id: ComposerId) {
        let now = self.now();
        if let Some(r) = self.rests.get_mut(&id) {
            (r.now, r.began) = (true, now);
        }
    }

    /// The person asks for the save: one that rests is tried once more.
    pub fn try_again(&mut self, id: ComposerId) {
        if let Some(r) = self.rests.get_mut(&id) {
            r.now = true;
        }
    }

    /// At a quit each draft that would be tried again gets its try now. One
    /// that waits for an edit or Save goes on waiting.
    pub(super) fn try_before_quit(&mut self) {
        for (id, r) in &mut self.rests {
            r.now |= r.until.is_some() || self.composers.get(id).is_some_and(|c| c.rev != r.rev);
        }
    }

    /// `account` can be reached again, or, for `None`, the person chose Go
    /// Online: its drafts are due.
    pub(super) fn drafts_due(&mut self, account: Option<&AccountId>) {
        let now = self.now();
        for c in self.composers.values().filter(|c| account.is_none_or(|a| c.account == *a)) {
            self.back.insert(c.account.clone(), now);
            // A try that is under way began before: its answer counts this.
            if let Some(r) = self.rests.get_mut(&c.id).filter(|r| !r.now) {
                r.hurry(now);
            }
        }
    }

    /// At each tick: rests whose composer went are over, and none is longer
    /// than its wait from now, whatever happened to the clock.
    pub(super) fn tidy_rests(&mut self) {
        let now = self.now();
        self.rests.retain(|id, _| self.composers.contains_key(id));
        for r in self.rests.values_mut() {
            r.until = r.until.map(|t| t.min(now + growing(r.before, MOST_MS)));
            r.returned = r.returned.map(|t| t.min(now + RETURN_MS));
            r.began = r.began.min(now);
        }
        for t in self.back.values_mut() {
            *t = (*t).min(now);
        }
        for c in self.composers.values_mut() {
            c.edited_at_ms = c.edited_at_ms.map(|t| t.min(now));
        }
    }
}
