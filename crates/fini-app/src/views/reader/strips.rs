//! An HTML body drawn as strips of rows (REQ-RDR-38, D185): only those on
//! screen are painted, when they are first drawn, and those far from it are
//! let go. How long an email is changes neither how fast it opens nor how
//! much memory its picture takes.

use crate::reader::state::ReaderState;
use fini_render::render::PAINT_ROWS;
use gpui::prelude::*;
use gpui::{canvas, point, px, size, AnyElement, Bounds, Corners};
use std::cell::RefCell;
use std::rc::Rc;

/// Strips kept above and below those on screen, for scrolling back and forth.
pub const NEAR: u32 = 2;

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
                let first = row(shown.top()) as u32 / PAINT_ROWS;
                first..(row(shown.bottom()).ceil() as u32).min(rows).div_ceil(PAINT_ROWS).max(first)
            } else {
                0..0
            };
            for n in on_screen.clone() {
                let Some(image) = state.borrow_mut().strip(i, n) else { continue };
                let (y0, y1) = (n * PAINT_ROWS, ((n + 1) * PAINT_ROWS).min(rows));
                let at = Bounds::new(point(b.origin.x, b.origin.y + px(y0 as f32 / per_pt)), size(b.size.width, px((y1 - y0) as f32 / per_pt)));
                let _ = window.paint_image(at, at, Corners::default(), image, 0, false);
            }
            let near = if on_screen.is_empty() { 0..0 } else { on_screen.start.saturating_sub(NEAR)..on_screen.end + NEAR };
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
