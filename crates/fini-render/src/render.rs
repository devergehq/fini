//! The HTML renderer behind a Fini API: Blitz, chosen by the S1 spike
//! (docs/spikes/html-rendering.md), drawing into an RGBA bitmap that the GPUI
//! reader paints as an image. Because the email is pixels in GPUI's own scene,
//! overlays draw above it and every key goes to GPUI (REQ-RDR-06, REQ-RDR-07).
//!
//! Blitz documents are not `Send`, so each open message lives on its own
//! render thread ([`RenderSession`]) and is driven over a channel. The first
//! layout must finish within [`RENDER_DEADLINE`] or the caller falls back to
//! the simplified renderer (REQ-RDR-08).

use crate::net::LocalNet;
use crate::pictures::Place;
use crate::select::{Rect, SelectBy, TextIndex};
use blitz_dom::{BaseDocument, CopyStyleGetters, DocumentConfig, NodeId, Point, UserAgentStylesheet};
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use html5ever::{local_name, ns, LocalName, QualName};
use std::ops::Range;
use std::sync::mpsc;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use style::computed_values::position::T as Position;

/// A render slower than this falls back to the simplified view (REQ-RDR-08).
pub const RENDER_DEADLINE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Light,
    Dark,
}

/// Everything a renderer needs. The HTML is already sanitised.
#[derive(Clone)]
pub struct RenderRequest {
    pub html: String,
    /// Layout width in logical px.
    pub width: u32,
    /// Device scale (2.0 on Retina).
    pub scale: f32,
    pub scheme: Scheme,
    /// Fini's own CSS placed before the message's (theme colours for dark mode).
    pub theme_css: Option<String>,
    /// The reader stylesheet (REQ-RDR-34, D166): only for mail that ships no
    /// styles of its own, placed after Fini's base rules and before the
    /// message, so the message's inline styles still win.
    pub reader_css: Option<String>,
    pub net: Arc<LocalNet>,
}

/// The theme colours the reader stylesheet draws with (REQ-RDR-34): CSS
/// colours for the light and the dark scheme. The app passes its own theme's
/// `text.primary` and link accent; the defaults are Fini Blue's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderInk {
    pub text_light: String,
    pub text_dark: String,
    pub link_light: String,
    pub link_dark: String,
}

impl Default for ReaderInk {
    fn default() -> Self {
        Self { text_light: "#1d1d1f".into(), text_dark: "#f2f2f4".into(), link_light: "#1f5fd6".into(), link_dark: "#7ea6f8".into() }
    }
}

/// The reader stylesheet laid under mail that ships no styles (REQ-RDR-34,
/// D166), as Apple Mail does: the system font at 14 px with a 1.5 line
/// height, 16 px of body padding, theme text and link colours for `scheme`,
/// and images no wider than the column.
pub fn reader_css(ink: &ReaderInk, scheme: Scheme) -> String {
    let (text, link) = match scheme {
        Scheme::Light => (&ink.text_light, &ink.link_light),
        Scheme::Dark => (&ink.text_dark, &ink.link_dark),
    };
    format!(
        "html{{font-family:-apple-system,system-ui,\"Helvetica Neue\",Helvetica,Arial,sans-serif;font-size:14px;line-height:1.5;color:{text}}}\
body{{margin:0;padding:16px}}\
a{{color:{link}}}\
img{{max-width:100%;height:auto}}\
pre,code,kbd,samp,tt{{font-family:ui-monospace,\"SF Mono\",Menlo,monospace;font-size:13px}}"
    )
}

/// Premultiplied RGBA8 pixels.
#[derive(Debug, Clone)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Bitmap {
    /// Pixel at device coordinates.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }
}

/// A link found by hit-testing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkHit {
    pub href: String,
    pub text: String,
}

/// What lies under a point of the body, for the cursor (REQ-RDR-36): a
/// link (pointing hand), text (I-beam) or neither (arrow).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hover {
    Link,
    Text,
    #[default]
    Empty,
}

