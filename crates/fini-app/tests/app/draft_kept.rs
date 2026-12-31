//! A text whose save failed is also kept on this Mac until Gmail has it, and
//! its file is written beside the window's thread (REQ-CMP-56, decisions.md
//! D226). A write is a job, so each test decides when one lands.

use super::*;
use fini_app::compose::elsewhere;
use fini_app::compose::engine::JobFuture;

impl World {
    /// The texts in the file.
    fn kept_texts(&self) -> Vec<String> {
        let mut v: Vec<String> = self.kept().iter().map(|k| k["composer"]["body"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    }

    /// The names of the files that belong to kept drafts.
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| n.starts_with("drafts")).collect();
        v.sort();
        v
    }

    /// The file can't be written: a folder has its name.
    fn blocked(&self, yes: bool) {
        if yes { std::fs::create_dir_all(self.file().join("x")) } else { std::fs::remove_dir_all(self.file()) }.unwrap();
    }

    /// The next start, once every wait is over. It has `text` once, in Gmail.
    fn once(&self, text: &str, drafts: usize, case: &str) {
        let mut r = self.start(false);
        r.wait(self, 70);
        assert_eq!((self.drafts().len(), self.has(text)), (drafts, 1), "{case}");
        assert!(!self.file().exists(), "{case}: Gmail has it");
        r.ended();
    }
}

impl Run {
    /// The writes that were asked for, not begun.
    fn writes(&self) -> Vec<JobFuture> {
        let all = std::mem::take(&mut self.eng.borrow_mut().jobs);
        let (writes, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|j| matches!(j, Job::WriteKept(_)));
        self.eng.borrow_mut().jobs = writes;
        let out = job_futures(&self.eng);
        self.eng.borrow_mut().jobs = rest;
        out
    }

    /// One tick and the answers from Gmail, but no write lands.
    fn tick_unwritten(&mut self, w: &World) -> Vec<JobFuture> {
        compose::tick_engine(&self.shared, &self.eng);
        let mut out = vec![];
        for _ in 0..5 {
            out.extend(self.writes());
            self.answers_once(w);
        }
        out
    }

    fn answers_once(&mut self, w: &World) {
        for f in job_futures(&self.eng) {
            let done = w.rt.block_on(f).expect("every call is answered");
            self.eng.borrow_mut().apply(done);
        }
    }

    fn land(&self, w: &World, writes: Vec<JobFuture>) {
        for f in writes {
            let done = w.rt.block_on(f).expect("a write has an answer");
            self.eng.borrow_mut().apply(done);
        }
    }

    /// Another message, which Gmail does not have yet.
    fn another(&self, account: &AccountId) -> ComposerId {
        let mut e = self.eng.borrow_mut();
        let id = e.new_message(account);
        let c = e.get_mut(id).unwrap();
        c.body = "Another text".into();
        c.touch(0);
        id
    }
}

/// A save has just failed, and the write of its text has not begun.
fn unwritten(what: What) -> (World, Arc<Through>, Run, AnyWindowHandle, Vec<JobFuture>) {
    unwritten_beside(what, |_| None)
}

/// The same, with another message in the file already: in this account.
fn unwritten_beside(what: What, other: impl Fn(&Run) -> Option<AccountId>) -> (World, Arc<Through>, Run, AnyWindowHandle, Vec<JobFuture>) {
    let (w, t) = through();
    let mut r = w.start(true);
    let win = write(&w, &mut r, what);
    r.never_saved();
    w.gmail.go_offline();
    let beside = other(&r);
    if let Some(a) = &beside {
        r.another(a);
        r.tick(&w);
        assert_eq!(w.kept_texts(), ["Another text"]);
    }
    r.eng.borrow_mut().advance(AUTOSAVE_MS);
    let writes = r.tick_unwritten(&w);
    assert_eq!((writes.len(), w.file().exists()), (1, beside.is_some()));
    (w, t, r, win, writes)
}

// -------------------------------------------------------- what is in the file

#[test]
fn cmp_56_a_text_whose_save_failed_is_there_once_at_the_next_start() {
    for how in ALL {
        for what in [What::New, What::InGmail, What::Reply] {
            let (w, t, r, _) = failed(what, how);
            assert_eq!(w.kept().len(), 1, "{how:?} {what:?}");
            assert!(w.kept_texts()[0].contains(TEXT));
            r.ended();
            well(&w, &t, how);
            w.once(TEXT, 1, &format!("{how:?} {what:?}"));
        }
    }
}

