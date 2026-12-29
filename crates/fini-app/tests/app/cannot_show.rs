//! A message Fini can't show says so, and the rest goes on (REQ-RDR-41). The
//! test's mail names the step that stops (`fini_mime::fault`).

use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::reader::state::{RawTab, ReaderState};
use fini_app::reader::{self, MemorySource};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::class::MailClass;
use fini_core::ids::{MessageId, ThreadId};
use fini_core::label::Label;
use fini_mime::raw::RawMode;
use fini_provider::model::ProviderKind;
use fini_render::darkmode::DarkToggle;
use fini_render::fetch::Fetcher;
use fini_render::readstate::MarkRead;
use fini_render::remote::RemoteMode;
use fini_render::render::{Bitmap, BlitzEngine, HtmlEngine, LinkHit, RenderError, RenderRequest, RenderedBody};
use fini_render::thread::CardState;
use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SAYS: &str = "reader-show-failed-0";
const LINE: &str = "Fini couldn't show this message.";

fn stop(step: &str) -> String {
    format!("fini-test-fault:{step};")
}

fn html(body: &str) -> Vec<u8> {
    format!("From: Vendor <billing@vendor.example>\r\nTo: me@example.com\r\nSubject: S\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body><p>{body}</p></body></html>\r\n").into_bytes()
}

fn plain(body: &str) -> Vec<u8> {
    format!("From: Vendor <billing@vendor.example>\r\nTo: me@example.com\r\nSubject: S\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n").into_bytes()
}

