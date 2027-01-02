//! Live search end to end (SRC, 07): a query typed into a rendered window
//! goes through `SearchArea::run_query` and `search::live` to every
//! account's `Arc<dyn Provider>` on the integration hub, out to the local
//! Gmail mock (fini_sync::test_support), and back as rows on screen. No
//! test here calls `search::deliver`.

use async_trait::async_trait;
use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};
use fini_app::app;
use fini_app::integration::search::HubBackend;
use fini_app::integration::{self, Integration};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::search::engine::LocalData;
use fini_app::search::live::{self, Backend};
use fini_app::search::plan::SearchAccount;
use fini_app::search::query::Node;
use fini_app::search::saved::Trigger;
use fini_app::search::source::{Hit, Page, SearchError, SearchSource};
use fini_app::search::{self as search};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::View;
use fini_app::views::main::model::{Overlay, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::label::Label;
use fini_core::mail::{Address, Message};
use fini_sync::test_support::{google_account_on_mock, MockGmail};
use fini_sync::{ManualClock, MemorySyncStore};
use fini_triage::{AccountInfo, Triage};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---- the world: mocks, the hub, a window ---------------------------------

struct World {
    integ: Integration,
    mocks: BTreeMap<String, Arc<MockGmail>>,
    stores: BTreeMap<String, Arc<MemorySyncStore>>,
    posted: integration::RecordingNotifier,
}

impl World {
    fn new(ids: &[&str]) -> World {
        let rt = integration::runtime::runtime();
        let posted = integration::RecordingNotifier::default();
        let mut integ = Integration::new(Triage::with_defaults()).with_notifier(Box::new(posted.clone()));
        let (mut mocks, mut stores) = (BTreeMap::new(), BTreeMap::new());
        for id in ids {
            let mock = rt.block_on(MockGmail::start_empty());
            let (provider, auth, _secrets) = google_account_on_mock(&mock, *id, &format!("pat@{id}.example"));
            let mut a = Account::new(AccountId::new(*id), format!("pat@{id}.example"), ProviderKind::Gmail, Ownership::Mine);
            a.display_name = id.to_uppercase();
            a.screener_on = false;
            integ.add_account(AccountInfo::new(a, &id.to_uppercase(), "account.1"), provider, stores.entry(id.to_string()).or_insert_with(|| Arc::new(MemorySyncStore::new())).clone(), auth, ManualClock::new(0));
            mocks.insert(id.to_string(), mock);
        }
        World { integ, mocks, stores, posted }
    }

    fn mock(&self, id: &str) -> &MockGmail {
        &self.mocks[id]
    }

    fn backend(&self) -> HubBackend {
        HubBackend::new(self.integ.hub.clone())
    }
}

/// The hub's backend with some accounts' first provider answer held back.
struct Slow {
    inner: HubBackend,
    delay: BTreeMap<AccountId, Duration>,
}

impl Backend for Slow {
    fn accounts(&self) -> Vec<(SearchAccount, Arc<dyn SearchSource>)> {
        self.inner
            .accounts()
            .into_iter()
            .map(|(a, s)| match self.delay.get(&a.id) {
                Some(d) => (a, Arc::new(Delayed { inner: s, delay: *d, done: AtomicBool::new(false) }) as Arc<dyn SearchSource>),
                None => (a, s),
            })
            .collect()
    }
    fn local(&self) -> Arc<dyn LocalData> {
        self.inner.local()
    }
    fn fts(&self, q: &Node, a: &[AccountId]) -> Vec<Hit> {
        self.inner.fts(q, a)
    }
}

struct Delayed {
    inner: Arc<dyn SearchSource>,
    delay: Duration,
    done: AtomicBool,
}

#[async_trait]
impl SearchSource for Delayed {
    async fn threads(&self, q: &str, t: Option<&str>, max: u32) -> Result<Page, SearchError> {
        if !self.done.swap(true, Ordering::SeqCst) {
            tokio::time::sleep(self.delay).await;
        }
        self.inner.threads(q, t, max).await
    }
    async fn messages(&self, ids: &[String]) -> Result<Vec<Hit>, SearchError> {
        self.inner.messages(ids).await
    }
}

fn open(cx: &mut TestAppContext, backend: Rc<dyn Backend>) -> (gpui::Entity<MainView>, &mut VisualTestContext) {
    open_on(cx, backend, Builder::default().account("a", "A", "pat@a.example").account("b", "B", "pat@b.example"))
}

fn open_on(cx: &mut TestAppContext, backend: Rc<dyn Backend>, mail: Builder) -> (gpui::Entity<MainView>, &mut VisualTestContext) {
    let mb = mail.build();
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    cx.update(|cx| {
        app::init(cx, s2);
        live::install(cx, backend);
    });
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(shared, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.run_until_parked();
    (view, vcx)
}

/// Type `q` into the search box and press Return, as a person does.
fn type_query(view: &gpui::Entity<MainView>, vcx: &mut VisualTestContext, q: &str) {
    vcx.simulate_keystrokes("/");
    view.update(vcx, |v, _| {
        v.model.search.clear();
        v.model.search.insert(q);
    });
    press_enter(vcx);
}

/// Return, pressed and let go: Fini ignores a second one while it is held.
fn press_enter(vcx: &mut VisualTestContext) {
    vcx.simulate_keystrokes("enter");
    vcx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
}

/// Let the runtime answer: drive the UI executor until `f` holds.
fn wait(view: &gpui::Entity<MainView>, vcx: &mut VisualTestContext, what: &str, f: impl Fn(&mut MainView) -> bool) {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        // The UI collects the runtime's pages on a timer (`live::POLL`).
        vcx.executor().advance_clock(live::POLL);
        vcx.run_until_parked();
        if view.update(vcx, |v, _| f(v)) {
            return;
        }
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn shown(view: &gpui::Entity<MainView>, vcx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(vcx, |v, _| v.model.rows().iter().map(|r| r.thread.to_string()).collect())
}

// ---- the mock's search answers -------------------------------------------

/// A thread row the mock serves: (thread id, date, subject).
type T = (String, i64, String);

fn thread_body(t: &T) -> String {
    serde_json::json!({
        "id": t.0,
        "messages": [{
            "id": format!("{}-m", t.0), "threadId": t.0, "snippet": t.2, "internalDate": t.1.to_string(),
            "payload": {"headers": [{"name": "Subject", "value": t.2}, {"name": "From", "value": "Sender <s@example.com>"}]}
        }]
    })
    .to_string()
}

/// Script `threads.list` pages (newest first) and each thread's `threads.get`.
fn serve(mock: &MockGmail, pages: &[Vec<T>]) {
    for p in pages {
        for t in p {
            mock.script(Some("GET"), &format!("/threads/{}", t.0), 200, &thread_body(t), None, 20);
        }
    }
    for (i, p) in pages.iter().enumerate() {
        let mut body = serde_json::json!({
            "threads": p.iter().map(|t| serde_json::json!({"id": t.0, "snippet": t.2, "historyId": "1"})).collect::<Vec<_>>(),
            "resultSizeEstimate": 999
        });
        if i + 1 < pages.len() {
            body["nextPageToken"] = serde_json::json!(format!("page-{}", i + 1));
        }
        mock.script(Some("GET"), "users/me/threads", 200, &body.to_string(), None, 1);
    }
}

fn rows(prefix: &str, n: usize, newest: i64, step: i64) -> Vec<T> {
    (0..n).map(|i| (format!("{prefix}{i:03}"), newest - i as i64 * step, format!("{prefix} row {i}"))).collect()
}

fn t(id: &str, date: i64) -> T {
    (id.into(), date, format!("{id} subject"))
}

fn list_requests(mock: &MockGmail) -> Vec<BTreeMap<String, String>> {
    mock.requests()
        .into_iter()
        .filter(|r| r.method == "GET" && r.path.ends_with("/users/me/threads"))
        .map(|r| url::form_urlencoded::parse(r.query.as_bytes()).into_owned().collect())
        .collect()
}

fn qs(mock: &MockGmail) -> Vec<String> {
    list_requests(mock).into_iter().filter_map(|m| m.get("q").cloned()).collect()
}

// ---- REQ-SRC-02 / REQ-SRC-06 ---------------------------------------------

#[gpui::test]
fn src_02_src_06_live_typed_query_fans_out_to_every_provider_and_rows_show(cx: &mut TestAppContext) {
    let w = World::new(&["a", "b"]);
    serve(w.mock("a"), &[vec![t("ta", 2_000)]]);
    serve(w.mock("b"), &[vec![t("tb-new", 3_000), t("tb-old", 1_000)]]);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    type_query(&view, vcx, "invoice");
    view.read_with(vcx, |v, _| assert_eq!(v.model.view, View::Search("invoice".into())));
    wait(&view, vcx, "three rows", |v| v.model.rows().len() == 3);
    assert_eq!(shown(&view, vcx), ["tb-new", "ta", "tb-old"], "one list, by date, across both accounts");
    let accts: BTreeSet<String> = view.read_with(vcx, |v, _| v.model.rows().iter().map(|r| r.account.to_string()).collect());
    assert_eq!(accts.len(), 2, "each row marked with its account");
    for a in ["a", "b"] {
        assert_eq!(qs(w.mock(a)), ["invoice"], "{a} asked once, through its provider");
    }
    for i in 0..3 {
        assert!(vcx.debug_bounds(Box::leak(format!("row-{i}").into_boxed_str())).is_some(), "row {i} drawn");
    }
}

// ---- REQ-SRC-06 / REQ-SRC-28 ---------------------------------------------

#[gpui::test]
fn src_06_src_28_live_slow_account_arrives_late_and_keeps_the_selection(cx: &mut TestAppContext) {
    let w = World::new(&["a", "b"]);
    serve(w.mock("a"), &[rows("a", 20, 1_000, 10)]);
    serve(w.mock("b"), &[vec![t("b-new1", 1_005), t("b-new2", 995)]]);
    let slow = Slow { inner: w.backend(), delay: [(AccountId::new("b"), Duration::from_secs(2))].into() };
    let (view, vcx) = open(cx, Rc::new(slow));
    let started = Instant::now();
    type_query(&view, vcx, "x");
    wait(&view, vcx, "account A's rows", |v| v.model.rows().len() == 20);
    assert!(started.elapsed() < Duration::from_secs(2), "the first account shows without waiting for the slowest");
    assert!(qs(w.mock("b")).is_empty(), "B has not answered yet");
    view.update(vcx, |v, _| {
        v.model.cursor = 3;
        v.model.scroll_top = 0;
    });
    let sel = view.read_with(vcx, |v, _| v.model.focused_thread()).unwrap();
    assert_eq!(sel, ThreadId::new("a003"));
    wait(&view, vcx, "B's late rows", |v| v.model.rows().len() == 22);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.focused_thread(), Some(sel.clone()), "the same row stays selected");
        assert_eq!(v.model.cursor as isize - v.model.scroll_top as isize, 3, "at the same screen position");
    });
    assert_eq!(&shown(&view, vcx)[..3], ["b-new1", "a000", "b-new2"], "late rows merged in date order");
}

// ---- cancellation ---------------------------------------------------------

#[gpui::test]
fn src_02_live_new_query_cancels_the_previous_search(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    // The first query is held back 1 s before it would reach the provider.
    let slow = Slow { inner: w.backend(), delay: [(AccountId::new("a"), Duration::from_secs(1))].into() };
    let (view, vcx) = open(cx, Rc::new(slow));
    type_query(&view, vcx, "first");
    vcx.run_until_parked();
    // Replace the backend's delay: the second search answers at once.
    let w2 = w.backend();
    cx_reinstall(vcx, w2);
    serve(w.mock("a"), &[vec![t("new", 2_000)]]);
    type_query(&view, vcx, "second");
    wait(&view, vcx, "the second query's row", |v| v.model.rows().len() == 1);
    std::thread::sleep(Duration::from_millis(1_500));
    vcx.executor().advance_clock(Duration::from_millis(100));
    vcx.run_until_parked();
    assert_eq!(shown(&view, vcx), ["new"]);
    view.update(vcx, |v, _| {
        search::area(&mut v.model, |s, _| {
            assert_eq!(s.current.as_ref().map(|r| r.query.clone()).as_deref(), Some("second"));
            assert!(s.results.get("first").is_none_or(|l| l.rows.is_empty()), "the cancelled search delivered nothing");
        });
    });
    assert_eq!(qs(w.mock("a")), ["second"], "the cancelled search never reached the provider");
}

fn cx_reinstall(vcx: &mut VisualTestContext, b: HubBackend) {
    vcx.update(|_, cx| live::install(cx, Rc::new(b)));
}

// ---- REQ-SRC-26 / REQ-SRC-27 ---------------------------------------------

#[gpui::test]
fn src_26_src_27_live_moving_near_the_end_loads_the_next_page(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    serve(w.mock("a"), &[rows("p", 50, 10_000, 10), rows("q", 50, 9_000, 10)]);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    type_query(&view, vcx, "invoice");
    wait(&view, vcx, "the first page", |v| v.model.rows().len() == 50);
    assert_eq!(list_requests(w.mock("a"))[0].get("maxResults").map(String::as_str), Some("50"));
    assert_eq!(list_requests(w.mock("a")).len(), 1, "no second page until asked");
    view.update(vcx, |v, _| v.model.cursor = 38);
    vcx.simulate_keystrokes("j");
    wait(&view, vcx, "the second page", |v| v.model.rows().len() == 100);
    let l = list_requests(w.mock("a"));
    assert_eq!(l.len(), 2);
    assert_eq!(l[1].get("pageToken").map(String::as_str), Some("page-1"));
    let r = shown(&view, vcx);
    assert_eq!(r.iter().collect::<BTreeSet<_>>().len(), 100, "no duplicate");
    view.read_with(vcx, |v, _| assert_eq!(v.model.cursor, 39, "the cursor moved one row"));
}

