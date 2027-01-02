//! What Fini says about a draft it can't read, and about a message of which
//! only the words came back (decisions.md D234). The words are fixed here,
//! letter by letter.

use super::*;
use fini_app::compose::back::WORDS_ONLY;
use fini_app::compose::elsewhere::{RECREATED, REPLACED, UNREAD, UNREAD_OTHER};
use fini_app::compose::engine::{KnownDraft, MAYBE_SENT};
use fini_app::compose::rest::NOT_BUILT;
use gpui::{point, px, size, Modifiers};

const NOT_OPENED: &str = "Fini couldn't open this draft. It is still in Gmail.";
const SOME: &str = "Fini could not read every draft it kept on this Mac. The file was set aside, not deleted. The drafts it could read are open.";
const BUTTON: &str = "banner-open-in-gmail";

#[test]
fn the_words_are_these() {
    assert_eq!(not_shown(), NOT_OPENED);
    assert_eq!(UNREAD, "This draft was changed on another device, and Fini couldn't show that version. It is still in Gmail.");
    assert_eq!(UNREAD_OTHER, "Changed on another device. Fini couldn't show that version.");
    assert_eq!(kept::SOME_UNREADABLE, SOME);
    assert_eq!(WORDS_ONLY, "Fini could bring back only the words of this message. Check its attachments and quoted text before you send it.");
}

/// A version whose reading fails, and one that fails in the composer only.
fn unreadable() -> [Vec<u8>; 2] {
    [plain(&mark("parse")), html(&mark("form"))]
}

impl Run {
    fn main(&mut self) -> AnyWindowHandle {
        self.windows(WindowKind::Viewer)[0].1
    }

    fn at(&mut self, h: AnyWindowHandle, name: &'static str) -> Option<gpui::Bounds<gpui::Pixels>> {
        let mut c = VisualTestContext::from_window(h, &mut self.cx);
        c.update(|w, _| w.refresh());
        c.run_until_parked();
        c.debug_bounds(name)
    }

    fn click(&mut self, h: AnyWindowHandle, name: &'static str) {
        let b = self.at(h, name).unwrap_or_else(|| panic!("`{name}` is drawn"));
        let mut c = VisualTestContext::from_window(h, &mut self.cx);
        c.simulate_click(b.center(), Modifiers::none());
        c.run_until_parked();
    }

    /// The texts a screen reader finds in this window.
    fn heard(&mut self, h: AnyWindowHandle) -> String {
        let mut c = VisualTestContext::from_window(h, &mut self.cx);
        c.simulate_accessibility_activation();
        c.update(|w, _| w.refresh());
        c.run_until_parked();
        c.update(|w, _| w.debug_a11y_tree_json()).expect("a11y tree")
    }

    fn url(&mut self, h: AnyWindowHandle) -> Option<String> {
        VisualTestContext::from_window(h, &mut self.cx).opened_url()
    }

    /// Two accounts, each with a draft that can't be read.
    fn two(&self, w: &World, raws: [Vec<u8>; 2]) -> [(String, String); 2] {
        let accounts: Vec<_> = self.shared.borrow().mailbox.accounts.iter().take(2).map(|a| (a.id().clone(), a.account.email.clone())).collect();
        assert_ne!(accounts[0], accounts[1]);
        let mut n = 0;
        let mut e = self.eng.borrow_mut();
        raws.map(|raw| {
            let (id, (account, email)) = (w.add(raw), accounts[n].clone());
            n += 1;
            e.known_drafts.push(KnownDraft { account, draft: id.clone(), message: format!("m{n}"), thread: Some(format!("g{n}")) });
            let email = email.replace('@', "%40");
            (id, format!("https://mail.google.com/mail/?authuser={email}#all/g{n}"))
        })
    }

    fn ask(&mut self, h: AnyWindowHandle, draft: &str) {
        self.command(h, "fini.draft.open", Some(Box::leak(draft.to_string().into_boxed_str())));
    }

