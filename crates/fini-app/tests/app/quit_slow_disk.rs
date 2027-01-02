//! Every way Fini ends while this Mac's disk does not answer (REQ-CMP-38,
//! REQ-CMP-56, decisions.md D236). The writes of the Outbox really wait, each
//! on a thread of its own.

use super::*;
use crate::outbox_beside::Gate;
use fini_app::compose::engine::{QuitCase, QuitState};
use fini_app::compose::quit::{REFUSED, TAKEN_BACK};
use fini_app::compose::store::SendState;

/// What a busy Mac may take on top.
const SLACK: Duration = Duration::from_millis(900);

impl Mail {
    /// A held message that the file has, and a disk that stops now. `fails`:
    /// its answer, when it comes, is an error.
    fn hangs(fails: bool) -> (Mail, Gate) {
        let m = Mail::held(true);
        let gate = Gate::default();
        let mut store = gate.store(m.w.outbox());
        if fails {
            let waits = store.on_ready.clone();
            store.on_ready = Arc::new(move |p| {
                waits(p)?;
                Err(std::io::Error::other("no write"))
            });
            // An empty Outbox is deleted then, and that fails too.
            store.sync_folder = Arc::new(|_| Err(std::io::Error::other("no sync")));
        }
        compose::use_store(&m.r.shared, store);
        m.r.eng.borrow_mut().recovered = true;
        gate.shut(true);
        assert!(in_file(&m.w));
        (m, gate)
    }

    /// A command, and only that: nobody waits for the disk after it.
    fn run(&mut self, cmd: &'static str) -> Duration {
        let v = self.main.downcast::<MainView>().unwrap();
        let t = Instant::now();
        v.update(&mut self.r.cx, |v, w, cx| v.run(cmd, None, w, cx)).unwrap();
        self.r.cx.run_until_parked();
        t.elapsed()
    }

    fn take_back(&mut self, how: &str) {
        let key = self.r.eng.borrow().sends[0].key.clone();
        let mut e = self.r.eng.borrow_mut();
        if how == "undo" {
            e.cancel_hold(&key).unwrap();
        } else {
            e.outbox_action(&key, how);
        }
        assert!(e.sends.is_empty());
    }

    fn quits(&mut self) -> bool {
        self.r.cx.update(compose::quit::quit)
    }

    fn went_out(&self) -> usize {
        self.w.send.sent().len()
    }

    /// Calls that would send, and are not started.
    fn calls(&self) -> usize {
        self.r.eng.borrow().jobs.iter().filter(|j| matches!(j, Job::Send { .. })).count()
    }
}

/// A message was taken back and the file may still have it: a normal quit
/// leaves Fini open and says so. Once the disk has answered, also with an
/// error, Fini ends, and the next start sends nothing.
#[test]
fn cmp_29_a_quit_waits_for_a_file_without_a_message_taken_back() {
    for fails in [false, true] {
        for how in ["undo", "edit", "discard"] {
            let case = format!("{how}, fails {fails}");
            let (mut m, gate) = Mail::hangs(fails);
            m.take_back(how);
            let took = m.run("app.quit");
            assert!(took < Duration::from_millis(2_500) + SLACK, "{case}: {took:?}");
            let said = m.r.cx.pending_prompt();
            assert_eq!(said, Some((REFUSED.to_string(), TAKEN_BACK.to_string())), "{case}");
            m.r.cx.simulate_prompt_answer("OK");
            m.r.cx.run_until_parked();
            assert!(!m.ended(), "{case}: Fini stays open");
            assert!(in_file(&m.w), "{case}: the disk has not answered");
            assert!(!m.quits() && m.r.cx.has_pending_prompt(), "{case}: every quit");
            m.r.cx.simulate_prompt_answer("OK");
            m.r.cx.run_until_parked();

            gate.shut(false);
            m.r.disk();
            assert!(!m.r.eng.borrow().taken_back_waits(), "{case}");
            assert!(m.quits() && !m.r.cx.has_pending_prompt(), "{case}: Fini ends");
            m.r.quit();
            let mut r = m.w.start_with(false, true);
            assert_eq!(r.eng.borrow().sends.len(), 0, "{case}");
            r.settle(&m.w);
            r.eng.borrow_mut().advance(120_000);
            r.settle(&m.w);
            assert_eq!(m.w.send.sent().len(), 0, "{case}: nothing is sent");
            r.quit();
        }
    }
}

