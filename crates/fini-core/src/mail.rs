//! Messages, threads and addresses.

use crate::ids::{AccountId, MessageId, ThreadId};
use crate::label::Label;
use std::collections::BTreeSet;

/// A mailbox address with an optional display name.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

impl Address {
    pub fn new(name: Option<&str>, email: &str) -> Self {
        Address { name: name.map(str::to_owned), email: email.to_owned() }
    }

    pub fn domain(&self) -> &str {
        crate::account::domain_of(&self.email)
    }
}

/// A message's synced metadata. Bodies live in the encrypted blob cache
/// (fini-store), not here.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Message {
    pub id: MessageId,
    pub thread_id: ThreadId,
    pub account_id: AccountId,
    /// RFC 5322 `Message-ID`.
    pub rfc822_id: Option<String>,
    pub from: Address,
    pub reply_to: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub subject: String,
    pub snippet: String,
    /// Internal date, milliseconds since the Unix epoch.
    pub date_ms: i64,
    pub labels: BTreeSet<Label>,
    /// Provider history id at last sync (Gmail `historyId`).
    pub history_id: Option<u64>,
}

impl Message {
    pub fn is_unread(&self) -> bool {
        self.labels.contains(&Label::Unread)
    }
    pub fn in_inbox(&self) -> bool {
        self.labels.contains(&Label::Inbox)
    }
    /// The account sent it: its provider says so, not the From line, which
    /// anyone can write. What was decided about a sender is not for it (D243).
    pub fn is_sent(&self) -> bool {
        self.labels.contains(&Label::Sent)
    }
    /// It is in Trash or Spam.
    pub fn is_away(&self) -> bool {
        self.labels.contains(&Label::Trash) || self.labels.contains(&Label::Spam)
    }
    pub fn is_starred(&self) -> bool {
        self.labels.contains(&Label::Starred)
    }

    /// A minimal inbox message for tests in this and other crates.
    pub fn fixture(id: &str, thread: &str, account: &str) -> Self {
        Message {
            id: id.into(),
            thread_id: thread.into(),
            account_id: account.into(),
            rfc822_id: Some(format!("<{id}@fixture.example>")),
            from: Address::new(Some("Sender"), "sender@example.com"),
            reply_to: vec![],
            to: vec![Address::new(None, "me@example.com")],
            cc: vec![],
            subject: format!("Subject {id}"),
            snippet: String::new(),
            date_ms: 0,
            labels: [Label::Inbox, Label::Unread].into_iter().collect(),
            history_id: None,
        }
    }
}

/// The messages of a conversation that count: those not in Trash or Spam
/// (`away`), or all of them if all are there (decisions.md D248).
pub fn that_count<T>(mut mail: Vec<T>, away: impl Fn(&T) -> bool) -> Vec<T> {
    if !mail.iter().all(&away) {
        mail.retain(|m| !away(m));
    }
    mail
}

/// Which messages of a conversation count (decisions.md D249): as
/// [`that_count`]. In the view of Trash or Spam (`there`) those with its label.
pub struct Counts {
    all_away: bool,
    there: Option<Label>,
}

impl Counts {
    pub fn of<'a>(mail: impl IntoIterator<Item = &'a Message>, there: Option<Label>) -> Counts {
        let (mut all_away, mut any_there) = (true, false);
        for m in mail {
            all_away &= m.is_away();
            any_there |= there.as_ref().is_some_and(|l| m.labels.contains(l));
        }
        Counts { all_away, there: there.filter(|_| any_there) }
    }

    pub fn has(&self, m: &Message) -> bool {
        self.there.as_ref().map_or(self.all_away || !m.is_away(), |l| m.labels.contains(l))
    }
}

/// The message of a conversation, its drafts left out, whose sender a command
/// about a sender means (decisions.md D243): the newest the account did not
/// send, one from an address of the user (`own`) only if there is no other.
/// `None` when the user wrote all of it.
pub fn sender_mail<'a>(mail: impl IntoIterator<Item = &'a Message>, own: impl Fn(&str) -> bool) -> Option<&'a Message> {
    mail.into_iter().filter(|m| !m.is_sent()).max_by_key(|m| (!own(m.from.email.trim()), m.date_ms))
}

/// A thread: the unit every view lists (03).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Thread {
    pub id: ThreadId,
    pub account_id: AccountId,
    pub subject: String,
    /// Message ids, oldest first.
    pub messages: Vec<MessageId>,
    /// Stage-1 thread-level override set with Reclassify… (03).
    pub class_override: Option<crate::class::MailClass>,
    /// Latest message date, ms since epoch.
    pub last_date_ms: i64,
}
