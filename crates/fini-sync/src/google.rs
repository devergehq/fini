//! Google accounts composed here, so `fini-app` adds, signs in and removes them through
//! `fini-provider`'s trait and this crate's own types, and never names the provider crate
//! (REQ-PRV-01, D120).

use crate::auth::{AccountAuth, Clock, GmailAuth};
use fini_core::wipe::{RevokeOutcome, WipeReport};
use fini_core::SecretStore;
use fini_gmail::{GmailProvider, GoogleCredentials, GoogleEndpoints, GoogleOAuthClient};
use fini_provider::calendar::CalendarApi;
use fini_provider::{AccountId, Provider};
use std::sync::Arc;
use url::Url;

/// Opens the system browser for the OAuth consent page.
pub use fini_gmail::oauth::BrowserOpener;

/// Where an account's Google endpoints are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GoogleOrigin {
    /// Google's production endpoints.
    #[default]
    Google,
    /// Every endpoint on one origin: the test mock (`test_support::MockGmail::origin`).
    Local(Url),
}

impl GoogleOrigin {
    fn endpoints(&self) -> GoogleEndpoints {
        match self {
            GoogleOrigin::Google => GoogleEndpoints::default(),
            GoogleOrigin::Local(u) => GoogleEndpoints::on_origin(u),
        }
    }
}

/// Everything needed to build one Google account, with no provider-crate types in it.
pub struct GoogleAccountSpec {
    pub account: AccountId,
    /// The account's primary address (the OAuth login hint and send-as primary).
    pub address: String,
    /// The user's own Desktop OAuth client (D2).
    pub client_id: String,
    pub client_secret: String,
    pub origin: GoogleOrigin,
    /// Holds the refresh token under the account's key.
    pub secrets: Arc<dyn SecretStore>,
    pub opener: Arc<dyn BrowserOpener>,
    pub clock: Arc<dyn Clock>,
    /// The account had the calendar permission when last seen (REQ-PRV-31).
    pub calendar_granted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleAccountError(pub String);

impl std::fmt::Display for GoogleAccountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for GoogleAccountError {}

/// The provider and auth handle for one Google account, ready for
/// `AccountSync::new` (or fini-app's `Integration::add_account`).
pub fn google_account(spec: GoogleAccountSpec) -> Result<(Arc<dyn Provider>, Arc<dyn AccountAuth>), GoogleAccountError> {
    let a = google_account_parts(spec)?;
    Ok((a.provider, a.auth))
}

/// One Google account's handles: the provider, its sign-in, and fresh access tokens for
/// the send path (fini-app wraps [`GoogleAccessTokens`] as fini-send's token source,
/// so this crate never links send code, D32).
pub struct GoogleAccount {
    pub provider: Arc<dyn Provider>,
    pub auth: Arc<dyn AccountAuth>,
    pub tokens: Arc<GoogleAccessTokens>,
    pub calendar: Arc<dyn CalendarApi>,
}

/// Why an access token could not be had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessTokenError {
    /// The grant is gone or refused: the account needs signing in again.
    Auth(String),
    /// Offline or a server error: try again later.
    Transient(String),
}

/// Fresh access tokens for one Google account, refreshed from its stored refresh token.
pub struct GoogleAccessTokens {
    creds: Arc<GoogleCredentials>,
    http: fini_gmail::Http,
    endpoints: GoogleEndpoints,
}

impl GoogleAccessTokens {
    pub async fn access_token(&self) -> Result<String, AccessTokenError> {
        match self.creds.access_token(&self.http, &self.endpoints).await {
            Ok(t) => Ok(t),
            Err(fini_gmail::oauth::TokenError::Auth(f)) => Err(AccessTokenError::Auth(format!("{f:?}"))),
            Err(e) => Err(AccessTokenError::Transient(e.to_string())),
        }
    }

    /// The origin Gmail's API is served from, for the send path's base URL.
    pub fn api_base(&self) -> String {
        self.endpoints.api.to_string()
    }
}

/// [`google_account`], also returning the account's access-token handle.
pub fn google_account_parts(spec: GoogleAccountSpec) -> Result<GoogleAccount, GoogleAccountError> {
    parts_over(spec, fini_gmail::http_client())
}

