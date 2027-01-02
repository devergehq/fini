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
use fini_core::secret::{SecretKey, SecretKind, SecretStore, SecretStoreError, SecretValue};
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

pub(crate) fn disagrees() -> StoreError {
    SecretStoreError::Platform("it has the key of fini.db and does not give it".into()).into()
}

/// A new root key. It is nowhere yet.
pub(crate) fn new_root() -> Result<SecretValue, StoreError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| StoreError::Random(e.to_string()))?;
    let v = SecretValue::new(bytes.to_vec());
    bytes.zeroize();
    Ok(v)
}

/// The folders of [`opens`] begin with this.
const LOOK: &str = "fini.look";

/// Do these keys open the store at `db`, whose log is `log`? Neither file is changed. An
/// error: it can't be told.
///
/// Mostly the file alone says so. After a power cut its first page can be broken and whole in
/// the log only, and SQLite puts that right when it opens the two. So before the answer is no,
/// a copy of both is opened, in a folder in `dir`.
pub(crate) fn opens(db: &Path, log: &Path, dir: &Path, keys: &StoreKeys) -> Result<bool, StoreError> {
    if !holds_something(db)? {
        return Ok(false);
    }
    match file_opens(db, keys) {
        Err(StoreError::WrongKey) => {}
        r => return r.map(|()| true),
    }
    if !holds_something(log)? {
        return Ok(false);
    }
    // One that can't be deleted is not in the way.
    let look = (1..).map(|n| dir.join(if n == 1 { LOOK.into() } else { format!("{LOOK}-{n}") })).find(|p| p.symlink_metadata().is_err()).expect("the numbers don't end");
    // No room, no permission: that says nothing about the key.
    std::fs::create_dir(&look)?;
    let r = (|| {
        crate::blob::set_mode(&look, 0o700)?;
        // On APFS the copy shares the file's blocks: it needs hardly any time or room.
        std::fs::copy(db, look.join("fini.db"))?;
        std::fs::copy(log, look.join("fini.db-wal"))?;
        match crate::schema::open_keyed(&look.join("fini.db"), keys) {
            Ok(_) => Ok(true),
            Err(StoreError::WrongKey) => Ok(false),
            Err(e) => Err(e),
        }
    })();
    if let Err(e) = forget_looks(dir) {
        tracing::warn!(error = %e.kind(), "store: a copy for a look could not be deleted; the next start tries again");
    }
    r
}

/// Delete what [`opens`] copied. It is somebody's mail: a start that was cut off may have left
/// it, so every start does this, and no account is removed while it is there (REQ-SEC-29).
pub(crate) fn forget_looks(dir: &Path) -> std::io::Result<()> {
    let all = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        r => r?,
    };
    let mut result = Ok(());
    for e in all {
        let e = e?;
        let name = e.file_name();
        let number = name.to_str().and_then(|n| n.strip_prefix(LOOK)).map(|n| n.is_empty() || n.strip_prefix('-').is_some_and(|n| n.parse::<u32>().is_ok()));
        if number == Some(true) && e.file_type()?.is_dir() {
            result = std::fs::remove_dir_all(e.path()).and(result);
        }
    }
    result
}

/// Opens the file alone, without its log. Nothing is written, not even beside it.
pub(crate) fn file_opens(db: &Path, keys: &StoreKeys) -> Result<(), StoreError> {
    use rusqlite::{Connection, OpenFlags};
    let path: String = db.to_str().ok_or_else(|| StoreError::Other("the store's path is not text".into()))?.chars().map(|c| match c {
        '%' => "%25".into(),
        '?' => "%3f".into(),
        '#' => "%23".into(),
        c => c.to_string(),
    }).collect();
    let c = Connection::open_with_flags(format!("file:{path}?immutable=1"), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)?;
    c.pragma_update(None, "key", &*keys.sqlcipher_pragma_value() as &str)?;
    match c.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)) {
        Ok(_) => Ok(()),
        // The first page is not one of this key's. Another error says nothing about the key.
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::NotADatabase) => Err(StoreError::WrongKey),
        Err(e) => Err(e.into()),
    }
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
        if holds_something(db)? {
            return Self::find(secrets, db);
        }
        let key = SecretKey::cache_root();
        let root = match secrets.get(&key)? {
            Some(v) => v,
            None => {
                let v = new_root()?;
                // There is one after all: that one, or none.
                if secrets.add(&key, &v)? { v } else { secrets.get(&key)?.ok_or_else(disagrees)? }
            }
        };
        Self::of(&root)
    }

    fn of(root: &SecretValue) -> Result<StoreKeys, StoreError> {
        if root.len() == 32 { Ok(Self::derive(root.expose())) } else { Err(StoreError::BadRootKey) }
    }

    /// The keys of the store at `db`. Its root key is under the usual name, or, for a store
    /// that took the place of another one, under a name of its own (D271).
    ///
    /// If the secret store has one root key, it is that one, and opening the store says
    /// whether it fits. Of several it is the one that opens the store.
    ///
    /// There is none only if the secret store has no root key under any name, and says so
    /// twice, in two ways: the person may start again without the store because of it. Any
    /// doubt is the secret store's (D270).
    pub(crate) fn find(secrets: &dyn SecretStore, db: &Path) -> Result<StoreKeys, StoreError> {
        let usual = SecretKey::cache_root();
        let mut roots: Vec<SecretValue> = secrets.get(&usual)?.into_iter().collect();
        // The usual start: one question to the secret store.
        if let Some(Ok(keys)) = roots.first().map(Self::of) {
            if file_opens(db, &keys).is_ok() {
                return Ok(keys);
            }
        }
        let all = match (secrets.keys(), roots.first()) {
            (Ok(all), _) => all,
            // It gave one key and can't say which others there are: opening says if it fits.
            (Err(_), Some(root)) => return Self::of(root),
            (Err(e), None) => return Err(e.into()),
        };
        if roots.is_empty() && all.contains(&usual) {
            return Err(disagrees());
        }
        for k in all.iter().filter(|k| k.kind == SecretKind::CacheRootKey && k.account.is_none() && **k != usual) {
            roots.push(secrets.get(k)?.ok_or_else(disagrees)?);
        }
        match &roots[..] {
            [] => return Err(StoreError::KeyMissing),
            [one] => return Self::of(one),
            _ => {}
        }
        let dir = db.parent().unwrap_or(Path::new("."));
        let mut unsure = None;
        for keys in roots.iter().filter_map(|r| Self::of(r).ok()) {
            match opens(db, &crate::swap::log_of(db), dir, &keys) {
                Ok(true) => return Ok(keys),
                Ok(false) => {}
                Err(e) => unsure = Some(e),
            }
        }
        Err(unsure.unwrap_or(StoreError::WrongKey))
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
