//! Shared harness for fini-triage tests: three accounts and a mock Gmail
//! that keeps each message's provider-side labels (no network).
#![allow(dead_code)]

use fini_core::{Account, AccountId, Address, Label, Message, MessageId, Ownership, ProviderKind};
use fini_rules::{AuthResults, MailItem};
use fini_triage::*;
use std::collections::{BTreeSet, HashMap, VecDeque};

pub const NOW: i64 = 1_800_000_000_000;
pub const MIN: i64 = 60_000;
pub const DAY: i64 = 24 * 60 * MIN;

pub const PERSONAL: &str = "personal"; // Ownership = Mine: Screener on
pub const DEVERGE: &str = "deverge"; // Administered: Screener off
pub const CLIENT: &str = "client"; // Client Workspace: Local only, Screener off

/// Mock Gmail: provider-side labels per message, plus failure scripting.
#[derive(Default)]
pub struct Gmail {
    pub labels: HashMap<(String, String), BTreeSet<Label>>,
    pub offline: bool,
    /// Results to return for the next calls, before normal behaviour.
    pub script: VecDeque<Result<(), ProviderError>>,
    /// Return 429 on every Nth call (1-based), if set.
    pub rate_limit_every: Option<usize>,
    /// Message ids the provider refuses with 403.
    pub forbidden: BTreeSet<String>,
    pub calls: usize,
    pub max_ids_in_a_call: usize,
    pub unretried_429: usize,
}

impl LabelSink for Gmail {
    fn batch_modify(&mut self, account: &AccountId, ids: &[MessageId], add: &BTreeSet<Label>, remove: &BTreeSet<Label>) -> Result<(), ProviderError> {
        if self.offline {
            return Err(ProviderError::Offline);
        }
        self.calls += 1;
        self.max_ids_in_a_call = self.max_ids_in_a_call.max(ids.len());
        if let Some(r) = self.script.pop_front() {
            r?;
        }
        if self.rate_limit_every.is_some_and(|n| self.calls.is_multiple_of(n)) {
            return Err(ProviderError::RateLimited { retry_after_ms: 1000 });
        }
        if ids.iter().any(|id| self.forbidden.contains(id.as_str())) {
            return Err(ProviderError::Rejected { status: 403, message: "Forbidden".into() });
        }
        for id in ids {
            let l = self.labels.entry((account.0.clone(), id.0.clone())).or_default();
            for r in remove {
                l.remove(r);
            }
            for a in add {
                l.insert(a.clone());
            }
        }
        Ok(())
    }
}

impl Gmail {
    pub fn deliver(&mut self, m: &Message) {
        self.labels.insert((m.account_id.0.clone(), m.id.0.clone()), m.labels.clone());
    }
    pub fn get(&self, account: &str, id: &str) -> BTreeSet<Label> {
        self.labels.get(&(account.into(), id.into())).cloned().unwrap_or_default()
    }
    pub fn has(&self, account: &str, id: &str, l: &Label) -> bool {
        self.get(account, id).contains(l)
    }
    /// `labels.list`: every label name present on the account.
    pub fn labels_list(&self, account: &str) -> BTreeSet<String> {
        self.labels.iter().filter(|((a, _), _)| a == account).flat_map(|(_, ls)| ls.iter().map(Label::name)).collect()
    }
}

pub fn triage() -> Triage {
    let mut t = Triage::with_defaults();
    for (id, email, own, short, color) in [
        (PERSONAL, "patrick@gmail.example", Ownership::Mine, "Personal", "#3b82f6"),
        (DEVERGE, "patrick@deverge.example", Ownership::Administered, "Deverge", "#10b981"),
        (CLIENT, "patrick@client-a.example", Ownership::Client, "Client A", "#f59e0b"),
    ] {
        let mut info = AccountInfo::new(Account::new(AccountId::new(id), email, ProviderKind::Gmail, own), short, color);
        info.last_sync_ms = Some(NOW - MIN);
        t.add_account(info);
    }
    t
}

