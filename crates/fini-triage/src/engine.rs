//! The triage engine: ingesting synced mail through the pipeline, every
//! triage action (optimistic, queued, undoable), the Screener decisions,
//! snooze waking, bulk actions and the undo toast.

use crate::model::{AccountInfo, Inbox, MessageKey, MessageMeta, ThreadKey};
use crate::notify::{NotificationRequest, NotifyPolicy, Standing, HIDDEN_TITLE};
use crate::counts::BadgeSource;
use crate::queue::{DrainReport, LabelSink, OpQueue, CLASSIFY};
use crate::screener::{Decision, ScreenerBook};
use crate::snooze::{SnoozePreset, Snoozes};
use crate::view::{AccountFilter, View};
use fini_core::undo::UNDO_CAPACITY;
use fini_core::{Account, AccountId, Label, LabelDelta, MailClass, Message, MessageId, TriageAction, UndoEntry, UndoStack};
use crate::state::Record;
use fini_core::guard::caught_now;
use fini_rules::{Classification, ClassifyContext, KeywordHit, KeywordList, MailItem, Pipeline, RuleAction, SenderKey, Stage};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

/// Settings the engine reads (12 Settings › Inbox & Triage, Notifications).
#[derive(Clone, Debug)]
pub struct TriageSettings {
    /// The Undo key's label for toasts; 09 binds `fini.undo` to `u`.
    pub undo_key: String,
    /// `inbox.undo_toast_secs`, at least 5 (REQ-TRI-26).
    pub undo_toast_secs: u32,
    /// `inbox.undo_depth`, at least 50 (REQ-TRI-25).
    pub undo_depth: usize,
    pub badge: BadgeSource,
    pub notify: NotifyPolicy,
    /// Local time offset from UTC in minutes, for snooze presets and quiet hours.
    pub tz_offset_min: i32,
}

impl Default for TriageSettings {
    fn default() -> Self {
        TriageSettings {
            undo_key: "U".into(),
            undo_toast_secs: 5,
            undo_depth: UNDO_CAPACITY,
            badge: BadgeSource::default(),
            notify: NotifyPolicy::default(),
            tz_offset_min: 0,
        }
    }
}

/// The toast after an action or an undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub text: String,
    pub shown_at_ms: i64,
    pub visible_ms: i64,
}

impl Toast {
    pub fn visible_at(&self, now_ms: i64) -> bool {
        now_ms >= self.shown_at_ms && now_ms < self.shown_at_ms + self.visible_ms
    }
}

/// Local state an action changed beyond message labels, so undo can
/// restore it exactly.
#[derive(Clone, Debug, Default)]
struct Extras {
    overrides: Vec<(ThreadKey, Option<MailClass>)>,
    memory: Vec<(AccountId, SenderKey, Option<MailClass>)>,
    snoozes: Vec<(ThreadKey, Option<i64>)>,
    decisions: Vec<(AccountId, SenderKey, Option<Decision>)>,
    markers: Vec<(MessageKey, Vec<KeywordHit>)>,
}

impl Extras {
    /// The entry changed message labels only, so replaying its deltas redoes it.
    fn is_empty(&self) -> bool {
        self.overrides.is_empty() && self.memory.is_empty() && self.snoozes.is_empty() && self.decisions.is_empty() && self.markers.is_empty()
    }
}

/// core's single undo stack, plus the local extras of each triage entry,
/// kept in lockstep.
#[derive(Debug)]
struct UndoLedger {
    stack: UndoStack,
    extras: VecDeque<Extras>,
}

impl UndoLedger {
    fn new(depth: usize) -> Self {
        UndoLedger { stack: UndoStack::with_capacity(depth.max(UNDO_CAPACITY)), extras: VecDeque::new() }
    }
    fn push(&mut self, e: UndoEntry, x: Extras) -> Option<UndoEntry> {
        self.extras.push_back(x);
        let evicted = self.stack.push(e);
        if evicted.is_some() {
            self.extras.pop_front();
        }
        evicted
    }
    fn pop(&mut self) -> Option<(UndoEntry, Extras)> {
        let e = self.stack.pop()?;
        Some((e, self.extras.pop_back().unwrap_or_default()))
    }
}

/// The address a message came from, as decisions store it.
fn address_of(m: &Message) -> SenderKey {
    SenderKey::Address(m.from.email.trim().to_ascii_lowercase())
}

/// What an Allow does about mail the user sent themselves (D243).
#[derive(Default)]
struct Own {
    /// Their own addresses whose block ends.
    blocked: Vec<(AccountId, SenderKey)>,
    /// Threads that only they wrote in, to bring back to the inbox.
    threads: Vec<ThreadKey>,
}

/// The senders of one decision, for its toast: the one by name, else how many.
fn describe(senders: &[(AccountId, SenderKey)]) -> String {
    match senders {
        [(_, s)] => s.describe(),
        _ => format!("{} senders", senders.len()),
    }
}

/// One sender on the Screener's Allowed list (D171).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedSender {
    pub account: AccountId,
    pub key: SenderKey,
    /// The name on their latest mail Fini holds, if it carried one.
    pub name: Option<String>,
    /// Where their mail goes: sender memory's lane, which every Allow, Move
    /// and "Always for this sender" sets; `None` when the rules sort it.
    pub lane: Option<MailClass>,
    /// Allowed by a Screen in or Move decision, not seeded from history.
    pub decided: bool,
}

impl AllowedSender {
    /// The address or List-Id, as shown after the name.
    pub fn address(&self) -> String {
        match &self.key {
            SenderKey::Address(a) => a.clone(),
            SenderKey::ListId(l) => l.clone(),
        }
    }

    fn sort_name(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.address()).to_lowercase()
    }
}

/// The sidebar's word for a class's lane: Important mail goes to the Inbox.
pub fn lane_name(c: MailClass) -> &'static str {
    match c {
        MailClass::Critical => "Critical",
        MailClass::Important => "Inbox",
        MailClass::Notification => "Notifications",
        MailClass::Marketing => "Marketing",
    }
}

/// Why a message has the place it has when Fini could not sort it (D220).
pub const UNSORTED: &str = "Fini couldn't sort this message";

/// Where a message that goes into the model comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Load {
    /// It just arrived: it is screened and may be announced.
    New,
    /// It was here already, without a class.
    Held,
    /// It was here already, with its class.
    Stored,
}

/// What was worked out about one message, before anything is changed.
pub(crate) struct Sorted {
    pub classification: Classification,
    /// The label change, already on the message.
    pub delta: LabelDelta,
    pub possibly_critical: Vec<KeywordHit>,
    pub sender_key: SenderKey,
    pub new_sender: bool,
    pub screened: bool,
    pub quiet: bool,
    pub record: Record,
    pub unsorted: bool,
}

impl Sorted {
    pub fn new(classification: Classification, m: &Message) -> Self {
        Sorted {
            classification,
            delta: LabelDelta::effective(m, &[], &[]),
            possibly_critical: vec![],
            sender_key: SenderKey::Address(String::new()),
            new_sender: false,
            screened: false,
            quiet: false,
            record: Record::None,
            unsorted: false,
        }
    }
}

/// What ingesting one message did.
#[derive(Clone, Debug)]
pub struct IngestOutcome {
    pub key: ThreadKey,
    pub class: MailClass,
    /// The label change written for the new message (local view).
    pub delta: LabelDelta,
    pub screened: bool,
    /// Its sender waits in the Screener or is blocked, or its thread is muted (D185).
    /// Critical mail the inbox takes from the last two is not.
    pub quiet: bool,
    pub notification: Option<NotificationRequest>,
}

/// A pending "Mark all in view done" awaiting confirmation (REQ-TRI-27).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkAllConfirm {
    pub view: View,
    pub threads: Vec<ThreadKey>,
    pub include_critical: bool,
}

