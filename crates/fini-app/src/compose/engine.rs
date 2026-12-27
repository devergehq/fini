//! The compose engine: one per set of windows (it lives beside the shell's
//! `Shared`). It owns every composer, the draft writes, the undo-send holds,
//! the Outbox and the signature cache. Provider calls are queued as
//! [`Job`]s and run by [`pump`], so the engine itself is synchronous and
//! testable step by step.

use super::composer::{AsWritten, Composer, ComposerId, Conflict, Field, Kind, SigState};
use super::identity::{subject, AccountIdentity, Identities};
use super::original::{Attachment, Original};
use super::store::{MemoryStore, SendState, SendStore, Snapshot, StoredSend};
use super::{addr, contacts::ContactBook, mime, quote};
use crate::state::mailbox::DraftMarks;
use crate::state::toast::Toast;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::{HumanCaller, OutgoingMessage, SendError, SendProvider, SendReceipt};
use fini_platform::mailto::Mailto;
use fini_provider::model::{Draft as ProviderDraft, DraftContent, SendAsAlias};
use fini_provider::{Provider, ProviderError};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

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

#[derive(Debug)]
pub enum Job {
    SaveDraft { composer: ComposerId, account: AccountId, draft: Option<String>, content: DraftContent, rev: u64 },
    DeleteDraft { account: AccountId, draft: String },
    /// `again`: an earlier try may have reached the provider, so Sent is
    /// looked at first.
    Send { key: String, account: AccountId, msg: OutgoingMessage, again: bool },
    ListSendAs { account: AccountId },
    ListDrafts { account: AccountId },
    /// The draft in Gmail a kept text belongs to: by its id, or, when a save
    /// got no answer, by the Message-ID.
    CheckKept { composer: ComposerId, account: AccountId, draft: Option<String>, message_id: String },
}

#[derive(Debug)]
pub enum Done {
    DraftSaved { composer: ComposerId, account: AccountId, rev: u64, result: Result<ProviderDraft, ProviderError> },
    DraftDeleted { account: AccountId, draft: String, result: Result<(), ProviderError> },
    Sent { key: String, result: Result<SendReceipt, SendError> },
    SendAs { account: AccountId, result: Result<Vec<SendAsAlias>, ProviderError> },
    Drafts { account: AccountId, result: Result<Vec<(ProviderDraft, Vec<u8>)>, ProviderError> },
    KeptChecked { composer: ComposerId, account: AccountId, result: Result<Option<(ProviderDraft, Vec<u8>)>, ProviderError> },
}

/// A draft known at the provider, for the Drafts view and remote edits (REQ-CMP-10/47).
#[derive(Clone, Debug)]
pub struct KnownDraft {
    pub account: AccountId,
    pub draft: String,
    pub message: String,
    pub thread: Option<String>,
    pub raw: Vec<u8>,
}

/// The quit confirmation while a send is held (REQ-CMP-38).
#[derive(Clone, Debug, PartialEq)]
pub enum QuitState {
    Asking,
    /// Waiting for the provider until this time, then quitting.
    Sending { until_ms: i64 },
    Ready,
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
    /// Raw bytes of synced messages, by message id (reader/sync fill this).
    pub originals: HashMap<MessageId, Vec<u8>>,
    /// Text selected in the reader when R/A/F is pressed (REQ-CMP-21).
    pub reader_selection: Option<String>,
    pub sends: Vec<StoredSend>,
    store: Box<dyn SendStore>,
    /// Composers of sends in their hold, to reopen on Undo.
    held: HashMap<String, Composer>,
    /// Keys of the latest sends the provider confirmed, oldest first: only
    /// these may be called sent. At most [`CONFIRMED_KEPT`].
    confirmed: VecDeque<String>,
    /// Discarded drafts, kept while their undo entry lives (05 D4).
    discarded: HashMap<String, Composer>,
    pub known_drafts: Vec<KnownDraft>,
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
    pub settings: ComposeSettings,
    /// False only while the user chose Go Offline: then nothing is sent. A
    /// failed send never changes it (REQ-CMP-31).
    pub online: bool,
    /// Accounts sync cannot reach now. They hold nothing back: their sends
    /// keep their own backoff, and are due at once when the account returns.
    unreachable: HashSet<AccountId>,
    /// Accounts of sends here that are no longer in Settings.
    removed: HashSet<AccountId>,
    pub picker: Option<Picker>,
    pub quit: Option<QuitState>,
    /// Overdue sends whose question was put aside with Escape. They wait in
    /// the Outbox; the next launch asks again.
    aside: HashSet<String>,
    pub jobs: Vec<Job>,
    /// A compose window to bring forward instead of opening a second copy.
    pub focus_requests: Vec<ComposerId>,
    /// Errors to show (failed provider writes).
    pub notices: Vec<String>,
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
    seq: u64,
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
    pub fn set_store(&mut self, store: Box<dyn SendStore>) {
        self.sends = store.load();
        self.store = store;
        self.recovered = false;
    }