// ---- REQ-SRC-05 -----------------------------------------------------------

#[gpui::test]
fn src_05_live_failing_account_chip_and_retry_reach_the_provider_again(cx: &mut TestAppContext) {
    let w = World::new(&["a", "b"]);
    serve(w.mock("a"), &[vec![t("ta", 2_000)]]);
    w.mock("b").script(Some("GET"), "users/me/threads", 400, r#"{"error":{"code":400,"message":"bad"}}"#, None, 1);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    type_query(&view, vcx, "hello");
    wait(&view, vcx, "B's error chip beside A's row", |v| {
        v.model.rows().len() == 1 && search::area(&mut v.model, |s, _| s.chips("hello").iter().any(|c| c.error)).unwrap()
    });
    assert_eq!(shown(&view, vcx), ["ta"], "A's results display");
    let chip = vcx.debug_bounds("search-chip-1").expect("B's chip drawn");
    serve(w.mock("b"), &[vec![t("tb", 3_000)]]);
    vcx.simulate_click(chip.center(), Modifiers::default());
    wait(&view, vcx, "B after retry", |v| v.model.rows().len() == 2);
    assert_eq!(shown(&view, vcx), ["tb", "ta"]);
    assert_eq!(qs(w.mock("b")).len(), 2, "retry asked B's provider again");
    assert_eq!(qs(w.mock("a")).len(), 1, "and only B");
}

// ---- REQ-SRC-20 -----------------------------------------------------------

#[gpui::test]
fn src_20_live_saved_search_counts_fetched_through_providers_into_the_sidebar(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    view.update(vcx, |v, _| search::area(&mut v.model, |s, m| s.save_search(m, "GitHub", "from:github.com").unwrap()));
    serve(w.mock("a"), &[rows("gh", 12, 1_000, 1)]);
    vcx.cx.update(|cx| live::refresh_counts(cx, Trigger::Sync));
    let row = |v: &MainView| v.model.sidebar().iter().position(|(t, _)| t == "GitHub").unwrap();
    wait(&view, vcx, "the GitHub count", |v| {
        v.model.refresh_derived();
        v.model.sidebar_count_labels()[row(v)].as_deref() == Some("12")
    });
    let l = list_requests(w.mock("a"));
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].get("q").map(String::as_str), Some("from:github.com is:unread"));
    assert_eq!(l[0].get("maxResults").map(String::as_str), Some("100"));
    // Another refresh within 5 minutes asks nothing.
    vcx.cx.update(|cx| live::refresh_counts(cx, Trigger::Sync));
    vcx.run_until_parked();
    std::thread::sleep(Duration::from_millis(200));
    vcx.run_until_parked();
    assert_eq!(list_requests(w.mock("a")).len(), 1, "rate limited");

    // Opening the saved search from the sidebar runs its query live.
    serve(w.mock("a"), &[vec![t("gh-pr", 5_000)]]);
    view.update(vcx, |v, _| v.model.go(View::Search("GitHub".into())));
    vcx.cx.update(live::ensure_all);
    wait(&view, vcx, "the saved search's rows", |v| v.model.rows().len() == 1);
    assert_eq!(qs(w.mock("a")).last().map(String::as_str), Some("from:github.com"));
}

// ---- local full-text results paint first (07 "How they combine") ---------

fn stored(account: &str, id: &str, thread: &str, subject: &str, date: i64, labels: &[Label]) -> Message {
    let mut m = Message::fixture(id, thread, account);
    m.from = Address::new(Some("Zed"), "zed@example.com");
    m.subject = subject.into();
    m.snippet = subject.into();
    m.date_ms = date;
    m.labels = labels.iter().cloned().collect();
    m
}

fn store(dir: &std::path::Path) -> Arc<fini_store::Store> {
    let paths = fini_store::StorePaths { data_dir: dir.join("data"), cache_dir: dir.join("cache") };
    let st = fini_store::Store::open(paths, &fini_core::secret::MemorySecretStore::new()).unwrap();
    for id in ["a", "b"] {
        st.upsert_account(&Account::new(AccountId::new(id), format!("pat@{id}.example"), ProviderKind::Gmail, Ownership::Mine)).unwrap();
    }
    Arc::new(st)
}

#[gpui::test]
fn src_23_live_local_index_results_paint_before_any_provider_answers(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let st = store(dir.path());
    st.upsert_message(&stored("a", "loc-m", "loc", "zebra quarterly", 1_000, &[Label::Inbox]), "the zebra report", "").unwrap();
    st.upsert_message(&stored("a", "other-m", "other", "giraffe", 1_100, &[Label::Inbox]), "", "").unwrap();
    let storage = fini_app::storage::Storage::new(st, Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), dir.path().join("dl"));
    storage.install(None);
    let w = World::new(&["a"]);
    serve(w.mock("a"), &[vec![t("srv", 2_000), t("loc", 1_000)]]);
    let slow = Slow { inner: w.backend(), delay: [(AccountId::new("a"), Duration::from_millis(800))].into() };
    let (view, vcx) = open(cx, Rc::new(slow));
    type_query(&view, vcx, "zebra");
    vcx.run_until_parked();
    assert_eq!(shown(&view, vcx), ["loc"], "the local match shows at once");
    assert!(qs(w.mock("a")).is_empty(), "before the provider is asked");
    wait(&view, vcx, "the provider's rows", |v| v.model.rows().len() == 2);
    assert_eq!(shown(&view, vcx), ["srv", "loc"], "merged, de-duplicated");
    fini_app::storage::uninstall();
}

// ---- REQ-RDR-23: provider facts by account --------------------------------

#[test]
fn rdr_23_reader_asks_provider_facts_by_account_and_message() {
    let dir = tempfile::tempdir().unwrap();
    let st = store(dir.path());
    // The same provider message id in two accounts, with different labels.
    st.upsert_message(&stored("a", "same-m", "ta", "in A", 1_000, &[Label::Inbox, Label::Starred]), "", "").unwrap();
    st.upsert_message(&stored("b", "same-m", "tb", "in B", 2_000, &[Label::Inbox, Label::Important]), "", "").unwrap();
    let storage = fini_app::storage::Storage::new(st.clone(), Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), dir.path().join("dl"));
    storage.install(None);
    let msg_b = st.message(&AccountId::new("b"), &MessageId::new("same-m")).unwrap().unwrap();
    let mut r = fini_app::reader::state::ReaderState::default();
    r.show(Some(ThreadId::new("tb")), vec![msg_b], false, Instant::now());
    let p = r.metadata_panel().expect("panel");
    let field = |label: &str| p.provider.iter().find(|f| f.label.to_lowercase().contains(label)).map(|f| f.display.clone()).unwrap_or_default();
    let labels = field("label");
    assert!(labels.contains(&Label::Important.to_string()), "B's labels: {labels}");
    assert!(!labels.contains(&Label::Starred.to_string()), "never A's: {labels}");
    assert!(field("thread").contains("tb"), "B's thread id");
    assert_eq!(field("date"), fini_app::reader::source::utc_minute(2_000));
    fini_app::storage::uninstall();
}

// ---- a provider-only result: its row, then its thread in the reader -------

#[gpui::test]
fn src_02_src_11_live_provider_only_result_draws_its_row_and_opens_into_the_reader(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    // Older mail on the server that never synced: no row in the mailbox.
    let raw = "From: Olive Archive <olive@archive.example>\r\nTo: pat@a.example\r\nSubject: Quarterly figures 2019\r\nMessage-ID: <old-m@archive.example>\r\nDate: Mon, 4 Mar 2019 09:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThe 2019 ledger closes at 41,200.\r\n";
    w.mock("a").with(|s| {
        s.insert_message(fini_sync::test_support::MockMessage {
            id: "old-m".into(),
            thread_id: "old".into(),
            labels: BTreeSet::new(),
            raw: raw.as_bytes().to_vec(),
            internal_date: 1_551_690_000_000,
            snippet: "The 2019 ledger closes".into(),
        })
    });
    let list = serde_json::json!({"threads": [{"id": "old", "snippet": "The 2019 ledger closes", "historyId": "1"}], "resultSizeEstimate": 1});
    w.mock("a").script(Some("GET"), "users/me/threads", 200, &list.to_string(), None, 1);
    let thread = serde_json::json!({"id": "old", "messages": [{
        "id": "old-m", "threadId": "old", "snippet": "The 2019 ledger closes", "internalDate": "1551690000000",
        "payload": {"headers": [{"name": "Subject", "value": "Quarterly figures 2019"}, {"name": "From", "value": "Olive Archive <olive@archive.example>"}]}
    }]});
    w.mock("a").script(Some("GET"), "/threads/old", 200, &thread.to_string(), None, 5);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    view.read_with(vcx, |v, _| assert!(v.model.shared.borrow().mailbox.thread(&ThreadId::new("old")).is_none(), "not synced"));
    type_query(&view, vcx, "ledger");
    wait(&view, vcx, "the provider's row", |v| v.model.rows().len() == 1);
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("row-0").is_some(), "the row is drawn");
    vcx.simulate_accessibility_activation();
    vcx.update(|win, _| win.refresh());
    vcx.run_until_parked();
    let tree = vcx.update(|win, _| win.debug_a11y_tree_json()).expect("a11y tree");
    for text in ["Olive Archive", "Quarterly figures 2019", "The 2019 ledger closes"] {
        assert!(tree.contains(text), "row shows {text:?}");
    }

    // Open it (selecting it is enough in the split layout): the thread comes
    // through the provider and the reader shows its body.
    vcx.simulate_keystrokes("enter");
    wait(&view, vcx, "the reader's card", |_| fini_app::reader::states().iter().any(|s| s.borrow().cards.len() == 1));
    let raw_gets = w.mock("a").requests().into_iter().filter(|r| r.path.ends_with("/messages/old-m") && r.query.contains("format=raw")).count();
    assert_eq!(raw_gets, 1, "the body came from the provider once");
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        vcx.executor().advance_clock(live::POLL);
        vcx.update(|win, _| win.refresh());
        vcx.run_until_parked();
        let tree = vcx.update(|win, _| win.debug_a11y_tree_json()).expect("a11y tree");
        if tree.contains("41,200") {
            break;
        }
        assert!(Instant::now() < until, "the body text never reached the screen: {tree}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// One old message on the server that never synced, as the only result.
fn one_old_result(w: &World) {
    an_old_result(w, "");
}

/// Two old results, however often the search runs.
fn two_old_results(w: &World) {
    let list = serde_json::json!({"threads": [{"id": "one", "snippet": "ledger", "historyId": "1"}, {"id": "two", "snippet": "ledger", "historyId": "1"}], "resultSizeEstimate": 2});
    for (id, date) in [("one", 3_000), ("two", 2_000)] {
        w.mock("a").script(Some("GET"), &format!("/threads/{id}"), 200, &thread_body(&(id.into(), date, format!("ledger {id}"))), None, 1000);
    }
    // Last: its path is part of theirs.
    w.mock("a").script(Some("GET"), "users/me/threads", 200, &list.to_string(), None, 1000);
}

/// The same with more headers on top, as Gmail adds its results.
fn an_old_result(w: &World, above: &str) {
    let raw = "From: Olive Archive <olive@archive.example>\r\nTo: pat@a.example, Kim <kim@archive.example>\r\nReply-To: Desk <desk@archive.example>\r\nSubject: Quarterly figures 2019\r\nMessage-ID: <old-m@archive.example>\r\nDate: Mon, 4 Mar 2019 09:00:00 +0000\r\nMIME-Version: 1.0\r\nReferences: <older@archive.example>\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThe 2019 ledger closes at 41,200.\r\n--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=ledger.pdf\r\n\r\n%PDF-1.4\r\n--b--\r\n";
    w.mock("a").with(|s| {
        s.insert_message(fini_sync::test_support::MockMessage {
            id: "old-m".into(),
            thread_id: "old".into(),
            labels: BTreeSet::new(),
            raw: format!("{above}{raw}").into_bytes(),
            internal_date: 1_551_690_000_000,
            snippet: "The 2019 ledger closes".into(),
        })
    });
    let list = serde_json::json!({"threads": [{"id": "old", "snippet": "The 2019 ledger closes", "historyId": "1"}], "resultSizeEstimate": 1});
    w.mock("a").script(Some("GET"), "users/me/threads", 200, &list.to_string(), None, 1);
    let headers = serde_json::json!([
        {"name": "Subject", "value": "Quarterly figures 2019"},
        {"name": "From", "value": "Olive Archive <olive@archive.example>"},
        {"name": "To", "value": "pat@a.example, Kim <kim@archive.example>"},
        {"name": "Message-ID", "value": "<old-m@archive.example>"}
    ]);
    let thread = serde_json::json!({"id": "old", "messages": [{"id": "old-m", "threadId": "old", "snippet": "The 2019 ledger closes", "internalDate": "1551690000000", "payload": {"headers": headers}}]});
    w.mock("a").script(Some("GET"), "/threads/old", 200, &thread.to_string(), None, 5);
}

/// Reply, Reply all and Forward work on a result that never synced, as on any
/// other mail: under its own conversation, to the people it names.
#[gpui::test]
fn src_11_reply_reply_all_and_forward_work_on_a_result_that_never_synced(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    one_old_result(&w);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    type_query(&view, vcx, "ledger");
    wait(&view, vcx, "the provider's row", |v| v.model.rows().len() == 1);
    vcx.simulate_keystrokes("enter");
    wait(&view, vcx, "the reader's card", |_| fini_app::reader::states().iter().any(|s| s.borrow().cards.len() == 1));
    view.read_with(vcx, |v, _| assert!(v.model.shared.borrow().mailbox.thread(&ThreadId::new("old")).is_none(), "not synced"));
    for (key, subject) in [("r", "Re: Quarterly figures 2019"), ("a", "Re: Quarterly figures 2019"), ("f", "Fwd: Quarterly figures 2019")] {
        vcx.simulate_keystrokes(key);
        vcx.run_until_parked();
        view.read_with(vcx, |v, _| {
            let m = &v.model;
            let host = m.compose.as_ref().unwrap_or_else(|| panic!("{key} opens a composer"));
            assert_eq!(host.draft.reply_to, Some(ThreadId::new("old")), "{key}: its own conversation");
            assert_eq!(fini_app::compose::subject(m).as_deref(), Some(subject), "{key}");
        });
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        view.read_with(vcx, |v, _| assert!(v.model.compose.is_none(), "{key}: closed again"));
    }
}

/// The hub's backend whose result comes when the test says so, or fails.
struct Held {
    inner: HubBackend,
    /// 0: on its way. 1: it comes. 2: it fails.
    gate: Arc<std::sync::atomic::AtomicUsize>,
}

impl Backend for Held {
    fn accounts(&self) -> Vec<(SearchAccount, Arc<dyn SearchSource>)> {
        self.inner.accounts()
    }
    fn local(&self) -> Arc<dyn LocalData> {
        self.inner.local()
    }
    fn fetch_thread(&self, a: &AccountId, t: &ThreadId) -> Option<futures::future::BoxFuture<'static, Result<live::Fetched, fini_provider::ProviderError>>> {
        let (fut, gate) = (self.inner.fetch_thread(a, t)?, self.gate.clone());
        Some(Box::pin(async move {
            loop {
                match gate.load(Ordering::SeqCst) {
                    0 => tokio::time::sleep(Duration::from_millis(5)).await,
                    1 => return fut.await,
                    _ => return Err(fini_provider::ProviderError::Offline("no network".into())),
                }
            }
        }))
    }
}

