//! The mail the window shows: accounts, threads and their labels, the undo
//! stack and the offline queue. Built on fini-core's types.
//!
//! Until fini-triage's view models land this is fed by
//! [`crate::state::fixture`]; the inbox views only read [`Mailbox::rows`], so
//! swapping the source does not touch the views.

use fini_core::account::Account;
use fini_core::class::{class_of, thread_view_class, MailClass};
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::label::Label;
use fini_core::mail::{Message, Thread};
use fini_core::triage::{LabelDelta, TriageAction};
use fini_core::undo::{UndoEntry, UndoStack};
use fini_provider::accounts::AccountRegistry;
use fini_triage::ThreadKey;
use super::tracked::Tracked;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

/// An account's sync health as the window shows it (10 "States").
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Health {
    Ok,
    FirstSync { done: u32, total: u32 },
    AuthExpired,
    /// `detail` is the provider's own message ("Invalid label name"), shown and logged.
    ProviderError { status: u16, retry_in: u32, detail: String },
    /// Fini itself stopped while syncing the account (D214); no provider is to blame.
    Stopped,
    RateLimited { paused_for: u32 },
    Paused,
}

#[derive(Clone, Debug)]
pub struct AccountEntry {
    pub account: Account,
    /// The name the account is shown by, everywhere (D215).
    pub name: String,
    /// Index into the eight account colours (REQ-APP-08).
    pub color: usize,
    pub health: Health,
    /// Last successful sync, as shown ("09:14").
    pub last_sync: Option<String>,
    /// User labels, for the sidebar disclosure.
    pub labels: Vec<String>,
    pub trash: u32,
    pub spam: u32,
}

impl AccountEntry {
    pub fn id(&self) -> &AccountId {
        &self.account.id
    }
    /// The account's name ("Deverge", "Personal"), or its address while another
    /// account has the same name (`Settings::shown_names`).
    pub fn name(&self) -> String {
        self.name.clone()
    }
    /// [`name`](Self::name) for a sentence, a menu or a title: 40 characters at most.
    pub fn brief(&self) -> String {
        fini_core::account::brief_name(&self.name)
    }
    pub fn needs_reauth(&self) -> bool {
        self.health == Health::AuthExpired
    }
    pub fn unhealthy_line(&self) -> Option<String> {
        match &self.health {
            Health::AuthExpired => Some(format!("{}: sign-in expired", self.brief())),
            Health::ProviderError { status, .. } => Some(format!("{}: provider error ({status})", self.brief())),
            Health::Stopped => Some(format!("{}: error", self.brief())),
            Health::RateLimited { .. } => Some(format!("{}: rate limited", self.brief())),
            Health::Paused => Some(format!("{}: paused", self.brief())),
            _ => None,
        }
    }
}

/// Every list the window can show. Names and order are 03's (D36).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum View {
    Inbox,
    Important,
    Other,
    Notifications,
    Marketing,
    Screener,
    Starred,
    Snoozed,
    Muted,
    ScreenedOut,
    /// The Screener's Allowed tab: allowed senders, one row each (D171).
    Allowed,
    AgentDrafts,
    PossiblyCritical,
    /// The Critical lane: the band's threads as a list, opened from the
    /// band header or `G C` (window-critical-lane, D139).
    Critical,
    Drafts,
    Sent,
    AllMail,
    Outbox,
    Attachments,
    /// The accounts' calendars (REQ-WIN-28): no mail.
    Calendar,
    Search(String),
    Folder { account: AccountId, folder: String },
}

impl View {
    /// The label of the mail this view is about, if that is Trash or Spam.
    pub fn there(&self) -> Option<Label> {
        match self {
            View::Folder { folder, .. } if folder == "Trash" => Some(Label::Trash),
            View::Folder { folder, .. } if folder == "Spam" => Some(Label::Spam),
            _ => None,
        }
    }

    /// 03's sidebar views in order (Snoozed is hidden until snooze ships).
    /// Screened Out is the Screener's Blocked tab in the design frames, not a
    /// sidebar row (D136); Go › Screened Out still opens it. Every list is its
    /// own row, Agent drafts under the Screener: the sidebar is the only
    /// navigation (D169). Sent sits under Starred, with no count (D172).
    pub const SIDEBAR: [View; 10] = [
        View::Inbox,
        View::Important,
        View::Other,
        View::Notifications,
        View::Marketing,
        View::Screener,
        View::AgentDrafts,
        View::Starred,
        View::Sent,
        View::Muted,
    ];

    pub fn title(&self) -> String {
        match self {
            View::Inbox => "Inbox".into(),
            View::Important => "Important".into(),
            View::Other => "Other".into(),
            View::Notifications => "Notifications".into(),
            View::Marketing => "Marketing".into(),
            View::Screener => "Screener".into(),
            View::Starred => "Starred".into(),
            View::Snoozed => "Snoozed".into(),
            View::Muted => "Muted".into(),
            View::ScreenedOut => "Screened Out".into(),
            View::Allowed => "Allowed".into(),
            View::AgentDrafts => "Agent Drafts".into(),
            View::PossiblyCritical => "Possibly Critical".into(),
            View::Critical => "Critical".into(),
            View::Drafts => "Drafts".into(),
            View::Sent => "Sent".into(),
            View::AllMail => "All Mail".into(),
            View::Outbox => "Outbox".into(),
            View::Attachments => "Attachments".into(),
            View::Calendar => "Calendar".into(),
            View::Search(q) => q.clone(),
            View::Folder { folder, .. } => folder.clone(),
        }
    }

    /// The sidebar label: sub-views of Other are indented under it.
    pub fn sidebar_label(&self) -> String {
        self.title()
    }

    /// Inbox views carry the Critical band (03).
    pub fn is_inbox_view(&self) -> bool {
        matches!(self, View::Inbox | View::Important | View::Other | View::Notifications | View::Marketing | View::Screener)
    }

    /// The lists whose top bar is the All · Unread filter (D169): every list
    /// that is a sidebar row of mail. The Screener and the Critical lane
    /// keep their own tabs.
    pub fn has_read_filter(&self) -> bool {
        matches!(self, View::Inbox | View::Important | View::Other | View::Notifications | View::Marketing | View::AgentDrafts)
    }

    /// The go-to command for a view, if 09 has one.
    pub fn go_to_command(&self) -> Option<&'static str> {
        Some(match self {
            View::Inbox | View::Important => "fini.go_to.inbox",
            View::Other => "fini.go_to.other",
            View::Notifications => "fini.go_to.notifications",
            View::Marketing => "fini.go_to.marketing",
            View::Screener => "fini.go_to.screener",
            View::Starred => "fini.go_to.starred",
            View::Snoozed => "fini.go_to.snoozed",
            View::Muted => "fini.go_to.muted",
            View::ScreenedOut => "fini.go_to.screened_out",
            View::AgentDrafts => "fini.go_to.agent_drafts",
            View::PossiblyCritical => "fini.go_to.possibly_critical",
            View::Critical => "fini.go_to.critical",
            View::Drafts => "fini.go_to.drafts",
            View::Sent => "fini.go_to.sent",
            View::AllMail => "fini.go_to.all_mail",
            View::Outbox => "fini.go_to.outbox",
            View::Attachments => "fini.go_to.attachments",
            _ => return None,
        })
    }

    pub fn from_go_to(cmd: &str) -> Option<View> {
        Some(match cmd {
            "fini.go_to.inbox" => View::Inbox,
            "fini.go_to.other" => View::Other,
            "fini.go_to.notifications" => View::Notifications,
            "fini.go_to.marketing" => View::Marketing,
            "fini.go_to.screener" => View::Screener,
            "fini.go_to.starred" => View::Starred,
            "fini.go_to.snoozed" => View::Snoozed,
            "fini.go_to.muted" => View::Muted,
            "fini.go_to.screened_out" => View::ScreenedOut,
            "fini.go_to.agent_drafts" => View::AgentDrafts,
            "fini.go_to.possibly_critical" => View::PossiblyCritical,
            "fini.go_to.critical" => View::Critical,
            "fini.go_to.drafts" => View::Drafts,
            "fini.go_to.sent" => View::Sent,
            "fini.go_to.all_mail" => View::AllMail,
            "fini.go_to.outbox" => View::Outbox,
            "fini.go_to.attachments" => View::Attachments,
            _ => return None,
        })
    }

    /// The Screener's three tabs: New senders, Allowed and Blocked (D138,
    /// D171). Each list's cursor row carries the decision chips and keys.
    pub fn is_screener_tab(&self) -> bool {
        matches!(self, View::Screener | View::Allowed | View::ScreenedOut)
    }

    /// The 09 context the list takes in this view.
    pub fn list_context(&self) -> &'static str {
        match self {
            View::Screener | View::Allowed | View::ScreenedOut => "Screener",
            View::AgentDrafts => "AgentDrafts",
            View::Attachments => "AttachmentLibrary",
            View::Calendar => "Calendar",
            _ => "List",
        }
    }
}

