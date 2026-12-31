//! Remote content gate (15 D3, REQ-SEC-08, REQ-SEC-10; decisions D67;
//! 04 REQ-RDR-12).
//!
//! [`plan_remote_loads`] reads a message's HTML and decides, for every
//! resource it references, whether the renderer may fetch it. The renderer
//! (fini-render) must fetch **only** [`RemotePlan::fetch`] and nothing else:
//! by default that list is empty.
//!
//! Tracker rule (D67, word for word in REQ-SEC-10): a tracking pixel is an
//! image with a declared width **or** height of 2 px or less (attribute or
//! inline CSS), an image hidden by CSS, or a URL on a tracker-list host.
//! Undeclared sizes are fetched only for allowed senders, and only from
//! hosts not on the tracker list. Only `http`/`https` URLs are ever fetched:
//! `file:`, `fini:`, `data:` and the rest never are (REQ-SEC-12).

/// Kinds of remote reference REQ-SEC-08 lists.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResourceKind {
    Image,
    CssUrl,
    CssImport,
    FontFace,
    Link,
    Iframe,
    Video,
    Audio,
    Object,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RemoteRef {
    pub kind: ResourceKind,
    pub url: String,
    /// For images: why it is a tracker, if it is one.
    pub tracker: Option<TrackerReason>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrackerReason {
    TinySize,
    CssHidden,
    TrackerHost,
}

/// The gate's decision for one message.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RemotePlan {
    /// URLs the renderer may fetch, in document order.
    pub fetch: Vec<String>,
    /// Every remote reference found.
    pub refs: Vec<RemoteRef>,
    /// Tracking pixels found (blocked whether or not content is allowed).
    pub trackers_blocked: usize,
}

impl RemotePlan {
    /// The reader banner's tracker count, e.g. "4 trackers blocked".
    pub fn tracker_banner(&self) -> Option<String> {
        match self.trackers_blocked {
            0 => None,
            1 => Some("1 tracker blocked".into()),
            n => Some(format!("{n} trackers blocked")),
        }
    }
}

/// The bundled tracker list (hosts and their subdomains).
#[derive(Clone, Debug, Default)]
pub struct TrackerList(pub Vec<String>);

impl TrackerList {
    pub fn contains_host(&self, host: &str) -> bool {
        let h = host.to_ascii_lowercase();
        self.0.iter().any(|t| h == *t || h.ends_with(&format!(".{t}")))
    }
}

/// Lower-cased host of an `http(s)` URL, or `None` for any other scheme.
pub fn http_host(url: &str) -> Option<String> {
    let u = url.trim();
    let rest = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://")).or_else(|| {
        let l = u.to_ascii_lowercase();
        if l.starts_with("https://") || l.starts_with("http://") {
            u.split_once("://").map(|(_, r)| r)
        } else {
            None
        }
    })?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let hostport = authority.rsplit('@').next()?;
    let host = if let Some(stripped) = hostport.strip_prefix('[') {
        stripped.split(']').next()?.to_owned()
    } else {
        hostport.split(':').next()?.to_owned()
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

/// Decide what may load. `allowed` is the per-message / sender / domain
/// choice (REQ-SEC-09).
pub fn plan_remote_loads(html: &str, allowed: bool, trackers: &TrackerList) -> RemotePlan {
    let mut plan = RemotePlan { refs: scan(html, trackers), ..Default::default() };
    plan.trackers_blocked = plan.refs.iter().filter(|r| r.tracker.is_some()).count();
    if allowed {
        plan.fetch = plan
            .refs
            .iter()
            .filter(|r| r.tracker.is_none())
            .filter(|r| http_host(&r.url).is_some_and(|h| !trackers.contains_host(&h)))
            .map(|r| r.url.clone())
            .collect();
    }
    plan
}

// ---- a small, forgiving HTML scanner (not a renderer) ----

struct Tag<'a> {
    name: String,
    attrs: Vec<(String, &'a str)>,
}

impl Tag<'_> {
    fn attr(&self, n: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == n).map(|(_, v)| *v)
    }
}

