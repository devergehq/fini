//! Finding words in a message (REQ-SRC-13), whatever their case, and the text
//! of a message that has not been laid out.

use crate::sanitize::Sanitized;
use crate::simplified::SimplifiedDoc;
use std::ops::Range;

/// A text and its lower-case form, with the way back from one to the other:
/// some letters change length in lower case, so a place in one is not the
/// same place in the other.
#[derive(Debug, Clone, Default)]
pub struct Folded {
    pub text: String,
    lower: String,
    /// Each letter whose two forms differ in length: where it starts in
    /// `lower` and in `text`, and where the next one does.
    odd: Vec<(Range<usize>, Range<usize>)>,
}

fn lower(text: &str, mut odd: impl FnMut(Range<usize>, Range<usize>)) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        let from = out.len();
        // A non-breaking space is a space to whoever types one.
        if c == '\u{a0}' { out.push(' ') } else { out.extend(c.to_lowercase()) }
        if out.len() - from != c.len_utf8() {
            odd(from..out.len(), i..i + c.len_utf8());
        }
    }
    out
}

impl Folded {
    pub fn new(text: String) -> Self {
        let mut odd = vec![];
        let lower = lower(&text, |l, t| odd.push((l, t)));
        Folded { text, lower, odd }
    }

    /// Where a place in the lower-case form is in the text. One inside an odd
    /// letter goes to its start, or its end if `end`.
    fn back(&self, at: usize, end: bool) -> usize {
        let i = self.odd.partition_point(|(l, _)| l.start < at);
        let Some((l, t)) = i.checked_sub(1).map(|i| &self.odd[i]) else { return at };
        if at >= l.end {
            t.end + (at - l.end)
        } else if end {
            t.end
        } else {
            t.start
        }
    }

    /// Every place `query` is found, in order, none overlapping.
    pub fn find(&self, query: &str) -> Vec<Range<usize>> {
        let q = lower(query, |_, _| ());
        if q.is_empty() {
            return vec![];
        }
        let mut out: Vec<Range<usize>> = vec![];
        for (i, _) in self.lower.match_indices(&q) {
            let r = self.back(i, false)..self.back(i + q.len(), true);
            if out.last().is_none_or(|l| l.end <= r.start) {
                out.push(r);
            }
        }
        out
    }
}

/// The text of a sanitised message read off its HTML, with no layout and
/// nothing loaded: with its quoted history folded away, and whole. It is close
/// to what will be seen, not the same: text the sender hid is in it.
pub fn unopened_text(s: &Sanitized) -> (String, String) {
    let whole = SimplifiedDoc::from_html(&s.html).text();
    let folded = if s.has_quotes { SimplifiedDoc::from_html(&s.html_collapsed).text() } else { whole.clone() };
    (folded, whole)
}
