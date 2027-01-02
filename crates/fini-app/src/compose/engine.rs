//! The compose engine: one per set of windows (it lives beside the shell's
//! `Shared`). It owns every composer, the draft writes, the undo-send holds,
//! the Outbox and the signature cache. Provider calls are queued as
//! [`Job`]s and run by [`pump`], so the engine itself is synchronous and
//! testable step by step.

use super::composer::{AsWritten, Composer, ComposerId, Field, Formatted, Kind};
use super::elsewhere::{Seen, Why};
use super::identity::{subject, AccountIdentity, Identities};
use super::original::{Attachment, Original};
use super::store::{MemoryStore, SendState, SendStore, Snapshot, StoredSend, Was};
use super::{addr, contacts::ContactBook, mime};
use crate::state::mailbox::DraftMarks;
use crate::state::toast::Toast;
use fini_core::guard::{caught, caught_now};
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::{HumanCaller, OutgoingMessage, SendError, SendProvider, SendReceipt};
use fini_platform::mailto::Mailto;
use fini_provider::model::{Draft as ProviderDraft, DraftContent, SendAsAlias};
use fini_provider::{Provider, ProviderError};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

pub type EngineRef = Rc<RefCell<ComposeEngine>>;

/// Gmail's limit on an encoded message (05 L4).
pub const GMAIL_LIMIT: u64 = 25 * 1024 * 1024;
/// Autosave after typing stops (05 D4).
pub const AUTOSAVE_MS: i64 = 2_000;
/// Held sends overdue by more than this are not sent automatically (05 D5, L2).
pub const OVERDUE_MS: i64 = 15 * 60 * 1000;
/// The Outbox's words while the account cannot be reached or the user is
/// offline by choice (REQ-CMP-31).
const OFFLINE: &str = "Offline — will send";
const WILL_RETRY: &str = " — will retry";
/// A try that did not get through, while nothing says the Mac is offline.
pub const UNREACHED: &str = "Could not reach Gmail — will retry";
/// The provider may have the message or not (REQ-CMP-31).
pub const UNSURE: &str = "Not sure this was sent. Fini will check Sent before trying again.";
pub(super) const NOT_SAVED: &str = "Could not save the Outbox.";
/// Send, and the message can't be built.
pub const NOT_PREPARED: &str = "Fini couldn't prepare this message, so it was not sent. Your text is still here.";
const SIGN_IN: &str = "Sign in again to send";
/// On the composer *Edit* opens for such a message, and after its *Discard*.
pub const MAYBE_SENT: &str = "This message may already have been sent. Check Sent before you send it again.";
fn maybe_sent_discarded(x: &str) -> String {
    format!("You discarded “{x}”, but it may already have been sent. Check Sent.")
}
/// The Outbox's words for a message whose draft Gmail no longer has.
const DRAFT_GONE: &str = "Not sent: its draft is no longer in Gmail. It may have been sent from another device";
/// A draft that could not be fetched is not opened at all.
const OPEN_OFFLINE: &str = "The draft was not opened: Gmail could not be reached.";
const OPEN_GONE: &str = "This draft is no longer in Gmail. It may have been sent or deleted on another device.";
/// In an error: the work on a provider call stopped. It says nothing of what
/// the provider did.
const STOPPED: &str = "the work on it stopped";
/// A fetched draft waits this long for its window, and a fetch this long
/// for its answer.
const OPEN_KEPT_MS: i64 = 10_000;
const OPEN_WAIT_MS: i64 = 180_000;
/// "Send Now and Quit" waits this long for the provider.
pub const QUIT_WAIT_MS: i64 = 10_000;
/// How many confirmed sends are remembered, for a window that says so late.
const CONFIRMED_KEPT: usize = 32;

/// How compose reaches one account's provider: drafts and send-as through
/// the `Provider` trait, sending through fini-send's `SendProvider`.
#[derive(Clone)]
pub struct Backend {
    pub drafts: Arc<dyn Provider>,
    pub send: Arc<dyn SendProvider>,
}

/// Compose settings (12 "Signatures & Compose").
#[derive(Clone, Debug)]
pub struct ComposeSettings {
    /// Undo-send window in seconds: 0 (Off), 5, 10, 20 or 30 (REQ-CMP-28).
    pub undo_secs: u32,
    /// *Default account for new mail* in the unified view (05 D6).
    pub default_account: Option<AccountId>,
    pub spellcheck: bool,
}

impl Default for ComposeSettings {
    fn default() -> Self {
        ComposeSettings { undo_secs: 10, default_account: None, spellcheck: true }
    }
}

/// What a send does about the message's provider draft first (REQ-CMP-54).
#[derive(Debug, PartialEq)]
pub enum DraftCheck {
    /// It never had one, or the person chose *Send anyway*.
    Skip,
    /// Send only if the provider still has this one.
    Look(String),
    /// Known to be gone: nothing is sent.
    Gone,
}

#[derive(Debug)]
pub enum Job {
    SaveDraft { composer: ComposerId, account: AccountId, draft: Option<String>, content: DraftContent, rev: u64, base: Base },
    /// `again`: an earlier try may have reached the provider, so Sent is
    /// looked at first.
    Send { key: String, account: AccountId, msg: OutgoingMessage, again: bool, draft: DraftCheck },
    ListSendAs { account: AccountId },
    /// `since`: a draft Fini heard of after this is not taken from the list.
    /// `open`: the drafts that are open here, each with the message its text
    /// is based on. Only these are downloaded, and only when changed.
    ListDrafts { account: AccountId, since: u64, open: Vec<(String, String)> },
    /// Read a message of the Outbox back, for Undo and Edit (D228).
    ReadBack { entry: Box<StoredSend>, id: ComposerId, now: i64 },
    /// Delete this draft if it is still what Fini knows of it.
    DropDraft { account: AccountId, draft: String, seen: Seen },
    OpenDraft { token: u64, account: AccountId, find: DraftRef },
    /// The draft in Gmail a kept text belongs to: by its id, or, when a save
    /// got no answer, by the Message-ID.
    CheckKept { composer: ComposerId, account: AccountId, draft: Option<String>, message_id: String },
    /// Read the message a composer answers or forwards from the store.
    ReadOriginal { composer: ComposerId, account: AccountId, message: MessageId, store: super::whole::Sources },
    /// Write the file of kept drafts.
    WriteKept(Box<super::kept_write::Write>),
    /// Write the Outbox's file.
    WriteSends { no: u64, write: Arc<super::outbox_write::Landing> },
}

/// What a save knows of its draft before it writes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Base {
    /// The message the text is based on; `None` when that is not known.
    pub message: Option<String>,
    pub tried: Vec<String>,
    pub message_id: String,
}

impl Base {
    fn of(c: &Composer) -> Base {
        Base { message: c.base.clone(), tried: c.unanswered.clone(), message_id: super::kept::saved_id(c) }
    }
}

/// Which draft to fetch: by its own id, or by what the mailbox knows of it.
#[derive(Clone, Debug, PartialEq)]
pub enum DraftRef {
    Id(String),
    /// Its message, or else (saved again elsewhere) the draft of its thread.
    Message { message: String, thread: String },
}

/// A draft as the provider has it now, and what was read from it.
#[derive(Debug)]
pub struct Fetched {
    pub account: AccountId,
    pub draft: ProviderDraft,
    pub raw: Vec<u8>,
    pub parts: super::reopen::Parts,
}

/// What became of opening a fetched draft.
#[derive(Debug, PartialEq)]
pub enum OpenDraft {
    Show(ComposerId, Option<ThreadId>),
    AlreadyOpen(ComposerId),
    BeingSent,
    /// It can't be put in a composer. Nothing changed.
    Unread,
}

#[derive(Debug)]
pub enum Done {
    DraftSaved { composer: ComposerId, account: AccountId, rev: u64, result: Result<ProviderDraft, ProviderError> },
    Sent { key: String, result: Result<SendReceipt, SendError> },
    /// Another try had to begin with a look in Sent, and that failed: nothing was sent.
    NotChecked { key: String, error: SendError },
    SendAs { account: AccountId, result: Result<Vec<SendAsAlias>, ProviderError> },
    Drafts { account: AccountId, since: u64, result: Result<Vec<(ProviderDraft, Option<Vec<u8>>)>, ProviderError> },
    /// The save found a message in its draft that Fini has not seen.
    DraftElsewhere { composer: ComposerId, account: AccountId, draft: ProviderDraft, raw: Vec<u8> },
    DraftDropped { account: AccountId, draft: String, result: Result<bool, ProviderError> },
    DraftFetched { token: u64, result: Result<Box<Fetched>, ProviderError> },
    KeptChecked { composer: ComposerId, account: AccountId, result: Result<Option<(ProviderDraft, Vec<u8>)>, ProviderError> },
    /// And whether it is the whole message. `None`: it is read when the
    /// person asks for it.
    BackRead { key: String, composer: Option<(Box<Composer>, bool)> },
    OriginalRead { composer: ComposerId, message: MessageId, read: super::whole::Read },
    /// `false`: something newer is in the file.
    KeptWritten { no: u64, result: Result<bool, String> },
    /// `false`: something newer had its turn.
    SendsWritten { no: u64, result: Result<bool, String> },
}

/// A draft known at the provider, for the Drafts view and remote edits (REQ-CMP-10/47).
#[derive(Clone, Debug)]
pub struct KnownDraft {
    pub account: AccountId,
    pub draft: String,
    pub message: String,
    pub thread: Option<String>,
}

/// The quit confirmation while a send is held, or while a message waits that
/// the Outbox's file does not have (REQ-CMP-38).
#[derive(Clone, Debug, PartialEq)]
pub enum QuitState {
    Asking,
    /// Waiting for the provider until this time, then quitting.
    Sending { until_ms: i64 },
    Ready,
    /// *Quit and Keep as Draft* was chosen, and Fini is ending: nothing more
    /// is sent, and no save puts a message in the Outbox's file.
    AsDrafts,
}

/// What a quit does to the messages that wait, and so what is offered (D237).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QuitCase {
    /// The Outbox is saved: they go at the next launch.
    Later,
    /// It is not, and each of them can open as a draft at the next launch.
    Drafts,
    /// It is not, and one of them is nowhere else.
    Lost,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PickerKind {
    From,
    Recipients,
}

/// The From picker or recipient suggestions, opened in a composer.
#[derive(Clone, Debug)]
pub struct Picker {
    pub composer: ComposerId,
    pub kind: PickerKind,
    pub index: usize,
}

