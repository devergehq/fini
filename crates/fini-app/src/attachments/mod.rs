//! Attachments (ATT, 06): metadata at sync, the encrypted cache, downloads,
//! the attachment strip and its commands, hand-offs (Quick Look, open, save,
//! copy, reveal, drag), risk levels, cloud links and `winmail.dat`.
//! Logic without GPUI lives here; drawing lives in `crate::views::attachments`.
//! Owned by the attachments area worker: the shell does not edit this module.

pub mod cache;
pub mod cloud;
pub mod desktop;
pub mod drawing;
pub mod download;
pub mod handoff;
pub mod meta;
pub mod names;
pub mod preview;
pub mod risk;
pub mod sheet;
pub mod tnef;

use crate::areas::{with_area, Area, Slot};
use crate::menus::model::MenuState;
use crate::state::compose::Draft;
use crate::views::main::model::{notice, Pane, Request, WindowModel};
use crate::state::mailbox::View;
use crate::views::main::MainView;
use cache::Cache;
use gpui::{AnyElement, Context};
use handoff::{Handoff, Opened};
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_store::attachments::AttachmentRecord;
use std::path::PathBuf;

/// What the area needs from the app: the cache (store) and the hand-off
/// machinery. Absent until the app wires them (fixture windows have none).
pub struct Services {
    pub cache: Cache,
    pub handoff: Handoff,
}

/// The attachment strip of the message open in the reader.
#[derive(Clone, Debug, Default)]
pub struct Strip {
    /// The message's HTML body, for the inline rule (REQ-ATT-05).
    pub html: String,
    pub records: Vec<AttachmentRecord>,
    /// The focused chip; `None` while focus is in the body.
    pub focused: Option<usize>,
    /// Each file's own risk where its bytes are here, by record id: what an
    /// archive holds shows only then (REQ-ATT-14).
    pub read: std::collections::HashMap<String, risk::Assessment>,
    /// Risk raise for this message (REQ-ATT-38).
    pub dmarc_failed: bool,
    pub in_screener: bool,
}

impl Strip {
    /// The chips shown, in order.
    pub fn chips(&self) -> Vec<&AttachmentRecord> {
        meta::strip(&self.records, &self.html)
    }
    /// Cloud chips from the body's file-share links (REQ-ATT-20).
    pub fn cloud(&self) -> Vec<cloud::CloudLink> {
        cloud::from_html(&self.html)
    }
    pub fn focused_record(&self) -> Option<&AttachmentRecord> {
        self.focused.and_then(|i| self.chips().get(i).copied())
    }
    /// The chip's risk, with its reasons (base assessment raised for the message).
    pub fn assessment(&self, r: &AttachmentRecord) -> risk::Assessment {
        let own = self.read.get(&r.id).cloned().unwrap_or_else(|| risk::of_record(r));
        risk::raised(&own, self.dmarc_failed, self.in_screener)
    }
}

/// An action waiting for the user to confirm opening a dangerous file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirm {
    pub text: String,
    pub record: String,
    pub app: Option<String>,
}

/// A command waiting for its message's source to be fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub account: AccountId,
    pub message: MessageId,
    pub thread: ThreadId,
    cmd: &'static str,
    arg: Option<String>,
    /// The chip it was pressed on: its file name, and which of that name.
    chip: Option<(String, usize)>,
    /// What to name if it can't be fetched.
    what: String,
}

impl Waiting {
    fn failed(&self, w: &WindowModel) {
        notice(&w.shared, format!("Could not download {}", self.what));
    }
}

/// What the reader says under a message while its file is fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub message: MessageId,
    pub line: String,
}

/// Where files were dropped (REQ-ATT-07).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    Compose,
    List,
    Reader,
}