#[test]
fn cmp_56_a_save_that_did_not_finish_is_there_at_the_next_start() {
    let (w, t) = through();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    r.never_saved();
    t.fail(&[("write", false)]);
    go(&w, &t, &mut r, 1, AUTOSAVE_MS);
    assert!(w.kept_texts()[0].contains(TEXT));
    r.ended();
    t.fail(&[]);
    w.once(TEXT, 1, "stopped");
}

#[test]
fn cmp_56_the_file_follows_the_text_once_typing_stops() {
    let (w, t, mut r, win) = failed(What::InGmail, Fails::Offline);
    for _ in 0..3 {
        r.type_text(win, "x");
        r.reach();
        go(&w, &t, &mut r, 3, 500);
        assert!(!w.kept_texts()[0].contains('x'), "not between letters");
    }
    // Before the answer to the try that follows.
    r.eng.borrow_mut().advance(500);
    compose::tick_engine(&r.shared, &r.eng);
    let writes = r.writes();
    assert_eq!(writes.len(), 1);
    r.land(&w, writes);
    assert!(w.kept_texts()[0].contains("xxx"));
    r.answers(&w);
    w.online();
    go(&w, &t, &mut r, 640, 500);
    saved(&w, &r);
    assert_eq!(w.names(), [""; 0], "Gmail has it: no file");
    r.ended();
}

#[test]
fn cmp_56_a_save_that_works_writes_no_file() {
    for what in [What::New, What::InGmail, What::Reply] {
        let (w, _) = through();
        let mut r = w.start(true);
        let win = write(&w, &mut r, what);
        for n in 0..40 {
            if n % 8 == 0 {
                r.type_text(win, "x");
                r.reach();
            }
            r.eng.borrow_mut().advance(500);
            assert!(r.tick_unwritten(&w).is_empty(), "{what:?}");
            assert_eq!(w.names(), [""; 0], "{what:?}");
        }
        saved(&w, &r);
        r.ended();
    }
}

// ------------------------------------------------------- a write that fails

#[test]
fn cmp_56_a_write_that_fails_changes_nothing_else() {
    for what in [What::New, What::InGmail] {
        let (w, t) = through();
        let mut r = w.start(true);
        let win = write(&w, &mut r, what);
        r.never_saved();
        w.blocked(true);
        w.gmail.go_offline();
        r.eng.borrow_mut().advance(AUTOSAVE_MS);
        let (mut writes, mut tries) = (0, vec![]);
        for n in 0..200 {
            if n > 0 {
                r.eng.borrow_mut().advance(500);
            }
            let before = t.calls.lock().unwrap().len();
            let due = r.tick_unwritten(&w);
            if t.calls.lock().unwrap().len() > before {
                tries.push(n * 500);
            }
            writes += due.len();
            r.land(&w, due);
        }
        assert_eq!((writes, &tries[..]), (1, &[0, 30_000, 90_000][..]), "{what:?}");
        assert_eq!(r.told("Draft not saved"), 1);
        assert_eq!(w.names(), ["drafts.json"], "no other file is left");
        // The next text is written again.
        w.blocked(false);
        r.type_text(win, "!");
        r.reach();
        go(&w, &t, &mut r, 6, 500);
        assert_eq!(w.kept().len(), 1);
        w.online();
        go(&w, &t, &mut r, 640, 500);
        saved(&w, &r);
        r.ended();
    }
}

#[test]
fn cmp_56_a_write_that_stops_has_an_answer_and_the_next_one_goes_on() {
    let (w, t) = through();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    r.type_text(win, &mark("keep"));
    r.never_saved();
    w.gmail.go_offline();
    go(&w, &t, &mut r, 1, AUTOSAVE_MS);
    assert_eq!(w.names(), [""; 0]);
    let id = r.with(TEXT).id;
    {
        let mut e = r.eng.borrow_mut();
        e.get_mut(id).unwrap().body = TEXT.into();
        e.edited(id);
    }
    go(&w, &t, &mut r, 6, 500);
    assert_eq!(w.kept_texts(), [TEXT]);
    r.ended();
}

