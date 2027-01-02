//! Writing the Outbox's file beside the window's thread (REQ-CMP-38,
//! decisions.md D236). A write is a snapshot of all messages; one is under
//! way at a time, and what changes meanwhile is in the next. Everything that
//! rests on the file follows a write's answer: what it has, what the file of
//! kept drafts lets go, and a message that is released. Gmail is asked for
//! that one only once the write that says so has answered.

use super::composer::ComposerId;
use super::elsewhere::Why;
use super::engine::{ComposeEngine, Job, QuitState, NOT_SAVED};
use super::store::{SendState, Snap, StoredSend, Was};
use fini_core::guard::caught_now;
use fini_core::ids::AccountId;
use fini_provider::model::Draft as ProviderDraft;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What the engine knows of the writes.
#[derive(Default)]
pub(super) struct Writer {
    /// The number given last.
    last: u64,
    /// The number of the newest write that has answered. What an older one
    /// answers after it says nothing.
    told: u64,
    /// The first write without a message that was taken back.
    leaves: u64,
    on_way: Option<OnWay>,
    /// A write that was waited for (a quit, a removal), beside a slow one.
    at_once: Option<OnWay>,
    /// Something changed since its snapshot: another follows.
    again: bool,
    /// Messages of which no write has answered yet.
    unheard: Vec<Unheard>,
    /// The toast of one of them is to come up now.
    begins: bool,
    /// Released messages, each with the call that waits for a write.
    to_go: Vec<(Try, Job)>,
    /// A draft that is a message now is to leave the file of kept drafts.
    pub(super) unkept: bool,
    /// Drafts in Gmail that go once their message is in a file.
    drops: Vec<(Was, AccountId, ProviderDraft, String)>,
}

/// How long a message's toast waits for the file (D236).
pub const TOAST_WAIT_MS: i64 = 10_000;

/// A message put in its hold, and not known to be in the file.
struct Unheard {
    was: Was,
    since_ms: i64,
    /// Its undo time, in full from when the toast comes. 0: the person does
    /// not wait for it, or not any more.
    undo_ms: i64,
    /// Its toast came without an answer.
    shown: bool,
}

/// How long Undo, *Edit* and *Discard* wait for a file without the message.
pub const LEAVE_WAIT: Duration = Duration::from_secs(1);

struct OnWay {
    no: u64,
    write: Arc<Landing>,
    said: Said,
}

/// How long a save at once waits for the disk. A quit has 5 s in all.
pub const SAVE_WAIT: Duration = Duration::from_millis(2_500);
/// What a write that starts late in a quit gets all the same.
pub(super) const LAST_WAIT: Duration = Duration::from_millis(500);

/// What a write says.
struct Said {
    has: Vec<Was>,
    sending: Vec<Try>,
}

/// One try to send one message.
#[derive(Clone, Debug, PartialEq)]
struct Try {
    key: String,
    was: Option<Was>,
    attempt: u32,
}

impl Try {
    fn of(s: &StoredSend) -> Try {
        Try { key: s.key.clone(), was: s.was.clone(), attempt: s.attempts }
    }
}

type Answer = Result<bool, String>;

/// One write beside the window's thread. Whoever comes first does it; the
/// others wait for the same answer. It has one whatever happens.
pub struct Landing {
    snap: Mutex<Option<Snap>>,
    answer: Mutex<Option<Answer>>,
    said: Condvar,
}

impl std::fmt::Debug for Landing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Landing")
    }
}

impl Landing {
    fn new(snap: Snap) -> Arc<Landing> {
        Arc::new(Landing { snap: Mutex::new(Some(snap)), answer: Mutex::default(), said: Condvar::new() })
    }

    /// The write, or its answer once another thread has done it.
    pub fn run(&self) -> Answer {
        let snap = self.snap.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(snap) = snap else {
            let answer = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
            let answer = self.said.wait_while(answer, |a| a.is_none()).unwrap_or_else(PoisonError::into_inner);
            return answer.clone().unwrap_or(Ok(false));
        };
        let same = snap.clone();
        let r = match caught_now(|| snap.land()) {
            Ok(r) => r.map_err(|e| format!("{:?}", e.kind())),
            Err(place) => {
                let _ = caught_now(|| same.stopped());
                Err(place)
            }
        };
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(r.clone());
        self.said.notify_all();
        r
    }

