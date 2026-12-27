//! Feature areas: compose, search, attachments, settings, reader, inbox.
//!
//! Each area is a module the shell never edits. The shell asks every area
//! first for each command (keys, menus, the palette and clicks all arrive
//! here as 09 command ids), then for each drawing slot, falling back to its
//! own placeholder when no area answers. The ONE registration point is
//! [`all`]; it already lists every planned area, so an area worker only
//! edits files inside its own modules.

use crate::menus::model::MenuState;
use crate::state::mailbox::{Row, View};
use crate::views::main::model::WindowModel;
use crate::views::main::MainView;
use gpui::{AnyElement, Context};

/// Places in a window an area can draw.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slot {
    /// The thread list column (inbox views, search results, agent drafts, attachment library).
    List,
    /// The reading pane, and the body of a thread window.
    Reader,
    /// A composer: inline, compose window or full-screen card.
    Compose,
    /// Extra sheet over the window (search suggestions, attachment Quick Look …).
    Overlay,
}

pub trait Area {
    /// Short name, for logs and tests ("compose").
    fn name(&self) -> &'static str;

    /// Handle a 09 command id. Return `true` when handled: the shell's own
    /// handling is then skipped. Called before the shell, so an area can
    /// replace a shell placeholder (Send, for example). While this runs the
    /// window's areas are detached: a nested `w.run(..)` reaches only the shell.
    fn run(&mut self, _w: &mut WindowModel, _cmd: &str, _arg: Option<&str>) -> bool {
        false
    }

    /// Draw a slot. `None` leaves the shell's drawing (or the next area's).
    fn render(&self, _slot: Slot, _w: &WindowModel, _cx: &mut Context<MainView>) -> Option<AnyElement> {
        None
    }

    /// The list rows for `view`, when this area owns them (search results,
    /// for example). `None` leaves them to the next area, then the mailbox.
    fn rows(&self, _view: &View, _w: &WindowModel) -> Option<Vec<Row>> {
        None
    }

    /// The 09 key context while this area holds focus (an attachment chip:
    /// `AttachmentStrip`). `None` leaves the shell's context.
    fn context(&self, _w: &WindowModel) -> Option<&'static str> {
        None
    }

    /// This area as `Any`, so the app and tests can reach its own state.
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }

    /// This area as `Any`, read-only (drawing code that holds `&WindowModel`).
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }

    /// Add this area's facts to the menu predicate state (11 "Enabled when").
    fn menu_state(&self, _w: &WindowModel, _state: &mut MenuState) {}
}

/// Run `f` on the window's area of type `T`, with the areas detached from
/// `w` while it runs (as during [`Area::run`]).
pub fn with_area<T: 'static, R>(w: &mut WindowModel, f: impl FnOnce(&mut T, &mut WindowModel) -> R) -> Option<R> {
    let mut areas = std::mem::take(&mut w.areas);
    let r = areas.iter_mut().find_map(|a| a.as_any_mut().and_then(|x| x.downcast_mut::<T>())).map(|a| f(a, w));
    w.areas = areas;
    r
}

/// The window's area of type `T`, read-only.
pub fn area_ref<T: 'static>(w: &WindowModel) -> Option<&T> {
    w.areas.iter().find_map(|a| a.as_any().and_then(|x| x.downcast_ref::<T>()))
}

/// Every area, in the order they are asked. One line per area.
pub fn all() -> Vec<Box<dyn Area>> {
    vec![
        Box::new(crate::compose::ComposeArea::default()),
        Box::new(crate::search::SearchArea::default()),
        Box::new(crate::attachments::AttachmentsArea::new()),
        Box::new(crate::settings::SettingsArea::default()),
        Box::new(crate::reader::ReaderArea::default()),
        Box::new(crate::inbox::InboxArea::default()),
        Box::new(crate::help::HelpArea::default()),
        Box::new(crate::calendar::area::CalendarArea::default()),
    ]
}
