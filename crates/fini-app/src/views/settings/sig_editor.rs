//! Settings' signature editor (05 D3, D175, REQ-CMP-16): a WYSIWYG page
//! (`assets/signature-editor.html`) in a web view, with Gmail's toolbar.
//! Fini keeps the page's HTML as it changes; paste, drop and *Upload from
//! file* come to Fini, which sanitises them on the reader's allow-list and
//! keeps their images as files, and answers with HTML for the page to put
//! where the caret was. Save stores the sanitised HTML.
//!
//! The web view comes from a [`HostFactory`]: the app's is WebKit
//! ([`use_webkit`]); gpui tests install a fake and drive the page's
//! messages themselves.

use crate::compose::sig_images::{self, SigImages};
use crate::theme::{AccentRole, Theme};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;

/// The page, a template filled by [`page`].
pub const PAGE: &str = include_str!("../../../assets/signature-editor.html");

/// The editor's height in the Settings window, in points.
pub const HEIGHT: f32 = 300.0;

/// What a web view must do for the editor.
pub trait EditorHost {
    /// The platform view to embed (`None`: nothing to show, as in tests).
    fn view(&self) -> Option<NonNull<c_void>>;
    /// Run script in the page.
    fn eval(&self, js: &str);
    /// Paste from the pasteboard into the page (⌘V).
    fn paste(&self);
    /// `copy:`, `cut:` or `selectAll:` (⌘C, ⌘X, ⌘A).
    fn edit_action(&self, selector: &str);
}

/// Makes a host showing `page`, serving `fini-sig:` from the directory,
/// and calling back with each string the page posts.
pub type HostFactory = Rc<dyn Fn(&str, PathBuf, Box<dyn Fn(String)>) -> Option<Rc<dyn EditorHost>>>;

/// Chooses an image file for *Upload from file…* (tests answer at once).
pub type ImagePicker = Rc<dyn Fn() -> Option<PathBuf>>;

thread_local! {
    /// Where the editor's frame was last drawn (window points: x, y, w, h).
    static SURFACE: std::cell::Cell<Option<(f32, f32, f32, f32)>> = const { std::cell::Cell::new(None) };
    /// Whether the page may load `https:` images (a logo on the web). The
    /// editor's tests turn it off so no image is ever fetched.
    static REMOTE_IMAGES: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    static FACTORY: RefCell<Option<HostFactory>> = const { RefCell::new(None) };
    static PICKER: RefCell<Option<ImagePicker>> = const { RefCell::new(None) };
}

pub fn set_host_factory(f: Option<HostFactory>) {
    FACTORY.with(|x| *x.borrow_mut() = f);
}

/// Where the editor's frame was last drawn (screenshots composite the web
/// view's own snapshot there; the headless renderer draws no native view).
pub fn surface_bounds() -> Option<(f32, f32, f32, f32)> {
    SURFACE.with(|s| s.get())
}

pub fn note_surface(b: gpui::Bounds<gpui::Pixels>) {
    SURFACE.with(|s| s.set(Some((f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)))));
}

pub fn set_remote_images(on: bool) {
    REMOTE_IMAGES.with(|r| r.set(on));
}

pub fn host_factory() -> Option<HostFactory> {
    FACTORY.with(|x| x.borrow().clone())
}

/// Replace the system open panel (tests).
pub fn set_image_picker(f: Option<ImagePicker>) {
    PICKER.with(|x| *x.borrow_mut() = f);
}

pub fn image_picker() -> Option<ImagePicker> {
    PICKER.with(|x| x.borrow().clone())
}

struct WebKitHost(fini_platform::webedit::WebEditor);

impl EditorHost for WebKitHost {
    fn view(&self) -> Option<NonNull<c_void>> {
        NonNull::new(self.0.view_ptr())
    }
    fn eval(&self, js: &str) {
        self.0.eval(js, None);
    }
    fn paste(&self) {
        self.0.paste();
    }
    fn edit_action(&self, selector: &str) {
        self.0.edit_action(selector);
    }
}

