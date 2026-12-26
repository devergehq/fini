//! Building the RFC 5322 message (05 D2, D3, D7; REQ-CMP-05/17/18/41/43).
//!
//! Structure: `multipart/mixed` ⊃ `multipart/related` ⊃ `multipart/alternative`
//! (`text/plain` Markdown source, `text/html` rendered), with inline `cid:`
//! parts in the related part and files in the mixed part. Each level is left
//! out when it would have one child. *Plain text only* sends a single
//! `text/plain` part. The signature's own images (D175, `fini-sig:`) are
//! inline `cid:` parts of the related part, a logo first linked from the
//! web included (D183).

use super::composer::Composer;
use super::{addr, markdown, sig_images, signature};
use base64::Engine as _;
use mail_builder::headers::address::Address as MbAddress;
use mail_builder::mime::MimePart;
use mail_builder::MessageBuilder;

fn mb_addrs(field: &str) -> Option<MbAddress<'static>> {
    let v: Vec<MbAddress<'static>> = addr::addresses(field).into_iter().map(|a| MbAddress::new_address(a.name, a.email)).collect();
    (!v.is_empty()).then(|| MbAddress::new_list(v))
}

/// The `text/plain` part: body, signature, quote. The `-- ` delimiter
/// precedes the signature only when nothing follows it (REQ-CMP-41).
pub fn plain_part(c: &Composer) -> String {
    let mut out = c.body.trim_end().to_string();
    let quote = c.live_quote();
    if let Some(sig) = c.live_signature() {
        let text = signature::html_to_text(sig);
        if !text.is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            if quote.is_none() {
                out.push_str("-- \n");
            }
            out.push_str(&text);
        }
    }
    if let Some(q) = quote {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&q.plain(&c.forward_headers));
    }
    out.push('\n');
    out
}

/// The `text/html` part, also what the preview shows (REQ-CMP-18).
pub fn html_part(c: &Composer) -> String {
    let mut out = format!("<div dir=\"ltr\">{}</div>", markdown::to_html(&c.body));
    if let Some(sig) = c.live_signature() {
        out.push_str(&format!("<br><div dir=\"ltr\" class=\"gmail_signature\">{}</div>", sig_images::to_cid(&signature::sanitize(sig))));
    }
    if let Some(q) = c.live_quote() {
        out.push_str("<br>");
        out.push_str(&q.html(&c.forward_headers));
    }
    out
}

/// The signature's stored images the sent HTML refers to (D175), once each.
pub fn signature_parts(c: &Composer) -> Vec<&sig_images::SigPart> {
    if c.plain_only {
        return vec![];
    }
    let Some(sig) = c.live_signature() else { return vec![] };
    let names = sig_images::refs(sig);
    names.iter().filter_map(|n| c.signature_parts.iter().find(|p| &p.name == n)).collect()
}

/// A header value on one line: control characters and the line breaks Unicode
/// adds become one space. Every header that holds text or an id that can come
/// from received mail goes through it.
fn one_line(s: &str) -> String {
    let brk = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    if !s.contains(brk) {
        return s.to_string();
    }
    s.split(brk).map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The From header's value (REQ-CMP-12, D183): `"Patrick D'Orival" <p@…>`.
/// A printable ASCII name is a quoted string (RFC 5322); any other name is
/// one or more RFC 2047 encoded words, which may not stand inside quotes
/// (mail-builder writes them there). Control characters never reach it.
pub fn from_header(name: Option<&str>, email: &str) -> String {
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
    let email = clean(email);
    let name = clean(name.unwrap_or("")).trim().to_string();
    if name.is_empty() {
        return format!("<{email}>");
    }
    if name.is_ascii() {
        return format!("\"{}\" <{email}>", name.replace('\\', "\\\\").replace('"', "\\\""));
    }
    // 42 bytes of UTF-8 are 56 of base64: with `=?utf-8?B?…?=` and `From: `,
    // under the 76 characters a line holding an encoded word may have.
    let mut words = vec![String::new()];
    for ch in name.chars() {
        if words.last().is_some_and(|w| w.len() + ch.len_utf8() > 42) {
            words.push(String::new());
        }
        words.last_mut().expect("never empty").push(ch);
    }
    let words: Vec<String> = words.iter().map(|w| format!("=?utf-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(w))).collect();
    // Fold between the parts: white space there is not part of the name.
    format!("{}\r\n <{email}>", words.join("\r\n "))
}

/// The whole message.
pub fn build(c: &Composer, date_secs: i64) -> Vec<u8> {
    let mut b = MessageBuilder::new()
        .subject(one_line(&c.subject))
        .message_id(one_line(c.message_id.trim_matches(['<', '>'])))
        .date(date_secs);
    if let Some(a) = mb_addrs(&c.to) {
        b = b.to(a);
    }
    if let Some(a) = mb_addrs(&c.cc) {
        b = b.cc(a);
    }
    if let Some(a) = mb_addrs(&c.bcc) {
        b = b.bcc(a);
    }
    if let Some(irt) = &c.in_reply_to {
        b = b.in_reply_to(one_line(irt.trim_matches(['<', '>'])));
    }
    if !c.references.is_empty() {
        b = b.references(c.references.iter().map(|r| one_line(r.trim_matches(['<', '>']))).collect::<Vec<_>>());
    }
    let text = MimePart::new("text/plain; charset=utf-8", plain_part(c));
    let mut body = if let Some(ics) = &c.calendar_reply {
        // What the organiser's calendar reads (RFC 6047 §2.4), beside the words.
        MimePart::new("multipart/alternative", vec![text, MimePart::new("text/calendar; charset=utf-8; method=REPLY", ics.clone())])
    } else if c.plain_only {
        text
    } else {
        let html = MimePart::new("text/html; charset=utf-8", html_part(c));
        let alt = MimePart::new("multipart/alternative", vec![text, html]);
        let mut inline: Vec<MimePart> = vec![];
        if let Some(q) = c.live_quote() {
            for p in &q.cids {
                inline.push(MimePart::new(one_line(&p.mime_type), p.bytes.clone()).inline().cid(one_line(&p.content_id)));
            }
        }
        for p in signature_parts(c) {
            inline.push(MimePart::new(p.mime.clone(), p.bytes.clone()).inline().cid(p.content_id()));
        }
        for a in c.attachments.iter().filter(|a| a.inline_cid.is_some()) {
            inline.push(MimePart::new(one_line(&a.mime), a.bytes.clone()).inline().cid(one_line(a.inline_cid.as_deref().unwrap_or_default())));
        }
        if inline.is_empty() {
            alt
        } else {
            let mut parts = vec![alt];
            parts.extend(inline);
            MimePart::new("multipart/related", parts)
        }
    };
    let files: Vec<MimePart> = c
        .attachments
        .iter()
        .filter(|a| a.inline_cid.is_none())
        .map(|a| MimePart::new(one_line(&a.mime), a.bytes.clone()).attachment(one_line(&a.name)))
        .collect();
    if !files.is_empty() {
        let mut parts = vec![body];
        parts.extend(files);
        body = MimePart::new("multipart/mixed", parts);
    }
    let Ok(rest) = b.body(body).write_to_vec() else { return vec![] };
    let mut out = format!("From: {}\r\n", from_header(c.from_name.as_deref(), &c.from)).into_bytes();
    out.extend(rest);
    out
}
