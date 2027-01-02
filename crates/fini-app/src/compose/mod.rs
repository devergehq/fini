//! Compose (CMP): editor, recipients, send, signatures, drafts.
//! Logic without GPUI lives here; drawing lives in `crate::views::compose`.
//! Owned by the compose area worker: the shell does not edit this module.
//!
//! The shell's compose host holds the body and one header-field buffer
//! (`Draft::recipients`), and decides where a draft is shown. Everything
//! else about a message — every recipient field, subject, From, signature,
//! quote, attachments, threading, the provider draft and the send — is a
//! [`composer::Composer`] in the [`engine::ComposeEngine`] shared by every
//! window. [`ComposeArea`] keeps the two in step and handles 05's commands
//! before the shell does.

pub mod addr;
pub mod back;
pub mod composer;
pub mod contacts;
pub mod copies;
pub mod elsewhere;
pub mod engine;
pub mod identity;
pub mod kept;
pub mod kept_write;
pub mod markdown;
pub mod mime;
pub mod original;
pub mod outbox_write;
pub mod quit;
pub mod quote;
pub mod quote_remote;
pub mod removal;
pub mod reopen;
pub mod rest;
pub mod signature;
pub mod sig_fetch;
pub mod sig_images;
pub mod sig_render;
pub mod spell;
pub mod store;
pub mod whole;

pub use engine::{install_human, job_futures, pump, Backend, ComposeEngine, EngineRef, JobFuture};

use crate::areas::{Area, Slot};
use crate::reader::sender::Late;
use crate::state::compose::{ComposeFocus, Draft as HostDraft, Quote as HostQuote};
use crate::state::layout::WindowKind;
use crate::state::mailbox::View;
use crate::state::text::TextBuffer;
use crate::state::toast::{Toast, Undoes};
use crate::views::main::model::{ComposeHost, Dialog, Pane, Placement, Request, Shared, SharedRef, WindowModel};
use crate::views::main::MainView;
use composer::{ComposerId, Field, Kind, SigState};
use engine::{DraftRef, OpenDraft, Picker, PickerKind, QuitState};
use gpui::{AnyElement, Context};
use fini_core::ids::{AccountId, DraftId, ThreadId};
use fini_core::label::Label;
use fini_core::security::phishing::reply_question;
use fini_core::triage::TriageAction;
use fini_core::undo::UndoEntry;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

thread_local! {
    static ENGINES: RefCell<Vec<(Weak<RefCell<Shared>>, EngineRef)>> = const { RefCell::new(Vec::new()) };
}

/// The compose engine for a set of windows (one per `Shared`).
pub fn engine(shared: &SharedRef) -> EngineRef {
    ENGINES.with(|e| {
        let mut v = e.borrow_mut();
        v.retain(|(w, _)| w.strong_count() > 0);
        if let Some((_, eng)) = v.iter().find(|(w, _)| w.upgrade().is_some_and(|s| Rc::ptr_eq(&s, shared))) {
            return eng.clone();
        }
        let eng: EngineRef = Rc::new(RefCell::new(ComposeEngine::default()));
        v.push((Rc::downgrade(shared), eng.clone()));
        eng
    })
}

/// Startup: persist held and queued sends in the app's store file
/// (fini-store's outbox once it exists).
/// App startup for compose: the send permission (D119), the on-disk
/// Outbox, and the driver that runs provider calls on the app's tokio
/// executor and applies their results on the UI thread.
pub fn boot(cx: &mut gpui::App, shared: &SharedRef, human: Option<fini_core::HumanCaller>) {
    if let Some(h) = human {
        install_human(h);
    }
    let results = keep_drafts(cx, shared, crate::settings::support_dir().join("drafts.json"));
    // After the drafts: of two lines, the banner shows the last.
    use_file_store(shared, crate::settings::support_dir().join(store::FILE));
    drive(cx, shared, results);
}

/// Run the engine's calls and writes on the app's tokio executor, and apply
/// their results on the UI thread as they come.
pub fn drive(cx: &mut gpui::App, shared: &SharedRef, results: Rc<quit::Results>) {
    let acx = cx.to_async();
    let weak = Rc::downgrade(shared);
    crate::views::compose::set_driver(Rc::new(move |eng: &EngineRef| {
        for f in job_futures(eng) {
            let handle = results.run(f);
            let results = results.clone();
            let eng = eng.clone();
            let weak = weak.clone();
            acx.spawn(async move |cx| {
                let _ = handle.await;
                // One the quit hook took already is not here any more.
                while let Some(done) = results.take() {
                    eng.borrow_mut().apply(done);
                    // A send-as list seeds Settings at once, whether or not a
                    // composer is open (D174); the settings poll writes it.
                    if let Some(shared) = weak.upgrade() {
                        sync_signatures(&shared, &eng);
                        fill_arrived(&shared, &eng);
                    }
                    crate::views::compose::kick(&eng);
                    cx.update(|cx| {
                        // A fetched draft opens now, not at the next tick, and
                        // so does the toast of a message that is saved.
                        if let Some(shared) = weak.upgrade().filter(|_| { let e = eng.borrow(); e.has_opened() || e.has_filled() || e.toast_begins() || !e.notices.is_empty() }) {
                            crate::views::compose::tick_app(cx, &shared);
                        }
                        cx.refresh_windows()
                    });
                }
            })
            .detach();
        }
    }));
}

/// Seed Settings' signature rows from the send-as lists that arrived since
/// the last call, then hand compose Settings' signatures (D174) and the
/// name each From address is sent under (D183). Returns
/// whether Settings changed.
pub fn sync_signatures(shared: &SharedRef, eng: &EngineRef) -> bool {
    // Called from inside a borrow of the shell (a command run while the
    // window reads it): leave the seeds for the next call.
    let Ok(mut s) = shared.try_borrow_mut() else { return false };
    let seeds = eng.borrow_mut().take_seeds();
    let mut changed = false;
    let (rows, names) = {
        for (account, list) in &seeds {
            changed |= s.settings.apply_send_as(account.as_str(), list);
        }
        (s.settings.compose_signatures(), s.settings.from_names())
    };
    drop(s);
    let mut e = eng.borrow_mut();
    e.set_signatures(rows);
    e.set_from_names(names);
    changed
}

/// Open what the last quit kept in `path`, and save or keep every unsaved
/// draft at this one (REQ-CMP-56). Before the hooks that save the windows
/// and install an update, which run in the order they were added.
pub fn keep_drafts(cx: &mut gpui::App, shared: &SharedRef, path: std::path::PathBuf) -> Rc<quit::Results> {
    let dir = path.parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
    let before = copies::before(&dir);
    let read = engine(shared).borrow_mut().keep_drafts_in(path);
    if !read {
        let some = !engine(shared).borrow().kept.is_empty();
        let line = if some { kept::SOME_UNREADABLE } else { kept::UNREADABLE };
        copies::noticed(shared, &dir, &before, line);
        crate::views::main::model::notice(shared, line.into());
    }
    let results = results(cx);
    let (at_quit, r) = (shared.clone(), results.clone());
    cx.on_app_quit(move |cx| {
        at_quit.borrow().when_here.log_at_quit();
        if let Err(e) = quit::before_quit(cx, &at_quit, &r, quit::WAIT) {
            tracing::error!(kind = ?e.kind(), "quit: a draft was neither saved nor kept");
        }
        async {}
    })
    .detach();
    results
}

struct ResultsGlobal(Rc<quit::Results>);
impl gpui::Global for ResultsGlobal {}

/// Where the app's provider calls for compose arrive.
fn results(cx: &mut gpui::App) -> Rc<quit::Results> {
    if !cx.has_global::<ResultsGlobal>() {
        cx.set_global(ResultsGlobal(Rc::default()));
    }
    cx.global::<ResultsGlobal>().0.clone()
}

/// The drafts the last quit left on this Mac, each with the name its window
/// was saved under, ready to be shown.
pub fn kept_hosts(shared: &SharedRef) -> Vec<(String, HostDraft)> {
    if shared.borrow().settings.unopened {
        // Whose they are is not known: they stay in the file for the next start.
        return vec![];
    }
    let eng = engine(shared);
    let mut e = eng.borrow_mut();
    let s = shared.borrow();
    let ids = e.kept_drafts(|a| s.settings.account(a.as_str()).map(|a| a.from_addresses()));
    ids.into_iter()
        .filter_map(|id| {
            let c = e.get(id)?;
            let (key, d) = (c.message_id.clone(), host_draft(c));
            e.hosts.insert(d.id, id);
            Some((key, d))
        })
        .collect()
}

/// Whether the file of kept drafts is in use. Not if it can't be read and
/// can't be set aside either: it stays as it is, for the next start.
pub fn keeps_drafts(shared: &SharedRef) -> bool {
    engine(shared).borrow().kept_file.is_some()
}

/// The name a window's unsaved draft is kept under.
pub fn kept_key(shared: &SharedRef, host: &HostDraft) -> Option<String> {
    let eng = engine(shared);
    let e = eng.borrow();
    e.kept_key(*e.hosts.get(&host.id)?)
}

