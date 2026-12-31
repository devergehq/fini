//! The server of one account answers nothing for as long as the test runs: the real
//! sync loop, a real key, and local mocks as Gmail (D245).

use super::*;
use fini_app::integration::engine::NewAccount;
use fini_app::integration::{mirror, runtime, Integration};
use fini_core::account::{Account as Acc, Ownership, ProviderKind};
use fini_sync::test_support::{google_account_with, MockMessage};
use fini_sync::{MemorySyncStore, SystemClock};
use fini_triage::{AccountInfo, MessageKey, Triage};
use std::time::{Duration, Instant};

fn mail(id: &str) -> MockMessage {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    MockMessage {
        id: id.into(),
        thread_id: format!("{id}-t"),
        labels: ["INBOX".to_string()].into(),
        raw: format!("From: Kate <kate@example.net>\r\nTo: pat@example.com\r\nSubject: Plans\r\nMessage-ID: <{id}@example.net>\r\nContent-Type: text/plain\r\n\r\nSee you.\r\n").into_bytes(),
        internal_date: now - 60_000,
        snippet: "See you".into(),
    }
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn prv_12_done_reaches_gmail_while_another_server_is_silent() {
    let env = env();
    env.me.gmail.with(|s| s.insert_message(mail("m1")));
    env.dev.gmail.with(|s| s.insert_message(mail("d1")));
    let mut integ = Integration::new(Triage::with_defaults());
    integ.set_poll_interval_ms(Some(1_000));
    let hub = integ.hub.clone();
    for (id, address, gmail) in [("dev", "pat@deverge.example", &env.dev.gmail), ("me", "pat@example.com", &env.me.gmail)] {
        // Longer than this test: only the pass going on without the account helps.
        let g = google_account_with(gmail, id, address, fini_http::Limits { silence: Duration::from_secs(600), ..Default::default() });
        let mut a = Acc::new(AccountId::new(id), address, ProviderKind::Gmail, Ownership::Mine);
        a.screener_on = false;
        hub.connect(NewAccount { info: AccountInfo::new(a, id, "account.1"), provider: g.provider, store: Arc::new(MemorySyncStore::new()), auth: g.auth, clock: Arc::new(SystemClock) });
    }
    runtime::install(hub.clone());
    let sync = runtime::start(integ);
    let here = |a: &str, m: &str| hub.triage.lock().unwrap().inbox.message(&MessageKey { account: AccountId::new(a), message: MessageId::new(m) }).is_some();
    until("the first load", || here("me", "m1") && here("dev", "d1"));
    env.dev.gmail.clear_requests();
    env.dev.gmail.stall(Some("GET"), "/history", 10_000);
    until("the question without an answer", || env.dev.gmail.count_prefix("GET", "/history") > 0);

    mirror::mirror_shared(&hub, &env.shared);
    let mut w = env.window();
    w.go(View::AllMail);
    w.place_cursor(0, Some(ThreadId::new("m1-t")));
    w.run("fini.done");
    until("Done reaches Gmail", || !env.me.gmail.labels_of("m1").contains("INBOX"));
    env.me.gmail.with(|s| s.insert_message(mail("n1")));
    until("new mail shows", || here("me", "n1"));
    assert_eq!(env.dev.gmail.count_prefix("GET", "/history"), 1, "still the same question");
    sync.abort();
    runtime::uninstall();
}
