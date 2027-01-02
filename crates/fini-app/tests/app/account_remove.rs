//! "Revoke Access and Remove…" in the main window does what Settings' − does
//! (REQ-MNU-12, REQ-PRV-29, REQ-SEC-28), and a saved reply keeps its Draft
//! marker while mail syncs (REQ-CMP-04). The real store and sync side against
//! the local Gmail mock; no network.

use fini_app::accounts::{self, AddAccount, Connector};
use fini_app::app;
use fini_app::integration::engine::Integration;
use fini_app::integration::runtime;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture::Builder;
use fini_app::state::compose::ComposeFocus;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::View;
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_app::views::settings as sv;
use fini_core::ids::ThreadId;
use fini_core::secret::MemorySecretStore;
use fini_core::{Label, SecretStore};
use fini_provider::{AccountId, ProviderKind};
use fini_store::{Store, StorePaths};
use fini_sync::test_support::{MockGmail, MOCK_CLIENT_ID, MOCK_CLIENT_SECRET};
use fini_sync::{BrowserOpener, GoogleOrigin, ManualClock, SyncStore};
use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

const NOW: u64 = 1_765_400_000_000;
const ADDRESS: &str = "pat@example.com";

/// The user's browser: signs in and clicks Allow on the mock's consent page.
struct Allow;

#[async_trait::async_trait]
impl BrowserOpener for Allow {
    async fn open(&self, url: &url::Url) {
        let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::limited(3)).build().unwrap();
        let _ = c.get(url.clone()).send().await;
    }
}

struct Rig<'a> {
    mock: Arc<MockGmail>,
    secrets: Arc<dyn SecretStore>,
    store: Arc<Store>,
    integ: Integration,
    shared: SharedRef,
    account: AccountId,
    view: gpui::Entity<MainView>,
    vcx: &'a mut VisualTestContext,
    seen: u64,
    clock: Arc<ManualClock>,
    dir: tempfile::TempDir,
}

/// A main window with one Google account, signed in and synced.
fn rig(cx: &mut TestAppContext) -> Rig<'_> {
    let rt = runtime::runtime();
    let mock = rt.block_on(MockGmail::start());
    mock.register_client(MOCK_CLIENT_ID, MOCK_CLIENT_SECRET);
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    fini_sync::set_google_shared_client(secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") }, secrets.as_ref()).unwrap());
    let clock = ManualClock::new(NOW);
    accounts::install(Connector {
        origin: GoogleOrigin::Local(mock.origin()),
        secrets: secrets.clone(),
        opener: Arc::new(Allow),
        clock: clock.clone(),
        store: store.clone() as Arc<dyn SyncStore>,
        wipe: Some(store.clone()),
    });
    let c = accounts::connector().unwrap();
    let integ = Integration::new(fini_triage::Triage::with_defaults());
    runtime::install(integ.hub.clone());

    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(Builder::default().build(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let (s2, d2) = (shared.clone(), dir.path().join("settings"));
    cx.update(|cx| {
        app::init(cx, s2);
        sv::init_in(cx, d2.clone(), d2.join("keymap.json"));
    });

    let compose = fini_app::compose::engine(&shared);
    let account = {
        let mut s = shared.borrow_mut();
        let mut flow = AddAccount::new();
        let account = flow.choose(ProviderKind::Gmail, secrets.as_ref(), &s.settings).unwrap();
        flow.signed_in(rt.block_on(accounts::sign_in(&c, account.clone())), &s.settings, &compose);
        let form = flow.form_mut().unwrap().clone();
        accounts::commit(&form, &c, &mut s.settings, &integ.hub, &compose).unwrap();
        account
    };
    let s3 = shared.clone();
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(900.)));
    let mut r = Rig { mock, secrets, store, integ, shared, account, view, vcx, seen: 0, clock, dir };
    for _ in 0..20 {
        r.tick();
        if accounts::has_row(&r.shared.borrow().mailbox, &r.account) {
            break;
        }
    }
    assert!(r.listed(), "the account has synced");
    r
}

impl Rig<'_> {
    /// One pass of the sync side, mirrored into the window.
    fn tick(&mut self) {
        runtime::runtime().block_on(self.integ.tick(NOW as i64));
        self.seen = runtime::mirror_if_changed(&self.integ.hub, &self.shared, self.seen);
        self.vcx.update(|w, _| w.refresh());
        self.vcx.run_until_parked();
    }
    fn run(&mut self, cmd: &'static str, arg: Option<String>) {
        self.view.update_in(self.vcx, |v, w, cx| v.run(cmd, arg.as_deref(), w, cx));
        self.vcx.run_until_parked();
    }
    /// The menu command, the address typed, and the dialog's button.
    fn remove(&mut self, typed: &str) {
        self.run("fini.account.remove", Some(self.account.to_string()));
        self.view.update(self.vcx, |v, cx| {
            v.model.edit(Some(typed));
            cx.notify();
        });
        self.vcx.run_until_parked();
        let b = self.vcx.debug_bounds("dialog-confirm").expect("the dialog is drawn");
        self.vcx.simulate_click(b.center(), Modifiers::none());
        self.vcx.run_until_parked();
    }
    /// Wait for what the window says once the removal has finished.
    fn said(&mut self) -> String {
        for _ in 0..500 {
            if let Some(b) = self.view.read_with(self.vcx, |v, _| v.model.banners().last().cloned()) {
                return b.text;
            }
            // The sync side goes on meanwhile, as in the app.
            runtime::runtime().block_on(self.integ.tick(NOW as i64));
            std::thread::sleep(Duration::from_millis(10));
            self.vcx.executor().advance_clock(Duration::from_millis(60));
            self.vcx.run_until_parked();
        }
        String::new()
    }
    fn listed(&self) -> bool {
        self.shared.borrow().mailbox.accounts.iter().any(|a| a.id() == &self.account)
    }
    fn in_settings(&self) -> bool {
        self.shared.borrow().settings.account(self.account.as_str()).is_some()
    }
    fn token(&self) -> bool {
        self.secrets.get(&fini_sync::google_refresh_token_key(&self.account)).unwrap().is_some()
    }
    fn settings_file(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("settings/settings.json")).unwrap_or_default()
    }
    fn untouched(&self) {
        assert!(self.listed() && self.in_settings() && self.token());
        assert!(self.mock.has_grant(MOCK_CLIENT_ID));
        assert!(!self.store.messages(&self.account).unwrap().messages.is_empty());
    }
}

impl Drop for Rig<'_> {
    fn drop(&mut self) {
        runtime::uninstall();
    }
}

#[gpui::test]
fn mnu_12_revoke_and_remove_revokes_wipes_and_the_account_stays_gone(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.untouched();
    r.view.update(r.vcx, |v, _| v.model.filter = vec![v.model.shared.borrow().mailbox.accounts[0].id().clone()]);
    r.remove(ADDRESS);
    let said = r.said();
    assert!(!r.mock.has_grant(MOCK_CLIENT_ID), "revoked at Google");
    assert!(!r.token(), "its Keychain items are deleted");
    assert!(r.store.messages(&r.account).unwrap().messages.is_empty(), "its mail is wiped");
    assert!(!r.in_settings());
    assert_eq!(said, format!("Removed {ADDRESS}."));
    accounts::leaving::settle(&r.integ.hub, &r.shared);
    r.vcx.update(|_, cx| sv::poll(cx));
    assert!(!r.settings_file().contains(ADDRESS), "and saved so");
    for _ in 0..3 {
        r.tick();
        assert!(!r.listed(), "gone, and it stays gone");
    }
    assert!(!r.integ.accounts.contains_key(&r.account));
    assert!(r.view.read_with(r.vcx, |v, _| v.model.filter.is_empty()), "the window no longer shows only that account");
    // Clicking the line dismisses it for good, with no account left.
    r.view.update(r.vcx, |v, _| v.model.click_banner(&said));
    r.integ.hub.bump();
    r.tick();
    assert!(r.view.read_with(r.vcx, |v, _| v.model.banners().is_empty()));
}

#[gpui::test]
fn mnu_12_a_wrong_address_removes_nothing(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.remove("pat@example.co");
    r.tick();
    r.untouched();
    assert!(r.view.read_with(r.vcx, |v, _| v.model.dialog.is_some()), "the dialog still waits");
}

#[gpui::test]
fn mnu_12_a_failed_revoke_is_said(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.mock.go_offline();
    r.remove(ADDRESS);
    let said = r.said();
    assert!(said.starts_with(&format!("Removed {ADDRESS} from this Mac, but its access could not be revoked: ")), "{said}");
    r.tick();
    assert!(!r.listed() && !r.in_settings() && !r.token());
}

#[gpui::test]
fn mnu_12_without_sync_the_account_stays(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    runtime::uninstall();
    r.remove(ADDRESS);
    let said = r.said();
    r.untouched();
    assert_eq!(said, "Sync is not running");
}

/// Settings could not be written: nothing was deleted, closed or stopped, and
/// the account goes on as before.
#[gpui::test]
fn sec_29_without_the_settings_write_the_account_goes_on(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let mut r = rig(cx);
    let t = reply(&mut r);
    let before = r.shared.borrow().settings.clone();
    // As the store last wrote it: the account is in the file.
    r.vcx.update(|_, cx| sv::change(cx, &fini_app::app::shared(cx), |_| Ok(()))).unwrap();
    let file = r.settings_file();
    let dir = r.dir.path().join("settings");
    let rights = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
    rights(0o500);
    r.remove(ADDRESS);
    rights(0o700);
    let said = r.said();
    assert!(said.starts_with("The account was not removed: "), "{said}");
    r.untouched();
    assert_eq!(r.shared.borrow().settings, before);
    assert_eq!(r.settings_file(), file);
    let compose = fini_app::compose::engine(&r.shared);
    assert!(compose.borrow().backends.contains_key(&r.account), "it still sends and saves");
    assert!(compose.borrow().composers.values().any(|c| c.body.contains("Half-written reply")), "the draft is open");
    assert!(r.view.read_with(r.vcx, |v, _| v.model.compose.is_some()), "in its window");
    for _ in 0..3 {
        r.tick();
    }
    r.untouched();
    assert!(r.integ.accounts.contains_key(&r.account), "sync has it");
    assert!(marked(&mut r, &t));
}

/// The account leaves the file and its mark comes in with one write, before
/// anything is deleted; the mark leaves once nothing is left.
#[gpui::test]
fn sec_29_the_mark_is_written_first_and_goes_last(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    // Sync does not run: it has not let go yet, so nothing is wiped.
    r.remove(ADDRESS);
    let file: serde_json::Value = serde_json::from_str(&r.settings_file()).unwrap();
    assert_eq!(file["accounts"], serde_json::json!([]));
    assert_eq!(file["removing"], serde_json::json!([{ "id": r.account.as_str(), "address": ADDRESS }]));
    assert!(r.token() && !r.store.messages(&r.account).unwrap().messages.is_empty(), "nothing deleted yet");
    assert_eq!(r.said(), format!("Removed {ADDRESS}."));
    accounts::leaving::settle(&r.integ.hub, &r.shared);
    r.vcx.update(|_, cx| sv::poll(cx));
    let text = r.settings_file();
    assert!(!text.contains("removing") && !text.contains(ADDRESS), "{text}");
}

/// The start goes on at once; the clean-up comes later, in the background.
#[gpui::test]
fn sec_29_the_start_does_not_wait_for_the_clean_up(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.shared.borrow_mut().settings.remove_account(r.account.as_str()).unwrap();
    let c = accounts::connector().unwrap();
    let (shared, hub) = (r.shared.clone(), r.integ.hub.clone());
    // An invite in another account's mail, whose event is in this one's calendar.
    let other = AccountId::new("google-9");
    shared.borrow_mut().settings.add_account(other.as_str(), ProviderKind::Gmail, "sam@example.com", "Sam", fini_core::account::Ownership::Mine);
    hub.set_addresses(&shared.borrow().settings);
    let desktop = Arc::new(fini_app::attachments::desktop::RecordingDesktop::default());
    fini_app::storage::Storage::new(r.store.clone(), desktop, r.dir.path().join("Downloads")).install(Some(&hub));
    let answer = serde_json::json!({ "answer": "yes", "calendar": r.account.as_str() });
    r.store.put_state(&other, "invite:u-1", answer.to_string().as_bytes()).unwrap();
    let after = Duration::from_secs(1);
    r.vcx.update(|_, cx| accounts::leaving::finish(cx, &shared, &c, &hub, vec![], after));
    std::thread::sleep(after / 2);
    assert!(r.token() && !r.store.messages(&r.account).unwrap().messages.is_empty(), "nothing done while the window opens");
    for _ in 0..500 {
        if r.integ.hub.wiped.lock().unwrap().contains(&r.account) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        r.vcx.executor().advance_clock(Duration::from_millis(60));
        r.vcx.run_until_parked();
    }
    let invite = String::from_utf8(r.store.state_with_prefix(&other, "invite:").unwrap()[0].1.clone()).unwrap();
    fini_app::storage::uninstall();
    assert!(!invite.contains(r.account.as_str()), "that calendar cannot be asked any more: {invite}");
    assert!(!r.token() && r.store.messages(&r.account).unwrap().messages.is_empty());
    r.vcx.executor().advance_clock(Duration::from_millis(60));
    r.vcx.run_until_parked();
    assert!(r.shared.borrow().mailbox.notices.is_empty(), "and says nothing");
    assert!(accounts::leaving::AFTER >= Duration::from_secs(5));
}

