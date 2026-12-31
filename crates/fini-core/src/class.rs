//! The four mail classes (01, 03) and the thread placement rule
//! (03 REQ-TRI-43).

use crate::label::Label;
use crate::mail::Message;

/// A message's class. Ordered so that `Critical` is the highest:
/// `Critical > Important > Notification > Marketing`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MailClass {
    Critical,
    Important,
    Notification,
    Marketing,
}

impl MailClass {
    pub const ALL: [MailClass; 4] = [MailClass::Critical, MailClass::Important, MailClass::Notification, MailClass::Marketing];

    /// 1 = Critical … 4 = Marketing (01's numbering).
    pub fn number(self) -> u8 {
        match self {
            MailClass::Critical => 1,
            MailClass::Important => 2,
            MailClass::Notification => 3,
            MailClass::Marketing => 4,
        }
    }

    pub fn from_number(n: u8) -> Option<Self> {
        MailClass::ALL.into_iter().find(|c| c.number() == n)
    }

    /// Short display name (03's table).
    pub fn short_name(self) -> &'static str {
        match self {
            MailClass::Critical => "Critical",
            MailClass::Important => "Important",
            MailClass::Notification => "Notifications",
            MailClass::Marketing => "Marketing",
        }
    }

    /// The Gmail label (`Fini/Critical`, …; REQ-TRI-14), nested under `Fini`.
    pub fn label_name(self) -> &'static str {
        match self {
            MailClass::Critical => "Fini/Critical",
            MailClass::Important => "Fini/Important",
            MailClass::Notification => "Fini/Notification",
            MailClass::Marketing => "Fini/Marketing",
        }
    }

    /// The label name up to 0.1.5 (`fini/class/critical`), still read until
    /// the account's labels are renamed.
    pub fn legacy_label_name(self) -> &'static str {
        match self {
            MailClass::Critical => "fini/class/critical",
            MailClass::Important => "fini/class/important",
            MailClass::Notification => "fini/class/notification",
            MailClass::Marketing => "fini/class/marketing",
        }
    }

    /// The class a label name stands for, under the current or the legacy name.
    pub fn from_label_name(name: &str) -> Option<Self> {
        MailClass::ALL.into_iter().find(|c| c.label_name() == name || c.legacy_label_name() == name)
    }

    /// `ai/class/*` suffix used by agents (08).
    pub fn ai_suffix(self) -> &'static str {
        match self {
            MailClass::Critical => "critical",
            MailClass::Important => "important",
            MailClass::Notification => "notification",
            MailClass::Marketing => "marketing",
        }
    }

    pub fn is_higher_than(self, other: MailClass) -> bool {
        self.number() < other.number()
    }
}

impl PartialOrd for MailClass {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for MailClass {
    /// Higher class compares greater: `Critical > Marketing`.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.number().cmp(&self.number())
    }
}

/// The class a message carries, from its `Fini/<class>` label.
pub fn class_of(labels: &std::collections::BTreeSet<Label>) -> Option<MailClass> {
    labels.iter().find_map(|l| match l {
        Label::Class(c) => Some(*c),
        _ => None,
    })
}

/// Where a thread shows (03 REQ-TRI-43): a thread override wins; otherwise
/// the highest class held by any message that still carries `INBOX`, of those
/// that count (decisions.md D249).
/// Returns `None` when no such message carries `INBOX` (the thread is done).
///
/// A message without a class counts as Notifications, unless Fini tried to sort
/// it and could not (`unsorted`): that one counts as Important, so that it is
/// seen (D220).
pub fn thread_view_class<'a>(
    override_class: Option<MailClass>,
    messages: impl IntoIterator<Item = &'a Message>,
    unsorted: impl Fn(&Message) -> bool,
) -> Option<MailClass> {
    // Each label once: this runs for every conversation. [in Trash or Spam, not there]
    let mut best: [Option<MailClass>; 2] = [None; 2];
    let mut any_here = false;
    for m in messages {
        let (mut inbox, mut here, mut class) = (false, true, None);
        for l in &m.labels {
            match l {
                Label::Inbox => inbox = true,
                Label::Trash | Label::Spam => here = false,
                Label::Class(c) => class = class.or(Some(*c)),
                _ => {}
            }
        }
        any_here |= here;
        if !inbox {
            continue;
        }
        let c = class.unwrap_or_else(|| if unsorted(m) { MailClass::Important } else { MailClass::Notification });
        let best = &mut best[usize::from(here)];
        *best = Some(best.map_or(c, |b| b.max(c)));
    }
    let best = best[usize::from(any_here)]?;
    Some(override_class.unwrap_or(best))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::Message;

    #[test]
    fn ordering_and_labels() {
        assert!(MailClass::Critical > MailClass::Important);
        assert!(MailClass::Notification > MailClass::Marketing);
        assert_eq!(MailClass::from_label_name("Fini/Critical"), Some(MailClass::Critical));
        assert_eq!(MailClass::from_label_name("fini/class/critical"), Some(MailClass::Critical));
        assert_eq!(MailClass::from_number(3), Some(MailClass::Notification));
    }

    #[test]
    fn thread_placed_by_highest_inbox_class() {
        let mut a = Message::fixture("a", "t", "acct");
        a.labels.insert(Label::Class(MailClass::Important));
        a.labels.remove(&Label::Inbox); // done earlier
        let mut b = Message::fixture("b", "t", "acct");
        b.labels.insert(Label::Class(MailClass::Notification));
        assert_eq!(thread_view_class(None, [&a, &b], |_| false), Some(MailClass::Notification));
        b.labels.remove(&Label::Class(MailClass::Notification));
        b.labels.insert(Label::Class(MailClass::Critical));
        assert_eq!(thread_view_class(None, [&a, &b], |_| false), Some(MailClass::Critical));
        assert_eq!(thread_view_class(Some(MailClass::Marketing), [&a, &b], |_| false), Some(MailClass::Marketing));
        // One in Trash or Spam counts only if all are there (D249).
        a.labels.insert(Label::Inbox);
        b.labels.insert(Label::Trash);
        assert_eq!(thread_view_class(None, [&a, &b], |_| false), Some(MailClass::Important));
        a.labels.insert(Label::Spam);
        assert_eq!(thread_view_class(None, [&a, &b], |_| false), Some(MailClass::Critical));
        a.labels.remove(&Label::Spam);
        a.labels.remove(&Label::Inbox);
        assert_eq!(thread_view_class(None, [&a, &b], |_| false), None);
        b.labels.remove(&Label::Inbox);
        assert_eq!(thread_view_class(None, [&a, &b], |_| false), None);
    }
}
