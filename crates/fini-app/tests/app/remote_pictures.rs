//! Remote pictures load beside the window (REQ-RDR-39). No network: the
//! server is a stand-in that can hold its answers back.

use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::reader::{self, pictures, state::ReaderState, MemorySource};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, MessageId};
use fini_render::fetch::Fetcher;
use fini_render::pictures::{Limits, AT_ONCE};
use fini_render::reader::Body;
use fini_render::remote::{RemoteChoice, RemoteMode};
use fini_render::select::SelectBy;
use gpui::{px, size, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Log {
    shut: bool,
    asked: Vec<(String, ThreadId)>,
    running: usize,
    most: usize,
}

/// An image server: `https://img.example/<w>x<h>/<name>`.
#[derive(Clone, Default)]
struct Server(Arc<(Mutex<Log>, Condvar)>, Duration);

impl Fetcher for Server {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let (log, bell) = &*self.0;
        let mut l = log.lock().unwrap();
        l.asked.push((url.into(), std::thread::current().id()));
        l.running += 1;
        l.most = l.most.max(l.running);
        // On the window's thread nobody could open the server again.
        let (mut l, _) = bell.wait_timeout_while(l, Duration::from_secs(20), |l| l.shut).unwrap();
        if !self.1.is_zero() {
            drop(l);
            std::thread::sleep(self.1);
            l = log.lock().unwrap();
        }
        l.running -= 1;
        let dim = url.split('/').nth(3).and_then(|d| d.split_once('x')).ok_or("404")?;
        Ok(png(dim.0.parse().map_err(|_| "404")?, dim.1.parse().map_err(|_| "404")?))
    }
}

impl Server {
    fn shut(&self) {
        self.0 .0.lock().unwrap().shut = true;
    }
    fn answer(&self) {
        self.0 .0.lock().unwrap().shut = false;
        self.0 .1.notify_all();
    }
    fn asked(&self) -> Vec<String> {
        self.0 .0.lock().unwrap().asked.iter().map(|a| a.0.clone()).collect()
    }
    fn wait_for(&self, n: usize) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.asked().len() < n {
            assert!(Instant::now() < end, "asked for {:?}, not {n}", self.asked());
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(vec![]);
    image::RgbImage::from_pixel(w, h, image::Rgb([200, 30, 30])).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn html(body: &str) -> Vec<u8> {
    format!("From: Vendor <news@vendor.example>\r\nTo: me@example.com\r\nSubject: S\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body style=\"margin:0\">{body}</body></html>\r\n").into_bytes()
}

fn img(w: u32, h: u32, name: &str, rest: &str) -> String {
    format!("<div><img src=\"https://img.example/{w}x{h}/{name}.png\" {}></div>", if rest.is_empty() { "style=\"display:block\"" } else { rest })
}

fn lines(n: usize) -> String {
    (0..n).map(|i| format!("<p>Line {i} of the text that a person reads.</p>")).collect()
}

struct Opened {
    view: gpui::Entity<MainView>,
    vcx: &'static mut VisualTestContext,
    shared: SharedRef,
    state: Rc<RefCell<ReaderState>>,
}

fn window(cx: &mut TestAppContext, shared: SharedRef) -> Opened {
    let s = shared.clone();
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s, WindowKind::Viewer), None, window, cx));
    let vcx: &'static mut VisualTestContext = Box::leak(Box::new(vcx.clone()));
    vcx.simulate_resize(size(px(1300.), px(900.)));
    vcx.run_until_parked();
    Opened { view, vcx, shared, state: reader::states().last().cloned().expect("a reader") }
}

