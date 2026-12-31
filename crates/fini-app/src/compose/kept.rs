//! Drafts kept on this Mac (REQ-CMP-56): what a quit could not save to
//! Gmail, and the saved drafts that were open, whole, in `drafts.json`
//! beside the Outbox. Nothing here is ever sent or handed to the Outbox.
//! While the Outbox can't be saved, its messages are here too (D233).
//!
//! At the next start each opens in a window of its own. Before Fini saves
//! one, it looks at the draft in Gmail. Changed or gone there since, it is
//! not written over: a text Gmail never got becomes a new draft once the
//! person edits, saves or closes it, and the window of any other closes.

use super::composer::{Composer, ComposerId};
use super::engine::{ComposeEngine, Job, KnownDraft, QuitState, MAYBE_SENT};
use super::store::{SendState, StoredSend, Was};
use super::{addr, mime};
use fini_core::guard::caught_now;
use fini_core::ids::AccountId;
use fini_provider::model::Draft as ProviderDraft;
use fini_provider::ProviderError;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const CHANGED: &str = "This draft was changed on another device. This is your text from this Mac. If you edit, save or close it, it becomes a new draft.";
pub const GONE: &str = "This draft was sent or deleted on another device. This is your text from this Mac. If you edit, save or close it, it becomes a new draft.";
pub const NO_ACCOUNT: &str = "The account of this draft is no longer in Fini. Choose a From address to save or send it.";
/// The account of a draft that has none here: no account gets this id.
const NO_LONGER_HERE: &str = "removed";
pub const UNREADABLE: &str = "Fini could not read the drafts it kept on this Mac. Their file was set aside, not deleted.";
/// The same, when some of them opened.
pub const SOME_UNREADABLE: &str = "Fini could not read every draft it kept on this Mac. The file was set aside, not deleted. The drafts it could read are open.";
/// A look at Gmail that failed is tried again after this long.
const AGAIN_MS: i64 = 30_000;

/// One draft in the file.
#[derive(Serialize, Deserialize)]
struct Entry {
    composer: Composer,
    /// The Gmail message this text was based on.
    based_on: Option<String>,
    /// Fingerprints of texts a save may have delivered with no answer: such
    /// a draft in Gmail is Fini's own.
    tried: Vec<String>,
    /// It waits for the person: [`CHANGED`] or [`GONE`].
    ask: bool,
    /// Gmail has this text, as the message `based_on`: it is here because
    /// its window was open.
    saved: bool,
    /// It is a message whose Send was pressed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent: Option<Sent>,
}

/// A message of the Outbox that the Outbox's file does not have (D233).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Sent {
    /// Which Send it was: each one is a message of its own.
    was: Was,
    /// The end of its undo time; 0 once it was released. [`NOT_SENT`]: the
    /// person kept it as a draft, and no provider was handed it (D237).
    release_at_ms: i64,
}

const NOT_SENT: i64 = i64::MAX;

#[derive(Serialize, Deserialize)]
pub(super) struct File {
    version: u32,
    drafts: Vec<Entry>,
    /// Drafts in Gmail that are still to be deleted (REQ-CMP-10).
    #[serde(default)]
    losers: Vec<super::elsewhere::Loser>,
}

