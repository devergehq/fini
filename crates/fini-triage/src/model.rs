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
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
    /// The name the account is shown by (REQ-TRI-02, D215).
    pub name: String,
    /// What a search may call it besides (its short label from before D215).
    pub search_word: String,
    /// Account colour marker, a colour token or hex value from Settings.
    pub color: String,
    pub last_sync_ms: Option<i64>,
    pub health: AccountHealth,
}

impl AccountInfo {
    pub fn new(account: Account, name: &str, color: &str) -> Self {
        AccountInfo { account, name: name.into(), search_word: String::new(), color: color.into(), last_sync_ms: None, health: AccountHealth::Healthy }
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
    /// Fini could not sort it. It says where the message shows while it has no
    /// class label (D220), and is never saved: the next load tries again.
    pub unsorted: bool,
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
    /// Changes with the messages, their metadata and the threads, and knows
    /// which thread each change touched.
    mail: crate::changes::Changes,
    /// Messages that may be in more threads than the one they name.
    moved: HashSet<MessageKey>,
    /// Every account with mail here, also one that is not in `accounts`.
    holding: BTreeSet<AccountId>,
    pub(crate) senders: RefCell<crate::senders::KeptSenders>,
    /// Changes with the messages the user sent, and with which those are.
    sent: Rev,
    pub(crate) counts: RefCell<crate::counts::KeptCounts>,
}

impl Inbox {
    pub fn add_account(&mut self, info: AccountInfo) {
        self.mail.everything();
        self.accounts.insert(info.account.id.clone(), info);
    }

    /// Forget an account and every message and thread it brought (Remove Account).
    pub fn remove_account(&mut self, id: &AccountId) -> Option<AccountInfo> {
        self.mail.everything();
        self.moved.retain(|k| &k.account != id);
        self.holding.remove(id);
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
        let id = message.id.clone();
        let tk = ThreadKey { account: message.account_id.clone(), thread: message.thread_id.clone() };
        let mk = MessageKey { account: tk.account.clone(), message: id.clone() };
        if self.messages.get(&mk).is_some_and(|m| m.thread_id != message.thread_id) {
            self.moved.insert(mk.clone());
        }
        if !self.holding.contains(&mk.account) {
            self.holding.insert(mk.account.clone());
        }
        self.meta.insert(mk.clone(), meta);
        let sent = message.labels.contains(&Label::Sent);
        let was = self.messages.insert(mk.clone(), Arc::new(message));
        if sent || was.is_some_and(|m| m.labels.contains(&Label::Sent)) {
            self.sent.bump();
        }
        self.message_changed(&mk);
        let msgs = &self.messages;
        let t = self.threads.entry(tk.clone()).or_default();
        if !t.messages.contains(&id) {
            t.messages.push(id);
        }
        t.messages.sort_by_key(|id| msgs.get(&MessageKey { account: tk.account.clone(), message: id.clone() }).map(|m| m.date_ms).unwrap_or(0));
    }

    /// Every account with mail here.
    pub(crate) fn holding(&self) -> impl Iterator<Item = &AccountId> {
        self.holding.iter()
    }

    pub fn thread_keys(&self) -> impl Iterator<Item = &ThreadKey> {
        self.threads.keys()
    }

    pub fn thread(&self, k: &ThreadKey) -> Option<&ThreadState> {
        self.threads.get(k)
    }

