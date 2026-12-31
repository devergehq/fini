//! One visit to search, from `/` to `Esc` (D177): where it started, what the
//! list shows while the query is being typed, the suggestions under the
//! field, and the way back.
//!
//! While the query is typed the list already shows its results, with nothing
//! selected ([`WindowModel::search_preview`]), so no message is opened or
//! marked read by typing. `Return`, or a click on a row, settles on them.

use super::{live, operators, query, saved, SearchArea, RECENT_MAX};
use crate::state::mailbox::View;
use crate::state::text::TextBuffer;
use crate::state::layout::WindowKind;
use crate::views::main::model::{EmptyCard, EmptyKind, Pane, WindowModel};
use fini_core::ids::{AccountId, ThreadId};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// How long typing pauses before the servers are asked (07 "As you type").
pub const SERVER_PAUSE: Duration = Duration::from_millis(300);
/// Most completions offered at once.
pub const SUGGESTIONS_MAX: usize = 20;

/// Where search was entered, restored by `Esc` (REQ-SRC-01).
#[derive(Clone, Debug)]
pub struct Prior {
    pub view: View,
    pub unread_only: bool,
    pub cursor: usize,
    pub thread: Option<ThreadId>,
    pub scroll_top: usize,
    pub selection: BTreeSet<ThreadId>,
    pub stacked_open: bool,
    pub focus: Pane,
    pub back: Vec<View>,
    pub forward: Vec<View>,
}

/// One row under the search field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub icon: &'static str,
    pub label: String,
    /// What the row is, faint at its right.
    pub kind: String,
    /// A recent search runs; anything else completes the word at the caret.
    pub recent: bool,
    /// Byte offset in the query the completion replaces from.
    from: usize,
    insert: String,
}

/// Which results the tabs over the list show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ResultTab {
    #[default]
    All,
    Account(AccountId),
    Attachments,
}

impl ResultTab {
    /// The tab as the `fini.search.tab` argument.
    pub fn arg(&self) -> String {
        match self {
            ResultTab::All => "all".into(),
            ResultTab::Account(a) => format!("account:{a}"),
            ResultTab::Attachments => "attachments".into(),
        }
    }

    fn parse(s: &str) -> ResultTab {
        match s.split_once(':') {
            Some(("account", a)) => ResultTab::Account(AccountId::new(a)),
            _ if s == "attachments" => ResultTab::Attachments,
            _ => ResultTab::All,
        }
    }
}

/// `caret` (a char offset) as a byte offset of `text`.
fn caret_byte(text: &str, caret: usize) -> usize {
    text.char_indices().nth(caret).map(|(b, _)| b).unwrap_or(text.len())
}

/// A date word as the date Gmail understands ("yesterday" → 2026/12/20).
fn resolve_date(word: &str, now_ms: i64, tz_min: i32) -> Option<String> {
    const DAY: i64 = 86_400_000;
    let on = |ms: i64| crate::timefmt::iso_date(ms, tz_min).replace('-', "/");
    match word {
        "yesterday" => Some(on(now_ms - DAY)),
        "last week" => Some(on(now_ms - 7 * DAY)),
        "march" => {
            let today = on(now_ms);
            let year: i64 = today.get(..4)?.parse().ok()?;
            let this = format!("{year}/03/01");
            Some(if this <= today { this } else { format!("{}/03/01", year - 1) })
        }
        _ => None,
    }
}

impl SearchArea {
    /// The list shows this visit's search.
    fn owns(&self, w: &WindowModel) -> bool {
        self.prior.is_some() && self.session.is_some() && matches!((&w.view, &self.session), (View::Search(v), Some(q)) if v == q)
    }

    fn capture(&self, w: &WindowModel) -> Prior {
        // The area is detached while it runs: a saved search's rows are
        // here, any other view's in the mailbox.
        let thread = match self.query_of(&w.view) {
            Some(q) if self.results.contains_key(&q) => self.under(w, &q, &self.tab).get(w.cursor).map(|h| h.thread.clone()),
            _ => w.focused_thread(),
        };
        Prior {
            view: w.view.clone(),
            unread_only: w.unread_only,
            cursor: w.cursor,
            thread,
            scroll_top: w.scroll_top,
            selection: w.selection.clone(),
            stacked_open: w.stacked_open,
            focus: w.focus,
            back: w.back.clone(),
            forward: w.forward.clone(),
        }
    }

