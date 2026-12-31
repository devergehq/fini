//! While the Outbox can't be saved, the file of kept drafts has its messages
//! (REQ-CMP-56, decisions.md D233).

use super::*;
use fini_app::compose::engine::MAYBE_SENT;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

/// Why no save of the Outbox works.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Why {
    NoRoom,
    /// Its file could not be read at the start.
    LeftAlone,
}

impl World {
    fn outbox_fails(&self, why: Why, yes: bool) {
        match why {
            Why::NoRoom => self.disk_full(yes),
            Why::LeftAlone if yes => std::fs::create_dir(self.outbox()).unwrap(),
            Why::LeftAlone => std::fs::remove_dir(self.outbox()).unwrap(),
        }
    }

    /// When the message's undo time ends, as the file has it: 0 once it was
    /// released.
    fn release(&self) -> Option<i64> {
        let kept = self.kept();
        let mut with = kept.iter().filter(|k| k["composer"]["body"].as_str().unwrap().contains(TEXT));
        let r = with.next().expect("the file has the text")["sent"]["release_at_ms"].as_i64();
        assert!(with.next().is_none(), "once");
        r
    }

    fn folder(&self, writable: bool) {
        std::fs::set_permissions(self.dir.path(), std::fs::Permissions::from_mode(if writable { 0o700 } else { 0o500 })).unwrap();
    }

    fn inode(&self) -> u64 {
        std::fs::metadata(self.file()).unwrap().ino()
    }
}

/// A message with a file is written, and another draft is in the file.
fn written(what: What, why: Option<Why>) -> (World, Run, ComposerId, ComposerId) {
    let (w, t) = through();
    if why == Some(Why::LeftAlone) {
        w.outbox_fails(Why::LeftAlone, true);
    }
    let mut r = w.start_with(true, true);
    r.settle(&w);
    write(&w, &mut r, what);
    r.never_saved();
    let c = r.with(TEXT);
    r.eng.borrow_mut().get_mut(c.id).unwrap().attachments.push(plan());
    let other = r.another(&c.account);
    w.gmail.go_offline();
    go(&w, &t, &mut r, 6, 500);
    assert_eq!(w.kept().len(), 2);
    w.online();
    if why == Some(Why::NoRoom) {
        w.outbox_fails(Why::NoRoom, true);
    }
    (w, r, c.id, other)
}

/// The same, and Send is pressed while the Outbox can't be saved.
fn unsaved(what: What, why: Why) -> (World, Run) {
    let (w, r, id, _) = written(what, Some(why));
    r.eng.borrow_mut().hold(id, None).unwrap();
    crate::outbox_beside::disk(&mut r.eng.borrow_mut());
    r.eng.borrow_mut().jobs.clear();
    assert!(r.eng.borrow().save_failed);
    assert_eq!(r.eng.borrow().unsaved_sends().len(), 0, "a file has it");
    (w, r)
}

fn lines(c: &Composer) -> usize {
    c.warnings.iter().filter(|l| *l == MAYBE_SENT).count()
}

#[test]
fn cmp_56_a_message_the_outbox_does_not_have_opens_as_a_draft() {
    for what in [What::New, What::InGmail, What::Reply] {
        for why in [Why::NoRoom, Why::LeftAlone] {
            for quit in [false, true] {
                let case = format!("{what:?} {why:?} quit {quit}");
                let (w, r) = unsaved(what, why);
                assert!(w.release().is_some_and(|t| t > 0), "{case}");
                if quit { r.quit() } else { r.ended() }
                w.outbox_fails(why, false);
                let mut r = w.with_outbox();
                assert_eq!(r.places(), (1, 0), "{case}");
                let c = r.with(TEXT);
                assert_eq!((c.attachments.clone(), c.quote.is_some()), (vec![plan()], what == What::Reply), "{case}: whole");
                assert_eq!(lines(&c), 0, "{case}: it was still held");
                r.wait(&w, 70);
                assert_eq!((w.has(TEXT), w.has("Another text"), w.send.sent().len()), (1, 1, 0), "{case}: a draft, and nothing is sent");
                r.ended();
            }
        }
    }
}

