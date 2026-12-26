//! REQ-RDR-37 (D184): text selection over the Blitz layout. The first tests
//! prove that the text positions match the painted pixels: a word painted in
//! a colour nothing else uses is found by scanning the bitmap, and must lie in
//! the rectangle the selection gives for that word, whatever the layout.


use fini_render::net::LocalNet;
use fini_render::render::{reader_css, BlitzEngine, HtmlEngine, ReaderInk, RenderRequest, RenderedBody, Scheme};
use fini_render::select::{Rect, SelectBy};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RED: &str = "color:#ff0000";

fn body_at(html: &str, width: u32, scale: f32, scheme: Scheme) -> Box<dyn RenderedBody> {
    let req = RenderRequest {
        html: html.into(),
        width,
        scale,
        scheme,
        theme_css: None,
        reader_css: Some(reader_css(&ReaderInk::default(), scheme)),
        net: Arc::new(LocalNet::default()),
    };
    BlitzEngine.render(req, Duration::from_secs(60)).unwrap_or_else(|e| panic!("render: {e:?}"))
}

fn body(html: &str) -> Box<dyn RenderedBody> {
    body_at(html, 600, 1.0, Scheme::Light)
}

fn all_text(b: &mut dyn RenderedBody) -> String {
    match b.select_all() {
        Some(s) => b.copy(s.range),
        None => String::new(),
    }
}

/// The rectangles of the first `word`, found by its place in the whole text.
fn rects_of(b: &mut dyn RenderedBody, word: &str) -> Vec<Rect> {
    let all = b.select_all().expect("text");
    let mut found = None;
    // The range counts bytes of the text; look for the word from each offset.
    for at in all.range.clone() {
        if b.copy(at..at + word.len()) == word {
            found = Some(at);
            break;
        }
    }
    let at = found.unwrap_or_else(|| panic!("{word:?} is not in the text"));
    b.select_range(at..at + word.len()).expect("a range").rects
}

/// The bounding box of the red ink in logical px between `y0` and `y1`. Painted
/// from the top, as the app does.
fn ink(b: &mut dyn RenderedBody, scale: f32, y0: f32, y1: f32) -> Rect {
    let bmp = b.paint(0.0, y1).unwrap();
    let mut r = Rect { x0: f32::MAX, y0: f32::MAX, x1: 0.0, y1: 0.0 };
    for y in (y0 * scale) as u32..bmp.height {
        for x in 0..bmp.width {
            let p = bmp.pixel(x, y);
            if p[0] > 150 && p[1] < 90 && p[2] < 90 && p[3] > 200 {
                let (px, py) = (x as f32 / scale, y as f32 / scale);
                r = Rect { x0: r.x0.min(px), y0: r.y0.min(py), x1: r.x1.max(px + 1.0 / scale), y1: r.y1.max(py + 1.0 / scale) };
            }
        }
    }
    assert!(r.x1 > 0.0, "no red ink between {y0} and {y1}");
    r
}

/// The word's rectangle holds its ink, and starts and ends with it.
fn assert_matches(name: &str, html: &str, word: &str, width: u32, scale: f32, scheme: Scheme) -> (f32, f32) {
    let mut b = body_at(html, width, scale, scheme);
    let rects = rects_of(&mut *b, word);
    assert_eq!(rects.len(), 1, "{name}: one rectangle for one word: {rects:?}");
    let r = rects[0];
    let h = b.height();
    let i = ink(&mut *b, scale, (r.y0 - 60.0).max(0.0).floor(), (r.y1 + 60.0).min(h));
    println!("{name:34} rect x {:7.1}..{:7.1} y {:8.1}..{:8.1} | ink x {:7.1}..{:7.1} y {:8.1}..{:8.1}", r.x0, r.x1, r.y0, r.y1, i.x0, i.x1, i.y0, i.y1);
    assert!(i.y0 >= r.y0 - 1.0 && i.y1 <= r.y1 + 1.0, "{name}: ink {i:?} above or below {r:?}");
    let (l, t) = (i.x0 - r.x0, r.x1 - i.x1);
    assert!((-1.0..=3.0).contains(&l) && (-1.0..=3.0).contains(&t), "{name}: ink {i:?} is not the width of {r:?}");
    // And back: pressing on the word selects it.
    let (y, x0, x1) = ((r.y0 + r.y1) / 2.0, r.x0 + 1.0, r.x1 - 1.0);
    let s = b.select(SelectBy::Char, (x0, y), (x1, y)).expect("a drag over the word");
    assert_eq!(b.copy(s.range), word, "{name}: a drag across the ink");
    let s = b.select(SelectBy::Word, ((x0 + x1) / 2.0, y), ((x0 + x1) / 2.0, y)).expect("a double click");
    assert_eq!(b.copy(s.range), word, "{name}: a double click on the ink");
    (l.abs().max(t.abs()), h)
}