/// The old result selected in a search, still on its way.
fn held<'a>(cx: &'a mut TestAppContext, w: &World) -> (gpui::Entity<MainView>, &'a mut VisualTestContext, Arc<std::sync::atomic::AtomicUsize>) {
    let gate = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (view, vcx) = open(cx, Rc::new(Held { inner: w.backend(), gate: gate.clone() }));
    type_query(&view, vcx, "ledger");
    wait(&view, vcx, "the rows", |v| !v.model.rows().is_empty());
    (view, vcx, gate)
}

fn toast(view: &gpui::Entity<MainView>, vcx: &mut VisualTestContext) -> Option<String> {
    view.read_with(vcx, |v, _| v.model.toast.as_ref().map(|t| t.parts().0.to_string()))
}

fn replying(view: &gpui::Entity<MainView>, vcx: &mut VisualTestContext) -> bool {
    view.read_with(vcx, |v, _| v.model.compose.is_some())
}

fn composers(view: &gpui::Entity<MainView>, vcx: &mut VisualTestContext) -> usize {
    view.read_with(vcx, |v, _| fini_app::compose::engine(&v.model.shared).borrow().composers.len())
}

/// The message given to Gmail names the people, the mail and the account of
/// the result, and none of the person's own addresses; a forward has its file.
#[gpui::test]
fn src_11_an_answer_to_a_result_that_never_synced_is_built_from_its_source(cx: &mut TestAppContext) {
    answers_are_built(cx, false);
}

/// The same when the store can keep and give no source.
#[gpui::test]
fn src_11_an_answer_to_a_result_needs_no_stored_source(cx: &mut TestAppContext) {
    answers_are_built(cx, true);
}

fn answers_are_built(cx: &mut TestAppContext, blocked: bool) {
    let dir = tempfile::tempdir().unwrap();
    let storage = fini_app::storage::Storage::new(store(dir.path()), Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), dir.path().join("dl"));
    storage.install(None);
    if blocked {
        std::fs::create_dir_all(dir.path().join("cache")).unwrap();
        std::fs::write(dir.path().join("cache/raw"), b"").unwrap();
        assert!(storage.raw.put("old-m", b"x").is_err() && storage.raw.get("old-m").is_err());
    }
    let w = World::new(&["a", "b"]);
    one_old_result(&w);
    serve(w.mock("b"), &[vec![]]);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    type_query(&view, vcx, "ledger");
    wait(&view, vcx, "the provider's row", |v| v.model.rows().len() == 1);
    wait(&view, vcx, "the result", |_| fini_app::reader::shared().borrow().remote.threads.contains_key(&ThreadId::new("old")));
    let source = |a: &str| fini_app::reader::fetched_source(&AccountId::new(a), &MessageId::new("old-m"));
    assert!(source("a").is_some() && source("b").is_none(), "only for the account it came from");
    let _ = fini_app::reader::take_wanted_bodies();
    let asked = |w: &World| w.mock("a").requests().iter().filter(|r| r.path.ends_with("/messages/old-m") && r.query.contains("format=raw")).count();
    assert_eq!(asked(&w), 1);
    let mut wrong = vec![];
    for (key, to, cc) in [("r", vec!["desk@archive.example"], false), ("a", vec!["desk@archive.example"], true), ("f", vec![], false)] {
        vcx.simulate_keystrokes(key);
        vcx.run_until_parked();
        let shared = view.read_with(vcx, |v, _| v.model.shared.clone());
        let eng = fini_app::compose::engine(&shared);
        // The reader lets go of it before compose has read it.
        let kept = std::mem::take(&mut fini_app::reader::shared().borrow_mut().remote.raw);
        assert!(!kept.is_empty());
        for _ in 0..3 {
            view.update(vcx, |v, _| v.model.run("fini.compose.tick"));
            integration::runtime::runtime().block_on(fini_app::compose::pump(&eng));
            fini_app::compose::fill_arrived(&shared, &eng);
        }
        fini_app::reader::shared().borrow_mut().remote.raw = kept;
        let c = eng.borrow().composers.values().last().cloned().unwrap_or_else(|| panic!("{key} opens a composer"));
        if c.awaits.is_some() {
            wrong.push(format!("{key}: still waits for its source"));
        }
        let built = String::from_utf8(fini_app::compose::mime::build(&c, 0).unwrap()).unwrap();
        let head = built.split("\r\n\r\n").next().unwrap().replace("\r\n ", " ").replace("\r\n\t", " ");
        let field = |n: &str| head.lines().find_map(|l| l.strip_prefix(&format!("{n}: "))).unwrap_or_default().to_string();
        let mut check = |what: &str, ok: bool| {
            if !ok {
                wrong.push(format!("{key}: {what} in\n{head}"));
            }
        };
        check("From", field("From").contains("pat@a.example"));
        check("To", to.iter().all(|t| field("To").contains(t)) && !field("To").contains("olive@"));
        check("Kim", (field("To") + &field("Cc")).contains("kim@archive.example") == cc);
        check("not to the person", !(field("To") + &field("Cc")).contains("pat@"));
        check("the text", built.contains("The 2019 ledger closes at 41,200."));
        if key == "f" {
            check("the file", built.contains("ledger.pdf"));
        } else {
            check("In-Reply-To", field("In-Reply-To").contains("old-m@archive.example"));
            check("References", field("References").contains("older@archive.example") && field("References").contains("old-m@archive.example"));
            check("the conversation", c.thread == Some(ThreadId::new("old")));
        }
        check("the account", c.account == AccountId::new("a"));
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
    }
    assert_eq!((fini_app::reader::take_wanted_bodies(), asked(&w)), (vec![], 1), "its source is not asked for again");
    assert!(blocked || storage.raw.get("old-m").unwrap().is_none(), "nothing is left on this Mac by it");
    fini_app::storage::uninstall();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The old result's conversation also has a draft of the person's, newer than
/// the mail; or it has only that.
fn with_a_draft(w: &World, only: bool) {
    let headers = |from: &str, id: &str| serde_json::json!([
        {"name": "Subject", "value": "Quarterly figures 2019"}, {"name": "From", "value": from}, {"name": "To", "value": "pat@a.example"}, {"name": "Message-ID", "value": id}
    ]);
    let mail = serde_json::json!({"id": "old-m", "threadId": "old", "snippet": "The 2019 ledger closes", "internalDate": "1551690000000", "payload": {"headers": headers("Olive Archive <olive@archive.example>", "<old-m@archive.example>")}});
    let draft = serde_json::json!({"id": "old-d", "threadId": "old", "labelIds": ["DRAFT"], "snippet": "ledger, half written", "internalDate": "1551790000000", "payload": {"headers": headers("pat@a.example", "<old-d@a.example>")}});
    let messages = if only { vec![draft] } else { vec![mail, draft] };
    w.mock("a").script(Some("GET"), "/threads/old", 200, &serde_json::json!({"id": "old", "messages": messages}).to_string(), None, 20);
    one_old_result(w);
}

/// A draft in the conversation is not what is answered, however new it is.
#[gpui::test]
fn src_11_the_mail_of_a_result_is_answered_and_not_a_draft(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    with_a_draft(&w, false);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    type_query(&view, vcx, "ledger");
    wait(&view, vcx, "the result", |_| fini_app::reader::shared().borrow().remote.threads.get(&ThreadId::new("old")).is_some_and(|m| m.len() == 2));
    for (key, to) in [("r", "olive@archive.example"), ("a", "olive@archive.example"), ("f", "")] {
        vcx.simulate_keystrokes(key);
        vcx.run_until_parked();
        let shared = view.read_with(vcx, |v, _| v.model.shared.clone());
        let eng = fini_app::compose::engine(&shared);
        let c = eng.borrow().composers.values().last().cloned().unwrap_or_else(|| panic!("{key} opens a composer"));
        assert_eq!(c.awaits.as_ref().map(|a| a.message.clone()), Some(MessageId::new("old-m")), "{key}");
        assert!(c.to.contains(to) && !c.to.contains("pat@") && !c.cc.contains("pat@"), "{key}: to {:?}, cc {:?}", c.to, c.cc);
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
    }
}

/// Nothing but a draft: there is no mail to answer, and Fini says so.
#[gpui::test]
fn src_11_a_result_with_only_a_draft_opens_no_reply(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    with_a_draft(&w, true);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    type_query(&view, vcx, "ledger");
    wait(&view, vcx, "the result", |_| fini_app::reader::shared().borrow().remote.threads.contains_key(&ThreadId::new("old")));
    let asks = asks_for(&w, "old");
    for key in ["r", "a", "f"] {
        view.update(vcx, |v, _| {
            v.model.toast = None;
            v.model.shared.borrow_mut().mailbox.notices.clear();
        });
        vcx.simulate_keystrokes(key);
        ticks(vcx, 3);
        view.read_with(vcx, |v, _| {
            let said = v.model.toast.iter().map(|t| t.parts().0.to_string()).chain(v.model.shared.borrow().mailbox.notices.iter().cloned()).collect::<Vec<_>>();
            assert_eq!(said, ["The original message could not be loaded."], "{key}");
            assert!(v.model.reply_when_here.is_none(), "{key}: it is over");
        });
        assert_eq!((composers(&view, vcx), asks_for(&w, "old")), (0, asks), "{key}");
    }
}

/// Of a conversation that never synced, the newest message is answered.
#[test]
fn src_11_the_newest_message_of_a_result_is_answered() {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(Builder::default().account("a", "A", "pat@a.example").build(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let t = ThreadId::new("newest");
    let list = [("n1", 1_000), ("n3", 3_000), ("n2", 2_000)].map(|(id, date)| stored("a", id, "newest", "s", date, &[]));
    fini_app::reader::remote_arrived(t.clone(), list.to_vec(), vec![]);
    assert_eq!(fini_app::reader::fetched(&shared, &t).map(|m| m.id), Some(MessageId::new("n3")));
    shared.borrow_mut().mailbox.accounts.clear();
    assert_eq!(fini_app::reader::fetched(&shared, &t), None, "its account is gone");
}

/// Pressed before the result is here: Fini says that it is downloading, and
/// opens one reply when it has come, however often the key was pressed.
#[gpui::test]
fn src_11_a_reply_pressed_early_opens_once_the_result_is_here(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    one_old_result(&w);
    let (view, vcx, gate) = held(cx, &w);
    vcx.simulate_keystrokes("r");
    vcx.run_until_parked();
    assert_eq!((toast(&view, vcx).as_deref(), replying(&view, vcx)), (Some("Downloading…"), false));
    vcx.simulate_keystrokes("r");
    ticks(vcx, 3);
    assert_eq!((toast(&view, vcx).as_deref(), composers(&view, vcx)), (Some("Downloading…"), 0), "nothing opens empty");
    gate.store(1, Ordering::SeqCst);
    wait(&view, vcx, "the reply", |v| v.model.compose.is_some());
    ticks(vcx, 5);
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.compose.as_ref().unwrap().draft.reply_to, Some(ThreadId::new("old")));
        assert_eq!(fini_app::compose::subject(&v.model).as_deref(), Some("Re: Quarterly figures 2019"));
    });
    assert_eq!((composers(&view, vcx), toast(&view, vcx)), (1, None));
}