/// A selection in a body (REQ-RDR-37): a range of its visible text and the
/// rectangles that text is drawn in, in logical px.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Selected {
    pub range: Range<usize>,
    pub rects: Vec<Rect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    Failed(String),
    TimedOut,
}

/// A laid-out message that can paint, hit-test links and give its text.
pub trait RenderedBody: Send {
    /// Content height in logical px: the card is sized to it, so there is no inner scroll.
    fn height(&self) -> f32;
    /// The size in device px the whole body paints at.
    fn painted_size(&self) -> (u32, u32);
    /// Paint `rows` rows of device px from row `y0`, the full width. What is
    /// long is painted in pieces of a screen or so ([`PAINT_ROWS`]).
    fn paint_rows(&mut self, y0: u32, rows: u32) -> Result<Bitmap, RenderError>;
    /// Paint the logical rectangle starting at `y` with height `h` as one
    /// bitmap, for a body known to be short.
    fn paint(&mut self, y: f32, h: f32) -> Result<Bitmap, RenderError>;
    /// The link under a logical point, if any: its href and visible text.
    fn link_at(&mut self, x: f32, y: f32) -> Option<LinkHit>;
    /// What is under a logical point, from one hit test and no layout
    /// (REQ-RDR-36). Engines that cannot tell text apart say link or empty.
    fn hover_at(&mut self, x: f32, y: f32) -> Hover {
        if self.link_at(x, y).is_some() {
            Hover::Link
        } else {
            Hover::Empty
        }
    }
    /// Lay the body out again at a new width in logical px, in place: no
    /// resource is asked for again. False if this body cannot, and the caller
    /// must render it afresh.
    fn resize(&mut self, _width: u32) -> bool {
        false
    }
    /// Lay the body out with the resources that landed in it since
    /// ([`crate::net::LocalNet::expect`]), within `deadline`. The place in
    /// logical px where the text that was at `line` is now.
    fn settle(&mut self, line: f32, _deadline: Duration) -> Result<f32, RenderError> {
        Ok(line)
    }
    /// The width in logical px the body is laid out at: the requested width,
    /// or wider when the email's own content is wider than that (a fixed
    /// 600 px table in a narrower column). The view then draws it shrunk to
    /// fit, as Apple Mail does, or, in a column too narrow for mail, at full
    /// size in a sideways scroll (REQ-RDR-35).
    fn layout_width(&self) -> Option<u32> {
        None
    }
    /// Body text in document order (accessibility, REQ-RDR-28).
    fn text(&mut self) -> String;
    /// The text a press at `from` dragged to `to` selects, in logical px
    /// (REQ-RDR-37); None when that is nothing. No layout or paint. Engines
    /// that cannot tell where text is select nothing.
    fn select(&mut self, _by: SelectBy, _from: (f32, f32), _to: (f32, f32)) -> Option<Selected> {
        None
    }
    /// All the visible text.
    fn select_all(&mut self) -> Option<Selected> {
        None
    }
    /// A range selected before, where it is drawn now: a new width moves the
    /// lines but not the text.
    fn select_range(&mut self, _range: Range<usize>) -> Option<Selected> {
        None
    }
    /// The plain text of a selected range, hidden text left out.
    fn copy(&mut self, _range: Range<usize>) -> String {
        String::new()
    }
    /// The text a reader can see, as it is laid out: what the ranges of
    /// [`Selected`] and [`RenderedBody::places`] are places in.
    fn visible_text(&mut self) -> String {
        String::new()
    }
    /// Where those of `ranges` are drawn that have a line between `y0` and
    /// `y1` logical px, each with its number. `ranges` are in order and do not
    /// overlap. No layout or paint.
    fn places(&mut self, _ranges: Arc<[Range<usize>]>, _y0: f32, _y1: f32) -> Vec<(usize, crate::select::Rect)> {
        vec![]
    }
}

