//! Search (SRC, 07) against the local mock Gmail server (127.0.0.1:0), one
//! mock per account. Every provider request goes over HTTP to the mock, and
//! its request log is what the acceptance lines read. No network.

use async_trait::async_trait;
use fini_app::search::engine::{Engine, LocalData, NoLocal};
use fini_app::search::local::{self, Doc};
use fini_app::search::merge::Merge;
use fini_app::search::operators::{self, Vocabulary};
use fini_app::search::plan::SearchAccount;
use fini_app::search::query;
use fini_app::search::saved::{Count, SavedSearches, Trigger};
use fini_app::search::source::{Hit, Page, SearchError, SearchSource};
use fini_app::search::source::ProviderSource;
use fini_app::areas::Area;
use fini_app::search::{self as search, SearchArea};
use fini_app::keymap::{Keymap, Platform, Preset, Stroke};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::View;
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_core::account::StateStorage;
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::label::Label;
use fini_sync::test_support::{google_account_on_mock, MockGmail};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DAY: i64 = 86_400_000;

struct Acct {
    mock: Arc<MockGmail>,
    account: SearchAccount,
    source: Arc<dyn SearchSource>,
}

async fn acct(id: &str, name: &str, address: &str, storage: StateStorage, aliases: &[&str]) -> Acct {
    let mock = MockGmail::start_empty().await;
    let (provider, _auth, _secrets) = google_account_on_mock(&mock, id, address);
    let account = SearchAccount {
        id: AccountId::new(id),
        name: name.into(),
        words: vec![],
        address: address.into(),
        storage,
        aliases: aliases.iter().map(|s| s.to_string()).collect(),
    };
    Acct { source: Arc::new(ProviderSource::new(AccountId::new(id), provider)), mock, account }
}

async fn on_account(id: &str) -> Acct {
    acct(id, id, &format!("pat@{id}.example"), StateStorage::OnAccount, &[]).await
}

fn engine(accts: &[&Acct], local: Arc<dyn LocalData>) -> Engine {
    Engine { accounts: accts.iter().map(|a| (a.account.clone(), a.source.clone())).collect(), local }
}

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

/// The decoded query parameters of every `threads.list` request.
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

fn api_requests(mock: &MockGmail) -> Vec<String> {
    mock.requests().into_iter().filter(|r| r.path.starts_with("/gmail/")).map(|r| format!("{}?{}", r.path, r.query)).collect()
}

/// A test proxy that delays an account's first answer.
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

fn delayed(a: &Acct, secs: u64) -> Arc<dyn SearchSource> {
    Arc::new(Delayed { inner: a.source.clone(), delay: Duration::from_secs(secs), done: AtomicBool::new(false) })
}

/// The store and audit log, seeded.
#[derive(Default)]
struct Seeded {
    class: Vec<(AccountId, MailClass, Hit)>,
    audit: Vec<(AccountId, String, String)>,
    synced: Vec<(i64, Hit, Doc)>,
}

impl LocalData for Seeded {
    fn class_messages(&self, a: &AccountId, c: MailClass) -> Vec<Hit> {
        self.class.iter().filter(|(x, y, _)| x == a && *y == c).map(|(_, _, h)| h.clone()).collect()
    }
    fn audit_ids(&self, a: &AccountId, client: &str) -> Vec<String> {
        self.audit.iter().filter(|(x, c, _)| x == a && c == client).map(|(_, _, m)| m.clone()).collect()
    }
    fn synced_since(&self, since: i64) -> Vec<(Hit, Doc)> {
        self.synced.iter().filter(|(at, _, _)| *at >= since).map(|(_, h, d)| (h.clone(), d.clone())).collect()
    }
}

fn hit(account: &str, thread: &str, date: i64, subject: &str) -> Hit {
    Hit {
        account: AccountId::new(account),
        thread: ThreadId::new(thread),
        message: MessageId::new(format!("{thread}-m")),
        date_ms: date,
        subject: subject.into(),
        from: "s@example.com".into(),
        snippet: subject.into(),
    }
}

async fn run(e: &Engine, q: &str) -> Merge {
    let mut s = e.start(q, 0).unwrap().unwrap();
    s.run(|_| {}).await;
    s.merge
}

// ---- REQ-SRC-02 ---------------------------------------------------------

#[tokio::test]
async fn src_02_query_fans_out_to_every_account_and_merges_by_date() {
    let (a, b, c) = (on_account("a").await, on_account("b").await, on_account("c").await);
    serve(&a.mock, &[vec![("ta".into(), 2_000, "fini-test A".into())]]);
    serve(&b.mock, &[vec![("tb".into(), 3_000, "fini-test B".into())]]);
    serve(&c.mock, &[vec![("tc".into(), 1_000, "fini-test C".into())]]);
    let e = engine(&[&a, &b, &c], Arc::new(NoLocal));
    let shown = run(&e, "subject:fini-test").await.shown();
    assert_eq!(shown.iter().map(|h| h.date_ms).collect::<Vec<_>>(), vec![3_000, 2_000, 1_000], "date order");
    let markers: BTreeSet<_> = shown.iter().map(|h| h.account.clone()).collect();
    assert_eq!(markers.len(), 3, "three different account markers");
    for x in [&a, &b, &c] {
        assert_eq!(qs(&x.mock), vec!["subject:fini-test".to_string()], "every account asked once");
    }
}

