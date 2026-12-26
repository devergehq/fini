//! Drawing for the attachments area (see `crate::attachments`). Owned by the attachments area worker.
//!
//! [`strip`] draws a message's chips for the reader to place in its message
//! card; [`overlay`] draws the dangerous-file confirmation.

pub mod sheet;

use crate::attachments::{AttachmentsArea, Strip};
use crate::theme::{Theme, RADIUS_CARD, RADIUS_CHIP, SPACING};
use crate::views::main::model::WindowModel;
use crate::views::main::MainView;
use crate::views::question;
use accesskit::Role;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, Context, SharedString};
use fini_store::attachments::Risk;

fn label(t: &Theme, text: impl Into<SharedString>, token: &str, size: &str) -> gpui::Div {
    let f = t.font(size);
    div().font_family(f.family).font_weight(gpui::FontWeight(f.weight as f32)).text_size(px(f.size)).line_height(px(f.line)).text_color(t.hsla(token)).child(text.into())
}

fn size_text(n: u64) -> String {
    match n {
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{} KB", n >> 10),
        n => format!("{n} B"),
    }
}

/// The file's name on its chip. One that does not fit is shortened in the
/// middle, so that its ending stays in sight; the chip's tooltip has it whole.
pub fn chip_name(name: gpui::Div) -> gpui::Div {
    name.min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis_middle()
}

/// The attachment strip of one message: a chip per attachment with its
/// name, size and risk marker; the focused chip is ringed.
pub fn strip(s: &Strip, t: &Theme, _cx: &mut Context<MainView>) -> AnyElement {
    let mut row = div().id("attachment-strip").debug_selector(|| "attachment-strip".into()).role(Role::List).aria_label("Attachments").flex().flex_wrap().gap(px(SPACING[2]));
    for (i, r) in s.chips().into_iter().enumerate() {
        let a = s.assessment(r);
        let (marker, token) = match a.level {
            Risk::Dangerous => ("⛔", "critical.text"),
            Risk::Caution => ("⚠", "warning.text"),
            Risk::None => ("", "text.secondary"),
        };
        let focused = s.focused == Some(i);
        let tip = a.tooltip();
        let name = format!("{}{}{}", marker, if marker.is_empty() { "" } else { " " }, r.filename);
        row = row.child(
            div()
                .id(("attachment-chip", i))
                .debug_selector(move || format!("attachment-chip-{i}"))
                .role(Role::ListItem)
                .aria_label(format!("{}, {}{}", r.filename, size_text(r.size), if tip.is_empty() { String::new() } else { format!(", {tip}") }))
                .aria_selected(focused)
                .px(px(SPACING[2]))
                .py(px(SPACING[1]))
                .rounded(px(RADIUS_CHIP))
                .bg(t.hsla(match a.level {
                    Risk::Dangerous => "bg.critical.tint",
                    Risk::Caution => "bg.warning.tint",
                    Risk::None => "bg.badge",
                }))
                .when(focused, |d| d.border_2().border_color(t.accent_hsla(crate::theme::AccentRole::FocusRing)))
                .flex()
                .gap(px(SPACING[1]))
                .child(label(t, name, token, "font.ui"))
                .child(label(t, size_text(r.size), "text.tertiary", "font.footer")),
        );
    }
    row.into_any_element()
}

pub fn overlay(a: &AttachmentsArea, w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let c = a.confirm.as_ref().filter(|_| question::draws(w, "attachment-confirm"))?;
    let t = w.shared.borrow().theme();
    Some(
        div()
            .id("attachment-confirm")
            .debug_selector(|| "attachment-confirm".into())
            .role(Role::AlertDialog)
            .aria_label(c.text.clone())
            .absolute()
            .top(px(120.))
            .left(px(w.width / 2.0 - 200.0))
            .w(px(400.))
            .p(px(SPACING[4]))
            .rounded(px(RADIUS_CARD))
            .bg(t.hsla("bg.raised"))
            .border_1()
            .border_color(t.hsla("border.strong"))
            .flex()
            .flex_col()
            .gap(px(SPACING[3]))
            .child(label(&t, c.text.clone(), "text.primary", "font.ui"))
            .child(
                div()
                    .flex()
                    .gap(px(SPACING[2]))
                    .child(question::ringed(&t, w, "attachment-confirm-cancel",
                        div()
                            .id("attachment-confirm-cancel")
                            .debug_selector(|| "attachment-confirm-cancel".into())
                            .role(Role::Button)
                            .aria_label("Cancel")
                            .px(px(SPACING[3]))
                            .rounded(px(RADIUS_CHIP))
                            .bg(t.hsla("bg.badge"))
                            .child(label(&t, "Cancel", "text.primary", "font.ui"))
                            .on_click(cx.listener(|this, _, window, cx| question::press(this, "attachment-confirm-cancel", window, cx)))),
                    )
                    .child(question::ringed(&t, w, "attachment-confirm-open",
                        div()
                            .id("attachment-confirm-open")
                            .debug_selector(|| "attachment-confirm-open".into())
                            .role(Role::Button)
                            .aria_label("Open anyway")
                            .px(px(SPACING[3]))
                            .rounded(px(RADIUS_CHIP))
                            .bg(t.hsla("danger.fill"))
                            .child(label(&t, "Open anyway", "danger.on", "font.ui"))
                            .on_click(cx.listener(|this, _, window, cx| question::press(this, "attachment-confirm-open", window, cx)))),
                    ),
            )
            .into_any_element(),
    )
}
