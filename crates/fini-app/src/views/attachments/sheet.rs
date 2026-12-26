//! The sheet over the reading pane that shows an HTML or SVG attachment
//! (REQ-ATT-36). Its state is `crate::attachments::sheet`.

use crate::attachments::drawing::Drawing;
use crate::attachments::preview::kind;
use crate::attachments::sheet::{started, SharedSheet, Stage, CANNOT, SLOW};
use crate::attachments::{area, AttachmentsArea};
use crate::theme::{Theme, RADIUS_CHIP, SPACING};
use crate::views::main::model::WindowModel;
use crate::views::main::MainView;
use crate::views::reader::strips::STRIP_ROWS;
use crate::views::reader::{button, sheet as card, size_label, text, to_render_image};
use gpui::prelude::*;
use gpui::{canvas, div, point, px, AnyElement, App, Bounds, ClickEvent, Context, Corners, Entity, Pixels, Window};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub fn sheet(w: &WindowModel, t: &Theme, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let shared = crate::areas::area_ref::<AttachmentsArea>(w)?.sheet.clone()?;
    let s = shared.borrow();
    if w.focused_thread().as_ref() != Some(&s.thread) {
        return None;
    }
    let r = &s.record;
    let about = format!("{} · {}", kind(r).label(), size_label(r.size as usize));
    let head = div()
        .flex()
        .items_center()
        .gap(px(SPACING[2]))
        .child(div().flex_1().min_w_0().truncate().child(text(t, r.filename.clone(), "text.primary", "font.ui.emphasis")))
        .child(text(t, about.clone(), "text.tertiary", "font.ui"))
        .child(button(t, "attachment-sheet-save", "attachment-sheet-save".into(), "Save".into()).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.run("fini.attachment.save", None, window, cx))))
        .child(button(t, "attachment-sheet-close", "attachment-sheet-close".into(), "Close".into()).on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.run("fini.attachment.leave", None, window, cx))));
    let page = div().id("attachment-sheet-page").debug_selector(|| "attachment-sheet-page".into()).relative().flex_1().min_h_0().rounded(px(RADIUS_CHIP)).overflow_hidden();
    let page = if s.stage == Stage::Failed {
        page.child(text(t, CANNOT, "text.secondary", "font.ui"))
    } else {
        page.bg(gpui::white()).child(picture(shared.clone(), &s, cx))
    };
    Some(
        card(t, "attachment-sheet")
            .role(accesskit::Role::Dialog)
            .aria_label(format!("{}, {about}", r.filename))
            .bottom(px(SPACING[5]))
            .occlude()
            .child(head)
            .children(s.line().map(|l| div().debug_selector(|| "attachment-sheet-line".into()).child(text(t, l, "text.secondary", "font.ui"))))
            .child(page)
            .into_any_element(),
    )
}

