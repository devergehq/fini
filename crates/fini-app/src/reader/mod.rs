//! The reader view (RDR): message cards over fini-render.
//! Logic without GPUI lives here; drawing lives in `crate::views::reader`.
//! Owned by the reader area worker: the shell does not edit this module.
//!
//! The email body is a Blitz bitmap painted inside GPUI's own scene
//! (fini-render, S1 spike), so the palette, shortcut overlay and context
//! menus draw above it (REQ-RDR-07), and a click in the body never moves key
//! focus off the window's root, so `J`, `K`, `E`, `H` and `⌘K` reach the
//! keymap on the first press (REQ-RDR-06).

pub mod fetch;
pub mod find;
pub mod invite;
pub mod pictures;
pub mod select;
pub mod sender;
pub mod source;
pub mod state;

use crate::menus::model::MenuState;
use crate::areas::{Area, Slot};
use crate::state::layout::Mode;
use crate::state::text::TextBuffer;
use crate::views::main::model::{Pane, WindowModel};
use crate::views::main::MainView;
use gpui::{AnyElement, Context};
use fini_mime::raw::RawMode;
use fini_render::readstate::MarkRead;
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
pub const FIND: &str = "fini.find";
pub const FIND_NEXT: &str = "fini.find_next";
pub const FIND_PREVIOUS: &str = "fini.find_previous";
pub const LOAD_IMAGES: &str = "fini.view.load_images";
pub const ORIGINAL_COLOURS: &str = "fini.view.original_colours";

/// Parent of every session's "Open in browser" directory, each named after
/// its process.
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

/// At launch, delete what sessions that are over left behind (REQ-RDR-32). A
/// Fini that still runs, this one too, may have a page open in the browser.
/// A process id used again keeps a left folder until a later launch.
pub(crate) fn delete_left_exports(root: &std::path::Path) {
    let _guard = export_root_lock();
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        if !fini_platform::process::running(pid) {
            let _ = fini_render::export::wipe_session_dir(&e.path());
        }
    }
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
    /// The metadata panel's measured height down to its Thread row (D153);
    /// 0 until the first layout.
    pub(crate) metadata_fit: Rc<std::cell::Cell<f32>>,
    /// The calendar consent sheet was asked for in this window.
    pub(crate) consent: std::cell::Cell<bool>,
    /// The last frame drew this reader's questions (a link's real address,
    /// Open in browser), so they may have the keys.
    pub asking: std::cell::Cell<bool>,
}

