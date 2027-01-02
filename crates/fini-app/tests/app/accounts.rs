//! Adding and removing a Google account end to end (REQ-PRV-29, REQ-USR-25,
//! D126; REQ-PRV-32 client reuse; REQ-SEC-28 removal revokes the grant).
//!
//! Everything runs against the local Gmail/OAuth mock from fini-sync's test
//! support. The fake browser follows the mock's consent redirect to the
//! loopback listener, as a user clicking Allow would.

use fini_app::accounts::{self, AddAccount, Connector, Screen, Step};
use fini_app::integration::engine::Integration;
use fini_app::integration::runtime;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::settings::Settings;
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_core::account::Ownership;
use fini_core::secret::MemorySecretStore;
use fini_core::{SecretKey, SecretStore, SecretStoreError, SecretValue};
use fini_provider::{AccountId, ProviderKind};
use fini_store::{Store, StorePaths};
use fini_sync::test_support::{MockGmail, MOCK_CLIENT_ID, MOCK_CLIENT_SECRET};
use fini_sync::{BrowserOpener, GoogleOrigin, ManualClock, SyncStore};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// A browser in which the user signs in and clicks Allow: it follows the
/// consent page's redirect back to Fini's loopback listener.
#[derive(Default)]
struct ConsentingBrowser {
    opens: AtomicUsize,
}

#[async_trait::async_trait]
impl BrowserOpener for ConsentingBrowser {
    async fn open(&self, url: &url::Url) {
        self.opens.fetch_add(1, Ordering::SeqCst);
        let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::limited(3)).build().unwrap();
        let _ = c.get(url.clone()).send().await;
    }
}

struct Env {
    mock: Arc<MockGmail>,
    browser: Arc<ConsentingBrowser>,
    secrets: Arc<dyn SecretStore>,
    store: Arc<Store>,
    connector: Connector,
    _dir: tempfile::TempDir,
}

async fn env() -> Env {
    let mock = MockGmail::start().await;
    mock.register_client(MOCK_CLIENT_ID, MOCK_CLIENT_SECRET);
    let browser = Arc::new(ConsentingBrowser::default());
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = Arc::new(Store::open(paths, secrets.as_ref()).unwrap());
    let connector = Connector {
        origin: GoogleOrigin::Local(mock.origin()),
        secrets: secrets.clone(),
        opener: browser.clone(),
        clock: ManualClock::new(1_765_400_000_000),
        store: store.clone() as Arc<dyn SyncStore>,
        wipe: Some(store.clone()),
    };
    Env { mock, browser, secrets, store, connector, _dir: dir }
}

fn window() -> (SharedRef, WindowModel) {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(Builder::default().build(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let w = WindowModel::new(shared.clone(), WindowKind::Viewer);
    (shared, w)
}

/// Tick the integration until `done` holds (each tick is one sync pass).
async fn tick_until(integ: &mut Integration, shared: &SharedRef, mut done: impl FnMut(&SharedRef) -> bool) -> usize {
    let mut seen = 0;
    for n in 1..=20 {
        integ.tick(1_765_400_000_000).await;
        seen = runtime::mirror_if_changed(&integ.hub, shared, seen);
        if done(shared) {
            return n;
        }
    }
    panic!("not reached in 20 sync passes");
}

#[tokio::test]
async fn prv_29_usr_25_google_tile_to_first_synced_row_shows_one_fini_screen_after_consent() {
    let e = env().await;
    let (shared, w) = window();
    let mut settings = Settings::default();
    let mut integ = Integration::new(fini_triage::Triage::with_defaults());
    let compose = fini_app::compose::engine(&shared);

    // The picker: four tiles, only Google enabled; a disabled tile does nothing.
    let mut flow = AddAccount::new();
    assert_eq!(flow.tiles.iter().map(|t| (t.title, t.enabled)).collect::<Vec<_>>(), [("Google", true), ("Microsoft", false), ("Fastmail (JMAP)", false), ("Other (IMAP)", false)]);
    assert!(flow.tiles.iter().filter(|t| !t.enabled).all(|t| t.badge == Some("coming later")));
    assert_eq!(flow.choose(ProviderKind::Microsoft, e.secrets.as_ref(), &settings), None);
    assert_eq!(flow.step, Step::Picker);

    // First Google account: the client step (before consent), then sign-in.
    assert_eq!(flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings), None);
    if let Step::Client { client_id, client_secret } = &mut flow.step {
        *client_id = MOCK_CLIENT_ID.into();
        *client_secret = MOCK_CLIENT_SECRET.into();
    } else {
        panic!("client step expected, got {:?}", flow.step);
    }
    let account = flow.submit_client(e.secrets.as_ref(), &settings).unwrap();
    assert_eq!(flow.step, Step::Waiting { account: account.clone() });
    assert!(flow.screens_after_consent().is_empty(), "nothing after consent yet");

    // The provider's own sign-in and consent screens, in the browser.
    let signed = accounts::sign_in(&e.connector, account.clone()).await;
    assert_eq!(e.browser.opens.load(Ordering::SeqCst), 1, "one trip to the browser");
    assert!(e.mock.has_grant(MOCK_CLIENT_ID), "consent granted");
    flow.signed_in(signed, &settings, &compose);

    // Exactly one Fini screen after the consent callback: Confirm, with the
    // account's name, colour and the Mine / client choice.
    assert_eq!(flow.screens_after_consent(), [Screen::Confirm]);
    let form = flow.form_mut().expect("confirm screen");
    assert_eq!(form.address, "pat@example.com", "the primary send-as address");
    // The account's name defaults to a label from its domain, not the
    // sender's name: the sidebar and the reader's chip show it (D158).
    assert_eq!(form.name, "Example");
    assert_eq!(form.ownership, Ownership::Mine);
    form.name = "Pat at home".into();
    form.colour = 3;
    form.ownership = Ownership::Client;
    let form = form.clone();

    // Confirm: Integration::add_account (via the hub) and compose's register.
    accounts::commit(&form, &e.connector, &mut settings, &integ.hub, &compose).unwrap();
    assert!(compose.borrow().backends.contains_key(&account), "compose can draft and send from it");
    let a = settings.account(account.as_str()).expect("in Settings › Accounts");
    assert_eq!((a.name.as_str(), a.color, a.ownership()), ("Pat at home", 3, Ownership::Client));

    // The account syncs; its first row reaches the unified list with no
    // further Fini screen.
    let passes = tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &account)).await;
    assert!(integ.accounts.contains_key(&account), "Integration::add_account ran");
    let rows = w.rows();
    assert!(rows.iter().any(|r| r.account == account), "first synced row is in the inbox after {passes} pass(es)");
    assert_eq!(flow.screens_after_consent(), [Screen::Confirm], "still exactly one Fini screen after consent");
    assert_eq!(flow.shown.iter().filter(|(s, after)| *after && *s != Screen::Confirm).count(), 0);

    // A second Google account reuses the stored client: no client step (REQ-PRV-32).
    let mut again = AddAccount::new();
    let second = again.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).expect("straight to sign-in");
    assert_ne!(second, account);
    assert!(!again.shown.iter().any(|(s, _)| *s == Screen::Client));
}

#[tokio::test]
async fn prv_29_settings_minus_removes_the_account_revokes_and_wipes() {
    let e = env().await;
    let (shared, w) = window();
    let mut settings = Settings::default();
    let mut integ = Integration::new(fini_triage::Triage::with_defaults());
    let compose = fini_app::compose::engine(&shared);
    fini_sync::set_google_shared_client(e.secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
    let mut flow = AddAccount::new();
    let account = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
    flow.signed_in(accounts::sign_in(&e.connector, account.clone()).await, &settings, &compose);
    let form = flow.form_mut().unwrap().clone();
    accounts::commit(&form, &e.connector, &mut settings, &integ.hub, &compose).unwrap();
    tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &account)).await;
    assert!(e.secrets.get(&fini_sync::google_refresh_token_key(&account)).unwrap().is_some());

    // Its triage state is in the store too (REQ-TRI-47, D187).
    let state = |k| e.store.saved_state(&AccountId::new(account.as_str()), k).unwrap();
    integ.hub.triage.lock().unwrap().screen_out(&account, &fini_rules::SenderKey::Address("x@y.example".into()), 0);
    integ.hub.save_triage();
    assert!(state(fini_app::integration::saved::STATE_KEY).is_some());

    // −: out of Settings and compose at once; the integration drops it on its next pass.
    let address = settings.remove_account(account.as_str()).unwrap().address;
    let wipe = accounts::remove(&account, &address, &e.connector, &integ.hub, &compose);
    assert!(settings.account(account.as_str()).is_none());
    assert!(!compose.borrow().backends.contains_key(&account));
    let (report, ()) = tokio::join!(wipe, integ.tick(1_765_400_000_000));
    let report = report.unwrap().expect("store wiped");
    runtime::mirror_if_changed(&integ.hub, &shared, 0);
    assert!(!integ.accounts.contains_key(&account));
    assert!(!w.rows().iter().any(|r| r.account == account), "its rows are gone");
    assert!(!shared.borrow().mailbox.accounts.iter().any(|a| a.id() == &account), "and its sidebar entry");
    // The grant is revoked at Google first, then the Keychain item and store rows go.
    assert!(!e.mock.has_grant(MOCK_CLIENT_ID), "revoked at Google: {report:?}");
    assert!(e.secrets.get(&fini_sync::google_refresh_token_key(&account)).unwrap().is_none());
    assert!(e.store.messages(&AccountId::new(account.as_str())).unwrap().messages.is_empty(), "store rows wiped");
    assert!(state(fini_app::integration::saved::STATE_KEY).is_none(), "triage state wiped, and not written back");
}