pub struct ComposeEngine {
    pub identities: Identities,
    pub backends: HashMap<AccountId, Backend>,
    pub composers: BTreeMap<ComposerId, Composer>,
    next_id: u64,
    /// Composers waiting for the compose window that will show them.
    /// Shell drafts (`Draft.id`) bound to the composer behind them.
    pub hosts: HashMap<u64, ComposerId>,
    /// Inline drafts left in a thread (REQ-CMP-04).
    pub parked: HashMap<ThreadId, ComposerId>,
    /// Text selected in the reader when R/A/F is pressed (REQ-CMP-21).
    pub reader_selection: Option<String>,
    pub sends: Vec<StoredSend>,
    pub(super) store: Box<dyn SendStore>,
    /// Composers of sends in their hold, to reopen on Undo.
    pub(super) held: HashMap<String, Composer>,
    /// Keys of the latest sends the provider confirmed, oldest first: only
    /// these may be called sent. At most [`CONFIRMED_KEPT`].
    confirmed: VecDeque<String>,
    /// Sends whose conversation is marked Done once it is on this Mac (D240).
    pub done_later: BTreeSet<String>,
    /// Discarded drafts, kept while their undo entry lives (05 D4).
    pub(super) discarded: HashMap<String, Composer>,
    pub known_drafts: Vec<KnownDraft>,
    /// Counts what Fini hears of drafts, and when it last heard of each.
    pub(super) lists: u64,
    pub(super) touched: HashMap<String, u64>,
    /// Other devices' versions, for the windows that show those drafts.
    pub(super) newer: HashMap<ComposerId, Fetched>,
    /// Versions nobody chose, still to be deleted.
    pub(super) losers: Vec<super::elsewhere::Loser>,
    /// Drafts being fetched to open, and those here for their window, by
    /// number and since when.
    opening: Vec<(u64, i64)>,
    pub(super) opened: Vec<(u64, i64, Result<Fetched, String>)>,
    /// Draft messages that are no more (replaced, sent or deleted here): the
    /// synced copy loses its Draft marker before the provider says so.
    gone_drafts: std::collections::HashSet<String>,
    /// Drafts from the last quit's file that Gmail does not have yet
    /// (REQ-CMP-56), and that file.
    pub(super) kept: HashMap<ComposerId, super::kept::Kept>,
    pub(super) kept_file: Option<std::path::PathBuf>,
    /// The file was read at the start, or there was none.
    pub kept_read: bool,
    /// The drafts the file has now.
    pub(super) filed: HashSet<ComposerId>,
    /// The drafts a window shows, as the quit found them.
    pub(super) open: HashSet<ComposerId>,
    /// The text of each save that is under way ([`super::kept::of_composer`]).
    pub(super) out: HashMap<ComposerId, String>,
    /// Texts whose save failed, and until when each is left alone.
    pub(super) rests: HashMap<ComposerId, super::rest::Rest>,
    /// When each account with a draft here was last back.
    pub(super) back: HashMap<AccountId, i64>,
    /// The writes of that file.
    pub(super) writer: super::kept_write::Writer,
    /// The revision of each kept draft that the file has or is getting.
    pub(super) kept_revs: HashMap<ComposerId, u64>,
    /// Composers whose original came since their window last looked.
    pub(super) filled: HashMap<ComposerId, super::whole::Filled>,
    /// Originals that were read and are to be put in their composers.
    pub(super) arrived: Vec<(ComposerId, Box<Original>, Vec<fini_mime::headers::RawHeader>)>,
    pub settings: ComposeSettings,
    /// False only while the user chose Go Offline: then nothing is sent. A
    /// failed send never changes it (REQ-CMP-31).
    pub online: bool,
    /// Accounts sync cannot reach now. They hold nothing back: their sends
    /// keep their own backoff, and are due at once when the account returns.
    unreachable: HashSet<AccountId>,
    /// Accounts of sends here that are no longer in Settings.
    removed: HashSet<AccountId>,
    /// Sends that were in the file at the start, and those of them whose From
    /// is none of their account's addresses: they are of another account.
    from_file: HashSet<String>,
    strangers: HashSet<String>,
    /// Accounts removed in this run ([`Self::remove_account`]), the sends of
    /// theirs that were on their way, and the composers that went with them.
    pub(super) left: HashSet<AccountId>,
    pub(super) doomed: HashSet<String>,
    pub(super) ended: HashSet<ComposerId>,
    pub picker: Option<Picker>,
    pub quit: Option<QuitState>,
    /// The quit question is about every waiting message, not only the held
    /// ones: the Outbox was not saved since it was put.
    pub(super) quit_all: bool,
    /// When the quit began that goes on now.
    pub(super) quit_from: Option<Instant>,
    /// They could not be made drafts at the last press.
    not_drafts: bool,
    /// Messages of which only the words could be read back after a start.
    pub(super) in_part: HashSet<String>,
    /// Overdue sends whose question was put aside with Escape. They wait in
    /// the Outbox; the next launch asks again.
    pub(super) aside: HashSet<String>,
    pub jobs: Vec<Job>,
    /// A compose window to bring forward instead of opening a second copy.
    pub focus_requests: Vec<ComposerId>,
    /// Errors to show (failed provider writes).
    pub notices: Vec<String>,
    /// The last save of the Outbox failed: what waits is only in memory.
    pub save_failed: bool,
    /// The messages the Outbox's file has.
    pub(super) in_outbox: Vec<Was>,
    /// Its writes.
    pub(super) outbox: super::outbox_write::Writer,
    /// The messages the file of kept drafts has.
    pub(super) sent_filed: Vec<super::kept::Sent>,
    /// The person has clicked the banner about it away.
    pub save_failure_read: bool,
    /// The send-as list each account's provider last returned, kept even
    /// when it arrives before the engine knows the account (D174: at launch
    /// it used to be dropped, so every composer had no signature).
    pub fetched: HashMap<AccountId, Vec<SendAsAlias>>,
    /// Fini's signature per From address, sanitised HTML, from Settings (D175).
    pub signatures: Vec<(String, String)>,
    /// Settings' name per From address (D183); `None` sends the address alone.
    pub from_names: Vec<(String, Option<String>)>,
    /// Where signature images are kept (`<settings dir>/signature-images`);
    /// `None` until Settings starts, when `fini-sig:` images have no bytes.
    pub signature_images: Option<super::sig_images::SigImages>,
    /// Send-as lists waiting to seed Settings' signature rows (D174).
    pub seeds: Vec<(AccountId, Vec<SendAsAlias>)>,
    /// Failed alias fetches, per account, shown as a window banner until that
    /// account's next success or a click dismisses them.
    pub signature_failures: BTreeMap<AccountId, String>,
    /// Composers whose surface was closed (their draft is saved).
    pub closed: std::collections::HashSet<ComposerId>,
    /// Holds left from the last run were looked at (REQ-CMP-40).
    pub recovered: bool,
    /// The compose view should show the file picker (`Cmd-Shift-A` with no paths).
    pub want_file_picker: bool,
    clock: Option<i64>,
    pub(super) seq: u64,
    /// Starts the app's compose ticker (D168): called when something starts
    /// to wait on time. It must not touch the engine or the app inline.
    waker: Option<Rc<dyn Fn()>>,
}

impl Default for ComposeEngine {
    fn default() -> Self {
        ComposeEngine::with_store(Box::new(MemoryStore::default()))
    }
}

fn snapshot(c: &Composer) -> Snapshot {
    Snapshot {
        from: c.from.clone(),
        to: c.to.clone(),
        cc: c.cc.clone(),
        bcc: c.bcc.clone(),
        subject: c.subject.clone(),
        body: c.body.clone(),
        as_written: c.as_written.clone(),
        reply_thread: c.reply_thread.as_ref().map(|t| t.to_string()),
        calendar_reply: c.calendar_reply.clone(),
    }
}

