//! The Outbox file on this Mac (REQ-CMP-31): one that can't be read, and the
//! change from `outbox.json` to `outbox-2.json` (D221). Made-up mail and local
//! mocks only.

use super::compose::{env, file_in_sent, mailbox, Env};
use fini_app::compose::store::{JsonFileStore, SendState, SendStore, Snapshot, StoredSend};
use fini_app::compose::{self, engine::Backend, EngineRef};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::layout::WindowKind;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::question;
use fini_core::ids::AccountId;
use fini_send::mock::StaticTokens;
use fini_send::GmailSendProvider;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const NOW: i64 = super::compose::T0;
const FILE: &str = "outbox-2.json";
const OLD: &str = "outbox.json";
const SOME: &str = "Fini could not read every message in its Outbox. The file was set aside, not deleted. The messages it could read are still in the Outbox. Any others will not be sent: check Sent in Gmail before you write them again.";
const NONE: &str = "Fini could not read its Outbox. The file was set aside, not deleted. Messages in it will not be sent: check Sent in Gmail before you write them again.";
const LEFT: &str = "Fini could not read its Outbox or set the file aside. Messages in it will not be sent now. Fini will try again the next time it opens. Until then, a message you send is not kept if Fini closes before it has gone.";

/// A message that is due.
fn message(words: &str) -> StoredSend {
    StoredSend {
        key: format!("k-{words}"),
        account: "me".into(),
        draft: None,
        thread: None,
        rfc822: format!("From: pat@example.com\r\nTo: kate@client.example\r\nMessage-ID: <{words}@example.com>\r\nSubject: {words}\r\n\r\nä {words}\r\n").into_bytes().into(),
        release_at_ms: NOW,
        state: SendState::Queued { error: "x".into() },
        done_thread: None,
        snapshot: Snapshot { from: "pat@example.com".into(), to: "kate@client.example".into(), subject: words.into(), ..Default::default() },
        attempts: 1,
        next_try_ms: NOW,
        draft_gone: false,
        send_anyway: false,
        seen: Default::default(),
        unsure_since_ms: None,
        was: None,
    }
}

/// An entry as `outbox.json` has it: the message as a list of numbers.
fn old_entry(s: &StoredSend) -> Value {
    let mut v = serde_json::to_value(s).unwrap();
    v["rfc822"] = json!(*s.rfc822);
    v
}

fn old_file(sends: &[StoredSend]) -> Vec<u8> {
    serde_json::to_vec(&sends.iter().map(old_entry).collect::<Vec<_>>()).unwrap()
}

/// The new file, as Fini writes it. `took`: the old file it names.
fn new_file(sends: &[StoredSend], took: Option<&[u8]>) -> Vec<u8> {
    let mut head = json!({"version": 2, "messages": sends.len()});
    if let Some(old) = took {
        head["took"] = json!(hash(old));
    }
    let mut lines = vec![head.to_string()];
    lines.extend(sends.iter().map(|s| serde_json::to_string(s).unwrap()));
    (lines.join("\n") + "\n").into_bytes()
}

fn hash(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect()
}

/// What a file says, also when it is marked as out of date. It keeps its mark.
pub(crate) fn bytes(p: &Path) -> Vec<u8> {
    let had = mode_of(p);
    mode(p, 0o600);
    let b = std::fs::read(p).unwrap();
    mode(p, had);
    b
}

fn mode_of(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

/// The old file the new one names now, if it does.
fn took(dir: &Path) -> Option<String> {
    let text = String::from_utf8(bytes(&dir.join(FILE))).unwrap();
    let head: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    head.get("took").map(|t| t.as_str().unwrap().to_string())
}

struct Start {
    shared: SharedRef,
    eng: EngineRef,
}

/// Fini starts on the files in `dir`, looks at its Outbox and sends what is due.
fn start(env: &Env, dir: &Path, now: i64) -> Start {
    start_with(env, JsonFileStore::new(dir.join(FILE)), now)
}

/// A folder whose changes are not sure to last, from the call `works` on.
fn unsure_folder(dir: &Path, works: usize) -> JsonFileStore {
    let mut store = JsonFileStore::new(dir.join(FILE));
    let calls = AtomicUsize::new(0);
    store.sync_folder = Arc::new(move |_| {
        if calls.fetch_add(1, SeqCst) + 1 > works { Err(std::io::Error::other("no sync")) } else { Ok(()) }
    });
    store
}

fn start_with(env: &Env, store: JsonFileStore, now: i64) -> Start {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mailbox(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let eng = compose::engine(&shared);
    eng.borrow_mut().set_clock(now);
    compose::use_store(&shared, store);
    for (id, a) in [("me", &env.me), ("dev", &env.dev)] {
        let send = Arc::new(GmailSendProvider::with_base_url(a.send.url.clone(), Arc::new(StaticTokens("ya29.test"))));
        eng.borrow_mut().register(AccountId::new(id), Backend { drafts: a.provider.clone(), send });
    }
    let s = Start { shared, eng };
    s.go(env);
    s
}

impl Start {
    fn go(&self, env: &Env) {
        for _ in 0..3 {
            compose::tick_engine(&self.shared, &self.eng);
            env.rt.block_on(compose::pump(&self.eng));
        }
    }
    fn told(&self) -> Vec<String> {
        self.shared.borrow().mailbox.notices.clone()
    }
    fn subjects(&self) -> Vec<String> {
        self.eng.borrow().sends.iter().map(|s| s.snapshot.subject.clone()).collect()
    }
    fn states(&self) -> Vec<SendState> {
        self.eng.borrow().sends.iter().map(|s| s.state.clone()).collect()
    }
    fn statuses(&self) -> Vec<String> {
        self.eng.borrow().outbox().into_iter().map(|(_, s)| s).collect()
    }
    fn window(&self) -> WindowModel {
        WindowModel::new(self.shared.clone(), WindowKind::Viewer)
    }
    fn banners(&self) -> Vec<String> {
        self.window().banners().into_iter().map(|b| b.text).collect()
    }
    /// *Send now* on the first message, and the wait before the look in Sent.
    fn send_now(&self, env: &Env) {
        let key = self.eng.borrow().sends[0].key.clone();
        self.eng.borrow_mut().outbox_action(&key, "send_now");
        self.go(env);
        self.eng.borrow_mut().advance(60_001);
        self.go(env);
    }
    /// The person sends a new message.
    fn send(&self, words: &str) {
        let mut e = self.eng.borrow_mut();
        let id = e.new_message(&AccountId::new("me"));
        let c = e.get_mut(id).unwrap();
        (c.to, c.subject, c.body) = ("kate@client.example".into(), words.into(), words.into());
        e.hold(id, None).unwrap();
        crate::outbox_beside::disk(&mut e);
    }
}

/// The subjects of what reached the provider, sorted.
fn sent(env: &Env) -> Vec<String> {
    let mut v: Vec<String> = env.sent(&env.me).iter().map(|r| fini_mime::ParsedMessage::parse(r).subject.unwrap_or_default()).collect();
    v.sort();
    v
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    v.sort();
    v
}

/// The files set aside.
fn aside(dir: &Path) -> Vec<PathBuf> {
    names(dir).into_iter().filter(|n| n.contains("unreadable")).map(|n| dir.join(n)).collect()
}

fn mode(p: &Path, m: u32) {
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
}

/// Bytes that make no sense: set aside as they are, the person is told, and
/// what Fini writes later leaves them alone.
#[test]
fn cmp_31_a_damaged_outbox_is_set_aside() {
    for bytes in [&b"{ not json"[..], b"", b"{\"a\":1}", b"\0\0\0\0"] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        std::fs::write(dir.path().join(OLD), bytes).unwrap();
        let s = start(&env, dir.path(), NOW);
        assert_eq!(aside(dir.path()).len(), 1, "set aside");
        assert_eq!(s.told(), [NONE]);
        s.send("later");
        s.go(&env);
        let again = start(&env, dir.path(), NOW + 1_000);
        assert_eq!(again.subjects(), ["later"], "Fini works on, in a file of its own");
        assert_eq!(again.told(), Vec::<String>::new(), "said once");
        assert_eq!(std::fs::read(&aside(dir.path())[0]).unwrap(), bytes, "as it was");
        assert_eq!(aside(dir.path()).len(), 1);
    }
}

/// One entry that can't be read costs only itself.
#[test]
fn cmp_31_one_unreadable_message_does_not_cost_the_others() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let mut all: Vec<Value> = ["one", "two", "three"].iter().map(|w| old_entry(&message(w))).collect();
    all[1]["account"] = json!(7);
    let bytes = serde_json::to_vec(&all).unwrap();
    std::fs::write(dir.path().join(OLD), &bytes).unwrap();
    let s = start(&env, dir.path(), NOW);
    assert_eq!(sent(&env), ["one", "three"]);
    assert_eq!(s.told(), [SOME]);
    assert_eq!(std::fs::read(&aside(dir.path())[0]).unwrap(), bytes);
}