/// With the store open, each inbox message's source is sealed into the raw cache
/// when sync fetches it, attachment metadata is read from that source, the reader's body source serves it from the store, and new windows'
/// attachment areas get their services. Mail outside the inbox syncs as metadata
/// only; its source is fetched once when the reader asks for it, then sealed and
/// served the same way (REQ-PRV-40).
#[tokio::test]
async fn usr_25_synced_messages_reach_raw_cache_reader_and_attachment_services() {
    let e = env().await;
    let (shared, _w) = window();
    let mut settings = Settings::default();
    let mut integ = Integration::new(fini_triage::Triage::with_defaults());
    let compose = fini_app::compose::engine(&shared);
    let desktop = Arc::new(fini_app::attachments::desktop::RecordingDesktop::default());
    let downloads = e._dir.path().join("Downloads");
    let storage = fini_app::storage::Storage::new(e.store.clone(), desktop, downloads);
    storage.install(Some(&integ.hub));
    fini_sync::set_google_shared_client(e.secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
    let mut flow = AddAccount::new();
    let account = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
    flow.signed_in(accounts::sign_in(&e.connector, account.clone()).await, &settings, &compose);
    let form = flow.form_mut().unwrap().clone();
    accounts::commit(&form, &e.connector, &mut settings, &integ.hub, &compose).unwrap();
    tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &account)).await;

    let ids: Vec<String> = e.mock.with(|s| s.messages.keys().cloned().collect());
    assert!(!ids.is_empty(), "the mock has mail");
    let inbox: Vec<String> = e.mock.with(|s| s.messages.values().filter(|m| m.labels.contains("INBOX")).map(|m| m.id.clone()).collect());
    let other: Vec<String> = ids.iter().filter(|i| !inbox.contains(i)).cloned().collect();
    assert!(!inbox.is_empty() && !other.is_empty(), "the mock has inbox and other mail");
    // Outside the inbox: no source at sync; opening it fetches it once.
    for id in &other {
        assert!(storage.raw.get(id).unwrap().is_none(), "{id} fetched at sync though not in the inbox");
    }
    let wanted: Vec<_> = other.iter().map(|id| (account.clone(), fini_core::ids::MessageId::new(id.clone()))).collect();
    integ.fetch_bodies(wanted.clone()).await;
    integ.fetch_bodies(wanted).await;
    for id in &other {
        let n = e.mock.requests().iter().filter(|r| r.path.ends_with(&format!("messages/{id}")) && r.query.contains("format=raw")).count();
        assert_eq!(n, 1, "{id}: source fetched {n} times");
    }
    for id in &ids {
        let want = mock_raw(&e.mock, id);
        assert_eq!(storage.raw.get(id).unwrap().as_deref(), Some(want.as_slice()), "{id} sealed in the raw cache");
        // The reader's installed body source reads the same bytes.
        let got = fini_app::reader::shared().borrow().source.raw(&fini_core::ids::MessageId::new(id.clone()));
        assert_eq!(got.as_deref(), Some(want.as_slice()));
        if !inbox.contains(id) {
            continue;
        }
        // Its attachments are read from the same source: Gmail is asked for neither the
        // message's structure nor a file.
        let asked = |path: &str, query: &str| path.contains(&format!("messages/{id}")) && (query.contains("format=full") || path.contains("/attachments/"));
        assert!(!e.mock.requests().iter().any(|r| asked(&r.path, &r.query)), "{id}");
    }
    // The raw cache is sealed on disk: no plaintext body in the cache dir.
    let first = String::from_utf8_lossy(&mock_raw(&e.mock, &ids[0])).lines().find(|l| l.starts_with("Subject:")).unwrap().to_string();
    for f in walk(&e.store.paths().cache_dir.join("raw")) {
        assert!(!String::from_utf8_lossy(&std::fs::read(&f).unwrap()).contains(&first), "{f:?} is plaintext");
    }
    // New windows' attachment areas get the cache and hand-off.
    assert!(fini_app::attachments::AttachmentsArea::new().services.is_some());
    fini_app::storage::uninstall();
    assert!(fini_app::attachments::AttachmentsArea::new().services.is_none());
}

fn mock_raw(mock: &MockGmail, id: &str) -> Vec<u8> {
    mock.with(|s| s.messages[id].raw.clone())
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

// ---- what a removal takes along (REQ-SEC-29) ------------------------------

/// The env with its store behind sync, and one account signed in and synced.
struct Synced {
    e: Env,
    shared: SharedRef,
    settings: Settings,
    integ: Integration,
    storage: fini_app::storage::Storage,
    account: AccountId,
}

async fn synced() -> Synced {
    let e = env().await;
    let (shared, _w) = window();
    let mut settings = Settings::default();
    let mut integ = Integration::new(fini_triage::Triage::with_defaults());
    let desktop = Arc::new(fini_app::attachments::desktop::RecordingDesktop::default());
    let storage = fini_app::storage::Storage::new(e.store.clone(), desktop, e._dir.path().join("Downloads"));
    storage.install(Some(&integ.hub));
    runtime::install(integ.hub.clone());
    fini_sync::set_google_shared_client(e.secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
    let mut flow = AddAccount::new();
    let account = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
    flow.signed_in(accounts::sign_in(&e.connector, account.clone()).await, &settings, &fini_app::compose::engine(&shared));
    let form = flow.form_mut().unwrap().clone();
    accounts::commit(&form, &e.connector, &mut settings, &integ.hub, &fini_app::compose::engine(&shared)).unwrap();
    tick_until(&mut integ, &shared, |_| fini_sync::durable::fully_synced(&e.store, &account).unwrap()).await;
    let s = Synced { e, shared, settings, integ, storage, account };
    s.mark("waiting");
    s
}

impl Synced {
    fn remove(&mut self, wait: std::time::Duration) -> impl std::future::Future<Output = accounts::Removal> + Send + 'static {
        let address = self.settings.remove_account(self.account.as_str()).unwrap().address;
        accounts::remove_within(&self.account, &address, &self.e.connector, &self.integ.hub, &fini_app::compose::engine(&self.shared), wait)
    }
    fn sources(&self) -> Vec<String> {
        let mut v: Vec<String> = self.storage.raw.files().unwrap().into_iter().map(|f| f.message_id).collect();
        v.sort();
        v
    }
    fn metas(&self) -> Vec<fini_provider::model::MessageMeta> {
        self.e.store.messages(&self.account).unwrap().messages
    }
    /// Messages, and everything sync saved for the account: a message's row, a mark that
    /// its source is still to come (REQ-PRV-42), the cursor.
    fn rows(&self) -> usize {
        self.metas().len() + self.e.store.state_with_prefix(&self.account, "").unwrap().len()
    }
    /// Sync notes that a message's source is still to come.
    fn mark(&self, id: &str) {
        let mark = br#"{"at":1,"class":null,"tries":0}"#.to_vec();
        fini_sync::SyncStore::save_states(self.e.store.as_ref(), &self.account, vec![(format!("late/{id}"), Some(mark))]).unwrap();
        assert!(!self.e.store.state_with_prefix(&self.account, "late/").unwrap().is_empty());
    }
}

impl Drop for Synced {
    fn drop(&mut self) {
        runtime::uninstall();
        fini_app::storage::uninstall();
    }
}

const LONG: std::time::Duration = std::time::Duration::from_secs(20);

#[tokio::test]
async fn sec_29_a_removal_deletes_the_message_sources() {
    let mut s = synced().await;
    let held = s.sources();
    assert!(held.len() > 1, "{held:?}");
    // Another account has a message with the same id.
    let shared_id = held[0].clone();
    let meta = s.metas().into_iter().find(|m| m.provider_message_id == shared_id).unwrap();
    s.e.store.put_message(&"google-9".into(), meta);
    let wipe = s.remove(LONG);
    let (r, ()) = tokio::join!(wipe, s.integ.tick(1_765_400_000_000));
    let r = r.unwrap().unwrap();
    assert_eq!(s.sources(), [shared_id], "only the other account's is left");
    assert_eq!((r.sources_deleted, r.sources_left), (held.len() - 1, 0));
    assert!(r.to_text().contains(&format!("Message sources deleted: {}\n", held.len() - 1)), "{}", r.to_text());
    assert_eq!(accounts::removal_line("pat@example.com", &Ok(Some(r))), "Removed pat@example.com.");
    // A fetch that was under way when the account went writes nothing.
    fini_sync::RawCache::put(s.integ.hub.raw.as_ref(), &s.account, "late", b"late");
    assert!(!s.sources().contains(&"late".to_string()));
}

#[tokio::test]
async fn sec_30_the_report_counts_sources_it_could_not_delete() {
    use std::os::unix::fs::PermissionsExt;
    let mut s = synced().await;
    let n = s.sources().len();
    let dir = s.e.store.paths().cache_dir.join("raw");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let wipe = s.remove(LONG);
    let (r, ()) = tokio::join!(wipe, s.integ.tick(1_765_400_000_000));
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let r = r.unwrap().unwrap();
    assert_eq!((r.sources_deleted, r.sources_left), (0, n));
    assert!(r.to_text().contains(&format!("Message sources that could not be deleted: {n}\n")));
    assert_eq!(accounts::removal_line("pat@example.com", &Ok(Some(r))), "Removed pat@example.com, but some of its files could not be deleted from this Mac.");
}

/// The wipe waits for the sync pass that still has the account: what that
/// pass writes goes with the rest.
#[tokio::test]
async fn sec_29_a_removal_waits_until_sync_has_let_go() {
    let mut s = synced().await;
    let meta = s.metas()[0].clone();
    let wipe = s.remove(LONG);
    let (store, account) = (s.e.store.clone(), s.account.clone());
    let late = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        store.put_message(&account, meta);
        store.put_state(&account, "late/last", b"{}").unwrap();
        s.integ.tick(1_765_400_000_000).await;
    };
    let (r, ()) = tokio::join!(wipe, late);
    assert!(r.unwrap().is_some());
    assert_eq!(s.rows(), 0, "what sync wrote last is still here");
}

