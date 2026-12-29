//! The attachment cache (06 "Model"): ciphertext only, in the store's blob
//! cache; background download of small recent files (REQ-ATT-02); a size cap
//! with least-recently-used eviction that never evicts pinned files
//! (REQ-ATT-03).

use super::risk::{self, sniff};
use crate::search::source::{ErrorKind, SearchError};
use fini_store::attachments::{AttachmentRecord, AttachmentState, Risk};
use fini_store::{BlobKind, Store, StoreError};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const BACKGROUND_MAX_SIZE: u64 = 10 * 1024 * 1024;
pub const BACKGROUND_MAX_AGE_MS: i64 = 30 * 86_400_000;
pub const DEFAULT_CAP: u64 = 5 * 1024 * 1024 * 1024;

/// Whether an attachment is downloaded in the background after sync.
pub fn wants_background(r: &AttachmentRecord, now_ms: i64) -> bool {
    r.size < BACKGROUND_MAX_SIZE
        && now_ms - r.date_ms <= BACKGROUND_MAX_AGE_MS
        && r.risk != Risk::Dangerous
        && risk::assess(&r.filename, &r.declared_type, None).level != Risk::Dangerous
        && r.state == AttachmentState::MetadataOnly
}

pub struct Cache {
    pub store: Arc<Store>,
    pub cap: u64,
    /// Blob files written this session, by record id.
    files: Mutex<BTreeMap<String, PathBuf>>,
}

fn kind(r: &AttachmentRecord) -> BlobKind {
    BlobKind::Attachment(r.part_id.clone())
}

impl Cache {
    pub fn new(store: Arc<Store>, cap: u64) -> Self {
        Cache { store, cap, files: Mutex::new(BTreeMap::new()) }
    }

    /// Seal `bytes` into the cache and record the download, then evict down
    /// to the cap.
    pub fn put(&self, r: &mut AttachmentRecord, bytes: &[u8], now_ms: i64) -> Result<(), StoreError> {
        let path = self.store.blobs().put(&r.account, &r.message, &kind(r), bytes)?;
        self.files.lock().unwrap().insert(r.id.clone(), path);
        r.sha256 = Some(Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect());
        r.sniffed_type = sniff(bytes).map(str::to_string);
        r.size = bytes.len() as u64;
        r.state = if r.pinned { AttachmentState::Pinned } else { AttachmentState::Cached };
        r.last_used_ms = Some(now_ms);
        let assessed = risk::assess(&r.filename, &r.declared_type, Some(bytes)).level;
        r.risk = assessed;
        self.store.upsert_attachment(r)?;
        self.evict()?;
        Ok(())
    }

    /// The plaintext, in memory, if cached; marks it used.
    pub fn get(&self, r: &mut AttachmentRecord, now_ms: i64) -> Result<Option<zeroize::Zeroizing<Vec<u8>>>, StoreError> {
        let b = self.store.blobs().get(&r.account, &r.message, &kind(r))?;
        if b.is_some() {
            r.last_used_ms = Some(now_ms);
            self.store.upsert_attachment(r)?;
        }
        Ok(b)
    }

    pub fn contains(&self, r: &AttachmentRecord) -> bool {
        self.store.blobs().contains(&r.account, &r.message, &kind(r))
    }

    pub fn pin(&self, r: &mut AttachmentRecord, pinned: bool) -> Result<(), StoreError> {
        r.pinned = pinned;
        if self.contains(r) {
            r.state = if pinned { AttachmentState::Pinned } else { AttachmentState::Cached };
        }
        self.store.upsert_attachment(r)
    }

