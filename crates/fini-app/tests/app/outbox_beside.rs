//! The Outbox's file is written beside the window's thread (REQ-CMP-38,
//! decisions.md D236): what waits for a write's answer. Made-up mail and local
//! mocks only.

use super::compose::{env, Env};
use fini_app::compose::composer::ComposerId;
use fini_app::compose::engine::{ComposeEngine, Done, Job, JobFuture, QuitCase, QuitState};
use fini_app::compose::outbox_write::{LEAVE_WAIT, SAVE_WAIT, TOAST_WAIT_MS};
use fini_app::compose::store::{JsonFileStore, SendState};
use fini_app::state::toast::Toast;
use fini_app::views::main::model::WindowModel;
use fini_app::compose;
use fini_core::ids::AccountId;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// This Mac's disk answers at once: what waits to be written is written.
pub fn disk(e: &mut ComposeEngine) {
    while let Some(i) = e.jobs.iter().position(|j| matches!(j, Job::WriteSends { .. })) {
        let Job::WriteSends { no, write } = e.jobs.remove(i) else { unreachable!() };
        e.apply(Done::SendsWritten { no, result: write.run() });
    }
}

pub struct Rig {
    pub env: Env,
    dir: tempfile::TempDir,
}

pub fn rig() -> Rig {
    let r = Rig { env: env(), dir: tempfile::tempdir().unwrap() };
    let mut e = r.env.eng.borrow_mut();
    e.set_store(Box::new(JsonFileStore::new(r.outbox())));
    e.recovered = true;
    e.keep_drafts_in(r.drafts());
    drop(e);
    r.env.eng.borrow_mut().take_jobs();
    r
}

/// Work that was started and has not ended.
struct UnderWay(Vec<JobFuture>);

impl Rig {
    pub fn outbox(&self) -> PathBuf {
        self.dir.path().join("outbox-2.json")
    }
    fn drafts(&self) -> PathBuf {
        self.dir.path().join("drafts.json")
    }
    fn in_outbox(&self, words: &str) -> bool {
        std::fs::read_to_string(self.outbox()).is_ok_and(|t| t.contains(words))
    }
    fn in_drafts(&self, words: &str) -> bool {
        std::fs::read_to_string(self.drafts()).is_ok_and(|t| t.contains(words))
    }
    /// No write of the Outbox works, or they work again.
    pub fn outbox_blocked(&self, yes: bool) {
        for name in ["outbox-2.tmp", "outbox-2.beside.tmp"] {
            let p = self.dir.path().join(name);
            if yes { std::fs::create_dir(p) } else { std::fs::remove_dir(p) }.unwrap();
        }
    }
    /// A message that no save to Gmail was started for.
    pub fn written(&self, words: &str) -> ComposerId {
        let mut e = self.env.eng.borrow_mut();
        let id = e.new_message(&AccountId::new("me"));
        let c = e.get_mut(id).unwrap();
        (c.to, c.subject, c.body) = ("kate@client.example".into(), words.into(), words.into());
        c.touch(0);
        id
    }
    pub fn send(&self, id: ComposerId) -> String {
        self.env.eng.borrow_mut().hold(id, None).unwrap().0
    }
    /// Take what was started. It goes on when the test says so.
    fn started(&self) -> UnderWay {
        UnderWay(compose::job_futures(&self.env.eng))
    }
    fn ends(&self, w: UnderWay) {
        for f in w.0 {
            if let Some(d) = self.env.rt.block_on(f) {
                self.env.eng.borrow_mut().apply(d);
            }
        }
    }
    fn tick(&self) {
        compose::tick_engine(&self.env.shared, &self.env.eng);
    }
    pub fn go(&self) {
        for _ in 0..3 {
            self.tick();
            self.env.rt.block_on(compose::pump(&self.env.eng));
        }
    }
    /// What waits to be started: writes of the Outbox, and calls that send.
    fn waiting(&self) -> (usize, usize) {
        let e = self.env.eng.borrow();
        let n = |f: fn(&Job) -> bool| e.jobs.iter().filter(|j| f(j)).count();
        (n(|j| matches!(j, Job::WriteSends { .. })), n(|j| matches!(j, Job::Send { .. })))
    }
    pub fn sent(&self) -> usize {
        self.env.sent(&self.env.me).len()
    }
    fn unsaved(&self) -> usize {
        self.env.eng.borrow().unsaved_sends().len()
    }
}

/// Send comes back before the file has the message. It is in the Outbox from
/// then on, and counts as saved only once the write has answered.
#[test]
fn cmp_38_send_does_not_wait_for_the_write() {
    let r = rig();
    r.send(r.written("plan"));
    assert_eq!(r.env.eng.borrow().sends.len(), 1);
    assert!(!r.outbox().exists());
    assert_eq!((r.waiting(), r.unsaved()), ((1, 0), 1));
    let write = r.started();
    assert_eq!(r.unsaved(), 1, "a write under way counts once it has answered");
    r.ends(write);
    assert!(r.in_outbox("plan") && r.unsaved() == 0 && !r.env.eng.borrow().save_failed);
}

/// The provider is asked once the write that says so has answered. An older
/// write that ends first says nothing about it.
#[test]
fn cmp_38_the_provider_is_asked_after_the_write_that_says_so() {
    let r = rig();
    r.send(r.written("plan"));
    r.ends(r.started());
    // Another write of the message as held, for whatever reason.
    r.env.eng.borrow_mut().persist();
    let first = r.started();
    for _ in 0..3 {
        r.env.advance(10_001);
        r.tick();
    }
    assert_eq!(r.env.eng.borrow().sends[0].state, SendState::Sending);
    assert_eq!(r.waiting(), (0, 0), "one write at a time, and no call");
    r.ends(first);
    assert_eq!(r.waiting(), (1, 0), "the file has it as held");
    let second = r.started();
    assert_eq!((r.waiting(), r.sent()), ((0, 0), 0));
    r.ends(second);
    assert_eq!(r.waiting().1, 1, "the file has it as on its way");
    r.go();
    assert_eq!(r.sent(), 1);
    assert!(!r.in_outbox("plan"));
}