/// The app's editor: a `WKWebView` (macOS).
pub fn use_webkit() {
    set_host_factory(Some(Rc::new(|page: &str, dir: PathBuf, on: Box<dyn Fn(String)>| {
        let w = fini_platform::webedit::WebEditor::new(page, dir, 640.0, HEIGHT as f64, on)?;
        Some(Rc::new(WebKitHost(w)) as Rc<dyn EditorHost>)
    })));
}

/// A message from the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageMsg {
    Ready,
    /// The page's HTML after any change.
    Change(String),
    /// Rich HTML pasted or dropped at marker `id`.
    Paste { id: String, html: String },
    /// An image file pasted or dropped at marker `id`, as a `data:` URL.
    Image { id: String, data: String },
    /// *Upload from file…* at marker `id`.
    Pick { id: String },
}

pub fn parse(raw: &str) -> Option<PageMsg> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    Some(match v.get("t")?.as_str()? {
        "ready" => PageMsg::Ready,
        "change" => PageMsg::Change(s("html")),
        "paste" => PageMsg::Paste { id: s("id"), html: s("html") },
        "image" => PageMsg::Image { id: s("id"), data: s("data") },
        "pick" => PageMsg::Pick { id: s("id") },
        _ => return None,
    })
}

/// A string as a JavaScript literal, safe inside a `<script>`.
pub fn js_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into()).replace('<', "\\u003c").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

/// The page in the theme's colours. `remote_images`: whether `https:`
/// images may load (the app: yes, a logo on the web; tests: never).
pub fn page(t: &Theme, remote_images: bool) -> String {
    let hex = |tok: &str| t.c(tok).to_hex();
    let nonce = format!("{:016x}", rand_seed());
    let img_src = if remote_images { "fini-sig: https: http: data: blob:" } else { "fini-sig: data: blob:" };
    let accent = t.accent(AccentRole::Selection).to_hex();
    PAGE.replace("{{NONCE}}", &nonce)
        .replace("{{IMG_SRC}}", img_src)
        .replace("{{SCHEME}}", if t.dark() { "dark" } else { "light" })
        .replace("{{BG}}", &hex("bg.raised"))
        .replace("{{FG}}", &hex("text.primary"))
        .replace("{{MUTED}}", &hex("text.tertiary"))
        .replace("{{BORDER}}", &hex("border.subtle"))
        .replace("{{BAR}}", &hex("bg.toolbar"))
        .replace("{{HOVER}}", &hex("bg.row.hover"))
        .replace("{{ON}}", &hex("bg.row.selected.inactive"))
        .replace("{{ACCENT}}", &accent)
        .replace("{{POP}}", &hex("bg.raised"))
}

fn rand_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish()
}

/// What an editor leaves when another signature is opened or Settings closes,
/// until it is opened again.
pub struct Unsaved {
    pub account: String,
    pub address: String,
    /// The stored signature the editing began with.
    pub was: String,
    html: String,
    stored: Vec<String>,
    /// It was open when Settings closed, and opens with it again.
    pub open: bool,
}

impl Unsaved {
    pub fn is_of(&self, account: &str, address: &str) -> bool {
        self.account == account && self.address.eq_ignore_ascii_case(address)
    }

    /// Whether `html` is the signature the editing began with. Fini may have
    /// put its own copy of a web image in meanwhile (D183).
    pub fn began_as(&self, html: &str) -> bool {
        let own = |h: &str| crate::compose::sig_fetch::localise(h).unwrap_or_else(|| h.to_string());
        own(&self.was) == own(html)
    }

    pub fn pictures(&self) -> Vec<String> {
        pictures(&self.html, &self.stored)
    }
}

fn pictures(html: &str, stored: &[String]) -> Vec<String> {
    sig_images::refs(html).into_iter().chain(stored.iter().cloned()).collect()
}

/// One open editor: which From address, the page's latest HTML, the host.
pub struct SigEditor {
    pub account: String,
    pub address: String,
    pub html: String,
    /// The stored signature it began with.
    was: String,
    pub ready: bool,
    pub images: SigImages,
    pub host: Option<Rc<dyn EditorHost>>,
    pub native: Option<gpui::NativeView>,
    /// Strings the page posted, not yet handled.
    pub inbox: Rc<RefCell<VecDeque<String>>>,
    /// Errors to show under the editor (an image that couldn't be kept).
    pub error: Option<String>,
    /// Images stored since it opened; the page may not have posted them yet.
    stored: Vec<String>,
}

