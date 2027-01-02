//! The running integration: fini-sync's `AccountSync` per account, the
//! rules `Pipeline` inside `fini_triage::Triage`, and the label path back
//! from triage to sync's outbox.
//!
//! Two halves share one [`Hub`]:
//! - [`Integration`] owns the sync engines and runs on the async executor
//!   (`tick` does network I/O);
//! - the UI holds the `Arc<Hub>` and changes `Hub::triage` directly, so a
//!   triage action is applied in the same frame (REQ-USR-08). The hub's lock
//!   is only ever held for in-memory work, never across an await.

use futures::StreamExt as _;
use super::guard::{caught, caught_now, Mutex};
use super::item::{labels_of, read_mail, NoDns};
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::label::Label;
use fini_core::triage::LabelDelta;
use fini_mime::localauth::{LocalAuthResult, TxtSource};
use fini_platform::badge::{BadgeController, MailClass as BadgeClass, UnreadCounts};
use fini_provider::model::{LabelOp, MessageMeta};
use fini_provider::{Provider, ProviderError};
use fini_sync::auth::{AccountAuth, Clock};
use fini_sync::{with_priority, AccountStatus, AccountSync, MemoryRawCache, Priority, RawCache, ReauthOutcome, SharedTxtSource, SyncState, SyncStore};
use fini_sync::status::stopped_text;
use fini_triage::queue::{Batch, LabelSink, ProviderError as QueueError, Rejection};
use fini_triage::{AccountFilter, AccountHealth, AccountInfo, BadgeSource, NotificationRequest, Standing, ThreadKey, Triage, View};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use tokio::task::JoinSet;

/// Posts a system notification (REQ-TRI-42).
pub trait Notifier: Send {
    fn post(&mut self, n: &NotificationRequest);
    /// Take a thread's notification off the screen, if it is still there.
    fn withdraw(&mut self, k: &ThreadKey);
}

/// The notification's id: the thread it opens when clicked.
pub fn notification_id(k: &ThreadKey) -> String {
    format!("{}\u{1f}{}", k.account.as_str(), k.thread.as_str())
}

/// The thread a notification id names.
pub fn thread_of_notification(id: &str) -> Option<ThreadKey> {
    let (a, t) = id.split_once('\u{1f}')?;
    Some(ThreadKey { account: AccountId::new(a), thread: ThreadId::new(t) })
}

/// What a conversation's notification shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// The message, and how it stood when this was posted.
    Message(MessageId, Standing),
    /// Posted by a version that kept no note with it.
    Thread,
}

impl Shown {
    /// What Fini adds to what the notification shows: the message's id and three
    /// flags (D267).
    fn note(message: &MessageId, s: Standing) -> String {
        let flags: String = [(s.unread, 'u'), (s.in_inbox, 'i'), (s.done, 'd')].into_iter().filter_map(|(on, c)| on.then_some(c)).collect();
        format!("{}\u{1f}{flags}", message.as_str())
    }

    fn from_note(note: Option<&str>) -> Shown {
        match note.and_then(|n| n.split_once('\u{1f}')) {
            Some((m, f)) => Shown::Message(MessageId::new(m), Standing { unread: f.contains('u'), in_inbox: f.contains('i'), done: f.contains('d') }),
            None => Shown::Thread,
        }
    }
}

/// Posts through `fini_platform::PlatformServices::post_notification`:
/// sender as title, account as subtitle, subject as body; the id names the
/// thread so a click opens it (REQ-TRI-42). With *Show message preview* off
/// the request holds neither sender nor subject (D189).
pub struct PlatformNotifier(pub Arc<dyn fini_platform::PlatformServices>);

impl Notifier for PlatformNotifier {
    fn post(&mut self, n: &NotificationRequest) {
        let u = fini_platform::UserNotification {
            id: notification_id(&n.thread),
            title: n.sender.clone(),
            subtitle: Some(n.account.clone()),
            body: n.subject.clone(),
            sound: n.sound.clone().map(fini_platform::Sound::Named),
            actions: vec![],
            note: Some(Shown::note(&n.message, n.standing)),
        };
        // Refused (permission off, Focus) is not an error to surface here:
        // Settings › Notifications shows `notification_status`.
        let _ = self.0.post_notification(&u);
    }
    fn withdraw(&mut self, k: &ThreadKey) {
        let _ = self.0.withdraw_notification(&notification_id(k));
    }
}

/// Route notification clicks to `hub`: the clicked thread is queued in
/// `Hub::open_requests` for the UI to open (REQ-TRI-42).
pub fn route_notification_clicks(platform: &dyn fini_platform::PlatformServices, hub: &Arc<Hub>) {
    let weak = Arc::downgrade(hub);
    let _ = platform.set_notification_click_handler(Arc::new(move |id: &str, action: Option<&str>| {
        if let Some(hub) = weak.upgrade().filter(|_| crate::calendar::is_calendar_notification(id)) {
            hub.calendar_clicks.lock().unwrap().push((id.to_string(), action.map(String::from)));
            return;
        }
        if let (Some(hub), Some(k)) = (weak.upgrade(), thread_of_notification(id)) {
            hub.open_requests.lock().unwrap().push(k);
            hub.bump();
        }
    }));
}

/// At the start, ask the system which mail notifications of earlier runs are
/// still there, so that they go like those of this one (D267). Those of an
/// account that Settings does not have go at once; with a Settings file that
/// could not be opened, nobody knows that of any.
pub fn take_up_notifications(platform: &Arc<dyn fini_platform::PlatformServices>, hub: &Arc<Hub>, s: &crate::settings::Settings) {
    let known: Option<BTreeSet<AccountId>> = (!s.unopened).then(|| s.accounts.iter().map(|a| a.account_id()).collect());
    let (weak, p) = (Arc::downgrade(hub), platform.clone());
    let asked = platform.delivered_notifications(Box::new(move |found| {
        let Some(hub) = weak.upgrade() else { return };
        for n in found.iter().filter(|n| !crate::calendar::is_calendar_notification(&n.id)) {
            let Some(k) = thread_of_notification(&n.id) else { continue };
            if known.as_ref().is_some_and(|a| !a.contains(&k.account)) && !hub.addresses.lock().unwrap().contains_key(&k.account) {
                let _ = p.withdraw_notification(&n.id);
                continue;
            }
            // Not in place of one that this run has posted since.
            hub.notified.lock().unwrap().entry(k).or_insert_with(|| Shown::from_note(n.note.as_deref()));
        }
    }));
    if let Err(e) = asked {
        tracing::info!(error = %e, "notifications of earlier runs: not asked for");
    }
}

/// Records notifications (tests, and the app until the platform call exists).
#[derive(Default, Clone)]
pub struct RecordingNotifier(pub Arc<Mutex<Vec<NotificationRequest>>>);

impl Notifier for RecordingNotifier {
    fn post(&mut self, n: &NotificationRequest) {
        self.0.lock().unwrap().push(n.clone());
    }
    fn withdraw(&mut self, k: &ThreadKey) {
        self.0.lock().unwrap().retain(|n| n.thread != *k);
    }
}

/// Requests from the UI to the sync side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cmd {
    /// `fini.reauth_account` (REQ-PRV-10).
    Reauth(AccountId),
    /// Refresh: poll every account now.
    PollNow,
    /// Poll one account now (`fini.sync_account`).
    PollAccount(AccountId),
    /// Settings › General › Check for new mail: the poll interval, the same
    /// focused or not (REQ-SET-21); `None` is Manually.
    PollInterval(Option<u64>),
    /// Settings › Accounts › Full Resync…: forget the sync cursor and fetch
    /// the whole mailbox again (`fini.account.resync`).
    FullResync(AccountId),
    /// Settings › Accounts › Send-as › Refresh: read `users.settings.sendAs` now.
    RefreshSendAs(AccountId),
    /// The Label list opened: read the account's labels now.
    RefreshLabels(AccountId),
    /// The reader opened messages whose source is not stored: fetch each once, at
    /// interactive priority, into the raw cache (REQ-PRV-40).
    FetchBodies(Vec<(AccountId, MessageId)>),
}

impl Cmd {
    /// The one account it is about.
    fn account(&self) -> Option<&AccountId> {
        match self {
            Cmd::Reauth(a) | Cmd::PollAccount(a) | Cmd::FullResync(a) | Cmd::RefreshSendAs(a) | Cmd::RefreshLabels(a) => Some(a),
            Cmd::PollNow | Cmd::PollInterval(_) | Cmd::FetchBodies(_) => None,
        }
    }
}

/// The raw-source cache sync and the reader share (REQ-PRV-40). In memory until the
/// app opens the store and installs the encrypted cache (`Storage::install`).
///
/// Every source is written through here, so this is where an account that was
/// removed is refused: a fetch that was under way writes nothing after it.
pub struct SharedRaw {
    cache: Mutex<Arc<dyn RawCache>>,
    closed: RwLock<BTreeSet<AccountId>>,
}

impl Default for SharedRaw {
    fn default() -> Self {
        SharedRaw { cache: Mutex::new(Arc::new(MemoryRawCache::new())), closed: RwLock::default() }
    }
}

impl SharedRaw {
    pub fn install(&self, cache: Arc<dyn RawCache>) {
        *self.cache.lock().unwrap() = cache;
    }
    fn current(&self) -> Arc<dyn RawCache> {
        self.cache.lock().unwrap().clone()
    }
    /// Refuse the account's sources from here on. A write under way ends first.
    fn close(&self, account: &AccountId) {
        self.closed.write().unwrap().insert(account.clone());
    }
    fn open(&self, account: &AccountId) {
        self.closed.write().unwrap().remove(account);
    }
}

impl RawCache for SharedRaw {
    fn get(&self, account: &fini_provider::AccountId, id: &str) -> Option<Vec<u8>> {
        self.current().get(account, id)
    }
    fn put(&self, account: &fini_provider::AccountId, id: &str, raw: &[u8]) {
        let closed = self.closed.read().unwrap();
        if !closed.contains(&AccountId::new(account.as_str())) {
            self.current().put(account, id, raw)
        }
    }
    fn remove(&self, account: &fini_provider::AccountId, id: &str) -> std::io::Result<bool> {
        self.current().remove(account, id)
    }
    fn contains(&self, account: &fini_provider::AccountId, id: &str) -> bool {
        self.current().contains(account, id)
    }
}

/// An account the UI connected, waiting for the sync side to take it
/// (Settings › Accounts › +, REQ-PRV-29). `Integration::tick` adds it.
pub struct NewAccount {
    pub info: AccountInfo,
    pub provider: Arc<dyn Provider>,
    pub store: Arc<dyn SyncStore>,
    pub auth: Arc<dyn AccountAuth>,
    pub clock: Arc<dyn Clock>,
}