/// A rendering engine.
pub trait HtmlEngine: Send + Sync {
    fn render(&self, req: RenderRequest, deadline: Duration) -> Result<Box<dyn RenderedBody>, RenderError>;
}

/// The stack of a render thread. Style, layout and paint call themselves for
/// each level of nesting; at [`crate::nesting::MOST`] a debug build needs 2 MB.
const STACK: usize = 16 << 20;

/// Blitz on the CPU rasteriser (vello_cpu).
#[derive(Debug, Default, Clone, Copy)]
pub struct BlitzEngine;

enum Cmd {
    /// First row and number of rows, in device px.
    Paint(u32, u32, mpsc::Sender<Result<Bitmap, RenderError>>),
    Link(f32, f32, mpsc::Sender<Option<LinkHit>>),
    Hover(f32, f32, mpsc::Sender<Hover>),
    Text(mpsc::Sender<String>),
    Resize(u32, mpsc::Sender<(f32, u32)>),
    /// The new height and width, and where the text at a line is now.
    Settle(f32, mpsc::Sender<Result<(f32, u32, f32), RenderError>>),
    Select(Pick, mpsc::Sender<Option<Selected>>),
    Copy(Range<usize>, mpsc::Sender<String>),
    Visible(mpsc::Sender<String>),
    Places(Arc<[Range<usize>]>, f32, f32, mpsc::Sender<Vec<(usize, crate::select::Rect)>>),
}

/// What to select.
enum Pick {
    Points(SelectBy, (f32, f32), (f32, f32)),
    All,
    Range(Range<usize>),
}

/// A message open in Blitz, owned by its render thread.
pub struct RenderSession {
    tx: mpsc::Sender<Cmd>,
    height: f32,
    layout_width: u32,
    scale: f32,
}

impl HtmlEngine for BlitzEngine {
    fn render(&self, req: RenderRequest, deadline: Duration) -> Result<Box<dyn RenderedBody>, RenderError> {
        let scale = req.scale;
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(f32, u32), RenderError>>();
        let (tx, rx) = mpsc::channel::<Cmd>();
        std::thread::Builder::new()
            .name("fini-render".into())
            .stack_size(STACK)
            .spawn(move || run(req, ready_tx, rx))
            .map_err(|e| RenderError::Failed(e.to_string()))?;
        match ready_rx.recv_timeout(deadline) {
            Ok(Ok((height, layout_width))) => Ok(Box::new(RenderSession { tx, height, layout_width, scale })),
            Ok(Err(e)) => Err(e),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(RenderError::TimedOut),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(RenderError::Failed("render thread ended".into())),
        }
    }
}

fn document_html(req: &RenderRequest) -> String {
    let mut s = String::from("<!DOCTYPE html><html><head><meta charset=\"utf-8\">");
    if let Some(css) = &req.theme_css {
        s.push_str("<style>");
        s.push_str(css);
        s.push_str("</style>");
    }
    s.push_str("<style>body{margin:8px;overflow-wrap:anywhere}</style>");
    if let Some(css) = &req.reader_css {
        s.push_str("<style>");
        s.push_str(css);
        s.push_str("</style>");
    }
    s.push_str("</head><body>");
    s.push_str(&crate::nesting::limited(&req.html));
    s.push_str("</body></html>");
    s
}

fn viewport(width: u32, scale: f32, scheme: Scheme) -> Viewport {
    Viewport::new(
        (width as f32 * scale) as u32,
        (600.0 * scale) as u32,
        scale,
        match scheme {
            Scheme::Light => ColorScheme::Light,
            Scheme::Dark => ColorScheme::Dark,
        },
    )
}

/// On an `<img>` whose picture is still to come: its shape, as the message
/// gives it. The mail's own HTML cannot have it.
const SHAPE: &str = "fini-shape";

/// On an `<img>` whose picture did not come.
const MISSING: &str = "fini-missing";