/// Cut off in the middle of a message: those before it are whole.
#[test]
fn cmp_31_a_cut_off_outbox_keeps_the_messages_before_the_cut() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let bytes = old_file(&["one", "two", "three"].map(message));
    let cut = &bytes[..bytes.len() - 40];
    std::fs::write(dir.path().join(OLD), cut).unwrap();
    let s = start(&env, dir.path(), NOW);
    assert_eq!(sent(&env), ["one", "two"]);
    assert_eq!(s.told(), [SOME]);
    assert_eq!(std::fs::read(&aside(dir.path())[0]).unwrap(), cut);
}

/// A file that can't be opened may be whole: it stays where it is, and the
/// next start sends its messages, each once.
#[test]
fn cmp_31_an_outbox_that_cannot_be_opened_is_left_for_the_next_start() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let file = dir.path().join(OLD);
    let bytes = old_file(&["one", "two"].map(message));
    std::fs::write(&file, &bytes).unwrap();
    mode(&file, 0);
    let s = start(&env, dir.path(), NOW);
    s.send("later");
    s.go(&env);
    assert_eq!(s.told().first().map(String::as_str), Some(LEFT));
    assert_eq!(sent(&env), Vec::<String>::new());
    assert_eq!(names(dir.path()), [OLD], "nothing is set aside or written");
    mode(&file, 0o600);
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    let s = start(&env, dir.path(), NOW + 1_000);
    assert_eq!((s.told(), sent(&env)), (vec![], vec!["one".to_string(), "two".into()]));
    start(&env, dir.path(), NOW + 100_000);
    assert_eq!(sent(&env).len(), 2);
}

const ASKS: &str = "May already have been sent. Send now, Edit or Discard";
const NOT_SAVED: &str = "Could not save the Outbox.";

/// A file that 0.1.45 wrote, with a message in its hold, one queued and one
/// overdue: each goes out as it was written there.
#[test]
fn cmp_31_the_outbox_of_0_1_45_is_taken_over_and_sent_byte_for_byte() {
    let old = include_bytes!("../fixtures/outbox-0.1.45.json");
    let list: Vec<Value> = serde_json::from_slice(old).unwrap();
    let mut want: Vec<Vec<u8>> = list.iter().map(|v| serde_json::from_value(v["rfc822"].clone()).unwrap()).collect();
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    std::fs::write(dir.path().join(OLD), old).unwrap();
    let held = list.iter().find(|v| v["state"] == "Held").unwrap()["release_at_ms"].as_i64().unwrap();
    let s = start(&env, dir.path(), held - 1);
    assert!(s.told().is_empty());
    assert_eq!(names(dir.path()), [FILE], "the old file is gone");
    assert_eq!(took(dir.path()), None);
    assert_eq!(std::fs::metadata(dir.path().join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
    let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
    let lines: Vec<Value> = text.lines().skip(1).map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 2, "the queued one has gone");
    assert!(lines.iter().all(|l| l["rfc822"].is_string()), "no lists of numbers");
    assert_eq!(s.states(), [SendState::Overdue, SendState::Held]);
    s.eng.borrow_mut().advance(1);
    s.go(&env);
    assert_eq!(env.sent(&env.me).len(), 2);
    let key = s.eng.borrow().sends[0].key.clone();
    s.eng.borrow_mut().outbox_action(&key, "send_now");
    s.go(&env);
    let mut got = env.sent(&env.me);
    (got.sort(), want.sort());
    assert!(got == want, "byte for byte");
    assert!(s.subjects().is_empty());
}

/// No file: nothing to say, and nothing is written.
#[test]
fn cmp_31_no_outbox_is_an_empty_one() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let s = start(&env, dir.path(), NOW);
    assert!(s.told().is_empty() && s.banners().is_empty() && names(dir.path()).is_empty());
}

/// Cut off before the new file had its name: it starts again from the old one.
#[test]
fn cmp_31_cut_off_before_the_new_file_is_there() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let old = old_file(&["one", "two"].map(message));
    std::fs::write(dir.path().join(OLD), &old).unwrap();
    let half = new_file(&["one", "two"].map(message), Some(&old));
    std::fs::write(dir.path().join("outbox-2.tmp"), &half[..half.len() / 2]).unwrap();
    std::fs::write(dir.path().join("outbox.tmp"), "half of an older one").unwrap();
    let s = start(&env, dir.path(), NOW);
    assert_eq!((sent(&env), s.told()), (vec!["one".to_string(), "two".into()], vec![]));
    assert_eq!(names(dir.path()), [FILE]);
}

/// Cut off before the old file was deleted, and one message has gone since:
/// the old file is not read again.
#[test]
fn cmp_31_cut_off_before_the_old_file_is_deleted() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let old = old_file(&["one", "two"].map(message));
    std::fs::write(dir.path().join(OLD), &old).unwrap();
    std::fs::write(dir.path().join(FILE), new_file(&[message("two")], Some(&old))).unwrap();
    let s = start(&env, dir.path(), NOW);
    assert_eq!((sent(&env), s.told()), (vec!["two".to_string()], vec![]));
    assert_eq!(names(dir.path()), [FILE]);
    assert_eq!(took(dir.path()), None);
}

/// The new file is there, but not sure to last: the old one stays, and the new
/// one goes on naming it. No message goes twice, however often Fini starts.
#[test]
fn cmp_31_the_old_file_stays_until_the_new_one_is_sure_to_last() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let old = old_file(&["one", "two"].map(message));
    std::fs::write(dir.path().join(OLD), &old).unwrap();
    let mut s = start_with(&env, unsure_folder(dir.path(), 0), NOW);
    for _ in 0..2 {
        assert_eq!(sent(&env), ["one", "two"]);
        assert_eq!(names(dir.path()), [FILE, OLD]);
        assert_eq!(took(dir.path()), Some(hash(&old)), "in every save");
        assert!(s.told().is_empty() && !s.eng.borrow().save_failed, "the messages are saved");
        s = start_with(&env, unsure_folder(dir.path(), 0), NOW + 1_000);
    }
    // The next save tries again, in the same run too.
    start(&env, dir.path(), NOW + 2_000);
    assert_eq!((sent(&env).len(), names(dir.path())), (2, vec![FILE.to_string()]));
    assert_eq!(took(dir.path()), None);
}

