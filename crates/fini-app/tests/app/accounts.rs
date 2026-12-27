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
use fini_core::SecretStore;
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
    flow.signed_in(signed, &settings);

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
    flow.signed_in(accounts::sign_in(&e.connector, account.clone()).await, &settings);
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
    let wipe = accounts::remove(&account, &e.connector, &mut settings, &integ.hub, &compose);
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
    assert!(e.store.messages(&AccountId::new(account.as_str())).is_empty(), "store rows wiped");
    assert!(state(fini_app::integration::saved::STATE_KEY).is_none(), "triage state wiped, and not written back");
}

/// With the store open, each inbox message's source is sealed into the raw cache
/// when sync fetches it, `cache::on_sync` reads its structure for attachment
/// metadata, the reader's body source serves it from the store, and new windows'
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
    flow.signed_in(accounts::sign_in(&e.connector, account.clone()).await, &settings);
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
        // cache::on_sync asked for an inbox message's structure.
        if inbox.contains(id) {
            assert!(e.mock.requests().iter().any(|r| r.path.ends_with(&format!("messages/{id}")) && r.query.contains("format=full")), "{id}: on_sync ran");
        }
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
    flow.signed_in(accounts::sign_in(&e.connector, account.clone()).await, &settings);
    let form = flow.form_mut().unwrap().clone();
    accounts::commit(&form, &e.connector, &mut settings, &integ.hub, &fini_app::compose::engine(&shared)).unwrap();
    tick_until(&mut integ, &shared, |_| fini_sync::durable::fully_synced(&e.store, &account).unwrap()).await;
    Synced { e, shared, settings, integ, storage, account }
}

impl Synced {
    fn remove(&mut self, wait: std::time::Duration) -> impl std::future::Future<Output = accounts::Removal> + Send + 'static {
        accounts::remove_within(&self.account, &self.e.connector, &mut self.settings, &self.integ.hub, &fini_app::compose::engine(&self.shared), wait)
    }
    fn sources(&self) -> Vec<String> {
        let mut v: Vec<String> = self.storage.raw.files().unwrap().into_iter().map(|f| f.message_id).collect();
        v.sort();
        v
    }
    fn metas(&self) -> Vec<fini_provider::model::MessageMeta> {
        self.e.store.messages(&self.account)
    }
    fn rows(&self) -> usize {
        self.metas().len() + self.e.store.message_ids(&self.account, "sync.msg:").unwrap().len()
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
        s.integ.tick(1_765_400_000_000).await;
    };
    let (r, ()) = tokio::join!(wipe, late);
    assert!(r.unwrap().is_some());
    assert_eq!(s.rows(), 0, "what sync wrote last is still here");
}

/// Sync is held up: the removal ends all the same, and what sync still wrote
/// goes once it lets go. Until then no new account gets the id.
#[tokio::test]
async fn sec_29_a_removal_ends_though_sync_is_held_up() {
    let mut s = synced().await;
    let meta = s.metas()[0].clone();
    let r = s.remove(std::time::Duration::from_millis(50)).await.unwrap().unwrap();
    assert!(r.sources_deleted > 0);
    assert!(!s.e.mock.has_grant(MOCK_CLIENT_ID), "revoked");
    assert_eq!((s.rows(), s.sources().len()), (0, 0));
    s.e.store.put_message(&s.account, meta);
    assert_ne!(accounts::new_account_id(&s.settings), s.account, "still being removed");
    s.integ.tick(1_765_400_000_000).await;
    assert_eq!(s.rows(), 0, "what sync wrote last is still here");
    assert_eq!(accounts::new_account_id(&s.settings), s.account, "free again");
}

/// An account added while another one is being removed keeps its token and mail.
#[tokio::test]
async fn prv_29_an_id_is_not_given_out_while_its_account_is_being_removed() {
    let mut s = synced().await;
    let wipe = s.remove(LONG);
    assert_ne!(accounts::new_account_id(&s.settings), s.account);
    let (r, ()) = tokio::join!(wipe, s.integ.tick(1_765_400_000_000));
    r.unwrap();
    assert_eq!(accounts::new_account_id(&s.settings), s.account);
}

/// The wipe ends while the last clean-up runs: the id stays taken until that
/// is done too, whichever of the two ends first.
#[test]
fn sec_29_an_id_is_free_only_after_the_last_clean_up() {
    for wiped_first in [false, true] {
        let mut integ = Integration::new(fini_triage::Triage::with_defaults());
        let id = fini_core::ids::AccountId::new("google-1");
        integ.hub.disconnect(id.clone());
        let ran = Arc::new(AtomicUsize::new(0));
        let (hub, a, n) = (integ.hub.clone(), id.clone(), ran.clone());
        integ.hub.when_let_go(&id, move || {
            hub.removal_ended(&a);
            assert!(hub.is_removing(&a), "free while the clean-up still runs");
            n.fetch_add(1, Ordering::SeqCst);
        });
        if wiped_first {
            integ.hub.removal_ended(&id);
        }
        assert!(integ.hub.is_removing(&id));
        integ.remove_account(&id);
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        assert!(!integ.hub.is_removing(&id));
    }
}

/// Fini ended while a message of an account just removed was on its way. The
/// next account added gets the free id, and must not send that message or
/// save that draft.
#[tokio::test]
async fn cmp_31_a_new_account_does_not_send_what_an_old_one_left() {
    use fini_app::compose::store::{SendState, StoredSend};
    let e = env().await;
    let (shared, _w) = window();
    let mut settings = Settings::default();
    let integ = Integration::new(fini_triage::Triage::with_defaults());
    let compose = fini_app::compose::engine(&shared);
    fini_sync::set_google_shared_client(e.secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
    let mut flow = AddAccount::new();
    let account = flow.choose(ProviderKind::Gmail, e.secrets.as_ref(), &settings).unwrap();
    let old = fini_core::ids::AccountId::new(account.as_str());
    {
        let mut c = compose.borrow_mut();
        c.sends.push(StoredSend {
            key: "k".into(),
            account: account.as_str().into(),
            draft: None,
            thread: None,
            rfc822: b"From: old@example.com\r\nTo: kate@example.net\r\nSubject: Left\r\n\r\nx".to_vec(),
            release_at_ms: 0,
            state: SendState::Sending,
            done_thread: None,
            snapshot: Default::default(),
            attempts: 1,
            next_try_ms: 0,
            draft_gone: false,
            send_anyway: false,
            seen: Default::default(),
        });
        c.recover();
        let id = c.new_message(&old);
        c.get_mut(id).unwrap().body = "Left too".into();
        c.edited(id);
    }
    flow.signed_in(accounts::sign_in(&e.connector, account.clone()).await, &settings);
    let form = flow.form_mut().unwrap().clone();
    accounts::commit(&form, &e.connector, &mut settings, &integ.hub, &compose).unwrap();
    assert_eq!(form.account, account);
    let mut c = compose.borrow_mut();
    c.follow(&shared.borrow().mailbox, |a| settings.account(a.as_str()).is_some());
    c.release_due(false);
    assert_ne!(c.sends[0].state, SendState::Sending, "it goes out through the new account");
    assert_eq!(c.outbox()[0].1, "Not sent: its account was removed. Edit or Discard");
    assert!(c.composers.values().all(|c| c.account != old), "the draft is the new account's");
}