/// Live mail has no Trash or Spam count and nothing empties them yet: the
/// palette and the menus don't offer it.
#[gpui::test]
fn mnu_08_empty_trash_and_spam_are_not_offered(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let offered = r.view.read_with(r.vcx, |v, _| v.model.palette_entries().into_iter().map(|e| e.title).filter(|t| t.starts_with("Empty ")).collect::<Vec<_>>());
    assert!(offered.is_empty(), "{offered:?}");
    r.run("fini.empty_trash", None);
    assert!(r.view.read_with(r.vcx, |v, _| v.model.dialog.is_none()));
}

// ---- the Draft marker ---------------------------------------------------

/// Reply to the first received conversation, type, and return its id.
fn reply(r: &mut Rig) -> ThreadId {
    let t = r.view.update(r.vcx, |v, _| {
        v.model.go(View::AllMail);
        let mb = v.model.shared.clone();
        let received = |t: &ThreadId| mb.borrow().mailbox.thread_messages(t).iter().all(|m| !m.labels.contains(&Label::Draft) && !m.labels.contains(&Label::Sent));
        let (i, t) = v.model.rows().into_iter().map(|r| r.thread).enumerate().find(|(_, t)| received(t)).expect("a received conversation");
        v.model.place_cursor(i, Some(t.clone()));
        t
    });
    r.run("fini.reply", None);
    crate::arrive::arrive(&r.shared);
    r.view.update(r.vcx, |v, _| {
        v.model.compose.as_mut().expect("a composer").draft.focus = ComposeFocus::Body;
        v.model.edit(Some("Half-written reply"));
    });
    r.run("fini.compose.tick", None);
    t
}

/// Whether the conversation carries the Draft marker after mail synced.
fn marked(r: &mut Rig, t: &ThreadId) -> bool {
    r.integ.hub.bump();
    r.tick();
    r.shared.borrow().mailbox.thread_messages(t).iter().any(|m| m.labels.contains(&Label::Draft))
}

fn pump(r: &Rig) {
    runtime::runtime().block_on(fini_app::compose::pump(&fini_app::compose::engine(&r.shared)));
}

#[gpui::test]
fn cmp_04_the_draft_marker_outlives_a_sync_until_the_draft_is_discarded(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    r.run("fini.compose.close", None);
    assert!(marked(&mut r, &t), "kept while the save is on its way");
    pump(&r);
    assert!(marked(&mut r, &t), "and once it is saved");
    // Every other conversation is unmarked.
    let others = r.shared.borrow().mailbox.messages.values().filter(|m| m.thread_id != t && m.labels.contains(&Label::Draft)).count();
    let synced = r.mock.with(|s| s.messages.values().filter(|m| m.thread_id != t.as_str() && m.labels.contains("DRAFT")).count());
    assert_eq!(others, synced);
    r.run("fini.reply", None); // reopens it
    r.run("fini.compose.discard", None);
    assert!(!marked(&mut r, &t), "gone at once");
    pump(&r);
    assert!(!marked(&mut r, &t), "and it stays gone");
}

#[gpui::test]
fn cmp_04_the_draft_marker_goes_when_the_reply_is_sent_and_comes_back_on_undo(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    r.run("fini.compose.save", None);
    pump(&r);
    assert!(marked(&mut r, &t));
    r.run("fini.send", None);
    assert!(!fini_app::compose::engine(&r.shared).borrow().held_keys().is_empty(), "the send is held");
    assert!(!marked(&mut r, &t), "a held send is no draft");
    r.run("fini.undo_send", None);
    assert!(marked(&mut r, &t), "cancelled: it is a draft again");
}

/// Gmail's own copy of the draft carries the Draft label. Once the draft is
/// discarded here that copy is no longer marked, before Gmail's next sync.
#[gpui::test]
fn cmp_04_a_synced_copy_of_a_discarded_draft_is_not_marked(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    r.run("fini.compose.close", None);
    pump(&r);
    let copy = |r: &Rig| r.shared.borrow().mailbox.thread_messages(&t).iter().filter(|m| m.labels.contains(&Label::Draft)).count();
    r.clock.advance(120_000);
    assert!(marked(&mut r, &t));
    assert_eq!(copy(&r), 1, "the copy is the thread's last message");
    let synced = r.store.messages(&r.account).unwrap().messages.iter().filter(|m| m.provider_thread_id == t.as_str() && m.mailboxes.iter().any(|l| l == "DRAFT")).count();
    assert_eq!(synced, 1, "Gmail's copy has synced");
    r.run("fini.reply", None);
    r.run("fini.compose.discard", None);
    assert!(!marked(&mut r, &t), "discarded, the provider not yet told");
    pump(&r);
    assert!(!marked(&mut r, &t), "deleted there, not yet synced");
}

/// Opening the conversation marks it read, which takes its messages afresh
/// from the sync side: the marker is put back with them.
#[gpui::test]
fn cmp_04_the_draft_marker_outlives_marking_the_conversation_read(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    r.run("fini.compose.close", None);
    r.run("fini.toggle_read", None);
    assert!(r.shared.borrow().mailbox.is_unread(&t), "unread again");
    let hub = r.integ.hub.clone();
    r.view.update(r.vcx, |v, _| assert!(fini_app::inbox::mark_read_quietly(&hub, &v.model, &t)));
    let mb = &r.shared.borrow().mailbox;
    assert!(!mb.is_unread(&t));
    assert!(mb.thread_messages(&t).iter().any(|m| m.labels.contains(&Label::Draft)));
}

/// The app's UI loop over the window, with nothing coming from sync.
struct Idle(runtime::UiLoop);

impl Idle {
    fn new(r: &mut Rig) -> Idle {
        let mut i = Idle(runtime::UiLoop::new(r.integ.hub.clone(), r.shared.clone()));
        i.settle(r);
        i
    }
    fn pass(&mut self, r: &mut Rig) -> bool {
        let asked = TestAppContext::update(r.vcx, |cx| self.0.pass(cx, 0));
        r.vcx.run_until_parked();
        asked
    }
    /// Pass until there is nothing to do: at once, and for good.
    fn settle(&mut self, r: &mut Rig) {
        self.pass(r);
        self.pass(r); // a body the first frame asked for
        for _ in 0..5 {
            assert!(!self.pass(r), "an idle window is left alone");
        }
    }
    /// Whether the conversation carries the marker once the loop has seen what happened.
    fn marked(&mut self, r: &mut Rig, t: &ThreadId) -> bool {
        self.settle(r);
        r.shared.borrow().mailbox.thread_messages(t).iter().any(|m| m.labels.contains(&Label::Draft))
    }
}

/// What compose does moves the marker though no mail synced and nothing said
/// that it changed; between those the window is not mirrored again.
#[gpui::test]
fn cmp_04_an_idle_window_follows_compose_with_the_draft_marker(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    let mut idle = Idle::new(&mut r);
    r.run("fini.compose.save", None);
    assert!(idle.marked(&mut r, &t), "saving");
    pump(&r);
    assert!(idle.marked(&mut r, &t), "saved");
    r.run("fini.send", None);
    assert!(!idle.marked(&mut r, &t), "a held send is no draft");
    r.run("fini.undo_send", None);
    assert!(idle.marked(&mut r, &t), "the send was undone");
    r.run("fini.compose.discard", None);
    assert!(!idle.marked(&mut r, &t), "discarded");
    pump(&r);
    assert!(!idle.marked(&mut r, &t), "deleted");
}

/// The same for what compose learns by itself, such as the list of drafts
/// saved elsewhere, also when the conversation is marked read in between.
#[gpui::test]
fn cmp_04_an_idle_window_follows_the_known_drafts(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = r.view.update(r.vcx, |v, _| {
        v.model.go(View::AllMail);
        let s = v.model.shared.borrow();
        let plain = s.mailbox.threads.iter().find(|t| s.mailbox.thread_messages(&t.id).iter().all(|m| !m.labels.contains(&Label::Draft)));
        plain.expect("a conversation without a draft").id.clone()
    });
    let mut idle = Idle::new(&mut r);
    assert!(!idle.marked(&mut r, &t));
    let eng = fini_app::compose::engine(&r.shared);
    let known = |r: &Rig| fini_app::compose::engine::KnownDraft {
        account: r.account.clone(),
        draft: "elsewhere".into(),
        message: "elsewhere-m".into(),
        thread: Some(t.to_string()),
    };
    eng.borrow_mut().known_drafts.push(known(&r));
    assert!(idle.pass(&mut r), "drawn by the next pass");
    assert!(idle.marked(&mut r, &t));
    eng.borrow_mut().known_drafts.clear();
    assert!(idle.pass(&mut r));
    assert!(!idle.marked(&mut r, &t));

    // The draft goes just before the conversation is marked read, which marks
    // its messages again: the marker still goes with the next pass.
    eng.borrow_mut().known_drafts.push(known(&r));
    assert!(idle.marked(&mut r, &t));
    let hub = r.integ.hub.clone();
    let other = r.view.update(r.vcx, |v, _| {
        // Not one from the Screener: reading that changes who waits there, and mirrors.
        let s = v.model.shared.borrow();
        let waits = |x: &ThreadId| s.mailbox.thread_messages(x).iter().any(|m| m.labels.contains(&Label::Screener));
        let other = s.mailbox.threads.iter().map(|x| x.id.clone()).find(|x| *x != t && !waits(x)).expect("another conversation");
        other
    });
    {
        let mut t = hub.triage.lock().unwrap();
        let (k, _) = t.inbox.messages().find(|(_, m)| m.thread_id == other).expect("its message");
        let k = k.clone();
        t.inbox.apply_delta(&k.account, &fini_core::LabelDelta { message: k.message.clone(), add: [Label::Unread].into(), remove: Default::default() });
    }
    assert!(idle.marked(&mut r, &t) && r.shared.borrow().mailbox.is_unread(&other));
    eng.borrow_mut().known_drafts.clear();
    r.view.update(r.vcx, |v, _| assert!(fini_app::inbox::mark_read_quietly(&hub, &v.model, &other)));
    assert!(!idle.marked(&mut r, &t), "no marker is left behind");

    // While compose is at work the loop waits, and catches up after.
    eng.borrow_mut().known_drafts.push(known(&r));
    {
        let _busy = eng.borrow_mut();
        let current = fini_app::integration::mirror::is_current(&hub, &r.shared);
        assert!(current, "not asked while compose runs");
    }
    assert!(idle.marked(&mut r, &t));
}

/// "Sending in N s" and a queued send's retry run on compose's own ticker: it
/// draws the window as each second goes by though the UI loop has nothing to
/// do, not at a tick that leaves the words as they were, and stops once
/// nothing waits.
#[gpui::test]
fn cmp_40_the_send_countdown_draws_an_idle_window_by_itself(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    reply(&mut r);
    r.run("fini.compose.save", None);
    pump(&r);
    let eng = fini_app::compose::engine(&r.shared);
    let now = eng.borrow().now();
    eng.borrow_mut().set_clock(now);
    r.run("fini.send", None);
    let mut idle = Idle::new(&mut r);
    let frames = |r: &mut Rig| r.view.update(r.vcx, |v, _| v.frames);
    let mut tick = |r: &mut Rig| {
        let before = frames(r);
        eng.borrow_mut().advance(500);
        r.vcx.executor().advance_clock(Duration::from_millis(500));
        r.vcx.run_until_parked();
        frames(r) - before
    };
    tick(&mut r);
    for _ in 0..3 {
        let drawn = [tick(&mut r), tick(&mut r)];
        assert!(drawn.iter().any(|n| *n > 0), "a send is held: each second draws");
        assert!(drawn.contains(&0), "a tick with the same words does not: {drawn:?}");
        assert!(!idle.pass(&mut r), "and the loop does not");
    }
    r.run("fini.undo_send", None);
    r.run("fini.compose.close", None); // and with it the caret, which blinks
    pump(&r);
    idle.settle(&mut r);
    for _ in 0..3 {
        tick(&mut r);
    }
    assert_eq!(tick(&mut r), 0, "nothing waits: nothing draws");
}