    fn restore(&mut self, w: &mut WindowModel, p: Prior) {
        w.view = p.view;
        w.unread_only = p.unread_only;
        w.scroll_top = p.scroll_top;
        w.selection = p.selection;
        w.stacked_open = p.stacked_open;
        w.back = p.back;
        w.forward = p.forward;
        w.search_preview = false;
        w.place_cursor(p.cursor, p.thread);
    }

    /// `/`, a click on the field, or "+ operator".
    pub(super) fn open(&mut self, w: &mut WindowModel, arg: Option<&str>) {
        if w.kind != WindowKind::Viewer {
            return; // only the main window has a search field
        }
        let already = w.focus == Pane::Search;
        if !self.owns(w) && !(already && self.prior.is_some()) {
            self.prior = Some(self.capture(w));
            self.session = None;
        }
        w.focus = Pane::Search;
        self.vocab = super::vocabulary(&w.shared.borrow().mailbox);
        self.offer_all = false;
        // Coming to a query already there: selected, so typing replaces it,
        // and no box until it is edited.
        self.dismissed = !already && !w.search.text.trim().is_empty();
        if !already && !w.search.text.is_empty() {
            let n = w.search.text.chars().count();
            w.search.select(0..n);
        }
        if arg == Some("operator") {
            let n = w.search.text.chars().count();
            w.search.set_cursor(n);
            if !w.search.text.is_empty() && !w.search.text.ends_with(' ') {
                w.search.insert(" ");
            }
            self.offer_all = true;
            self.dismissed = false;
        }
        self.seen = w.search.text.clone();
        self.pick = self.first_pick(w);
    }

    /// `Esc`: out of search, back to where it was entered.
    pub(super) fn close(&mut self, w: &mut WindowModel) {
        let mine = self.owns(w) || w.focus == Pane::Search;
        let shown = self.session.take();
        match self.prior.take().filter(|_| mine) {
            Some(p) => {
                let focus = if p.focus == Pane::Search { Pane::List } else { p.focus };
                self.restore(w, p);
                w.focus = focus;
            }
            None => {
                // A search with no way in on record (restored at launch).
                if self.unsaved_search(w) {
                    w.go(View::Inbox);
                }
                w.focus = Pane::List;
            }
        }
        if let Some(q) = shown {
            self.forget(&q);
        }
        self.current = None;
        self.error = None;
        self.pick = None;
        self.dismissed = false;
        self.offer_all = false;
        self.tab = ResultTab::All;
        self.seen.clear();
        w.search_preview = false;
        w.search = TextBuffer::default();
    }

    /// The view is a search that is not a saved one: `Esc` leaves it.
    pub(super) fn unsaved_search(&self, w: &WindowModel) -> bool {
        matches!(&w.view, View::Search(q) if self.owns(w) || self.saved.get(q).is_none())
    }

    /// Drop a half-typed query's results; one that was run keeps them.
    fn forget(&mut self, q: &str) {
        if self.recent.iter().any(|r| r == q) || self.saved.get(q).is_some() {
            return;
        }
        self.results.remove(q);
        self.merges.remove(q);
        self.timings.remove(q);
    }

    /// The highlighted row to start from: the newest recent search, but
    /// nothing while typing, so `Return` runs what was typed.
    fn first_pick(&self, w: &WindowModel) -> Option<usize> {
        (w.search.text.trim().is_empty() && !self.offer_all && !self.recent.is_empty()).then_some(0)
    }

    /// Notice an edit of the query. True when there was one.
    fn edited(&mut self, w: &WindowModel) -> bool {
        if self.seen == w.search.text {
            return false;
        }
        self.seen = w.search.text.clone();
        self.error = None;
        self.dismissed = false;
        self.offer_all = false;
        self.pick = self.first_pick(w);
        true
    }

