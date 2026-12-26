//! The reader view (RDR): message cards over fini-render.
//! Logic without GPUI lives here; drawing lives in `crate::views::reader`.
//! Owned by the reader area worker: the shell does not edit this module.
//!
//! The email body is a Blitz bitmap painted inside GPUI's own scene
//! (fini-render, S1 spike), so the palette, shortcut overlay and context
//! menus draw above it (REQ-RDR-07), and a click in the body never moves key
//! focus off the window's root, so `J`, `K`, `E`, `H` and `⌘K` reach the
//! keymap on the first press (REQ-RDR-06).

pub mod invite;
pub mod select;
pub mod source;
pub mod state;

use crate::menus::model::MenuState;
use crate::areas::{Area, Slot};
use crate::views::main::model::WindowModel;
use crate::views::main::MainView;
use gpui::{AnyElement, Context};
use fini_mime::raw::RawMode;
use fini_render::remote::RemoteChoice;
use state::ReaderState;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub use source::{BodySource, MemorySource};
pub use state::{shared, ReaderShared};

/// Commands the reader handles itself.
pub const METADATA: &str = "fini.view.metadata";
pub const RAW_SOURCE: &str = "fini.view.raw_source";
pub const LOAD_IMAGES: &str = "fini.view.load_images";
pub const ORIGINAL_COLOURS: &str = "fini.view.original_colours";

/// Parent of every session's "Open in browser" directory; wiped at launch.
pub fn export_root() -> PathBuf {
    std::env::temp_dir().join("fini-open-in-browser")
}

/// Serialises changes to [`export_root`] within this process (the launch cleanup, and
/// tests that seed a previous session's directory).
#[doc(hidden)]
pub fn export_root_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Change the app-wide reader collaborators (body source, policy, engine …).
pub fn configure(f: impl FnOnce(&mut ReaderShared)) {
    f(&mut shared().borrow_mut());
}

/// Delete this session's exports (on quit, REQ-RDR-32).
pub fn quit_cleanup() {
    let dir = shared().borrow().export_dir.clone();
    let _ = fini_render::export::wipe_session_dir(&dir);
}

pub struct ReaderArea {
    pub state: Rc<RefCell<ReaderState>>,
    pub(crate) images: Rc<RefCell<crate::views::reader::ImageCache>>,
    /// The metadata panel's measured height down to its Thread row (D153);
    /// 0 until the first layout.
    pub(crate) metadata_fit: Rc<std::cell::Cell<f32>>,
    /// The calendar consent sheet was asked for in this window.
    pub(crate) consent: std::cell::Cell<bool>,
}

impl Default for ReaderArea {
    fn default() -> Self {
        let state = Rc::new(RefCell::new(ReaderState::default()));
        state.borrow_mut().metadata = shared().borrow().metadata_on_open;
        shared().borrow_mut().windows.push(Rc::downgrade(&state));
        ReaderArea { state, images: Rc::default(), metadata_fit: Rc::default(), consent: Default::default() }
    }
}

/// The reader state of every open window, oldest first.
pub fn states() -> Vec<Rc<RefCell<ReaderState>>> {
    let sh = shared();
    let mut s = sh.borrow_mut();
    s.windows.retain(|w| w.strong_count() > 0);
    s.windows.iter().filter_map(|w| w.upgrade()).collect()
}

impl ReaderArea {
    /// This window's reader state (tests and the integration layer read it).
    pub fn state(&self) -> Rc<RefCell<ReaderState>> {
        self.state.clone()
    }
}

impl Area for ReaderArea {
    fn name(&self) -> &'static str {
        "reader"
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }

    fn menu_state(&self, w: &WindowModel, state: &mut MenuState) {
        state.text_selection |= self.text_to_copy(w).is_some();
    }

    fn run(&mut self, w: &mut WindowModel, cmd: &str, _arg: Option<&str>) -> bool {
        // Escape on the consent sheet is Not now.
        if self.consent.get() && matches!(cmd, "fini.escape" | "fini.back") {
            self.consent.set(false);
            if invite::desk().borrow_mut().sheet.take().is_some() {
                return true;
            }
        }
        if w.focused_thread().is_none() {
            return false;
        }
        let mut s = self.state.borrow_mut();
        match cmd {
            METADATA => {
                s.metadata = !s.metadata;
                true
            }
            RAW_SOURCE => {
                s.toggle_raw();
                true
            }
            LOAD_IMAGES => {
                let i = s.focus;
                s.choose(i, RemoteChoice::LoadOnce);
                true
            }
            // The shell keeps the per-message toggle (`WindowModel::original`);
            // the view re-renders from it.
            ORIGINAL_COLOURS => false,
            "fini.escape" | "fini.back" if s.raw.is_some() || s.confirm.is_some() || s.export_warning.is_some() => {
                s.raw = None;
                s.confirm = None;
                s.export_warning = None;
                true
            }
            _ => false,
        }
    }

    fn render(&self, slot: Slot, w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
        match slot {
            Slot::Reader => Some(crate::views::reader::render(self, w, cx)),
            Slot::Overlay if self.consent.get() => crate::views::reader::invite::sheet(w, cx),
            _ => None,
        }
    }
}

