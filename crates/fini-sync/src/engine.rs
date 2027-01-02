//! One account's sync engine: the poll scheduler (REQ-PRV-12), resumable full sync
//! (REQ-PRV-13), `history.list` incremental sync, the label-operation outbox (REQ-PLT-16),
//! backoff (REQ-PRV-28) and the account states (REQ-PRV-11, REQ-PLT-18).
//!
//! The engine is driven by `tick()`. It does nothing until the account is due, so a
//! caller can tick every second; `run()` does that on a tokio interval. Time comes from
//! an injected `Clock`, so tests advance it by hand.

use crate::auth::{AccountAuth, Clock, ReauthError};
use crate::backoff::Backoff;
use crate::status::{banner_for, likely_testing_expiry, state_for_auth_failure, AccountStatus, Banner, SyncState};
use crate::raw::RawCache;
use crate::store::{FullSyncPhase, FullSyncProgress, FullSyncReason, OutboxEntry, QueuedOp, Read, SyncStore, Unreadable};
use fini_gmail::pace::{with_priority, Priority};
use fini_core::label::is_fini_name;
use fini_provider::model::{Change, LabelOp, MailboxShape, Memberships, MessageMeta, MessageRef, Page, SendAsAlias};
use fini_provider::{AccountId, Provider, ProviderError};
use fini_mime::localauth::TxtSource;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use futures::StreamExt as _;
use std::sync::Arc;

/// A `TxtSource` the engine can hand to a blocking thread.
pub type SharedTxtSource = Arc<dyn TxtSource + Send + Sync>;

/// One queued label operation the provider refused with a client error (4xx other than 429).
/// It will never succeed on retry, so it is acknowledged and reported for triage to revert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedOp {
    /// Its number in the outbox: what [`AccountSync::apply_local`] answered.
    pub seq: u64,
    pub op: LabelOp,
    pub status: u16,
    pub message: String,
}

/// A client error that will never succeed on retry; `None` for transient errors (429, 5xx,
/// offline, auth), which keep the operation queued.
pub fn is_rejection(e: &ProviderError) -> Option<(u16, String)> {
    match e {
        ProviderError::Http { status, message } if (400..500).contains(status) && *status != 429 => Some((*status, message.clone())),
        ProviderError::NotFound => Some((404, "not found".into())),
        _ => None,
    }
}

/// How often new mail is asked for until the user chooses (Settings → General, REQ-SET-21).
pub const DEFAULT_POLL_MS: u64 = 30_000;
/// The interval of an account whose new mail is only asked for by Refresh ("Manually").
pub const NEVER_MS: u64 = u64::MAX / 4;
/// A round runs at least this often, however seldom new mail is asked for: it sends what
/// waits, tries again after an error and goes on with what is still to come (D247). One
/// with nothing to do asks the provider for nothing.
pub const ROUND_MS: u64 = 30_000;
/// A press sends the outbox this long after the last one (D246). The app hands a press
/// over and ticks once a second: a little under a second is the tick after.
pub const SEND_AFTER_MS: u64 = 900;
/// However often the person presses, the outbox goes out this long after the first.
pub const SEND_AT_LATEST_MS: u64 = 4_000;
/// Send-as refresh interval (REQ-PRV-23).
pub const SEND_AS_REFRESH_MS: u64 = 24 * 3600 * 1000;
/// `messages.list` page size while a first sync lists the inbox and recent mail: small,
/// so the first rows show after one page (REQ-PRV-42).
pub const PRIORITY_PAGE: u32 = 50;
/// Page size while a first sync backfills older mail.
pub const BACKFILL_PAGE: u32 = 100;
/// Page size of a resync after an expired cursor.
pub const RESYNC_PAGE: u32 = 500;
/// Messages a full sync fetches per cycle, with their sources, before it lets the app
/// show them and send what the user did meanwhile (it carries on at the next tick). At
/// Gmail's quota these take some seconds (REQ-PRV-39).
pub const FETCH_PER_CYCLE: u32 = 10;
/// What a message with its source counts for, against one that needs no source: only the
/// inbox of a first sync needs one for each.
const WITH_SOURCE: u32 = 3;
/// A cycle also ends after about this long, so that what it fetched shows.
const CYCLE_MS: u64 = 4_000;
/// A wait for the provider up to this long is not worth a mention in Sync Activity.
pub const SHORT_WAIT_MS: u64 = 5_000;
/// Source fetches in flight at once (the pacer keeps the rate inside the budget).
pub const SOURCE_CONCURRENCY: usize = 8;

/// Messages asked for by id at each tick between two syncs (REQ-PRV-13): few, so that
/// a message the user opens waits for one round trip at most.
pub const LOOK_UPS_PER_TICK: usize = 3;

/// With so much mail whose rows could not be saved, no more is fetched until some can be
/// (D255): on a full disk a first sync would list the whole mailbox there.
pub const UNSAVED_MAX: usize = 1000;
/// How long messages that can't be read are left alone before they are tried again.
const UNREAD_MS: u64 = 60_000;
/// Saved state: a mark for each inbox message whose source is still to come, by id.
const LATE: &str = "late/";
/// How often such a source is asked for, a poll interval apart, when the answer is an
/// error that is the message's own. Then the mark goes, and only opening it asks again.
const LATE_TRIES: u32 = 5;

/// The mark. It is saved before the message's row and goes when the source, and all that
/// is worked out from it, is stored: a quit in between loses nothing (REQ-PRV-42).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Late {
    /// The message's date: the newest come first.
    at: i64,
    /// The class Fini gave the message without its source.
    #[serde(default)]
    class: Option<String>,
    #[serde(default)]
    tries: u32,
}

/// Saved state: the ids each page of a resync listed, by page.
const LISTED: &str = "resync/listed/";
/// Saved state: the ids to ask for, because the resync did not list them.
const UNLISTED: &str = "resync/unlisted";
/// Saved state: the ids of messages that are deleted, and could not be deleted here.
const GONE: &str = "resync/gone";
/// Saved state: no row holds one of Fini's labels by name, and only a change that waits
/// can put a name in one.
const NAMES_CHECKED: &str = "rows/names-checked";

/// A page of a full sync that is being fetched. Only in memory: after a restart the page
/// is listed again.
struct Listing {
    phase: FullSyncPhase,
    /// The page's token.
    token: Option<String>,
    page: Page<MessageRef>,
    /// The messages still to be fetched, in the page's order.
    left: VecDeque<String>,
    /// Those of them that were not held here.
    uncached: HashSet<String>,
}

fn save_failed(why: String) -> ProviderError {
    ProviderError::Protocol(format!("could not save the resync: {why}"))
}

/// A failed read ends the round. It is no answer of the provider: the next round tries
/// again, and if that ends the same way the account says so.
impl From<Unreadable> for ProviderError {
    fn from(e: Unreadable) -> Self {
        ProviderError::Unreadable(e.to_string())
    }
}

