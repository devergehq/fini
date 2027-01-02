//! A provider draft back in a composer (REQ-CMP-47): everything it holds,
//! read from its raw message. The person's own text becomes the body; the
//! quoted mail under it is kept as it is and never written anew.

use super::composer::{AsWritten, Composer, SigState};
use super::markdown;
use super::original::{field_text, Attachment};
use super::quote::{cid_refs, Kept, Quote};
use super::signature::html_to_text;
use fini_core::guard::caught_now;
use fini_core::security::phishing::ascii_domain;
use fini_mime::message::InlinePart;
use fini_render::form::{quote_start, Form};

/// What a draft holds, read away from the UI thread: no engine needed.
#[derive(Clone, Debug, Default)]
pub struct Parts {
    /// The From address, and the name before it.
    pub from: (String, Option<String>),
    to: String,
    cc: String,
    bcc: String,
    subject: String,
    pub in_reply_to: Option<String>,
    references: Vec<String>,
    message_id: Option<String>,
    /// What it says of an original it lacks ([`super::whole::HEADER`]).
    pub(super) original: Option<String>,
    /// The domain Send asks about ([`super::whole::SENDER`]).
    unconfirmed: Option<String>,
    text: String,
    /// The HTML before the quoted mail, and the quoted mail.
    html: Option<(String, String)>,
    files: Vec<(Option<String>, Attachment)>,
}

/// Read a draft's raw message. `None` when that can't be done: never an empty
/// draft, which a save would write over the real one.
pub fn read(raw: &[u8]) -> Option<Parts> {
    caught_now(|| parts(raw)).map_err(|place| tracing::warn!(place, "draft: it could not be read")).ok()
}

fn parts(raw: &[u8]) -> Parts {
    let p = fini_mime::ParsedMessage::parse(raw);
    let first = |n: &str| p.headers.iter().find(|h| h.name.eq_ignore_ascii_case(n)).map(|h| h.value.trim().to_string());
    let field = |n: &str| first(n).map(|v| field_text(&v)).unwrap_or_default();
    let from = super::addr::addresses(&field("From")).into_iter().next().map(|a| (a.email, a.name)).unwrap_or_default();
    let html = (!p.html_bodies.is_empty()).then(|| p.html_bodies.concat()).map(|h| {
        let (own, quote) = h.split_at(quote_start(&h).unwrap_or(h.len()));
        (own.to_string(), quote.to_string())
    });
    let files = fini_mime::message::attachment_parts(raw)
        .into_iter()
        .map(|a| (a.content_id, Attachment { name: a.file_name, mime: a.mime_type, bytes: a.bytes, inline_cid: None }))
        .collect();
    Parts {
        from,
        to: field("To"),
        cc: field("Cc"),
        bcc: field("Bcc"),
        in_reply_to: first("In-Reply-To"),
        references: first("References").map(|v| v.split_whitespace().map(str::to_string).collect()).unwrap_or_default(),
        message_id: first("Message-ID"),
        original: first(super::whole::HEADER),
        unconfirmed: first(super::whole::SENDER).map(|v| ascii_domain(&v)).filter(|v| !v.is_empty()),
        text: p.text_bodies.iter().map(|t| t.text.replace("\r\n", "\n").replace('\r', "\n")).collect::<Vec<_>>().join("\n"),
        subject: p.subject.unwrap_or_default(),
        html,
        files,
    }
}

/// Fill a composer that has its From and signature. Returns whether the
/// draft has formatting that Markdown cannot keep.
pub fn fill(c: &mut Composer, p: Parts) -> bool {
    (c.to, c.cc, c.bcc, c.subject) = (p.to, p.cc, p.bcc, p.subject);
    (c.show_cc, c.show_bcc) = (!c.cc.is_empty(), !c.bcc.is_empty());
    c.in_reply_to = p.in_reply_to;
    c.references = p.references;
    c.unconfirmed = p.unconfirmed;
    if let Some(id) = p.message_id {
        c.message_id = id;
    }
    let mut lost = false;
    let mut quoted = vec![];
    match &p.html {
        // Text alone stays text alone, all of it: what looks like a
        // signature or a quote in it is text too.
        None => {
            c.plain_only = true;
            c.sig = SigState::Converted;
            c.body = p.text.trim_end().to_string();
            keep_as_written(c, "");
        }
        Some((own, quote)) => {
            // The alias's own signature shows as its block. Another one, and
            // one below the quote, stays where the draft has it.
            let block = Form::signature(own).is_some_and(|s| c.live_signature().is_some_and(|l| s == Form::words(l)));
            let form = Form::read(&markdown::unstyled(own), block);
            let draws = |html: String| Form::read(&markdown::unstyled(&html), false) == form;
            let same = |body: &str| draws(markdown::to_html(body));
            // Fini writes its Markdown in the text part, as it was typed.
            let typed = own_text(&p.text, c.live_signature().filter(|_| block));
            // Text from a link (REQ-CMP-50) stands there as it was typed too.
            let linked = markdown::adds_picture(&typed, own) && same(&markdown::as_written(&typed));
            let earlier = before_d266(own, &typed) && draws(markdown::to_html_before_d266(&typed));
            c.body = if linked || earlier || same(&typed) { typed } else { form.markdown() };
            lost = !linked && !earlier && !same(&c.body);
            keep_as_written(c, own);
            if !block {
                c.sig = SigState::Converted;
            }
            if !quote.is_empty() {
                quoted = cid_refs(quote);
                c.quote = Some(kept(quote, &p.text, &c.from));
            }
        }
    }
    let shown = cid_refs(&c.body);
    let in_signature = p.html.as_ref().map(|(own, _)| cid_refs(own)).unwrap_or_default();
    let has = |v: &[String], id: &str| v.iter().any(|x| x.eq_ignore_ascii_case(id));
    for (id, mut a) in p.files {
        match (id, c.quote.as_mut()) {
            (Some(id), _) if has(&shown, &id) => {
                a.inline_cid = Some(id);
                c.attachments.push(a);
            }
            (Some(id), Some(q)) if has(&quoted, &id) => q.cids.push(InlinePart { content_id: id, mime_type: a.mime, bytes: a.bytes }),
            // The signature block brings its own images.
            (Some(id), _) if has(&in_signature, &id) && c.sig == SigState::Block => {}
            _ => c.attachments.push(a),
        }
    }
    c.cursor = 0;
    lost
}

