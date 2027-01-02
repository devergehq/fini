//! Drafts that change on another device (REQ-CMP-10). Each composer knows
//! the Gmail message its text is based on. A save looks at the draft first
//! and writes nothing over a message Fini has not seen: then both versions
//! stay, Fini's as a draft of its own, until the person chooses one.

use super::composer::{Composer, ComposerId, Conflict};
use super::engine::{strip_added, ComposeEngine, Fetched, Job, KnownDraft};
use super::reopen;
use fini_core::guard::caught_now;
use fini_core::ids::AccountId;
use fini_provider::model::Draft as ProviderDraft;
use fini_provider::ProviderError;
use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

pub const REPLACED: &str = "This draft was changed on another device. This is the new version.";
pub const RECREATED: &str = "This draft was sent or deleted on another device. Your text is saved as a new draft.";
/// A draft without a window was changed here and there ([`named`], D268).
pub fn both(x: &str) -> String {
    format!("“{x}” was changed here and on another device. Both versions are in Drafts.")
}
/// What is said of a draft that changed there and so was not deleted (D268).
pub fn stays(x: &str, why: Why) -> String {
    match why {
        Why::Sent => format!("“{x}” was sent. Its draft was changed on another device, so that version is still in Drafts."),
        Why::Discarded => format!("You discarded “{x}”. It was changed on another device, so that version is still in Drafts."),
        Why::Moved => format!("“{x}” was also changed on another device. That version is still in Drafts of the account you changed it from."),
        Why::Other => format!("The other version of “{x}” was changed again on another device. It is still in Drafts."),
    }
}
/// A subject as the banner names it: one line of at most [`NAME`] characters,
/// each whole as the person sees it, with its accents or as one emoji. It has no
/// control characters and none that change the reading order.
pub fn named(subject: &str) -> String {
    let left_out = |c: char| (c.is_control() && !c.is_whitespace()) || fini_platform::mailto::reorders(c);
    let s = subject.replace(left_out, "").split_whitespace().collect::<Vec<_>>().join(" ");
    match s.grapheme_indices(true).nth(NAME) {
        _ if s.is_empty() => "(no subject)".into(),
        Some((i, _)) => format!("{}…", s[..i].trim_end()),
        None => s,
    }
}
const NAME: usize = 80;
/// The version from another device can't be read (D224, D234).
pub const UNREAD: &str = "This draft was changed on another device, and Fini couldn't show that version. It is still in Gmail.";
/// The same in the banner that asks for a choice, which has no "Use other" then.
pub const UNREAD_OTHER: &str = "Changed on another device. Fini couldn't show that version.";
/// A draft that can't be opened, and where it still is.
pub const NOT_OPENED: &str = "Fini couldn't open this draft.";
pub fn not_shown() -> String {
    format!("{NOT_OPENED} It is still in Gmail.")
}
/// A delete that failed is tried again after this long.
const AGAIN_MS: i64 = 30_000;

/// What Fini knows of a draft in Gmail: its own is one of these.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub message: Option<String>,
    /// Fingerprints of texts a save may have delivered with no answer.
    pub tried: Vec<String>,
}

/// Why a draft is to be deleted.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Why {
    /// The person chose another version.
    Other,
    Sent,
    Discarded,
    /// Its message moved to another account.
    Moved,
}

/// A draft to delete, until Gmail did. Fini looks first, and one that
/// changed since Fini saw it stays. It is kept in `drafts.json`, so a quit in
/// between does not leave it behind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Loser {
    pub account: AccountId,
    pub draft: String,
    seen: Seen,
    why: Why,
    /// The Message-ID of the text that was chosen: Gmail has it first.
    after: Option<String>,
    /// Its subject here, to name it by (D268). `None`: not known.
    #[serde(default)]
    subject: Option<String>,
    #[serde(skip)]
    due_ms: i64,
    #[serde(skip)]
    asked: bool,
}