impl MarkAllConfirm {
    pub fn prompt(&self) -> String {
        format!("Mark all {} threads in {} done?", self.threads.len(), self.view.name())
    }
}

/// Persisted UI state and current selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiState {
    pub view: View,
    pub filter: AccountFilter,
    pub selected: Option<ThreadKey>,
    /// A thread is open in the reader.
    pub reading: bool,
}

impl Default for UiState {
    fn default() -> Self {
        UiState { view: View::Important, filter: AccountFilter::All, selected: None, reading: false }
    }
}

pub struct Triage {
    pub inbox: Inbox,
    pub pipeline: Pipeline,
    pub keywords: KeywordList,
    pub screener: ScreenerBook,
    pub snoozes: Snoozes,
    pub queue: OpQueue,
    pub settings: TriageSettings,
    pub ui: UiState,
    /// Error banners raised by rejected provider changes.
    pub banners: Vec<String>,
    pub toast: Option<Toast>,
    undo: UndoLedger,
    /// Undone label-only entries, newest last, for Redo (REQ-TRI-25). Any new
    /// action clears it.
    redo: Vec<UndoEntry>,
    pub(crate) pending_overrides: Vec<crate::state::ThreadOverride>,
    /// The classes the user's were given in place of, while the provider may still
    /// refuse the change (D256).
    pub(crate) earlier: Vec<crate::state::ThreadOverride>,
    /// Restored Local-only labels by (account, message), until the message loads.
    pub(crate) pending_local: HashMap<(String, String), Vec<String>>,
    /// What is out of date in each account's saved state (D187).
    pub(crate) unsaved: BTreeMap<AccountId, crate::state::Unsaved>,
    /// Messages whose `Fini/*` labels are still to be handed to the provider,
    /// on accounts that were Local only before (D207).
    pub(crate) owed: BTreeMap<AccountId, BTreeSet<MessageId>>,
    /// Accounts that stopped being Local only while Fini runs.
    pub(crate) switched: BTreeSet<AccountId>,
    /// Places where sorting a message stopped, for the log.
    stopped: Vec<String>,
}

/// The provider half of a local delta: Local-only accounts keep every
/// `fini/*` label in the local store (REQ-TRI-47).
pub fn provider_delta(d: &LabelDelta, local_only: bool) -> LabelDelta {
    let mut p = d.provider_part(local_only);
    if local_only {
        let fini = |l: &Label| fini_core::label::is_fini_name(&l.name());
        p.add.retain(|l| !fini(l));
        p.remove.retain(|l| !fini(l));
    }
    p
}

/// Whether a change is one of a class.
pub fn touches_class(add: &BTreeSet<Label>, remove: &BTreeSet<Label>) -> bool {
    add.iter().chain(remove).any(|l| matches!(l, Label::Class(_)))
}

impl Triage {
    pub fn new(pipeline: Pipeline, keywords: KeywordList, settings: TriageSettings) -> Self {
        let undo = UndoLedger::new(settings.undo_depth);
        Triage {
            inbox: Inbox::default(),
            pipeline,
            keywords,
            screener: ScreenerBook::default(),
            snoozes: Snoozes::default(),
            queue: OpQueue::default(),
            settings,
            ui: UiState::default(),
            banners: vec![],
            toast: None,
            undo,
            redo: vec![],
            pending_overrides: vec![],
            earlier: vec![],
            pending_local: HashMap::new(),
            unsaved: BTreeMap::new(),
            owed: BTreeMap::new(),
            switched: BTreeSet::new(),
            stopped: vec![],
        }
    }

    /// Shipped packs and keywords, default settings.
    pub fn with_defaults() -> Self {
        Triage::new(Pipeline::shipped(), KeywordList::shipped(), TriageSettings::default())
    }

    pub fn add_account(&mut self, info: AccountInfo) {
        let id = info.account.id.clone();
        let before = self.inbox.account(&id).map(AccountInfo::local_only);
        self.inbox.add_account(info);
        self.storage_changed(&id, before);
    }

    /// Settings changed an account: its identity, its Screener switch, or
    /// where its `Fini/*` labels are kept.
    pub fn set_account(&mut self, id: &AccountId, account: Account) {
        let before = self.inbox.account(id).map(AccountInfo::local_only);
        if let Some(a) = self.inbox.account_mut(id) {
            a.account = account;
        }
        self.storage_changed(id, before);
    }

    /// Remove an account, its mail and what was decided for it from the model
    /// (Settings › Accounts › −).
    pub fn remove_account(&mut self, id: &AccountId) -> Option<AccountInfo> {
        self.forget_account(id);
        self.inbox.remove_account(id)
    }

    pub fn local_only(&self, a: &AccountId) -> bool {
        self.inbox.account(a).is_some_and(AccountInfo::local_only)
    }

    // ── Ingest ──────────────────────────────────────────────────────────

    /// First connection (REQ-TRI-17, 36, 37): seed the Screener from the
    /// account's history, then classify the mail already in the inbox
    /// without ever screening it.
    pub fn connect_account(&mut self, account: &AccountId, history: &[Message], existing_inbox: Vec<MailItem>, own: &[String], now_ms: i64) -> usize {
        let seeded = self.screener.seed(account, history, own, now_ms);
        if seeded > 0 {
            self.mark_unsaved(account);
        }
        for it in existing_inbox {
            self.ingest_inner(it, now_ms, true);
        }
        seeded
    }

    /// A message that was there before this Mac had it, as at a first sync: it is
    /// neither screened nor announced, and a class it has is kept.
    pub fn take_in(&mut self, it: MailItem, now_ms: i64) {
        let classed = fini_core::class::class_of(&it.message.labels).is_some();
        if classed || self.has_saved_class(&it.message.account_id, &it.message.id) {
            self.hydrate(it);
        } else {
            self.ingest_inner(it, now_ms, true);
        }
    }

    /// A new message from sync. Classification completes before the
    /// message enters the model (REQ-TRI-08).
    pub fn ingest(&mut self, it: MailItem, now_ms: i64) -> IngestOutcome {
        self.ingest_inner(it, now_ms, false)
    }

    fn ingest_inner(&mut self, it: MailItem, now_ms: i64, existing: bool) -> IngestOutcome {
        let acct = it.message.account_id.clone();
        let key = ThreadKey { account: acct.clone(), thread: it.message.thread_id.clone() };
        let (it, d) = self.sorted(it, &key, if existing { Load::Held } else { Load::New });
        // From here on nothing reads what the message says.
        let notification = if existing || !it.message.in_inbox() || it.message.is_away() {
            None
        } else {
            let policy = &self.settings.notify;
            let minute = (now_ms.div_euclid(60_000) + self.settings.tz_offset_min as i64).rem_euclid(24 * 60) as u32;
            let rule_notify = d.classification.actions.contains(&RuleAction::Notify);
            // Read elsewhere before it came here: only a rule still asks for it (D267).
            let wanted = it.message.is_unread() || rule_notify;
            let sound = policy.decide_at(minute, &acct, d.classification.class, d.screened, !d.possibly_critical.is_empty(), rule_notify).filter(|_| wanted);
            sound.map(|sound| NotificationRequest {
                thread: key.clone(),
                message: it.message.id.clone(),
                standing: Standing::of(&it.message),
                account: self.inbox.account(&acct).map(|a| fini_core::account::brief_name(&a.name)).unwrap_or_else(|| acct.0.clone()),
                sender: match policy.preview {
                    true => it.message.from.name.clone().unwrap_or_else(|| it.message.from.email.clone()),
                    false => HIDDEN_TITLE.into(),
                },
                subject: if policy.preview { it.message.subject.clone() } else { String::new() },
                sound: policy.sound.clone().filter(|_| sound),
            })
        };
        let (class, delta, screened, quiet) = (d.classification.class, d.delta.clone(), d.screened, d.quiet);
        if !d.unsorted || !delta.add.is_empty() || !delta.remove.is_empty() {
            let pd = provider_delta(&delta, self.local_only(&acct));
            let thread_of: HashMap<MessageId, ThreadKey> = [(it.message.id.clone(), key.clone())].into_iter().collect();
            self.note_state(&Extras::default(), &[(acct.clone(), delta.clone())]);
            self.queue.enqueue(CLASSIFY, vec![(acct.clone(), delta.clone())], vec![(acct, pd)], thread_of);
        }
        self.enter(it, &key, d);
        IngestOutcome { key, class, delta, screened, quiet, notification }
    }

