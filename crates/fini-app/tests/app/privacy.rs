//! Privacy and the renderer sandbox, through the app (build-shell-usr):
//! REQ-SEC-12 (the reader renders hostile HTML inert) and REQ-SEC-27 with
//! REQ-USR-10 (a fixture session talks only to the providers).
//!
//! No network: Gmail is fini-sync's local mock (the real GmailProvider over
//! HTTP on 127.0.0.1), DNS is a recording `TxtSource`, and the reader's
//! fetcher records instead of fetching.

use fini_app::integration::mirror::mirror;
use fini_app::integration::{self, Integration};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::reader::state::ReaderState;
use fini_app::reader::{self as reader, BodySource, MemorySource};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::{Mailbox, View};
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_mime::localauth::{LocalAuthResult, TxtSource};
use fini_render::fetch::Fetcher;
use fini_render::remote::RemoteChoice;
use fini_sync::test_support::{google_account_on_mock, MockGmail, MockMessage};
use fini_sync::{ManualClock, MemorySyncStore};
use fini_triage::{AccountInfo, Triage};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::net::TcpListener;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn shared_with(mb: Mailbox) -> SharedRef {
    Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))))
}

/// The reader's fetcher stand-in: records every URL, fetches nothing.
#[derive(Clone, Default)]
struct RecordingFetcher(Arc<Mutex<Vec<String>>>);

impl Fetcher for RecordingFetcher {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        self.0.lock().unwrap().push(url.to_string());
        Err("recorded, not fetched".into())
    }
}

fn host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    rest.split(['/', '?', '#', ':']).next().unwrap_or("").to_string()
}

// ───────────────────────── REQ-SEC-12 ─────────────────────────

/// A fixture with `<script>`, an `onload` handler, a form posting to a live
/// local test server and `<img src="file:///etc/hosts">`, opened through the
/// app's reader path (sanitiser → Blitz → the window's bitmap): no script
/// runs, nothing is posted, and nothing is loaded — not even after the user
/// allows remote content, when only `RemotePlan.fetch` URLs are fetched.
#[test]
fn sec_12_reader_runs_no_script_posts_no_form_and_loads_no_file_url() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let post_to = format!("http://{}/collect", server.local_addr().unwrap());
    let body = format!(
        r#"<html><body onload="document.body.innerHTML='ONLOAD'+'-RAN'">
<p>Visible text</p>
<script>document.write('SCRIPT'+'-RAN'); fetch('{post_to}?js=1');</script>
<img src="x.png" onerror="document.write('ERROR'+'-RAN')">
<form action="{post_to}" method="post"><input name="secret" value="v"><button type="submit">Send form</button></form>
<img src="file:///etc/hosts" alt="">
<img src="fini://internal/secret.png" alt="">
<iframe src="file:///etc/passwd"></iframe>
<img src="https://cdn.vendor.example/hero.png" width="10" height="10" alt="">
</body></html>"#
    );
    let raw = format!(
        "From: Vendor <news@vendor.example>\r\nTo: me@example.com\r\nSubject: Hostile\r\nMessage-ID: <hostile@vendor.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{body}\r\n"
    );
    let mb = Builder::default().account("a1", "PER", "me@example.com").thread("a1", "t1", "Vendor", "Hostile", MailClass::Important, &[]).build();
    let mut src = MemorySource::default();
    src.insert(MessageId::new("t1-m1"), raw.into_bytes());
    let fetched = RecordingFetcher::default();
    let f2 = fetched.clone();
    reader::configure(|s| {
        s.source = Box::new(src);
        s.fetcher = std::sync::Arc::new(f2);
        s.scale = 1.0;
        s.deadline = Duration::from_secs(30);
    });
    let messages: Vec<_> = mb.thread_messages(&ThreadId::new("t1")).into_iter().cloned().collect();
    let mut st = ReaderState::default();
    st.show(Some(ThreadId::new("t1")), messages, false, Instant::now());
    assert!(st.cards[0].is_html(), "rendered as HTML through the sandboxed path");
    assert!(paint_body(&mut st, 0), "Blitz painted the body");
    let text = st.cards[0].body_text();
    assert!(text.contains("Visible text"), "{text}");
    for ran in ["ONLOAD-RAN", "SCRIPT-RAN", "ERROR-RAN"] {
        assert!(!text.contains(ran), "a script or handler ran: {text}");
    }
    assert!(!text.contains("Send form"), "the form is inert (removed): {text}");
    // Clicking anywhere in the body never navigates or submits.
    for y in (0..200).step_by(10) {
        let e = st.click(0, 20.0, y as f32);
        assert!(matches!(e, fini_app::reader::state::Effect::None), "{e:?}");
    }
    st.downloads_done();
    assert!(fetched.0.lock().unwrap().is_empty(), "blocked by default: nothing fetched");

    // The user allows remote content: only the plan's http(s) URL is fetched.
    st.choose(0, RemoteChoice::LoadOnce);
    let _ = paint_body(&mut st, 0);
    st.downloads_done();
    let urls = fetched.0.lock().unwrap().clone();
    assert!(urls.iter().all(|u| u.starts_with("https://") || u.starts_with("http://")), "{urls:?}");
    assert!(!urls.iter().any(|u| u.contains("etc/hosts") || u.contains("etc/passwd") || u.starts_with("fini") || u.contains("/collect")), "{urls:?}");
    assert!(urls.iter().any(|u| u == "https://cdn.vendor.example/hero.png"), "the allowed image is the plan: {urls:?}");

    // The local server never saw a connection (no form post, no script fetch).
    std::thread::sleep(Duration::from_millis(50));
    match server.accept() {
        Ok((mut s, _)) => {
            let mut buf = String::new();
            let _ = s.read_to_string(&mut buf);
            panic!("something connected to the form target: {buf}");
        }
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock),
    }
}

