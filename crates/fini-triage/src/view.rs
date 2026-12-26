//! View models for the inbox list (03 "Views", "Where the Critical band
//! appears", "Inbox zero"): which threads a view lists, in what order, the
//! pinned Critical band, rows, and the empty state. Plain data for the
//! GPUI list to render.

use crate::model::{Inbox, ThreadKey};
use fini_core::{AccountId, Label, MailClass};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Every list view of 03.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum View {
    /// Inbox (unified): the Critical band, then Important.
    Important,
    /// Other: classes 3 and 4 together.
    Other,
    OtherNotifications,
    OtherMarketing,
    Screener,
    Starred,
    Snoozed,
    Muted,
    ScreenedOut,
    AllMail,
    /// The generated Possibly critical view (REQ-TRI-39).
    PossiblyCritical,
    /// Search results, as thread keys from the search engine (07).
    Search(Vec<ThreadKey>),
}

impl View {
    /// Toolbar name.
    pub fn name(&self) -> &'static str {
        match self {
            View::Important => "Important",
            View::Other => "Other",
            View::OtherNotifications => "Notifications",
            View::OtherMarketing => "Marketing",
            View::Screener => "Screener",
            View::Starred => "Starred",
            View::Snoozed => "Snoozed",
            View::Muted => "Muted",
            View::ScreenedOut => "Screened Out",
            View::AllMail => "All Mail",
            View::PossiblyCritical => "Possibly critical",
            View::Search(_) => "Search",
        }
    }

    /// Whether a thread of this class, in the Screener or not and starred or
    /// not, belongs here. `false` for the views these three do not decide.
    /// The lists and the sidebar's counts both ask this.
    pub(crate) fn shows(&self, class: Option<MailClass>, screener: bool, starred: bool) -> bool {
        match self {
            View::Important => {
                !screener && (class == Some(MailClass::Important) || (starred && matches!(class, Some(c) if c != MailClass::Critical)))
            }
            View::Other => !screener && !starred && matches!(class, Some(MailClass::Notification | MailClass::Marketing)),
            View::OtherNotifications => !screener && !starred && class == Some(MailClass::Notification),
            View::OtherMarketing => !screener && !starred && class == Some(MailClass::Marketing),
            View::Screener => screener,
            View::Starred => starred,
            _ => false,
        }
    }

    /// Inbox views carry the pinned Critical band; label and search views
    /// do not (REQ-TRI-04).
    pub fn is_inbox_view(&self) -> bool {
        matches!(self, View::Important | View::Other | View::OtherNotifications | View::OtherMarketing | View::Screener)
    }
}

/// Which accounts a view shows (REQ-TRI-03).
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "FilterRepr", into = "FilterRepr")]
pub enum AccountFilter {
    #[default]
    All,
    Only(BTreeSet<AccountId>),
}

/// Persisted form: `null` for all accounts, else the account ids.
#[derive(Clone, Serialize, Deserialize)]
struct FilterRepr(Option<Vec<String>>);

impl From<FilterRepr> for AccountFilter {
    fn from(r: FilterRepr) -> Self {
        match r.0 {
            None => AccountFilter::All,
            Some(v) => AccountFilter::Only(v.into_iter().map(AccountId::new).collect()),
        }
    }
}
impl From<AccountFilter> for FilterRepr {
    fn from(f: AccountFilter) -> Self {
        match f {
            AccountFilter::All => FilterRepr(None),
            AccountFilter::Only(s) => FilterRepr(Some(s.into_iter().map(|a| a.0).collect())),
        }
    }
}

impl AccountFilter {
    pub fn one(a: impl Into<AccountId>) -> Self {
        AccountFilter::Only([a.into()].into_iter().collect())
    }

    pub fn allows(&self, a: &AccountId) -> bool {
        match self {
            AccountFilter::All => true,
            AccountFilter::Only(s) => s.contains(a),
        }
    }

    /// Toolbar text for the filter ("All accounts", or the short names).
    pub fn label(&self, inbox: &Inbox) -> String {
        match self {
            AccountFilter::All => "All accounts".into(),
            AccountFilter::Only(s) => {
                s.iter().map(|a| inbox.account(a).map(|i| i.short_name.clone()).unwrap_or_else(|| a.0.clone())).collect::<Vec<_>>().join(", ")
            }
        }
    }
}

/// Row markers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Markers {
    pub possibly_critical: bool,
    /// Critical mail from a first-time sender (REQ-TRI-18).
    pub new_sender: bool,
    /// Failed-authentication lookalike (REQ-TRI-11).
    pub auth_warning: bool,
}

/// One list row (REQ-TRI-02: every row carries its account marker).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: ThreadKey,
    pub account_short_name: String,
    pub account_color: String,
    pub sender: String,
    pub subject: String,
    pub date_ms: i64,
    pub unread: bool,
    pub starred: bool,
    pub class: Option<MailClass>,
    pub markers: Markers,
}

/// The pinned Critical band.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CriticalBand {
    pub rows: Vec<Row>,
    /// Header count.
    pub count: usize,
    /// N for the "N possibly critical" line (REQ-TRI-39).
    pub possibly_critical: usize,
}

impl CriticalBand {
    /// Collapsed to one line when there is nothing critical and nothing
    /// possibly critical (REQ-TRI-31).
    pub fn is_collapsed(&self) -> bool {
        self.count == 0 && self.possibly_critical == 0
    }

    /// The single line shown when collapsed.
    pub fn collapsed_line(&self) -> Option<&'static str> {
        self.is_collapsed().then_some("No critical mail")
    }

    /// "N possibly critical", shown whenever N > 0.
    pub fn possibly_critical_line(&self) -> Option<String> {
        (self.possibly_critical > 0).then(|| format!("{} possibly critical", self.possibly_critical))
    }
}