    /// Work a message out. One that Fini cannot sort goes on with what its row says
    /// and costs no other message anything (D220). Working it out changes nothing
    /// here, so there is nothing to put right after a panic but `it`'s labels.
    pub(crate) fn sorted(&mut self, mut it: MailItem, key: &ThreadKey, load: Load) -> (MailItem, Sorted) {
        let labels = it.message.labels.clone();
        if !it.unreadable {
            let this = &*self;
            let got = caught_now(|| {
                fini_core::fault::at("sort", it.body_text.as_bytes());
                match load {
                    Load::Stored => this.sort_stored(&mut it, key),
                    _ => this.sort(&mut it, key, load == Load::New),
                }
            });
            match got {
                Ok(d) => return (it, d),
                Err(place) => self.stopped.push(place),
            }
            it.message.labels = labels;
        }
        let mut it = MailItem::unreadable(it.message);
        let d = self.unsorted(&mut it, key, load);
        (it, d)
    }

    /// Put a message in the model as it was worked out. Nothing here reads what the
    /// message says.
    pub(crate) fn enter(&mut self, it: MailItem, key: &ThreadKey, d: Sorted) {
        self.settle_record(&key.account, &it.message.id, d.record);
        let meta = MessageMeta { sender_key: d.sender_key, classification: d.classification, possibly_critical: d.possibly_critical, new_sender: d.new_sender, unsorted: d.unsorted };
        self.inbox.insert_classified(it.message, meta);
        self.settle_override(key);
    }

    /// The places in Fini's code where sorting a message stopped, since the last call.
    pub fn take_stopped(&mut self) -> Vec<String> {
        std::mem::take(&mut self.stopped)
    }

    /// What the rules make of a message. `it` gets the labels that follow.
    fn sort(&self, it: &mut MailItem, key: &ThreadKey, new: bool) -> Sorted {
        let acct = &key.account;
        // New mail has no saved labels, unless its account is loaded again.
        let record = if new { Record::None } else { self.put_on_record(it, key) };
        let screener_on = new && self.inbox.account(acct).is_some_and(|i| i.account.screener_on);
        let thread_override = self.thread_override(key);
        let screened_in = self.screener.is_screened_in(acct, it);
        let ctx = ClassifyContext { thread_override, screened_in, screener_on };
        let c = self.pipeline.classify(it, &ctx);

        let first_time = self.screener.is_first_time(acct, it) && !self.pipeline.any_rule_matches(it);
        let mut add: Vec<Label> = vec![Label::Class(c.class)];
        let mut remove: Vec<Label> = MailClass::ALL.into_iter().filter(|x| *x != c.class).map(Label::Class).collect();
        let mut screened = false;
        let mut quiet = matches!(self.screener.decision_for(acct, it), Some((_, Decision::Out))) || self.inbox.any_label(key, &Label::Muted);
        if it.message.in_inbox() && c.class != MailClass::Critical {
            let thread_muted = self.inbox.any_label(key, &Label::Muted);
            if let Some((_, Decision::Out)) = self.screener.decision_for(acct, it) {
                // Screened-out sender: out of the inbox at sync (REQ-TRI-19).
                add.push(Label::ScreenedOut);
                remove.push(Label::Inbox);
            } else if thread_muted {
                // Muted thread: new mail stays out unless Critical (REQ-TRI-23).
                add.push(Label::Muted);
                remove.push(Label::Inbox);
            } else if screener_on && first_time && !c.stage.is_recognised() {
                // First-time sender, decided at stages 6–8 (REQ-TRI-16, 35).
                add.push(Label::Screener);
                screened = true;
            }
        }
        // It waited in the Screener because it could not be sorted. What the Screener
        // would not have held leaves it now (D220).
        if !new && (c.class == MailClass::Critical || c.stage.is_recognised() || !first_time) {
            remove.push(Label::Screener);
        }
        for a in &c.actions {
            match a {
                RuleAction::AddLabel { label } => add.push(Label::parse(label)),
                RuleAction::Done => remove.push(Label::Inbox),
                RuleAction::Star => add.push(Label::Starred),
                RuleAction::Mute => {
                    add.push(Label::Muted);
                    remove.push(Label::Inbox);
                }
                RuleAction::Notify | RuleAction::Stop => {}
            }
        }
        // Applying the same label to both sides: removal wins for INBOX.
        add.retain(|l| !(l == &Label::Inbox && remove.contains(l)));
        let delta = LabelDelta::effective(&it.message, &add, &remove);
        delta.apply(&mut it.message.labels);

        quiet |= [Label::ScreenedOut, Label::Muted].iter().any(|l| it.message.labels.contains(l));
        quiet = screened || quiet && !it.message.in_inbox();

        let possibly_critical = self.keywords.scan(it, &c).unwrap_or_default();
        let new_sender = c.class == MailClass::Critical && first_time;
        Sorted { delta, possibly_critical, sender_key: SenderKey::for_item(it), new_sender, screened, quiet, record, ..Sorted::new(c, &it.message) }
    }

    /// What is known of a message that cannot be sorted: its row. The user's own
    /// decisions about the thread and the address hold; it gets no class label, as its
    /// class is not known, and is marked possibly critical, as nothing rules that out
    /// (D220). `it` holds nothing but the row.
    fn unsorted(&self, it: &mut MailItem, key: &ThreadKey, load: Load) -> Sorted {
        let acct = &key.account;
        let record = if load == Load::New { Record::None } else { self.put_on_record(it, key) };
        let chosen = self.thread_override(key);
        let blocked = matches!(self.screener.decision_for(acct, it), Some((_, Decision::Out)));
        let screener_on = load == Load::New && self.inbox.account(acct).is_some_and(|i| i.account.screener_on);
        let screened = it.message.in_inbox() && !blocked && screener_on && chosen.is_none() && self.screener.is_first_time(acct, it);
        let (add, remove) = match () {
            _ if load == Load::Stored || !it.message.in_inbox() || chosen == Some(MailClass::Critical) => (vec![], vec![]),
            _ if blocked => (vec![Label::ScreenedOut], vec![Label::Inbox, Label::Screener]),
            _ if screened => (vec![Label::Screener], vec![]),
            _ => (vec![], vec![]),
        };
        let delta = LabelDelta::effective(&it.message, &add, &remove);
        delta.apply(&mut it.message.labels);
        let stored = fini_core::class::class_of(&it.message.labels);
        let (stage, reason) = match chosen {
            Some(c) => (Stage::UserOverride, format!("Reclassified by you as {}", c.short_name())),
            None => (Stage::Default, UNSORTED.into()),
        };
        let class = stored.or(chosen).unwrap_or(MailClass::Important);
        let c = Classification { class, stage, reason, detector: None, overridden: None, auth_warning: false, actions: vec![], matched_rules: vec![] };
        let marked = it.message.in_inbox() && chosen.is_none() && class != MailClass::Critical;
        let possibly_critical = if marked { vec![KeywordHit::not_read()] } else { vec![] };
        let quiet = screened || !it.message.in_inbox();
        Sorted { delta, possibly_critical, sender_key: SenderKey::for_item(it), screened, quiet, record, unsorted: true, ..Sorted::new(c, &it.message) }
    }