/// The old file is deleted, but that is not sure to last: a power cut may
/// bring it back, so the new one goes on naming it.
#[test]
fn cmp_31_an_old_file_that_comes_back_is_not_read_again() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let old = old_file(&["one", "two"].map(message));
    std::fs::write(dir.path().join(OLD), &old).unwrap();
    start_with(&env, unsure_folder(dir.path(), 1), NOW);
    assert_eq!((sent(&env).len(), names(dir.path())), (2, vec![FILE.to_string()]));
    assert_eq!(took(dir.path()), Some(hash(&old)));
    std::fs::write(dir.path().join(OLD), &old).unwrap();
    let s = start(&env, dir.path(), NOW + 1_000);
    assert_eq!((sent(&env).len(), s.subjects().len()), (2, 0));
    assert_eq!(names(dir.path()), [FILE]);
}

/// An older Fini ran before the change was finished: each file may list what
/// was sent from the other. Nothing goes by itself, also at later starts.
#[test]
fn cmp_31_fini_asks_when_an_older_one_ran_in_between() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let before = old_file(&["one", "two"].map(message));
    std::fs::write(dir.path().join(FILE), new_file(&["one", "two"].map(message), Some(&before))).unwrap();
    // It sent "one", and got a new message.
    std::fs::write(dir.path().join(OLD), old_file(&["two", "three"].map(message))).unwrap();
    for at in [NOW, NOW + 1_000_000] {
        let s = start(&env, dir.path(), at);
        s.eng.borrow_mut().advance(1_000_000);
        s.go(&env);
        assert_eq!(sent(&env), Vec::<String>::new());
        assert_eq!(s.subjects(), ["one", "two", "three"], "each once");
        assert_eq!(s.statuses(), [ASKS; 3]);
        assert_eq!(s.eng.borrow().blocking_send().unwrap(), "“one” may already have been sent and is waiting in the Outbox, and 2 more messages");
        assert!(question::over(&s.window()).unwrap().name.starts_with("overdue-sheet "));
        assert_eq!(names(dir.path()), [FILE]);
    }
}

fn asked(env: &Env, dir: &Path, m: StoredSend) -> Start {
    std::fs::write(dir.join(FILE), new_file(&[m], Some(b"another file"))).unwrap();
    std::fs::write(dir.join(OLD), b"[]").unwrap();
    let s = start(env, dir, NOW);
    assert_eq!(s.statuses(), [ASKS]);
    s
}

/// *Send now* on such a message looks in Sent first.
#[test]
fn cmp_31_send_now_does_not_send_what_is_in_sent() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    std::fs::write(dir.path().join(OLD), old_file(&[message("one")])).unwrap();
    start(&env, dir.path(), NOW);
    file_in_sent(&env.me, |s| s);
    let s = asked(&env, dir.path(), message("one"));
    s.send_now(&env);
    assert_eq!((sent(&env), s.subjects()), (vec!["one".to_string()], vec![]), "not sent again, and out of the Outbox");
}

#[test]
fn cmp_31_send_now_sends_what_is_not_in_sent() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let s = asked(&env, dir.path(), message("one"));
    s.send_now(&env);
    assert_eq!((sent(&env), s.subjects()), (vec!["one".to_string()], vec![]));
}

/// The look fails, or the person is offline: nothing is sent, and the message
/// stays.
#[test]
fn cmp_31_send_now_sends_nothing_when_sent_cannot_be_read() {
    for offline in [true, false] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        let s = asked(&env, dir.path(), message("one"));
        if offline {
            s.shared.borrow_mut().mailbox.offline_by_choice = true;
        } else {
            env.me.gmail.script(Some("GET"), "/messages", 401, "{}", None, 2);
        }
        s.send_now(&env);
        assert_eq!((sent(&env), s.subjects()), (vec![], vec!["one".to_string()]), "offline: {offline}");
        assert!(s.eng.borrow().sends[0].unsure_since_ms.is_some());
    }
}

/// Its draft is gone from Gmail too: that is asked second, and only of a
/// message that is not in Sent.
#[test]
fn cmp_31_whether_it_was_sent_is_asked_before_its_draft() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let s = asked(&env, dir.path(), StoredSend { draft_gone: true, ..message("one") });
    assert!(question::over(&s.window()).unwrap().name.starts_with("overdue-sheet "));
    s.send_now(&env);
    assert!(sent(&env).is_empty());
    assert!(question::over(&s.window()).unwrap().name.starts_with("draft-gone-sheet "));
    s.send_now(&env);
    assert_eq!(sent(&env), ["one"]);
}

/// The change was finished, then an older Fini was used: its messages are
/// added. The same message counts once, another with the same key is kept.
#[test]
fn cmp_31_the_messages_of_an_older_fini_are_added() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let waits = |w: &str| StoredSend { next_try_ms: NOW + 50_000, ..message(w) };
    let other = StoredSend { key: message("one").key, ..waits("three") };
    std::fs::write(dir.path().join(FILE), new_file(&["one", "two"].map(waits), None)).unwrap();
    std::fs::write(dir.path().join(OLD), old_file(&[waits("two"), other])).unwrap();
    let s = start(&env, dir.path(), NOW);
    let keys: Vec<String> = s.eng.borrow().sends.iter().map(|s| s.key.clone()).collect();
    assert_eq!(keys, ["k-one", "k-two", "k-one-2"], "Send now, Edit and Discard go by the key");
    s.eng.borrow_mut().advance(50_000);
    s.go(&env);
    assert_eq!((sent(&env), s.told()), (vec!["one".to_string(), "three".into(), "two".into()], vec![]));
    assert_eq!(names(dir.path()), [FILE]);
}

/// The new file is damaged while the old one is there: Fini cannot tell what
/// has gone, so it asks about every message that it can read.
#[test]
fn cmp_31_a_damaged_new_file_beside_the_old_one_asks_about_every_message() {
    for line in [0, 1] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        let old = old_file(&["one", "two"].map(message));
        let new = String::from_utf8(new_file(&["one", "two", "three"].map(message), Some(&old))).unwrap();
        let new: Vec<&str> = new.lines().enumerate().map(|(i, l)| if i == line { "{\"vers" } else { l }).collect();
        let new = new.join("\n") + "\n";
        std::fs::write(dir.path().join(OLD), &old).unwrap();
        std::fs::write(dir.path().join(FILE), &new).unwrap();
        // The old one goes only once the new one is sure to last.
        let s = start_with(&env, unsure_folder(dir.path(), 1), NOW);
        assert_eq!(s.told(), [SOME]);
        assert!(dir.path().join(OLD).exists());
        let mut all = s.subjects();
        all.sort();
        assert_eq!(all, ["one", "three", "two"], "line {line}");
        let s = start(&env, dir.path(), NOW + 1_000);
        assert_eq!((sent(&env), s.statuses()), (vec![], vec![ASKS.to_string(); 3]));
        assert_eq!(std::fs::read(&aside(dir.path())[0]).unwrap(), new.as_bytes());
        assert_eq!(names(dir.path()), [FILE, "outbox-2.unreadable-1.json"]);
    }
}