/// State both halves read. Lock order: `saved`, then `triage`, then `waiting`
/// or `badge`, then `badged_invites`.
pub struct Hub {
    pub triage: Mutex<Triage>,
    /// Where each account's triage state is kept (D187).
    pub saved: Mutex<super::saved::SavedStates>,
    /// The changes the outbox does not have yet, in each account's store (D242).
    pub waiting: super::waiting::Waiting,
    /// Mail a command takes in ahead of sync (D240). Locked after `triage`.
    pub taking: Mutex<super::take_in::Taking>,
    /// Told once the account's next poll that was asked for is over.
    pub looks: Mutex<Vec<(AccountId, tokio::sync::oneshot::Sender<()>)>>,
    /// What DKIM and DMARC are checked with ([`Integration::with_dns`]).
    pub dns: Mutex<Option<SharedTxtSource>>,
    pub badge: Mutex<Option<BadgeController>>,
    /// Each account's sync status, for the sidebar and banners (REQ-USR-14).
    pub status: Mutex<BTreeMap<AccountId, AccountStatus>>,
    /// Local DKIM/DMARC results stored at sync (shown by the metadata panel).
    pub local_auth: Mutex<HashMap<MessageId, LocalAuthResult>>,
    /// Called for every message after it first syncs (raw cache, attachment
    /// metadata); installed by the app once the store is open.
    pub sync_hook: Mutex<Option<SyncHook>>,
    pub cmds: Mutex<Vec<Cmd>>,
    /// Told of each `Cmd::FetchBodies`.
    opened: tokio::sync::Notify,
    /// The outcome of each re-authentication, for the UI and tests.
    pub reauth_log: Mutex<Vec<(AccountId, ReauthOutcome)>>,
    /// Threads to open, from notification clicks (REQ-TRI-42).
    pub open_requests: Mutex<Vec<ThreadKey>>,
    /// New mail with a calendar part, for the UI loop to post (REQ-SET-28).
    pub invites_arrived: Mutex<Vec<crate::calendar::Arrived>>,
    /// Set once a UI loop takes `invites_arrived`; until then such mail notifies as mail.
    pub wants_invites: std::sync::atomic::AtomicBool,
    /// Clicks on invite banners and reminders (id, button), for the UI loop (REQ-SET-28).
    pub calendar_clicks: Mutex<Vec<(String, Option<String>)>>,
    /// Invites the user chose "Badge only" for, until they are read (REQ-SET-28).
    pub badged_invites: Mutex<BTreeSet<ThreadKey>>,
    /// What each conversation's notification shows, those of earlier runs too.
    pub notified: Mutex<HashMap<ThreadKey, Shown>>,
    /// Accounts the UI connected, for the next tick to add.
    pub adds: Mutex<Vec<NewAccount>>,
    /// Accounts the UI removed, for the next tick to drop.
    pub removes: Mutex<Vec<AccountId>>,
    /// The UI has mirrored this hub at least once.
    pub mirrored: std::sync::atomic::AtomicBool,
    /// Accounts removed since launch: the mirror drops them from the shell.
    pub removed: Mutex<BTreeSet<AccountId>>,
    /// What to do once sync lets go of an account that was removed, for one
    /// it did not let go of in time.
    late: Mutex<BTreeMap<AccountId, Box<dyn FnOnce() + Send>>>,
    /// Accounts of which nothing is left in the store, the Keychain and the
    /// cache, for [`crate::accounts::leaving::settle`].
    pub wiped: Mutex<BTreeSet<AccountId>>,
    /// The accounts in Settings with their addresses, for the sync side.
    addresses: Mutex<BTreeMap<AccountId, String>>,
    /// Bumped to have the window mirror and redraw. A change to what
    /// [`super::mirror::Shown`] holds needs no bump: the UI loop sees it.
    pub generation: AtomicU64,
    /// Each connected account's provider, for live search (`search::live`).
    pub providers: Mutex<BTreeMap<AccountId, Arc<dyn Provider>>>,
    /// Each connected account's calendar, for invites (D179).
    pub calendars: Mutex<crate::reader::invite::Calendars>,
    /// Each account's send-as aliases, primary excluded, once fetched (REQ-SRC-22).
    pub aliases: Mutex<BTreeMap<AccountId, Vec<String>>>,
    /// Each account's own labels by name, as last read from Gmail: neither Gmail's nor
    /// Fini's. The Label list offers these.
    pub labels: Mutex<BTreeMap<AccountId, BTreeSet<String>>>,
    /// Every fetched message source, fetched once (REQ-PRV-40).
    pub raw: Arc<SharedRaw>,
    /// Settings › Accounts' order (account position, REQ-PRV-26) and each
    /// account's colour (1–8), set by `apply_settings`; the mirror lists
    /// accounts in this order everywhere, not in id order.
    pub account_order: Mutex<Vec<(AccountId, u8)>>,
    /// Sources `Cmd::FetchBodies` brought in, for the UI to reload readers showing them.
    pub bodies_arrived: Mutex<Vec<(AccountId, MessageId)>>,
    /// Sources `Cmd::FetchBodies` could not bring in, for the UI to say so.
    pub bodies_failed: Mutex<Vec<(AccountId, MessageId, crate::reader::fetch::Why)>>,
    /// Each message's paperclip and invite facts, from its source (REQ-ATT-40);
    /// the mirror copies them into the list.
    pub parts: Mutex<Parts>,
}

/// Each message's [`Summary`](crate::attachments::meta::Summary), and a revision
/// that changes when one does.
#[derive(Default)]
pub struct Parts {
    of: BTreeMap<MessageId, crate::attachments::meta::Summary>,
    rev: fini_core::rev::Rev,
}

impl Parts {
    pub fn insert(&mut self, id: MessageId, s: crate::attachments::meta::Summary) {
        if self.of.insert(id, s) != Some(s) {
            self.rev.bump();
        }
    }

    pub fn all(&self) -> &BTreeMap<MessageId, crate::attachments::meta::Summary> {
        &self.of
    }

    pub fn rev(&self) -> u64 {
        self.rev.id()
    }
}

impl Hub {
    pub fn new(triage: Triage) -> Arc<Hub> {
        Arc::new(Hub {
            triage: Mutex::new(triage),
            saved: Mutex::default(),
            waiting: Default::default(),
            taking: Mutex::default(),
            looks: Mutex::default(),
            dns: Mutex::default(),
            badge: Mutex::new(None),
            status: Mutex::default(),
            local_auth: Mutex::default(),
            sync_hook: Mutex::default(),
            cmds: Mutex::default(),
            opened: Default::default(),
            reauth_log: Mutex::default(),
            open_requests: Mutex::default(),
            invites_arrived: Mutex::default(),
            wants_invites: Default::default(),
            calendar_clicks: Mutex::default(),
            badged_invites: Mutex::default(),
            notified: Default::default(),
            adds: Mutex::default(),
            removes: Mutex::default(),
            mirrored: Default::default(),
            removed: Mutex::default(),
            late: Mutex::default(),
            wiped: Mutex::default(),
            addresses: Mutex::default(),
            generation: AtomicU64::new(1),
            providers: Mutex::default(),
            calendars: Mutex::default(),
            aliases: Mutex::default(),
            labels: Mutex::default(),
            raw: Arc::new(SharedRaw::default()),
            account_order: Mutex::default(),
            bodies_arrived: Mutex::default(),
            bodies_failed: Mutex::default(),
            parts: Mutex::default(),
        })
    }

    /// Say that the model changed. Returns the generation before it.
    pub fn bump(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst)
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn request(&self, c: Cmd) {
        let opened = matches!(c, Cmd::FetchBodies(_));
        self.cmds.lock().unwrap().push(c);
        if opened {
            self.opened.notify_one();
        }
    }

    /// Wait for messages the reader opened, and take them: what `runtime::start` fetches
    /// beside the sync loop.
    pub async fn next_opened(&self) -> Vec<(AccountId, MessageId)> {
        loop {
            self.opened.notified().await;
            let mut cmds = self.cmds.lock().unwrap();
            let (opened, rest): (Vec<Cmd>, Vec<Cmd>) = std::mem::take(&mut *cmds).into_iter().partition(|c| matches!(c, Cmd::FetchBodies(_)));
            *cmds = rest;
            let list: Vec<_> = opened.into_iter().flat_map(|c| if let Cmd::FetchBodies(l) = c { l } else { vec![] }).collect();
            if !list.is_empty() {
                return list;
            }
        }
    }

    /// Hand a connected account to the sync side (the next `tick` adds it).
    pub fn connect(&self, a: NewAccount) {
        self.raw.open(&a.info.account.id);
        self.addresses.lock().unwrap().insert(a.info.account.id.clone(), a.info.account.email.clone());
        self.adds.lock().unwrap().push(a);
    }

    /// Ask the sync side to drop an account. Its triage state is not written
    /// from here on: the store is about to be wiped.
    pub fn disconnect(&self, id: AccountId) {
        self.raw.close(&id);
        self.saved.lock().unwrap().remove(&id);
        self.waiting.close(&id);
        self.adds.lock().unwrap().retain(|a| a.info.account.id != id);
        self.removes.lock().unwrap().push(id);
    }