impl ComposeEngine {
    /// Use another store (the app's file store at startup). Entries it holds are loaded.
    /// Returns what the person has to know about it.
    /// A kept draft that is one of them is in the Outbox only (D227).
    pub fn set_store(&mut self, store: Box<dyn SendStore>) -> Option<&'static str> {
        let loaded = store.load();
        self.sends = loaded.sends;
        self.in_outbox = self.sends.iter().filter_map(|s| s.was.clone()).collect();
        self.from_file = self.sends.iter().map(|s| s.key.clone()).collect();
        self.store = store;
        self.new_outbox();
        self.recovered = false;
        self.kept_or_sent();
        self.read_back();
        loaded.say
    }

    pub fn with_store(store: Box<dyn SendStore>) -> ComposeEngine {
        let sends = store.load().sends;
        let in_outbox = sends.iter().filter_map(|s| s.was.clone()).collect();
        let from_file = sends.iter().map(|s| s.key.clone()).collect();
        ComposeEngine {
            identities: Identities::default(),
            backends: HashMap::new(),
            composers: BTreeMap::new(),
            next_id: 1,
            hosts: HashMap::new(),
            parked: HashMap::new(),
            reader_selection: None,
            sends,
            store,
            held: HashMap::new(),
            confirmed: VecDeque::new(),
            done_later: BTreeSet::new(),
            discarded: HashMap::new(),
            known_drafts: vec![],
            lists: 0,
            touched: HashMap::new(),
            newer: HashMap::new(),
            losers: vec![],
            opening: vec![],
            opened: vec![],
            gone_drafts: Default::default(),
            kept: HashMap::new(),
            kept_file: None,
            kept_read: true,
            filed: HashSet::new(),
            open: HashSet::new(),
            out: HashMap::new(),
            rests: HashMap::new(),
            back: HashMap::new(),
            writer: Default::default(),
            kept_revs: HashMap::new(),
            filled: HashMap::new(),
            arrived: vec![],
            settings: ComposeSettings::default(),
            online: true,
            unreachable: HashSet::new(),
            removed: HashSet::new(),
            from_file,
            strangers: HashSet::new(),
            left: HashSet::new(),
            doomed: HashSet::new(),
            ended: HashSet::new(),
            picker: None,
            quit: None,
            aside: HashSet::new(),
            jobs: vec![],
            focus_requests: vec![],
            notices: vec![],
            quit_all: false,
            quit_from: None,
            not_drafts: false,
            in_part: HashSet::new(),
            save_failed: false,
            in_outbox,
            outbox: Default::default(),
            sent_filed: vec![],
            save_failure_read: false,
            fetched: HashMap::new(),
            signatures: vec![],
            from_names: vec![],
            signature_images: None,
            seeds: vec![],
            signature_failures: BTreeMap::new(),
            closed: Default::default(),
            recovered: false,
            want_file_picker: false,
            clock: None,
            seq: 0,
            waker: None,
        }
    }

    // ---------------------------------------------------------------- time

    /// Install the app's ticker starter (D168).
    pub fn set_waker(&mut self, f: Rc<dyn Fn()>) {
        self.waker = Some(f);
    }

    /// Something waits on time: a hold counting down, a send on its way, an
    /// autosave due, a queued retry, a quit in progress, or holds from the
    /// last run not yet looked at. The app ticks the engine while this is
    /// true, whether or not any composer is drawn (D168). An overdue send
    /// waits on the person, not on time, and does not keep it ticking.
    pub fn busy(&self) -> bool {
        self.sends.iter().any(|s| s.state != SendState::Overdue && !self.cannot_go(s))
            || self.composers.values().any(|c| c.dirty() && (!c.asks() || c.unsaved_raw().is_some()) && !self.waits_for_person(c.id))
            || self.awaits_originals()
            || self.looks()
            || self.drops()
            || self.writes_wait()
            || self.outbox_waits()
            || self.newer.keys().any(|id| self.composers.contains_key(id))
            || self.quit.is_some()
            || !self.notices.is_empty()
            || !self.recovered
            || !(self.opening.is_empty() && self.opened.is_empty() && self.focus_requests.is_empty())
    }

    /// Ask the app to tick while the engine is busy (D168).
    pub fn wake(&self) {
        if self.busy() {
            if let Some(w) = &self.waker {
                w();
            }
        }
    }

    /// Milliseconds since the epoch; tests set a fixed clock.
    pub fn now(&self) -> i64 {
        self.clock.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
    }

    pub fn set_clock(&mut self, ms: i64) {
        self.clock = Some(ms);
    }

    pub fn advance(&mut self, ms: i64) {
        let n = self.now();
        self.clock = Some(n + ms);
    }

    // ---------------------------------------------------------- identities

    /// Keep accounts in step with the shell's account list; aliases fetched
    /// with `users.settings.sendAs` stay (REQ-CMP-12/14).
    pub fn sync_accounts(&mut self, accounts: &[crate::state::mailbox::AccountEntry]) {
        let mut out = vec![];
        for a in accounts {
            let aliases = match self.fetched.get(a.id()) {
                Some(f) => f.clone(),
                None => self.identities.account(a.id()).map(|x| x.aliases.clone()).unwrap_or_default(),
            };
            out.push(AccountIdentity {
                account: a.id().clone(),
                name: a.name(),
                colour: a.color,
                primary: a.account.email.clone(),
                display_name: a.account.display_name.clone(),
                aliases,
            });
        }
        self.identities.accounts = out;
    }

    /// Fetch every account's send-as aliases and signatures (at connect,
    /// launch and *Refresh signatures*, REQ-CMP-14).
    pub fn refresh_signatures(&mut self) {
        let ids: Vec<AccountId> = self.backends.keys().cloned().collect();
        for account in ids {
            self.jobs.push(Job::ListSendAs { account });
        }
    }

    /// The banner for failed alias fetches (D174), if any account's failed.
    pub fn signature_notice(&self) -> Option<String> {
        self.signature_failures.values().next().cloned()
    }

    /// The banner while the Outbox cannot be saved (REQ-CMP-31): until it can,
    /// or until a click.
    pub fn save_notice(&self) -> Option<String> {
        (self.save_failed && !self.save_failure_read).then(|| NOT_SAVED.into())
    }

    fn label_of(&self, account: &AccountId) -> String {
        self.identities.account(account).map(|a| fini_core::account::brief_name(&a.name)).filter(|l| !l.is_empty()).unwrap_or_else(|| "an account".into())
    }

    /// Neither connected nor removed in this run. A removal that an earlier run began
    /// and this one finishes counts too.
    pub fn may_connect(&self, account: &AccountId) -> bool {
        !self.backends.contains_key(account) && !self.left.contains(account)
    }

    /// Compose stops reaching the account's provider.
    pub fn unregister(&mut self, account: &AccountId) {
        self.backends.remove(account);
    }

    pub fn register(&mut self, account: AccountId, backend: Backend) {
        self.backends.insert(account.clone(), backend);
        // Its waiting sends can go again.
        self.removed.remove(&account);
        self.left.remove(&account);
        self.wake();
        self.jobs.push(Job::ListSendAs { account });
    }

    // ------------------------------------------------------------ composers

    pub(super) fn alloc(&mut self) -> ComposerId {
        let id = ComposerId(self.next_id);
        self.next_id += 1;
        id
    }

    /// The HTML Fini inserts for `email` (D175): its Settings signature,
    /// sanitised; `None` when it has none or it is empty.
    pub fn signature_html(&self, email: &str) -> Option<String> {
        let html = self.signatures.iter().find(|(a, _)| a.eq_ignore_ascii_case(email.trim())).map(|(_, h)| h.trim())?;
        (!super::signature::is_empty(Some(html))).then(|| super::signature::sanitize(html))
    }

    /// `email`'s signature with the stored images it shows (D175).
    fn signature_with_parts(&self, email: &str) -> (Option<String>, Vec<super::sig_images::SigPart>) {
        let html = self.signature_html(email);
        let parts = match (&html, &self.signature_images) {
            (Some(h), Some(store)) => store.parts(h),
            _ => vec![],
        };
        (html, parts)
    }

    /// Where signature images are kept (Settings' directory, D175).
    pub fn set_signature_images(&mut self, store: super::sig_images::SigImages) {
        self.signature_images = Some(store);
        self.refresh_open_signatures(None);
    }

    /// Take Settings' signatures (D174). Open composers on an untouched
    /// signature block show the new text.
    pub fn set_signatures(&mut self, rows: Vec<(String, String)>) {
        if rows == self.signatures {
            return;
        }
        self.signatures = rows;
        self.refresh_open_signatures(None);
    }

    /// Take the names Settings gives the From addresses (D183). Open
    /// composers show and send the new one.
    pub fn set_from_names(&mut self, names: Vec<(String, Option<String>)>) {
        if names == self.from_names {
            return;
        }
        self.from_names = names;
        for c in self.composers.values_mut() {
            if let Some((_, n)) = self.from_names.iter().find(|(a, _)| a.eq_ignore_ascii_case(&c.from)) {
                c.from_name = n.clone();
            }
        }
    }

    /// The name `al` is sent under: Settings' (D183), else, for an address
    /// Settings doesn't list, the provider's.
    fn name_for(&self, al: &SendAsAlias) -> Option<String> {
        match self.from_names.iter().find(|(a, _)| a.eq_ignore_ascii_case(&al.email)) {
            Some((_, n)) => n.clone(),
            None => al.display_name.clone().filter(|n| !n.is_empty()),
        }
    }

    fn refresh_open_signatures(&mut self, account: Option<&AccountId>) {
        let ids: Vec<ComposerId> = self.composers.keys().copied().collect();
        for id in ids {
            let (from, acc) = {
                let c = &self.composers[&id];
                (c.from.clone(), c.account.clone())
            };
            if account.is_some_and(|a| *a != acc) || self.composers[&id].signature_as_sent {
                continue;
            }
            let (sig, parts) = self.signature_with_parts(&from);
            if let Some(c) = self.composers.get_mut(&id) {
                c.signature_html = sig;
                c.signature_parts = parts;
            }
        }
    }

    /// The send-as lists that arrived since the last call, for Settings to
    /// seed its rows from (D174).
    pub fn take_seeds(&mut self) -> Vec<(AccountId, Vec<SendAsAlias>)> {
        std::mem::take(&mut self.seeds)
    }

    pub(super) fn apply_alias(&self, c: &mut Composer, al: &SendAsAlias) {
        c.from = al.email.clone();
        c.from_name = self.name_for(al);
        (c.signature_html, c.signature_parts) = self.signature_with_parts(&al.email);
        c.signature_as_sent = false;
    }

    /// A new message from an account's default send-as (05 D6).
    pub fn new_message(&mut self, account: &AccountId) -> ComposerId {
        let id = self.alloc();
        let now = self.now();
        let al = self.identities.account(account).map(|a| a.default_alias());
        let mut c = Composer::new(id, Kind::New, account.clone(), al.as_ref().map(|a| a.email.clone()).unwrap_or_default(), now);
        if let Some(al) = &al {
            self.apply_alias(&mut c, al);
        }
        self.composers.insert(id, c);
        id
    }

    /// "Email my answer" (REQ-ATT-41): put the answer into the undo-send hold
    /// from `from` (the invited address when it is one of the account's own,
    /// else the default). Only a click on the invite card calls this.
    pub fn hold_invite_reply(&mut self, account: &AccountId, from: &str, l: crate::reader::invite::Letter) -> Option<(String, i64)> {
        let id = self.new_message(account);
        let alias = self.identities.account(account).and_then(|a| a.alias(from));
        let mut c = self.composers.remove(&id)?;
        if let Some(al) = &alias {
            self.apply_alias(&mut c, al);
        }
        (c.signature_html, c.signature_parts) = (None, vec![]);
        (c.to, c.subject, c.body, c.plain_only) = (l.to, l.subject, l.body, true);
        c.calendar_reply = Some(l.calendar);
        self.composers.insert(id, c);
        let held = self.hold(id, None);
        if held.is_none() {
            // An answer is never a draft.
            self.composers.remove(&id);
        }
        held
    }

    /// Reply, reply all or forward (REQ-CMP-01/05/06/07/08/11/48), from what
    /// the synced row says. What it quotes and carries (REQ-CMP-20/21) comes
    /// with the source ([`super::whole`]).
    pub fn respond(&mut self, kind: Kind, o: &Original, selection: Option<&str>) -> ComposerId {
        let id = self.alloc();
        let now = self.now();
        let (account, alias) = self.identities.reply_from(o);
        let mut c = Composer::new(id, kind, account, alias.email.clone(), now);
        self.apply_alias(&mut c, &alias);
        c.thread_onto(o);
        c.reply_thread = Some(o.thread.clone());
        match kind {
            Kind::Forward => {
                c.subject = subject("Fwd", &o.subject);
            }
            _ => {
                let (to, cc) = self.identities.reply_recipients(o, kind == Kind::ReplyAll);
                c.to = addr::join(&to);
                c.cc = addr::join(&cc);
                c.show_cc = !cc.is_empty();
                c.subject = subject("Re", &o.subject);
                c.bcc_only = kind == Kind::ReplyAll && self.identities.bcc_only(o);
                if c.bcc_only {
                    c.warnings.push("You received this as Bcc. Replying to everyone reveals that you were Bcc'd.".into());
                }
            }
        }
        let mut a = super::whole::Awaited::new(o.account.clone(), o.message.clone(), kind, selection);
        a.opened = Some([c.to.clone(), c.cc.clone(), c.bcc.clone()]);
        c.awaits = Some(a);
        self.composers.insert(id, c);
        self.ask_originals();
        id
    }

    pub fn get(&self, id: ComposerId) -> Option<&Composer> {
        self.composers.get(&id)
    }

    pub fn get_mut(&mut self, id: ComposerId) -> Option<&mut Composer> {
        self.composers.get_mut(&id)
    }

    /// Record an edit (REQ-CMP-09: the provider draft is created on the first edit).
    pub fn edited(&mut self, id: ComposerId) {
        let now = self.now();
        let Some(c) = self.composers.get_mut(&id) else { return };
        c.touch(now);
        self.person_saves(id);
        let c = &self.composers[&id];
        if c.draft_id.is_none() && !c.saving && c.has_content() {
            self.save_now(id);
        }
        self.wake();
    }

    /// Change From (REQ-CMP-13, REQ-CMP-15): the signature block follows the
    /// alias; a move to another account recreates the draft there.
    pub fn set_from(&mut self, id: ComposerId, email: &str) -> bool {
        let Some((acc, alias)) = self.identities.owner(email).map(|(a, al)| (a.clone(), al)) else { return false };
        let now = self.now();
        let acc_id = acc.account.clone();
        let (sig, parts) = self.signature_with_parts(&alias.email);
        let from_name = self.name_for(&alias);
        if let Some(c) = self.composers.get_mut(&id).filter(|c| c.formatted.is_some() && c.account != acc_id) {
            // The move deletes the draft where it was: the question first.
            c.touch(now);
            return false;
        }
        self.person_saves(id);
        if let Some(a) = self.composers.get_mut(&id).and_then(|c| c.awaits.as_mut()) {
            a.from_chosen = true;
        }
        if self.composers.get(&id).is_some_and(|c| c.account != acc_id) {
            self.kept_moved(id);
        }
        let Some(c) = self.composers.get_mut(&id) else { return false };
        c.from = alias.email.clone();
        c.from_name = from_name;
        c.signature_html = sig;
        c.signature_parts = parts;
        c.signature_as_sent = false;
        if acc.account != c.account {
            let old_account = std::mem::replace(&mut c.account, acc.account.clone());
            if c.thread.take().is_some() {
                c.warnings.retain(|w| !w.starts_with("Sending from"));
                let name = fini_core::account::brief_name(&acc.name);
                c.warnings.push(format!("Sending from {name} starts a new thread in {name}'s mailbox. Recipients will still see it in the same conversation."));
            }
            let (old, subject) = (c.draft_id.clone(), Some(c.subject.clone()));
            let seen = self.seen(&self.composers[&id]);
            self.apart(id);
            if let Some(d) = old {
                self.drop_later(old_account, d, seen, Why::Moved, None, subject);
            }
        }
        let c = self.composers.get_mut(&id).unwrap();
        c.touch(now);
        self.save_now(id);
        true
    }

    // --------------------------------------------------------------- drafts

    fn content(c: &Composer, now: i64) -> Option<DraftContent> {
        let rfc822 = match c.unsaved_raw() {
            Some(raw) => raw.clone(),
            None => c.noted(mime::build(c, now / 1000)?),
        };
        Some(DraftContent { rfc822, thread_id: c.thread.as_ref().map(|t| t.to_string()) })
    }

    /// Queue a provider write of this composer now (blur, close, first edit).
    pub fn save_now(&mut self, id: ComposerId) {
        let now = self.now();
        let Some(c) = self.composers.get(&id) else { return };
        if !c.has_content() && c.draft_id.is_none() {
            return;
        }
        if c.saving || !c.dirty() || c.formatted.is_some() && c.unsaved_raw().is_none() {
            return;
        }
        if c.waits_for_original() && self.keep_waiting(id) {
            return;
        }
        let Some(c) = self.composers.get(&id) else { return };
        if !self.backends.contains_key(&c.account) || self.kept.get(&id).is_some_and(|k| k.check != super::kept::Check::Clear) {
            return;
        }
        if self.rests_now(id) {
            return;
        }
        if self.kept.contains_key(&id) && (self.rests.contains_key(&id) || !self.kept_revs.contains_key(&id)) {
            // The file follows the text until Gmail has it (D226).
            self.keep_waiting(id);
        }
        let Some(c) = self.composers.get_mut(&id) else { return };
        let Some(content) = Self::content(c, now) else { return self.not_built(id) };
        c.warnings.retain(|w| w != super::rest::NOT_BUILT);
        c.saving = true;
        self.out.insert(id, super::kept::of_composer(c));
        let job = Job::SaveDraft { composer: id, account: c.account.clone(), draft: c.draft_id.clone(), content, rev: if c.formatted.is_some() { c.saved_rev } else { c.rev }, base: Base::of(c) };
        self.jobs.push(job);
        self.rest_used(id);
    }

    /// Debounced autosave: 2 s after typing stops (REQ-CMP-09).
    pub fn autosave(&mut self) {
        self.ask_originals();
        self.check_kept();
        self.drop_losers();
        self.tidy_rests();
        let now = self.now();
        let due: Vec<ComposerId> = self
            .composers
            .values()
            .filter(|c| c.dirty() && !c.saving && c.edited_at_ms.is_some_and(|t| now - t >= AUTOSAVE_MS))
            .map(|c| c.id)
            .collect();
        for id in due {
            self.save_now(id);
        }
    }

    /// Look which drafts an account has at the provider (REQ-CMP-10): once it
    /// is connected, and after each sync.
    pub fn sync_drafts(&mut self, account: &AccountId) {
        let asked = self.jobs.iter().any(|j| matches!(j, Job::ListDrafts { account: a, .. } if a == account));
        if asked || !self.backends.contains_key(account) {
            return;
        }
        let open = self.composers.values().filter(|c| c.account == *account && !self.closed.contains(&c.id));
        let open = open.filter_map(|c| Some((c.draft_id.clone()?, c.base.clone()?))).collect();
        self.jobs.push(Job::ListDrafts { account: account.clone(), since: self.lists, open });
    }

    pub(super) fn forget_known(&mut self, draft: &str) {
        self.touch_draft(draft);
        self.gone_drafts.extend(self.known_drafts.iter().filter(|k| k.draft == draft).map(|k| k.message.clone()));
        self.known_drafts.retain(|k| k.draft != draft);
    }

    /// The Draft markers (REQ-CMP-04) a freshly mirrored mailbox needs: the
    /// mirror holds the provider's labels only, and a reply saved here is
    /// compose's to know. A draft being sent or discarded has none.
    pub fn draft_marks(&self) -> DraftMarks {
        let ended: std::collections::HashSet<&str> =
            self.sends.iter().filter_map(|s| s.draft.as_deref()).chain(self.discarded.values().filter_map(|c| c.draft_id.as_deref())).collect();
        let (over, live): (Vec<&KnownDraft>, Vec<&KnownDraft>) = self.known_drafts.iter().partition(|k| ended.contains(k.draft.as_str()));
        let open = self.composers.values().filter(|c| c.has_content() && (c.draft_id.is_some() || c.saving || self.closed.contains(&c.id)));
        DraftMarks {
            ended: self.gone_drafts.iter().chain(over.iter().map(|k| &k.message)).map(|id| MessageId::new(id.as_str())).collect(),
            replies: open
                .filter_map(|c| Some((c.account.clone(), c.reply_thread.clone()?)))
                .chain(live.iter().filter_map(|k| Some((k.account.clone(), ThreadId::new(k.thread.as_deref()?)))))
                .collect(),
        }
    }

    /// A reply as it was opened: nothing to keep.
    pub(super) fn untouched(&self, id: ComposerId) -> bool {
        self.composers.get(&id).is_some_and(|c| !c.dirty() && !c.saving && c.draft_id.is_none()) && !self.kept.contains_key(&id)
    }

    pub(super) fn drop_untouched(&mut self, id: ComposerId) {
        self.composers.remove(&id);
        self.parked.retain(|_, v| *v != id);
        self.hosts.retain(|_, v| *v != id);
    }

    /// Discard (REQ-CMP-46): the provider draft is deleted; the composer is
    /// kept while its undo entry lives. Returns the undo key.
    pub fn discard(&mut self, id: ComposerId) -> Option<String> {
        let unchecked = self.unchecked(id);
        let mut c = self.composers.remove(&id)?;
        let was_kept = self.unkeep(id);
        if unchecked {
            // Gmail's draft may be another one by now: it stays.
            c.draft_id = None;
        }
        self.parked.retain(|_, v| *v != id);
        self.hosts.retain(|_, v| *v != id);
        if let Some(d) = &c.draft_id {
            let seen = self.seen(&c);
            self.drop_later(c.account.clone(), d.clone(), seen, Why::Discarded, None, Some(c.subject.clone()));
        } else if was_kept {
            // At once: it does not come back at the next start.
            self.keep_kept_now();
        }
        self.seq += 1;
        let key = c.draft_id.clone().unwrap_or_else(|| format!("local-discard-{}", self.seq));
        self.discarded.insert(key.clone(), c);
        Some(key)
    }

    /// Undo a discard: recreate the provider draft with the same content.
    pub fn restore_discard(&mut self, key: &str) -> Option<ComposerId> {
        let mut c = self.discarded.remove(key)?;
        c.saving = false;
        if let Some(a) = c.awaits.as_mut() {
            // An answer that came meanwhile found nothing to fill.
            a.stage = Default::default();
        }
        let id = c.id;
        self.composers.insert(id, c);
        self.ask_originals();
        self.save_as_new(id);
        Some(id)
    }

    /// A discard whose undo entry is gone for good.
    pub fn forget_discard(&mut self, key: &str) {
        self.discarded.remove(key);
    }

    /// Fetch a draft as the provider has it now (REQ-CMP-47). The result
    /// waits under the returned number for whoever asked: [`Self::take_opened`].
    pub fn fetch_draft(&mut self, account: &AccountId, find: DraftRef) -> u64 {
        self.seq += 1;
        let token = self.seq;
        let now = self.now();
        if self.online {
            self.opening.push((token, now));
            self.jobs.push(Job::OpenDraft { token, account: account.clone(), find });
        } else {
            self.opened.push((token, now, Err(OPEN_OFFLINE.into())));
        }
        token
    }

    /// The fetched draft, or why there is none, once it is here.
    pub fn take_opened(&mut self, token: u64) -> Option<Result<Fetched, String>> {
        let i = self.opened.iter().position(|(t, ..)| *t == token)?;
        Some(self.opened.remove(i).2)
    }

    /// The fetch is still under way, or its result is here.
    pub fn is_opening(&self, token: u64) -> bool {
        self.opening.iter().any(|(t, _)| *t == token) || self.opened.iter().any(|(t, ..)| *t == token)
    }

    pub fn has_opened(&self) -> bool {
        !self.opened.is_empty()
    }

    /// End fetches that never answered, and drop results whose window closed.
    pub fn tidy_opened(&mut self) {
        let now = self.now();
        self.opened.retain(|(_, at, _)| now - at < OPEN_KEPT_MS);
        let (late, open) = std::mem::take(&mut self.opening).into_iter().partition(|(_, at)| now - at >= OPEN_WAIT_MS);
        self.opening = open;
        self.opened.extend(Vec::into_iter(late).map(|(t, _): (u64, i64)| (t, now, Err(OPEN_OFFLINE.into()))));
    }

    /// The composer that has this draft open, or holds text of it that is
    /// not at the provider yet: that one is shown, nothing is fetched.
    pub fn draft_here(&self, draft: &str) -> Option<ComposerId> {
        let c = self.composers.values().find(|c| c.draft_id.as_deref() == Some(draft))?;
        (!self.closed.contains(&c.id) || c.dirty() || c.saving).then_some(c.id)
    }

    /// Put a fetched draft in a composer (REQ-CMP-47), with where it belongs:
    /// `Some(thread)` inline in that thread, `None` in a compose window.
    /// Nothing is written to the provider until an edit.
    pub fn open_draft(&mut self, f: Fetched, synced_thread: impl Fn(&str, Option<&str>) -> Option<ThreadId>) -> OpenDraft {
        let Fetched { account, draft, raw, parts } = f;
        let did = draft.provider_draft_id.clone();
        if self.sends.iter().any(|s| s.draft.as_deref() == Some(did.as_str())) {
            return OpenDraft::BeingSent;
        }
        if let Some(id) = self.draft_here(&did) {
            return if self.closed.remove(&id) { OpenDraft::Show(id, self.composers[&id].reply_thread.clone()) } else { OpenDraft::AlreadyOpen(id) };
        }
        let mut older = None;
        if let Some((id, same)) = self.composers.values().find(|c| c.draft_id.as_ref() == Some(&did)).map(|c| (c.id, c.base.as_ref() == Some(&draft.provider_message_id))) {
            if same {
                // Closed here, and still what the provider has.
                self.closed.remove(&id);
                return OpenDraft::Show(id, self.composers[&id].reply_thread.clone());
            }
            older = Some(id);
        }
        let id = self.alloc();
        let thread = synced_thread(draft.thread_id.as_deref().unwrap_or(""), parts.in_reply_to.as_deref());
        let known = KnownDraft { account: account.clone(), draft: did, message: draft.provider_message_id.clone(), thread: draft.thread_id.clone() };
        let Some(c) = self.from_draft(id, Fetched { account, draft, raw, parts }, thread.clone()) else { return OpenDraft::Unread };
        if let Some(old) = older {
            self.closed.remove(&old);
            self.composers.remove(&old);
            self.parked.retain(|_, v| *v != old);
            self.hosts.retain(|_, v| *v != old);
        }
        let (account, draft) = (known.account.clone(), known.draft.clone());
        self.remember(known);
        self.wanted(&account, &draft);
        self.composers.insert(id, c);
        self.ask_originals();
        OpenDraft::Show(id, thread)
    }

    /// A composer with everything a fetched draft holds, or none: never one
    /// with a part of it.
    pub(super) fn from_draft(&self, id: ComposerId, f: Fetched, thread: Option<ThreadId>) -> Option<Composer> {
        let account = f.account.clone();
        caught_now(|| self.filled_from(id, f, thread)).map_err(|place| tracing::warn!(account = %account.as_str(), place, "draft: it could not be put in a composer")).ok()
    }

    fn filled_from(&self, id: ComposerId, f: Fetched, thread: Option<ThreadId>) -> Composer {
        let Fetched { account, draft, raw, parts } = f;
        let (from, name) = parts.from.clone();
        let mut c = Composer::new(id, Kind::New, account.clone(), from.clone(), self.now());
        match self.identities.account(&account).and_then(|a| a.alias(&from)) {
            Some(al) => self.apply_alias(&mut c, &al),
            None => c.from_name = name,
        }
        c.awaits = parts.original.as_deref().map(|v| super::whole::Awaited::from_header(v, &account));
        let lost = super::reopen::fill(&mut c, parts);
        c.draft_id = Some(draft.provider_draft_id);
        c.base = Some(draft.provider_message_id);
        if thread.is_some() || c.in_reply_to.is_some() {
            c.thread = draft.thread_id.as_deref().map(ThreadId::new);
        }
        if let Some(t) = &thread {
            c.kind = Kind::Reply;
            c.reply_thread = Some(t.clone());
        }
        if lost {
            c.formatted = Some(Box::new(Formatted { opened: c.clone(), raw, unsaved: false }));
        }
        c
    }

    /// The answer about a draft's formatting (REQ-CMP-55): go on and save as
    /// Fini writes mail, or put back what was opened.
    pub fn answer_formatting(&mut self, id: ComposerId, go_on: bool) {
        let now = self.now();
        let Some(c) = self.composers.get_mut(&id) else { return };
        let Some(f) = c.formatted.take() else { return };
        if go_on {
            c.touch(now);
            self.save_now(id);
        } else {
            // Where it is saved can have changed since: a discard undone.
            let now = Composer { formatted: Some(f.clone()), ..f.opened };
            let was = std::mem::replace(c, now);
            (c.id, c.message_id, c.draft_id, c.base, c.unanswered) = (was.id, was.message_id, was.draft_id, was.base, was.unanswered);
            (c.saving, c.edited_at_ms, c.saved_at_ms) = (was.saving, was.edited_at_ms, was.saved_at_ms);
        }
    }

    /// Composers whose edit waits for that answer.
    pub fn asking(&self) -> Vec<ComposerId> {
        self.composers.values().filter(|c| c.asks()).map(|c| c.id).collect()
    }

    // ----------------------------------------------------------------- send

    /// Why Send cannot go ahead, or must ask first (REQ-CMP-07/23/24/26).
    /// `Err(msg)` blocks; `Ok(Some(msg))` asks once; `Ok(None)` sends.
    pub fn preflight(&mut self, id: ComposerId) -> Result<Option<String>, String> {
        self.recipients_stay(id);
        if self.needs_from(id) {
            return Err("Choose a From address before sending.".into());
        }
        if self.unchecked(id) && self.composers.get(&id).is_some_and(|c| c.draft_id.is_some()) {
            return Err("Fini has not looked at this draft in Gmail yet. Send it when you are online.".into());
        }
        let now = self.now();
        let without = self.without_original(id)?;
        let c = self.composers.get_mut(&id).ok_or("no composer")?;
        if c.has_invalid_recipient() {
            return Err("Fix the address shown in red before sending.".into());
        }
        if !c.has_recipient() {
            return Err("Add a recipient before sending.".into());
        }
        let size = mime::build(c, 0).ok_or(NOT_PREPARED)?.len() as u64;
        if size > GMAIL_LIMIT {
            return Err(size_line(size));
        }
        let confirm = |c: &mut Composer, key: &str, text: String| -> Option<String> {
            if c.confirm_pending.as_deref() == Some(key) {
                c.confirm_pending = None;
                None
            } else {
                c.confirm_pending = Some(key.to_string());
                Some(text)
            }
        };
        if let Some(ask) = without {
            if let Some(t) = confirm(c, super::whole::CONFIRM, ask.into()) {
                return Ok(Some(t));
            }
            if let Some(a) = c.awaits.as_mut() {
                a.without = true;
            }
        }
        if c.formatted.is_some() {
            if let Some(t) = confirm(c, "formatting", "This draft has formatting that Fini cannot keep. Press ⌘↩ again to send it without.".into()) {
                return Ok(Some(t));
            }
            if c.formatted.take().is_some_and(|f| f.unsaved) {
                // An undone send has it to save.
                c.touch(now);
            }
        }
        if c.bcc_only {
            if let Some(t) = confirm(c, "bcc", "You were Bcc'd on this message. Replying to all reveals that. Press ⌘↩ again to send.".into()) {
                return Ok(Some(t));
            }
            c.bcc_only = false;
        }
        let words = ["attached", "attachment", "enclosed"];
        let mentions = {
            let t = format!("{} {}", c.subject, c.body).to_lowercase();
            words.iter().any(|w| t.split(|ch: char| !ch.is_alphanumeric()).any(|x| x.starts_with(w)))
        };
        if mentions && c.attachments.iter().all(|a| a.inline_cid.is_some()) && c.forward_headers.is_empty() {
            if let Some(t) = confirm(c, "attach", "You mentioned an attachment, but nothing is attached. Press ⌘↩ again to send anyway.".into()) {
                return Ok(Some(t));
            }
        }
        Ok(None)
    }

    /// Fini is about to end: an Outbox whose last save failed, or has no answer
    /// yet, is saved now, and a message that is in neither file is written to the other one.
    /// `until`: how long it may wait for the disk.
    pub(super) fn save_again(&mut self, until: Instant) {
        if self.save_failed || self.outbox_waits() {
            let _ = self.save_sends(until);
        }
        if self.save_failed && !self.unsaved_sends().is_empty() {
            self.keep_kept_now();
        }
    }

    /// How many messages the quit question is about.
    pub fn quit_waits(&self) -> usize {
        if self.save_failed || self.quit_all { self.sends.len() } else { self.held_keys().len() }
    }

    pub fn quit_case(&self) -> QuitCase {
        let draft = |s: &StoredSend| s.was.is_some() && !self.in_part.contains(&s.key) && self.held.get(&s.key).is_some_and(|c| c.calendar_reply.is_none());
        match () {
            () if !self.save_failed => QuitCase::Later,
            () if !self.not_drafts && self.kept_file.is_some() && self.unsaved_sends().is_empty() && self.sends.iter().all(draft) => QuitCase::Drafts,
            () => QuitCase::Lost,
        }
    }

    /// Put the quit question, if there is a message to ask about: one in its
    /// hold, or any while the Outbox is not saved.
    pub(super) fn ask_to_quit(&mut self) -> bool {
        self.quit_all = self.save_failed;
        self.not_drafts = false;
        if self.quit_waits() == 0 {
            return false;
        }
        if self.save_failed {
            // Those of an earlier start, as Undo and Edit would give them.
            let unread: Vec<StoredSend> = self.sends.iter().filter(|s| !self.held.contains_key(&s.key)).cloned().collect();
            for s in unread {
                let (c, whole) = self.taken_back(&s);
                self.read_in(s.key, c, whole);
            }
        }
        self.quit = Some(QuitState::Asking);
        true
    }

    fn read_in(&mut self, key: String, c: Composer, whole: bool) {
        if !self.held.contains_key(&key) {
            if !whole {
                self.in_part.insert(key.clone());
            }
            self.held.insert(key, c);
        }
    }

    /// *Quit and Keep as Draft* (D237). Whether Fini can end now; if not, the
    /// question stays and says how things are.
    pub(super) fn keep_as_drafts(&mut self) -> bool {
        let until = Instant::now() + super::outbox_write::SAVE_WAIT;
        self.save_again(until);
        if self.quit != Some(QuitState::Asking) || self.quit_case() != QuitCase::Drafts {
            return false;
        }
        // The texts first. Until the Outbox's file has none of them, it counts.
        let listed = std::mem::take(&mut self.in_outbox);
        self.quit = Some(QuitState::AsDrafts);
        let written = self.keep_kept_now();
        let emptied = if written { self.save_sends(until) } else { None };
        // After an error no older write lands, and the store knows what the
        // file has: a write may have landed that was not heard of. Without an
        // answer one may still land.
        if emptied.as_ref().is_some_and(|r| r.is_ok() || self.store.lists_none()) {
            tracing::info!(messages = self.sends.len(), "quit: the messages are kept as drafts");
            return true;
        }
        tracing::warn!("quit: the messages could not be kept as drafts");
        if !written {
            self.in_outbox = listed;
        }
        // Otherwise that file may be gone all the same: the texts stay where
        // they are until a save works.
        self.quit = Some(QuitState::Asking);
        self.not_drafts = true;
        self.follow_outbox();
        if written && emptied.is_none() {
            // The write without them may still land.
            self.persist();
        }
        false
    }

    /// *Send Now and Quit*: every hold ends. While the Outbox is not saved,
    /// what is queued is tried now too; one that may have gone still waits
    /// until a look in Sent can tell.
    pub(super) fn send_before_quit(&mut self) -> Vec<String> {
        if self.save_failed {
            let now = self.now();
            for s in self.sends.iter_mut().filter(|s| matches!(s.state, SendState::Queued { .. })) {
                s.next_try_ms = now;
            }
        }
        self.release_due(true)
    }

    /// Put a message into its undo-send hold (05 D5, REQ-CMP-28/38): the
    /// entry is on its way to the store when this returns. Returns the key and release time; `None` if the message can't be
    /// built, and then it stays as it was.
    pub fn hold(&mut self, id: ComposerId, done_thread: Option<ThreadId>) -> Option<(String, i64)> {
        let mut c = self.composers.remove(&id)?;
        let now = self.now();
        self.seq += 1;
        let key = c.draft_id.clone().unwrap_or_else(|| format!("local-{}-{}", now, self.seq));
        let was = super::store::Was { message_id: c.message_id.clone(), rev: c.rev, at_ms: now };
        // Each press of Send is its own message, whatever its draft was
        // called: a retry is recognised in Sent by this id (REQ-CMP-31).
        let draft_id = std::mem::replace(&mut c.message_id, Composer::new_message_id(&c.from, now, &format!("s{}", self.seq)));
        let Some(rfc822) = mime::build(&c, now / 1000) else {
            // It stays the draft it was.
            c.message_id = draft_id;
            self.composers.insert(id, c);
            return None;
        };
        self.rests.remove(&id);
        self.parked.retain(|_, v| *v != id);
        c.warnings.retain(|w| w != super::rest::NOT_BUILT);
        // Pending draft writes would race the send: the draft is superseded.
        c.saving = false;
        let release = now + self.settings.undo_secs as i64 * 1000;
        let entry = StoredSend {
            key: key.clone(),
            account: c.account.to_string(),
            draft: c.draft_id.clone(),
            thread: c.thread.as_ref().map(|t| t.to_string()),
            rfc822: rfc822.into(),
            release_at_ms: release,
            state: SendState::Held,
            done_thread: done_thread.map(|t| t.to_string()),
            snapshot: snapshot(&c),
            attempts: 0,
            next_try_ms: release,
            draft_gone: c.draft_gone,
            send_anyway: false,
            seen: self.seen(&c),
            unsure_since_ms: None,
            was: Some(was.clone()),
        };
        tracing::info!(account = %entry.account, key = %key, release_in_ms = release - now, "send: held");
        // A draft's key comes back when it is cancelled and sent again.
        self.confirmed.retain(|k| *k != key);
        self.in_part.remove(&key);
        self.sends.push(entry);
        self.held.insert(key.clone(), c);
        // The draft leaves its file once a file has the message.
        self.outbox.unkept |= self.unkeep(id);
        self.not_heard_yet(was, release - now);
        self.persist();
        Some((key, release))
    }

    /// The Done of Send and Done ran after the message went into its hold:
    /// Undo Send takes it back too. Whether the message is still held.
    pub fn done_ran(&mut self, key: &str, thread: &ThreadId) -> bool {
        let Some(s) = self.sends.iter_mut().find(|s| s.key == key && s.state == SendState::Held) else { return false };
        s.done_thread = Some(thread.to_string());
        self.persist();
        true
    }

    /// Cancel a held send (REQ-CMP-29): the composer comes back unchanged.
    pub fn cancel_hold(&mut self, key: &str) -> Option<(ComposerId, Option<ThreadId>)> {
        let pos = self.sends.iter().position(|s| s.key == key && s.state == SendState::Held)?;
        let s = self.sends.remove(pos);
        self.done_later.remove(key);
        let c = self.held.remove(key).unwrap_or_else(|| self.taken_back(&s).0);
        let id = c.id;
        self.closed.remove(&id);
        self.composers.insert(id, c);
        self.stays_kept(id, &s);
        self.persist_without();
        Some((id, s.done_thread.as_deref().map(ThreadId::new)))
    }

    /// A message of the Outbox in a composer after a start (D228), and whether
    /// it is all of it.
    pub(super) fn taken_back(&mut self, s: &StoredSend) -> (Composer, bool) {
        let id = self.alloc();
        super::back::composer(s, id, self.now())
    }

    /// At the start: read the long messages beside the window's thread, so
    /// that Undo and Edit find them read.
    fn read_back(&mut self) {
        let long: Vec<StoredSend> = self.sends.iter().filter(|s| s.rfc822.len() > super::back::LONG && !self.held.contains_key(&s.key)).cloned().collect();
        for s in long {
            let id = self.alloc();
            self.jobs.push(Job::ReadBack { entry: Box::new(s), id, now: self.now() });
        }
    }

    /// The newest send in its hold that can still go out, and whose toast
    /// does not wait for the file (REQ-CMP-38).
    pub fn counting_down(&self) -> Option<&StoredSend> {
        self.sends.iter().filter(|s| s.state == SendState::Held && !self.cannot_go(s) && !self.toast_waits(&s.key)).max_by_key(|s| s.release_at_ms)
    }

    /// What a window that followed the send `key` says once its hold is over
    /// (REQ-CMP-28). A send that is gone is "sent" only if the provider
    /// confirmed it; one called off says nothing.
    pub fn after_hold(&self, key: &str) -> Option<Toast> {
        match self.sends.iter().find(|s| s.key == key) {
            Some(_) if self.toast_waits(key) => None,
            Some(s) if s.state == SendState::Sending => Some(Toast::on_its_way(key)),
            Some(_) => Some("Message in Outbox".into()),
            None => self.confirmed.iter().any(|k| k == key).then(|| "Message sent".into()),
        }
    }

    pub fn held_keys(&self) -> Vec<String> {
        self.sends.iter().filter(|s| s.state == SendState::Held).map(|s| s.key.clone()).collect()
    }

    /// Release every hold that has expired (or all of them for Send Now and
    /// Quit). Returns the released keys, whose undo entries leave the stack.
    /// A hold found more than 15 minutes past its release in a running
    /// process (the Mac slept, or nothing ticked) is not sent: it becomes
    /// Overdue and asks, as at launch (REQ-CMP-40, D168). Its key is
    /// returned too, since its undo entry is gone either way.
    /// A hold the file does not have yet stays one (D236).
    pub fn release_due(&mut self, all: bool) -> Vec<String> {
        if self.quit == Some(QuitState::AsDrafts) {
            return vec![];
        }
        self.toasts_due();
        let now = self.now();
        let mut out = vec![];
        let mut changed = false;
        for i in 0..self.sends.len() {
            let stays = !all && self.stays_held(&self.sends[i]);
            let s = &mut self.sends[i];
            // The clock was set back: the wait starts again, and is never longer.
            s.unsure_since_ms = s.unsure_since_ms.map(|t| t.min(now));
            // Settings no longer has its account. If that comes back (D260), the message
            // may be old by then: the person is asked, also after a relaunch.
            if matches!(s.state, SendState::Held | SendState::Queued { .. }) && self.removed.contains(&AccountId::new(s.account.clone())) {
                if s.state == SendState::Held {
                    out.push(s.key.clone());
                }
                s.state = SendState::Overdue;
                changed = true;
                continue;
            }
            if stays {
                continue;
            }
            if !all && s.state == SendState::Held && now - s.release_at_ms > OVERDUE_MS {
                tracing::warn!(account = %s.account, key = %s.key, late_ms = now - s.release_at_ms, "send: overdue");
                s.state = SendState::Overdue;
                out.push(s.key.clone());
                changed = true;
                continue;
            }
            let s = &self.sends[i];
            let due = match &s.state {
                SendState::Held => all || s.release_at_ms <= now,
                SendState::Queued { .. } => self.online && s.next_try_ms <= now && s.may_try(now),
                _ => false,
            };
            // At launch the engine can look before the account is connected.
            let due = due && self.backends.contains_key(&AccountId::new(s.account.clone())) && !self.strangers.contains(&s.key);
            if due && !self.online {
                // The hold is over, but the user is offline by choice.
                let s = &mut self.sends[i];
                out.push(s.key.clone());
                s.state = SendState::Queued { error: OFFLINE.into() };
                s.next_try_ms = now;
                changed = true;
            } else if due {
                let s = &mut self.sends[i];
                if s.state == SendState::Held {
                    out.push(s.key.clone());
                }
                s.state = SendState::Sending;
                s.attempts += 1;
                changed = true;
                tracing::info!(account = %s.account, key = %s.key, attempt = s.attempts, "send: released");
                let msg = OutgoingMessage {
                    account: AccountId::new(s.account.clone()),
                    // Fini sends the frozen bytes; the draft is deleted after.
                    draft: None,
                    thread: s.thread.as_deref().map(ThreadId::new),
                    rfc822: s.rfc822.to_vec(),
                };
                let draft = match &s.draft {
                    _ if s.send_anyway => DraftCheck::Skip,
                    _ if s.draft_gone => DraftCheck::Gone,
                    Some(d) => DraftCheck::Look(d.clone()),
                    None => DraftCheck::Skip,
                };
                let job = Job::Send { key: s.key.clone(), account: msg.account.clone(), msg, again: s.attempts > 1 || s.unsure_since_ms.is_some(), draft };
                self.goes_after_write(i, job);
            }
        }
        if changed || self.sends.iter().any(|s| s.state == SendState::Sending) {
            self.persist();
        }
        out
    }

    /// At launch or wake (REQ-CMP-40): overdue holds at most 15 minutes late
    /// go at once; later ones wait for *Send now*, *Edit* or *Discard*.
    /// Holds still in the future resume (their keys are returned so the
    /// window can put them back on the undo stack).
    pub fn recover(&mut self) -> Vec<(String, AccountId, i64)> {
        self.recovered = true;
        let now = self.now();
        let mut resume = vec![];
        for s in &mut self.sends {
            match s.state {
                // On its way when the app ended: its hold was over, so it goes
                // on like any other waiting send, after a look in Sent.
                SendState::Sending => {
                    s.state = SendState::Queued { error: UNSURE.into() };
                    s.unsure_since_ms = Some(now);
                    s.next_try_ms = now + super::store::UNSURE_WAIT_MS;
                }
                SendState::Held => {
                    if s.release_at_ms > now {
                        s.state = SendState::Held;
                        resume.push((s.key.clone(), AccountId::new(s.account.clone()), s.release_at_ms));
                    } else if now - s.release_at_ms > OVERDUE_MS {
                        tracing::warn!(account = %s.account, key = %s.key, late_ms = now - s.release_at_ms, "send: overdue");
                        s.state = SendState::Overdue;
                    } else {
                        s.state = SendState::Held;
                        s.release_at_ms = now;
                    }
                }
                _ => {}
            }
        }
        if self.sends.is_empty() {
            // Nothing to write: a file left alone is not said twice.
            self.wake();
        } else {
            self.persist();
        }
        self.release_due(false);
        resume
    }

    /// Before the store is set aside (D271): every message in the Outbox waits for the
    /// person's answer. The mail may come from another Mac that has the same Outbox, so each
    /// may already have been sent, and *Send now* looks in Sent first.
    ///
    /// `Ok`: the file says so, and these keys' undo entries leave the stack. `Err`: the disk
    /// refuses, or has not answered by `until`. Then all is as it was, and if the file is
    /// marked as out of date the next start asks about each message (D223).
    pub fn all_ask(&mut self, until: Instant) -> Result<Vec<String>, String> {
        let now = self.now();
        let was: Vec<_> = self.sends.iter().map(|s| (s.state.clone(), s.unsure_since_ms)).collect();
        for s in &mut self.sends {
            s.state = SendState::Overdue;
            s.unsure_since_ms.get_or_insert(now);
        }
        // Also with none: a file that could not be read may have some.
        let saved = self.save_sends(until);
        if let Some(Ok(())) = saved {
            self.aside.clear();
            self.wake();
            return Ok(self.sends.iter().zip(was).filter(|(_, w)| w.0 == SendState::Held).map(|(s, _)| s.key.clone()).collect());
        }
        for (s, (state, unsure)) in self.sends.iter_mut().zip(was) {
            (s.state, s.unsure_since_ms) = (state, unsure);
        }
        // A write without an answer may still land.
        self.persist();
        Err(saved.and_then(Result::err).unwrap_or_else(|| "no answer".into()))
    }

    /// The overdue send the user is asked about now.
    pub fn overdue_asked(&self) -> Option<&StoredSend> {
        self.sends.iter().find(|s| s.state == SendState::Overdue && !self.aside.contains(&s.key))
    }

    /// Escape on that question: nothing is sent or dropped.
    pub fn put_aside(&mut self, key: &str) {
        self.aside.insert(key.to_string());
    }

    /// The overdue prompt's answers.
    pub fn overdue(&mut self, key: &str, choice: &str) -> Option<ComposerId> {
        if !self.sends.iter().any(|s| s.key == key && s.state == SendState::Overdue) {
            return None;
        }
        self.outbox_action(key, choice)
    }

    /// The Outbox's *Send now*, *Edit* and *Discard* (REQ-CMP-31, D168), for
    /// a send in its hold, queued after a failure, or overdue. A send on its
    /// way to the provider takes none of them. *Edit* returns the composer to
    /// show; *Discard* drops the send and leaves the provider draft, if any,
    /// in Drafts. The caller drops the key's undo entry.
    pub fn outbox_action(&mut self, key: &str, choice: &str) -> Option<ComposerId> {
        let pos = self.sends.iter().position(|s| s.key == key && s.state != SendState::Sending)?;
        self.aside.remove(key);
        match choice {
            "send_now" => {
                let now = self.now();
                let s = &mut self.sends[pos];
                if s.unsure_since_ms.is_some() {
                    // As soon as a look in Sent can tell, and not before.
                    if s.asks_if_sent() {
                        s.state = SendState::Queued { error: UNSURE.into() };
                    }
                    s.next_try_ms = now;
                    self.persist();
                    self.release_due(false);
                    return None;
                }
                // Released as a hold due now: it skips the backoff and is
                // never judged overdue. Offline by choice still holds it.
                s.send_anyway |= s.asks_about_draft();
                s.state = SendState::Held;
                s.release_at_ms = now;
                s.next_try_ms = now;
                self.no_undo_time(pos);
                self.release_due(false);
                None
            }
            "edit" => {
                let homeless = self.cannot_go(&self.sends[pos]);
                let s = self.sends.remove(pos);
                self.done_later.remove(key);
                tracing::info!(account = %s.account, key = %s.key, "send: back to compose");
                let mut c = self.held.remove(key).unwrap_or_else(|| self.taken_back(&s).0);
                let id = c.id;
                if s.unsure_since_ms.is_some() {
                    c.warnings.retain(|w| w != MAYBE_SENT);
                    c.warnings.push(MAYBE_SENT.into());
                }
                if s.state == SendState::Overdue && s.draft_gone {
                    // The person knows: from here it is a new message.
                    c.draft_gone = false;
                    c.touch(self.now());
                }
                self.closed.remove(&id);
                self.composers.insert(id, c);
                if homeless {
                    self.lose_account(id);
                }
                self.stays_kept(id, &s);
                self.persist_without();
                self.save_now(id);
                Some(id)
            }
            _ => {
                let s = self.sends.remove(pos);
                self.done_later.remove(key);
                tracing::info!(account = %s.account, key = %s.key, "send: discarded");
                self.held.remove(key);
                if s.unsure_since_ms.is_some() {
                    self.notices.push(maybe_sent_discarded(&super::elsewhere::named(&s.snapshot.subject)));
                }
                self.persist_without();
                None
            }
        }
    }

    /// What the Outbox view lists: (subject line, status text) (REQ-CMP-31).
    pub fn outbox(&self) -> Vec<(String, String)> {
        self.sends
            .iter()
            .filter(|s| !matches!(s.state, SendState::Held))
            .map(|s| (s.snapshot.subject.clone(), self.outbox_status(s)))
            .collect()
    }

    /// The send's account is gone from Settings, or it is of another account:
    /// it can never go out.
    pub fn cannot_go(&self, s: &StoredSend) -> bool {
        s.state != SendState::Sending && (self.removed.contains(&AccountId::new(s.account.clone())) || self.strangers.contains(&s.key))
    }

    /// One send's line in the Outbox (D168).
    pub fn outbox_status(&self, s: &StoredSend) -> String {
        let unsure = s.unsure_since_ms.is_some();
        let not_sent = if unsure { "Not sure this was sent" } else { "Not sent" };
        match &s.state {
            _ if s.state != SendState::Sending && self.strangers.contains(&s.key) => format!("{not_sent}: its From address is not one of this account. Edit or Discard"),
            _ if self.cannot_go(s) => format!("{not_sent}: its account was removed. Edit or Discard"),
            SendState::Queued { error } if unsure && error == SIGN_IN => "Not sure this was sent. Sign in again so Fini can check Sent.".into(),
            SendState::Queued { .. } if unsure => UNSURE.into(),
            SendState::Held => {
                let secs = ((s.release_at_ms - self.now()).max(0) + 999) / 1000;
                format!("Sending in {secs} s")
            }
            // REQ-CMP-31's words: waiting for the network, not failed.
            SendState::Queued { error } if error.starts_with("Offline") || error.ends_with(WILL_RETRY) => {
                if !self.online || self.unreachable.contains(&AccountId::new(s.account.clone())) {
                    OFFLINE.into()
                } else if error.starts_with("Offline") {
                    format!("Not sent: {UNREACHED}")
                } else {
                    format!("Not sent: {error}")
                }
            }
            SendState::Queued { error } => format!("Not sent: {error}"),
            SendState::Sending => "Sending…".into(),
            SendState::Overdue if unsure => "May already have been sent. Send now, Edit or Discard".into(),
            SendState::Overdue if s.draft_gone => DRAFT_GONE.into(),
            SendState::Overdue => "Overdue — not sent. Send now, Edit or Discard".into(),
        }
    }

    /// The send that keeps an update from installing, named for the person
    /// (D168): “Subject” is waiting to send.
    pub fn blocking_send(&self) -> Option<String> {
        let s = self.sends.first()?;
        let subject = if s.snapshot.subject.trim().is_empty() { "(no subject)".to_string() } else { s.snapshot.subject.trim().to_string() };
        let more = self.sends.len() - 1;
        let what = match &s.state {
            SendState::Overdue | SendState::Queued { .. } if s.unsure_since_ms.is_some() => "may already have been sent and is waiting in the Outbox",
            SendState::Overdue => "was not sent and is waiting in the Outbox",
            SendState::Queued { .. } => "has not been sent and is waiting in the Outbox",
            _ => "is waiting to send",
        };
        Some(match more {
            0 => format!("“{subject}” {what}"),
            1 => format!("“{subject}” {what}, and 1 more message"),
            n => format!("“{subject}” {what}, and {n} more messages"),
        })
    }

    /// Take the network's state from the mailbox, at each tick and before
    /// anything is released: the user's choice, and the accounts sync cannot
    /// reach. An account that returns makes its waiting sends due at once.
    /// `addresses`: an account's own addresses and aliases, `None` for one
    /// that is not in Settings. One that has no backend yet but is listed is
    /// still being connected.
    pub fn follow(&mut self, mb: &crate::state::mailbox::Mailbox, addresses: impl Fn(&AccountId) -> Option<Vec<String>>) {
        self.strangers = self
            .sends
            .iter()
            .filter(|s| self.from_file.contains(&s.key) && addresses(&AccountId::new(s.account.clone())).is_some_and(|own| !own.iter().any(|a| addr::same(a, &s.snapshot.from))))
            .map(|s| s.key.clone())
            .collect();
        self.removed = self.sends.iter().map(|s| AccountId::new(s.account.clone())).filter(|a| !self.backends.contains_key(a) && addresses(a).is_none()).collect();
        if self.online == mb.offline_by_choice {
            self.set_online(!mb.offline_by_choice);
        }
        if mb.offline_by_choice {
            return;
        }
        let gone: HashSet<AccountId> =
            mb.accounts.iter().filter(|a| !mb.online || a.health == crate::state::mailbox::Health::Paused).map(|a| a.id().clone()).collect();
        let now = self.now();
        for s in &mut self.sends {
            let id = AccountId::new(s.account.clone());
            if matches!(s.state, SendState::Queued { .. }) && self.unreachable.contains(&id) && !gone.contains(&id) {
                s.next_try_ms = now;
            }
        }
        let back: Vec<AccountId> = self.unreachable.difference(&gone).cloned().collect();
        for a in &back {
            self.drafts_due(Some(a));
        }
        self.unreachable = gone;
    }

    /// The user's Go Offline or Go Online. Online makes every waiting send
    /// due; the next tick releases them.
    pub fn set_online(&mut self, online: bool) {
        self.online = online;
        if online {
            let now = self.now();
            for s in &mut self.sends {
                if matches!(s.state, SendState::Queued { .. }) {
                    s.next_try_ms = now;
                }
            }
            self.drafts_due(None);
        }
    }

    // ----------------------------------------------------------------- jobs

    pub fn take_jobs(&mut self) -> Vec<Job> {
        std::mem::take(&mut self.jobs)
    }

    /// Send Now and Quit waits only for sends on their way.
    pub(super) fn quit_if_sent(&mut self) {
        if matches!(self.quit, Some(QuitState::Sending { .. })) && !self.sends.iter().any(|s| s.state == SendState::Sending) {
            self.quit = Some(QuitState::Ready);
        }
    }

    pub(super) fn not_opened(&mut self, token: u64, why: &str) {
        self.opening.retain(|(t, _)| *t != token);
        self.opened.push((token, self.now(), Err(why.into())));
    }

    /// A try failed: the message waits in the Outbox with the reason.
    fn wait_after(&mut self, pos: usize, e: &SendError) {
        let now = self.now();
        let s = &mut self.sends[pos];
        // The class only: a provider's text may quote an address.
        let class = match e {
            SendError::Transient(_) => "transient",
            SendError::Unconfirmed(_) => "unconfirmed",
            SendError::AuthExpired => "auth_expired",
            SendError::Rejected(_) => "rejected",
            SendError::DraftGone => "draft_gone",
        };
        tracing::warn!(account = %s.account, key = %s.key, attempt = s.attempts, error = class, "send: failed");
        let error = match e {
            SendError::Transient(m) if m.starts_with("network") || m.starts_with("offline") => UNREACHED.to_string(),
            SendError::Transient(m) => format!("{m}{WILL_RETRY}"),
            SendError::Unconfirmed(_) => UNSURE.to_string(),
            SendError::AuthExpired => SIGN_IN.to_string(),
            SendError::Rejected(m) => m.clone(),
            SendError::DraftGone => DRAFT_GONE.to_string(),
        };
        s.state = SendState::Queued { error };
        // Backoff: 30 s doubling, at most 15 minutes (REQ-CMP-31).
        s.next_try_ms = now + super::rest::growing(s.attempts, 15 * 60 * 1000);
    }

    /// Apply a finished provider call.
    pub fn apply(&mut self, done: Done) {
        let Some(done) = self.after_removal(done) else { return };
        match done {
            Done::DraftSaved { composer, account, rev, result } => {
                let now = self.now();
                let sent = self.out.remove(&composer);
                let Some(c) = self.composers.get_mut(&composer) else {
                    // Sent or discarded meanwhile: a draft created now is orphaned.
                    let held = self.held.values_mut().find(|c| c.id == composer);
                    let of_message = held.is_some();
                    if let Ok(d) = result {
                        // A send in its hold is checked against its draft, and
                        // an undone one goes on in it.
                        let discarded = self.discarded.values().find(|c| c.id == composer).map(|c| c.subject.clone());
                        let still_needed = self.sends.iter().any(|s| s.draft.as_deref() == Some(d.provider_draft_id.as_str()));
                        if let Some(c) = held {
                            // Undo Send goes on from this save.
                            c.base = Some(d.provider_message_id.clone());
                            c.unanswered.clear();
                        }
                        if !still_needed && of_message {
                            self.drop_once_filed(composer, account, d);
                        } else if !still_needed {
                            self.drop_draft(account, d, if discarded.is_some() { Why::Discarded } else { Why::Sent }, discarded);
                        }
                    } else if let Some(c) = held {
                        c.unanswered.extend(sent);
                    }
                    return;
                };
                c.saving = false;
                match result {
                    Ok(d) => {
                        self.rests.remove(&composer);
                        if c.account != account {
                            // Moved meanwhile: drop the copy in the old account.
                            let subject = Some(c.subject.clone());
                            self.drop_draft(account, d, Why::Moved, subject);
                            return;
                        }
                        if c.draft_id.as_ref().is_some_and(|x| *x != d.provider_draft_id) {
                            // The other version was chosen meanwhile.
                            let subject = Some(c.subject.clone());
                            self.drop_draft(account, d, Why::Other, subject);
                            return;
                        }
                        c.draft_id = Some(d.provider_draft_id.clone());
                        c.base = Some(d.provider_message_id.clone());
                        c.unanswered.clear();
                        c.saved_rev = c.saved_rev.max(rev);
                        c.saved_at_ms = Some(now);
                        let known = KnownDraft { account, draft: d.provider_draft_id.clone(), message: d.provider_message_id.clone(), thread: d.thread_id.clone() };
                        if let Some(f) = c.formatted.as_mut() {
                            f.unsaved = false;
                        }
                        let id = c.id;
                        self.wanted(&known.account, &known.draft);
                        self.forget_known(&known.draft);
                        self.gone_drafts.remove(&known.message);
                        self.remember(known);
                        if !self.composers[&id].dirty() {
                            self.kept_done(id);
                        } else if self.kept.contains_key(&id) {
                            self.keep_kept();
                        }
                        if self.composers[&id].dirty() {
                            let c = self.composers.get_mut(&id).unwrap();
                            c.edited_at_ms = c.edited_at_ms.or(Some(now));
                            // Typing stopped long enough ago: don't wait for the next tick.
                            if c.edited_at_ms.is_some_and(|t| now - t >= AUTOSAVE_MS) {
                                self.save_now(id);
                            }
                        }
                    }
                    Err(ProviderError::NotFound) if c.draft_id.is_some() => {
                        // Sent or deleted elsewhere: recreate on the next save.
                        c.draft_id = None;
                        c.draft_gone = true;
                        super::elsewhere::line(c, super::elsewhere::RECREATED);
                        self.kept_revs.remove(&composer);
                    }
                    Err(e) => {
                        // It may have arrived all the same.
                        c.unanswered.extend(sent);
                        c.unanswered.dedup();
                        if c.account != account {
                            // It moved meanwhile: that says nothing of the new place.
                            return;
                        }
                        // A formatted draft is saved as it was opened: `rev` is not its own.
                        let at = if c.formatted.is_some() { c.rev } else { rev };
                        self.rest(composer, at, e != stopped());
                        // On this Mac too until Gmail has it (D226).
                        self.keep_waiting(composer);
                    }
                }
            }
            Done::DraftElsewhere { composer, account, draft, raw } => self.found_elsewhere(composer, account, draft, raw),
            Done::DraftDropped { account, draft, result } => self.draft_dropped(&account, &draft, result),
            Done::KeptChecked { composer, account, result } => self.kept_checked(composer, account, result),
            Done::KeptWritten { no, result } => self.kept_written(no, result),
            Done::SendsWritten { no, result } => self.sends_written(no, result),
            Done::BackRead { key, composer } => {
                if let (Some((mut c, whole)), Some(s)) = (composer, self.sends.iter().find(|s| s.key == key)) {
                    super::back::has_draft(&mut c, s, whole);
                    self.read_in(key, *c, whole);
                }
            }
            Done::OriginalRead { composer, message, read } => self.original_read(composer, &message, read),
            Done::Sent { key, result } => {
                let now = self.now();
                let Some(pos) = self.sends.iter().position(|s| s.key == key) else { return };
                match result {
                    Ok(_) => {
                        let s = self.sends.remove(pos);
                        tracing::info!(account = %s.account, key = %s.key, "send: accepted");
                        crate::reader::invite::mail_ended(&AccountId::new(s.account.clone()), &s.key, true);
                        self.held.remove(&s.key);
                        self.confirmed.push_back(s.key.clone());
                        if self.confirmed.len() > CONFIRMED_KEPT {
                            self.confirmed.pop_front();
                        }
                        if let Some(d) = s.draft {
                            self.forget_known(&d);
                            let mut seen = s.seen;
                            seen.tried.push(super::kept::fingerprint(&s.rfc822));
                            self.drop_later(AccountId::new(s.account), d, seen, Why::Sent, None, Some(s.snapshot.subject));
                        }
                    }
                    Err(SendError::DraftGone) => {
                        let s = &mut self.sends[pos];
                        tracing::warn!(account = %s.account, key = %s.key, "send: its draft is gone; asking");
                        s.state = SendState::Overdue;
                        // A look in Sent came first.
                        s.unsure_since_ms = None;
                        if !s.draft_gone {
                            // Forget the dead draft: an id kept from here on is
                            // one saved since, for a send or an Edit to use up.
                            s.draft_gone = true;
                            s.draft = None;
                            if let Some(c) = self.held.get_mut(&key) {
                                c.draft_id = None;
                            }
                        }
                        // Send Now and Quit: ending now would look like sent.
                        if matches!(self.quit, Some(QuitState::Sending { .. })) {
                            self.quit = None;
                        }
                        // This try stopped before the provider.
                        s.attempts = s.attempts.saturating_sub(1);
                    }
                    Err(e) => {
                        // Every try after an unconfirmed one begins with a look in
                        // Sent, so only what this one says counts now.
                        let again = self.sends[pos].unsure_since_ms.is_some();
                        self.sends[pos].unsure_since_ms = matches!(e, SendError::Unconfirmed(_)).then_some(now);
                        // As when it was released: this try began with a look in Sent.
                        let looked = self.sends[pos].attempts > 1 || again;
                        self.wait_after(pos, &e);
                        if looked && matches!(&e, SendError::Unconfirmed(m) if m == STOPPED) {
                            // Another look would stop too: the person decides.
                            self.sends[pos].state = SendState::Overdue;
                        }
                    }
                }
                self.persist();
                self.quit_if_sent();
            }
            // Nothing was tried: what was known of the message still holds.
            Done::NotChecked { key, error } => {
                let Some(pos) = self.sends.iter().position(|s| s.key == key) else { return };
                self.wait_after(pos, &error);
                self.persist();
                self.quit_if_sent();
            }
            Done::SendAs { account, result } => match result {
                Ok(aliases) => {
                    // Account and count only: never an address or a signature.
                    tracing::info!(account = %account.as_str(), aliases = aliases.len(), "signature: aliases loaded");
                    self.signature_failures.remove(&account);
                    self.fetched.insert(account.clone(), aliases.clone());
                    if let Some(a) = self.identities.account_mut(&account) {
                        a.aliases = aliases.clone();
                    }
                    self.seeds.push((account.clone(), aliases));
                    self.refresh_open_signatures(Some(&account));
                }
                Err(e) => {
                    tracing::warn!(account = %account.as_str(), error = %signature_error_kind(&e), "signature: aliases not loaded");
                    let text = format!("Signatures not loaded for {}: {}. Choose Refresh Signatures to try again.", self.label_of(&account), signature_error_kind(&e));
                    self.signature_failures.insert(account.clone(), text);
                }
            },
            Done::DraftFetched { token, result } => {
                self.opening.retain(|(t, _)| *t != token);
                let result = result.map(|f| *f).map_err(|e| match e {
                    ProviderError::NotFound => OPEN_GONE.to_string(),
                    ProviderError::Offline(_) => OPEN_OFFLINE.to_string(),
                    ProviderError::Auth(_) => "The draft was not opened: sign in to the account again.".to_string(),
                    e if e == stopped() => super::elsewhere::not_shown(),
                    e => format!("The draft was not opened: {e}"),
                });
                self.opened.push((token, self.now(), result));
            }
            Done::Drafts { account, since, result } => {
                if let Ok(list) = result {
                    self.drafts_listed(account, since, list);
                }
            }
        }
    }

    // ------------------------------------------------------------- mailto

    /// A `mailto:` link (RFC 6068, REQ-CMP-50): To, Cc, Bcc, Subject and Body
    /// only; From is the default account for new mail; nothing is sent.
    pub fn mailto(&mut self, url: &str, default_account: &AccountId) -> Option<ComposerId> {
        let m = match Mailto::read(url) {
            Ok((m, _)) => m,
            Err(e) => {
                tracing::info!(reason = ?e, "mailto link not opened");
                return None;
            }
        };
        let id = self.new_message(default_account);
        let c = self.composers.get_mut(&id).unwrap();
        c.to = m.to.join(", ");
        c.cc = m.cc.join(", ");
        c.show_cc = !c.cc.is_empty();
        c.bcc = m.bcc.join(", ");
        c.show_bcc = !c.bcc.is_empty();
        c.subject = m.subject.unwrap_or_default();
        c.body = m.body.unwrap_or_default();
        c.cursor = 0;
        c.as_written = AsWritten::all(&c.body);
        Some(id)
    }

    // ---------------------------------------------------------- attachments

    pub fn attach(&mut self, id: ComposerId, a: Attachment) {
        let now = self.now();
        if let Some(c) = self.composers.get_mut(&id) {
            c.attachments.push(a);
            c.touch(now);
        }
    }

    /// Paste an image: an inline `cid:` part at the cursor (REQ-CMP-22).
    pub fn paste_image(&mut self, id: ComposerId, mime: &str, bytes: Vec<u8>) -> Option<String> {
        let now = self.now();
        self.seq += 1;
        let cid = format!("fini-{}-{}@fini", now, self.seq);
        let c = self.composers.get_mut(&id)?;
        let tag = format!("![image](cid:{cid})");
        let b = c.body.char_indices().nth(c.cursor).map(|(b, _)| b).unwrap_or(c.body.len());
        c.body.insert_str(b, &tag);
        c.cursor += tag.chars().count();
        let ext = mime.split('/').nth(1).unwrap_or("png");
        c.attachments.push(Attachment { name: format!("image.{ext}"), mime: mime.to_string(), bytes, inline_cid: Some(cid.clone()) });
        c.touch(now);
        Some(cid)
    }

    pub fn contacts(&self, mailbox: &crate::state::mailbox::Mailbox) -> ContactBook {
        ContactBook::build(mailbox.messages.values(), |e| self.identities.is_mine(e))
    }

    pub fn composer_for_draft(&self, draft: &str) -> Option<ComposerId> {
        self.composers.values().find(|c| c.draft_id.as_deref() == Some(draft)).map(|c| c.id)
    }

    pub fn field_focus(&mut self, id: ComposerId, f: Field) {
        if let Some(c) = self.composers.get_mut(&id) {
            c.field = f;
            match f {
                Field::Cc => c.show_cc = true,
                Field::Bcc => c.show_bcc = true,
                _ => {}
            }
        }
    }
}

