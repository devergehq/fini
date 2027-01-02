//! The Label list (`fini.label`, D229): the labels the account has, those the
//! conversations have already with a check mark. Choosing one puts it on
//! them, or takes it off when all of them have it. It shows at once what Fini
//! last read, and asks Gmail for the account's labels when it opens. It makes
//! no label.
//!
//! `fini.move` opens the same list without the marks (D230): the label chosen
//! goes on the conversations and they leave the inbox, in one change.

use crate::integration::engine::{key_for, Cmd};
use crate::palette::{self, Entry, EntryKind, Usage};
use crate::state::mailbox::View;
use crate::state::text::TextBuffer;
use crate::views::main::model::{Overlay, WindowModel};
use fini_core::ids::{AccountId, ThreadId};
use fini_core::label::Label;
use fini_core::mail::that_count;
use fini_triage::{ThreadKey, Triage};
use std::collections::{BTreeMap, BTreeSet};

/// Rows drawn at once; the others follow the cursor.
pub const ROWS: usize = 12;

/// How many of the conversations have a label.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum On {
    None,
    Some,
    All,
}

#[derive(Clone, Debug)]
pub struct LabelList {
    /// Opened by Move to….
    pub moves: bool,
    pub query: TextBuffer,
    /// The conversations the list opened for.
    pub threads: Vec<ThreadKey>,
    entries: Vec<Entry>,
    on: Vec<On>,
    /// The entries that match the query, in the order they are listed.
    results: Vec<usize>,
    pub cursor: usize,
    /// The first row drawn.
    top: usize,
    /// Whether the labels of all the accounts are known, the labels and the mail this was
    /// made from.
    from: (bool, Vec<String>, u64),
}

impl LabelList {
    /// The names listed now.
    pub fn names(&self) -> Vec<&str> {
        self.results.iter().map(|&i| self.entries[i].title.as_str()).collect()
    }

    /// The rows to draw: each one's place in the list, its name and its mark.
    pub fn visible(&self) -> impl Iterator<Item = (usize, &str, On)> {
        self.results.iter().enumerate().skip(self.top).take(ROWS).map(|(i, &e)| (i, self.entries[e].title.as_str(), self.on[e]))
    }

    pub fn on(&self, name: &str) -> Option<On> {
        self.entries.iter().position(|e| e.title == name).map(|i| self.on[i])
    }

    fn at(&self, row: usize) -> Option<(&str, On)> {
        self.results.get(row).map(|&e| (self.entries[e].title.as_str(), self.on[e]))
    }

    /// The search field's text while it is empty, and the list's name.
    pub fn title(&self) -> &'static str {
        if self.moves {
            "Move to…"
        } else {
            "Label as…"
        }
    }

    /// What the list says when it has no row. Of an account whose labels are not read yet
    /// it says nothing.
    pub fn empty_line(&self) -> Option<&'static str> {
        let accounts: BTreeSet<&AccountId> = self.threads.iter().map(|k| &k.account).collect();
        match (self.results.is_empty(), self.entries.is_empty()) {
            (false, _) => None,
            (true, false) => Some("No label matches"),
            (true, true) if !self.from.0 => None,
            (true, true) if accounts.len() > 1 => Some("These accounts have no label in common"),
            (true, true) => Some("No labels in this account"),
        }
    }

    pub fn header(&self) -> Option<String> {
        (self.threads.len() > 1).then(|| format!("{} threads", self.threads.len()))
    }

    pub fn go(&mut self, d: isize) {
        let last = self.results.len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(d).min(last);
        self.top = self.top.clamp((self.cursor + 1).saturating_sub(ROWS), self.cursor);
    }

    /// The query changed: list what matches it, the best match first.
    pub fn rank(&mut self) {
        self.results = if self.query.text.trim().is_empty() {
            (0..self.entries.len()).collect()
        } else {
            palette::rank(&self.entries, &self.query.text, &Usage::default(), 0).into_iter().map(|r| r.index).collect()
        };
        (self.cursor, self.top) = (0, 0);
    }

    /// Take the accounts' labels and which of them the conversations have, if
    /// either changed. The cursor stays on its label.
    fn read(&mut self, of: &BTreeMap<AccountId, BTreeSet<String>>, t: &Triage) {
        let known = self.threads.iter().all(|k| of.contains_key(&k.account));
        let from = (known, shared_names(of, &self.threads), t.inbox.mail_rev());
        if from == self.from {
            return;
        }
        let mut count: BTreeMap<String, usize> = BTreeMap::new();
        for k in &self.threads {
            // A conversation has what any of its messages has, as in Gmail, of those
            // that count: what is in Trash or Spam gets no label (D249).
            let mail = that_count(t.inbox.thread_messages(k), |m| m.is_away());
            let has: BTreeSet<&Label> = mail.into_iter().flat_map(|m| &m.labels).collect();
            has.into_iter().for_each(|l| *count.entry(l.name()).or_default() += 1);
        }
        let at = self.at(self.cursor).map(|(n, _)| n.to_string());
        let row = |n: &String| Entry { kind: EntryKind::Label { account: String::new(), name: n.clone() }, ..Entry::command("", n, &[]) };
        self.entries = from.1.iter().map(row).collect();
        self.on = from
            .1
            .iter()
            .map(|n| match count.get(n) {
                _ if self.moves => On::None,
                None => On::None,
                Some(c) if *c == self.threads.len() => On::All,
                Some(_) => On::Some,
            })
            .collect();
        self.from = from;
        self.rank();
        if let Some(i) = at.and_then(|n| self.names().iter().position(|x| *x == n)) {
            self.go(i as isize);
        }
    }
}

