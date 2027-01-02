//! REQ-PLT-25: fini-sendd opens the store only while holding writer.lock, exits at once if
//! the app holds it, sends due Gmail messages when the app is quit, keeps its launch agent
//! registered only while sends remain, and never links fini-mcp.

use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fini_core::{HumanCaller, OutgoingMessage};
use fini_platform::fake::FakePlatform;
use fini_platform::lock::WriterLock;
use fini_platform::ServiceStatus;
use fini_send::mock::{MockGmail, StaticTokens};
use fini_send::GmailSendProvider;
use fini_sendd::{run, MemoryQueue, RunOutcome, ScheduledOutcome, ScheduledSend};

const MIN_MS: i64 = 60_000;

fn scheduled(id: &str, due_at_ms: i64) -> ScheduledSend {
    ScheduledSend {
        id: id.into(),
        message: OutgoingMessage {
            account: "acct-gmail".into(),
            draft: Some(format!("draft-{id}").as_str().into()),
            thread: None,
            rfc822: Vec::new(),
        },
        due_at_ms,
    }
}

#[test]
fn plt_25_sendd_binary_exits_within_1s_without_opening_store_while_app_holds_lock() {
    let dir = tempfile::tempdir().unwrap();
    let _app = WriterLock::try_acquire(dir.path()).unwrap().expect("the app's lock");
    let launch = || {
        Command::new(env!("CARGO_BIN_EXE_fini-sendd"))
            .env("FINI_SUPPORT_DIR", dir.path())
            .env("HOME", dir.path())
            .output()
            .unwrap()
    };
    // The first exec of a freshly linked binary includes macOS's one-off code assessment
    // (syspolicyd), which is not fini-sendd's time; launch once before measuring.
    assert!(launch().status.success());
    let start = Instant::now();
    let out = launch();
    let elapsed = start.elapsed();
    assert!(out.status.success(), "{out:?}");
    assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("Fini is running"));
    // Nothing but the lock file exists: no fini.db was created or opened, no logs written.
    let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["writer.lock"]);
}

#[tokio::test]
async fn plt_25_sendd_never_opens_queue_while_app_holds_lock() {
    let dir = tempfile::tempdir().unwrap();
    let _app = WriterLock::try_acquire(dir.path()).unwrap().unwrap();
    let gmail = MockGmail::start();
    let provider = GmailSendProvider::with_base_url(gmail.url.clone(), Arc::new(StaticTokens("ya29.fake")));
    let platform = FakePlatform::default();
    let human = HumanCaller::for_tests();
    let mut opened = false;
    let r = run(dir.path(), |_| { opened = true; Ok(Some(MemoryQueue::default())) }, &human, &provider, &platform, 0).await;
    assert_eq!(r.unwrap(), RunOutcome::AppRunning);
    assert!(!opened, "the store must not be opened without the lock");
    assert!(gmail.sent().is_empty());
}

#[tokio::test]
async fn plt_25_app_quit_due_message_reaches_gmail_sent_and_agent_unregisters() {
    let dir = tempfile::tempdir().unwrap();
    let gmail = MockGmail::start();
    let provider = GmailSendProvider::with_base_url(gmail.url.clone(), Arc::new(StaticTokens("ya29.fake")));
    let platform = FakePlatform::default();
    platform.state.lock().unwrap().send_agent = ServiceStatus::Enabled;
    let human = HumanCaller::for_tests();
    let t_schedule = 1_800_000_000_000i64;
    let due = t_schedule + 2 * MIN_MS; // scheduled 2 minutes ahead

    // A run before the due time sends nothing and keeps the agent.
    let mut queue = Some(MemoryQueue { items: vec![scheduled("s1", due)], ..Default::default() });
    let r = run(dir.path(), |_| Ok(Some(queue.take().unwrap())), &human, &provider, &platform, due - 30_000).await.unwrap();
    assert!(matches!(r, RunOutcome::Ran { ref sent, remaining: 1, .. } if sent.is_empty()));
    assert_eq!(platform.state.lock().unwrap().send_agent, ServiceStatus::Enabled);

    // The next launchd tick (60 s later, within 3 minutes of due) sends it.
    let mut q = MemoryQueue { items: vec![scheduled("s1", due)], ..Default::default() };
    let now = due + 30_000;
    let mut q_ref = Some(&mut q);
    let r = run(dir.path(), |_| Ok(Some(QueueRef(q_ref.take().unwrap()))), &human, &provider, &platform, now)
        .await
        .unwrap();
    assert_eq!(r, RunOutcome::Ran { sent: vec!["s1".into()], overdue: vec![], failed: vec![], retry: vec![], remaining: 0 });
    assert!(now - due < 3 * MIN_MS);
    let sent = gmail.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, "/gmail/v1/users/me/drafts/send");
    assert_eq!(sent[0].body["id"], "draft-s1");
    assert!(matches!(q.results[0].1, ScheduledOutcome::Sent(_)));
    // The queue emptied: the agent is no longer registered.
    assert_eq!(platform.state.lock().unwrap().send_agent, ServiceStatus::NotRegistered);
    // The lock was released: the app can take it.
    assert!(WriterLock::try_acquire(dir.path()).unwrap().is_some());
}

