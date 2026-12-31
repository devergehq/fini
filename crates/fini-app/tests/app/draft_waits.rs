//! After a save that fails, Fini waits longer before each new try; an edit,
//! Save or the account's return comes sooner (REQ-CMP-09, decisions.md D225).
//! Time is the engine's own clock. A try is a tick that called Gmail.

use super::*;
use fini_app::compose::rest::MOST_MS;
use fini_app::state::mailbox::Health;

/// Time goes on in steps of `ms`. When Gmail was called, in ms from now.
fn go(w: &World, t: &Through, r: &mut Run, steps: usize, ms: i64) -> Vec<i64> {
    let mut at = vec![];
    for n in 1..=steps as i64 {
        r.eng.borrow_mut().advance(ms);
        let before = t.calls.lock().unwrap().len();
        r.tick(w);
        if t.calls.lock().unwrap().len() > before {
            at.push(n * ms);
        }
    }
    at
}

fn gaps(at: &[i64]) -> Vec<i64> {
    at.windows(2).map(|p| (p[1] - p[0]) / 1000).collect()
}

#[derive(Clone, Copy, Debug)]
enum Fails {
    Offline,
    Busy,
    SignIn,
    NoAnswer,
}

const ALL: [Fails; 4] = [Fails::Offline, Fails::Busy, Fails::SignIn, Fails::NoAnswer];

fn fail(w: &World, t: &Through, how: Fails) {
    match how {
        Fails::Offline => w.gmail.go_offline(),
        Fails::Busy => {
            for m in ["POST", "PUT"] {
                w.gmail.script(Some(m), "/drafts", 503, "{}", None, 100_000);
            }
        }
        Fails::SignIn => w.gmail.script(None, "/drafts", 401, "{}", None, 100_000),
        Fails::NoAnswer => t.fail(&[("answer", true), ("later answers", true)]),
    }
}

fn well(w: &World, t: &Through, how: Fails) {
    match how {
        Fails::Offline => w.online(),
        Fails::Busy | Fails::SignIn => w.gmail.with(|s| s.clear_scripts()),
        Fails::NoAnswer => t.fail(&[]),
    }
}

/// A message whose first try after its last edit has just failed.
fn failed(what: What, how: Fails) -> (World, Arc<Through>, Run, AnyWindowHandle) {
    let (w, t) = through();
    let mut r = w.start(true);
    let win = write(&w, &mut r, what);
    r.never_saved();
    fail(&w, &t, how);
    assert_eq!(go(&w, &t, &mut r, 1, AUTOSAVE_MS).len(), 1);
    assert!(r.with(TEXT).dirty() && !r.with(TEXT).saving);
    (w, t, r, win)
}

/// Gmail has the text, in one draft.
fn saved(w: &World, r: &Run) {
    assert!(!r.with(TEXT).dirty(), "saved");
    assert_eq!((w.drafts().len(), w.has(TEXT)), (1, 1), "one draft, with the text");
}

// ---------------------------------------------------------------- the wait

#[test]
fn cmp_09_each_try_after_a_failed_save_waits_longer_up_to_a_limit() {
    let (w, t, mut r, _) = failed(What::InGmail, Fails::Busy);
    let at = go(&w, &t, &mut r, 400, 5_000);
    assert_eq!(at[0], 30_000);
    assert_eq!(gaps(&at), [60, 120, 240, 300, 300, 300, 300, 300]);
    well(&w, &t, Fails::Busy);
    go(&w, &t, &mut r, 60, 5_000);
    saved(&w, &r);
    r.ended();
}

#[test]
fn cmp_09_every_kind_of_failure_waits_and_makes_one_draft() {
    for how in ALL {
        for what in [What::New, What::InGmail] {
            let (w, t, mut r, _) = failed(what, how);
            let at = go(&w, &t, &mut r, 200, 500);
            assert_eq!(at, [30_000, 90_000], "{how:?} {what:?}");
            assert_eq!(r.told("Draft not saved"), 1, "it is said once");
            well(&w, &t, how);
            assert_eq!(go(&w, &t, &mut r, 260, 500), [110_000]);
            saved(&w, &r);
            // It worked: the next failure begins anew.
            let win = r.windows(WindowKind::Compose)[0].1;
            fail(&w, &t, how);
            r.type_text(win, "!");
            r.reach();
            assert_eq!(go(&w, &t, &mut r, 100, 500), [2_000, 32_000], "{how:?} {what:?}");
            assert_eq!(r.told("Draft not saved"), 2);
            r.ended();
        }
    }
}