/// One conversation `t1`, `t2`… for each message, the first one open.
fn open(cx: &mut TestAppContext, server: &Server, mode: RemoteMode, raws: &[Vec<u8>]) -> Opened {
    let mut b = Builder::default().account("a1", "PER", "me@example.com");
    let mut src = MemorySource::default();
    // The list has the newest first, the one added last.
    for (i, raw) in raws.iter().enumerate().rev() {
        b = b.thread("a1", &format!("t{}", i + 1), "Vendor", &format!("Subject {}", i + 1), MailClass::Important, &[]);
        src.insert(MessageId::new(format!("t{}-m1", i + 1)), raw.clone());
    }
    let f = server.clone();
    reader::configure(|s| {
        s.source = Box::new(src);
        s.fetcher = Arc::new(f);
        s.scale = 1.0;
        s.deadline = Duration::from_secs(30);
        s.policy.mode = mode;
    });
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(b.build(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s = shared.clone();
    cx.update(|cx| app::init(cx, s));
    window(cx, shared)
}

impl Opened {
    /// One look for pictures, as the window takes every 50 ms.
    fn look(&mut self) {
        std::thread::sleep(Duration::from_millis(5));
        self.vcx.executor().advance_clock(pictures::LOOK);
        self.vcx.run_until_parked();
    }

    /// Until every picture that comes is in the message.
    fn all_in(&mut self) {
        let end = Instant::now() + Duration::from_secs(30);
        while self.state.borrow().waits_for_pictures() {
            assert!(Instant::now() < end, "still waiting for pictures");
            self.look();
        }
        self.vcx.run_until_parked();
    }

    fn key(&mut self, k: &str) {
        self.vcx.simulate_keystrokes(k);
        self.vcx.run_until_parked();
    }

    fn height(&self) -> f32 {
        match &self.state.borrow().cards[0].body.as_ref().unwrap().body {
            Body::Html(r) => r.height(),
            _ => panic!("not HTML"),
        }
    }

    fn generation(&self) -> u64 {
        self.state.borrow().cards[0].generation
    }

    fn scroll_to(&mut self, y: f32) {
        let s = self.state.borrow().scroll.clone();
        s.set_offset(gpui::point(px(0.), px(-y)));
        self.redraw();
    }

    fn redraw(&mut self) {
        self.vcx.update(|w, _| w.refresh());
        self.vcx.run_until_parked();
    }

    /// The text at the top edge of the column, and its place in the window.
    fn at_top(&mut self) -> (std::ops::Range<usize>, f32) {
        let b = self.vcx.debug_bounds("reader-body-0").unwrap();
        let mut s = self.state.borrow_mut();
        let from = f32::from(s.scroll.bounds().top() - b.top()) + 20.0;
        let Some(Body::Html(r)) = s.cards[0].body.as_mut().map(|b| &mut b.body) else { panic!() };
        let found = (0..20).find_map(|k| r.select(SelectBy::Paragraph, (30.0, from + k as f32 * 4.0), (30.0, from + k as f32 * 4.0))).expect("text at the top");
        (found.range, f32::from(b.top()) + found.rects[0].y0)
    }

    fn place(&mut self, range: std::ops::Range<usize>) -> f32 {
        let b = self.vcx.debug_bounds("reader-body-0").unwrap();
        let mut s = self.state.borrow_mut();
        let Some(Body::Html(r)) = s.cards[0].body.as_mut().map(|b| &mut b.body) else { panic!() };
        f32::from(b.top()) + r.select_range(range).unwrap().rects[0].y0
    }
}

/// The message is on screen while the server says nothing, and the window's
/// thread asks it nothing. The picture is there once it answers.
#[gpui::test]
fn rdr_39_a_message_opens_while_its_pictures_are_still_to_come(cx: &mut TestAppContext) {
    let server = Server::default();
    server.shut();
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&format!("{}{}", lines(3), img(40, 300, "a", "")))]);
    server.wait_for(1);
    let before = o.height();
    assert!(o.vcx.debug_bounds("reader-body-0").is_some() && before > 50.0, "the text is drawn");
    let me = std::thread::current().id();
    assert!(server.0 .0.lock().unwrap().asked.iter().all(|a| a.1 != me), "the window asked the server itself");
    server.answer();
    o.all_in();
    assert!((o.height() - before - 300.0).abs() < 8.0, "{before} and 300 more: {}", o.height());
    // Rounded to whole px where it is drawn.
    assert_eq!(f32::from(o.vcx.debug_bounds("reader-body-0").unwrap().size.height), o.height().ceil(), "and so drawn");
}

#[gpui::test]
fn rdr_39_a_picture_with_a_size_moves_nothing(cx: &mut TestAppContext) {
    let server = Server::default();
    server.shut();
    let body = [
        img(600, 200, "a", "width=\"600\" height=\"200\""),
        // As newsletters have it: the attributes give the shape only.
        img(600, 300, "b", "width=\"600\" height=\"300\" style=\"width:100%;height:auto\""),
        img(50, 40, "c", "style=\"width:100px;height:80px\""),
        lines(3),
    ]
    .concat();
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&body)]);
    server.wait_for(3);
    let before = o.height();
    assert!(before > 200.0 + 260.0 + 80.0, "their room is kept: {before}");
    server.answer();
    o.all_in();
    assert_eq!(o.height(), before);
}