    /// Wait until sync has let go of a disconnected account, at most `wait`.
    /// Whether it has.
    pub async fn let_go(&self, id: &AccountId, wait: std::time::Duration) -> bool {
        let end = std::time::Instant::now() + wait;
        while !self.removed.lock().unwrap().contains(id) {
            if std::time::Instant::now() >= end {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        true
    }

    /// Run `f` when sync lets go of the account; now, if it just has.
    pub fn when_let_go(&self, id: &AccountId, f: impl FnOnce() + Send + 'static) {
        let mut late = self.late.lock().unwrap();
        if !self.removed.lock().unwrap().contains(id) {
            late.insert(id.clone(), Box::new(f));
            return;
        }
        drop(late);
        f();
    }

    /// The accounts in Settings are these now.
    pub fn set_addresses(&self, s: &crate::settings::Settings) {
        *self.addresses.lock().unwrap() = s.accounts.iter().map(|a| (a.account_id(), a.address.clone())).collect();
    }

    /// The accounts in Settings, without `id`.
    pub fn others(&self, id: &AccountId) -> Vec<AccountId> {
        self.addresses.lock().unwrap().keys().filter(|a| *a != id).cloned().collect()
    }

    /// Whether an account in Settings other than `id` has this address.
    pub fn has_address(&self, address: &str, id: &AccountId) -> bool {
        self.addresses.lock().unwrap().iter().any(|(a, at)| a != id && at.eq_ignore_ascii_case(address))
    }

    /// Post a mail's notification, unless the person has dealt with the mail
    /// since it was asked for (D267).
    pub fn post_mail(&self, notifier: &mut dyn Notifier, n: &NotificationRequest) {
        let message = fini_triage::MessageKey { account: n.thread.account.clone(), message: n.message.clone() };
        let over = self.triage.lock().unwrap().inbox.message(&message).is_some_and(|m| n.standing.dealt_with(m));
        if over {
            return;
        }
        let mut shown = self.notified.lock().unwrap();
        notifier.post(n);
        shown.insert(n.thread.clone(), Shown::Message(n.message.clone(), n.standing));
    }

    /// Sync let go of the account.
    fn finish_late(&self, id: &AccountId) {
        let f = self.late.lock().unwrap().remove(id);
        if let Some(f) = f {
            f();
        }
    }

    /// Push the Dock badge for the current model (REQ-TRI-29).
    pub fn update_badge(&self) {
        let t = self.triage.lock().unwrap();
        let mut b = self.badge.lock().unwrap();
        if let Some(b) = b.as_mut() {
            let (classes, mut counts) = badge_inputs(&t);
            // Every choice of `general.badge` that shows anything counts Critical.
            counts.critical += badged_invites(&t, &self.badged_invites.lock().unwrap(), &classes);
            let _ = b.set_classes(&classes, counts);
        }
    }
}

/// The unread "Badge only" invites in the inbox that `classes` leaves out.
fn badged_invites(t: &Triage, invites: &BTreeSet<ThreadKey>, classes: &[BadgeClass]) -> u32 {
    let counted = |k: &ThreadKey| {
        t.inbox.thread_class(k).is_some_and(|c| {
            use fini_core::MailClass;
            classes.contains(&match c {
                MailClass::Critical => BadgeClass::Critical,
                MailClass::Important => BadgeClass::Important,
                MailClass::Notification => BadgeClass::Notification,
                MailClass::Marketing => BadgeClass::Marketing,
            })
        })
    };
    invites.iter().filter(|k| t.inbox.is_unread(k) && !t.inbox.inbox_messages(k).is_empty() && !counted(k)).count() as u32
}

/// The badge classes for `general.badge` and the counts to feed them: the Dock
/// tile shows their sum (REQ-TRI-29, REQ-TRI-40). It counts by the sidebar's
/// views, so mail waiting in the Screener is in it only if possibly critical.
pub fn badge_inputs(t: &Triage) -> (Vec<BadgeClass>, UnreadCounts) {
    let c = t.inbox.sidebar_counts(&AccountFilter::All);
    let classes = match t.settings.badge {
        BadgeSource::None => vec![],
        BadgeSource::CriticalOnly => vec![BadgeClass::Critical],
        BadgeSource::CriticalAndImportant => vec![BadgeClass::Critical, BadgeClass::Important],
        BadgeSource::AllInbox => vec![BadgeClass::Critical, BadgeClass::Important, BadgeClass::Notification, BadgeClass::Marketing],
    };
    let counts = UnreadCounts {
        critical: (c.critical + c.screener_possibly_critical) as u32,
        important: c.view(&View::Important) as u32,
        notification: c.view(&View::OtherNotifications) as u32,
        marketing: c.view(&View::OtherMarketing) as u32,
    };
    (classes, counts)
}

/// One local change sent to the outbox. It is kept while the outbox holds it
/// and for [`STALE_ECHO_SYNCS`] syncs after the
/// provider accepted it, laid over what sync reports, so a sync that still
/// carries the old labels (Gmail's history lagging a `batchModify`) cannot
/// undo it: a message opened and marked read must not turn unread again a
/// moment later. The cache cannot tell an echo from the change itself: it
/// took the change optimistically.
#[derive(Clone, Debug)]
struct Pending {
    /// The outbox entry it went in.
    seq: u64,
    message: MessageId,
    add: BTreeSet<Label>,
    remove: BTreeSet<Label>,
    /// Syncs since the provider accepted it.
    since_accepted: u8,
}

/// Syncs after the provider accepted a change during which a report of the
/// old labels is taken for an echo; after them the provider's state wins
/// again (a change made elsewhere, such as marked unread on the phone).
pub const STALE_ECHO_SYNCS: u8 = 3;

/// One account: its sync engine and what the integration remembers about it.
pub struct Linked {
    pub sync: AccountSync,
    provider: Arc<dyn Provider>,
    store: Arc<dyn SyncStore>,
    /// Provider labels last mirrored into triage, per provider message id.
    seen: HashMap<String, BTreeSet<Label>>,
    pending: Vec<Pending>,
    /// The outbox entries the user was told are refused, should taking them out fail:
    /// each is said once in one run of Fini.
    told: HashSet<u64>,
    connected: bool,
    /// The model has all mail the store has.
    all_loaded: bool,
    own: Vec<String>,
    /// New and just fetched mail whose source is still to come: it is not in the inbox
    /// yet, because it would be classified for good without it (REQ-PRV-41).
    held_new: HashSet<String>,
    held_arrived: HashSet<String>,
    owed_records: Vec<OwedRecords>,
    /// Messages whose late source is worked in: their marks go once the classes are out
    /// of triage's queue (REQ-PRV-42).
    late_written: Vec<String>,
    /// Mail a command took in ahead of sync: having it is not having loaded.
    taken_in: HashSet<String>,
    /// Who waits for the end of the poll they asked for.
    looks: Vec<tokio::sync::oneshot::Sender<()>>,
    /// `sync` is at work. A panic then leaves triage as it was.
    syncing: bool,
    /// The user asked to sign in again, or for the addresses it sends from, or opened
    /// the Label list.
    sign_in: bool,
    send_as: bool,
    labels: bool,
    /// A turn of it panicked, and it has not worked for a while since.
    failure: Option<Failure>,
    /// Its last turn that asked the provider took too long: nobody waits for the next.
    slow: bool,
}

/// Every account's turn posts through it.
type SharedNotifier = Arc<Mutex<Box<dyn Notifier>>>;

impl Linked {
    fn names(&self) -> fini_sync::store::Read<HashMap<String, String>> {
        self.store.label_names(&self.sync.account)
    }

    fn refresh_seen(&mut self, ids: &[String]) {
        // What can't be read now is compared at the next load.
        let Ok(names) = self.names() else { return };
        for id in ids {
            if let Ok(Some(m)) = self.store.message(&self.sync.account, id) {
                let labels = self.overlaid(id, labels_of(&m, &names));
                self.seen.insert(id.clone(), labels);
            }
        }
    }

    /// Provider labels with this message's pending local changes applied over
    /// them, in the order they were made.
    fn overlaid(&self, id: &str, labels: BTreeSet<Label>) -> BTreeSet<Label> {
        overlay(labels, self.pending.iter().filter(|p| p.message.as_str() == id))
    }

    /// Hand one change of many messages to the outbox. An error: the outbox does not
    /// have it.
    fn queue_change(&mut self, ids: &[MessageId], add: &BTreeSet<Label>, remove: &BTreeSet<Label>) -> Result<(), String> {
        self.queue_with(ids, add, remove, |sync, op| sync.apply_local(vec![op]).remove(0))
    }

    /// [`Linked::queue_change`] for a batch of triage's queue: the store has its
    /// number from the moment the outbox has it, so no start hands it over again
    /// (D242). An error: the outbox does not have it.
    fn queue_batch(&mut self, b: &Batch) -> Result<(), String> {
        let number = serde_json::to_vec(&b.number).expect("serialisable");
        self.queue_with(&b.ids, &b.add, &b.remove, |sync, op| sync.apply_local_with(op, super::waiting::TAKEN_KEY, &number))?;
        if b.pressed {
            self.sync.send_soon();
        }
        Ok(())
    }

    fn queue_with(&mut self, ids: &[MessageId], add: &BTreeSet<Label>, remove: &BTreeSet<Label>, queue: impl FnOnce(&mut AccountSync, LabelOp) -> Result<u64, String>) -> Result<(), String> {
        let probe = LabelDelta { message: ids[0].clone(), add: add.clone(), remove: remove.clone() };
        let mut op = self.sync.op_for_delta(&probe);
        op.message_ids = ids.iter().map(|m| m.0.clone()).collect();
        let seq = queue(&mut self.sync, op)?;
        // One line per change handed to the provider; "sync: change accepted"
        // follows when Gmail takes it, "sync: change refused" when it does not.
        tracing::info!(
            account = %self.sync.account.as_str(),
            messages = ids.len(),
            add = ?add.iter().map(Label::name).collect::<Vec<_>>(),
            remove = ?remove.iter().map(Label::name).collect::<Vec<_>>(),
            "triage: change queued"
        );
        for m in ids {
            self.pending.push(Pending { seq, message: m.clone(), add: add.clone(), remove: remove.clone(), since_accepted: 0 });
        }
        Ok(())
    }

    /// Once the outbox is empty every pending change has been accepted: each
    /// one ages a sync, and one older than [`STALE_ECHO_SYNCS`] is dropped.
    fn age_pending(&mut self) {
        for p in &mut self.pending {
            p.since_accepted = p.since_accepted.saturating_add(1);
        }
        self.pending.retain(|p| p.since_accepted <= STALE_ECHO_SYNCS);
    }
}

fn overlay<'a>(mut labels: BTreeSet<Label>, pending: impl IntoIterator<Item = &'a Pending>) -> BTreeSet<Label> {
    for p in pending {
        labels.retain(|l| !p.remove.contains(l));
        labels.extend(p.add.iter().cloned());
    }
    labels
}

/// A label Fini decides, which a Local-only account never gets. The state
/// message's own label is no decision about a message.
fn is_decision(l: &Label) -> bool {
    *l != Label::State && fini_core::label::is_fini_name(&l.name())
}

/// Saved labels handed over per step: what the user does meanwhile goes between.
pub const HAND_OVER_CHUNK: usize = 500;

/// Messages added to the inbox per step of a load: the window draws after each.
pub const LOAD_CHUNK: usize = 50;
/// Message sources fetched at once while loading. Gmail allows ~50 `messages.get`
/// a second per user; 8 in flight stays well inside that.
pub const RAW_FETCH_CONCURRENCY: usize = 8;

/// fini-triage's queue drains into this: every batch becomes one label
/// operation in fini-sync's durable outbox (REQ-PLT-16), applied to the
/// local cache at once. The provider's answer comes back later through
/// `AccountSync::rejections`; a refusal reverts the change (REQ-TRI-24).
pub struct OutboxSink<'a> {
    pub accounts: &'a mut BTreeMap<AccountId, Linked>,
    /// The accounts that panicked taking a change, and where.
    pub stopped: &'a mut BTreeMap<AccountId, String>,
    /// The changes the last quit kept were read for these; the others wait,
    /// so that no change overtakes an older one.
    pub waiting: &'a super::waiting::Waiting,
    /// These are at their turn, and take changes when they are back.
    away: &'a BTreeMap<AccountId, bool>,
}

impl LabelSink for OutboxSink<'_> {
    fn batch_modify(&mut self, account: &AccountId, ids: &[MessageId], add: &BTreeSet<Label>, remove: &BTreeSet<Label>) -> Result<(), QueueError> {
        self.hand(account, ids, |l| l.queue_change(ids, add, remove))
    }

    fn take(&mut self, b: &Batch) -> Result<(), QueueError> {
        if self.accounts.contains_key(&b.account) && !self.waiting.is_open(&b.account) {
            return Err(QueueError::RateLimited { retry_after_ms: 0 });
        }
        self.hand(&b.account, &b.ids, |l| l.queue_batch(b))
    }
}

impl OutboxSink<'_> {
    fn hand(&mut self, account: &AccountId, ids: &[MessageId], queue: impl FnOnce(&mut Linked) -> Result<(), String>) -> Result<(), QueueError> {
        if self.away.contains_key(account) {
            return Err(QueueError::NotNow);
        }
        let Some(l) = self.accounts.get_mut(account) else {
            return Err(QueueError::Rejected { status: 404, message: format!("no account {account:?}") });
        };
        if ids.is_empty() {
            return Ok(());
        }
        // Caught here, so that triage's queue stays whole: it keeps the change and
        // hands it over again later. Handing one over twice changes nothing.
        let handed = caught_now(|| {
            queue(l)?;
            // Mail that has not loaded yet must still look new to the load.
            let ids: Vec<String> = ids.iter().map(|m| m.0.clone()).filter(|m| l.seen.contains_key(m)).collect();
            l.refresh_seen(&ids);
            Ok(())
        });
        match handed {
            Ok(Ok(())) => Ok(()),
            Ok(Err(why)) => {
                tracing::error!(account = %account.as_str(), %why, "triage: the outbox did not take a change; Fini will try again");
                Err(QueueError::Transient(why))
            }
            Err(place) => {
                self.stopped.insert(account.clone(), place);
                Err(QueueError::Transient("Fini stopped".into()))
            }
        }
    }
}

/// Map a sync state to the inbox's health line (REQ-TRI-30, REQ-USR-14).
pub fn health_of(s: &SyncState) -> AccountHealth {
    match s {
        SyncState::NeedsReauth { .. } => AccountHealth::AuthNeeded,
        SyncState::BlockedByAdmin { .. } => AccountHealth::Error("blocked by admin".into()),
        SyncState::ClientInvalid { .. } => AccountHealth::Error("OAuth client invalid".into()),
        SyncState::Error { reason } => AccountHealth::Error(reason.clone()),
        SyncState::Stopped { address } => AccountHealth::Error(stopped_text(address)),
        _ => AccountHealth::Healthy,
    }
}

