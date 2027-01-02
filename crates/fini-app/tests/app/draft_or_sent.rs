//! A message in the Outbox is not also opened as a draft at a start
//! (REQ-CMP-56, decisions.md D227). Fini ends here between the two files that
//! a Send writes.

use super::*;
use fini_app::compose::composer::SigState;
use fini_app::compose::store::SendState;
use serde_json::{json, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// What the file of kept drafts has of the message.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Has {
    /// Its text as it was sent.
    Same,
    /// Its text before the last edit.
    Older,
    /// The same two, with an attachment.
    SameWithFile,
    OlderWithFile,
    /// Its words before the last edit, which added an attachment.
    BeforeFile,
}

impl Has {
    fn file(self) -> bool {
        matches!(self, Has::SameWithFile | Has::OlderWithFile)
    }

    fn older(self) -> bool {
        matches!(self, Has::Older | Has::OlderWithFile | Has::BeforeFile)
    }
}

fn plan() -> Attachment {
    Attachment { name: "plan.txt".into(), mime: "text/plain".into(), bytes: b"The plan".to_vec(), inline_cid: None }
}

const HAS: [Has; 5] = [Has::Same, Has::Older, Has::SameWithFile, Has::OlderWithFile, Has::BeforeFile];

impl World {
    /// The Outbox's messages, changed in its file.
    fn in_outbox(&self, f: impl Fn(&mut Value)) {
        let text = std::fs::read_to_string(self.outbox()).unwrap();
        let mut out = vec![];
        for (n, line) in text.trim_end().split('\n').enumerate() {
            let mut v: Value = serde_json::from_str(line).unwrap();
            if n > 0 {
                f(&mut v);
            }
            out.push(v.to_string());
        }
        std::fs::write(self.outbox(), out.join("\n") + "\n").unwrap();
    }

    /// The message's draft, changed in the file.
    fn in_drafts(&self, f: impl Fn(&mut Value)) {
        let mut v: Value = serde_json::from_slice(&std::fs::read(self.file()).unwrap()).unwrap();
        for d in v["drafts"].as_array_mut().unwrap().iter_mut().filter(|d| d["composer"]["body"].as_str().unwrap().contains(TEXT)) {
            f(&mut d["composer"]);
        }
        std::fs::write(self.file(), v.to_string()).unwrap();
    }

    fn with_outbox(&self) -> Run {
        self.start_with(false, true)
    }
}

impl Run {
    /// How many messages open here have the text, and how many wait in the
    /// Outbox.
    fn places(&self) -> (usize, usize) {
        let e = self.eng.borrow();
        (e.composers.values().filter(|c| c.body.contains(TEXT)).count(), e.sends.len())
    }

    fn undo(&self) {
        let mut e = self.eng.borrow_mut();
        let key = e.sends[0].key.clone();
        e.cancel_hold(&key).unwrap();
        crate::outbox_beside::disk(&mut e);
    }
}

/// Send, cut off after the Outbox was written. Another draft is in the file.
fn cut_off(what: What, has: Has) -> World {
    let (w, t) = through();
    let mut r = w.start_with(true, true);
    r.settle(&w);
    let win = write(&w, &mut r, what);
    r.type_text(win, &mark("hold"));
    r.never_saved();
    let c = r.with(TEXT);
    if has.file() {
        r.eng.borrow_mut().get_mut(c.id).unwrap().attachments.push(plan());
    }
    r.another(&c.account);
    w.gmail.go_offline();
    go(&w, &t, &mut r, 6, 500);
    assert_eq!(w.kept().len(), 2);
    if has.older() {
        let mut e = r.eng.borrow_mut();
        let sent = e.get_mut(c.id).unwrap();
        sent.body.push_str(" newest");
        if has == Has::BeforeFile {
            sent.attachments.push(plan());
        }
        e.edited(c.id);
    }
    r.eng.borrow_mut().hold(c.id, None).unwrap();
    let hold = catch_unwind(AssertUnwindSafe(|| crate::outbox_beside::disk(&mut r.eng.borrow_mut())));
    assert!(hold.is_err(), "cut off");
    r.ended();
    w.online();
    assert_eq!(w.kept().len(), 2, "both files have it");
    assert!(w.outbox().exists());
    w
}

