//! The state of one Fini window, free of GPUI so every behaviour is
//! testable directly. Keys, menu items, the palette and clicks all end in
//! [`WindowModel::run`], the one command dispatcher (REQ-PLT-04).

use crate::commands::{self, Category, UNSHIPPED};
use crate::keymap::chord::{ChordState, KeyOutcome};
use crate::keymap::user::KeymapIssue;
use crate::keymap::{Contexts, Keymap, Stroke};
use crate::menus::model::MenuState;
use crate::menus::{AccountMenuInfo, Dynamic};
use crate::palette::{self, Entry, EntryKind, Ranked, Usage};
use crate::settings::Settings;
use crate::compose::composer::ComposerId;
use crate::state::compose::{ComposeFocus, Draft};
use crate::state::layout::{Frame, Layout, Mode, ReaderPosition, WindowKind};
use crate::state::session::{view_from_key, view_key, SavedWindow};
use crate::state::mailbox::{Health, Mailbox, Provider, Row, View};
use crate::state::text::{TextBuffer, TextEdit};
use crate::state::toast::{Toast, Undoes};
use crate::theme::dark_html::OriginalToggles;
use crate::theme::{Appearance, Density, SystemAccent, Theme, ThemeMode, Zoom};
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::triage::TriageAction;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Instant;

/// State every window shares.
pub struct Shared {
    pub mailbox: Mailbox,
    pub keymap: Keymap,
    pub keymap_issues: Vec<KeymapIssue>,
    pub settings: Settings,
    pub usage: Usage,
    pub system_appearance: Appearance,
    pub system_accent: SystemAccent,
    pub reduce_motion: bool,
    pub high_contrast: bool,
    /// What opens `mailto:` links. `None`: nothing, or not known.
    pub default_mail: Option<fini_platform::MailHandler>,
    /// Milliseconds since the epoch, for frecency, and for list times
    /// when `live_clock` is off (tests and design captures).
    pub now_ms: i64,
    /// Read the system clock for list times; off by default so tests and
    /// design captures are deterministic.
    pub live_clock: bool,
    /// Windows of any kind that are open, counted when the menus are built.
    pub windows_open: usize,
    /// Minutes east of UTC, for list times.
    pub tz_offset_min: i32,
    /// The self-updater (REQ-PLT-14).
    pub update: crate::update::UpdateState,
    /// The last draft that could not be opened, in Gmail.
    pub not_opened: Option<String>,
    /// What could not be read of `settings.json` (D257).
    pub unread_settings: crate::settings::unread::Unread,
    /// The drafts or messages that were set aside at this start.
    pub set_aside: Vec<crate::compose::copies::Noticed>,
    /// Fini's folder, once it is known.
    pub folder: Option<std::path::PathBuf>,
    /// By account: the files set aside that the question before its removal asks about.
    pub unassigned: std::collections::BTreeMap<String, crate::compose::copies::Unassigned>,
    /// Commands on search results that are not on this Mac yet (D240).
    pub when_here: crate::inbox::when_here::WhenHere,
}

impl Shared {
    /// Fini opens `mailto:` links.
    pub fn is_default_mail(&self) -> bool {
        self.default_mail.as_ref().is_some_and(|m| m.is_fini)
    }

    pub fn new(mailbox: Mailbox, keymap: Keymap) -> Shared {
        Shared {
            mailbox,
            keymap,
            keymap_issues: vec![],
            settings: Settings::default(),
            usage: Usage::default(),
            system_appearance: Appearance::Light,
            system_accent: SystemAccent::Blue,
            reduce_motion: false,
            high_contrast: false,
            default_mail: None,
            now_ms: 1_800_000_000_000,
            live_clock: false,
            windows_open: 1,
            tz_offset_min: 0,
            update: crate::update::UpdateState::default(),
            not_opened: None,
            unread_settings: Default::default(),
            set_aside: vec![],
            folder: None,
            unassigned: Default::default(),
            when_here: Default::default(),
        }
    }

    /// "Now" for list times.
    pub fn clock_ms(&self) -> i64 {
        if self.live_clock {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(self.now_ms)
        } else {
            self.now_ms
        }
    }

    /// The local date, as days since the epoch, and the UTC offset it is for.
    pub fn local_day(&self) -> (i64, i32) {
        ((self.clock_ms() + self.tz_offset_min as i64 * 60_000).div_euclid(86_400_000), self.tz_offset_min)
    }

    pub fn theme(&self) -> Theme {
        Theme {
            appearance: self.settings.theme.resolve(self.system_appearance),
            accent: self.settings.accent.resolve(self.system_accent),
            density: self.settings.density,
            font_size: self.settings.font_size,
            high_contrast: self.high_contrast,
            reduce_motion: self.reduce_motion,
            windows: cfg!(target_os = "windows"),
        }
    }
}

pub type SharedRef = Rc<RefCell<Shared>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    Sidebar,
    List,
    Reader,
    Banner,
    Search,
    /// The field of the reader's Find bar (REQ-SRC-13).
    Find,
    Compose,
}

/// Where a draft lives (10 "Compose: window and inline").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Placement {
    Inline,
    Window,
    /// Centred card over a scrim inside a full-screen window (REQ-WIN-12).
    Card,
}

#[derive(Clone, Debug)]
pub struct ComposeHost {
    pub draft: Draft,
    pub placement: Placement,
}

/// What a window asks the app to do; drained by the GPUI layer.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    OpenCompose(Box<Draft>),
    /// The same for a reply whose conversation is gone (D205). It takes the
    /// keyboard only if the person was `typing` in it.
    ReplyAlone { draft: Box<Draft>, typing: bool },
    OpenViewer,
    OpenThread(ThreadId),
    Close,
    FocusOrigin,
    OAuth(AccountId),
    /// "Revoke Access and Remove…", confirmed with the typed address.
    RemoveAccount { account: AccountId, address: String },
    Settings,
    /// Settings › Accounts, where the user picks which account is meant.
    Accounts,
    /// Settings › Accounts with the add-account sheet open.
    AddAccount,
    /// Hand a web address to the default browser.
    OpenUrl(String),
    /// Close every window, each as its own close does.
    CloseAll,
    MinimizeAll,
    /// The clipboard's text, without a picture beside it, at the caret.
    PastePlain,
    ToggleFullScreen,
    Minimize,
    Hide,
    HideOthers,
    Quit,
    AgentActivity,
    /// Window › Sync Activity (REQ-WIN-24).
    SyncActivity,
    /// "Check for Updates…" (REQ-PLT-14).
    CheckForUpdates,
    /// "Make Fini the Default Mail App" (REQ-PLT-10).
    MakeDefaultMail,
    /// About Fini: name and version, as a native alert.
    About,
    /// Put text on the clipboard.
    Copy(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    EmptyTrash { account: AccountId, label: String, count: u32 },
    EmptySpam { account: AccountId, label: String, count: u32 },
    MarkAllDone { critical: Vec<ThreadId>, others: Vec<ThreadId>, include_critical: bool },
    Revoke { account: AccountId, address: String, typed: String },
    /// Reply to a sender the provider could not confirm (REQ-SEC-15).
    ReplyAnyway { question: String, message: MessageId, all: bool, arg: Option<String> },
    /// The same at Send, when the sender was checked only after Reply (D265).
    SendAnyway { question: String, composer: ComposerId, done: bool },
    /// A file that was set aside, and the line of the banner about it.
    DeleteFile { file: std::path::PathBuf, line: String },
}

impl Dialog {
    pub fn title(&self) -> String {
        match self {
            Dialog::EmptyTrash { label, count, .. } => format!("Empty Trash for {label}? {count} messages will be deleted permanently."),
            Dialog::EmptySpam { label, count, .. } => format!("Empty Spam for {label}? {count} messages will be deleted permanently."),
            Dialog::MarkAllDone { critical, others, include_critical } => {
                let n = others.len() + if *include_critical { critical.len() } else { 0 };
                format!("Mark {n} threads done?")
            }
            Dialog::ReplyAnyway { question, .. } | Dialog::SendAnyway { question, .. } => question.clone(),
            Dialog::DeleteFile { .. } => "Delete this file?".into(),
            Dialog::Revoke { address, .. } => format!("Revoke access and remove {address}? Type the address to confirm."),
        }
    }