// ---- REQ-SRC-03 / REQ-SRC-22 --------------------------------------------

#[tokio::test]
async fn src_03_q_is_reserialised_with_only_the_documented_rewrites() {
    let dev = acct("dev", "deverge", "pat@deverge.example", StateStorage::OnAccount, &[]).await;
    let me = acct("me", "personal", "pat@personal.example", StateStorage::OnAccount, &["pat@alias.example"]).await;
    serve(&dev.mock, &[vec![]]);
    let e = engine(&[&dev, &me], Arc::new(NoLocal));
    run(&e, "from:xero.com has:attachment newer_than:30d account:deverge").await;
    assert_eq!(qs(&dev.mock), vec!["from:xero.com has:attachment newer_than:30d"]);
    assert!(api_requests(&me.mock).is_empty(), "sent only to the Deverge account");

    let e = engine(&[&me], Arc::new(NoLocal));
    serve(&me.mock, &[vec![]]);
    run(&e, "from:me class:critical").await;
    assert_eq!(qs(&me.mock), vec!["from:(me OR pat@alias.example) {label:fini-critical label:fini-class-critical}"]);

    // Otherwise identical to what was typed.
    for typed in [
        "\"quarterly report\" -is:read",
        "{from:a@x.example from:b@x.example} subject:invoice",
        "(invoice OR receipt) larger:1M filename:pdf",
        "subject:invoice AROUND 3 overdue",
        "from:(alice OR bob) -label:Receipts in:anywhere",
    ] {
        let n = query::parse(typed).unwrap().unwrap();
        assert_eq!(n.to_string(), typed);
    }
}

// ---- REQ-SRC-04 ---------------------------------------------------------

#[tokio::test]
async fn src_04_account_agent_and_class_are_never_sent_as_typed() {
    // class: alone on an "On this account" account.
    let mine = on_account("mine").await;
    serve(&mine.mock, &[vec![("t1".into(), 5, "critical one".into())]]);
    let e = engine(&[&mine], Arc::new(NoLocal));
    let m = run(&e, "class:critical").await;
    assert_eq!(qs(&mine.mock), vec!["{label:fini-critical label:fini-class-critical}"]);
    assert_eq!(m.shown().len(), 1);

    // agent:bob alone: no q, only messages.get for bob's audit entries.
    let mine = on_account("mine").await;
    for id in ["m1", "m2"] {
        let body = serde_json::json!({"id": id, "threadId": format!("t-{id}"), "snippet": "s", "internalDate": "10",
            "payload": {"headers": [{"name": "Subject", "value": format!("bob {id}")}]}});
        mine.mock.script(Some("GET"), &format!("/messages/{id}"), 200, &body.to_string(), None, 1);
    }
    let audit = Seeded { audit: vec![(AccountId::new("mine"), "bob".into(), "m1".into()), (AccountId::new("mine"), "bob".into(), "m2".into())], ..Default::default() };
    let e = engine(&[&mine], Arc::new(audit));
    let m = run(&e, "agent:bob").await;
    let reqs = api_requests(&mine.mock);
    assert!(qs(&mine.mock).is_empty(), "no q at all: {reqs:?}");
    assert_eq!(reqs.len(), 2);
    assert!(reqs.iter().all(|r| r.contains("/messages/m1?") || r.contains("/messages/m2?")), "{reqs:?}");
    let ids: BTreeSet<_> = m.shown().iter().map(|h| h.message.to_string()).collect();
    assert_eq!(ids, ["m1".to_string(), "m2".to_string()].into(), "results match the seeded audit log");

    // Local-only client Workspace: class: comes from the store.
    let client = acct("client", "client", "pat@client.example", StateStorage::LocalOnly, &[]).await;
    let store = Arc::new(Seeded {
        class: vec![(AccountId::new("client"), MailClass::Critical, hit("client", "tc", 50, "the critical one"))],
        ..Default::default()
    });
    let e = engine(&[&client], store.clone());
    let m = run(&e, "class:critical").await;
    assert_eq!(m.shown().iter().map(|h| h.thread.to_string()).collect::<Vec<_>>(), vec!["tc"]);
    assert!(api_requests(&client.mock).is_empty(), "no request at all to a Local-only account for class: alone");

    serve(&client.mock, &[vec![("tc".into(), 50, "invoice critical".into()), ("tx".into(), 40, "invoice other".into())]]);
    let m = run(&e, "class:critical invoice").await;
    assert_eq!(qs(&client.mock), vec!["invoice"], "the class term is never sent");
    assert_eq!(m.shown().iter().map(|h| h.thread.to_string()).collect::<Vec<_>>(), vec!["tc"], "only the critical message");

    // No request log line names any of the three operators.
    for x in [&mine, &client] {
        for r in api_requests(&x.mock) {
            let r = r.to_lowercase();
            assert!(!r.contains("account%3a") && !r.contains("agent%3a") && !r.contains("class%3a"), "{r}");
        }
    }
}

// ---- REQ-SRC-05 ---------------------------------------------------------