#[tokio::test]
async fn plt_25_sendd_leaves_messages_over_15_minutes_overdue_for_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let gmail = MockGmail::start();
    let provider = GmailSendProvider::with_base_url(gmail.url.clone(), Arc::new(StaticTokens("ya29.fake")));
    let platform = FakePlatform::default();
    let human = HumanCaller::for_tests();
    let now = 1_800_000_000_000i64;
    let q = MemoryQueue { items: vec![scheduled("late", now - 16 * MIN_MS), scheduled("ok", now - 14 * MIN_MS)], ..Default::default() };
    let r = run(dir.path(), move |_| Ok(Some(q)), &human, &provider, &platform, now).await.unwrap();
    assert_eq!(
        r,
        RunOutcome::Ran { sent: vec!["ok".into()], overdue: vec!["late".into()], failed: vec![], retry: vec![], remaining: 1 }
    );
    assert_eq!(gmail.sent().len(), 1);
    assert_eq!(platform.state.lock().unwrap().send_agent, ServiceStatus::Enabled, "an overdue send still exists");
}

/// Gmail refuses a scheduled send whose draft was sent or deleted elsewhere.
/// Nobody is there to ask: it stays for the app, and is not tried again.
#[tokio::test]
async fn cmp_54_sendd_leaves_a_send_whose_draft_is_gone_for_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let gmail = MockGmail::start();
    *gmail.fail_status.lock().unwrap() = Some(404);
    let provider = GmailSendProvider::with_base_url(gmail.url.clone(), Arc::new(StaticTokens("ya29.fake")));
    let platform = FakePlatform::default();
    let human = HumanCaller::for_tests();
    let now = 1_800_000_000_000i64;
    let mut q = MemoryQueue { items: vec![scheduled("s1", now - MIN_MS)], ..Default::default() };
    let mut q_ref = Some(&mut q);
    let r = run(dir.path(), |_| Ok(Some(QueueRef(q_ref.take().unwrap()))), &human, &provider, &platform, now).await.unwrap();
    assert!(matches!(&r, RunOutcome::Ran { sent, failed, retry, .. } if sent.is_empty() && retry.is_empty() && failed == &["s1".to_string()]), "{r:?}");
    assert_eq!(q.results[0].1, ScheduledOutcome::DraftGone);
    assert!(gmail.sent().is_empty());
}

/// Gmail took a scheduled send and its answer was lost. `fini-sendd` cannot
/// look in Sent, so it never sends the message again by itself.
#[tokio::test]
async fn cmp_31_sendd_never_repeats_an_unconfirmed_send() {
    let dir = tempfile::tempdir().unwrap();
    let gmail = MockGmail::start();
    *gmail.drop_reply.lock().unwrap() = true;
    let provider = GmailSendProvider::with_base_url(gmail.url.clone(), Arc::new(StaticTokens("ya29.fake")));
    let now = 1_800_000_000_000i64;
    let mut q = MemoryQueue { items: vec![scheduled("s1", now - MIN_MS)], ..Default::default() };
    for _ in 0..2 {
        let mut q_ref = Some(&mut q);
        run(dir.path(), |_| Ok(Some(QueueRef(q_ref.take().unwrap()))), &HumanCaller::for_tests(), &provider, &FakePlatform::default(), now).await.unwrap();
        *gmail.drop_reply.lock().unwrap() = false;
    }
    assert_eq!(gmail.sent().len(), 1);
    assert!(matches!(&q.results[..], [(_, ScheduledOutcome::Failed(why))] if why.starts_with("not sure it was sent")), "{:?}", q.results);
}

#[test]
fn plt_25_sendd_crate_graph_has_no_fini_mcp() {
    let out = Command::new(env!("CARGO"))
        .args(["tree", "-p", "fini-sendd", "-e", "normal", "--prefix", "none", "--offline"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let tree = String::from_utf8(out.stdout).unwrap();
    assert!(tree.lines().any(|l| l.starts_with("fini-send ")), "sanity: fini-send is linked\n{tree}");
    assert!(!tree.lines().any(|l| l.starts_with("fini-mcp ") || l.starts_with("fini-agent ")), "{tree}");
}

/// Lets a test keep the queue after `run` consumes its handle.
struct QueueRef<'a>(&'a mut MemoryQueue);

impl fini_sendd::ScheduledQueue for QueueRef<'_> {
    fn due(&mut self, now_ms: i64) -> Result<Vec<ScheduledSend>, String> {
        self.0.due(now_ms)
    }
    fn record(&mut self, id: &str, outcome: &ScheduledOutcome) -> Result<(), String> {
        self.0.record(id, outcome)
    }
    fn remaining_gmail(&self) -> Result<usize, String> {
        self.0.remaining_gmail()
    }
}