/// The page, scrolled: a box as tall as the picture, and its strips.
fn picture(shared: SharedSheet, s: &crate::attachments::sheet::Sheet, cx: &mut Context<MainView>) -> AnyElement {
    let view = cx.entity();
    let (v2, begin) = (view.clone(), shared.clone());
    // The width is known once the pane is laid out: then the drawing starts.
    let measure = canvas(
        move |b, window, cx| {
            if begin.borrow().stage == Stage::New {
                open(&begin, &v2, f32::from(b.size.width), window.scale_factor(), cx);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full();
    let mut col = div().id("attachment-sheet-scroll").size_full().overflow_y_scroll().track_scroll(&s.scroll).child(measure);
    if s.stage == Stage::Shown {
        let at: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::default();
        let (cols, rows, scale) = (s.cols as f32, s.rows, s.scale);
        // A page wider than the pane is drawn smaller, to fit.
        let fit = move |b: Bounds<Pixels>| (f32::from(b.size.width) * scale / cols).min(1.0);
        let pane = s.scroll.bounds().size.width;
        let shrink = if pane > px(0.) { (f32::from(pane) * scale / cols).min(1.0) } else { 1.0 };
        let (a2, sh2, v3) = (at.clone(), shared.clone(), view.clone());
        let strips = canvas(
            move |b, _, _| at.set(Some(b)),
            move |b, _, window, cx| paint(&shared, &view, b, fit(b), window, cx),
        )
        .size_full();
        col = col.child(
            div()
                .id("attachment-sheet-picture")
                .debug_selector(|| "attachment-sheet-picture".into())
                .w_full()
                .h(px(rows as f32 / scale * shrink))
                .child(strips)
                .on_click(move |e: &ClickEvent, _, cx| {
                    let Some(b) = a2.get() else { return };
                    let p = e.position() - b.origin;
                    link_at(&sh2, &v3, f32::from(p.x) / fit(b), f32::from(p.y) / fit(b), cx);
                }),
        );
    }
    col.into_any_element()
}

/// Start the drawing, off the main thread.
fn open(shared: &SharedSheet, view: &Entity<MainView>, width: f32, scale: f32, cx: &mut App) {
    let (program, bytes, ending, kind) = {
        let mut s = shared.borrow_mut();
        s.stage = Stage::Opening;
        s.scale = scale;
        (s.program.clone(), s.bytes.clone(), s.ending.clone(), kind(&s.record))
    };
    let work = cx.background_executor().spawn(async move { Drawing::open(&program, kind, &bytes, width.max(1.0) as u32, scale, |stop| started(&ending, stop)) });
    let (weak, view) = (Rc::downgrade(shared), view.downgrade());
    let (waiting, v2) = (weak.clone(), view.clone());
    cx.spawn(async move |cx| {
        cx.background_executor().timer(SLOW).await;
        let Some(shared) = waiting.upgrade() else { return };
        if shared.borrow().stage == Stage::Opening {
            shared.borrow_mut().slow = true;
            let _ = v2.update(cx, |_, cx| cx.notify());
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let drawn = work.await;
        let Some(shared) = weak.upgrade() else { return };
        {
            let mut s = shared.borrow_mut();
            match drawn {
                Some(d) => {
                    (s.cols, s.rows, s.blocked, s.cut, s.stage) = (d.cols, d.rows, d.blocked, d.cut, Stage::Shown);
                    s.drawing = Some(Arc::new(Mutex::new(d)));
                }
                None => s.stage = Stage::Failed,
            }
        }
        let _ = view.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

/// Draw the strips on screen, and have those painted that are not here yet.
fn paint(shared: &SharedSheet, view: &Entity<MainView>, b: Bounds<Pixels>, fit: f32, window: &mut Window, cx: &mut App) {
    let shown = b.intersect(&window.content_mask().bounds);
    let mut s = shared.borrow_mut();
    let per_pt = s.scale / fit;
    let row = |y: Pixels| (f32::from(y - b.origin.y) * per_pt).max(0.0);
    let on_screen = if shown.size.height > px(0.) { row(shown.top()) as u32 / STRIP_ROWS..(row(shown.bottom()).ceil() as u32).min(s.rows).div_ceil(STRIP_ROWS) } else { 0..0 };
    let dpr = window.scale_factor();
    let edge = |r: u32| px(((f32::from(b.origin.y) + r as f32 / per_pt) * dpr).round() / dpr);
    let right = b.left() + px(s.cols as f32 / per_pt);
    for n in on_screen.clone() {
        let Some(Some(image)) = s.strips.get(&n) else { continue };
        let (y0, y1) = (n * STRIP_ROWS, ((n + 1) * STRIP_ROWS).min(s.rows));
        let at = Bounds::from_corners(point(b.left(), edge(y0)), point(right, edge(y1)));
        let _ = window.paint_image(at, at, Corners::default(), image.clone(), 0, false);
    }
    let (new, gone) = s.want(on_screen);
    let Some(drawing) = s.drawing.clone() else { return };
    drop(s);
    for image in gone {
        cx.drop_image(image, Some(window));
    }
    for n in new {
        let d = drawing.clone();
        let work = cx.background_executor().spawn(async move { d.lock().unwrap().paint(n * STRIP_ROWS, STRIP_ROWS).map(|p| to_render_image(&p)) });
        let (weak, view) = (Rc::downgrade(shared), view.downgrade());
        cx.spawn(async move |cx| {
            let image = work.await;
            let Some(shared) = weak.upgrade() else { return };
            {
                let mut s = shared.borrow_mut();
                match image {
                    // Scrolled past meanwhile: not kept.
                    Some(i) => {
                        if let Some(place) = s.strips.get_mut(&n) {
                            *place = Some(i);
                        }
                    }
                    None => s.stage = Stage::Failed,
                }
            }
            let _ = view.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }
}

/// A click: on a link the sheet says that links don't open.
fn link_at(shared: &SharedSheet, view: &Entity<MainView>, x: f32, y: f32, cx: &mut App) {
    let Some(d) = shared.borrow().drawing.clone() else { return };
    let work = cx.background_executor().spawn(async move { d.lock().unwrap().link_at(x, y) });
    let (weak, view) = (Rc::downgrade(shared), view.downgrade());
    cx.spawn(async move |cx| {
        if !work.await {
            return;
        }
        let Some(shared) = weak.upgrade() else { return };
        shared.borrow_mut().link = true;
        let _ = view.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

/// Close the sheet when its conversation is no longer the one read, and let
/// go of a closed one's pictures.
pub fn follow(w: &mut WindowModel, window: &mut Window, cx: &mut App) {
    let let_go = area(w, |a, w| {
        let gone = a.sheet.as_ref().is_some_and(|s| w.focused_thread().as_ref() != Some(&s.borrow().thread));
        if gone {
            a.close_sheet();
        }
        std::mem::take(&mut a.let_go)
    });
    for image in let_go.into_iter().flatten() {
        cx.drop_image(image, Some(window));
    }
}