/// Gmail system label ids (they are also their names).
const SYSTEM_LABELS: &[&str] =
    &["INBOX", "SENT", "DRAFT", "TRASH", "SPAM", "STARRED", "IMPORTANT", "UNREAD", "CHAT"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReauthOutcome {
    Completed,
    /// The state does not allow an auth flow (`client_invalid`): no browser was opened.
    Refused,
    /// The interactive attempt failed; the account's new state says why.
    Failed(SyncState),
    /// The sign-in was not provably for this account; the account is as it was.
    /// Holds what to tell the user.
    OtherAccount(String),
}

pub struct AccountSync {
    pub account: AccountId,
    pub display_name: String,
    provider: Arc<dyn Provider>,
    store: Arc<dyn SyncStore>,
    auth: Arc<dyn AccountAuth>,
    clock: Arc<dyn Clock>,
    status: AccountStatus,
    next_due_ms: u64,
    backoff: Backoff,
    /// Pages a full sync processes per cycle (resumability is per page either way).
    pub pages_per_cycle: u32,
    /// Messages a full sync fetches per cycle before it ends the cycle (it continues at
    /// the next tick), so the app shows mail as it arrives.
    pub fetch_per_cycle: u32,
    /// Where fetched sources are kept, so each is fetched at most once (REQ-PRV-40).
    raw: Option<Arc<dyn RawCache>>,
    /// Messages that arrived through `history.list` since the last `take_new_mail`.
    new_mail: Vec<String>,
    /// Messages whose metadata this engine fetched since the last `take_arrivals`.
    arrived: Vec<String>,
    /// Messages the provider said are deleted since the last `take_removed`.
    removed: Vec<String>,
    /// The page a full sync is in the middle of.
    listing: Option<Listing>,
    /// Stored messages whose source the provider was too busy to send.
    owed: Vec<String>,
    /// The marks of [`LATE`], as saved.
    late: HashMap<String, Late>,
    /// Marked messages whose source is here, for [`AccountSync::take_late`].
    late_ready: Vec<String>,
    /// Those, and the ones taken, until [`AccountSync::late_done`].
    late_out: HashSet<String>,
    /// A marked source failed: the others wait for the next poll too.
    late_paused: bool,
    /// Something was fetched in this cycle.
    progressed: bool,
    /// Messages held here that a resync did not list: each is asked for by its id, and
    /// only the provider's "not found" removes it.
    unlisted: VecDeque<String>,
    /// Asking waits for the next sync that works: an answer failed.
    look_up_paused: bool,
    /// `gone` has more than is saved.
    gone_unsaved: bool,
    /// `gone` is tried again after this time.
    gone_at: u64,
    /// Of `unlisted`, what can't be read is tried again after this time.
    look_up_at: u64,
    /// Messages whose row could not be saved, until they are on the list `unlisted`.
    unsaved: BTreeSet<String>,
    /// Of the mail fetched in this run, what could not be saved, or not whole: when it is,
    /// it counts as just arrived.
    saved_late: HashSet<String>,
    /// Messages the provider said are deleted, which could not be deleted here: they are
    /// not shown, and deleted when they can be.
    gone: HashSet<String>,
    /// The lists above and the marks are read from the store.
    lists_read: bool,
    /// A failed read is in the log.
    unreadable_told: bool,
    /// The last rounds that ended with a failed read, one after the other.
    unread_rounds: u32,
    /// Since when the app can't load the account's mail from the store.
    not_loaded_since: Option<u64>,
    /// For the words when Fini can't sync it.
    address: String,
    /// `NAMES_CHECKED` is saved, or this launch has looked.
    names_checked: bool,
    /// When `history.list` is next due while a first sync backfills.
    next_poll_ms: u64,
    /// When the first and the last change came that [`AccountSync::send_soon`] was told
    /// of and that is not sent yet.
    pressed: Option<(u64, u64)>,
    /// The provider took a change, and nothing was read from it since.
    unread_since_send: bool,
    /// This round asked the provider for mail.
    asked: bool,
    /// Local DKIM/DMARC re-verification at sync (REQ-SEC-14); `None` turns it off.
    local_auth: Option<SharedTxtSource>,
    /// How often new mail is asked for, as the user chose (REQ-SET-21).
    poll_ms: u64,
}

/// Takes a label off a message's row, given by id or by name, under both: Fini writes the
/// name while Gmail has not given the label an id yet, and what is left behind would put
/// the label back.
fn take_label(m: &mut MessageMeta, label: &str, names: &HashMap<String, String>) {
    m.mailboxes.remove(label);
    if let Some(name) = names.get(label) {
        m.mailboxes.remove(name);
    } else if let Some((id, _)) = names.iter().find(|(_, n)| *n == label) {
        m.mailboxes.remove(id);
    }
}

/// Whether a message's row has a label, given by id or by name, under either.
fn has_label(m: &MessageMeta, label: &str, names: &HashMap<String, String>) -> bool {
    let by_id = names.get(label).is_some_and(|name| m.mailboxes.contains(name));
    m.mailboxes.contains(label) || by_id || names.iter().any(|(id, n)| n == label && m.mailboxes.contains(id))
}

/// Fini's labels a row holds by name although `names` has their id: the row gets the id.
/// Not the Screener's: its name in the row is what keeps mail waiting there when Gmail
/// drops the label (REQ-TRI-16). Returns whether the row changed.
fn names_to_ids(m: &mut MessageMeta, names: &HashMap<String, String>) -> bool {
    let mut changed = false;
    for (id, name) in names.iter().filter(|(id, n)| id != n && fini_core::label::is_fini_name(n)) {
        if fini_core::Label::parse(name) != fini_core::Label::Screener && m.mailboxes.remove(name) {
            let _ = m.mailboxes.insert(id.clone());
            changed = true;
        }
    }
    changed
}

/// Whether a row still holds one of Fini's labels by a name that has no id in `names`.
fn name_left(m: &MessageMeta, names: &HashMap<String, String>) -> bool {
    let by_name = |l: &&String| fini_core::label::is_fini_name(l) && fini_core::Label::parse(l) != fini_core::Label::Screener;
    m.mailboxes.iter().filter(by_name).any(|l| !names.contains_key(l))
}

impl AccountSync {
    pub fn new(
        account: AccountId,
        display_name: impl Into<String>,
        provider: Arc<dyn Provider>,
        store: Arc<dyn SyncStore>,
        auth: Arc<dyn AccountAuth>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let seed = account.0.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        let mut s = Self {
            account,
            display_name: display_name.into(),
            provider,
            store,
            auth,
            clock,
            status: AccountStatus::default(),
            next_due_ms: 0,
            backoff: Backoff::new(1_000, 5 * 60_000, seed),
            pages_per_cycle: u32::MAX,
            fetch_per_cycle: FETCH_PER_CYCLE,
            raw: None,
            new_mail: Vec::new(),
            arrived: Vec::new(),
            removed: Vec::new(),
            listing: None,
            owed: Vec::new(),
            late: HashMap::new(),
            late_ready: Vec::new(),
            late_out: HashSet::new(),
            late_paused: false,
            progressed: false,
            unlisted: VecDeque::new(),
            look_up_paused: true,
            look_up_at: 0,
            unsaved: BTreeSet::new(),
            saved_late: HashSet::new(),
            gone_at: 0,
            gone_unsaved: false,
            gone: HashSet::new(),
            lists_read: false,
            unreadable_told: false,
            unread_rounds: 0,
            not_loaded_since: None,
            address: String::new(),
            names_checked: false,
            next_poll_ms: 0,
            pressed: None,
            local_auth: None,
            poll_ms: DEFAULT_POLL_MS,
            unread_since_send: false,
            asked: false,
        };
        s.refresh_pending();
        if let Err(e) = s.read_lists() {
            tracing::warn!(account = %s.account.as_str(), error = %e, "sync: could not read what is still to do; tried again at the next round");
        }
        if let Ok(Some(p)) = s.store.full_sync(&s.account) {
            s.status.state = full_sync_state(&p);
            s.status.first_sync = first_sync_progress(&p);
        }
        s
    }

    /// What is still to do, as saved, and what came to it meanwhile. Until it is read, none
    /// of it is written.
    fn read_lists(&mut self) -> Result<(), ProviderError> {
        if self.lists_read {
            return Ok(());
        }
        let unreadable = |e: String| ProviderError::from(Unreadable(e));
        let saved = |key: &str| self.store.saved_state(&self.account, key).map_err(unreadable);
        let list = |b: Option<Vec<u8>>| b.and_then(|b| serde_json::from_slice::<VecDeque<String>>(&b).ok()).unwrap_or_default();
        let (mut unlisted, gone, names) = (list(saved(UNLISTED)?), list(saved(GONE)?), saved(NAMES_CHECKED)?.is_some());
        let marks = self.store.saved_states(&self.account, LATE).map_err(unreadable)?;
        let read = |(k, v): (String, Vec<u8>)| Some((k.strip_prefix(LATE)?.to_string(), serde_json::from_slice(&v).ok()?));
        let late: Vec<(String, Late)> = marks.into_iter().filter_map(read).collect();
        for (id, mark) in late {
            self.late.entry(id).or_insert(mark);
        }
        let new = std::mem::take(&mut self.unlisted);
        unlisted.extend(new.into_iter().filter(|id| !unlisted.contains(id)).collect::<Vec<_>>());
        self.unlisted = unlisted;
        self.gone.extend(gone);
        self.names_checked |= names;
        self.lists_read = true;
        Ok(())
    }

    /// A cycle, or what follows on one, panicked: what this holds may be changed half
    /// way. It is read again from the store, as at launch. What was still to be handed
    /// over stays, and so do the user's choices.
    pub fn start_over(&mut self, address: String) {
        let mut s = Self::new(self.account.clone(), self.display_name.clone(), self.provider.clone(), self.store.clone(), self.auth.clone(), self.clock.clone());
        s.raw = self.raw.take();
        s.local_auth = self.local_auth.take();
        s.poll_ms = self.poll_ms;
        (s.pages_per_cycle, s.fetch_per_cycle) = (self.pages_per_cycle, self.fetch_per_cycle);
        s.new_mail = std::mem::take(&mut self.new_mail);
        s.arrived = std::mem::take(&mut self.arrived);
        s.removed = std::mem::take(&mut self.removed);
        (s.status.last_ok_ms, s.status.set_aside) = (self.status.last_ok_ms, self.status.set_aside);
        s.address = address.clone();
        s.status.state = SyncState::Stopped { address };
        *self = s;
    }

    /// The address the user knows the account by.
    pub fn with_address(mut self, address: String) -> Self {
        self.address = address;
        self
    }

    /// Whether the app could load the account's mail from the store. If it can't for as
    /// long as a round, the account says so, though its rounds work.
    pub fn mail_loads(&mut self, loads: bool) {
        if loads {
            self.not_loaded_since = None;
            return;
        }
        let now = self.clock.now_ms();
        let since = *self.not_loaded_since.get_or_insert(now);
        if now - since >= self.round_ms() && matches!(self.status.state, SyncState::Ok | SyncState::Syncing) {
            self.status.state = SyncState::Stopped { address: self.address.clone() };
        }
    }

    /// Keep every fetched source in `raw`, and read it from there before fetching
    /// (REQ-PRV-40): the DKIM check, classification and the reader share one copy.
    pub fn with_raw_cache(mut self, raw: Arc<dyn RawCache>) -> Self {
        self.raw = Some(raw);
        self
    }

    /// Messages that arrived as new mail (`history.list`) since the last call, oldest
    /// first. Mail a full sync or a backfill loaded is never in it: it notifies no one.
    pub fn take_new_mail(&mut self) -> Vec<String> {
        std::mem::take(&mut self.new_mail)
    }

    /// Messages this engine fetched from the provider since the last call (a first sync,
    /// a backfill, a resync or new mail), as opposed to mail already held at launch.
    pub fn take_arrivals(&mut self) -> Vec<String> {
        std::mem::take(&mut self.arrived)
    }

    /// Whether `id`'s source is still to come: the provider was too busy to send it, and
    /// it is asked for again. The message is not to be classified without it.
    pub fn owes_source(&self, id: &str) -> bool {
        self.owed.iter().any(|o| o == id)
    }

    /// Messages that have been in the store without their source, and now have it, each
    /// with the class Fini gave it without (`None`: it had its class already, or could not
    /// be sorted). The caller
    /// works out again what depends on the source, then calls [`AccountSync::late_done`].
    pub fn take_late(&mut self) -> Vec<(String, Option<String>)> {
        let ready = std::mem::take(&mut self.late_ready);
        ready.into_iter().map(|id| (id.clone(), self.late.get(&id).and_then(|l| l.class.clone()))).collect()
    }

    /// What the sources of these messages changed is stored: their marks go.
    pub fn late_done(&mut self, ids: &[String]) {
        self.forget_late(ids);
    }

    /// Fini classified these messages without their source, each as named, or could not
    /// sort them without it (`None`). The marks are saved before the classes are: a class
    /// without one would stay as it is. The caller names inbox mail only: the source of
    /// any other is not wanted until it is opened.
    pub fn classified_without_source(&mut self, classes: Vec<(String, Option<String>)>) {
        if self.raw.is_none() {
            return;
        }
        let mark = |(id, class): (String, Option<String>)| {
            let held = self.late.get(&id).cloned();
            if class.is_none() && held.is_some() {
                return None;
            }
            let at = match self.store.message(&self.account, &id) {
                Ok(m) => m.map(|m| m.internal_date_ms),
                Err(_) => Some(0),
            };
            let mark = held.or_else(|| Some(Late { at: at?, ..Default::default() }))?;
            Some((id, Late { class, ..mark }))
        };
        let marks: Vec<_> = classes.into_iter().filter_map(mark).collect();
        if let Err(e) = self.mark_late(marks) {
            tracing::warn!(account = %self.account.as_str(), error = ?e, "sync: not saved that a source is still to come");
        }
    }

    /// How many sources of inbox mail are still to come.
    pub fn sources_to_come(&self) -> usize {
        self.late.len()
    }

    fn mark_late(&mut self, marks: Vec<(String, Late)>) -> Result<(), ProviderError> {
        if marks.is_empty() {
            return Ok(());
        }
        let saved = marks.iter().map(|(id, l)| (format!("{LATE}{id}"), Some(serde_json::to_vec(l).expect("serialisable")))).collect();
        self.store.save_states(&self.account, saved).map_err(save_failed)?;
        self.late.extend(marks);
        Ok(())
    }

    fn forget_late(&mut self, ids: &[String]) {
        let marked: Vec<&String> = ids.iter().filter(|id| self.late.contains_key(*id)).collect();
        if marked.is_empty() {
            return;
        }
        let gone = marked.iter().map(|id| (format!("{LATE}{id}"), None)).collect();
        if let Err(e) = self.store.save_states(&self.account, gone) {
            // The next launch does it again, from the source that is here.
            tracing::warn!(account = %self.account.as_str(), error = %e, "sync: a mark that is done could not be removed");
        }
        for id in ids {
            self.late.remove(id);
            self.late_out.remove(id);
        }
        self.late_ready.retain(|id| !ids.contains(id));
    }

    /// Whether marked sources can be asked for now.
    fn late_waits(&self) -> bool {
        self.raw.is_some() && !self.late_paused && self.late.len() > self.late_out.len()
    }

    /// Messages the provider said are deleted for good since the last call.
    /// One that is only missing from the store is not among them.
    pub fn take_removed(&mut self) -> Vec<String> {
        std::mem::take(&mut self.removed)
    }

    /// Re-verify DKIM signatures and DMARC alignment of every newly synced message with
    /// `fini_mime::localauth::verify_at_sync`, asking `dns` for the TXT records **at sync
    /// time**, and store the result with the message (REQ-SEC-14, REQ-USR-10 (c)). Production
    /// passes `fini_mime::localauth::SystemTxtSource`; opening a message later reads the
    /// stored result and makes no lookup.
    pub fn with_local_auth(mut self, dns: SharedTxtSource) -> Self {
        self.local_auth = Some(dns);
        self
    }

    /// Operations the provider refused and the user has not been told of (oldest first).
    /// They are undone in the cache already.
    pub fn rejections(&self) -> Vec<RejectedOp> {
        let of = |e: OutboxEntry| e.queued.refused.map(|(status, message)| RejectedOp { seq: e.seq, op: e.queued.op, status, message });
        // None while the outbox can't be read: they stay in it and are told of later.
        self.store.outbox(&self.account).unwrap_or_default().into_iter().filter_map(of).collect()
    }

    /// [`AccountSync::rejections`], once the user has been told: they leave the outbox.
    pub fn take_rejections(&mut self) -> Vec<RejectedOp> {
        let told = self.rejections();
        if !told.is_empty() {
            if let Err(why) = self.store.rewrite_outbox(&self.account, told.iter().map(|r| (r.seq, None)).collect()) {
                tracing::warn!(account = %self.account.as_str(), %why, "sync: refused changes could not be taken out of the outbox");
            }
        }
        told
    }

    /// What waits for the provider, oldest first.
    pub fn waiting(&self) -> Read<Vec<OutboxEntry>> {
        Ok(self.store.outbox(&self.account)?.into_iter().filter(|e| e.queued.refused.is_none()).collect())
    }

    pub fn status(&self) -> &AccountStatus {
        &self.status
    }

    pub fn banner(&self) -> Option<Banner> {
        banner_for(&self.status.state, &self.display_name, &self.auth.client_id())
    }

    /// How often new mail is asked for: the chosen interval, whether the window is shown,
    /// hidden or closed (REQ-SET-21).
    pub fn poll_interval_ms(&self) -> u64 {
        self.poll_ms
    }

    /// Sets the chosen interval (fini-app passes `settings.general.poll_interval_ms()`).
    /// It counts from now on: a shorter one pulls the next question for new mail in, a
    /// longer one puts it off. What was asked for already is still asked.
    pub fn set_poll_interval_ms(&mut self, ms: u64) {
        let was = std::mem::replace(&mut self.poll_ms, ms.max(1_000));
        if was == self.poll_ms {
            return;
        }
        let next = self.clock.now_ms() + self.poll_ms;
        if self.next_poll_ms > 0 {
            self.next_poll_ms = if self.poll_ms < was { self.next_poll_ms.min(next) } else { next };
        }
        if self.status.state == SyncState::Ok {
            self.next_due_ms = self.next_due_ms.min(next);
            self.say_next();
        }
    }

    fn round_ms(&self) -> u64 {
        ROUND_MS.min(self.poll_ms)
    }

    /// What the status shows as the next sync: when new mail is asked for next, or when
    /// the next round comes while an account is not in order or still loads.
    fn say_next(&mut self) {
        let quiet = self.status.state == SyncState::Ok && self.next_due_ms < self.next_poll_ms && matches!(self.store.full_sync(&self.account), Ok(None)) && !self.late_waits();
        let next = if quiet { self.next_poll_ms } else { self.next_due_ms };
        self.status.next_due_ms = (next < NEVER_MS).then_some(next);
    }

    /// Whether the provider took a change after it was last asked what is new: its next
    /// answer can still have the labels from before.
    pub fn unread_since_send(&self) -> bool {
        self.unread_since_send
    }

    /// Builder form of [`AccountSync::set_poll_interval_ms`].
    pub fn with_poll_interval_ms(mut self, ms: u64) -> Self {
        self.set_poll_interval_ms(ms);
        self
    }

    pub fn next_due_ms(&self) -> u64 {
        self.next_due_ms
    }

    /// Makes the next `tick` run a cycle at once (Refresh, reconnect notification).
    pub fn poll_now(&mut self) {
        self.next_due_ms = 0;
        self.next_poll_ms = 0;
    }

    /// The person made a change that is in the outbox now. It goes out with the others
    /// made shortly after it, without waiting for the next round (D246).
    pub fn send_soon(&mut self) {
        let now = self.clock.now_ms();
        self.pressed = Some((self.pressed.map_or(now, |(first, _)| first), now));
    }

    /// Only an account in good order sends early: one that is offline, signed out or was
    /// refused keeps the time it waits.
    fn sends_now(&self, now: u64) -> bool {
        let due = self.pressed.is_some_and(|(first, last)| now >= last + SEND_AFTER_MS || now >= first + SEND_AT_LATEST_MS);
        due && self.status.state == SyncState::Ok
    }

    /// Sends the outbox between two rounds, and asks for no mail.
    async fn send(&mut self) {
        let round = self.next_due_ms;
        self.progressed = false;
        match with_priority(Priority::Interactive, self.flush_outbox()).await {
            // The round finds an outbox that can't be read, and says so (D254).
            Ok(()) | Err(ProviderError::Unreadable(_)) => {}
            Err(e) => {
                self.on_error(e, self.clock.now_ms());
                if self.status.state == SyncState::Offline {
                    // The round that was to come does not come later for this.
                    self.next_due_ms = self.next_due_ms.min(round);
                }
            }
        }
        self.refresh_pending();
        self.say_next();
    }

    fn refresh_pending(&mut self) {
        if let Ok(waiting) = self.waiting() {
            self.status.pending = waiting.len();
        }
    }

    // ---------------- local triage ----------------

    /// Applies label operations to the local cache at once and queues them for the
    /// provider (REQ-PLT-16). Works offline and in every auth state; nothing is dropped.
    /// Answers each operation's number in the outbox, or why the outbox does not have it:
    /// then nothing was changed.
    pub fn apply_local(&mut self, ops: Vec<LabelOp>) -> Vec<Result<u64, String>> {
        let seqs = ops.into_iter().map(|op| self.apply_one(op, |store, a, op| store.enqueue(a, op))).collect();
        self.refresh_pending();
        seqs
    }

    /// [`AccountSync::apply_local`] for one operation, which keeps `value` under
    /// `key` in the store together with it. An error: nothing was changed.
    pub fn apply_local_with(&mut self, op: LabelOp, key: &str, value: &[u8]) -> Result<u64, String> {
        let seq = self.apply_one(op, |store, a, op| store.enqueue_with(a, op, key, value))?;
        self.refresh_pending();
        Ok(seq)
    }

    fn apply_one(&mut self, op: LabelOp, enqueue: impl FnOnce(&dyn SyncStore, &AccountId, QueuedOp) -> Result<u64, String>) -> Result<u64, String> {
        let shape = self.provider.mailbox_shape();
        // The provider needs the ids and the labels only, so a change to a message that
        // can't be read is queued all the same. Its row follows when the history tells of
        // the change.
        let names = self.store.label_names(&self.account).ok();
        let read = |id: &String| self.store.message(&self.account, id).ok().flatten();
        let rows: Vec<MessageMeta> = if names.is_some() { op.message_ids.iter().filter_map(read).collect() } else { vec![] };
        let names = names.unwrap_or_default();
        let mut unchanged = vec![];
        for m in &rows {
            let same = op.add.iter().filter(|l| has_label(m, l, &names)).chain(op.remove.iter().filter(|l| !has_label(m, l, &names)));
            unchanged.extend(same.map(|l| (m.provider_message_id.clone(), l.clone())));
        }
        // Queued first: a quit in between leaves a change that is sent, not
        // a cache that says it was.
        let seq = enqueue(&*self.store, &self.account, QueuedOp { op: op.clone(), unchanged, refused: None })?;
        for mut m in rows {
            for l in &op.remove {
                take_label(&mut m, l, &names);
            }
            for l in &op.add {
                if shape == MailboxShape::Folder {
                    m.mailboxes = Memberships::new(shape);
                }
                let _ = m.mailboxes.insert(l.clone());
            }
            self.store.put_message(&self.account, m);
        }
        Ok(seq)
    }

    /// What waits for the provider of the labels `these` names, oldest first: each
    /// operation with only those labels.
    pub fn waiting_with(&self, these: impl Fn(&str) -> bool) -> Read<Vec<LabelOp>> {
        let names = self.store.label_names(&self.account)?;
        let is = |l: &String| these(names.get(l).unwrap_or(l));
        let part = |v: &[String]| v.iter().filter(|l| is(l)).cloned().collect::<Vec<_>>();
        let parts = self.waiting()?.into_iter().map(|e| e.queued.op).map(|op| LabelOp { add: part(&op.add), remove: part(&op.remove), message_ids: op.message_ids });
        Ok(parts.filter(|op| !op.add.is_empty() || !op.remove.is_empty()).collect())
    }

    /// Takes the labels `these` names out of what waits for the provider, and out of
    /// the local cache again, which then says what the provider has. An operation
    /// with nothing left goes away; the others keep their place.
    pub fn drop_waiting(&mut self, these: impl Fn(&str) -> bool) -> Result<(), String> {
        let text = |e: Unreadable| e.to_string();
        let names = self.store.label_names(&self.account).map_err(text)?;
        let waiting = self.waiting().map_err(text)?;
        let mut unread = vec![];
        for op in self.waiting_with(&these).map_err(text)?.iter().rev() {
            for id in &op.message_ids {
                let mut m = match self.store.message(&self.account, id) {
                    Ok(Some(m)) => m,
                    Ok(None) if self.not_here(id) => continue,
                    _ => {
                        unread.push(id.clone());
                        continue;
                    }
                };
                op.add.iter().for_each(|l| take_label(&mut m, l, &names));
                for l in &op.remove {
                    let _ = m.mailboxes.insert(l.clone());
                }
                if !self.store.put_message(&self.account, m) {
                    unread.push(id.clone());
                }
            }
        }
        let keep = |l: &String| !these(names.get(l).unwrap_or(l));
        let mut changes = vec![];
        self.ask_again(unread);
        for e in waiting {
            let mut op = e.queued.op.clone();
            op.add.retain(keep);
            op.remove.retain(keep);
            if op != e.queued.op {
                changes.push((e.seq, (!op.add.is_empty() || !op.remove.is_empty()).then_some(QueuedOp { op, ..e.queued })));
            }
        }
        self.names_may_be_left();
        self.store.rewrite_outbox(&self.account, changes)?;
        self.refresh_pending();
        Ok(())
    }

    /// Plans a core triage delta into provider operations, resolving label names to ids
    /// from the last mailbox listing (unknown names are looked up at replay).
    pub fn op_for_delta(&self, d: &fini_core::LabelDelta) -> LabelOp {
        // Names that can't be read: the change goes by name, which replay resolves.
        let names = self.store.label_names(&self.account).unwrap_or_default();
        let by_name: HashMap<&str, &str> = names.iter().map(|(id, n)| (n.as_str(), id.as_str())).collect();
        let resolve = |l: &fini_core::Label| {
            let n = l.name();
            by_name.get(n.as_str()).map(|s| s.to_string()).unwrap_or(n)
        };
        LabelOp {
            message_ids: vec![d.message.0.clone()],
            add: d.add.iter().map(resolve).collect(),
            remove: d.remove.iter().map(resolve).collect(),
        }
    }

    /// The cached messages currently in `INBOX` (a read view served from the cache).
    pub fn inbox(&self) -> Vec<MessageMeta> {
        let mut v: Vec<_> =
            self.store.messages(&self.account).unwrap_or_default().messages.into_iter().filter(|m| m.mailboxes.contains("INBOX")).collect();
        v.sort_by(|a, b| b.internal_date_ms.cmp(&a.internal_date_ms));
        v
    }

    pub fn send_as(&self) -> Vec<SendAsAlias> {
        self.store.send_as(&self.account).unwrap_or_default().0
    }

    // ---------------- the cycle ----------------

    /// Runs a cycle if one is due. Returns whether it ran.
    pub async fn tick(&mut self) -> bool {
        self.delete_gone();
        let now = self.clock.now_ms();
        if now < self.next_due_ms || !self.status.state.allows_network() {
            if self.sends_now(now) {
                self.send().await;
            }
            with_priority(Priority::Backfill, self.look_up_unlisted()).await;
            return false;
        }
        let started = now;
        self.progressed = false;
        self.asked = false;
        // What the user waits for goes ahead of all this (REQ-PRV-39).
        let before = self.status.state.clone();
        let result = with_priority(Priority::Sync, self.cycle()).await;
        let now = self.clock.now_ms();
        match result {
            Ok(()) => {
                self.backoff.reset();
                self.unreadable_told = false;
                self.unread_rounds = 0;
                self.look_up_paused = false;
                if !self.unlisted.is_empty() {
                    self.save_unlisted();
                }
                self.status.catching_up = false;
                // A full sync still going, or sources still to come, carry on at the next tick.
                let more = matches!(self.store.full_sync(&self.account), Ok(Some(_))) || self.late_waits();
                let poll = match self.next_poll_ms.saturating_sub(now) {
                    0 => self.poll_ms,
                    ms => ms,
                };
                self.next_due_ms = if more { now } else { now + self.round_ms().min(poll) };
                // A round that asked for no mail says nothing about how current it is.
                if self.asked {
                    self.status.last_ok_ms = Some(now);
                }
            }
            Err(ProviderError::Unreadable(why)) => self.not_read(&why, before, now),
            Err(e) => self.on_error(e, now),
        }
        self.refresh_pending();
        self.say_next();
        // One line per cycle, so the log and the Sync Activity window show sync working,
        // not only failing (0.1.5 logged nothing while it worked).
        let full = self.store.full_sync(&self.account).ok().flatten().map(|p| p.messages_fetched);
        // Gmail calls and quota units in the last minute (REQ-PRV-39), for the log and
        // the Sync Activity window.
        let usage = self.provider.api_usage();
        tracing::info!(
            account = %self.account.as_str(),
            state = ?self.status.state,
            ms = now.saturating_sub(started),
            asked_for_mail = self.asked,
            pending = self.status.pending,
            set_aside = self.status.set_aside,
            full_sync_fetched = ?full,
            first_sync = ?self.status.first_sync,
            sources_to_come = self.late.len(),
            api_calls_min = usage.map(|u| u.calls),
            api_units_min = usage.map(|u| u.units),
            next_in_s = self.next_due_ms.saturating_sub(now) / 1000,
            "sync: cycle"
        );
        true
    }

    async fn cycle(&mut self) -> Result<(), ProviderError> {
        if matches!(self.status.state, SyncState::Offline | SyncState::Error { .. } | SyncState::Stopped { .. }) {
            self.status.state = SyncState::Syncing;
        }
        self.read_lists()?;
        // They are a copy of the provider's: what can't be read here is asked for.
        if self.store.label_names(&self.account).is_err() {
            self.refresh_labels().await?;
        }
        self.check_names();
        with_priority(Priority::Interactive, self.flush_outbox()).await?;
        self.fetch_owed().await?;
        self.room_to_save().await?;
        let budget = self.fetch_per_cycle.saturating_mul(WITH_SOURCE);
        let backfilling = |p: &Option<FullSyncProgress>| p.as_ref().is_some_and(|p| p.reason == FullSyncReason::Initial && p.phase.in_background());
        let mut fetched = 0;
        let progress = self.store.full_sync(&self.account)?;
        if !backfilling(&progress) {
            match progress {
                Some(_) => {
                    fetched = self.full_sync_step(budget).await?;
                    self.asked = true;
                }
                None if self.store.cursor(&self.account)?.is_none() => {
                    fetched = self.full_sync_step(budget).await?;
                    self.asked = true;
                }
                // New mail is asked for as often as the user chose. The rounds between do
                // the rest, also sources that were put off after an error.
                None if self.clock.now_ms() < self.next_poll_ms => self.late_paused = false,
                None => {
                    let resync = self.incremental().await?;
                    (self.asked, self.unread_since_send) = (true, false);
                    self.next_poll_ms = if resync { 0 } else { self.clock.now_ms() + self.poll_interval_ms() };
                    self.late_paused = false;
                }
            }
        }
        // A first sync's backfill: new mail first (history.list, interactive), then one
        // slice of old mail at backfill priority (REQ-PRV-42).
        if backfilling(&self.store.full_sync(&self.account)?) && fetched < budget {
            // A first sync saved before phases existed resumes here with no cursor: take
            // the one it started from, so new mail polls while it backfills.
            if self.store.cursor(&self.account)?.is_none() {
                if let Some(p) = self.store.full_sync(&self.account)? {
                    self.store.set_cursor(&self.account, Some(p.cursor_at_start));
                }
            }
            let now = self.clock.now_ms();
            if now >= self.next_poll_ms && self.store.cursor(&self.account)?.is_some() {
                let resync = self.incremental().await?;
                (self.asked, self.unread_since_send) = (true, false);
                self.next_poll_ms = if resync { 0 } else { now + self.poll_interval_ms() };
            }
            if backfilling(&self.store.full_sync(&self.account)?) {
                with_priority(Priority::Backfill, self.full_sync_step(budget - fetched)).await?;
            }
        }
        self.status.first_sync = self.store.full_sync(&self.account)?.as_ref().and_then(first_sync_progress);
        let now = self.clock.now_ms();
        // A list that can't be read is fetched anew.
        let (_, at) = self.store.send_as(&self.account).unwrap_or_default();
        if at.is_none_or(|t| now.saturating_sub(t) >= SEND_AS_REFRESH_MS) {
            self.refresh_send_as().await?;
        }
        match self.store.full_sync(&self.account)? {
            None => self.status.state = SyncState::Ok,
            // Backfilling: new mail is current; the progress line says the rest.
            Some(p) if p.reason == FullSyncReason::Initial && p.phase.in_background() => self.status.state = SyncState::Ok,
            Some(_) => {}
        }
        if self.store.full_sync(&self.account)?.is_none() && self.late_waits() {
            with_priority(Priority::Backfill, self.late_step()).await?;
        }
        Ok(())
    }

    /// A round ended because this Mac could not read what it has saved. One bad moment
    /// shows nothing; the second in a row does, until a round works (D254).
    fn not_read(&mut self, why: &str, before: SyncState, now: u64) {
        if !std::mem::replace(&mut self.unreadable_told, true) {
            tracing::error!(account = %self.account.as_str(), error = %why, "sync: round ended; tried again at every round, said once");
        }
        self.unread_rounds += 1;
        self.status.state = if self.unread_rounds > 1 { SyncState::Stopped { address: self.address.clone() } } else { before };
        self.next_due_ms = now + self.round_ms();
    }

    fn on_error(&mut self, e: ProviderError, now: u64) {
        self.unread_rounds = 0;
        // Every sync failure reaches the log (REQ-PLT-23); the banner alone hid the cause.
        tracing::warn!(account = %self.account.as_str(), error = ?e, "sync: cycle failed");
        match e {
            ProviderError::Auth(f) => {
                let hint = likely_testing_expiry(now / 1000, self.auth.refresh_issued_at(), self.auth.refresh_token_expires_in());
                self.status.state = state_for_auth_failure(&f, hint);
                self.status.catching_up = false;
            }
            ProviderError::RateLimited { retry_after_ms } => {
                self.status.catching_up = true;
                if !matches!(self.status.state, SyncState::FullResync { .. }) {
                    self.status.state = SyncState::Syncing;
                }
                // A cycle that got somewhere is not another refusal in a row.
                if self.progressed {
                    self.backoff.reset();
                }
                let wait = self.backoff.next_delay(retry_after_ms);
                self.status.short_wait = wait <= SHORT_WAIT_MS;
                self.next_due_ms = now + wait;
            }
            ProviderError::Offline(_) => {
                self.status.state = SyncState::Offline;
                self.try_again_at(now + self.round_ms());
            }
            ProviderError::CursorExpired | ProviderError::NotFound => {
                // Handled inside the cycle; reaching here means a retry is due.
                self.try_again_at(now + self.round_ms());
            }
            ProviderError::Http { status, message } => {
                self.status.state = SyncState::Error { reason: format!("{status} {message}") };
                let wait = self.backoff.next_delay(None).max(self.round_ms());
                self.try_again_at(now + wait);
            }
            ProviderError::Protocol(m) | ProviderError::Unreadable(m) => {
                self.status.state = SyncState::Error { reason: m };
                let wait = self.backoff.next_delay(None).max(self.round_ms());
                self.try_again_at(now + wait);
            }
        }
    }

    /// The next round comes at `at` and asks for new mail, whatever interval was chosen:
    /// only an answer shows that the trouble is over.
    fn try_again_at(&mut self, at: u64) {
        self.next_due_ms = at;
        self.next_poll_ms = 0;
    }

    /// Replays the outbox in order. Consecutive identical operations go out as one bulk
    /// call (Gmail: `batchModify`, 1,000 ids each). An entry the provider has answered is
    /// settled at once, also when the ones after it have to wait; the others stay. Label
    /// operations are idempotent, so asking again after a quit in between is safe.
    async fn flush_outbox(&mut self) -> Result<(), ProviderError> {
        self.pressed = None;
        let entries = self.waiting()?;
        let (mut accepted, mut refused) = (HashSet::new(), BTreeMap::new());
        let asked = self.ask(&entries, &mut accepted, &mut refused).await;
        self.settle(&entries, &accepted, &refused)?;
        self.refresh_pending();
        asked
    }

    /// Asks the provider for each of `entries`, and notes by number what it answered. An
    /// error leaves the rest unanswered.
    async fn ask(&mut self, entries: &[OutboxEntry], accepted: &mut HashSet<u64>, refused: &mut BTreeMap<u64, (u16, String)>) -> Result<(), ProviderError> {
        // Resolve label names one operation at a time: a label Gmail refuses to create
        // (a permanent 4xx) sets that operation aside, like any other rejection. It must
        // not fail the cycle, or the same refusal repeats every cycle and no mail ever
        // syncs again (Patrick's 0.1.2: "Gmail returned an error (400)" forever).
        let mut originals = Vec::with_capacity(entries.len());
        let mut ops = Vec::with_capacity(entries.len());
        // A label Gmail refused once in this cycle is not asked for again: every change
        // that needs it is set aside at once. Patrick's 0.1.4 queue paid a label list and
        // a refused create per change, ~1.5 s each, before any mail was fetched.
        let mut labels: HashMap<String, (u16, String)> = HashMap::new();
        let mut listed = false;
        for e in entries {
            let original = &e.queued.op;
            // To take off a label that is gone is no failure.
            let taken_off = original.remove.iter().filter(|l| labels.get(*l).is_some_and(|(status, _)| *status != 404));
            if let Some(why) = original.add.iter().chain(taken_off).find_map(|l| labels.get(l)) {
                refused.insert(e.seq, why.clone());
                continue;
            }
            let mut op = vec![original.clone()];
            match self.resolve_label_names(&mut op, &mut listed).await {
                // Its only label is gone: nothing is left to ask for.
                Ok(()) if op[0].add.is_empty() && op[0].remove.is_empty() => {
                    accepted.insert(e.seq);
                }
                Ok(()) => {
                    originals.push(e);
                    ops.extend(op);
                }
                Err((label, e2)) => match is_rejection(&e2) {
                    Some((status, message)) => {
                        tracing::warn!(account = %self.account.as_str(), %label, status, %message, "sync: label refused, changes needing it set aside");
                        labels.insert(label, (status, message.clone()));
                        refused.insert(e.seq, (status, message));
                    }
                    None => return Err(e2),
                },
            }
        }
        if !labels.is_empty() {
            tracing::warn!(account = %self.account.as_str(), set_aside = refused.len(), of = entries.len(), labels = ?labels.keys().collect::<Vec<_>>(), "sync: outbox flushed with refusals");
        }
        if ops.is_empty() {
            return Ok(());
        }
        match self.provider.apply_label_ops(&ops).await {
            Ok(()) => accepted.extend(originals.iter().map(|e| e.seq)),
            Err(e) if is_rejection(&e).is_some() => {
                // Something in the batch was refused: replay one at a time, in order, to find
                // which.
                for (op, e) in ops.iter().zip(originals) {
                    match self.provider.apply_label_ops(std::slice::from_ref(op)).await {
                        Ok(()) => {
                            accepted.insert(e.seq);
                        }
                        Err(why) => match is_rejection(&why) {
                            Some((status, message)) => {
                                let original = &e.queued.op;
                                tracing::warn!(
                                    account = %self.account.as_str(),
                                    status,
                                    %message,
                                    messages = original.message_ids.len(),
                                    add = ?original.add,
                                    remove = ?original.remove,
                                    "sync: change refused, set aside"
                                );
                                refused.insert(e.seq, (status, message));
                            }
                            None => return Err(why),
                        },
                    }
                }
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    /// Accepted entries leave the outbox. A refused one is undone in the cache and marked;
    /// it leaves when the user has been told (REQ-TRI-24). The cache comes first: a quit in
    /// between asks again, and what the messages had before is still known. All this is
    /// before the history is read, so that a change made elsewhere holds.
    fn settle(&mut self, entries: &[OutboxEntry], accepted: &HashSet<u64>, refused: &BTreeMap<u64, (u16, String)>) -> Result<(), ProviderError> {
        // One line per change the provider took, the other half of fini-app's
        // "triage: change queued": a change queued and never accepted shows in the log.
        for op in entries.iter().filter(|e| accepted.contains(&e.seq)).map(|e| &e.queued.op) {
            tracing::info!(account = %self.account.as_str(), messages = op.message_ids.len(), add = ?op.add, remove = ?op.remove, "sync: change accepted");
        }
        let mut changes: Vec<(u64, Option<QueuedOp>)> = accepted.iter().map(|seq| (*seq, None)).collect();
        if !refused.is_empty() {
            let (undone, unread) = self.undo_refused(entries, accepted, refused)?;
            changes.extend(undone);
            self.ask_again(unread);
            self.names_may_be_left();
        }
        if !changes.is_empty() {
            self.store.rewrite_outbox(&self.account, changes).map_err(|why| ProviderError::Protocol(format!("could not save the outbox: {why}")))?;
        }
        self.status.set_aside += refused.len();
        self.unread_since_send |= !accepted.is_empty();
        Ok(())
    }

    /// Gives the cached messages of refused entries, for each label in them, what the last
    /// other change in `entries` made of it, or else what the message had before the first.
    /// Answers the refused entries, marked, and those still waiting whose
    /// [`QueuedOp::unchanged`] is different without the refused ones; and the messages that
    /// can't be read.
    fn undo_refused(&self, entries: &[OutboxEntry], accepted: &HashSet<u64>, refused: &BTreeMap<u64, (u16, String)>) -> Read<(Vec<(u64, Option<QueuedOp>)>, Vec<String>)> {
        struct Now<'a> {
            label: &'a str,
            has: bool,
            refused: bool,
        }
        let names = self.store.label_names(&self.account)?;
        let ids: HashSet<&String> = entries.iter().filter(|e| refused.contains_key(&e.seq)).flat_map(|e| &e.queued.op.message_ids).collect();
        // By message and label name.
        let mut now: HashMap<(&str, &str), Now> = HashMap::new();
        let mut changes = vec![];
        for e in entries {
            let QueuedOp { op, unchanged, .. } = &e.queued;
            let why = refused.get(&e.seq);
            let was: HashSet<&(String, String)> = unchanged.iter().collect();
            let mut is = vec![];
            for id in op.message_ids.iter().filter(|id| ids.contains(id)) {
                for (l, adds) in op.remove.iter().map(|l| (l, false)).chain(op.add.iter().map(|l| (l, true))) {
                    let pair = (id.clone(), l.clone());
                    let before = adds == was.contains(&pair);
                    let n = now.entry((id, names.get(l).unwrap_or(l))).or_insert(Now { label: l, has: before, refused: false });
                    if why.is_some() {
                        n.refused = true;
                        continue;
                    }
                    if n.has == adds {
                        is.push(pair);
                    }
                    n.has = adds;
                }
            }
            if why.is_some() {
                changes.push((e.seq, Some(QueuedOp { refused: why.cloned(), ..e.queued.clone() })));
            } else if !accepted.contains(&e.seq) {
                is.extend(unchanged.iter().filter(|(id, _)| !ids.contains(id)).cloned());
                if is.iter().collect::<HashSet<_>>() != was {
                    changes.push((e.seq, Some(QueuedOp { unchanged: is, ..e.queued.clone() })));
                }
            }
        }
        let mut unread = vec![];
        let mut rows: BTreeMap<&str, Vec<Now>> = BTreeMap::new();
        for ((id, _), n) in now {
            if n.refused {
                rows.entry(id).or_default().push(n);
            }
        }
        for (id, labels) in rows {
            let mut m = match self.store.message(&self.account, id) {
                Ok(Some(m)) => m,
                Ok(None) => continue,
                Err(_) => {
                    unread.push(id.to_string());
                    continue;
                }
            };
            for n in labels {
                match (n.has, has_label(&m, n.label, &names)) {
                    (true, false) => {
                        let _ = m.mailboxes.insert(n.label.to_string());
                    }
                    (false, true) => take_label(&mut m, n.label, &names),
                    _ => {}
                }
            }
            if !self.store.put_message(&self.account, m) {
                unread.push(id.to_string());
            }
        }
        Ok((changes, unread))
    }

    /// REQ-SEC-14 and REQ-PRV-40: fetch the source of each inbox message just synced,
    /// once, keep it in the raw cache, and verify DKIM/DMARC from it. Mail outside the
    /// inbox is not fetched here (its list row needs metadata only); its source comes when
    /// it is opened. A source already cached is read, not fetched; a message already
    /// verified is not verified again. A failed fetch leaves the message unverified;
    /// the caller gets it back with its error.
    async fn fetch_sources(&mut self, metas: &[MessageMeta]) -> Vec<(String, ProviderError)> {
        if self.local_auth.is_none() && self.raw.is_none() {
            return vec![];
        }
        let dns = self.local_auth.clone();
        let mut work: Vec<(String, bool, Option<Vec<u8>>)> = vec![];
        for m in metas.iter().filter(|m| m.mailboxes.contains("INBOX")) {
            let id = &m.provider_message_id;
            let verify = dns.is_some() && !matches!(self.store.local_auth(&self.account, id), Ok(Some(_)));
            let cached = self.raw.as_ref().and_then(|c| c.get(&self.account, id));
            let want_cache = self.raw.is_some() && cached.is_none();
            if verify || want_cache {
                work.push((id.clone(), verify, cached));
            }
        }
        if work.is_empty() {
            return vec![];
        }
        let provider = self.provider.clone();
        let (cache, account) = (self.raw.clone(), self.account.clone());
        let fetched: Vec<(String, bool, Result<Vec<u8>, ProviderError>)> = futures::stream::iter(work)
            .map(|(id, verify, cached)| {
                let (p, cache, account) = (provider.clone(), cache.clone(), account.clone());
                async move {
                    // The user may have opened it while it waited here.
                    let raw = match cached.or_else(|| cache.and_then(|c| c.get(&account, &id))) {
                        Some(r) => Ok(r),
                        None => p.get_raw(&id).await,
                    };
                    (id, verify, raw)
                }
            })
            .buffered(SOURCE_CONCURRENCY)
            .collect()
            .await;
        let mut checks = vec![];
        let mut missing = vec![];
        for (id, verify, raw) in fetched {
            let raw = match raw {
                Ok(raw) => raw,
                Err(e) => {
                    missing.push((id, e));
                    continue;
                }
            };
            self.progressed = true;
            if let Some(c) = &self.raw {
                if !c.contains(&self.account, &id) {
                    c.put(&self.account, &id, &raw);
                }
            }
            if let (true, Some(dns)) = (verify, dns.clone()) {
                checks.push(async move {
                    let verified = tokio::task::spawn_blocking(move || fini_core::guard::caught_now(|| fini_mime::localauth::verify_at_sync(&raw, &*dns))).await;
                    (id, verified)
                });
            }
        }
        // Several at a time, each stored when done: one with slow domains does
        // not hold up the others.
        let mut checks = futures::stream::iter(checks).buffer_unordered(SOURCE_CONCURRENCY);
        while let Some((id, verified)) = checks.next().await {
            match verified {
                Ok(Ok(result)) => self.store.set_local_auth(&self.account, &id, &result),
                // It stays unverified.
                Ok(Err(place)) => tracing::warn!(account = %self.account.as_str(), %place, "sync: a message's sender could not be checked"),
                Err(_) => {}
            }
        }
        missing
    }

    /// Fetches the sources of inbox mail that is to be classified with them. One that did
    /// not come is marked; one the provider was too busy for is owed too, and asked for
    /// again before its message is classified: the error says so.
    async fn need_sources(&mut self, metas: &[MessageMeta]) -> Result<(), ProviderError> {
        let missing = self.fetch_sources(metas).await;
        if self.raw.is_some() {
            let at: HashMap<&str, i64> = metas.iter().map(|m| (m.provider_message_id.as_str(), m.internal_date_ms)).collect();
            let new = missing.iter().filter(|(id, _)| !self.late.contains_key(id));
            let marks = new.map(|(id, _)| (id.clone(), Late { at: at[id.as_str()], ..Default::default() })).collect();
            self.mark_late(marks)?;
        }
        let mut busy = None;
        for (id, e) in missing {
            if matches!(e, ProviderError::RateLimited { .. }) {
                self.owed.push(id);
                busy = Some(e);
            }
        }
        busy.map_or(Ok(()), Err)
    }

    /// Fetches some of the sources still to come, newest first. Mail that left the inbox
    /// meanwhile is not asked for; mail the user opened has its source already.
    async fn late_step(&mut self) -> Result<(), ProviderError> {
        // These run in the ticks between two polls, and here one follows on the other.
        self.look_up_unlisted().await;
        let started = self.clock.now_ms();
        let mut left = self.fetch_per_cycle as usize;
        while left > 0 && self.late_waits() && self.clock.now_ms().saturating_sub(started) < CYCLE_MS {
            let mut next: Vec<(i64, String)> = self.late.iter().filter(|(id, _)| !self.late_out.contains(*id)).map(|(id, l)| (l.at, id.clone())).collect();
            next.sort_unstable_by(|a, b| b.cmp(a));
            // Half a cycle's at a time, to look at the clock in between.
            next.truncate(left.min((self.fetch_per_cycle as usize).div_ceil(2)));
            left -= next.len();
            let (mut metas, mut gone) = (vec![], vec![]);
            for (_, id) in next {
                match self.store.message(&self.account, &id) {
                    Ok(Some(m)) if m.mailboxes.contains("INBOX") => metas.push(m),
                    Ok(_) => gone.push(id),
                    // Its mark stays for the next launch.
                    Err(_) => {
                        self.late_out.insert(id);
                    }
                }
            }
            let missing = self.fetch_sources(&metas).await;
            let here = metas.into_iter().map(|m| m.provider_message_id).filter(|id| !missing.iter().any(|(m, _)| m == id));
            for id in here {
                self.late_out.insert(id.clone());
                self.late_ready.push(id);
            }
            let (mut again, mut stop) = (vec![], None);
            for (id, e) in missing {
                match e {
                    ProviderError::NotFound => gone.push(id),
                    ProviderError::Http { .. } | ProviderError::Protocol(_) => {
                        let mark = self.late[&id].clone();
                        tracing::warn!(account = %self.account.as_str(), error = ?e, tries = mark.tries + 1, "sync: a source still to come failed");
                        self.late_paused = true;
                        match mark.tries + 1 < LATE_TRIES {
                            true => again.push((id, Late { tries: mark.tries + 1, ..mark })),
                            false => gone.push(id),
                        }
                    }
                    e => stop = Some(e),
                }
            }
            self.forget_late(&gone);
            self.mark_late(again)?;
            stop.map_or(Ok(()), Err)?;
        }
        Ok(())
    }

    /// Asks again for the sources the provider was too busy to send.
    async fn fetch_owed(&mut self) -> Result<(), ProviderError> {
        if self.owed.is_empty() {
            return Ok(());
        }
        let (mut metas, mut unread) = (vec![], vec![]);
        for id in std::mem::take(&mut self.owed) {
            match self.store.message(&self.account, &id) {
                Ok(m) => metas.extend(m),
                Err(_) => unread.push(id),
            }
        }
        let r = self.need_sources(&metas).await;
        self.owed.extend(unread);
        r
    }

    /// Fetches metadata and stores each message that came, whatever became of the others.
    /// Returns the answered ids, the messages, and the first error. With `later`, the
    /// inbox mail among them is marked: its sources come last.
    async fn fetch_metas(&mut self, ids: &[String], later: bool) -> (HashSet<String>, Vec<MessageMeta>, Option<ProviderError>) {
        let (kept, err) = self.provider.get_messages_kept(ids).await;
        let answered: HashSet<String> = kept.iter().map(|(id, _)| id.clone()).collect();
        let metas: Vec<MessageMeta> = kept.into_iter().filter_map(|(_, m)| m).collect();
        if later && self.raw.is_some() {
            let inbox = metas.iter().filter(|m| m.mailboxes.contains("INBOX"));
            let marks = inbox.map(|m| (m.provider_message_id.clone(), Late { at: m.internal_date_ms, ..Default::default() })).collect();
            if let Err(e) = self.mark_late(marks) {
                return (HashSet::new(), vec![], Some(e));
            }
        }
        self.progressed |= !answered.is_empty();
        for meta in &metas {
            self.keep_fetched(meta.clone());
        }
        self.arrived.extend(metas.iter().map(|m| m.provider_message_id.clone()));
        (answered, metas, err)
    }

    /// The same with each message's source, in one call where the provider can. The row is
    /// stored first, then the source.
    async fn fetch_whole(&mut self, ids: &[String]) -> (HashSet<String>, Vec<MessageMeta>, Option<ProviderError>) {
        let Some(cache) = self.raw.clone() else { return self.fetch_metas(ids, false).await };
        let (mut answered, mut metas) = (HashSet::new(), vec![]);
        // A few at a time: their sources are in memory together.
        for ids in ids.chunks(FETCH_PER_CYCLE as usize) {
            let (kept, err) = self.provider.get_whole_kept(ids).await;
            self.progressed |= !kept.is_empty();
            for (id, got) in kept {
                if let Some((meta, raw)) = got {
                    self.keep_fetched(meta.clone());
                    self.arrived.push(id.clone());
                    if let Some(raw) = raw {
                        cache.put(&self.account, &id, &raw);
                    }
                    metas.push(meta);
                }
                answered.insert(id);
            }
            if err.is_some() {
                return (answered, metas, err);
            }
        }
        (answered, metas, None)
    }

    /// Rows that hold a label's name, whose id is known by now, get the id: rows of
    /// earlier versions, and those a refused or dropped change left. It reads every row,
    /// so it is marked as done, but not while a row holds a name whose id is not known.
    /// From then on a change that writes a name gives the row the id when it is sent
    /// (`resolve_label_names`), or ends in `names_may_be_left`.
    fn check_names(&mut self) {
        if std::mem::replace(&mut self.names_checked, true) {
            return;
        }
        let (Ok(names), Ok(all)) = (self.store.label_names(&self.account), self.store.messages(&self.account)) else {
            self.names_checked = false;
            return;
        };
        // What can't be read may hold a name: the next launch looks again.
        let mut left = all.incomplete;
        for mut m in all.messages {
            if names_to_ids(&mut m, &names) {
                left |= !self.store.put_message(&self.account, m.clone());
            }
            left |= name_left(&m, &names);
        }
        if !left {
            self.mark_names_checked(Some(vec![1]));
        }
    }

    /// A change was refused or dropped, so its name may stay in a row: the next pass looks
    /// through the rows again, or the next launch.
    fn names_may_be_left(&mut self) {
        if std::mem::take(&mut self.names_checked) {
            self.mark_names_checked(None);
        }
    }

    fn mark_names_checked(&self, mark: Option<Vec<u8>>) {
        if let Err(e) = self.store.save_states(&self.account, vec![(NAMES_CHECKED.into(), mark)]) {
            tracing::warn!(account = %self.account.as_str(), error = %e, "sync: whether the rows were checked could not be saved");
        }
    }

    /// Replace label names with Gmail ids, in the operations and in the rows of their
    /// messages. A label of Fini's own that does not exist yet is made. Any other label is
    /// the person's, and is never made: one that Gmail no longer has is refused when it is
    /// to be added, and there is nothing to take off when it is to be removed (D229).
    /// So Gmail's labels are read before a change with one goes out; `listed` says whether
    /// they were already.
    /// On failure, names the label that failed.
    async fn resolve_label_names(&mut self, ops: &mut [LabelOp], listed: &mut bool) -> Result<(), (String, ProviderError)> {
        let system = |l: &str| SYSTEM_LABELS.contains(&l) || l.starts_with("CATEGORY_");
        let unread = |e: Unreadable| (String::new(), ProviderError::from(e));
        let mut names = self.store.label_names(&self.account).map_err(unread)?;
        let theirs = ops.iter().flat_map(|op| op.add.iter().chain(&op.remove)).find(|l| !system(l) && !is_fini_name(names.get(*l).unwrap_or(l))).cloned();
        if let Some(l) = theirs.filter(|_| !*listed) {
            self.refresh_labels().await.map_err(|e| (l, e))?;
            *listed = true;
            names = self.store.label_names(&self.account).map_err(unread)?;
        }
        // Name to id, of the names found or made here.
        let mut found: HashMap<String, String> = HashMap::new();
        for op in ops.iter_mut() {
            for (labels, adds) in [(&mut op.add, true), (&mut op.remove, false)] {
                for l in std::mem::take(labels) {
                    let id = if system(&l) || names.contains_key(&l) {
                        Some(l)
                    } else if let Some(id) = found.get(&l) {
                        Some(id.clone())
                    } else {
                        let id = if is_fini_name(&l) {
                            Some(self.provider.ensure_label(&l).await.map_err(|e| (l.clone(), e))?)
                        } else {
                            names.iter().find(|(_, n)| **n == l).map(|(id, _)| id.clone())
                        };
                        match id {
                            Some(id) => {
                                found.insert(l, id.clone());
                                Some(id)
                            }
                            None if adds => return Err((l, ProviderError::NotFound)),
                            None => None,
                        }
                    };
                    labels.extend(id);
                }
            }
        }
        if !found.is_empty() {
            names.extend(found.into_iter().map(|(n, id)| (id, n)));
            let mut unread = vec![];
            for id in ops.iter().flat_map(|op| &op.message_ids) {
                match self.store.message(&self.account, id) {
                    Ok(Some(mut m)) => {
                        if names_to_ids(&mut m, &names) && !self.store.put_message(&self.account, m) {
                            unread.push(id.clone());
                        }
                    }
                    Ok(None) => {}
                    Err(_) => unread.push(id.clone()),
                }
            }
            self.ask_again(unread);
            self.store.set_label_names(&self.account, names);
        }
        Ok(())
    }

    /// Reads the account's labels from Gmail.
    pub async fn refresh_labels(&mut self) -> Result<(), ProviderError> {
        let boxes = self.provider.list_mailboxes().await?;
        self.store
            .set_label_names(&self.account, boxes.into_iter().map(|b| (b.provider_mailbox_id, b.name)).collect());
        Ok(())
    }

    /// One step of a full sync: up to `pages_per_cycle` pages, and no more pages once
    /// `fetch_per_cycle` messages were fetched, saving progress after each. Messages
    /// already cached are not downloaded again (REQ-PRV-42).
    async fn full_sync_step(&mut self, budget: u32) -> Result<u32, ProviderError> {
        let mut progress = match self.store.full_sync(&self.account)? {
            Some(p) => p,
            None => {
                let reason = if self.store.cursor(&self.account)?.is_some() {
                    FullSyncReason::CursorExpired
                } else {
                    FullSyncReason::Initial
                };
                self.begin_full_sync(reason).await?
            }
        };
        self.status.state = full_sync_state(&progress);
        let mut pages = 0;
        let mut fetched = 0u32;
        let (clock, started) = (self.clock.clone(), self.clock.now_ms());
        let over = |fetched: u32| fetched >= budget || clock.now_ms().saturating_sub(started) >= CYCLE_MS;
        loop {
            let initial = progress.reason == FullSyncReason::Initial;
            let size = match (initial, progress.phase) {
                (false, _) => RESYNC_PAGE,
                (true, p) if p.in_background() => BACKFILL_PAGE,
                (true, _) => PRIORITY_PAGE,
            };
            let here = |l: &Listing| l.phase == progress.phase && l.token == progress.next_page_token;
            let mut listing = match self.listing.take().filter(here) {
                Some(l) => l,
                None => {
                    let query = if initial { progress.phase.query() } else { None };
                    let page = self.provider.list_messages_matching(query, progress.next_page_token.as_deref(), size).await?;
                    // After an expired cursor, cached messages may have changed labels in the
                    // gap: refetch their metadata (never bodies). An initial sync fetches only
                    // new ones.
                    let refetch_cached = !initial;
                    let mut uncached: HashSet<String> = HashSet::new();
                    let mut left = VecDeque::new();
                    for id in page.items.iter().map(|r| &r.provider_message_id) {
                        let held = self.store.held(&self.account, id)?;
                        if !held {
                            uncached.insert(id.clone());
                        }
                        if refetch_cached || !held {
                            left.push_back(id.clone());
                        }
                    }
                    Listing { phase: progress.phase, token: progress.next_page_token.clone(), page, left, uncached }
                }
            };
            let whole = initial && progress.phase.with_source();
            let later = initial && progress.phase.in_background();
            let each = if whole { WITH_SOURCE } else { 1 };
            // Half a budget at a time, to look at the clock in between.
            let n = listing.left.len().min((budget - fetched).min(budget.div_ceil(2)).div_ceil(each) as usize);
            let missing: Vec<String> = listing.left.iter().take(n).cloned().collect();
            if !missing.is_empty() {
                let (answered, metas, mut err) = if whole { self.fetch_whole(&missing).await } else { self.fetch_metas(&missing, later).await };
                listing.left.retain(|id| !answered.contains(id));
                // New mail found by a full sync rather than history.list: mail a resync
                // finds for the first time arrived in the gap, and mail dated after a first
                // sync began arrived during it. Either is screened and may notify.
                for m in &metas {
                    let id = &m.provider_message_id;
                    let gap = !initial && listing.uncached.contains(id);
                    let during = initial && progress.started_ms.is_some_and(|t| m.internal_date_ms >= 0 && m.internal_date_ms as u64 >= t);
                    if gap || during {
                        self.new_mail.push(id.clone());
                    }
                }
                // What loads in the background gets its sources when all rows are in.
                if !later {
                    err = self.need_sources(&metas).await.err().or(err);
                }
                // After the new mail is noted: what is saved of it is held at the next round.
                if let Err(e) = self.list_unsaved() {
                    return Err(err.unwrap_or(e));
                }
                progress.messages_fetched += answered.len() as u32;
                fetched = fetched.saturating_add((answered.len() as u32).saturating_mul(each));
                if err.is_some() || !listing.left.is_empty() {
                    // The page goes on from here: now, at the next tick or after the wait.
                    self.listing = Some(listing);
                    self.store.set_full_sync(&self.account, Some(progress.clone()));
                    self.status.state = full_sync_state(&progress);
                    self.status.first_sync = first_sync_progress(&progress);
                    if err.is_none() && !over(fetched) {
                        continue;
                    }
                    return err.map_or(Ok(fetched), Err);
                }
            }
            let page = listing.page;
            if !initial {
                let ids: Vec<&str> = page.items.iter().map(|r| r.provider_message_id.as_str()).collect();
                self.save(&format!("{LISTED}{}", progress.pages_done), &ids)?;
            }
            progress.pages_done += 1;
            progress.next_page_token = page.next_page_token.clone();
            pages += 1;
            if page.next_page_token.is_none() {
                match (initial, progress.phase) {
                    (true, FullSyncPhase::Inbox | FullSyncPhase::RecentInbox) => progress.phase = FullSyncPhase::Recent,
                    (true, FullSyncPhase::OlderInbox) => progress.phase = FullSyncPhase::Backfill,
                    (true, FullSyncPhase::Recent) => {
                        // Recent mail is in: from here new mail arrives through
                        // history.list while older mail backfills.
                        progress.phase = FullSyncPhase::OlderInbox;
                        self.store.set_cursor(&self.account, Some(progress.cursor_at_start.clone()));
                        self.store.set_full_sync(&self.account, Some(progress.clone()));
                        self.status.state = SyncState::Ok;
                        self.status.first_sync = first_sync_progress(&progress);
                        tracing::info!(account = %self.account.as_str(), fetched = progress.messages_fetched, "sync: recent mail loaded; backfilling");
                        return Ok(fetched);
                    }
                    (true, FullSyncPhase::Backfill) => {
                        // The cursor already moves with history.list; a first sync saved
                        // before phases existed has none yet.
                        if self.store.cursor(&self.account)?.is_none() {
                            self.store.set_cursor(&self.account, Some(progress.cursor_at_start.clone()));
                        }
                        self.store.set_full_sync(&self.account, None);
                        tracing::info!(account = %self.account.as_str(), fetched = progress.messages_fetched, "sync: backfill complete");
                        return Ok(fetched);
                    }
                    (false, _) => {
                        self.find_unlisted().await?;
                        self.store.set_cursor(&self.account, Some(progress.cursor_at_start.clone()));
                        self.store.set_full_sync(&self.account, None);
                        return Ok(fetched);
                    }
                }
            }
            self.store.set_full_sync(&self.account, Some(progress.clone()));
            self.status.state = full_sync_state(&progress);
            self.status.first_sync = first_sync_progress(&progress);
            if pages >= self.pages_per_cycle || over(fetched) {
                return Ok(fetched);
            }
        }
    }

    fn save<T: serde::Serialize>(&self, key: &str, v: &T) -> Result<(), ProviderError> {
        let bytes = serde_json::to_vec(v).map_err(|e| save_failed(e.to_string()))?;
        self.store.save_state(&self.account, key, Some(&bytes)).map_err(save_failed)
    }

    /// The messages held here that a resync did not list (REQ-PRV-13). It lists all mail
    /// but Trash and Spam, so those two are listed too, ids only: a message that stands
    /// there and is known to is not asked for. A list that fails leaves its messages in.
    async fn find_unlisted(&mut self) -> Result<(), ProviderError> {
        let pages = self.store.saved_states(&self.account, LISTED).map_err(save_failed)?;
        let mut listed: HashSet<String> = HashSet::new();
        for (_, ids) in &pages {
            listed.extend(serde_json::from_slice::<Vec<String>>(ids).map_err(|e| save_failed(e.to_string()))?);
        }
        let all = self.store.messages(&self.account)?;
        if all.looking {
            return Err(Unreadable("the list is not complete yet".into()).into());
        }
        // Whatever was listed: what can't be read was not brought up to date either.
        let mut unread = if all.incomplete { self.store.ids(&self.account)? } else { HashSet::new() };
        let mut held = all.messages;
        held.iter().for_each(|m| {
            unread.remove(&m.provider_message_id);
        });
        held.retain(|m| !listed.contains(&m.provider_message_id));
        for label in ["TRASH", "SPAM"] {
            let mut next = None;
            loop {
                match self.provider.list_labelled(label, next.as_deref()).await {
                    Ok(page) => {
                        let there: HashSet<String> = page.items.into_iter().map(|r| r.provider_message_id).collect();
                        held.retain(|m| !(m.mailboxes.contains(label) && there.contains(&m.provider_message_id)));
                        next = page.next_page_token;
                    }
                    Err(e) => {
                        tracing::warn!(account = %self.account.as_str(), label, error = ?e, "sync: resync could not list");
                        next = None;
                    }
                }
                if next.is_none() {
                    break;
                }
            }
        }
        // Newest first: what the user sees is right soonest.
        held.sort_by_key(|m| std::cmp::Reverse(m.internal_date_ms));
        // What is on the list already stays there: its row could not be saved.
        let before = std::mem::take(&mut self.unlisted);
        self.unlisted = held.into_iter().map(|m| m.provider_message_id).chain(unread).collect();
        let now: HashSet<String> = self.unlisted.iter().cloned().collect();
        self.unlisted.extend(before.into_iter().filter(|id| !now.contains(id)));
        tracing::info!(account = %self.account.as_str(), listed = listed.len(), unlisted = self.unlisted.len(), "sync: resync listed all mail");
        self.save(UNLISTED, &self.unlisted)?;
        self.forget_listed()
    }

    fn forget_listed(&self) -> Result<(), ProviderError> {
        let pages = self.store.saved_states(&self.account, LISTED).map_err(save_failed)?;
        self.store.save_states(&self.account, pages.into_iter().map(|(k, _)| (k, None)).collect()).map_err(save_failed)
    }

    /// Asks for the next few unlisted messages. One that is there has its labels brought
    /// up to date; one the provider does not find leaves, as when the history says so.
    async fn look_up_unlisted(&mut self) {
        if !self.unlisted.is_empty() && !self.look_up_paused && self.clock.now_ms() >= self.look_up_at && self.lists_read && self.status.state == SyncState::Ok {
            // The error is in the log, and the next round meets it itself.
            let _ = self.look_up_some().await;
        }
    }

    /// Answers the provider's first error.
    async fn look_up_some(&mut self) -> Result<(), ProviderError> {
        let now = self.clock.now_ms();
        let (mut ids, mut unread) = (vec![], 0);
        for _ in 0..self.unlisted.len() {
            if ids.len() == LOOK_UPS_PER_TICK {
                break;
            }
            let Some(id) = self.unlisted.pop_front() else { break };
            match self.store.message(&self.account, &id) {
                // Also one that is not here: its row could not be saved, or is not understood.
                Ok(_) => ids.push(id),
                // An answer could not be saved: it is asked for when it can be read.
                Err(_) => {
                    unread += 1;
                    self.unlisted.push_back(id);
                }
            }
        }
        if unread > 0 && ids.is_empty() {
            self.look_up_at = now + UNREAD_MS;
            return Ok(());
        }
        let mut failed = None;
        let (asked, mut unsaved) = (ids.len(), 0);
        let answers = futures::future::join_all(ids.iter().map(|id| self.provider.look_up(id))).await;
        for (id, answer) in ids.into_iter().zip(answers) {
            match answer {
                Ok(Some(meta)) => {
                    let new = self.saved_late.contains(&id) || self.not_here(&id);
                    if !self.store.put_message(&self.account, meta) {
                        unsaved += 1;
                        self.unlisted.push_back(id);
                    } else if new {
                        self.saved_late.remove(&id);
                        self.arrived.push(id.clone());
                        self.owed.push(id);
                    }
                }
                Ok(None) => {
                    self.forget_message(id);
                }
                Err(e) => {
                    tracing::warn!(account = %self.account.as_str(), error = ?e, "sync: could not ask for a message");
                    self.unlisted.push_back(id);
                    self.look_up_paused = true;
                    failed = failed.or(Some(e));
                }
            }
        }
        if asked > 0 && unsaved == asked {
            self.look_up_at = now + UNREAD_MS;
        }
        if self.unlisted.is_empty() {
            self.save_unlisted();
        }
        if self.gone_unsaved {
            self.gone_unsaved = self.save_gone().is_err();
        }
        failed.map_or(Ok(()), Err)
    }

    /// [`AccountSync::keep`] for a message that was just fetched.
    fn keep_fetched(&mut self, meta: MessageMeta) {
        let id = meta.provider_message_id.clone();
        self.keep(meta);
        if self.unsaved.contains(&id) {
            self.saved_late.insert(id);
        }
    }

    /// Saves a message's row, or notes that it has to be asked for again.
    fn keep(&mut self, meta: MessageMeta) {
        let id = meta.provider_message_id.clone();
        if self.store.put_message(&self.account, meta) {
            self.unsaved.remove(&id);
        } else {
            self.unsaved.insert(id);
        }
    }

    /// Messages whose row could not be saved go on the list, which is saved before the
    /// provider's answer counts as taken. An error: nothing counts as taken.
    fn list_unsaved(&mut self) -> Result<(), ProviderError> {
        if self.unsaved.is_empty() {
            return Ok(());
        }
        let asked: HashSet<&String> = self.unlisted.iter().collect();
        let more: Vec<String> = self.unsaved.iter().filter(|id| !asked.contains(id)).cloned().collect();
        self.unlisted.extend(more);
        self.save(UNLISTED, &self.unlisted).map_err(|e| Unreadable(e.to_string()))?;
        self.unsaved.clear();
        Ok(())
    }

    /// With [`UNSAVED_MAX`] messages that could not be saved, a few are tried again. An
    /// error: the provider's, or they still can't be saved.
    async fn room_to_save(&mut self) -> Result<(), ProviderError> {
        if self.missing_rows() < UNSAVED_MAX {
            return Ok(());
        }
        self.look_up_some().await?;
        match self.missing_rows() < UNSAVED_MAX {
            true => Ok(()),
            false => Err(Unreadable("mail can't be saved".into()).into()),
        }
    }

    /// How much mail on the list has no row here.
    fn missing_rows(&self) -> usize {
        if self.unlisted.len() < UNSAVED_MAX {
            return 0;
        }
        self.unlisted.iter().filter(|id| self.not_here(id)).count()
    }

    /// Asks for these again: they came past the history, which may have told
    /// of a change to them while they were on their way.
    pub fn ask_again(&mut self, ids: impl IntoIterator<Item = String>) {
        let before = self.unlisted.len();
        for id in ids {
            if !self.unlisted.contains(&id) {
                self.unlisted.push_back(id);
            }
        }
        if self.unlisted.len() > before {
            self.save_unlisted();
        }
    }

    /// Whether the account certainly has no such message.
    fn not_here(&self, id: &str) -> bool {
        self.store.held(&self.account, id) == Ok(false)
    }

    /// Whether the provider deleted this message, which could not be deleted here yet: it
    /// is not to be shown.
    pub fn is_gone(&self, id: &str) -> bool {
        self.gone.contains(id)
    }

    /// Deletes what could not be deleted before.
    fn delete_gone(&mut self) {
        let now = self.clock.now_ms();
        if self.gone.is_empty() || now < self.gone_at {
            return;
        }
        self.gone_at = now + UNREAD_MS;
        let before = self.gone.len();
        for id in self.gone.clone() {
            self.store.remove_message(&self.account, &id);
            if self.store.held(&self.account, &id) == Ok(false) {
                self.gone.remove(&id);
            }
        }
        if self.gone.len() < before {
            if let Err(e) = self.save_gone() {
                tracing::warn!(account = %self.account.as_str(), error = ?e, "sync: deleted mail is still on the list");
            }
        }
    }

    fn save_gone(&self) -> Result<(), ProviderError> {
        match self.gone.is_empty() {
            true => self.store.save_state(&self.account, GONE, None).map_err(save_failed),
            false => self.save(GONE, &self.gone),
        }
    }

    /// The provider deleted a message: it leaves the store, and its source
    /// this Mac.
    fn forget_message(&mut self, id: String) {
        self.store.remove_message(&self.account, &id);
        if self.store.held(&self.account, &id) != Ok(false) && self.gone.insert(id.clone()) {
            self.gone_unsaved = true;
        }
        self.forget_late(std::slice::from_ref(&id));
        if let Some(Err(e)) = self.raw.as_ref().map(|r| r.remove(&self.account, &id)) {
            tracing::warn!(account = %self.account.as_str(), kind = ?e.kind(), "sync: the source of a deleted message is still on this Mac");
        }
        self.removed.push(id);
    }

    /// Once per sync is enough: an id asked for twice does no harm.
    fn save_unlisted(&self) {
        if !self.lists_read {
            return;
        }
        let r = match self.unlisted.is_empty() {
            true => self.store.save_state(&self.account, UNLISTED, None).map_err(save_failed),
            false => self.save(UNLISTED, &self.unlisted),
        };
        if let Err(e) = r {
            tracing::warn!(account = %self.account.as_str(), error = ?e, "sync: unlisted mail not saved");
        }
    }

    async fn begin_full_sync(&mut self, reason: FullSyncReason) -> Result<FullSyncProgress, ProviderError> {
        self.listing = None;
        if reason == FullSyncReason::CursorExpired {
            self.forget_listed()?;
        }
        self.refresh_labels().await?;
        let cursor_at_start = self.provider.current_cursor().await?;
        let total = self.provider.message_total().await.unwrap_or(None);
        let phase = if reason == FullSyncReason::Initial { FullSyncPhase::RecentInbox } else { FullSyncPhase::Backfill };
        let started_ms = Some(self.clock.now_ms());
        let p = FullSyncProgress { reason, cursor_at_start, next_page_token: None, pages_done: 0, messages_fetched: 0, phase, total, started_ms };
        self.store.set_full_sync(&self.account, Some(p.clone()));
        Ok(p)
    }

    /// Whether it had to begin a resync: what changed while that ran is asked for after it.
    async fn incremental(&mut self) -> Result<bool, ProviderError> {
        let Some(cursor) = self.store.cursor(&self.account)? else { return Err(Unreadable("the cursor was there a moment ago".into()).into()) };
        let cs = match self.provider.changes_since(&cursor).await {
            Err(ProviderError::CursorExpired) => {
                self.begin_full_sync(FullSyncReason::CursorExpired).await?;
                return self.full_sync_step(self.fetch_per_cycle.saturating_mul(WITH_SOURCE)).await.map(|_| true);
            }
            other => other?,
        };
        let mut to_fetch: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut label_ids: HashSet<String> = HashSet::new();
        let names = self.store.label_names(&self.account)?;
        for ch in cs.changes {
            match ch {
                Change::MessageAdded(r) => {
                    if !self.store.held(&self.account, &r.provider_message_id)?
                        && seen.insert(r.provider_message_id.clone())
                    {
                        to_fetch.push(r.provider_message_id);
                    }
                }
                Change::MessageDeleted { provider_message_id } => {
                    self.unlisted.retain(|id| *id != provider_message_id);
                    self.forget_message(provider_message_id);
                }
                Change::LabelsAdded { provider_message_id, mailbox_ids } => {
                    label_ids.extend(mailbox_ids.iter().cloned());
                    match self.store.message(&self.account, &provider_message_id) {
                        Ok(Some(mut m)) => {
                            for l in mailbox_ids {
                                let _ = m.mailboxes.insert(l);
                            }
                            self.keep(m);
                        }
                        Ok(None) if self.not_here(&provider_message_id) => {}
                        // It can't be read: it is asked for later.
                        _ => drop(self.unsaved.insert(provider_message_id)),
                    }
                }
                Change::LabelsRemoved { provider_message_id, mailbox_ids } => {
                    let m = self.store.message(&self.account, &provider_message_id).ok().flatten();
                    if m.is_none() && !self.not_here(&provider_message_id) {
                        self.unsaved.insert(provider_message_id);
                    } else if let Some(mut m) = m {
                        for l in &mailbox_ids {
                            // The Screener's label keeps its name here: mail in the
                            // Screener stays there when Gmail drops the label (REQ-TRI-16).
                            match names.get(l).map(|n| fini_core::Label::parse(n)) {
                                Some(fini_core::Label::Screener) => {
                                    m.mailboxes.remove(l);
                                }
                                _ => take_label(&mut m, l, &names),
                            }
                        }
                        self.keep(m);
                    }
                }
            }
        }
        if !to_fetch.is_empty() {
            // What came is kept and shown even if the rest did not: the cursor stays, so
            // the next cycle asks for the rest only.
            let (_, metas, err) = self.fetch_whole(&to_fetch).await;
            self.new_mail.extend(metas.iter().map(|m| m.provider_message_id.clone()));
            let sources = self.need_sources(&metas).await;
            err.map_or(Ok(()), Err)?;
            sources?;
        }
        let known = self.store.label_names(&self.account)?;
        if label_ids.iter().any(|l| !known.contains_key(l) && !SYSTEM_LABELS.contains(&l.as_str())) {
            self.refresh_labels().await?;
        }
        // Saved before the cursor moves: the history does not say it twice.
        self.list_unsaved()?;
        if self.gone_unsaved {
            self.save_gone()?;
            self.gone_unsaved = false;
        }
        self.store.set_cursor(&self.account, Some(cs.new_cursor));
        Ok(false)
    }

    /// Imports the send-as list (on add, daily, and from the Refresh button).
    pub async fn refresh_send_as(&mut self) -> Result<(), ProviderError> {
        let aliases = self.provider.list_send_as().await?;
        self.store.set_send_as(&self.account, aliases, self.clock.now_ms());
        Ok(())
    }

    /// `fini.reauth_account`. Refused without opening a browser when the client itself
    /// is invalid (REQ-PRV-30). On success, queued writes replay at once (REQ-PRV-10).
    pub async fn reauthenticate(&mut self) -> ReauthOutcome {
        if matches!(self.status.state, SyncState::ClientInvalid { .. }) {
            return ReauthOutcome::Refused;
        }
        match self.auth.reauthenticate().await {
            Ok(()) => {
                self.status.state = SyncState::Syncing;
                self.backoff.reset();
                self.poll_now();
                self.tick().await;
                ReauthOutcome::Completed
            }
            Err(ReauthError::Refused(f)) => {
                self.status.state = state_for_auth_failure(&f, false);
                ReauthOutcome::Failed(self.status.state.clone())
            }
            Err(ReauthError::NotCompleted(_)) => ReauthOutcome::Failed(self.status.state.clone()),
            Err(ReauthError::OtherAccount(why)) => ReauthOutcome::OtherAccount(why),
        }
    }
}

/// A first sync's progress: messages loaded of the mailbox's total (10 "First sync").
fn first_sync_progress(p: &FullSyncProgress) -> Option<(u32, u32)> {
    (p.reason == FullSyncReason::Initial).then(|| {
        let total = p.total.map(|t| t.min(u32::MAX as u64) as u32).unwrap_or(p.messages_fetched);
        (p.messages_fetched, total.max(p.messages_fetched))
    })
}

fn full_sync_state(p: &FullSyncProgress) -> SyncState {
    match p.reason {
        FullSyncReason::CursorExpired => {
            SyncState::FullResync { pages_done: p.pages_done, messages_fetched: p.messages_fetched }
        }
        FullSyncReason::Initial => SyncState::Syncing,
    }
}

/// All accounts. Each account syncs independently: one account's failure never stops
/// another's (REQ-PLT-18).
#[derive(Default)]
pub struct SyncManager {
    pub accounts: Vec<AccountSync>,
}

impl SyncManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, a: AccountSync) {
        self.accounts.push(a);
    }

    pub fn get_mut(&mut self, id: &AccountId) -> Option<&mut AccountSync> {
        self.accounts.iter_mut().find(|a| &a.account == id)
    }

    /// The chosen polling interval for every account (REQ-SET-21).
    pub fn set_poll_interval_ms(&mut self, ms: u64) {
        self.accounts.iter_mut().for_each(|a| a.set_poll_interval_ms(ms));
    }

    pub async fn tick_all(&mut self) {
        for a in &mut self.accounts {
            a.tick().await;
        }
    }
}

/// Drives a manager in real time: a tick every second.
pub async fn run(manager: Arc<tokio::sync::Mutex<SyncManager>>) {
    let mut iv = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        iv.tick().await;
        manager.lock().await.tick_all().await;
    }
}