/// A write that ends with an error, or stops, is an answer: the message goes.
#[test]
fn cmp_38_an_error_is_an_answer() {
    let r = rig();
    r.outbox_blocked(true);
    r.send(r.written("plan"));
    r.go();
    assert!(r.env.eng.borrow().save_failed);
    assert!(r.in_drafts("plan"), "the other file has it");
    assert_eq!((r.unsaved(), r.sent()), (0, 0));
    r.env.advance(10_001);
    r.go();
    assert_eq!(r.sent(), 1);
}

/// The kept draft stays on this Mac until the Outbox's file has the message,
/// also when the file of drafts is written in between.
#[test]
fn cmp_56_the_kept_draft_stays_until_the_outbox_has_the_message() {
    for between in [true, false] {
        let r = rig();
        r.env.me.gmail.go_offline();
        let id = r.written("plan");
        r.env.eng.borrow_mut().save_now(id);
        r.go();
        assert!(r.in_drafts("plan"), "kept, as Gmail did not get it");
        r.send(id);
        let write = r.started();
        assert!(r.in_drafts("plan"));
        if between {
            let other = r.written("other");
            r.env.eng.borrow_mut().save_now(other);
            r.go();
            assert!(r.in_drafts("other") && r.in_drafts("plan"));
        }
        r.ends(write);
        r.go();
        assert!(r.in_outbox("plan") && !r.in_drafts("plan"), "between: {between}");
        assert_eq!(r.in_drafts("other"), between);
    }
}

/// Gmail's draft too: one that was saved during Send goes after the write.
#[test]
fn cmp_38_gmails_draft_stays_until_the_outbox_has_the_message() {
    let r = rig();
    let id = r.written("plan");
    r.env.eng.borrow_mut().save_now(id);
    let save = r.started();
    r.send(r.written("other"));
    let others = r.started();
    r.send(id);
    r.ends(save);
    let drops = || r.env.eng.borrow().jobs.iter().any(|j| matches!(j, Job::DropDraft { .. }));
    assert!(!drops(), "no write has answered");
    r.ends(others);
    assert!(!drops(), "another message's write says nothing about this one");
    let write = r.started();
    r.go();
    assert_eq!(r.env.drafts(&r.env.me).len(), 1);
    r.ends(write);
    r.go();
    assert_eq!((r.env.drafts(&r.env.me).len(), r.in_outbox("plan")), (0, true));
}

/// A message the file of drafts could not take is written there again at the
/// next save of the Outbox.
#[test]
fn cmp_56_the_file_of_drafts_is_tried_again() {
    let r = rig();
    r.outbox_blocked(true);
    std::fs::create_dir(r.drafts()).unwrap();
    r.send(r.written("one"));
    r.go();
    assert_eq!(r.unsaved(), 1);
    std::fs::remove_dir(r.drafts()).unwrap();
    // The same messages, saved once more.
    r.env.eng.borrow_mut().persist();
    r.go();
    assert_eq!((r.unsaved(), r.in_drafts("one")), (0, true));
}

/// What counts is what the write of that file really had.
#[test]
fn cmp_56_a_message_counts_once_the_write_with_it_has_answered() {
    let r = rig();
    r.outbox_blocked(true);
    std::fs::create_dir(r.drafts()).unwrap();
    r.env.me.gmail.go_offline();
    r.send(r.written("one"));
    r.go();
    std::fs::remove_dir(r.drafts()).unwrap();
    let id = r.written("two");
    r.env.eng.borrow_mut().save_now(id);
    r.ends(r.started());
    let write = r.started();
    assert_eq!(r.unsaved(), 1, "that write has not answered");
    r.ends(write);
    assert_eq!((r.unsaved(), r.in_drafts("one")), (0, true));
}

/// A removal writes at once. The write that was under way does not bring the
/// message back, and the call that waited for it is not made.
#[test]
fn sec_29_a_write_under_way_brings_nothing_of_the_account_back() {
    let me = AccountId::new("me");
    for due in [false, true] {
        let r = rig();
        r.send(r.written("plan"));
        let write = r.started();
        if due {
            r.env.advance(10_001);
            r.tick();
        }
        assert_eq!(r.env.eng.borrow().unsent_of(&me).messages, 1, "due: {due}");
        assert!(r.env.eng.borrow_mut().remove_account(&me).written);
        r.ends(write);
        r.go();
        assert!(!r.in_outbox("plan") && !r.in_drafts("plan"), "due: {due}");
        assert_eq!((r.sent(), r.env.eng.borrow().sends.len()), (0, 0), "due: {due}");
    }
}

/// Released, and the write that says so has not ended: the provider was not
/// asked, so the message is counted, and goes with its account.
#[test]
fn sec_29_a_released_message_that_waits_for_its_write_goes_with_the_account() {
    let me = AccountId::new("me");
    let r = rig();
    r.send(r.written("plan"));
    r.ends(r.started());
    r.env.advance(10_001);
    r.tick();
    let write = r.started();
    assert_eq!((r.state(), r.waiting()), (SendState::Sending, (0, 0)));
    assert_eq!(r.env.eng.borrow().unsent_of(&me).messages, 1);
    assert!(r.env.eng.borrow_mut().remove_account(&me).written);
    r.ends(write);
    r.go();
    assert_eq!((r.sent(), r.env.eng.borrow().sends.len(), r.next_start()), (0, 0, (0, 0)));
}

