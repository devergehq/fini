//! Durable sends (05 D5, REQ-CMP-31/38/40). A message in its undo-send hold
//! is an Outbox entry in the local store, written before the countdown toast
//! appears; it moves to `sending` at release and is removed once the provider
//! confirms. A failed or offline send stays as a queued entry with the
//! provider's error.
//!
//! fini-store has no outbox API yet, so this is a small trait with a JSON
//! file and an in-memory implementation; the file store is replaced by
//! fini-store's once it lands.

use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendState {
    /// In its undo window; `release_at_ms` is when it goes.
    Held,
    /// Handed to the provider, not yet confirmed.
    Sending,
    /// Failed or offline: in the visible Outbox with the reason, retried with backoff.
    Queued { error: String },
    /// Found more than 15 minutes overdue after a crash or sleep: the user decides.
    Overdue,
}

/// What reopening a cancelled or overdue send needs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub reply_thread: Option<String>,
    /// "Email my answer" (D182): its calendar part, so Undo knows it after a relaunch.
    pub calendar_reply: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSend {
    pub key: String,
    pub account: String,
    pub draft: Option<String>,
    pub thread: Option<String>,
    pub rfc822: Vec<u8>,
    pub release_at_ms: i64,
    pub state: SendState,
    /// Send and mark Done: the thread to restore if the send is undone.
    pub done_thread: Option<String>,
    pub snapshot: Snapshot,
    /// Retries so far (backoff).
    pub attempts: u32,
    pub next_try_ms: i64,
}

pub trait SendStore {
    fn load(&self) -> Vec<StoredSend>;
    fn save(&self, all: &[StoredSend]) -> std::io::Result<()>;
}

/// In memory; clones share the entries, so a test can "relaunch" with the same store.
#[derive(Clone, Default)]
pub struct MemoryStore(pub Rc<RefCell<Vec<StoredSend>>>);

impl SendStore for MemoryStore {
    fn load(&self) -> Vec<StoredSend> {
        self.0.borrow().clone()
    }
    fn save(&self, all: &[StoredSend]) -> std::io::Result<()> {
        *self.0.borrow_mut() = all.to_vec();
        Ok(())
    }
}

/// A JSON file, written atomically (temp file then rename).
pub struct JsonFileStore {
    pub path: PathBuf,
}

impl SendStore for JsonFileStore {
    fn load(&self) -> Vec<StoredSend> {
        std::fs::read(&self.path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn save(&self, all: &[StoredSend]) -> std::io::Result<()> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(all).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, &self.path)
    }
}

/// Default location: `~/Library/Application Support/Fini/outbox.json`.
pub fn default_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join("Library/Application Support/Fini/outbox.json")
}