#[test]
fn cmp_56_a_message_that_may_have_gone_says_so() {
    let ways: [(&str, fn(&mut fini_app::compose::engine::ComposeEngine)); 3] = [
        ("send now", |e| drop(e.release_due(true))),
        ("its time is over", |e| {
            e.advance(60_000);
            e.release_due(false);
        }),
        ("offline", |e| {
            e.online = false;
            e.release_due(true);
        }),
    ];
    for what in [What::New, What::InGmail, What::Reply] {
        for (name, release) in ways {
            let case = format!("{what:?} {name}");
            let (w, r) = unsaved(what, Why::NoRoom);
            release(&mut r.eng.borrow_mut());
            crate::outbox_beside::disk(&mut r.eng.borrow_mut());
            let asks = r.eng.borrow().jobs.iter().any(|j| matches!(j, Job::Send { .. }));
            assert_eq!((asks, w.send.sent().len()), (name != "offline", 0), "{case}: Gmail is not asked yet");
            assert_eq!(w.release(), Some(0), "{case}: the file has it first");
            r.ended();
            w.outbox_fails(Why::NoRoom, false);
            let r = w.with_outbox();
            assert_eq!((r.places(), lines(&r.with(TEXT))), ((1, 0), 1), "{case}");
            r.ended();
        }
    }
    // Fini ended while it was held, and starts after its time.
    let (w, r) = unsaved(What::New, Why::NoRoom);
    r.ended();
    w.outbox_fails(Why::NoRoom, false);
    let mut v: Value = serde_json::from_slice(&std::fs::read(w.file()).unwrap()).unwrap();
    for d in v["drafts"].as_array_mut().unwrap().iter_mut().filter(|d| !d["sent"].is_null()) {
        d["sent"]["release_at_ms"] = json!(1);
    }
    std::fs::write(w.file(), v.to_string()).unwrap();
    let r = w.with_outbox();
    assert_eq!((r.places(), lines(&r.with(TEXT))), ((1, 0), 1));
    r.ended();
}

#[test]
fn cmp_56_it_is_sent_though_no_file_can_be_written() {
    let (w, mut r) = unsaved(What::New, Why::NoRoom);
    w.folder(false);
    r.eng.borrow_mut().release_due(true);
    crate::outbox_beside::disk(&mut r.eng.borrow_mut());
    assert_eq!(r.eng.borrow().unsaved_sends().len(), 0, "the file still has its text");
    r.wait(&w, 4);
    let sent = w.send.sent().len();
    w.folder(true);
    assert_eq!((sent, r.places()), (1, (0, 0)));
    r.ended();

    // From the start: the message is in neither file.
    let (w, mut r, id, _) = written(What::New, Some(Why::NoRoom));
    w.folder(false);
    let key = r.eng.borrow_mut().hold(id, None).unwrap().0;
    crate::outbox_beside::disk(&mut r.eng.borrow_mut());
    let nowhere = r.eng.borrow().unsaved_sends();
    r.eng.borrow_mut().release_due(true);
    crate::outbox_beside::disk(&mut r.eng.borrow_mut());
    r.wait(&w, 4);
    let sent = w.send.sent().len();
    w.folder(true);
    assert_eq!((nowhere, sent, r.places()), (vec![key], 1, (0, 0)));
    r.ended();
}

#[test]
fn cmp_56_an_accepted_message_leaves_the_file_at_once() {
    for what in [What::New, What::InGmail, What::Reply] {
        for why in [Why::NoRoom, Why::LeftAlone] {
            let (w, mut r) = unsaved(what, why);
            r.eng.borrow_mut().release_due(true);
            crate::outbox_beside::disk(&mut r.eng.borrow_mut());
            assert!(w.kept_texts().iter().any(|t| t.contains(TEXT)));
            let sends: Vec<_> = job_futures(&r.eng);
            for f in sends {
                let done = w.rt.block_on(f).expect("an answer");
                r.eng.borrow_mut().apply(done);
                crate::outbox_beside::disk(&mut r.eng.borrow_mut());
            }
            assert_eq!(w.send.sent().len(), 1, "{what:?} {why:?}");
            assert_eq!(w.kept_texts(), ["Another text"], "{what:?} {why:?}");
            r.answers(&w);
            r.ended();
            w.outbox_fails(why, false);
            let r = w.with_outbox();
            assert_eq!(r.places(), (0, 0), "{what:?} {why:?}");
            r.ended();
        }
    }
    // The file can't be written at the answer.
    let (w, mut r) = unsaved(What::New, Why::NoRoom);
    r.eng.borrow_mut().release_due(true);
    crate::outbox_beside::disk(&mut r.eng.borrow_mut());
    w.folder(false);
    r.answers(&w);
    w.folder(true);
    assert_eq!((w.send.sent().len(), r.places()), (1, (0, 0)));
    r.ended();
    w.outbox_fails(Why::NoRoom, false);
    let r = w.with_outbox();
    assert_eq!((r.places(), lines(&r.with(TEXT))), ((1, 0), 1));
    r.ended();
}