/// Sync is held up: the removal ends all the same, and what sync still wrote
/// goes once it lets go.
#[tokio::test]
async fn sec_29_a_removal_ends_though_sync_is_held_up() {
    let mut s = synced().await;
    let meta = s.metas()[0].clone();
    let r = s.remove(std::time::Duration::from_millis(50)).await.unwrap().unwrap();
    assert!(r.sources_deleted > 0);
    assert!(!s.e.mock.has_grant(MOCK_CLIENT_ID), "revoked");
    assert_eq!((s.rows(), s.sources().len()), (0, 0));
    s.e.store.put_message(&s.account, meta);
    s.mark("last");
    s.integ.tick(1_765_400_000_000).await;
    assert_eq!(s.rows(), 0, "what sync wrote last is still here");
}

/// No account gets the id of one that was here before: not the next one, nor
/// the same address added again. What is still stored under the old id shows
/// in neither.
#[tokio::test]
async fn prv_29_an_account_id_is_never_used_twice() {
    let mut s = synced().await;
    let left = s.metas()[0].clone();
    let wipe = s.remove(LONG);
    let (r, ()) = tokio::join!(wipe, s.integ.tick(1_765_400_000_000));
    r.unwrap();
    // As after a removal that was cut short.
    s.e.store.put_message(&s.account, left);
    let mut seen = std::collections::HashSet::from([s.account.clone()]);
    for _ in 0..1_000 {
        let id = accounts::new_account_id(&s.settings);
        assert!(id.as_str().strip_prefix("google-").is_some_and(|x| x.len() == 16 && x.bytes().all(|b| b.is_ascii_hexdigit())), "{id:?}");
        assert!(s.e.store.messages(&id).unwrap().messages.is_empty());
        assert!(seen.insert(id), "given out twice");
    }
}

// ---- a removal that was cut off is finished at the next start (D201) ----

use fini_app::accounts::leaving;
use fini_app::compose::store::{JsonFileStore, SendState, SendStore, Snapshot, StoredSend};
use fini_app::integration::engine::Hub;

const OTHER: &str = "google-9";

pub fn message(account: &str, words: &str, state: SendState) -> StoredSend {
    StoredSend {
        key: format!("{account}-{words}"),
        account: account.into(),
        draft: None,
        thread: None,
        rfc822: format!("Subject: Plans\r\n\r\n{words}").into_bytes().into(),
        release_at_ms: 0,
        state,
        done_thread: None,
        snapshot: Snapshot { subject: words.into(), ..Default::default() },
        attempts: 0,
        next_try_ms: 0,
        draft_gone: false,
        send_anyway: false,
        seen: Default::default(),
        unsure_since_ms: None,
        was: None,
    }
}

pub fn waiting() -> SendState {
    SendState::Queued { error: "offline".into() }
}

/// A start of Fini on the files that the last one left.
struct Start {
    shared: SharedRef,
    hub: Arc<Hub>,
    left: Vec<AccountId>,
}

impl Synced {
    fn dir(&self) -> std::path::PathBuf {
        self.e._dir.path().to_path_buf()
    }
    fn outbox(&self) -> std::path::PathBuf {
        self.dir().join("outbox-2.json")
    }
    fn drafts(&self) -> std::path::PathBuf {
        self.dir().join("drafts.json")
    }
    /// The account's texts and a second account beside it, with a token, a
    /// row and texts of its own; Settings as a removal writes them first.
    fn cut_off(&mut self, sends: &[StoredSend]) {
        let other = AccountId::new(OTHER);
        self.settings.add_account(OTHER, ProviderKind::Gmail, "sam@example.com", "Sam", Ownership::Mine);
        self.e.secrets.put(&fini_sync::google_refresh_token_key(&other), &SecretValue::new(b"t".to_vec())).unwrap();
        let mut meta = self.metas()[0].clone();
        meta.provider_message_id = "of-sam".into();
        self.e.store.put_message(&other, meta);

        let (shared, _w) = window();
        let compose = fini_app::compose::engine(&shared);
        let mut c = compose.borrow_mut();
        c.keep_drafts_in(self.drafts());
        for (a, words) in [(self.account.clone(), "draft-pat"), (other, "draft-sam")] {
            let id = c.new_message(&a);
            c.get_mut(id).unwrap().body = words.into();
            c.edited(id);
        }
        c.keep_unsaved().unwrap();
        let mut all = sends.to_vec();
        all.push(message(OTHER, "send-sam", waiting()));
        JsonFileStore::new(self.outbox()).save(&all).unwrap();
        assert!(self.has("draft-pat") && self.has("draft-sam"));

        self.settings.remove_account(self.account.as_str()).unwrap();
        self.settings.save(&self.dir()).unwrap();
    }
    fn has(&self, words: &str) -> bool {
        [self.outbox(), self.drafts()].iter().any(|p| p.exists() && String::from_utf8_lossy(&crate::outbox_file::bytes(p)).contains(words))
    }
    fn token(&self, a: &AccountId) -> bool {
        self.e.secrets.get(&fini_sync::google_refresh_token_key(a)).unwrap().is_some()
    }
    fn file(&self) -> Settings {
        Settings::load(&self.dir())
    }
    /// What a start does before anything can be sent.
    fn start(&self) -> Start {
        let (shared, _w) = window();
        shared.borrow_mut().settings = self.file();
        let hub = Integration::new(fini_triage::Triage::with_defaults()).hub;
        hub.set_addresses(&shared.borrow().settings);
        self.storage.install(Some(&hub));
        fini_app::compose::use_file_store(&shared, self.outbox());
        fini_app::compose::engine(&shared).borrow_mut().keep_drafts_in(self.drafts());
        let left = leaving::texts(&shared, &self.dir());
        Start { shared, hub, left }
    }
    /// And in the background, until the marks are written.
    async fn finish(&self, s: &Start, c: &Connector) -> Vec<String> {
        let marks = s.shared.borrow().settings.removing.iter().map(|r| (AccountId::new(r.id.as_str()), r.address.clone())).collect();
        let lines = leaving::finish_all(c, &s.hub, marks, &s.left).await;
        leaving::settle(&s.hub, &s.shared);
        s.shared.borrow().settings.save(&self.dir()).unwrap();
        lines
    }
    fn all_gone(&self, when: &str) {
        assert_eq!((self.rows(), self.sources().len()), (0, 0), "{when}: rows and sources");
        assert!(!self.token(&self.account), "{when}: token");
        assert!(!self.has("-pat"), "{when}: texts");
        let text = std::fs::read_to_string(Settings::path_in(&self.dir())).unwrap();
        assert!(!text.contains("removing") && !text.contains("pat@example.com"), "{when}: the mark and its address");
        self.other_is_untouched(when);
    }
    fn other_is_untouched(&self, when: &str) {
        let other = AccountId::new(OTHER);
        assert!(self.token(&other) && self.e.store.messages(&other).unwrap().messages.len() == 1, "{when}: the other account");
        assert!(self.has("draft-sam") && self.has("send-sam"), "{when}: its texts");
        assert!(self.file().account(OTHER).is_some(), "{when}: in Settings");
    }
}

/// Cut off after each step, the next start does the rest, and says nothing.
#[tokio::test]
async fn sec_29_a_removal_cut_off_after_any_step_is_finished_at_the_next_start() {
    for step in ["settings", "texts", "token", "rows"] {
        let mut s = synced().await;
        s.cut_off(&[message(s.account.as_str(), "send-pat", waiting())]);
        assert!(s.has("send-pat") && s.token(&s.account) && s.rows() > 0);
        if step != "settings" {
            s.start();
            assert!(!s.has("-pat"));
        }
        if step == "token" || step == "rows" {
            s.e.secrets.delete_account(&s.account).unwrap();
        }
        if step == "rows" {
            s.e.store.wipe_account(&s.account, s.e.secrets.as_ref(), None).unwrap();
            // Sources whose rows are gone are the sweep's.
            for f in s.storage.raw.files().unwrap() {
                std::fs::remove_file(f.path).unwrap();
            }
        }
        let start = s.start();
        assert!(!s.has("-pat"), "{step}: the texts go before anything can be sent");
        assert!(!fini_app::compose::engine(&start.shared).borrow().has_sends(&s.account));
        assert_eq!(s.finish(&start, &s.e.connector).await, Vec::<String>::new(), "{step}");
        assert!(start.shared.borrow().mailbox.notices.is_empty(), "{step}");
        s.all_gone(step);
        assert_eq!(s.e.mock.has_grant(MOCK_CLIENT_ID), step == "token" || step == "rows", "{step}: revoked while there is a token");
        // Once more changes nothing.
        let again = s.start();
        assert!(s.finish(&again, &s.e.connector).await.is_empty());
        s.all_gone(step);
    }
}

