//! Text selection over a laid-out Blitz document (REQ-RDR-37, D184).
//!
//! The body is drawn as a bitmap, so selection works on Blitz's own text
//! layout, the one the bitmap was painted from. [`TextIndex`] is one pass over
//! that layout: the visible text in reading order as one string, and where each
//! line of it is drawn. Selecting maps two points to a byte range of the
//! string; the range gives back rectangles to tint and text to copy. Nothing
//! here lays out, paints or asks for a resource.
//!
//! Text a reader cannot see is never in the string, so it can be neither
//! selected nor copied: `display:none`, `visibility:hidden`, zero opacity,
//! transparent, tiny or clipped-away text (tracking preheaders), and text the
//! colour of its background.

use blitz_traits::shell::ColorScheme;
use blitz_dom::{BaseDocument, CopyStyleGetters, Node, NodeId};
use html5ever::{local_name, LocalName};
use parley::{Affinity, Cursor, Selection};
use std::collections::HashMap;
use std::ops::Range;
use style::computed_values::visibility::T as Visibility;
use style::color::ColorSpace;
use style::values::computed::{Image, Overflow};
use style::computed_values::position::T as Position;

/// How much one press selects: a drag from one click, words from a double
/// click, paragraphs from a triple click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectBy {
    Char,
    Word,
    Paragraph,
}

/// A rectangle in logical px of the laid-out body.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    fn intersect(self, o: Rect) -> Rect {
        Rect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }

    fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    fn area(self) -> f32 {
        (self.x1 - self.x0) * (self.y1 - self.y0)
    }
}

/// Smaller than this (CSS px) nobody reads it: a preheader's `font-size:1px`.
const MIN_FONT_PX: f32 = 3.0;
/// At or below this opacity text is invisible.
const MIN_ALPHA: f32 = 0.05;

/// Text within this of its background on each channel (0 to 1) cannot be read.
const SAME_COLOUR: f32 = 0.02;

/// A run of visible text of one inline root, in reading order.
#[derive(Debug, Clone)]
struct Seg {
    root: usize,
    /// Where it starts in [`TextIndex::text`]; as long as `local`.
    at: usize,
    /// Its bytes in the root's own layout text.
    local: Range<usize>,
}

/// A block of text Blitz laid out in one piece (an inline root).
#[derive(Debug, Clone, Copy)]
struct Root {
    node: NodeId,
    /// Origin of its text in the body, CSS px.
    x: f32,
    y: f32,
    clip: Rect,
    /// Its runs lie within `first..end` of [`TextIndex::segs`].
    first: usize,
    end: usize,
}

/// One drawn line holding visible text.
#[derive(Debug, Clone)]
struct Line {
    root: usize,
    rect: Rect,
    /// The visible text on it, in [`TextIndex::text`].
    range: Range<usize>,
}

/// The visible text of a laid-out body and where it is drawn.
#[derive(Debug, Clone, Default)]
pub struct TextIndex {
    text: String,
    segs: Vec<Seg>,
    roots: Vec<Root>,
    lines: Vec<Line>,
    /// The lines under each box, as a range of `lines`.
    under: HashMap<NodeId, (usize, usize)>,
    /// Where a paragraph ends: the offsets of the separators between blocks and cells.
    breaks: Vec<usize>,
}

/// What goes between the text already written and the next.
#[derive(Clone, Copy, PartialEq)]
enum Gap {
    None,
    /// Cells of one table row.
    Tabs(usize),
    Lines(usize),
}

#[derive(Default)]
struct Row {
    row: Option<NodeId>,
    has_text: bool,
}

struct Build<'a> {
    doc: &'a BaseDocument,
    ix: TextIndex,
    gap: Gap,
    /// Open tables, innermost last.
    tables: Vec<Row>,
    /// Whether a text style's own node is visible, by node.
    seen: HashMap<NodeId, bool>,
    /// The message is drawn in the light scheme, on white.
    white: bool,
}

fn is(n: &Node, name: LocalName) -> bool {
    n.data.is_element_with_tag_name(&name)
}

