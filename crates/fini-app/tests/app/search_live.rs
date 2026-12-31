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
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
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
}

impl World {
    fn new(ids: &[&str]) -> World {
        let rt = integration::runtime::runtime();
        let mut integ = Integration::new(Triage::with_defaults());
        let mut mocks = BTreeMap::new();
        for id in ids {
            let mock = rt.block_on(MockGmail::start_empty());
            let (provider, auth, _secrets) = google_account_on_mock(&mock, *id, &format!("pat@{id}.example"));
            let mut a = Account::new(AccountId::new(*id), format!("pat@{id}.example"), ProviderKind::Gmail, Ownership::Mine);
            a.display_name = id.to_uppercase();
            a.screener_on = false;
            integ.add_account(AccountInfo::new(a, &id.to_uppercase(), "account.1"), provider, Arc::new(MemorySyncStore::new()), auth, ManualClock::new(0));
            mocks.insert(id.to_string(), mock);
        }
        World { integ, mocks }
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