/// Lines are missing, one is damaged, or it is of another version.
#[test]
fn cmp_31_a_damaged_new_file_is_set_aside() {
    let whole = String::from_utf8(new_file(&["one", "two", "three"].map(message), None)).unwrap();
    let lines: Vec<&str> = whole.lines().collect();
    let missing = lines[..3].join("\n") + "\n";
    let damaged = [lines[0], lines[1], "{\"key\":7}", lines[3]].join("\n") + "\n";
    let cut = whole[..whole.len() - 40].to_string();
    let later = whole.replace("\"version\":2", "\"version\":3");
    for (what, bytes, goes, says) in [
        ("missing", missing, vec!["one", "two"], SOME),
        ("damaged", damaged, vec!["one", "three"], SOME),
        ("cut", cut, vec!["one", "two"], SOME),
        ("later", later, vec![], NONE),
    ] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        std::fs::write(dir.path().join(FILE), &bytes).unwrap();
        let s = start(&env, dir.path(), NOW);
        assert_eq!(sent(&env), goes, "{what}");
        assert_eq!(s.told(), [says], "{what}");
        assert_eq!(names(dir.path()), [FILE, "outbox-2.unreadable-1.json"], "{what}");
        assert_eq!(std::fs::read(&aside(dir.path())[0]).unwrap(), bytes.as_bytes(), "{what}: as it was");
    }
}

/// Cut off after the damaged file got its second name: it gets no third one.
#[test]
fn cmp_31_a_file_is_set_aside_once() {
    for file in [OLD, FILE] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        let (first, second) = (dir.path().join(file).with_extension("unreadable-1.json"), dir.path().join(file).with_extension("unreadable-2.json"));
        std::fs::write(&first, "another one, from before").unwrap();
        std::fs::write(dir.path().join(file), "{ not json").unwrap();
        std::fs::hard_link(dir.path().join(file), &second).unwrap();
        let s = start(&env, dir.path(), NOW);
        assert_eq!(s.told(), [NONE]);
        assert_eq!(aside(dir.path()), [first, second]);
    }
}

/// It is set aside, but no new file can be written: the damaged one keeps its
/// first name too, so the next start finds what this one could read.
#[test]
fn cmp_31_a_damaged_file_keeps_its_name_until_there_is_a_new_one() {
    for file in [OLD, FILE] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        let later = StoredSend { next_try_ms: NOW + 50_000, ..message("one") };
        let bytes = if file == OLD { old_file(&[later, message("two")]) } else { new_file(&[later, message("two")], None) };
        let cut = &bytes[..bytes.len() - 40];
        std::fs::write(dir.path().join(file), cut).unwrap();
        // Folders with the names of the temporary file are in the way.
        no_room(dir.path());
        let s = start(&env, dir.path(), NOW);
        assert_eq!((s.told(), s.subjects()), (vec![SOME.to_string()], vec!["one".to_string()]));
        assert_eq!(s.banners(), [NOT_SAVED, SOME]);
        assert_eq!(std::fs::read(dir.path().join(file)).unwrap(), cut, "{file}");
        room(dir.path());
        let s = start(&env, dir.path(), NOW + 100_000);
        assert_eq!((s.told(), sent(&env)), (vec![SOME.to_string()], vec!["one".to_string()]));
        assert_eq!(aside(dir.path()).len(), 1, "{file}: set aside once");
    }
}

/// A damaged file that cannot be set aside is left alone: nothing of it is
/// sent, no save touches it, and a new message is known not to be kept.
#[test]
fn cmp_31_a_damaged_outbox_that_cannot_be_set_aside_is_left_alone() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let mut all: Vec<Value> = ["one", "two"].iter().map(|w| old_entry(&message(w))).collect();
    all[1]["account"] = json!(7);
    let bytes = serde_json::to_vec(&all).unwrap();
    std::fs::write(dir.path().join(OLD), &bytes).unwrap();
    mode(dir.path(), 0o500);
    let s = start(&env, dir.path(), NOW);
    let before = s.banners();
    s.send("later");
    s.go(&env);
    let mut w = s.window();
    w.run("app.quit");
    let q = question::over(&w).expect("the message is counted");
    let waits = s.eng.borrow().blocking_send();
    let after = s.banners();
    mode(dir.path(), 0o700);
    assert_eq!(before, [LEFT], "one line at the start");
    assert_eq!(after, [NOT_SAVED, LEFT]);
    assert_eq!(q.buttons, ["quit-cancel", "quit-send-now"], "it would not go at the next launch");
    assert_eq!(waits.unwrap(), "“later” is waiting to send");
    assert_eq!((names(dir.path()), std::fs::read(dir.path().join(OLD)).unwrap()), (vec![OLD.to_string()], bytes));
    assert!(sent(&env).is_empty());
    // Nor later in this run, once the folder can be written.
    s.go(&env);
    s.eng.borrow_mut().advance(20_000);
    s.go(&env);
    assert_eq!((names(dir.path()), sent(&env)), (vec![OLD.to_string()], vec!["later".to_string()]));
    let s = start(&env, dir.path(), NOW + 30_000);
    assert_eq!((sent(&env), s.told()), (vec!["later".to_string(), "one".into()], vec![SOME.to_string()]));
}

/// The banner is there until a click or a save that works, and a failure after
/// that is said again.
#[test]
fn cmp_31_an_outbox_that_cannot_be_saved_is_said() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let s = start(&env, dir.path(), NOW);
    // A click with nothing to say does not hide what comes later.
    s.window().click_banner("Could not save the Outbox.");
    let saved = |on: bool| mode(dir.path(), if on { 0o700 } else { 0o500 });
    let mut seen = vec![];
    for on in [false, true, false] {
        saved(on);
        s.send("words");
        seen.push(s.banners());
    }
    s.window().click_banner("another line");
    assert_eq!(s.banners(), *seen.last().unwrap(), "a click on another line leaves it");
    s.window().click_banner("Could not save the Outbox.");
    seen.push(s.banners());
    s.send("words");
    seen.push(s.banners());
    let asks = |s: &Start| {
        let mut w = s.window();
        w.run("app.quit");
        question::over(&w).unwrap().buttons
    };
    let failing = asks(&s);
    let mut w = s.window();
    w.run("fini.quit.later");
    let quits = w.requests.len();
    saved(true);
    s.send("words");
    assert_eq!(seen, [vec![NOT_SAVED.to_string()], vec![], vec![NOT_SAVED.to_string()], vec![], vec![]]);
    assert_eq!((failing, quits), (vec!["quit-cancel", "quit-send-now"], 0), "also once the banner was read");
    assert_eq!(asks(&s), ["quit-cancel", "quit-later", "quit-send-now"]);
}

/// An account that is removed while an old file cannot be deleted for good is
/// not done with (REQ-SEC-29).
#[test]
fn sec_29_a_removal_is_not_done_while_an_older_outbox_is_left() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let me = AccountId::new("me");
    let mut m = message("one");
    m.next_try_ms = NOW + 100_000;
    std::fs::write(dir.path().join(OLD), old_file(&[m])).unwrap();
    let s = start_with(&env, unsure_folder(dir.path(), 0), NOW);
    assert!(!s.eng.borrow_mut().remove_account(&me).written, "the old file has its mail");
    let s = start(&env, dir.path(), NOW);
    assert!(s.eng.borrow_mut().finish_removal(&me).written);
    assert_eq!(names(dir.path()), [FILE]);
}

/// The names under which a new file is written.
const MADE: [&str; 2] = ["outbox-2.beside.tmp", "outbox-2.tmp"];

/// Folders where the new file is written: no save works.
fn no_room(dir: &Path) {
    MADE.iter().for_each(|n| std::fs::create_dir(dir.join(n)).unwrap());
}

/// A store that has loaded `sends`, on a disk that takes no new file.
fn full(dir: &Path, sends: &[StoredSend]) -> JsonFileStore {
    std::fs::write(dir.join(FILE), new_file(sends, None)).unwrap();
    let store = JsonFileStore::new(dir.join(FILE));
    assert_eq!(store.load().sends.len(), sends.len());
    no_room(dir);
    store
}