/// Sync brings only a draft of the conversation meanwhile: the reply still
/// waits for the mail.
#[gpui::test]
fn src_11_a_draft_that_syncs_meanwhile_is_not_the_result(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    one_old_result(&w);
    let (view, vcx, gate) = held(cx, &w);
    vcx.simulate_keystrokes("r");
    ticks(vcx, 1);
    view.update(vcx, |v, _| {
        let mut mb = Builder::default().account("a", "A", "pat@a.example").thread("a", "old", "pat@a.example", "Quarterly figures 2019", fini_core::class::MailClass::Important, &[]).build();
        for m in mb.messages.values_mut() {
            m.labels = [Label::Draft].into_iter().collect();
        }
        v.model.shared.borrow_mut().mailbox = mb;
    });
    ticks(vcx, 3);
    assert_eq!((toast(&view, vcx).as_deref(), composers(&view, vcx)), (Some("Downloading…"), 0));
    gate.store(1, Ordering::SeqCst);
    wait(&view, vcx, "the reply", |v| v.model.compose.is_some());
    let eng = view.read_with(vcx, |v, _| fini_app::compose::engine(&v.model.shared));
    assert_eq!(eng.borrow().composers.values().next().and_then(|c| c.awaits.as_ref().map(|a| a.message.clone())), Some(MessageId::new("old-m")));
}

/// The person went on, or the account is gone: no reply opens, and the line goes.
#[gpui::test]
fn src_11_a_reply_pressed_early_is_dropped_when_the_person_goes_on(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    two_old_results(&w);
    let (view, vcx, gate) = held(cx, &w);
    let ways: [(&str, fn(&gpui::Entity<MainView>, &mut VisualTestContext)); 3] = [
        ("another result", |_, vcx| vcx.simulate_keystrokes("j")),
        ("the search closed", |_, vcx| vcx.simulate_keystrokes("escape")),
        ("the account removed", |view, vcx| view.update(vcx, |v, _| {
            let mut s = v.model.shared.borrow_mut();
            s.mailbox.accounts.retain(|a| a.id().as_str() != "a");
            s.mailbox.touch();
        })),
    ];
    for (how, go) in ways {
        if !view.read_with(vcx, |v, _| matches!(v.model.view, View::Search(_))) {
            type_query(&view, vcx, "ledger");
            wait(&view, vcx, "the rows again", |v| v.model.rows().len() == 2);
        }
        view.update(vcx, |v, _| v.model.put_cursor(0));
        vcx.simulate_keystrokes("r");
        ticks(vcx, 2);
        assert_eq!(toast(&view, vcx).as_deref(), Some("Downloading…"), "{how}: asked");
        go(&view, vcx);
        ticks(vcx, 2);
        assert_eq!((toast(&view, vcx), replying(&view, vcx)), (None, false), "{how}");
    }
    gate.store(1, Ordering::SeqCst);
    ticks(vcx, 10);
    assert_eq!((composers(&view, vcx), toast(&view, vcx)), (0, None), "nothing opens later");
}

/// Offline: the line says so and nothing hangs; pressing again asks again.
#[gpui::test]
fn src_11_a_result_that_can_not_be_had_opens_no_reply(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    one_old_result(&w);
    let (view, vcx, gate) = held(cx, &w);
    let said = |vcx: &mut VisualTestContext| {
        view.read_with(vcx, |v, _| {
            let shown = v.model.toast.iter().map(|t| t.parts().0.to_string()).chain(v.model.shared.borrow().mailbox.notices.iter().cloned()).collect::<Vec<_>>();
            shown.iter().any(|t| t == "The original message could not be loaded.")
        })
    };
    vcx.simulate_keystrokes("r");
    gate.store(2, Ordering::SeqCst);
    ticks(vcx, 5);
    assert!(said(vcx) && !replying(&view, vcx));
    assert_ne!(toast(&view, vcx).as_deref(), Some("Downloading…"));
    gate.store(1, Ordering::SeqCst);
    vcx.simulate_keystrokes("r");
    wait(&view, vcx, "the reply", |v| v.model.compose.is_some());
    assert_eq!(composers(&view, vcx), 1);
}

/// A sender that could not be confirmed is asked about, as for other mail,
/// also when the result came after the key; Forward never asks.
#[gpui::test]
fn src_11_sec_15_an_unconfirmed_sender_of_a_result_is_asked_about(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    an_old_result(&w, "Received: from mx.archive.example (mx.archive.example [203.0.113.9]) by mx.google.com with ESMTPS id a1; Mon, 4 Mar 2019 09:00:02 +0000\r\nAuthentication-Results: mx.google.com; spf=fail smtp.mailfrom=x; dkim=none; dmarc=fail (p=NONE) header.from=archive.example\r\n");
    let (view, vcx, gate) = held(cx, &w);
    vcx.simulate_keystrokes("r");
    ticks(vcx, 1);
    gate.store(1, Ordering::SeqCst);
    let asks = |v: &MainView| matches!(v.model.dialog, Some(fini_app::views::main::model::Dialog::ReplyAnyway { .. }));
    wait(&view, vcx, "the question", |v| asks(v));
    assert!(!replying(&view, vcx), "it asks first");
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(!replying(&view, vcx) && !view.read_with(vcx, |v, _| asks(v)));
    for key in ["r", "a"] {
        vcx.simulate_keystrokes(key);
        vcx.run_until_parked();
        assert!(view.read_with(vcx, |v, _| asks(v)) && !replying(&view, vcx), "{key} asks, now that it is here");
        vcx.simulate_keystrokes("escape");
    }
    vcx.simulate_keystrokes("f");
    vcx.run_until_parked();
    assert!(replying(&view, vcx), "Forward opens");
    vcx.simulate_keystrokes("escape");
    vcx.simulate_keystrokes("r");
    vcx.run_until_parked();
    press_enter(vcx);
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert_eq!(v.model.compose.as_ref().and_then(|c| c.draft.reply_to.clone()), Some(ThreadId::new("old"))));
}

/// A command acts on the result that is selected, also where the server found
/// mail that a look at this Mac's subjects and senders doesn't.
#[gpui::test]
fn src_11_a_command_acts_on_the_selected_result_and_no_other(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    let (first, body, last) = ("first", "body", "last");
    serve(w.mock("a"), &[vec![(first.into(), 5_000, "Ledger one".into()), (body.into(), 3_000, "Hello".into()), (last.into(), 1_000, "Ledger two".into())]]);
    // All three are synced; only the server knows that "Hello" has the word in its text.
    let class = fini_core::class::MailClass::Important;
    let mut mail = Builder::default().account("a", "A", "pat@a.example");
    for (id, subject, at) in [(first, "Ledger one", 5_000), (body, "Hello", 3_000), (last, "Ledger two", 1_000)] {
        mail = mail.thread("a", id, "sender", subject, class, &[]).at(id, at);
    }
    let (view, vcx) = open_on(cx, Rc::new(w.backend()), mail);
    type_query(&view, vcx, "ledger");
    wait(&view, vcx, "the three rows", |v| v.model.rows().len() == 3);
    assert_eq!(shown(&view, vcx), [first, body, last]);
    let mut wrong = vec![];
    for (i, id) in [first, body, last].into_iter().enumerate() {
        view.update(vcx, |v, _| {
            v.model.put_cursor(i);
            assert_eq!(v.model.targets(), [ThreadId::new(id)], "on screen");
            // What Done, Trash and every other command of an area is given.
            let given = search::area(&mut v.model, |_, w| w.targets()).unwrap();
            if given != [ThreadId::new(id)] {
                wrong.push(format!("{id} is selected, a command gets {given:?}"));
            }
        });
        vcx.simulate_keystrokes("r");
        vcx.run_until_parked();
        view.update(vcx, |v, _| {
            let to = v.model.compose.as_ref().and_then(|c| c.draft.reply_to.clone());
            if to != Some(ThreadId::new(id)) {
                wrong.push(format!("{id} is selected, R answers {to:?}"));
            }
        });
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// On every tab over the results, also when one of them never synced.
#[gpui::test]
fn src_11_a_command_acts_on_the_selected_result_on_every_tab(cx: &mut TestAppContext) {
    let w = World::new(&["a", "b"]);
    serve(w.mock("a"), &[vec![t("a1", 4_000), t("a2", 2_000)]]);
    serve(w.mock("b"), &[vec![t("b1", 3_000), t("b2", 1_000)]]);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    type_query(&view, vcx, "x");
    wait(&view, vcx, "all rows", |v| v.model.rows().len() == 4);
    for (tab, rows) in [("all", vec!["a1", "b1", "a2", "b2"]), ("account:a", vec!["a1", "a2"]), ("account:b", vec!["b1", "b2"])] {
        view.update(vcx, |v, _| {
            v.model.run_arg("fini.search.tab", Some(tab));
            assert_eq!(v.model.rows().iter().map(|r| r.thread.to_string()).collect::<Vec<_>>(), rows, "{tab}");
            for (i, id) in rows.iter().enumerate() {
                v.model.put_cursor(i);
                assert_eq!(search::area(&mut v.model, |_, w| w.targets()).unwrap(), [ThreadId::new(*id)], "{tab}: a command");
                v.model.run("fini.open_in_window");
                let opened = v.model.requests.iter().rev().find_map(|r| match r {
                    fini_app::views::main::model::Request::OpenThread(t) => Some(t.clone()),
                    _ => None,
                });
                assert_eq!(opened, Some(ThreadId::new(*id)), "{tab}: Open in window");
            }
        });
    }
}

/// The mock lists two threads that never synced, "one" and "two"; opening
/// "one" fails with `status`.
fn two_results_one_failing(w: &World, status: u16) {
    let list = serde_json::json!({"threads": [{"id": "one", "snippet": "s", "historyId": "1"}, {"id": "two", "snippet": "s", "historyId": "1"}], "resultSizeEstimate": 2});
    w.mock("a").script(Some("GET"), "users/me/threads", 200, &list.to_string(), None, 1);
    for (id, date) in [("one", 3_000), ("two", 2_000)] {
        // The list's own look at each thread, then the reader's.
        w.mock("a").script(Some("GET"), &format!("/threads/{id}"), 200, &thread_body(&t(id, date)), None, 1);
    }
    w.mock("a").script(Some("GET"), "/threads/one", status, "{\"error\":{\"code\":0,\"message\":\"no\"}}", None, 1000);
}

fn asks_for(w: &World, thread: &str) -> usize {
    w.mock("a").requests().iter().filter(|r| r.path.ends_with(&format!("/threads/{thread}"))).count()
}

/// Let `n` of the 200 ms ticks pass, with time for each answer to arrive.
fn ticks(vcx: &mut VisualTestContext, n: usize) {
    for _ in 0..n {
        vcx.executor().advance_clock(live::ENSURE_TICK);
        vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(15));
        vcx.executor().advance_clock(live::POLL);
        vcx.run_until_parked();
    }
}

/// A result that fails to load is not asked for again while it stays selected;
/// selecting it again asks once more.
#[gpui::test]
fn src_11_a_result_that_fails_to_load_is_asked_for_once_per_selection(cx: &mut TestAppContext) {
    let w = World::new(&["a"]);
    two_results_one_failing(&w, 400);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    type_query(&view, vcx, "s");
    wait(&view, vcx, "both rows", |v| v.model.rows().len() == 2);
    let listed = asks_for(&w, "one");
    ticks(vcx, 25);
    assert_eq!(asks_for(&w, "one") - listed, 1, "asked once in 25 ticks (5 s)");
    vcx.simulate_keystrokes("j");
    ticks(vcx, 3);
    vcx.simulate_keystrokes("k");
    ticks(vcx, 10);
    assert_eq!(asks_for(&w, "one") - listed, 2, "and once more when selected again");
}

// ---- D177: answers while the query is typed --------------------------------

fn eyebrow(view: &gpui::Entity<MainView>, vcx: &mut VisualTestContext) -> Option<String> {
    view.read_with(vcx, |v, _| v.model.empty_card().map(|c| c.eyebrow))
}

/// Keys typed one by one: the servers are asked once, for the last of them,
/// and the list says Searching…, never "All clear", until they answer.
#[gpui::test]
fn d177_live_typing_asks_the_servers_once_after_a_pause(cx: &mut TestAppContext) {
    let w = World::new(&["a", "b"]);
    serve(w.mock("a"), &[vec![t("ta", 2_000)]]);
    serve(w.mock("b"), &[vec![t("tb", 3_000)]]);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    vcx.simulate_keystrokes("/");
    for k in ["s", "u", "b", "j", "e", "c", "t"] {
        vcx.simulate_input(k);
        vcx.run_until_parked();
        assert_eq!(eyebrow(&view, vcx).as_deref(), Some("SEARCHING"));
    }
    assert!(vcx.debug_bounds("empty-card").is_some() && vcx.debug_bounds("search-chip-0").is_some());
    wait(&view, vcx, "both accounts", |v| v.model.rows().len() == 2);
    for a in ["a", "b"] {
        assert_eq!(qs(w.mock(a)), ["subject"], "{a}: no request per key");
    }
    // Return keeps what is on screen: the same query is not asked again.
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    std::thread::sleep(live::POLL * 4);
    assert_eq!(shown(&view, vcx), ["tb", "ta"]);
    assert_eq!(qs(w.mock("a")).len(), 1);
    // Leaving stops the run.
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    view.update(vcx, |v, _| {
        assert_eq!(v.model.view, View::Inbox);
        assert!(search::area(&mut v.model, |s, _| s.current.is_none()).unwrap());
    });
}

/// No answer to show, and one account that could not be asked: said so, with
/// its retry chip still over the list.
#[gpui::test]
fn d177_live_no_results_and_failed_account_are_told_apart(cx: &mut TestAppContext) {
    let w = World::new(&["a", "b"]);
    serve(w.mock("a"), &[vec![]]);
    serve(w.mock("b"), &[vec![]]);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    vcx.simulate_keystrokes("/");
    vcx.simulate_input("zebra");
    vcx.simulate_keystrokes("enter");
    wait(&view, vcx, "no results", |v| v.model.empty_card().is_some_and(|c| c.eyebrow == "NO RESULTS"));
    vcx.simulate_keystrokes("escape");
    serve(w.mock("a"), &[vec![]]);
    w.mock("b").script(Some("GET"), "users/me/threads", 400, r#"{"error":{"code":400,"message":"bad"}}"#, None, 1);
    vcx.simulate_keystrokes("/");
    vcx.simulate_input("yak");
    vcx.simulate_keystrokes("enter");
    wait(&view, vcx, "B's failure", |v| v.model.empty_card().is_some_and(|c| c.eyebrow == "SEARCH FAILED"));
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert_eq!(v.model.empty_card().unwrap().title, "Couldn't search B"));
    assert!(vcx.debug_bounds("search-chip-1").is_some(), "B's retry chip");
}

/// The tabs over the results filter them (window-search-results), and the
/// selection holds while another account's rows arrive.
#[gpui::test]
fn d177_live_result_tabs_filter_the_list(cx: &mut TestAppContext) {
    let w = World::new(&["a", "b"]);
    serve(w.mock("a"), &[vec![t("a1", 3_000), t("a2", 1_000)]]);
    serve(w.mock("b"), &[vec![t("b1", 2_000)]]);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    vcx.simulate_keystrokes("/");
    vcx.simulate_input("x");
    vcx.simulate_keystrokes("enter");
    wait(&view, vcx, "all rows", |v| v.model.rows().len() == 3);
    let click = |vcx: &mut VisualTestContext, id: &'static str| {
        let b = vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
        vcx.simulate_click(b.center(), Modifiers::default());
        vcx.run_until_parked();
    };
    click(vcx, "search-tab-1");
    assert_eq!(shown(&view, vcx), ["a1", "a2"], "the account with the most results");
    vcx.simulate_keystrokes("j");
    view.read_with(vcx, |v, _| assert_eq!(v.model.focused_thread(), Some(ThreadId::new("a2")), "keys walk the rows shown"));
    click(vcx, "search-tab-2");
    assert_eq!(eyebrow(&view, vcx).as_deref(), Some("NO ATTACHMENTS"));
    click(vcx, "empty-action-0");
    assert_eq!(shown(&view, vcx).len(), 3, "back to every result");
}

