//! Attachment metadata at sync time, from the message structure only
//! (REQ-ATT-01): the provider's [`MessageParts`] names every part, its size and
//! attachment handle without the bytes. Also the inline rule (REQ-ATT-05):
//! inline parts the HTML references by `cid:` are drawn in the body; inline
//! parts it does not reference go in the strip; referenced logos under 10 KB
//! are never in the strip or the library.

use super::names::sanitise;
use super::risk;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_store::attachments::{AttachmentRecord, AttachmentState, Disposition};
use fini_provider::model::{MessageParts, PartMeta};

pub const LOGO_MAX: u64 = 10 * 1024;

/// Every attachment and inline part of a message, from its structure (no bytes).
pub fn from_parts(account: &AccountId, m: &MessageParts) -> Vec<AttachmentRecord> {
    m.parts
        .iter()
        .map(|p| {
            let declared = p.mime_type.to_ascii_lowercase();
            let name = sanitise(if p.filename.is_empty() { "inline" } else { &p.filename });
            AttachmentRecord {
                id: format!("{account}:{}:{}", m.provider_message_id, p.part_id),
                account: account.clone(),
                message: MessageId::new(m.provider_message_id.clone()),
                thread: ThreadId::new(m.provider_thread_id.clone()),
                part_id: p.attachment_id.clone(),
                filename: name.clone(),
                declared_type: declared.clone(),
                sniffed_type: None,
                size: p.size,
                sha256: None,
                disposition: if p.inline { Disposition::Inline } else { Disposition::Attachment },
                content_id: p.content_id.clone(),
                sender: m.from.clone(),
                date_ms: m.internal_date_ms,
                subject: m.subject.clone(),
                state: AttachmentState::MetadataOnly,
                risk: risk::assess(&name, &declared, None).level,
                pinned: false,
                last_used_ms: None,
            }
        })
        .collect()
}

/// The id of a part that Fini found in a message's own source: its place among
/// [`fini_mime::message::all_files_and_html`]. A part Gmail listed has Gmail's handle.
const SOURCE_PART: &str = "src";

/// The records of a message's parts and cloud links, from its source (REQ-ATT-01).
pub fn from_source(account: &AccountId, message: &str, thread: &str, date_ms: i64, raw: &[u8]) -> Vec<AttachmentRecord> {
    let headers = fini_mime::headers::parse_header_section(&raw[..fini_mime::headers::body_offset(raw)]);
    let header = |n: &str| headers.iter().find(|h| h.name.eq_ignore_ascii_case(n)).map(|h| fini_mime::headers::decode_words(h.value.trim())).unwrap_or_default();
    let (parts, html) = fini_mime::message::all_files_and_html(raw);
    let part = |(k, p): (usize, &fini_mime::message::AttachmentPart)| PartMeta {
        attachment_id: format!("{SOURCE_PART}{k}"),
        part_id: format!("{SOURCE_PART}{k}"),
        filename: p.file_name.clone(),
        mime_type: p.mime_type.clone(),
        size: p.bytes.len() as u64,
        inline: p.inline,
        content_id: p.content_id.clone(),
    };
    let m = MessageParts {
        provider_message_id: message.into(),
        provider_thread_id: thread.into(),
        from: header("From"),
        subject: header("Subject"),
        internal_date_ms: date_ms,
        html: html.into_iter().next(),
        parts: parts.iter().enumerate().map(part).collect(),
    };
    let mut records = from_parts(account, &m);
    for (r, p) in records.iter_mut().zip(&parts) {
        r.sniffed_type = risk::sniff(&p.bytes).map(str::to_string);
        r.risk = risk::assess(&r.filename, &r.declared_type, Some(&p.bytes)).level;
    }
    records.extend(cloud_records(account, &m));
    records
}

/// The `cid:` references of an HTML body (lower-cased, without `cid:`).
pub fn cid_refs(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut out = vec![];
    let mut from = 0;
    while let Some(i) = lower[from..].find("cid:") {
        let s = from + i + 4;
        let e = lower[s..].find(|c: char| c == '"' || c == '\'' || c == ')' || c.is_whitespace() || c == '>').map(|e| s + e).unwrap_or(lower.len());
        out.push(lower[s..e].to_string());
        from = e;
    }
    out
}

fn referenced(r: &AttachmentRecord, refs: &[String]) -> bool {
    r.content_id.as_ref().is_some_and(|c| refs.contains(&c.to_ascii_lowercase()))
}

/// The chips of a message's attachment strip.
pub fn strip<'a>(records: &'a [AttachmentRecord], html: &str) -> Vec<&'a AttachmentRecord> {
    let refs = cid_refs(html);
    records.iter().filter(|r| r.disposition != Disposition::Inline || !referenced(r, &refs)).collect()
}

/// The inline images drawn in the body.
pub fn body_images<'a>(records: &'a [AttachmentRecord], html: &str) -> Vec<&'a AttachmentRecord> {
    let refs = cid_refs(html);
    records.iter().filter(|r| r.disposition == Disposition::Inline && referenced(r, &refs)).collect()
}

/// Whether a record appears in the library: not a referenced logo under 10 KB.
pub fn in_library(r: &AttachmentRecord, html: &str) -> bool {
    !(r.disposition == Disposition::Inline && r.size < LOGO_MAX && referenced(r, &cid_refs(html)))
}

