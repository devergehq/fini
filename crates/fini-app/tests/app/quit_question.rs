//! The question at a quit while a message waits and the Outbox can't be saved
//! (REQ-CMP-38, decisions.md D237).

use super::*;
use fini_app::compose::engine::{Done, QuitCase, QuitState};
use fini_app::compose::store::StoredSend;
use fini_app::views::compose::{quit_title, QUIT_AS_DRAFTS, QUIT_NOT_SAVED};
use fini_app::views::question::{self, SETTLE};

impl Mail {
    /// The message is in neither file.
    fn nowhere() -> Mail {
        let m = Mail::held(false);
        let key = m.key(0);
        let id = m.r.eng.borrow_mut().cancel_hold(&key).unwrap().0;
        crate::outbox_beside::disk(&mut m.r.eng.borrow_mut());
        let _ = std::fs::remove_file(m.w.file());
        m.w.blocked(true);
        m.r.eng.borrow_mut().hold(id, None).unwrap();
        crate::outbox_beside::disk(&mut m.r.eng.borrow_mut());
        assert_eq!(m.r.eng.borrow().unsaved_sends().len(), 1);
        m
    }

    fn key(&self, n: usize) -> String {
        self.r.eng.borrow().sends[n].key.clone()
    }

    fn change(&self, f: impl FnOnce(&mut StoredSend)) {
        f(&mut self.r.eng.borrow_mut().sends[0]);
    }

    /// Another message, sent now.
    fn other(&self) {
        let mut e = self.r.eng.borrow_mut();
        let account = AccountId::new(e.sends[0].account.clone());
        let id = e.new_message(&account);
        let c = e.get_mut(id).unwrap();
        (c.to, c.subject, c.body) = ("kate@example.net".into(), "Other".into(), "Other words".into());
        e.hold(id, None).unwrap();
        crate::outbox_beside::disk(&mut e);
    }

    fn sent(&self) -> usize {
        self.w.send.sent().len()
    }

    /// The buttons of the question, with the one that Enter presses.
    fn offers(&mut self) -> (Vec<&'static str>, Option<&'static str>) {
        let v = self.main.downcast::<MainView>().unwrap().root(&mut self.r.cx).unwrap();
        v.read_with(&self.r.cx, |v, _| question::over(&v.model).map_or((vec![], None), |q| (q.buttons.clone(), v.model.ring.at(&q))))
    }

    fn case(&self) -> QuitCase {
        self.r.eng.borrow().quit_case()
    }

    /// Keys in the main window, each let go again.
    fn press(&mut self, k: &str) {
        self.r.keys(self.main, k);
        let mut c = VisualTestContext::from_window(self.main, &mut self.r.cx);
        c.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        c.run_until_parked();
    }

    /// What Gmail is asked to send.
    fn asked(&self) -> Vec<compose::JobFuture> {
        crate::outbox_beside::disk(&mut self.r.eng.borrow_mut());
        self.r.eng.borrow_mut().jobs.retain(|j| matches!(j, Job::Send { .. }));
        job_futures(&self.r.eng)
    }

    /// Only the window's tick: what Gmail is asked waits.
    fn tick(&mut self) {
        self.r.command(self.main, "fini.compose.tick", None);
    }

    /// Fini ended with *Quit and Keep as Draft*. At the next start each
    /// message is a draft, once, with this many lines that it may have gone,
    /// and nothing is sent, however long Fini runs.
    fn drafts_next(mut self, n: usize, maybe: usize, sent: usize, case: &str) {
        assert!(self.ended(), "{case}: Fini ends");
        let Mail { w, r, .. } = self;
        r.quit();
        if w.outbox().with_extension("tmp").is_dir() {
            w.disk_full(false);
        }
        let mut r = w.with_outbox();
        assert_eq!((r.eng.borrow().sends.len(), r.eng.borrow().composers.len()), (0, n), "{case}: a draft, once");
        assert_eq!(r.eng.borrow().composers.values().map(lines).sum::<usize>(), maybe, "{case}: the line");
        r.wait(&w, 70);
        assert_eq!(w.send.sent().len(), sent, "{case}: nothing is sent");
        r.ended();
    }
}