pub fn use_file_store(shared: &SharedRef, path: std::path::PathBuf) {
    use_store(shared, store::JsonFileStore::new(path));
}

/// Take up the messages of this Outbox, and say what could not be read.
pub fn use_store(shared: &SharedRef, store: store::JsonFileStore) {
    let dir = store.folder().to_path_buf();
    let before = copies::before(&dir);
    let say = engine(shared).borrow_mut().set_store(Box::new(store));
    if let Some(line) = say {
        copies::noticed(shared, &dir, &before, line);
        crate::views::main::model::notice(shared, line.into());
    }
}

/// The engine's side of the periodic tick, needing no window and no
/// composer on screen (D168): holds left from the last run are looked at
/// once (REQ-CMP-40), drafts autosave, expired holds are released (or found
/// overdue), and the shared undo stack follows. Returns whether holds were
/// resumed, so a window puts their countdown up.
pub fn tick_engine(shared: &SharedRef, eng: &EngineRef) -> bool {
    if shared.borrow().settings.unopened {
        return false;
    }
    fill_arrived(shared, eng);
    let (resume, released) = {
        let mut e = eng.borrow_mut();
        let s = shared.borrow();
        e.follow(&s.mailbox, |a| s.settings.account(a.as_str()).map(|a| a.from_addresses()));
        e.check_noted(|a, m| s.mailbox.messages.get(m).is_some_and(|x| x.account_id == *a));
        drop(s);
        let resume = if e.recovered { vec![] } else { e.recover() };
        e.autosave();
        e.tidy_opened();
        let released = e.release_due(false);
        e.toasts_shown();
        (resume, released)
    };
    // What the person has to know of a message or a draft (D268).
    let lines = std::mem::take(&mut eng.borrow_mut().notices);
    lines.into_iter().for_each(|l| crate::views::main::model::notice(shared, l));
    {
        let mut s = shared.borrow_mut();
        for (key, account, at) in &resume {
            s.mailbox.undo.push(UndoEntry::SendHold { account: account.clone(), draft: DraftId::new(key.clone()), release_at_ms: *at });
        }
        for k in &released {
            s.mailbox.undo.remove_send_hold(&DraftId::new(k.clone()));
        }
    }
    crate::views::compose::kick(eng);
    !resume.is_empty()
}

/// Put the originals that were read in their composers. Whether a sender is
/// confirmed depends on the people known here, so the engine cannot tell.
pub fn fill_arrived(shared: &SharedRef, eng: &EngineRef) {
    loop {
        let Some((id, o, headers)) = eng.borrow_mut().take_arrived() else { return };
        let m = shared.borrow().mailbox.messages.get(&o.message).filter(|m| m.account_id == o.account).cloned();
        let m = m.or_else(|| crate::reader::fetched_message(&o.account, &o.message));
        let sender = m.as_ref().map_or(Late::Unknown, |m| crate::reader::sender::late(shared, m, &headers));
        eng.borrow_mut().fill_original(id, *o, m.as_ref(), sender);
    }
}

/// Put a held send on the undo stack, or let it go now when undo-send is off.
fn undoable(w: &WindowModel, eng: &EngineRef, account: &AccountId, key: &str, release_at_ms: i64) {
    if eng.borrow().settings.undo_secs == 0 {
        // This one is due now; one held from before the delay was
        // turned off keeps its time and its Undo.
        eng.borrow_mut().release_due(false);
    } else {
        let mut s = w.shared.borrow_mut();
        s.mailbox.undo.push(UndoEntry::SendHold { account: account.clone(), draft: DraftId::new(key), release_at_ms });
        s.mailbox.redo.clear();
    }
}

/// "Email my answer" went into its hold: undo and the countdown toast, as for
/// a message sent from a composer (REQ-ATT-41).
pub fn held(w: &mut WindowModel, eng: &EngineRef, account: &AccountId, key: &str, release_at_ms: i64) {
    undoable(w, eng, account, key, release_at_ms);
    toast_once_saved(w, eng, key);
    crate::views::compose::kick(eng);
}

/// The toast of the send `key` comes up in this window once the Outbox's file
/// has the message, at once if it has it already (REQ-CMP-38).
fn toast_once_saved(w: &mut WindowModel, eng: &EngineRef, key: &str) {
    w.awaits_toast = Some(key.to_string());
    countdown(w, eng, false);
}

/// The toast of a send (REQ-CMP-28): the countdown, then "Sending…" until the
/// provider answers, then what became of it. `start` puts it up (a send, or
/// holds resumed at launch). Main windows always carry it (a compose window
/// closes on Send); other windows only one they showed, so a thread window
/// does not grow one (D168). A newer toast has its time first, and the send's
/// comes back after it.
pub fn countdown(w: &mut WindowModel, eng: &EngineRef, start: bool) {
    let e = eng.borrow();
    let begins = w.awaits_toast.take_if(|k| !e.toast_waits(k)).filter(|k| e.settings.undo_secs > 0 && e.sends.iter().any(|s| s.key == *k));
    let start = start || begins.is_some();
    let shown = w.toast.as_ref().and_then(|t| t.send_key()).map(str::to_string);
    let covered = w.toast.is_some() && shown.is_none();
    if shown.is_some() {
        w.following = shown.clone(); // also a toast handed over by another window
    }
    if begins.is_some() {
        w.following = begins;
    }
    let next = if let Some(s) = e.counting_down().filter(|_| start || w.following.is_some() || w.kind == WindowKind::Viewer) {
        w.following = Some(s.key.clone());
        if covered && !start {
            return;
        }
        Some(Toast::sending(((s.release_at_ms - e.now()).max(0) + 999) / 1000, &s.key))
    } else {
        let Some(key) = w.following.clone().filter(|_| !covered) else { return };
        let next = e.after_hold(&key);
        if !next.as_ref().is_some_and(|t| t.send_key().is_some()) {
            w.following = None;
        }
        next
    };
    if w.toast.as_deref() != next.as_deref() || shown.as_deref() != next.as_ref().and_then(|t| t.send_key()) {
        w.toast = next;
    }
}

/// Where a composer is shown in a window.
#[derive(Default)]
pub struct ComposeArea {
    active: Cell<Option<ComposerId>>,
    was_focused: Cell<bool>,
    /// Drafts this window asked for (REQ-CMP-47).
    asked: RefCell<Vec<Asked>>,
}

struct Asked {
    token: u64,
    find: DraftRef,
    account: AccountId,
    /// Its conversation in Gmail.
    thread: Option<String>,
    /// The conversation that was in focus.
    from: Option<ThreadId>,
}

const OPENING: &str = "Opening draft…";

/// Say that a draft can't be opened, with the way to its conversation in
/// Gmail. An account of another kind has none (D218).
fn not_opened(shared: &SharedRef, account: &AccountId, thread: Option<&str>) {
    let (gmail, link) = {
        let s = shared.borrow();
        let a = s.mailbox.account(account).map(|a| &a.account);
        let gmail = a.is_some_and(|a| a.provider == fini_core::account::ProviderKind::Gmail);
        (gmail, a.zip(thread).and_then(|(a, t)| crate::views::main::copy::gmail_link(a, &ThreadId::new(t))))
    };
    shared.borrow_mut().not_opened = link;
    crate::views::main::model::notice(shared, if gmail { elsewhere::not_shown() } else { elsewhere::NOT_OPENED.into() });
}

/// This window's composer waits for the answer about a draft's formatting.
pub fn asks(w: &WindowModel) -> bool {
    let eng = engine(&w.shared);
    let e = eng.borrow();
    w.compose.as_ref().and_then(|h| e.hosts.get(&h.draft.id)).and_then(|id| e.get(*id)).is_some_and(|c| c.asks())
}

/// The person left the conversation an inline reply is for: the reply is
/// saved and closes, to open again with its conversation (REQ-CMP-04).
/// False when it stays, as its text would be nowhere else.
pub fn leave_reply(w: &mut WindowModel) -> bool {
    let eng = engine(&w.shared);
    crate::areas::with_area(w, |a: &mut ComposeArea, w| {
        a.link(w, &eng);
        a.leave(w, &eng)
    })
    .unwrap_or(false)
}

/// The conversation an inline reply is for is gone for good: the reply goes
/// on in a window of its own (D205).
pub fn reply_alone(w: &mut WindowModel) {
    let eng = engine(&w.shared);
    crate::areas::with_area(w, |a: &mut ComposeArea, w| {
        a.link(w, &eng);
        if let Some(draft) = a.pop_out(w, &eng) {
            let typing = std::mem::replace(&mut w.focus, Pane::List) == Pane::Compose;
            w.requests.push(Request::ReplyAlone { draft, typing });
        }
    });
}

/// ⌘V with an image on the pasteboard: an inline `cid:` part at the cursor of
/// the window's active composer (REQ-CMP-22). Returns the cid.
pub fn paste_image(w: &mut WindowModel, mime: &str, bytes: Vec<u8>) -> Option<String> {
    let eng = engine(&w.shared);
    crate::areas::with_area(w, |a: &mut ComposeArea, w| {
        a.link(w, &eng);
        let id = a.active.get()?;
        let cid = eng.borrow_mut().paste_image(id, mime, bytes);
        a.push(w, &eng);
        cid
    })
    .flatten()
}

