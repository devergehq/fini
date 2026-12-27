//! Where a message's raw source is kept once fetched (REQ-PRV-40).
//!
//! Sync fetches a message's source at most once: the DKIM/DMARC check at sync
//! (REQ-SEC-14), classification and the reader all read the same stored copy. fini-app
//! installs the encrypted raw-source cache (`fini_render::rawcache`); tests use
//! [`MemoryRawCache`].

use fini_provider::AccountId;
use std::collections::HashMap;
use std::sync::Mutex;

pub trait RawCache: Send + Sync {
    /// The stored source of `id`, if any. Never touches the network.
    fn get(&self, account: &AccountId, id: &str) -> Option<Vec<u8>>;
    fn put(&self, account: &AccountId, id: &str, raw: &[u8]);
    fn contains(&self, account: &AccountId, id: &str) -> bool {
        self.get(account, id).is_some()
    }
    /// The message is gone from `account`: delete its source, unless another
    /// account has a message with this id. Whether one was deleted.
    fn remove(&self, account: &AccountId, id: &str) -> std::io::Result<bool>;
}

/// Raw sources held in memory.
#[derive(Default)]
pub struct MemoryRawCache {
    data: Mutex<HashMap<(AccountId, String), Vec<u8>>>,
}

impl MemoryRawCache {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn len(&self) -> usize {
        self.data.lock().unwrap().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl RawCache for MemoryRawCache {
    fn get(&self, account: &AccountId, id: &str) -> Option<Vec<u8>> {
        self.data.lock().unwrap().get(&(account.clone(), id.to_string())).cloned()
    }
    fn put(&self, account: &AccountId, id: &str, raw: &[u8]) {
        self.data.lock().unwrap().insert((account.clone(), id.to_string()), raw.to_vec());
    }
    fn contains(&self, account: &AccountId, id: &str) -> bool {
        self.data.lock().unwrap().contains_key(&(account.clone(), id.to_string()))
    }
    fn remove(&self, account: &AccountId, id: &str) -> std::io::Result<bool> {
        Ok(self.data.lock().unwrap().remove(&(account.clone(), id.to_string())).is_some())
    }
}