/// "27 MB of 25 MB limit" (REQ-CMP-23).
pub fn size_line(bytes: u64) -> String {
    let mb = (bytes as f64 / (1024.0 * 1024.0)).round() as u64;
    format!("{mb} MB of {} MB limit", GMAIL_LIMIT / (1024 * 1024))
}

/// Body text, subject and To of a raw draft.
/// The text a person wrote, without what compose adds when it builds the
/// plain part: the `-- ` signature block, a forward header block, a reply
/// attribution and its `> ` quote.
pub fn strip_added(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.lines().collect();
    let mut end = lines.len();
    for (i, l) in lines.iter().enumerate() {
        let quote_follows = lines.get(i + 1).is_some_and(|n| n.starts_with('>'));
        if *l == "-- " || l.starts_with("---------- Forwarded message") || (l.ends_with("wrote:") && quote_follows) {
            end = i;
            break;
        }
    }
    lines[..end].join("\n").trim_end().to_string()
}

// ------------------------------------------------------------------ pump

static HUMAN: std::sync::OnceLock<HumanCaller> = std::sync::OnceLock::new();

/// fini-app's startup hands the process's one `HumanCaller` to compose
/// (decisions D119). Sends need it; without it they wait in the Outbox.
pub fn install_human(h: HumanCaller) {
    let _ = HUMAN.set(h);
}

