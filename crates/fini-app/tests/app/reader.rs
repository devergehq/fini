//! Reader-pane view tests (RDR) through GPUI's VisualTestContext.
//!
//! fini-render and fini-mime test the pipeline as logic; these tests drive
//! the drawn reader: the Blitz bitmap in the window, clicks in it, the banner,
//! the toggles, the panels, keys and AccessKit. No network: the fetcher is a
//! counting stub, and remote content is blocked unless a test allows it.

use gpui::{point, px, size, Bounds, Modifiers, Pixels, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext};
use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::reader::state::{ReaderState, MIN_BODY_WIDTH};
use fini_app::reader::{self as reader, MemorySource};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::Mailbox;
use fini_app::theme::Appearance;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::class::MailClass;
use fini_core::ids::{MessageId, ThreadId};
use fini_core::label::Label;
use fini_render::darkmode::DarkToggle;
use fini_render::fetch::Fetcher;
use fini_render::reader::Body;
use fini_render::render::{HtmlEngine, RenderError, RenderRequest, RenderedBody};
use fini_render::thread::CardState;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A 1×1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// Counts requests; never touches the network.
#[derive(Clone, Default)]
struct CountingFetcher(Arc<AtomicUsize>);

impl Fetcher for CountingFetcher {
    fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(PNG.to_vec())
    }
}

/// An HTML message.
fn html(from: &str, subject: &str, extra_headers: &str, body: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: me@example.com\r\nSubject: {subject}\r\nMessage-ID: <{}@vendor.example>\r\n{extra_headers}MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body style=\"margin:0\">{body}</body></html>\r\n",
        subject.replace(' ', "-")
    )
    .into_bytes()
}

fn dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("fini-reader-test-{name}-{}", std::process::id()))
}

/// Threads `t1..tn`, each with one message whose raw source is `raws[i]`.
fn mailbox(raws: &[Vec<u8>]) -> (Mailbox, MemorySource) {
    let mut b = Builder::default().account("a1", "PER", "me@example.com");
    let mut src = MemorySource::default();
    for (i, raw) in raws.iter().enumerate() {
        let t = format!("t{}", i + 1);
        b = b.thread("a1", &t, "Vendor", &format!("Subject {}", i + 1), MailClass::Important, &[]);
        src.insert(MessageId::new(format!("{t}-m1")), raw.clone());
    }
    (b.build(), src)
}

struct Opened<'a> {
    view: gpui::Entity<MainView>,
    vcx: &'a mut VisualTestContext,
    shared: SharedRef,
    fetches: Arc<AtomicUsize>,
}

impl Opened<'_> {
    /// What was downloaded, once nothing more is to come.
    fn fetched(&self) -> usize {
        reader::states().iter().for_each(|s| s.borrow().downloads_done());
        self.fetches.load(Ordering::SeqCst)
    }
}

fn open_with<'a>(cx: &'a mut TestAppContext, mb: Mailbox, src: MemorySource, name: &str, dark: bool) -> Opened<'a> {
    open_scaled(cx, mb, src, name, dark, 1.0, 1300.)
}

/// [`open_with`] at a bitmap scale (2.0 is Retina, as the app ships) and window width.
fn open_scaled<'a>(cx: &'a mut TestAppContext, mb: Mailbox, src: MemorySource, name: &str, dark: bool, scale: f32, width: f32) -> Opened<'a> {
    let fetches = Arc::new(AtomicUsize::new(0));
    let f = CountingFetcher(fetches.clone());
    reader::configure(|s| {
        s.source = Box::new(src);
        s.fetcher = std::sync::Arc::new(f);
        s.scale = scale;
        s.deadline = Duration::from_secs(30);
        s.export_dir = dir(name);
        s.export = fini_render::export::BrowserExport::new(dir(name));
    });
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let s3 = shared.clone();
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    if dark {
        view.update(vcx, |v, cx| v.system_appearance_changed(gpui::WindowAppearance::Dark, cx));
    }
    vcx.simulate_resize(size(px(width), px(900.)));
    vcx.run_until_parked();
    Opened { view, vcx, shared, fetches }
}

fn open<'a>(cx: &'a mut TestAppContext, raws: &[Vec<u8>], name: &str) -> Opened<'a> {
    let (mb, src) = mailbox(raws);
    open_with(cx, mb, src, name, false)
}

fn state() -> Rc<RefCell<ReaderState>> {
    reader::states().last().cloned().expect("a reader")
}

fn redraw(o: &mut Opened) {
    o.vcx.update(|w, _| w.refresh());
    o.vcx.run_until_parked();
}

/// A point inside a body, in its own logical coordinates.
fn at(b: Bounds<Pixels>, x: f32, y: f32) -> gpui::Point<Pixels> {
    point(b.origin.x + px(x), b.origin.y + px(y))
}

/// Put key focus in the reading pane (09's Reader context).
fn focus_reader(o: &mut Opened) {
    o.view.update(o.vcx, |v, cx| {
        v.model.focus = fini_app::views::main::model::Pane::Reader;
        cx.notify();
    });
    o.vcx.run_until_parked();
}

fn ran_after(o: &mut Opened, keys: &str) -> Vec<String> {
    let before = o.view.read_with(o.vcx, |v, _| v.model.ran.len());
    o.vcx.simulate_keystrokes(keys);
    o.vcx.run_until_parked();
    o.view.read_with(o.vcx, |v, _| v.model.ran[before..].to_vec())
}

fn body_html(text: &str) -> String {
    format!("<div style=\"height:300px;font-size:20px\"><p>{text}</p></div>")
}

#[gpui::test]
fn rdr_06_keys_reach_keymap_first_press_after_click_in_body(cx: &mut TestAppContext) {
    let raws: Vec<Vec<u8>> = (1..=4).map(|i| html("Vendor <billing@vendor.com>", &format!("S{i}"), "", &body_html(&format!("Body {i}")))).collect();
    let mut o = open(cx, &raws, "rdr06");
    for (key, want) in [("j", "fini.next"), ("k", "fini.previous"), ("h", "fini.view.metadata"), ("cmd-k", "fini.palette"), ("e", "fini.done")] {
        let body = o.vcx.debug_bounds("reader-body-0").expect("an HTML body is drawn");
        o.vcx.simulate_click(at(body, 40., 40.), Modifiers::none());
        o.vcx.run_until_parked();
        assert!(o.view.read_with(o.vcx, |v, _| v.model.overlay.is_none()), "the click opened nothing");
        let ran = ran_after(&mut o, key);
        assert_eq!(ran, vec![want.to_string()], "{key}: one press, one action");
        if key == "h" {
            assert!(state().borrow().metadata, "H opened the metadata panel");
        }
        if key == "cmd-k" {
            assert!(o.vcx.debug_bounds("palette").is_some(), "palette open on the first press");
            o.vcx.simulate_keystrokes("escape");
            o.vcx.run_until_parked();
        }
    }
    // E took effect: a thread left the inbox.
    assert!(o.shared.borrow().mailbox.threads.iter().any(|t| !o.shared.borrow().mailbox.in_inbox(&t.id)));
}

#[gpui::test]
fn rdr_07_palette_over_reader_drawn_whole_body_never_blank(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <billing@vendor.com>", "Invoice", "", &body_html("Invoice body"))];
    let mut o = open(cx, &raws, "rdr07");
    let window = Bounds { origin: point(px(0.), px(0.)), size: size(px(1300.), px(900.)) };
    let body0 = o.vcx.debug_bounds("reader-body-0").expect("body");
    let paints0 = state().borrow().paints;
    assert!(paints0 >= 1);
    {
        // The body is the Blitz bitmap, sized to its content (no inner scroll), with text painted.
        let st = state();
        let st = st.borrow();
        let (w, h) = st.cards[0].painted_size().expect("an HTML body");
        assert_eq!((w as f32, h as f32), (f32::from(body0.size.width), f32::from(body0.size.height)));
        let drawn: Vec<_> = st.cards[0].strips.values().map(|s| s.as_ref().expect("painted")).collect();
        assert!(drawn.iter().all(|d| d.size(0).width.0 as u32 == w));
        assert_eq!(drawn.iter().map(|d| d.size(0).height.0 as u32).sum::<u32>(), h, "all of it");
        let inked = drawn.iter().any(|d| d.as_bytes(0).unwrap().chunks_exact(4).any(|p| p[2] < 128 && p[3] > 0));
        assert!(inked, "text painted into the bitmap");
    }
    // Open: every frame has the palette whole and the body drawn, unrepainted.
    o.vcx.simulate_keystrokes("cmd-k");
    for _ in 0..3 {
        redraw(&mut o);
        let p = o.vcx.debug_bounds("palette").expect("palette drawn");
        assert!(window.contains(&p.origin) && window.contains(&p.bottom_right()), "palette whole: {p:?}");
        let reader = o.vcx.debug_bounds("reader").unwrap();
        assert!(p.intersects(&reader), "the palette overlaps the reading pane");
        assert_eq!(o.vcx.debug_bounds("reader-body-0"), Some(body0), "body drawn under the palette");
        assert_eq!(state().borrow().paints, paints0, "no re-render, so no blank frame");
    }
    // Close.
    o.vcx.simulate_keystrokes("escape");
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("palette").is_none());
    assert_eq!(o.vcx.debug_bounds("reader-body-0"), Some(body0));
    assert_eq!(state().borrow().paints, paints0);
    // The shortcut overlay behaves the same.
    o.vcx.simulate_keystrokes("?");
    redraw(&mut o);
    assert!(o.view.read_with(o.vcx, |v, _| v.model.overlay.is_some()), "shortcut overlay open");
    assert_eq!(o.vcx.debug_bounds("reader-body-0"), Some(body0));
    assert_eq!(state().borrow().paints, paints0);
}

fn a11y_nodes(o: &mut Opened) -> serde_json::Value {
    o.vcx.simulate_accessibility_activation();
    redraw(o);
    let json = o.vcx.update(|w, _| w.debug_a11y_tree_json()).expect("a11y tree");
    serde_json::from_str(&json).unwrap()
}

/// Every object node whose `label` is `label`, as JSON text.
fn find_labelled(v: &serde_json::Value, label: &str, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(m) => {
            if m.get("label").and_then(|l| l.as_str()) == Some(label) {
                let mut own = m.clone();
                own.remove("children");
                out.push(serde_json::Value::Object(own).to_string());
            }
            m.values().for_each(|x| find_labelled(x, label, out));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|x| find_labelled(x, label, out)),
        _ => {}
    }
}

#[gpui::test]
fn rdr_28_accesskit_exposes_body_text_in_document_order(cx: &mut TestAppContext) {
    let invoice = "<h1>Invoice 4471</h1><p>Thank you for your order.</p><table><tr><td>Widget</td><td>12.00</td></tr><tr><td>Total</td><td>12.00</td></tr></table><p>Pay by Friday.</p>";
    let raws = vec![html("Vendor <billing@vendor.com>", "Invoice", "", invoice)];
    let mut o = open(cx, &raws, "rdr28");
    let tree = a11y_nodes(&mut o);
    let mut nodes = Vec::new();
    find_labelled(&tree, "Message body", &mut nodes);
    assert_eq!(nodes.len(), 1, "one body node: {nodes:?}");
    let node = &nodes[0];
    assert!(node.contains("Document"), "role Document: {node}");
    let order = ["Invoice 4471", "Thank you for your order.", "Widget", "12.00", "Total", "Pay by Friday."];
    let mut last = 0;
    for w in order {
        let i = node[last..].find(w).map(|i| i + last).unwrap_or_else(|| panic!("{w:?} missing or out of order in {node}"));
        last = i + w.len();
    }
}

/// `n` messages in thread `t1`, message k (1-based) unread when `unread(k)`.
fn long_thread(n: usize, unread: impl Fn(usize) -> bool) -> (Mailbox, MemorySource) {
    let (mut mb, mut src) = mailbox(&[html("Vendor <billing@vendor.com>", "M1", "", "<p>one</p>")]);
    let first = mb.messages[&MessageId::new("t1-m1")].clone();
    let t = ThreadId::new("t1");
    let mut ids = vec![];
    for k in 1..=n {
        let mut m = first.clone();
        m.id = MessageId::new(format!("t1-m{k}"));
        m.date_ms = 10_000 + k as i64;
        m.labels.remove(&Label::Unread);
        if unread(k) {
            m.labels.insert(Label::Unread);
        }
        src.insert(m.id.clone(), format!("From: billing@vendor.com\r\nSubject: M{k}\r\nContent-Type: text/plain\r\n\r\nMessage {k}\r\n").into_bytes());
        ids.push(m.id.clone());
        mb.messages.insert(m.id.clone(), m);
    }
    let th = mb.threads.iter_mut().find(|x| x.id == t).unwrap();
    th.messages = ids;
    th.last_date_ms = 10_000 + n as i64;
    mb.reindex();
    (mb, src)
}

fn drawn(o: &mut Opened, names: &[&'static str]) -> usize {
    names.iter().filter(|s| o.vcx.debug_bounds(s).is_some()).count()
}

const LINES: [&str; 10] = ["reader-card-line-0", "reader-card-line-1", "reader-card-line-2", "reader-card-line-3", "reader-card-line-4", "reader-card-line-5", "reader-card-line-6", "reader-card-line-7", "reader-card-line-8", "reader-card-line-9"];
const CARDS: [&str; 10] = ["reader-card-0", "reader-card-1", "reader-card-2", "reader-card-3", "reader-card-4", "reader-card-5", "reader-card-6", "reader-card-7", "reader-card-8", "reader-card-9"];

#[gpui::test]
fn rdr_01_view_draws_collapsed_lines_and_expanded_cards(cx: &mut TestAppContext) {
    let (mb, src) = long_thread(10, |_| false);
    let mut o = open_with(cx, mb, src, "rdr01a", false);
    assert_eq!((drawn(&mut o, &LINES), drawn(&mut o, &CARDS)), (9, 1));
    assert!(o.vcx.debug_bounds("reader-card-9").is_some());
    assert_eq!(state().borrow().focus, 9);
}

#[gpui::test]
fn rdr_01_view_unread_7_to_10_expanded_focus_on_7(cx: &mut TestAppContext) {
    let (mb, src) = long_thread(10, |k| k >= 7);
    let mut o = open_with(cx, mb, src, "rdr01b", false);
    assert_eq!((drawn(&mut o, &LINES), drawn(&mut o, &CARDS)), (6, 4));
    assert_eq!(state().borrow().focus, 6, "message 7");
    // A collapsed line expands on click.
    let l = o.vcx.debug_bounds("reader-card-line-0").unwrap();
    o.vcx.simulate_click(l.center(), Modifiers::none());
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("reader-card-0").is_some());
}

const LINKS: &str = "<a href=\"https://example.net/pay\" style=\"display:block;height:60px;font-size:30px\">paypal.com</a>\
<a href=\"https://example.org/ok\" style=\"display:block;height:60px;font-size:30px\">example.org</a>\
<a href=\"mailto:help@vendor.com?subject=Order%2012&amp;cc=desk@vendor.com\" style=\"display:block;height:60px;font-size:30px\">Write to us</a>";

#[gpui::test]
fn rdr_17_rdr_18_body_clicks_go_through_link_handler(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <billing@vendor.com>", "Links", "", LINKS)];
    let mut o = open(cx, &raws, "rdr17");
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    // Lookalike: a confirmation naming the real host, nothing opened yet.
    o.vcx.simulate_click(at(body, 30., 30.), Modifiers::none());
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("link-confirm").is_some(), "confirmation shown");
    assert!(o.vcx.opened_url().is_none());
    let tree = a11y_nodes(&mut o);
    let mut n = Vec::new();
    find_labelled(&tree, "This link goes to example.net, not paypal.com.", &mut n);
    assert_eq!(n.len(), 1, "names the real target");
    let open_b = o.vcx.debug_bounds("link-confirm-open").unwrap();
    o.vcx.simulate_click(open_b.center(), Modifiers::none());
    redraw(&mut o);
    assert_eq!(o.vcx.opened_url().as_deref(), Some("https://example.net/pay"));
    assert!(o.vcx.debug_bounds("link-confirm").is_none());
    // Matching text: opens with no prompt; the message stays displayed.
    o.vcx.simulate_click(at(body, 30., 90.), Modifiers::none());
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("link-confirm").is_none());
    assert_eq!(o.vcx.opened_url().as_deref(), Some("https://example.org/ok"));
    assert!(o.vcx.debug_bounds("reader-body-0").is_some(), "the renderer never navigates");
    // mailto: goes to Fini compose, not the browser.
    let windows = o.vcx.update(|_, cx| cx.windows().len());
    o.vcx.simulate_click(at(body, 30., 150.), Modifiers::none());
    redraw(&mut o);
    assert_eq!(o.view.read_with(o.vcx, |v, _| v.model.ran.last().cloned()).as_deref(), Some("fini.mailto"));
    assert_eq!(o.vcx.update(|_, cx| cx.windows().len()), windows + 1, "compose window opened for mailto:");
    let shared = o.view.read_with(o.vcx, |v, _| v.model.shared.clone());
    let eng = fini_app::compose::engine(&shared);
    let eng = eng.borrow();
    let c: Vec<_> = eng.composers.values().map(|c| (c.to.as_str(), c.cc.as_str(), c.subject.as_str())).collect();
    assert_eq!(c, [("help@vendor.com", "desk@vendor.com", "Order 12")], "filled from the link");
    assert_eq!(o.vcx.opened_url().as_deref(), Some("https://example.org/ok"), "nothing sent to the browser");
}

const REMOTE: &str = "<p>News</p><img src=\"https://img.vendor-cdn.com/a.png\" width=\"100\" height=\"100\"><img src=\"https://img.vendor-cdn.com/b.png\" width=\"100\" height=\"100\">";

