//! Fini's own dialogs from the keyboard. While one is on screen it has the
//! keys: Enter presses the button with the focus ring, Escape cancels, Tab and
//! Shift-Tab move the ring, and no key reaches what lies behind.
//!
//! Each dialog is one [`Question`] here: its buttons in the order drawn, the
//! one Enter presses at first, and what Escape presses. No such first button
//! sends, deletes or opens something risky (D197). A mouse click and a key end
//! in the same place, [`press`]. Alerts that macOS draws (`window.prompt`)
//! have their keys from the system.

use crate::areas::area_ref;
use crate::compose::engine::{QuitCase, QuitState};
use crate::keymap::keystroke::Stroke;
use crate::theme::{AccentRole, Theme, RADIUS_INPUT};
use crate::views::main::model::{Dialog, WindowModel};
use crate::views::main::MainView;
use gpui::prelude::*;
use gpui::{px, Context, Window};
use std::time::Duration;

/// How long a question that appears by itself takes no key: what is typed then
/// was meant for the text.
pub const SETTLE: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    /// Which question this is: the ring starts over when it changes.
    pub name: String,
    /// The buttons that can be pressed now, in the order they are drawn.
    pub buttons: Vec<&'static str>,
    /// Where the ring starts. `None`: Enter does nothing until Tab chose.
    pub default: Option<&'static str>,
    /// What Escape presses.
    pub cancel: &'static str,
    /// It has a text field, which has the keys while the ring is nowhere.
    pub typing: bool,
    /// It can appear while someone types.
    pub by_itself: bool,
}

