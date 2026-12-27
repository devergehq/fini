//! Raw source at rest (REQ-RDR-33, REQ-SEC-06): fetched on demand, cached only
//! as AES-256-GCM ciphertext under the SEC cache key; "Save as .eml" writes the
//! exact bytes with the quarantine attribute.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const NONCE_LEN: usize = 12;

/// Encrypted raw-source cache. The 32-byte key is derived from the cache root key by fini-store.
pub struct RawSourceCache {
    dir: PathBuf,
    cipher: Aes256Gcm,
}

fn name_for(message_id: &str) -> String {
    message_id.bytes().map(|b| format!("{b:02x}")).collect::<String>() + ".raw"
}

/// The message id a file name was made from, if [`name_for`] made it.
fn id_of(name: &str) -> Option<String> {
    let hex = name.strip_suffix(".raw")?;
    let bytes = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok().filter(|id| !id.is_empty() && name_for(id) == name)
}

/// A file this cache wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawFile {
    pub path: PathBuf,
    pub message_id: String,
    /// A write that never finished: no source, whatever message it is of.
    pub unfinished: bool,
    pub modified: SystemTime,
}

impl RawSourceCache {
    pub fn new(dir: PathBuf, key: &[u8; 32]) -> Self {
        Self { dir, cipher: Aes256Gcm::new_from_slice(key).expect("32-byte key") }
    }

    pub fn put(&self, message_id: &str, raw: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
        let ct = self
            .cipher
            .encrypt(&Nonce::from(nonce), raw)
            .map_err(|_| io::Error::other("encrypt"))?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ct);
        let tmp = self.dir.join(format!(".{}.tmp", name_for(message_id)));
        fs::write(&tmp, out)?;
        fs::rename(tmp, self.dir.join(name_for(message_id)))
    }

    /// Delete a message's source. Whether there was one.
    pub fn remove(&self, message_id: &str) -> io::Result<bool> {
        match fs::remove_file(self.dir.join(name_for(message_id))) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The files this cache wrote. Anything else in its folder is not listed.
    pub fn files(&self) -> io::Result<Vec<RawFile>> {
        let dir = match fs::read_dir(&self.dir) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e),
        };
        let mut out = vec![];
        for f in dir {
            let f = f?;
            let name = f.file_name();
            let Some(name) = name.to_str() else { continue };
            let whole = name.strip_prefix('.').and_then(|n| n.strip_suffix(".tmp"));
            let Some(message_id) = id_of(whole.unwrap_or(name)) else { continue };
            // Not followed: a link is not one of ours.
            let meta = match f.metadata() {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if meta.is_file() {
                out.push(RawFile { path: f.path(), message_id, unfinished: whole.is_some(), modified: meta.modified()? });
            }
        }
        Ok(out)
    }

    pub fn get(&self, message_id: &str) -> io::Result<Option<Vec<u8>>> {
        let p = self.dir.join(name_for(message_id));
        let data = match fs::read(p) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if data.len() < NONCE_LEN {
            return Err(io::Error::other("short"));
        }
        let (n, ct) = data.split_at(NONCE_LEN);
        self.cipher
            .decrypt(&Nonce::try_from(n).map_err(|_| io::Error::other("nonce"))?, ct)
            .map(Some)
            .map_err(|_| io::Error::other("decrypt"))
    }
}

/// "Save as .eml": the exact decoded bytes, with `com.apple.quarantine`.
pub fn save_eml(path: &Path, raw: &[u8]) -> io::Result<()> {
    fs::write(path, raw)?;
    crate::quarantine::mark(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec_29_a_source_is_deleted_by_its_message_id() {
        let dir = tempfile::tempdir().unwrap();
        let c = RawSourceCache::new(dir.path().join("raw"), &[7; 32]);
        assert!(!c.remove("m1").unwrap(), "no folder yet");
        c.put("m1", b"one").unwrap();
        c.put("m2", b"two").unwrap();
        assert!(c.remove("m1").unwrap());
        assert!(!c.remove("m1").unwrap());
        assert_eq!(c.get("m1").unwrap(), None);
        assert_eq!(c.get("m2").unwrap().as_deref(), Some(&b"two"[..]));
    }

    #[test]
    fn sec_29_only_files_the_cache_wrote_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        let c = RawSourceCache::new(dir.path().to_path_buf(), &[7; 32]);
        assert_eq!(RawSourceCache::new(dir.path().join("none"), &[7; 32]).files().unwrap(), vec![]);
        c.put("m1", b"one").unwrap();
        // "6d32" is m2.
        fs::write(dir.path().join(".6d32.raw.tmp"), b"half").unwrap();
        for other in ["notes.txt", "6d32", "6d3.raw", "6D32.raw", "zz.raw", ".raw", "+d.raw", ".DS_Store", "6d32.raw.bak"] {
            fs::write(dir.path().join(other), b"x").unwrap();
        }
        fs::create_dir(dir.path().join("6d33.raw")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("notes.txt"), dir.path().join("6d34.raw")).unwrap();
        let mut found: Vec<_> = c.files().unwrap().into_iter().map(|f| (f.message_id, f.unfinished)).collect();
        found.sort();
        assert_eq!(found, vec![("m1".to_string(), false), ("m2".to_string(), true)]);
    }
}
