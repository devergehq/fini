//! The whole message a reply or forward is about (REQ-CMP-08, D219). The
//! composer opens at once and can be typed in; the message's source is read
//! from the store, or downloaded first, away from the UI thread, and its
//! quote, files, References and From are filled in when it is here.
//!
//! Until then nothing is sent, and what is typed is kept on this Mac only: a
//! draft saved to Gmail without its quote could lose it for good. When the
//! source cannot be had, the composer says so, the draft is saved with a
//! note of what it lacks ([`HEADER`]), and Send asks once.

use super::composer::{Composer, ComposerId, Kind};
use super::engine::{ComposeEngine, Job};
use super::original::Original;
use super::quote;
use crate::integration::guard::caught_now;
use crate::reader::sender::Late;
use fini_core::ids::{AccountId, MessageId};
use fini_core::mail::Message;
use fini_core::security::phishing::{ascii_domain, reply_question, SenderNotice};
use fini_mime::headers::RawHeader;
use std::cell::Cell;

pub const DOWNLOADING: &str = "Downloading…";
pub const NOT_LOADED: &str = "The original message could not be loaded.";
pub const WAITING: &str = "The original message is still downloading.";
pub const FORWARD_WITHOUT: &str = "The original message could not be loaded. Press ⌘↩ again to forward without its text and files.";
pub const REPLY_WITHOUT: &str = "The original message could not be loaded. Press ⌘↩ again to reply without quoting it.";

/// What a draft in Gmail says of the original it lacks: `reply` or `forward`,
/// then the original's message id in that account. Fini never sends it.
pub const HEADER: &str = "X-Fini-Original";

/// What a reply in Drafts says while Send has still to ask about the sender of
/// the mail it answers (D265): the domain that mail claims to be from. Read
/// only from a draft, like [`HEADER`], and never sent.
pub const SENDER: &str = "X-Fini-Sender";

/// An answer that never comes (the sync side stopped) is a failure after this.
const PATIENCE_MS: i64 = 90_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Stage {
    /// Still to be asked for, also at every start.
    #[default]
    Due,
    /// Being read from the store.
    Reading,
    /// Not on this Mac: being downloaded.
    Downloading,
    /// It could not be had. It is still filled in if it comes later.
    Missing,
}

/// The original a composer still lacks.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Awaited {
    /// The account it is in: From may move the draft to another one.
    pub account: AccountId,
    pub message: MessageId,
    pub forward: bool,
    /// Only this text is quoted (REQ-CMP-21).
    pub selection: Option<String>,
    /// The person chose From, or pressed Send with the one shown.
    pub from_chosen: bool,
    /// The person pressed Send again, to send without it.
    pub without: bool,
    /// Named by a draft's header, and not looked up yet: the store knows a
    /// source by its message id alone, whichever account it is in.
    pub noted: bool,
    /// Reply all.
    #[serde(default)]
    pub all: bool,
    /// To, Cc and Bcc as they were opened: while they still are, the source's
    /// Reply-To counts. `None`: they are the person's.
    #[serde(default)]
    pub opened: Option<[String; 3]>,
    /// The person chose to answer a sender that could not be confirmed.
    #[serde(default)]
    pub anyway: bool,
    /// The recipients have been on screen, or were before a relaunch.
    #[serde(skip, default = "drawn")]
    pub drawn: Cell<bool>,
    #[serde(skip)]
    pub stage: Stage,
    #[serde(skip)]
    since_ms: i64,
    /// Its download ended well once: it is not asked for in a loop.
    #[serde(skip)]
    arrived: bool,
}

fn drawn() -> Cell<bool> {
    Cell::new(true)
}

impl Awaited {
    pub fn new(account: AccountId, message: MessageId, kind: Kind, selection: Option<&str>) -> Awaited {
        let selection = selection.filter(|s| !s.trim().is_empty()).map(str::to_string);
        Awaited { account, message, forward: kind == Kind::Forward, selection, from_chosen: false, without: false, noted: false, all: kind == Kind::ReplyAll, opened: None, anyway: false, drawn: Cell::new(false), stage: Stage::Due, since_ms: 0, arrived: false }
    }

