//! `GmailProvider`: the Gmail REST implementation of `fini_provider::Provider`.
//! Reads, `history.list` incremental sync, `batchModify` label operations, drafts, send-as
//! and the hidden `fini/state` record. No send code (D32).
//!
//! Fini's labels nest under one `Fini` label (`Fini/Important`, REQ-TRI-14). An
//! account that still holds the flat names of 0.1.5 and earlier (`fini/class/important`)
//! has them renamed in place on the first label listing after launch: `labels.patch`
//! keeps each label's id, so every message keeps its label.

use crate::credentials::GoogleCredentials;
use crate::oauth::{GoogleEndpoints, TokenError};
use crate::wire::*;
use async_trait::async_trait;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use futures::stream::{self, StreamExt, TryStreamExt};
use reqwest::{Method, StatusCode};
use fini_provider::model::{self as m, MailboxShape};
use fini_provider::{AuthFailure, Provider, ProviderError, ProviderResult, WholeMessage};
use serde::de::DeserializeOwned;
use serde::Serialize;
use crate::pace::Pacer;
use std::sync::Arc;

/// Gmail's `batchModify` limit (REQ-PRV-28).
pub const BATCH_MODIFY_MAX_IDS: usize = 1000;
/// Concurrent `messages.get` calls when fetching metadata.
pub const METADATA_CONCURRENCY: usize = 8;
/// Page size for `messages.list` during full sync.
pub const LIST_PAGE_SIZE: u32 = 500;
/// Search queries the first sync lists by (REQ-PRV-42).
pub const QUERY_INBOX: &str = "in:inbox";

/// The hidden label that marks the triage state record (03 Limitations, 02 D6).
///
/// Not moved under `Fini/` and not renamed by the migration: the record is found by
/// this exact name, and a Fini 0.1.5 on another Mac looking for `fini/state` would
/// otherwise fail to find it and then fail to create it (Gmail names are
/// case-insensitive, so `fini/state` would conflict with a renamed `Fini/State`),
/// losing snooze and Screener state there. It stays hidden: it holds a data message,
/// not a decision anyone reads in Gmail.
pub const STATE_LABEL_NAME: &str = fini_core::label::STATE_LABEL;

pub struct GmailProvider {
    http: crate::Http,
    endpoints: GoogleEndpoints,
    creds: Arc<GoogleCredentials>,
    /// The account's primary address (for building the state record).
    address: String,
    /// The account's token bucket: every call waits here first (REQ-PRV-39).
    pacer: Arc<Pacer>,
    /// `labels.list`, kept until a label is created or the mailbox is listed again
    /// (REQ-PRV-43): `ensure_label` lists only on a miss.
    labels_cache: std::sync::Mutex<Option<Vec<Label>>>,
    /// Whether this provider has renamed the account's legacy `fini/…` labels yet
    /// (attempted once per launch; held while renaming so it runs once).
    migrated: tokio::sync::Mutex<bool>,
}

/// The server closed or reset the connection instead of answering: a connection
/// kept from an earlier request may be closed by the time the next one uses it.
/// Not a timeout, and not a connection that never came about.
fn closed_before_answer(e: &fini_http::Error) -> bool {
    let fini_http::Error::Http(e) = e else { return false };
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
    if e.is_timeout() || e.is_connect() {
        return false;
    }
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        if s.downcast_ref::<hyper::Error>().is_some_and(|h| h.is_incomplete_message())
            || s.downcast_ref::<std::io::Error>().is_some_and(|i| matches!(i.kind(), ConnectionReset | ConnectionAborted | BrokenPipe))
        {
            return true;
        }
        source = s.source();
    }
    false
}

impl GmailProvider {
    /// Label operations as `batchModify` calls (up to 1,000 ids each).
    async fn batch_modify(&self, ops: &[m::LabelOp]) -> ProviderResult<()> {
        for req in plan_batch_modify(ops) {
            let r: ProviderResult<serde_json::Value> = self.send_json(Method::POST, "messages/batchModify", &req).await;
            if let Err(e) = r {
                // A refused write may name a label deleted in Gmail: list again next time
                // rather than keep handing out its old id (REQ-PRV-43).
                if matches!(e, ProviderError::NotFound | ProviderError::Http { status: 400, .. }) {
                    *self.labels_cache.lock().unwrap() = None;
                }
                return Err(e);
            }
        }
        Ok(())
    }

    pub fn new(http: crate::Http, endpoints: GoogleEndpoints, creds: Arc<GoogleCredentials>, address: impl Into<String>) -> Self {
        let pacer = Arc::new(Pacer::new(endpoints.units_per_min));
        Self {
            http,
            endpoints,
            creds,
            address: address.into(),
            pacer,
            labels_cache: std::sync::Mutex::new(None),
            migrated: tokio::sync::Mutex::new(false),
        }
    }

    /// The account's budget (REQ-PRV-39).
    pub fn pacer(&self) -> &Arc<Pacer> {
        &self.pacer
    }

    /// Replace the budget (tests set one on the mock, which has none).
    pub fn with_pacer(mut self, pacer: Arc<Pacer>) -> Self {
        self.pacer = pacer;
        self
    }

    pub fn credentials(&self) -> &Arc<GoogleCredentials> {
        &self.creds
    }

    pub fn endpoints(&self) -> &GoogleEndpoints {
        &self.endpoints
    }

    fn url(&self, path: &str) -> reqwest::Url {
        self.endpoints.api.join(&format!("/gmail/v1/users/me/{path}")).expect("api url")
    }

    async fn token(&self) -> ProviderResult<String> {
        self.creds.access_token(&self.http, &self.endpoints).await.map_err(token_err)
    }