/// The attributes only stand in until the picture is there: its own shape wins.
#[gpui::test]
fn rdr_39_a_picture_that_is_here_has_its_own_shape(cx: &mut TestAppContext) {
    let server = Server::default();
    let body = img(400, 100, "a", "width=\"400\" height=\"400\" style=\"display:block;width:400px;height:auto\"");
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&body)]);
    o.all_in();
    assert!((o.height() - 132.0).abs() < 2.0, "{}", o.height());
}

#[gpui::test]
fn rdr_39_pictures_above_the_line_being_read_do_not_move_it(cx: &mut TestAppContext) {
    let server = Server::default();
    server.shut();
    let body = format!("{}{}{}{}{}", img(60, 250, "a", ""), lines(20), img(60, 170, "b", ""), lines(60), img(60, 90, "c", ""));
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&body)]);
    server.wait_for(3);
    o.scroll_to(1500.0);
    let (text, y) = o.at_top();
    let before = o.height();
    server.answer();
    o.all_in();
    assert!(o.height() > before + 500.0, "all three are in");
    let now = o.place(text);
    assert!((now - y).abs() <= 1.0, "the line went from {y} to {now}");
}

#[gpui::test]
fn rdr_39_sixty_pictures_are_not_sixty_layouts(cx: &mut TestAppContext) {
    let server = Server(Default::default(), Duration::from_millis(60));
    let body: String = (0..60).map(|i| img(50, 10, &format!("p{i}"), "")).collect();
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&body)]);
    let first = o.generation();
    o.all_in();
    assert_eq!(server.asked().len(), 60);
    let layouts = o.generation() - first;
    assert!((1..=8).contains(&layouts), "{layouts} layouts");
    assert!(server.0 .0.lock().unwrap().most <= AT_ONCE, "a few at a time");
}

#[gpui::test]
fn rdr_39_a_message_that_was_left_asks_for_no_more_and_lands_nowhere(cx: &mut TestAppContext) {
    let server = Server::default();
    server.shut();
    let many: String = (0..30).map(|i| img(50, 300, &format!("old{i}"), "")).collect();
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&many), html(&format!("{}{}", lines(2), img(50, 40, "new", "")))]);
    server.wait_for(AT_ONCE);
    o.key("j");
    assert_eq!(o.state.borrow().thread.as_ref().unwrap().as_str(), "t2");
    let text_only = o.height();
    server.answer();
    o.all_in();
    assert!((o.height() - text_only - 40.0).abs() < 8.0, "only its own picture: {text_only}, {}", o.height());
    std::thread::sleep(Duration::from_millis(200));
    let asked = server.asked();
    assert_eq!(asked.iter().filter(|u| u.contains("old")).count(), AT_ONCE, "{asked:?}");
    assert_eq!(asked.iter().filter(|u| u.contains("new")).count(), 1);
}

#[gpui::test]
fn rdr_39_one_message_downloads_only_so_much(cx: &mut TestAppContext) {
    let server = Server::default();
    let one = png(300, 300).len();
    reader::configure(|s| s.limits = Limits { bytes: one * 5 / 2, ..Limits::default() });
    let body: String = (0..12).map(|i| img(300, 300, &format!("p{i}"), "")).collect();
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&body)]);
    o.all_in();
    assert_eq!(o.state.borrow().cards[0].pictures.bytes(), one * 2, "two fit");
}

#[gpui::test]
fn rdr_39_and_only_for_so_long(cx: &mut TestAppContext) {
    let server = Server(Default::default(), Duration::from_millis(300));
    reader::configure(|s| s.limits = Limits { time: Duration::from_millis(500), ..Limits::default() });
    let body: String = (0..30).map(|i| img(50, 10, &format!("p{i}"), "")).collect();
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&body)]);
    o.all_in();
    let n = server.asked().len();
    assert!((1..=2 * AT_ONCE).contains(&n), "{n} of 30");
    assert!(!o.state.borrow().cards[0].pictures.loading());
}

