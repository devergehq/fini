//! The selection drawn over an HTML body, and the drag that makes it
//! (REQ-RDR-37, D184).

use crate::reader::state::ReaderState;
use crate::theme::{AccentRole, Theme};
use crate::views::main::MainView;
use gpui::prelude::*;
use gpui::{canvas, fill, point, px, size, AnyElement, App, Bounds, Context, DispatchPhase, Entity, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Window};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A window point in a body's own logical px.
pub fn to_body(b: Bounds<Pixels>, p: Point<Pixels>, zoom: f32) -> (f32, f32) {
    (f32::from(p.x - b.origin.x) / zoom, f32::from(p.y - b.origin.y) / zoom)
}

/// Any press gives ⌘C and ⌘A back to the rest of the window; one on a message
/// body then takes them (`ReaderState::keys`). When the button comes up, Edit ›
/// Copy is enabled or not for what is selected now.
pub fn press_elsewhere(state: Rc<RefCell<ReaderState>>, view: Entity<MainView>) -> impl FnOnce(Bounds<Pixels>, (), &mut Window, &mut App) {
    move |_, _, window, _| {
        window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
            if phase == DispatchPhase::Capture {
                state.borrow_mut().keys = false;
            }
        });
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                let view = view.clone();
                cx.defer(move |cx| view.update(cx, |v, cx| crate::app::refresh_menus(cx, &v.model)));
            }
        });
    }
}

/// A layer the size of the body, over its image: it keeps the body's bounds
/// for the mouse, tints the selected text, and follows a drag wherever the
/// mouse goes. The image is never painted again.
pub fn layer(state: &Rc<RefCell<ReaderState>>, s: &ReaderState, i: usize, zoom: f32, bounds: Rc<Cell<Bounds<Pixels>>>, t: &Theme, cx: &mut Context<MainView>) -> AnyElement {
    let rects = s.html_selection.as_ref().filter(|h| h.card == i).map(|h| h.rects.clone());
    let colour = t.accent_hsla(AccentRole::SelectedText);
    let (view, state) = (cx.entity(), state.clone());
    canvas(
        move |b, _, _| bounds.set(b),
        move |b, _, window, _| {
            let shown = window.content_mask().bounds;
            for r in rects.iter().flat_map(|r| r.iter()) {
                let at = Bounds::new(point(b.origin.x + px(r.x0 * zoom), b.origin.y + px(r.y0 * zoom)), size(px((r.x1 - r.x0) * zoom), px((r.y1 - r.y0) * zoom)));
                // A long mail's selection has thousands of lines; draw the ones on screen.
                if at.intersects(&shown) {
                    window.paint_quad(fill(at, colour));
                }
            }
            let (v, st) = (view.clone(), state.clone());
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || st.borrow().press.is_none_or(|p| p.card != i) {
                    return;
                }
                if e.pressed_button != Some(MouseButton::Left) {
                    // The button came up where the window could not see it.
                    st.borrow_mut().release_body(i);
                } else if st.borrow_mut().drag_body(i, to_body(b, e.position, zoom), zoom) {
                    v.update(cx, |_, cx| cx.notify());
                    window.refresh();
                }
            });
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || e.button != MouseButton::Left || state.borrow().press.is_none_or(|p| p.card != i) {
                    return;
                }
                let click = {
                    let mut s = state.borrow_mut();
                    s.drag_body(i, to_body(b, e.position, zoom), zoom);
                    s.release_body(i)
                };
                view.update(cx, |this, cx| {
                    if let Some((x, y)) = click {
                        let eff = state.borrow_mut().click(i, x, y);
                        super::apply(this, eff, window, cx);
                    }
                    cx.notify();
                });
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}
