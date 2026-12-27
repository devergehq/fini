//! Pictures that land in a message already laid out (REQ-RDR-39).

mod common;

use common::*;
use fini_mime::ParsedMessage;
use fini_render::fetch::{Answer, Fetcher, HttpFetcher};
use fini_render::pictures::{Limits, Loader, Pictures, SHOWN_FIRST};
use fini_render::reader::{Body, OpenedBody, ReaderSettings, Services};
use fini_render::remote::{RemoteMode, RemotePolicy, TrackerList};
use fini_render::render::{Bitmap, BlitzEngine};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

struct Beside(Arc<Pictures>);

impl Fetcher for Beside {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        panic!("{url} was waited for")
    }
    fn ask(&self, url: &str) -> Answer {
        self.0.ask(url)
    }
}

/// Holds the answers back until it is let go, so that a first look at the
/// message is before them, however slow the Mac is.
struct Held<F>(F, Mutex<bool>, Condvar);

impl<F: Fetcher> Held<F> {
    fn new(f: F) -> Arc<Self> {
        Arc::new(Held(f, Mutex::new(true), Condvar::new()))
    }
    fn let_go(&self) {
        *self.1.lock().unwrap() = false;
        self.2.notify_all();
    }
}

impl<F: Fetcher> Fetcher for Held<F> {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        drop(self.2.wait_timeout_while(self.1.lock().unwrap(), Duration::from_secs(20), |held| *held).unwrap());
        self.0.get(url)
    }
}

fn open(html: &str, f: Arc<dyn Fetcher>) -> (OpenedBody, Arc<Pictures>) {
    let p = Pictures::new(f, &Loader::default(), Limits::default());
    let policy = RemotePolicy { mode: RemoteMode::Always, ..Default::default() };
    let (gate, t) = (Beside(p.clone()), TrackerList::bundled());
    let svc = Services { engine: &BlitzEngine, fetcher: &gate, trackers: &t };
    let settings = ReaderSettings { width: 600, deadline: PATIENT, ..Default::default() };
    (OpenedBody::open(&ParsedMessage::parse(&html_message("a@example.com", html)), &settings, &policy, &svc), p)
}

fn all_in(b: &mut OpenedBody, p: &Pictures) {
    let end = Instant::now() + Duration::from_secs(20);
    while p.loading() {
        assert!(Instant::now() < end, "still loading");
        std::thread::sleep(Duration::from_millis(2));
    }
    b.take_pictures(0.0);
}

fn paint(b: &mut OpenedBody) -> Bitmap {
    let Body::Html(r) = &mut b.body else { panic!("not HTML") };
    let h = r.height();
    r.paint(0.0, h).unwrap()
}

/// A pixel as it looks on a white card.
fn at(b: &Bitmap, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * b.width + x) * 4) as usize;
    let paper = 255 - b.rgba[i + 3];
    [b.rgba[i] + paper, b.rgba[i + 1] + paper, b.rgba[i + 2] + paper]
}

const PLAIN: &str = "<style>body{margin:0}</style>";

/// Pictures and CSS backgrounds are drawn where they belong, and the requests
/// carry no cookie and no referrer, the server's own cookie included.
#[test]
fn rdr_39_pictures_and_backgrounds_land_and_no_cookie_goes_out() {
    let server = MockServer::start(png(10, 10, [10, 200, 30]));
    let html = format!(
        "{PLAIN}<img src=\"{}\" style=\"display:block;width:100px;height:100px\"><div style=\"height:100px;background-image:url({})\"></div>",
        server.url("/a.png"),
        server.url("/b.png")
    );
    let web = Held::new(HttpFetcher::default());
    let (mut b, p) = open(&html, web.clone());
    assert_eq!(at(&paint(&mut b), 50, 50), [255, 255, 255], "not here yet");
    web.let_go();
    all_in(&mut b, &p);
    let pic = paint(&mut b);
    assert_eq!((at(&pic, 50, 50), at(&pic, 50, 150)), ([10, 200, 30], [10, 200, 30]));
    let seen = server.requests();
    assert_eq!(seen.len(), 2);
    for r in &seen {
        assert!(r.headers.iter().all(|(k, _)| !k.eq_ignore_ascii_case("cookie") && !k.eq_ignore_ascii_case("referer")), "{:?}", r.headers);
        assert!(r.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("user-agent") && v == fini_render::fetch::GENERIC_USER_AGENT));
    }
}