pub fn human() -> Option<&'static HumanCaller> {
    HUMAN.get()
}

async fn write_draft(b: &Backend, draft: Option<&str>, content: &DraftContent) -> Result<ProviderDraft, ProviderError> {
    match draft {
        Some(d) => b.drafts.update_draft(d, content).await,
        None => b.drafts.create_draft(content).await,
    }
}

/// Whether an earlier try reached the provider: its reply can be lost after
/// the message was accepted (REQ-CMP-31). When that cannot be found out, the
/// send waits for its next try.
async fn already_sent(b: &Backend, msg: &OutgoingMessage) -> Result<Option<SendReceipt>, SendError> {
    match b.drafts.find_sent(&msg.rfc822).await {
        Ok(found) => Ok(found.map(|m| SendReceipt { message: m.provider_message_id.as_str().into(), thread: m.provider_thread_id.as_str().into() })),
        Err(ProviderError::Auth(_)) => Err(SendError::AuthExpired),
        Err(ProviderError::Offline(e)) => Err(SendError::Transient(format!("network: {e}"))),
        Err(_) => Err(SendError::Transient("Could not check Sent for an earlier copy".into())),
    }
}

/// Whether the message may go as far as its draft is concerned (REQ-CMP-54).
/// Only the provider's clear "no such draft" stops it for a person to decide;
/// when that cannot be found out, the send waits for its next try.
async fn check_draft(b: &Backend, draft: &DraftCheck) -> Result<(), SendError> {
    match draft {
        DraftCheck::Skip => Ok(()),
        DraftCheck::Gone => Err(SendError::DraftGone),
        DraftCheck::Look(id) => match b.drafts.draft_now(id).await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(SendError::DraftGone),
            Err(ProviderError::Auth(_)) => Err(SendError::AuthExpired),
            Err(ProviderError::Offline(e)) => Err(SendError::Transient(format!("network: {e}"))),
            Err(_) => Err(SendError::Transient("Could not check the draft in Gmail".into())),
        },
    }
}