/// A message that met no network, on an app where nothing else happens: when
/// its account comes back it goes out, and the Outbox and the footer say so.
#[gpui::test]
fn cmp_31_an_idle_app_sends_a_waiting_message_when_its_account_returns(cx: &mut TestAppContext) {
    use fini_send::mock::{offline_url, MockGmail as MockSend, StaticTokens};
    fini_app::compose::install_human(fini_core::HumanCaller::for_tests());
    let mut r = rig(cx);
    let eng = fini_app::compose::engine(&r.shared);
    let server = MockSend::start();
    let network = |r: &Rig, url: String| {
        let send = Arc::new(fini_send::GmailSendProvider::with_base_url(url, Arc::new(StaticTokens("ya29.test"))));
        eng.borrow_mut().backends.get_mut(&r.account).unwrap().send = send;
    };
    let sync = |r: &Rig, state: fini_sync::SyncState| r.integ.hub.status.lock().unwrap().get_mut(&r.account).unwrap().state = state;
    // Compose's own ticker, and the provider calls it started.
    let tick = |r: &mut Rig| {
        r.vcx.executor().advance_clock(Duration::from_millis(500));
        r.vcx.run_until_parked();
        pump(r);
    };
    network(&r, offline_url());
    reply(&mut r);
    r.run("fini.send", None);
    r.view.update(r.vcx, |v, cx| {
        v.model.go(View::Outbox);
        cx.notify();
    });
    eng.borrow_mut().advance(10_001);
    tick(&mut r);
    assert_eq!(eng.borrow().sends.len(), 1, "it met no network and waits");
    let mut idle = Idle::new(&mut r);
    let footer = |r: &mut Rig| r.view.update(r.vcx, |v, _| v.model.footer_status());

    sync(&r, fini_sync::SyncState::Offline);
    assert!(idle.pass(&mut r));
    tick(&mut r);
    idle.settle(&mut r);
    assert_eq!(eng.borrow().outbox()[0].1, "Offline — will send");
    assert!(footer(&mut r).starts_with("Offline"));
    assert!(r.vcx.debug_bounds("outbox-row-0").is_some(), "the Outbox lists it");

    // The account returns. Nothing else happens, and no time passes for the message.
    network(&r, server.url.clone());
    sync(&r, fini_sync::SyncState::Ok);
    assert!(idle.pass(&mut r), "the footer is drawn");
    assert!(!footer(&mut r).starts_with("Offline"));
    tick(&mut r);
    assert_eq!(server.sent.lock().unwrap().len(), 1, "sent, once");
    tick(&mut r);
    assert!(eng.borrow().sends.is_empty());
    assert!(r.vcx.debug_bounds("outbox-row-0").is_none(), "the drawn Outbox is empty");
    idle.settle(&mut r);
    tick(&mut r);
    assert_eq!(server.sent.lock().unwrap().len(), 1);
}

// ------------------------- drafts changed on another device (REQ-CMP-10)

impl Rig<'_> {
    fn drafts(&self) -> Arc<dyn fini_provider::Provider> {
        fini_app::compose::engine(&self.shared).borrow().backends[&self.account].drafts.clone()
    }
    /// The next sync, what the loop makes of it, and compose's own ticker.
    fn synced(&mut self, ui: &mut Idle) {
        self.clock.advance(60_000);
        runtime::runtime().block_on(self.integ.tick(NOW as i64));
        self.settled(ui);
    }
    fn settled(&mut self, ui: &mut Idle) {
        for _ in 0..3 {
            ui.pass(self);
            pump(self);
            self.vcx.executor().advance_clock(Duration::from_millis(500));
            self.vcx.run_until_parked();
        }
    }
    fn body(&mut self) -> String {
        self.in_reply(|v, _, _| v.model.compose.as_ref().unwrap().draft.body.text.clone())
    }
    /// The one window with a composer: the main one, or the reply's own once
    /// its conversation is gone for good (D205).
    fn in_reply<T>(&mut self, f: impl FnOnce(&mut MainView, &mut gpui::Window, &mut gpui::Context<MainView>) -> T) -> T {
        self.vcx.run_until_parked();
        let own = self.compose_windows();
        let here = self.view.read_with(self.vcx, |v, _| v.model.compose.is_some());
        assert_eq!(own.len() + here as usize, 1, "one composer");
        let r = match own.first() {
            Some(w) => TestAppContext::update(self.vcx, |cx| w.update(cx, f)).unwrap(),
            None => self.view.update_in(self.vcx, f),
        };
        self.vcx.run_until_parked();
        r
    }
    /// Type into the reply, and save it.
    fn write(&mut self, text: &str) {
        self.in_reply(|v, w, cx| {
            v.model.edit(Some(text));
            v.run("fini.compose.tick", None, w, cx);
            v.run("fini.compose.save", None, w, cx);
        });
    }
    fn on_phone(&self, draft: &str, thread: &ThreadId, text: &str) {
        let rfc822 = format!("From: {ADDRESS}\r\nTo: kate@client.example\r\nSubject: Re: Plans\r\n\r\n{text}\r\n").into_bytes();
        let content = fini_provider::model::DraftContent { rfc822, thread_id: Some(thread.to_string()) };
        runtime::runtime().block_on(self.drafts().update_draft(draft, &content)).unwrap();
    }
    /// A saved reply that is open: its thread and draft.
    fn saved_reply(&mut self) -> (ThreadId, String) {
        let t = reply(self);
        self.run("fini.compose.save", None);
        pump(self);
        let d = runtime::runtime().block_on(self.drafts().list_drafts()).unwrap();
        let d = d.into_iter().find(|d| d.thread_id.as_deref() == Some(t.as_str())).expect("saved");
        (t, d.provider_draft_id)
    }
}

/// Nobody touches the Mac: the next sync brings the phone's text.
#[gpui::test]
fn cmp_10_the_next_sync_shows_what_the_phone_wrote(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let (t, draft) = r.saved_reply();
    let mut ui = Idle(runtime::UiLoop::new(r.integ.hub.clone(), r.shared.clone()));
    r.settled(&mut ui);
    assert!(r.body().contains("Half-written reply"));
    r.on_phone(&draft, &t, "Finished on the phone");
    r.settled(&mut ui);
    assert!(r.body().contains("Half-written reply"), "not before a sync");
    r.synced(&mut ui);
    assert_eq!(r.body().trim(), "Finished on the phone");
    let eng = fini_app::compose::engine(&r.shared);
    let said: Vec<String> = eng.borrow().composers.values().flat_map(|c| c.warnings.clone()).collect();
    assert_eq!(said.len(), 1, "a line says so: {said:?}");
    assert!(r.vcx.debug_bounds("compose-conflict").is_none());
}

/// Typed here and not saved yet when the sync finds the phone's version.
#[gpui::test]
fn cmp_10_the_next_sync_asks_when_both_changed(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let (t, draft) = r.saved_reply();
    let mut ui = Idle(runtime::UiLoop::new(r.integ.hub.clone(), r.shared.clone()));
    r.settled(&mut ui);
    // The clock stands still: only the sync can make Fini save.
    let eng = fini_app::compose::engine(&r.shared);
    let now = eng.borrow().now();
    eng.borrow_mut().set_clock(now);
    r.on_phone(&draft, &t, "Finished on the phone");
    r.view.update(r.vcx, |v, _| v.model.edit(Some(" and more")));
    r.run("fini.compose.tick", None);
    assert!(r.vcx.debug_bounds("compose-conflict").is_none());
    r.synced(&mut ui);
    assert!(r.vcx.debug_bounds("compose-conflict").is_some(), "the banner is drawn");
    assert!(r.body().contains("and more"), "with Fini's text under it");
    let of_thread = runtime::runtime().block_on(r.drafts().list_drafts()).unwrap().into_iter().filter(|d| d.thread_id.as_deref() == Some(t.as_str())).count();
    assert_eq!(of_thread, 2, "both are in Gmail");
}

/// A reply begun on the phone marks its row, until it is gone there. It is
/// found at the start too, before any sync.
#[gpui::test]
fn cmp_04_a_reply_begun_on_the_phone_marks_its_row(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    r.run("fini.compose.discard", None);
    pump(&r);
    let mut ui = Idle(runtime::UiLoop::new(r.integ.hub.clone(), r.shared.clone()));
    r.settled(&mut ui);
    let known = |r: &Rig| fini_app::compose::engine(&r.shared).borrow().known_drafts.iter().any(|k| k.thread.as_deref() == Some(t.as_str()));
    assert!(!known(&r));
    let content = fini_provider::model::DraftContent { rfc822: b"Subject: Re: Plans\r\n\r\nLater\r\n".to_vec(), thread_id: Some(t.to_string()) };
    let d = runtime::runtime().block_on(r.drafts().create_draft(&content)).unwrap();
    r.synced(&mut ui);
    assert!(known(&r) && ui.marked(&mut r, &t));
    runtime::runtime().block_on(r.drafts().delete_draft(&d.provider_draft_id)).unwrap();
    // A list that fails changes nothing: the marker does not come and go.
    r.mock.script(Some("GET"), "/drafts", 500, "{}", None, 100);
    r.synced(&mut ui);
    assert!(known(&r) && ui.marked(&mut r, &t));
    r.mock.with(|s| s.clear_scripts());
    r.synced(&mut ui);
    // Compose names the conversation no more, and the draft's own message has
    // left with the sync: the marker goes.
    assert!(!known(&r) && !ui.marked(&mut r, &t));
    let marks = fini_app::compose::engine(&r.shared).borrow().draft_marks();
    assert!(marks.replies.iter().all(|(_, x)| *x != t));
}

/// The list can come before the draft's own message has synced: a received
/// message then carries the marker, and the row opens the draft all the same.
#[gpui::test]
fn cmp_47_a_draft_opens_before_its_message_has_synced(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    r.run("fini.compose.discard", None);
    pump(&r);
    let content = fini_provider::model::DraftContent { rfc822: format!("From: {ADDRESS}\r\nTo: kate@client.example\r\nSubject: Re: Plans\r\n\r\nBegun on the phone\r\n").into_bytes(), thread_id: Some(t.to_string()) };
    runtime::runtime().block_on(r.drafts().create_draft(&content)).unwrap();
    let eng = fini_app::compose::engine(&r.shared);
    eng.borrow_mut().sync_drafts(&r.account);
    pump(&r);
    let mut ui = Idle(runtime::UiLoop::new(r.integ.hub.clone(), r.shared.clone()));
    assert!(ui.marked(&mut r, &t));
    r.view.update(r.vcx, |v, _| {
        v.model.go(View::Drafts);
        let i = v.model.rows().into_iter().position(|x| x.thread == t).expect("listed under Drafts");
        v.model.place_cursor(i, Some(t.clone()));
    });
    r.run("fini.open", None);
    r.settled(&mut ui);
    let bodies: Vec<String> = eng.borrow().composers.values().map(|c| c.body.trim().to_string()).collect();
    assert_eq!(bodies, ["Begun on the phone"]);
}

#[gpui::test]
fn cmp_10_drafts_are_looked_at_once_an_account_is_connected(cx: &mut TestAppContext) {
    let r = rig(cx);
    let eng = fini_app::compose::engine(&r.shared);
    let asked = eng.borrow().jobs.iter().filter(|j| matches!(j, fini_app::compose::engine::Job::ListDrafts { .. })).count();
    assert_eq!(asked, 1);
}

/// The conversation is deleted for good while a reply to it is being written:
/// the text stays, and is saved as a draft of its own.
#[gpui::test]
fn a_reply_outlives_the_conversation_it_answers(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    let ids: Vec<String> = r.shared.borrow().mailbox.thread_messages(&t).iter().map(|m| m.id.to_string()).collect();
    ids.iter().for_each(|id| r.mock.external_delete(id));
    r.clock.advance(60_000);
    r.tick();
    assert!(r.shared.borrow().mailbox.thread(&t).is_none(), "the conversation is gone");
    assert_eq!((r.body().as_str(), r.compose_windows().len()), ("Half-written reply", 1), "in its own window");
    for status in [404, 400] {
        // Google does not document which of the two it answers.
        if status == 400 {
            r.mock.script(Some("PUT"), "/drafts", 400, "{}", None, 1);
        }
        r.write(", more");
        pump(&r);
    }
    let saved = r.mock.with(|s| s.messages.values().filter(|m| String::from_utf8_lossy(&m.raw).contains("Half-written reply, more")).count());
    assert_eq!(saved, 1, "one draft, however often it is saved");
    assert!(r.mock.with(|s| s.messages.values().any(|m| String::from_utf8_lossy(&m.raw).contains("Half-written reply, more, more"))));
    let eng = fini_app::compose::engine(&r.shared);
    assert!(crate::compose::said(&r.shared, &eng).is_empty(), "{:?}", crate::compose::said(&r.shared, &eng));
}