// ───────────────────── REQ-SEC-27, REQ-USR-10 ─────────────────────

/// DNS that records each TXT name with the phase it was asked in.
#[derive(Clone, Default)]
struct RecordingDns {
    phase: Arc<Mutex<&'static str>>,
    asked: Arc<Mutex<Vec<(String, &'static str)>>>,
}

impl TxtSource for RecordingDns {
    fn txt(&self, name: &str) -> Option<Vec<String>> {
        let phase = *self.phase.lock().unwrap();
        self.asked.lock().unwrap().push((name.to_string(), phase));
        None
    }
}

/// The reader's body source over what sync cached (raw bytes and the local
/// DKIM/DMARC result stored at sync): opening reads only local state.
struct Cached {
    raw: HashMap<MessageId, Vec<u8>>,
    local: HashMap<MessageId, LocalAuthResult>,
}

impl BodySource for Cached {
    fn raw(&self, id: &MessageId) -> Option<Vec<u8>> {
        self.raw.get(id).cloned()
    }
    fn local_auth(&self, id: &MessageId) -> LocalAuthResult {
        self.local.get(id).cloned().unwrap_or_default()
    }
}

/// The production host each mock endpoint stands for (GoogleEndpoints'
/// defaults); anything else is reported as unknown and fails the test.
fn google_host(path: &str) -> String {
    if path.starts_with("/gmail/") || path.starts_with("/upload/gmail/") {
        "gmail.googleapis.com".into()
    } else if path == "/token" || path == "/revoke" {
        "oauth2.googleapis.com".into()
    } else if path.starts_with("/o/oauth2/") {
        "accounts.google.com".into()
    } else if path.starts_with("/oauth2/") || path.starts_with("/userinfo") {
        "www.googleapis.com".into()
    } else {
        format!("UNKNOWN{path}")
    }
}

fn mail(id: &str, from: &str, subject: &str, extra_headers: &str, html: &str, date: i64) -> MockMessage {
    let domain = from.split('@').nth(1).unwrap();
    let raw = format!(
        "From: {from}\r\nTo: pat@example.com\r\nSubject: {subject}\r\nMessage-ID: <{id}@{domain}>\r\nDate: Thu, 11 Dec 2025 09:00:00 +0000\r\n\
DKIM-Signature: v=1; a=rsa-sha256; d={domain}; s=sel1; h=from:subject; bh=AAAA; b=AAAA\r\n{extra_headers}\
MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body>{html}</body></html>\r\n"
    );
    MockMessage {
        id: id.into(),
        thread_id: id.into(),
        labels: ["INBOX".to_string(), "UNREAD".to_string()].into_iter().collect(),
        raw: raw.into_bytes(),
        internal_date: date,
        snippet: subject.into(),
    }
}

/// A fixture session: mail arrives (twice), Fini reads, triages, searches
/// and replies with remote images blocked, no link clicked and no agent;
/// every outbound connection is captured. The capture holds only Google's
/// API and OAuth hosts and DNS TXT queries for `<selector>._domainkey` and
/// `_dmarc` of sender domains, each made during the sync that verified the
/// message and none on open; nothing goes to Gravatar, a BIMI logo, a
/// favicon or any sender host. Allowing one sender's remote content and
/// opening their message then adds only that message's remote host, and the
/// metadata panel shows the local DKIM/DMARC result stored at sync.
#[test]
fn sec_27_usr_10_fixture_session_connects_only_to_providers_and_sync_time_dns() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let gmail = rt.block_on(MockGmail::start_empty());
    let (provider, auth, _secrets) = google_account_on_mock(&gmail, "dev", "pat@example.com");
    let dns = RecordingDns::default();
    *dns.phase.lock().unwrap() = "sync";
    let mut integ = Integration::new(Triage::with_defaults()).with_dns(Box::new(dns.clone()));
    let mut acc = Account::new(AccountId::new("dev"), "pat@example.com", ProviderKind::Gmail, Ownership::Mine);
    acc.screener_on = false;
    let clock = ManualClock::new(1_765_500_000_000);
    integ.add_account(AccountInfo::new(acc, "DEV", "account.1"), provider, Arc::new(MemorySyncStore::new()), auth, clock.clone());