/// The draft as the provider has it now, attachments included.
async fn fetch_draft(b: &Backend, find: DraftRef) -> Result<(ProviderDraft, Vec<u8>), ProviderError> {
    let id = match find {
        DraftRef::Id(id) => id,
        DraftRef::Message { message, thread } => {
            let list = b.drafts.list_drafts().await?;
            let by_message = list.iter().find(|d| d.provider_message_id == message);
            match by_message.or_else(|| list.iter().find(|d| d.thread_id.as_deref() == Some(thread.as_str()))) {
                Some(d) => d.provider_draft_id.clone(),
                None => {
                    // A list can be incomplete: only its message settles it.
                    b.drafts.get_raw(&message).await?;
                    return Err(ProviderError::Protocol("Gmail did not list it".into()));
                }
            }
        }
    };
    b.drafts.get_draft(&id).await
}

/// The draft in Gmail a kept text belongs to, as it is now. One Fini has the
/// id of is asked for by it, and only Gmail's "not found" about that draft
/// means it is gone: a list can lack it for a while. A text whose first save
/// got no answer has no id; the list is searched for its Message-ID.
async fn find_kept(b: &Backend, draft: Option<&str>, message_id: &str) -> Result<Option<(ProviderDraft, Vec<u8>)>, ProviderError> {
    if let Some(id) = draft {
        return match b.drafts.get_draft(id).await {
            Err(ProviderError::NotFound) => Ok(None),
            r => r.map(Some),
        };
    }
    for d in b.drafts.list_drafts().await? {
        let raw = match b.drafts.get_raw(&d.provider_message_id).await {
            Err(ProviderError::NotFound) => continue,
            r => r?,
        };
        if super::kept::message_id(&raw).as_deref() == Some(message_id) {
            return Ok(Some((d, raw)));
        }
    }
    Ok(None)
}