    /// The answers to the calls that wait, the last call's first.
    fn answers_backwards(&mut self, w: &World, h: AnyWindowHandle, each: &mut dyn FnMut(&mut Run)) {
        for f in job_futures(&self.eng).into_iter().rev() {
            let results = Results::default();
            w.rt.block_on(results.run(f)).expect("every call ends");
            while let Some(done) = results.take() {
                self.eng.borrow_mut().apply(done);
            }
            self.command(h, "fini.compose.tick", None);
            each(self);
        }
    }

    fn lines(&self, text: &str) -> Vec<String> {
        self.with(text).warnings
    }
}

// ------------------------------------------------------------------ opening

/// The button leads to the draft that failed: also in the account that is not
/// in front, and whichever of two answers comes last.
#[test]
fn cmp_47_the_button_leads_to_the_draft_that_was_not_opened() {
    for swap in [false, true] {
        let w = world();
        let mut r = w.start(true);
        r.reach();
        r.eng.borrow_mut().jobs.clear();
        let [a, b] = unreadable();
        let [one, two] = r.two(&w, if swap { [b, a] } else { [a, b] });
        let main = r.main();
        // The first account is in front all the time.
        let first = r.shared.borrow().mailbox.accounts[0].id().clone();
        r.windows(WindowKind::Viewer)[0].0.update(&mut r.cx, |v, _| {
            v.model.filter.push(first);
        });
        for (id, link) in [&one, &two] {
            r.ask(main, id);
            r.answers(&w);
            r.command(main, "fini.compose.tick", None);
            assert_eq!(r.said(), [NOT_OPENED]);
            r.click(main, BUTTON);
            assert_eq!(r.url(main).as_ref(), Some(link));
            assert!(r.said().is_empty() && r.at(main, BUTTON).is_none(), "it was read");
        }
        // Both at once, and the second answer is here first.
        r.ask(main, &one.0);
        r.ask(main, &two.0);
        let mut links = vec![two.1.clone(), one.1.clone()].into_iter();
        r.answers_backwards(&w, main, &mut |r| {
            let link = links.next().unwrap();
            assert_eq!(r.shared.borrow().not_opened.as_ref(), Some(&link));
        });
        assert!(links.next().is_none());
        assert_eq!(r.said(), [NOT_OPENED, NOT_OPENED]);
        r.click(main, BUTTON);
        assert_eq!(r.url(main), Some(one.1.clone()), "the one said last");
        assert!(r.windows(WindowKind::Compose).is_empty());
        r.ended();
    }
}

/// Another notice has no such button, and a click beside the button only
/// takes the line away.
#[test]
fn cmp_47_the_button_belongs_to_its_line() {
    let w = world();
    let mut r = w.start(true);
    r.reach();
    r.eng.borrow_mut().jobs.clear();
    let [one, _] = r.two(&w, unreadable());
    let main = r.main();
    r.ask(main, &one.0);
    r.answers(&w);
    r.command(main, "fini.compose.tick", None);
    for wide in [1200., 520.] {
        let mut c = VisualTestContext::from_window(main, &mut r.cx);
        c.simulate_resize(size(px(wide), px(700.)));
        let (banner, button) = (r.at(main, "banner-0").unwrap(), r.at(main, BUTTON).unwrap());
        assert!(banner.right() <= px(wide) && button.right() <= banner.right() && button.size.width > px(60.), "{wide}: {button:?} in {banner:?}");
        assert!(button.top() >= banner.top() && button.bottom() <= banner.bottom(), "{wide}");
    }
    fini_app::views::main::model::notice(&r.shared, "Something else".into());
    assert!(r.at(main, "banner-0").is_some() && r.at(main, BUTTON).is_none());
    r.shared.borrow_mut().mailbox.notices.pop();
    assert!(r.at(main, BUTTON).is_some());
    let b = r.at(main, "banner-0").unwrap();
    let mut c = VisualTestContext::from_window(main, &mut r.cx);
    c.simulate_click(point(b.left() + px(20.), b.center().y), Modifiers::none());
    c.run_until_parked();
    assert!(r.said().is_empty() && r.url(main).is_none());
    r.ended();
}