/// After a key press: what was typed reaches the composer behind the window,
/// so it is saved in time (REQ-CMP-09), whether or not a command ran.
pub fn typed(w: &mut WindowModel) {
    let eng = engine(&w.shared);
    let changed = {
        let e = eng.borrow();
        let Some(host) = &w.compose else { return };
        let Some(c) = e.hosts.get(&host.draft.id).and_then(|id| e.get(*id)) else { return };
        c.body != host.draft.body.text || c.field_text(c.field) != host.draft.recipients.text
    };
    if !changed {
        return;
    }
    crate::areas::with_area(w, |a: &mut ComposeArea, w| a.link(w, &eng));
    crate::views::compose::kick(&eng);
    eng.borrow().wake();
}

/// Take the composer's request for the system file picker
/// (`fini.compose.attach` with no paths).
pub fn take_file_picker_request(w: &WindowModel) -> bool {
    std::mem::take(&mut engine(&w.shared).borrow_mut().want_file_picker)
}

/// Which part of the window's composer has key focus: "from", "to", "cc",
/// "bcc", "subject", "body" or "quote"; None when the composer does not
/// (accessibility and the interaction tests read this, never set it).
pub fn focused_field(w: &WindowModel) -> Option<&'static str> {
    let host = w.compose.as_ref().filter(|_| w.focus == Pane::Compose)?;
    Some(match host.draft.focus {
        ComposeFocus::Body => "body",
        ComposeFocus::Quote => "quote",
        ComposeFocus::From => "from",
        ComposeFocus::Recipients => {
            let eng = engine(&w.shared);
            let e = eng.borrow();
            let f = e.hosts.get(&host.draft.id).and_then(|id| e.get(*id)).map(|c| c.field).unwrap_or(Field::To);
            match f {
                Field::To => "to",
                Field::Cc => "cc",
                Field::Bcc => "bcc",
                Field::Subject => "subject",
            }
        }
    })
}

/// The window's composer is showing its preview (REQ-CMP-18, D165).
pub fn previewing(w: &WindowModel) -> bool {
    let Some(host) = w.compose.as_ref() else { return false };
    let eng = engine(&w.shared);
    let e = eng.borrow();
    e.hosts.get(&host.draft.id).and_then(|id| e.get(*id)).is_some_and(|c| c.preview)
}

/// The next undo in the body makes the signature one block again.
pub fn signature_opened(w: &WindowModel) -> bool {
    let Some(host) = w.compose.as_ref() else { return false };
    let eng = engine(&w.shared);
    let e = eng.borrow();
    e.hosts.get(&host.draft.id).and_then(|id| e.get(*id)).is_some_and(|c| c.sig_undo)
}

/// The Subject of the window's composer.
pub fn subject(w: &WindowModel) -> Option<String> {
    let host = w.compose.as_ref()?;
    let eng = engine(&w.shared);
    let e = eng.borrow();
    e.hosts.get(&host.draft.id).and_then(|id| e.get(*id)).map(|c| c.subject.clone())
}

/// The From address of the window's composer.
pub fn from_address(w: &WindowModel) -> Option<String> {
    let host = w.compose.as_ref()?;
    let eng = engine(&w.shared);
    let e = eng.borrow();
    e.hosts.get(&host.draft.id).and_then(|id| e.get(*id)).map(|c| c.from.clone())
}

/// A draft filled from a `mailto:` link, for a window to show. `None`: the
/// link cannot be read.
pub fn from_link(shared: &SharedRef, url: &str, account: &AccountId) -> Option<HostDraft> {
    let eng = engine(shared);
    let mut e = eng.borrow_mut();
    let id = e.mailto(url, account)?;
    let d = host_draft(e.get(id)?);
    e.hosts.insert(d.id, id);
    Some(d)
}

/// A new message with no mail window to show it in: from the default account,
/// or else from the first. None without an account.
pub fn new_message(shared: &SharedRef) -> Option<HostDraft> {
    let account = link_account(shared, true)?;
    let eng = engine(shared);
    let mut e = eng.borrow_mut();
    let id = e.new_message(&account);
    let d = host_draft(e.get(id)?);
    e.hosts.insert(d.id, id);
    Some(d)
}

/// Mailbox › Go Offline and Go Online.
pub fn toggle_offline(shared: &SharedRef) {
    crate::views::main::model::flip_online(shared);
    let online = !shared.borrow().mailbox.offline_by_choice;
    let eng = engine(shared);
    eng.borrow_mut().set_online(online);
    tick_engine(shared, &eng);
}

/// The account a link from macOS is written from: the default for new mail
/// once it is there, or, when that takes too `long`, another one.
pub fn link_account(shared: &SharedRef, long: bool) -> Option<AccountId> {
    let eng = engine(shared);
    let mut e = eng.borrow_mut();
    let s = shared.borrow();
    let there = |a: &AccountId| s.mailbox.accounts.iter().any(|x| x.id() == a);
    let first = s.mailbox.registry.default_compose_account().map(|a| a.id.clone());
    let wanted = e.settings.default_account.clone().or_else(|| first.clone());
    let account = wanted.filter(there).or_else(|| if long { first.filter(there).or_else(|| s.mailbox.accounts.first().map(|a| a.id().clone())) } else { None })?;
    // No window may have shown the engine this account yet.
    e.sync_accounts(&s.mailbox.accounts);
    Some(account)
}

pub fn host_draft(c: &composer::Composer) -> HostDraft {
    let mut d = HostDraft::new(c.account.clone(), c.reply_thread.clone());
    d.body = TextBuffer::new(&c.body);
    d.body.set_cursor(c.cursor);
    d.recipients = TextBuffer::new(c.field_text(c.field));
    d.quote = c.quote.as_ref().filter(|_| !c.quote_removed).map(|q| HostQuote { text: q.attribution.clone(), expanded: q.expanded });
    d.attachments = c.attachments.iter().filter(|a| a.inline_cid.is_none()).map(|a| a.name.clone()).collect();
    d.focus = match c.kind {
        Kind::Forward if c.to.is_empty() => ComposeFocus::Recipients,
        Kind::New if c.to.is_empty() => ComposeFocus::Recipients,
        _ => ComposeFocus::Body,
    };
    d
}

fn set_buffer(b: &mut TextBuffer, text: &str, cursor: usize) {
    if b.text != text {
        b.clear();
        b.insert(text);
    }
    b.set_cursor(cursor);
}

fn mime_of(path: &str) -> String {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/octet-stream",
    }
    .into()
}

/// Whether the draft open in this window is sent as plain text only.
pub fn plain_only(w: &WindowModel) -> bool {
    let id = w.areas.iter().find_map(|a| a.as_any()?.downcast_ref::<ComposeArea>()).and_then(|a| a.active());
    id.is_some_and(|id| engine(&w.shared).borrow().get(id).is_some_and(|c| c.plain_only))
}

impl ComposeArea {
    pub fn active(&self) -> Option<ComposerId> {
        self.active.get()
    }

    /// Run a command in the shell only (areas are detached while an area
    /// runs), without a second audit entry.
    fn shell(w: &mut WindowModel, cmd: &str, arg: Option<&str>) {
        w.run_arg(cmd, arg);
        if w.ran.last().map(String::as_str) == Some(cmd) {
            w.ran.pop();
        }
    }