    // Mail a sender would like to be pinged by: avatar, BIMI, favicon,
    // a tracking pixel and a remote image.
    let lures = r#"<link rel="icon" href="https://news.shop.example/favicon.ico"><img src="https://px.shop.example/open.gif" width="1" height="1" alt="">"#;
    let bimi = "BIMI-Location: v=BIMI1; l=https://bimi.shop.example/logo.svg\r\nBIMI-Indicator: PHN2Zy8+\r\n";
    gmail.with(|s| {
        s.insert_message(mail("m1", "news@shop.example", "Big sale", bimi, &format!("<p>Sale</p>{lures}<img src=\"https://cdn.shop.example/hero.jpg\" alt=\"\">"), 1_765_500_000_000));
        s.insert_message(mail("m2", "ann@client.example", "Contract", "", "<p>Please sign</p><img src=\"https://img.client.example/sig.png\" alt=\"\">", 1_765_500_001_000));
    });
    let tick = |integ: &mut Integration, clock: &ManualClock| {
        clock.advance(61_000);
        use fini_sync::auth::Clock;
        let now = clock.now_ms() as i64;
        rt.block_on(integ.tick(now));
    };
    tick(&mut integ, &clock);
    // More mail arrives.
    gmail.with(|s| s.insert_message(mail("m3", "bob@partner.example", "Lunch?", "", "<p>Thursday?</p><img src=\"https://www.gravatar.com/avatar/00000000000000000000000000000000?d=identicon\" alt=\"\">", 1_765_500_002_000)));
    tick(&mut integ, &clock);
    tick(&mut integ, &clock);

    let hub = integ.hub.clone();
    integration::install(hub.clone());
    let shared = shared_with(Mailbox::default());
    mirror(&hub, &mut shared.borrow_mut().mailbox);
    let mut w = WindowModel::new(shared.clone(), WindowKind::Viewer);
    w.width = 1300.0;
    assert!(w.shared.borrow().mailbox.messages.len() >= 3, "mail synced into the app");

    // Opening reads what sync cached; from here DNS answers are "open".
    let raw: HashMap<MessageId, Vec<u8>> = gmail.with(|s| s.messages.values().map(|m| (MessageId::new(m.id.clone()), m.raw.clone())).collect());
    let local = hub.local_auth.lock().unwrap().clone();
    let fetched = RecordingFetcher::default();
    let f2 = fetched.clone();
    reader::configure(|s| {
        s.source = Box::new(Cached { raw, local });
        s.fetcher = std::sync::Arc::new(f2);
        s.scale = 1.0;
        s.deadline = Duration::from_secs(30);
    });
    *dns.phase.lock().unwrap() = "open";
    let before_open = gmail.requests().len();

    // Read every thread through the reader, painting each body.
    let mut st = ReaderState::default();
    let threads: Vec<ThreadId> = w.rows().iter().map(|r| r.thread.clone()).collect();
    let all_threads: Vec<ThreadId> = w.shared.borrow().mailbox.rows(&View::AllMail, &[]).iter().map(|r| r.thread.clone()).collect();
    assert!(all_threads.len() >= 3, "{all_threads:?}");
    for t in &all_threads {
        let msgs: Vec<_> = w.shared.borrow().mailbox.thread_messages(t).into_iter().cloned().collect();
        st.show(Some(t.clone()), msgs, false, Instant::now());
        for i in 0..st.cards.len() {
            st.expand(i, false);
            let _ = paint_body(&mut st, i);
        }
        st.downloads_done();
    }
    assert!(fetched.0.lock().unwrap().is_empty(), "remote content blocked by default: {:?}", fetched.0.lock().unwrap());
    assert_eq!(gmail.requests().len(), before_open, "opening cached mail asks the provider for nothing");

