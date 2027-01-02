//! Reader state, drawing nothing itself: the cards of the open thread, their
//! opened bodies, and the panels (metadata, raw source, link confirmation,
//! "Open in browser" warning). The view in `crate::views::reader` only draws this and
//! turns clicks into calls here.

use super::source::{synthesise, BodySource, MemorySource};
use crate::integration::guard::caught_now;
use crate::views::reader::strips::STRIP_ROWS;
use fini_core::ids::{MessageId, ThreadId};
use fini_mime::metadata::MetadataPanel;
use fini_mime::raw::{RawMode, RawSource};
use fini_mime::trust::ProviderBoundary;
use fini_mime::ParsedMessage;
use fini_provider::model::ProviderKind;
use fini_render::darkmode::DarkToggle;
use fini_render::export::BrowserExport;
use fini_render::fetch::{Answer, Fetcher, HttpFetcher};
use fini_render::links::{classify, LinkAction};
use fini_render::pictures::{Limits, Loader, Pictures};
use fini_render::reader::{Body, OpenedBody, ReaderSettings, Services};
use fini_render::readstate::{MarkRead, ReadTracker};
use fini_render::remote::{RemoteChoice, RemotePolicy, TrackerList};
use fini_render::render::{BlitzEngine, HtmlEngine, RENDER_DEADLINE};
use fini_render::thread::{layout_of, CardState};
use gpui::RenderImage;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Reader collaborators shared by every window of the app.
pub struct ReaderShared {
    pub source: Box<dyn BodySource>,
    pub policy: RemotePolicy,
    pub trackers: TrackerList,
    pub engine: Box<dyn HtmlEngine>,
    pub fetcher: Arc<dyn Fetcher>,
    /// What downloads the remote pictures, and how much per message.
    pub loader: Loader,
    pub limits: Limits,
    /// The pictures of the messages shown last.
    pub recent: super::pictures::Recent,
    /// The REQ-SEC-07 per-session directory "Open in browser" writes to.
    pub export_dir: PathBuf,
    pub export: BrowserExport,
    /// `inbox.mark_read` (REQ-RDR-29).
    pub mark_read: MarkRead,
    /// Default of the Original/Adapted toggle (REQ-RDR-14).
    pub dark_default: DarkToggle,
    /// Settings › Privacy's Remote content exceptions (REQ-SET-22), as the
    /// reader last received them, plus rows its banner added since.
    pub exceptions: Vec<crate::settings::model::RemoteException>,
    /// Rows the banner added that settings has not taken yet.
    pub new_exceptions: Vec<crate::settings::model::RemoteException>,
    /// The theme's text and link colours for the reader stylesheet (REQ-RDR-34).
    pub ink: fini_render::render::ReaderInk,
    /// Bitmap scale (2.0 on Retina).
    pub scale: f32,
    /// Body layout width in logical px.
    pub width: u32,
    pub deadline: Duration,
    pub boundary: ProviderBoundary,
    /// The people the user knows, as last worked out (`reader::sender`).
    pub known: Option<Rc<super::sender::Known>>,
    /// How often the people were worked out, for the tests.
    pub people_worked_out: usize,
    /// The on-quit cleanup has been registered with the app.
    pub quit_hook: bool,
    /// The support directory, while the launch's first conversation is not
    /// drawn yet (`state::session::at_launch`).
    pub opening: Option<PathBuf>,
    /// Each window's reader state (see [`crate::reader::states`]).
    pub windows: Vec<std::rc::Weak<RefCell<ReaderState>>>,
    /// Threads fetched from a provider for search results that are not in
    /// the synced mailbox (`search::live::open_remote`).
    pub remote: super::source::RemoteThreads,
    /// Readers open with the metadata panel showing (design capture: an
    /// occluded window may never redraw after a late toggle).
    pub metadata_on_open: bool,
    /// Readers open on the raw source view (design capture, same reason).
    pub raw_on_open: bool,
}

impl ReaderShared {
    fn new() -> Self {
        let root = super::export_root();
        let export_dir = root.join(std::process::id().to_string());
        super::delete_left_exports(&root);
        Self {
            source: Box::new(MemorySource::default()),
            policy: RemotePolicy::default(),
            trackers: TrackerList::bundled(),
            engine: Box::new(BlitzEngine),
            fetcher: Arc::new(HttpFetcher::default()),
            loader: Loader::default(),
            limits: Limits::default(),
            recent: Default::default(),
            export: BrowserExport::new(export_dir.clone()),
            export_dir,
            mark_read: MarkRead::default(),
            dark_default: DarkToggle::default(),
            ink: Default::default(),
            exceptions: Vec::new(),
            new_exceptions: Vec::new(),
            remote: Default::default(),
            metadata_on_open: false,
            raw_on_open: false,
            scale: 2.0,
            width: 640,
            deadline: RENDER_DEADLINE,
            boundary: ProviderBoundary::for_kind(ProviderKind::Gmail),
            known: None,
            people_worked_out: 0,
            quit_hook: false,
            opening: None,
            windows: Vec::new(),
        }
    }
}

impl ReaderShared {
    /// The remote-content policy for a message in `account`.
    /// The global mode, plus the exception rows for `account` (a row with
    /// no account applies to every account, as `Settings::remote_policy`).
    pub fn policy_for(&self, account: &str) -> RemotePolicy {
        let mut p = self.policy.clone();
        for e in self.exceptions.iter().filter(|e| e.account.is_empty() || e.account == account) {
            match e.kind.as_str() {
                "domain" => p.domains.insert(e.value.to_ascii_lowercase()),
                _ => p.senders.insert(e.value.to_ascii_lowercase()),
            };
        }
        p
    }
}

