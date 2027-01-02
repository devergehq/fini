//! Quit from every window and from none (REQ-PLT-12, REQ-CMP-38, REQ-MNU-05,
//! decisions.md D251).

use super::*;
use fini_app::app::{self, HideApp, QuitApp};
use fini_app::compose::engine::{DraftRef, OpenDraft};
use fini_app::compose::quit::DRAFT_ASKS;
use fini_app::keymap::user::KeymapFile;
use fini_app::keymap::{Platform, Preset};
use fini_app::views::main::model::WindowModel;
use fini_app::views::question;
use fini_app::views::settings as sv;
use gpui::{Keystroke, OwnedMenuItem};

/// What is open, the front window first.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Front {
    Mail,
    Compose,
    Message,
    Activity,
    Settings,
    SettingsOverMail,
    Nothing,
}

const PLACES: [Front; 7] = [Front::Mail, Front::Compose, Front::Message, Front::Activity, Front::Settings, Front::SettingsOverMail, Front::Nothing];
const CASES: [(&str, fn() -> Mail); 3] = [("nothing waits", Mail::idle), ("held", || Mail::held(true)), ("held, not saved", || Mail::held(false))];

impl Mail {
    /// Nothing waits to be sent.
    fn idle() -> Mail {
        let w = world();
        let mut r = w.start(true);
        compose::use_file_store(&r.shared, w.outbox());
        r.settle(&w);
        let (link, queue) = fini_app::launch::links::receiver();
        r.cx.update(|cx| fini_app::launch::links::watch(cx, queue));
        let logs = tempfile::tempdir().unwrap();
        let (ring, _on) = crate::reopen::log_ring(logs.path());
        let main = r.windows(WindowKind::Viewer)[0].1;
        Mail { w, r, main, link: Box::new(link), ring, _on, _logs: logs }
    }

    fn active(&mut self) -> Option<AnyWindowHandle> {
        self.r.cx.update(|cx| cx.active_window())
    }

    fn activate(&mut self, h: AnyWindowHandle) {
        h.update(&mut self.r.cx, |_, w, cx| {
            w.activate_window();
            w.draw(cx).clear(cx);
        })
        .unwrap();
        self.r.cx.run_until_parked();
    }

    fn settings(&mut self) -> AnyWindowHandle {
        let dir = self.w.dir.path().to_path_buf();
        self.r.cx.update(|cx| {
            sv::init_in(cx, dir.clone(), dir.join("keymap.json"));
            sv::open(cx);
        });
        self.r.cx.run_until_parked();
        self.r.cx.update(|cx| sv::window(cx)).unwrap().into()
    }

    fn close(&mut self, h: AnyWindowHandle) {
        // GPUI's test platform keeps a closed window active; macOS does not.
        VisualTestContext::from_window(h, &mut self.r.cx).deactivate_window();
        self.r.command(h, "window.close", None);
    }

    fn put(&mut self, front: Front) {
        let main = self.main;
        // The menu bar is built.
        self.r.command(main, "fini.compose.tick", None);
        let before = self.r.cx.windows();
        match front {
            Front::Mail | Front::Nothing => {}
            Front::Settings | Front::SettingsOverMail => {
                self.settings();
            }
            Front::Compose => self.r.keys(main, "c"),
            Front::Message => {
                let s = self.r.shared.clone();
                let t = main.downcast::<MainView>().unwrap().read_with(&self.r.cx, |v, _| v.model.focused_thread()).unwrap().unwrap();
                self.r.cx.add_window(move |window, cx| MainView::new(WindowModel::thread_window(s, t), None, window, cx));
            }
            Front::Activity => self.r.cx.update(|cx| fini_app::views::activity::open(cx, Some(main))),
        }
        self.r.cx.run_until_parked();
        let new = self.r.cx.windows().into_iter().find(|w| !before.contains(w));
        if !matches!(front, Front::Mail | Front::SettingsOverMail) {
            self.close(main);
        }
        let at = if front == Front::Mail { Some(main) } else { new };
        if let Some(h) = at {
            self.activate(h);
        }
        assert_eq!(self.active(), at, "{front:?}");
        let open = match front {
            Front::Nothing => 0,
            Front::SettingsOverMail => 2,
            _ => 1,
        };
        assert_eq!(self.r.cx.windows().len(), open, "{front:?}");
    }

