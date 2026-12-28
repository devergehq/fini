//! Gmail send: `users.messages.send` with the raw RFC 5322 bytes, or `users.drafts.send`
//! when the message is a provider draft.

use std::sync::Arc;

use base64::Engine;
use fini_core::send::BoxFuture;
use fini_http::Http;
use fini_core::{AccessToken, AccountId, HumanCaller, OutgoingMessage, SendError, SendProvider, SendReceipt};

/// Supplies a fresh access token for an account. fini-app wires this to the Gmail OAuth
/// refresh path; access tokens live only in memory (15 D1).
pub trait AccessTokenSource: Send + Sync {
    fn access_token<'a>(&'a self, account: &'a AccountId) -> BoxFuture<'a, Result<AccessToken, SendError>>;
}

pub struct GmailSendProvider {
    http: Http,
    base_url: String,
    tokens: Arc<dyn AccessTokenSource>,
}

pub const GMAIL_API_BASE: &str = "https://gmail.googleapis.com";

impl GmailSendProvider {
    pub fn new(tokens: Arc<dyn AccessTokenSource>) -> Self {
        Self::with_base_url(GMAIL_API_BASE, tokens)
    }

    /// Points the provider at another host (the mock Gmail server in tests).
    pub fn with_base_url(base_url: impl Into<String>, tokens: Arc<dyn AccessTokenSource>) -> Self {
        GmailSendProvider {
            http: Http::new(Default::default()),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            tokens,
        }
    }

    /// Other limits on silence than the app's (tests).
    #[cfg(feature = "test-support")]
    pub fn with_limits(mut self, limits: fini_http::Limits) -> Self {
        self.http = Http::new(limits);
        self
    }

    fn request_body(msg: &OutgoingMessage) -> (String, serde_json::Value) {
        match &msg.draft {
            Some(draft) => (
                "/gmail/v1/users/me/drafts/send".to_string(),
                serde_json::json!({ "id": draft.as_str() }),
            ),
            None => {
                let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&msg.rfc822);
                let mut body = serde_json::json!({ "raw": raw });
                if let Some(thread) = &msg.thread {
                    body["threadId"] = serde_json::Value::String(thread.as_str().to_string());
                }
                ("/gmail/v1/users/me/messages/send".to_string(), body)
            }
        }
    }

    async fn send_inner(&self, mut msg: OutgoingMessage) -> Result<SendReceipt, SendError> {
        let token = self.tokens.access_token(&msg.account).await?;
        let from_draft = msg.draft.is_some();
        let (status, text) = loop {
            let (path, body) = Self::request_body(&msg);
            let request = self
                .http
                .request(reqwest::Method::POST, format!("{}{}", self.base_url, path))
                .header(reqwest::header::AUTHORIZATION, token.bearer_header().as_str())
                .json(&body);
            let resp = self.http.send(request).await.map_err(|e| match e.unreached() {
                true => SendError::Transient(format!("network: {e}")),
                false => SendError::Unconfirmed(e.to_string()),
            })?;
            let status = resp.status();
            // Without its text, a refusal is still one and an acceptance is not confirmed.
            let text = resp.text().await.unwrap_or_default();
            // The conversation may have been deleted for good since. Refused is
            // not sent, so the message goes once more, on its own.
            if matches!(status.as_u16(), 400 | 404) && msg.draft.is_none() && msg.thread.take().is_some() {
                continue;
            }
            break (status, text);
        };
        match status.as_u16() {
            200..=299 => {
                let v: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|_| SendError::Unconfirmed("unreadable Gmail response".into()))?;
                // drafts.send returns a Message; messages.send too.
                let id = v["id"].as_str().unwrap_or_default();
                let thread = v["threadId"].as_str().unwrap_or(id);
                Ok(SendReceipt { message: id.into(), thread: thread.into() })
            }
            401 => Err(SendError::AuthExpired),
            404 if from_draft => Err(SendError::DraftGone),
            // It failed somewhere behind the front door, perhaps after taking the message.
            500 | 502 | 504 => Err(SendError::Unconfirmed(format!("Gmail {status}"))),
            408 | 429 | 500..=599 => Err(SendError::Transient(format!("Gmail {status}"))),
            _ => Err(SendError::Rejected(format!("Gmail {status}: {}", gmail_error_message(&text)))),
        }
    }
}

fn gmail_error_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
        .unwrap_or_else(|| "request refused".into())
}

impl SendProvider for GmailSendProvider {
    fn send<'a>(&'a self, _caller: &'a HumanCaller, msg: OutgoingMessage) -> BoxFuture<'a, Result<SendReceipt, SendError>> {
        Box::pin(self.send_inner(msg))
    }
}
