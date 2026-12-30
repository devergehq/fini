//! An HTML or SVG attachment is drawn in a process of its own (REQ-ATT-36):
//! the file is whatever a stranger sent, and drawing it can fill the stack or
//! the memory, or never end. The app hands it over by pipe, asks for one strip
//! of pixels at a time, and checks the size of every answer.
//!
//! The process is this program again, started with [`ARGUMENT`]. It opens no
//! store, window, log or connection, and ends when its input closes.

use fini_platform::contain;
use fini_render::net::LocalNet;
use fini_render::render::{Bitmap, BlitzEngine, HtmlEngine, RenderRequest, RenderedBody, Scheme, PAINT_ROWS};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const ARGUMENT: &str = "--draw-attachment";

/// The largest file drawn, also after a `.svgz` is unpacked.
pub const MOST_BYTES: usize = 20 << 20;
/// The largest picture, in device px. A longer page is cut there.
pub const MOST_COLS: u32 = 8_192;
pub const MOST_ROWS: u32 = 200_000;
/// What the process may use.
const MOST_MEMORY: u64 = 1 << 30;
/// How long the app waits for an answer.
pub const MOST_TIME: Duration = Duration::from_secs(10);

const MOST_ANSWER: usize = (MOST_COLS * PAINT_ROWS * 4) as usize + 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Html,
    Svg,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Html => "HTML",
            Kind::Svg => "SVG",
        }
    }
}

// ---- the process ----------------------------------------------------------

enum Ask {
    Open { kind: Kind, width: u32, scale: f32, file: Vec<u8> },
    Paint { y: u32, rows: u32 },
    Link { x: f32, y: f32 },
}

fn u32_of(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_ask(r: &mut impl Read) -> io::Result<Ask> {
    let mut what = [0];
    r.read_exact(&mut what)?;
    Ok(match what[0] {
        b'H' | b'S' => {
            let kind = if what[0] == b'H' { Kind::Html } else { Kind::Svg };
            let (width, scale, len) = (u32_of(r)?, f32::from_bits(u32_of(r)?), u32_of(r)? as usize);
            if len > MOST_BYTES {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut file = vec![0; len];
            r.read_exact(&mut file)?;
            Ask::Open { kind, width, scale, file }
        }
        b'P' => Ask::Paint { y: u32_of(r)?, rows: u32_of(r)? },
        b'L' => Ask::Link { x: f32::from_bits(u32_of(r)?), y: f32::from_bits(u32_of(r)?) },
        _ => return Err(io::ErrorKind::InvalidData.into()),
    })
}

fn answer(bytes: &[&[u8]]) {
    let mut out = io::stdout().lock();
    let len: usize = bytes.iter().map(|b| b.len()).sum();
    let ok = out.write_all(&(len as u32).to_le_bytes()).is_ok() && bytes.iter().all(|b| out.write_all(b).is_ok()) && out.flush().is_ok();
    if !ok {
        contain::leave(0);
    }
}

/// The whole life of the process.
pub fn run() -> ! {
    contain::end_quietly();
    contain::limit_memory(MOST_MEMORY);
    let (tx, rx) = mpsc::channel();
    // Its own thread: the app going away ends a drawing under way.
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(a) = read_ask(&mut input) {
            if tx.send(a).is_err() {
                break;
            }
        }
        contain::leave(0);
    });
    let mut body: Option<Box<dyn RenderedBody>> = None;
    for ask in rx {
        match (ask, &mut body) {
            (Ask::Open { kind, width, scale, file }, _) => match open(kind, width, scale, &file) {
                Some((b, blocked)) => {
                    let (cols, rows) = b.painted_size();
                    answer(&[&[1, blocked as u8], &cols.to_le_bytes(), &rows.to_le_bytes()]);
                    body = Some(b);
                }
                None => answer(&[&[0]]),
            },
            (Ask::Paint { y, rows }, Some(b)) => match b.paint_rows(y, rows.min(PAINT_ROWS)) {
                Ok(mut p) => {
                    on_white(&mut p.rgba);
                    answer(&[&[1], &p.width.to_le_bytes(), &p.height.to_le_bytes(), &p.rgba])
                }
                Err(_) => answer(&[&[0]]),
            },
            (Ask::Link { x, y }, Some(b)) => answer(&[&[b.link_at(x, y).is_some() as u8]]),
            _ => answer(&[&[0]]),
        }
    }
    contain::leave(0)
}

fn open(kind: Kind, width: u32, scale: f32, file: &[u8]) -> Option<(Box<dyn RenderedBody>, bool)> {
    let mut parts = HashMap::new();
    let (html, blocked) = match kind {
        Kind::Html => {
            let s = fini_render::sanitize::sanitize(&String::from_utf8_lossy(file));
            (s.html, !s.resources.is_empty())
        }
        Kind::Svg => {
            let svg = unpacked(file)?;
            let blocked = refers_outside(&String::from_utf8_lossy(&svg));
            parts.insert("file".to_string(), svg);
            ("<body style=\"margin:0\"><img src=\"fini-cid:file\" style=\"display:block;max-width:100%\">".to_string(), blocked)
        }
    };
    let net = Arc::new(LocalNet::new(parts));
    let req = RenderRequest { html, width, scale, scheme: Scheme::Light, theme_css: None, reader_css: None, net };
    // The app gives up first, and ends this process.
    let b = BlitzEngine.render(req, MOST_TIME * 2).ok()?;
    // A picture the engine could not read has no size.
    (kind == Kind::Html || b.height() >= 1.0).then_some((b, blocked))
}

/// Lay premultiplied pixels on a white page, so that none is left partly clear.
fn on_white(rgba: &mut [u8]) {
    for p in rgba.chunks_exact_mut(4) {
        let clear = 255 - p[3];
        for c in p {
            *c = c.saturating_add(clear);
        }
    }
}

