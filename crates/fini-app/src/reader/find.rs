//! Find in the open conversation (`fini.find`, REQ-SRC-13).
//!
//! What is searched is the text the reader shows. A message that is folded to
//! its line, or whose quoted history is, is searched in its HTML without
//! laying it out, which loads nothing; it is opened when a step reaches a
//! match in it. That text can hold words the sender hid, so a match may be gone
//! once the message is laid out: the step then goes on to the next one there is.
//! Drawing lives in `crate::views::reader::find`.

use super::state::{plain_paragraphs, shared, Card, ReaderState};
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_render::find::{unopened_text, Folded};
use fini_render::reader::Body;
use fini_render::sanitize::sanitize;
use fini_render::select::Rect;
use fini_render::thread::CardState;
use std::ops::Range;
use std::sync::Arc;

/// The match shown: the `nth` of card `card`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct At {
    card: usize,
    nth: usize,
    /// Its place in the card's text.
    range: Range<usize>,
}

/// One card's text and what was found in it.
#[derive(Default)]
struct CardText {
    /// The body the text was read from: (generation, opened, quotes open).
    read: Option<(u64, bool, bool)>,
    /// What the card shows, or would show if it was opened.
    shown: Folded,
    /// Of a card with quoted history folded away: its text without and with
    /// that history, before layout.
    quotes: Option<(Folded, Folded)>,
    hits: Arc<[Range<usize>]>,
    /// Matches in the folded history.
    hidden: usize,
    /// Where the matches near the screen are drawn (HTML bodies).
    places: Option<Places>,
}

struct Places {
    band: (f32, f32),
    rects: Arc<[(usize, Rect)]>,
}

impl CardText {
    fn total(&self) -> usize {
        self.hits.len() + self.hidden
    }

    fn search(&mut self, query: &str) {
        self.hits = self.shown.find(query).into();
        self.hidden = self.quotes.as_ref().map_or(0, |(without, with)| with.find(query).len().saturating_sub(without.find(query).len()));
        self.places = None;
    }
}

/// An open Find.
pub struct Find {
    pub thread: ThreadId,
    pub query: String,
    cards: Vec<CardText>,
    at: Option<At>,
    /// The query changed: go to a match of it once the cards are there.
    seek: bool,
    /// The match shown is to be scrolled into view when it is next drawn.
    bring: bool,
    /// A card typing opened to show a match. It is folded again if more
    /// typing moves on; a step keeps it.
    peeked: Option<usize>,
}

/// What to say about an open Find.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub query: String,
    /// The match shown, counted from 1.
    pub at: Option<usize>,
    pub total: usize,
    /// Messages of the conversation still on their way, and those that could
    /// not be fetched.
    pub waiting: usize,
    pub failed: usize,
}

impl Status {
    pub fn text(&self) -> String {
        let mut out = match (self.query.is_empty(), self.at, self.total) {
            (true, ..) => String::new(),
            (_, _, 0) => "No matches".into(),
            (_, Some(at), n) => format!("{at} of {n}"),
            (_, None, n) => format!("{n} matches"),
        };
        for (n, what) in [(self.waiting, "still loading"), (self.failed, "could not be loaded")] {
            if n > 0 {
                let sep = if out.is_empty() { "" } else { " · " };
                out.push_str(&format!("{sep}{n} message{} {what}", if n == 1 { "" } else { "s" }));
            }
        }
        out
    }
}

/// The text a card's open body shows.
fn shown_text(c: &mut Card) -> Option<String> {
    Some(match &mut c.body.as_mut()?.body {
        Body::Html(r) => r.visible_text(),
        Body::Simplified(d) => d.text(),
        Body::Plain(blocks) => join(plain_paragraphs(blocks)),
    })
}

/// A text body's paragraphs as one text: [`paragraph_at`] finds them again.
fn join(ps: Vec<(usize, String)>) -> String {
    ps.into_iter().map(|(_, p)| p).collect::<Vec<_>>().join("\n")
}