/// A plain inbox message.
pub fn msg(account: &str, thread: &str, id: &str, from: &str, subject: &str, date_ms: i64) -> MailItem {
    let mut m = Message::fixture(id, thread, account);
    m.from = Address::new(None, from);
    m.subject = subject.into();
    m.date_ms = date_ms;
    MailItem::new(m)
}

pub trait Fx: Sized {
    fn h(self, n: &str, v: &str) -> Self;
    fn dkim(self, d: &str) -> Self;
    fn body(self, b: &str) -> Self;
    fn attach(self, a: &str) -> Self;
    fn label(self, l: Label) -> Self;
    fn read(self) -> Self;
}
impl Fx for MailItem {
    fn h(self, n: &str, v: &str) -> Self {
        self.with_header(n, v)
    }
    fn dkim(mut self, d: &str) -> Self {
        self.auth = AuthResults::dkim_pass(d);
        self
    }
    fn body(mut self, b: &str) -> Self {
        self.body_text = b.into();
        self
    }
    fn attach(mut self, a: &str) -> Self {
        self.attachment_names.push(a.into());
        self
    }
    fn label(mut self, l: Label) -> Self {
        self.message.labels.insert(l);
        self
    }
    fn read(mut self) -> Self {
        self.message.labels.remove(&Label::Unread);
        self
    }
}

/// Typical fixtures by class.
pub fn critical(account: &str, thread: &str, date: i64) -> MailItem {
    msg(account, thread, &format!("{thread}-m"), "no-reply@accounts.google.com", "Security alert: new sign-in", date).dkim("accounts.google.com")
}
pub fn important(account: &str, thread: &str, date: i64) -> MailItem {
    msg(account, thread, &format!("{thread}-m"), "notifications@github.com", "Review requested", date).h("X-GitHub-Reason", "review_requested").dkim("github.com")
}
pub fn notification(account: &str, thread: &str, date: i64) -> MailItem {
    msg(account, thread, &format!("{thread}-m"), "notifications@github.com", "Run failed: CI", date).h("X-GitHub-Reason", "ci_activity").dkim("github.com")
}
pub fn marketing(account: &str, thread: &str, date: i64) -> MailItem {
    msg(account, thread, &format!("{thread}-m"), &format!("news@{thread}.shop.example"), "Big sale", date)
        .h("List-Unsubscribe", "<mailto:u@shop.example>")
        .h("Precedence", "bulk")
}

/// Deliver to the mock provider, then ingest (sync's order).
pub fn deliver(t: &mut Triage, g: &mut Gmail, it: MailItem, now: i64) -> IngestOutcome {
    g.deliver(&it.message);
    t.ingest(it, now)
}

/// Drain the queue until idle, advancing a fake clock past backoffs.
pub fn drain(t: &mut Triage, g: &mut Gmail, mut now: i64) -> i64 {
    for _ in 0..100_000 {
        if t.queue.is_idle() {
            break;
        }
        if let Some(due) = t.queue.next_due_ms() {
            now = now.max(due);
        }
        let r = t.sync_queue(now, g, 50);
        if r.offline {
            break;
        }
    }
    now
}

pub fn key(account: &str, thread: &str) -> ThreadKey {
    ThreadKey::new(account, thread)
}

/// 2 critical, 7 important and 41 other unread threads (REQ-TRI-28, REQ-TRI-29).
pub fn counts_fixture() -> (Triage, Gmail) {
    let mut t = triage();
    let mut g = Gmail::default();
    for i in 0..2 {
        deliver(&mut t, &mut g, critical(DEVERGE, &format!("c{i}"), NOW - i * MIN), NOW);
    }
    for i in 0..7 {
        deliver(&mut t, &mut g, important(PERSONAL, &format!("i{i}"), NOW - i * MIN), NOW);
    }
    for i in 0..41 {
        let it = if i % 2 == 0 { notification(CLIENT, &format!("o{i}"), NOW - i * MIN) } else { marketing(DEVERGE, &format!("o{i}"), NOW - i * MIN) };
        deliver(&mut t, &mut g, it, NOW);
    }
    (t, g)
}
