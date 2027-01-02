//! What the app and every window do themselves: the menu bar and the Dock menu
//! offer it wherever one is, and it does something there (decisions.md D252).

use super::*;
use fini_app::app::{AppItem, RunCommand, WindowItem, APP_ITEMS, WINDOW_ITEMS};
use fini_app::integration::engine::{Cmd, Hub};
use fini_app::integration::runtime;
use fini_app::views::activity;
use fini_platform::fake::FakePlatform;
use std::sync::Arc;

/// Where no mail window is in front.
const NO_MAIL: [Front; 4] = [Front::Activity, Front::Settings, Front::SettingsOverMail, Front::Nothing];

impl Mail {
    /// A Fini as `front` says, whose settings are in a folder of its own.
    fn at(front: Front) -> Mail {
        let mut m = Mail::idle();
        let dir = m.w.dir.path().to_path_buf();
        m.r.cx.update(|cx| sv::init_in(cx, dir.clone(), dir.join("keymap.json")));
        m.r.cx.update(|cx| fini_app::platform::default_mail::install(cx, Arc::new(FakePlatform::default())));
        m.put(front);
        m.r.cx.update(app::menus_follow);
        m
    }

    /// The ids of [`APP_ITEMS`] and [`WINDOW_ITEMS`] that can be chosen now. Any
    /// other command that can be is a fault: nothing here would run it.
    fn offered(&mut self) -> Vec<String> {
        let mut out = vec![];
        for (title, a, _) in self.menu() {
            let a = a.as_any();
            assert!(a.downcast_ref::<RunCommand>().is_none(), "{title} needs a mail window");
            out.extend(a.downcast_ref::<AppItem>().map(|i| i.id.clone()));
            out.extend(a.downcast_ref::<WindowItem>().map(|i| i.id.clone()));
        }
        out.sort();
        out.dedup();
        out
    }

    fn pick(&mut self, id: &str) {
        let of = |a: &dyn std::any::Any| a.downcast_ref::<AppItem>().is_some_and(|i| i.id == id) || a.downcast_ref::<WindowItem>().is_some_and(|i| i.id == id);
        let (_, a, _) = self.menu().into_iter().find(|(_, a, _)| of(a.as_any())).unwrap_or_else(|| panic!("{id} is offered"));
        self.r.cx.update(|cx| cx.dispatch_action(&*a));
        self.wait();
    }

    fn wait(&mut self) {
        for _ in 0..4 {
            self.r.cx.run_until_parked();
            self.r.cx.executor().advance_clock(Duration::from_millis(50));
        }
        self.r.cx.run_until_parked();
    }

    fn count(&mut self, kind: WindowKind) -> usize {
        self.r.windows(kind).len()
    }

    fn front_kind(&mut self) -> Option<WindowKind> {
        let h = self.active()?.downcast::<MainView>()?;
        h.read_with(&self.r.cx, |v, _| v.model.kind).ok()
    }