/// The same, before its entries are read.
#[derive(Deserialize)]
struct Lines {
    version: u32,
    drafts: Vec<Box<RawValue>>,
    #[serde(default)]
    losers: Vec<Box<RawValue>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Check {
    /// Gmail is to be looked at, from this time on.
    Due(i64),
    Asked,
    /// It may be saved like any other.
    Clear,
    /// Only the person's edit or save makes it a new draft.
    Ask,
    NoAccount,
    /// Gmail had this text and has another one now, or none: its window
    /// closes, unless something was typed there ([`CHANGED`] or [`GONE`]).
    Stale(&'static str),
}

/// What a draft from the file remembers until Gmail has its text.
#[derive(Clone, Debug)]
pub(super) struct Kept {
    based_on: Option<String>,
    tried: Vec<String>,
    /// The revision it was opened at: a later one is the person's edit.
    opened_rev: u64,
    pub(super) check: Check,
    /// Its From is none of its account's addresses. That account keeps it
    /// only if Gmail has it there.
    strange: bool,
    /// Its revision and last edit in the file it was opened from.
    filed: Option<(u64, Option<i64>)>,
    sent: Option<Sent>,
}

/// Bytes as base64 in the file.
pub(super) mod b64 {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn encode(b: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(b)
    }
    pub fn decode(s: &str) -> Result<Vec<u8>, base64::DecodeError> {
        base64::engine::general_purpose::STANDARD.decode(s)
    }
    pub fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&encode(b))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        decode(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

/// The quote's inline parts in the file: (Content-ID, type, base64).
pub(super) mod parts {
    use super::b64;
    use fini_mime::message::InlinePart;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(v: &[InlinePart], s: S) -> Result<S::Ok, S::Error> {
        v.iter().map(|p| (&p.content_id, &p.mime_type, b64::encode(&p.bytes))).collect::<Vec<_>>().serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<InlinePart>, D::Error> {
        Vec::<(String, String, String)>::deserialize(d)?
            .into_iter()
            .map(|(content_id, mime_type, b)| Ok(InlinePart { content_id, mime_type, bytes: b64::decode(&b).map_err(serde::de::Error::custom)? }))
            .collect()
    }
}

fn digest(subject: &str, fields: [&str; 3], text: &str, files: &[String]) -> String {
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut h = Sha256::new();
    h.update(words(subject));
    for f in fields {
        let mut a: Vec<String> = addr::addresses(f).into_iter().map(|a| a.email.to_lowercase()).collect();
        a.sort();
        h.update([1]);
        h.update(a.join(","));
    }
    h.update([2]);
    h.update(words(text));
    h.update([3]);
    h.update(files.join("\u{1}"));
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The text of a composer, as [`fingerprint`] reads it back from Gmail.
pub(super) fn of_composer(c: &Composer) -> String {
    if let Some(raw) = c.unsaved_raw() {
        return fingerprint(raw);
    }
    let files: Vec<String> = c.attachments.iter().filter(|a| a.inline_cid.is_none()).map(|a| a.name.clone()).collect();
    caught_now(|| digest(&c.subject, [&c.to, &c.cc, &c.bcc], &mime::plain_part(c), &files)).unwrap_or_else(|place| {
        tracing::warn!(place, "draft: its text could not be read back");
        of_bytes(format!("{:?}", (&c.subject, &c.to, &c.cc, &c.bcc, &c.body)).as_bytes())
    })
}

/// What stands for a text that can't be read: only the very same bytes are
/// the same text, so it is never taken for one that Fini wrote.
pub(super) fn of_bytes(b: &[u8]) -> String {
    let hex: String = Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect();
    format!("bytes:{hex}")
}

/// Subject, recipients, words and file names of a draft in Gmail.
pub(super) fn fingerprint(raw: &[u8]) -> String {
    caught_now(|| words_of(raw)).unwrap_or_else(|place| {
        tracing::warn!(place, "draft: it could not be read");
        of_bytes(raw)
    })
}

fn words_of(raw: &[u8]) -> String {
    let p = fini_mime::ParsedMessage::parse(raw);
    let field = |n: &str| p.headers.iter().find(|h| h.name.eq_ignore_ascii_case(n)).map(|h| h.value.clone()).unwrap_or_default();
    let files: Vec<String> = fini_mime::message::attachment_parts(raw).into_iter().map(|a| a.file_name).collect();
    digest(p.subject.as_deref().unwrap_or(""), [&field("To"), &field("Cc"), &field("Bcc")], p.text_bodies.first().map(|b| b.text.as_str()).unwrap_or(""), &files)
}

pub(super) fn message_id(raw: &[u8]) -> Option<String> {
    let parsed = || {
        let p = fini_mime::ParsedMessage::parse(raw);
        p.headers.iter().find(|h| h.name.eq_ignore_ascii_case("Message-ID")).map(|h| bare(&h.value))
    };
    caught_now(parsed).unwrap_or_else(|place| {
        tracing::warn!(place, "draft: it could not be read; its Message-ID is looked up in the lines of its header");
        id_line(raw)
    })
}

/// The Message-ID as the header's lines have it.
fn id_line(raw: &[u8]) -> Option<String> {
    let text = |l: &[u8]| String::from_utf8_lossy(l).trim_end().to_string();
    let mut lines = raw.split(|b| *b == b'\n').map(text).take_while(|l| !l.is_empty());
    let (_, first) = lines.by_ref().find_map(|l| l.split_once(':').filter(|(n, _)| n.trim_end().eq_ignore_ascii_case("Message-ID")).map(|(n, v)| (n.to_string(), v.to_string())))?;
    let folded = lines.take_while(|l| l.starts_with([' ', '\t']));
    let id = bare(&std::iter::once(first).chain(folded).collect::<String>());
    (!id.is_empty()).then_some(id)
}

/// The Message-ID a save of this composer has in Gmail.
pub(super) fn saved_id(c: &Composer) -> String {
    c.unsaved_raw().and_then(|raw| message_id(raw)).unwrap_or_else(|| bare(&c.message_id))
}

pub(super) fn bare(id: &str) -> String {
    id.trim().trim_matches(['<', '>']).to_string()
}

/// Written as a new file that only this user can read.
pub(super) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut out = o.open(path)?;
    out.write_all(bytes)?;
    out.sync_all()
}

/// The file, and whether all of it could be read: an entry that can't be
/// costs only itself.
fn read(path: &Path) -> io::Result<(File, bool)> {
    match std::fs::read(path) {
        Ok(b) => {
            let f: Lines = serde_json::from_slice(&b).map_err(io::Error::other)?;
            if f.version != 1 {
                return Err(io::Error::other("another version"));
            }
            let all = f.drafts.len() + f.losers.len();
            let file = File::new(f.drafts.iter().filter_map(|l| entry(l)).collect(), f.losers.iter().filter_map(|l| entry(l)).collect());
            let whole = file.drafts.len() + file.losers.len() == all;
            Ok((file, whole))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((File::new(vec![], vec![]), true)),
        Err(e) => Err(e),
    }
}

/// One entry of a file, unless it can't be read.
pub(super) fn entry<T: serde::de::DeserializeOwned>(line: &RawValue) -> Option<T> {
    let read = || {
        fini_mime::fault::at("entry", line.get().as_bytes());
        serde_json::from_str(line.get()).ok()
    };
    caught_now(read).unwrap_or_else(|place| {
        tracing::warn!(place, "an entry of a file could not be read");
        None
    })
}

impl File {
    fn new(drafts: Vec<Entry>, losers: Vec<super::elsewhere::Loser>) -> File {
        File { version: 1, drafts, losers }
    }

    /// See [`fini_mime::fault`].
    pub(super) fn stop_for_tests(&self) {
        self.drafts.iter().for_each(|e| fini_mime::fault::at("keep", e.composer.body.as_bytes()));
    }
}

/// The names a file gets when it is set aside, in order.
pub(super) fn aside_names(path: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    (1..).map(|n| path.with_extension(format!("unreadable-{n}.json")))
}

/// The first of them that is free.
pub(super) fn aside(path: &Path) -> PathBuf {
    aside_names(path).find(|p| p.symlink_metadata().is_err()).expect("a free name")
}

/// Give a damaged file a second name. It keeps its first one until a new
/// file is renamed over it, so a crash in between loses nothing.
pub(super) fn link_aside(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let id = |p: &Path| p.symlink_metadata().map(|m| (m.dev(), m.ino()));
    let this = id(path)?;
    // Such a crash left it with its second name already.
    let named = aside_names(path).map_while(|p| id(&p).ok()).any(|other| other == this);
    if !named {
        std::fs::hard_link(path, aside(path))?;
    }
    Ok(())
}

impl ComposeEngine {
    /// Use this file, and open what the last quit left in it. One that
    /// cannot be read, wholly or in part, is set aside, never written over.
    /// Whether all of it was read.
    pub fn keep_drafts_in(&mut self, path: PathBuf) -> bool {
        self.kept_read = true;
        self.new_writer();
        super::kept_write::tidy(&path);
        let mut anew = false;
        self.kept_file = Some(path.clone());
        let file = match read(&path) {
            Ok((f, true)) => f,
            Ok((f, false)) => {
                self.kept_read = false;
                tracing::warn!(drafts = f.drafts.len(), "kept drafts: a part of the file could not be read");
                match link_aside(&path) {
                    Ok(()) => anew = true,
                    Err(e) => {
                        tracing::warn!(kind = ?e.kind(), "kept drafts: the file could not be set aside; nothing is kept in this run");
                        self.kept_file = None;
                    }
                }
                f
            }
            Err(e) => {
                let to = aside(&path);
                // The error's kind only: its text may quote the file.
                tracing::warn!(kind = ?e.kind(), "kept drafts: the file could not be read");
                self.kept_read = false;
                if std::fs::rename(&path, to).is_err() {
                    tracing::warn!("kept drafts: the file could not be set aside; nothing is kept in this run");
                    self.kept_file = None;
                    return false;
                }
                File::new(vec![], vec![])
            }
        };
        let now = self.now();
        self.losers = file.losers;
        for e in file.drafts {
            let id = self.alloc();
            let mut c = e.composer;
            c.id = id;
            let filed = Some((c.rev, c.edited_at_ms));
            c.saving = false;
            c.refused = None;
            c.confirm_pending = None;
            if e.saved {
                c.saved_rev = c.rev;
            } else {
                c.saved_at_ms = None;
                c.edited_at_ms = Some(now);
                // Never equal to a revision Gmail has.
                if !c.dirty() {
                    c.rev += 1;
                }
            }
            let check = if e.ask { Check::Ask } else { Check::Due(now) };
            self.kept.insert(id, Kept { based_on: e.based_on, tried: e.tried, opened_rev: c.rev, check, strange: false, filed, sent: e.sent });
            self.kept_revs.insert(id, c.rev);
            self.composers.insert(id, c);
        }
        if !self.kept.is_empty() {
            tracing::info!(drafts = self.kept.len(), "kept drafts: opened");
        }
        if anew {
            self.keep_kept_now();
        }
        self.kept_read
    }

    /// At the start: a kept draft that is a message in the Outbox leaves the
    /// file (D227), if Undo and Edit can give the whole message back or the
    /// draft is nothing but words. One that was edited after that Send stays.
    /// A message that only this file has opens as a draft (D233).
    pub(super) fn kept_or_sent(&mut self) {
        let mut any = false;
        for i in 0..self.sends.len() {
            let Some(was) = self.sends[i].was.clone() else { continue };
            let found = self.kept.iter().find_map(|(id, k)| {
                let (rev, edited) = k.filed?;
                let c = self.composers.get(id)?;
                if let Some(sent) = &k.sent {
                    // As it is here, it is the whole message.
                    return (sent.was == was).then_some((*id, was.rev, true));
                }
                (c.message_id == was.message_id && c.awaits.is_none() && rev <= was.rev && edited.is_none_or(|t| t <= was.at_ms)).then(|| (*id, rev, only_words(c)))
            });
            let Some((id, rev, only_words)) = found else { continue };
            let s = self.sends[i].clone();
            let (mut c, whole) = self.taken_back(&s);
            if !whole && !only_words {
                continue;
            }
            self.kept.remove(&id);
            self.kept_revs.remove(&id);
            let Some(filed) = self.composers.remove(&id) else { continue };
            any = true;
            if rev == was.rev {
                // The very text that was sent.
                c = Composer { id: c.id, message_id: c.message_id, draft_id: s.draft.clone(), base: s.seen.message.clone(), unanswered: s.seen.tried.clone(), draft_gone: s.draft_gone, ..filed };
                c.signature_as_sent = c.live_signature().is_some();
                c.touch(self.now());
            } else if !whole {
                self.in_part.insert(s.key.clone());
            }
            self.held.insert(s.key.clone(), c);
        }
        if any {
            tracing::info!("kept drafts: one that is in the Outbox is not opened");
            self.keep_kept_now();
        }
        let now = self.now();
        for (id, k) in &mut self.kept {
            let Some(sent) = k.sent.take() else { continue };
            tracing::info!(released = sent.release_at_ms <= now, "kept drafts: a message the Outbox does not have is opened");
            if let Some(c) = self.composers.get_mut(id).filter(|_| sent.release_at_ms <= now) {
                c.warnings.retain(|w| w != MAYBE_SENT);
                c.warnings.push(MAYBE_SENT.into());
            }
        }
    }

    /// The messages the Outbox's file does not have, each with its composer.
    fn only_here(&self) -> impl Iterator<Item = (Sent, &Composer)> {
        self.sends.iter().filter_map(|s| {
            let was = s.was.clone().filter(|w| !self.in_outbox.contains(w))?;
            // "Email my answer" is never a draft.
            let c = self.held.get(&s.key).filter(|c| c.calendar_reply.is_none())?;
            let release_at_ms = match s.state {
                _ if self.quit == Some(QuitState::AsDrafts) && s.never_tried() => NOT_SENT,
                SendState::Held => s.release_at_ms,
                _ => 0,
            };
            Some((Sent { was, release_at_ms }, c))
        })
    }

    pub(super) fn sent_here(&self) -> Vec<Sent> {
        self.only_here().map(|(s, _)| s).collect()
    }

    /// After each save of the Outbox: this file has what that one has not,
    /// and nothing of it any more once it is saved, sent or discarded.
    /// A message whose first write has no answer yet is no reason to write.
    pub(super) fn follow_outbox(&mut self) {
        let now = self.sent_here();
        let missing = now.iter().any(|s| !self.unheard(&s.was) && !self.sent_filed.contains(s));
        let done = self.sent_filed.iter().any(|s| !now.contains(s));
        let unkept = std::mem::take(&mut self.outbox.unkept);
        if missing || done || unkept {
            self.keep_kept_now();
        }
    }

    /// The messages that are in neither file, by key.
    /// A write under way counts once it has answered.
    pub fn unsaved_sends(&self) -> Vec<String> {
        self.sends.iter().filter(|s| s.was.as_ref().is_some_and(|w| self.nowhere(w))).map(|s| s.key.clone()).collect()
    }

    pub(super) fn nowhere(&self, w: &Was) -> bool {
        !self.in_outbox.contains(w) && !self.sent_filed.iter().any(|s| s.was == *w)
    }

    /// A message that was only here is a draft again, and stays here until
    /// Gmail has it. Before the Outbox is saved without it.
    pub(super) fn stays_kept(&mut self, id: ComposerId, s: &StoredSend) {
        let here = s.was.as_ref().is_some_and(|w| !self.in_outbox.contains(w));
        if let Some(rev) = self.composers.get(&id).map(|c| c.rev).filter(|_| here && self.unsaved().contains(&id)) {
            self.kept.entry(id).or_insert(Kept { based_on: None, tried: vec![], opened_rev: rev, check: Check::Clear, strange: false, filed: None, sent: None });
        }
    }

    fn nothing_kept(&self, ids: &[ComposerId]) -> bool {
        ids.is_empty() && self.losers.is_empty() && self.only_here().next().is_none()
    }

    /// Drafts Gmail does not have as they are here.
    pub fn unsaved(&self) -> Vec<ComposerId> {
        self.composers.values().filter(|c| c.dirty() && (c.has_content() || c.draft_id.is_some())).map(|c| c.id).collect()
    }

    /// The name a window remembers its draft by, if the file has it.
    pub fn kept_key(&self, id: ComposerId) -> Option<String> {
        self.filed.contains(&id).then(|| Some(self.composers.get(&id)?.message_id.clone()))?
    }

    /// Drafts from the file, to show at a start. Those of an account no
    /// longer in Settings wait for another From, if Gmail never got them.
    /// `addresses`: as for [`Self::follow`].
    pub fn kept_drafts(&mut self, addresses: impl Fn(&AccountId) -> Option<Vec<String>>) -> Vec<ComposerId> {
        let mut ids: Vec<ComposerId> = self.kept.keys().copied().collect();
        ids.sort();
        ids.retain(|id| {
            let c = &self.composers[id];
            let show = c.dirty() || addresses(&c.account).is_some();
            if !show {
                self.kept.remove(id);
                self.composers.remove(id);
            }
            show
        });
        for id in &ids {
            let Some(c) = self.composers.get(id) else { continue };
            match addresses(&c.account) {
                None => self.lose_account(*id),
                Some(own) => self.kept.get_mut(id).unwrap().strange = !c.from.is_empty() && !own.iter().any(|a| addr::same(a, &c.from)),
            }
        }
        ids
    }

    /// Its account is not in Fini: it is saved and sent nowhere until the
    /// person chooses a From address.
    pub(super) fn lose_account(&mut self, id: ComposerId) {
        let Some(c) = self.composers.get_mut(&id) else { return };
        c.account = AccountId::new(NO_LONGER_HERE);
        c.draft_id = None;
        c.base = None;
        c.thread = None;
        line(c, Some(NO_ACCOUNT));
        let opened_rev = c.rev;
        self.kept.entry(id).or_insert(Kept { based_on: None, tried: vec![], opened_rev, check: Check::NoAccount, strange: false, filed: None, sent: None }).check = Check::NoAccount;
    }

    /// Write every unsaved draft to the file, and the saved ones a window
    /// shows: before a quit saves to Gmail, and again after it.
    pub fn keep_unsaved(&mut self) -> io::Result<()> {
        let unsaved = self.unsaved();
        let open = self.open.iter().filter(|id| self.composers.get(id).is_some_and(|c| !c.dirty() && c.draft_id.is_some()));
        let all: Vec<ComposerId> = unsaved.iter().chain(open).copied().collect();
        if all.len() == unsaved.len() {
            return self.keep(unsaved, false);
        }
        self.keep(all, false).or_else(|e| {
            // No room for both: the texts that are nowhere else go first.
            tracing::warn!(kind = ?e.kind(), "kept drafts: only the unsaved ones are written");
            self.keep(unsaved, false)
        })
    }

    /// Keep this text here until Gmail has it, each revision once: that of a
    /// draft whose original is on its way (REQ-CMP-08), and that of one whose
    /// save failed (D226). False when the file could not be written: Gmail is
    /// the only place left. A write under way counts until its answer.
    pub(super) fn keep_waiting(&mut self, id: ComposerId) -> bool {
        let Some(rev) = self.composers.get(&id).map(|c| c.rev) else { return true };
        if self.kept_file.is_none() || self.write_failed(id, rev) {
            return false;
        }
        if self.kept_revs.get(&id) != Some(&rev) {
            self.kept.entry(id).or_insert(Kept { based_on: None, tried: vec![], opened_rev: rev, check: Check::Clear, strange: false, filed: None, sent: None });
            self.kept_revs.insert(id, rev);
            self.keep_kept();
        }
        true
    }

    /// The file follows its own drafts while Fini runs, a moment later.
    pub(super) fn keep_kept(&mut self) {
        let ids = self.kept_ids();
        if self.nothing_kept(&ids) {
            // Nothing to write: the file goes at once.
            self.keep_kept_now();
        } else {
            self.write_later(ids);
        }
    }

    /// The same, and it is there when this returns: for what must not come
    /// back, and for an answer that is waited for. Whether it is.
    pub(super) fn keep_kept_now(&mut self) -> bool {
        let r = self.keep(self.kept_ids(), true);
        if let Err(e) = &r {
            // The old entry stays: at the next start Gmail is looked at first.
            tracing::warn!(kind = ?e.kind(), "kept drafts: the file could not be written");
        }
        r.is_ok()
    }

    fn kept_ids(&self) -> Vec<ComposerId> {
        let unsaved = self.unsaved();
        self.kept.keys().filter(|id| unsaved.contains(id) || self.unchecked(**id) && self.composers.contains_key(id)).copied().collect()
    }

    fn keep(&mut self, ids: Vec<ComposerId>, gone: bool) -> io::Result<()> {
        if self.kept_file.is_none() && !self.nothing_kept(&ids) {
            return Err(io::Error::other("no file for kept drafts"));
        }
        self.write_now(ids, gone)
    }

    /// The file with these drafts, unless there is nothing to keep.
    pub(super) fn file_of(&self, ids: &[ComposerId]) -> Option<File> {
        if self.nothing_kept(ids) {
            return None;
        }
        let drafts = ids
            .iter()
            .map(|id| {
                let c = &self.composers[id];
                let k = self.kept.get(id);
                // Until Fini looked at it, what Gmail has now may be another
                // device's: this text is still based on what it was.
                let based_on = if self.unchecked(*id) { k.and_then(|k| k.based_on.clone()) } else { c.base.clone().filter(|_| c.draft_id.is_some()) };
                let mut tried = k.map(|k| k.tried.clone()).unwrap_or_default();
                let saved = !c.dirty();
                // The id Gmail confirmed says more than the words.
                if !saved || based_on.is_none() {
                    tried.extend(c.unanswered.iter().chain(self.out.get(id)).cloned());
                    tried.push(of_composer(c));
                    tried.dedup();
                }
                Entry { composer: c.clone(), based_on, tried, ask: k.is_some_and(|k| k.check == Check::Ask), saved, sent: None }
            })
            .chain(self.only_here().map(|(sent, c)| {
                let based_on = c.base.clone().filter(|_| c.draft_id.is_some());
                let tried = c.unanswered.iter().cloned().chain([of_composer(c)]).collect();
                Entry { composer: c.clone(), based_on, tried, ask: false, saved: false, sent: Some(sent) }
            }))
            .collect();
        Some(File::new(drafts, self.losers.clone()))
    }

    /// Gmail has the text, or its window closed with nothing unsaved.
    pub(super) fn kept_done(&mut self, id: ComposerId) {
        if self.unkeep(id) {
            self.keep_kept();
        }
    }

    /// Fini forgets that it kept this one; the file is still to follow.
    /// Whether it did.
    pub(super) fn unkeep(&mut self, id: ComposerId) -> bool {
        self.kept_revs.remove(&id);
        let was = self.kept.remove(&id).is_some();
        if let Some(c) = self.composers.get_mut(&id).filter(|_| was) {
            line(c, None);
        }
        was
    }

    /// Unsaved until the person acts: time changes nothing (D168).
    pub(super) fn waits_for_person(&self, id: ComposerId) -> bool {
        self.kept.get(&id).is_some_and(|k| matches!(k.check, Check::Ask | Check::NoAccount))
    }

    /// Fini did not look at its draft in Gmail since the start, or found
    /// another one there: that one is not to be touched.
    pub(super) fn unchecked(&self, id: ComposerId) -> bool {
        self.kept.get(&id).is_some_and(|k| matches!(k.check, Check::Due(_) | Check::Asked | Check::Stale(_)))
    }

    /// Some draft in Gmail is still to be looked at.
    pub(super) fn looks(&self) -> bool {
        self.kept.values().any(|k| matches!(k.check, Check::Due(_) | Check::Asked))
    }

    /// Its account is gone, and no other From is chosen yet.
    pub fn needs_from(&self, id: ComposerId) -> bool {
        self.kept.get(&id).is_some_and(|k| k.check == Check::NoAccount || k.strange && matches!(k.check, Check::Due(_) | Check::Asked))
    }

    /// The window that shows it, with all that was typed there in it, is to
    /// close: Gmail had this text, and has another one now or none.
    pub(super) fn stale(&mut self, id: ComposerId) -> bool {
        let Some(Check::Stale(why)) = self.kept.get(&id).map(|k| k.check) else { return false };
        if self.composers.get(&id).is_some_and(|c| c.dirty()) {
            self.on_its_own(id, why);
            return false;
        }
        tracing::info!("kept drafts: a saved draft changed in Gmail; its window closes");
        self.kept.remove(&id);
        self.composers.remove(&id);
        self.hosts.retain(|_, v| *v != id);
        self.parked.retain(|_, v| *v != id);
        self.keep_kept();
        true
    }

    /// The person edited or saved it: a draft that asked is saved from now on.
    pub fn person_saves(&mut self, id: ComposerId) {
        if let Some(k) = self.kept.get_mut(&id).filter(|k| k.check == Check::Ask) {
            k.check = Check::Clear;
        }
    }

    /// Its From moved to an account that is here.
    pub(super) fn kept_moved(&mut self, id: ComposerId) {
        let unchecked = self.unchecked(id);
        let Some(k) = self.kept.get_mut(&id) else { return };
        k.check = Check::Clear;
        k.based_on = None;
        if let Some(c) = self.composers.get_mut(&id) {
            line(c, None);
            if unchecked {
                c.draft_id = None;
            }
        }
    }

    /// Look at the drafts in Gmail that texts from the file belong to.
    pub(super) fn check_kept(&mut self) {
        if !self.online {
            return;
        }
        let now = self.now();
        for (id, k) in self.kept.iter_mut() {
            let Some(c) = self.composers.get(id) else { continue };
            if matches!(k.check, Check::Due(at) if at <= now) && self.backends.contains_key(&c.account) {
                k.check = Check::Asked;
                self.jobs.push(Job::CheckKept { composer: *id, account: c.account.clone(), draft: c.draft_id.clone(), message_id: saved_id(c) });
            }
        }
    }

    pub(super) fn kept_checked(&mut self, id: ComposerId, account: AccountId, result: Result<Option<(ProviderDraft, Vec<u8>)>, ProviderError>) {
        let now = self.now();
        let (Some(k), Some(c)) = (self.kept.get_mut(&id), self.composers.get_mut(&id)) else { return };
        if k.check != Check::Asked || c.account != account {
            return;
        }
        let found = match result {
            Ok(f) => f,
            Err(_) => {
                k.check = Check::Due(now + AGAIN_MS);
                return;
            }
        };
        if found.is_none() && k.strange && c.dirty() {
            // Of an account that had this id before.
            self.lose_account(id);
            self.keep_kept();
            return;
        }
        let why = match found {
            Some((d, raw)) => {
                let there = fingerprint(&raw);
                if k.based_on.as_deref() == Some(d.provider_message_id.as_str()) || k.tried.contains(&there) {
                    // As Fini left it.
                    k.check = Check::Clear;
                    k.based_on = Some(d.provider_message_id.clone());
                    c.draft_id = Some(d.provider_draft_id.clone());
                    c.base = Some(d.provider_message_id.clone());
                    c.unanswered.clear();
                    let dirty = c.dirty();
                    self.wanted(&account, &d.provider_draft_id);
                    self.remember(KnownDraft { account, draft: d.provider_draft_id, message: d.provider_message_id, thread: d.thread_id });
                    if dirty {
                        // Also when the words agree: a fingerprint does not
                        // see line breaks, or another file of the same name.
                        self.save_now(id);
                    } else {
                        self.kept_done(id);
                    }
                    return;
                }
                CHANGED
            }
            // It never reached Gmail.
            None if c.draft_id.is_none() => {
                k.check = Check::Clear;
                self.save_now(id);
                return;
            }
            None => GONE,
        };
        if !c.dirty() {
            // Its window may hold letters that did not reach it yet.
            k.check = Check::Stale(why);
            return;
        }
        self.on_its_own(id, why);
    }

    /// A text that is not in Gmail, whose draft there is another one now or
    /// gone: a new draft, once the person did something with it.
    fn on_its_own(&mut self, id: ComposerId, why: &str) {
        let (Some(k), Some(c)) = (self.kept.get_mut(&id), self.composers.get_mut(&id)) else { return };
        let edited = c.rev != k.opened_rev;
        k.check = if edited { Check::Clear } else { Check::Ask };
        k.based_on = None;
        k.tried.clear();
        line(c, Some(why));
        // A message of its own: the other one keeps its id.
        self.apart(id);
        self.keep_kept();
        if edited {
            self.save_now(id);
        }
    }
}

/// Nothing but words: no attachment, quote, reply or original.
fn only_words(c: &Composer) -> bool {
    c.attachments.is_empty() && c.quote.is_none() && c.awaits.is_none() && c.forward_headers.is_empty() && c.in_reply_to.is_none() && c.formatted.is_none()
}

/// At most one of this module's lines on a composer.
fn line(c: &mut Composer, text: Option<&str>) {
    c.warnings.retain(|w| ![CHANGED, GONE, NO_ACCOUNT, super::elsewhere::UNREAD].contains(&w.as_str()));
    c.warnings.extend(text.map(str::to_string));
}
