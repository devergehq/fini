//! Durable sends (05 D5, REQ-CMP-31/38/40). A message in its undo-send hold
//! is an Outbox entry in the local store, written before the countdown toast
//! appears; it moves to `sending` at release and is removed once the provider
//! confirms. A failed or offline send stays as a queued entry with the
//! provider's error.
//!
//! fini-store has no outbox API yet, so this is a small trait with a JSON
//! file and an in-memory implementation; the file store is replaced by
//! fini-store's once it lands.
//!
//! The file is `outbox-2.json` (D221), one JSON value per line, so a damaged
//! line costs only itself: a [`Header`], then each message. The `outbox.json`
//! of 0.1.45 and before is taken over once. The new file names the old one it
//! took by its hash until the old one is gone for good, so that no message
//! counts twice, whatever cuts Fini off.
//!
//! A file that is out of date and cannot be written anew is marked by its
//! permission (D223). A start asks about each of its messages.

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The Outbox's file in the support folder.
pub const FILE: &str = "outbox-2.json";
/// The one before it: a JSON list, with each message as a list of numbers.
pub(super) const OLD_FILE: &str = "outbox.json";
const VERSION: u32 = 2;
/// The permission of a file that is out of date. A change of permission needs
/// no room on the disk, and an earlier Fini cannot read such a file.
const OUT_OF_DATE: u32 = 0o200;
/// The same, while a start opens it.
const OPENING: u32 = 0o400;

const SOME_READ: &str = "Fini could not read every message in its Outbox. The file was set aside, not deleted. The messages it could read are still in the Outbox. Any others will not be sent: check Sent in Gmail before you write them again.";
const NONE_READ: &str = "Fini could not read its Outbox. The file was set aside, not deleted. Messages in it will not be sent: check Sent in Gmail before you write them again.";
const LEFT_ALONE: &str = "Fini could not read its Outbox or set the file aside. Messages in it will not be sent now. Fini will try again the next time it opens. Until then, a message you send is not kept if Fini closes before it has gone.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendState {
    /// In its undo window; `release_at_ms` is when it goes.
    Held,
    /// Handed to the provider, not yet confirmed.
    Sending,
    /// Failed or offline: in the visible Outbox with the reason, retried with backoff.
    Queued { error: String },
    /// Found more than 15 minutes overdue after a crash or sleep: the user decides.
    Overdue,
}

/// What reopening a cancelled or overdue send needs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_written: Option<super::composer::AsWritten>,
    pub reply_thread: Option<String>,
    /// "Email my answer" (D182): its calendar part, so Undo knows it after a relaunch.
    pub calendar_reply: Option<String>,
}

/// A message's bytes, shared: a snapshot of the Outbox copies none of them.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Raw(Arc<Vec<u8>>);

impl std::fmt::Debug for Raw {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Raw({} bytes)", self.0.len())
    }
}

impl From<Vec<u8>> for Raw {
    fn from(b: Vec<u8>) -> Raw {
        Raw(Arc::new(b))
    }
}

impl std::ops::Deref for Raw {
    type Target = Vec<u8>;
    fn deref(&self) -> &Vec<u8> {
        &self.0
    }
}

impl std::ops::DerefMut for Raw {
    /// A copy of its own, if another has the same bytes.
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        Arc::make_mut(&mut self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSend {
    pub key: String,
    pub account: String,
    pub draft: Option<String>,
    pub thread: Option<String>,
    #[serde(with = "message")]
    pub rfc822: Raw,
    pub release_at_ms: i64,
    pub state: SendState,
    /// Send and mark Done: the thread to restore if the send is undone.
    pub done_thread: Option<String>,
    pub snapshot: Snapshot,
    /// Retries so far (backoff).
    pub attempts: u32,
    pub next_try_ms: i64,
    /// Gmail no longer has the message's draft (REQ-CMP-54). With
    /// [`SendState::Overdue`], the person is asked about it.
    #[serde(default)]
    pub draft_gone: bool,
    /// The person was asked about it and chose *Send anyway*.
    #[serde(default)]
    pub send_anyway: bool,
    /// What Fini knows of the draft: one that changed since is not deleted
    /// after the send (REQ-CMP-10).
    #[serde(default)]
    pub seen: super::elsewhere::Seen,
    /// The last try ended at this time without an answer that says what became
    /// of it. Until Fini has looked in Sent, the message may have gone.
    #[serde(default)]
    pub unsure_since_ms: Option<i64>,
    /// The draft this message was, for the file of kept drafts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<Was>,
}

/// A draft as it was when Send was pressed. Its Message-ID is its own: Send,
/// and so an Undo too, gives the message another one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Was {
    pub message_id: String,
    pub rev: u64,
    pub at_ms: i64,
}

/// The provider may still be working on a request it was cut off from, so a
/// look in Sent proves nothing before this long after it.
pub const UNSURE_WAIT_MS: i64 = 60_000;

impl StoredSend {
    /// Whether another try may start, as far as an unconfirmed one goes.
    pub fn may_try(&self, now: i64) -> bool {
        self.unsure_since_ms.is_none_or(|t| now - t >= UNSURE_WAIT_MS)
    }

