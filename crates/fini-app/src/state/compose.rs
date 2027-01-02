//! The compose host (10 "Compose: window and inline"). The compose worker
//! owns the editor, recipients, send and signatures; the shell owns where a
//! draft lives (inline in the reader, a compose window, or a full-screen
//! card), popping out, and closing with an automatic draft save.

use super::text::{line_breaks, TextBuffer};
use fini_core::ids::{AccountId, ThreadId};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ComposeFocus {
    #[default]
    Body,
    /// A header field: the composer's `field` says which (To, Cc, Bcc, Subject).
    Recipients,
    /// The From control: Enter, Space or Down opens its list.
    From,
    /// The collapsed quote block (REQ-CMP-20).
    Quote,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Quote {
    pub text: String,
    pub expanded: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Draft {
    /// Unique per draft for the life of the process; kept by clone and by
    /// pop-out, so an area can key its own state on it.
    pub id: u64,
    pub account: AccountId,
    pub reply_to: Option<ThreadId>,
    pub recipients: TextBuffer,
    pub body: TextBuffer,
    pub attachments: Vec<String>,
    pub focus: ComposeFocus,
    /// The recipient suggestion list is open.
    pub autocomplete_open: bool,
    pub quote: Option<Quote>,
    /// A removed quote, restorable with `Cmd-Z` in the body (REQ-KEY-27).
    removed_quote: Option<Quote>,
}

impl Draft {
    pub fn new(account: AccountId, reply_to: Option<ThreadId>) -> Draft {
        let quote = reply_to.as_ref().map(|t| Quote { text: format!("> earlier message in {t}"), expanded: false });
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Draft {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            account,
            reply_to,
            recipients: TextBuffer::default(),
            body: TextBuffer::default(),
            attachments: vec![],
            focus: ComposeFocus::Body,
            autocomplete_open: false,
            quote,
            removed_quote: None,
        }
    }

    pub fn has_content(&self) -> bool {
        !self.body.is_empty() || !self.attachments.is_empty() || !self.recipients.is_empty()
    }

    /// The 09 context for the composer's current focus.
    pub fn context(&self) -> &'static str {
        match self.focus {
            ComposeFocus::Quote => "QuoteBlock",
            ComposeFocus::Recipients | ComposeFocus::From if self.autocomplete_open => "Autocomplete",
            _ => "ComposeText",
        }
    }

    pub fn remove_quote(&mut self) {
        self.removed_quote = self.quote.take();
        self.focus = ComposeFocus::Body;
    }

    /// The next undo brings a removed quote back.
    pub fn quote_was_removed(&self) -> bool {
        self.removed_quote.is_some()
    }

    /// `Cmd-Z` in the body: restore a removed quote first, else undo typing.
    pub fn text_undo(&mut self) -> bool {
        if let Some(q) = self.removed_quote.take() {
            self.quote = Some(q);
            return true;
        }
        match self.focus {
            ComposeFocus::Recipients => self.recipients.undo(),
            _ => self.body.undo(),
        }
    }

    pub fn text_redo(&mut self) -> bool {
        match self.focus {
            ComposeFocus::Recipients => self.recipients.redo(),
            _ => self.body.redo(),
        }
    }

    /// Type or paste into the field that has the keyboard.
    pub fn type_text(&mut self, s: &str) {
        let s = &line_breaks(s);
        match self.focus {
            ComposeFocus::Recipients => {
                self.recipients.insert(s);
                self.autocomplete_open = !self.recipients.is_empty();
            }
            ComposeFocus::Body => self.body.insert(s),
            ComposeFocus::Quote | ComposeFocus::From => {}
        }
    }
}