/// One message sync has just fetched for the first time.
#[derive(Clone)]
pub struct SyncedMessage {
    pub account: AccountId,
    pub provider: Arc<dyn Provider>,
    /// The provider's message id.
    pub message: String,
    /// The raw RFC 5322 bytes, when the fetch succeeded.
    pub raw: Option<Vec<u8>>,
    pub now_ms: i64,
}

/// See [`Hub::sync_hook`]. `false`: the provider could not be asked now; ask again later.
pub type SyncHook = Arc<dyn Fn(SyncedMessage) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> + Send + Sync>;

/// How often a refused source is asked for before the reader says that it did not come,
/// and how long that may take. The provider's own pacing sits the waits out.
pub(super) const OPENED_TRIES: u32 = 5;
pub(super) const OPENED_PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

/// Fetch the sources the reader asked for, each once, ahead of any sync work
/// (REQ-PRV-40). It needs nothing of [`Integration`], so a message opened from the list
/// shows its body while a sync runs (`runtime::start`).
pub async fn fetch_opened(hub: &Hub, list: Vec<(AccountId, MessageId)>) {
    let mut seen = HashSet::new();
    let list = list.into_iter().filter(|k| seen.insert(k.clone()));
    futures::future::join_all(list.map(|(account, id)| async move {
        match fetch_one(hub, &account, &id).await {
            Ok(()) => hub.bodies_arrived.lock().unwrap().push((account, id)),
            Err(why) => hub.bodies_failed.lock().unwrap().push((account, id, why)),
        }
    }))
    .await;
}

pub(super) async fn fetch_one(hub: &Hub, account: &AccountId, id: &MessageId) -> Result<(), crate::reader::fetch::Why> {
    use crate::reader::fetch::Why;
    let provider = hub.providers.lock().unwrap().get(account).cloned().ok_or(Why::Other)?;
    let pid = fini_provider::AccountId::new(account.as_str());
    if hub.raw.contains(&pid, id.as_str()) {
        return Ok(());
    }
    let fetch = async {
        let mut tries = 1;
        loop {
            match provider.get_raw(id.as_str()).await {
                Err(ProviderError::RateLimited { .. }) if tries < OPENED_TRIES => tries += 1,
                got => return got,
            }
        }
    };
    let raw = match tokio::time::timeout(OPENED_PATIENCE, fetch).await {
        Ok(Ok(raw)) => raw,
        Ok(Err(e)) => {
            tracing::warn!(account = %account.as_str(), error = ?e, "reader: source fetch failed");
            return Err((&e).into());
        }
        Err(_) => {
            tracing::warn!(account = %account.as_str(), "reader: source fetch took too long");
            return Err(Why::Connection);
        }
    };
    // The source is kept whatever its files' facts come to: the reader waits for it.
    match caught_now(|| crate::attachments::meta::summary(&raw)) {
        Ok(facts) => drop(hub.parts.lock().unwrap().insert(id.clone(), facts)),
        Err(place) => tracing::warn!(account = %account.as_str(), place, "reader: a message's files can't be read"),
    }
    hub.raw.put(&pid, id.as_str(), &raw);
    Ok(())
}

/// Attachment records the provider was too busy, or not reachable, to give.
struct OwedRecords {
    message: SyncedMessage,
    due_ms: i64,
    tries: u32,
}

/// The records are asked for again after 1 s, 2 s, 4 s and so on, this many times.
const RECORD_TRIES: u32 = 10;

/// How long a pass waits for one account's turn before the other accounts go on
/// without it (D245).
pub const PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);

pub struct Integration {
    pub hub: Arc<Hub>,
    /// The accounts that are not at their turn. A turn has its account to itself, so
    /// two turns of one account never overlap (D245).
    pub accounts: BTreeMap<AccountId, Linked>,
    /// The accounts at their turn, and whether they are to ask for new mail once back.
    away: BTreeMap<AccountId, bool>,
    /// The turns, and sources being fetched. All stop when this is dropped.
    turns: JoinSet<Option<Box<Linked>>>,
    patience: std::time::Duration,
    dns: SharedTxtSource,
    notifier: SharedNotifier,
    /// The poll interval every account syncs at (REQ-SET-21); `None` keeps
    /// fini-sync's default.
    poll_ms: Option<u64>,
    /// Accounts that panicked outside their own part of the pass, and where:
    /// each is put right when its part comes.
    stopped: BTreeMap<AccountId, String>,
}

/// An account whose part of a pass panicked.
struct Failure {
    in_a_row: u32,
    /// It is left alone until then.
    until_ms: i64,
}

/// An account that has worked for this long after its last panic starts from
/// the shortest wait again.
const WORKS_AGAIN_MS: i64 = 5 * 60_000;

/// The wait after `n` panics in a row: 1 s, 2 s, 4 s and so on, 5 minutes at most.
pub fn wait_ms(n: u32) -> i64 {
    fini_triage::queue::backoff_ms(n)
}

impl Integration {
    pub fn new(triage: Triage) -> Self {
        Integration { hub: Hub::new(triage), accounts: BTreeMap::new(), away: BTreeMap::new(), turns: JoinSet::new(), patience: PATIENCE, dns: Arc::new(NoDns), notifier: Arc::new(Mutex::new(Box::new(RecordingNotifier::default()))), poll_ms: Some(fini_sync::DEFAULT_POLL_MS), stopped: BTreeMap::new() }
    }

    /// The TXT source sync verifies DKIM/DMARC with, at sync time
    /// (REQ-SEC-14); production passes `fini_sync::SystemTxtSource`.
    pub fn with_dns(mut self, dns: Box<dyn TxtSource + Send + Sync>) -> Self {
        self.dns = Arc::from(dns);
        *self.hub.dns.lock().unwrap() = Some(self.dns.clone());
        self
    }

    /// The poll interval now in force (REQ-SET-21).
    pub fn poll_interval_ms(&self) -> Option<u64> {
        self.poll_ms
    }

    /// Set every account's poll interval, and the one new accounts get.
    /// `None` (Manually) stops scheduled polls: only Refresh syncs.
    pub fn set_poll_interval_ms(&mut self, ms: Option<u64>) {
        self.poll_ms = ms;
        for l in self.accounts.values_mut() {
            l.sync.set_poll_interval_ms(ms.unwrap_or(fini_sync::NEVER_MS));
        }
    }

    pub fn with_notifier(mut self, n: Box<dyn Notifier>) -> Self {
        self.notifier = Arc::new(Mutex::new(n));
        self
    }

    /// Another [`PATIENCE`].
    pub fn with_patience(mut self, patience: std::time::Duration) -> Self {
        self.patience = patience;
        self
    }

    /// Add an account. Its sync verifies DKIM/DMARC at sync time with the
    /// integration's TXT source (REQ-SEC-14) and reports refused label
    /// changes through `rejections` (REQ-TRI-24).
    pub fn add_account(&mut self, info: AccountInfo, provider: Arc<dyn Provider>, store: Arc<dyn SyncStore>, auth: Arc<dyn AccountAuth>, clock: Arc<dyn Clock>) {
        let id = info.account.id.clone();
        let own = vec![info.account.email.clone()];
        let mut sync = AccountSync::new(id.clone(), info.account.display_name.clone(), provider.clone(), store.clone(), auth, clock)
            .with_local_auth(self.dns.clone())
            .with_raw_cache(self.hub.raw.clone())
            .with_address(info.account.email.clone());
        sync.set_poll_interval_ms(self.poll_ms.unwrap_or(fini_sync::NEVER_MS));
        self.hub.status.lock().unwrap().insert(id.clone(), sync.status().clone());
        self.hub.removed.lock().unwrap().remove(&id);
        // Connecting an account again: what is not written yet goes first.
        self.hub.save_triage();
        self.hub.triage.lock().unwrap().add_account(info);
        self.hub.restore_triage(&id, store.clone());
        self.hub.providers.lock().unwrap().insert(id.clone(), provider.clone());
        self.hub.aliases.lock().unwrap().remove(&id);
        self.stopped.remove(&id);
        // What still waits from before the last quit.
        let mut pending = vec![];
        let (names, waiting) = match (store.label_names(&id), sync.waiting()) {
            (Ok(n), Ok(w)) => (n, w),
            // It still waits in the outbox, and the rows have its labels.
            _ => Default::default(),
        };
        publish_labels(&self.hub, &id, &names);
        for e in waiting {
            let (add, remove) = labels_in(&e.queued.op, &names);
            pending.extend(e.queued.op.message_ids.into_iter().map(|m| Pending { seq: e.seq, message: MessageId::new(m), add: add.clone(), remove: remove.clone(), since_accepted: 0 }));
        }
        let told = self.accounts.remove(&id).map(|l| l.told).unwrap_or_default();
        self.accounts.insert(id, Linked { sync, provider, store, seen: HashMap::new(), pending, told, connected: false, all_loaded: false, own, held_new: HashSet::new(), held_arrived: HashSet::new(), owed_records: vec![], late_written: vec![], taken_in: HashSet::new(), looks: vec![], syncing: false, sign_in: false, send_as: false, labels: false, failure: None, slow: false });
        self.hub.bump();
    }

    /// Remove an account: its sync engine, status and mail leave the model.
    pub fn remove_account(&mut self, id: &AccountId) {
        self.accounts.remove(id);
        self.stopped.remove(id);
        self.hub.saved.lock().unwrap().remove(id);
        self.hub.waiting.close(id);
        self.hub.providers.lock().unwrap().remove(id);
        self.hub.labels.lock().unwrap().remove(id);
        self.hub.removed.lock().unwrap().insert(id.clone());
        self.hub.status.lock().unwrap().remove(id);
        self.hub.triage.lock().unwrap().remove_account(id);
        {
            let (mut notifier, mut shown) = (self.notifier.lock().unwrap(), self.hub.notified.lock().unwrap());
            shown.extract_if(|k, _| k.account == *id).for_each(|(k, _)| notifier.withdraw(&k));
        }
        self.hub.taking.lock().unwrap().retain(|(a, _), _| a != id);
        self.hub.finish_late(id);
        self.hub.bump();
    }

    /// Full Resync: the cursor and any half-done full sync are dropped, so the
    /// next pass lists the mailbox from the start; cached rows are refreshed
    /// in place as they come back.
    pub fn full_resync(&mut self, id: &AccountId) {
        let Some(l) = self.accounts.get_mut(id) else { return };
        l.store.set_cursor(id, None);
        l.store.set_full_sync(id, None);
        l.sync.poll_now();
        self.hub.bump();
    }

    /// Take the accounts the UI connected or removed since the last pass. One at its
    /// turn waits until it is back: until then its store is in use.
    pub fn take_account_changes(&mut self) {
        let removes: Vec<_> = self.hub.removes.lock().unwrap().extract_if(.., |id| !self.away.contains_key(id)).collect();
        for id in &removes {
            self.remove_account(id);
        }
        // Removing an account takes back what was to be added, so this was connected
        // after it was removed. The next pass adds it: whoever waits for the removal
        // sees it first.
        let adds: Vec<_> = {
            let waits = self.hub.removes.lock().unwrap();
            let later = |id: &AccountId| self.away.contains_key(id) || removes.contains(id) || waits.contains(id);
            self.hub.adds.lock().unwrap().extract_if(.., |a| !later(&a.info.account.id)).collect()
        };
        for a in adds {
            self.add_account(a.info, a.provider, a.store, a.auth, a.clock);
        }
    }