const TEXT_1: &str = "Fini could not save its Outbox. A message that has not gone when Fini closes will not be sent. It opens as a draft next time.";
const TEXT_2: &str = "Fini could not save its Outbox, so a message that has not gone when Fini closes is lost.";

#[test]
fn cmp_38_the_words_and_buttons_of_the_quit_question() {
    assert_eq!((QUIT_AS_DRAFTS, QUIT_NOT_SAVED), (TEXT_1, TEXT_2));
    assert_eq!((quit_title(1), quit_title(2)), ("1 message is waiting to send.".into(), "2 messages are waiting to send.".into()));
    // One at a time: they would share a log.
    let cases: [(fn() -> Mail, Vec<&str>, &str); 3] = [
        (|| Mail::held(false), vec!["quit-cancel", "quit-keep-draft", "quit-send-now"], "quit-as-drafts"),
        (Mail::nowhere, vec!["quit-cancel", "quit-send-now"], "quit-not-saved"),
        (|| Mail::held(true), vec!["quit-cancel", "quit-later", "quit-send-now"], ""),
    ];
    for (mail, buttons, says) in cases {
        let mut m = mail();
        m.press("cmd-q");
        assert_eq!(m.offers(), (buttons.clone(), Some("quit-cancel")), "{says}");
        let mut c = VisualTestContext::from_window(m.main, &mut m.r.cx);
        for b in ["quit-cancel", "quit-later", "quit-keep-draft", "quit-send-now"] {
            assert_eq!(c.debug_bounds(b).is_some(), buttons.contains(&b), "{says} {b}");
        }
        for t in ["quit-as-drafts", "quit-not-saved"] {
            assert_eq!(c.debug_bounds(t).is_some(), t == says, "{says} {t}");
        }
        m.press("enter");
        assert_eq!((m.asks(), m.ended(), m.states().len()), (false, false, 1), "Enter: Fini stays; {says}");
        m.r.quit();
    }
}

/// Whatever a message waits for, it is counted while the Outbox is not saved.
#[test]
fn cmp_38_every_waiting_message_is_counted_while_the_outbox_is_not_saved() {
    let states = [SendState::Held, SendState::Sending, SendState::Queued { error: "x".into() }, SendState::Overdue];
    for state in states {
        let mut m = Mail::held(false);
        m.change(|s| s.state = state.clone());
        m.press("cmd-q");
        assert!(m.asks() && !m.ended(), "{state:?}");
        assert_eq!(m.r.eng.borrow().quit_waits(), 1, "{state:?}");
        m.press("escape");
        m.other();
        m.press("cmd-q");
        assert_eq!(m.r.eng.borrow().quit_waits(), 2, "{state:?}");
        m.r.quit();
    }
    // Saved: only the held ones, as before.
    let mut m = Mail::queued(true);
    m.other();
    m.press("cmd-q");
    assert!(m.asks());
    assert_eq!(m.r.eng.borrow().quit_waits(), 1);
    m.r.quit();
}

#[test]
fn cmp_38_with_no_window_open_one_opens_to_ask() {
    let mut m = Mail::queued(false);
    for w in m.r.cx.windows() {
        w.update(&mut m.r.cx, |_, w, _| w.remove_window()).unwrap();
    }
    m.r.cx.run_until_parked();
    assert!(!m.r.cx.update(compose::quit::quit));
    m.r.cx.run_until_parked();
    let (_, main) = m.r.windows(WindowKind::Viewer).pop().expect("a window");
    let mut c = VisualTestContext::from_window(main, &mut m.r.cx);
    assert!(c.debug_bounds("quit-sheet").is_some());
    m.stays();
}

