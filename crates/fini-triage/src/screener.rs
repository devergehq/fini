//! The Screener's per-account state (03 "Screener"; D2, D15, D35): the
//! screened-in list, Screen in / Screen out decisions, and seeding on first
//! connection from 24 months of history.

use fini_core::{AccountId, Label, MailClass, Message, ThreadId};
use fini_rules::{classname, MailItem, SenderKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// 24 months, the seeding window (REQ-TRI-17, REQ-TRI-36).
pub const SEED_WINDOW_MS: i64 = 730 * 24 * 60 * 60 * 1000;

/// A Screen in or Screen out decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    In {
        #[serde(with = "classname::one")]
        class: MailClass,
    },
    Out,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountScreener {
    /// Seeded or screened-in senders (addresses or List-Ids).
    pub screened_in: BTreeSet<SenderKey>,
    pub decisions: BTreeMap<String, (SenderKey, Decision)>,
}

impl AccountScreener {
    fn key_str(k: &SenderKey) -> String {
        match k {
            SenderKey::Address(a) => format!("addr:{a}"),
            SenderKey::ListId(l) => format!("list:{l}"),
        }
    }

    pub fn decision(&self, k: &SenderKey) -> Option<Decision> {
        self.decisions.get(&Self::key_str(k)).map(|(_, d)| *d)
    }

    pub fn set_decision(&mut self, k: SenderKey, d: Option<Decision>) -> Option<Decision> {
        let ks = Self::key_str(&k);
        match d {
            Some(d) => self.decisions.insert(ks, (k, d)).map(|(_, d)| d),
            None => self.decisions.remove(&ks).map(|(_, d)| d),
        }
    }
}

/// Every account's Screener state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenerBook {
    accounts: BTreeMap<String, AccountScreener>,
    #[serde(skip)]
    rev: fini_core::rev::Rev,
}

/// The keys a message's sender is known by: its address, and its List-Id.
pub fn sender_keys(it: &MailItem) -> Vec<SenderKey> {
    let mut v = vec![SenderKey::Address(it.from_email())];
    if let Some(l) = it.list_id() {
        v.push(SenderKey::ListId(l));
    }
    v
}

impl ScreenerBook {
    pub fn account(&self, a: &AccountId) -> Option<&AccountScreener> {
        self.accounts.get(a.as_str())
    }

    pub fn account_mut(&mut self, a: &AccountId) -> &mut AccountScreener {
        self.rev.bump();
        self.accounts.entry(a.0.clone()).or_default()
    }

    pub(crate) fn remove_account(&mut self, a: &AccountId) {
        self.rev.bump();
        self.accounts.remove(a.as_str());
    }

    /// Changes whenever a sender or a decision may have.
    pub fn rev(&self) -> u64 {
        self.rev.id()
    }

    /// Senders allowed on an account: the screened-in list plus Screen in
    /// decisions, less any later Screen out (the Screener's Allowed tab).
    pub fn allowed_count(&self, a: &AccountId) -> usize {
        let Some(s) = self.account(a) else { return 0 };
        let mut keys: BTreeSet<&SenderKey> = s.screened_in.iter().filter(|k| s.decision(k) != Some(Decision::Out)).collect();
        keys.extend(s.decisions.values().filter(|(_, d)| matches!(d, Decision::In { .. })).map(|(k, _)| k));
        keys.len()
    }

    /// Every sender allowed on an account, as the Allowed list shows them
    /// (D171): the screened-in list and Screen in decisions, less any later
    /// Screen out, each with its decision when one was made.
    pub fn allowed(&self, a: &AccountId) -> Vec<(SenderKey, Option<Decision>)> {
        let Some(s) = self.account(a) else { return vec![] };
        let mut out: BTreeMap<String, (SenderKey, Option<Decision>)> = BTreeMap::new();
        for k in &s.screened_in {
            match s.decision(k) {
                Some(Decision::Out) => {}
                d => {
                    out.insert(AccountScreener::key_str(k), (k.clone(), d));
                }
            }
        }
        for (ks, (k, d)) in &s.decisions {
            if matches!(d, Decision::In { .. }) {
                out.insert(ks.clone(), (k.clone(), Some(*d)));
            }
        }
        out.into_values().collect()
    }

