//! The send outbox (REQ-PLT-17). A send attempted while offline waits here, visible and
//! cancellable. On reconnect it is sent if it was queued less than 24 hours ago; older items
//! wait for the user to confirm ("Send now?").
//!
//! The outbox is a value the app owns and persists through the store
//! ([`Outbox::items`] / [`Outbox::restore`]); flushing it needs a `HumanCaller`.

use std::time::Duration;

use fini_core::{HumanCaller, OutgoingMessage, SendError, SendProvider, SendReceipt};

/// Older than this, a queued send is not sent automatically.
pub const AUTO_SEND_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutboxState {
    /// Will be sent on the next flush.
    Pending,
    /// Queued 24 hours ago or more: shown as "Send now?".
    AwaitingConfirmation,
    /// The provider refused it; shown with the reason until the user acts.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboxItem {
    pub id: u64,
    pub message: OutgoingMessage,
    /// Milliseconds since the Unix epoch.
    pub queued_at_ms: i64,
    pub state: OutboxState,
    /// The user confirmed a stale item: send it despite its age.
    pub confirmed: bool,
}

impl OutboxItem {
    pub fn label(&self) -> &'static str {
        match self.state {
            OutboxState::Pending => "Waiting to send",
            OutboxState::AwaitingConfirmation => "Send now?",
            OutboxState::Failed(_) => "Not sent",
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct FlushReport {
    pub sent: Vec<(u64, SendReceipt)>,
    /// Still pending after a transient failure (still offline).
    pub retry: Vec<u64>,
    pub awaiting_confirmation: Vec<u64>,
    pub failed: Vec<u64>,
    pub auth_expired: bool,
}

#[derive(Default, Debug)]
pub struct Outbox {
    items: Vec<OutboxItem>,
    next_id: u64,
}

impl Outbox {
    pub fn restore(items: Vec<OutboxItem>) -> Self {
        let next_id = items.iter().map(|i| i.id + 1).max().unwrap_or(0);
        Outbox { items, next_id }
    }

    /// What the Outbox view lists, oldest first.
    pub fn items(&self) -> &[OutboxItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Queues a send the user made (Send pressed while offline, or a send that failed
    /// transiently).
    pub fn enqueue(&mut self, _caller: &HumanCaller, message: OutgoingMessage, now_ms: i64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(OutboxItem { id, message, queued_at_ms: now_ms, state: OutboxState::Pending, confirmed: false });
        id
    }

    /// Cancels a queued send. Anything still in the outbox has not been sent, so it can
    /// always be cancelled; returns the message so compose can reopen it as a draft.
    pub fn cancel(&mut self, id: u64) -> Option<OutgoingMessage> {
        let pos = self.items.iter().position(|i| i.id == id)?;
        Some(self.items.remove(pos).message)
    }

    /// The user answered "Send now?" with yes.
    pub fn confirm(&mut self, _caller: &HumanCaller, id: u64) -> bool {
        match self.items.iter_mut().find(|i| i.id == id) {
            Some(item) => {
                item.confirmed = true;
                item.state = OutboxState::Pending;
                true
            }
            None => false,
        }
    }

    fn too_old(item: &OutboxItem, now_ms: i64) -> bool {
        !item.confirmed && now_ms - item.queued_at_ms >= AUTO_SEND_MAX_AGE.as_millis() as i64
    }

    /// Called on reconnect (and on each sync tick while items remain). Sends in queue order.
    pub async fn flush(&mut self, caller: &HumanCaller, provider: &dyn SendProvider, now_ms: i64) -> FlushReport {
        let mut report = FlushReport::default();
        let mut keep = Vec::with_capacity(self.items.len());
        let mut stop = false;
        for mut item in std::mem::take(&mut self.items) {
            if stop || item.state != OutboxState::Pending {
                keep.push(item);
                continue;
            }
            if Self::too_old(&item, now_ms) {
                item.state = OutboxState::AwaitingConfirmation;
                report.awaiting_confirmation.push(item.id);
                keep.push(item);
                continue;
            }
            match fini_core::send(caller, provider, item.message.clone()).await {
                Ok(receipt) => report.sent.push((item.id, receipt)),
                Err(SendError::Transient(_)) => {
                    // Still offline: keep this and everything after it, in order.
                    report.retry.push(item.id);
                    keep.push(item);
                    stop = true;
                }
                Err(SendError::AuthExpired) => {
                    report.auth_expired = true;
                    report.retry.push(item.id);
                    keep.push(item);
                    stop = true;
                }
                // This queue cannot look in Sent, so an unconfirmed send is never
                // tried again by itself.
                Err(e @ (SendError::Rejected(_) | SendError::DraftGone | SendError::Unconfirmed(_))) => {
                    item.state = OutboxState::Failed(match e {
                        SendError::Rejected(why) => why,
                        e => e.to_string(),
                    });
                    report.failed.push(item.id);
                    keep.push(item);
                }
            }
        }
        self.items = keep;
        report
    }
}
