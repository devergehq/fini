//! Sanitise every HTML body before any renderer sees it (REQ-RDR-03, 04 "Always: sanitise first").
//!
//! Two passes:
//! 1. A walk over an html5ever DOM that records and rewrites every remote
//!    reference to `fini-blocked:<id>` (REQ-SEC-08), rewrites `cid:` to
//!    `fini-cid:`, drops non-raster `data:` URLs, rewrites CSS, notes the
//!    tracker rule's inputs (declared size, CSS-hidden), the dark-mode facts,
//!    and marks quoted history (REQ-RDR-02).
//! 2. ammonia with an allow-list policy, which removes scripts, frames,
//!    forms, embeds, `base`, `meta`, event handlers and `javascript:` URLs.

use crate::css::{inline_style_facts, is_raster_data_url, px, rewrite_css, rewrite_url, UrlFate};
use crate::resources::{Collector, RemoteResource, ResourceKind};
use html5ever::serialize::{serialize, SerializeOpts, TraversalScope};
use html5ever::{local_name, ns, Attribute, LocalName, QualName};
use markup5ever_rcdom::{Handle, NodeData, SerializableHandle};
use std::collections::HashSet;

/// What the walk learned about colours, for dark mode (REQ-RDR-13).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColourFacts {
    /// `<meta name="color-scheme" content="… dark …">`, a CSS `color-scheme` with `dark`,
    /// or an `@media (prefers-color-scheme: dark)` block.
    pub declares_dark: bool,
    /// Any explicit text or background colour (attribute or CSS).
    pub sets_colours: bool,
}

/// The sanitiser's output.
#[derive(Debug, Clone)]
pub struct Sanitized {
    /// Quoted history expanded.
    pub html: String,
    /// Quoted history replaced by an expand control (`fini-action:expand-quotes`).
    pub html_collapsed: String,
    /// Whether any quoted history was found.
    pub has_quotes: bool,
    pub resources: Vec<RemoteResource>,
    pub cids: Vec<String>,
    pub colours: ColourFacts,
    /// The mail ships styles of its own: a `<style>` block, or a
    /// `font-family` anywhere (inline `style` or `<font face>`). Such mail
    /// gets no reader stylesheet (REQ-RDR-34, D166).
    pub own_styles: bool,
}

/// The href of the quote expand control.
pub const EXPAND_QUOTES_HREF: &str = "fini-action:expand-quotes";

const REMOVED_WHOLE: &[&str] = &[
    "script", "noscript", "iframe", "frame", "frameset", "object", "embed", "applet", "form", "input",
    "button", "select", "textarea", "base", "meta", "link", "video", "audio", "source", "track",
    "svg", "math", "template", "title", "head",
];

pub fn sanitize(html: &str) -> Sanitized {
    fini_mime::fault::at("html", html.as_bytes());
    let dom = crate::nesting::parse(html);
    let mut c = Collector::default();
    let mut colours = ColourFacts::default();
    let mut quotes: Vec<Handle> = Vec::new();
    let mut head_styles: Vec<String> = Vec::new();
    let mut body: Option<Handle> = None;
    let mut own_styles = false;
    // In document order.
    let mut next = vec![(dom.document.clone(), false, false)];
    while let Some((h, hidden, in_quote)) = next.pop() {
        let (hidden, in_quote) = visit(&h, hidden, in_quote, &mut c, &mut colours, &mut quotes, &mut head_styles, &mut body, &mut own_styles);
        if let NodeData::Element { template_contents, .. } = &h.data {
            next.extend(template_contents.borrow().iter().map(|t| (t.clone(), hidden, in_quote)));
        }
        next.extend(h.children.borrow().iter().rev().map(|k| (k.clone(), hidden, in_quote)));
    }

    let (body_open, body_node) = match &body {
        Some(b) => (body_wrapper(b), b.clone()),
        None => ("<div>".to_string(), dom.document.clone()),
    };
    let styles: String = head_styles.iter().map(|s| format!("<style>{s}</style>")).collect();
    let expanded = format!("{styles}{body_open}{}</div>", children_html(&body_node));

    // Collapse quoted history: replace each quote root by the expand control.
    let has_quotes = !quotes.is_empty();
    for (n, q) in quotes.iter().enumerate() {
        replace_with_toggle(q, n == 0);
    }
    let collapsed = format!("{styles}{body_open}{}</div>", children_html(&body_node));

    Sanitized {
        html: clean(&expanded),
        html_collapsed: clean(&collapsed),
        has_quotes,
        resources: c.resources,
        cids: c.cids,
        colours,
        own_styles,
    }
}

