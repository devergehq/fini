//! Signature images Fini keeps itself (05 D3, D175): a logo uploaded,
//! pasted or dropped into the signature editor is a file under
//! `<support dir>/signature-images/`, named by its content, and the
//! signature refers to it as `fini-sig:<file>`. Sent, each such image is an
//! inline `cid:` part of the message's `multipart/related` part, so it never
//! shows as an attachment. A remote image (`https:`) becomes such a file too
//! (D183, `sig_fetch`); one that can't be downloaded stays a URL.

use fini_render::sanitize::{sanitize_signature, SIGNATURE_IMAGE_SCHEME};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// One stored image as the message carries it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SigPart {
    /// The file name (`<hash>.<ext>`), as in `fini-sig:<name>`.
    pub name: String,
    pub mime: String,
    #[serde(with = "super::kept::b64")]
    pub bytes: Vec<u8>,
}

impl SigPart {
    /// The part's Content-ID (no angle brackets).
    pub fn content_id(&self) -> String {
        content_id(&self.name)
    }
}

/// The Content-ID a stored image is sent under.
pub fn content_id(name: &str) -> String {
    format!("{name}@sig.fini")
}

/// The raster formats a signature image may be, by its first bytes.
pub fn sniff(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some(("image/png", "png"))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"GIF8") {
        Some(("image/gif", "gif"))
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

/// The directory of a settings file's signature images.
pub fn dir_for(settings_dir: &Path) -> PathBuf {
    settings_dir.join("signature-images")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigImages {
    dir: PathBuf,
}

impl SigImages {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Keep an image; returns its `fini-sig:` URL. Only PNG, JPEG, GIF and
    /// WebP are kept (no SVG: it can carry script).
    pub fn put(&self, bytes: &[u8]) -> Result<String, String> {
        let (_, ext) = sniff(bytes).ok_or("Not a PNG, JPEG, GIF or WebP image")?;
        let hash = Sha256::digest(bytes);
        let name = format!("{}.{ext}", hash.iter().take(10).map(|b| format!("{b:02x}")).collect::<String>());
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let path = self.dir.join(&name);
        if !path.exists() {
            let tmp = self.dir.join(format!(".{name}.tmp"));
            std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
            std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        }
        Ok(format!("{SIGNATURE_IMAGE_SCHEME}:{name}"))
    }

    /// A stored image by name (`<hash>.<ext>`), if it is there and raster.
    pub fn get(&self, name: &str) -> Option<SigPart> {
        if name.is_empty() || name.contains('/') || name.contains('\\') || name.starts_with('.') {
            return None;
        }
        let bytes = std::fs::read(self.dir.join(name)).ok()?;
        let (mime, _) = sniff(&bytes)?;
        Some(SigPart { name: name.into(), mime: mime.into(), bytes })
    }

    /// Delete a stored image. Any name but one [`SigImages::put`] gives is
    /// refused; an image that is not there is deleted already.
    pub fn delete(&self, name: &str) -> std::io::Result<()> {
        if !is_name(name) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        match std::fs::remove_file(self.dir.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// The signature as Fini stores it: sanitised (D175), with every raster
    /// `data:` image moved to a file and referred to as `fini-sig:`.
    pub fn store_html(&self, html: &str) -> String {
        let clean = sanitize_signature(html);
        let mut out = String::with_capacity(clean.len());
        let mut rest = clean.as_str();
        while let Some(at) = rest.find("src=\"data:") {
            out.push_str(&rest[..at]);
            let tail = &rest[at + 5..];
            let end = tail.find('"').unwrap_or(tail.len());
            let url = &tail[..end];
            match decode_data_url(url).and_then(|b| self.put(&b).ok()) {
                Some(u) => out.push_str(&format!("src=\"{u}\"")),
                // An image that can't be kept is dropped, never sent as data.
                None => out.push_str("src=\"\""),
            }
            rest = &tail[(end + 1).min(tail.len())..];
        }
        out.push_str(rest);
        sanitize_signature(&out)
    }

    /// The stored images a signature refers to, once each, in order.
    pub fn parts(&self, html: &str) -> Vec<SigPart> {
        refs(html).into_iter().filter_map(|n| self.get(&n)).collect()
    }
}

/// Whether [`SigImages::put`] names files like this: 20 hex digits and the type.
pub fn is_name(name: &str) -> bool {
    let hex = |c: u8| matches!(c, b'0'..=b'9' | b'a'..=b'f');
    name.split_once('.').is_some_and(|(hash, ext)| hash.len() == 20 && hash.bytes().all(hex) && matches!(ext, "png" | "jpg" | "gif" | "webp"))
}

/// The `fini-sig:` names a signature refers to, once each, in order.
pub fn refs(html: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let needle = format!("{SIGNATURE_IMAGE_SCHEME}:");
    let mut rest = html;
    while let Some(at) = rest.find(&needle) {
        let tail = &rest[at + needle.len()..];
        let end = tail.find(|c: char| c == '"' || c == '\'' || c.is_whitespace() || c == '>' || c == ')').unwrap_or(tail.len());
        let name = tail[..end].to_string();
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
        rest = &tail[end..];
    }
    out
}

/// The signature as sent: `fini-sig:<name>` becomes `cid:<name>@sig.fini`.
pub fn to_cid(html: &str) -> String {
    let mut out = html.to_string();
    for n in refs(html) {
        out = out.replace(&format!("{SIGNATURE_IMAGE_SCHEME}:{n}"), &format!("cid:{}", content_id(&n)));
    }
    out
}

/// A sent signature as Fini keeps it: the reverse of [`to_cid`].
pub fn from_cid(html: &str) -> String {
    let mut out = html.to_string();
    for id in super::quote::cid_refs(html) {
        if let Some(n) = id.strip_suffix("@sig.fini").filter(|n| is_name(n)) {
            out = out.replace(&format!("cid:{id}"), &format!("{SIGNATURE_IMAGE_SCHEME}:{n}"));
        }
    }
    out
}

/// Bytes of a base64 or percent-encoded raster `data:` URL.
pub fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    let body = url.strip_prefix("data:")?;
    let (meta, data) = body.split_once(',')?;
    if !meta.to_ascii_lowercase().starts_with("image/") || meta.to_ascii_lowercase().contains("svg") {
        return None;
    }
    use base64::Engine;
    if meta.ends_with(";base64") {
        let clean: String = data.chars().filter(|c| !c.is_whitespace()).collect();
        base64::engine::general_purpose::STANDARD.decode(clean).ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];

    #[test]
    fn data_images_become_files_and_cids() {
        let dir = tempfile::tempdir().unwrap();
        let s = SigImages::new(dir.path().join("signature-images"));
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(PNG);
        let html = s.store_html(&format!("<b>P</b><img src=\"data:image/png;base64,{b64}\" width=\"64\">"));
        assert!(!html.contains("data:"), "{html}");
        let names = refs(&html);
        assert_eq!(names.len(), 1);
        assert_eq!(s.get(&names[0]).unwrap().bytes, PNG);
        let sent = to_cid(&html);
        assert!(sent.contains(&format!("cid:{}@sig.fini", names[0])), "{sent}");
        assert!(s.get("../x.png").is_none());
        assert!(s.put(b"<svg></svg>").is_err());
    }
}
