//! Persisted triage state: the UI filter and view (REQ-TRI-03), snooze due
//! times, Screener decisions, sender memory, thread overrides, and for
//! Local-only accounts the `fini/*` labels that never reach the provider
//! (REQ-TRI-47). The store keeps each account's [`AccountState`] as JSON, and
//! a Local-only account's `Fini/*` labels one message at a time (D187); this
//! crate defines both and marks what changed.

use crate::engine::{touches_class, Load, Sorted, Triage};
use crate::model::{MessageKey, ThreadKey};
use crate::screener::{AccountScreener, Decision, ScreenerBook};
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
    /// See [`Triage::class_refused`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<ThreadOverride>,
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

/// What a message's saved labels came to when it loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Record {
    None,
    /// None of it counts any more.
    Dropped,
    /// Its labels are on the message, and stay on this Mac.
    Kept,
    /// Its labels are on the message, and the provider is still to get them.
    Owed,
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
            earlier: self.earlier.iter().filter(|o| &o.thread.account == account).cloned().collect(),
        }
    }

    /// The `Fini/*` labels to save for a message; none means there is nothing to
    /// keep: the provider has them, or will get them from the outbox.
    pub fn labels_to_save(&self, account: &AccountId, message: &MessageId) -> Vec<String> {
        let ours = self.local_only(account) || self.owed.get(account).is_some_and(|o| o.contains(message));
        match self.inbox.message(&MessageKey { account: account.clone(), message: message.clone() }) {
            Some(m) if ours => fini_labels(m),
            Some(_) => vec![],
            None => self.pending_local.get(&(account.0.clone(), message.0.clone())).cloned().unwrap_or_default(),
        }
    }

    /// The labels read from an account's store: put back, except on mail that has
    /// loaded already and whose labels the provider has now. That record is dropped.
    pub fn restore_records(&mut self, account: &AccountId, mut saved: Vec<(MessageId, Vec<String>)>) {
        if !self.local_only(account) && !self.switched.contains(account) {
            let loaded = |m: &MessageId| self.inbox.message(&MessageKey { account: account.clone(), message: m.clone() }).is_some();
            let (old, waiting): (Vec<_>, Vec<_>) = saved.into_iter().partition(|(m, _)| loaded(m));
            if !old.is_empty() {
                self.unsaved.entry(account.clone()).or_default().labels.extend(old.into_iter().map(|(m, _)| m));
            }
            saved = waiting;
        }
        self.restore_labels(account, saved);
    }

    /// Put a Local-only account's saved labels back: at launch they wait for
    /// their mail to load. Mail that loaded before the store could be read was
    /// classified afresh; it takes its saved labels back here.
    pub fn restore_labels(&mut self, account: &AccountId, saved: Vec<(MessageId, Vec<String>)>) {
        for (message, names) in saved {
            let k = MessageKey { account: account.clone(), message };
            let Some(labels) = self.inbox.labels_mut(&k) else {
                self.pending_local.insert((k.account.0, k.message.0), names);
                continue;
            };
            labels.retain(|l| !fini_core::label::is_fini_name(&l.name()));
            labels.extend(names.iter().map(|n| Label::parse(n)));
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
        self.earlier.extend(s.earlier);
    }

    /// The provider refused to change the class of some of a thread's messages. Each of
    /// its messages comes with the labels it has without that change, and whether it was
    /// refused. If the class the user gave the thread is the refused one, it goes: the
    /// user's newest earlier one that the messages are back in counts again, or else
    /// Fini's (D256). A newer change of the user's that still waits is left alone.
    /// Whether it changed.
    pub fn class_refused(&mut self, key: &ThreadKey, messages: &[(MessageId, BTreeSet<Label>, bool)]) -> bool {
        let refused = || messages.iter().filter(|m| m.2);
        let waits = |m: &MessageId| touches_class(&self.queue.waiting_labels(&key.account, m), &BTreeSet::new());
        if refused().next().is_none() || refused().any(|m| waits(&m.0)) {
            return false;
        }
        // A message can have two: of two changes to its class, Gmail took the second only.
        let has = |labels: &BTreeSet<Label>, c: MailClass| labels.contains(&Label::Class(c));
        let back = |c: MailClass| refused().any(|m| has(&m.1, c));
        let given = self.thread_override(key);
        // Mail without a class, such as a new message, says nothing of the thread's.
        let stands = |c: MailClass| back(c) || !MailClass::ALL.into_iter().any(back) && messages.iter().any(|m| has(&m.1, c));
        if given.is_some_and(stands) {
            return false;
        }
        let to = self.earlier.iter().rev().filter(|o| &o.thread == key).map(|o| o.class).find(|c| back(*c));
        if to == given {
            return false;
        }
        self.pending_overrides.retain(|o| &o.thread != key);
        match self.inbox.thread_mut(key) {
            Some(t) => t.class_override = to,
            None => self.pending_overrides.extend(to.map(|class| ThreadOverride { thread: key.clone(), class })),
        }
        self.mark_unsaved(&key.account);
        true
    }

    /// Whether classes the user's replaced are kept for this account.
    pub fn keeps_earlier(&self, account: &AccountId) -> bool {
        self.earlier.iter().any(|o| &o.thread.account == account)
    }

    /// The provider has answered every change it was given for the account: the earlier
    /// classes go, unless more changes wait here.
    pub fn all_answered(&mut self, account: &AccountId) {
        if self.keeps_earlier(account) && !self.queue.waits_for(account) {
            self.earlier.retain(|o| &o.thread.account != account);
            self.mark_unsaved(account);
        }
    }

    /// Changes from before the last quit that were read after their mail had loaded: the
    /// mail shows them too.
    pub fn show_kept<'a>(&mut self, account: &AccountId, kept: impl IntoIterator<Item = &'a crate::queue::Kept>) {
        for k in kept {
            for message in &k.ids {
                let Some(labels) = self.inbox.labels_mut(&MessageKey { account: account.clone(), message: message.clone() }) else { continue };
                k.remove.iter().for_each(|n| {
                    labels.remove(&Label::parse(n));
                });
                labels.extend(k.add.iter().map(|n| Label::parse(n)));
            }
        }
    }

    /// Whether a saved class waits for this message to load (Local-only accounts).
    pub fn has_saved_class(&self, account: &AccountId, message: &MessageId) -> bool {
        if self.pending_local.is_empty() {
            return false;
        }
        let names = self.pending_local.get(&(account.0.clone(), message.0.clone()));
        names.is_some_and(|n| n.iter().any(|n| matches!(Label::parse(n), Label::Class(_))))
    }

    /// Take an account's mail out of the model, to be loaded again from its store. What
    /// the user decided stays: the classes given to threads and the `Fini/*` labels kept
    /// here wait for the mail, as after [`Triage::restore_account`].
    pub fn unload_mail(&mut self, account: &AccountId) {
        let Some(info) = self.inbox.account(account).cloned() else { return };
        self.pending_overrides = self.overrides().into_iter().filter(|o| &o.thread.account == account || self.inbox.thread(&o.thread).is_none()).collect();
        let owed = self.owed.get(account);
        let mine = self.inbox.messages().filter(|(k, _)| &k.account == account);
        let kept = mine.filter(|(k, _)| info.local_only() || owed.is_some_and(|o| o.contains(&k.message)));
        let kept: Vec<_> = kept.map(|(k, m)| ((account.0.clone(), k.message.0.clone()), fini_labels(m))).collect();
        self.pending_local.extend(kept);
        self.inbox.remove_account(account);
        self.inbox.add_account(info);
    }

    /// Forget everything decided for an account that is being removed.
    pub(crate) fn forget_account(&mut self, account: &AccountId) {
        self.queue.drop_account(account);
        self.snoozes.due.retain(|_, (k, _)| &k.account != account);
        self.screener.remove_account(account);
        for e in self.pipeline.memory.entries().into_iter().filter(|e| e.account == account.0) {
            self.pipeline.memory.forget(account, &e.key);
        }
        self.pending_overrides.retain(|o| &o.thread.account != account);
        self.earlier.retain(|o| &o.thread.account != account);
        self.pending_local.retain(|(a, _), _| a != &account.0);
        self.unsaved.remove(account);
        self.owed.remove(account);
        self.switched.remove(account);
    }

    /// Where an account's `Fini/*` labels are kept may have changed; `before` is
    /// whether it was Local only (D207).
    pub(crate) fn storage_changed(&mut self, account: &AccountId, before: Option<bool>) {
        let now = self.local_only(account);
        if before.is_none_or(|b| b == now) {
            return;
        }
        if now {
            // What still waits goes without them, and is saved here instead.
            self.owed.remove(account);
            self.switched.remove(account);
            let kept = self.queue.strip(account, |l| fini_core::label::is_fini_name(&l.name()));
            self.unsaved.entry(account.clone()).or_default().labels.extend(kept);
        } else {
            let all = self.inbox.messages().filter(|(k, _)| &k.account == account).map(|(k, _)| k.message.clone()).collect();
            self.owed.insert(account.clone(), all);
            self.switched.insert(account.clone());
        }
    }

    /// The messages whose `Fini/*` labels are still to be handed to the provider.
    pub fn owed(&self, account: &AccountId) -> Vec<MessageId> {
        self.owed.get(account).into_iter().flatten().cloned().collect()
    }

    /// The `Fini/*` labels each of these messages has now; one that is gone has none.
    pub fn fini_labels_now(&self, account: &AccountId, messages: &[MessageId]) -> Vec<BTreeSet<Label>> {
        let of = |m: &MessageId| self.inbox.message(&MessageKey { account: account.clone(), message: m.clone() });
        messages.iter().map(|m| of(m).map(|m| m.labels.iter().filter(|l| fini_core::label::is_fini_name(&l.name())).cloned().collect()).unwrap_or_default()).collect()
    }

    /// These messages owe the provider nothing any more. With `saved`, their
    /// saved labels are dropped at the next save.
    pub fn handed_over(&mut self, account: &AccountId, messages: &[MessageId], saved: bool) {
        if let Some(o) = self.owed.get_mut(account) {
            messages.iter().for_each(|m| {
                o.remove(m);
            });
            if o.is_empty() {
                self.owed.remove(account);
            }
        }
        if saved {
            self.unsaved.entry(account.clone()).or_default().labels.extend(messages.iter().cloned());
        }
    }

    /// The provider will not get these messages' `Fini/*` labels after all: save
    /// them here. `names` are for mail that has not loaded and has none saved.
    pub fn keep_labels(&mut self, account: &AccountId, messages: Vec<(MessageId, Vec<String>)>) {
        for (message, names) in messages {
            if self.inbox.message(&MessageKey { account: account.clone(), message: message.clone() }).is_none() {
                self.pending_local.entry((account.0.clone(), message.0.clone())).or_insert(names);
            }
            self.unsaved.entry(account.clone()).or_default().labels.insert(message);
        }
    }

    /// Whether what the user decided on this account still waits to be saved.
    pub fn decisions_unsaved(&self, account: &AccountId) -> bool {
        self.unsaved.get(account).is_some_and(|u| u.decisions)
    }

    /// Whether `Fini/*` labels of this account still wait to be saved.
    pub fn labels_unsaved(&self, account: &AccountId) -> bool {
        self.unsaved.get(account).is_some_and(|u| !u.labels.is_empty())
    }

    /// What of a message's saved labels goes on when it loads. A Local-only
    /// account's record is all there is, and so it is right after the account
    /// stopped being one: it replaces what the provider has.
    ///
    /// A record left from an earlier switch may be older than what was decided
    /// since, so the provider wins. Where the provider has nothing, only what
    /// cannot have been taken back since counts: a class (another one would have
    /// left its label), and marks this Mac's own decisions still say. A mute, a
    /// `Fini/Done` or a rule's label may have been undone without a trace, and
    /// would hide mail: they are dropped.
    ///
    /// This only puts the labels on `it`: [`Triage::settle_record`] takes the record.
    pub(crate) fn put_on_record(&self, it: &mut MailItem, key: &ThreadKey) -> Record {
        let acct = key.account.clone();
        let Some(names) = self.pending_local.get(&(acct.0.clone(), it.message.id.0.clone())) else { return Record::None };
        let fini = |l: &Label| fini_core::label::is_fini_name(&l.name());
        let mut record: BTreeSet<Label> = names.iter().map(|n| Label::parse(n)).collect();
        let ours = self.local_only(&acct);
        if ours || self.switched.contains(&acct) {
            it.message.labels.retain(|l| !fini(l));
        } else {
            let classed = fini_core::class::class_of(&it.message.labels).is_some();
            let (theirs, inbox) = (it.message.labels.iter().any(fini), it.message.in_inbox());
            record.retain(|l| match l {
                Label::Class(_) => !classed,
                _ if theirs => false,
                Label::Snoozed => !inbox && self.snoozes.get(key).is_some(),
                Label::ScreenedOut => !inbox && matches!(self.screener.decision_for(&acct, it), Some((_, Decision::Out))),
                Label::Screener => inbox && self.screener.is_first_time(&acct, it),
                _ => false,
            });
            if record.is_empty() {
                return Record::Dropped;
            }
        }
        it.message.labels.extend(record);
        if ours { Record::Kept } else { Record::Owed }
    }

    /// The message goes into the model with what [`Triage::put_on_record`] made of
    /// its record: the record waits no longer.
    pub(crate) fn settle_record(&mut self, account: &AccountId, message: &MessageId, r: Record) {
        if r == Record::None {
            return;
        }
        self.pending_local.remove(&(account.0.clone(), message.0.clone()));
        match r {
            Record::Dropped => drop(self.unsaved.entry(account.clone()).or_default().labels.insert(message.clone())),
            Record::Owed => drop(self.owed.entry(account.clone()).or_default().insert(message.clone())),
            Record::Kept | Record::None => {}
        }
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
    ///
    /// The restored labels stay with the message whatever its content does: they
    /// leave the saved state in the step that puts the message in the model.
    pub fn hydrate(&mut self, it: MailItem) {
        let key = ThreadKey { account: it.message.account_id.clone(), thread: it.message.thread_id.clone() };
        let (it, d) = self.sorted(it, &key, Load::Stored);
        self.enter(it, &key, d);
    }

    /// The class stored with the message is the record; the rest is worked out.
    pub(crate) fn sort_stored(&self, it: &mut MailItem, key: &ThreadKey) -> Sorted {
        let record = self.put_on_record(it, key);
        let ctx = ClassifyContext { thread_override: self.thread_override(key), screened_in: true, screener_on: false };
        let mut c = self.pipeline.classify(it, &ctx);
        match fini_core::class::class_of(&it.message.labels) {
            Some(existing) => c.class = existing,
            None => c.class_delta(&it.message).apply(&mut it.message.labels),
        }
        Sorted { possibly_critical: self.keywords.scan(it, &c).unwrap_or_default(), sender_key: SenderKey::for_item(it), record, ..Sorted::new(c, &it.message) }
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