    /// The menu bar's items that macOS lets the person choose, each with the
    /// key it shows.
    fn menu(&mut self) -> Vec<(String, Box<dyn gpui::Action>, Option<Keystroke>)> {
        fn flat(items: Vec<OwnedMenuItem>, out: &mut Vec<(String, Box<dyn gpui::Action>)>) {
            for i in items {
                match i {
                    OwnedMenuItem::Action { name, action, .. } => out.push((name, action)),
                    OwnedMenuItem::Submenu(s) => flat(s.items, out),
                    _ => {}
                }
            }
        }
        self.r.cx.update(|cx| {
            let mut all = vec![];
            for m in cx.get_menus().unwrap() {
                flat(m.items, &mut all);
            }
            assert!(all.len() > 50, "the menu bar is built");
            all.retain(|(_, a)| cx.is_action_available(&**a));
            let keys = cx.key_bindings();
            let keys = keys.borrow();
            all.into_iter()
                .map(|(t, a)| {
                    let key = keys.bindings_for_action(&*a).next().map(|b| b.keystrokes()[0].inner().clone());
                    (t, a, key)
                })
                .collect()
        })
    }

    fn choose(&mut self, is: impl Fn(&str, Option<&Keystroke>) -> bool) -> bool {
        let Some((_, a, _)) = self.menu().into_iter().find(|(t, _, k)| is(t, k.as_ref())) else { return false };
        self.r.cx.update(|cx| cx.dispatch_action(&*a));
        self.r.cx.run_until_parked();
        true
    }

    /// A key as macOS gives it: to the front window, and if that has no use
    /// for it to the menu bar.
    fn stroke(&mut self, key: &'static str) -> bool {
        if let Some(h) = self.active() {
            let took = h.update(&mut self.r.cx, |_, w, cx| w.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx)).unwrap();
            self.r.cx.run_until_parked();
            if took {
                return true;
            }
        }
        let key = Keystroke::parse(key).unwrap();
        self.choose(|_, k| k == Some(&key))
    }

    fn quit_by(&mut self, key: bool) -> bool {
        if key {
            self.stroke("cmd-q")
        } else {
            self.choose(|t, _| t == "Quit Fini")
        }
    }

    /// The front window is a mail window with the question on it.
    fn question_in_front(&mut self, case: &str) {
        let h = self.active().unwrap_or_else(|| panic!("{case}: a window is in front"));
        let v = h.downcast::<MainView>().unwrap_or_else(|| panic!("{case}: a mail window is in front"));
        let q = v.read_with(&self.r.cx, |v, _| question::over(&v.model).map(|q| q.name)).unwrap();
        assert!(q.is_some_and(|q| q.contains("quit-sheet")), "{case}: it asks");
        let mut c = VisualTestContext::from_window(h, &mut self.r.cx);
        assert!(c.debug_bounds("quit-sheet").is_some(), "{case}: the question is drawn");
    }

    /// A draft of which Fini asks whether its formatting may go.
    fn draft_that_asks(&mut self) -> ComposerId {
        let red = b"From: pat@example.com\r\nTo: kate@example.net\r\nSubject: Plans\r\nContent-Type: text/html\r\n\r\n<div>Hello <font color=\"#cc0000\">there</font></div>\r\n".to_vec();
        let d = self.w.rt.block_on(self.w.provider.create_draft(&DraftContent { rfc822: red, thread_id: None })).unwrap();
        let account = self.r.eng.borrow().identities.accounts[0].account.clone();
        let token = self.r.eng.borrow_mut().fetch_draft(&account, DraftRef::Id(d.provider_draft_id));
        self.w.rt.block_on(compose::pump(&self.r.eng));
        let got = self.r.eng.borrow_mut().take_opened(token).unwrap().unwrap();
        let OpenDraft::Show(id, None) = self.r.eng.borrow_mut().open_draft(got, |_, _| None) else { panic!("opens") };
        let mut e = self.r.eng.borrow_mut();
        let c = e.get_mut(id).unwrap();
        c.body = format!("{TEXT}. {}", c.body);
        c.touch(0);
        assert!(c.asks());
        id
    }

    fn use_keys(&mut self, json: &str) {
        let path = self.w.dir.path().join("keys.json");
        std::fs::write(&path, json).unwrap();
        let f = KeymapFile::new(&path, Platform::Mac, Preset::Fini);
        assert!(f.issues.is_empty(), "{:?}", f.issues);
        self.r.cx.update(|cx| app::use_keymap(cx, f.keymap.clone(), vec![]));
        self.r.cx.run_until_parked();
    }
}

