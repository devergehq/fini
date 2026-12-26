//! Google OAuth for an installed app: authorization code + PKCE (S256), loopback redirect
//! on `127.0.0.1` with an OS-assigned port (REQ-PRV-04, REQ-SEC-35), token exchange and
//! refresh. Every endpoint is configurable so tests run against the local mock.

use crate::wire::{TokenErrorResponse, TokenResponse};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use fini_provider::{classify_google_oauth_error, AuthFailure};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

/// The base grant: exactly these three scopes (REQ-PRV-04). Optional scopes are added
/// later in a second consent (REQ-PRV-31), never here.
pub const BASE_SCOPES: [&str; 3] = ["https://www.googleapis.com/auth/gmail.modify", "openid", "email"];

/// Read events and set the user's own answer (D179).
pub const CALENDAR_EVENTS: &str = "https://www.googleapis.com/auth/calendar.events";
/// The calendar's scopes, asked for together, once per account (D182): events,
/// and the list of shared and subscribed calendars.
pub const CALENDAR_SCOPES: [&str; 2] = [CALENDAR_EVENTS, "https://www.googleapis.com/auth/calendar.calendarlist.readonly"];

/// Whether a token response's space-separated `scope` holds `scope`.
pub fn has_scope(granted: &str, scope: &str) -> bool {
    granted.split_whitespace().any(|s| s == scope)
}

/// How long the loopback listener waits for the redirect (REQ-SEC-35).
pub const LOOPBACK_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoogleEndpoints {
    pub authorization: Url,
    pub token: Url,
    /// Gmail API origin; requests go to `{api}/gmail/v1/users/me/...`.
    pub api: Url,
    /// Calendar API origin; requests go to `{calendar}/calendar/v3/...`.
    pub calendar: Url,
    /// Token revocation (REQ-SEC-28).
    pub revoke: Url,
    /// The quota units a second each account's calls are paced to (REQ-PRV-39). Google's
    /// endpoints get 60 % of Gmail's 250; `0` paces nothing (a local mock has no quota).
    pub units_per_sec: u32,
}

impl Default for GoogleEndpoints {
    fn default() -> Self {
        Self {
            authorization: Url::parse("https://accounts.google.com/o/oauth2/v2/auth").expect("static url"),
            token: Url::parse("https://oauth2.googleapis.com/token").expect("static url"),
            api: Url::parse("https://gmail.googleapis.com").expect("static url"),
            calendar: Url::parse("https://www.googleapis.com").expect("static url"),
            revoke: Url::parse("https://oauth2.googleapis.com/revoke").expect("static url"),
            units_per_sec: crate::pace::DEFAULT_UNITS_PER_SEC,
        }
    }
}

impl GoogleEndpoints {
    /// All endpoints on one origin (the mock server).
    pub fn on_origin(origin: &Url) -> Self {
        Self {
            authorization: origin.join("/o/oauth2/v2/auth").expect("join"),
            token: origin.join("/token").expect("join"),
            api: origin.clone(),
            calendar: origin.clone(),
            revoke: origin.join("/revoke").expect("join"),
            units_per_sec: 0,
        }
    }
}

/// A user-supplied Desktop OAuth client (D2). Fini ships none (REQ-PRV-03).
#[derive(Clone, PartialEq, Eq)]
pub struct GoogleOAuthClient {
    pub client_id: String,
    pub client_secret: String,
}

impl std::fmt::Debug for GoogleOAuthClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleOAuthClient")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    #[error("enter your OAuth client ID")]
    EmptyClientId,
    #[error("enter your OAuth client secret")]
    EmptyClientSecret,
}

impl GoogleOAuthClient {
    pub fn new(client_id: &str, client_secret: &str) -> Result<Self, ClientError> {
        let (id, secret) = (client_id.trim(), client_secret.trim());
        if id.is_empty() {
            return Err(ClientError::EmptyClientId);
        }
        if secret.is_empty() {
            return Err(ClientError::EmptyClientSecret);
        }
        Ok(Self { client_id: id.to_string(), client_secret: secret.to_string() })
    }
}

/// A PKCE verifier and its S256 challenge (RFC 7636).
#[derive(Clone)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::getrandom(&mut buf).expect("OS randomness");
    URL_SAFE_NO_PAD.encode(buf)
}

impl Pkce {
    pub fn generate() -> Self {
        // 48 random bytes → 64 base64url chars, inside RFC 7636's 43..=128.
        Self::from_verifier(random_token(48))
    }

    pub fn from_verifier(verifier: String) -> Self {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self { verifier, challenge }
    }
}

pub fn new_state() -> String {
    random_token(24)
}

