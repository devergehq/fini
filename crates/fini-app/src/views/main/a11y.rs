//! Accessibility labels (REQ-PLT-05) and small helper views.

use crate::state::mailbox::Mailbox;
use crate::theme::{Theme, RADIUS_INPUT, SPACING};
use super::label;
use crate::views::probe::Probe;
use gpui::prelude::*;
use gpui::{div, px, AnyView, App, Context, SharedString, Window};
use fini_core::ids::ThreadId;
use fini_core::mail::Message;

/// A message-list row's label: "<sender>, <subject>, <account>, <class>, unread".
/// `msg`: the message the row is drawn from.
pub fn row_label(mb: &Mailbox, t: &ThreadId, msg: Option<&Message>) -> String {
    let sender = msg.map(|m| m.from.name.clone().unwrap_or_else(|| m.from.email.clone())).unwrap_or_default();
    let subject = mb.thread(t).map(|t| t.subject.clone()).unwrap_or_default();
    let account = mb.thread(t).and_then(|th| mb.account(&th.account_id)).map(|a| a.name()).unwrap_or_default();
    let class = mb.display_class(t).short_name();
    let mut parts = vec![sender, subject, account, class.to_string()];
    if mb.is_unread(t) {
        parts.push("unread".into());
    }
    parts.join(", ")
}

/// The text of a tooltip, whole (an account's name and address, REQ-APP-08; a sender's line; a file's name).
struct Tooltip {
    theme: Theme,
    text: SharedString,
}

/// The widest a tooltip gets; a longer text goes over several lines.
const TOOLTIP_WIDE: f32 = 420.;

/// What `.tooltip(…)` takes: a small raised box with `text`, never larger
/// than the window.
pub fn tooltip(theme: &Theme, text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let (theme, text) = (theme.clone(), text.into());
    move |_, cx| cx.new(|_| Tooltip { theme: theme.clone(), text: text.clone() }).into()
}

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let room = window.viewport_size();
        div()
            .debug_selector(|| "tooltip".into())
            .max_w(px(TOOLTIP_WIDE).min(room.width))
            .max_h(room.height)
            .overflow_hidden()
            .px(px(SPACING[2]))
            .py(px(SPACING[1]))
            .rounded(px(RADIUS_INPUT))
            .bg(t.hsla("bg.raised"))
            .border_1()
            .border_color(t.hsla("border.strong"))
            .shadow_md()
            .child(label(t, self.text.clone(), "text.primary", "font.ui").probe("tooltip-text"))
    }
}