    /// One pass: take connected and removed accounts, run UI requests, drain triage's queue into the outboxes,
    /// and give every account its turn, one after another ([`Linked::turn`]). A turn that
    /// takes longer than [`PATIENCE`] goes on by itself, and the pass goes on without
    /// it: the account's changes and requests wait until it is back (D245).
    pub async fn tick(&mut self, now_ms: i64) {
        self.take_back();
        self.take_account_changes();
        let cmds: Vec<Cmd> = self.hub.cmds.lock().unwrap().extract_if(.., |c| !c.account().is_some_and(|a| self.away.contains_key(a))).collect();
        for c in cmds {
            // What the user asks for does not sit out the wait after a panic.
            match &c {
                Cmd::PollNow => self.accounts.values_mut().for_each(Linked::wait_no_more),
                Cmd::PollAccount(a) | Cmd::Reauth(a) | Cmd::FullResync(a) => {
                    if let Some(l) = self.accounts.get_mut(a) {
                        l.wait_no_more();
                    }
                }
                _ => {}
            }
            let of = c.account().cloned();
            if let Err(place) = caught(self.run(c)).await {
                match of {
                    Some(a) => drop(self.stopped.insert(a, place)),
                    None => tracing::error!(%place, "sync: a request stopped with a panic"),
                }
            }
        }
        self.flush(now_ms);
        let ids: Vec<AccountId> = self.accounts.keys().cloned().collect();
        for id in ids {
            let stopped = match self.stopped.remove(&id) {
                Some(place) => Some(place),
                None if self.accounts[&id].failure.as_ref().is_some_and(|f| now_ms < f.until_ms) => continue,
                None => match caught_now(|| self.before_turn(&id, now_ms)) {
                    Ok(true) => None,
                    Ok(false) => continue,
                    Err(place) => Some(place),
                },
            };
            self.give_turn(&id, stopped, now_ms).await;
        }
        self.take_back();
        self.withdraw_dealt_with();
        if let Err(place) = caught_now(|| self.hub.update_badge()) {
            tracing::error!(%place, "badge: stopped with a panic");
        }
    }

    /// Take away the notifications whose message was read, marked Done, moved out of
    /// the inbox or deleted by now, in Fini or elsewhere (decisions.md D249, D267).
    /// Mail that is not loaded, or that the store can't give, says nothing.
    fn withdraw_dealt_with(&mut self) {
        let shown = self.hub.notified.lock().unwrap().clone();
        if shown.is_empty() {
            return;
        }
        let gone: Vec<(ThreadKey, Shown)> = {
            let t = self.hub.triage.lock().unwrap();
            let message = |k: &ThreadKey, m: &MessageId| t.inbox.message(&fini_triage::MessageKey { account: k.account.clone(), message: m.clone() });
            let over = |k: &ThreadKey, s: &Shown| match s {
                Shown::Message(m, then) => message(k, m).is_some_and(|m| then.dealt_with(m)),
                // All of the conversation has to be here to say that none of it waits.
                Shown::Thread => {
                    let mail = if self.accounts.get(&k.account).is_some_and(|l| l.all_loaded) { t.inbox.thread_messages(k) } else { vec![] };
                    let waits = Standing { unread: true, in_inbox: true, done: false };
                    !mail.is_empty() && mail.iter().all(|m| waits.dealt_with(m))
                }
            };
            shown.into_iter().filter(|(k, s)| over(k, s)).collect()
        };
        for (k, m) in gone {
            let (mut notifier, mut shown) = (self.notifier.lock().unwrap(), self.hub.notified.lock().unwrap());
            // Not one that a turn posted meanwhile for a newer message.
            if shown.get(&k) == Some(&m) {
                shown.remove(&k);
                notifier.withdraw(&k);
            }
        }
    }

    /// Start the account's turn, and wait for its end; for one whose last turn took too
    /// long, not even that, so that several slow accounts do not add up.
    async fn give_turn(&mut self, id: &AccountId, stopped: Option<String>, now_ms: i64) {
        let Some(mut l) = self.accounts.remove(id).map(Box::new) else { return };
        self.away.insert(id.clone(), false);
        let wait = if l.slow { std::time::Duration::ZERO } else { self.patience };
        let (hub, notifier, patience) = (self.hub.clone(), self.notifier.clone(), self.patience);
        let turn = self.turns.spawn(async move {
            // The account comes back whatever happens in here.
            if let Err(place) = caught(l.turn(&hub, &notifier, stopped, patience, now_ms)).await {
                tracing::error!(account = %l.sync.account.as_str(), %place, "sync: a turn stopped with a panic");
            }
            Some(l)
        });
        self.wait_for(turn.id(), wait).await;
        if self.away.contains_key(id) && !wait.is_zero() {
            tracing::info!(account = %id.as_str(), "sync: the account takes long; the others go on");
        }
    }

    /// Wait for one of `turns`, and take back what else ends meanwhile.
    async fn wait_for(&mut self, turn: tokio::task::Id, wait: std::time::Duration) {
        let end = tokio::time::Instant::now() + wait;
        while let Ok(Some(ended)) = tokio::time::timeout_at(end, self.turns.join_next_with_id()).await {
            let this = ended.as_ref().map_or_else(|e| e.id(), |(id, _)| *id) == turn;
            self.back(ended.map(|(_, l)| l));
            if this {
                return;
            }
        }
    }

    /// The accounts whose turn has ended by now.
    fn take_back(&mut self) {
        while let Some(ended) = self.turns.try_join_next() {
            self.back(ended);
        }
    }

    fn back(&mut self, ended: Result<Option<Box<Linked>>, tokio::task::JoinError>) {
        let mut l = match ended {
            Ok(Some(l)) => l,
            Ok(None) => return,
            Err(e) => return tracing::error!(panicked = e.is_panic(), "sync: a turn was lost"),
        };
        let id = l.sync.account.clone();
        l.sync.set_poll_interval_ms(self.poll_ms.unwrap_or(fini_sync::NEVER_MS));
        if self.away.remove(&id) == Some(true) {
            l.sync.poll_now();
            l.wait_no_more();
        }
        self.accounts.insert(id, *l);
    }

    async fn run(&mut self, c: Cmd) {
        match c {
            Cmd::Reauth(a) => {
                if let Some(l) = self.accounts.get_mut(&a) {
                    l.sign_in = true;
                }
            }
            Cmd::PollNow => {
                self.accounts.values_mut().for_each(|l| l.sync.poll_now());
                self.away.values_mut().for_each(|poll| *poll = true);
            }
            Cmd::PollAccount(a) => {
                let mut looks = self.hub.looks.lock().unwrap();
                let mine = looks.extract_if(.., |(of, _)| *of == a).map(|(_, tell)| tell).collect::<Vec<_>>();
                if let Some(l) = self.accounts.get_mut(&a) {
                    l.sync.poll_now();
                    l.looks.extend(mine);
                }
            }
            Cmd::PollInterval(ms) => self.set_poll_interval_ms(ms),
            Cmd::FullResync(a) => self.full_resync(&a),
            Cmd::RefreshSendAs(a) => {
                if let Some(l) = self.accounts.get_mut(&a) {
                    l.send_as = true;
                }
            }
            Cmd::RefreshLabels(a) => {
                if let Some(l) = self.accounts.get_mut(&a) {
                    l.labels = true;
                }
            }
            Cmd::FetchBodies(list) => {
                let hub = self.hub.clone();
                let fetch = self.turns.spawn(async move {
                    fetch_opened(&hub, list).await;
                    None
                });
                self.wait_for(fetch.id(), self.patience).await;
            }
        }
    }

    /// What an account's turn needs of the other accounts' side, and what never asks
    /// the network. `false`: it has no turn now.
    fn before_turn(&mut self, id: &AccountId, now_ms: i64) -> bool {
        self.hand_over(id, now_ms);
        let ready = self.keep_local(id);
        if let Some(l) = self.accounts.get_mut(id).filter(|_| !ready) {
            l.sign_in = false;
        }
        ready
    }

    /// A whole pass panicked at `place`, outside any one account's part: every
    /// account is put right in the next.
    pub fn pass_stopped(&mut self, place: &str) {
        self.stopped.extend(self.accounts.keys().chain(self.away.keys()).map(|id| (id.clone(), place.to_string())));
    }

    /// See [`fetch_opened`].
    pub async fn fetch_bodies(&mut self, list: Vec<(AccountId, MessageId)>) {
        fetch_opened(&self.hub, list).await;
    }

    /// Drain triage's provider queue into sync's outboxes.
    pub fn flush(&mut self, now_ms: i64) {
        let mut t = self.hub.triage.lock().unwrap();
        let mut sink = OutboxSink { accounts: &mut self.accounts, stopped: &mut self.stopped, waiting: &self.hub.waiting, away: &self.away };
        let r = t.sync_queue(now_ms, &mut sink, usize::MAX);
        drop(t);
        if !r.rejections.is_empty() {
            self.hub.bump();
        }
        self.hub.keep_waiting();
    }

    /// An account that was Local only gets the `Fini/*` labels saved on this Mac,
    /// once (D207): each goes into the outbox, and only then is the saved copy
    /// dropped, so a quit half way loses nothing. The triage lock is never held
    /// while the store is written.
    fn hand_over(&mut self, id: &AccountId, now_ms: i64) {
        let owed = self.hub.triage.lock().unwrap().owed(id);
        let Some(l) = self.accounts.get(id).filter(|_| !owed.is_empty()) else { return };
        let saved: HashSet<String> = match l.store.saved_states(id, super::saved::LABELS_PREFIX) {
            Ok(rows) => rows.into_iter().map(|(k, _)| k[super::saved::LABELS_PREFIX.len()..].to_string()).collect(),
            Err(why) => return tracing::warn!(account = %id.as_str(), %why, "triage state: saved labels not handed over yet"),
        };
        let (names, listed) = match (l.names(), l.store.messages(id)) {
            (Ok(n), Ok(m)) => (n, m),
            (Err(why), _) | (_, Err(why)) => return tracing::debug!(account = %id.as_str(), %why, "triage state: saved labels not handed over yet"),
        };
        let decisions = |m: &MessageMeta| labels_of(m, &names).into_iter().filter(is_decision).collect::<BTreeSet<_>>();
        let there: HashMap<String, BTreeSet<Label>> = listed.messages.iter().map(|m| (m.provider_message_id.clone(), decisions(m))).collect();
        // Of a message that can't be read the labels go without a look at what is there:
        // all it has here, and none of the others.
        let every: BTreeSet<Label> = names.values().map(|n| Label::parse(n)).filter(is_decision).collect();
        let unread = |m: &MessageId| listed.incomplete && !there.contains_key(m.as_str()) && l.store.held(id, m.as_str()) != Ok(false);
        // By change, so that messages with the same one follow each other: the
        // provider takes up to 1,000 of them in one request.
        let (mut todo, mut same) = (BTreeMap::<_, Vec<MessageId>>::new(), vec![]);
        for part in owed.chunks(HAND_OVER_CHUNK) {
            let here = self.hub.triage.lock().unwrap().fini_labels_now(id, part);
            for (m, here) in part.iter().zip(here) {
                let there = match unread(m) {
                    true if here.is_empty() => continue,
                    true => every.clone(),
                    false => there.get(m.as_str()).cloned().unwrap_or_default(),
                };
                if saved.contains(m.as_str()) || !there.iter().eq(here.iter().filter(|l| is_decision(l))) {
                    todo.entry((here, there)).or_default().push(m.clone());
                } else {
                    same.push(m.clone());
                }
            }
        }
        let todo: Vec<MessageId> = todo.into_values().flatten().collect();
        self.hub.triage.lock().unwrap().handed_over(id, &same, false);
        for part in todo.chunks(HAND_OVER_CHUNK) {
            self.flush(now_ms);
            let here = self.hub.triage.lock().unwrap().fini_labels_now(id, part);
            let l = self.accounts.get_mut(id).unwrap();
            let mut unread = BTreeSet::new();
            let mut groups: BTreeMap<(BTreeSet<Label>, BTreeSet<Label>), Vec<MessageId>> = BTreeMap::new();
            for (m, here) in part.iter().zip(here) {
                // Mail that is gone has nothing to hand over.
                let (there, known) = match l.store.message(id, m.as_str()) {
                    Ok(Some(m)) => (decisions(&m), true),
                    Ok(None) if l.store.held(id, m.as_str()) == Ok(false) => continue,
                    // It does not say what it has here: it still owes its labels.
                    _ if here.is_empty() => {
                        unread.insert(m.clone());
                        continue;
                    }
                    _ => (every.clone(), false),
                };
                let add: BTreeSet<Label> = here.iter().filter(|l| is_decision(l) && !(known && there.contains(l))).cloned().collect();
                let remove: BTreeSet<Label> = there.difference(&here).cloned().collect();
                if !add.is_empty() || !remove.is_empty() {
                    groups.entry((add, remove)).or_default().push(m.clone());
                }
            }
            for ((add, remove), ids) in groups {
                // They stay here until the outbox has them.
                if let Err(why) = l.queue_change(&ids, &add, &remove) {
                    tracing::warn!(account = %id.as_str(), %why, "triage state: saved labels not handed over yet");
                    unread.extend(ids);
                    continue;
                }
                l.refresh_seen(&ids.into_iter().map(|m| m.0).collect::<Vec<_>>());
            }
            let done: Vec<MessageId> = part.iter().filter(|m| !unread.contains(*m)).cloned().collect();
            self.hub.triage.lock().unwrap().handed_over(id, &done, true);
            self.hub.save_triage();
        }
        if !todo.is_empty() {
            tracing::info!(account = %id.as_str(), messages = todo.len(), "triage state: saved labels handed to the account");
        }
    }