impl Loser {
    fn is(&self, account: &AccountId, draft: &str) -> bool {
        self.account == *account && self.draft == draft
    }
}

/// At most one of this module's lines on a composer.
pub(super) fn line(c: &mut Composer, text: &str) {
    c.warnings.retain(|w| ![REPLACED, RECREATED, UNREAD].contains(&w.as_str()));
    c.warnings.push(text.to_string());
}

impl ComposeEngine {
    /// Gmail's draft as Fini knows it now. A list that was asked for before
    /// this does not change it.
    pub(super) fn remember(&mut self, known: KnownDraft) {
        self.touch_draft(&known.draft.clone());
        self.known_drafts.retain(|k| k.draft != known.draft);
        self.known_drafts.push(known);
    }

    pub(super) fn touch_draft(&mut self, draft: &str) {
        self.lists += 1;
        self.touched.insert(draft.to_string(), self.lists);
    }

    /// A save found another message in its draft, and wrote nothing.
    pub(super) fn found_elsewhere(&mut self, id: ComposerId, account: AccountId, draft: ProviderDraft, raw: Vec<u8>) {
        self.out.remove(&id);
        // Sent or discarded meanwhile: nothing to choose.
        let Some(c) = self.composers.get_mut(&id) else { return };
        c.saving = false;
        if c.account != account || c.draft_id.as_ref().is_some_and(|d| *d != draft.provider_draft_id) {
            return;
        }
        let dirty = c.dirty();
        self.remember(KnownDraft { account: account.clone(), draft: draft.provider_draft_id.clone(), message: draft.provider_message_id.clone(), thread: draft.thread_id.clone() });
        if dirty {
            self.conflict(id, account, draft, raw);
        } else {
            self.newer(id, account, draft, raw);
        }
    }

    /// Both changed: Fini's text goes on in a draft of its own, saved at
    /// once, so nothing typed from here on can reach the other version.
    /// While a question is open, a version that can't be read starts no other
    /// one and no further draft: the text waits here.
    fn conflict(&mut self, id: ComposerId, account: AccountId, draft: ProviderDraft, raw: Vec<u8>) {
        let closed = self.closed.contains(&id);
        let Some(c) = self.composers.get_mut(&id) else { return };
        let text = || fini_mime::ParsedMessage::parse(&raw).text_bodies.first().map(|t| strip_added(&t.text)).unwrap_or_default();
        let other_body = caught_now(text).ok();
        let unread = other_body.is_none() || reopen::read(&raw).is_none();
        if unread && c.conflict.is_some() {
            let rev = c.rev;
            self.rest(id, rev, false);
            return;
        }
        let other_body = other_body.unwrap_or_default();
        c.conflict = Some(Conflict { account, draft: draft.provider_draft_id, message: draft.provider_message_id, thread: draft.thread_id, other_body, unread, raw });
        // The banner says it now.
        c.warnings.retain(|w| w != UNREAD);
        self.apart(id);
        tracing::info!("draft: changed here and elsewhere; both are kept");
        if closed {
            let line = both(&named(&self.composers[&id].subject));
            self.notices.push(line);
        }
        self.save_now(id);
        self.wake();
    }

    /// This text goes on in a draft of its own: nothing it knew of the old
    /// one counts, or the two would be taken for each other.
    pub(super) fn apart(&mut self, id: ComposerId) {
        self.seq += 1;
        self.rests.remove(&id);
        // The file has it in its old place.
        self.kept_revs.remove(&id);
        let (now, seq) = (self.now(), self.seq);
        let Some(c) = self.composers.get_mut(&id) else { return };
        c.draft_id = None;
        c.base = None;
        c.unanswered.clear();
        let new = Composer::new_message_id(&c.from, now, &format!("d{seq}"));
        let old = std::mem::replace(&mut c.message_id, new.clone());
        // A delete that waits for this text still does.
        for l in self.losers.iter_mut().filter(|l| l.after.as_ref() == Some(&old)) {
            l.after = Some(new.clone());
        }
    }

