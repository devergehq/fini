//! A message source that can't be fetched (REQ-PRV-40, REQ-ATT-42): the reader
//! says so, asks again when it should and only then, and a file command waits
//! for the source and then does what was pressed. The real sync side against
//! the local Gmail mock; no network.

use fini_app::app;
use fini_app::attachments::cache::Cache;
use fini_app::attachments::desktop::{Call, RecordingDesktop};
use fini_app::attachments::handoff::Handoff;
use fini_app::attachments::{self as att, risk, Services};
use fini_app::integration::engine::Hub;
use fini_app::integration::{runtime, Integration};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::reader::{self, BodySource};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_store::attachments::{AttachmentRecord, AttachmentState, Disposition};
use fini_store::{DecryptDir, Store, StorePaths};
use fini_sync::test_support::{google_account_on_mock, MockGmail, MockMessage};
use fini_sync::{ManualClock, MemorySyncStore, RawCache};
use fini_triage::{AccountInfo, Triage};
use gpui::{px, size, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// The reader's source over the hub's raw cache, as the store's is in the app.
struct HubSource(Arc<Hub>);

impl BodySource for HubSource {
    fn raw(&self, id: &MessageId) -> Option<Vec<u8>> {
        self.0.raw.get(&fini_provider::AccountId::new("a"), id.as_str())
    }
}

struct Rig<'a> {
    ui: runtime::UiLoop,
    integ: Integration,
    mock: Arc<MockGmail>,
    clock: Arc<ManualClock>,
    view: gpui::Entity<MainView>,
    vcx: &'a mut VisualTestContext,
    desk: Arc<RecordingDesktop>,
    downloads: PathBuf,
    _dir: tempfile::TempDir,
}

const FAILED: &str = "reader-load-failed-0";
const NOTE: &str = "attachment-note-0";

fn raw(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut s = String::from("From: Sam Vendor <sam@vendor.example>\r\nTo: me@a.example\r\nSubject: Papers\r\nMessage-ID: <p@vendor.example>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThe whole text of the message.\r\n");
    for (name, body) in parts {
        s.push_str(&format!("--m\r\nContent-Type: application/octet-stream; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\r\n{body}\r\n"));
    }
    s.push_str("--m--\r\n");
    s.into_bytes()
}

/// A window with threads t1 and t2, the first open. Gmail holds t1's message
/// with `parts` attached; nothing has fetched its source yet. The store knows
/// the files' names from sync, not their bytes.
fn rig<'a>(cx: &'a mut TestAppContext, parts: &[(&str, &str)], offline: bool) -> Rig<'a> {
    let rt = runtime::runtime();
    let mock = rt.block_on(MockGmail::start_empty());
    mock.with(|s| {
        s.insert_message(MockMessage { id: "t1-m1".into(), thread_id: "t1".into(), labels: BTreeSet::new(), raw: raw(parts), internal_date: 2_000, snippet: "The whole".into() });
        s.insert_message(MockMessage { id: "t2-m1".into(), thread_id: "t2".into(), labels: BTreeSet::new(), raw: raw(&[]), internal_date: 1_000, snippet: "Other".into() })
    });
    let (provider, auth, _secrets) = google_account_on_mock(&mock, "a", "me@a.example");
    let mut a = Account::new(AccountId::new("a"), "me@a.example", ProviderKind::Gmail, Ownership::Mine);
    a.screener_on = false;
    let clock = ManualClock::new(0);
    let mut integ = Integration::new(Triage::with_defaults());
    integ.add_account(AccountInfo::new(a, "A", "account.1"), provider, Arc::new(MemorySyncStore::new()), auth, clock.clone());

    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = Arc::new(Store::open(paths.clone(), &fini_core::secret::MemorySecretStore::new()).unwrap());
    for (k, (name, body)) in parts.iter().enumerate() {
        store
            .upsert_attachment(&AttachmentRecord {
                id: format!("a:t1-m1:{}", k + 1),
                account: AccountId::new("a"),
                message: MessageId::new("t1-m1"),
                thread: ThreadId::new("t1"),
                part_id: format!("gmail-{k}"),
                filename: name.to_string(),
                declared_type: "application/octet-stream".into(),
                sniffed_type: None,
                size: body.len() as u64,
                sha256: None,
                disposition: Disposition::Attachment,
                content_id: None,
                sender: "sam@vendor.example".into(),
                date_ms: 1_000,
                subject: "Papers".into(),
                state: AttachmentState::MetadataOnly,
                risk: risk::assess(name, "application/octet-stream", None).level,
                pinned: false,
                last_used_ms: None,
            })
            .unwrap();
    }
    let downloads = dir.path().join("Downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    let desk = Arc::new(RecordingDesktop::default());
    let handoff = Handoff::new(DecryptDir::start_session(paths.decrypt_parent()).unwrap(), Box::new(desk.clone()), downloads.clone());

    let hub = integ.hub.clone();
    // As in the app: what a window says goes to the hub too, or the next mirror drops it.
    runtime::install(hub.clone());
    reader::configure(|s| s.source = Box::new(HubSource(hub)));
    let mb = Builder::default().account("a", "A", "me@a.example").thread("a", "t1", "Sam Vendor", "Papers", MailClass::Important, &[]).thread("a", "t2", "Kim", "Other", MailClass::Important, &[]).build();
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    let ui = runtime::UiLoop::new(integ.hub.clone(), shared.clone());
    cx.update(|cx| app::init(cx, s2));
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(shared, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(900.)));
    let mut r = Rig { ui, integ, mock, clock, view, vcx, desk, downloads, _dir: dir };
    r.view.update(r.vcx, |v, _| {
        att::area(&mut v.model, |a, _| a.services = Some(Services { cache: Cache::new(store, 1 << 30), handoff }));
    });
    // The account's first sync, then the connection as the test wants it.
    r.sync();
    if offline {
        r.mock.go_offline();
    }
    r.open("t1");
    r
}