/// The account's mail in an earlier version's Outbox and in half-written
/// files goes too, also when a removal was cut off between the two files.
#[tokio::test]
async fn sec_29_an_earlier_outbox_goes_with_the_account() {
    for both in [true, false] {
        let mut s = synced().await;
        s.cut_off(&[message(s.account.as_str(), "send-pat", waiting())]);
        let old = s.dir().join("outbox.json");
        let all = [message(s.account.as_str(), "older-pat", waiting()), message(OTHER, "older-sam", waiting())];
        let list: Vec<_> = all
            .iter()
            .map(|m| {
                let mut v = serde_json::to_value(m).unwrap();
                v["rfc822"] = serde_json::json!(*m.rfc822);
                v
            })
            .collect();
        std::fs::write(&old, serde_json::to_vec(&list).unwrap()).unwrap();
        if !both {
            std::fs::remove_file(s.outbox()).unwrap();
        }
        for tmp in ["outbox.tmp", "outbox-2.tmp"] {
            std::fs::write(s.dir().join(tmp), "half of send-pat").unwrap();
        }
        let start = s.start();
        for f in std::fs::read_dir(s.dir()).unwrap().map(|f| f.unwrap().path()).filter(|p| p.is_file()) {
            let text = String::from_utf8_lossy(&std::fs::read(&f).unwrap()).into_owned();
            assert!(!text.contains("send-pat") && !text.contains("older-pat"), "both: {both}, {f:?}");
        }
        assert!(!old.exists() && s.has("older-sam"), "the other account keeps its own");
        assert!(start.left.is_empty(), "nothing is left to do");
    }
}

/// The windows of the last quit: a mail window with a reply and a compose window for each account.
pub fn windows_of(accounts: &[&AccountId]) -> fini_app::state::session::Session {
    use fini_app::state::{layout::{Frame, WindowKind}, session::{SavedWindow, Session}};
    let w = |kind, a: &AccountId| SavedWindow {
        kind,
        frame: Frame { x: 0., y: 0., w: 700., h: 600. },
        view: "Inbox".into(),
        selection: None,
        layout: Default::default(),
        draft_body: Some(format!("window-{a}")),
        draft_cursor: 0,
        draft_account: Some(a.to_string()),
        kept: None,
        filter: vec![],
    };
    Session { windows: accounts.iter().flat_map(|a| [w(WindowKind::Viewer, a), w(WindowKind::Compose, a)]).collect() }
}

/// A removal finished at a start takes the account's words out of the file of windows too;
/// if it can't be written, the mark stays for the next start (D264).
#[tokio::test]
async fn sec_29_a_finished_removal_clears_the_file_of_windows() {
    use fini_app::state::session::Session;
    let mut s = synced().await;
    s.cut_off(&[]);
    let (gone, other) = (s.account.clone(), AccountId::new(OTHER));
    windows_of(&[&gone, &other]).save(&s.dir()).unwrap();
    let blocked = s.dir().join(".windows.json.tmp/x");
    std::fs::create_dir_all(&blocked).unwrap();
    assert_eq!(s.start().left, [gone.clone()], "it can't be written");
    std::fs::remove_dir_all(blocked.parent().unwrap()).unwrap();
    assert!(s.start().left.is_empty());
    let text = std::fs::read_to_string(Session::path_in(&s.dir())).unwrap();
    assert!(!text.contains(gone.as_str()), "{text}");
    assert_eq!(text.matches(&format!("window-{other}")).count(), 2);
    assert_eq!(Session::load(&s.dir()).windows.len(), 3, "the mail window stays, without the reply");
    // One that can't be read may have its words, and opens nothing.
    std::fs::write(Session::path_in(&s.dir()), format!("window-{gone}")).unwrap();
    assert!(s.start().left.is_empty() && !Session::path_in(&s.dir()).exists());
}

/// Offline at the next start: the token is deleted, and the person is told
/// that the access is still there.
#[tokio::test]
async fn sec_29_a_finished_removal_says_that_the_access_was_not_revoked() {
    let mut s = synced().await;
    s.cut_off(&[]);
    s.e.mock.go_offline();
    let lines = s.finish(&s.start(), &s.e.connector).await;
    assert_eq!(lines.len(), 1);
    assert!(lines[0].starts_with("Removed pat@example.com from this Mac, but its access could not be revoked: "), "{lines:?}");
    s.all_gone("offline");
}

/// A step fails: one line, the mark stays, the start after it does the rest.
#[tokio::test]
async fn sec_29_a_step_that_fails_is_tried_again_at_the_start_after() {
    struct Locked(Arc<dyn SecretStore>);
    impl SecretStore for Locked {
        fn get(&self, k: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
            self.0.get(k)
        }
        fn put(&self, k: &SecretKey, v: &SecretValue) -> Result<(), SecretStoreError> {
            self.0.put(k, v)
        }
        fn add(&self, k: &SecretKey, v: &SecretValue) -> Result<bool, SecretStoreError> {
            self.0.add(k, v)
        }
        fn delete(&self, _: &SecretKey) -> Result<bool, SecretStoreError> {
            Err(SecretStoreError::Platform("locked".into()))
        }
        fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
            self.0.keys()
        }
    }
    let mut s = synced().await;
    s.cut_off(&[]);
    let c = Connector { secrets: Arc::new(Locked(s.e.secrets.clone())), ..s.e.connector.clone() };
    let lines = s.finish(&s.start(), &c).await;
    assert!(lines.len() == 1 && lines[0].starts_with("Removed pat@example.com from Fini; cleanup failed: "), "{lines:?}");
    assert_eq!(s.file().removing.len(), 1, "the mark stays");
    s.finish(&s.start(), &s.e.connector).await;
    s.all_gone("the start after");
}

/// No store at a start (the Keychain is locked): nothing is done but the
/// texts, and the mark waits.
#[tokio::test]
async fn sec_29_without_the_store_the_mark_waits() {
    let mut s = synced().await;
    s.cut_off(&[]);
    let c = Connector { wipe: None, ..s.e.connector.clone() };
    assert!(s.finish(&s.start(), &c).await.is_empty());
    assert!(s.token(&s.account) && s.rows() > 0);
    assert_eq!(s.file().removing.len(), 1);
    s.finish(&s.start(), &s.e.connector).await;
    s.all_gone("with the store");
}

/// The Outbox cannot be written: the mark stays until it can.
#[tokio::test]
async fn sec_29_texts_that_could_not_be_deleted_keep_the_mark() {
    use std::os::unix::fs::PermissionsExt;
    let mut s = synced().await;
    s.cut_off(&[message(s.account.as_str(), "send-pat", waiting())]);
    let rights = |m| std::fs::set_permissions(s.dir(), std::fs::Permissions::from_mode(m)).unwrap();
    rights(0o500);
    let start = s.start();
    rights(0o700);
    assert_eq!(start.left, [s.account.clone()]);
    s.finish(&start, &s.e.connector).await;
    assert!(s.has("send-pat") && s.rows() == 0);
    assert_eq!(s.file().removing.len(), 1);
    let start = s.start();
    assert!(!s.has("send-pat"), "before anything can be sent");
    // The Outbox's file was out of date (D223), so Fini says that it cannot
    // tell what became of the message. The person reads it.
    let lines = start.shared.borrow().mailbox.notices.clone();
    assert_eq!(lines, ["Fini could not confirm that a message from pat@example.com was sent. Check Sent in Gmail."]);
    leaving::read(&mut start.shared.borrow_mut().settings, &lines[0]);
    s.finish(&start, &s.e.connector).await;
    s.all_gone("when the files can be written");
}

/// Only a mark starts a clean-up, and an account in Settings wins over one.
#[tokio::test]
async fn sec_29_an_account_in_settings_wins_over_a_mark() {
    let mut s = synced().await;
    let here = s.settings.account(s.account.as_str()).unwrap().clone();
    s.cut_off(&[message(s.account.as_str(), "send-pat", SendState::Sending)]);
    s.settings.accounts.push(here);
    s.settings.save(&s.dir()).unwrap();
    assert_eq!(std::fs::read_to_string(Settings::path_in(&s.dir())).unwrap().matches("\"removing\"").count(), 1, "the file has both");
    let rows = s.rows();
    let start = s.start();
    assert!(start.shared.borrow().settings.removing.is_empty(), "the mark is dropped");
    s.finish(&start, &s.e.connector).await;
    assert!(s.token(&s.account) && s.rows() == rows && s.has("send-pat") && s.has("draft-pat"));

    // Neither here nor marked: nothing is known about it, nothing happens.
    s.settings.accounts.clear();
    s.settings.removing.clear();
    s.settings.save(&s.dir()).unwrap();
    s.finish(&s.start(), &s.e.connector).await;
    assert!(s.token(&s.account) && s.rows() == rows && s.has("send-pat") && s.has("draft-pat"));
}

/// The same address is in Fini again, under a new id: revoking the old token
/// would end the new one's access too, so it is only deleted.
#[tokio::test]
async fn sec_28_the_same_address_again_keeps_its_access() {
    for live in [false, true] {
        let mut s = synced().await;
        let again = AccountId::new("google-7");
        s.cut_off(&[]);
        s.settings.add_account(again.as_str(), ProviderKind::Gmail, "Pat@Example.com", "Pat", Ownership::Mine);
        s.settings.save(&s.dir()).unwrap();
        s.e.secrets.put(&fini_sync::google_refresh_token_key(&again), &SecretValue::new(b"new".to_vec())).unwrap();
        s.e.store.put_message(&again, s.metas()[0].clone());
        let start = s.start();
        if live {
            let compose = fini_app::compose::engine(&start.shared);
            let r = accounts::remove_within(&s.account, "pat@example.com", &s.e.connector, &start.hub, &compose, std::time::Duration::ZERO).await;
            let r = r.unwrap().unwrap();
            assert!(r.to_text().contains("Access not revoked: the same address is in Fini again; tokens deleted\n"));
            assert_eq!(accounts::removal_line("pat@example.com", &Ok(Some(r))), "Removed pat@example.com.");
        } else {
            assert!(s.finish(&start, &s.e.connector).await.is_empty(), "nothing to say");
            assert!(s.file().removing.is_empty());
        }
        assert!(s.e.mock.has_grant(MOCK_CLIENT_ID), "the access is still there");
        assert!(!s.token(&s.account) && s.token(&again));
        assert_eq!((s.rows(), s.e.store.messages(&again).unwrap().messages.len()), (0, 1));
    }
}

