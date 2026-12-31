//! Where the reader gets a message's raw RFC 5322 bytes.
//!
//! The shell's mailbox carries headers and a snippet, not bodies. Until the
//! store hands the reader cached raw source, [`synthesise`] builds a plain-text
//! message from the mailbox fields so every thread still opens. The integration
//! worker installs a real [`BodySource`] with [`crate::reader::configure`].

use fini_core::ids::{AccountId, MessageId};
use fini_core::mail::{Address, Message};
use fini_mime::localauth::LocalAuthResult;
use fini_mime::metadata::ProviderFacts;
use std::collections::HashMap;

/// A message's raw bytes, plus the facts the metadata panel needs.
///
/// The reader asks through the `*_for` methods, which carry the message's
/// account: provider message ids are unique only within one account. They
/// default to the id-only methods, for sources that hold one account.
pub trait BodySource {
    /// The raw message (Gmail `format=raw`, base64url-decoded), if cached.
    fn raw(&self, id: &MessageId) -> Option<Vec<u8>>;
    /// Provider facts that are not headers (labels, ids, size, internal date).
    fn facts(&self, _id: &MessageId) -> ProviderFacts {
        ProviderFacts::default()
    }
    /// The local DKIM/DMARC result stored at sync time (REQ-RDR-20: no lookup on open).
    fn local_auth(&self, _id: &MessageId) -> LocalAuthResult {
        LocalAuthResult::default()
    }
    /// The raw message of `id` in `account`.
    fn raw_for(&self, _account: &AccountId, id: &MessageId) -> Option<Vec<u8>> {
        self.raw(id)
    }
    /// The provider facts of `id` in `account`.
    fn facts_for(&self, _account: &AccountId, id: &MessageId) -> ProviderFacts {
        self.facts(id)
    }
    /// The local DKIM/DMARC result of `id` in `account`.
    fn local_auth_for(&self, _account: &AccountId, id: &MessageId) -> LocalAuthResult {
        self.local_auth(id)
    }
}

/// Raw messages held in memory, keyed by message id.
#[derive(Default)]
pub struct MemorySource {
    pub raw: HashMap<MessageId, Vec<u8>>,
    pub facts: HashMap<MessageId, ProviderFacts>,
    pub local: HashMap<MessageId, LocalAuthResult>,
    /// Facts for a message id in one account, ahead of `facts`.
    pub account_facts: HashMap<(AccountId, MessageId), ProviderFacts>,
}

impl MemorySource {
    pub fn insert(&mut self, id: MessageId, raw: impl Into<Vec<u8>>) {
        self.raw.insert(id, raw.into());
    }
}

impl BodySource for MemorySource {
    fn raw(&self, id: &MessageId) -> Option<Vec<u8>> {
        self.raw.get(id).cloned()
    }
    fn facts(&self, id: &MessageId) -> ProviderFacts {
        self.facts.get(id).cloned().unwrap_or_default()
    }
    fn local_auth(&self, id: &MessageId) -> LocalAuthResult {
        self.local.get(id).cloned().unwrap_or_default()
    }
    fn facts_for(&self, account: &AccountId, id: &MessageId) -> ProviderFacts {
        self.account_facts.get(&(account.clone(), id.clone())).cloned().unwrap_or_else(|| self.facts(id))
    }
}

fn addr(a: &Address) -> String {
    match &a.name {
        Some(n) if !n.is_empty() => format!("{n} <{}>", a.email),
        _ => a.email.clone(),
    }
}

/// A text/plain message built from the mailbox's fields (no cached body yet).
pub fn synthesise(m: &Message) -> Vec<u8> {
    let mut out = format!("From: {}\r\n", addr(&m.from));
    if !m.to.is_empty() {
        out.push_str(&format!("To: {}\r\n", m.to.iter().map(addr).collect::<Vec<_>>().join(", ")));
    }
    if let Some(r) = m.reply_to.first() {
        out.push_str(&format!("Reply-To: {}\r\n", addr(r)));
    }
    out.push_str(&format!("Subject: {}\r\n", m.subject));
    if let Some(id) = &m.rfc822_id {
        out.push_str(&format!("Message-ID: {id}\r\n"));
    }
    out.push_str("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n");
    out.push_str(&m.snippet);
    out.push_str("\r\n");
    out.into_bytes()
}

/// The metadata panel's provider facts for `id` in `account`, from the
/// message row sync stored: labels, the provider's message and thread ids and
/// the internal date. Asked by account, since another account may hold a
/// message with the same provider id.
pub fn store_facts(store: &fini_store::Store, account: &AccountId, id: &MessageId) -> ProviderFacts {
    let Ok(Some(m)) = store.message(account, id) else { return ProviderFacts::default() };
    ProviderFacts {
        labels: m.labels.iter().map(|l| l.to_string()).collect(),
        message_id: Some(m.id.to_string()),
        thread_id: Some(m.thread_id.to_string()),
        size_bytes: None,
        internal_date: Some(utc_minute(m.date_ms)),
    }
}

/// `YYYY-MM-DD HH:MM` (UTC) for milliseconds since the epoch.
pub fn utc_minute(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

/// Threads fetched from a provider for search results the mailbox does not
/// hold (07: older mail found on the server). The reader shows them like
/// synced threads; nothing here is written to the store.
#[derive(Default)]
pub struct RemoteThreads {
    pub threads: HashMap<fini_core::ids::ThreadId, Vec<Message>>,
    pub raw: HashMap<(AccountId, MessageId), std::sync::Arc<Vec<u8>>>,
    /// The search-result threads asked for.
    pub results: super::fetch::Asks<fini_core::ids::ThreadId>,
    /// Synced messages opened without a stored source, for the integration to fetch
    /// (REQ-PRV-40); taken by [`crate::reader::take_wanted_bodies`].
    pub wanted: Vec<(AccountId, MessageId)>,
    /// The message sources asked for.
    pub bodies: super::fetch::Asks<MessageId>,
    /// When each account last synced (ms), as the integration last told.
    pub synced: HashMap<AccountId, u64>,
}