#[derive(Default)]
pub struct AttachmentsArea {
    pub services: Option<Services>,
    pub strip: Strip,
    pub confirm: Option<Confirm>,
    /// The command that runs once its message's source is here.
    pub waiting: Option<Waiting>,
    /// Drawn by the reader: a toast has no place on screen in a mail window.
    pub note: Option<Note>,
    pub now_ms: i64,
    /// Save As… asked for a save panel: (attachment id, default folder).
    pub save_panel: Option<(String, PathBuf)>,
    /// Bytes of chips built from the message's raw source in memory, by
    /// record id (REQ-ATT-39): no cache lookup or download for these.
    pub raw: std::collections::HashMap<String, Vec<u8>>,
    /// The HTML or SVG file shown over the reading pane (REQ-ATT-36).
    pub sheet: Option<sheet::SharedSheet>,
    /// Pictures of a sheet that has closed, for the window to let go.
    pub let_go: Vec<std::sync::Arc<gpui::RenderImage>>,
    /// The program that draws it: this one, unless a test names another.
    pub program: Option<PathBuf>,
}

impl AttachmentsArea {
    /// A window's area, with the cache and hand-off when the store is open.
    pub fn new() -> Self {
        AttachmentsArea { services: crate::storage::installed().and_then(|s| s.services()), ..Default::default() }
    }

    /// The store may have opened after this window did (D271).
    fn look_for_store(&mut self) {
        if self.services.is_none() {
            self.services = crate::storage::installed().and_then(|s| s.services());
        }
    }

    /// Show a message's attachments (the reader calls this when it opens a message).
    pub fn show(&mut self, records: Vec<AttachmentRecord>, html: String) {
        self.look_for_store();
        if records.first().map(|r| &r.message) != self.strip.records.first().map(|r| &r.message) {
            self.strip.focused = None;
        }
        self.raw.clear();
        self.strip.read.clear();
        self.strip.records = records.into_iter().filter(|r| r.disposition != fini_store::attachments::Disposition::CloudLink).collect();
        self.strip.html = html;
    }

    /// Show a message's chips built from its raw source, with their bytes
    /// (REQ-ATT-39). The chips are in the order the reader draws them.
    pub fn show_raw(&mut self, chips: Vec<(AttachmentRecord, Vec<u8>)>, html: String) {
        self.look_for_store();
        let same = chips.first().map(|(r, _)| &r.message) == self.strip.records.first().map(|r| &r.message);
        if !same {
            self.strip.focused = None;
        }
        self.strip.read = chips.iter().map(|(r, b)| (r.id.clone(), risk::assess(&r.filename, &r.declared_type, Some(b)))).collect();
        self.raw = chips.iter().map(|(r, b)| (r.id.clone(), b.clone())).collect();
        self.strip.records = chips.into_iter().map(|(r, _)| r).collect();
        self.strip.html = html;
    }

    /// Show message `message` of `thread` from its raw source in memory, if the reader has it.
    pub fn show_message(&mut self, w: &WindowModel, thread: &fini_core::ids::ThreadId, message: &fini_core::ids::MessageId) -> bool {
        let m = {
            let s = w.shared.borrow();
            s.mailbox.thread_messages(thread).into_iter().find(|m| &m.id == message).cloned()
        };
        let Some(m) = m else { return false };
        let Some(raw) = crate::reader::state::raw_in_memory(&m.account_id, &m.id) else { return false };
        let sender = m.from.email.clone();
        let read = crate::integration::guard::caught_now(|| {
            let html = fini_mime::message::ParsedMessage::parse(&raw).html_bodies.into_iter().next().unwrap_or_default();
            (meta::from_raw(&m.account_id, &m.id, thread, &sender, m.date_ms, &raw), html)
        });
        let (chips, html) = match read {
            Ok(r) => r,
            Err(place) => {
                tracing::warn!(account = %m.account_id.as_str(), place, "attachments: a message's files can't be read");
                return false;
            }
        };
        self.show_raw(chips, html);
        self.judge_sender(w);
        true
    }