    /// Save this text as a new draft now.
    pub(super) fn save_as_new(&mut self, id: ComposerId) {
        self.apart(id);
        let now = self.now();
        let Some(c) = self.composers.get_mut(&id) else { return };
        if let Some(f) = c.formatted.as_mut() {
            // Its formatting is still the provider's: as it was, byte for byte.
            f.unsaved = true;
            c.edited_at_ms = Some(now);
        } else {
            c.touch(now);
        }
        self.save_now(id);
    }

    /// A text here has this draft now: it is not deleted any more.
    pub(super) fn wanted(&mut self, account: &AccountId, draft: &str) {
        self.jobs.retain(|j| !matches!(j, Job::DropDraft { account: a, draft: d, .. } if a == account && d == draft));
        if self.losers.iter().any(|l| l.is(account, draft)) {
            self.losers.retain(|l| !l.is(account, draft));
            // At once: the next start would delete it.
            self.keep_kept_now();
        }
    }

    /// The draft of a text that is open here, closed here or in its hold.
    fn in_use(&self, l: &Loser) -> bool {
        self.composers.values().chain(self.held.values()).any(|c| c.account == l.account && c.draft_id.as_ref() == Some(&l.draft))
    }

    /// Changed there, with nothing unsaved here. A closed draft is fetched
    /// when it is opened again; one in a window is replaced by that window,
    /// which may still hold letters that did not reach the composer.
    pub(super) fn newer(&mut self, id: ComposerId, account: AccountId, draft: ProviderDraft, raw: Vec<u8>) {
        if self.closed.remove(&id) {
            self.composers.remove(&id);
            self.parked.retain(|_, v| *v != id);
            self.hosts.retain(|_, v| *v != id);
            self.kept_done(id);
            return;
        }
        // Not to be read: the window stays as it is, and so does what its text
        // is based on. The next save finds that version, and both stay.
        let Some(parts) = reopen::read(&raw) else {
            self.unread(id);
            return;
        };
        let f = Fetched { account, parts, draft, raw };
        if self.parked.values().any(|v| *v == id) {
            self.replace(id, f);
            return;
        }
        self.newer.insert(id, f);
        self.wake();
    }

    /// The window that shows `id` gave it all that was typed there. Returns
    /// whether the composer has another device's version now.
    pub(super) fn take_newer(&mut self, id: ComposerId) -> bool {
        let Some(f) = self.newer.remove(&id) else { return false };
        // Typed meanwhile: its save finds the other version, and both stay.
        if self.composers.get(&id).is_none_or(|c| c.dirty() || c.draft_id.as_ref() != Some(&f.draft.provider_draft_id)) {
            return false;
        }
        self.replace(id, f)
    }

    fn replace(&mut self, id: ComposerId, f: Fetched) -> bool {
        let put = self.put_version(id, f);
        if !put {
            self.unread(id);
        } else if let Some(c) = self.composers.get_mut(&id) {
            line(c, REPLACED);
        }
        put
    }

    fn unread(&mut self, id: ComposerId) {
        if let Some(c) = self.composers.get_mut(&id) {
            line(c, UNREAD);
        }
    }

    /// Everything `f` holds, in the composer that is there already. `false`,
    /// with nothing changed, when that can't be done.
    fn put_version(&mut self, id: ComposerId, f: Fetched) -> bool {
        let Some(old) = self.composers.get(&id).cloned() else { return false };
        let Some(mut c) = self.from_draft(id, f, old.reply_thread.clone()) else { return false };
        c.kind = old.kind;
        c.field = old.field;
        c.cursor = old.cursor.min(c.body.chars().count());
        c.preview = old.preview;
        c.show_cc |= old.show_cc;
        c.show_bcc |= old.show_bcc;
        c.saved_at_ms = old.saved_at_ms;
        // Clean, and above every revision a save still out can name.
        c.rev = old.rev + 1;
        c.saved_rev = c.rev;
        c.saving = old.saving;
        // That version began with the same words.
        c.warnings.extend(old.warnings.into_iter().filter(|w| w == super::back::WORDS_ONLY));
        // It answers the same mail, and another program drops Fini's note.
        c.unconfirmed = c.unconfirmed.or(old.unconfirmed);
        if let Some(d) = c.draft_id.clone() {
            self.wanted(&c.account, &d);
        }
        self.rests.remove(&id);
        self.composers.insert(id, c);
        true
    }

