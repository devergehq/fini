//! Attachments (ATT, 06). Provider bytes come from the local mock Gmail
//! server (127.0.0.1:0) and its request log is the evidence for what was
//! downloaded; the store is a real encrypted store in a temp dir; the desktop
//! (open, Quick Look, pasteboard, Finder) is a recording fake. No network.

use base64::Engine as _;
use fini_app::areas::Area;
use fini_app::attachments::cache::{self, Cache};
use fini_app::attachments::desktop::{Call, RecordingDesktop};
use fini_app::attachments::download::{self, AttachmentSource, Event, FetchError};
use fini_app::attachments::handoff::{Handoff, Opened};
use fini_app::attachments::{self as att, cloud, drawing, meta, names, preview, risk, tnef, AttachmentsArea, DropTarget, Services};
use fini_app::keymap::{Keymap, Platform, Preset, Stroke};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::View;
use fini_app::views::main::model::{Overlay, Pane, Request, Shared, SharedRef, WindowModel};
use fini_app::search::source::ProviderSource;
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::secret::MemorySecretStore;
use fini_sync::test_support::{google_account_on_mock, MockGmail};
use fini_store::attachments::{AttachmentRecord, AttachmentState, Disposition, Risk};
use fini_store::decrypt::read_quarantine;
use fini_store::{DecryptDir, Store, StorePaths};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DAY: i64 = 86_400_000;
const NOW: i64 = 1_800_000_000_000;
const MB: usize = 1024 * 1024;

// ---- fixtures -----------------------------------------------------------

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    paths: StorePaths,
    store: Arc<Store>,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let paths = StorePaths { data_dir: root.join("data"), cache_dir: root.join("cache") };
    let secrets = MemorySecretStore::new();
    let store = Arc::new(Store::open(paths.clone(), &secrets).unwrap());
    Env { _dir: dir, root, paths, store }
}