// ---------------------------------------------------------- the order of writes

#[test]
fn cmp_56_an_older_write_does_not_undo_a_newer_one() {
    let (w, _, r, _, older) = unwritten(What::InGmail);
    let id = r.with(TEXT).id;
    r.eng.borrow_mut().get_mut(id).unwrap().body.push_str(" newer");
    r.eng.borrow_mut().get_mut(id).unwrap().touch(0);
    r.eng.borrow_mut().keep_unsaved().unwrap();
    let file = std::fs::read(w.file()).unwrap();
    assert!(w.kept_texts()[0].contains("newer"));
    r.land(&w, older);
    assert_eq!(std::fs::read(w.file()).unwrap(), file);
    assert_eq!(w.names(), ["drafts.json"]);
    r.ended();
}

#[test]
fn cmp_56_what_changes_during_a_write_is_in_the_next_one() {
    let (w, _, mut r, _, first) = unwritten(What::InGmail);
    let a = r.with(TEXT).account;
    for _ in 0..2 {
        r.another(&a);
    }
    r.eng.borrow_mut().advance(AUTOSAVE_MS);
    assert!(r.tick_unwritten(&w).is_empty(), "one at a time");
    r.land(&w, first);
    assert_eq!(w.kept().len(), 1);
    let next = r.writes();
    assert_eq!(next.len(), 1, "one for both");
    r.land(&w, next);
    assert_eq!(w.kept().len(), 3);
    assert!(r.writes().is_empty());
    r.ended();
}

/// Sent, discarded or saved while the write of its text is under way.
#[test]
fn cmp_56_an_older_write_brings_nothing_back() {
    for act in ["send", "discard", "saved"] {
        for what in [What::New, What::InGmail] {
            for other in [false, true] {
                let (w, t, mut r, _, older) = unwritten_beside(what, |r| other.then(|| r.with(TEXT).account));
                let c = r.with(TEXT);
                match act {
                    "send" => assert!(r.eng.borrow_mut().hold(c.id, None).is_some()),
                    "discard" => assert!(r.eng.borrow_mut().discard(c.id).is_some()),
                    _ => {
                        w.online();
                        r.eng.borrow_mut().try_again(c.id);
                        r.eng.borrow_mut().save_now(c.id);
                        r.answers_once(&w);
                        assert!(!r.with(TEXT).dirty());
                    }
                }
                r.land(&w, older);
                if act == "saved" {
                    r.answers(&w);
                }
                assert_eq!(w.kept().len(), other as usize, "{act} {what:?} {other}");
                assert!(!w.kept_texts().iter().any(|b| b.contains(TEXT)), "{act} {what:?} {other}");
                assert!(w.names().iter().all(|n| n == "drafts.json"), "{:?}", w.names());
                drop(t);
                r.ended();
            }
        }
    }
}

/// The write that takes a sent text out of the file fails.
#[test]
fn cmp_56_an_older_write_does_not_land_after_one_that_failed() {
    let (w, _, mut r, _, older) = unwritten_beside(What::New, |r| Some(r.with(TEXT).account));
    let c = r.with(TEXT);
    std::fs::remove_file(w.file()).unwrap();
    w.blocked(true);
    r.eng.borrow_mut().hold(c.id, None).unwrap();
    w.blocked(false);
    for f in older {
        let done = w.rt.block_on(f).unwrap();
        assert!(!w.file().exists());
        r.eng.borrow_mut().apply(done);
    }
    r.answers(&w);
    assert_eq!(w.kept_texts(), ["Another text"], "it is written again");
    r.ended();
}

#[test]
fn cmp_56_a_removed_accounts_text_is_not_written_afterwards() {
    let other = |r: &Run| {
        let mine = r.with(TEXT).account;
        r.eng.borrow().backends.keys().find(|a| **a != mine).cloned()
    };
    let (w, _, mut r, _, older) = unwritten_beside(What::New, other);
    let mine = r.with(TEXT).account;
    assert!(r.eng.borrow_mut().remove_account(&mine).written);
    r.land(&w, older);
    assert_eq!(w.kept_texts(), ["Another text"]);
    r.wait(&w, 6);
    assert_eq!(w.kept_texts(), ["Another text"]);
    r.ended();
}

