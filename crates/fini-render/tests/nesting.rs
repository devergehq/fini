//! A limit on nesting keeps drawing time bounded (REQ-RDR-08).
//!
//! What goes deep runs in a process of its own, with a time limit: if it does
//! not come back, one test fails and says which.

use fini_render::nesting::{limited, parse, MOST};
use fini_render::net::LocalNet;
use fini_render::render::{BlitzEngine, HtmlEngine, RenderRequest, Scheme};
use fini_render::sanitize::{sanitize, sanitize_signature};
use fini_render::simplified::SimplifiedDoc;
use std::borrow::Cow;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEEP: usize = 100_000;

/// What is repeated, around "innermost".
const KINDS: &[(&str, &str, &str)] = &[
    ("div", "<div>", "</div>"),
    ("open div", "<div>", ""),
    ("span", "<span>", "</span>"),
    ("open b", "<b>", ""),
    ("open font", "<font color=red>", ""),
    ("table", "<table><tr><td>", "</td></tr></table>"),
    ("open table", "<table><tr><td>", ""),
    ("blockquote", "<blockquote type=cite>", "</blockquote>"),
    ("list", "<ul><li>", "</li></ul>"),
    ("open list", "<ul><li>", ""),
    ("link", "<a href=\"https://example.com\"><div>", "</div></a>"),
    ("wrong end", "<div></span>", ""),
    ("form", "<form><div></form>", ""),
    ("svg", "<svg><g>", "</g></svg>"),
    ("template", "<template><div>", "</div></template>"),
    ("flex", "<div style=\"display:flex\">", "</div>"),
    ("grid", "<div style=\"display:grid\">", "</div>"),
];

/// Kinds whose content the reader never shows.
const UNSHOWN: &[&str] = &["form", "svg", "template"];

fn deep(kind: &str) -> String {
    let (_, open, close) = KINDS.iter().find(|k| k.0 == kind).expect("a kind");
    format!("<p>before</p>{}innermost{}<p>after</p>", open.repeat(DEEP), close.repeat(DEEP))
}

fn draw(html: &str) -> String {
    let req = RenderRequest { html: html.into(), width: 600, scale: 1.0, scheme: Scheme::Light, theme_css: None, reader_css: None, net: Arc::new(LocalNet::new(Default::default())) };
    let mut b = BlitzEngine.render(req, Duration::from_secs(40)).expect("drawn");
    b.paint(0.0, b.height().clamp(1.0, 800.0)).expect("painted");
    b.text()
}

/// Not a test by itself: the process the tests below start.
#[test]
fn in_a_process_of_its_own() {
    let Ok(kind) = std::env::var("NESTING_KIND") else { return };
    let html = deep(&kind);
    // On the smallest stack it is ever called on.
    let small = std::thread::Builder::new().stack_size(512 << 10);
    let (clean, signature, simplified) = {
        let html = html.clone();
        small
            .spawn(move || {
                let clean = sanitize(&html);
                let simplified = SimplifiedDoc::from_html(&clean.html).text();
                (clean, sanitize_signature(&html), simplified)
            })
            .unwrap().join().unwrap()
    };
    let says = |what: &str, text: &str| {
        let words = if UNSHOWN.contains(&kind.as_str()) { &["before"][..] } else { &["before", "innermost", "after"] };
        for w in words {
            assert!(text.contains(w), "{what} has {w}: {:?}", &text.chars().take(200).collect::<String>());
        }
    };
    says("sanitised", &clean.html);
    says("the signature", &signature);
    says("simplified", &simplified);
    says("drawn", &draw(&clean.html));
    // The renderer keeps the limit itself, whoever calls it.
    draw(&html);
    println!("came back");
}