/// The last message has gone and the file cannot be written: an empty Outbox
/// has no file then.
#[test]
fn cmp_31_an_empty_outbox_that_cannot_be_written_has_no_file() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    std::fs::write(dir.path().join(FILE), new_file(&[StoredSend { next_try_ms: NOW + 50_000, ..message("one") }], None)).unwrap();
    let s = start(&env, dir.path(), NOW);
    no_room(dir.path());
    s.eng.borrow_mut().advance(50_000);
    s.go(&env);
    assert_eq!(sent(&env), ["one"]);
    assert!(!dir.path().join(FILE).exists());
    assert!(!s.eng.borrow().save_failed && s.banners().is_empty(), "the disk says what the Outbox says");
    let s = start(&env, dir.path(), NOW + 200_000);
    s.go(&env);
    assert_eq!((sent(&env).len(), s.subjects().len()), (1, 0));
}

/// While a message is left, the file stays as it is.
#[test]
fn cmp_31_a_file_is_not_deleted_while_a_message_is_left() {
    let dir = tempfile::tempdir().unwrap();
    let store = full(dir.path(), &["one", "two"].map(message));
    let before = std::fs::read(dir.path().join(FILE)).unwrap();
    assert!(store.save(&[message("two")]).is_err());
    assert_eq!(bytes(&dir.path().join(FILE)), before);
}

/// A file that is left alone is not deleted either.
#[test]
fn cmp_31_a_file_left_alone_is_not_deleted() {
    for file in [OLD, FILE] {
        let dir = tempfile::tempdir().unwrap();
        let bytes = if file == OLD { old_file(&[message("one")]) } else { new_file(&[message("one")], None) };
        std::fs::write(dir.path().join(file), &bytes).unwrap();
        mode(&dir.path().join(file), 0o000);
        let store = JsonFileStore::new(dir.path().join(FILE));
        assert_eq!(store.load().say, Some(LEFT));
        no_room(dir.path());
        assert!(store.save(&[]).is_err());
        mode(&dir.path().join(file), 0o600);
        assert_eq!(std::fs::read(dir.path().join(file)).unwrap(), bytes, "{file}");
    }
}

/// The copy set aside stays when the file goes.
#[test]
fn cmp_31_the_copy_set_aside_is_not_deleted() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), "{ not json").unwrap();
    no_room(dir.path());
    let store = JsonFileStore::new(dir.path().join(FILE));
    assert_eq!(store.load().say, Some(NONE));
    store.save(&[]).unwrap();
    assert!(!dir.path().join(FILE).exists());
    assert_eq!(std::fs::read(&aside(dir.path())[0]).unwrap(), b"{ not json");
}

/// The old file goes first, and for good. Until it has, the new one stays,
/// which names it.
#[test]
fn cmp_31_the_new_file_is_not_deleted_before_the_old_one() {
    for undeletable in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let old = old_file(&[message("one")]);
        std::fs::write(dir.path().join(OLD), &old).unwrap();
        // The change is not finished: the old file is still there, and named.
        let mut store = unsure_folder(dir.path(), 0);
        store.load();
        assert_eq!(took(dir.path()), Some(hash(&old)));
        no_room(dir.path());
        if undeletable {
            store.sync_folder = Arc::new(|_| Ok(()));
            std::fs::remove_file(dir.path().join(OLD)).unwrap();
            std::fs::create_dir(dir.path().join(OLD)).unwrap();
        }
        assert!(store.save(&[]).is_err(), "undeletable: {undeletable}");
        assert_eq!(took(dir.path()), Some(hash(&old)), "undeletable: {undeletable}");
        // Once it can go, both do.
        store.sync_folder = Arc::new(|_| Ok(()));
        if undeletable {
            std::fs::remove_dir(dir.path().join(OLD)).unwrap();
            std::fs::write(dir.path().join(OLD), &old).unwrap();
        }
        store.save(&[]).unwrap();
        assert_eq!(names(dir.path()), MADE);
        room(dir.path());
        // And the next message is saved without the name of the old one.
        store.save(&[message("two")]).unwrap();
        assert_eq!(took(dir.path()), None);
    }
}

/// A deletion that fails, or is not sure to last, is a save that failed.
#[test]
fn cmp_31_a_deletion_that_fails_is_a_failed_save() {
    let dir = tempfile::tempdir().unwrap();
    let store = full(dir.path(), &[message("one")]);
    std::fs::remove_file(dir.path().join(FILE)).unwrap();
    std::fs::create_dir(dir.path().join(FILE)).unwrap();
    assert!(store.save(&[]).is_err());

    let dir = tempfile::tempdir().unwrap();
    let mut store = full(dir.path(), &[message("one")]);
    store.sync_folder = Arc::new(|_| Err(std::io::Error::other("no sync")));
    assert!(store.save(&[]).is_err());
}

/// Two messages are read from `files`, no save works, and "one" is discarded.
/// At the next start "two" is there, once, and "one" is not sent.
fn discarded_before_the_next_start(files: &[&str], state: SendState) {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let all = ["one", "two"].map(|w| StoredSend { next_try_ms: NOW + 50_000, state: state.clone(), ..message(w) });
    no_room(dir.path());
    for f in files {
        // With two files, each has one of the messages.
        let part: &[StoredSend] = match (files.len(), *f) {
            (1, _) => &all,
            (_, OLD) => &all[..1],
            _ => &all[1..],
        };
        let bytes = if *f == OLD { old_file(part) } else { new_file(part, None) };
        std::fs::write(dir.path().join(f), bytes).unwrap();
    }
    let s = start(&env, dir.path(), NOW);
    assert_eq!(sent(&env), Vec::<String>::new(), "{files:?}: nothing is due");
    let key = s.eng.borrow().sends.iter().find(|m| m.snapshot.subject == "one").unwrap().key.clone();
    s.eng.borrow_mut().outbox_action(&key, "discard");
    crate::outbox_beside::disk(&mut s.eng.borrow_mut());
    assert_eq!(s.subjects(), ["two"], "{files:?}");
    assert!(s.eng.borrow().save_failed, "{files:?}");
    drop(s);
    room(dir.path());
    let s = start(&env, dir.path(), NOW + 1_000);
    for _ in 0..3 {
        s.eng.borrow_mut().advance(120_000);
        s.go(&env);
    }
    let sent = sent(&env);
    let two = sent.iter().chain(&s.subjects()).filter(|w| *w == "two").count();
    assert_eq!(two, 1, "{files:?}: the other message is there once");
    assert!(!sent.contains(&"one".to_string()), "{files:?}: discarded, so not sent");
}

fn queued() -> SendState {
    SendState::Queued { error: "Offline — will send".into() }
}

#[test]
fn cmp_31_a_discard_holds_with_the_file_of_0_1_45() {
    discarded_before_the_next_start(&[OLD], queued());
}

#[test]
fn cmp_31_a_discard_holds_with_both_files() {
    discarded_before_the_next_start(&[OLD, FILE], queued());
}

/// The same when the file has it as on its way.
#[test]
fn cmp_31_a_discard_holds_when_the_file_has_it_on_its_way() {
    discarded_before_the_next_start(&[FILE], SendState::Sending);
}

// ------------------------- a file marked as out of date (D223)

const MARK: u32 = 0o200;

fn waits(w: &str) -> StoredSend {
    StoredSend { next_try_ms: NOW + 50_000, state: queued(), ..message(w) }
}

fn room(dir: &Path) {
    MADE.iter().for_each(|n| std::fs::remove_dir(dir.join(n)).unwrap());
}

