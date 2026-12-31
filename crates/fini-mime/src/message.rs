//! A parsed message: raw bytes, the top-down header list, and the RFC 8621 body split.

use crate::headers::{address_domain, first, parse_header_section, RawHeader};
use mail_parser::{Message, MessageParser, MessagePart};

/// A text/plain body with its `format=flowed` parameters (RFC 3676).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextBody {
    pub text: String,
    pub flowed: bool,
    pub delsp: bool,
}

/// An inline MIME part addressable by `cid:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlinePart {
    /// Content-ID without angle brackets.
    pub content_id: String,
    /// `type/subtype`, lower case.
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Owned parse of one RFC 5322 message.
#[derive(Debug, Clone)]
pub struct ParsedMessage {
    pub raw: Vec<u8>,
    pub headers: Vec<RawHeader>,
    pub text_bodies: Vec<TextBody>,
    pub html_bodies: Vec<String>,
    pub inline_parts: Vec<InlinePart>,
    pub subject: Option<String>,
}

impl ParsedMessage {
    pub fn parse(raw: &[u8]) -> Self {
        crate::fault::at("parse", raw);
        let headers = parse_header_section(raw);
        let mut text_bodies = Vec::new();
        let mut html_bodies = Vec::new();
        let mut inline_parts = Vec::new();
        let mut subject = None;
        if let Some(msg) = MessageParser::new().parse(raw) {
            let root = msg.root();
            subject = root.subject().map(str::to_string);
            for part in root.text_body() {
                if part.is_content_type("text", "html") {
                    continue;
                }
                let ct = part.content_type();
                let flowed = ct
                    .as_ref()
                    .and_then(|c| c.attribute("format"))
                    .is_some_and(|f| f.eq_ignore_ascii_case("flowed"));
                let delsp = ct
                    .as_ref()
                    .and_then(|c| c.attribute("delsp"))
                    .is_some_and(|f| f.eq_ignore_ascii_case("yes"));
                if let Some(t) = part.text() {
                    text_bodies.push(TextBody {
                        text: t.into_owned(),
                        flowed,
                        delsp,
                    });
                }
            }
            for part in root.html_body() {
                if part.is_content_type("text", "html") {
                    if let Some(t) = part.text() {
                        html_bodies.push(t.into_owned());
                    }
                }
            }
            for part in msg.parts() {
                if let Some(cid) = part.content_id() {
                    let mime_type = part
                        .content_type()
                        .map(|c| {
                            format!(
                                "{}/{}",
                                c.ctype().to_ascii_lowercase(),
                                c.subtype().unwrap_or("octet-stream").to_ascii_lowercase()
                            )
                        })
                        .unwrap_or_else(|| "application/octet-stream".into());
                    inline_parts.push(InlinePart {
                        content_id: cid.trim().trim_start_matches('<').trim_end_matches('>').to_string(),
                        mime_type,
                        bytes: part.decoded().into_owned(),
                    });
                }
            }
        }
        Self {
            raw: raw.to_vec(),
            headers,
            text_bodies,
            html_bodies,
            inline_parts,
            subject,
        }
    }

    pub fn header(&self, name: &str) -> Option<&RawHeader> {
        first(&self.headers, name)
    }

    pub fn from_domain(&self) -> Option<String> {
        self.header("From").and_then(|h| address_domain(&h.value))
    }

    /// The sender address (lower case), for the remote-content allow list.
    pub fn from_address(&self) -> Option<String> {
        let v = &self.header("From")?.value;
        let addr = match (v.rfind('<'), v.rfind('>')) {
            (Some(a), Some(b)) if b > a => &v[a + 1..b],
            _ => v.as_str(),
        };
        addr.contains('@').then(|| addr.trim().to_ascii_lowercase())
    }

    /// Inline part for a `cid:` reference (with or without the scheme and brackets).
    pub fn inline_part(&self, cid: &str) -> Option<&InlinePart> {
        let c = cid.trim().trim_start_matches("cid:").trim_start_matches('<').trim_end_matches('>');
        self.inline_parts.iter().find(|p| p.content_id.eq_ignore_ascii_case(c))
    }

    /// Plain-text rendition of the HTML body (fallback renderer, search, previews).
    pub fn html_as_text(&self) -> Option<String> {
        self.html_bodies.first().map(|h| crate::text::html_to_text(h))
    }
}

/// What an attachment part is, for the strip and the list's paperclip
/// (REQ-ATT-39, REQ-ATT-40).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    /// A file you would open or save.
    File,
    /// A calendar invite (`text/calendar`, `.ics`).
    Invite,
}

/// One attachment part of a message, with its decoded bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentPart {
    /// What the chip shows: the file name, or "Calendar invite" for an
    /// unnamed `text/calendar` part.
    pub label: String,
    /// The name the file is handed off under (`invite.ics` for an unnamed invite).
    pub file_name: String,
    /// `type/subtype`, lower case.
    pub mime_type: String,
    pub bytes: Vec<u8>,
    /// Content-ID without angle brackets, for the `cid:` rule (REQ-ATT-05).
    pub content_id: Option<String>,
    /// Sent `Content-Disposition: inline`, or with no disposition and a Content-ID.
    pub inline: bool,
    pub kind: PartKind,
}