/// Each save of a draft replaces its message in Gmail: the one before leaves
/// the open conversation with the next sync.
#[gpui::test]
fn older_versions_of_a_draft_do_not_pile_up_in_its_conversation(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    let answered = r.shared.borrow().mailbox.thread_messages(&t).len();
    for _ in 0..4 {
        r.view.update(r.vcx, |v, _| v.model.edit(Some(" more")));
        r.run("fini.compose.tick", None);
        r.run("fini.compose.save", None);
        pump(&r);
        r.clock.advance(60_000);
        r.tick();
        assert_eq!(r.shared.borrow().mailbox.thread_messages(&t).len(), answered + 1);
    }
}

/// A draft that lost its conversation is still the same draft: the next list
/// is no change made elsewhere, and its row opens the text that is here.
#[gpui::test]
fn cmp_10_a_draft_without_its_conversation_is_still_the_same_draft(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    let mut ui = Idle(runtime::UiLoop::new(r.integ.hub.clone(), r.shared.clone()));
    let ids: Vec<String> = r.shared.borrow().mailbox.thread_messages(&t).iter().map(|m| m.id.to_string()).collect();
    ids.iter().for_each(|id| r.mock.external_delete(id));
    r.synced(&mut ui);
    let mut draft = None;
    let eng = fini_app::compose::engine(&r.shared);
    for n in 0..3 {
        r.write(", more");
        pump(&r);
        r.synced(&mut ui);
        let e = eng.borrow();
        let c: Vec<_> = e.composers.values().collect();
        assert_eq!(c.len(), 1, "round {n}");
        let id = c[0].draft_id.clone().expect("saved");
        assert_eq!(*draft.get_or_insert(id.clone()), id, "round {n}");
        assert!(c[0].warnings.is_empty() && c[0].conflict.is_none() && !c[0].dirty(), "round {n}: {:?}", c[0].warnings);
        assert!(e.notices.is_empty() && r.shared.borrow().mailbox.notices.is_empty(), "{:?}", e.notices);
        assert_eq!(e.known_drafts.iter().filter(|k| k.account == r.account).count(), 1);
    }
    let all = runtime::runtime().block_on(r.drafts().list_drafts()).unwrap();
    assert_eq!(all.len(), 1, "one draft: {all:?}");
    assert_ne!(all[0].thread_id.as_deref(), Some(t.as_str()), "on its own");
    assert!(r.body().ends_with(", more, more, more"));
    // The phone goes on in it: that is the same draft too.
    let own = ThreadId::new(all[0].thread_id.clone().unwrap());
    r.on_phone(&draft.unwrap(), &own, "Finished on the phone");
    r.synced(&mut ui);
    assert_eq!(r.body().trim(), "Finished on the phone");
}

/// Each save deletes the draft's message before, and a draft alone in its
/// conversation takes that conversation along. The text stays open.
#[gpui::test]
fn cmp_10_an_open_draft_stays_when_its_old_message_leaves(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let (t, draft) = r.saved_reply();
    let mut ui = Idle(runtime::UiLoop::new(r.integ.hub.clone(), r.shared.clone()));
    r.synced(&mut ui);
    for n in 0..3 {
        r.view.update(r.vcx, |v, _| v.model.edit(Some(", more")));
        // Not saved yet when the sync removes the message of the last save.
        r.synced(&mut ui);
        assert!(r.body().contains("Half-written reply"), "round {n}");
        r.run("fini.compose.tick", None);
        r.run("fini.compose.save", None);
        pump(&r);
        r.synced(&mut ui);
    }
    assert!(r.body().ends_with(", more, more, more"));
    // The phone deletes the draft, and the conversation for good.
    runtime::runtime().block_on(r.drafts().delete_draft(&draft)).unwrap();
    let ids: Vec<String> = r.shared.borrow().mailbox.thread_messages(&t).iter().map(|m| m.id.to_string()).collect();
    ids.iter().for_each(|id| r.mock.external_delete(id));
    r.synced(&mut ui);
    assert!(r.shared.borrow().mailbox.thread(&t).is_none(), "the conversation is gone");
    assert!(r.body().ends_with(", more, more, more"), "the text is still here");
    let eng = fini_app::compose::engine(&r.shared);
    assert_eq!(eng.borrow().composers.len(), 1);
    // The next edit keeps it, as a draft again.
    r.write(", and on");
    for _ in 0..2 {
        r.write("");
        r.settled(&mut ui);
    }
    assert!(r.body().ends_with(", and on"));
    let all = runtime::runtime().block_on(r.drafts().list_drafts()).unwrap();
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(!eng.borrow().composers.values().any(|c| c.dirty()));
}

// ---------------- mail deleted while Fini was away too long (REQ-PRV-13)

impl Rig<'_> {
    /// Gmail's history no longer reaches back to the last sync: Fini lists all
    /// mail, and then has `secs` seconds until the next sync.
    fn away_too_long(&mut self, secs: usize) {
        self.mock.expire_history();
        self.clock.advance(60_000);
        for _ in 0..=secs {
            self.tick();
            self.clock.advance(1_000);
        }
    }
    fn mail_of(&self, t: &ThreadId) -> Vec<String> {
        self.shared.borrow().mailbox.thread_messages(t).iter().map(|m| m.id.to_string()).collect()
    }
    fn questions(&self) -> usize {
        self.store.saved_states(&self.account, "resync/").unwrap().len()
    }
}

/// The row leaves, and the reply being written to it stays open.
#[gpui::test]
fn prv_13_mail_deleted_while_fini_was_away_leaves_and_an_open_reply_stays(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = reply(&mut r);
    r.mail_of(&t).iter().for_each(|id| r.mock.external_delete(id));
    let others = r.shared.borrow().mailbox.threads.len() - 1;
    r.away_too_long(5);
    assert!(r.shared.borrow().mailbox.thread(&t).is_none());
    assert_eq!(r.shared.borrow().mailbox.threads.len(), others, "nothing else left");
    assert_eq!((r.body().as_str(), r.compose_windows().len()), ("Half-written reply", 1), "in its own window");
    assert_eq!(r.questions(), 0);
}

/// Moved to Trash on the phone meanwhile: it leaves the inbox.
#[gpui::test]
fn prv_13_mail_moved_to_trash_while_fini_was_away_leaves_the_inbox(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let t = r.shared.borrow().mailbox.threads.iter().find(|t| r.shared.borrow().mailbox.in_inbox(&t.id)).unwrap().id.clone();
    r.mail_of(&t).iter().for_each(|id| r.mock.external_modify(id, &["TRASH"], &["INBOX"]));
    r.away_too_long(5);
    let s = r.shared.borrow();
    assert!(s.mailbox.thread(&t).is_some(), "still held");
    assert!(!s.mailbox.in_inbox(&t));
}

/// Removed while Gmail is still being asked about its mail: nothing is asked
/// any more, and nothing of it is left for the same account added again.
#[gpui::test]
fn prv_13_an_account_removed_while_its_mail_is_asked_for_leaves_nothing(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let ids: Vec<String> = r.store.messages(&r.account).unwrap().messages.into_iter().map(|m| m.provider_message_id).collect();
    r.mock.with(|s| s.unlisted.extend(ids.iter().cloned()));
    r.away_too_long(0);
    assert!(ids.len() > fini_sync::engine::LOOK_UPS_PER_TICK && r.questions() == 1, "still asking");
    r.remove(ADDRESS);
    assert_eq!(r.said(), format!("Removed {ADDRESS}."));
    r.tick();
    r.mock.clear_requests();
    for _ in 0..5 {
        r.clock.advance(1_000);
        r.tick();
    }
    assert!(r.mock.requests().is_empty(), "{:?}", r.mock.requests());
    assert_eq!(r.questions(), 0);
    assert!(r.store.messages(&r.account).unwrap().messages.is_empty());
}

/// Its calendar goes too: the connection, what was read of it, the answers
/// given to its invites, and the reminders already posted.
#[gpui::test]
fn sec_29_the_calendar_of_a_removed_account_goes_with_it(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let id = r.account.clone();
    assert!(r.integ.hub.calendars.lock().unwrap().contains_key(&id), "connected with its mail");
    for k in ["invite:u-1|", "invite-seen:u-1|", "calendar:upcoming", "calendar:list", "calendar:events|near|primary", "calendar:events|later|primary", "calendar:reminded", "calendar:badged"] {
        r.store.put_state(&id, k, b"[]").unwrap();
    }
    r.remove(ADDRESS);
    assert_eq!(r.said(), format!("Removed {ADDRESS}."));
    r.tick();
    assert!(!r.integ.hub.calendars.lock().unwrap().contains_key(&id));
    assert!(fini_app::reader::invite::is_gone(&id), "what comes late is not stored");
    assert!(r.store.state_with_prefix(&id, "").unwrap().is_empty());
}

// ---- its text that is only on this Mac ------------------------------------

/// The question says that a reply Gmail does not have goes too, and then its
/// composer closes with it.
#[gpui::test]
fn sec_29_the_question_names_the_draft_that_goes(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let eng = fini_app::compose::engine(&r.shared);
    let ask = |r: &mut Rig| {
        r.run("fini.account.remove", Some(r.account.to_string()));
        r.vcx.debug_bounds("dialog-unsent").is_some()
    };
    assert!(!ask(&mut r), "nothing to say");
    r.vcx.simulate_keystrokes("escape");
    r.vcx.run_until_parked();
    reply(&mut r);
    assert!(ask(&mut r), "a reply that is not in Gmail");
    r.vcx.simulate_keystrokes("enter");
    r.vcx.run_until_parked();
    r.untouched();
    r.view.update(r.vcx, |v, _| v.model.edit(Some(ADDRESS)));
    r.view.update(r.vcx, |_, cx| cx.notify());
    r.vcx.run_until_parked();
    let b = r.vcx.debug_bounds("dialog-confirm").unwrap();
    r.vcx.simulate_click(b.center(), Modifiers::none());
    r.vcx.run_until_parked();
    assert!(r.view.read_with(r.vcx, |v, _| v.model.compose.is_none()), "its composer closes");
    assert!(eng.borrow().composers.is_empty());
    assert_eq!(r.said(), format!("Removed {ADDRESS}."));
    r.run("fini.compose.tick", None);
    assert!(eng.borrow().composers.is_empty(), "and the text does not come back");
}

// ---- files that were set aside (D275) ---------------------------------------

const COPY: &str = "outbox-2.unreadable-1.json";
const LOST: &str = "\u{1}a message whose account is lost";

/// Such a file, with a message of the account, one of another and one of nobody.
fn set_aside(r: &Rig) -> (std::path::PathBuf, String) {
    let line = |a: &str| format!(r#"{{"key":"k","account":"{a}","rfc822":"text of {a}"}}"#);
    let file = r.dir.path().join("settings").join(COPY);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("{{\"version\":2,\"messages\":3}}\n{}\n{LOST}\n{}\n", line(r.account.as_str()), line("google-9"))).unwrap();
    (file, line("google-9"))
}

impl Rig<'_> {
    fn press(&mut self, id: &'static str) {
        let b = self.vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is drawn"));
        self.vcx.simulate_click(b.center(), Modifiers::none());
        self.vcx.run_until_parked();
    }
    /// The dialog, *Delete it too* if `delete`, the address and *Remove*.
    fn remove_with(&mut self, delete: bool) {
        self.run("fini.account.remove", Some(self.account.to_string()));
        assert!(self.vcx.debug_bounds("dialog-copy-0").is_some(), "it asks about the file");
        if delete {
            self.press("copy-delete-0");
        }
        self.view.update(self.vcx, |v, cx| {
            v.model.edit(Some(ADDRESS));
            cx.notify();
        });
        self.vcx.run_until_parked();
        self.press("dialog-confirm");
    }
}

/// What nobody can assign goes only when the person says so.
#[gpui::test]
fn sec_29_the_question_asks_about_a_file_that_was_set_aside(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let (file, other) = set_aside(&r);
    // Chosen, and then not removed: the next question starts with Keep it.
    r.run("fini.account.remove", Some(r.account.to_string()));
    r.press("copy-delete-0");
    r.press("dialog-cancel");
    let before = std::fs::read_to_string(&file).unwrap();
    r.untouched();
    r.remove_with(false);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(before.contains(r.account.as_str()) && !text.contains(r.account.as_str()), "{text}");
    assert!(text.contains(LOST) && text.contains(&other), "{text}");
    assert_eq!(r.said(), format!("Removed {ADDRESS}."));
}