fn cases() -> Vec<(&'static str, String)> {
    let w = format!("<span style=\"{RED}\">MARKED</span>");
    let filler = "Some ordinary words that have to wrap over several lines in this column. ".repeat(4);
    vec![
        ("paragraph", format!("<p>Hello {w} there</p>")),
        ("wrapped line", format!("<p>{filler}{w} {filler}</p>")),
        ("bold in a link", format!("<p>See <a href=\"https://example.org\"><b>{w}</b></a> now</p>")),
        ("centred", format!("<p style=\"text-align:center;font-size:22px\">Big {w}</p>")),
        ("right aligned", format!("<p style=\"text-align:right\">On the right {w}</p>")),
        ("padded and bordered", format!("<div style=\"padding:13px 27px;border:3px solid #888;margin:9px\">In a box {w}</div>")),
        ("table cell", format!("<table width=\"100%\" cellpadding=\"9\"><tr><td>Left {filler}</td><td>Middle</td><td>Right {w}</td></tr></table>")),
        ("nested table", format!("<table align=\"center\" width=\"500\"><tr><td style=\"padding:20px\"><table width=\"100%\"><tr><td>One</td><td align=\"right\">{w}</td></tr></table></td></tr></table>")),
        ("list item", format!("<ul><li>First</li><li>Second {w}</li></ul>")),
        ("inline block", format!("<p>Press <span style=\"display:inline-block;padding:10px 20px;border:1px solid\">{w}</span> to go on</p>")),
        ("after a line break", format!("Text straight in the body<br>and {w} here")),
        ("anonymous block", format!("Loose text {w}<div>then a block</div>more loose text")),
        ("floated", format!("<div style=\"float:right;width:150px\">Aside {w}</div><p>{filler}</p>")),
        ("tall line height", format!("<p style=\"line-height:40px\">Airy {w} text</p>")),
        ("right to left", format!("<p dir=\"rtl\">שלום {w} עולם</p>")),
        ("pre", format!("<pre>line one\n  line {w}\nline three</pre>")),
        ("20,000 px down", format!("<p>Top</p><div style=\"height:20000px\"></div><p>{filler}{w}</p>")),
    ]
}

#[test]
fn rdr_37_text_positions_match_the_painted_pixels() {
    let mut worst: f32 = 0.0;
    for (name, html) in cases() {
        for (tag, scale, scheme) in [("1x", 1.0, Scheme::Light), ("2x", 2.0, Scheme::Light), ("2x dark", 2.0, Scheme::Dark), ("1.5x", 1.5, Scheme::Light)] {
            let (off, _) = assert_matches(&format!("{name} {tag}"), &html, "MARKED", 600, scale, scheme);
            worst = worst.max(off);
        }
    }
    println!("worst distance between a rectangle's edge and the ink: {worst:.2} px");
}

#[test]
fn rdr_37_copied_text_reads_in_order_with_lines_and_tabs() {
    for (html, want) in [
        ("<p>One  two\n three</p><p>Four</p>", "One two three\n\nFour"),
        ("<div>One</div><div>Two<br>Three</div>", "One\nTwo\nThree"),
        ("<p>Hello <span style=\"display:inline-block;padding:3px\">big</span> world</p>", "Hello big world"),
        ("<div>a&nbsp;b</div>", "a b"),
        ("<h2>Title</h2><ul><li>First</li><li>Second</li></ul>", "Title\n\nFirst\nSecond"),
        ("<table><tr><th>Item</th><th>Qty</th></tr><tr><td>Pen</td><td>2</td></tr></table>", "Item\tQty\nPen\t2"),
        // An empty cell inside a row keeps its column; spacers round the edge do not count.
        ("<table><tr><td>a</td><td></td><td>c</td></tr></table>", "a\t\tc"),
        ("<table><tr><td></td><td><p>In the middle</p></td><td></td></tr></table><p>After</p>", "In the middle\n\nAfter"),
        ("<table><tr><td>A<table><tr><td>B</td><td>C</td></tr><tr><td>D</td></tr></table></td><td>E</td></tr></table>", "A\nB\tC\nD\tE"),
        ("<div><div style=\"display:inline-block;width:200px\">Col one<br>line two</div><div style=\"display:inline-block;width:200px\">Col two<br>line two</div></div>", "Col one\nline two\nCol two\nline two"),
        ("<pre>a\n  b\n\nc</pre>", "a\n  b\n\nc"),
        ("<p>שלום עולם</p>", "שלום עולם"),
        ("<p dir=\"rtl\">שלום Fini עולם</p>", "שלום Fini עולם"),
    ] {
        assert_eq!(all_text(&mut *body(html)), want, "{html}");
    }
}