// ---- commands on a result that never synced (D240) --------------------------

/// Three results of one search, unread mail in the inbox at Gmail: "here" is
/// synced; "one" and "two" are not, and no sync brings them.
struct Commands<'a> {
    w: World,
    view: gpui::Entity<MainView>,
    vcx: &'a mut VisualTestContext,
    /// A pass's time.
    at: i64,
}

fn message(id: &str, thread: &str, date: i64, labels: &[&str]) -> fini_sync::test_support::MockMessage {
    let raw = format!("From: Sender <s@example.com>\r\nTo: pat@a.example\r\nSubject: ledger {thread}\r\nMessage-ID: <{id}@example.com>\r\nDate: Mon, 4 Mar 2019 09:00:00 +0000\r\n\r\nledger\r\n");
    fini_sync::test_support::MockMessage { id: id.into(), thread_id: thread.into(), labels: labels.iter().map(|l| l.to_string()).collect(), raw: raw.into_bytes(), internal_date: date, snippet: "ledger".into() }
}

const RESULTS: [(&str, i64); 3] = [("here", 5_000), ("one", 3_000), ("two", 2_000)];

/// Gmail's answer for a conversation, with its messages as they are there now.
fn serve_thread(w: &World, id: &str) {
    let of: Vec<_> = w.mock("a").with(|s| s.messages.values().filter(|m| m.thread_id == id).cloned().collect::<Vec<_>>());
    let messages: Vec<_> = of.iter().map(|m| {
        let mut b: serde_json::Value = serde_json::from_str(&thread_body(&(id.into(), m.internal_date, format!("ledger {id}")))).unwrap();
        b["messages"][0]["id"] = serde_json::json!(m.id);
        b["messages"][0]["labelIds"] = serde_json::json!(m.labels);
        b["messages"][0].clone()
    }).collect();
    let body = serde_json::json!({"id": id, "messages": messages}).to_string();
    w.mock("a").script(Some("GET"), &format!("/threads/{id}"), 200, &body, None, 1000);
}

/// `change`: what else is so at Gmail before anything is asked for.
fn commands_with(cx: &mut TestAppContext, change: impl FnOnce(&mut World)) -> Commands<'_> {
    // "b" has nothing: with "a" removed, the integration still runs.
    let mut w = World::new(&["a", "b"]);
    integration::runtime::install(w.integ.hub.clone());
    w.mock("a").with(|s| s.messages.insert("here-m".into(), message("here-m", "here", 5_000, &["INBOX", "UNREAD"])));
    for i in 0..5 {
        integration::runtime::runtime().block_on(w.integ.tick(i));
    }
    for (id, date) in &RESULTS[1..] {
        w.mock("a").with(|s| {
            // Not in the history, and in no list.
            s.messages.insert(format!("{id}-m"), message(&format!("{id}-m"), id, *date, &["INBOX", "UNREAD"]));
            s.unlisted.insert(format!("{id}-m"));
        });
    }
    change(&mut w);
    RESULTS.iter().for_each(|(id, _)| serve_thread(&w, id));
    let listed = RESULTS.map(|(id, _)| serde_json::json!({"id": id, "snippet": "ledger", "historyId": "1"})).to_vec();
    let list = serde_json::json!({"threads": listed, "resultSizeEstimate": 3});
    w.mock("a").script(Some("GET"), "users/me/threads", 200, &list.to_string(), None, 1000);
    let (view, vcx) = open(cx, Rc::new(w.backend()));
    let shared = view.read_with(vcx, |v, _| v.model.shared.clone());
    // In Settings, as every account is: what waits in the Outbox for one that isn't asks (D260).
    shared.borrow_mut().settings.add_account("a", fini_core::ProviderKind::Gmail, "pat@a.example", "A", fini_core::Ownership::Mine);
    integration::mirror::mirror_shared(&w.integ.hub, &shared);
    w.posted.0.lock().unwrap().clear();
    type_query(&view, vcx, "ledger");
    wait(&view, vcx, "the three rows", |v| v.model.rows().len() == 3);
    assert_eq!(shown(&view, vcx), ["here", "one", "two"]);
    let mut c = Commands { w, view, vcx, at: 10 };
    assert_eq!(RESULTS.map(|(id, _)| c.known(id)), [true, false, false], "what is synced");
    c.at += 1;
    c
}

fn commands(cx: &mut TestAppContext) -> Commands<'_> {
    commands_with(cx, |_| {})
}

impl Drop for Commands<'_> {
    fn drop(&mut self) {
        integration::runtime::uninstall();
    }
}

impl Commands<'_> {
    fn on(&mut self, at: usize) {
        self.view.update(self.vcx, |v, _| v.model.put_cursor(at));
    }

    fn select(&mut self, ids: &[&str]) {
        self.view.update(self.vcx, |v, _| v.model.selection = ids.iter().copied().map(ThreadId::new).collect());
    }

    fn keys(&mut self, k: &str) {
        self.vcx.simulate_keystrokes(k);
    }

    fn known(&self, id: &str) -> bool {
        integration::engine::key_for(&self.w.integ.hub.triage.lock().unwrap(), &ThreadId::new(id)).is_some()
    }

    fn pass(&mut self) {
        self.at += 1;
        integration::runtime::runtime().block_on(self.w.integ.tick(self.at));
    }

    /// The window alone, without the sync loop.
    fn window(&mut self) {
        ticks(self.vcx, 1);
    }

    fn until(&mut self, what: &str, f: impl Fn(&mut Self) -> bool) {
        let until = Instant::now() + Duration::from_secs(15);
        while !f(self) {
            assert!(Instant::now() < until, "timed out waiting for {what}: {:?}", self.said());
            self.window();
            self.pass();
        }
    }

    /// Nothing waits any more, and Gmail has all that was done.
    fn settle(&mut self) {
        self.until("the commands", |c| c.view.read_with(c.vcx, |v, _| v.model.shared.borrow().when_here.is_empty()));
        self.w.integ.hub.request(integration::Cmd::PollNow);
        (0..3).for_each(|_| self.pass());
    }

    fn said(&mut self) -> Vec<String> {
        self.view.read_with(self.vcx, |v, _| {
            let m = &v.model;
            m.toast.iter().map(|t| t.parts().0.to_string()).chain(m.shared.borrow().mailbox.notices.iter().cloned()).collect()
        })
    }

    fn at_gmail(&self, label: &str) -> [bool; 3] {
        RESULTS.map(|(id, _)| self.w.mock("a").labels_of(&format!("{id}-m")).contains(label))
    }

    fn selected(&mut self) -> usize {
        self.view.read_with(self.vcx, |v, _| v.model.selection.len())
    }

    fn fail(&self, id: &str, status: u16) {
        self.w.mock("a").with(|s| s.clear_scripts());
        self.w.mock("a").script(Some("GET"), &format!("/threads/{id}"), status, "{}", None, 1000);
        RESULTS.iter().filter(|(x, _)| *x != id).for_each(|(x, _)| serve_thread(&self.w, x));
    }
}

const NOT_LOADED: &str = "The original message could not be loaded.";

#[gpui::test]
fn src_11_done_on_a_result_that_never_synced_reaches_gmail(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    c.keys("e");
    assert_eq!(c.said(), ["Downloading…"]);
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true, false, true]);
    assert!(c.said().len() == 1 && c.said()[0].contains("Done"), "{:?}", c.said());
    // A later sync and a full resync leave it so.
    c.w.integ.hub.request(integration::Cmd::FullResync(AccountId::new("a")));
    (0..6).for_each(|_| c.pass());
    assert_eq!(c.at_gmail("INBOX"), [true, false, true]);
    let in_inbox = |c: &Commands| c.w.integ.hub.triage.lock().unwrap().inbox.message(&fini_triage::MessageKey { account: AccountId::new("a"), message: MessageId::new("one-m") }).unwrap().in_inbox();
    assert!(!in_inbox(&c));
    // It is ordinary mail now: U brings it back.
    c.keys("u");
    c.settle();
    assert!(in_inbox(&c));
    assert_eq!(c.at_gmail("INBOX"), [true; 3]);
}

#[gpui::test]
fn src_11_every_triage_key_reaches_gmail_for_a_result_that_never_synced(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    c.keys("s");
    c.settle();
    assert_eq!(c.at_gmail("STARRED"), [false, true, false]);
    // Two keys at once run in their order: starred, and not again.
    c.on(2);
    c.keys("s");
    c.keys("s");
    c.settle();
    assert_eq!(c.at_gmail("STARRED"), [false, true, false]);
    let two = c.w.mock("a").requests().iter().filter(|r| r.path.ends_with("/batchModify") && r.body.contains("two-m") && r.body.contains("STARRED")).count();
    assert!(two != 1, "both or neither were sent");
}

#[gpui::test]
fn src_11_trash_spam_read_and_mute_work_on_a_result_that_never_synced(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    let run = |c: &mut Commands, at, cmd: &str| {
        c.on(at);
        c.view.update_in(c.vcx, |v, win, cx| v.run(cmd, None, win, cx));
    };
    run(&mut c, 1, "fini.trash");
    run(&mut c, 2, "fini.toggle_read");
    c.settle();
    // "here" was read when the results opened on it.
    assert_eq!((c.at_gmail("TRASH"), c.at_gmail("UNREAD")), ([false, true, false], [false, true, false]));
}

#[gpui::test]
fn src_11_a_sender_command_works_on_a_result_that_never_synced(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    c.view.update_in(c.vcx, |v, win, cx| v.run("fini.screener.block", None, win, cx));
    c.settle();
    let hub = c.w.integ.hub.clone();
    let t = hub.triage.lock().unwrap();
    let k = fini_triage::MessageKey { account: AccountId::new("a"), message: MessageId::new("one-m") };
    let sender = t.inbox.meta(&k).unwrap().sender_key.clone();
    assert_eq!(sender, fini_rules::SenderKey::Address("s@example.com".into()));
    assert!(t.inbox.message(&k).unwrap().labels.contains(&Label::ScreenedOut));
}