/// Not a Gmail account: there is no Gmail to point to (as D218).
#[test]
fn cmp_47_without_gmail_it_only_says_that_it_could_not() {
    let w = world();
    let mut r = w.start(true);
    r.reach();
    r.eng.borrow_mut().jobs.clear();
    let [one, _] = r.two(&w, unreadable());
    r.shared.borrow_mut().mailbox.accounts[0].account.provider = fini_core::account::ProviderKind::Imap;
    let main = r.main();
    r.ask(main, &one.0);
    r.answers(&w);
    r.command(main, "fini.compose.tick", None);
    assert_eq!(r.said(), ["Fini couldn't open this draft."]);
    assert!(r.at(main, "banner-0").is_some() && r.at(main, BUTTON).is_none());
    r.ended();
}

// ------------------------------------------------- changed on another device

/// A draft that is open and saved, and `raw` written over it elsewhere.
fn changed(raw: &[u8]) -> (World, Run, AnyWindowHandle) {
    let w = world();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    r.command(win, "fini.compose.save", None);
    r.settle(&w);
    w.on_phone(raw.to_vec());
    r.sync(&w);
    r.command(win, "fini.compose.tick", None);
    (w, r, win)
}

#[test]
fn cmp_10_the_window_says_that_the_other_version_cannot_be_shown() {
    for raw in unreadable() {
        let (w, mut r, win) = changed(&raw);
        for _ in 0..3 {
            assert_eq!(r.lines(TEXT), [UNREAD], "once");
            assert!(r.at(win, "compose-warning-0").is_some() && r.at(win, "compose-warning-1").is_none());
            r.sync(&w);
            r.command(win, "fini.compose.tick", None);
        }
        // An edit: the banner says it, and the line goes.
        r.type_text(win, "!");
        r.reach();
        r.wait(&w, 10);
        assert!(r.with(TEXT).conflict.is_some() && r.lines(TEXT).is_empty());
        r.ended();
    }
}

#[test]
fn cmp_10_that_line_goes_with_its_reason() {
    // A version that can be read, and none at all.
    for gone in [false, true] {
        let (w, mut r, win) = changed(&unreadable()[0]);
        assert_eq!(r.lines(TEXT), [UNREAD]);
        w.elsewhere(gone);
        if gone {
            r.type_text(win, "!");
            r.reach();
        } else {
            r.sync(&w);
            r.command(win, "fini.compose.tick", None);
        }
        r.wait(&w, 10);
        assert_eq!(r.lines(if gone { TEXT } else { "From the phone" }), [if gone { RECREATED } else { REPLACED }]);
        r.ended();
    }
}

/// The line is in the file with its window; the start has one of its own.
#[test]
fn cmp_56_after_a_quit_there_is_one_line_at_most() {
    for edit in [false, true] {
        let (w, mut r, win) = changed(&unreadable()[0]);
        if edit {
            // Typed, and Fini ends before Gmail is asked.
            w.gmail.go_offline();
            r.type_text(win, " and more");
        }
        r.quit();
        assert_eq!(w.kept()[0]["composer"]["warnings"], serde_json::json!([UNREAD]));
        if edit {
            w.online();
        }
        let mut r = w.start(false);
        for _ in 0..3 {
            r.wait(&w, 6);
            r.reach();
            for c in r.eng.borrow().composers.values() {
                assert!(c.warnings.len() <= 1, "{:?}", c.warnings);
            }
        }
        if edit {
            assert_eq!(r.lines(TEXT), [kept::CHANGED]);
        }
        assert_eq!(w.has(&mark("parse")), 1);
        r.ended();
    }
}

