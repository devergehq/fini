//! Find in the open conversation (`fini.find`, REQ-SRC-13).
//!
//! What is searched is the text the reader shows. A message that is folded to
//! its line, or whose quoted history is, is searched in its HTML without
//! laying it out, which loads nothing; it is opened when a step reaches a
//! match in it. That text can hold words the sender hid, so a match may be gone
//! once the message is laid out: the step then goes on to the next one there is.
//!
//! Reading a long conversation takes longer than a frame may. Folded messages
//! are read in the background ([`Unread`]) and kept, open ones a few
//! milliseconds a frame; until all are read the count says so. A step that
//! comes to an unread message reads it there and then, typing waits for it.
//! Drawing lives in `crate::views::reader::find`.

use super::state::{plain_paragraphs, shared, Card, ReaderState};
use crate::integration::guard::caught_now;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_render::find::{unopened_text, Folded};
use fini_render::reader::Body;
use fini_render::sanitize::sanitize;
use fini_render::select::Rect;
use fini_render::thread::CardState;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// How long one frame may read open messages, and how long the background
/// reads before it hands over what it has.
const PER_FRAME: Duration = Duration::from_millis(6);
const PER_BATCH: Duration = Duration::from_millis(40);

/// The match shown: the `nth` of card `card`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct At {
    card: usize,
    nth: usize,
    /// Its place in the card's text.
    range: Range<usize>,
}

/// A message, and what its text is read from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    account: AccountId,
    id: MessageId,
    /// Of its HTML or text body.
    body: u64,
}

impl Key {
    fn of(c: &Card) -> Key {
        let mut h = std::hash::DefaultHasher::new();
        match (c.parsed.html_bodies.first(), c.parsed.text_bodies.first()) {
            (Some(b), _) => b.hash(&mut h),
            (None, b) => b.map(|b| (&b.text, b.flowed, b.delsp)).hash(&mut h),
        }
        Key { account: c.account.clone(), id: c.id.clone(), body: h.finish() }
    }
}

/// A message's text before layout.
pub struct Unopened {
    /// With its quoted history folded away.
    without: Folded,
    /// With that history, if it has any.
    with: Option<Folded>,
    /// Where reading it stopped, when it can't be read.
    failed: Option<String>,
}

/// What a message's text is read from, to read it elsewhere.
enum Source {
    Html(String),
    Text(String, bool, bool),
    Nothing,
}

impl Source {
    fn of(c: &Card) -> Source {
        match (c.parsed.html_bodies.first(), c.parsed.text_bodies.first()) {
            (Some(b), _) => Source::Html(b.clone()),
            (None, Some(b)) => Source::Text(b.text.clone(), b.flowed, b.delsp),
            (None, None) => Source::Nothing,
        }
    }

    fn read(self) -> Unopened {
        caught_now(|| self.text()).unwrap_or_else(|place| Unopened { without: Folded::default(), with: None, failed: Some(place) })
    }

    fn text(self) -> Unopened {
        match self {
            Source::Html(html) => {
                let s = sanitize(&html);
                let (without, with) = unopened_text(&s);
                Unopened { without: Folded::new(without), with: s.has_quotes.then(|| Folded::new(with)), failed: None }
            }
            Source::Text(text, flowed, delsp) => Unopened { without: Folded::new(join(&plain_paragraphs(&fini_mime::text::blocks(fini_mime::text::paragraphs(&text, flowed, delsp)))).0), with: None, failed: None },
            Source::Nothing => Unopened { without: Folded::default(), with: None, failed: None },
        }
    }
}

/// Folded messages to read in the background, for [`ReaderState::find_read`].
pub struct Unread {
    todo: std::vec::IntoIter<(Key, Source)>,
    /// Find is still open.
    open: Weak<()>,
}

/// What the background read.
pub struct Batch(Vec<(Key, Unopened)>);

