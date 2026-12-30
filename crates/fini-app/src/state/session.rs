//! Window state restoration (REQ-WIN-05, REQ-WIN-20): every open viewer,
//! thread and compose window with its frame, view, selection, layout and
//! draft content, saved in the support directory.

use super::layout::{Frame, Layout, WindowKind};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SavedWindow {
    pub kind: WindowKind,
    pub frame: Frame,
    /// The view key ([`super::mailbox::View`] via `view_key`).
    pub view: String,
    pub selection: Option<String>,
    pub layout: Layout,
    /// Compose windows: the draft body and cursor.
    pub draft_body: Option<String>,
    pub draft_cursor: usize,
    pub draft_account: Option<String>,
    /// The draft kept on this Mac that this window showed (REQ-CMP-56).
    #[serde(default)]
    pub kept: Option<String>,
    /// The account filter, as account ids; empty means all accounts (REQ-TRI-03).
    #[serde(default)]
    pub filter: Vec<String>,
}

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Session {
    pub windows: Vec<SavedWindow>,
}

impl Session {
    pub fn path_in(dir: &Path) -> std::path::PathBuf {
        dir.join("windows.json")
    }

    pub fn load(dir: &Path) -> Session {
        std::fs::read_to_string(Self::path_in(dir)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(Self::path_in(dir), serde_json::to_string_pretty(self).expect("session serialise"))
    }
}

/// There while a launch opens its first conversation: a start that finds it
/// follows one that ended before that conversation was drawn.
fn opening_note(dir: &Path) -> std::path::PathBuf {
    dir.join("opening")
}

/// The windows to open at a launch, and whether to open them with nothing
/// selected: the last start ended while it opened its first conversation, and
/// would again. Notes that this one is opening its own.
pub fn at_launch(dir: &Path) -> (Session, bool) {
    let mut s = Session::load(dir);
    let note = opening_note(dir);
    if std::fs::remove_file(&note).is_ok() {
        s.windows.retain(|w| w.kind != WindowKind::Thread);
        return (s, true);
    }
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(note, "");
    (s, false)
}

/// The first conversation is drawn, or the app is quitting as it should.
pub fn opened(dir: &Path) {
    let _ = std::fs::remove_file(opening_note(dir));
}

use super::mailbox::View;
use fini_core::ids::AccountId;

/// A stable string for a view.
pub fn view_key(v: &View) -> String {
    match v {
        View::Search(q) => format!("search:{q}"),
        View::Folder { account, folder } => format!("folder:{account}:{folder}"),
        other => other.title(),
    }
}

pub fn view_from_key(k: &str) -> View {
    if let Some(q) = k.strip_prefix("search:") {
        return View::Search(q.into());
    }
    if let Some(rest) = k.strip_prefix("folder:") {
        if let Some((a, f)) = rest.split_once(':') {
            return View::Folder { account: AccountId::new(a), folder: f.into() };
        }
    }
    [
        View::Inbox,
        View::Important,
        View::Other,
        View::Notifications,
        View::Marketing,
        View::Screener,
        View::Starred,
        View::Snoozed,
        View::Muted,
        View::ScreenedOut,
        View::Allowed,
        View::AgentDrafts,
        View::PossiblyCritical,
        View::Drafts,
        View::Sent,
        View::AllMail,
        View::Outbox,
        View::Attachments,
        View::Calendar,
    ]
    .into_iter()
    .find(|v| v.title() == k)
    .unwrap_or(View::Inbox)
}