/// Something newer had its turn meanwhile: the file is written once more.
#[test]
fn cmp_38_a_write_that_was_too_late_is_followed_by_another() {
    let r = rig();
    r.send(r.written("plan"));
    let Some(Job::WriteSends { no, .. }) = r.env.eng.borrow_mut().take_jobs().pop() else { panic!("a write") };
    r.env.eng.borrow_mut().apply(Done::SendsWritten { no, result: Ok(false) });
    assert_eq!((r.waiting(), r.unsaved()), ((1, 0), 1));
    r.ends(r.started());
    assert!(r.in_outbox("plan") && r.unsaved() == 0);
}

/// The file of drafts is not written for a message whose own write is still
/// to come.
#[test]
fn cmp_56_a_message_whose_write_is_to_come_is_not_in_the_file_of_drafts() {
    let r = rig();
    r.send(r.written("one"));
    let write = r.started();
    r.send(r.written("two"));
    r.ends(write);
    assert!(r.in_outbox("one") && !r.in_outbox("two"));
    assert_eq!((r.unsaved(), r.drafts().exists()), (1, false));
    r.go();
    assert!(r.in_outbox("two") && !r.drafts().exists());
}

/// The file was saved at once after a write landed: its late answer says
/// nothing any more.
#[test]
fn cmp_38_the_answer_of_a_write_that_was_overtaken_says_nothing() {
    let r = rig();
    r.send(r.written("one"));
    let done: Vec<_> = r.started().0.into_iter().filter_map(|f| r.env.rt.block_on(f)).collect();
    r.send(r.written("two"));
    // It has no message, and its removal saves the Outbox at once.
    assert!(r.env.eng.borrow_mut().remove_account(&AccountId::new("dev")).written);
    assert_eq!(r.unsaved(), 0);
    done.into_iter().for_each(|d| r.env.eng.borrow_mut().apply(d));
    assert!(r.unsaved() == 0 && r.in_outbox("one") && r.in_outbox("two"));
    assert!(!r.drafts().exists(), "the Outbox's file has both");
}

/// The Outbox could not be saved, and then it could: the file of drafts lets
/// the message go.
#[test]
fn cmp_56_the_file_of_drafts_lets_a_message_go_once_the_outbox_has_it() {
    let r = rig();
    r.outbox_blocked(true);
    r.send(r.written("one"));
    r.go();
    assert!(r.in_drafts("one"));
    r.outbox_blocked(false);
    r.env.eng.borrow_mut().persist();
    r.go();
    assert!(r.in_outbox("one") && !r.in_drafts("one"));
}

// ------------------------------------------------ the toast and the undo time

impl Rig {
    /// Write a message in a compose window and press Send there.
    fn pressed(&self, w: &mut WindowModel, words: &str) -> WindowModel {
        w.run("fini.compose");
        let mut cw = self.env.compose_window(w);
        self.env.type_field(&mut cw, "kate@client.example");
        self.env.type_body(&mut cw, words);
        self.env.eng.borrow_mut().jobs.retain(|j| matches!(j, Job::WriteSends { .. }));
        cw.run("fini.send");
        cw
    }
    fn left(&self) -> i64 {
        let e = self.env.eng.borrow();
        e.sends[0].release_at_ms - e.now()
    }
    fn state(&self) -> SendState {
        self.env.eng.borrow().sends[0].state.clone()
    }
    /// What the next start finds: the messages of the Outbox, and the drafts.
    fn next_start(&self) -> (usize, usize) {
        let mut e = ComposeEngine::default();
        e.set_clock(self.env.eng.borrow().now());
        e.keep_drafts_in(self.drafts());
        e.set_store(Box::new(JsonFileStore::new(self.outbox())));
        (e.sends.len(), e.composers.len())
    }
}

fn toast(w: &mut WindowModel) -> Option<String> {
    w.run("fini.compose.tick");
    w.toast.as_deref().map(str::to_string)
}

/// The toast comes when the file has the message, and the undo time is whole
/// from then on. The file has the time from the press.
#[test]
fn cmp_38_the_toast_and_the_whole_undo_time_come_after_the_write() {
    for error in [false, true] {
        let r = rig();
        if error {
            r.outbox_blocked(true);
        }
        let mut w = r.env.window();
        let mut cw = r.pressed(&mut w, "plan");
        let press = r.env.eng.borrow().sends[0].release_at_ms;
        assert_eq!((toast(&mut cw), toast(&mut w)), (None, None), "not saved yet");
        assert!(r.env.eng.borrow().held_keys().len() == 1, "Undo is there already");
        let write = r.started();
        r.env.advance(4_000);
        assert_eq!((toast(&mut cw), toast(&mut w)), (None, None));
        r.ends(write);
        assert_eq!(r.left(), 10_000, "error: {error}");
        assert_eq!(toast(&mut w).as_deref(), Some("Sending in 10 s · Undo"));
        assert_eq!(toast(&mut cw).as_deref(), Some("Sending in 10 s · Undo"));
        if !error {
            assert!(std::fs::read_to_string(r.outbox()).unwrap().contains(&press.to_string()));
        }
        r.env.advance(9_999);
        r.go();
        assert_eq!((r.state(), r.sent()), (SendState::Held, 0), "not one moment early");
        r.env.advance(1);
        r.go();
        assert_eq!(r.sent(), 1, "error: {error}");
        assert_eq!(toast(&mut w).as_deref(), Some("Message sent"));
    }
}