fn local(h: &Handle) -> Option<String> {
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

fn set_attr(h: &Handle, n: &str, v: Option<String>) {
    if let NodeData::Element { attrs, .. } = &h.data {
        let mut a = attrs.borrow_mut();
        a.retain(|x| !(&*x.name.local).eq_ignore_ascii_case(n));
        if let Some(v) = v {
            a.push(Attribute {
                name: QualName::new(None, ns!(), LocalName::from(n)),
                value: v.into(),
            });
        }
    }
}

fn text_of(h: &Handle) -> String {
    let mut s = String::new();
    for ch in h.children.borrow().iter() {
        if let NodeData::Text { contents } = &ch.data {
            s.push_str(&contents.borrow());
        }
    }
    s
}

fn set_text(h: &Handle, s: &str) {
    let mut kids = h.children.borrow_mut();
    kids.retain(|k| !matches!(k.data, NodeData::Text { .. }));
    let node = markup5ever_rcdom::Node::new(NodeData::Text {
        contents: std::cell::RefCell::new(s.into()),
    });
    kids.push(node);
}

fn css_declares_dark(css: &str) -> bool {
    let l = css.to_ascii_lowercase().replace(' ', "");
    l.contains("prefers-color-scheme:dark") || (l.contains("color-scheme:") && l.split("color-scheme:").skip(1).any(|r| r.split([';', '}']).next().unwrap_or("").contains("dark")))
}

fn css_sets_colours(css: &str) -> bool {
    let l = css.to_ascii_lowercase();
    // A declaration of color / background(-color/-image) anywhere.
    l.split([';', '{']).any(|d| {
        let d = d.trim_start();
        d.starts_with("color:") || d.starts_with("color :") || d.starts_with("background")
    })
}

/// Note and rewrite one element. Whether what is in it is hidden, and quoted.
#[allow(clippy::too_many_arguments)]
fn visit(
    h: &Handle,
    hidden: bool,
    in_quote: bool,
    c: &mut Collector,
    colours: &mut ColourFacts,
    quotes: &mut Vec<Handle>,
    head_styles: &mut Vec<String>,
    body: &mut Option<Handle>,
    own_styles: &mut bool,
) -> (bool, bool) {
    let tag = local(h);
    let mut hidden = hidden;
    let mut in_quote = in_quote;
    if let Some(t) = tag.as_deref() {
        // Dark-mode facts.
        if t == "meta" {
            let name = attr(h, "name").unwrap_or_default().to_ascii_lowercase();
            if (name == "color-scheme" || name == "supported-color-schemes")
                && attr(h, "content").unwrap_or_default().to_ascii_lowercase().contains("dark")
            {
                colours.declares_dark = true;
            }
        }
        if ["bgcolor", "color", "text", "background"].iter().any(|a| attr(h, a).is_some()) {
            colours.sets_colours = true;
        }
        if t == "body" && body.is_none() {
            *body = Some(h.clone());
        }

        // Inline style: tracker facts, colours, rewrite.
        let style_facts = attr(h, "style").map(|s| inline_style_facts(&s));
        if style_facts.as_ref().is_some_and(|f| f.hidden) {
            hidden = true;
        }
        if t == "style" || (t == "font" && attr(h, "face").is_some()) {
            *own_styles = true;
        }
        if let Some(s) = attr(h, "style") {
            if s.to_ascii_lowercase().contains("font-family") {
                *own_styles = true;
            }
            if css_sets_colours(&s) {
                colours.sets_colours = true;
            }
            if css_declares_dark(&s) {
                colours.declares_dark = true;
            }
            set_attr(h, "style", Some(rewrite_css(&s, c, hidden)));
        }

        // Quoted history roots (REQ-RDR-02).
        if !in_quote && is_quote_root(h, t) {
            quotes.push(h.clone());
            in_quote = true;
        }

        match t {
            "style" => {
                let css = text_of(h);
                if css_declares_dark(&css) {
                    colours.declares_dark = true;
                }
                if css_sets_colours(&css) {
                    colours.sets_colours = true;
                }
                let rewritten = rewrite_css(&css, c, hidden);
                if is_in_head(h) {
                    head_styles.push(rewritten);
                } else {
                    set_text(h, &rewritten);
                }
            }
            "img" | "input" => {
                let declared_w = attr(h, "width").and_then(|w| w.trim().trim_end_matches("px").parse::<f32>().ok())
                    .or_else(|| style_facts.as_ref().and_then(|f| f.width));
                let declared_h = attr(h, "height").and_then(|w| w.trim().trim_end_matches("px").parse::<f32>().ok())
                    .or_else(|| style_facts.as_ref().and_then(|f| f.height));
                rewrite_attr(h, "src", ResourceKind::Image, c, hidden, Some((declared_w, declared_h)));
                set_attr(h, "srcset", None);
                rewrite_attr(h, "lowsrc", ResourceKind::Image, c, hidden, None);
            }
            "link" => {
                let rel = attr(h, "rel").unwrap_or_default().to_ascii_lowercase();
                if let Some(href) = attr(h, "href") {
                    let kind = if rel.contains("stylesheet") { ResourceKind::Stylesheet } else { ResourceKind::LinkPrefetch };
                    if !href.trim().to_ascii_lowercase().starts_with("data:") {
                        c.add(&href, kind, hidden, None);
                    }
                }
            }
            "iframe" | "frame" => record_attr(h, "src", ResourceKind::Iframe, c, hidden),
            "video" => {
                record_attr(h, "src", ResourceKind::Video, c, hidden);
                record_attr(h, "poster", ResourceKind::Video, c, hidden);
            }
            "audio" => record_attr(h, "src", ResourceKind::Audio, c, hidden),
            "source" | "track" => {
                let kind = if has_ancestor(h, "audio") { ResourceKind::Audio } else { ResourceKind::Video };
                record_attr(h, "src", kind, c, hidden);
            }
            "object" => record_attr(h, "data", ResourceKind::Object, c, hidden),
            "embed" | "applet" => record_attr(h, "src", ResourceKind::Object, c, hidden),
            _ => {}
        }
        // `background` attribute on any element (tables, cells, body).
        if attr(h, "background").is_some() {
            rewrite_attr(h, "background", ResourceKind::Image, c, hidden, None);
        }
        // Links: `javascript:` and `data:` hrefs never survive.
        if t == "a" || t == "area" {
            if let Some(href) = attr(h, "href") {
                let l = href.trim().to_ascii_lowercase();
                if l.starts_with("javascript:") || l.starts_with("vbscript:") || l.starts_with("data:") || l.starts_with("fini-") {
                    set_attr(h, "href", None);
                }
            }
        }
        if REMOVED_WHOLE.contains(&t) && t != "head" && t != "meta" && t != "link" {
            // Children of removed elements still get walked above for resource counts only.
        }
    }
    (hidden, in_quote)
}

fn is_in_head(h: &Handle) -> bool {
    has_ancestor(h, "head")
}

fn has_ancestor(h: &Handle, name: &str) -> bool {
    let mut cur = h.parent.take();
    h.parent.set(cur.clone());
    while let Some(w) = cur {
        let Some(p) = w.upgrade() else { break };
        if local(&p).as_deref() == Some(name) {
            return true;
        }
        cur = p.parent.take();
        p.parent.set(cur.clone());
    }
    false
}

fn is_quote_root(h: &Handle, t: &str) -> bool {
    let class = attr(h, "class").unwrap_or_default().to_ascii_lowercase();
    let id = attr(h, "id").unwrap_or_default();
    (class.split_whitespace().any(|c| c == "gmail_quote" || c == "gmail_quote_container"))
        || id == "divRplyFwdMsg"
        || (t == "blockquote" && attr(h, "type").is_some_and(|v| v.eq_ignore_ascii_case("cite")))
        || id == "appendonsend"
}

fn record_attr(h: &Handle, a: &str, kind: ResourceKind, c: &mut Collector, hidden: bool) {
    if let Some(v) = attr(h, a) {
        let l = v.trim().to_ascii_lowercase();
        if !l.is_empty() && !l.starts_with("data:") && !l.starts_with("cid:") {
            c.add(&v, kind, hidden, None);
        }
        set_attr(h, a, None);
    }
}

fn rewrite_attr(h: &Handle, a: &str, kind: ResourceKind, c: &mut Collector, hidden: bool, size: Option<(Option<f32>, Option<f32>)>) {
    if let Some(v) = attr(h, a) {
        match rewrite_url(&v, kind, c, hidden, size) {
            UrlFate::Keep(u) => set_attr(h, a, Some(u)),
            UrlFate::Drop => set_attr(h, a, None),
        }
    }
}

/// The body's own presentation moves onto a wrapper `div`, because the
/// sanitised output is a fragment.
fn body_wrapper(b: &Handle) -> String {
    let mut style = String::new();
    if let Some(bg) = attr(b, "bgcolor") {
        style.push_str(&format!("background-color:{};", esc(&bg)));
    }
    if let Some(t) = attr(b, "text") {
        style.push_str(&format!("color:{};", esc(&t)));
    }
    if let Some(s) = attr(b, "style") {
        style.push_str(&esc(&s));
    }
    let mut out = String::from("<div");
    if !style.is_empty() {
        out.push_str(&format!(" style=\"{style}\""));
    }
    if let Some(bg) = attr(b, "background") {
        out.push_str(&format!(" background=\"{}\"", esc(&bg)));
    }
    if let Some(cl) = attr(b, "class") {
        out.push_str(&format!(" class=\"{}\"", esc(&cl)));
    }
    out.push('>');
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

/// Replace a quote root (and, for Outlook's `divRplyFwdMsg`, the siblings after it
/// and the rule before it) with the expand control.
fn replace_with_toggle(q: &Handle, first: bool) {
    let Some(parent) = q.parent.take().and_then(|w| {
        let p = w.upgrade();
        q.parent.set(Some(w));
        p
    }) else {
        return;
    };
    let outlook = attr(q, "id").as_deref() == Some("divRplyFwdMsg");
    let toggle = if first {
        let a = markup5ever_rcdom::Node::new(NodeData::Element {
            name: QualName::new(None, ns!(html), local_name!("a")),
            attrs: std::cell::RefCell::new(vec![
                Attribute { name: QualName::new(None, ns!(), local_name!("href")), value: EXPAND_QUOTES_HREF.into() },
                Attribute { name: QualName::new(None, ns!(), local_name!("title")), value: "Show quoted text".into() },
            ]),
            template_contents: Default::default(),
            mathml_annotation_xml_integration_point: false,
        });
        a.children.borrow_mut().push(markup5ever_rcdom::Node::new(NodeData::Text {
            contents: std::cell::RefCell::new("\u{2026}".into()),
        }));
        Some(a)
    } else {
        None
    };
    let mut kids = parent.children.borrow_mut();
    let Some(pos) = kids.iter().position(|k| std::rc::Rc::ptr_eq(k, q)) else { return };
    let mut start = pos;
    let end = if outlook { kids.len() } else { pos + 1 };
    if outlook && start > 0 && local(&kids[start - 1]).as_deref() == Some("hr") {
        start -= 1;
    }
    let tail: Vec<Handle> = kids.drain(start..end).collect();
    drop(tail);
    if let Some(t) = toggle {
        kids.insert(start, t);
    }
}

fn children_html(h: &Handle) -> String {
    let mut out = Vec::new();
    let opts = SerializeOpts {
        traversal_scope: TraversalScope::ChildrenOnly(None),
        ..Default::default()
    };
    let s: SerializableHandle = h.clone().into();
    serialize(&mut out, &s, opts).expect("serialize to Vec");
    String::from_utf8(out).unwrap_or_default()
}

fn data_ok(v: &str) -> bool {
    let l = v.trim().to_ascii_lowercase();
    !l.starts_with("data:") || is_raster_data_url(v)
}

/// The reader's allow-listed tags (REQ-RDR-03).
const TAGS: &[&str] = &[
    "a", "abbr", "acronym", "address", "area", "article", "aside", "b", "bdi", "bdo", "big", "blockquote", "br",
    "caption", "center", "cite", "code", "col", "colgroup", "data", "dd", "del", "details", "dfn", "div", "dl", "dt",
    "em", "figcaption", "figure", "font", "footer", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hgroup", "hr",
    "i", "img", "ins", "kbd", "li", "map", "mark", "nav", "ol", "p", "pre", "q", "rp", "rt", "rtc", "ruby", "s",
    "samp", "section", "small", "span", "strike", "strong", "style", "sub", "summary", "sup", "table", "tbody",
    "td", "th", "thead", "tfoot", "time", "tr", "tt", "u", "ul", "var", "wbr", "main",
];

/// The reader's allow-listed attributes, on any allowed tag. Signature
/// styling needs nothing more: inline `style`, `font` `face`/`size`/`color`,
/// `align`, and `img` `width`/`height` are all here.
const ATTRS: &[&str] = &[
    "style", "class", "id", "align", "valign", "bgcolor", "background", "width", "height", "border",
    "cellpadding", "cellspacing", "dir", "lang", "color", "face", "size", "title", "role", "nowrap", "colspan",
    "rowspan", "span", "start", "type", "alt", "src", "href", "name", "summary", "abbr", "scope", "headers",
    "hspace", "vspace", "frame", "rules", "char", "charoff", "clear", "compact", "noshade", "datetime", "cite",
    "reversed", "value", "aria-hidden", "aria-label",
];

/// Content removed with its tag, not just unwrapped.
const CLEAN_CONTENT: &[&str] = &["script", "noscript", "iframe", "frame", "object", "embed", "applet", "template", "title", "svg", "math", "form", "textarea", "select", "button"];

fn scripted(l: &str) -> bool {
    l.starts_with("javascript:") || l.starts_with("vbscript:")
}

/// A style value that loads or runs anything.
fn style_unsafe(value: &str) -> bool {
    let l = value.to_ascii_lowercase();
    l.contains("expression(") || l.contains("javascript:") || l.contains("url(\"http") || l.contains("url(http") || l.contains("url(//") || l.contains("url(\"//") || l.contains("data:image/svg")
}

/// The allow-list pass.
fn clean(html: &str) -> String {
    let tags: HashSet<&str> = TAGS.iter().copied().collect();
    let generic: HashSet<&str> = ATTRS.iter().copied().collect();
    let schemes: HashSet<&str> = ["http", "https", "mailto", "tel", "fini-blocked", "fini-cid", "fini-action", "data"]
        .into_iter()
        .collect();
    let mut b = ammonia::Builder::empty();
    b.tags(tags)
        .generic_attributes(generic)
        .url_schemes(schemes)
        .link_rel(None)
        .url_relative(ammonia::UrlRelative::Deny)
        .strip_comments(true)
        .clean_content_tags(CLEAN_CONTENT.iter().copied().collect())
        .attribute_filter(|_el, attr, value| {
            match attr {
                "src" | "href" | "background" | "poster" | "lowsrc" | "cite" => {
                    let l = value.trim().to_ascii_lowercase();
                    if !data_ok(value) || scripted(&l) {
                        return None;
                    }
                    // Only the remote-content policy and the link handler resolve URLs; a remote
                    // resource URL that slipped past the walk is not allowed to reach the renderer.
                    if attr != "href" && attr != "cite" && (l.starts_with("http:") || l.starts_with("https:") || l.starts_with("//")) {
                        return None;
                    }
                    Some(value.into())
                }
                "style" => {
                    // The walk already rewrote every style; anything still remote or scripted is dropped.
                    if style_unsafe(value) {
                        return None;
                    }
                    Some(value.into())
                }
                _ => Some(value.into()),
            }
        });
    let _ = px;
    b.clean(html).to_string()
}

/// The scheme of a signature image Fini keeps under Application Support
/// (`fini-sig:<file>`, D175). It goes out as an inline `cid:` part.
pub const SIGNATURE_IMAGE_SCHEME: &str = "fini-sig";

/// A signature as Fini stores, edits, previews and sends it (05 D3, D175):
/// the reader's allow-list (no scripts, frames, forms, event handlers or
/// `javascript:` URLs), with two differences a signature needs. Its images
/// keep their address: a remote logo stays a URL, and `fini-sig:`, `cid:`
/// and raster `data:` images survive (Fini moves `data:` images to files
/// before it stores them). And it may not carry a `<style>` block, which
/// would restyle the whole message it is added to. Remote CSS (`url(…)` in
/// a style) is still dropped. Idempotent.
pub fn sanitize_signature(html: &str) -> String {
    let tags: HashSet<&str> = TAGS.iter().copied().filter(|t| *t != "style").collect();
    let generic: HashSet<&str> = ATTRS.iter().copied().collect();
    let schemes: HashSet<&str> = ["http", "https", "mailto", "tel", "cid", SIGNATURE_IMAGE_SCHEME, "data"].into_iter().collect();
    let mut content: HashSet<&str> = CLEAN_CONTENT.iter().copied().collect();
    content.insert("style");
    let mut b = ammonia::Builder::empty();
    b.tags(tags)
        .generic_attributes(generic)
        .url_schemes(schemes)
        .link_rel(None)
        .url_relative(ammonia::UrlRelative::Deny)
        .strip_comments(true)
        .clean_content_tags(content)
        .attribute_filter(|_el, attr, value| match attr {
            "src" | "background" | "lowsrc" => {
                let l = value.trim().to_ascii_lowercase();
                let image = l.starts_with("https:") || l.starts_with("http:") || l.starts_with("cid:") || l.starts_with("fini-sig:") || (l.starts_with("data:") && is_raster_data_url(value));
                image.then(|| value.into())
            }
            "href" | "cite" => {
                let l = value.trim().to_ascii_lowercase();
                (!scripted(&l) && !l.starts_with("data:") && !l.starts_with("fini-") && !l.starts_with("cid:")).then(|| value.into())
            }
            "style" => (!style_unsafe(value)).then(|| value.into()),
            _ => Some(value.into()),
        });
    b.clean(&crate::nesting::limited(html)).to_string().trim().to_string()
}
