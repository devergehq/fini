//! Sender memory (03 stage 3): the class the user last chose for a sender
//! or List-Id with "Always for this sender" ticked, per account.

use crate::classname;
use crate::item::MailItem;
use fini_core::{AccountId, MailClass};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What a memory entry is keyed on.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SenderKey {
    /// A sender address, lower case.
    Address(String),
    /// A List-Id, lower case, without angle brackets.
    ListId(String),
}

impl SenderKey {
    /// The key a reclassify with "Always for this sender" records: the
    /// List-Id when the message has one (mailing lists), else the address.
    pub fn for_item(it: &MailItem) -> SenderKey {
        match it.list_id() {
            Some(l) => SenderKey::ListId(l),
            None => SenderKey::Address(it.from_email()),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            SenderKey::Address(a) => a.clone(),
            SenderKey::ListId(l) => format!("List-Id {l}"),
        }
    }
}

/// A persisted memory entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub account: String,
    pub key: SenderKey,
    #[serde(with = "classname::one")]
    pub class: MailClass,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SenderMemory {
    map: BTreeMap<(AccountId, SenderKey), MailClass>,
    rev: fini_core::rev::Rev,
}

impl SenderMemory {
    /// Record a class; returns the entry it replaced (for undo).
    pub fn remember(&mut self, account: &AccountId, key: SenderKey, class: MailClass) -> Option<MailClass> {
        self.rev.bump();
        self.map.insert((account.clone(), key), class)
    }

    pub fn forget(&mut self, account: &AccountId, key: &SenderKey) -> Option<MailClass> {
        self.rev.bump();
        self.map.remove(&(account.clone(), key.clone()))
    }

    /// Changes whenever an entry may have.
    pub fn rev(&self) -> u64 {
        self.rev.id()
    }

    pub fn get(&self, account: &AccountId, key: &SenderKey) -> Option<MailClass> {
        self.map.get(&(account.clone(), key.clone())).copied()
    }

    /// The entry deciding this message: address first, then List-Id.
    pub fn lookup(&self, it: &MailItem) -> Option<(SenderKey, MailClass)> {
        let acct = &it.message.account_id;
        let addr = SenderKey::Address(it.from_email());
        if let Some(c) = self.get(acct, &addr) {
            return Some((addr, c));
        }
        let list = SenderKey::ListId(it.list_id()?);
        self.get(acct, &list).map(|c| (list, c))
    }

    pub fn entries(&self) -> Vec<MemoryEntry> {
        self.map.iter().map(|((a, k), c)| MemoryEntry { account: a.0.clone(), key: k.clone(), class: *c }).collect()
    }

    pub fn from_entries(entries: impl IntoIterator<Item = MemoryEntry>) -> Self {
        let mut m = SenderMemory::default();
        for e in entries {
            m.remember(&AccountId::new(e.account), e.key, e.class);
        }
        m
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}