    /// After every key, paste and click: the list follows the query.
    pub(super) fn follow(&mut self, w: &mut WindowModel) {
        if w.focus != Pane::Search {
            return self.settle(w);
        }
        if !self.edited(w) {
            return;
        }
        let q = w.search.text.trim().to_string();
        if q.is_empty() {
            // Nothing asked: the list search was entered from, behind the box.
            if self.owns(w) {
                if let Some(p) = self.prior.clone() {
                    self.restore(w, p);
                }
                self.current = None;
                if let Some(q) = self.session.take() {
                    self.forget(&q);
                }
            }
            return;
        }
        if self.owns(w) && self.session.as_deref() == Some(q.as_str()) {
            return; // only spaces changed
        }
        // A half-written query (`subject:`) keeps the last results.
        if matches!(query::parse(&q), Ok(Some(_))) {
            self.show(w, &q, true);
            live::start(self, w, &q, &q, SERVER_PAUSE);
        }
    }

    /// Out of the field: the results stand as they are, and the field shows
    /// the list's query, or nothing when the list is no search.
    pub(crate) fn settle(&mut self, w: &mut WindowModel) {
        if w.focus == Pane::Search || w.kind != WindowKind::Viewer {
            return;
        }
        if self.owns(w) {
            // Left for a result: a search made, as `Return` makes one.
            w.search_preview = false;
            if let Some(q) = self.session.clone().filter(|q| self.recent.first() != Some(q)) {
                self.remember(&q);
            }
        } else {
            self.prior = None;
            self.session = None;
            w.search_preview = false;
        }
        let want = self.query_of(&w.view).unwrap_or_default();
        if w.search.text != want {
            w.search = TextBuffer::new(&want);
        }
        self.seen = want;
    }

    /// Put `q`'s results in the list. Queries typed one after another take
    /// one place in the history, not one per key.
    fn show(&mut self, w: &mut WindowModel, q: &str, preview: bool) {
        let first = !self.owns(w);
        if first && self.prior.is_none() {
            self.prior = Some(self.capture(w));
        }
        let old = self.session.replace(q.to_string()).filter(|o| o != q);
        let back = w.back.clone();
        w.go(View::Search(q.to_string()));
        if !first {
            w.back = back;
        }
        if let Some(o) = old {
            self.forget(&o);
        }
        self.tab = ResultTab::All;
        self.tell_rows(w);
        w.search_preview = preview;
        w.focus = if preview { Pane::Search } else { Pane::List };
    }

    /// `Return`: the highlighted row, else the query as typed.
    pub(super) fn run_query(&mut self, w: &mut WindowModel) {
        self.edited(w);
        if let Some(i) = self.pick.filter(|i| *i < self.items(w).len()) {
            return self.accept(w, i);
        }
        let text = w.search.text.trim().to_string();
        match query::parse(&text) {
            Ok(None) => {}
            Err(e) => {
                // Never sent (REQ-SRC-07); the field keeps focus with the error underlined.
                self.error = Some(e);
                self.dismissed = false;
                w.focus = Pane::Search;
            }
            Ok(Some(_)) => {
                self.error = None;
                self.pick = None;
                self.remember(&text);
                self.runs.push(text.clone());
                let shown = self.owns(w) && w.search_preview && self.session.as_deref() == Some(text.as_str());
                self.show(w, &text, false);
                let asked = shown && self.current.as_ref().is_some_and(|r| r.view == text && Instant::now() >= r.started);
                if !asked {
                    self.start_live(w, &text);
                }
            }
        }
    }