#[gpui::test]
fn rdr_39_quotes_colours_and_width_download_nothing_again(cx: &mut TestAppContext) {
    let server = Server::default();
    let body = format!("{}<div class=\"gmail_quote\"><blockquote>{}</blockquote></div>", img(50, 200, "a", ""), img(50, 100, "b", ""));
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&body)]);
    o.all_in();
    assert_eq!(server.asked().len(), 2);
    assert!(matches!(o.state.borrow_mut().link(0, "fini-action:expand-quotes", ""), reader::state::Effect::Redraw));
    o.redraw();
    assert!(o.state.borrow().cards[0].body.as_ref().unwrap().quotes_expanded);
    assert!(o.height() > 300.0, "both at once: {}", o.height());
    o.view.update(o.vcx, |v, cx| v.system_appearance_changed(gpui::WindowAppearance::Dark, cx));
    o.redraw();
    assert!(o.height() > 200.0, "in the other colours: {}", o.height());
    o.vcx.simulate_resize(size(px(1700.), px(900.)));
    o.redraw();
    assert!(o.height() > 200.0);
    o.all_in();
    assert_eq!(server.asked().len(), 2);
}

/// The other appearance draws the message again, with what was chosen for it:
/// pictures loaded once, quotes opened, and nothing asked of a server twice.
#[gpui::test]
fn rdr_11_the_appearance_changes_and_load_once_and_opened_quotes_stay(cx: &mut TestAppContext) {
    let server = Server::default();
    let body = format!("{}<div class=\"gmail_quote\"><blockquote>{}</blockquote></div>", img(50, 200, "a", ""), img(50, 100, "b", ""));
    let mut o = open(cx, &server, RemoteMode::Ask, &[html(&body)]);
    o.all_in();
    assert!(server.asked().is_empty(), "not allowed yet");
    o.state.borrow_mut().choose(0, RemoteChoice::LoadOnce);
    o.state.borrow_mut().link(0, "fini-action:expand-quotes", "");
    o.redraw();
    o.all_in();
    let (whole, asked) = (o.height(), server.asked().len());
    assert!(whole > 300.0 && asked == 2, "both pictures: {whole}, {asked}");
    for (to, dark) in [(gpui::WindowAppearance::Dark, true), (gpui::WindowAppearance::Light, false)] {
        o.view.update(o.vcx, |v, cx| v.system_appearance_changed(to, cx));
        o.redraw();
        o.all_in();
        assert_eq!(o.state.borrow().dark, Some(dark), "it did change");
        assert!(o.state.borrow().cards[0].body.as_ref().unwrap().quotes_expanded, "dark {dark}: the quotes stay open");
        assert!((o.height() - whole).abs() < 2.0, "dark {dark}: the pictures stay: {} of {whole}", o.height());
        assert!(o.state.borrow().cards[0].body.as_ref().unwrap().banner.as_ref().is_none_or(|b| b.choices.is_empty()), "dark {dark}: nothing left to allow");
        assert_eq!(server.asked().len(), 2, "dark {dark}: nothing downloaded again");
    }
    // Once is once: opened again, it asks again.
    o.state.borrow_mut().show(None, vec![], false, Instant::now());
    o.redraw();
    assert!(o.height() < 60.0, "blocked again: {}", o.height());
}

/// Pictures nobody allowed stay blocked in the other appearance.
#[gpui::test]
fn rdr_11_the_appearance_changes_and_blocked_pictures_stay_blocked(cx: &mut TestAppContext) {
    let server = Server::default();
    let mut o = open(cx, &server, RemoteMode::Ask, &[html(&img(50, 200, "a", ""))]);
    o.view.update(o.vcx, |v, cx| v.system_appearance_changed(gpui::WindowAppearance::Dark, cx));
    o.redraw();
    o.all_in();
    assert_eq!(o.state.borrow().dark, Some(true));
    assert!(server.asked().is_empty() && o.height() < 60.0, "{:?}, {}", server.asked(), o.height());
    assert!(!o.state.borrow().cards[0].body.as_ref().unwrap().banner.as_ref().unwrap().choices.is_empty(), "and can still be allowed");
}