impl Env {
    fn cache(&self, cap: u64) -> Cache {
        Cache::new(self.store.clone(), cap)
    }
    fn handoff(&self, desktop: Arc<RecordingDesktop>) -> Handoff {
        let downloads = self.root.join("Downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        Handoff::new(DecryptDir::start_session(self.paths.decrypt_parent()).unwrap(), Box::new(desktop), downloads)
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(files_under(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

fn sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect()
}

async fn gmail(id: &str) -> (Arc<MockGmail>, ProviderSource) {
    let mock = MockGmail::start_empty().await;
    let (provider, _auth, _secrets) = google_account_on_mock(&mock, id, &format!("pat@{id}.example"));
    (mock, ProviderSource::new(AccountId::new(id), provider))
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE.encode(b)
}

/// A MIME part of a `format=full` payload.
fn part(pid: &str, filename: &str, mime: &str, size: usize, att_id: &str, disposition: &str, cid: Option<&str>) -> Value {
    let mut headers = vec![json!({"name": "Content-Disposition", "value": format!("{disposition}; filename=\"{filename}\"")})];
    if let Some(c) = cid {
        headers.push(json!({"name": "Content-ID", "value": format!("<{c}>")}));
    }
    json!({"partId": pid, "mimeType": mime, "filename": filename, "headers": headers, "body": {"attachmentId": att_id, "size": size}})
}

fn message(id: &str, date_ms: i64, html: &str, parts: Vec<Value>) -> Value {
    let mut all = vec![json!({"partId": "0", "mimeType": "text/html", "filename": "", "headers": [], "body": {"size": html.len(), "data": b64(html.as_bytes())}})];
    all.extend(parts);
    json!({
        "id": id,
        "threadId": format!("t-{id}"),
        "internalDate": date_ms.to_string(),
        "labelIds": ["INBOX"],
        "payload": {
            "partId": "", "mimeType": "multipart/mixed", "filename": "",
            "headers": [
                {"name": "From", "value": "Billing <billing@vendor.example>"},
                {"name": "Subject", "value": format!("Message {id}")}
            ],
            "parts": all
        }
    })
}

fn serve_message(mock: &MockGmail, m: &Value) {
    let id = m["id"].as_str().unwrap();
    mock.script(Some("GET"), &format!("messages/{id}"), 200, &m.to_string(), None, 1);
}

/// Script the bytes of one attachment (`times` answers).
fn serve_bytes(mock: &MockGmail, message: &str, att_id: &str, bytes: &[u8], times: usize) {
    let body = json!({"size": bytes.len(), "data": b64(bytes)}).to_string();
    mock.script(Some("GET"), &format!("messages/{message}/attachments/{att_id}"), 200, &body, None, times);
}

fn attachment_requests(mock: &MockGmail) -> Vec<String> {
    mock.requests().into_iter().filter(|r| r.path.contains("/attachments/")).map(|r| r.path).collect()
}

/// A record for a message, as sync would write it.
fn record(id: &str, message: &str, filename: &str, size: u64) -> AttachmentRecord {
    AttachmentRecord {
        id: id.into(),
        account: AccountId::new("a"),
        message: MessageId::new(message),
        thread: ThreadId::new("t1"),
        part_id: format!("p-{id}"),
        filename: filename.into(),
        declared_type: "application/pdf".into(),
        sniffed_type: None,
        size,
        sha256: None,
        disposition: Disposition::Attachment,
        content_id: None,
        sender: "billing@vendor.example".into(),
        date_ms: NOW - DAY,
        subject: "Invoice".into(),
        state: AttachmentState::MetadataOnly,
        risk: risk::assess(filename, "application/pdf", None).level,
        pinned: false,
        last_used_ms: None,
    }
}

/// Incompressible bytes.
fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn pdf(text: &str) -> Vec<u8> {
    format!("%PDF-1.4\n% {text}\n1 0 obj << /Type /Catalog >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF\n").into_bytes()
}

// ---- window fixtures ----------------------------------------------------

fn window() -> WindowModel {
    let mb = Builder::default().account("a", "A", "pat@a.example").thread("a", "t1", "billing@vendor.example", "Invoice", MailClass::Important, &[]).attachments("t1", 3).build();
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let mut w = WindowModel::new(shared, WindowKind::Viewer);
    w.width = 1300.0;
    w
}

fn key(w: &mut WindowModel, k: &str) {
    w.key(Stroke::parse(k).unwrap(), Instant::now());
}

/// Run a command from the command palette by typing its title.
fn palette(w: &mut WindowModel, id: &str) {
    key(w, "cmd-k");
    assert!(matches!(w.overlay, Some(Overlay::Palette(_))), "palette opens");
    w.palette_type(&fini_app::commands::title(id));
    let picked = match &w.overlay {
        Some(Overlay::Palette(p)) => p.results.get(p.cursor).map(|r| p.entries[r.index].key()),
        _ => None,
    };
    assert_eq!(picked.as_deref(), Some(id), "palette picks {id}");
    key(w, "enter");
}

/// A window whose reader shows thread t1 (message t1-m1) with these cached attachments.
struct Reader {
    env: Env,
    desktop: Arc<RecordingDesktop>,
    w: WindowModel,
}

fn reader(files: &[(&str, Vec<u8>)]) -> Reader {
    let env = env();
    let desktop = Arc::new(RecordingDesktop::default());
    let cache = env.cache(cache::DEFAULT_CAP);
    for (i, (name, bytes)) in files.iter().enumerate() {
        let mut r = record(&format!("r{i}"), "t1-m1", name, bytes.len() as u64);
        cache.put(&mut r, bytes, NOW + i as i64).unwrap();
    }
    let handoff = env.handoff(desktop.clone());
    let mut w = window();
    att::area(&mut w, |a, _| {
        a.services = Some(Services { cache, handoff });
        a.now_ms = NOW;
    });
    w.focus = Pane::Reader;
    Reader { env, desktop, w }
}

fn focused(w: &mut WindowModel) -> Option<usize> {
    att::area(w, |a, _| a.strip.focused).unwrap()
}

// ---- REQ-ATT-01 ---------------------------------------------------------

#[tokio::test]
async fn att_01_sync_records_metadata_without_downloading_bytes() {
    let e = env();
    let cache = e.cache(cache::DEFAULT_CAP);
    let (mock, src) = gmail("a").await;
    let old = NOW - 60 * DAY; // too old for background download: nothing is fetched
    let m = message(
        "m1",
        old,
        "<p>Logo <img src=\"cid:logo1\"></p>",
        vec![
            part("1", "Q3 report.pdf", "application/pdf", 2 * MB, "ATT-pdf", "attachment", None),
            part("2", "logo.png", "image/png", 4_000, "ATT-logo", "inline", Some("logo1")),
            part("3", "data.csv", "text/csv", 12_000, "ATT-csv", "attachment", None),
        ],
    );
    serve_message(&mock, &m);
    let account = AccountId::new("a");
    let got = cache::on_sync(&src, &cache, &account, "m1", NOW).await.unwrap();
    assert_eq!(got.len(), 3);

    let lib = e.store.attachments().unwrap();
    assert_eq!(lib.len(), 3, "the library lists every attachment");
    let pdf = lib.iter().find(|r| r.filename == "Q3 report.pdf").unwrap();
    assert_eq!(pdf.declared_type, "application/pdf");
    assert_eq!(pdf.size, 2 * MB as u64);
    assert_eq!(pdf.sender, "Billing <billing@vendor.example>");
    assert_eq!(pdf.account, account);
    assert_eq!(pdf.date_ms, old);
    assert_eq!(pdf.disposition, Disposition::Attachment);
    assert_eq!(pdf.state, AttachmentState::MetadataOnly);
    let logo = lib.iter().find(|r| r.filename == "logo.png").unwrap();
    assert_eq!(logo.disposition, Disposition::Inline);
    assert_eq!(logo.content_id.as_deref(), Some("logo1"));
    assert_eq!(lib.iter().find(|r| r.filename == "data.csv").unwrap().declared_type, "text/csv");

    assert!(attachment_requests(&mock).is_empty(), "no attachment bytes were requested");
    assert!(files_under(&e.paths.blobs()).is_empty(), "the attachment cache is empty");
}

// ---- REQ-ATT-02 ---------------------------------------------------------

#[tokio::test]
async fn att_02_background_downloads_small_recent_safe_files_only() {
    let e = env();
    let cache = e.cache(cache::DEFAULT_CAP);
    let (mock, src) = gmail("a").await;
    let recent = NOW - 2 * DAY;
    let m1 = message(
        "m1",
        recent,
        "<p>hi</p>",
        vec![
            part("1", "statement.pdf", "application/pdf", 2 * MB, "ATT-pdf", "attachment", None),
            part("2", "footage.mov", "video/quicktime", 20 * MB, "ATT-mov", "attachment", None),
            part("3", "Installer.dmg", "application/x-apple-diskimage", 2 * MB, "ATT-dmg", "attachment", None),
        ],
    );
    let m2 = message("m2", NOW - 60 * DAY, "<p>old</p>", vec![part("1", "old.pdf", "application/pdf", 2 * MB, "ATT-old", "attachment", None)]);
    serve_message(&mock, &m1);
    serve_message(&mock, &m2);
    let bytes = {
        let mut b = pdf("statement");
        b.resize(2 * MB, b' ');
        b
    };
    serve_bytes(&mock, "m1", "ATT-pdf", &bytes, 1);
    let account = AccountId::new("a");
    cache::on_sync(&src, &cache, &account, "m1", NOW).await.unwrap();
    cache::on_sync(&src, &cache, &account, "m2", NOW).await.unwrap();

    let lib = e.store.attachments().unwrap();
    let state = |n: &str| lib.iter().find(|r| r.filename == n).unwrap().clone();
    let st = state("statement.pdf");
    assert_eq!(st.state, AttachmentState::Cached, "recent 2 MB PDF is cached");
    assert_eq!(st.sha256.as_deref(), Some(sha(&bytes).as_str()));
    assert!(cache.contains(&st));
    assert_eq!(state("footage.mov").state, AttachmentState::MetadataOnly, "20 MB is not");
    assert_eq!(state("old.pdf").state, AttachmentState::MetadataOnly, "60 days old is not");
    let dmg = state("Installer.dmg");
    assert_eq!(dmg.state, AttachmentState::MetadataOnly, ".dmg is not");
    assert_eq!(dmg.risk, Risk::Dangerous);
    assert_eq!(attachment_requests(&mock), vec!["/gmail/v1/users/me/messages/m1/attachments/ATT-pdf".to_string()]);
}

// ---- REQ-ATT-03 ---------------------------------------------------------

#[test]
fn att_03_cap_evicts_least_recently_used_and_keeps_pinned() {
    let e = env();
    let cap = 100 * MB as u64;
    let cache = e.cache(cap);
    let mut records = vec![];
    for i in 0..15 {
        let mut r = record(&format!("f{i:02}"), &format!("m{i}"), &format!("file{i}.bin"), (10 * MB) as u64);
        r.part_id = format!("p{i}");
        if i == 0 {
            r.pinned = true; // the oldest file, pinned
        }
        let bytes = noise(i as u64, 10 * MB);
        cache.put(&mut r, &bytes, NOW + i as i64).unwrap();
        records.push(r);
    }
    assert!(cache.usage() <= cap, "at or under 100 MB: {}", cache.usage());
    let lib = e.store.attachments().unwrap();
    let st = |id: &str| lib.iter().find(|r| r.id == id).unwrap().state;
    assert_eq!(st("f00"), AttachmentState::Pinned, "the pinned file remains");
    assert!(cache.contains(&records[0]));
    let evicted: Vec<usize> = (0..15).filter(|i| st(&format!("f{i:02}")) == AttachmentState::MetadataOnly).collect();
    assert!(!evicted.is_empty());
    // Exactly the least recently used unpinned files went: a prefix of f01, f02, …
    assert_eq!(evicted, (1..=evicted.len()).collect::<Vec<_>>());
    assert!(cache.contains(&records[14]), "the most recent stays");
    // Using a file makes it recent: f(first kept) survives the next put, the next one goes.
    let keep = evicted.len() + 1;
    let mut used = records[keep].clone();
    cache.get(&mut used, NOW + 100).unwrap().unwrap();
    let mut extra = record("f99", "m99", "late.bin", (10 * MB) as u64);
    cache.put(&mut extra, &noise(99, 10 * MB), NOW + 101).unwrap();
    assert!(cache.contains(&records[keep]), "recently used survives");
    assert!(!cache.contains(&records[keep + 1]), "the least recently used goes instead");
    assert!(cache.usage() <= cap);
}

// ---- REQ-ATT-04 (logic half; panel is manual) ---------------------------

/// Quick Look in search results shows the files of the result on screen, also
/// for one that only the server's look at the text finds.
#[test]
fn src_11_quick_look_shows_the_files_of_the_selected_result() {
    use fini_app::search::{self, merge::Merge, source::{Hit, Page}};
    let mut r = reader(&[("a.pdf", pdf("one"))]);
    let acct = AccountId::new("a");
    let mb = Builder::default()
        .account("a", "A", "pat@a.example")
        .thread("a", "t0", "sender", "Ledger one", MailClass::Important, &[])
        .thread("a", "t1", "billing@vendor.example", "Invoice", MailClass::Important, &[])
        .attachments("t1", 1)
        .thread("a", "t2", "sender", "Ledger two", MailClass::Important, &[])
        .build();
    r.w.shared.borrow_mut().mailbox = mb;
    r.w.run("fini.search");
    r.w.edit(Some("ledger"));
    r.w.run("fini.search.run");
    let mut m = Merge::new([acct.clone()]);
    let hit = |(i, t): (usize, &str)| Hit { account: acct.clone(), thread: ThreadId::new(t), message: MessageId::new(format!("{t}-m1")), date_ms: 10 - i as i64, subject: String::new(), from: String::new(), snippet: String::new() };
    m.page(&acct, Page { hits: ["t0", "t1", "t2"].into_iter().enumerate().map(hit).collect(), next: None });
    search::deliver(&mut r.w, "ledger", &m);
    r.w.put_cursor(1);
    r.w.focus = Pane::Reader;
    key(&mut r.w, "tab");
    assert_eq!(focused(&mut r.w), Some(0), "the chip of t1");
    key(&mut r.w, "space");
    let ql = att::area(&mut r.w, |a, _| a.services.as_ref().unwrap().handoff.quick_look.clone()).unwrap().expect("panel open");
    assert_eq!(std::fs::read(&ql.paths[0]).unwrap(), pdf("one"));
}

#[test]
fn att_04_quick_look_steps_and_close_returns_focus_and_deletes_copies() {
    let mut r = reader(&[("a.pdf", pdf("one")), ("b.pdf", pdf("two")), ("c.pdf", pdf("three"))]);
    key(&mut r.w, "tab");
    assert_eq!(focused(&mut r.w), Some(0));
    key(&mut r.w, "space");
    let ql = att::area(&mut r.w, |a, _| a.services.as_ref().unwrap().handoff.quick_look.clone()).unwrap().expect("panel open");
    assert_eq!(ql.paths.len(), 3, "the panel steps through the message's attachments");
    assert_eq!(ql.current, 0, "previews the first");
    let decrypt = att::area(&mut r.w, |a, _| a.services.as_ref().unwrap().handoff.decrypt.path().to_path_buf()).unwrap();
    for p in &ql.paths {
        assert!(p.starts_with(&decrypt), "a decrypted copy in the per-session directory");
    }
    assert_eq!(std::fs::read(&ql.paths[0]).unwrap(), pdf("one"));
    match r.desktop.calls().last() {
        Some(Call::QuickLook(items, 0)) => assert_eq!(items, &ql.paths),
        c => panic!("{c:?}"),
    }
    // The panel's next item.
    att::area(&mut r.w, |a, _| a.services.as_mut().unwrap().handoff.quick_look_step(true).map(|q| q.current)).unwrap();
    // The panel closes itself.
    att::area(&mut r.w, |a, w| a.quick_look_closed(w));
    assert_eq!(focused(&mut r.w), Some(1), "the second chip has keyboard focus");
    assert_eq!(r.w.focus, Pane::Reader);
    for p in &ql.paths {
        assert!(!p.exists(), "copy deleted: {}", p.display());
    }
    assert!(files_under(&decrypt).is_empty());
}

// ---- REQ-ATT-05 ---------------------------------------------------------

#[tokio::test]
async fn att_05_referenced_inline_images_drawn_in_body_unreferenced_in_strip() {
    let html = "<p><img src=\"cid:img-a\"> and <img src='cid:IMG-B'></p>";
    let m = message(
        "m1",
        NOW,
        html,
        vec![
            part("1", "a.png", "image/png", 40_000, "A", "inline", Some("img-a")),
            part("2", "b.png", "image/png", 40_000, "B", "inline", Some("img-b")),
            part("3", "c.png", "image/png", 40_000, "C", "inline", Some("img-c")),
        ],
    );
    let (mock, src) = gmail("a").await;
    serve_message(&mock, &m);
    let parts = src.message_parts("m1").await.unwrap();
    let records = meta::from_parts(&AccountId::new("a"), &parts);
    let body = parts.html.clone().unwrap_or_default();
    let in_body: Vec<&str> = meta::body_images(&records, &body).iter().map(|r| r.filename.as_str()).collect();
    let strip: Vec<&str> = meta::strip(&records, &body).iter().map(|r| r.filename.as_str()).collect();
    assert_eq!(in_body, vec!["a.png", "b.png"], "two in the body");
    assert_eq!(strip, vec!["c.png"], "one chip in the strip");
    // A referenced logo under 10 KB is never in the library; an unreferenced one is.
    let mut logo = records[0].clone();
    logo.size = 3_000;
    assert!(!meta::in_library(&logo, &body));
    assert!(meta::in_library(&records[0], &body));
    // The strip model the reader shows uses the same rule.
    let mut a = AttachmentsArea::default();
    a.show(records, body);
    assert_eq!(a.strip.chips().len(), 1);
}

// ---- REQ-ATT-06 (logic half; Finder drop is manual) ---------------------

#[tokio::test]
async fn att_06_drag_out_writes_plaintext_at_drop_and_never_offers_cache_path() {
    let e = env();
    let desktop = Arc::new(RecordingDesktop::default());
    let mut h = e.handoff(desktop);
    let cache = e.cache(cache::DEFAULT_CAP);
    let (mock, src) = gmail("a").await;
    // Uncached 5 MB attachment, fetched at drop time.
    let mut big = pdf("big");
    big.resize(5 * MB, b'x');
    serve_bytes(&mock, "m1", "ATT-big", &big, 1);
    let mut uncached = record("u", "m1", "big.pdf", big.len() as u64);
    uncached.part_id = "ATT-big".into();
    // Cached one.
    let small = pdf("small");
    let mut cached = record("c", "m2", "small.pdf", small.len() as u64);
    cache.put(&mut cached, &small, NOW).unwrap();

    // Drag start: only the cached one has a file URL, in the decrypt dir.
    assert_eq!(h.drag_file_url(&uncached, None).unwrap(), None, "uncached: a promise only");
    let plain = cache.get(&mut cached.clone(), NOW).unwrap().unwrap();
    let url = h.drag_file_url(&cached, Some(&plain)).unwrap().unwrap();
    assert!(url.starts_with(h.decrypt.path()));
    assert!(!url.starts_with(e.paths.blobs()), "never a path inside the cache");

    // Drop: promises resolve into the Finder folder.
    let drop = e.root.join("Desktop");
    std::fs::create_dir_all(&drop).unwrap();
    let never = AtomicBool::new(false);
    let fetched = download::download(&src, "m1", "ATT-big", big.len() as u64, &|_| {}, &never, Duration::from_millis(1)).await.unwrap();
    let a = h.fulfil_promise(&uncached, &fetched, &drop).unwrap();
    let b = h.fulfil_promise(&cached, &plain, &drop).unwrap();
    assert_eq!(sha(&std::fs::read(&a).unwrap()), sha(&big), "matches the provider's bytes");
    assert_eq!(sha(&std::fs::read(&b).unwrap()), sha(&small));
    assert_eq!(a.parent().unwrap(), drop);
    assert_eq!(attachment_requests(&mock).len(), 1, "downloaded at drop time");
}

// ---- REQ-ATT-07 ---------------------------------------------------------

#[test]
fn att_07_dropped_files_attach_to_compose_or_open_a_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let f1 = dir.path().join("one.pdf");
    let f2 = dir.path().join("two.txt");
    std::fs::write(&f1, b"1").unwrap();
    std::fs::write(&f2, b"2").unwrap();
    let files = vec![f1.clone(), f2.clone()];
    let want: Vec<String> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();

    // Onto an open composer.
    let mut w = window();
    w.full_screen = true;
    w.run("fini.compose");
    assert!(w.compose.is_some());
    assert_eq!(att::drop_files(&mut w, DropTarget::Compose, &files), 2);
    assert_eq!(w.compose.as_ref().unwrap().draft.attachments, want);

    // Onto the list and onto the reader: a new compose window with exactly those two.
    for target in [DropTarget::List, DropTarget::Reader] {
        let mut w = window();
        w.requests.clear();
        att::drop_files(&mut w, target, &files);
        let drafts: Vec<_> = w.requests.iter().filter_map(|r| if let Request::OpenCompose(d) = r { Some(d.attachments.clone()) } else { None }).collect();
        assert_eq!(drafts, vec![want.clone()], "{target:?}");
    }

    // A folder is refused with an offer to zip it.
    let mut w = window();
    let sub = dir.path().join("Folder");
    std::fs::create_dir_all(&sub).unwrap();
    assert_eq!(att::drop_files(&mut w, DropTarget::List, &[sub]), 0);
    assert!(w.banners().iter().any(|b| b.text.contains("Zip")));
}

// ---- REQ-ATT-08 ---------------------------------------------------------

#[test]
fn att_08_save_all_never_overwrites_and_numbers_collisions() {
    let e = env();
    let mut h = e.handoff(Arc::new(RecordingDesktop::default()));
    let folder = e.root.join("Chosen");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.pdf"), b"original").unwrap();
    let items = vec![(record("x", "m1", "a.pdf", 3), pdf("first")), (record("y", "m1", "notes.txt", 3), b"notes".to_vec())];
    h.save_all(&items, &folder).unwrap();
    h.save_all(&items, &folder).unwrap();
    assert_eq!(std::fs::read(folder.join("a.pdf")).unwrap(), b"original", "the original is unchanged");
    assert_eq!(std::fs::read(folder.join("a (2).pdf")).unwrap(), pdf("first"));
    assert_eq!(std::fs::read(folder.join("a (3).pdf")).unwrap(), pdf("first"));
    assert!(folder.join("notes.txt").exists() && folder.join("notes (2).txt").exists());
    assert_eq!(h.last_folder, folder);
}

// ---- REQ-ATT-09 (logic half; the system app list is manual) -------------

#[test]
fn att_09_open_with_lists_system_apps_and_remembers_choice_per_type() {
    let e = env();
    let desktop = Arc::new(RecordingDesktop::default());
    desktop.apps.lock().unwrap().push(("csv".into(), vec!["TextEdit".into(), "Microsoft Excel".into(), "Numbers".into()]));
    let mut h = e.handoff(desktop.clone());
    let csv = record("c1", "m1", "data.csv", 10);
    let a = risk::assess("data.csv", "text/csv", None);
    assert_eq!(h.apps_for(&csv), vec!["TextEdit", "Microsoft Excel", "Numbers"], "the apps the system reports");
    let opened = h.open_with(&csv, b"a,b\n1,2\n", &a, "Numbers", false).unwrap();
    let Opened::Opened(p) = opened else { panic!("{opened:?}") };
    assert_eq!(desktop.calls().last(), Some(&Call::OpenWith(p, "Numbers".into())), "opens in the chosen app");
    let next = record("c2", "m2", "other.CSV", 10);
    assert_eq!(h.apps_for(&next)[0], "Numbers", "the next .csv lists Numbers first");
    assert_eq!(h.apps_for(&record("p", "m3", "x.pdf", 1)), Vec::<String>::new(), "per type");
}

// ---- REQ-ATT-10 ---------------------------------------------------------

#[test]
fn att_10_every_written_file_carries_quarantine_naming_fini() {
    let e = env();
    let mut h = e.handoff(Arc::new(RecordingDesktop::default()));
    let r = record("q", "m1", "q.pdf", 3);
    let bytes = pdf("quarantine");
    let a = risk::assess("q.pdf", "application/pdf", Some(&bytes));
    let drop = e.root.join("Drop");
    std::fs::create_dir_all(&drop).unwrap();
    let mut produced: Vec<(&str, PathBuf)> = vec![];
    produced.push(("save", h.save(&r, &bytes).unwrap().0));
    produced.push(("save all", h.save_all(&[(r.clone(), bytes.clone())], &drop).unwrap().remove(0)));
    produced.push(("drag out", h.fulfil_promise(&r, &bytes, &drop).unwrap()));
    produced.push(("drag out (file URL)", h.drag_file_url(&r, Some(&bytes)).unwrap().unwrap()));
    let Opened::Opened(p) = h.open(&r, &bytes, &a, false).unwrap() else { panic!() };
    produced.push(("open", p));
    produced.push(("copy", h.copy(&r, &bytes).unwrap()));
    for (op, p) in produced {
        let q = read_quarantine(&p).unwrap_or_else(|| panic!("{op}: no com.apple.quarantine on {}", p.display()));
        assert_eq!(q.split(';').nth(2), Some("Fini"), "{op}: agent field is Fini ({q})");
    }
}

// ---- REQ-ATT-12 ---------------------------------------------------------

#[test]
fn att_12_dangerous_file_needs_confirmation_naming_its_real_type() {
    let mut r = reader(&[("invoice.pdf.app", vec![0xCA, 0xFE, 0x00, 0x01, 0x02])]);
    key(&mut r.w, "tab");
    let level = att::area(&mut r.w, |a, _| a.strip.assessment(a.strip.focused_record().unwrap()).level).unwrap();
    assert_eq!(level, Risk::Dangerous, "red marker");
    key(&mut r.w, "enter");
    let confirm = att::area(&mut r.w, |a, _| a.confirm.clone()).unwrap().expect("a confirmation");
    assert!(confirm.text.contains("is an application"), "{}", confirm.text);
    key(&mut r.w, "enter");
    assert!(r.desktop.calls().is_empty(), "Enter again does not confirm");
    key(&mut r.w, "escape");
    assert!(att::area(&mut r.w, |a, _| a.confirm.is_none()).unwrap());
    assert!(r.desktop.calls().is_empty(), "cancelling leaves nothing launched");
    let handed = att::area(&mut r.w, |a, _| a.services.as_ref().unwrap().handoff.decrypt.handed_out().len()).unwrap();
    assert_eq!(handed, 0, "no decrypted copy either");
    // Open with asks too; confirming proceeds.
    att::area(&mut r.w, |a, w| a.run(w, "fini.attachment.open_with", Some("Terminal")));
    assert!(att::area(&mut r.w, |a, _| a.confirm.is_some()).unwrap());
    att::area(&mut r.w, |a, w| a.run(w, "fini.attachment.confirm", None));
    assert!(matches!(r.desktop.calls().as_slice(), [Call::OpenWith(_, app)] if app == "Terminal"));
}

// ---- REQ-ATT-14 ---------------------------------------------------------

fn zip_of(names: &[&str]) -> Vec<u8> {
    use std::io::Write;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        for n in names {
            z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"payload").unwrap();
        }
        z.finish().unwrap();
    }
    buf.into_inner()
}

#[test]
fn att_14_archive_listed_without_extraction_and_marked_by_inner_file() {
    let dir = tempfile::tempdir().unwrap();
    for (zipname, inner) in [("tools.zip", "setup.command"), ("docs.zip", "report.scr")] {
        let bytes = zip_of(&["readme.txt", &format!("sub/{inner}")]);
        let path = dir.path().join(zipname);
        std::fs::write(&path, &bytes).unwrap();
        let before = files_under(dir.path());
        let a = risk::assess(zipname, "application/zip", Some(&bytes));
        assert_eq!(a.level, Risk::Caution, "{zipname}: amber marker");
        assert!(a.reasons.iter().any(|r| r == &format!("contains {inner}")), "{:?}", a.reasons);
        assert!(a.tooltip().contains(&format!("contains {inner}")));
        assert_eq!(files_under(dir.path()), before, "not unpacked on disk");
    }
    let clean = zip_of(&["readme.txt"]);
    assert_eq!(risk::assess("clean.zip", "application/zip", Some(&clean)).level, Risk::None);
}

// ---- REQ-ATT-15 ---------------------------------------------------------

#[test]
fn att_15_hostile_names_are_sanitised_before_writing() {
    let hostile = [
        "../../etc/passwd",
        "..\\..\\Windows\\system32\\evil.dll",
        "/absolute/path.txt",
        "a\u{0}b\u{7}c.txt",
        "invoice\u{202E}fdp.exe",
        "\u{2066}isolate\u{2069}.pdf",
        "...",
        ".hidden",
        "con.txt",
        &"x".repeat(400),
        &"é".repeat(200),
    ];
    let e = env();
    let mut h = e.handoff(Arc::new(RecordingDesktop::default()));
    let folder = e.root.join("Chosen");
    std::fs::create_dir_all(&folder).unwrap();
    h.last_folder = folder.clone();
    for name in hostile {
        let s = names::sanitise(name);
        assert!(!s.is_empty(), "{name:?}");
        assert!(!s.contains('/') && !s.contains('\\'), "{name:?} → {s:?}");
        assert!(!s.contains(".."), "{name:?} → {s:?}");
        assert!(!s.chars().any(|c| c.is_control()), "{name:?} → {s:?}");
        assert!(!s.chars().any(|c| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}')), "{name:?} → {s:?}");
        assert!(s.len() <= 255, "{name:?}: {} bytes", s.len());
        assert!(!s.starts_with('.'), "{name:?} → {s:?}");
        let (p, _) = h.save(&record("h", "m", name, 1), b"x").unwrap();
        assert_eq!(p.parent().unwrap(), folder, "{name:?} stays inside the chosen folder");
    }
    assert!(!names::sanitise("../../etc/passwd").contains('/'));
    assert!(names::sanitise("../../etc/passwd").ends_with("etc_passwd"));
}

// ---- REQ-ATT-20 ---------------------------------------------------------

const SEVEN: [(&str, &str); 7] = [
    ("Google Drive", "https://drive.google.com/file/d/1AbCdEf/view?usp=sharing"),
    ("Google Docs", "https://docs.google.com/document/d/1XyZ/edit"),
    ("OneDrive", "https://1drv.ms/b/s!AbCdEf"),
    ("SharePoint", "https://contoso.sharepoint.com/:w:/r/sites/team/doc.docx"),
    ("Dropbox", "https://www.dropbox.com/scl/fi/abc123/report.pdf?dl=0"),
    ("Box", "https://app.box.com/s/abcdef123"),
    ("WeTransfer", "https://we.tl/t-AbCdEf"),
];

#[tokio::test]
async fn att_20_file_share_links_become_cloud_chips_and_others_do_not() {
    let links: String = SEVEN.iter().map(|(_, u)| format!("<p><a href=\"{}\">file</a></p>", u.replace('&', "&amp;"))).collect();
    let html = format!("{links}<footer><a href=\"https://www.dropbox.com/\">Dropbox</a> <a href=\"https://drive.google.com/\">Drive</a></footer>");
    let chips = cloud::from_html(&html);
    let got: Vec<(&str, &str)> = chips.iter().map(|c| (c.service.as_str(), c.url.as_str())).collect();
    assert_eq!(got, SEVEN.to_vec(), "seven cloud chips");
    let footer_only = "<footer><a href=\"https://www.dropbox.com/\">Dropbox</a> <a href=\"https://drive.google.com/\">Drive</a></footer>";
    assert!(cloud::from_html(footer_only).is_empty(), "no chip for the services' home pages");

    // Through sync: the library holds them as cloud links; the strip shows them; each opens its URL.
    let e = env();
    let cache = e.cache(cache::DEFAULT_CAP);
    let (mock, src) = gmail("a").await;
    serve_message(&mock, &message("m1", NOW - 90 * DAY, &html, vec![]));
    cache::on_sync(&src, &cache, &AccountId::new("a"), "m1", NOW).await.unwrap();
    let lib: Vec<_> = e.store.attachments().unwrap().into_iter().filter(|r| r.disposition == Disposition::CloudLink).collect();
    assert_eq!(lib.len(), 7, "seven in the library");
    let desktop = Arc::new(RecordingDesktop::default());
    let mut a = AttachmentsArea { services: Some(Services { cache, handoff: e.handoff(desktop.clone()) }), ..Default::default() };
    a.show(lib, html.clone());
    assert_eq!(a.strip.chips().len(), 0, "cloud links are not file chips");
    for c in a.strip.cloud() {
        a.open_cloud(&c.url);
    }
    let opened: Vec<String> = desktop.calls().into_iter().filter_map(|c| if let Call::OpenUrl(u) = c { Some(u) } else { None }).collect();
    assert_eq!(opened, SEVEN.iter().map(|(_, u)| u.to_string()).collect::<Vec<_>>(), "each opens its URL in the browser");
    // Graph referenceAttachment items are cloud chips too.
    let r = cloud::from_reference_attachment("Plan.docx", "https://contoso-my.sharepoint.com/personal/pat/Documents/Plan.docx");
    assert_eq!(r.name.as_deref(), Some("Plan.docx"));
}

// ---- REQ-ATT-21 (google half) -------------------------------------------

#[tokio::test]
async fn att_21_gmail_download_restarts_after_drop_and_cancel_leaves_nothing() {
    let e = env();
    let cache = e.cache(cache::DEFAULT_CAP);
    let (mock, src) = gmail("a").await;
    let bytes: Vec<u8> = (0..30 * MB).map(|i| (i * 31 % 251) as u8).collect();
    let full = json!({"size": bytes.len(), "data": b64(&bytes)}).to_string();
    // The connection drops partway: the first answer is cut off mid-body.
    mock.script(Some("GET"), "attachments/ATT-big", 200, &full[..full.len() / 3], None, 1);
    mock.script(Some("GET"), "attachments/ATT-big", 200, &full, None, 1);
    let events = Mutex::new(vec![]);
    let never = AtomicBool::new(false);
    let got = download::download(&src, "m1", "ATT-big", bytes.len() as u64, &|e| events.lock().unwrap().push(e), &never, Duration::from_millis(5)).await.unwrap();
    let ev = events.into_inner().unwrap();
    assert!(ev.contains(&Event::Restarted(1)), "{:?}", &ev[..ev.len().min(5)]);
    assert_eq!(Event::Restarted(1).chip_text(), "Restarted");
    assert!(ev.iter().any(|e| matches!(e, Event::Progress { .. })), "over 5 MB shows progress");
    assert!(download::shows_progress(bytes.len() as u64) && !download::shows_progress(5 * MB as u64));
    assert_eq!(sha(&got), sha(&bytes), "completes with matching SHA-256");
    assert_eq!(attachment_requests(&mock).len(), 2, "restarted from zero automatically");
    let mut r = record("big", "m1", "big.bin", bytes.len() as u64);
    cache.put(&mut r, &got, NOW).unwrap();
    assert!(cache.contains(&r));

    // Cancel mid-download.
    let e2 = env();
    let cache2 = e2.cache(cache::DEFAULT_CAP);
    mock.script(Some("GET"), "attachments/ATT-big", 200, &full, None, 1);
    let cancel = AtomicBool::new(false);
    let res = download::download(
        &src,
        "m1",
        "ATT-big",
        bytes.len() as u64,
        &|e| {
            if let Event::Progress { received, .. } = e {
                if received > 2 * MB as u64 {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
        },
        &cancel,
        Duration::from_millis(5),
    )
    .await;
    assert_eq!(res, Err(FetchError::Cancelled));
    assert!(files_under(&e2.paths.blobs()).is_empty(), "no partial file in the cache");
    assert!(files_under(&e2.paths.decrypt_parent()).is_empty(), "nor anywhere else");
    let _ = cache2;
    assert!(!src.ranged(), "Gmail has no ranged download");
}

// ---- REQ-ATT-24 ---------------------------------------------------------

#[test]
fn att_24_winmail_dat_files_become_chips_and_original_stays() {
    let files = vec![
        tnef::TnefFile { name: "Quarterly Results.xlsx".into(), bytes: b"PK\x03\x04 spreadsheet".to_vec() },
        tnef::TnefFile { name: "photo.jpg".into(), bytes: vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3] },
    ];
    let dat = tnef::encode(&files);
    let mut original = record("w", "m1", "winmail.dat", dat.len() as u64);
    original.declared_type = "application/ms-tnef".into();
    assert!(tnef::is_tnef(&original.filename, &original.declared_type));
    let chips = tnef::extract(&original, &dat).unwrap();
    assert_eq!(chips.iter().map(|(r, _)| r.filename.as_str()).collect::<Vec<_>>(), vec!["Quarterly Results.xlsx", "photo.jpg"]);
    assert!(chips.iter().all(|(r, _)| r.disposition == Disposition::Extracted), "marked from winmail.dat");
    assert_eq!(tnef::FROM_WINMAIL, "from winmail.dat");
    let e = env();
    let mut h = e.handoff(Arc::new(RecordingDesktop::default()));
    for ((r, b), f) in chips.iter().zip(&files) {
        let (p, _) = h.save(r, b).unwrap();
        assert_eq!(std::fs::read(p).unwrap(), f.bytes, "saves with correct bytes");
    }
    let (p, _) = h.save(&original, &dat).unwrap();
    assert_eq!(std::fs::read(p).unwrap(), dat, "Show original saves the .dat");
}

// ---- REQ-ATT-25 ---------------------------------------------------------

#[test]
fn att_25_tnef_rejects_malformed_input_without_crashing() {
    let dat = tnef::encode(&[tnef::TnefFile { name: "a.txt".into(), bytes: b"hello world".to_vec() }]);
    let truncated = &dat[..dat.len() - 7];
    let err = tnef::decode(truncated).unwrap_err();
    assert_eq!(err.chip(), "could not decode");
    let original = record("w", "m1", "winmail.dat", truncated.len() as u64);
    assert!(tnef::extract(&original, truncated).is_err());
    let e = env();
    let mut h = e.handoff(Arc::new(RecordingDesktop::default()));
    let (p, _) = h.save(&original, truncated).unwrap();
    assert_eq!(std::fs::read(p).unwrap(), truncated, "the original is still saveable");
    // Every truncation, and deterministic random mutations: an error or files, never a panic.
    for n in 0..dat.len() {
        let _ = tnef::decode(&dat[..n]);
    }
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..20_000 {
        let mut m = dat.clone();
        for _ in 0..(next() % 6 + 1) {
            let i = (next() as usize) % m.len();
            m[i] = next() as u8;
        }
        if next() % 4 == 0 {
            let cut = (next() as usize) % m.len();
            m.truncate(cut);
        }
        let _ = tnef::decode(&m);
    }
    // A length field claiming more than the input is a clean error.
    let mut huge = dat.clone();
    huge[6 + 5..6 + 9].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(tnef::decode(&huge).is_err());
}

// ---- REQ-ATT-27 ---------------------------------------------------------

#[test]
fn att_27_strip_focus_next_open_leave_by_key_and_palette() {
    for by_palette in [false, true] {
        let mut r = reader(&[("one.pdf", pdf("1")), ("two.pdf", pdf("2")), ("three.pdf", pdf("3"))]);
        let run = |w: &mut WindowModel, k: &str, id: &str| if by_palette { palette(w, id) } else { key(w, k) };
        run(&mut r.w, "tab", "fini.attachment.focus_strip");
        assert_eq!(focused(&mut r.w), Some(0), "first chip ({by_palette})");
        assert_eq!(r.w.context(), "AttachmentStrip");
        run(&mut r.w, "right", "fini.attachment.next");
        run(&mut r.w, "right", "fini.attachment.next");
        assert_eq!(focused(&mut r.w), Some(2), "third chip");
        run(&mut r.w, "enter", "fini.attachment.open");
        match r.desktop.calls().as_slice() {
            [Call::Open(p)] => assert_eq!(std::fs::read(p).unwrap(), pdf("3"), "opens the third in its default app"),
            c => panic!("{c:?}"),
        }
        assert!(r.w.compose.is_none(), "Enter on a chip opens the file, not a reply (REQ-KEY-34)");
        run(&mut r.w, "left", "fini.attachment.previous");
        assert_eq!(focused(&mut r.w), Some(1));
        run(&mut r.w, "escape", "fini.attachment.leave");
        assert_eq!(focused(&mut r.w), None, "no chip focused");
        assert_eq!(r.w.focus, Pane::Reader);
        assert_eq!(r.w.context(), "Reader", "back in the body");
    }
}

/// The files are those of the message the conversation is shown from: not of a
/// deleted one, but in the Trash of the one that is there (D249).
#[test]
fn att_27_the_strip_has_the_files_of_the_message_that_counts() {
    let mut r = reader(&[("deleted.pdf", pdf("1"))]);
    let cache = r.env.cache(cache::DEFAULT_CAP);
    cache.put(&mut record("r9", "t1-r1", "kept.pdf", 9), &pdf("2"), NOW).unwrap();
    let mut mb = Builder::default().account("a", "A", "pat@a.example").thread("a", "t1", "billing@vendor.example", "Invoice", MailClass::Important, &[]).at("t1", 2_000).earlier("t1", 1, "Old", "old@vendor.example", "text", 1_000).build();
    mb.messages.get_mut(&"t1-m1".into()).unwrap().labels.insert(fini_core::label::Label::Trash);
    mb.touch();
    r.w.shared.borrow_mut().mailbox = mb;
    for (view, file) in [(View::Inbox, "kept.pdf"), (View::Folder { account: "a".into(), folder: "Trash".into() }, "deleted.pdf")] {
        r.w.go(view);
        r.w.focus = Pane::Reader;
        key(&mut r.w, "tab");
        let files = att::area(&mut r.w, |a, _| a.strip.records.iter().map(|r| r.filename.clone()).collect::<Vec<_>>()).unwrap();
        assert_eq!(files, [file]);
    }
}

/// Beside a newer draft the files are the mail's, and the draft's in Drafts (D244).
/// In the Screener's lists they are the newest mail's, also the person's own.
#[test]
fn att_27_the_strip_has_the_files_of_the_mail_beside_a_newer_draft() {
    use fini_core::label::Label;
    let (draft, sent) = (Label::Draft, Label::Sent);
    let cases = [(&draft, View::Inbox, "mail.pdf"), (&draft, View::AllMail, "mail.pdf"), (&draft, View::Drafts, "mine.pdf"), (&draft, View::Screener, "mail.pdf"), (&draft, View::ScreenedOut, "mail.pdf"), (&sent, View::AllMail, "mine.pdf"), (&sent, View::Screener, "mine.pdf"), (&sent, View::ScreenedOut, "mine.pdf")];
    for (label, view, file) in cases {
        let mut r = reader(&[("mine.pdf", pdf("1"))]);
        let cache = r.env.cache(cache::DEFAULT_CAP);
        cache.put(&mut record("r9", "t1-r1", "mail.pdf", 9), &pdf("2"), NOW).unwrap();
        let also: &[Label] = match view {
            View::Screener => &[Label::Screener],
            View::ScreenedOut => &[Label::ScreenedOut],
            _ => &[],
        };
        let mut mb = Builder::default().account("a", "A", "pat@a.example").thread("a", "t1", "pat@a.example", "Invoice", MailClass::Important, also).at("t1", 2_000).earlier("t1", 1, "Vendor", "billing@vendor.example", "text", 1_000).build();
        mb.messages.get_mut(&"t1-m1".into()).unwrap().labels = [label.clone()].into();
        mb.touch();
        r.w.shared.borrow_mut().mailbox = mb;
        r.w.go(view.clone());
        assert_eq!(r.w.rows().len(), 1, "set-up: {label:?}, {view:?}");
        r.w.focus = Pane::Reader;
        key(&mut r.w, "tab");
        let have = att::area(&mut r.w, |a, _| a.strip.records.iter().map(|r| r.filename.clone()).collect::<Vec<_>>()).unwrap();
        assert_eq!(have, [file], "{label:?}, {view:?}");
    }
}

// ---- REQ-ATT-28 ---------------------------------------------------------

#[test]
fn att_28_save_uses_last_folder_without_panel_and_save_as_asks() {
    let mut r = reader(&[("a.pdf", pdf("a"))]);
    let folder = r.env.root.join("Last");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.pdf"), b"existing").unwrap();
    att::area(&mut r.w, |a, _| a.services.as_mut().unwrap().handoff.last_folder = folder.clone());
    key(&mut r.w, "tab");
    key(&mut r.w, "cmd-s");
    let written = folder.join("a (2).pdf");
    assert_eq!(std::fs::read(&written).unwrap(), pdf("a"));
    assert_eq!(std::fs::read(folder.join("a.pdf")).unwrap(), b"existing");
    assert_eq!(r.w.toast.as_deref(), Some(format!("Saved to {}", written.display()).as_str()), "a toast naming the path");
    assert!(att::area(&mut r.w, |a, _| a.save_panel.is_none()).unwrap(), "no panel");
    att::area(&mut r.w, |a, w| a.run(w, "fini.attachment.save_as", None));
    let panel = att::area(&mut r.w, |a, _| a.save_panel.clone()).unwrap();
    assert_eq!(panel, Some(("r0".to_string(), folder.clone())), "Save attachment as… shows a save panel");
}

// ---- REQ-ATT-29 ---------------------------------------------------------

#[test]
fn att_29_copy_puts_decrypted_file_url_on_pasteboard() {
    let bytes = pdf("copy me");
    let mut r = reader(&[("doc.pdf", bytes.clone())]);
    key(&mut r.w, "tab");
    key(&mut r.w, "cmd-c");
    let calls = r.desktop.calls();
    let [Call::Copy(p)] = calls.as_slice() else { panic!("{calls:?}") };
    assert_eq!(sha(&std::fs::read(&p).unwrap()), sha(&bytes), "matches the provider's bytes");
    let decrypt = att::area(&mut r.w, |a, _| a.services.as_ref().unwrap().handoff.decrypt.path().to_path_buf()).unwrap();
    assert!(p.starts_with(&decrypt), "in the per-session decrypt directory");
    assert!(!p.starts_with(r.env.paths.blobs()), "not under the cache directory");
}

// ---- REQ-ATT-30 ---------------------------------------------------------

#[test]
fn att_30_reveal_enabled_only_while_saved_copy_exists() {
    let mut r = reader(&[("a.pdf", pdf("a"))]);
    key(&mut r.w, "tab");
    assert!(!att::area(&mut r.w, |a, _| a.can_reveal()).unwrap(), "disabled on a never-saved chip");
    key(&mut r.w, "cmd-alt-r");
    assert!(r.desktop.calls().is_empty());
    key(&mut r.w, "cmd-s");
    assert!(att::area(&mut r.w, |a, _| a.can_reveal()).unwrap());
    key(&mut r.w, "cmd-alt-r");
    let saved = att::area(&mut r.w, |a, _| a.services.as_ref().unwrap().handoff.saved.get("r0").cloned()).unwrap().unwrap();
    assert_eq!(r.desktop.calls(), vec![Call::Reveal(saved.clone())], "selects the saved file in Finder");
    std::fs::remove_file(&saved).unwrap();
    assert!(!att::area(&mut r.w, |a, _| a.can_reveal()).unwrap(), "disabled again after deletion");
}

// ---- REQ-ATT-33 ---------------------------------------------------------

#[test]
fn att_33_no_plaintext_in_cache_and_handoffs_use_0700_dir() {
    use std::os::unix::fs::PermissionsExt;
    const MARK: &str = "FINI-UNIQUE-2b9c41";
    let e = env();
    let desktop = Arc::new(RecordingDesktop::default());
    let mut h = e.handoff(desktop);
    let cache = e.cache(cache::DEFAULT_CAP);
    let bytes = pdf(MARK);
    let mut r = record("u", "m1", "unique.pdf", bytes.len() as u64);
    cache.put(&mut r, &bytes, NOW).unwrap();
    let plain = cache.get(&mut r, NOW).unwrap().unwrap().to_vec();
    let a = risk::assess("unique.pdf", "application/pdf", Some(&plain));
    let mut copies = vec![];
    let ql = h.quick_look(&[(r.clone(), plain.clone())], 0).unwrap().unwrap().paths.clone();
    copies.extend(ql);
    let Opened::Opened(p) = h.open(&r, &plain, &a, false).unwrap() else { panic!() };
    copies.push(p);
    let Opened::Opened(p) = h.open_with(&r, &plain, &a, "Preview", false).unwrap() else { panic!() };
    copies.push(p);
    copies.push(h.drag_file_url(&r, Some(&plain)).unwrap().unwrap());
    copies.push(h.copy(&r, &plain).unwrap());
    let mut ics = record("cal", "m1", "invite.ics", 10);
    ics.declared_type = "text/calendar".into();
    copies.push(h.add_to_calendar(&ics, format!("BEGIN:VCALENDAR\nX-NOTE:{MARK}\nEND:VCALENDAR\n").as_bytes()).unwrap());
    assert_eq!(copies.len(), 6);
    for f in files_under(&e.paths.blobs()) {
        let b = std::fs::read(&f).unwrap();
        assert!(!b.windows(MARK.len()).any(|w| w == MARK.as_bytes()), "plaintext in {}", f.display());
    }
    assert!(!files_under(&e.paths.blobs()).is_empty(), "the cache does hold the (encrypted) file");
    for c in &copies {
        let mode = std::fs::metadata(c.parent().unwrap()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{}", c.display());
        assert!(std::fs::read(c).unwrap().windows(MARK.len()).any(|w| w == MARK.as_bytes()), "a decrypted copy");
    }
}

// ---- REQ-ATT-34 ---------------------------------------------------------

#[test]
fn att_34_every_listed_dangerous_extension_is_dangerous() {
    let t = risk::types();
    let all: Vec<&String> = t.macos.iter().chain(&t.windows).collect();
    for must in ["scr", "lnk", "hta", "workflow", "inetloc", "img"] {
        assert!(all.iter().any(|e| *e == must), "{must} is listed");
    }
    for ext in all {
        let name = format!("attachment.{ext}");
        let r = record("d", "m", &name, 10);
        assert_eq!(r.risk, Risk::Dangerous, "{name}");
        assert_eq!(risk::assess(&name.to_uppercase(), "application/octet-stream", None).level, Risk::Dangerous, "{name} upper-case");
    }
    assert_eq!(risk::assess("link.webloc", "", Some(b"<plist><dict><key>URL</key><string>file:///Applications/Calculator.app</string></dict></plist>")).level, Risk::Dangerous);
    assert_eq!(risk::assess("link.webloc", "", Some(b"<plist><dict><key>URL</key><string>https://example.com</string></dict></plist>")).level, Risk::None);
}

// ---- REQ-ATT-36 ---------------------------------------------------------

#[test]
fn att_36_html_and_svg_preview_without_network_or_quick_look() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let html = format!("<html><head><link rel=stylesheet href=\"{base}/s.css\"></head><body><p>Hello</p><img src=\"{base}/pixel.png\"></body></html>");
    let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"10\" height=\"10\"><style>@import url({base}/s.css);</style><image href=\"{base}/pixel.png\" width=\"10\" height=\"10\"/><rect width=\"5\" height=\"5\" fill=\"red\"/></svg>");
    let mut h_rec = record("h", "m1", "page.html", html.len() as u64);
    h_rec.declared_type = "text/html".into();
    let mut s_rec = record("s", "m1", "drawing.svg", svg.len() as u64);
    s_rec.declared_type = "image/svg+xml".into();
    for (r, b) in [(&h_rec, html.as_bytes()), (&s_rec, svg.as_bytes())] {
        assert_eq!(preview::route(r), preview::Route::FiniSheet, "{}", r.filename);
        let mut d = drawing::Drawing::open(crate::drawing::program(), preview::kind(r), b, 600, 1.0, |_| {}).expect("drawn");
        let p = d.paint(0, d.rows).expect("painted");
        assert!(p.rgba.chunks(4).any(|c| c != &p.rgba[p.rgba.len() - 4..]), "{}: not an empty page", r.filename);
        assert!(d.blocked, "{}: says that content was blocked", r.filename);
    }
    match listener.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("an outbound connection was made: {other:?}"),
    }
    // Quick Look never sees them.
    let e = env();
    let desktop = Arc::new(RecordingDesktop::default());
    let mut h = e.handoff(desktop.clone());
    let none = h.quick_look(&[(h_rec.clone(), html.into_bytes()), (s_rec.clone(), svg.into_bytes())], 0).unwrap().is_none();
    assert!(none);
    assert!(desktop.calls().is_empty(), "no Quick Look process loads either file");
    assert!(h.decrypt.handed_out().is_empty());
    let a = risk::assess("page.html", "text/html", None);
    assert_eq!(h.open(&h_rec, b"<p>x</p>", &a, false).unwrap(), Opened::Preview, "Open previews in Fini");
}

/// The sheet's Save asks nothing: macOS does, when the saved file is opened.
#[cfg(target_os = "macos")]
#[test]
fn att_36_a_saved_html_or_svg_file_keeps_its_quarantine_mark() {
    let e = env();
    let mut h = e.handoff(Arc::new(RecordingDesktop::default()));
    for name in ["page.html", "drawing.svg"] {
        let (p, _) = h.save(&record("x", "m1", name, 3), b"<p>").unwrap();
        assert!(read_quarantine(&p).is_some_and(|q| q.contains("Fini")), "{name}");
    }
}

// ---- REQ-ATT-38 ---------------------------------------------------------

#[test]
fn att_38_dmarc_fail_and_screener_raise_risk_one_level_with_reason() {
    let mut a = AttachmentsArea::default();
    let plain = record("p", "m1", "statement.pdf", 10);
    a.show(vec![plain.clone()], String::new());
    a.strip.dmarc_failed = true;
    let s = a.strip.assessment(&plain);
    assert_eq!(s.level, Risk::Caution);
    assert!(s.reasons.contains(&"raised: sender failed DMARC".to_string()), "{:?}", s.reasons);
    assert!(s.tooltip().contains("raised: sender failed DMARC"));

    let docm = record("d", "m2", "minutes.docm", 10);
    assert_eq!(docm.risk, Risk::Caution);
    a.show(vec![docm.clone()], String::new());
    a.strip.dmarc_failed = false;
    a.strip.in_screener = true;
    let s = a.strip.assessment(&docm);
    assert_eq!(s.level, Risk::Dangerous);
    assert!(s.reasons.contains(&"raised: first-time sender in Screener".to_string()), "{:?}", s.reasons);
    // Accepting the sender takes the message out of the Screener.
    a.strip.in_screener = false;
    assert_eq!(a.strip.assessment(&docm).level, Risk::Caution);
}

// ---- REQ-ATT-40 (D181): what earns the list's paperclip ---------------------------------------

fn mixed(parts: &str) -> Vec<u8> {
    format!("From: a@example.com\r\nTo: b@example.com\r\nSubject: s\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>hi</p><img src=\"cid:sig@x\">\r\n{parts}--m--\r\n").into_bytes()
}

fn part_raw(name: &str, ctype: &str, disposition: &str, cid: Option<&str>, body: &str) -> String {
    let cid = cid.map(|c| format!("Content-ID: <{c}>\r\n")).unwrap_or_default();
    let fname = if name.is_empty() { String::new() } else { format!("; filename=\"{name}\"") };
    format!("--m\r\nContent-Type: {ctype}\r\n{cid}Content-Disposition: {disposition}{fname}\r\nContent-Transfer-Encoding: base64\r\n\r\n{body}\r\n")
}

#[test]
fn att_40_paperclip_counts_real_files_only() {
    use base64::Engine as _;
    let b = |x: &[u8]| base64::engine::general_purpose::STANDARD.encode(x);
    let pdf = part_raw("report.pdf", "application/pdf", "attachment", None, &b(b"%PDF-1.4"));
    let ics_named = part_raw("invite.ics", "text/calendar", "attachment", None, &b(b"BEGIN:VCALENDAR"));
    let ics_unnamed = part_raw("", "text/calendar; method=REQUEST", "inline", None, &b(b"BEGIN:VCALENDAR"));
    let sig = part_raw("sig.png", "image/png", "inline", Some("sig@x"), &b(PNG_1X1));
    let logo = part_raw("logo.png", "image/png", "inline", Some("unref@x"), &b(PNG_1X1));
    let photo = part_raw("photo.png", "image/png", "attachment", None, &b(PNG_1X1));
    let s = |p: &str| meta::summary(&mixed(p));
    assert_eq!(s(&pdf), meta::Summary { files: 1, invite: false });
    assert_eq!(s(&ics_named), meta::Summary { files: 0, invite: true }, "a named .ics is an invite, not a file");
    assert_eq!(s(&ics_unnamed), meta::Summary { files: 0, invite: true });
    assert_eq!(s(&format!("{sig}{logo}")), meta::Summary::default(), "cid and inline images (signatures, logos) never count");
    assert_eq!(s(&photo).files, 1, "an image sent as a file counts");
    assert_eq!(s(&format!("{pdf}{ics_unnamed}{sig}")), meta::Summary { files: 1, invite: true });
    // Cloud links are links in the body, not parts.
    let cloud = mixed("").into_iter().collect::<Vec<u8>>();
    let cloud = String::from_utf8(cloud).unwrap().replace("<p>hi</p>", "<a href=\"https://drive.google.com/file/d/abc/view\">plan.pdf</a>");
    assert_eq!(meta::summary(cloud.as_bytes()), meta::Summary::default());
    // winmail.dat counts the files inside it, by the same rule.
    let dat = tnef::encode(&[tnef::TnefFile { name: "a.docx".into(), bytes: b"PK".to_vec() }, tnef::TnefFile { name: "b.ics".into(), bytes: b"BEGIN:VCALENDAR".to_vec() }]);
    let tnef_part = part_raw("winmail.dat", "application/ms-tnef", "attachment", None, &b(&dat));
    assert_eq!(s(&tnef_part), meta::Summary { files: 1, invite: true });
    let empty = part_raw("winmail.dat", "application/ms-tnef", "attachment", None, &b(&tnef::encode(&[])));
    assert_eq!(s(&empty).files, 0, "a winmail.dat with no files inside earns no paperclip");
}

const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
];

