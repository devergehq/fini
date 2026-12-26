//! Option C: Fini's own simplified renderer over sanitised HTML (04; REQ-RDR-08).
//!
//! Produces a block model (paragraphs, headings, list items, quotes, images,
//! table rows) that the GPUI reader draws natively. It cannot fail on any
//! input the sanitiser produced, which is why it is the fallback.

use markup5ever_rcdom::{Handle, NodeData};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Inline {
    Text(String),
    Link { text: String, href: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Block {
    Paragraph(Vec<Inline>),
    Heading(u8, Vec<Inline>),
    ListItem(Vec<Inline>),
    Quote(Vec<Inline>),
    Image { alt: String },
    Rule,
}

/// A simplified document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SimplifiedDoc {
    pub blocks: Vec<Block>,
}

/// The chip shown on a message drawn by this renderer.
pub const SIMPLIFIED_CHIP: &str = "simplified view";

const BLOCKS: &[&str] = &[
    "p", "div", "h1", "h2", "h3", "h4", "h5", "h6", "li", "blockquote", "tr", "table", "section", "article", "header",
    "footer", "center", "pre", "ul", "ol", "dl", "dt", "dd", "br", "hr", "main",
];

impl SimplifiedDoc {
    pub fn from_html(html: &str) -> Self {
        let dom = crate::nesting::parse(html);
        let mut b = Builder { blocks: vec![], cur: vec![], kind: None };
        b.walk(&dom.document, None);
        b.flush();
        Self { blocks: b.blocks }
    }

    /// All text, one block per line.
    pub fn text(&self) -> String {
        let inl = |v: &Vec<Inline>| {
            v.iter()
                .map(|i| match i {
                    Inline::Text(t) => t.clone(),
                    Inline::Link { text, .. } => text.clone(),
                })
                .collect::<String>()
        };
        self.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Paragraph(v) | Block::Heading(_, v) | Block::ListItem(v) | Block::Quote(v) => Some(inl(v)),
                Block::Image { alt } if !alt.is_empty() => Some(format!("[{alt}]")),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Clone, Copy)]
enum Kind {
    P,
    H(u8),
    Li,
    Quote,
}

struct Builder {
    blocks: Vec<Block>,
    cur: Vec<Inline>,
    kind: Option<Kind>,
}

fn name(h: &Handle) -> Option<String> {
    match &h.data {
        NodeData::Element { name, .. } => Some((&*name.local).to_ascii_lowercase()),
        _ => None,
    }
}

fn attr(h: &Handle, n: &str) -> Option<String> {
    match &h.data {
        NodeData::Element { attrs, .. } => attrs
            .borrow()
            .iter()
            .find(|a| (&*a.name.local).eq_ignore_ascii_case(n))
            .map(|a| a.value.to_string()),
        _ => None,
    }
}

impl Builder {
    fn flush(&mut self) {
        // Collapse whitespace across the block.
        let mut merged: Vec<Inline> = Vec::new();
        for i in self.cur.drain(..) {
            match (merged.last_mut(), i) {
                (Some(Inline::Text(a)), Inline::Text(b)) => a.push_str(&b),
                (_, x) => merged.push(x),
            }
        }
        for i in merged.iter_mut() {
            if let Inline::Text(t) | Inline::Link { text: t, .. } = i {
                *t = t.split_whitespace().collect::<Vec<_>>().join(" ");
            }
        }
        merged.retain(|i| !matches!(i, Inline::Text(t) if t.is_empty()));
        if merged.is_empty() {
            return;
        }
        let blk = match self.kind.unwrap_or(Kind::P) {
            Kind::P => Block::Paragraph(merged),
            Kind::H(l) => Block::Heading(l, merged),
            Kind::Li => Block::ListItem(merged),
            Kind::Quote => Block::Quote(merged),
        };
        self.blocks.push(blk);
        self.kind = None;
    }

    fn walk(&mut self, h: &Handle, ctx: Option<Kind>) {
        match &h.data {
            NodeData::Text { contents } => {
                let t = contents.borrow().to_string();
                if self.kind.is_none() {
                    self.kind = ctx;
                }
                self.cur.push(Inline::Text(format!(" {t} ")));
                return;
            }
            NodeData::Element { .. } => {}
            _ => {
                for c in h.children.borrow().iter() {
                    self.walk(c, ctx);
                }
                return;
            }
        }
        let tag = name(h).unwrap_or_default();
        match tag.as_str() {
            "style" | "script" | "head" | "title" => return,
            "img" => {
                self.flush();
                self.blocks.push(Block::Image { alt: attr(h, "alt").unwrap_or_default() });
                return;
            }
            "hr" => {
                self.flush();
                self.blocks.push(Block::Rule);
                return;
            }
            "a" => {
                let mut sub = Builder { blocks: vec![], cur: vec![], kind: None };
                for c in h.children.borrow().iter() {
                    sub.walk(c, ctx);
                }
                let text: String = sub
                    .cur
                    .iter()
                    .map(|i| match i {
                        Inline::Text(t) | Inline::Link { text: t, .. } => t.clone(),
                    })
                    .collect();
                if self.kind.is_none() {
                    self.kind = ctx;
                }
                match attr(h, "href") {
                    Some(href) => self.cur.push(Inline::Link { text: text.split_whitespace().collect::<Vec<_>>().join(" "), href }),
                    None => self.cur.push(Inline::Text(text)),
                }
                return;
            }
            _ => {}
        }
        let is_block = BLOCKS.contains(&tag.as_str());
        let ctx = match tag.as_str() {
            "h1" => Some(Kind::H(1)),
            "h2" => Some(Kind::H(2)),
            "h3" => Some(Kind::H(3)),
            "h4" | "h5" | "h6" => Some(Kind::H(4)),
            "li" => Some(Kind::Li),
            "blockquote" => Some(Kind::Quote),
            _ => ctx,
        };
        if is_block {
            self.flush();
        }
        if tag == "td" || tag == "th" {
            self.cur.push(Inline::Text(" ".into()));
        }
        for c in h.children.borrow().iter() {
            self.walk(c, ctx);
        }
        if is_block && tag != "td" && tag != "th" {
            self.flush();
        }
    }
}