    /// The rows under the field: recent searches while it is empty, else
    /// what completes the word at the caret.
    pub fn items(&self, w: &WindowModel) -> Vec<Item> {
        let text = &w.search.text;
        if text.trim().is_empty() && !self.offer_all {
            let recent = |q: &String| Item { icon: "clock-4", label: q.clone(), kind: "Recent".into(), recent: true, from: 0, insert: q.clone() };
            return self.recent.iter().take(RECENT_MAX).map(recent).collect();
        }
        let typed = &text[..caret_byte(text, w.search.cursor)];
        let ends = text[typed.len()..].trim_start().is_empty();
        let found = if self.offer_all && (typed.is_empty() || typed.ends_with(' ')) { operators::every(typed.len()) } else { operators::suggest(typed, &self.vocab) };
        let (now, tz) = {
            let s = w.shared.borrow();
            (s.clock_ms(), s.tz_offset_min)
        };
        found
            .into_iter()
            // The word is already there in full: nothing to complete.
            .filter(|s| !typed[s.replace_from..].eq_ignore_ascii_case(&s.text))
            .take(SUGGESTIONS_MAX)
            .map(|s| {
                let op = typed[..s.replace_from].strip_suffix(':').and_then(|t| t.rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_').next()).and_then(|n| operators::operator(&n.to_ascii_lowercase()));
                let Some(op) = op else {
                    return Item { icon: "search", label: s.text.clone(), kind: "Operator".into(), recent: false, from: s.replace_from, insert: s.text };
                };
                let date = (op.kind.as_deref() == Some("date")).then(|| resolve_date(&s.text, now, tz)).flatten();
                let (icon, kind) = match op.kind.as_deref() {
                    Some("address") => ("at-sign", "Address".to_string()),
                    Some("label") => ("layers", "Label".to_string()),
                    Some("account") => ("layers-2", "Account".to_string()),
                    Some("date") => ("calendar", date.clone().unwrap_or_else(|| "Date".into())),
                    _ => ("search", op.name.clone()),
                };
                let value = date.unwrap_or_else(|| s.text.clone());
                let value = if value.contains(char::is_whitespace) { format!("\"{value}\"") } else { value };
                // A finished term: on to the next word.
                let insert = if ends { format!("{value} ") } else { value };
                Item { icon, label: s.text, kind, recent: false, from: s.replace_from, insert }
            })
            .collect()
    }

    /// The box under the field is showing: never an empty one.
    pub fn box_open(&self, w: &WindowModel) -> bool {
        w.focus == Pane::Search
            && w.kind == WindowKind::Viewer
            && w.overlay.is_none()
            && w.dialog.is_none()
            && !self.dismissed
            && ((self.error.is_some() && !w.search.text.is_empty()) || !self.items(w).is_empty())
    }

    /// ↓ and ↑ in the field.
    pub(super) fn move_pick(&mut self, w: &WindowModel, down: bool) {
        self.edited(w);
        let items = self.items(w);
        if items.is_empty() {
            return;
        }
        let was_hidden = std::mem::take(&mut self.dismissed);
        self.pick = match self.pick.filter(|_| !was_hidden) {
            None if down => Some(0),
            None => None,
            Some(i) if down => Some((i + 1).min(items.len() - 1)),
            Some(0) => items[0].recent.then_some(0),
            Some(i) => Some(i - 1),
        };
        if let Some(i) = self.pick {
            self.scroll.scroll_to_item(i);
        }
    }

    /// Take row `i`: a recent search runs, a completion goes into the query.
    pub(super) fn accept(&mut self, w: &mut WindowModel, i: usize) {
        let Some(it) = self.items(w).into_iter().nth(i) else { return };
        self.pick = None;
        if it.recent {
            w.search = TextBuffer::new(&it.insert);
            self.seen = it.insert;
            return self.run_query(w);
        }
        w.focus = Pane::Search;
        let at = w.search.text[..it.from].chars().count();
        w.search.select(at..w.search.cursor);
        w.search.insert(&it.insert);
        self.follow(w);
    }

    /// A tab over the results.
    pub(super) fn set_tab(&mut self, w: &mut WindowModel, arg: &str) {
        self.tab = ResultTab::parse(arg);
        self.tell_rows(w);
        let v = w.view.clone();
        w.go(v);
    }

    /// Every result of `q` carries an attachment because the query says so.
    fn asks_for_attachments(q: &str) -> bool {
        let Ok(Some(n)) = query::parse(q) else { return false };
        // Only at the top level: inside an OR it is not every result's.
        let has = |n: &query::Node| (n.op() == Some("has") && n.text() == Some("attachment")) || n.op() == Some("filename");
        match &n {
            query::Node::And(v) => v.iter().any(has),
            other => has(other),
        }
    }

    /// The results of `q` under `tab`.
    pub fn under(&self, w: &WindowModel, q: &str, tab: &ResultTab) -> Vec<super::source::Hit> {
        let Some(list) = self.results.get(q) else { return vec![] };
        let all = *tab == ResultTab::Attachments && Self::asks_for_attachments(q);
        let s = w.shared.borrow();
        list.rows
            .iter()
            .filter(|h| match tab {
                ResultTab::All => true,
                ResultTab::Account(a) => &h.account == a,
                ResultTab::Attachments => all || s.mailbox.attachments.get(&h.message).is_some_and(|n| *n > 0),
            })
            .cloned()
            .collect()
    }

    /// The list column when a search shows no rows (D177, after the frame
    /// window-empty-loading-offline-states).
    pub fn empty_card(&self, w: &WindowModel) -> Option<EmptyCard> {
        let card = |kind, eyebrow: &str, title: &str, body: String| EmptyCard { kind, eyebrow: eyebrow.into(), title: title.into(), body, actions: vec![], footer: vec![] };
        let Some(q) = self.query_of(&w.view) else {
            // A query that cannot run yet, over an empty inbox.
            let typed = w.search.text.trim();
            let e = (w.focus == Pane::Search && !typed.is_empty()).then(|| query::parse(typed).err()).flatten()?;
            return Some(card(EmptyKind::NoResults, "SEARCH", "Finish the query", format!("“{typed}”: {}.", e.message)));
        };
        let s = w.shared.borrow();
        let chips = self.chips(&q);
        let n = if chips.is_empty() { s.mailbox.accounts.len() } else { chips.len() };
        let accounts = format!("{n} account{}", if n == 1 { "" } else { "s" });
        let leave = |to: &mut EmptyCard| to.actions.push(("Clear search".into(), w.key_for("fini.search.close"), "fini.search.close".into(), None));
        if chips.iter().any(|c| c.pending) {
            return Some(card(EmptyKind::Loading, "SEARCHING", "Searching…", format!("Looking in {accounts} for “{q}”.")));
        }
        let found = self.results.get(&q).map_or(0, |l| l.rows.len());
        if found > 0 {
            // Only the tab is empty.
            let mut c = card(EmptyKind::NoResults, "NO ATTACHMENTS", "No attachments", format!("Fini knows of no attachment in {found} result{}. Add has:attachment to ask the server.", if found == 1 { "" } else { "s" }));
            c.actions.push(("Show all results".into(), String::new(), "fini.search.tab".into(), Some("all".into())));
            return Some(c);
        }
        let failed: Vec<String> = chips
            .iter()
            .filter(|c| c.error)
            .map(|c| c.retry.as_ref().and_then(|id| s.mailbox.account(&AccountId::new(id.clone()))).map_or_else(|| c.account.clone(), |a| a.name()))
            .collect();
        let mut c = if s.mailbox.unreachable() {
            card(EmptyKind::Offline, "OFFLINE", "You're offline", format!("No mail on this Mac matches “{q}”. Search again when you reconnect to ask the server."))
        } else if !failed.is_empty() {
            let answered = n - failed.len();
            let rest = if answered == 0 { String::new() } else { format!(" The other {answered} had no match.") };
            card(EmptyKind::NoResults, "SEARCH FAILED", &format!("Couldn't search {}", failed.join(", ")), format!("“{q}” was not answered.{rest}"))
        } else {
            card(EmptyKind::NoResults, "NO RESULTS", "No matching mail", format!("Nothing in {accounts} matches “{q}”."))
        };
        leave(&mut c);
        Some(c)
    }

    /// Start the live search for the view's text (a query, or a saved
    /// search's name), and refresh an opened saved search's count.
    pub fn start_live(&mut self, w: &mut WindowModel, view_text: &str) {
        let q = self.saved.get(view_text).map(|s| s.query.clone()).unwrap_or_else(|| view_text.to_string());
        live::start(self, w, view_text, &q, Duration::ZERO);
        if self.saved.get(view_text).is_some() {
            live::refresh_count(self, view_text, saved::Trigger::Opened);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_words_become_dates_gmail_understands() {
        let now = 1_800_000_000_000; // 2027-01-15
        assert_eq!(resolve_date("yesterday", now, 0).as_deref(), Some("2027/01/14"));
        assert_eq!(resolve_date("last week", now, 0).as_deref(), Some("2027/01/08"));
        assert_eq!(resolve_date("march", now, 0).as_deref(), Some("2026/03/01"), "the last one, not one to come");
    }
}