/// The plain text someone switched to, and Adapted colours, stay too. The
/// message is laid out once for the change.
#[gpui::test]
fn rdr_15_the_appearance_changes_and_the_plain_text_stays(cx: &mut TestAppContext) {
    let server = Server::default();
    let raw = b"From: Vendor <news@vendor.com>\r\nTo: me@example.com\r\nSubject: Both\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nIn plain words\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>In colour</p>\r\n--b--\r\n".to_vec();
    let mut o = open(cx, &server, RemoteMode::Ask, &[raw]);
    o.state.borrow_mut().show_plain(0, true);
    o.redraw();
    let first = o.generation();
    o.view.update(o.vcx, |v, cx| v.system_appearance_changed(gpui::WindowAppearance::Dark, cx));
    o.redraw();
    {
        let s = o.state.borrow();
        let b = s.cards[0].body.as_ref().unwrap();
        assert!(b.showing_plain && matches!(b.body, Body::Plain(_)));
    }
    assert_eq!(o.generation(), first + 1);
    o.state.borrow_mut().show_plain(0, false);
    o.redraw();
    let s = o.state.borrow();
    assert_eq!(s.cards[0].body.as_ref().unwrap().dark.as_ref().map(|d| d.scheme), Some(fini_render::render::Scheme::Dark), "the HTML is in the new appearance");
}

/// An account is removed. Its wipe never starts: its future is dropped.
fn remove_account(id: &str) {
    use fini_app::accounts;
    use fini_core::{secret::MemorySecretStore, SecretStore};
    let secrets: std::sync::Arc<dyn SecretStore> = std::sync::Arc::new(MemorySecretStore::new());
    let dir = tempfile::tempdir().unwrap();
    let paths = fini_store::StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = std::sync::Arc::new(fini_store::Store::open(paths, secrets.as_ref()).unwrap());
    let connector = accounts::Connector {
        origin: fini_sync::GoogleOrigin::Google,
        secrets,
        opener: std::sync::Arc::new(accounts::DesktopOpener(std::sync::Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()))),
        clock: fini_sync::ManualClock::new(0),
        store,
        wipe: None,
    };
    let hub = fini_app::integration::engine::Integration::new(fini_triage::Triage::with_defaults()).hub;
    let compose = std::rc::Rc::new(std::cell::RefCell::new(fini_app::compose::engine::ComposeEngine::with_store(Box::new(fini_app::compose::store::MemoryStore::default()))));
    drop(accounts::remove(&AccountId::new(id), "", &connector, &hub, &compose));
}

/// Going back to a message shown a moment ago shows it whole at once.
#[gpui::test]
fn rdr_39_the_last_messages_keep_their_pictures(cx: &mut TestAppContext) {
    let server = Server::default();
    let raws: Vec<_> = (0..8).map(|i| html(&img(50, 200 + i, &format!("m{i}"), ""))).collect();
    let mut o = open(cx, &server, RemoteMode::Always, &raws);
    o.all_in();
    o.key("j");
    o.all_in();
    o.key("k");
    assert!((o.height() - 232.0).abs() < 2.0, "in the first frame: {}", o.height());
    assert_eq!(server.asked().len(), 2);
    for _ in 0..7 {
        o.key("j");
        o.all_in();
    }
    assert_eq!((server.asked().len(), reader::shared().borrow().recent.len()), (8, 5));
    // Not when the choice changes, nor for an account that is gone.
    pictures::forget(Some(&AccountId::new("another")));
    assert_eq!(reader::shared().borrow().recent.len(), 5);
    remove_account("a1");
    assert!(reader::shared().borrow().recent.is_empty());
    o.key("k");
    o.all_in();
    o.key("j");
    assert_eq!(reader::shared().borrow().recent.len(), 1);
    reader::set_remote_mode(RemoteMode::Never);
    assert!(reader::shared().borrow().recent.is_empty());
    o.redraw();
    assert!(o.height() < 60.0, "nor in the open message: {}", o.height());
    assert_eq!(o.state.borrow().cards[0].pictures.bytes(), 0);
}

/// Never while messages are still on their way: nothing more is asked for.
#[gpui::test]
fn rdr_39_never_stops_what_was_not_started(cx: &mut TestAppContext) {
    let server = Server::default();
    server.shut();
    let many: String = (0..30).map(|i| img(50, 30, &format!("p{i}"), "")).collect();
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&many)]);
    server.wait_for(AT_ONCE);
    reader::set_remote_mode(RemoteMode::Never);
    o.redraw();
    let h = o.height();
    server.answer();
    o.all_in();
    std::thread::sleep(Duration::from_millis(200));
    o.redraw();
    assert_eq!((server.asked().len(), o.height()), (AT_ONCE, h));
}