/// Read what card `c` shows, and what its folded history holds.
fn read(c: &mut Card, t: &mut CardText) {
    t.quotes = None;
    if let Some(text) = shown_text(c) {
        t.shown = Folded::new(text);
        let b = c.body.as_ref().expect("open");
        if !b.showing_plain && !b.quotes_expanded {
            if let Some(s) = b.sanitized().filter(|s| s.has_quotes) {
                let (without, with) = unopened_text(s);
                t.quotes = Some((Folded::new(without), Folded::new(with)));
            }
        }
        return;
    }
    let p = &c.parsed;
    if let Some(html) = p.html_bodies.first() {
        let s = sanitize(html);
        let (without, with) = unopened_text(&s);
        t.shown = Folded::new(without.clone());
        t.quotes = s.has_quotes.then(|| (Folded::new(without), Folded::new(with)));
    } else {
        let text = p.text_bodies.first().map(|b| join(plain_paragraphs(&fini_mime::text::blocks(fini_mime::text::paragraphs(&b.text, b.flowed, b.delsp)))));
        t.shown = Folded::new(text.unwrap_or_default());
    }
}

/// What a step came to in one card.
enum Land {
    At(usize),
    /// No match there after all.
    Nothing,
}

impl Find {
    fn new(thread: ThreadId) -> Self {
        Find { thread, query: String::new(), cards: vec![], at: None, seek: false, bring: false, peeked: None }
    }

    fn total(&self, card: usize) -> usize {
        self.cards.get(card).map_or(0, CardText::total)
    }

    /// The next match from `from` (a card, and a place in its matches that
    /// may be before the first or after the last), going round. True when it
    /// is in another card, or the same one come to again.
    fn next(&self, from: (usize, isize), forward: bool) -> Option<(usize, usize, bool)> {
        let n = self.cards.len();
        let (card, nth) = from;
        let to = if forward { nth + 1 } else { nth - 1 };
        if to >= 0 && (to as usize) < self.total(card) {
            return Some((card, to as usize, false));
        }
        (1..=n).map(|k| if forward { (card + k) % n } else { (card + n - k) % n }).find(|c| self.total(*c) > 0).map(|c| (c, if forward { 0 } else { self.total(c) - 1 }, true))
    }
}

impl ReaderState {
    /// Open Find on the conversation shown, or change what it looks for.
    pub fn find_open(&mut self, thread: ThreadId, query: Option<&str>) {
        // Find is in the messages, not in the source of one.
        self.raw = None;
        if self.find.as_ref().is_none_or(|f| f.thread != thread) {
            self.find = Some(Find::new(thread));
            // As opening them would: those that failed are asked for again.
            let missing: Vec<(AccountId, MessageId)> = self.cards.iter().filter(|c| c.missing).map(|c| (c.account.clone(), c.id.clone())).collect();
            missing.iter().for_each(|(a, m)| {
                super::want_body(a, m, true);
            });
        }
        let Some(f) = self.find.as_mut() else { return };
        if let Some(q) = query.filter(|q| *q != f.query) {
            f.query = q.to_string();
            f.cards.iter_mut().for_each(|c| c.search(q));
            f.seek = true;
        }
        self.find_settle();
    }

    /// Close Find. The reader stays where it is, with what was opened open.
    pub fn find_close(&mut self) {
        self.find = None;
    }

    /// The next match, or the one before.
    pub fn find_step(&mut self, forward: bool) {
        self.find_settle();
        let Some(mut f) = self.find.take().filter(|f| !f.cards.is_empty()) else { return };
        f.peeked = None;
        self.go(&mut f, forward);
        self.find = Some(f);
    }