thread_local! {
    static SHARED: Rc<RefCell<ReaderShared>> = Rc::new(RefCell::new(ReaderShared::new()));
}

/// The app's reader collaborators (GPUI runs on one thread).
pub fn shared() -> Rc<RefCell<ReaderShared>> {
    SHARED.with(Rc::clone)
}

/// [`shared`], unless it is gone already as the thread ends.
pub(crate) fn shared_if_any() -> Option<Rc<RefCell<ReaderShared>>> {
    SHARED.try_with(Rc::clone).ok()
}

/// A message's raw source as the reader has it in memory (stored, or a
/// search result's), without asking the provider.
pub fn raw_in_memory(account: &fini_core::ids::AccountId, id: &MessageId) -> Option<Vec<u8>> {
    let sh = shared();
    let s = sh.try_borrow().ok()?;
    s.source.raw_for(account, id).or_else(|| s.remote.raw.get(&(account.clone(), id.clone())).map(|r| r.to_vec()))
}

/// One card of the open thread.
pub struct Card {
    pub id: MessageId,
    /// The account the message belongs to: provider ids are unique only
    /// within an account, so the body source is asked by both.
    pub account: fini_core::ids::AccountId,
    pub state: CardState,
    pub parsed: ParsedMessage,
    pub sender: String,
    pub snippet: String,
    pub date_ms: i64,
    /// What its source says of the sender; none until it is here, or for
    /// mail the user sent.
    pub facts: Option<fini_core::security::phishing::SenderFacts>,
    /// The line about the sender, and whether it waits in the Screener, as
    /// `reader::sender::refresh` last judged them.
    pub notice: Option<fini_core::security::phishing::SenderNotice>,
    pub in_screener: bool,
    /// Its source is not here: the card shows the snippet.
    pub missing: bool,
    /// Its source is here, but it can't be shown (REQ-RDR-41): the card says
    /// so and shows the snippet.
    pub broken: bool,
    /// What the list knows of it, as a message: shown in place of its source.
    gist: Vec<u8>,
    /// The metadata panel was worked out once, so it can be on each frame.
    panel_read: bool,
    pub body: Option<OpenedBody>,
    pub toggle: DarkToggle,
    /// Bumped whenever the body re-renders and its strips are painted anew.
    pub generation: u64,
    /// The strips of the HTML body painted and kept, by number from the top:
    /// those on screen and next to it ([`ReaderState::keep_strips`]). None
    /// for one that could not be painted.
    pub strips: BTreeMap<u32, Option<Arc<RenderImage>>>,
    /// Strips no longer drawn, for the window to let go of.
    pub old_strips: Vec<Arc<RenderImage>>,
    /// The remote pictures of this message (REQ-RDR-39).
    pub pictures: Arc<Pictures>,
    pub taken: super::pictures::Taken,
    /// Where the body was drawn in the last frame.
    pub drawn: Option<super::pictures::Drawn>,
    pub text: Option<String>,
    /// The body's sideways scroll in a column narrower than [`MIN_BODY_WIDTH`].
    pub scroll_x: gpui::ScrollHandle,
    /// What the mouse is over in the HTML body: it picks the cursor (REQ-RDR-36).
    pub hover: fini_render::render::Hover,
    /// The attachment chips as drawn (label, size, invite, risk of the file
    /// itself), worked out once from the raw source rather than on every frame.
    pub chips: Option<Vec<(String, u64, bool, crate::attachments::risk::Assessment)>>,
    /// The invite it carries (REQ-ATT-22), read once from the raw source.
    pub invite: Option<Option<Rc<fini_mime::invite::Invite>>>,
}

/// The raw source view (REQ-RDR-25).
pub struct RawView {
    pub card: usize,
    pub source: RawSource,
    pub mode: RawMode,
    /// The tab showing (window-metadata-and-raw-source, D142).
    pub tab: RawTab,
    /// The source can't be taken apart: every tab shows it as it is.
    pub whole: bool,
    /// The message's subject, which names a saved `.eml`.
    pub subject: String,
    /// Where "Save as .eml" last wrote the message, or why it could not.
    pub saved: Option<Result<std::path::PathBuf, String>>,
}

impl RawView {
    /// What Copy and ⌘C put on the pasteboard: the header section on the
    /// Headers tab, otherwise the source as shown (decoded or exact).
    pub fn copy_text(&self) -> String {
        let exact = self.source.exact();
        if self.whole {
            return self.source.view(RawMode::Exact);
        }
        match self.tab {
            RawTab::Headers => String::from_utf8_lossy(&exact[..fini_mime::headers::body_offset(exact).min(exact.len())]).into_owned(),
            _ => self.source.view(self.mode).to_string(),
        }
    }

    /// "Save as .eml" (REQ-RDR-25): the exact bytes into `dir`, named after
    /// the subject and never overwriting an earlier file.
    pub fn save_eml(&mut self, dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
        let stem = crate::attachments::names::sanitise(self.subject.trim());
        let stem = if stem.is_empty() { "message".to_string() } else { stem.chars().take(80).collect() };
        let path = crate::attachments::names::unique_path(dir, &format!("{stem}.eml"));
        let r = fini_render::rawcache::save_eml(&path, self.source.exact()).map(|_| path).map_err(|e| e.to_string());
        self.saved = Some(r.clone());
        r
    }
}

/// The raw source view's tabs: the header section as written, the whole
/// source (decoded or exact), the MIME part tree and the parsed
/// authentication results.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RawTab {
    #[default]
    Headers,
    Source,
    MimeTree,
    Auth,
}

impl RawTab {
    pub const ALL: [RawTab; 4] = [RawTab::Headers, RawTab::Source, RawTab::MimeTree, RawTab::Auth];