/// Cloud-link records for the library (REQ-ATT-20): one per file-share link in the body.
pub fn cloud_records(account: &AccountId, m: &MessageParts) -> Vec<AttachmentRecord> {
    super::cloud::from_html(m.html.as_deref().unwrap_or(""))
        .into_iter()
        .enumerate()
        .map(|(i, l)| AttachmentRecord {
            id: format!("{account}:{}:cloud{i}", m.provider_message_id),
            account: account.clone(),
            message: MessageId::new(m.provider_message_id.clone()),
            thread: ThreadId::new(m.provider_thread_id.clone()),
            part_id: l.url.clone(),
            filename: l.name.clone().unwrap_or_else(|| l.service.clone()),
            declared_type: "text/uri-list".into(),
            sniffed_type: None,
            size: 0,
            sha256: None,
            disposition: Disposition::CloudLink,
            content_id: None,
            sender: m.from.clone(),
            date_ms: m.internal_date_ms,
            subject: m.subject.clone(),
            state: AttachmentState::MetadataOnly,
            risk: fini_store::attachments::Risk::None,
            pinned: false,
            last_used_ms: None,
        })
        .collect()
}

/// What a message's list row shows for its parts (REQ-ATT-40): how many files
/// earn the paperclip, and whether it carries a calendar invite.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub files: u8,
    pub invite: bool,
}

/// An inline part the body draws or that is an inline image (logos,
/// signatures): never a chip of its own in the count.
fn inline_image(p: &fini_mime::message::AttachmentPart, refs: &[String]) -> bool {
    let referenced = p.content_id.as_ref().is_some_and(|c| refs.contains(&c.to_ascii_lowercase()));
    referenced || (p.inline && p.mime_type.starts_with("image/"))
}

/// The paperclip rule (REQ-ATT-40, D181): real files only. A calendar invite
/// (`text/calendar`, `.ics`) sets `invite` instead; inline and `cid:` images
/// do not count; a `winmail.dat` counts the files inside it, by the same rule;
/// cloud links are not parts and never count.
pub fn summary(raw: &[u8]) -> Summary {
    let (parts, html) = fini_mime::message::parts_and_html(raw);
    let refs = html.iter().flat_map(|h| cid_refs(h)).collect::<Vec<_>>();
    let mut out = Summary::default();
    let mut files = 0usize;
    for p in parts {
        if p.kind == fini_mime::message::PartKind::Invite {
            out.invite = true;
            continue;
        }
        if inline_image(&p, &refs) {
            continue;
        }
        if super::tnef::is_tnef(&p.file_name, &p.mime_type) {
            for f in super::tnef::decode(&p.bytes).unwrap_or_default() {
                if risk::extension(&f.name).as_deref() == Some("ics") {
                    out.invite = true;
                } else {
                    files += 1;
                }
            }
            continue;
        }
        files += 1;
    }
    out.files = files.min(u8::MAX as usize) as u8;
    out
}

/// The reader's attachment strip for one message, built from its raw source
/// already in memory, with each chip's bytes (REQ-ATT-39): no download.
/// Parts the HTML draws by `cid:` stay in the body (REQ-ATT-05).
pub fn from_raw(account: &AccountId, message: &MessageId, thread: &ThreadId, sender: &str, date_ms: i64, raw: &[u8]) -> Vec<(AttachmentRecord, Vec<u8>)> {
    let (parts, html) = fini_mime::message::parts_and_html(raw);
    let refs = html.iter().flat_map(|h| cid_refs(h)).collect::<Vec<_>>();
    let subject = crate::attachments::meta::subject_of(raw);
    parts
        .into_iter()
        .filter(|p| !p.content_id.as_ref().is_some_and(|c| refs.contains(&c.to_ascii_lowercase())))
        .enumerate()
        .map(|(k, p)| {
            let name = sanitise(&p.file_name);
            let a = risk::assess(&name, &p.mime_type, Some(&p.bytes));
            let r = AttachmentRecord {
                id: format!("{account}:{message}:raw{k}"),
                account: account.clone(),
                message: message.clone(),
                thread: thread.clone(),
                part_id: format!("raw{k}"),
                filename: name,
                declared_type: p.mime_type.clone(),
                sniffed_type: risk::sniff(&p.bytes).map(str::to_string),
                size: p.bytes.len() as u64,
                sha256: None,
                disposition: if p.inline { Disposition::Inline } else { Disposition::Attachment },
                content_id: p.content_id.clone(),
                sender: sender.to_string(),
                date_ms,
                subject: subject.clone(),
                state: AttachmentState::Cached,
                risk: a.level,
                pinned: false,
                last_used_ms: None,
            };
            (r, p.bytes)
        })
        .collect()
}

/// The label a chip shows: the invite's "Calendar invite", else the file name.
pub fn chip_label(r: &AttachmentRecord) -> String {
    if r.filename == "invite.ics" && r.declared_type == "text/calendar" {
        fini_mime::message::INVITE_LABEL.to_string()
    } else {
        r.filename.clone()
    }
}

/// Whether a chip is a calendar invite: drawn with the calendar icon.
pub fn is_invite(r: &AttachmentRecord) -> bool {
    r.declared_type == "text/calendar" || r.declared_type == "application/ics" || risk::extension(&r.filename).as_deref() == Some("ics")
}

fn subject_of(raw: &[u8]) -> String {
    let headers = fini_mime::headers::parse_header_section(raw);
    headers.iter().find(|h| h.name.eq_ignore_ascii_case("subject")).map(|h| h.value.trim().to_string()).unwrap_or_default()
}