#[gpui::test]
fn rdr_10_rdr_11_banner_drawn_and_choices_load_in_place(cx: &mut TestAppContext) {
    let raws = vec![
        html("Vendor <news@vendor.com>", "One", "", REMOTE),
        html("Vendor <news@vendor.com>", "Two", "", REMOTE),
    ];
    let mut o = open(cx, &raws, "rdr11");
    assert!(o.vcx.debug_bounds("remote-banner-0").is_some(), "banner drawn");
    assert_eq!(o.fetched(), 0, "nothing fetched on open");
    let tree = a11y_nodes(&mut o);
    let mut n = Vec::new();
    find_labelled(&tree, &format!("2 remote resources blocked. {}", fini_render::remote::IP_NOTE), &mut n);
    assert_eq!(n.len(), 1, "banner states the IP-address note");
    for k in ["remote-choice-0-0", "remote-choice-0-1", "remote-choice-0-2"] {
        assert!(o.vcx.debug_bounds(k).is_some(), "{k}");
    }
    let thread0 = state().borrow().thread.clone();
    let paints = state().borrow().paints;
    // "Always from this sender": loads in place, without reopening.
    let c = o.vcx.debug_bounds("remote-choice-0-1").unwrap();
    o.vcx.simulate_click(c.center(), Modifiers::none());
    redraw(&mut o);
    assert_eq!(o.fetched(), 2);
    assert!(o.vcx.debug_bounds("remote-banner-0").is_none());
    assert_eq!(state().borrow().thread, thread0, "same message, not reopened");
    assert!(state().borrow().paints > paints, "re-rendered in place");
    // A second message from the sender loads without a banner.
    o.vcx.simulate_keystrokes("j");
    redraw(&mut o);
    assert_ne!(state().borrow().thread, thread0);
    assert!(o.vcx.debug_bounds("remote-banner-0").is_none());
    assert_eq!(o.fetched(), 4);
}

#[gpui::test]
fn rdr_11_load_once_does_not_persist(cx: &mut TestAppContext) {
    let raws = vec![
        html("Vendor <news@vendor.com>", "One", "", REMOTE),
        html("Vendor <news@vendor.com>", "Two", "", REMOTE),
    ];
    let mut o = open(cx, &raws, "rdr11b");
    let c = o.vcx.debug_bounds("remote-choice-0-0").unwrap();
    o.vcx.simulate_click(c.center(), Modifiers::none());
    redraw(&mut o);
    assert_eq!(o.fetched(), 2);
    assert!(o.vcx.debug_bounds("remote-banner-0").is_none());
    o.vcx.simulate_keystrokes("j");
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("remote-banner-0").is_some(), "load once is this message only");
    assert_eq!(o.fetched(), 2);
    // ⇧⌘I (Reader context) loads the focused message's content.
    focus_reader(&mut o);
    o.vcx.simulate_keystrokes("cmd-shift-i");
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("remote-banner-0").is_none());
    assert_eq!(o.fetched(), 4);
}

#[gpui::test]
fn rdr_14_original_colours_command_re_renders_in_place(cx: &mut TestAppContext) {
    let designed = "<table bgcolor=\"white\" style=\"background-color:white\"><tr><td style=\"color:black\">Designed newsletter</td></tr></table>";
    let raws = vec![html("Vendor <news@vendor.com>", "Designed", "", designed)];
    let (mb, src) = mailbox(&raws);
    let mut o = open_with(cx, mb, src, "rdr14", true);
    assert_eq!(o.shared.borrow().theme().appearance, Appearance::Dark);
    let plan = |st: &ReaderState| st.cards[0].body.as_ref().and_then(|b| b.dark.clone()).unwrap();
    let before = plan(&state().borrow());
    assert_eq!(before.toggle, DarkToggle::Original);
    assert!(before.paper_card, "designed mail on a light card");
    let paints = state().borrow().paints;
    focus_reader(&mut o);
    o.vcx.simulate_keystrokes("cmd-alt-shift-d");
    redraw(&mut o);
    let after = plan(&state().borrow());
    assert_eq!(after.toggle, DarkToggle::Adapted);
    assert!(after.theme_css.is_some() && !after.paper_card, "re-rendered in theme colours");
    assert!(state().borrow().paints > paints);
    // The card's button runs the same command back.
    let b = o.vcx.debug_bounds("original-colours-0").expect("toggle drawn in dark mode");
    o.vcx.simulate_click(b.center(), Modifiers::none());
    redraw(&mut o);
    assert_eq!(plan(&state().borrow()).toggle, DarkToggle::Original);
}

#[gpui::test]
fn rdr_14_setting_chooses_state_new_messages_open_in(cx: &mut TestAppContext) {
    let designed = "<table bgcolor=\"white\"><tr><td>Designed</td></tr></table>";
    let raws = vec![html("Vendor <news@vendor.com>", "Designed", "", designed)];
    let (mb, src) = mailbox(&raws);
    reader::configure(|s| s.dark_default = DarkToggle::Adapted);
    let _o = open_with(cx, mb, src, "rdr14b", true);
    assert_eq!(state().borrow().cards[0].body.as_ref().unwrap().dark.as_ref().unwrap().toggle, DarkToggle::Adapted);
}

const AUTH: &str = "Return-Path: <bounce@vendor.com>\r\n\
Received: by mx.google.com with SMTP id x1; Tue, 10 Dec 2026 09:00:30 -0800\r\n\
Authentication-Results: mx.google.com;\r\n       dkim=pass header.i=@vendor.com header.s=s1 header.b=AAA;\r\n       dkim=pass header.i=@esp.example header.s=s2 header.b=BBB;\r\n       spf=pass smtp.mailfrom=bounce@vendor.com;\r\n       dmarc=pass (p=REJECT) header.from=vendor.com\r\n\
Received: from mail.vendor.com (mail.vendor.com [203.0.113.5]) by mx.google.com; Tue, 10 Dec 2026 09:00:20 -0800\r\n\
Reply-To: pay@other.net\r\n";

#[gpui::test]
fn rdr_19_rdr_23_rdr_24_metadata_panel_view(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <billing@vendor.com>", "Bill", AUTH, "<p>Your bill</p>")];
    let mut o = open(cx, &raws, "rdr19");
    // REQ-RDR-24: the card header highlights the Reply-To domain.
    assert!(o.vcx.debug_bounds("reply-to-mismatch-0").is_some());
    assert!(o.vcx.debug_bounds("metadata-panel").is_none());
    o.vcx.simulate_keystrokes("h");
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("metadata-panel").is_some(), "H opens the panel");
    let tree = a11y_nodes(&mut o);
    let text = tree.to_string();
    assert!(text.contains("DKIM PASS d=vendor.com s=s1") && text.contains("DKIM PASS d=esp.example s=s2"), "two DKIM rows: {text}");
    assert!(text.contains("SPF PASS smtp.mailfrom=bounce@vendor.com · provider only"), "SPF provider only");
    assert!(text.contains("DMARC PASS header.from=vendor.com"));
    // REQ-RDR-23: copy puts exactly the header value on the clipboard; a missing one is "none".
    let b = o.vcx.debug_bounds("copy-Message-ID").unwrap();
    o.vcx.simulate_click(b.center(), Modifiers::none());
    assert_eq!(o.vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("<Bill@vendor.example>"));
    // D134: a header the message lacks is left out of the grid; the panel's data reads "none".
    assert!(o.vcx.debug_bounds("copy-List-Id").is_none(), "absent List-Id not drawn");
    let p = state().borrow().metadata_panel().unwrap();
    assert_eq!(p.field("List-Id").unwrap().display, "none");
    assert!(p.reply_to_mismatch && p.field("Reply-To").unwrap().highlighted, "highlighted in the panel too");
    o.vcx.simulate_keystrokes("h");
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("metadata-panel").is_none(), "H toggles it closed");
}

#[gpui::test]
fn rdr_25_raw_source_view_exact_mode_is_the_raw_bytes(cx: &mut TestAppContext) {
    let raw = html("Vendor <billing@vendor.com>", "Raw", "Content-Transfer-Encoding: quoted-printable\r\n", "<p>caf=C3=A9 =3D ok</p>");
    let mut o = open(cx, std::slice::from_ref(&raw), "rdr25");
    o.vcx.simulate_keystrokes("cmd-alt-u");
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("raw-source").is_some(), "raw source drawn");
    assert!(o.vcx.debug_bounds("reader-body-0").is_none(), "in place of the cards");
    let b = o.vcx.debug_bounds("raw-mode").unwrap();
    o.vcx.simulate_click(b.center(), Modifiers::none());
    redraw(&mut o);
    {
        let st = state();
        let st = st.borrow();
        let r = st.raw.as_ref().unwrap();
        assert_eq!(r.mode, fini_mime::raw::RawMode::Exact);
        assert_eq!(r.source.exact(), &raw[..], "byte-identical");
    }
    let tree = a11y_nodes(&mut o);
    let mut n = Vec::new();
    find_labelled(&tree, "Raw source, Exact", &mut n);
    assert_eq!(n.len(), 1);
    assert!(n[0].contains("caf=C3=A9 =3D ok"), "exact text shown undecoded");
}

#[gpui::test]
fn rdr_29_opening_marks_read_off_the_undo_stack_and_shift_u_restores_unread(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <billing@vendor.com>", "Unread", "", "<p>Hi</p>")];
    let mut o = open(cx, &raws, "rdr29");
    let t = ThreadId::new("t1");
    assert!(!o.shared.borrow().mailbox.is_unread(&t), "opened → read");
    assert!(o.shared.borrow().mailbox.undo.is_empty(), "the automatic mark-read is not an undo entry (D127)");
    o.vcx.simulate_keystrokes("u");
    redraw(&mut o);
    assert!(!o.shared.borrow().mailbox.is_unread(&t), "U (Undo) has nothing to undo");
    o.vcx.simulate_keystrokes("shift-u");
    redraw(&mut o);
    assert!(o.shared.borrow().mailbox.is_unread(&t), "Shift-U restores UNREAD");
}

#[gpui::test]
fn rdr_29_cmd_z_after_done_undoes_the_done_not_the_next_mark_read(cx: &mut TestAppContext) {
    let a = html("Vendor <billing@vendor.com>", "First", "", "<p>One</p>");
    let b = html("Vendor <billing@vendor.com>", "Second", "", "<p>Two</p>");
    let mut o = open(cx, &[a, b], "rdr29c");
    let (t1, t2) = (ThreadId::new("t1"), ThreadId::new("t2"));
    let undo_before = o.shared.borrow().mailbox.undo.len();
    o.vcx.simulate_keystrokes("e");
    redraw(&mut o);
    assert!(!o.shared.borrow().mailbox.is_unread(&t2), "Done opened the next thread and marked it read");
    assert_eq!(o.shared.borrow().mailbox.undo.len(), undo_before + 1, "only the Done is on the undo stack");
    assert_eq!(o.shared.borrow().mailbox.undo_title(), "Undo Done");
    o.vcx.simulate_keystrokes("cmd-z");
    redraw(&mut o);
    let s = o.shared.borrow();
    assert!(s.mailbox.in_inbox(&t1), "Cmd-Z restored the Done thread");
    assert!(!s.mailbox.is_unread(&t2), "the automatic mark-read was not undone");
}

#[gpui::test]
fn rdr_29_manual_setting_leaves_unread(cx: &mut TestAppContext) {
    reader::configure(|s| s.mark_read = fini_render::readstate::MarkRead::Manually);
    let raws = vec![html("Vendor <billing@vendor.com>", "Unread", "", "<p>Hi</p>")];
    let o = open(cx, &raws, "rdr29b");
    assert!(o.shared.borrow().mailbox.is_unread(&ThreadId::new("t1")));
}

#[gpui::test]
fn rdr_32_open_in_browser_warns_exports_and_quit_deletes(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <news@vendor.com>", "Export", "", REMOTE)];
    let mut o = open(cx, &raws, "rdr32");
    let d = dir("rdr32");
    let b = o.vcx.debug_bounds("open-in-browser-0").unwrap();
    o.vcx.simulate_click(b.center(), Modifiers::none());
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("export-warning").is_some(), "warns first");
    assert!(!d.exists(), "nothing written before the warning is accepted");
    let ok = o.vcx.debug_bounds("export-open").unwrap();
    o.vcx.simulate_click(ok.center(), Modifiers::none());
    redraw(&mut o);
    let path = state().borrow().last_export.clone().expect("exported");
    assert!(path.starts_with(&d));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700);
    }
    let html = std::fs::read_to_string(&path).unwrap();
    assert!(html.contains("default-src 'none'") && !html.contains("https://img.vendor-cdn.com"), "CSP and remote refs blocked");
    assert_eq!(o.vcx.opened_url(), Some(format!("file://{}", path.display())));
    assert_eq!(o.fetched(), 0);
    // The cleanup is app-level: it survives the window closing, and runs on quit.
    o.vcx.update(|w, _| w.remove_window());
    o.vcx.run_until_parked();
    assert!(path.exists(), "a browser may still be showing it until Fini quits");
    cx.quit();
    assert!(!d.exists(), "deleted on quit");
}

#[test]
fn rdr_32_launch_deletes_previous_session_exports() {
    let stale = reader::export_root().join("999999");
    {
        let _seeding = reader::export_root_lock();
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("message-1.html"), "old").unwrap();
    }
    // A fresh app (its first use of the reader) cleans up.
    std::thread::spawn(|| drop(reader::shared())).join().unwrap();
    assert!(!stale.exists());
}

/// A second copy of Fini starts while another has a page open in the browser.
#[test]
fn rdr_32_launch_keeps_the_exports_of_a_fini_that_still_runs() {
    use std::process::{Command, Stdio};
    let run = || Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let (mut other, mut over) = (run(), run());
    drop(over.stdin.take());
    over.wait().unwrap();
    let page = |name: String| reader::export_root().join(name).join("message-1.html");
    let (open, left, no_session) = (page(other.id().to_string()), page(over.id().to_string()), page(format!("notes-{}", other.id())));
    {
        let _seeding = reader::export_root_lock();
        for p in [&open, &left, &no_session] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "page").unwrap();
        }
    }
    std::thread::spawn(|| drop(reader::shared())).join().unwrap();
    let there = [&open, &left, &no_session].map(|p| p.exists());
    for p in [&open, &no_session] {
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
    drop(other.stdin.take());
    other.wait().unwrap();
    assert_eq!(there, [true, false, true], "still running, over, no session's folder");
}

/// A renderer that always fails (REQ-RDR-08's injected error).
struct Failing;

impl HtmlEngine for Failing {
    fn render(&self, _: RenderRequest, _: Duration) -> Result<Box<dyn RenderedBody>, RenderError> {
        Err(RenderError::Failed("injected".into()))
    }
}

#[gpui::test]
fn rdr_08_failed_render_draws_simplified_view_chip(cx: &mut TestAppContext) {
    reader::configure(|s| s.engine = Box::new(Failing));
    let raws = vec![html("Vendor <billing@vendor.com>", "Fallback", "", "<p>Still readable text</p>")];
    let mut o = open(cx, &raws, "rdr08");
    assert!(o.vcx.debug_bounds("simplified-chip-0").is_some(), "chip drawn");
    assert!(matches!(state().borrow().cards[0].body.as_ref().unwrap().body, Body::Simplified(_)));
    let tree = a11y_nodes(&mut o);
    let mut n = Vec::new();
    find_labelled(&tree, "Message body", &mut n);
    assert!(n[0].contains("Still readable text"));
    assert_eq!(state().borrow().cards[0].state, CardState::Expanded);
}


/// Dragging across paragraphs of a text body selects them; R then quotes only
/// the selection, through `engine.reader_selection` (REQ-CMP-21).
#[gpui::test]
fn cmp_21_drag_selection_in_reader_limits_the_reply_quote(cx: &mut TestAppContext) {
    let raw = b"From: Kate <kate@client.example>\r\nTo: me@example.com\r\nSubject: Plan\r\nMessage-ID: <plan@client.example>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHi there.\r\n\r\nFirst point to quote.\r\n\r\nSecond point to quote.\r\n\r\nRegards, Kate\r\n".to_vec();
    let mut o = open(cx, std::slice::from_ref(&raw), "cmp21");
    let eng = fini_app::compose::engine(&o.shared);
    let stored = crate::compose::whole_source::stored();
    stored.seal("t1-m1", std::str::from_utf8(&raw).unwrap());
    redraw(&mut o);
    let ps = state().borrow_mut().paragraphs(0);
    let idx = |s: &str| ps.iter().position(|p| p.trim() == s).expect(s);
    let p1 = o.vcx.debug_bounds(Box::leak(format!("reader-para-0-{}", idx("First point to quote.")).into_boxed_str())).expect("paragraphs are drawn");
    let p2 = o.vcx.debug_bounds(Box::leak(format!("reader-para-0-{}", idx("Second point to quote.")).into_boxed_str())).expect("paragraph 2");
    o.vcx.simulate_mouse_down(p1.center(), gpui::MouseButton::Left, Modifiers::none());
    o.vcx.simulate_mouse_up(p2.center(), gpui::MouseButton::Left, Modifiers::none());
    o.vcx.run_until_parked();
    assert_eq!(state().borrow().selection.as_deref(), Some("First point to quote.\n\nSecond point to quote."));
    assert!(state().borrow().is_selected(0, idx("Second point to quote.")) && !state().borrow().is_selected(0, idx("Hi there.")), "drawn highlighted");
    // A click without a drag clears it; a fresh drag selects again.
    o.vcx.simulate_click(p1.center(), Modifiers::none());
    o.vcx.run_until_parked();
    assert_eq!(state().borrow().selection, None);
    o.vcx.simulate_mouse_down(p1.center(), gpui::MouseButton::Left, Modifiers::none());
    o.vcx.simulate_mouse_up(p2.center(), gpui::MouseButton::Left, Modifiers::none());
    o.vcx.run_until_parked();
    o.view.update(o.vcx, |v, _| {
        v.model.run("fini.reply");
    });
    o.vcx.run_until_parked();
    fini_app::integration::runtime::runtime().block_on(fini_app::compose::pump(&eng));
    fini_app::compose::fill_arrived(&o.shared, &eng);
    let e = eng.borrow();
    let q = e.composers.values().last().and_then(|c| c.quote.as_ref()).expect("a reply with a quote");
    assert!(q.text.contains("First point to quote.") && q.text.contains("Second point to quote."), "{}", q.text);
    assert!(!q.text.contains("Hi there") && !q.text.contains("Regards"), "only the selection: {}", q.text);
    assert_eq!(state().borrow().selection, None, "taken by the reply");
}