#[test]
fn cmp_09_a_draft_that_is_gone_becomes_a_new_one_without_a_wait() {
    let (w, t, mut r, _) = failed(What::InGmail, Fails::Busy);
    w.elsewhere(true);
    well(&w, &t, Fails::Busy);
    let at = go(&w, &t, &mut r, 100, 500);
    assert_eq!(at, [30_000, 30_500]);
    saved(&w, &r);
    r.ended();
}

/// A send keeps its own times.
#[test]
fn cmp_31_a_waiting_send_keeps_its_own_times() {
    let (w, _) = through();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    r.command(win, "fini.compose.save", None);
    r.settle(&w);
    r.keys(win, "cmd-enter");
    w.gmail.go_offline();
    let mut waits = vec![];
    let mut wait = 60_000;
    for _ in 0..8 {
        r.eng.borrow_mut().advance(wait);
        r.tick(&w);
        let e = r.eng.borrow();
        wait = e.sends[0].next_try_ms - e.now();
        waits.push(wait / 1000);
    }
    assert_eq!(waits, [60, 120, 240, 480, 900, 900, 900, 900]);
    assert_eq!(w.send.sent().len(), 0);
    r.ended();
}

// ------------------------------------------------------------------ sooner

#[test]
fn cmp_09_an_edit_is_tried_once_typing_stops() {
    for what in [What::New, What::InGmail] {
        let (w, t, mut r, win) = failed(what, Fails::Offline);
        for _ in 0..20 {
            r.type_text(win, "x");
            r.reach();
            assert!(go(&w, &t, &mut r, 3, 500).is_empty(), "{what:?}: not between letters");
        }
        assert_eq!(go(&w, &t, &mut r, 50, 500), [500], "{what:?}: 2 s after the last letter");
        w.online();
        r.type_text(win, "!");
        r.reach();
        assert_eq!(go(&w, &t, &mut r, 50, 500), [2_000]);
        saved(&w, &r);
        r.ended();
    }
}

#[test]
fn cmp_09_the_first_letter_of_a_new_message_is_saved_at_once() {
    let (w, t) = through();
    let mut r = w.start(true);
    let main = r.windows(WindowKind::Viewer)[0].1;
    r.keys(main, "c");
    let win = r.windows(WindowKind::Compose)[0].1;
    r.command(win, "fini.compose.field", Some("body"));
    r.type_text(win, "F");
    r.reach();
    r.answers(&w);
    assert_eq!((t.count("write"), w.drafts().len()), (1, 1), "with no time gone by");
    r.ended();
}

#[test]
fn cmp_09_save_tries_at_once() {
    let (w, t, mut r, win) = failed(What::New, Fails::Offline);
    let before = t.calls.lock().unwrap().len();
    r.command(win, "fini.compose.save", None);
    r.answers(&w);
    assert!(t.calls.lock().unwrap().len() > before);
    // The wait after it goes on growing.
    assert_eq!(go(&w, &t, &mut r, 130, 500), [60_000]);
    w.online();
    r.command(win, "fini.compose.save", None);
    r.answers(&w);
    saved(&w, &r);
    r.ended();
}

// ------------------------------------------------------ the account's return

impl Run {
    fn reachable(&self, a: &AccountId, yes: bool) {
        let mut s = self.shared.borrow_mut();
        let e = s.mailbox.accounts.iter_mut().find(|x| x.id() == a).expect("the account");
        e.health = if yes { Health::Ok } else { Health::Paused };
    }
}

#[test]
fn cmp_09_an_account_that_is_back_has_its_own_drafts_saved() {
    let (w, t, mut r, _) = failed(What::New, Fails::Offline);
    let first = r.with(TEXT).account;
    let other = r.eng.borrow().backends.keys().find(|a| **a != first).expect("two accounts").clone();
    let id = {
        let mut e = r.eng.borrow_mut();
        let id = e.new_message(&other);
        e.get_mut(id).unwrap().body = "Another text".into();
        e.edited(id);
        id
    };
    r.answers(&w);
    r.reachable(&first, false);
    r.reachable(&other, false);
    // Into a long wait.
    go(&w, &t, &mut r, 60, 5_000);
    let at = go(&w, &t, &mut r, 200, 500);
    assert!(at.len() <= 2, "{at:?}");
    w.online();
    r.eng.borrow_mut().advance(500);
    r.reachable(&first, true);
    r.tick(&w);
    assert!(!r.with(TEXT).dirty(), "at the next tick");
    assert!(r.eng.borrow().get(id).unwrap().dirty(), "the other account is not back");
    r.reachable(&other, true);
    r.tick(&w);
    assert!(!r.eng.borrow().get(id).unwrap().dirty());
    assert_eq!((w.drafts().len(), w.has(TEXT)), (2, 1));
    r.ended();
}

