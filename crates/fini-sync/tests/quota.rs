//! A first sync inside Gmail's quota (REQ-PRV-28, REQ-PRV-39, REQ-PRV-42): the sync engine
//! and the real pacer against a Gmail in memory that charges Google's costs of 1 May 2026
//! and refuses what goes over 6,000 units in any 60 seconds. Time is tokio's paused clock,
//! so an hour of syncing takes a moment. No network.

use async_trait::async_trait;
use fini_gmail::pace::{units_for, Pacer, GMAIL_QUOTA_UNITS_PER_MIN};
use fini_provider::model::*;
use fini_provider::{AccountId, Provider, ProviderError, ProviderKind, ProviderResult, WholeMessage};
use fini_sync::auth::ReauthError;
use fini_sync::store::SyncStore;
use fini_sync::*;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::time::{Duration, Instant};

const NOW_MS: i64 = 1_790_000_000_000;
const DAY_MS: i64 = 86_400_000;

#[derive(Default)]
struct Seen {
    /// (when, units) of the calls taken in the last minute.
    minute: VecDeque<(Instant, u32)>,
    refused: usize,
    calls: usize,
    /// How often each message was answered, by format.
    metadata: HashMap<String, usize>,
    raw: HashMap<String, usize>,
}

struct Gmail {
    /// Newest first: id, date, in the inbox.
    mail: Vec<(String, i64, bool)>,
    pacer: Pacer,
    /// What Gmail charges, against what Google says.
    charges: u32,
    /// Refuses every so many calls, whatever they cost.
    refuse_every: Option<usize>,
    seen: Mutex<Seen>,
}

impl Gmail {
    fn new(messages: usize, inbox: usize) -> Gmail {
        // One message an hour: 90 days are the newest 2,160.
        let mail = (0..messages).map(|i| (format!("m{i:06}"), NOW_MS - i as i64 * 3_600_000, i * inbox / messages != (i + 1) * inbox / messages)).collect();
        Gmail { mail, pacer: Pacer::new(GMAIL_QUOTA_UNITS_PER_MIN), charges: 1, refuse_every: None, seen: Mutex::default() }
    }

    /// One request, as `GmailProvider::call` makes it.
    async fn call(&self, path: &str, format: Option<&str>, cost: u32) -> ProviderResult<()> {
        let held = |ms| ProviderError::RateLimited { retry_after_ms: Some(ms) };
        let ticket = self.pacer.acquire(units_for("GET", path, format)).await.map_err(|h| held(h.0))?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        let refused = {
            let mut s = self.seen.lock().unwrap();
            let now = Instant::now();
            while s.minute.front().is_some_and(|(t, _)| now - *t >= Duration::from_secs(60)) {
                s.minute.pop_front();
            }
            s.calls += 1;
            let over = s.minute.iter().map(|(_, u)| u).sum::<u32>() + cost * self.charges > GMAIL_QUOTA_UNITS_PER_MIN;
            let refused = over || self.refuse_every.is_some_and(|n| s.calls % n == 0);
            match refused {
                true => s.refused += 1,
                false => s.minute.push_back((now, cost * self.charges)),
            }
            refused
        };
        if refused {
            return Err(held(ticket.refused(None)));
        }
        ticket.worked();
        Ok(())
    }

    fn meta(&self, id: &str) -> Option<MessageMeta> {
        let (_, date, inbox) = self.mail.get(id[1..].parse::<usize>().ok()?)?;
        let labels = if *inbox { vec!["INBOX".to_string()] } else { vec![] };
        Some(MessageMeta {
            provider_message_id: id.into(),
            provider_thread_id: id.into(),
            rfc822_message_id: None,
            mailboxes: Memberships::from_ids(MailboxShape::Label, labels).unwrap(),
            from: None,
            to: vec![],
            cc: vec![],
            delivered_to: vec![],
            subject: None,
            snippet: String::new(),
            internal_date_ms: *date,
        })
    }
}

fn unused<T>() -> ProviderResult<T> {
    unreachable!("a first sync does not ask for this")
}