    /// A Local-only account never gets a `Fini/*` label, not even from a change
    /// that already waited when it became one (D207): the label is saved here,
    /// then taken out of the outbox. `false` when that failed: nothing may be
    /// sent before it works.
    fn keep_local(&mut self, id: &AccountId) -> bool {
        let local = self.hub.triage.lock().unwrap().local_only(id);
        let Some(l) = self.accounts.get_mut(id).filter(|_| local) else { return true };
        let (waiting, names) = match (l.sync.waiting_with(fini_core::label::is_fini_name), l.names()) {
            (Ok(w), Ok(n)) => (w, n),
            _ => return false,
        };
        if waiting.is_empty() {
            return true;
        }
        let ids: BTreeSet<&String> = waiting.iter().flat_map(|op| &op.message_ids).collect();
        let ids: Vec<String> = ids.into_iter().cloned().collect();
        let kept = ids.iter().filter_map(|m| {
            let labels = match l.store.message(id, m) {
                Ok(Some(row)) => labels_of(&row, &names),
                Ok(None) if l.store.held(id, m) == Ok(false) => return None,
                // What the changes make of it.
                _ => waiting.iter().filter(|op| op.message_ids.contains(m)).fold(BTreeSet::new(), |mut all, op| {
                    let (add, remove) = labels_in(op, &names);
                    all.retain(|l| !remove.contains(l));
                    all.extend(add);
                    all
                }),
            };
            Some((MessageId::new(m.as_str()), labels.iter().filter(|l| is_decision(l)).map(Label::name).collect()))
        });
        let kept = kept.collect();
        self.hub.triage.lock().unwrap().keep_labels(id, kept);
        self.hub.save_triage();
        if self.hub.triage.lock().unwrap().labels_unsaved(id) {
            return false;
        }
        if let Err(why) = l.sync.drop_waiting(fini_core::label::is_fini_name) {
            tracing::error!(account = %id.as_str(), %why, "triage: changes held back; Fini will try again");
            return false;
        }
        // The same out of what is laid over the account's own labels.
        for op in waiting.iter().rev() {
            let (add, remove) = labels_in(op, &names);
            for m in &op.message_ids {
                if let Some(p) = l.pending.iter_mut().rev().find(|p| p.message.as_str() == m && add.is_subset(&p.add) && remove.is_subset(&p.remove)) {
                    p.add.retain(|l| !add.contains(l));
                    p.remove.retain(|l| !remove.contains(l));
                }
            }
        }
        l.pending.retain(|p| !p.add.is_empty() || !p.remove.is_empty());
        // Mail that has not loaded yet must still look new to the load.
        l.refresh_seen(&ids.iter().filter(|m| l.seen.contains_key(*m)).cloned().collect::<Vec<_>>());
        tracing::info!(account = %id.as_str(), messages = ids.len(), "triage: Local only now; labels that waited are kept on this Mac");
        true
    }

    /// `fini.reauth_account`: the sync engine's interactive sign-in, after
    /// which queued writes replay at once (REQ-PRV-10).
    pub async fn reauthenticate(&mut self, account: &AccountId, now_ms: i64) {
        if !self.keep_local(account) {
            return;
        }
        if let Some(l) = self.accounts.get_mut(account) {
            l.sign_in_again(&self.hub, &self.notifier, now_ms).await;
        }
    }
}

impl Linked {
    fn wait_no_more(&mut self) {
        if let Some(f) = &mut self.failure {
            f.until_ms = 0;
        }
    }

    /// One account's turn: everything of a pass that may wait for its provider. It has
    /// the account to itself. `stopped`: its code panicked there, and it is put right.
    async fn turn(&mut self, hub: &Hub, notifier: &SharedNotifier, stopped: Option<String>, patience: std::time::Duration, now_ms: i64) {
        let stopped = match stopped {
            Some(place) => Some(place),
            None => caught(self.sync_once(hub, notifier, patience, now_ms)).await.err(),
        };
        match stopped {
            Some(place) => self.put_right(hub, notifier, place, now_ms).await,
            None if self.failure.as_ref().is_some_and(|f| now_ms >= f.until_ms + WORKS_AGAIN_MS) => self.failure = None,
            None => {}
        }
    }

    async fn sync_once(&mut self, hub: &Hub, notifier: &SharedNotifier, patience: std::time::Duration, now_ms: i64) {
        if std::mem::take(&mut self.sign_in) {
            self.sign_in_again(hub, notifier, now_ms).await;
        }
        // The time a sign-in page was open says nothing about the server.
        let started = std::time::Instant::now();
        if std::mem::take(&mut self.send_as) {
            let _ = self.sync.refresh_send_as().await;
        }
        // Offline, the list stays as it was.
        if std::mem::take(&mut self.labels) && self.sync.refresh_labels().await.is_ok() {
            if let Ok(names) = self.names() {
                publish_labels(hub, &self.sync.account, &names);
            }
        }
        self.syncing = true;
        let written = std::mem::take(&mut self.late_written);
        self.sync.late_done(&written);
        let asked = self.sync.tick().await;
        self.syncing = false;
        with_priority(Priority::Sync, self.after_sync(hub, notifier, now_ms)).await;
        hub.save_triage();
        for tell in std::mem::take(&mut self.looks) {
            let _ = tell.send(());
        }
        // A turn that had nothing to ask is quick, whatever the server does.
        let long = started.elapsed() >= patience;
        if asked || long {
            self.slow = long;
        }
    }

    async fn sign_in_again(&mut self, hub: &Hub, notifier: &SharedNotifier, now_ms: i64) {
        let outcome = self.sync.reauthenticate().await;
        if let ReauthOutcome::OtherAccount(why) = &outcome {
            hub.triage.lock().unwrap().banners.push(why.clone());
        }
        hub.reauth_log.lock().unwrap().push((self.sync.account.clone(), outcome));
        self.after_sync(hub, notifier, now_ms).await;
    }

    /// The account's part of a pass panicked at `place`. What it holds in memory may be
    /// changed half way: its sync starts again from the store, and so does its mail in
    /// triage, unless only sync was at work. What the user decided, the changes that
    /// wait and which mail is new are kept. Then it waits, longer each time.
    async fn put_right(&mut self, hub: &Hub, notifier: &SharedNotifier, place: String, now_ms: i64) {
        let id = &self.sync.account.clone();
        let f = self.failure.get_or_insert(Failure { in_a_row: 0, until_ms: 0 });
        f.in_a_row += 1;
        let wait = wait_ms(f.in_a_row);
        f.until_ms = now_ms + wait;
        // The place only: the message can hold mail.
        tracing::error!(account = %id.as_str(), %place, in_a_row = f.in_a_row, next_in_s = wait / 1000, "sync: stopped with a panic");
        let only_sync = std::mem::take(&mut self.syncing);
        let again = caught(async {
            let address = hub.triage.lock().unwrap().inbox.account(id).map(|a| a.account.email.clone()).unwrap_or_default();
            self.sync.start_over(address);
            if !only_sync {
                hub.triage.lock().unwrap().unload_mail(id);
                hub.taking.lock().unwrap().retain(|(a, _), in_triage| a != id || in_triage.is_none());
                self.seen.clear();
                with_priority(Priority::Sync, self.after_sync(hub, notifier, now_ms)).await;
                hub.save_triage();
            }
        });
        if let Err(place) = again.await {
            tracing::error!(account = %id.as_str(), %place, "sync: loading the account again stopped with a panic");
        }
        let mut status = self.sync.status().clone();
        status.next_due_ms = Some((now_ms + wait) as u64);
        if let Some(a) = hub.triage.lock().unwrap().inbox.account_mut(id) {
            a.health = health_of(&status.state);
        }
        hub.status.lock().unwrap().insert(id.clone(), status);
        hub.bump();
    }