/// Save a draft, unless Gmail has a message in it that Fini has not seen:
/// then that one comes back, and nothing is written. A change in the moment
/// between the look and the write is not seen: Gmail has no "only if".
async fn save_draft(b: &Backend, draft: Option<String>, content: &DraftContent, base: &Base) -> Result<Result<ProviderDraft, (ProviderDraft, Vec<u8>)>, ProviderError> {
    let own = |raw: &[u8]| base.tried.contains(&super::kept::fingerprint(raw));
    let id = match (draft, &base.message) {
        (Some(id), Some(seen)) => {
            let now = b.drafts.draft_now(&id).await?.ok_or(ProviderError::NotFound)?;
            if now.provider_message_id != *seen {
                let (d, raw) = b.drafts.get_draft(&id).await?;
                if !own(&raw) {
                    return Ok(Err((d, raw)));
                }
            }
            Some(id)
        }
        (Some(id), None) => Some(id),
        // Its first save got no answer: Gmail may have the draft.
        (None, _) if !base.tried.is_empty() => match find_kept(b, None, &base.message_id).await? {
            Some((d, raw)) if !own(&raw) => return Ok(Err((d, raw))),
            found => found.map(|(d, _)| d.provider_draft_id),
        },
        (None, _) => None,
    };
    match write_draft(b, id.as_deref(), content).await {
        // The conversation it answers may have been deleted for good since:
        // then it is a draft on its own.
        Err(ProviderError::NotFound | ProviderError::Http { status: 400, .. }) if content.thread_id.is_some() => {
            write_draft(b, id.as_deref(), &DraftContent { thread_id: None, ..content.clone() }).await
        }
        r => r,
    }
    .map(Ok)
}

