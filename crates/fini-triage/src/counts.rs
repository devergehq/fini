//! Sidebar unread counts (REQ-TRI-28) and the Dock badge (REQ-TRI-29,
//! REQ-TRI-40). Both are computed from the model, so an optimistic action
//! changes them in the same frame.

use crate::model::{Inbox, ThreadKey};
use crate::view::{AccountFilter, View};
use fini_core::{AccountId, MailClass};
use std::collections::BTreeMap;

/// `general.badge` (12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BadgeSource {
    CriticalOnly,
    #[default]
    CriticalAndImportant,
    AllInbox,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SidebarCounts {
    /// Unread critical threads (shown in `critical.text` when > 0).
    pub critical: usize,
    /// Unread threads per view.
    pub views: BTreeMap<View, usize>,
    /// Unread inbox threads per account.
    pub accounts: BTreeMap<AccountId, usize>,
    /// Senders waiting in the Screener for a decision, read or unread: the
    /// Screener's own count (D171), not an unread count.
    pub screener_senders: usize,
}

impl SidebarCounts {
    pub fn view(&self, v: &View) -> usize {
        self.views.get(v).copied().unwrap_or(0)
    }
    /// The Critical count should be drawn in `critical.text`.
    pub fn critical_highlighted(&self) -> bool {
        self.critical > 0
    }
}

pub const SIDEBAR_VIEWS: [View; 8] =
    [View::Important, View::Other, View::OtherNotifications, View::OtherMarketing, View::Screener, View::Starred, View::Snoozed, View::Muted];

impl Inbox {
    fn unread_in(&self, keys: &[ThreadKey]) -> usize {
        keys.iter().filter(|k| self.is_unread(k)).count()
    }

    /// Senders waiting in the Screener on the accounts `filter` allows, read
    /// or unread: one per account and sender (address or List-Id), however
    /// many threads they sent (D171).
    pub fn screener_senders(&self, filter: &AccountFilter) -> usize {
        let mut senders = std::collections::BTreeSet::new();
        for k in self.view_threads(&View::Screener, filter) {
            for (m, meta) in self.meta_for_thread(&k) {
                if m.in_inbox() && m.labels.contains(&fini_core::Label::Screener) {
                    senders.insert((k.account.clone(), meta.sender_key.clone()));
                }
            }
        }
        senders.len()
    }

    pub fn sidebar_counts(&self, filter: &AccountFilter) -> SidebarCounts {
        let mut c = SidebarCounts { critical: self.unread_in(&self.critical_threads(filter)), screener_senders: self.screener_senders(filter), ..Default::default() };
        for v in SIDEBAR_VIEWS {
            let n = self.unread_in(&self.view_threads(&v, filter));
            c.views.insert(v, n);
        }
        for a in self.accounts.keys() {
            let only = AccountFilter::one(a.clone());
            let inbox: Vec<ThreadKey> = self.thread_keys().filter(|k| only.allows(&k.account) && self.thread_class(k).is_some()).cloned().collect();
            c.accounts.insert(a.clone(), self.unread_in(&inbox));
        }
        c
    }

    /// Possibly-critical threads waiting in the Screener.
    pub fn screener_possibly_critical(&self) -> usize {
        self.view_threads(&View::Screener, &AccountFilter::All).iter().filter(|k| self.possibly_critical(k)).count()
    }

    /// The Dock badge number (0 shows no badge).
    pub fn badge(&self, source: BadgeSource) -> usize {
        let all = AccountFilter::All;
        let critical = self.unread_in(&self.critical_threads(&all));
        let screener_pc = self.screener_possibly_critical();
        match source {
            BadgeSource::None => 0,
            BadgeSource::CriticalOnly => critical + screener_pc,
            BadgeSource::CriticalAndImportant => {
                let important: Vec<ThreadKey> =
                    self.view_threads(&View::Important, &all).into_iter().filter(|k| self.thread_class(k) == Some(MailClass::Important)).collect();
                critical + self.unread_in(&important) + screener_pc
            }
            BadgeSource::AllInbox => {
                let inbox: Vec<ThreadKey> = self.thread_keys().filter(|k| self.thread_class(k).is_some()).cloned().collect();
                let unread = self.unread_in(&inbox);
                // Possibly-critical Screener threads that are already read
                // still count.
                let read_pc = self
                    .view_threads(&View::Screener, &all)
                    .iter()
                    .filter(|k| self.possibly_critical(k) && !self.is_unread(k))
                    .count();
                unread + read_pc
            }
        }
    }
}
