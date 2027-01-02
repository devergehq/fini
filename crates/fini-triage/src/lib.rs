//! fini-triage: 03's triage loop as plain Rust, testable without GPUI.
//!
//! - [`model`]: the inbox of classified messages and threads.
//! - [`view`]: views, thread placement, the Critical band, rows, the empty
//!   state.
//! - [`engine`]: ingest through the pipeline, triage actions (optimistic,
//!   queued, undoable), Screener decisions, snooze waking, bulk.
//! - [`queue`]: the provider queue with batching, retry and revert.
//! - [`screener`]: screened-in lists, decisions and seeding.
//! - [`snooze`], [`notify`], [`counts`], [`nav`], [`state`].

mod changes;
pub mod counts;
pub mod engine;
pub mod model;
pub mod nav;
pub mod notify;
pub mod queue;
pub mod screener;
mod senders;
pub mod snooze;
pub mod state;
pub mod view;

pub use counts::{BadgeSource, SidebarCounts};
pub use engine::{lane_name, AllowedSender, IngestOutcome, MarkAllConfirm, Toast, Triage, TriageSettings, UiState};
pub use model::{AccountHealth, AccountInfo, Inbox, MessageKey, ThreadKey};
pub use nav::GoTo;
pub use notify::{Alert, NotificationRequest, NotifyPolicy, QuietRange, Standing};
pub use queue::{Batch, Kept, LabelSink, OpQueue, ProviderError};
pub use screener::{Decision, ScreenerBook};
pub use snooze::SnoozePreset;
pub use state::TriageState;
pub use view::{AccountFilter, CriticalBand, EmptyState, ListModel, Row, View};