    /// Sends one request, refreshing once on `401`. A read whose connection closed
    /// before the answer is sent once more; a write never is, as Gmail may have done it.
    async fn call(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<serde_json::Value>,
    ) -> ProviderResult<(StatusCode, String)> {
        let mut retried = false;
        let mut resent = false;
        let format = query.iter().find(|(k, _)| *k == "format").map(|(_, v)| v.as_str());
        let units = crate::pace::units_for(method.as_str(), path, format);
        loop {
            let ticket = self.pacer.acquire(units).await.map_err(held)?;
            let token = self.token().await?;
            let mut req = self.http.request(method.clone(), self.url(path)).bearer_auth(&token).query(query);
            if let Some(b) = &body {
                req = req.json(b);
            }
            let resp = match self.http.send(req).await {
                Ok(r) => r,
                Err(e) if method == Method::GET && !resent && closed_before_answer(&e) => {
                    resent = true;
                    // Only the kind of request: the rest of the path names a message.
                    let kind = path.split('/').next().unwrap_or_default();
                    tracing::info!(kind, "gmail: connection closed before the answer; reading once more");
                    continue;
                }
                Err(e) => return Err(ProviderError::Offline(e.to_string())),
            };
            let status = resp.status();
            let retry_after = retry_after_ms(&resp);
            let text = resp.text().await.map_err(|e| ProviderError::Offline(e.to_string()))?;
            if status.is_success() {
                ticket.worked();
                return Ok((status, text));
            }
            if status == StatusCode::UNAUTHORIZED {
                self.creds.invalidate().await;
                if !retried {
                    retried = true;
                    continue;
                }
                return Err(ProviderError::Auth(AuthFailure::InvalidGrant { code: "401".into() }));
            }
            let err = map_api_error(status, &text, retry_after);
            if matches!(err, ProviderError::RateLimited { .. }) {
                // Every call of this account waits it out, not only this one.
                return Err(refused(ticket, path, retry_after));
            }
            ticket.worked();
            return Err(err);
        }
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> ProviderResult<T> {
        let (_, text) = self.call(Method::GET, path, query, None).await?;
        serde_json::from_str(&text).map_err(|e| ProviderError::Protocol(format!("{path}: {e}")))
    }

    async fn send_json<B: Serialize, T: DeserializeOwned>(&self, method: Method, path: &str, body: &B) -> ProviderResult<T> {
        let (_, text) = self.call(method, path, &[], Some(serde_json::to_value(body).expect("json"))).await?;
        if text.trim().is_empty() {
            return serde_json::from_str("{}").map_err(|e| ProviderError::Protocol(e.to_string()));
        }
        serde_json::from_str(&text).map_err(|e| ProviderError::Protocol(format!("{path}: {e}")))
    }

    /// `labels.list`, refreshing the cache.
    async fn labels(&self) -> ProviderResult<Vec<Label>> {
        let labels = self.get_json::<ListLabelsResponse>("labels", &[]).await?.labels;
        let labels = {
            let mut migrated = self.migrated.lock().await;
            if *migrated || !labels.iter().any(|l| is_legacy_label(&l.name)) {
                *migrated = true;
                labels
            } else {
                *migrated = true;
                self.rename_legacy_labels(&labels).await;
                self.get_json::<ListLabelsResponse>("labels", &[]).await?.labels
            }
        };
        // Cached only once the legacy labels are renamed, so the cache never hands out
        // a pre-migration name (REQ-PRV-43, REQ-TRI-14).
        *self.labels_cache.lock().unwrap() = Some(labels.clone());
        Ok(labels)
    }

    /// The account's labels: the cache, or `labels.list` (with the rename migration)
    /// when there is none (REQ-PRV-43).
    async fn cached_labels(&self) -> ProviderResult<Vec<Label>> {
        let cached = self.labels_cache.lock().unwrap().clone();
        match cached {
            Some(ls) => Ok(ls),
            None => self.labels().await,
        }
    }

    fn remember_label(&self, l: &Label) {
        if let Some(ls) = self.labels_cache.lock().unwrap().as_mut() {
            ls.retain(|x| x.id != l.id);
            ls.push(l.clone());
        }
    }

    /// Renames every legacy `fini/…` label to its `Fini/…` name, in place, creating the
    /// `Fini` parent (and any other missing ancestor) first. Never creates a label beside
    /// an old one: Gmail names are case-insensitive. A rename Gmail refuses is logged
    /// and left; the old name still reads as the same label ([`fini_core::Label::parse`]).
    async fn rename_legacy_labels(&self, labels: &[Label]) {
        let mut names: Vec<String> = labels.iter().map(|l| l.name.clone()).collect();
        let mut legacy: Vec<&Label> = labels.iter().filter(|l| is_legacy_label(&l.name)).collect();
        // Parents before children, so a renamed `fini/receipts` is the parent of `Fini/Receipts/2024`.
        legacy.sort_by_key(|l| (l.name.matches('/').count(), l.name.clone()));
        for old in legacy {
            let new = fini_core::label::canonical_name(&old.name).into_owned();
            // `fini/done` → `Fini/Done` differs only in case: the label itself is no conflict.
            if names.iter().any(|n| n != &old.name && n.eq_ignore_ascii_case(&new)) {
                tracing::warn!(old = %old.name, new = %new, "gmail: label rename skipped; the new name is already taken");
                continue;
            }
            for parent in ancestors(&new) {
                if names.iter().any(|n| n.eq_ignore_ascii_case(&parent)) {
                    continue;
                }
                match self.create_label(&parent).await {
                    Ok(_) => names.push(parent),
                    Err(e) => tracing::warn!(label = %parent, error = %e, "gmail: could not create the parent label"),
                }
            }
            // A label made hidden by an older Fini is shown again: the tree is there to be seen.
            let hidden = old.label_list_visibility.as_deref() == Some("labelHide") || old.message_list_visibility.as_deref() == Some("hide");
            let shown = LabelPatch {
                name: new.clone(),
                message_list_visibility: hidden.then(|| "show".into()),
                label_list_visibility: hidden.then(|| "labelShow".into()),
            };
            let path = format!("labels/{}", old.id);
            let mut r = self.send_json::<_, Label>(Method::PATCH, &path, &shown).await;
            if hidden && matches!(r, Err(ProviderError::Http { status: 400, .. })) {
                r = self.send_json::<_, Label>(Method::PATCH, &path, &LabelPatch { name: new.clone(), message_list_visibility: None, label_list_visibility: None }).await;
            }
            match r {
                Ok(_) => {
                    tracing::info!(old = %old.name, new = %new, "gmail: label renamed");
                    names.retain(|n| n != &old.name);
                    names.push(new);
                }
                Err(e) => tracing::warn!(old = %old.name, new = %new, error = %e, "gmail: label rename refused; the old name still reads"),
            }
        }
    }

    /// `labels.create` with the name alone. Visibility is left to Gmail's defaults
    /// (shown): Gmail refused the hide fields on Patrick's account (0.1.4), and Fini's
    /// labels are meant to be seen in Gmail (REQ-TRI-14).
    async fn create_label(&self, name: &str) -> ProviderResult<String> {
        let body = NewLabel { name: name.into(), message_list_visibility: None, label_list_visibility: None };
        let created: Label = match self.send_json(Method::POST, "labels", &body).await {
            Ok(l) => l,
            // Gmail refused it (Patrick's 0.1.4: 400 "Invalid request"): say so in the log
            // and the Sync Activity window (REQ-WIN-24), and ask once more.
            Err(ProviderError::Http { status: 400, message }) => {
                tracing::warn!(label = name, %message, "gmail: labels.create refused; retrying once");
                self.send_json(Method::POST, "labels", &body).await?
            }
            Err(e) => return Err(e),
        };
        self.remember_label(&created);
        Ok(created.id)
    }

    async fn state_label_id(&self, create: bool) -> ProviderResult<Option<String>> {
        let find = |ls: Vec<Label>| ls.into_iter().find(|l| l.name.eq_ignore_ascii_case(STATE_LABEL_NAME));
        let mut found = find(self.cached_labels().await?);
        if found.is_none() {
            found = find(self.labels().await?);
        }
        if let Some(l) = found {
            return Ok(Some(l.id));
        }
        if !create {
            return Ok(None);
        }
        // Hidden, and only settable fields (no output-only `id` or `type`). If Gmail
        // refuses the hide fields as it did for the class labels, a shown state label
        // beats a state record that is never written.
        let hidden = NewLabel {
            name: STATE_LABEL_NAME.into(),
            message_list_visibility: Some("hide".into()),
            label_list_visibility: Some("labelHide".into()),
        };
        match self.send_json::<_, Label>(Method::POST, "labels", &hidden).await {
            Ok(created) => {
                self.remember_label(&created);
                Ok(Some(created.id))
            }
            Err(ProviderError::Http { status: 400, message }) => {
                tracing::warn!(%message, "gmail: hidden state label refused; creating it with the name only");
                self.create_label(STATE_LABEL_NAME).await.map(Some)
            }
            Err(e) => Err(e),
        }
    }

    async fn state_record_ids(&self, label_id: &str) -> ProviderResult<Vec<String>> {
        let r: ListMessagesResponse =
            self.get_json("messages", &[("labelIds", label_id.to_string()), ("maxResults", "10".into())]).await?;
        Ok(r.messages.into_iter().map(|m| m.id).collect())
    }
}

fn token_err(e: TokenError) -> ProviderError {
    match e {
        TokenError::Auth(f) => ProviderError::Auth(f),
        TokenError::Offline(s) => ProviderError::Offline(s),
        TokenError::Other { status, body } => ProviderError::Http { status, message: body },
    }
}

fn held(h: crate::pace::Held) -> ProviderError {
    ProviderError::RateLimited { retry_after_ms: Some(h.0) }
}

/// Gmail refused `ticket`'s call for its quota: the account waits, and the error says how
/// long.
fn refused(ticket: crate::pace::Ticket<'_>, path: &str, retry_after_ms: Option<u64>) -> ProviderError {
    let wait_ms = ticket.refused(retry_after_ms);
    // Only the kind of request: the rest of the path names a message.
    let kind = path.split('/').next().unwrap_or_default();
    tracing::warn!(kind, ?retry_after_ms, wait_ms, "gmail: rate limited; account paused");
    held(crate::pace::Held(wait_ms))
}

pub(crate) fn retry_after_ms(r: &fini_http::Reply) -> Option<u64> {
    let v = r.headers().get(reqwest::header::RETRY_AFTER)?;
    v.to_str().ok()?.trim().parse::<u64>().ok().map(|s| s.saturating_mul(1000))
}

/// Maps a Gmail API error response (REQ-PRV-28: 429 and 403 `rateLimitExceeded`).
pub fn map_api_error(status: StatusCode, body: &str, retry_after_ms: Option<u64>) -> ProviderError {
    let env = serde_json::from_str::<ApiErrorEnvelope>(body).ok();
    let reasons: Vec<String> = env
        .as_ref()
        .map(|e| e.error.errors.iter().filter_map(|i| i.reason.clone()).collect())
        .unwrap_or_default();
    let rate = reasons.iter().any(|r| r == "rateLimitExceeded" || r == "userRateLimitExceeded");
    if status == StatusCode::TOO_MANY_REQUESTS || (status == StatusCode::FORBIDDEN && rate) {
        return ProviderError::RateLimited { retry_after_ms };
    }
    if status == StatusCode::NOT_FOUND {
        return ProviderError::NotFound;
    }
    ProviderError::Http {
        status: status.as_u16(),
        message: env.map(|e| e.error.message).unwrap_or_else(|| body.chars().take(200).collect()),
    }
}

fn role_for(id: &str) -> Option<m::MailboxRole> {
    use m::MailboxRole::*;
    Some(match id {
        "INBOX" => Inbox,
        "SENT" => Sent,
        "DRAFT" => Drafts,
        "TRASH" => Trash,
        "SPAM" => Spam,
        "STARRED" => Starred,
        "IMPORTANT" => Important,
        _ => return None,
    })
}

/// Parses an address-list header value into addresses.
pub fn parse_addresses(v: &str) -> Vec<m::Address> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut in_quote, mut in_angle) = (false, false);
    for ch in v.chars() {
        match ch {
            '"' => in_quote = !in_quote,
            '<' if !in_quote => in_angle = true,
            '>' if !in_quote => in_angle = false,
            ',' if !in_quote && !in_angle => {
                out.extend(parse_one(&cur));
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(ch);
    }
    out.extend(parse_one(&cur));
    out
}

fn parse_one(s: &str) -> Option<m::Address> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let (Some(a), Some(b)) = (s.rfind('<'), s.rfind('>')) {
        if a < b {
            let email = s[a + 1..b].trim().to_string();
            let name = s[..a].trim().trim_matches('"').trim().to_string();
            return Some(m::Address { name: (!name.is_empty()).then_some(name), email });
        }
    }
    Some(m::Address { name: None, email: s.to_string() })
}