/// A store that counts how often it marks a file, and fails to `fails` times.
fn counting(dir: &Path, fails: usize) -> (JsonFileStore, Arc<AtomicUsize>) {
    let mut store = JsonFileStore::new(dir.join(FILE));
    let (calls, n) = (Arc::new(AtomicUsize::new(0)), AtomicUsize::new(0));
    let (seen, does) = (calls.clone(), store.mark_file.clone());
    store.mark_file = Arc::new(move |p| {
        seen.fetch_add(1, SeqCst);
        if n.fetch_add(1, SeqCst) + 1 <= fails { Err(std::io::Error::other("no")) } else { does(p) }
    });
    (store, calls)
}

/// Nothing is sent, however long Fini waits, and it asks about each message.
fn asks_about(env: &Env, s: &Start, subjects: &[&str]) {
    s.eng.borrow_mut().advance(1_000_000);
    s.go(env);
    assert_eq!(sent(env), Vec::<String>::new());
    assert_eq!(s.subjects(), subjects);
    assert_eq!(s.statuses(), vec![ASKS; subjects.len()]);
    assert!(question::over(&s.window()).unwrap().name.starts_with("overdue-sheet "));
}

/// At every start until there is room, and after the file was written anew,
/// also when nobody has answered.
#[test]
fn cmp_31_fini_asks_about_the_messages_of_a_marked_file() {
    for m in [MARK, 0o400] {
        for file in [OLD, FILE] {
            let (env, dir) = (env(), tempfile::tempdir().unwrap());
            let all = ["one", "two"].map(message);
            let (path, content) = (dir.path().join(file), if file == OLD { old_file(&all) } else { new_file(&all, None) });
            std::fs::write(&path, &content).unwrap();
            mode(&path, m);
            no_room(dir.path());
            for at in [NOW, NOW + 1_000] {
                asks_about(&env, &start(&env, dir.path(), at), &["one", "two"]);
                assert_eq!((mode_of(&path), bytes(&path)), (MARK, content.clone()), "{file}: still marked, and as it was");
            }
            room(dir.path());
            std::fs::write(dir.path().join("outbox-2.tmp"), "half of a new file").unwrap();
            let s = start(&env, dir.path(), NOW + 2_000);
            assert_eq!((names(dir.path()), mode_of(&dir.path().join(FILE))), (vec![FILE.to_string()], 0o600), "{file}: written anew at once");
            asks_about(&env, &s, &["one", "two"]);
            asks_about(&env, &start(&env, dir.path(), NOW + 3_000), &["one", "two"]);
        }
    }
}

/// Cut off between the two files: with either marked, Fini asks about both.
#[test]
fn cmp_31_one_marked_file_of_two_is_enough_to_ask() {
    for file in [OLD, FILE] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        std::fs::write(dir.path().join(FILE), new_file(&[message("one")], None)).unwrap();
        std::fs::write(dir.path().join(OLD), old_file(&[message("two")])).unwrap();
        mode(&dir.path().join(file), MARK);
        asks_about(&env, &start(&env, dir.path(), NOW), &["one", "two"]);
        assert_eq!(names(dir.path()), [FILE]);
    }
}

/// The old file whose messages the new one has is not read, marked or not.
#[test]
fn cmp_31_a_marked_file_still_names_the_old_one() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let old = old_file(&["one", "two"].map(message));
    std::fs::write(dir.path().join(OLD), &old).unwrap();
    std::fs::write(dir.path().join(FILE), new_file(&[message("two")], Some(&old))).unwrap();
    for f in [OLD, FILE] {
        mode(&dir.path().join(f), MARK);
    }
    asks_about(&env, &start(&env, dir.path(), NOW), &["two"]);
}

/// A save that works writes a new file, without a mark.
#[test]
fn cmp_31_a_save_that_works_takes_the_mark_away() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE);
    let store = full(dir.path(), &["one", "two"].map(waits));
    assert!(store.save(&[waits("two")]).is_err());
    assert_eq!(mode_of(&file), MARK);
    room(dir.path());
    store.save(&[waits("two")]).unwrap();
    assert_eq!(mode_of(&file), 0o600);
    let loaded = JsonFileStore::new(file).load().sends;
    assert_eq!(loaded, [waits("two")], "as it was saved");
}

/// A file that lists every message as it is stays unmarked: one was added, or
/// the person went offline.
#[test]
fn cmp_31_a_file_that_lists_every_message_is_not_marked() {
    let dir = tempfile::tempdir().unwrap();
    let store = full(dir.path(), &[message("one"), StoredSend { state: SendState::Sending, ..message("two") }]);
    let offline = StoredSend { state: queued(), ..message("one") };
    let on_its_way = StoredSend { state: SendState::Sending, ..message("two") };
    assert!(store.save(&[offline.clone(), on_its_way.clone(), message("three")]).is_err());
    assert_ne!(mode_of(&dir.path().join(FILE)), MARK);
    // It does not say that "one" is on its way.
    assert!(store.save(&[StoredSend { state: SendState::Sending, ..offline }, on_its_way]).is_err());
    assert_eq!(mode_of(&dir.path().join(FILE)), MARK);
}

/// What the file says is not known: it counts as out of date.
#[test]
fn cmp_31_a_file_that_was_not_read_counts_as_out_of_date() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), new_file(&[message("one")], None)).unwrap();
    no_room(dir.path());
    assert!(JsonFileStore::new(dir.path().join(FILE)).save(&[message("one")]).is_err());
    assert_eq!(mode_of(&dir.path().join(FILE)), MARK);
}

/// The file has its mark before the provider gets the message.
#[test]
fn cmp_31_the_mark_comes_before_the_send() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    std::fs::write(dir.path().join(FILE), new_file(&["one", "two"].map(waits), None)).unwrap();
    let s = start(&env, dir.path(), NOW);
    no_room(dir.path());
    s.eng.borrow_mut().advance(50_000);
    compose::tick_engine(&s.shared, &s.eng);
    crate::outbox_beside::disk(&mut s.eng.borrow_mut());
    assert_eq!((mode_of(&dir.path().join(FILE)), sent(&env).len()), (MARK, 0));
    s.go(&env);
    assert_eq!(sent(&env), ["one", "two"]);
}

/// Once is enough: later saves that fail leave the marked file alone.
#[test]
fn cmp_31_a_file_is_marked_once() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), new_file(&["one", "two", "three"].map(waits), None)).unwrap();
    let (store, calls) = counting(dir.path(), 0);
    store.load();
    no_room(dir.path());
    for left in [&["two", "three"][..], &["two", "three"], &["three"]] {
        let left: Vec<StoredSend> = left.iter().map(|w| waits(w)).collect();
        assert!(store.save(&left).is_err());
    }
    assert_eq!((calls.load(SeqCst), mode_of(&dir.path().join(FILE))), (1, MARK));
    // A new file needs a mark of its own.
    room(dir.path());
    store.save(&["two", "three"].map(waits)).unwrap();
    no_room(dir.path());
    assert!(store.save(&[waits("three")]).is_err());
    assert_eq!((calls.load(SeqCst), mode_of(&dir.path().join(FILE))), (2, MARK));
}

/// The mark fails: a later try saves and marks again, and then it goes.
#[test]
fn cmp_31_a_mark_that_fails_is_tried_again() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let file = dir.path().join(FILE);
    let later = StoredSend { next_try_ms: NOW + 500_000, ..waits("two") };
    std::fs::write(&file, new_file(&[waits("one"), later], None)).unwrap();
    let (store, calls) = counting(dir.path(), 1);
    let s = start_with(&env, store, NOW);
    no_room(dir.path());
    s.eng.borrow_mut().advance(50_000);
    compose::tick_engine(&s.shared, &s.eng);
    crate::outbox_beside::disk(&mut s.eng.borrow_mut());
    assert_eq!((calls.load(SeqCst), mode_of(&file)), (1, 0o600));
    s.go(&env);
    assert_eq!((sent(&env).len(), calls.load(SeqCst)), (0, 1), "the file lists it as waiting");
    s.eng.borrow_mut().advance(120_000);
    s.go(&env);
    assert_eq!(sent(&env), ["one"]);
    assert_eq!((calls.load(SeqCst), mode_of(&file)), (2, MARK));
    assert!(s.eng.borrow().save_failed);
}