/// The window that sent it shows the countdown in place of an older toast.
#[test]
fn cmp_28_the_toast_takes_the_place_of_an_older_one_once_it_comes() {
    let r = rig();
    let mut w = r.env.window();
    let mut cw = r.pressed(&mut w, "plan");
    cw.toast = Some(Toast::from("Older"));
    assert_eq!(toast(&mut cw).as_deref(), Some("Older"));
    r.ends(r.started());
    assert_eq!(toast(&mut cw).as_deref(), Some("Sending in 10 s · Undo"));
    // A newer one has its time first, as before.
    cw.toast = Some(Toast::from("Newer"));
    assert_eq!(toast(&mut cw).as_deref(), Some("Newer"));
}

/// Taken back before the toast came: none comes, also not another send's.
#[test]
fn cmp_29_no_toast_comes_for_a_message_taken_back_before_it() {
    let r = rig();
    let mut w = r.env.window();
    r.pressed(&mut w, "one");
    r.ends(r.started());
    assert!(toast(&mut w).is_some());
    r.env.advance(1_000);
    let mut cw = r.pressed(&mut w, "two");
    let write = r.started();
    let key = r.env.eng.borrow().sends[1].key.clone();
    assert!(r.env.eng.borrow_mut().cancel_hold(&key).is_some());
    cw.toast = Some(Toast::from("Send cancelled"));
    r.ends(write);
    r.ends(r.started());
    assert_eq!(toast(&mut cw).as_deref(), Some("Send cancelled"));
    assert_eq!(toast(&mut w).as_deref(), Some("Sending in 9 s · Undo"), "the first one goes on");
}

/// The same draft sent again after Undo: its key is the same, and its toast
/// waits for its own write.
#[test]
fn cmp_28_a_draft_sent_again_waits_for_its_own_write() {
    let r = rig();
    let mut w = r.env.window();
    let id = r.written("plan");
    r.env.eng.borrow_mut().get_mut(id).unwrap().draft_id = Some("d1".into());
    let key = r.send(id);
    r.ends(r.started());
    assert!(toast(&mut w).unwrap().starts_with("Sending in"));
    r.env.eng.borrow_mut().cancel_hold(&key).unwrap();
    r.ends(r.started());
    assert_eq!(r.send(id), key);
    assert_eq!(toast(&mut w), None);
    r.ends(r.started());
    assert_eq!(toast(&mut w).as_deref(), Some("Sending in 10 s · Undo"));
}

/// The disk does not answer. After 10 s the toast comes, with the whole undo
/// time, and the other file gets the message. It is not sent, however long
/// that lasts: only an answer leads to that.
#[test]
fn cmp_38_a_disk_that_does_not_answer_sends_nothing() {
    let r = rig();
    let mut w = r.env.window();
    r.pressed(&mut w, "plan");
    let write = r.started();
    r.env.advance(TOAST_WAIT_MS - 1);
    assert_eq!(toast(&mut w), None);
    r.go();
    assert!(!r.in_drafts("plan"));
    r.env.advance(1);
    assert_eq!(toast(&mut w).as_deref(), Some("Sending in 10 s · Undo"));
    assert_eq!(r.left(), 10_000);
    assert!(!r.drafts().exists(), "not on the window's thread");
    r.go();
    assert!(r.in_drafts("plan") && r.unsaved() == 0 && !r.env.eng.borrow().save_failed);
    assert_eq!(r.next_start(), (0, 1), "a draft");
    for _ in 0..4 {
        r.env.advance(9_000);
        r.go();
    }
    assert_eq!((r.state(), r.sent()), (SendState::Held, 0));
    assert_eq!(toast(&mut w).as_deref(), Some("Sending in 0 s · Undo"));
    // The late write lands: one message, and the Outbox's counts.
    r.ends(write);
    assert!(r.in_outbox("plan"));
    assert_eq!(r.next_start(), (1, 0));
    r.go();
    assert_eq!(r.sent(), 1, "its time was over");
    r.go();
    assert_eq!((r.in_outbox("plan"), r.in_drafts("plan"), r.next_start()), (false, false, (0, 0)));
}

/// The answer comes after the toast: the undo time does not start again.
#[test]
fn cmp_38_the_undo_time_starts_once() {
    let r = rig();
    r.send(r.written("plan"));
    let write = r.started();
    r.env.advance(TOAST_WAIT_MS);
    r.tick();
    r.env.advance(3_000);
    r.ends(write);
    assert_eq!(r.left(), 7_000);
}

/// An answer that comes long after the undo time: Fini asks, as after a sleep.
#[test]
fn cmp_40_an_answer_long_after_the_undo_time_asks() {
    let r = rig();
    r.send(r.written("plan"));
    let write = r.started();
    r.env.advance(TOAST_WAIT_MS);
    r.go();
    r.env.advance(16 * 60_000);
    r.go();
    assert_eq!(r.state(), SendState::Held);
    r.ends(write);
    r.go();
    assert_eq!((r.state(), r.sent()), (SendState::Overdue, 0));
}

