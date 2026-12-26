//! The in-memory inbox: every synced message with its classification
//! metadata, grouped into threads, across every account.
//!
//! Messages enter only through [`Inbox::insert_classified`], which takes the
//! classification with the message: a message cannot be listed before its
//! class is assigned (REQ-TRI-08). [`Inbox::render_before_classify`] is the
//! instrument that would count a violation.

use fini_core::rev::Rev;
use fini_core::{Account, AccountId, Label, MailClass, Message, MessageId, ThreadId};
use fini_rules::{Classification, KeywordHit, SenderKey};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// A thread across accounts: thread ids are unique only within an account.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ThreadKey {
    pub account: AccountId,
    pub thread: ThreadId,
}

// fini-core ids carry no serde; a thread key persists as two strings.
impl serde::Serialize for ThreadKey {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        (self.account.as_str(), self.thread.as_str()).serialize(s)
    }
}
impl<'de> serde::Deserialize<'de> for ThreadKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let (a, t): (String, String) = serde::Deserialize::deserialize(d)?;
        Ok(ThreadKey::new(a, t))
    }
}

impl ThreadKey {
    pub fn new(account: impl Into<AccountId>, thread: impl Into<ThreadId>) -> Self {
        ThreadKey { account: account.into(), thread: thread.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MessageKey {
    pub account: AccountId,
    pub message: MessageId,
}

/// Account health for the inbox-zero state (REQ-TRI-30).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountHealth {
    Healthy,
    AuthNeeded,
    Error(String),
}

impl AccountHealth {
    pub fn line(&self) -> Option<String> {
        match self {
            AccountHealth::Healthy => None,
            AccountHealth::AuthNeeded => Some("auth needed".into()),
            AccountHealth::Error(e) => Some(e.clone()),
        }
    }
}

/// An account as the inbox shows it (Settings › Accounts).
#[derive(Clone, Debug)]
pub struct AccountInfo {
    pub account: Account,
    /// Short name shown on every row (REQ-TRI-02).
    pub short_name: String,
    /// Account colour marker, a colour token or hex value from Settings.
    pub color: String,
    pub last_sync_ms: Option<i64>,
    pub health: AccountHealth,
}

impl AccountInfo {
    pub fn new(account: Account, short_name: &str, color: &str) -> Self {
        AccountInfo { account, short_name: short_name.into(), color: color.into(), last_sync_ms: None, health: AccountHealth::Healthy }
    }

    pub fn local_only(&self) -> bool {
        self.account.state_storage == fini_core::StateStorage::LocalOnly
    }
}

/// What Fini knows about a message beyond its labels.
#[derive(Clone, Debug)]
pub struct MessageMeta {
    pub classification: Classification,
    /// Possibly-critical keyword hits (REQ-TRI-38); empty when not marked.
    pub possibly_critical: Vec<KeywordHit>,
    /// Critical mail from a first-time sender (REQ-TRI-18).
    pub new_sender: bool,
    /// The sender key used by Screener decisions and sender memory.
    pub sender_key: SenderKey,
}

/// Per-thread local state.
#[derive(Clone, Debug, Default)]
pub struct ThreadState {
    /// Message ids, oldest first.
    pub messages: Vec<MessageId>,
    /// Stage-1 override set with Reclassify… (REQ-TRI-43).
    pub class_override: Option<MailClass>,
    /// When a snoozed thread came back: it sorts at the top (REQ-TRI-21).
    pub resurfaced_ms: Option<i64>,
}

#[derive(Debug, Default)]
pub struct Inbox {
    pub accounts: BTreeMap<AccountId, AccountInfo>,
    /// Shared with the window's copy of the mail: writing to one goes through
    /// `Arc::make_mut`, so what the window holds never changes under it.
    messages: HashMap<MessageKey, Arc<Message>>,
    meta: HashMap<MessageKey, MessageMeta>,
    threads: BTreeMap<ThreadKey, ThreadState>,
    render_violations: Cell<usize>,
    /// Changes whenever who sent the mail, or who waits in the Screener, may have.
    senders: Rev,
    /// Changes with the messages, their metadata and the threads.
    mail: Rev,
    /// Changes with the messages the user sent, and with which those are.
    sent: Rev,
    pub(crate) counted: Cell<usize>,
    pub(crate) counts: RefCell<crate::counts::KeptCounts>,
}

impl Inbox {
    pub fn add_account(&mut self, info: AccountInfo) {
        self.senders.bump();
        self.mail.bump();
        self.accounts.insert(info.account.id.clone(), info);
    }

    /// Forget an account and every message and thread it brought (Remove Account).
    pub fn remove_account(&mut self, id: &AccountId) -> Option<AccountInfo> {
        self.senders.bump();
        self.mail.bump();
        self.sent.bump();
        self.messages.retain(|k, _| &k.account != id);
        self.meta.retain(|k, _| &k.account != id);
        self.threads.retain(|k, _| &k.account != id);
        self.accounts.remove(id)
    }

    pub fn account(&self, id: &AccountId) -> Option<&AccountInfo> {
        self.accounts.get(id)
    }

    pub fn account_mut(&mut self, id: &AccountId) -> Option<&mut AccountInfo> {
        self.accounts.get_mut(id)
    }

    /// The only way a message enters the inbox: with its classification.
    pub fn insert_classified(&mut self, message: Message, meta: MessageMeta) {
        self.senders.bump();
        self.mail.bump();
        let id = message.id.clone();
        let tk = ThreadKey { account: message.account_id.clone(), thread: message.thread_id.clone() };
        let mk = MessageKey { account: tk.account.clone(), message: id.clone() };
        self.meta.insert(mk.clone(), meta);
        let sent = message.labels.contains(&Label::Sent);
        let was = self.messages.insert(mk, Arc::new(message));
        if sent || was.is_some_and(|m| m.labels.contains(&Label::Sent)) {
            self.sent.bump();
        }
        let msgs = &self.messages;
        let t = self.threads.entry(tk.clone()).or_default();
        if !t.messages.contains(&id) {
            t.messages.push(id);
        }
        t.messages.sort_by_key(|id| msgs.get(&MessageKey { account: tk.account.clone(), message: id.clone() }).map(|m| m.date_ms).unwrap_or(0));
    }

    pub fn thread_keys(&self) -> impl Iterator<Item = &ThreadKey> {
        self.threads.keys()
    }

    pub fn thread(&self, k: &ThreadKey) -> Option<&ThreadState> {
        self.threads.get(k)
    }

    pub fn thread_mut(&mut self, k: &ThreadKey) -> Option<&mut ThreadState> {
        // Reclassified as Critical, a thread leaves the Screener.
        if self.any_label(k, &Label::Screener) {
            self.senders.bump();
        }
        self.mail.bump();
        self.threads.get_mut(k)
    }

    /// The thread's messages, oldest first.
    pub fn thread_messages(&self, k: &ThreadKey) -> Vec<&Message> {
        self.threads
            .get(k)
            .map(|t| t.messages.iter().filter_map(|id| self.message(&MessageKey { account: k.account.clone(), message: id.clone() })).collect())
            .unwrap_or_default()
    }

    /// Every thread with its state and its messages, oldest first, in one pass.
    /// The slice is reused from thread to thread.
    pub(crate) fn each_thread<'a>(&'a self, mut f: impl FnMut(&'a ThreadKey, &'a ThreadState, &[&'a Message])) {
        let mut key = MessageKey { account: AccountId::new(""), message: MessageId::new("") };
        let mut messages = Vec::new();
        for (k, t) in &self.threads {
            // One key for all the lookups: a new one per message costs two allocations.
            key.account.0.clone_from(&k.account.0);
            messages.clear();
            for id in &t.messages {
                key.message.0.clone_from(&id.0);
                messages.extend(self.message(&key));
            }
            f(k, t, &messages);
        }
    }

    /// Every thread with its state and its messages, oldest first, each with
    /// its metadata, in one pass: what the window's copy of the mail is made
    /// from. The slice is reused from thread to thread.
    pub fn each_thread_shared<'a>(&'a self, mut f: impl FnMut(&'a ThreadKey, &'a ThreadState, &[(&'a Arc<Message>, Option<&'a MessageMeta>)])) {
        let mut key = MessageKey { account: AccountId::new(""), message: MessageId::new("") };
        let mut messages = Vec::new();
        for (k, t) in &self.threads {
            key.account.0.clone_from(&k.account.0);
            messages.clear();
            for id in &t.messages {
                key.message.0.clone_from(&id.0);
                messages.extend(self.messages.get(&key).map(|m| (m, self.meta.get(&key))));
            }
            f(k, t, &messages);
        }
    }

    pub fn thread_messages_cloned(&self, k: &ThreadKey) -> Vec<Message> {
        self.thread_messages(k).into_iter().cloned().collect()
    }

    pub fn message(&self, k: &MessageKey) -> Option<&Message> {
        self.messages.get(k).map(|m| &**m)
    }

    pub fn message_mut(&mut self, k: &MessageKey) -> Option<&mut Message> {
        self.senders.bump();
        self.mail.bump();
        self.sent.bump();
        self.messages.get_mut(k).map(Arc::make_mut)
    }

    pub fn meta(&self, k: &MessageKey) -> Option<&MessageMeta> {
        self.meta.get(k)
    }

    /// The message's possibly-critical hits, the only part of its metadata that
    /// changes after it came in.
    pub fn markers_mut(&mut self, k: &MessageKey) -> Option<&mut Vec<KeywordHit>> {
        self.mail.bump();
        self.meta.get_mut(k).map(|m| &mut m.possibly_critical)
    }

    pub fn messages(&self) -> impl Iterator<Item = (&MessageKey, &Message)> {
        self.messages.iter().map(|(k, m)| (k, &**m))
    }

    /// Apply a label delta to a message locally.
    pub fn apply_delta(&mut self, account: &AccountId, d: &fini_core::LabelDelta) {
        let k = MessageKey { account: account.clone(), message: d.message.clone() };
        let Some(m) = self.messages.get_mut(&k).map(Arc::make_mut) else { return };
        let sent = m.labels.contains(&Label::Sent);
        let thread = ThreadKey { account: k.account, thread: m.thread_id.clone() };
        d.apply(&mut m.labels);
        self.mail.bump();
        if sent != m.labels.contains(&Label::Sent) {
            self.sent.bump();
        }
        // Any change to a thread with mail in the Screener may let it in or out.
        if sent != m.labels.contains(&Label::Sent) || d.remove.contains(&Label::Screener) || self.any_label(&thread, &Label::Screener) {
            self.senders.bump();
        }
    }

    /// Changes whenever a message, its metadata or a thread may have, so that
    /// whoever keeps a copy of the mail knows when to take a new one.
    /// [`Self::account_mut`] is not counted: sync notes the time of every poll
    /// there, so whoever shows an account compares what it shows.
    pub fn mail_rev(&self) -> u64 {
        self.mail.id()
    }

    /// Changes whenever a message the user sent may have: who they write to
    /// is read from those alone. A change of labels on other mail, or one that
    /// leaves a message sent, does not count.
    pub fn sent_rev(&self) -> u64 {
        self.sent.id()
    }

    /// See [`crate::Triage::senders_rev`].
    pub(crate) fn senders_rev(&self) -> u64 {
        self.senders.id()
    }

    /// Instrumented check used by every list render: a message without a
    /// classification record counts as a render-before-classify event.
    pub(crate) fn note_render(&self, k: &ThreadKey) {
        if let Some(t) = self.threads.get(k) {
            for id in &t.messages {
                if !self.meta.contains_key(&MessageKey { account: k.account.clone(), message: id.clone() }) {
                    self.render_violations.set(self.render_violations.get() + 1);
                }
            }
        }
    }

    /// Render-before-classify events seen so far (REQ-TRI-08; zero expected).
    pub fn render_before_classify(&self) -> usize {
        self.render_violations.get()
    }

    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    /// Where the thread shows (REQ-TRI-43), from core's placement rule.
    pub fn thread_class(&self, k: &ThreadKey) -> Option<MailClass> {
        let t = self.threads.get(k)?;
        fini_core::class::thread_view_class(t.class_override, self.thread_messages(k))
    }

    /// The thread waits in the Screener: every inbox message carries
    /// `fini/screener`, and it is not Critical (critical bypasses).
    pub fn in_screener(&self, k: &ThreadKey) -> bool {
        let inbox: Vec<&Message> = self.thread_messages(k).into_iter().filter(|m| m.in_inbox()).collect();
        !inbox.is_empty() && inbox.iter().all(|m| m.labels.contains(&Label::Screener)) && self.thread_class(k) != Some(MailClass::Critical)
    }

    pub fn any_label(&self, k: &ThreadKey, l: &Label) -> bool {
        self.thread_messages(k).iter().any(|m| m.labels.contains(l))
    }

    pub fn is_unread(&self, k: &ThreadKey) -> bool {
        self.thread_messages(k).iter().any(|m| m.is_unread())
    }

    pub fn is_starred(&self, k: &ThreadKey) -> bool {
        self.any_label(k, &Label::Starred)
    }

    /// Any inbox message of the thread is marked possibly critical.
    pub fn possibly_critical(&self, k: &ThreadKey) -> bool {
        self.thread_messages(k).iter().any(|m| {
            m.in_inbox() && self.meta.get(&MessageKey { account: k.account.clone(), message: m.id.clone() }).is_some_and(|x| !x.possibly_critical.is_empty())
        })
    }

    /// Sort time: the latest message, or when it resurfaced from snooze.
    pub fn sort_time(&self, k: &ThreadKey) -> i64 {
        let latest = self.thread_messages(k).iter().map(|m| m.date_ms).max().unwrap_or(0);
        latest.max(self.threads.get(k).and_then(|t| t.resurfaced_ms).unwrap_or(i64::MIN))
    }

    pub fn latest_message(&self, k: &ThreadKey) -> Option<&Message> {
        self.thread_messages(k).into_iter().max_by_key(|m| m.date_ms)
    }

    pub fn meta_for_thread(&self, k: &ThreadKey) -> Vec<(&Message, &MessageMeta)> {
        self.thread_messages(k)
            .into_iter()
            .filter_map(|m| self.meta.get(&MessageKey { account: k.account.clone(), message: m.id.clone() }).map(|x| (m, x)))
            .collect()
    }
}