    /// No provider was ever handed it, in this run or an earlier one.
    pub fn never_tried(&self) -> bool {
        self.attempts == 0 && self.unsure_since_ms.is_none() && self.state != SendState::Sending
    }

    /// Waiting for an answer to "its draft is no longer in Gmail". Whether it
    /// was sent already is asked first.
    pub fn asks_about_draft(&self) -> bool {
        self.state == SendState::Overdue && self.draft_gone && self.unsure_since_ms.is_none()
    }

    /// Waiting for an answer to "it may already have been sent".
    pub fn asks_if_sent(&self) -> bool {
        self.state == SendState::Overdue && self.unsure_since_ms.is_some()
    }
}

/// A message's bytes: base64, and in the old file a list of numbers.
mod message {
    use super::Raw;
    use crate::compose::kept::b64;
    use serde::de::{Error, SeqAccess, Visitor};
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        b64::serialize(b, s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Raw, D::Error> {
        struct Either;
        impl<'de> Visitor<'de> for Either {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("base64 or a list of bytes")
            }
            fn visit_str<E: Error>(self, s: &str) -> Result<Vec<u8>, E> {
                b64::decode(s).map_err(E::custom)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Vec<u8>, A::Error> {
                let mut out = vec![];
                while let Some(b) = a.next_element()? {
                    out.push(b);
                }
                Ok(out)
            }
        }
        d.deserialize_any(Either).map(Raw::from)
    }
}

/// What a store has at a start.
#[derive(Default)]
pub struct Loaded {
    pub sends: Vec<StoredSend>,
    /// What the person has to know about it.
    pub say: Option<&'static str>,
}

pub trait SendStore {
    fn load(&self) -> Loaded;
    fn save(&self, all: &[StoredSend]) -> io::Result<()>;
    /// The same to be written later, beside the window's thread. `None`: this
    /// store has nothing to wait for.
    fn snap(&self, _all: &[StoredSend]) -> Option<Snap> {
        None
    }
    /// After a save that failed: whether the file is known to list no message
    /// of this run.
    fn lists_none(&self) -> bool {
        false
    }
    /// After a save that failed: whether a start may send by itself what is not
    /// in `all` any more. The file lists it, or that is not known, and it could
    /// not be marked.
    fn may_send_more(&self, _all: &[StoredSend]) -> bool {
        false
    }
    /// After a save that failed: whether a start may send `s` by itself. The
    /// files list it as waiting, or that is not known, and they have no mark.
    fn still_waits(&self, _s: &StoredSend) -> bool {
        false
    }
    /// Whether what was saved last is all there is: no older or half-written
    /// copy with other messages is left (REQ-SEC-29).
    fn is_all(&self) -> bool {
        true
    }
}

/// In memory; clones share the entries, so a test can "relaunch" with the same store.
#[derive(Clone, Default)]
pub struct MemoryStore(pub Rc<RefCell<Vec<StoredSend>>>);

impl SendStore for MemoryStore {
    fn load(&self) -> Loaded {
        Loaded { sends: self.0.borrow().clone(), say: None }
    }
    fn save(&self, all: &[StoredSend]) -> io::Result<()> {
        *self.0.borrow_mut() = all.to_vec();
        Ok(())
    }
}

/// The first line of the file.
#[derive(Serialize, Deserialize)]
struct Header {
    version: u32,
    /// How many lines follow: shows that some are missing.
    messages: usize,
    /// The hash of the old file whose messages are in this one, while that
    /// file may still be there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    took: Option<String>,
}

/// What one file says.
#[derive(Default)]
struct Read {
    sends: Vec<StoredSend>,
    took: Option<String>,
    /// All of it made sense.
    whole: bool,
}

/// A message as a file lists it.
#[derive(PartialEq)]
struct Listed {
    account: String,
    hash: String,
}

fn listed(s: &StoredSend) -> Listed {
    Listed { account: s.account.clone(), hash: hash(&s.rfc822) }
}

/// The provider may have it.
fn may_have_gone(s: &StoredSend) -> bool {
    s.state == SendState::Sending || s.unsure_since_ms.is_some()
}

/// The file for this user only, written atomically (temp file then rename).
#[derive(Clone)]
pub struct JsonFileStore {
    path: PathBuf,
    old: PathBuf,
    known: Arc<Mutex<Known>>,
    turn: Arc<Mutex<Turn>>,
    /// Marks a file as out of date, for good.
    pub mark_file: OnPath,
    /// Makes a folder's renames and deletions last through a power cut.
    pub sync_folder: OnPath,
    /// Told of a new file, by its first name, before it takes its place.
    pub on_ready: OnPath,
}

pub type OnPath = Arc<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;

/// What is known of the files. Its lock is held for a moment only.
#[derive(Default)]
struct Known {
    /// The old file this one took over, until it is gone for good.
    took: Option<String>,
    /// The file could be neither read nor set aside: this run does not touch it.
    left_alone: bool,
    /// What the files list, each with whether they say that it may have gone.
    /// `None`: not known, which counts as out of date.
    lists: Option<Vec<(Listed, bool)>>,
    /// The files are marked as out of date.
    marked: bool,
    /// The number of the snapshot taken last.
    last: u64,
}

/// Held while a snapshot takes the file's place, not while it is made ready.
#[derive(Default)]
struct Turn {
    /// The newest snapshot that landed or failed: an older one does not land.
    newest: u64,
}

/// The Outbox as it was at one moment, to be written beside the window's
/// thread (D236).
#[derive(Clone)]
pub struct Snap {
    store: JsonFileStore,
    no: u64,
    sends: Vec<StoredSend>,
    /// It is made ready here first.
    tmp: PathBuf,
}

impl std::fmt::Debug for Snap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Snap({})", self.no)
    }
}

