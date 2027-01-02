//! Triage actions and their label effects (03, "Commands and their Gmail
//! effect"). Every action is planned into per-message [`LabelDelta`]s that
//! hold only the changes that actually happen, so the inverse restores the
//! exact prior state (the undo model: "local action stack replaying inverse
//! label changes").

use crate::class::MailClass;
use crate::ids::MessageId;
use crate::label::Label;
use crate::mail::Message;
use std::collections::BTreeSet;

/// A triage command (03). Snooze's due time is stored by fini-store, not
/// carried in labels.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TriageAction {
    /// Remove `INBOX` (Gmail archive). The `E` key (decisions D1).
    Done,
    /// `E` under Settings › Done does › "Add the Fini/Done label, keep in
    /// Inbox" (REQ-SET-09): add [`DONE_LABEL`], leave `INBOX` in place.
    DoneLabel,
    /// Add `INBOX`, remove `TRASH` and `SPAM` (Move to Inbox). What is in Trash
    /// or Spam stays there, unless the whole conversation is (D248).
    MoveToInbox,
    /// Move to Inbox in the Trash or the Spam view: of the messages with this
    /// label, those the view is about.
    MoveToInboxFrom(Label),
    /// Toggle `STARRED` on the latest message.
    ToggleStar,
    /// Remove `UNREAD` from every message.
    MarkRead,
    /// Add `UNREAD` to the latest message that is not a draft, if there is one.
    MarkUnread,
    /// Add `Fini/Snoozed`, remove `INBOX`.
    Snooze { until_ms: i64 },
    /// Remove `Fini/Snoozed`, add `INBOX` (due, or user un-snooze). What is in
    /// Trash or Spam stays there (D248).
    Unsnooze,
    /// Add `Fini/Muted`, remove `INBOX`.
    Mute,
    /// Replace `Fini/<class>` on every message.
    Reclassify(MailClass),
    /// Remove `Fini/Screener`.
    ScreenIn,
    /// Remove `Fini/Screener` and `INBOX`, add `Fini/Screened Out`.
    ScreenOut,
    /// Add `TRASH`, remove `INBOX` (Move to Trash, Delete; Gmail
    /// `messages.trash`).
    Trash,
    /// Add `SPAM`, remove `INBOX` (Report spam).
    Spam,
    /// Add one of the account's own labels, by name, to every message (Label…).
    AddLabel(String),
    /// Take that label off every message.
    RemoveLabel(String),
    /// Add that label and remove `INBOX`, in one change (Move to…).
    Move(String),
}

/// The label [`TriageAction::DoneLabel`] adds.
pub const DONE_LABEL: &str = "Fini/Done";

impl TriageAction {
    /// Name used in the undo toast ("Done · U to undo").
    pub fn toast_name(&self) -> String {
        match self {
            TriageAction::Done | TriageAction::DoneLabel => "Done".into(),
            TriageAction::MoveToInbox | TriageAction::MoveToInboxFrom(_) => "Moved to Inbox".into(),
            TriageAction::ToggleStar => "Star".into(),
            TriageAction::MarkRead => "Marked read".into(),
            TriageAction::MarkUnread => "Marked unread".into(),
            TriageAction::Snooze { .. } => "Snoozed".into(),
            TriageAction::Unsnooze => "Unsnoozed".into(),
            TriageAction::Mute => "Muted".into(),
            TriageAction::Reclassify(c) => format!("Reclassified as {}", c.short_name()),
            TriageAction::ScreenIn => "Screened in".into(),
            TriageAction::ScreenOut => "Screened out".into(),
            TriageAction::Trash => "Moved to Trash".into(),
            TriageAction::Spam => "Reported spam".into(),
            TriageAction::AddLabel(l) => format!("Labelled {l}"),
            TriageAction::RemoveLabel(l) => format!("Label removed: {l}"),
            TriageAction::Move(l) => format!("Moved to {l}"),
        }
    }

