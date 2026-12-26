//! Application state that views render: the mailbox, layout, drafts and
//! saved sessions. No GPUI here, so all of it is testable directly.

pub mod compose;
pub mod fixture;
pub mod layout;
pub mod mailbox;
pub mod messages;
pub mod tracked;
pub mod session;
pub mod text;
pub mod toast;