impl Snap {
    pub fn no(&self) -> u64 {
        self.no
    }

    /// The same for a write that is waited for: one beside the window's thread
    /// may still be busy with its own copy.
    pub fn at_once(self) -> Snap {
        Snap { tmp: self.store.path.with_extension("tmp"), ..self }
    }

    /// Whether the file has it now; `false`: something newer was there first.
    /// Only one of each kind lands at a time.
    pub fn land(self) -> io::Result<bool> {
        let r = self.store.land(self.no, &self.sends, &self.tmp);
        if !matches!(r, Ok(true)) {
            let _ = std::fs::remove_file(self.tmp);
        }
        r
    }

    /// The work on it stopped. That counts as a write that failed: no older
    /// one lands any more, and a file that is out of date is marked.
    pub(super) fn stopped(self) {
        let _ = std::fs::remove_file(&self.tmp);
        let mut turn = self.store.turn.lock().unwrap_or_else(PoisonError::into_inner);
        if self.no >= turn.newest {
            turn.newest = self.no;
            self.store.mark_files(&self.sends);
            // It may have stopped on either side of the rename.
            self.store.known().lists = None;
        }
    }
}

impl JsonFileStore {
    /// `path`: the new file's. The old one is its neighbour.
    pub fn new(path: PathBuf) -> JsonFileStore {
        JsonFileStore {
            old: path.with_file_name(OLD_FILE),
            path,
            known: Arc::default(),
            turn: Arc::default(),
            mark_file: Arc::new(mark),
            sync_folder: Arc::new(|d| std::fs::File::open(d)?.sync_all()),
            on_ready: Arc::new(|_| Ok(())),
        }
    }