#[tokio::test]
async fn src_05_failing_account_shows_error_chip_others_display() {
    let (a, b) = (on_account("good").await, on_account("revoked").await);
    serve(&a.mock, &[vec![("ta".into(), 10, "hello".into())]]);
    serve(&b.mock, &[vec![("tb".into(), 20, "hello".into())]]);
    b.mock.revoke_grant();
    let e = engine(&[&a, &b], Arc::new(NoLocal));
    let m = run(&e, "hello").await;
    assert_eq!(m.shown().iter().map(|h| h.thread.to_string()).collect::<Vec<_>>(), vec!["ta"], "the other account's results show");

    let mut w = window(Builder::default().account("good", "Good", "pat@good.example").account("revoked", "Revoked", "pat@revoked.example").build());
    w.run("fini.search");
    w.edit(Some("hello"));
    w.run("fini.search.run");
    search::area(&mut w, |s, _| {
        s.account_names.insert("revoked".into(), "Revoked".into());
    });
    search::deliver(&mut w, "hello", &m);
    let chips = search::area(&mut w, |s, _| s.chips("hello")).unwrap();
    let err = chips.iter().find(|c| c.error).expect("an error chip");
    assert!(err.text.starts_with("Revoked: Sign-in failed"), "names the auth failure: {}", err.text);
    assert_eq!(err.retry.as_deref(), Some("revoked"), "with a retry action");
    assert!(chips.iter().any(|c| !c.error && c.account == "good"));
    w.run_arg("fini.search.retry", Some("revoked"));
    assert_eq!(search::area(&mut w, |s, _| s.retries.clone()).unwrap(), vec![("hello".to_string(), "revoked".to_string())]);
}

// ---- REQ-SRC-06 ---------------------------------------------------------

#[tokio::test]
async fn src_06_results_stream_without_waiting_for_the_slowest() {
    let (a, b, slow) = (on_account("a").await, on_account("b").await, on_account("slow").await);
    serve(&a.mock, &[vec![("ta".into(), 30, "x".into())]]);
    serve(&b.mock, &[vec![("tb".into(), 20, "x".into())]]);
    serve(&slow.mock, &[vec![("ts".into(), 10, "x".into())]]);
    let e = Engine {
        accounts: vec![(a.account.clone(), a.source.clone()), (b.account.clone(), b.source.clone()), (slow.account.clone(), delayed(&slow, 3))],
        local: Arc::new(NoLocal),
    };
    let t0 = Instant::now();
    let mut seen: Vec<(Duration, usize, bool)> = vec![];
    let mut s = e.start("x", 0).unwrap().unwrap();
    s.run(|m| seen.push((t0.elapsed(), m.shown().len(), m.accounts[&AccountId::new("slow")].pending))).await;
    let fast = seen.iter().find(|(_, n, _)| *n == 2).expect("the two fast accounts shown together");
    assert!(fast.0 < Duration::from_secs(1), "visible within 1 s: {:?}", fast.0);
    assert!(seen.iter().any(|(_, _, pending)| *pending), "the slow account is shown as loading");
    assert_eq!(s.merge.shown().len(), 3, "and its results join when they arrive");
    assert!(t0.elapsed() >= Duration::from_secs(3));
}

// ---- REQ-SRC-07 ---------------------------------------------------------

#[tokio::test]
async fn src_07_unparsable_query_is_not_sent_and_marks_the_position() {
    let a = on_account("a").await;
    let e = engine(&[&a], Arc::new(NoLocal));
    let err = e.start("from:(alice", 0).err().expect("parse error");
    assert_eq!(err.position, 5, "the unclosed parenthesis");
    assert!(api_requests(&a.mock).is_empty(), "no network request");

    let mut w = window(Builder::default().account("a", "A", "pat@a.example").thread("a", "t1", "x@y", "one", MailClass::Important, &[]).build());
    w.run("fini.search");
    w.edit(Some("from:(alice"));
    w.run("fini.search.run");
    let (pos, runs) = search::area(&mut w, |s, _| (s.error.as_ref().map(|e| e.position), s.runs.clone())).unwrap();
    assert_eq!(pos, Some(5));
    assert!(runs.is_empty(), "nothing handed to the engine");
    assert_eq!(w.view, View::Inbox);
    assert_eq!(w.focus, Pane::Search, "the box keeps focus to fix the query");
}

// ---- REQ-SRC-09 ---------------------------------------------------------

