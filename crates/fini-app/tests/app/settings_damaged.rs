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