    pub fn with_store(store: Box<dyn SendStore>) -> ComposeEngine {
        let sends = store.load();
        ComposeEngine {
            identities: Identities::default(),
            backends: HashMap::new(),
            composers: BTreeMap::new(),
            next_id: 1,
            hosts: HashMap::new(),
            parked: HashMap::new(),
            originals: HashMap::new(),
            reader_selection: None,
            sends,
            store,
            held: HashMap::new(),
            confirmed: VecDeque::new(),
            discarded: HashMap::new(),
            known_drafts: vec![],
            gone_drafts: Default::default(),
            kept: HashMap::new(),
            kept_file: None,
            kept_read: true,
            filed: HashSet::new(),
            open: HashSet::new(),
            out: HashMap::new(),
            settings: ComposeSettings::default(),
            online: true,
            unreachable: HashSet::new(),
            removed: HashSet::new(),
            picker: None,
            quit: None,
            aside: HashSet::new(),
            jobs: vec![],
            focus_requests: vec![],
            notices: vec![],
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
        self.sends.iter().any(|s| s.state != SendState::Overdue && !self.account_removed(s)) || self.composers.values().any(|c| c.dirty() && !self.waits_for_person(c.id)) || self.looks() || self.quit.is_some() || !self.recovered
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
                label: a.short_label.clone(),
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

    fn label_of(&self, account: &AccountId) -> String {
        self.identities.account(account).map(|a| a.label.clone()).filter(|l| !l.is_empty()).unwrap_or_else(|| "an account".into())
    }

    /// Remove Account: compose stops reaching the account's provider.
    pub fn unregister(&mut self, account: &AccountId) {
        self.backends.remove(account);
    }

    pub fn register(&mut self, account: AccountId, backend: Backend) {
        self.backends.insert(account.clone(), backend);
        // Its waiting sends can go again.
        self.removed.remove(&account);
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
            if account.is_some_and(|a| *a != acc) {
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

    fn apply_alias(&self, c: &mut Composer, al: &SendAsAlias) {
        c.from = al.email.clone();
        c.from_name = self.name_for(al);
        (c.signature_html, c.signature_parts) = self.signature_with_parts(&al.email);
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
        self.hold(id, None)
    }

    /// The original a reply quotes: its raw bytes if synced, else its metadata.
    pub fn original(&self, m: &fini_core::mail::Message) -> Original {
        match self.originals.get(&m.id) {
            Some(raw) => {
                let mut o = Original::parse(m.account_id.clone(), m.id.clone(), m.thread_id.clone(), raw);
                if o.from.email.is_empty() {
                    o.from = m.from.clone();
                }
                o
            }
            None => Original::from_meta(m),
        }
    }

    /// Reply, reply all or forward (REQ-CMP-01/05/06/07/08/11/20/21/48).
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
                let q = quote::forward(o, selection);
                c.forward_headers = q.headers(o);
                c.quote = Some(q);
                c.attachments = o.attachments.clone();
            }
            _ => {
                let (to, cc) = self.identities.reply_recipients(o, kind == Kind::ReplyAll);
                c.to = addr::join(&to);
                c.cc = addr::join(&cc);
                c.show_cc = !cc.is_empty();
                c.subject = subject("Re", &o.subject);
                c.quote = Some(quote::reply(o, selection));
                c.bcc_only = kind == Kind::ReplyAll && self.identities.bcc_only(o);
                if c.bcc_only {
                    c.warnings.push("You received this as Bcc. Replying to everyone reveals that you were Bcc'd.".into());
                }
            }
        }
        self.composers.insert(id, c);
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
        self.person_saves(id);
        if self.composers.get(&id).is_some_and(|c| c.account != acc_id) {
            self.kept_moved(id);
        }
        let Some(c) = self.composers.get_mut(&id) else { return false };
        c.from = alias.email.clone();
        c.from_name = from_name;
        c.signature_html = sig;
        c.signature_parts = parts;
        if acc.account != c.account {
            let old_account = std::mem::replace(&mut c.account, acc.account.clone());
            if c.thread.take().is_some() {
                c.warnings.retain(|w| !w.starts_with("Sending from"));
                c.warnings.push(format!(
                    "Sending from {} starts a new thread in {}'s mailbox. Recipients will still see it in the same conversation.",
                    acc.label, acc.label
                ));
            }
            if let Some(d) = c.draft_id.take() {
                self.jobs.push(Job::DeleteDraft { account: old_account, draft: d });
            }
        }
        let c = self.composers.get_mut(&id).unwrap();
        c.touch(now);
        self.save_now(id);
        true
    }

    // --------------------------------------------------------------- drafts

    fn content(c: &Composer, now: i64) -> DraftContent {
        DraftContent { rfc822: mime::build(c, now / 1000), thread_id: c.thread.as_ref().map(|t| t.to_string()) }
    }

    /// Queue a provider write of this composer now (blur, close, first edit).
    pub fn save_now(&mut self, id: ComposerId) {
        let now = self.now();
        let Some(c) = self.composers.get_mut(&id) else { return };
        if !c.has_content() && c.draft_id.is_none() {
            return;
        }
        if c.saving || !c.dirty() {
            return;
        }
        if !self.backends.contains_key(&c.account) || self.kept.get(&id).is_some_and(|k| k.check != super::kept::Check::Clear) {
            return;
        }
        c.saving = true;
        self.out.insert(id, super::kept::of_composer(c));
        let job = Job::SaveDraft { composer: id, account: c.account.clone(), draft: c.draft_id.clone(), content: Self::content(c, now), rev: c.rev };
        self.jobs.push(job);
    }

    /// Debounced autosave: 2 s after typing stops (REQ-CMP-09).
    pub fn autosave(&mut self) {
        self.check_kept();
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

    /// Sync the provider's drafts (REQ-CMP-10).
    pub fn sync_drafts(&mut self) {
        for account in self.backends.keys().cloned().collect::<Vec<_>>() {
            self.jobs.push(Job::ListDrafts { account });
        }
    }

    fn forget_known(&mut self, draft: &str) {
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

    pub fn apply_remote(c: &mut Composer, raw: &[u8]) {
        let (mut body, subject, to) = remote_fields(raw);
        if let Some(sig) = c.live_signature().map(super::signature::html_to_text) {
            if let Some(b) = body.trim_end().strip_suffix(sig.trim_end()) {
                body = b.trim_end().to_string();
            }
        }
        c.body = body;
        // The text part does not say which text was to stay as written: a
        // picture the draft's own HTML did not have must not appear.
        let html = fini_mime::ParsedMessage::parse(raw).html_bodies;
        c.as_written = if super::markdown::adds_picture(&c.body, html.first().map_or("", |h| h)) { AsWritten::all(&c.body) } else { None };
        c.subject = subject;
        c.to = to;
        c.cursor = c.cursor.min(c.body.chars().count());
    }

    /// The user chose a version after a conflict (REQ-CMP-10).
    pub fn resolve_conflict(&mut self, id: ComposerId, keep_mine: bool) {
        let now = self.now();
        let Some(c) = self.composers.get_mut(&id) else { return };
        let Some(other) = c.conflict.take() else { return };
        if !keep_mine {
            c.body = other.other_body;
            c.subject = other.other_subject;
            c.to = other.other_to;
            c.cursor = c.body.chars().count();
        }
        c.touch(now);
        self.save_now(id);
    }

    /// Discard (REQ-CMP-46): the provider draft is deleted; the composer is
    /// kept while its undo entry lives. Returns the undo key.
    pub fn discard(&mut self, id: ComposerId) -> Option<String> {
        let unchecked = self.unchecked(id);
        let mut c = self.composers.remove(&id)?;
        self.kept_done(id);
        if unchecked {
            // Gmail's draft may be another one by now: it stays.
            c.draft_id = None;
        }
        self.parked.retain(|_, v| *v != id);
        self.hosts.retain(|_, v| *v != id);
        if let Some(d) = &c.draft_id {
            self.jobs.push(Job::DeleteDraft { account: c.account.clone(), draft: d.clone() });
        }
        self.seq += 1;
        let key = c.draft_id.clone().unwrap_or_else(|| format!("local-discard-{}", self.seq));
        self.discarded.insert(key.clone(), c);
        Some(key)
    }

    /// Undo a discard: recreate the provider draft with the same content.
    pub fn restore_discard(&mut self, key: &str) -> Option<ComposerId> {
        let mut c = self.discarded.remove(key)?;
        let now = self.now();
        c.draft_id = None;
        c.saving = false;
        c.touch(now);
        let id = c.id;
        self.composers.insert(id, c);
        self.save_now(id);
        Some(id)
    }

    /// A discard whose undo entry is gone for good.
    pub fn forget_discard(&mut self, key: &str) {
        self.discarded.remove(key);
    }

    /// Open a provider draft (REQ-CMP-47). `Ok(id)` with where it belongs:
    /// `Some(thread)` inline in that thread, `None` in a compose window.
    /// `Err(id)` when it is already open: focus it.
    pub fn open_draft(&mut self, draft: &str, synced_thread: impl Fn(&str, Option<&str>) -> Option<ThreadId>) -> Option<Result<(ComposerId, Option<ThreadId>), ComposerId>> {
        if let Some(c) = self.composers.values().find(|c| c.draft_id.as_deref() == Some(draft)) {
            let id = c.id;
            if self.closed.remove(&id) {
                return Some(Ok((id, c.reply_thread.clone())));
            }
            return Some(Err(id));
        }
        let k = self.known_drafts.iter().find(|k| k.draft == draft)?.clone();
        let id = self.alloc();
        let now = self.now();
        let p = fini_mime::ParsedMessage::parse(&k.raw);
        let first = |n: &str| p.headers.iter().find(|h| h.name.eq_ignore_ascii_case(n)).map(|h| h.value.clone());
        let from = first("From").map(|f| addr::addresses(&f).into_iter().next().map(|a| a.email).unwrap_or_default()).unwrap_or_default();
        let mut c = Composer::new(id, Kind::New, k.account.clone(), from.clone(), now);
        if let Some(al) = self.identities.account(&k.account).and_then(|a| a.alias(&from)) {
            self.apply_alias(&mut c, &al);
        }
        Self::apply_remote(&mut c, &k.raw);
        c.cc = first("Cc").map(|v| super::original::field_text(&v)).unwrap_or_default();
        c.show_cc = !c.cc.is_empty();
        c.in_reply_to = first("In-Reply-To").map(|v| v.trim().to_string());
        c.references = first("References").map(|v| v.split_whitespace().map(str::to_string).collect()).unwrap_or_default();
        if let Some(mid) = first("Message-ID") {
            c.message_id = mid.trim().to_string();
        }
        c.draft_id = Some(k.draft.clone());
        // A draft Fini built keeps its signature block (its HTML part marks
        // it): the alias's signature shows rendered, logo included, and its
        // text left the body above. Any other draft carries its signature
        // as text already.
        let fini_block = p.html_bodies.first().is_some_and(|h| h.contains("gmail_signature"));
        if !(fini_block && c.signature_html.is_some()) {
            c.sig = SigState::Converted;
        }
        let thread = synced_thread(k.thread.as_deref().unwrap_or(""), c.in_reply_to.as_deref());
        if let Some(t) = &thread {
            c.kind = Kind::Reply;
            c.thread = k.thread.as_deref().map(ThreadId::new);
            c.reply_thread = Some(t.clone());
        }
        self.composers.insert(id, c);
        Some(Ok((id, thread)))
    }

    // ----------------------------------------------------------------- send

    /// Why Send cannot go ahead, or must ask first (REQ-CMP-07/23/24/26).
    /// `Err(msg)` blocks; `Ok(Some(msg))` asks once; `Ok(None)` sends.
    pub fn preflight(&mut self, id: ComposerId) -> Result<Option<String>, String> {
        if self.needs_from(id) {
            return Err("Choose a From address before sending.".into());
        }
        if self.unchecked(id) && self.composers.get(&id).is_some_and(|c| c.draft_id.is_some()) {
            return Err("Fini has not looked at this draft in Gmail yet. Send it when you are online.".into());
        }
        let c = self.composers.get_mut(&id).ok_or("no composer")?;
        if c.has_invalid_recipient() {
            return Err("Fix the address shown in red before sending.".into());
        }
        if !c.has_recipient() {
            return Err("Add a recipient before sending.".into());
        }
        let size = mime::build(c, 0).len() as u64;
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

    fn persist(&mut self) {
        if let Err(e) = self.store.save(&self.sends) {
            self.notices.push(format!("Could not save the Outbox: {e}"));
        }
        self.wake();
    }

    /// Put a message into its undo-send hold (05 D5, REQ-CMP-28/38): the
    /// entry is written to the store before this returns, so before the
    /// toast. Returns the key and release time.
    pub fn hold(&mut self, id: ComposerId, done_thread: Option<ThreadId>) -> Option<(String, i64)> {
        let mut c = self.composers.remove(&id)?;
        self.parked.retain(|_, v| *v != id);
        let now = self.now();
        // Pending draft writes would race the send: the draft is superseded.
        c.saving = false;
        self.seq += 1;
        let key = c.draft_id.clone().unwrap_or_else(|| format!("local-{}-{}", now, self.seq));
        // Each press of Send is its own message, whatever its draft was
        // called: a retry is recognised in Sent by this id (REQ-CMP-31).
        c.message_id = Composer::new_message_id(&c.from, now, &format!("s{}", self.seq));
        let release = now + self.settings.undo_secs as i64 * 1000;
        let entry = StoredSend {
            key: key.clone(),
            account: c.account.to_string(),
            draft: c.draft_id.clone(),
            thread: c.thread.as_ref().map(|t| t.to_string()),
            rfc822: mime::build(&c, now / 1000),
            release_at_ms: release,
            state: SendState::Held,
            done_thread: done_thread.map(|t| t.to_string()),
            snapshot: snapshot(&c),
            attempts: 0,
            next_try_ms: release,
        };
        tracing::info!(account = %entry.account, key = %key, release_in_ms = release - now, "send: held");
        // A draft's key comes back when it is cancelled and sent again.
        self.confirmed.retain(|k| *k != key);
        self.sends.push(entry);
        self.persist();
        self.kept_done(id);
        self.held.insert(key.clone(), c);
        Some((key, release))
    }

    /// Cancel a held send (REQ-CMP-29): the composer comes back unchanged.
    pub fn cancel_hold(&mut self, key: &str) -> Option<(ComposerId, Option<ThreadId>)> {
        let pos = self.sends.iter().position(|s| s.key == key && s.state == SendState::Held)?;
        let s = self.sends.remove(pos);
        self.persist();
        let c = self.held.remove(key).unwrap_or_else(|| self.from_snapshot(&s));
        let id = c.id;
        self.closed.remove(&id);
        self.composers.insert(id, c);
        Some((id, s.done_thread.as_deref().map(ThreadId::new)))
    }

    fn from_snapshot(&mut self, s: &StoredSend) -> Composer {
        let id = self.alloc();
        let now = self.now();
        let mut c = Composer::new(id, Kind::New, AccountId::new(s.account.clone()), s.snapshot.from.clone(), now);
        c.to = s.snapshot.to.clone();
        c.cc = s.snapshot.cc.clone();
        c.bcc = s.snapshot.bcc.clone();
        c.subject = s.snapshot.subject.clone();
        c.body = s.snapshot.body.clone();
        c.as_written = s.snapshot.as_written.clone();
        c.cursor = c.body.chars().count();
        c.draft_id = s.draft.clone();
        c.thread = s.thread.as_deref().map(ThreadId::new);
        c.reply_thread = s.snapshot.reply_thread.as_deref().map(ThreadId::new);
        c.sig = SigState::Converted;
        c.calendar_reply = s.snapshot.calendar_reply.clone();
        c.plain_only = c.calendar_reply.is_some();
        c
    }

    /// The newest send in its hold that can still go out.
    pub fn counting_down(&self) -> Option<&StoredSend> {
        self.sends.iter().filter(|s| s.state == SendState::Held && !self.account_removed(s)).max_by_key(|s| s.release_at_ms)
    }

    /// What a window that followed the send `key` says once its hold is over
    /// (REQ-CMP-28). A send that is gone is "sent" only if the provider
    /// confirmed it; one called off says nothing.
    pub fn after_hold(&self, key: &str) -> Option<Toast> {
        match self.sends.iter().find(|s| s.key == key) {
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
    pub fn release_due(&mut self, all: bool) -> Vec<String> {
        let now = self.now();
        let mut out = vec![];
        let mut changed = false;
        for i in 0..self.sends.len() {
            let s = &mut self.sends[i];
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
                SendState::Queued { .. } => self.online && s.next_try_ms <= now,
                _ => false,
            };
            // At launch the engine can look before the account is connected.
            let due = due && self.backends.contains_key(&AccountId::new(s.account.clone()));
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
                    rfc822: s.rfc822.clone(),
                };
                self.jobs.push(Job::Send { key: s.key.clone(), account: msg.account.clone(), msg, again: s.attempts > 1 });
            }
        }
        for k in &out {
            self.held.remove(k);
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
                    s.state = SendState::Queued { error: UNREACHED.into() };
                    s.next_try_ms = now;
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
        self.persist();
        self.release_due(false);
        resume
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
                // Released as a hold due now: it skips the backoff and is
                // never judged overdue. Offline by choice still holds it.
                s.state = SendState::Held;
                s.release_at_ms = now;
                s.next_try_ms = now;
                self.release_due(false);
                None
            }
            "edit" => {
                let s = self.sends.remove(pos);
                tracing::info!(account = %s.account, key = %s.key, "send: back to compose");
                self.persist();
                let c = self.held.remove(key).unwrap_or_else(|| self.from_snapshot(&s));
                let id = c.id;
                self.closed.remove(&id);
                self.composers.insert(id, c);
                Some(id)
            }
            _ => {
                let s = self.sends.remove(pos);
                tracing::info!(account = %s.account, key = %s.key, "send: discarded");
                self.held.remove(key);
                self.persist();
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

    /// The send's account is gone from Settings: it can never go out.
    pub fn account_removed(&self, s: &StoredSend) -> bool {
        s.state != SendState::Sending && self.removed.contains(&AccountId::new(s.account.clone()))
    }

    /// One send's line in the Outbox (D168).
    pub fn outbox_status(&self, s: &StoredSend) -> String {
        match &s.state {
            _ if self.account_removed(s) => "Not sent: its account was removed. Edit or Discard".into(),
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
    /// `in_settings`: whether Settings lists an account. One that has no
    /// backend yet but is listed is still being connected.
    pub fn follow(&mut self, mb: &crate::state::mailbox::Mailbox, in_settings: impl Fn(&AccountId) -> bool) {
        self.removed = self.sends.iter().map(|s| AccountId::new(s.account.clone())).filter(|a| !self.backends.contains_key(a) && !in_settings(a)).collect();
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
        }
    }

    // ----------------------------------------------------------------- jobs

    pub fn take_jobs(&mut self) -> Vec<Job> {
        std::mem::take(&mut self.jobs)
    }

    /// Apply a finished provider call.
    pub fn apply(&mut self, done: Done) {
        match done {
            Done::DraftSaved { composer, account, rev, result } => {
                let now = self.now();
                self.out.remove(&composer);
                let Some(c) = self.composers.get_mut(&composer) else {
                    // Sent or discarded meanwhile: a draft created now is orphaned.
                    if let Ok(d) = result {
                        let still_needed = self.discarded.values().any(|c| c.id == composer);
                        if let Some(c) = self.discarded.values_mut().find(|c| c.id == composer) {
                            c.draft_id = Some(d.provider_draft_id.clone());
                        }
                        if !still_needed {
                            self.jobs.push(Job::DeleteDraft { account, draft: d.provider_draft_id });
                        }
                    }
                    return;
                };
                c.saving = false;
                match result {
                    Ok(d) => {
                        if c.account != account {
                            // Moved meanwhile: drop the copy in the old account.
                            self.jobs.push(Job::DeleteDraft { account, draft: d.provider_draft_id });
                            return;
                        }
                        c.draft_id = Some(d.provider_draft_id.clone());
                        c.saved_rev = c.saved_rev.max(rev);
                        c.saved_at_ms = Some(now);
                        let known = KnownDraft { account, draft: d.provider_draft_id.clone(), message: d.provider_message_id.clone(), thread: d.thread_id.clone(), raw: Self::content(c, now).rfc822 };
                        let id = c.id;
                        self.forget_known(&known.draft);
                        self.gone_drafts.remove(&known.message);
                        self.known_drafts.push(known);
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
                        // Deleted elsewhere: recreate on the next save.
                        c.draft_id = None;
                    }
                    Err(e) => self.notices.push(format!("Draft not saved: {e}")),
                }
            }
            Done::KeptChecked { composer, account, result } => self.kept_checked(composer, account, result),
            Done::DraftDeleted { draft, result, .. } => {
                self.forget_known(&draft);
                if let Err(e) = result {
                    if e != ProviderError::NotFound {
                        self.notices.push(format!("Draft not deleted: {e}"));
                    }
                }
            }
            Done::Sent { key, result } => {
                let now = self.now();
                let Some(pos) = self.sends.iter().position(|s| s.key == key) else { return };
                match result {
                    Ok(_) => {
                        let s = self.sends.remove(pos);
                        tracing::info!(account = %s.account, key = %s.key, "send: accepted");
                        crate::reader::invite::mail_ended(&AccountId::new(s.account.clone()), &s.key, true);
                        self.confirmed.push_back(s.key.clone());
                        if self.confirmed.len() > CONFIRMED_KEPT {
                            self.confirmed.pop_front();
                        }
                        if let Some(d) = s.draft {
                            self.forget_known(&d);
                            self.jobs.push(Job::DeleteDraft { account: AccountId::new(s.account), draft: d });
                        }
                    }
                    Err(e) => {
                        let s = &mut self.sends[pos];
                        // The class only: a provider's text may quote an address.
                        let class = match &e {
                            SendError::Transient(_) => "transient",
                            SendError::AuthExpired => "auth_expired",
                            SendError::Rejected(_) => "rejected",
                        };
                        tracing::warn!(account = %s.account, key = %s.key, attempt = s.attempts, error = class, "send: failed");
                        let error = match &e {
                            SendError::Transient(m) if m.starts_with("network") || m.starts_with("offline") => UNREACHED.to_string(),
                            SendError::Transient(m) => format!("{m}{WILL_RETRY}"),
                            SendError::AuthExpired => "Sign in again to send".to_string(),
                            SendError::Rejected(m) => m.clone(),
                        };
                        s.state = SendState::Queued { error };
                        // Backoff: 30 s doubling, at most 15 minutes (REQ-CMP-31).
                        let delay = (30_000i64 << s.attempts.min(5)).min(15 * 60 * 1000);
                        s.next_try_ms = now + delay;
                    }
                }
                self.persist();
                if let Some(QuitState::Sending { .. }) = self.quit {
                    if !self.sends.iter().any(|s| s.state == SendState::Sending) {
                        self.quit = Some(QuitState::Ready);
                    }
                }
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
                    self.notices.push(format!("Signatures not refreshed: {e}"));
                }
            },
            Done::Drafts { account, result } => {
                let Ok(list) = result else { return };
                let mut known: Vec<KnownDraft> = self.known_drafts.iter().filter(|k| k.account != account).cloned().collect();
                for (d, raw) in list {
                    let prev = self.known_drafts.iter().find(|k| k.draft == d.provider_draft_id);
                    // Gmail mints a new message id per update; compare content too.
                    let changed = prev.is_some_and(|p| p.message != d.provider_message_id || remote_fields(&p.raw) != remote_fields(&raw));
                    if changed {
                        if let Some(c) = self.composers.values_mut().find(|c| c.draft_id.as_deref() == Some(d.provider_draft_id.as_str())) {
                            if c.dirty() || c.saving {
                                let (body, subject, to) = remote_fields(&raw);
                                c.conflict = Some(Conflict { other_body: body, other_subject: subject, other_to: to });
                            } else {
                                Self::apply_remote(c, &raw);
                            }
                        }
                    }
                    known.push(KnownDraft { account: account.clone(), draft: d.provider_draft_id, message: d.provider_message_id, thread: d.thread_id, raw });
                }
                self.known_drafts = known;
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

pub fn remote_fields(raw: &[u8]) -> (String, String, String) {
    let p = fini_mime::ParsedMessage::parse(raw);
    let body = p.text_bodies.first().map(|t| strip_added(&t.text)).unwrap_or_default();
    let to = p.headers.iter().find(|h| h.name.eq_ignore_ascii_case("To")).map(|h| super::original::field_text(&h.value)).unwrap_or_default();
    (body, p.subject.unwrap_or_default(), to)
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

async fn save_draft(b: &Backend, draft: Option<&str>, content: &DraftContent) -> Result<fini_provider::model::Draft, ProviderError> {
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

async fn run_job(job: Job, backends: &HashMap<AccountId, Backend>) -> Option<Done> {
    let missing = || ProviderError::Protocol("account has no provider".into());
    Some(match job {
        Job::SaveDraft { composer, account, draft, content, rev } => {
            let result = match backends.get(&account) {
                None => Err(missing()),
                Some(b) => match save_draft(b, draft.as_deref(), &content).await {
                    // The conversation it answers may have been deleted for
                    // good since: then it is a draft on its own.
                    Err(ProviderError::NotFound | ProviderError::Http { status: 400, .. }) if content.thread_id.is_some() => {
                        save_draft(b, draft.as_deref(), &DraftContent { thread_id: None, ..content }).await
                    }
                    r => r,
                },
            };
            Done::DraftSaved { composer, account, rev, result }
        }
        Job::DeleteDraft { account, draft } => {
            let result = match backends.get(&account) {
                None => Err(missing()),
                Some(b) => b.drafts.delete_draft(&draft).await,
            };
            Done::DraftDeleted { account, draft, result }
        }
        Job::Send { key, account, msg, again } => {
            let result = match (backends.get(&account), human()) {
                (Some(b), Some(h)) => match if again { already_sent(b, &msg).await } else { Ok(None) } {
                    Ok(Some(receipt)) => {
                        tracing::info!(account = %account, key = %key, "send: already in Sent");
                        Ok(receipt)
                    }
                    Ok(None) => fini_core::send(h, b.send.as_ref(), msg).await,
                    Err(e) => Err(e),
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
        Job::CheckKept { composer, account, draft, message_id } => {
            let result = match backends.get(&account) {
                None => Err(missing()),
                Some(b) => find_kept(b, draft.as_deref(), &message_id).await,
            };
            Done::KeptChecked { composer, account, result }
        }
        Job::ListDrafts { account } => {
            let result = match backends.get(&account) {
                None => Err(missing()),
                Some(b) => {
                    let mut out = vec![];
                    match b.drafts.list_drafts().await {
                        Ok(list) => {
                            for d in list {
                                let raw = b.drafts.get_raw(&d.provider_message_id).await.unwrap_or_default();
                                out.push((d, raw));
                            }
                            Ok(out)
                        }
                        Err(e) => Err(e),
                    }
                }
            };
            Done::Drafts { account, result }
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
    }
}