/// A search's matched words are drawn highlighted in the result row's
/// subject and snippet and in the opened message's text body (REQ-SRC-12).
#[gpui::test]
fn src_12_search_terms_drawn_highlighted_in_rows_and_reader(cx: &mut TestAppContext) {
    let raw = b"From: Kate <kate@client.example>\r\nTo: me@example.com\r\nSubject: Subject 1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThe quarterly figures.\r\n\r\nNothing else here.\r\n".to_vec();
    let mut o = open(cx, std::slice::from_ref(&raw), "src12");
    o.shared.borrow_mut().mailbox.messages.values_mut().for_each(|m| m.snippet = "The quarterly figures.".into());
    o.view.update_in(o.vcx, |v, w, cx| {
        let k = |s: &str| fini_app::keymap::Stroke::parse(s).unwrap();
        v.model.key(k("/"), std::time::Instant::now());
        v.model.edit(Some("quarterly"));
        v.model.key(k("enter"), std::time::Instant::now());
        // The provider's results for the query.
        use fini_app::search::{merge::Merge, source::{Hit, Page}};
        let a = fini_core::ids::AccountId::new("a1");
        let mut m = Merge::new([a.clone()]);
        let hit = Hit { account: a.clone(), thread: ThreadId::new("t1"), message: MessageId::new("t1-m1"), date_ms: 1, subject: "Subject 1".into(), from: "kate@client.example".into(), snippet: "The quarterly figures.".into() };
        m.page(&a, Page { hits: vec![hit], next: None });
        fini_app::search::deliver(&mut v.model, "quarterly", &m);
        v.after_change(w, cx);
    });
    // The search result's row: the snippet's match is a highlight range.
    redraw(&mut o);
    let (subject, snippet) = o.view.read_with(o.vcx, |v, _| {
        assert_eq!(v.model.highlight, vec!["quarterly".to_string()], "terms for the view");
        v.model.row_highlights(0)
    });
    assert!(subject.is_empty());
    assert_eq!(snippet, vec![4..13], "\"quarterly\" in the snippet");
    // Open it: the reader's text paragraph carries the same highlight.
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.open", None, w, cx));
    redraw(&mut o);
    let s = state();
    let s = s.borrow();
    assert_eq!(s.highlight, vec!["quarterly".to_string()]);
    assert_eq!(s.highlights("The quarterly figures."), vec![4..13]);
    assert!(s.highlights("Nothing else here.").is_empty());
    drop(s);
    assert!(o.vcx.debug_bounds("reader-body-0").is_some(), "the highlighted body is drawn");
}

#[gpui::test]
fn raw_source_frame_tabs_full_width_and_copy(cx: &mut TestAppContext) {
    let auth = "Authentication-Results: mx.google.com;\r\n\tdkim=pass header.i=@vendor.com;\r\n\tspf=fail smtp.mailfrom=vendor.com\r\n";
    let raw = html("Vendor <billing@vendor.com>", "Raw tabs", auth, "<p>Body</p>");
    let mut o = open(cx, std::slice::from_ref(&raw), "rawtabs");
    assert!(o.vcx.debug_bounds("list").is_some(), "the list shows before");
    o.vcx.simulate_keystrokes("cmd-alt-u");
    redraw(&mut o);
    // D142: the raw view takes the list and reader columns, opening on Headers.
    assert!(o.vcx.debug_bounds("raw-full").is_some(), "raw view spans list and reader");
    assert!(o.vcx.debug_bounds("list").is_none(), "the list gives way");
    let side = o.vcx.debug_bounds("sidebar").expect("sidebar stays");
    let card = o.vcx.debug_bounds("raw-card").unwrap();
    assert!(card.origin.x < side.origin.x + side.size.width + px(60.), "card starts beside the sidebar");
    let h0 = o.vcx.debug_bounds("raw-header-0").expect("first header row");
    let h1 = o.vcx.debug_bounds("raw-header-1").expect("second header row");
    assert!(h0.origin.y < h1.origin.y, "headers top-down");
    // The folded Authentication-Results value keeps one line per fold.
    let ar = o.vcx.debug_bounds("raw-header-4").unwrap(); // From, To, Subject, Message-ID, then the extra header
    assert!(ar.size.height > h1.size.height * 2.5, "three folded lines");
    // Copy on Headers copies the header section exactly.
    let copy = o.vcx.debug_bounds("raw-copy").unwrap();
    o.vcx.simulate_click(copy.center(), Modifiers::none());
    let clip = o.vcx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
    let head = String::from_utf8_lossy(&raw[..fini_mime::headers::body_offset(&raw)]).into_owned();
    assert_eq!(clip, head, "the header section as written");
    // MIME tree and Auth tabs.
    let tab = o.vcx.debug_bounds("raw-tab-2").unwrap();
    o.vcx.simulate_click(tab.center(), Modifiers::none());
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("raw-part-0").is_some(), "MIME tree lists the root part");
    assert!(o.vcx.debug_bounds("raw-header-0").is_none(), "headers replaced");
    let tab = o.vcx.debug_bounds("raw-tab-3").unwrap();
    o.vcx.simulate_click(tab.center(), Modifiers::none());
    redraw(&mut o);
    {
        let st = state();
        let st = st.borrow();
        assert_eq!(st.raw.as_ref().unwrap().tab, fini_app::reader::state::RawTab::Auth);
    }
    // Esc closes it and the list returns.
    o.vcx.simulate_keystrokes("escape");
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("raw-full").is_none());
    assert!(o.vcx.debug_bounds("list").is_some(), "the list is back");
}

#[gpui::test]
fn rdr_25_raw_view_saves_the_exact_bytes_as_eml_and_cmd_c_copies(cx: &mut TestAppContext) {
    let raw = html("Vendor <billing@vendor.com>", "Quarterly: report / Q3", "Content-Transfer-Encoding: quoted-printable\r\n", "<p>caf=C3=A9</p>");
    let mut o = open(cx, std::slice::from_ref(&raw), "rdr25save");
    let dir = std::env::temp_dir().join(format!("fini-eml-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    o.shared.borrow_mut().settings.general.downloads_dir = dir.display().to_string();
    o.vcx.simulate_keystrokes("cmd-alt-u");
    redraw(&mut o);
    // Save as .eml: the exact bytes, named after the subject, never overwriting.
    for _ in 0..2 {
        let b = o.vcx.debug_bounds("raw-save").expect("Save as .eml drawn");
        o.vcx.simulate_click(b.center(), Modifiers::none());
        redraw(&mut o);
    }
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    assert_eq!(files.len(), 2, "second save is a new file: {files:?}");
    for f in &files {
        assert_eq!(f.extension().and_then(|e| e.to_str()), Some("eml"));
        assert_eq!(std::fs::read(f).unwrap(), raw, "byte-identical");
    }
    assert!(files[0].file_name().unwrap().to_string_lossy().starts_with("Quarterly"), "named after the subject: {files:?}");
    assert!(matches!(state().borrow().raw.as_ref().unwrap().saved, Some(Ok(_))));
    // ⌘C copies the tab showing (Headers: the header section).
    o.vcx.simulate_keystrokes("cmd-c");
    let copied = o.vcx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
    assert!(copied.contains("Subject: Quarterly") && !copied.contains("caf="), "header section copied: {copied}");
    std::fs::remove_dir_all(&dir).ok();
}

/// window-thread-reading and window-unified-inbox (D153): the metadata panel
/// ends 18 pt under its grid (the Thread row), never taller than 210 pt, so a
/// wide reader docks it lower than the inbox's narrow one; the Classified as
/// line sits below the fold and scrolls into view.
#[gpui::test]
fn metadata_panel_hugs_its_grid(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <billing@vendor.com>", "Bill", AUTH, "<p>Your bill</p>")];
    let mut o = open(cx, &raws, "md-hug");
    o.vcx.simulate_keystrokes("h");
    redraw(&mut o);
    redraw(&mut o);
    let panel = o.vcx.debug_bounds("metadata-panel").expect("panel");
    let grid = o.vcx.debug_bounds("metadata-grid").expect("grid");
    let gap = f32::from(panel.bottom() - grid.bottom());
    assert!((gap - 18.).abs() <= 1., "panel ends 18 pt under the grid, got {gap}");
    assert!(f32::from(panel.size.height) <= 210.5, "capped at 210 pt: {panel:?}");
    if let Some(c) = o.vcx.debug_bounds("classified-as") {
        assert!(c.top() >= panel.bottom() - px(1.), "Classified as is below the fold: {c:?} vs {panel:?}");
    }
}

/// A Notifications thread Gmail marked IMPORTANT (Gmail marks most mail so)
/// and an Important thread Gmail did not.
fn important_split() -> Mailbox {
    Builder::default()
        .account("a1", "DEV", "patrick@deverge.example")
        .thread("a1", "notif", "GitHub", "CI passed", MailClass::Notification, &[Label::Important])
        .thread("a1", "other", "Shop", "Sale", MailClass::Marketing, &[Label::Important])
        .thread("a1", "imp", "Jordan", "Contract", MailClass::Important, &[])
        .build()
}

/// The reader's Important chip follows Fini's class, the one that splits
/// Important from Other, not Gmail's IMPORTANT label (which put the chip on
/// nearly everything in Other and Notifications).
#[test]
fn rdr_important_chip_follows_finis_class_not_gmails_marker() {
    use fini_app::state::mailbox::ReaderChip;
    let mb = important_split();
    let has = |t: &str| mb.reader_chips(&ThreadId::new(t)).contains(&ReaderChip::Important);
    assert!(!has("notif"), "a Notification Gmail calls IMPORTANT has no chip");
    assert!(!has("other"), "nor does Marketing");
    assert!(has("imp"), "an Important thread has it without Gmail's marker");
    // Done (out of the inbox) keeps its class, and the chip with it.
    let mut mb = important_split();
    for m in mb.messages.values_mut() {
        m.labels.remove(&Label::Inbox);
    }
    assert!(mb.reader_chips(&ThreadId::new("imp")).contains(&ReaderChip::Important));
    assert!(!mb.reader_chips(&ThreadId::new("notif")).contains(&ReaderChip::Important));
}

/// The reader's account chip names the account ("Deverge"), as the design
/// draws it, with the address in its tooltip.
#[test]
fn rdr_account_chip_shows_the_account_name_with_the_address_as_tooltip() {
    use fini_app::state::mailbox::ReaderChip;
    let mut mb = important_split();
    mb.accounts[0].account.email = "patrick.dorival@deverge.com.au".into();
    mb.accounts[0].name = "Deverge".into();
    let chips = mb.reader_chips(&ThreadId::new("imp"));
    assert_eq!(chips[0], ReaderChip::Account { name: "Deverge".into(), email: "patrick.dorival@deverge.com.au".into(), color: mb.accounts[0].color });
    mb.accounts[0].name = "Client".into();
    assert!(matches!(&mb.reader_chips(&ThreadId::new("imp"))[0], ReaderChip::Account { name, .. } if name == "Client"), "a name set in Settings is used");
}

/// Drawn: the chip row carries the Important chip only on an Important thread.
#[gpui::test]
fn rdr_important_chip_drawn_only_for_important_threads(cx: &mut TestAppContext) {
    let mut src = MemorySource::default();
    for t in ["notif", "other", "imp"] {
        src.insert(MessageId::new(format!("{t}-m1")), format!("From: x@example.com\r\nSubject: {t}\r\nContent-Type: text/plain\r\n\r\nbody\r\n").into_bytes());
    }
    let mut o = open_with(cx, important_split(), src, "rdr-important-chip", false);
    for (t, want) in [("notif", false), ("imp", true)] {
        o.view.update(o.vcx, |v, cx| {
            assert!(v.model.open_thread(&ThreadId::new(t)));
            cx.notify();
        });
        redraw(&mut o);
        assert!(o.vcx.debug_bounds("reader-account-chip").is_some(), "{t}: account chip drawn");
        assert_eq!(o.vcx.debug_bounds("reader-important-chip").is_some(), want, "{t}");
    }
}

// ---- HTML bodies at Retina scale: full height, column width, links where drawn ------------------
//
// The app paints bodies at scale 2. These tests run there: at scale 1 a
// body measured in device pixels and one measured in logical pixels agree,
// which is how a half-height, half-scaled hit-test went unseen.

/// Open `raws` at scale 2 in a `width`-pt window, and let the reader measure
/// its column and lay the body out to it.
fn open_retina<'a>(cx: &'a mut TestAppContext, raws: &[Vec<u8>], name: &str, width: f32) -> Opened<'a> {
    let (mb, src) = mailbox(raws);
    let mut o = open_scaled(cx, mb, src, name, false, 2.0, width);
    redraw(&mut o);
    redraw(&mut o);
    o
}

/// The width an HTML body may fill: the reader less its side padding.
fn column_width(o: &mut Opened) -> f32 {
    let reader = o.vcx.debug_bounds("reader").expect("reader");
    let pad = o.shared.borrow().theme().metrics().reader_padding_x;
    f32::from(reader.size.width) - 2.0 * pad
}

const TALL: &str = "<div style=\"height:1800px;background:#eeeeee\">Top of a tall email</div><p>Bottom line</p>";

#[gpui::test]
fn rdr_html_body_drawn_at_its_full_content_height(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <news@vendor.com>", "Tall", "", TALL)];
    let mut o = open_retina(cx, &raws, "rdr-tall", 1800.);
    let body = o.vcx.debug_bounds("reader-body-0").expect("body drawn");
    let laid_out = {
        let st = state();
        let mut st = st.borrow_mut();
        match st.cards[0].body.as_mut().map(|b| &mut b.body) {
            Some(Body::Html(r)) => r.height(),
            _ => panic!("an HTML body"),
        }
    };
    assert!(laid_out > 1800.0, "the renderer measured the whole email: {laid_out}");
    let drawn = f32::from(body.size.height);
    assert!((drawn - laid_out).abs() <= 1.0, "drawn {drawn} pt tall, content is {laid_out} pt: nothing cut off");
    // It scrolls with the reader: the pane's scroll range reaches its bottom.
    let reader = o.vcx.debug_bounds("reader").unwrap();
    assert!(drawn > f32::from(reader.size.height), "taller than the pane, so the pane scrolls");
}

#[gpui::test]
fn rdr_html_body_fills_the_reader_column_not_a_fixed_640(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <news@vendor.com>", "Wide", "", "<table width=\"100%\"><tr><td>Full width row</td></tr></table>")];
    // A wide reader: the body is as wide as its column, not 640 pt.
    let mut o = open_retina(cx, &raws, "rdr-wide", 1800.);
    let col = column_width(&mut o);
    assert!(col > 700.0, "the test needs a wide column: {col}");
    let body = o.vcx.debug_bounds("reader-body-0").expect("body drawn");
    assert!((f32::from(body.size.width) - col).abs() <= 1.0, "body {} pt in a {col} pt column", f32::from(body.size.width));
    // Narrow the window to the default: the body follows, never wider than its column.
    o.vcx.simulate_resize(size(px(1440.), px(900.)));
    redraw(&mut o);
    redraw(&mut o);
    let col = column_width(&mut o);
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    assert!((f32::from(body.size.width) - col).abs() <= 1.0, "after resize: body {} pt in a {col} pt column", f32::from(body.size.width));
}

const DEEP_LINK: &str = "<div style=\"height:500px\">Spacer</div><a href=\"https://example.org/deep\" style=\"display:block;height:60px;font-size:30px\">Deep link</a>";

#[gpui::test]
fn rdr_click_at_a_links_drawn_position_opens_it(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <news@vendor.com>", "Deep", "", DEEP_LINK)];
    let mut o = open_retina(cx, &raws, "rdr-deep", 1800.);
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    // Above the link: the spacer, so nothing opens.
    o.vcx.simulate_click(at(body, 30., 250.), Modifiers::none());
    redraw(&mut o);
    assert!(o.vcx.opened_url().is_none(), "a click on the spacer opens nothing");
    // The link is the body's last 60 pt (less the 8 pt body margin).
    let y = f32::from(body.size.height) - 8. - 30.;
    o.vcx.simulate_click(at(body, 30., y), Modifiers::none());
    redraw(&mut o);
    assert_eq!(o.vcx.opened_url().as_deref(), Some("https://example.org/deep"), "the test platform's opener got the link");
}

/// An image with no intrinsic size until it loads: 0 pt tall while blocked,
/// a 300 pt square (the 1×1 PNG scaled to its width) once loaded.
const IMAGE_THEN_LINK: &str = "<img src=\"https://img.vendor-cdn.com/hero.png\" style=\"display:block;width:300px\"><a href=\"https://example.org/after\" style=\"display:block;height:60px;font-size:30px\">After the image</a>";

#[gpui::test]
fn rdr_link_still_hit_after_load_images_relayout(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <news@vendor.com>", "Hero", "", IMAGE_THEN_LINK)];
    let mut o = open_retina(cx, &raws, "rdr-hero", 1800.);
    let before = o.vcx.debug_bounds("reader-body-0").unwrap();
    let y = f32::from(before.size.height) - 8. - 30.;
    o.vcx.simulate_click(at(before, 30., y), Modifiers::none());
    redraw(&mut o);
    assert_eq!(o.vcx.opened_url().as_deref(), Some("https://example.org/after"), "hit before loading");
    // "Load once": the image arrives and pushes the link 300 pt down.
    let c = o.vcx.debug_bounds("remote-choice-0-0").expect("banner offers load once");
    o.vcx.simulate_click(c.center(), Modifiers::none());
    redraw(&mut o);
    assert_eq!(o.fetched(), 1, "the image was fetched");
    redraw(&mut o);
    redraw(&mut o);
    let after = o.vcx.debug_bounds("reader-body-0").unwrap();
    let grown = f32::from(after.size.height) - f32::from(before.size.height);
    assert!(grown >= 290., "the layout grew by the image: {grown} pt");
    // The link's new drawn spot opens it.
    let y2 = f32::from(after.size.height) - 8. - 30.;
    o.vcx.simulate_click(at(after, 30., y2), Modifiers::none());
    redraw(&mut o);
    assert_eq!(o.vcx.opened_url().as_deref(), Some("https://example.org/after"), "hit after the relayout");
}