/// Converts a Gmail `format=metadata` message into the unified model (REQ-PRV-19:
/// one membership per label id).
pub fn message_meta(msg: &Message) -> ProviderResult<m::MessageMeta> {
    let headers = msg.payload.as_ref().map(|p| p.headers.as_slice()).unwrap_or(&[]);
    let h = |name: &str| headers.iter().find(|x| x.name.eq_ignore_ascii_case(name)).map(|x| x.value.clone());
    let all = |name: &str| -> Vec<String> {
        headers.iter().filter(|x| x.name.eq_ignore_ascii_case(name)).map(|x| x.value.clone()).collect()
    };
    let mailboxes = m::Memberships::from_ids(MailboxShape::Label, msg.label_ids.iter().cloned())
        .map_err(|e| ProviderError::Protocol(e.to_string()))?;
    Ok(m::MessageMeta {
        provider_message_id: msg.id.clone(),
        provider_thread_id: msg.thread_id.clone(),
        rfc822_message_id: h("Message-ID"),
        mailboxes,
        from: h("From").and_then(|v| parse_addresses(&v).into_iter().next()),
        to: h("To").map(|v| parse_addresses(&v)).unwrap_or_default(),
        cc: h("Cc").map(|v| parse_addresses(&v)).unwrap_or_default(),
        delivered_to: all("Delivered-To"),
        subject: h("Subject"),
        snippet: msg.snippet.clone().unwrap_or_default(),
        internal_date_ms: msg.internal_date.as_deref().and_then(|d| d.parse().ok()).unwrap_or(0),
    })
}