    fn file_size(&self, id: &str) -> u64 {
        self.files.lock().unwrap().get(id).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0)
    }

    /// Bytes the cache holds on disk for attachments.
    pub fn usage(&self) -> u64 {
        let ids: Vec<String> = self.files.lock().unwrap().keys().cloned().collect();
        ids.iter().map(|i| self.file_size(i)).sum()
    }

    /// Evict least-recently-used unpinned files until at or under the cap.
    /// Returns the evicted record ids.
    pub fn evict(&self) -> Result<Vec<String>, StoreError> {
        let mut used = self.usage();
        if used <= self.cap {
            return Ok(vec![]);
        }
        let mut candidates: Vec<AttachmentRecord> = self
            .store
            .attachments()?
            .into_iter()
            .filter(|r| !r.pinned && r.state == AttachmentState::Cached && self.files.lock().unwrap().contains_key(&r.id))
            .collect();
        candidates.sort_by_key(|r| r.last_used_ms.unwrap_or(0));
        let mut out = vec![];
        for mut r in candidates {
            if used <= self.cap {
                break;
            }
            let size = self.file_size(&r.id);
            if let Some(p) = self.files.lock().unwrap().remove(&r.id) {
                std::fs::remove_file(&p)?;
            }
            used = used.saturating_sub(size);
            r.state = AttachmentState::MetadataOnly;
            self.store.upsert_attachment(&r)?;
            out.push(r.id);
        }
        Ok(out)
    }
}

/// After sync: download small recent attachments in the background
/// (REQ-ATT-02). Returns the ids cached.
pub async fn background(src: &dyn super::download::AttachmentSource, cache: &Cache, records: &mut [AttachmentRecord], now_ms: i64) -> Vec<String> {
    let mut out = vec![];
    let never = std::sync::atomic::AtomicBool::new(false);
    for r in records.iter_mut().filter(|r| wants_background(r, now_ms)) {
        let got = super::download::download(src, r.message.as_str(), &r.part_id, r.size, &|_| {}, &never, std::time::Duration::from_millis(50)).await;
        if let Ok(bytes) = got {
            if cache.put(r, &bytes, now_ms).is_ok() {
                out.push(r.id.clone());
            }
        }
    }
    out
}

/// The records `f` makes of one message. If it stops on it, that message has none, and the
/// mail after it goes on (D220).
fn made(account: &fini_core::ids::AccountId, f: impl FnOnce() -> Vec<AttachmentRecord>) -> Vec<AttachmentRecord> {
    fini_core::guard::caught_now(f).unwrap_or_else(|place| {
        tracing::warn!(account = %account.as_str(), %place, "attachments: a message's files could not be listed");
        vec![]
    })
}

/// Sync-time attachment work for a message whose source is here (REQ-ATT-01, REQ-ATT-20):
/// record its attachments and cloud links. Nothing is downloaded, and no file is copied:
/// each is cut from the source when it is used. Records made from Gmail's list, by Fini
/// 0.1.30 and earlier, stay, with the files cached for them.
pub fn from_source(cache: &Cache, account: &fini_core::ids::AccountId, message: &str, raw: &[u8]) -> Result<(), StoreError> {
    let id = fini_core::ids::MessageId::new(message);
    if !cache.store.attachments_for_message(account, &id)?.is_empty() {
        return Ok(());
    }
    let Some(m) = cache.store.message(account, &id)? else { return Ok(()) };
    let records = made(account, || super::meta::from_source(account, message, m.thread_id.as_str(), m.date_ms, raw));
    records.iter().try_for_each(|r| cache.store.upsert_attachment(r))
}

/// The same for a message outside the inbox that Fini has no source of: record every attachment's
/// metadata from the message structure (REQ-ATT-01) and its cloud links
/// (REQ-ATT-20), then download what the background policy allows (REQ-ATT-02).
pub async fn on_sync(src: &dyn super::download::AttachmentSource, cache: &Cache, account: &fini_core::ids::AccountId, message: &str, now_ms: i64) -> Result<Vec<AttachmentRecord>, SearchError> {
    let m = src.message_parts(message).await?;
    let mut records = made(account, || {
        let mut records = super::meta::from_parts(account, &m);
        records.extend(super::meta::cloud_records(account, &m));
        records
    });
    for r in &records {
        cache.store.upsert_attachment(r).map_err(|e| SearchError { kind: ErrorKind::Other, reason: e.to_string() })?;
    }
    background(src, cache, &mut records, now_ms).await;
    Ok(records)
}