/// A held message and a disk that does not answer: ⌘Q asks, within its time.
/// No answer is no error, so nothing is sent on it. Later the message goes
/// once.
#[test]
fn cmp_38_a_quit_without_an_answer_asks_and_sends_nothing() {
    let (mut m, gate) = Mail::hangs(false);
    let took = m.run("app.quit");
    assert!(took < SLACK, "nothing changed since the last write: {took:?}");
    assert_eq!((m.asks(), m.r.eng.borrow().quit_case()), (true, QuitCase::Later));
    // On its way: the write that says so hangs.
    m.r.eng.borrow_mut().quit = None;
    m.r.eng.borrow_mut().release_due(true);
    assert_eq!(m.states(), [SendState::Sending]);
    let took = m.run("app.quit");
    assert!(took < Duration::from_millis(2_500) + SLACK, "{took:?}");
    assert_eq!((m.asks(), m.ended()), (true, false));
    assert!(m.r.eng.borrow().save_failed, "for the question");
    assert_eq!((m.calls(), m.went_out()), (0, 0), "no answer, no call");
    // A second try waits for the same write, and not from the start again.
    let took = m.run("app.quit");
    assert!(took < Duration::from_millis(2_500) + SLACK, "{took:?}");
    assert_eq!((m.asks(), m.calls()), (true, 0));
    m.r.eng.borrow_mut().quit = None;
    gate.shut(false);
    m.r.disk();
    assert_eq!((m.calls(), m.r.eng.borrow().save_failed), (1, false));
    m.ticks();
    assert_eq!((m.went_out(), m.states().len(), in_file(&m.w)), (1, 0, false));
    m.r.quit();
    assert_eq!(m.w.next_start().len(), 0);
}

/// *Quit and Keep as Draft* does not finish without an answer: a write that
/// hangs could still land with the message as held. Fini goes on, and the
/// message is somewhere once, whenever Fini is cut off.
#[test]
fn cmp_38_keep_as_draft_does_not_finish_without_an_answer() {
    for crash in ["hangs", "lands", "no"] {
        let (mut m, gate) = Mail::hangs(false);
        m.r.eng.borrow_mut().persist();
        m.run("app.quit");
        assert!(m.asks() && m.r.eng.borrow().quit_case() == QuitCase::Drafts, "{crash}");
        let took = m.run("fini.quit.keep_draft");
        assert!(took < Duration::from_millis(3_000) + SLACK, "{crash}: {took:?}");
        assert_eq!((m.ended(), m.asks(), m.states().len()), (false, true, 1), "{crash}");
        assert_eq!(m.r.eng.borrow().quit, Some(QuitState::Asking), "{crash}");
        if crash != "hangs" {
            gate.shut(false);
        }
        if crash == "no" {
            m.r.disk();
            assert!(in_file(&m.w) && m.w.kept().is_empty(), "the Outbox has it again");
            m.r.eng.borrow_mut().quit = None;
            m.r.eng.borrow_mut().release_due(true);
            m.ticks();
            assert_eq!((m.went_out(), m.states().len()), (1, 0));
            m.r.quit();
            assert_eq!(m.w.next_start().len(), 0);
            continue;
        }
        if crash == "lands" {
            std::thread::sleep(Duration::from_millis(300));
        }
        let Mail { w, r, .. } = m;
        fini_app::integration::runtime::uninstall();
        std::mem::forget(r);
        let r = w.start_with(false, true);
        let n = |e: &fini_app::compose::engine::ComposeEngine| e.sends.len() + e.composers.values().filter(|c| c.body.contains(TEXT)).count();
        assert_eq!(n(&r.eng.borrow()), 1, "{crash}: once");
        r.quit();
    }
}

/// Log out: nothing can be asked. Fini ends within its time, and a draft is
/// still saved to Gmail.
#[test]
fn cmp_56_a_log_out_without_an_answer_ends_in_time() {
    let (mut m, _gate) = Mail::hangs(false);
    write(&m.w, &mut m.r, What::New);
    m.r.reach();
    m.r.eng.borrow_mut().persist();
    let t = Instant::now();
    let Mail { w, r, .. } = m;
    r.quit();
    let took = t.elapsed();
    assert!(took >= Duration::from_millis(2_000) && took < WAIT + SLACK, "{took:?}");
    assert!(w.drafts().iter().any(|d| d.1.contains(TEXT)), "the draft is in Gmail");
    assert_eq!(w.send.sent().len(), 0);
}