/// Text 3: the version nobody can see can't be chosen.
#[test]
fn cmp_10_a_version_that_cannot_be_shown_is_no_choice() {
    for (raw, known) in [(plain("From the phone"), false), (unreadable()[0].clone(), true), (unreadable()[1].clone(), false)] {
        let (w, mut r, win) = changed(&raw);
        // Fini's text and the other one differ, whatever came before.
        if r.eng.borrow().composers.values().any(|c| c.body.contains("From the phone")) {
            w.on_phone(plain("From the phone again"));
        }
        r.type_text(win, "!");
        r.reach();
        r.wait(&w, 10);
        let unread = |r: &Run| r.eng.borrow().composers.values().find_map(|c| c.conflict.as_ref().map(|x| x.unread)).expect("it asks");
        assert_eq!(unread(&r), known);
        assert!(r.at(win, "conflict-keep").is_some());
        assert_eq!(r.at(win, "conflict-other").is_none(), known);
        let heard = r.heard(win);
        assert_eq!(heard.contains(UNREAD_OTHER), known, "{heard}");
        assert_eq!(heard.contains("This draft was changed on another device"), !known, "{heard}");
        if raw == unreadable()[1] {
            r.click(win, "conflict-other");
            assert!(unread(&r) && r.at(win, "conflict-other").is_none() && r.at(win, "conflict-keep").is_some());
            assert!(r.said().is_empty(), "the banner says it");
        }
        r.ended();
    }
}

// ------------------------------------------------ the file of kept drafts

#[test]
fn cmp_56_a_file_says_whether_some_of_it_opened() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.reach();
    w.gmail.go_offline();
    let a = r.account();
    {
        let mut e = r.eng.borrow_mut();
        let id = e.new_message(&a);
        let c = e.get_mut(id).unwrap();
        c.body = "The second".into();
        c.touch(0);
    }
    r.quit();
    let good = std::fs::read_to_string(w.file()).unwrap();
    let one = good.replacen("The second", &mark("entry"), 1);
    let none = one.replace(TEXT, &mark("entry"));
    assert!(one != good && none != one);
    for (text, says) in [(good, None), (one, Some(SOME)), (none, Some(kept::UNREADABLE)), ("{".into(), Some(kept::UNREADABLE))] {
        std::fs::write(w.file(), text).unwrap();
        let r = w.start(false);
        assert_eq!(r.said(), says.map(str::to_string).into_iter().collect::<Vec<_>>());
        r.ended();
    }
}

// ------------------------------------------------- only the words came back

/// A message in the Outbox after a start, of which only the words are left.
fn words_left(what: What) -> (World, Run) {
    let (w, r) = waiting(what, SMALL);
    r.eng.borrow_mut().sends[0].rfc822 = b"x".to_vec().into();
    (w, r)
}

fn times(r: &Run, id: ComposerId, line: &str) -> usize {
    r.eng.borrow().get(id).unwrap().warnings.iter().filter(|w| *w == line).count()
}

#[test]
fn cmp_29_a_whole_message_says_nothing() {
    for (name, c) in messages() {
        for edit in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (mut e, _) = sent(dir.path(), c.clone());
            assert!(back(&mut e, edit).warnings.is_empty(), "{name}");
        }
    }
    let (w, mut r) = waiting(What::New, LONG);
    r.wait(&w, 2);
    let id = r.take(false);
    assert_eq!(times(&r, id, WORDS_ONLY), 0);
    r.ended();
}

/// The line stays until the message is sent or discarded.
#[test]
fn cmp_29_the_line_about_the_words_stays_with_the_message() {
    for edit in [false, true] {
        let (w, mut r) = words_left(What::InGmail);
        let id = r.take(edit);
        assert_eq!(times(&r, id, WORDS_ONLY), 1);
        // Shown, typed in and saved.
        r.eng.borrow_mut().focus_requests.push(id);
        compose::tick_engine(&r.shared, &r.eng);
        r.reach();
        r.eng.borrow_mut().get_mut(id).unwrap().touch(0);
        r.wait(&w, 70);
        assert!(!r.eng.borrow().get(id).unwrap().dirty(), "Gmail has it");
        assert_eq!(times(&r, id, WORDS_ONLY), 1, "saved");
        // Another device's version of those words.
        let draft = r.eng.borrow().get(id).unwrap().draft_id.clone().unwrap();
        w.rt.block_on(w.provider.update_draft(&draft, &DraftContent { rfc822: plain("From the phone"), thread_id: None })).unwrap();
        // No window shows it: it takes that version at once.
        r.eng.borrow_mut().parked.insert(fini_core::ids::ThreadId::new("t-words"), id);
        r.sync(&w);
        assert!(r.eng.borrow().get(id).unwrap().body.contains("From the phone"));
        assert_eq!((times(&r, id, WORDS_ONLY), times(&r, id, REPLACED)), (1, 1), "another version");
        r.eng.borrow_mut().parked.clear();
        // From another account.
        let other = r.shared.borrow().mailbox.accounts[1].account.email.clone();
        assert!(r.eng.borrow_mut().set_from(id, &other));
        r.wait(&w, 6);
        assert_eq!(times(&r, id, WORDS_ONLY), 1, "another From");
        // Sent, and taken back in its undo time.
        r.eng.borrow_mut().hold(id, None).unwrap();
        let id = r.take(edit);
        assert_eq!(times(&r, id, WORDS_ONLY), 1, "taken back again");
        r.ended();
    }
}

