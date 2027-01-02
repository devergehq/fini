//! Start Again (decisions.md D271). Made-up mail and local mocks only.

use super::outbox_beside::{rig, Rig};
use fini_app::compose::store::{JsonFileStore, SendState, SendStore, StoredSend, UNSURE_WAIT_MS};
use std::time::{Duration, Instant};

/// One message in each state that the Outbox can have at a start, none with an answer yet.
fn full() -> (Rig, Vec<StoredSend>) {
    let r = rig();
    for words in ["held", "queued", "old", "unsure"] {
        r.send(r.written(words));
    }
    {
        let mut e = r.env.eng.borrow_mut();
        let now = e.now();
        let of = |words: &str| e.sends.iter().position(|s| s.snapshot.subject == words).unwrap();
        let (queued, old, unsure) = (of("queued"), of("old"), of("unsure"));
        let x = || SendState::Queued { error: "x".into() };
        (e.sends[queued].state, e.sends[queued].attempts, e.sends[queued].next_try_ms) = (x(), 1, now + 600_000);
        e.sends[old].state = SendState::Overdue;
        (e.sends[unsure].state, e.sends[unsure].unsure_since_ms) = (x(), Some(1));
        e.persist();
    }
    r.go();
    let was = r.env.eng.borrow().sends.clone();
    assert_eq!((was.len(), in_file(&r).len()), (4, 4));
    (r, was)
}

fn in_file(r: &Rig) -> Vec<StoredSend> {
    JsonFileStore::new(r.outbox()).load().sends
}

/// What the file says, also if it is marked as out of date: then nobody may read it.
fn words(p: &std::path::Path) -> Vec<u8> {
    use std::os::unix::fs::PermissionsExt;
    let was = p.metadata().unwrap().permissions();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).unwrap();
    let words = std::fs::read(p).unwrap();
    std::fs::set_permissions(p, was).unwrap();
    words
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

/// Every message asks, in the file too, and none goes by itself, however long it waits.
#[test]
fn cmp_40_start_again_makes_every_message_ask() {
    let (r, _) = full();
    let held = r.env.eng.borrow().held_keys();
    assert_eq!(r.env.eng.borrow_mut().all_ask(soon()), Ok(held));
    for s in r.env.eng.borrow().sends.iter().chain(&in_file(&r)) {
        assert!(s.asks_if_sent(), "{}", s.snapshot.subject);
        assert!(r.env.eng.borrow().outbox_status(s).starts_with("May already have been sent."), "{}", s.snapshot.subject);
    }
    assert_eq!(in_file(&r).len(), 4);
    r.env.advance(3_600_000);
    r.go();
    assert_eq!(r.sent(), 0);
    // The next start asks about them all too.
    r.env.eng.borrow_mut().recover();
    r.go();
    assert!(r.sent() == 0 && in_file(&r).iter().all(StoredSend::asks_if_sent));
}

/// *Send now* sends one, and not before a look in Sent can tell.
#[test]
fn cmp_40_send_now_after_start_again_looks_in_sent() {
    let (r, _) = full();
    r.env.eng.borrow_mut().all_ask(soon()).unwrap();
    let key = r.env.eng.borrow().sends.iter().find(|s| s.snapshot.subject == "held").unwrap().key.clone();
    r.env.eng.borrow_mut().overdue(&key, "send_now");
    r.go();
    assert_eq!(r.sent(), 0, "too early to tell");
    r.env.advance(UNSURE_WAIT_MS);
    r.go();
    assert_eq!(r.sent(), 1);
    assert_eq!(r.env.eng.borrow().sends.len(), 3, "the others still wait");
}

/// The file can't be written: nothing has changed, in memory and in the file.
#[test]
fn cmp_40_start_again_stops_when_the_outbox_cannot_be_saved() {
    let (r, was) = full();
    let file = std::fs::read(r.outbox()).unwrap();
    r.outbox_blocked(true);
    assert!(r.env.eng.borrow_mut().all_ask(soon()).is_err());
    assert_eq!(r.env.eng.borrow().sends, was);
    assert_eq!(words(&r.outbox()), file);
    // The disk works again: what is saved next is what was there before.
    r.outbox_blocked(false);
    r.env.eng.borrow_mut().persist();
    r.go();
    assert_eq!(in_file(&r).iter().filter(|s| s.asks_if_sent()).count(), 0);
}