fn invite(more: &str) -> Vec<u8> {
    let ics = format!("BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTART:20300107T040000Z\r\nDTEND:20300107T043000Z\r\nSUMMARY:Numbers\r\nDESCRIPTION:{more}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
    format!("From: Ava <ava@vendor.example>\r\nTo: me@example.com\r\nSubject: S\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: text/plain\r\n\r\nPlease come\r\n--m\r\nContent-Type: text/calendar; method=REQUEST; charset=utf-8\r\n\r\n{ics}\r\n--m--\r\n").into_bytes()
}

struct Opened {
    view: gpui::Entity<MainView>,
    vcx: &'static mut VisualTestContext,
    shared: SharedRef,
    state: Rc<RefCell<ReaderState>>,
}

/// One conversation of each of `threads`' messages, all read, the first open.
fn open(cx: &mut TestAppContext, threads: &[&[Vec<u8>]]) -> Opened {
    let mut b = Builder::default().account("a1", "PER", "me@example.com");
    for i in 1..=threads.len() {
        b = b.thread("a1", &format!("t{i}"), "Vendor", &format!("Subject {i}"), MailClass::Important, &[]);
    }
    let mut mb = b.build();
    let mut src = MemorySource::default();
    for (i, raws) in threads.iter().enumerate() {
        let t = ThreadId::new(format!("t{}", i + 1));
        let first = mb.messages[&MessageId::new(format!("{t}-m1"))].clone();
        let mut ids = vec![];
        for (k, raw) in raws.iter().enumerate() {
            let mut m = first.clone();
            m.id = MessageId::new(format!("{t}-m{}", k + 1));
            m.date_ms = 1_000_000 - i as i64 * 10_000 + k as i64;
            m.labels.remove(&Label::Unread);
            src.insert(m.id.clone(), raw.clone());
            ids.push(m.id.clone());
            mb.messages.insert(m.id.clone(), m);
        }
        let th = mb.threads.iter_mut().find(|x| x.id == t).unwrap();
        th.messages = ids;
        th.last_date_ms = 1_000_000 - i as i64 * 10_000 + raws.len() as i64;
    }
    mb.reindex();
    reader::configure(|s| {
        s.source = Box::new(src);
        s.scale = 1.0;
        s.deadline = Duration::from_secs(30);
        s.mark_read = MarkRead::Manually;
    });
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let (s2, s3) = (shared.clone(), shared.clone());
    cx.update(|cx| app::init(cx, s2));
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    let vcx: &'static mut VisualTestContext = Box::leak(Box::new(vcx.clone()));
    vcx.simulate_resize(size(px(1300.), px(900.)));
    vcx.run_until_parked();
    let state = reader::states().last().cloned().expect("a reader");
    Opened { view, vcx, shared, state }
}

impl Opened {
    fn drawn(&mut self, sel: &'static str) -> bool {
        self.vcx.debug_bounds(sel).is_some()
    }
    fn run(&mut self, cmd: &'static str) {
        self.view.update_in(self.vcx, |v, w, cx| {
            v.model.focus = Pane::Reader;
            v.run(cmd, None, w, cx);
            cx.notify();
        });
        self.vcx.run_until_parked();
    }
    fn go(&mut self, thread: &str) {
        let t = ThreadId::new(thread);
        self.view.update(self.vcx, |v, cx| {
            let i = v.model.rows().iter().position(|r| r.thread == t).unwrap();
            v.model.place_cursor(i, Some(t));
            cx.notify();
        });
        self.vcx.run_until_parked();
    }
    fn body(&self, i: usize) -> String {
        self.state.borrow_mut().cards[i].body_text()
    }
    fn toast(&mut self) -> Option<String> {
        self.view.read_with(self.vcx, |v, _| v.model.toast.as_ref().map(|t| t.to_string()))
    }
}

/// Whichever step stops: the line, the button, the snippet, and the next one opens.
#[gpui::test]
fn rdr_41_a_message_that_cannot_be_shown_says_so_and_the_next_one_opens(cx: &mut TestAppContext) {
    let good = html("All is well here");
    let cases = [("parse", html(&stop("parse"))), ("html", html(&stop("html"))), ("text", plain(&stop("text"))), ("parts", plain(&stop("parts"))), ("invite", invite(&stop("invite"))), ("all", plain(&["parse", "text", "parts"].map(stop).concat()))];
    for (step, raw) in cases {
        let mut o = open(cx, &[&[raw.clone()], &[good.clone()]]);
        assert!(o.drawn(SAYS), "{step}: the reader says so");
        assert_eq!(o.body(0), "Subject 1 — preview text", "{step}: what the list knows of it");
        assert_eq!(o.state.borrow().cards[0].parsed.raw, raw, "{step}: its source is kept as it is");
        assert!(o.drawn("reader-from-0"), "{step}: who it is from");
        let b = o.vcx.debug_bounds("open-in-gmail-0").expect("a way to read it");
        o.vcx.simulate_click(b.center(), Modifiers::none());
        assert_eq!(o.vcx.opened_url().as_deref(), Some("https://mail.google.com/mail/?authuser=me%40example.com#all/t1"), "{step}");
        o.go("t2");
        assert!(!o.drawn(SAYS), "{step}");
        assert!(o.body(0).contains("All is well here"), "{step}: {}", o.body(0));
    }
}

#[gpui::test]
fn rdr_41_the_rest_of_the_conversation_is_shown(cx: &mut TestAppContext) {
    let mut o = open(cx, &[&[html("The first"), html(&stop("parse")), html("The last")]]);
    o.state.borrow_mut().expand_all();
    o.vcx.update(|w, _| w.refresh());
    o.vcx.run_until_parked();
    assert_eq!(o.state.borrow().cards.iter().map(|c| c.broken).collect::<Vec<_>>(), [false, true, false]);
    assert!(o.drawn("reader-show-failed-1") && !o.drawn(SAYS) && !o.drawn("reader-show-failed-2"));
    assert!(o.body(0).contains("The first") && o.body(2).contains("The last"));
}

/// Not a Gmail account: there is no Gmail to point to.
#[gpui::test]
fn rdr_41_without_gmail_it_only_says_that_it_could_not(cx: &mut TestAppContext) {
    let mut o = open(cx, &[&[html(&stop("parse"))]]);
    o.shared.borrow_mut().mailbox.accounts[0].account.provider = ProviderKind::Imap;
    o.vcx.update(|w, _| w.refresh());
    o.vcx.run_until_parked();
    assert!(o.drawn(SAYS) && !o.drawn("open-in-gmail-0"));
}

/// Opened well, and stopped by what the user then asks of it.
#[gpui::test]
fn rdr_41_a_choice_it_cannot_be_drawn_with_says_so_too(cx: &mut TestAppContext) {
    let alternative = format!("From: V <v@vendor.example>\r\nTo: me@example.com\r\nSubject: S\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: text/plain\r\n\r\n{}\r\n--m\r\nContent-Type: text/html\r\n\r\n<p>The page</p>\r\n--m--\r\n", stop("text"));
    let mut o = open(cx, &[&[alternative.into_bytes()]]);
    assert!(!o.drawn(SAYS) && o.body(0).contains("The page"));
    let b = o.vcx.debug_bounds("plain-toggle-0").expect("it has a text part");
    o.vcx.simulate_click(b.center(), Modifiers::none());
    o.vcx.run_until_parked();
    assert!(o.drawn(SAYS));
    assert_eq!(o.body(0), "Subject 1 — preview text");
}

#[gpui::test]
fn rdr_41_the_panels_of_such_a_message_open(cx: &mut TestAppContext) {
    // Its source can't be taken apart: every tab has it whole.
    let mut o = open(cx, &[&[plain(&stop("raw"))]]);
    o.run("fini.view.raw_source");
    assert!(o.drawn("raw-source"));
    {
        let mut s = o.state.borrow_mut();
        s.set_raw_tab(RawTab::MimeTree);
        s.set_raw_mode(RawMode::Decoded);
        let r = s.raw.as_ref().unwrap();
        assert_eq!((r.tab, r.mode), (RawTab::Source, RawMode::Exact));
        assert!(r.copy_text().starts_with("From: Vendor"));
    }
    // A header the metadata panel stops at.
    let raw = String::from_utf8(plain("Words")).unwrap().replace("Subject: S", &format!("Subject: S\r\nX-Note: {}", stop("panel")));
    let mut o = open(cx, &[&[raw.into_bytes()]]);
    assert!(!o.drawn(SAYS) && o.body(0).contains("Words"));
    o.run("fini.view.metadata");
    assert!(o.state.borrow().metadata && o.drawn(SAYS));
}

#[gpui::test]
fn rdr_41_find_goes_on_past_it_and_counts_it(cx: &mut TestAppContext) {
    let mut o = open(cx, &[&[html(&stop("html")), html("a needle"), html("the last")]]);
    assert_eq!(o.state.borrow().cards[0].state, CardState::Collapsed);
    o.state.borrow_mut().find_open(ThreadId::new("t1"), Some("needle"));
    o.view.update(o.vcx, |v, cx| {
        v.model.find.text = "needle".into();
        cx.notify();
    });
    for _ in 0..20 {
        o.vcx.update(|w, _| w.refresh());
        o.vcx.run_until_parked();
    }
    let s = o.state.borrow().find_status().expect("Find is open");
    assert_eq!((s.total, s.failed, s.counting), (1, 1, false), "{s:?}");
}

#[gpui::test]
fn rdr_41_a_reply_never_quotes_nothing_without_a_word(cx: &mut TestAppContext) {
    let raw = plain(&stop("parse"));
    let mut o = open(cx, &[&[raw.clone()]]);
    let store = crate::compose::whole_source::stored();
    store.seal("t1-m1", std::str::from_utf8(&raw).unwrap());
    let eng = fini_app::compose::engine(&o.shared);
    for (cmd, asks) in [("fini.reply", "The original message could not be loaded. Press ⌘↩ again to reply without quoting it."), ("fini.forward", "The original message could not be loaded. Press ⌘↩ again to forward without its text and files.")] {
        o.run(cmd);
        fini_app::integration::runtime::runtime().block_on(fini_app::compose::pump(&eng));
        o.run("fini.compose.tick");
        {
            let mut e = eng.borrow_mut();
            let c = e.composers.values_mut().find(|c| c.awaits.is_some()).expect("it knows that its original is missing");
            c.to = "ava@vendor.example".into();
            assert!(c.quote.is_none());
            assert_eq!(c.original_line(), Some("The original message could not be loaded."), "{cmd}");
        }
        let id = eng.borrow().composers.values().find(|c| c.awaits.is_some()).unwrap().id;
        assert_eq!(eng.borrow_mut().preflight(id), Ok(Some(asks.to_string())), "{cmd}");
        assert!(eng.borrow().sends.is_empty());
        eng.borrow_mut().composers.clear();
        o.view.update(o.vcx, |v, _| v.model.compose = None);
    }
}

/// The sender line is worked out from the source as a reply opens.
#[gpui::test]
fn rdr_41_the_sender_check_of_a_reply_goes_without_it(cx: &mut TestAppContext) {
    let mut o = open(cx, &[&[plain(&stop("parse"))]]);
    o.run("fini.reply");
    assert!(o.view.read_with(o.vcx, |v, _| v.model.compose.is_some()));
    let m = o.shared.borrow().mailbox.messages[&MessageId::new("t1-m1")].clone();
    assert!(reader::sender::facts_here(&m).is_none());
}

#[gpui::test]
fn rdr_41_its_files_cannot_be_reached_and_nothing_stops(cx: &mut TestAppContext) {
    let mut o = open(cx, &[&[plain(&stop("parts"))]]);
    let shown = o.view.update(o.vcx, |v, _| fini_app::attachments::area(&mut v.model, |a, w| a.show_message(w, &ThreadId::new("t1"), &MessageId::new("t1-m1"))));
    assert_eq!(shown, Some(false));
    o.run("fini.attachment.focus_strip");
}

/// The list's own words can't be shown either: the line stands alone.
#[gpui::test]
fn rdr_41_not_even_the_snippet_leaves_the_line(cx: &mut TestAppContext) {
    for step in ["parse", "text", "panel"] {
        let mut o = open(cx, &[&[plain(&stop("parse"))], &[html("All is well here")]]);
        {
            let mut s = o.shared.borrow_mut();
            let m = s.mailbox.messages.get_mut(&MessageId::new("t1-m1")).unwrap();
            (m.snippet, m.subject) = (stop(step), stop(step));
        }
        o.state.borrow_mut().thread = None;
        o.vcx.update(|w, _| w.refresh());
        o.vcx.run_until_parked();
        o.run("fini.view.metadata");
        assert!(o.state.borrow().metadata, "{step}: the panel is asked for");
        assert!(o.drawn(SAYS) && o.drawn("open-in-gmail-0"), "{step}");
        o.go("t2");
        assert!(o.body(0).contains("All is well here"), "{step}");
    }
}

// ---- one engine for all messages ----------------------------------------

/// Blitz, which stops on the window's thread after it has drawn, when the
/// body says so.
struct Stops(Arc<AtomicUsize>);

impl HtmlEngine for Stops {
    fn render(&self, req: RenderRequest, deadline: Duration) -> Result<Box<dyn RenderedBody>, RenderError> {
        let stop = req.html.contains("stop after this");
        let mut r = BlitzEngine.render(req, deadline)?;
        if stop {
            r.paint_rows(0, 20)?;
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("while the body was open");
        }
        Ok(r)
    }
}

/// A page that is drawn, and then can't be read out, or take in its pictures.
#[derive(Clone, Copy, PartialEq)]
enum Later {
    Text,
    Settle,
}

struct Page(Box<dyn RenderedBody>, Later);

impl HtmlEngine for Later {
    fn render(&self, req: RenderRequest, deadline: Duration) -> Result<Box<dyn RenderedBody>, RenderError> {
        Ok(Box::new(Page(BlitzEngine.render(req, deadline)?, *self)))
    }
}

impl RenderedBody for Page {
    fn height(&self) -> f32 {
        self.0.height()
    }
    fn painted_size(&self) -> (u32, u32) {
        self.0.painted_size()
    }
    fn paint_rows(&mut self, y0: u32, rows: u32) -> Result<Bitmap, RenderError> {
        self.0.paint_rows(y0, rows)
    }
    fn paint(&mut self, y: f32, h: f32) -> Result<Bitmap, RenderError> {
        self.0.paint(y, h)
    }
    fn link_at(&mut self, x: f32, y: f32) -> Option<LinkHit> {
        self.0.link_at(x, y)
    }
    fn settle(&mut self, line: f32, deadline: Duration) -> Result<f32, RenderError> {
        assert!(self.1 != Later::Settle, "while its pictures were taken in");
        self.0.settle(line, deadline)
    }
    fn text(&mut self) -> String {
        assert!(self.1 != Later::Text, "while it was read out");
        self.0.text()
    }
}

struct NoPicture;

impl Fetcher for NoPicture {
    fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
        Err("no network in tests".into())
    }
}