/// The same from a `format=raw` message, whose headers are in its source. Gmail decodes
/// the words of the headers it gives as metadata (RFC 2047); here Fini does.
fn whole_message(mut msg: Message) -> ProviderResult<(m::MessageMeta, Vec<u8>)> {
    let raw = decode_b64url(msg.raw.take().as_deref().ok_or_else(|| ProviderError::Protocol("no raw".into()))?)?;
    let meta = readable(|| from_source(&mut msg, &raw))?;
    Ok((meta, raw))
}

fn from_source(msg: &mut Message, raw: &[u8]) -> ProviderResult<m::MessageMeta> {
    fini_mime::fault::at("headers", raw);
    let headers = fini_mime::headers::parse_header_section(&raw[..fini_mime::headers::body_offset(raw)]);
    let headers = headers.into_iter().map(|h| Header { name: h.name, value: h.value.trim().to_string() }).collect();
    msg.payload = Some(MessagePart { headers, ..Default::default() });
    let mut meta = message_meta(msg)?;
    let words = fini_mime::headers::decode_words;
    meta.subject = meta.subject.map(|s| words(&s));
    for a in meta.from.iter_mut().chain(&mut meta.to).chain(&mut meta.cc) {
        a.name = a.name.take().map(|n| words(&n));
    }
    Ok(meta)
}

/// Turn one message's bytes into what Fini keeps of it. If Fini's code stops on them,
/// that is an error of this message alone, told by its place (D220).
fn readable<T>(f: impl FnOnce() -> ProviderResult<T>) -> ProviderResult<T> {
    fini_core::guard::caught_now(f).unwrap_or_else(|place| Err(ProviderError::Protocol(format!("this message could not be read: stopped at {place}"))))
}

/// What a row lacks because the message's headers could not be read when it came, from
/// its source. What Gmail told stays. `None` when nothing is missing or found.
pub fn fill_from_source(row: &m::MessageMeta, raw: &[u8]) -> Option<m::MessageMeta> {
    if row.from.is_some() {
        return None;
    }
    let mut found = from_source(&mut Message::default(), raw).ok()?;
    let mut full = row.clone();
    full.from = found.from.take();
    full.subject = full.subject.or(found.subject.take());
    full.rfc822_message_id = full.rfc822_message_id.or(found.rfc822_message_id.take());
    for (of, got) in [(&mut full.to, found.to), (&mut full.cc, found.cc)] {
        if of.is_empty() {
            *of = got;
        }
    }
    if full.delivered_to.is_empty() {
        full.delivered_to = found.delivered_to;
    }
    (full != *row).then_some(full)
}

/// Asks for each message, a few at a time, and keeps what came when one failed. Those
/// already on their way are waited for; no more are sent.
async fn keep_answered<T, F>(ids: &[String], ask: impl Fn(String) -> F) -> (Vec<(String, Option<T>)>, Option<ProviderError>)
where
    F: std::future::Future<Output = ProviderResult<Option<T>>>,
{
    let failed = std::sync::Mutex::new(None);
    let asked = stream::iter(ids.iter().cloned()).map(|id| {
        let (failed, ask) = (&failed, &ask);
        async move {
            if failed.lock().unwrap().is_some() {
                return None;
            }
            match ask(id.clone()).await {
                Ok(got) => Some((id, got)),
                Err(e) => {
                    failed.lock().unwrap().get_or_insert(e);
                    None
                }
            }
        }
    });
    let kept = asked.buffered(METADATA_CONCURRENCY).filter_map(|m| async move { m }).collect().await;
    (kept, failed.into_inner().unwrap())
}

fn decode_b64url(s: &str) -> ProviderResult<Vec<u8>> {
    let t = s.trim_end_matches('=');
    URL_SAFE_NO_PAD
        .decode(t)
        .or_else(|_| URL_SAFE.decode(s))
        .map_err(|e| ProviderError::Protocol(format!("base64url: {e}")))
}

fn draft_model(d: &Draft) -> m::Draft {
    m::Draft {
        provider_draft_id: d.id.clone(),
        provider_message_id: d.message.id.clone(),
        thread_id: (!d.message.thread_id.is_empty()).then(|| d.message.thread_id.clone()),
    }
}

/// Merges label ops with the same (add, remove) sets and splits each group into
/// `batchModify` calls of at most 1,000 ids. An op joins an earlier group only when none
/// of its messages appears in a later group, so every message's changes still reach
/// Gmail in order (Done, Undone, Done on one message must end without `INBOX`). A first
/// sync's classification writes, one per message and alternating between classes,
/// become one call per class instead of one per run (REQ-PRV-40).
pub fn plan_batch_modify(ops: &[m::LabelOp]) -> Vec<BatchModifyRequest> {
    let mut groups: Vec<(Vec<String>, Vec<String>, Vec<String>)> = Vec::new();
    // Message id → index of the last group that touches it.
    let mut last_group: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for op in ops {
        let mut add = op.add.clone();
        add.sort();
        let mut remove = op.remove.clone();
        remove.sort();
        // The earliest group this op may join: after every group touching its messages.
        let floor = op.message_ids.iter().filter_map(|id| last_group.get(id)).max().copied();
        let target = groups
            .iter()
            .enumerate()
            .rev()
            .take_while(|(i, _)| floor.is_none_or(|f| *i >= f))
            .find(|(_, g)| g.0 == add && g.1 == remove)
            .map(|(i, _)| i);
        let gi = match target {
            Some(i) => i,
            None => {
                groups.push((add, remove, Vec::new()));
                groups.len() - 1
            }
        };
        for id in &op.message_ids {
            last_group.insert(id.clone(), gi);
        }
        let g = &mut groups[gi];
        for id in &op.message_ids {
            if !g.2.contains(id) {
                g.2.push(id.clone());
            }
        }
    }
    let mut out = Vec::new();
    for (add, remove, ids) in groups {
        for chunk in ids.chunks(BATCH_MODIFY_MAX_IDS) {
            out.push(BatchModifyRequest { ids: chunk.to_vec(), add_label_ids: add.clone(), remove_label_ids: remove.clone() });
        }
    }
    out
}

fn message_page(r: ListMessagesResponse) -> m::Page<m::MessageRef> {
    let items = r.messages.into_iter().map(|x| m::MessageRef { provider_message_id: x.id, provider_thread_id: x.thread_id }).collect();
    m::Page { items, next_page_token: r.next_page_token }
}