    /// What was decided about mail whose sender goes by `keys`: a block on any of
    /// them wins, else the first decision in their order. The one rule for every
    /// reader: a list the user blocked stays blocked when an allowed address
    /// writes to it, and a blocked address stays blocked on an allowed list.
    pub fn decide(&self, a: &AccountId, keys: &[SenderKey]) -> Option<(SenderKey, Decision)> {
        let s = self.account(a)?;
        let mut made = keys.iter().filter_map(|k| s.decision(k).map(|d| (k.clone(), d)));
        let first = made.next()?;
        if first.1 == Decision::Out {
            return Some(first);
        }
        Some(made.find(|(_, d)| *d == Decision::Out).unwrap_or(first))
    }

    /// Screened in by decision, or on the screened-in list and not blocked.
    /// What the user sent, also to themselves, never waits for a decision.
    pub fn is_screened_in(&self, a: &AccountId, it: &MailItem) -> bool {
        if it.message.is_sent() {
            return true;
        }
        let keys = sender_keys(it);
        match self.decide(a, &keys) {
            Some((_, d)) => d != Decision::Out,
            None => self.account(a).is_some_and(|s| keys.iter().any(|k| s.screened_in.contains(k))),
        }
    }

    /// [`ScreenerBook::decide`] for message `m`. No decision is for mail the
    /// user sent: a block of their own address is for mail that fakes it (D243).
    pub fn decide_on(&self, a: &AccountId, m: &Message, keys: &[SenderKey]) -> Option<(SenderKey, Decision)> {
        if m.is_sent() {
            return None;
        }
        self.decide(a, keys)
    }

    /// [`ScreenerBook::decide_on`] for a mail item.
    pub fn decision_for(&self, a: &AccountId, it: &MailItem) -> Option<(SenderKey, Decision)> {
        self.decide_on(a, &it.message, &sender_keys(it))
    }

    /// Not screened in and no prior decision. (The pipeline adds "not
    /// matched by a user rule".)
    pub fn is_first_time(&self, a: &AccountId, it: &MailItem) -> bool {
        !self.is_screened_in(a, it) && self.decision_for(a, it).is_none()
    }

    /// Seed the screened-in list from an account's history at first
    /// connection: every recipient of Sent mail, and every sender of
    /// received mail the user read, starred or replied to (a thread that
    /// contains a message the user sent), within 24 months of `now_ms`.
    /// `own` holds the account's own addresses, which are never seeded.
    /// Returns how many senders were added.
    pub fn seed(&mut self, a: &AccountId, history: &[Message], own: &[String], now_ms: i64) -> usize {
        let own: HashSet<String> = own.iter().map(|s| s.to_ascii_lowercase()).collect();
        let recent: Vec<&Message> = history.iter().filter(|m| m.date_ms >= now_ms - SEED_WINDOW_MS && m.date_ms <= now_ms).collect();
        let replied_threads: HashSet<&ThreadId> = recent.iter().filter(|m| m.labels.contains(&Label::Sent)).map(|m| &m.thread_id).collect();
        let mut add = BTreeSet::new();
        for m in &recent {
            if m.labels.contains(&Label::Sent) {
                for r in m.to.iter().chain(m.cc.iter()) {
                    add.insert(r.email.trim().to_ascii_lowercase());
                }
            } else if !m.is_unread() || m.is_starred() || replied_threads.contains(&m.thread_id) {
                add.insert(m.from.email.trim().to_ascii_lowercase());
            }
        }
        let s = self.account_mut(a);
        let before = s.screened_in.len();
        for e in add.into_iter().filter(|e| !own.contains(e) && !e.is_empty()) {
            s.screened_in.insert(SenderKey::Address(e));
        }
        s.screened_in.len() - before
    }
}