impl Question {
    pub fn new(name: impl Into<String>, buttons: &[&'static str], default: Option<&'static str>, cancel: &'static str) -> Question {
        Question { name: name.into(), buttons: buttons.to_vec(), default, cancel, typing: false, by_itself: false }
    }
}

/// What a key does to a question.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Press {
    Button(&'static str),
    /// The ring moved.
    Moved,
    /// For the question's text field.
    Type,
    Nothing,
}

/// The focus ring of a window's question, once Tab has moved it.
#[derive(Clone, Debug, Default)]
pub struct Ring(Option<(String, Option<&'static str>)>);

impl Ring {
    /// The button Enter would press.
    pub fn at(&self, q: &Question) -> Option<&'static str> {
        match &self.0 {
            Some((name, at)) if *name == q.name => at.filter(|b| q.buttons.contains(b)),
            _ => q.default,
        }
    }

    /// Start over: the question was answered.
    pub fn clear(&mut self) {
        self.0 = None;
    }

    pub fn key(&mut self, q: &Question, s: &Stroke) -> Press {
        if s.cmd || s.ctrl || s.alt {
            return Press::Nothing;
        }
        match s.key.as_str() {
            "enter" => self.at(q).map_or(Press::Nothing, Press::Button),
            "escape" => Press::Button(q.cancel),
            "tab" => {
                // A text field is one more stop, before the first button.
                let mut stops: Vec<Option<&'static str>> = q.buttons.iter().copied().map(Some).collect();
                if q.typing {
                    stops.insert(0, None);
                }
                let n = stops.len();
                let next = match (stops.iter().position(|b| *b == self.at(q)), s.shift) {
                    (Some(i), false) => (i + 1) % n,
                    (Some(i), true) => (i + n - 1) % n,
                    (None, false) => 0,
                    (None, true) => n - 1,
                };
                self.0 = Some((q.name.clone(), stops[next]));
                Press::Moved
            }
            _ if q.typing => Press::Type,
            _ => Press::Nothing,
        }
    }
}

/// The question over a window's panes, if one is asked. One at a time: the
/// others wait, undrawn, until it is answered.
pub fn over(w: &WindowModel) -> Option<Question> {
    let eng = crate::compose::engine(&w.shared);
    let e = eng.borrow();
    if e.quit == Some(QuitState::Asking) {
        // The next launch sends only what the Outbox's file has (D237).
        let (name, buttons): (_, &[&'static str]) = match e.quit_case() {
            QuitCase::Later => ("quit-sheet", &["quit-cancel", "quit-later", "quit-send-now"]),
            QuitCase::Drafts => ("quit-sheet drafts", &["quit-cancel", "quit-keep-draft", "quit-send-now"]),
            QuitCase::Lost => ("quit-sheet lost", &["quit-cancel", "quit-send-now"]),
        };
        return Some(Question::new(name, buttons, Some("quit-cancel"), "quit-cancel"));
    }
    if let Some(d) = &w.dialog {
        let (name, default) = match d {
            Dialog::MarkAllDone { .. } => ("mark-all-done", Some("dialog-confirm")),
            Dialog::EmptyTrash { .. } => ("empty-trash", Some("dialog-cancel")),
            Dialog::EmptySpam { .. } => ("empty-spam", Some("dialog-cancel")),
            Dialog::Revoke { .. } => ("revoke", None),
            Dialog::DeleteFile { .. } => ("delete-file", Some("dialog-cancel")),
            Dialog::ReplyAnyway { .. } | Dialog::SendAnyway { .. } => ("reply-anyway", Some("dialog-confirm")),
        };
        let files = match d {
            Dialog::Revoke { account, .. } => crate::compose::copies::buttons(&w.shared.borrow(), account.as_str()),
            _ => vec![],
        };
        let mut q = Question::new(name, &[files, vec!["dialog-cancel", "dialog-confirm"]].concat(), default, "dialog-cancel");
        q.typing = matches!(d, Dialog::Revoke { .. });
        if !d.confirm_enabled() {
            q.buttons.pop();
        }
        return Some(q);
    }
    if area_ref::<crate::attachments::AttachmentsArea>(w).is_some_and(|a| a.confirm.is_some()) {
        // It can come late, when the file had to be fetched first.
        let q = Question::new("attachment-confirm", &["attachment-confirm-cancel", "attachment-confirm-open"], Some("attachment-confirm-cancel"), "attachment-confirm-cancel");
        return Some(Question { by_itself: true, ..q });
    }
    if crate::accounts::opening::asks() {
        // At a start. Without the store there is no mail to work on; *Not Now* changes nothing.
        let q = Question::new("start-again-sheet", &["start-again", "start-again-not-now"], Some("start-again-not-now"), "start-again-not-now");
        return Some(Question { by_itself: true, ..q });
    }
    if let Some(s) = e.overdue_asked() {
        // After a launch or a wake; it sends or drops a message, so nothing is
        // chosen for the user. Escape leaves it in the Outbox.
        // The same for one whose draft is no longer in Gmail (REQ-CMP-54).
        let (sheet, buttons) = match s.asks_about_draft() {
            true => ("draft-gone-sheet", ["draft-gone-discard", "draft-gone-edit", "draft-gone-send"]),
            false => ("overdue-sheet", ["overdue-discard", "overdue-edit", "overdue-send"]),
        };
        let mut q = Question::new(format!("{sheet} {}", s.key), &buttons, None, "overdue-later");
        if e.cannot_go(s) {
            // Nothing can send it.
            q.buttons.pop();
        }
        return Some(Question { by_itself: true, ..q });
    }
    if let Some(q) = crate::views::reader::invite::asked(w) {
        return Some(q);
    }
    if area_ref::<crate::help::HelpArea>(w).is_some_and(|h| h.open.is_some()) {
        return Some(Question::new("help-sheet", &["help-close"], Some("help-close"), "help-close"));
    }
    None
}

/// The question that has the keys: one over the panes, or the reader's own
/// while the reader draws it.
pub fn asked(w: &WindowModel) -> Option<Question> {
    if let Some(q) = over(w) {
        return Some(q);
    }
    let r = area_ref::<crate::reader::ReaderArea>(w)?;
    if w.overlay.is_some() || !r.asking.get() {
        return None;
    }
    let s = r.state.borrow();
    if s.confirm.is_some() {
        return Some(Question::new("link-confirm", &["link-confirm-open", "link-confirm-cancel"], Some("link-confirm-cancel"), "link-confirm-cancel"));
    }
    s.export_warning.map(|_| Question::new("export-warning", &["export-open", "export-cancel"], Some("export-open"), "export-cancel"))
}

/// Whether the question over the panes is `name`, and so is drawn.
pub fn draws(w: &WindowModel, name: &str) -> bool {
    over(w).is_some_and(|q| sheet(&q.name) == name)
}

/// The dialog of a question: its name without what it asks about.
pub fn sheet(name: &str) -> &str {
    name.split(' ').next().unwrap_or(name)
}

/// `button` in the frame that shows the focus ring when `on`. The frame always
/// takes its room, so nothing moves with the ring, and leaves a gap, so the
/// ring shows round a button of its own colour too.
pub fn framed(t: &Theme, on: bool, id: &'static str, button: impl IntoElement) -> gpui::Div {
    let ring = if on { t.accent_hsla(AccentRole::FocusRing) } else { gpui::transparent_black() };
    gpui::div().rounded(px(RADIUS_INPUT + 4.)).p(px(2.)).border_2().border_color(ring).when(on, |d| d.debug_selector(move || format!("ring-{id}"))).child(button)
}

/// [`framed`] for a button of a mail window's question.
pub fn ringed(t: &Theme, w: &WindowModel, id: &'static str, button: impl IntoElement) -> gpui::Div {
    framed(t, asked(w).and_then(|q| w.ring.at(&q)) == Some(id), id, button)
}

/// Press a question's button, by mouse or key.
pub fn press(v: &mut MainView, id: &str, window: &mut Window, cx: &mut Context<MainView>) {
    if !v.question_drawn(cx) {
        return cx.notify();
    }
    v.model.ring.clear();
    let eng = crate::compose::engine(&v.model.shared);
    let overdue = eng.borrow().overdue_asked().map(|s| s.key.clone());
    let command = match id {
        "quit-cancel" => "fini.quit.cancel",
        "quit-later" => "fini.quit.later",
        "quit-keep-draft" => "fini.quit.keep_draft",
        "quit-send-now" => "fini.quit.send_now",
        "overdue-discard" | "draft-gone-discard" => "fini.outbox.discard",
        "overdue-edit" | "draft-gone-edit" => "fini.outbox.edit",
        "overdue-send" | "draft-gone-send" => "fini.outbox.send_now",
        "attachment-confirm-cancel" => "fini.attachment.cancel",
        "attachment-confirm-open" => "fini.attachment.confirm",
        "help-close" => "overlay.close",
        "overdue-later" => {
            if let Some(key) = &overdue {
                eng.borrow_mut().put_aside(key);
            }
            // Every window asks it.
            cx.refresh_windows();
            return v.after_change(window, cx);
        }
        "start-again-not-now" | "start-again" => {
            match id {
                "start-again" => crate::accounts::opening::start_again(cx, &v.model.shared.clone()),
                _ => crate::accounts::opening::not_now(),
            }
            // Every window asks it.
            cx.refresh_windows();
            return v.after_change(window, cx);
        }
        "dialog-cancel" => {
            v.model.dialog_cancel();
            return v.after_change(window, cx);
        }
        id if id.starts_with("copy-") => {
            if let Some(Dialog::Revoke { account, .. }) = &v.model.dialog {
                crate::compose::copies::choose(&v.model.shared, account.as_str(), id);
            }
            return v.after_change(window, cx);
        }
        "dialog-confirm" => {
            v.model.dialog_confirm();
            return v.after_change(window, cx);
        }
        id if id.starts_with("consent-") => return crate::views::reader::invite::answer(v, id, cx),
        _ => return crate::views::reader::answer(v, id, window, cx),
    };
    let arg = overdue.filter(|_| id.starts_with("overdue-") || id.starts_with("draft-gone-"));
    v.run(command, arg.as_deref(), window, cx);
}