#[async_trait]
impl Provider for Gmail {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gmail
    }
    async fn list_mailboxes(&self) -> ProviderResult<Vec<Mailbox>> {
        self.call("labels", None, 1).await.map(|_| vec![])
    }
    async fn list_messages(&self, _: Option<&str>) -> ProviderResult<Page<MessageRef>> {
        unused()
    }
    async fn list_messages_matching(&self, q: Option<&str>, token: Option<&str>, size: u32) -> ProviderResult<Page<MessageRef>> {
        self.call("messages", None, 5).await?;
        let all: Vec<_> = match q {
            Some("in:inbox") => self.mail.iter().filter(|m| m.2).collect(),
            Some("in:inbox newer_than:90d") => self.mail.iter().filter(|m| m.2 && m.1 > NOW_MS - 90 * DAY_MS).collect(),
            Some(_) => self.mail.iter().filter(|m| m.1 > NOW_MS - 90 * DAY_MS).collect(),
            None => self.mail.iter().collect(),
        };
        let from: usize = token.map_or(0, |t| t.parse().unwrap());
        let to = (from + size as usize).min(all.len());
        let items = all[from..to].iter().map(|m| MessageRef { provider_message_id: m.0.clone(), provider_thread_id: m.0.clone() }).collect();
        Ok(Page { items, next_page_token: (to < all.len()).then(|| to.to_string()) })
    }
    async fn get_messages(&self, _: &[String]) -> ProviderResult<Vec<MessageMeta>> {
        unused()
    }
    async fn get_whole_kept(&self, ids: &[String]) -> (Vec<(String, Option<WholeMessage>)>, Option<ProviderError>) {
        use futures::StreamExt as _;
        let got: Vec<_> = futures::stream::iter(ids.iter().cloned()).map(|id| async move { (self.get_raw(&id).await, id) }).buffered(8).collect().await;
        let (mut kept, mut err) = (vec![], None);
        for (raw, id) in got {
            match raw {
                Ok(raw) => kept.push((id.clone(), self.meta(&id).map(|m| (m, Some(raw))))),
                Err(e) => err = err.or(Some(e)),
            }
        }
        (kept, err)
    }
    async fn get_messages_kept(&self, ids: &[String]) -> (Vec<(String, Option<MessageMeta>)>, Option<ProviderError>) {
        use futures::StreamExt as _;
        let failed = Mutex::new(None);
        let got = futures::stream::iter(ids.iter().cloned()).map(|id| {
            let failed = &failed;
            async move {
                if failed.lock().unwrap().is_some() {
                    return None;
                }
                match self.call("messages/m", Some("metadata"), 20).await {
                    Ok(()) => {
                        *self.seen.lock().unwrap().metadata.entry(id.clone()).or_default() += 1;
                        let meta = self.meta(&id);
                        Some((id, meta))
                    }
                    Err(e) => {
                        failed.lock().unwrap().get_or_insert(e);
                        None
                    }
                }
            }
        });
        let kept = got.buffered(8).filter_map(|m| async move { m }).collect().await;
        (kept, failed.into_inner().unwrap())
    }
    async fn get_raw(&self, id: &str) -> ProviderResult<Vec<u8>> {
        self.call("messages/m", Some("raw"), 60).await?;
        *self.seen.lock().unwrap().raw.entry(id.into()).or_default() += 1;
        Ok(b"Subject: a\r\n\r\nb\r\n".to_vec())
    }
    async fn message_total(&self) -> ProviderResult<Option<u64>> {
        Ok(Some(self.mail.len() as u64))
    }
    async fn current_cursor(&self) -> ProviderResult<SyncCursor> {
        self.call("profile", None, 1).await.map(|_| SyncCursor("1".into()))
    }
    async fn changes_since(&self, c: &SyncCursor) -> ProviderResult<ChangeSet> {
        self.call("history", None, 2).await.map(|_| ChangeSet { changes: vec![], new_cursor: c.clone() })
    }
    async fn list_send_as(&self) -> ProviderResult<Vec<SendAsAlias>> {
        self.call("settings/sendAs", None, 1).await.map(|_| vec![])
    }
    fn translate(&self, _: &str, _: &TriageVerb) -> LabelOp {
        unreachable!()
    }
    async fn apply_label_ops(&self, _: &[LabelOp]) -> ProviderResult<()> {
        unused()
    }
    async fn ensure_label(&self, _: &str) -> ProviderResult<String> {
        unused()
    }
    async fn list_drafts(&self) -> ProviderResult<Vec<Draft>> {
        unused()
    }
    async fn create_draft(&self, _: &DraftContent) -> ProviderResult<Draft> {
        unused()
    }
    async fn update_draft(&self, _: &str, _: &DraftContent) -> ProviderResult<Draft> {
        unused()
    }
    async fn delete_draft(&self, _: &str) -> ProviderResult<()> {
        unused()
    }
    async fn get_draft(&self, _: &str) -> ProviderResult<(Draft, Vec<u8>)> {
        unused()
    }
    async fn draft_now(&self, _: &str) -> ProviderResult<Option<Draft>> {
        unused()
    }
    async fn read_state_record(&self) -> ProviderResult<Option<serde_json::Value>> {
        unused()
    }
    async fn write_state_record(&self, _: &serde_json::Value) -> ProviderResult<()> {
        unused()
    }
}

