//! fini-gmail: the Gmail REST provider (docs/spec/14-platform-architecture.md "Crate
//! layout", docs/spec/02-accounts-providers.md). `history.list` incremental sync,
//! `batchModify`, drafts, send-as import and OAuth (PKCE + loopback). **No send code**
//! (D32): sending lives only in `fini-send`.

pub mod calendar;
pub mod credentials;
pub mod oauth;
pub mod onboarding;
pub mod pace;
pub mod provider;
pub mod revoke;
pub mod wire;

#[cfg(feature = "test-support")]
pub mod mock;

pub use credentials::{GoogleCredentials, GrantInfo};
pub use oauth::{GoogleEndpoints, GoogleOAuthClient, BASE_SCOPES};
pub use provider::GmailProvider;
pub use revoke::revoke_grant;

/// The HTTP client Fini uses for Google. TLS via rustls.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Fini")
        .build()
        .expect("http client")
}