/// The file itself, or what a `.svgz` holds.
fn unpacked(file: &[u8]) -> Option<Vec<u8>> {
    if !file.starts_with(&[0x1f, 0x8b]) {
        return Some(file.to_vec());
    }
    let mut out = vec![];
    flate2::read::GzDecoder::new(file).take(MOST_BYTES as u64 + 1).read_to_end(&mut out).ok()?;
    (out.len() <= MOST_BYTES).then_some(out)
}

/// Whether an SVG asks for something that is not in it. It is not fetched.
fn refers_outside(svg: &str) -> bool {
    let low = svg.to_ascii_lowercase();
    ["href=\"", "href='", "url(", "@import"].iter().any(|p| {
        low.match_indices(p).any(|(i, _)| {
            let to = low[i + p.len()..].trim_start_matches([' ', '"', '\'']);
            let inside = to.starts_with('#') || to.starts_with("data:");
            // A link to a page is no content.
            let link = p.starts_with("href") && low[..i].rfind('<').is_some_and(|t| low[t..].starts_with("<a "));
            !inside && !link
        })
    })
}

// ---- the app's side -------------------------------------------------------

/// A file being shown. Dropping it ends its process.
pub struct Drawing {
    child: Arc<Mutex<Child>>,
    input: ChildStdin,
    answers: Receiver<Vec<u8>>,
    pub cols: u32,
    pub rows: u32,
    /// Something in it would come from elsewhere, and was left out.
    pub blocked: bool,
    /// The page goes on below its last row here.
    pub cut: bool,
}

/// Ends a process from another thread, also in the middle of an answer.
#[derive(Clone)]
pub struct Stop(Arc<Mutex<Child>>);

impl Stop {
    pub fn now(&self) {
        let mut c = self.0.lock().unwrap();
        let _ = c.kill();
        let _ = c.wait();
    }

    /// Whether the process has ended.
    pub fn ended(&self) -> bool {
        self.0.lock().unwrap().try_wait().is_ok_and(|s| s.is_some())
    }
}

impl Drop for Drawing {
    fn drop(&mut self) {
        Stop(self.child.clone()).now();
    }
}

impl Drawing {
    /// Draw `file` in a new process of `program`, `width` logical px wide.
    /// Blocks: not for the main thread. `started` gets the means to stop it.
    /// `None` if it cannot be drawn.
    pub fn open(program: &Path, kind: Kind, file: &[u8], width: u32, scale: f32, started: impl FnOnce(Stop)) -> Option<Drawing> {
        if file.len() > MOST_BYTES {
            return None;
        }
        let mut child = Command::new(program).arg(ARGUMENT).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let input = child.stdin.take()?;
        let mut output = child.stdout.take()?;
        let child = Arc::new(Mutex::new(child));
        started(Stop(child.clone()));
        let (tx, answers) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(len) = u32_of(&mut output) {
                if len as usize > MOST_ANSWER {
                    break;
                }
                let mut b = vec![0; len as usize];
                if output.read_exact(&mut b).is_err() || tx.send(b).is_err() {
                    break;
                }
            }
        });
        let mut d = Drawing { child, input, answers, cols: 0, rows: 0, blocked: false, cut: false };
        let head = [&[if kind == Kind::Html { b'H' } else { b'S' }][..], &width.to_le_bytes(), &scale.to_bits().to_le_bytes(), &(file.len() as u32).to_le_bytes()].concat();
        let a = d.ask(&[&head, file])?;
        let [1, blocked, size @ ..] = &a[..] else { return None };
        let (cols, rows) = pair(size)?;
        if cols == 0 || rows == 0 || cols > MOST_COLS {
            return None;
        }
        (d.cols, d.rows, d.blocked, d.cut) = (cols, rows.min(MOST_ROWS), *blocked == 1, rows > MOST_ROWS);
        Some(d)
    }

    /// `rows` rows from `y`, the full width.
    pub fn paint(&mut self, y: u32, rows: u32) -> Option<Bitmap> {
        let rows = rows.min(PAINT_ROWS).min(self.rows.checked_sub(y)?);
        let a = self.ask(&[&[b'P'], &y.to_le_bytes(), &rows.to_le_bytes()])?;
        let (1, rest) = (*a.first()?, a.get(1..)?) else { return None };
        let (width, height) = pair(rest.get(..8)?)?;
        let rgba = rest[8..].to_vec();
        ((width, height) == (self.cols, rows) && rgba.len() == width as usize * height as usize * 4).then_some(Bitmap { width, height, rgba })
    }

    /// Whether a link is at this point, in logical px.
    pub fn link_at(&mut self, x: f32, y: f32) -> bool {
        self.ask(&[&[b'L'], &x.to_bits().to_le_bytes(), &y.to_bits().to_le_bytes()]).is_some_and(|a| a == [1])
    }

    fn ask(&mut self, parts: &[&[u8]]) -> Option<Vec<u8>> {
        let sent = parts.iter().try_for_each(|p| self.input.write_all(p)).and_then(|_| self.input.flush());
        let got = sent.ok().and_then(|_| self.answers.recv_timeout(MOST_TIME).ok());
        if got.is_none() {
            Stop(self.child.clone()).now();
        }
        got
    }

    /// The process, for tests.
    pub fn pid(&self) -> u32 {
        self.child.lock().unwrap().id()
    }
}

fn pair(b: &[u8]) -> Option<(u32, u32)> {
    let (a, b) = (b.get(..4)?, b.get(4..8)?);
    Some((u32::from_le_bytes(a.try_into().ok()?), u32::from_le_bytes(b.try_into().ok()?)))
}