#[test]
fn cmp_56_a_quit_has_the_last_word() {
    let (w, _, mut r, win, older) = unwritten(What::InGmail);
    r.type_text(win, " newer");
    r.reach();
    r.quit();
    let file = std::fs::read(w.file()).unwrap();
    assert!(w.kept_texts()[0].contains("newer"));
    for f in older {
        w.rt.block_on(f);
    }
    assert_eq!(std::fs::read(w.file()).unwrap(), file);
    assert_eq!(w.names(), ["drafts.json"]);
    w.online();
    w.once("newer", 1, "quit");
}

// -------------------------------------------------- Fini ends without a quit

/// What was done with a text that is in the file holds at the next start.
#[test]
fn cmp_56_sent_or_discarded_it_does_not_come_back() {
    for what in [What::New, What::InGmail] {
        for undone in [false, true] {
            for send in [true, false] {
                let case = format!("{what:?}, send {send}, undone {undone}");
                let (w, t) = through();
                let mut r = w.start(true);
                compose::use_file_store(&r.shared, w.outbox());
                r.settle(&w);
                write(&w, &mut r, what);
                r.never_saved();
                w.gmail.go_offline();
                go(&w, &t, &mut r, 1, AUTOSAVE_MS);
                assert_eq!(w.kept().len(), 1, "{case}");
                let id = r.with(TEXT).id;
                {
                    let mut e = r.eng.borrow_mut();
                    if send {
                        let (key, _) = e.hold(id, None).unwrap();
                        if undone {
                            e.cancel_hold(&key).unwrap();
                        }
                    } else {
                        let key = e.discard(id).unwrap();
                        if undone {
                            e.restore_discard(&key).unwrap();
                        }
                    }
                    crate::outbox_beside::disk(&mut e);
                }
                if undone {
                    r.tick(&w);
                    assert_eq!(w.kept().len(), 1, "{case}");
                }
                r.ended();
                w.online();
                let mut r = w.start(false);
                compose::use_file_store(&r.shared, w.outbox());
                let open = r.eng.borrow().composers.values().filter(|c| c.body.contains(TEXT)).count();
                assert_eq!((open, r.eng.borrow().sends.len()), (undone as usize, (send && !undone) as usize), "{case}");
                if !send || undone {
                    r.wait(&w, 70);
                    assert_eq!((w.drafts().len(), w.has(TEXT)), (undone as usize, undone as usize), "{case}");
                }
                r.ended();
            }
        }
    }
}

#[test]
fn cmp_56_a_conflict_or_another_account_is_there_once_at_the_next_start() {
    // Changed on the phone, and the second draft can't be saved. Its text was
    // in the file before, or not.
    for before in [false, true] {
        let (w, t) = through();
        let mut r = w.start(true);
        write(&w, &mut r, What::InGmail);
        r.never_saved();
        if before {
            w.gmail.script(Some("PUT"), "/drafts", 503, "{}", None, 1);
            go(&w, &t, &mut r, 1, AUTOSAVE_MS);
            assert_eq!(w.kept().len(), 1);
        }
        w.on_phone(plain("From the phone"));
        w.gmail.script(Some("POST"), "/drafts", 503, "{}", None, 100_000);
        go(&w, &t, &mut r, 70, 500);
        assert!(r.with(TEXT).conflict.is_some() && w.kept().len() == 1);
        r.ended();
        w.gmail.with(|s| s.clear_scripts());
        w.once(TEXT, 2, "conflict");
        assert_eq!(w.has("From the phone"), 1);
    }

    // From moved, before and after that save.
    for tried in [false, true] {
        for what in [What::New, What::InGmail] {
            let (w, t, mut r, _) = failed(what, Fails::Busy);
            let c = r.with(TEXT);
            let to = r.eng.borrow().identities.accounts.iter().find(|a| a.account != c.account).unwrap().default_alias().email;
            r.eng.borrow_mut().set_from(c.id, &to);
            if tried {
                r.tick(&w);
                assert_eq!(w.kept()[0]["composer"]["account"], r.with(TEXT).account.as_str());
            }
            r.ended();
            well(&w, &t, Fails::Busy);
            let mut r = w.start(false);
            r.wait(&w, 70);
            assert_eq!(w.has(TEXT), 1, "{what:?}, tried {tried}");
            r.ended();
        }
    }
}