/// Label shown for an unnamed `text/calendar` part.
pub const INVITE_LABEL: &str = "Calendar invite";

/// The message's attachment parts, in order, with their bytes.
pub fn attachment_parts(raw: &[u8]) -> Vec<AttachmentPart> {
    parts_and_html(raw).0
}

/// [`attachment_parts`] and the HTML bodies (for the `cid:` rule), from one parse.
pub fn parts_and_html(raw: &[u8]) -> (Vec<AttachmentPart>, Vec<String>) {
    crate::fault::at("parts", raw);
    let Some(m) = MessageParser::new().parse(raw) else { return (vec![], vec![]) };
    (m.attachments().map(|p| attachment_part(&p)).collect(), html_of(&m))
}

/// Every part that is a file or an inline image, those the body draws too, in order: what
/// is recorded of a message (REQ-ATT-01). With the HTML bodies, from one parse.
pub fn all_files_and_html(raw: &[u8]) -> (Vec<AttachmentPart>, Vec<String>) {
    crate::fault::at("parts", raw);
    let Some(m) = MessageParser::new().parse(raw) else { return (vec![], vec![]) };
    let named = |p: &MessagePart| p.attachment_name().is_some_and(|n| !n.trim().is_empty());
    let file = |p: &MessagePart| !p.is_multipart() && (p.is_attachment() || named(p) || (p.content_id().is_some() && !p.is_text()));
    (m.root().parts().filter(file).map(|p| attachment_part(&p)).collect(), html_of(&m))
}

/// What a message says and carries, for quoting it whole (REQ-CMP-08, REQ-CMP-20).
#[derive(Debug, Clone, Default)]
pub struct Contents {
    /// The HTML body as it was sent. Several bodies follow each other in
    /// order, a plain one among them as escaped text. `None`: all are plain.
    pub html: Option<String>,
    /// The plain text; `None` when there is only HTML.
    pub text: Option<String>,
    /// Every part that is not one of these texts, in order: attachments, and
    /// what is only marked as inline.
    pub files: Vec<AttachmentPart>,
}

pub fn contents(raw: &[u8]) -> Contents {
    crate::fault::at("parts", raw);
    let Some(m) = MessageParser::new().parse(raw) else { return Contents::default() };
    let root = m.root();
    let is_html = |p: &MessagePart| p.is_content_type("text", "html");
    let texts = |list: Vec<MessagePart>| -> Vec<(bool, String)> { list.iter().filter(|p| p.is_text()).filter_map(|p| Some((is_html(p), p.text()?.into_owned()))).collect() };

    let as_html = texts(root.html_body().collect());
    let html = as_html.iter().any(|(html, _)| *html).then(|| match &as_html[..] {
        [(_, one)] => one.clone(),
        several => several.iter().map(|(html, t)| if *html { t.clone() } else { format!("<div style=\"white-space:pre-wrap\">{}</div>", escape(t)) }).collect(),
    });
    let as_text = texts(root.text_body().collect());
    let text = as_text.iter().any(|(html, _)| !*html).then(|| match &as_text[..] {
        [(_, one)] => one.clone(),
        several => several.iter().map(|(html, t)| if *html { crate::text::html_to_text(t) } else { t.clone() }).collect::<Vec<_>>().join("\n"),
    });

    // Media marked as inline is in the lists of the bodies, not among the
    // attachments, whether or not a body refers to it.
    let media: Vec<_> = root.html_body().chain(root.text_body()).filter(|p| !p.is_text()).map(|p| p.id()).collect();
    let files = root.parts().filter(|p| !p.is_multipart() && (p.is_attachment() || media.contains(&p.id()))).map(|p| attachment_part(&p)).collect();
    Contents { html, text, files }
}

/// The parts of a message that Fini built.
#[derive(Debug, Clone, Default)]
pub struct Built {
    pub text: String,
    pub html: Option<String>,
    pub calendar: Option<String>,
    /// Every other part, in order.
    pub files: Vec<AttachmentPart>,
}

/// Take a message that Fini built apart, from one parse. `None` when it ends
/// early or has a part that Fini does not write there.
pub fn built(raw: &[u8]) -> Option<Built> {
    crate::fault::at("parts", raw);
    let m = MessageParser::new().parse(raw)?;
    let root = m.root();
    if root.parts().any(|p| p.is_multipart()) && !raw.trim_ascii_end().ends_with(b"--") {
        return None;
    }
    let mut out = Built::default();
    let mut text = None;
    for p in root.parts().filter(|p| !p.is_multipart()) {
        if p.content_disposition().is_some() {
            out.files.push(attachment_part(&p));
            continue;
        }
        let place = if p.is_content_type("text", "html") {
            &mut out.html
        } else if p.is_content_type("text", "calendar") {
            &mut out.calendar
        } else if p.is_content_type("text", "plain") {
            &mut text
        } else {
            return None;
        };
        if place.replace(p.text()?.into_owned()).is_some() {
            return None;
        }
    }
    out.text = text?;
    Some(out)
}