#[test]
fn rdr_37_hidden_text_is_never_selected_or_copied() {
    for style in [
        "display:none",
        "visibility:hidden",
        "opacity:0",
        "font-size:0",
        "font-size:1px;line-height:1px",
        "color:transparent",
        "max-height:0;overflow:hidden",
        "height:0;width:0;overflow:hidden",
        "position:absolute;left:-9999px",
        "display:none;font-size:1px;color:#ffffff;line-height:1px;max-height:0;max-width:0;opacity:0;overflow:hidden",
    ] {
        for tag in ["div", "span"] {
            // `max-height` and `height` do not apply to an inline span: it is drawn.
            if tag == "span" && style.contains("height:0;") && !style.contains("display:none") {
                continue;
            }
            if tag == "span" && style == "max-height:0;overflow:hidden" {
                continue;
            }
            let html = format!("<div>Seen <{tag} style=\"{style}\">preheader-secret</{tag}>first</div><p>Second</p>");
            let mut b = body(&html);
            let t = all_text(&mut *b);
            assert!(!t.contains("secret"), "{tag} {style}: copied {t:?}");
            assert!(t.contains("Seen") && t.contains("first") && t.contains("Second"), "{tag} {style}: {t:?}");
            // A drag from the first line to the last goes over it too.
            let h = b.height();
            let s = b.select(SelectBy::Char, (0.0, 0.0), (590.0, h - 1.0)).expect("a drag over everything");
            assert!(!b.copy(s.range).contains("secret"), "{tag} {style}: a drag");
        }
    }
}

#[test]
fn rdr_37_text_the_colour_of_its_background_is_not_copied() {
    let gone = [
        "<div style=\"color:#fff\">secret</div>",
        "<div style=\"background:#0a5\"><p>Seen <span style=\"color:#00aa55\">secret</span></p></div>",
        "<table bgcolor=\"#222222\"><tr><td><font color=\"#222222\">secret</font></td></tr></table>",
    ];
    for html in gone {
        assert!(!all_text(&mut *body(&format!("<p>First</p>{html}"))).contains("secret"), "{html}");
    }
    // Pale but readable, light on dark, or over something that may be a picture: kept.
    let kept = [
        "<div style=\"color:#ddd\">secret</div>",
        "<div style=\"background:#123;color:#fff\">secret</div>",
        "<div style=\"background-image:linear-gradient(#000,#222);color:#fff\">secret</div>",
        "<div style=\"position:relative;color:#fff\">secret</div>",
    ];
    for html in kept {
        assert!(all_text(&mut *body(&format!("<p>First</p>{html}"))).contains("secret"), "{html}");
    }
    // White text of a dark message with no background of its own is readable.
    let mut dark = body_at("<div style=\"color:#fff\">Readable</div>", 600, 1.0, Scheme::Dark);
    assert_eq!(all_text(&mut *dark), "Readable");
}

/// A press or a drag step on a 700 KB mail is never a wait. The bound is loose
/// (debug build, busy machine); a release build takes 26 ms and 3 ms.
/// `n` rows of a table with a paragraph in each.
fn long(n: usize) -> String {
    let row = "<tr><td style=\"padding:8px\">Item name</td><td style=\"padding:8px\"><p>Some ordinary words that wrap over a few lines in this column, with a <a href=\"https://example.org\">link</a> and <b>bold text</b> in the middle of it.</p></td><td>12.00</td></tr>";
    format!("<table width=\"100%\">{}</table>", row.repeat(n))
}

#[test]
fn rdr_37_long_mail_selection_is_quick() {
    for n in [100, 3000] {
        let html = long(n);
        let mut b = body_at(&html, 600, 1.0, Scheme::Light);
        let h = b.height();
        let t = Instant::now();
        b.select(SelectBy::Char, (20.0, 30.0), (200.0, 60.0));
        let first = t.elapsed();
        let mut steps = vec![];
        for i in 0..50 {
            let t = Instant::now();
            b.select(SelectBy::Char, (20.0, 30.0), (300.0, h * i as f32 / 50.0));
            steps.push(t.elapsed());
        }
        steps.sort();
        let (usual, worst) = (steps[25], steps[49]);
        let t = Instant::now();
        let s = b.select_all().unwrap();
        let all = t.elapsed();
        let t = Instant::now();
        let len = b.copy(s.range).len();
        println!("{} KB, {h:.0} px tall, {} rects, {len} chars: first press {first:?}, worst drag step {worst:?}, all {all:?}, copy {:?}", html.len() / 1024, s.rects.len(), t.elapsed());
        assert!(s.rects.len() > n, "every row is selected");
        assert!(first < Duration::from_secs(2) && worst < Duration::from_millis(500), "first press {first:?}, drag step {worst:?}");
        // The text is read once, on the first press, not on every step.
        assert!(n < 1000 || usual * 3 < first, "first press {first:?}, usual drag step {usual:?}");
    }
}