fn parse_tags(html: &str) -> (Vec<Tag<'_>>, Vec<&str>) {
    let mut tags = vec![];
    let mut styles = vec![];
    let b = html.as_bytes();
    let mut i = 0;
    while let Some(off) = html[i..].find('<') {
        let start = i + off + 1;
        if html[start..].starts_with("!--") {
            i = html[start..].find("-->").map(|e| start + e + 3).unwrap_or(html.len());
            continue;
        }
        let mut j = start;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'-') {
            j += 1;
        }
        let name = html[start..j].to_ascii_lowercase();
        let mut attrs = vec![];
        loop {
            while j < b.len() && (b[j].is_ascii_whitespace() || b[j] == b'/') {
                j += 1;
            }
            if j >= b.len() || b[j] == b'>' {
                break;
            }
            let ks = j;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'=' && b[j] != b'>' && b[j] != b'/' {
                j += 1;
            }
            let key = html[ks..j].to_ascii_lowercase();
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            let mut val = "";
            if j < b.len() && b[j] == b'=' {
                j += 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                    let q = b[j];
                    let vs = j + 1;
                    let ve = html[vs..].find(q as char).map(|e| vs + e).unwrap_or(html.len());
                    val = &html[vs..ve];
                    j = (ve + 1).min(html.len());
                } else {
                    let vs = j;
                    while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                        j += 1;
                    }
                    val = &html[vs..j];
                }
            }
            if key.is_empty() {
                j += 1;
            } else {
                attrs.push((key, val));
            }
        }
        let end = (j + 1).min(html.len());
        if name == "style" {
            let close = html[end..].to_ascii_lowercase().find("</style").map(|e| end + e).unwrap_or(html.len());
            styles.push(&html[end..close]);
            i = close;
        } else {
            i = end;
        }
        if !name.is_empty() {
            tags.push(Tag { name, attrs });
        }
    }
    (tags, styles)
}

/// `url(...)` and `@import "..."` targets in CSS text.
fn css_urls(css: &str) -> Vec<(ResourceKind, String)> {
    let mut out = vec![];
    let lower = css.to_ascii_lowercase();
    let mut i = 0;
    while let Some(off) = lower[i..].find("url(") {
        let s = i + off + 4;
        let e = lower[s..].find(')').map(|e| s + e).unwrap_or(css.len());
        let u = css[s..e].trim().trim_matches(['"', '\'']).to_owned();
        let before = &lower[..i + off];
        let kind = if before.rfind("@font-face").is_some_and(|f| before[f..].find('}').is_none()) {
            ResourceKind::FontFace
        } else if before.trim_end().ends_with("@import") {
            ResourceKind::CssImport
        } else {
            ResourceKind::CssUrl
        };
        out.push((kind, u));
        i = e;
    }
    let mut i = 0;
    while let Some(off) = lower[i..].find("@import") {
        let s = i + off + 7;
        let rest = css[s..].trim_start();
        if rest.starts_with('"') || rest.starts_with('\'') {
            let q = rest.as_bytes()[0] as char;
            if let Some(e) = rest[1..].find(q) {
                out.push((ResourceKind::CssImport, rest[1..1 + e].to_owned()));
            }
        }
        i = s;
    }
    out
}

fn px(v: &str) -> Option<f64> {
    let t = v.trim().trim_end_matches("px").trim();
    t.parse::<f64>().ok()
}

fn style_prop<'a>(style: &'a str, prop: &str) -> Option<&'a str> {
    style.split(';').filter_map(|d| d.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case(prop)).map(|(_, v)| v.trim())
}

fn image_tracker(tag: &Tag<'_>, url: &str, trackers: &TrackerList) -> Option<TrackerReason> {
    let style = tag.attr("style").unwrap_or("");
    let tiny = |attr: &str| tag.attr(attr).and_then(px).or_else(|| style_prop(style, attr).and_then(px)).is_some_and(|v| v <= 2.0);
    if tiny("width") || tiny("height") {
        return Some(TrackerReason::TinySize);
    }
    let hidden = style_prop(style, "display").is_some_and(|v| v.eq_ignore_ascii_case("none"))
        || style_prop(style, "visibility").is_some_and(|v| v.eq_ignore_ascii_case("hidden"))
        || style_prop(style, "opacity").and_then(px).is_some_and(|v| v == 0.0);
    if hidden {
        return Some(TrackerReason::CssHidden);
    }
    if http_host(url).is_some_and(|h| trackers.contains_host(&h)) {
        return Some(TrackerReason::TrackerHost);
    }
    None
}