    /// Plan this action on one thread's messages (oldest first). Returns
    /// only effective deltas; an empty result means nothing changes.
    pub fn plan(&self, messages: &[Message]) -> Vec<LabelDelta> {
        // What is added goes on the messages that count, what is taken away comes
        // off all of them (D249).
        let counts = crate::mail::Counts::of(messages, None);
        let on = |m: &Message, add: &[Label]| if counts.has(m) { add.to_vec() } else { vec![] };
        // The newest that is not a draft, else the newest of all (D241).
        let draft = |m: &Message| m.labels.contains(&Label::Draft) && !m.is_sent();
        let latest = messages.iter().filter(|m| counts.has(m)).max_by_key(|m| (!draft(m), m.date_ms));
        let mut out = Vec::new();
        let mut each = |m: &Message, add: &[Label], remove: &[Label]| {
            let d = LabelDelta::effective(m, add, remove);
            if !d.is_empty() {
                out.push(d);
            }
        };
        match self {
            TriageAction::Done => messages.iter().for_each(|m| each(m, &[], &[Label::Inbox])),
            TriageAction::DoneLabel => messages.iter().for_each(|m| each(m, &on(m, &[Label::User(DONE_LABEL.into())]), &[])),
            TriageAction::MoveToInbox => {
                let mail = crate::mail::that_count(messages.iter().collect(), |m| m.is_away());
                mail.into_iter().for_each(|m| each(m, &[Label::Inbox], &[Label::Trash, Label::Spam]));
            }
            TriageAction::MoveToInboxFrom(l) => {
                messages.iter().filter(|m| m.labels.contains(l)).for_each(|m| each(m, &[Label::Inbox], &[Label::Trash, Label::Spam]));
            }
            TriageAction::ToggleStar => {
                let any_starred = messages.iter().any(Message::is_starred);
                if any_starred {
                    messages.iter().for_each(|m| each(m, &[], &[Label::Starred]));
                } else if let Some(m) = latest {
                    each(m, &[Label::Starred], &[]);
                }
            }
            TriageAction::MarkRead => messages.iter().for_each(|m| each(m, &[], &[Label::Unread])),
            TriageAction::MarkUnread => {
                if let Some(m) = latest {
                    each(m, &[Label::Unread], &[]);
                }
            }
            TriageAction::Snooze { .. } => messages.iter().for_each(|m| each(m, &on(m, &[Label::Snoozed]), &[Label::Inbox])),
            TriageAction::Unsnooze => messages.iter().for_each(|m| each(m, if m.is_away() { &[] } else { &[Label::Inbox] }, &[Label::Snoozed])),
            TriageAction::Mute => messages.iter().for_each(|m| each(m, &on(m, &[Label::Muted]), &[Label::Inbox])),
            TriageAction::Reclassify(c) => {
                let others: Vec<Label> = MailClass::ALL.into_iter().filter(|o| o != c).map(Label::Class).collect();
                messages.iter().for_each(|m| each(m, &on(m, &[Label::Class(*c)]), &others));
            }
            TriageAction::ScreenIn => messages.iter().for_each(|m| each(m, &[], &[Label::Screener])),
            TriageAction::ScreenOut => {
                messages.iter().for_each(|m| each(m, &on(m, &[Label::ScreenedOut]), &[Label::Screener, Label::Inbox]))
            }
            TriageAction::Trash => messages.iter().for_each(|m| each(m, &on(m, &[Label::Trash]), &[Label::Inbox])),
            TriageAction::Spam => messages.iter().for_each(|m| each(m, &on(m, &[Label::Spam]), &[Label::Inbox])),
            TriageAction::AddLabel(l) => messages.iter().for_each(|m| each(m, &on(m, &[Label::parse(l)]), &[])),
            TriageAction::RemoveLabel(l) => messages.iter().for_each(|m| each(m, &[], &[Label::parse(l)])),
            TriageAction::Move(l) => messages.iter().for_each(|m| each(m, &on(m, &[Label::parse(l)]), &[Label::Inbox])),
        }
        out
    }
}

/// A label change on one message.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LabelDelta {
    pub message: MessageId,
    pub add: BTreeSet<Label>,
    pub remove: BTreeSet<Label>,
}

