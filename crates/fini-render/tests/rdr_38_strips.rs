//! REQ-RDR-38 (D186): an email is painted in strips of rows, and the strips
//! together are the same picture as the email painted in one piece.

use fini_render::net::LocalNet;
use fini_render::render::{Bitmap, BlitzEngine, HtmlEngine, RenderRequest, RenderedBody, Scheme, PAINT_ROWS};
use fini_render::select::SelectBy;
use std::sync::Arc;
use std::time::Duration;

fn body(html: &str, scale: f32) -> Box<dyn RenderedBody> {
    let req = RenderRequest { html: html.into(), width: 600, scale, scheme: Scheme::Light, theme_css: None, reader_css: None, net: Arc::new(LocalNet::default()) };
    BlitzEngine.render(req, Duration::from_secs(60)).expect("rendered")
}

fn rows(b: &Bitmap, y: u32, n: u32) -> &[u8] {
    let w = b.width as usize * 4;
    &b.rgba[y as usize * w..(y + n) as usize * w]
}

/// The largest difference on any channel between two pieces of picture.
fn worst(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0)
}

const LINES: &str = "<p>Some ordinary words that wrap over a few lines in this column, <b>bold</b> and <a href=\"https://example.org\">linked</a>, enough of them to be cut by any row.</p>";

fn layouts() -> Vec<(&'static str, String)> {
    let l = LINES.repeat(5);
    vec![
        ("text", l.clone()),
        ("table", format!("<table border=\"1\" cellpadding=\"6\" width=\"100%\"><tr><td bgcolor=\"#eeeeff\">{l}</td><td>{LINES}</td></tr></table>")),
        ("gradient", format!("<div style=\"background:linear-gradient(#f00,#00f);color:#fff;padding:20px\">{l}</div>")),
        ("page background", format!("<style>body{{background:#def}}</style>{l}")),
        ("see-through", format!("<div style=\"opacity:.5;background:#888\">{l}</div>")),
        ("rounded, clipped, shadow", format!("<div style=\"border-radius:30px;overflow:hidden;background:#cfc;box-shadow:0 0 20px #000;margin:20px\">{l}</div>")),
        ("turned", format!("<div style=\"transform:rotate(3deg);background:#fce\">{l}</div>")),
        ("absolute", format!("<div style=\"position:relative\">{l}<div style=\"position:absolute;bottom:10px;right:0;background:#ff0\">corner</div></div>")),
        ("fixed", format!("{l}<div style=\"position:fixed;top:40px;left:200px;width:120px;height:50px;background:#f0f\"><p>pinned</p></div>")),
        ("fixed to the bottom", format!("{l}<div style=\"position:fixed;bottom:0;left:0;width:100%;height:50px;background:#0ff\">bar</div>")),
        ("sticky", format!("<div style=\"position:sticky;top:0;background:#ff0\">head</div>{l}")),
        ("fixed background", format!("<div style=\"background:linear-gradient(#ff0,#0ff) fixed;padding:10px\">{l}</div>")),
    ]
}