/// A designed email's fixed 600 pt table, with a button near its right edge.
const FIXED_600: &str = "<table width=\"600\" cellpadding=\"0\" cellspacing=\"0\" style=\"width:600px\"><tr><td style=\"height:200px\">Header</td></tr><tr><td><a href=\"https://example.org/button\" style=\"display:block;margin-left:400px;width:180px;height:60px;font-size:20px\">Button</a></td></tr></table>";

#[gpui::test]
fn rdr_fixed_width_email_shrinks_to_a_column_wide_enough_for_mail_and_links_still_hit(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <news@vendor.com>", "Fixed", "", FIXED_600)];
    let mut o = open_retina(cx, &raws, "rdr-fixed", 1440.);
    let col = column_width(&mut o);
    assert!((MIN_BODY_WIDTH..600.0).contains(&col), "the test needs a column narrower than the email but not than the minimum: {col}");
    assert!(o.vcx.debug_bounds("reader-body-scroll-0").is_none(), "the default window never scrolls mail sideways");
    let body = o.vcx.debug_bounds("reader-body-0").expect("body drawn");
    let w = f32::from(body.size.width);
    assert!((w - col).abs() <= 1.0, "the email is shrunk into its {col} pt column, not clipped: {w}");
    // Laid out at the email's own width (the table plus the 8 pt body
    // margins) and drawn at the column's: the button, at laid-out x 400..580
    // and y 200..260 inside the margin, is clicked where it is drawn.
    let zoom = w / 616.;
    o.vcx.simulate_click(at(body, (8. + 490.) * zoom, (8. + 230.) * zoom), Modifiers::none());
    redraw(&mut o);
    assert_eq!(o.vcx.opened_url().as_deref(), Some("https://example.org/button"));
}

// ---- REQ-RDR-35 (D176): mail keeps a readable width in a narrow pane and scrolls sideways ------

/// A GitHub-style notification: name | comment | time in one table row.
const GITHUB_TABLE: &str = include_str!("../../../fini-render/tests/fixtures/github-comment-table.html");

/// One wheel or trackpad event at `p`.
fn scroll(o: &mut Opened, p: gpui::Point<Pixels>, delta: ScrollDelta, modifiers: Modifiers) {
    o.vcx.simulate_event(ScrollEvent { position: p, delta, modifiers, touch_phase: gpui::TouchPhase::Started, ..Default::default() });
    redraw(o);
}

fn x(b: Bounds<Pixels>) -> f32 {
    f32::from(b.origin.x)
}

/// The window point in the middle of the visible part of body 0.
fn over_body(o: &mut Opened) -> gpui::Point<Pixels> {
    let view = o.vcx.debug_bounds("reader-body-scroll-0").expect("a sideways scroll");
    at(view, 100., 20.)
}

fn with_attachment(body: &str) -> Vec<u8> {
    format!("From: Octo <notifications@vendor.example>\r\nTo: me@example.com\r\nSubject: Table\r\nMessage-ID: <table@vendor.example>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b1\r\n\r\n--b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{body}<div style=\"height:1500px\"></div>\r\n--b1\r\nContent-Type: text/plain; name=notes.txt\r\nContent-Disposition: attachment; filename=notes.txt\r\n\r\nnotes\r\n--b1--\r\n").into_bytes()
}

#[gpui::test]
fn rdr_35_github_table_in_a_narrow_pane_keeps_its_width_and_is_not_squashed(cx: &mut TestAppContext) {
    let raws = vec![html("Octo <notifications@vendor.example>", "Table", "", GITHUB_TABLE)];
    let mut o = open_retina(cx, &raws, "rdr-35-narrow", NARROW_WINDOW);
    let col = column_width(&mut o);
    assert!(col < 400., "the test needs a narrow column: {col}");
    let (view, body) = (o.vcx.debug_bounds("reader-body-scroll-0").expect("scrolls sideways"), o.vcx.debug_bounds("reader-body-0").unwrap());
    assert!((f32::from(view.size.width) - col).abs() <= 1., "clipped to the column: {view:?}");
    assert!((f32::from(body.size.width) - MIN_BODY_WIDTH).abs() <= 1., "laid out and drawn at the minimum, not wrapped or scaled: {body:?}");
    let narrow_h = f32::from(body.size.height);
    assert!(narrow_h < 300., "at a 340 pt layout this table is over 1200 pt tall; here {narrow_h}");
    let bar = o.vcx.debug_bounds("reader-body-scrollbar-0").expect("scroll bar drawn");
    assert!(bar.size.width < view.size.width && bar.origin.y >= view.origin.y + view.size.height, "a scroll bar under the body: {bar:?}");
}

#[gpui::test]
fn rdr_35_trackpad_and_shift_wheel_scroll_only_the_body_sideways(cx: &mut TestAppContext) {
    let mut o = open_retina(cx, &[with_attachment(GITHUB_TABLE)], "rdr-35-scroll", NARROW_WINDOW);
    let fixed = ["reader-from-0", "open-in-browser-0", "attachment-0-0"];
    let spots = |o: &mut Opened| fixed.map(|s| o.vcx.debug_bounds(s).unwrap_or_else(|| panic!("{s} drawn")));
    let (before, body0) = (spots(&mut o), o.vcx.debug_bounds("reader-body-0").unwrap());
    let reader = o.vcx.debug_bounds("reader").unwrap();
    for (b, n) in before.iter().zip(fixed) {
        assert!(x(*b) >= x(reader) && right(*b) <= right(reader), "{n} inside the pane: {b:?}");
    }
    let shift = Modifiers::shift();
    let p = over_body(&mut o);
    // A trackpad swipe, shift+wheel as macOS reports it (sideways), and
    // shift+wheel reported as vertical: each moves the body left.
    let mut last = x(body0);
    for (d, m, what) in [
        (ScrollDelta::Pixels(point(px(-40.), px(0.))), Modifiers::none(), "trackpad"),
        (ScrollDelta::Lines(point(-1., 0.)), shift, "shift+wheel"),
        (ScrollDelta::Lines(point(0., -1.)), shift, "shift+wheel, vertical delta"),
    ] {
        scroll(&mut o, p, d, m);
        let b = o.vcx.debug_bounds("reader-body-0").unwrap();
        assert!(x(b) < last - 5., "{what} scrolled the body sideways: {last} to {}", x(b));
        assert_eq!(b.origin.y, body0.origin.y, "{what} did not scroll the reader vertically");
        assert_eq!(spots(&mut o), before, "{what}: header, buttons and attachments stay put");
        last = x(b);
    }
    // It stops at the body's right edge.
    scroll(&mut o, p, ScrollDelta::Pixels(point(px(-5000.), px(0.))), Modifiers::none());
    let (view, b) = (o.vcx.debug_bounds("reader-body-scroll-0").unwrap(), o.vcx.debug_bounds("reader-body-0").unwrap());
    assert!((right(b) - right(view)).abs() <= 1., "right edges meet: {b:?} in {view:?}");
    let bar = o.vcx.debug_bounds("reader-body-scrollbar-0").unwrap();
    assert!((right(bar) - right(view)).abs() <= 1., "the scroll bar is at its end: {bar:?}");
    // A plain vertical wheel over the body scrolls the reader, not the body.
    scroll(&mut o, p, ScrollDelta::Pixels(point(px(0.), px(-50.))), Modifiers::none());
    let v = o.vcx.debug_bounds("reader-body-0").unwrap();
    assert_eq!(v.origin.x, b.origin.x, "vertical wheel does not move it sideways");
    assert!((f32::from(b.origin.y - v.origin.y) - 50.).abs() <= 1., "the reader scrolled down 50 pt: {b:?} to {v:?}");
}

#[gpui::test]
fn rdr_35_link_beyond_the_narrow_column_is_hit_after_scrolling(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <news@vendor.com>", "Fixed", "", FIXED_600)];
    let mut o = open_retina(cx, &raws, "rdr-35-link", NARROW_WINDOW);
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    assert!((f32::from(body.size.width) - 616.).abs() <= 1., "a fixed 600 pt email at its own width, not shrunk: {body:?}");
    let p = over_body(&mut o);
    scroll(&mut o, p, ScrollDelta::Pixels(point(px(-5000.), px(0.))), Modifiers::none());
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    o.vcx.simulate_click(at(body, 8. + 490., 8. + 230.), Modifiers::none());
    redraw(&mut o);
    assert_eq!(o.vcx.opened_url().as_deref(), Some("https://example.org/button"));
}

#[gpui::test]
fn rdr_35_wide_pane_fills_the_column_with_no_sideways_scroll(cx: &mut TestAppContext) {
    let raws = vec![html("Octo <notifications@vendor.example>", "Table", "", GITHUB_TABLE)];
    let mut o = open_retina(cx, &raws, "rdr-35-wide", 1800.);
    let col = column_width(&mut o);
    assert!(col > 700., "the test needs a wide column: {col}");
    assert!(o.vcx.debug_bounds("reader-body-scroll-0").is_none() && o.vcx.debug_bounds("reader-body-scrollbar-0").is_none());
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    assert!((f32::from(body.size.width) - col).abs() <= 1., "fills its {col} pt column: {body:?}");
}

#[gpui::test]
fn rdr_35_plain_text_still_wraps_at_a_narrow_pane(cx: &mut TestAppContext) {
    let text = "A long plain text paragraph that has to wrap in a narrow reading pane. ".repeat(6);
    let raw = format!("From: A <a@vendor.example>\r\nTo: me@example.com\r\nSubject: Plain\r\nMessage-ID: <plain@vendor.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n").into_bytes();
    let mut o = open_retina(cx, &[raw], "rdr-35-plain", NARROW_WINDOW);
    let col = column_width(&mut o);
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    assert!(f32::from(body.size.width) <= col + 1., "plain text stays in its {col} pt column: {body:?}");
    assert!(f32::from(body.size.height) > 60., "wrapped over several lines: {body:?}");
    assert!(o.vcx.debug_bounds("reader-body-scroll-0").is_none());
}

// ---- The From Row in a narrow pane: one line each, the Reply-To chip below ---------------------

/// A notification whose From, To and Reply-To are all long, and whose
/// Reply-To is on another domain (REQ-RDR-24's chip), like Patrick's
/// GitHub mail in a narrow reading pane.
fn long_headers() -> Vec<u8> {
    "From: Release Robot <notifications@builds.vendor.example>\r\n\
To: \"Acme-Corp/customer-portal\" <customer-portal@noreply.builds.vendor.example>\r\n\
Reply-To: Acme-Corp/customer-portal <customer-portal@noreply.other-domain.example>\r\n\
Subject: Run failed: Nightly full test suite\r\n\
Message-ID: <run-failed@vendor.example>\r\n\
MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThe run failed.\r\n"
        .as_bytes()
        .to_vec()
}

thread_local! {
    static LIST: RefCell<std::collections::HashMap<String, Bounds<Pixels>>> = RefCell::new(Default::default());
}

/// The To list's bounds recorded by [`from_row_at`] for `name`.
fn list_bounds(name: &str) -> Bounds<Pixels> {
    LIST.with(|l| l.borrow()[name])
}

/// The From Row's parts at a window width: (reader, name, to-line, time, chip).
fn from_row_at(cx: &mut TestAppContext, width: f32, name: &str) -> [Bounds<Pixels>; 5] {
    let (mb, src) = mailbox(&[long_headers()]);
    let mut o = open_scaled(cx, mb, src, name, false, 1.0, width);
    redraw(&mut o);
    let list = o.vcx.debug_bounds("reader-to-list-0").expect("To list drawn");
    LIST.with(|l| l.borrow_mut().insert(name.to_string(), list));
    ["reader", "reader-from-name-0", "reader-to-0", "reader-to-time-0", "reply-to-mismatch-0"].map(|s| o.vcx.debug_bounds(s).unwrap_or_else(|| panic!("{s} drawn")))
}

fn right(b: Bounds<Pixels>) -> f32 {
    f32::from(b.origin.x + b.size.width)
}

fn bottom(b: Bounds<Pixels>) -> f32 {
    f32::from(b.origin.y + b.size.height)
}

/// Each line is one line tall, the chip sits under the to-line in the same
/// column, and nothing reaches past the reading pane.
fn assert_tidy(parts: [Bounds<Pixels>; 5], what: &str) {
    let [reader, name, to, time, chip] = parts;
    assert_eq!(f32::from(name.size.height), 16., "{what}: name and address on one line");
    assert_eq!(f32::from(to.size.height), 15., "{what}: to-line on one line");
    assert!(chip.origin.y >= to.origin.y + to.size.height, "{what}: chip below the to-line, not beside it");
    assert_eq!(chip.origin.x, name.origin.x, "{what}: chip in the text column");
    assert!(f32::from(chip.size.height) <= 18., "{what}: chip on one line");
    for (b, n) in [(name, "name"), (to, "to-line"), (time, "time"), (chip, "chip")] {
        assert!(right(b) <= right(reader) + 0.5, "{what}: {n} ends at {} inside the pane's {}", right(b), right(reader));
    }
    assert!(time.size.width > px(20.) && right(time) <= right(to) + 0.5, "{what}: the time is drawn in full: {time:?}");
}

#[gpui::test]
fn rdr_from_row_stays_one_line_in_a_narrow_pane(cx: &mut TestAppContext) {
    let parts = from_row_at(cx, NARROW_WINDOW, "rdr-from-narrow");
    let reader = f32::from(parts[0].size.width);
    assert!((380. ..=460.).contains(&reader), "the test needs a ~420 pt pane: {reader}");
    assert_tidy(parts, "narrow");
    // The To list gives way, not the time: it shrinks to leave room for " · 3:09 am".
    let gap = f32::from(parts[3].origin.x) - right(list_bounds("rdr-from-narrow"));
    assert!((0. ..30.).contains(&gap), "the time follows the shortened To list: {gap}");
}

#[gpui::test]
fn rdr_from_row_wide_pane_unchanged_but_chip_below(cx: &mut TestAppContext) {
    let parts = from_row_at(cx, 1800., "rdr-from-wide");
    assert_tidy(parts, "wide");
    // Wide: the whole To list is drawn, with " · " and the time straight after.
    let gap = f32::from(parts[3].origin.x) - right(list_bounds("rdr-from-wide"));
    assert!((0. ..30.).contains(&gap), "the time follows the To list: {gap}");
}

#[gpui::test]
fn rdr_from_row_full_addresses_in_its_label(cx: &mut TestAppContext) {
    let (mb, src) = mailbox(&[long_headers()]);
    let mut o = open_scaled(cx, mb, src, "rdr-from-label", false, 1.0, NARROW_WINDOW);
    let tree = a11y_nodes(&mut o).to_string();
    assert!(tree.contains("notifications@builds.vendor.example") && tree.contains("customer-portal@noreply.builds.vendor.example"), "full From and To in the label: {tree}");
    assert!(tree.contains("Reply goes to another domain: Acme-Corp/customer-portal <customer-portal@noreply.other-domain.example>"));
}

/// The window width that gives a ~420 pt reading pane.
const NARROW_WINDOW: f32 = 1072.;

// ---- REQ-RDR-36 (D181): the cursor says what is under it --------------------------------------

/// A link, a line of text, then an empty block, each 60 pt tall.
const HOVER: &str = "<a href=\"https://example.org/join\" style=\"display:block;height:60px;font-size:20px\">Join the meeting</a><p style=\"margin:0;height:60px;font-size:20px\">Meeting options and help</p><div style=\"height:120px\"></div>";

fn hover_at(o: &mut Opened, p: gpui::Point<Pixels>) -> fini_render::render::Hover {
    o.vcx.simulate_mouse_move(p, None, Modifiers::none());
    o.vcx.run_until_parked();
    state().borrow().cards[0].hover
}

#[gpui::test]
fn rdr_36_cursor_is_a_hand_only_over_links_an_ibeam_over_text_an_arrow_elsewhere(cx: &mut TestAppContext) {
    use fini_render::render::Hover;
    let raws = vec![html("Org <org@example.com>", "Invite", "", HOVER)];
    let mut o = open(cx, &raws, "rdr36");
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    let (paints, gen) = { let s = state(); let s = s.borrow(); (s.paints, s.cards[0].generation) };
    assert_eq!(hover_at(&mut o, at(body, 30., 30.)), Hover::Link, "over the link");
    assert_eq!(hover_at(&mut o, at(body, 30., 90.)), Hover::Text, "over text");
    assert_eq!(hover_at(&mut o, at(body, 600., 90.)), Hover::Empty, "beside the text, on the same line");
    assert_eq!(hover_at(&mut o, at(body, 30., 200.)), Hover::Empty, "over the empty block");
    assert_eq!(hover_at(&mut o, at(body, 30., 31.)), Hover::Link, "back over the link");
    // Moving never lays the email out again or repaints it.
    for y in 0..40 {
        o.vcx.simulate_mouse_move(at(body, 30. + y as f32, 30. + y as f32 * 4.), None, Modifiers::none());
    }
    o.vcx.run_until_parked();
    let s = state();
    let s = s.borrow();
    assert_eq!((s.paints, s.cards[0].generation), (paints, gen), "no paint or relayout on mouse move");
}

#[gpui::test]
fn rdr_36_hover_maps_through_the_shrink_of_a_wide_email(cx: &mut TestAppContext) {
    use fini_render::render::Hover;
    let raws = vec![html("Vendor <news@vendor.com>", "Fixed", "", FIXED_600)];
    let mut o = open_retina(cx, &raws, "rdr36-zoom", 1440.);
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    let zoom = f32::from(body.size.width) / 616.;
    assert!(zoom < 0.99, "the test needs a shrunk email: {zoom}");
    // The button at laid-out x 400..580, drawn shrunk.
    assert_eq!(hover_at(&mut o, at(body, (8. + 490.) * zoom, (8. + 230.) * zoom)), Hover::Link);
    // Unshrunk coordinates of the button land left of it after the shrink: not a link.
    assert_ne!(hover_at(&mut o, at(body, (8. + 300.) * zoom, (8. + 230.) * zoom)), Hover::Link);
}

