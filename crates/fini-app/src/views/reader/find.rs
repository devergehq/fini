//! Find in the open conversation, drawn (REQ-SRC-13): the bar, the tint on
//! each match and the scroll that brings one into view. Everything about how Find looks
//! is in this file; what it finds is `crate::reader::find`.

use crate::reader::state::ReaderState;
use crate::reader::{ReaderArea, FIND_NEXT, FIND_PREVIOUS};
use crate::theme::{AccentRole, Theme, SPACING};
use gpui::prelude::*;
use crate::views::main::model::{Pane, WindowModel};
use crate::views::main::{a11y, MainView};
use gpui::{canvas, div, fill, point, px, size, AnyElement, App, Bounds, Context, HighlightStyle, Hsla, MouseButton, Pixels, Role, StyledText, Window};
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

/// The bar's height in one row, its line under it included: that line meets
/// the one under the list's tabs.
const BAR: f32 = 46.0;
/// The widest the field gets.
const FIELD: f32 = 320.0;
/// In a pane narrower than this the field has a row of its own.
const ONE_ROW: f32 = 340.0;

/// The bar across the top of the open conversation, while Find is open: the
/// field, what was found, previous, next and Close.
pub fn bar(area: &ReaderArea, w: &WindowModel, t: &Theme, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let (status, steps, pane) = {
        let s = area.state.borrow();
        (s.find_status()?, s.find_active(), s.reader_w)
    };
    let two_rows = pane > 0.0 && pane < ONE_ROW;
    let on = w.focus == Pane::Find;
    let empty = w.find.text.is_empty();
    let words = |s: String, token: &str| super::text(t, s, token, "font.ui").whitespace_nowrap();
    let caret = || div().debug_selector(|| "find-caret".into()).flex_none().w(px(1.)).h(px(14.)).bg(t.hsla("text.primary"));
    let typed = if on && !empty {
        let line = crate::views::textline::buffer(&w.find, Some(t.hsla("text.primary")), 14., "find-caret", t.accent_hsla(AccentRole::Selection).opacity(0.35), |s| words(s, "text.primary"));
        // The caret's end of a long text is the one in view.
        let at_end = w.find.cursor * 2 >= w.find.text.chars().count();
        div().flex_1().min_w_0().overflow_hidden().flex().when(at_end, |d| d.justify_end()).child(line.flex_grow_1().flex_shrink_0())
    } else {
        let (s, token) = if empty { ("Find in conversation".to_string(), "text.tertiary") } else { (w.find.text.clone(), "text.primary") };
        div().flex_1().min_w_0().overflow_hidden().flex().items_center().when(on, |d| d.child(caret())).child(words(s, token).min_w_0().overflow_hidden().text_ellipsis())
    };
    let field = div()
        .id("find-field")
        .debug_selector(|| "find-field".into())
        .role(Role::SearchInput)
        .aria_label("Find in conversation")
        .min_w_0()
        .when(two_rows, |d| d.w_full())
        .when(!two_rows, |d| d.flex_1().max_w(px(FIELD)))
        .h(px(28.))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .rounded(px(7.))
        .bg(t.hsla("bg.row.hover"))
        .when(on, |d| d.border_2().border_color(t.accent_hsla(AccentRole::FocusRing)))
        .child(crate::icons::icon("search", 14.0, t.hsla("text.tertiary")))
        .child(typed)
        .on_click(cx.listener(|v, _, window, cx| {
            v.model.focus = Pane::Find;
            v.after_change(window, cx);
        }));
    let button = |id: &'static str, icon: &'static str, label: &'static str, live: bool| {
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .role(Role::Button)
            .aria_label(label)
            .flex_none()
            .size(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .when(live, |d| d.cursor_pointer().hover(|d| d.bg(t.hsla("bg.row.hover"))))
            .child(crate::icons::icon(icon, 16.0, if live { t.hsla("text.secondary") } else { t.hsla("text.tertiary").opacity(0.5) }))
            .tooltip(a11y::tooltip(t, label))
    };
    let step = |id, icon, label, cmd: &'static str, cx: &mut Context<MainView>| {
        button(id, icon, label, steps).when(steps, |d| d.on_click(cx.listener(move |v, _, window, cx| v.run(cmd, None, window, cx))))
    };
    let found = status.text();
    let rest = [
        div().id("find-count").debug_selector(|| "find-count".into()).role(Role::Status).aria_label(found.clone()).flex_1().min_w_0().overflow_hidden().child(words(found, "text.secondary").text_ellipsis()),
        step("find-previous", "chevron-up", "Find previous", FIND_PREVIOUS, cx),
        step("find-next", "chevron-down", "Find next", FIND_NEXT, cx),
        button("find-close", "x", "Close", true).on_click(cx.listener(|v, _, window, cx| {
            crate::reader::close_find(&mut v.model);
            v.after_change(window, cx);
        })),
    ];
    let row = || div().w_full().flex().items_center().gap(px(SPACING[2]));
    Some(
        div()
            .id("find-bar")
            .debug_selector(|| "find-bar".into())
            .flex_none()
            .w_full()
            .px(px(SPACING[4]))
            .bg(t.hsla("bg.raised"))
            .border_b_1()
            .border_color(t.hsla("border.subtle"))
            .map(|d| match two_rows {
                true => d.py(px(SPACING[2])).flex().flex_col().gap(px(SPACING[1])).child(field).child(row().children(rest)),
                false => d.h(px(BAR)).flex().items_center().child(row().child(field).children(rest)),
            })
            .into_any_element(),
    )
}

/// A press in the conversation takes the keys from the field; the bar stays.
pub fn leave_field(col: gpui::Stateful<gpui::Div>, w: &WindowModel, cx: &mut Context<MainView>) -> gpui::Stateful<gpui::Div> {
    if w.focus != Pane::Find {
        return col;
    }
    col.capture_any_mouse_down(cx.listener(|v, e: &gpui::MouseDownEvent, window, cx| {
        if e.button == MouseButton::Left {
            v.model.focus = Pane::Reader;
            v.after_change(window, cx);
        }
    }))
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