    /// Tie the window's compose host to its composer and copy the shell's
    /// buffers into it.
    fn link(&self, w: &mut WindowModel, eng: &EngineRef) {
        sync_signatures(&w.shared, eng);
        {
            let s = w.shared.borrow();
            eng.borrow_mut().sync_accounts(&s.mailbox.accounts);
        }
        let Some(host) = &w.compose else {
            self.active.set(None);
            self.was_focused.set(false);
            return;
        };
        let mut e = eng.borrow_mut();
        if e.hosts.get(&host.draft.id).copied().or(self.active.get()).is_some_and(|id| e.has_ended(id)) {
            drop(e);
            self.close_host(w);
            return;
        }
        let have = self.active.get().filter(|id| e.composers.contains_key(id));
        let id = match have {
            Some(id) => id,
            None => {
                let claimed = e.hosts.get(&host.draft.id).copied().filter(|id| e.composers.contains_key(id));
                match claimed {
                    Some(id) => id,
                    None => {
                        // A host the area did not create (session restore): adopt its text.
                        let id = e.new_message(&host.draft.account);
                        let c = e.composers.get_mut(&id).unwrap();
                        c.body = host.draft.body.text.clone();
                        c.cursor = host.draft.body.cursor;
                        c.to = host.draft.recipients.text.clone();
                        c.reply_thread = host.draft.reply_to.clone();
                        e.hosts.insert(host.draft.id, id);
                        id
                    }
                }
            }
        };
        e.closed.remove(&id);
        self.active.set(Some(id));
        let filled = e.take_filled(id);
        let c = e.composers.get_mut(&id).unwrap();
        if let Some(mut filled) = filled {
            // Its original came: the shell gets the quote and the files. The
            // text, the cursor and the fields are the person's.
            if let (Some(h), Some(were)) = (w.compose.as_mut(), filled.were.take()) {
                let shown = match c.field {
                    Field::To => Some(&were[0]),
                    Field::Cc => Some(&were[1]),
                    Field::Bcc => Some(&were[2]),
                    Field::Subject => None,
                };
                if shown.is_some_and(|s| *s != h.draft.recipients.text) {
                    // Typed since: the recipients are the person's.
                    [c.to, c.cc, c.bcc] = were;
                    filled.line = None;
                } else if shown.is_some() {
                    h.draft.recipients = host_draft(c).recipients;
                }
            }
            let new = host_draft(c);
            if let Some(h) = w.compose.as_mut() {
                (h.draft.quote, h.draft.attachments) = (new.quote, new.attachments);
            }
            if w.hint.as_deref() == Some(whole::WAITING) {
                w.hint = None;
            }
            if let Some(line) = filled.line {
                w.toast = Some(line.into());
            }
        }
        let Some(host) = &w.compose else { return };
        let d = &host.draft;
        let mut changed = false;
        if c.body != d.body.text {
            c.body = d.body.text.clone();
            changed = true;
        }
        c.cursor = d.body.cursor;
        if c.field_text(c.field) != d.recipients.text {
            let f = c.field;
            c.set_field(f, d.recipients.text.clone());
            changed = true;
        }
        let removed = d.quote.is_none() && c.quote.is_some();
        if removed != c.quote_removed {
            c.quote_removed = removed;
            changed = true;
        }
        if let (Some(q), Some(hq)) = (c.quote.as_mut(), d.quote.as_ref()) {
            q.expanded = hq.expanded;
        }
        if changed {
            drop(e);
            eng.borrow_mut().edited(id);
            e = eng.borrow_mut();
        }
        // Blur saves at once (REQ-CMP-09).
        let focused = w.focus == Pane::Compose;
        if self.was_focused.get() && !focused {
            e.save_now(id);
        }
        self.was_focused.set(focused);
        let stale = e.stale(id);
        let newer = !stale && e.take_newer(id);
        drop(e);
        if stale {
            self.close_host(w);
        } else if newer {
            self.show_version(w, eng);
        }
    }

    /// Copy the composer back into the shell's buffers after compose changed it.
    fn push(&self, w: &mut WindowModel, eng: &EngineRef) {
        let (Some(id), Some(host)) = (self.active.get(), w.compose.as_mut()) else { return };
        let e = eng.borrow();
        let Some(c) = e.get(id) else { return };
        set_buffer(&mut host.draft.body, &c.body, c.cursor);
        let ft = c.field_text(c.field).to_string();
        let n = ft.chars().count();
        set_buffer(&mut host.draft.recipients, &ft, n);
        host.draft.attachments = c.attachments.iter().filter(|a| a.inline_cid.is_none()).map(|a| a.name.clone()).collect();
        if c.quote.is_some() && !c.quote_removed && host.draft.quote.is_none() {
            host.draft.quote = c.quote.as_ref().map(|q| HostQuote { text: q.attribution.clone(), expanded: q.expanded });
        }
    }

    /// Another version is in the composer now: the window shows all of it.
    fn show_version(&self, w: &mut WindowModel, eng: &EngineRef) {
        if let (Some(id), Some(host)) = (self.active.get(), w.compose.as_mut()) {
            host.draft.quote = eng.borrow().get(id).and_then(|c| host_draft(c).quote);
        }
        self.push(w, eng);
    }

    /// Show a composer: inline in this window for a reply whose thread this
    /// window lists, else in a compose window.
    fn show(&self, w: &mut WindowModel, eng: &EngineRef, id: ComposerId, inline: Option<ThreadId>) {
        let draft = match eng.borrow().get(id) {
            Some(c) => host_draft(c),
            None => return,
        };
        let full = w.full_screen && inline.is_none();
        // Under its own conversation or in a window: never under another
        // (D205), and never in the place of a reply that has to stay.
        let listed = inline.as_ref().is_some_and(|t| w.list().iter().any(|r| &r.thread == t));
        let other = inline.is_some() && self.active.get().is_some_and(|a| a != id) && w.compose.as_ref().is_some_and(|c| c.placement == Placement::Inline);
        let inline = inline.filter(|_| listed && (!other || self.leave(w, eng)));
        if (inline.is_some() || full) && w.kind != WindowKind::Compose {
            if let Some(t) = &inline {
                if let Some(i) = w.list().iter().position(|r| &r.thread == t) {
                    w.put_cursor(i);
                }
                eng.borrow_mut().parked.remove(t);
            }
            eng.borrow_mut().hosts.insert(draft.id, id);
            w.compose = Some(ComposeHost { draft, placement: if full { Placement::Card } else { Placement::Inline } });
            w.focus = Pane::Compose;
            self.active.set(Some(id));
            self.was_focused.set(true);
        } else {
            eng.borrow_mut().hosts.insert(draft.id, id);
            w.requests.push(Request::OpenCompose(Box::new(draft)));
        }
    }

    /// Close the inline reply and keep it for its conversation. False when an
    /// edit waits for an answer: it is saved nowhere, so the reply stays.
    fn leave(&self, w: &mut WindowModel, eng: &EngineRef) -> bool {
        let (Some(id), true) = (self.active.get(), w.compose.is_some()) else { return true };
        if eng.borrow().picker.as_ref().is_some_and(|p| p.composer == id) {
            eng.borrow_mut().picker = None;
            self.close_picker(w);
        }
        // Going past is no answer: a draft that asks before it is saved
        // (REQ-CMP-56) closes as it is, and asks again when it is back.
        if !self.save_and_close(w, eng, id, true) {
            return false;
        }
        // The keyboard goes on where the person took it.
        let focus = w.focus;
        w.close_compose();
        if focus != Pane::Compose {
            w.focus = focus;
        }
        true
    }

    /// Save a composer and let go of it. False, and still open, when it asks.
    fn save_and_close(&self, w: &mut WindowModel, eng: &EngineRef, id: ComposerId, inline: bool) -> bool {
        let mut e = eng.borrow_mut();
        e.save_now(id);
        let Some(c) = e.get(id) else { return true };
        if c.asks() {
            return false;
        }
        self.active.set(None);
        self.was_focused.set(false);
        if inline && e.untouched(id) {
            // Not a word written: no draft, and no marker.
            e.drop_untouched(id);
            drop(e);
            w.compose = None;
            w.close_compose();
            return true;
        }
        if let (Some(t), true) = (c.reply_thread.clone(), inline && c.has_content()) {
            e.parked.insert(t, id);
        }
        e.closed.insert(id);
        true
    }

    /// Take the composer out of this window, for a compose window.
    fn pop_out(&self, w: &mut WindowModel, eng: &EngineRef) -> Option<Box<HostDraft>> {
        let id = self.active.get()?;
        let host = w.compose.take_if(|c| c.placement != Placement::Window)?;
        {
            let mut e = eng.borrow_mut();
            if let Some(c) = e.get_mut(id) {
                c.cursor = host.draft.body.cursor;
            }
            if let Some(t) = &host.draft.reply_to {
                e.parked.remove(t);
            }
            e.hosts.insert(host.draft.id, id);
        }
        self.active.set(None);
        self.was_focused.set(false);
        Some(Box::new(host.draft))
    }

    /// Fetch a draft from the provider; [`Self::tick`] shows it.
    fn fetch(&self, eng: &EngineRef, account: &AccountId, find: DraftRef, from: Option<ThreadId>) {
        if self.asked.borrow().iter().any(|a| a.find == find) {
            return;
        }
        let thread = match &find {
            DraftRef::Message { thread, .. } => Some(thread.clone()),
            DraftRef::Id(d) => eng.borrow().known_drafts.iter().find(|k| k.account == *account && k.draft == *d).and_then(|k| k.thread.clone()),
        };
        let token = eng.borrow_mut().fetch_draft(account, find.clone());
        self.asked.borrow_mut().push(Asked { token, find, account: account.clone(), thread, from });
    }

    /// Show a draft whose composer is here already.
    fn open_here(&self, w: &mut WindowModel, eng: &EngineRef, id: ComposerId) {
        if self.active.get() == Some(id) && w.compose.is_some() {
            w.focus = Pane::Compose;
        } else if eng.borrow_mut().closed.remove(&id) {
            let thread = eng.borrow().get(id).and_then(|c| c.reply_thread.clone());
            self.show(w, eng, id, thread);
        } else {
            eng.borrow_mut().focus_requests.push(id);
        }
    }