#[gpui::test]
fn rdr_36_hover_follows_the_sideways_scroll(cx: &mut TestAppContext) {
    use fini_render::render::Hover;
    let raws = vec![html("Vendor <news@vendor.com>", "Fixed", "", FIXED_600)];
    let mut o = open_retina(cx, &raws, "rdr36-sideways", NARROW_WINDOW);
    let p = over_body(&mut o);
    scroll(&mut o, p, ScrollDelta::Pixels(point(px(-5000.), px(0.))), Modifiers::none());
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    assert_eq!(hover_at(&mut o, at(body, 8. + 490., 8. + 230.)), Hover::Link, "the button where it is drawn after scrolling");
}

// ---- REQ-ATT-39 (D181): a chip opens; Space is Quick Look; right-click is its menu --------------

/// A made-up Teams-style invite: HTML with a `cid:` logo, an unnamed
/// `text/calendar` part, and a PDF.
fn teams_invite(extra: &str) -> Vec<u8> {
    format!(
        "From: Organiser <org@example.com>\r\nTo: me@example.com\r\nSubject: Design sync\r\nMessage-ID: <invite@example.com>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: multipart/related; boundary=\"r\"\r\n\r\n--r\r\nContent-Type: multipart/alternative; boundary=\"a\"\r\n\r\n--a\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<img src=\"cid:logo@x\" width=\"20\" height=\"20\"><p>Join on your computer</p><a href=\"https://example.org/join\">Join the meeting now</a>\r\n--a\r\nContent-Type: text/calendar; charset=utf-8; method=REQUEST\r\n\r\nBEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:fixture-1\r\nSUMMARY:Design sync\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n--a--\r\n--r\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Disposition: inline\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==\r\n--r--\r\n{extra}--m--\r\n"
    )
    .into_bytes()
}

const PDF_PART: &str = "--m\r\nContent-Type: application/pdf; name=\"agenda.pdf\"\r\nContent-Disposition: attachment; filename=\"agenda.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n";
const APP_PART: &str = "--m\r\nContent-Type: application/octet-stream; name=\"setup.command\"\r\nContent-Disposition: attachment; filename=\"setup.command\"\r\n\r\necho hi\r\n";

/// The window's attachments area wired to a recording desktop and a temp store.
fn recording_desktop(o: &mut Opened, name: &str) -> Arc<fini_app::attachments::desktop::RecordingDesktop> {
    use fini_app::attachments::{cache::Cache, handoff::Handoff, Services};
    let root = dir(&format!("{name}-att"));
    let paths = fini_store::StorePaths { data_dir: root.join("data"), cache_dir: root.join("cache") };
    let store = Arc::new(fini_store::Store::open(paths.clone(), &fini_core::secret::MemorySecretStore::new()).unwrap());
    let desktop = Arc::new(fini_app::attachments::desktop::RecordingDesktop::default());
    desktop.apps.lock().unwrap().push(("pdf".into(), vec!["Preview".into(), "Acrobat".into()]));
    let downloads = root.join("Downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    let handoff = Handoff::new(fini_store::DecryptDir::start_session(paths.decrypt_parent()).unwrap(), Box::new(desktop.clone()), downloads);
    o.view.update(o.vcx, |v, _| {
        fini_app::attachments::area(&mut v.model, |a, _| a.services = Some(Services { cache: Cache::new(store, 1 << 30), handoff }));
    });
    desktop
}

fn chip_labels(o: &mut Opened) -> Vec<String> {
    let tree = a11y_nodes(o);
    let mut out = vec![];
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        if let Some(l) = v.get("label").and_then(|l| l.as_str()) {
            if l.contains(" KB") || l.contains(" bytes") || l.contains(" B") {
                out.push(l.to_string());
            }
        }
        for (_, c) in v.as_object().into_iter().flatten() {
            if c.is_array() || c.is_object() {
                walk(c, out);
            }
        }
        for c in v.as_array().into_iter().flatten() {
            walk(c, out);
        }
    }
    walk(&tree, &mut out);
    out
}

#[gpui::test]
fn att_39_invite_chip_is_a_calendar_invite_and_the_cid_logo_is_not_a_chip(cx: &mut TestAppContext) {
    let mut o = open(cx, &[teams_invite(PDF_PART)], "att39-label");
    assert!(o.vcx.debug_bounds("attachment-0-0").is_some() && o.vcx.debug_bounds("attachment-0-1").is_some());
    assert!(o.vcx.debug_bounds("attachment-0-2").is_none(), "the cid: logo is drawn in the body, not a chip");
    let labels = chip_labels(&mut o);
    assert!(labels.iter().any(|l| l.starts_with("Calendar invite,")), "invite chip labelled: {labels:?}");
    assert!(!labels.iter().any(|l| l.starts_with("attachment,")), "never just 'attachment': {labels:?}");
    assert!(labels.iter().any(|l| l.starts_with("agenda.pdf,")), "{labels:?}");
    let r = fini_app::attachments::meta::from_raw(&"a1".into(), &MessageId::new("m"), &ThreadId::new("t"), "", 0, &teams_invite(""));
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].0.filename, "invite.ics", "handed off as an .ics file");
    assert!(fini_app::attachments::meta::is_invite(&r[0].0), "drawn with the calendar icon");
}

#[gpui::test]
fn att_39_click_opens_the_chip_from_the_raw_message_and_space_is_quick_look(cx: &mut TestAppContext) {
    use fini_app::attachments::desktop::Call;
    let mut o = open(cx, &[teams_invite(PDF_PART)], "att39-open");
    let desk = recording_desktop(&mut o, "att39-open");
    let chip = o.vcx.debug_bounds("attachment-0-1").expect("pdf chip");
    o.vcx.simulate_click(chip.center(), Modifiers::none());
    redraw(&mut o);
    let calls = desk.calls();
    let opened = calls.iter().find_map(|c| if let Call::Open(p) = c { Some(p.clone()) } else { None }).expect("opened");
    assert_eq!(opened.file_name().unwrap(), "agenda.pdf");
    assert_eq!(std::fs::read(&opened).unwrap(), b"%PDF-1.4\n", "the bytes of the raw message's part, no download");
    assert_eq!(o.view.read_with(o.vcx, |v, _| v.model.context()), "AttachmentStrip", "the clicked chip keeps focus");
    // Space: Quick Look on the focused chip. Enter: open again (D166).
    let ran = ran_after(&mut o, "space");
    assert_eq!(ran, vec!["fini.attachment.quick_look".to_string()]);
    assert!(desk.calls().iter().any(|c| matches!(c, Call::QuickLook(..))), "Quick Look shown: {:?}", desk.calls());
    let ran = ran_after(&mut o, "space");
    assert_eq!(ran, vec!["fini.attachment.quick_look".to_string()], "space again closes it");
    let opens = |d: &fini_app::attachments::desktop::RecordingDesktop| d.calls().iter().filter(|c| matches!(c, Call::Open(_))).count();
    let before = opens(&desk);
    let ran = ran_after(&mut o, "enter");
    assert_eq!(ran, vec!["fini.attachment.open".to_string()], "Enter on a focused chip opens it, not reply");
    assert_eq!(opens(&desk), before + 1);
}

#[gpui::test]
fn att_39_click_on_a_dangerous_chip_asks_first(cx: &mut TestAppContext) {
    use fini_app::attachments::desktop::Call;
    let mut o = open(cx, &[teams_invite(APP_PART)], "att39-danger");
    let desk = recording_desktop(&mut o, "att39-danger");
    let chip = o.vcx.debug_bounds("attachment-0-1").expect("script chip");
    o.vcx.simulate_click(chip.center(), Modifiers::none());
    redraw(&mut o);
    assert!(!desk.calls().iter().any(|c| matches!(c, Call::Open(_))), "nothing opened before confirming");
    let confirm = o.view.update(o.vcx, |v, _| fini_app::attachments::area(&mut v.model, |a, _| a.confirm.clone()).flatten());
    assert!(confirm.expect("confirmation").text.contains("setup.command"));
    assert!(o.vcx.debug_bounds("attachment-confirm-open").is_some(), "the confirmation is drawn");
    let ok = o.vcx.debug_bounds("attachment-confirm-open").unwrap();
    o.vcx.simulate_click(ok.center(), Modifiers::none());
    redraw(&mut o);
    assert!(desk.calls().iter().any(|c| matches!(c, Call::Open(p) if p.file_name().unwrap() == "setup.command")), "opens once confirmed");
}

#[gpui::test]
fn att_39_right_click_opens_the_attachment_menu(cx: &mut TestAppContext) {
    use fini_app::attachments::desktop::Call;
    let mut o = open(cx, &[teams_invite(PDF_PART)], "att39-menu");
    let desk = recording_desktop(&mut o, "att39-menu");
    let chip = o.vcx.debug_bounds("attachment-0-1").expect("pdf chip");
    o.vcx.simulate_mouse_down(chip.center(), gpui::MouseButton::Right, Modifiers::none());
    o.vcx.simulate_mouse_up(chip.center(), gpui::MouseButton::Right, Modifiers::none());
    redraw(&mut o);
    let titles: Vec<Option<String>> = o.view.read_with(o.vcx, |v, _| v.model.row_menu.as_ref().expect("menu open").items.iter().map(|i| i.as_ref().map(|i| i.title.clone())).collect());
    let some = |s: &str| Some(s.to_string());
    assert_eq!(titles, vec![some("Quick Look"), some("Open"), some("Open With"), None, some("Save to Downloads"), some("Save As…"), some("Save All Attachments…"), some("Copy")]);
    assert!(o.vcx.debug_bounds("row-menu").is_some(), "drawn");
    // Copy puts the file on the pasteboard.
    let copy = o.vcx.debug_bounds("row-menu-item-7").unwrap();
    o.vcx.simulate_click(copy.center(), Modifiers::none());
    redraw(&mut o);
    assert!(desk.calls().iter().any(|c| matches!(c, Call::Copy(p) if p.file_name().unwrap() == "agenda.pdf")), "{:?}", desk.calls());
    assert!(o.view.read_with(o.vcx, |v, _| v.model.row_menu.is_none()));
}

// ---- REQ-ATT-40 (D181): the list's paperclip is for real files only -----------------------------

#[gpui::test]
fn att_40_list_row_paperclip_for_files_calendar_for_an_invite(cx: &mut TestAppContext) {
    let (mut mb, src) = mailbox(&[teams_invite(""), teams_invite(PDF_PART), html("A <a@example.com>", "Plain", "", "<p>hi</p>")]);
    // The same rule sync applies, from each message's source.
    for (i, raw) in [teams_invite(""), teams_invite(PDF_PART), html("A <a@example.com>", "Plain", "", "<p>hi</p>")].iter().enumerate() {
        let id = MessageId::new(format!("t{}-m1", i + 1));
        let s = fini_app::attachments::meta::summary(raw);
        if s.files > 0 {
            mb.attachments.insert(id.clone(), s.files);
        }
        if s.invite {
            mb.invites.insert(id);
        }
    }
    let mut o = open_with(cx, mb, src, "att40", false);
    redraw(&mut o);
    let row_of = |o: &mut Opened, t: &str| o.view.read_with(o.vcx, |v, _| v.model.rows().iter().position(|r| r.thread.as_str() == t)).unwrap();
    let (inv, pdf, plain) = (row_of(&mut o, "t1"), row_of(&mut o, "t2"), row_of(&mut o, "t3"));
    let has = |o: &mut Opened, s: String| o.vcx.debug_bounds(Box::leak(s.into_boxed_str())).is_some();
    assert!(!has(&mut o, format!("row-paperclip-{inv}")), "an invite alone earns no paperclip");
    assert!(has(&mut o, format!("row-invite-{inv}")), "it shows the small calendar instead");
    assert!(has(&mut o, format!("row-paperclip-{pdf}")), "a real file does");
    assert!(!has(&mut o, format!("row-paperclip-{plain}")) && !has(&mut o, format!("row-invite-{plain}")));
}

// ---- REQ-RDR-37 (D184): select and copy text in an HTML body -----------------------------------

/// A preheader, two paragraphs with a link, and a table; 20 px lines at the left edge.
const PROSE: &str = "<div style=\"display:none;max-height:0\">secret preheader</div><p style=\"margin:0;height:60px;font-size:20px\">Alpha bravo charlie</p><p style=\"margin:0;height:60px;font-size:20px\">Delta <a href=\"https://example.org/echo\">echolink</a> foxtrot</p><table><tr><td style=\"font-size:20px\">Pen</td><td style=\"font-size:20px\">12.50</td></tr></table>";

fn press(o: &mut Opened, p: gpui::Point<Pixels>, clicks: usize) {
    o.vcx.simulate_event(gpui::MouseDownEvent { button: gpui::MouseButton::Left, position: p, modifiers: Modifiers::none(), click_count: clicks, first_mouse: false });
    o.vcx.run_until_parked();
}

fn release(o: &mut Opened, p: gpui::Point<Pixels>, clicks: usize) {
    o.vcx.simulate_event(gpui::MouseUpEvent { button: gpui::MouseButton::Left, position: p, modifiers: Modifiers::none(), click_count: clicks });
    o.vcx.run_until_parked();
}

/// Press at `a`, move there in steps, let go at `b`.
fn drag(o: &mut Opened, a: gpui::Point<Pixels>, b: gpui::Point<Pixels>) {
    press(o, a, 1);
    for i in 1..=4 {
        let f = i as f32 / 4.;
        o.vcx.simulate_mouse_move(point(a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f), Some(gpui::MouseButton::Left), Modifiers::none());
    }
    release(o, b, 1);
}

fn selected() -> Option<String> {
    state().borrow().selection.clone()
}

/// What `key` leaves on the pasteboard, which starts out as "before".
fn copied(o: &mut Opened, key: &str) -> String {
    o.vcx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into())));
    o.vcx.simulate_keystrokes(key);
    o.vcx.run_until_parked();
    o.vcx.update(|_, cx| cx.read_from_clipboard()).and_then(|i| i.text()).unwrap_or_default()
}

fn rows_selected(o: &mut Opened) -> usize {
    o.view.read_with(o.vcx, |v, _| v.model.selection.len())
}

fn prose<'a>(cx: &'a mut TestAppContext, name: &str) -> (Opened<'a>, Bounds<Pixels>) {
    let raws = vec![html("Org <org@example.com>", "Prose", "", PROSE)];
    let mut o = open(cx, &raws, name);
    let b = o.vcx.debug_bounds("reader-body-0").unwrap();
    (o, b)
}

#[gpui::test]
fn rdr_37_drag_selects_and_cmd_c_copies_plain_text(cx: &mut TestAppContext) {
    let (mut o, b) = prose(cx, "rdr37-drag");
    let before = { let s = state(); let s = s.borrow(); (s.paints, s.cards[0].generation) };
    let focus = o.view.read_with(o.vcx, |v, _| v.model.focus);
    drag(&mut o, at(b, 0., 28.), at(b, 700., 88.));
    assert_eq!(selected().as_deref(), Some("Alpha bravo charlie\n\nDelta echolink foxtrot"));
    assert_eq!(copied(&mut o, "cmd-c"), "Alpha bravo charlie\n\nDelta echolink foxtrot");
    // Backwards, and let go far outside the body: it follows the mouse there.
    drag(&mut o, at(b, 700., 88.), at(b, -300., -200.));
    assert_eq!(selected().as_deref(), Some("Alpha bravo charlie\n\nDelta echolink foxtrot"));
    let s = state();
    let s = s.borrow();
    let h = s.html_selection.as_ref().expect("drawn");
    assert_eq!(h.rects.len(), 2, "one tinted rectangle a line: {:?}", h.rects);
    assert_eq!((s.paints, s.cards[0].generation), before, "the email is not painted or laid out again");
    assert_eq!(o.view.read_with(o.vcx, |v, _| v.model.focus), focus, "selecting never takes key focus");
}

#[gpui::test]
fn rdr_37_double_click_a_word_triple_click_a_paragraph_and_a_click_clears(cx: &mut TestAppContext) {
    let (mut o, b) = prose(cx, "rdr37-clicks");
    let word = at(b, 95., 28.);
    for (n, want) in [(1, None), (2, Some("bravo")), (3, Some("Alpha bravo charlie"))] {
        press(&mut o, word, n);
        release(&mut o, word, n);
        assert_eq!(selected().as_deref(), want, "{n} clicks");
    }
    press(&mut o, at(b, 300., 60.), 1);
    release(&mut o, at(b, 300., 60.), 1);
    assert_eq!(selected(), None, "a click clears it");
    assert!(state().borrow().html_selection.is_none());
    assert_eq!(
        copied(&mut o, "cmd-c"),
        "Subject 1\nVendor <vendor@example.com>\nhttps://mail.google.com/mail/?authuser=me%40example.com#all/t1",
        "no text selected: the conversation is copied (REQ-MNU-24)"
    );
    // A shaky click is still a click.
    press(&mut o, word, 1);
    release(&mut o, at(b, 97., 29.), 1);
    assert_eq!(selected(), None);
}

#[gpui::test]
fn rdr_37_links_open_on_a_click_and_not_on_a_drag(cx: &mut TestAppContext) {
    let (mut o, b) = prose(cx, "rdr37-link");
    let link = at(b, 100., 88.);
    assert_eq!(hover_at(&mut o, link), fini_render::render::Hover::Link);
    drag(&mut o, link, at(b, 700., 88.));
    assert_eq!(o.vcx.opened_url(), None, "a drag from a link selects");
    assert!(selected().is_some_and(|s| s.ends_with("foxtrot")));
    press(&mut o, link, 1);
    assert_eq!(o.vcx.opened_url(), None, "not before the button is up");
    release(&mut o, link, 1);
    assert_eq!(o.vcx.opened_url().as_deref(), Some("https://example.org/echo"));
}