/// Both orders of the two files, and a crash after each step: the next start
/// has the message once.
#[test]
fn cmp_56_the_next_start_has_it_once_whichever_file_was_first() {
    for outbox_first in [false, true] {
        let r = rig();
        r.send(r.written("plan"));
        let outbox = r.started();
        r.env.advance(TOAST_WAIT_MS);
        r.tick();
        let drafts = r.started();
        assert_eq!(r.next_start(), (0, 0), "in neither yet");
        let (one, two) = if outbox_first { (outbox, drafts) } else { (drafts, outbox) };
        r.ends(one);
        assert_eq!(r.next_start(), if outbox_first { (1, 0) } else { (0, 1) });
        // The other file is written, and Fini has not heard of it.
        let done: Vec<_> = two.0.into_iter().filter_map(|f| r.env.rt.block_on(f)).collect();
        assert!(r.in_outbox("plan") && r.in_drafts("plan"));
        let both = [r.outbox(), r.drafts()].map(|p| std::fs::read(p).unwrap());
        assert_eq!(r.next_start(), (1, 0), "outbox first: {outbox_first}");
        for (p, b) in [r.outbox(), r.drafts()].into_iter().zip(both) {
            std::fs::write(p, b).unwrap();
        }
        done.into_iter().for_each(|d| r.env.eng.borrow_mut().apply(d));
        r.env.advance(20_000);
        r.go();
        assert_eq!((r.sent(), r.next_start()), (1, (0, 0)), "outbox first: {outbox_first}");
    }
}

/// The file of drafts had the message only when the Outbox was done with it:
/// it is written once more, without it.
#[test]
fn cmp_56_a_late_write_of_the_drafts_leaves_no_sent_message() {
    let r = rig();
    r.send(r.written("plan"));
    let outbox = r.started();
    r.env.advance(TOAST_WAIT_MS);
    r.tick();
    let drafts = r.started();
    r.ends(outbox);
    r.env.advance(20_000);
    r.go();
    assert_eq!(r.sent(), 1);
    r.ends(drafts);
    r.go();
    assert_eq!((r.in_drafts("plan"), r.next_start()), (false, (0, 0)));
}

/// *Send now* waits for the write that says so, and nothing says "sent"
/// before the provider has answered.
#[test]
fn cmp_31_send_now_waits_for_its_write() {
    let r = rig();
    let mut w = r.env.window();
    r.pressed(&mut w, "plan");
    let first = r.started();
    r.env.advance(TOAST_WAIT_MS);
    assert!(toast(&mut w).unwrap().starts_with("Sending in"));
    let key = r.env.eng.borrow().sends[0].key.clone();
    r.env.eng.borrow_mut().outbox_action(&key, "send_now");
    assert_eq!(r.state(), SendState::Sending);
    let sending = Some("Sending…".to_string());
    assert_eq!((toast(&mut w), r.waiting().1), (sending.clone(), 0));
    r.ends(first);
    assert_eq!((toast(&mut w), r.waiting().1, r.sent()), (sending.clone(), 0, 0), "that write had it as held");
    r.ends(r.started());
    assert_eq!((toast(&mut w), r.waiting().1, r.sent()), (sending, 1, 0));
    r.go();
    assert_eq!((r.sent(), toast(&mut w).as_deref()), (1, Some("Message sent")));
}

/// With no undo time nothing is held, and the call waits for the write.
#[test]
fn cmp_28_without_an_undo_time_it_is_released_at_once() {
    let r = rig();
    r.env.eng.borrow_mut().settings.undo_secs = 0;
    let mut w = r.env.window();
    r.pressed(&mut w, "plan");
    assert_eq!((r.state(), r.waiting().1, r.sent()), (SendState::Sending, 0, 0));
    r.go();
    assert_eq!(r.sent(), 1);
}

/// A quit while the message has no answer yet asks about it, before and after
/// the toast, and says how things are.
#[test]
fn cmp_38_a_quit_before_the_answer_asks() {
    for over in [false, true] {
        for blocked in [false, true] {
            let r = rig();
            let mut w = r.env.window();
            r.pressed(&mut w, "plan");
            let write = r.started();
            if over {
                r.env.advance(TOAST_WAIT_MS);
                r.tick();
            }
            assert_eq!(r.unsaved(), 1);
            if blocked {
                r.outbox_blocked(true);
            }
            w.run("app.quit");
            let e = r.env.eng.borrow();
            let case = format!("over {over}, blocked {blocked}");
            assert_eq!((e.quit.clone(), e.quit_waits()), (Some(QuitState::Asking), 1), "{case}");
            assert_eq!(e.quit_case(), if blocked { QuitCase::Drafts } else { QuitCase::Later }, "{case}");
            assert_eq!(e.unsaved_sends().len(), 0, "{case}: one of the files has it by now");
            drop(e);
            assert_eq!(r.next_start(), if blocked { (0, 1) } else { (1, 0) }, "{case}");
            drop(write);
        }
    }
}

/// The write that says "on its way" stops half-way. The message goes, as
/// after any error, and the file is marked: a start asks and sends nothing.
#[test]
fn cmp_31_a_write_that_stops_marks_the_file() {
    for crash in [true, false] {
        let r = rig();
        let stops = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut store = JsonFileStore::new(r.outbox());
        let s = stops.clone();
        store.on_ready = std::sync::Arc::new(move |_| {
            assert!(!s.load(std::sync::atomic::Ordering::SeqCst), "made to stop");
            Ok(())
        });
        r.env.eng.borrow_mut().set_store(Box::new(store));
        r.env.eng.borrow_mut().recovered = true;
        r.send(r.written("plan"));
        r.go();
        assert!(r.in_outbox("plan"));
        stops.store(true, std::sync::atomic::Ordering::SeqCst);
        r.env.advance(10_000);
        r.tick();
        r.ends(r.started());
        assert!(r.env.eng.borrow().save_failed);
        assert_eq!(r.waiting().1, 1, "an error is an answer");
        if crash {
            // Gmail takes it, and Fini never hears of it.
            for f in r.started().0 {
                let _ = r.env.rt.block_on(f);
            }
            assert_eq!(r.sent(), 1);
            let mut e = ComposeEngine::default();
            e.set_clock(r.env.eng.borrow().now());
            e.set_store(Box::new(JsonFileStore::new(r.outbox())));
            e.recover();
            assert_eq!(e.sends.len(), 1);
            assert!(e.sends[0].asks_if_sent(), "{:?}", e.sends[0].state);
        } else {
            stops.store(false, std::sync::atomic::Ordering::SeqCst);
            r.go();
            assert_eq!((r.sent(), r.in_outbox("plan")), (1, false));
            assert_eq!(r.next_start(), (0, 0), "written again, and the mark is gone");
        }
    }
}