/// One account's line in the inbox-zero state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncLine {
    pub short_name: String,
    pub last_sync_ms: Option<i64>,
}

/// The calm empty state (REQ-TRI-30). Carries no illustration and no
/// celebration: only text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyState {
    pub view_name: String,
    pub message: &'static str,
    pub sync: Vec<SyncLine>,
    /// Accounts in view that are not healthy, with their problem.
    pub unhealthy: Vec<(String, String)>,
}

/// What the list renders for a view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListModel {
    pub view: View,
    pub band: Option<CriticalBand>,
    pub rows: Vec<Row>,
    pub empty: Option<EmptyState>,
}

impl ListModel {
    /// Rows from the top, band first: what is visible without scrolling.
    pub fn top_rows(&self, n: usize) -> Vec<&Row> {
        self.band.iter().flat_map(|b| b.rows.iter()).chain(self.rows.iter()).take(n).collect()
    }
}

impl Inbox {
    /// Does `k` belong in `view` (ignoring the account filter)?
    pub fn in_view(&self, k: &ThreadKey, view: &View) -> bool {
        let class = self.thread_class(k);
        let screener = self.in_screener(k);
        let starred = self.is_starred(k);
        match view {
            View::Important | View::Other | View::OtherNotifications | View::OtherMarketing | View::Screener | View::Starred => {
                view.shows(class, screener, starred)
            }
            View::Snoozed => self.any_label(k, &Label::Snoozed),
            View::Muted => self.any_label(k, &Label::Muted),
            View::ScreenedOut => self.any_label(k, &Label::ScreenedOut),
            View::AllMail => true,
            View::PossiblyCritical => {
                matches!(class, Some(c) if c != MailClass::Critical) && self.possibly_critical(k)
            }
            View::Search(keys) => keys.contains(k),
        }
    }

    /// Threads of `view` allowed by `filter`, newest first (REQ-TRI-01).
    pub fn view_threads(&self, view: &View, filter: &AccountFilter) -> Vec<ThreadKey> {
        let mut keys: Vec<ThreadKey> = self.thread_keys().filter(|k| filter.allows(&k.account) && self.in_view(k, view)).cloned().collect();
        keys.sort_by(|a, b| self.sort_time(b).cmp(&self.sort_time(a)).then_with(|| a.cmp(b)));
        keys
    }

    /// Critical threads (in the inbox) allowed by `filter`, newest first.
    pub fn critical_threads(&self, filter: &AccountFilter) -> Vec<ThreadKey> {
        let mut keys: Vec<ThreadKey> =
            self.thread_keys().filter(|k| filter.allows(&k.account) && self.thread_class(k) == Some(MailClass::Critical)).cloned().collect();
        keys.sort_by(|a, b| self.sort_time(b).cmp(&self.sort_time(a)).then_with(|| a.cmp(b)));
        keys
    }

    pub fn row(&self, k: &ThreadKey) -> Row {
        self.note_render(k);
        let acct = self.account(&k.account);
        let latest = self.latest_message(k);
        let metas = self.meta_for_thread(k);
        let inbox_metas = metas.iter().filter(|(m, _)| m.in_inbox());
        let mut markers = Markers::default();
        for (_, meta) in inbox_metas {
            markers.possibly_critical |= !meta.possibly_critical.is_empty();
            markers.new_sender |= meta.new_sender;
            markers.auth_warning |= meta.classification.auth_warning;
        }
        // The possibly-critical marker belongs to non-critical items only.
        let class = self.thread_class(k);
        if class == Some(MailClass::Critical) {
            markers.possibly_critical = false;
        }
        Row {
            key: k.clone(),
            account_short_name: acct.map(|a| a.short_name.clone()).unwrap_or_default(),
            account_color: acct.map(|a| a.color.clone()).unwrap_or_default(),
            sender: latest.map(|m| m.from.name.clone().unwrap_or_else(|| m.from.email.clone())).unwrap_or_default(),
            subject: latest.map(|m| m.subject.clone()).unwrap_or_default(),
            date_ms: self.sort_time(k),
            unread: self.is_unread(k),
            starred: self.is_starred(k),
            class,
            markers,
        }
    }

    /// The band for any inbox view: same band everywhere (03).
    pub fn critical_band(&self, filter: &AccountFilter) -> CriticalBand {
        let rows: Vec<Row> = self.critical_threads(filter).iter().map(|k| self.row(k)).collect();
        CriticalBand { count: rows.len(), rows, possibly_critical: self.view_threads(&View::PossiblyCritical, filter).len() }
    }

    /// Build the list for a view.
    pub fn list(&self, view: &View, filter: &AccountFilter) -> ListModel {
        let band = view.is_inbox_view().then(|| self.critical_band(filter));
        let rows: Vec<Row> = self.view_threads(view, filter).iter().map(|k| self.row(k)).collect();
        let empty = rows.is_empty().then(|| self.empty_state(view, filter));
        ListModel { view: view.clone(), band, rows, empty }
    }

    pub fn empty_state(&self, view: &View, filter: &AccountFilter) -> EmptyState {
        let in_view: Vec<_> = self.accounts.values().filter(|a| filter.allows(&a.account.id)).collect();
        EmptyState {
            view_name: view.name().into(),
            message: "Nothing here",
            sync: in_view.iter().map(|a| SyncLine { short_name: a.short_name.clone(), last_sync_ms: a.last_sync_ms }).collect(),
            unhealthy: in_view.iter().filter_map(|a| a.health.line().map(|l| (a.short_name.clone(), l))).collect(),
        }
    }
}