    /// Choose `id` and see what it does. An id without an arm fails: whoever adds
    /// an item says here what it does without a mail window.
    fn does(&mut self, id: &str, case: &str) {
        let (viewers, composes, windows) = (self.count(WindowKind::Viewer), self.count(WindowKind::Compose), self.r.cx.windows().len());
        let front = self.active();
        match id {
            "fini.compose" => {
                self.pick(id);
                assert_eq!(self.count(WindowKind::Compose), composes + 1, "{case}");
                assert_eq!(self.front_kind(), Some(WindowKind::Compose), "{case}: and has the keyboard");
            }
            "fini.window.new_viewer" => {
                self.pick(id);
                assert_eq!(self.count(WindowKind::Viewer), viewers + 1, "{case}");
            }
            "fini.settings" => {
                self.pick(id);
                assert!(self.r.cx.update(|cx| sv::window(cx)).is_some(), "{case}");
            }
            "fini.settings.accounts" | "fini.account.add" => {
                self.pick(id);
                let h = self.r.cx.update(|cx| sv::window(cx)).unwrap_or_else(|| panic!("{case}: Settings"));
                let (pane, adding) = h.read_with(&self.r.cx, |v, _| (v.pane, v.adding.is_some())).unwrap();
                assert_eq!((pane, adding), (fini_app::settings::schema::Pane::Accounts, id == "fini.account.add"), "{case}");
            }
            "fini.make_default_mail_app" => {
                let mac = Arc::new(FakePlatform::default());
                self.r.cx.update(|cx| fini_app::platform::default_mail::install(cx, mac.clone()));
                self.wait();
                self.pick(id);
                assert!(mac.calls().iter().any(|c| *c == "make_default_mail_handler"), "{case}");
            }
            "fini.check_updates" | "fini.about" => {
                // A build that cannot update says so at once, without the network.
                self.r.shared.borrow_mut().update.status = fini_app::update::Status::Off("Updates are off in this build".into());
                self.pick(id);
                if let Some((v, _)) = self.r.windows(WindowKind::Viewer).first().filter(|_| front.is_none() && id == "fini.check_updates") {
                    // A mail window gives this answer in its toast.
                    let toast = v.read_with(&self.r.cx, |v, _| v.model.toast.as_ref().map(|t| t.to_string()));
                    assert_eq!(toast, Some(self.r.shared.borrow().update.result_text()), "{case}");
                    return;
                }
                let said = self.r.cx.pending_prompt().unwrap_or_else(|| panic!("{case}: an alert")).0;
                let wanted = if id == "fini.about" { app::about_title() } else { self.r.shared.borrow().update.result_text() };
                assert_eq!(said, wanted, "{case}");
                // On the window in front, or on the main window that opened for it.
                assert_eq!(self.r.cx.windows().len(), windows.max(1), "{case}");
                if front.is_some() {
                    assert_eq!(self.active(), front, "{case}");
                }
                self.r.cx.simulate_prompt_answer("OK");
            }
            "fini.window.sync_activity" | "fini.sync_status" => {
                self.pick(id);
                assert!(self.r.cx.update(|cx| activity::window(cx)).is_some(), "{case}");
            }
            "fini.sync_now" => {
                let hub = Hub::new(fini_triage::Triage::with_defaults());
                runtime::install(hub.clone());
                self.pick(id);
                runtime::uninstall();
                assert!(hub.cmds.lock().unwrap().iter().any(|c| matches!(c, Cmd::PollNow)), "{case}");
            }
            "fini.toggle_offline" => {
                for off in [true, false] {
                    self.pick(id);
                    assert_eq!(self.r.shared.borrow().mailbox.offline_by_choice, off, "{case}");
                    let title = if off { "Go Online" } else { "Go Offline" };
                    assert!(self.menu().iter().any(|(t, _, _)| t == title), "{case}: the menu says {title}");
                }
            }
            "window.close" => {
                self.pick(id);
                assert!(!self.r.cx.windows().contains(&front.unwrap()), "{case}");
            }
            "window.close_all" => {
                self.pick(id);
                assert!(self.r.cx.windows().is_empty(), "{case}");
            }
            // GPUI's test window cannot be minimised: that it is heard is all there is.
            "window.minimize" | "window.minimize_all" => assert!(front.is_some(), "{case}"),
            _ => panic!("{case}: what does this do without a mail window?"),
        }
    }
}

/// With Settings or Sync Activity in front, and with no window, the menu bar
/// offers what the app and the window do, and nothing else of Fini's.
#[test]
fn mnu_03_what_is_offered_without_a_mail_window_does_something() {
    for front in NO_MAIL {
        let offered = Mail::at(front).offered();
        // Pause Agents has nothing behind it yet and is in no menu (REQ-MNU-08).
        let app = APP_ITEMS.iter().filter(|i| **i != "agents.toggle_pause");
        let window = WINDOW_ITEMS.iter().filter(|i| front != Front::Nothing && (**i != "window.close_all" || front == Front::SettingsOverMail));
        let mut wanted: Vec<String> = app.chain(window).map(|i| i.to_string()).collect();
        wanted.sort();
        assert_eq!(offered, wanted, "{front:?}");
        for id in offered {
            let mut m = Mail::at(front);
            m.does(&id, &format!("{front:?}, {id}"));
            m.r.quit();
        }
    }
}