    /// What it says under its title.
    pub fn text(&self) -> Option<&'static str> {
        matches!(self, Dialog::DeleteFile { .. }).then_some("It may hold drafts or messages that are nowhere else. Fini can't bring them back.")
    }

    /// "Also mark the N Critical threads done" (REQ-MNU-21).
    pub fn checkbox(&self) -> Option<String> {
        match self {
            Dialog::MarkAllDone { critical, .. } if !critical.is_empty() => Some(format!("Also mark the {} Critical threads done", critical.len())),
            _ => None,
        }
    }

    pub fn confirm_enabled(&self) -> bool {
        match self {
            Dialog::Revoke { address, typed, .. } => typed == address,
            _ => true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PaletteState {
    pub query: TextBuffer,
    pub entries: Vec<Entry>,
    pub results: Vec<Ranked>,
    pub cursor: usize,
    /// The selection captured when the palette opened (REQ-KEY-09).
    pub captured: Vec<ThreadId>,
}

impl PaletteState {
    pub fn header(&self) -> Option<String> {
        match self.captured.len() {
            0 => None,
            1 => Some("Acting on 1 thread".into()),
            n => Some(format!("Acting on {n} threads")),
        }
    }

    pub fn titles(&self) -> Vec<String> {
        self.results.iter().map(|r| self.entries[r.index].title.clone()).collect()
    }

    pub fn row(&self, i: usize) -> Option<&Entry> {
        self.results.get(i).map(|r| &self.entries[r.index])
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OverlayRow {
    pub command: String,
    pub title: String,
    pub keys: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OverlaySection {
    pub title: String,
    pub rows: Vec<OverlayRow>,
}

#[derive(Clone, Debug)]
pub struct ShortcutOverlay {
    pub filter: TextBuffer,
    /// The context focused when it opened.
    pub context: String,
}

#[derive(Clone, Debug)]
pub enum Overlay {
    Palette(Box<PaletteState>),
    /// The Label list (D229), also for Move to… (D230). It takes the palette's keys.
    Labels(Box<crate::inbox::labels::LabelList>),
    Shortcuts(ShortcutOverlay),
}

/// A banner over the mail (10 "Banners").
#[derive(Clone, Debug, PartialEq)]
pub struct Banner {
    pub account: Option<AccountId>,
    pub text: String,
    pub critical: bool,
}

pub struct WindowModel {
    /// The text caret is in its visible half of a blink; typing and clicks
    /// show it at once (`caret_epoch` counts those, so a blink waits a beat).
    pub caret_on: bool,
    pub caret_epoch: u64,
    pub shared: SharedRef,
    pub kind: WindowKind,
    pub view: View,
    pub filter: Vec<AccountId>,
    pub focus: Pane,
    pub overlay: Option<Overlay>,
    /// The message-row context menu, open at a window point (REQ-MNU-10, D150).
    pub row_menu: Option<RowMenu>,
    /// The focused row's position in [`rows`](Self::rows). Its identity is
    /// `anchor`: the thread the cursor was last put on (D162).
    pub cursor: usize,
    /// `(cursor, thread)` when the cursor was last placed or settled. While
    /// `cursor` still equals the position, the thread wins: a list that
    /// reorders under the cursor (mail arriving, a sync) keeps the reader on
    /// the same thread. Code that assigns `cursor` directly breaks the tie.
    anchor: Option<(usize, ThreadId)>,
    pub selection: BTreeSet<ThreadId>,
    pub layout: Layout,
    /// "Show shortcut bar" in Settings as this window last followed it.
    footer_setting: bool,
    pub width: f32,
    pub height: f32,
    /// Stacked mode with the thread open full width.
    pub stacked_open: bool,
    pub chord: ChordState,
    pub search: TextBuffer,
    /// What is typed in the reader's Find bar.
    pub find: TextBuffer,
    /// The list shows results for a query still being typed (D177): no row
    /// is selected, so none is opened or marked read.
    pub search_preview: bool,
    /// No row is selected until the user picks one (`app::open_windows`).
    pub nothing_open: bool,
    pub compose: Option<ComposeHost>,
    pub back: Vec<View>,
    pub forward: Vec<View>,
    /// Index of the first visible row.
    pub scroll_top: usize,
    pub original: OriginalToggles,
    pub zoom: Zoom,
    pub full_screen: bool,
    pub dialog: Option<Dialog>,
    /// The message whose Reply was just confirmed (`Dialog::ReplyAnyway`).
    pub reply_anyway: Option<MessageId>,
    /// The message whose Send was just confirmed (`Dialog::SendAnyway`).
    pub send_anyway: Option<ComposerId>,
    /// A reply that opens once its search result is fetched.
    pub reply_when_here: Option<ReplyWhenHere>,
    /// This window, for a command that runs later: gone when it closes.
    pub me: Rc<()>,
    /// The focus ring of the question on screen ([`crate::views::question`]).
    pub ring: crate::views::question::Ring,
    pub toast: Option<Toast>,
    /// The send whose toast this window shows, or will again once a newer
    /// toast ends, by its Outbox key.
    pub following: Option<String>,
    /// The send whose toast comes up here once the Outbox's file has the
    /// message, by its Outbox key.
    pub awaits_toast: Option<String>,
    pub requests: Vec<Request>,
    /// Every command asked for, in order, refused ones too (tests read it).
    pub ran: Vec<String>,
    /// Search terms the list and the reader highlight for the current view
    /// (REQ-SRC-12); refreshed before each frame.
    pub highlight: Vec<String>,
    /// Saved searches' last fetched unread counts ("12", "99+"), by name
    /// (REQ-SRC-20); refreshed before each frame.
    pub saved_counts: std::collections::BTreeMap<String, String>,
    /// The thread a thread window shows.
    pub thread: Option<ThreadId>,
    /// "Approve first" style transient hint shown in the footer.
    pub hint: Option<String>,
    pub expanded_accounts: BTreeSet<AccountId>,
    pub spellcheck: bool,
    /// The list's top bar is on Unread, not All: the list shows only its
    /// unread threads (D169). Going to another view resets it to All.
    pub unread_only: bool,
    pub key_window: bool,
    /// The saved frame to reopen at (REQ-WIN-20).
    pub frame: Option<Frame>,
    /// Feature areas, asked before the shell (see `crate::areas`).
    pub areas: Vec<Box<dyn crate::areas::Area>>,
    /// The list an area owns, while the areas are detached.
    held: Option<HeldRows>,
    reply_place: Option<ReplyPlace>,
    /// The view's list, and the same with the open reply's row: see
    /// [`WindowModel::list`].
    with_reply: std::cell::RefCell<Option<(Rc<Vec<Row>>, Rc<Vec<Row>>)>>,
}

/// Where the conversation of the open reply was last shown.
#[derive(Clone)]
struct ReplyPlace {
    thread: ThreadId,
    at: usize,
    view: View,
    filter: Vec<AccountId>,
    unread_only: bool,
    back: Vec<View>,
    forward: Vec<View>,
}

const REPLY_ASKS: &str = "Choose Edit anyway or Cancel in the reply first: its change is not saved.";

/// Commands that can take a conversation out of the view, with the classify
/// and Screener ones.
const MOVES: [&str; 5] = ["fini.done", "fini.undone", "fini.mute", "fini.trash", "fini.spam"];

const LIST_PAGE: usize = 20;

/// Say something in the banner under the toolbar, where it stays until it is
/// clicked: a failure has no other place on screen in a mail window. While
/// sync runs, triage holds the notices and each mirror copies them out.
pub fn notice(shared: &SharedRef, line: String) {
    if let Some(hub) = crate::integration::hub() {
        hub.triage.lock().unwrap().banners.push(line.clone());
    }
    shared.borrow_mut().mailbox.notices.push(line);
}

/// What an area's list held when the areas were detached, and of which view.
struct HeldRows {
    view: View,
    filter: Vec<AccountId>,
    /// `None`: no area owns the list of that view.
    rows: Option<Rc<Vec<Row>>>,
}

/// Reply, Reply all or Forward on a search result that is not on this Mac yet
/// ([`crate::search::reply::reply_when_here`]).
#[derive(Clone, Debug, PartialEq)]
pub struct ReplyWhenHere {
    pub account: AccountId,
    pub thread: ThreadId,
    pub cmd: &'static str,
    pub arg: Option<String>,
    /// It was asked for since the key was pressed, also after a failure.
    pub asked: bool,
}

/// One account of the filter, as the tag beside the view title shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterToken {
    pub name: String,
    pub email: String,
    pub color: usize,
}

/// "Deverge (address)"; the address alone where it stands in for the name (D215).
pub fn account_and_address(name: &str, email: &str) -> String {
    if name == fini_core::account::brief_name(email) {
        email.to_string()
    } else {
        format!("{name} ({email})")
    }
}

/// Ends the sidebar label of an account that must sign in again (10 "States").
pub const AUTH_MARK: &str = " ⚠ auth";

/// Mailbox › Sync All Accounts.
pub fn sync_now() {
    if let Some(h) = crate::integration::runtime::hub() {
        h.request(crate::integration::engine::Cmd::PollNow);
    }
}

/// The mailbox's half of Go Offline and Go Online.
pub fn flip_online(shared: &SharedRef) {
    let mut s = shared.borrow_mut();
    let online = s.mailbox.offline_by_choice;
    s.mailbox.set_online(online);
}

pub fn toggle_agents(shared: &SharedRef) {
    let mut s = shared.borrow_mut();
    s.mailbox.agents_paused = !s.mailbox.agents_paused;
}

impl WindowModel {
    pub fn new(shared: SharedRef, kind: WindowKind) -> WindowModel {
        let (w, h) = kind.default_size();
        let footer = shared.borrow().settings.footer;
        WindowModel {
            caret_on: true,
            caret_epoch: 0,
            shared,
            kind,
            view: View::Inbox,
            filter: vec![],
            focus: if kind == WindowKind::Compose { Pane::Compose } else { Pane::List },
            overlay: None,
            row_menu: None,
            cursor: 0,
            selection: BTreeSet::new(),
            layout: Layout { footer_visible: footer, ..Layout::default() },
            footer_setting: footer,
            width: w,
            height: h,
            stacked_open: false,
            chord: ChordState::default(),
            search: TextBuffer::default(),
            find: TextBuffer::default(),
            search_preview: false,
            nothing_open: false,
            compose: None,
            back: vec![],
            forward: vec![],
            scroll_top: 0,
            original: OriginalToggles::default(),
            zoom: Zoom::default(),
            full_screen: false,
            dialog: None,
            reply_anyway: None,
            send_anyway: None,
            reply_when_here: None,
            me: Rc::default(),
            ring: Default::default(),
            toast: None,
            following: None,
            awaits_toast: None,
            requests: vec![],
            ran: vec![],
            highlight: vec![],
            saved_counts: Default::default(),
            thread: None,
            hint: None,
            expanded_accounts: BTreeSet::new(),
            spellcheck: true,
            unread_only: false,
            anchor: None,
            key_window: true,
            frame: None,
            areas: crate::areas::all(),
            held: None,
            reply_place: None,
            with_reply: Default::default(),
        }
    }

    pub fn thread_window(shared: SharedRef, thread: ThreadId) -> WindowModel {
        let mut m = WindowModel::new(shared, WindowKind::Thread);
        m.thread = Some(thread);
        m.focus = Pane::Reader;
        m
    }

    pub fn compose_window(shared: SharedRef, draft: Draft) -> WindowModel {
        let mut m = WindowModel::new(shared, WindowKind::Compose);
        m.compose = Some(ComposeHost { draft, placement: Placement::Window });
        m.focus = Pane::Compose;
        m
    }

    /// What relaunch needs to reopen this window (REQ-WIN-05, REQ-WIN-20).
    pub fn saved(&self, frame: Frame) -> SavedWindow {
        let draft = self.compose.as_ref().map(|c| &c.draft);
        SavedWindow {
            kind: self.kind,
            frame,
            view: self.thread.as_ref().map(|t| format!("thread:{t}")).unwrap_or_else(|| view_key(&self.view)),
            selection: self.focused_thread().map(|t| t.to_string()),
            layout: self.layout.clone(),
            // A reply in a mail window comes back from the kept drafts.
            draft_body: draft.filter(|_| self.kind == WindowKind::Compose).map(|d| d.body.text.clone()),
            draft_cursor: draft.map(|d| d.body.cursor).unwrap_or(0),
            draft_account: draft.map(|d| d.account.to_string()),
            kept: draft.and_then(|d| crate::compose::kept_key(&self.shared, d)),
            filter: self.filter.iter().map(|a| a.to_string()).collect(),
        }
    }

    pub fn restore(shared: SharedRef, w: &SavedWindow) -> WindowModel {
        let mut m = match (w.kind, w.view.strip_prefix("thread:")) {
            (WindowKind::Thread, Some(t)) => WindowModel::thread_window(shared, ThreadId::new(t)),
            (WindowKind::Compose, _) => {
                let account = AccountId::new(w.draft_account.clone().unwrap_or_default());
                let mut d = Draft::new(account, None);
                d.body = TextBuffer::new(w.draft_body.as_deref().unwrap_or(""));
                d.body.set_cursor(w.draft_cursor);
                WindowModel::compose_window(shared, d)
            }
            _ => {
                let mut m = WindowModel::new(shared, WindowKind::Viewer);
                m.view = view_from_key(&w.view);
                m
            }
        };
        m.layout = w.layout.clone();
        m.frame = Some(w.frame);
        // The account filter persists across launches (REQ-TRI-03). Kept as
        // saved: at launch the accounts may not be mirrored in yet.
        m.filter = w.filter.iter().map(|a| AccountId::new(a.as_str())).collect();
        if let Some(sel) = &w.selection {
            if let Some(i) = m.list().iter().position(|r| r.thread.as_str() == sel) {
                m.put_cursor(i);
            }
        }
        m
    }

    // ---- derived state -------------------------------------------------

    /// The list this window shows, in drawing order: the one list every row
    /// index refers to (D162). A row index read against any other list (the
    /// view's rows before the Notifications tab cut, say) names a different
    /// thread: 0.1.12 showed and answered the wrong mail that way.
    ///
    /// The conversation of an open reply has its row until the reply closes,
    /// also when a sync takes it out of the view (D205).
    pub fn list(&self) -> Rc<Vec<Row>> {
        let rows = self.view_list();
        let Some(p) = self.reply_place.as_ref().filter(|p| p.view == self.view && p.filter == self.filter && self.inline_reply() == Some(&p.thread)) else { return rows };
        let mut with = self.with_reply.borrow_mut();
        if let Some((of, all)) = with.as_ref().filter(|(of, _)| Rc::ptr_eq(of, &rows)) {
            debug_assert!(all.len() >= of.len());
            return all.clone();
        }
        let mut all = rows.clone();
        if !rows.iter().any(|r| r.thread == p.thread) {
            if let Some(t) = self.shared.borrow().mailbox.thread(&p.thread) {
                let band = rows.iter().take_while(|r| r.critical_band).count();
                Rc::make_mut(&mut all).insert(p.at.clamp(band, rows.len()), Row { thread: t.id.clone(), account: t.account_id.clone(), critical_band: false });
            }
        }
        *with = Some((rows, all.clone()));
        all
    }

    /// The list as the view has it.
    fn view_list(&self) -> Rc<Vec<Row>> {
        if let Some(t) = &self.thread {
            let s = self.shared.borrow();
            return Rc::new(s.mailbox.thread(t).map(|th| vec![Row { thread: t.clone(), account: th.account_id.clone(), critical_band: false }]).unwrap_or_default());
        }
        // An area's own list (search results, REQ-SRC-11) wins.
        if let Some(rows) = self.areas.iter().find_map(|a| a.rows(&self.view, self)) {
            return Rc::new(rows);
        }
        // While one of them works, the list stays the one on screen.
        if let Some(rows) = self.held.as_ref().filter(|h| h.view == self.view && h.filter == self.filter).and_then(|h| h.rows.clone()) {
            return rows;
        }
        let s = self.shared.borrow();
        if self.unread_only && self.view.has_read_filter() {
            // Unread cuts the list to its unread threads; the band above
            // stays (D169). The thread under the cursor stays too, though
            // opening it marked it read, so the reader never loses it; it
            // leaves once the cursor does.
            return s.mailbox.unread_rows(&self.view, &self.filter, self.anchor.as_ref().map(|(_, id)| id));
        }
        s.mailbox.rows_shared(&self.view, &self.filter)
    }

    pub fn rows(&self) -> Vec<Row> {
        (*self.list()).clone()
    }

    /// Run `f` with the areas detached from the window, and put them back,
    /// also when it panics. Inside another one there are none to give.
    pub(crate) fn with_areas<R>(&mut self, f: impl FnOnce(&mut Vec<Box<dyn crate::areas::Area>>, &mut Self) -> R) -> R {
        if self.held.is_some() {
            return f(&mut vec![], self);
        }
        let rows = self.areas.iter().find_map(|a| a.rows(&self.view, self)).map(Rc::new);
        self.held = Some(HeldRows { view: self.view.clone(), filter: self.filter.clone(), rows });
        let mut areas = std::mem::take(&mut self.areas);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut areas, self)));
        self.areas = areas;
        self.held = None;
        r.unwrap_or_else(|p| std::panic::resume_unwind(p))
    }

    /// The area at work changed its list: these are its rows now.
    pub(crate) fn rows_are(&mut self, rows: Option<Vec<Row>>) {
        if self.held.is_some() {
            self.held = Some(HeldRows { view: self.view.clone(), filter: self.filter.clone(), rows: rows.map(Rc::new) });
        }
    }

    /// An area is at work and the conversation the cursor was put on is not in
    /// the list: a command then acts on none, never on the one that has its
    /// number. Between commands the cursor goes to the next row, as after Done.
    pub(crate) fn row_is_gone(&self) -> bool {
        self.held.is_some()
            && self.thread.is_none()
            && self.anchor.as_ref().is_some_and(|(at, id)| *at == self.cursor && !self.list().iter().any(|r| r.thread == *id))
    }

    /// The conversation that the reply open in the reader is for.
    fn inline_reply(&self) -> Option<&ThreadId> {
        self.compose.as_ref().filter(|c| c.placement == Placement::Inline).and_then(|c| c.draft.reply_to.as_ref())
    }

    /// An open reply is drawn under its own conversation, never under another
    /// (REQ-CMP-04, D205). Run after anything that may have moved either:
    /// whoever goes to another conversation closes the reply, saved.
    pub fn settle_reply(&mut self) {
        let Some(t) = self.inline_reply().cloned() else {
            self.reply_place = None;
            self.with_reply.take();
            return;
        };
        if self.areas.is_empty() {
            return; // inside an area's command: after it
        }
        if self.shared.borrow().mailbox.thread(&t).is_none() && crate::reader::fetched(&self.shared, &t).is_none() {
            return crate::compose::reply_alone(self);
        }
        if self.focused_thread().as_ref() == Some(&t) {
            let rows = self.list();
            self.reply_place = Some(ReplyPlace {
                at: self.cursor_in(&rows),
                thread: t,
                view: self.view.clone(),
                filter: self.filter.clone(),
                unread_only: self.unread_only,
                back: self.back.clone(),
                forward: self.forward.clone(),
            });
            return;
        }
        if !crate::compose::leave_reply(self) {
            self.back_to_reply();
        }
    }

    /// The reply cannot close yet: its conversation is shown again, and why.
    fn back_to_reply(&mut self) {
        let Some(p) = self.reply_place.clone() else { return };
        self.view = p.view;
        self.filter = p.filter;
        self.unread_only = p.unread_only;
        self.back = p.back;
        self.forward = p.forward;
        self.search_preview = false;
        let at = self.list().iter().position(|r| r.thread == p.thread);
        self.set_cursor(at.unwrap_or(p.at));
        self.focus = Pane::Compose;
        self.hint = Some(REPLY_ASKS.into());
    }

    /// Where the cursor's row is now: the anchored thread's position while
    /// the cursor has not been moved since, else the cursor itself.
    /// Never past the last row, as after Done.
    fn cursor_in(&self, rows: &[Row]) -> usize {
        let at = match &self.anchor {
            Some((at, id)) if *at == self.cursor && rows.get(*at).map(|r| &r.thread) != Some(id) => {
                rows.iter().position(|r| &r.thread == id).unwrap_or(self.cursor)
            }
            _ => self.cursor,
        };
        at.min(rows.len().saturating_sub(1))
    }

    /// Put the cursor on row `i` of the list as it is now, and anchor it to
    /// that row's thread. Use this, not `cursor = i`, when placing it.
    pub fn put_cursor(&mut self, i: usize) {
        self.nothing_open = false;
        self.cursor = i;
        self.anchor = self.list().get(i).map(|r| (i, r.thread.clone()));
    }

    /// Put the cursor at `i`, anchored to `thread` wherever it is now.
    pub fn place_cursor(&mut self, i: usize, thread: Option<ThreadId>) {
        self.nothing_open = false;
        self.cursor = i;
        self.anchor = thread.map(|t| (i, t));
    }

    /// Bring `cursor` to its thread after the list changed under it, and
    /// anchor it there. Run before anything reads or moves the cursor.
    pub fn settle_cursor(&mut self) {
        let rows = self.list();
        let c = self.cursor_in(&rows);
        if c != self.cursor {
            self.cursor = c;
            if self.cursor < self.scroll_top {
                self.scroll_top = self.cursor;
            } else if self.cursor >= self.scroll_top + LIST_PAGE {
                self.scroll_top = self.cursor + 1 - LIST_PAGE;
            }
        }
        self.anchor = rows.get(self.cursor).map(|r| (self.cursor, r.thread.clone()));
        // A field that is not drawn takes no keys: another conversation has no
        // Find open, and a narrow window may show its list instead.
        if self.focus == Pane::Find {
            if self.mode() == Mode::Stacked && !self.stacked_open {
                self.focus = Pane::List;
            } else if !crate::reader::finding(self) {
                self.focus = Pane::Reader;
            }
        }
    }

    pub fn none_selected(&self) -> bool {
        self.search_preview || self.nothing_open
    }

    /// The thread the reader shows and R / A / F answer: the cursor's row
    /// in [`list`](Self::list), by thread id (D162).
    pub fn focused_thread(&self) -> Option<ThreadId> {
        if let Some(t) = &self.thread {
            return Some(t.clone());
        }
        if self.none_selected() {
            return None;
        }
        let rows = self.list();
        rows.get(self.cursor_in(&rows)).map(|r| r.thread.clone())
    }

    /// The cursor's row in [`list`](Self::list): on the Allowed tab, a sender (D171).
    pub fn focused_row(&self) -> Option<Row> {
        let rows = self.list();
        rows.get(self.cursor_in(&rows)).cloned()
    }

    /// The threads an action applies to: the selection, else the focused row.
    pub fn targets(&self) -> Vec<ThreadId> {
        if !self.selection.is_empty() {
            return self.selection.iter().cloned().collect();
        }
        if self.row_is_gone() {
            return vec![];
        }
        self.focused_thread().into_iter().collect()
    }

    pub fn mode(&self) -> Mode {
        if self.kind != WindowKind::Viewer {
            return Mode::ThreePane;
        }
        self.layout.mode(self.width)
    }

    /// The 09 context of the current focus.
    pub fn context(&self) -> String {
        if let Some(o) = &self.overlay {
            return match o {
                Overlay::Palette(_) | Overlay::Labels(_) => "Palette".into(),
                Overlay::Shortcuts(_) => "Overlay".into(),
            };
        }
        if self.dialog.as_ref().is_some_and(|d| matches!(d, Dialog::Revoke { .. })) {
            return "TextInput".into();
        }
        if let Some(c) = self.areas.iter().find_map(|a| a.context(self)) {
            return c.into();
        }
        match self.focus {
            Pane::Search => "SearchText".into(),
            Pane::Find => "FindText".into(),
            Pane::Banner => "Banner".into(),
            Pane::Compose => self.compose.as_ref().map(|c| c.draft.context()).unwrap_or("Compose").into(),
            Pane::Reader => "Reader".into(),
            Pane::List | Pane::Sidebar => self.view.list_context().into(),
        }
    }

    pub fn banners(&self) -> Vec<Banner> {
        let s = self.shared.borrow();
        let mut out = Vec::new();
        for issue in &s.keymap_issues {
            out.push(Banner { account: None, text: issue.banner_text(), critical: false });
        }
        if let Some((text, _)) = crate::settings::unread::notice(&s) {
            out.push(Banner { account: None, text: text.into(), critical: false });
        }
        if let Some(text) = s.update.banner() {
            out.push(Banner { account: None, text, critical: false });
        }
        // An alias fetch failed: the signatures may be stale or missing (D174).
        if let Some(n) = crate::compose::engine(&self.shared).borrow().signature_notice() {
            out.push(Banner { account: None, text: n, critical: false });
        }
        if let Some(n) = crate::compose::engine(&self.shared).borrow().save_notice() {
            out.push(Banner { account: None, text: n, critical: false });
        }
        // A change the provider refused was reverted: say so (REQ-TRI-24).
        if let Some(n) = s.mailbox.notices.last() {
            out.push(Banner { account: None, text: n.clone(), critical: false });
        }
        if s.mailbox.offline_by_choice {
            out.push(Banner { account: None, text: "Sending is paused. Messages wait in the Outbox until you choose Go Online.".into(), critical: false });
        }
        if s.mailbox.unreachable() {
            out.push(Banner { account: None, text: "You're offline. Changes are queued and sent when you reconnect.".into(), critical: false });
        }
        for a in &s.mailbox.accounts {
            if !self.filter.is_empty() && !self.filter.contains(a.id()) {
                continue;
            }
            match &a.health {
                Health::AuthExpired => out.push(Banner {
                    account: Some(a.id().clone()),
                    text: format!("{}: sign-in expired. Press ⏎ to sign in again.", a.brief()),
                    critical: true,
                }),
                Health::ProviderError { status, retry_in, detail } => out.push(Banner {
                    account: Some(a.id().clone()),
                    text: {
                        let what = match (*status, detail.is_empty()) {
                            (0, _) => detail.clone(),
                            (s, true) => format!("{s}"),
                            (s, false) => format!("{s}: {detail}"),
                        };
                        // No countdown is known for a sync error: say when, not "0 s".
                        let when = if *retry_in > 0 { format!("Retrying in {retry_in} s") } else { "Fini retries at the next sync".to_string() };
                        format!("Gmail returned an error for {} ({what}). {when}", a.account.email)
                    },
                    critical: false,
                }),
                Health::Stopped => out.push(Banner {
                    account: Some(a.id().clone()),
                    text: fini_sync::status::stopped_text(&a.account.email),
                    critical: false,
                }),
                Health::RateLimited { paused_for } => out.push(Banner {
                    account: Some(a.id().clone()),
                    text: format!("Gmail is rate limiting {} (429). Retrying in {paused_for} s", a.account.email),
                    critical: false,
                }),
                _ => {}
            }
        }
        out
    }

    /// The window title (REQ-WIN-24): "Inbox · DEV — Fini".
    pub fn title(&self) -> String {
        let s = self.shared.borrow();
        if let Some(t) = &self.thread {
            let subj = s.mailbox.thread(t).map(|t| t.subject.clone()).unwrap_or_default();
            return format!("{subj} — Fini");
        }
        if self.kind == WindowKind::Compose {
            return "New Message — Fini".into();
        }
        let mut t = self.view.title();
        if !self.filter.is_empty() {
            let labels: Vec<String> = self.filter.iter().filter_map(|a| s.mailbox.account(a)).map(|a| a.brief()).collect();
            t = format!("{t} · {}", labels.join(", "));
        }
        format!("{t} — Fini")
    }

    /// "Important › Harbour Legal" while a thread is open full width in
    /// stacked mode (the thread-reading frame's toolbar, D140).
    pub fn thread_breadcrumb(&self) -> Option<String> {
        if self.kind != WindowKind::Viewer || self.mode() != Mode::Stacked || !self.stacked_open {
            return None;
        }
        let id = self.focused_thread()?;
        let s = self.shared.borrow();
        let m = s.mailbox.shown_mail(&self.view, &id)?;
        let who = m.from.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| m.from.email.clone());
        Some(format!("{} › {who}", self.view.title()))
    }

    /// Footer hints for the focused pane, 4–7 of them, from the live keymap (REQ-WIN-13).
    pub fn footer_hints(&self) -> Vec<String> {
        self.footer_hint_pairs().into_iter().map(|(k, l)| format!("{k} {l}")).collect()
    }

    /// The footer's hints as (keys, label), drawn as keycaps (D135).
    pub fn footer_hint_pairs(&self) -> Vec<(String, String)> {
        let ctx = self.context();
        let cmds: &[&str] = match ctx.as_str() {
            "ComposeText" | "Compose" | "Autocomplete" | "QuoteBlock" => {
                &["fini.send", "fini.send_and_done", "fini.compose.attach", "fini.compose.pop_out", "fini.compose.close"]
            }
            "Reader" | "AttachmentStrip" => {
                // The thread-reading frame's bar, with Next message in Search's
                // place so the reader's keys stay its own (REQ-USR-07, D140).
                &["fini.done", "fini.star", "fini.reply", "fini.reply_all", "fini.forward", "fini.compose", "fini.view.metadata", "fini.next_message", "fini.palette"]
            }
            "SearchText" => &["fini.search.run", "fini.search.recent_next", "fini.search.close", "fini.palette"],
            "Banner" => &["fini.reauth_account", "fini.focus_next_pane", "fini.palette", "fini.shortcuts"],
            // A blocked row has no Block (D171).
            "Screener" if self.view == View::ScreenedOut => &[
                "fini.screener.allow",
                "fini.screener.allow_notifications",
                "fini.screener.allow_marketing",
                "fini.open",
                "fini.next",
                "fini.search",
                "fini.palette",
            ],
            // REQ-USR-07: the Screener shows its own decision keys.
            "Screener" => &[
                "fini.screener.allow",
                "fini.screener.allow_notifications",
                "fini.screener.allow_marketing",
                "fini.screener.block",
                "fini.open",
                "fini.next",
                "fini.search",
                "fini.palette",
            ],
            // The frame's bar (REQ-WIN-28).
            "Calendar" => &[
                "fini.calendar.today",
                "fini.calendar.previous_day",
                "fini.calendar.next_day",
                "fini.calendar.open",
                "fini.calendar.yes",
                "fini.calendar.maybe",
                "fini.calendar.no",
                "fini.search",
                "fini.palette",
            ],
            "Palette" => &["palette.run", "palette.next", "palette.previous", "palette.close"],
            "Overlay" => &["overlay.close", "fini.palette", "fini.search", "fini.compose"],
            // The inbox design frame's shortcut bar (D135).
            _ => &["fini.done", "fini.star", "fini.reply", "fini.reply_all", "fini.forward", "fini.compose", "fini.view.metadata", "fini.search", "fini.palette"],
        };
        let s = self.shared.borrow();
        let chain = Contexts::get().chain(&ctx);
        cmds.iter()
            .filter(|c| !UNSHIPPED.contains(c))
            .filter_map(|c| {
                // The binding the key press would reach: the most specific
                // context in the chain ("a" in Mail before ⇧⌘R in Global).
                let b = s.keymap.bindings_for(c).into_iter().filter_map(|b| chain.iter().position(|x| x == &b.context).map(|i| (i, b))).min_by_key(|(i, _)| *i)?.1;
                // On the Allowed tab Y is a move, not an allow (D171).
                let mode = || crate::areas::area_ref::<crate::calendar::area::CalendarArea>(self).map(|a| a.mode());
                let labels = matches!(self.overlay, Some(Overlay::Labels(_)));
                let label = match *c {
                    "palette.run" if labels => "Choose the label".to_string(),
                    "palette.next" if labels => "Next label".into(),
                    "palette.previous" if labels => "Previous label".into(),
                    "palette.close" if labels => "Close the list".into(),
                    "fini.screener.allow" if self.view == View::Allowed => "To Inbox".to_string(),
                    "fini.calendar.previous_day" if mode() == Some(crate::calendar::area::Mode::Week) => "Previous week".into(),
                    "fini.calendar.previous_day" if mode() == Some(crate::calendar::area::Mode::Month) => "Previous month".into(),
                    "fini.calendar.next_day" if mode() == Some(crate::calendar::area::Mode::Week) => "Next week".into(),
                    "fini.calendar.next_day" if mode() == Some(crate::calendar::area::Mode::Month) => "Next month".into(),
                    c => hint_label(c),
                };
                Some((b.keys.display(s.keymap.platform), label))
            })
            .take(9)
            .collect()
    }

    /// The chord continuation hint, after 300 ms (REQ-KEY-07).
    pub fn chord_hint(&self, now: Instant) -> Option<String> {
        if !self.chord.hint_visible(now) {
            return None;
        }
        let s = self.shared.borrow();
        let conts = s.keymap.continuations(&self.context(), self.chord.prefix());
        Some(conts.iter().filter(|(_, c)| !UNSHIPPED.contains(&c.as_str())).map(|(k, c)| format!("{} {}", k.display(s.keymap.platform), short_title(c))).collect::<Vec<_>>().join("  "))
    }

    /// Footer right side: sync state, offline badge, last agent action.
    /// The colour of the footer's dot: whether what it tells of is well.
    pub fn footer_healthy(&self) -> bool {
        match self.shows_calendar() {
            true => crate::calendar::live::healthy(),
            false => self.shared.borrow().mailbox.online,
        }
    }

    fn shows_calendar(&self) -> bool {
        self.view == View::Calendar && self.kind == WindowKind::Viewer
    }

    pub fn footer_status(&self) -> String {
        let s = self.shared.borrow();
        if self.shows_calendar() {
            return crate::calendar::live::footer(&s.settings, s.clock_ms(), &crate::reader::invite::desk().borrow().zone());
        }
        let mut parts = Vec::new();
        if s.mailbox.offline_by_choice {
            // Go Offline holds only what is sent; mail still arrives.
            parts.push(match self.outbox_len() {
                0 => "Sending paused".into(),
                n => format!("Sending paused · {n} in Outbox"),
            });
        }
        if s.mailbox.unreachable() {
            parts.push(format!("Offline · {} queued", s.mailbox.queue.len()));
        } else {
            let n = s.mailbox.accounts.iter().filter(|a| a.last_sync.is_some()).count();
            if n > 0 {
                parts.push(format!("{n} account{} synced", if n == 1 { "" } else { "s" }));
            }
        }
        for a in &s.mailbox.accounts {
            if let Health::FirstSync { done, total } = a.health {
                parts.push(format!("{}: syncing {done} of {total}", a.brief()));
            }
        }
        if s.mailbox.agents_paused {
            parts.push("Agents paused".into());
        }
        if s.mailbox.mcp_enabled {
            let k = s.mailbox.agents.iter().filter(|a| a.live).count();
            parts.push(format!("MCP: {k} agent{} connected", if k == 1 { "" } else { "s" }));
        }
        parts.join(" · ")
    }

    /// 03's empty state lines (REQ-WIN-19), or none when the view has rows.
    pub fn empty_state(&self) -> Option<Vec<String>> {
        if !self.list().is_empty() || self.kind != WindowKind::Viewer {
            return None;
        }
        let s = self.shared.borrow();
        let mut lines = vec![self.view.title(), "Nothing here".to_string()];
        for a in s.mailbox.accounts.iter().filter(|a| self.filter.is_empty() || self.filter.contains(a.id())) {
            match a.unhealthy_line() {
                Some(l) => lines.push(l),
                None => lines.push(format!("{} synced {}", a.brief(), a.last_sync.clone().unwrap_or_else(|| "never".into()))),
            }
        }
        if self.view.is_inbox_view() {
            let next = [View::Important, View::Other, View::Screener]
                .into_iter()
                .filter(|v| v != &self.view && !(self.view == View::Inbox && v == &View::Important))
                .map(|v| (s.mailbox.count(&v, &self.filter), v))
                .find(|(n, _)| *n > 0);
            if let Some((n, v)) = next {
                let key = v
                    .go_to_command()
                    .and_then(|c| s.keymap.bindings_for(c).into_iter().find(|b| b.keys.is_chord() || !b.keys.is_modifier_shortcut()).map(|b| b.keys.display(s.keymap.platform)))
                    .unwrap_or_default();
                lines.push(format!("{} has {n} · {key}", v.title()));
            }
        }
        Some(lines)
    }

    /// Sidebar rows in order (REQ-WIN-22): (label, view or None for headings).
    pub fn sidebar(&self) -> Vec<(String, Option<View>)> {
        self.sidebar_rows().into_iter().map(|(label, view, _)| (label, view)).collect()
    }

    /// [`sidebar`](Self::sidebar), with the account an account's own row is for.
    fn sidebar_rows(&self) -> Vec<(String, Option<View>, Option<AccountId>)> {
        let s = self.shared.borrow();
        let mut out: Vec<(String, Option<View>, Option<AccountId>)> = Vec::new();
        for v in View::SIDEBAR {
            if v == View::Snoozed && UNSHIPPED.contains(&"fini.go_to.snoozed") {
                continue;
            }
            let label = match v {
                View::Notifications | View::Marketing => format!("Other › {}", v.title()),
                // The sidebar's own wording, as the design draws the row (D169).
                View::AgentDrafts => "Agent drafts".into(),
                _ => v.title(),
            };
            out.push((label, Some(v), None));
        }
        // The Outbox, while anything waits to send: compose's holds, sends on
        // their way, queued and overdue (REQ-CMP-31, D168).
        if self.outbox_len() > 0 {
            out.push((View::Outbox.title(), Some(View::Outbox), None));
        }
        // Searches appears only once a search is saved (D136).
        if !s.mailbox.saved_searches.is_empty() {
            out.push(("Searches".into(), None, None));
        }
        for q in &s.mailbox.saved_searches {
            out.push((q.clone(), Some(View::Search(q.clone())), None));
        }
        // While an account's calendar is on (REQ-WIN-27). Its heading is drawn
        // with the row: no entry here, for an account may be named Calendar.
        if crate::calendar::live::offered(&s.settings) {
            out.push((View::Calendar.title(), Some(View::Calendar), None));
        }
        // Account rows carry the account's name, as the sidebar frame does
        // ("Personal", "Deverge", "Client"; D158).
        for a in &s.mailbox.accounts {
            let auth = if a.needs_reauth() { AUTH_MARK } else { "" };
            let name = a.name();
            out.push((format!("{name}{auth}"), None, Some(a.id().clone())));
            if self.expanded_accounts.contains(a.id()) {
                for f in ["Drafts", "Sent", "All Mail", "Spam", "Trash"].iter().map(|s| s.to_string()).chain(a.labels.iter().cloned()) {
                    out.push((format!("{name} › {f}"), Some(View::Folder { account: a.id().clone(), folder: f }), None));
                }
            }
        }
        out
    }

    /// The account filter tokens beside the view title (REQ-WIN-24).
    pub fn filter_tokens(&self) -> Vec<FilterToken> {
        let s = self.shared.borrow();
        self.filter.iter().filter_map(|a| s.mailbox.account(a)).map(|a| FilterToken { name: a.name(), email: a.account.email.clone(), color: a.color }).collect()
    }

    /// The menu predicate state (REQ-MNU-03, REQ-PLT-04).
    pub fn menu_state(&self) -> MenuState {
        let s = self.shared.borrow();
        let mb = &s.mailbox;
        let targets = self.targets();
        let focused = self.focused_thread();
        let reader = focused.is_some() && (self.focus == Pane::Reader || self.kind == WindowKind::Thread || self.layout.reader != ReaderPosition::Off);
        let ctx = self.context();
        let compose = self.compose.is_some() && self.focus == Pane::Compose;
        let text_ctx = Contexts::get().in_text(&ctx);
        let rows = self.list();
        let selected_account = focused.as_ref().and_then(|t| mb.thread(t)).map(|t| t.account_id.clone()).or_else(|| self.filter.first().cloned());
        let acc = selected_account.as_ref().and_then(|a| mb.account(a));
        let mut st = MenuState {
            selection: if self.focus == Pane::Compose { 0 } else { targets.len() },
            compose,
            compose_text: compose && self.compose.as_ref().is_some_and(|c| c.draft.focus != ComposeFocus::Quote),
            compose_inline: compose && self.compose.as_ref().is_some_and(|c| c.placement == Placement::Inline),
            reader,
            reader_focus: self.focus == Pane::Reader,
            online: !mb.unreachable(),
            list_focus: self.focus == Pane::List,
            in_inbox_or_other: matches!(self.view, View::Inbox | View::Important | View::Other | View::Notifications | View::Marketing),
            main_window: self.kind == WindowKind::Viewer,
            window_key: self.key_window,
            thread_window_key: self.kind == WindowKind::Thread,
            windows_open: s.windows_open,
            mcp_enabled: mb.mcp_enabled,
            gmail_account: acc.is_some_and(|a| a.account.provider == fini_core::account::ProviderKind::Gmail),
            thread_messages: focused.as_ref().map(|t| mb.thread_messages(t).len()).unwrap_or(0),
            attachments: focused.as_ref().map(|t| mb.attachment_count(t) as usize).unwrap_or(0),
            dark_mode: s.theme().dark(),
            html_message: reader,
            blocked_remote: false,
            list_unsubscribe: false,
            recipients: focused.as_ref().map(|t| mb.recipient_count(t)).unwrap_or(0),
            active_find: false,
            zoom_not_100: self.zoom != Zoom::default(),
            accounts: mb.accounts.len(),
            selected_account: acc.is_some(),
            selected_account_online: !mb.unreachable() && acc.is_some_and(|a| a.health == Health::Ok),
            banner_account: mb.accounts.iter().any(|a| a.needs_reauth()),
            trash_not_empty: acc.is_some_and(|a| a.trash > 0),
            spam_not_empty: acc.is_some_and(|a| a.spam > 0),
            view_unread: rows.iter().any(|r| mb.is_unread(&r.thread)),
            inbox_view: self.view.is_inbox_view(),
            view_threads: rows.len(),
            search_active: matches!(self.view, View::Search(_)),
            saved_searches: mb.saved_searches.len(),
            screener_on: true,
            possibly_critical: !mb.possibly_critical.is_empty(),
            default_mailto: s.is_default_mail(),
            at_top: self.scroll_top == 0,
            list_has_more: rows.len() > self.scroll_top + LIST_PAGE,
            history_back: !self.back.is_empty(),
            history_forward: !self.forward.is_empty(),
            last_message: true,
            first_message: true,
            // What is in Trash or Spam can be moved to the inbox, whatever else it has.
            selection_in_inbox: self.view.there().is_none() && targets.iter().all(|t| mb.in_inbox(t) && !mb.is_away(t)),
            screener_sender: targets.iter().any(|t| mb.belongs(&View::Screener, t)),
            agent_draft_selected: false,
            draft_is_reply: self.compose.as_ref().is_some_and(|c| c.draft.reply_to.is_some()),
            draft_has_recipient: self.compose.as_ref().is_some_and(|c| !c.draft.recipients.is_empty()),
            undo: crate::inbox::newest_undo(self).is_some() || s.when_here.newest(self).is_some(),
            text_undo: text_ctx && self.text_buffer().is_some_and(|b| b.can_undo()),
            redo: crate::inbox::redo_title(self).is_some(),
            text_selection: (text_ctx || matches!(self.overlay, Some(Overlay::Shortcuts(_)))) && self.text_buffer().is_some_and(|b| b.selection().is_some()),
            editable_focus: text_ctx || matches!(self.overlay, Some(Overlay::Shortcuts(_))),
            quoted_lines_selected: false,
        };
        drop(s);
        for a in &self.areas {
            a.menu_state(self, &mut st);
        }
        st
    }

    pub fn dynamic(&self) -> Dynamic {
        let s = self.shared.borrow();
        let mb = &s.mailbox;
        let f = self.focused_thread();
        Dynamic {
            sidebar_visible: !self.layout.sidebar_hidden,
            footer_visible: self.layout.footer_visible,
            reader: self.layout.reader,
            density: s.settings.density,
            theme: s.settings.theme,
            starred: f.as_ref().is_some_and(|t| mb.is_starred(t)),
            unread: f.as_ref().is_some_and(|t| mb.is_unread(t)),
            muted: f.as_ref().is_some_and(|t| mb.is_muted(t)),
            agents_paused: mb.agents_paused,
            offline: mb.offline_by_choice,
            original_colours: self.focused_message().is_some_and(|m| crate::reader::shows_original(self.original.is_original(m.as_str()))),
            full_screen: self.full_screen,
            undo_title: crate::inbox::undo_title(self),
            redo_title: crate::inbox::redo_title(self).unwrap_or("Redo".into()),
            spellcheck: self.spellcheck,
            plain_text: crate::compose::plain_only(self),
            account_sync_paused: false,
            accounts: mb
                .accounts
                .iter()
                .map(|a| AccountMenuInfo {
                    id: a.id().to_string(),
                    label: a.brief(),
                    email: a.account.email.clone(),
                    online_authorised: mb.online && a.health == Health::Ok,
                    trash: a.trash,
                    spam: a.spam,
                    needs_reauth: a.needs_reauth(),
                })
                .collect(),
        }
    }

    /// The text of the field that has the cursor.
    pub fn text_buffer(&self) -> Option<&TextBuffer> {
        if let Some(Overlay::Palette(p)) = &self.overlay {
            return Some(&p.query);
        }
        if let Some(Overlay::Labels(l)) = &self.overlay {
            return Some(&l.query);
        }
        if let Some(Overlay::Shortcuts(o)) = &self.overlay {
            return Some(&o.filter);
        }
        match self.focus {
            Pane::Search => Some(&self.search),
            Pane::Find => Some(&self.find),
            Pane::Compose => self.compose.as_ref().and_then(|c| match c.draft.focus {
                ComposeFocus::Recipients => Some(&c.draft.recipients),
                ComposeFocus::From => None,
                _ => Some(&c.draft.body),
            }),
            _ => None,
        }
    }

    fn text_buffer_mut(&mut self) -> Option<&mut TextBuffer> {
        match &mut self.overlay {
            Some(Overlay::Palette(p)) => return Some(&mut p.query),
            Some(Overlay::Labels(l)) => return Some(&mut l.query),
            Some(Overlay::Shortcuts(o)) => return Some(&mut o.filter),
            None => {}
        }
        match self.focus {
            Pane::Search => Some(&mut self.search),
            Pane::Find => Some(&mut self.find),
            Pane::Compose => self.compose.as_mut().and_then(|c| match c.draft.focus {
                ComposeFocus::Recipients => Some(&mut c.draft.recipients),
                ComposeFocus::From => None,
                _ => Some(&mut c.draft.body),
            }),
            _ => None,
        }
    }

    /// Select All, Copy and Cut while a text field has the cursor: they are the
    /// field's, also where it has nothing to give. False: no field has it.
    pub fn field_edit(&mut self, e: TextEdit) -> bool {
        let ctx = self.context();
        // The quote block and From are part of a message being written.
        if !Contexts::get().in_text(&ctx) && !matches!(ctx.as_str(), "QuoteBlock" | "Compose" | "Overlay") {
            return false;
        }
        let asks = self.dialog.is_some() || crate::views::question::asked(self).is_some();
        if asks || ctx == "QuoteBlock" || self.overlay.is_none() && self.editing_locked() {
            return true;
        }
        let Some(text) = self.text_buffer_mut().and_then(|b| b.edit(e)) else { return true };
        self.requests.push(Request::Copy(text));
        if e == TextEdit::Cut {
            self.rank_overlay();
        }
        true
    }

    /// While a text field has the cursor: whether its typing can be undone and
    /// redone (D274). Nothing can while a question waits or the preview shows.
    pub fn field_undo(&self) -> Option<(bool, bool)> {
        if crate::views::question::asked(self).is_some() {
            return Some((false, false));
        }
        let shortcuts = matches!(self.overlay, Some(Overlay::Shortcuts(_)));
        if !shortcuts && !Contexts::get().in_text(&self.context()) {
            return None;
        }
        if self.overlay.is_none() && self.editing_locked() {
            return Some((false, false));
        }
        let (undo, redo) = self.text_buffer().map_or((false, false), |b| (b.can_undo(), b.can_redo()));
        let draft = self.compose.as_ref().filter(|_| self.overlay.is_none() && self.focus == Pane::Compose);
        let block = draft.is_some_and(|c| c.draft.quote_was_removed()) || draft.is_some() && crate::compose::signature_opened(self);
        Some((undo || block, redo))
    }

    /// What an item of the Edit menu does here: Undo and Redo are about the
    /// field that has the cursor.
    pub fn edit_item<'a>(&self, id: &'a str) -> &'a str {
        match id {
            "fini.undo" if self.field_undo().is_some() => "text.undo",
            "fini.redo" if self.field_undo().is_some() => "text.redo",
            _ => id,
        }
    }

    /// The palette or the Label list shows what fits its query.
    fn rank_overlay(&mut self) {
        match &mut self.overlay {
            Some(Overlay::Palette(_)) => self.rerank(),
            Some(Overlay::Labels(l)) => l.rank(),
            _ => {}
        }
    }

    /// Show or hide the shortcut bar when its setting changed since this window
    /// last looked. Until then the window keeps what its own command chose.
    /// Whether it changed.
    pub fn follow_shortcut_bar(&mut self) -> bool {
        let on = self.shared.borrow().settings.footer;
        let changed = on != self.footer_setting;
        if changed {
            self.footer_setting = on;
            self.layout.footer_visible = on;
        }
        changed
    }

    /// Refresh what the frame draws from the areas: search highlight terms
    /// (also handed to the reader, REQ-SRC-12) and saved-search counts (REQ-SRC-20).
    pub fn refresh_derived(&mut self) {
        crate::calendar::area::settle(self);
        // The field shows the list's query, unless one is being typed (D177).
        crate::search::area(self, |a, w| a.settle(w));
        // The highlighted row follows its thread when the list moved (D162).
        self.settle_cursor();
        self.settle_reply();
        crate::inbox::labels::settle(self);
        let terms = crate::search::area(self, |a, w| a.highlight_terms(&w.view)).unwrap_or_default();
        crate::areas::with_area(self, |r: &mut crate::reader::ReaderArea, _| r.state.borrow_mut().highlight = terms.clone());
        self.highlight = terms;
        self.saved_counts = crate::search::area(self, |a, _| {
            a.saved.list.iter().filter_map(|s| a.saved.count(&s.name).map(|c| (s.name.clone(), c.label()))).collect()
        })
        .unwrap_or_default();
    }

    /// What each sidebar row shows as its count: unread for views and
    /// accounts, the saved search's count for a saved search (REQ-SRC-20).
    pub fn sidebar_count_labels(&self) -> Vec<Option<String>> {
        self.sidebar_figures().0
    }

    /// The labels of [`Self::sidebar_count_labels`], the number of
    /// [`Self::sidebar_critical`] and the label of "All accounts" (the sum of
    /// the accounts' counts) from one count of the mail. A frame takes them
    /// from here: counting goes through every thread.
    pub fn sidebar_figures(&self) -> (Vec<Option<String>>, usize, Option<String>) {
        let live = self.live_counts();
        let counts = self.counts_by_row(live.as_ref());
        let label = |n: usize| (n > 0).then(|| n.to_string());
        let labels = self
            .sidebar()
            .iter()
            .enumerate()
            .map(|(i, (_, v))| match v {
                Some(View::Search(q)) => self.saved_counts.get(q).filter(|c| c.as_str() != "0").cloned(),
                _ => counts.get(i).copied().flatten().and_then(label),
            })
            .collect();
        let all = live.as_ref().and_then(|c| label(c.accounts.values().sum()));
        (labels, live.map_or(0, |c| c.critical), all)
    }

    /// Byte ranges of row `i`'s subject and snippet to highlight.
    pub fn row_highlights(&self, i: usize) -> (Vec<std::ops::Range<usize>>, Vec<std::ops::Range<usize>>) {
        if self.highlight.is_empty() {
            return (vec![], vec![]);
        }
        let Some(r) = self.list().get(i).cloned() else { return (vec![], vec![]) };
        let s = self.shared.borrow();
        let subject = s.mailbox.thread(&r.thread).map(|t| t.subject.clone()).unwrap_or_default();
        let snippet = s.mailbox.row_mail(&self.view, &r).map(|m| m.snippet.clone()).unwrap_or_default();
        (crate::search::local::highlight(&subject, &self.highlight), crate::search::local::highlight(&snippet, &self.highlight))
    }

    // ---- keys ----------------------------------------------------------

    /// Feed one keystroke. Returns whether Fini consumed it.
    pub fn key(&mut self, stroke: Stroke, now: Instant) -> bool {
        self.settle_cursor();
        self.chord.expire(now);
        let ctx = self.context();
        // Tab and Shift-Tab move between the composer's fields, From to the
        // body (editor behaviour, as ↓ into the quote block: 09 notes).
        if stroke.key == "tab" && !stroke.cmd && !stroke.ctrl && !stroke.alt && self.focus == Pane::Compose && self.compose.is_some() && matches!(ctx.as_str(), "ComposeText" | "Autocomplete" | "Compose") {
            self.run_arg("fini.compose.field", Some(if stroke.shift { "previous" } else { "next" }));
            return true;
        }
        if let Some(e) = TextEdit::from_stroke(&stroke) {
            if !self.chord.is_pending() && self.field_edit(e) {
                return true;
            }
        }
        // The shortcut list's text has its own undo, as every field (D274).
        if ctx == "Overlay" && stroke.key == "z" && stroke.cmd && !stroke.ctrl && !stroke.alt && !self.chord.is_pending() {
            self.text_undo(!stroke.shift);
            return true;
        }
        // The macOS text-editing keys belong to the focused field, before
        // any binding (09's Cocoa text keys, D164).
        if let Some(op) = crate::state::text::TextOp::from_stroke(&stroke) {
            if (Contexts::get().in_text(&ctx) || ctx == "Overlay") && !self.chord.is_pending() {
                if self.editing_locked() {
                    return true;
                }
                if let Some(b) = self.text_buffer_mut() {
                    let was = b.text.clone();
                    b.apply(op);
                    if b.text != was {
                        self.rank_overlay();
                    }
                    return true;
                }
            }
        }
        let outcome = {
            let s = self.shared.borrow();
            self.chord.press(&s.keymap, &ctx, stroke.clone(), now)
        };
        match outcome {
            KeyOutcome::Run { command, keys, .. } => {
                // ⇧R is one slip from R (Reply): it opens nothing by surprise (REQ-KEY-30).
                if command == "fini.reauth_account" && !self.sign_in_expired() {
                    self.toast = Some("No account needs to sign in again".into());
                    return true;
                }
                let arg = if command == "fini.account.n" { keys.last().map(|s| s.key.clone()) } else { None };
                self.run_arg(&command, arg.as_deref());
                true
            }
            KeyOutcome::Pending | KeyOutcome::Swallowed => true,
            KeyOutcome::Unhandled => self.unhandled(&stroke),
        }
    }

    /// A key while a question is up. The keys that act on the app itself (Quit,
    /// Hide, Minimise) are not the question's.
    pub fn question_passes(&self, stroke: &Stroke) -> bool {
        const PASS: [&str; 5] = ["app.quit", "app.hide", "app.hide_others", "window.minimize", "window.minimize_all"];
        let s = self.shared.borrow();
        matches!(s.keymap.resolve("Global", std::slice::from_ref(stroke)), crate::keymap::Resolution::Command { command, .. } if PASS.contains(&command.as_str()))
    }

    /// Typing in the question's text field.
    pub fn question_types(&mut self, stroke: &Stroke) {
        self.unhandled(stroke);
    }

    /// Typing and editing keys in text contexts; arrow navigation that 09
    /// leaves to the field.
    fn unhandled(&mut self, s: &Stroke) -> bool {
        let ctx = self.context();
        if !Contexts::get().in_text(&ctx) && ctx != "QuoteBlock" && ctx != "Overlay" {
            return false;
        }
        if s.cmd || s.ctrl {
            return false;
        }
        if ctx == "ComposeText" {
            let field = crate::compose::focused_field(self);
            match (field, s.key.as_str()) {
                // The From control opens its list from the keyboard.
                (Some("from"), "enter" | "space" | "down") => {
                    self.run("fini.compose.from");
                    return true;
                }
                (Some("from"), _) => return false,
                // Enter in a recipient field commits what was typed.
                (Some("to" | "cc" | "bcc"), "enter") => {
                    self.run_arg("fini.compose.field", Some("commit"));
                    return true;
                }
                (Some("body"), "enter") => {
                    self.edit(Some("\n"));
                    return true;
                }
                _ => {}
            }
        }
        if s.key == "down" && ctx == "ComposeText" {
            if let Some(c) = &mut self.compose {
                if c.draft.focus == ComposeFocus::Body && c.draft.quote.is_some() {
                    c.draft.focus = ComposeFocus::Quote;
                    return true;
                }
            }
            return false;
        }
        if matches!(s.key.as_str(), "left" | "right") && !s.alt {
            let d = if s.key == "left" { -1 } else { 1 };
            return match self.text_buffer_mut() {
                Some(b) => {
                    b.move_cursor(d, s.shift);
                    true
                }
                None => false,
            };
        }
        let text = match s.key.as_str() {
            "backspace" => None,
            "space" => Some(" ".to_string()),
            k if k.chars().count() == 1 => Some(if s.shift { k.to_uppercase() } else { k.to_string() }),
            _ => return false,
        };
        self.edit(text.as_deref());
        true
    }

    /// The composer's body is showing its preview (REQ-CMP-18): it is
    /// read-only until the preview is closed (D165).
    fn editing_locked(&self) -> bool {
        self.focus == Pane::Compose
            && self.compose.as_ref().is_some_and(|c| matches!(c.draft.focus, ComposeFocus::Body | ComposeFocus::Quote))
            && crate::compose::previewing(self)
    }

    /// Insert text (or backspace with `None`) into the focused field.
    pub fn edit(&mut self, text: Option<&str>) {
        if self.overlay.is_none() && self.dialog.is_none() && self.editing_locked() {
            return;
        }
        let apply = |b: &mut TextBuffer| match text {
            Some(t) => b.insert(t),
            None => b.backspace(),
        };
        match &mut self.overlay {
            Some(Overlay::Palette(p)) => {
                apply(&mut p.query);
                self.rerank();
                return;
            }
            Some(Overlay::Labels(l)) => {
                apply(&mut l.query);
                l.rank();
                return;
            }
            Some(Overlay::Shortcuts(o)) => {
                apply(&mut o.filter);
                return;
            }
            None => {}
        }
        if let Some(Dialog::Revoke { typed, .. }) = &mut self.dialog {
            match text {
                Some(t) => typed.push_str(t),
                None => {
                    typed.pop();
                }
            }
            return;
        }
        let recipient = matches!(crate::compose::focused_field(self), Some("to" | "cc" | "bcc"));
        match self.focus {
            Pane::Search => apply(&mut self.search),
            Pane::Find => apply(&mut self.find),
            Pane::Compose => {
                if let Some(c) = &mut self.compose {
                    match text {
                        Some(t) => c.draft.type_text(t),
                        None => match c.draft.focus {
                            ComposeFocus::Recipients if recipient && c.draft.recipients.selection().is_none() => {
                                // Backspace with nothing typed takes the last token back off.
                                match crate::compose::addr::drop_last_token(&c.draft.recipients.text) {
                                    Some(rest) => {
                                        c.draft.recipients.clear();
                                        c.draft.recipients.insert(&rest);
                                    }
                                    None => c.draft.recipients.backspace(),
                                }
                            }
                            ComposeFocus::Recipients => c.draft.recipients.backspace(),
                            ComposeFocus::From => {}
                            _ => c.draft.body.backspace(),
                        },
                    }
                }
            }
            _ => {}
        }
    }

    // ---- commands ------------------------------------------------------

    /// The one account this window shows: the filter's, or the only one there is.
    pub fn shown_account(&self) -> Option<AccountId> {
        let s = self.shared.borrow();
        match (self.filter.as_slice(), s.mailbox.accounts.as_slice()) {
            ([a], _) => s.mailbox.account(a).map(|a| a.id().clone()),
            ([], [a]) => Some(a.id().clone()),
            _ => None,
        }
    }

    /// Has the sign-in of an account this window shows expired?
    fn sign_in_expired(&self) -> bool {
        let s = self.shared.borrow();
        s.mailbox.accounts.iter().any(|a| a.needs_reauth() && (self.filter.is_empty() || self.filter.contains(a.id())))
    }

    /// Whom Re-authenticate means (09 "Re-authentication"): the account named
    /// by `arg`, else the one shown, else one that needs it: the focused
    /// thread's before the first in the sidebar. `None`: Fini cannot tell.
    pub fn reauth_target(&self, arg: Option<&str>) -> Option<AccountId> {
        let known = |id: &AccountId| self.shared.borrow().mailbox.account(id).map(|a| a.id().clone());
        if let Some(a) = arg {
            return known(&AccountId::new(a));
        }
        if let Some(a) = self.shown_account() {
            return Some(a);
        }
        let needing: Vec<AccountId> = self.banners().into_iter().filter(|b| b.critical).filter_map(|b| b.account).collect();
        let focused = self.focused_thread().and_then(|t| self.shared.borrow().mailbox.thread(&t).map(|t| t.account_id.clone()));
        focused.filter(|f| needing.contains(f)).or_else(|| needing.first().cloned())
    }

    pub fn run(&mut self, cmd: &str) -> bool {
        self.run_arg(cmd, None)
    }

    /// Run a command by id. Unknown ids are refused; unshipped ones too
    /// (REQ-MNU-08).
    pub fn run_arg(&mut self, cmd: &str, arg: Option<&str>) -> bool {
        self.settle_cursor();
        let history = matches!(cmd, "fini.undo" | "fini.redo");
        let moves = MOVES.contains(&cmd) || cmd.starts_with("fini.classify.") || cmd.starts_with("fini.screener.");
        let reply = self.inline_reply().cloned().filter(|t| history || moves && self.targets().contains(t));
        if reply.is_some() && moves && crate::compose::asks(self) {
            self.ran.push(cmd.to_string());
            self.back_to_reply();
            return true;
        }
        self.taking(reply, |w| w.run_command(cmd, arg))
    }

    /// Do what the person asked, which may take `reply`, the open reply's
    /// conversation, out of the view: then the reply closes, saved, and the
    /// row goes. What a sync takes out stays until the reply closes (D205).
    fn taking(&mut self, reply: Option<ThreadId>, act: impl FnOnce(&mut Self) -> bool) -> bool {
        let listed = |w: &Self, t: &ThreadId| w.view_list().iter().any(|r| r.thread == *t);
        let reply = reply.filter(|t| listed(self, t));
        let handled = act(self);
        if let Some(t) = reply.filter(|t| self.inline_reply() == Some(t)) {
            let closes = self.kind == WindowKind::Thread && self.requests.iter().any(|r| matches!(r, Request::Close));
            if (closes || !listed(self, &t)) && !crate::compose::leave_reply(self) {
                self.back_to_reply();
            }
        }
        self.settle_reply();
        handled
    }

    fn run_command(&mut self, cmd: &str, arg: Option<&str>) -> bool {
        self.ran.push(cmd.to_string());
        if UNSHIPPED.contains(&cmd) {
            return false;
        }
        if let Some(e) = TextEdit::from_command(cmd) {
            if self.field_edit(e) {
                return true;
            }
            // Only a main window shows a list; a conversation's own window has that one to copy.
            let here = match e {
                TextEdit::SelectAll => self.kind == WindowKind::Viewer,
                TextEdit::Copy => self.kind != WindowKind::Compose,
                TextEdit::Cut => false,
            };
            if !here {
                return false;
            }
        }
        if matches!(cmd, "text.undo" | "text.redo") && self.field_undo() == Some((false, false)) {
            return true;
        }
        self.settle_cursor();
        // Compose's tick runs by itself: it is nobody's next command.
        if cmd != "fini.compose.tick" {
            self.hint = None;
        }
        if cmd == "fini.undo" && crate::inbox::when_here::take_back(self) {
            return true;
        }
        let handled = self.with_areas(|areas, w| areas.iter_mut().any(|a| a.run(w, cmd, arg)));
        if handled {
            return true;
        }
        let targets = self.targets();
        match cmd {
            "fini.palette" => self.open_palette(),
            "palette.close" | "overlay.close" => self.overlay = None,
            "palette.next" => self.palette_move(1),
            "palette.previous" => self.palette_move(-1),
            "palette.run" if matches!(self.overlay, Some(Overlay::Labels(_))) => crate::inbox::labels::choose(self, None),
            // Nothing in the Label list to go to.
            "palette.go_to" if matches!(self.overlay, Some(Overlay::Labels(_))) => {}
            "palette.run" | "palette.go_to" => self.palette_run(),
            "fini.shortcuts" => {
                let context = self.context();
                self.overlay = Some(Overlay::Shortcuts(ShortcutOverlay { filter: TextBuffer::default(), context }));
            }
            "fini.next" => self.move_cursor(1),
            "fini.previous" => self.move_cursor(-1),
            "fini.first" => self.set_cursor(0),
            "fini.last" => {
                let n = self.list().len();
                self.set_cursor(n.saturating_sub(1))
            }
            "fini.select" => {
                if let Some(t) = self.focused_thread() {
                    if !self.selection.remove(&t) {
                        self.selection.insert(t);
                    }
                }
            }
            "fini.select_next" | "fini.select_previous" => {
                if let Some(t) = self.focused_thread() {
                    self.selection.insert(t);
                }
                self.move_cursor(if cmd.ends_with("next") { 1 } else { -1 });
                if let Some(t) = self.focused_thread() {
                    self.selection.insert(t);
                }
            }
            "fini.select_all" => self.selection = self.rows().into_iter().map(|r| r.thread).collect(),
            "fini.open" => {
                if self.focused_thread().is_some() {
                    if self.mode() == Mode::Stacked {
                        self.stacked_open = true;
                    }
                    self.focus = Pane::Reader;
                }
            }
            "fini.open_in_window" => {
                if let Some(t) = self.focused_thread() {
                    self.requests.push(Request::OpenThread(t));
                }
            }
            "fini.back" => {
                if !self.selection.is_empty() {
                    self.selection.clear();
                } else if self.focus == Pane::Reader {
                    self.stacked_open = false;
                    self.focus = Pane::List;
                }
            }
            "fini.done" => self.triage(TriageAction::Done, targets),
            "fini.undone" => self.triage(crate::inbox::to_inbox(&self.view), targets),
            "fini.star" => self.triage(TriageAction::ToggleStar, targets),
            "fini.toggle_read" => {
                let unread = targets.iter().any(|t| self.shared.borrow().mailbox.is_unread(t));
                self.triage(if unread { TriageAction::MarkRead } else { TriageAction::MarkUnread }, targets)
            }
            "fini.mute" => self.triage(TriageAction::Mute, targets),
            "fini.classify.critical" => self.triage(TriageAction::Reclassify(MailClass::Critical), targets),
            "fini.classify.important" => self.triage(TriageAction::Reclassify(MailClass::Important), targets),
            "fini.classify.notification" => self.triage(TriageAction::Reclassify(MailClass::Notification), targets),
            "fini.classify.marketing" => self.triage(TriageAction::Reclassify(MailClass::Marketing), targets),
            "fini.screener.allow" => self.triage(TriageAction::ScreenIn, targets),
            "fini.screener.allow_notifications" | "fini.screener.allow_marketing" => {
                let class = if cmd.ends_with("notifications") { MailClass::Notification } else { MailClass::Marketing };
                self.triage(TriageAction::Reclassify(class), targets.clone());
                self.triage(TriageAction::ScreenIn, targets);
            }
            "fini.screener.block" => self.triage(TriageAction::ScreenOut, targets),
            "fini.trash" => self.triage(TriageAction::Trash, targets),
            "fini.spam" => self.triage(TriageAction::Spam, targets),
            "fini.undo" => {
                let t = self.shared.borrow_mut().mailbox.undo();
                if let Some(t) = t {
                    self.toast = Some(t.into()); // "Undid Done (1 message)"
                }
                self.clamp_cursor();
            }
            "fini.redo" => {
                self.shared.borrow_mut().mailbox.redo();
                self.clamp_cursor();
            }
            "text.undo" => {
                self.text_undo(true);
            }
            "text.redo" => {
                self.text_undo(false);
            }
            "fini.next_split" | "fini.previous_split" => {
                const SPLITS: [View; 3] = [View::Important, View::Other, View::Screener];
                let cur = if self.view == View::Inbox { View::Important } else { self.view.clone() };
                let i = SPLITS.iter().position(|v| *v == cur).unwrap_or(0) as isize;
                let d = if cmd.ends_with("next_split") { 1 } else { -1 };
                let n = SPLITS[((i + d).rem_euclid(3)) as usize].clone();
                self.go(n);
            }
            "fini.focus_next_pane" => self.cycle_pane(1),
            "fini.focus_previous_pane" => self.cycle_pane(-1),
            "fini.account.all" => self.filter.clear(),
            "fini.account.n" => {
                let n: usize = arg.and_then(|a| a.parse().ok()).unwrap_or(1);
                let id = self.shared.borrow().mailbox.registry.shortcut_account(n as u8).map(|a| a.id.clone());
                if let Some(id) = id {
                    self.filter = vec![id];
                    self.clamp_cursor();
                }
            }
            "fini.account.next" | "fini.account.previous" => {
                let ids: Vec<AccountId> = self.shared.borrow().mailbox.accounts.iter().map(|a| a.id().clone()).collect();
                if !ids.is_empty() {
                    let cur = self.filter.first().and_then(|f| ids.iter().position(|i| i == f));
                    let n = match (cur, cmd.ends_with("next")) {
                        (None, true) => 0,
                        (None, false) => ids.len() - 1,
                        (Some(i), true) => (i + 1) % ids.len(),
                        (Some(i), false) => (i + ids.len() - 1) % ids.len(),
                    };
                    self.filter = vec![ids[n].clone()];
                }
            }
            "fini.history.back" => {
                if let Some(v) = self.back.pop() {
                    self.forward.push(std::mem::replace(&mut self.view, v));
                    self.put_cursor(0);
                }
            }
            "fini.history.forward" => {
                if let Some(v) = self.forward.pop() {
                    self.back.push(std::mem::replace(&mut self.view, v));
                    self.put_cursor(0);
                }
            }
            "fini.search" => self.focus = Pane::Search,
            "fini.search.close" => {
                self.focus = Pane::List;
            }
            "fini.search.run" => {
                let q = self.search.text.trim().to_string();
                if !q.is_empty() {
                    self.go(View::Search(q));
                }
                self.focus = Pane::List;
            }
            "fini.view.sidebar" => self.layout.sidebar_hidden = !self.layout.sidebar_hidden,
            "fini.view.shortcut_bar" => {
                self.follow_shortcut_bar();
                self.layout.footer_visible = !self.layout.footer_visible;
            }
            "fini.view.reader_position" => {
                self.layout.reader = match arg {
                    Some("Below") => ReaderPosition::Below,
                    Some("Off") => ReaderPosition::Off,
                    Some(_) => ReaderPosition::Right,
                    // The palette gives no choice: the next one.
                    None => match self.layout.reader {
                        ReaderPosition::Right => ReaderPosition::Below,
                        ReaderPosition::Below => ReaderPosition::Off,
                        ReaderPosition::Off => ReaderPosition::Right,
                    },
                };
                if arg.is_none() {
                    self.toast = Some(format!("Reader: {}", self.layout.reader.title()).into());
                }
            }
            "fini.view.density" => {
                let now = self.shared.borrow().settings.density;
                let i = Density::ALL.iter().position(|d| *d == now).unwrap_or(0);
                let next = Density::ALL[(i + 1) % Density::ALL.len()];
                let d = Density::ALL.into_iter().find(|d| Some(d.title()) == arg).unwrap_or(next);
                self.shared.borrow_mut().settings.density = d;
                if arg.is_none() {
                    self.toast = Some(format!("Density: {}", d.title()).into());
                }
            }
            "fini.view.theme" => {
                let now = self.shared.borrow().settings.theme;
                let (theme, name) = match (arg, now) {
                    (Some("Light"), _) | (None, ThemeMode::System) => (ThemeMode::Light, "Light"),
                    (Some("Dark"), _) | (None, ThemeMode::Light) => (ThemeMode::Dark, "Dark"),
                    _ => (ThemeMode::System, "System"),
                };
                self.shared.borrow_mut().settings.theme = theme;
                if arg.is_none() {
                    self.toast = Some(format!("Appearance: {name}").into());
                }
            }
            "fini.view.zoom_in" => self.zoom = self.zoom.bigger(),
            "fini.view.zoom_out" => self.zoom = self.zoom.smaller(),
            "fini.view.zoom_reset" => self.zoom = self.zoom.reset(),
            "fini.view.original_colours" => {
                if let Some(m) = self.focused_message() {
                    self.original.toggle(&m.to_string());
                }
            }
            "fini.compose" => {
                let account = self.compose_account();
                if let Some(a) = account {
                    let d = Draft::new(a, None);
                    if self.full_screen {
                        self.compose = Some(ComposeHost { draft: d, placement: Placement::Card });
                        self.focus = Pane::Compose;
                    } else {
                        self.requests.push(Request::OpenCompose(Box::new(d)));
                    }
                }
            }
            "fini.reply" | "fini.reply_all" | "fini.forward" => {
                if let Some(t) = self.focused_thread() {
                    let account = self.shared.borrow().mailbox.thread(&t).map(|t| t.account_id.clone());
                    if let Some(a) = account {
                        let mut d = Draft::new(a, Some(t));
                        d.focus = if cmd == "fini.forward" { ComposeFocus::Recipients } else { ComposeFocus::Body };
                        self.compose = Some(ComposeHost { draft: d, placement: Placement::Inline });
                        self.focus = Pane::Compose;
                    }
                }
            }
            "fini.compose.pop_out" => {
                if let Some(c) = self.compose.take_if(|c| c.placement != Placement::Window) {
                    self.requests.push(Request::OpenCompose(Box::new(c.draft)));
                    self.focus = Pane::Reader;
                }
            }
            "fini.compose.close" => {
                if let Some(c) = &mut self.compose {
                    if c.draft.autocomplete_open {
                        c.draft.autocomplete_open = false;
                    } else if c.placement != Placement::Window {
                        self.close_compose();
                    }
                }
            }
            "autocomplete.dismiss" => {
                if let Some(c) = &mut self.compose {
                    c.draft.autocomplete_open = false;
                }
            }
            "fini.compose.save" => {
                if let Some(c) = &self.compose {
                    let d = c.draft.clone();
                    self.save_draft(&d);
                }
            }
            "fini.compose.discard" => {
                self.compose = None;
                self.focus = if self.kind == WindowKind::Compose { Pane::Compose } else { Pane::List };
                if self.kind == WindowKind::Compose {
                    self.requests.push(Request::Close);
                }
            }
            "fini.quote.toggle" => {
                if let Some(q) = self.compose.as_mut().and_then(|c| c.draft.quote.as_mut()) {
                    q.expanded = !q.expanded;
                }
            }
            "fini.quote.remove" => {
                if let Some(c) = &mut self.compose {
                    c.draft.remove_quote();
                }
            }
            "fini.quote.leave" => {
                if let Some(c) = &mut self.compose {
                    c.draft.focus = ComposeFocus::Body;
                }
            }
            "fini.send" | "fini.send_and_done" => {
                // Sending belongs to the compose worker (fini-send); the shell
                // only closes the host once the send is handed over.
                if self.compose.is_some() && self.focus == Pane::Compose {
                    self.compose = None;
                    self.focus = Pane::List;
                    if self.kind == WindowKind::Compose {
                        self.requests.push(Request::Close);
                    }
                }
            }
            "fini.reauth_account" => {
                match self.reauth_target(arg) {
                    Some(a) => {
                        self.shared.borrow_mut().mailbox.provider.reauthenticate(&a);
                        self.requests.push(Request::OAuth(a));
                    }
                    None => self.requests.push(Request::Accounts),
                }
            }
            "agents.toggle_pause" => toggle_agents(&self.shared),
            "fini.settings.accounts" => self.requests.push(Request::Accounts),
            "fini.account.add" => self.requests.push(Request::AddAccount),
            "fini.sync_status" => self.requests.push(Request::SyncActivity),
            // The account the menu names, else the one this window shows.
            "fini.sync_account" => {
                let named = arg.and_then(|a| self.shared.borrow().mailbox.account(&AccountId::new(a)).map(|a| a.id().clone()));
                match named.or_else(|| self.shown_account().filter(|_| arg.is_none())) {
                    Some(a) => {
                        if let Some(h) = crate::integration::runtime::hub() {
                            h.request(crate::integration::engine::Cmd::PollAccount(a));
                        }
                    }
                    None => self.toast = Some("Show one account first, then sync it".into()),
                }
            }
            "fini.copy_gmail_link" | "fini.open_in_gmail" => {
                let open = cmd == "fini.open_in_gmail";
                let links = super::copy::gmail_links(self, &targets);
                match links.as_slice() {
                    [] if targets.is_empty() => {}
                    [] => self.toast = Some("Only conversations in a Gmail account have a link".into()),
                    [one] if open => self.requests.push(Request::OpenUrl(one.clone())),
                    _ if open => self.toast = Some("Select one conversation to open it in Gmail".into()),
                    _ => self.requests.push(Request::Copy(links.join("\n"))),
                }
            }
            "fini.copy_sender" => {
                let senders = super::copy::senders(self, &targets);
                if !senders.is_empty() {
                    self.requests.push(Request::Copy(senders.join("\n")));
                }
            }
            "fini.copy_message_id" => match targets.as_slice() {
                [] => {}
                [t] => match super::copy::message_id(self, t) {
                    Some(id) => self.requests.push(Request::Copy(id)),
                    None => self.toast = Some("This message has no Message-ID".into()),
                },
                _ => self.toast = Some("Select one conversation to copy its Message-ID".into()),
            },
            "text.paste_plain" => {
                if self.focus == Pane::Compose && self.compose.is_some() {
                    self.requests.push(Request::PastePlain);
                }
            }
            // Sync all accounts now (Retry on the offline card, D149).
            "fini.sync_now" => sync_now(),
            "fini.toggle_offline" => flip_online(&self.shared),
            "fini.done_all_in_view" => {
                let rows = self.rows();
                let (critical, others): (Vec<Row>, Vec<Row>) = rows.into_iter().partition(|r| r.critical_band);
                self.dialog = Some(Dialog::MarkAllDone {
                    critical: critical.into_iter().map(|r| r.thread).collect(),
                    others: others.into_iter().map(|r| r.thread).collect(),
                    include_critical: false,
                });
            }
            "fini.empty_trash" | "fini.empty_spam" => {
                let s = self.shared.borrow();
                let a = arg.and_then(|a| s.mailbox.account(&AccountId::new(a))).or_else(|| s.mailbox.accounts.first());
                if let Some(a) = a {
                    let (account, label) = (a.id().clone(), a.brief());
                    let d = if cmd == "fini.empty_trash" {
                        Dialog::EmptyTrash { account, label, count: a.trash }
                    } else {
                        Dialog::EmptySpam { account, label, count: a.spam }
                    };
                    drop(s);
                    self.dialog = Some(d);
                }
            }
            "fini.account.remove" => {
                let account = match arg {
                    Some(a) => Some(AccountId::new(a)),
                    None => self.shown_account(),
                };
                let address = account.as_ref().and_then(|a| self.shared.borrow().mailbox.account(a).map(|e| e.account.email.clone()));
                match (account, address) {
                    (Some(account), Some(address)) => {
                        crate::compose::copies::look(&self.shared, account.as_str());
                        self.dialog = Some(Dialog::Revoke { account, address, typed: String::new() });
                    }
                    _ => self.requests.push(Request::Accounts),
                }
            }
            "fini.window.new_viewer" => self.requests.push(Request::OpenViewer),
            "fini.window.agent_activity" => self.requests.push(Request::AgentActivity),
            "fini.window.sync_activity" => self.requests.push(Request::SyncActivity),
            "fini.copy_thread" => {
                if let Some(text) = super::copy::conversations(self, &targets) {
                    self.requests.push(Request::Copy(text));
                }
            }
            "fini.settings" => self.requests.push(Request::Settings),
            "fini.check_updates" => self.requests.push(Request::CheckForUpdates),
            "fini.make_default_mail_app" => self.requests.push(Request::MakeDefaultMail),
            "fini.about" => self.requests.push(Request::About),
            "window.full_screen" => {
                self.full_screen = !self.full_screen;
                self.requests.push(Request::ToggleFullScreen);
            }
            "window.minimize" => self.requests.push(Request::Minimize),
            "window.minimize_all" => self.requests.push(Request::MinimizeAll),
            "window.close_all" => self.requests.push(Request::CloseAll),
            "app.hide" => self.requests.push(Request::Hide),
            "app.hide_others" => self.requests.push(Request::HideOthers),
            "app.quit" => self.requests.push(Request::Quit),
            "window.close" => self.close_window(),
            "fini.compose.spellcheck_toggle" => self.spellcheck = !self.spellcheck,
            c if c.starts_with("fini.go_to.") => {
                if let Some(v) = View::from_go_to(c) {
                    self.go(v);
                }
            }
            _ => {}
        }
        true
    }

    fn compose_account(&self) -> Option<AccountId> {
        let s = self.shared.borrow();
        self.filter.first().cloned().or_else(|| s.mailbox.registry.default_compose_account().map(|a| a.id.clone()))
    }

    /// The message the reader has in focus, or the one the thread is shown
    /// from while the reader does not show it.
    fn focused_message(&self) -> Option<MessageId> {
        let t = self.focused_thread()?;
        if let Some(m) = crate::reader::focused_in(self, &t) {
            return Some(m);
        }
        self.shared.borrow().mailbox.shown_mail(&self.view, &t).map(|m| m.id.clone())
    }

    fn text_undo(&mut self, undo: bool) -> bool {
        match &mut self.overlay {
            Some(Overlay::Palette(p)) => {
                let r = if undo { p.query.undo() } else { p.query.redo() };
                self.rerank();
                return r;
            }
            Some(Overlay::Labels(l)) => {
                let r = if undo { l.query.undo() } else { l.query.redo() };
                l.rank();
                return r;
            }
            Some(Overlay::Shortcuts(o)) => return if undo { o.filter.undo() } else { o.filter.redo() },
            None => {}
        }
        match self.focus {
            Pane::Search => {
                if undo {
                    self.search.undo()
                } else {
                    self.search.redo()
                }
            }
            Pane::Find => {
                if undo {
                    self.find.undo()
                } else {
                    self.find.redo()
                }
            }
            Pane::Compose => self.compose.as_mut().is_some_and(|c| if undo { c.draft.text_undo() } else { c.draft.text_redo() }),
            _ => false,
        }
    }

    fn save_draft(&mut self, d: &Draft) {
        let mut s = self.shared.borrow_mut();
        s.mailbox.provider.save_draft(&d.account, &d.body.text);
        if let Some(t) = &d.reply_to {
            let ids: Vec<MessageId> = s.mailbox.thread(t).map(|t| t.messages.clone()).unwrap_or_default();
            if let Some(id) = ids.last() {
                s.mailbox.set_draft_label(id, true);
            }
            s.mailbox.touch();
        }
    }

    /// Close the composer: content is saved as a draft, an empty one discarded (REQ-WIN-09).
    pub(crate) fn close_compose(&mut self) {
        if let Some(c) = self.compose.take() {
            if c.draft.has_content() {
                self.save_draft(&c.draft);
            }
        }
        self.focus = match self.kind {
            WindowKind::Compose => Pane::Compose,
            _ if self.focused_thread().is_some() => Pane::Reader,
            _ => Pane::List,
        };
    }

    fn close_window(&mut self) {
        if self.overlay.is_some() {
            self.overlay = None;
            return;
        }
        if let Some(c) = &self.compose {
            if c.placement != Placement::Inline || self.kind == WindowKind::Compose {
                self.close_compose();
                if self.kind == WindowKind::Compose {
                    self.requests.push(Request::FocusOrigin);
                    self.requests.push(Request::Close);
                }
                return;
            }
        }
        self.requests.push(Request::Close);
    }

    /// Whether the toast's Undo still undoes what the toast names: for a
    /// triage action or a discarded draft, only while it is what `U` undoes.
    pub fn toast_undoable(&self) -> bool {
        match self.toast.as_ref().and_then(|t| t.undoes.as_ref()) {
            Some(Undoes::Entry(id)) => crate::inbox::newest_undo(self) == Some(*id),
            Some(Undoes::Send(key)) => crate::compose::engine(&self.shared).borrow().held_keys().contains(key),
            None => false,
        }
    }

    /// The toast's Undo was clicked. It does what `U` does, and never undoes
    /// anything but what the toast names: a send that newer actions cover is
    /// cancelled by its key.
    pub fn undo_toast(&mut self) -> bool {
        if !self.toast_undoable() {
            return false;
        }
        match self.toast.as_ref().and_then(|t| t.undoes.clone()) {
            Some(Undoes::Send(key)) => self.run_arg("fini.undo_send", Some(&key)),
            _ => self.run("fini.undo"),
        }
    }

    fn triage(&mut self, action: TriageAction, targets: Vec<ThreadId>) {
        if targets.is_empty() {
            return;
        }
        let removes = matches!(action, TriageAction::Done | TriageAction::Mute | TriageAction::ScreenOut | TriageAction::Trash | TriageAction::Spam);
        // Live mail goes through triage, which queues the change for Gmail;
        // the window's mailbox is only a mirror of it.
        let live = crate::inbox::act_live(self, action.clone(), &targets);
        let applied = if let Some(applied) = live {
            applied
        } else {
            let mut s = self.shared.borrow_mut();
            if action == TriageAction::Done {
                // E follows Settings › Inbox › Done action (REQ-SET-09).
                let settings = s.settings.clone();
                s.mailbox.triage_with(action, &targets, move |m| settings.done_plan(m))
            } else {
                s.mailbox.triage(action, &targets)
            }
        };
        if !applied {
            return;
        }
        self.selection.clear();
        if removes && self.thread_taken() {
            return;
        }
        self.clamp_cursor();
        if self.mode() == Mode::Stacked && removes {
            self.stacked_open = false;
            self.focus = Pane::List;
        }
    }

    /// Done, Move to…, Mute, Block, Delete or Spam took the open thread away: a thread
    /// window closes, and the window it came from has the focus again
    /// (REQ-WIN-10). Every path that runs one of these comes here. Returns
    /// whether the window closes.
    pub fn thread_taken(&mut self) -> bool {
        if self.kind != WindowKind::Thread {
            return false;
        }
        self.requests.push(Request::Close);
        self.requests.push(Request::FocusOrigin);
        true
    }

    fn clamp_cursor(&mut self) {
        let n = self.list().len();
        if self.cursor >= n {
            self.cursor = n.saturating_sub(1);
        }
    }

    fn set_cursor(&mut self, i: usize) {
        self.nothing_open = false;
        self.cursor = i;
        self.clamp_cursor();
        self.anchor = self.list().get(self.cursor).map(|r| (self.cursor, r.thread.clone()));
        if self.cursor < self.scroll_top {
            self.scroll_top = self.cursor;
        } else if self.cursor >= self.scroll_top + LIST_PAGE {
            self.scroll_top = self.cursor + 1 - LIST_PAGE;
        }
    }

    fn move_cursor(&mut self, d: isize) {
        if self.focus == Pane::Sidebar {
            return;
        }
        let n = self.list().len() as isize;
        if n == 0 {
            return;
        }
        self.settle_cursor();
        let c = (self.cursor as isize + d).clamp(0, n - 1);
        self.set_cursor(c as usize);
    }

    /// Show a view (history kept for ⌘[ and ⌘]).
    /// Show thread `id` in the reader (a notification click, REQ-TRI-42): in
    /// the current list if it is there, else in Inbox, else in All Mail.
    pub fn open_thread(&mut self, id: &ThreadId) -> bool {
        let find = |m: &Self| m.list().iter().position(|r| &r.thread == id);
        self.thread = None;
        let mut at = find(self);
        for v in [View::Inbox, View::AllMail] {
            if at.is_none() {
                self.filter.clear();
                self.go(v);
                at = find(self);
            }
        }
        let Some(i) = at else { return false };
        self.set_cursor(i);
        self.selection.clear();
        self.focus = Pane::Reader;
        if self.mode() == Mode::Stacked {
            self.stacked_open = true;
        }
        true
    }

    pub fn go(&mut self, v: View) {
        self.nothing_open = false;
        if v == View::Calendar {
            // What is on screen is at most a minute old.
            crate::calendar::live::read_again(60_000);
        }
        if v != self.view {
            // Each list opens on All (D169).
            self.unread_only = false;
            self.back.push(std::mem::replace(&mut self.view, v));
            self.forward.clear();
        }
        self.cursor = 0;
        self.anchor = None;
        self.scroll_top = 0;
        self.selection.clear();
        self.stacked_open = false;
        if !matches!(self.focus, Pane::Compose) {
            self.focus = Pane::List;
        }
    }

    /// The top bar's All / Unread (D169): filter the list shown, staying in
    /// the view. The cursor goes back to the top, as on a view change.
    pub fn set_unread_only(&mut self, unread: bool) {
        if self.unread_only == unread {
            return;
        }
        self.unread_only = unread;
        self.cursor = 0;
        self.anchor = None;
        self.scroll_top = 0;
        self.selection.clear();
    }

    fn visible_panes(&self) -> Vec<Pane> {
        let mut p = Vec::new();
        if self.layout.sidebar_drawn(self.width) > 0.0 {
            p.push(Pane::Sidebar);
        }
        p.push(Pane::List);
        if self.layout.reader != ReaderPosition::Off && self.mode() != Mode::Stacked && self.view != View::Calendar {
            p.push(Pane::Reader);
        }
        // 10 "Focus": sidebar → list → reader → account banner when one shows.
        if self.banners().iter().any(|b| b.account.is_some()) {
            p.push(Pane::Banner);
        }
        p
    }

    fn cycle_pane(&mut self, d: isize) {
        let p = self.visible_panes();
        // The Find bar is in the reader.
        let at = if self.focus == Pane::Find { Pane::Reader } else { self.focus };
        let i = p.iter().position(|x| *x == at).unwrap_or(0) as isize;
        let n = p.len() as isize;
        self.focus = p[((i + d).rem_euclid(n)) as usize];
    }

    /// The Critical chip (REQ-WIN-03).
    pub fn critical_count(&self) -> usize {
        self.shared.borrow().mailbox.critical_count()
    }

    pub fn click_critical_chip(&mut self) {
        if !self.view.is_inbox_view() {
            self.go(View::Inbox);
        }
        self.scroll_top = 0;
        self.put_cursor(0);
        self.focus = Pane::List;
    }

    /// Clicking a row selects only it (unless ⌘-clicking) and focuses it.
    pub fn click_row(&mut self, i: usize, toggle: bool) {
        if toggle {
            if let Some(r) = self.list().get(i) {
                if !self.selection.remove(&r.thread) {
                    self.selection.insert(r.thread.clone());
                }
            }
        } else {
            self.selection.clear();
        }
        self.search_preview = false;
        self.set_cursor(i);
        self.focus = Pane::List;
        self.settle_reply();
    }

    /// Right-click at `at` (window points): select the row, then open its
    /// context menu there (REQ-MNU-10, D150).
    pub fn open_row_menu(&mut self, i: usize, at: (f32, f32)) {
        let mut items: Vec<_> = self.context_click_row(i);
        // Star/Unstar, Mark as Read/Unread, Mute/Unmute: the one that applies
        // to the selection, as the Message menu titles it (11 "Dynamic menu state").
        let d = self.dynamic();
        for it in items.iter_mut().flatten() {
            it.title = match it.title.as_str() {
                "Star / Unstar" => if d.starred { "Unstar" } else { "Star" }.into(),
                "Mark as Read / Unread" => if d.unread { "Mark as Read" } else { "Mark as Unread" }.into(),
                "Mute" if d.muted => "Unmute".into(),
                _ => std::mem::take(&mut it.title),
            };
        }
        self.row_menu = (!items.is_empty()).then(|| RowMenu { items, at, highlight: None, submenu: None });
    }

    /// Run a context-menu item (or a submenu item) and close the menu.
    /// Items that open a submenu keep the menu open with it showing.
    pub fn choose_row_menu(&mut self, i: usize, sub: Option<usize>) -> bool {
        let Some(menu) = self.row_menu.as_mut() else { return false };
        let Some(Some(item)) = menu.items.get(i).cloned() else { return false };
        let item = match sub {
            Some(k) => match item.submenu.get(k) {
                Some(s) => s.clone(),
                None => return false,
            },
            None if !item.submenu.is_empty() => {
                menu.submenu = Some(i);
                menu.highlight = Some(i);
                return true;
            }
            None => item,
        };
        self.row_menu = None;
        match item.command {
            Some(c) => {
                self.run_arg(&c, item.arg.as_deref());
                true
            }
            None => false,
        }
    }

    /// Up/Down/Right/Left/Return/Escape while the menu is open.
    pub fn row_menu_key(&mut self, key: &str) -> bool {
        let Some(menu) = self.row_menu.as_mut() else { return false };
        let selectable: Vec<usize> = menu.items.iter().enumerate().filter(|(_, x)| x.as_ref().is_some_and(|x| x.command.is_some() || !x.submenu.is_empty())).map(|(i, _)| i).collect();
        let step = |cur: Option<usize>, fwd: bool| -> Option<usize> {
            let pos = cur.and_then(|c| selectable.iter().position(|&s| s == c));
            match (pos, fwd) {
                (None, true) => selectable.first().copied(),
                (None, false) => selectable.last().copied(),
                (Some(p), true) => selectable.get((p + 1) % selectable.len()).copied(),
                (Some(p), false) => selectable.get((p + selectable.len() - 1) % selectable.len()).copied(),
            }
        };
        match key {
            "escape" => {
                if menu.submenu.take().is_none() {
                    self.row_menu = None;
                }
                true
            }
            "down" | "up" => {
                menu.submenu = None;
                menu.highlight = step(menu.highlight, key == "down");
                true
            }
            "right" => {
                if let Some(h) = menu.highlight.filter(|&h| menu.items.get(h).and_then(|x| x.as_ref()).is_some_and(|x| !x.submenu.is_empty())) {
                    menu.submenu = Some(h);
                }
                true
            }
            "left" => {
                menu.submenu = None;
                true
            }
            "enter" => match menu.highlight {
                Some(h) => self.choose_row_menu(h, None),
                None => true,
            },
            _ => true,
        }
    }

    /// Right-click: select the clicked row first if it was not selected (REQ-MNU-10).
    pub fn context_click_row(&mut self, i: usize) -> Vec<Option<crate::menus::ContextItem>> {
        let Some(r) = self.list().get(i).cloned() else { return vec![] };
        if !self.selection.contains(&r.thread) {
            self.selection.clear();
        }
        self.put_cursor(i);
        let count = self.selection.len().max(1);
        let screener = self.menu_state().screener_sender;
        let blocked = {
            let s = self.shared.borrow();
            self.targets().iter().any(|t| s.mailbox.belongs(&View::ScreenedOut, t))
        };
        crate::menus::message_row_menu(&self.shared.borrow().keymap, count, screener, blocked)
    }

    pub fn click_filter_clear(&mut self) {
        self.filter.clear();
    }

    /// A click on the banner that says `text`. One that is there to be read
    /// goes, and no other: the one before it is shown next (D268).
    pub fn click_banner(&mut self, text: &str) {
        self.focus = Pane::Banner;
        {
            let eng = crate::compose::engine(&self.shared);
            let mut e = eng.borrow_mut();
            e.signature_failures.retain(|_, line| line != text);
            if e.save_notice().is_some_and(|l| l == text) {
                e.save_failure_read = true;
            }
        }
        self.shared.borrow_mut().unread_settings.read(text);
        if self.shared.borrow().mailbox.notices.iter().any(|l| l == text) {
            // With or without an account left: a removal is said here too.
            // The same words twice are one message.
            if let Some(hub) = crate::integration::hub() {
                hub.triage.lock().unwrap().banners.retain(|l| l != text);
            }
            let mut s = self.shared.borrow_mut();
            crate::accounts::leaving::read(&mut s.settings, text);
            s.mailbox.notices.retain(|l| l != text);
        }
    }

    /// Is the sidebar row for `view` the lit one? The sidebar is the only
    /// navigation: its lit row names the list shown (D169). The Critical
    /// lane has no row of its own; it is the Inbox's band opened out, reached
    /// from the Inbox row's chip, so the Inbox row stays lit there (D139).
    pub fn sidebar_lit(&self, view: Option<&View>) -> bool {
        match view {
            Some(v) if self.view == View::Critical => *v == View::Inbox,
            // New senders, Allowed and Blocked are the Screener's tabs (D171).
            Some(v) if self.view.is_screener_tab() => *v == View::Screener,
            Some(v) => *v == self.view,
            None => false,
        }
    }

    /// The account a sidebar heading row names, if it is an account row.
    pub fn sidebar_account(&self, i: usize) -> Option<AccountId> {
        self.sidebar_rows().into_iter().nth(i)?.2
    }

    /// Clicking a view row opens it; clicking an account row's name applies
    /// the account filter (10 "Sidebar", REQ-TRI-03).
    pub fn click_sidebar(&mut self, i: usize) {
        let Some((_, view)) = self.sidebar().get(i).cloned() else { return };
        match view {
            Some(v) => self.go(v),
            None => {
                if let Some(id) = self.sidebar_account(i) {
                    self.filter = vec![id];
                    self.put_cursor(0);
                    self.scroll_top = 0;
                    self.selection.clear();
                }
            }
        }
    }

    /// The disclosure triangle on an account row: show or hide its folders.
    pub fn click_disclosure(&mut self, i: usize) {
        if let Some(id) = self.sidebar_account(i) {
            if !self.expanded_accounts.remove(&id) {
                self.expanded_accounts.insert(id);
            }
        }
    }

    /// Mail not yet sent: every send compose holds (D168).
    pub fn outbox_len(&self) -> usize {
        crate::compose::engine(&self.shared).borrow().sends.len()
    }

    /// The unread-thread count shown against each [`Self::sidebar`] row
    /// (REQ-TRI-28), aligned with it; `None` where no count is drawn. The
    /// counts come from `Triage::inbox.sidebar_counts`.
    pub fn sidebar_counts(&self) -> Vec<Option<usize>> {
        self.counts_by_row(self.live_counts().as_ref())
    }

    /// The live hub's counts for this window's account filter.
    fn live_counts(&self) -> Option<fini_triage::SidebarCounts> {
        use fini_triage::AccountFilter;
        let hub = crate::inbox::live_hub()?;
        let filter = if self.filter.is_empty() { AccountFilter::All } else { AccountFilter::Only(self.filter.iter().cloned().collect()) };
        let c = hub.triage.lock().unwrap().inbox.sidebar_counts(&filter);
        Some(c)
    }

    fn counts_by_row(&self, live: Option<&fini_triage::SidebarCounts>) -> Vec<Option<usize>> {
        let rows = self.sidebar();
        if let Some(c) = live {
            use fini_triage::View as TView;
            return rows
                .iter()
                .enumerate()
                .map(|(i, (_, v))| match v {
                    Some(View::Inbox) => Some(c.critical + c.view(&TView::Important)),
                    Some(View::Important) => Some(c.view(&TView::Important)),
                    Some(View::Other) => Some(c.view(&TView::Other)),
                    Some(View::Notifications) => Some(c.view(&TView::OtherNotifications)),
                    Some(View::Marketing) => Some(c.view(&TView::OtherMarketing)),
                    // Senders waiting for a decision, read or unread (D171).
                    Some(View::Screener) => Some(c.screener_senders),
                    Some(View::Starred) => Some(c.view(&TView::Starred)),
                    Some(View::Snoozed) => Some(c.view(&TView::Snoozed)),
                    Some(View::Muted) => Some(c.view(&TView::Muted)),
                    Some(View::Outbox) => Some(self.outbox_len()),
                    Some(View::Calendar) => Some(self.invites_to_answer()),
                    Some(_) => None,
                    None => self.sidebar_account(i).map(|a| c.accounts.get(&a).copied().unwrap_or(0)),
                })
                .collect();
        }
        // No hub, no counts: the shell's mailbox is a mirror of the hub and
        // never a second source (docs/design/PARITY.md: one data path).
        // The Outbox counts compose's sends, which the hub does not hold.
        let own = |v: &Option<View>| match v {
            Some(View::Outbox) => Some(self.outbox_len()),
            Some(View::Calendar) => Some(self.invites_to_answer()),
            _ => None,
        };
        rows.iter().map(|(_, v)| own(v)).collect()
    }

    /// The Calendar row's count (REQ-WIN-27).
    fn invites_to_answer(&self) -> usize {
        crate::calendar::live::summary(self.shared.borrow().clock_ms()).asks
    }

    /// The Critical row of the sidebar: unread critical threads in the filter,
    /// drawn in `critical.text` when greater than zero (REQ-TRI-28).
    pub fn sidebar_critical(&self) -> usize {
        self.live_counts().map_or(0, |c| c.critical)
    }

    // ---- dialogs -------------------------------------------------------

    pub fn dialog_toggle_checkbox(&mut self) {
        if let Some(Dialog::MarkAllDone { include_critical, .. }) = &mut self.dialog {
            *include_critical = !*include_critical;
        }
    }

    pub fn dialog_cancel(&mut self) {
        self.dialog = None;
    }

    pub fn dialog_confirm(&mut self) -> bool {
        let Some(d) = self.dialog.clone() else { return false };
        if !d.confirm_enabled() {
            return false;
        }
        self.dialog = None;
        match d {
            Dialog::MarkAllDone { critical, others, include_critical } => {
                let mut t = others;
                if include_critical {
                    t.extend(critical);
                }
                let reply = self.inline_reply().filter(|r| t.contains(r)).cloned();
                if reply.is_some() && crate::compose::asks(self) {
                    self.back_to_reply();
                    return true;
                }
                self.taking(reply, |w| {
                    w.triage(TriageAction::Done, t);
                    true
                });
            }
            Dialog::EmptyTrash { account, .. } => {
                if let Some(a) = self.shared.borrow_mut().mailbox.account_mut(&account) {
                    a.trash = 0;
                }
            }
            Dialog::EmptySpam { account, .. } => {
                if let Some(a) = self.shared.borrow_mut().mailbox.account_mut(&account) {
                    a.spam = 0;
                }
            }
            Dialog::DeleteFile { file, line } => {
                if crate::compose::copies::delete(&self.shared, &file) {
                    // Its line may be about another file too.
                    if crate::compose::copies::of_line(&self.shared.borrow(), &line).is_none() {
                        self.click_banner(&line);
                    }
                } else {
                    notice(&self.shared, crate::compose::copies::NOT_DELETED.into());
                }
            }
            Dialog::Revoke { account, address, .. } => self.requests.push(Request::RemoveAccount { account, address }),
            Dialog::ReplyAnyway { message, all, arg, .. } => {
                self.reply_anyway = Some(message);
                self.run_arg(if all { "fini.reply_all" } else { "fini.reply" }, arg.as_deref());
                self.reply_anyway = None;
            }
            Dialog::SendAnyway { composer, done, .. } => {
                self.send_anyway = Some(composer);
                self.run_arg(if done { "fini.send_and_done" } else { "fini.send" }, None);
                self.send_anyway = None;
            }
        }
        true
    }

    // ---- palette -------------------------------------------------------

    /// Every palette entry: commands, labels, accounts and saved searches.
    pub fn palette_entries(&self) -> Vec<Entry> {
        let s = self.shared.borrow();
        let state = self.menu_state();
        let mut out = Vec::new();
        for info in commands::registry().values() {
            if !info.in_palette() || UNSHIPPED.contains(&info.id.as_str()) {
                continue;
            }
            // They act on the Calendar view only.
            if info.id.starts_with("fini.calendar.") && self.view != View::Calendar {
                continue;
            }
            let aliases: Vec<&str> = info.aliases.to_vec();
            let mut e = Entry::command(&info.id, &info.title, &aliases);
            e.shortcut = s.keymap.shortcut_label(&info.id);
            e.unavailable = unavailable_reason(&info.id, &state);
            e.applies_to_selection = Category::of(&info.id) == Category::Triage && state.selection > 0;
            out.push(e);
        }
        for a in &s.mailbox.accounts {
            for l in &a.labels {
                out.push(Entry {
                    kind: EntryKind::Label { account: a.id().to_string(), name: l.clone() },
                    title: format!("{} › {l}", a.brief()),
                    aliases: vec![],
                    shortcut: None,
                    unavailable: None,
                    applies_to_selection: false,
                    prep: Default::default(),
                });
            }
            out.push(Entry {
                kind: EntryKind::Account(a.id().to_string()),
                title: account_and_address(&a.brief(), &a.account.email),
                aliases: vec![],
                shortcut: None,
                unavailable: None,
                applies_to_selection: false,
                prep: Default::default(),
            });
        }
        for q in &s.mailbox.saved_searches {
            out.push(Entry {
                kind: EntryKind::SavedSearch(q.clone()),
                title: q.clone(),
                aliases: vec![],
                shortcut: None,
                unavailable: None,
                applies_to_selection: false,
                prep: Default::default(),
            });
        }
        out
    }

    fn open_palette(&mut self) {
        let captured = if self.focus == Pane::Compose { vec![] } else { self.targets() };
        let entries = self.palette_entries();
        let mut p = PaletteState { query: TextBuffer::default(), entries, results: vec![], cursor: 0, captured };
        let s = self.shared.borrow();
        p.results = palette::rank(&p.entries, "", &s.usage, s.now_ms);
        drop(s);
        self.overlay = Some(Overlay::Palette(Box::new(p)));
    }

    fn rerank(&mut self) {
        let s = self.shared.borrow();
        if let Some(Overlay::Palette(p)) = &mut self.overlay {
            p.results = palette::rank(&p.entries, &p.query.text, &s.usage, s.now_ms);
            p.cursor = 0;
        }
    }

    fn palette_move(&mut self, d: isize) {
        if let Some(Overlay::Labels(l)) = &mut self.overlay {
            l.go(d);
        }
        if let Some(Overlay::Palette(p)) = &mut self.overlay {
            let n = p.results.len() as isize;
            if n > 0 {
                p.cursor = (p.cursor as isize + d).clamp(0, n - 1) as usize;
            }
        }
    }

    /// Type a query into the open palette (tests and the GPUI input path).
    pub fn palette_type(&mut self, q: &str) {
        for ch in q.chars() {
            self.edit(Some(&ch.to_string()));
        }
    }

    fn palette_run(&mut self) {
        let Some(Overlay::Palette(p)) = self.overlay.take() else { return };
        let Some(r) = p.results.get(p.cursor) else { return };
        if r.dimmed.is_some() {
            self.overlay = Some(Overlay::Palette(p));
            return;
        }
        let e = p.entries[r.index].clone();
        {
            let mut s = self.shared.borrow_mut();
            let now = s.now_ms;
            s.usage.record(&e.key(), now);
        }
        match e.kind {
            EntryKind::Command(id) => {
                let saved = std::mem::take(&mut self.selection);
                self.selection = p.captured.into_iter().collect();
                self.run(&id);
                if !self.selection.is_empty() {
                    self.selection = saved;
                }
            }
            EntryKind::Label { account, name } => self.go(View::Folder { account: AccountId::new(account), folder: name }),
            EntryKind::Account(a) => self.filter = vec![AccountId::new(a)],
            EntryKind::SavedSearch(q) => self.go(View::Search(q)),
        }
    }

    // ---- shortcut overlay ---------------------------------------------

    /// The overlay's sections (REQ-KEY-14): categories, with the category the
    /// focused context binds most placed first; typing filters.
    pub fn overlay_sections(&self) -> Vec<OverlaySection> {
        let Some(Overlay::Shortcuts(o)) = &self.overlay else { return vec![] };
        let s = self.shared.borrow();
        let q = o.filter.text.trim().to_lowercase();
        let mut sections: Vec<OverlaySection> = Category::ALL.iter().map(|c| OverlaySection { title: c.title().into(), rows: vec![] }).collect();
        let mut own = vec![0usize; Category::ALL.len()];
        for b in s.keymap.bindings() {
            if UNSHIPPED.contains(&b.command.as_str()) {
                continue;
            }
            let cat = Category::of(&b.command);
            let i = Category::ALL.iter().position(|c| *c == cat).unwrap_or(0);
            if b.context == o.context {
                own[i] += 1;
            }
            let keys = if b.keys.is_chord() {
                b.keys.0.iter().map(|k| k.display(s.keymap.platform)).collect::<Vec<_>>().join(" then ")
            } else {
                b.keys.display(s.keymap.platform)
            };
            sections[i].rows.push(OverlayRow { command: b.command.clone(), title: commands::title(&b.command), keys });
        }
        if !q.is_empty() {
            let word = |r: &OverlayRow| {
                r.title.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| w == q) || r.keys.to_lowercase() == q
            };
            let any_word = sections.iter().any(|s| s.rows.iter().any(word));
            for sec in &mut sections {
                if any_word {
                    sec.rows.retain(word);
                } else {
                    sec.rows.retain(|r| r.title.to_lowercase().contains(&q) || r.keys.to_lowercase().contains(&q));
                }
            }
        }
        let mut order: Vec<usize> = (0..sections.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(own[i]));
        let first = order[0];
        let mut out = vec![sections[first].clone()];
        for (i, sec) in sections.into_iter().enumerate() {
            if i != first {
                out.push(sec);
            }
        }
        out.retain(|s| !s.rows.is_empty());
        out
    }
}

