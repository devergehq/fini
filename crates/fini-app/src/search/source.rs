//! Where one account's provider results come from: the provider-neutral
//! [`SearchSource`] trait. The Gmail adapter (`users.threads.list` with `q`,
//! 07 "Provider-native search", then `threads.get` / `messages.get` with
//! `format=metadata`) is wired by the provider layer, not this crate (D120).

use async_trait::async_trait;
use fini_core::ids::{AccountId, MessageId, ThreadId};

/// Each provider request asks for 50 threads (REQ-SRC-26).
pub const PAGE_SIZE: u32 = 50;

/// One result row: a thread, described by its newest matching message.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub account: AccountId,
    pub thread: ThreadId,
    pub message: MessageId,
    pub date_ms: i64,
    pub subject: String,
    pub from: String,
    pub snippet: String,
}

impl Hit {
    /// The de-duplication key: provider ids are unique per account.
    pub fn key(&self) -> (AccountId, ThreadId) {
        (self.account.clone(), self.thread.clone())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub hits: Vec<Hit>,
    pub next: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Auth,
    Offline,
    /// The provider asked to be asked later.
    Busy,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchError {
    pub kind: ErrorKind,
    pub reason: String,
}

impl SearchError {
    /// The text of the error chip (REQ-SRC-05).
    pub fn chip(&self) -> String {
        match self.kind {
            ErrorKind::Auth => format!("Sign-in failed: {}", self.reason),
            ErrorKind::Offline => format!("Offline: {}", self.reason),
            ErrorKind::Busy | ErrorKind::Other => self.reason.clone(),
        }
    }
}

#[async_trait]
pub trait SearchSource: Send + Sync {
    /// One page of threads matching `q`, newest first.
    async fn threads(&self, q: &str, page_token: Option<&str>, max: u32) -> Result<Page, SearchError>;
    /// Metadata for specific messages (the `agent:` path), batched by 50.
    async fn messages(&self, ids: &[String]) -> Result<Vec<Hit>, SearchError>;
}

/// A search and attachment source over the account's provider (D120: the app
/// reaches Gmail only through `fini_provider::Provider`).
pub struct ProviderSource {
    pub account: AccountId,
    pub provider: std::sync::Arc<dyn fini_provider::Provider>,
}

impl ProviderSource {
    pub fn new(account: AccountId, provider: std::sync::Arc<dyn fini_provider::Provider>) -> Self {
        Self { account, provider }
    }

    fn hit(&self, m: &fini_provider::model::MessageMeta) -> Hit {
        let from = m
            .from
            .as_ref()
            .map(|a| match &a.name {
                Some(n) if !n.is_empty() => format!("{n} <{}>", a.email),
                _ => a.email.clone(),
            })
            .unwrap_or_default();
        Hit {
            account: self.account.clone(),
            thread: ThreadId::new(m.provider_thread_id.clone()),
            message: MessageId::new(m.provider_message_id.clone()),
            date_ms: m.internal_date_ms,
            subject: m.subject.clone().unwrap_or_default(),
            from,
            // HTML-escaped by Gmail, like the mirrored snippet (D162).
            snippet: crate::state::text::decode_entities(&m.snippet),
        }
    }
}

/// A provider error as a search error (the chip's text and kind).
pub fn search_error(e: fini_provider::ProviderError) -> SearchError {
    use fini_provider::ProviderError as P;
    match e {
        P::Auth(f) => SearchError { kind: ErrorKind::Auth, reason: auth_reason(&f) },
        P::Offline(s) => SearchError { kind: ErrorKind::Offline, reason: s },
        e @ P::RateLimited { .. } => SearchError { kind: ErrorKind::Busy, reason: e.to_string() },
        P::Http { status, .. } => SearchError { kind: ErrorKind::Other, reason: format!("HTTP {status}") },
        other => SearchError { kind: ErrorKind::Other, reason: other.to_string() },
    }
}

fn auth_reason(_f: &fini_provider::AuthFailure) -> String {
    "the account's access was revoked".into()
}

#[async_trait]
impl SearchSource for ProviderSource {
    async fn threads(&self, q: &str, page_token: Option<&str>, max: u32) -> Result<Page, SearchError> {
        let list = self.provider.search_threads(q, page_token, max).await.map_err(search_error)?;
        let gets = list.items.iter().map(|t| async move {
            let metas = self.provider.thread_meta(t).await.map_err(search_error)?;
            let mail = fini_core::mail::that_count(metas.iter().collect(), |m| crate::integration::take_in::away(m));
            Ok::<_, SearchError>(mail.into_iter().max_by_key(|m| m.internal_date_ms).map(|m| self.hit(m)))
        });
        let mut hits = vec![];
        for r in futures::future::join_all(gets).await {
            if let Some(h) = r? {
                hits.push(h);
            }
        }
        Ok(Page { hits, next: list.next_page_token })
    }

    async fn messages(&self, ids: &[String]) -> Result<Vec<Hit>, SearchError> {
        let mut out = vec![];
        for chunk in ids.chunks(50) {
            let metas = self.provider.get_messages(chunk).await.map_err(search_error)?;
            out.extend(metas.iter().map(|m| self.hit(m)));
        }
        Ok(out)
    }
}