/// A thread's class and which of the labels in [`bit`] its messages carry:
/// small, since one is kept for every thread.
#[derive(Clone, Copy, PartialEq)]
struct Facts {
    class: Option<MailClass>,
    labels: u16,
}

impl Facts {
    fn has(self, bit: u16) -> bool {
        self.labels & bit != 0
    }
}

const INBOX: u16 = 1;
const UNREAD: u16 = 1 << 1;
const SPAM: u16 = 1 << 5;
const TRASH: u16 = 1 << 6;
const AWAY: u16 = SPAM | TRASH;
const SCREENER: u16 = 1 << 9;

/// The bit of a label that a view or a number asks about; none for the others.
fn bit(l: &Label) -> Option<u16> {
    Some(match l {
        Label::Inbox => INBOX,
        Label::Unread => UNREAD,
        Label::Starred => 1 << 2,
        Label::Sent => 1 << 3,
        Label::Draft => 1 << 4,
        Label::Spam => SPAM,
        Label::Trash => TRASH,
        Label::Snoozed => 1 << 7,
        Label::Muted => 1 << 8,
        Label::Screener => SCREENER,
        Label::ScreenedOut => 1 << 10,
        _ => return None,
    })
}

/// What a kept list shows: its view and filter, and for an Unread filter's the
/// thread that stays though it is read.
type Listed<'a> = (&'a View, &'a [AccountId], Option<&'a Option<ThreadId>>);

/// Every kept list.
fn lists<'a>(
    rows: &'a mut HashMap<Shows, KeptRows>,
    unread: &'a mut HashMap<Shows, (Option<ThreadId>, KeptRows)>,
) -> impl Iterator<Item = (Listed<'a>, &'a mut Rc<Vec<Row>>)> {
    let all = rows.iter_mut().map(|((v, f), r)| ((v, &f[..], None), &mut r.rows));
    all.chain(unread.iter_mut().map(|((v, f), (keep, r))| ((v, &f[..], Some(&*keep)), &mut r.rows)))
}

/// Take a thread's rows out, in the band and below it, where `cmp` says it is.
fn take_out(rows: &mut Rc<Vec<Row>>, cmp: impl Fn(&Row) -> std::cmp::Ordering) {
    let band_ends = rows.partition_point(|r| r.critical_band);
    let (band, own) = rows.split_at(band_ends);
    let found = [own.binary_search_by(&cmp).ok().map(|p| band_ends + p), band.binary_search_by(&cmp).ok()];
    for p in found.into_iter().flatten() {
        Rc::make_mut(rows).remove(p);
    }
}

fn newest_first(a: &Thread, b: &Thread) -> std::cmp::Ordering {
    b.last_date_ms.cmp(&a.last_date_ms).then_with(|| a.id.cmp(&b.id))
}

/// A list's view and account filter.
type Shows = (View, Vec<AccountId>);

/// Lists and numbers worked out from the mail: they go through every thread,
/// and the window asks for them on every frame (REQ-USR-26 to REQ-USR-28).
/// When threads change and [`Changed`] names them, the lists are put right in
/// place; after any other change everything here is worked out again.
#[derive(Default)]
struct Kept {
    stamp: Option<Stamp>,
    sorted: Option<Rc<Vec<(usize, Facts)>>>,
    rows: HashMap<Shows, KeptRows>,
    /// The Unread filter's rows, with the thread that stays though it is read.
    unread_rows: HashMap<Shows, (Option<ThreadId>, KeptRows)>,
    counts: HashMap<Shows, (usize, usize)>,
    unread_counts: Option<(Vec<View>, Vec<AccountId>, Rc<UnreadCounts>)>,
}

/// A list, and whether anyone asked for it since the mail last changed: one
/// nobody looks at is not worth putting right.
struct KeptRows {
    rows: Rc<Vec<Row>>,
    asked: bool,
}

impl KeptRows {
    fn new(rows: &Rc<Vec<Row>>) -> KeptRows {
        KeptRows { rows: rows.clone(), asked: true }
    }

    fn ask(&mut self) -> Rc<Vec<Row>> {
        self.asked = true;
        self.rows.clone()
    }
}

/// Where a thread is in a list: newest first, then as the threads themselves
/// are ordered, so that a tie falls as the full sort leaves it.
type Place<'a> = (std::cmp::Reverse<i64>, &'a ThreadId, &'a AccountId);

/// The threads written to between two stamps, each with its date before, or
/// `None` for one that was not there.
struct Changed {
    from: Stamp,
    to: Stamp,
    was: BTreeMap<ThreadKey, Option<i64>>,
}

/// With more changed threads than this, working everything out again is as quick.
const IN_PLACE: usize = 32;

/// One row of the list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    pub thread: ThreadId,
    pub account: AccountId,
    /// In the Critical band at the top of an inbox view.
    pub critical_band: bool,
}

/// Where a triage change goes: the provider when online, the queue offline.
pub trait Provider {
    fn apply(&mut self, account: &AccountId, delta: &LabelDelta);
    fn reauthenticate(&mut self, account: &AccountId);
    fn save_draft(&mut self, account: &AccountId, body: &str);
}

/// A provider that records what it was asked to do (the app's default until
/// fini-sync is wired in, and the tests' observer).
#[derive(Default, Debug, Clone)]
pub struct RecordingProvider {
    pub applied: Vec<(AccountId, LabelDelta)>,
    pub reauth: Vec<AccountId>,
    pub drafts: Vec<(AccountId, String)>,
}

impl Provider for RecordingProvider {
    fn apply(&mut self, account: &AccountId, delta: &LabelDelta) {
        self.applied.push((account.clone(), delta.clone()));
    }
    fn reauthenticate(&mut self, account: &AccountId) {
        self.reauth.push(account.clone());
    }
    fn save_draft(&mut self, account: &AccountId, body: &str) {
        self.drafts.push((account.clone(), body.to_string()));
    }
}

/// A chip over the reader's subject ([`Mailbox::reader_chips`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReaderChip {
    Account { name: String, email: String, color: usize },
    Important,
    Starred { by: Option<String> },
}

/// One agent as the sidebar's Agents card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPresence {
    /// "Bob via MCP".
    pub name: String,
    /// Connected now (the green dot); a disconnected agent is still listed
    /// while it has actions to review.
    pub live: bool,
    /// What it did lately, in one or two lines.
    pub summary: String,
    /// Audit-log actions not yet reviewed ("Review 3 agent actions").
    pub to_review: usize,
}