pub(crate) fn parts_over(spec: GoogleAccountSpec, http: fini_gmail::Http) -> Result<GoogleAccount, GoogleAccountError> {
    let client = GoogleOAuthClient::new(&spec.client_id, &spec.client_secret).map_err(|e| GoogleAccountError(e.to_string()))?;
    let endpoints = spec.origin.endpoints();
    let creds = Arc::new(GoogleCredentials::new(client, spec.secrets, fini_gmail::onboarding::refresh_token_key(&spec.account)));
    creds.set_calendar_granted(spec.calendar_granted);
    let provider: Arc<dyn Provider> = Arc::new(GmailProvider::new(http.clone(), endpoints.clone(), creds.clone(), spec.address.clone()));
    let tokens = Arc::new(GoogleAccessTokens { creds: creds.clone(), http: http.clone(), endpoints: endpoints.clone() });
    let clock = spec.clock.clone();
    let calendar: Arc<dyn CalendarApi> = Arc::new(fini_gmail::calendar::GoogleCalendar {
        http: http.clone(),
        endpoints: endpoints.clone(),
        creds: creds.clone(),
        opener: spec.opener.clone(),
        address: spec.address.clone(),
        now: Arc::new(move || clock.now_ms() / 1000),
    });
    let auth: Arc<dyn AccountAuth> =
        Arc::new(GmailAuth { creds, http, endpoints, opener: spec.opener, clock: spec.clock, login_hint: (!spec.address.is_empty()).then_some(spec.address) });
    Ok(GoogleAccount { provider, auth, tokens, calendar })
}

/// The Google OAuth client every Google account uses (REQ-PRV-32): the one the user
/// entered, if any, else the client read from a client file at launch (REQ-PRV-03,
/// D128). `None` when neither exists: Add Google Account then shows the client step.
pub fn google_shared_client(secrets: &dyn SecretStore) -> Option<(String, String)> {
    let reg = fini_gmail::onboarding::GoogleClientRegistry::new(secrets);
    reg.load(&fini_gmail::onboarding::ClientRef(fini_gmail::onboarding::shared_client_key()))
        .map(|c| (c.client_id, c.client_secret))
        .or_else(|| FILE_CLIENT.get().cloned())
}

static FILE_CLIENT: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();

/// The client ID and secret in a client JSON downloaded from Google Cloud's
/// Credentials page (`{"installed": {...}}` for a desktop client, or `{"web": {...}}`).
pub fn parse_google_client_json(bytes: &[u8]) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let c = v.get("installed").or_else(|| v.get("web"))?;
    let id = c.get("client_id")?.as_str()?.trim();
    let secret = c.get("client_secret")?.as_str()?.trim();
    GoogleOAuthClient::new(id, secret).ok().map(|c| (c.client_id, c.client_secret))
}

/// Read the first parseable client file in `candidates` and use it whenever no client
/// is stored (REQ-PRV-03, D128). Call once at launch; returns the path used. The
/// client is held in memory only: never written to the store or the Keychain.
pub fn use_google_client_file(candidates: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    for p in candidates {
        if let Some(c) = std::fs::read(p).ok().and_then(|b| parse_google_client_json(&b)) {
            let _ = FILE_CLIENT.set(c);
            return Some(p.clone());
        }
    }
    None
}

/// Store the shared Google OAuth client (REQ-PRV-32).
pub fn set_google_shared_client(secrets: &dyn SecretStore, client_id: &str, client_secret: &str) -> Result<(), GoogleAccountError> {
    let c = GoogleOAuthClient::new(client_id, client_secret).map_err(|e| GoogleAccountError(e.to_string()))?;
    fini_gmail::onboarding::GoogleClientRegistry::new(secrets).set_shared(&c);
    Ok(())
}

/// The key the account's refresh token is stored under.
pub fn google_refresh_token_key(account: &AccountId) -> fini_core::SecretKey {
    fini_gmail::onboarding::refresh_token_key(account)
}

/// "Remove account and wipe" for a Google account (REQ-SEC-28, REQ-SEC-29, REQ-SEC-30):
/// revoke the grant at Google's revoke endpoint first, while the refresh token still exists,
/// then wipe the store and the Keychain items with that outcome in the report. The wipe runs
/// whatever the revoke did; an unreachable Google shows as "Revoke failed" in the report.
/// `keep_grant`: the same address is in Fini again, under another id. Then
/// the token is only deleted: "Revocation removes all OAuth 2.0 scopes
/// previously granted to a project, invalidating any issued access or refresh
/// tokens for all clients registered under that project"
/// (developers.google.com/identity/protocols/oauth2/native-app, "Token
/// revocation", page of 2026-12-10, read 2026-12-27), the new account's too.
pub async fn remove_google_account(
    store: &fini_store::Store,
    secrets: &dyn SecretStore,
    origin: &GoogleOrigin,
    account: &AccountId,
    keep_grant: bool,
) -> Result<WipeReport, fini_store::StoreError> {
    let revoke = if keep_grant {
        Some(RevokeOutcome::Kept)
    } else {
        fini_gmail::revoke_grant(&fini_gmail::http_client(), &origin.endpoints(), secrets, account).await
    };
    store.wipe_account(account, secrets, revoke)
}
