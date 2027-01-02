//! A `settings.json` that can't be read, wholly or in part (REQ-SET-04, decisions.md D257).

use fini_app::settings::model::{Alias, Leaving, SignatureRow};
use fini_app::settings::store::SettingsStore;
use fini_app::settings::Settings;
use fini_app::theme::{Density, ThemeMode};
use fini_core::{Ownership, ProviderKind};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const NOW: i64 = 1_800_000_000_000;

/// Three accounts, two signatures, a removal that is not finished, and some choices.
fn full() -> Settings {
    let mut s = Settings::default();
    for (id, at) in [("id-a", "pat@example.com"), ("id-b", "work@example.com"), ("id-c", "club@example.org")] {
        s.add_account(id, ProviderKind::Gmail, at, "Pat", Ownership::Mine);
        s.accounts.last_mut().unwrap().default_from = Some(at.into());
    }
    for (account, at) in [("id-a", "pat@example.com"), ("id-b", "work@example.com")] {
        s.compose.signatures.push(SignatureRow { account: account.into(), address: at.into(), html: "<p>Pat</p>".into(), ..Default::default() });
    }
    s.removing.push(Leaving { id: "id-z".into(), address: "old@example.com".into(), ..Default::default() });
    // Only the first has a name for its address: no other may get it.
    s.accounts[0].from_names = vec![Alias { address: "pat@example.com".into(), name: "Patricia".into(), ..Default::default() }];
    s.accounts[1].default_from = None;
    s.theme = ThemeMode::Dark;
    s.density = Density::Roomy;
    s.inbox.undo_depth = 70;
    s.calendar.accounts.insert("id-b".into(), false);
    s.normalised()
}

fn names(dir: &Path) -> Vec<String> {
    let mut n: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    n.sort();
    n
}

/// A start with these bytes in the file, and then one change in Settings.
fn start_and_change(bytes: &[u8]) -> (tempfile::TempDir, Settings, Settings) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(Settings::path_in(dir.path()), bytes).unwrap();
    let (mut st, mut s) = SettingsStore::open(dir.path());
    assert_eq!(s, Settings::load(dir.path()).normalised(), "the launch and the window read the same");
    let started = s.clone();
    st.sync(&mut s, NOW);
    assert_eq!(std::fs::read(Settings::path_in(dir.path())).unwrap(), bytes, "a start alone writes nothing");
    st.set(&mut s, "view.footer", json!(false), NOW).unwrap();
    let back = Settings::load(dir.path());
    assert_eq!(back, s, "what was changed is saved, whole");
    (dir, started, back)
}

/// One value Settings does not know, or a broken line, costs that value only.
#[test]
fn set_04_a_damaged_value_costs_itself_only() {
    let whole = full().to_json();
    let want = full();
    let cases: [(&str, &str, fn(&mut Settings)); 5] = [
        ("\"theme\": \"dark\"", "\"theme\": \"darkk\"", |s| s.theme = ThemeMode::System),
        ("\"undo_depth\": 70", "\"undo_depth\": seventy", |s| s.inbox.undo_depth = Settings::default().inbox.undo_depth),
        ("\"undo_depth\": 70", "\"undo_depth\": \"70\"", |s| s.inbox.undo_depth = Settings::default().inbox.undo_depth),
        ("\"id\": \"id-b\"", "\"id\": \"id-b", |s| s.accounts.retain(|a| a.id != "id-b")),
        ("\"default_from\": \"club@example.org\"", "\"default_from\": 7", |s| s.accounts.retain(|a| a.id != "id-c")),
    ];
    for (a, b, change) in cases {
        assert_eq!(whole.matches(a).count(), 1, "{a}");
        let bytes = whole.replace(a, b);
        let (dir, started, back) = start_and_change(bytes.as_bytes());
        let mut want = want.clone();
        change(&mut want);
        assert_eq!(started, want, "{b}");
        assert_eq!(back.accounts, want.accounts);
        assert_eq!(names(dir.path()), ["settings.json", "settings.unreadable-1.json"]);
        assert_eq!(std::fs::read_to_string(dir.path().join("settings.unreadable-1.json")).unwrap(), bytes, "the old file, as it was");
    }
}