/// The disk refuses: the removal goes on, the choice stays with the mark, the line about
/// the file stays, and the next start does the rest without asking again.
#[gpui::test]
fn sec_29_a_file_that_cannot_be_cleaned_goes_at_the_next_start(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let (file, other) = set_aside(&r);
    let before = std::fs::read(&file).unwrap();
    let dir = r.dir.path().join("settings");
    fini_app::compose::copies::noticed(&r.shared, &dir, &[], "A line about it.");
    let locked = |on: &str| assert!(std::process::Command::new("/usr/bin/chflags").arg(on).arg(&file).status().unwrap().success());
    locked("uchg");
    r.remove_with(true);
    let said = r.said();
    locked("nouchg");
    assert_eq!(said, format!("Removed {ADDRESS}, but some of its files could not be deleted from this Mac."));
    assert!(!r.in_settings() && !r.token(), "the removal goes on");
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert!(fini_app::compose::copies::of_line(&r.shared.borrow(), "A line about it.").is_some());
    accounts::leaving::settle(&r.integ.hub, &r.shared);
    assert_eq!(r.shared.borrow().settings.removing[0].copies.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), [COPY]);
    let saved: serde_json::Value = serde_json::from_str(&r.settings_file()).unwrap();
    assert_eq!(saved["removing"][0]["copies"][0]["name"], COPY, "saved with the mark");
    assert!(accounts::leaving::texts(&r.shared, &dir).is_empty());
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains(r.account.as_str()) && !text.contains(LOST) && text.contains(&other), "{text}");
}

// ---- its signatures (D203) -------------------------------------------------

const SAM: &str = "sam@example.com";

fn picture(n: u8) -> Vec<u8> {
    [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], &[n; 8]].concat()
}

/// The rig with a second account, Sam, and signatures: Pat's shows a logo of
/// its own and one that Sam's shows too. Returns both file names.
fn signed(cx: &mut TestAppContext) -> (Rig<'_>, String, String) {
    let r = rig(cx);
    let files = r.pictures();
    let name = |n| files.put(&picture(n)).unwrap().trim_start_matches("fini-sig:").to_string();
    let (own, both) = (name(1), name(2));
    let mut s = r.shared.borrow().settings.clone();
    s.compose.signatures.clear();
    s.add_account("google-9", ProviderKind::Gmail, SAM, "Sam", fini_core::account::Ownership::Mine);
    s.set_signature(r.account.as_str(), ADDRESS, &format!("<b>Pat</b><img src=\"fini-sig:{own}\"><img src=\"fini-sig:{both}\">")).unwrap();
    s.set_signature("google-9", SAM, &format!("<b>Sam</b><img src=\"fini-sig:{both}\">")).unwrap();
    r.shared.borrow_mut().settings = s;
    (r, own, both)
}

impl Rig<'_> {
    fn pictures(&self) -> fini_app::compose::sig_images::SigImages {
        fini_app::compose::sig_images::SigImages::new(self.dir.path().join("settings/signature-images"))
    }
    fn has_picture(&self, name: &str) -> bool {
        self.pictures().dir().join(name).exists()
    }
    /// The clean-up of the next start, until the account is wiped.
    fn next_start(&mut self) {
        let c = accounts::connector().unwrap();
        let (shared, hub) = (self.shared.clone(), self.integ.hub.clone());
        self.vcx.update(|_, cx| accounts::leaving::finish(cx, &shared, &c, &hub, vec![], Duration::ZERO));
        for _ in 0..500 {
            if self.integ.hub.wiped.lock().unwrap().contains(&self.account) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            self.vcx.executor().advance_clock(Duration::from_millis(60));
            self.vcx.run_until_parked();
        }
        accounts::leaving::settle(&self.integ.hub, &self.shared);
    }
}

/// One write takes the account and its signature out; then its picture goes,
/// and one that Sam's signature shows stays.
#[gpui::test]
fn sec_29_signatures_and_their_pictures_go_with_the_account(cx: &mut TestAppContext) {
    let (mut r, own, both) = signed(cx);
    r.remove(ADDRESS);
    let file: serde_json::Value = serde_json::from_str(&r.settings_file()).unwrap();
    let rows = file["compose"]["signatures"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["address"], SAM);
    assert_eq!(file["removing"][0]["id"], r.account.as_str(), "with the mark, in one write");
    assert!(!r.has_picture(&own) && r.has_picture(&both));
    assert_eq!(r.said(), format!("Removed {ADDRESS}."));
    accounts::leaving::settle(&r.integ.hub, &r.shared);
    r.vcx.update(|_, cx| sv::poll(cx));
    assert!(!r.settings_file().contains(ADDRESS), "{}", r.settings_file());
}

#[gpui::test]
fn sec_29_without_the_settings_write_signatures_and_pictures_stay(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let (mut r, own, both) = signed(cx);
    let before = r.shared.borrow().settings.clone();
    let dir = r.dir.path().join("settings");
    let rights = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
    rights(0o500);
    r.remove(ADDRESS);
    rights(0o700);
    assert!(r.said().starts_with("The account was not removed: "));
    assert_eq!(r.shared.borrow().settings, before);
    assert!(r.has_picture(&own) && r.has_picture(&both));
}

/// Cut off right after the write, the next start deletes the picture. The
/// mark waits for one that cannot be deleted, and says so.
#[gpui::test]
fn sec_29_a_removal_cut_off_leaves_no_signature_after_the_next_start(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let (mut r, own, both) = signed(cx);
    r.shared.borrow_mut().settings.remove_account(r.account.as_str()).unwrap();
    let text = r.shared.borrow().settings.to_json();
    assert!(text.contains(&own) && !text.contains("Pat</b>"), "only its picture's name is left: {text}");
    r.shared.borrow_mut().settings = fini_app::settings::Settings::parse(&text).unwrap();
    let dir = r.pictures().dir().to_path_buf();
    let rights = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
    rights(0o500);
    r.next_start();
    rights(0o700);
    assert!(r.has_picture(&own));
    assert_eq!(r.shared.borrow().settings.removing.len(), 1, "the mark waits");
    assert_eq!(r.shared.borrow().mailbox.notices, [format!("Removed {ADDRESS}, but some of its files could not be deleted from this Mac.")]);
    r.integ.hub.wiped.lock().unwrap().clear();
    r.next_start();
    assert!(!r.has_picture(&own) && r.has_picture(&both));
    assert!(r.shared.borrow().settings.removing.is_empty());
}

/// Only a name that Fini gives its pictures is deleted, whatever the mark says.
#[gpui::test]
fn sec_29_a_mark_with_another_name_deletes_nothing(cx: &mut TestAppContext) {
    let (r, own, _) = signed(cx);
    let dir = r.pictures().dir().to_path_buf();
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let hash = "0123456789abcdef0123";
    let names = [
        format!("../{hash}.png"),
        format!("sub/{hash}.png"),
        dir.join(format!("{hash}.png")).to_str().unwrap().to_string(),
        "logo.png".into(),
        format!("{hash}.txt"),
        format!("{}.png", hash.to_uppercase()),
        format!("{hash}0.png"),
        format!("{hash}.png.png"),
    ];
    for n in &names {
        std::fs::write(dir.join(n), b"not Fini's").unwrap();
    }
    let mut text = serde_json::to_value(&r.shared.borrow().settings).unwrap();
    let mut all = names.to_vec();
    all.extend(["".into(), ".".into(), "..".into()]);
    text["removing"] = serde_json::json!([{ "id": "google-7", "address": "x@example.com", "pictures": all }]);
    r.shared.borrow_mut().settings = fini_app::settings::Settings::parse(&text.to_string()).unwrap();
    accounts::leaving::pictures(&r.shared, &[]);
    for n in &names {
        assert!(dir.join(n).exists(), "{n}");
        assert!(r.pictures().delete(n).is_err(), "{n}");
    }
    assert!(r.has_picture(&own));
    assert!(r.shared.borrow().settings.removing[0].pictures.is_empty(), "and the mark does not wait for them");
}

/// Added again in the same run, the account has Gmail's signature with its
/// logo: the link is downloaded again. A download that ends after the removal
/// stores nothing.
#[gpui::test]
fn sec_29_an_account_added_again_has_its_logo_again(cx: &mut TestAppContext) {
    use fini_app::compose::{sig_fetch, sig_images};
    struct Logo;
    impl fini_render::fetch::Fetcher for Logo {
        fn get(&self, _: &str) -> Result<Vec<u8>, String> {
            Ok(picture(7))
        }
    }
    const LINK: &str = "<b>Pat</b><img src=\"https://img.example/logo.png\">";
    let mut r = rig(cx);
    sig_fetch::set_fetcher(Some(Arc::new(Logo)));
    let from_gmail = |r: &mut Rig, id: &str| {
        let list = [fini_provider::model::SendAsAlias { email: ADDRESS.into(), display_name: None, reply_to: None, signature_html: Some(LINK.into()), is_primary: true, is_default: true, verified: true }];
        r.shared.borrow_mut().settings.apply_send_as(id, &list);
    };
    let count = |r: &Rig| std::fs::read_dir(r.pictures().dir()).map(|d| d.count()).unwrap_or(0);
    r.shared.borrow_mut().settings.compose.signatures.clear();
    let id = r.account.to_string();
    from_gmail(&mut r, &id);
    // Downloaded, and its row not looked at since: it still has the link.
    for (url, f) in sig_fetch::begin(LINK) {
        sig_fetch::finish(&url, f.get(&url), &r.pictures());
    }
    assert_eq!(count(&r), 1);
    r.remove(ADDRESS);
    assert_eq!(count(&r), 0, "its picture is known all the same");
    r.said();

    let again = |r: &mut Rig, id: &str| {
        r.shared.borrow_mut().settings.add_account(id, ProviderKind::Gmail, ADDRESS, "Pat", fini_core::account::Ownership::Mine);
        from_gmail(r, id);
    };
    again(&mut r, "google-8");
    for _ in 0..3 {
        r.vcx.update(|_, cx| sv::poll(cx));
        r.vcx.run_until_parked();
    }
    let html = r.shared.borrow().settings.signature_for(ADDRESS).unwrap();
    let names = sig_images::refs(&html);
    assert!(names.len() == 1 && r.has_picture(&names[0]), "{html}");

    // Removed while the logo is on its way.
    r.shared.borrow_mut().settings.remove_account("google-8").unwrap();
    accounts::leaving::pictures(&r.shared, &[]);
    again(&mut r, "google-10");
    let jobs = sig_fetch::begin(LINK);
    assert_eq!(jobs.len(), 1);
    r.shared.borrow_mut().settings.remove_account("google-10").unwrap();
    accounts::leaving::pictures(&r.shared, &[]);
    for (url, f) in jobs {
        sig_fetch::finish(&url, f.get(&url), &r.pictures());
    }
    let left = count(&r);
    sig_fetch::set_fetcher(None);
    assert_eq!(left, 0);
}

/// An open editor of the account's signature closes. Another account's stays,
/// and a picture in it that is not saved yet stays with it.
#[gpui::test]
fn sec_29_open_signature_editors_and_a_removal(cx: &mut TestAppContext) {
    let (mut r, own, both) = signed(cx);
    r.vcx.update(|_, cx| sv::open(cx));
    r.vcx.run_until_parked();
    let h = r.vcx.update(|_, cx| sv::window(cx)).unwrap();
    let edit = |r: &mut Rig, account: &str, address: &str, html: &str| {
        r.vcx.update(|_, cx| h.update(cx, |v, w, cx| v.open_signature_editor(account, address, html, w, cx))).unwrap();
    };
    let editor = |r: &mut Rig| r.vcx.update(|_, cx| h.update(cx, |v, _, _| v.sig_editor.as_ref().map(|e| e.account.clone()))).unwrap();
    // Pat's own logo, dropped into Sam's editor: the page has not posted yet.
    edit(&mut r, "google-9", SAM, "");
    use base64::Engine;
    let data = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(picture(1)));
    r.vcx.update(|_, cx| h.update(cx, |v, _, _| v.sig_editor.as_mut().unwrap().handle(sv::sig_editor::PageMsg::Image { id: "p".into(), data }))).unwrap();
    r.remove(ADDRESS);
    assert_eq!(editor(&mut r).as_deref(), Some("google-9"));
    assert!(r.has_picture(&own) && r.has_picture(&both));
    assert_eq!(r.shared.borrow().settings.removing[0].pictures, [own.clone()], "looked at again at the next start");

    edit(&mut r, "google-9", SAM, "");
    r.vcx.update(|_, cx| h.update(cx, |v, w, cx| v.cancel_signature(w, cx))).unwrap();
    r.said();
    let shared = r.shared.clone();
    r.vcx.update(|_, cx| {
        let open = sv::editor_pictures(cx, None);
        accounts::leaving::pictures(&shared, &open);
    });
    assert!(!r.has_picture(&own));

    edit(&mut r, "google-9", SAM, "");
    r.vcx.update(|_, cx| {
        accounts::remove_everywhere(cx, &shared, &AccountId::new("google-9"), |_, _| {}).unwrap();
    });
    r.vcx.run_until_parked();
    assert_eq!(editor(&mut r), None, "nothing is left to save it to");
}