/// Options for one authorization request.
#[derive(Clone, Debug, Default)]
pub struct AuthRequestOptions {
    pub login_hint: Option<String>,
    /// Optional scopes on top of the base ones (REQ-PRV-31). Empty for a first sign-in.
    /// The request always names the full set: Google does not support incremental
    /// authorization (`include_granted_scopes`) for installed apps (D182).
    pub extra_scopes: Vec<String>,
}

/// Builds the authorization URL.
pub fn authorization_url(
    endpoints: &GoogleEndpoints,
    client: &GoogleOAuthClient,
    redirect_uri: &str,
    pkce: &Pkce,
    state: &str,
    opts: &AuthRequestOptions,
) -> Url {
    let mut scopes: Vec<&str> = BASE_SCOPES.to_vec();
    scopes.extend(opts.extra_scopes.iter().map(String::as_str));
    let mut url = endpoints.authorization.clone();
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &client.client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", &scopes.join(" "))
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", state)
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent");
        if let Some(h) = &opts.login_hint {
            q.append_pair("login_hint", h);
        }
    }
    url
}

/// The URL as it may be logged: `state` and `code_challenge` are redacted.
pub fn redact_for_log(url: &Url) -> String {
    let mut u = url.clone();
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| {
            let v = if k == "state" || k == "code_challenge" { "REDACTED".to_string() } else { v.into_owned() };
            (k.into_owned(), v)
        })
        .collect();
    u.query_pairs_mut().clear().extend_pairs(pairs);
    u.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthFlowError {
    #[error("sign-in timed out")]
    TimedOut,
    #[error("the provider refused sign-in: {0:?}")]
    Refused(AuthFailure),
    #[error("the provider returned error {0}")]
    ProviderError(String),
    #[error("io: {0}")]
    Io(String),
    #[error("token endpoint: {0}")]
    Token(String),
}

/// The loopback redirect listener (REQ-SEC-35): `127.0.0.1` only, OS-assigned port,
/// alive only while the flow is open, accepts the one redirect whose `state` matches.
pub struct LoopbackListener {
    listener: TcpListener,
    port: u16,
}

/// What the redirect carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    pub code: String,
}

impl LoopbackListener {
    pub async fn bind() -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        Ok(Self { listener, port })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn local_addr(&self) -> std::io::Result<std::net::SocketAddr> {
        self.listener.local_addr()
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Waits for the redirect. A request with a wrong or missing `state` gets an error page
    /// and the listener keeps waiting. The listener is dropped (port closed) on return.
    pub async fn wait(self, expected_state: &str, timeout: Duration) -> Result<Redirect, AuthFlowError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let accepted = tokio::time::timeout_at(deadline, self.listener.accept()).await;
            let (mut sock, _) = match accepted {
                Err(_) => return Err(AuthFlowError::TimedOut),
                Ok(Err(e)) => return Err(AuthFlowError::Io(e.to_string())),
                Ok(Ok(s)) => s,
            };
            let mut buf = vec![0u8; 8192];
            let mut n = 0;
            // Read the request head (the redirect is a bare GET).
            loop {
                let read = tokio::time::timeout_at(deadline, sock.read(&mut buf[n..])).await;
                match read {
                    Ok(Ok(0)) | Err(_) | Ok(Err(_)) => break,
                    Ok(Ok(k)) => {
                        n += k;
                        if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") || n == buf.len() {
                            break;
                        }
                    }
                }
            }
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let target = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
            let url = Url::parse(&format!("http://127.0.0.1{target}")).ok();
            let get = |k: &str| {
                url.as_ref()
                    .and_then(|u| u.query_pairs().find(|(kk, _)| kk == k).map(|(_, v)| v.into_owned()))
            };
            if get("state").as_deref() != Some(expected_state) {
                let _ = respond(&mut sock, 400, "Fini: this sign-in link does not match the open sign-in. You can close this tab.").await;
                continue;
            }
            if let Some(err) = get("error") {
                let _ = respond(&mut sock, 200, "Fini: sign-in was not completed. You can close this tab.").await;
                return Err(match classify_google_oauth_error(&err) {
                    Some(f) => AuthFlowError::Refused(f),
                    None => AuthFlowError::ProviderError(err),
                });
            }
            match get("code") {
                Some(code) => {
                    let _ = respond(&mut sock, 200, "Fini: signed in. You can close this tab and return to Fini.").await;
                    return Ok(Redirect { code });
                }
                None => {
                    let _ = respond(&mut sock, 400, "Fini: the redirect carried no code.").await;
                    continue;
                }
            }
        }
    }
}

async fn respond(sock: &mut tokio::net::TcpStream, status: u16, text: &str) -> std::io::Result<()> {
    let reason = if status == 200 { "OK" } else { "Bad Request" };
    let body = format!("<!doctype html><meta charset=utf-8><title>Fini</title><p>{text}</p>");
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    sock.write_all(resp.as_bytes()).await?;
    sock.shutdown().await
}

