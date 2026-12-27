//! One list of the system's fonts for all messages (REQ-RDR-40). The list
//! belongs to the program, so these tests take turns.

use fini_render::fonts;
use fini_render::net::LocalNet;
use fini_render::render::{BlitzEngine, HtmlEngine, RenderRequest, Scheme};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

static TURN: Mutex<()> = Mutex::new(());

/// This test's turn, with no list read yet.
fn turn() -> MutexGuard<'static, ()> {
    let t = TURN.lock().unwrap_or_else(|e| e.into_inner());
    fonts::break_it(false);
    fonts::forget();
    t
}

/// The message as it is drawn, with its height.
fn draw(html: &str) -> (f32, Vec<u8>) {
    let req = RenderRequest { html: html.into(), width: 500, scale: 1.0, scheme: Scheme::Light, theme_css: None, reader_css: None, net: Arc::new(LocalNet::default()) };
    let mut b = BlitzEngine.render(req, Duration::from_secs(60)).expect("rendered");
    let h = b.height();
    (h, b.paint(0.0, h).unwrap().rgba)
}

fn wait_for(what: &str, ok: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ok() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

const MAILS: [&str; 5] = [
    "<p style=\"font-family:Georgia\">Quarterly <b>numbers</b> <i>review</i></p><ul><li>one<li>two</ul>",
    "<p style=\"font-family:'Courier New'\">code 漢字 かな</p><code>x = 1</code>",
    "<p style=\"font-family:No Such Font,Times New Roman\">words שלום العربية</p>",
    "<p style=\"font-family:sans-serif\">ไทย हिन्दी Ελληνικά 🙂</p>",
    "<p>plain</p>",
];

/// The guard for how fast messages open: a list for each would be 41 here.
#[test]
fn rdr_40_many_messages_read_the_fonts_once_beside_the_window() {
    let _t = turn();
    let (before, copies) = (fonts::readers().len(), fonts::copies());
    fonts::prepare();
    wait_for("the list is read before a message needs it", || fonts::readers().len() > before);
    for i in 0..40 {
        draw(MAILS[i % 5]);
    }
    assert_eq!(fonts::readers()[before..], ["fini-fonts"]);
    assert_eq!(fonts::copies() - copies, 40, "Blitz read a list by itself for the others");
}

/// Blitz reads a list by itself, uncounted, for a document that is given none.
/// So documents are made in one place, which gives them a copy.
#[test]
fn rdr_40_documents_are_made_in_one_place() {
    fn rust(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            if e.is_dir() {
                rust(&e, out);
            } else if e.extension().is_some_and(|x| x == "rs") {
                out.push(e);
            }
        }
    }
    let mut files = vec![];
    for c in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/..")).unwrap().map(|c| c.unwrap().path().join("src")) {
        if c.is_dir() {
            rust(&c, &mut files);
        }
    }
    assert!(files.len() > 50, "{}", files.len());
    let made: Vec<_> = files.iter().flat_map(|f| vec![f.file_name().unwrap().to_owned(); std::fs::read_to_string(f).unwrap().matches("DocumentConfig {").count()]).collect();
    assert_eq!(made, ["render.rs"]);
}

/// Opened before there is a list, one reads it and the others wait for that.
#[test]
fn rdr_40_messages_opened_at_once_share_the_first_read() {
    let _t = turn();
    let before = fonts::readers().len();
    std::thread::scope(|s| {
        for m in MAILS {
            s.spawn(move || draw(m));
        }
    });
    assert_eq!(fonts::readers().len(), before + 1);
}

/// Drawn from the shared list by eight threads at once, each message looks as
/// it does with a list of its own, also when that is because the shared one
/// cannot be read.
#[test]
fn rdr_40_every_message_looks_as_with_a_list_of_its_own() {
    let _t = turn();
    fonts::break_it(true);
    let before = fonts::readers().len();
    let own = MAILS.map(draw);
    assert_eq!(fonts::readers().len(), before + 5, "each read its own, and opened");
    fonts::break_it(false);
    std::thread::scope(|s| {
        for n in 0..8 {
            let own = &own;
            s.spawn(move || {
                for i in 0..10 {
                    let k = (n + i) % 5;
                    assert!(draw(MAILS[k]) == own[k], "{}", MAILS[k]);
                }
            });
        }
    });
    assert_eq!(fonts::readers().len(), before + 6);
}

/// Font Book installs a family font by font. That is not a read for each.
#[test]
fn rdr_40_many_changes_in_a_row_are_few_reads() {
    let _t = turn();
    let before = fonts::readers().len();
    fonts::changed();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(fonts::readers().len(), before, "no message has been opened yet");
    draw(MAILS[4]);
    for _ in 0..200 {
        fonts::changed();
    }
    wait_for("read again", || fonts::readers().len() > before + 1);
    std::thread::sleep(Duration::from_millis(300));
    let reads = fonts::readers().len() - before - 1;
    assert!((1..=10).contains(&reads), "{reads} reads for 200 changes");
}

/// A list that cannot be read again leaves the one there is.
#[test]
fn rdr_40_a_failed_read_keeps_the_old_list() {
    let _t = turn();
    draw(MAILS[4]);
    let before = fonts::readers().len();
    fonts::break_it(true);
    fonts::changed();
    std::thread::sleep(Duration::from_millis(200));
    draw(MAILS[4]);
    assert_eq!(fonts::readers().len(), before, "the message had to read its own");
    fonts::break_it(false);
}