/// A picture that did not come is an empty box of its size, or a small one
/// where the message gives none, not a hole in the mail.
const MISSING_BOX: &str = "img[fini-missing]{outline:1px solid rgba(128,128,128,.55);outline-offset:-1px}img[fini-missing=unsized]{min-width:24px;min-height:24px}";

fn named(attribute: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(attribute))
}

/// An `<img>` whose picture was not here when it was laid out.
struct Room {
    id: NodeId,
    src: String,
    /// Width by height, where the message gives both.
    size: Option<(f32, f32)>,
}

impl Room {
    fn mark_missing(&self, doc: &mut BaseDocument) {
        // Spacers and rules a few px thin are nothing to miss.
        let kind = match self.size {
            Some((w, h)) if w.min(h) < 8.0 => return,
            Some(_) => "sized",
            None => "unsized",
        };
        doc.mutate().set_attribute(self.id, named(MISSING), kind);
    }
}

/// Keep the room of pictures still to come: those with a `width` and a
/// `height` take the shape these give even where the message says
/// `height:auto`, as browsers do.
fn keep_room(doc: &mut BaseDocument, net: &LocalNet) -> Vec<Room> {
    let mut found = vec![];
    let mut next = vec![doc.root_element().id];
    while let Some(n) = next.pop().and_then(|id| doc.get_node(id)) {
        next.extend(n.children.iter().copied());
        if !n.data.is_element_with_tag_name(&local_name!("img")) {
            continue;
        }
        let px = |a: Option<&str>| a.and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok()).filter(|v| *v >= 1.0 && v.is_finite());
        let Some(src) = n.attr(local_name!("src")).filter(|s| matches!(net.place(s), Some(Place::Coming | Place::Missing))) else { continue };
        found.push(Room { id: n.id, src: src.to_string(), size: px(n.attr(local_name!("width"))).zip(px(n.attr(local_name!("height")))) });
    }
    if found.is_empty() {
        return vec![];
    }
    let shape = |r: &Room| r.size.map(|(w, h)| format!("{w}/{h}"));
    let shapes: std::collections::BTreeSet<String> = found.iter().filter_map(shape).collect();
    let css: String = shapes.iter().map(|s| format!("img[{SHAPE}=\"{s}\"]{{aspect-ratio:{s}}}")).collect();
    doc.add_user_agent_stylesheet(UserAgentStylesheet::parse(&(css + MISSING_BOX)));
    for r in &found {
        if let Some(s) = shape(r) {
            doc.mutate().set_attribute(r.id, named(SHAPE), &s);
        }
    }
    found.retain(|r| {
        let missing = matches!(net.place(&r.src), Some(Place::Missing));
        if missing {
            r.mark_missing(doc);
        }
        !missing
    });
    found
}

/// The element with text of its own that starts nearest to `line`: what a
/// person reads there.
fn nearest_text(doc: &BaseDocument, line: f32) -> Option<(NodeId, f32)> {
    let mut best: Option<(NodeId, f32)> = None;
    let mut next = vec![doc.root_element().id];
    while let Some(n) = next.pop().and_then(|id| doc.get_node(id)) {
        next.extend(n.children.iter().copied());
        let reads = n.is_element() && n.final_layout().size.height > 0.0 && n.children.iter().filter_map(|c| doc.get_node(*c)).any(|c| c.text_data().is_some_and(|t| !t.content.trim().is_empty()));
        if reads {
            let y = n.absolute_position(0.0, 0.0).y;
            if best.is_none_or(|(_, b)| (y - line).abs() < (b - line).abs()) {
                best = Some((n.id, y));
            }
        }
    }
    best
}