    pub fn title(self) -> &'static str {
        match self {
            RawTab::Headers => "Headers",
            RawTab::Source => "Source",
            RawTab::MimeTree => "MIME tree",
            RawTab::Auth => "Auth",
        }
    }
}

/// What a click asks the GPUI layer to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Hand to the default browser.
    OpenUrl(String),
    /// Open Fini compose for a `mailto:`.
    Compose(String),
    /// Redraw only.
    Redraw,
}

/// The reader of one window.
#[derive(Default)]
pub struct ReaderState {
    /// The thread the user has open; unlike `thread` it is kept while the
    /// cards are being built again.
    shown: Option<ThreadId>,
    /// What came of a file asked for on a message shown here.
    pub file_note: Option<crate::attachments::Note>,
    /// The reading column's scroll, and the inline draft it last scrolled
    /// into view for (an opened reply shows whole, D145).
    pub scroll: gpui::ScrollHandle,
    pub scrolled_for: Option<u64>,
    /// Whether the reply's header rows were showing at that scroll: they
    /// grow the card, so showing or hiding them scrolls again (D163).
    pub scrolled_rows: bool,
    /// The people known, and the revision of the mail, when the cards'
    /// senders were last judged.
    pub judged_by: Option<(Rc<super::sender::Known>, u64)>,
    /// The card to bring to the top of the column when it is next drawn.
    pub bring: Option<usize>,
    pub thread: Option<ThreadId>,
    pub cards: Vec<Card>,
    /// The focused card (REQ-RDR-01).
    pub focus: usize,
    /// `H` (REQ-RDR-19).
    pub metadata: bool,
    pub raw: Option<RawView>,
    /// A lookalike link waiting for confirmation (REQ-RDR-17).
    pub confirm: Option<LinkAction>,
    /// "Open in browser" warning showing for this card (REQ-RDR-32).
    pub export_warning: Option<usize>,
    pub last_export: Option<PathBuf>,
    pub tracker: Option<ReadTracker>,
    /// The appearance bodies were opened in.
    pub dark: Option<bool>,
    /// Number of strips painted by Blitz: a redraw that reuses
    /// those kept does not add one.
    pub paints: u64,
    /// Where a drag over a text body started: (card, paragraph).
    pub drag: Option<(usize, usize)>,
    /// A task looks for pictures that landed.
    pub looking: bool,
    /// Text selected in the reader; R/A/F quote only it (REQ-CMP-21).
    pub selection: Option<String>,
    /// The same selection when it is in an HTML body, and where it is drawn
    /// (REQ-RDR-37).
    pub html_selection: Option<super::select::HtmlSelection>,
    /// The mouse button held down on an HTML body.
    pub press: Option<super::select::Press>,
    /// The last press was on a message body, so ⌘C and ⌘A are the reader's
    /// even though the press never takes key focus.
    pub keys: bool,
    selected: Option<(usize, std::ops::RangeInclusive<usize>)>,
    /// Search terms to highlight in text bodies (REQ-SRC-12).
    pub highlight: Vec<String>,
    /// The reader pane's drawn width in logical px, measured each frame; 0
    /// until the first layout. HTML bodies are laid out to fill its column.
    pub reader_w: f32,
    /// Find in this conversation, while it is open (REQ-SRC-13).
    pub find: Option<super::find::Find>,
}

/// What stays on screen when the reader scrolls a page: about two lines.
const PAGE_OVERLAP: f32 = 40.0;

/// The narrowest an HTML body is laid out, in logical px (REQ-RDR-35, D176).
/// Email is designed for about 600 px and its tables collapse to a few
/// characters a line well below that. 520 is the widest round number that
/// still fits the default window's column (536 pt, 522 pt in a thread), so
/// mail there never needs a sideways scroll. In a narrower column the body
/// keeps this width and scrolls sideways in its card.
pub const MIN_BODY_WIDTH: f32 = 520.0;

/// Whether an HTML column `width` pt wide is too narrow to lay mail out in,
/// so its body scrolls sideways. False before the first measure (0).
pub fn scrolls_sideways(width: f32) -> bool {
    width > 0.0 && width < MIN_BODY_WIDTH
}

fn settings(s: &ReaderShared, dark: bool) -> ReaderSettings {
    ReaderSettings { dark, dark_default: s.dark_default, width: s.width, scale: s.scale, deadline: s.deadline, ink: s.ink.clone() }
}

/// The gate between the renderer and the network (REQ-SEC-12): a URL is
/// fetched only if it is in the message's `RemotePlan.fetch`
/// (`fini_core::security::remote`), so `file:`, `fini:`, relative and
/// any other non-http(s) reference never reaches the fetcher, whatever the
/// renderer asks for. The renderer's own tracker and policy decisions still
/// apply first; this only narrows them.
struct PlanGate<'a> {
    pictures: &'a Arc<Pictures>,
    allow: std::collections::HashSet<String>,
}

impl PlanGate<'_> {
    fn new<'a>(pictures: &'a Arc<Pictures>, parsed: &ParsedMessage) -> PlanGate<'a> {
        let html = parsed.html_bodies.join("\n");
        // `allowed: true`: the plan's upper bound. Whether this message may
        // load at all is the renderer's policy decision, made before it asks.
        let plan = fini_core::security::remote::plan_remote_loads(&html, true, &fini_core::security::remote::TrackerList::default());
        PlanGate { pictures, allow: plan.fetch.into_iter().collect() }
    }
}

impl Fetcher for PlanGate<'_> {
    /// The window never waits for a server (REQ-RDR-39).
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        Err(format!("not on the window's thread: {url}"))
    }

    fn ask(&self, url: &str) -> Answer {
        if self.allow.contains(url) {
            self.pictures.ask(url)
        } else {
            Answer::No
        }
    }
}