#[test]
fn cmp_09_an_account_that_comes_and_goes_does_not_end_the_wait_each_time() {
    let (w, t, mut r, _) = failed(What::InGmail, Fails::Offline);
    let a = r.with(TEXT).account;
    let mut at = vec![];
    for n in 0..100 {
        r.reachable(&a, n % 2 == 1);
        at.extend(go(&w, &t, &mut r, 2, 500).into_iter().map(|x| x + n * 1000));
    }
    assert!(at.len() <= 5, "{at:?}");
    assert!(gaps(&at).iter().all(|g| *g >= 29), "{at:?}");
    // Each return counts, if some later.
    w.online();
    r.reachable(&a, false);
    go(&w, &t, &mut r, 1, 500);
    r.reachable(&a, true);
    go(&w, &t, &mut r, 60, 500);
    saved(&w, &r);
    r.ended();
}

#[test]
fn cmp_09_an_account_back_during_a_try_ends_the_wait_after_it() {
    for save in [true, false] {
        let (w, t, mut r, win) = failed(What::InGmail, Fails::Offline);
        let a = r.with(TEXT).account;
        r.reachable(&a, false);
        go(&w, &t, &mut r, 100, 5_000);
        // A try begins, by Save or an edit, and the answer takes its time.
        if save {
            r.command(win, "fini.compose.save", None);
        } else {
            r.type_text(win, "!");
            r.reach();
            r.eng.borrow_mut().advance(AUTOSAVE_MS);
            compose::tick_engine(&r.shared, &r.eng);
        }
        let results = Results::default();
        for f in job_futures(&r.eng) {
            w.rt.block_on(results.run(f)).unwrap();
        }
        r.eng.borrow_mut().advance(500);
        r.reachable(&a, true);
        compose::tick_engine(&r.shared, &r.eng);
        w.online();
        r.eng.borrow_mut().advance(500);
        while let Some(done) = results.take() {
            r.eng.borrow_mut().apply(done);
        }
        assert!(r.with(TEXT).dirty());
        assert_eq!(go(&w, &t, &mut r, 4, 500), [500], "by Save: {save}");
        saved(&w, &r);
        r.ended();
    }
}

// ------------------------------------------------------------ one text only

/// Whatever is done with a message that waits, its text gets to Gmail.
#[test]
fn cmp_09_no_text_is_left_waiting_for_good() {
    let acts: [(&str, fn(&World, &mut Run, AnyWindowHandle, ComposerId)); 6] = [
        ("blur", |_, r, _, id| r.eng.borrow_mut().save_now(id)),
        ("close", |_, r, win, _| r.command(win, "fini.compose.close", None)),
        ("edit and close", |_, r, win, _| {
            r.type_text(win, "!");
            r.command(win, "fini.compose.close", None);
        }),
        ("Send, undone", |_, r, _, id| {
            let mut e = r.eng.borrow_mut();
            let (key, _) = e.hold(id, None).unwrap();
            e.cancel_hold(&key).unwrap();
        }),
        ("Discard, undone", |_, r, _, id| {
            let mut e = r.eng.borrow_mut();
            let key = e.discard(id).unwrap();
            e.restore_discard(&key).unwrap();
        }),
        ("Go Offline, Go Online", |_, r, _, _| {
            let mut e = r.eng.borrow_mut();
            e.set_online(false);
            e.set_online(true);
        }),
    ];
    for (name, act) in acts {
        for what in [What::New, What::InGmail] {
            let (w, t, mut r, win) = failed(what, Fails::Offline);
            go(&w, &t, &mut r, 100, 5_000);
            let id = r.with(TEXT).id;
            act(&w, &mut r, win, id);
            r.answers(&w);
            w.online();
            let at = go(&w, &t, &mut r, 640, 500);
            assert!(at[0] <= MOST_MS);
            if !name.ends_with("close") && name != "blur" {
                // These end the wait: the text is tried within the first
                // wait, not at the end of a long one.
                assert!(at[0] <= 30_000, "{name} {what:?}: {at:?}");
            }
            saved(&w, &r);
            r.ended();
        }
    }
}