    pub(super) fn folder(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_no(&self) -> u64 {
        let mut k = self.known();
        k.last += 1;
        k.last
    }

    /// The name under which a snapshot is made ready beside the window's thread.
    fn beside(&self) -> PathBuf {
        self.path.with_extension("beside.tmp")
    }

    fn sync(&self) -> io::Result<()> {
        (self.sync_folder)(self.path.parent().unwrap_or(Path::new(".")))
    }

    fn leave_alone(&self, e: &io::Error) -> Loaded {
        // The error's kind only: its text may quote the file.
        tracing::warn!(kind = ?e.kind(), "outbox: the file is left alone; nothing of it is sent in this run");
        self.known().left_alone = true;
        Loaded { sends: vec![], say: Some(LEFT_ALONE) }
    }

    /// Give a damaged file a second name. It keeps its first one until the new
    /// file is renamed over it, so a crash in between loses nothing.
    fn set_aside(&self, path: &Path) -> io::Result<()> {
        super::kept::link_aside(path)?;
        self.sync()
    }

    /// The whole file, ready beside it.
    fn ready(&self, all: &[StoredSend], tmp: &Path) -> io::Result<()> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut out = vec![];
        serde_json::to_writer(&mut out, &Header { version: VERSION, messages: all.len(), took: self.known().took.clone() })?;
        for s in all {
            out.push(b'\n');
            serde_json::to_writer(&mut out, s)?;
        }
        out.push(b'\n');
        super::kept::write_private(tmp, &out)?;
        (self.on_ready)(tmp)
    }

    /// Snapshot `no` takes the file's place, unless a newer one had its turn.
    fn land(&self, no: u64, all: &[StoredSend], tmp: &Path) -> io::Result<bool> {
        if self.known().left_alone {
            return Err(io::Error::other("the file is left alone"));
        }
        let ready = self.ready(all, tmp);
        let mut turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        if no < turn.newest {
            return Ok(false);
        }
        // Also if it fails: an older one would take the mark off the file.
        turn.newest = no;
        if let Err(e) = ready.and_then(|()| std::fs::rename(tmp, &self.path)) {
            // No file says the same as one without a message.
            let r = if all.is_empty() { self.delete(&e) } else { Err(e) };
            match &r {
                Ok(()) => self.up_to_date(all),
                Err(_) => self.mark_files(all),
            }
            return r.map(|()| true);
        }
        if self.known().took.is_some() {
            // The messages are saved. What fails from here on waits for the
            // next save, and the file goes on naming the old one.
            let done = self.drop_old().and_then(|()| {
                self.known().took = None;
                self.ready(all, tmp)?;
                std::fs::rename(tmp, &self.path)
            });
            if let Err(e) = done {
                tracing::warn!(kind = ?e.kind(), "outbox: the change from the old file is not finished");
            }
        }
        self.up_to_date(all);
        Ok(true)
    }

    /// No message is left, and the disk takes no new file (`why`): an empty
    /// Outbox has no file then. The old one goes first and for good, since the
    /// new one names it.
    fn delete(&self, why: &io::Error) -> io::Result<()> {
        if self.known().took.is_some() || self.old.symlink_metadata().is_ok() {
            remove(&self.old)?;
            self.sync()?;
            self.known().took = None;
        }
        remove(&self.path)?;
        self.sync()?;
        tracing::info!(kind = ?why.kind(), "outbox: empty, and could not be written; its file is deleted");
        Ok(())
    }

    /// The files now say what the Outbox says.
    fn up_to_date(&self, all: &[StoredSend]) {
        let lists = all.iter().map(|s| (listed(s), may_have_gone(s))).collect();
        self.known().lists = Some(lists);
        self.known().marked = false;
        self.open_copies();
    }

    /// The files list a message that is not in the Outbox any more, or do not
    /// say of one that it may have gone.
    fn out_of_date(&self, all: &[StoredSend]) -> bool {
        let now: Vec<(Listed, bool)> = all.iter().map(|s| (listed(s), may_have_gone(s))).collect();
        let known = self.known();
        let Some(lists) = known.lists.as_ref() else { return true };
        lists.iter().any(|(m, said)| now.iter().find(|(n, _)| n == m).is_none_or(|(_, gone)| *gone && !said))
    }

