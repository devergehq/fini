//! A small local mailbox used until fini-triage's view models land, and by
//! the tests. Everything is built from fini-core types.

use super::mailbox::{AccountEntry, Health, Mailbox};
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::label::Label;
use fini_core::mail::{Address, Message, Thread};

pub struct Builder {
    mb: Mailbox,
    next: i64,
}

impl Default for Builder {
    fn default() -> Self {
        let mut mb = Mailbox::default();
        mb.online = true;
        Builder { mb, next: 1_000 }
    }
}

impl Builder {
    pub fn account(mut self, id: &str, short: &str, email: &str) -> Self {
        let color = self.mb.registry.add(AccountId::new(id), ProviderKind::Gmail, email, short).colour.number() as usize - 1;
        let mut account = Account::new(AccountId::new(id), email, ProviderKind::Gmail, Ownership::Mine);
        account.display_name = short.to_string();
        self.mb.accounts.push(AccountEntry {
            account,
            short_label: short.to_string(),
            color,
            health: Health::Ok,
            last_sync: Some("09:14".into()),
            labels: vec!["Receipts".into(), "Travel".into()],
            trash: 4,
            spam: 2,
        });
        self
    }

    pub fn health(mut self, account: &str, health: Health) -> Self {
        if let Some(a) = self.mb.accounts.iter_mut().find(|a| a.account.id.as_str() == account) {
            a.health = health;
        }
        self
    }

    /// Add a one-message thread. `extra` labels are added to `INBOX`, `UNREAD`
    /// and the class label.
    pub fn thread(mut self, account: &str, id: &str, sender: &str, subject: &str, class: MailClass, extra: &[Label]) -> Self {
        self.next += 1;
        let mid = MessageId::new(format!("{id}-m1"));
        let mut labels: std::collections::BTreeSet<Label> = [Label::Inbox, Label::Unread, Label::Class(class)].into_iter().collect();
        for l in extra {
            labels.insert(l.clone());
        }
        let msg = Message {
            id: mid.clone(),
            thread_id: ThreadId::new(id),
            account_id: AccountId::new(account),
            rfc822_id: Some(format!("<{id}@fixture.example>")),
            from: Address::new(Some(sender), &format!("{}@example.com", sender.to_lowercase().replace(' ', "."))),
            reply_to: vec![],
            to: vec![Address::new(None, "me@example.com")],
            cc: vec![],
            subject: subject.to_string(),
            snippet: format!("{subject} — preview text"),
            date_ms: self.next,
            labels,
            history_id: None,
        };
        self.mb.threads.push(Thread {
            id: ThreadId::new(id),
            account_id: AccountId::new(account),
            subject: subject.to_string(),
            messages: vec![mid.clone()],
            class_override: None,
            last_date_ms: self.next,
        });
        self.mb.messages.insert(mid, msg);
        self
    }

    /// Set the latest message's preview line.
    pub fn snippet(mut self, thread: &str, text: &str) -> Self {
        if let Some(m) = self.mb.messages.values_mut().find(|m| m.thread_id.as_str() == thread) {
            m.snippet = text.to_string();
        }
        self
    }

    /// Set the thread's date (Unix ms) on its message and the thread.
    pub fn at(mut self, thread: &str, ms: i64) -> Self {
        if let Some(m) = self.mb.messages.values_mut().find(|m| m.thread_id.as_str() == thread) {
            m.date_ms = ms;
        }
        if let Some(t) = self.mb.threads.iter_mut().find(|t| t.id.as_str() == thread) {
            t.last_date_ms = ms;
        }
        self
    }

    /// Set the sender's address.
    pub fn from_addr(mut self, thread: &str, addr: &str) -> Self {
        if let Some(m) = self.mb.messages.values_mut().find(|m| m.thread_id.as_str() == thread) {
            let name = m.from.name.clone();
            m.from = Address::new(name.as_deref(), addr);
        }
        self
    }

    /// Remove labels from the latest message of a thread (e.g. make it read or done).
    pub fn without(mut self, thread: &str, labels: &[Label]) -> Self {
        for m in self.mb.messages.values_mut().filter(|m| m.thread_id.as_str() == thread) {
            for l in labels {
                m.labels.remove(l);
            }
        }
        self
    }