const UNSAVED: &str = "Not sent: Could not save the Outbox.";

/// The file lists the message as waiting, and can't be changed or marked: the
/// provider is not asked. The message waits, and goes once, at the next start
/// or when the disk works again; or never, if it is discarded meanwhile.
#[test]
fn cmp_38_a_message_the_file_lists_as_waiting_is_not_sent() {
    for then in ["start", "disk", "discard"] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        let file = dir.path().join(FILE);
        std::fs::write(&file, new_file(&[StoredSend { attempts: 0, ..waits("one") }], None)).unwrap();
        let (store, calls) = counting(dir.path(), 0);
        let s = start_with(&env, store, NOW);
        crate::outbox_beside::refuses(&file, true);
        s.eng.borrow_mut().advance(50_000);
        s.go(&env);
        let first = (sent(&env).len(), s.statuses(), calls.load(SeqCst), s.eng.borrow().sends[0].attempts);
        // The usual wait, and then a try that saves first.
        s.eng.borrow_mut().advance(59_000);
        s.go(&env);
        let early = calls.load(SeqCst);
        s.eng.borrow_mut().advance(1_001);
        s.go(&env);
        let again = (sent(&env).len(), calls.load(SeqCst));
        if then == "discard" {
            s.eng.borrow_mut().outbox_action("k-one", "discard");
        }
        let waits = s.eng.borrow().taken_back_waits();
        crate::outbox_beside::refuses(&file, false);
        assert_eq!(first, (0, vec![UNSAVED.to_string()], 1, 0), "{then}");
        assert_eq!((early, again), (1, (0, 2)), "{then}");
        assert_eq!(waits, then == "discard");
        if then == "disk" {
            s.eng.borrow_mut().advance(60_001);
            s.go(&env);
            assert_eq!((sent(&env), s.subjects().len()), (vec!["one".to_string()], 0));
        }
        if then == "discard" {
            s.window().run("app.quit");
        }
        for later in [200_000, 300_000] {
            start(&env, dir.path(), NOW + later);
            assert_eq!(sent(&env).len(), usize::from(then != "discard"), "{then}");
        }
    }
}

/// The file never had the message: it goes, though nothing can be saved.
#[test]
fn cmp_38_a_message_the_file_never_had_is_sent() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let file = dir.path().join(FILE);
    let later = StoredSend { next_try_ms: NOW + 500_000, ..waits("one") };
    std::fs::write(&file, new_file(&[later], None)).unwrap();
    let s = start(&env, dir.path(), NOW);
    crate::outbox_beside::refuses(&file, true);
    s.send("two");
    s.eng.borrow_mut().advance(10_001);
    s.go(&env);
    let (out, left) = (sent(&env), s.subjects());
    crate::outbox_beside::refuses(&file, false);
    assert_eq!((out, left), (vec!["two".to_string()], vec!["one".to_string()]));
}

/// What a start would do is not known: that counts as waiting. A file left
/// alone has nothing of this run.
#[test]
fn cmp_38_a_file_that_was_not_read_may_list_it_as_waiting() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), new_file(&[waits("one")], None)).unwrap();
    no_room(dir.path());
    let goes = StoredSend { state: SendState::Sending, ..waits("one") };
    let (store, _) = counting(dir.path(), 1);
    assert!(store.save(&[goes.clone()]).is_err());
    assert!(store.still_waits(&goes));
    assert!(store.save(&[goes.clone()]).is_err());
    assert!(!store.still_waits(&goes), "it is marked");
    mode(&dir.path().join(FILE), 0);
    let store = JsonFileStore::new(dir.path().join(FILE));
    store.load();
    assert!(!store.still_waits(&goes), "left alone");
}

/// A file left alone gets no mark, and permission 000 is none.
#[test]
fn cmp_31_a_file_left_alone_is_not_marked() {
    for file in [OLD, FILE] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        let path = dir.path().join(file);
        let content = if file == OLD { old_file(&[message("one")]) } else { new_file(&[message("one")], None) };
        std::fs::write(&path, &content).unwrap();
        mode(&path, 0);
        let (store, calls) = counting(dir.path(), 0);
        let s = start_with(&env, store, NOW);
        assert_eq!(s.told(), [LEFT]);
        s.send("later");
        s.go(&env);
        s.eng.borrow_mut().save_failed = false;
        let key = s.eng.borrow().sends[0].key.clone();
        s.eng.borrow_mut().outbox_action(&key, "discard");
    crate::outbox_beside::disk(&mut s.eng.borrow_mut());
        assert!(s.eng.borrow().save_failed);
        assert_eq!((calls.load(SeqCst), mode_of(&path), names(dir.path())), (0, 0, vec![file.to_string()]));
        // Once it can be read, its message goes as ever.
        mode(&path, 0o600);
        start(&env, dir.path(), NOW + 1_000);
        assert_eq!(sent(&env), ["one"], "{file}");
    }
}

/// No message is left, and the file can be neither written nor deleted.
#[test]
fn cmp_31_a_file_that_cannot_be_deleted_is_marked() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), new_file(&[waits("one")], None)).unwrap();
    let store = JsonFileStore::new(dir.path().join(FILE));
    store.load();
    mode(dir.path(), 0o500);
    let r = store.save(&[]);
    mode(dir.path(), 0o700);
    assert!(r.is_err());
    assert_eq!(mode_of(&dir.path().join(FILE)), MARK);
}

/// The copy set aside of a marked file is the same file until there is a new
/// one. From then on the person can open it.
#[test]
fn cmp_31_the_copy_of_a_marked_file_can_be_opened() {
    for file in [OLD, FILE] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        let whole = if file == OLD { old_file(&["one", "two"].map(message)) } else { new_file(&["one", "two"].map(message), None) };
        let cut = &whole[..whole.len() - 40];
        let path = dir.path().join(file);
        std::fs::write(&path, cut).unwrap();
        mode(&path, MARK);
        no_room(dir.path());
        let s = start(&env, dir.path(), NOW);
        asks_about(&env, &s, &["one"]);
        let copy = aside(dir.path())[0].clone();
        assert_eq!((mode_of(&copy), mode_of(&path)), (MARK, MARK), "{file}: one file with two names");
        room(dir.path());
        asks_about(&env, &start(&env, dir.path(), NOW + 1_000), &["one"]);
        assert_eq!(aside(dir.path()), [copy.clone()]);
        assert_eq!((mode_of(&copy), std::fs::read(&copy).unwrap()), (0o600, cut.to_vec()), "{file}");
    }
}

/// Cut off between the new file and that: the next start does it, and so does
/// the next save.
#[test]
fn cmp_31_a_copy_that_kept_its_mark_is_opened_later() {
    for at_start in [true, false] {
        let (env, dir) = (env(), tempfile::tempdir().unwrap());
        std::fs::write(dir.path().join(FILE), new_file(&[waits("one")], None)).unwrap();
        let copy = dir.path().join("outbox-2.unreadable-1.json");
        let make = || {
            std::fs::write(&copy, "{ not json").unwrap();
            mode(&copy, MARK);
        };
        if at_start {
            make();
        }
        let store = JsonFileStore::new(dir.path().join(FILE));
        store.load();
        if !at_start {
            make();
            store.save(&[waits("one")]).unwrap();
        }
        assert_eq!(std::fs::read(&copy).unwrap(), b"{ not json", "at a start: {at_start}");
        let s = start(&env, dir.path(), NOW);
        assert_eq!((s.told(), s.statuses().len()), (vec![], 1), "the copy says nothing about the Outbox");
        assert_ne!(s.statuses(), [ASKS]);
    }
}