/// The shortcut overlay's sections flowed into `n` columns, in order, each
/// column filled to about an even share of the rows (the design frame's
/// four-column sheet, D143). A heading counts as one row.
pub fn overlay_columns(sections: Vec<OverlaySection>, n: usize) -> Vec<Vec<OverlaySection>> {
    let n = n.max(1);
    let weight = |s: &OverlaySection| s.rows.len() + 1;
    let total: usize = sections.iter().map(weight).sum();
    let target = total.div_ceil(n);
    let mut cols: Vec<Vec<OverlaySection>> = vec![vec![]];
    let mut used = 0;
    let mut left = sections.len();
    for sec in sections {
        let w = weight(&sec);
        let cols_left = n - cols.len();
        // Start a new column once this one is full, keeping enough
        // sections for the columns still to come.
        if used > 0 && used + w / 2 > target && cols_left > 0 && left > 0 {
            cols.push(vec![]);
            used = 0;
        }
        used += w;
        left -= 1;
        cols.last_mut().unwrap().push(sec);
    }
    cols
}

/// A command's distinct bindings as one keycap label: "J / ↓", and a run of
/// one modifier over 1 to 9 as "⌘1–9" (the frame's "1-9", D143).
pub fn join_keys(keys: &[String]) -> String {
    if keys.len() == 9 && keys[0].ends_with(|c: char| c.is_ascii_digit()) {
        let prefix = &keys[0][..keys[0].len() - 1];
        let run = keys.iter().enumerate().all(|(i, k)| k.strip_prefix(prefix) == Some(&(i + 1).to_string()));
        if run {
            return format!("{prefix}1–9");
        }
    }
    keys.join(" / ")
}