struct SignedIn;

#[async_trait]
impl AccountAuth for SignedIn {
    fn client_id(&self) -> String {
        String::new()
    }
    fn refresh_issued_at(&self) -> Option<u64> {
        None
    }
    fn refresh_token_expires_in(&self) -> Option<u64> {
        None
    }
    async fn reauthenticate(&self) -> Result<(), ReauthError> {
        unreachable!()
    }
}

/// tokio's clock, as the wall clock the engine reads.
struct Paused(Instant);

impl Clock for Paused {
    fn now_ms(&self) -> u64 {
        NOW_MS as u64 + self.0.elapsed().as_millis() as u64
    }
}

struct Run {
    /// Until every row was there, and every source of inbox mail too.
    took: Duration,
    sources: Duration,
    /// The longest time without a new message on the progress line.
    still: Duration,
    /// When the first inbox rows and the first page of them were there.
    first_rows: Duration,
    first_page: Duration,
}

/// Runs a first sync to its end and until the last source is there, as `runtime::start` does: a pass, a second's rest.
async fn first_sync(gmail: &Arc<Gmail>) -> (Run, Arc<MemorySyncStore>) {
    let id = AccountId::new("pat");
    let store = Arc::new(MemorySyncStore::new());
    let raw = Arc::new(MemoryRawCache::new());
    let t0 = Instant::now();
    let mut sync = AccountSync::new(id.clone(), "pat", gmail.clone(), store.clone(), Arc::new(SignedIn), Arc::new(Paused(t0))).with_raw_cache(raw);
    let (mut done, mut moved, mut still) = (0, Instant::now(), Duration::ZERO);
    let (mut first_rows, mut first_page) = (None, None);
    loop {
        sync.tick().await;
        let n = store.messages(&id).unwrap().messages.len();
        if n > done {
            still = still.max(moved.elapsed());
            (done, moved) = (n, Instant::now());
        }
        if n >= 10 {
            first_rows.get_or_insert(t0.elapsed());
        }
        if n >= 50 {
            first_page.get_or_insert(t0.elapsed());
        }
        if n > 0 && store.full_sync(&id).unwrap().is_none() && store.cursor(&id).unwrap().is_some() {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(12 * 3600), "never finished: {n} messages");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let took = t0.elapsed();
    while sync.sources_to_come() > 0 {
        sync.tick().await;
        let late: Vec<String> = sync.take_late().into_iter().map(|(id, _)| id).collect();
        sync.late_done(&late);
        assert!(t0.elapsed() < Duration::from_secs(24 * 3600), "the sources never all came");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    (Run { took, sources: t0.elapsed(), still, first_rows: first_rows.unwrap(), first_page: first_page.unwrap() }, store)
}

/// Nothing is missing, and nothing Gmail answered was asked for again.
fn everything_once(gmail: &Gmail, store: &MemorySyncStore) {
    assert_eq!(store.messages(&AccountId::new("pat")).unwrap().messages.len(), gmail.mail.len());
    let s = gmail.seen.lock().unwrap();
    let recent_inbox = gmail.mail.iter().filter(|m| m.2 && m.1 > NOW_MS - 90 * DAY_MS).count();
    assert_eq!(s.metadata.len(), gmail.mail.len() - recent_inbox, "recent inbox mail comes whole");
    let twice: Vec<_> = s.metadata.iter().filter(|(_, n)| **n > 1).collect();
    assert!(twice.is_empty(), "metadata paid for again: {twice:?}");
    assert_eq!(s.raw.len(), gmail.mail.iter().filter(|m| m.2).count(), "a source for each inbox message");
    assert!(s.raw.values().all(|n| *n == 1), "a source paid for again");
}

/// 3,000 messages, 600 of them in the inbox: Gmail never refuses, rows come at once and
/// keep coming, and it takes about what the quota allows.
#[tokio::test(start_paused = true)]
async fn prv_39_a_first_sync_stays_inside_the_quota() {
    let gmail = Arc::new(Gmail::new(3_000, 600));
    let (run, store) = first_sync(&gmail).await;
    assert_eq!(gmail.seen.lock().unwrap().refused, 0);
    everything_once(&gmail, &store);
    assert!(run.first_rows < Duration::from_secs(5), "first rows after {:?}", run.first_rows);
    assert!(run.first_page < Duration::from_secs(60), "first page after {:?}", run.first_page);
    assert!(run.still < Duration::from_secs(20), "the count stood still for {:?}", run.still);
    // 432 recent inbox messages at 60 units, 2,568 rows at 20: 13 minutes at the whole
    // quota. Then 168 older sources, 2 more.
    assert!(run.took < Duration::from_secs(18 * 60), "took {:?}", run.took);
    assert!(run.sources < Duration::from_secs(22 * 60), "sources after {:?}", run.sources);
}

/// During all of it, a message the user opens comes at once.
#[tokio::test(start_paused = true)]
async fn prv_39_a_message_opened_during_a_first_sync_comes_at_once() {
    let gmail = Arc::new(Gmail::new(1_500, 300));
    let opening = gmail.clone();
    let opened = tokio::spawn(async move {
        let mut slowest = Duration::ZERO;
        for i in 0..40 {
            tokio::time::sleep(Duration::from_millis(7_300)).await;
            let t0 = Instant::now();
            opening.call("messages/m", Some("raw"), 60).await.unwrap_or_else(|e| panic!("{i}: {e:?}"));
            slowest = slowest.max(t0.elapsed());
        }
        slowest
    });
    first_sync(&gmail).await;
    let slowest = opened.await.unwrap();
    assert!(slowest < Duration::from_millis(300), "waited {slowest:?}");
    assert_eq!(gmail.seen.lock().unwrap().refused, 0);
}

/// Gmail refuses now and then all the same: nothing is lost and nothing paid for twice.
#[tokio::test(start_paused = true)]
async fn prv_28_refusals_lose_nothing_and_cost_nothing_twice() {
    let gmail = Arc::new(Gmail { refuse_every: Some(97), ..Gmail::new(1_000, 300) });
    let (_, store) = first_sync(&gmail).await;
    assert!(gmail.seen.lock().unwrap().refused >= 10);
    everything_once(&gmail, &store);
}

/// Every cost in the table is half of what Gmail charges: the sync still gets there, at
/// a good part of the pace that is possible, and Gmail has to refuse only now and then.
#[tokio::test(start_paused = true)]
async fn prv_28_a_first_sync_finishes_when_gmail_charges_double() {
    let gmail = Arc::new(Gmail { charges: 2, ..Gmail::new(2_000, 400) });
    let (run, store) = first_sync(&gmail).await;
    everything_once(&gmail, &store);
    let refused = gmail.seen.lock().unwrap().refused;
    let minutes = run.took.as_secs() / 60;
    // 2,000 messages, 400 of them whole: 112,000 units as Gmail counts, 19 minutes at the
    // whole quota.
    assert!(minutes < 35, "{minutes} minutes");
    assert!(refused as u64 <= 3 * minutes, "{refused} refusals in {minutes} minutes");
}