    /// Its answer, if there is one by then. It is started if it was not.
    fn answer_by(self: &Arc<Self>, until: Instant) -> Option<Answer> {
        if self.snap.lock().unwrap_or_else(PoisonError::into_inner).is_some() {
            let w = self.clone();
            if std::thread::Builder::new().name("outbox".into()).spawn(move || w.run()).is_err() {
                return Some(self.run());
            }
        }
        let answer = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        let left = until.saturating_duration_since(Instant::now());
        let (answer, _) = self.said.wait_timeout_while(answer, left, |a| a.is_none()).unwrap_or_else(PoisonError::into_inner);
        answer.clone()
    }
}

/// The write, for the driver.
pub(super) async fn land_beside(write: Arc<Landing>) -> Answer {
    tokio::task::spawn_blocking(move || write.run()).await.unwrap_or_else(|_| Err("the work ended".into()))
}

impl ComposeEngine {
    /// What the file is to have. Once the messages are drafts, none (D237).
    fn listed(&self) -> &[StoredSend] {
        if self.quit == Some(QuitState::AsDrafts) { &[] } else { &self.sends }
    }

    fn said(&self) -> Said {
        let all = self.listed();
        Said { has: all.iter().filter_map(|s| s.was.clone()).collect(), sending: all.iter().filter(|s| s.state == SendState::Sending).map(Try::of).collect() }
    }

    /// The file is another one: nothing is on its way to it.
    pub(super) fn new_outbox(&mut self) {
        self.outbox = Writer { last: self.outbox.last, ..Default::default() };
    }

    /// Whether the file is still to get what is here.
    pub fn outbox_waits(&self) -> bool {
        self.outbox.on_way.is_some() || self.outbox.at_once.is_some()
    }

    /// A message was taken back, and the next start may still send it: no write
    /// without it has answered, or it failed and the file still lists it.
    pub fn taken_back_waits(&self) -> bool {
        self.outbox.leaves > self.outbox.told
    }

    /// The file is to have the messages as they are now, a moment later.
    pub fn persist(&mut self) {
        if self.outbox.on_way.is_some() {
            self.outbox.again = true;
        } else if let Some(snap) = self.store.snap(self.listed()) {
            let w = self.numbered(snap);
            self.jobs.push(Job::WriteSends { no: w.no, write: w.write.clone() });
            self.outbox.on_way = Some(w);
        } else {
            let _ = self.save_here();
        }
        self.nothing_to_ask();
        self.wake();
    }

    fn numbered(&mut self, snap: Snap) -> OnWay {
        self.outbox.last += 1;
        OnWay { no: self.outbox.last, write: Landing::new(snap), said: self.said() }
    }

    /// A message was taken back: the file is without it when this returns, so
    /// that no crash sends it at the next start. A disk that does not answer
    /// is waited for [`LEAVE_WAIT`] at most; the write goes on then. Only the
    /// writes are looked at meanwhile, nothing else that has come.
    pub(super) fn persist_without(&mut self) {
        self.persist();
        // The one under way may still have the message: the next has not.
        let first = self.outbox.last + u64::from(self.outbox.again);
        self.outbox.leaves = first;
        let until = Instant::now() + LEAVE_WAIT;
        while let Some((no, write)) = self.outbox.on_way.as_ref().map(|w| (w.no, w.write.clone())) {
            let Some(answer) = write.answer_by(until) else {
                tracing::warn!("outbox: a message was taken back, and the disk has not answered");
                return;
            };
            let done = no >= first && answer != Ok(false);
            self.sends_written(no, answer);
            if done {
                return;
            }
        }
    }

    /// The file has them when this returns `Ok`. An older write does not land
    /// any more, not even if this one fails. `None`: the disk has not answered
    /// by `until`. That is no error: nothing is sent on it, and the write may
    /// still land. Its answer is heard later, if Fini goes on.
    pub(super) fn save_sends(&mut self, until: Instant) -> Option<Result<(), String>> {
        // One at a time: they are made ready under the same name.
        if self.outbox.at_once.is_some() && self.at_once_answers(until).is_none() {
            // It may be older than what is here.
            self.persist();
            return self.no_answer();
        }
        let Some(snap) = self.store.snap(self.listed()) else { return Some(self.save_here()) };
        let w = self.numbered(snap.at_once());
        let (no, write) = (w.no, w.write.clone());
        self.outbox.at_once = Some(w);
        // It has all that changed until now.
        self.outbox.again = false;
        let answer = self.at_once_answers(until.max(Instant::now() + LAST_WAIT));
        if answer.is_none() {
            self.jobs.push(Job::WriteSends { no, write });
            self.wake();
            return self.no_answer();
        }
        answer.map(|a| a.map(|_| ()))
    }