#[derive(Default)]
pub struct Mailbox {
    pub accounts: Vec<AccountEntry>,
    pub threads: Tracked<Vec<Thread>>,
    pub messages: Tracked<super::messages::Messages>,
    /// Messages with attachments: count per message of real files only
    /// (REQ-ATT-40): no invites, inline images or cloud links.
    pub attachments: Tracked<BTreeMap<MessageId, u8>>,
    /// Messages carrying a calendar invite (`text/calendar`, `.ics`).
    pub invites: Tracked<BTreeSet<MessageId>>,
    pub saved_searches: Vec<String>,
    /// Mail can be reached: false while the user chose to be offline or no
    /// account can be reached.
    pub online: bool,
    /// The user chose Go Offline (REQ-MNU-09). Only the command changes it;
    /// what sync finds never does.
    pub offline_by_choice: bool,
    /// No account can be reached, as sync last found. Go Offline does not
    /// change it, so the window can tell the two apart (REQ-WIN-16).
    pub network_lost: bool,
    pub queue: Vec<(AccountId, LabelDelta)>,
    pub undo: UndoStack,
    pub redo: Vec<UndoEntry>,
    pub mcp_enabled: bool,
    pub agents_paused: bool,
    /// Agents connected over MCP, for the sidebar's Agents card and the
    /// footer's "MCP: 1 agent connected" (D135).
    pub agents: Vec<AgentPresence>,
    /// Allowed senders, by name, for the Screener's Allowed tab (D171).
    pub allowed: Tracked<Vec<fini_triage::AllowedSender>>,
    /// Senders waiting in the Screener per account, read or unread (D171).
    pub screener_waiting: BTreeMap<AccountId, usize>,
    /// The [`fini_triage::Triage::senders_rev`] those two were read at.
    pub senders_rev: Option<([u64; 3], u64)>,
    /// The [`fini_triage::Inbox::sent_rev`] the mail here was read at.
    pub sent_rev: Option<u64>,
    /// The hub's generation this mailbox holds, so that a change already
    /// mirrored is not mirrored again.
    pub generation: Option<u64>,
    /// What the mail and accounts here were mirrored from.
    shown: Option<crate::integration::mirror::Shown>,
    /// The stamp at the end of that mirror: any other, and the window changed its own copy.
    mirrored_at: Stamp,
    /// The same for what the stamp leaves out: `tags`, `attachments`, `invites`.
    mirrored_beside: [u64; 3],
    /// Threads the last mirror took from the model.
    taken: usize,
    /// Compose's Draft markers on it; `None` until they are put on.
    marks: Option<DraftMarks>,
    /// Whether a message whose Draft label was changed here was a draft before.
    drafts_were: BTreeMap<MessageId, bool>,
    /// A row's reason chip ("Contract", "Security", "Failed"), from the
    /// detector or pack that classed it (window-critical-lane, D139).
    pub tags: Tracked<BTreeMap<ThreadId, String>>,
    /// The Critical lane's Waiting on you and Done today counts (D139);
    /// zero until reply tracking and done history land (M2).
    pub critical_waiting: usize,
    pub critical_done_today: usize,
    /// Thread summaries to show above the messages (REQ-RDR-26; filled by
    /// agents in M2, by the design capture until then).
    pub summaries: BTreeMap<ThreadId, ThreadSummary>,
    /// Who starred a thread, when an agent did ("Starred by Bob").
    pub starred_by: BTreeMap<ThreadId, String>,
    /// Possibly-critical items in Screener and Other (REQ-TRI-39).
    pub possibly_critical: Tracked<BTreeSet<ThreadId>>,
    /// Messages Fini could not sort: they show in Important while they have no
    /// class (D220).
    pub unsorted: Tracked<BTreeSet<MessageId>>,
    pub provider: RecordingProvider,
    /// Changes the provider refused and Fini reverted ("Couldn't apply Mark
    /// as Read to 1 thread: the server refused it (403)"), newest last,
    /// mirrored from triage and shown as a banner until clicked (REQ-TRI-24).
    pub notices: Vec<String>,
    /// Account order and colours (REQ-PRV-26/27); `accounts` follows its order.
    pub registry: AccountRegistry,
    index: HashMap<ThreadId, usize>,
    /// Bumped by every change through `&mut self` and by [`Mailbox::touch`];
    /// part of the [`Stamp`] of what is kept.
    rev: std::cell::Cell<u64>,
    kept: std::cell::RefCell<Kept>,
    /// What to put right in `kept`; `None` when only working it out again will do.
    changed: std::cell::RefCell<Option<Changed>>,
    /// No thread or message id is here twice, so a change has one place.
    ids_once: bool,
    worked: std::cell::Cell<usize>,
    looked: std::cell::Cell<usize>,
}

impl Mailbox {
    /// The first thing a mirror fills in from the mail that differs from `other`.
    pub(crate) fn mail_differs(&self, other: &Mailbox) -> Option<&'static str> {
        [
            ("threads", *self.threads == *other.threads),
            ("messages", *self.messages == *other.messages),
            ("tags", *self.tags == *other.tags),
            ("possibly critical", *self.possibly_critical == *other.possibly_critical),
            ("unsorted", *self.unsorted == *other.unsorted),
            ("attachments", *self.attachments == *other.attachments),
            ("invites", *self.invites == *other.invites),
            ("index", self.index == other.index),
        ]
        .into_iter()
        .find(|(_, same)| !same)
        .map(|(what, _)| what)
    }

    /// Everything a mirror fills in, as text, to compare two mailboxes. Every
    /// field is named: a new one has to be added here or left out on purpose.
    #[cfg(test)]
    pub(crate) fn all_mirrored(&self) -> String {
        let Mailbox {
            accounts,
            threads,
            messages,
            attachments,
            invites,
            online,
            offline_by_choice,
            network_lost,
            allowed,
            screener_waiting,
            senders_rev,
            sent_rev,
            generation,
            shown,
            marks,
            tags,
            possibly_critical,
            unsorted,
            notices,
            registry,
            index,
            redo,
            // The window's own, or a mirror leaves them alone.
            saved_searches: _,
            queue: _,
            undo: _,
            mcp_enabled: _,
            agents_paused: _,
            agents: _,
            critical_waiting: _,
            critical_done_today: _,
            summaries: _,
            starred_by: _,
            provider: _,
            // What a message was before its marker changed: not something to show.
            drafts_were: _,
            // They count edits, and what was worked out from the fields above.
            mirrored_at: _,
            mirrored_beside: _,
            taken: _,
            rev: _,
            kept: _,
            changed: _,
            ids_once: _,
            worked: _,
            looked: _,
        } = self;
        let index: BTreeMap<_, _> = index.iter().collect();
        let mail = format!("{threads:#?}\n{messages:#?}\n{attachments:?}\n{invites:?}\n{tags:?}\n{possibly_critical:?}\n{unsorted:?}\n{index:?}");
        let rest = format!("{accounts:?}\n{online} {offline_by_choice} {network_lost}\n{allowed:?}\n{screener_waiting:?}\n{senders_rev:?} {sent_rev:?}\n{generation:?}");
        format!("{mail}\n{rest}\n{shown:?}\n{marks:?}\n{notices:?}\n{:?}\n{}", registry.ordered(), redo.len())
    }

    /// What a real launch starts with: no accounts, no mail, and online. Offline
    /// is a sync state, and with no account there is nothing to be offline from
    /// (the mirror agrees: no sync status counts as online).
    pub fn empty() -> Self {
        Mailbox { online: true, ..Default::default() }
    }
}

/// When what is kept is out of date: `rev`, then the threads, the messages, the
/// allowed senders and the possibly-critical set, each of which notices by
/// itself when it is written to.
type Stamp = [u64; 6];

/// Which messages compose says are drafts, and which are no more.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct DraftMarks {
    /// Draft messages replaced, sent, discarded or deleted here.
    pub ended: BTreeSet<MessageId>,
    /// Threads with a reply being written: their last message is marked.
    pub replies: BTreeSet<(AccountId, ThreadId)>,
}

/// Unread counts for the sidebar (REQ-TRI-28), from [`Mailbox::unread_counts`].
#[derive(Default, Debug, Clone, PartialEq)]
pub struct UnreadCounts {
    /// Inbox counts its Critical band; every other view only its own rows.
    pub views: HashMap<View, usize>,
    /// Per account, ignoring the filter: its Inbox (band included) plus Other.
    pub accounts: HashMap<AccountId, usize>,
}

impl Mailbox {
    /// Mark the mailbox changed after writing its fields directly (labels on
    /// a message, the possibly-critical set), so cached rows are rebuilt.
    pub fn touch(&self) {
        self.rev.set(self.rev.get() + 1);
    }

    /// The hub was just mirrored into this mailbox.
    pub(crate) fn mirrored(&mut self, from: crate::integration::mirror::Shown) {
        self.shown = Some(from);
        self.marks = None;
        self.named();
        self.mirrored_at = self.stamp();
        self.mirrored_beside = self.beside();
    }

    /// Threads are about to be written to, each named with [`Self::name`] first,
    /// until [`Self::named`]. Only on what a mirror left here.
    pub(crate) fn name_changes(&mut self) {
        let now = self.stamp();
        let changed = self.changed.get_mut();
        if !self.ids_once || self.mirrored_at != now {
            *changed = None;
        } else if changed.as_ref().is_none_or(|c| c.to != now) {
            *changed = Some(Changed { from: now, to: now, was: BTreeMap::new() });
        }
    }

    /// Thread `k` is about to change.
    pub(crate) fn name(&mut self, k: &ThreadKey) {
        let date = self.at(&k.account, &k.thread).map(|i| self.threads[i].last_date_ms);
        let changed = self.changed.get_mut();
        if let Some(c) = changed {
            c.was.entry(k.clone()).or_insert(date);
            if c.was.len() > IN_PLACE {
                *changed = None;
            }
        }
    }

    /// Every change since [`Self::name_changes`] was named.
    fn named(&mut self) {
        let now = self.stamp();
        if let Some(c) = self.changed.get_mut() {
            c.to = now;
        }
    }

    /// Changes were made that nobody can name.
    pub(crate) fn took_everything(&mut self) {
        *self.changed.get_mut() = None;
        self.ids_once = self.index.len() == self.threads.len() && self.threads.iter().map(|t| t.messages.len()).sum::<usize>() == self.messages.len();
    }

    /// Where a thread is in `threads`, which a mirror leaves in this order.
    fn at(&self, account: &AccountId, thread: &ThreadId) -> Option<usize> {
        self.threads.binary_search_by(|t| (&t.account_id, &t.id).cmp(&(account, thread))).ok()
    }

    fn beside(&self) -> [u64; 3] {
        [self.tags.rev(), self.attachments.rev(), self.invites.rev()]
    }