impl Build<'_> {
    /// A block starts or ends here: at least `n` line breaks. Between two
    /// cells of a row the tab stays.
    fn block(&mut self, n: usize) {
        self.gap = match self.gap {
            Gap::Tabs(k) => Gap::Tabs(k),
            Gap::Lines(m) => Gap::Lines(m.max(n)),
            Gap::None => Gap::Lines(n),
        };
    }

    fn push(&mut self, root: usize, local: Range<usize>, s: &str) {
        if !self.ix.text.is_empty() {
            let (c, n) = match self.gap {
                Gap::None => ("", 0),
                Gap::Tabs(k) => ("\t", k),
                Gap::Lines(k) => ("\n", k),
            };
            if n > 0 {
                self.ix.breaks.push(self.ix.text.len());
                (0..n).for_each(|_| self.ix.text.push_str(c));
            }
        }
        self.gap = Gap::None;
        self.ix.segs.push(Seg { root, at: self.ix.text.len(), local });
        self.ix.text.push_str(s);
    }

    /// Whether text styled by node `id` can be seen: its own style and its
    /// inline ancestors' up to the block `root` (which `visit` has checked).
    fn sees(&mut self, id: NodeId, root: NodeId) -> bool {
        if let Some(v) = self.seen.get(&id) {
            return *v;
        }
        let mut ok = true;
        let mut at = Some(id);
        let mut own = true;
        while let Some(n) = at.and_then(|i| self.doc.get_node(i)) {
            if let Some(s) = n.primary_styles() {
                if own {
                    own = false;
                    ok &= s.clone_visibility() == Visibility::Visible;
                    ok &= s.slow_clone_font_size().used_size().px() >= MIN_FONT_PX;
                    ok &= s.clone_color().alpha > MIN_ALPHA;
                }
                ok &= s.clone_opacity() > MIN_ALPHA;
            }
            // Fini's own "…" quote control is not the sender's text.
            ok &= !(is(n, local_name!("a")) && n.attr(local_name!("href")).is_some_and(|h| h == crate::sanitize::EXPAND_QUOTES_HREF));
            if !ok || n.id == root {
                break;
            }
            at = n.parent;
        }
        ok = ok && !self.blends(id);
        self.seen.insert(id, ok);
        ok
    }

    /// Whether text styled by `id` is the colour of what is painted behind it.
    /// Only where that is certain: up to the nearest solid background, with no
    /// picture and nothing positioned over something else on the way.
    fn blends(&self, id: NodeId) -> bool {
        let mut at = Some(id);
        let mut ink = None;
        while let Some(n) = at.and_then(|i| self.doc.get_node(i)) {
            at = n.parent;
            let Some(s) = n.primary_styles() else { continue };
            let own = s.clone_color();
            let ink = *ink.get_or_insert_with(|| own.to_color_space(ColorSpace::Srgb).components);
            let b = s.get_background();
            if b.background_image.0.iter().any(|i| !matches!(i, Image::None)) || s.clone_position() != Position::Static {
                return false;
            }
            let back = b.background_color.resolve_to_absolute(&own);
            if back.alpha > MIN_ALPHA {
                let c = back.to_color_space(ColorSpace::Srgb).components;
                let near = |a: f32, b: f32| (a - b).abs() <= SAME_COLOUR;
                return back.alpha > 0.99 && near(ink.0, c.0) && near(ink.1, c.1) && near(ink.2, c.2);
            }
        }
        // Nothing painted behind it: a light message lies on a white card.
        self.white && ink.is_some_and(|i| i.0.min(i.1).min(i.2) >= 1.0 - SAME_COLOUR)
    }

    fn visit(&mut self, id: NodeId, clip: Rect) {
        let Some(n) = self.doc.get_node(id) else { return };
        if !n.is_element() && !n.is_anonymous() {
            return;
        }
        let mut clip = clip;
        if let Some(s) = n.primary_styles() {
            if s.clone_display().is_none() || s.clone_opacity() <= MIN_ALPHA {
                return;
            }
            let l = n.final_layout();
            if !n.is_anonymous() && (s.clone_overflow_x() != Overflow::Visible || s.clone_overflow_y() != Overflow::Visible) {
                let p = n.absolute_position(0.0, 0.0);
                clip = clip.intersect(Rect { x0: p.x, y0: p.y, x1: p.x + l.size.width, y1: p.y + l.size.height });
                if clip.is_empty() {
                    return;
                }
            }
        }
        let first = self.ix.lines.len();
        let table = is(n, local_name!("table"));
        let cell = is(n, local_name!("td")) || is(n, local_name!("th"));
        if table {
            self.tables.push(Row::default());
        }
        if cell {
            if let Some(r) = self.tables.last_mut() {
                if r.row != n.parent {
                    if r.has_text {
                        self.gap = Gap::Lines(1);
                    }
                    *r = Row { row: n.parent, has_text: false };
                } else if r.has_text {
                    // One tab per cell, so an empty cell in the middle of a
                    // row keeps the columns lined up.
                    self.gap = Gap::Tabs(if let Gap::Tabs(k) = self.gap { k + 1 } else { 1 });
                }
            }
        }
        let before = self.ix.text.len();
        if n.flags.is_inline_root() {
            self.inline_root(n, clip);
        } else {
            let kids: Vec<NodeId> = n.layout_children.borrow().as_ref().map(|c| c.iter().copied().collect()).unwrap_or_default();
            for k in kids {
                let gap = self.doc.get_node(k).map_or(1, spacing);
                self.block(gap);
                self.visit(k, clip);
                self.block(gap);
            }
        }
        let wrote = self.ix.text.len() > before;
        if cell && wrote {
            if let Some(r) = self.tables.last_mut() {
                r.has_text = true;
            }
        }
        if table {
            self.tables.pop();
            if wrote {
                self.gap = Gap::Lines(1);
            }
        }
        if self.ix.lines.len() > first {
            self.ix.under.insert(id, (first, self.ix.lines.len()));
        }
    }

    fn inline_root(&mut self, n: &Node, clip: Rect) {
        let Some(tl) = n.element_data().and_then(|e| e.inline_layout_data.as_ref()) else { return };
        let (p, l) = (n.absolute_position(0.0, 0.0), n.final_layout());
        let x = p.x + l.padding.left + l.border.left + tl.content_box_subpixel_offset.x;
        let y = p.y + l.padding.top + l.border.top + tl.content_box_subpixel_offset.y + tl.block_offset;
        let root = self.ix.roots.len();
        self.ix.roots.push(Root { node: n.id, x, y, clip, first: self.ix.segs.len(), end: 0 });
        let scale = tl.layout.scale();
        let boxes: Vec<(usize, NodeId)> = tl.boxes_in_document_order().collect();
        let mut next_box = 0;
        for line in tl.layout.lines() {
            let m = line.metrics();
            let x0 = x + (m.offset + m.inline_min_coord) / scale;
            let rect = Rect { x0, y0: y + m.block_min_coord / scale, x1: x0 + m.advance / scale, y1: y + m.block_max_coord / scale };
            let inside = rect.intersect(clip);
            // A line counts when some of its width and a good part of its
            // height is inside whatever clips it.
            let drawn = inside.x1 > inside.x0 && inside.y1 - inside.y0 >= 0.4 * (rect.y1 - rect.y0);
            let from = self.ix.text.len();
            let mut run: Option<Range<usize>> = None;
            let mut lead = None;
            // Right-to-left runs come in the order they are drawn; read them
            // in the order they are written.
            let mut clusters: Vec<_> = line.runs().flat_map(|r| r.clusters()).map(|c| (c.text_range(), c.style().brush.id)).collect();
            if !clusters.is_sorted_by_key(|c| c.0.start) {
                clusters.sort_by_key(|c| c.0.start);
            }
            for (r, style) in clusters {
                while next_box < boxes.len() && boxes[next_box].0 <= r.start {
                    self.flush(root, &tl.text, &mut run, &mut lead);
                    self.inline_box(boxes[next_box].1, clip);
                    next_box += 1;
                }
                if tl.is_inline_box_char(r.start) {
                    self.flush(root, &tl.text, &mut run, &mut lead);
                    continue;
                }
                // An empty line (a `<br>` alone) has no width but is a line break.
                let shown = (drawn || (m.advance == 0.0 && !clip.is_empty())) && self.sees(style, n.id);
                match (&mut run, shown) {
                    (Some(have), true) if have.end == r.start => have.end = r.end,
                    // The parts of a ligature share one range.
                    (Some(have), true) if have.end >= r.end => {}
                    (_, true) => {
                        self.flush(root, &tl.text, &mut run, &mut lead);
                        run = Some(r);
                    }
                    (_, false) => self.flush(root, &tl.text, &mut run, &mut lead),
                }
            }
            self.flush(root, &tl.text, &mut run, &mut lead);
            if let Some(start) = lead {
                debug_assert!(start >= from);
                if drawn {
                    self.ix.lines.push(Line { root, rect, range: start..self.ix.text.len() });
                }
            }
        }
        for b in &boxes[next_box..] {
            self.inline_box(b.1, clip);
        }
        self.ix.roots[root].end = self.ix.segs.len();
    }

    fn flush(&mut self, root: usize, text: &str, run: &mut Option<Range<usize>>, lead: &mut Option<usize>) {
        let Some(r) = run.take() else { return };
        let Some(s) = text.get(r.clone()) else { return };
        // The next line of the same block carries on the last run.
        let joins = self.gap == Gap::None && self.ix.segs.last().is_some_and(|l| l.root == root && l.local.end == r.start);
        if joins {
            lead.get_or_insert(self.ix.text.len());
            self.ix.text.push_str(s);
            if let Some(l) = self.ix.segs.last_mut() {
                l.local.end = r.end;
            }
        } else {
            self.push(root, r, s);
            lead.get_or_insert(self.ix.segs.last().map_or(0, |l| l.at));
        }
    }

    /// A box that sits in a line of text (an inline block, an image, a
    /// float). One of a single line reads on in the sentence; a taller one
    /// (columns made of inline blocks) starts its own.
    fn inline_box(&mut self, id: NodeId, clip: Rect) {
        let at = self.ix.lines.len();
        let (len, segs, breaks, gap) = (self.ix.text.len(), self.ix.segs.len(), self.ix.breaks.len(), self.gap);
        self.visit(id, clip);
        let ys = self.ix.lines[at..].iter().map(|l| l.rect.y0.round() as i32).collect::<std::collections::HashSet<_>>();
        if ys.len() > 1 {
            if gap == Gap::None && len > 0 {
                // Written without a break before it: put one in.
                self.ix.text.insert(len, '\n');
                self.ix.segs[segs..].iter_mut().for_each(|s| s.at += 1);
                self.ix.lines[at..].iter_mut().for_each(|l| l.range = l.range.start + 1..l.range.end + 1);
                self.ix.breaks[breaks..].iter_mut().for_each(|b| *b += 1);
                self.ix.breaks.insert(breaks, len);
            }
            self.block(1);
        } else if self.ix.text.len() > len {
            self.gap = Gap::None;
        }
    }
}