#[test]
fn cmp_56_a_message_in_the_outbox_is_not_opened_as_a_draft() {
    for what in [What::New, What::InGmail, What::Reply] {
        for has in HAS {
            let case = format!("{what:?} {has:?}");
            let w = cut_off(what, has);
            let mut r = w.with_outbox();
            assert_eq!(r.places(), (0, 1), "{case}");
            assert_eq!(w.kept_texts(), ["Another text"], "{case}: the other one stays");
            assert_eq!(r.windows(WindowKind::Compose).len(), 1, "{case}");
            r.wait(&w, 70);
            assert_eq!((w.send.sent().len(), r.places()), (1, (0, 0)), "{case}: it goes out");
            r.ended();
            let mut r = w.with_outbox();
            r.wait(&w, 70);
            assert_eq!((w.send.sent().len(), r.places()), (1, (0, 0)), "{case}: once");
            assert_eq!((w.has(TEXT), w.has("Another text")), (0, 1), "{case}: as after any Send");
            r.ended();
        }
    }
}

#[test]
fn cmp_56_undo_after_that_start_gives_the_text_back_once() {
    for what in [What::New, What::InGmail, What::Reply] {
        for has in HAS {
            let case = format!("{what:?} {has:?}");
            let w = cut_off(what, has);
            let mut r = w.with_outbox();
            r.undo();
            assert_eq!(r.places(), (1, 0), "{case}");
            let c = r.with(TEXT);
            assert_eq!(c.body.contains("newest"), has.older(), "{case}: the text that was sent");
            if !has.older() {
                assert_eq!(c.sig, SigState::Block, "{case}: its signature is as it was");
            }
            let file = has.file() || has == Has::BeforeFile;
            assert_eq!(c.attachments, if file { vec![plan()] } else { vec![] }, "{case}");
            assert_eq!((c.quote.is_some(), c.in_reply_to.is_some()), (what == What::Reply, what == What::Reply), "{case}");
            r.eng.borrow_mut().save_now(c.id);
            r.wait(&w, 70);
            assert_eq!((w.has(TEXT), w.drafts().len()), (1, 2), "{case}: one draft, and the other one");
            assert_eq!(w.has("plan.txt"), usize::from(file), "{case}");
            r.ended();
            let mut r = w.with_outbox();
            r.wait(&w, 70);
            assert_eq!((w.has(TEXT), w.drafts().len(), w.send.sent().len()), (1, 2, 0), "{case}");
            r.ended();
        }
    }
}

/// Its message can't be read back: a draft that has more than words is opened,
/// and one that has only words is not.
#[test]
fn cmp_56_a_draft_with_more_than_words_is_opened_if_the_message_cant_be_read_back() {
    for what in [What::New, What::InGmail, What::Reply] {
        for has in HAS {
            let w = cut_off(what, has);
            w.in_outbox(|v| {
                if v["snapshot"]["body"].as_str().unwrap().contains(TEXT) {
                    v["rfc822"] = json!("eA==");
                }
            });
            let r = w.with_outbox();
            let opens = has.file() || what == What::Reply;
            assert_eq!((r.places(), w.kept().len()), ((usize::from(opens), 1), 1 + usize::from(opens)), "{what:?} {has:?}");
            r.ended();
        }
    }
}

#[test]
fn cmp_56_wherever_it_is_in_the_outbox_it_is_not_opened() {
    let states: [(&str, fn(&mut Value)); 5] = [
        ("held", |_| {}),
        ("on its way", |v| v["state"] = serde_json::to_value(SendState::Sending).unwrap()),
        ("queued", |v| v["state"] = serde_json::to_value(SendState::Queued { error: "offline".into() }).unwrap()),
        ("overdue", |v| v["state"] = serde_json::to_value(SendState::Overdue).unwrap()),
        ("unconfirmed", |v| {
            v["state"] = serde_json::to_value(SendState::Overdue).unwrap();
            v["unsure_since_ms"] = json!(1);
        }),
    ];
    for (name, change) in states {
        let w = cut_off(What::New, Has::Same);
        w.in_outbox(change);
        let r = w.with_outbox();
        assert_eq!(r.places(), (0, 1), "{name}");
        assert_eq!(w.kept_texts(), ["Another text"], "{name}");
        r.ended();
    }
    // The file is out of date: Fini asks about the message.
    use std::os::unix::fs::PermissionsExt;
    let w = cut_off(What::New, Has::Same);
    std::fs::set_permissions(w.outbox(), std::fs::Permissions::from_mode(0o200)).unwrap();
    let r = w.with_outbox();
    assert_eq!(r.places(), (0, 1));
    assert!(r.eng.borrow().sends[0].asks_if_sent());
    r.ended();
}

