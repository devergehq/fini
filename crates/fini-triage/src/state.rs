//! Persisted triage state: the UI filter and view (REQ-TRI-03), snooze due
//! times, Screener decisions, sender memory, thread overrides, and for
//! Local-only accounts the `fini/*` labels that never reach the provider
//! (REQ-TRI-47). The store keeps each account's [`AccountState`] as JSON, and
//! a Local-only account's `Fini/*` labels one message at a time (D187); this
//! crate defines both and marks what changed.

use crate::engine::Triage;
use crate::model::{MessageKey, MessageMeta, ThreadKey};
use crate::screener::{AccountScreener, ScreenerBook};
use crate::snooze::Snoozes;
use crate::view::{AccountFilter, View};
use fini_core::{AccountId, Label, MailClass, MessageId};
use fini_rules::{classname, ClassifyContext, MailItem, MemoryEntry, SenderKey, SenderMemory};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPersist {
    pub view: View,
    pub filter: AccountFilter,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadOverride {
    pub thread: ThreadKey,
    #[serde(with = "classname::one")]
    pub class: MailClass,
}

/// A Local-only message's `fini/*` labels, kept only here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalLabels {
    pub account: String,
    pub message: String,
    pub labels: Vec<String>,
    /// Labels the provider no longer has because of local-only triage
    /// (none today: system labels always reach the provider).
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageState {
    pub ui: UiPersist,
    pub snoozes: Snoozes,
    pub screener: ScreenerBook,
    pub memory: Vec<MemoryEntry>,
    pub overrides: Vec<ThreadOverride>,
    pub local_labels: Vec<LocalLabels>,
}

/// The version written in [`AccountState`]. Raise it when an earlier Fini
/// could not read what this one writes.
pub const ACCOUNT_STATE_VERSION: u32 = 1;

/// One account's triage state as the store keeps it (D187): everything the
/// user decided that Gmail's labels do not hold. Fields added later take a
/// default, so state an earlier version saved still loads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountState {
    pub version: u32,
    #[serde(default)]
    pub snoozes: Snoozes,
    #[serde(default)]
    pub screener: AccountScreener,
    #[serde(default)]
    pub memory: Vec<MemoryEntry>,
    #[serde(default)]
    pub overrides: Vec<ThreadOverride>,
}

/// What is out of date in an account's saved state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unsaved {
    /// The [`AccountState`].
    pub decisions: bool,
    /// The Local-only messages whose `Fini/*` labels changed. Each is saved on
    /// its own: a mailbox holds tens of thousands, and an action changes a few.
    pub labels: BTreeSet<MessageId>,
}

fn fini_labels(m: &fini_core::Message) -> Vec<String> {
    m.labels.iter().map(Label::name).filter(|n| fini_core::label::is_fini_name(n)).collect()
}

impl AccountState {
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("serialisable")
    }

    /// Read saved state. An error says why it cannot be used: it is damaged,
    /// or a newer Fini wrote it.
    pub fn from_bytes(b: &[u8]) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Version {
            version: u32,
        }
        let v = serde_json::from_slice::<Version>(b).map_err(|e| e.to_string())?.version;
        if v == 0 || v > ACCOUNT_STATE_VERSION {
            return Err(format!("version {v}; this Fini reads up to {ACCOUNT_STATE_VERSION}"));
        }
        serde_json::from_slice(b).map_err(|e| e.to_string())
    }
}

impl Triage {
    /// What to save for `account` now. State restored at launch whose mail has
    /// not loaded yet is in it, so saving halfway through a load loses nothing.
    pub fn snapshot_account(&self, account: &AccountId) -> AccountState {
        let mut snoozes = self.snoozes.clone();
        snoozes.due.retain(|_, (k, _)| &k.account == account);
        AccountState {
            version: ACCOUNT_STATE_VERSION,
            snoozes,
            screener: self.screener.account(account).cloned().unwrap_or_default(),
            memory: self.pipeline.memory.entries().into_iter().filter(|e| e.account == account.0).collect(),
            overrides: self.overrides().into_iter().filter(|o| &o.thread.account == account).collect(),
        }
    }