#[test]
fn cmp_56_once_the_outbox_is_saved_it_alone_has_the_message() {
    for what in [What::New, What::InGmail, What::Reply] {
        let (w, r, id, other) = written(what, Some(Why::NoRoom));
        r.eng.borrow_mut().hold(id, None).unwrap();
        crate::outbox_beside::disk(&mut r.eng.borrow_mut());
        let both = std::fs::read(w.file()).unwrap();
        w.outbox_fails(Why::NoRoom, false);
        r.eng.borrow_mut().hold(other, None).unwrap();
        crate::outbox_beside::disk(&mut r.eng.borrow_mut());
        assert_eq!(w.kept().len(), 0, "{what:?}");
        r.ended();
        // Cut off between the two files.
        std::fs::write(w.file(), both).unwrap();
        let r = w.with_outbox();
        assert_eq!(r.places(), (0, 2), "{what:?}: the same message is in the Outbox");
        assert!(!w.kept_texts().iter().any(|t| t.contains(TEXT)), "{what:?}");
        let id = r.eng.borrow_mut().sends.iter().position(|s| s.snapshot.body.contains(TEXT)).unwrap();
        let key = r.eng.borrow().sends[id].key.clone();
        r.eng.borrow_mut().cancel_hold(&key).unwrap();
        crate::outbox_beside::disk(&mut r.eng.borrow_mut());
        assert_eq!(r.with(TEXT).attachments, [plan()], "{what:?}");
        r.ended();
    }
}

/// The Outbox's file has the message as it was sent first. It was taken back,
/// changed and sent again.
#[test]
fn cmp_56_a_newer_text_than_the_outbox_has_is_opened() {
    for what in [What::New, What::InGmail, What::Reply] {
        for release in [false, true] {
            let case = format!("{what:?} {release}");
            let (w, r, id, other) = written(what, None);
            r.eng.borrow_mut().hold(other, None).unwrap();
            crate::outbox_beside::disk(&mut r.eng.borrow_mut());
            let key = r.eng.borrow_mut().hold(id, None).unwrap().0;
            crate::outbox_beside::disk(&mut r.eng.borrow_mut());
            w.outbox_fails(Why::NoRoom, true);
            {
                let mut e = r.eng.borrow_mut();
                let id = e.cancel_hold(&key).unwrap().0;
                crate::outbox_beside::disk(&mut e);
                e.get_mut(id).unwrap().body.push_str(" newest");
                e.edited(id);
                e.hold(id, None).unwrap();
                crate::outbox_beside::disk(&mut e);
                if release {
                    e.release_due(true);
                    crate::outbox_beside::disk(&mut e);
                }
            }
            r.ended();
            w.outbox_fails(Why::NoRoom, false);
            let r = w.with_outbox();
            assert_eq!(r.places(), (1, 2), "{case}");
            let c = r.with(TEXT);
            assert!(c.body.contains("newest"), "{case}");
            assert_eq!((c.attachments.clone(), lines(&c)), (vec![plan()], usize::from(release)), "{case}");
            assert!(r.eng.borrow().sends.iter().all(|s| s.asks_if_sent()), "{case}: Fini asks about the older one");
            assert_eq!(w.send.sent().len(), 0, "{case}");
            r.ended();
        }
    }
}

#[test]
fn cmp_56_a_message_taken_back_stays_in_the_file_until_gmail_has_it() {
    for what in [What::New, What::InGmail, What::Reply] {
        for edit in [false, true] {
            for why in [Why::NoRoom, Why::LeftAlone] {
                let case = format!("{what:?} edit {edit} {why:?}");
                let (w, mut r) = unsaved(what, why);
                r.take(edit);
                assert_eq!(w.release(), None, "{case}: a draft like any other");
                assert_eq!(w.kept().len(), 2, "{case}");
                let file = std::fs::read(w.file()).unwrap();
                r.wait(&w, 70);
                assert_eq!((w.has(TEXT), w.kept().len()), (1, 0), "{case}: Gmail has it");
                r.ended();
                w.outbox_fails(why, false);
                if what == What::New {
                    std::fs::write(w.file(), file).unwrap();
                    let r = w.with_outbox();
                    assert_eq!((r.places(), lines(&r.with(TEXT))), ((1, 0), 0), "{case}: Fini ended right after");
                    r.ended();
                }
            }
        }
    }
}