/// Two removals were cut off: both are finished.
#[tokio::test]
async fn sec_29_two_cut_off_removals_are_both_finished() {
    let mut s = synced().await;
    let second = AccountId::new("google-5");
    s.settings.add_account(second.as_str(), ProviderKind::Gmail, "lee@example.com", "Lee", Ownership::Mine);
    s.e.secrets.put(&fini_sync::google_refresh_token_key(&second), &SecretValue::new(b"l".to_vec())).unwrap();
    s.e.store.put_message(&second, s.metas()[0].clone());
    s.settings.remove_account(second.as_str()).unwrap();
    s.cut_off(&[message(s.account.as_str(), "send-pat", SendState::Sending), message(second.as_str(), "send-lee", SendState::Sending)]);
    assert_eq!(s.file().removing.len(), 2);
    let start = s.start();
    let said = start.shared.borrow().mailbox.notices.clone();
    assert_eq!(said, ["Fini could not confirm that a message from lee@example.com and one from pat@example.com was sent. Check Sent in Gmail."]);
    start.shared.borrow_mut().settings.removing.iter_mut().for_each(|r| r.unconfirmed = false);
    s.finish(&start, &s.e.connector).await;
    assert!(!s.token(&second) && s.e.store.messages(&second).unwrap().messages.is_empty() && !s.has("send-lee"));
    s.all_gone("both");
}

/// A message was on its way when Fini closed. It is deleted, and the person
/// is told until they have read it, at the start after too.
#[tokio::test]
async fn sec_29_a_message_nobody_can_answer_for_is_said_until_it_is_read() {
    const LINE: &str = "Fini could not confirm that a message from pat@example.com was sent. Check Sent in Gmail.";
    let mut s = synced().await;
    s.cut_off(&[message(s.account.as_str(), "send-pat", SendState::Sending)]);
    for _ in 0..2 {
        let start = s.start();
        assert!(!s.has("send-pat"), "deleted");
        assert_eq!(start.shared.borrow().mailbox.notices, [LINE]);
        s.finish(&start, &s.e.connector).await;
        assert!(s.rows() == 0 && !s.token(&s.account), "the rest does not wait for it");
        assert_eq!(s.file().removing.len(), 1, "not read yet");
    }
    let start = s.start();
    s.finish(&start, &s.e.connector).await;
    let mut w = WindowModel::new(start.shared.clone(), WindowKind::Viewer);
    assert!(w.banners().iter().any(|b| b.text == LINE), "on screen");
    w.click_banner(LINE);
    leaving::settle(&start.hub, &start.shared);
    start.shared.borrow().settings.save(&s.dir()).unwrap();
    s.all_gone("read");
    assert!(s.start().shared.borrow().mailbox.notices.is_empty());
}

/// Settings could not keep that a message was on its way: the message stays
/// where it is, and it is said at a start that can.
#[tokio::test]
async fn sec_29_the_message_goes_only_once_the_fact_is_kept() {
    use std::os::unix::fs::PermissionsExt;
    let mut s = synced().await;
    s.cut_off(&[message(s.account.as_str(), "send-pat", SendState::Sending)]);
    let rights = |m| std::fs::set_permissions(s.dir(), std::fs::Permissions::from_mode(m)).unwrap();
    rights(0o500);
    let start = s.start();
    rights(0o700);
    assert!(s.has("send-pat"));
    // What a start makes of a send that was on its way.
    fini_app::compose::engine(&start.shared).borrow_mut().recover();
    assert_eq!(s.start().shared.borrow().mailbox.notices.len(), 1);
    assert!(!s.has("send-pat"));
}

/// In a removal that is not cut off the mark goes last: after what sync
/// still wrote, and after a message on its way.
#[tokio::test]
async fn sec_29_the_mark_goes_when_nothing_is_left() {
    let mut s = synced().await;
    let compose = fini_app::compose::engine(&s.shared);
    let meta = s.metas()[0].clone();
    compose.borrow_mut().sends.push(message(s.account.as_str(), "send-pat", SendState::Sending));
    let r = s.remove(std::time::Duration::from_millis(50)).await;
    assert!(r.unwrap().is_some());
    s.shared.borrow_mut().settings = s.settings.clone();
    let marked = |s: &Synced| {
        leaving::settle(&s.integ.hub, &s.shared);
        !s.shared.borrow().settings.removing.is_empty()
    };
    let wiped = |s: &Synced| s.integ.hub.wiped.lock().unwrap().contains(&s.account);
    assert!(!wiped(&s) && marked(&s), "sync still has it");
    s.e.store.put_message(&s.account, meta);
    s.mark("last");
    s.integ.tick(1_765_400_000_000).await;
    assert_eq!(s.rows(), 0);
    assert!(wiped(&s) && marked(&s), "a message is on its way");
    compose.borrow_mut().sends.clear();
    assert!(!marked(&s), "nothing is left");
}

/// Sync let go between the wait and the late wipe: the late wipe still runs.
#[test]
fn sec_29_what_waits_for_sync_runs_also_when_sync_has_just_let_go() {
    let hub = Integration::new(fini_triage::Triage::with_defaults()).hub;
    let a = AccountId::new("google-1");
    let ran = Arc::new(AtomicUsize::new(0));
    hub.removed.lock().unwrap().insert(a.clone());
    let r = ran.clone();
    hub.when_let_go(&a, move || {
        r.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(ran.load(Ordering::SeqCst), 1);
}

/// The calendar goes before the wipe starts, also when sync is still busy with
/// the account and the wipe goes on without it: an answer that comes while it
/// waits, or after it, leaves no row.
#[tokio::test]
async fn sec_29_the_calendar_goes_before_the_wipe_also_when_sync_is_busy() {
    use fini_app::reader::invite::{self, desk, Done, Key};
    use fini_mime::invite::Answer;
    let mut s = synced().await;
    let (id, store) = (s.account.clone(), s.e.store.clone());
    let rows = || store.state_with_prefix(&id, "invite").unwrap().len();
    let answered = || {
        let key = Key { account: id.clone(), uid: "u-1".into(), instance: String::new() };
        let event = fini_provider::calendar::CalendarEvent { id: "e-1".into(), ical_uid: "u-1".into(), cancelled: false, me: None, mine: false, link: None, imported: false, original_start_ms: None };
        desk().borrow_mut().done(Done::Answered { key, answer: Answer::Yes, start: String::new(), result: Ok(event) }, |_| String::new(), 0);
    };
    answered();
    assert_eq!(rows(), 1, "kept while the account is here");
    let wipe = s.remove(std::time::Duration::from_millis(50));
    assert!(invite::is_gone(&id) && !s.integ.hub.calendars.lock().unwrap().contains_key(&id), "before the wipe has started");
    // Sync never runs here, so the wipe gives up waiting for it.
    let (r, ()) = tokio::join!(wipe, async { answered() });
    r.unwrap().unwrap();
    assert_eq!(rows(), 0, "nor from the answer that came meanwhile");
    answered();
    s.integ.tick(1_765_400_000_000).await;
    assert_eq!(rows(), 0, "nor from one after it");
}

/// At launch each account comes back with its name, and with the short label
/// it had before D215 as a word for searches. A second account of the same
/// name makes both show their address, also one that is not connected yet.
#[tokio::test]
async fn set_07_names_and_the_old_label_are_there_after_a_launch() {
    let mut s = synced().await;
    let id = s.account.clone();
    s.settings.account_mut(id.as_str()).unwrap().name = "Work".into();
    s.settings.account_mut(id.as_str()).unwrap().label = "OLD".into();
    let mut integ = Integration::new(fini_triage::Triage::with_defaults());
    // A launch has a compose engine of its own, with no account connected yet.
    let (shared, _w) = window();
    let compose = fini_app::compose::engine(&shared);
    runtime::apply_settings(&integ.hub, &s.settings);
    assert_eq!(accounts::reconnect_all(&s.e.connector, &s.settings, &integ.hub, &compose), 1);
    let called = |hub: &Hub| hub.adds.lock().unwrap().iter().map(|a| a.info.name.clone()).collect::<Vec<_>>();
    assert_eq!(called(&integ.hub), ["Work"]);
    s.settings.add_account(OTHER, ProviderKind::Gmail, "sam@example.com", "work", Ownership::Mine);
    runtime::apply_settings(&integ.hub, &s.settings);
    assert_eq!(called(&integ.hub), ["pat@example.com"], "before the first tick");
    integ.tick(1_765_400_000_000).await;
    let t = integ.hub.triage.lock().unwrap();
    let a = t.inbox.account(&id).unwrap();
    assert_eq!((a.name.as_str(), a.search_word.as_str()), ("pat@example.com", "OLD"));
}

/// One address added through the sheet, in a Fini that has just started with `settings`.
async fn add(e: &Env, settings: &mut Settings) -> (fini_core::AccountId, fini_core::AccountId, Integration, SharedRef) {
    let (shared, _w) = window();
    let integ = Integration::new(fini_triage::Triage::with_defaults());
    let compose = fini_app::compose::engine(&shared);
    fini_app::storage::Storage::new(e.store.clone(), Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), e._dir.path().join("Downloads")).install(Some(&integ.hub));
    fini_sync::set_google_shared_client(e.secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
    let mut flow = AddAccount::new();
    let asked = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), settings).unwrap();
    flow.signed_in(accounts::sign_in(&e.connector, asked.clone()).await, settings, &compose);
    let form = flow.form_mut().unwrap().clone();
    let got = accounts::commit(&form, &e.connector, settings, &integ.hub, &compose).unwrap();
    (asked, got, integ, shared)
}

