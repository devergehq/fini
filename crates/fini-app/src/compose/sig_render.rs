//! Signatures drawn as recipients will see them (05 D3, D175), by the
//! reader's engine (Blitz): the compose preview and Settings' rows.
//!
//! Nothing here fetches. A signature's stored images (`fini-sig:`, sent as
//! `cid:`) are handed to Blitz from the image store. An image that is still
//! a web link is drawn as missing: Settings keeps a copy of it (D183,
//! `sig_fetch`), after which it is a stored image.

use super::sig_images::{content_id, refs, SigImages, SigPart};
use fini_render::net::LocalNet;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

type Picture = Option<(Arc<gpui::RenderImage>, f32)>;

thread_local! {
    /// Pictures already drawn, by HTML (stored images are named by content),
    /// width and scheme.
    static PICTURES: RefCell<HashMap<(String, u32, String), Picture>> = RefCell::new(HashMap::new());
}

/// The remote (`http:`/`https:`) image URLs of some HTML, once each.
pub fn remote_urls(html: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut rest = html;
    while let Some(at) = rest.find("src=\"") {
        let tail = &rest[at + 5..];
        let end = tail.find('"').unwrap_or(tail.len());
        let url = decode_attr(&tail[..end]);
        let l = url.to_ascii_lowercase();
        if (l.starts_with("https:") || l.starts_with("http:")) && !out.contains(&url) {
            out.push(url);
        }
        rest = &tail[end..];
    }
    out
}

/// An attribute value as written in serialised HTML, decoded.
fn decode_attr(v: &str) -> String {
    v.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// A URL as the sanitiser serialises it in an attribute.
pub(super) fn encode_attr(v: &str) -> String {
    v.replace('&', "&amp;").replace('"', "&quot;")
}

/// HTML ready for Blitz, with the bytes it may load.
pub struct Prepared {
    pub html: String,
    pub net: Arc<LocalNet>,
}

/// Rewrite `html` for Blitz: `fini-sig:` and `cid:` images resolve from
/// `parts` (and `cids`, the message's other inline parts); remote images
/// are blocked.
pub fn prepare(html: &str, parts: &[SigPart], mut cids: HashMap<String, Vec<u8>>) -> Prepared {
    let mut out = html.to_string();
    for n in refs(html) {
        out = out.replace(&format!("fini-sig:{n}"), &format!("cid:{}", content_id(&n)));
    }
    for p in parts {
        cids.insert(p.content_id(), p.bytes.clone());
    }
    out = out.replace("src=\"cid:", "src=\"fini-cid:");
    out = font_colours(&out);
    let net = LocalNet::new(cids);
    for (i, url) in remote_urls(&out).into_iter().enumerate() {
        let id = 1_000_000 + i;
        let quoted = format!("src=\"{}\"", encode_attr(&url));
        out = out.replace(&quoted, &format!("src=\"fini-blocked:{id}\""));
    }
    Prepared { html: out, net: Arc::new(net) }
}

/// `<font color>` (Gmail's text colour) as an inline style too, for the
/// preview only: the renderer draws `face` and `size` but not `color`. What
/// is stored and sent keeps Gmail's markup.
fn font_colours(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(i) = rest.find("<font ") {
        out.push_str(&rest[..i]);
        let tag_end = rest[i..].find('>').map(|e| i + e).unwrap_or(rest.len());
        let tag = &rest[i..tag_end];
        let colour = tag.split("color=\"").nth(1).and_then(|c| c.split('"').next()).filter(|c| c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '#'));
        match colour {
            Some(c) if !tag.contains("style=") => {
                out.push_str(tag);
                out.push_str(&format!(" style=\"color:{c}\""));
            }
            _ => out.push_str(tag),
        }
        rest = &rest[tag_end..];
    }
    out.push_str(rest);
    out
}