/// An account is removed while no save works: that is not done until a start
/// has room, and then its messages are gone and the other account's are asked
/// about.
#[test]
fn sec_29_a_removal_with_a_marked_file_is_finished_later() {
    let (env, dir) = (env(), tempfile::tempdir().unwrap());
    let me = AccountId::new("me");
    let other = StoredSend { account: "dev".into(), ..waits("two") };
    std::fs::write(dir.path().join(FILE), new_file(&[waits("one"), other], None)).unwrap();
    let s = start(&env, dir.path(), NOW);
    no_room(dir.path());
    assert!(!s.eng.borrow_mut().remove_account(&me).written);
    assert_eq!(mode_of(&dir.path().join(FILE)), MARK);
    room(dir.path());
    let s = start(&env, dir.path(), NOW + 1_000);
    assert!(s.eng.borrow_mut().finish_removal(&me).written);
    let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
    assert!(!text.contains("\"subject\":\"one\"") && names(dir.path()) == [FILE]);
    asks_about(&env, &s, &["two"]);
    assert!(env.sent(&env.dev).is_empty());
}

/// A start writes a marked file anew as it reads it. Without room the file
/// has its mark all the time, not only once it is marked again.
#[test]
fn cmp_31_a_start_writes_a_marked_file_anew_or_leaves_its_mark() {
    for has_room in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        std::fs::write(&file, new_file(&[waits("one")], None)).unwrap();
        mode(&file, MARK);
        if !has_room {
            no_room(dir.path());
        }
        let (store, _) = counting(dir.path(), usize::MAX);
        assert!(store.load().sends[0].asks_if_sent());
        assert_eq!(mode_of(&file), if has_room { 0o600 } else { MARK });
        if has_room {
            assert!(JsonFileStore::new(file).load().sends[0].asks_if_sent(), "and says so");
        }
    }
}

/// One message in the file, byte for byte, and read back from both forms.
#[test]
fn cmp_38_a_message_is_written_the_same_and_shares_its_bytes() {
    let mut s = message("a");
    s.rfc822 = b"Hi\r\n\xff".to_vec().into();
    let line = serde_json::to_string(&s).unwrap();
    assert!(line.starts_with(r#"{"key":"k-a","account":"me","draft":null,"thread":null,"rfc822":"SGkNCv8=","release_at_ms":"#), "{line}");
    assert_eq!(serde_json::from_str::<StoredSend>(&line).unwrap(), s);
    assert_eq!(serde_json::from_value::<StoredSend>(old_entry(&s)).unwrap(), s);
    // A copy has the same bytes in the same place, until one of them changes.
    let mut copy = s.clone();
    assert_eq!(copy.rfc822.as_ptr(), s.rfc822.as_ptr());
    copy.rfc822.push(b'!');
    assert_eq!((copy.rfc822.len(), s.rfc822.len()), (6, 5));
}

fn subjects_in(dir: &Path) -> Vec<String> {
    JsonFileStore::new(dir.join(FILE)).load().sends.into_iter().map(|s| s.snapshot.subject).collect()
}

/// A snapshot written on another thread makes the same file as a save.
#[test]
fn cmp_38_a_snapshot_written_beside_makes_the_same_file() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let all = [message("one"), message("two")];
    JsonFileStore::new(a.path().join(FILE)).save(&all).unwrap();
    let snap = JsonFileStore::new(b.path().join(FILE)).snap(&all).unwrap();
    assert!(std::thread::spawn(move || snap.land()).join().unwrap().unwrap());
    let file = |d: &Path| (std::fs::read(d.join(FILE)).unwrap(), mode_of(&d.join(FILE)), names(d));
    assert_eq!(file(a.path()), file(b.path()));
}

/// The newest one counts, whichever is ready first.
#[test]
fn cmp_38_an_older_snapshot_does_not_land_after_a_newer_one() {
    let dir = tempfile::tempdir().unwrap();
    let store = JsonFileStore::new(dir.path().join(FILE));
    let older = store.snap(&[message("one")]).unwrap();
    store.save(&[message("two")]).unwrap();
    assert!(!older.land().unwrap());
    assert_eq!((subjects_in(dir.path()), names(dir.path())), (vec!["two".to_string()], vec![FILE.to_string()]));
    // In their order both land.
    let next = store.snap(&[message("three")]).unwrap();
    assert!(next.land().unwrap());
    assert_eq!(subjects_in(dir.path()), ["three"]);
}

/// A newer save that failed has marked the file: an older snapshot leaves the mark.
#[test]
fn cmp_31_an_older_snapshot_does_not_land_after_a_newer_one_that_failed() {
    let dir = tempfile::tempdir().unwrap();
    let store = JsonFileStore::new(dir.path().join(FILE));
    store.save(&[message("one"), message("two")]).unwrap();
    let older = store.snap(&[message("one"), message("two")]).unwrap();
    no_room(dir.path());
    assert!(store.save(&[message("two")]).is_err());
    assert!(!older.land().unwrap());
    assert_eq!(mode_of(&dir.path().join(FILE)), MARK);
}

/// A write that hangs does not hold up a save, and does not land after it.
#[test]
fn cmp_38_a_snapshot_that_hangs_holds_up_no_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = JsonFileStore::new(dir.path().join(FILE));
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (tell, told) = std::sync::mpsc::channel();
    let (wait, there) = (Mutex::new(wait), tell.clone());
    store.on_ready = Arc::new(move |p| {
        if p.ends_with("outbox-2.beside.tmp") {
            there.send(None).unwrap();
            wait.lock().unwrap().recv().unwrap();
        }
        Ok(())
    });
    let snap = store.snap(&[message("one")]).unwrap();
    std::thread::spawn(move || tell.send(Some(snap.land().unwrap())));
    let soon = Duration::from_secs(10);
    assert_eq!(told.recv_timeout(soon).unwrap(), None, "it is under way");
    let (saved, ended) = std::sync::mpsc::channel();
    let same = store.clone();
    std::thread::spawn(move || saved.send(same.save(&[message("two")]).is_ok()));
    assert_eq!(ended.recv_timeout(soon), Ok(true), "the save does not wait for it");
    assert_eq!(subjects_of(dir.path()), ["two"]);
    go.send(()).unwrap();
    assert_eq!(told.recv_timeout(soon).unwrap(), Some(false), "it did not land");
    assert_eq!((subjects_of(dir.path()), names(dir.path())), (vec!["two".to_string()], vec![FILE.to_string()]));
}

/// The subjects in the file, read past the store's own clean-up at a start.
fn subjects_of(dir: &Path) -> Vec<String> {
    let file = std::fs::read_to_string(dir.join(FILE)).unwrap();
    file.lines().skip(1).map(|l| serde_json::from_str::<StoredSend>(l).unwrap().snapshot.subject).collect()
}

/// After a removal no half-written copy is left, of either name.
#[test]
fn sec_29_a_half_written_snapshot_goes_with_the_account() {
    let dir = tempfile::tempdir().unwrap();
    let store = JsonFileStore::new(dir.path().join(FILE));
    store.save(&[]).unwrap();
    std::fs::write(dir.path().join("outbox-2.beside.tmp"), "half").unwrap();
    assert!(store.is_all());
    assert_eq!(names(dir.path()), [FILE]);
}