/// The palette row's group label and icon (the design frame's right-hand
/// "Message" / "Go" / "Settings" column, D143).
pub fn palette_group(kind: &EntryKind) -> (&'static str, &'static str) {
    match kind {
        EntryKind::Command(id) => {
            if id.contains("snooze") && !id.starts_with("fini.go_to.") {
                return ("Triage", "alarm-clock");
            }
            if id.starts_with("fini.settings") || id.starts_with("fini.preferences") {
                return ("Settings", "settings");
            }
            let c = Category::of(id);
            let icon = match c {
                Category::Navigation => "chevron-right",
                Category::Triage => "check",
                Category::Classify => "zap",
                Category::Compose => "square-pen",
                Category::View => "layers",
                Category::Search => "search",
                Category::GoTo => "list-filter",
                Category::Accounts => "at-sign",
                Category::Attachments => "paperclip",
                Category::Agents => "bot",
            };
            (c.title(), icon)
        }
        EntryKind::Label { .. } => ("Label", "layers-2"),
        EntryKind::Account(_) => ("Account", "at-sign"),
        EntryKind::SavedSearch(_) => ("Saved search", "search"),
    }
}

/// Why a command cannot run now (shown dimmed in the palette).
fn unavailable_reason(id: &str, st: &MenuState) -> Option<String> {
    let needs_sel = Category::of(id) == Category::Triage || Category::of(id) == Category::Classify;
    if needs_sel && st.selection == 0 {
        return Some("Needs a selected thread".into());
    }
    if id == "fini.make_default_mail_app" && st.default_mailto {
        return Some("Fini is the default mail app".into());
    }
    None
}

