//! Selecting text in the message bodies of the reader (REQ-RDR-37, D184).
//!
//! `fini_render::select` finds the text; this keeps the press in progress and
//! what is selected, and says when ⌘C and ⌘A are the reader's.

use super::state::ReaderState;
use super::ReaderArea;
use crate::keymap::Contexts;
use crate::state::layout::Mode;
use crate::views::main::model::WindowModel;
use fini_render::reader::Body;
use fini_render::render::{Selected, RenderedBody};
use fini_render::select::{Rect, SelectBy};
use std::ops::Range;
use std::rc::Rc;

/// How far the mouse may wander, in logical px, and still be a click.
const SLOP: f32 = 3.0;

/// Text selected in one card's HTML body.
#[derive(Clone)]
pub struct HtmlSelection {
    pub card: usize,
    pub range: Range<usize>,
    /// Where it is drawn, in the body's logical px.
    pub rects: Rc<Vec<Rect>>,
}

/// A mouse button held down on an HTML body.
#[derive(Clone, Copy)]
pub struct Press {
    pub card: usize,
    pub by: SelectBy,
    pub from: (f32, f32),
    /// It has moved far enough to be a drag.
    pub dragged: bool,
}

impl ReaderArea {
    /// Whether the messages of this reader are on screen with nothing over
    /// them, so their text can be selected and copied.
    pub fn text_showing(&self, w: &WindowModel) -> bool {
        // One pane at a time, and the list is showing.
        let hidden = w.mode() == Mode::Stacked && !w.stacked_open;
        let s = self.state.borrow();
        w.overlay.is_none() && w.dialog.is_none() && !hidden && s.raw.is_none() && !s.cards.is_empty()
    }

    /// The text ⌘C and Edit › Copy copy, when that is the reader's to do:
    /// not while a text field or the attachment strip has the keys, unless
    /// the last press was on a message.
    pub fn text_to_copy(&self, w: &WindowModel) -> Option<String> {
        if !self.text_showing(w) {
            return None;
        }
        let ctx = w.context();
        let s = self.state.borrow();
        let ours = s.keys || (!Contexts::get().in_text(&ctx) && ctx != "AttachmentStrip");
        s.selection.clone().filter(|_| ours)
    }
}

impl ReaderState {
    fn html(&mut self, card: usize) -> Option<&mut Box<dyn RenderedBody>> {
        match self.cards.get_mut(card)?.body.as_mut().map(|b| &mut b.body) {
            Some(Body::Html(r)) => Some(r),
            _ => None,
        }
    }

    fn hold(&mut self, card: usize, s: Option<Selected>) -> bool {
        let had = self.html_selection.take();
        let same = matches!((&had, &s), (Some(h), Some(s)) if h.card == card && h.range == s.range);
        if same {
            self.html_selection = had;
            return false;
        }
        let changed = had.is_some() || s.is_some();
        self.clear_selection();
        if let Some(s) = s {
            self.selection = self.html(card).map(|b| b.copy(s.range.clone()));
            self.html_selection = Some(HtmlSelection { card, range: s.range, rects: Rc::new(s.rects) });
        }
        changed
    }

    /// Nothing is selected in this reader.
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.html_selection = None;
    }

    /// The selected text, for a reply's quote (REQ-CMP-21); it is let go.
    pub fn take_selection(&mut self) -> Option<String> {
        self.html_selection = None;
        self.selection.take()
    }

    /// Mouse down on card `card`'s HTML body: one click starts a drag, two
    /// select the word there, three the paragraph.
    pub fn press_body(&mut self, card: usize, at: (f32, f32), clicks: usize) {
        self.focus = card;
        self.keys = true;
        let by = match clicks {
            0 | 1 => SelectBy::Char,
            2 => SelectBy::Word,
            _ => SelectBy::Paragraph,
        };
        self.press = Some(Press { card, by, from: at, dragged: false });
        if by == SelectBy::Char {
            self.clear_selection();
        } else {
            let s = self.html(card).and_then(|b| b.select(by, at, at));
            self.hold(card, s);
        }
    }

    /// The mouse moved with the button down, to a point of the pressed body
    /// (which may be outside it). True when the selection changed.
    pub fn drag_body(&mut self, card: usize, to: (f32, f32), zoom: f32) -> bool {
        let Some(p) = self.press.filter(|p| p.card == card) else { return false };
        let dragged = p.dragged || (to.0 - p.from.0).hypot(to.1 - p.from.1) * zoom > SLOP;
        if !dragged {
            return false;
        }
        self.press = Some(Press { dragged, ..p });
        let s = self.html(card).and_then(|b| b.select(p.by, p.from, to));
        self.hold(card, s)
    }

    /// The button came up. The point of a plain click, which may be on a
    /// link; None after a drag or a double click.
    pub fn release_body(&mut self, card: usize) -> Option<(f32, f32)> {
        let p = self.press.filter(|p| p.card == card)?;
        self.press = None;
        (p.by == SelectBy::Char && !p.dragged).then_some(p.from)
    }

    /// ⌘A: the text of the message being read, the focused card.
    pub fn select_message(&mut self) {
        let card = self.focus;
        if self.cards.get(card).is_some_and(|c| c.is_html()) {
            let s = self.html(card).and_then(|b| b.select_all());
            self.hold(card, s);
        } else {
            self.clear_selection();
            let n = self.paragraphs(card).len();
            if n > 0 {
                self.select_paragraphs(card, 0..=n - 1);
            }
        }
    }

    /// Card `card`'s body was laid out or rendered again: draw its selection
    /// where the text is now, or let it go if the text is no longer the same.
    pub(super) fn refind(&mut self, card: usize) {
        if self.press.is_some_and(|p| p.card == card) {
            self.press = None;
        }
        let Some(old) = self.html_selection.take_if(|h| h.card == card) else { return };
        let text = self.selection.take();
        let found = self.html(card).and_then(|b| {
            let s = b.select_range(old.range)?;
            (Some(b.copy(s.range.clone())) == text).then_some(s)
        });
        self.hold(card, found);
    }
}
