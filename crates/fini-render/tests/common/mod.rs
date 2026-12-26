#![allow(dead_code)]
//! Test helpers: a local mock HTTP server (127.0.0.1:0), counting fetchers,
//! engines that fail or record, PNG fixtures and pixel search.

use fini_render::fetch::{Fetcher, HttpFetcher};
use fini_render::remote::TrackerList;
use fini_render::render::{BlitzEngine, Bitmap, HtmlEngine, RenderError, RenderRequest, RenderedBody};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A solid-colour PNG.
pub fn png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        let data: Vec<u8> = (0..w * h).flat_map(|_| rgb).collect();
        wr.write_image_data(&data).unwrap();
    }
    out
}

/// One HTTP request as the server saw it.
#[derive(Debug, Clone)]
pub struct SeenRequest {
    pub path: String,
    pub headers: Vec<(String, String)>,
}

impl SeenRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// A mock HTTP server on 127.0.0.1:0 that serves `body` for every path and records requests.
pub struct MockServer {
    pub port: u16,
    pub seen: Arc<Mutex<Vec<SeenRequest>>>,
}

impl MockServer {
    pub fn start(body: Vec<u8>) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        std::thread::spawn(move || {
            for stream in l.incoming() {
                let Ok(mut s) = stream else { continue };
                s.set_read_timeout(Some(Duration::from_secs(5))).ok();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                let mut lines = text.split("\r\n");
                let path = lines.next().unwrap_or("").split_whitespace().nth(1).unwrap_or("").to_string();
                let headers = lines
                    .take_while(|l| !l.is_empty())
                    .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
                    .collect();
                s2.lock().unwrap().push(SeenRequest { path, headers });
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nSet-Cookie: id=1\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&body);
            }
        });
        Self { port, seen }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{}", self.port, path)
    }

    pub fn requests(&self) -> Vec<SeenRequest> {
        self.seen.lock().unwrap().clone()
    }
}

/// Wraps the real HTTP fetcher and counts calls.
#[derive(Default)]
pub struct CountingFetcher {
    pub inner: HttpFetcher,
    pub calls: AtomicUsize,
}

impl Fetcher for CountingFetcher {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.get(url)
    }
}

impl CountingFetcher {
    pub fn count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

/// Blitz, recording the HTML each render received.
#[derive(Default)]
pub struct RecordingEngine {
    pub seen: Mutex<Vec<String>>,
}

impl HtmlEngine for RecordingEngine {
    fn render(&self, req: RenderRequest, deadline: Duration) -> Result<Box<dyn RenderedBody>, RenderError> {
        self.seen.lock().unwrap().push(req.html.clone());
        BlitzEngine.render(req, deadline)
    }
}

/// Fails for HTML containing `marker`, renders everything else with Blitz.
pub struct FailingFor(pub &'static str);

impl HtmlEngine for FailingFor {
    fn render(&self, req: RenderRequest, deadline: Duration) -> Result<Box<dyn RenderedBody>, RenderError> {
        if req.html.contains(self.0) {
            Err(RenderError::Failed("injected".into()))
        } else {
            BlitzEngine.render(req, deadline)
        }
    }
}

pub fn trackers() -> TrackerList {
    TrackerList::bundled()
}

/// Count pixels close to `rgb` (premultiplied, opaque).
pub fn count_near(b: &Bitmap, rgb: [u8; 3], tol: i32) -> usize {
    b.rgba
        .chunks(4)
        .filter(|p| (0..3).all(|i| (p[i] as i32 - rgb[i] as i32).abs() <= tol) && p[3] > 200)
        .count()
}

/// Build a multipart/alternative or single-part message.
pub fn html_message(from: &str, html: &str) -> Vec<u8> {
    format!("From: {from}\r\nTo: user@example.org\r\nSubject: Test\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n").into_bytes()
}

/// How long a drawing may take where a test is not about the limit: on a busy
/// Mac the app's own two seconds can run out, and the reader then shows its
/// simplified view.
pub const PATIENT: Duration = Duration::from_secs(60);