#[gpui::test]
fn rdr_37_cmd_a_selects_the_message_after_a_click_in_it_and_the_list_otherwise(cx: &mut TestAppContext) {
    let raws = vec![html("Org <org@example.com>", "Other", "", "<p>Other</p>"), html("Org <org@example.com>", "Prose", "", PROSE)];
    let mut o = open(cx, &raws, "rdr37-all");
    let b = o.vcx.debug_bounds("reader-body-0").unwrap();
    // The list has the keys: its own Select All.
    o.vcx.simulate_keystrokes("cmd-a");
    assert_eq!((rows_selected(&mut o), selected()), (2, None));
    o.view.update(o.vcx, |v, _| v.model.selection.clear());
    // After a click in the message, the message.
    o.vcx.simulate_click(at(b, 300., 60.), Modifiers::none());
    let all = copied(&mut o, "cmd-a cmd-c");
    assert_eq!(all, "Alpha bravo charlie\n\nDelta echolink foxtrot\n\nPen\t12.50", "tabs between cells and no preheader");
    assert_eq!(rows_selected(&mut o), 0, "no mail is selected in the list");
    // A click elsewhere gives the keys back.
    let elsewhere = o.vcx.debug_bounds("reader-subject").unwrap().center();
    o.vcx.simulate_click(elsewhere, Modifiers::none());
    o.vcx.simulate_keystrokes("cmd-a");
    assert_eq!(rows_selected(&mut o), 2);
    // With key focus in the reading pane it is the message without a click.
    o.view.update(o.vcx, |v, _| v.model.selection.clear());
    focus_reader(&mut o);
    assert_eq!(copied(&mut o, "cmd-a cmd-c"), all);
    assert_eq!(rows_selected(&mut o), 0);
    // Edit › Select All does what its key does.
    state().borrow_mut().clear_selection();
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.select_all", None, w, cx));
    assert_eq!((selected(), rows_selected(&mut o)), (Some(all), 0));
}

/// Whether Edit › Copy is enabled in the menu bar as it was last built.
fn copy_enabled(o: &mut Opened) -> bool {
    o.vcx.update(|_, cx| {
        let menus = cx.global::<fini_app::app::FiniGlobal>().last_menus.clone().expect("menus are built");
        menus.iter().find(|m| m.title == "Edit").unwrap().flat().into_iter().find(|i| i.title == "Copy").expect("Edit › Copy").enabled
    })
}

/// What Edit › Copy leaves on the pasteboard, which starts out as "before".
fn menu_copied(o: &mut Opened) -> String {
    o.vcx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into())));
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.copy_thread", None, w, cx));
    o.vcx.run_until_parked();
    o.vcx.update(|_, cx| cx.read_from_clipboard()).and_then(|i| i.text()).unwrap_or_default()
}

fn copy_commands(o: &mut Opened) -> usize {
    o.view.read_with(o.vcx, |v, _| v.model.ran.iter().filter(|c| *c == "fini.copy_thread").count())
}

#[gpui::test]
fn rdr_37_edit_copy_copies_the_selected_text(cx: &mut TestAppContext) {
    let (mut o, b) = prose(cx, "rdr37-menu-copy");
    drag(&mut o, at(b, 0., 28.), at(b, 700., 28.));
    assert!(copy_enabled(&mut o));
    assert_eq!(menu_copied(&mut o), "Alpha bravo charlie");
    assert_eq!(copy_commands(&mut o), 0, "the conversation's copy does not run as well");
}

#[gpui::test]
fn rdr_37_edit_copy_is_still_the_conversations_with_no_text_selected(cx: &mut TestAppContext) {
    let (mut o, b) = prose(cx, "rdr37-menu-thread");
    drag(&mut o, at(b, 0., 28.), at(b, 700., 28.));
    press(&mut o, at(b, 300., 60.), 1);
    release(&mut o, at(b, 300., 60.), 1);
    assert_eq!(selected(), None);
    assert!(copy_enabled(&mut o), "a conversation is selected");
    let text = menu_copied(&mut o);
    assert_eq!(copy_commands(&mut o), 1, "it goes to the conversation's command");
    assert_eq!(text.lines().count(), 3, "subject, sender and link are on the clipboard (REQ-MNU-24): {text:?}");
}

/// With a reply open no conversation is selected, so only the text enables it.
#[gpui::test]
fn rdr_37_edit_copy_is_enabled_by_selected_text_alone(cx: &mut TestAppContext) {
    let (mut o, _) = prose(cx, "rdr37-menu-enabled");
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.reply", None, w, cx));
    redraw(&mut o);
    let b = o.vcx.debug_bounds("reader-body-0").expect("the message stays above the reply");
    assert!(!copy_enabled(&mut o), "nothing to copy");
    drag(&mut o, at(b, 0., 28.), at(b, 700., 28.));
    assert!(copy_enabled(&mut o), "text is selected");
    assert_eq!(menu_copied(&mut o), "Alpha bravo charlie");
    press(&mut o, at(b, 300., 60.), 1);
    release(&mut o, at(b, 300., 60.), 1);
    assert!(!copy_enabled(&mut o), "and nothing again after a click");
}

/// R quotes only the text selected in an HTML email too (REQ-CMP-21).
#[gpui::test]
fn cmp_21_html_selection_limits_the_reply_quote(cx: &mut TestAppContext) {
    let (mut o, b) = prose(cx, "cmp21-html");
    let eng = fini_app::compose::engine(&o.shared);
    let stored = crate::compose::whole_source::stored();
    stored.seal("t1-m1", std::str::from_utf8(&html("Org <org@example.com>", "Prose", "", PROSE)).unwrap());
    drag(&mut o, at(b, 0., 28.), at(b, 700., 28.));
    o.view.update(o.vcx, |v, _| {
        v.model.run("fini.reply");
    });
    o.vcx.run_until_parked();
    fini_app::integration::runtime::runtime().block_on(fini_app::compose::pump(&eng));
    fini_app::compose::fill_arrived(&o.shared, &eng);
    let e = eng.borrow();
    let q = e.composers.values().last().and_then(|c| c.quote.as_ref()).expect("a reply with a quote");
    assert!(q.text.contains("Alpha bravo charlie") && !q.text.contains("foxtrot"), "only the selection: {}", q.text);
    let s = state();
    assert!(s.borrow().selection.is_none() && s.borrow().html_selection.is_none(), "taken by the reply");
}

#[gpui::test]
fn rdr_37_typing_elsewhere_takes_the_keys_back(cx: &mut TestAppContext) {
    let (mut o, b) = prose(cx, "rdr37-typing");
    drag(&mut o, at(b, 0., 28.), at(b, 700., 28.));
    assert_eq!(copied(&mut o, "cmd-c"), "Alpha bravo charlie");
    // `/` opens the search field; ⌘C there is the field's.
    o.vcx.simulate_keystrokes("/");
    assert_eq!(copied(&mut o, "cmd-c"), "before");
}

#[gpui::test]
fn rdr_37_shrunk_email_selects_what_is_drawn_under_the_mouse(cx: &mut TestAppContext) {
    let wide = "<table width=\"900\" cellpadding=\"0\" cellspacing=\"0\" style=\"width:900px;font-size:20px\"><tr><td style=\"width:600px;height:60px\">Left side</td><td style=\"width:300px\">Rightmost words</td></tr></table>";
    let raws = vec![html("Vendor <news@vendor.com>", "Wide", "", wide)];
    let mut o = open_retina(cx, &raws, "rdr37-zoom", 1440.);
    let b = o.vcx.debug_bounds("reader-body-0").unwrap();
    let laid = state().borrow().cards[0].painted_size().unwrap().0 as f32 / 2.;
    let zoom = f32::from(b.size.width) / laid;
    assert!(zoom < 0.7, "the test needs a shrunk email: {zoom}");
    let word = at(b, (8. + 620.) * zoom, (8. + 30.) * zoom);
    press(&mut o, word, 2);
    release(&mut o, word, 2);
    assert_eq!(selected().as_deref(), Some("Rightmost"));
    drag(&mut o, at(b, (8. + 595.) * zoom, 38. * zoom), at(b, (8. + 899.) * zoom, 38. * zoom));
    assert_eq!(selected().as_deref(), Some("\tRightmost words"), "from the end of one cell across the next");
}

#[gpui::test]
fn rdr_37_selects_after_a_sideways_scroll(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <news@vendor.com>", "Fixed", "", FIXED_600)];
    let mut o = open_retina(cx, &raws, "rdr37-sideways", NARROW_WINDOW);
    let p = over_body(&mut o);
    scroll(&mut o, p, ScrollDelta::Pixels(point(px(-5000.), px(0.))), Modifiers::none());
    let b = o.vcx.debug_bounds("reader-body-0").unwrap();
    let on = at(b, 8. + 420., 8. + 212.);
    press(&mut o, on, 2);
    release(&mut o, on, 2);
    assert_eq!(selected().as_deref(), Some("Button"));
    assert_eq!(o.vcx.opened_url(), None, "a double click's second press does not open the link");
}

#[gpui::test]
fn rdr_37_selection_follows_the_text_when_the_pane_changes_width(cx: &mut TestAppContext) {
    let long = format!("<p style=\"font-size:20px\">{}needle in the hay</p>", "Words that wrap over many lines. ".repeat(20));
    let raws = vec![html("Org <org@example.com>", "Wrap", "", &long)];
    let mut o = open_scaled_raws(cx, &raws, "rdr37-resize", 1800.);
    let b = o.vcx.debug_bounds("reader-body-0").unwrap();
    let foot = at(b, 5., f32::from(b.size.height) - 5.);
    press(&mut o, foot, 3);
    release(&mut o, foot, 3);
    let (text, lines) = (selected().expect("a paragraph"), state().borrow().html_selection.as_ref().unwrap().rects.len());
    o.vcx.simulate_resize(size(px(1300.), px(900.)));
    redraw(&mut o);
    redraw(&mut o);
    assert_eq!(selected().as_ref(), Some(&text));
    let now = state().borrow().html_selection.as_ref().expect("still drawn").rects.len();
    assert!(now > lines, "the same text on more lines: {lines} then {now}");
    // Another message: nothing carries over.
    state().borrow_mut().show(None, vec![], false, std::time::Instant::now());
    assert_eq!(selected(), None);
}

fn open_scaled_raws<'a>(cx: &'a mut TestAppContext, raws: &[Vec<u8>], name: &str, width: f32) -> Opened<'a> {
    let (mb, src) = mailbox(raws);
    open_scaled(cx, mb, src, name, false, 1.0, width)
}

/// Text stays readable under the tint, for every accent, light and dark.
#[test]
fn rdr_37_selected_text_stays_readable() {
    use fini_app::theme::{color::{contrast, Rgba}, tokens::ACCENT_SETS, AccentRole, Theme};
    let (black, white) = (Rgba::hex(0x1D1D1F), Rgba::hex(0xFFFFFF));
    for set in ACCENT_SETS.iter() {
        for appearance in [Appearance::Light, Appearance::Dark] {
            let tint = Theme { appearance, accent: set, ..Theme::default() }.accent(AccentRole::SelectedText);
            for (ink, paper) in [(black, white), (Rgba::hex(0xF2F2F4), Rgba::hex(0x1C1C1E))] {
                let (i, p) = (tint.over(ink), tint.over(paper));
                assert!(contrast(i, p) >= 4.5, "{} {appearance:?}: text {:.2}", set.name, contrast(i, p));
                assert!(contrast(p, paper) >= 1.15, "{} {appearance:?}: the tint shows {:.2}", set.name, contrast(p, paper));
            }
        }
    }
}

// ---- REQ-RDR-38 (D186): a body is drawn as strips ----------------------------------------------

/// `n` lines, 100 px each, with a link in each.
fn lines(n: usize) -> String {
    (0..n).map(|i| format!("<div style=\"height:100px;font-size:20px\"><a href=\"https://example.org/{i}\">line{i}</a> words</div>")).collect()
}

fn strips_kept() -> Vec<u32> {
    state().borrow().cards[0].strips.keys().copied().collect()
}

fn wheel(o: &mut Opened, dy: f32) {
    let p = o.vcx.debug_bounds("reader").unwrap().center();
    scroll(o, p, ScrollDelta::Pixels(point(px(0.), px(dy))), Modifiers::none());
    o.vcx.run_until_parked();
}

#[gpui::test]
fn rdr_38_long_email_draws_what_is_on_screen_and_keeps_little(cx: &mut TestAppContext) {
    let n = 1500;
    let (mb, src) = mailbox(&[html("Vendor <news@vendor.com>", "Long", "", &lines(n))]);
    let mut o = open_scaled(cx, mb, src, "rdr38-long", false, 2.0, 1400.);
    redraw(&mut o);
    let (_, h) = state().borrow().cards[0].painted_size().unwrap();
    let last = (h - 1) / fini_app::views::reader::strips::STRIP_ROWS;
    assert!(last > 1000, "a long one: {last}");
    let on_screen = 900 * 2 / fini_app::views::reader::strips::STRIP_ROWS + 2;
    let most = (on_screen + 2 * fini_app::views::reader::strips::NEAR) as usize;
    let first = strips_kept();
    assert!(first[0] == 0 && first.len() <= on_screen as usize, "only what is on screen is painted: {first:?}");
    // Down through the email, a screen at a time for a while and then in leaps.
    for step in [700., 700., 700., 700., 700., 700., 20_000., 20_000., 60_000.] {
        wheel(&mut o, -step);
        let kept = strips_kept();
        assert!(!kept.is_empty() && kept.len() <= most, "{} strips kept", kept.len());
    }
    // The end is drawn, and a link there is the link drawn there.
    wheel(&mut o, -1_000_000.);
    assert_eq!(strips_kept().last(), Some(&last));
    assert!(state().borrow().cards[0].strips.values().all(|s| s.is_some()));
    let b = o.vcx.debug_bounds("reader-body-0").unwrap();
    let foot = at(b, 20., f32::from(b.size.height) - 82.);
    assert_eq!(hover_at(&mut o, foot), fini_render::render::Hover::Link);
    o.vcx.simulate_click(foot, Modifiers::none());
    assert_eq!(o.vcx.opened_url(), Some(format!("https://example.org/{}", n - 1)));
    // Drawn again where it is, nothing is painted; back at the top, it is.
    let paints = state().borrow().paints;
    redraw(&mut o);
    assert_eq!(state().borrow().paints, paints);
    wheel(&mut o, 1_000_000.);
    assert_eq!(strips_kept()[0], 0);
    assert!(strips_kept().len() <= most);
}

#[gpui::test]
fn rdr_38_scrolling_back_paints_nothing_and_a_new_width_paints_anew(cx: &mut TestAppContext) {
    let (mb, src) = mailbox(&[html("Vendor <news@vendor.com>", "Long", "", &lines(60))]);
    let mut o = open_scaled(cx, mb, src, "rdr38-short", false, 1.0, 1400.);
    redraw(&mut o);
    let whole = state().borrow().cards[0].painted_size().unwrap().1.div_ceil(fini_app::views::reader::strips::STRIP_ROWS);
    // A strip next to the screen stays, so scrolling back paints nothing.
    wheel(&mut o, -1500.);
    let paints = state().borrow().paints;
    wheel(&mut o, 1500.);
    assert_eq!(state().borrow().paints, paints, "scrolling back over it");
    assert!((strips_kept().len() as u32) < whole);
    // Laid out again: every strip is new.
    o.vcx.simulate_resize(size(px(2000.), px(900.)));
    redraw(&mut o);
    assert!(state().borrow().paints > paints);
}

#[gpui::test]
fn rdr_38_the_tallest_body_draws_from_top_to_end(cx: &mut TestAppContext) {
    let tall = format!("<p>top words</p><div style=\"height:9000000000px\"></div>{}", lines(3));
    let (mb, src) = mailbox(&[html("Vendor <news@vendor.com>", "Tall", "", &tall)]);
    let mut o = open_scaled(cx, mb, src, "rdr38-tallest", false, 2.0, 1400.);
    redraw(&mut o);
    let (_, h) = state().borrow().cards[0].painted_size().unwrap();
    assert_eq!(h, u32::MAX, "the test needs the tallest there is");
    let screen = 900 * 2 / fini_app::views::reader::strips::STRIP_ROWS + 2;
    assert!(strips_kept()[0] == 0 && strips_kept().len() as u32 <= screen, "{:?}", strips_kept());
    // To the end, and on past it, one step at a time.
    for dy in [-3e9, -3e9, -1e6, -700.] {
        let paints = state().borrow().paints;
        wheel(&mut o, dy);
        let painted = state().borrow().paints - paints;
        // This far down a place on screen is only known to a few strips.
        assert!(painted <= 2 * screen as u64, "{painted} strips painted in one step");
        assert!(strips_kept().len() as u32 <= 2 * (screen + fini_app::views::reader::strips::NEAR));
    }
    assert_eq!(strips_kept().last(), Some(&((h - 1) / fini_app::views::reader::strips::STRIP_ROWS)));
    wheel(&mut o, 9e9);
    assert_eq!(strips_kept()[0], 0, "and back at the top");
}

// ---- moving through a conversation (09 "Reader") ------------------------

/// Read in the front window: the menu bar is built for that one.
fn read(o: &mut Opened) {
    o.vcx.update(|w, _| w.activate_window());
    focus_reader(o);
}

/// Run `cmd` from the menu bar as it was last built, where it must be enabled.
fn choose(o: &mut Opened, cmd: &str) {
    let i = o.vcx.update(|_, cx| crate::small_commands::item(cx, cmd, None));
    assert!(i.enabled, "{cmd} is grey");
    o.vcx.dispatch_action(app::RunCommand { id: cmd.into(), arg: None });
    o.vcx.run_until_parked();
    redraw(o);
}

fn enabled(o: &mut Opened, cmd: &str) -> bool {
    o.vcx.update(|_, cx| crate::small_commands::item(cx, cmd, None)).enabled
}

