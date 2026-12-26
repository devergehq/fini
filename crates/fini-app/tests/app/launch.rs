//! A start after one that ended while its first conversation was drawn
//! (REQ-WIN-20): each start is a process of its own.

use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::reader::{self, MemorySource};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::{Frame, WindowKind};
use fini_app::state::session::Session;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_core::class::MailClass;
use fini_render::render::{BlitzEngine, HtmlEngine, RenderError, RenderRequest, RenderedBody};
use gpui::TestAppContext;
use std::cell::RefCell;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

/// Ends the process at the message called "bad", as a full stack does.
struct Ends;

impl HtmlEngine for Ends {
    fn render(&self, req: RenderRequest, deadline: Duration) -> Result<Box<dyn RenderedBody>, RenderError> {
        if req.html.contains("the bad one") {
            std::process::abort();
        }
        BlitzEngine.render(req, deadline)
    }
}

/// Four conversations; the one at row `bad` cannot be drawn.
fn shared(bad: usize) -> SharedRef {
    let mut b = Builder::default().account("a", "A", "me@a.example");
    for i in 0..4 {
        b = b.thread("a", &format!("t{i}"), "Ann", "Hello", MailClass::Important, &[]);
    }
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(b.build(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let mut source = MemorySource::default();
    let rows = WindowModel::new(shared.clone(), WindowKind::Viewer).rows();
    assert_eq!(rows.len(), 4);
    for (i, r) in rows.iter().enumerate() {
        let text = if i == bad { "the bad one" } else { "a good one" };
        for m in shared.borrow().mailbox.thread_messages(&r.thread) {
            source.insert(m.id.clone(), format!("From: Ann <ann@b.example>\r\nTo: me@a.example\r\nSubject: Hello\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>{text}</p>"));
        }
    }
    reader::configure(|s| {
        s.source = Box::new(source);
        s.engine = Box::new(Ends);
    });
    shared
}

/// Not a test by itself: one start of the app, then what `LAUNCH_THEN` says.
#[gpui::test]
fn a_start_in_a_process_of_its_own(cx: &mut TestAppContext) {
    let Ok(then) = std::env::var("LAUNCH_THEN") else { return };
    let dir = fini_app::settings::support_dir();
    let shared = shared(std::env::var("LAUNCH_BAD").unwrap().parse().unwrap());
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    cx.update(|cx| app::open_windows(cx, &shared, &dir));
    cx.run_until_parked();
    let views: Vec<_> = cx.update(app::viewer_windows);
    let row = |cx: &mut TestAppContext| {
        views[0].read_with(cx, |v, _| v.model.focused_thread().and_then(|t| v.model.rows().iter().position(|r| r.thread == t))).unwrap()
    };
    println!("\nstarted: {} viewers, row {:?}, note {}", views.len(), row(cx), dir.join("opening").exists());
    if then == "pick" {
        views[0].update(cx, |v, _, cx| {
            v.model.click_row(3, false);
            cx.notify();
        }).unwrap();
        cx.run_until_parked();
        println!("picked: row {:?}", row(cx));
    }
    if then == "wait" {
        cx.executor().advance_clock(Duration::from_secs(6));
        cx.run_until_parked();
        println!("drawn: note {}", dir.join("opening").exists());
    }
    if then != "killed" {
        cx.update(app::save_session);
        println!("quit: note {}", dir.join("opening").exists());
    }
}

fn start(dir: &Path, bad: usize, then: &str) -> (bool, Vec<String>) {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "launch::a_start_in_a_process_of_its_own", "--nocapture"])
        .env("FINI_SUPPORT_DIR", dir)
        .env("LAUNCH_BAD", bad.to_string())
        .env("LAUNCH_THEN", then)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let said = said.lines().filter(|l| ["started: ", "picked: ", "drawn: ", "quit: "].iter().any(|s| l.starts_with(s))).map(String::from).collect();
    (out.status.success(), said)
}

fn after_a_bad_one(dir: &Path, bad: usize) {
    assert_eq!(start(dir, bad, "quit"), (false, vec![]), "the first start ends while drawing");
    let (ok, said) = start(dir, bad, "pick");
    assert!(ok, "the second works");
    assert_eq!(said, ["started: 1 viewers, row None, note false", "picked: row Some(3)", "quit: note false"]);
    let (ok, said) = start(dir, bad, "wait");
    assert!(ok, "the third remembers");
    assert_eq!(said, ["started: 1 viewers, row Some(3), note true", "drawn: note false", "quit: note false"]);
}

#[test]
fn win_20_a_start_after_one_that_ended_at_the_top_message_opens_none() {
    let dir = tempfile::tempdir().unwrap();
    after_a_bad_one(dir.path(), 0);
}

#[test]
fn win_20_a_start_after_one_that_ended_at_the_remembered_message_opens_none() {
    let dir = tempfile::tempdir().unwrap();
    let shared = shared(1);
    let mut viewer = WindowModel::new(shared.clone(), WindowKind::Viewer);
    viewer.put_cursor(1);
    let thread = WindowModel::thread_window(shared, viewer.focused_thread().unwrap());
    let frame = Frame { x: 0.0, y: 0.0, w: 1300.0, h: 800.0 };
    Session { windows: vec![viewer.saved(frame), thread.saved(frame)] }.save(dir.path()).unwrap();
    after_a_bad_one(dir.path(), 1);
}

/// Ended by the system in that moment: the next start opens none, once.
#[test]
fn win_20_a_start_cut_short_costs_one_selection() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(start(dir.path(), 1, "killed").1, ["started: 1 viewers, row Some(0), note true"]);
    assert_eq!(start(dir.path(), 1, "killed").1, ["started: 1 viewers, row None, note false"]);
    // A quit in that moment costs nothing.
    assert_eq!(start(dir.path(), 1, "quit").1, ["started: 1 viewers, row Some(0), note true", "quit: note false"]);
    assert_eq!(start(dir.path(), 1, "killed").1, ["started: 1 viewers, row Some(0), note true"]);
}