/// Fini › Quit Fini and ⌘Q do the same in every window and with none open:
/// Fini ends, or it asks about the message that waits.
#[test]
fn plt_12_quit_does_the_same_from_every_window_and_from_none() {
    for front in PLACES {
        for (what, make) in CASES {
            for key in [false, true] {
                let case = format!("{front:?}, {what}, {}", if key { "⌘Q" } else { "menu" });
                let mut m = make();
                m.put(front);
                assert!(m.quit_by(key), "{case}: it can be chosen");
                let waits = what != "nothing waits";
                assert_eq!(m.ended(), !waits, "{case}");
                assert_eq!(m.asks(), waits, "{case}");
                if waits {
                    m.question_in_front(&case);
                    m.stays();
                } else {
                    m.r.quit();
                }
            }
        }
    }
}

/// The Dock's Quit, and another app that asks Fini to quit: macOS is told no
/// while there is something to ask.
#[test]
fn plt_12_the_docks_quit_asks_what_cmd_q_asks() {
    for front in PLACES {
        for (what, make) in CASES {
            let case = format!("{front:?}, {what}");
            let mut m = make();
            m.put(front);
            let waits = what != "nothing waits";
            assert_eq!(m.r.cx.update(compose::quit::may_end), !waits, "{case}");
            m.r.cx.run_until_parked();
            assert_eq!(m.asks(), waits, "{case}");
            if waits {
                m.question_in_front(&case);
            }
            m.r.quit();
        }
    }
}