/// Whatever happens to the file, Fini makes up no account, no signature and no removal:
/// each it has is one of the file's, unchanged.
#[test]
fn set_04_no_damage_makes_up_an_account_or_a_removal() {
    let (whole, want) = (full().to_json(), full());
    let lines: Vec<&str> = whole.lines().collect();
    let accounts_end = whole.find("\"inbox\"").unwrap();
    let check = |bytes: &[u8], what: String| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(Settings::path_in(dir.path()), bytes).unwrap();
        let s = Settings::load(dir.path());
        assert!(s.accounts.iter().all(|a| want.accounts.contains(a)), "{what}: {:?}", s.accounts);
        assert!(s.compose.signatures.iter().all(|a| want.compose.signatures.contains(a)), "{what}");
        assert!(s.removing.iter().all(|a| want.removing.contains(a)), "{what}");
        s
    };
    for cut in (0..whole.len()).step_by(97) {
        let s = check(&whole.as_bytes()[..cut], format!("cut off at {cut}"));
        assert!(cut < accounts_end || s.accounts == want.accounts, "cut off at {cut}, after the accounts");
    }
    // The lists' lines each, since a list is where one thing could pass for another; of the
    // others some.
    let in_a_list = |at: usize| lines[at].starts_with("    ") && lines[..=at].iter().rev().find(|l| !l.starts_with("    ")).is_some_and(|l| ["\"accounts\"", "\"compose\"", "\"removing\""].iter().any(|k| l.contains(k)));
    for at in (0..lines.len()).filter(|at| in_a_list(*at) || at % 7 == 0 || lines[*at].trim_end_matches(',').len() <= 3) {
        let without: Vec<&str> = lines.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, l)| *l).collect();
        // Still valid settings: nobody can tell that a line is missing.
        if Settings::parse(&without.join("\n")).is_err() {
            let s = check(without.join("\n").as_bytes(), format!("without line {at}"));
            assert!(s.accounts.len() >= 2 || lines[at].contains("\"accounts\""), "without line {at}, {:?}: one account at most is lost, not {:?}", lines[at], s.accounts.len());
        }
        // Two lines gone at a bracket: what was two things is one object now.
        if at + 1 < lines.len() && lines[at].trim_end_matches(',').len() <= 7 && lines[at].trim_start().starts_with(['{', '}', '[', ']']) {
            let without: Vec<&str> = lines.iter().enumerate().filter(|(i, _)| *i != at && *i != at + 1).map(|(_, l)| *l).collect();
            check(without.join("\n").as_bytes(), format!("without lines {at} and {}", at + 1));
        }
        let mut broken = lines.join("\n").into_bytes();
        let start = lines[..at].iter().map(|l| l.len() + 1).sum::<usize>();
        broken[start + lines[at].len() / 2] = 0xff;
        check(&broken, format!("a broken byte in line {at}"));
    }
}

/// An empty file is a file without settings. Nothing is there to be set aside.
#[test]
fn set_04_an_empty_file_starts_with_the_defaults() {
    let (dir, started, _) = start_and_change(b"");
    assert_eq!(started, Settings::default().normalised());
    assert_eq!(names(dir.path()), ["settings.json"]);
}

/// A file that can't be opened may be whole: it is never written over, and counts again
/// as soon as it can be opened.
#[test]
fn set_04_a_file_that_cannot_be_opened_is_never_written_over() {
    let dir = tempfile::tempdir().unwrap();
    let path = Settings::path_in(dir.path());
    full().save(dir.path()).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let mode = |m| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    let (mut st, mut s) = SettingsStore::open(dir.path());
    assert!(s.accounts.is_empty());
    assert!(st.set(&mut s, "view.footer", json!(false), NOW).is_err());
    st.sync(&mut s, NOW);
    assert!(s.save(dir.path()).is_err());
    // It can be opened now, and a change comes before Fini has looked again.
    mode(0o600);
    assert!(st.set(&mut s, "view.footer", json!(false), NOW).is_err());
    assert_eq!(names(dir.path()), ["settings.json"]);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(st.sync(&mut s, NOW).reloaded);
    assert_eq!(s, full());
}

