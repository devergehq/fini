//! Splitting secrets over numbered Credential Manager entries (15 D1, REQ-SEC-03, REQ-PLT-06).
//!
//! Windows refuses credential blobs over `CRED_MAX_CREDENTIAL_BLOB_SIZE` (2,560 bytes).
//! A secret is stored as numbered chunk entries `Fini.0/<item>`, `Fini.1/<item>`, … each at
//! most that size, plus a header entry `Fini/<item>` holding the chunk count. Reads join the
//! chunks in order. The backend (`CredWriteW` / `CredReadW` / `CredDeleteW` /
//! `CredEnumerateW` in `windows.rs`) only moves blobs.

use crate::secrets::{parse_item_account, SecretKey, SecretStore, SecretStoreError, SecretValue};

pub const CRED_MAX_CREDENTIAL_BLOB_SIZE: usize = 2560;

/// Raw generic-credential operations, one blob per target name.
pub trait CredentialBackend: Send + Sync {
    fn write(&self, target: &str, blob: &[u8]) -> Result<(), SecretStoreError>;
    fn read(&self, target: &str) -> Result<Option<Vec<u8>>, SecretStoreError>;
    fn delete(&self, target: &str) -> Result<(), SecretStoreError>;
    /// Target names starting with `prefix`.
    fn list(&self, prefix: &str) -> Result<Vec<String>, SecretStoreError>;
}

/// A `SecretStore` over any [`CredentialBackend`], splitting large secrets.
pub struct SplitCredentialStore<B> {
    backend: B,
}

const HEADER_PREFIX: &str = "Fini/";

fn corrupt() -> SecretStoreError {
    SecretStoreError::Platform("corrupt credential header".into())
}

impl<B: CredentialBackend> SplitCredentialStore<B> {
    pub fn new(backend: B) -> Self {
        SplitCredentialStore { backend }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    fn header(key: &SecretKey) -> String {
        format!("{HEADER_PREFIX}{}", key.item_account())
    }

    fn chunk(key: &SecretKey, i: usize) -> String {
        format!("Fini.{i}/{}", key.item_account())
    }

    fn count(&self, key: &SecretKey) -> Result<Option<usize>, SecretStoreError> {
        let Some(raw) = self.backend.read(&Self::header(key))? else { return Ok(None) };
        let text = String::from_utf8(raw).map_err(|_| corrupt())?;
        text.trim().parse::<usize>().map(Some).map_err(|_| corrupt())
    }
}

impl<B: CredentialBackend> SecretStore for SplitCredentialStore<B> {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
        let Some(n) = self.count(key)? else { return Ok(None) };
        let mut out = zeroize::Zeroizing::new(Vec::new());
        for i in 0..n {
            match self.backend.read(&Self::chunk(key, i))? {
                Some(part) => out.extend_from_slice(&part),
                // A missing chunk means a torn write: treat the secret as absent.
                None => return Ok(None),
            }
        }
        Ok(Some(SecretValue::new(out.to_vec())))
    }

    fn put(&self, key: &SecretKey, value: &SecretValue) -> Result<(), SecretStoreError> {
        let old = self.count(key)?.unwrap_or(0);
        let bytes = value.expose();
        let chunks: Vec<&[u8]> = if bytes.is_empty() {
            vec![&[][..]]
        } else {
            bytes.chunks(CRED_MAX_CREDENTIAL_BLOB_SIZE).collect()
        };
        for (i, part) in chunks.iter().enumerate() {
            self.backend.write(&Self::chunk(key, i), part)?;
        }
        self.backend.write(&Self::header(key), chunks.len().to_string().as_bytes())?;
        for i in chunks.len()..old {
            self.backend.delete(&Self::chunk(key, i))?;
        }
        Ok(())
    }

    /// Credential Manager has no write that refuses to replace, so this looks
    /// first: the header, and the first chunk of a torn write.
    fn add(&self, key: &SecretKey, value: &SecretValue) -> Result<bool, SecretStoreError> {
        if self.backend.read(&Self::header(key))?.is_some() || self.backend.read(&Self::chunk(key, 0))?.is_some() {
            return Ok(false);
        }
        self.put(key, value).map(|()| true)
    }