    /// The `Fini/*` labels to save for a Local-only message; none means there is
    /// nothing to keep.
    pub fn labels_to_save(&self, account: &AccountId, message: &MessageId) -> Vec<String> {
        match self.inbox.message(&MessageKey { account: account.clone(), message: message.clone() }) {
            Some(m) => fini_labels(m),
            None => self.pending_local.get(&(account.0.clone(), message.0.clone())).cloned().unwrap_or_default(),
        }
    }

    /// Put a Local-only account's saved labels back: at launch they wait for
    /// their mail to load. Mail that loaded before the store could be read was
    /// classified afresh; it takes its saved labels back here.
    pub fn restore_labels(&mut self, account: &AccountId, saved: Vec<(MessageId, Vec<String>)>) {
        for (message, names) in saved {
            let k = MessageKey { account: account.clone(), message };
            let Some(m) = self.inbox.message_mut(&k) else {
                self.pending_local.insert((k.account.0, k.message.0), names);
                continue;
            };
            m.labels.retain(|l| !fini_core::label::is_fini_name(&l.name()));
            m.labels.extend(names.iter().map(|n| Label::parse(n)));
            if let Some(u) = self.unsaved.get_mut(account) {
                u.labels.remove(&k.message);
            }
        }
    }

    /// Put saved state back at launch, before the account's mail loads and the
    /// Screener is seeded from it. A decision already made in this session wins.
    pub fn restore_account(&mut self, account: &AccountId, s: AccountState) {
        for (k, due) in s.snoozes.due.into_values() {
            if self.snoozes.get(&k).is_none() {
                self.snoozes.set(&k, Some(due));
            }
        }
        let mine = self.screener.account_mut(account);
        mine.screened_in.extend(s.screener.screened_in);
        for (k, d) in s.screener.decisions {
            mine.decisions.entry(k).or_insert(d);
        }
        for e in s.memory {
            if self.pipeline.memory.get(account, &e.key).is_none() {
                self.pipeline.memory.remember(account, e.key, e.class);
            }
        }
        self.pending_overrides.extend(s.overrides);
    }

    /// Whether saved `Fini/*` labels are waiting for this message to load
    /// (Local-only accounts).
    pub fn has_saved_labels(&self, account: &AccountId, message: &MessageId) -> bool {
        !self.pending_local.is_empty() && self.pending_local.contains_key(&(account.0.clone(), message.0.clone()))
    }

    /// Forget everything decided for an account that is being removed.
    pub(crate) fn forget_account(&mut self, account: &AccountId) {
        self.snoozes.due.retain(|_, (k, _)| &k.account != account);
        self.screener.accounts.remove(account.as_str());
        for e in self.pipeline.memory.entries().into_iter().filter(|e| e.account == account.0) {
            self.pipeline.memory.forget(account, &e.key);
        }
        self.pending_overrides.retain(|o| &o.thread.account != account);
        self.pending_local.retain(|(a, _), _| a != &account.0);
        self.unsaved.remove(account);
    }

    /// What is out of date in each account's saved state, and start over.
    pub fn take_unsaved(&mut self) -> BTreeMap<AccountId, Unsaved> {
        std::mem::take(&mut self.unsaved)
    }

    /// Saving failed: `what` is still to be saved.
    pub fn still_unsaved(&mut self, account: &AccountId, what: Unsaved) {
        let u = self.unsaved.entry(account.clone()).or_default();
        u.decisions |= what.decisions;
        u.labels.extend(what.labels);
    }

    pub fn mark_unsaved(&mut self, account: &AccountId) {
        self.unsaved.entry(account.clone()).or_default().decisions = true;
    }

    /// Thread overrides: the loaded threads', then restored ones whose thread
    /// has not loaded.
    fn overrides(&self) -> Vec<ThreadOverride> {
        let of = |k: &ThreadKey| self.inbox.thread(k).and_then(|t| t.class_override);
        let loaded = self.inbox.thread_keys().filter_map(|k| of(k).map(|class| ThreadOverride { thread: k.clone(), class }));
        let waiting = self.pending_overrides.iter().filter(|o| of(&o.thread).is_none()).cloned();
        loaded.chain(waiting).collect()
    }