    /// Bring Find up to date with the cards: read again what changed, and go
    /// to a match if the query is new. Called before each drawing.
    pub fn find_settle(&mut self) {
        let Some(mut f) = self.find.take() else { return };
        if self.thread.as_ref() == Some(&f.thread) && !self.cards.is_empty() {
            self.reread(&mut f);
            if std::mem::take(&mut f.seek) {
                self.seek(&mut f);
            }
        }
        self.find = Some(f);
    }

    fn reread(&mut self, f: &mut Find) {
        f.cards.resize_with(self.cards.len(), Default::default);
        for (i, (c, t)) in self.cards.iter_mut().zip(&mut f.cards).enumerate() {
            let now = (c.generation, c.body.is_some(), c.body.as_ref().is_some_and(|b| b.quotes_expanded));
            if t.read == Some(now) {
                continue;
            }
            t.read = Some(now);
            read(c, t);
            t.search(&f.query);
            // The match shown is the same one if it is still where it was.
            if let Some(at) = f.at.take_if(|at| at.card == i) {
                let nth = t.hits.iter().position(|r| *r == at.range).unwrap_or(at.nth.min(t.hits.len().saturating_sub(1)));
                f.at = t.hits.get(nth).map(|r| At { card: i, nth, range: r.clone() });
            }
        }
    }

    /// The query changed. Stay if the match shown still is one; else the
    /// first match there is to see, and only without any the first in a
    /// folded message.
    fn seek(&mut self, f: &mut Find) {
        let old = f.at.take();
        if let Some(o) = &old {
            if let Some(nth) = f.cards[o.card].hits.iter().position(|r| r.start == o.range.start) {
                return self.show_match(f, o.card, nth);
            }
        }
        if let Some(i) = f.peeked.take() {
            self.fold(i);
        }
        let open = (0..self.cards.len()).find(|i| self.is_open(*i) && !f.cards[*i].hits.is_empty());
        match open {
            Some(i) => self.show_match(f, i, 0),
            None => {
                let was: Vec<bool> = (0..self.cards.len()).map(|i| self.is_open(i)).collect();
                self.go(f, true);
                f.peeked = f.at.as_ref().map(|a| a.card).filter(|c| !was[*c]);
            }
        }
    }

    fn is_open(&self, i: usize) -> bool {
        self.cards.get(i).is_some_and(|c| c.state == CardState::Expanded && c.body.is_some())
    }

    fn fold(&mut self, i: usize) {
        if let Some(c) = self.cards.get_mut(i) {
            c.state = CardState::Collapsed;
        }
    }

    fn show_match(&mut self, f: &mut Find, card: usize, nth: usize) {
        f.at = f.cards[card].hits.get(nth).map(|r| At { card, nth, range: r.clone() });
        f.bring = f.at.is_some();
        self.focus = card;
    }

    /// Go to the next match there really is.
    fn go(&mut self, f: &mut Find, forward: bool) {
        let n = f.cards.len();
        let mut from = match (&f.at, forward) {
            (Some(a), _) => (a.card, a.nth as isize),
            (None, true) => (n - 1, f.total(n - 1) as isize),
            (None, false) => (0, 0),
        };
        // Each card that has nothing after all is read for good on the way,
        // so this ends; the bound is only a guard.
        for _ in 0..=2 * n + 2 {
            let Some((card, nth, entered)) = f.next(from, forward) else { break };
            match self.land(f, card, nth, entered, forward) {
                Land::At(nth) => return self.show_match(f, card, nth),
                Land::Nothing => from = (card, if forward { f.total(card) as isize } else { 0 }),
            }
        }
        f.at = None;
    }