    /// Read again what the message adds to its files' risk (REQ-ATT-38): the
    /// sender may have been allowed since the strip was filled.
    fn judge_sender(&mut self, w: &WindowModel) {
        let Some(id) = self.strip.records.first().map(|r| r.message.clone()) else { return };
        let m = w.shared.borrow().mailbox.messages.get(&id).cloned();
        self.strip.in_screener = m.as_ref().is_some_and(crate::reader::sender::in_screener);
        self.strip.dmarc_failed = m.and_then(|m| crate::reader::sender::facts_here(&m)).is_some_and(|f| f.auth == fini_core::security::phishing::Auth::Fail);
    }

    /// Load the strip for the message the focused thread is shown from: from its raw
    /// source in memory, else from the store, when nothing was shown for it yet.
    fn load(&mut self, w: &WindowModel) {
        // The Screener's rows name a sender; the files are those of the newest mail there too.
        let view = if matches!(w.view, View::Screener | View::ScreenedOut) { &View::AllMail } else { &w.view };
        if let Some(t) = w.focused_thread() {
            let newest = w.shared.borrow().mailbox.shown_mail(view, &t).map(|m| m.id.clone());
            if let Some(id) = newest {
                if self.strip.records.first().is_some_and(|r| r.message == id) {
                    return;
                }
                if self.show_message(w, &t, &id) {
                    return;
                }
            }
        }
        let Some(t) = w.focused_thread() else { return };
        let msg = {
            let s = w.shared.borrow();
            s.mailbox.shown_mail(view, &t).map(|m| (m.account_id.clone(), m.id.clone()))
        };
        self.look_for_store();
        let (Some((account, message)), Some(s)) = (msg, self.services.as_ref()) else { return };
        if self.strip.records.first().is_some_and(|r| r.message == message) {
            return;
        }
        if let Ok(records) = s.cache.store.attachments_for_message(&account, &message) {
            let html = std::mem::take(&mut self.strip.html);
            self.show(records, html);
        }
    }

    /// Open a cloud chip's URL in the default browser.
    pub fn open_cloud(&self, url: &str) {
        if let Some(s) = self.services.as_ref() {
            s.handoff.desktop.open_url(url);
        }
    }

    fn bytes(&mut self, id: &str) -> Option<(AttachmentRecord, Vec<u8>)> {
        let now = self.now_ms;
        let mut r = self.strip.records.iter().find(|r| r.id == id)?.clone();
        if let Some(b) = self.raw.get(id) {
            return Some((r, b.clone()));
        }
        let s = self.services.as_ref()?;
        match s.cache.get(&mut r, now).ok().flatten() {
            Some(b) => Some((r, b.to_vec())),
            None => None,
        }
    }

    /// The bytes of `ids`; when some are neither in memory nor cached, `None`,
    /// and `cmd` runs once the message's source has been fetched.
    fn bytes_or_wait(&mut self, w: &WindowModel, ids: &[String], cmd: &'static str, arg: Option<&str>) -> Option<Vec<(AttachmentRecord, Vec<u8>)>> {
        let items: Vec<_> = ids.iter().filter_map(|id| self.bytes(id)).collect();
        if items.len() == ids.len() {
            return Some(items);
        }
        let missing: Vec<&AttachmentRecord> = ids.iter().filter(|id| !items.iter().any(|(r, _)| r.id == **id)).filter_map(|id| self.strip.records.iter().find(|r| r.id == *id)).collect();
        let (r, thread) = (missing.first()?, w.focused_thread()?);
        let p = Waiting {
            account: r.account.clone(),
            message: r.message.clone(),
            thread,
            cmd,
            arg: arg.map(str::to_string),
            chip: if ids.len() == 1 { self.chip_name(&ids[0]) } else { None },
            what: if missing.len() == 1 { r.filename.clone() } else { format!("{} attachments", missing.len()) },
        };
        if crate::reader::want_body(&p.account, &p.message, true) {
            self.note = Some(Note { message: p.message.clone(), line: "Downloading…".into() });
            self.waiting = Some(p);
        } else {
            p.failed(w);
        }
        None
    }