#[async_trait]
impl Provider for GmailProvider {
    fn kind(&self) -> m::ProviderKind {
        m::ProviderKind::Gmail
    }

    async fn list_mailboxes(&self) -> ProviderResult<Vec<m::Mailbox>> {
        Ok(self
            .labels()
            .await?
            .into_iter()
            .filter(|l| l.name != STATE_LABEL_NAME)
            .map(|l| m::Mailbox {
                role: role_for(&l.id),
                kind: if l.label_type.as_deref() == Some("system") { m::MailboxKind::System } else { m::MailboxKind::User },
                provider_mailbox_id: l.id,
                name: l.name,
                shape: MailboxShape::Label,
            })
            .collect())
    }

    async fn list_messages(&self, page_token: Option<&str>) -> ProviderResult<m::Page<m::MessageRef>> {
        let mut q = vec![("maxResults", LIST_PAGE_SIZE.to_string())];
        if let Some(t) = page_token {
            q.push(("pageToken", t.to_string()));
        }
        let r: ListMessagesResponse = self.get_json("messages", &q).await?;
        Ok(message_page(r))
    }

    async fn list_messages_matching(&self, query: Option<&str>, page_token: Option<&str>, page_size: u32) -> ProviderResult<m::Page<m::MessageRef>> {
        let mut q = vec![("maxResults", page_size.clamp(1, LIST_PAGE_SIZE).to_string())];
        if let Some(query) = query {
            q.push(("q", query.to_string()));
        }
        if let Some(t) = page_token {
            q.push(("pageToken", t.to_string()));
        }
        let r: ListMessagesResponse = self.get_json("messages", &q).await?;
        Ok(message_page(r))
    }

    async fn message_total(&self) -> ProviderResult<Option<u64>> {
        let p: Profile = self.get_json("profile", &[]).await?;
        Ok(p.messages_total.and_then(|n| u64::try_from(n).ok()))
    }

    fn api_usage(&self) -> Option<m::ApiUsage> {
        let u = self.pacer.usage();
        Some(m::ApiUsage { calls: u.calls, units: u.units })
    }

    async fn get_messages(&self, ids: &[String]) -> ProviderResult<Vec<m::MessageMeta>> {
        // Deleted between listing and fetching: skip.
        let results: Vec<Option<m::MessageMeta>> =
            stream::iter(ids.iter().cloned()).map(|id| async move { self.look_up(&id).await }).buffered(METADATA_CONCURRENCY).try_collect().await?;
        Ok(results.into_iter().flatten().collect())
    }

    async fn get_messages_kept(&self, ids: &[String]) -> (Vec<(String, Option<m::MessageMeta>)>, Option<ProviderError>) {
        keep_answered(ids, |id| async move { self.look_up(&id).await }).await
    }

    async fn get_whole_kept(&self, ids: &[String]) -> (Vec<(String, Option<WholeMessage>)>, Option<ProviderError>) {
        keep_answered(ids, |id| async move {
            let got = self.get_json::<Message>(&format!("messages/{id}"), &[("format", "raw".into())]).await;
            match got.and_then(whole_message) {
                Ok((meta, raw)) => Ok(Some((meta, Some(raw)))),
                Err(ProviderError::NotFound) => Ok(None),
                Err(e @ (ProviderError::RateLimited { .. } | ProviderError::Offline(_) | ProviderError::Auth(_))) => Err(e),
                // One source that will not come must not hold up the mail behind it: its
                // row comes without it.
                Err(e) => {
                    tracing::warn!(error = ?e, "gmail: a message's source did not come; asking for its headers");
                    Ok(self.look_up(&id).await?.map(|meta| (meta, None)))
                }
            }
        })
        .await
    }