/// A hand edit that is not valid, and then a change in Settings: the edit is set aside.
/// The file is for this user only, and nothing half-written stays.
#[test]
fn set_04_an_invalid_hand_edit_is_set_aside_before_the_next_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = Settings::path_in(dir.path());
    let (mut st, _) = SettingsStore::open(dir.path());
    let mut s = full();
    st.save(&s).unwrap();
    for n in 1..=2 {
        let edit = std::fs::read_to_string(&path).unwrap().replace("\"theme\": \"dark\"", &format!("\"theme\": {n}{n}"));
        std::fs::write(&path, &edit).unwrap();
        st.sync(&mut s, NOW);
        assert!(st.banner.is_some());
        st.set(&mut s, "view.footer", json!(n == 1), NOW).unwrap();
        assert!(st.banner.is_none());
        assert_eq!(std::fs::read_to_string(dir.path().join(format!("settings.unreadable-{n}.json"))).unwrap(), edit);
    }
    assert_eq!(names(dir.path()), ["settings.json", "settings.unreadable-1.json", "settings.unreadable-2.json"]);
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(Settings::load(dir.path()).accounts, full().accounts);
}

/// A change that can't be written stays, and is written as soon as it can be.
#[test]
fn set_04_a_change_that_could_not_be_saved_is_saved_later() {
    let dir = tempfile::tempdir().unwrap();
    full().save(dir.path()).unwrap();
    let (mut st, mut s) = SettingsStore::open(dir.path());
    let mode = |m| std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    assert!(st.set(&mut s, "view.footer", json!(false), NOW).is_err());
    assert!(!st.sync(&mut s, NOW).wrote);
    mode(0o700);
    assert!(!s.footer && st.sync(&mut s, NOW).wrote);
    assert!(!Settings::load(dir.path()).footer);
}

// ---- What Fini says of it (D257) -----------------------------------------

use fini_app::app;
use fini_app::attachments::desktop::{Call, RecordingDesktop};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::settings::unread::{self, Unread, CLOSED, PART};
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::Mailbox;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_app::views::settings as sv;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// The saved settings with the theme's line damaged.
fn damaged(dir: &Path) -> Vec<u8> {
    full().save(dir).unwrap();
    let text = std::fs::read_to_string(Settings::path_in(dir)).unwrap();
    let bad = text.replace("\"theme\": \"dark\"", "\"theme\": \"dark");
    assert_ne!(bad, text);
    std::fs::write(Settings::path_in(dir), &bad).unwrap();
    bad.into_bytes()
}

/// Fini has started on `dir`, and its main window is open.
struct Started<'a> {
    shared: SharedRef,
    view: gpui::Entity<MainView>,
    finder: Arc<RecordingDesktop>,
    vcx: &'a mut VisualTestContext,
}

fn start<'a>(cx: &'a mut TestAppContext, dir: &Path) -> Started<'a> {
    let settings = Settings::load(dir);
    let mut shared = Shared::new(Mailbox::empty(), Keymap::defaults(Platform::Mac, Preset::Fini));
    shared.unread_settings = Unread::after_read(dir, &settings);
    shared.settings = settings;
    let shared: SharedRef = Rc::new(RefCell::new(shared));
    let finder = Arc::new(RecordingDesktop::default());
    unread::show_in(finder.clone());
    let (s1, s2, d) = (shared.clone(), shared.clone(), dir.to_path_buf());
    cx.update(|cx| {
        app::init(cx, s1);
        sv::init_in(cx, d.clone(), d.join("keymap.json"));
    });
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s2, WindowKind::Viewer), None, window, cx));
    vcx.run_until_parked();
    Started { shared, view, finder, vcx }
}

