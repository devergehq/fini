//! What goes with a removed account (REQ-SEC-29): its drafts, and its
//! messages that were not sent. The dialogs say so first ([`Unsent::line`]).
//! A draft Gmail has stays in Gmail.

use super::composer::ComposerId;
use super::elsewhere::named;
use super::engine::{ComposeEngine, Done, Job, UNREACHED};
use super::outbox_write::SAVE_WAIT;
use super::store::{SendState, StoredSend};
use fini_core::ids::AccountId;
use fini_core::SendError;
use std::time::Instant;

/// An account's text that is only on this Mac.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unsent {
    /// Messages in the Outbox, or still in their undo time.
    pub messages: usize,
    /// Drafts Gmail does not have as they are here.
    pub drafts: usize,
}

impl Unsent {
    /// What the question before a removal says about it, if there is any.
    pub fn line(&self) -> Option<String> {
        let messages = match self.messages {
            0 => None,
            1 => Some("1 unsent message".to_string()),
            n => Some(format!("{n} unsent messages")),
        };
        let drafts = match self.drafts {
            0 => None,
            1 => Some("1 draft with text that is not in Gmail".to_string()),
            n => Some(format!("{n} drafts with text that is not in Gmail")),
        };
        let what: Vec<String> = messages.into_iter().chain(drafts).collect();
        (!what.is_empty()).then(|| format!("{} will be deleted too.", what.join(" and ")))
    }
}

/// What a removal took out of compose.
#[derive(Debug)]
pub struct Removed {
    pub unsent: Unsent,
    /// The files on this Mac no longer have it.
    pub written: bool,
}

impl ComposeEngine {
    /// Its send can still be stopped: the provider does not have it yet.
    fn stoppable(&self, s: &StoredSend, account: &AccountId) -> bool {
        let waits = || self.waits_for_write(&s.key) || self.jobs.iter().any(|j| matches!(j, Job::Send { key, .. } if *key == s.key));
        s.account == account.as_str() && (s.state != SendState::Sending || waits())
    }

    /// What removing `account` would delete for good.
    pub fn unsent_of(&self, account: &AccountId) -> Unsent {
        Unsent {
            messages: self.sends.iter().filter(|s| self.stoppable(s, account)).count(),
            drafts: self.unsaved().iter().filter(|id| self.composers[id].account == *account).count(),
        }
    }

    /// Remove an account with its drafts and unsent messages, here and in
    /// their files. A message already on its way is not stopped.
    pub fn remove_account(&mut self, account: &AccountId) -> Removed {
        let unsent = self.unsent_of(account);
        self.unregister(account);
        self.left.insert(account.clone());

        let gone: Vec<String> = self.sends.iter().filter(|s| self.stoppable(s, account)).map(|s| s.key.clone()).collect();
        let unsure = self.sends.iter().filter(|s| s.unsure_since_ms.is_some() && gone.contains(&s.key));
        self.notices.extend(unsure.map(|s| not_confirmed(&named(&s.snapshot.subject))));
        self.sends.retain(|s| !gone.contains(&s.key));
        for k in &gone {
            self.aside.remove(k);
        }
        self.held.retain(|_, c| c.account != *account);
        self.doomed.extend(self.sends.iter().filter(|s| s.account == account.as_str()).map(|s| s.key.clone()));

        let ids: Vec<ComposerId> = self.composers.values().filter(|c| c.account == *account).map(|c| c.id).collect();
        for id in &ids {
            self.composers.remove(id);
            self.kept.remove(id);
            self.newer.remove(id);
            self.closed.remove(id);
            self.open.remove(id);
            self.out.remove(id);
            self.kept_revs.remove(id);
            self.filled.remove(id);
        }
        self.originals_left(account);
        self.outbox_left(account);
        self.parked.retain(|_, id| !ids.contains(id));
        self.ended.extend(ids);
        self.discarded.retain(|_, c| c.account != *account);
        self.known_drafts.retain(|k| k.account != *account);
        self.losers.retain(|l| l.account != *account);
        // Its signatures went with it: no list read before brings them back.
        self.seeds.retain(|(a, _)| a != account);
        for (_, _, r) in &mut self.opened {
            if r.as_ref().is_ok_and(|f| f.account == *account) {
                *r = Err(NOT_OPENED.into());
            }
        }
        self.jobs.retain(|j| match j {
            // Its window waits for an answer, and gets one.
            Job::OpenDraft { .. } => true,
            // It does not land any more once the file is written below.
            Job::WriteKept(_) | Job::WriteSends { .. } => true,
            Job::ReadBack { entry, .. } => entry.account != account.as_str(),
            Job::SaveDraft { account: a, .. }
            | Job::DropDraft { account: a, .. }
            | Job::Send { account: a, .. }
            | Job::ListSendAs { account: a }
            | Job::CheckKept { account: a, .. }
            | Job::ReadOriginal { account: a, .. }
            | Job::ListDrafts { account: a, .. } => a != account,
        });

        let sends = self.save_sends(Instant::now() + SAVE_WAIT) == Some(Ok(())) && self.store.is_all();
        if !sends {
            tracing::warn!("account removal: the Outbox could not be written, or an older file of it is left");
        }
        let drafts = self.keep_kept_now();
        Removed { unsent, written: sends && drafts }
    }