#[test]
fn cmp_56_the_line_about_the_words_outlives_a_quit() {
    for again in 1..=2 {
        let (w, mut r) = words_left(What::New);
        let id = r.take(true);
        w.gmail.go_offline();
        assert_eq!(times(&r, id, WORDS_ONLY), 1);
        r.reach();
        r.quit();
        for _ in 0..again {
            let r = w.with_outbox();
            assert_eq!(r.with(TEXT).warnings.iter().filter(|x| *x == WORDS_ONLY).count(), 1);
            r.quit();
        }
    }
}

/// Both lines, when it may have been sent too: neither takes the other's place.
#[test]
fn cmp_54_it_may_have_been_sent_and_only_its_words_are_here() {
    let (_w, r) = words_left(What::InGmail);
    {
        let mut e = r.eng.borrow_mut();
        e.sends[0].state = SendState::Overdue;
        e.sends[0].unsure_since_ms = Some(1);
    }
    let id = r.take(true);
    assert_eq!(r.eng.borrow().get(id).unwrap().warnings, [WORDS_ONLY, MAYBE_SENT]);
    r.ended();
}

/// A draft that can't be built either (D235): both lines, each once.
#[test]
fn cmp_09_a_draft_that_cannot_be_built_keeps_its_other_line() {
    let count = |r: &Run, line: &str| r.with(TEXT).warnings.iter().filter(|w| *w == line).count();
    // Only its words came back.
    let (w, mut r) = words_left(What::New);
    let id = r.take(true);
    {
        let mut e = r.eng.borrow_mut();
        e.get_mut(id).unwrap().body.push_str(&mark("build"));
        e.edited(id);
    }
    r.wait(&w, 20);
    assert_eq!((r.with(TEXT).warnings.len(), count(&r, WORDS_ONLY), count(&r, NOT_BUILT)), (2, 1, 1));
    r.quit();
    for start in 1..=2 {
        let mut r = w.with_outbox();
        r.wait(&w, 70);
        assert_eq!((r.with(TEXT).warnings.len(), count(&r, WORDS_ONLY), count(&r, NOT_BUILT)), (2, 1, 1), "start {start}");
        r.quit();
    }
    // Another device's version can't be shown.
    let (w, mut r, win) = changed(&unreadable()[0]);
    r.never_saved();
    r.type_text(win, &mark("build"));
    r.reach();
    r.wait(&w, 20);
    assert_eq!((r.with(TEXT).warnings.len(), count(&r, UNREAD), count(&r, NOT_BUILT)), (2, 1, 1));
    assert!(r.at(win, "compose-warning-1").is_some() && r.at(win, "compose-warning-2").is_none());
    r.quit();
    for start in 1..=2 {
        let mut r = w.with_outbox();
        r.wait(&w, 70);
        let lines = r.with(TEXT).warnings;
        assert_eq!((lines.len(), count(&r, kept::CHANGED), count(&r, NOT_BUILT)), (2, 1, 1), "start {start}: {lines:?}");
        r.quit();
    }
    assert_eq!(w.has(&mark("parse")), 1, "Gmail's version is as it was");
}
