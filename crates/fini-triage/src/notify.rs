//! Background notification policy (03 "Notifications when Fini is in
//! the background", REQ-TRI-42, D37; 12 Settings › Notifications). Decides
//! whether an arriving message posts a macOS notification; fini-platform
//! posts it and the app opens the thread on click.

use crate::model::ThreadKey;
use fini_core::triage::DONE_LABEL;
use fini_core::{AccountId, Label, MailClass, Message, MessageId};
use std::collections::BTreeMap;

/// Settings › Notifications popup values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    BannerSound,
    Banner,
    BadgeOnly,
    None,
}

/// A daily range of local minutes, which may wrap midnight. `from` is in it,
/// `to` is not; the same minute twice is no time at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuietRange {
    pub from: u32,
    pub to: u32,
}

impl QuietRange {
    pub fn contains(&self, minute: u32) -> bool {
        if self.from <= self.to {
            (self.from..self.to).contains(&minute)
        } else {
            minute >= self.from || minute < self.to
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifyPolicy {
    /// `notify.enabled`: off posts nothing at all.
    pub enabled: bool,
    /// Quiet hours, when they are on: only Critical mail notifies.
    pub quiet: Option<QuietRange>,
    /// *Show message preview*: off, a notification says only that there is
    /// new mail and on which account (D189).
    pub preview: bool,
    pub critical: Alert,
    pub important: Alert,
    pub notification: Alert,
    pub marketing: Alert,
    /// Per-account override of the per-class settings.
    pub per_account: BTreeMap<AccountId, [Alert; 4]>,
    /// "Notify for possibly critical in Screener" (default on).
    pub screener_possibly_critical: bool,
    /// The alert sound "Banner + sound" plays, by name; `None` plays none.
    pub sound: Option<String>,
}

impl Default for NotifyPolicy {
    /// D37: Critical banner + sound, Important banner, others none.
    fn default() -> Self {
        NotifyPolicy {
            enabled: true,
            quiet: None,
            preview: true,
            critical: Alert::BannerSound,
            important: Alert::Banner,
            notification: Alert::None,
            marketing: Alert::None,
            per_account: BTreeMap::new(),
            screener_possibly_critical: true,
            sound: Some("Glass".into()),
        }
    }
}

/// What stands in the sender's place when the preview is off.
pub const HIDDEN_TITLE: &str = "New mail";

/// A notification for fini-platform to post. With the preview off, `sender` is
/// [`HIDDEN_TITLE`] and `subject` is empty: the mail's own words never reach
/// whatever posts it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationRequest {
    pub thread: ThreadKey,
    /// The message it shows.
    pub message: MessageId,
    pub standing: Standing,
    pub account: String,
    pub sender: String,
    pub subject: String,
    /// The alert sound to play, by name.
    pub sound: Option<String>,
}

/// How a message stood when its notification was asked for. Only what changes
/// after that says that the person has dealt with it: mail can be read already
/// and still be worth a notification, such as mail a rule notifies about, or
/// mail that comes back later (D267).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    pub unread: bool,
    pub in_inbox: bool,
    pub done: bool,
}

impl Standing {
    /// Taken once everything that comes with the notification is on `m`.
    pub fn of(m: &Message) -> Standing {
        Standing { unread: m.is_unread(), in_inbox: m.in_inbox(), done: m.labels.contains(&Label::User(DONE_LABEL.into())) }
    }

    /// It was read, left the inbox or was marked Done since, here or elsewhere.
    pub fn dealt_with(self, m: &Message) -> bool {
        let now = Standing::of(m);
        m.is_away() || self.unread && !now.unread || self.in_inbox && !now.in_inbox || !self.done && now.done
    }
}

impl NotifyPolicy {
    pub fn alert_for(&self, account: &AccountId, class: MailClass) -> Alert {
        let i = (class.number() - 1) as usize;
        if let Some(a) = self.per_account.get(account) {
            return a[i];
        }
        [self.critical, self.important, self.notification, self.marketing][i]
    }

    /// [`decide`](Self::decide) for a message arriving at local `minute` of the
    /// day, with notifications off and quiet hours applied (REQ-SET-15).
    pub fn decide_at(&self, minute: u32, account: &AccountId, class: MailClass, in_screener: bool, possibly_critical: bool, rule_notify: bool) -> Option<bool> {
        if !self.enabled || class != MailClass::Critical && self.quiet.is_some_and(|q| q.contains(minute)) {
            return None;
        }
        self.decide(account, class, in_screener, possibly_critical, rule_notify)
    }

    /// Whether an arriving message posts a notification, and with sound.
    /// `in_screener`/`possibly_critical` describe where it landed;
    /// `rule_notify` is a user rule's Notify action.
    pub fn decide(&self, account: &AccountId, class: MailClass, in_screener: bool, possibly_critical: bool, rule_notify: bool) -> Option<bool> {
        if in_screener {
            return (possibly_critical && self.screener_possibly_critical || rule_notify).then_some(false);
        }
        match self.alert_for(account, class) {
            Alert::BannerSound => Some(true),
            Alert::Banner => Some(false),
            Alert::BadgeOnly | Alert::None => rule_notify.then_some(false),
        }
    }
}