/// A short title for footer hints ("Done", "Reply").
/// A footer hint's label: the design's word where it differs from the
/// command's title (D135).
pub fn hint_label(cmd: &str) -> String {
    match cmd {
        "fini.view.metadata" => "Headers".into(),
        "fini.palette" => "Commands".into(),
        "fini.reply_all" => "Reply all".into(),
        "fini.compose" => "Compose".into(),
        "fini.search" => "Search".into(),
        "fini.next_message" => "Next message".into(),
        // The Screener's decisions, as its row chips name them (D138).
        "fini.screener.allow" => "Allow".into(),
        "fini.screener.allow_notifications" => "To Notifications".into(),
        "fini.screener.allow_marketing" => "To Marketing".into(),
        "fini.screener.block" => "Block".into(),
        _ => short_title(cmd),
    }
}

pub fn short_title(cmd: &str) -> String {
    let t = commands::title(cmd);
    t.split(" / ").next().unwrap_or(&t).trim_end_matches('…').to_string()
}
/// What the empty list says, as the frame window-empty-loading-offline-states
/// draws it (D149): a small capitalised eyebrow, an icon, a title, one
/// sentence and up to two buttons. 03's lines (REQ-WIN-19) sit under it.
#[derive(Clone, Debug, PartialEq)]
pub struct EmptyCard {
    pub kind: EmptyKind,
    pub eyebrow: String,
    pub title: String,
    pub body: String,
    /// (label, key from the live keymap, command, argument); the first is
    /// the primary action.
    pub actions: Vec<(String, String, String, Option<String>)>,
    /// 03's per-account sync and health lines.
    pub footer: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyKind {
    Clear,
    Loading,
    Offline,
    AuthExpired,
    /// A search that found nothing (D177).
    NoResults,
}

fn thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn provider_name(p: fini_core::account::ProviderKind) -> &'static str {
    use fini_core::account::ProviderKind::*;
    match p {
        Gmail => "Google",
        Microsoft => "Microsoft",
        Imap | Jmap => "The server",
    }
}

