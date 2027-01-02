//! `fini-sendd` (14 Process model, D33, D85, REQ-PLT-25): sends due Gmail scheduled sends
//! while Fini is not running.
//!
//! The protocol:
//! 1. Take `writer.lock` non-blocking. If the app holds it, the app sends due messages
//!    itself: exit at once **without opening the store**.
//! 2. With the lock, open the scheduled-send queue (the store, keyed from the `SecretStore`).
//! 3. Send each due message through `fini-send`. A message more than 15 minutes overdue is
//!    never sent here; it is left for the app to ask about (05 REQ-CMP-33).
//! 4. Record each result, keep the launch agent registered only while sends remain, release
//!    the lock and exit.

pub mod store_queue;
pub use store_queue::{GoogleTokens, StoreQueue};

use std::path::Path;
use std::time::Duration;

use fini_core::{HumanCaller, OutgoingMessage, SendError, SendProvider, SendReceipt};
use fini_platform::lock::WriterLock;
use fini_platform::{sendagent, PlatformServices};

/// `fini-sendd` never sends a message more than this overdue (05 REQ-CMP-33).
pub const MAX_OVERDUE: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduledSend {
    pub id: String,
    pub message: OutgoingMessage,
    /// Milliseconds since the Unix epoch.
    pub due_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduledOutcome {
    Sent(SendReceipt),
    /// Refused by Gmail; the app shows it.
    Failed(String),
    /// More than 15 minutes late: left for the app to ask about.
    Overdue,
    /// Gmail no longer has the draft: left for the app to ask about.
    DraftGone,
    /// Transient failure: stays queued for the next run.
    Retry(String),
}

/// The store's scheduled-send queue, as `fini-sendd` sees it: read the due sends and the
/// drafts they reference, write results to the queue and the event log. Implemented over
/// `fini-store`; tests use an in-memory queue.
pub trait ScheduledQueue {
    fn due(&mut self, now_ms: i64) -> Result<Vec<ScheduledSend>, String>;
    fn record(&mut self, id: &str, outcome: &ScheduledOutcome) -> Result<(), String>;
    /// Gmail scheduled sends still waiting (including overdue ones the app must ask about).
    fn remaining_gmail(&self) -> Result<usize, String>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// The app holds `writer.lock`; nothing was opened.
    AppRunning,
    /// The store can't be opened before the app has run. Nothing was sent; a later run tries again.
    Later,
    Ran { sent: Vec<String>, overdue: Vec<String>, failed: Vec<String>, retry: Vec<String>, remaining: usize },
}

#[derive(Debug)]
pub enum RunError {
    Lock(std::io::Error),
    Queue(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Lock(e) => write!(f, "writer.lock: {e}"),
            RunError::Queue(e) => write!(f, "scheduled-send queue: {e}"),
        }
    }
}

/// One `fini-sendd` run. `open_queue` is called only while the lock is held.
pub async fn run<Q: ScheduledQueue>(
    store_dir: &Path,
    open_queue: impl FnOnce(&WriterLock) -> Result<Option<Q>, String>,
    caller: &HumanCaller,
    provider: &dyn SendProvider,
    platform: &dyn PlatformServices,
    now_ms: i64,
) -> Result<RunOutcome, RunError> {
    let Some(lock) = WriterLock::try_acquire(store_dir).map_err(RunError::Lock)? else {
        return Ok(RunOutcome::AppRunning);
    };
    let Some(mut queue) = open_queue(&lock).map_err(RunError::Queue)? else {
        return Ok(RunOutcome::Later);
    };
    let (mut sent, mut overdue, mut failed, mut retry) = (vec![], vec![], vec![], vec![]);
    for item in queue.due(now_ms).map_err(RunError::Queue)? {
        let outcome = if now_ms - item.due_at_ms > MAX_OVERDUE.as_millis() as i64 {
            overdue.push(item.id.clone());
            ScheduledOutcome::Overdue
        } else {
            match fini_core::send(caller, provider, item.message.clone()).await {
                Ok(receipt) => {
                    sent.push(item.id.clone());
                    ScheduledOutcome::Sent(receipt)
                }
                Err(SendError::Rejected(why)) => {
                    failed.push(item.id.clone());
                    ScheduledOutcome::Failed(why)
                }
                // It cannot look in Sent, so it never tries this one again by itself.
                Err(e @ SendError::Unconfirmed(_)) => {
                    failed.push(item.id.clone());
                    ScheduledOutcome::Failed(e.to_string())
                }
                Err(SendError::DraftGone) => {
                    failed.push(item.id.clone());
                    ScheduledOutcome::DraftGone
                }
                Err(e) => {
                    retry.push(item.id.clone());
                    ScheduledOutcome::Retry(e.to_string())
                }
            }
        };
        tracing::info!(id = %item.id, outcome = ?outcome_kind(&outcome), "scheduled send");
        queue.record(&item.id, &outcome).map_err(RunError::Queue)?;
    }
    let remaining = queue.remaining_gmail().map_err(RunError::Queue)?;
    if let Err(e) = sendagent::reconcile(platform, remaining) {
        tracing::warn!(error = %e, "could not update the send agent registration");
    }
    drop(queue);
    drop(lock);
    Ok(RunOutcome::Ran { sent, overdue, failed, retry, remaining })
}

fn outcome_kind(o: &ScheduledOutcome) -> &'static str {
    match o {
        ScheduledOutcome::Sent(_) => "sent",
        ScheduledOutcome::Failed(_) => "failed",
        ScheduledOutcome::Overdue => "overdue",
        ScheduledOutcome::DraftGone => "draft_gone",
        ScheduledOutcome::Retry(_) => "retry",
    }
}

/// An in-memory queue (tests, and the shape `fini-store`'s queue implements).
#[derive(Default, Debug)]
pub struct MemoryQueue {
    pub items: Vec<ScheduledSend>,
    pub results: Vec<(String, ScheduledOutcome)>,
}

impl ScheduledQueue for MemoryQueue {
    fn due(&mut self, now_ms: i64) -> Result<Vec<ScheduledSend>, String> {
        Ok(self.items.iter().filter(|i| i.due_at_ms <= now_ms).cloned().collect())
    }
    fn record(&mut self, id: &str, outcome: &ScheduledOutcome) -> Result<(), String> {
        if matches!(outcome, ScheduledOutcome::Sent(_) | ScheduledOutcome::Failed(_)) {
            self.items.retain(|i| i.id != id);
        }
        self.results.push((id.to_string(), outcome.clone()));
        Ok(())
    }
    fn remaining_gmail(&self) -> Result<usize, String> {
        Ok(self.items.len())
    }
}

/// The provider `fini-sendd` sends through: Gmail, with access tokens refreshed from the
/// refresh token in the shared Keychain access group (15 D1, REQ-PLT-27).
pub fn gmail_provider(tokens: std::sync::Arc<dyn fini_send::AccessTokenSource>) -> fini_send::GmailSendProvider {
    fini_send::GmailSendProvider::new(tokens)
}