    /// What the mail here was mirrored from, if nothing but compose's Draft
    /// markers was written to it since.
    pub(crate) fn untouched(&self) -> Option<&crate::integration::mirror::Shown> {
        self.shown.as_ref().filter(|_| self.mirrored_at == self.stamp() && self.mirrored_beside == self.beside())
    }

    /// The messages compose's Draft markers are on.
    pub(crate) fn marked(&self) -> Vec<MessageId> {
        let Some(marks) = &self.marks else { return vec![] };
        let last = |(a, t): &(AccountId, ThreadId)| self.thread(t).filter(|t| t.account_id == *a)?.messages.last().cloned();
        marks.ended.iter().cloned().chain(marks.replies.iter().filter_map(last)).collect()
    }

    /// How many threads the last mirror took from the model: all of them, or
    /// only those that changed.
    pub fn threads_taken(&self) -> usize {
        self.taken
    }

    pub(crate) fn took(&mut self, threads: usize) {
        self.taken = threads;
    }

    /// Put compose's Draft markers on messages just taken from the hub.
    pub(crate) fn mark_drafts(&mut self, marks: DraftMarks) {
        // Other markers than the ones here can't be exchanged in place: the
        // mailbox then counts as changed, and the next mirror starts afresh.
        let clean = self.mirrored_at == self.stamp() && self.marks.as_ref().is_none_or(|m| *m == marks);
        self.name_changes();
        for id in &marks.ended {
            if let Some(m) = self.messages.get(id) {
                self.name(&ThreadKey { account: m.account_id.clone(), thread: m.thread_id.clone() });
            }
            self.set_draft_label(id, false);
        }
        for (account, t) in &marks.replies {
            let Some(last) = self.thread(t).filter(|t| t.account_id == *account).and_then(|t| t.messages.last().cloned()) else { continue };
            self.name(&ThreadKey { account: account.clone(), thread: t.clone() });
            self.set_draft_label(&last, true);
        }
        self.touch();
        self.named();
        if clean {
            self.marks = Some(marks);
            self.mirrored_at = self.stamp();
        }
    }

    /// Mark message `id` as a draft, or no more: the marker of a reply saved
    /// here sits on the conversation's last message, whatever that is.
    pub(crate) fn set_draft_label(&mut self, id: &MessageId, on: bool) {
        let Some(m) = self.messages.get_mut(id) else { return };
        let was = if on { !m.labels.insert(Label::Draft) } else { m.labels.remove(&Label::Draft) };
        if was != on {
            self.drafts_were.entry(id.clone()).or_insert(was);
        }
    }

    /// Whether `m` itself is a draft, also one that ended here a moment ago.
    fn is_draft(&self, m: &Message) -> bool {
        !m.labels.contains(&Label::Sent) && self.drafts_were.get(&m.id).copied().unwrap_or_else(|| m.labels.contains(&Label::Draft))
    }

    /// The newest message that is not a draft: the one Reply, Forward and the
    /// commands about a sender act on (decisions.md D241).
    pub fn newest_mail(&self, id: &ThreadId) -> Option<&Message> {
        self.newest_mail_in(id, None)
    }

    /// [`Mailbox::newest_mail`] in the view of Trash or Spam (`there`).
    pub fn newest_mail_in(&self, id: &ThreadId, there: Option<Label>) -> Option<&Message> {
        self.no_drafts(id, there).into_iter().max_by_key(|m| m.date_ms)
    }

    fn no_drafts(&self, id: &ThreadId, there: Option<Label>) -> Vec<&Message> {
        Self::counting(self.thread_messages(id).into_iter().filter(|m| !self.is_draft(m)).collect(), there)
    }

    /// The message whose sender Copy Sender Address means: as for the commands
    /// that decide about one (D243), else the newest that is not a draft.
    pub fn sender_mail(&self, id: &ThreadId, there: Option<Label>) -> Option<&Message> {
        let own = |email: &str| self.accounts.iter().any(|a| a.account.email.trim().eq_ignore_ascii_case(email));
        fini_core::mail::sender_mail(self.no_drafts(id, there.clone()), own).or_else(|| self.newest_mail_in(id, there))
    }

    /// The message a conversation shows its name and text from, in `view` and
    /// wherever it is spoken, marked or titled there (decisions.md D244): the
    /// newest that counts and is not a draft. In Trash and Spam the newest mail
    /// there; in Drafts the draft; in the Screener's lists the mail whose sender
    /// Allow and Block mean.
    pub fn shown_mail(&self, view: &View, id: &ThreadId) -> Option<&Message> {
        let mail = match view {
            _ if view.there().is_some() => self.newest_mail_in(id, view.there()),
            View::Drafts => None,
            View::Folder { folder, .. } if folder == "Drafts" => None,
            View::Screener | View::ScreenedOut => self.sender_mail(id, None),
            _ => self.newest_mail(id),
        };
        mail.or_else(|| self.latest(id))
    }

    /// [`Mailbox::shown_mail`] for a row: one in the Critical band is not the
    /// Screener's, whatever view it stands in.
    pub fn row_mail(&self, view: &View, row: &Row) -> Option<&Message> {
        self.shown_mail(if row.critical_band && matches!(view, View::Screener | View::ScreenedOut) { &View::Critical } else { view }, &row.thread)
    }

    /// This mailbox is what a mirror of `now` would make it.
    pub(crate) fn is_mirror_of(&self, now: &crate::integration::mirror::Shown, marks: &DraftMarks) -> bool {
        self.shown.as_ref() == Some(now) && self.marks.as_ref() == Some(marks) && self.mirrored_at == self.stamp()
    }

    fn stamp(&self) -> Stamp {
        [self.rev.get(), self.threads.rev(), self.messages.rev(), self.allowed.rev(), self.possibly_critical.rev(), self.unsorted.rev()]
    }

    /// Rebuild the thread index and re-sort accounts into registry order,
    /// taking each account's colour from the registry.
    pub fn reindex(&mut self) {
        self.index_threads();
        self.arrange_accounts();
    }

    /// Note where each thread is, after one came, went or changed places.
    pub(crate) fn index_threads(&mut self) {
        self.touch();
        self.index = self.threads.iter().enumerate().map(|(i, t)| (t.id.clone(), i)).collect();
    }

    /// Accounts in registry order, each with its colour from the registry.
    pub(crate) fn arrange_accounts(&mut self) {
        self.touch();
        let order: Vec<AccountId> = self.registry.ordered().iter().map(|a| a.id.clone()).collect();
        self.accounts.sort_by_key(|a| order.iter().position(|o| o == a.id()).unwrap_or(usize::MAX));
        for a in &mut self.accounts {
            if let Some(r) = self.registry.get(&a.account.id) {
                a.color = (r.colour.number() - 1) as usize;
            }
        }
    }

    /// Move an account to a 1-based position (Settings drag, REQ-PRV-27).
    pub fn move_account(&mut self, id: &AccountId, position: usize) -> bool {
        self.touch();
        let ok = self.registry.move_to(id, position).is_ok();
        self.reindex();
        ok
    }

    pub fn account(&self, id: &AccountId) -> Option<&AccountEntry> {
        self.accounts.iter().find(|a| a.id() == id)
    }

    pub fn account_mut(&mut self, id: &AccountId) -> Option<&mut AccountEntry> {
        self.touch();
        self.accounts.iter_mut().find(|a| a.id() == id)
    }

    pub fn account_at(&self, position: usize) -> Option<&AccountEntry> {
        self.accounts.get(position)
    }

    pub fn thread(&self, id: &ThreadId) -> Option<&Thread> {
        match self.index.get(id) {
            Some(&i) if self.threads.get(i).is_some_and(|t| &t.id == id) => self.threads.get(i),
            _ => self.threads.iter().find(|t| &t.id == id),
        }
    }

    pub fn thread_messages(&self, id: &ThreadId) -> Vec<&Message> {
        self.thread(id).map(|t| t.messages.iter().filter_map(|m| self.messages.get(m)).collect()).unwrap_or_default()
    }

    /// The newest message that counts, drafts included.
    pub fn latest(&self, id: &ThreadId) -> Option<&Message> {
        Self::counting(self.thread_messages(id), None).into_iter().max_by_key(|m| m.date_ms)
    }

    /// Those of a conversation's messages that count, in the view of Trash or
    /// Spam (`there`) or in any other (decisions.md D249).
    fn counting(mut mail: Vec<&Message>, there: Option<Label>) -> Vec<&Message> {
        let counts = fini_core::mail::Counts::of(mail.iter().copied(), there);
        mail.retain(|m| counts.has(m));
        mail
    }

    fn has(&self, id: &ThreadId, l: &Label) -> bool {
        self.thread_messages(id).iter().any(|m| m.labels.contains(l))
    }