/// The laid-out content's right and bottom edges in logical px: the root's
/// box, or further where an element overflows it (a fixed-width table in a
/// narrower column, or content past an `html{height:100%}` root, which the
/// root's own overflow rect does not report for nested tables). Blitz lays
/// out in CSS px (the viewport's scale applies only when painting), so this
/// is never divided by the scale.
fn content_extent(doc: &blitz_dom::BaseDocument) -> (f32, f32) {
    let root = doc.root_element();
    let (mut right, mut bottom) = (root.final_layout().size.width, root.final_layout().size.height);
    // The content's left inset (the body margin), mirrored on the right, so
    // a page laid out at this width keeps its margins and a `width:100%`
    // wrapper is as wide as the fixed table inside it.
    let mut left = f32::MAX;
    let mut stack = vec![root.id];
    while let Some(id) = stack.pop() {
        let Some(n) = doc.get_node(id) else { continue };
        if n.is_element() {
            let size = n.final_layout().size;
            if size.width > 0.0 && size.height > 0.0 {
                let p = n.absolute_position(0.0, 0.0);
                if id != root.id {
                    left = left.min(p.x.max(0.0));
                }
                right = right.max(p.x + size.width);
                bottom = bottom.max(p.y + size.height);
            }
        }
        stack.extend(n.children.iter().copied());
    }
    let inset = if left == f32::MAX { 0.0 } else { left };
    let content_right = if right > root.final_layout().size.width { right + inset } else { right };
    (content_right.max(0.0), bottom.max(0.0))
}

/// The laid-out content height in logical px: the card is never cut short.
fn content_height(doc: &blitz_dom::BaseDocument) -> f32 {
    content_extent(doc).1
}

/// Rows of device px painted at a time: about a screen, so that a long email
/// is never one picture.
pub const PAINT_ROWS: u32 = 1024;

/// An email has no window for a background to stay fixed to: it lies on its
/// own box. The engine's own sheet, so nothing in the message overrides it.
static NO_WINDOW: LazyLock<UserAgentStylesheet> =
    LazyLock::new(|| UserAgentStylesheet::parse("*,*::before,*::after{background-attachment:scroll!important}"));

/// The boxes placed against the window, `position: fixed`. An email has no
/// window of its own: they stay where they are laid out, once. Each with the
/// place it was laid out at.
fn fixed_boxes(doc: &BaseDocument) -> Vec<(NodeId, f32)> {
    let mut out = vec![];
    let mut next = vec![doc.root_element().id];
    while let Some(n) = next.pop().and_then(|id| doc.get_node(id)) {
        let fixed = n.primary_styles().is_some_and(|s| s.clone_position() == Position::Fixed);
        if fixed && n.containing_block().and_then(|id| doc.get_node(id)).is_some_and(|c| c.id == doc.root_element().id) {
            out.push((n.id, n.final_layout().location.y));
        }
        next.extend(n.children.iter().copied());
    }
    out
}

/// Scroll the document to `y` for a paint, or back to 0 after it. Fixed boxes
/// scroll with the rest, each time from where they were laid out, so that they
/// are back exactly there at 0.
fn scroll_to(doc: &mut BaseDocument, fixed: &[(NodeId, f32)], y: f64) {
    doc.set_viewport_scroll(Point { x: 0.0, y });
    for (id, laid) in fixed {
        if let Some(n) = doc.get_node_mut(*id) {
            n.final_layout_mut().location.y = (*laid as f64 - y) as f32;
        }
    }
}

/// The widest an overflowing email is laid out before it is shrunk to fit.
pub const MAX_LAYOUT_WIDTH: u32 = 1200;

/// Lay the document out at `width`; if its content overflows that (a fixed
/// width table in a narrow column), lay it out again at the content's own
/// width, up to [`MAX_LAYOUT_WIDTH`]. Returns the width used.
fn fit(doc: &mut blitz_dom::BaseDocument, width: u32, scale: f32, scheme: Scheme) -> u32 {
    doc.set_viewport(viewport(width, scale, scheme));
    doc.resolve_at_time_origin();
    let content = content_extent(doc).0.ceil() as u32;
    if content > width && width < MAX_LAYOUT_WIDTH {
        let w = content.min(MAX_LAYOUT_WIDTH);
        doc.set_viewport(viewport(w, scale, scheme));
        doc.resolve_at_time_origin();
        return w;
    }
    width
}