fn is_remote(url: &str) -> bool {
    let u = url.trim();
    !u.is_empty() && !u.starts_with('#') && !u.to_ascii_lowercase().starts_with("cid:")
}

fn scan(html: &str, trackers: &TrackerList) -> Vec<RemoteRef> {
    let (tags, styles) = parse_tags(html);
    let mut out = vec![];
    let mut push = |kind, url: &str, tracker| {
        if is_remote(url) {
            out.push(RemoteRef { kind, url: url.trim().to_owned(), tracker });
        }
    };
    for t in &tags {
        if let Some(st) = t.attr("style") {
            for (k, u) in css_urls(st) {
                push(k, &u, None);
            }
        }
        if let Some(bg) = t.attr("background") {
            push(ResourceKind::Image, bg, None);
        }
        match t.name.as_str() {
            "img" | "image" | "input" => {
                if let Some(src) = t.attr("src") {
                    push(ResourceKind::Image, src, image_tracker(t, src, trackers));
                }
                if let Some(set) = t.attr("srcset") {
                    for part in set.split(',') {
                        if let Some(u) = part.split_whitespace().next() {
                            push(ResourceKind::Image, u, image_tracker(t, u, trackers));
                        }
                    }
                }
            }
            "link" => {
                if let Some(h) = t.attr("href") {
                    push(ResourceKind::Link, h, None);
                }
            }
            "iframe" | "frame" => {
                if let Some(s) = t.attr("src") {
                    push(ResourceKind::Iframe, s, None);
                }
            }
            "video" | "audio" | "source" | "track" => {
                let k = if t.name == "audio" { ResourceKind::Audio } else { ResourceKind::Video };
                if let Some(s) = t.attr("src") {
                    push(k, s, None);
                }
                if let Some(p) = t.attr("poster") {
                    push(ResourceKind::Image, p, None);
                }
            }
            "object" | "embed" => {
                if let Some(s) = t.attr("data").or(t.attr("src")) {
                    push(ResourceKind::Object, s, None);
                }
            }
            _ => {}
        }
    }
    for css in styles {
        for (k, u) in css_urls(css) {
            push(k, &u, None);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    /// A local test server that records every request line (its access log).
    struct TestServer {
        port: u16,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl TestServer {
        fn start() -> TestServer {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            let log = Arc::new(Mutex::new(vec![]));
            let log2 = log.clone();
            std::thread::spawn(move || {
                for s in l.incoming().flatten() {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut line = String::new();
                    if r.read_line(&mut line).is_ok() && !line.is_empty() {
                        log2.lock().unwrap().push(line.trim().to_owned());
                    }
                    let mut s = s;
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            });
            TestServer { port, log }
        }
        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    /// The renderer's fetcher stand-in: fetches exactly `plan.fetch`.
    fn fetch_all(plan: &RemotePlan) {
        for u in &plan.fetch {
            let rest = u.split_once("://").unwrap().1;
            let (authority, path) = rest.split_once('/').map(|(a, p)| (a, format!("/{p}"))).unwrap_or((rest, "/".into()));
            let port = authority.rsplit(':').next().unwrap();
            let mut s = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
            // In one write: the server answers and closes after the first line.
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
            let mut buf = vec![];
            let _ = s.read_to_end(&mut buf);
        }
    }

    /// REQ-SEC-08: one of each resource type on a test server, opened with
    /// default settings, produces zero requests in its access log.
    #[test]
    fn sec_08_default_blocks_every_remote_resource_kind() {
        let srv = TestServer::start();
        let b = format!("http://127.0.0.1:{}", srv.port);
        let html = format!(
            r#"<html><head>
            <style>@import "{b}/import.css"; @font-face {{ font-family: X; src: url({b}/font.woff2); }} body {{ background: url('{b}/bg.png'); }}</style>
            <link rel="prefetch" href="{b}/prefetch"><link rel="preload" href="{b}/preload"><link rel="dns-prefetch" href="{b}/dns">
            </head><body>
            <img src="{b}/img.png" width="600" height="300">
            <div style="background-image:url({b}/inline.png)">x</div>
            <iframe src="{b}/frame.html"></iframe>
            <video src="{b}/v.mp4" poster="{b}/poster.png"></video><audio src="{b}/a.mp3"></audio>
            <object data="{b}/o.swf"></object>
            </body></html>"#
        );
        let plan = plan_remote_loads(&html, false, &TrackerList::default());
        let kinds: std::collections::HashSet<_> = plan.refs.iter().map(|r| format!("{:?}", r.kind)).collect();
        for k in ["Image", "CssUrl", "CssImport", "FontFace", "Link", "Iframe", "Video", "Audio", "Object"] {
            assert!(kinds.contains(k), "scanner missed {k}: {kinds:?}");
        }
        assert!(plan.fetch.is_empty());
        fetch_all(&plan);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(srv.log().is_empty(), "requests made: {:?}", srv.log());
        // Allowed, the same message would load them: the gate is what stops it.
        assert!(plan_remote_loads(&html, true, &TrackerList::default()).fetch.len() >= 12);
    }

    /// REQ-SEC-10: on an allowed sender's fixture, four tracking pixels are
    /// not requested, the undeclared-size image on another host is, and the
    /// banner reads "4 trackers blocked". From a sender that is not allowed,
    /// nothing is requested at all.
    #[test]
    fn sec_10_tracking_pixels_never_fetched_even_when_allowed() {
        let srv = TestServer::start();
        let b = format!("http://127.0.0.1:{}", srv.port);
        let trackers = TrackerList(vec!["track.example".into()]);
        let html = format!(
            r#"<img src="{b}/pixel-1x1.gif" width="1" height="1">
            <img src="{b}/pixel-600x2.gif" width="600" height="2">
            <img src="{b}/hidden.gif" style="display:none">
            <img src="http://open.track.example/o.gif">
            <img src="{b}/hero.jpg">"#
        );
        let plan = plan_remote_loads(&html, true, &trackers);
        assert_eq!(plan.tracker_banner().as_deref(), Some("4 trackers blocked"));
        fetch_all(&plan);
        std::thread::sleep(std::time::Duration::from_millis(50));
        let log = srv.log();
        assert_eq!(log, vec!["GET /hero.jpg HTTP/1.1".to_string()]);

        let srv2 = TestServer::start();
        let html2 = html.replace(&format!("127.0.0.1:{}", srv.port), &format!("127.0.0.1:{}", srv2.port));
        let blocked = plan_remote_loads(&html2, false, &trackers);
        fetch_all(&blocked);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(srv2.log().is_empty());
        assert_eq!(blocked.tracker_banner().as_deref(), Some("4 trackers blocked"));
    }

    #[test]
    fn sec_12_only_http_urls_are_ever_fetched() {
        let html = r#"<img src="file:///etc/hosts"><img src="fini://x"><img src="data:image/png;base64,AA"><img src="cid:part1"><img src="https://ok.example/a.png">"#;
        let plan = plan_remote_loads(html, true, &TrackerList::default());
        assert_eq!(plan.fetch, vec!["https://ok.example/a.png".to_string()]);
    }

    #[test]
    fn css_size_and_hidden_variants() {
        let t = TrackerList::default();
        let p = plan_remote_loads(r#"<img src="https://a.example/x" style="width:2px;height:40px"><img src="https://a.example/y" style="visibility:hidden"><img src="https://a.example/z" height="3">"#, true, &t);
        assert_eq!(p.trackers_blocked, 2);
        assert_eq!(p.fetch, vec!["https://a.example/z".to_string()]);
    }
}
