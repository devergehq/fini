//! The encrypted blob cache (15 D2, REQ-SEC-06; 14 REQ-PLT-15).
//!
//! Message bodies (RFC 5322), cached attachments, rendered HTML and raw
//! source are zstd-compressed and then sealed with AES-256-GCM under a key
//! derived from the cache root key. File layout:
//!
//! ```text
//! <cache>/blobs/<HMAC(account)>/<HMAC(kind, message, part)>
//! file = "RFB1" | nonce (12) | AES-256-GCM(zstd(plaintext)), AAD = relative path
//! ```
//!
//! Names are keyed HMACs, so no file or directory names an account, a
//! message id or a subject (REQ-SEC-29: "no cache file names that account").

use crate::keys::{hex, StoreKeys};
use crate::StoreError;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hmac::{Hmac, Mac};
use fini_core::ids::{AccountId, MessageId};
use sha2::Sha256;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAGIC: &[u8; 4] = b"RFB1";

/// What a blob is.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BlobKind {
    /// The message's RFC 5322 bytes (also behind the raw-source view).
    Body,
    /// Raw source (`.eml`) when cached separately from the body.
    RawSource,
    /// Rendered HTML for the reader.
    RenderedHtml,
    /// An attachment, by MIME part id.
    Attachment(String),
}

impl BlobKind {
    fn tag(&self) -> String {
        match self {
            BlobKind::Body => "body".into(),
            BlobKind::RawSource => "raw".into(),
            BlobKind::RenderedHtml => "html".into(),
            BlobKind::Attachment(p) => format!("att:{p}"),
        }
    }
}

pub struct BlobCache {
    root: PathBuf,
    keys: StoreKeys,
}

impl BlobCache {
    pub(crate) fn new(root: PathBuf, keys: StoreKeys) -> Result<Self, StoreError> {
        fs::create_dir_all(&root)?;
        set_mode(&root, 0o700)?;
        Ok(BlobCache { root, keys })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn name(&self, input: &str) -> String {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.keys.names).expect("hmac key");
        mac.update(input.as_bytes());
        hex(&mac.finalize().into_bytes()[..20])
    }

    fn account_dir(&self, account: &AccountId) -> PathBuf {
        self.root.join(self.name(&format!("account\0{account}")))
    }

    fn rel_path(&self, account: &AccountId, message: &MessageId, kind: &BlobKind) -> (PathBuf, String) {
        let dir = self.name(&format!("account\0{account}"));
        let file = self.name(&format!("blob\0{account}\0{message}\0{}", kind.tag()));
        (self.root.join(&dir).join(&file), format!("{dir}/{file}"))
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new_from_slice(&self.keys.blob).expect("32-byte key")
    }

    /// Compress, seal and write a blob atomically. Returns its path.
    pub fn put(&self, account: &AccountId, message: &MessageId, kind: &BlobKind, plaintext: &[u8]) -> Result<PathBuf, StoreError> {
        let (path, aad) = self.rel_path(account, message, kind);
        let dir = path.parent().expect("has parent");
        fs::create_dir_all(dir)?;
        set_mode(dir, 0o700)?;
        let compressed = zeroize::Zeroizing::new(ruzstd::encoding::compress_to_vec(plaintext, ruzstd::encoding::CompressionLevel::Fastest));
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|e| StoreError::Random(e.to_string()))?;
        let ct = self
            .cipher()
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: &compressed, aad: aad.as_bytes() })
            .map_err(|_| StoreError::Crypto)?;
        let tmp = path.with_extension("tmp");
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(MAGIC)?;
            f.write_all(&nonce)?;
            f.write_all(&ct)?;
            f.sync_all()?;
        }
        set_mode(&tmp, 0o600)?;
        fs::rename(&tmp, &path)?;
        Ok(path)
    }

    /// Read and open a blob. `Ok(None)` if not cached (evicted or never
    /// fetched); the caller then re-fetches from the provider.
    pub fn get(&self, account: &AccountId, message: &MessageId, kind: &BlobKind) -> Result<Option<zeroize::Zeroizing<Vec<u8>>>, StoreError> {
        let (path, aad) = self.rel_path(account, message, kind);
        let data = match fs::read(&path) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if data.len() < 16 || &data[..4] != MAGIC {
            return Err(StoreError::Crypto);
        }
        let compressed = zeroize::Zeroizing::new(
            self.cipher()
                .decrypt(Nonce::from_slice(&data[4..16]), Payload { msg: &data[16..], aad: aad.as_bytes() })
                .map_err(|_| StoreError::Crypto)?,
        );
        Ok(Some(zeroize::Zeroizing::new(zstd_decode(&compressed)?)))
    }

    pub fn contains(&self, account: &AccountId, message: &MessageId, kind: &BlobKind) -> bool {
        self.rel_path(account, message, kind).0.exists()
    }

    /// Delete the blobs of one message; `parts` are its attachments' part
    /// ids. Tries them all, then returns the first error.
    pub fn remove_message(&self, account: &AccountId, message: &MessageId, parts: &[String]) -> Result<usize, StoreError> {
        let kinds = [BlobKind::Body, BlobKind::RawSource, BlobKind::RenderedHtml].into_iter().chain(parts.iter().cloned().map(BlobKind::Attachment));
        let (mut n, mut failed) = (0, None);
        for k in kinds {
            match fs::remove_file(self.rel_path(account, message, &k).0) {
                Ok(()) => n += 1,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => failed = failed.or(Some(e)),
            }
        }
        failed.map_or(Ok(n), |e| Err(e.into()))
    }

    /// Delete every blob of an account. Returns the number of files removed.
    pub fn remove_account(&self, account: &AccountId) -> Result<usize, StoreError> {
        let dir = self.account_dir(account);
        if !dir.exists() {
            return Ok(0);
        }
        let n = fs::read_dir(&dir)?.count();
        fs::remove_dir_all(&dir)?;
        Ok(n)
    }

    /// Evict blobs not written for `max_age` (default policy: 180 days).
    /// Metadata stays in the database. Returns the number evicted.
    /// Nothing calls this yet. Attachment records with a `srcN` part have no copy of their
    /// own: they open from the message's stored source, so evicting that means fetching it again.
    pub fn evict_older_than(&self, max_age: Duration) -> Result<usize, StoreError> {
        let cutoff = SystemTime::now() - max_age;
        let mut n = 0;
        for acct in fs::read_dir(&self.root)? {
            let acct = acct?;
            if !acct.file_type()?.is_dir() {
                continue;
            }
            for f in fs::read_dir(acct.path())? {
                let f = f?;
                if f.metadata()?.modified()? < cutoff {
                    fs::remove_file(f.path())?;
                    n += 1;
                }
            }
        }
        Ok(n)
    }
}

pub(crate) fn set_mode(p: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(p, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (p, mode);
        Ok(())
    }
}

/// Decode one zstd frame (pure Rust, so every target builds without C).
pub(crate) fn zstd_decode(data: &[u8]) -> Result<Vec<u8>, StoreError> {
    use std::io::Read;
    let mut src = data;
    let mut dec = ruzstd::decoding::StreamingDecoder::new(&mut src).map_err(|e| StoreError::Other(format!("zstd: {e}")))?;
    let mut out = Vec::new();
    dec.read_to_end(&mut out)?;
    Ok(out)
}
