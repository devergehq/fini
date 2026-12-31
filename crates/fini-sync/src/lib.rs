//! fini-sync: the sync scheduler, outbox replay of label operations, backoff and
//! per-account status (docs/spec/14-platform-architecture.md "Crate layout";
//! 02-accounts-providers.md; REQ-PLT-16, REQ-PLT-18).
//!
//! It is also where concrete providers are composed (`gmail_account`), so `fini-app`
//! and `fini-mcp` work through `fini-provider`'s trait and never name a provider
//! crate (REQ-PRV-01).

pub mod auth;
pub mod backoff;
pub mod durable;
pub mod engine;
pub mod google;
pub mod raw;
pub mod status;
pub mod store;
#[cfg(feature = "test-support")]
pub mod test_support;

pub use auth::{AccountAuth, Clock, GmailAuth, ManualClock, SystemClock};
pub use fini_gmail::pace::{with_priority, Priority};
pub use fini_gmail::provider::fill_from_source;
pub use engine::{is_rejection, AccountSync, ReauthOutcome, RejectedOp, SharedTxtSource, SyncManager, DEFAULT_POLL_MS, NEVER_MS, ROUND_MS};
/// The production DNS TXT source for local DKIM/DMARC verification (REQ-SEC-14).
pub use fini_mime::localauth::{SystemTxtSource, TxtSource};
pub use google::{
    google_account, google_account_parts, google_refresh_token_key, google_shared_client, parse_google_client_json, remove_google_account, set_google_shared_client, use_google_client_file, AccessTokenError,
    BrowserOpener, GoogleAccessTokens, GoogleAccount, GoogleAccountError, GoogleAccountSpec, GoogleOrigin,
};
pub use status::{AccountStatus, Banner, BannerAction, SyncState};
pub use raw::{MemoryRawCache, RawCache};
pub use store::{FullSyncPhase, MemorySyncStore, SyncStore};

use fini_gmail::{GmailProvider, GoogleCredentials, GoogleEndpoints, GoogleOAuthClient};
use fini_provider::AccountId;
use std::sync::Arc;

/// Everything needed to sync one Google account.
pub struct GmailAccountConfig {
    pub account: AccountId,
    pub display_name: String,
    pub address: String,
    pub client: GoogleOAuthClient,
    pub endpoints: GoogleEndpoints,
    pub secrets: Arc<dyn fini_core::SecretStore>,
    pub opener: Arc<dyn BrowserOpener>,
    pub clock: Arc<dyn Clock>,
    pub store: Arc<dyn SyncStore>,
}

/// Builds a Gmail account's sync engine. Returns the credentials too, so the caller can
/// install tokens from the first sign-in.
pub fn gmail_account(cfg: GmailAccountConfig) -> (AccountSync, Arc<GoogleCredentials>) {
    let http = fini_gmail::http_client();
    let creds = Arc::new(GoogleCredentials::new(
        cfg.client,
        cfg.secrets,
        fini_gmail::onboarding::refresh_token_key(&cfg.account),
    ));
    let provider = Arc::new(GmailProvider::new(http.clone(), cfg.endpoints.clone(), creds.clone(), cfg.address.clone()));
    let auth = Arc::new(GmailAuth {
        creds: creds.clone(),
        http,
        endpoints: cfg.endpoints,
        opener: cfg.opener,
        clock: cfg.clock.clone(),
        login_hint: Some(cfg.address),
    });
    (AccountSync::new(cfg.account, cfg.display_name, provider, cfg.store, auth, cfg.clock), creds)
}
