//! Per-account Google credentials: the OAuth client reference, the refresh token in the
//! `SecretStore` (one per account per client: a re-auth replaces it), and a cached access
//! token refreshed on demand.

use crate::oauth::{self, GoogleEndpoints, GoogleOAuthClient, TokenError};
use crate::wire::TokenResponse;
use fini_core::{SecretKey, SecretStore, SecretValue};
use fini_provider::AuthFailure;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

#[derive(Clone, Debug)]
struct AccessToken {
    token: String,
    expires_at: Instant,
}

/// When the stored refresh token was issued, and any lifetime the token endpoint gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct GrantInfo {
    /// Unix seconds.
    pub refresh_issued_at: u64,
    pub refresh_token_expires_in: Option<u64>,
}

pub struct GoogleCredentials {
    client: std::sync::Mutex<GoogleOAuthClient>,
    secrets: Arc<dyn SecretStore>,
    refresh_key: SecretKey,
    cached: Mutex<Option<AccessToken>>,
    grant: std::sync::Mutex<GrantInfo>,
    /// Whether the grant covers the calendar scopes (REQ-PRV-31).
    calendar: std::sync::atomic::AtomicBool,
}

impl GoogleCredentials {
    /// `refresh_key` is the account's `SecretStore` item for its refresh token
    /// (`SecretKind::GoogleRefreshToken`, scoped to the account).
    pub fn new(client: GoogleOAuthClient, secrets: Arc<dyn SecretStore>, refresh_key: SecretKey) -> Self {
        Self {
            client: std::sync::Mutex::new(client),
            secrets,
            refresh_key,
            cached: Mutex::new(None),
            grant: std::sync::Mutex::new(GrantInfo::default()),
            calendar: Default::default(),
        }
    }

    pub fn client(&self) -> GoogleOAuthClient {
        self.client.lock().unwrap().clone()
    }

    pub fn client_id(&self) -> String {
        self.client.lock().unwrap().client_id.clone()
    }

    /// Replaces the OAuth client (per-account override, REQ-PRV-07 Google case). The old
    /// access token is dropped; the caller re-authenticates to get a refresh token for it.
    pub fn set_client(&self, client: GoogleOAuthClient) {
        *self.client.lock().unwrap() = client;
        if let Ok(mut c) = self.cached.try_lock() {
            *c = None;
        }
    }

    pub fn grant_info(&self) -> GrantInfo {
        *self.grant.lock().unwrap()
    }

    pub fn set_grant_info(&self, g: GrantInfo) {
        *self.grant.lock().unwrap() = g;
    }

    pub fn calendar_granted(&self) -> bool {
        self.calendar.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// What was known at launch, before Google has answered; a token response
    /// without the scope corrects it.
    pub fn set_calendar_granted(&self, on: bool) {
        self.calendar.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Only a sign-in may turn the calendar on: a refresh repeats what Google
    /// once granted, which the user may since have removed in Fini.
    fn note_scope(&self, tokens: &TokenResponse, signed_in: bool) {
        if let Some(s) = &tokens.scope {
            let has = oauth::has_scope(s, oauth::CALENDAR_EVENTS);
            self.set_calendar_granted(has && (signed_in || self.calendar_granted()));
        }
    }

    /// The optional scopes a re-authentication must ask for again, so signing
    /// in again never drops the calendar.
    pub fn optional_scopes(&self) -> Vec<String> {
        if self.calendar_granted() { oauth::CALENDAR_SCOPES.map(String::from).to_vec() } else { vec![] }
    }

    pub fn refresh_key(&self) -> &SecretKey {
        &self.refresh_key
    }

    /// Stores a token response from a sign-in or re-auth. The refresh token replaces the
    /// one stored for this account (never a second one).
    pub async fn install(&self, tokens: &TokenResponse, now_unix: u64) {
        self.note_scope(tokens, true);
        if let Some(rt) = &tokens.refresh_token {
            let _ = self.secrets.put(&self.refresh_key, &SecretValue::from(rt.as_str()));
            self.set_grant_info(GrantInfo {
                refresh_issued_at: now_unix,
                refresh_token_expires_in: tokens.refresh_token_expires_in,
            });
        }
        *self.cached.lock().await = Some(AccessToken {
            token: tokens.access_token.clone(),
            expires_at: Instant::now() + Duration::from_secs(tokens.expires_in.saturating_sub(60)),
        });
    }

    /// Drops the cached access token so the next call refreshes.
    pub async fn invalidate(&self) {
        *self.cached.lock().await = None;
    }

    /// A valid access token, refreshing if needed.
    pub async fn access_token(
        &self,
        http: &reqwest::Client,
        endpoints: &GoogleEndpoints,
    ) -> Result<String, TokenError> {
        let mut cached = self.cached.lock().await;
        if let Some(t) = cached.as_ref() {
            if Instant::now() < t.expires_at {
                return Ok(t.token.clone());
            }
        }
        let rt = self
            .secrets
            .get(&self.refresh_key)
            .ok()
            .flatten()
            .and_then(|v| String::from_utf8(v.expose().to_vec()).ok())
            .ok_or(TokenError::Auth(AuthFailure::InvalidGrant { code: "no_refresh_token".into() }))?;
        let client = self.client();
        let resp = oauth::refresh(http, endpoints, &client, &rt).await?;
        self.note_scope(&resp, false);
        if let Some(new_rt) = &resp.refresh_token {
            let _ = self.secrets.put(&self.refresh_key, &SecretValue::from(new_rt.as_str()));
        }
        let token = resp.access_token.clone();
        *cached = Some(AccessToken {
            token: token.clone(),
            expires_at: Instant::now() + Duration::from_secs(resp.expires_in.saturating_sub(60)),
        });
        Ok(token)
    }
}