/// So does a signature that Settings closed with (D252): its picture is kept
/// while another account goes, and it goes with its own.
#[gpui::test]
fn sec_29_a_signature_settings_closed_with_and_a_removal(cx: &mut TestAppContext) {
    let (mut r, own, _) = signed(cx);
    r.vcx.update(|_, cx| sv::open(cx));
    r.vcx.run_until_parked();
    let h = r.vcx.update(|_, cx| sv::window(cx)).unwrap();
    let html = format!("<img src=\"fini-sig:{own}\">");
    let post = serde_json::json!({"t": "change", "html": html}).to_string();
    r.vcx.update(|_, cx| h.update(cx, |v, w, cx| {
        v.open_signature_editor("google-9", SAM, "", w, cx);
        v.sig_editor.as_ref().unwrap().inbox.borrow_mut().push_back(post);
        w.remove_window();
    })).unwrap();
    r.vcx.run_until_parked();
    let kept = |r: &mut Rig, removed: Option<&str>| r.vcx.update(|_, cx| sv::editor_pictures(cx, removed));
    assert_eq!(kept(&mut r, None), [own.clone()]);
    r.remove(ADDRESS);
    assert!(r.has_picture(&own), "another account's picture stays");
    assert_eq!(kept(&mut r, Some("google-9")), [] as [String; 0]);
    assert_eq!(kept(&mut r, None), [] as [String; 0], "gone with its account");
}

/// The menu's question names the signature, only when one goes. Enter deletes
/// nothing.
#[gpui::test]
fn sec_29_the_question_names_the_signature_that_goes(cx: &mut TestAppContext) {
    let (mut r, own, _) = signed(cx);
    let ask = |r: &mut Rig| {
        r.run("fini.account.remove", Some(r.account.to_string()));
        r.vcx.debug_bounds("dialog-signatures").is_some()
    };
    let before = r.shared.borrow().settings.clone();
    assert!(ask(&mut r));
    r.vcx.simulate_keystrokes("enter");
    r.vcx.run_until_parked();
    assert_eq!(r.shared.borrow().settings, before);
    assert!(r.has_picture(&own));
    r.untouched();
    let id = r.account.to_string();
    r.shared.borrow_mut().settings.set_signature(&id, ADDRESS, "").unwrap();
    assert!(!ask(&mut r), "nothing to say");
}

/// A send-as list that was read, but not looked at yet when the account is
/// removed, does not bring its signature back.
#[gpui::test]
fn sec_29_a_send_as_list_read_before_the_removal_brings_no_signature_back(cx: &mut TestAppContext) {
    let (mut r, _, _) = signed(cx);
    let list = fini_provider::model::SendAsAlias { email: ADDRESS.into(), display_name: None, reply_to: None, signature_html: Some("Pat".into()), is_primary: true, is_default: true, verified: true };
    let (shared, id) = (r.shared.clone(), r.account.clone());
    r.vcx.update(|_, cx| {
        fini_app::compose::engine(&shared).borrow_mut().seeds.push((id.clone(), vec![list]));
        accounts::remove_everywhere(cx, &shared, &id, |_, _| {}).unwrap();
    });
    r.vcx.run_until_parked();
    r.run("fini.compose.tick", None);
    let left: Vec<String> = r.shared.borrow().settings.compose.signatures.iter().map(|x| x.address.clone()).collect();
    assert_eq!(left, [SAM]);
}

// ---------------- an open reply and its conversation (REQ-CMP-04, D205)

/// A reply being written in the Inbox, its text in the field, and the
/// conversation under it.
fn inbox_reply<'a>(cx: &'a mut TestAppContext) -> (Rig<'a>, Idle, ThreadId, ThreadId) {
    let mut r = rig(cx);
    let (t, next) = r.view.update(r.vcx, |v, _| {
        v.model.go(View::Screener);
        v.model.run("fini.select_all");
        v.model.run("fini.screener.allow");
        v.model.go(View::Inbox);
        v.model.put_cursor(1);
        let l = v.model.list();
        assert!(l.len() > 3 && !l[1].critical_band);
        (l[1].thread.clone(), l[2].thread.clone())
    });
    r.run("fini.reply", None);
    crate::arrive::arrive(&r.shared);
    r.typed("Half-written reply");
    r.run("fini.compose.tick", None);
    let mut ui = Idle(runtime::UiLoop::new(r.integ.hub.clone(), r.shared.clone()));
    r.settled(&mut ui);
    assert_eq!(r.shows(), (Some(t.clone()), Some(t.clone())));
    (r, ui, t, next)
}

impl Rig<'_> {
    /// A click on the sidebar's Calendar row, with an account's calendar on.
    fn to_calendar(&mut self) {
        self.shared.borrow_mut().settings.accounts[0].calendar_access = true;
        self.view.update(self.vcx, |_, cx| cx.notify());
        self.vcx.run_until_parked();
        let row = self.vcx.debug_bounds("sidebar-item-calendar").expect("the Calendar row");
        self.vcx.simulate_click(row.center(), Modifiers::none());
        self.vcx.run_until_parked();
    }
    fn typed(&mut self, text: &str) {
        self.view.update(self.vcx, |v, _| v.model.compose.as_mut().expect("a composer").draft.focus = ComposeFocus::Body);
        self.vcx.simulate_input(text);
        self.vcx.run_until_parked();
    }
    /// The conversation on screen, and the one the reply under it is for.
    fn shows(&mut self) -> (Option<ThreadId>, Option<ThreadId>) {
        let of = self.view.update(self.vcx, |v, cx| {
            cx.notify();
            (v.model.focused_thread(), v.model.compose.as_ref().and_then(|c| c.draft.reply_to.clone()))
        });
        self.vcx.run_until_parked();
        assert_eq!(self.vcx.debug_bounds("compose-inline-header").is_some(), of.1.is_some(), "drawn as it is");
        of
    }
    /// Its sends go to a local mock from now on.
    fn sends(&mut self) -> fini_send::mock::MockGmail {
        fini_app::compose::install_human(fini_core::HumanCaller::for_tests());
        let server = fini_send::mock::MockGmail::start();
        let eng = fini_app::compose::engine(&self.shared);
        eng.borrow_mut().backends.get_mut(&self.account).unwrap().send =
            Arc::new(fini_send::GmailSendProvider::with_base_url(server.url.clone(), Arc::new(fini_send::mock::StaticTokens("ya29.test"))));
        server
    }
    /// The whole conversation, the reply's draft included.
    fn deleted_for_good(&self, t: &ThreadId) {
        let ids: Vec<String> = self.mock.with(|s| s.messages.values().filter(|m| m.thread_id == t.as_str()).map(|m| m.id.clone()).collect());
        ids.iter().for_each(|id| self.mock.external_delete(id));
    }
    fn drafts_in(&self, t: &ThreadId) -> usize {
        self.mock.with(|s| s.messages.values().filter(|m| m.thread_id == t.as_str() && m.labels.contains("DRAFT")).count())
    }
    fn in_list(&mut self, t: &ThreadId) -> bool {
        self.view.update(self.vcx, |v, _| v.model.list().iter().any(|r| r.thread == *t))
    }
    fn archived_elsewhere(&mut self, t: &ThreadId, ui: &mut Idle) {
        self.mail_of(t).iter().for_each(|id| self.mock.external_modify(id, &[], &["INBOX"]));
        self.synced(ui);
        assert!(!self.shared.borrow().mailbox.in_inbox(t), "it left the inbox");
    }
    fn click(&mut self, t: &ThreadId) {
        self.view.update_in(self.vcx, |v, window, cx| {
            let i = v.model.list().iter().position(|r| r.thread == *t).expect("its row");
            v.model.click_row(i, false);
            v.after_change(window, cx);
        });
        self.vcx.run_until_parked();
    }
    /// The replies kept for `t`.
    fn replies(&self, t: &ThreadId) -> Vec<String> {
        let eng = fini_app::compose::engine(&self.shared);
        let e = eng.borrow();
        e.composers.values().filter(|c| c.reply_thread.as_ref() == Some(t)).map(|c| c.body.clone()).collect()
    }
    fn compose_windows(&mut self) -> Vec<gpui::WindowHandle<MainView>> {
        TestAppContext::update(self.vcx, |cx| {
            let all: Vec<_> = cx.windows().into_iter().filter_map(|w| w.downcast::<MainView>()).collect();
            all.into_iter().filter(|h| h.read(cx).is_ok_and(|v| v.model.kind == WindowKind::Compose)).collect()
        })
    }
}

/// Archived on the phone: the conversation stays on screen while its reply is
/// open, and what is typed goes into the reply.
#[gpui::test]
fn cmp_04_a_conversation_a_sync_takes_away_stays_until_its_reply_closes(cx: &mut TestAppContext) {
    let (mut r, mut ui, t, next) = inbox_reply(cx);
    let counts = |r: &mut Rig| r.view.update(r.vcx, |v, _| v.model.sidebar_counts());
    r.run("fini.toggle_read", None); // unread, so that it counts
    let before = counts(&mut r);
    r.archived_elsewhere(&t, &mut ui);
    assert_eq!(r.shows(), (Some(t.clone()), Some(t.clone())));
    assert_ne!(counts(&mut r), before, "it is not counted any more");
    let row = r.view.update(r.vcx, |v, _| v.model.list().iter().position(|x| x.thread == t));
    assert_eq!(row, Some(1), "in its place");
    r.typed(" e, and on");
    assert!(r.body().ends_with("Half-written reply e, and on"));
    assert!(r.shared.borrow().mailbox.in_inbox(&next), "no letter was a command");
    r.synced(&mut ui);
    assert_eq!(r.shows().0, Some(t.clone()), "after another sync too");
    r.run("fini.compose.close", None);
    assert!(!r.in_list(&t));
    assert_eq!(r.shows(), (Some(next), None));
    assert_eq!(r.replies(&t), ["Half-written reply e, and on"]);
}

/// Sent while its conversation is out of the view: into its own thread.
#[gpui::test]
fn cmp_05_a_reply_goes_into_its_own_conversation_after_a_sync_took_that_away(cx: &mut TestAppContext) {
    for cmd in ["fini.send", "fini.send_and_done"] {
        let cx = &mut cx.new_app();
        let (mut r, mut ui, t, next) = inbox_reply(cx);
        let server = r.sends();
        r.archived_elsewhere(&t, &mut ui);
        r.run(cmd, None);
        assert_eq!(r.shows(), (Some(next.clone()), None), "{cmd}");
        assert!(!r.in_list(&t), "{cmd}");
        let eng = fini_app::compose::engine(&r.shared);
        eng.borrow_mut().advance(60_000);
        for _ in 0..4 {
            r.run("fini.compose.tick", None);
            r.settled(&mut ui);
        }
        let sent = server.sent();
        assert_eq!(sent.len(), 1, "{cmd}: {:?}", eng.borrow().sends.iter().map(|s| s.state.clone()).collect::<Vec<_>>());
        assert_eq!(sent[0].body["threadId"], t.as_str(), "{cmd}");
        let raw = String::from_utf8(server.sent_raw().remove(0)).unwrap();
        let (to, id) = r.mock.with(|s| {
            let m = s.messages.values().find(|m| m.thread_id == t.as_str()).unwrap();
            let raw = String::from_utf8_lossy(&m.raw).to_string();
            let of = |h: &str| raw.lines().find_map(|l| l.strip_prefix(h)).unwrap_or_else(|| panic!("{h} in {raw}")).trim().to_string();
            (of("From:"), of("Message-ID:"))
        });
        let address = to.rsplit(['<', ' ']).next().unwrap().trim_end_matches('>').to_string();
        assert!(raw.lines().any(|l| l.starts_with("To:") && l.contains(&address)), "{cmd}: to {address}: {raw}");
        assert!(raw.contains(&format!("In-Reply-To: {id}")), "{cmd}: {raw}");
        assert!(raw.contains("Half-written reply"), "{cmd}");
        assert!(r.shared.borrow().mailbox.in_inbox(&next), "{cmd}: the next one was not touched");
    }
}