#[gpui::test]
fn src_11_done_on_a_mixed_selection_is_one_command(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    c.select(&["here", "one", "two"]);
    let changes = |c: &Commands| c.w.integ.hub.triage.lock().unwrap().queue.pending_batches();
    let before = changes(&c);
    c.keys("e");
    assert_eq!((c.said(), c.at_gmail("INBOX")), (vec!["Downloading…".into()], [true; 3]));
    assert_eq!(changes(&c), before, "none before all are here");
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [false; 3]);
    assert!(c.said().len() == 1 && c.said()[0].contains('3'), "{:?}", c.said());
    assert_eq!(c.selected(), 0);
    c.keys("u");
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true; 3], "one undo");
}

/// The account has a label of its own at Gmail, and Fini knows it.
fn travel(w: &mut World) {
    w.mock("a").with(|s| s.labels.push(serde_json::from_value(serde_json::json!({"id": "Label_7", "name": "Travel", "type": "user"})).unwrap()));
    w.integ.hub.request(integration::Cmd::RefreshLabels(AccountId::new("a")));
    integration::runtime::runtime().block_on(w.integ.tick(8));
}

/// `L` on results of which two never synced: the list opens with the account's labels,
/// and the label chosen waits for the mail, then goes on all of them, with one undo.
#[gpui::test]
fn src_11_a_label_goes_on_results_that_never_synced(cx: &mut TestAppContext) {
    let mut c = commands_with(cx, travel);
    c.on(1);
    c.select(&["here", "one", "two"]);
    let choose = |c: &mut Commands| {
        c.keys("l");
        c.view.read_with(c.vcx, |v, _| {
            let Some(Overlay::Labels(l)) = &v.model.overlay else { panic!("the Label list is not open") };
            assert_eq!((l.threads.len(), l.names()), (3, vec!["Travel"]));
        });
        c.keys("enter");
    };
    choose(&mut c);
    assert_eq!((c.said(), c.at_gmail("Label_7")), (vec!["Downloading…".into()], [false; 3]), "none before all are here");
    c.settle();
    assert_eq!((c.at_gmail("Label_7"), c.at_gmail("INBOX")), ([true; 3], [true; 3]));
    assert_eq!((c.said(), c.selected()), (vec!["Labelled Travel · 3 threads".into()], 0));
    c.keys("u");
    c.settle();
    assert_eq!(c.at_gmail("Label_7"), [false; 3], "one undo");
}

/// `V` on such a result: labelled and out of the inbox once its mail is here.
#[gpui::test]
fn src_11_move_to_works_on_a_result_that_never_synced(cx: &mut TestAppContext) {
    let mut c = commands_with(cx, travel);
    c.on(1);
    c.keys("v");
    c.keys("enter");
    assert_eq!((c.said(), c.at_gmail("INBOX")), (vec!["Downloading…".into()], [true; 3]));
    c.settle();
    assert_eq!((c.at_gmail("Label_7"), c.at_gmail("INBOX")), ([false, true, false], [true, false, true]));
    c.keys("u");
    c.settle();
    assert_eq!((c.at_gmail("Label_7"), c.at_gmail("INBOX")), ([false; 3], [true; 3]));
}

#[gpui::test]
fn src_11_a_selection_with_one_that_can_not_be_had_changes_nothing(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(0);
    c.fail("two", 500);
    c.select(&["here", "one", "two"]);
    c.keys("e");
    c.settle();
    assert_eq!((c.at_gmail("INBOX"), c.said(), c.selected()), ([true; 3], vec![NOT_LOADED.into()], 3));
    // Pressing again asks again.
    c.w.mock("a").with(|s| s.clear_scripts());
    RESULTS.iter().for_each(|(id, _)| serve_thread(&c.w, id));
    c.keys("e");
    c.settle();
    assert_eq!((c.at_gmail("INBOX"), c.selected()), ([false; 3], 0));
}

#[gpui::test]
fn src_11_a_conversation_gmail_no_longer_has_is_left_out(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(0);
    c.fail("two", 404);
    c.select(&["one", "two"]);
    c.keys("e");
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true, false, true]);
    assert!(!c.said().iter().any(|s| s == NOT_LOADED), "{:?}", c.said());
    // Nothing else is left.
    c.on(2);
    c.keys("e");
    c.settle();
    assert_eq!(c.said().last().map(String::as_str), Some(NOT_LOADED));
}

#[gpui::test]
fn src_11_undo_takes_back_the_command_that_waits(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(0);
    c.keys("s");
    c.on(1);
    c.keys("e");
    c.keys("u");
    assert!(c.said().is_empty(), "{:?}", c.said());
    c.settle();
    (0..5).for_each(|_| c.window());
    c.settle();
    assert_eq!((c.at_gmail("INBOX"), c.at_gmail("STARRED")), ([true; 3], [true, false, false]), "only what waited");
    // What was done since goes first.
    c.on(2);
    c.keys("e");
    c.on(0);
    c.keys("s");
    c.keys("u");
    c.settle();
    assert_eq!((c.at_gmail("INBOX"), c.at_gmail("STARRED")), ([true, true, false], [true, false, false]));
}

/// A later command on a conversation that is here waits for the one before it.
#[gpui::test]
fn src_11_commands_on_one_conversation_run_in_the_order_pressed(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(0);
    c.select(&["here", "two"]);
    c.keys("e");
    c.select(&["here"]);
    c.view.update_in(c.vcx, |v, win, cx| v.run("fini.undone", None, win, cx));
    (0..3).for_each(|_| c.window());
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true, true, false], "Done, then back in the inbox");
}

/// Old mail that a command takes in never waits in the Screener.
#[gpui::test]
fn src_11_a_result_is_taken_in_as_old_mail(cx: &mut TestAppContext) {
    let mut c = commands_with(cx, |w| w.integ.hub.triage.lock().unwrap().inbox.account_mut(&AccountId::new("a")).unwrap().account.screener_on = true);
    c.w.mock("a").with(|s| {
        let m = s.messages.get_mut("one-m").unwrap();
        m.raw = String::from_utf8(m.raw.clone()).unwrap().replace("s@example.com", "new@example.org").into_bytes();
    });
    c.on(1);
    c.keys("s");
    c.settle();
    let hub = c.w.integ.hub.clone();
    let t = hub.triage.lock().unwrap();
    let m = t.inbox.message(&fini_triage::MessageKey { account: AccountId::new("a"), message: MessageId::new("one-m") }).unwrap();
    assert!(m.is_starred() && m.in_inbox() && !m.labels.contains(&Label::Screener), "{:?}", m.labels);
}

#[gpui::test]
fn src_11_a_command_that_waits_runs_when_the_person_goes_on(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    c.keys("e");
    c.keys("j");
    c.keys("e");
    c.view.update(c.vcx, |v, _| v.model.go(View::Inbox));
    c.select(&["here"]);
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true, false, false]);
    assert_eq!(c.selected(), 1, "what is selected now stays");
}

#[gpui::test]
fn src_11_a_failure_is_said_where_the_person_is_now(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(0);
    c.fail("one", 500);
    c.on(1);
    c.keys("e");
    c.view.update(c.vcx, |v, _| v.model.go(View::Inbox));
    c.settle();
    assert_eq!(c.said(), [NOT_LOADED]);
}

#[gpui::test]
fn src_11_a_removed_account_ends_what_waits(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    c.keys("e");
    let a = AccountId::new("a");
    c.w.integ.remove_account(&a);
    let shared = c.view.read_with(c.vcx, |v, _| v.model.shared.clone());
    integration::mirror::mirror_shared(&c.w.integ.hub, &shared);
    shared.borrow_mut().mailbox.accounts.retain(|x| *x.id() != a);
    (0..5).for_each(|_| c.window());
    assert!(shared.borrow().when_here.is_empty());
    assert!(!c.said().iter().any(|s| s == NOT_LOADED || s == "Downloading…"), "{:?}", c.said());
    assert!(c.w.integ.hub.taking.lock().unwrap().is_empty());
    assert_eq!(c.at_gmail("INBOX"), [true; 3]);
}

/// Taken in and not yet marked Done, it shows and counts nowhere, however many
/// passes sync makes; nothing announces it.
#[gpui::test]
fn src_11_a_result_that_is_taken_in_shows_nowhere_before_its_command(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    c.keys("e");
    let count = |c: &Commands| format!("{:?}", integration::engine::badge_inputs(&c.w.integ.hub.triage.lock().unwrap()).1);
    let unread = count(&c);
    let stored = |c: &Commands| fini_sync::SyncStore::message(&*c.w.stores["a"], &AccountId::new("a"), "one-m").unwrap().is_some();
    let until = Instant::now() + Duration::from_secs(15);
    // The window stands still: sync alone.
    while !stored(&c) {
        assert!(Instant::now() < until, "the row never came");
        c.pass();
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..5 {
        c.pass();
        assert!(!c.known("one"), "not before the command");
        assert_eq!(count(&c), unread);
    }
    c.settle();
    assert!(c.known("one"));
    assert_eq!(c.at_gmail("INBOX"), [true, false, true]);
    assert!(c.w.posted.0.lock().unwrap().is_empty(), "nothing is announced");
}

/// The command was taken back: its mail loads as any other.
#[gpui::test]
fn src_11_mail_of_a_command_taken_back_loads_as_any_other(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    c.keys("e");
    let until = Instant::now() + Duration::from_secs(15);
    while c.w.integ.hub.taking.lock().unwrap().is_empty() {
        assert!(Instant::now() < until);
        c.pass();
        std::thread::sleep(Duration::from_millis(5));
    }
    c.keys("u");
    c.until("the mail", |c| c.known("one"));
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true; 3]);
    assert!(c.w.integ.hub.taking.lock().unwrap().is_empty());
}

/// Mail that came a moment ago comes in as new mail, and is announced.
#[gpui::test]
fn src_11_a_result_that_just_came_is_new_mail(cx: &mut TestAppContext) {
    let mut c = commands_with(cx, |w| {
        w.mock("a").with(|s| {
            s.unlisted.clear();
            s.insert_message(message("one-m", "one", 3_000, &["INBOX", "UNREAD"]));
        })
    });
    c.on(1);
    let pressed = Instant::now();
    c.keys("s");
    c.settle();
    assert!(pressed.elapsed() < Duration::from_secs(4), "it goes on when the poll is over");
    assert_eq!(c.at_gmail("STARRED"), [false, true, false]);
    assert_eq!(c.w.posted.0.lock().unwrap().iter().filter(|n| n.thread.thread == ThreadId::new("one")).count(), 1);
}

/// A draft in the conversation is neither starred nor what its class is from.
#[gpui::test]
fn src_11_a_draft_in_a_result_is_not_its_mail(cx: &mut TestAppContext) {
    let mut c = commands_with(cx, |w| {
        w.mock("a").with(|s| {
            s.messages.insert("draft-m".into(), message("draft-m", "one", 4_000, &["DRAFT"]));
            s.unlisted.insert("draft-m".into());
        })
    });
    c.on(1);
    c.keys("s");
    c.settle();
    assert_eq!(c.at_gmail("STARRED"), [false, true, false]);
    assert!(!c.w.mock("a").labels_of("draft-m").contains("STARRED"));
    let hub = c.w.integ.hub.clone();
    let t = hub.triage.lock().unwrap();
    let k = fini_triage::ThreadKey { account: AccountId::new("a"), thread: ThreadId::new("one") };
    assert_eq!(t.inbox.sender_mail(&k).map(|m| m.id.clone()), Some(MessageId::new("one-m")));
}

/// What is in Trash or Spam is not taken in, as at a first sync.
#[gpui::test]
fn src_11_what_is_in_trash_or_spam_is_left_out_of_a_result(cx: &mut TestAppContext) {
    let mut c = commands_with(cx, |w| {
        w.mock("a").with(|s| {
            s.messages.get_mut("one-m").unwrap().labels.remove("INBOX");
            for (id, date, label) in [("trash-m", 4_000, "TRASH"), ("spam-m", 4_500, "SPAM")] {
                s.messages.insert(id.into(), message(id, "one", date, &[label]));
                s.unlisted.insert(id.into());
            }
        })
    });
    c.on(1);
    c.keys("s");
    c.view.update_in(c.vcx, |v, win, cx| v.run("fini.undone", None, win, cx));
    c.settle();
    let of = |c: &Commands, id: &str| c.w.mock("a").labels_of(id);
    assert!(["STARRED", "INBOX"].iter().all(|l| of(&c, "one-m").contains(*l)), "{:?}", of(&c, "one-m"));
    for id in ["trash-m", "spam-m"] {
        assert!(!["STARRED", "INBOX"].iter().any(|l| of(&c, id).contains(*l)), "{id}: {:?}", of(&c, id));
    }
    let k = fini_triage::ThreadKey { account: AccountId::new("a"), thread: ThreadId::new("one") };
    let ids: Vec<MessageId> = c.w.integ.hub.triage.lock().unwrap().inbox.thread_messages(&k).iter().map(|m| m.id.clone()).collect();
    assert_eq!(ids, [MessageId::new("one-m")]);
}

/// A conversation that is wholly in the Trash is taken in as it is.
#[gpui::test]
fn src_11_commands_work_on_a_result_in_the_trash(cx: &mut TestAppContext) {
    let mut c = commands_with(cx, |w| w.mock("a").with(|s| s.messages.get_mut("one-m").unwrap().labels = ["TRASH".to_string()].into_iter().collect()));
    c.on(1);
    c.keys("s");
    c.view.update_in(c.vcx, |v, win, cx| v.run("fini.undone", None, win, cx));
    c.settle();
    assert!(c.known("one"));
    let now = c.w.mock("a").labels_of("one-m");
    assert!(["STARRED", "INBOX"].iter().all(|l| now.contains(*l)) && !now.contains("TRASH"), "{now:?}");
    assert!(!c.said().iter().any(|s| s == NOT_LOADED), "{:?}", c.said());
}

