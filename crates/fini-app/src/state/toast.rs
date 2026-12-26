//! The short message a mail window shows after an action: what happened and,
//! while it can still be undone, its Undo (REQ-TRI-26, REQ-CMP-28).

use std::sync::atomic::{AtomicU64, Ordering};

/// What a toast's Undo reverses: the one thing its text names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undoes {
    /// An entry on an undo stack, by [`fini_core::undo::UndoStack::peek_id`].
    Entry(u64),
    /// A send in its hold, by its Outbox key.
    Send(String),
}

/// Reads as its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    text: String,
    pub undoes: Option<Undoes>,
    /// The send this toast follows, by its Outbox key.
    send: Option<String>,
    /// Tells two toasts with the same text apart: each has its own time.
    pub id: u64,
}

impl Toast {
    pub fn new(text: impl Into<String>, undoes: Option<Undoes>) -> Toast {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Toast { text: text.into(), undoes, send: None, id: NEXT.fetch_add(1, Ordering::Relaxed) }
    }

    /// The undo-send countdown (REQ-CMP-28).
    pub fn sending(secs: i64, key: &str) -> Toast {
        Toast { send: Some(key.into()), ..Toast::new(format!("Sending in {secs} s · Undo"), Some(Undoes::Send(key.into()))) }
    }

    /// Handed to the provider, which has not answered yet: too late to undo.
    pub fn on_its_way(key: &str) -> Toast {
        Toast { send: Some(key.into()), ..Toast::new("Sending…", None) }
    }

    /// The send this toast follows. Such a toast has no time of its own: it
    /// ends when the send's hold, and then its sending, does.
    pub fn send_key(&self) -> Option<&str> {
        self.send.as_deref()
    }

    /// What happened, and the words of the Undo: "Done" and "U to undo".
    pub fn parts(&self) -> (&str, Option<&str>) {
        match self.text.rsplit_once(" · ") {
            Some((what, undo)) if self.undoes.is_some() => (what, Some(undo)),
            _ => (&self.text, None),
        }
    }
}

impl std::ops::Deref for Toast {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

impl From<String> for Toast {
    fn from(text: String) -> Toast {
        Toast::new(text, None)
    }
}

impl From<&str> for Toast {
    fn from(text: &str) -> Toast {
        Toast::new(text, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_toast_that_undoes_something_has_an_undo() {
        assert_eq!(Toast::new("Done · 3 threads · U to undo", Some(Undoes::Entry(1))).parts(), ("Done · 3 threads", Some("U to undo")));
        assert_eq!(Toast::sending(9, "k").parts(), ("Sending in 9 s", Some("Undo")));
        assert_eq!(Toast::from("Saved to /a · b/c.pdf").parts(), ("Saved to /a · b/c.pdf", None));
    }
}
