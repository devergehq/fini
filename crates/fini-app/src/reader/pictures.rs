//! Remote pictures arriving in the messages on screen (REQ-RDR-39).
//! `fini_render::pictures` downloads them; this takes them in a group at a
//! time and keeps the text being read where it is.

use super::state::{Card, ReaderState};
use fini_core::ids::{AccountId, MessageId};
use fini_render::pictures::Pictures;
use fini_render::reader::Body;
use gpui::px;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often a message that waits for pictures looks for them.
pub const LOOK: Duration = Duration::from_millis(50);

/// The time between the first two groups taken in; it doubles up to
/// [`LONGEST`], so sixty pictures are not sixty layouts.
const GROUP: Duration = Duration::from_millis(200);
const LONGEST: Duration = Duration::from_secs(1);

type Key = (AccountId, MessageId);

/// The pictures of the messages shown last, so that going back to one does
/// not download them again. In memory only.
#[derive(Default)]
pub struct Recent(Vec<(Key, Arc<Pictures>)>);

/// Messages, and bytes over all of them, that [`Recent`] keeps.
const RECENT: usize = 5;
const RECENT_BYTES: usize = 50 << 20;

impl Recent {
    /// These messages are no longer shown.
    pub fn leave(&mut self, left: impl Iterator<Item = (Key, Arc<Pictures>)>) {
        self.0.extend(left.filter(|(_, p)| p.bytes() > 0));
        let mut bytes = 0;
        let fit = self.0.iter().rev().take(RECENT).take_while(|(_, p)| {
            bytes += p.bytes();
            bytes <= RECENT_BYTES
        });
        let n = fit.count();
        self.0.drain(..self.0.len() - n);
    }

    /// This message is shown again.
    pub fn back(&mut self, key: &Key) -> Option<(Key, Arc<Pictures>)> {
        let i = self.0.iter().rposition(|(k, _)| k == key)?;
        let found = self.0.remove(i);
        found.1.again();
        Some(found)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Let go of every picture downloaded for `account`, or for all of them: the
/// choice of what may load changed, or the account is gone. An open message
/// asks again for what it may still load.
pub fn forget(account: Option<&AccountId>) {
    let of = |a: &AccountId| account.is_none_or(|x| x == a);
    let sh = super::shared();
    let mut s = sh.borrow_mut();
    s.recent.0.retain(|((a, _), _)| !of(a));
    let (fetcher, loader, limits) = (s.fetcher.clone(), s.loader.clone(), s.limits);
    drop(s);
    for st in super::states() {
        for c in st.borrow_mut().cards.iter_mut().filter(|c| of(&c.account)) {
            c.pictures.stop();
            c.pictures = Pictures::new(fetcher.clone(), &loader, limits);
            c.taken = Taken::default();
        }
    }
}

/// Where a card's body was last drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drawn {
    /// Its top edge, in the window's logical px.
    pub top: f32,
    /// Logical px drawn per laid-out px.
    pub zoom: f32,
}

/// The pictures taken in so far.
#[derive(Debug, Default)]
pub struct Taken {
    pub(super) landed: u64,
    /// The last group, and the time until the next one.
    last: Option<(Instant, Duration)>,
}

impl Card {
    fn due(&self, now: Instant) -> bool {
        let new = self.is_html() && self.pictures.landed() > self.taken.landed;
        new && self.taken.last.is_none_or(|(at, wait)| now.duration_since(at) >= wait || !self.pictures.loading())
    }

    fn waits(&self) -> bool {
        self.is_html() && (self.pictures.loading() || self.pictures.landed() > self.taken.landed)
    }

    fn drawn_height(&self, zoom: f32) -> f32 {
        match self.body.as_ref().map(|b| &b.body) {
            Some(Body::Html(r)) => r.height() * zoom,
            _ => 0.0,
        }
    }

    /// The zoom the view draws the body at now, given the last one: a wide
    /// picture can make the email wider than its column, and it is shrunk.
    fn zoom_now(&self, was: f32, wide: Option<u32>) -> f32 {
        let Some(b) = self.body.as_ref() else { return was };
        let Body::Html(r) = &b.body else { return was };
        match r.layout_width() {
            w if w == wide => was,
            Some(w) if w > b.width() && b.width() as f32 > super::state::MIN_BODY_WIDTH => b.width() as f32 / w as f32,
            _ => 1.0,
        }
    }
}

impl ReaderState {
    /// Whether a message shown here still waits for pictures.
    pub fn waits_for_pictures(&self) -> bool {
        self.cards.iter().any(Card::waits)
    }

    /// For tests: wait until nothing more is to come, so that what was asked
    /// for can be counted.
    #[doc(hidden)]
    pub fn downloads_done(&self) {
        let end = Instant::now() + Duration::from_secs(30);
        while self.cards.iter().any(|c| c.pictures.loading()) {
            assert!(Instant::now() < end, "pictures are still loading after 30 s");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Whether a group of them can be taken in now. Not while the mouse is
    /// held down on a message: the text would move under it.
    pub fn pictures_due(&self, now: Instant) -> bool {
        self.press.is_none() && self.cards.iter().any(|c| c.due(now))
    }

    /// Take in the pictures that landed, before the next frame is drawn. What
    /// is at the top edge of the column stays there: pictures above it push
    /// nothing on screen.
    pub fn take_pictures(&mut self, now: Instant) {
        if !self.pictures_due(now) {
            return;
        }
        let edge = f32::from(self.scroll.bounds().top());
        let dark = self.dark.unwrap_or(false);
        let (mut grown, mut scroll) = (0.0, 0.0);
        for i in 0..self.cards.len() {
            let c = &mut self.cards[i];
            if !c.due(now) {
                continue;
            }
            let wait = c.taken.last.map_or(GROUP, |(_, w)| (w * 2).min(LONGEST));
            // Read before the layout: what lands during it is the next group's.
            c.taken.landed = c.pictures.landed();
            c.taken.last = Some((now, wait));
            let drawn = c.drawn;
            let wide = match c.body.as_ref().map(|b| &b.body) {
                Some(Body::Html(r)) => r.layout_width(),
                _ => None,
            };
            let Some(Drawn { top, zoom }) = drawn else {
                c.change_body(dark, |b| b.take_pictures(0.0));
                c.invalidate();
                self.refind(i);
                continue;
            };
            let top = top + grown - scroll;
            let before = c.drawn_height(zoom);
            let above = edge - top;
            let line = (above / zoom).max(0.0);
            let at = c.change_body(dark, |b| b.take_pictures(line)).unwrap_or(line);
            let to = c.zoom_now(zoom, wide);
            let after = c.drawn_height(to);
            c.invalidate();
            grown += after - before;
            scroll += if above <= 0.0 {
                0.0
            } else if above >= before {
                after - before
            } else {
                at * to - line * zoom
            };
            self.refind(i);
        }
        if scroll.abs() >= 0.5 {
            let mut o = self.scroll.offset();
            o.y = (o.y - px(scroll)).min(px(0.));
            self.scroll.set_offset(o);
        }
    }
}