fn top(o: &mut Opened, name: &'static str) -> f32 {
    f32::from(o.vcx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is not drawn")).origin.y)
}

/// `n` read messages in one conversation, each `lines` lines long.
fn tall_thread(n: usize, count: usize) -> (Mailbox, MemorySource) {
    let (mb, mut src) = long_thread(n, |_| false);
    for k in 1..=n {
        src.insert(MessageId::new(format!("t1-m{k}")), format!("From: billing@vendor.com\r\nSubject: M{k}\r\nContent-Type: text/plain\r\n\r\n{}", format!("Message {k}\r\n\r\n").repeat(count)).into_bytes());
    }
    (mb, src)
}

#[gpui::test]
fn reader_n_and_p_go_to_the_next_and_previous_message(cx: &mut TestAppContext) {
    let (mb, src) = tall_thread(4, 30);
    let mut o = open_with(cx, mb, src, "next-message", false);
    read(&mut o);
    assert_eq!(state().borrow().focus, 3, "opens on the newest");
    assert!(!enabled(&mut o, "fini.next_message"), "the newest has no next");
    choose(&mut o, "fini.previous_message");
    let head = f32::from(state().borrow().scroll.bounds().origin.y);
    assert_eq!(state().borrow().focus, 2);
    assert!((top(&mut o, "reader-card-2") - head).abs() < 12., "opened, and at the top of the pane");
    o.vcx.simulate_keystrokes("p");
    o.vcx.simulate_keystrokes("p");
    redraw(&mut o);
    assert_eq!(state().borrow().focus, 0);
    assert!((top(&mut o, "reader-card-0") - head).abs() < 12.);
    assert!(!enabled(&mut o, "fini.previous_message") && enabled(&mut o, "fini.next_message"));
    // Past the first stays there.
    o.vcx.simulate_keystrokes("p");
    redraw(&mut o);
    assert_eq!(state().borrow().focus, 0);
    o.vcx.simulate_keystrokes("n");
    redraw(&mut o);
    assert_eq!(state().borrow().focus, 1);
    assert!((top(&mut o, "reader-card-1") - head).abs() < 12.);
}

#[gpui::test]
fn reader_the_raw_source_goes_along_to_the_next_message(cx: &mut TestAppContext) {
    let (mb, src) = long_thread(3, |_| false);
    let mut o = open_with(cx, mb, src, "next-raw", false);
    read(&mut o);
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.view.raw_source", None, w, cx));
    state().borrow_mut().set_raw_tab(fini_app::reader::state::RawTab::Source);
    o.vcx.simulate_keystrokes("p");
    redraw(&mut o);
    let s = state();
    let s = s.borrow();
    let raw = s.raw.as_ref().expect("still the raw view");
    assert_eq!((raw.card, raw.tab), (1, fini_app::reader::state::RawTab::Source));
    assert!(raw.copy_text().contains("Message 2"));
}

#[gpui::test]
fn reader_expand_all_and_collapse_all(cx: &mut TestAppContext) {
    let (mb, src) = tall_thread(4, 30);
    let mut o = open_with(cx, mb, src, "expand-all", false);
    read(&mut o);
    choose(&mut o, "fini.previous_message");
    let at = top(&mut o, "reader-card-2");
    choose(&mut o, "fini.expand_all");
    assert_eq!((drawn(&mut o, &LINES), drawn(&mut o, &CARDS)), (0, 4));
    assert!((top(&mut o, "reader-card-2") - at).abs() < 12., "what opened above does not push the message away");
    choose(&mut o, "fini.collapse_all");
    assert_eq!((drawn(&mut o, &LINES), drawn(&mut o, &CARDS)), (4, 0));
    o.vcx.simulate_keystrokes(";");
    redraw(&mut o);
    assert_eq!(drawn(&mut o, &CARDS), 4);
    o.vcx.simulate_keystrokes(":");
    redraw(&mut o);
    assert_eq!(drawn(&mut o, &LINES), 4);
}

#[gpui::test]
fn reader_one_message_has_nothing_to_move_through(cx: &mut TestAppContext) {
    let mut o = open(cx, &[html("Vendor <billing@vendor.com>", "One", "", "<p>one</p>")], "one-message");
    read(&mut o);
    for c in ["fini.next_message", "fini.previous_message", "fini.expand_all", "fini.collapse_all"] {
        assert!(!enabled(&mut o, c), "{c}");
    }
}

#[gpui::test]
fn reader_space_scrolls_a_page_and_stops_at_the_ends(cx: &mut TestAppContext) {
    let (mb, src) = tall_thread(1, 120);
    let mut o = open_with(cx, mb, src, "page", false);
    read(&mut o);
    let y = || -f32::from(state().borrow().scroll.offset().y);
    let (page, max) = {
        let s = state();
        let s = s.borrow();
        (f32::from(s.scroll.bounds().size.height), f32::from(s.scroll.max_offset().y))
    };
    assert!(max > 2. * page, "long enough: {max} over {page}");
    o.vcx.simulate_keystrokes("space");
    redraw(&mut o);
    assert!(y() > 0.8 * page && y() < page, "a page, less what stays to read on from: {} of {page}", y());
    let one = y();
    o.vcx.simulate_keystrokes("space");
    redraw(&mut o);
    assert!((y() - 2. * one).abs() < 1.);
    o.vcx.simulate_keystrokes("shift-space");
    redraw(&mut o);
    assert!((y() - one).abs() < 1.);
    (0..20).for_each(|_| o.vcx.simulate_keystrokes("space"));
    redraw(&mut o);
    assert!((y() - max).abs() < 1., "stops at the end");
    (0..20).for_each(|_| o.vcx.simulate_keystrokes("shift-space"));
    redraw(&mut o);
    assert_eq!(y(), 0.);
}

/// The menu bar is built again when a click in the reader changes what it says.
#[gpui::test]
fn reader_a_click_on_a_message_reaches_the_menu_bar(cx: &mut TestAppContext) {
    let (mb, src) = long_thread(3, |_| false);
    let mut o = open_with(cx, mb, src, "click-menu", false);
    read(&mut o);
    assert!(enabled(&mut o, "fini.previous_message"));
    let l = o.vcx.debug_bounds("reader-card-line-0").unwrap();
    o.vcx.simulate_click(l.center(), Modifiers::none());
    redraw(&mut o);
    assert!(!enabled(&mut o, "fini.previous_message") && enabled(&mut o, "fini.next_message"));
}

#[gpui::test]
fn reader_load_remote_content_is_offered_only_while_it_is_held_back(cx: &mut TestAppContext) {
    let picture = html("Vendor <news@vendor.com>", "Pictures", "", "<img src=\"https://img.vendor.com/a.png\" width=\"300\" height=\"200\"><p>text</p>");
    let mut o = open(cx, &[picture], "load-remote-menu");
    read(&mut o);
    choose(&mut o, "fini.view.load_images");
    assert!(o.fetched() > 0, "loaded");
    assert!(!enabled(&mut o, "fini.view.load_images"), "nothing left to load");
}

/// The button on an older message, and the command, change that message.
#[gpui::test]
fn rdr_14_original_colours_changes_the_message_in_focus(cx: &mut TestAppContext) {
    let designed = "<table bgcolor=\"white\" style=\"background-color:white\"><tr><td style=\"color:black\">Designed</td></tr></table>";
    let (mb, mut src) = long_thread(2, |_| true);
    for k in 1..=2 {
        src.insert(MessageId::new(format!("t1-m{k}")), html("Vendor <news@vendor.com>", "Designed", "", designed));
    }
    let mut o = open_with(cx, mb, src, "rdr14c", true);
    let toggles = || state().borrow().cards.iter().map(|c| c.toggle).collect::<Vec<_>>();
    let title = |o: &mut Opened| o.vcx.update(|_, cx| crate::small_commands::item(cx, "fini.view.original_colours", None)).title;
    assert_eq!(toggles(), [DarkToggle::Original, DarkToggle::Original]);
    read(&mut o);
    assert_eq!(title(&mut o), "Adapt Colours", "the menu says what it does next");
    let b = o.vcx.debug_bounds("original-colours-0").expect("the older message's button");
    o.vcx.simulate_click(b.center(), Modifiers::none());
    redraw(&mut o);
    assert_eq!(toggles(), [DarkToggle::Adapted, DarkToggle::Original]);
    assert_eq!(title(&mut o), "Show Original Colours");
}

/// With remote content set to Never the banner says what was held back, and
/// there is nothing the command could load.
#[gpui::test]
fn reader_load_remote_content_is_grey_when_settings_never_load_it(cx: &mut TestAppContext) {
    reader::set_remote_mode(fini_render::remote::RemoteMode::Never);
    let picture = html("Vendor <news@vendor.com>", "Pictures", "", "<img src=\"https://img.vendor.com/a.png\" width=\"300\" height=\"200\"><p>text</p>");
    let mut o = open(cx, &[picture], "load-remote-never");
    read(&mut o);
    assert!(state().borrow().cards[0].body.as_ref().unwrap().banner.is_some());
    assert!(!enabled(&mut o, "fini.view.load_images"));
    reader::set_remote_mode(fini_render::remote::RemoteMode::Ask);
}

/// The reader opens a conversation when it is drawn, after the key was handled:
/// the menu bar is about the new one, not the one before it.
#[gpui::test]
fn reader_the_menu_bar_follows_to_the_next_conversation(cx: &mut TestAppContext) {
    let picture = html("Vendor <news@vendor.com>", "Pictures", "", "<img src=\"https://img.vendor.com/a.png\" width=\"300\" height=\"200\"><p>text</p>");
    let plain = html("Vendor <news@vendor.com>", "Plain", "", "<p>text</p>");
    let mut o = open(cx, &[plain, picture], "menu-next");
    o.vcx.update(|w, _| w.activate_window());
    o.vcx.run_until_parked();
    let shown = |o: &mut Opened| o.view.read_with(o.vcx, |v, _| v.model.focused_thread().unwrap().to_string());
    let held = |o: &mut Opened| shown(o) == "t2";
    for key in ["j", "k", "j"] {
        o.vcx.simulate_keystrokes(key);
        o.vcx.run_until_parked();
        let want = held(&mut o);
        assert_eq!(enabled(&mut o, "fini.view.load_images"), want, "after {key}, on {}", shown(&mut o));
    }
}

// ------------------------------------------------------------- the reader's questions from the keyboard

#[gpui::test]
fn a_lookalike_link_opens_only_when_open_was_chosen(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <billing@vendor.com>", "Links", "", LINKS)];
    let mut o = open(cx, &raws, "link-keys");
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    for (keys, opens) in [("enter", false), ("escape", false), ("tab enter", true)] {
        o.vcx.simulate_click(at(body, 30., 30.), Modifiers::none());
        redraw(&mut o);
        assert!(o.vcx.debug_bounds("ring-link-confirm-cancel").is_some(), "Cancel is the default");
        assert_eq!(ran_after(&mut o, "e"), Vec::<String>::new(), "no Done behind it");
        o.vcx.simulate_keystrokes(keys);
        o.vcx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        redraw(&mut o);
        assert!(o.vcx.debug_bounds("link-confirm").is_none(), "{keys}");
        assert_eq!(o.vcx.opened_url().is_some(), opens, "{keys}");
    }
}

/// The question goes with the reader: behind the list of a narrow window it is
/// not on screen, and the list has its keys.
#[gpui::test]
fn a_question_that_is_not_drawn_takes_no_key(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <billing@vendor.com>", "Links", "", LINKS)];
    let mut o = open(cx, &raws, "link-hidden");
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    o.vcx.simulate_click(at(body, 30., 30.), Modifiers::none());
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("link-confirm").is_some());
    o.vcx.simulate_resize(size(px(600.), px(700.)));
    o.view.update(o.vcx, |v, cx| {
        v.model.stacked_open = false;
        cx.notify();
    });
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("link-confirm").is_none(), "the list is showing");
    assert!(!ran_after(&mut o, "j").is_empty(), "J is the list's");
}

#[gpui::test]
fn open_in_browser_is_the_default_of_its_warning(cx: &mut TestAppContext) {
    let raws = vec![html("Vendor <news@vendor.com>", "Export", "", REMOTE)];
    let mut o = open(cx, &raws, "export-keys");
    for (key, opens) in [("escape", false), ("enter", true)] {
        let b = o.vcx.debug_bounds("open-in-browser-0").unwrap();
        o.vcx.simulate_click(b.center(), Modifiers::none());
        redraw(&mut o);
        assert!(o.vcx.debug_bounds("ring-export-open").is_some());
        o.vcx.simulate_keystrokes(key);
        redraw(&mut o);
        assert!(o.vcx.debug_bounds("export-warning").is_none(), "{key}");
        assert_eq!(o.vcx.opened_url().is_some(), opens, "{key}");
    }
}

#[gpui::test]
fn a_dangerous_file_opens_only_when_open_anyway_was_chosen(cx: &mut TestAppContext) {
    use fini_app::attachments::desktop::Call;
    let mut o = open(cx, &[teams_invite(APP_PART)], "danger-keys");
    let desk = recording_desktop(&mut o, "danger-keys");
    for (keys, opens) in [("enter", false), ("escape", false), ("tab enter", true)] {
        let chip = o.vcx.debug_bounds("attachment-0-1").expect("script chip");
        o.vcx.simulate_click(chip.center(), Modifiers::none());
        redraw(&mut o);
        assert!(o.vcx.debug_bounds("ring-attachment-confirm-cancel").is_some(), "Cancel is the default");
        // It can come late, after a download: a key at once is not for it.
        o.vcx.simulate_keystrokes("escape");
        redraw(&mut o);
        assert!(o.vcx.debug_bounds("attachment-confirm-open").is_some());
        o.vcx.executor().advance_clock(fini_app::views::question::SETTLE);
        o.vcx.simulate_keystrokes(keys);
        o.vcx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        redraw(&mut o);
        assert!(o.vcx.debug_bounds("attachment-confirm-open").is_none(), "{keys}");
        assert_eq!(desk.calls().iter().any(|c| matches!(c, Call::Open(_))), opens, "{keys}");
    }
}

// ---- REQ-ATT-36: the sheet -------------------------------------------------

const PAGE_PART: &str = "--m\r\nContent-Type: text/html; name=\"page.html\"\r\nContent-Disposition: attachment; filename=\"page.html\"\r\n\r\n<a href='https://example.com/' style='display:block;height:40px'>a link</a><img src='https://example.com/a.png'><div style='height:3000px'>text</div>\r\n";
const BAD_PART: &str = "--m\r\nContent-Type: image/svg+xml; name=\"bad.svg\"\r\nContent-Disposition: attachment; filename=\"bad.svg\"\r\n\r\nnot a drawing\r\n";

fn sheet_of(o: &mut Opened) -> Option<fini_app::attachments::sheet::SharedSheet> {
    o.view.update(o.vcx, |v, _| fini_app::attachments::area(&mut v.model, |a, _| a.sheet.clone()).flatten())
}

fn has(o: &mut Opened, id: &'static str) -> bool {
    o.vcx.debug_bounds(id).is_some()
}

/// A window whose message has these parts after its invite, with the process
/// that draws being the app's own program.
fn with_parts<'a>(cx: &'a mut TestAppContext, parts: &str, name: &str) -> (Opened<'a>, Arc<fini_app::attachments::desktop::RecordingDesktop>) {
    let mut o = open(cx, &[teams_invite(parts)], name);
    let desk = recording_desktop(&mut o, name);
    o.view.update(o.vcx, |v, _| fini_app::attachments::area(&mut v.model, |a, _| a.program = Some(crate::drawing::program().into())));
    (o, desk)
}

fn click(o: &mut Opened, id: &'static str) {
    let b = o.vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is drawn"));
    o.vcx.simulate_click(b.center(), Modifiers::none());
    redraw(o);
    redraw(o);
}

