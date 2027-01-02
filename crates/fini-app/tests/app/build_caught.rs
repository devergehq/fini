//! A draft that can't be built as a message stays where it is, says so, and
//! the others go on (decisions.md D235).

use super::*;
use fini_app::compose::engine::NOT_PREPARED;
use fini_app::compose::rest::{NOT_BUILT, TRIES_AGAIN};

const STEPS: [&str; 3] = ["plain", "html", "build"];
const ALL: [What; 3] = [What::New, What::InGmail, What::Reply];

/// A message whose text can't be built, and Gmail as it was.
fn stuck(step: &str, what: What) -> (World, Run, AnyWindowHandle, Vec<(String, String)>) {
    let w = world();
    let mut r = w.start_with(true, true);
    r.settle(&w);
    let win = write(&w, &mut r, what);
    r.never_saved();
    let before = w.drafts();
    r.type_text(win, &mark(step));
    // The first letter of a new message is saved at once: not here.
    r.never_saved();
    (w, r, win, before)
}

fn lines(r: &Run) -> usize {
    r.with(TEXT).warnings.iter().filter(|l| *l == NOT_BUILT).count()
}

/// The person takes a letter out, and it can be built.
fn change(r: &mut Run, win: AnyWindowHandle) {
    r.keys(win, "backspace");
    r.reach();
}

/// The same for a draft without a window.
fn change_closed(r: &Run) {
    let id = r.with(TEXT).id;
    let mut e = r.eng.borrow_mut();
    e.get_mut(id).unwrap().body = TEXT.into();
    e.edited(id);
}

impl Run {
    fn drawn(&mut self, h: AnyWindowHandle, sel: &'static str) -> bool {
        self.cx.update(|cx| cx.refresh_windows());
        self.cx.run_until_parked();
        VisualTestContext::from_window(h, &mut self.cx).debug_bounds(sel).is_some()
    }

    fn status(&mut self) -> Option<String> {
        let (v, _) = self.windows(WindowKind::Compose).remove(0);
        v.read_with(&self.cx, |v, _| fini_app::views::compose::window_title(&v.model)).unwrap().1
    }
}

#[test]
fn cmp_the_lines_are_the_approved_ones() {
    assert_eq!(TRIES_AGAIN, "Not saved to Gmail yet. Fini tries again.");
    assert_eq!(NOT_BUILT, "Fini couldn't save this draft to Gmail. Change the text to try again. If you quit, Fini keeps it on this Mac.");
    assert_eq!(NOT_PREPARED, "Fini couldn't prepare this message, so it was not sent. Your text is still here.");
}

#[test]
fn cmp_09_a_draft_that_cant_be_built_says_so_and_is_saved_after_a_change() {
    for step in STEPS {
        for what in ALL {
            let case = format!("{step} {what:?}");
            let logs = tempfile::tempdir().unwrap();
            let (ring, on) = crate::reopen::log_ring(logs.path());
            let (w, mut r, win, before) = stuck(step, what);
            r.wait(&w, 60);
            assert_eq!(lines(&r), 1, "{case}: it says so once");
            assert_eq!(w.drafts(), before, "{case}: Gmail's draft is as it was");
            assert_eq!(w.kept_texts().iter().filter(|t| t.contains(TEXT)).count(), 1, "{case}: it is on this Mac");
            let id = r.with(TEXT).id;
            assert!(!r.eng.borrow().tries_again(id) && !r.with(TEXT).saving, "{case}");
            let told: Vec<String> = ring.lines().into_iter().map(|l| l.text).filter(|l| l.contains("could not be built")).collect();
            assert_eq!(told.len(), 1, "{case}: one try, though time goes on");
            assert!(!told[0].contains(TEXT) && !told[0].contains("example."), "{case}: {told:?}");
            another_is_saved(&w, &mut r);
            change(&mut r, win);
            r.wait(&w, 8);
            assert_eq!((lines(&r), w.has(TEXT), r.with(TEXT).dirty()), (0, 1, false), "{case}: saved after a change");
            assert!(!w.kept_texts().iter().any(|t| t.contains(TEXT)), "{case}");
            drop(on);
            r.ended();
        }
    }
}

#[test]
fn cmp_56_a_draft_that_cant_be_built_is_there_after_a_quit() {
    for step in STEPS {
        for what in ALL {
            let case = format!("{step} {what:?}");
            let (w, r, _, before) = stuck(step, what);
            r.quit();
            assert_eq!(w.drafts(), before, "{case}");
            for n in 1..=2 {
                let mut r = w.with_outbox();
                r.wait(&w, 70);
                assert_eq!((lines(&r), w.kept().len()), (1, 1), "{case}: start {n}");
                assert_eq!(w.drafts(), before, "{case}: start {n}");
                r.quit();
            }
            let mut r = w.with_outbox();
            r.wait(&w, 6);
            change_closed(&r);
            r.wait(&w, 70);
            assert_eq!((lines(&r), w.has(TEXT)), (0, 1), "{case}");
            r.ended();
        }
    }
}

