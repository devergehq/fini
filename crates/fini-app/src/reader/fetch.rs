//! What Fini has asked the provider for, and what came of it: message sources
//! (REQ-PRV-40) and whole threads for search results. Each thing is asked for
//! once. After a failure it is asked for again when the user opens it again,
//! or once its account is back online; never in a loop, and never again once
//! the provider says it no longer exists.

use fini_core::ids::AccountId;
use fini_provider::ProviderError;
use std::collections::HashMap;
use std::hash::Hash;

/// Why a fetch failed, as far as asking again goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Not reachable, signed out or told to slow down: worth asking again
    /// once the account syncs.
    Connection,
    /// The provider no longer has it.
    Gone,
    Other,
}

impl From<&ProviderError> for Why {
    fn from(e: &ProviderError) -> Why {
        match e {
            ProviderError::Offline(_) | ProviderError::Auth(_) | ProviderError::RateLimited { .. } => Why::Connection,
            ProviderError::NotFound => Why::Gone,
            _ => Why::Other,
        }
    }
}

/// The most successful syncs waited for between two automatic tries.
const MAX_WAIT: u32 = 64;

#[derive(Clone, Debug)]
enum State {
    InFlight { wait: u32 },
    Arrived,
    Failed {
        why: Why,
        /// Successful syncs to wait for before the next automatic try, and
        /// how many are left. Doubled by each automatic try that fails.
        wait: u32,
        left: u32,
        /// The account's last successful sync when this was last looked at.
        ok: Option<u64>,
    },
    /// The account is back: ask at the next chance.
    Due { wait: u32 },
}

/// The asks for one kind of thing, by account and id.
#[derive(Debug)]
pub struct Asks<T>(HashMap<(AccountId, T), State>);

impl<T> Default for Asks<T> {
    fn default() -> Self {
        Asks(HashMap::new())
    }
}

impl<T: Clone + Eq + Hash> Asks<T> {
    /// Whether to ask for `k` now. `user`: the user just opened it.
    pub fn wants(&self, k: &(AccountId, T), user: bool) -> bool {
        match self.0.get(k) {
            None | Some(State::Due { .. }) => true,
            Some(State::InFlight { .. }) | Some(State::Failed { why: Why::Gone, .. }) => false,
            Some(State::Arrived | State::Failed { .. }) => user,
        }
    }

    /// `k` is being asked for.
    pub fn start(&mut self, k: (AccountId, T)) {
        let wait = if let Some(State::Due { wait }) = self.0.get(&k) { *wait } else { 1 };
        self.0.insert(k, State::InFlight { wait });
    }

    pub fn arrived(&mut self, k: &(AccountId, T)) {
        self.0.insert(k.clone(), State::Arrived);
    }

    /// The fetch failed; `ok` is when the account last synced.
    pub fn failed(&mut self, k: &(AccountId, T), why: Why, ok: Option<u64>) {
        let wait = if let Some(State::InFlight { wait }) = self.0.get(k) { *wait } else { 1 };
        self.0.insert(k.clone(), State::Failed { why, wait: (wait * 2).min(MAX_WAIT), left: wait, ok });
    }

    pub fn in_flight(&self, k: &(AccountId, T)) -> bool {
        matches!(self.0.get(k), Some(State::InFlight { .. }))
    }

    pub fn has_failed(&self, k: &(AccountId, T)) -> bool {
        matches!(self.0.get(k), Some(State::Failed { .. }))
    }

    /// Whether the one called `id` failed, whichever account it is in.
    pub fn any_failed(&self, id: &T) -> bool {
        self.0.iter().any(|(k, s)| k.1 == *id && matches!(s, State::Failed { .. }))
    }

    /// Accounts have synced (`ok`: when each last did). What failed for want
    /// of a connection and is `shown` on screen becomes due; the rest waits to
    /// be opened. Returns what became due.
    pub fn synced(&mut self, ok: &HashMap<AccountId, u64>, shown: impl Fn(&(AccountId, T)) -> bool) -> Vec<(AccountId, T)> {
        let mut due = vec![];
        for (k, s) in self.0.iter_mut() {
            let State::Failed { why: Why::Connection, wait, left, ok: seen } = s else { continue };
            let now = ok.get(&k.0).copied();
            if now.is_none() || now == *seen {
                continue;
            }
            *seen = now;
            *left = left.saturating_sub(1);
            if *left == 0 && shown(k) {
                *s = State::Due { wait: *wait };
                due.push(k.clone());
            }
        }
        due
    }
}
