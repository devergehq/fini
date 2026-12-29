//! fini-core: the domain model every other Fini crate shares.
//!
//! See `docs/spec/14-platform-architecture.md` ("Crate layout"). This crate
//! has no IO, no gpui and no tokio: it holds types, pure rules and trait
//! declarations only.
//!
//! - [`account`]: accounts, [`account::Ownership`] (Mine / Administered /
//!   Client) and the derived data-owner class (15 D7).
//! - [`mail`]: messages, threads, addresses.
//! - [`label`]: the unified label model (Gmail system labels, `Fini/*`,
//!   `ai/*`, user labels).
//! - [`class`]: the four mail classes of 03 and the thread placement rule.
//! - [`triage`]: triage actions and their invertible label deltas.
//! - [`undo`]: the single session undo stack (03 REQ-TRI-25).
//! - [`caller`]: the `Caller` / `HumanCaller` capability (15 D5, decisions D32).
//! - [`secret`]: the `SecretStore` trait and zeroizing secret types (15 D1).
//! - [`security`]: pure security policy (auth verdicts, phishing warnings,
//!   remote content and trackers, read receipts, log redaction).
//! - [`wipe`]: the wipe report.
//! - [`fault`]: tests only, a message that stops one step.
//! - [`rev`]: whether a store changed since something was derived from it.
//! - [`send`]: the `SendProvider` trait declaration (implemented only in
//!   fini-send) and the `HumanCaller`-gated `send` entry point.

pub mod account;
pub mod caller;
pub mod class;
pub mod fault;
pub mod guard;
pub mod ids;
pub mod label;
pub mod mail;
pub mod rev;
pub mod secret;
pub mod security;
pub mod send;
pub mod triage;
pub mod undo;
pub mod wipe;

pub use account::{Account, AccountState, DataOwnerClass, Ownership, ProviderKind, StateStorage};
pub use caller::{AgentCaller, Caller, HumanCaller, HumanOnlyAction};
pub use class::MailClass;
pub use ids::{AccountId, DraftId, LabelId, MessageId, ThreadId};
pub use label::Label;
pub use mail::{Address, Message, Thread};
pub use secret::{AccessToken, SecretKey, SecretKind, SecretStore, SecretStoreError, SecretValue};
pub use send::{send, OutgoingMessage, SendError, SendProvider, SendReceipt};
pub use triage::{LabelDelta, TriageAction};
pub use undo::{UndoEntry, UndoStack};
