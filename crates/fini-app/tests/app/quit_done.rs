//! A change is saved on this Mac right after the press and is kept by a quit
//! (REQ-TRI-24, D242): real keys into a real window, Fini's own quit, and a
//! second start on the same store. Gmail is the local mock.

use fini_app::integration::waiting::{TAKEN_KEY, WAITING_KEY};
use fini_app::integration::{self, runtime, Integration};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::ids::{AccountId, ThreadId};
use fini_core::secret::MemorySecretStore;
use fini_core::{Label, TriageAction};
use fini_store::{Store, StorePaths};
use fini_sync::test_support::{google_account_on_mock, MockGmail, MockMessage};
use fini_sync::{ManualClock, MemorySyncStore, SyncStore};
use fini_triage::{AccountInfo, Kept, MessageKey, ThreadKey, Triage};
use gpui::{AnyWindowHandle, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What outlives a quit: Gmail, and this Mac's folder and keychain.
struct World {
    gmail: Arc<MockGmail>,
    secrets: MemorySecretStore,
    dir: tempfile::TempDir,
}

/// One start of the app. Sync's passes run when the test says so.
struct Run {
    cx: TestAppContext,
    shared: SharedRef,
    window: AnyWindowHandle,
    integ: Option<Integration>,
    hub: Arc<integration::Hub>,
    clock: Arc<ManualClock>,
    hanging: Option<tokio::task::JoinHandle<()>>,
    store: Arc<Store>,
}

fn world() -> World {
    world_of(1)
}

/// The inbox has the messages m1 to m`n`, each a conversation.
fn world_of(n: usize) -> World {
    let gmail = runtime::runtime().block_on(MockGmail::start_empty());
    gmail.with(|s| {
        (1..=n).for_each(|i| s.insert_message(MockMessage {
            id: format!("m{i}"),
            thread_id: format!("t{i}"),
            labels: ["INBOX", "UNREAD"].map(String::from).into(),
            raw: format!("From: Kate <kate@example.net>\r\nTo: pat@example.com\r\nSubject: Plans\r\nMessage-ID: <m{i}@example.net>\r\nDate: Mon, 4 Mar 2019 09:00:00 +0000\r\n\r\nSee you there\r\n").into_bytes(),
            internal_date: 1_551_690_000_000,
            snippet: "See you there".into(),
        }))
    });
    World { gmail, secrets: MemorySecretStore::new(), dir: tempfile::tempdir().unwrap() }
}

impl World {
    fn start(&self) -> Run {
        let paths = StorePaths { data_dir: self.dir.path().join("data"), cache_dir: self.dir.path().join("cache") };
        let store = Arc::new(Store::open(paths, &self.secrets).unwrap());
        let kept = store.clone();
        let (provider, auth, _) = google_account_on_mock(&self.gmail, "me", "pat@example.com");
        let mut account = Account::new(AccountId::new("me"), "pat@example.com", ProviderKind::Gmail, Ownership::Mine);
        account.screener_on = false;
        store.upsert_account(&account).unwrap();
        let clock = ManualClock::new(0);
        let mut integ = Integration::new(Triage::with_defaults());
        integ.add_account(AccountInfo::new(account, "Me", "account.1"), provider, store, auth, clock.clone());
        let hub = integ.hub.clone();
        runtime::install(hub.clone());
        let mut cx = TestAppContext::build(gpui::TestDispatcher::new(0), None);
        let shared: SharedRef = Rc::new(RefCell::new(Shared::new(Builder::default().account("me", "Me", "pat@example.com").build(), Keymap::defaults(Platform::Mac, Preset::Fini))));
        let s = shared.clone();
        let file = self.dir.path().join("drafts.json");
        cx.update(|cx| {
            fini_app::app::init(cx, s.clone());
            fini_app::compose::keep_drafts(cx, &s, file);
        });
        let s = shared.clone();
        let window = cx.add_window(move |window, cx| MainView::new(WindowModel::new(s, WindowKind::Viewer), None, window, cx)).into();
        let mut r = Run { cx, shared, window, integ: Some(integ), hub, clock, hanging: None, store: kept };
        for _ in 0..5 {
            r.pass();
        }
        r
    }

    fn in_inbox(&self) -> bool {
        self.gmail.labels_of("m1").contains("INBOX")
    }
}

impl Run {
    /// One whole pass of the sync loop.
    fn pass(&mut self) {
        self.clock.advance(120_000);
        let now = self.clock_ms();
        runtime::runtime().block_on(self.integ.as_mut().unwrap().tick(now));
        integration::mirror::mirror_shared(&self.hub, &self.shared);
        self.cx.run_until_parked();
    }

    fn clock_ms(&self) -> i64 {
        fini_sync::Clock::now_ms(&*self.clock) as i64
    }

    /// The loop runs, and the account is at a turn whose question Gmail never answers.
    fn hang(&mut self, w: &World) {
        w.gmail.clear_requests();
        w.gmail.stall(Some("GET"), "/history", 1);
        self.clock.advance(120_000);
        let (mut integ, now) = (self.integ.take().unwrap(), self.clock_ms());
        self.hanging = Some(runtime::spawn(async move {
            loop {
                integ.tick(now).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }));
        let until = Instant::now() + Duration::from_secs(10);
        while w.gmail.count_prefix("GET", "/history") == 0 {
            assert!(Instant::now() < until, "the pass never asked");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn keys(&mut self, k: &str) {
        let mut c = VisualTestContext::from_window(self.window, &mut self.cx);
        c.simulate_keystrokes(k);
        c.run_until_parked();
    }

    fn shows(&self) -> bool {
        self.shared.borrow().mailbox.in_inbox(&ThreadId::new("t1"))
    }

    /// The list of waiting changes in the store.
    fn list(&self) -> Option<Vec<u8>> {
        self.store.get_state(&AccountId::new("me"), WAITING_KEY).unwrap()
    }

    /// The store's writer is busy until the answer is dropped.
    fn busy_disk(&self) -> std::sync::mpsc::Sender<()> {
        let (free, busy) = std::sync::mpsc::channel::<()>();
        let (began, begins) = std::sync::mpsc::channel();
        drop(self.store.writer().submit(move |_| {
            began.send(()).unwrap();
            let _ = busy.recv_timeout(Duration::from_secs(60));
            Ok(())
        }));
        begins.recv_timeout(Duration::from_secs(10)).unwrap();
        free
    }

    fn quit(self, how: Quit) {
        let Run { mut cx, shared, integ, hub, hanging, store, .. } = self;
        let data = store.paths().data_dir.clone();
        if how == Quit::Command {
            assert!(cx.update(fini_app::compose::quit::quit), "it quits");
            cx.run_until_parked();
        }
        if how == Quit::Crash {
            runtime::uninstall();
        }
        // GPUI's quit hooks run here, in every way Fini ends but a crash.
        cx.quit();
        if let Some(h) = hanging {
            h.abort();
            let _ = runtime::runtime().block_on(h);
        }
        runtime::uninstall();
        drop((cx, shared, integ, hub, store));
        // An account's turn stops at its next await, and the thread that writes the
        // list of waiting changes at its end: they have the store until then. With a
        // real quit they end with the process.
        let free = fini_platform::lock::WriterLock::acquire_within(&data, Duration::from_secs(10), || {}).unwrap();
        assert!(free.is_some(), "10 s after the quit something still holds the store");
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Quit {
    /// ⌘Q.
    Command,
    /// Log out or shut down: only the hook runs.
    LogOut,
    /// The process is gone and no hook ran.
    Crash,
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What the person did before the quit: `+` is a whole pass of the loop, `~` a
/// pass that hangs from there on, the rest are keys. Answers whether the mail is
/// in the inbox on screen at the quit, then at Gmail and on screen after the next
/// start.
fn after(steps: &[&'static str], how: Quit) -> (bool, bool, bool) {
    let w = world();
    let mut r = w.start();
    assert!(r.shows() && w.in_inbox(), "it begins in the inbox");
    for s in steps {
        match *s {
            "+" => r.pass(),
            "~" => r.hang(&w),
            k => r.keys(k),
        }
    }
    let seen = r.shows();
    if how == Quit::Crash {
        assert!(r.hub.finish_waiting(Instant::now() + Duration::from_secs(10)));
    }
    r.quit(how);
    w.gmail.with(|s| s.clear_scripts());
    let mut r = w.start();
    r.pass();
    let got = (seen, w.in_inbox(), r.shows());
    assert_eq!(r.list(), None, "nothing waits any more");
    r.quit(Quit::Command);
    got
}

#[test]
fn tri_24_a_change_right_before_a_quit_is_kept() {
    let cases: [(&[&'static str], bool); 8] = [
        (&["e"], false),
        (&["e", "+"], false),
        (&["~", "e"], false),
        (&["e", "u"], true),
        (&["e", "+", "u"], true),
        (&["e", "+", "u", "+"], true),
        (&["e", "+", "~", "u"], true),
        (&["~", "e", "u"], true),
    ];
    for how in [Quit::Command, Quit::LogOut, Quit::Crash] {
        for (steps, stays) in cases {
            assert_eq!(after(steps, how), (stays, stays, stays), "{steps:?}");
        }
    }
}

/// The list as it was before the hand-over is still in the store, and the mail
/// went back to the inbox elsewhere since: the Done is not made again.
#[test]
fn tri_24_a_change_the_outbox_took_is_not_made_again_at_the_next_start() {
    let w = world();
    let mut r = w.start();
    r.keys("e");
    until("the list is written", || r.list().is_some());
    let old = r.list().unwrap();
    r.pass();
    assert!(!w.in_inbox(), "Gmail has the Done");
    until("the list is empty", || r.list().is_none());
    r.store.put_state(&AccountId::new("me"), WAITING_KEY, &old).unwrap();
    r.quit(Quit::Crash);
    w.gmail.external_modify("m1", &["INBOX"], &[]);
    let mut r = w.start();
    r.pass();
    assert!(w.in_inbox() && r.shows(), "it stays where the person put it");
    // What is done now is newer than what was taken, and is kept.
    r.keys("e");
    r.quit(Quit::Command);
    let r = w.start();
    assert!(!w.in_inbox() && !r.shows());
    r.quit(Quit::Command);
}

/// 500 conversations selected, then E, while the disk is busy: the window goes on.
#[test]
fn tri_24_a_busy_disk_holds_up_no_press_and_a_quit_waits_for_it() {
    let w = world_of(500);
    let mut r = w.start();
    until("all mail is here", || {
        r.pass();
        r.shared.borrow().mailbox.in_inbox(&ThreadId::new("t1")) && r.hub.triage.lock().unwrap().inbox.messages().count() == 500
    });
    until("the disk is idle", || r.list().is_none());
    let free = r.busy_disk();
    let view = r.window.downcast::<MainView>().unwrap();
    let began = Instant::now();
    view.update(&mut r.cx, |v, win, cx| v.run("fini.select_all", None, win, cx)).unwrap();
    let selected = view.update(&mut r.cx, |v, _, _| v.model.selection.len()).unwrap();
    assert_eq!(selected, 500);
    let press = Instant::now();
    r.keys("e");
    let took = press.elapsed();
    let again = Instant::now();
    r.hub.keep_waiting();
    println!("select {:?}, E on 500 {took:?}, the list alone {:?}", press - began, again.elapsed());
    assert_eq!(r.list(), None, "the disk is still busy");
    // The disk is free again while the quit waits.
    let later = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        drop(free);
    });
    r.quit(Quit::Command);
    later.join().unwrap();
    let r = w.start();
    assert_eq!((1..=500).filter(|i| w.gmail.labels_of(&format!("m{i}")).contains("INBOX")).count(), 0);
    r.quit(Quit::Command);
}

/// The disk stays busy: the quit ends in its time, and doesn't ask.
#[test]
fn tri_24_a_quit_does_not_wait_for_a_disk_longer_than_its_time() {
    let w = world();
    let mut r = w.start();
    let free = r.busy_disk();
    r.keys("e");
    let (shared, results) = (r.shared.clone(), fini_app::compose::quit::Results::default());
    let began = Instant::now();
    r.cx.update(|cx| fini_app::compose::quit::before_quit(cx, &shared, &results, Duration::from_millis(400))).unwrap();
    let took = began.elapsed();
    assert!(took >= Duration::from_millis(400) && took < Duration::from_secs(4), "{took:?}");
    drop(free);
    r.quit(Quit::Command);
}

/// The Outbox's file and the store of the changes are both on a disk that does
/// not answer: one quit, one time for both (D236, D242).
#[test]
fn cmp_56_a_quit_has_one_time_for_the_outbox_and_the_changes() {
    let w = world();
    let mut r = w.start();
    let eng = fini_app::compose::engine(&r.shared);
    let gate = crate::outbox_beside::Gate::default();
    {
        let mut e = eng.borrow_mut();
        e.online = false;
        e.set_store(Box::new(gate.store(w.dir.path().join("outbox-2.json"))));
        e.recovered = true;
        let id = e.new_message(&AccountId::new("me"));
        let c = e.get_mut(id).unwrap();
        (c.to, c.subject, c.body) = ("kate@example.net".into(), "Lunch".into(), "Shall we meet at noon".into());
        gate.shut(true);
        e.hold(id, None).unwrap();
    }
    let free = r.busy_disk();
    r.keys("e");
    let (shared, results) = (r.shared.clone(), fini_app::compose::quit::Results::default());
    let began = Instant::now();
    r.cx.update(|cx| fini_app::compose::quit::before_quit(cx, &shared, &results, Duration::from_secs(2))).unwrap();
    let took = began.elapsed();
    // The Outbox's last save has half a second of its own at least.
    assert!(took >= Duration::from_secs(2) && took < Duration::from_millis(3_400), "{took:?}");
    gate.shut(false);
    drop((free, shared, results, eng));
    r.quit(Quit::Crash);
}

/// Sync is stuck handing a change to the outbox: the quit still keeps the open
/// draft on this Mac, ends in its time, and the Done stays in the list.
#[test]
fn tri_24_a_quit_keeps_its_drafts_and_its_time_when_sync_is_stuck_in_a_write() {
    let w = world();
    let mut r = w.start();
    r.keys("e");
    until("the list is written", || r.list().is_some());
    let eng = fini_app::compose::engine(&r.shared);
    {
        let mut e = eng.borrow_mut();
        e.online = false;
        let id = e.new_message(&AccountId::new("me"));
        let c = e.get_mut(id).unwrap();
        (c.to, c.subject, c.body) = ("kate@example.net".into(), "Lunch".into(), "Shall we meet at noon".into());
        e.edited(id);
    }
    let free = r.busy_disk();
    r.clock.advance(120_000);
    let (mut integ, now) = (r.integ.take().unwrap(), r.clock_ms());
    r.hanging = Some(runtime::spawn(async move { integ.tick(now).await }));
    let hub = r.hub.clone();
    until("the pass is in the write", || (0..20).all(|_| {
        std::thread::sleep(Duration::from_millis(1));
        hub.triage.try_lock().is_err()
    }));
    drop(hub);
    let (shared, results) = (r.shared.clone(), fini_app::compose::quit::Results::default());
    // The disk answers in the end, so that a quit without an end fails the test.
    let later = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        drop(free);
    });
    let began = Instant::now();
    r.cx.update(|cx| fini_app::compose::quit::before_quit(cx, &shared, &results, Duration::from_millis(400))).unwrap();
    let took = began.elapsed();
    let kept = std::fs::read_to_string(w.dir.path().join("drafts.json")).unwrap();
    assert!(kept.contains("Shall we meet at noon"), "the draft is on this Mac");
    assert!(took >= Duration::from_millis(400) && took < Duration::from_secs(4), "{took:?}");
    assert!(r.list().is_some(), "the Done is in the list");
    drop((shared, results, eng));
    later.join().unwrap();
    r.quit(Quit::Crash);
    let mut r = w.start();
    r.pass();
    assert!(!w.in_inbox() && !r.shows());
    r.quit(Quit::Command);
}

// ---- the sync side alone, over the in-memory store ----

struct Side {
    gmail: Arc<MockGmail>,
    store: Arc<MemorySyncStore>,
}

struct SideRun {
    integ: Integration,
    hub: Arc<integration::Hub>,
    clock: Arc<ManualClock>,
}

fn me() -> AccountId {
    AccountId::new("me")
}

impl Side {
    fn new(n: usize) -> Side {
        Side { gmail: world_of(n).gmail, store: Arc::new(MemorySyncStore::new()) }
    }

    fn start(&self, local_only: bool) -> SideRun {
        let (provider, auth, _) = google_account_on_mock(&self.gmail, "me", "pat@example.com");
        let mut account = Account::new(me(), "pat@example.com", ProviderKind::Gmail, Ownership::Mine);
        account.screener_on = false;
        if local_only {
            account.state_storage = fini_core::StateStorage::LocalOnly;
        }
        let clock = ManualClock::new(0);
        let mut integ = Integration::new(Triage::with_defaults());
        integ.add_account(AccountInfo::new(account, "Me", "account.1"), provider, self.store.clone(), auth, clock.clone());
        let hub = integ.hub.clone();
        SideRun { integ, hub, clock }
    }

    /// A start whose mail has loaded.
    fn loaded(&self, local_only: bool) -> SideRun {
        let mut r = self.start(local_only);
        (0..5).for_each(|_| r.pass());
        r
    }

    fn saved(&self, key: &str) -> Option<Vec<u8>> {
        self.store.saved_state(&me(), key).unwrap()
    }

    /// The conversations whose changes are in the list, oldest first.
    fn listed(&self) -> Vec<String> {
        let kept: Vec<Kept> = self.saved(WAITING_KEY).map(|b| serde_json::from_slice(&b).unwrap()).unwrap_or_default();
        kept.into_iter().flat_map(|k| k.ids).map(|m| m.0).collect()
    }

    fn in_inbox(&self, m: &str) -> bool {
        self.gmail.labels_of(m).contains("INBOX")
    }
}

impl SideRun {
    fn pass(&mut self) {
        self.clock.advance(400_000);
        let now = fini_sync::Clock::now_ms(&*self.clock) as i64;
        runtime::runtime().block_on(self.integ.tick(now));
    }

    fn done(&self, thread: &str) {
        let k = ThreadKey { account: me(), thread: ThreadId::new(thread) };
        self.hub.triage.lock().unwrap().act(TriageAction::Done, &[k], 1_000);
        self.hub.save_triage();
    }

    fn settle(&self) -> bool {
        self.hub.finish_waiting(Instant::now() + Duration::from_secs(10))
    }
}

/// The list holds ids and label names, and nothing of the mail.
#[test]
fn tri_24_the_list_holds_ids_and_labels_only() {
    let s = Side::new(1);
    let r = s.loaded(false);
    r.done("t1");
    assert!(r.settle());
    let list: serde_json::Value = serde_json::from_slice(&s.saved(WAITING_KEY).unwrap()).unwrap();
    let one = &list.as_array().unwrap()[0];
    let mut fields: Vec<_> = one.as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["add", "ids", "number", "remove"]);
    assert_eq!((&one["ids"], &one["remove"]), (&serde_json::json!(["m1"]), &serde_json::json!(["INBOX"])));
}

#[test]
fn tri_24_a_list_that_could_not_be_written_is_tried_again() {
    let s = Side::new(3);
    let r = s.loaded(false);
    let full: fini_sync::store::BeforeSave = Arc::new(|| Err("database or disk is full".into()));
    s.store.before_state_while(Some(full.clone()));
    r.done("t1");
    assert!(!r.settle());
    assert!(s.listed().is_empty());
    // With the next change.
    s.store.before_state_while(None);
    r.done("t2");
    until("both are written", || s.listed() == ["m1", "m2"]);
    // A write that panics is one that failed; the quit tries again.
    s.store.before_state_while(Some(Arc::new(|| panic!("the store stopped"))));
    r.done("t3");
    assert!(!r.settle());
    s.store.before_state_while(None);
    assert!(r.settle(), "at the quit");
    assert_eq!(s.listed(), ["m1", "m2", "m3"]);
}

/// Changes come faster than the disk takes them: one write at a time, and the
/// newest list is the one that stays.
#[test]
fn tri_24_the_newest_list_wins() {
    let s = Side::new(5);
    let r = s.loaded(false);
    let (free, busy) = std::sync::mpsc::channel::<()>();
    let (busy, writes) = (std::sync::Mutex::new(busy), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    let n = writes.clone();
    s.store.before_state_while(Some(Arc::new(move || {
        n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = busy.lock().unwrap().recv_timeout(Duration::from_secs(10));
        Ok(())
    })));
    r.done("t1");
    until("the first write has begun", || writes.load(std::sync::atomic::Ordering::SeqCst) == 1);
    ["t2", "t3", "t4", "t5"].iter().for_each(|t| r.done(t));
    assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 1, "one write at a time");
    drop(free);
    assert!(r.settle());
    assert_eq!(s.listed(), ["m1", "m2", "m3", "m4", "m5"]);
    assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// The account is removed while its list is being written: nothing lands in the
/// store after it was wiped.
#[test]
fn tri_24_no_list_is_written_for_an_account_that_was_removed() {
    let s = Side::new(1);
    let mut r = s.loaded(false);
    let (free, busy) = std::sync::mpsc::channel::<()>();
    let (began, begins) = std::sync::mpsc::channel::<()>();
    let (busy, began) = (std::sync::Mutex::new(busy), std::sync::Mutex::new(began));
    s.store.before_state_while(Some(Arc::new(move || {
        let _ = began.lock().unwrap().send(());
        let _ = busy.lock().unwrap().recv_timeout(Duration::from_secs(10));
        Ok(())
    })));
    r.done("t1");
    begins.recv_timeout(Duration::from_secs(10)).unwrap();
    r.hub.disconnect(me());
    r.integ.take_account_changes();
    s.store.wipe(&me());
    drop(free);
    assert!(r.settle());
    assert!(s.store.saved_keys(&me()).is_empty(), "{:?}", s.store.saved_keys(&me()));
    let t = r.hub.triage.lock().unwrap();
    assert!(t.queue.is_idle() && t.banners.is_empty(), "nothing waits for it: {:?}", t.banners);
}

#[test]
fn tri_24_a_list_that_cannot_be_read_is_kept_aside_and_the_start_goes_on() {
    for broken in [WAITING_KEY, TAKEN_KEY] {
        let s = Side::new(2);
        let mut r = s.loaded(false);
        r.done("t1");
        r.pass();
        r.done("t1");
        r.done("t2");
        assert!(r.settle());
        drop(r);
        s.store.save_state(&me(), broken, Some(b"{not a list")).unwrap();
        let mut r = s.loaded(false);
        let keys = s.store.saved_keys(&me());
        assert!(keys.iter().any(|k| k.starts_with("triage.state.unreadable.") && k.ends_with(WAITING_KEY)), "{broken}: {keys:?}");
        assert!(s.in_inbox("m2"), "{broken}: the list is not used");
        // A change made now is saved and handed over as ever.
        r.done("t2");
        assert!(r.settle());
        assert_eq!(s.listed(), ["m2"]);
        r.pass();
        assert!(!s.in_inbox("m2"), "{broken}");
    }
}

/// Mail the store does not have, gone since or another account's, is left out.
#[test]
fn tri_24_a_list_that_names_other_mail_changes_only_what_is_here() {
    let s = Side::new(2);
    drop(s.loaded(false));
    let kept = |number, ids: &[&str]| Kept { number, ids: ids.iter().map(|m| (*m).into()).collect(), add: vec![], remove: vec!["INBOX".into()] };
    let list = serde_json::to_vec(&[kept(900, &["gone"]), kept(901, &["other", "m1"])]).unwrap();
    s.store.save_state(&me(), WAITING_KEY, Some(&list)).unwrap();
    s.gmail.clear_requests();
    let mut r = s.loaded(false);
    assert!(!s.in_inbox("m1") && s.in_inbox("m2"));
    let asked = format!("{:?}", s.gmail.requests());
    assert!(!asked.contains("gone") && !asked.contains("other"), "{asked}");
    r.pass();
    assert!(s.listed().is_empty());
}

/// The account became Local only before the start: its own labels go to Gmail,
/// Fini's stay here (D207).
#[test]
fn tri_47_a_kept_change_brings_no_fini_label_to_a_local_only_account() {
    let s = Side::new(1);
    drop(s.loaded(false));
    s.gmail.clear_requests();
    let list = serde_json::to_vec(&[Kept { number: 900, ids: vec!["m1".into()], add: vec!["Fini/Muted".into()], remove: vec!["INBOX".into()] }]).unwrap();
    s.store.save_state(&me(), WAITING_KEY, Some(&list)).unwrap();
    let r = s.loaded(true);
    assert!(!s.in_inbox("m1"));
    assert!(!format!("{:?}", s.gmail.requests()).contains("Fini/"), "no request names a label of Fini's");
    let k = MessageKey { account: me(), message: "m1".into() };
    assert!(r.hub.triage.lock().unwrap().inbox.message(&k).unwrap().labels.contains(&Label::Muted), "it is kept here");
}

/// The outbox can't take a change: it waits, is kept by a quit, and is made later.
#[test]
fn tri_24_a_change_the_outbox_could_not_take_waits() {
    let s = Side::new(1);
    let mut r = s.loaded(false);
    s.store.fail_pushes(true);
    r.done("t1");
    r.pass();
    assert!(s.in_inbox("m1") && r.settle());
    assert_eq!(s.listed(), ["m1"]);
    drop(r);
    s.store.fail_pushes(false);
    s.loaded(false);
    assert!(!s.in_inbox("m1"));
}

/// The store can't be read at the start: what is done meanwhile waits for the
/// older changes in the list, and comes after them.
#[test]
fn tri_24_no_change_overtakes_a_list_that_is_read_late() {
    let s = Side::new(2);
    let r = s.loaded(false);
    r.done("t1");
    r.done("t2");
    assert!(r.settle());
    drop(r);
    s.store.fail_state_reads(true);
    let mut r = s.loaded(false);
    assert!(s.in_inbox("m1") && s.in_inbox("m2"));
    r.done("t1");
    r.hub.triage.lock().unwrap().undo(1_000).expect("the Done is undone");
    r.hub.save_triage();
    r.pass();
    s.store.fail_state_reads(false);
    (0..3).for_each(|_| r.pass());
    assert!(s.in_inbox("m1"), "the Undo is the newest");
    assert!(!s.in_inbox("m2"));
}

/// Connecting an account again while a change waits: it waits once.
#[test]
fn tri_24_an_account_connected_again_has_its_changes_once() {
    let s = Side::new(1);
    let mut r = s.loaded(false);
    r.done("t1");
    assert!(r.settle());
    let (provider, auth, _) = google_account_on_mock(&s.gmail, "me", "pat@example.com");
    let account = Account::new(me(), "pat@example.com", ProviderKind::Gmail, Ownership::Mine);
    r.integ.add_account(AccountInfo::new(account, "Me", "account.1"), provider, s.store.clone(), auth, r.clock.clone());
    assert_eq!(r.hub.triage.lock().unwrap().queue.to_keep(&me()).len(), 1);
    (0..3).for_each(|_| r.pass());
    assert!(!s.in_inbox("m1") && r.settle() && s.listed().is_empty());
}