struct Nothing;

impl Fetcher for Nothing {
    fn get(&self, _: &str) -> Result<Vec<u8>, String> {
        Err("404".into())
    }
}

/// A picture that did not come is an empty box, not a hole; also after the
/// message is laid out again. A spacer is nothing to miss.
#[test]
fn rdr_39_a_picture_that_did_not_come_is_an_empty_box() {
    let html = format!(
        "{PLAIN}<img src=\"https://x.example/a.png\" width=\"200\" height=\"100\" style=\"display:block\"><img src=\"https://x.example/s.png\" width=\"200\" height=\"4\" style=\"display:block\"><img src=\"https://x.example/u.png\" style=\"display:block\">"
    );
    let web = Held::new(Nothing);
    let (mut b, p) = open(&html, web.clone());
    let grey = |c: [u8; 3]| c[0] > 100 && c[0] < 240 && c[0] == c[1];
    assert!(!grey(at(&paint(&mut b), 100, 0)), "nothing is missing yet");
    web.let_go();
    all_in(&mut b, &p);
    let check = |b: &mut OpenedBody| {
        let pic = paint(b);
        assert!(grey(at(&pic, 100, 0)) && grey(at(&pic, 0, 50)), "its edge: {:?}", at(&pic, 100, 0));
        assert_eq!(at(&pic, 100, 50), [255, 255, 255], "and empty");
        assert_eq!(at(&pic, 100, 102), [255, 255, 255], "no box for a spacer");
        assert!(grey(at(&pic, 10, 104)) && pic.height >= 128, "a small one without a size: {}", pic.height);
    };
    check(&mut b);
    let (gate, t) = (Beside(p.clone()), TrackerList::bundled());
    let svc = Services { engine: &BlitzEngine, fetcher: &gate, trackers: &t };
    b.expand_quotes(&RemotePolicy { mode: RemoteMode::Always, ..Default::default() }, &svc);
    check(&mut b);
}

#[derive(Default)]
struct Count(AtomicUsize);

impl Fetcher for Count {
    fn get(&self, _: &str) -> Result<Vec<u8>, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(png(4, 4, [0, 0, 0]))
    }
}

/// A key held down shows each message for less than [`SHOWN_FIRST`]: nothing
/// is asked for those passed.
#[test]
fn rdr_39_a_message_only_passed_asks_no_server() {
    let count = Arc::new(Count::default());
    let loader = Loader::default();
    // One that a busy Mac shows for longer may ask, as it should.
    let mut stayed = 0;
    for _ in 0..20 {
        let t0 = Instant::now();
        let p = Pictures::new(count.clone(), &loader, Limits::default());
        for i in 0..10 {
            assert!(matches!(p.ask(&format!("https://x.example/{i}.png")), Answer::Later(_)));
        }
        drop(p);
        stayed += (t0.elapsed() >= SHOWN_FIRST) as usize;
    }
    assert!(stayed < 10, "too slow to say anything");
    std::thread::sleep(SHOWN_FIRST * 3);
    assert!(count.0.load(Ordering::SeqCst) <= stayed * 10);
    count.0.store(0, Ordering::SeqCst);
    // And the one stayed at gets its own, each once.
    let p = Pictures::new(count.clone(), &loader, Limits::default());
    for _ in 0..2 {
        (0..10).for_each(|i| drop(p.ask(&format!("https://x.example/{i}.png"))));
    }
    while p.loading() {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(count.0.load(Ordering::SeqCst), 10);
    assert!(matches!(p.ask("https://x.example/3.png"), Answer::Here(_)));
}

/// A picture that cannot be read, and a download that panics, are pictures
/// that did not come; the others still do.
#[test]
fn rdr_39_a_broken_picture_does_not_stop_the_others() {
    struct Odd;
    impl Fetcher for Odd {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            match url.rsplit('/').next().unwrap() {
                "text" => Ok(b"not a picture".to_vec()),
                "panic" => panic!("on purpose"),
                _ => Ok(png(10, 10, [10, 200, 30])),
            }
        }
    }
    let img = |n: &str| format!("<img src=\"https://x.example/{n}\" style=\"display:block;width:50px;height:50px\">");
    let (mut b, p) = open(&format!("{PLAIN}{}{}{}", img("text"), img("panic"), img("good")), Arc::new(Odd));
    all_in(&mut b, &p);
    assert_eq!(at(&paint(&mut b), 25, 125), [10, 200, 30]);
}