#[test]
fn att_40_sync_summaries_reach_the_list_through_the_mirror() {
    use fini_app::integration::mirror::mirror_parts;
    let mut mb = fini_app::state::mailbox::Mailbox::default();
    let mut parts = std::collections::BTreeMap::new();
    parts.insert(MessageId::new("m-pdf"), meta::Summary { files: 2, invite: false });
    parts.insert(MessageId::new("m-invite"), meta::Summary { files: 0, invite: true });
    mirror_parts(&parts, &mut mb);
    assert_eq!(mb.attachments.get(&MessageId::new("m-pdf")), Some(&2));
    assert!(!mb.attachments.contains_key(&MessageId::new("m-invite")), "an invite is not counted");
    assert!(mb.invites.contains(&MessageId::new("m-invite")));
}

// ---- records from the source (REQ-ATT-01, REQ-PRV-40) --------------------

/// A made-up message: a logo the body draws, a PDF and a file whose name needs decoding.
fn source() -> Vec<u8> {
    let b = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    format!(
        "From: =?utf-8?Q?B=C3=A9a?= <bea@vendor.example>\r\nSubject: =?utf-8?Q?R=C3=A9sum=C3=A9?=\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\nContent-Type: text/html\r\n\r\n<p><img src=\"cid:logo1\"> <a href=\"https://www.dropbox.com/s/abc/plan.pdf\">plan</a></p>\r\n--m\r\nContent-Type: image/png; name=logo.png\r\nContent-Disposition: inline; filename=logo.png\r\nContent-ID: <logo1>\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--m\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"Q3 report.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--m\r\nContent-Type: text/csv\r\nContent-Disposition: attachment; filename*=utf-8\'\'d%C3%A9tail.csv\r\n\r\na,b\r\n--m--\r\n",
        b(b"\x89PNG\r\n\x1a\nlogo"),
        b(&pdf("q3"))
    )
    .into_bytes()
}