    pub fn in_inbox(&self, id: &ThreadId) -> bool {
        self.thread(id).is_some_and(|t| self.facts(t).has(INBOX))
    }
    /// All of the conversation is in Trash or Spam.
    pub fn is_away(&self, id: &ThreadId) -> bool {
        self.thread_messages(id).iter().all(|m| m.is_away())
    }
    /// Gmail's own Important label (the reader's "Important" chip, D134).
    pub fn is_important(&self, id: &ThreadId) -> bool {
        self.has(id, &Label::Important)
    }
    /// The chips over the reader's subject, in order (the "Message Header"
    /// frame, D134): the account by name with its address as the tooltip
    /// (D158); Important when Fini classes the thread Important, the class
    /// that splits Important from Other, never Gmail's IMPORTANT marker, which
    /// Gmail sets on most mail; Starred, or "Starred by Bob".
    pub fn reader_chips(&self, id: &ThreadId) -> Vec<ReaderChip> {
        let Some(t) = self.thread(id) else { return vec![] };
        let mut out = vec![];
        if let Some(a) = self.account(&t.account_id) {
            out.push(ReaderChip::Account { name: a.name(), email: a.account.email.clone(), color: a.color });
        }
        if self.display_class(id) == MailClass::Important {
            out.push(ReaderChip::Important);
        }
        if self.is_starred(id) {
            out.push(ReaderChip::Starred { by: self.starred_by.get(id).cloned() });
        }
        out
    }
    pub fn is_starred(&self, id: &ThreadId) -> bool {
        self.has(id, &Label::Starred)
    }
    pub fn is_unread(&self, id: &ThreadId) -> bool {
        let mail = self.thread_messages(id);
        let counts = fini_core::mail::Counts::of(mail.iter().copied(), None);
        mail.iter().any(|m| m.is_unread() && counts.has(m))
    }
    pub fn is_muted(&self, id: &ThreadId) -> bool {
        self.has(id, &Label::Muted)
    }

    /// The class a thread is listed under (03 REQ-TRI-43), if in the inbox.
    pub fn class(&self, id: &ThreadId) -> Option<MailClass> {
        let t = self.thread(id)?;
        thread_view_class(t.class_override, self.thread_messages(id), |m| self.unsorted.contains(&m.id))
    }

    /// The class for display even when done.
    pub fn display_class(&self, id: &ThreadId) -> MailClass {
        self.class(id)
            .or_else(|| self.newest_mail(id).and_then(|m| class_of(&m.labels)))
            .unwrap_or(MailClass::Notification)
    }

    pub fn attachment_count(&self, id: &ThreadId) -> u8 {
        self.newest_mail(id).and_then(|m| self.attachments.get(&m.id)).copied().unwrap_or(0)
    }

    /// Whether any message of the thread carries a file: the row's paperclip (REQ-ATT-40).
    pub fn thread_has_files(&self, id: &ThreadId) -> bool {
        self.thread(id).is_some_and(|t| t.messages.iter().any(|m| self.attachments.get(m).is_some_and(|n| *n > 0)))
    }

    /// Whether any message of the thread carries a calendar invite: the row's calendar icon.
    pub fn thread_has_invite(&self, id: &ThreadId) -> bool {
        self.thread(id).is_some_and(|t| t.messages.iter().any(|m| self.invites.contains(m)))
    }

    pub fn recipient_count(&self, id: &ThreadId) -> usize {
        self.newest_mail(id).map(|m| m.to.len() + m.cc.len()).unwrap_or(0)
    }

    /// Unhandled Critical threads across every view and account (REQ-WIN-03).
    /// The thread is waiting in the Screener: nobody has screened its sender
    /// in yet. The Critical band marks these "New sender", since urgent mail
    /// from a stranger is how phishing looks.
    pub fn awaiting_screen(&self, t: &ThreadId) -> bool {
        self.thread(t).is_some_and(|t| self.facts(t).has(SCREENER))
    }

    pub fn critical_count(&self) -> usize {
        self.threads.iter().filter(|t| self.class(&t.id) == Some(MailClass::Critical)).count()
    }

    fn passes_filter(filter: &[AccountId], a: &AccountId) -> bool {
        filter.is_empty() || filter.contains(a)
    }

    /// What one pass over a thread's messages tells the list.
    fn facts(&self, t: &Thread) -> Facts {
        let msgs: Vec<&Message> = t.messages.iter().filter_map(|m| self.messages.get(m)).collect();
        let class = thread_view_class(t.class_override, msgs.iter().copied(), |m| self.unsorted.contains(&m.id));
        // Of the messages in Trash or Spam, and of the others.
        let (mut away, mut here, mut any_here) = (0, 0, false);
        for m in &msgs {
            let bits = m.labels.iter().filter_map(bit).fold(0, |all, b| all | b);
            if bits & AWAY != 0 {
                away |= bits;
            } else {
                here |= bits;
                any_here = true;
            }
        }
        // Whether it is unread, in the inbox or waiting in the Screener: by the
        // messages that count (D249).
        let labels = if any_here { here | away & !(UNREAD | INBOX | SCREENER) } else { away };
        Facts { class, labels }
    }

    /// Unread threads in a view's list, under an account filter: the
    /// count on the list's Unread filter (D169). Band rows are the band's,
    /// not the list's, and are not counted.
    pub fn unread_in(&self, view: &View, filter: &[AccountId]) -> usize {
        self.counts(view, filter).1
    }

    /// Does a thread belong in `view` (ignoring the Critical band)?
    pub fn belongs(&self, view: &View, id: &ThreadId) -> bool {
        let Some(t) = self.thread(id) else { return false };
        let f = self.facts(t);
        self.belongs_with(view, t, &f)
    }

    fn belongs_with(&self, view: &View, t: &Thread, f: &Facts) -> bool {
        let id = &t.id;
        let class = f.class;
        let has = |l: &Label| match bit(l) {
            Some(b) => f.has(b),
            None => t.messages.iter().filter_map(|m| self.messages.get(m)).any(|m| m.labels.contains(l)),
        };
        let screener = has(&Label::Screener);
        match view {
            View::Inbox | View::Important => class == Some(MailClass::Important) && !screener,
            View::Other => matches!(class, Some(MailClass::Notification | MailClass::Marketing)) && !screener,
            View::Notifications => class == Some(MailClass::Notification) && !screener,
            View::Marketing => class == Some(MailClass::Marketing) && !screener,
            View::Screener => screener && has(&Label::Inbox),
            View::Starred => has(&Label::Starred),
            View::Muted => has(&Label::Muted),
            View::ScreenedOut => has(&Label::ScreenedOut),
            View::Snoozed => has(&Label::Snoozed),
            View::PossiblyCritical => self.possibly_critical.contains(id),
            View::Critical => class == Some(MailClass::Critical),
            View::Sent => has(&Label::Sent),
            View::Drafts => has(&Label::Draft),
            View::AllMail => true,
            View::Folder { account, folder } => {
                &t.account_id == account
                    && match folder.as_str() {
                        "Sent" => has(&Label::Sent),
                        "Drafts" => has(&Label::Draft),
                        "All Mail" => true,
                        "Spam" => has(&Label::Spam),
                        "Trash" => has(&Label::Trash),
                        other => has(&Label::User(other.to_string())),
                    }
            }
            View::Search(q) => self.matches_query(t, &q.to_lowercase()),
            View::Allowed | View::AgentDrafts | View::Outbox | View::Attachments | View::Calendar => false,
        }
    }

    /// Local search: subject, or a message's sender name or address
    /// (REQ-USR-28 searches "for a sender's name"). `q` is in lower case.
    fn matches_query(&self, t: &Thread, q: &str) -> bool {
        t.subject.to_lowercase().contains(q)
            || t.messages
                .iter()
                .filter_map(|m| self.messages.get(m))
                .any(|m| m.from.email.to_lowercase().contains(q) || m.from.name.as_deref().is_some_and(|n| n.to_lowercase().contains(q)))
    }

    /// The rows of a view under an account filter, newest first, with the
    /// Critical band on top of inbox views.
    pub fn rows(&self, view: &View, filter: &[AccountId]) -> Vec<Row> {
        (*self.rows_shared(view, filter)).clone()
    }

    /// [`Mailbox::rows`] without the copy, cached until the mailbox changes.
    pub fn rows_shared(&self, view: &View, filter: &[AccountId]) -> Rc<Vec<Row>> {
        let key = (view.clone(), filter.to_vec());
        let kept = self.kept().rows.get_mut(&key).map(KeptRows::ask);
        kept.unwrap_or_else(|| {
            self.count_work();
            let rows = Rc::new(self.compute_rows(view, filter, || self.sorted()));
            self.kept().rows.insert(key, KeptRows::new(&rows));
            rows
        })
    }