/// The Dock's items are of the same list, so they work with Fini in the
/// background, when macOS names no window of it.
#[test]
fn mnu_09_the_docks_items_need_no_window() {
    let m = Mail::at(Front::Mail);
    let (mut state, dynamic) = {
        let w = WindowModel::new(m.r.shared.clone(), WindowKind::Viewer);
        (w.menu_state(), w.dynamic())
    };
    state.mcp_enabled = true;
    let ids: Vec<String> = fini_app::menus::dock(&state, &dynamic).into_iter().filter_map(|i| i.command).collect();
    assert!(ids.len() >= 4, "{ids:?}");
    for id in ids {
        assert!(APP_ITEMS.contains(&id.as_str()), "{id} would be grey in the background");
    }
    m.r.quit();
    // Main window open, none in front: as from the Dock.
    for id in ["fini.compose", "fini.window.new_viewer", "fini.sync_now", "fini.toggle_offline"] {
        let mut m = Mail::at(Front::Mail);
        let main = m.main;
        VisualTestContext::from_window(main, &mut m.r.cx).deactivate_window();
        assert_eq!(m.active(), None);
        m.does(id, &format!("the Dock, {id}"));
        m.r.quit();
    }
}

/// With a mail window in front a new message is from the account it shows, by
/// the menu as by the key; with Settings in front from the default one.
#[test]
fn mnu_03_new_message_is_from_the_account_in_front() {
    let from = |m: &mut Mail| {
        let (_, h) = m.r.windows(WindowKind::Compose)[0].clone();
        h.downcast::<MainView>().unwrap().read_with(&m.r.cx, |v, _| v.model.compose.as_ref().unwrap().draft.account.clone()).unwrap()
    };
    let mut m = Mail::at(Front::Mail);
    let v = m.main.downcast::<MainView>().unwrap();
    let all: Vec<_> = m.r.shared.borrow().mailbox.accounts.iter().map(|a| a.id().clone()).collect();
    let default = compose::link_account(&m.r.shared, true).unwrap();
    let other = all.iter().find(|a| **a != default).expect("more than one account").clone();
    v.update(&mut m.r.cx, |v, _, _| v.model.filter = vec![other.clone()]).unwrap();
    m.pick("fini.compose");
    assert_eq!(from(&mut m), other, "the menu");
    m.r.quit();

    let mut m = Mail::at(Front::SettingsOverMail);
    let v = m.main.downcast::<MainView>().unwrap();
    v.update(&mut m.r.cx, |v, _, _| v.model.filter = vec![other.clone()]).unwrap();
    m.pick("fini.compose");
    assert_eq!(from(&mut m), default, "from Settings");
    m.r.quit();
}

/// Their keys work there too, the person's own as well.
#[test]
fn mnu_05_the_keys_of_app_and_window_items_work_without_a_mail_window() {
    for front in NO_MAIL {
        let mut m = Mail::at(front);
        assert!(m.stroke("cmd-n"), "{front:?}");
        m.wait();
        assert_eq!(m.front_kind(), Some(WindowKind::Compose), "{front:?}");
        m.r.quit();
        let mut m = Mail::at(front);
        m.use_keys(r#"[{"context":"Global","bindings":{"cmd-n":null,"cmd-alt-y":"fini.compose"}}]"#);
        assert!(!m.stroke("cmd-n"), "{front:?}: ⌘N is free");
        assert!(m.stroke("cmd-alt-y"), "{front:?}");
        m.wait();
        assert_eq!(m.front_kind(), Some(WindowKind::Compose), "{front:?}");
        m.r.quit();
    }
    for front in [Front::Activity, Front::Settings] {
        let mut m = Mail::at(front);
        assert!(m.stroke("cmd-w"), "{front:?}");
        assert!(m.r.cx.windows().is_empty(), "{front:?}: closed");
        m.r.quit();
    }
}

/// While Settings records a shortcut, ⌘W and ⌘M are that shortcut.
#[test]
fn key_22_a_recorded_cmd_w_does_not_close_settings() {
    for key in ["cmd-w", "cmd-m", "cmd-n"] {
        let mut m = Mail::at(Front::Settings);
        let h = m.active().unwrap();
        h.downcast::<sv::SettingsView>().unwrap().update(&mut m.r.cx, |v, _, _| v.recording = Some("fini.done".into())).unwrap();
        let took = h.update(&mut m.r.cx, |_, w, cx| w.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx)).unwrap();
        m.wait();
        assert!(took, "{key} stays in Settings");
        assert_eq!(m.r.cx.windows(), [h], "{key}");
        m.r.quit();
    }
}