fn escape(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn html_of(m: &Message) -> Vec<String> {
    m.root().html_body().filter(|p| p.is_content_type("text", "html")).filter_map(|p| p.text().map(|t| t.into_owned())).collect()
}

fn attachment_part(p: &MessagePart) -> AttachmentPart {
    let mime_type = p
        .content_type()
        .map(|c| format!("{}/{}", c.ctype().to_ascii_lowercase(), c.subtype().unwrap_or("octet-stream").to_ascii_lowercase()))
        .unwrap_or_else(|| "application/octet-stream".into());
    let name = p.attachment_name().map(str::trim).filter(|n| !n.is_empty());
    let invite = mime_type == "text/calendar" || mime_type == "application/ics" || name.is_some_and(|n| n.to_ascii_lowercase().ends_with(".ics"));
    let (label, file_name) = match (name, invite) {
        (Some(n), _) => (n.to_string(), n.to_string()),
        (None, true) => (INVITE_LABEL.to_string(), "invite.ics".to_string()),
        (None, false) => ("attachment".to_string(), "attachment".to_string()),
    };
    let content_id = p.content_id().map(|c| c.trim().trim_start_matches('<').trim_end_matches('>').to_string());
    let disposition = p.content_disposition().map(|d| d.ctype().to_ascii_lowercase());
    let inline = match disposition.as_deref() {
        Some("inline") => true,
        Some(_) => false,
        None => content_id.is_some(),
    };
    AttachmentPart { label, file_name, mime_type, bytes: p.decoded().into_owned(), content_id, inline, kind: if invite { PartKind::Invite } else { PartKind::File } }
}

/// The message's attachments: label and decoded size in bytes.
pub fn attachments(raw: &[u8]) -> Vec<(String, usize)> {
    attachment_parts(raw).into_iter().map(|p| (p.label, p.bytes.len())).collect()
}

#[cfg(test)]
mod attachment_tests {
    use super::*;

    /// A made-up Teams-style invite: HTML, an unnamed `text/calendar` part, and a PDF.
    const INVITE: &str = "From: Org <org@example.com>\r\nTo: me@example.com\r\nSubject: Sync\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: multipart/alternative; boundary=\"a\"\r\n\r\n--a\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Join</p>\r\n--a\r\nContent-Type: text/calendar; charset=utf-8; method=REQUEST\r\n\r\nBEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nEND:VCALENDAR\r\n--a--\r\n--m\r\nContent-Type: application/pdf; name=\"agenda.pdf\"\r\nContent-Disposition: attachment; filename=\"agenda.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0=\r\n--m--\r\n";

    #[test]
    fn a_message_is_taken_apart_only_if_each_part_is_known() {
        let parts = |list: &[&str]| {
            let body: String = list.iter().map(|p| format!("--m\r\n{p}\r\n")).collect();
            format!("Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n\r\n{body}--m--\r\n")
        };
        let text = "Content-Type: text/plain\r\n\r\nHi";
        let html = "Content-Type: text/html\r\n\r\n<p>Hi</p>";
        let pdf = "Content-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"a.pdf\"\r\n\r\n%PDF";
        let b = built(parts(&[text, html, pdf]).as_bytes()).expect("all are known");
        assert_eq!((b.text.trim(), b.html.as_deref().map(str::trim), b.files.len()), ("Hi", Some("<p>Hi</p>"), 1));
        let whole = parts(&[text, pdf]);
        assert!(built(&whole.as_bytes()[..whole.len() - 6]).is_none(), "it ends early");
        for list in [&[text, text][..], &[text, html, html], &[html, pdf], &[text, "Content-Type: application/pdf\r\n\r\n%PDF"]] {
            assert!(built(parts(list).as_bytes()).is_none(), "{list:?}");
        }
    }

    #[test]
    fn unnamed_calendar_part_is_a_calendar_invite_with_an_ics_name() {
        let parts = attachment_parts(INVITE.as_bytes());
        let inv = parts.iter().find(|p| p.kind == PartKind::Invite).expect("invite part");
        assert_eq!(inv.label, INVITE_LABEL);
        assert_eq!(inv.file_name, "invite.ics");
        assert!(String::from_utf8_lossy(&inv.bytes).contains("BEGIN:VCALENDAR"));
        let pdf = parts.iter().find(|p| p.kind == PartKind::File).expect("pdf");
        assert_eq!((pdf.label.as_str(), pdf.bytes.as_slice()), ("agenda.pdf", b"%PDF-".as_slice()));
        assert!(!pdf.inline);
    }
}