    async fn after_sync(&mut self, hub: &Hub, notifier: &SharedNotifier, now_ms: i64) {
        let (id, l) = (&self.sync.account.clone(), self);
        l.all_loaded = false;
        // 0. Mail deleted for good: before the refused changes, so that one to
        // a message that is gone is not said to be refused.
        let removed: BTreeSet<String> = l.sync.take_removed().into_iter().collect();
        if !removed.is_empty() {
            let read: Vec<ThreadKey> = {
                let mut t = hub.triage.lock().unwrap();
                let mut threads = BTreeSet::new();
                for m in removed {
                    l.seen.remove(&m);
                    threads.extend(t.inbox.remove_message(&fini_triage::MessageKey { account: id.clone(), message: MessageId::new(m) }));
                }
                // With unread mail left, its notification still leads there.
                threads.into_iter().filter(|k| !t.inbox.is_unread(k)).collect()
            };
            read.iter().for_each(|k| notifier.lock().unwrap().withdraw(k));
        }
        // 1. Refused changes: raise a banner.
        l.tell_refused(hub);
        if hub.triage.lock().unwrap().keeps_earlier(id) && l.sync.rejections().is_empty() && l.sync.waiting().is_ok_and(|w| w.is_empty()) {
            hub.triage.lock().unwrap().all_answered(id);
        }
        // What was sent in a round that asked for no mail is still to be read once.
        if l.sync.status().pending == 0 && !l.sync.unread_since_send() {
            l.age_pending();
        }
        // Without the names mail would lose its class, its snooze and its place in the
        // Screener: nothing is loaded before they can be read.
        let loads = match (l.names(), l.store.messages(id)) {
            (Ok(n), Ok(m)) => Ok((n, m)),
            (Err(why), _) | (_, Err(why)) => Err(why),
        };
        l.sync.mail_loads(loads.is_ok());
        // 2. Status for the sidebar and the inbox-zero state.
        let status = l.sync.status().clone();
        {
            let mut t = hub.triage.lock().unwrap();
            if let Some(a) = t.inbox.account_mut(id) {
                a.health = health_of(&status.state);
                if status.state == SyncState::Ok {
                    a.last_sync_ms = Some(now_ms);
                }
            }
        }
        hub.status.lock().unwrap().insert(id.clone(), status);
        // 3. Mail a command took in is not new, and is asked for once more.
        let taken: Vec<_> = hub.taking.lock().unwrap().extract_if(.., |(a, _), in_triage| a == id && in_triage.is_some()).collect();
        for ((_, m), labels) in taken {
            let labels = l.overlaid(&m, labels.unwrap_or_default());
            let in_inbox = labels.contains(&Label::Inbox) || matches!(l.store.message(id, &m), Ok(Some(m)) if m.mailboxes.contains("INBOX"));
            if in_inbox && hub.sync_hook.lock().unwrap().is_some() {
                let message = SyncedMessage { account: id.clone(), provider: l.provider.clone(), message: m.clone(), raw: None, now_ms };
                l.owed_records.push(OwedRecords { message, due_ms: 0, tries: 0 });
            }
            l.seen.insert(m.clone(), labels);
            l.sync.ask_again([m.clone()]);
            l.taken_in.insert(m);
        }
        // 4. New mail and remote label changes.
        let (names, mut cached, incomplete) = match loads {
            Ok((n, m)) => (n, m.messages, m.incomplete),
            Err(why) => return tracing::debug!(account = %id.as_str(), %why, "inbox: not loaded now"),
        };
        // Deleted for good, and only not taken out of the store yet.
        cached.retain(|m| !l.sync.is_gone(&m.provider_message_id));
        publish_labels(hub, id, &names);
        let mut fresh = vec![];
        let mut changed: Vec<(MessageId, BTreeSet<Label>, BTreeSet<Label>)> = vec![];
        let mut pending: HashMap<&str, Vec<&Pending>> = HashMap::new();
        for p in &l.pending {
            pending.entry(p.message.as_str()).or_default().push(p);
        }
        for m in &cached {
            let over = pending.get(m.provider_message_id.as_str()).into_iter().flatten().copied();
            let now = overlay(labels_of(m, &names), over);
            match l.seen.get(&m.provider_message_id) {
                None => fresh.push(m.clone()),
                Some(before) if *before != now => {
                    let add = now.difference(before).cloned().collect();
                    let remove = before.difference(&now).cloned().collect();
                    changed.push((MessageId::new(m.provider_message_id.clone()), add, remove));
                    l.seen.insert(m.provider_message_id.clone(), now);
                }
                _ => {}
            }
        }
        // New mail enters the inbox as it arrives, newest first (10 "First sync",
        // REQ-WIN-15), not after every message's source has been fetched: 0.1.5 fetched
        // the source of every cached message one at a time at each launch, and showed an
        // empty inbox until the last one came back.
        fresh.sort_by(|a, b| b.internal_date_ms.cmp(&a.internal_date_ms).then_with(|| a.provider_message_id.cmp(&b.provider_message_id)));
        // Only mail history.list delivered is new: it is screened and may notify. Mail a
        // first sync or a backfill loaded, and mail already held at launch, is not.
        // Both lists stay with the account until the mail is in, so that a pass that
        // stops half way does not make it old mail.
        l.held_new.extend(l.sync.take_new_mail());
        let new_mail = l.held_new.clone();
        // What sync fetched this session; mail already held at launch is not in it.
        l.held_arrived.extend(l.sync.take_arrivals());
        let arrived = l.held_arrived.clone();
        // The provider was too busy for these: they come in with their source.
        let mut held: Vec<String> = fresh.iter().map(|m| m.provider_message_id.clone()).filter(|id| l.sync.owes_source(id)).collect();
        fresh.retain(|m| !l.sync.owes_source(&m.provider_message_id));
        // A command is about to take these in, or has just done so.
        {
            let taking = hub.taking.lock().unwrap();
            let (now, later): (Vec<_>, Vec<_>) = fresh.into_iter().partition(|m| !taking.contains_key(&(id.clone(), m.provider_message_id.clone())));
            held.extend(later.into_iter().map(|m| m.provider_message_id));
            fresh = now;
        }
        let hook = hub.sync_hook.lock().unwrap().clone();
        let mut synced = vec![];
        let mut posted: Vec<NotificationRequest> = vec![];
        let first_load = !l.connected;
        let total = fresh.len();
        let started = std::time::Instant::now();
        if total > 0 {
            tracing::info!(account = %id.as_str(), messages = total, first_load, new = new_mail.len(), "inbox: loading");
        }
        {
            let mut t = hub.triage.lock().unwrap();
            for (message, mut add, mut remove) in changed {
                // What the user changed since the pass began shows, and is sent next.
                let newer = t.queue.waiting_labels(id, &message);
                // A Local-only account's own `Fini/*` labels are the record, as at a load.
                let ours = t.local_only(id);
                let theirs = |l: &Label| !newer.contains(l) && !(ours && is_decision(l));
                add.retain(theirs);
                remove.retain(theirs);
                t.inbox.apply_delta(id, &LabelDelta { message, add, remove });
            }
        }
        let pid = fini_provider::AccountId::new(id.as_str());
        let raw_cache = hub.raw.clone();
        let mut loaded = 0usize;
        for chunk in fresh.chunks(LOAD_CHUNK) {
            // Sources come from the raw cache sync filled (REQ-PRV-40). Only new mail whose
            // source is missing (sync's fetch failed) is fetched here; mail already held is
            // never fetched again, at launch or later (REQ-PRV-41).
            let provider = l.provider.clone();
            let fetches: Vec<_> = chunk
                .iter()
                .map(|m| {
                    let p = provider.clone();
                    let mid = m.provider_message_id.clone();
                    let cached = raw_cache.get(&pid, &mid);
                    // New inbox mail whose source sync failed to fetch: fetch it now, so
                    // that it is screened and announced by what it is. Other inbox mail is
                    // classified without, and again when its source comes (REQ-PRV-42).
                    // Inbox mail only (REQ-PRV-40): mail elsewhere is fetched when opened.
                    let fetch = cached.is_none() && m.mailboxes.contains("INBOX") && new_mail.contains(&mid);
                    async move {
                        match (cached, fetch) {
                            (Some(r), _) => Ok((Some(r), false)),
                            (None, true) => match p.get_raw(&mid).await {
                                Err(ProviderError::RateLimited { .. }) => Err(mid),
                                got => Ok((got.ok(), true)),
                            },
                            (None, false) => Ok((None, false)),
                        }
                    }
                })
                .collect();
            let raws: Vec<Result<(Option<Vec<u8>>, bool), String>> = futures::stream::iter(fetches).buffered(RAW_FETCH_CONCURRENCY).collect().await;
            // A Local-only account's classes are in its saved triage state, not on
            // the provider: that mail is hydrated too, with the labels it had.
            let saved_class: HashSet<String> = {
                let t = hub.triage.lock().unwrap();
                chunk.iter().map(|m| &m.provider_message_id).filter(|m| t.has_saved_class(id, &MessageId::new(m.as_str()))).cloned().collect()
            };
            let mut items = Vec::with_capacity(chunk.len());
            let mut without_source = vec![];
            for (m, got) in chunk.iter().zip(raws) {
                let (raw, fetched) = match got {
                    Ok(got) => got,
                    Err(busy) => {
                        held.push(busy);
                        continue;
                    }
                };
                if let (Some(r), true) = (&raw, fetched) {
                    raw_cache.put(&pid, &m.provider_message_id, r);
                }
                let labels = labels_of(m, &names);
                let is_new = new_mail.contains(&m.provider_message_id);
                // The class stored with the message is the record (REQ-PRV-41): it is
                // hydrated, never classified again as a side effect of loading.
                let stored = !is_new && fini_core::class::class_of(&labels).is_some();
                // Attachment records, from the source, for mail sync fetched this session:
                // new mail and a first sync's inbox, never mail already held at launch.
                // Inbox mail whose source comes later gets them with it.
                if hook.is_some() && (is_new || (raw.is_some() && arrived.contains(&m.provider_message_id) && m.mailboxes.contains("INBOX"))) {
                    synced.push(SyncedMessage { account: id.clone(), provider: l.provider.clone(), message: m.provider_message_id.clone(), raw: None, now_ms });
                }
                // Sync verified DKIM/DMARC when it fetched the message and
                // stored the verdict; ingest reads it rather than looking up again.
                let local = l.store.local_auth(id, &m.provider_message_id).ok().flatten();
                // One that stops Fini's code goes on as its row, and is tried again at the
                // next load (D220).
                let read = read_mail(id, m, &names, raw.as_deref(), local);
                log_stopped(id, read.stopped);
                if let Some(parts) = read.parts {
                    hub.parts.lock().unwrap().insert(MessageId::new(m.provider_message_id.clone()), parts);
                }
                if let Some(row) = read.row {
                    l.store.put_message(id, row);
                }
                let stored = stored || (!is_new && saved_class.contains(&m.provider_message_id));
                if raw.is_none() && !stored && m.mailboxes.contains("INBOX") {
                    without_source.push(m.provider_message_id.clone());
                }
                items.push((is_new, stored, read.mail));
                l.seen.insert(m.provider_message_id.clone(), labels);
            }
            {
                let mut t = hub.triage.lock().unwrap();
                {
                    let taking = hub.taking.lock().unwrap();
                    items.retain(|(_, _, it)| {
                        let m = &it.item.message.id.0;
                        let ours = !taking.contains_key(&(id.clone(), m.clone()));
                        if !ours {
                            l.seen.remove(m);
                            held.push(m.clone());
                        }
                        ours
                    });
                }
                let mut auth = hub.local_auth.lock().unwrap();
                for (_, _, it) in &items {
                    if let Some(a) = &it.local_auth {
                        auth.insert(it.item.message.id.clone(), a.clone());
                    }
                }
                drop(auth);
                // First connection in this process: seed the Screener from history
                // (REQ-TRI-17). Every chunk of the first load does, so old mail never
                // reaches the Screener just because it loaded in a later chunk.
                // Mail that waits in the Screener unsorted says nothing about its sender.
                let waits = |m: &fini_core::Message| m.labels.contains(&Label::Screener) && fini_core::class::class_of(&m.labels).is_none();
                let counts = |i: &fini_rules::MailItem| !i.unreadable && !waits(&i.message);
                let history: Vec<_> = if first_load { items.iter().filter(|(_, _, i)| counts(&i.item)).map(|(_, _, i)| i.item.message.clone()).collect() } else { vec![] };
                let mut existing = vec![];
                let mut hydrate = vec![];
                let mut new = vec![];
                for (is_new, stored, it) in items {
                    match (is_new, stored) {
                        (true, _) => new.push(it.item),
                        (false, true) => hydrate.push(it.item),
                        (false, false) => existing.push(it.item),
                    }
                }
                // Mail already held, or loaded by a first sync or backfill: classified
                // once without screening or notifying, and the class persists.
                if first_load || !existing.is_empty() {
                    t.connect_account(id, &history, existing, &l.own, now_ms);
                }
                for it in hydrate {
                    t.hydrate(it);
                }
                for it in new {
                    let mid = it.message.id.clone();
                    let out = t.ingest(it, now_ms);
                    // An invite posts its own banner in place of the mail's (D180).
                    let raw = raw_cache.get(&pid, mid.as_str()).filter(|r| crate::calendar::may_hold_invite(r));
                    match raw.filter(|_| hub.wants_invites.load(std::sync::atomic::Ordering::SeqCst)) {
                        Some(raw) => hub.invites_arrived.lock().unwrap().push(crate::calendar::Arrived { account: id.clone(), thread: out.key.thread.clone(), raw, quiet: out.quiet, mail: out.notification }),
                        None => posted.extend(out.notification),
                    }
                }
                log_stopped(id, t.take_stopped());
                // Only inbox mail that was to be sorted in this load and had no source is
                // here: one that Fini could not sort has no class to name (D220).
                let class = |m: String| {
                    let k = fini_triage::MessageKey { account: id.clone(), message: MessageId::new(m.as_str()) };
                    let held = t.inbox.message(&k)?;
                    let class = fini_core::class::class_of(&held.labels).map(|c| Label::Class(c).name());
                    (class.is_some() || held.in_inbox() && t.inbox.unsorted(id, &k.message)).then_some((m, class))
                };
                let classes = without_source.into_iter().filter_map(class).collect();
                l.sync.classified_without_source(classes);
            }
            loaded += chunk.len();
            // Let the window draw what has loaded so far.
            hub.bump();
            if total > LOAD_CHUNK {
                tracing::info!(account = %id.as_str(), loaded, of = total, "inbox: loading");
            }
        }
        // Sources that came after their messages: what depends on them is worked out now.
        let mut late = l.sync.take_late();
        // One whose row can't be read keeps its mark for the next launch.
        late.retain(|(mid, _)| l.store.message(id, mid).is_ok());
        let mut reclassified = 0usize;
        for (mid, class) in &late {
            let (Some(raw), Ok(Some(m))) = (raw_cache.get(&pid, mid), l.store.message(id, mid)) else { continue };
            let read = read_mail(id, &m, &names, Some(&raw), l.store.local_auth(id, mid).ok().flatten());
            log_stopped(id, read.stopped);
            let (it, message) = (read.mail, MessageId::new(mid.as_str()));
            if let Some(parts) = read.parts {
                hub.parts.lock().unwrap().insert(message.clone(), parts);
            }
            if let Some(row) = read.row {
                l.store.put_message(id, row);
            }
            if let Some(a) = it.local_auth {
                hub.local_auth.lock().unwrap().insert(message, a);
            }
            {
                let mut t = hub.triage.lock().unwrap();
                reclassified += match class.as_deref().map(Label::parse) {
                    // It keeps the class it got without its source.
                    Some(Label::Class(_)) if it.item.unreadable => false,
                    Some(Label::Class(was)) => t.classify_late(it.item, was),
                    _ => t.sort_again(it.item, now_ms),
                } as usize;
                log_stopped(id, t.take_stopped());
            }
            if hook.is_some() {
                synced.push(SyncedMessage { account: id.clone(), provider: l.provider.clone(), message: mid.clone(), raw: None, now_ms });
            }
        }
        if !late.is_empty() {
            tracing::info!(account = %id.as_str(), messages = late.len(), reclassified, to_come = l.sync.sources_to_come(), "inbox: sources that were still to come");
            hub.bump();
        }
        if total > 0 {
            let t = hub.triage.lock().unwrap();
            tracing::info!(account = %id.as_str(), messages = total, ms = started.elapsed().as_millis() as u64, in_model = t.inbox.message_count(), "inbox: loaded");
        }
        if cached.iter().any(|m| !l.taken_in.contains(&m.provider_message_id)) {
            l.connected = true;
        }
        // The newest last: it takes the place of the others of its conversation.
        for n in posted.iter().rev() {
            hub.post_mail(&mut **notifier.lock().unwrap(), n);
        }
        // New mail the list could not give stays new until it does.
        let listed: HashSet<&String> = if incomplete { cached.iter().map(|m| &m.provider_message_id).collect() } else { HashSet::new() };
        let missing = new_mail.iter().filter(|id| incomplete && !listed.contains(id) && !l.sync.is_gone(id));
        l.held_new = held.iter().filter(|id| new_mail.contains(*id)).chain(missing).cloned().collect();
        l.all_loaded = !incomplete && held.is_empty();
        l.held_arrived = held.into_iter().filter(|id| arrived.contains(id)).collect();
        if let Some(h) = hook {
            let (due, later) = std::mem::take(&mut l.owed_records).into_iter().partition(|o: &OwedRecords| o.due_ms <= now_ms);
            l.owed_records = later;
            let new = synced.into_iter().map(|message| OwedRecords { message, due_ms: 0, tries: 0 });
            for mut o in new.chain::<Vec<_>>(due) {
                if !h(o.message.clone()).await && o.tries < RECORD_TRIES {
                    o.due_ms = now_ms + (1_000 << o.tries);
                    o.tries += 1;
                    l.owed_records.push(o);
                }
            }
        }
        l.late_written.extend(late.into_iter().map(|(id, _)| id));
    }