fn services<'a>(s: &'a ReaderShared, gate: &'a PlanGate<'a>) -> Services<'a> {
    Services { engine: s.engine.as_ref(), fetcher: gate, trackers: &s.trackers }
}

impl Card {
    pub(super) fn invalidate(&mut self) {
        self.generation += 1;
        self.old_strips.extend(std::mem::take(&mut self.strips).into_values().flatten());
        self.text = None;
        self.drawn = None;
    }

    fn open(&mut self, dark: bool) {
        if self.body.is_some() {
            return;
        }
        let landed = self.pictures.landed();
        let (opened, toggle) = {
            let sh = shared();
            let s = sh.borrow();
            let policy = s.policy_for(self.account.as_str());
            let opened = caught_now(|| {
                let gate = PlanGate::new(&self.pictures, &self.parsed);
                OpenedBody::open(&self.parsed, &settings(&s, dark), &policy, &services(&s, &gate))
            });
            (opened, s.dark_default)
        };
        match opened {
            Ok(b) => {
                self.toggle = toggle;
                self.body = Some(b);
                self.taken.landed = landed;
                self.invalidate();
            }
            // The snippet instead, and nothing if that can't be shown either.
            Err(place) if !self.broken => self.give_up(&place, dark),
            Err(_) => {}
        }
    }

    /// Something of this message can't be worked out: say so, and show the
    /// snippet, or nothing if it is the snippet that can't be shown. Its
    /// source is kept as it is, for the raw source view.
    pub(super) fn give_up(&mut self, place: &str, dark: bool) {
        // The place in Fini's code; nothing of the message.
        tracing::warn!(account = %self.account.as_str(), place, "reader: a message can't be shown");
        let again = std::mem::replace(&mut self.broken, true);
        self.parsed = gist(&self.gist, std::mem::take(&mut self.parsed.raw));
        self.body = None;
        self.invalidate();
        if !again && self.state == CardState::Expanded {
            self.open(dark);
        }
    }

    /// Run `f` on the body. One it fails on is not kept half changed.
    pub(super) fn change_body<T>(&mut self, dark: bool, f: impl FnOnce(&mut OpenedBody) -> T) -> Option<T> {
        let b = self.body.as_mut()?;
        match caught_now(|| f(b)) {
            Ok(t) => Some(t),
            Err(place) => {
                self.give_up(&place, dark);
                None
            }
        }
    }

    /// The size in device px the HTML body is drawn at, whole.
    pub fn painted_size(&self) -> Option<(u32, u32)> {
        match self.body.as_ref().map(|b| &b.body) {
            Some(Body::Html(r)) => Some(r.painted_size()),
            _ => None,
        }
    }

    pub fn is_html(&self) -> bool {
        matches!(self.body.as_ref().map(|b| &b.body), Some(Body::Html(_)))
    }

    /// The body's text in document order, for AccessKit (REQ-RDR-28).
    pub fn body_text(&mut self) -> String {
        if let Some(t) = &self.text {
            return t.clone();
        }
        let t = match self.body.as_mut().map(|b| &mut b.body) {
            Some(Body::Html(r)) => r.text(),
            Some(Body::Simplified(d)) => d.text(),
            Some(Body::Plain(blocks)) => plain_paragraphs(blocks).into_iter().map(|(_, t)| t).collect::<Vec<_>>().join(" "),
            None => String::new(),
        };
        self.text = Some(t.clone());
        t
    }
}

/// The message `known` (from [`synthesise`]) holding the source `raw`.
fn gist(known: &[u8], raw: Vec<u8>) -> ParsedMessage {
    let nothing = || ParsedMessage { raw: vec![], headers: vec![], text_bodies: vec![], html_bodies: vec![], inline_parts: vec![], subject: None };
    let known = caught_now(|| ParsedMessage::parse(known)).unwrap_or_else(|_| nothing());
    ParsedMessage { raw, ..known }
}

/// Plain-text blocks flattened to (quote depth, text) paragraphs.
pub fn plain_paragraphs(blocks: &[fini_mime::text::TextBlock]) -> Vec<(usize, String)> {
    use fini_mime::text::TextBlock;
    let mut out = Vec::new();
    for b in blocks {
        match b {
            TextBlock::Body(ps) => out.extend(ps.iter().map(|p| (p.quote_depth, p.text.clone()))),
            TextBlock::Quote { attribution, paragraphs } => {
                if let Some(a) = attribution {
                    out.push((0, a.clone()));
                }
                out.extend(paragraphs.iter().map(|p| (p.quote_depth.max(1), p.text.clone())));
            }
        }
    }
    out
}

impl ReaderState {
    /// The selectable paragraphs of a text card (plain or simplified); an
    /// HTML bitmap has none.
    pub fn paragraphs(&mut self, card: usize) -> Vec<String> {
        let Some(c) = self.cards.get_mut(card) else { return vec![] };
        match c.body.as_mut().map(|b| &mut b.body) {
            Some(Body::Plain(blocks)) => plain_paragraphs(blocks).into_iter().map(|(_, t)| t).collect(),
            Some(Body::Simplified(d)) => d.text().split("\n\n").map(str::trim).filter(|p| !p.is_empty()).map(str::to_string).collect(),
            _ => vec![],
        }
    }

    /// Byte ranges of a text paragraph to highlight for the current search.
    pub fn highlights(&self, text: &str) -> Vec<std::ops::Range<usize>> {
        if self.highlight.is_empty() {
            return vec![];
        }
        crate::search::local::highlight(text, &self.highlight)
    }

    /// Mouse down on a paragraph: start a selection there.
    pub fn press_paragraph(&mut self, card: usize, para: usize) {
        self.drag = Some((card, para));
        self.keys = true;
        self.clear_selection();
    }

