//! One message being written: everything the shell's compose host does not
//! hold (recipients per field, subject, From, signature, quote, attachments,
//! threading headers, the provider draft) — 05 throughout.

use super::addr::{self, Token};
use super::original::{Attachment, Original};
use super::quote::Quote;
use fini_core::ids::{AccountId, ThreadId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct ComposerId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    New,
    Reply,
    ReplyAll,
    Forward,
}

/// The signature block for this message (05 D3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SigState {
    Block,
    Removed,
    /// Its text was inserted into the body.
    Converted,
}

/// Which header field the shell's single field buffer is editing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Field {
    To,
    Cc,
    Bcc,
    Subject,
}

/// Both versions of a draft changed (REQ-CMP-10).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Conflict {
    pub other_body: String,
    pub other_subject: String,
    pub other_to: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Composer {
    pub id: ComposerId,
    pub kind: Kind,
    pub account: AccountId,
    pub from: String,
    pub from_name: Option<String>,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub show_cc: bool,
    pub show_bcc: bool,
    pub field: Field,
    pub body: String,
    /// Char offset in the body.
    pub cursor: usize,
    /// Selected body range (chars), for `Cmd-B` and friends.
    pub selection: Option<std::ops::Range<usize>>,
    /// The current alias's signature: Fini's sanitised HTML (D175).
    pub signature_html: Option<String>,
    /// The stored images (`fini-sig:`) that signature shows, sent as
    /// inline `cid:` parts.
    pub signature_parts: Vec<super::sig_images::SigPart>,
    pub sig: SigState,
    /// A signature removed with × that `Cmd-Z` can restore.
    pub sig_undo: bool,
    pub quote: Option<Quote>,
    /// The shell removed the quote block (`Delete` on the block).
    pub quote_removed: bool,
    pub forward_headers: Vec<(String, String)>,
    pub attachments: Vec<Attachment>,
    pub plain_only: bool,
    pub preview: bool,
    /// The local thread an inline composer sits under.
    pub reply_thread: Option<ThreadId>,
    /// The provider thread a reply is sent into; dropped by a move (REQ-CMP-13).
    pub thread: Option<ThreadId>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub message_id: String,
    pub draft_id: Option<String>,
    /// Content revision, and the revision the provider draft holds.
    pub rev: u64,
    pub saved_rev: u64,
    pub saving: bool,
    /// When the provider draft last took a save (the window's "Draft saved 9:52").
    pub saved_at_ms: Option<i64>,
    pub edited_at_ms: Option<i64>,
    pub warnings: Vec<String>,
    /// Reply-all to a message the user got only as Bcc (REQ-CMP-07).
    pub bcc_only: bool,
    /// A Send that asked for confirmation; the next Send goes ahead.
    pub confirm_pending: Option<String>,
    /// Why the last Send did not go ahead, and the `rev` it was pressed at:
    /// an edit answers it.
    pub refused: Option<(u64, String)>,
    pub conflict: Option<Conflict>,
}

impl Composer {
    /// A Message-ID for mail from `from`, unique for `n` at `now_ms`.
    pub fn new_message_id(from: &str, now_ms: i64, n: &str) -> String {
        let domain = from.split('@').nth(1).unwrap_or("fini.local");
        format!("<{}{now_ms}.{n}@{domain}>", fini_mime::headers::FINI_ID)
    }

    pub fn new(id: ComposerId, kind: Kind, account: AccountId, from: String, now_ms: i64) -> Composer {
        let message_id = Self::new_message_id(&from, now_ms, &id.0.to_string());
        Composer {
            id,
            kind,
            account,
            from,
            from_name: None,
            to: String::new(),
            cc: String::new(),
            bcc: String::new(),
            subject: String::new(),
            show_cc: false,
            show_bcc: false,
            field: Field::To,
            body: String::new(),
            cursor: 0,
            selection: None,
            signature_html: None,
            signature_parts: vec![],
            sig: SigState::Block,
            sig_undo: false,
            saved_at_ms: None,
            quote: None,
            quote_removed: false,
            forward_headers: vec![],
            attachments: vec![],
            plain_only: false,
            preview: false,
            reply_thread: None,
            thread: None,
            in_reply_to: None,
            references: vec![],
            message_id,
            draft_id: None,
            rev: 0,
            saved_rev: 0,
            saving: false,
            edited_at_ms: None,
            warnings: vec![],
            bcc_only: false,
            confirm_pending: None,
            refused: None,
            conflict: None,
        }
    }