/// Delete a draft that is still what Fini knows of it. `false`: it changed
/// on another device, and is left alone.
async fn drop_draft(b: &Backend, draft: &str, seen: &Seen) -> Result<bool, ProviderError> {
    let now = b.drafts.draft_now(draft).await?.ok_or(ProviderError::NotFound)?;
    if seen.message.as_ref() != Some(&now.provider_message_id) {
        let (_, raw) = b.drafts.get_draft(draft).await?;
        if !seen.tried.contains(&super::kept::fingerprint(&raw)) {
            return Ok(false);
        }
    }
    b.drafts.delete_draft(draft).await.map(|()| true)
}

fn stopped() -> ProviderError {
    ProviderError::Protocol(STOPPED.into())
}

/// The answer of a call whose work stopped: every call has one.
fn stopped_answer(job: &Job) -> Done {
    match job {
        Job::SaveDraft { composer, account, rev, .. } => Done::DraftSaved { composer: *composer, account: account.clone(), rev: *rev, result: Err(stopped()) },
        Job::DropDraft { account, draft, .. } => Done::DraftDropped { account: account.clone(), draft: draft.clone(), result: Err(stopped()) },
        // Not known, wherever it stopped: Fini looks in Sent before another try.
        Job::Send { key, .. } => Done::Sent { key: key.clone(), result: Err(SendError::Unconfirmed(STOPPED.into())) },
        Job::ListSendAs { account } => Done::SendAs { account: account.clone(), result: Err(stopped()) },
        Job::OpenDraft { token, .. } => Done::DraftFetched { token: *token, result: Err(stopped()) },
        Job::CheckKept { composer, account, .. } => Done::KeptChecked { composer: *composer, account: account.clone(), result: Err(stopped()) },
        Job::ReadBack { entry, .. } => Done::BackRead { key: entry.key.clone(), composer: None },
        Job::ReadOriginal { composer, message, .. } => Done::OriginalRead { composer: *composer, message: message.clone(), read: super::whole::Read::Unreadable },
        Job::ListDrafts { account, since, .. } => Done::Drafts { account: account.clone(), since: *since, result: Err(stopped()) },
        Job::WriteKept(w) => Done::KeptWritten { no: w.no(), result: Err(STOPPED.into()) },
        Job::WriteSends { no, .. } => Done::SendsWritten { no: *no, result: Err(STOPPED.into()) },
    }
}

async fn run_job(job: Job, backends: &HashMap<AccountId, Backend>) -> Option<Done> {
    let answer = stopped_answer(&job);
    caught(work_on(job, backends)).await.unwrap_or_else(|place| {
        tracing::warn!(place, "compose: the work on a provider call stopped");
        Some(answer)
    })
}

async fn work_on(job: Job, backends: &HashMap<AccountId, Backend>) -> Option<Done> {
    let missing = || ProviderError::Protocol("account has no provider".into());
    Some(match job {
        Job::WriteKept(w) => Done::KeptWritten { no: w.no(), result: w.land_beside().await },
        Job::WriteSends { no, write } => Done::SendsWritten { no, result: super::outbox_write::land_beside(write).await },
        Job::SaveDraft { composer, account, draft, content, rev, base } => {
            let result = match backends.get(&account) {
                None => Err(missing()),
                Some(b) => save_draft(b, draft, &content, &base).await,
            };
            match result {
                Ok(Err((draft, raw))) => Done::DraftElsewhere { composer, account, draft, raw },
                Ok(Ok(d)) => Done::DraftSaved { composer, account, rev, result: Ok(d) },
                Err(e) => Done::DraftSaved { composer, account, rev, result: Err(e) },
            }
        }
        Job::DropDraft { account, draft, seen } => {
            let result = match backends.get(&account) {
                None => Err(missing()),
                Some(b) => match drop_draft(b, &draft, &seen).await {
                    Err(ProviderError::NotFound) => Ok(true),
                    r => r,
                },
            };
            Done::DraftDropped { account, draft, result }
        }
        Job::Send { key, account, msg, again, draft } => {
            let result = match (backends.get(&account), human()) {
                (Some(b), Some(h)) => match if again { already_sent(b, &msg).await } else { Ok(None) } {
                    Ok(Some(receipt)) => {
                        tracing::info!(account = %account, key = %key, "send: already in Sent");
                        Ok(receipt)
                    }
                    Ok(None) => match check_draft(b, &draft).await {
                        Ok(()) => fini_core::send(h, b.send.as_ref(), msg).await,
                        Err(e) => Err(e),
                    },
                    Err(error) => return Some(Done::NotChecked { key, error }),
                },
                (None, _) => Err(SendError::Rejected("this account cannot send".into())),
                (_, None) => Err(SendError::Transient("waiting for the app to start".into())),
            };
            Done::Sent { key, result }
        }
        Job::ListSendAs { account } => {
            let result = match backends.get(&account) {
                None => Err(missing()),
                Some(b) => match b.drafts.list_send_as().await {
                    Ok(mut list) => {
                        // An address with no name in the provider's settings
                        // takes the one it was last sent under (D183).
                        for al in list.iter_mut().filter(|a| a.display_name.as_deref().unwrap_or("").trim().is_empty()) {
                            al.display_name = match b.drafts.sent_name(&al.email).await {
                                Ok(n) => n,
                                Err(_) => {
                                    tracing::warn!(account = %account.as_str(), "from name: sent mail not read; the name stays as it was");
                                    None
                                }
                            };
                        }
                        Ok(list)
                    }
                    e => e,
                },
            };
            Done::SendAs { account, result }
        }
        Job::OpenDraft { token, account, find } => {
            let result = match backends.get(&account) {
                None => Err(missing()),
                Some(b) => fetch_draft(b, find).await.and_then(|(draft, raw)| {
                    let parts = super::reopen::read(&raw).ok_or_else(stopped)?;
                    Ok(Box::new(Fetched { parts, account, draft, raw }))
                }),
            };
            Done::DraftFetched { token, result }
        }
        Job::CheckKept { composer, account, draft, message_id } => {
            let result = match backends.get(&account) {
                None => Err(missing()),
                Some(b) => find_kept(b, draft.as_deref(), &message_id).await,
            };
            Done::KeptChecked { composer, account, result }
        }
        Job::ReadBack { entry, id, now } => {
            let (c, whole) = super::back::composer(&entry, id, now);
            Done::BackRead { key: entry.key, composer: Some((Box::new(c), whole)) }
        }
        Job::ReadOriginal { composer, account, message, store } => {
            let read = super::whole::read_original(store, account, message.clone()).await;
            Done::OriginalRead { composer, message, read }
        }
        Job::ListDrafts { account, since, open } => {
            let result = match backends.get(&account) {
                None => Err(missing()),
                Some(b) => {
                    let mut out = vec![];
                    match b.drafts.list_drafts().await {
                        Ok(list) => {
                            for d in list {
                                let changed = open.iter().any(|(id, base)| *id == d.provider_draft_id && *base != d.provider_message_id);
                                let raw = if changed { b.drafts.get_raw(&d.provider_message_id).await.ok() } else { None };
                                out.push((d, raw));
                            }
                            Ok(out)
                        }
                        Err(e) => Err(e),
                    }
                }
            };
            Done::Drafts { account, since, result }
        }
    })
}

/// One queued provider call, owned and `Send`, for the app's tokio
/// executor (`integration::spawn`). Apply its result on the UI thread with
/// `engine.borrow_mut().apply(done)`, then hand any new jobs over again.
pub type JobFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Option<Done>> + Send + 'static>>;

/// Take every queued provider call as an independent future.
pub fn job_futures(engine: &EngineRef) -> Vec<JobFuture> {
    let (jobs, backends) = {
        let mut e = engine.borrow_mut();
        (e.take_jobs(), e.backends.clone())
    };
    futures_of(jobs, backends)
}

pub(super) fn futures_of(jobs: Vec<Job>, backends: HashMap<AccountId, Backend>) -> Vec<JobFuture> {
    let backends = Arc::new(backends);
    jobs.into_iter()
        .map(|j| {
            let b = backends.clone();
            Box::pin(async move { run_job(j, &b).await }) as JobFuture
        })
        .collect()
}

/// Run queued provider calls until none remain. Never holds the engine
/// borrowed across an await.
pub async fn pump(engine: &EngineRef) {
    loop {
        let (jobs, backends) = {
            let mut e = engine.borrow_mut();
            (e.take_jobs(), e.backends.clone())
        };
        if jobs.is_empty() {
            break;
        }
        for j in jobs {
            if let Some(done) = run_job(j, &backends).await {
                engine.borrow_mut().apply(done);
            }
        }
    }
}

/// What went wrong with an alias fetch, without the response body (D174's
/// log line carries no content).
pub fn signature_error_kind(e: &ProviderError) -> String {
    match e {
        ProviderError::Auth(_) => "sign-in needed".into(),
        ProviderError::RateLimited { .. } => "rate limited".into(),
        ProviderError::NotFound => "not found".into(),
        ProviderError::Offline(_) => "offline".into(),
        ProviderError::Http { status: 403, .. } => "permission refused (HTTP 403)".into(),
        ProviderError::Http { status, .. } => format!("HTTP {status}"),
        ProviderError::CursorExpired | ProviderError::Protocol(_) => "unreadable response".into(),
        ProviderError::Unreadable(_) => "not read on this Mac".into(),
    }
}