/// With no window open a command waits, and runs in the next one.
#[gpui::test]
fn src_11_a_command_waits_for_the_next_window(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    c.keys("e");
    let shared = c.view.read_with(c.vcx, |v, _| v.model.shared.clone());
    c.vcx.update(|w, _| w.remove_window());
    (0..5).for_each(|_| {
        c.window();
        c.pass();
    });
    assert!(!shared.borrow().when_here.is_empty() && !c.known("one"));
    let s = shared.clone();
    let next = c.vcx.cx.add_window(move |window, cx| MainView::new(WindowModel::new(s, WindowKind::Viewer), None, window, cx));
    c.view = next.root(&mut c.vcx.cx).unwrap();
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true, false, true]);
}

/// Labels changed elsewhere while the conversation was on its way are asked for.
#[gpui::test]
fn src_11_a_label_changed_elsewhere_meanwhile_arrives(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    // Gmail's answer for the conversation is from before this, and no history says it.
    c.w.mock("a").with(|s| s.messages.get_mut("one-m").unwrap().labels.remove("UNREAD"));
    c.keys("s");
    c.settle();
    c.until("the label", |c| !c.w.integ.hub.triage.lock().unwrap().inbox.message(&fini_triage::MessageKey { account: AccountId::new("a"), message: MessageId::new("one-m") }).unwrap().is_unread());
    assert_eq!(c.at_gmail("STARRED"), [false, true, false]);
}

/// The change and its row are in the store before the outbox has it (D242).
#[gpui::test]
fn src_11_a_change_to_a_result_is_kept_by_a_quit(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    c.keys("e");
    let waits = |c: &mut Commands| c.view.read_with(c.vcx, |v, _| !v.model.shared.borrow().when_here.is_empty());
    let until = Instant::now() + Duration::from_secs(15);
    while c.w.integ.hub.taking.lock().unwrap().is_empty() {
        assert!(Instant::now() < until);
        c.pass();
        std::thread::sleep(Duration::from_millis(5));
    }
    // The window alone: no pass hands it over.
    while waits(&mut c) {
        assert!(Instant::now() < until);
        c.window();
    }
    assert!(c.w.integ.hub.finish_waiting(Instant::now() + Duration::from_secs(5)));
    let (store, a) = (c.w.stores["a"].clone(), AccountId::new("a"));
    assert!(fini_sync::SyncStore::message(&*store, &a, "one-m").unwrap().is_some());
    let list = fini_sync::SyncStore::saved_state(&*store, &a, "triage.waiting").unwrap().expect("a list");
    assert!(String::from_utf8(list).unwrap().contains("one-m"));
}

#[gpui::test]
fn src_11_a_local_only_account_gets_no_fini_label_from_a_result(cx: &mut TestAppContext) {
    let mut c = commands_with(cx, |w| w.integ.hub.triage.lock().unwrap().inbox.account_mut(&AccountId::new("a")).unwrap().account.state_storage = fini_core::StateStorage::LocalOnly);
    c.w.mock("a").clear_requests();
    c.on(1);
    c.view.update_in(c.vcx, |v, win, cx| v.run("fini.classify.marketing", None, win, cx));
    c.on(2);
    c.keys("e");
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true, true, false]);
    assert!(!c.w.mock("a").requests().iter().any(|r| r.body.contains("Fini/")));
    assert!(c.w.mock("a").labels_of("one-m").iter().all(|l| ["INBOX", "UNREAD"].contains(&l.as_str())));
}

/// A reply to "one" is written and sent with Send and Done.
fn send_and_done(c: &mut Commands) -> fini_app::compose::EngineRef {
    c.on(1);
    let t = ThreadId::new("one");
    wait(&c.view, c.vcx, "the result", |_| fini_app::reader::shared().borrow().remote.threads.contains_key(&t));
    c.keys("r");
    wait(&c.view, c.vcx, "the reply", |v| v.model.compose.is_some());
    let shared = c.view.read_with(c.vcx, |v, _| v.model.shared.clone());
    let eng = fini_app::compose::engine(&shared);
    // The reply waits for the source of what it answers.
    for _ in 0..3 {
        c.view.update(c.vcx, |v, _| v.model.run("fini.compose.tick"));
        integration::runtime::runtime().block_on(fini_app::compose::pump(&eng));
        fini_app::compose::fill_arrived(&shared, &eng);
    }
    c.vcx.simulate_input("Thanks");
    c.view.update_in(c.vcx, |v, win, cx| v.run("fini.send_and_done", None, win, cx));
    c.vcx.run_until_parked();
    assert_eq!(eng.borrow().sends.len(), 1, "in its hold at once: {:?}", c.said());
    eng
}

#[gpui::test]
fn src_11_send_and_done_on_a_result_that_never_synced_does_both(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    let eng = send_and_done(&mut c);
    let at_once = c.said();
    assert!(at_once.len() == 1 && at_once[0] != "Downloading…", "the countdown: {at_once:?}");
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true, false, true]);
    assert_eq!(eng.borrow().sends[0].done_thread.as_deref(), Some("one"));
    assert!(!c.said().iter().any(|s| s.contains("Done")), "the countdown stays: {:?}", c.said());
    // One undo takes both back.
    c.view.update_in(c.vcx, |v, win, cx| v.run("fini.undo", None, win, cx));
    c.settle();
    assert!(eng.borrow().sends.is_empty());
    assert_eq!(c.at_gmail("INBOX"), [true; 3]);
}

#[gpui::test]
fn src_11_undo_send_before_the_conversation_is_here_takes_the_done_too(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    let eng = send_and_done(&mut c);
    c.view.update_in(c.vcx, |v, win, cx| v.run("fini.undo_send", None, win, cx));
    assert!(eng.borrow().sends.is_empty());
    c.settle();
    (0..5).for_each(|_| c.window());
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true; 3]);
}

/// Taken out of the Outbox by hand before its conversation is here: no Done.
fn taken_out(cx: &mut TestAppContext, choice: &str) {
    let mut c = commands(cx);
    let eng = send_and_done(&mut c);
    let key = eng.borrow().sends[0].key.clone();
    eng.borrow_mut().outbox_action(&key, choice);
    assert!(eng.borrow().sends.is_empty());
    c.settle();
    (0..5).for_each(|_| c.window());
    c.settle();
    assert_eq!(c.at_gmail("INBOX"), [true; 3], "{choice}");
}

#[gpui::test]
fn src_11_a_message_edited_from_the_outbox_has_no_done(cx: &mut TestAppContext) {
    taken_out(cx, "edit");
}

#[gpui::test]
fn src_11_a_message_discarded_from_the_outbox_has_no_done(cx: &mut TestAppContext) {
    taken_out(cx, "discard");
}

#[gpui::test]
fn src_11_send_and_done_sends_when_the_conversation_can_not_be_had(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    let t = ThreadId::new("one");
    wait(&c.view, c.vcx, "the result", |_| fini_app::reader::shared().borrow().remote.threads.contains_key(&t));
    c.fail("one", 500);
    let eng = send_and_done(&mut c);
    c.settle();
    let of_done: Vec<String> = c.said().into_iter().filter(|s| s == NOT_LOADED || s.contains("Done")).collect();
    assert_eq!(of_done, ["Fini couldn't mark the conversation you replied to as Done."], "once: {:?}", c.said());
    assert_eq!(eng.borrow().sends.len(), 1, "the message goes its way");
    assert_eq!(c.at_gmail("INBOX"), [true; 3]);
}

/// Taken back before it is known that the conversation can't be had: there is
/// no Done, so nothing is said of one.
#[gpui::test]
fn src_11_undo_send_says_nothing_of_a_done(cx: &mut TestAppContext) {
    let mut c = commands(cx);
    c.on(1);
    let t = ThreadId::new("one");
    wait(&c.view, c.vcx, "the result", |_| fini_app::reader::shared().borrow().remote.threads.contains_key(&t));
    c.fail("one", 500);
    let eng = send_and_done(&mut c);
    c.view.update_in(c.vcx, |v, win, cx| v.run("fini.undo_send", None, win, cx));
    assert!(eng.borrow().sends.is_empty());
    c.settle();
    (0..5).for_each(|_| c.window());
    c.settle();
    assert!(!c.said().iter().any(|s| s.contains("Done")), "{:?}", c.said());
}

// ---- Move to Inbox out of Trash and Spam (D248) --------------------------

/// A synced conversation of two, "old-m" and "new-m", with these labels at Gmail
/// by now, and a window on `view`.
fn moved_elsewhere<'a>(cx: &'a mut TestAppContext, old: &[&str], new: &[&str], view: View) -> Commands<'a> {
    let mut w = World::new(&["a"]);
    integration::runtime::install(w.integ.hub.clone());
    w.mock("a").with(|s| {
        for (id, date) in [("old-m", 1_000), ("new-m", 5_000)] {
            s.messages.insert(id.into(), message(id, "conv", date, &["INBOX"]));
        }
    });
    let rt = integration::runtime::runtime();
    (0..5).for_each(|i| rt.block_on(w.integ.tick(i)));
    w.mock("a").with(|s| {
        for (id, labels) in [("old-m", old), ("new-m", new)] {
            let add: Vec<String> = labels.iter().map(|l| l.to_string()).collect();
            let remove: Vec<String> = Some("INBOX").filter(|l| !labels.contains(l)).map(Into::into).into_iter().collect();
            s.modify(id, &add, &remove);
        }
    });
    w.integ.hub.request(integration::Cmd::PollNow);
    (5..9).for_each(|i| rt.block_on(w.integ.tick(i)));
    let (v, vcx) = open(cx, Rc::new(w.backend()));
    let shared = v.read_with(vcx, |v, _| v.model.shared.clone());
    integration::mirror::mirror_shared(&w.integ.hub, &shared);
    let mut c = Commands { w, view: v, vcx, at: 20 };
    c.view.update(c.vcx, |v, _| v.model.go(view));
    c.on(0);
    c
}

/// What `cmd` makes of the two, and then its undo. The labels Fini sorts by are left out.
fn moved_back(c: &mut Commands) -> [Vec<String>; 2] {
    let at_gmail = |c: &Commands| ["old-m", "new-m"].map(|id| c.w.mock("a").labels_of(id).into_iter().filter(|l| ["INBOX", "SPAM", "TRASH"].contains(&l.as_str())).collect::<Vec<_>>());
    let send = |c: &mut Commands, cmd: &str| {
        c.view.update_in(c.vcx, |v, win, cx| v.run(cmd, None, win, cx));
        c.w.integ.hub.request(integration::Cmd::PollNow);
        (0..4).for_each(|_| c.pass());
    };
    let before = at_gmail(c);
    send(c, "fini.undone");
    let after = at_gmail(c);
    send(c, "fini.undo");
    assert_eq!(at_gmail(c), before, "undone");
    after
}

fn folder(name: &str) -> View {
    View::Folder { account: AccountId::new("a"), folder: name.into() }
}

#[gpui::test]
fn tri_24_move_to_inbox_takes_a_conversation_out_of_the_trash(cx: &mut TestAppContext) {
    let mut c = moved_elsewhere(cx, &["TRASH"], &["TRASH", "SPAM"], View::AllMail);
    assert_eq!(moved_back(&mut c), [["INBOX"], ["INBOX"]]);
}

#[gpui::test]
fn tri_24_move_to_inbox_leaves_a_deleted_message_of_a_conversation_there(cx: &mut TestAppContext) {
    let mut c = moved_elsewhere(cx, &[], &["TRASH"], View::AllMail);
    assert_eq!(moved_back(&mut c), [["INBOX"], ["TRASH"]]);
}

#[gpui::test]
fn tri_24_move_to_inbox_in_the_trash_brings_back_what_is_there(cx: &mut TestAppContext) {
    let mut c = moved_elsewhere(cx, &["INBOX"], &["TRASH"], folder("Trash"));
    assert!(!c.view.read_with(c.vcx, |v, _| v.model.menu_state().selection_in_inbox), "the menu item is on");
    assert_eq!(moved_back(&mut c), [["INBOX"], ["INBOX"]]);
}

#[gpui::test]
fn tri_24_move_to_inbox_in_spam_brings_back_what_is_there(cx: &mut TestAppContext) {
    let mut c = moved_elsewhere(cx, &["TRASH"], &["SPAM"], folder("Spam"));
    assert_eq!(moved_back(&mut c), [["TRASH"], ["INBOX"]]);
}

/// Move to Trash and then `back`, both waiting on this Mac: sent in one go, in order.
fn out_of_the_trash_at_once(cx: &mut TestAppContext, back: &str) {
    let mut c = moved_elsewhere(cx, &["INBOX"], &["INBOX"], View::AllMail);
    c.w.mock("a").clear_requests();
    for cmd in ["fini.trash", back] {
        c.on(0);
        c.view.update_in(c.vcx, |v, win, cx| v.run(cmd, None, win, cx));
    }
    let sent = |c: &Commands, verb: &str| c.w.mock("a").requests().iter().filter(|r| r.method == "POST" && r.path.ends_with(verb)).count();
    let all = |c: &Commands| ["/trash", "/untrash"].map(|v| sent(c, v));
    assert_eq!(all(&c), [0, 0], "both wait");
    c.w.integ.hub.request(integration::Cmd::PollNow);
    c.until("both to be sent", |c| all(c) == [2, 2]);
    for _ in 0..3 {
        c.w.integ.hub.request(integration::Cmd::PollNow);
        c.pass();
    }
    assert_eq!(all(&c), [2, 2], "each once");
    for id in ["old-m", "new-m"] {
        let now = c.w.mock("a").labels_of(id);
        assert!(now.contains("INBOX") && !now.contains("TRASH"), "{id}: {now:?}");
    }
}