    fn at_once_answers(&mut self, until: Instant) -> Option<Answer> {
        let (no, write) = self.outbox.at_once.as_ref().map(|w| (w.no, w.write.clone()))?;
        let answer = write.answer_by(until)?;
        self.sends_written(no, answer.clone());
        Some(answer)
    }

    /// For the quit question the Outbox is not saved. Nothing else follows.
    fn no_answer<T>(&mut self) -> Option<T> {
        tracing::warn!("outbox: the disk has not answered");
        self.save_failure_read &= self.save_failed;
        self.save_failed = true;
        self.quit_all = true;
        None
    }

    /// A store that has nothing to wait for.
    fn save_here(&mut self) -> Result<(), String> {
        // The error's kind only: its text may quote the file.
        let r = self.store.save(self.listed()).map_err(|e| format!("{:?}", e.kind()));
        self.outbox_said(r.clone(), self.said());
        r
    }

    /// The answer of a write beside the window's thread.
    pub(super) fn sends_written(&mut self, no: u64, result: Answer) {
        let o = &mut self.outbox;
        let Some(w) = o.on_way.take_if(|w| w.no == no).or_else(|| o.at_once.take_if(|w| w.no == no)) else { return };
        let waited = o.leaves > o.told;
        if no > o.told {
            match result {
                // Something newer had its turn, and it is not known what.
                Ok(false) => o.again = true,
                r => {
                    o.told = no;
                    if waited && o.leaves <= no && r.is_err() && self.store.may_send_more(self.listed()) {
                        // Then it is the next write that counts.
                        self.outbox.leaves = no + 1;
                    }
                    self.outbox_said(r.map(|_| ()), w.said);
                }
            }
        }
        if std::mem::take(&mut self.outbox.again) {
            self.persist();
        }
    }

    fn outbox_said(&mut self, result: Result<(), String>, said: Said) {
        if let Err(why) = &result {
            tracing::warn!(why, "outbox: could not be saved");
        }
        let heard = |u: &Unheard| said.has.contains(&u.was);
        for s in self.sends.iter().filter(|s| result.is_ok() && self.outbox.unheard.iter().any(|u| heard(u) && s.was.as_ref() == Some(&u.was))) {
            fini_mime::fault::at("hold", self.held.get(&s.key).map_or(&[], |c| c.body.as_bytes()));
        }
        // Each failure after a save that worked is news.
        self.save_failure_read &= self.save_failed;
        self.save_failed = result.is_err() || self.quit == Some(QuitState::AsDrafts);
        self.quit_all |= self.save_failed;
        self.begin(heard);
        let sends = &self.sends;
        self.outbox.unheard.retain(|u| !said.has.contains(&u.was) && sends.iter().any(|s| s.was.as_ref() == Some(&u.was)));
        if result.is_ok() {
            self.in_outbox = said.has;
        }
        let (go, stay): (Vec<_>, Vec<_>) = std::mem::take(&mut self.outbox.to_go).into_iter().partition(|(t, _)| said.sending.contains(t));
        self.outbox.to_go = stay;
        let go: Vec<_> = go.into_iter().filter(|(t, _)| result.is_ok() || !self.waits_again(t)).collect();
        self.follow_outbox();
        let (stay, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.outbox.drops).into_iter().partition(|(was, ..)| self.unsaved_message(was));
        self.outbox.drops = stay;
        for (_, account, d, subject) in gone {
            self.drop_draft(account, d, Why::Sent, Some(subject));
        }
        self.jobs.extend(go.into_iter().map(|(_, j)| j));
        self.nothing_to_ask();
    }

    /// The save that says "Sending" failed, and a start may still send the
    /// message by itself: then Gmail is not asked, and it waits for a later
    /// try, which saves first.
    fn waits_again(&mut self, t: &Try) -> bool {
        let now = self.now();
        let Some(s) = self.sends.iter_mut().find(|s| Try::of(s) == *t && self.store.still_waits(s)) else { return false };
        tracing::warn!(account = %s.account, key = %s.key, "send: waits, the outbox could not be saved");
        s.state = SendState::Queued { error: NOT_SAVED.into() };
        s.next_try_ms = now + super::rest::growing(s.attempts, 15 * 60 * 1000);
        // The provider was not asked.
        s.attempts = s.attempts.saturating_sub(1);
        true
    }

    /// Sent or taken back meanwhile: the quit question has nothing to ask about.
    fn nothing_to_ask(&mut self) {
        if self.quit == Some(QuitState::Asking) && self.quit_waits() == 0 {
            self.quit = None;
        }
    }