/// Settings lost an account (D257). Added again, it has its old id, and with it its
/// mail, the decisions about senders and one sign-in; nothing is fetched twice.
#[tokio::test]
async fn prv_29_an_account_that_settings_lost_comes_back_as_it_was() {
    let e = env().await;
    let token = |id: &fini_core::AccountId| e.secrets.get(&fini_sync::google_refresh_token_key(id)).unwrap().is_some();
    let sender = fini_rules::SenderKey::Address("x@y.example".into());
    let (asked, old, mut integ, shared) = add(&e, &mut Settings::default()).await;
    assert_eq!(asked, old, "the first time it is new");
    tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &old)).await;
    integ.hub.triage.lock().unwrap().screen_out(&old, &sender, 0);
    integ.hub.save_triage();
    let kept = e.store.saved_state(&old, fini_app::integration::saved::STATE_KEY).unwrap();
    let mail = e.store.messages(&old).unwrap().messages.len();
    drop(integ);

    let asked_before = e.mock.requests().len();
    let mut settings = Settings::default();
    let (asked, got, mut integ, shared) = add(&e, &mut settings).await;
    assert_ne!(asked, old);
    assert_eq!(got, old);
    assert_eq!(settings.accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), [old.as_str()]);
    assert!(token(&old) && !token(&asked), "one sign-in, where the account is");
    tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &old)).await;
    assert_eq!(e.store.messages(&old).unwrap().messages.len(), mail);
    assert_eq!(e.store.saved_state(&old, fini_app::integration::saved::STATE_KEY).unwrap(), kept, "its decisions");
    assert!(e.store.messages(&asked).unwrap().messages.is_empty());
    let again: Vec<String> = e.mock.requests()[asked_before..].iter().filter(|r| r.query.contains("format=raw")).map(|r| r.path.clone()).collect();
    assert!(again.is_empty(), "fetched again: {again:?}");
}

/// An account that was removed never comes back: not while the removal is under way,
/// not when Settings lost its mark, and not when it is done.
#[tokio::test]
async fn prv_29_a_removed_account_does_not_come_back() {
    let e = env().await;
    let mut settings = Settings::default();
    let (_, old, mut integ, shared) = add(&e, &mut settings).await;
    tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &old)).await;
    let address = settings.remove_account(old.as_str()).unwrap().address;
    assert!(settings.removing.iter().any(|r| r.id == old.as_str()));
    let (asked, got, ..) = add(&e, &mut settings.clone()).await;
    assert_eq!(got, asked, "it is marked");
    e.store.forget_address(&got).unwrap();

    // The removal has begun and is cut off while it waits for sync; then the mark is lost.
    let compose = fini_app::compose::engine(&shared);
    let wipe = accounts::remove(&old, &address, &e.connector, &integ.hub, &compose);
    assert!(tokio::time::timeout(std::time::Duration::from_millis(100), wipe).await.is_err(), "sync has not let go yet");
    assert!(!e.store.messages(&old).unwrap().messages.is_empty(), "its mail is still here");
    let (asked, got, ..) = add(&e, &mut Settings::default()).await;
    assert_eq!(got, asked, "it was on its way out");
}

/// The Keychain refuses the new sign-in under the old id, and then Fini quits after it
/// was put there and before the rest: the sign-in is there, and there is one account.
#[tokio::test]
async fn prv_29_a_sign_in_that_is_cut_off_is_not_lost() {
    use fini_core::secret::{SecretKey, SecretStoreError, SecretValue};
    /// `put` refuses, or `delete` does, as if Fini had ended before it.
    struct Fails(Arc<dyn SecretStore>, &'static str);
    impl SecretStore for Fails {
        fn get(&self, k: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
            self.0.get(k)
        }
        fn put(&self, k: &SecretKey, v: &SecretValue) -> Result<(), SecretStoreError> {
            if self.1 == "put" { Err(SecretStoreError::Platform("locked".into())) } else { self.0.put(k, v) }
        }
        fn add(&self, k: &SecretKey, v: &SecretValue) -> Result<bool, SecretStoreError> {
            self.0.add(k, v)
        }
        fn delete(&self, k: &SecretKey) -> Result<bool, SecretStoreError> {
            if self.1 == "delete" { Err(SecretStoreError::Platform("locked".into())) } else { self.0.delete(k) }
        }
        fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
            self.0.keys()
        }
    }
    let e = env().await;
    let token = |id: &fini_core::AccountId| e.secrets.get(&fini_sync::google_refresh_token_key(id)).unwrap().map(|t| t.expose().to_vec());
    let (_, old, ..) = add(&e, &mut Settings::default()).await;
    let before = token(&old);
    let (shared, _w) = window();
    let integ = Integration::new(fini_triage::Triage::with_defaults());
    let compose = fini_app::compose::engine(&shared);
    let mut settings = Settings::default();
    let mut flow = AddAccount::new();
    let asked = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
    flow.signed_in(accounts::sign_in(&e.connector, asked.clone()).await, &settings, &compose);
    let form = flow.form_mut().unwrap().clone();
    let new = token(&asked);
    assert!(new.is_some() && new != before);
    let with = |what| Connector { secrets: Arc::new(Fails(e.secrets.clone(), what)), ..e.connector.clone() };
    for _ in 0..2 {
        accounts::commit(&form, &with("put"), &mut settings, &integ.hub, &compose).unwrap_err();
        assert!(settings.accounts.is_empty(), "nothing is added");
        assert!(token(&asked) == new && token(&old) == before, "both sign-ins are where they were");
    }
    // Confirm again; Fini ends before Settings is saved.
    assert_eq!(accounts::commit(&form, &with("delete"), &mut settings.clone(), &integ.hub, &compose).unwrap(), old);
    assert_eq!(token(&old), new, "the new sign-in");
    assert!(token(&asked).is_some());
    let (_, got, ..) = add(&e, &mut settings).await;
    assert!(token(&asked).is_none(), "the next start, or try, deletes the copy");
    assert_eq!((got, settings.accounts.len()), (old.clone(), 1));
    assert!(token(&old).is_some());
}

/// Add Account while settings.json can't be opened (D257): the sign-in ends in an error, no
/// account is added, and the file is what it was.
#[tokio::test]
async fn set_04_add_account_writes_nothing_over_settings_that_cannot_be_opened() {
    use fini_app::settings::store::SettingsStore;
    use std::os::unix::fs::PermissionsExt;
    let e = env().await;
    let dir = tempfile::tempdir().unwrap();
    let path = Settings::path_in(dir.path());
    let mut saved = Settings::default();
    saved.add_account("id-a", ProviderKind::Gmail, "kate@client.example", "Kate", fini_core::Ownership::Client);
    saved.save(dir.path()).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let mode = |m| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    let (mut store, mut settings) = SettingsStore::open(dir.path());
    assert!(settings.unopened && settings.accounts.is_empty(), "set-up");

    let (shared, _w) = window();
    let integ = Integration::new(fini_triage::Triage::with_defaults());
    let compose = fini_app::compose::engine(&shared);
    fini_sync::set_google_shared_client(e.secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
    let mut flow = AddAccount::new();
    let asked = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
    flow.signed_in(accounts::sign_in(&e.connector, asked).await, &settings, &compose);
    let form = flow.form_mut().unwrap().clone();
    accounts::commit(&form, &e.connector, &mut settings, &integ.hub, &compose).unwrap_err();
    assert!(settings.accounts.is_empty() && compose.borrow().backends.is_empty(), "nothing is added");
    assert!(store.save(&settings).is_err() && settings.save(dir.path()).is_err());
    store.sync(&mut settings, 1);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no second file");
    mode(0o600);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    store.sync(&mut settings, 2);
    assert_eq!(settings.accounts.iter().map(|a| a.address.as_str()).collect::<Vec<_>>(), ["kate@client.example"]);
}

/// Mine or client starts as it was for an account that comes back, and the person's
/// answer counts.
#[tokio::test]
async fn prv_29_the_form_starts_with_the_earlier_choice() {
    let e = env().await;
    fini_sync::set_google_shared_client(e.secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
    let (shared, _w) = window();
    let integ = Integration::new(fini_triage::Triage::with_defaults());
    let compose = fini_app::compose::engine(&shared);
    for (starts, answer) in [(Ownership::Mine, Ownership::Client), (Ownership::Client, Ownership::Mine), (Ownership::Mine, Ownership::Mine)] {
        let mut settings = Settings::default();
        let mut flow = AddAccount::new();
        let asked = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
        flow.signed_in(accounts::sign_in(&e.connector, asked).await, &settings, &compose);
        let form = flow.form_mut().unwrap();
        assert_eq!(form.ownership, starts);
        form.ownership = answer;
        let id = accounts::commit(&form.clone(), &e.connector, &mut settings, &integ.hub, &compose).unwrap();
        assert_eq!(settings.account(id.as_str()).unwrap().ownership(), answer);
    }
}

/// The address and the provider have to be the same, and no account gets another's id.
#[tokio::test]
async fn prv_29_only_the_same_account_comes_back() {
    let e = env().await;
    let put = |id: &str, at: &str, kind| e.store.upsert_account(&fini_core::Account::new(fini_core::AccountId::new(id), at, kind, Ownership::Mine)).unwrap();
    put("other-kind", "pat@example.com", ProviderKind::Microsoft);
    put("other-address", "pat@example.org", ProviderKind::Gmail);
    put("no-address", "", ProviderKind::Gmail);
    let (asked, first, mut integ, shared) = add(&e, &mut Settings::default()).await;
    assert_eq!(first, asked);
    tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &first)).await;
    // Two of the same address: the one with the mail, also if it was written otherwise.
    put("a-empty", "Pat@Example.com", ProviderKind::Gmail);
    put("z-empty", "PAT@example.com", ProviderKind::Gmail);
    let mut settings = Settings::default();
    assert_eq!(add(&e, &mut settings).await.1, first);
    assert_eq!(add(&e, &mut settings).await.1, first, "it is in Settings now (D263)");
    settings.accounts.clear();
    settings.add_account(first.as_str(), ProviderKind::Gmail, "moved@example.com", "Moved", Ownership::Mine);
    assert_eq!(add(&e, &mut settings).await.1.as_str(), "a-empty", "the first has another address");
}