/// Send Now and Quit does not wait for the next try of a queued message. With
/// a saved Outbox it does, as before.
#[test]
fn cmp_38_send_now_and_quit_tries_a_queued_message_at_once() {
    for saved in [false, true] {
        let mut m = Mail::held(saved);
        let later = m.r.eng.borrow().now() + 600_000;
        m.change(|s| (s.state, s.attempts, s.next_try_ms) = (SendState::Queued { error: "x".into() }, 3, later));
        if saved {
            // The question is about another one.
            m.other();
        }
        m.press("cmd-q");
        m.r.command(m.main, "fini.quit.send_now", None);
        m.ticks();
        assert!(!went(&m.w).is_empty() && m.ended(), "saved {saved}");
        assert_eq!(went(&m.w).contains(&"Plans".to_string()), !saved, "saved {saved}");
        m.r.quit();
    }
}

/// One that may have gone waits its minute, and then Sent is looked at first.
#[test]
fn cmp_38_send_now_and_quit_sends_nothing_twice() {
    let mut m = Mail::held(false);
    let now = m.r.eng.borrow().now();
    m.change(|s| (s.state, s.attempts, s.next_try_ms, s.unsure_since_ms) = (SendState::Queued { error: "x".into() }, 1, now + 600_000, Some(now)));
    m.press("cmd-q");
    m.r.command(m.main, "fini.quit.send_now", None);
    m.ticks();
    assert!(m.sent() == 0 && m.asks() && !m.ended(), "not before Sent can tell");
    m.r.eng.borrow_mut().advance(UNSURE_WAIT_MS);
    m.r.command(m.main, "fini.quit.send_now", None);
    let e = m.r.eng.borrow();
    let looks: Vec<bool> = e.jobs.iter().filter_map(|j| if let Job::Send { again, .. } = j { Some(*again) } else { None }).collect();
    drop(e);
    assert_eq!(looks, [true], "a look in Sent first");
    m.r.quit();
}

/// Gmail's answer comes after the ten seconds, when Fini asks again.
#[test]
fn cmp_38_an_answer_while_the_question_is_up_again() {
    for (ok, others) in [(true, 0), (true, 1), (false, 0), (false, 1)] {
        let case = format!("ok {ok}, others {others}");
        let mut m = Mail::held(false);
        if others == 1 {
            m.other();
            m.r.eng.borrow_mut().sends[1].state = SendState::Overdue;
        }
        m.press("cmd-q");
        m.r.command(m.main, "fini.quit.send_now", None);
        let asked = m.asked();
        assert_eq!(asked.len(), 1, "{case}");
        if !ok {
            *m.w.send.fail_status.lock().unwrap() = Some(503);
        }
        m.r.eng.borrow_mut().advance(11_000);
        m.tick();
        m.r.cx.run_until_parked();
        assert!(m.asks() && !m.ended(), "{case}: asks again");
        assert_eq!(m.r.eng.borrow().quit_waits(), 1 + others, "{case}");
        for f in asked {
            let done = m.w.rt.block_on(f).unwrap();
            m.r.eng.borrow_mut().apply(done);
        }
        m.tick();
        assert_eq!(m.r.eng.borrow().sends.len(), usize::from(!ok) + others, "{case}");
        assert_eq!(m.asks(), !ok || others > 0, "{case}: closes when none is left");
        if m.asks() {
            assert_eq!(m.r.eng.borrow().quit_waits(), usize::from(!ok) + others, "{case}");
        }
        assert!(!m.ended(), "{case}: Fini stays open");
        m.r.quit();
    }
}

/// With a saved Outbox too, a hold that ends takes its question away.
#[test]
fn cmp_38_the_question_goes_when_the_last_hold_ends() {
    let mut m = Mail::held(true);
    m.press("cmd-q");
    assert!(m.asks());
    m.r.eng.borrow_mut().advance(60_000);
    m.ticks();
    assert!(!m.asks() && !m.ended() && m.sent() == 1);
    m.r.quit();
}