    // Triage, search and reply.
    w.cursor = 0;
    w.run("fini.star");
    if threads.len() > 1 {
        w.cursor = 1;
        w.run("fini.done");
    }
    w.run("fini.search");
    for c in "Contract".chars() {
        w.edit(Some(&c.to_string()));
    }
    w.run("fini.search.run");
    w.run("fini.go_to.inbox");
    w.cursor = 0;
    w.run("fini.reply");
    w.edit(Some("Thanks"));
    w.run("fini.compose.save");
    *dns.phase.lock().unwrap() = "sync";
    tick(&mut integ, &clock);
    tick(&mut integ, &clock);

    // ── The capture ──
    let hosts: BTreeSet<String> = gmail.requests().iter().map(|r| google_host(&r.path)).collect();
    let allowed: BTreeSet<&str> = ["gmail.googleapis.com", "oauth2.googleapis.com", "accounts.google.com", "www.googleapis.com"].into();
    assert!(hosts.contains("gmail.googleapis.com"), "{hosts:?}");
    for h in &hosts {
        assert!(allowed.contains(h.as_str()), "connection to {h} outside the providers: {hosts:?}");
    }
    assert!(gmail.requests().iter().all(|r| r.host.starts_with("127.0.0.1")), "every request went to the local mock");
    assert!(fetched.0.lock().unwrap().is_empty(), "no sender host, avatar, BIMI logo or favicon fetched");

    // DNS: only DKIM keys and DMARC records of sender domains, all at sync.
    let asked = dns.asked.lock().unwrap().clone();
    assert!(!asked.is_empty(), "local DKIM/DMARC verification asked DNS at sync");
    for (name, phase) in &asked {
        assert!(name.contains("._domainkey.") || name.starts_with("_dmarc."), "unexpected TXT {name}");
        assert_eq!(*phase, "sync", "{name} asked when a message was opened");
    }
    for d in ["shop.example", "client.example", "partner.example"] {
        assert!(asked.iter().any(|(n, _)| n == &format!("sel1._domainkey.{d}")), "{d}: {asked:?}");
    }
    assert!(!asked.iter().any(|(n, _)| n.contains("gravatar") || n.contains("bimi")), "{asked:?}");

    // Allowing one sender's remote content adds only that message's hosts.
    let sale = all_threads
        .iter()
        .find(|t| w.shared.borrow().mailbox.thread(t).is_some_and(|th| th.subject == "Big sale"))
        .cloned()
        .expect("the shop thread");
    let msgs: Vec<_> = w.shared.borrow().mailbox.thread_messages(&sale).into_iter().cloned().collect();
    st.show(None, vec![], false, Instant::now());
    st.show(Some(sale), msgs, false, Instant::now());
    st.choose(0, RemoteChoice::AlwaysFromSender);
    let _ = paint_body(&mut st, 0);
    st.downloads_done();
    let remote: BTreeSet<String> = fetched.0.lock().unwrap().iter().map(|u| host(u)).collect();
    assert!(remote.contains("cdn.shop.example"), "{remote:?}");
    for h in &remote {
        assert!(h.ends_with("shop.example"), "only that message's own remote hosts: {remote:?}");
    }
    assert!(!remote.contains("px.shop.example"), "tracking pixels stay blocked even when allowed: {remote:?}");
    assert!(!remote.contains("bimi.shop.example") && !remote.contains("news.shop.example"), "no BIMI logo or favicon: {remote:?}");

    // The metadata panel shows the local result stored at sync.
    let panel = st.metadata_panel().expect("metadata panel");
    let has_local = panel.auth_rows.iter().flatten().chain(panel.local_only.iter()).any(|r| r.local.is_some());
    assert!(has_local, "local DKIM/DMARC beside the provider's: {panel:?}");
    integration::runtime::uninstall();
}

/// Paint the whole of card `i`'s HTML body, as scrolling through it does.
fn paint_body(st: &mut fini_app::reader::state::ReaderState, i: usize) -> bool {
    let Some((_, h)) = st.cards[i].painted_size() else { return false };
    (0..h.div_ceil(fini_app::views::reader::strips::STRIP_ROWS)).all(|n| st.strip(i, n).is_some())
}