#[test]
fn cmp_29_an_undone_send_does_not_wait() {
    let (w, t, mut r, _) = failed(What::InGmail, Fails::Offline);
    go(&w, &t, &mut r, 100, 5_000);
    let id = r.with(TEXT).id;
    let (key, _) = r.eng.borrow_mut().hold(id, None).unwrap();
    w.online();
    r.eng.borrow_mut().cancel_hold(&key).unwrap();
    assert_eq!(go(&w, &t, &mut r, 10, 500), [500]);
    saved(&w, &r);
    r.ended();
}

#[test]
fn cmp_13_a_draft_that_moves_to_another_account_does_not_wait() {
    let (w, t, mut r, _) = failed(What::New, Fails::Offline);
    go(&w, &t, &mut r, 100, 5_000);
    let (id, first) = (r.with(TEXT).id, r.with(TEXT).account);
    let to = {
        let e = r.eng.borrow();
        let a = e.identities.accounts.iter().find(|a| a.account != first).expect("two accounts");
        a.default_alias().email
    };
    w.online();
    let before = t.count("write");
    r.eng.borrow_mut().set_from(id, &to);
    r.answers(&w);
    if r.with(TEXT).account != first {
        assert_eq!(t.count("write"), before + 1, "at once");
        saved(&w, &r);
    } else {
        panic!("it did not move");
    }
    r.ended();
}

/// The try was on its way when From moved: its failure is the old account's.
#[test]
fn cmp_13_a_failure_in_the_old_account_does_not_hold_the_new_one() {
    let (w, t, mut r, _) = failed(What::New, Fails::Offline);
    let (id, first) = (r.with(TEXT).id, r.with(TEXT).account);
    let to = r.eng.borrow().identities.accounts.iter().find(|a| a.account != first).unwrap().default_alias().email;
    r.eng.borrow_mut().try_again(id);
    r.eng.borrow_mut().save_now(id);
    let results = Results::default();
    for f in job_futures(&r.eng) {
        w.rt.block_on(results.run(f)).unwrap();
    }
    r.eng.borrow_mut().set_from(id, &to);
    let told = r.told("Draft not saved");
    while let Some(done) = results.take() {
        r.eng.borrow_mut().apply(done);
    }
    assert_eq!(r.told("Draft not saved"), told);
    // The first wait in the new account is a first one.
    assert_eq!(go(&w, &t, &mut r, 100, 500), [2_000, 32_000]);
    w.online();
    go(&w, &t, &mut r, 130, 500);
    saved(&w, &r);
    r.ended();
}

#[test]
fn cmp_10_the_second_draft_of_a_conflict_does_not_wait() {
    for save in [false, true] {
        let (w, t, mut r, win) = failed(What::InGmail, Fails::Busy);
        go(&w, &t, &mut r, 100, 5_000);
        well(&w, &t, Fails::Busy);
        w.on_phone(plain("From the phone"));
        if save {
            r.command(win, "fini.compose.save", None);
            r.answers(&w);
        } else {
            go(&w, &t, &mut r, 600, 500);
        }
        assert!(r.with(TEXT).conflict.is_some() && !r.with(TEXT).dirty(), "saved beside it at once");
        assert_eq!((w.drafts().len(), w.has(TEXT)), (2, 1));

        // "Keep this" is tried at once too.
        fail(&w, &t, Fails::Busy);
        r.type_text(win, "!");
        r.reach();
        go(&w, &t, &mut r, 100, 5_000);
        well(&w, &t, Fails::Busy);
        r.command(win, "fini.compose.keep_this", None);
        r.answers(&w);
        assert!(!r.with(TEXT).dirty());
        go(&w, &t, &mut r, 100, 500);
        saved(&w, &r);
        r.ended();
    }
}

/// The other version is in the window now: the wait was the old text's.
#[test]
fn cmp_10_the_other_version_begins_without_a_wait() {
    let (w, t, mut r, win) = failed(What::InGmail, Fails::Busy);
    well(&w, &t, Fails::Busy);
    w.on_phone(plain("From the phone"));
    r.command(win, "fini.compose.save", None);
    r.answers(&w);
    fail(&w, &t, Fails::Busy);
    r.type_text(win, "!");
    r.reach();
    go(&w, &t, &mut r, 100, 5_000);
    let told = r.told("Draft not saved");
    r.command(win, "fini.compose.use_other", None);
    well(&w, &t, Fails::Busy);
    go(&w, &t, &mut r, 100, 500);
    fail(&w, &t, Fails::Busy);
    r.type_text(win, "?");
    r.reach();
    assert_eq!(go(&w, &t, &mut r, 100, 500), [2_000, 32_000]);
    assert_eq!(r.told("Draft not saved"), told + 1);
    r.ended();
}