impl Started<'_> {
    fn poll(&mut self) {
        self.vcx.update(|_, cx| sv::poll(cx));
        self.vcx.run_until_parked();
    }

    fn said(&mut self) -> Vec<String> {
        self.view.read_with(self.vcx, |v, _| v.model.banners().into_iter().map(|b| b.text).collect())
    }

    /// Click what is drawn there; the button's place is its own, the line's is its left end.
    fn click(&mut self, what: &'static str) {
        let b = self.vcx.debug_bounds(what).unwrap_or_else(|| panic!("{what} is drawn"));
        let at = if what.starts_with("banner-show") { b.center() } else { gpui::point(b.origin.x + gpui::px(20.), b.center().y) };
        self.vcx.simulate_click(at, Modifiers::none());
        self.vcx.run_until_parked();
    }

    fn shown(&self) -> Vec<Call> {
        self.finder.calls.lock().unwrap().clone()
    }
}

fn aside(dir: &Path, n: u32) -> PathBuf {
    dir.join(format!("settings.unreadable-{n}.json"))
}

/// A part could not be read: the file has its second name by then, once. The line shows
/// it in Finder, and goes when it is clicked.
#[gpui::test]
fn set_04_a_damaged_file_is_set_aside_and_the_banner_says_so(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let bytes = damaged(dir);
    let mut s = start(cx, dir);
    assert_eq!(s.said(), [PART]);
    assert_eq!(std::fs::read(aside(dir, 1)).unwrap(), bytes);
    assert_eq!(Unread::after_read(dir, &Settings::load(dir)), s.shared.borrow().unread_settings, "the next start gives it no third name");
    assert!(!aside(dir, 2).exists());
    s.click("banner-show-in-finder");
    assert_eq!(s.shown(), [Call::Reveal(aside(dir, 1))]);
    assert_eq!(s.said(), [PART], "still there");
    // A change is saved: the damaged file is what it was.
    let shared = s.shared.clone();
    s.vcx.update(|_, cx| sv::change(cx, &shared, |s| {
        s.footer = false;
        Ok(())
    })).unwrap();
    s.poll();
    assert_eq!(std::fs::read(aside(dir, 1)).unwrap(), bytes);
    assert!(!aside(dir, 2).exists() && Settings::load(dir) == s.shared.borrow().settings);
    assert_eq!(s.said(), [PART], "Fini's own save is not the person's answer");
    s.shared.borrow_mut().mailbox.notices.push("Something else.".into());
    s.view.update(s.vcx, |_, cx| cx.notify());
    s.vcx.run_until_parked();
    s.click("banner-1");
    assert_eq!(s.said(), [PART], "a click on another line");
    s.click("banner-0");
    assert!(s.said().is_empty());
}

/// It can't be opened: the line stays as long as that is so, and shows the file itself.
#[gpui::test]
fn set_04_a_file_that_cannot_be_opened_is_said_until_it_can(cx: &mut TestAppContext) {
    for then_damaged in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        if then_damaged {
            damaged(dir);
        } else {
            full().save(dir).unwrap();
        }
        let path = Settings::path_in(dir);
        let mode = |m| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o000);
        let mut s = start(cx, dir);
        assert_eq!(s.said(), [CLOSED]);
        s.click("banner-show-in-finder");
        assert_eq!(s.shown(), [Call::Reveal(path.clone())]);
        s.click("banner-0");
        s.poll();
        assert_eq!(s.said(), [CLOSED], "a click changes nothing about it");
        assert_eq!(names(dir), ["settings.json"]);
        mode(0o600);
        s.poll();
        let said: Vec<&str> = if then_damaged { vec![PART] } else { vec![] };
        assert_eq!(s.said(), said);
        assert_eq!(aside(dir, 1).exists(), then_damaged);
    }
}