    /// A chip by its file name and which of that name it is: ids differ
    /// between the store's records and those read from the source.
    fn chip_name(&self, id: &str) -> Option<(String, usize)> {
        let chips = self.strip.chips();
        let i = chips.iter().position(|r| r.id == id)?;
        Some((chips[i].filename.clone(), chips[..i].iter().filter(|r| r.filename == chips[i].filename).count()))
    }

    fn chip_named(&self, (name, nth): &(String, usize)) -> Option<usize> {
        self.strip.chips().iter().enumerate().filter(|(_, r)| r.filename == *name).nth(*nth).map(|(i, _)| i)
    }

    /// Whether the strip has the message's own source behind it.
    pub fn has_source(&self) -> bool {
        !self.raw.is_empty()
    }

    /// Show the strip's message from its source if that is here now, keeping
    /// the focused file in focus.
    fn from_source(&mut self, w: &WindowModel, thread: &ThreadId, message: &MessageId) -> bool {
        let focused = self.focused_id().and_then(|id| self.chip_name(&id));
        if !self.show_message(w, thread, message) {
            return false;
        }
        self.strip.focused = focused.and_then(|f| self.chip_named(&f));
        true
    }

    /// Message sources arrived or could not be fetched: run the command that
    /// waited for one of them, if its message is still open, or say that the
    /// file could not be downloaded. True when something changed.
    pub fn settled(&mut self, w: &mut WindowModel, arrived: &[(AccountId, MessageId)], failed: &[(AccountId, MessageId, crate::reader::fetch::Why)]) -> bool {
        let Some(p) = self.waiting.clone() else { return false };
        let ours = |a: &AccountId, m: &MessageId| *a == p.account && *m == p.message;
        let lost = failed.iter().any(|(a, m, _)| ours(a, m));
        if !lost && !arrived.iter().any(|(a, m)| ours(a, m)) {
            return false;
        }
        (self.waiting, self.note) = (None, None);
        if lost {
            p.failed(w);
            return true;
        }
        if w.focused_thread().as_ref() != Some(&p.thread) || self.strip.records.first().is_none_or(|r| r.message != p.message) || self.confirm.is_some() {
            return true; // the user has moved on
        }
        let chip = self.from_source(w, &p.thread, &p.message).then(|| p.chip.as_ref().map(|c| self.chip_named(c)));
        let kept = self.strip.focused;
        match chip {
            // Its source has no such file, or can't be read.
            None | Some(Some(None)) => {
                p.failed(w);
                return true;
            }
            Some(Some(i)) => self.strip.focused = i,
            Some(None) => {}
        }
        // Quick Look is a toggle: one opened meanwhile is left alone.
        let showing = self.services.as_ref().is_some_and(|s| s.handoff.quick_look.is_some());
        if !(showing && p.cmd.starts_with("fini.attachment.quick_look")) {
            self.run(w, p.cmd, p.arg.as_deref());
        }
        self.strip.focused = kept;
        true
    }

    fn focused_id(&self) -> Option<String> {
        self.strip.focused_record().map(|r| r.id.clone())
    }

    fn open(&mut self, w: &mut WindowModel, id: &str, app: Option<&str>, confirmed: bool) {
        let cmd = if app.is_some() { "fini.attachment.open_with" } else { "fini.attachment.open" };
        let Some((r, b)) = self.bytes_or_wait(w, &[id.to_string()], cmd, app).and_then(|v| v.into_iter().next()) else { return };
        self.judge_sender(w);
        let a = self.strip.assessment(&r);
        let Some(s) = self.services.as_mut() else { return };
        let res = match app {
            Some(app) => s.handoff.open_with(&r, &b, &a, app, confirmed),
            None => s.handoff.open(&r, &b, &a, confirmed),
        };
        match res {
            Ok(Opened::NeedsConfirm(text)) => self.confirm = Some(Confirm { text, record: r.id.clone(), app: app.map(str::to_string) }),
            Ok(Opened::Preview) => self.show_sheet(w, r, b),
            Ok(Opened::Opened(_)) => {}
            Err(e) => notice(&w.shared, format!("Could not open {}: {e}", r.filename)),
        }
    }