#[gpui::test]
fn tri_24_trash_then_move_to_inbox_sent_at_once_ends_in_the_inbox(cx: &mut TestAppContext) {
    out_of_the_trash_at_once(cx, "fini.undone");
}

#[gpui::test]
fn tri_24_trash_then_undo_sent_at_once_ends_in_the_inbox(cx: &mut TestAppContext) {
    out_of_the_trash_at_once(cx, "fini.undo");
}

// ---- What is in Trash or Spam doesn't count (D249) -----------------------

/// A conversation of "old-m" from Old and the newer, unread "new-m" from New, with
/// these labels at Gmail by now. The window is on `view`, its only row chosen.
fn two_people<'a>(cx: &'a mut TestAppContext, old: &[&str], new: &[&str], view: View) -> Commands<'a> {
    let mail = |id: &str, name: &str, date: i64, labels: &[&str]| {
        let mut m = message(id, "conv", date, labels);
        m.raw = format!("From: {name} <{}@example.com>\r\nTo: pat@a.example\r\nSubject: From {name}\r\nMessage-ID: <{id}@example.com>\r\nDate: Mon, 4 Mar 2019 09:00:00 +0000\r\n\r\ntext\r\n", name.to_lowercase()).into_bytes();
        m.snippet = format!("text of {id}");
        m
    };
    let mut w = World::new(&["a"]);
    integration::runtime::install(w.integ.hub.clone());
    w.mock("a").with(|s| {
        s.messages.insert("old-m".into(), mail("old-m", "Old", 1_000, &["INBOX"]));
        s.messages.insert("new-m".into(), mail("new-m", "New", 5_000, &["INBOX", "UNREAD"]));
    });
    let rt = integration::runtime::runtime();
    (0..5).for_each(|i| rt.block_on(w.integ.tick(i)));
    w.mock("a").with(|s| {
        for (id, labels) in [("old-m", old), ("new-m", new)] {
            let add: Vec<String> = labels.iter().map(|l| l.to_string()).collect();
            let remove: Vec<String> = ["INBOX", "UNREAD"].into_iter().filter(|l| !labels.contains(l)).map(Into::into).collect();
            s.modify(id, &add, &remove);
        }
    });
    w.integ.hub.request(integration::Cmd::PollNow);
    (5..9).for_each(|i| rt.block_on(w.integ.tick(i)));
    let (v, vcx) = open(cx, Rc::new(w.backend()));
    let shared = v.read_with(vcx, |v, _| v.model.shared.clone());
    integration::mirror::mirror_shared(&w.integ.hub, &shared);
    let mut c = Commands { w, view: v, vcx, at: 20 };
    c.view.update(c.vcx, |v, _| v.model.go(view));
    assert_eq!(c.view.read_with(c.vcx, |v, _| v.model.rows().len()), 1, "listed");
    c.on(0);
    c
}

impl Commands<'_> {
    /// `cmd`, and what the two have at Gmail then; Fini's own labels are left out.
    fn sent(&mut self, cmd: &str) -> [Vec<String>; 2] {
        self.view.update_in(self.vcx, |v, win, cx| v.run(cmd, None, win, cx));
        self.w.integ.hub.request(integration::Cmd::PollNow);
        (0..4).for_each(|_| self.pass());
        self.two()
    }

    fn two(&self) -> [Vec<String>; 2] {
        let known = ["INBOX", "SPAM", "STARRED", "TRASH", "UNREAD"];
        ["old-m", "new-m"].map(|id| self.w.mock("a").labels_of(id).into_iter().filter(|l| known.contains(&l.as_str())).collect())
    }

    /// The name on the row, and whether it is unread.
    fn row(&self) -> (String, bool) {
        self.view.read_with(self.vcx, |v, _| match fini_app::inbox::present::lines(&v.model).pop() {
            Some(fini_app::inbox::present::Line::Row(r)) => (r.sender, r.unread),
            l => panic!("{l:?}"),
        })
    }

    /// The message in focus in the reader, and which are open.
    fn reader(&mut self) -> (String, Vec<bool>) {
        (0..3).for_each(|_| self.window());
        let states = fini_app::reader::states();
        let s = states.iter().find(|s| !s.borrow().cards.is_empty()).expect("the reader shows it").borrow();
        (s.cards[s.focus].id.to_string(), s.cards.iter().map(|k| k.state == fini_render::thread::CardState::Expanded).collect())
    }

    fn badge(&self) -> usize {
        let t = self.w.integ.hub.triage.lock().unwrap();
        t.inbox.sidebar_counts(&fini_triage::AccountFilter::All).accounts.iter().map(|(_, n)| *n as usize).sum()
    }

    /// Whom each of Reply, Reply all and Forward is about: the source's sender.
    fn answers(&mut self) -> Vec<String> {
        let shared = self.view.read_with(self.vcx, |v, _| v.model.shared.clone());
        ["fini.reply", "fini.reply_all", "fini.forward"].map(|cmd| {
            self.view.update_in(self.vcx, |v, win, cx| v.run(cmd, None, win, cx));
            self.window();
            let eng = fini_app::compose::engine(&shared);
            let said = eng.borrow().composers.values().map(|k| format!("{:?}{:?} {}", k.to, k.cc, k.subject)).collect::<String>();
            self.keys("escape");
            self.window();
            eng.borrow_mut().composers.clear();
            eng.borrow_mut().parked.clear();
            ["old", "new"].into_iter().filter(|a| said.to_lowercase().contains(a)).collect::<Vec<_>>().join("+")
        }).to_vec()
    }
}

#[gpui::test]
fn tri_24_a_deleted_message_is_not_what_a_conversation_shows(cx: &mut TestAppContext) {
    let mut c = two_people(cx, &["INBOX"], &["TRASH", "UNREAD"], View::AllMail);
    assert_eq!(c.row(), ("Old".into(), false));
    assert_eq!(c.badge(), 0);
    assert_eq!(c.view.read_with(c.vcx, |v, _| v.model.shared.borrow().mailbox.unread_in(&View::AllMail, &[])), 0);
    c.view.update(c.vcx, |v, _| assert!(v.model.open_thread(&ThreadId::new("conv")), "as a notification does"));
    assert_eq!(c.reader(), ("old-m".into(), vec![true, false]));
    c.sent("fini.next_message");
    assert_eq!(c.reader().0, "new-m", "it can still be reached");
}

#[gpui::test]
fn tri_24_in_the_trash_a_conversation_shows_what_is_there(cx: &mut TestAppContext) {
    let mut c = two_people(cx, &["INBOX"], &["TRASH"], folder("Trash"));
    assert_eq!(c.row().0, "New");
    let copied = c.view.update(c.vcx, |v, _| fini_app::views::main::copy::senders(&mut v.model, &[ThreadId::new("conv")]));
    assert_eq!(copied, ["new@example.com"]);
    c.view.update(c.vcx, |v, _| v.model.focus = fini_app::views::main::model::Pane::Reader);
    assert_eq!(c.reader(), ("new-m".into(), vec![false, true]));
}

#[gpui::test]
fn tri_24_an_answer_is_to_the_mail_that_counts(cx: &mut TestAppContext) {
    let mut c = two_people(cx, &["INBOX"], &["SPAM"], View::AllMail);
    assert_eq!(c.answers(), ["old"; 3]);
}

#[gpui::test]
fn tri_24_an_answer_in_spam_is_to_the_mail_there(cx: &mut TestAppContext) {
    let mut c = two_people(cx, &["INBOX"], &["SPAM"], folder("Spam"));
    assert_eq!(c.answers(), ["new"; 3]);
}

/// Whom Block and then Allow decide about, in `view`.
fn decided(cx: &mut TestAppContext, view: View, who: &str) {
    let mut c = two_people(cx, &["INBOX"], &["SPAM"], view);
    for (cmd, blocked) in [("fini.screener.block", true), ("fini.screener.allow", false)] {
        c.on(0);
        c.sent(cmd);
        let t = c.w.integ.hub.triage.lock().unwrap();
        let of = |a: &str| t.screener.account(&AccountId::new("a")).and_then(|s| s.decision(&fini_rules::SenderKey::Address(a.into())));
        let other = if who == "old@example.com" { "new@example.com" } else { "old@example.com" };
        assert_eq!(of(who).map(|d| d == fini_triage::screener::Decision::Out), Some(blocked), "{cmd}");
        assert_eq!(of(other), None, "{cmd}: not the other");
    }
}

#[gpui::test]
fn tri_24_a_decision_is_about_the_sender_that_counts(cx: &mut TestAppContext) {
    decided(cx, View::AllMail, "old@example.com");
}

#[gpui::test]
fn tri_24_a_decision_in_spam_is_about_the_sender_there(cx: &mut TestAppContext) {
    decided(cx, folder("Spam"), "new@example.com");
}

#[gpui::test]
fn tri_24_done_takes_inbox_off_a_deleted_message_too(cx: &mut TestAppContext) {
    let mut c = two_people(cx, &["INBOX"], &["INBOX", "TRASH"], View::AllMail);
    let before = c.two();
    assert_eq!(c.sent("fini.done"), [vec![], vec!["TRASH".to_string()]]);
    assert_eq!(c.sent("fini.undo"), before);
}

#[gpui::test]
fn tri_24_star_and_unread_go_on_what_counts_and_come_off_all(cx: &mut TestAppContext) {
    let mut c = two_people(cx, &["INBOX"], &["STARRED", "TRASH", "UNREAD"], View::AllMail);
    c.reader();
    assert_eq!(c.sent("fini.toggle_read"), [vec!["INBOX", "UNREAD"], vec!["STARRED", "TRASH", "UNREAD"]]);
    assert!(c.row().1);
    assert_eq!(c.sent("fini.toggle_read"), [vec!["INBOX"], vec!["STARRED", "TRASH"]], "read, all of it");
    assert_eq!(c.sent("fini.undo"), [vec!["INBOX", "UNREAD"], vec!["STARRED", "TRASH", "UNREAD"]]);
    assert_eq!(c.sent("fini.star"), [vec!["INBOX", "UNREAD"], vec!["TRASH", "UNREAD"]], "unstarred");
    assert_eq!(c.sent("fini.star"), [vec!["INBOX", "STARRED", "UNREAD"], vec!["TRASH", "UNREAD"]]);
}

/// The row, and what Reply takes, of a result that isn't on this Mac.
#[gpui::test]
fn src_11_a_deleted_message_is_not_what_a_result_shows(cx: &mut TestAppContext) {
    let mut c = commands_with(cx, |w| {
        w.mock("a").with(|s| {
            s.messages.insert("one-t".into(), message("one-t", "one", 9_000, &["TRASH"]));
            s.unlisted.insert("one-t".into());
        });
    });
    // `commands_with` has seen it in its place by the older message's date.
    c.on(1);
    let shared = c.view.read_with(c.vcx, |v, _| v.model.shared.clone());
    c.until("the conversation", |_| fini_app::reader::fetched(&shared, &ThreadId::new("one")).is_some());
    assert_eq!(fini_app::reader::fetched(&shared, &ThreadId::new("one")).unwrap().id, MessageId::new("one-m"));
}

/// Both labels on the whole conversation: listed in the inbox, and Move to Inbox takes it out of Trash.
#[gpui::test]
fn tri_24_a_deleted_conversation_with_inbox_is_listed_and_can_be_taken_out(cx: &mut TestAppContext) {
    let mut c = two_people(cx, &["INBOX", "TRASH"], &["INBOX", "TRASH"], View::AllMail);
    let list = |c: &Commands| c.view.read_with(c.vcx, |v, _| {
        let s = v.model.shared.borrow();
        [View::Inbox, View::Other].iter().any(|l| s.mailbox.belongs(l, &ThreadId::new("conv")))
    });
    let off = |c: &Commands| c.view.read_with(c.vcx, |v, _| v.model.menu_state().selection_in_inbox);
    assert!(list(&c) && !off(&c), "listed, and the menu item is on");
    assert_eq!(c.sent("fini.undone"), [["INBOX"], ["INBOX"]]);
    assert!(list(&c) && off(&c));
}

/// A deleted message with INBOX keeps a conversation neither in the inbox nor on the badge.
#[gpui::test]
fn tri_24_a_deleted_message_keeps_nothing_in_the_inbox(cx: &mut TestAppContext) {
    let c = two_people(cx, &["UNREAD"], &["INBOX", "TRASH", "UNREAD"], View::AllMail);
    c.view.read_with(c.vcx, |v, _| {
        let s = v.model.shared.borrow();
        let id = ThreadId::new("conv");
        assert!(!s.mailbox.in_inbox(&id) && s.mailbox.class(&id).is_none());
        assert!(![View::Inbox, View::Other, View::Screener].iter().any(|l| s.mailbox.belongs(l, &id)));
    });
    assert_eq!(c.badge(), 0);
}
