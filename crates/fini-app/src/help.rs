//! Help menu topics drawn inside Fini (11 "Help"). Help › Use Fini with
//! Your Phone (`fini.help.phone`, REQ-USR-20, D125) explains that Fini has
//! no mobile app of its own: the Gmail app is its mobile companion, and the
//! two agree because triage state lives in Gmail labels.

use crate::areas::{Area, Slot};
use crate::theme::{RADIUS_POPOVER, SPACING};
use crate::views::main::model::WindowModel;
use crate::views::main::MainView;
use crate::views::question;
use accesskit::Role;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, Context};

/// A help topic Fini shows in its own window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Topic {
    Phone,
}

impl Topic {
    pub fn command(self) -> &'static str {
        match self {
            Topic::Phone => "fini.help.phone",
        }
    }

    pub fn of(command: &str) -> Option<Topic> {
        (command == "fini.help.phone").then_some(Topic::Phone)
    }

    /// The sheet's title (11's menu item title).
    pub fn title(self) -> &'static str {
        match self {
            Topic::Phone => "Use Fini with Your Phone",
        }
    }

    /// The sheet's paragraphs.
    pub fn paragraphs(self) -> &'static [&'static str] {
        match self {
            Topic::Phone => &[
                "Fini has no phone app. Use the Gmail app on your iPhone or Android phone as its mobile companion.",
                "Pair them by signing in to the Gmail app with the same Google accounts you added to Fini. There is nothing to link or scan: both read the same mailbox.",
                "Fini keeps triage in Gmail labels, so they stay in step. Mail you mark Done on the phone leaves Fini's inbox, stars and read state match, and Fini's classes show under the Fini label in the Gmail app.",
                "Notifications: set them in the Gmail app for the phone. On the Mac, Fini notifies for Critical and Important mail by default.",
            ],
        }
    }
}

/// The help sheet open in this window, if any.
#[derive(Default)]
pub struct HelpArea {
    pub open: Option<Topic>,
}

impl Area for HelpArea {
    fn name(&self) -> &'static str {
        "help"
    }

    fn run(&mut self, _w: &mut WindowModel, cmd: &str, _arg: Option<&str>) -> bool {
        if let Some(t) = Topic::of(cmd) {
            self.open = Some(t);
            return true;
        }
        if self.open.is_some() && matches!(cmd, "overlay.close" | "palette.close") {
            self.open = None;
            return true;
        }
        false
    }

    fn context(&self, _w: &WindowModel) -> Option<&'static str> {
        self.open.map(|_| "Overlay")
    }

    fn render(&self, slot: Slot, w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
        if slot != Slot::Overlay {
            return None;
        }
        let topic = self.open.filter(|_| question::draws(w, "help-sheet"))?;
        let t = w.shared.borrow().theme();
        let text = |s: &str, token: &str, size: &str| {
            let f = t.font(size);
            div().font_family(f.family).font_weight(gpui::FontWeight(f.weight as f32)).text_size(px(f.size)).line_height(px(f.line)).text_color(t.hsla(token)).child(s.to_string())
        };
        let mut sheet = div()
            .id("help-sheet")
            .debug_selector(|| "help-phone".into())
            .role(Role::Dialog)
            .aria_label(topic.title())
            .w(px(520.))
            .rounded(px(RADIUS_POPOVER))
            .bg(t.hsla("bg.raised"))
            .border_1()
            .border_color(t.hsla("border.subtle"))
            .p(px(SPACING[4]))
            .flex()
            .flex_col()
            .gap(px(SPACING[2]))
            .child(div().id("help-title").role(Role::Heading).aria_label(topic.title()).child(text(topic.title(), "text.primary", "font.ui.emphasis")));
        for p in topic.paragraphs() {
            sheet = sheet.child(text(p, "text.secondary", "font.ui"));
        }
        sheet = sheet.child(div().flex().child(question::ringed(&t, w, "help-close",
            div()
                .id("help-close")
                .debug_selector(|| "help-close".into())
                .role(Role::Button)
                .aria_label("Close")
                .cursor_pointer()
                .child(text("Close", "text.primary", "font.ui"))
                .on_click(cx.listener(|v, _, window, cx| question::press(v, "help-close", window, cx))),
        )));
        Some(div().absolute().inset_0().flex().justify_center().pt(px(96.)).child(sheet).into_any_element())
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