#[test]
fn rdr_38_strips_are_the_picture_painted_in_one_piece() {
    let mut bad = vec![];
    for (name, html) in layouts() {
        for scale in [1.0, 1.5, 2.0] {
            let mut b = body(&html, scale);
            let (w, h) = b.painted_size();
            if scale == 2.0 && h > PAINT_ROWS {
                continue; // 600 pt tall by itself: its smaller scales cover it
            }
            assert!(h > 200 && h <= PAINT_ROWS, "{name}: the whole must be one piece: {h}");
            let whole = b.paint_rows(0, h).unwrap();
            assert_eq!((whole.width, whole.height), (w, h));
            for (y, n) in [(1, 60), (37, 101), (h / 2, h / 3), (h - 50, 50)] {
                let part = b.paint_rows(y, n).unwrap();
                assert_eq!((part.width, part.height), (w, n));
                let d = worst(&part.rgba, rows(&whole, y, n));
                if d > 2 {
                    bad.push(format!("{name} at {scale}x, {n} rows from {y}: off by {d}"));
                }
            }
            // And the first strip again after the others: nothing stays moved.
            assert_eq!(worst(&b.paint_rows(0, h).unwrap().rgba, &whole.rgba), 0, "{name} at {scale}x");
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn rdr_38_paint_starts_at_y() {
    let html = "<body style=\"margin:0\"><div style=\"height:200px;background:#f00\"></div><div style=\"height:200px;background:#00f\"></div>";
    for scale in [1.0, 2.0] {
        let mut b = body(html, scale);
        let p = b.paint(150.0, 100.0).unwrap();
        assert_eq!(p.height, (100.0 * scale) as u32);
        assert_eq!(p.pixel(10, 0), [255, 0, 0, 255]);
        assert_eq!(p.pixel(10, p.height / 2 - 1), [255, 0, 0, 255]);
        assert_eq!(p.pixel(10, p.height / 2), [0, 0, 255, 255]);
        assert_eq!(p.pixel(10, p.height - 1), [0, 0, 255, 255]);
    }
}

/// Far down a long email: the rows are right, and so are links and text there
/// after they have been painted.
#[test]
fn rdr_38_a_long_email_is_right_far_down() {
    let n = 1500;
    let html: String = (0..n)
        .map(|i| format!("<div style=\"height:100px;background:rgb({},{},90)\"><a href=\"https://example.org/{i}\" style=\"font-size:20px\">row{i}</a></div>", i % 256, i / 256 * 40))
        .collect();
    let mut b = body(&format!("<body style=\"margin:0\">{html}"), 2.0);
    assert_eq!(b.painted_size(), (1200, n * 200));
    for i in [0, 163, 164, 700, n - 1] {
        let p = b.paint_rows(i * 200 + 150, 40).unwrap();
        assert_eq!(p.pixel(900, 0), [(i % 256) as u8, (i / 256 * 40) as u8, 90, 255], "row {i}");
        let y = i as f32 * 100.0 + 12.0;
        assert_eq!(b.link_at(20.0, y).map(|l| l.href), Some(format!("https://example.org/{i}")));
        let s = b.select(SelectBy::Word, (20.0, y), (20.0, y)).expect("a word");
        assert_eq!(b.copy(s.range), format!("row{i}"));
    }
}

/// A link in a box placed against the window, and the tint over its text, are
/// where the box is drawn, also after a strip further down was painted.
#[test]
fn rdr_38_a_link_in_a_fixed_box_stays_where_it_is_drawn() {
    let html = format!("{}<div style=\"position:fixed;top:40px;left:200px;width:120px;height:50px\"><a href=\"https://example.org/pinned\">pinned</a></div>", LINES.repeat(30));
    let found = |painted: bool| {
        let mut b = body(&html, 2.0);
        if painted {
            b.paint_rows(1200, 200).unwrap();
        }
        let link = b.link_at(210.0, 50.0).map(|l| l.href);
        let r = b.select(SelectBy::Word, (210.0, 50.0), (210.0, 50.0)).map(|s| s.rects).unwrap_or_default();
        (link, r.iter().map(|r| (r.x0, r.y0, r.x1, r.y1)).collect::<Vec<_>>())
    };
    let (link, tint) = found(false);
    assert_eq!(link.as_deref(), Some("https://example.org/pinned"));
    assert!(tint.len() == 1 && tint[0].1 >= 40.0 && tint[0].3 <= 90.0, "in its box: {tint:?}");
    assert_eq!(found(true), (link, tint));
}

/// However many strips far down are painted, a fixed box is back exactly
/// where it was laid out.
#[test]
fn rdr_38_a_fixed_box_does_not_creep() {
    // Far enough down that a place there is not known to a whole pt.
    let html = format!(
        "<div style=\"height:400000000px\"></div><div style=\"position:fixed;top:41px;left:200px;width:120px;height:50px\"><a href=\"https://example.org/pinned\">pinned</a></div>{LINES}"
    );
    let found = |strips: u32| {
        let mut b = body(&html, 1.5);
        for i in 0..strips {
            b.paint_rows(500_000_001 + i * 257, 2).unwrap();
        }
        let link: Vec<_> = (0..60).map(|y| b.link_at(210.0, 35.0 + y as f32 * 0.5).map(|l| l.href)).collect();
        let r = b.select(SelectBy::Word, (210.0, 50.0), (210.0, 50.0)).map(|s| s.rects).unwrap_or_default();
        (link, r.iter().map(|r| (r.x0, r.y0, r.x1, r.y1)).collect::<Vec<_>>())
    };
    let laid = found(0);
    assert!(laid.0.iter().any(|l| l.is_some()) && laid.1.len() == 1, "{laid:?}");
    assert_eq!(found(400), laid);
}
