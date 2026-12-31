//! The integration seam: fini-sync, fini-rules and fini-triage composed
//! into the running app (owner: build-inbox-integration).
//!
//! - [`item`]: `fini_rules::MailItem` at ingest, with local DKIM/DMARC.
//! - [`engine`]: [`Integration`] (sync side) and [`Hub`] (shared with the UI),
//!   and [`OutboxSink`], triage's `LabelSink` over sync's outbox.
//! - [`guard`]: what lets sync go on after a panic in one account's part.
//! - [`mirror`]: the triage model into the shell's `Mailbox`.
//! - [`runtime`]: the one async executor, [`spawn`], and [`boot`].
//! - [`saved`]: each account's triage state in its store, across relaunches.
//! - [`waiting`]: the changes the outbox does not have yet, in the store too.
//! - [`search`]: live search over the hub's providers ([`search::HubBackend`]).

pub mod engine;
pub mod guard;
pub mod item;
pub mod mirror;
pub mod offline;
pub mod runtime;
pub mod saved;
pub mod search;
pub mod take_in;
pub mod waiting;

pub use engine::{Cmd, Hub, Integration, Notifier, OutboxSink, PlatformNotifier, RecordingNotifier};
pub use runtime::{boot, claim_human, hub, install, spawn, Boot};