    fn delete(&self, key: &SecretKey) -> Result<bool, SecretStoreError> {
        let Some(n) = self.count(key)? else { return Ok(false) };
        self.backend.delete(&Self::header(key))?;
        for i in 0..n {
            self.backend.delete(&Self::chunk(key, i))?;
        }
        Ok(true)
    }

    fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
        Ok(self
            .backend
            .list(HEADER_PREFIX)?
            .iter()
            .filter_map(|t| t.strip_prefix(HEADER_PREFIX).and_then(parse_item_account))
            .collect())
    }
}

/// An in-memory backend that enforces the Windows blob limit, as `CredWriteW` does.
#[derive(Default)]
pub struct MemoryCredentialBackend {
    pub entries: std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>,
}

impl CredentialBackend for MemoryCredentialBackend {
    fn write(&self, target: &str, blob: &[u8]) -> Result<(), SecretStoreError> {
        if blob.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE {
            // ERROR_INVALID_PARAMETER, what CredWriteW returns for an oversized blob.
            return Err(SecretStoreError::Platform("CredWriteW: error 87".into()));
        }
        self.entries.lock().unwrap().insert(target.to_string(), blob.to_vec());
        Ok(())
    }
    fn read(&self, target: &str) -> Result<Option<Vec<u8>>, SecretStoreError> {
        Ok(self.entries.lock().unwrap().get(target).cloned())
    }
    fn delete(&self, target: &str) -> Result<(), SecretStoreError> {
        self.entries.lock().unwrap().remove(target);
        Ok(())
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>, SecretStoreError> {
        Ok(self.entries.lock().unwrap().keys().filter(|k| k.starts_with(prefix)).cloned().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::SecretKind;

    #[test]
    fn plt_06_windows_4kb_secret_round_trips_over_two_numbered_entries() {
        let store = SplitCredentialStore::new(MemoryCredentialBackend::default());
        let key = SecretKey::for_account(SecretKind::MicrosoftRefreshToken, "acct-ms".into());
        let secret: Vec<u8> = (0..4096u32).map(|i| (i * 7 % 251) as u8).collect();
        store.put(&key, &SecretValue::new(secret.clone())).unwrap();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), &secret[..]);

        let entries = store.backend().entries.lock().unwrap();
        let numbered: Vec<_> = entries.keys().filter(|k| k.starts_with("Fini.")).collect();
        assert_eq!(numbered, ["Fini.0/microsoft-refresh/acct-ms/-", "Fini.1/microsoft-refresh/acct-ms/-"]);
        assert!(entries.values().all(|b| b.len() <= CRED_MAX_CREDENTIAL_BLOB_SIZE));
        drop(entries);
        assert_eq!(store.keys().unwrap(), vec![key]);
    }

    #[test]
    fn plt_06_windows_add_never_replaces() {
        let store = SplitCredentialStore::new(MemoryCredentialBackend::default());
        let key = SecretKey::cache_root();
        assert!(store.add(&key, &"first".into()).unwrap());
        assert!(!store.add(&key, &"second".into()).unwrap());
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), b"first");
    }

    #[test]
    fn plt_06_windows_shrinking_secret_removes_stale_chunks() {
        let store = SplitCredentialStore::new(MemoryCredentialBackend::default());
        let key = SecretKey::for_account(SecretKind::MicrosoftRefreshToken, "a".into());
        store.put(&key, &SecretValue::new(vec![1u8; 6000])).unwrap();
        store.put(&key, &SecretValue::from("short")).unwrap();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), b"short");
        assert_eq!(store.backend().entries.lock().unwrap().len(), 2);
        assert!(store.delete(&key).unwrap());
        assert!(!store.delete(&key).unwrap());
        assert!(store.backend().entries.lock().unwrap().is_empty());
        assert_eq!(store.get(&key).unwrap(), None);
    }
}