/// The Outbox can be saved again while the question is up.
#[test]
fn cmp_38_the_next_launch_is_offered_once_the_outbox_is_saved() {
    for queued in [false, true] {
        let mut m = if queued { Mail::queued(false) } else { Mail::held(false) };
        m.press("cmd-q");
        assert_eq!(m.case(), QuitCase::Drafts);
        m.w.disk_full(false);
        m.r.eng.borrow_mut().release_due(false);
        crate::outbox_beside::disk(&mut m.r.eng.borrow_mut());
        // The press finds out: it is no answer to what the question says now.
        m.press("tab enter");
        assert!(!m.ended() && m.asks() && m.case() == QuitCase::Later);
        assert_eq!(m.offers(), (vec!["quit-cancel", "quit-later", "quit-send-now"], Some("quit-cancel")));
        // Nor is a second one right after it, by key or by mouse.
        m.press("tab enter");
        let v = m.main.downcast::<MainView>().unwrap();
        for id in ["quit-later", "quit-send-now", "quit-keep-draft"] {
            v.update(&mut m.r.cx, |v, w, cx| question::press(v, id, w, cx)).unwrap();
        }
        m.r.cx.run_until_parked();
        assert!(!m.ended() && m.asks() && m.sent() == 0);
        assert_eq!(m.offers().1, Some("quit-cancel"));
        m.r.cx.executor().advance_clock(SETTLE);
        // The old button does nothing, whenever it is pressed.
        m.r.command(m.main, "fini.quit.keep_draft", None);
        assert!(!m.ended() && m.asks());
        m.press("tab enter");
        assert_eq!((m.ended(), in_file(&m.w), m.sent()), (true, true, 0));
        m.is_kept();
    }
}

/// drafts.json can't take the message any more: the button does no harm, and
/// goes.
#[test]
fn cmp_38_keep_as_draft_goes_when_the_file_cant_be_written() {
    let mut m = Mail::held(true);
    m.w.disk_full(true);
    m.other();
    m.press("cmd-q");
    assert_eq!(m.case(), QuitCase::Drafts);
    std::fs::remove_file(m.w.file()).unwrap();
    m.w.blocked(true);
    m.press("tab enter");
    assert!(!m.ended() && m.asks());
    assert_eq!(m.offers().0, ["quit-cancel", "quit-send-now"]);
    assert!(!m.r.eng.borrow().unsaved_sends().contains(&m.key(0)), "the Outbox's file still has the first");
    m.r.command(m.main, "fini.quit.keep_draft", None);
    m.r.command(m.main, "fini.quit.later", None);
    assert!(!m.ended() && m.asks() && m.states().len() == 2 && in_file(&m.w));
    m.r.quit();
}

/// Quit and Keep as Draft sends nothing, then and at the next start, whichever
/// file had the message and whether the disk has room again as Fini ends.
#[test]
fn cmp_38_quit_and_keep_as_draft_sends_nothing() {
    for listed in [false, true] {
        for room in [false, true] {
            for queued in [false, true] {
                let case = format!("listed {listed}, room {room}, queued {queued}");
                let mut m = if queued { Mail::queued(listed) } else { Mail::held(listed) };
                if listed {
                    m.w.disk_full(true);
                }
                m.other();
                m.press("cmd-q");
                assert_eq!((m.case(), in_file(&m.w)), (QuitCase::Drafts, listed), "{case}");
                m.press("tab enter");
                assert!(!in_file(&m.w), "{case}: at once");
                if room {
                    m.w.disk_full(false);
                }
                // The seconds in which Fini ends.
                m.r.eng.borrow_mut().online = true;
                m.r.eng.borrow_mut().advance(60_000);
                m.ticks();
                m.r.eng.borrow_mut().set_online(true);
                m.ticks();
                assert_eq!(m.sent(), 0, "{case}");
                m.drafts_next(2, 0, 0, &case);
            }
        }
    }
}

/// It says that it may have gone only if a provider was handed it, or if Fini
/// can't tell.
#[test]
fn cmp_38_a_kept_message_says_when_it_may_have_gone() {
    let cases: [(&str, fn(&mut StoredSend), usize); 6] = [
        ("held", |_| {}, 0),
        ("queued", |s| s.state = SendState::Queued { error: "x".into() }, 0),
        ("overdue", |s| s.state = SendState::Overdue, 0),
        ("on its way", |s| (s.state, s.attempts) = (SendState::Sending, 1), 1),
        ("tried", |s| (s.state, s.attempts) = (SendState::Queued { error: "x".into() }, 1), 1),
        ("unsure from an earlier start", |s| (s.state, s.unsure_since_ms) = (SendState::Overdue, Some(1)), 1),
    ];
    for (case, f, maybe) in cases {
        let mut m = Mail::held(false);
        m.change(f);
        m.press("cmd-q");
        m.press("tab enter");
        m.drafts_next(1, maybe, 0, case);
    }
}