    /// The source of a message has come that could not be sorted without it: sort it as
    /// mail that was here already, with nothing announced. One the user has given a
    /// class since keeps it. Whether it is sorted now.
    pub fn sort_again(&mut self, mut it: MailItem, now_ms: i64) -> bool {
        let mk = MessageKey { account: it.message.account_id.clone(), message: it.message.id.clone() };
        let Some(held) = self.inbox.message(&mk).filter(|_| self.inbox.unsorted(&mk.account, &mk.message)) else { return false };
        if fini_core::class::class_of(&held.labels).is_some() {
            return false;
        }
        it.message.labels = held.labels.clone();
        self.ingest_inner(it, now_ms, true);
        !self.inbox.unsorted(&mk.account, &mk.message)
    }

    /// The source of a message has come that was classified as `was` without it
    /// (REQ-PRV-42): work its class out again. A class the user chose, or one that has
    /// changed since, stays, and so does that of mail out of the inbox. Only the class
    /// and what is read from the source with it change: nothing is notified, screened or
    /// undone, and what the rules do besides classifying was done when the mail came.
    /// Whether the class changed.
    pub fn classify_late(&mut self, mut it: MailItem, was: MailClass) -> bool {
        let acct = it.message.account_id.clone();
        let mk = MessageKey { account: acct.clone(), message: it.message.id.clone() };
        let Some(held) = self.inbox.message(&mk).cloned() else { return false };
        let key = ThreadKey { account: acct.clone(), thread: held.thread_id.clone() };
        if !held.in_inbox() || fini_core::class::class_of(&held.labels) != Some(was) || self.thread_override(&key).is_some() {
            return false;
        }
        it.message = held;
        let this = &*self;
        let got = caught_now(|| {
            fini_core::fault::at("sort", it.body_text.as_bytes());
            let ctx = ClassifyContext { thread_override: None, screened_in: this.screener.is_screened_in(&acct, &it), screener_on: false };
            let c = this.pipeline.classify(&it, &ctx);
            let first_time = this.screener.is_first_time(&acct, &it) && !this.pipeline.any_rule_matches(&it);
            // Markers the user's yes to this sender cleared do not come back (REQ-TRI-40).
            let possibly_critical = match this.screener.decision_for(&acct, &it) {
                Some((_, Decision::In { .. })) => this.inbox.meta(&mk).map(|m| m.possibly_critical.clone()),
                _ => this.keywords.scan(&it, &c),
            };
            (c, first_time, possibly_critical, SenderKey::for_item(&it))
        });
        let (c, first_time, possibly_critical, sender_key) = match got {
            Ok(got) => got,
            // The class it has stays.
            Err(place) => {
                self.stopped.push(place);
                return false;
            }
        };
        let others: Vec<Label> = MailClass::ALL.into_iter().filter(|x| *x != c.class).map(Label::Class).collect();
        let delta = LabelDelta::effective(&it.message, &[Label::Class(c.class)], &others);
        delta.apply(&mut it.message.labels);
        let changed = c.class != was;
        if changed {
            let pd = provider_delta(&delta, self.local_only(&acct));
            let thread_of: HashMap<MessageId, ThreadKey> = [(it.message.id.clone(), key)].into_iter().collect();
            self.note_state(&Extras::default(), &[(acct.clone(), delta.clone())]);
            self.queue.enqueue(CLASSIFY, vec![(acct.clone(), delta)], vec![(acct, pd)], thread_of);
        }
        let new_sender = c.class == MailClass::Critical && first_time;
        let meta = MessageMeta { sender_key, classification: c, possibly_critical: possibly_critical.unwrap_or_default(), new_sender, unsorted: false };
        self.inbox.insert_classified(it.message, meta);
        changed
    }

    // ── Actions ─────────────────────────────────────────────────────────

    fn toast_for(&mut self, text: String, now_ms: i64) -> Toast {
        let t = Toast { text, shown_at_ms: now_ms, visible_ms: self.settings.undo_toast_secs.max(5) as i64 * 1000 };
        self.toast = Some(t.clone());
        t
    }

    /// Clear possibly-critical markers on a thread (REQ-TRI-40), recording
    /// them for undo.
    fn clear_markers(&mut self, k: &ThreadKey, x: &mut Extras) {
        let ids: Vec<MessageId> = self.inbox.thread(k).map(|t| t.messages.clone()).unwrap_or_default();
        for id in ids {
            let mk = MessageKey { account: k.account.clone(), message: id };
            if let Some(hits) = self.inbox.markers_mut(&mk) {
                if !hits.is_empty() {
                    x.markers.push((mk, std::mem::take(hits)));
                }
            }
        }
    }

    /// Mark what an action changed in the saved state (D187): the decisions
    /// `x` records, and on a Local-only account each message whose `Fini/*`
    /// labels changed, which only Fini holds.
    fn note_state(&mut self, x: &Extras, deltas: &[(AccountId, LabelDelta)]) {
        for (a, d) in deltas {
            if self.local_only(a) && d.add.iter().chain(&d.remove).any(|l| fini_core::label::is_fini_name(&l.name())) {
                self.unsaved.entry(a.clone()).or_default().labels.insert(d.message.clone());
            }
        }
        let threads = x.overrides.iter().map(|(k, _)| &k.account).chain(x.snoozes.iter().map(|(k, _)| &k.account));
        let senders = x.memory.iter().map(|(a, _, _)| a).chain(x.decisions.iter().map(|(a, _, _)| a));
        for a in threads.chain(senders) {
            self.unsaved.entry(a.clone()).or_default().decisions = true;
        }
    }

    /// Apply planned deltas locally, push one undo entry, queue them. An
    /// action that changed nothing leaves both stacks and the queue alone:
    /// whoever asks sees that by [`Triage::peek_undo_id`].
    fn commit(&mut self, action: TriageAction, deltas: Vec<(AccountId, LabelDelta)>, thread_of: HashMap<MessageId, ThreadKey>, mut x: Extras, label: &str) {
        // Only what is different now, for undo to put back.
        x.overrides.retain(|(k, was)| self.inbox.thread(k).is_some_and(|t| t.class_override != *was));
        x.memory.retain(|(a, s, was)| self.pipeline.memory.get(a, s) != *was);
        x.snoozes.retain(|(k, was)| self.snoozes.get(k) != *was);
        x.decisions.retain(|(a, s, was)| self.screener.account(a).and_then(|c| c.decision(s)) != *was);
        if deltas.is_empty() && x.is_empty() {
            return;
        }
        self.note_state(&x, &deltas);
        for (a, d) in &deltas {
            self.inbox.apply_delta(a, d);
        }
        let provider: Vec<(AccountId, LabelDelta)> = deltas.iter().map(|(a, d)| (a.clone(), provider_delta(d, self.local_only(a)))).collect();
        self.queue.enqueue(label, deltas.clone(), provider, thread_of);
        self.undo.push(UndoEntry::Triage { action, deltas }, x);
        self.redo.clear();
    }

    fn plan_threads(&self, action: &TriageAction, keys: &[ThreadKey]) -> (Vec<(AccountId, LabelDelta)>, HashMap<MessageId, ThreadKey>) {
        let mut deltas = vec![];
        let mut thread_of = HashMap::new();
        for k in keys {
            for d in action.plan(&self.inbox.thread_messages_cloned(k)) {
                thread_of.insert(d.message.clone(), k.clone());
                deltas.push((k.account.clone(), d));
            }
        }
        (deltas, thread_of)
    }

