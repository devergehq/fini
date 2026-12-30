//! Clock and per-account auth, injected into the engine so tests control time and the
//! browser.

use async_trait::async_trait;
use fini_gmail::oauth::{self, AuthFlowError, AuthRequestOptions, BrowserOpener};
use fini_gmail::{GoogleCredentials, GoogleEndpoints};
use fini_provider::AuthFailure;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Wall-clock milliseconds since the Unix epoch.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
    }
}

/// A clock tests advance by hand.
pub struct ManualClock(AtomicU64);

impl ManualClock {
    pub fn new(start_ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(start_ms)))
    }
    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
    pub fn set(&self, ms: u64) {
        self.0.store(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReauthError {
    /// The provider refused interactively; the failure decides the new state.
    Refused(AuthFailure),
    /// The sign-in was abandoned or timed out; the account stays in `needs_reauth`.
    NotCompleted(String),
    /// The sign-in finished, but not provably for this account: nothing was
    /// changed. Holds what to tell the user.
    OtherAccount(String),
}

/// An account's credentials as sync needs them.
#[async_trait]
pub trait AccountAuth: Send + Sync {
    fn client_id(&self) -> String;
    /// Unix seconds the stored refresh token was issued.
    fn refresh_issued_at(&self) -> Option<u64>;
    fn refresh_token_expires_in(&self) -> Option<u64>;
    /// Runs the interactive sign-in (opens the browser) and installs the new tokens.
    async fn reauthenticate(&self) -> Result<(), ReauthError>;
}

/// Gmail's `AccountAuth`: OAuth with PKCE and the loopback redirect.
pub struct GmailAuth {
    pub creds: Arc<GoogleCredentials>,
    pub http: fini_gmail::Http,
    pub endpoints: GoogleEndpoints,
    pub opener: Arc<dyn BrowserOpener>,
    pub clock: Arc<dyn Clock>,
    /// The account's address; `None` only while it is being added.
    pub login_hint: Option<String>,
}

#[async_trait]
impl AccountAuth for GmailAuth {
    fn client_id(&self) -> String {
        self.creds.client_id()
    }
    fn refresh_issued_at(&self) -> Option<u64> {
        let g = self.creds.grant_info();
        (g.refresh_issued_at > 0).then_some(g.refresh_issued_at)
    }
    fn refresh_token_expires_in(&self) -> Option<u64> {
        self.creds.grant_info().refresh_token_expires_in
    }
    async fn reauthenticate(&self) -> Result<(), ReauthError> {
        let opts = AuthRequestOptions { login_hint: self.login_hint.clone(), extra_scopes: self.creds.optional_scopes() };
        let client = self.creds.client();
        match oauth::sign_in(&self.http, &self.endpoints, &client, self.opener.as_ref(), &opts, oauth::LOOPBACK_TIMEOUT).await {
            Ok(r) => {
                if let Some(own) = &self.login_hint {
                    match r.tokens.id_token.as_deref().and_then(oauth::id_token_email) {
                        Some(e) if e == own.trim().to_lowercase() => {}
                        Some(e) => return Err(ReauthError::OtherAccount(format!("You signed in as {e}, so nothing was changed. Sign in again and choose {own}."))),
                        None => return Err(ReauthError::OtherAccount(format!("Google didn't say which account you signed in to, so nothing was changed. Sign in again and choose {own}."))),
                    }
                }
                self.creds.install(&r.tokens, self.clock.now_ms() / 1000).await;
                Ok(())
            }
            Err(AuthFlowError::Refused(f)) => Err(ReauthError::Refused(f)),
            Err(e) => Err(ReauthError::NotCompleted(e.to_string())),
        }
    }
}

/// Re-exported for callers that build a `GmailAuth` with a custom timeout.
pub const LOOPBACK_TIMEOUT: Duration = oauth::LOOPBACK_TIMEOUT;