#[test]
fn rdr_08_nesting_of_any_kind_is_drawn() {
    let exe = std::env::current_exe().unwrap();
    let mut wrong = vec![];
    for some in KINDS.chunks(4) {
        let runs: Vec<_> = some
            .iter()
            .map(|(kind, ..)| {
                let mut c = Command::new(&exe);
                c.args(["--exact", "in_a_process_of_its_own", "--nocapture"]).env("NESTING_KIND", kind);
                (*kind, c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap())
            })
            .collect();
        let started = Instant::now();
        for (kind, mut run) in runs {
            while run.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(20));
            }
            if run.try_wait().unwrap().is_none() {
                run.kill().unwrap();
                wrong.push(format!("{kind}: no end within a minute"));
            }
            let out = run.wait_with_output().unwrap();
            if !String::from_utf8_lossy(&out.stdout).contains("came back") {
                wrong.push(format!("{kind}: {} {}", out.status, String::from_utf8_lossy(&out.stderr).lines().take(4).collect::<Vec<_>>().join(" ")));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The words of `html`'s body, as laid out in a tree.
fn words(html: &str) -> Vec<String> {
    SimplifiedDoc::from_html(html).text().split_whitespace().map(String::from).collect()
}

#[test]
fn rdr_08_what_is_left_out_keeps_its_text_in_order() {
    let n = MOST * 4;
    for (open, close) in [("<div>", "</div>"), ("<table><tr><td>", "</td></tr></table>"), ("<ul><li>", "</li></ul>"), ("<blockquote>", "</blockquote>")] {
        let down: String = (0..n).map(|i| format!("{open}d{i} ")).collect();
        let up: String = (0..n).rev().map(|i| format!("u{i}{close}")).collect();
        let want: Vec<String> = (0..n).map(|i| format!("d{i}")).chain((0..n).rev().map(|i| format!("u{i}"))).collect();
        let clean = sanitize(&format!("{down}{up}<p>after</p>"));
        let mut got = words(&clean.html);
        assert_eq!(got.pop().as_deref(), Some("after"), "{open}");
        assert!(got == want, "{open}: {} words of {}, first wrong {:?}", got.len(), want.len(), got.iter().zip(&want).find(|(a, b)| a != b));
    }
    // In a line, a word is not broken.
    let html = format!("{}wo<b>r</b>d{}", "<span>".repeat(n), "</span>".repeat(n));
    assert_eq!(words(&sanitize(&html).html), ["word"]);
}

/// A style sheet or a script inside what is left out is not the message's text.
#[test]
fn rdr_08_a_style_sheet_at_the_limit_is_not_text() {
    let html = format!("{}<style>p{{color:red}}</style><script>run()</script><img alt=\"\"><p>text</p>", "<div>".repeat(MOST * 2));
    assert_eq!(words(&sanitize(&html).html), ["text"]);
}

/// What follows is outside again.
#[test]
fn rdr_08_what_follows_is_as_it_was() {
    let html = format!("{}x{}<table><tr><td>cell</td></tr></table>", "<div>".repeat(MOST * 2), "</div>".repeat(MOST * 2));
    let clean = sanitize(&html).html;
    let after = clean.rsplit_once("</div><table>").expect("the table is next to the outermost").1;
    assert!(after.contains("<td>cell</td>"), "{after}");
}

/// Mail as it is sent stays as it is: newsletters nest tables 20 to 40 deep.
#[test]
fn rdr_08_real_nesting_is_left_alone() {
    let tables = format!("{}<p>offer</p>{}", "<table><tbody><tr><td>".repeat(40), "</td></tr></tbody></table>".repeat(40));
    let replies = format!("{}<p>first</p>{}", "<div class=\"r\"><div><blockquote><div dir=\"ltr\">".repeat(50), "</div></blockquote></div></div>".repeat(50));
    let wide = "<p>one <b>two</b></p><br>".repeat(5_000);
    for html in [&tables, &replies, &wide] {
        assert!(matches!(limited(html), Cow::Borrowed(_)));
        let clean = sanitize(html).html;
        for tag in ["<table", "<blockquote", "<div", "<b>", "<p>"] {
            // The sanitiser puts one `div` around all.
            assert_eq!(clean.matches(tag).count(), html.matches(tag).count() + usize::from(tag == "<div"), "{tag}");
        }
    }
}

/// Old newsletters leave `<font>` open: each paragraph then opens all of them
/// again. Such an element counts once.
#[test]
fn rdr_08_unclosed_formatting_counts_once() {
    let body = |styles: usize| -> String { (0..300).map(|i| format!("<p><font color=\"#0000{:02x}\">text <a href=\"https://example.com/{i}\">link</a></p>", i % styles)).collect() };
    // The parser keeps three of each style: 60 styles are 180 levels.
    for styles in [20, 60] {
        let html = format!("{}{}{}", "<table><tr><td>".repeat(10), body(styles), "</td></tr></table>".repeat(10));
        assert!(matches!(limited(&html), Cow::Borrowed(_)), "{styles} styles");
        let clean = sanitize(&html).html;
        assert_eq!((clean.matches("<p>").count(), clean.matches("<a ").count()), (300, 300), "{styles} styles");
    }
}

/// An element that is closed and stays around what follows counts too.
#[test]
fn rdr_08_the_tree_is_never_deeper() {
    for (kind, open, _) in KINDS {
        let dom = parse(&open.repeat(MOST * 3));
        let (mut deepest, mut next) = (0, vec![(dom.document.clone(), 0)]);
        while let Some((h, d)) = next.pop() {
            deepest = deepest.max(d);
            next.extend(h.children.borrow().iter().map(|c| (c.clone(), d + 1)));
        }
        assert!(deepest <= MOST + 1, "{kind}: {deepest}");
    }
}

/// What was left out without an end does not take the end of a later element.
#[test]
fn rdr_08_later_elements_keep_their_ends() {
    let html = format!("<table><tr><td>{}deep</td></tr></table><div>one</div><div>two</div>", "<div>".repeat(MOST * 2));
    let clean = sanitize(&html).html;
    assert!(clean.contains("<div>one</div><div>two</div>"), "{}", &clean[clean.len() - 60..]);
}