impl Unread {
    /// Read some of them; None when all are read, or Find was closed.
    pub fn read_some(&mut self) -> Option<Batch> {
        let started = Instant::now();
        let mut out = vec![];
        while self.open.strong_count() > 0 && (out.is_empty() || started.elapsed() < PER_BATCH) {
            let Some((k, s)) = self.todo.next() else { break };
            out.push((k, s.read()));
        }
        (!out.is_empty() && self.open.strong_count() > 0).then_some(Batch(out))
    }
}

/// The body a text was read from: (generation, quotes open).
type Stamp = (u64, bool);

/// One card's text and what was found in it.
struct CardText {
    key: Key,
    unopened: Option<Arc<Unopened>>,
    /// The text of its laid-out body, if it has one, and which body that was.
    shown: Option<(Stamp, Folded)>,
    /// Where each paragraph of a text body starts in it.
    starts: Vec<usize>,
    /// Quoted history is folded away in its body.
    folds: bool,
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

    fn new(c: &Card) -> CardText {
        CardText { key: Key::of(c), unopened: None, shown: None, starts: vec![], folds: false, hits: Arc::new([]), hidden: 0, places: None }
    }

    /// Whether the text of card `c`'s body, if it is laid out, is read.
    fn body_read(&self, c: &Card) -> bool {
        c.body.is_none() || self.shown.as_ref().map(|(s, _)| *s) == stamp(c)
    }

    /// Whether its text before layout is needed, and not here.
    fn lacks_unopened(&self, c: &Card) -> bool {
        self.unopened.is_none() && (c.body.is_none() || (self.body_read(c) && self.folds))
    }

    fn ready(&self, c: &Card) -> bool {
        self.body_read(c) && !self.lacks_unopened(c)
    }

    /// Read the text of its laid-out body.
    fn read_body(&mut self, c: &mut Card, query: &str) {
        let Some(now) = stamp(c) else { return };
        self.starts = vec![];
        let b = c.body.as_mut().expect("a stamp is a body's");
        let text = match &mut b.body {
            Body::Html(r) => r.visible_text(),
            Body::Simplified(d) => d.text(),
            Body::Plain(blocks) => {
                let (text, starts) = join(&plain_paragraphs(blocks));
                self.starts = starts;
                text
            }
        };
        self.folds = !b.showing_plain && !b.quotes_expanded && b.sanitized().is_some_and(|s| s.has_quotes);
        self.shown = Some((now, Folded::new(text)));
        self.search(query);
    }

    /// The text its matches are places in.
    fn text(&self) -> Option<&Folded> {
        self.shown.as_ref().map(|(_, t)| t).or(self.unopened.as_ref().map(|u| &u.without))
    }

    fn search(&mut self, query: &str) {
        self.hits = self.text().map(|t| t.find(query)).unwrap_or_default().into();
        let quoted = self.unopened.as_ref().filter(|_| self.shown.is_none() || self.folds).and_then(|u| Some((&u.without, u.with.as_ref()?)));
        self.hidden = quoted.map_or(0, |(without, with)| with.find(query).len().saturating_sub(without.find(query).len()));
        self.places = None;
    }
}

fn stamp(c: &Card) -> Option<Stamp> {
    c.body.as_ref().map(|b| (c.generation, b.quotes_expanded))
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
    /// Texts before layout, kept when the cards are built again.
    texts: HashMap<Key, Arc<Unopened>>,
    /// Being read in the background.
    asked: HashSet<Key>,
    /// Dropped with Find: the background stops.
    open: Arc<()>,
    /// How many messages were read before layout, for tests.
    pub read: usize,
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
    /// Some messages are not read yet: `total` can still grow.
    pub counting: bool,
}