    /// The toasts of these come up: from now on each has its undo time in full.
    fn begin(&mut self, which: impl Fn(&Unheard) -> bool) -> bool {
        let now = self.now();
        let mut any = false;
        for u in self.outbox.unheard.iter_mut().filter(|u| !u.shown && which(u)) {
            u.shown = true;
            any = true;
            let held = self.sends.iter_mut().find(|s| s.state == SendState::Held && s.was.as_ref() == Some(&u.was));
            if let Some(s) = held {
                s.release_at_ms = s.release_at_ms.max(now + u.undo_ms);
                s.next_try_ms = s.release_at_ms;
            }
        }
        self.outbox.begins |= any;
        any
    }

    /// A message whose write has no answer for [`TOAST_WAIT_MS`] gets its
    /// toast all the same, and the file of kept drafts gets the message. It
    /// stays in its hold until there is an answer.
    pub(super) fn toasts_due(&mut self) {
        let now = self.now();
        // The clock may have been set back.
        if self.begin(|u| !(0..TOAST_WAIT_MS).contains(&(now - u.since_ms))) {
            tracing::warn!("outbox: no answer from the disk yet");
            self.keep_kept();
        }
    }

    /// Whether a toast is to come up now, once.
    pub fn toast_begins(&self) -> bool {
        self.outbox.begins
    }

    pub(super) fn toasts_shown(&mut self) {
        self.outbox.begins = false;
    }

    /// Whether the file is still waited for before anything rests on it.
    pub(super) fn unheard(&self, was: &Was) -> bool {
        self.outbox.unheard.iter().any(|u| !u.shown && u.was == *was)
    }

    /// The toast of the send `key` waits for the file.
    pub fn toast_waits(&self, key: &str) -> bool {
        self.sends.iter().any(|s| s.key == key && s.was.as_ref().is_some_and(|w| self.unheard(w)))
    }

    /// Its undo time is not over before a write with it has answered.
    pub(super) fn stays_held(&self, s: &StoredSend) -> bool {
        s.state == SendState::Held && self.outbox.unheard.iter().any(|u| u.undo_ms > 0 && s.was.as_ref() == Some(&u.was))
    }

    /// *Send now*: the person gives up the rest of its undo time.
    pub(super) fn no_undo_time(&mut self, pos: usize) {
        let was = &self.sends[pos].was;
        for u in self.outbox.unheard.iter_mut().filter(|u| was.as_ref() == Some(&u.was)) {
            u.undo_ms = 0;
        }
    }

    /// It is still a message here, and in neither file.
    fn unsaved_message(&self, was: &Was) -> bool {
        self.nowhere(was) && self.sends.iter().any(|s| s.was.as_ref() == Some(was))
    }

    /// Its call waits for a write: Gmail was not asked.
    pub(super) fn waits_for_write(&self, key: &str) -> bool {
        self.outbox.to_go.iter().any(|(t, _)| t.key == key)
    }

    pub(super) fn not_heard_yet(&mut self, was: Was, undo_ms: i64) {
        let since_ms = self.now();
        self.outbox.unheard.push(Unheard { was, since_ms, undo_ms, shown: false });
    }

    /// The message at `pos` is on its way: `job` asks Gmail once the file says so.
    pub(super) fn goes_after_write(&mut self, pos: usize, job: Job) {
        self.outbox.to_go.push((Try::of(&self.sends[pos]), job));
    }

    /// A draft that Gmail made for a message: it goes, but not before a file
    /// has the message.
    pub(super) fn drop_once_filed(&mut self, composer: ComposerId, account: AccountId, d: ProviderDraft) {
        let of = self.sends.iter().find(|s| self.held.get(&s.key).is_some_and(|c| c.id == composer));
        let (was, subject) = (of.and_then(|s| s.was.clone()), of.map(|s| s.snapshot.subject.clone()));
        match was.filter(|w| self.nowhere(w)) {
            Some(was) => self.outbox.drops.push((was, account, d, subject.unwrap_or_default())),
            None => self.drop_draft(account, d, Why::Sent, subject),
        }
    }

    /// Nothing of a removed account waits for a write.
    pub(super) fn outbox_left(&mut self, account: &AccountId) {
        self.outbox.to_go.retain(|(_, j)| !matches!(j, Job::Send { account: a, .. } if a == account));
        self.outbox.drops.retain(|(_, a, ..)| a != account);
    }
}