#[test]
fn cmp_56_a_discarded_message_leaves_the_file() {
    for why in [Why::NoRoom, Why::LeftAlone] {
        let (w, r) = unsaved(What::New, why);
        let key = r.eng.borrow().sends[0].key.clone();
        r.eng.borrow_mut().outbox_action(&key, "discard");
        crate::outbox_beside::disk(&mut r.eng.borrow_mut());
        assert_eq!(w.kept_texts(), ["Another text"], "{why:?}");
        r.ended();
        w.outbox_fails(why, false);
        let r = w.with_outbox();
        assert_eq!(r.places(), (0, 0), "{why:?}");
        r.ended();
    }
}

#[test]
fn cmp_56_the_message_of_a_removed_account_leaves_the_file() {
    for on_its_way in [false, true] {
        let (w, r) = unsaved(What::New, Why::NoRoom);
        let account = AccountId::new(r.eng.borrow().sends[0].account.clone());
        assert!(w.kept_texts().iter().any(|t| t.contains(TEXT)));
        // Gmail is asked, and has not answered.
        let asked = if on_its_way {
            r.eng.borrow_mut().release_due(true);
            crate::outbox_beside::disk(&mut r.eng.borrow_mut());
            job_futures(&r.eng)
        } else {
            vec![]
        };
        r.eng.borrow_mut().remove_account(&account);
        assert_eq!((asked.len(), r.eng.borrow().sends.len()), if on_its_way { (1, 1) } else { (0, 0) });
        assert!(!w.kept_texts().iter().any(|t| t.contains(TEXT)), "on its way {on_its_way}");
        r.ended();
    }
}

#[test]
fn cmp_56_an_answer_to_an_invitation_is_not_in_the_file() {
    let (w, r, _, other) = written(What::New, Some(Why::NoRoom));
    {
        let mut e = r.eng.borrow_mut();
        let c = e.get_mut(other).unwrap();
        c.calendar_reply = Some("BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".into());
        c.body = "Accepted".into();
        e.hold(other, None).unwrap();
        crate::outbox_beside::disk(&mut e);
    }
    assert!(!w.kept_texts().iter().any(|t| t == "Accepted"));
    assert_eq!(r.eng.borrow().unsaved_sends().len(), 1);
    r.ended();
}

#[test]
fn cmp_56_with_a_saved_outbox_the_file_is_not_written() {
    for what in [What::New, What::InGmail, What::Reply] {
        let (w, mut r, id, _) = written(what, None);
        r.wait(&w, 70);
        assert!(!w.file().exists(), "{what:?}: Gmail has both");
        w.gmail.go_offline();
        r.eng.borrow_mut().advance(0);
        let one = r.eng.borrow().get(id).unwrap().account.clone();
        r.another(&one);
        r.wait(&w, 12);
        let (was, ino) = (std::fs::read(w.file()).unwrap(), w.inode());
        let same = |step: &str| {
            assert_eq!(std::fs::read(w.file()).unwrap(), was, "{what:?} {step}");
            assert_eq!(w.inode(), ino, "{what:?} {step}: not written");
        };
        let key = r.eng.borrow_mut().hold(id, None).unwrap().0;
        crate::outbox_beside::disk(&mut r.eng.borrow_mut());
        same("send");
        assert!(r.eng.borrow().unsaved_sends().is_empty());
        let id = r.eng.borrow_mut().cancel_hold(&key).unwrap().0;
        crate::outbox_beside::disk(&mut r.eng.borrow_mut());
        same("undo");
        r.eng.borrow_mut().hold(id, None).unwrap();
        crate::outbox_beside::disk(&mut r.eng.borrow_mut());
        r.eng.borrow_mut().release_due(true);
        crate::outbox_beside::disk(&mut r.eng.borrow_mut());
        same("release");
        assert!(!String::from_utf8(was.clone()).unwrap().contains("\"sent\""));
        r.ended();
    }
}

/// The file is written when something changed, not at each look.
#[test]
fn cmp_56_a_message_on_its_way_is_written_once() {
    let (w, r) = unsaved(What::New, Why::NoRoom);
    r.eng.borrow_mut().release_due(true);
    crate::outbox_beside::disk(&mut r.eng.borrow_mut());
    let ino = w.inode();
    for _ in 0..5 {
        r.eng.borrow_mut().release_due(false);
        crate::outbox_beside::disk(&mut r.eng.borrow_mut());
    }
    assert_eq!(w.inode(), ino);
    r.ended();
}

#[path = "quit_question.rs"]
mod quit_question;