impl Default for ReaderArea {
    fn default() -> Self {
        let state = Rc::new(RefCell::new(ReaderState::default()));
        state.borrow_mut().metadata = shared().borrow().metadata_on_open;
        shared().borrow_mut().windows.push(Rc::downgrade(&state));
        ReaderArea { state, metadata_fit: Rc::default(), consent: Default::default(), asking: Default::default() }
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

fn area(w: &WindowModel) -> Option<&ReaderArea> {
    w.areas.iter().find_map(|a| a.as_any()?.downcast_ref::<ReaderArea>())
}

/// Whether Find is open on the conversation this window shows.
pub fn finding(w: &WindowModel) -> bool {
    let Some(a) = area(w) else { return false };
    let s = a.state.borrow();
    s.find.as_ref().is_some_and(|f| Some(&f.thread) == w.focused_thread().as_ref())
}

/// The Find bar's Close button. Esc does it from the field or the reader.
pub fn close_find(w: &mut WindowModel) {
    if let Some(a) = area(w) {
        a.state.borrow_mut().find_close();
    }
    if w.focus == Pane::Find {
        w.focus = Pane::Reader;
    }
}

/// The message in focus in this window's reader, while it shows `thread`.
pub fn focused_in(w: &WindowModel, thread: &fini_core::ids::ThreadId) -> Option<fini_core::ids::MessageId> {
    let s = area(w)?.state.borrow();
    if s.thread.as_ref() != Some(thread) {
        return None;
    }
    s.cards.get(s.focus).map(|c| c.id.clone())
}

/// The Message-ID the source of that message has: a search result that never
/// synced has no message in the mailbox.
pub fn message_id_in(w: &WindowModel, thread: &fini_core::ids::ThreadId) -> Option<String> {
    let s = area(w)?.state.borrow();
    if s.thread.as_ref() != Some(thread) {
        return None;
    }
    s.cards.get(s.focus)?.parsed.header("Message-ID").map(|h| h.value.trim().to_string())
}

/// Whether a message is drawn in its original colours, given whether the user
/// switched it from what Settings opens mail in (REQ-RDR-14).
pub fn shows_original(switched: bool) -> bool {
    (shared().borrow().dark_default == fini_render::darkmode::DarkToggle::Original) != switched
}

/// What the menus take from the reader: when it changes, they are built again.
pub fn menu_facts(w: &WindowModel) -> Option<(fini_core::ids::ThreadId, usize, usize, bool, bool)> {
    let s = area(w)?.state.borrow();
    Some((s.thread.clone()?, s.focus, s.cards.len(), s.can_load_remote(), s.find_active()))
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
        let s = self.state.borrow();
        if s.thread.is_none() || s.thread != w.focused_thread() || s.cards.is_empty() {
            return;
        }
        // The cards are what the commands move through: a search result that
        // never synced has them, and no message in the mailbox.
        state.thread_messages = s.cards.len();
        state.first_message = s.focus == 0;
        state.last_message = s.focus + 1 >= s.cards.len();
        state.blocked_remote = s.can_load_remote();
        state.active_find |= s.find_active();
    }

    fn run(&mut self, w: &mut WindowModel, cmd: &str, arg: Option<&str>) -> bool {
        let Some(thread) = w.focused_thread() else { return false };
        let mut s = self.state.borrow_mut();
        let finding = s.find.as_ref().is_some_and(|f| f.thread == thread);
        match cmd {
            METADATA => {
                s.metadata = !s.metadata;
                true
            }
            RAW_SOURCE => {
                s.toggle_raw();
                true
            }
            // Opens the bar with an empty field; on an open one, what is typed
            // is selected, to type over.
            FIND => {
                if let Some(q) = arg {
                    w.find = TextBuffer::new(q);
                } else if finding {
                    let n = w.find.text.chars().count();
                    w.find.select(0..n);
                } else {
                    w.find = TextBuffer::default();
                }
                s.find_open(thread, Some(&w.find.text));
                // Where the reader is not shown, the conversation opens.
                w.stacked_open |= w.mode() == Mode::Stacked;
                w.focus = Pane::Find;
                true
            }
            FIND_NEXT | FIND_PREVIOUS if finding => {
                s.find_open(thread, Some(&w.find.text));
                s.find_step(cmd == FIND_NEXT);
                true
            }
            LOAD_IMAGES => {
                let i = s.focus;
                s.choose(i, RemoteChoice::LoadOnce);
                true
            }
            "fini.next_message" => {
                s.step(true);
                true
            }
            "fini.previous_message" => {
                s.step(false);
                true
            }
            "fini.expand_all" => {
                s.expand_all();
                true
            }
            "fini.collapse_all" => {
                s.collapse_all();
                true
            }
            "fini.page_down" | "fini.page_up" => {
                s.page(cmd == "fini.page_down");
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
            "fini.escape" | "fini.back" if finding && matches!(w.focus, Pane::Find | Pane::Reader) => {
                s.find_close();
                w.focus = Pane::Reader;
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
                if m.unsorted {
                    let waits = t.inbox.message(&k).is_some_and(|x| x.in_inbox() && x.labels.contains(&fini_core::label::Label::Screener));
                    let place = if waits { "the Screener" } else { c.class.short_name() };
                    return Some(format!("Shown in {place} · {}", c.reason));
                }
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
        if let Some(m) = messages.first() {
            s.remote.results.arrived(&(m.account_id.clone(), thread.clone()));
        }
        for (a, id, bytes) in raw {
            s.remote.raw.insert((a, id), std::sync::Arc::new(bytes));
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

/// The newest message of `thread` that counts and is not a draft, when it was fetched for
/// a search result that never synced and its account is still here.
pub fn fetched(w: &crate::views::main::model::SharedRef, thread: &fini_core::ids::ThreadId) -> Option<fini_core::mail::Message> {
    let sh = shared();
    let s = sh.borrow();
    let mail: Vec<_> = s.remote.threads.get(thread)?.iter().filter(|m| !m.labels.contains(&fini_core::label::Label::Draft)).collect();
    let m = fini_core::mail::that_count(mail, |m| m.is_away()).into_iter().max_by_key(|m| m.date_ms)?;
    w.borrow().mailbox.account(&m.account_id).is_some().then(|| m.clone())
}

/// The message `id` of `account`, when it was fetched for a search result.
pub fn fetched_message(account: &fini_core::ids::AccountId, id: &fini_core::ids::MessageId) -> Option<fini_core::mail::Message> {
    let sh = shared();
    let s = sh.borrow();
    s.remote.threads.values().flatten().find(|m| m.id == *id && m.account_id == *account).cloned()
}

/// The source of message `id` of `account`, when it was fetched for a search
/// result: it is not asked for again (REQ-PRV-40).
pub fn fetched_source(account: &fini_core::ids::AccountId, id: &fini_core::ids::MessageId) -> Option<std::sync::Arc<Vec<u8>>> {
    shared().borrow().remote.raw.get(&(account.clone(), id.clone())).cloned()
}

/// Sources the reader asked for since the last call (REQ-PRV-40).
pub fn take_wanted_bodies() -> Vec<(fini_core::ids::AccountId, fini_core::ids::MessageId)> {
    std::mem::take(&mut shared().borrow_mut().remote.wanted)
}

/// Ask for a message's source unless it is on its way or gone. `user`: the
/// user just opened it, so an earlier failure doesn't count. False when it
/// will not come.
pub fn want_body(account: &fini_core::ids::AccountId, id: &fini_core::ids::MessageId, user: bool) -> bool {
    let sh = shared();
    let r = &mut sh.borrow_mut().remote;
    let k = (account.clone(), id.clone());
    if r.bodies.wants(&k, user) {
        r.bodies.start(k.clone());
        r.wanted.push(k.clone());
    }
    r.bodies.in_flight(&k)
}

/// Sources that could not be fetched. The reader says so
/// ([`fetch::Asks::has_failed`]); the caller redraws.
pub fn bodies_failed(failed: &[(fini_core::ids::AccountId, fini_core::ids::MessageId, fetch::Why)]) {
    let sh = shared();
    let r = &mut sh.borrow_mut().remote;
    for (a, m, why) in failed {
        let ok = r.synced.get(a).copied();
        r.bodies.failed(&(a.clone(), m.clone()), *why, ok);
    }
}

/// When each account last synced. An account that has synced since a failure
/// is back online: what failed is asked for again if it is on screen, or if a
/// reply or forward still lacks it (`lacked`).
pub fn accounts_synced(ok: std::collections::HashMap<fini_core::ids::AccountId, u64>, lacked: Vec<(fini_core::ids::AccountId, fini_core::ids::MessageId)>) {
    if shared().borrow().remote.synced == ok {
        return;
    }
    let mut on_screen: std::collections::HashSet<_> = states().iter().flat_map(|s| s.borrow().cards.iter().map(|c| (c.account.clone(), c.id.clone())).collect::<Vec<_>>()).collect();
    on_screen.extend(lacked);
    let due = {
        let sh = shared();
        let r = &mut sh.borrow_mut().remote;
        // A due result is asked for by the search that has it selected.
        r.results.synced(&ok, |_| true);
        let due = r.bodies.synced(&ok, |k| on_screen.contains(k));
        r.synced = ok;
        due
    };
    for (a, m) in due {
        want_body(&a, &m, false);
    }
}

/// Sources arrived: every reader showing one of these messages reloads its thread.
pub fn bodies_arrived(ids: &[(fini_core::ids::AccountId, fini_core::ids::MessageId)]) {
    if ids.is_empty() {
        return;
    }
    ids.iter().for_each(|k| shared().borrow_mut().remote.bodies.arrived(k));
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
    pictures::forget(None);
    for st in states() {
        st.borrow_mut().thread = None;
    }
    true
}

/// Settings changed: when an opened message is marked read (REQ-RDR-29), in the
/// windows already open too.
pub fn apply_mark_read(setting: MarkRead) {
    configure(|s| s.mark_read = setting);
    for st in states() {
        if let Some(t) = st.borrow_mut().tracker.as_mut() {
            t.setting = setting;
        }
    }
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
        pictures::forget(None);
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

/// A search result could not be fetched: it is asked for again when it is
/// selected again, or once its account is back online.
pub fn remote_failed(account: &fini_core::ids::AccountId, thread: &fini_core::ids::ThreadId, why: fetch::Why) {
    let sh = shared();
    let r = &mut sh.borrow_mut().remote;
    let ok = r.synced.get(account).copied();
    r.results.failed(&(account.clone(), thread.clone()), why, ok);
}