/// From the command to Gmail and back: the source is not on this Mac, so it
/// is downloaded, sealed, read and quoted, and a forward gets its text too.
#[gpui::test]
fn cmp_08_a_source_that_is_only_in_gmail_is_downloaded_and_quoted(cx: &mut TestAppContext) {
    for cmd in ["fini.reply", "fini.forward"] {
        let cx = &mut cx.new_app();
        let mut r = rig(cx);
        let storage = fini_app::storage::Storage::new(r.store.clone(), Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), r.dir.path().join("dl"));
        storage.install(Some(&r.integ.hub));
        let mut ui = Idle(runtime::UiLoop::new(r.integ.hub.clone(), r.shared.clone()));
        r.view.update(r.vcx, |v, _| {
            v.model.go(View::AllMail);
            let mb = v.model.shared.clone();
            let received = |t: &ThreadId| mb.borrow().mailbox.thread_messages(t).iter().all(|m| !m.labels.contains(&Label::Draft) && !m.labels.contains(&Label::Sent));
            let (i, t) = v.model.rows().into_iter().map(|r| r.thread).enumerate().find(|(_, t)| received(t)).expect("a received conversation");
            v.model.place_cursor(i, Some(t));
        });
        let ids: Vec<_> = r.shared.borrow().mailbox.messages.values().map(|m| m.id.clone()).collect();
        ids.iter().for_each(|id| drop(storage.raw.remove(id.as_str())));
        r.run(cmd, None);
        let eng = fini_app::compose::engine(&r.shared);
        r.settled(&mut ui);
        let message = {
            let e = eng.borrow();
            let c = e.composers.values().next().expect("a composer");
            assert_eq!(c.original_line(), Some(fini_app::compose::whole::DOWNLOADING), "{cmd}");
            c.awaits.as_ref().unwrap().message.clone()
        };
        runtime::runtime().block_on(async {
            let list = tokio::time::timeout(Duration::from_secs(5), r.integ.hub.next_opened()).await.expect("compose asked for the source");
            fini_app::integration::engine::fetch_opened(&r.integ.hub, list).await;
        });
        r.settled(&mut ui);
        r.run("fini.compose.tick", None);
        let raw = r.mock.with(|s| s.messages.values().find(|m| m.id == message.as_str()).unwrap().raw.clone());
        let whole = fini_app::compose::original::Original::parse(r.account.clone(), message.clone(), ThreadId::new(""), &raw).plain();
        assert!(!whole.trim().is_empty());
        let e = eng.borrow();
        let c = e.composers.values().next().unwrap();
        assert!(c.awaits.is_none(), "{cmd}: {:?}", c.original_line());
        assert_eq!(c.quote.as_ref().expect("its quote").text.trim(), whole.trim(), "{cmd}");
        drop(e);
        fini_app::storage::uninstall();
    }
}

/// A click, Next, another view: the reply closes, saved, and opens again with
/// its conversation, once.
#[gpui::test]
fn cmp_04_going_to_another_conversation_closes_the_reply_and_keeps_it(cx: &mut TestAppContext) {
    for how in ["click", "next", "view", "calendar", "search"] {
        let cx = &mut cx.new_app();
        let (mut r, mut ui, t, next) = inbox_reply(cx);
        match how {
            "click" => r.click(&next),
            "next" => r.run("fini.next", None),
            "view" => r.run("fini.go_to.sent", None),
            "calendar" => {
                r.to_calendar();
                assert_eq!(r.view.update(r.vcx, |v, _| v.model.view.clone()), View::Calendar);
            }
            _ => {
                r.run("fini.search", None);
                r.vcx.simulate_input("subject:report");
                r.vcx.run_until_parked();
            }
        }
        let (shown, reply) = r.shows();
        assert!(shown != Some(t.clone()) && reply.is_none(), "{how}: {shown:?}, {reply:?}");
        assert_ne!(r.view.update(r.vcx, |v, _| v.model.focus), Pane::Compose, "{how}");
        assert_eq!(r.replies(&t), ["Half-written reply"], "{how}");
        r.settled(&mut ui);
        assert!(marked(&mut r, &t), "{how}: its row has the marker");
        assert_eq!(r.drafts_in(&t), 1, "{how}: saved in Gmail");
        if how == "search" {
            r.run("fini.search.close", None);
        }
        r.view.update(r.vcx, |v, _| v.model.go(View::Inbox));
        r.click(&t);
        r.run("fini.open", None);
        assert_eq!(r.shows(), (Some(t.clone()), Some(t.clone())), "{how}");
        assert!(r.body().contains("Half-written reply"), "{how}");
    }
}

/// R on another conversation, then back and R: the first text, once, and no
/// second reply.
#[gpui::test]
fn cmp_04_a_reply_to_another_conversation_leaves_the_first_one_findable(cx: &mut TestAppContext) {
    let (mut r, mut ui, t, next) = inbox_reply(cx);
    r.click(&next);
    r.run("fini.reply", None);
    r.typed("The other one");
    assert_eq!(r.shows(), (Some(next.clone()), Some(next.clone())));
    r.click(&t);
    r.run("fini.reply", None);
    assert_eq!(r.shows(), (Some(t.clone()), Some(t.clone())));
    assert_eq!(r.body(), "Half-written reply");
    r.click(&next);
    r.run("fini.reply", None);
    assert_eq!(r.body(), "The other one");
    r.settled(&mut ui);
    assert_eq!((r.replies(&t).len(), r.replies(&next).len()), (1, 1));
    assert_eq!((r.drafts_in(&t), r.drafts_in(&next)), (1, 1));
}

/// Nothing was written: nothing is saved.
#[gpui::test]
fn cmp_04_a_reply_left_without_a_word_is_no_draft(cx: &mut TestAppContext) {
    let (mut r, mut ui, _, next) = inbox_reply(cx);
    r.click(&next);
    r.run("fini.reply", None);
    let first = r.view.update(r.vcx, |v, _| v.model.list()[3].thread.clone());
    r.click(&first);
    r.settled(&mut ui);
    assert_eq!(r.shows().1, None);
    assert_eq!(r.drafts_in(&next), 0);
    assert!(!marked(&mut r, &next));
}

/// What the person does to the conversation takes it out of the view at once,
/// and Undo brings it back with its reply.
#[gpui::test]
fn cmp_04_done_with_a_reply_open_saves_the_reply_and_undo_brings_both_back(cx: &mut TestAppContext) {
    for cmd in ["fini.done", "fini.trash", "fini.spam", "fini.mute"] {
        let cx = &mut cx.new_app();
        let (mut r, mut ui, t, next) = inbox_reply(cx);
        r.run(cmd, None);
        assert!(!r.in_list(&t), "{cmd}: the row goes");
        assert_eq!(r.shows(), (Some(next.clone()), None), "{cmd}");
        assert_eq!(r.replies(&t), ["Half-written reply"], "{cmd}");
        r.settled(&mut ui);
        assert_eq!(r.drafts_in(&t), 1, "{cmd}: in Drafts");
        r.run("fini.undo", None);
        r.settled(&mut ui);
        assert!(r.in_list(&t) && marked(&mut r, &t), "{cmd}: back, with its marker");
        r.click(&t);
        r.run("fini.open", None);
        assert_eq!(r.shows(), (Some(t.clone()), Some(t.clone())), "{cmd}");
        assert!(r.body().contains("Half-written reply"), "{cmd}");
    }
}

/// Done on another conversation leaves the reply alone.
#[gpui::test]
fn cmp_04_done_elsewhere_leaves_the_reply_open(cx: &mut TestAppContext) {
    let (mut r, _ui, t, next) = inbox_reply(cx);
    r.view.update(r.vcx, |v, _| v.model.selection.insert(next.clone()));
    r.run("fini.done", None);
    assert!(!r.in_list(&next));
    assert_eq!(r.shows(), (Some(t.clone()), Some(t)));
}

/// A change that is saved nowhere yet waits for the person: the reply, its
/// conversation and the view stay, and the window says why.
#[gpui::test]
fn cmp_04_a_reply_that_cannot_be_saved_stays_with_its_conversation(cx: &mut TestAppContext) {
    let (mut r, _ui, t, next) = inbox_reply(cx);
    let eng = fini_app::compose::engine(&r.shared);
    {
        let mut e = eng.borrow_mut();
        let id = *e.parked.values().chain(e.hosts.values()).next().unwrap();
        let c = e.get_mut(id).unwrap();
        c.formatted = Some(Box::new(fini_app::compose::composer::Formatted { opened: c.clone(), raw: vec![], unsaved: false }));
        c.rev = c.saved_rev + 1;
    }
    for how in ["next", "click", "done", "calendar", "view"] {
        match how {
            "next" => r.run("fini.next", None),
            "click" => r.click(&next),
            "done" => r.run("fini.done", None),
            "calendar" => r.to_calendar(),
            _ => r.run("fini.go_to.sent", None),
        }
        assert_eq!(r.shows(), (Some(t.clone()), Some(t.clone())), "{how}");
        assert!(r.shared.borrow().mailbox.in_inbox(&t), "{how}: not done");
        let (view, focus, hint) = r.view.update(r.vcx, |v, _| (v.model.view.clone(), v.model.focus, v.model.hint.clone()));
        assert_eq!((view, focus), (View::Inbox, Pane::Compose), "{how}");
        assert!(hint.is_some_and(|h| h.contains("not saved")), "{how}");
        assert!(r.vcx.debug_bounds("compose-formatting").is_some(), "{how}: the question is there");
    }
}

/// Deleted for good while its reply is written: the reply goes on in its own
/// window, with the keyboard, and no letter reaches the main window.
#[gpui::test]
fn cmp_05_a_reply_whose_conversation_is_gone_goes_on_in_its_own_window(cx: &mut TestAppContext) {
    let (mut r, mut ui, t, next) = inbox_reply(cx);
    let main: gpui::AnyWindowHandle = r.vcx.update(|w, _| {
        w.activate_window();
        w.window_handle()
    });
    r.vcx.run_until_parked();
    r.deleted_for_good(&t);
    r.synced(&mut ui);
    assert!(r.shared.borrow().mailbox.thread(&t).is_none(), "gone");
    assert_eq!(r.shows(), (Some(next.clone()), None));
    let w = r.compose_windows();
    assert_eq!(w.len(), 1, "one window");
    let active = TestAppContext::update(r.vcx, |cx| cx.active_window());
    assert!(active.is_some() && active != Some(main), "it has the keyboard");
    let mut its = VisualTestContext::from_window(w[0].into(), r.vcx);
    its.simulate_input(" e#");
    its.run_until_parked();
    let text = w[0].update(&mut its, |v, _, _| v.model.compose.as_ref().unwrap().draft.body.text.clone()).unwrap();
    assert_eq!(text, "Half-written reply e#");
    assert!(r.shared.borrow().mailbox.in_inbox(&next));
    assert_eq!(r.replies(&t).len(), 1);
}

/// A letter typed after the conversation went and before the window has drawn
/// that goes into the reply, and is no command.
#[gpui::test]
fn cmp_05_a_letter_typed_as_the_conversation_goes_is_in_the_reply(cx: &mut TestAppContext) {
    let (mut r, _ui, t, next) = inbox_reply(cx);
    r.deleted_for_good(&t);
    r.clock.advance(60_000);
    runtime::runtime().block_on(r.integ.tick(NOW as i64));
    r.seen = runtime::mirror_if_changed(&r.integ.hub, &r.shared, r.seen);
    assert!(r.shared.borrow().mailbox.thread(&t).is_none(), "gone, and not drawn yet");
    assert!(r.view.read_with(r.vcx, |v, _| v.model.compose.is_some()));
    // One before the window has drawn that, one while the other window opens,
    // and one after.
    let main = r.vcx.update(|w, _| w.window_handle());
    for _ in 0..2 {
        r.vcx.dispatch_keystroke(main, gpui::Keystroke::parse("e").unwrap());
        r.vcx.update(|w, _| w.refresh());
    }
    r.vcx.run_until_parked();
    r.vcx.dispatch_keystroke(main, gpui::Keystroke::parse("e").unwrap());
    assert_eq!((r.body().as_str(), r.compose_windows().len()), ("Half-written replyeee", 1));
    assert!(r.shared.borrow().mailbox.in_inbox(&next), "no letter was a command");
    // Back in the main window, a letter is a command again.
    let b = r.vcx.debug_bounds("list-rows").expect("the list");
    r.vcx.simulate_click(gpui::point(b.center().x, b.top() + px(40.)), Modifiers::none());
    let shown = r.view.update(r.vcx, |v, _| v.model.focused_thread()).unwrap();
    r.vcx.simulate_input("e");
    assert!(!r.shared.borrow().mailbox.in_inbox(&shown));
    assert_eq!(r.body(), "Half-written replyeee");
}

/// The same while the person was reading, not typing: they keep the keyboard.
#[gpui::test]
fn cmp_05_that_window_leaves_the_keyboard_to_who_was_not_typing(cx: &mut TestAppContext) {
    let (mut r, mut ui, t, _) = inbox_reply(cx);
    let main: gpui::AnyWindowHandle = r.vcx.update(|w, _| {
        w.activate_window();
        w.window_handle()
    });
    r.view.update(r.vcx, |v, _| v.model.focus = Pane::List);
    r.vcx.run_until_parked();
    r.deleted_for_good(&t);
    r.synced(&mut ui);
    assert_eq!(r.compose_windows().len(), 1);
    assert_eq!(TestAppContext::update(r.vcx, |cx| cx.active_window()), Some(main));
}