    /// A message of this account is in the Outbox: on its way, or found there
    /// at the start.
    pub fn has_sends(&self, account: &AccountId) -> bool {
        self.sends.iter().any(|s| s.account == account.as_str())
    }

    /// At a start: the last run ended while the provider had, or was getting,
    /// a message of this account.
    pub fn was_sending(&self, account: &AccountId) -> bool {
        let sending = |s: &SendState| match s {
            SendState::Sending => true,
            // What `recover` made of it, at a start that could not say so.
            SendState::Queued { error } => error == UNREACHED,
            _ => false,
        };
        self.sends.iter().any(|s| s.account == account.as_str() && (s.unsure_since_ms.is_some() || sending(&s.state)))
    }

    /// At a start, for an account whose removal was cut off: what was on its
    /// way then goes too. Nobody will answer for it.
    pub fn finish_removal(&mut self, account: &AccountId) -> Removed {
        self.sends.retain(|s| s.account != account.as_str());
        self.remove_account(account)
    }

    /// An answer for an account removed since it was asked for says nothing
    /// new. A message that was on its way and did not arrive goes too.
    pub(super) fn after_removal(&mut self, done: Done) -> Option<Done> {
        match done {
            Done::Sent { key, result: Err(e) } | Done::NotChecked { key, error: e } if self.doomed.remove(&key) => {
                let retried = self.sends.iter().any(|s| s.key == key && s.attempts > 1);
                let sure = never_sent(&e, retried);
                tracing::warn!(key = %key, sure, "send: failed after its account was removed; deleted");
                if let Some(s) = self.sends.iter().find(|s| s.key == key) {
                    let x = named(&s.snapshot.subject);
                    self.notices.push(if sure { not_sent(&x) } else { not_confirmed(&x) });
                }
                self.sends.retain(|s| s.key != key);
                self.persist();
                self.quit_if_sent();
                None
            }
            Done::Drafts { ref account, .. } | Done::SendAs { ref account, .. } if self.left.contains(account) => None,
            Done::DraftFetched { token, result: Ok(f) } if self.left.contains(&f.account) => {
                self.not_opened(token, NOT_OPENED);
                None
            }
            d => Some(d),
        }
    }

    /// The composer went with its account: its window closes.
    pub(super) fn has_ended(&self, id: ComposerId) -> bool {
        self.ended.contains(&id)
    }
}

/// Whether this error proves that the provider never took the message. One
/// that was tried before is looked for in Sent first: refused after that, it
/// is not there, but a sign-in error can come from the look itself.
fn never_sent(e: &SendError, retried: bool) -> bool {
    match e {
        SendError::Rejected(_) | SendError::DraftGone => true,
        SendError::AuthExpired => !retried,
        // Its answer may have been lost on the way back.
        SendError::Transient(_) | SendError::Unconfirmed(_) => false,
    }
}

const NOT_OPENED: &str = "The draft was not opened: its account was removed.";
fn not_sent(x: &str) -> String {
    format!("“{x}” wasn't sent before its account was removed. Fini deleted it with the account.")
}
fn not_confirmed(x: &str) -> String {
    format!("“{x}” may have been sent before its account was removed. Check Sent in Gmail.")
}