fn stored_message(e: &Env, id: &str) {
    let mut m = fini_core::Message::fixture(id, "t1", "a");
    m.date_ms = NOW - DAY;
    e.store.upsert_synced_message(&m).unwrap();
}

/// A message whose files cannot be listed has no records, and the next one has its own.
#[test]
fn att_01_a_message_whose_files_cannot_be_listed_has_no_records() {
    let e = env();
    let cache = e.cache(cache::DEFAULT_CAP);
    let a = AccountId::new("a");
    ["m1", "m2"].iter().for_each(|id| stored_message(&e, id));
    let odd = [&source()[..], b"fini-test-fault:parts;"].concat();
    cache::from_source(&cache, &a, "m1", &odd).unwrap();
    cache::from_source(&cache, &a, "m2", &source()).unwrap();
    let count = |id: &str| e.store.attachments_for_message(&a, &MessageId::new(id)).unwrap().len();
    assert_eq!((count("m1"), count("m2")), (0, 4));
}

/// Every attachment is recorded from the source, with what the record says of it: nothing is asked of Gmail and no second copy is kept.
#[test]
fn att_01_records_come_from_the_source() {
    let e = env();
    let cache = e.cache(cache::DEFAULT_CAP);
    let (a, id) = (AccountId::new("a"), MessageId::new("m1"));
    stored_message(&e, "m1");
    cache::from_source(&cache, &a, "m1", &source()).unwrap();
    let mut got = e.store.attachments_for_message(&a, &id).unwrap();
    got.sort_by(|x, y| x.id.cmp(&y.id));
    let short: Vec<_> = got.iter().map(|r| (r.filename.as_str(), r.declared_type.as_str(), r.disposition)).collect();
    assert_eq!(short.len(), 4, "{short:?}");
    assert_eq!(got[0].disposition, Disposition::CloudLink);
    assert_eq!(short[1], ("logo.png", "image/png", Disposition::Inline));
    assert_eq!(got[1].content_id.as_deref(), Some("logo1"));
    assert_eq!(short[2], ("Q3 report.pdf", "application/pdf", Disposition::Attachment));
    assert_eq!((got[2].size, got[2].date_ms), (pdf("q3").len() as u64, NOW - DAY));
    assert_eq!((got[2].sender.as_str(), got[2].subject.as_str()), ("B\u{e9}a <bea@vendor.example>", "R\u{e9}sum\u{e9}"));
    assert_eq!(short[3].0, "d\u{e9}tail.csv");
    assert!(files_under(&e.paths.blobs()).is_empty(), "no second copy");
    // Again, as after a quit in between: the same records.
    cache::from_source(&cache, &a, "m1", &source()).unwrap();
    assert_eq!(e.store.attachments_for_message(&a, &id).unwrap().len(), 4);
}

