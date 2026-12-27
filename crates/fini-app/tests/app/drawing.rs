//! REQ-ATT-36: the process that draws an HTML or SVG attachment, on files that
//! mean harm and on files that ask for others.

use fini_app::attachments::drawing::{Drawing, Kind, MOST_BYTES, MOST_ROWS};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// Fini's program, started once before: macOS looks at a newly built one on its
/// first start, which can take longer than the app waits for an answer.
pub fn program() -> &'static Path {
    static KNOWN: std::sync::Once = std::sync::Once::new();
    let p = Path::new(env!("CARGO_BIN_EXE_fini-app"));
    KNOWN.call_once(|| {
        let ended = std::process::Command::new(p).arg(fini_app::attachments::drawing::ARGUMENT).env_clear().stdin(std::process::Stdio::null()).status().unwrap();
        assert!(ended.success(), "{ended}");
    });
    p
}

fn open(kind: Kind, file: &[u8]) -> Option<Drawing> {
    Drawing::open(crate::drawing::program(), kind, file, 400, 1.0, |_| {})
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().unwrap().success()
}

fn gone(pid: u32) -> bool {
    let t = Instant::now();
    while alive(pid) {
        if t.elapsed() > Duration::from_secs(30) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// How many pixels are about this colour.
fn count(d: &mut Drawing, colour: [u8; 3]) -> usize {
    let p = d.paint(0, d.rows).expect("a picture");
    p.rgba.chunks(4).filter(|c| (0..3).all(|i| c[i].abs_diff(colour[i]) < 40)).count()
}

fn svg(inside: &str) -> String {
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"200\" height=\"100\">{inside}</svg>")
}

/// A small page that takes far longer to draw than anyone waits: every rule is
/// tried on every element and on those around it.
fn endless() -> String {
    let rules: String = (0..2_000).map(|i| format!("* * * * * *:nth-child({}n+1) *{{top:{i}px}}", i + 3)).collect();
    format!("<html><head><style>{rules}</style></head><body>{}{}</body></html>", "<div>".repeat(20), "<p><b>x</b></p>".repeat(20_000))
}

const GREEN: [u8; 3] = [0, 128, 0];
const RED: [u8; 3] = [255, 0, 0];

#[test]
fn att_36_html_and_svg_are_drawn() {
    let mut h = open(Kind::Html, b"<p style='background:green;height:50px'>hello</p>").unwrap();
    assert!(count(&mut h, GREEN) > 5_000 && !h.blocked);
    let plain = svg("<rect width='200' height='100' fill='green'/>");
    let mut s = open(Kind::Svg, plain.as_bytes()).unwrap();
    assert!(count(&mut s, GREEN) > 15_000 && !s.blocked);
    let mut z = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
    z.write_all(plain.as_bytes()).unwrap();
    assert!(count(&mut open(Kind::Svg, &z.finish().unwrap()).unwrap(), GREEN) > 15_000, "svgz");
}

/// The page lies on white. A pixel left partly clear would be drawn too dark.
#[test]
fn att_36_edges_blend_into_white() {
    let round = svg("<rect width='200' height='100' rx='30' fill='#e8eef7'/>");
    for (kind, file) in [(Kind::Svg, round.as_str()), (Kind::Html, "<p style='color:#e8eef7;font-size:40px'>Soft</p>")] {
        let mut d = open(kind, file.as_bytes()).unwrap();
        let p = d.paint(0, d.rows).unwrap();
        assert!(p.rgba.chunks(4).all(|c| c[3] == 255), "{kind:?}: nothing is left clear");
        let darkest = p.rgba.chunks(4).map(|c| c[0]).min().unwrap();
        assert!(darkest >= 0xe8 - 2, "{kind:?}: no pixel is darker than the colour drawn: {darkest}");
        assert_eq!(p.rgba[p.rgba.len() - 4..], [255; 4], "{kind:?}: the page is white");
    }
}

/// A page longer than the longest picture is cut there, and says so.
#[test]
fn att_36_a_page_too_long_is_cut() {
    for (px, cut) in [(MOST_ROWS - 100, false), (MOST_ROWS + 100, true)] {
        let mut d = open(Kind::Html, format!("<body style='margin:0'><div style='height:{px}px'>x</div>").as_bytes()).unwrap();
        assert_eq!((d.rows == MOST_ROWS, d.cut), (cut, cut), "{} rows", d.rows);
        assert!(d.paint(d.rows - 1, 1).is_some(), "its last row is drawn");
    }
}

#[test]
fn att_36_what_cannot_be_drawn_is_refused() {
    assert!(open(Kind::Svg, b"not a drawing").is_none());
    assert!(open(Kind::Svg, b"").is_none());
    assert!(open(Kind::Html, &vec![b' '; MOST_BYTES + 1]).is_none(), "too large");
    let mut z = flate2::write::GzEncoder::new(vec![], flate2::Compression::best());
    z.write_all(svg("").as_bytes()).unwrap();
    z.write_all(&vec![b' '; MOST_BYTES]).unwrap();
    assert!(open(Kind::Svg, &z.finish().unwrap()).is_none(), "too large once unpacked");
}

/// None of these may end the app, and the next file is drawn as ever.
#[test]
fn att_36_a_file_that_means_harm_ends_only_its_own_process() {
    let mut lol = String::from("<!DOCTYPE svg [<!ENTITY a0 \"<rect width='1' height='1'/>\">");
    for i in 1..12 {
        lol += &format!("<!ENTITY a{i} \"{}\">", format!("&a{};", i - 1).repeat(10));
    }
    lol += "]>";
    let uses: String = (1..12).map(|i| format!("<g id='u{i}'>{}</g>", format!("<use xlink:href='#u{}'/>", i - 1).repeat(10))).collect();
    let files = [
        ("deep svg", Kind::Svg, svg(&("<g>".repeat(200_000) + &"</g>".repeat(200_000)))),
        ("entities in entities", Kind::Svg, lol + &svg("&a11;")),
        ("use of use", Kind::Svg, svg(&format!("<defs><rect id='u0' width='1' height='1'/>{uses}</defs><use xlink:href='#u11'/>"))),
        ("huge drawing", Kind::Svg, "<svg xmlns='http://www.w3.org/2000/svg' width='2000000000' height='2000000000'><rect width='100%' height='100%'/></svg>".into()),
        ("huge page", Kind::Html, "<div style='width:900000px;height:90000000px;background:red'>x</div>".into()),
        ("deep html", Kind::Html, "<div>".repeat(200_000)),
    ];
    for (name, kind, file) in files {
        let t = Instant::now();
        let mut pid = 0;
        let drawn = open(kind, file.as_bytes()).map(|mut d| {
            pid = d.pid();
            d.paint(0, 100).is_some()
        });
        println!("RESULT {name}: {drawn:?} in {:?}", t.elapsed());
        assert!(pid == 0 || gone(pid), "{name}");
    }
    assert!(open(Kind::Html, b"<p>fine</p>").is_some());
}

#[test]
fn att_36_no_file_of_this_mac_is_drawn() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("red.svg");
    std::fs::write(&at, svg("<rect id='r' width='200' height='50' fill='red'/>")).unwrap();
    let mut png = std::io::Cursor::new(vec![]);
    image::RgbaImage::from_pixel(200, 50, image::Rgba([255, 0, 0, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let pic = dir.path().join("red.png");
    std::fs::write(&pic, png.get_ref()).unwrap();
    let up = "../".repeat(30);
    for p in [&at, &pic] {
        let abs = p.display().to_string();
        for to in [abs.clone(), format!("file://{abs}"), format!("{up}{}", &abs[1..])] {
            for ask in [
                format!("<image href='{to}' width='200' height='50'/>"),
                format!("<image xlink:href='{to}' width='200' height='50'/>"),
                format!("<use href='{to}#r'/>"),
                format!("<rect width='200' height='50' style='fill:url({to}#r)'/>").replace("fill:url", "stroke:none;fill:url"),
            ] {
                let file = svg(&format!("{ask}<rect y='50' width='200' height='50' fill='green'/>"));
                let mut d = open(Kind::Svg, file.as_bytes()).unwrap_or_else(|| panic!("{ask}: not drawn"));
                assert_eq!(count(&mut d, RED), 0, "{ask}");
                assert!(count(&mut d, GREEN) > 5_000, "{ask}: the rest is drawn");
                assert!(d.blocked, "{ask}: said");
            }
            let page = format!("<img src='{to}' width=200 height=50><div style='background:url({to});height:50px'></div><p style='background:green;height:50px'>x</p>");
            let mut d = open(Kind::Html, page.as_bytes()).unwrap();
            assert_eq!(count(&mut d, RED), 0, "{page}");
            assert!(count(&mut d, GREEN) > 5_000, "{page}: the rest is drawn");
        }
    }
}

#[test]
fn att_36_links_are_found_and_remote_content_is_said() {
    let mut d = open(Kind::Html, b"<a href='https://example.com/' style='display:block;height:40px'>a link</a><p style='height:60px'>text</p>").unwrap();
    assert!(d.link_at(20.0, 15.0) && !d.link_at(20.0, 90.0) && !d.blocked);
    assert!(open(Kind::Html, b"<img src='https://example.com/a.png'>text").unwrap().blocked);
    assert!(open(Kind::Svg, svg("<image href='https://example.com/a.png' width='9' height='9'/>").as_bytes()).unwrap().blocked);
    assert!(!open(Kind::Svg, svg("<a href='https://example.com/'><rect width='9' height='9'/></a>").as_bytes()).unwrap().blocked, "a link is no content");
}

/// A sheet closed while its file is still being drawn, or before the process
/// has even started, ends the drawing: nobody waits for it.
#[test]
fn att_36_closing_the_sheet_ends_a_drawing_under_way() {
    use fini_app::attachments::sheet::{started, Sheet};
    let raw = b"From: a@client.example\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\nContent-Type: text/html; name=\"a.html\"\r\nContent-Disposition: attachment; filename=\"a.html\"\r\n\r\n<p>x</p>\r\n--m--\r\n";
    let thread = fini_core::ids::ThreadId::new("t");
    for closed_first in [false, true] {
        let (record, bytes) = fini_app::attachments::meta::from_raw(&"a1".into(), &fini_core::ids::MessageId::new("m"), &thread, "", 0, raw).remove(0);
        let mut sheet = Some(Sheet::new(record, thread.clone(), bytes, "".into()));
        let ending = sheet.as_ref().unwrap().ending.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let file = endless();
        let work = std::thread::spawn(move || {
            Drawing::open(crate::drawing::program(), Kind::Html, file.as_bytes(), 400, 1.0, |stop| {
                if closed_first {
                    wait.recv().unwrap();
                }
                started(&ending, stop.clone());
                tx.send(stop).unwrap();
            })
        });
        if closed_first {
            sheet = None;
            go.send(()).unwrap();
        }
        let stop = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        if !closed_first {
            // Long enough for the drawing to have begun.
            std::thread::sleep(Duration::from_millis(500));
            assert!(!stop.ended(), "it is still drawing");
        }
        drop(sheet);
        assert!(stop.ended(), "closed first: {closed_first}");
        assert!(work.join().unwrap().is_none());
    }
}

#[test]
fn att_36_the_process_ends_with_the_sheet() {
    let d = open(Kind::Html, b"<p>x</p>").unwrap();
    let pid = d.pid();
    assert!(alive(pid));
    drop(d);
    assert!(gone(pid));
}

/// A program that answers with `says` and then stays. It has run once before
/// it is used: macOS may take seconds to look at a new program.
#[cfg(unix)]
fn script(p: &Path, says: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(p, format!("#!/bin/sh\n[ -n \"$FIRST\" ] && exit 0\n{says}\nexec /bin/sleep 60\n")).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(std::process::Command::new(p).env("FIRST", "1").status().unwrap().success());
}

/// A strip of another size than asked for is not taken.
#[cfg(unix)]
#[test]
fn att_36_a_strip_of_the_wrong_size_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    // Open: 1 by 1. Paint: `w` by 1, with the bytes of that size.
    for (w, pixels, right) in [(1, 4, true), (2, 8, false), (1, 8, false)] {
        let p = dir.path().join(format!("answers-{w}-{pixels}"));
        let said = format!("printf '\\012\\000\\000\\000\\001\\000\\001\\000\\000\\000\\001\\000\\000\\000\\{:03o}\\000\\000\\000\\001\\{w:03o}\\000\\000\\000\\001\\000\\000\\000{}'", 9 + pixels, "\\001".repeat(pixels));
        script(&p, &said);
        let mut d = Drawing::open(&p, Kind::Html, b"x", 400, 1.0, |_| {}).unwrap();
        assert_eq!(d.paint(0, 1).is_some(), right, "{w} wide, {pixels} bytes");
    }
}

/// The app believes no size it is told, and does not wait for ever.
#[cfg(unix)]
#[test]
fn att_36_a_wrong_answer_or_none_is_the_end_of_it() {
    let dir = tempfile::tempdir().unwrap();
    for (name, says) in [
        ("huge answer", r"printf '\377\377\377\377'"),
        ("too wide", r"printf '\012\000\000\000\001\000\377\377\377\000\001\000\000\000'"),
        ("no rows", r"printf '\012\000\000\000\001\000\001\000\000\000\000\000\000\000'"),
        ("short answer", r"printf '\003\000\000\000\001\000\001'"),
        ("no answer", ":"),
    ] {
        let p = dir.path().join("answers");
        script(&p, says);
        let t = Instant::now();
        assert!(Drawing::open(&p, Kind::Html, b"x", 400, 1.0, |_| {}).is_none(), "{name}");
        assert!(t.elapsed() < Duration::from_secs(50), "{name}: ended by the app, not by itself");
    }
}

/// The process without the app's side of it, asked to open `file`.
fn bare(what: &[u8], file: &[u8]) -> (std::process::Child, std::process::ChildStdin) {
    let mut c = std::process::Command::new(crate::drawing::program())
        .arg(fini_app::attachments::drawing::ARGUMENT)
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = c.stdin.take().unwrap();
    let head = [what, &400u32.to_le_bytes(), &1f32.to_bits().to_le_bytes(), &(file.len() as u32).to_le_bytes()].concat();
    input.write_all(&head).unwrap();
    let _ = input.write_all(file);
    (c, input)
}

/// The code it ended with, and whether it had said anything; `None` if it had
/// to be ended here.
fn ended(mut c: std::process::Child) -> Option<(Option<i32>, bool)> {
    let t = Instant::now();
    loop {
        if let Some(s) = c.try_wait().unwrap() {
            let mut said = vec![];
            std::io::Read::read_to_end(c.stdout.as_mut().unwrap(), &mut said).unwrap();
            return Some((s.code(), !said.is_empty()));
        }
        if t.elapsed() > Duration::from_secs(60) {
            c.kill().unwrap();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A fault ends it with a code of its own: macOS reports only a signal.
#[cfg(unix)]
#[test]
fn att_36_a_fault_in_the_process_is_quiet() {
    use std::io::Read;
    let (mut c, _input) = bare(b"H", b"<p>x</p>");
    c.stdout.as_mut().unwrap().read_exact(&mut [0; 4]).unwrap();
    assert!(std::process::Command::new("/bin/kill").args(["-SEGV", &c.id().to_string()]).status().unwrap().success());
    assert_eq!(ended(c).map(|e| e.0), Some(Some(2)));
}

/// A page of millions of elements would take more memory than it may have.
#[test]
fn att_36_the_process_ends_at_its_memory_limit() {
    let (c, _input) = bare(b"H", "<b></b>".repeat(MOST_BYTES / 7).as_bytes());
    assert_eq!(ended(c), Some((Some(3), false)));
}

/// So it does in the middle of a drawing: it ends without an answer.
#[test]
fn att_36_a_drawing_under_way_ends_when_the_app_is_gone() {
    let (c, input) = bare(b"H", endless().as_bytes());
    // Long enough for the drawing to have begun.
    std::thread::sleep(Duration::from_millis(500));
    drop(input);
    assert_eq!(ended(c), Some((Some(0), false)));
}

/// The app may be killed: its end of the pipe closes, nothing else is said.
#[test]
fn att_36_the_process_ends_when_the_app_is_gone() {
    let mut c = std::process::Command::new(crate::drawing::program())
        .arg(fini_app::attachments::drawing::ARGUMENT)
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    drop(c.stdin.take());
    let t = Instant::now();
    while c.try_wait().unwrap().is_none() {
        if t.elapsed() > Duration::from_secs(30) {
            c.kill().unwrap();
            panic!("still there");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The process draws at once while a Fini has `writer.lock`, as the one that
/// shows the sheet always does, and leaves the support folder alone.
#[test]
fn att_36_a_file_is_drawn_while_a_fini_has_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let _held = fini_platform::lock::WriterLock::try_acquire(dir.path()).unwrap().expect("free");
    let names = || std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect::<Vec<_>>();
    let before = names();
    let file = svg("<rect width='200' height='100' fill='green'/>");
    let mut c = std::process::Command::new(program())
        .arg(fini_app::attachments::drawing::ARGUMENT)
        .env_clear()
        .env("HOME", dir.path())
        .env("FINI_SUPPORT_DIR", dir.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = c.stdin.take().unwrap();
    let mut output = c.stdout.take().unwrap();
    let head = [&b"S"[..], &400u32.to_le_bytes(), &1f32.to_bits().to_le_bytes(), &(file.len() as u32).to_le_bytes(), file.as_bytes()].concat();
    input.write_all(&head).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut answer = [0; 5];
        let _ = tx.send(std::io::Read::read_exact(&mut output, &mut answer).map(|_| answer[4]));
    });
    let answer = rx.recv_timeout(Duration::from_secs(30));
    let _ = c.kill();
    let _ = c.wait();
    assert_eq!(answer.expect("an answer while the lock is held").unwrap(), 1, "drawn");
    assert_eq!(names(), before);
}