    /// The rows the Unread filter leaves: the band, the unread threads and
    /// `keep`, read or not (D169).
    pub fn unread_rows(&self, view: &View, filter: &[AccountId], keep: Option<&ThreadId>) -> Rc<Vec<Row>> {
        let key = (view.clone(), filter.to_vec());
        // An unread thread stays anyway, so moving over one changes nothing.
        let keep = keep.filter(|t| !self.is_unread(t));
        let kept = self.kept().unread_rows.get_mut(&key).filter(|(k, _)| k.as_ref() == keep).map(|(_, rows)| rows.ask());
        kept.unwrap_or_else(|| {
            self.count_work();
            let all = self.rows_shared(view, filter);
            let other = self.kept().unread_rows.remove(&key);
            let rows = match other {
                Some((was, r)) => self.keep_instead(r.rows, &all, was.as_ref(), keep),
                None => Rc::new(self.only_unread(&all, keep)),
            };
            self.kept().unread_rows.insert(key, (keep.cloned(), KeptRows::new(&rows)));
            rows
        })
    }

    /// [`Self::only_unread`] of `all` with another thread kept: the cursor moved.
    fn keep_instead(&self, mut rows: Rc<Vec<Row>>, all: &[Row], was: Option<&ThreadId>, keep: Option<&ThreadId>) -> Rc<Vec<Row>> {
        let list = Rc::make_mut(&mut rows);
        if let Some(was) = was.filter(|t| !self.is_unread(t)) {
            list.retain(|r| r.critical_band || r.thread != *was);
        }
        if let Some(keep) = keep {
            // `list` is `all` with rows left out: the kept one goes in after
            // as many as come before it.
            let mut at = 0;
            for r in all {
                if list.get(at) == Some(r) {
                    at += 1;
                } else if r.thread == *keep {
                    list.insert(at, r.clone());
                    at += 1;
                }
            }
        }
        #[cfg(debug_assertions)]
        if self.messages.len() <= 400 {
            assert_eq!(*list, self.only_unread(all, keep), "the unread rows with another thread kept");
        }
        rows
    }

    fn only_unread(&self, rows: &[Row], keep: Option<&ThreadId>) -> Vec<Row> {
        rows.iter().filter(|r| r.critical_band || self.is_unread(&r.thread) || Some(&r.thread) == keep).cloned().collect()
    }

    fn compute_rows(&self, view: &View, filter: &[AccountId], sorted: impl FnOnce() -> Rc<Vec<(usize, Facts)>>) -> Vec<Row> {
        if *view == View::Allowed {
            // One row per sender, not per thread: its id names the sender.
            return self
                .allowed
                .iter()
                .filter(|a| Self::passes_filter(filter, &a.account))
                .map(|a| Row { thread: allowed_row_id(&a.key), account: a.account.clone(), critical_band: false })
                .collect();
        }
        if let View::Search(q) = view {
            // Every match is a row: a search asks nothing of a thread's class
            // or labels (REQ-USR-28), so it doesn't work them out either.
            let q = q.to_lowercase();
            let mut threads: Vec<&Thread> = self.threads.iter().filter(|t| Self::passes_filter(filter, &t.account_id) && self.matches_query(t, &q)).collect();
            threads.sort_by(|a, b| newest_first(a, b));
            return threads.iter().map(|t| Row { thread: t.id.clone(), account: t.account_id.clone(), critical_band: false }).collect();
        }
        let row = |t: &Thread, critical_band| Row { thread: t.id.clone(), account: t.account_id.clone(), critical_band };
        let (mut out, mut own) = (Vec::new(), Vec::new());
        for (i, f) in sorted().iter() {
            let t = &self.threads[*i];
            if !Self::passes_filter(filter, &t.account_id) {
                continue;
            }
            if view.is_inbox_view() && f.class == Some(MailClass::Critical) {
                out.push(row(t, true));
            }
            if self.belongs_with(view, t, f) {
                own.push(row(t, false));
            }
        }
        out.append(&mut own);
        out
    }

    /// Every thread's place in `threads`, newest first, with its facts.
    fn sorted(&self) -> Rc<Vec<(usize, Facts)>> {
        let kept = self.kept().sorted.clone();
        kept.unwrap_or_else(|| {
            self.count_work();
            let sorted = Rc::new(self.compute_sorted());
            self.looked.set(self.looked.get() + sorted.len());
            self.kept().sorted = Some(sorted.clone());
            sorted
        })
    }

    fn compute_sorted(&self) -> Vec<(usize, Facts)> {
        let mut order: Vec<usize> = (0..self.threads.len()).collect();
        order.sort_by(|a, b| newest_first(&self.threads[*a], &self.threads[*b]));
        order.into_iter().map(|i| (i, self.facts(&self.threads[i]))).collect()
    }

