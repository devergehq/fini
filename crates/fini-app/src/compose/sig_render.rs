//! Signatures drawn as recipients will see them (05 D3, D175), by the
//! reader's engine (Blitz): the compose preview and Settings' rows.
//!
//! Blitz never fetches. A signature's stored images (`fini-sig:`, sent as
//! `cid:`) are handed to it from the image store. Its remote images (a logo
//! on the web) are the person's own, so Fini fetches them once per run,
//! through the reader's cookie-less client, and hands Blitz the bytes;
//! until they arrive the picture is drawn without them. No fetcher is
//! installed until the app starts one (tests install a fixture fetcher, and
//! never reach the network).

use super::sig_images::{content_id, refs, SigImages, SigPart};
use fini_render::fetch::Fetcher;
use fini_render::net::LocalNet;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

type Picture = Option<(Arc<gpui::RenderImage>, f32)>;

thread_local! {
    /// Pictures already drawn, by HTML, missing images, width and scheme.
    static PICTURES: RefCell<HashMap<(String, usize, u32, String), Picture>> = RefCell::new(HashMap::new());
    static FETCHER: RefCell<Option<Arc<dyn Fetcher>>> = const { RefCell::new(None) };
    /// Remote image bytes per URL: `None` while fetching or when it failed.
    static REMOTE: RefCell<HashMap<String, Option<Vec<u8>>>> = RefCell::new(HashMap::new());
}

/// Install the client remote signature images are fetched with (the app:
/// `HttpFetcher`; tests: fixtures). `None` fetches nothing.
pub fn set_fetcher(f: Option<Arc<dyn Fetcher>>) {
    FETCHER.with(|x| *x.borrow_mut() = f);
    REMOTE.with(|r| r.borrow_mut().clear());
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
fn encode_attr(v: &str) -> String {
    v.replace('&', "&amp;").replace('"', "&quot;")
}

/// HTML ready for Blitz, with the bytes it may load.
pub struct Prepared {
    pub html: String,
    pub net: Arc<LocalNet>,
    /// Remote images not fetched yet (and not failed).
    pub pending: Vec<String>,
}

/// Rewrite `html` for Blitz: `fini-sig:` and `cid:` images resolve from
/// `parts` (and `cids`, the message's other inline parts), and remote
/// images from bytes already fetched.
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
    let mut pending = vec![];
    for (i, url) in remote_urls(&out).into_iter().enumerate() {
        let got = REMOTE.with(|r| r.borrow().get(&url).cloned());
        let id = 1_000_000 + i;
        match got {
            Some(Some(bytes)) => net.provide(id, bytes),
            Some(None) => {}
            None => pending.push(url.clone()),
        }
        let quoted = format!("src=\"{}\"", encode_attr(&url));
        out = out.replace(&quoted, &format!("src=\"fini-blocked:{id}\""));
    }
    Prepared { html: out, net: Arc::new(net), pending }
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

/// Start fetching remote images not yet asked for; `done` runs on the
/// foreground when each arrives (to redraw). Without a fetcher, nothing.
pub fn fetch_pending(urls: &[String], mut spawn: impl FnMut(String, Arc<dyn Fetcher>)) {
    let Some(f) = FETCHER.with(|x| x.borrow().clone()) else { return };
    for u in urls {
        let fresh = REMOTE.with(|r| {
            let mut r = r.borrow_mut();
            if r.contains_key(u) {
                false
            } else {
                r.insert(u.clone(), None);
                true
            }
        });
        if fresh {
            spawn(u.clone(), f.clone());
        }
    }
}

/// Record a fetched remote image (from the foreground, after a fetch).
pub fn fetched(url: String, bytes: Option<Vec<u8>>) {
    REMOTE.with(|r| r.borrow_mut().insert(url, bytes));
}

/// Fetch `urls` on the background executor and notify `this` when each lands.
pub fn fetch_for<T: 'static>(urls: &[String], cx: &mut gpui::Context<T>) {
    let mut jobs: Vec<(String, Arc<dyn Fetcher>)> = vec![];
    fetch_pending(urls, |u, f| jobs.push((u, f)));
    for (url, f) in jobs {
        cx.spawn(async move |this, cx| {
            let u = url.clone();
            let got = cx.background_executor().spawn(async move { f.get(&u).ok() }).await;
            fetched(url, got);
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }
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
/// HTML, its loaded images, the width or the colours change.
pub fn picture(p: &Prepared, width: u32, ink: &Ink) -> (Picture, bool) {
    let l = look(&p.html, ink);
    let key = (p.html.clone(), p.pending.len(), width, format!("{ink:?}"));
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