/// A Quit with a key of the person's own: that key quits from everywhere, the
/// menu shows it, and ⌘Q is free.
#[test]
fn mnu_05_a_quit_with_another_key_works_from_everywhere() {
    for front in PLACES {
        let mut m = Mail::idle();
        m.put(front);
        // Changed while this window is in front, as in Settings › Keyboard.
        m.use_keys(r#"[{"context":"Global","bindings":{"cmd-q":null,"cmd-alt-y":"app.quit"}}]"#);
        let shown = m.menu().into_iter().find(|(t, _, _)| t == "Quit Fini").unwrap().2;
        assert_eq!(shown, Some(Keystroke::parse("cmd-alt-y").unwrap()), "{front:?}: the menu shows it");
        m.stroke("cmd-q");
        assert!(!m.ended(), "{front:?}: ⌘Q is free");
        assert!(m.stroke("cmd-alt-y"), "{front:?}");
        assert!(m.ended(), "{front:?}: the new key quits");
        m.r.quit();
    }
}

/// ⌘Q while the question is open: the same question comes to the front, from
/// another window too.
#[test]
fn cmp_38_a_second_quit_brings_the_question_forward() {
    for (what, make) in &CASES[1..] {
        let mut m = make();
        let main = m.main;
        m.put(Front::SettingsOverMail);
        let settings = m.active().unwrap();
        for n in 1..4 {
            m.activate(settings);
            assert!(m.stroke("cmd-q"));
            let case = format!("{what}, quit {n}");
            assert_eq!(m.active(), Some(main), "{case}");
            m.question_in_front(&case);
            assert_eq!(m.r.cx.windows().len(), 2, "{case}: no other window opens");
            assert_eq!(m.r.eng.borrow().quit_waits(), 1, "{case}");
        }
        // One answer closes it.
        m.r.command(main, "fini.quit.cancel", None);
        assert!(!m.asks() && !m.ended(), "{what}");
        m.r.quit();
    }
}

/// With only a compose window behind Settings, that one comes with the question.
#[test]
fn cmp_38_a_compose_window_brings_the_question() {
    let mut m = Mail::held(true);
    m.put(Front::Compose);
    let compose = m.active().unwrap();
    let settings = m.settings();
    m.activate(settings);
    assert!(m.stroke("cmd-q"));
    assert_eq!(m.active(), Some(compose));
    m.question_in_front("compose behind Settings");
    assert_eq!(m.r.cx.windows().len(), 2);
    m.stays();
}

/// A draft whose own question is open keeps Fini open, and comes to the front.
#[test]
fn cmp_55_a_draft_that_asks_comes_forward_at_a_quit() {
    for front in PLACES {
        let mut m = Mail::idle();
        m.put(front);
        let id = m.draft_that_asks();
        let front_was = m.active();
        assert!(m.quit_by(true), "{front:?}");
        m.ticks();
        assert!(!m.ended(), "{front:?}: Fini stays open");
        let shows = |m: &mut Mail| {
            let e = m.r.eng.clone();
            let all: Vec<_> = m.r.cx.windows().into_iter().filter(|h| h.downcast::<MainView>().is_some_and(|w| {
                let host = w.read_with(&m.r.cx, |v, _| v.model.compose.as_ref().map(|c| c.draft.id)).unwrap();
                host.is_some_and(|d| e.borrow().hosts.get(&d) == Some(&id))
            })).collect();
            assert_eq!(all.len(), 1, "{front:?}: one window has the draft that asks");
            all[0]
        };
        let draft = shows(&mut m);
        // Again, with the window from before in front, if that is still there.
        if let Some(h) = front_was.filter(|h| m.r.cx.windows().contains(h)) {
            m.activate(h);
        }
        assert!(m.quit_by(true), "{front:?}");
        m.ticks();
        assert_eq!(m.active(), Some(draft), "{front:?}: it is in front");
        assert_eq!(shows(&mut m), draft);
        let said = m.r.shared.borrow().mailbox.notices.iter().filter(|n| *n == DRAFT_ASKS).count();
        assert_eq!(said, 1, "{front:?}: said once");
        assert!(!m.ended(), "{front:?}");
        m.r.quit();
    }
}

/// The same draft, when Fini looks for its window while the main one is still
/// on its way.
#[test]
fn cmp_55_a_draft_that_asks_waits_for_the_main_window() {
    let mut m = Mail::idle();
    m.put(Front::Nothing);
    let id = m.draft_that_asks();
    let s = m.r.shared.clone();
    m.r.cx.update(|cx| {
        assert!(!compose::quit::may_end(cx));
        assert!(cx.windows().is_empty(), "the main window is not there yet");
        fini_app::views::compose::tick_app(cx, &s);
    });
    m.ticks();
    let hosts = m.r.windows(WindowKind::Compose).into_iter().filter_map(|(v, _)| v.read_with(&m.r.cx, |v, _| v.model.compose.as_ref().map(|c| c.draft.id)));
    let shown: Vec<_> = hosts.map(|h| m.r.eng.borrow().hosts[&h]).collect();
    assert_eq!(shown, [id]);
    m.r.quit();
}

/// Text that is not saved yet is saved by a quit from Settings too.
#[test]
fn cmp_56_a_quit_from_settings_saves_what_is_being_written() {
    for what in [What::New, What::InGmail, What::Reply] {
        let mut m = Mail::idle();
        write(&m.w, &mut m.r, what);
        let settings = m.settings();
        m.activate(settings);
        assert!(m.stroke("cmd-q"));
        assert!(m.ended(), "{what:?}");
        let Mail { w, r, .. } = m;
        r.quit();
        let d = w.drafts();
        assert_eq!(d.len(), 1, "{what:?}");
        saved_whole(&d[0].1, what);
        assert_eq!(w.send.sent().len(), 0);
    }
}

/// Only what the app and the window do themselves can be chosen where no mail
/// window is (D252), and in Settings what its fields do (D272, D273); what each does
/// there is in app_items.rs and field_select.rs.
#[test]
fn mnu_03_other_items_are_not_offered_without_a_mail_window() {
    for front in [Front::Settings, Front::SettingsOverMail, Front::Nothing] {
        let mut m = Mail::idle();
        m.put(front);
        let on: Vec<_> = m.menu().into_iter().map(|(t, a, _)| {
            let a = a.as_any();
            let own = a.is::<HideApp>() || a.is::<QuitApp>() || a.is::<app::AppItem>() || a.is::<app::WindowItem>();
            let field = front != Front::Nothing && a.is::<app::EditItem>() && ["Select All", "Copy", "Cut", "Paste", "Undo", "Redo"].contains(&t.as_str());
            (t, own || field)
        }).collect();
        for t in ["Select All", "Paste"] {
            assert_eq!(on.iter().any(|(o, _)| o == t), front != Front::Nothing, "{front:?}: {t}");
        }
        for t in ["Hide Fini", "Hide Others", "Quit Fini"] {
            assert!(on.iter().any(|(o, _)| o == t), "{front:?}: {t}");
        }
        for t in ["Reply", "Command Palette…", "Keyboard Shortcuts", "Inbox"] {
            assert!(!on.iter().any(|(o, _)| o == t), "{front:?}: {t}");
        }
        assert!(on.iter().all(|(_, own)| *own));
        m.r.quit();
    }
}

/// Settings › Keyboard keeps the key it records: ⌘Q does not quit, ⌘H does
/// not hide.
#[test]
fn key_22_a_recorded_key_does_not_reach_the_menu() {
    for key in ["cmd-q", "cmd-h", "cmd-alt-h"] {
        let mut m = Mail::idle();
        m.put(Front::Settings);
        let h = m.active().unwrap();
        let v = h.downcast::<sv::SettingsView>().unwrap();
        v.update(&mut m.r.cx, |v, _, _| v.recording = Some("fini.done".into())).unwrap();
        let took = h.update(&mut m.r.cx, |_, w, cx| w.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx)).unwrap();
        m.r.cx.run_until_parked();
        assert!(took, "{key} stays in Settings");
        assert!(!m.ended(), "{key}");
        assert_eq!(v.read_with(&m.r.cx, |v, _| v.recording.clone()).unwrap(), None);
        let file = std::fs::read_to_string(m.w.dir.path().join("keymap.json")).unwrap();
        assert!(file.contains("fini.done"), "{key} is recorded: {file}");
        m.r.quit();
    }
}

