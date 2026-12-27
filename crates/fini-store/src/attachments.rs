//! Attachment metadata (06 "Model"): one row per attachment, inline part,
//! cloud link or extracted file, recorded at sync time from the message
//! structure so the attachment library and search work before any byte is
//! downloaded. Bytes live in the encrypted blob cache ([`crate::blob`]).

use crate::{Store, StoreError};
use fini_core::ids::{AccountId, MessageId, ThreadId};
use rusqlite::{params, Connection, Row};

/// How the part reached the message (06 `disposition`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Attachment,
    Inline,
    CloudLink,
    /// Pulled out of `winmail.dat` or an archive listing.
    Extracted,
}

/// Where the bytes are (06 `state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentState {
    MetadataOnly,
    Downloading,
    Cached,
    Pinned,
    Failed,
}

/// 06 `risk`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    None,
    Caution,
    Dangerous,
}

macro_rules! text_enum {
    ($t:ty { $($v:ident => $s:literal),* $(,)? }) => {
        impl $t {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$v => $s),* }
            }
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some(Self::$v),)* _ => None }
            }
        }
    };
}
text_enum!(Disposition { Attachment => "attachment", Inline => "inline", CloudLink => "cloud_link", Extracted => "extracted" });
text_enum!(AttachmentState {
    MetadataOnly => "metadata_only",
    Downloading => "downloading",
    Cached => "cached",
    Pinned => "pinned",
    Failed => "failed",
});
text_enum!(Risk { None => "none", Caution => "caution", Dangerous => "dangerous" });

/// One attachment record (06 "Model").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentRecord {
    /// Fini id.
    pub id: String,
    pub account: AccountId,
    pub message: MessageId,
    pub thread: ThreadId,
    /// MIME part id or the provider's attachment id, for lazy download.
    pub part_id: String,
    /// As declared, after sanitising.
    pub filename: String,
    pub declared_type: String,
    /// From magic bytes, once downloaded.
    pub sniffed_type: Option<String>,
    /// Declared size, then actual.
    pub size: u64,
    /// Hex, after download (de-duplication).
    pub sha256: Option<String>,
    pub disposition: Disposition,
    /// For `cid:` resolution.
    pub content_id: Option<String>,
    /// Copied from the message for fast library queries.
    pub sender: String,
    pub date_ms: i64,
    pub subject: String,
    pub state: AttachmentState,
    pub risk: Risk,
    /// Pinned files are never evicted from the cache.
    pub pinned: bool,
    /// For least-recently-used eviction.
    pub last_used_ms: Option<i64>,
}

const COLS: &str = "id,account_id,message_id,thread_id,part_id,filename,declared_type,sniffed_type,size,sha256,disposition,content_id,sender,date_ms,subject,state,risk,pinned,last_used_ms";

fn bad(col: usize, v: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, format!("unknown value {v:?}").into())
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<AttachmentRecord> {
    let disp: String = r.get(10)?;
    let state: String = r.get(15)?;
    let risk: String = r.get(16)?;
    Ok(AttachmentRecord {
        id: r.get(0)?,
        account: AccountId::new(r.get::<_, String>(1)?),
        message: MessageId::new(r.get::<_, String>(2)?),
        thread: ThreadId::new(r.get::<_, String>(3)?),
        part_id: r.get(4)?,
        filename: r.get(5)?,
        declared_type: r.get(6)?,
        sniffed_type: r.get(7)?,
        size: r.get::<_, i64>(8)? as u64,
        sha256: r.get(9)?,
        disposition: Disposition::parse(&disp).ok_or_else(|| bad(10, disp))?,
        content_id: r.get(11)?,
        sender: r.get(12)?,
        date_ms: r.get(13)?,
        subject: r.get(14)?,
        state: AttachmentState::parse(&state).ok_or_else(|| bad(15, state))?,
        risk: Risk::parse(&risk).ok_or_else(|| bad(16, risk))?,
        pinned: r.get(17)?,
        last_used_ms: r.get(18)?,
    })
}

fn query(c: &Connection, sql_tail: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<AttachmentRecord>, StoreError> {
    let mut st = c.prepare(&format!("SELECT {COLS} FROM attachments {sql_tail}"))?;
    let rows = st.query_map(args, from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

impl Store {
    /// Insert or replace an attachment record (keyed by `id`).
    pub fn upsert_attachment(&self, a: &AttachmentRecord) -> Result<(), StoreError> {
        let a = a.clone();
        self.writer().call(move |c| {
            c.execute(
                &format!(
                    "INSERT INTO attachments ({COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)
                     ON CONFLICT(id) DO UPDATE SET account_id=?2, message_id=?3, thread_id=?4, part_id=?5, filename=?6,
                       declared_type=?7, sniffed_type=?8, size=?9, sha256=?10, disposition=?11, content_id=?12, sender=?13,
                       date_ms=?14, subject=?15, state=?16, risk=?17, pinned=?18, last_used_ms=?19"
                ),
                params![
                    a.id,
                    a.account.as_str(),
                    a.message.as_str(),
                    a.thread.as_str(),
                    a.part_id,
                    a.filename,
                    a.declared_type,
                    a.sniffed_type,
                    a.size as i64,
                    a.sha256,
                    a.disposition.as_str(),
                    a.content_id,
                    a.sender,
                    a.date_ms,
                    a.subject,
                    a.state.as_str(),
                    a.risk.as_str(),
                    a.pinned,
                    a.last_used_ms
                ],
            )?;
            Ok(())
        })
    }

    /// One message's attachments, in part order.
    pub fn attachments_for_message(&self, account: &AccountId, message: &MessageId) -> Result<Vec<AttachmentRecord>, StoreError> {
        let (a, m) = (account.clone(), message.clone());
        self.read(move |c| query(c, "WHERE account_id=?1 AND message_id=?2 ORDER BY part_id, id", &[&a.as_str(), &m.as_str()]))
    }

    /// The messages with a calendar file, newest first, as far back as an
    /// invite still matters.
    pub fn invites(&self, account: &AccountId) -> Result<Vec<(MessageId, ThreadId)>, StoreError> {
        let a = account.clone();
        const ONES: &str = "WHERE account_id=?1 AND (declared_type IN ('text/calendar', 'application/ics') OR filename LIKE '%.ics') ORDER BY date_ms DESC, id LIMIT 1000";
        let all = self.read(move |c| query(c, ONES, &[&a.as_str()]))?;
        Ok(all.into_iter().map(|r| (r.message, r.thread)).collect())
    }

    /// Every attachment record, newest message first (the library).
    pub fn attachments(&self) -> Result<Vec<AttachmentRecord>, StoreError> {
        self.read(|c| query(c, "ORDER BY date_ms DESC, id", &[]))
    }
}