/// A token endpoint call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("auth failure {0:?}")]
    Auth(AuthFailure),
    #[error("offline: {0}")]
    Offline(String),
    #[error("token endpoint error {status}: {body}")]
    Other { status: u16, body: String },
}

async fn post_token(
    http: &reqwest::Client,
    endpoints: &GoogleEndpoints,
    form: &[(&str, &str)],
) -> Result<TokenResponse, TokenError> {
    let resp = http
        .post(endpoints.token.clone())
        .form(form)
        .send()
        .await
        .map_err(|e| TokenError::Offline(e.to_string()))?;
    let status = resp.status().as_u16();
    let body = resp.text().await.map_err(|e| TokenError::Offline(e.to_string()))?;
    if (200..300).contains(&status) {
        return serde_json::from_str(&body).map_err(|e| TokenError::Other { status, body: e.to_string() });
    }
    if let Ok(err) = serde_json::from_str::<TokenErrorResponse>(&body) {
        if let Some(f) = classify_google_oauth_error(&err.error) {
            return Err(TokenError::Auth(f));
        }
    }
    Err(TokenError::Other { status, body })
}

/// Exchanges the authorization code (with the PKCE verifier) for tokens.
pub async fn exchange_code(
    http: &reqwest::Client,
    endpoints: &GoogleEndpoints,
    client: &GoogleOAuthClient,
    code: &str,
    pkce: &Pkce,
    redirect_uri: &str,
) -> Result<TokenResponse, TokenError> {
    post_token(
        http,
        endpoints,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", &pkce.verifier),
            ("redirect_uri", redirect_uri),
            ("client_id", &client.client_id),
            ("client_secret", &client.client_secret),
        ],
    )
    .await
}

/// Refreshes an access token with the stored refresh token.
pub async fn refresh(
    http: &reqwest::Client,
    endpoints: &GoogleEndpoints,
    client: &GoogleOAuthClient,
    refresh_token: &str,
) -> Result<TokenResponse, TokenError> {
    post_token(
        http,
        endpoints,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", &client.client_id),
            ("client_secret", &client.client_secret),
        ],
    )
    .await
}

/// Opens a URL in the user's browser. The app passes `fini-platform`'s opener; tests pass
/// a fake that follows the mock's redirect.
#[async_trait::async_trait]
pub trait BrowserOpener: Send + Sync {
    async fn open(&self, url: &Url);
}

/// The account an ID token names, in lower case. The token came straight from the
/// token endpoint over TLS, so its signature needs no check (OpenID Connect §3.1.3.7).
pub fn id_token_email(jwt: &str) -> Option<String> {
    let payload = URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1)?.trim_end_matches('=')).ok()?;
    serde_json::from_slice::<serde_json::Value>(&payload).ok()?["email"].as_str().map(str::to_lowercase)
}

/// The outcome of an interactive sign-in.
#[derive(Debug, Clone)]
pub struct SignInResult {
    pub tokens: TokenResponse,
    /// The authorization URL with secrets redacted, as logged.
    pub logged_auth_url: String,
}

/// Runs one interactive sign-in: binds the loopback listener, opens the browser, waits for
/// the redirect (5 minutes), and exchanges the code.
pub async fn sign_in(
    http: &reqwest::Client,
    endpoints: &GoogleEndpoints,
    client: &GoogleOAuthClient,
    opener: &dyn BrowserOpener,
    opts: &AuthRequestOptions,
    timeout: Duration,
) -> Result<SignInResult, AuthFlowError> {
    let listener = LoopbackListener::bind().await.map_err(|e| AuthFlowError::Io(e.to_string()))?;
    let redirect_uri = listener.redirect_uri();
    let pkce = Pkce::generate();
    let state = new_state();
    let url = authorization_url(endpoints, client, &redirect_uri, &pkce, &state, opts);
    let logged_auth_url = redact_for_log(&url);
    let wait = listener.wait(&state, timeout);
    let (redirect, ()) = tokio::join!(wait, opener.open(&url));
    let redirect = redirect?;
    let tokens = exchange_code(http, endpoints, client, &redirect.code, &pkce, &redirect_uri)
        .await
        .map_err(|e| match e {
            TokenError::Auth(f) => AuthFlowError::Refused(f),
            other => AuthFlowError::Token(other.to_string()),
        })?;
    Ok(SignInResult { tokens, logged_auth_url })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_token_without_an_email_names_nobody() {
        let jwt = |claims: &str| format!("h.{}.s", URL_SAFE_NO_PAD.encode(claims));
        assert_eq!(id_token_email(&jwt(r#"{"email":"Pat@Client.example"}"#)).as_deref(), Some("pat@client.example"));
        for bad in [jwt(r#"{"sub":"1"}"#), jwt(r#"{"email":null}"#), jwt("x"), "x".into()] {
            assert_eq!(id_token_email(&bad), None);
        }
    }
}
