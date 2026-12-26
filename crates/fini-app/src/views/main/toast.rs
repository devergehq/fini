//! Drawing the toast, and ending it (REQ-TRI-26, REQ-CMP-28).
//!
//! It never covers the message (04): over the foot of the list where a list
//! is drawn, else in a strip of its own between the reader and the footer.

use super::{h, label, MainView};
use crate::state::layout::{Mode, WindowKind};
use crate::theme::{AccentRole, Theme, RADIUS_INPUT, SPACING};
use accesskit::Role;
use gpui::prelude::*;
use gpui::{div, px, Context, Div};
use std::time::Duration;

impl MainView {
    /// Whether this window draws the list column.
    fn list_drawn(&self) -> bool {
        let m = &self.model;
        m.kind == WindowKind::Viewer && !self.raw_open() && !(m.mode() == Mode::Stacked && m.stacked_open)
    }

    /// The list column with the toast over its foot.
    pub(super) fn list_column(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let toast = self.toast_card(t, cx).map(|c| div().absolute().left(px(SPACING[3])).right(px(SPACING[3])).bottom(px(SPACING[3])).flex().child(c));
        div().relative().size_full().child(self.list(t, cx)).children(toast)
    }

    /// The toast's strip, in a window that shows no list.
    pub(super) fn toast_strip(&self, t: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        if self.list_drawn() {
            return None;
        }
        self.toast_card(t, cx).map(|c| div().flex_none().w_full().px(px(SPACING[3])).py(px(SPACING[2])).flex().border_t_1().border_color(h(t, "border.subtle")).child(c))
    }

    fn toast_card(&self, t: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let toast = self.model.toast.as_ref()?;
        let (what, undo) = toast.parts();
        let undo = undo.filter(|_| self.model.toast_undoable()).map(|words| {
            div()
                .id("toast-undo")
                .debug_selector(|| "toast-undo".into())
                .role(Role::Button)
                .aria_label("Undo")
                .flex_none()
                .px(px(SPACING[2]))
                .rounded(px(RADIUS_INPUT))
                .cursor_pointer()
                .hover(|d| d.bg(h(t, "bg.row.hover")))
                .child(label(t, words.to_string(), "text.primary", "font.ui").text_color(t.accent_hsla(AccentRole::Link)))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.model.undo_toast();
                    this.after_change(window, cx);
                }))
        });
        // Read out in full, but never an Undo that is gone.
        let said = if undo.is_some() { toast.to_string() } else { what.to_string() };
        Some(
            div()
                .id("toast")
                .debug_selector(|| "toast".into())
                .role(Role::Status)
                .aria_label(said)
                .occlude()
                .max_w_full()
                .flex()
                .items_center()
                .gap(px(SPACING[2]))
                .pl(px(SPACING[3]))
                // The Undo has room of its own for its hover.
                .pr(px(if undo.is_some() { SPACING[1] } else { SPACING[3] }))
                .py(px(SPACING[2]))
                .rounded(px(RADIUS_INPUT))
                .bg(h(t, "bg.raised"))
                .border_1()
                .border_color(h(t, "border.strong"))
                .shadow_md()
                .child(label(t, what.to_string(), "text.primary", "font.ui").min_w_0())
                .children(undo),
        )
    }

    /// Give a newly drawn toast its time, then take it away and draw once
    /// more: nothing else redraws an idle window (#92). A send's toast ends
    /// with the send instead ([`crate::compose::countdown`]).
    pub(super) fn ensure_toast_ends(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.model.toast.as_ref().filter(|x| x.send_key().is_none()).map(|x| x.id) else { return };
        if self.toast_timed == id {
            return;
        }
        self.toast_timed = id;
        let secs = self.model.shared.borrow().settings.inbox.undo_toast_secs.max(5);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(secs.into())).await;
            let _ = this.update(cx, |v, cx| {
                if v.model.toast.as_ref().is_some_and(|x| x.id == id) {
                    v.model.toast = None;
                    let eng = crate::compose::engine(&v.model.shared);
                    crate::compose::countdown(&mut v.model, &eng, false);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