    /// Mouse up on a paragraph: select from where the drag started to here,
    /// within one card. A click without a drag selects nothing.
    pub fn release_paragraph(&mut self, card: usize, para: usize) {
        let Some((c, from)) = self.drag.take() else { return };
        if c != card || from == para {
            return;
        }
        self.select_paragraphs(card, from.min(para)..=from.max(para));
    }

    /// Select whole paragraphs (double-click selects one).
    pub fn select_paragraphs(&mut self, card: usize, r: std::ops::RangeInclusive<usize>) {
        let ps = self.paragraphs(card);
        let picked: Vec<String> = ps.into_iter().enumerate().filter(|(i, p)| r.contains(i) && !p.trim().is_empty()).map(|(_, p)| p).collect();
        self.html_selection = None;
        self.selection = (!picked.is_empty()).then(|| picked.join("\n\n"));
        self.selected = Some((card, r));
    }

    /// Whether a paragraph is inside the current selection (drawn highlighted).
    pub fn is_selected(&self, card: usize, para: usize) -> bool {
        self.selection.is_some() && self.selected.as_ref().is_some_and(|(c, r)| *c == card && r.contains(&para))
    }

    /// Show `thread` (no-op when it is already shown). Returns the ids of
    /// the messages the read tracker marks read now.
    pub fn show(&mut self, thread: Option<ThreadId>, messages: Vec<fini_core::mail::Message>, dark: bool, now: Instant) -> Vec<String> {
        self.show_in(thread, messages, None, dark, now)
    }

