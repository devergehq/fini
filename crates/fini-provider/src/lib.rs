//! fini-provider: `trait Provider` and the unified label/folder model
//! (docs/spec/14-platform-architecture.md "Crate layout", docs/spec/02-accounts-providers.md).
//!
//! The trait covers read, sync, labels and drafts. It has **no send method**: send code
//! lives only in `fini-send` (decisions.md D32, REQ-PLT-24).
//!
//! Until `fini-core`'s domain types land, the types the provider layer needs are defined
//! here and kept provider-scoped, so the core types can replace them without a name clash.

pub mod accounts;
pub mod also_in;
pub mod auth_errors;
pub mod calendar;
pub mod catalog;
pub mod imap_policy;
pub mod model;
pub mod provider;
pub mod reply_from;
pub mod trust_boundary;

pub use auth_errors::{classify_google_oauth_error, classify_microsoft_oauth_error, AuthFailure};
pub use model::*;
pub use provider::{Provider, ProviderError, ProviderResult, WholeMessage};
