//! Raw source view (REQ-RDR-25): Gmail `format=raw` decoding, exact and decoded modes, search.

use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use mail_parser::{Encoding, MessageParser};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawError {
    /// The `raw` field is not valid base64url.
    Base64(String),
}

/// Decode the base64url `raw` field of a Gmail `users.messages.get?format=raw` response.
/// Gmail pads; tolerate unpadded input too.
pub fn decode_gmail_raw(field: &str) -> Result<Vec<u8>, RawError> {
    let f = field.trim();
    URL_SAFE
        .decode(f)
        .or_else(|_| URL_SAFE_NO_PAD.decode(f.trim_end_matches('=')))
        .map_err(|e| RawError::Base64(e.to_string()))
}

/// Which bytes the view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawMode {
    /// The decoded `raw` bytes, unchanged.
    Exact,
    /// Quoted-printable and base64 text parts shown decoded.
    Decoded,
}

/// The raw source of one message, as fetched on demand.
#[derive(Debug, Clone)]
pub struct RawSource {
    bytes: Vec<u8>,
}

impl RawSource {
    pub fn from_gmail_raw(field: &str) -> Result<Self, RawError> {
        Ok(Self {
            bytes: decode_gmail_raw(field)?,
        })
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// The exact bytes; also what "Save as .eml" writes.
    pub fn exact(&self) -> &[u8] {
        &self.bytes
    }

    /// The text shown for `mode`.
    pub fn view(&self, mode: RawMode) -> String {
        match mode {
            RawMode::Exact => String::from_utf8_lossy(&self.bytes).into_owned(),
            RawMode::Decoded => self.decoded(),
        }
    }

    fn decoded(&self) -> String {
        let Some(msg) = MessageParser::new().parse(&self.bytes) else {
            return String::from_utf8_lossy(&self.bytes).into_owned();
        };
        // Replace each encoded text leaf's body bytes with its decoded text.
        let mut edits: Vec<(usize, usize, String)> = Vec::new();
        for part in msg.parts() {
            if !part.is_text() || part.encoding() == Encoding::None {
                continue;
            }
            if let Some(t) = part.text() {
                edits.push((part.offset_body() as usize, part.offset_end() as usize, t.into_owned()));
            }
        }
        edits.sort_by_key(|e| e.0);
        let mut out = String::new();
        let mut pos = 0;
        for (s, e, t) in edits {
            if s < pos || e > self.bytes.len() {
                continue;
            }
            out.push_str(&String::from_utf8_lossy(&self.bytes[pos..s]));
            out.push_str(&t);
            if !t.ends_with('\n') {
                out.push_str("\r\n");
            }
            pos = e;
        }
        out.push_str(&String::from_utf8_lossy(&self.bytes[pos..]));
        out
    }

    /// Case-insensitive search; byte offsets of each match in the mode's text.
    pub fn search(&self, mode: RawMode, needle: &str) -> Vec<usize> {
        if needle.is_empty() {
            return vec![];
        }
        let hay = self.view(mode).to_lowercase();
        let n = needle.to_lowercase();
        hay.match_indices(&n).map(|(i, _)| i).collect()
    }
}

/// One line of a message's MIME tree, for the raw source view's MIME tree
/// tab (REQ-RDR-25, D142).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MimeNode {
    /// 0 for the message itself.
    pub depth: usize,
    /// `type/subtype`, lower case.
    pub content_type: String,
    /// Filename, transfer encoding and body size, as present.
    pub detail: String,
}

/// The message's parts, depth first.
pub fn mime_tree(raw: &[u8]) -> Vec<MimeNode> {
    crate::fault::at("raw", raw);
    let mut out = Vec::new();
    if let Some(msg) = mail_parser::MessageParser::new().parse(raw) {
        walk(msg.root().root_part(), 0, &mut out);
    }
    out
}

fn walk(p: mail_parser::MessagePart<'_>, depth: usize, out: &mut Vec<MimeNode>) {
    let content_type = p
        .content_type()
        .map(|c| match c.subtype() {
            Some(s) => format!("{}/{}", c.ctype(), s),
            None => c.ctype().to_string(),
        })
        .unwrap_or_else(|| "text/plain".into())
        .to_ascii_lowercase();
    let mut detail = Vec::new();
    if let Some(n) = p.attachment_name() {
        detail.push(n.to_string());
    }
    if let Some(e) = p.content_transfer_encoding() {
        detail.push(e.to_ascii_lowercase());
    }
    if !p.is_multipart() {
        detail.push(size_label(p.raw_body().len()));
    }
    out.push(MimeNode { depth, content_type, detail: detail.join(" · ") });
    if p.is_multipart() {
        for c in p.children() {
            walk(c, depth + 1, out);
        }
    }
}

/// "812 B", "4.2 KB", "412 KB", "3.1 MB".
pub fn size_label(n: usize) -> String {
    match n {
        n if n < 1024 => format!("{n} B"),
        n if n < 10 * 1024 => format!("{:.1} KB", n as f64 / 1024.0),
        n if n < 1024 * 1024 => format!("{} KB", (n as f64 / 1024.0).round() as u64),
        n => format!("{:.1} MB", n as f64 / (1024.0 * 1024.0)),
    }
}

#[cfg(test)]
mod tree_tests {
    use super::*;

    #[test]
    fn mime_tree_lists_parts_depth_first() {
        let raw = b"MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHi\r\n--b\r\nContent-Type: application/pdf; name=\"a.pdf\"\r\nContent-Disposition: attachment; filename=\"a.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nQUJD\r\n--b--\r\n";
        let t = mime_tree(raw);
        let shape: Vec<_> = t.iter().map(|n| (n.depth, n.content_type.as_str())).collect();
        assert_eq!(shape, [(0, "multipart/mixed"), (1, "text/plain"), (1, "application/pdf")]);
        assert!(t[2].detail.starts_with("a.pdf · base64 · "), "{}", t[2].detail);
    }

    #[test]
    fn size_labels() {
        assert_eq!(size_label(812), "812 B");
        assert_eq!(size_label(4300), "4.2 KB");
        assert_eq!(size_label(412 * 1024), "412 KB");
    }
}