impl Drop for Rig<'_> {
    fn drop(&mut self) {
        runtime::uninstall();
    }
}

impl Rig<'_> {
    /// A pass of the app's UI loop: it draws an idle window only if it has to.
    fn ui(&mut self) {
        // Outside any window's own update, as in the app.
        gpui::TestAppContext::update(self.vcx, |cx| self.ui.pass(cx, 0));
        self.vcx.run_until_parked();
    }
    /// One pass of the sync side with no poll due: it only runs what was asked.
    fn pass(&mut self) {
        self.ui();
        runtime::runtime().block_on(self.integ.tick(0));
        self.ui();
    }
    /// A poll interval goes by and the account syncs (or fails to).
    fn sync(&mut self) {
        self.clock.advance(120_000);
        self.pass();
    }
    fn open(&mut self, thread: &str) {
        let t = ThreadId::new(thread);
        self.view.update(self.vcx, |v, cx| {
            v.model.go(fini_app::state::mailbox::View::AllMail);
            let i = v.model.rows().iter().position(|r| r.thread == t).unwrap();
            v.model.place_cursor(i, Some(t));
            v.model.focus = Pane::Reader;
            cx.notify();
        });
        self.vcx.run_until_parked();
    }
    fn press(&mut self, cmd: &'static str) {
        self.view.update_in(self.vcx, |v, w, cx| v.run(cmd, None, w, cx));
        self.vcx.run_until_parked();
    }
    fn drawn(&mut self, sel: &'static str) -> bool {
        self.vcx.debug_bounds(sel).is_some()
    }
    /// The line drawn under the message about its files.
    fn note(&mut self) -> Option<String> {
        let line = self.view.update(self.vcx, |v, _| att::area(&mut v.model, |a, _| a.note.clone().map(|n| n.line)).flatten());
        assert_eq!(line.is_some(), self.drawn(NOTE), "the reader draws it");
        line
    }
    fn banner(&mut self) -> Option<String> {
        self.view.update(self.vcx, |v, _| v.model.banners().first().map(|b| b.text.clone()))
    }
    fn body(&self) -> String {
        reader::states().iter().find_map(|s| s.borrow_mut().cards.first_mut().map(|c| c.body_text())).unwrap_or_default()
    }
    /// How many times Gmail was asked for the message's source.
    fn asked(&self) -> usize {
        self.mock.requests().iter().filter(|r| r.path.ends_with("/messages/t1-m1") && r.query.contains("format=raw")).count()
    }
    fn opened(&self) -> Vec<String> {
        self.desk.calls().iter().filter_map(|c| if let Call::Open(p) = c { Some(p.file_name().unwrap().to_string_lossy().into_owned()) } else { None }).collect()
    }
    fn online(&mut self) {
        let m = self.mock.clone();
        runtime::runtime().block_on(m.go_online());
    }
}