impl Status {
    pub fn text(&self) -> String {
        let mut out = match (self.query.is_empty(), self.at, self.total) {
            (true, ..) => String::new(),
            (_, _, 0) if self.counting => return "Counting…".into(),
            (_, _, 0) => "No matches".into(),
            (_, Some(at), n) => format!("{at} of {n}"),
            (_, None, n) => format!("{n} matches"),
        };
        if self.counting && !out.is_empty() {
            out.push_str(" · counting");
        }
        for (n, what) in [(self.waiting, "still loading"), (self.failed, "could not be loaded")] {
            if n > 0 {
                let sep = if out.is_empty() { "" } else { " · " };
                out.push_str(&format!("{sep}{n} message{} {what}", if n == 1 { "" } else { "s" }));
            }
        }
        out
    }
}

/// A text body's paragraphs as one text, and where each starts.
fn join(ps: &[(usize, String)]) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(ps.iter().map(|(_, p)| p.len() + 1).sum());
    let mut starts = Vec::with_capacity(ps.len());
    for (i, (_, p)) in ps.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        starts.push(out.len());
        out.push_str(p);
    }
    (out, starts)
}

/// What a step came to in one card.
enum Land {
    At(usize),
    /// No match there after all.
    Nothing,
}

impl Find {
    fn keep(&mut self, k: Key, u: Unopened) {
        self.read += 1;
        self.texts.insert(k, Arc::new(u));
    }

    fn new(thread: ThreadId) -> Self {
        Find { thread, query: String::new(), cards: vec![], at: None, seek: false, bring: false, peeked: None, texts: HashMap::new(), asked: HashSet::new(), open: Arc::new(()), read: 0 }
    }

    fn total(&self, card: usize) -> usize {
        self.cards.get(card).map_or(0, CardText::total)
    }

}

