//! Building the RFC 5322 message (05 D2, D3, D7; REQ-CMP-05/17/18/41/43).
//!
//! Structure: `multipart/mixed` ⊃ `multipart/related` ⊃ `multipart/alternative`
//! (`text/plain` Markdown source, `text/html` rendered), with inline `cid:`
//! parts in the related part and files in the mixed part. Each level is left
//! out when it would have one child. *Plain text only* sends a single
//! `text/plain` part. The signature's own images (D175, `fini-sig:`) are
//! inline `cid:` parts of the related part; its remote images stay URLs.

use super::composer::Composer;
use super::{addr, markdown, sig_images, signature};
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

/// The whole message.
pub fn build(c: &Composer, date_secs: i64) -> Vec<u8> {
    let mut b = MessageBuilder::new()
        .from(MbAddress::new_address(c.from_name.clone(), c.from.clone()))
        .subject(c.subject.clone())
        .message_id(c.message_id.trim_matches(['<', '>']).to_string())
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
        b = b.in_reply_to(irt.trim_matches(['<', '>']).to_string());
    }
    if !c.references.is_empty() {
        b = b.references(c.references.iter().map(|r| r.trim_matches(['<', '>']).to_string()).collect::<Vec<_>>());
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
                inline.push(MimePart::new(p.mime_type.clone(), p.bytes.clone()).inline().cid(p.content_id.clone()));
            }
        }
        for p in signature_parts(c) {
            inline.push(MimePart::new(p.mime.clone(), p.bytes.clone()).inline().cid(p.content_id()));
        }
        for a in c.attachments.iter().filter(|a| a.inline_cid.is_some()) {
            inline.push(MimePart::new(a.mime.clone(), a.bytes.clone()).inline().cid(a.inline_cid.clone().unwrap()));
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
        .map(|a| MimePart::new(a.mime.clone(), a.bytes.clone()).attachment(a.name.clone()))
        .collect();
    if !files.is_empty() {
        let mut parts = vec![body];
        parts.extend(files);
        body = MimePart::new("multipart/mixed", parts);
    }
    b.body(body).write_to_vec().unwrap_or_default()
}