    /// Says which changes the provider refused, and lays them over its labels no longer.
    /// Sync has undone them in the cache; the window follows with whatever else changed
    /// there, and mail that is not loaded yet loads without them (REQ-TRI-24).
    fn tell_refused(&mut self, hub: &Hub) {
        let l = self;
        let refused = l.sync.rejections();
        if refused.is_empty() {
            return;
        }
        let account = l.sync.account.clone();
        let Ok(names) = l.names() else { return };
        let mut banners = vec![];
        let new: Vec<_> = refused.into_iter().filter(|r| !l.told.contains(&r.seq)).collect();
        // The mail whose class was refused. If its conversations can't be read now, all
        // of this is for the next time.
        let of_class = |op: &LabelOp| {
            let (add, remove) = labels_in(op, &names);
            fini_triage::engine::touches_class(&add, &remove)
        };
        let classes: HashSet<String> = new.iter().filter(|r| of_class(&r.op)).flat_map(|r| r.op.message_ids.clone()).collect();
        let Ok(held) = (if classes.is_empty() { Ok(vec![]) } else { l.store.messages(&account).map(|m| m.messages) }) else { return };
        let seqs: Vec<u64> = new.iter().map(|r| r.seq).collect();
        for r in new {
            l.pending.retain(|p| p.seq != r.seq);
            // Mail deleted meanwhile is not said to be refused.
            let threads: BTreeSet<ThreadKey> = r.op.message_ids.iter()
                // The banner only counts them: one that can't be read counts for itself.
                .filter_map(|id| l.store.message(&account, id).map_or_else(|_| Some(id.clone()), |m| Some(m?.provider_thread_id)))
                .map(|thread| ThreadKey { account: account.clone(), thread: ThreadId::new(thread) })
                .collect();
            if !threads.is_empty() {
                let (add, remove) = labels_in(&r.op, &names);
                let rej = Rejection { op: r.seq, label: change_name(&add, &remove).into(), status: r.status, message: r.message, threads: threads.into_iter().collect(), revert: vec![] };
                banners.push(rej.banner());
            }
        }
        if !seqs.is_empty() {
            let threads: HashSet<&String> = held.iter().filter(|m| classes.contains(&m.provider_message_id)).map(|m| &m.provider_thread_id).collect();
            let mut now: BTreeMap<ThreadKey, Vec<(MessageId, BTreeSet<Label>, bool)>> = BTreeMap::new();
            for m in held.iter().filter(|m| threads.contains(&m.provider_thread_id)) {
                let id = &m.provider_message_id;
                let key = ThreadKey { account: account.clone(), thread: ThreadId::new(m.provider_thread_id.clone()) };
                now.entry(key).or_default().push((MessageId::new(id.clone()), l.overlaid(id, labels_of(m, &names)), classes.contains(id)));
            }
            {
                let mut t = hub.triage.lock().unwrap();
                t.banners.extend(banners);
                for (k, messages) in &now {
                    t.class_refused(k, messages);
                }
            }
            l.told.extend(seqs);
            hub.bump();
        }
        // Saved before the refusals leave the outbox: after a quit in between, or while
        // it can't be saved, the next start undoes the class again.
        let unsaved = || hub.triage.lock().unwrap().decisions_unsaved(&account);
        if unsaved() {
            hub.save_triage();
            if unsaved() {
                return;
            }
        }
        l.sync.take_rejections();
    }
}

impl Integration {
    /// Cached provider labels of one message (tests).
    pub fn cached_labels(&self, account: &AccountId, id: &str) -> BTreeSet<Label> {
        let Some(l) = self.accounts.get(account) else { return BTreeSet::new() };
        l.store.message(account, id).unwrap().map(|m| labels_of(&m, &l.names().unwrap())).unwrap_or_default()
    }

    /// Outbox entries still waiting for the provider.
    pub fn outbox_len(&self, account: &AccountId) -> usize {
        self.accounts.get(account).map(|l| l.sync.waiting().unwrap().len()).unwrap_or(0)
    }
}

/// One message stopped Fini's code at these places. The place only: anything else could
/// hold mail.
pub(super) fn log_stopped(account: &AccountId, places: Vec<String>) {
    for place in places {
        tracing::warn!(account = %account.as_str(), %place, "inbox: a message could not be read; it is listed by its row");
    }
}

/// What a refused change was, for its notice: "Couldn't apply Mark as Read…".
fn change_name(add: &BTreeSet<Label>, remove: &BTreeSet<Label>) -> &'static str {
    let only = |s: &BTreeSet<Label>, l: Label| s.len() == 1 && s.contains(&l);
    match (add.is_empty(), remove.is_empty()) {
        (true, false) if only(remove, Label::Unread) => "Mark as Read",
        (false, true) if only(add, Label::Unread) => "Mark as Unread",
        (false, true) if only(add, Label::Starred) => "Star",
        (true, false) if only(remove, Label::Starred) => "Unstar",
        (true, false) if only(remove, Label::Inbox) => "Done",
        _ if add.contains(&Label::Trash) => "Move to Trash",
        _ if add.contains(&Label::Spam) => "Report Spam",
        _ if add.iter().chain(remove).any(is_own) => match add.contains(&Label::Inbox) || remove.contains(&Label::Inbox) {
            true => "Move",
            false => "Label",
        },
        _ => "the change",
    }
}

/// Whether `l` is one of the person's own labels, not Gmail's or Fini's.
fn is_own(l: &Label) -> bool {
    matches!(l, Label::User(_) | Label::Ai(_)) && !fini_core::label::is_fini_name(&l.name())
}

/// The person's own labels in an account's label ids and names. Gmail's own have their
/// name as their id.
fn own_labels(names: &HashMap<String, String>) -> BTreeSet<String> {
    names.iter().filter(|(id, n)| id != n && is_own(&Label::parse(n))).map(|(_, n)| n.clone()).collect()
}

/// What the Label list offers for an account. Gmail's own labels are always among its
/// names: without one they are not known, and the list keeps what it had.
fn publish_labels(hub: &Hub, account: &AccountId, names: &HashMap<String, String>) {
    if !names.is_empty() {
        hub.labels.lock().unwrap().insert(account.clone(), own_labels(names));
    }
}

/// The labels a queued operation adds and removes, by name.
fn labels_in(op: &LabelOp, names: &HashMap<String, String>) -> (BTreeSet<Label>, BTreeSet<Label>) {
    let label = |x: &String| Label::parse(names.get(x).unwrap_or(x));
    (op.add.iter().map(label).collect(), op.remove.iter().map(label).collect())
}

/// The thread key for a shell thread id, if triage knows it.
pub fn key_for(t: &Triage, thread: &ThreadId) -> Option<ThreadKey> {
    t.inbox.thread_keys().find(|k| &k.thread == thread).cloned()
}

#[allow(dead_code)]
fn _assert_send() {
    fn s<T: Send>() {}
    s::<Integration>();
    s::<LabelOp>();
}