    pub fn close_sheet(&mut self) {
        if let Some(s) = self.sheet.take() {
            self.let_go.extend(std::mem::take(&mut s.borrow_mut().strips).into_values().flatten());
        }
    }

    /// Show an HTML or SVG file over the reading pane; its chip has the keys.
    fn show_sheet(&mut self, w: &mut WindowModel, r: AttachmentRecord, bytes: Vec<u8>) {
        let Some(thread) = w.focused_thread() else { return };
        self.strip.focused = self.strip.chips().iter().position(|c| c.id == r.id);
        w.focus = Pane::Reader;
        let program = self.program.clone().or_else(|| std::env::current_exe().ok()).unwrap_or_default();
        self.sheet = Some(std::rc::Rc::new(std::cell::RefCell::new(sheet::Sheet::new(r, thread, bytes, program))));
    }

    fn quick_look(&mut self, w: &mut WindowModel, start: usize, cmd: &'static str) {
        if let Some(s) = self.services.as_mut() {
            if s.handoff.quick_look.is_some() {
                // The same command again closes the panel; focus returns to the chip.
                if let Ok(Some(id)) = s.handoff.close_quick_look() {
                    self.strip.focused = self.strip.chips().iter().position(|r| r.id == id);
                    w.focus = Pane::Reader;
                }
                return;
            }
        }
        // HTML and SVG are shown here, not by Quick Look: the file asked for, or
        // the first when all are asked for and there is no other kind.
        let chips = self.strip.chips();
        let all = cmd.ends_with("_all") && chips.iter().any(|r| !preview::is_markup(r));
        if let Some(id) = chips.get(start).filter(|r| !all && preview::is_markup(r)).map(|r| r.id.clone()) {
            if let Some((r, b)) = self.bytes_or_wait(w, &[id], cmd, None).and_then(|v| v.into_iter().next()) {
                self.show_sheet(w, r, b);
            }
            return;
        }
        let ids: Vec<String> = self.strip.chips().iter().map(|r| r.id.clone()).collect();
        let Some(items) = self.bytes_or_wait(w, &ids, cmd, None) else { return };
        if let Some(s) = self.services.as_mut() {
            let _ = s.handoff.quick_look(&items, start);
        }
    }

    /// The Quick Look panel closed by its own control.
    pub fn quick_look_closed(&mut self, w: &mut WindowModel) {
        if let Some(s) = self.services.as_mut() {
            if let Ok(Some(id)) = s.handoff.close_quick_look() {
                self.strip.focused = self.strip.chips().iter().position(|r| r.id == id);
                w.focus = Pane::Reader;
            }
        }
    }

    /// Open With's apps for the focused chip, the remembered one first (REQ-ATT-09).
    pub fn open_with_apps(&self) -> Vec<String> {
        match (self.strip.focused_record(), self.services.as_ref()) {
            (Some(r), Some(s)) => s.handoff.apps_for(r),
            _ => vec![],
        }
    }

    pub fn can_reveal(&self) -> bool {
        match (self.focused_id(), self.services.as_ref()) {
            (Some(id), Some(s)) => s.handoff.can_reveal(&id),
            _ => false,
        }
    }
}

