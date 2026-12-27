//! A limit on nesting keeps drawing time bounded.
//!
//! All HTML goes through here before anything walks its tree: the sanitisers
//! and the simplified view parse with [`parse`], and the renderer takes its
//! input from [`limited`]. Elements inside more than [`MOST`] others are left
//! out and their content is kept, so the text is complete.

use html5ever::serialize::{serialize, SerializeOpts, TraversalScope};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};
use html5ever::tree_builder::{Tracer, TreeBuilder};
use html5ever::LocalName;
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom, SerializableHandle};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// The deepest an element may be. Newsletters nest tables 20 to 40 deep, four
/// elements each; browsers stop at 512.
pub const MOST: usize = 256;

/// Elements without content of their own, and those whose content is not
/// markup, are still let in this much deeper: left out, a style sheet's text
/// would be read as the message's.
const LEAVES: usize = 32;

/// Never have content.
const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"];
/// Hold text that is not markup.
const RAW: &[&str] = &["style", "script", "title", "textarea", "xmp", "iframe", "noembed", "noframes"];
/// Run on in a line; what is left out of any other element is set off by a space.
const IN_LINE: &[&str] = &["a", "abbr", "b", "big", "code", "em", "font", "i", "s", "small", "span", "strike", "strong", "sub", "sup", "tt", "u"];

/// What the tree builder holds: open elements, and formatting (`<font>`,
/// `<b>`) it opens again in the next paragraph. Most formatting is in both.
struct Open(RefCell<Vec<*const Node>>);

impl Tracer for Open {
    type Handle = Handle;
    fn trace_handle(&self, h: &Handle) {
        self.0.borrow_mut().push(Rc::as_ptr(h));
    }
}

/// The tree builder, without the start tags that would go too deep.
struct Shallow {
    tree: TreeBuilder<Handle, RcDom>,
    /// How many are open, unless something changed since they were counted.
    open: Cell<Option<usize>>,
    /// Left out and not closed yet, by name.
    left_out: RefCell<HashMap<LocalName, usize>>,
    any: Cell<bool>,
}

impl Shallow {
    fn open(&self) -> usize {
        self.open.get().unwrap_or_else(|| {
            let held = Open(RefCell::default());
            self.tree.trace_handles(&held);
            let mut held = held.0.into_inner();
            // Fewer than the limit, some twice: exactly how many is no matter.
            if held.len() >= MOST {
                held.sort_unstable();
                held.dedup();
            }
            self.open.set(Some(held.len()));
            held.len()
        })
    }

    /// Whether `t` goes to the tree.
    fn takes(&self, t: &Tag) -> bool {
        let mut left_out = self.left_out.borrow_mut();
        if t.kind == TagKind::EndTag {
            return match left_out.get_mut(&t.name).filter(|n| **n > 0) {
                Some(n) => {
                    *n -= 1;
                    false
                }
                None => true,
            };
        }
        let open = self.open();
        if open < MOST {
            // Whatever was left out was inside something closed since.
            left_out.clear();
            return true;
        }
        let leaf = VOID.contains(&&*t.name) || RAW.contains(&&*t.name);
        if leaf && open < MOST + LEAVES {
            return true;
        }
        if !VOID.contains(&&*t.name) {
            *left_out.entry(t.name.clone()).or_default() += 1;
        }
        self.any.set(true);
        false
    }
}

impl TokenSink for Shallow {
    type Handle = Handle;

    fn process_token(&self, token: Token, line: u64) -> TokenSinkResult<Handle> {
        let token = match token {
            Token::TagToken(t) if !self.takes(&t) => {
                if IN_LINE.contains(&&*t.name) {
                    return TokenSinkResult::Continue;
                }
                // Opens nothing new: the count stands.
                Token::CharacterTokens(StrTendril::from(" "))
            }
            t => {
                self.open.set(None);
                t
            }
        };
        self.tree.process_token(token, line)
    }

    fn end(&self) {
        self.tree.end()
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.tree.adjusted_current_node_present_but_not_in_html_namespace()
    }
}

/// The tree of `html`, no deeper than [`MOST`].
pub fn parse(html: &str) -> RcDom {
    parse_noting(html).0
}

/// And whether anything was left out.
fn parse_noting(html: &str) -> (RcDom, bool) {
    let sink = Shallow { tree: TreeBuilder::new(RcDom::default(), Default::default()), open: Cell::new(None), left_out: Default::default(), any: Cell::new(false) };
    let input = BufferQueue::default();
    input.push_back(StrTendril::from(html));
    let t = Tokenizer::new(sink, Default::default());
    // It stops after a script, and goes on when asked again.
    while !input.is_empty() {
        let _ = t.feed(&input);
    }
    t.end();
    let any = t.sink.any.get();
    let dom = t.sink.tree.sink;
    // An element can close and stay around what follows it (a form does), so
    // the tree can be deeper than what was ever open.
    let cut = cut(&dom.document);
    (dom, any || cut)
}

/// Put what is inside an element at the limit directly into it.
fn cut(document: &Handle) -> bool {
    let mut any = false;
    let mut next = vec![(document.clone(), 0)];
    while let Some((h, depth)) = next.pop() {
        if depth == MOST && h.children.borrow().iter().any(|c| !c.children.borrow().is_empty()) {
            any = true;
            let mut flat = vec![];
            let mut todo: Vec<Handle> = h.children.borrow_mut().drain(..).rev().collect();
            while let Some(c) = todo.pop() {
                let name = match &c.data {
                    NodeData::Element { name, .. } => Some(&*name.local),
                    _ => None,
                };
                if c.children.borrow().is_empty() || name.is_some_and(|n| RAW.contains(&n)) {
                    c.parent.set(Some(Rc::downgrade(&h)));
                    flat.push(c);
                } else {
                    todo.extend(c.children.borrow_mut().drain(..).rev());
                }
            }
            *h.children.borrow_mut() = flat;
        }
        if depth < MOST {
            next.extend(h.children.borrow().iter().map(|c| (c.clone(), depth + 1)));
            if let NodeData::Element { template_contents, .. } = &h.data {
                next.extend(template_contents.borrow().iter().map(|c| (c.clone(), depth + 1)));
            }
        }
    }
    any
}

/// `html`, a piece of a body, as it is or, if it nests too deep, without the
/// elements that do.
pub fn limited(html: &str) -> Cow<'_, str> {
    // Each level takes a tag.
    let tags = html.as_bytes().windows(2).filter(|w| w[0] == b'<' && w[1].is_ascii_alphabetic()).count();
    if tags < MOST / 2 {
        return html.into();
    }
    let (dom, any) = parse_noting(html);
    if !any {
        return html.into();
    }
    let mut out = vec![];
    let root = dom.document.children.borrow().iter().find(|c| matches!(c.data, NodeData::Element { .. })).cloned();
    // The head, for a style sheet at the start, and the body.
    for part in root.iter().flat_map(|r| r.children.borrow().clone()) {
        let opts = SerializeOpts { traversal_scope: TraversalScope::ChildrenOnly(None), ..Default::default() };
        serialize(&mut out, &SerializableHandle::from(part), opts).expect("serialize to Vec");
    }
    String::from_utf8(out).unwrap_or_default().into()
}