/// macOS asks while GPUI is in an update, where a second one would panic: it
/// is told no, and Fini does what was asked of it as soon as it is free.
#[test]
fn plt_12_a_quit_during_an_update_is_not_lost() {
    for (what, make) in CASES {
        for front in [Front::Mail, Front::Settings, Front::Nothing] {
            let case = format!("{front:?}, {what}");
            let mut m = make();
            m.put(front);
            let waits = what != "nothing waits";
            m.r.cx.update(|cx| {
                let inside = cx.to_async();
                assert!(!app::macos_asks(&inside), "{case}: not now");
                assert!(!app::macos_asks(&inside), "{case}: nor the second time");
            });
            m.r.cx.executor().advance_clock(Duration::from_millis(100));
            m.r.cx.run_until_parked();
            assert_eq!((m.ended(), m.asks()), (!waits, waits), "{case}");
            if waits {
                m.question_in_front(&case);
            }
            // Outside of one it is answered at once.
            let free = m.r.cx.to_async();
            assert_eq!(app::macos_asks(&free), !waits, "{case}");
            m.r.quit();
        }
    }
}

/// Install and Relaunch never meets the quit's question: while a message waits
/// or a text is unsaved Fini says that it can't install yet (REQ-PLT-14). Once
/// nothing is left, it quits to install and opens again.
#[test]
fn plt_14_install_and_relaunch_is_not_offered_while_a_quit_would_ask() {
    use fini_app::update::{offer_install, StagedUpdate, INSTALL_BUTTONS};
    let install = |m: &mut Mail| {
        let v = m.main.downcast::<MainView>().unwrap();
        m.r.cx.update(|cx| offer_install(cx, v));
        m.r.cx.run_until_parked();
        assert_eq!(m.r.cx.pending_prompt().unwrap().0, "Fini 9.9.9 is ready to install.");
        m.r.cx.simulate_prompt_answer(INSTALL_BUTTONS[0]);
        m.r.cx.run_until_parked();
    };
    let cases: [(&str, fn() -> Mail); 5] = [
        ("nothing waits", Mail::idle),
        ("held", || Mail::held(true)),
        ("held, not saved", || Mail::held(false)),
        ("a draft that asks", || {
            let mut m = Mail::idle();
            m.put(Front::Mail);
            m.draft_that_asks();
            m
        }),
        ("unsaved text", || {
            let mut m = Mail::idle();
            write(&m.w, &mut m.r, What::New);
            m
        }),
    ];
    for (what, make) in cases {
        let mut m = make();
        m.r.shared.borrow_mut().update.staged = Some(StagedUpdate { version: "9.9.9".into(), app: m.w.dir.path().into() });
        install(&mut m);
        if what != "nothing waits" {
            assert_eq!(m.r.cx.pending_prompt().expect(what).0, "Fini 9.9.9 can't install yet", "{what}");
            assert_eq!(m.r.eng.borrow().quit, None, "{what}: the quit asks nothing");
            assert!(!m.ended(), "{what}");
            assert!(!m.r.shared.borrow().update.relaunch, "{what}");
            m.r.quit();
            continue;
        }
        assert!(m.ended(), "{what}");
        assert!(m.r.shared.borrow().update.relaunch, "{what}: and opens again");
        m.r.quit();
    }
}