fn run(req: RenderRequest, ready: mpsc::Sender<Result<(f32, u32), RenderError>>, rx: mpsc::Receiver<Cmd>) {
    let scale = req.scale;
    let width = req.width;
    let html = document_html(&req);
    let mut asked = width;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let cfg = DocumentConfig {
            viewport: Some(viewport(width, scale, req.scheme)),
            net_provider: Some(req.net.clone()),
            ua_stylesheets: vec![UserAgentStylesheet::default_sheet(), NO_WINDOW.clone()],
            font_ctx: Some(crate::fonts::copy()),
            ..Default::default()
        };
        let mut doc = HtmlDocument::from_html(&html, cfg).into_inner();
        let room = keep_room(&mut doc, &req.net);
        doc.resolve_at_time_origin();
        // Resources answered during parsing are applied on the next pass.
        doc.resolve_at_time_origin();
        (doc, room)
    }));
    let (mut doc, mut room) = match result {
        Ok(d) => d,
        Err(_) => {
            let _ = ready.send(Err(RenderError::Failed("renderer panicked".into())));
            return;
        }
    };
    let mut width = fit(&mut doc, width, scale, req.scheme);
    if ready.send(Ok((content_height(&doc), width))).is_err() {
        return;
    }
    // Read once per layout, and only when something is selected: opening,
    // scrolling and hovering never pay for it.
    let mut index: Option<TextIndex> = None;
    let mut fixed: Option<Vec<(NodeId, f32)>> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Select(pick, reply) => {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let ix = index.get_or_insert_with(|| TextIndex::build(&doc, width as f32, content_height(&doc)));
                    let range = match pick {
                        Pick::Points(by, from, to) => ix.select(&doc, by, from, to),
                        Pick::All => ix.all(),
                        Pick::Range(r) => ix.has(&r).then_some(r),
                    }?;
                    Some(Selected { rects: ix.rects(&doc, range.clone()), range })
                }));
                let _ = reply.send(r.unwrap_or_default());
            }
            Cmd::Copy(range, reply) => {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    index.get_or_insert_with(|| TextIndex::build(&doc, width as f32, content_height(&doc))).copy(range)
                }));
                let _ = reply.send(r.unwrap_or_default());
            }
            Cmd::Visible(reply) => {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    index.get_or_insert_with(|| TextIndex::build(&doc, width as f32, content_height(&doc))).text().to_string()
                }));
                let _ = reply.send(r.unwrap_or_default());
            }
            Cmd::Places(ranges, y0, y1, reply) => {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    index.get_or_insert_with(|| TextIndex::build(&doc, width as f32, content_height(&doc))).places(&doc, &ranges, y0, y1)
                }));
                let _ = reply.send(r.unwrap_or_default());
            }
            Cmd::Paint(yoff, ph, reply) => {
                let pw = (width as f32 * scale).ceil() as u32;
                // Scrolled to the first row while it paints, and back: hit
                // tests and text positions are measured from the top.
                let boxes = fixed.get_or_insert_with(|| fixed_boxes(&doc));
                scroll_to(&mut doc, boxes, yoff as f64 / scale as f64);
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    anyrender::render_to_buffer::<anyrender_vello_cpu::VelloCpuImageRenderer, _>(
                        |s| blitz_paint::paint_scene(s, &mut doc, scale as f64, pw, ph, 0, 0),
                        pw,
                        ph,
                    )
                }))
                .map(|rgba| Bitmap { width: pw, height: ph, rgba })
                .map_err(|_| RenderError::Failed("paint panicked".into()));
                scroll_to(&mut doc, boxes, 0.0);
                let _ = reply.send(r);
            }
            Cmd::Link(x, y, reply) => {
                let mut found = None;
                // Hit-testing is in CSS px, the same logical px the view draws in.
                if let Some(hit) = doc.hit(x, y) {
                    let mut id = Some(hit.node_id);
                    while let Some(n) = id.and_then(|i| doc.get_node(i)) {
                        if n.data.is_element_with_tag_name(&local_name!("a")) {
                            if let Some(href) = n.attr(local_name!("href")) {
                                let mut text = String::new();
                                text_in_order(&doc, n.id, &mut text);
                                found = Some(LinkHit { href: href.to_string(), text: text.trim().to_string() });
                            }
                            break;
                        }
                        id = n.parent;
                    }
                }
                let _ = reply.send(found);
            }
            Cmd::Hover(x, y, reply) => {
                // The same hit test as a click, without collecting link text.
                let mut found = Hover::Empty;
                if let Some(hit) = doc.hit(x, y) {
                    let mut id = Some(hit.node_id);
                    while let Some(n) = id.and_then(|i| doc.get_node(i)) {
                        if n.data.is_element_with_tag_name(&local_name!("a")) && n.attr(local_name!("href")).is_some() {
                            found = Hover::Link;
                            break;
                        }
                        id = n.parent;
                    }
                    if found == Hover::Empty && hit.is_text {
                        found = Hover::Text;
                    }
                }
                let _ = reply.send(found);
            }
            Cmd::Settle(line, reply) => {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let at = nearest_text(&doc, line);
                    // A picture that is here has its own shape. One that did
                    // not come leaves its room as it is.
                    room.retain(|r| match req.net.place(&r.src) {
                        Some(Place::Coming) => true,
                        Some(Place::Here) => {
                            doc.mutate().clear_attribute(r.id, named(SHAPE));
                            false
                        }
                        _ => {
                            r.mark_missing(&mut doc);
                            false
                        }
                    });
                    if width == asked {
                        doc.resolve_at_time_origin();
                    }
                    if width != asked || content_extent(&doc).0.ceil() as u32 > width {
                        width = fit(&mut doc, asked, scale, req.scheme);
                    }
                    let now = at.and_then(|(id, was)| Some(line + doc.get_node(id)?.absolute_position(0.0, 0.0).y - was));
                    (content_height(&doc), width, now.unwrap_or(line))
                }));
                index = None;
                fixed = None;
                let _ = reply.send(r.map_err(|_| RenderError::Failed("renderer panicked".into())));
            }
            Cmd::Resize(w, reply) => {
                asked = w;
                width = fit(&mut doc, w, scale, req.scheme);
                index = None;
                fixed = None;
                let _ = reply.send((content_height(&doc), width));
            }
            Cmd::Text(reply) => {
                let mut out = String::new();
                text_in_order(&doc, doc.root_element().id, &mut out);
                let _ = reply.send(out.split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
    }
}

