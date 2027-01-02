//! Store keys (15 D2, REQ-SEC-05, REQ-SEC-06).
//!
//! One 256-bit random **cache root key** lives in the `SecretStore`
//! (Keychain) and nowhere else. Every working key is derived from it with
//! HKDF-SHA256 and held only in memory, zeroed on drop:
//! - the SQLCipher raw key (`fini/v1/sqlcipher`);
//! - the blob-cache AES-256-GCM key (`fini/v1/blob-aead`);
//! - the blob-cache file-naming HMAC key (`fini/v1/blob-names`), so cache
//!   file and directory names reveal no account, message id or subject.

use crate::StoreError;
use hkdf::Hkdf;
use fini_core::secret::{SecretKey, SecretStore, SecretStoreError, SecretValue};
use sha2::Sha256;
use std::path::Path;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// An empty file is not a store yet. Its log files don't count: without the
/// file SQLite doesn't read them.
fn holds_something(db: &Path) -> Result<bool, StoreError> {
    match std::fs::metadata(db) {
        Ok(m) => Ok(m.len() > 0),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// `secrets` said that it has no `key`, and there is a store. Only a second
/// answer, to another question, makes that true: the person may start again
/// without the store because of it. Any doubt is the secret store's (D270).
fn not_found(secrets: &dyn SecretStore, key: &SecretKey) -> StoreError {
    match secrets.keys() {
        Ok(all) if all.contains(key) => disagrees(),
        Ok(_) => StoreError::KeyMissing,
        Err(e) => e.into(),
    }
}

fn disagrees() -> StoreError {
    SecretStoreError::Platform("it has the key of fini.db and does not give it".into()).into()
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct StoreKeys {
    pub(crate) db: [u8; 32],
    pub(crate) blob: [u8; 32],
    pub(crate) names: [u8; 32],
}

impl std::fmt::Debug for StoreKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoreKeys(***)")
    }
}

impl StoreKeys {
    /// Read the root key from `secrets`, generating and storing a fresh one
    /// on first launch: only while there is no store at `db`, which no other
    /// key than its own opens, and never in place of one that is there (D262).
    pub fn load_or_create(secrets: &dyn SecretStore, db: &Path) -> Result<StoreKeys, StoreError> {
        let key = SecretKey::cache_root();
        let root = match secrets.get(&key)? {
            Some(v) => v,
            None if holds_something(db)? => return Err(not_found(secrets, &key)),
            None => {
                let mut bytes = [0u8; 32];
                getrandom::fill(&mut bytes).map_err(|e| StoreError::Random(e.to_string()))?;
                let v = SecretValue::new(bytes.to_vec());
                bytes.zeroize();
                // There is one after all: that one, or none.
                if secrets.add(&key, &v)? { v } else { secrets.get(&key)?.ok_or_else(disagrees)? }
            }
        };
        if root.len() != 32 {
            return Err(StoreError::BadRootKey);
        }
        Ok(Self::derive(root.expose()))
    }

    pub(crate) fn derive(root: &[u8]) -> StoreKeys {
        let hk = Hkdf::<Sha256>::new(Some(b"fini-store"), root);
        let mut k = StoreKeys { db: [0; 32], blob: [0; 32], names: [0; 32] };
        hk.expand(b"fini/v1/sqlcipher", &mut k.db).expect("32 bytes");
        hk.expand(b"fini/v1/blob-aead", &mut k.blob).expect("32 bytes");
        hk.expand(b"fini/v1/blob-names", &mut k.names).expect("32 bytes");
        k
    }

    /// The 32-byte key for fini-render's encrypted raw-source cache
    /// (`RawSourceCache::new`), derived from the same root (15 D2).
    pub fn raw_source_key(&self) -> zeroize::Zeroizing<[u8; 32]> {
        let hk = Hkdf::<Sha256>::new(Some(b"fini-store"), &self.blob);
        let mut k = zeroize::Zeroizing::new([0u8; 32]);
        hk.expand(b"fini/v1/raw-source", &mut *k).expect("32 bytes");
        k
    }

    /// `x'<hex>'` raw-key literal for `PRAGMA key` (no KDF: the key is
    /// already 256 random-derived bits).
    pub(crate) fn sqlcipher_pragma_value(&self) -> zeroize::Zeroizing<String> {
        zeroize::Zeroizing::new(format!("x'{}'", hex(&self.db)))
    }
}

pub(crate) fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 15) as usize] as char);
    }
    s
}