/// The alert that Fini did not quit is there once, however often it is tried.
#[test]
fn cmp_56_a_refused_quit_says_so_once() {
    let mut m = Mail::idle();
    write(&m.w, &mut m.r, What::New);
    std::fs::create_dir_all(m.w.dir.path().join("drafts.json/x")).unwrap();
    m.w.gmail.go_offline();
    let settings = m.settings();
    for round in 0..2 {
        for _ in 0..3 {
            m.activate(settings);
            assert!(m.stroke("cmd-q"));
            assert!(m.active().unwrap().downcast::<MainView>().is_some(), "the alert's window is in front");
        }
        assert!(!m.r.cx.update(compose::quit::may_end), "nor by the Dock");
        m.r.cx.run_until_parked();
        assert_eq!(m.r.cx.pending_prompt().unwrap().0, compose::quit::REFUSED);
        m.r.cx.simulate_prompt_answer("OK");
        m.r.cx.run_until_parked();
        assert!(!m.r.cx.has_pending_prompt(), "round {round}: one alert");
    }
    assert!(!m.ended());
    m.w.online();
    m.r.quit();
}

/// With windows open and none in front, as when all are in the Dock, the
/// alert's window is fetched: for the first alert, and while it is open.
#[test]
fn cmp_56_a_refused_quit_fetches_its_window() {
    let mut m = Mail::idle();
    write(&m.w, &mut m.r, What::New);
    std::fs::create_dir_all(m.w.dir.path().join("drafts.json/x")).unwrap();
    m.w.gmail.go_offline();
    let dir = tempfile::tempdir().unwrap();
    let (ring, _on) = crate::reopen::log_ring(dir.path());
    let fetched = || crate::reopen::window_lines(&ring).iter().filter(|l| l.contains("brought forward") && l.contains("a quit was refused")).count();
    for n in 1..3 {
        if let Some(h) = m.active() {
            VisualTestContext::from_window(h, &mut m.r.cx).deactivate_window();
        }
        assert_eq!(m.active(), None);
        assert!(!m.r.cx.update(compose::quit::may_end));
        m.r.cx.run_until_parked();
        assert!(m.active().is_some(), "{n}");
        assert_eq!(m.r.cx.pending_prompt().unwrap().0, compose::quit::REFUSED);
        assert_eq!(fetched(), n);
    }
    m.r.cx.simulate_prompt_answer("OK");
    m.r.cx.run_until_parked();
    assert!(!m.r.cx.has_pending_prompt(), "one alert");
    m.w.online();
    m.r.quit();
}

/// Its window closes with the alert, and the next quit says it in another.
#[test]
fn cmp_56_a_refused_quit_says_so_again_when_its_window_is_gone() {
    let mut m = Mail::idle();
    write(&m.w, &mut m.r, What::New);
    std::fs::create_dir_all(m.w.dir.path().join("drafts.json/x")).unwrap();
    m.w.gmail.go_offline();
    let main = m.main;
    // The main window is the first one: the alert is on it.
    assert!(!m.r.cx.update(compose::quit::may_end));
    // Not parked in between: the first alert's end is not known yet.
    main.update(&mut m.r.cx, |_, w, _| w.remove_window()).unwrap();
    assert!(!m.r.cx.update(compose::quit::may_end));
    m.r.cx.simulate_prompt_answer("OK");
    m.r.cx.run_until_parked();
    assert_eq!(m.r.cx.pending_prompt().expect("in the other window").0, compose::quit::REFUSED);
    m.r.cx.simulate_prompt_answer("OK");
    m.r.cx.run_until_parked();
    assert!(!m.r.cx.update(compose::quit::may_end));
    assert!(m.r.cx.has_pending_prompt(), "and the quit after that");
    m.w.online();
    m.r.quit();
}

#[path = "field_select.rs"]
mod field_select;
#[path = "app_items.rs"]
mod app_items;