    /// [`ReaderState::show`] in the view of Trash or Spam (`there`). What does
    /// not count is collapsed (decisions.md D249).
    pub fn show_in(&mut self, thread: Option<ThreadId>, messages: Vec<fini_core::mail::Message>, there: Option<fini_core::label::Label>, dark: bool, now: Instant) -> Vec<String> {
        if self.thread == thread {
            return vec![];
        }
        if let Some(t) = self.tracker.as_mut() {
            t.thread_closed();
        }
        // The same thread shown afresh (a source arrived, a setting changed)
        // is not the user opening it again.
        let opened = self.shown != thread;
        let finding = self.find_keep(thread.as_ref());
        // What this message has downloaded stays; what it may ask for is
        // decided again.
        let mut kept: HashMap<_, _> = self.cards.drain(..).map(|c| ((c.account, c.id), c.pictures)).collect();
        kept.values().for_each(|p| p.stop());
        if opened {
            let sh = shared();
            let recent = &mut sh.borrow_mut().recent;
            recent.leave(kept.drain());
            kept.extend(messages.iter().filter_map(|m| recent.back(&(m.account_id.clone(), m.id.clone()))));
        }
        *self = ReaderState { shown: thread.clone(), tracker: self.tracker.take(), paints: self.paints, looking: self.looking, reader_w: self.reader_w, dark: Some(dark), highlight: std::mem::take(&mut self.highlight), metadata: shared().borrow().metadata_on_open, ..ReaderState::default() };
        self.thread = thread.clone();
        let Some(thread) = thread else { return vec![] };
        let sh = shared();
        // A search result that never synced: the thread the provider sent.
        let messages = if messages.is_empty() { sh.borrow().remote.threads.get(&thread).cloned().unwrap_or_default() } else { messages };
        let unread: Vec<bool> = messages.iter().map(|m| m.is_unread()).collect();
        let counts = fini_core::mail::Counts::of(&messages, there);
        let plan = layout_of(&unread, &messages.iter().map(|m| counts.has(m)).collect::<Vec<_>>());
        let mut missing = vec![];
        {
            let s = sh.borrow();
            for (m, st) in messages.iter().zip(&plan.cards) {
                let mut gap = false;
                let raw = s
                    .source
                    .raw_for(&m.account_id, &m.id)
                    .or_else(|| s.remote.raw.get(&(m.account_id.clone(), m.id.clone())).map(|r| r.to_vec()))
                    .unwrap_or_else(|| {
                        // Not stored yet (backfilled mail keeps metadata only): show the
                        // snippet and ask for the source (REQ-PRV-40).
                        gap = true;
                        missing.push((m.account_id.clone(), m.id.clone()));
                        synthesise(m)
                    });
                let known = synthesise(m);
                let read = caught_now(|| {
                    let parsed = ParsedMessage::parse(&raw);
                    let facts = if gap { None } else { super::sender::facts(m, &parsed.headers, &s.boundary) };
                    (parsed, facts)
                });
                let broken = read.is_err();
                let (parsed, facts) = read.unwrap_or_else(|place| {
                    tracing::warn!(account = %m.account_id.as_str(), place, "reader: a message can't be read");
                    (gist(&known, raw), None)
                });
                self.cards.push(Card {
                    id: m.id.clone(),
                    account: m.account_id.clone(),
                    state: *st,
                    parsed,
                    sender: m.from.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| m.from.email.clone()),
                    snippet: m.snippet.clone(),
                    date_ms: m.date_ms,
                    facts,
                    notice: None,
                    in_screener: false,
                    missing: gap,
                    broken,
                    gist: known,
                    panel_read: false,
                    body: None,
                    toggle: s.dark_default,
                    generation: 0,
                    strips: BTreeMap::new(),
                    old_strips: vec![],
                    pictures: kept.remove(&(m.account_id.clone(), m.id.clone())).unwrap_or_else(|| Pictures::new(s.fetcher.clone(), &s.loader, s.limits)),
                    taken: Default::default(),
                    drawn: None,
                    text: None,
                    scroll_x: Default::default(),
                    hover: Default::default(),
                    chips: None,
                    invite: None,
                });
            }
        }
        for (a, m) in missing {
            super::want_body(&a, &m, opened);
        }
        self.focus = plan.focus;
        for c in self.cards.iter_mut().filter(|c| c.state == CardState::Expanded) {
            c.open(dark);
        }
        let setting = sh.borrow().mark_read;
        let tracker = self.tracker.get_or_insert_with(|| ReadTracker::new(setting));
        let expanded_unread: Vec<String> = self
            .cards
            .iter()
            .zip(&unread)
            .filter(|(c, u)| **u && c.state == CardState::Expanded)
            .map(|(c, _)| c.id.to_string())
            .collect();
        let read = tracker.thread_opened(thread.as_str(), &expanded_unread, now).into_iter().map(|c| c.message_id).collect();
        // What Find opens again is not the user opening it: marked read above.
        if let Some(f) = finding {
            self.find_resume(f);
        }
        read
    }

    /// The app's appearance changed: draw the open bodies in it. What was
    /// chosen for each stays: pictures loaded once, opened quotes, plain text.
    pub fn set_dark(&mut self, dark: bool) {
        if self.dark == Some(dark) {
            return;
        }
        let first = self.dark.is_none();
        self.dark = Some(dark);
        if first {
            return;
        }
        let now = settings(&shared().borrow(), dark);
        for i in 0..self.cards.len() {
            self.with_body(i, |b, p, s| b.set_settings(now.clone(), p, s));
        }
    }

    /// Messages the "After 2 s" setting marks read now.
    pub fn tick(&mut self, now: Instant) -> Vec<String> {
        self.tracker.as_mut().map(|t| t.tick(now).into_iter().map(|c| c.message_id).collect()).unwrap_or_default()
    }

    pub fn focused(&mut self) -> Option<&mut Card> {
        self.cards.get_mut(self.focus)
    }

    /// Expand a collapsed card (click on its line).
    pub fn expand(&mut self, i: usize, dark: bool) {
        if let Some(c) = self.cards.get_mut(i) {
            c.state = CardState::Expanded;
            c.open(dark);
            self.focus = i;
        }
    }

    /// Collapse an open card back to its line (a click on its header).
    pub fn collapse(&mut self, i: usize) {
        if let Some(c) = self.cards.get_mut(i) {
            c.state = CardState::Collapsed;
            self.focus = i;
            // What is folded away is not left selected.
            self.clear_selection();
        }
    }

    /// Go to the next or previous message: open it and bring it into view. The
    /// raw source view, when open, goes along.
    pub fn step(&mut self, next: bool) {
        let to = if next { self.focus + 1 } else { self.focus.wrapping_sub(1) };
        if to >= self.cards.len() {
            return;
        }
        self.expand(to, self.dark.unwrap_or(false));
        self.bring = Some(to);
        if let Some(tab) = self.raw.take().map(|r| r.tab) {
            self.toggle_raw();
            self.set_raw_tab(tab);
        }
    }

    pub fn expand_all(&mut self) {
        let dark = self.dark.unwrap_or(false);
        for c in self.cards.iter_mut().filter(|c| c.state == CardState::Collapsed) {
            c.state = CardState::Expanded;
            c.open(dark);
        }
        // What opened above it would push the message being read away.
        self.bring = Some(self.focus);
    }

    pub fn collapse_all(&mut self) {
        self.cards.iter_mut().for_each(|c| c.state = CardState::Collapsed);
        self.clear_selection();
    }

    /// Scroll the column a page, less two lines to read on from.
    pub fn page(&mut self, down: bool) {
        let page = (self.scroll.bounds().size.height - gpui::px(PAGE_OVERLAP)).max(gpui::px(0.));
        let mut o = self.scroll.offset();
        o.y = (if down { o.y - page } else { o.y + page }).clamp(-self.scroll.max_offset().y, gpui::px(0.));
        self.scroll.set_offset(o);
    }

    /// Whether the message in focus holds back remote content that can be loaded.
    pub fn can_load_remote(&self) -> bool {
        let banner = self.cards.get(self.focus).filter(|c| c.state == CardState::Expanded).and_then(|c| c.body.as_ref()?.banner.as_ref());
        banner.is_some_and(|b| !b.choices.is_empty())
    }

    /// Strip `n` of card `i`'s HTML body, [`STRIP_ROWS`] rows of device px
    /// from the top: painted when it is first drawn, once per generation.
    pub fn strip(&mut self, i: usize, n: u32) -> Option<Arc<RenderImage>> {
        let c = self.cards.get_mut(i)?;
        if let Some(kept) = c.strips.get(&n) {
            return kept.clone();
        }
        let Some(Body::Html(r)) = c.body.as_mut().map(|b| &mut b.body) else { return None };
        let (y, h) = (n.checked_mul(STRIP_ROWS)?, r.painted_size().1);
        let image = (y < h).then(|| r.paint_rows(y, STRIP_ROWS.min(h - y)).ok()).flatten().map(|b| crate::views::reader::to_render_image(&b));
        self.paints += 1;
        c.strips.insert(n, image.clone());
        image
    }

    /// Let go of card `i`'s strips outside `near`, so that what is kept of a
    /// long email is what is on screen and next to it. Those let go.
    pub fn keep_strips(&mut self, i: usize, near: Range<u32>) -> Vec<Arc<RenderImage>> {
        let Some(c) = self.cards.get_mut(i) else { return vec![] };
        let far: Vec<u32> = c.strips.keys().copied().filter(|n| !near.contains(n)).collect();
        far.iter().filter_map(|n| c.strips.remove(n).flatten()).collect()
    }

    /// Lay card `i`'s HTML body out at `width` logical px, the column it is
    /// drawn in, or [`MIN_BODY_WIDTH`] if that is wider, so the email's own
    /// `max-width` decides how wide it is and a table is never squashed. A relayout in place: nothing is
    /// fetched again. New messages open at this width.
    pub fn fit_width(&mut self, i: usize, width: f32) {
        let width = width.floor().max(MIN_BODY_WIDTH) as u32;
        shared().borrow_mut().width = width;
        let Some(c) = self.cards.get(i) else { return };
        if !c.is_html() || c.body.as_ref().is_some_and(|b| b.width() == width) {
            return;
        }
        self.with_body(i, |b, p, s| {
            b.set_width(width, p, s);
        });
    }

    /// A click at a logical point inside card `i`'s body (REQ-RDR-17, REQ-RDR-18).
    pub fn click(&mut self, i: usize, x: f32, y: f32) -> Effect {
        self.focus = i;
        let Some(c) = self.cards.get_mut(i) else { return Effect::None };
        let Some(Body::Html(r)) = c.body.as_mut().map(|b| &mut b.body) else { return Effect::None };
        let Some(hit) = r.link_at(x, y) else { return Effect::None };
        self.link(i, &hit.href, &hit.text)
    }

    /// The mouse moved to a logical point inside card `i`'s HTML body: hit
    /// test it, with no layout or paint (REQ-RDR-36). True when what is
    /// under the mouse changed, so the cursor must be drawn again.
    pub fn hover(&mut self, i: usize, x: f32, y: f32) -> bool {
        // A drag keeps the cursor it started with.
        if self.press.is_some() {
            return false;
        }
        let Some(c) = self.cards.get_mut(i) else { return false };
        let Some(Body::Html(r)) = c.body.as_mut().map(|b| &mut b.body) else { return false };
        let h = r.hover_at(x, y);
        std::mem::replace(&mut c.hover, h) != h
    }

    /// The mouse left card `i`'s body. True when that changed its cursor.
    pub fn unhover(&mut self, i: usize) -> bool {
        self.cards.get_mut(i).is_some_and(|c| std::mem::take(&mut c.hover) != fini_render::render::Hover::Empty)
    }

    /// Route a link through the link handler; the renderer never navigates.
    pub fn link(&mut self, i: usize, href: &str, text: &str) -> Effect {
        match classify(href, text) {
            LinkAction::Open(u) => Effect::OpenUrl(u),
            LinkAction::Compose(m) => Effect::Compose(m),
            c @ LinkAction::Confirm { .. } => {
                self.confirm = Some(c);
                Effect::Redraw
            }
            LinkAction::ExpandQuotes => {
                self.expand_quotes(i);
                Effect::Redraw
            }
            LinkAction::Ignore => Effect::None,
        }
    }

    /// Open card `i`'s quoted history (REQ-RDR-02).
    pub(super) fn expand_quotes(&mut self, i: usize) {
        self.with_body(i, |b, p, s| b.expand_quotes(p, s));
    }

    /// The user confirmed (true) or cancelled the lookalike link.
    pub fn resolve_confirm(&mut self, open: bool) -> Effect {
        match self.confirm.take() {
            Some(LinkAction::Confirm { url, .. }) if open => Effect::OpenUrl(url),
            _ => Effect::Redraw,
        }
    }

    fn with_body(&mut self, i: usize, f: impl FnOnce(&mut OpenedBody, &mut RemotePolicy, &Services)) {
        let sh = shared();
        let guard = sh.borrow();
        let s = &*guard;
        let Some(c) = self.cards.get_mut(i) else { return };
        let mut failed = None;
        if let Some(b) = c.body.as_mut() {
            let mut policy = s.policy_for(c.account.as_str());
            let landed = c.pictures.landed();
            let (pictures, parsed) = (&c.pictures, &c.parsed);
            failed = caught_now(|| {
                let gate = PlanGate::new(pictures, parsed);
                f(b, &mut policy, &Services { engine: s.engine.as_ref(), fetcher: &gate, trackers: &s.trackers });
            })
            .err();
            c.taken.landed = landed;
            c.invalidate();
        }
        drop(guard);
        if let Some(place) = failed {
            // Half changed: what was opened is not kept.
            self.cards[i].give_up(&place, self.dark.unwrap_or(false));
        }
        self.refind(i);
    }

    /// A banner choice: loads in place, without reopening (REQ-RDR-11).
    /// "Always from this sender / domain" is also saved as a Remote content
    /// exception row for the card's account (REQ-SET-22), so it outlives the
    /// session; settings takes it from `new_exceptions` on the next frame.
    pub fn choose(&mut self, i: usize, choice: RemoteChoice) {
        self.with_body(i, |b, p, s| b.choose(choice, p, s));
        let Some(card) = self.cards.get(i) else { return };
        let Some(sender) = card.parsed.from_address().map(|a| a.to_ascii_lowercase()) else { return };
        let (kind, value) = match choice {
            RemoteChoice::LoadOnce => return,
            RemoteChoice::AlwaysFromSender => ("sender", sender),
            RemoteChoice::AlwaysFromDomain => ("domain", sender.rsplit('@').next().unwrap_or("").to_string()),
        };
        let row = crate::settings::model::RemoteException { kind: kind.into(), value, account: card.account.as_str().to_string(), added: String::new() };
        let sh = shared();
        let mut s = sh.borrow_mut();
        let same = |e: &crate::settings::model::RemoteException| e.kind == row.kind && e.value == row.value && e.account == row.account;
        if !s.exceptions.iter().any(same) {
            s.exceptions.push(row.clone());
            s.new_exceptions.push(row);
        }
    }

    /// Bring card `i`'s Original/Adapted toggle to `t` (REQ-RDR-14).
    pub fn set_toggle(&mut self, i: usize, t: DarkToggle) {
        if self.cards.get(i).is_some_and(|c| c.toggle != t && c.body.is_some()) {
            self.with_body(i, |b, p, s| b.set_dark_toggle(t, p, s));
            self.cards[i].toggle = t;
        }
    }

    /// Show the text/plain part of a multipart message (REQ-RDR-15).
    pub fn show_plain(&mut self, i: usize, on: bool) {
        self.with_body(i, |b, p, s| b.show_plain(on, p, s));
    }

    /// How many messages here can't be shown.
    pub fn broken(&self) -> usize {
        self.cards.iter().filter(|c| c.broken).count()
    }

    /// Work out what the drawing needs of each message's source, once and
    /// before anything of it is drawn, so that a message it can't be done for
    /// says so from its first frame.
    pub fn work_out(&mut self, zone: &jiff::tz::TimeZone) {
        let dark = self.dark.unwrap_or(false);
        let thread = self.thread.clone().unwrap_or_else(|| ThreadId::new(""));
        let any_open = self.cards.iter().any(|c| c.state == CardState::Expanded);
        if self.metadata && self.cards.get(self.focus).is_some_and(|c| !c.panel_read) {
            let r = caught_now(|| self.panel());
            let c = &mut self.cards[self.focus];
            c.panel_read = true;
            if let Some(place) = r.err().filter(|_| !c.broken) {
                c.give_up(&place, dark);
            }
        }
        for c in self.cards.iter_mut().filter(|_| any_open) {
            if c.invite.is_none() {
                let r = caught_now(|| super::invite::of_message(&c.parsed, zone));
                c.invite = Some(r.as_ref().ok().cloned().flatten());
                if let Some(place) = r.err().filter(|_| !c.broken) {
                    c.give_up(&place, dark);
                }
            }
            if c.state != CardState::Expanded {
                continue;
            }
            if c.chips.is_none() {
                let r = caught_now(|| {
                    // In the order the attachments area holds them, so chip k
                    // here is chip k there (REQ-ATT-39).
                    crate::attachments::meta::from_raw(&c.account, &c.id, &thread, "", c.date_ms, &c.parsed.raw)
                        .into_iter()
                        .map(|(r, b)| (crate::attachments::meta::chip_label(&r), r.size, crate::attachments::meta::is_invite(&r), crate::attachments::risk::assess(&r.filename, &r.declared_type, Some(&b))))
                        .collect()
                });
                c.chips = Some(r.as_ref().cloned().unwrap_or_default());
                if let Some(place) = r.err().filter(|_| !c.broken) {
                    c.give_up(&place, dark);
                }
            }
            if let Err(place) = caught_now(|| c.body_text()) {
                c.give_up(&place, dark);
            }
        }
    }

    /// The metadata panel for the focused card (REQ-RDR-19 to 24).
    pub fn metadata_panel(&self) -> Option<MetadataPanel> {
        caught_now(|| self.panel()).ok()?
    }

    fn panel(&self) -> Option<MetadataPanel> {
        let c = self.cards.get(self.focus)?;
        let sh = shared();
        let s = sh.borrow();
        Some(MetadataPanel::build(&c.parsed.headers, &s.boundary, &s.source.local_auth_for(&c.account, &c.id), &s.source.facts_for(&c.account, &c.id)))
    }

    /// `⌥⌘U`: open or close the raw source of the focused card (REQ-RDR-25).
    pub fn toggle_raw(&mut self) {
        if self.raw.is_some() {
            self.raw = None;
        } else if let Some(c) = self.cards.get(self.focus) {
            let source = RawSource::from_bytes(c.parsed.raw.clone());
            // Each tab is worked out as it is drawn; whether it can be is
            // tried here, once.
            let apart = caught_now(|| {
                fini_mime::raw::mime_tree(source.exact());
                source.view(RawMode::Decoded);
                for h in fini_mime::headers::parse_header_section(source.exact()).iter().filter(|h| h.is("Authentication-Results")) {
                    fini_mime::authres::parse_auth_results(&h.value);
                }
            });
            let whole = apart.is_err();
            self.raw = Some(RawView {
                card: self.focus,
                source,
                mode: if whole { RawMode::Exact } else { RawMode::Decoded },
                tab: if whole { RawTab::Source } else { RawTab::Headers },
                whole,
                subject: c.parsed.subject.clone().unwrap_or_default(),
                saved: None,
            });
        }
    }

    pub fn set_raw_tab(&mut self, tab: RawTab) {
        if let Some(r) = self.raw.as_mut().filter(|r| !r.whole) {
            r.tab = tab;
        }
    }

    pub fn set_raw_mode(&mut self, mode: RawMode) {
        if let Some(r) = self.raw.as_mut().filter(|r| !r.whole) {
            r.mode = mode;
        }
    }

    /// "Open in browser" on card `i`: warn first, then export (REQ-RDR-32).
    pub fn open_in_browser(&mut self, i: usize) -> Effect {
        let sh = shared();
        if sh.borrow().export.needs_warning() {
            self.export_warning = Some(i);
            return Effect::Redraw;
        }
        self.export(i)
    }

    pub fn accept_export_warning(&mut self, accept: bool) -> Effect {
        let Some(i) = self.export_warning.take() else { return Effect::Redraw };
        if !accept {
            return Effect::Redraw;
        }
        shared().borrow_mut().export.accept_warning();
        self.export(i)
    }

    fn export(&mut self, i: usize) -> Effect {
        let Some(b) = self.cards.get(i).and_then(|c| c.body.as_ref()) else { return Effect::None };
        let Some(html) = b.sanitized().map(|s| s.html.clone()) else { return Effect::None };
        let cids = b.cids().clone();
        match shared().borrow_mut().export.export(&html, &cids) {
            Ok(p) => {
                let url = format!("file://{}", p.display());
                self.last_export = Some(p);
                Effect::OpenUrl(url)
            }
            Err(_) => Effect::Redraw,
        }
    }
}