    /// The save failed: mark the files if they are out of date. The old one is
    /// first; with either marked, a start asks about the messages of both.
    fn mark_files(&self, all: &[StoredSend]) {
        if self.known().marked || !self.out_of_date(all) {
            return;
        }
        for p in [&self.old, &self.path] {
            if !p.metadata().is_ok_and(|m| m.is_file()) {
                continue;
            }
            if let Err(e) = (self.mark_file)(p) {
                // The next save that fails tries again.
                tracing::warn!(kind = ?e.kind(), "outbox: the file is out of date and could not be marked");
                return;
            }
        }
        self.known().marked = true;
        tracing::info!("outbox: the file is out of date, and marked");
    }

    /// A copy set aside is the same file as the damaged one, so it has its
    /// mark too. Once it is a file of its own, the person can open it again.
    fn open_copies(&self) {
        use std::os::unix::fs::MetadataExt;
        let id = |p: &Path| p.symlink_metadata().ok().map(|m| (m.dev(), m.ino()));
        let in_use = [id(&self.path), id(&self.old)];
        for of in [&self.path, &self.old] {
            for copy in super::kept::aside_names(of).take_while(|p| p.symlink_metadata().is_ok()) {
                if is_marked(&copy) && !in_use.contains(&id(&copy)) {
                    if let Err(e) = set_mode(&copy, 0o600) {
                        tracing::warn!(kind = ?e.kind(), "outbox: a copy set aside keeps its mark");
                    }
                }
            }
        }
    }

    /// The new file has the old one's messages: the old one goes, once the new
    /// one is sure to stay.
    fn drop_old(&self) -> io::Result<()> {
        self.sync()?;
        remove(&self.old)?;
        self.sync()
    }
}

impl SendStore for JsonFileStore {
    fn load(&self) -> Loaded {
        self.known().left_alone = false;
        self.known().marked = false;
        self.known().lists = None;
        let marked = is_marked(&self.path) || is_marked(&self.old);
        let (new, old) = match (read(&self.path), read(&self.old)) {
            (Ok(new), Ok(old)) => (new, old),
            // It may be whole: the next start tries again.
            (Err(e), _) | (_, Err(e)) => return self.leave_alone(&e),
        };
        let old_hash = old.as_deref().map(hash);
        let new = new.map(|b| parse(&b));
        let taken = new.as_ref().is_some_and(|n| n.whole && n.took.is_some() && n.took == old_hash);
        let old = old.filter(|_| !taken).map(|b| parse_old(&b));

        let damaged = |f: &Option<Read>| f.as_ref().is_some_and(|f| !f.whole);
        let (new_damaged, old_damaged) = (damaged(&new), damaged(&old));
        for (_, path) in [(new_damaged, &self.path), (old_damaged, &self.old)].into_iter().filter(|(d, _)| *d) {
            if let Err(e) = self.set_aside(path) {
                return self.leave_alone(&e);
            }
        }

        let changed = new_damaged || old.is_some() || taken || marked;
        let new_took = new.as_ref().and_then(|n| n.took.clone());
        // A whole new file that names no old one was done with the change: an
        // old file beside it is an older Fini's own, and is added. In any other
        // case each file may list a message that was sent from the other. One
        // that is marked may list what was sent, or taken back, since.
        let ask = marked || old.is_some() && new.as_ref().is_some_and(|n| !n.whole || n.took.is_some());
        let mut sends = new.map(|n| n.sends).unwrap_or_default();
        for s in old.map(|o| o.sends).unwrap_or_default() {
            add(&mut sends, s);
        }
        if !marked {
            self.known().lists = Some(sends.iter().map(|s| (listed(s), may_have_gone(s))).collect());
        }
        if ask {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
            for s in &mut sends {
                s.state = SendState::Overdue;
                s.unsure_since_ms = Some(now);
            }
        }

        // Half-written copies.
        for p in [self.path.with_extension("tmp"), self.beside(), self.old.with_extension("tmp")] {
            let _ = std::fs::remove_file(p);
        }
        self.known().took = old_hash.or(new_took);
        if changed {
            tracing::info!(messages = sends.len(), new_damaged, old_damaged, ask, "outbox: written anew");
            // Before any of it can be sent. Every later save tries again.
            if let Err(e) = self.save(&sends) {
                tracing::warn!(kind = ?e.kind(), "outbox: the file could not be written");
            }
        }
        self.open_copies();
        let say = (new_damaged || old_damaged).then_some(if sends.is_empty() { NONE_READ } else { SOME_READ });
        Loaded { sends, say }
    }

