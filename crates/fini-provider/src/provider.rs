//! `trait Provider`: read, sync, labels and drafts. No send method (D32, REQ-PLT-24).

use crate::auth_errors::AuthFailure;
use crate::model::*;
use async_trait::async_trait;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// Token rejected or refresh failed; the classification decides the account state.
    #[error("auth: {0:?}")]
    Auth(AuthFailure),
    /// 429 / `rateLimitExceeded` / `userRateLimitExceeded` (REQ-PRV-28).
    #[error("rate limited")]
    RateLimited { retry_after_ms: Option<u64> },
    /// The incremental cursor is no longer valid (Gmail `history.list` 404) (REQ-PRV-13).
    #[error("sync cursor expired")]
    CursorExpired,
    #[error("not found")]
    NotFound,
    /// No connection could be made (the `offline` state, not an auth problem).
    #[error("offline: {0}")]
    Offline(String),
    #[error("http {status}: {message}")]
    Http { status: u16, message: String },
    #[error("protocol: {0}")]
    Protocol(String),
    /// No answer of the provider: this Mac could not read what it has saved (D254).
    #[error("this Mac: {0}")]
    Unreadable(String),
}

pub type ProviderResult<T> = Result<T, ProviderError>;

/// A message's metadata and, if it came along, its raw RFC 5322 source.
pub type WholeMessage = (MessageMeta, Option<Vec<u8>>);

impl ProviderError {
    /// The provider does not offer this operation (a default trait body).
    pub fn unsupported(op: &str) -> Self {
        ProviderError::Protocol(format!("unsupported: {op}"))
    }
    pub fn is_unsupported(&self) -> bool {
        matches!(self, ProviderError::Protocol(m) if m.starts_with("unsupported: "))
    }
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn kind(&self) -> ProviderKind;

    fn mailbox_shape(&self) -> MailboxShape {
        mailbox_shape(self.kind())
    }

    // ---- read ----
    async fn list_mailboxes(&self) -> ProviderResult<Vec<Mailbox>>;
    /// One page of message references, newest first (full sync).
    async fn list_messages(&self, page_token: Option<&str>) -> ProviderResult<Page<MessageRef>>;
    /// Metadata for the given messages (batched by the implementation).
    async fn get_messages(&self, ids: &[String]) -> ProviderResult<Vec<MessageMeta>>;
    /// Metadata for the given messages, keeping what had arrived when one failed
    /// (REQ-PRV-28): each message answered for (`None`: the provider no longer has it),
    /// and the first error. The rest is to be asked for again.
    async fn get_messages_kept(&self, ids: &[String]) -> (Vec<(String, Option<MessageMeta>)>, Option<ProviderError>) {
        match self.get_messages(ids).await {
            Ok(metas) => {
                let mut by_id: std::collections::HashMap<String, MessageMeta> = metas.into_iter().map(|m| (m.provider_message_id.clone(), m)).collect();
                (ids.iter().map(|id| (id.clone(), by_id.remove(id))).collect(), None)
            }
            Err(e) => (vec![], Some(e)),
        }
    }
    /// Like [`Provider::get_messages_kept`], with each message's raw source where one call
    /// gives both. `None` in place of a source: it did not come with the row, and is to be
    /// asked for with [`Provider::get_raw`].
    async fn get_whole_kept(&self, ids: &[String]) -> (Vec<(String, Option<WholeMessage>)>, Option<ProviderError>) {
        let (kept, err) = self.get_messages_kept(ids).await;
        (kept.into_iter().map(|(id, m)| (id, m.map(|m| (m, None)))).collect(), err)
    }
    /// One message's metadata now. `Ok(None)` only when the provider says that this
    /// message does not exist: Fini then removes it.
    async fn look_up(&self, _id: &str) -> ProviderResult<Option<MessageMeta>> {
        Err(ProviderError::Protocol("no look-up of one message".into()))
    }
    /// One page of the messages that have the system label `label`, Trash and Spam too.
    async fn list_labelled(&self, _label: &str, _page_token: Option<&str>) -> ProviderResult<Page<MessageRef>> {
        Err(ProviderError::Protocol("no listing by label".into()))
    }
    /// The raw RFC 5322 bytes of one message, fetched on demand.
    async fn get_raw(&self, id: &str) -> ProviderResult<Vec<u8>>;
    /// One page of message references matching a provider search `query` (`None`: all
    /// mail), newest first, at most `page_size` (REQ-PRV-42: the first sync lists the inbox
    /// and recent mail before the rest). Providers without search list everything.
    async fn list_messages_matching(&self, _query: Option<&str>, page_token: Option<&str>, _page_size: u32) -> ProviderResult<Page<MessageRef>> {
        self.list_messages(page_token).await
    }
    /// How many messages the mailbox holds, if the provider says (first-sync progress).
    async fn message_total(&self) -> ProviderResult<Option<u64>> {
        Ok(None)
    }
    /// Calls and quota units spent in the last minute, if the provider paces itself
    /// (REQ-PRV-39). `None` for providers that do not count.
    fn api_usage(&self) -> Option<ApiUsage> {
        None
    }