    /// The draft's header line. One that quotes a selection names no message:
    /// all of it would be quoted when the draft is opened again.
    fn header(&self) -> String {
        let id: String = self.message.as_str().chars().filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).collect();
        let id = if self.selection.is_some() { "" } else { id.as_str() };
        format!("{HEADER}: {}\r\n", format!("{} {id}", if self.forward { "forward" } else { "reply" }).trim_end())
    }

    /// Read [`HEADER`]'s value back, from a draft of `account`; never from
    /// received mail. Whatever it says, the draft lacks its original: a value
    /// that names no message leaves it missing.
    pub fn from_header(value: &str, account: &AccountId) -> Awaited {
        let words: Vec<&str> = value.split_whitespace().collect();
        let (kind, id) = match words[..] {
            ["forward", id] => (Kind::Forward, id),
            ["reply", id] => (Kind::Reply, id),
            ["forward", ..] => (Kind::Forward, ""),
            _ => (Kind::Reply, ""),
        };
        let mut a = Awaited::new(account.clone(), MessageId::new(id), kind, None);
        // The draft has its From.
        a.from_chosen = true;
        a.noted = true;
        a
    }
}

/// What the window is to know of an original that was filled in.
#[derive(Debug, Default)]
pub struct Filled {
    /// To, Cc and Bcc before its Reply-To changed them. Text the window has
    /// that is not this was typed meanwhile, and counts.
    pub were: Option<[String; 3]>,
    /// What to say about the new ones.
    pub line: Option<String>,
}

/// What came of reading a source from the store.
#[derive(Debug)]
pub enum Read {
    Here(Box<Original>, Vec<RawHeader>),
    /// Not on this Mac.
    NotStored,
    /// It is here, and Fini cannot read it.
    Unreadable,
}

impl Composer {
    /// The original is on its way: nothing is sent, or saved to Gmail, yet.
    pub fn waits_for_original(&self) -> bool {
        self.awaits.as_ref().is_some_and(|a| a.stage != Stage::Missing)
    }

    /// The composer's line about its original. Reading it from the store takes
    /// a moment and says nothing.
    pub fn original_line(&self) -> Option<&'static str> {
        match self.awaits.as_ref()?.stage {
            Stage::Due | Stage::Reading => None,
            Stage::Downloading => Some(DOWNLOADING),
            Stage::Missing => Some(NOT_LOADED),
        }
    }

    /// The draft as Gmail gets it: `raw`, with a note of the original it lacks
    /// and of the question Send has still to ask.
    pub(super) fn noted(&self, raw: Vec<u8>) -> Vec<u8> {
        let original = self.awaits.as_ref().map(|a| a.header()).unwrap_or_default();
        let sender = self.unconfirmed.as_ref().map(|d| format!("{SENDER}: {}\r\n", ascii_domain(d))).unwrap_or_default();
        [original.into_bytes(), sender.into_bytes(), raw].concat()
    }

    /// What Send asks before anything else: the question Reply would have
    /// asked, had the source been here (REQ-SEC-15).
    pub fn sender_question(&self) -> Option<String> {
        reply_question(Some(&SenderNotice::Unconfirmed { domain: self.unconfirmed.clone()? }))
    }
}

impl ComposeEngine {
    /// Ask for every original that is still to be asked for, and give up on
    /// those that got no answer.
    pub(super) fn ask_originals(&mut self) {
        let now = self.now();
        for c in self.composers.values_mut() {
            let (id, Some(a)) = (c.id, c.awaits.as_mut()) else { continue };
            match a.stage {
                Stage::Due if a.message.as_str().is_empty() => a.stage = Stage::Missing,
                Stage::Due if !a.noted => {
                    (a.stage, a.since_ms) = (Stage::Reading, now);
                    self.jobs.push(read(id, a));
                }
                Stage::Reading | Stage::Downloading if now - a.since_ms >= PATIENCE_MS => a.stage = Stage::Missing,
                _ => {}
            }
        }
    }

    /// Look up the originals that drafts name: `there` says whether that
    /// account has that message. One it does not have is missing.
    pub(super) fn check_noted(&mut self, there: impl Fn(&AccountId, &MessageId) -> bool) {
        for a in self.composers.values_mut().filter_map(|c| c.awaits.as_mut()).filter(|a| a.noted) {
            a.noted = false;
            if !there(&a.account, &a.message) {
                a.message = MessageId::new("");
                a.stage = Stage::Missing;
            }
        }
    }

    /// Some composer waits for its original: the app ticks meanwhile.
    pub(super) fn awaits_originals(&self) -> bool {
        self.composers.values().any(|c| c.waits_for_original())
    }