#[gpui::test]
fn rdr_41_a_page_that_stops_after_it_was_drawn_says_so(cx: &mut TestAppContext) {
    for later in [Later::Text, Later::Settle] {
        reader::configure(|s| {
            s.engine = Box::new(later);
            s.fetcher = Arc::new(NoPicture);
            s.policy.mode = RemoteMode::Always;
        });
        let mut o = open(cx, &[&[html("<img src=\"https://pictures.example/a.png\">")]]);
        o.state.borrow().downloads_done();
        o.state.borrow_mut().take_pictures(Instant::now() + Duration::from_secs(60));
        o.vcx.update(|w, _| w.refresh());
        o.vcx.run_until_parked();
        assert!(o.drawn(SAYS));
        assert_eq!(o.body(0), "Subject 1 — preview text");
    }
}

/// A picture of a body with several fonts, sizes and styles in it.
fn picture(o: &Opened) -> Vec<Vec<u8>> {
    let s = o.state.borrow();
    s.cards[0].strips.values().map(|i| i.as_ref().expect("painted").as_bytes(0).expect("pixels").to_vec()).collect()
}

#[gpui::test]
fn rdr_41_the_engine_draws_the_next_message_as_a_fresh_one_does(cx: &mut TestAppContext) {
    let rich = html("<b style=\"font-family:Georgia\">Bold</b> <i style=\"font:22px Courier\">slanted</i> <span style=\"color:#a00;font-family:Helvetica\">red</span> 漢字 🙂");
    let mut fresh = open(cx, &[&[rich.clone()]]);
    fresh.vcx.run_until_parked();
    let want = picture(&fresh);
    assert!(!want.is_empty() && want.iter().any(|p| p.iter().any(|b| *b != 0)));
    // On the window's thread with a body open, and on the renderer's own.
    for bad in [html("stop after this <b style=\"font-family:Georgia\">Bold</b>"), html(&format!("{} <i style=\"font:22px Courier\">slanted</i>", stop("layout")))] {
        let stopped = Arc::new(AtomicUsize::new(0));
        reader::configure(|s| s.engine = Box::new(Stops(stopped.clone())));
        let mut o = open(cx, &[&[bad.clone()], &[rich.clone()]]);
        let on_window = bad.windows(15).any(|w| w == b"stop after this");
        assert_eq!((stopped.load(Ordering::SeqCst) > 0, o.drawn(SAYS)), (on_window, on_window), "a page that can't be laid out has its simplified view");
        o.go("t2");
        assert!(o.state.borrow().cards[0].is_html());
        assert!(picture(&o) == want, "the same picture, byte for byte");
        // And one more thing asked of the shared state it was borrowed from.
        o.state.borrow_mut().set_toggle(0, DarkToggle::Original);
    }
}

#[test]
fn rdr_41_what_is_caught_is_told_by_its_place_alone() {
    let raw = plain(&format!("Offer for Quentin {}", stop("parse")));
    let place = fini_core::guard::caught_now(|| fini_mime::ParsedMessage::parse(&raw)).unwrap_err();
    assert!(place.contains("fault.rs:") && !place.contains("Quentin"), "{place}");
}