// ------------------------------------------- taken back, and the disk is slow

/// A disk that keeps every write waiting on its own thread while it is shut.
#[derive(Clone, Default)]
pub struct Gate(std::sync::Arc<(std::sync::Mutex<(bool, usize)>, std::sync::Condvar)>);

impl Gate {
    pub fn shut(&self, yes: bool) {
        self.0 .0.lock().unwrap().0 = yes;
        self.0 .1.notify_all();
    }
    pub fn store(&self, path: PathBuf) -> JsonFileStore {
        let mut store = JsonFileStore::new(path);
        store.on_ready = self.waits();
        store
    }
    fn waits(&self) -> fini_app::compose::store::OnPath {
        let g = self.0.clone();
        std::sync::Arc::new(move |_| {
            let mut s = g.0.lock().unwrap();
            s.1 += 1;
            g.1.notify_all();
            drop(g.1.wait_while(s, |s| s.0).unwrap());
            Ok(())
        })
    }
    /// Wait until this many writes in all have come to the gate.
    pub fn came(&self, n: usize) {
        let s = self.0 .0.lock().unwrap();
        let (s, _) = self.0 .1.wait_timeout_while(s, Duration::from_secs(5), |s| s.1 < n).unwrap();
        assert!(s.1 >= n, "{} writes", s.1);
    }
}

/// A test that fails must end too, and its threads wait at the gate.
impl Drop for Gate {
    fn drop(&mut self) {
        self.0 .0.lock().unwrap_or_else(|e| e.into_inner()).0 = false;
        self.0 .1.notify_all();
    }
}

type Running = Vec<tokio::task::JoinHandle<Option<Done>>>;

impl Rig {
    fn gated(&self) -> Gate {
        let g = Gate::default();
        let mut e = self.env.eng.borrow_mut();
        e.set_store(Box::new(g.store(self.outbox())));
        e.recovered = true;
        g
    }
    /// What waits is started on the app's threads, and goes on by itself.
    fn run(&self) -> Running {
        self.started().0.into_iter().map(|f| self.env.rt.spawn(f)).collect()
    }
    fn answers(&self, w: Running) {
        for h in w {
            if let Some(d) = self.env.rt.block_on(h).unwrap() {
                self.env.eng.borrow_mut().apply(d);
            }
        }
    }
    /// Take it back, and how long that held the window.
    fn take_back(&self, how: &str, key: &str) -> Duration {
        let t = Instant::now();
        let mut e = self.env.eng.borrow_mut();
        match how {
            "undo" => assert!(e.cancel_hold(key).is_some()),
            _ => assert_eq!(e.outbox_action(key, how).is_some(), how == "edit"),
        }
        assert!(e.sends.is_empty());
        t.elapsed()
    }
    /// How many messages a start finds in the Outbox after a crash now.
    fn after_a_crash(&self) -> usize {
        std::fs::read_to_string(self.outbox()).map_or(0, |t| t.lines().count() - 1)
    }
}

const HOW: [&str; 3] = ["undo", "edit", "discard"];

/// Taken back: the file is without the message when the window goes on, so a
/// crash at that moment sends nothing.
#[test]
fn cmp_29_a_message_taken_back_is_out_of_the_file_at_once() {
    for how in HOW {
        let r = rig();
        let key = r.send(r.written("plan"));
        r.ends(r.started());
        assert_eq!(r.after_a_crash(), 1);
        assert!(r.take_back(how, &key) < Duration::from_secs(1));
        assert_eq!((r.after_a_crash(), r.next_start().0), (0, 0), "{how}");
        r.env.advance(60_000);
        r.go();
        assert_eq!((r.sent(), r.after_a_crash()), (0, 0), "{how}");
    }
}

/// Settings loses the account of a message that the file does not have yet, and
/// the account comes back before the disk answers: the person is asked (D260).
#[test]
fn cmp_40_an_account_that_goes_and_comes_back_during_the_write_asks() {
    let r = rig();
    let key = r.send(r.written("plan"));
    let write = r.started();
    let me = AccountId::new("me");
    let backend = r.env.eng.borrow().backends[&me].clone();
    r.env.eng.borrow_mut().unregister(&me);
    r.tick();
    assert_eq!(r.env.eng.borrow().sends[0].state, SendState::Overdue);
    r.env.eng.borrow_mut().register(me, backend);
    r.ends(write);
    r.env.advance(60_000);
    r.go();
    assert_eq!((r.sent(), r.env.eng.borrow().overdue_asked().is_some()), (0, true));
    r.env.eng.borrow_mut().outbox_action(&key, "send_now");
    r.go();
    assert_eq!((r.sent(), r.in_outbox("plan")), (1, false));
}

/// The same for one that waits after a try that failed: the file still says
/// that it is on its way, and a start would try it again.
#[test]
fn cmp_31_a_queued_message_taken_back_is_out_of_the_file_at_once() {
    for how in ["edit", "discard"] {
        let r = rig();
        let key = r.send(r.written("plan"));
        r.ends(r.started());
        r.env.advance(10_000);
        r.tick();
        r.ends(r.started());
        r.env.eng.borrow_mut().take_jobs();
        let error = fini_core::SendError::Transient("busy".into());
        r.env.eng.borrow_mut().apply(Done::Sent { key: key.clone(), result: Err(error) });
        assert!(std::fs::read_to_string(r.outbox()).unwrap().contains("\"Sending\""), "the next write has not started");
        r.take_back(how, &key);
        assert_eq!(r.after_a_crash(), 0, "{how}");
    }
}

