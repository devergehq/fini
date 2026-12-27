//! The message being replied to or forwarded, read from its raw RFC 5322
//! bytes: the headers threading and From inference need, the bodies quoting
//! needs, its inline (`cid:`) parts and its attachments.

use super::addr;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::mail::Address;
use fini_mime::headers::RawHeader;
use fini_mime::message::InlinePart;
use fini_mime::ParsedMessage;

/// An attachment carried by a forward, or added in compose.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    #[serde(with = "super::kept::b64")]
    pub bytes: Vec<u8>,
    /// `Some(cid)` for an inline image (pasted, REQ-CMP-22).
    pub inline_cid: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Original {
    pub account: AccountId,
    pub message: MessageId,
    pub thread: ThreadId,
    pub message_id: Option<String>,
    pub references: Vec<String>,
    pub delivered_to: Vec<String>,
    pub from: Address,
    pub reply_to: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub subject: String,
    pub date: String,
    /// The HTML body exactly as decoded from the original (REQ-CMP-20).
    pub html: Option<String>,
    pub text: Option<String>,
    pub inline: Vec<InlinePart>,
    pub attachments: Vec<Attachment>,
}

fn all<'a>(h: &'a [RawHeader], name: &str) -> impl Iterator<Item = &'a RawHeader> + 'a {
    let name = name.to_string();
    h.iter().filter(move |x| x.name.eq_ignore_ascii_case(&name))
}

fn decode_words(s: &str) -> String {
    // RFC 2047 words in display names: let mail-parser decode a one-header message.
    if !s.contains("=?") {
        return s.to_string();
    }
    let raw = format!("Subject: {s}\r\n\r\n");
    ParsedMessage::parse(raw.as_bytes()).subject.unwrap_or_else(|| s.to_string())
}

fn decode_name(a: Address) -> Address {
    Address { name: a.name.map(|n| decode_words(&n)), email: a.email }
}

fn addrs(h: &[RawHeader], name: &str) -> Vec<Address> {
    all(h, name).flat_map(|x| addr::addresses(&x.value)).map(decode_name).collect()
}

/// An address header's value as the text of a recipient field: names decoded.
pub fn field_text(value: &str) -> String {
    let text = |t| match t {
        addr::Token::Valid(a) => addr::display(&decode_name(a)),
        addr::Token::Invalid(s) => s,
    };
    addr::parse_list(value).into_iter().map(text).collect::<Vec<_>>().join(", ")
}

fn ids(v: &str) -> Vec<String> {
    v.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| t.starts_with('<') && t.ends_with('>'))
        .map(str::to_string)
        .collect()
}

impl Original {
    pub fn parse(account: AccountId, message: MessageId, thread: ThreadId, raw: &[u8]) -> Original {
        let p = ParsedMessage::parse(raw);
        let h = &p.headers;
        let first = |n: &str| all(h, n).next().map(|x| x.value.clone());
        let mut attachments = vec![];
        if let Some(m) = mail_parser::MessageParser::new().parse(raw) {
            for part in m.root().attachments() {
                if part.content_id().is_some() && part.is_inline() {
                    continue;
                }
                let mime = part
                    .content_type()
                    .map(|c| format!("{}/{}", c.ctype().to_ascii_lowercase(), c.subtype().unwrap_or("octet-stream").to_ascii_lowercase()))
                    .unwrap_or_else(|| "application/octet-stream".into());
                attachments.push(Attachment {
                    name: part.attachment_name().unwrap_or("attachment").to_string(),
                    mime,
                    bytes: part.decoded().into_owned(),
                    inline_cid: None,
                });
            }
        }
        Original {
            account,
            message,
            thread,
            message_id: first("Message-ID").and_then(|v| ids(&v).into_iter().next()),
            references: first("References").map(|v| ids(&v)).unwrap_or_default(),
            delivered_to: all(h, "Delivered-To").map(|x| x.value.trim().to_string()).collect(),
            from: addrs(h, "From").into_iter().next().unwrap_or_default(),
            reply_to: addrs(h, "Reply-To"),
            to: addrs(h, "To"),
            cc: addrs(h, "Cc"),
            subject: p.subject.clone().unwrap_or_default(),
            date: first("Date").unwrap_or_default(),
            html: p.html_bodies.first().cloned(),
            text: p.text_bodies.first().map(|t| t.text.clone()),
            inline: p.inline_parts.clone(),
            attachments,
        }
    }

    /// An original known only from synced metadata (no raw body yet).
    pub fn from_meta(m: &fini_core::mail::Message) -> Original {
        Original {
            account: m.account_id.clone(),
            message: m.id.clone(),
            thread: m.thread_id.clone(),
            message_id: m.rfc822_id.clone().map(|i| if i.starts_with('<') { i } else { format!("<{i}>") }),
            references: vec![],
            delivered_to: vec![],
            from: m.from.clone(),
            reply_to: m.reply_to.clone(),
            to: m.to.clone(),
            cc: m.cc.clone(),
            subject: m.subject.clone(),
            date: String::new(),
            html: None,
            text: Some(m.snippet.clone()),
            inline: vec![],
            attachments: vec![],
        }
    }

    /// The text that a plain-text quote uses: the text part, or the HTML's text.
    pub fn plain(&self) -> String {
        self.text.clone().or_else(|| self.html.as_deref().map(super::signature::html_to_text)).unwrap_or_default()
    }
}
