//! Sidebar unread counts (REQ-TRI-28) and the Dock badge (REQ-TRI-29,
//! REQ-TRI-40). Both are computed from the model, so an optimistic action
//! changes them in the same frame.

use crate::model::{Inbox, MessageKey, ThreadKey};
use crate::view::{AccountFilter, View};
use fini_core::{AccountId, Label, MailClass};
use std::collections::{BTreeMap, BTreeSet};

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
    /// Possibly-critical threads waiting in the Screener, read or unread, for
    /// the Dock badge (REQ-TRI-40).
    pub screener_possibly_critical: usize,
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

/// Counts kept from the mail as it was, one per account filter: two windows
/// may show different accounts.
#[derive(Debug, Default)]
pub(crate) struct KeptCounts {
    /// [`Inbox::mail_rev`] and the accounts they were counted at.
    of: Option<(u64, Vec<AccountId>)>,
    by_filter: Vec<(AccountFilter, SidebarCounts)>,
}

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

    /// Every count the sidebar and the Dock badge show, in one pass over the
    /// threads: no lists and no sorting. Kept until the mail or the accounts
    /// change, since the window asks on every frame.
    pub fn sidebar_counts(&self, filter: &AccountFilter) -> SidebarCounts {
        let mut kept = self.counts.borrow_mut();
        // The one place that throws them away. The accounts are asked for by
        // name, as the field is open to everyone.
        if !kept.of.as_ref().is_some_and(|(mail, accounts)| *mail == self.mail_rev() && accounts.iter().eq(self.accounts.keys())) {
            *kept = KeptCounts { of: Some((self.mail_rev(), self.accounts.keys().cloned().collect())), by_filter: vec![] };
        }
        if let Some((_, c)) = kept.by_filter.iter().find(|(f, _)| f == filter) {
            return c.clone();
        }
        let c = self.count_sidebar(filter);
        kept.by_filter.push((filter.clone(), c.clone()));
        c
    }

    fn count_sidebar(&self, filter: &AccountFilter) -> SidebarCounts {
        self.counted.set(self.counted.get() + 1);
        let mut critical = 0;
        let mut views = [0; SIDEBAR_VIEWS.len()];
        let mut accounts: BTreeMap<&AccountId, usize> = self.accounts.keys().map(|a| (a, 0)).collect();
        let mut senders = BTreeSet::new();
        let mut screener_possibly_critical = 0;
        self.each_thread(|k, t, messages| {
            let class = fini_core::class::thread_view_class(t.class_override, messages.iter().copied());
            let unread = messages.iter().any(|m| m.is_unread());
            if unread && class.is_some() {
                if let Some(n) = accounts.get_mut(&k.account) {
                    *n += 1;
                }
            }
            if !filter.allows(&k.account) {
                return;
            }
            let labelled = |l: &Label| messages.iter().any(|m| m.labels.contains(l));
            // As `in_screener`: a class means there is a message in the inbox.
            let screener = class.is_some_and(|c| c != MailClass::Critical)
                && messages.iter().filter(|m| m.in_inbox()).all(|m| m.labels.contains(&Label::Screener));
            if screener {
                let metas = messages.iter().filter(|m| m.in_inbox()).filter_map(|m| self.meta(&MessageKey { account: k.account.clone(), message: m.id.clone() }));
                let mut possibly_critical = false;
                for meta in metas {
                    senders.insert((&k.account, &meta.sender_key));
                    possibly_critical |= !meta.possibly_critical.is_empty();
                }
                screener_possibly_critical += usize::from(possibly_critical);
            }
            if !unread {
                return;
            }
            critical += usize::from(class == Some(MailClass::Critical));
            let starred = labelled(&Label::Starred);
            for (n, v) in views.iter_mut().zip(&SIDEBAR_VIEWS) {
                *n += usize::from(match v {
                    View::Snoozed => labelled(&Label::Snoozed),
                    View::Muted => labelled(&Label::Muted),
                    v => v.shows(class, screener, starred),
                });
            }
        });
        SidebarCounts {
            critical,
            views: SIDEBAR_VIEWS.into_iter().zip(views).collect(),
            accounts: accounts.into_iter().map(|(a, n)| (a.clone(), n)).collect(),
            screener_senders: senders.len(),
            screener_possibly_critical,
        }
    }

    /// How many times [`Self::sidebar_counts`] went through the mail: not at all
    /// by a frame without a change.
    pub fn times_counted(&self) -> usize {
        self.counted.get()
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