/// A Fini that has just started with `settings`, and its accounts connected.
fn start(e: &Env, settings: &Settings) -> (Integration, SharedRef, usize) {
    let (shared, _w) = window();
    let integ = Integration::new(fini_triage::Triage::with_defaults());
    let n = accounts::reconnect_all(&e.connector, settings, &integ.hub, &fini_app::compose::engine(&shared));
    (integ, shared, n)
}

fn asks(shared: &SharedRef, id: &fini_core::AccountId) -> bool {
    shared.borrow().mailbox.account(id).is_some_and(|a| a.needs_reauth())
}

/// The Keychain has no sign-in for an account in Settings: it asks for one, and is the
/// same account after it, with its mail. Another address changes nothing (D263).
#[tokio::test]
async fn prv_10_an_account_without_a_sign_in_asks_for_it_and_stays_itself() {
    use fini_app::integration::engine::Cmd;
    let e = env().await;
    let mut settings = Settings::default();
    let (_, id, mut integ, shared) = add(&e, &mut settings).await;
    let key = fini_sync::google_refresh_token_key(&id);
    let token = || e.secrets.get(&key).unwrap().is_some();
    tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &id)).await;
    let mail = e.store.messages(&id).unwrap().messages.len();
    drop(integ);
    e.secrets.delete(&key).unwrap();

    let (mut integ, shared, n) = start(&e, &settings);
    assert_eq!(n, 1);
    tick_until(&mut integ, &shared, |s| asks(s, &id)).await;
    assert_eq!(e.store.messages(&id).unwrap().messages.len(), mail);

    for (who, signs_in) in [("someone@else.example", false), ("pat@example.com", true)] {
        e.mock.with(|s| s.consent_email = Some(who.into()));
        let hub = integ.hub.clone();
        let tried = hub.reauth_log.lock().unwrap().len();
        hub.request(Cmd::Reauth(id.clone()));
        tick_until(&mut integ, &shared, |s| hub.reauth_log.lock().unwrap().len() > tried && asks(s, &id) != signs_in).await;
        assert_eq!(token(), signs_in, "{who}");
        assert_eq!(asks(&shared, &id), !signs_in, "{who}");
    }
    assert_eq!(settings.accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), [id.as_str()]);
    assert_eq!(e.store.messages(&id).unwrap().messages.len(), mail);
}

/// Add Account with an address that is in Settings is a sign-in to that account, whether
/// it is connected or not. Name, colour and ownership start as they are there. Another
/// address is another account.
#[tokio::test]
async fn prv_29_an_address_that_is_in_settings_is_that_account() {
    let e = env().await;
    let token = |id: &str| e.secrets.get(&fini_sync::google_refresh_token_key(&fini_core::AccountId::new(id))).unwrap().is_some();
    let mut settings = Settings::default();
    settings.add_account("google-other", ProviderKind::Gmail, "sam@example.com", "Sam", Ownership::Mine);
    settings.add_account("google-here", ProviderKind::Gmail, "Pat@Example.com", "Pat at work", Ownership::Client);
    settings.set_account_colour("google-here", 6).unwrap();
    let before = settings.accounts.clone();
    let (asked, got, mut integ, shared) = add(&e, &mut settings).await;
    assert_eq!(got.as_str(), "google-here");
    assert_eq!(settings.accounts, before);
    assert!(token("google-here") && !token(asked.as_str()) && !token("google-other"));
    tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &got)).await;

    // Connected, and added once more, with another name and the other ownership.
    let compose = fini_app::compose::engine(&shared);
    let mut flow = AddAccount::new();
    let asked = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
    flow.signed_in(accounts::sign_in(&e.connector, asked.clone()).await, &settings, &compose);
    let form = flow.form_mut().unwrap();
    assert_eq!((form.name.as_str(), form.colour, form.ownership), ("Pat at work", 6, Ownership::Client));
    (form.name, form.ownership) = ("Pat".into(), Ownership::Mine);
    assert_eq!(accounts::commit(&form.clone(), &e.connector, &mut settings, &integ.hub, &compose).unwrap(), got);
    let a = settings.account("google-here").unwrap();
    assert_eq!((settings.accounts.len(), a.name.as_str(), a.ownership()), (2, "Pat", Ownership::Mine));
    assert!(token("google-here") && !token(asked.as_str()));
}

/// Two entries with one address: the sign-in is for the one that has none, and each keeps
/// its name, colour and ownership. Also when the other one is connected by the time of
/// Confirm.
#[tokio::test]
async fn prv_29_of_two_accounts_with_one_address_the_unconnected_one_is_signed_in() {
    for connects_meanwhile in [false, true] {
        let e = env().await;
        let mut settings = Settings::default();
        let (_, first, integ, shared) = add(&e, &mut settings).await;
        settings.add_account("google-second", ProviderKind::Gmail, "pat@example.com", "Second", Ownership::Client);
        settings.add_account("google-third", ProviderKind::Gmail, "pat@example.com", "Third", Ownership::Mine);
        let before = settings.accounts.clone();
        let compose = fini_app::compose::engine(&shared);
        let mut flow = AddAccount::new();
        let asked = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
        flow.signed_in(accounts::sign_in(&e.connector, asked).await, &settings, &compose);
        let form = flow.form_mut().unwrap().clone();
        assert_eq!((form.name.as_str(), form.ownership), ("Second", Ownership::Client));
        if connects_meanwhile {
            assert_eq!(accounts::reconnect_all(&e.connector, &settings, &integ.hub, &compose), 2);
        }
        let got = accounts::commit(&form, &e.connector, &mut settings, &integ.hub, &compose).unwrap();
        assert_ne!(got, first);
        assert_eq!(got.as_str(), "google-second");
        assert_eq!(settings.accounts, before);
        // The next window opens no files in this folder, which goes now.
        fini_app::storage::uninstall();
    }
}

fn calendar(integ: &Integration, id: &fini_core::AccountId) -> Arc<dyn fini_provider::calendar::CalendarApi> {
    integ.hub.calendars.lock().unwrap()[id].clone()
}

/// An account in Settings whose calendar may be read.
fn with_calendar(settings: &mut Settings) -> fini_core::AccountId {
    settings.add_account("google-here", ProviderKind::Gmail, "pat@example.com", "Pat", Ownership::Mine);
    settings.account_mut("google-here").unwrap().calendar_access = true;
    fini_core::AccountId::new("google-here")
}

/// Add Account for an account that works changes its name at most: its sign-in stays, and
/// with it the calendar. The new one goes, and the access at Google with neither.
#[tokio::test]
async fn prv_29_an_account_that_works_keeps_its_sign_in_and_its_calendar() {
    let e = env().await;
    fini_sync::set_google_shared_client(e.secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
    let mut settings = Settings::default();
    let id = with_calendar(&mut settings);
    let token = |id: &fini_core::AccountId| e.secrets.get(&fini_sync::google_refresh_token_key(id)).unwrap().map(|t| t.expose().to_vec());
    let own = e.mock.issue_calendar_token(MOCK_CLIENT_ID);
    e.secrets.put(&fini_sync::google_refresh_token_key(&id), &SecretValue::from(own.as_str())).unwrap();
    let (mut integ, shared, _) = start(&e, &settings);
    let compose = fini_app::compose::engine(&shared);
    tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &id)).await;
    calendar(&integ, &id).calendars().await.unwrap();

    let mut flow = AddAccount::new();
    let asked = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
    flow.signed_in(accounts::sign_in(&e.connector, asked.clone()).await, &settings, &compose);
    let form = flow.form_mut().unwrap();
    form.name = "Pat at home".into();
    assert_eq!(accounts::commit(&form.clone(), &e.connector, &mut settings, &integ.hub, &compose).unwrap(), id);
    assert_eq!(token(&id).as_deref(), Some(own.as_bytes()));
    assert!(token(&asked).is_none(), "the new one is deleted");
    assert_eq!(settings.accounts.iter().map(|a| (a.name.as_str(), a.calendar_access)).collect::<Vec<_>>(), [("Pat at home", true)]);
    assert_eq!(e.mock.count_prefix("POST", "/revoke"), 0);
    calendar(&integ, &id).calendars().await.unwrap();
    tick_until(&mut integ, &shared, |s| s.borrow().mailbox.account(&id).is_some_and(|a| a.name == "Pat at home" && !a.needs_reauth())).await;
    let (integ, ..) = start(&e, &settings);
    calendar(&integ, &id).calendars().await.expect("also at the next start");
}