    /// The user chose a version after a conflict (REQ-CMP-10). The other one
    /// is deleted once Gmail has the chosen one, unless it can't be read.
    /// `false`: the other one was chosen and can't be read; the question stays.
    pub fn resolve_conflict(&mut self, id: ComposerId, keep_mine: bool) -> bool {
        let Some(c) = self.composers.get_mut(&id) else { return true };
        let Some(other) = c.conflict.clone() else { return true };
        if keep_mine {
            c.conflict = None;
            let (after, subject) = (Some(c.message_id.clone()), Some(c.subject.clone()));
            self.rests.remove(&id);
            self.save_now(id);
            if other.unread {
                tracing::info!("draft: the version that can't be read stays in Drafts");
            } else {
                self.drop_later(other.account, other.draft, Seen { message: Some(other.message), tried: vec![] }, Why::Other, after, subject);
            }
        } else {
            let (mine, subject) = (c.draft_id.clone().map(|d| (c.account.clone(), d)), Some(c.subject.clone()));
            let seen = self.seen(&self.composers[&id]);
            let draft = ProviderDraft { provider_draft_id: other.draft, provider_message_id: other.message, thread_id: other.thread };
            let read = reopen::read(&other.raw);
            if !read.is_some_and(|parts| self.put_version(id, Fetched { account: other.account, parts, draft, raw: other.raw })) {
                if let Some(x) = self.composers.get_mut(&id).and_then(|c| c.conflict.as_mut()) {
                    x.unread = true;
                }
                return false;
            }
            // One still on its way is deleted when it arrives.
            if let Some((account, d)) = mine {
                self.drop_later(account, d, seen, Why::Other, None, subject);
            }
        }
        self.wake();
        true
    }

    /// What Fini knows of the draft of `c`, a save still out included.
    pub(super) fn seen(&self, c: &Composer) -> Seen {
        Seen { message: c.base.clone(), tried: c.unanswered.iter().chain(self.out.get(&c.id)).cloned().collect() }
    }

    /// A draft that a save made or changed when it was no longer wanted.
    pub(super) fn drop_draft(&mut self, account: AccountId, d: ProviderDraft, why: Why, subject: Option<String>) {
        self.drop_later(account, d.provider_draft_id, Seen { message: Some(d.provider_message_id), tried: vec![] }, why, None, subject);
    }

    /// Delete a draft if it is still what Fini knows, as soon as Gmail can be
    /// asked. Every delete of a draft goes this way.
    pub(super) fn drop_later(&mut self, account: AccountId, draft: String, seen: Seen, why: Why, after: Option<String>, subject: Option<String>) {
        if self.left.contains(&account) {
            return;
        }
        let due_ms = self.now();
        self.losers.retain(|l| !l.is(&account, &draft));
        self.losers.push(Loser { account, draft, seen, why, after, subject, due_ms, asked: false });
        self.drop_losers();
        // At once: else a draft that was sent or discarded could stay.
        self.keep_kept_now();
    }

    /// It can be deleted now, or once its time comes.
    fn can_drop(&self, l: &Loser) -> bool {
        let waits = |id: &String| self.composers.values().any(|c| c.message_id == *id && (c.dirty() || c.saving));
        self.online && self.backends.contains_key(&l.account) && !self.in_use(l) && !l.after.as_ref().is_some_and(waits)
    }

    pub(super) fn drops(&self) -> bool {
        self.losers.iter().any(|l| self.can_drop(l))
    }

