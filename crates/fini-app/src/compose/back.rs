//! A message of the Outbox back in a composer after a start (REQ-CMP-29,
//! decisions.md D228). Its fields and words are in the entry as they were
//! typed; the signature, the quoted mail, the files and the reply headers are
//! read from the message itself.

use super::composer::{Composer, ComposerId, Kind, SigState};
use super::{markdown, mime};
use super::original::{field_text, Attachment};
use super::quote::{cid_refs, escape, Quote};
use super::reopen;
use super::sig_images::{self, SigPart};
use super::signature::html_to_text;
use super::store::StoredSend;
use fini_core::guard::caught_now;
use fini_core::ids::{AccountId, ThreadId};
use fini_mime::message::InlinePart;

/// Only the words came back. The line stays until the message is sent or
/// discarded (D234).
pub const WORDS_ONLY: &str = "Fini could bring back only the words of this message. Check its attachments and quoted text before you send it.";

/// Longer messages (256 KB) are read beside the window's thread, at the start.
pub const LONG: usize = 1 << 18;

const BODY: &str = "<div dir=\"ltr\">";
const SIGNATURE: &str = "<br><div dir=\"ltr\" class=\"gmail_signature\">";

/// The composer, as a text Gmail does not have, and whether it is the whole
/// message. If it is not, it has the words, and no draft in Gmail is its own.
pub fn composer(s: &StoredSend, id: ComposerId, now: i64) -> (Composer, bool) {
    let mut c = words(s, id, now);
    if c.calendar_reply.is_some() {
        // "Email my answer": never shown and never a draft.
        return (c, true);
    }
    let whole = caught_now(|| filled(&c, &s.rfc822)).unwrap_or_else(|place| {
        tracing::warn!(place, "send: the message could not be read back");
        None
    });
    let is_whole = whole.is_some();
    if let Some(whole) = whole {
        c = whole;
    } else {
        tracing::warn!(account = %s.account, key = %s.key, "send: only the words came back");
        c.warnings.push(WORDS_ONLY.into());
    }
    has_draft(&mut c, s, is_whole);
    c.touch(now);
    (c, is_whole)
}

/// The draft in Gmail that the entry has now. Only a whole message has it.
pub fn has_draft(c: &mut Composer, s: &StoredSend, whole: bool) {
    c.draft_gone = s.draft_gone;
    if whole {
        c.draft_id = s.draft.clone();
        c.base = s.seen.message.clone();
        c.unanswered = s.seen.tried.clone();
    }
}

fn words(s: &StoredSend, id: ComposerId, now: i64) -> Composer {
    let w = &s.snapshot;
    let mut c = Composer::new(id, Kind::New, AccountId::new(s.account.clone()), w.from.clone(), now);
    (c.to, c.cc, c.bcc, c.subject) = (w.to.clone(), w.cc.clone(), w.bcc.clone(), w.subject.clone());
    (c.show_cc, c.show_bcc) = (!c.cc.trim().is_empty(), !c.bcc.trim().is_empty());
    c.body = w.body.clone();
    c.as_written = w.as_written.clone();
    c.cursor = c.body.chars().count();
    c.thread = s.thread.as_deref().map(ThreadId::new);
    c.reply_thread = w.reply_thread.as_deref().map(ThreadId::new);
    c.sig = SigState::Converted;
    c.calendar_reply = w.calendar_reply.clone();
    c.plain_only = c.calendar_reply.is_some();
    c
}

/// What follows `start` in `text`. A line may end in another way in each: the
/// words are kept as they were typed or pasted, a message has its own ends.
fn after<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    let mut rest = text;
    for c in start.chars().filter(|c| *c != '\r') {
        rest = rest.trim_start_matches('\r').strip_prefix(c)?;
    }
    Some(rest)
}

/// What the HTML has under the person's words, which can hold HTML too. One
/// that was drawn by another version of Fini is told by its marks.
fn under_words<'a>(c: &Composer, html: &'a str) -> Option<&'a str> {
    let html = html.strip_prefix(BODY)?;
    if let Some(rest) = after(html, &markdown::to_html(&c.markdown())).and_then(|r| r.strip_prefix("</div>")) {
        return Some(rest);
    }
    let quote = fini_render::form::quote_start(html).map(|q| html[..q].strip_suffix("<br>").map_or(q, str::len)).unwrap_or(html.len());
    let end = html[..quote].rfind(SIGNATURE).unwrap_or(quote);
    html[..end].ends_with("</div>").then(|| &html[end..])
}