impl RenderedBody for RenderSession {
    fn height(&self) -> f32 {
        self.height
    }

    fn layout_width(&self) -> Option<u32> {
        Some(self.layout_width)
    }

    fn painted_size(&self) -> (u32, u32) {
        ((self.layout_width as f32 * self.scale).ceil() as u32, (self.height * self.scale).ceil().max(1.0) as u32)
    }

    fn paint_rows(&mut self, y0: u32, rows: u32) -> Result<Bitmap, RenderError> {
        let mut out: Option<Bitmap> = None;
        let end = y0.saturating_add(rows.max(1));
        for y in (y0..end).step_by(PAINT_ROWS as usize) {
            let (tx, rx) = mpsc::channel();
            self.tx.send(Cmd::Paint(y, PAINT_ROWS.min(end - y), tx)).map_err(|_| RenderError::Failed("render thread gone".into()))?;
            let piece = rx.recv().map_err(|_| RenderError::Failed("render thread gone".into()))??;
            match &mut out {
                Some(b) => {
                    b.height += piece.height;
                    b.rgba.extend_from_slice(&piece.rgba);
                }
                None => out = Some(piece),
            }
        }
        out.ok_or_else(|| RenderError::Failed("nothing to paint".into()))
    }

    fn paint(&mut self, y: f32, h: f32) -> Result<Bitmap, RenderError> {
        self.paint_rows((y * self.scale).round().max(0.0) as u32, (h * self.scale).ceil().max(1.0) as u32)
    }