/// The write under way has the message and ends within the second: the next
/// one, without it, is waited for too.
#[test]
fn cmp_29_taken_back_during_a_write_it_waits_for_the_next_one() {
    for how in HOW {
        let r = rig();
        let gate = r.gated();
        gate.shut(true);
        let key = r.send(r.written("plan"));
        let write = r.run();
        gate.came(1);
        let g = gate.clone();
        let opens = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            g.shut(false);
        });
        let held = r.take_back(how, &key);
        assert!(held >= Duration::from_millis(150) && held < Duration::from_secs(1), "{how}: {held:?}");
        assert_eq!(r.after_a_crash(), 0, "{how}");
        opens.join().unwrap();
        // The app hears of both writes later, and that changes nothing.
        r.answers(write);
        r.env.advance(60_000);
        r.go();
        assert_eq!((r.sent(), r.after_a_crash(), r.env.eng.borrow().outbox_waits()), (0, 0, false), "{how}");
    }
}

/// The disk does not answer: the window is free after a second. The late
/// write lands with the message, and the next one takes it out again.
#[test]
fn cmp_29_a_disk_that_does_not_answer_holds_the_window_for_a_second() {
    for how in HOW {
        let r = rig();
        let gate = r.gated();
        gate.shut(true);
        let key = r.send(r.written("plan"));
        let write = r.run();
        gate.came(1);
        let held = r.take_back(how, &key);
        assert!(held >= LEAVE_WAIT && held < LEAVE_WAIT * 2, "{how}: {held:?}");
        r.env.advance(60_000);
        r.tick();
        assert_eq!(r.waiting(), (0, 0), "{how}: nothing is sent");
        gate.shut(false);
        r.answers(write);
        r.go();
        assert_eq!((r.sent(), r.after_a_crash()), (0, 0), "{how}");
        assert_eq!(r.next_start().0, 0, "{how}");
    }
}

/// An error is an answer here too: the window does not wait for more.
#[test]
fn cmp_29_an_error_ends_the_wait() {
    let r = rig();
    let key = r.send(r.written("plan"));
    // With none left, the file would just be deleted.
    r.send(r.written("other"));
    r.go();
    r.outbox_blocked(true);
    let t = Instant::now();
    let mut e = r.env.eng.borrow_mut();
    assert!(e.cancel_hold(&key).is_some());
    assert!(t.elapsed() < Duration::from_millis(900));
    assert!(e.save_failed && !e.outbox_waits());
}

// ------------------------------------------------- saved at once, and it hangs

/// A removal does not wait for ever: the account counts as not removed whole.
/// Once the disk answers, the file is without its message.
#[test]
fn sec_29_a_removal_on_a_disk_that_does_not_answer() {
    let r = rig();
    let gate = r.gated();
    r.send(r.written("plan"));
    r.ends(r.started());
    gate.shut(true);
    let t = Instant::now();
    let done = r.env.eng.borrow_mut().remove_account(&AccountId::new("me"));
    assert!(t.elapsed() >= SAVE_WAIT && t.elapsed() < SAVE_WAIT * 2, "{:?}", t.elapsed());
    assert!(!done.written && r.in_outbox("plan"));
    gate.shut(false);
    r.go();
    assert_eq!((r.after_a_crash(), r.env.eng.borrow().outbox_waits(), r.sent()), (0, false, 0));
}

/// A save at once hangs beside a slow write, and more changes: when the disk
/// answers, in whatever order, the file has what is here now.
#[test]
fn cmp_38_the_newest_write_counts_whichever_answers_first() {
    for newest_first in [false, true] {
        let r = rig();
        let gate = r.gated();
        gate.shut(true);
        let one = r.send(r.written("one"));
        let first = r.run();
        gate.came(1);
        let mut w = r.env.window();
        w.run("app.quit");
        gate.came(2);
        for copy in ["outbox-2.beside.tmp", "outbox-2.tmp"] {
            assert!(r.dir.path().join(copy).is_file(), "each write has a copy of its own: {copy}");
        }
        assert_eq!(r.env.eng.borrow().quit, Some(QuitState::Asking));
        r.env.eng.borrow_mut().quit = None;
        let at_once = r.run();
        let two = r.written("two");
        let t = Instant::now();
        r.send(two);
        assert!(t.elapsed() < Duration::from_millis(500), "Send waits for no write: {:?}", t.elapsed());
        assert!(r.env.eng.borrow_mut().outbox_action(&one, "discard").is_none());
        gate.shut(false);
        let (a, b) = if newest_first { (at_once, first) } else { (first, at_once) };
        r.answers(a);
        r.answers(b);
        r.ends(r.started());
        let e = r.env.eng.borrow();
        assert_eq!((e.outbox_waits(), e.save_failed, e.taken_back_waits()), (false, false, false), "{newest_first}");
        assert_eq!((r.after_a_crash(), r.in_outbox("two")), (1, true), "{newest_first}");
        assert_eq!(e.unsaved_sends().len(), 0);
    }
}

/// No answer is not an error: the call that waits is not made.
#[test]
fn cmp_38_a_quit_without_an_answer_asks_the_provider_nothing() {
    let r = rig();
    let gate = r.gated();
    r.send(r.written("plan"));
    r.ends(r.started());
    gate.shut(true);
    let mut w = r.env.window();
    w.run("app.quit");
    w.run("fini.quit.send_now");
    assert_eq!(r.state(), SendState::Sending);
    w.run("app.quit");
    assert_eq!(r.waiting().1, 0);
    assert!(r.env.eng.borrow().save_failed);
    gate.shut(false);
    r.env.eng.borrow_mut().quit = None;
    r.go();
    assert_eq!((r.sent(), r.after_a_crash()), (1, 0));
}