impl LabelDelta {
    /// Only the parts of (`add`, `remove`) that change `m`'s labels.
    pub fn effective(m: &Message, add: &[Label], remove: &[Label]) -> Self {
        LabelDelta {
            message: m.id.clone(),
            add: add.iter().filter(|l| !m.labels.contains(l)).cloned().collect(),
            remove: remove.iter().filter(|l| m.labels.contains(l)).cloned().collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }

    /// The delta that undoes this one.
    pub fn inverse(&self) -> Self {
        LabelDelta { message: self.message.clone(), add: self.remove.clone(), remove: self.add.clone() }
    }

    /// Apply to a label set.
    pub fn apply(&self, labels: &mut BTreeSet<Label>) {
        for l in &self.remove {
            labels.remove(l);
        }
        for l in &self.add {
            labels.insert(l.clone());
        }
    }

    /// Drop Fini's state labels (for Local-only accounts, 03 REQ-TRI-47,
    /// which keep that state in the local store instead).
    pub fn provider_part(&self, local_only: bool) -> Self {
        if !local_only {
            return self.clone();
        }
        LabelDelta {
            message: self.message.clone(),
            add: self.add.iter().filter(|l| !l.is_fini_state()).cloned().collect(),
            remove: self.remove.iter().filter(|l| !l.is_fini_state()).cloned().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread() -> Vec<Message> {
        let mut a = Message::fixture("a", "t", "acct");
        a.date_ms = 1;
        a.labels.insert(Label::Class(MailClass::Important));
        let mut b = Message::fixture("b", "t", "acct");
        b.date_ms = 2;
        b.labels.insert(Label::Class(MailClass::Important));
        // One message of the two has each label already.
        a.labels.insert(Label::User("Receipts".into()));
        b.labels.insert(Label::User("Clients/Acme".into()));
        vec![a, b]
    }

    fn apply_all(msgs: &mut [Message], ds: &[LabelDelta]) {
        for d in ds {
            let m = msgs.iter_mut().find(|m| m.id == d.message).unwrap();
            d.apply(&mut m.labels);
        }
    }

    #[test]
    fn every_action_inverts_exactly() {
        let actions = [
            TriageAction::Done,
            TriageAction::ToggleStar,
            TriageAction::MarkRead,
            TriageAction::MarkUnread,
            TriageAction::Snooze { until_ms: 99 },
            TriageAction::Mute,
            TriageAction::Reclassify(MailClass::Critical),
            TriageAction::ScreenOut,
            TriageAction::Trash,
            TriageAction::Spam,
            TriageAction::AddLabel("Receipts".into()),
            TriageAction::RemoveLabel("Clients/Acme".into()),
            TriageAction::Move("Receipts".into()),
        ];
        for act in actions {
            let original = thread();
            let mut msgs = original.clone();
            let plan = act.plan(&msgs);
            apply_all(&mut msgs, &plan);
            let inv: Vec<_> = plan.iter().map(LabelDelta::inverse).collect();
            apply_all(&mut msgs, &inv);
            assert_eq!(msgs, original, "{act:?} did not invert");
        }
    }

    #[test]
    fn done_removes_inbox_and_star_hits_latest() {
        let msgs = thread();
        let plan = TriageAction::Done.plan(&msgs);
        assert_eq!(plan.len(), 2);
        assert!(plan.iter().all(|d| d.remove.contains(&Label::Inbox)));
        let star = TriageAction::ToggleStar.plan(&msgs);
        assert_eq!(star.len(), 1);
        assert_eq!(star[0].message, MessageId::new("b"));
    }

    /// D241: a newer draft is not what Star and Mark unread mean; with nothing
    /// but a draft, it is. Undo gives back exactly what was changed.
    #[test]
    fn star_and_unread_hit_the_newest_that_is_not_a_draft() {
        let undone = |act: &TriageAction, before: &[Message]| {
            let (mut msgs, plan) = (before.to_vec(), act.plan(before));
            apply_all(&mut msgs, &plan);
            let changed: Vec<String> = msgs.iter().zip(before).filter(|(a, b)| a != b).map(|(m, _)| m.id.to_string()).collect();
            apply_all(&mut msgs, &plan.iter().map(LabelDelta::inverse).collect::<Vec<_>>());
            assert_eq!(msgs, before, "{act:?}: undone");
            changed
        };
        let mut mail = thread();
        mail.iter_mut().for_each(|m| m.labels.retain(|l| *l != Label::Unread));
        let newest = mail.iter().map(|m| m.date_ms).max().unwrap();
        let mut draft = mail[0].clone();
        (draft.id, draft.date_ms, draft.labels) = (MessageId::new("draft"), newest + 1, [Label::Draft].into());
        for act in [TriageAction::ToggleStar, TriageAction::MarkUnread] {
            let with_draft: Vec<Message> = mail.iter().cloned().chain([draft.clone()]).collect();
            assert_eq!(undone(&act, &with_draft), ["b"], "{act:?}");
            assert_eq!(undone(&act, std::slice::from_ref(&draft)), ["draft"], "{act:?}: nothing else there");
            // Sent, and Gmail's DRAFT is still on it: it is mail.
            let mut sent = draft.clone();
            sent.labels.insert(Label::Sent);
            assert_eq!(undone(&act, &[mail[0].clone(), sent]), ["draft"], "{act:?}: sent");
        }
        // A star on any message, a draft too, is taken off all.
        let mut starred = draft.clone();
        starred.labels.insert(Label::Starred);
        let mut first = mail[0].clone();
        first.labels.insert(Label::Starred);
        assert_eq!(undone(&TriageAction::ToggleStar, &[first, starred]).len(), 2);
    }

    /// D248: what is in Trash or Spam comes back when all of it is there, or in
    /// the view of it. Each is undone exactly.
    #[test]
    fn what_goes_back_to_the_inbox_from_trash_and_spam() {
        use Label::{Inbox, Snoozed, Spam, Trash};
        let run = |act: &TriageAction, was: &[&[Label]]| -> Vec<Vec<Label>> {
            let before: Vec<Message> = was.iter().enumerate().map(|(i, l)| {
                let mut m = thread()[0].clone();
                (m.id, m.labels) = (MessageId::new(i.to_string()), l.iter().cloned().collect());
                m
            }).collect();
            let (mut msgs, plan) = (before.clone(), act.plan(&before));
            apply_all(&mut msgs, &plan);
            let now = msgs.iter().map(|m| m.labels.iter().cloned().collect()).collect();
            apply_all(&mut msgs, &plan.iter().map(LabelDelta::inverse).collect::<Vec<_>>());
            assert_eq!(msgs, before, "{act:?} on {was:?}: undone");
            now
        };
        let to = TriageAction::MoveToInbox;
        assert_eq!(run(&to, &[&[], &[Trash], &[Spam]]), [vec![Inbox], vec![Trash], vec![Spam]], "the others stay there");
        assert_eq!(run(&to, &[&[Trash], &[Spam], &[Trash, Spam]]), [[Inbox], [Inbox], [Inbox]], "all of it is there");
        let from = TriageAction::MoveToInboxFrom;
        assert_eq!(run(&from(Trash), &[&[], &[Trash], &[Spam]]), [vec![], vec![Inbox], vec![Spam]], "in the Trash view");
        assert_eq!(run(&from(Spam), &[&[], &[Trash], &[Spam]]), [vec![], vec![Trash], vec![Inbox]], "in the Spam view");
        let wake = TriageAction::Unsnooze;
        assert_eq!(run(&wake, &[&[Snoozed], &[Snoozed, Trash], &[Spam]]), [vec![Inbox], vec![Trash], vec![Spam]]);
        assert_eq!(run(&wake, &[&[Snoozed, Trash], &[Snoozed, Spam]]), [[Trash], [Spam]], "deleted mail stays deleted");
    }

    /// D249: what is added goes on what counts, what is taken away comes off all.
    #[test]
    fn a_deleted_message_gets_no_label_and_loses_what_is_taken_away() {
        let mut msgs = vec![thread()[0].clone(), thread()[0].clone()];
        msgs[0].id = "here".into();
        msgs[1].id = "away".into();
        msgs[1].labels.insert(Label::Trash);
        let snooze = TriageAction::Snooze { until_ms: 1 };
        let class = TriageAction::Reclassify(MailClass::Critical);
        for act in [snooze, TriageAction::Mute, TriageAction::DoneLabel, TriageAction::Trash, TriageAction::Spam, TriageAction::ScreenOut, class] {
            let plan = act.plan(&msgs);
            let of = |id: &str| plan.iter().find(|d| d.message == MessageId::new(id));
            assert!(of("here").is_some_and(|d| !d.add.is_empty()), "{act:?}");
            assert!(of("away").is_none_or(|d| d.add.is_empty()), "{act:?}");
            assert_eq!(of("here").unwrap().remove, of("away").map(|d| d.remove.clone()).unwrap_or_default(), "{act:?}");
        }
    }

    #[test]
    fn local_only_drops_fini_labels_from_provider_part() {
        let msgs = thread();
        let plan = TriageAction::Mute.plan(&msgs);
        let p = plan[0].provider_part(true);
        assert!(p.add.is_empty());
        assert!(p.remove.contains(&Label::Inbox));
    }
}
