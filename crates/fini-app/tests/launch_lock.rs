//! A start while another process still holds `writer.lock`: a Fini that is
//! ending, or a `fini-sendd` run (14 "Hand-over").
//!
//! Its own test binary: these tests change this process's environment.

use fini_app::compose::engine::ComposeEngine;
use fini_app::compose::store::{JsonFileStore, SendState, SendStore, Snapshot, StoredSend};
use fini_app::integration::engine::notification_id;
use fini_app::integration::{runtime, Hub};
use fini_app::launch::handover::{self, Line, Waiting};
use fini_app::launch::{self, links, Launch, MailSource};
use fini_app::state::layout::WindowKind;
use fini_app::views::main::model::SharedRef;
use fini_app::views::main::MainView;
use fini_core::AccountId;
use fini_platform::fake::FakePlatform;
use fini_platform::lock::WriterLock;
use fini_platform::PlatformServices;
use gpui::{AnyWindowHandle, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

/// One support directory, with the first Fini's hold on it.
struct Mac {
    dir: tempfile::TempDir,
    first: Option<WriterLock>,
    platform: FakePlatform,
    started: Rc<RefCell<Option<SharedRef>>>,
    syncs: Rc<RefCell<Option<(Arc<Hub>, Vec<AccountId>)>>>,
    _env: MutexGuard<'static, ()>,
}

static ENV: Mutex<()> = Mutex::new(());

fn mac() -> Mac {
    let env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", dir.path());
    std::env::set_var("FINI_SUPPORT_DIR", dir.path());
    fini_app::design_capture::settings("inbox", false).save(dir.path()).unwrap();
    let first = WriterLock::try_acquire(dir.path()).unwrap();
    assert!(first.is_some());
    Mac { dir, first, platform: FakePlatform::default(), started: Rc::default(), syncs: Rc::default(), _env: env }
}

/// What a Fini that just started syncs, for [`Mac`] to end.
fn syncing(shared: &SharedRef) -> Option<(Arc<Hub>, Vec<AccountId>)> {
    let accounts = shared.borrow().settings.accounts.iter().map(|a| a.account_id()).collect();
    runtime::hub().map(|hub| (hub, accounts))
}

impl Drop for Mac {
    /// A Fini that started syncs until the process ends, and would make its folder anew.
    /// Without accounts it writes nothing more, and the folder can go.
    fn drop(&mut self) {
        let Some((hub, accounts)) = self.syncs.take() else { return };
        for a in &accounts {
            hub.disconnect(a.clone());
        }
        for a in &accounts {
            runtime::runtime().block_on(hub.let_go(a, Duration::from_secs(20)));
        }
    }
}

impl Mac {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The second Fini starts, as main.rs does it, with mail from no network.
    fn start(&self, cx: &mut TestAppContext) {
        let (dir, started, syncs) = (self.dir.path().to_path_buf(), self.started.clone(), self.syncs.clone());
        cx.update(|cx| {
            handover::when_free_on(cx, &self.platform, dir.clone(), move |cx, lock| {
                let mail = MailSource::Offline(fini_app::design_capture::mail("inbox"));
                let s = launch::start(cx, Launch { lock, dir: dir.clone(), mail, clock: Some(fini_app::design_capture::CLOCK) });
                // Provider calls stay queued: their answers come from another
                // thread, which GPUI's test scheduler does not take.
                fini_app::views::compose::set_driver(Rc::new(|_| {}));
                fini_app::app::open_windows(cx, &s.shared, &dir);
                *syncs.borrow_mut() = syncing(&s.shared);
                *started.borrow_mut() = Some(s.shared);
            })
        });
        cx.run_until_parked();
    }

    fn first_ends(&mut self, cx: &mut TestAppContext) {
        drop(self.first.take());
        wait(cx, Duration::from_millis(100));
    }

    fn has_started(&self) -> bool {
        self.started.borrow().is_some()
    }

    fn shared(&self) -> SharedRef {
        self.started.borrow().clone().expect("started")
    }

    /// Every file: its path, its bytes and when it was written.
    fn files(&self) -> Vec<(PathBuf, Vec<u8>, SystemTime)> {
        fn walk(at: &Path, out: &mut Vec<(PathBuf, Vec<u8>, SystemTime)>) {
            for e in std::fs::read_dir(at).unwrap() {
                let e = e.unwrap();
                if e.path().is_dir() {
                    out.push((e.path(), vec![], SystemTime::UNIX_EPOCH));
                    walk(&e.path(), out);
                } else {
                    out.push((e.path(), std::fs::read(e.path()).unwrap(), e.metadata().unwrap().modified().unwrap()));
                }
            }
        }
        let mut out = vec![];
        walk(self.dir.path(), &mut out);
        out.sort();
        out
    }
}

fn wait(cx: &mut TestAppContext, d: Duration) {
    cx.executor().advance_clock(d);
    cx.run_until_parked();
}

fn line(cx: &mut TestAppContext) -> Option<AnyWindowHandle> {
    let all: Vec<_> = cx.windows().into_iter().filter(|w| w.downcast::<Line>().is_some()).collect();
    assert!(all.len() < 2);
    all.first().copied()
}

fn mail_windows(cx: &mut TestAppContext, kind: WindowKind) -> Vec<gpui::WindowHandle<MainView>> {
    let all: Vec<_> = cx.windows().into_iter().filter_map(|w| w.downcast::<MainView>()).collect();
    all.into_iter().filter(|w| w.read_with(cx, |v, _| v.model.kind == kind).unwrap()).collect()
}

fn over(cx: &mut TestAppContext) {
    runtime::uninstall();
    cx.quit();
}

fn on_its_way() -> StoredSend {
    StoredSend {
        key: "k".into(),
        account: "deverge".into(),
        draft: None,
        thread: None,
        rfc822: b"Subject: Plans\r\n\r\nHello".to_vec().into(),
        release_at_ms: 0,
        state: SendState::Sending,
        done_thread: None,
        snapshot: Snapshot { to: "kate@example.net".into(), subject: "Plans".into(), ..Default::default() },
        attempts: 0,
        next_try_ms: 0,
        draft_gone: false,
        send_anyway: false,
        seen: Default::default(),
        unsure_since_ms: None,
        was: None,
    }
}

#[gpui::test]
fn plt_25_a_start_with_the_lock_free_does_not_wait(cx: &mut TestAppContext) {
    let mut m = mac();
    drop(m.first.take());
    m.start(cx);
    assert!(m.has_started(), "in the same moment");
    assert_eq!(mail_windows(cx, WindowKind::Viewer).len(), 1);
    assert!(WriterLock::try_acquire(m.dir.path()).unwrap().is_none(), "and it keeps the lock");
    over(cx);
}

/// What could not be read of settings.json is said from the first window on (D257), and
/// one that can't be opened is not a first launch.
fn a_start_says_it(cx: &mut TestAppContext, closed: bool) {
    use fini_app::settings::unread::{CLOSED, PART};
    use std::os::unix::fs::PermissionsExt;
    let mut m = mac();
    drop(m.first.take());
    let file = m.path("settings.json");
    let whole = std::fs::read_to_string(&file).unwrap();
    if closed {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    } else {
        std::fs::write(&file, &whole[..whole.len() / 2]).unwrap();
    }
    let lock = WriterLock::try_acquire(m.dir.path()).unwrap().unwrap();
    let (dir, mail) = (m.dir.path().to_path_buf(), MailSource::Offline(fini_app::design_capture::mail("inbox")));
    let first_launch = cx.update(|cx| {
        let s = launch::start(cx, Launch { lock, dir: dir.clone(), mail, clock: Some(fini_app::design_capture::CLOCK) });
        fini_app::views::compose::set_driver(Rc::new(|_| {}));
        fini_app::app::open_windows(cx, &s.shared, &dir);
        *m.syncs.borrow_mut() = syncing(&s.shared);
        s.first_launch
    });
    cx.run_until_parked();
    assert!(!first_launch);
    let said = mail_windows(cx, WindowKind::Viewer)[0].read_with(cx, |v, _| v.model.banners()).unwrap();
    let said: Vec<String> = said.into_iter().map(|b| b.text).filter(|t| t.contains("settings")).collect();
    assert_eq!(said, [if closed { CLOSED } else { PART }]);
    assert_eq!(m.path("settings.unreadable-1.json").exists(), !closed);
    over(cx);
}

#[gpui::test]
fn set_04_a_start_says_that_it_cannot_open_the_settings(cx: &mut TestAppContext) {
    a_start_says_it(cx, true);
}

#[gpui::test]
fn set_04_a_start_says_that_a_part_of_the_settings_is_damaged(cx: &mut TestAppContext) {
    a_start_says_it(cx, false);
}

#[gpui::test]
fn plt_25_a_start_waits_for_the_lock_and_says_so_after_6_s(cx: &mut TestAppContext) {
    let mut m = mac();
    m.start(cx);
    wait(cx, Duration::from_millis(5_900));
    assert!(cx.windows().is_empty() && !m.has_started(), "a few seconds pass in silence");
    wait(cx, Duration::from_millis(200));
    assert!(line(cx).is_some(), "then a small window says why");
    // A Dock click opens nothing meanwhile.
    cx.update(fini_app::app::reopen_main);
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert!(!m.has_started());

    m.first_ends(cx);
    assert!(m.has_started());
    assert!(line(cx).is_none(), "the small window is gone");
    assert_eq!(mail_windows(cx, WindowKind::Viewer).len(), 1, "one viewer, which is what the Dock click asked for");
    assert_eq!(m.shared().borrow().settings.accounts.len(), 3);
    assert!(!cx.update(|cx| cx.has_global::<Waiting>()));
    over(cx);
}

/// A second Fini opened by hand beside a running one.
#[gpui::test]
fn plt_25_a_holder_that_does_not_let_go_is_waited_for(cx: &mut TestAppContext) {
    let mut m = mac();
    let before = m.files();
    m.start(cx);
    for _ in 0..60 {
        wait(cx, Duration::from_secs(10));
    }
    assert!(line(cx).is_some() && cx.windows().len() == 1 && !m.has_started(), "the line, and nothing more");
    assert_eq!(m.files(), before);
    m.first_ends(cx);
    assert!(m.has_started(), "after 10 minutes too");
    over(cx);
}

/// The reason on screen, as the last frame has it.
#[cfg(unix)]
fn reason_shown(cx: &mut TestAppContext) -> bool {
    let w = line(cx).expect("the small window");
    VisualTestContext::from_window(w, cx).debug_bounds("waiting-reason").is_some()
}

/// No rights on the folder: nobody holds the lock, so Fini must not say so.
#[cfg(unix)]
#[gpui::test]
fn plt_25_a_folder_that_cannot_be_opened_is_said_at_once_and_tried_again(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let rights = |m: &Mac, mode| std::fs::set_permissions(m.dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
    let failure = |cx: &mut TestAppContext| cx.update(|cx| cx.global::<Waiting>().failure.clone());
    let mut m = mac();
    drop(m.first.take());
    std::fs::remove_file(m.path("writer.lock")).unwrap();
    rights(&m, 0o500);
    let before = m.files();
    m.start(cx);
    wait(cx, Duration::from_millis(100));
    assert_eq!(failure(cx).as_deref(), Some("Permission denied"), "the system's own words");
    assert!(reason_shown(cx), "at once, not after 6 s");
    wait(cx, Duration::from_secs(60));
    assert!(!m.has_started() && cx.windows().len() == 1);
    assert_eq!(m.files(), before);

    // Repaired, but now another Fini has the lock: the usual line.
    rights(&m, 0o700);
    m.first = WriterLock::try_acquire(m.dir.path()).unwrap();
    wait(cx, Duration::from_millis(100));
    assert_eq!(failure(cx), None);
    assert!(!reason_shown(cx) && !m.has_started());

    // Broken again, then repaired for good: it starts.
    drop(m.first.take());
    std::fs::remove_file(m.path("writer.lock")).unwrap();
    rights(&m, 0o500);
    wait(cx, Duration::from_millis(100));
    assert!(reason_shown(cx) && !m.has_started());
    rights(&m, 0o700);
    wait(cx, Duration::from_millis(100));
    assert!(m.has_started() && line(cx).is_none());
    assert_eq!(mail_windows(cx, WindowKind::Viewer).len(), 1);
    over(cx);
}

/// ⌘Q before and after the line shows, and closing its window.
#[gpui::test]
fn plt_25_ending_a_fini_that_waits_writes_nothing(cx: &mut TestAppContext) {
    for how in ["cmd-q", "cmd-w", "close", "menu, before the line"] {
        let mut m = mac();
        JsonFileStore::new(m.path("outbox-2.json")).save(&[on_its_way()]).unwrap();
        for name in ["drafts.json", "windows.json"] {
            std::fs::write(m.path(name), "{}").unwrap();
        }
        let before = m.files();
        let mut cx = TestAppContext::build(gpui::TestDispatcher::new(0), None);
        m.start(&mut cx);
        if how == "menu, before the line" {
            wait(&mut cx, Duration::from_secs(1));
            cx.update(|cx| cx.dispatch_action(&handover::Quit));
        } else {
            wait(&mut cx, Duration::from_secs(7));
            let w = line(&mut cx).unwrap();
            let mut v = VisualTestContext::from_window(w, &mut cx);
            if how == "close" {
                assert!(v.simulate_close());
            } else {
                v.simulate_keystrokes(how);
            }
        }
        cx.run_until_parked();
        // The lock comes free while macOS ends the second Fini.
        m.first_ends(&mut cx);
        wait(&mut cx, Duration::from_secs(1));
        assert!(!m.has_started(), "{how}: it starts nothing any more");
        cx.quit();
        assert!(m.files() == before, "{how}: every file is as the first Fini left it");
    }
    let _ = cx;
}

/// The first Fini's last message goes out while the second one waits.
#[gpui::test]
fn plt_25_a_message_sent_during_the_wait_does_not_come_back(cx: &mut TestAppContext) {
    for sent in [true, false] {
        let mut m = mac();
        let outbox = JsonFileStore::new(m.path("outbox-2.json"));
        outbox.save(&[on_its_way()]).unwrap();
        let mut cx = TestAppContext::build(gpui::TestDispatcher::new(0), None);
        m.start(&mut cx);
        wait(&mut cx, Duration::from_secs(3));
        if sent {
            outbox.save(&[]).unwrap();
        }
        m.first_ends(&mut cx);
        let shared = m.shared();
        let eng = fini_app::compose::engine(&shared);
        fini_app::compose::tick_engine(&shared, &eng);
        let left: Vec<_> = eng.borrow().sends.iter().map(|s| s.key.clone()).collect();
        if sent {
            assert!(left.is_empty(), "neither shown as waiting nor sent again");
            assert!(outbox.load().sends.is_empty(), "nor written back");
        } else {
            // The same start does take up what the first one left unsent.
            assert_eq!(left, ["k"]);
        }
        over(&mut cx);
    }
    let _ = cx;
}

/// The first Fini writes `drafts.json` while the second one waits.
#[gpui::test]
fn plt_25_a_draft_kept_during_the_wait_is_opened_by_the_second_fini(cx: &mut TestAppContext) {
    let mut m = mac();
    m.start(cx);
    wait(cx, Duration::from_secs(3));
    let mut first = ComposeEngine::default();
    first.keep_drafts_in(m.path("drafts.json"));
    let id = first.new_message(&fini_core::ids::AccountId::new("deverge"));
    let c = first.get_mut(id).unwrap();
    c.to = "kate@example.net".into();
    c.subject = "Plans".into();
    c.body = "First words and the last".into();
    c.touch(0);
    first.keep_unsaved().unwrap();
    assert!(m.path("drafts.json").exists());

    m.first_ends(cx);
    let eng = fini_app::compose::engine(&m.shared());
    let texts: Vec<_> = eng.borrow().composers.values().map(|c| c.body.clone()).collect();
    assert_eq!(texts, ["First words and the last"]);
    assert_eq!(mail_windows(cx, WindowKind::Compose).len(), 1, "in a window of its own");
    assert!(eng.borrow().sends.is_empty(), "and nothing is sent");
    over(cx);
}

/// macOS delivers the link that starts Fini before there is a window or an
/// account. It opens after the start, also when that first waits for the lock.
#[gpui::test]
fn plt_10_a_link_that_comes_during_the_start_opens_after_it(cx: &mut TestAppContext) {
    for waits in [false, true] {
        let mut m = mac();
        if !waits {
            drop(m.first.take());
        }
        let mut cx = TestAppContext::build(gpui::TestDispatcher::new(0), None);
        let (mut receive, queue) = links::receiver();
        receive(vec!["mailto:ana@x.example?subject=Hi".into()]);
        cx.update(|cx| links::watch(cx, queue));
        m.start(&mut cx);
        if waits {
            wait(&mut cx, Duration::from_secs(1));
            assert!(cx.windows().is_empty(), "nothing opens while the first Fini has the lock");
            m.first_ends(&mut cx);
        }
        // Accounts come from the sync worker, in real time.
        let began = std::time::Instant::now();
        while mail_windows(&mut cx, WindowKind::Compose).is_empty() {
            assert!(began.elapsed() < Duration::from_secs(120), "no compose window came");
            std::thread::sleep(Duration::from_millis(20));
            wait(&mut cx, Duration::from_millis(50));
        }
        wait(&mut cx, Duration::from_secs(1));
        assert_eq!(mail_windows(&mut cx, WindowKind::Viewer).len(), 1, "one main window");
        let compose = mail_windows(&mut cx, WindowKind::Compose);
        assert_eq!(compose.len(), 1);
        assert_eq!(cx.update(|cx| cx.active_window()), Some(compose[0].into()), "in front of it");
        let eng = fini_app::compose::engine(&m.shared());
        let drafts: Vec<_> = eng.borrow().composers.values().map(|c| (c.to.clone(), c.subject.clone(), c.from.is_empty())).collect();
        assert_eq!(drafts, [("ana@x.example".to_string(), "Hi".to_string(), false)]);
        over(&mut cx);
    }
    let _ = cx;
}

/// ⌘Q on a Fini that waits: its links open nowhere, and nothing is written.
#[gpui::test]
fn plt_10_a_waiting_fini_that_is_quit_opens_no_link(cx: &mut TestAppContext) {
    let mut m = mac();
    let (mut receive, queue) = links::receiver();
    cx.update(|cx| links::watch(cx, queue));
    m.start(cx);
    let before = m.files();
    receive(vec!["mailto:ana@x.example".into()]);
    wait(cx, Duration::from_secs(1));
    cx.update(|cx| cx.dispatch_action(&handover::Quit));
    cx.run_until_parked();
    receive(vec!["mailto:ben@x.example".into()]);
    m.first_ends(cx);
    wait(cx, Duration::from_secs(1));
    assert!(!m.has_started() && cx.windows().is_empty());
    cx.quit();
    assert!(m.files() == before);
}

#[gpui::test]
fn set_28_an_invite_banner_clicked_during_the_wait_opens_its_mail_after_the_start(cx: &mut TestAppContext) {
    let mut m = mac();
    let key = fini_triage::ThreadKey { account: "deverge".into(), thread: "t-xero".into() };
    let n = fini_platform::UserNotification { id: ["fini-invite", "deverge", "t-xero", "uid", ""].join("\u{1f}"), title: "Xero".into(), subtitle: None, body: "Re".into(), sound: None, actions: vec![], note: None };
    m.platform.post_notification(&n).unwrap();
    m.start(cx);
    wait(cx, Duration::from_secs(1));
    assert!(m.platform.click_notification(&n.id));
    wait(cx, Duration::from_secs(1));
    assert!(cx.windows().is_empty(), "not early");
    m.first_ends(cx);
    // The click is looked at first with, as a rule, no mail there.
    wait(cx, Duration::from_millis(500));
    // The sync worker takes real time, and this app's clock stands still
    // meanwhile: a busy Mac does not use up the time a click is kept.
    let hub = runtime::hub().unwrap();
    let there = || hub.triage.lock().unwrap().inbox.thread(&key).is_some();
    let began = std::time::Instant::now();
    while !there() {
        assert!(began.elapsed() < Duration::from_secs(120), "no mail came");
        std::thread::sleep(Duration::from_millis(20));
    }
    wait(cx, Duration::from_secs(1));
    let open = mail_windows(cx, WindowKind::Viewer)[0].read_with(cx, |v, _| v.model.focused_thread()).unwrap();
    assert_eq!(open, Some(key.thread));
    over(cx);
}

#[gpui::test]
fn tri_42_a_notification_clicked_during_the_wait_opens_its_mail_after_the_start(cx: &mut TestAppContext) {
    let mut m = mac();
    let key = fini_triage::ThreadKey { account: "deverge".into(), thread: "t-xero".into() };
    let n = fini_platform::UserNotification { id: notification_id(&key), title: "Xero".into(), subtitle: None, body: "Re".into(), sound: None, actions: vec![], note: None };
    m.platform.post_notification(&n).unwrap();
    m.start(cx);
    wait(cx, Duration::from_secs(1));
    assert!(m.platform.click_notification(&n.id));
    wait(cx, Duration::from_secs(1));
    assert!(cx.windows().is_empty(), "not early");
    m.first_ends(cx);
    // The click is looked at first with, as a rule, no mail there.
    wait(cx, Duration::from_millis(500));
    // The sync worker takes real time, and this app's clock stands still
    // meanwhile: a busy Mac does not use up the time a click is kept.
    let hub = runtime::hub().unwrap();
    let there = || hub.triage.lock().unwrap().inbox.thread(&key).is_some();
    let began = std::time::Instant::now();
    while !there() {
        assert!(began.elapsed() < Duration::from_secs(120), "no mail came");
        std::thread::sleep(Duration::from_millis(20));
    }
    wait(cx, Duration::from_secs(1));
    let open = mail_windows(cx, WindowKind::Viewer)[0].read_with(cx, |v, _| v.model.focused_thread()).unwrap();
    assert_eq!(open, Some(key.thread));
    over(cx);
}

/// Both files are damaged: the banner shows the last line, the Outbox's.
#[gpui::test]
fn cmp_31_a_start_says_that_the_outbox_could_not_be_read(cx: &mut TestAppContext) {
    let mut m = mac();
    drop(m.first.take());
    for name in ["drafts.json", "outbox-2.json"] {
        std::fs::write(m.path(name), "{ not json").unwrap();
    }
    m.start(cx);
    let shared = m.shared();
    let said = shared.borrow().mailbox.notices.clone();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[1].starts_with("Fini could not read its Outbox. The file was set aside, not deleted."), "{said:?}");
    over(cx);
}

/// A second start while the first Fini still finishes a removal: it touches
/// nothing until it has the lock. Then the texts are gone before a window
/// could send them, and the message that was on its way is said.
#[gpui::test]
fn sec_29_a_start_beside_a_clean_up_waits_for_the_lock(cx: &mut TestAppContext) {
    let mut m = mac();
    let mut s = fini_app::settings::Settings::load(m.dir.path());
    let address = s.remove_account("deverge").expect("in the fixture").address;
    s.save(m.dir.path()).unwrap();
    JsonFileStore::new(m.path("outbox-2.json")).save(&[on_its_way()]).unwrap();
    let before = m.files();
    m.start(cx);
    wait(cx, Duration::from_secs(20));
    assert!(!m.has_started());
    assert_eq!(m.files(), before, "the first one's files are left alone");

    m.first_ends(cx);
    assert!(m.has_started());
    assert!(JsonFileStore::new(m.path("outbox-2.json")).load().sends.is_empty(), "gone, and not sent");
    let line = format!("Fini could not confirm that a message from {address} was sent. Check Sent in Gmail.");
    assert!(m.shared().borrow().mailbox.notices.contains(&line));
    let s = fini_app::settings::Settings::load(m.dir.path());
    assert_eq!((s.removing.len(), s.removing[0].unconfirmed), (1, true), "kept until it is read");
    assert!(s.account("deverge").is_none() && s.accounts.len() == 2);
    over(cx);
}