/// Line breaks around a block in copied text: a paragraph and a heading stand
/// apart by a blank line, as a browser copies them.
fn spacing(n: &Node) -> usize {
    let apart = [local_name!("p"), local_name!("h1"), local_name!("h2"), local_name!("h3"), local_name!("h4"), local_name!("h5"), local_name!("h6")];
    if apart.into_iter().any(|t| is(n, t)) { 2 } else { 1 }
}

impl TextIndex {
    /// Read the text out of a resolved document drawn `width` × `height` CSS px.
    pub fn build(doc: &BaseDocument, width: f32, height: f32) -> Self {
        let mut b = Build { doc, ix: TextIndex::default(), gap: Gap::None, tables: vec![], seen: HashMap::new(), white: doc.viewport().color_scheme == ColorScheme::Light };
        b.visit(doc.root_element().id, Rect { x0: 0.0, y0: 0.0, x1: width, y1: height });
        b.ix
    }

    /// All the visible text, as a range.
    pub fn all(&self) -> Option<Range<usize>> {
        (!self.text.trim().is_empty()).then_some(0..self.text.len())
    }

    /// Whether `r` is a range of this text.
    pub fn has(&self, r: &Range<usize>) -> bool {
        r.start < r.end && self.text.get(r.clone()).is_some()
    }