    /// Show the drafts this window asked for that are here now.
    fn show_fetched(&self, w: &mut WindowModel, eng: &EngineRef) {
        let mut here = vec![];
        self.asked.borrow_mut().retain(|a| {
            let mut e = eng.borrow_mut();
            if let Some(r) = e.take_opened(a.token) {
                here.push((a.from.clone(), (a.account.clone(), a.thread.clone()), r));
                return false;
            }
            // One dropped (the Mac slept) can be asked for again.
            e.is_opening(a.token)
        });
        if here.is_empty() {
            if !self.asked.borrow().is_empty() && w.toast.is_none() {
                w.toast = Some(OPENING.into());
            }
            return;
        }
        if w.toast.as_ref().is_some_and(|t| t.parts().0 == OPENING) {
            w.toast = None;
        }
        for (from, (account, thread), r) in here {
            let fetched = match r {
                Ok(f) => f,
                Err(line) if line == elsewhere::not_shown() => {
                    not_opened(&w.shared, &account, thread.as_deref());
                    continue;
                }
                Err(line) => {
                    crate::views::main::model::notice(&w.shared, line);
                    continue;
                }
            };
            let r = {
                let s = w.shared.borrow();
                let mb = &s.mailbox;
                eng.borrow_mut().open_draft(fetched, |thread, irt| {
                    // A reply into a synced thread: same provider thread with other
                    // messages, or In-Reply-To matching a synced message.
                    let by_thread = mb.thread(&ThreadId::new(thread)).filter(|t| t.messages.iter().any(|m| mb.messages.get(m).is_some_and(|m| !m.labels.contains(&Label::Draft))));
                    if let Some(t) = by_thread {
                        return Some(t.id.clone());
                    }
                    let irt = irt?.trim().trim_matches(['<', '>']).to_string();
                    mb.messages.values().find(|m| m.rfc822_id.as_deref().map(|i| i.trim_matches(['<', '>'])) == Some(irt.as_str())).map(|m| m.thread_id.clone())
                })
            };
            match r {
                // While it was fetched the person went on: a window of its
                // own leaves their place, and what they write, alone.
                OpenDraft::Show(id, Some(_)) if w.compose.is_some() || w.focused_thread() != from => {
                    let d = eng.borrow().get(id).map(host_draft);
                    if let Some(d) = d {
                        eng.borrow_mut().hosts.insert(d.id, id);
                        w.requests.push(Request::OpenCompose(Box::new(d)));
                    }
                }
                OpenDraft::Show(id, thread) => self.show(w, eng, id, thread),
                OpenDraft::AlreadyOpen(id) => self.open_here(w, eng, id),
                OpenDraft::BeingSent => crate::views::main::model::notice(&w.shared, "This draft is being sent. Its message is in the Outbox.".into()),
                OpenDraft::Unread => not_opened(&w.shared, &account, thread.as_deref()),
            }
        }
    }

    /// Close this window's composer surface (after Send, Discard).
    fn close_host(&self, w: &mut WindowModel) {
        w.compose = None;
        self.active.set(None);
        self.was_focused.set(false);
        if w.kind == WindowKind::Compose {
            w.requests.push(Request::Close);
        } else {
            w.focus = if w.focused_thread().is_some() { Pane::Reader } else { Pane::List };
        }
    }

    fn clear_marker(w: &WindowModel, thread: &Option<ThreadId>) {
        let Some(t) = thread else { return };
        let mut s = w.shared.borrow_mut();
        let ids = s.mailbox.thread(t).map(|t| t.messages.clone()).unwrap_or_default();
        for id in ids {
            s.mailbox.set_draft_label(&id, false);
        }
        s.mailbox.touch();
    }

    fn reply(&self, w: &mut WindowModel, eng: &EngineRef, kind: Kind, arg: Option<&str>) -> bool {
        if w.row_is_gone() {
            return true; // no other conversation is answered in its place
        }
        let Some(t) = w.focused_thread() else { return false };
        let parked = eng.borrow().parked.get(&t).copied();
        if let Some(id) = parked {
            self.show(w, eng, id, Some(t));
            return true;
        }
        let msg = w.shared.borrow().mailbox.newest_mail_in(&t, w.view.there()).cloned();
        let Some(msg) = msg.or_else(|| crate::reader::fetched(&w.shared, &t)) else { return crate::search::reply::ask_first(w, kind, arg) };
        // A sender the provider could not confirm: ask first (REQ-SEC-15).
        let confirmed = w.reply_anyway.take();
        if confirmed.as_ref().is_some_and(|id| *id != msg.id) {
            return true; // another message is in focus by now: nothing was asked about it
        }
        if kind != Kind::Forward && confirmed.is_none() {
            let notice = crate::reader::sender::notice(&w.shared, &msg);
            if let Some(question) = reply_question(notice.as_ref()) {
                w.dialog = Some(Dialog::ReplyAnyway { question, message: msg.id, all: kind == Kind::ReplyAll, arg: arg.map(str::to_string) });
                return true;
            }
        }
        // Text selected in this thread's reader becomes the quote (REQ-CMP-21).
        let picked = crate::reader::states().into_iter().find_map(|s| {
            let mut s = s.borrow_mut();
            if s.thread.as_ref() == Some(&t) { s.take_selection() } else { None }
        });
        if picked.is_some() {
            eng.borrow_mut().reader_selection = picked;
        }
        let id = {
            let mut e = eng.borrow_mut();
            let o = original::Original::from_meta(&msg);
            let sel = arg.map(str::to_string).or_else(|| e.reader_selection.take());
            let id = e.respond(kind, &o, sel.as_deref());
            if let Some(a) = e.get_mut(id).and_then(|c| c.awaits.as_mut()) {
                a.anyway = confirmed.is_some();
            }
            id
        };
        self.show(w, eng, id, Some(t));
        true
    }

    /// Send and Done without its send: the Done entry sits right under the
    /// hold (live mail keeps it on triage's stack: undo_done_of).
    fn undo_done(w: &mut WindowModel, t: &ThreadId) {
        if crate::inbox::undo_done_of(w, t).is_some() {
            return;
        }
        let mut s = w.shared.borrow_mut();
        let is_done = matches!(s.mailbox.undo.peek(), Some(UndoEntry::Triage { action: TriageAction::Done, deltas }) if deltas.iter().any(|(_, d)| s.mailbox.messages.get(&d.message).is_some_and(|m| m.thread_id == *t)));
        if is_done {
            s.mailbox.undo();
        }
    }

    /// Undo the newest entry when it is a send in its hold or a discarded
    /// draft. `only_send` is Undo Send: the held send `key`, or the last one.
    fn undo(&self, w: &mut WindowModel, eng: &EngineRef, only_send: bool, key: Option<&str>) -> bool {
        // Live mail keeps its triage actions on triage's stack: the inbox
        // area undoes those (REQ-TRI-25).
        if !only_send && crate::inbox::triage_is_newest(w) {
            return false;
        }
        let top = {
            let s = w.shared.borrow();
            if only_send {
                // "Undo Send" in the palette: the most recent held send.
                let keys = eng.borrow().held_keys();
                keys.iter().rfind(|k| key.is_none_or(|x| x == k.as_str())).map(|k| UndoEntry::SendHold { account: AccountId::new(""), draft: DraftId::new(k.clone()), release_at_ms: 0 })
            } else {
                s.mailbox.undo.peek().cloned()
            }
        };
        match top {
            Some(UndoEntry::SendHold { draft, .. }) => {
                {
                    let mut s = w.shared.borrow_mut();
                    s.mailbox.undo.remove_send_hold(&draft);
                }
                let r = eng.borrow_mut().cancel_hold(draft.as_str());
                // "Email my answer" was never a draft: undoing it drops it.
                let reply = r.as_ref().and_then(|(id, _)| eng.borrow().get(*id).filter(|c| c.calendar_reply.is_some()).map(|c| (*id, c.account.clone())));
                if let Some((id, account)) = reply {
                    eng.borrow_mut().composers.remove(&id);
                    crate::reader::invite::mail_ended(&account, draft.as_str(), false);
                    w.toast = Some("Answer not emailed".into());
                    return true;
                }
                if let Some((id, done)) = r {
                    if let Some(t) = done {
                        Self::undo_done(w, &t);
                    }
                    let thread = eng.borrow().get(id).and_then(|c| c.reply_thread.clone());
                    self.show(w, eng, id, thread);
                    w.toast = Some("Send cancelled".into());
                }
                true
            }
            Some(UndoEntry::DiscardedDraft { draft, .. }) => {
                w.shared.borrow_mut().mailbox.undo.pop();
                let id = eng.borrow_mut().restore_discard(draft.as_str());
                if let Some(id) = id {
                    let thread = eng.borrow().get(id).and_then(|c| c.reply_thread.clone());
                    self.show(w, eng, id, thread);
                    w.toast = Some("Draft restored".into());
                }
                true
            }
            _ => false,
        }
    }