/// The answer to one that was on its way comes while Fini ends.
#[test]
fn cmp_38_an_answer_after_quit_and_keep_as_draft() {
    for (gone, room) in [(true, false), (true, true), (false, false), (false, true)] {
        let case = format!("gone {gone}, room {room}");
        let mut m = Mail::held(false);
        m.r.eng.borrow_mut().release_due(true);
        crate::outbox_beside::disk(&mut m.r.eng.borrow_mut());
        let asked = m.asked();
        m.other();
        m.press("cmd-q");
        m.press("tab enter");
        assert!(m.ended(), "{case}");
        *m.w.send.drop_reply.lock().unwrap() = !gone;
        if room {
            m.w.disk_full(false);
        }
        for f in asked {
            let done = m.w.rt.block_on(f).unwrap();
            let Done::Sent { result, .. } = &done else { panic!("{case}") };
            assert_eq!(result.is_ok(), gone, "{case}: {result:?}");
            m.r.eng.borrow_mut().apply(done);
            crate::outbox_beside::disk(&mut m.r.eng.borrow_mut());
        }
        assert_eq!(m.w.kept().len(), 2 - usize::from(gone), "{case}");
        m.drafts_next(2 - usize::from(gone), usize::from(!gone), 1, &case);
    }
}

/// The texts are written and the Outbox's file can't be emptied: Fini stays
/// open, and no message is there twice at the next start.
#[test]
fn cmp_38_the_drafts_are_written_before_the_outbox_is_emptied() {
    let flag = |m: &Mail, f: &str| assert!(std::process::Command::new("/usr/bin/chflags").arg(f).arg(m.w.outbox()).status().unwrap().success());
    for crash in [false, true] {
        let mut m = Mail::held(true);
        m.w.disk_full(true);
        m.other();
        m.press("cmd-q");
        flag(&m, "uchg");
        m.press("tab enter");
        assert!(!m.ended() && m.asks() && m.states().len() == 2, "crash {crash}");
        assert_eq!(m.offers().0, ["quit-cancel", "quit-send-now"], "crash {crash}");
        flag(&m, "nouchg");
        let Mail { w, r, .. } = m;
        if crash { r.ended() } else { r.quit() }
        w.disk_full(false);
        let r = w.with_outbox();
        let e = r.eng.borrow();
        let all: Vec<String> = e.sends.iter().map(|s| s.snapshot.subject.clone()).chain(e.composers.values().map(|c| c.subject.clone())).collect();
        assert_eq!((all.len(), all.contains(&"Plans".into()), all.contains(&"Other".into())), (2, true, true), "crash {crash}: {all:?}");
        drop(e);
        r.ended();
    }
}