/// The labels every account of `threads` has, by exact name, in the order of
/// the alphabet.
fn shared_names(of: &BTreeMap<AccountId, BTreeSet<String>>, threads: &[ThreadKey]) -> Vec<String> {
    let accounts: BTreeSet<&AccountId> = threads.iter().map(|k| &k.account).collect();
    let mut each = accounts.into_iter().map(|a| of.get(a).cloned().unwrap_or_default());
    let first = each.next().unwrap_or_default();
    let mut names: Vec<String> = each.fold(first, |all, a| all.intersection(&a).cloned().collect()).into_iter().collect();
    names.sort_by_cached_key(|n| (n.to_lowercase(), n.clone()));
    names
}

/// `fini.label` and `fini.move`: open the list for the selection, or the
/// conversation at the cursor. Without one, nothing opens.
pub fn open(w: &mut WindowModel, moves: bool) {
    let Some(hub) = super::live_hub() else { return };
    let targets = w.targets();
    // A search result that is not on this Mac waits for its mail once a label is chosen (D240).
    let rows = if matches!(w.view, View::Search(_)) { w.list() } else { Default::default() };
    let found = |id: &ThreadId| rows.iter().find(|r| r.thread == *id).map(|r| ThreadKey { account: r.account.clone(), thread: id.clone() });
    let t = hub.triage.lock().unwrap();
    let threads: Vec<ThreadKey> = targets.iter().filter_map(|id| key_for(&t, id).or_else(|| found(id))).collect();
    if threads.is_empty() {
        return;
    }
    let accounts: BTreeSet<AccountId> = threads.iter().map(|k| k.account.clone()).collect();
    let mut list = LabelList { moves, query: TextBuffer::default(), threads, entries: vec![], on: vec![], results: vec![], cursor: 0, top: 0, from: Default::default() };
    list.read(&hub.labels.lock().unwrap(), &t);
    drop(t);
    accounts.into_iter().for_each(|a| hub.request(Cmd::RefreshLabels(a)));
    w.overlay = Some(Overlay::Labels(Box::new(list)));
}

/// An open list follows the labels and the mail.
pub fn settle(w: &mut WindowModel) {
    if let (Some(Overlay::Labels(l)), Some(hub)) = (&mut w.overlay, super::live_hub()) {
        let t = hub.triage.lock().unwrap();
        l.read(&hub.labels.lock().unwrap(), &t);
    }
}

/// Choose the row at the cursor, or the one clicked: it goes on every
/// conversation, and off when the list showed it on all of them. Move to…
/// always puts it on.
pub fn choose(w: &mut WindowModel, row: Option<usize>) {
    let (Some(Overlay::Labels(l)), Some(hub)) = (&w.overlay, super::live_hub()) else { return };
    let Some((name, on)) = l.at(row.unwrap_or(l.cursor)) else { return };
    let cmd = match on {
        _ if l.moves => super::MOVE_TO,
        On::All => super::LABEL_OFF,
        _ => super::LABEL_ON,
    };
    let name = name.to_string();
    let threads: Vec<ThreadId> = l.threads.iter().map(|k| k.thread.clone()).collect();
    w.overlay = None;
    super::run_for(&hub, w, cmd, Some(&name), &threads);
}