#[test]
fn cmp_28_a_message_that_cant_be_built_is_not_sent_and_stays() {
    for step in STEPS {
        for what in ALL {
            let case = format!("{step} {what:?}");
            let (w, mut r, win, before) = stuck(step, what);
            let was = r.with(TEXT);
            r.keys(win, "cmd-enter");
            assert_eq!(r.places(), (1, 0), "{case}");
            let now = r.with(TEXT);
            assert_eq!((now.id, &now.body, &now.message_id, &now.draft_id), (was.id, &was.body, &was.message_id, &was.draft_id), "{case}");
            assert_eq!(now.refused.map(|(_, why)| why).as_deref(), Some(NOT_PREPARED), "{case}");
            assert_eq!(r.drawn(win, "compose-refused"), what != What::Reply, "{case}: a window shows it");
            // The same for the step after the checks.
            assert!(r.eng.borrow_mut().hold(was.id, None).is_none(), "{case}");
            let now = r.with(TEXT);
            assert_eq!((now.id, &now.body, &now.message_id, &now.draft_id), (was.id, &was.body, &was.message_id, &was.draft_id), "{case}");
            assert_eq!((r.places(), w.outbox().exists(), w.drafts()), ((1, 0), false, before), "{case}");
            change(&mut r, win);
            r.keys(win, "cmd-enter");
            assert_eq!(r.places(), (0, 1), "{case}: it goes after a change");
            r.wait(&w, 70);
            assert_eq!(w.send.sent().len(), 1, "{case}");
            r.ended();
        }
    }
}

#[test]
fn cmp_18_a_preview_that_cant_be_built_says_so() {
    for step in STEPS {
        for plain_only in [false, true] {
            let case = format!("{step}, plain only {plain_only}");
            let (_w, mut r, win, _) = stuck(step, What::New);
            let id = r.with(TEXT).id;
            r.eng.borrow_mut().get_mut(id).unwrap().plain_only = plain_only;
            r.command(win, "fini.compose.preview", None);
            assert!(r.eng.borrow().get(id).unwrap().preview, "{case}");
            let fails = step == "plain" || step == "html" && !plain_only;
            assert_eq!((r.drawn(win, "compose-no-preview"), r.drawn(win, "compose-preview-render")), (fails, !fails), "{case}");
            // The preview is read-only: out of it, a change, and in again.
            r.command(win, "fini.compose.preview", None);
            change(&mut r, win);
            r.command(win, "fini.compose.preview", None);
            assert_eq!((r.drawn(win, "compose-no-preview"), r.drawn(win, "compose-preview-render")), (false, true), "{case}: after a change");
            r.ended();
        }
    }
}

#[test]
fn att_41_an_answer_that_cant_be_built_leaves_nothing_behind() {
    for step in ["plain", "build"] {
        let (w, r, _, _) = stuck("nothing", What::New);
        let a = r.with(TEXT).account;
        let n = r.eng.borrow().composers.len();
        let letter = fini_app::reader::invite::Letter { to: "kate@example.net".into(), subject: "Accepted".into(), body: mark(step), calendar: "BEGIN:VCALENDAR".into() };
        assert!(r.eng.borrow_mut().hold_invite_reply(&a, "pat@example.com", letter).is_none(), "{step}");
        assert_eq!((r.eng.borrow().sends.len(), r.eng.borrow().composers.len(), w.outbox().exists()), (0, n, false), "{step}");
        r.ended();
    }
}

#[test]
fn cmp_09_the_window_says_that_a_save_is_tried_again() {
    for what in [What::New, What::InGmail] {
        let (w, _) = through();
        let mut r = w.start_with(true, true);
        r.settle(&w);
        write(&w, &mut r, what);
        r.never_saved();
        w.gmail.go_offline();
        r.wait(&w, 6);
        assert_eq!(r.status().as_deref(), Some(TRIES_AGAIN), "{what:?}");
        r.wait(&w, 20);
        assert_eq!(r.status().as_deref(), Some(TRIES_AGAIN), "{what:?}: until Gmail has it");
        w.online();
        r.wait(&w, 140);
        assert!(r.status().is_some_and(|s| s.starts_with("Draft saved ")), "{what:?}: {:?}", r.status());
        assert_eq!(w.has(TEXT), 1);
        r.ended();
    }
    // One that waits for a change has the line on the message instead.
    let (w, mut r, _, _) = stuck("build", What::New);
    r.wait(&w, 6);
    assert_ne!(r.status().as_deref(), Some(TRIES_AGAIN));
    r.ended();
}

/// A reply inside its conversation says it too, in its card, and for as long as
/// Gmail does not have the text: a try under way does not take the line away.
#[test]
fn cmp_09_a_reply_in_its_conversation_says_that_a_save_is_tried_again() {
    const LINE: &str = "compose-not-saved";
    let (w, _) = through();
    let mut r = w.start_with(true, true);
    r.settle(&w);
    let main = write(&w, &mut r, What::Reply);
    r.never_saved();
    assert!(!r.drawn(main, LINE), "nothing has failed yet");
    w.gmail.go_offline();
    r.wait(&w, 6);
    assert!(r.drawn(main, LINE));
    let id = r.with(TEXT).id;
    r.eng.borrow_mut().get_mut(id).unwrap().saving = true;
    assert!(r.drawn(main, LINE), "while it is tried");
    r.eng.borrow_mut().get_mut(id).unwrap().saving = false;
    w.online();
    r.wait(&w, 140);
    assert!(!r.with(TEXT).dirty() && !r.drawn(main, LINE), "Gmail has it");
    assert_eq!(w.has(TEXT), 1);
    r.ended();
    // A compose window has it in its title bar, and only there.
    let (w, _) = through();
    let mut r = w.start_with(true, true);
    r.settle(&w);
    let win = write(&w, &mut r, What::New);
    r.never_saved();
    w.gmail.go_offline();
    r.wait(&w, 6);
    assert!(r.status().as_deref() == Some(TRIES_AGAIN) && !r.drawn(win, LINE));
    r.ended();
}