/// The metadata panel's "Classified as" line (REQ-USR-12): the class and
/// the deciding source (rule, sender memory, header heuristic, detector or
/// agent) from `MessageMeta.classification.reason`. Without the integration
/// there is no line: the shell's mailbox is never a second source.
pub fn classified_as(message: &fini_core::ids::MessageId, shell_class: Option<fini_core::class::MailClass>) -> Option<String> {
    if let Some(hub) = crate::integration::hub() {
        let t = hub.triage.lock().unwrap();
        let accounts: Vec<fini_core::ids::AccountId> = t.inbox.accounts.keys().cloned().collect();
        for account in accounts {
            let k = fini_triage::MessageKey { account, message: message.clone() };
            if let Some(m) = t.inbox.meta(&k) {
                // A Reclassify on the thread (stage 1) decides over the
                // message's pipeline verdict; say so in the pipeline's words.
                let over = t
                    .inbox
                    .thread_keys()
                    .find(|tk| tk.account == k.account && t.inbox.thread_messages(tk).iter().any(|x| x.id == *message))
                    .and_then(|tk| t.inbox.thread(tk))
                    .and_then(|th| th.class_override);
                if let Some(c) = over {
                    return Some(format!("Classified as {} · Reclassified by you as {}", c.short_name(), c.short_name()));
                }
                let c = &m.classification;
                return Some(format!("Classified as {} · {}", c.class.short_name(), c.reason));
            }
        }
    }
    let _ = shell_class;
    None
}

/// The raw view's two modes, for the toggle's label.
pub fn raw_mode_label(m: RawMode) -> &'static str {
    match m {
        RawMode::Exact => "Exact",
        RawMode::Decoded => "Decoded",
    }
}

/// A provider thread arrived for a search result: keep it, and make every
/// reader already showing that thread (with nothing to show) load it.
pub fn remote_arrived(thread: fini_core::ids::ThreadId, messages: Vec<fini_core::mail::Message>, raw: Vec<(fini_core::ids::AccountId, fini_core::ids::MessageId, Vec<u8>)>) {
    {
        let sh = shared();
        let mut s = sh.borrow_mut();
        s.remote.fetching.remove(&thread);
        for (a, id, bytes) in raw {
            s.remote.raw.insert((a, id), bytes);
        }
        s.remote.threads.insert(thread.clone(), messages);
    }
    for st in states() {
        let mut st = st.borrow_mut();
        if st.thread.as_ref() == Some(&thread) && st.cards.is_empty() {
            st.thread = None;
        }
    }
}

/// Sources the reader asked for since the last call (REQ-PRV-40).
pub fn take_wanted_bodies() -> Vec<(fini_core::ids::AccountId, fini_core::ids::MessageId)> {
    std::mem::take(&mut shared().borrow_mut().remote.wanted)
}

/// Sources arrived: every reader showing one of these messages reloads its thread.
/// Each message is asked for once per launch.
pub fn bodies_arrived(ids: &[(fini_core::ids::AccountId, fini_core::ids::MessageId)]) {
    if ids.is_empty() {
        return;
    }
    for st in states() {
        let mut st = st.borrow_mut();
        if st.cards.iter().any(|c| ids.iter().any(|(a, m)| *a == c.account && *m == c.id)) {
            st.thread = None;
        }
    }
}

/// The remote-content setting changed (REQ-SET-26, D167): hold the new
/// mode and show every open thread afresh under it. False if it was already
/// in force.
pub fn set_remote_mode(mode: fini_render::remote::RemoteMode) -> bool {
    {
        let sh = shared();
        let mut s = sh.borrow_mut();
        if s.policy.mode == mode {
            return false;
        }
        s.policy.mode = mode;
    }
    for st in states() {
        st.borrow_mut().thread = None;
    }
    true
}

/// Settings changed: the remote-content mode and exception rows
/// (REQ-SET-26, REQ-SET-22). Open threads are shown afresh if either changed.
pub fn apply_remote_settings(s: &crate::settings::Settings) -> bool {
    let rows = {
        let sh = shared();
        let mut r = shared_rows(&sh.borrow(), s);
        let same = r == sh.borrow().exceptions;
        if same {
            None
        } else {
            sh.borrow_mut().exceptions = std::mem::take(&mut r);
            Some(())
        }
    };
    let mode = set_remote_mode(s.remote_mode());
    if rows.is_some() && !mode {
        for st in states() {
            st.borrow_mut().thread = None;
        }
    }
    rows.is_some() || mode
}

/// The settings' exception rows, plus any the banner added that settings
/// has not taken yet (so a re-apply in between does not drop them).
fn shared_rows(r: &ReaderShared, s: &crate::settings::Settings) -> Vec<crate::settings::model::RemoteException> {
    let mut rows = s.privacy.remote_content_exceptions.clone();
    for n in &r.new_exceptions {
        if !rows.iter().any(|e| e.kind == n.kind && e.value == n.value && e.account == n.account) {
            rows.push(n.clone());
        }
    }
    rows
}

/// Rows the reader's banner added since the last call, for settings to
/// keep (REQ-SET-22). The settings store writes them to disk.
pub fn take_new_exceptions() -> Vec<crate::settings::model::RemoteException> {
    std::mem::take(&mut shared().borrow_mut().new_exceptions)
}

/// The theme's reader colours changed (REQ-RDR-34): bodies opened from now
/// on use them. True if they changed.
pub fn set_ink(ink: fini_render::render::ReaderInk) -> bool {
    let sh = shared();
    let mut s = sh.borrow_mut();
    if s.ink == ink {
        return false;
    }
    s.ink = ink;
    true
}

/// A provider fetch failed: a later open may try again.
pub fn remote_failed(thread: &fini_core::ids::ThreadId) {
    shared().borrow_mut().remote.fetching.remove(thread);
}

/// Whether the reader holds, or is fetching, `thread` from a provider.
pub fn remote_known(thread: &fini_core::ids::ThreadId) -> bool {
    let sh = shared();
    let s = sh.borrow();
    s.remote.threads.contains_key(thread) || s.remote.fetching.contains(thread)
}