    /// An earlier, read message in a thread (oldest first as called), so the
    /// reader has collapsed cards above the newest.
    pub fn earlier(mut self, thread: &str, n: usize, sender: &str, addr: &str, snippet: &str, ms: i64) -> Self {
        let Some(latest) = self.mb.messages.values().find(|m| m.thread_id.as_str() == thread).cloned() else { return self };
        let mid = MessageId::new(format!("{thread}-r{n}"));
        let mut labels = latest.labels.clone();
        labels.remove(&Label::Unread);
        let msg = Message {
            id: mid.clone(),
            rfc822_id: Some(format!("<{thread}-r{n}@fixture.example>")),
            from: Address::new(Some(sender), addr),
            snippet: snippet.to_string(),
            date_ms: ms,
            labels,
            ..latest
        };
        if let Some(t) = self.mb.threads.iter_mut().find(|t| t.id.as_str() == thread) {
            let at = t.messages.len() - 1;
            t.messages.insert(at, mid.clone());
        }
        self.mb.messages.insert(mid, msg);
        self
    }

    pub fn attachments(mut self, thread: &str, n: u8) -> Self {
        let mid = MessageId::new(format!("{thread}-m1"));
        self.mb.attachments.insert(mid, n);
        self
    }

    /// The thread's first message carries a calendar invite (REQ-ATT-40).
    pub fn invite(mut self, thread: &str) -> Self {
        self.mb.invites.insert(MessageId::new(format!("{thread}-m1")));
        self
    }

    pub fn recipients(mut self, thread: &str, n: usize) -> Self {
        if let Some(m) = self.mb.messages.get_mut(&MessageId::new(format!("{thread}-m1"))) {
            m.to = (0..n).map(|i| Address::new(None, &format!("r{i}@example.com"))).collect();
        }
        self
    }

    pub fn saved_search(mut self, name: &str) -> Self {
        self.mb.saved_searches.push(name.to_string());
        self
    }

    pub fn mcp(mut self, on: bool) -> Self {
        self.mb.mcp_enabled = on;
        self
    }

    pub fn build(mut self) -> Mailbox {
        self.mb.reindex();
        self.mb
    }
}

/// Bulk threads for performance tests (REQ-KEY-06).
pub fn many(n: usize) -> Mailbox {
    let mut b = Builder::default().account("dev", "DEV", "patrick@deverge.example");
    for i in 0..n {
        b = b.thread("dev", &format!("t{i:04}"), "Sender", &format!("Thread {i}"), MailClass::Important, &[]);
    }
    b.build()
}

/// A demo mailbox for tests and examples. The app never opens with it: a real
/// launch starts empty and fills from sync (see `main.rs`).
pub fn demo() -> Mailbox {
    Builder::default()
        .account("me", "ME", "patrick@personal.example")
        .account("dev", "DEV", "patrick@deverge.example")
        .account("acme", "ACME", "patrick@acme.example")
        .thread("dev", "t-docusign", "DocuSign", "Contract to sign", MailClass::Critical, &[])
        .thread("me", "t-google", "Google", "New sign-in, Windows", MailClass::Critical, &[])
        .thread("dev", "t-github", "GitHub", "Review requested #812", MailClass::Important, &[])
        .thread("dev", "t-vercel", "Vercel", "Production deploy failed", MailClass::Important, &[])
        .thread("me", "t-anna", "Anna Lee", "Dinner on Friday?", MailClass::Important, &[])
        .thread("acme", "t-acme", "Acme Legal", "Q3 statement of work", MailClass::Important, &[])
        .thread("dev", "t-linear", "Linear", "Weekly digest", MailClass::Notification, &[])
        .thread("me", "t-shop", "Shop", "Winter sale", MailClass::Marketing, &[])
        .saved_search("Invoices this month")
        .attachments("t-docusign", 2)
        .build()
}

#[cfg(test)]
mod launch_tests {
    /// A real launch starts with an empty mailbox; the demo is for tests and design
    /// captures only. v0.1.0 and v0.1.1 shipped with three fake accounts and eight fake
    /// threads in the inbox, because `main.rs` still opened with `demo()`.
    #[test]
    fn win_a_real_launch_never_opens_with_demo_mail() {
        // Every launch, the design capture's included, starts in launch.rs
        // from an empty mailbox; mail arrives only through a provider.
        let main = include_str!("../main.rs");
        let launch = include_str!("../launch.rs");
        let real_launch = &main[main.find("MailSource::Google").expect("the real-launch path")..];
        assert!(!main.contains("fixture::") && !launch.contains("fixture::"), "a launch opens with the demo mailbox");
        assert!(launch.contains("Mailbox::empty()"));
        assert!(real_launch.contains("open_add_account"), "no accounts must open the onboarding picker");
    }

    /// Found by driving the real app: an empty launch said "You're offline".
    #[test]
    fn win_an_empty_launch_is_not_offline() {
        let mb = crate::state::mailbox::Mailbox::empty();
        assert!(mb.online);
        assert!(mb.accounts.is_empty() && mb.threads.is_empty());
    }
}