/// Once the last account is gone, New Message is grey, also with no mail
/// window to say so.
#[test]
fn mnu_13_new_message_needs_an_account_without_a_mail_window_too() {
    let mut m = Mail::at(Front::Settings);
    m.r.shared.borrow_mut().mailbox.accounts.clear();
    m.r.cx.update(app::menus_follow);
    assert!(!m.offered().contains(&"fini.compose".to_string()));
    m.r.quit();
}

/// The alert that an update can't install yet shows the Outbox from Settings
/// too: the main window opens with it.
#[test]
fn plt_14_show_outbox_works_from_settings() {
    use fini_app::update::{offer_install, StagedUpdate, INSTALL_BUTTONS, REFUSAL_BUTTONS};
    let mut m = Mail::held(true);
    m.put(Front::Settings);
    m.r.shared.borrow_mut().update.staged = Some(StagedUpdate { version: "9.9.9".into(), app: m.w.dir.path().into() });
    let at = m.active().unwrap();
    m.r.cx.update(|cx| offer_install(cx, at));
    for b in [INSTALL_BUTTONS[0], REFUSAL_BUTTONS[0]] {
        m.r.cx.run_until_parked();
        m.r.cx.simulate_prompt_answer(b);
    }
    m.wait();
    let h = m.active().unwrap().downcast::<MainView>().expect("the main window is in front");
    assert_eq!(h.read_with(&m.r.cx, |v, _| v.model.view.clone()).unwrap(), fini_app::state::mailbox::View::Outbox);
    m.r.quit();
}

/// Windows are open and none is in front, as when all are in the Dock: an alert
/// comes with the main window, and Settings and Sync Activity come themselves.
#[test]
fn mnu_03_with_no_window_in_front_the_answer_brings_one() {
    let behind = |front: Front| {
        let mut m = Mail::at(front);
        let h = m.active().unwrap();
        VisualTestContext::from_window(h, &mut m.r.cx).deactivate_window();
        assert_eq!(m.active(), None);
        (m, h)
    };
    for front in [Front::Mail, Front::SettingsOverMail] {
        for id in ["fini.about", "fini.check_updates"] {
            let (mut m, _) = behind(front);
            let main = m.main;
            m.r.shared.borrow_mut().update.status = fini_app::update::Status::Off("Updates are off in this build".into());
            m.pick(id);
            assert_eq!(m.active(), Some(main), "{front:?}, {id}");
            if id == "fini.about" {
                assert_eq!(m.r.cx.pending_prompt().expect("About Fini").0, app::about_title());
                m.r.cx.simulate_prompt_answer("OK");
            } else {
                let toast = main.downcast::<MainView>().unwrap().read_with(&m.r.cx, |v, _| v.model.toast.is_some()).unwrap();
                assert!(toast, "{front:?}: the main window says it");
            }
            m.r.quit();
        }
    }
    // With Settings alone the main window opens for it.
    let (mut m, settings) = behind(Front::Settings);
    m.pick("fini.about");
    assert!(m.r.cx.pending_prompt().is_some());
    assert!(m.active().is_some_and(|h| h != settings));
    assert_eq!(m.count(WindowKind::Viewer), 1);
    m.r.cx.simulate_prompt_answer("OK");
    m.r.quit();
    for (front, ids) in [(Front::SettingsOverMail, &["fini.settings", "fini.settings.accounts", "fini.account.add"][..]), (Front::Activity, &["fini.window.sync_activity", "fini.sync_status"][..])] {
        for id in ids {
            let (mut m, h) = behind(front);
            let open = m.r.cx.windows().len();
            m.pick(id);
            assert_eq!((m.active(), m.r.cx.windows().len()), (Some(h), open), "{id}");
            m.r.quit();
        }
    }
}

/// A third window changes nothing in the menus. It is noted all the same, and
/// they are not built again at every look.
#[test]
fn mnu_13_the_menus_are_not_built_again_for_the_same_facts() {
    let mut m = Mail::at(Front::SettingsOverMail);
    m.r.cx.update(|cx| activity::open(cx, None));
    m.r.cx.run_until_parked();
    assert_eq!(m.r.cx.windows().len(), 3);
    m.r.cx.update(app::menus_follow);
    assert!(!m.r.cx.update(app::menus_follow), "nothing new");
    m.r.quit();
}