/// An empty Outbox is saved too: the file may have messages that this run could not read.
#[test]
fn cmp_40_start_again_with_an_empty_outbox() {
    let r = rig();
    assert_eq!(r.env.eng.borrow_mut().all_ask(soon()), Ok(vec![]));
    // A file that can be neither read nor set aside.
    let _ = std::fs::remove_file(r.outbox());
    std::fs::create_dir(r.outbox()).unwrap();
    r.env.eng.borrow_mut().set_store(Box::new(JsonFileStore::new(r.outbox())));
    assert!(r.env.eng.borrow().sends.is_empty());
    assert!(r.env.eng.borrow_mut().all_ask(soon()).is_err());
}

/// A new Mac: Fini's folders came along, and the Keychain is empty. Google is a local mock.
mod new_mac {
    use fini_app::accounts::opening::{self, Place, TEXT, TITLE};
    use fini_app::accounts::{self, AddAccount, Connector, NoConnector};
    use fini_app::app;
    use fini_app::attachments::desktop::Desktop;
    use fini_app::compose::store::{JsonFileStore, SendState, SendStore};
    use fini_app::integration::engine::{Cmd, Integration, RecordingNotifier};
    use fini_app::integration::runtime;
    use fini_app::keymap::{Keymap, Platform, Preset};
    use fini_app::settings::Settings;
    use fini_app::state::fixture::Builder;
    use fini_app::state::layout::WindowKind;
    use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
    use fini_app::views::main::MainView;
    use fini_app::views::settings as sv;
    use fini_core::secret::{MemorySecretStore, SecretKey, SecretStoreError, SecretValue};
    use fini_core::SecretStore;
    use fini_platform::lock::WriterLock;
    use fini_provider::{AccountId, ProviderKind};
    use fini_store::{Store, StorePaths};
    use fini_sync::test_support::{MockGmail, MOCK_CLIENT_ID, MOCK_CLIENT_SECRET};
    use fini_sync::{BrowserOpener, GoogleOrigin, ManualClock, SyncStore};
    use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const NOW: i64 = 1_765_400_000_000;

    struct Allow;

