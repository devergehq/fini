//! An HTML body drawn as strips of rows (REQ-RDR-38, D186): only those on
//! screen are painted, when they are first drawn, and those far from it are
//! let go. How long an email is changes neither how fast it opens nor how
//! much memory its picture takes.

use crate::reader::pictures::Drawn;
use crate::reader::state::ReaderState;
use gpui::prelude::*;
use gpui::{canvas, point, px, AnyElement, Bounds, Corners};
use std::cell::RefCell;
use std::rc::Rc;

/// Rows of device px in a strip: painted in a few ms, so that scrolling onto
/// a new one stays inside a frame.
pub const STRIP_ROWS: u32 = 256;

/// Strips kept above and below those on screen, about a screen in all, for
/// scrolling back and forth.
pub const NEAR: u32 = 8;

/// The picture of card `i`'s body, `rows` device px tall, with `per_pt` of
/// them to a pt on screen.
pub fn layer(state: &Rc<RefCell<ReaderState>>, i: usize, rows: u32, per_pt: f32) -> AnyElement {
    let state = state.clone();
    canvas(
        |_, _, _| (),
        move |b, _, window, cx| {
            let shown = b.intersect(&window.content_mask().bounds);
            let on_screen = if shown.size.width > px(0.) && shown.size.height > px(0.) {
                let row = |y: gpui::Pixels| (f32::from(y - b.origin.y) * per_pt).max(0.0);
                let first = row(shown.top()) as u32 / STRIP_ROWS;
                first..(row(shown.bottom()).ceil() as u32).min(rows).div_ceil(STRIP_ROWS).max(first)
            } else {
                0..0
            };
            // A row's place on screen, on a whole device px, so that a strip
            // ends exactly where the next one starts.
            let dpr = window.scale_factor();
            let edge = |r: u32| px(((f32::from(b.origin.y) + r as f32 / per_pt) * dpr).round() / dpr);
            for n in on_screen.clone() {
                let Some(image) = state.borrow_mut().strip(i, n) else { continue };
                let y0 = n.saturating_mul(STRIP_ROWS);
                let y1 = y0.saturating_add(STRIP_ROWS).min(rows);
                let at = Bounds::from_corners(point(b.left(), edge(y0)), point(b.right(), edge(y1)));
                let _ = window.paint_image(at, at, Corners::default(), image, 0, false);
            }
            let old = {
                let zoom = crate::reader::shared().borrow().scale.max(0.01) / per_pt;
                let mut s = state.borrow_mut();
                s.cards.get_mut(i).map(|c| {
                    c.drawn = Some(Drawn { top: f32::from(b.origin.y), zoom });
                    std::mem::take(&mut c.old_strips)
                })
            };
            for image in old.into_iter().flatten() {
                cx.drop_image(image, Some(window));
            }
            let near = if on_screen.is_empty() { 0..0 } else { on_screen.start.saturating_sub(NEAR)..on_screen.end.saturating_add(NEAR) };
            for image in state.borrow_mut().keep_strips(i, near) {
                cx.drop_image(image, Some(window));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}
