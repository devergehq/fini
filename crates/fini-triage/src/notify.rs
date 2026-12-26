//! Background notification policy (03 "Notifications when Fini is in
//! the background", REQ-TRI-42, D37; 12 Settings › Notifications). Decides
//! whether an arriving message posts a macOS notification; fini-platform
//! posts it and the app opens the thread on click.

use crate::model::ThreadKey;
use fini_core::{AccountId, MailClass};
use std::collections::BTreeMap;

/// Settings › Notifications popup values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    BannerSound,
    Banner,
    BadgeOnly,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifyPolicy {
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

/// A notification for fini-platform to post.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationRequest {
    pub thread: ThreadKey,
    pub account: String,
    pub sender: String,
    pub subject: String,
    /// The alert sound to play, by name.
    pub sound: Option<String>,
}

impl NotifyPolicy {
    pub fn alert_for(&self, account: &AccountId, class: MailClass) -> Alert {
        let i = (class.number() - 1) as usize;
        if let Some(a) = self.per_account.get(account) {
            return a[i];
        }
        [self.critical, self.important, self.notification, self.marketing][i]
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