/// [`prepare`] for a stored signature: its images from `store`.
pub fn prepare_stored(html: &str, store: Option<&SigImages>) -> Prepared {
    let parts = store.map(|s| s.parts(html)).unwrap_or_default();
    prepare(html, &parts, HashMap::new())
}

/// Draw prepared HTML at `width` px, light or dark, at 2× scale.
pub fn render(p: &Prepared, width: u32, scheme: fini_render::render::Scheme, theme_css: Option<String>) -> Option<(Arc<gpui::RenderImage>, f32)> {
    use fini_render::render::{BlitzEngine, HtmlEngine, RenderRequest, RENDER_DEADLINE};
    let req = RenderRequest { html: p.html.clone(), width: width.max(120), scale: 2.0, scheme, theme_css, reader_css: None, net: p.net.clone() };
    let mut body = BlitzEngine.render(req, RENDER_DEADLINE).ok()?;
    let height = body.height();
    let bitmap = body.paint(0.0, height).ok()?;
    Some((crate::views::reader::to_render_image(&bitmap), height))
}

/// The colours a signature is drawn in: the surface it sits on, and the
/// theme's text and link colours (`#rrggbb`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Ink {
    pub dark: bool,
    pub bg: String,
    pub text: String,
    pub link: String,
}

/// How a signature is drawn, as the reader draws mail (05 D3, D175): in
/// Gmail's signature font (Arial, small) on the surface's own colour. In
/// dark mode the reader's rule applies (REQ-RDR-13): a signature with no
/// colours of its own takes the theme's, one that declares dark keeps its
/// own, and one designed in colours sits on a light paper card (`paper`).
pub struct Look {
    pub scheme: fini_render::render::Scheme,
    pub css: String,
    pub paper: bool,
}

pub fn look(html: &str, ink: &Ink) -> Look {
    use fini_render::darkmode::{classify, DarkCase};
    use fini_render::render::Scheme;
    let base = "html{font-family:arial,sans-serif;font-size:13px;line-height:1.5}html,body{margin:0 !important;padding:0 !important}img{max-width:100%}";
    let on = |bg: &str, text: &str, link: &str| format!("{base}html,body{{background:{bg};color:{text}}}a{{color:{link}}}");
    if !ink.dark {
        return Look { scheme: Scheme::Light, css: on(&ink.bg, &ink.text, &ink.link), paper: false };
    }
    match classify(&fini_render::sanitize::sanitize(html).colours) {
        DarkCase::NoColours => Look { scheme: Scheme::Dark, css: on(&ink.bg, &ink.text, &ink.link), paper: false },
        DarkCase::DeclaresDark => Look { scheme: Scheme::Dark, css: format!("{base}html,body{{background:{}}}", ink.bg), paper: false },
        _ => {
            let (bg, text, link) = crate::theme::SIGNATURE_PAPER;
            Look { scheme: Scheme::Light, css: on(bg, text, link), paper: true }
        }
    }
}

/// [`render`] in a [`Look`], remembered: a signature redraws only when its
/// HTML, the width or the colours change.
pub fn picture(p: &Prepared, width: u32, ink: &Ink) -> (Picture, bool) {
    let l = look(&p.html, ink);
    let key = (p.html.clone(), width, format!("{ink:?}"));
    if let Some(hit) = PICTURES.with(|m| m.borrow().get(&key).cloned()) {
        return (hit, l.paper);
    }
    let r = render(p, width, l.scheme, Some(l.css));
    PICTURES.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() > 64 {
            m.clear();
        }
        m.insert(key, r.clone());
    });
    (r, l.paper)
}

#[cfg(test)]
mod tests {
    #[test]
    fn font_colour_previewed_as_style() {
        let h = super::font_colours("<font face=\"georgia\" color=\"navy\"><b>Pat</b></font> <font color=\"red\" style=\"x\">y</font>");
        assert_eq!(h, "<font face=\"georgia\" color=\"navy\" style=\"color:navy\"><b>Pat</b></font> <font color=\"red\" style=\"x\">y</font>");
    }
}