    /// What is kept from the mail as it is now. The one place that puts kept
    /// lists right or throws them away, whenever the stamp differs.
    fn kept(&self) -> std::cell::RefMut<'_, Kept> {
        let mut kept = self.kept.borrow_mut();
        let stamp = self.stamp();
        if kept.stamp != Some(stamp) {
            let changed = self.changed.take().filter(|c| kept.stamp == Some(c.from) && c.to == stamp);
            if !changed.is_some_and(|c| self.put_right(&mut kept, &c)) {
                *kept = Kept::default();
            }
            kept.stamp = Some(stamp);
            #[cfg(debug_assertions)]
            self.check_kept(&kept);
        }
        kept
    }

    /// Move the changed threads to their places in the kept lists. `false`
    /// when that can't be done; the lists may then be half right.
    fn put_right(&self, kept: &mut Kept, c: &Changed) -> bool {
        // Quick to work out from the lists again, or not worth it.
        kept.counts.clear();
        kept.unread_counts = None;
        let same_allowed = c.from[3] == c.to[3];
        let stays = |(view, _): &Shows, r: &mut KeptRows| {
            std::mem::take(&mut r.asked) && (*view != View::Allowed || same_allowed)
        };
        kept.rows.retain(|k, r| stays(k, r));
        kept.unread_rows.retain(|k, (_, r)| stays(k, r));
        // The lists come from `sorted`: without it there are none.
        let Some(sorted) = kept.sorted.as_mut().map(Rc::make_mut) else {
            kept.rows.clear();
            kept.unread_rows.clear();
            return true;
        };

        let mut now = Vec::new();
        for (k, was) in &c.was {
            match self.at(&k.account, &k.thread) {
                Some(i) => now.push((i, k, *was)),
                None if was.is_none() => {}
                None => return false,
            }
        }
        // New threads moved the others along. `now` is in the threads' order.
        let new: Vec<usize> = now.iter().filter(|(_, _, was)| was.is_none()).map(|(i, ..)| *i).collect();
        if !new.is_empty() {
            for (i, _) in sorted.iter_mut() {
                for n in &new {
                    if *i >= *n {
                        *i += 1;
                    }
                }
            }
        }

        // First every changed thread comes out of the place its old date gave
        // it, while all the others are still where they were.
        let date = |i: usize| {
            let t = &self.threads[i];
            now.binary_search_by_key(&i, |(i, ..)| *i).ok().and_then(|n| now[n].2).unwrap_or(t.last_date_ms)
        };
        for (_, k, was) in &now {
            let Some(was) = was else { continue };
            let old: Place = (std::cmp::Reverse(*was), &k.thread, &k.account);
            let place = |i: usize| -> Place { (std::cmp::Reverse(date(i)), &self.threads[i].id, &self.threads[i].account_id) };
            let Ok(p) = sorted.binary_search_by(|(i, _)| place(*i).cmp(&old)) else { return false };
            sorted.remove(p);
            for (_, rows) in lists(&mut kept.rows, &mut kept.unread_rows) {
                // The Allowed list's rows are senders, so nothing is found there.
                take_out(rows, |r| self.at(&r.account, &r.thread).map_or(std::cmp::Ordering::Less, |i| place(i).cmp(&old)));
            }
        }

        // Then each goes in where it belongs now.
        for (i, k, _) in &now {
            let t = &self.threads[*i];
            let f = self.facts(t);
            self.looked.set(self.looked.get() + 1);
            let place = |i: usize| -> Place { (std::cmp::Reverse(self.threads[i].last_date_ms), &self.threads[i].id, &self.threads[i].account_id) };
            let here = place(*i);
            let p = sorted.partition_point(|(i, _)| place(*i) < here);
            sorted.insert(p, (*i, f));
            let before = |r: &Row| self.at(&r.account, &r.thread).is_some_and(|i| place(i) < here);
            for ((view, filter, only), rows) in lists(&mut kept.rows, &mut kept.unread_rows) {
                if *view == View::Allowed || !Self::passes_filter(filter, &t.account_id) {
                    continue;
                }
                let band = view.is_inbox_view() && f.class == Some(MailClass::Critical);
                let own = self.belongs_with(view, t, &f) && only.is_none_or(|keep| f.has(UNREAD) || keep.as_ref() == Some(&k.thread));
                for (critical_band, yes) in [(true, band), (false, own)] {
                    if yes {
                        let band_ends = rows.partition_point(|r| r.critical_band);
                        let p = if critical_band { rows[..band_ends].partition_point(before) } else { band_ends + rows[band_ends..].partition_point(before) };
                        Rc::make_mut(rows).insert(p, Row { thread: t.id.clone(), account: t.account_id.clone(), critical_band });
                    }
                }
            }
        }
        true
    }

    /// A row in the wrong place looks right. In a debug build with little mail,
    /// compare every kept list with working it out from nothing.
    #[cfg(debug_assertions)]
    fn check_kept(&self, kept: &Kept) {
        let Some(sorted) = kept.sorted.as_ref().filter(|_| self.messages.len() <= 400) else { return };
        let want = Rc::new(self.compute_sorted());
        assert!(*sorted == want, "the kept order of the threads is not what the mail gives");
        for ((view, filter), r) in &kept.rows {
            assert_eq!(*r.rows, self.compute_rows(view, filter, || want.clone()), "the kept rows of {view:?} for {filter:?} are not what the mail gives");
        }
        for ((view, filter), (keep, r)) in &kept.unread_rows {
            let want = self.only_unread(&self.compute_rows(view, filter, || want.clone()), keep.as_ref());
            assert_eq!(*r.rows, want, "the kept unread rows of {view:?} for {filter:?} are not what the mail gives");
        }
    }

    fn count_work(&self) {
        self.worked.set(self.worked.get() + 1);
    }

    /// How many times a list or a number was worked out from the mail rather
    /// than taken from what is kept: not at all by a frame without a change.
    pub fn times_worked(&self) -> usize {
        self.worked.get()
    }

    /// How many threads were gone through for the lists, over all changes.
    pub fn threads_looked_at(&self) -> usize {
        self.looked.get()
    }

    /// How many threads a view's own list holds, and how many are unread. The
    /// Critical band's rows are the band's, not the list's.
    fn counts(&self, view: &View, filter: &[AccountId]) -> (usize, usize) {
        let key = (view.clone(), filter.to_vec());
        let kept = self.kept().counts.get(&key).copied();
        kept.unwrap_or_else(|| {
            self.count_work();
            let mut n = (0, 0);
            let mut add = |unread: bool| {
                n.0 += 1;
                n.1 += usize::from(unread);
            };
            match view {
                View::Allowed | View::Search(_) => self.rows_shared(view, filter).iter().for_each(|r| add(self.is_unread(&r.thread))),
                _ => {
                    for (i, f) in self.sorted().iter() {
                        let t = &self.threads[*i];
                        if Self::passes_filter(filter, &t.account_id) && self.belongs_with(view, t, f) {
                            add(f.has(UNREAD));
                        }
                    }
                }
            }
            self.kept().counts.insert(key, n);
            n
        })
    }

    /// Every sidebar count in one pass over the threads, each thread's facts
    /// worked out once; the same numbers as counting each view's rows, but
    /// one pass instead of one sort per view. Cached until the mailbox changes.
    pub fn unread_counts(&self, views: &[View], filter: &[AccountId]) -> Rc<UnreadCounts> {
        let kept = self.kept().unread_counts.as_ref().filter(|(v, f, _)| v == views && f == filter).map(|(_, _, c)| c.clone());
        if let Some(c) = kept {
            return c;
        }
        self.count_work();
        let mut out = UnreadCounts::default();
        for v in views {
            out.views.insert(v.clone(), 0);
        }
        for t in &self.threads {
            if !self.is_unread(&t.id) {
                continue;
            }
            let f = self.facts(t);
            let critical = f.class == Some(MailClass::Critical);
            if Self::passes_filter(filter, &t.account_id) {
                for v in views {
                    let band = *v == View::Inbox && critical;
                    if band || self.belongs_with(v, t, &f) {
                        *out.views.get_mut(v).unwrap() += 1;
                    }
                }
            }
            if critical || self.belongs_with(&View::Inbox, t, &f) || self.belongs_with(&View::Other, t, &f) {
                *out.accounts.entry(t.account_id.clone()).or_default() += 1;
            }
        }
        let c = Rc::new(out);
        self.kept().unread_counts = Some((views.to_vec(), filter.to_vec(), c.clone()));
        c
    }

    /// Senders allowed through the Screener on the filtered accounts.
    pub fn allowed_senders(&self, filter: &[AccountId]) -> usize {
        self.allowed.iter().filter(|a| Self::passes_filter(filter, &a.account)).count()
    }

    /// The allowed sender an Allowed row names (D171).
    pub fn allowed_sender(&self, row: &Row) -> Option<&fini_triage::AllowedSender> {
        self.allowed.iter().find(|a| a.account == row.account && allowed_row_id(&a.key) == row.thread)
    }

    /// Senders waiting in the Screener on the filtered accounts, read or
    /// unread: the Screener's count (D171).
    pub fn screener_senders(&self, filter: &[AccountId]) -> usize {
        self.screener_waiting.iter().filter(|(a, _)| Self::passes_filter(filter, a)).map(|(_, n)| n).sum()
    }

    /// Threads in a view, the Critical band left out.

    pub fn count(&self, view: &View, filter: &[AccountId]) -> usize {
        self.counts(view, filter).0
    }

    /// Apply a triage action to threads: locally at once, then to the
    /// provider, or to the offline queue (REQ-WIN-16). Pushes one undo entry.
    pub fn triage(&mut self, action: TriageAction, threads: &[ThreadId]) -> bool {
        let a = action.clone();
        self.triage_with(action, threads, move |m| a.plan(m))
    }

    /// [`Mailbox::triage`] with the label changes planned by `plan` (Done
    /// under `inbox.done_action`, REQ-SET-09); undo still names `action`.
    pub fn triage_with(&mut self, action: TriageAction, threads: &[ThreadId], plan: impl Fn(&[Message]) -> Vec<LabelDelta>) -> bool {
        self.touch();
        let mut deltas: Vec<(AccountId, LabelDelta)> = Vec::new();
        for id in threads {
            let Some(t) = self.thread(id) else { continue };
            let account = t.account_id.clone();
            let mut msgs: Vec<Message> = self.thread_messages(id).into_iter().cloned().collect();
            // Fini's own marker sits on received mail too: only a draft is planned as one.
            for m in &mut msgs {
                match self.is_draft(m) {
                    true => drop(m.labels.insert(Label::Draft)),
                    false => drop(m.labels.remove(&Label::Draft)),
                }
            }
            for d in plan(&msgs) {
                deltas.push((account.clone(), d));
            }
        }
        if deltas.is_empty() {
            return false;
        }
        self.apply_deltas(&deltas);
        self.undo.push(UndoEntry::Triage { action, deltas });
        self.redo.clear();
        true
    }

    /// Mark threads read because the reader opened them (REQ-RDR-29, D127):
    /// the labels change like any triage, but no undo entry is pushed and the
    /// redo stack is kept, so `Cmd-Z` after Done undoes the Done rather than
    /// the next thread's automatic mark-read. `U` still restores `UNREAD`.
    pub fn mark_read_quietly(&mut self, threads: &[ThreadId]) -> bool {
        self.touch();
        let mut deltas: Vec<(AccountId, LabelDelta)> = Vec::new();
        for id in threads {
            let Some(t) = self.thread(id) else { continue };
            let account = t.account_id.clone();
            let msgs: Vec<Message> = self.thread_messages(id).into_iter().cloned().collect();
            for d in TriageAction::MarkRead.plan(&msgs) {
                deltas.push((account.clone(), d));
            }
        }
        if deltas.is_empty() {
            return false;
        }
        self.apply_deltas(&deltas);
        true
    }

    /// Take one thread's messages as the triage model now has them: the only
    /// change that took its mail from revision `before` to `after`.
    pub fn refresh_messages<'a>(&mut self, messages: impl IntoIterator<Item = &'a Message>, before: u64, after: u64) {
        let unchanged = self.mirrored_at == self.stamp();
        self.name_changes();
        self.touch();
        for m in messages {
            self.name(&ThreadKey { account: m.account_id.clone(), thread: m.thread_id.clone() });
            self.messages.insert(m.id.clone(), m.clone());
        }
        self.named();
        if unchanged {
            self.mirrored_at = self.stamp();
        }
        // Not if other changes wait to be mirrored.
        if let Some(s) = self.shown.as_mut().filter(|s| s.mail == before) {
            s.mail = after;
        }
    }

    fn apply_deltas(&mut self, deltas: &[(AccountId, LabelDelta)]) {
        self.touch();
        for (account, d) in deltas {
            if let Some(m) = self.messages.get_mut(&d.message) {
                d.apply(&mut m.labels);
            }
            if self.online {
                self.provider.apply(account, d);
            } else {
                self.queue.push((account.clone(), d.clone()));
            }
        }
    }

    /// Undo the most recent action on the one stack (REQ-TRI-25).
    pub fn undo(&mut self) -> Option<String> {
        self.touch();
        let e = self.undo.pop()?;
        let text = e.describe();
        let inv = e.inverse_deltas();
        self.apply_deltas(&inv);
        self.redo.push(e);
        Some(text)
    }

    pub fn redo(&mut self) -> bool {
        self.touch();
        let Some(e) = self.redo.pop() else { return false };
        if let UndoEntry::Triage { deltas, .. } = &e {
            let d = deltas.clone();
            self.apply_deltas(&d);
        }
        self.undo.push(e);
        true
    }

    /// The Edit menu's Undo title ("Undo Done"; REQ-MNU-06).
    pub fn undo_title(&self) -> String {
        undo_title_of(self.undo.peek())
    }

    /// Mail cannot be reached, whatever the user chose.
    pub fn unreachable(&self) -> bool {
        self.network_lost || (!self.online && !self.offline_by_choice)
    }

    /// Reconnect: flush the offline queue to the provider in order.
    pub fn set_online(&mut self, online: bool) {
        self.touch();
        self.offline_by_choice = !online;
        self.online = online && !self.network_lost;
        if self.online {
            for (a, d) in std::mem::take(&mut self.queue) {
                self.provider.apply(&a, &d);
            }
        }
    }
}