/// The answer for a message comes while the quit waits for Gmail: the file is
/// without it when Fini ends.
#[test]
fn cmp_31_an_answer_during_the_wait_is_in_the_file_as_fini_ends() {
    let mut m = Mail::held(true);
    m.r.eng.borrow_mut().release_due(true);
    crate::outbox_beside::disk(&mut m.r.eng.borrow_mut());
    let sends: Vec<Job> = std::mem::take(&mut m.r.eng.borrow_mut().jobs).into_iter().filter(|j| matches!(j, Job::Send { .. })).collect();
    m.r.eng.borrow_mut().jobs = sends;
    let call = compose::job_futures(&m.r.eng).pop().unwrap();
    write(&m.w, &mut m.r, What::New);
    m.r.reach();
    let id = m.r.with(TEXT).id;
    {
        let mut e = m.r.eng.borrow_mut();
        // Its call gets no answer.
        e.get_mut(id).unwrap().saving = true;
        e.jobs.clear();
        assert_eq!(e.sends[0].state, SendState::Sending);
    }
    assert!(in_file(&m.w));
    let results = Results::default();
    results.run(call);
    let (shared, wait) = (m.r.shared.clone(), Duration::from_millis(2_500));
    let t = Instant::now();
    m.r.cx.update(|cx| compose::quit::before_quit(cx, &shared, &results, wait)).unwrap();
    assert!(t.elapsed() < wait + SLACK, "{:?}", t.elapsed());
    assert_eq!((m.went_out(), m.states().len()), (1, 0));
    assert!(!in_file(&m.w), "the last save has it");
    m.r.eng.borrow_mut().get_mut(id).unwrap().saving = false;
    m.r.quit();
}

/// Taken back, and the disk refuses to write, delete and mark the file: it
/// still lists the message, so a quit leaves Fini open until it does not.
#[test]
fn cmp_29_a_quit_waits_while_the_file_cannot_be_changed() {
    for how in ["undo", "edit", "discard"] {
        let mut m = Mail::held(true);
        let file = m.w.outbox();
        crate::outbox_beside::refuses(&file, true);
        m.take_back(how);
        let quits = (m.quits(), m.r.cx.has_pending_prompt());
        crate::outbox_beside::refuses(&file, false);
        let listed = in_file(&m.w);
        assert_eq!((quits, listed), ((false, true), true), "{how}");
        m.r.cx.simulate_prompt_answer("OK");
        assert!(m.quits(), "{how}: the file can be changed again");
        m.r.quit();
        assert_eq!(m.w.next_start().len(), 0, "{how}");
    }
}

/// *Send Now and Quit*, and the file that lists the message can't be changed:
/// nothing is sent, and Fini asks again. Then the disk works, and it goes once.
#[test]
fn cmp_38_send_now_and_quit_asks_again_while_the_file_cannot_be_changed() {
    let mut m = Mail::held(true);
    let file = m.w.outbox();
    crate::outbox_beside::refuses(&file, true);
    m.run("app.quit");
    let first = m.asks();
    m.run("fini.quit.send_now");
    m.ticks();
    let then = (m.asks(), m.ended(), m.calls(), m.went_out());
    let states = m.states();
    crate::outbox_beside::refuses(&file, false);
    assert!(in_file(&m.w));
    assert!(first);
    assert_eq!(then, (true, false, 0, 0));
    assert!(matches!(states[..], [SendState::Queued { .. }]), "{states:?}");
    m.run("fini.quit.send_now");
    m.ticks();
    assert_eq!((m.went_out(), m.ended()), (1, true));
    m.r.quit();
    assert_eq!(m.w.next_start().len(), 0);
}

/// The Dock's Quit, and another app's, after a message was taken back: macOS
/// is told no, and the alert is there once. With no mail window open the same
/// words are in the banner of the window that comes, once.
#[test]
fn cmp_29_the_docks_quit_waits_for_a_file_without_a_message_taken_back() {
    for open in [true, false] {
        let (mut m, gate) = Mail::hangs(false);
        m.take_back("undo");
        if !open {
            for h in m.r.cx.windows() {
                h.update(&mut m.r.cx, |_, w, _| w.remove_window()).unwrap();
            }
            m.r.cx.run_until_parked();
        }
        let t = Instant::now();
        assert!(!m.r.cx.update(compose::quit::may_end), "open {open}");
        assert!(t.elapsed() < Duration::from_millis(2_500) + SLACK, "open {open}: {:?}", t.elapsed());
        m.r.cx.run_until_parked();
        let line = format!("{REFUSED}. {TAKEN_BACK}");
        if open {
            assert!(!m.r.cx.update(compose::quit::may_end), "a second time");
            m.r.cx.run_until_parked();
            assert_eq!(m.r.cx.pending_prompt(), Some((REFUSED.to_string(), TAKEN_BACK.to_string())));
            m.r.cx.simulate_prompt_answer("OK");
            m.r.cx.run_until_parked();
            assert!(!m.r.cx.has_pending_prompt(), "one alert");
        } else {
            let said = m.r.shared.borrow().mailbox.notices.iter().filter(|n| **n == line).count();
            assert_eq!((said, m.r.windows(WindowKind::Viewer).len()), (1, 1));
        }
        assert!(!m.ended(), "open {open}");
        gate.shut(false);
        m.r.disk();
        assert!(m.r.cx.update(compose::quit::may_end), "open {open}: Fini may end");
        m.r.quit();
        assert_eq!(m.w.next_start().len(), 0, "open {open}");
    }
}
