//! Sidebar unread counts (REQ-TRI-28) and the Dock badge (REQ-TRI-29,
//! REQ-TRI-40). Both are computed from the model, so an optimistic action
//! changes them in the same frame.

use crate::model::{Inbox, MessageKey, ThreadKey, ThreadState};
use crate::view::{AccountFilter, View};
use fini_core::{AccountId, Label, MailClass, Message};
use std::collections::{BTreeMap, HashMap};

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

/// What one thread adds to the counts, a bit each: first one per view of
/// [`SIDEBAR_VIEWS`], then these.
type Adds = u16;
const CRITICAL: usize = SIDEBAR_VIEWS.len();
const OF_ACCOUNT: usize = CRITICAL + 1;
const SCREENER_CRITICAL: usize = CRITICAL + 2;
const FIGURES: usize = CRITICAL + 3;

/// The counts, kept from one change of the mail to the next per account: a
/// filter's counts are the sum of its accounts'.
#[derive(Debug, Default)]
pub(crate) struct KeptCounts {
    /// [`Inbox::mail_rev`] of the mail they were kept from.
    at: Option<u64>,
    /// What each thread adds; not here if nothing.
    adds: HashMap<ThreadKey, Adds>,
    totals: BTreeMap<AccountId, [usize; FIGURES]>,
    looked: usize,
}

impl KeptCounts {
    /// Take one thread, which adds `now`.
    fn take(&mut self, k: &ThreadKey, now: Adds) {
        self.looked += 1;
        let was = if now == 0 { self.adds.remove(k) } else { self.adds.insert(k.clone(), now) }.unwrap_or(0);
        if was == now {
            return;
        }
        if !self.totals.contains_key(&k.account) {
            self.totals.insert(k.account.clone(), Default::default());
        }
        let Some(totals) = self.totals.get_mut(&k.account) else { return };
        for (i, n) in totals.iter_mut().enumerate() {
            // Off before on: never below zero, as `was` is in the total.
            *n = *n - usize::from(was >> i & 1) + usize::from(now >> i & 1);
        }
        if totals.iter().all(|n| *n == 0) {
            self.totals.remove(&k.account);
        }
    }

    fn take_all(&mut self, ib: &Inbox) {
        *self = KeptCounts { looked: self.looked, ..Default::default() };
        ib.each_thread(|k, t, messages| self.take(k, ib.adds(k, t, messages)));
    }
}

impl Inbox {
    /// Senders waiting in the Screener on the accounts `filter` allows, read
    /// or unread: one per account and sender (address or List-Id), however
    /// many threads they sent (D171).
    pub fn screener_senders(&self, filter: &AccountFilter) -> usize {
        let kept = self.senders();
        self.holding().filter(|a| filter.allows(a)).map(|a| kept.waiting(a)).sum()
    }

    /// Every count the sidebar and the Dock badge show. Kept from change to
    /// change: only the threads that changed are looked at again.
    pub fn sidebar_counts(&self, filter: &AccountFilter) -> SidebarCounts {
        self.count_changes();
        let kept = self.counts.borrow();
        let mut sum = [0; FIGURES];
        for (_, totals) in kept.totals.iter().filter(|(a, _)| filter.allows(a)) {
            sum.iter_mut().zip(totals).for_each(|(n, t)| *n += t);
        }
        SidebarCounts {
            critical: sum[CRITICAL],
            views: SIDEBAR_VIEWS.into_iter().zip(sum).collect(),
            // Every account there is, whatever the filter.
            accounts: self.accounts.keys().map(|a| (a.clone(), kept.totals.get(a).map_or(0, |t| t[OF_ACCOUNT]))).collect(),
            screener_senders: self.screener_senders(filter),
            screener_possibly_critical: sum[SCREENER_CRITICAL],
        }
    }

    /// Bring the kept counts to the mail as it is now.
    fn count_changes(&self) {
        let now = self.mail_rev();
        let mut kept = self.counts.borrow_mut();
        if kept.at == Some(now) {
            return;
        }
        match kept.at.and_then(|at| self.changed_since(at)) {
            Some(changed) => {
                for k in &changed {
                    let adds = self.thread(k).map_or(0, |t| self.adds(k, t, &self.thread_messages(k)));
                    kept.take(k, adds);
                }
            }
            None => kept.take_all(self),
        }
        kept.at = Some(now);
        #[cfg(debug_assertions)]
        if self.message_count() <= 400 {
            let mut whole = KeptCounts::default();
            whole.take_all(self);
            assert_eq!((&kept.adds, &kept.totals), (&whole.adds, &whole.totals), "the counts are not what the mail says: a change was not noted");
        }
    }

    /// Which counts a thread is in.
    fn adds(&self, k: &ThreadKey, t: &ThreadState, messages: &[&Message]) -> Adds {
        let class = fini_core::class::thread_view_class(t.class_override, messages.iter().copied(), |m| self.unsorted(&k.account, &m.id));
        let labelled = |l: &Label| messages.iter().any(|m| m.labels.contains(l));
        let counts = fini_core::mail::Counts::of(messages.iter().copied(), None);
        // As `in_screener`: a class means there is a message in the inbox.
        let screener = class.is_some_and(|c| c != MailClass::Critical)
            && messages.iter().filter(|m| m.in_inbox() && counts.has(m)).all(|m| m.labels.contains(&Label::Screener));
        let possibly_critical = |m: &&Message| {
            self.meta(&MessageKey { account: k.account.clone(), message: m.id.clone() }).is_some_and(|meta| !meta.possibly_critical.is_empty())
        };
        let mut adds = 0;
        let mut add = |figure: usize, yes: bool| adds |= Adds::from(yes) << figure;
        // Read or unread.
        add(SCREENER_CRITICAL, screener && messages.iter().filter(|m| m.in_inbox() && counts.has(m)).any(possibly_critical));
        if messages.iter().any(|m| m.is_unread() && counts.has(m)) {
            add(OF_ACCOUNT, class.is_some());
            add(CRITICAL, class == Some(MailClass::Critical));
            let starred = labelled(&Label::Starred);
            for (i, v) in SIDEBAR_VIEWS.iter().enumerate() {
                add(i, match v {
                    View::Snoozed => labelled(&Label::Snoozed),
                    View::Muted => labelled(&Label::Muted),
                    v => v.shows(class, screener, starred),
                });
            }
        }
        adds
    }

    /// How many threads were gone through for the counts, over all changes:
    /// none by a frame without a change.
    pub fn times_counted(&self) -> usize {
        self.counts.borrow().looked
    }
}
