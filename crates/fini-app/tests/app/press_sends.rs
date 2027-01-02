//! A press reaches Gmail about a second later, not at the next poll (REQ-TRI-24, D246):
//! the app's own loop at its own times, a command in a window, and the local mock.

use fini_app::integration::{mirror, runtime, Hub, Integration};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::View;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_sync::test_support::{google_account_on_mock, MockGmail, MockMessage};
use fini_sync::{MemorySyncStore, SyncStore, SystemClock};
use fini_triage::{AccountInfo, MessageKey, Triage};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct World {
    gmail: Arc<MockGmail>,
    hub: Arc<Hub>,
    store: Arc<MemorySyncStore>,
    shared: SharedRef,
    window: WindowModel,
    looped: tokio::task::JoinHandle<()>,
    _secrets: Arc<dyn fini_core::secret::SecretStore>,
}

impl Drop for World {
    fn drop(&mut self) {
        self.looped.abort();
        runtime::uninstall();
    }
}

fn until(what: &str, mut f: impl FnMut() -> bool) -> Duration {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
    t0.elapsed()
}

/// One mail in the inbox, just synced: the next poll is almost 30 s away.
fn world() -> World {
    let gmail = runtime::runtime().block_on(MockGmail::start_empty());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    gmail.with(|s| {
        s.insert_message(MockMessage {
            id: "m1".into(),
            thread_id: "t1".into(),
            labels: ["INBOX".to_string()].into(),
            raw: b"From: Kate <kate@example.net>\r\nTo: pat@example.com\r\nSubject: Plans\r\nMessage-ID: <m1@example.net>\r\n\r\nSee you there\r\n".to_vec(),
            internal_date: now - 60_000,
            snippet: "See you there".into(),
        })
    });
    let (provider, auth, secrets) = google_account_on_mock(&gmail, "me", "pat@example.com");
    let mut account = Account::new(AccountId::new("me"), "pat@example.com", ProviderKind::Gmail, Ownership::Mine);
    account.screener_on = false;
    let store = Arc::new(MemorySyncStore::new());
    let mut integ = Integration::new(Triage::with_defaults());
    integ.add_account(AccountInfo::new(account, "Me", "account.1"), provider, store.clone(), auth, Arc::new(SystemClock));
    let hub = integ.hub.clone();
    runtime::install(hub.clone());
    let looped = runtime::start(integ);
    let me = AccountId::new("me");
    let key = MessageKey { account: me.clone(), message: MessageId::new("m1") };
    until("the first load", || hub.triage.lock().unwrap().inbox.message(&key).is_some() && store.full_sync(&me).unwrap().is_none());
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(Builder::default().account("me", "Me", "pat@example.com").build(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let window = WindowModel::new(shared.clone(), WindowKind::Viewer);
    World { gmail, hub, store, shared, window, looped, _secrets: secrets }
}

impl World {
    fn press(&mut self, cmd: &str) {
        mirror::mirror_shared(&self.hub, &self.shared);
        self.window.go(View::AllMail);
        self.window.place_cursor(0, Some(ThreadId::new("t1")));
        self.window.run(cmd);
    }

    fn in_inbox(&self) -> bool {
        self.gmail.labels_of("m1").contains("INBOX")
    }

    fn sends(&self) -> usize {
        self.gmail.count("POST", "messages/batchModify")
    }
}

#[test]
fn tri_24_done_reaches_gmail_long_before_the_poll() {
    let mut w = world();
    // Fini sorted the mail: that change waits for the poll.
    let me = AccountId::new("me");
    until("the class is in the outbox", || !w.store.outbox(&me).unwrap().is_empty());
    w.gmail.clear_requests();
    std::thread::sleep(Duration::from_millis(3_500));
    assert_eq!(w.gmail.requests().len(), 0, "sorting alone sends nothing");
    w.press("fini.done");
    let took = until("Done", || !w.in_inbox());
    println!("Done reached Gmail after {took:.2?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(w.gmail.requests().iter().all(|r| !r.path.ends_with("/history")), "no question for new mail");
}

#[test]
fn tri_24_an_undo_within_the_second_leaves_the_mail_in_the_inbox() {
    let mut w = world();
    w.gmail.clear_requests();
    w.press("fini.done");
    std::thread::sleep(Duration::from_millis(400));
    w.press("fini.undo");
    until("both are sent", || w.sends() >= 2 && w.store.outbox(&AccountId::new("me")).unwrap().is_empty());
    assert!(w.in_inbox());
}