    /// The periodic tick in a window: the engine's tick, then this window's
    /// countdown toast and the quit in progress.
    fn tick(&self, w: &mut WindowModel, eng: &EngineRef) {
        let resumed = tick_engine(&w.shared, eng);
        if eng.borrow().has_filled() {
            self.link(w, eng);
        }
        countdown(w, eng, resumed);
        self.show_fetched(w, eng);
        let mut e = eng.borrow_mut();
        let now = e.now();
        if let Some(QuitState::Sending { until_ms }) = e.quit {
            let busy = e.sends.iter().any(|s| s.state == store::SendState::Sending);
            if !busy || now >= until_ms {
                e.quit = Some(QuitState::Ready);
            }
        }
        if e.quit == Some(QuitState::Ready) {
            e.quit = None;
            w.requests.push(Request::Quit);
        }
    }

    fn send(&self, w: &mut WindowModel, eng: &EngineRef, and_done: bool) -> bool {
        let Some(id) = self.active.get() else { return false };
        if w.focus != Pane::Compose {
            return false;
        }
        // The mail it answers failed the sender check after Reply: ask first,
        // once for this reply (REQ-SEC-15, D265).
        let confirmed = w.send_anyway.take();
        if confirmed.is_some_and(|c| c != id) {
            return true; // another message is in focus by now: nothing was asked about it
        }
        if confirmed.is_some() {
            if let Some(c) = eng.borrow_mut().get_mut(id) {
                c.unconfirmed = None;
            }
        }
        let question = eng.borrow().get(id).and_then(|c| c.sender_question());
        if let Some(question) = question {
            w.dialog = Some(Dialog::SendAnyway { question, composer: id, done: and_done });
            return true;
        }
        let pre = eng.borrow_mut().preflight(id);
        match pre {
            Err(m) | Ok(Some(m)) => {
                if let Some(c) = eng.borrow_mut().get_mut(id) {
                    c.refused = Some((c.rev, m.clone()));
                }
                w.hint = Some(m);
                return true;
            }
            Ok(None) => {}
        }
        let thread = eng.borrow().get(id).and_then(|c| c.reply_thread.clone());
        // Live mail: Done goes through triage, so it reaches Gmail; the
        // window's mailbox alone is a mirror the next sync overwrites. A
        // thread that is Done already has no Done to undo with the send.
        let toast = w.toast.clone();
        let done = thread.clone().filter(|t| {
            let t = std::slice::from_ref(t);
            and_done && crate::inbox::act_live(w, TriageAction::Done, t).unwrap_or_else(|| w.shared.borrow_mut().mailbox.triage(TriageAction::Done, t))
        });
        let held = eng.borrow_mut().hold(id, done.clone());
        let Some((key, release)) = held else {
            // Not sent, so not Done either.
            if let Some(t) = &done {
                Self::undo_done(w, t);
                w.toast = toast;
            }
            if let Some(c) = eng.borrow_mut().get_mut(id) {
                c.refused = Some((c.rev, engine::NOT_PREPARED.into()));
            }
            w.hint = Some(engine::NOT_PREPARED.into());
            return true;
        };
        let account = eng.borrow().sends.iter().find(|s| s.key == key).map(|s| AccountId::new(s.account.clone())).unwrap_or_else(|| AccountId::new(""));
        undoable(w, eng, &account, &key, release);
        if done.is_some() && eng.borrow().settings.undo_secs > 0 {
            // The send's toast is about both, and comes once it is saved.
            w.toast = toast;
        }
        if let Some(t) = thread.as_ref().filter(|_| and_done && done.is_none()) {
            crate::inbox::when_here::done_later(w, &account, t, &key);
        }
        Self::clear_marker(w, &thread);
        self.close_host(w);
        toast_once_saved(w, eng, &key);
        if done.is_some() {
            let n = w.list().len();
            if w.cursor >= n {
                w.cursor = n.saturating_sub(1);
            }
            w.thread_taken();
        }
        true
    }

    fn picker_items(&self, w: &WindowModel, eng: &EngineRef, p: &Picker) -> Vec<String> {
        let e = eng.borrow();
        match p.kind {
            PickerKind::From => e.identities.picker().into_iter().map(|(_, a)| a.email).collect(),
            PickerKind::Recipients => {
                let Some(c) = e.get(p.composer) else { return vec![] };
                let typed = addr::split_pending(c.field_text(c.field)).1.trim().to_string();
                if typed.is_empty() || c.field == Field::Subject {
                    return vec![];
                }
                let book = e.contacts(&w.shared.borrow().mailbox);
                book.suggest(&typed, 8).into_iter().map(|k| addr::display(&k.address)).collect()
            }
        }
    }

    fn picker_cmd(&self, w: &mut WindowModel, eng: &EngineRef, cmd: &str) -> bool {
        let p = eng.borrow().picker.clone();
        let p = match p {
            Some(p) => p,
            None => {
                // Suggestions open while typing a recipient.
                let Some(id) = self.active.get() else { return false };
                let typing = w.compose.as_ref().is_some_and(|h| h.draft.autocomplete_open) && eng.borrow().get(id).is_some_and(|c| c.field != Field::Subject);
                if !typing {
                    return false;
                }
                let p = Picker { composer: id, kind: PickerKind::Recipients, index: 0 };
                eng.borrow_mut().picker = Some(p.clone());
                p
            }
        };
        let items = self.picker_items(w, eng, &p);
        match cmd {
            "autocomplete.next" | "autocomplete.previous" => {
                let n = items.len().max(1);
                let i = if cmd.ends_with("next") { (p.index + 1) % n } else { (p.index + n - 1) % n };
                if let Some(pp) = eng.borrow_mut().picker.as_mut() {
                    pp.index = i;
                }
            }
            "autocomplete.accept" => {
                let choice = items.get(p.index).cloned();
                eng.borrow_mut().picker = None;
                if let Some(choice) = choice {
                    match p.kind {
                        PickerKind::From => {
                            eng.borrow_mut().set_from(p.composer, &choice);
                        }
                        PickerKind::Recipients => {
                            let mut e = eng.borrow_mut();
                            let now = e.now();
                            if let Some(c) = e.get_mut(p.composer) {
                                let f = c.field;
                                let t = c.field_text(f).to_string();
                                let keep = match t.rfind([',', ';']) {
                                    Some(i) => format!("{}, ", t[..i].trim_end()),
                                    None => String::new(),
                                };
                                c.set_field(f, format!("{keep}{choice}, "));
                                c.touch(now);
                            }
                        }
                    }
                } else if p.kind == PickerKind::Recipients {
                    // Nothing to accept: Enter commits what was typed.
                    self.commit_pending(w, eng);
                }
                self.close_picker(w);
                self.push(w, eng);
            }
            _ => {
                eng.borrow_mut().picker = None;
                self.close_picker(w);
            }
        }
        true
    }

    fn close_picker(&self, w: &mut WindowModel) {
        if let Some(h) = w.compose.as_mut() {
            h.draft.autocomplete_open = false;
        }
    }

    fn switch_field(&self, w: &mut WindowModel, eng: &EngineRef, f: Field) {
        let name = match f {
            Field::To => "to",
            Field::Cc => "cc",
            Field::Bcc => "bcc",
            Field::Subject => "subject",
        };
        self.focus_field(w, eng, name);
    }

    /// Commit what is typed in the recipient field being edited (comma,
    /// Enter, Tab or leaving it): it becomes a token, judged from then on.
    fn commit_pending(&self, w: &mut WindowModel, eng: &EngineRef) {
        let Some(id) = self.active.get() else { return };
        if !matches!(focused_field(w), Some("to" | "cc" | "bcc")) {
            return;
        }
        {
            let mut e = eng.borrow_mut();
            let Some(c) = e.get_mut(id) else { return };
            let f = c.field;
            let done = addr::commit(c.field_text(f));
            if done != c.field_text(f) {
                c.set_field(f, done);
            }
        }
        self.push(w, eng);
    }

    /// Move key focus to a part of the composer: "from", "to", "cc", "bcc",
    /// "subject" or "body". Leaving a recipient field commits it; leaving an
    /// empty Cc or Bcc hides it again behind its hint.
    fn focus_field(&self, w: &mut WindowModel, eng: &EngineRef, target: &str) {
        let Some(id) = self.active.get() else { return };
        let from = focused_field(w);
        if from != Some(target) {
            self.commit_pending(w, eng);
        }
        eng.borrow_mut().picker = None;
        {
            let mut e = eng.borrow_mut();
            if let Some(c) = e.get_mut(id) {
                if target != "cc" && c.cc.trim().is_empty() {
                    c.show_cc = false;
                }
                if target != "bcc" && c.bcc.trim().is_empty() {
                    c.show_bcc = false;
                }
            }
        }
        let field = match target {
            "to" => Some(Field::To),
            "cc" => Some(Field::Cc),
            "bcc" => Some(Field::Bcc),
            "subject" => Some(Field::Subject),
            _ => None,
        };
        match field {
            Some(f) => {
                {
                    let mut e = eng.borrow_mut();
                    e.field_focus(id, f);
                    // Text already in the field (a reply's To) is committed:
                    // only what is typed now is shown plain.
                    if let Some(c) = e.get_mut(id).filter(|_| f != Field::Subject) {
                        let done = addr::commit(c.field_text(f));
                        c.set_field(f, done);
                    }
                }
                self.push(w, eng);
            }
            None => self.push(w, eng),
        }
        if let Some(h) = w.compose.as_mut() {
            h.draft.focus = match target {
                "from" => ComposeFocus::From,
                "body" => ComposeFocus::Body,
                _ => ComposeFocus::Recipients,
            };
            h.draft.autocomplete_open = false;
        }
        w.focus = Pane::Compose;
    }