    pub(super) fn drop_losers(&mut self) {
        let now = self.now();
        let mut losers = std::mem::take(&mut self.losers);
        losers.retain(|l| !self.in_use(l));
        self.losers = losers;
        for i in 0..self.losers.len() {
            let l = &self.losers[i];
            if !l.asked && l.due_ms <= now && self.can_drop(l) {
                self.jobs.push(Job::DropDraft { account: l.account.clone(), draft: l.draft.clone(), seen: l.seen.clone() });
                self.losers[i].asked = true;
            }
        }
    }

    /// `false`: it changed there, and was left alone.
    pub(super) fn draft_dropped(&mut self, account: &AccountId, draft: &str, result: Result<bool, ProviderError>) {
        let now = self.now();
        match result {
            Ok(deleted) => {
                let was = self.losers.iter().find(|l| l.is(account, draft)).map(|l| (l.why, l.subject.clone()));
                self.losers.retain(|l| !l.is(account, draft));
                if deleted {
                    self.forget_known(draft);
                    // Opened while the delete was on its way.
                    let here = self.composers.values().find(|c| c.account == *account && c.draft_id.as_deref() == Some(draft)).map(|c| c.id);
                    if let Some(id) = here {
                        self.save_as_new(id);
                    }
                } else if let Some((why, subject)) = was {
                    tracing::info!(named = subject.is_some(), "draft: changed elsewhere; not deleted");
                    self.notices.extend(subject.map(|x| stays(&named(&x), why)));
                }
                self.keep_kept();
            }
            Err(_) => {
                for l in self.losers.iter_mut().filter(|l| l.is(account, draft)) {
                    l.asked = false;
                    l.due_ms = now + AGAIN_MS;
                }
            }
        }
    }

    /// The provider's drafts, asked for at `since`. `None` for a message that
    /// was not downloaded: a change to a draft in a window waits for the next list.
    pub(super) fn drafts_listed(&mut self, account: AccountId, since: u64, list: Vec<(ProviderDraft, Option<Vec<u8>>)>) {
        let (mine, mut known): (Vec<KnownDraft>, Vec<KnownDraft>) = std::mem::take(&mut self.known_drafts).into_iter().partition(|k| k.account == account);
        let mut mine: std::collections::HashMap<String, KnownDraft> = mine.into_iter().map(|k| (k.draft.clone(), k)).collect();
        let later = |t: &std::collections::HashMap<String, u64>, d: &str| t.get(d).is_some_and(|n| *n > since);
        for (d, raw) in list {
            let id = d.provider_draft_id.clone();
            if later(&self.touched, &id) {
                known.extend(mine.remove(&id));
                continue;
            }
            mine.remove(&id);
            let at = self.composers.values().find(|c| c.account == account && c.draft_id.as_ref() == Some(&id) && c.base.as_ref().is_some_and(|b| *b != d.provider_message_id)).map(|c| (c.id, c.dirty() || c.saving));
            known.push(KnownDraft { account: account.clone(), draft: id.clone(), message: d.provider_message_id.clone(), thread: d.thread_id.clone() });
            match at {
                // One from the last quit is looked at by itself.
                Some((c, _)) if self.unchecked(c) => {}
                // Its save looks, and finds this.
                Some((c, true)) => self.save_now(c),
                Some((c, false)) => {
                    if let Some(raw) = raw.or_else(|| self.closed.contains(&c).then(Vec::new)) {
                        // An older list that arrives after this one is late.
                        self.touch_draft(&id);
                        self.newer(c, account.clone(), d, raw);
                    }
                }
                None => {}
            }
        }
        // A list can lack a draft for a while: one that is open here, or was
        // written since, is not forgotten.
        let open: std::collections::HashSet<&String> = self.composers.values().filter_map(|c| c.draft_id.as_ref()).collect();
        known.extend(mine.into_values().filter(|k| open.contains(&k.draft) || later(&self.touched, &k.draft)));
        self.known_drafts = known;
    }
}