/// Without a sign-in of its own the account gets the new one, for mail alone: the calendar
/// says that it has no permission. *Sign in again* asks for the calendar too.
#[tokio::test]
async fn prv_29_the_calendar_of_an_account_without_a_sign_in() {
    use fini_app::integration::engine::Cmd;
    use fini_provider::calendar::CalendarError;
    for again in [false, true] {
        let e = env().await;
        fini_sync::set_google_shared_client(e.secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
        let mut settings = Settings::default();
        let id = with_calendar(&mut settings);
        let (mut integ, shared, _) = start(&e, &settings);
        let compose = fini_app::compose::engine(&shared);
        tick_until(&mut integ, &shared, |s| asks(s, &id)).await;
        assert!(calendar(&integ, &id).calendars().await.is_err());
        if again {
            e.mock.with(|s| s.consent_email = Some("pat@example.com".into()));
            integ.hub.request(Cmd::Reauth(id.clone()));
            tick_until(&mut integ, &shared, |s| !asks(s, &id)).await;
            calendar(&integ, &id).calendars().await.unwrap();
        } else {
            let mut flow = AddAccount::new();
            let asked = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
            flow.signed_in(accounts::sign_in(&e.connector, asked).await, &settings, &compose);
            let form = flow.form_mut().unwrap().clone();
            assert_eq!(accounts::commit(&form, &e.connector, &mut settings, &integ.hub, &compose).unwrap(), id);
            assert_eq!(calendar(&integ, &id).calendars().await, Err(CalendarError::NotGranted));
            assert!(!calendar(&integ, &id).granted(), "what the calendar and Settings go by");
        }
        tick_until(&mut integ, &shared, |s| accounts::has_row(&s.borrow().mailbox, &id)).await;
    }
}

/// Messages that waited for an account without a sign-in wait on, say what is missing, and
/// go by themselves after it, each once.
#[tokio::test]
async fn cmp_31_messages_wait_for_a_missing_sign_in() {
    use fini_app::integration::engine::Cmd;
    const NOW: i64 = 1_765_400_000_000;
    fini_app::compose::install_human(fini_core::HumanCaller::for_tests());
    let e = env().await;
    fini_sync::set_google_shared_client(e.secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
    let mut settings = Settings::default();
    let id = with_calendar(&mut settings);
    let outbox = e._dir.path().join("outbox-2.json");
    let held = StoredSend { release_at_ms: NOW - 1_000, ..message(id.as_str(), "held", SendState::Held) };
    JsonFileStore::new(outbox.clone()).save(&[message(id.as_str(), "queued", waiting()), held]).unwrap();
    let states = || JsonFileStore::new(outbox.clone()).load().sends.into_iter().map(|s| s.state).collect::<Vec<_>>();

    let (shared, _w) = window();
    let compose = fini_app::compose::engine(&shared);
    compose.borrow_mut().set_clock(NOW);
    fini_app::compose::use_file_store(&shared, outbox.clone());
    let mut integ = Integration::new(fini_triage::Triage::with_defaults());
    accounts::reconnect_all(&e.connector, &settings, &integ.hub, &compose);
    tick_until(&mut integ, &shared, |s| asks(s, &id)).await;
    let sent = || e.mock.requests().iter().filter(|r| r.method == "POST" && r.path.ends_with("/messages/send")).count();
    for _ in 0..4 {
        compose.borrow_mut().release_due(false);
        fini_app::compose::pump(&compose).await;
        let says = SendState::Queued { error: "Sign in again to send".into() };
        assert_eq!(states(), [says.clone(), says]);
        compose.borrow_mut().advance(16 * 60_000);
    }
    assert_eq!(sent(), 0);

    e.mock.with(|s| s.consent_email = Some("pat@example.com".into()));
    integ.hub.request(Cmd::Reauth(id.clone()));
    tick_until(&mut integ, &shared, |s| !asks(s, &id)).await;
    e.mock.script(Some("POST"), "messages/send", 200, r#"{"id":"s1","threadId":"t1"}"#, None, 2);
    for _ in 0..2 {
        compose.borrow_mut().release_due(false);
        fini_app::compose::pump(&compose).await;
        compose.borrow_mut().advance(16 * 60_000);
    }
    assert_eq!((states().len(), sent()), (0, 2));
}

/// The Keychain refuses the sign-in: the account doesn't connect, and doesn't ask for one
/// that may be there.
#[tokio::test]
async fn prv_10_a_keychain_that_refuses_is_not_a_missing_sign_in() {
    struct Refuses(Arc<dyn SecretStore>);
    impl SecretStore for Refuses {
        fn get(&self, k: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
            if k.kind == fini_core::SecretKind::GoogleRefreshToken { Err(SecretStoreError::Platform("locked".into())) } else { self.0.get(k) }
        }
        fn put(&self, k: &SecretKey, v: &SecretValue) -> Result<(), SecretStoreError> {
            self.0.put(k, v)
        }
        fn add(&self, k: &SecretKey, v: &SecretValue) -> Result<bool, SecretStoreError> {
            self.0.add(k, v)
        }
        fn delete(&self, k: &SecretKey) -> Result<bool, SecretStoreError> {
            self.0.delete(k)
        }
        fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
            self.0.keys()
        }
    }
    let e = env().await;
    let mut settings = Settings::default();
    add(&e, &mut settings).await;
    let c = Connector { secrets: Arc::new(Refuses(e.secrets.clone())), ..e.connector.clone() };
    let (shared, _w) = window();
    let integ = Integration::new(fini_triage::Triage::with_defaults());
    assert_eq!(accounts::reconnect_all(&c, &settings, &integ.hub, &fini_app::compose::engine(&shared)), 0);
}

/// Why no account can connect is known, and a later start connects them again
/// (REQ-SEC-05, D262).
#[test]
fn sec_05_the_reason_for_no_connector_is_kept() {
    use fini_app::accounts::{not_available, on, why_not, NoConnector};
    use fini_core::secret::{MemorySecretStore, SecretKey};
    let dir = tempfile::tempdir().unwrap();
    let paths = fini_store::StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let lock = fini_platform::lock::WriterLock::try_acquire(&paths.data_dir).unwrap().unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    let start = |s: &Arc<MemorySecretStore>| on(s.clone(), paths.clone(), &lock).map(drop);
    assert_eq!(start(&secrets), Ok(()));

    let key = secrets.get(&SecretKey::cache_root()).unwrap().unwrap();
    secrets.delete(&SecretKey::cache_root()).unwrap();
    assert_eq!(start(&secrets), Err(NoConnector::KeyMissing));
    assert!(secrets.is_empty());
    assert_eq!(start(&Arc::new(MemorySecretStore::without_entitlement())), Err(NoConnector::Keychain));
    // It says that it has none, and can't be asked again.
    struct Locks;
    impl SecretStore for Locks {
        fn get(&self, _: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
            Ok(None)
        }
        fn put(&self, _: &SecretKey, _: &SecretValue) -> Result<(), SecretStoreError> {
            panic!("nothing is written")
        }
        fn add(&self, _: &SecretKey, _: &SecretValue) -> Result<bool, SecretStoreError> {
            panic!("nothing is written")
        }
        fn delete(&self, _: &SecretKey) -> Result<bool, SecretStoreError> {
            panic!("nothing is deleted")
        }
        fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
            Err(SecretStoreError::Platform("keychain locked".into()))
        }
    }
    assert_eq!(on(Arc::new(Locks), paths.clone(), &lock).map(drop), Err(NoConnector::Keychain));
    secrets.put(&SecretKey::cache_root(), &key).unwrap();
    assert_eq!(start(&secrets), Ok(()));

    // Something that is no store, in its place. SQLite's text has the folder in it.
    std::fs::remove_file(paths.db()).unwrap();
    std::fs::create_dir(paths.db()).unwrap();
    assert_eq!(start(&secrets), Err(NoConnector::Store));
    let e = fini_store::Store::open_under_lock(paths.clone(), &*secrets, &lock).err().unwrap();
    let folder = dir.path().to_string_lossy().into_owned();
    assert!(e.to_string().contains(&folder), "{e}");
    assert!(!e.without_path().contains(&folder), "{}", e.without_path());

    assert_eq!(why_not(), None);
    not_available(&window().0, NoConnector::KeyMissing);
    assert_eq!(why_not(), Some(NoConnector::KeyMissing));
}

/// What the person reads when the mail on this Mac can't be opened: in the banner
/// until a click, and under Settings' + as long as it is so (D270).
#[test]
fn sec_05_the_banner_says_why_no_account_connects() {
    use fini_app::accounts::{cannot_add, not_available, NoConnector};
    for (why, line) in [
        (NoConnector::KeyMissing, "Fini can't open the mail stored on this Mac, because its key is missing from the Keychain. Quit Fini and open it again."),
        (NoConnector::Keychain, "Fini can't use the Keychain, so your accounts can't connect. Quit Fini and open it again."),
        (NoConnector::Store, "Fini can't open the mail stored on this Mac. Quit Fini and open it again."),
    ] {
        let (shared, mut w) = window();
        let said = |w: &WindowModel| w.banners().iter().filter(|b| b.text == line).count();
        assert_eq!(said(&w), 0);
        not_available(&shared, why);
        assert_eq!((said(&w), cannot_add()), (1, line));
        // Another window has it too, and a click in one takes it from both.
        let other = WindowModel::new(shared.clone(), WindowKind::Viewer);
        assert_eq!(said(&other), 1);
        w.click_banner("another line");
        assert_eq!(said(&w), 1);
        w.click_banner(line);
        assert_eq!((said(&w), said(&other), cannot_add()), (0, 0, line));
    }
}