// ---- the message body ---------------------------------------------------

#[gpui::test]
fn prv_40_a_message_opened_offline_says_so_and_loads_once_the_account_is_back(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[], true);
    assert!(!r.drawn(FAILED), "not before it has failed");
    r.pass();
    assert!(r.drawn(FAILED), "the reader says it could not be loaded");
    r.online();
    r.pass();
    assert!(r.drawn(FAILED), "nothing is asked until the account has synced");
    r.sync();
    r.pass();
    assert!(r.body().contains("The whole text"), "{}", r.body());
    assert!(!r.drawn(FAILED));
    assert_eq!(r.asked(), 1);
}

/// Its source came, and its files' facts can't be worked out: the reader hears of it.
#[gpui::test]
fn rdr_41_a_source_that_came_and_cannot_be_read_is_not_waited_for(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[("a.bin", "fini-test-fault:parts;")], false);
    r.pass();
    r.pass();
    assert!(r.drawn("reader-show-failed-0") && !r.drawn(FAILED));
    assert_eq!(r.asked(), 1);
}

#[gpui::test]
fn prv_40_a_failed_message_is_asked_for_again_when_opened_again_and_not_in_between(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[], false);
    r.mock.script(Some("GET"), "messages/t1-m1", 400, "{}", None, 2);
    for _ in 0..10 {
        r.sync();
    }
    assert!(r.drawn(FAILED));
    assert_eq!(r.asked(), 1, "left open for ten syncs, asked once");
    // The cards are built again for another reason: still not a new open.
    reader::set_remote_mode(fini_render::remote::RemoteMode::Never);
    r.vcx.update(|w, _| w.refresh());
    r.pass();
    assert_eq!(r.asked(), 1, "a settings change is not opening it");
    r.open("t2");
    r.open("t1");
    r.pass();
    assert_eq!(r.asked(), 2, "opened again");
    r.open("t2");
    r.open("t1");
    r.pass();
    assert!(r.body().contains("The whole text"));
    assert_eq!(r.asked(), 3);
}

#[gpui::test]
fn prv_40_a_message_gone_from_gmail_is_asked_for_once(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[], false);
    r.mock.with(|s| s.messages.clear());
    r.pass();
    assert!(r.drawn(FAILED));
    for _ in 0..3 {
        r.open("t2");
        r.open("t1");
        r.sync();
    }
    assert_eq!(r.asked(), 1);
    assert!(r.drawn(FAILED), "and it still says so");
}

/// An account that syncs while the message keeps failing for want of a
/// connection: each automatic try waits for twice as many syncs.
#[test]
fn prv_40_automatic_tries_grow_further_apart() {
    use fini_app::reader::fetch::{Asks, Why};
    let k = (AccountId::new("a"), MessageId::new("m"));
    let mut asks: Asks<MessageId> = Asks::default();
    asks.start(k.clone());
    asks.failed(&k, Why::Connection, Some(0));
    let mut tried_at = vec![];
    for sync in 1..=200u64 {
        if !asks.synced(&[(k.0.clone(), sync)].into(), |_| true).is_empty() {
            tried_at.push(sync);
            asks.start(k.clone());
            asks.failed(&k, Why::Connection, Some(sync));
        }
    }
    assert_eq!(tried_at, [1, 3, 7, 15, 31, 63, 127, 191]);
    // Off screen, nothing is asked however often the account syncs.
    assert!((201..400).all(|s| asks.synced(&[(k.0.clone(), s)].into(), |_| false).is_empty()));
}

// ---- files --------------------------------------------------------------

/// Focus the first chip from the store's records: the source isn't here.
fn focus_strip(r: &mut Rig) {
    r.press("fini.attachment.focus_strip");
    let on = r.view.update(r.vcx, |v, _| att::area(&mut v.model, |a, _| a.strip.focused).flatten());
    assert_eq!(on, Some(0));
}