/// Records Fini made from Gmail's list before the update stay as they are, with the
/// files cached for them.
#[test]
fn att_01_records_from_gmails_list_stay() {
    let e = env();
    let cache = e.cache(cache::DEFAULT_CAP);
    let (a, id) = (AccountId::new("a"), MessageId::new("m1"));
    stored_message(&e, "m1");
    let mut old = record("a:m1:1", "m1", "Q3 report.pdf", 10);
    cache.put(&mut old, &pdf("q3"), NOW).unwrap();
    cache::from_source(&cache, &a, "m1", &source()).unwrap();
    let mut got = e.store.attachments_for_message(&a, &id).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].part_id, old.part_id);
    assert_eq!(cache.get(&mut got[0], NOW).unwrap().unwrap().to_vec(), pdf("q3"));
}

/// A file shown from its stored record, with only the source stored, opens from that and
/// asks for no download.
#[test]
fn att_01_a_file_opens_from_the_stored_source() {
    let mut r = reader(&[]);
    stored_message(&r.env, "t1-m1");
    let desktop = Arc::new(RecordingDesktop::default());
    let storage = fini_app::storage::Storage::new(r.env.store.clone(), desktop, r.env.root.join("Downloads"));
    storage.raw.put("t1-m1", &source()).unwrap();
    storage.install(None);
    // A launch empties the decrypt folder, so the hand-off's own folder comes after it.
    let handoff = r.env.handoff(r.desktop.clone());
    att::area(&mut r.w, |a, _| a.services.as_mut().unwrap().handoff = handoff);
    cache::from_source(&r.env.cache(cache::DEFAULT_CAP), &AccountId::new("a"), "t1-m1", &source()).unwrap();
    let records = r.env.store.attachments_for_message(&AccountId::new("a"), &MessageId::new("t1-m1")).unwrap();
    att::area(&mut r.w, |a, _| a.show(records, "<img src=\"cid:logo1\">".into()));
    r.w.requests.clear();
    key(&mut r.w, "tab");
    assert_eq!(att::area(&mut r.w, |a, _| a.strip.focused_record().map(|r| r.filename.clone())).unwrap().as_deref(), Some("Q3 report.pdf"));
    key(&mut r.w, "enter");
    fini_app::storage::uninstall();
    let calls = r.desktop.calls();
    let [Call::Open(path)] = calls.as_slice() else { panic!("{calls:?}") };
    assert_eq!(std::fs::read(path).unwrap(), pdf("q3"));
    assert!(r.w.requests.is_empty(), "nothing asked for");
}