#[test]
fn src_09_autocomplete_offers_only_the_operator_file() {
    // The shipped file matches Google's operator list (07, Gmail Help 7190).
    let names: BTreeSet<_> = operators::operators().iter().filter(|o| !o.fini).map(|o| o.name.clone()).collect();
    let google: BTreeSet<String> = [
        "from", "to", "cc", "bcc", "subject", "label", "in", "is", "has", "filename", "larger", "smaller", "after", "before", "older_than",
        "newer_than", "list", "deliveredto", "rfc822msgid", "category",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(names, google);

    let mb = Builder::default()
        .account("me", "ME", "me@personal.example")
        .account("dev", "DEV", "pat@deverge.example")
        .thread("me", "t1", "pat", "hi", MailClass::Important, &[])
        .thread("dev", "t2", "patricia", "hi", MailClass::Important, &[])
        .thread("dev", "t3", "bob", "hi", MailClass::Important, &[])
        .build();
    let v = search::vocabulary(&mb);
    let texts = |q: &str, v: &Vocabulary| operators::suggest(q, v).into_iter().map(|s| s.text).collect::<Vec<_>>();
    assert!(texts("fr", &v).contains(&"from:".to_string()));
    assert_eq!(texts("has:", &v), vec!["attachment", "drive", "document", "spreadsheet", "presentation", "youtube"]);
    assert!(!texts("has:", &v).contains(&"pdf".to_string()));
    let pats = texts("from:pat", &v);
    assert!(pats.contains(&"pat@example.com".to_string()) && pats.contains(&"patricia@example.com".to_string()), "both accounts: {pats:?}");
    assert!(pats.iter().all(|p| p.contains("pat")));
    assert_eq!(texts("label:", &v), vec!["Receipts", "Travel"]);
    assert!(texts("account:", &v).contains(&"DEV".to_string()));
    assert!(operators::unsupported_value("has", "pdf").unwrap().contains("filename:pdf"));
}

// ---- REQ-SRC-10 ---------------------------------------------------------

fn window(mb: fini_app::state::mailbox::Mailbox) -> WindowModel {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let mut w = WindowModel::new(shared, WindowKind::Viewer);
    w.width = 1300.0;
    w
}

fn key(w: &mut WindowModel, k: &str) {
    w.key(Stroke::parse(k).unwrap(), Instant::now());
}

#[test]
fn src_10_recent_searches_listed_newest_first_and_rerun_by_arrow() {
    let mut w = window(Builder::default().account("a", "A", "pat@a.example").build());
    for q in ["first", "second", "third"] {
        w.search.clear();
        key(&mut w, "/");
        w.search.insert(q);
        key(&mut w, "enter");
    }
    w.search.clear();
    key(&mut w, "/");
    let recent = search::area(&mut w, |s, _| s.recent.clone()).unwrap();
    assert_eq!(recent, vec!["third", "second", "first"]);
    key(&mut w, "down");
    key(&mut w, "enter");
    assert_eq!(w.view, View::Search("second".into()), "the second is re-run");
    assert_eq!(search::area(&mut w, |s, _| s.runs.last().cloned()).unwrap().as_deref(), Some("second"));
    for i in 0..25 {
        search::area(&mut w, |s, w| {
            w.search.clear();
            w.search.insert(&format!("q{i}"));
            s.run(w, "fini.search.run", None);
        });
    }
    assert_eq!(search::area(&mut w, |s, _| s.recent.len()).unwrap(), 20, "last 20 only");
}

// ---- REQ-SRC-11 ---------------------------------------------------------

#[test]
fn src_11_result_list_takes_every_triage_key() {
    let mut b = Builder::default().account("a", "A", "pat@a.example");
    for i in 0..5 {
        b = b.thread("a", &format!("t{i}"), "x@y.example", &format!("report {i}"), MailClass::Important, &[]);
    }
    let mut w = window(b.build());
    key(&mut w, "/");
    w.edit(Some("quarterly"));
    key(&mut w, "enter");
    // Results the provider returned (subjects do not contain the query: the list is the engine's).
    let mut m = Merge::new([AccountId::new("a")]);
    m.page(&AccountId::new("a"), Page { hits: (0..4).map(|i| hit("a", &format!("t{i}"), 100 - i, "report")).collect(), next: None });
    search::deliver(&mut w, "quarterly", &m);
    assert_eq!(w.rows().len(), 4, "the list is the merged results");
    key(&mut w, "j");
    key(&mut w, "j");
    key(&mut w, "k");
    assert_eq!(w.focused_thread(), Some(ThreadId::new("t1")), "J and K move");
    key(&mut w, "s");
    assert!(w.shared.borrow().mailbox.is_starred(&ThreadId::new("t1")), "S stars");
    key(&mut w, "u");
    assert!(!w.shared.borrow().mailbox.is_starred(&ThreadId::new("t1")), "U is Undo, as in the inbox (09: `u` → fini.undo)");
    key(&mut w, "shift-u");
    assert!(!w.shared.borrow().mailbox.is_unread(&ThreadId::new("t1")), "Shift-U marks read");
    key(&mut w, "e");
    let mb = w.shared.borrow();
    assert!(!mb.mailbox.in_inbox(&ThreadId::new("t1")), "E is Done");
    let removed = mb.mailbox.queue.iter().chain(mb.mailbox.provider.applied.iter()).any(|(a, d)| a.as_str() == "a" && d.message == MessageId::new("t1-m1") && d.remove.contains(&Label::Inbox));
    assert!(removed, "E removes INBOX from the selected message on Gmail");
}

// ---- REQ-SRC-12 ---------------------------------------------------------

#[test]
fn src_12_matched_terms_highlight_in_snippet_and_body() {
    let mut w = window(Builder::default().account("a", "A", "pat@a.example").build());
    key(&mut w, "/");
    w.edit(Some("quarterly report"));
    key(&mut w, "enter");
    let terms = search::area(&mut w, |s, w| s.highlight_terms(&w.view)).unwrap();
    assert_eq!(terms, vec!["quarterly", "report"]);
    let snippet = "Attached is the Quarterly Report for Q3";
    let r = local::highlight(snippet, &terms);
    assert_eq!(r.iter().map(|r| &snippet[r.clone()]).collect::<Vec<_>>(), vec!["Quarterly", "Report"]);
    let body = "Hi team,\n\nthe quarterly numbers are in; the report follows.\nThanks";
    let r = local::highlight(body, &terms);
    assert_eq!(r.iter().map(|r| &body[r.clone()]).collect::<Vec<_>>(), vec!["quarterly", "report"]);
    // Negated and operator values other than subject: are not highlighted.
    let n = query::parse("invoice -draft from:bob subject:overdue").unwrap().unwrap();
    assert_eq!(local::highlight_terms(&n), vec!["invoice", "overdue"]);
}

/// Letters that change length in lower case, and words inside one another.
#[test]
fn src_12_a_highlight_starts_and_ends_between_letters() {
    let on = |text: &str, terms: &[&str]| {
        let terms: Vec<String> = terms.iter().map(|t| t.to_string()).collect();
        let r = local::highlight(text, &terms);
        assert!(r.windows(2).all(|w| w[0].end <= w[1].start), "{r:?}");
        r.into_iter().map(|r| text.get(r.clone()).unwrap_or_else(|| panic!("{r:?} is inside a letter")).to_string()).collect::<Vec<_>>()
    };
    assert_eq!(on("\u{130} a\u{e9}\u{e9} \u{1e9e}", &["\u{e9}"]), ["\u{e9}", "\u{e9}"]);
    assert_eq!(on("\u{130}stanbul R\u{c9}SUM\u{c9}", &["r\u{e9}sum\u{e9}"]), ["R\u{c9}SUM\u{c9}"]);
    assert_eq!(on("An invoice", &["voice", "invoice", "in"]), ["invoice"]);
}

// ---- REQ-SRC-20 / REQ-SRC-21 ----------------------------------------------

#[tokio::test]
async fn src_20_saved_search_counts_unread_threads_rate_limited() {
    let a = on_account("a").await;
    let sources: Vec<(AccountId, Arc<dyn SearchSource>)> = vec![(AccountId::new("a"), a.source.clone())];
    let mut saved = SavedSearches::default();
    saved.save("GitHub", "from:github.com").unwrap();
    serve(&a.mock, &[rows("gh", 12, 1_000, 1)]);
    assert_eq!(saved.refresh("GitHub", &sources, Trigger::Opened, 0).await, Some(Count::Exact(12)), "12, not the 999 estimate");
    let l = list_requests(&a.mock);
    assert_eq!(l[0].get("q").map(String::as_str), Some("from:github.com is:unread"));
    assert_eq!(l[0].get("maxResults").map(String::as_str), Some("100"));

    let b = on_account("b").await;
    let sources_b: Vec<(AccountId, Arc<dyn SearchSource>)> = vec![(AccountId::new("b"), b.source.clone())];
    serve(&b.mock, &[rows("gh", 100, 1_000, 1), rows("gx", 50, 500, 1)]);
    let mut big = SavedSearches::default();
    big.save("GitHub", "from:github.com").unwrap();
    assert_eq!(big.refresh("GitHub", &sources_b, Trigger::Opened, 0).await.map(|c| c.label()), Some("99+".into()), "150 shows 99+");
    assert_eq!(list_requests(&b.mock).len(), 1, "one page only, never paged further");

    // 30 minutes of sync cycles, one a minute: at most one threads.list per 5 minutes.
    let c = on_account("c").await;
    let sources_c: Vec<(AccountId, Arc<dyn SearchSource>)> = vec![(AccountId::new("c"), c.source.clone())];
    for _ in 0..7 {
        serve(&c.mock, &[rows("gh", 3, 1_000, 1)]);
    }
    let mut s = SavedSearches::default();
    s.save("GitHub", "from:github.com").unwrap();
    for minute in 0..30 {
        s.refresh("GitHub", &sources_c, Trigger::Sync, minute * 60_000).await;
    }
    assert_eq!(list_requests(&c.mock).len(), 6, "minutes 0, 5, 10, 15, 20, 25");

    // Only the first 10 saved searches are counted.
    for i in 0..10 {
        s.save(&format!("s{i}"), "is:starred").unwrap();
    }
    assert_eq!(s.refresh("s9", &sources_c, Trigger::Opened, 0).await, None, "the eleventh shows no count");

    // Reachable from the palette.
    let mut w = window(Builder::default().account("a", "A", "pat@a.example").build());
    search::area(&mut w, |s, w| s.save_search(w, "GitHub", "from:github.com").unwrap());
    assert!(w.palette_entries().iter().any(|e| e.title.contains("GitHub")), "the palette lists GitHub");
    assert!(w.sidebar().iter().any(|(t, v)| t == "GitHub" && *v == Some(View::Search("GitHub".into()))), "in the sidebar");
}

#[test]
fn src_21_saved_search_pins_as_inbox_split_with_its_results() {
    let mut b = Builder::default().account("a", "A", "pat@a.example");
    for i in 0..4 {
        b = b.thread("a", &format!("t{i}"), "x@github.com", &format!("PR {i}"), MailClass::Notification, &[]);
    }
    let mut w = window(b.build());
    search::area(&mut w, |s, w| {
        s.save_search(w, "GitHub", "from:github.com").unwrap();
        assert!(s.saved.pin("GitHub", true));
    });
    assert_eq!(search::splits(&mut w), vec!["GitHub"], "a split tab");
    let mut m = Merge::new([AccountId::new("a")]);
    m.page(&AccountId::new("a"), Page { hits: vec![hit("a", "t1", 9, "PR 1"), hit("a", "t3", 8, "PR 3")], next: None });
    search::deliver(&mut w, "from:github.com", &m);
    w.go(View::Search("GitHub".into()));
    let threads: Vec<String> = w.rows().iter().map(|r| r.thread.to_string()).collect();
    assert_eq!(threads, vec!["t1", "t3"], "exactly its results");
}

// ---- REQ-SRC-22 ---------------------------------------------------------

/// Gmail's own semantics for `from:`: matched against the From address only,
/// with `me` meaning the primary address and no alias expansion.
struct GmailSemantics {
    account: AccountId,
    primary: String,
    messages: Vec<(Hit, Doc)>,
    asked: std::sync::Mutex<Vec<String>>,
}

#[async_trait]
impl SearchSource for GmailSemantics {
    async fn threads(&self, q: &str, _: Option<&str>, _: u32) -> Result<Page, SearchError> {
        self.asked.lock().unwrap().push(q.to_string());
        let n = query::parse(q).unwrap().unwrap();
        let primary = self.primary.clone();
        let n = query::map_terms(&n, &move |t| {
            (t.op.as_deref() == Some("from") && t.value == query::Value::Word("me".into())).then(|| query::Node::word(Some("from"), &primary))
        });
        let n = query::map_terms(&n, &|t| match (&t.op, &t.value) {
            (Some(op), query::Value::Group(g)) if op == "from" => Some(query::Node::Group(Box::new(query::map_terms(g, &|x| {
                if x.op.is_none() {
                    let v = match &x.value {
                        query::Value::Word(w) if w == "me" => "pat@primary.example".to_string(),
                        query::Value::Word(w) | query::Value::Phrase(w) => w.clone(),
                        _ => return None,
                    };
                    Some(query::Node::word(Some("from"), &v))
                } else {
                    None
                }
            })))),
            _ => None,
        });
        Ok(Page { hits: self.messages.iter().filter(|(_, d)| local::matches(&n, d)).map(|(h, _)| h.clone()).collect(), next: None })
    }
    async fn messages(&self, _: &[String]) -> Result<Vec<Hit>, SearchError> {
        Ok(vec![])
    }
}

#[tokio::test]
async fn src_22_from_me_includes_send_as_aliases() {
    let id = AccountId::new("me");
    let from_alias = (hit("me", "t-alias", 5, "sent from alias"), Doc { from: "pat@alias.example".into(), subject: "sent from alias".into(), ..Default::default() });
    let from_primary = (hit("me", "t-primary", 4, "sent from primary"), Doc { from: "pat@primary.example".into(), subject: "sent from primary".into(), ..Default::default() });
    let src = Arc::new(GmailSemantics { account: id.clone(), primary: "pat@primary.example".into(), messages: vec![from_alias, from_primary], asked: Default::default() });
    let account = SearchAccount { id: id.clone(), name: "me".into(), words: vec![], address: "pat@primary.example".into(), storage: StateStorage::OnAccount, aliases: vec!["pat@alias.example".into()] };
    let plain = src.threads("from:pat@primary.example", None, 50).await.unwrap();
    assert!(!plain.hits.iter().any(|h| h.thread.as_str() == "t-alias"), "a plain from:<primary> query misses it");
    let e = Engine { accounts: vec![(account, src.clone())], local: Arc::new(NoLocal) };
    let m = run(&e, "from:me").await;
    let threads: BTreeSet<_> = m.shown().iter().map(|h| h.thread.to_string()).collect();
    assert!(threads.contains("t-alias") && threads.contains("t-primary"), "{threads:?}");
    assert_eq!(src.asked.lock().unwrap().last().unwrap(), "from:(me OR pat@alias.example)");
    assert_eq!(src.account, id);
}

// ---- REQ-SRC-23 ---------------------------------------------------------

#[tokio::test]
async fn src_23_recently_synced_message_found_before_provider_indexes_it() {
    let a = on_account("a").await;
    serve(&a.mock, &[vec![]]); // the provider's index has not caught up
    let now = 1_000_000_000;
    let fresh = hit("a", "t-new", now - 10_000, "zebra-unique-7731");
    let old = hit("a", "t-old", now - 10 * 60_000, "zebra-unique-7731 old");
    let seeded = Seeded {
        synced: vec![
            (now - 10_000, fresh, Doc { subject: "zebra-unique-7731".into(), ..Default::default() }),
            (now - 10 * 60_000, old, Doc { subject: "zebra-unique-7731 old".into(), ..Default::default() }),
        ],
        ..Default::default()
    };
    let e = engine(&[&a], Arc::new(seeded));
    let mut s = e.start("subject:zebra-unique-7731", now).unwrap().unwrap();
    s.run(|_| {}).await;
    let shown: Vec<String> = s.merge.shown().iter().map(|h| h.thread.to_string()).collect();
    assert_eq!(shown, vec!["t-new"], "delivered 10 s ago, matched locally; older mail is the provider's");
    assert_eq!(qs(&a.mock), vec!["subject:zebra-unique-7731"]);
}

// ---- REQ-SRC-26 / REQ-SRC-27 ----------------------------------------------

/// A: 50 rows down to 1 March; B: 50 rows down to 20 March; both have more.
async fn watermark_setup() -> (Acct, Acct, Engine) {
    let (a, b) = (on_account("a").await, on_account("b").await);
    let mar1 = 60 * DAY;
    let mar20 = 79 * DAY;
    serve(&a.mock, &[rows("a", 50, mar1 + 49 * DAY, DAY), rows("a2", 50, mar1 - DAY, DAY)]);
    serve(&b.mock, &[rows("b", 50, mar20 + 49 * (DAY / 4), DAY / 4), rows("bb", 50, mar20 - 1, DAY / 4), rows("bc", 50, mar20 - 13 * DAY, DAY)]);
    let e = engine(&[&a, &b], Arc::new(NoLocal));
    (a, b, e)
}

#[tokio::test]
async fn src_26_pages_of_50_and_the_watermark() {
    let (a, b, e) = watermark_setup().await;
    let m = run(&e, "invoice").await;
    for x in [&a, &b] {
        assert_eq!(list_requests(&x.mock)[0].get("maxResults").map(String::as_str), Some("50"));
    }
    let shown = m.shown();
    let mar20 = 79 * DAY;
    assert_eq!(m.watermark(), Some(mar20));
    assert!(shown.iter().all(|h| h.date_ms >= mar20), "only rows dated 20 March or later");
    assert!(shown.windows(2).all(|w| w[0].date_ms >= w[1].date_ms), "in date order");
    assert_eq!(shown.iter().filter(|h| h.account.as_str() == "b").count(), 50);
    assert!(shown.iter().any(|h| h.account.as_str() == "a"));
}

#[tokio::test]
async fn src_27_load_more_pages_only_the_accounts_holding_the_list_back() {
    let (a, b, e) = watermark_setup().await;
    let mut s = e.start("invoice", 0).unwrap().unwrap();
    s.run(|_| {}).await;
    let before: Vec<Hit> = s.merge.shown();
    assert_eq!(s.merge.load_more_targets(), vec![AccountId::new("b")]);
    let grew = s.load_more().await;
    let after = s.merge.shown();
    assert_eq!(list_requests(&a.mock).len(), 1, "no page requested from A");
    let b_reqs = list_requests(&b.mock);
    assert!(b_reqs.len() >= 2 && b_reqs[1].get("pageToken").map(String::as_str) == Some("page-1"));
    assert!(grew >= 25 && after.len() >= before.len() + 25, "grew by {grew}");
    assert!(after.windows(2).all(|w| w[0].date_ms >= w[1].date_ms), "date order");
    let keys: BTreeSet<_> = after.iter().map(|h| h.key()).collect();
    assert_eq!(keys.len(), after.len(), "no duplicate");
}

// ---- REQ-SRC-28 ---------------------------------------------------------

#[tokio::test]
async fn src_28_late_rows_keep_selection_and_backfill_the_range() {
    let (a, b, c) = (on_account("a").await, on_account("b").await, on_account("c").await);
    serve(&a.mock, &[rows("a", 50, 1000, 10), rows("a2", 50, 500, 10)]);
    serve(&b.mock, &[rows("b", 50, 995, 10), rows("b2", 50, 495, 10)]);
    // The delayed account: two rows above the selection; its next page fills the range.
    serve(&c.mock, &[vec![("c-new1".into(), 1003, "c".into()), ("c-new2".into(), 997, "c".into())], vec![("c-mid1".into(), 700, "c".into()), ("c-mid2".into(), 600, "c".into()), ("c-old".into(), 400, "c".into())]]);
    let e = Engine {
        accounts: vec![(a.account.clone(), a.source.clone()), (b.account.clone(), b.source.clone()), (c.account.clone(), delayed(&c, 3))],
        local: Arc::new(NoLocal),
    };
    let mut w = window(Builder::default().account("a", "A", "pat@a.example").build());
    w.go(View::Search("x".into()));
    let mut s = e.start("x", 0).unwrap().unwrap();
    let mut selected = None;
    // The selected row's place on screen when it was selected. It depends on
    // which of a and b answered first: when b is first its rows are on screen,
    // and a's rows arriving above them scroll to keep b's row in place.
    let mut screen = 0isize;
    s.run(|m| {
        search::deliver(&mut w, "x", m);
        if selected.is_none() && m.accounts.values().filter(|s| s.answered).count() == 2 {
            w.cursor = 3; // the fourth row
            selected = w.focused_thread();
            screen = w.cursor as isize - w.scroll_top as isize;
        }
    })
    .await;
    let sel = selected.expect("rows shown before the delayed account answered");
    assert_eq!(sel, ThreadId::new("b001"), "985 is the fourth row");
    assert_eq!(w.focused_thread(), Some(sel.clone()), "the same message stays selected");
    assert_eq!(w.cursor as isize - w.scroll_top as isize, screen, "at the same screen position");
    let shown: Vec<String> = w.rows().iter().map(|r| r.thread.to_string()).collect();
    assert_eq!(&shown[..6], &["c-new1", "a000", "c-new2", "b000", "a001", "b001"], "two rows inserted above it");
    let bottom = s.merge.watermark().unwrap();
    for t in ["c-mid1", "c-mid2"] {
        assert!(shown.contains(&t.to_string()), "{t} dated within the shown range appears (bottom {bottom})");
    }
    assert!(!shown.contains(&"c-old".to_string()), "below the range");
    assert_eq!(list_requests(&c.mock).len(), 2, "backfilled with the next page");
}

#[test]
fn src_28_pointer_row_keeps_position_without_a_selection() {
    use fini_app::search::merge::ResultList;
    let mut l = ResultList::default();
    l.replace((0..10).map(|i| hit("a", &format!("t{i}"), 100 - i, "x")).collect());
    l.cursor = 0;
    l.rows.clear();
    l.replace((0..10).map(|i| hit("a", &format!("t{i}"), 100 - i, "x")).collect());
    l.pointer = Some((AccountId::new("a"), ThreadId::new("t5")));
    l.cursor = usize::MAX; // nothing selected
    l.rows.push(hit("a", "zz", 0, "x"));
    let mut rows = l.rows.clone();
    rows.insert(0, hit("a", "new", 200, "x"));
    let before = l.screen_row(&(AccountId::new("a"), ThreadId::new("t5")));
    l.replace(rows);
    assert_eq!(l.screen_row(&(AccountId::new("a"), ThreadId::new("t5"))), before);
}

#[allow(dead_code)]
fn unused(_: SearchArea) {}

/// The sidebar's saved-search row shows the search's fetched unread count,
/// "99+" past 99, and nothing before a count is fetched (REQ-SRC-20).
#[tokio::test]
async fn src_20_sidebar_shows_saved_search_counts() {
    let a = on_account("a").await;
    let sources: Vec<(AccountId, Arc<dyn SearchSource>)> = vec![(AccountId::new("a"), a.source.clone())];
    let mut w = window(Builder::default().account("a", "A", "pat@a.example").build());
    search::area(&mut w, |s, w| {
        s.save_search(w, "GitHub", "from:github.com").unwrap();
        s.save_search(w, "Jira", "from:jira.example").unwrap();
    });
    let row = |w: &WindowModel, name: &str| w.sidebar().iter().position(|(t, _)| t == name).expect(name);
    w.refresh_derived();
    assert_eq!(w.sidebar_count_labels()[row(&w, "GitHub")], None, "no count fetched yet");
    serve(&a.mock, &[rows("gh", 12, 1_000, 1)]);
    let mut saved = search::area(&mut w, |s, _| std::mem::take(&mut s.saved)).unwrap();
    assert_eq!(saved.refresh("GitHub", &sources, Trigger::Opened, 0).await, Some(Count::Exact(12)));
    search::area(&mut w, |s, _| s.saved = saved);
    w.refresh_derived();
    let labels = w.sidebar_count_labels();
    assert_eq!(labels[row(&w, "GitHub")].as_deref(), Some("12"));
    assert_eq!(labels[row(&w, "Jira")], None);
}

// ---- One name per account (D215) -----------------------------------------

fn called(id: &str, name: &str, words: &[&str], address: &str) -> SearchAccount {
    SearchAccount { id: AccountId::new(id), name: name.into(), words: words.iter().map(|w| w.to_string()).collect(), address: address.into(), storage: StateStorage::OnAccount, aliases: vec![] }
}

/// The accounts a typed or saved query goes to.
fn asked(q: &str, accounts: &[SearchAccount]) -> Vec<String> {
    let q = query::parse(q).unwrap_or_else(|e| panic!("{q}: {e:?}"));
    fini_app::search::plan::plan(&q.unwrap(), accounts).accounts.iter().map(|a| a.account.to_string()).collect()
}

#[test]
fn src_09_account_finds_the_description_and_the_old_short_label() {
    let all = [
        called("one", "Acme Legal", &["Acme Legal", "JOB"], "pat@first.example"),
        called("two", "Job", &["Job", "TWO"], "pat@second.example"),
        // Shown by its address, for another has its name.
        called("three", "pat@third.example", &["Personal", ""], "pat@third.example"),
    ];
    assert_eq!(asked("account:\"Acme Legal\" hi", &all), ["one"]);
    assert_eq!(asked("account:\"acme legal\" hi", &all), ["one"]);
    assert_eq!(asked("account:two hi", &all), ["two"], "a search saved with the old label");
    assert_eq!(asked("account:job hi", &all), ["one", "two"], "one's old label and the other's name: both");
    assert_eq!(asked("account:personal hi", &all), ["three"]);
    assert_eq!(asked("account:\"\" hi", &all), Vec::<String>::new(), "an account without an old label is not meant by nothing");
}

/// A quote mark ends a phrase, so a name goes without its own.
#[test]
fn src_09_a_name_with_a_quote_mark_can_be_searched() {
    let all = [called("one", "Jo \"Work\" Mail", &["Jo \"Work\" Mail"], "pat@first.example"), called("two", "Other", &[], "pat@second.example")];
    assert_eq!(asked("account:\"Jo Work Mail\" hi", &all), ["one"], "typed");
    let mb = Builder::default().account("one", "Jo \"Work\" Mail", "pat@first.example").build();
    let offered = operators::suggest("account:jo", &search::vocabulary(&mb));
    assert_eq!(offered.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["Jo Work Mail"]);
    assert_eq!(asked(&format!("account:\"{}\" hi", offered[0].text), &all), ["one"], "taken from the box");
}
