//! Find in the open conversation, drawn (REQ-SRC-13): the tint on each match
//! and the scroll that brings one into view. Everything about how Find looks
//! is in this file; what it finds is `crate::reader::find`.

use crate::reader::state::ReaderState;
use crate::theme::Theme;
use gpui::prelude::*;
use crate::views::main::MainView;
use gpui::{canvas, div, fill, point, px, size, AnyElement, App, Bounds, Context, HighlightStyle, Hsla, Pixels, StyledText, Window};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

/// A match is brought to this part of the way down the pane.
const REST_AT: f32 = 0.3;
/// A match nearer to the pane's edge than this is not in view.
const EDGE: f32 = 24.0;

/// The tint of a match, see-through so the text under it can be read; the one
/// shown is stronger.
fn tint(t: &Theme, now: bool) -> Hsla {
    t.hsla("warning.text").opacity(if now { 0.6 } else { 0.25 })
}

/// Read what is left to read, after this frame: open messages in the frames to
/// come, folded ones in the background.
pub fn read_on(state: &Rc<RefCell<ReaderState>>, s: &mut ReaderState, cx: &mut Context<MainView>) {
    if s.find_has_more() {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }
    let Some(mut unread) = s.find_unread() else { return };
    let state = state.clone();
    cx.spawn(async move |this, cx| loop {
        let (left, read) = cx
            .background_executor()
            .spawn(async move {
                let read = unread.read_some();
                (unread, read)
            })
            .await;
        unread = left;
        let Some(read) = read else { return };
        state.borrow_mut().find_read(read);
        if this.update(cx, |_, cx| cx.notify()).is_err() {
            return;
        }
    })
    .detach();
}

/// A layer over card `i`'s HTML body: its matches on screen, and the scroll to
/// the one to show. The picture under it is not painted again.
pub fn layer(state: &Rc<RefCell<ReaderState>>, i: usize, zoom: f32, sideways: bool, t: &Theme) -> AnyElement {
    let (bring, draw) = (state.clone(), state.clone());
    let (other, now) = (tint(t, false), tint(t, true));
    canvas(
            move |b, window, cx| {
                let at = bring.borrow_mut().find_to_bring(i);
                if let Some(r) = at {
                    let place = Bounds::new(point(b.origin.x + px(r.x0 * zoom), b.origin.y + px(r.y0 * zoom)), size(px((r.x1 - r.x0) * zoom), px((r.y1 - r.y0) * zoom)));
                    let x = sideways.then(|| bring.borrow().cards[i].scroll_x.clone());
                    bring_into_view(&bring, place, x, window, cx);
                }
            },
            move |b, _, window, _| {
                let shown = b.intersect(&window.content_mask().bounds);
                if shown.size.height <= px(0.) || shown.size.width <= px(0.) {
                    return;
                }
                let y = |y: Pixels| f32::from(y - b.origin.y) / zoom;
                for (current, r) in draw.borrow_mut().find_places(i, y(shown.top()), y(shown.bottom())) {
                    let at = Bounds::new(point(b.origin.x + px(r.x0 * zoom), b.origin.y + px(r.y0 * zoom)), size(px((r.x1 - r.x0) * zoom), px((r.y1 - r.y0) * zoom)));
                    window.paint_quad(fill(at, if current { now } else { other }));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
}

/// Text of a plain or simplified body with its matches tinted; `hits` are
/// `ReaderState::find_in_text`'s.
pub fn text(state: &Rc<RefCell<ReaderState>>, bring: bool, t: &Theme, text: String, hits: Vec<(bool, Range<usize>)>, token: &str, font: &str) -> gpui::Div {
    let f = t.font(font);
    let current = hits.iter().find(|(now, _)| *now).map(|(_, r)| r.start).filter(|_| bring);
    let line = px(f.line);
    let styled = StyledText::new(text).with_highlights(hits.into_iter().map(|(now, r)| (r, HighlightStyle { background_color: Some(tint(t, now)), ..Default::default() })).collect::<Vec<_>>());
    let layout = styled.layout().clone();
    let mut d = div()
        .relative()
        .font_family(f.family)
        .font_weight(gpui::FontWeight(f.weight as f32))
        .text_size(px(f.size))
        .line_height(line)
        .text_color(t.hsla(token))
        .child(styled);
    if let Some(at) = current {
        let state = state.clone();
        d = d.child(
            canvas(
                move |_, window, cx| {
                    match layout.position_for_index(at) {
                        Some(p) => bring_into_view(&state, Bounds::new(p, size(px(1.), line)), None, window, cx),
                        None => state.borrow_mut().find_brought(),
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
    }
    d
}

/// Scroll the reader so that `place`, where the match shown is drawn now, is
/// in view; it stays put if it already is. `x` is a wide body's own scroll.
fn bring_into_view(state: &Rc<RefCell<ReaderState>>, place: Bounds<Pixels>, x: Option<gpui::ScrollHandle>, window: &mut Window, cx: &mut App) {
    let scroll = {
        let mut s = state.borrow_mut();
        s.find_brought();
        s.scroll.clone()
    };
    let pane = scroll.bounds();
    let mut moved = false;
    if place.top() < pane.top() + px(EDGE) || place.bottom() > pane.bottom() - px(EDGE) {
        let mut o = scroll.offset();
        // GPUI holds this to the end of the column once it has laid it out.
        o.y = (o.y + pane.top() + pane.size.height * REST_AT - place.top()).min(px(0.));
        moved |= o != scroll.offset();
        scroll.set_offset(o);
    }
    if let Some(x) = x {
        let col = x.bounds();
        if place.left() < col.left() || place.right() > col.right() {
            let mut o = x.offset();
            o.x = (o.x + col.left() + col.size.width * REST_AT - place.left()).min(px(0.));
            moved |= o != x.offset();
            x.set_offset(o);
        }
    }
    if moved {
        window.defer(cx, |window, _| window.refresh());
    }
}