    fn with_composer(&self, eng: &EngineRef, f: impl FnOnce(&mut composer::Composer, i64)) -> bool {
        let Some(id) = self.active.get() else { return false };
        let mut e = eng.borrow_mut();
        let now = e.now();
        let Some(c) = e.get_mut(id) else { return false };
        f(c, now);
        c.touch(now);
        true
    }
}

impl Area for ComposeArea {
    fn name(&self) -> &'static str {
        "compose"
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn run(&mut self, w: &mut WindowModel, cmd: &str, arg: Option<&str>) -> bool {
        let eng = engine(&w.shared);
        let handled = self.run_cmd(w, &eng, cmd, arg);
        crate::views::compose::kick(&eng);
        // A hold, an edit, a quit: the app ticks while anything waits (D168).
        eng.borrow().wake();
        handled
    }

    fn render(&self, slot: Slot, w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
        crate::views::compose::render(self, slot, w, cx)
    }
}

impl ComposeArea {
    fn run_cmd(&mut self, w: &mut WindowModel, eng: &EngineRef, cmd: &str, arg: Option<&str>) -> bool {
        let eng = eng.clone();
        self.link(w, &eng);
        match cmd {
            "fini.compose" => {
                let account = {
                    let s = w.shared.borrow();
                    w.filter.first().cloned().or_else(|| eng.borrow().settings.default_account.clone()).or_else(|| s.mailbox.registry.default_compose_account().map(|a| a.id.clone()))
                };
                let Some(a) = account else { return false };
                let id = eng.borrow_mut().new_message(&a);
                self.show(w, &eng, id, None);
                true
            }
            "fini.mailto" => {
                let account = {
                    let s = w.shared.borrow();
                    eng.borrow().settings.default_account.clone().or_else(|| s.mailbox.registry.default_compose_account().map(|a| a.id.clone()))
                };
                let (Some(a), Some(url)) = (account, arg) else { return false };
                if let Some(d) = from_link(&w.shared, url, &a) {
                    w.requests.push(Request::OpenCompose(Box::new(d)));
                }
                true
            }
            "fini.reply" => self.reply(w, &eng, Kind::Reply, arg),
            "fini.reply_all" => self.reply(w, &eng, Kind::ReplyAll, arg),
            "fini.forward" => self.reply(w, &eng, Kind::Forward, arg),
            "fini.compose.pop_out" => {
                let Some(draft) = self.pop_out(w, &eng) else { return false };
                w.requests.push(Request::OpenCompose(draft));
                w.focus = Pane::Reader;
                true
            }
            "fini.compose.close" | "window.close" | "fini.compose.save" => {
                if eng.borrow().picker.is_some() {
                    eng.borrow_mut().picker = None;
                    self.close_picker(w);
                    return true;
                }
                // Esc first dismisses suggestions; closing a window always saves.
                if cmd == "fini.compose.close" && w.compose.as_ref().is_some_and(|h| h.draft.autocomplete_open) {
                    return false;
                }
                let Some(id) = self.active.get() else { return false };
                let placement = w.compose.as_ref().map(|h| h.placement);
                let closes = match cmd {
                    "fini.compose.save" => false,
                    "fini.compose.close" => placement != Some(Placement::Window),
                    _ => placement != Some(Placement::Inline) || w.kind == WindowKind::Compose,
                };
                if closes {
                    eng.borrow_mut().person_saves(id);
                    // Its text may be nowhere else yet: the question first.
                    return !self.save_and_close(w, &eng, id, placement == Some(Placement::Inline));
                }
                let mut e = eng.borrow_mut();
                e.person_saves(id);
                e.try_again(id);
                e.save_now(id);
                false
            }
            "fini.compose.discard" => {
                let Some(id) = self.active.get() else { return false };
                let thread = eng.borrow().get(id).and_then(|c| c.reply_thread.clone());
                let (key, account) = {
                    let mut e = eng.borrow_mut();
                    let account = e.get(id).map(|c| c.account.clone()).unwrap_or_else(|| AccountId::new(""));
                    (e.discard(id), account)
                };
                let kept = key.is_some();
                if let Some(key) = key {
                    let mut s = w.shared.borrow_mut();
                    if let Some(UndoEntry::DiscardedDraft { draft, .. }) = s.mailbox.undo.push(UndoEntry::DiscardedDraft { account, draft: DraftId::new(key) }) {
                        eng.borrow_mut().forget_discard(draft.as_str());
                    }
                    s.mailbox.redo.clear();
                }
                Self::clear_marker(w, &thread);
                self.close_host(w);
                let entry = w.shared.borrow().mailbox.undo.peek_id().filter(|_| kept);
                w.toast = Some(match entry {
                    Some(id) => Toast::new("Draft discarded · Undo", Some(Undoes::Entry(id))),
                    None => "Draft discarded".into(),
                });
                true
            }
            "fini.send" => self.send(w, &eng, false),
            "fini.send_and_done" => self.send(w, &eng, true),
            "fini.undo" => self.undo(w, &eng, false, None),
            "fini.undo_send" => self.undo(w, &eng, true, arg),
            "text.undo" => {
                let Some(id) = self.active.get() else { return false };
                if w.focus != Pane::Compose {
                    return false;
                }
                let mut e = eng.borrow_mut();
                let now = e.now();
                match e.get_mut(id) {
                    Some(c) if c.sig_undo => {
                        c.sig = SigState::Block;
                        c.sig_undo = false;
                        c.touch(now);
                        true
                    }
                    _ => false,
                }
            }
            "fini.compose.tick" => {
                self.tick(w, &eng);
                true
            }
            "fini.compose.cc" => {
                self.switch_field(w, &eng, Field::Cc);
                true
            }
            "fini.compose.bcc" => {
                self.switch_field(w, &eng, Field::Bcc);
                true
            }
            "fini.compose.field" => {
                if self.active.get().is_none() {
                    return false;
                }
                // Tab order: From, To, Cc, Bcc, Subject, the body (and round).
                // A hidden, empty Cc or Bcc is skipped, as it is drawn (D163).
                const ORDER: [&str; 6] = ["from", "to", "cc", "bcc", "subject", "body"];
                let shown = |f: &str| {
                    let Some(id) = self.active.get() else { return true };
                    let e = eng.borrow();
                    let Some(c) = e.get(id) else { return true };
                    match f {
                        "cc" => c.show_cc || !c.cc.trim().is_empty(),
                        "bcc" => c.show_bcc || !c.bcc.trim().is_empty(),
                        _ => true,
                    }
                };
                let target = match arg {
                    Some("commit") => {
                        self.commit_pending(w, &eng);
                        return true;
                    }
                    Some(d @ ("next" | "previous")) => {
                        // A suggestion picked with the arrows is taken first.
                        if eng.borrow().picker.as_ref().is_some_and(|p| p.kind == PickerKind::Recipients) {
                            self.picker_cmd(w, &eng, "autocomplete.accept");
                        }
                        let cur = match focused_field(w) {
                            Some("quote") | None => "body",
                            Some(f) => f,
                        };
                        let mut i = ORDER.iter().position(|f| *f == cur).unwrap_or(5);
                        let n = ORDER.len();
                        loop {
                            i = if d == "next" { (i + 1) % n } else { (i + n - 1) % n };
                            if shown(ORDER[i]) {
                                break ORDER[i];
                            }
                        }
                    }
                    Some(f) if ORDER.contains(&f) => f,
                    _ => "to",
                };
                self.focus_field(w, &eng, target);
                true
            }
            "fini.compose.from" => {
                let Some(id) = self.active.get() else { return false };
                let index = {
                    let e = eng.borrow();
                    let from = e.get(id).map(|c| c.from.clone()).unwrap_or_default();
                    e.identities.picker().iter().position(|(_, a)| addr::same(&a.email, &from)).unwrap_or(0)
                };
                self.focus_field(w, &eng, "from");
                eng.borrow_mut().picker = Some(Picker { composer: id, kind: PickerKind::From, index });
                if let Some(h) = w.compose.as_mut() {
                    // The picker list uses the Autocomplete context's keys.
                    h.draft.autocomplete_open = true;
                }
                true
            }
            "fini.compose.from.choose" => {
                // A click on an option of the From list.
                let (Some(id), Some(email)) = (self.active.get(), arg) else { return false };
                eng.borrow_mut().set_from(id, email);
                eng.borrow_mut().picker = None;
                self.focus_field(w, &eng, "from");
                true
            }
            "autocomplete.next" | "autocomplete.previous" | "autocomplete.accept" | "autocomplete.dismiss" => {
                // A click on a suggestion accepts that one.
                if let (Some(i), Some(p)) = (arg.and_then(|a| a.parse::<usize>().ok()), eng.borrow_mut().picker.as_mut()) {
                    p.index = i;
                }
                self.picker_cmd(w, &eng, cmd)
            }
            "fini.compose.bold" | "fini.compose.italic" | "fini.compose.link" => {
                let how = match cmd {
                    "fini.compose.bold" => markdown::Wrap::Bold,
                    "fini.compose.italic" => markdown::Wrap::Italic,
                    _ => markdown::Wrap::Link,
                };
                let arg_sel = arg.and_then(|a| a.split_once("..")).and_then(|(a, b)| Some(a.parse().ok()?..b.parse().ok()?));
                // The body field's own selection (shift+arrows), when the host shows it.
                let host_sel = w.compose.as_ref().filter(|h| h.draft.focus == ComposeFocus::Body).and_then(|h| h.draft.body.selection());
                let ok = self.with_composer(&eng, |c, _| {
                    let sel = arg_sel.or(host_sel).or(c.selection.take()).unwrap_or(c.cursor..c.cursor);
                    let (t, cur) = markdown::wrap(&c.body, sel, how);
                    c.body = t;
                    c.cursor = cur;
                });
                self.push(w, &eng);
                ok
            }
            "fini.compose.preview" => self.with_composer(&eng, |c, _| c.preview = !c.preview),
            "fini.compose.plain_text" => self.with_composer(&eng, |c, _| c.plain_only = !c.plain_only),
            "fini.signature.remove" => self.with_composer(&eng, |c, _| {
                if c.sig == SigState::Block {
                    c.sig = SigState::Removed;
                    c.sig_undo = true;
                }
            }),
            "fini.signature.to_text" => {
                let ok = self.with_composer(&eng, |c, _| {
                    if let (SigState::Block, Some(sig)) = (c.sig, c.signature_html.clone()) {
                        let text = signature::html_to_text(&sig);
                        if !text.is_empty() {
                            c.body = format!("{}\n\n{text}", c.body.trim_end());
                        }
                        c.sig = SigState::Converted;
                    }
                });
                self.push(w, &eng);
                ok
            }
            "fini.signatures.refresh" => {
                eng.borrow_mut().refresh_signatures();
                true
            }
            "fini.quote.remove" => {
                self.with_composer(&eng, |c, _| c.quote_removed = true);
                false
            }
            "fini.compose.attach" => {
                let Some(id) = self.active.get() else { return false };
                match arg {
                    None => eng.borrow_mut().want_file_picker = true,
                    Some(paths) => {
                        for p in paths.lines().filter(|l| !l.trim().is_empty()) {
                            match std::fs::read(p.trim()) {
                                Ok(bytes) => {
                                    let name = std::path::Path::new(p.trim()).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                                    eng.borrow_mut().attach(id, original::Attachment { name, mime: mime_of(p), bytes, inline_cid: None });
                                }
                                Err(e) => crate::views::main::model::notice(&w.shared, format!("Could not attach {p}: {e}")),
                            }
                        }
                        self.push(w, &eng);
                    }
                }
                true
            }
            "fini.compose.remove_attachment" => {
                let i: usize = arg.and_then(|a| a.parse().ok()).unwrap_or(usize::MAX);
                let ok = self.with_composer(&eng, |c, _| {
                    let files: Vec<usize> = c.attachments.iter().enumerate().filter(|(_, a)| a.inline_cid.is_none()).map(|(i, _)| i).collect();
                    if let Some(&j) = files.get(i) {
                        c.attachments.remove(j);
                    }
                });
                self.push(w, &eng);
                ok
            }
            "fini.compose.keep_this" | "fini.compose.use_other" => {
                let Some(id) = self.active.get() else { return false };
                // Else the other one can't be read, and the banner says so now.
                if eng.borrow_mut().resolve_conflict(id, cmd.ends_with("keep_this")) {
                    self.show_version(w, &eng);
                }
                true
            }
            "fini.compose.spelling" => {
                // arg: "start:end:replacement" (byte offsets in the body).
                let Some((r, word)) = arg.and_then(|a| {
                    let mut it = a.splitn(3, ':');
                    let s: usize = it.next()?.parse().ok()?;
                    let e: usize = it.next()?.parse().ok()?;
                    Some((s..e, it.next()?.to_string()))
                }) else {
                    return false;
                };
                let ok = self.with_composer(&eng, |c, _| {
                    if r.end <= c.body.len() && c.body.is_char_boundary(r.start) && c.body.is_char_boundary(r.end) {
                        c.body = spell::replace(&c.body, r.clone(), &word);
                        c.cursor = c.body[..r.start].chars().count() + word.chars().count();
                    }
                });
                self.push(w, &eng);
                ok
            }
            "fini.compose.spellcheck_toggle" => {
                let mut e = eng.borrow_mut();
                e.settings.spellcheck = !e.settings.spellcheck;
                false
            }
            "fini.open" => {
                if w.view == View::Drafts {
                    let Some(t) = w.focused_thread() else { return false };
                    let known = eng.borrow().known_drafts.iter().rfind(|k| k.thread.as_deref() == Some(t.as_str())).map(|k| (k.account.clone(), k.draft.clone()));
                    let here = known.as_ref().and_then(|(_, d)| eng.borrow().draft_here(d));
                    if let Some(id) = here {
                        self.open_here(w, &eng, id);
                        return true;
                    }
                    let message = {
                        let s = w.shared.borrow();
                        let of = s.mailbox.thread(&t).map(|t| t.messages.clone()).unwrap_or_default();
                        of.iter().rev().filter_map(|m| s.mailbox.messages.get(m)).find(|m| m.labels.contains(&Label::Draft)).map(|m| (m.account_id.clone(), m.id.to_string()))
                    };
                    let (account, find) = match (message, known) {
                        (Some((a, message)), _) => (a, DraftRef::Message { message, thread: t.to_string() }),
                        (None, Some((a, d))) => (a, DraftRef::Id(d)),
                        (None, None) => return false,
                    };
                    self.fetch(&eng, &account, find, Some(t));
                    return true;
                }
                let parked = w.focused_thread().and_then(|t| eng.borrow().parked.get(&t).copied().map(|id| (t, id)));
                match parked {
                    Some((t, id)) => {
                        Self::shell(w, cmd, arg);
                        self.show(w, &eng, id, Some(t));
                        true
                    }
                    None => false,
                }
            }
            "fini.draft.open" => {
                let Some(d) = arg else { return false };
                let here = eng.borrow().draft_here(d);
                if let Some(id) = here {
                    self.open_here(w, &eng, id);
                    return true;
                }
                let account = eng.borrow().known_drafts.iter().find(|k| k.draft == d).map(|k| k.account.clone());
                match account {
                    Some(a) => self.fetch(&eng, &a, DraftRef::Id(d.to_string()), w.focused_thread()),
                    None => crate::views::main::model::notice(&w.shared, "Draft not found".into()),
                }
                true
            }
            "fini.compose.formatting.edit" | "fini.compose.formatting.cancel" => {
                let Some(id) = self.active.get() else { return false };
                eng.borrow_mut().answer_formatting(id, cmd.ends_with("edit"));
                self.push(w, &eng);
                true
            }
            "fini.toggle_offline" => {
                toggle_offline(&w.shared);
                true
            }
            "app.quit" => quit::asks(&w.shared, &eng),
            "fini.quit.send_now" => {
                let released = {
                    let mut e = eng.borrow_mut();
                    let until = e.now() + engine::QUIT_WAIT_MS;
                    e.quit = Some(QuitState::Sending { until_ms: until });
                    e.send_before_quit()
                };
                let mut s = w.shared.borrow_mut();
                for k in released {
                    s.mailbox.undo.remove_send_hold(&DraftId::new(k));
                }
                true
            }
            "fini.quit.later" => {
                // Nothing would be sent at the next launch.
                if eng.borrow().save_failed {
                    return true;
                }
                eng.borrow_mut().quit = None;
                w.requests.push(Request::Quit);
                true
            }
            "fini.quit.keep_draft" => {
                if eng.borrow_mut().keep_as_drafts() {
                    w.requests.push(Request::Quit);
                }
                true
            }
            "fini.quit.cancel" => {
                eng.borrow_mut().quit = None;
                true
            }
            "fini.outbox.send_now" | "fini.outbox.edit" | "fini.outbox.discard" => {
                let Some(key) = arg else { return false };
                let choice = cmd.trim_start_matches("fini.outbox.");
                let id = eng.borrow_mut().outbox_action(key, choice);
                // Whatever was chosen, the send's undo entry (if it was in its hold) goes.
                if !eng.borrow().sends.iter().any(|s| s.key == key && s.state == store::SendState::Held) {
                    w.shared.borrow_mut().mailbox.undo.remove_send_hold(&DraftId::new(key.to_string()));
                }
                if let Some(id) = id {
                    let thread = eng.borrow().get(id).and_then(|c| c.reply_thread.clone());
                    self.show(w, &eng, id, thread);
                }
                true
            }
            _ => false,
        }
    }
}