#[gpui::test]
fn att_36_open_and_space_show_the_sheet_and_three_ways_close_it(cx: &mut TestAppContext) {
    use fini_app::attachments::sheet::Stage;
    let (mut o, desk) = with_parts(cx, PAGE_PART, "att36-sheet");
    click(&mut o, "attachment-0-1");
    let s = sheet_of(&mut o).expect("a click shows the sheet");
    assert_eq!(s.borrow().stage, Stage::Shown);
    assert!(s.borrow().strips.values().any(|i| i.is_some()), "the page is painted");
    assert!(o.view.read_with(o.vcx, |v, _| v.model.toast.is_none()), "no toast in its place");
    let pid = s.borrow().drawing.as_ref().unwrap().lock().unwrap().pid();
    drop(s);
    for close in ["space", "escape", "button"] {
        if sheet_of(&mut o).is_none() {
            o.vcx.simulate_keystrokes("space");
            redraw(&mut o);
        }
        assert!(has(&mut o, "attachment-sheet"), "{close}: Space shows it");
        if close == "button" {
            click(&mut o, "attachment-sheet-close");
        } else {
            o.vcx.simulate_keystrokes(close);
            redraw(&mut o);
        }
        assert!(sheet_of(&mut o).is_none() && !has(&mut o, "attachment-sheet"), "{close} closes it");
        assert_eq!(o.view.read_with(o.vcx, |v, _| v.model.context()), "AttachmentStrip", "{close}: the chip has the focus");
    }
    let alive = std::process::Command::new("/bin/kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().unwrap().success();
    assert!(!alive, "the first sheet's process has ended");
    assert!(desk.calls().is_empty(), "nothing was handed to another program: {:?}", desk.calls());
}

#[gpui::test]
fn att_36_open_with_shows_the_sheet_too(cx: &mut TestAppContext) {
    let (mut o, desk) = with_parts(cx, PAGE_PART, "att36-with");
    click(&mut o, "attachment-0-1");
    o.vcx.simulate_keystrokes("escape");
    redraw(&mut o);
    assert!(sheet_of(&mut o).is_none());
    o.view.update_in(o.vcx, |v, window, cx| v.run("fini.attachment.open_with", Some("Safari"), window, cx));
    redraw(&mut o);
    assert!(has(&mut o, "attachment-sheet"));
    assert!(desk.calls().is_empty(), "no other program gets the file: {:?}", desk.calls());
}

#[gpui::test]
fn att_36_the_sheets_one_line(cx: &mut TestAppContext) {
    use fini_app::attachments::sheet::{BLOCKED, BLOCKED_AND_CUT, CUT, NO_LINKS};
    let (mut o, desk) = with_parts(cx, PAGE_PART, "att36-line");
    click(&mut o, "attachment-0-1");
    let line = |o: &mut Opened| sheet_of(o).unwrap().borrow().line();
    assert_eq!(line(&mut o), Some(BLOCKED));
    assert!(has(&mut o, "attachment-sheet-line"));
    let page = o.vcx.debug_bounds("attachment-sheet-picture").unwrap();
    o.vcx.simulate_click(at(page, 30., 300.), Modifiers::none());
    redraw(&mut o);
    assert_eq!(line(&mut o), Some(BLOCKED), "a click on text says nothing");
    o.vcx.simulate_click(at(page, 30., 25.), Modifiers::none());
    redraw(&mut o);
    assert_eq!(line(&mut o), Some(NO_LINKS));
    assert_eq!(o.vcx.opened_url(), None);
    assert!(desk.calls().is_empty(), "{:?}", desk.calls());

    let long = "--m\r\nContent-Type: text/html; name=\"long.html\"\r\nContent-Disposition: attachment; filename=\"long.html\"\r\n\r\n<div style=\"height:300000px\">x</div>\r\n";
    for (part, says, name) in [(long.to_string(), CUT, "att36-cut"), (long.replace("x</div>", "<img src=\"https://example.com/a.png\"></div>"), BLOCKED_AND_CUT, "att36-blocked-cut")] {
        let (mut o, _) = with_parts(cx, &part, name);
        click(&mut o, "attachment-0-1");
        assert_eq!(sheet_of(&mut o).unwrap().borrow().line(), Some(says));
        assert!(has(&mut o, "attachment-sheet-line"));
    }
}

#[gpui::test]
fn att_36_a_file_that_opens_slowly_says_so(cx: &mut TestAppContext) {
    use fini_app::attachments::sheet::{Stage, BLOCKED, OPENING};
    let (mut o, _) = with_parts(cx, PAGE_PART, "att36-slow");
    click(&mut o, "attachment-0-1");
    // Drawn before any time has passed: put back to a file still being drawn.
    let mut look = |stage: Stage, ms: u64| {
        let s = sheet_of(&mut o).unwrap();
        s.borrow_mut().stage = stage;
        o.vcx.executor().advance_clock(std::time::Duration::from_millis(ms));
        redraw(&mut o);
        let line = s.borrow().line();
        assert_eq!(has(&mut o, "attachment-sheet-line"), line.is_some());
        line
    };
    assert_eq!(look(Stage::Opening, 400), None, "most files are there by then");
    assert_eq!(look(Stage::Opening, 200), Some(OPENING));
    assert_eq!(look(Stage::Shown, 0), Some(BLOCKED), "and it goes once the page is there");
}

#[gpui::test]
fn att_36_a_file_that_cannot_be_drawn_says_so_and_can_be_saved(cx: &mut TestAppContext) {
    use fini_app::attachments::sheet::Stage;
    let (mut o, _) = with_parts(cx, BAD_PART, "att36-bad");
    click(&mut o, "attachment-0-1");
    assert_eq!(sheet_of(&mut o).unwrap().borrow().stage, Stage::Failed);
    click(&mut o, "attachment-sheet-save");
    let toast = o.view.read_with(o.vcx, |v, _| v.model.toast.clone().map(|t| format!("{t:?}")));
    assert!(toast.is_some_and(|t| t.contains("bad.svg")), "saved");
    assert!(sheet_of(&mut o).is_some(), "Save leaves the sheet open");
}

#[gpui::test]
fn att_36_quick_look_steps_through_the_other_files_only(cx: &mut TestAppContext) {
    use fini_app::attachments::desktop::Call;
    let (mut o, desk) = with_parts(cx, &format!("{PAGE_PART}{PDF_PART}"), "att36-mixed");
    click(&mut o, "attachment-0-1");
    o.vcx.simulate_keystrokes("space");
    redraw(&mut o);
    o.vcx.simulate_keystrokes("space");
    redraw(&mut o);
    assert!(sheet_of(&mut o).is_some() && desk.calls().is_empty(), "Space on the page is the sheet, not Quick Look on another file");
    o.vcx.simulate_keystrokes("space right space");
    redraw(&mut o);
    let calls = desk.calls();
    let Some(Call::QuickLook(paths, at)) = calls.iter().find(|c| matches!(c, Call::QuickLook(..))) else { panic!("{calls:?}") };
    let names: Vec<_> = paths.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!((names, *at), (vec!["invite.ics".to_string(), "agenda.pdf".to_string()], 1));
}

#[gpui::test]
fn att_36_the_sheet_scrolls_and_goes_with_its_conversation(cx: &mut TestAppContext) {
    let raws = [html("Vendor <billing@vendor.com>", "Next", "", &body_html("next")), teams_invite(PAGE_PART)];
    let mut o = open(cx, &raws, "att36-leave");
    let _desk = recording_desktop(&mut o, "att36-leave");
    o.view.update(o.vcx, |v, _| fini_app::attachments::area(&mut v.model, |a, _| a.program = Some(crate::drawing::program().into())));
    click(&mut o, "attachment-0-1");
    let s = sheet_of(&mut o).unwrap();
    let first: Vec<u32> = s.borrow().strips.keys().copied().collect();
    s.borrow().page(true);
    redraw(&mut o);
    redraw(&mut o);
    assert!(s.borrow().scroll.offset().y < px(0.));
    assert!(s.borrow().strips.keys().max() > first.iter().max(), "further strips are painted");
    for _ in 0..12 {
        s.borrow().page(true);
        redraw(&mut o);
    }
    assert!(!s.borrow().strips.contains_key(&0), "those far away are let go");
    for _ in 0..12 {
        s.borrow().page(false);
        redraw(&mut o);
    }
    s.borrow().page(true);
    redraw(&mut o);
    o.vcx.simulate_keystrokes("shift-space");
    redraw(&mut o);
    assert_eq!(s.borrow().scroll.offset().y, px(0.), "Shift-Space scrolls the sheet back");
    drop(s);
    o.vcx.simulate_keystrokes("j");
    redraw(&mut o);
    assert!(sheet_of(&mut o).is_none(), "the next conversation has no sheet over it");
}

/// A question of the reader's lies over the sheet, answers first, and leaves
/// the sheet as it was.
#[gpui::test]
fn att_36_a_question_lies_over_the_sheet(cx: &mut TestAppContext) {
    let (mut o, _) = with_parts(cx, PAGE_PART, "att36-question");
    click(&mut o, "attachment-0-1");
    let state = o.view.read_with(o.vcx, |v, _| fini_app::areas::area_ref::<fini_app::reader::ReaderArea>(&v.model).unwrap().state.clone());
    for key in [true, false] {
        state.borrow_mut().export_warning = Some(0);
        o.view.update(o.vcx, |_, cx| cx.notify());
        redraw(&mut o);
        assert!(has(&mut o, "export-cancel"));
        if key {
            o.vcx.simulate_keystrokes("escape");
            redraw(&mut o);
        } else {
            click(&mut o, "export-cancel");
        }
        assert_eq!(state.borrow().export_warning, None, "answered, by key: {key}");
        assert!(sheet_of(&mut o).is_some() && has(&mut o, "attachment-sheet"), "the sheet is still there, by key: {key}");
    }
}

/// The sheet lies under Find's bar, and ⌘F puts it away: a match behind it
/// could not be seen.
#[gpui::test]
fn src_13_the_bar_and_the_sheet(cx: &mut TestAppContext) {
    let (mut o, _desk) = with_parts(cx, PAGE_PART, "src13-sheet");
    focus_reader(&mut o);
    o.vcx.simulate_keystrokes("cmd-f");
    redraw(&mut o);
    click(&mut o, "attachment-0-1");
    let (bar, sheet) = (o.vcx.debug_bounds("find-bar").expect("the bar stays"), o.vcx.debug_bounds("attachment-sheet").expect("the sheet"));
    assert!(sheet.top() >= bar.bottom(), "{sheet:?} is over the bar {bar:?}");
    // Esc is for what lies on top: the sheet, the chip, then the bar.
    for (sheet, bar) in [(false, true), (false, true), (false, false)] {
        o.vcx.simulate_keystrokes("escape");
        redraw(&mut o);
        assert_eq!((has(&mut o, "attachment-sheet"), has(&mut o, "find-bar")), (sheet, bar));
    }
    click(&mut o, "attachment-0-1");
    assert!(has(&mut o, "attachment-sheet"));
    o.vcx.simulate_keystrokes("cmd-f");
    redraw(&mut o);
    assert!(sheet_of(&mut o).is_none() && !has(&mut o, "attachment-sheet"));
    assert!(has(&mut o, "find-bar"));
    assert_eq!(o.view.read_with(o.vcx, |v, _| v.model.context()), "FindText");
}

/// In the narrowest window, with a long name, the buttons stay inside.
#[gpui::test]
fn att_36_the_sheet_fits_a_narrow_window(cx: &mut TestAppContext) {
    let long = format!("{}.html", "a-very-long-name-for-a-page-".repeat(6));
    let (mut o, _) = with_parts(cx, &PAGE_PART.replace("page.html", &long), "att36-narrow");
    // The chip is as long as the name, and runs out of the window.
    let chip = o.vcx.debug_bounds("attachment-0-1").unwrap();
    o.vcx.simulate_click(at(chip, 30., 18.), Modifiers::none());
    redraw(&mut o);
    redraw(&mut o);
    o.vcx.simulate_resize(size(px(520.), px(700.)));
    o.view.update(o.vcx, |v, cx| {
        v.model.stacked_open = true;
        cx.notify();
    });
    redraw(&mut o);
    redraw(&mut o);
    let sheet = o.vcx.debug_bounds("attachment-sheet").expect("the sheet is drawn");
    assert!(sheet.left() >= px(0.) && sheet.right() <= px(520.), "{sheet:?}");
    for id in ["attachment-sheet-save", "attachment-sheet-close", "attachment-sheet-line", "attachment-sheet-page"] {
        let b = o.vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is drawn"));
        assert!(b.left() >= sheet.left() && b.right() <= sheet.right() && b.size.width > px(20.), "{id}: {b:?} in {sheet:?}");
    }
    let (save, close) = (o.vcx.debug_bounds("attachment-sheet-save").unwrap(), o.vcx.debug_bounds("attachment-sheet-close").unwrap());
    assert!(save.right() <= close.left());
}

// ------------------------------------------------------------- a long file name on its chip

/// Every part of a chip lies inside it, and the chip inside the message.
#[gpui::test]
fn a_long_file_name_stays_inside_the_message(cx: &mut TestAppContext) {
    let part = |name: &str| format!("--m\r\nContent-Type: application/pdf; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\r\nx\r\n");
    let names = ["statement_of_work_with_every_page_".repeat(6) + ".pdf", "minutes of the meeting with all the notes ".repeat(5) + ".pdf", "notes.pdf".into(), "plan.pdf".into(), "x".repeat(300)];
    let mut o = open(cx, &[teams_invite(&names.iter().map(|n| part(n)).collect::<String>())], "long-names");
    for wide in [1300., 520.] {
        o.vcx.simulate_resize(size(px(wide), px(900.)));
        o.view.update(o.vcx, |v, cx| {
            v.model.stacked_open = true;
            cx.notify();
        });
        redraw(&mut o);
        redraw(&mut o);
        let pane = o.vcx.debug_bounds("reader").unwrap();
        let mut chips = vec![];
        for (id, name, size) in [
            ("attachment-0-1", "attachment-name-0-1", "attachment-size-0-1"),
            ("attachment-0-2", "attachment-name-0-2", "attachment-size-0-2"),
            ("attachment-0-3", "attachment-name-0-3", "attachment-size-0-3"),
            ("attachment-0-4", "attachment-name-0-4", "attachment-size-0-4"),
            ("attachment-0-5", "attachment-name-0-5", "attachment-size-0-5"),
        ] {
            let chip = o.vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id} at {wide}"));
            assert!(chip.left() >= pane.left() && chip.right() <= pane.right(), "{id} at {wide}: {chip:?} in {pane:?}");
            let (name, size) = (o.vcx.debug_bounds(name).unwrap(), o.vcx.debug_bounds(size).unwrap());
            assert!(name.size.width > px(20.) && name.right() <= size.left() && size.right() <= chip.right(), "{id} at {wide}: {name:?}, {size:?} in {chip:?}");
            chips.push(chip);
        }
        assert_eq!(chips[2].top(), chips[3].top(), "short ones stand side by side");
        assert!(chips[2].right() < chips[3].left() && chips[2].size.width < px(200.), "and are as wide as their names");
        assert!(chips[0].bottom() <= chips[1].top() && chips[1].bottom() <= chips[2].top(), "long ones on lines of their own");
    }
}

/// Rest the mouse at a point until its tooltip is up.
fn rest_at(o: &mut Opened, at: gpui::Point<Pixels>) -> Option<Bounds<Pixels>> {
    o.vcx.simulate_mouse_move(at, None, gpui::Modifiers::none());
    o.vcx.executor().advance_clock(std::time::Duration::from_millis(600));
    redraw(o);
    o.vcx.debug_bounds("tooltip")
}

#[gpui::test]
fn a_tooltip_is_whole_inside_the_window(cx: &mut TestAppContext) {
    let part = |name: &str| format!("--m\r\nContent-Type: application/pdf; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\r\nx\r\n");
    let extra = part(&("x".repeat(300) + ".pdf")) + &part("plan.pdf");
    let mut mail = String::from_utf8(teams_invite(&extra)).unwrap();
    // So many recipients that their names alone would fill the window.
    let many: Vec<String> = (0..400).map(|n| format!("person{n}@example.com")).collect();
    mail = mail.replacen("To: me@example.com", &format!("To: {}", many.join(",\r\n ")), 1);
    let mut o = open(cx, &[mail.into_bytes()], "tooltips");
    for (wide, high) in [(1300., 900.), (520., 600.)] {
        o.vcx.simulate_resize(size(px(wide), px(high)));
        o.view.update(o.vcx, |v, cx| {
            v.model.stacked_open = true;
            cx.notify();
        });
        redraw(&mut o);
        redraw(&mut o);
        for id in ["attachment-0-1", "attachment-0-2", "reader-account-chip", "reader-from-name-0"] {
            let target = o.vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id} at {wide}"));
            // At its left, and at its right edge.
            for at in [target.origin + point(px(3.), px(3.)), target.bottom_right() - point(px(3.), px(3.))] {
                let tip = rest_at(&mut o, at).unwrap_or_else(|| panic!("{id} at {wide}: no tooltip"));
                let text = o.vcx.debug_bounds("tooltip-text").unwrap();
                assert!(tip.left() >= px(0.) && tip.top() >= px(0.) && tip.right() <= px(wide) && tip.bottom() <= px(high), "{id} at {wide}: {tip:?}");
                assert!(text.left() > tip.left() && text.right() < tip.right(), "{id} at {wide}: {text:?} in {tip:?}");
                if id.starts_with("attachment") {
                    assert!(text.bottom() < tip.bottom(), "{id} at {wide}: the whole name, {text:?} in {tip:?}");
                }
                if id == "attachment-0-1" {
                    assert!(text.size.height > px(60.), "300 letters without a space go over several lines: {text:?}");
                }
                assert!(rest_at(&mut o, point(px(wide - 1.), px(1.))).is_none(), "{id} at {wide}: it goes with the mouse");
            }
        }
    }
}

#[gpui::test]
fn a_tooltip_lets_a_click_through_and_goes(cx: &mut TestAppContext) {
    let name = "x".repeat(300) + ".command";
    let mut o = open(cx, &[teams_invite(&format!("--m\r\nContent-Type: application/octet-stream; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\r\necho hi\r\n"))], "tooltip-click");
    recording_desktop(&mut o, "tooltip-click");
    let chip = o.vcx.debug_bounds("attachment-0-1").expect("the chip");
    let at = chip.origin + point(px(30.), px(4.));
    let tip = rest_at(&mut o, at).expect("a tooltip");
    // The box stands to the left of the mouse here, for want of room.
    let on_both = at + point(px(-20.), px(10.));
    assert!(tip.contains(&on_both) && chip.contains(&on_both), "{on_both:?}: {tip:?} over {chip:?}");
    o.vcx.simulate_click(on_both, gpui::Modifiers::none());
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("attachment-confirm").is_some(), "the chip under the tooltip has the click");
    assert!(o.vcx.debug_bounds("tooltip").is_none(), "and the tooltip is gone");
}

#[gpui::test]
fn a_tooltip_goes_when_the_message_scrolls(cx: &mut TestAppContext) {
    let mut o = open(cx, &[teams_invite(PDF_PART)], "tooltip-scroll");
    let at = o.vcx.debug_bounds("attachment-0-1").expect("the chip").center();
    assert!(rest_at(&mut o, at).is_some());
    o.vcx.simulate_event(gpui::ScrollWheelEvent { position: at, delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-40.))), ..Default::default() });
    redraw(&mut o);
    assert!(o.vcx.debug_bounds("tooltip").is_none());
}

#[gpui::test]
fn a_chips_tooltip_goes_when_the_sheet_opens_over_it(cx: &mut TestAppContext) {
    let (mut o, _) = with_parts(cx, PAGE_PART, "tooltip-sheet");
    let at = o.vcx.debug_bounds("attachment-0-1").expect("the chip").center();
    // The chip has the keys, the sheet is closed again, the mouse still rests.
    click(&mut o, "attachment-0-1");
    o.vcx.simulate_keystrokes("escape");
    redraw(&mut o);
    assert!(!has(&mut o, "attachment-sheet"));
    rest_at(&mut o, at + point(px(0.), px(200.)));
    assert!(rest_at(&mut o, at).is_some());
    o.vcx.simulate_keystrokes("space");
    redraw(&mut o);
    assert!(has(&mut o, "attachment-sheet"));
    assert!(!has(&mut o, "tooltip"), "with the mouse where it was");
    assert!(rest_at(&mut o, at + point(px(2.), px(2.))).is_none(), "nor does the chip below the sheet show one");
}