/// Where a search for the next match got to.
enum Next {
    /// The match, and whether it is in another card, or in the same one come
    /// to again.
    At(usize, usize, bool),
    /// Card this has to be read first.
    Unread,
    None,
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
    }

    /// Close Find. The reader stays where it is, with what was opened open.
    pub fn find_close(&mut self) {
        self.find = None;
    }

    /// The next match, or the one before.
    pub fn find_step(&mut self, forward: bool) {
        self.find_settle();
        let Some(mut f) = self.find.take() else { return };
        if !f.cards.is_empty() && !f.query.is_empty() {
            f.peeked = None;
            f.seek = false;
            self.go(&mut f, forward, false);
        }
        self.find = Some(f);
    }

    /// Bring Find up to date with the cards: read what there is time for, and
    /// go to a match if the query is new. Called before each drawing.
    pub fn find_settle(&mut self) {
        let Some(mut f) = self.find.take() else { return };
        if self.thread.as_ref() == Some(&f.thread) && !self.cards.is_empty() {
            self.reread(&mut f);
            if f.seek {
                f.seek = !self.seek(&mut f);
            }
        }
        self.find = Some(f);
    }

    /// Whether open messages are left to read: draw once more for them.
    pub fn find_has_more(&self) -> bool {
        self.find.as_ref().is_some_and(|f| f.cards.iter().zip(&self.cards).any(|(t, c)| !t.body_read(c)))
    }

    /// The folded messages to read in the background, each handed out once.
    pub fn find_unread(&mut self) -> Option<Unread> {
        let f = self.find.as_mut()?;
        let mut todo = vec![];
        for (t, c) in f.cards.iter().zip(&self.cards) {
            if t.lacks_unopened(c) && f.asked.insert(t.key.clone()) {
                todo.push((t.key.clone(), Source::of(c)));
            }
        }
        (!todo.is_empty()).then(|| Unread { todo: todo.into_iter(), open: Arc::downgrade(&f.open) })
    }

    /// The background read these.
    pub fn find_read(&mut self, Batch(read): Batch) {
        let Some(f) = self.find.as_mut() else { return };
        for (k, u) in read {
            // Not if a step read it meanwhile, or this is another Find by now.
            if f.asked.remove(&k) {
                if let (Some(place), Some(c)) = (&u.failed, self.cards.iter_mut().find(|c| c.account == k.account && c.id == k.id && !c.broken)) {
                    c.give_up(place, self.dark.unwrap_or(false));
                }
                f.keep(k, u);
            }
        }
    }

    fn reread(&mut self, f: &mut Find) {
        if f.cards.len() != self.cards.len() {
            f.cards = self.cards.iter().map(CardText::new).collect();
        }
        for t in f.cards.iter_mut().filter(|t| t.unopened.is_none()) {
            if let Some(u) = f.texts.get(&t.key) {
                t.unopened = Some(u.clone());
                t.search(&f.query);
            }
        }
        // The one with the match shown first, so that it is always right.
        let first = f.at.as_ref().map_or(self.focus, |a| a.card);
        let started = Instant::now();
        for i in std::iter::once(first).chain((0..self.cards.len()).filter(|i| *i != first)) {
            if !self.cards.get(i).is_none_or(|c| f.cards[i].body_read(c)) {
                self.read_body(f, i);
                if started.elapsed() >= PER_FRAME {
                    break;
                }
            }
        }
    }

    fn read_body(&mut self, f: &mut Find, i: usize) {
        let t = &mut f.cards[i];
        t.read_body(&mut self.cards[i], &f.query);
        // The match shown is the same one if it is still where it was.
        if let Some(at) = f.at.take_if(|at| at.card == i) {
            let nth = t.hits.iter().position(|r| *r == at.range).unwrap_or(at.nth.min(t.hits.len().saturating_sub(1)));
            f.at = t.hits.get(nth).map(|r| At { card: i, nth, range: r.clone() });
        }
    }

    /// Read card `i` now, whatever it takes.
    fn read_now(&mut self, f: &mut Find, i: usize) {
        if !f.cards[i].body_read(&self.cards[i]) {
            self.read_body(f, i);
        }
        if f.cards[i].lacks_unopened(&self.cards[i]) {
            let k = f.cards[i].key.clone();
            if !f.texts.contains_key(&k) {
                f.asked.remove(&k);
                let u = Source::of(&self.cards[i]).read();
                if let Some(place) = u.failed.as_ref().filter(|_| !self.cards[i].broken) {
                    self.cards[i].give_up(place, self.dark.unwrap_or(false));
                }
                f.keep(k.clone(), u);
            }
            f.cards[i].unopened = f.texts.get(&k).cloned();
            f.cards[i].search(&f.query);
        }
    }

    /// The next match from `from` (a card, and a place in its matches that may
    /// be before the first or after the last), going round. `wait` stops at a
    /// message that is not read; else it is read.
    fn next(&mut self, f: &mut Find, from: (usize, isize), forward: bool, wait: bool) -> Next {
        let n = self.cards.len();
        let (card, nth) = from;
        let to = if forward { nth + 1 } else { nth - 1 };
        if to >= 0 && (to as usize) < f.total(card) {
            return Next::At(card, to as usize, false);
        }
        for k in 1..=n {
            let c = if forward { (card + k) % n } else { (card + n - k) % n };
            if !f.cards[c].ready(&self.cards[c]) {
                if wait {
                    return Next::Unread;
                }
                self.read_now(f, c);
            }
            if f.total(c) > 0 {
                return Next::At(c, if forward { 0 } else { f.total(c) - 1 }, true);
            }
        }
        Next::None
    }

    /// The query changed. Stay if the match shown still is one; else the
    /// first match there is to see, and only without any the first in a
    /// folded message. False if a message has to be read first.
    fn seek(&mut self, f: &mut Find) -> bool {
        let old = f.at.take();
        if let Some(o) = &old {
            if let Some(nth) = f.cards[o.card].hits.iter().position(|r| r.start == o.range.start) {
                self.show_match(f, o.card, nth);
                return true;
            }
        }
        if let Some(i) = f.peeked.take() {
            self.fold(i);
        }
        if f.query.is_empty() {
            return true;
        }
        for i in (0..self.cards.len()).filter(|i| self.is_open(*i)).collect::<Vec<_>>() {
            if !f.cards[i].body_read(&self.cards[i]) {
                return false;
            }
            if !f.cards[i].hits.is_empty() {
                self.show_match(f, i, 0);
                return true;
            }
        }
        let was: Vec<bool> = (0..self.cards.len()).map(|i| self.is_open(i)).collect();
        let done = self.go(f, true, true);
        f.peeked = f.at.as_ref().map(|a| a.card).filter(|c| !was[*c]);
        done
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

    /// Go to the next match there really is. False if `wait` and a message has
    /// to be read first.
    fn go(&mut self, f: &mut Find, forward: bool, wait: bool) -> bool {
        let n = f.cards.len();
        let mut from = match (&f.at, forward) {
            (Some(a), _) => (a.card, a.nth as isize),
            (None, true) => (n - 1, f.total(n - 1) as isize),
            (None, false) => (0, 0),
        };
        // Each card that has nothing after all is read for good on the way,
        // so this ends; the bound is only a guard.
        for _ in 0..=2 * n + 2 {
            let (card, nth, entered) = match self.next(f, from, forward, wait) {
                Next::At(card, nth, entered) => (card, nth, entered),
                Next::Unread => return false,
                Next::None => break,
            };
            match self.land(f, card, nth, entered, forward) {
                Land::At(nth) => {
                    self.show_match(f, card, nth);
                    return true;
                }
                Land::Nothing => from = (card, if forward { f.total(card) as isize } else { 0 }),
            }
        }
        f.at = None;
        true
    }

    /// Show match `nth` of card `card`: open the message, and its quoted
    /// history if the match is in that.
    fn land(&mut self, f: &mut Find, card: usize, nth: usize, entered: bool, forward: bool) -> Land {
        let (was_open, focus) = (self.is_open(card), self.focus);
        if !was_open {
            self.expand(card, self.dark.unwrap_or(false));
        }
        self.read_now(f, card);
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
        let before = f.cards[card].text().map(|t| t.text.clone()).unwrap_or_default();
        self.expand_quotes(card);
        self.read_now(f, card);
        let t = &f.cards[card];
        // What is new lies between what both start with and what both end with.
        let (a, b) = (before.as_bytes(), t.text().map_or(&[][..], |t| t.text.as_bytes()));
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
            failed: failed + self.broken(),
            counting: f.cards.len() != self.cards.len() || f.cards.iter().zip(&self.cards).any(|(t, c)| !t.ready(c)),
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
        // One not read since it was laid out again has moved.
        let Some(t) = f.cards.get_mut(i).filter(|t| !t.hits.is_empty() && self.cards.get(i).is_some_and(|c| t.body_read(c))) else { return vec![] };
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
        let Some(all) = t.shown.as_ref().map(|(_, t)| &t.text).filter(|_| !t.hits.is_empty()) else { return vec![] };
        let Some(from) = para.map_or(Some(0), |n| t.starts.get(n).copied()) else { return vec![] };
        if all.get(from..from + text.len()) != Some(text) {
            return vec![];
        }
        let now = f.at.as_ref().filter(|a| a.card == i).map(|a| a.nth);
        let own = from..from + text.len();
        let first = t.hits.partition_point(|r| r.end <= own.start);
        t.hits[first..].iter().take_while(|r| r.start < own.end).zip(first..).map(|(r, n)| (Some(n) == now, r.start.max(own.start) - from..r.end.min(own.end) - from)).collect()
    }

    /// The match to scroll into view, if it is in card `i`'s HTML body: where
    /// it is drawn.
    pub fn find_to_bring(&mut self, i: usize) -> Option<Rect> {
        let f = self.find.as_mut().filter(|f| f.bring)?;
        let a = f.at.as_ref().filter(|a| a.card == i)?;
        let c = self.cards.get_mut(i).filter(|c| f.cards.get(i).is_some_and(|t| t.body_read(c)))?;
        let Some(Body::Html(r)) = c.body.as_mut().map(|b| &mut b.body) else { return None };
        // Asked once: a match drawn nowhere must not scroll the reader later.
        f.bring = false;
        r.select_range(a.range.clone())?.rects.first().copied()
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