    /// The originals that did not come, for the reader's fetches to ask for
    /// again once their account is back (REQ-PRV-40).
    pub fn missing_originals(&self) -> Vec<(AccountId, MessageId)> {
        let missing = |c: &Composer| c.awaits.as_ref().filter(|a| a.stage == Stage::Missing && !a.message.as_str().is_empty()).map(|a| (a.account.clone(), a.message.clone()));
        self.composers.values().filter_map(missing).collect()
    }

    /// Downloads ended (`Hub::bodies_arrived`, `bodies_failed`): read what is
    /// here now, and say what did not come.
    pub fn originals_settled(&mut self, arrived: &[(AccountId, MessageId)], failed: &[(AccountId, MessageId)]) {
        let now = self.now();
        let has = |list: &[(AccountId, MessageId)], a: &Awaited| list.iter().any(|(x, m)| *x == a.account && *m == a.message);
        for c in self.composers.values_mut() {
            let (id, Some(a)) = (c.id, c.awaits.as_mut()) else { continue };
            match a.stage {
                Stage::Downloading | Stage::Missing if has(arrived, a) => {
                    a.arrived = true;
                    // One given up on goes on as it is until the source is read.
                    if a.stage == Stage::Downloading {
                        (a.stage, a.since_ms) = (Stage::Reading, now);
                    }
                    self.jobs.push(read(id, a));
                }
                Stage::Downloading if has(failed, a) => a.stage = Stage::Missing,
                _ => {}
            }
        }
    }

    /// The store answered. A composer that is not open any more (sent,
    /// discarded, gone with its account) is left as it is.
    pub(super) fn original_read(&mut self, id: ComposerId, message: &MessageId, got: Read) {
        let now = self.now();
        let Some(a) = self.composers.get_mut(&id).and_then(|c| c.awaits.as_mut()).filter(|a| a.message == *message) else { return };
        match got {
            Read::Here(o, headers) => self.arrived.push((id, o, headers)),
            Read::Unreadable => a.stage = Stage::Missing,
            Read::NotStored if a.stage == Stage::Reading => {
                let coming = !a.arrived && crate::reader::want_body(&a.account, &a.message, true);
                (a.stage, a.since_ms) = (if coming { Stage::Downloading } else { Stage::Missing }, now);
            }
            Read::NotStored => {}
        }
    }

    /// An original that was read, for [`super::fill_arrived`] to look at its
    /// sender and put it in its composer.
    pub(super) fn take_arrived(&mut self) -> Option<(ComposerId, Box<Original>, Vec<RawHeader>)> {
        self.arrived.pop()
    }

    /// Put the original in its composer. What the person did stays: text,
    /// cursor, recipients, subject, files, and a From they chose. `m`: its row
    /// in the list. `sender`: what the source says of who sent it.
    pub(super) fn fill_original(&mut self, id: ComposerId, mut o: Original, m: Option<&Message>, sender: Late) {
        if let Some(m) = m.filter(|_| o.from.email.is_empty()) {
            o.from = m.from.clone();
        }
        let (account, alias) = self.identities.reply_from(&o);
        let now = self.now();
        let Some(mut c) = self.composers.remove(&id) else { return };
        let mut filled = Filled::default();
        if let Some(a) = c.awaits.take() {
            let untouched = a.opened.as_ref().is_some_and(|[to, cc, bcc]| (to, cc, bcc) == (&c.to, &c.cc, &c.bcc));
            if untouched && !a.forward && (sender == Late::Fine || a.anyway) {
                if let Some((to, cc, names)) = self.identities.reply_to_recipients(&o, a.all) {
                    let to = std::mem::replace(&mut c.to, super::addr::join(&to));
                    let cc = std::mem::replace(&mut c.cc, super::addr::join(&cc));
                    filled.were = Some([to, cc, c.bcc.clone()]);
                    c.show_cc |= !c.cc.is_empty();
                    // Said when they may have read another address.
                    filled.line = a.drawn.get().then(|| format!("Replies go to {names}."));
                }
            }
            if let Late::Unconfirmed(domain) = sender {
                c.unconfirmed = (!a.forward && !a.anyway).then_some(domain);
            }
            if !a.from_chosen && c.account == account && !alias.email.is_empty() && !super::addr::same(&alias.email, &c.from) {
                self.apply_alias(&mut c, &alias);
            }
            // The provider thread is the synced row's, or none by now.
            let (thread, parent) = (c.thread.take(), c.in_reply_to.take());
            c.thread_onto(&o);
            (c.thread, c.in_reply_to) = (thread, c.in_reply_to.take().or(parent));
            if a.forward {
                let q = quote::forward(&o, a.selection.as_deref());
                c.forward_headers = q.headers(&o);
                c.quote = Some(q);
                // After the person's own files, whose places stay the same.
                c.attachments.extend(o.attachments);
            } else {
                c.quote = Some(quote::reply(&o, a.selection.as_deref()));
            }
            c.quote_removed = false;
            c.refused = None;
            if c.confirm_pending.as_deref() == Some(CONFIRM) {
                c.confirm_pending = None;
            }
            // Gmail has it without its quote, or is to get what was typed.
            if c.dirty() || c.saving || c.draft_id.is_some() {
                c.touch(now);
            }
        }
        self.composers.insert(id, c);
        if !self.closed.contains(&id) {
            self.filled.insert(id, filled);
        }
    }