    pub fn thread_mut(&mut self, k: &ThreadKey) -> Option<&mut ThreadState> {
        self.mail.thread(k.clone());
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

    /// One thread as [`Self::each_thread_shared`] gives it.
    #[allow(clippy::type_complexity)]
    pub fn thread_shared(&self, k: &ThreadKey) -> Option<(&ThreadState, Vec<(&Arc<Message>, Option<&MessageMeta>)>)> {
        let t = self.threads.get(k)?;
        let of = |id: &MessageId| {
            let key = MessageKey { account: k.account.clone(), message: id.clone() };
            self.messages.get(&key).map(|m| (m, self.meta.get(&key)))
        };
        Some((t, t.messages.iter().filter_map(of).collect()))
    }

    /// A message to share, as [`Self::each_thread_shared`] gives it.
    pub fn message_shared(&self, k: &MessageKey) -> Option<&Arc<Message>> {
        self.messages.get(k)
    }

    pub fn thread_messages_cloned(&self, k: &ThreadKey) -> Vec<Message> {
        self.thread_messages(k).into_iter().cloned().collect()
    }

    pub fn message(&self, k: &MessageKey) -> Option<&Message> {
        self.messages.get(k).map(|m| &**m)
    }

    /// The whole message, to edit. Its thread can be changed too, so whoever
    /// keeps a copy of the mail takes everything again: for its labels alone
    /// there are [`Self::apply_delta`] and `labels_mut`.
    pub fn message_mut(&mut self, k: &MessageKey) -> Option<&mut Message> {
        self.mail.everything();
        self.moved.insert(k.clone());
        self.sent.bump();
        self.messages.get_mut(k).map(Arc::make_mut)
    }

    pub(crate) fn labels_mut(&mut self, k: &MessageKey) -> Option<&mut BTreeSet<Label>> {
        self.message_changed(k);
        self.messages.get_mut(k).map(|m| &mut Arc::make_mut(m).labels)
    }

    /// The message is deleted for good: it leaves its thread, and the last one
    /// takes the thread with it. Returns the thread it was in.
    pub fn remove_message(&mut self, k: &MessageKey) -> Option<ThreadKey> {
        let thread = ThreadKey { account: k.account.clone(), thread: self.messages.get(k)?.thread_id.clone() };
        self.message_changed(k);
        if self.messages.remove(k).is_some_and(|m| m.labels.contains(&Label::Sent)) {
            self.sent.bump();
        }
        self.meta.remove(k);
        if self.moved.remove(k) {
            // It changed threads: the older ones may still name it.
            self.threads.retain(|t, st| {
                if t.account == k.account {
                    st.messages.retain(|m| *m != k.message);
                }
                !st.messages.is_empty()
            });
        } else if let Some(st) = self.threads.get_mut(&thread) {
            st.messages.retain(|m| *m != k.message);
            if st.messages.is_empty() {
                self.threads.remove(&thread);
            }
        }
        Some(thread)
    }

    /// Say that a message, its metadata or its place in its thread changed.
    fn message_changed(&mut self, k: &MessageKey) {
        match self.messages.get(k) {
            Some(m) if !self.moved.contains(k) => self.mail.thread(ThreadKey { account: k.account.clone(), thread: m.thread_id.clone() }),
            _ => self.mail.everything(),
        }
    }

    pub fn meta(&self, k: &MessageKey) -> Option<&MessageMeta> {
        self.meta.get(k)
    }

    /// The message's possibly-critical hits, the only part of its metadata that
    /// changes after it came in.
    pub fn markers_mut(&mut self, k: &MessageKey) -> Option<&mut Vec<KeywordHit>> {
        self.message_changed(k);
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
        d.apply(&mut m.labels);
        if sent != m.labels.contains(&Label::Sent) {
            self.sent.bump();
        }
        self.message_changed(&k);
    }

    /// Changes whenever a message, its metadata or a thread may have, so that
    /// whoever keeps a copy of the mail knows when to take a new one.
    /// [`Self::account_mut`] is not counted: sync notes the time of every poll
    /// there, so whoever shows an account compares what it shows.
    pub fn mail_rev(&self) -> u64 {
        self.mail.rev()
    }

    /// Changes whenever a message the user sent may have: who they write to
    /// is read from those alone. A change of labels on other mail, or one that
    /// leaves a message sent, does not count.
    pub fn sent_rev(&self) -> u64 {
        self.sent.id()
    }

    /// The threads changed since [`Self::mail_rev`] was `rev`, for a copy of
    /// the mail taken then; `None` when it has to be taken whole.
    pub fn changed_since(&self, rev: u64) -> Option<BTreeSet<ThreadKey>> {
        self.mail.since(rev)
    }

    /// The thread, or a message in it, has an id that another account uses
    /// too. Ids are unique only within an account.
    pub fn id_in_two_accounts(&self, k: &ThreadKey) -> bool {
        let Some(t) = self.threads.get(k) else { return false };
        self.holding.iter().filter(|a| **a != k.account).any(|a| {
            self.threads.contains_key(&ThreadKey { account: a.clone(), thread: k.thread.clone() })
                || t.messages.iter().any(|m| self.messages.contains_key(&MessageKey { account: a.clone(), message: m.clone() }))
        })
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
        fini_core::class::thread_view_class(t.class_override, self.thread_messages(k), |m| self.unsorted(&k.account, &m.id))
    }

    /// Fini could not sort this message (D220).
    pub fn unsorted(&self, account: &AccountId, message: &MessageId) -> bool {
        self.meta.get(&MessageKey { account: account.clone(), message: message.clone() }).is_some_and(|m| m.unsorted)
    }

    /// The thread waits in the Screener: every inbox message carries
    /// `fini/screener`, and it is not Critical (critical bypasses).
    pub fn in_screener(&self, k: &ThreadKey) -> bool {
        let inbox = self.inbox_messages(k);
        !inbox.is_empty() && inbox.iter().all(|m| m.labels.contains(&Label::Screener)) && self.thread_class(k) != Some(MailClass::Critical)
    }

    pub fn any_label(&self, k: &ThreadKey, l: &Label) -> bool {
        self.thread_messages(k).iter().any(|m| m.labels.contains(l))
    }

    pub fn is_unread(&self, k: &ThreadKey) -> bool {
        self.counting(k, None).iter().any(|m| m.is_unread())
    }

    pub fn is_starred(&self, k: &ThreadKey) -> bool {
        self.any_label(k, &Label::Starred)
    }

    /// Any inbox message of the thread is marked possibly critical.
    pub fn possibly_critical(&self, k: &ThreadKey) -> bool {
        self.inbox_messages(k).iter().any(|m| {
            self.meta.get(&MessageKey { account: k.account.clone(), message: m.id.clone() }).is_some_and(|x| !x.possibly_critical.is_empty())
        })
    }

    /// Sort time: the latest message, or when it resurfaced from snooze.
    pub fn sort_time(&self, k: &ThreadKey) -> i64 {
        let latest = self.thread_messages(k).iter().map(|m| m.date_ms).max().unwrap_or(0);
        latest.max(self.threads.get(k).and_then(|t| t.resurfaced_ms).unwrap_or(i64::MIN))
    }

    /// The messages of the thread that count (decisions.md D249).
    fn counting(&self, k: &ThreadKey, there: Option<Label>) -> Vec<&Message> {
        let mut mail = self.thread_messages(k);
        let counts = fini_core::mail::Counts::of(mail.iter().copied(), there);
        mail.retain(|m| counts.has(m));
        mail
    }

    /// The messages that keep the thread in the inbox (D249).
    pub fn inbox_messages(&self, k: &ThreadKey) -> Vec<&Message> {
        let mut mail = self.counting(k, None);
        mail.retain(|m| m.in_inbox());
        mail
    }

    /// [`Inbox::inbox_messages`] with what Fini found out about each.
    pub(crate) fn inbox_meta(&self, k: &ThreadKey) -> Vec<(&Message, &MessageMeta)> {
        let mut mail = self.meta_for_thread(k);
        let counts = fini_core::mail::Counts::of(self.thread_messages(k), None);
        mail.retain(|(m, _)| m.in_inbox() && counts.has(m));
        mail
    }

    pub fn latest_message(&self, k: &ThreadKey) -> Option<&Message> {
        self.counting(k, None).into_iter().max_by_key(|m| m.date_ms)
    }

    /// The message whose sender a command about the thread's sender means
    /// (decisions.md D243).
    pub fn sender_mail(&self, k: &ThreadKey) -> Option<&Message> {
        self.sender_mail_in(k, None)
    }

    /// [`Inbox::sender_mail`] in the view of Trash or Spam (`there`).
    pub fn sender_mail_in(&self, k: &ThreadKey, there: Option<&Label>) -> Option<&Message> {
        let own = |email: &str| self.accounts.values().any(|a| a.account.email.trim().eq_ignore_ascii_case(email));
        let mut mail = self.thread_messages(k);
        mail.retain(|m| !m.labels.contains(&Label::Draft));
        let counts = fini_core::mail::Counts::of(mail.iter().copied(), there.cloned());
        fini_core::mail::sender_mail(mail.iter().copied().filter(|m| counts.has(m)), own)
    }

    pub fn meta_for_thread(&self, k: &ThreadKey) -> Vec<(&Message, &MessageMeta)> {
        self.thread_messages(k)
            .into_iter()
            .filter_map(|m| self.meta.get(&MessageKey { account: k.account.clone(), message: m.id.clone() }).map(|x| (m, x)))
            .collect()
    }
}