    /// Threading headers for a reply or forward (RFC 5322 §3.6.4, REQ-CMP-05).
    pub fn thread_onto(&mut self, o: &Original) {
        self.thread = Some(o.thread.clone());
        self.in_reply_to = o.message_id.clone();
        let mut refs = o.references.clone();
        if let Some(id) = &o.message_id {
            if !refs.contains(id) {
                refs.push(id.clone());
            }
        }
        self.references = refs;
    }

    pub fn field_text(&self, f: Field) -> &str {
        match f {
            Field::To => &self.to,
            Field::Cc => &self.cc,
            Field::Bcc => &self.bcc,
            Field::Subject => &self.subject,
        }
    }

    pub fn set_field(&mut self, f: Field, s: String) {
        match f {
            Field::To => self.to = s,
            Field::Cc => self.cc = s,
            Field::Bcc => self.bcc = s,
            Field::Subject => self.subject = s,
        }
    }

    pub fn tokens(&self, f: Field) -> Vec<Token> {
        addr::parse_list(self.field_text(f))
    }

    /// An invalid token in any recipient field blocks Send (REQ-CMP-26).
    pub fn has_invalid_recipient(&self) -> bool {
        [Field::To, Field::Cc, Field::Bcc].iter().any(|f| self.tokens(*f).iter().any(|t| !t.is_valid()))
    }

    pub fn has_recipient(&self) -> bool {
        [Field::To, Field::Cc, Field::Bcc].iter().any(|f| self.tokens(*f).iter().any(|t| t.is_valid()))
    }

    /// The quote that is actually sent (none once removed).
    pub fn live_quote(&self) -> Option<&Quote> {
        self.quote.as_ref().filter(|_| !self.quote_removed)
    }

    /// The signature that is actually sent as a block.
    pub fn live_signature(&self) -> Option<&str> {
        match self.sig {
            SigState::Block => self.signature_html.as_deref().filter(|h| !super::signature::is_empty(Some(h))),
            _ => None,
        }
    }

    /// A fingerprint of everything the draft holds.
    pub fn content_key(&self) -> String {
        format!(
            "{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}\u{1}{:?}\u{1}{}\u{1}{}\u{1}{}",
            self.from, self.to, self.cc, self.bcc, self.subject, self.body, self.sig, self.quote_removed, self.attachments.len(), self.plain_only
        )
    }

    pub fn has_content(&self) -> bool {
        !self.body.trim().is_empty() || !self.attachments.is_empty() || !self.to.trim().is_empty() || !self.cc.trim().is_empty() || !self.bcc.trim().is_empty() || (self.kind == Kind::New && !self.subject.trim().is_empty())
    }

    pub fn dirty(&self) -> bool {
        self.rev != self.saved_rev
    }

    /// The compose window's draft status: "Saving…" while a save is out,
    /// else "Draft saved 9:52" once the provider holds one (D144).
    pub fn save_status(&self, tz_min: i32) -> Option<String> {
        if self.saving {
            return Some("Saving…".into());
        }
        let at = self.saved_at_ms?;
        let local = at + tz_min as i64 * 60_000;
        let mins = local.rem_euclid(86_400_000) / 60_000;
        let h = (mins / 60) % 12;
        Some(format!("Draft saved {}:{:02}", if h == 0 { 12 } else { h }, mins % 60))
    }

    pub fn touch(&mut self, now_ms: i64) {
        self.rev += 1;
        self.edited_at_ms = Some(now_ms);
    }

    /// Encoded size of the attachments (base64 plus line breaks), bytes (05 L4).
    pub fn encoded_attachment_bytes(&self) -> u64 {
        self.attachments.iter().map(|a| encoded_len(a.bytes.len() as u64)).sum()
    }
}

/// Base64 with CRLF every 76 characters.
pub fn encoded_len(n: u64) -> u64 {
    let b64 = n.div_ceil(3) * 4;
    b64 + b64.div_ceil(76) * 2
}