/// Files dropped on a window (REQ-ATT-07): onto a composer they attach;
/// onto the list or the reader they open a new compose window with them.
/// Folders are refused with an offer to zip them.
pub fn drop_files(w: &mut WindowModel, target: DropTarget, paths: &[PathBuf]) -> usize {
    let (dirs, files): (Vec<&PathBuf>, Vec<&PathBuf>) = paths.iter().partition(|p| p.is_dir());
    if !dirs.is_empty() {
        notice(&w.shared, format!("Folders can't be attached. Zip “{}” first?", dirs[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    }
    let names: Vec<String> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    if names.is_empty() {
        return 0;
    }
    match (target, w.compose.as_mut()) {
        (DropTarget::Compose, Some(c)) => c.draft.attachments.extend(names.iter().cloned()),
        _ => {
            let account = w
                .focused_thread()
                .and_then(|t| w.shared.borrow().mailbox.thread(&t).map(|th| th.account_id.clone()))
                .or_else(|| w.filter.first().cloned())
                .or_else(|| w.shared.borrow().mailbox.accounts.first().map(|a| a.id().clone()));
            let Some(account) = account else { return 0 };
            let mut d = Draft::new(account, None);
            d.attachments = names.clone();
            w.requests.push(Request::OpenCompose(Box::new(d)));
        }
    }
    names.len()
}

/// Tell every window which message sources arrived or could not be fetched
/// ([`AttachmentsArea::settled`]).
pub fn sources_settled(cx: &mut gpui::App, arrived: &[(AccountId, MessageId)], failed: &[(AccountId, MessageId, crate::reader::fetch::Why)]) {
    for win in cx.windows() {
        let Some(h) = win.downcast::<MainView>() else { continue };
        let _ = h.update(cx, |v, _, cx| {
            if area(&mut v.model, |a, w| a.settled(w, arrived, failed)).unwrap_or(false) {
                cx.notify();
            }
        });
    }
}

/// Run a closure on the window's attachments area.
pub fn area<R>(w: &mut WindowModel, f: impl FnOnce(&mut AttachmentsArea, &mut WindowModel) -> R) -> Option<R> {
    with_area::<AttachmentsArea, _>(w, f)
}

impl Area for AttachmentsArea {
    fn name(&self) -> &'static str {
        "attachments"
    }

    fn run(&mut self, w: &mut WindowModel, cmd: &str, arg: Option<&str>) -> bool {
        if cmd.starts_with("fini.attachment.") {
            // A newer command replaces one still waiting, and what was said of it.
            if !matches!(cmd, "fini.attachment.next" | "fini.attachment.previous" | "fini.attachment.leave" | "fini.attachment.focus_strip") {
                (self.waiting, self.note) = (None, None);
            }
            // The source may have come since the strip was read from the store.
            if !self.has_source() {
                if let (Some(t), Some(m)) = (w.focused_thread(), self.strip.records.first().map(|r| r.message.clone())) {
                    self.from_source(w, &t, &m);
                }
            }
        }
        let n = self.strip.chips().len();
        if self.confirm.is_some() {
            // The confirmation is modal: Escape cancels; only its button confirms.
            match cmd {
                "fini.attachment.leave" | "fini.attachment.cancel" | "dialog.cancel" => {
                    self.confirm = None;
                    return true;
                }
                "fini.attachment.confirm" => {}
                c if c.starts_with("fini.attachment.") => return true,
                _ => {}
            }
        }
        if let Some(s) = self.sheet.clone() {
            match cmd {
                // Space again, Esc and Close: the chip keeps the focus.
                "fini.attachment.quick_look" | "fini.attachment.quick_look_all" | "fini.attachment.leave" => {
                    self.close_sheet();
                    return true;
                }
                "fini.attachment.open" | "fini.attachment.open_with" | "fini.attachment.next" | "fini.attachment.previous" | "fini.attachment.focus_strip" => return true,
                // A match behind the sheet could not be seen; the reader opens its bar.
                "fini.find" => {
                    self.close_sheet();
                    return false;
                }
                "fini.page_down" | "fini.page_up" if w.focus == Pane::Reader => {
                    s.borrow().page(cmd == "fini.page_down");
                    return true;
                }
                _ => {}
            }
        }
        match cmd {
            "fini.attachment.focus_strip" => {
                self.load(w);
                let n = self.strip.chips().len();
                if n == 0 || w.focus != Pane::Reader {
                    return false;
                }
                self.strip.focused = Some(0);
            }
            "fini.attachment.next" | "fini.attachment.previous" => {
                let Some(i) = self.strip.focused else { return false };
                self.strip.focused = Some(if cmd.ends_with("next") { (i + 1).min(n - 1) } else { i.saturating_sub(1) });
            }
            "fini.attachment.leave" => {
                if self.strip.focused.is_none() {
                    return false;
                }
                self.strip.focused = None;
            }
            "fini.attachment.open" => {
                let Some(id) = self.focused_id() else { return false };
                self.open(w, &id, arg, false);
            }
            "fini.attachment.open_with" => {
                let (Some(id), Some(app)) = (self.focused_id(), arg) else { return false };
                self.open(w, &id, Some(app), false);
            }
            "fini.attachment.confirm" => {
                if let Some(c) = self.confirm.take() {
                    self.open(w, &c.record, c.app.as_deref(), true);
                }
            }
            "fini.attachment.cancel" | "dialog.cancel" if self.confirm.is_some() => self.confirm = None,
            "fini.attachment.quick_look" => {
                let start = self.strip.focused.unwrap_or(0);
                if n == 0 {
                    return false;
                }
                self.quick_look(w, start, "fini.attachment.quick_look");
            }
            "fini.attachment.quick_look_all" => {
                if n == 0 {
                    return false;
                }
                self.quick_look(w, 0, "fini.attachment.quick_look_all");
            }
            "fini.attachment.save" => {
                let Some(id) = self.focused_id() else { return false };
                let Some((r, b)) = self.bytes_or_wait(w, &[id], "fini.attachment.save", None).and_then(|v| v.into_iter().next()) else { return true };
                if let Some(s) = self.services.as_mut() {
                    match s.handoff.save(&r, &b) {
                        Ok((_, toast)) => w.toast = Some(toast.into()),
                        Err(e) => notice(&w.shared, format!("Could not save: {e}")),
                    }
                }
            }
            "fini.attachment.save_as" => {
                // Menu only (the chip's context menu and File menu): a save panel at the last-used folder.
                let Some(id) = self.focused_id() else { return false };
                let dir = self.services.as_ref().map(|s| s.handoff.last_folder.clone()).unwrap_or_default();
                self.save_panel = Some((id, dir));
            }
            "fini.attachment.save_all" => {
                if n == 0 {
                    return false;
                }
                let ids: Vec<String> = self.strip.chips().iter().map(|r| r.id.clone()).collect();
                let Some(items) = self.bytes_or_wait(w, &ids, "fini.attachment.save_all", arg) else { return true };
                if let Some(s) = self.services.as_mut() {
                    let dir = arg.map(PathBuf::from).unwrap_or_else(|| s.handoff.last_folder.clone());
                    match s.handoff.save_all(&items, &dir) {
                        Ok(p) => w.toast = Some(format!("Saved {} attachments to {}", p.len(), dir.display()).into()),
                        Err(e) => notice(&w.shared, format!("Could not save: {e}")),
                    }
                }
            }
            "fini.attachment.copy" => {
                let Some(id) = self.focused_id() else { return false };
                if let Some((r, b)) = self.bytes_or_wait(w, &[id], "fini.attachment.copy", None).and_then(|v| v.into_iter().next()) {
                    if let Some(s) = self.services.as_mut() {
                        let _ = s.handoff.copy(&r, &b);
                    }
                }
            }
            "fini.attachment.reveal" => {
                let Some(id) = self.focused_id() else { return false };
                if let Some(s) = self.services.as_ref() {
                    if !s.handoff.reveal(&id) {
                        return true;
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn context(&self, w: &WindowModel) -> Option<&'static str> {
        (w.focus == Pane::Reader && self.strip.focused.is_some() && w.overlay.is_none()).then_some("AttachmentStrip")
    }

    fn menu_state(&self, _w: &WindowModel, state: &mut MenuState) {
        state.attachments = state.attachments.max(self.strip.chips().len());
    }

    fn render(&self, slot: Slot, w: &WindowModel, cx: &mut Context<MainView>) -> Option<AnyElement> {
        match slot {
            Slot::Overlay => crate::views::attachments::overlay(self, w, cx),
            _ => None,
        }
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