    /// Run a triage action on threads. Applies at once, queues the provider
    /// change, pushes one undo entry (one for a bulk action) and shows the
    /// toast (REQ-TRI-24, 25, 26). See [`Triage::commit`] for an action that
    /// changes nothing.
    pub fn act(&mut self, action: TriageAction, keys: &[ThreadKey], now_ms: i64) -> Toast {
        self.act_with(Extras::default(), action, keys, now_ms)
    }

    /// [`Triage::act`], with what the caller changed already in `x`.
    fn act_with(&mut self, mut x: Extras, action: TriageAction, keys: &[ThreadKey], now_ms: i64) -> Toast {
        match &action {
            TriageAction::Reclassify(c) => {
                for k in keys {
                    self.give_class(k, Some(*c), &mut x);
                }
            }
            TriageAction::Snooze { until_ms } => {
                for k in keys {
                    x.snoozes.push((k.clone(), self.snoozes.set(k, Some(*until_ms))));
                }
            }
            TriageAction::Unsnooze | TriageAction::MoveToInbox | TriageAction::MoveToInboxFrom(_) => {
                for k in keys {
                    x.snoozes.push((k.clone(), self.snoozes.set(k, None)));
                }
            }
            _ => {}
        }
        if matches!(action, TriageAction::Done | TriageAction::DoneLabel | TriageAction::Move(_) | TriageAction::Reclassify(_) | TriageAction::ScreenIn | TriageAction::ScreenOut | TriageAction::Trash | TriageAction::Spam) {
            for k in keys {
                self.clear_markers(k, &mut x);
            }
        }
        let (deltas, thread_of) = self.plan_threads(&action, keys);
        let name = action.toast_name();
        self.commit(action, deltas, thread_of, x, &name);
        let n = keys.len();
        let what = if n > 1 { format!("{name} · {n} threads") } else { name };
        self.toast_for(format!("{what} · {} to undo", self.settings.undo_key), now_ms)
    }

    /// The thread's class is the user's from now on, or Fini's again.
    fn give_class(&mut self, k: &ThreadKey, class: Option<MailClass>, x: &mut Extras) {
        let Some(t) = self.inbox.thread_mut(k) else { return };
        let was = std::mem::replace(&mut t.class_override, class);
        x.overrides.push((k.clone(), was));
        self.earlier.extend(was.filter(|w| class != Some(*w)).map(|class| crate::state::ThreadOverride { thread: k.clone(), class }));
    }

    /// Reclassify… → class, optionally "Always for this sender"
    /// (REQ-TRI-15): a stage-1 thread override, and with `always` a
    /// stage-3 sender-memory entry for the sender or List-Id.
    pub fn reclassify(&mut self, k: &ThreadKey, class: MailClass, always: bool, now_ms: i64) -> Toast {
        let mut x = Extras::default();
        if let Some(sender) = self.latest_sender_key(k, None).filter(|_| always) {
            let prev = self.pipeline.memory.remember(&k.account, sender.clone(), class);
            x.memory.push((k.account.clone(), sender, prev));
        }
        self.act_with(x, TriageAction::Reclassify(class), std::slice::from_ref(k), now_ms)
    }

    fn latest_sender_key(&self, k: &ThreadKey, there: Option<&Label>) -> Option<SenderKey> {
        let latest = self.inbox.sender_mail_in(k, there)?;
        self.inbox.meta(&MessageKey { account: k.account.clone(), message: latest.id.clone() }).map(|m| m.sender_key.clone())
    }

    /// The reader opened these threads (REQ-RDR-29, D127): remove `UNREAD`
    /// locally and queue it for the provider like any triage change, but
    /// push no undo entry and show no toast, so `Cmd-Z` after Done still
    /// undoes the Done. Returns whether anything changed; a thread already
    /// read queues nothing.
    pub fn mark_read_quietly(&mut self, keys: &[ThreadKey]) -> bool {
        let (deltas, thread_of) = self.plan_threads(&TriageAction::MarkRead, keys);
        if deltas.is_empty() {
            return false;
        }
        for (a, d) in &deltas {
            self.inbox.apply_delta(a, d);
        }
        let provider: Vec<(AccountId, LabelDelta)> = deltas.iter().map(|(a, d)| (a.clone(), provider_delta(d, self.local_only(a)))).collect();
        self.queue.enqueue(&TriageAction::MarkRead.toast_name(), deltas, provider, thread_of);
        true
    }

    /// Mark read / unread (REQ-TRI-46): an unread thread becomes read on
    /// every message; a read thread gets `UNREAD` on its latest message.
    pub fn toggle_read(&mut self, k: &ThreadKey, now_ms: i64) -> Toast {
        let action = if self.inbox.is_unread(k) { TriageAction::MarkRead } else { TriageAction::MarkUnread };
        self.act(action, std::slice::from_ref(k), now_ms)
    }

    pub fn snooze(&mut self, k: &ThreadKey, preset: SnoozePreset, now_ms: i64) -> Toast {
        let until_ms = preset.due_ms(now_ms, self.settings.tz_offset_min);
        self.act(TriageAction::Snooze { until_ms }, std::slice::from_ref(k), now_ms)
    }

    /// Return every snoozed thread that is due: `INBOX` back, `fini/snoozed`
    /// off, sorted to the top of its view. Called on a timer while Fini
    /// runs and at launch (REQ-TRI-21). Not an undoable user action.
    pub fn wake_snoozed(&mut self, now_ms: i64) -> Vec<ThreadKey> {
        let due = self.snoozes.due_at(now_ms);
        for k in &due {
            self.snoozes.set(k, None);
            self.mark_unsaved(&k.account);
            let (deltas, thread_of) = self.plan_threads(&TriageAction::Unsnooze, std::slice::from_ref(k));
            self.note_state(&Extras::default(), &deltas);
            for (a, d) in &deltas {
                self.inbox.apply_delta(a, d);
            }
            let provider = deltas.iter().map(|(a, d)| (a.clone(), provider_delta(d, self.local_only(a)))).collect();
            self.queue.enqueue("Unsnooze", deltas, provider, thread_of);
            let back = !self.inbox.inbox_messages(k).is_empty();
            if let Some(t) = self.inbox.thread_mut(k).filter(|_| back) {
                t.resurfaced_ms = Some(now_ms);
            }
        }
        due
    }

    /// Screener threads from `sender` on `account`.
    pub fn waiting_from(&self, account: &AccountId, sender: &SenderKey) -> Vec<ThreadKey> {
        self.inbox
            .view_threads(&View::Screener, &AccountFilter::one(account.clone()))
            .into_iter()
            .filter(|k| self.inbox.inbox_meta(k).iter().any(|(_, meta)| &meta.sender_key == sender))
            .collect()
    }

    /// Blocked threads from `sender` on `account`: their mail that carries
    /// `fini/screened-out` (the Screener's Blocked tab, D171).
    pub fn blocked_from(&self, account: &AccountId, sender: &SenderKey) -> Vec<ThreadKey> {
        self.inbox
            .view_threads(&View::ScreenedOut, &AccountFilter::one(account.clone()))
            .into_iter()
            .filter(|k| self.inbox.meta_for_thread(k).iter().any(|(m, meta)| m.labels.contains(&Label::ScreenedOut) && &meta.sender_key == sender))
            .collect()
    }

    /// The address the mail of `sender` in thread `k` came from: of their
    /// newest blocked mail there, else of their newest.
    fn address_in(&self, k: &ThreadKey, sender: &SenderKey) -> Option<SenderKey> {
        let theirs = self.inbox.meta_for_thread(k).into_iter().filter(|(_, meta)| &meta.sender_key == sender);
        theirs.max_by_key(|(m, _)| (m.labels.contains(&Label::ScreenedOut), m.date_ms)).map(|(m, _)| address_of(m))
    }