    /// Show match `nth` of card `card`: open the message, and its quoted
    /// history if the match is in that.
    fn land(&mut self, f: &mut Find, card: usize, nth: usize, entered: bool, forward: bool) -> Land {
        let (was_open, focus) = (self.is_open(card), self.focus);
        if !was_open {
            self.expand(card, self.dark.unwrap_or(false));
            self.reread(f);
        }
        // Now that it is laid out there may be fewer.
        let total = f.total(card);
        let nth = match (entered, forward) {
            (true, true) => 0,
            (true, false) => total.saturating_sub(1),
            _ => nth,
        };
        let found = if nth < f.cards[card].hits.len() {
            Some(nth)
        } else if nth < total {
            self.open_quotes(f, card, forward)
        } else {
            None
        };
        if found.is_none() && !was_open {
            // Opened for nothing.
            self.fold(card);
            self.focus = focus;
        }
        found.map_or(Land::Nothing, Land::At)
    }

    /// Open card `card`'s quoted history and give the first match in it, or
    /// the last going back; going back, one before it if it has none.
    fn open_quotes(&mut self, f: &mut Find, card: usize, forward: bool) -> Option<usize> {
        let before = f.cards[card].shown.text.clone();
        self.expand_quotes(card);
        self.reread(f);
        let t = &f.cards[card];
        // What is new lies between what both start with and what both end with.
        let (a, b) = (before.as_bytes(), t.shown.text.as_bytes());
        let head = a.iter().zip(b).take_while(|(a, b)| a == b).count();
        let tail = a[head..].iter().rev().zip(b.iter().rev()).take_while(|(a, b)| a == b).count();
        let new = head..b.len() - tail;
        let inside = |r: &Range<usize>| r.end > new.start && r.start < new.end;
        if forward {
            t.hits.iter().position(inside)
        } else {
            t.hits.iter().rposition(inside).or(t.hits.len().checked_sub(1))
        }
    }

    /// What an open Find says.
    pub fn find_status(&self) -> Option<Status> {
        let f = self.find.as_ref()?;
        let sh = shared();
        let s = sh.borrow();
        let missing: Vec<bool> = self.cards.iter().filter(|c| c.missing).map(|c| s.remote.bodies.has_failed(&(c.account.clone(), c.id.clone()))).collect();
        let failed = missing.iter().filter(|f| **f).count();
        Some(Status {
            query: f.query.clone(),
            at: f.at.as_ref().map(|a| (0..a.card).map(|c| f.total(c)).sum::<usize>() + a.nth + 1),
            total: (0..f.cards.len()).map(|c| f.total(c)).sum(),
            waiting: missing.len() - failed,
            failed,
        })
    }

    /// Whether Find has something to step to.
    pub fn find_active(&self) -> bool {
        self.find.as_ref().is_some_and(|f| f.cards.iter().any(|c| c.total() > 0))
    }

    /// The matches of card `i`'s HTML body drawn between `y0` and `y1`
    /// logical px of it, each with whether it is the one shown.
    pub fn find_places(&mut self, i: usize, y0: f32, y1: f32) -> Vec<(bool, Rect)> {
        let Some(f) = self.find.as_mut() else { return vec![] };
        let Some(t) = f.cards.get_mut(i).filter(|t| !t.hits.is_empty()) else { return vec![] };
        if t.places.as_ref().is_none_or(|p| p.band.0 > y0.max(0.0) || p.band.1 < y1) {
            let Some(Body::Html(r)) = self.cards.get_mut(i).and_then(|c| c.body.as_mut()).map(|b| &mut b.body) else { return vec![] };
            // A screen more each way, so that scrolling asks now and then.
            let more = (y1 - y0).max(200.0);
            let band = ((y0 - more).max(0.0), y1 + more);
            t.places = Some(Places { band, rects: r.places(t.hits.clone(), band.0, band.1).into() });
        }
        let now = f.at.as_ref().filter(|a| a.card == i).map(|a| a.nth);
        t.places.iter().flat_map(|p| p.rects.iter()).filter(|(_, r)| r.y1 > y0 && r.y0 < y1).map(|(n, r)| (Some(*n) == now, *r)).collect()
    }