impl WindowModel {
    /// The key the live keymap binds to `cmd`, for a button's hint.
    pub fn key_for(&self, cmd: &str) -> String {
        let s = self.shared.borrow();
        s.keymap
            .bindings_for(cmd)
            .into_iter()
            .find(|b| b.keys.is_chord() || !b.keys.is_modifier_shortcut())
            .or_else(|| s.keymap.bindings_for(cmd).into_iter().next())
            .map(|b| b.keys.display(s.keymap.platform))
            .unwrap_or_default()
    }

    /// The empty list as a card (D149), or none when the view has rows.
    /// An account that needs signing in again comes first, then a first
    /// sync still running, then being offline; otherwise the view is clear.
    pub fn empty_card(&self) -> Option<EmptyCard> {
        let lines = self.empty_state()?;
        // A search answers for itself: never the inbox's card (D177).
        if let Some(card) = crate::areas::area_ref::<crate::search::SearchArea>(self).and_then(|a| a.empty_card(self)) {
            return Some(card);
        }
        let footer: Vec<String> = lines.iter().skip(2).filter(|l| !l.contains(" has ")).cloned().collect();
        let pointer = lines.iter().skip(2).find(|l| l.contains(" has ")).cloned();
        let s = self.shared.borrow();
        let in_view: Vec<_> = s.mailbox.accounts.iter().filter(|a| self.filter.is_empty() || self.filter.contains(a.id())).collect();
        let n = in_view.len();
        if let Some(a) = in_view.iter().find(|a| a.needs_reauth()) {
            let (id, name, email, provider) = (a.id().to_string(), a.brief(), a.account.email.clone(), a.account.provider);
            drop(s);
            return Some(EmptyCard {
                kind: EmptyKind::AuthExpired,
                eyebrow: "AUTH EXPIRED".into(),
                title: format!("{name} account needs you"),
                body: format!("{} needs you to sign in again for {email}. Mail is not syncing.", provider_name(provider)),
                actions: vec![
                    ("Sign in again".into(), "⏎".into(), "fini.reauth_account".into(), None),
                    ("Remove".into(), String::new(), "fini.account.remove".into(), Some(id)),
                ],
                footer,
            });
        }
        if let Some((name, done, total)) = in_view.iter().find_map(|a| match a.health {
            Health::FirstSync { done, total } => Some((a.brief(), done, total)),
            _ => None,
        }) {
            return Some(EmptyCard {
                kind: EmptyKind::Loading,
                eyebrow: "LOADING".into(),
                title: format!("Syncing {name}…"),
                body: format!("Fetching {} of {} messages. You can triage what has already arrived.", thousands(done), thousands(total)),
                actions: vec![],
                footer,
            });
        }
        if s.mailbox.unreachable() {
            let q = s.mailbox.queue.len();
            drop(s);
            let body = match q {
                0 => "Reading and triage keep working. Changes will sync when you reconnect.".to_string(),
                1 => "Reading and triage keep working. 1 change will sync when you reconnect.".to_string(),
                q => format!("Reading and triage keep working. {q} changes will sync when you reconnect."),
            };
            return Some(EmptyCard {
                kind: EmptyKind::Offline,
                eyebrow: "OFFLINE".into(),
                title: "You're offline".into(),
                body,
                actions: vec![("Retry".into(), self.key_for("fini.sync_now"), "fini.sync_now".into(), None)],
                footer,
            });
        }
        drop(s);
        let inbox = self.view.is_inbox_view();
        let across = format!("across {n} account{}", if n == 1 { "" } else { "s" });
        let mut body = if inbox { format!("Nothing {} {across}.", self.view.title().to_lowercase()) } else { format!("Nothing in {} {across}.", self.view.title()) };
        if self.unread_only && self.view.has_read_filter() {
            // Unread emptied the list, not triage: say so (D169).
            body = format!("Nothing unread in {} {across}.", self.view.title());
        }
        let mut actions = vec![];
        if let Some(p) = pointer {
            // "Other has 23 · G O": the next inbox view with mail.
            let (what, key) = p.split_once(" · ").unwrap_or((p.as_str(), ""));
            if let Some((view, count)) = what.split_once(" has ") {
                body.push_str(&format!(" {count} in {view}."));
                let v = [View::Important, View::Other, View::Screener].into_iter().find(|v| v.title() == view);
                if let Some(cmd) = v.and_then(|v| v.go_to_command()) {
                    actions.push((format!("Open {view}"), key.to_string(), cmd.to_string(), None));
                }
            }
        }
        Some(EmptyCard {
            kind: EmptyKind::Clear,
            eyebrow: if inbox { "INBOX ZERO".into() } else { self.view.title().to_uppercase() },
            title: if inbox { "All clear.".into() } else { "Nothing here".into() },
            body,
            actions,
            footer,
        })
    }
}

/// An open message-row context menu.
#[derive(Clone, Debug, PartialEq)]
pub struct RowMenu {
    pub items: Vec<Option<crate::menus::ContextItem>>,
    /// Window point of the right-click.
    pub at: (f32, f32),
    /// The highlighted item (hover or arrow keys).
    pub highlight: Option<usize>,
    /// The item whose submenu is showing.
    pub submenu: Option<usize>,
}