    /// The mail in thread `k` that carries `Fini/Screened Out` and that no
    /// decision blocks (any more).
    fn freed_in(&self, k: &ThreadKey) -> Vec<(&Message, &MessageMeta)> {
        let blocked = |m: &Message, meta: &MessageMeta| matches!(self.screener.decide_on(&k.account, m, &[address_of(m), meta.sender_key.clone()]), Some((_, Decision::Out)));
        self.inbox.meta_for_thread(k).into_iter().filter(|(m, meta)| m.labels.contains(&Label::ScreenedOut) && !blocked(m, meta)).collect()
    }

    /// Threads in the inbox from `sender` on `account`, Critical left out
    /// (it is never moved or blocked by a sender decision): the Screener's
    /// waiting mail and the mail already let in. Not for what the user sent (D243).
    pub fn inbox_from(&self, account: &AccountId, sender: &SenderKey) -> Vec<ThreadKey> {
        let mut keys: Vec<ThreadKey> = self
            .inbox
            .thread_keys()
            .filter(|k| &k.account == account && self.inbox.thread_class(k).is_some_and(|c| c != MailClass::Critical))
            .filter(|k| self.inbox.inbox_meta(k).iter().any(|(m, meta)| !m.is_sent() && &meta.sender_key == sender))
            .cloned()
            .collect();
        keys.sort_by(|a, b| self.inbox.sort_time(b).cmp(&self.inbox.sort_time(a)).then_with(|| a.cmp(b)));
        keys
    }

    /// Changes whenever [`Triage::allowed_senders`] (the first) or
    /// [`Inbox::screener_senders`] (the second) may answer differently, so
    /// that whoever shows them asks again only then.
    pub fn senders_rev(&self) -> ([u64; 3], u64) {
        let [names, waiting] = self.inbox.senders().revs();
        ([names, self.screener.rev(), self.pipeline.memory.rev()], waiting)
    }

    /// Every allowed sender on the accounts `filter` allows, by name (the
    /// Screener's Allowed tab, D171). Name comes from their latest mail Fini
    /// holds; the lane is sender memory's, as for their mail, else `None`:
    /// the rules sort it. A decision only says that they are let in.
    pub fn allowed_senders(&self, filter: &AccountFilter) -> Vec<AllowedSender> {
        let kept = self.inbox.senders();
        let mut out = vec![];
        for a in self.inbox.accounts.keys().filter(|a| filter.allows(a)) {
            for (key, d) in self.screener.allowed(a) {
                let lane = self.pipeline.memory.get(a, &key);
                let name = kept.name(a, &key);
                out.push(AllowedSender { account: a.clone(), key, name, lane, decided: d.is_some() });
            }
        }
        out.sort_by_cached_key(|s| (s.sort_name(), s.account.clone()));
        out
    }

    /// Which of the senders of a selection a Screener decision changes: each
    /// once and, where some wait for a decision and others do not, only those
    /// that wait. Mail in the Screener is what waits: decisions made before
    /// they were saved (D187) are known only by where the mail is now.
    fn to_decide(&self, senders: &[(AccountId, SenderKey)]) -> Vec<(AccountId, SenderKey)> {
        let mut out: Vec<(AccountId, SenderKey)> = vec![];
        for s in senders {
            if !out.contains(s) {
                out.push(s.clone());
            }
        }
        let stored = |a: &AccountId, k: &SenderKey| self.screener.account(a).is_some_and(|s| s.screened_in.contains(k) || s.decision(k).is_some());
        let waits: Vec<bool> = out.iter().map(|(a, k)| !stored(a, k) && !self.waiting_from(a, k).is_empty()).collect();
        if waits.contains(&true) {
            let mut waits = waits.into_iter();
            out.retain(|_| waits.next() == Some(true));
        }
        out
    }

    /// [`Triage::screen_in_all`] for one sender.
    pub fn screen_in(&mut self, account: &AccountId, sender: &SenderKey, class: MailClass, now_ms: i64) -> Toast {
        self.screen_in_all(&[(account.clone(), sender.clone())], class, now_ms)
    }

    /// [`Triage::screen_in_all`] for the senders of the threads the user chose.
    /// Where such a mail came through a mailing list, a block of the address on
    /// it goes too, or that same mail would stay blocked. Only the address on the
    /// chosen mail: others who write to the list stay as the user decided.
    ///
    /// A thread that a block took out of the inbox comes back whoever wrote its
    /// newest mail: the block that did it ends, where its sender has none. For
    /// the user's own address nothing is stored instead (D243).
    pub fn screen_in_threads(&mut self, threads: &[ThreadKey], class: MailClass, now_ms: i64) -> Toast {
        self.let_in(threads, false, None, class, now_ms)
    }

    /// [`Triage::screen_in_threads`] for threads chosen in the Blocked tab: also
    /// one that is in the inbox again is there for its blocked mail.
    pub fn unblock_threads(&mut self, threads: &[ThreadKey], class: MailClass, now_ms: i64) -> Toast {
        self.let_in(threads, true, None, class, now_ms)
    }

    /// [`Triage::screen_in_threads`] in the view of Trash or Spam: for the senders
    /// of the mail that is there (D249).
    pub fn screen_in_threads_there(&mut self, threads: &[ThreadKey], there: &Label, class: MailClass, now_ms: i64) -> Toast {
        self.let_in(threads, false, Some(there), class, now_ms)
    }

    fn let_in(&mut self, threads: &[ThreadKey], blocked: bool, there: Option<&Label>, class: MailClass, now_ms: i64) -> Toast {
        let mut own: Vec<(AccountId, SenderKey)> = vec![];
        let mut other: HashMap<&ThreadKey, SenderKey> = HashMap::new();
        let mut waiting: Vec<ThreadKey> = vec![];
        for k in threads {
            let theirs = self.latest_sender_key(k, there);
            let is_out = |a: &SenderKey| self.screener.account(&k.account).and_then(|s| s.decision(a)) == Some(Decision::Out);
            let out = |s: &SenderKey| is_out(s) || self.address_in(k, s).is_some_and(|a| is_out(&a));
            let taken = blocked || self.inbox.inbox_messages(k).is_empty();
            if theirs.as_ref().is_some_and(|s| !taken || out(s)) {
                continue;
            }
            let mail = self.inbox.meta_for_thread(k);
            let took = mail.iter().filter(|(m, _)| m.labels.contains(&Label::ScreenedOut));
            let by = took.filter_map(|(m, meta)| Some((*m, [address_of(m), meta.sender_key.clone()].into_iter().find(|s| is_out(s))?))).max_by_key(|(m, _)| m.date_ms);
            match by {
                Some((m, s)) if m.is_sent() => {
                    own.push((k.account.clone(), s));
                    waiting.push(k.clone());
                }
                Some((_, s)) => _ = other.insert(k, s),
                None if theirs.is_none() => waiting.push(k.clone()),
                None => {}
            }
        }
        let of = |k: &ThreadKey| match other.get(k) {
            Some(s) => Some((k.account.clone(), s.clone())),
            None if waiting.contains(k) => None,
            None => Some((k.account.clone(), self.latest_sender_key(k, there)?)),
        };
        let senders: Vec<_> = threads.iter().filter_map(of).collect();
        let on_list = |k: &ThreadKey| {
            let (account, sender) = of(k)?;
            let address = self.address_in(k, &sender).filter(|a| a != &sender)?;
            Some((account, sender, address))
        };
        let addresses: Vec<_> = threads.iter().filter_map(on_list).collect();
        self.allow(&senders, &addresses, Own { blocked: own, threads: waiting }, class, now_ms)
    }