    async fn look_up(&self, id: &str) -> ProviderResult<Option<m::MessageMeta>> {
        let q = [
            ("format", "metadata".to_string()),
            ("metadataHeaders", "From".into()),
            ("metadataHeaders", "To".into()),
            ("metadataHeaders", "Cc".into()),
            ("metadataHeaders", "Subject".into()),
            ("metadataHeaders", "Message-ID".into()),
            ("metadataHeaders", "Delivered-To".into()),
        ];
        match self.get_json::<Message>(&format!("messages/{id}"), &q).await {
            // A row with the ids, the labels and the date is better than no row.
            Ok(mut msg) => readable(|| message_meta(&msg)).or_else(|e| {
                tracing::warn!(error = ?e, "gmail: a message's headers could not be read");
                msg.payload = None;
                message_meta(&msg)
            }).map(Some),
            Err(ProviderError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn list_labelled(&self, label: &str, page_token: Option<&str>) -> ProviderResult<m::Page<m::MessageRef>> {
        let mut q = vec![("maxResults", LIST_PAGE_SIZE.to_string()), ("labelIds", label.to_string()), ("includeSpamTrash", "true".into())];
        q.extend(page_token.map(|t| ("pageToken", t.to_string())));
        let r: ListMessagesResponse = self.get_json("messages", &q).await?;
        Ok(message_page(r))
    }

    async fn get_raw(&self, id: &str) -> ProviderResult<Vec<u8>> {
        let msg: Message = self.get_json(&format!("messages/{id}"), &[("format", "raw".into())]).await?;
        decode_b64url(msg.raw.as_deref().ok_or_else(|| ProviderError::Protocol("no raw".into()))?)
    }

    async fn current_cursor(&self) -> ProviderResult<m::SyncCursor> {
        let p: Profile = self.get_json("profile", &[]).await?;
        Ok(m::SyncCursor(p.history_id))
    }

    async fn changes_since(&self, cursor: &m::SyncCursor) -> ProviderResult<m::ChangeSet> {
        let mut changes = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut q = vec![("startHistoryId", cursor.0.clone())];
            if let Some(p) = &page {
                q.push(("pageToken", p.clone()));
            }
            let r: ListHistoryResponse = match self.get_json("history", &q).await {
                Err(ProviderError::NotFound) => return Err(ProviderError::CursorExpired),
                other => other?,
            };
            for h in r.history {
                for a in h.messages_added {
                    changes.push(m::Change::MessageAdded(m::MessageRef {
                        provider_message_id: a.message.id,
                        provider_thread_id: a.message.thread_id,
                    }));
                }
                for d in h.messages_deleted {
                    changes.push(m::Change::MessageDeleted { provider_message_id: d.message.id });
                }
                for l in h.labels_added {
                    changes.push(m::Change::LabelsAdded { provider_message_id: l.message.id, mailbox_ids: l.label_ids });
                }
                for l in h.labels_removed {
                    changes.push(m::Change::LabelsRemoved { provider_message_id: l.message.id, mailbox_ids: l.label_ids });
                }
            }
            match r.next_page_token {
                Some(p) => page = Some(p),
                None => return Ok(m::ChangeSet { changes, new_cursor: m::SyncCursor(r.history_id) }),
            }
        }
    }

    fn translate(&self, message_id: &str, verb: &m::TriageVerb) -> m::LabelOp {
        use m::TriageVerb::*;
        let (add, remove): (Vec<String>, Vec<String>) = match verb {
            Done => (vec![], vec!["INBOX".into()]),
            Undone => (vec!["INBOX".into()], vec![]),
            Star => (vec!["STARRED".into()], vec![]),
            Unstar => (vec![], vec!["STARRED".into()]),
            AddLabel(l) => (vec![l.clone()], vec![]),
            RemoveLabel(l) => (vec![], vec![l.clone()]),
        };
        m::LabelOp { message_ids: vec![message_id.to_string()], add, remove }
    }

    async fn apply_label_ops(&self, ops: &[m::LabelOp]) -> ProviderResult<()> {
        // Trash has its own calls (`messages.trash` / `messages.untrash`): they move a
        // message to Trash and back as Gmail's web UI does. The rest of each operation,
        // and every other operation, stays a `batchModify`, in order.
        let mut batch: Vec<m::LabelOp> = Vec::new();
        for op in ops {
            let trash = op.add.iter().any(|l| l == "TRASH");
            let untrash = op.remove.iter().any(|l| l == "TRASH");
            if !trash && !untrash {
                batch.push(op.clone());
                continue;
            }
            self.batch_modify(&std::mem::take(&mut batch)).await?;
            let verb = if trash { "trash" } else { "untrash" };
            for id in &op.message_ids {
                let _: serde_json::Value = self.send_json(Method::POST, &format!("messages/{id}/{verb}"), &serde_json::json!({})).await?;
            }
            let rest = m::LabelOp {
                message_ids: op.message_ids.clone(),
                add: op.add.iter().filter(|l| *l != "TRASH").cloned().collect(),
                remove: op.remove.iter().filter(|l| *l != "TRASH").cloned().collect(),
            };
            if !rest.add.is_empty() || !rest.remove.is_empty() {
                batch.push(rest);
            }
        }
        self.batch_modify(&batch).await
    }

    async fn ensure_label(&self, name: &str) -> ProviderResult<String> {
        let name = fini_core::label::canonical_name(name);
        let name = name.as_ref();
        // Gmail names are case-insensitive, and a legacy label whose rename was refused
        // is still this label: reuse either rather than ask Gmail for a conflicting one.
        let find = |labels: &[Label], want: &str| -> Option<Label> {
            labels.iter().find(|l| l.name == want).or_else(|| {
                labels.iter().find(|l| fini_core::label::canonical_name(&l.name).eq_ignore_ascii_case(want))
            }).cloned()
        };
        // From the cache; on a miss, list once more before creating (REQ-PRV-43).
        let mut labels = self.cached_labels().await?;
        if find(&labels, name).is_none() {
            labels = self.labels().await?;
        }
        let existing = |want: &str| find(&labels, want);
        if let Some(l) = existing(name) {
            return Ok(l.id);
        }
        // Fini's labels nest under `Fini` (REQ-TRI-14): Gmail draws `Fini/Important` as a
        // child only when the `Fini` label exists, so every missing ancestor comes first.
        if is_fini_label(name) {
            for parent in ancestors(name) {
                if existing(&parent).is_none() {
                    self.create_label(&parent).await?;
                }
            }
        }
        self.create_label(name).await
    }

    async fn list_drafts(&self) -> ProviderResult<Vec<m::Draft>> {
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut q = vec![("maxResults", "500".to_string())];
            if let Some(p) = &page {
                q.push(("pageToken", p.clone()));
            }
            let r: ListDraftsResponse = self.get_json("drafts", &q).await?;
            out.extend(r.drafts.iter().map(draft_model));
            match r.next_page_token {
                Some(p) => page = Some(p),
                None => return Ok(out),
            }
        }
    }

    async fn create_draft(&self, content: &m::DraftContent) -> ProviderResult<m::Draft> {
        let body = Draft {
            id: String::new(),
            message: Message {
                raw: Some(URL_SAFE_NO_PAD.encode(&content.rfc822)),
                thread_id: content.thread_id.clone().unwrap_or_default(),
                ..Default::default()
            },
        };
        let d: Draft = self.send_json(Method::POST, "drafts", &body).await?;
        Ok(draft_model(&d))
    }

    async fn update_draft(&self, draft_id: &str, content: &m::DraftContent) -> ProviderResult<m::Draft> {
        let body = Draft {
            id: draft_id.to_string(),
            message: Message {
                raw: Some(URL_SAFE_NO_PAD.encode(&content.rfc822)),
                thread_id: content.thread_id.clone().unwrap_or_default(),
                ..Default::default()
            },
        };
        let d: Draft = self.send_json(Method::PUT, &format!("drafts/{draft_id}"), &body).await?;
        Ok(draft_model(&d))
    }

    async fn delete_draft(&self, draft_id: &str) -> ProviderResult<()> {
        self.call(Method::DELETE, &format!("drafts/{draft_id}"), &[], None).await?;
        Ok(())
    }

    async fn draft_now(&self, draft_id: &str) -> ProviderResult<Option<m::Draft>> {
        match self.get_json::<Draft>(&format!("drafts/{draft_id}"), &[("format", "minimal".into())]).await {
            Ok(d) => Ok(Some(draft_model(&d))),
            Err(ProviderError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn get_draft(&self, draft_id: &str) -> ProviderResult<(m::Draft, Vec<u8>)> {
        let d: Draft = self.get_json(&format!("drafts/{draft_id}"), &[("format", "raw".into())]).await?;
        let raw = decode_b64url(d.message.raw.as_deref().ok_or_else(|| ProviderError::Protocol("no raw".into()))?)?;
        Ok((draft_model(&d), raw))
    }

    async fn list_send_as(&self) -> ProviderResult<Vec<m::SendAsAlias>> {
        let r: ListSendAsResponse = self.get_json("settings/sendAs", &[]).await?;
        Ok(r.send_as
            .into_iter()
            .filter(|s| s.is_primary || s.verification_status.as_deref() == Some("accepted"))
            .map(|s| m::SendAsAlias {
                verified: s.is_primary || s.verification_status.as_deref() == Some("accepted"),
                email: s.send_as_email,
                display_name: s.display_name.filter(|d| !d.is_empty()),
                reply_to: s.reply_to_address.filter(|d| !d.is_empty()),
                signature_html: s.signature.filter(|d| !d.is_empty()),
                is_primary: s.is_primary,
                is_default: s.is_default,
            })
            .collect())
    }

    /// Newest sent mail from `address` first, headers only: the first From
    /// with a name. Mail Fini sent before D183 has none, so more than the
    /// newest message is looked at, a few at a time.
    async fn sent_name(&self, address: &str) -> ProviderResult<Option<String>> {
        const LOOK_AT: usize = 25;
        const AT_A_TIME: usize = 5;
        let q = [("labelIds", "SENT".to_string()), ("q", format!("from:{address}")), ("maxResults", LOOK_AT.to_string())];
        let r: ListMessagesResponse = self.get_json("messages", &q).await?;
        for ids in r.messages.chunks(AT_A_TIME) {
            for x in ids {
                let q = [("format", "metadata".to_string()), ("metadataHeaders", "From".into())];
                let msg: Message = match self.get_json(&format!("messages/{}", x.id), &q).await {
                    Ok(m) => m,
                    Err(ProviderError::NotFound) => continue,
                    Err(e) => return Err(e),
                };
                let from = msg.payload.iter().flat_map(|p| &p.headers).find(|h| h.name.eq_ignore_ascii_case("From"));
                if let Some(n) = from.and_then(|h| fini_mime::headers::display_name_of(&h.value, address)) {
                    return Ok(Some(n));
                }
            }
        }
        Ok(None)
    }

    /// By Message-ID through search first. Search can lag behind a message
    /// accepted a moment ago, and Gmail may write its own Message-ID, so then
    /// the newest messages labelled Sent are compared one by one.
    async fn find_sent(&self, rfc822: &[u8]) -> ProviderResult<Option<m::MessageRef>> {
        use fini_mime::headers::SentIdentity;
        const LOOK_AT: usize = 100;
        /// How far this Mac's clock may be ahead of Gmail's.
        const CLOCKS_APART_MS: i64 = 24 * 3600 * 1000;
        let mine = SentIdentity::of(rfc822);
        let found = |x: &MessageIdRef| m::MessageRef { provider_message_id: x.id.clone(), provider_thread_id: x.thread_id.clone() };
        if let Some(id) = mine.message_ids.first() {
            let q = [("labelIds", "SENT".to_string()), ("q", format!("rfc822msgid:{id}")), ("maxResults", "1".into())];
            let r: ListMessagesResponse = self.get_json("messages", &q).await?;
            if let Some(x) = r.messages.first() {
                return Ok(Some(found(x)));
            }
        }
        let q = [("labelIds", "SENT".to_string()), ("maxResults", LOOK_AT.to_string())];
        let r: ListMessagesResponse = self.get_json("messages", &q).await?;
        for x in &r.messages {
            let q = [
                ("format", "metadata".to_string()),
                ("metadataHeaders", "Message-ID".into()),
                ("metadataHeaders", "X-Google-Original-Message-ID".into()),
                ("metadataHeaders", "Date".into()),
                ("metadataHeaders", "Subject".into()),
            ];
            let msg: Message = match self.get_json(&format!("messages/{}", x.id), &q).await {
                Ok(m) => m,
                Err(ProviderError::NotFound) => continue,
                Err(e) => return Err(e),
            };
            let head: String = msg.payload.iter().flat_map(|p| &p.headers).map(|h| format!("{}: {}\r\n", h.name, h.value)).collect();
            if mine.same_message(&SentIdentity::of(format!("{head}\r\n").as_bytes())) {
                return Ok(Some(found(x)));
            }
            // Newest first: everything after this was sent before ours was written.
            let at: Option<i64> = msg.internal_date.as_deref().and_then(|d| d.parse().ok());
            if matches!((at, mine.date), (Some(at), Some(date)) if at < date * 1000 - CLOCKS_APART_MS) {
                break;
            }
        }
        Ok(None)
    }

    async fn read_state_record(&self) -> ProviderResult<Option<serde_json::Value>> {
        let Some(label) = self.state_label_id(false).await? else { return Ok(None) };
        let Some(id) = self.state_record_ids(&label).await?.into_iter().next() else { return Ok(None) };
        let raw = self.get_raw(&id).await?;
        let text = String::from_utf8_lossy(&raw);
        let body = text.split_once("\r\n\r\n").map(|x| x.1).unwrap_or(&text);
        serde_json::from_str(body.trim()).map(Some).map_err(|e| ProviderError::Protocol(format!("state record: {e}")))
    }

    async fn write_state_record(&self, body: &serde_json::Value) -> ProviderResult<()> {
        let label = self.state_label_id(true).await?.expect("created");
        let old = self.state_record_ids(&label).await?;
        let rfc822 = format!(
            "From: {a}\r\nTo: {a}\r\nSubject: Fini state\r\nX-Fini-State: 1\r\nContent-Type: application/json; charset=utf-8\r\n\r\n{}",
            serde_json::to_string(body).expect("json"),
            a = self.address
        );
        // messages.insert files a message without sending it (gmail.modify scope).
        let msg = Message { raw: Some(URL_SAFE_NO_PAD.encode(rfc822.as_bytes())), label_ids: vec![label], ..Default::default() };
        let _: Message = self.send_json(Method::POST, "messages", &msg).await?;
        // Replace: trash the previous copies (gmail.modify cannot delete permanently).
        for id in old {
            let _: serde_json::Value = self.send_json(Method::POST, &format!("messages/{id}/trash"), &serde_json::json!({})).await?;
        }
        Ok(())
    }

    // ---- search and attachments (07, 06) ---------------------------------

    async fn search_threads(&self, q: &str, page_token: Option<&str>, max: u32) -> ProviderResult<m::Page<String>> {
        let mut query = vec![("q", q.to_string()), ("maxResults", max.to_string())];
        if let Some(t) = page_token {
            query.push(("pageToken", t.to_string()));
        }
        let v: serde_json::Value = self.get_json("threads", &query).await?;
        let items = v
            .get("threads")
            .and_then(|t| t.as_array())
            .map(|a| a.iter().filter_map(|t| t.get("id").and_then(|i| i.as_str()).map(str::to_string)).collect())
            .unwrap_or_default();
        Ok(m::Page { items, next_page_token: v.get("nextPageToken").and_then(|t| t.as_str()).map(str::to_string) })
    }

    async fn thread_meta(&self, thread_id: &str) -> ProviderResult<Vec<m::MessageMeta>> {
        #[derive(serde::Deserialize, Default)]
        struct ThreadGet {
            #[serde(default)]
            messages: Vec<Message>,
        }
        let q = [
            ("format", "metadata".to_string()),
            ("metadataHeaders", "From".into()),
            ("metadataHeaders", "To".into()),
            ("metadataHeaders", "Cc".into()),
            ("metadataHeaders", "Subject".into()),
            ("metadataHeaders", "Message-ID".into()),
            ("metadataHeaders", "Delivered-To".into()),
        ];
        let t: ThreadGet = self.get_json(&format!("threads/{thread_id}"), &q).await?;
        t.messages.iter().map(message_meta).collect()
    }

    async fn message_parts(&self, id: &str) -> ProviderResult<m::MessageParts> {
        let v: serde_json::Value = self.get_json(&format!("messages/{id}"), &[("format", "full".into())]).await?;
        Ok(full_message_parts(&v))
    }

    fn ranged_attachments(&self) -> bool {
        false
    }

    async fn fetch_attachment(
        &self,
        message_id: &str,
        attachment_id: &str,
        _offset: u64,
        progress: &(dyn Fn(u64) + Send + Sync),
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<u8>, m::AttachmentFetchError> {
        use m::AttachmentFetchError as E;
        use std::sync::atomic::Ordering;
        let path = format!("messages/{message_id}/attachments/{attachment_id}");
        let ticket = self.pacer.acquire(crate::pace::units_for("GET", &path, None)).await.map_err(|h| E::Interrupted(held(h).to_string()))?;
        let token = self.token().await.map_err(|e| E::Failed(e.to_string()))?;
        let url = self.url(&path);
        let mut resp = self.http.send(self.http.request(Method::GET, url).bearer_auth(token)).await.map_err(|e| E::Interrupted(e.to_string()))?;
        let status = resp.status();
        if matches!(status, StatusCode::TOO_MANY_REQUESTS | StatusCode::FORBIDDEN) {
            let retry_after = retry_after_ms(&resp);
            let text = resp.text().await.unwrap_or_default();
            if let ProviderError::RateLimited { .. } = map_api_error(status, &text, retry_after) {
                return Err(E::Interrupted(refused(ticket, &path, retry_after).to_string()));
            }
            return Err(E::Failed(format!("HTTP {}", status.as_u16())));
        }
        ticket.worked();
        if status.is_server_error() {
            return Err(E::Interrupted(format!("HTTP {}", status.as_u16())));
        }
        if !status.is_success() {
            return Err(E::Failed(format!("HTTP {}", status.as_u16())));
        }
        let mut json = Vec::new();
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(E::Cancelled);
            }
            match resp.chunk().await {
                Ok(Some(c)) => {
                    json.extend_from_slice(&c);
                    // base64 carries 3 bytes per 4 characters.
                    progress(json.len() as u64 * 3 / 4);
                }
                Ok(None) => break,
                Err(e) => return Err(E::Interrupted(e.to_string())),
            }
        }
        let v: serde_json::Value = serde_json::from_slice(&json).map_err(|e| E::Interrupted(format!("truncated body: {e}")))?;
        let data = v.get("data").and_then(|d| d.as_str()).ok_or_else(|| E::Interrupted("no data".into()))?;
        decode_b64url(data).map_err(|e| E::Failed(e.to_string()))
    }
}

/// Fini's own labels (`Fini/…`, or a legacy `fini/…`; REQ-TRI-14).
pub fn is_fini_label(name: &str) -> bool {
    fini_core::label::is_fini_name(name)
}

/// A label named the 0.1.5 way (`fini/class/important`) that the migration renames.
/// The state label keeps its name ([`STATE_LABEL_NAME`]).
fn is_legacy_label(name: &str) -> bool {
    fini_core::label::canonical_name(name) != name
}

/// Every ancestor of a nested label name, outermost first:
/// `Fini/Receipts/2024` → `Fini`, `Fini/Receipts`.
pub fn ancestors(name: &str) -> Vec<String> {
    name.match_indices('/').map(|(i, _)| name[..i].to_string()).filter(|p| !p.is_empty()).collect()
}

/// A `format=full` message as [`m::MessageParts`]: headers, the HTML body and
/// every attachment or inline part (named, or carrying a `Content-ID`), without bytes.
pub fn full_message_parts(v: &serde_json::Value) -> m::MessageParts {
    use serde_json::Value;
    fn header<'a>(p: &'a Value, name: &str) -> Option<&'a str> {
        p.get("headers")?.as_array()?.iter().find(|h| h.get("name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(name)))?.get("value")?.as_str()
    }
    fn walk(p: &Value, out: &mut m::MessageParts) {
        let mime = p.get("mimeType").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let filename = p.get("filename").and_then(Value::as_str).unwrap_or("");
        let body = p.get("body").unwrap_or(&Value::Null);
        let att = body.get("attachmentId").and_then(Value::as_str);
        let cid = header(p, "Content-ID").map(|c| c.trim().trim_start_matches('<').trim_end_matches('>').to_string());
        let disp = header(p, "Content-Disposition").unwrap_or("").to_ascii_lowercase();
        if mime == "text/html" && filename.is_empty() && out.html.is_none() {
            if let Some(d) = body.get("data").and_then(Value::as_str) {
                out.html = decode_b64url(d).ok().map(|b| String::from_utf8_lossy(&b).into_owned());
            }
        } else if !filename.is_empty() || (cid.is_some() && att.is_some()) {
            let part_id = p.get("partId").and_then(Value::as_str).unwrap_or("").to_string();
            out.parts.push(m::PartMeta {
                attachment_id: att.map(str::to_string).unwrap_or_else(|| part_id.clone()),
                part_id,
                filename: filename.to_string(),
                mime_type: if mime.is_empty() { "application/octet-stream".into() } else { mime },
                size: body.get("size").and_then(Value::as_u64).unwrap_or(0),
                inline: disp.starts_with("inline") || (disp.is_empty() && cid.is_some()),
                content_id: cid,
            });
        }
        if let Some(parts) = p.get("parts").and_then(Value::as_array) {
            for c in parts {
                walk(c, out);
            }
        }
    }
    let payload = v.get("payload").unwrap_or(&Value::Null);
    let mut out = m::MessageParts {
        provider_message_id: v.get("id").and_then(Value::as_str).unwrap_or("").into(),
        provider_thread_id: v.get("threadId").and_then(Value::as_str).unwrap_or("").into(),
        from: header(payload, "From").unwrap_or("").into(),
        subject: header(payload, "Subject").unwrap_or("").into(),
        internal_date_ms: v.get("internalDate").and_then(Value::as_str).and_then(|d| d.parse().ok()).unwrap_or(0),
        html: None,
        parts: vec![],
    };
    walk(payload, &mut out);
    out
}