/// The Outbox's file is gone, but that may not outlast a power cut, so the
/// save failed: the texts stay in drafts.json, and Fini goes on.
#[test]
fn cmp_38_the_drafts_stay_when_the_outbox_is_only_perhaps_emptied() {
    for then in ["crash", "sent", "saved"] {
        let mut m = Mail::held(true);
        let mut store = compose::store::JsonFileStore::new(m.w.outbox());
        store.sync_folder = std::sync::Arc::new(|_| Err(std::io::Error::other("no sync")));
        compose::use_store(&m.r.shared, store);
        m.r.eng.borrow_mut().recovered = true;
        m.w.disk_full(true);
        m.other();
        m.press("cmd-q");
        assert_eq!(m.case(), QuitCase::Drafts, "{then}");
        m.press("tab enter");
        assert_eq!((m.ended(), m.asks(), m.states().len()), (false, true, 2), "{then}");
        assert!(!m.w.outbox().exists(), "{then}: the file is gone");
        assert_eq!(m.offers().0, ["quit-cancel", "quit-send-now"], "{then}");
        assert_eq!(m.w.kept_texts(), [TEXT, "Other words"], "{then}: the drafts have both");
        let ends: Vec<i64> = m.w.kept().iter().map(|d| d["sent"]["release_at_ms"].as_i64().unwrap()).collect();
        assert!(ends.len() == 2 && !ends.contains(&i64::MAX), "{then}: Fini goes on, so they may still be sent: {ends:?}");
        m.r.cx.executor().advance_clock(SETTLE);
        m.press("escape");
        let mut maybe = 0;
        if then == "sent" {
            // Gmail is asked, and Fini ends before the answer.
            assert_eq!(m.r.eng.borrow_mut().release_due(true).len(), 2);
            m.r.disk();
            maybe = 2;
        }
        if then == "saved" {
            m.w.disk_full(false);
            assert!(m.r.cx.update(compose::quit::quit), "saved: nothing to ask here");
            assert!(in_file(&m.w) && m.w.kept().is_empty(), "the Outbox alone has them again");
        }
        let Mail { w, r, .. } = m;
        r.ended();
        if then != "saved" {
            w.disk_full(false);
        }
        let r = w.with_outbox();
        let (sends, drafts) = (r.eng.borrow().sends.len(), r.eng.borrow().composers.len());
        assert_eq!((sends, drafts), if then == "saved" { (2, 0) } else { (0, 2) }, "{then}: each is there once");
        assert_eq!(r.eng.borrow().composers.values().map(lines).sum::<usize>(), maybe, "{then}");
        r.ended();
    }
}

/// An answer to an invitation is never a draft, also when the older file of
/// the Outbox lists it.
#[test]
fn cmp_38_an_answer_to_an_invitation_is_never_kept_as_a_draft() {
    for listed in [false, true] {
        let mut m = Mail::held(listed);
        let key = m.key(0);
        {
            let mut e = m.r.eng.borrow_mut();
            let id = e.cancel_hold(&key).unwrap().0;
            crate::outbox_beside::disk(&mut e);
            e.get_mut(id).unwrap().calendar_reply = Some("BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".into());
            e.hold(id, None).unwrap();
            crate::outbox_beside::disk(&mut e);
        }
        if listed {
            m.w.disk_full(true);
            m.other();
        }
        m.press("cmd-q");
        assert_eq!(m.case(), QuitCase::Lost, "listed {listed}");
        m.r.quit();
    }
}

/// A message from before this start is kept whole, or not offered.
#[test]
fn cmp_38_a_message_from_an_earlier_start_is_kept_whole() {
    for whole in [true, false] {
        let m = Mail::queued(true);
        let Mail { w, r, .. } = m;
        r.quit();
        if !whole {
            w.in_outbox(|v| v["rfc822"] = json!("eA=="));
        }
        let r = w.with_outbox();
        r.eng.borrow_mut().online = false;
        w.disk_full(true);
        let account = AccountId::new(r.eng.borrow().sends[0].account.clone());
        let id = r.another(&account);
        r.eng.borrow_mut().hold(id, None).unwrap();
        crate::outbox_beside::disk(&mut r.eng.borrow_mut());
        assert!(!r.cx.update(compose::quit::quit));
        assert_eq!(r.eng.borrow().quit_case(), if whole { QuitCase::Drafts } else { QuitCase::Lost });
        r.ended();
    }
}

/// Fini could not end after all: the messages wait as before.
#[test]
fn cmp_38_a_quit_that_is_refused_later_leaves_the_messages_waiting() {
    let mut m = Mail::held(false);
    write(&m.w, &mut m.r, What::New);
    m.r.reach();
    m.w.gmail.go_offline();
    m.r.eng.borrow_mut().quit = Some(QuitState::AsDrafts);
    let _ = std::fs::remove_file(m.w.file());
    m.w.blocked(true);
    m.w.disk_full(false);
    assert!(!m.r.cx.update(compose::quit::quit));
    assert_eq!(m.r.eng.borrow().quit, None);
    m.r.disk();
    assert!(in_file(&m.w) && m.states().len() == 1);
    m.r.eng.borrow_mut().advance(60_000);
    assert_eq!(m.r.eng.borrow_mut().release_due(false).len(), 1, "it goes on");
    m.r.quit();
}