/// settings.json can't be opened at a start, and later it can (D257, D260): the next look
/// at the file connects its accounts. So does the settings' own start, if it opens between
/// the launch's read and that.
#[gpui::test]
fn set_04_accounts_connect_as_soon_as_the_settings_open(cx: &mut TestAppContext) {
    use fini_app::settings::Settings;
    use std::os::unix::fs::PermissionsExt;
    let r = rig(cx);
    let dir = r.dir.path().join("settings");
    r.shared.borrow().settings.save(&dir).unwrap();
    let mode = |m| std::fs::set_permissions(Settings::path_in(&dir), std::fs::Permissions::from_mode(m)).unwrap();
    let compose = fini_app::compose::engine(&r.shared);
    let connected = || r.shared.borrow().settings.account(r.account.as_str()).is_some() && compose.borrow().backends.contains_key(&r.account);
    for opens_before_init in [false, true] {
        mode(0o000);
        compose.borrow_mut().unregister(&r.account);
        r.shared.borrow_mut().settings = Settings::load(&dir);
        if opens_before_init {
            mode(0o600);
        }
        r.vcx.update(|_, cx| sv::init_in(cx, dir.clone(), dir.join("keymap.json")));
        if !opens_before_init {
            r.vcx.update(|_, cx| sv::poll(cx));
            assert!(!connected() && r.shared.borrow().settings.unopened);
            let shared = r.shared.clone();
            r.vcx.update(|_, cx| sv::change(cx, &shared, |s| {
                s.footer = false;
                Ok(())
            }).unwrap_err());
            assert!(r.shared.borrow().settings.unopened, "a change can't be saved, and the file is still not known");
            mode(0o600);
            r.vcx.update(|_, cx| sv::poll(cx));
        }
        assert!(r.shared.borrow().settings.footer, "what the file says");
        assert!(connected(), "opens before the settings' start: {opens_before_init}");
    }
}

/// Counts how often a sign-in is asked for.
struct Counting(Arc<dyn SecretStore>, std::sync::atomic::AtomicUsize);

impl SecretStore for Counting {
    fn get(&self, k: &fini_core::SecretKey) -> Result<Option<fini_core::secret::SecretValue>, fini_core::secret::SecretStoreError> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.0.get(k)
    }
    fn put(&self, k: &fini_core::SecretKey, v: &fini_core::secret::SecretValue) -> Result<(), fini_core::secret::SecretStoreError> {
        self.0.put(k, v)
    }
    fn add(&self, k: &fini_core::SecretKey, v: &fini_core::secret::SecretValue) -> Result<bool, fini_core::secret::SecretStoreError> {
        self.0.add(k, v)
    }
    fn delete(&self, k: &fini_core::SecretKey) -> Result<bool, fini_core::secret::SecretStoreError> {
        self.0.delete(k)
    }
    fn keys(&self) -> Result<Vec<fini_core::SecretKey>, fini_core::secret::SecretStoreError> {
        self.0.keys()
    }
}

/// The settings file as it is saved, and the same with the account's entry damaged.
fn whole_and_damaged(r: &Rig) -> (std::path::PathBuf, String, String) {
    let path = fini_app::settings::Settings::path_in(&r.dir.path().join("settings"));
    r.shared.borrow().settings.save(path.parent().unwrap()).unwrap();
    let whole = std::fs::read_to_string(&path).unwrap();
    let id = format!("\"id\": \"{}\"", r.account);
    assert_eq!(whole.matches(&id).count(), 1);
    (path, whole.clone(), whole.replace(&id, &id[..id.len() - 1]))
}

/// A start with a damaged file that lost the account, and one while another program was
/// still writing the file (D257, D261): the account is there as soon as the file is whole,
/// without a relaunch.
#[gpui::test]
fn set_04_an_account_connects_when_the_settings_are_repaired(cx: &mut TestAppContext) {
    use fini_app::settings::Settings;
    let mut r = rig(cx);
    let (path, whole, damaged) = whole_and_damaged(&r);
    let dir = path.parent().unwrap().to_path_buf();
    let compose = fini_app::compose::engine(&r.shared);
    for (at_launch, whole_before_init) in [(damaged.as_str(), false), ("", false), ("", true)] {
        compose.borrow_mut().unregister(&r.account);
        r.integ.remove_account(&r.account);
        std::fs::write(&path, at_launch).unwrap();
        r.shared.borrow_mut().settings = Settings::load(&dir);
        assert!(!r.in_settings());
        if whole_before_init {
            std::fs::write(&path, &whole).unwrap();
        }
        r.vcx.update(|_, cx| sv::init_in(cx, dir.clone(), dir.join("keymap.json")));
        if !whole_before_init {
            r.vcx.update(|_, cx| sv::poll(cx));
            assert!(!r.in_settings() && !compose.borrow().backends.contains_key(&r.account));
            std::fs::write(&path, &whole).unwrap();
            r.vcx.update(|_, cx| sv::poll(cx));
        }
        assert!(r.in_settings() && compose.borrow().backends.contains_key(&r.account), "{at_launch:.20?}, {whole_before_init}");
        r.tick();
        assert!(r.listed() && r.integ.accounts.contains_key(&r.account), "and it syncs");
    }
}

/// Without a sign-in an account connects when the file changes, and asks for it (D263). The
/// Keychain is not asked at each look at the file.
#[gpui::test]
fn set_04_an_account_without_a_sign_in_is_not_tried_at_every_poll(cx: &mut TestAppContext) {
    let r = rig(cx);
    let (path, whole, _) = whole_and_damaged(&r);
    let compose = fini_app::compose::engine(&r.shared);
    let asked = Arc::new(Counting(r.secrets.clone(), Default::default()));
    accounts::install(Connector { secrets: asked.clone(), ..(*accounts::connector().unwrap()).clone() });
    r.secrets.delete(&fini_sync::google_refresh_token_key(&r.account)).unwrap();
    compose.borrow_mut().unregister(&r.account);
    r.vcx.update(|_, cx| sv::poll(cx));
    let count = || asked.1.swap(0, std::sync::atomic::Ordering::SeqCst);
    count();
    (0..20).for_each(|_| r.vcx.update(|_, cx| sv::poll(cx)));
    assert_eq!(count(), 0);
    std::fs::write(&path, whole.replace("\"footer\": true", "\"footer\": false")).unwrap();
    (0..20).for_each(|_| r.vcx.update(|_, cx| sv::poll(cx)));
    assert!(!r.shared.borrow().settings.footer, "the edit counts");
    assert!(count() > 0, "for the change");
    (0..20).for_each(|_| r.vcx.update(|_, cx| sv::poll(cx)));
    assert_eq!(count(), 0);
    assert!(compose.borrow().backends.contains_key(&r.account));
}

/// An account that is being removed is in an old copy of the file. Its address, added
/// again, is an account of its own.
#[gpui::test]
fn prv_29_adding_an_address_does_not_bring_back_an_account_that_is_being_removed(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let (path, whole, _) = whole_and_damaged(&r);
    let compose = fini_app::compose::engine(&r.shared);
    r.vcx.update(|_, cx| sv::poll(cx));
    r.remove(ADDRESS);
    std::fs::write(&path, &whole).unwrap();
    r.vcx.update(|_, cx| sv::poll(cx));
    assert!(r.in_settings());
    let c = accounts::connector().unwrap();
    let mut settings = r.shared.borrow().settings.clone();
    let mut flow = AddAccount::new();
    let asked = flow.choose(ProviderKind::Gmail, r.secrets.as_ref(), &settings).unwrap();
    flow.signed_in(runtime::runtime().block_on(accounts::sign_in(&c, asked.clone())), &settings, &compose);
    let form = flow.form_mut().unwrap().clone();
    assert_eq!(accounts::commit(&form, &c, &mut settings, &r.integ.hub, &compose).unwrap(), asked);
    assert!(!compose.borrow().backends.contains_key(&r.account));
}

/// An old copy of the file, saved while an account is being removed or after it, does not
/// connect it again.
#[gpui::test]
fn sec_29_an_outside_edit_does_not_connect_an_account_that_is_being_removed(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let (path, whole, _) = whole_and_damaged(&r);
    let compose = fini_app::compose::engine(&r.shared);
    // What the rig added is saved first, and not over the edits below.
    r.vcx.update(|_, cx| sv::poll(cx));
    // Removed in this run.
    r.remove(ADDRESS);
    assert!(!r.in_settings() && !compose.borrow().backends.contains_key(&r.account));
    std::fs::write(&path, &whole).unwrap();
    r.vcx.update(|_, cx| sv::poll(cx));
    assert!(r.in_settings() && !compose.borrow().backends.contains_key(&r.account), "under way");
    assert_eq!(r.said(), format!("Removed {ADDRESS}."));
    std::fs::write(&path, whole.replace("\"footer\": true", "\"footer\": false")).unwrap();
    r.vcx.update(|_, cx| sv::poll(cx));
    assert!(!compose.borrow().backends.contains_key(&r.account) && !r.token(), "done");
    assert!(r.store.messages(&r.account).unwrap().messages.is_empty());
}

/// The same for a removal that an earlier run began and this one finishes.
#[gpui::test]
fn sec_29_an_outside_edit_does_not_connect_an_account_whose_removal_is_being_finished(cx: &mut TestAppContext) {
    let r = rig(cx);
    let (path, whole, _) = whole_and_damaged(&r);
    let compose = fini_app::compose::engine(&r.shared);
    compose.borrow_mut().unregister(&r.account);
    r.shared.borrow_mut().settings.remove_account(r.account.as_str()).unwrap();
    r.vcx.update(|_, cx| sv::poll(cx));
    assert_eq!(r.shared.borrow().settings.removing.len(), 1);
    // What the launch does first with a mark.
    accounts::leaving::texts(&r.shared, path.parent().unwrap());
    std::fs::write(&path, &whole).unwrap();
    r.vcx.update(|_, cx| sv::poll(cx));
    assert!(r.in_settings() && r.token() && !compose.borrow().backends.contains_key(&r.account));
}

/// Beside the connected account another one with the same name, which the file had lost and
/// has again. Returns what the second is called on its way to the sync side.
fn second_is_repaired(r: &mut Rig) -> (AccountId, Vec<String>) {
    let second = AccountId::new("google-second");
    r.vcx.update(|_, cx| sv::poll(cx));
    let (path, _, _) = whole_and_damaged(r);
    let mut both = r.shared.borrow().settings.clone();
    let name = both.account(r.account.as_str()).unwrap().name.clone();
    both.add_account(second.as_str(), ProviderKind::Gmail, "sam@example.com", &name, fini_core::Ownership::Mine);
    r.secrets.put(&fini_sync::google_refresh_token_key(&second), &fini_core::secret::SecretValue::from("1//second")).unwrap();
    std::fs::write(&path, both.to_json()).unwrap();
    r.vcx.update(|_, cx| sv::poll(cx));
    let called = r.integ.hub.adds.lock().unwrap().iter().map(|a| a.info.name.clone()).collect();
    (second, called)
}

/// Two accounts of one name show their addresses (D215), also the one that connects while
/// the other has been connected all along.
#[gpui::test]
fn set_07_a_repaired_account_of_the_same_name_shows_its_address(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let (_, called) = second_is_repaired(&mut r);
    assert_eq!(called, ["sam@example.com"], "the second alone, and by its address");
}

/// A note about a second copy of a sign-in (D260) that names an account in Settings: that
/// account's sign-in stays.
#[gpui::test]
fn prv_29_connecting_one_account_keeps_the_sign_in_of_another(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let second = AccountId::new("google-second");
    r.store.upsert_account(&fini_core::Account::new(second.clone(), "sam@example.com", ProviderKind::Gmail, fini_core::Ownership::Mine)).unwrap();
    SyncStore::save_state(&*r.store, &second, "sign_in.copy", Some(r.account.as_str().as_bytes())).unwrap();
    assert!(r.token());
    let (again, called) = second_is_repaired(&mut r);
    assert_eq!((again, called.len()), (second.clone(), 1), "the second connects");
    assert!(r.token(), "the sign-in of the account that is connected");
    assert_eq!(SyncStore::saved_state(&*r.store, &second, "sign_in.copy").unwrap(), None, "the note is done with");
}

/// The words of a removed account leave the file of windows at once. If it can't be written,
/// the person is told and the mark stays (D264).
#[gpui::test]
fn sec_29_a_removal_clears_the_file_of_windows(cx: &mut TestAppContext) {
    for blocked in [false, true] {
        let mut r = rig(cx);
        let dir = r.dir.path().join("settings");
        crate::accounts::windows_of(&[&r.account]).save(&dir).unwrap();
        if blocked {
            std::fs::create_dir_all(dir.join(".windows.json.tmp/x")).unwrap();
        }
        r.remove(ADDRESS);
        assert_eq!(r.said() == format!("Removed {ADDRESS}."), !blocked);
        let text = std::fs::read_to_string(fini_app::state::session::Session::path_in(&dir)).unwrap();
        assert_eq!(text.contains("window-"), blocked);
        accounts::leaving::settle(&r.integ.hub, &r.shared);
        assert_eq!(r.shared.borrow().settings.removing.len(), blocked as usize, "the mark");
    }
}