    /// The original came since this composer's window last looked.
    pub(super) fn take_filled(&mut self, id: ComposerId) -> Option<Filled> {
        self.filled.remove(&id)
    }

    pub fn has_filled(&self) -> bool {
        !self.filled.is_empty()
    }

    /// Send was pressed: the recipients on screen are the person's, whatever
    /// the original asks for when it comes.
    pub(super) fn recipients_stay(&mut self, id: ComposerId) {
        let Some(a) = self.composers.get_mut(&id).and_then(|c| c.awaits.as_mut()) else { return };
        if a.opened.take().is_some() {
            // No text changed, so the file would not follow by itself.
            self.kept_revs.remove(&id);
            if self.kept.contains_key(&id) {
                self.keep_kept();
            }
        }
    }

    /// Send was pressed without the original: `Err` while it may still come,
    /// `Ok(true)` when the person is to be asked first.
    pub(super) fn without_original(&mut self, id: ComposerId) -> Result<Option<&'static str>, String> {
        let Some(a) = self.composers.get_mut(&id).and_then(|c| c.awaits.as_mut()) else { return Ok(None) };
        // The person has seen From and goes with it.
        a.from_chosen = true;
        if a.stage != Stage::Missing {
            return Err(WAITING.into());
        }
        Ok((!a.without).then_some(if a.forward { FORWARD_WITHOUT } else { REPLY_WITHOUT }))
    }

    /// An account left: what it had is not to be had any more.
    pub(super) fn originals_left(&mut self, account: &AccountId) {
        for a in self.composers.values_mut().filter_map(|c| c.awaits.as_mut()).filter(|a| a.account == *account) {
            a.stage = Stage::Missing;
        }
    }
}

/// The question's key among those Send asks.
pub(super) const CONFIRM: &str = "original";

/// Where a job reads a source: the sealed ones, none before the store is open.
pub struct Sources {
    store: Option<std::sync::Arc<fini_render::rawcache::RawSourceCache>>,
    /// The source as the reader fetched it, for a search result that never
    /// synced. Held from here on, whatever the reader lets go of.
    fetched: Option<std::sync::Arc<Vec<u8>>>,
}

impl std::fmt::Debug for Sources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sources")
    }
}

fn read(composer: ComposerId, a: &Awaited) -> Job {
    let store = Sources { store: crate::storage::installed().map(|s| s.raw), fetched: crate::reader::fetched_source(&a.account, &a.message) };
    Job::ReadOriginal { composer, account: a.account.clone(), message: a.message.clone(), store }
}

/// Read, decrypt and parse a source, on a thread that may take its time: 25
/// MB is more than a frame.
pub(super) async fn read_original(store: Sources, account: AccountId, message: MessageId) -> Read {
    let name = account.as_str().to_string();
    let work = move || {
        // A file that cannot be decrypted is downloaded again, as for the reader.
        let stored = store.store.and_then(|s| s.get(message.as_str()).ok().flatten());
        let raw = stored.map(std::sync::Arc::new).or(store.fetched)?;
        let headers = fini_mime::ParsedMessage::parse(&raw).headers;
        let mut o = Original::parse(account, message, fini_core::ids::ThreadId::new(""), &raw);
        // Worked out here, where a message that cannot be read is caught.
        o.text = Some(o.plain());
        Some((Box::new(o), headers))
    };
    match crate::integration::runtime::runtime().spawn_blocking(|| caught_now(work)).await {
        Ok(Ok(Some((o, headers)))) => Read::Here(o, headers),
        Ok(Ok(None)) => Read::NotStored,
        Ok(Err(place)) => {
            tracing::warn!(account = %name, place, "compose: a message can't be quoted");
            Read::Unreadable
        }
        Err(_) => Read::Unreadable,
    }
}