    fn save(&self, all: &[StoredSend]) -> io::Result<()> {
        self.land(self.next_no(), all, &self.path.with_extension("tmp")).map(|_| ())
    }

    fn snap(&self, all: &[StoredSend]) -> Option<Snap> {
        Some(Snap { store: self.clone(), no: self.next_no(), sends: all.to_vec(), tmp: self.beside() })
    }

    fn lists_none(&self) -> bool {
        let known = self.known();
        // A file that is left alone has none of this run's.
        known.left_alone || known.lists.as_ref().is_some_and(Vec::is_empty)
    }

    fn may_send_more(&self, all: &[StoredSend]) -> bool {
        let safe = {
            let known = self.known();
            known.left_alone || known.marked
        };
        !safe && self.out_of_date(all)
    }

    fn still_waits(&self, s: &StoredSend) -> bool {
        let it = listed(s);
        let known = self.known();
        !known.left_alone && !known.marked && known.lists.as_ref().is_none_or(|l| l.iter().any(|(m, said)| *m == it && !said))
    }

    fn is_all(&self) -> bool {
        let tmp = [self.path.with_extension("tmp"), self.beside(), self.old.with_extension("tmp")];
        !self.known().left_alone && tmp.iter().all(|p| remove(p).is_ok()) && matches!(self.old.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
    }
}

/// `None` when there is no file.
pub(super) fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = if is_marked(path) {
        // It has its mark at every moment.
        set_mode(path, OPENING)?;
        let file = std::fs::File::open(path);
        set_mode(path, OUT_OF_DATE)?;
        file
    } else {
        std::fs::File::open(path)
    };
    let mut out = vec![];
    match file.and_then(|mut f| io::Read::read_to_end(&mut f, &mut out)) {
        Ok(_) => Ok(Some(out)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))
}

/// The file is marked as out of date (D223).
fn is_marked(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && [OUT_OF_DATE, OPENING].contains(&(m.permissions().mode() & 0o777)))
}

fn mark(path: &Path) -> io::Result<()> {
    set_mode(path, OUT_OF_DATE)?;
    std::fs::OpenOptions::new().write(true).open(path)?.sync_all()
}

/// It is not there any more.
fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn hash(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect()
}

fn parse(bytes: &[u8]) -> Read {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let mut lines = bytes.strip_suffix(b"\n").unwrap_or(bytes).split(|b| *b == b'\n');
    let first = lines.next().unwrap_or_default();
    if serde_json::from_slice::<Version>(first).is_ok_and(|v| v.version != VERSION) {
        return Read::default();
    }
    let header: Option<Header> = serde_json::from_slice(first).ok();
    let read: Vec<Option<StoredSend>> = lines.map(|l| super::kept::entry(serde_json::from_slice(l).ok()?)).collect();
    let whole = header.as_ref().is_some_and(|h| h.messages == read.len()) && read.iter().all(Option::is_some);
    Read { sends: read.into_iter().flatten().collect(), took: header.and_then(|h| h.took), whole }
}

/// The old file's list, entry by entry: one that makes no sense costs only
/// itself, and those before a cut are kept.
fn parse_old(bytes: &[u8]) -> Read {
    struct Each<'a>(&'a mut Read);
    impl<'de> serde::de::Visitor<'de> for Each<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a list of messages")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<(), A::Error> {
            while let Some(raw) = a.next_element::<&'de RawValue>()? {
                match super::kept::entry(raw) {
                    Some(s) => self.0.sends.push(s),
                    None => self.0.whole = false,
                }
            }
            Ok(())
        }
    }
    let mut out = Read { whole: true, ..Default::default() };
    let mut d = serde_json::Deserializer::from_slice(bytes);
    let end = serde::Deserializer::deserialize_seq(&mut d, Each(&mut out)).and_then(|()| d.end());
    out.whole &= end.is_ok();
    out
}

/// Add a message of the other file. The same bytes are the same message;
/// another one with the same key gets a key of its own.
fn add(sends: &mut Vec<StoredSend>, mut s: StoredSend) {
    if sends.iter().any(|x| x.account == s.account && x.rfc822 == s.rfc822) {
        return;
    }
    let key = s.key.clone();
    for n in 2.. {
        if sends.iter().all(|x| x.key != s.key) {
            break;
        }
        s.key = format!("{key}-{n}");
    }
    sends.push(s);
}