impl SigEditor {
    /// Open an editor on `html` (the stored signature). `wake` is called
    /// whenever the page posts, so the window handles the inbox.
    pub fn open(account: &str, address: &str, html: &str, images: SigImages, t: &Theme, wake: Rc<dyn Fn()>) -> SigEditor {
        let inbox: Rc<RefCell<VecDeque<String>>> = Rc::default();
        let host = host_factory().and_then(|f| {
            let q = inbox.clone();
            let w = wake.clone();
            f(&page(t, REMOTE_IMAGES.with(|r| r.get())), images.dir().to_path_buf(), Box::new(move |m: String| {
                q.borrow_mut().push_back(m);
                w();
            }))
        });
        SigEditor { account: account.into(), address: address.into(), html: html.into(), was: html.into(), ready: false, images, host, native: None, inbox, error: None, stored: vec![] }
    }

    fn eval(&self, js: &str) {
        if let Some(h) = &self.host {
            h.eval(js);
        }
    }

    /// Handle every message waiting in the inbox; returns the markers of
    /// *Upload from file…* requests, for the window to show the open panel.
    pub fn drain(&mut self) -> Vec<String> {
        let raws: Vec<String> = self.inbox.borrow_mut().drain(..).collect();
        raws.iter().filter_map(|r| parse(r)).filter_map(|m| self.handle(m)).collect()
    }

    /// Act on one message from the page. A pick returns its marker so the
    /// window can show the open panel.
    pub fn handle(&mut self, m: PageMsg) -> Option<String> {
        match m {
            PageMsg::Ready => {
                self.ready = true;
                self.eval(&format!("fini.load({})", js_string(&self.html)));
            }
            PageMsg::Change(html) => self.html = html,
            PageMsg::Paste { id, html } => {
                // The reader's allow-list, images kept as files (D175).
                let clean = self.images.store_html(&html);
                self.fill(&id, &clean);
            }
            PageMsg::Image { id, data } => match sig_images::decode_data_url(&data).ok_or_else(|| "Not an image".to_string()).and_then(|b| self.images.put(&b)) {
                Ok(url) => self.fill(&id, &format!("<img src=\"{url}\" alt=\"\">")),
                Err(e) => {
                    self.error = Some(e);
                    self.fill(&id, "");
                }
            },
            PageMsg::Pick { id } => return Some(id),
        }
        None
    }

    /// The chosen file for marker `id` (`None`: the panel was cancelled).
    pub fn picked(&mut self, id: &str, path: Option<PathBuf>) {
        let Some(p) = path else {
            self.fill(id, "");
            return;
        };
        match std::fs::read(&p).map_err(|e| e.to_string()).and_then(|b| self.images.put(&b)) {
            Ok(url) => self.fill(id, &format!("<img src=\"{url}\" alt=\"\">")),
            Err(e) => {
                self.error = Some(e);
                self.fill(id, "");
            }
        }
    }

    /// The stored images this editor may still save.
    pub fn pictures(&self) -> Vec<String> {
        pictures(&self.html, &self.stored)
    }

    /// The editor goes: what was typed and not saved. The page sends its HTML
    /// with every change, so there is nothing to ask it for. `open`: [`Unsaved::open`].
    pub fn unsaved(mut self, open: bool) -> Option<Unsaved> {
        self.drain();
        (self.html != self.was).then(|| Unsaved { account: self.account, address: self.address, was: self.was, html: self.html, stored: self.stored, open })
    }

    /// Go on with `u`. Before the page is ready: it loads this text.
    pub fn again(&mut self, u: Unsaved) {
        (self.html, self.was, self.stored) = (u.html, u.was, u.stored);
    }

    fn fill(&mut self, id: &str, html: &str) {
        self.stored.extend(sig_images::refs(html));
        self.eval(&format!("fini.fill({}, {})", js_string(id), js_string(html)));
    }

    /// What Save stores: the page's HTML, sanitised, images as files.
    pub fn stored_html(&mut self) -> String {
        for id in self.drain() {
            self.fill(&id, "");
        }
        self.images.store_html(&self.html)
    }
}