// --------------------------------------------------------------- the clock

#[test]
fn cmp_09_no_draft_waits_longer_than_the_limit_whatever_the_clock_does() {
    // Set back by an hour, during a wait and just after an edit.
    for edited in [false, true] {
        let (w, t, mut r, win) = failed(What::InGmail, Fails::Offline);
        go(&w, &t, &mut r, 100, 5_000);
        w.online();
        if edited {
            r.type_text(win, "!");
            r.reach();
        }
        r.eng.borrow_mut().advance(-3_600_000);
        let at = go(&w, &t, &mut r, 640, 500);
        assert!(at[0] <= if edited { AUTOSAVE_MS + 500 } else { MOST_MS + 500 }, "{edited}: {at:?}");
        saved(&w, &r);
        r.ended();
    }
    // The Mac slept through the wait.
    let (w, t, mut r, _) = failed(What::InGmail, Fails::Offline);
    go(&w, &t, &mut r, 100, 5_000);
    w.online();
    assert_eq!(go(&w, &t, &mut r, 1, 3_600_000).len(), 1);
    saved(&w, &r);
    r.ended();
}

// ------------------------------------------------------------------- a quit

#[test]
fn cmp_56_a_quit_tries_each_waiting_draft_once() {
    // Gmail is back, but the wait is not over.
    for what in [What::New, What::InGmail] {
        let (w, t, mut r, _) = failed(what, Fails::Offline);
        go(&w, &t, &mut r, 100, 5_000);
        w.online();
        r.quit();
        assert_eq!((w.drafts().len(), w.has(TEXT)), (1, 1), "{what:?}");
    }
    // Gmail still fails: one try for each, and all is kept.
    for how in ALL {
        let (w, t, r, _) = failed(What::InGmail, how);
        let a = r.account();
        {
            let mut e = r.eng.borrow_mut();
            let id = e.new_message(&a);
            let c = e.get_mut(id).unwrap();
            c.body = "Another text".into();
            c.touch(0);
        }
        t.calls.lock().unwrap().clear();
        r.quit();
        let tries = t.count("draft_now") + t.count("write") - if matches!(how, Fails::Busy | Fails::NoAnswer) { 1 } else { 0 };
        assert_eq!(tries, 2, "{how:?}: {:?}", t.calls.lock().unwrap());
        let kept: Vec<String> = w.kept().iter().map(|k| k["composer"]["body"].as_str().unwrap().to_string()).collect();
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().any(|b| b.contains(TEXT)) && kept.iter().any(|b| b == "Another text"), "{how:?}");
        well(&w, &t, how);
        let mut r = w.start(false);
        r.wait(&w, 70);
        assert_eq!((w.drafts().len(), w.has(TEXT), w.has("Another text")), (2, 1, 1), "{how:?}: each once");
        r.ended();
    }
}

/// A save whose work did not finish waits for an edit, Save or the next start
/// (D224): neither time, the account's return nor a quit brings a try.
#[test]
fn cmp_56_a_save_that_did_not_finish_is_kept_at_a_quit() {
    let (w, t) = through();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    r.never_saved();
    t.fail(&[("write", false)]);
    let from = t.count("write");
    r.eng.borrow_mut().advance(AUTOSAVE_MS);
    r.wait(&w, 200);
    assert_eq!(t.count("write") - from, 1);
    let a = r.with(TEXT).account;
    r.reachable(&a, false);
    r.wait(&w, 2);
    r.reachable(&a, true);
    r.wait(&w, 2);
    r.eng.borrow_mut().advance(3_600_000);
    r.wait(&w, 2);
    assert_eq!(t.count("write") - from, 1);
    r.quit();
    assert_eq!(t.count("write") - from, 1);
    assert_eq!(w.kept().len(), 1);
    assert!(w.kept()[0]["composer"]["body"].as_str().unwrap().contains(TEXT));
}

#[path = "draft_kept.rs"]
mod draft_kept;