#[test]
fn cmp_56_a_draft_that_is_not_surely_that_message_is_opened() {
    let cases: [(&str, fn(&World)); 7] = [
        ("edited since", |w| w.in_drafts(|c| c["rev"] = json!(c["rev"].as_u64().unwrap() + 1))),
        ("edited later", |w| w.in_drafts(|c| c["edited_at_ms"] = json!(c["edited_at_ms"].as_i64().unwrap() + 600_000))),
        ("the same words in another message", |w| w.in_drafts(|c| c["message_id"] = json!("<another@example.com>"))),
        ("it waits for its original", |w| w.in_drafts(|c| c["awaits"] = json!({"account": c["account"], "message": "m", "forward": true, "selection": null, "from_chosen": true, "without": true, "noted": false}))),
        ("a message of an earlier Fini", |w| w.in_outbox(|v| assert!(v.as_object_mut().unwrap().remove("was").is_some()))),
        ("a message that can't be read", |w| w.in_outbox(|v| v["rfc822"] = json!(7))),
        ("an Outbox that can't be read", |w| std::fs::write(w.outbox(), "{").unwrap()),
    ];
    for (name, change) in cases {
        let w = cut_off(What::New, Has::Same);
        change(&w);
        let r = w.with_outbox();
        assert_eq!(r.places().0, 1, "{name}");
        assert_eq!(w.kept().len(), 2, "{name}");
        r.ended();
    }
}

/// Send, Undo, and the Outbox's file still has the message.
#[test]
fn cmp_56_a_message_that_was_taken_back_is_opened() {
    let (w, t) = through();
    let mut r = w.start_with(true, true);
    r.settle(&w);
    write(&w, &mut r, What::New);
    r.never_saved();
    w.gmail.go_offline();
    let c = r.with(TEXT);
    let id = c.id;
    r.eng.borrow_mut().hold(id, None).unwrap();
    crate::outbox_beside::disk(&mut r.eng.borrow_mut());
    let other = r.another(&c.account);
    r.eng.borrow_mut().hold(other, None).unwrap();
    crate::outbox_beside::disk(&mut r.eng.borrow_mut());
    w.disk_full(true);
    r.undo();
    r.eng.borrow_mut().save_now(id);
    go(&w, &t, &mut r, 6, 500);
    assert!(w.kept_texts()[0].contains(TEXT));
    r.ended();
    w.disk_full(false);
    let r = w.with_outbox();
    assert_eq!(r.places(), (1, 2), "the draft, and a question about each message");
    assert!(r.eng.borrow().sends.iter().all(|s| s.asks_if_sent()));
    r.ended();
}

/// A draft that was open at the last quit, sent before Fini looked at it.
#[test]
fn cmp_56_a_draft_of_the_last_quit_that_was_sent_is_not_opened() {
    for online in [true, false] {
        let w = world();
        let mut r = w.start_with(true, true);
        r.settle(&w);
        let win = write(&w, &mut r, What::InGmail);
        r.type_text(win, &mark("hold"));
        if !online {
            w.gmail.go_offline();
        }
        r.quit();
        assert_eq!(w.kept()[0]["saved"], online);
        let r = w.with_outbox();
        let id = r.with(TEXT).id;
        r.eng.borrow_mut().hold(id, None).unwrap();
        assert!(catch_unwind(AssertUnwindSafe(|| crate::outbox_beside::disk(&mut r.eng.borrow_mut()))).is_err());
        r.ended();
        if !online {
            w.online();
        }
        assert_eq!(w.kept().len(), 1);
        let mut r = w.with_outbox();
        assert_eq!((r.places(), w.kept().len()), ((0, 1), 0), "online {online}");
        r.wait(&w, 70);
        assert_eq!((w.send.sent().len(), w.has(TEXT)), (1, 0), "online {online}");
        r.ended();
    }
}

#[path = "taken_back.rs"]
mod taken_back;

#[path = "outbox_text.rs"]
mod outbox_text;

#[path = "build_caught.rs"]
mod build_caught;