/// Fini wrote this HTML for `typed` before D266, so the line ends in `typed`
/// are the person's. Only when it is exactly what Fini wrote: another program
/// may have wrapped its text part, and those line ends are nobody's.
fn before_d266(own: &str, typed: &str) -> bool {
    use super::mime::{SIGNATURE, WORDS};
    let lines = |s: &str| s.replace("\r\n", "\n").replace('\r', "\n");
    let own = lines(own.trim_end());
    let wrote = |words: &str| {
        let under = own.strip_prefix(WORDS).and_then(|o| o.strip_prefix(lines(&markdown::to_html_before_d266(words)).as_str())).and_then(|o| o.strip_prefix("</div>"));
        under.is_some_and(|u| u.is_empty() || u == "<br>" || u.starts_with(SIGNATURE))
    };
    // A signature that is not the alias's own is in `typed` too.
    let without = || typed.strip_suffix(html_to_text(own.rsplit_once(SIGNATURE)?.1).trim_end());
    wrote(typed) || without().is_some_and(|words| wrote(words.trim_end()))
}

/// A draft does not say which text was to stay as written: a picture that its
/// own HTML does not have must not appear.
fn keep_as_written(c: &mut Composer, html: &str) {
    c.as_written = if markdown::adds_picture(&c.body, html) { AsWritten::all(&c.body) } else { None };
}

/// The text part without what compose added to it, and without `signature`.
fn own_text(text: &str, signature: Option<&str>) -> String {
    let body = super::engine::strip_added(text);
    // Under its delimiter it is gone already: words that end like it stay.
    if text.lines().any(|l| l == "-- ") {
        return body;
    }
    let sig = signature.map(html_to_text).unwrap_or_default();
    match body.trim_end().strip_suffix(sig.trim_end()) {
        Some(b) if !sig.trim().is_empty() => b.trim_end().to_string(),
        _ => body,
    }
}

const FORWARDED: &str = "---------- Forwarded message";

/// Where the quoted mail begins in a text part: the byte its first line is at.
pub(super) fn quote_line(text: &str) -> Option<usize> {
    let lines: Vec<&str> = text.lines().collect();
    let i = (0..lines.len()).find(|&i| lines[i].starts_with(FORWARDED) || (lines[i].ends_with("wrote:") && lines[i + 1..].iter().find(|l| !l.trim().is_empty()).is_some_and(|l| l.starts_with('>'))))?;
    Some(lines[i].as_ptr() as usize - text.as_ptr() as usize)
}

/// The quoted mail exactly as the draft has it.
fn kept(html: &str, text: &str, from: &str) -> Quote {
    let plain = match quote_line(text) {
        Some(at) => text[at..].lines().collect::<Vec<_>>().join("\n"),
        None => html_to_text(html),
    };
    Quote::kept(html.to_string(), plain.trim_end().to_string(), from)
}

impl Quote {
    /// Quoted mail that is written back as it is.
    pub(super) fn kept(html: String, plain: String, from: &str) -> Quote {
        let (attribution, rest) = plain.split_once('\n').unwrap_or((plain.as_str(), ""));
        Quote {
            inner_html: html.clone(),
            attribution: attribution.to_string(),
            text: rest.trim().to_string(),
            forward: attribution.starts_with(FORWARDED),
            from_plain: false,
            cids: vec![],
            sender: from.to_string(),
            expanded: false,
            kept: Some(Kept { html, plain }),
        }
    }
}