    // ---- sync ----
    /// The provider's current cursor, taken *before* a full sync starts.
    async fn current_cursor(&self) -> ProviderResult<SyncCursor>;
    /// Changes since `cursor`; `Err(CursorExpired)` when it has aged out.
    async fn changes_since(&self, cursor: &SyncCursor) -> ProviderResult<ChangeSet>;

    // ---- labels ----
    /// The provider operations for one triage verb (02 D5 table), without applying them.
    fn translate(&self, message_id: &str, verb: &TriageVerb) -> LabelOp;
    /// Applies label ops. Implementations batch (Gmail: `batchModify`, up to 1,000 ids per call).
    async fn apply_label_ops(&self, ops: &[LabelOp]) -> ProviderResult<()>;
    /// Ensures a user label exists, returning its provider id.
    async fn ensure_label(&self, name: &str) -> ProviderResult<String>;

    // ---- drafts ----
    async fn list_drafts(&self) -> ProviderResult<Vec<Draft>>;
    async fn create_draft(&self, content: &DraftContent) -> ProviderResult<Draft>;
    async fn update_draft(&self, draft_id: &str, content: &DraftContent) -> ProviderResult<Draft>;
    async fn delete_draft(&self, draft_id: &str) -> ProviderResult<()>;
    /// Which message this draft is now, without its content. `None` only when
    /// the provider says there is no such draft; whatever keeps it from
    /// saying is an error. A list that lacks it is no answer: a list can be
    /// incomplete.
    async fn draft_now(&self, draft_id: &str) -> ProviderResult<Option<Draft>>;
    /// This draft and its whole message as the provider has them now.
    /// `NotFound` only when it says so about this draft.
    async fn get_draft(&self, draft_id: &str) -> ProviderResult<(Draft, Vec<u8>)>;

    // ---- identities ----
    async fn list_send_as(&self) -> ProviderResult<Vec<SendAsAlias>>;
    /// The display name mail from `address` was last sent under, read from
    /// the From headers of recent sent mail (D183): for an address the
    /// provider's settings give no name. `None` when none had one.
    async fn sent_name(&self, _address: &str) -> ProviderResult<Option<String>> {
        Ok(None)
    }

    /// The copy of `rfc822` in Sent, if the provider has already accepted it.
    /// Asked before a send is tried again, since a reply can be lost after the
    /// message was taken (REQ-CMP-31). A provider that cannot tell says so,
    /// and the send waits: it must never answer `None` for "unknown".
    async fn find_sent(&self, _rfc822: &[u8]) -> ProviderResult<Option<MessageRef>> {
        Err(ProviderError::unsupported("find_sent"))
    }

    // ---- triage state record (02 D6, REQ-PRV-34) ----
    /// The JSON body of the account's hidden state record, if one exists.
    async fn read_state_record(&self) -> ProviderResult<Option<serde_json::Value>>;
    /// Replaces the state record with `body`.
    async fn write_state_record(&self, body: &serde_json::Value) -> ProviderResult<()>;

    // ---- search and attachments (07, 06) ---------------------------------

    /// One page of thread ids matching the provider-native query `q`, newest first (07).
    async fn search_threads(&self, _q: &str, _page_token: Option<&str>, _max: u32) -> ProviderResult<Page<String>> {
        Err(ProviderError::unsupported("search_threads"))
    }
    /// Metadata for every message of one thread.
    async fn thread_meta(&self, _thread_id: &str) -> ProviderResult<Vec<MessageMeta>> {
        Err(ProviderError::unsupported("thread_meta"))
    }
    /// A message's structure and HTML body, without attachment bytes (REQ-ATT-01).
    async fn message_parts(&self, _id: &str) -> ProviderResult<MessageParts> {
        Err(ProviderError::unsupported("message_parts"))
    }
    /// Whether a dropped attachment download can resume at an offset (REQ-ATT-21; Gmail: no).
    fn ranged_attachments(&self) -> bool {
        false
    }
    /// One attachment's bytes from `offset` (always 0 unless ranged). `progress`
    /// receives the bytes received so far; `cancel` stops it with `Cancelled`.
    async fn fetch_attachment(
        &self,
        _message_id: &str,
        _attachment_id: &str,
        _offset: u64,
        _progress: &(dyn Fn(u64) + Send + Sync),
        _cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<u8>, AttachmentFetchError> {
        Err(AttachmentFetchError::Failed("unsupported: fetch_attachment".into()))
    }
}