    /// Screen in (REQ-TRI-19): each sender's default class becomes `class`
    /// (stage-3 memory, so later mail skips the Screener into that class),
    /// and their waiting mail leaves the Screener for that class. A blocked
    /// sender is unblocked the same way (D171): the block is replaced by the
    /// lane, and their blocked mail comes back to the inbox in it, but for mail
    /// that another decision blocks. One undo step for all; which senders:
    /// [`Triage::to_decide`].
    pub fn screen_in_all(&mut self, senders: &[(AccountId, SenderKey)], class: MailClass, now_ms: i64) -> Toast {
        self.allow(senders, &[], Own::default(), class, now_ms)
    }

    /// `addresses`: per sender, an address whose own block ends with this.
    fn allow(&mut self, senders: &[(AccountId, SenderKey)], addresses: &[(AccountId, SenderKey, SenderKey)], own: Own, class: MailClass, now_ms: i64) -> Toast {
        let senders = self.to_decide(senders);
        let mut x = Extras::default();
        let mut threads: Vec<(ThreadKey, bool)> = vec![];
        let mut unblocked = 0;
        // Every decision first: what is still blocked depends on all of them.
        let mut ended: Vec<Vec<SenderKey>> = vec![];
        for (account, sender) in &senders {
            let theirs = addresses.iter().filter(|(a, s, _)| a == account && s == sender).map(|(_, _, address)| address);
            let mut out = vec![];
            for address in theirs {
                if self.screener.account(account).and_then(|s| s.decision(address)) == Some(Decision::Out) {
                    x.decisions.push((account.clone(), address.clone(), self.screener.account_mut(account).set_decision(address.clone(), None)));
                    out.push(address.clone());
                }
            }
            let was = self.screener.account_mut(account).set_decision(sender.clone(), Some(Decision::In { class }));
            if was == Some(Decision::Out) {
                out.push(sender.clone());
            }
            x.decisions.push((account.clone(), sender.clone(), was));
            x.memory.push((account.clone(), sender.clone(), self.pipeline.memory.remember(account, sender.clone(), class)));
            ended.push(out);
        }
        for ((account, sender), ended) in senders.iter().zip(&ended) {
            let waiting = self.waiting_from(account, sender);
            let mut blocked: Vec<ThreadKey> = vec![];
            for key in ended.iter().filter(|k| *k != sender).chain([sender]) {
                let theirs = |k: &ThreadKey| self.freed_in(k).iter().any(|(_, meta)| &meta.sender_key == key);
                blocked.extend(self.blocked_from(account, key).into_iter().filter(theirs));
            }
            if !blocked.is_empty() || !ended.is_empty() {
                unblocked += 1;
            }
            for t in waiting.into_iter().map(|k| (k, false)).chain(blocked.into_iter().map(|k| (k, true))) {
                // Two of the senders can write in one thread.
                if !threads.contains(&t) {
                    self.clear_markers(&t.0, &mut x);
                    threads.push(t);
                }
            }
        }
        // The user's own address: its block ends, and nothing is stored instead.
        let mut lifted: Vec<(AccountId, SenderKey)> = vec![];
        for s in own.blocked {
            if !lifted.contains(&s) {
                x.decisions.push((s.0.clone(), s.1.clone(), self.screener.account_mut(&s.0).set_decision(s.1.clone(), None)));
                lifted.push(s);
            }
        }
        let back = lifted.iter().flat_map(|(account, s)| self.blocked_from(account, s)).chain(own.threads);
        let back: Vec<(ThreadKey, bool)> = back.map(|k| (!self.freed_in(&k).is_empty(), k)).map(|(unblock, k)| (k, unblock)).collect();
        for t in back {
            if (t.1 || self.inbox.in_screener(&t.0)) && !threads.contains(&t) {
                self.clear_markers(&t.0, &mut x);
                threads.push(t);
            }
        }
        unblocked += lifted.len();
        let senders = [senders, lifted].concat();
        // Screen in (or unblock), then set the class, planned on the result
        // of the first.
        let mut deltas = vec![];
        let mut thread_of = HashMap::new();
        for (k, unblock) in &threads {
            let mut msgs = self.inbox.thread_messages_cloned(k);
            let mut planned: Vec<LabelDelta> = vec![];
            if *unblock {
                let freed: Vec<MessageId> = self.freed_in(k).into_iter().map(|(m, _)| m.id.clone()).collect();
                for m in msgs.iter().filter(|m| freed.contains(&m.id)) {
                    // What is in Trash or Spam by now stays there (D248).
                    let add: &[Label] = if m.is_away() { &[] } else { &[Label::Inbox] };
                    let d = LabelDelta::effective(m, add, &[Label::ScreenedOut, Label::Screener]);
                    if !d.is_empty() {
                        planned.push(d);
                    }
                }
            } else {
                planned = TriageAction::ScreenIn.plan(&msgs);
            }
            for step in 0..2 {
                if step == 1 {
                    planned = TriageAction::Reclassify(class).plan(&msgs);
                }
                for d in std::mem::take(&mut planned) {
                    if let Some(m) = msgs.iter_mut().find(|m| m.id == d.message) {
                        d.apply(&mut m.labels);
                    }
                    thread_of.insert(d.message.clone(), k.clone());
                    deltas.push((k.account.clone(), d));
                }
            }
        }
        let unblock = !senders.is_empty() && unblocked == senders.len();
        self.commit(TriageAction::ScreenIn, deltas, thread_of, x, if unblock { "Unblock" } else { "Screen in" });
        let who = describe(&senders);
        let text = if unblock {
            format!("Unblocked {who} → {}", lane_name(class))
        } else {
            format!("Screened in {who} as {}", class.short_name())
        };
        self.toast_for(format!("{text} · {} to undo", self.settings.undo_key), now_ms)
    }

    /// [`Triage::move_senders`] for one sender.
    pub fn move_sender(&mut self, account: &AccountId, sender: &SenderKey, class: MailClass, now_ms: i64) -> Toast {
        self.move_senders(&[(account.clone(), sender.clone())], class, now_ms)
    }