#[gpui::test]
fn att_39_open_waits_for_the_source_and_then_opens(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[("notes.txt", "one"), ("plan.txt", "two")], true);
    r.pass();
    r.online();
    focus_strip(&mut r);
    r.press("fini.attachment.next");
    r.press("fini.attachment.open");
    assert_eq!(r.note().as_deref(), Some("Downloading…"));
    assert!(r.opened().is_empty());
    r.pass();
    assert_eq!(r.opened(), ["plan.txt"], "the chip it was pressed on");
    assert_eq!(r.note(), None);
    r.pass();
    assert_eq!(r.opened().len(), 1, "once");
    assert_eq!(r.asked(), 1);
}

#[gpui::test]
fn att_39_a_dangerous_file_still_asks_before_it_opens(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[("setup.command", "echo hi")], true);
    r.pass();
    r.online();
    focus_strip(&mut r);
    r.press("fini.attachment.open");
    r.pass();
    assert!(r.opened().is_empty(), "nothing opens unasked");
    assert!(r.drawn("attachment-confirm-open"));
    r.press("fini.attachment.confirm");
    assert_eq!(r.opened(), ["setup.command"]);
}

#[gpui::test]
fn att_39_a_failed_download_names_the_file_and_can_be_pressed_again(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[("notes.txt", "one"), ("plan.txt", "two")], true);
    r.pass();
    focus_strip(&mut r);
    r.press("fini.attachment.save");
    r.pass();
    assert_eq!(r.note(), None);
    assert_eq!(r.banner().as_deref(), Some("Could not download notes.txt"));
    assert!(r.drawn("banner-0"));
    r.press("fini.attachment.save_all");
    r.pass();
    assert_eq!(r.banner().as_deref(), Some("Could not download 2 attachments"));
    r.online();
    r.press("fini.attachment.save_all");
    r.pass();
    assert_eq!(r.note(), None);
    for (f, b) in [("notes.txt", "one"), ("plan.txt", "two")] {
        assert_eq!(std::fs::read_to_string(r.downloads.join(f)).unwrap().trim_end(), b);
    }
}

/// Mail that changes just as the download fails mirrors the hub into the
/// windows in the same pass: the failure is still said, until it is clicked.
#[gpui::test]
fn att_39_a_failed_download_is_said_though_mail_changes_with_it(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[("notes.txt", "one")], true);
    r.pass();
    focus_strip(&mut r);
    r.press("fini.attachment.save");
    r.ui();
    runtime::runtime().block_on(r.integ.tick(0));
    for _ in 0..2 {
        let before = r.integ.hub.bump();
        r.ui();
        assert!(r.integ.hub.generation() > before);
        assert_eq!(r.banner().as_deref(), Some("Could not download notes.txt"));
    }
    r.view.update(r.vcx, |v, _| v.model.click_banner("Could not download notes.txt"));
    r.integ.hub.bump();
    r.ui();
    assert_eq!(r.banner(), None);
}

#[gpui::test]
fn att_39_save_and_quick_look_run_once_the_source_is_here(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[("notes.txt", "one")], true);
    r.pass();
    r.online();
    focus_strip(&mut r);
    r.press("fini.attachment.quick_look");
    r.pass();
    assert!(r.desk.calls().iter().any(|c| matches!(c, Call::QuickLook(..))), "{:?}", r.desk.calls());
    r.press("fini.attachment.save");
    assert!(r.downloads.join("notes.txt").exists(), "the source is here now: no second wait");
    assert_eq!(r.asked(), 1);
}

#[gpui::test]
fn att_39_nothing_runs_once_another_message_is_open(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[("notes.txt", "one")], true);
    r.pass();
    r.online();
    focus_strip(&mut r);
    r.press("fini.attachment.open");
    r.open("t2");
    r.pass();
    r.open("t1");
    r.pass();
    assert!(r.opened().is_empty());
    assert_eq!(r.note(), None);
}

/// The strip was read from the store, then the source came by itself: the
/// next command uses it instead of waiting for nothing.
#[gpui::test]
fn att_39_a_strip_from_the_store_uses_a_source_that_came_later(cx: &mut TestAppContext) {
    let mut r = rig(cx, &[("notes.txt", "one"), ("plan.txt", "two")], false);
    focus_strip(&mut r);
    r.press("fini.attachment.next");
    r.pass();
    r.press("fini.attachment.open");
    assert_eq!(r.opened(), ["plan.txt"]);
}
