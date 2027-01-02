//! Files that were set aside because Fini could not read them, when an account is removed
//! (REQ-SEC-29).

use fini_app::compose::copies::{forget, Unassigned};
use fini_app::settings::model::{AccountSettings, Leaving, SetAside};
use fini_app::settings::Settings;
use fini_core::ids::AccountId;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const X: &str = "google-x";
const Y: &str = "google-y";

/// A draft as the file has it. The text speaks of the other account and looks like a field.
fn draft(account: &str, body: &str) -> String {
    let body = serde_json::to_string(&format!("{body} \"account\":\"google-other\" {{\"composer\":")).unwrap();
    format!(r#"{{"composer":{{"id":1,"kind":"New","account":"{account}","from":"","body":{body}}},"based_on":null,"tried":[],"ask":false,"saved":false}}"#)
}

fn message(account: &str, body: &str) -> String {
    format!(r#"{{"key":"k-{body}","account":"{account}","draft":null,"rfc822":"{body}"}}"#)
}

fn drafts(entries: &[String], losers: &str) -> String {
    format!(r#"{{"version":1,"drafts":[{}],"losers":[{losers}]}}"#, entries.join(","))
}

fn outbox(lines: &[String]) -> String {
    format!("{{\"version\":2,\"messages\":{}}}\n{}\n", lines.len() + 1, lines.join("\n"))
}

struct Mac(tempfile::TempDir);

impl Mac {
    fn with(files: &[(&str, &[u8])]) -> Mac {
        let m = Mac(tempfile::tempdir().unwrap());
        files.iter().for_each(|(n, b)| std::fs::write(m.path(n), b).unwrap());
        m
    }
    fn dir(&self) -> &Path {
        self.0.path()
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    /// The file's text; `None`: it is gone.
    fn text(&self, name: &str) -> Option<String> {
        std::fs::read(self.path(name)).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
    }
    fn stamp(&self, name: &str) -> SetAside {
        let at = self.path(name).metadata().unwrap().modified().unwrap();
        SetAside { name: name.into(), modified: at.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos() as u64 }
    }
    fn forget(&self, account: &str, unassigned: &[&str]) -> bool {
        forget(self.dir(), &AccountId::new(account), &unassigned.iter().map(|n| self.stamp(n)).collect::<Vec<_>>())
    }
    /// The files the question asks about, and those that go without one.
    fn asks(&self, accounts: &[&str]) -> (Vec<String>, Vec<String>) {
        let s = Settings { accounts: accounts.iter().map(|a| AccountSettings { id: a.to_string(), ..Default::default() }).collect(), ..Default::default() };
        let u = Unassigned::of(self.dir(), &s, X);
        (u.asked.iter().map(|a| a.file.name.clone()).collect(), u.to_delete().into_iter().map(|f| f.name).collect())
    }
}

const D: &str = "drafts.unreadable-1.json";
const O: &str = "outbox-2.unreadable-1.json";

#[test]
fn sec_29_a_removal_takes_its_drafts_and_messages_out_of_the_files_set_aside() {
    let loser = |a: &str| format!(r#"{{"account":"{a}","draft":"r1","why":"Chosen"}}"#);
    let old = format!("[{},{}]", message(X, "old-x"), message(Y, "old-y"));
    let m = Mac::with(&[
        (D, drafts(&[draft(X, "one"), draft(Y, "two"), draft(X, "three")], &[loser(Y), loser(X)].join(",")).as_bytes()),
        (O, outbox(&[message(Y, "a"), message(X, "b")]).as_bytes()),
        ("outbox.unreadable-1.json", old.as_bytes()),
    ]);
    assert_eq!(m.asks(&[X, Y]), (vec![], vec![]), "every piece has its account");
    assert!(m.forget(X, &[]));
    assert_eq!(m.text(D).unwrap(), drafts(&[draft(Y, "two")], &loser(Y)), "the rest is byte for byte what it was");
    assert_eq!(m.text(O).unwrap(), format!("{{\"version\":2,\"messages\":3}}\n{}\n", message(Y, "a")));
    assert_eq!(m.text("outbox.unreadable-1.json").unwrap(), format!("[{}]", message(Y, "old-y")));
    assert!(m.forget(X, &[]), "once more, as after a quit in between");
    assert_eq!(m.text(D).unwrap(), drafts(&[draft(Y, "two")], &loser(Y)));
    // With the other account gone too, nothing is left of them.
    assert!(m.forget(Y, &[]));
    assert!([D, O, "outbox.unreadable-1.json"].iter().all(|f| m.text(f).is_none()));
}

/// One that was cut off, or damaged in its text, still names its account.
#[test]
fn sec_29_a_damaged_piece_belongs_to_the_account_it_names() {
    let cut = |a: &str| draft(a, "a long text that ends here")[..110].to_string();
    for (last, asks) in [(cut(X), false), (cut(Y), false), (draft(X, "no")[..30].to_string(), true)] {
        let file = format!(r#"{{"version":1,"drafts":[{},{last}"#, draft(Y, "whole"));
        let m = Mac::with(&[(D, file.as_bytes())]);
        assert_eq!(m.asks(&[X, Y]).0.len(), asks as usize, "{last}");
        assert!(m.forget(X, &[]));
        let left = m.text(D).unwrap();
        assert!(left.contains(&draft(Y, "whole")));
        assert_eq!(left.contains(&last), last != cut(X), "{last}");
    }
    // Damaged in the middle: the next one begins anew.
    let broken = message(X, "b").replace("rfc822\":\"", "rfc822\":");
    let m = Mac::with(&[(O, outbox(&[message(Y, "a"), broken, message(Y, "c")]).as_bytes())]);
    assert!(m.forget(X, &[]));
    assert!(m.text(O).is_some_and(|t| t.contains(&message(Y, "a")) && t.contains(&message(Y, "c")) && !t.contains(X)));
}

/// Zeros over the border of two entries: the rest of the second one counts for nobody, and
/// never goes with the first. A file that was cut off is another thing, with zeros after it too.
#[test]
fn sec_29_zeros_between_two_entries_make_them_nobodys() {
    // The second one's account is under the zeros too.
    let zeros = |a: String, b: String| format!("{}{}{}", &a[..a.len() - 12], "\0".repeat(40), b.split_once(Y).unwrap().1);
    let x_then_y = |one: fn(&str, &str) -> String| zeros(one(X, "mine"), one(Y, "another's words"));
    for (name, whole, hole) in [
        (D, drafts(&[draft(Y, "first"), x_then_y(draft), draft(X, "last")], ""), x_then_y(draft)),
        (O, outbox(&[message(Y, "first"), x_then_y(message), message(X, "last")]), x_then_y(message)),
    ] {
        let m = Mac::with(&[(name, whole.as_bytes())]);
        assert_eq!(m.asks(&[X, Y]).0, [name]);
        assert!(m.forget(X, &[]));
        let left = m.text(name).unwrap();
        assert!(left.contains(&hole) && !left.contains("last") && left.contains("first"), "{left:?}");
    }
    let all = drafts(&[draft(Y, "first"), draft(X, "a text that was cut off")], "");
    let cut = format!("{}{}", &all[..all.find("text that").unwrap()], "\0".repeat(400));
    assert!(cut.contains(X));
    let m = Mac::with(&[(D, cut.as_bytes())]);
    assert_eq!(m.asks(&[X, Y]).0, Vec::<String>::new(), "it still names its account");
    assert!(m.forget(X, &[]));
    assert!(m.text(D).is_some_and(|t| t.contains("first") && !t.contains(X)));
}

/// What stays is still a list: no comma is lost between two that stay, and none is left over.
#[test]
fn sec_29_the_commas_between_the_rest_stay() {
    let broken = draft(X, "b").replace("\"from\":\"\"", "\"from\":");
    for (entries, rest) in [
        (vec![draft(Y, "a"), broken.clone(), draft(Y, "c")], vec![draft(Y, "a"), draft(Y, "c")]),
        (vec![draft(Y, "a"), draft(X, "b"), draft(Y, "c")], vec![draft(Y, "a"), draft(Y, "c")]),
        (vec![draft(Y, "a"), draft(X, "b")], vec![draft(Y, "a")]),
    ] {
        let m = Mac::with(&[(D, drafts(&entries, "").as_bytes())]);
        assert!(m.forget(X, &[]));
        assert_eq!(m.text(D).unwrap(), drafts(&rest, ""));
    }
}

/// The choice is for the file the person was asked about, not for a later one of that name.
#[test]
fn sec_29_a_later_file_of_the_same_name_is_not_meant() {
    let text = outbox(&["lost".into(), message(Y, "b")]);
    let m = Mac::with(&[(O, text.as_bytes())]);
    let chosen = m.stamp(O);
    std::fs::remove_file(m.path(O)).unwrap();
    std::fs::write(m.path(O), &text).unwrap();
    std::fs::File::options().write(true).open(m.path(O)).unwrap().set_modified(SystemTime::now() + Duration::from_secs(9)).unwrap();
    assert!(forget(m.dir(), &AccountId::new(X), &[chosen]));
    assert_eq!(m.text(O).unwrap(), text);
    assert!(m.forget(X, &[O]));
    assert!(!m.text(O).unwrap().contains("lost"));
}

/// A piece without an account, or with two, is nobody's: it stays, or goes when the
/// person says so. What is another account's stays either way.
#[test]
fn sec_29_what_nobody_can_assign_goes_only_when_the_person_says_so() {
    let nobody = message(X, "n").replace("\"account\"", "\"acc\u{1}unt\"");
    let two = format!("{}{}", &message(X, "p")[..40], &message(Y, "q")[8..]);
    for lost in [nobody, two] {
        let file = outbox(&[message(X, "a"), lost.clone(), message(Y, "c")]);
        let m = Mac::with(&[(O, file.as_bytes())]);
        assert_eq!(m.asks(&[X, Y]), (vec![O.to_string()], vec![]), "{lost}");
        assert!(m.forget(X, &[]));
        assert!(m.text(O).is_some_and(|t| t.contains(&lost) && t.contains(&message(Y, "c")) && !t.contains(&message(X, "a"))), "{lost}");
        assert!(m.forget(X, &[O]));
        assert!(m.text(O).is_some_and(|t| !t.contains(&lost) && t.contains(&message(Y, "c"))), "{lost}");
    }
}

/// The only account: a file that names no other is its own, with no question.
#[test]
fn sec_29_a_file_of_the_only_account_goes_whole() {
    let m = Mac::with(&[(D, b"not a list at all"), (O, format!("{}\n\u{1}{}", message(Y, "a"), "lost").as_bytes())]);
    assert_eq!(m.asks(&[X]), (vec![O.to_string()], vec![D.to_string()]), "the Outbox's names an account that is not in Settings");
    assert!(m.forget(X, &[D]));
    assert_eq!(m.text(D), None);
    assert!(m.text(O).unwrap().contains("lost"));
}

/// Not the only one for sure: then it asks. Another may be missing because Settings was
/// damaged, or is on its way out.
#[test]
fn sec_29_an_account_that_may_not_be_the_only_one_is_asked() {
    let m = Mac::with(&[(D, b"not a list at all")]);
    let s = Settings { accounts: vec![AccountSettings { id: X.into(), ..Default::default() }], ..Default::default() };
    let asks = |s: &Settings| Unassigned::of(m.dir(), s, X).asked.len();
    assert_eq!(asks(&s), 0, "the only one");
    assert_eq!(asks(&Settings { unopened: true, ..s.clone() }), 1, "Settings can't be opened");
    let leaving = |id: &str| Settings { removing: vec![Leaving { id: id.into(), ..Default::default() }], ..s.clone() };
    assert_eq!((asks(&leaving(Y)), asks(&leaving(X))), (1, 0), "another one is being removed");
    std::fs::write(m.path("settings.unreadable-2.json"), "{").unwrap();
    assert_eq!(asks(&s), 1, "a part of Settings was lost");
}

/// The question names the day of the file, also after another account was taken out.
#[test]
fn sec_29_the_question_says_from_when_the_file_is() {
    let m = Mac::with(&[(O, outbox(&[message(Y, "a"), "lost".into()]).as_bytes())]);
    let at = SystemTime::now() - Duration::from_secs(40 * 86_400);
    std::fs::File::options().write(true).open(m.path(O)).unwrap().set_modified(at).unwrap();
    let day = jiff::Timestamp::try_from(at).unwrap().to_zoned(jiff::tz::TimeZone::system()).strftime("%-d %B").to_string();
    let line = format!("Fini also has a file it couldn't read, from {day}. It may hold drafts or unsent messages of this account or of another one.");
    let asked = || Unassigned::of(m.dir(), &Settings { accounts: vec![AccountSettings { id: Y.into(), ..Default::default() }], ..Default::default() }, X).asked;
    assert_eq!(asked()[0].line, line);
    assert!(!asked()[0].delete, "Keep it is the default");
    assert!(m.forget(Y, &[]));
    assert_eq!(asked()[0].line, line);
}

/// A number may be missing in between, and only Fini's own names count.
#[test]
fn sec_29_every_numbered_file_is_looked_at_and_no_other() {
    let text = outbox(&[message(X, "a"), message(Y, "b")]);
    let m = Mac::with(&[("outbox-2.unreadable-2.json", text.as_bytes()), ("outbox-2.unreadable-old.json", text.as_bytes()), ("outbox-2.unreadable-2.json.bak", text.as_bytes())]);
    assert!(m.forget(X, &[]));
    assert!(!m.text("outbox-2.unreadable-2.json").unwrap().contains(X));
    assert_eq!(m.text("outbox-2.unreadable-old.json").unwrap(), text);
    assert_eq!(m.text("outbox-2.unreadable-2.json.bak").unwrap(), text);
}

/// A folder that takes no file: the removal is not finished, and nothing is lost.
#[test]
fn sec_29_a_file_that_cannot_be_written_is_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    let text = outbox(&[message(X, "a"), message(Y, "b")]);
    let m = Mac::with(&[(O, text.as_bytes())]);
    let mode = |n| std::fs::set_permissions(m.dir(), std::fs::Permissions::from_mode(n)).unwrap();
    mode(0o500);
    let done = m.forget(X, &[]);
    mode(0o700);
    assert!(!done);
    assert_eq!(m.text(O).unwrap(), text);
    assert!(m.forget(X, &[]));
    assert!(!m.text(O).unwrap().contains(X));
}

/// Its entry, signatures and calendars leave a damaged `settings.json` too. What can't be
/// read there stays.
#[test]
fn sec_29_the_account_leaves_the_settings_that_were_set_aside() {
    let mut s = Settings::default();
    for (id, address) in [(X, "x@example.com"), (Y, "y@example.com")] {
        s.accounts.push(AccountSettings { id: id.into(), address: address.into(), ..Default::default() });
        s.compose.signatures.push(fini_app::settings::model::SignatureRow { account: id.into(), address: address.into(), html: format!("sig of {id}"), ..Default::default() });
    }
    let whole = s.to_json();
    let damaged = whole.replacen("{\n", "{\n  \"odd\": \u{1},\n", 1);
    let m = Mac::with(&[("settings.unreadable-1.json", damaged.as_bytes())]);
    assert_eq!(m.asks(&[X, Y]).0, Vec::<String>::new(), "the question is about drafts and messages");
    assert!(m.forget(X, &[]));
    let left = m.text("settings.unreadable-1.json").unwrap();
    assert!(!left.contains(X) && !left.contains("x@example.com"), "{left}");
    s.accounts.remove(0);
    s.compose.signatures.remove(0);
    assert_eq!(left, s.to_json().replacen("{\n", "{\n  \"odd\": \u{1},\n", 1));
}

/// The line about the file has the way to it, and *Delete*, which asks first.
#[gpui::test]
fn cmp_56_the_notice_of_a_file_set_aside_can_delete_it(cx: &mut gpui::TestAppContext) {
    use fini_app::compose::{engine, use_file_store};
    use fini_app::views::main::model::{Dialog, Shared, WindowModel};
    let _ = cx;
    let m = Mac::with(&[("outbox-2.json", outbox(&[message(X, "a")]).as_bytes()), ("outbox-2.unreadable-1.json", b"older")]);
    let keymap = fini_app::keymap::Keymap::defaults(fini_app::keymap::Platform::Mac, fini_app::keymap::Preset::Fini);
    let shared = std::rc::Rc::new(std::cell::RefCell::new(Shared::new(fini_app::state::mailbox::Mailbox::empty(), keymap)));
    use_file_store(&shared, m.path("outbox-2.json"));
    let line = shared.borrow().mailbox.notices.last().cloned().expect("a line");
    let n = fini_app::compose::copies::of_line(&shared.borrow(), &line).expect("its file");
    assert_eq!((n.file.clone(), n.may_delete()), (m.path("outbox-2.unreadable-2.json"), true));
    let mut w = WindowModel::new(shared.clone(), fini_app::state::layout::WindowKind::Viewer);
    w.dialog = Some(Dialog::DeleteFile { file: n.file.clone(), line: line.clone() });
    let d = w.dialog.clone().unwrap();
    assert_eq!((d.title().as_str(), d.text()), ("Delete this file?", Some("It may hold drafts or messages that are nowhere else. Fini can't bring them back.")));
    w.dialog_cancel();
    assert!(n.file.exists());
    // The disk refuses: Fini says so, and the line and the file stay.
    use std::os::unix::fs::PermissionsExt;
    let mode = |n| std::fs::set_permissions(m.dir(), std::fs::Permissions::from_mode(n)).unwrap();
    mode(0o500);
    w.dialog = Some(d.clone());
    w.dialog_confirm();
    mode(0o700);
    assert!(n.file.exists());
    assert_eq!(shared.borrow().mailbox.notices, [line.clone(), fini_app::compose::copies::NOT_DELETED.to_string()]);
    w.click_banner(fini_app::compose::copies::NOT_DELETED);
    assert_eq!(shared.borrow().mailbox.notices, [line.clone()], "its buttons are there again");
    w.dialog = Some(d);
    assert!(w.dialog_confirm());
    assert!(!n.file.exists() && m.path("outbox-2.unreadable-1.json").exists(), "that one, and no other");
    assert!(!shared.borrow().mailbox.notices.contains(&line), "read");
    assert!(engine(&shared).borrow().sends.is_empty());
}

/// The Outbox's two files have one line: its buttons go from one to the other. *Delete*
/// is there by itself once the copy is a file of its own.
#[test]
fn cmp_56_one_line_about_two_files_deletes_one_after_the_other() {
    use fini_app::compose::copies::{before, noticed, of_line};
    use fini_app::views::main::model::{Dialog, Shared, WindowModel};
    let m = Mac::with(&[("outbox-2.json", b"damaged"), ("outbox.json", b"damaged too")]);
    let keymap = fini_app::keymap::Keymap::defaults(fini_app::keymap::Platform::Mac, fini_app::keymap::Preset::Fini);
    let shared = std::rc::Rc::new(std::cell::RefCell::new(Shared::new(fini_app::state::mailbox::Mailbox::empty(), keymap)));
    let was = before(m.dir());
    let (new, old) = (m.path(O), m.path("outbox.unreadable-1.json"));
    std::fs::hard_link(m.path("outbox-2.json"), &new).unwrap();
    std::fs::hard_link(m.path("outbox.json"), &old).unwrap();
    noticed(&shared, m.dir(), &was, "Both.");
    shared.borrow_mut().mailbox.notices.push("Both.".into());
    let at = || of_line(&shared.borrow(), "Both.");
    assert_eq!(at().map(|n| (n.may_delete(), n.file)), Some((false, new.clone())), "the same file as the damaged one");
    // The next save writes a new file in the place of the damaged one.
    std::fs::write(m.path("tmp"), b"whole").unwrap();
    std::fs::rename(m.path("tmp"), m.path("outbox-2.json")).unwrap();
    std::fs::remove_file(m.path("outbox.json")).unwrap();
    let mut w = WindowModel::new(shared.clone(), fini_app::state::layout::WindowKind::Viewer);
    for (file, lines) in [(new, 1), (old, 0)] {
        let n = at().unwrap();
        assert!(n.may_delete() && n.file == file);
        w.dialog = Some(Dialog::DeleteFile { file: n.file, line: "Both.".into() });
        assert!(w.dialog_confirm());
        assert!(!file.exists());
        assert_eq!(shared.borrow().mailbox.notices.len(), lines);
    }
    assert!(at().is_none());
}