/// The Edit menu's title for undoing `entry`.
pub fn undo_title_of(entry: Option<&UndoEntry>) -> String {
    entry.map_or("Undo".into(), |e| format!("Undo {}", entry_name(e)))
}

pub fn redo_title_of(entry: &UndoEntry) -> String {
    format!("Redo {}", entry_name(entry))
}

fn entry_name(entry: &UndoEntry) -> String {
    match entry {
        UndoEntry::Triage { action, .. } => action_name(action),
        UndoEntry::SendHold { .. } => "Send".into(),
        UndoEntry::DiscardedDraft { .. } => "Discard".into(),
    }
}

/// An Allowed row's id: the sender, never a thread id (Gmail's are hex).
pub fn allowed_row_id(k: &fini_rules::SenderKey) -> ThreadId {
    match k {
        fini_rules::SenderKey::Address(a) => ThreadId::new(format!("sender:{a}")),
        fini_rules::SenderKey::ListId(l) => ThreadId::new(format!("list:{l}")),
    }
}

/// The menu verb for a triage action ("Undo Done", "Undo Star").
pub fn action_name(a: &TriageAction) -> String {
    match a {
        TriageAction::Done | TriageAction::DoneLabel => "Done".into(),
        TriageAction::MoveToInbox | TriageAction::MoveToInboxFrom(_) => "Move to Inbox".into(),
        TriageAction::ToggleStar => "Star".into(),
        TriageAction::MarkRead => "Mark as Read".into(),
        TriageAction::MarkUnread => "Mark as Unread".into(),
        TriageAction::Snooze { .. } => "Snooze".into(),
        TriageAction::Unsnooze => "Unsnooze".into(),
        TriageAction::Mute => "Mute".into(),
        TriageAction::Reclassify(c) => format!("Classify as {}", c.short_name()),
        TriageAction::ScreenIn => "Allow Sender".into(),
        TriageAction::ScreenOut => "Screen Out".into(),
        TriageAction::Trash => "Move to Trash".into(),
        TriageAction::Spam => "Report Spam".into(),
        TriageAction::AddLabel(_) | TriageAction::RemoveLabel(_) => "Label".into(),
        TriageAction::Move(_) => "Move".into(),
    }
}

/// A summary drawn in its own block above a thread, never as mail content.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadSummary {
    /// Who produced it: "local model (llama3.1:8b)", "Bob via MCP".
    pub by: String,
    pub text: String,
}

#[cfg(test)]
mod newest_mail {
    use super::*;
    use fini_core::mail::Address;
    use crate::state::fixture::Builder;

    fn two(newer: &[Label]) -> (Mailbox, ThreadId) {
        let mut mb = Builder::default().account("a", "A", "pat@a.example").thread("a", "t", "sam@vendor.example", "Papers", MailClass::Important, &[]).build();
        let t = ThreadId::new("t");
        let first = mb.latest(&t).unwrap().clone();
        let mut m = Message::fixture("mine", "t", "a");
        m.date_ms = first.date_ms + 1_000;
        m.labels = newer.iter().cloned().collect();
        mb.messages.insert(m.id.clone(), m);
        mb.threads.iter_mut().find(|x| x.id == t).unwrap().messages.push(MessageId::new("mine"));
        mb.touch();
        (mb, t)
    }

    fn newest(mb: &Mailbox, t: &ThreadId) -> String {
        mb.newest_mail(t).map(|m| m.id.to_string()).unwrap_or_default()
    }

    /// The marker of a reply saved here makes no mail a draft, and a draft
    /// that ended here is no mail; one that was sent is.
    #[test]
    fn cmp_05_the_marker_of_a_reply_does_not_decide_what_is_a_draft() {
        let (mut mb, t) = two(&[]);
        assert_eq!(newest(&mb, &t), "mine", "two mails");
        mb.mark_drafts(DraftMarks { ended: [].into(), replies: [(AccountId::new("a"), t.clone())].into() });
        assert!(mb.latest(&t).unwrap().labels.contains(&Label::Draft));
        assert_eq!(newest(&mb, &t), "mine", "marked, and still mail");

        let (mut mb, t) = two(&[Label::Draft]);
        let first = mb.thread(&t).unwrap().messages[0].to_string();
        assert_eq!(newest(&mb, &t), first);
        mb.mark_drafts(DraftMarks { ended: [MessageId::new("mine")].into(), replies: [].into() });
        assert!(!mb.latest(&t).unwrap().labels.contains(&Label::Draft));
        assert_eq!(newest(&mb, &t), first, "ended here a moment ago");
        mb.messages.get_mut(&MessageId::new("mine")).unwrap().labels.insert(Label::Sent);
        assert_eq!(newest(&mb, &t), "mine", "sent");
    }

    /// Star and Mark unread mean the same message as the other commands (D241),
    /// and one undo leaves the labels as they were.
    #[test]
    fn tri_22_the_marker_of_a_reply_does_not_decide_what_is_starred() {
        for (action, label) in [(TriageAction::ToggleStar, Label::Starred), (TriageAction::MarkUnread, Label::Unread)] {
            let hit = |mb: &mut Mailbox, t: &ThreadId| -> Vec<String> {
                mb.thread(t).unwrap().messages.clone().iter().for_each(|m| mb.messages.get_mut(m).unwrap().labels.retain(|l| *l != label));
                let before = mb.messages.clone();
                assert!(mb.triage(action.clone(), std::slice::from_ref(t)));
                let hit = mb.thread_messages(t).iter().filter(|m| m.labels.contains(&label)).map(|m| m.id.to_string()).collect();
                mb.undo();
                assert_eq!(mb.messages, before, "{action:?}: undone");
                hit
            };
            let (mut mb, t) = two(&[]);
            mb.mark_drafts(DraftMarks { ended: [].into(), replies: [(AccountId::new("a"), t.clone())].into() });
            assert_eq!(hit(&mut mb, &t), ["mine"], "{action:?}: marked, and still mail");
            let (mut mb, t) = two(&[Label::Draft]);
            let first = mb.thread(&t).unwrap().messages[0].to_string();
            assert_eq!(hit(&mut mb, &t), [first.clone()], "{action:?}: a draft");
            mb.mark_drafts(DraftMarks { ended: [MessageId::new("mine")].into(), replies: [].into() });
            assert_eq!(hit(&mut mb, &t), [first], "{action:?}: ended here a moment ago");
        }
    }

    /// The menus' states are those of the message the commands act on.
    #[test]
    fn mnu_the_files_and_people_are_those_of_the_mail() {
        let (mut mb, t) = two(&[Label::Draft]);
        let first = mb.thread(&t).unwrap().messages[0].clone();
        mb.attachments.insert(first.clone(), 2);
        mb.messages.get_mut(&first).unwrap().cc = vec![Address::new(None, "kim@vendor.example"), Address::new(None, "lee@vendor.example")];
        let people = mb.messages.get(&first).unwrap().to.len() + 2;
        assert_eq!((mb.attachment_count(&t), mb.recipient_count(&t)), (2, people));
    }
}