/// Everything the app caches of a message is sealed (REQ-SEC-06): the source
/// sync hands over and a file that was opened, written where the app writes
/// them, under keys from the root key in the Keychain.
#[test]
fn sec_06_what_the_app_caches_of_a_message_is_sealed() {
    use fini_core::secret::{SecretKey, SecretStore, SecretValue};
    use fini_render::rawcache::RawSourceCache;
    use fini_sync::RawCache;
    const SUBJECT: &str = "Quarterly zanzibarite figures";
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let root = |byte: u8| {
        let s = MemorySecretStore::new();
        s.put(&SecretKey::cache_root(), &SecretValue::new(vec![byte; 32])).unwrap();
        s
    };
    let store = Arc::new(Store::open(paths.clone(), &root(7)).unwrap());
    let storage = fini_app::storage::Storage::new(store.clone(), Arc::new(RecordingDesktop::default()), dir.path().join("Downloads"));
    let hub = fini_app::integration::engine::Integration::new(fini_triage::Triage::with_defaults()).hub.clone();
    storage.install(Some(&hub));
    fini_app::storage::uninstall();

    let (account, id) = (AccountId::new("a"), "t1-m1");
    let mut m = fini_core::Message::fixture(id, "t1", "a");
    m.subject = SUBJECT.into();
    store.upsert_synced_message(&m).unwrap();
    let file = pdf(SUBJECT);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&file);
    let raw = format!(
        "Message-ID: <unique-msgid@mail.example>\r\nFrom: bea@vendor.example\r\nSubject: {SUBJECT}\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\nContent-Type: text/plain\r\n\r\nPlease see the file.\r\n--m\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"figures.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{encoded}\r\n--m--\r\n"
    )
    .into_bytes();
    // As sync does it, then as opening the file does.
    hub.raw.put(&account, id, &raw);
    cache::from_source(&storage.cache, &account, id, &raw).unwrap();
    let mut records = store.attachments_for_message(&account, &MessageId::new(id)).unwrap();
    assert_eq!(records.len(), 1);
    storage.cache.put(&mut records[0], &file, NOW).unwrap();

    let files = files_under(&paths.cache_dir);
    assert_eq!(files.len(), 2, "the source and the file: {files:?}");
    let needles = ["unique-msgid", SUBJECT, "zanzibarite", "bea@vendor", "figures.pdf", "Please see", "%PDF", &encoded[..24]];
    for f in &files {
        let bytes = std::fs::read(f).unwrap();
        for n in needles {
            assert!(!bytes.windows(n.len()).any(|w| w == n.as_bytes()), "{n:?} is in {f:?}");
            assert!(!f.strip_prefix(&paths.cache_dir).unwrap().to_string_lossy().contains(n), "{n:?} names {f:?}");
        }
    }

    // Both open again, the source with a key that comes from the root key and no
    // other. fini-store's `sec_06_…` test says the same of the file.
    assert_eq!(hub.raw.get(&account, id).as_deref(), Some(&raw[..]));
    assert_eq!(storage.cache.get(&mut records[0], NOW).unwrap().unwrap().to_vec(), file);
    let source = |byte: u8| {
        let keys = fini_store::StoreKeys::load_or_create(&root(byte), &paths.db()).unwrap();
        RawSourceCache::new(paths.cache_dir.join("raw"), &keys.raw_source_key()).get(id)
    };
    assert_eq!(source(7).unwrap().unwrap(), raw);
    assert!(source(8).is_err());

    // A changed file is refused.
    let sealed = files.iter().find(|f| f.starts_with(paths.cache_dir.join("raw"))).unwrap();
    let mut bytes = std::fs::read(sealed).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(sealed, bytes).unwrap();
    assert!(storage.raw.get(id).is_err());
}