    fn link_at(&mut self, x: f32, y: f32) -> Option<LinkHit> {
        let (tx, rx) = mpsc::channel();
        self.tx.send(Cmd::Link(x, y, tx)).ok()?;
        rx.recv().ok()?
    }

    fn hover_at(&mut self, x: f32, y: f32) -> Hover {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Cmd::Hover(x, y, tx)).is_err() {
            return Hover::Empty;
        }
        rx.recv().unwrap_or_default()
    }

    fn resize(&mut self, width: u32) -> bool {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Cmd::Resize(width, tx)).is_err() {
            return false;
        }
        match rx.recv() {
            Ok((h, w)) => {
                self.height = h;
                self.layout_width = w;
                true
            }
            Err(_) => false,
        }
    }

    fn settle(&mut self, line: f32, deadline: Duration) -> Result<f32, RenderError> {
        let (tx, rx) = mpsc::channel();
        self.tx.send(Cmd::Settle(line, tx)).map_err(|_| RenderError::Failed("render thread gone".into()))?;
        let (h, w, now) = rx.recv_timeout(deadline).map_err(|_| RenderError::TimedOut)??;
        self.height = h;
        self.layout_width = w;
        Ok(now)
    }

    fn text(&mut self) -> String {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Cmd::Text(tx)).is_err() {
            return String::new();
        }
        rx.recv().unwrap_or_default()
    }

    fn select(&mut self, by: SelectBy, from: (f32, f32), to: (f32, f32)) -> Option<Selected> {
        self.pick(Pick::Points(by, from, to))
    }

    fn select_all(&mut self) -> Option<Selected> {
        self.pick(Pick::All)
    }

    fn select_range(&mut self, range: Range<usize>) -> Option<Selected> {
        self.pick(Pick::Range(range))
    }

    fn copy(&mut self, range: Range<usize>) -> String {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Cmd::Copy(range, tx)).is_err() {
            return String::new();
        }
        rx.recv().unwrap_or_default()
    }

    fn visible_text(&mut self) -> String {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Cmd::Visible(tx)).is_err() {
            return String::new();
        }
        rx.recv().unwrap_or_default()
    }

    fn places(&mut self, ranges: Arc<[Range<usize>]>, y0: f32, y1: f32) -> Vec<(usize, crate::select::Rect)> {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Cmd::Places(ranges, y0, y1, tx)).is_err() {
            return vec![];
        }
        rx.recv().unwrap_or_default()
    }
}

impl RenderSession {
    fn pick(&self, p: Pick) -> Option<Selected> {
        let (tx, rx) = mpsc::channel();
        self.tx.send(Cmd::Select(p, tx)).ok()?;
        rx.recv().ok()?
    }
}

/// Text nodes in document order, skipping `style`, `script` and `head`.
fn text_in_order(doc: &blitz_dom::BaseDocument, id: blitz_dom::NodeId, out: &mut String) {
    let Some(n) = doc.get_node(id) else { return };
    if n.data.is_element_with_tag_name(&local_name!("style"))
        || n.data.is_element_with_tag_name(&local_name!("script"))
        || n.data.is_element_with_tag_name(&local_name!("head"))
    {
        return;
    }
    if let Some(t) = n.text_data() {
        out.push_str(&t.content);
        out.push(' ');
    }
    for c in n.children.iter() {
        text_in_order(doc, *c, out);
    }
}