    /// Move allowed senders to another lane (the Allowed tab, D171): their
    /// decisions and sender memory become `class`, and their mail in the
    /// inbox moves there now. One undo step for all.
    pub fn move_senders(&mut self, senders: &[(AccountId, SenderKey)], class: MailClass, now_ms: i64) -> Toast {
        let mut x = Extras::default();
        let mut keys: Vec<ThreadKey> = vec![];
        for (account, sender) in senders {
            for k in self.inbox_from(account, sender) {
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
            x.decisions.push((account.clone(), sender.clone(), self.screener.account_mut(account).set_decision(sender.clone(), Some(Decision::In { class }))));
            x.memory.push((account.clone(), sender.clone(), self.pipeline.memory.remember(account, sender.clone(), class)));
        }
        for k in &keys {
            // A thread override would outrank the sender's new lane.
            self.give_class(k, None, &mut x);
        }
        let (deltas, thread_of) = self.plan_threads(&TriageAction::Reclassify(class), &keys);
        self.commit(TriageAction::Reclassify(class), deltas, thread_of, x, "Move sender");
        self.toast_for(format!("Moved {} → {} · {} to undo", describe(senders), lane_name(class), self.settings.undo_key), now_ms)
    }

    /// [`Triage::screen_out_all`] for one sender.
    pub fn screen_out(&mut self, account: &AccountId, sender: &SenderKey, now_ms: i64) -> Toast {
        self.screen_out_all(&[(account.clone(), sender.clone())], now_ms)
    }

    /// Screen out (REQ-TRI-19): `INBOX` off and `fini/screened-out` on for
    /// each sender's mail in the inbox now (waiting in the Screener, or let
    /// in before, when blocked from the Allowed tab, D171), and for their
    /// future mail at sync. Critical mail stays. One undo step for all;
    /// which senders: [`Triage::to_decide`].
    pub fn screen_out_all(&mut self, senders: &[(AccountId, SenderKey)], now_ms: i64) -> Toast {
        let senders = self.to_decide(senders);
        let mut x = Extras::default();
        let mut keys: Vec<ThreadKey> = vec![];
        for (account, sender) in &senders {
            for k in self.inbox_from(account, sender) {
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
            x.decisions.push((account.clone(), sender.clone(), self.screener.account_mut(account).set_decision(sender.clone(), Some(Decision::Out))));
        }
        for k in &keys {
            self.clear_markers(k, &mut x);
        }
        let (deltas, thread_of) = self.plan_threads(&TriageAction::ScreenOut, &keys);
        self.commit(TriageAction::ScreenOut, deltas, thread_of, x, "Screen out");
        self.toast_for(format!("Screened out {} · {} to undo", describe(&senders), self.settings.undo_key), now_ms)
    }

    /// Undo the most recent action (REQ-TRI-25). Returns the toast and, for
    /// a non-triage entry (a held send, a discarded draft), the entry for
    /// its owner to act on.
    pub fn undo(&mut self, now_ms: i64) -> Option<(Toast, Option<UndoEntry>)> {
        let (entry, x) = self.undo.pop()?;
        let text = entry.describe();
        // Redo replays label deltas only: an entry that also changed local
        // state (a class override, sender memory, a snooze, a Screener
        // decision) is not redoable, and nothing older may be redone past it.
        if matches!(entry, UndoEntry::Triage { .. }) && x.is_empty() {
            self.redo.push(entry.clone());
        } else {
            self.redo.clear();
        }
        if let UndoEntry::Triage { .. } = &entry {
            let inverse = entry.inverse_deltas();
            self.note_state(&x, &inverse);
            let mut thread_of = HashMap::new();
            for (a, d) in &inverse {
                self.inbox.apply_delta(a, d);
                if let Some(m) = self.inbox.message(&MessageKey { account: a.clone(), message: d.message.clone() }) {
                    thread_of.insert(d.message.clone(), ThreadKey { account: a.clone(), thread: m.thread_id.clone() });
                }
            }
            let provider = inverse.iter().map(|(a, d)| (a.clone(), provider_delta(d, self.local_only(a)))).collect();
            self.queue.enqueue("Undo", inverse, provider, thread_of);
            for (k, prev) in x.overrides.into_iter().rev() {
                self.give_class(&k, prev, &mut Extras::default());
            }
            for (a, key, prev) in x.memory.into_iter().rev() {
                match prev {
                    Some(c) => self.pipeline.memory.remember(&a, key, c),
                    None => self.pipeline.memory.forget(&a, &key),
                };
            }
            for (k, prev) in x.snoozes.into_iter().rev() {
                self.snoozes.set(&k, prev);
            }
            for (a, key, prev) in x.decisions.into_iter().rev() {
                self.screener.account_mut(&a).set_decision(key, prev);
            }
            for (mk, hits) in x.markers {
                if let Some(now) = self.inbox.markers_mut(&mk) {
                    *now = hits;
                }
            }
            return Some((self.toast_for(text, now_ms), None));
        }
        Some((self.toast_for(text, now_ms), Some(entry)))
    }

    /// Redo the most recently undone label-only action (REQ-TRI-25): its
    /// label changes are applied and queued for the provider again, and it
    /// goes back on the undo stack. `None` when there is nothing to redo.
    pub fn redo(&mut self, now_ms: i64) -> Option<Toast> {
        let entry = self.redo.pop()?;
        let UndoEntry::Triage { action, deltas } = &entry else { return None };
        self.note_state(&Extras::default(), deltas);
        let mut thread_of = HashMap::new();
        for (a, d) in deltas {
            self.inbox.apply_delta(a, d);
            if let Some(m) = self.inbox.message(&MessageKey { account: a.clone(), message: d.message.clone() }) {
                thread_of.insert(d.message.clone(), ThreadKey { account: a.clone(), thread: m.thread_id.clone() });
            }
        }
        let provider = deltas.iter().map(|(a, d)| (a.clone(), provider_delta(d, self.local_only(a)))).collect();
        self.queue.enqueue(&action.toast_name(), deltas.clone(), provider, thread_of);
        let text = format!("Redid {}", action.toast_name());
        self.undo.push(entry, Extras::default());
        Some(self.toast_for(text, now_ms))
    }

    /// Push a non-triage entry (a held send, a discarded draft) on the one
    /// undo stack. Returns an evicted entry for its owner to finalise.
    pub fn push_undo(&mut self, e: UndoEntry) -> Option<UndoEntry> {
        self.redo.clear();
        self.undo.push(e, Extras::default())
    }

    /// The entry Undo would reverse next.
    pub fn peek_undo(&self) -> Option<&UndoEntry> {
        self.undo.stack.peek()
    }

    /// The entry Redo would do again next.
    pub fn peek_redo(&self) -> Option<&UndoEntry> {
        self.redo.last()
    }

    /// That entry's id: which of two stacks' entries is the newer.
    pub fn peek_undo_id(&self) -> Option<u64> {
        self.undo.stack.peek_id()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.stack.len()
    }

    // ── Bulk ────────────────────────────────────────────────────────────

    /// Step one of "Mark all in view done": the threads it would clear.
    /// The Critical band is left out unless `include_critical`.
    pub fn prepare_mark_all_done(&self, include_critical: bool) -> MarkAllConfirm {
        let mut threads = self.inbox.view_threads(&self.ui.view, &self.ui.filter);
        if include_critical && self.ui.view.is_inbox_view() {
            threads.extend(self.inbox.critical_threads(&self.ui.filter));
        }
        MarkAllConfirm { view: self.ui.view.clone(), threads, include_critical }
    }

    /// Step two, after the user confirms.
    pub fn confirm_mark_all_done(&mut self, c: MarkAllConfirm, now_ms: i64) -> Toast {
        self.act(TriageAction::Done, &c.threads, now_ms)
    }

    // ── Provider ────────────────────────────────────────────────────────

    /// Drain the queue; rejected changes are reverted locally and raise an
    /// error banner (REQ-TRI-24).
    pub fn sync_queue(&mut self, now_ms: i64, sink: &mut dyn LabelSink, max_calls: usize) -> DrainReport {
        let r = self.queue.drain(now_ms, sink, max_calls);
        for rej in &r.rejections {
            for (a, d) in &rej.revert {
                self.inbox.apply_delta(a, d);
            }
            self.note_state(&Extras::default(), &rej.revert);
            let ids: BTreeSet<&MessageId> = rej.revert.iter().filter(|(_, d)| touches_class(&d.add, &d.remove)).map(|(_, d)| &d.message).collect();
            for k in &rej.threads {
                let now: Vec<_> = self.inbox.thread_messages(k).into_iter().map(|m| (m.id.clone(), m.labels.clone(), ids.contains(&m.id))).collect();
                self.class_refused(k, &now);
            }
            self.banners.push(rej.banner());
        }
        r
    }

    /// The `fini/state` record for an account (snooze due times and
    /// Screener decisions as JSON), or `None` for a Local-only account,
    /// which never gets one (REQ-TRI-47, D8, D16).
    pub fn state_record(&self, account: &AccountId) -> Option<String> {
        if self.local_only(account) {
            return None;
        }
        let snoozes: Vec<(&ThreadKey, i64)> = self.snoozes.due.values().filter(|(k, _)| &k.account == account).map(|(k, d)| (k, *d)).collect();
        let screener = self.screener.account(account).cloned().unwrap_or_default();
        Some(serde_json::json!({ "snoozes": snoozes, "screener": screener }).to_string())
    }
}