#[gpui::test]
fn rdr_39_what_may_load_is_decided_as_before(cx: &mut TestAppContext) {
    let pixel = "<img src=\"https://img.example/5x5/open.gif\" width=\"1\" height=\"1\"><img src=\"https://img.example/5x5/hid.png\" style=\"display:none\">";
    let raw = html(&format!("{}{pixel}{}", img(50, 40, "a", ""), lines(2)));
    for (mode, choice, loads) in [
        (RemoteMode::Always, None, true),
        (RemoteMode::Never, None, false),
        (RemoteMode::Ask, None, false),
        (RemoteMode::Ask, Some(RemoteChoice::LoadOnce), true),
        (RemoteMode::Ask, Some(RemoteChoice::AlwaysFromSender), true),
    ] {
        let server = Server::default();
        reader::configure(|s| s.exceptions.clear());
        pictures::forget(None);
        let mut o = open(cx, &server, mode, &[raw.clone(), raw.clone()]);
        if let Some(c) = choice {
            o.state.borrow_mut().choose(0, c);
        }
        o.redraw();
        o.all_in();
        let want: &[&str] = if loads { &["https://img.example/50x40/a.png"] } else { &[] };
        assert_eq!(server.asked(), want, "{mode:?} {choice:?}");
        // Load once is this message only.
        o.key("j");
        o.all_in();
        let again = loads && choice != Some(RemoteChoice::LoadOnce);
        assert_eq!(server.asked().len(), want.len() + again as usize, "{mode:?} {choice:?}, the next message");
    }
}

#[gpui::test]
fn rdr_39_selection_and_find_follow_the_text(cx: &mut TestAppContext) {
    let server = Server::default();
    server.shut();
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&format!("{}<p>the escrow clause</p>{}", img(50, 200, "a", ""), lines(2)))]);
    server.wait_for(1);
    o.view.update(o.vcx, |v, _| v.model.focus = Pane::Reader);
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.find", Some("escrow"), w, cx));
    (0..3).for_each(|_| o.redraw());
    let found = |o: &Opened| o.state.borrow_mut().find_places(0, 0.0, 5000.0).into_iter().map(|(_, r)| r.y0).collect::<Vec<_>>();
    let was = found(&o);
    assert_eq!(was.len(), 1);
    o.state.borrow_mut().press_body(0, (30.0, was[0] + 5.0), 3);
    o.state.borrow_mut().press = None;
    let picked = |o: &Opened| (o.state.borrow().selection.clone(), o.state.borrow().html_selection.as_ref().map(|h| h.rects[0].y0));
    let (text, y) = picked(&o);
    assert_eq!(text.as_deref(), Some("the escrow clause"));
    server.answer();
    o.all_in();
    (0..3).for_each(|_| o.redraw());
    let (text, now) = picked(&o);
    assert_eq!(text.as_deref(), Some("the escrow clause"), "still selected");
    assert!((now.unwrap() - y.unwrap() - 200.0).abs() < 8.0, "and drawn where the text is");
    let is = found(&o);
    assert!(is.len() == 1 && (is[0] - was[0] - 200.0).abs() < 8.0, "{was:?} {is:?}");
}

/// Not under a mouse button held down: the drag goes on.
#[gpui::test]
fn rdr_39_a_drag_is_not_disturbed(cx: &mut TestAppContext) {
    let server = Server::default();
    server.shut();
    let mut o = open(cx, &server, RemoteMode::Always, &[html(&format!("{}{}", img(50, 200, "a", ""), lines(2)))]);
    server.wait_for(1);
    o.state.borrow_mut().press_body(0, (30.0, 20.0), 1);
    let before = o.height();
    server.answer();
    o.state.borrow().downloads_done();
    (0..10).for_each(|_| o.look());
    assert!(o.height() == before && o.state.borrow().press.is_some());
    o.state.borrow_mut().press = None;
    o.all_in();
    assert!(o.height() > before + 190.0);
}

#[gpui::test]
fn rdr_39_two_windows_each_get_theirs(cx: &mut TestAppContext) {
    let server = Server::default();
    server.shut();
    let mut a = open(cx, &server, RemoteMode::Always, &[html(&img(50, 200, "a", ""))]);
    let mut b = window(cx, a.shared.clone());
    server.wait_for(2);
    server.answer();
    a.all_in();
    b.all_in();
    assert!(a.height() > 190.0 && b.height() > 190.0);
}
