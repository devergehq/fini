//! What the inbox list shows, as plain data (no GPUI): the Critical band
//! header, the collapsed "No critical mail" line, and each row's account
//! marker, sender, subject and class. `MainView::list` draws the same
//! lines (the band as its card, or the No critical mail line, then the
//! rows), so tests check the presentation without pixels.

use crate::state::mailbox::{Mailbox, Row, View};
use crate::views::main::model::WindowModel;
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, ThreadId};

/// One thread row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowView {
    /// Index into `WindowModel::rows()` (the cursor and clicks use it).
    pub index: usize,
    pub thread: ThreadId,
    pub account: AccountId,
    /// The account's name (REQ-TRI-02).
    pub account_name: String,
    /// Index into the eight account colours (REQ-APP-08).
    pub account_color: usize,
    pub account_email: String,
    pub sender: String,
    pub subject: String,
    pub snippet: String,
    pub unread: bool,
    pub starred: bool,
    pub class: MailClass,
    /// In the pinned Critical band (`critical.bar` edge, REQ-TRI-04).
    pub critical: bool,
    pub possibly_critical: bool,
}

impl RowView {
    /// The AccessKit label: "<sender>, <subject>, <account>, <class>[, unread]".
    pub fn aria(&self) -> String {
        let mut parts = vec![self.sender.clone(), self.subject.clone(), self.account_name.clone(), self.class.short_name().to_string()];
        if self.unread {
            parts.push("unread".into());
        }
        parts.join(", ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// The Critical band header with its count (REQ-TRI-04).
    BandHeader { count: usize },
    /// The collapsed band (REQ-TRI-31).
    NoCritical,
    Row(RowView),
}

impl Line {
    pub fn text(&self) -> String {
        match self {
            Line::BandHeader { count } => format!("Critical · {count}"),
            Line::NoCritical => NO_CRITICAL.into(),
            Line::Row(r) => r.aria(),
        }
    }
}

pub const NO_CRITICAL: &str = "No critical mail";

/// Build one row of `view` from the mailbox.
pub fn row_view(mb: &Mailbox, view: &View, index: usize, row: &Row) -> RowView {
    let (thread, account, critical) = (&row.thread, &row.account, row.critical_band);
    let msg = mb.shown_mail(view, thread);
    let acc = mb.account(account);
    RowView {
        index,
        thread: thread.clone(),
        account: account.clone(),
        account_name: acc.map(|a| a.name()).unwrap_or_default(),
        account_color: acc.map(|a| a.color).unwrap_or(0),
        account_email: acc.map(|a| a.account.email.clone()).unwrap_or_default(),
        sender: msg.map(|m| m.from.name.clone().unwrap_or_else(|| m.from.email.clone())).unwrap_or_default(),
        subject: mb.thread(thread).map(|t| t.subject.clone()).unwrap_or_default(),
        snippet: msg.map(|m| m.snippet.clone()).unwrap_or_default(),
        unread: mb.is_unread(thread),
        starred: mb.is_starred(thread),
        class: mb.display_class(thread),
        critical,
        possibly_critical: mb.possibly_critical.contains(thread),
    }
}

/// The list's lines for a window: in inbox views the band header (or the
/// collapsed line) comes first, then the rows in `WindowModel::rows` order.
pub fn lines(w: &WindowModel) -> Vec<Line> {
    let rows = w.rows();
    let s = w.shared.borrow();
    let mb = &s.mailbox;
    let mut out = Vec::with_capacity(rows.len() + 1);
    let band = rows.iter().filter(|r| r.critical_band).count();
    if w.thread.is_none() && w.view.is_inbox_view() && !matches!(w.view, View::Search(_)) {
        out.push(if band > 0 { Line::BandHeader { count: band } } else { Line::NoCritical });
    }
    for (i, r) in rows.iter().enumerate() {
        out.push(Line::Row(row_view(mb, &w.view, i, r)));
    }
    out
}