    /// The matches in paragraph `para` of card `i`'s text body, or in the
    /// whole of a simplified one (None), each with whether it is the one
    /// shown. `text` is the paragraph as it is drawn.
    pub fn find_in_text(&self, i: usize, para: Option<usize>, text: &str) -> Vec<(bool, Range<usize>)> {
        let Some((f, t)) = self.find.as_ref().and_then(|f| Some((f, f.cards.get(i)?))) else { return vec![] };
        let all = &t.shown.text;
        let from = match para {
            None => 0,
            Some(0) => 0,
            Some(n) => match all.match_indices('\n').nth(n - 1) {
                Some((at, _)) => at + 1,
                None => return vec![],
            },
        };
        if all.get(from..from + text.len()) != Some(text) {
            return vec![];
        }
        let now = f.at.as_ref().filter(|a| a.card == i).map(|a| a.nth);
        let own = from..from + text.len();
        let own2 = own.clone();
        t.hits.iter().enumerate().skip_while(|(_, r)| r.end <= own.start).take_while(|(_, r)| r.start < own2.end).map(|(n, r)| (Some(n) == now, r.start.max(own.start) - from..r.end.min(own.end) - from)).collect()
    }

    /// The match to scroll into view, if it is in card `i`'s HTML body: where
    /// it is drawn.
    pub fn find_to_bring(&mut self, i: usize) -> Option<Rect> {
        let f = self.find.as_mut().filter(|f| f.bring)?;
        let range = f.at.as_ref().filter(|a| a.card == i)?.range.clone();
        let Some(Body::Html(r)) = self.cards.get_mut(i)?.body.as_mut().map(|b| &mut b.body) else { return None };
        r.select_range(range)?.rects.first().copied()
    }

    /// Whether a match is waiting to be scrolled into view.
    pub fn find_bringing(&self) -> bool {
        self.find.as_ref().is_some_and(|f| f.bring)
    }

    /// The match shown was scrolled into view.
    pub fn find_brought(&mut self) {
        if let Some(f) = self.find.as_mut() {
            f.bring = false;
        }
    }

    /// The cards are about to be built again for the same conversation: what
    /// is open now, for [`ReaderState::find_resume`].
    pub(super) fn find_keep(&mut self, thread: Option<&ThreadId>) -> Option<(Find, Vec<Kept>)> {
        let f = self.find.take().filter(|f| Some(&f.thread) == thread)?;
        let kept = self
            .cards
            .iter()
            .enumerate()
            .map(|(i, c)| Kept { account: c.account.clone(), id: c.id.clone(), open: c.state == CardState::Expanded, quotes: c.body.as_ref().is_some_and(|b| b.quotes_expanded), at: f.at.clone().filter(|a| a.card == i), focus: self.focus == i })
            .collect();
        Some((f, kept))
    }

    /// The cards were built again: open what was open, and go back to the
    /// match shown.
    pub(super) fn find_resume(&mut self, (mut f, kept): (Find, Vec<Kept>)) {
        f.at = None;
        f.peeked = None;
        f.cards.clear();
        let focus = self.focus;
        let mut focused = None;
        for k in kept {
            let Some(i) = self.cards.iter().position(|c| c.id == k.id && c.account == k.account) else { continue };
            if k.open {
                self.expand(i, self.dark.unwrap_or(false));
                if k.quotes {
                    self.expand_quotes(i);
                }
            }
            if let Some(a) = k.at {
                f.at = Some(At { card: i, ..a });
                f.bring = true;
            }
            if k.focus {
                focused = Some(i);
            }
        }
        self.focus = focused.unwrap_or(focus);
        // Nothing was found yet: what arrived may have it.
        f.seek |= f.at.is_none();
        self.find = Some(f);
    }
}

/// How a card was left when the cards are built again.
pub(super) struct Kept {
    account: AccountId,
    id: MessageId,
    open: bool,
    quotes: bool,
    at: Option<At>,
    focus: bool,
}