/// The disk is full, so the Outbox's file is deleted for *Quit and Keep as
/// Draft*, and that never answers. Fini stays open, the file of drafts has the
/// messages, and later the Outbox has them again.
#[test]
fn cmp_38_keep_as_draft_when_the_emptied_file_gives_no_answer() {
    for full in [true, false] {
        let r = rig();
        let gate = Gate::default();
        let mut store = JsonFileStore::new(r.outbox());
        store.sync_folder = gate.waits();
        r.env.eng.borrow_mut().set_store(Box::new(store));
        r.env.eng.borrow_mut().recovered = true;
        r.send(r.written("one"));
        r.go();
        r.outbox_blocked(true);
        r.send(r.written("two"));
        r.go();
        let mut w = r.env.window();
        w.run("app.quit");
        assert_eq!(r.env.eng.borrow().quit_case(), QuitCase::Drafts);
        gate.shut(true);
        w.run("fini.quit.keep_draft");
        assert_eq!(r.env.eng.borrow().quit, Some(QuitState::Asking), "Fini stays open");
        assert!(!r.outbox().exists() && r.in_drafts("one") && r.in_drafts("two"));
        assert_eq!(r.unsaved(), 0);
        r.env.eng.borrow_mut().quit = None;
        if !full {
            r.outbox_blocked(false);
        }
        gate.shut(false);
        r.go();
        if full {
            assert!(r.in_drafts("one") && r.in_drafts("two"), "the disk is still full");
            r.outbox_blocked(false);
            r.env.eng.borrow_mut().persist();
            r.go();
        }
        assert_eq!((r.after_a_crash(), r.next_start()), (2, (2, 0)), "full {full}");
        r.env.advance(20_000);
        r.go();
        assert_eq!((r.sent(), r.after_a_crash()), (2, 0));
    }
}

/// A save at once hangs, and then an account is removed: that save has its
/// message, so another write follows without it.
#[test]
fn sec_29_a_removal_while_an_older_save_hangs() {
    let r = rig();
    let gate = r.gated();
    r.send(r.written("plan"));
    r.ends(r.started());
    gate.shut(true);
    // It has no message.
    assert!(!r.env.eng.borrow_mut().remove_account(&AccountId::new("dev")).written);
    assert!(!r.env.eng.borrow_mut().remove_account(&AccountId::new("me")).written);
    gate.shut(false);
    r.go();
    assert_eq!((r.after_a_crash(), r.env.eng.borrow().outbox_waits(), r.sent()), (0, false, 0));
}

/// Nothing can change the Outbox's file, or everything can again.
pub fn refuses(file: &std::path::Path, yes: bool) {
    let flag = if yes { "uchg" } else { "nouchg" };
    assert!(std::process::Command::new("/usr/bin/chflags").arg(flag).arg(file).status().unwrap().success());
}

/// The file has the message, and Fini has not heard so. Then the disk refuses
/// everything: *Quit and Keep as Draft* leaves Fini open.
#[test]
fn cmp_38_keep_as_draft_goes_by_the_file_and_not_by_what_was_heard() {
    let r = rig();
    r.send(r.written("plan"));
    let landed: Vec<_> = r.started().0.into_iter().filter_map(|f| r.env.rt.block_on(f)).collect();
    assert!(r.in_outbox("plan"));
    refuses(&r.outbox(), true);
    let mut w = r.env.window();
    w.run("app.quit");
    let case = r.env.eng.borrow().quit_case();
    w.run("fini.quit.keep_draft");
    let quit = r.env.eng.borrow().quit.clone();
    let listed = r.in_outbox("plan");
    refuses(&r.outbox(), false);
    assert_eq!((case, listed), (QuitCase::Drafts, true), "the next start would send it");
    assert_eq!(quit, Some(QuitState::Asking), "Fini stays open");
    landed.into_iter().for_each(|d| r.env.eng.borrow_mut().apply(d));
    // The disk works again: now it can finish, and the message is a draft.
    w.run("fini.quit.cancel");
    r.outbox_blocked(true);
    r.env.eng.borrow_mut().persist();
    r.go();
    w.run("app.quit");
    w.run("fini.quit.keep_draft");
    assert_eq!(r.env.eng.borrow().quit, Some(QuitState::AsDrafts));
    assert_eq!((r.sent(), r.next_start()), (0, (0, 1)));
}

/// No save works, but the file never had the message: *Quit and Keep as Draft*
/// ends Fini, and the next start has the draft and sends nothing.
#[test]
fn cmp_38_keep_as_draft_ends_when_the_file_never_had_the_message() {
    let r = rig();
    let mut store = JsonFileStore::new(r.outbox());
    store.sync_folder = std::sync::Arc::new(|_| Err(std::io::Error::other("no sync")));
    r.env.eng.borrow_mut().set_store(Box::new(store));
    r.outbox_blocked(true);
    r.send(r.written("plan"));
    r.go();
    let mut w = r.env.window();
    w.run("app.quit");
    assert_eq!(r.env.eng.borrow().quit_case(), QuitCase::Drafts);
    w.run("fini.quit.keep_draft");
    let e = r.env.eng.borrow();
    assert_eq!((e.quit.clone(), e.save_failed), (Some(QuitState::AsDrafts), true));
    drop(e);
    assert!(!r.outbox().exists());
    assert_eq!((r.sent(), r.next_start()), (0, (0, 1)));
}
