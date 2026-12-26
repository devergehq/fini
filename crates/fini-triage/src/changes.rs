//! Which threads changed since a window last took the mail.
//!
//! The revision and the log are one value, so nothing can raise the one
//! without the other: a change nobody named would leave old mail on screen.

use crate::model::ThreadKey;
use fini_core::rev::Rev;
use std::collections::{BTreeSet, VecDeque};

/// More changes than this and it is quicker to take everything.
const KEPT: usize = 256;

#[derive(Debug, Default)]
pub(crate) struct Changes {
    rev: Rev,
    /// The revision before each change, oldest first, and the thread it
    /// touched. Revisions only ever go up, and no two models share one.
    log: VecDeque<(u64, ThreadKey)>,
}

impl Changes {
    pub fn rev(&self) -> u64 {
        self.rev.id()
    }

    /// One thread changed: its messages, their metadata or its state.
    pub fn thread(&mut self, k: ThreadKey) {
        if self.log.len() == KEPT {
            self.log.pop_front();
        }
        self.log.push_back((self.rev.id(), k));
        self.rev.bump();
    }

    /// Anything may have changed.
    pub fn everything(&mut self) {
        self.log.clear();
        self.rev.bump();
    }

    /// The threads changed since revision `rev`; `None` when only taking
    /// everything is sure to be right.
    pub fn since(&self, rev: u64) -> Option<BTreeSet<ThreadKey>> {
        if rev == self.rev.id() {
            return Some(BTreeSet::new());
        }
        let from = self.log.binary_search_by_key(&rev, |(before, _)| *before).ok()?;
        Some(self.log.range(from..).map(|(_, k)| k.clone()).collect())
    }
}