    /// Local-only messages' `Fini/*` labels, and restored ones whose message
    /// has not loaded.
    fn local_labels(&self) -> Vec<LocalLabels> {
        let mut out: Vec<LocalLabels> = self
            .inbox
            .messages()
            .filter(|(k, _)| self.inbox.account(&k.account).is_some_and(|a| a.local_only()))
            .map(|(k, m)| LocalLabels {
                account: k.account.0.clone(),
                message: k.message.0.clone(),
                labels: fini_labels(m),
                note: None,
            })
            .filter(|l| !l.labels.is_empty())
            .collect();
        out.extend(self.pending_local.iter().map(|((a, m), l)| LocalLabels { account: a.clone(), message: m.clone(), labels: l.clone(), note: None }));
        out.sort_by(|a, b| (&a.account, &a.message).cmp(&(&b.account, &b.message)));
        out
    }

    pub fn snapshot(&self) -> TriageState {
        TriageState {
            ui: UiPersist { view: self.ui.view.clone(), filter: self.ui.filter.clone() },
            snoozes: self.snoozes.clone(),
            screener: self.screener.clone(),
            memory: self.pipeline.memory.entries(),
            overrides: self.overrides(),
            local_labels: self.local_labels(),
        }
    }

    /// Restore persisted state at launch, before cached mail is hydrated.
    pub fn restore(&mut self, s: TriageState) {
        self.ui.view = s.ui.view;
        self.ui.filter = s.ui.filter;
        self.snoozes = s.snoozes;
        self.screener = s.screener;
        self.pipeline.memory = SenderMemory::from_entries(s.memory);
        self.pending_overrides = s.overrides;
        self.pending_local = s.local_labels.into_iter().map(|l| ((l.account, l.message), l.labels)).collect();
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(&self.snapshot()).map_err(std::io::Error::other)?;
        std::fs::write(path, json)
    }

    pub fn load(&mut self, path: &Path) -> std::io::Result<()> {
        let s: TriageState = serde_json::from_str(&std::fs::read_to_string(path)?).map_err(std::io::Error::other)?;
        self.restore(s);
        Ok(())
    }

    /// Re-load a cached message at launch: no new classification side
    /// effects, no provider writes, no screening. Local-only `fini/*`
    /// labels and thread overrides come back from the restored state.
    pub fn hydrate(&mut self, mut it: MailItem) {
        let acct = it.message.account_id.clone();
        let key = ThreadKey { account: acct.clone(), thread: it.message.thread_id.clone() };
        for name in self.pending_local.remove(&(acct.0.clone(), it.message.id.0.clone())).unwrap_or_default() {
            it.message.labels.insert(Label::parse(&name));
        }
        let thread_override = self.thread_override(&key);
        let ctx = ClassifyContext { thread_override, screened_in: true, screener_on: false };
        let mut c = self.pipeline.classify(&it, &ctx);
        match fini_core::class::class_of(&it.message.labels) {
            Some(existing) => c.class = existing, // the stored class is the record
            None => c.class_delta(&it.message).apply(&mut it.message.labels),
        }
        let possibly_critical = self.keywords.scan(&it, &c).unwrap_or_default();
        let meta = MessageMeta { sender_key: SenderKey::for_item(&it), classification: c, possibly_critical, new_sender: false };
        self.inbox.insert_classified(it.message, meta);
        self.settle_override(&key);
    }

    /// A restored class moves onto its thread once the thread has loaded; the
    /// thread holds it from there, so an undo can clear it for good.
    pub(crate) fn settle_override(&mut self, key: &ThreadKey) {
        let Some(i) = self.pending_overrides.iter().position(|o| &o.thread == key) else { return };
        if let Some(t) = self.inbox.thread_mut(key) {
            t.class_override.get_or_insert(self.pending_overrides[i].class);
            self.pending_overrides.retain(|o| &o.thread != key);
        }
    }

    /// The class the user gave this thread, also before the thread has loaded.
    pub(crate) fn thread_override(&self, key: &ThreadKey) -> Option<MailClass> {
        let loaded = self.inbox.thread(key).and_then(|t| t.class_override);
        loaded.or_else(|| self.pending_overrides.iter().find(|o| &o.thread == key).map(|o| o.class))
    }
}