    #[async_trait::async_trait]
    impl BrowserOpener for Allow {
        async fn open(&self, url: &url::Url) {
            let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::limited(3)).build().unwrap();
            let _ = c.get(url.clone()).send().await;
        }
    }

    /// This Mac's default browser, in which the person allows the same.
    struct Browser;

    impl Desktop for Browser {
        fn open(&self, _: &std::path::Path) -> Result<(), String> {
            Ok(())
        }
        fn open_url(&self, url: &str) {
            let url = url::Url::parse(url).unwrap();
            runtime::spawn(async move { Allow.open(&url).await });
        }
        fn open_with(&self, _: &std::path::Path, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn apps_for(&self, _: &std::path::Path) -> Vec<String> {
            vec![]
        }
        fn reveal(&self, _: &std::path::Path) {}
        fn copy_file_url(&self, _: &std::path::Path) {}
        fn quick_look(&self, _: &[PathBuf], _: usize) {}
    }

    /// A Keychain that can be locked.
    #[derive(Default)]
    struct Keychain {
        has: MemorySecretStore,
        locked: AtomicBool,
        /// Comes right after the next answer to which keys there are.
        late: std::sync::Mutex<Option<SecretValue>>,
    }

    impl Keychain {
        fn open(&self) -> Result<(), SecretStoreError> {
            if self.locked.load(Ordering::SeqCst) { Err(SecretStoreError::Platform("keychain locked".into())) } else { Ok(()) }
        }
    }

    impl SecretStore for Keychain {
        fn get(&self, k: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
            self.open()?;
            self.has.get(k)
        }
        fn put(&self, k: &SecretKey, v: &SecretValue) -> Result<(), SecretStoreError> {
            self.open()?;
            self.has.put(k, v)
        }
        fn add(&self, k: &SecretKey, v: &SecretValue) -> Result<bool, SecretStoreError> {
            self.open()?;
            self.has.add(k, v)
        }
        fn delete(&self, k: &SecretKey) -> Result<bool, SecretStoreError> {
            self.open()?;
            self.has.delete(k)
        }
        fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
            self.open()?;
            let keys = self.has.keys();
            if let Some(key) = self.late.lock().unwrap().take() {
                self.has.put(&SecretKey::cache_root(), &key)?;
            }
            keys
        }
    }

    struct Mac<'a> {
        mock: Arc<MockGmail>,
        keychain: Arc<Keychain>,
        old_key: SecretValue,
        account: AccountId,
        shared: SharedRef,
        integ: Integration,
        notes: RecordingNotifier,
        view: gpui::Entity<MainView>,
        cx: &'a mut VisualTestContext,
        seen: u64,
        now: i64,
        dir: tempfile::TempDir,
    }

    impl Drop for Mac<'_> {
        fn drop(&mut self) {
            runtime::uninstall();
            // Or the window makes its folder again once the test has removed it.
            fini_app::storage::uninstall();
        }
    }

    fn connector(mock: &MockGmail, secrets: Arc<dyn SecretStore>, store: Arc<Store>) -> Connector {
        Connector {
            origin: GoogleOrigin::Local(mock.origin()),
            secrets,
            opener: Arc::new(Allow),
            clock: ManualClock::new(NOW as u64),
            store: store.clone() as Arc<dyn SyncStore>,
            wipe: Some(store),
        }
    }

    /// The old Mac: one account, signed in and synced, and a message in the Outbox. Then its
    /// folders are on this Mac and its Keychain is not.
    fn mac(cx: &mut TestAppContext, client: bool) -> Mac<'_> {
        let rt = runtime::runtime();
        let mock = rt.block_on(MockGmail::start());
        mock.register_client(MOCK_CLIENT_ID, MOCK_CLIENT_SECRET);
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
        let old: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
        fini_sync::set_google_shared_client(old.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
        let mut settings = Settings::default();
        let account = {
            let shared: SharedRef = Rc::new(RefCell::new(Shared::new(Builder::default().build(), Keymap::defaults(Platform::Mac, Preset::Fini))));
            let store = Arc::new(Store::open(paths.clone(), old.as_ref()).unwrap());
            let c = connector(&mock, old.clone(), store);
            let mut integ = Integration::new(fini_triage::Triage::with_defaults());
            let compose = fini_app::compose::engine(&shared);
            let mut flow = AddAccount::new();
            let account = flow.choose(ProviderKind::Gmail, old.as_ref(), &settings).unwrap();
            flow.signed_in(rt.block_on(accounts::sign_in(&c, account.clone())), &settings, &compose);
            let form = flow.form_mut().unwrap().clone();
            accounts::commit(&form, &c, &mut settings, &integ.hub, &compose).unwrap();
            let mut seen = 0;
            for _ in 0..20 {
                rt.block_on(integ.tick(NOW));
                seen = runtime::mirror_if_changed(&integ.hub, &shared, seen);
            }
            assert!(accounts::has_row(&shared.borrow().mailbox, &account), "the old Mac has its mail");
            account
        };
        let old_key = old.get(&SecretKey::cache_root()).unwrap().unwrap();

        // The new Mac.
        let keychain = Arc::new(Keychain::default());
        if client {
            fini_sync::set_google_shared_client(keychain.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
        }
        let notes = RecordingNotifier::default();
        let integ = Integration::new(fini_triage::Triage::with_defaults()).with_notifier(Box::new(notes.clone()));
        runtime::install(integ.hub.clone());
        let mut s = Shared::new(Builder::default().build(), Keymap::defaults(Platform::Mac, Preset::Fini));
        s.settings = settings;
        let shared: SharedRef = Rc::new(RefCell::new(s));
        let d = dir.path().join("settings");
        std::fs::create_dir_all(&d).unwrap();
        shared.borrow().settings.save(&d).unwrap();
        std::fs::write(d.join("windows.json"), "as it was").unwrap();
        {
            let compose = fini_app::compose::engine(&shared);
            let mut e = compose.borrow_mut();
            e.set_store(Box::new(JsonFileStore::new(dir.path().join("outbox-2.json"))));
            e.recovered = true;
        }
        let s2 = shared.clone();
        cx.update(|cx| {
            app::init(cx, s2);
            sv::init_in(cx, d.clone(), d.join("keymap.json"));
        });
        let s3 = shared.clone();
        let (view, cx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
        cx.simulate_resize(size(px(1300.), px(900.)));
        Mac { mock, keychain, old_key, account, shared, integ, notes, view, cx, seen: 0, now: NOW, dir }
    }

    impl Mac<'_> {
        fn paths(&self) -> StorePaths {
            StorePaths { data_dir: self.dir.path().join("data"), cache_dir: self.dir.path().join("cache") }
        }
        /// What the launch does.
        fn start(&mut self) -> bool {
            self.start_with(vec![])
        }
        fn start_with(&mut self, left: Vec<AccountId>) -> bool {
            let lock: &'static WriterLock = Box::leak(Box::new(WriterLock::try_acquire(&self.paths().data_dir).unwrap().unwrap()));
            let place = Place {
                secrets: self.keychain.clone(),
                paths: self.paths(),
                lock,
                hub: self.integ.hub.clone(),
                origin: GoogleOrigin::Local(self.mock.origin()),
                desktop: Arc::new(Browser),
                downloads: self.dir.path().join("Downloads"),
                left,
                after: std::time::Duration::ZERO,
            };
            let shared = self.shared.clone();
            let r = self.cx.update(|_, cx| opening::open(cx, &shared, place));
            self.settle();
            r
        }
        fn settle(&mut self) {
            // Drawn, and then long enough that it takes keys.
            for _ in 0..2 {
                self.cx.update(|w, _| w.refresh());
                self.cx.run_until_parked();
                self.cx.executor().advance_clock(std::time::Duration::from_secs(1));
            }
        }
        fn drawn(&mut self, sel: &'static str) -> bool {
            self.cx.update(|w, _| w.refresh());
            self.cx.run_until_parked();
            self.cx.debug_bounds(sel).is_some()
        }
        fn click(&mut self, sel: &'static str) {
            let b = self.cx.debug_bounds(sel).unwrap_or_else(|| panic!("{sel} is drawn"));
            self.cx.simulate_click(b.center(), Modifiers::none());
            self.cx.run_until_parked();
        }
        fn banners(&mut self) -> Vec<String> {
            self.view.read_with(self.cx, |v, _| v.model.banners().iter().map(|b| b.text.clone()).collect())
        }
        fn tick(&mut self) {
            // A pass each minute.
            self.now += 60_000;
            runtime::runtime().block_on(self.integ.tick(self.now));
            self.seen = runtime::mirror_if_changed(&self.integ.hub, &self.shared, self.seen);
        }
        /// Every file there is, with its bytes.
        fn disk(&self) -> Vec<(PathBuf, Vec<u8>)> {
            fn walk(p: &std::path::Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
                for e in std::fs::read_dir(p).unwrap() {
                    let p = e.unwrap().path();
                    if p.is_dir() { walk(&p, out) } else { out.push((p.clone(), super::words(&p))) }
                }
            }
            let mut out = vec![];
            walk(self.dir.path(), &mut out);
            out.sort();
            out
        }
        fn aside(&self) -> bool {
            self.paths().data_dir.join("set-aside-1/fini.db").exists()
        }
        /// A message that waits in the Outbox, in its file too.
        fn send(&self) {
            let compose = fini_app::compose::engine(&self.shared);
            {
                let mut e = compose.borrow_mut();
                let id = e.new_message(&self.account);
                let c = e.get_mut(id).unwrap();
                (c.to, c.subject, c.body) = ("kate@client.example".into(), "plan".into(), "plan".into());
                c.touch(0);
                e.hold(id, None).unwrap();
            }
            runtime::runtime().block_on(fini_app::compose::pump(&compose));
            assert_eq!(self.outbox(), [false]);
        }
        /// For each message in the Outbox's file, whether it asks.
        fn outbox(&self) -> Vec<bool> {
            JsonFileStore::new(self.dir.path().join("outbox-2.json")).load().sends.iter().map(|s| s.asks_if_sent()).collect()
        }
    }

    /// The words, exactly as Patrick approved them, and the two buttons.
    #[test]
    fn sec_05_the_words_of_start_again() {
        assert_eq!(TITLE, "Fini can't open the mail stored on this Mac");
        assert_eq!(TEXT.join("\n"), "Its key is missing from the Keychain. This happens after a move to a new Mac. Fini can start again and load your mail from Gmail. You then sign in to each account again.\nYou lose: snooze times, Screener decisions, the classes you chose, which senders may load pictures, and changes and calendar answers that had not reached Google.\nYou keep: your mail in Gmail, settings, signatures, drafts and unsent messages. Fini asks before it sends one of those.");
    }

    /// Not Now, Return and Escape change no file, and the next start asks again.
    #[gpui::test]
    fn sec_05_not_now_changes_nothing(cx: &mut TestAppContext) {
        let mut m = mac(cx, true);
        for press in ["start-again-not-now", "enter", "escape"] {
            runtime_lock_free(&m);
            assert!(!m.start());
            assert!(m.drawn("start-again-sheet") && m.drawn("ring-start-again-not-now"), "{press}");
            let was = m.disk();
            if press == "start-again-not-now" { m.click(press) } else { m.cx.simulate_keystrokes(press) }
            m.settle();
            assert!(!m.drawn("start-again-sheet"), "{press}");
            assert!(m.disk() == was, "{press}");
            assert_eq!(accounts::why_not(), Some(NoConnector::KeyMissing));
            assert!(m.banners().contains(&NoConnector::KeyMissing.says().to_string()));
        }
    }

    /// Each start of a test holds `writer.lock` for good: give the next one a file of its own.
    fn runtime_lock_free(m: &Mac) {
        let _ = std::fs::remove_file(m.paths().data_dir.join("writer.lock"));
    }

    /// The whole way: the store is set aside, the message asks, the account asks for its
    /// sign-in under its old id, its mail comes back from Gmail, and nothing is announced.
    #[gpui::test]
    fn sec_05_start_again_loads_the_mail_from_gmail(cx: &mut TestAppContext) {
        let mut m = mac(cx, true);
        m.send();
        assert!(!m.start());
        let settings = std::fs::read(m.dir.path().join("settings/settings.json")).unwrap();
        m.click("start-again");
        m.settle();
        assert!(!m.drawn("start-again-sheet"));
        assert!(m.aside() && accounts::connector().is_some() && accounts::why_not().is_none());
        assert!(!m.banners().contains(&NoConnector::KeyMissing.says().to_string()));
        assert_eq!(m.outbox(), [true]);
        assert_eq!(std::fs::read(m.dir.path().join("settings/settings.json")).unwrap(), settings);
        assert_eq!(std::fs::read(m.dir.path().join("settings/windows.json")).unwrap(), b"as it was");
        // It is connected under its id, and has no sign-in yet.
        assert!(fini_app::compose::engine(&m.shared).borrow().backends.contains_key(&m.account));
        let asks = |m: &Mac| m.shared.borrow().mailbox.account(&m.account).is_some_and(|a| a.needs_reauth());
        for _ in 0..5 {
            m.tick();
        }
        assert!(asks(&m) && !accounts::has_row(&m.shared.borrow().mailbox, &m.account));
        // Another address changes nothing; its own brings the mail back.
        for (who, back) in [("someone@else.example", false), ("pat@example.com", true)] {
            m.mock.with(|s| s.consent_email = Some(who.into()));
            m.integ.hub.request(Cmd::Reauth(m.account.clone()));
            for _ in 0..20 {
                m.tick();
            }
            assert_eq!((asks(&m), accounts::has_row(&m.shared.borrow().mailbox, &m.account)), (!back, back), "{who}: {:?}", m.integ.hub.reauth_log.lock().unwrap());
        }
        for _ in 0..3 {
            m.tick();
        }
        assert!(m.notes.0.lock().unwrap().is_empty(), "mail from before is not news: {:?}", m.notes.0.lock().unwrap());
        // The window that asked the question was there before the store: it has attachments too.
        let attachments = |m: &mut Mac| m.view.read_with(m.cx, |v, _| fini_app::areas::area_ref::<fini_app::attachments::AttachmentsArea>(&v.model).unwrap().services.is_some());
        assert!(!attachments(&mut m));
        // First the message in the Outbox asks. Escape leaves it there.
        m.settle();
        assert!(m.drawn("overdue-sheet"));
        m.cx.simulate_keystrokes("escape");
        m.settle();
        assert!(!m.drawn("overdue-sheet") && m.outbox() == [true]);
        m.view.update_in(m.cx, |v, w, cx| v.run("fini.attachment.focus_strip", None, w, cx));
        m.settle();
        assert!(attachments(&mut m));
        // The old store opens with its own key, where it lies.
        let keys = MemorySecretStore::new();
        keys.put(&SecretKey::cache_root(), &m.old_key).unwrap();
        let old = Store::open(StorePaths { data_dir: m.paths().data_dir.join("set-aside-1"), cache_dir: m.dir.path().join("other") }, &keys).unwrap();
        assert!(!old.messages(&m.account).unwrap().messages.is_empty());
    }

    /// Without a Google client nothing connects. Once the person has typed one in, every
    /// account does.
    #[gpui::test]
    fn prv_32_the_accounts_connect_once_the_client_is_here(cx: &mut TestAppContext) {
        let mut m = mac(cx, false);
        m.start();
        m.click("start-again");
        m.settle();
        let connected = |m: &Mac| fini_app::compose::engine(&m.shared).borrow().backends.contains_key(&m.account);
        assert!(m.aside() && !connected(&m));
        fini_sync::set_google_shared_client(m.keychain.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
        opening::client_is_here(&m.shared);
        assert!(connected(&m));
        // Another client later: an account that is connected is not connected a second time.
        let waiting = |m: &Mac| m.integ.hub.adds.lock().unwrap().len();
        assert_eq!(waiting(&m), 1);
        opening::client_is_here(&m.shared);
        assert_eq!(waiting(&m), 1);
        m.tick();
        opening::client_is_here(&m.shared);
        assert_eq!((waiting(&m), m.integ.accounts.len()), (0, 1));
    }

    /// A swap that can't be settled, at a start: the third sentence, and no question.
    #[gpui::test]
    fn sec_05_a_swap_that_waits_is_said_and_nothing_is_asked(cx: &mut TestAppContext) {
        let mut m = mac(cx, true);
        // Something has moved, and the note can't be read.
        std::fs::create_dir(m.paths().data_dir.join("set-aside-1")).unwrap();
        std::fs::rename(m.paths().db(), m.paths().data_dir.join("set-aside-1/fini.db")).unwrap();
        std::fs::write(m.paths().data_dir.join("store-swap.json"), "{").unwrap();
        assert!(!m.start());
        assert_eq!(accounts::why_not(), Some(NoConnector::Store));
        assert!(m.banners().contains(&"Fini can't open the mail stored on this Mac. Quit Fini and open it again.".to_string()));
        assert!(!m.drawn("start-again-sheet") && m.aside() && !m.paths().db().exists());
    }

    /// A removal that was cut off, and its message could not be deleted at this start. However
    /// the store opens after the question, the account keeps its mark (D201).
    fn keeps_the_mark(cx: &mut TestAppContext, key_is_back: bool) {
        use crate::accounts::{message, waiting};
        use std::os::unix::fs::PermissionsExt;
        let mut m = mac(cx, true);
        let (gone, clean) = (AccountId::new("gone"), AccountId::new("clean"));
        let outbox = m.dir.path().join("outbox-2.json");
        JsonFileStore::new(outbox.clone()).save(&[message("gone", "send-gone", waiting())]).unwrap();
        fini_app::compose::engine(&m.shared).borrow_mut().set_store(Box::new(JsonFileStore::new(outbox)));
        let mark = |id: &AccountId| fini_app::settings::model::Leaving { id: id.to_string(), address: format!("{id}@example.com"), ..Default::default() };
        m.shared.borrow_mut().settings.removing = vec![mark(&gone)];
        let rights = |n| std::fs::set_permissions(m.dir.path(), std::fs::Permissions::from_mode(n)).unwrap();
        rights(0o500);
        let left = accounts::leaving::texts(&m.shared, m.dir.path());
        rights(0o700);
        assert_eq!(left, [gone.clone()]);
        m.shared.borrow_mut().settings.removing.push(mark(&clean));
        assert!(!m.start_with(left));
        if key_is_back {
            m.keychain.has.put(&SecretKey::cache_root(), &m.old_key).unwrap();
        }
        m.click("start-again");
        assert_eq!(m.aside(), !key_is_back);
        let wiped = |m: &Mac, a: &AccountId| m.integ.hub.wiped.lock().unwrap().contains(a);
        for _ in 0..500 {
            if wiped(&m, &clean) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            m.cx.executor().advance_clock(std::time::Duration::from_millis(60));
            m.cx.run_until_parked();
        }
        assert!(wiped(&m, &clean) && !wiped(&m, &gone), "key is back: {key_is_back}");
    }

    #[gpui::test]
    fn sec_29_start_again_keeps_the_mark_of_a_removal(cx: &mut TestAppContext) {
        keeps_the_mark(cx, false);
    }

    #[gpui::test]
    fn sec_29_a_key_that_is_back_keeps_the_mark_of_a_removal(cx: &mut TestAppContext) {
        keeps_the_mark(cx, true);
    }

    /// The Outbox can't be saved: nothing has changed, and its own line says so.
    #[gpui::test]
    fn cmp_40_start_again_stops_if_the_outbox_cannot_be_saved(cx: &mut TestAppContext) {
        let mut m = mac(cx, true);
        m.send();
        m.start();
        for name in ["outbox-2.tmp", "outbox-2.beside.tmp"] {
            std::fs::create_dir(m.dir.path().join(name)).unwrap();
        }
        let was = m.disk();
        m.click("start-again");
        m.settle();
        assert!(m.disk() == was && !m.aside() && m.keychain.has.keys().unwrap().iter().all(|k| k.kind != fini_core::secret::SecretKind::CacheRootKey));
        assert_eq!(accounts::why_not(), Some(NoConnector::KeyMissing));
        let e = fini_app::compose::engine(&m.shared);
        assert!(e.borrow().save_notice().is_some());
        assert_eq!(e.borrow().sends[0].state, SendState::Held);
    }

    /// The Keychain is locked, or the key came back, between the question and the press:
    /// nothing changes, and the person reads why.
    #[gpui::test]
    fn sec_05_start_again_asks_the_keychain_once_more(cx: &mut TestAppContext) {
        let mut m = mac(cx, true);
        m.send();
        m.start();
        let was = m.disk();
        m.keychain.locked.store(true, Ordering::SeqCst);
        m.click("start-again");
        m.settle();
        assert!(m.disk() == was);
        assert_eq!(accounts::why_not(), Some(NoConnector::Keychain));
        assert_eq!(m.banners().iter().filter(|b| b.contains("Quit Fini and open it again")).collect::<Vec<_>>(), [NoConnector::Keychain.says()]);

        m.keychain.locked.store(false, Ordering::SeqCst);
        runtime_lock_free(&m);
        m.start();
        let was = m.disk();
        m.keychain.has.put(&SecretKey::cache_root(), &m.old_key).unwrap();
        m.click("start-again");
        m.settle();
        // The key is back: the store that is there opens, and no message asks.
        assert!(!m.aside() && m.outbox() == [false]);
        assert!(accounts::connector().is_some() && accounts::why_not().is_none());
        assert!(fini_app::compose::engine(&m.shared).borrow().backends.contains_key(&m.account));
        assert!(!m.banners().iter().any(|b| b.contains("Quit Fini and open it again")), "{:?}", m.banners());
        assert!(!was.is_empty());
    }

    /// The key comes back after the press, while the Outbox is being saved: the store that is
    /// there opens. Its messages ask already, and that stays so.
    #[gpui::test]
    fn sec_05_a_key_that_comes_after_the_press(cx: &mut TestAppContext) {
        let mut m = mac(cx, true);
        m.send();
        m.start();
        *m.keychain.late.lock().unwrap() = Some(SecretValue::new(m.old_key.expose().to_vec()));
        m.click("start-again");
        m.settle();
        assert!(m.keychain.late.lock().unwrap().is_none() && !m.aside());
        assert_eq!(m.outbox(), [true]);
        assert!(accounts::connector().is_some() && accounts::why_not().is_none(), "{:?}", accounts::why_not());
        assert!(fini_app::compose::engine(&m.shared).borrow().backends.contains_key(&m.account));
        assert!(!m.banners().iter().any(|b| b.contains("Quit Fini and open it again")), "{:?}", m.banners());
        // No second store, and no key of one.
        assert_eq!(m.keychain.has.keys().unwrap().iter().filter(|k| k.kind == fini_core::secret::SecretKind::CacheRootKey).count(), 1);
    }

    /// A key is there at the press, but the store does not open with it: nothing changes, and
    /// the person reads that.
    #[gpui::test]
    fn sec_05_a_key_that_came_and_does_not_fit(cx: &mut TestAppContext) {
        let mut m = mac(cx, true);
        m.send();
        m.start();
        let was = m.disk();
        m.keychain.has.put(&SecretKey::cache_root(), &SecretValue::new(vec![9; 32])).unwrap();
        m.click("start-again");
        m.settle();
        assert!(m.disk() == was && m.outbox() == [false]);
        assert_eq!(accounts::why_not(), Some(NoConnector::Store));
        assert_eq!(m.banners().iter().filter(|b| b.contains("Quit Fini and open it again")).collect::<Vec<_>>(), [NoConnector::Store.says()]);
        assert!(!m.drawn("start-again-sheet"));
    }

    /// Never for another reason: a Keychain that refuses, a store that is none.
    #[gpui::test]
    fn sec_05_start_again_is_offered_only_for_a_missing_key(cx: &mut TestAppContext) {
        let mut m = mac(cx, true);
        m.keychain.locked.store(true, Ordering::SeqCst);
        assert!(!m.start());
        assert_eq!((accounts::why_not(), m.drawn("start-again-sheet")), (Some(NoConnector::Keychain), false));
        m.keychain.locked.store(false, Ordering::SeqCst);
        m.keychain.has.put(&SecretKey::cache_root(), &SecretValue::new(vec![9; 32])).unwrap();
        runtime_lock_free(&m);
        assert!(!m.start());
        assert_eq!((accounts::why_not(), m.drawn("start-again-sheet")), (Some(NoConnector::Store), false));
        let was = m.disk();
        let shared = m.shared.clone();
        m.cx.update(|_, cx| opening::start_again(cx, &shared));
        assert!(m.disk() == was, "nor by a command nobody was asked for");
    }

    /// Removing an account deletes the store that was set aside. While that fails, the account
    /// keeps its mark and the line says that something is left.
    #[gpui::test]
    fn sec_29_a_removal_deletes_the_store_that_was_set_aside(cx: &mut TestAppContext) {
        for fails in [false, true] {
            let mut m = mac(cx, true);
            m.start();
            m.click("start-again");
            m.settle();
            let aside = m.paths().data_dir.join("set-aside-1");
            assert!(aside.exists());
            let mode = |n: u32| std::fs::set_permissions(&aside, std::os::unix::fs::PermissionsExt::from_mode(n)).unwrap();
            if fails {
                mode(0o500);
            }
            let (shared, account) = (m.shared.clone(), m.account.clone());
            let said = Rc::new(RefCell::new(None));
            let s = said.clone();
            let address = m.shared.borrow().settings.accounts[0].address.clone();
            m.cx.update(|_, cx| accounts::remove_everywhere(cx, &shared, &account, move |r, _| *s.borrow_mut() = Some(r)).unwrap());
            for _ in 0..500 {
                if said.borrow().is_some() {
                    break;
                }
                m.tick();
                std::thread::sleep(std::time::Duration::from_millis(10));
                m.cx.executor().advance_clock(std::time::Duration::from_millis(60));
                m.cx.run_until_parked();
            }
            let line = accounts::removal_line(&address, said.borrow().as_ref().unwrap());
            let gone = m.integ.hub.wiped.lock().unwrap().contains(&m.account);
            if fails {
                assert_eq!(line, format!("Removed {address}, but some of its files could not be deleted from this Mac."));
                assert!(aside.exists() && !gone, "the next start tries again");
                // It does, and keeps the mark until the store is gone.
                let c = accounts::connector().unwrap();
                for (n, done) in [(0o500, false), (0o700, true)] {
                    mode(n);
                    let marks = vec![(m.account.clone(), address.clone())];
                    let lines = runtime::runtime().block_on(accounts::leaving::finish_all(&c, &m.integ.hub, marks, &[]));
                    assert_eq!((aside.exists(), m.integ.hub.wiped.lock().unwrap().contains(&m.account)), (!done, done), "{lines:?}");
                    assert_eq!(lines.iter().any(|l| l.contains("some of its files could not be deleted")), !done, "{lines:?}");
                }
            } else {
                assert!(!aside.exists() && gone, "{line}");
                assert!(!line.contains("some of its files"), "{line}");
            }
        }
    }
}