/// `words` with everything else the message has; `None` if a part of it finds
/// no place.
fn filled(words: &Composer, raw: &[u8]) -> Option<Composer> {
    let m = fini_mime::message::built(raw)?;
    let headers = fini_mime::headers::parse_header_section(raw);
    let first = |n: &str| headers.iter().find(|h| h.name.eq_ignore_ascii_case(n)).map(|h| h.value.trim().to_string());
    let mut c = words.clone();
    c.from_name = first("From").and_then(|v| super::addr::addresses(&field_text(&v)).into_iter().next()).and_then(|a| a.name);
    c.in_reply_to = first("In-Reply-To");
    c.references = first("References").map(|v| v.split_whitespace().map(str::to_string).collect()).unwrap_or_default();
    c.plain_only = m.html.is_none();

    let text = m.text.replace("\r\n", "\n");
    let under = after(&text, c.body.trim_end())?.trim_start_matches(['\r', '\n']);
    let under = under.strip_suffix('\n').unwrap_or(under);
    let (signature, quote) = match &m.html {
        Some(html) => {
            let rest = under_words(&c, html)?;
            let (own, quote) = rest.split_at(fini_render::form::quote_start(rest).unwrap_or(rest.len()));
            let own = if quote.is_empty() { own } else { own.strip_suffix("<br>")? };
            let signature = if own.is_empty() { None } else { Some(own.strip_prefix(SIGNATURE)?.strip_suffix("</div>")?) };
            let signature = signature.map(sig_images::from_cid);
            let said = signature.as_deref().map(html_to_text).unwrap_or_default();
            let quote = (!quote.is_empty()).then(|| (quote.to_string(), under.strip_prefix(said.as_str()).unwrap_or(under).trim_start_matches('\n')));
            (signature, quote)
        }
        None => {
            let (signature, quote) = match under.strip_prefix("-- \n") {
                Some(signature) => (signature, ""),
                None => under.split_at(reopen::quote_line(under).unwrap_or(0)),
            };
            let as_html = |t: &str| escape(t).replace('\n', "<br>");
            let signature = Some(signature.trim_end()).filter(|s| !s.is_empty()).map(as_html);
            (signature, (!quote.is_empty()).then(|| (format!("<div class=\"gmail_quote\" style=\"white-space:pre-wrap\">{}</div>", escape(quote)), quote)))
        }
    };
    if signature.is_some() {
        (c.sig, c.signature_html, c.signature_as_sent) = (SigState::Block, signature, true);
    }
    c.quote = quote.map(|(html, plain)| Quote::kept(html, plain.to_string(), &c.from));
    c.kind = match &c.quote {
        Some(q) if q.forward => Kind::Forward,
        _ if c.in_reply_to.is_some() || c.reply_thread.is_some() => Kind::Reply,
        _ => Kind::New,
    };

    // The order in which Fini writes them: the quote's, the signature's, the
    // person's own.
    let quoted = c.quote.as_ref().map(|q| cid_refs(&q.inner_html)).unwrap_or_default();
    let signed = c.signature_html.as_deref().map(sig_images::refs).unwrap_or_default();
    for f in m.files {
        let Some(id) = f.content_id.filter(|_| f.inline) else {
            c.attachments.push(Attachment { name: f.file_name, mime: f.mime_type, bytes: f.bytes, inline_cid: None });
            continue;
        };
        let name = id.strip_suffix("@sig.fini").filter(|n| signed.iter().any(|s| s == n) && !c.signature_parts.iter().any(|p| p.name == **n));
        match c.quote.as_mut().filter(|q| quoted.iter().any(|x| x.eq_ignore_ascii_case(&id)) && !q.cids.iter().any(|p| p.content_id.eq_ignore_ascii_case(&id))) {
            Some(q) => q.cids.push(InlinePart { content_id: id, mime_type: f.mime_type, bytes: f.bytes }),
            None => match name {
                Some(n) => c.signature_parts.push(SigPart { name: n.to_string(), mime: f.mime_type, bytes: f.bytes }),
                None => c.attachments.push(Attachment { name: f.file_name, mime: f.mime_type, bytes: f.bytes, inline_cid: Some(id) }),
            },
        }
    }

    // The words, the signature and the quoted mail, each once. Without white
    // space: a message does not have every line end as it was pasted.
    let same = |a: &str, b: &str| a.chars().filter(|c| !c.is_whitespace()).eq(b.chars().filter(|c| !c.is_whitespace()));
    (m.calendar.is_none() && same(&mime::plain_part(&c), &text)).then_some(c)
}