/// Another program repairs the file: nothing is left to say. Written in place, it has
/// both names, and the second one goes; written anew, the damaged one stays.
#[gpui::test]
fn set_04_a_repaired_file_is_no_longer_said(cx: &mut TestAppContext) {
    for in_place in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let bytes = damaged(dir);
        let mut s = start(cx, dir);
        assert_eq!(s.said(), [PART]);
        if in_place {
            std::fs::write(Settings::path_in(dir), full().to_json()).unwrap();
        } else {
            std::fs::write(dir.join("new"), full().to_json()).unwrap();
            std::fs::rename(dir.join("new"), Settings::path_in(dir)).unwrap();
        }
        s.poll();
        assert!(s.said().is_empty(), "in place {in_place}");
        assert_eq!(std::fs::read(aside(dir, 1)).ok(), (!in_place).then_some(bytes));
        assert_eq!(s.shared.borrow().settings, full());
        assert_eq!(Settings::load(dir), full());
    }
}

/// What the next start says, and the files it leaves.
fn next_start(dir: &Path) -> Option<(&'static str, PathBuf)> {
    let settings = Settings::load(dir);
    let mut shared = Shared::new(Mailbox::empty(), Keymap::defaults(Platform::Mac, Preset::Fini));
    shared.unread_settings = Unread::after_read(dir, &settings);
    shared.settings = settings;
    unread::notice(&shared)
}

/// The same while Fini is closed: the next start has nothing to say.
#[test]
fn set_04_a_file_repaired_while_fini_was_closed_is_not_said() {
    for in_place in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let bytes = damaged(dir);
        assert_eq!(next_start(dir), Some((PART, aside(dir, 1))), "set-up");
        if in_place {
            std::fs::write(Settings::path_in(dir), full().to_json()).unwrap();
        } else {
            std::fs::write(dir.join("new"), full().to_json()).unwrap();
            std::fs::rename(dir.join("new"), Settings::path_in(dir)).unwrap();
        }
        for _ in 0..2 {
            assert_eq!(next_start(dir), None, "in place {in_place}");
            assert_eq!(std::fs::read(aside(dir, 1)).ok().as_ref(), (!in_place).then_some(&bytes));
            assert_eq!(Settings::load(dir), full());
        }
    }
}

/// Another link to the file is the person's own: it is neither shown nor removed.
#[test]
fn set_04_a_link_that_is_not_finis_is_left_alone() {
    for name in ["a-link.json", "settings.unreadable-old.json"] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let link = dir.join(name);
        full().save(dir).unwrap();
        std::fs::hard_link(Settings::path_in(dir), &link).unwrap();
        assert_eq!(next_start(dir), None, "{name}: whole");
        assert!(link.exists());
        // `damaged` saves first, which writes a new file.
        std::fs::remove_file(&link).unwrap();
        let bytes = damaged(dir);
        std::fs::hard_link(Settings::path_in(dir), &link).unwrap();
        assert_eq!(next_start(dir), Some((PART, aside(dir, 1))), "{name}: damaged");
        // Repaired in place: only Fini's own second name goes.
        std::fs::write(Settings::path_in(dir), full().to_json()).unwrap();
        assert_eq!(next_start(dir), None);
        assert!(!aside(dir, 1).exists() && std::fs::read(&link).unwrap() != bytes, "{name}");
    }
}

/// Nothing is said of a file that is whole, empty or not there, nor that a file was set
/// aside when it could not be.
#[test]
fn set_04_nothing_is_said_without_a_reason() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let aside_now = |dir: &Path| next_start(dir).is_some();
    assert!(!aside_now(dir), "no file");
    std::fs::write(Settings::path_in(dir), b"").unwrap();
    assert!(!aside_now(dir), "empty");
    full().save(dir).unwrap();
    assert!(!aside_now(dir), "whole");
    damaged(dir);
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    assert!(!aside_now(dir), "no second name");
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(aside_now(dir), "set-up: with one");
}