    /// The text of `r` as it is copied: plain, with non-breaking spaces as
    /// spaces and no spaces left at the end of a line.
    pub fn copy(&self, r: Range<usize>) -> String {
        let text = self.text.get(r).unwrap_or_default().replace('\u{a0}', " ");
        let mut out = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            match line.strip_suffix('\n') {
                Some(l) => {
                    out.push_str(l.trim_end_matches([' ', '\r']));
                    out.push('\n');
                }
                None => out.push_str(line),
            }
        }
        out
    }

    /// The offset in the text nearest a point of the body.
    fn offset_at(&self, doc: &BaseDocument, x: f32, y: f32) -> Option<usize> {
        let line = &self.lines[self.line_at(doc, x, y)?];
        let root = self.roots[line.root];
        let layout = &doc.get_node(root.node)?.element_data()?.inline_layout_data.as_ref()?.layout;
        let mid = (line.rect.y0 + line.rect.y1) / 2.0;
        let scale = layout.scale();
        let local = Cursor::from_point(layout, (x - root.x) * scale, (mid - root.y) * scale).index();
        Some(self.flat(line.root, local).clamp(line.range.start, line.range.end))
    }

    /// The line nearest a point: within the smallest box under the point that
    /// holds text, so a drag in a table cell stays in that cell.
    fn line_at(&self, doc: &BaseDocument, x: f32, y: f32) -> Option<usize> {
        let mut at = doc.hit(x, y).map(|h| h.node_id);
        let mut range = (0, self.lines.len());
        while let Some(id) = at {
            if let Some(r) = self.under.get(&id) {
                range = *r;
                break;
            }
            at = doc.get_node(id).and_then(|n| n.layout_parent.get().or(n.parent));
        }
        let away = |lo: f32, hi: f32, v: f32| (lo - v).max(v - hi).max(0.0);
        (range.0..range.1).min_by(|a, b| {
            let key = |i: usize| {
                let r = self.lines[i].rect;
                (away(r.y0, r.y1, y), away(r.x0, r.x1, x), r.area())
            };
            let (a, b) = (key(*a), key(*b));
            a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.total_cmp(&b.2))
        })
    }

    /// A byte offset of a root's own text in the whole text; one inside
    /// hidden text goes to the nearest visible end before it.
    fn flat(&self, root: usize, local: usize) -> usize {
        let mut best = None;
        for s in self.segs_of(root) {
            if local < s.local.start {
                return best.unwrap_or(s.at);
            }
            best = Some(s.at + local.min(s.local.end) - s.local.start);
            if local <= s.local.end {
                break;
            }
        }
        best.unwrap_or(0)
    }

    fn segs_of(&self, root: usize) -> impl Iterator<Item = &Seg> {
        // Nested boxes sit between their root's runs, so scan from its first.
        let Root { first, end, .. } = self.roots[root];
        self.segs[first..end].iter().filter(move |s| s.root == root)
    }

    /// What a press at `from` dragged to `to` selects. None when it is empty.
    pub fn select(&self, doc: &BaseDocument, by: SelectBy, from: (f32, f32), to: (f32, f32)) -> Option<Range<usize>> {
        let (a, b) = (self.offset_at(doc, from.0, from.1)?, self.offset_at(doc, to.0, to.1)?);
        let r = match by {
            SelectBy::Char => a.min(b)..a.max(b),
            SelectBy::Word => {
                let (a, b) = (self.word(doc, from)?, self.word(doc, to)?);
                a.start.min(b.start)..a.end.max(b.end)
            }
            SelectBy::Paragraph => {
                let (a, b) = (self.paragraph(a), self.paragraph(b));
                a.start.min(b.start)..a.end.max(b.end)
            }
        };
        (r.start < r.end).then_some(r)
    }

    fn word(&self, doc: &BaseDocument, p: (f32, f32)) -> Option<Range<usize>> {
        let line = &self.lines[self.line_at(doc, p.0, p.1)?];
        let root = self.roots[line.root];
        let layout = &doc.get_node(root.node)?.element_data()?.inline_layout_data.as_ref()?.layout;
        let (mid, scale) = ((line.rect.y0 + line.rect.y1) / 2.0, layout.scale());
        // Past the end of a line, the word before it.
        let x = p.0.clamp(line.rect.x0 + 0.5, (line.rect.x1 - 0.5).max(line.rect.x0 + 0.5));
        let r = Selection::word_from_point(layout, (x - root.x) * scale, (mid - root.y) * scale).text_range();
        Some(self.flat(line.root, r.start)..self.flat(line.root, r.end))
    }

    /// The paragraph around an offset: up to the nearest line break the
    /// sender wrote, block edge or table cell.
    fn paragraph(&self, at: usize) -> Range<usize> {
        let lo = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
        let hi = self.text[at..].find('\n').map_or(self.text.len(), |i| at + i);
        let i = self.breaks.partition_point(|b| *b < at);
        let hi = self.breaks.get(i).map_or(hi, |b| hi.min(*b));
        let prev = i.checked_sub(1).map(|i| self.breaks[i]).map_or(0, |b| b + self.text[b..].bytes().take_while(|c| *c == b'\n' || *c == b'\t').count());
        lo.max(prev).min(at)..hi
    }

    /// The visible text, which ranges are places in.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Where `r` is drawn: a rectangle per line (more where it is broken up),
    /// in reading order.
    pub fn rects(&self, doc: &BaseDocument, r: Range<usize>) -> Vec<Rect> {
        let mut out: Vec<Rect> = Vec::new();
        for line in &self.lines {
            self.on_line(doc, line, &r, |g| out.push(g));
        }
        out
    }

    /// Where those of `ranges` are drawn that have a line between `y0` and
    /// `y1`, each with its number. `ranges` are in order and do not overlap.
    pub fn places(&self, doc: &BaseDocument, ranges: &[Range<usize>], y0: f32, y1: f32) -> Vec<(usize, Rect)> {
        let mut out = Vec::new();
        for line in self.lines.iter().filter(|l| l.rect.y1 > y0 && l.rect.y0 < y1) {
            let first = ranges.partition_point(|r| r.end <= line.range.start);
            for (i, r) in ranges.iter().enumerate().skip(first).take_while(|(_, r)| r.start < line.range.end) {
                self.on_line(doc, line, r, |g| out.push((i, g)));
            }
        }
        out
    }

    /// Where the part of `r` on `line` is drawn.
    fn on_line(&self, doc: &BaseDocument, line: &Line, r: &Range<usize>, mut out: impl FnMut(Rect)) {
        if line.range.end <= r.start || line.range.start >= r.end {
            return;
        }
        let root = self.roots[line.root];
        let whole = r.start <= line.range.start && r.end >= line.range.end;
        if whole && !self.text[line.range.clone()].is_empty() && self.solid(line) {
            out(line.rect.intersect(root.clip));
            return;
        }
        let Some(tl) = doc.get_node(root.node).and_then(|n| n.element_data()).and_then(|e| e.inline_layout_data.as_ref()) else { return };
        let scale = tl.layout.scale();
        for s in self.segs_of(line.root) {
            let (lo, hi) = (r.start.max(line.range.start).max(s.at), r.end.min(line.range.end).min(s.at + s.local.len()));
            if lo >= hi {
                continue;
            }
            let (a, b) = (s.local.start + lo - s.at, s.local.start + hi - s.at);
            let sel = Selection::new(Cursor::from_byte_index(&tl.layout, a, Affinity::Downstream), Cursor::from_byte_index(&tl.layout, b, Affinity::Upstream));
            sel.geometry_with(&tl.layout, |g, _| {
                let g = Rect { x0: root.x + g.x0 as f32 / scale, y0: line.rect.y0, x1: root.x + g.x1 as f32 / scale, y1: line.rect.y1 };
                let g = g.intersect(root.clip);
                if !g.is_empty() {
                    out(g);
                }
            });
        }
    }

    /// Whether a line is one unbroken run of its root's text.
    fn solid(&self, line: &Line) -> bool {
        let i = self.segs.partition_point(|s| s.at <= line.range.start);
        i.checked_sub(1).map(|i| &self.segs[i]).is_some_and(|s| s.root == line.root && s.at + s.local.len() >= line.range.end)
    }
}