/// Its draft was deleted elsewhere, and the new one got no answer.
#[test]
fn cmp_56_a_draft_made_anew_is_there_once_at_the_next_start() {
    let (w, t, mut r, _) = failed(What::InGmail, Fails::Busy);
    w.elsewhere(true);
    w.gmail.with(|s| s.clear_scripts());
    t.fail(&[("answer", true), ("later answers", true)]);
    go(&w, &t, &mut r, 70, 500);
    assert!(r.with(TEXT).dirty() && w.drafts().len() == 1);
    r.ended();
    t.fail(&[]);
    w.once(TEXT, 1, "made anew");
}

// ---------------------------------------------------- lines, questions, states

#[test]
fn cmp_56_a_text_kept_while_fini_runs_asks_nothing() {
    let (w, t, mut r, _) = failed(What::InGmail, Fails::Busy);
    let id = r.with(TEXT).id;
    assert!(r.with(TEXT).warnings.is_empty() && !r.eng.borrow().needs_from(id));
    // Gone in Gmail meanwhile, and the new draft can't be saved at first.
    w.elsewhere(true);
    w.gmail.with(|s| s.clear_scripts());
    w.gmail.script(Some("POST"), "/drafts", 503, "{}", None, 100_000);
    go(&w, &t, &mut r, 100, 500);
    assert_eq!(r.with(TEXT).warnings, [elsewhere::RECREATED]);
    assert_eq!(w.kept().len(), 1);
    well(&w, &t, Fails::Busy);
    go(&w, &t, &mut r, 640, 500);
    saved(&w, &r);
    assert_eq!(r.with(TEXT).warnings, [elsewhere::RECREATED], "that line stays");
    assert!(!w.file().exists() && !r.eng.borrow().busy());
    assert!(r.said().is_empty(), "{:?}", r.said());
    r.ended();
}

/// A draft from the last quit is looked at in Gmail first, whatever is
/// pressed meanwhile.
#[test]
fn cmp_56_a_draft_from_the_last_quit_keeps_its_question() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    w.gmail.go_offline();
    r.quit();
    let mut r = w.start(false);
    let win = r.windows(WindowKind::Compose)[0].1;
    r.command(win, "fini.compose.save", None);
    r.wait(&w, 100);
    let id = r.with(TEXT).id;
    r.eng.borrow_mut().save_now(id);
    w.online();
    w.on_phone(plain("From the phone"));
    r.wait(&w, 70);
    assert_eq!(r.with(TEXT).warnings, [kept::CHANGED]);
    assert_eq!((w.drafts().len(), w.has("From the phone")), (1, 1), "it asks, and writes nothing");
    r.eng.borrow_mut().save_now(id);
    r.wait(&w, 70);
    assert_eq!((w.drafts().len(), w.kept()[0]["ask"].as_bool()), (1, Some(true)));
    r.ended();
}

// ------------------------------------------------------------- the folder

#[test]
fn cmp_56_only_finis_own_unfinished_files_are_removed_at_a_start() {
    let w = world();
    let stay = ["drafts.unreadable-1.json", "drafts.x.tmp", "drafts.7.tmp.json", "drafts-2.7.tmp"];
    for n in stay.iter().chain(&["drafts.tmp", "drafts.7.tmp", "drafts.12.tmp"]) {
        std::fs::write(w.dir.path().join(n), "{}").unwrap();
    }
    w.start(true).ended();
    let mut stay = stay.to_vec();
    stay.sort();
    assert_eq!(w.names(), stay);
}

#[test]
fn cmp_56_a_file_that_was_set_aside_stays_when_a_save_fails() {
    let (w, t) = through();
    let bad = r#"{"version":1,"drafts":[{"composer":7}],"losers":[]}"#;
    std::fs::write(w.file(), bad).unwrap();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.never_saved();
    w.gmail.go_offline();
    go(&w, &t, &mut r, 1, AUTOSAVE_MS);
    assert_eq!((w.asides(), w.kept().len()), (1, 1));
    let aside = w.names().into_iter().find(|n| n.contains("unreadable")).unwrap();
    assert_eq!(std::fs::read_to_string(w.dir.path().join(aside)).unwrap(), bad);
    r.ended();
}

#[path = "draft_or_sent.rs"]
mod draft_or_sent;
