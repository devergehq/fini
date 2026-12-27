//! REQ-SRC-13: finding words in a message, and where they are drawn.

use fini_render::find::{unopened_text, Folded};
use fini_render::net::LocalNet;
use fini_render::render::{BlitzEngine, HtmlEngine, RenderRequest, RenderedBody, Scheme};
use fini_render::sanitize::sanitize;
use std::sync::Arc;
use std::time::Duration;

fn found(text: &str, q: &str) -> Vec<String> {
    let f = Folded::new(text.into());
    f.find(q).into_iter().map(|r| f.text[r].to_string()).collect()
}

fn body(html: &str) -> Box<dyn RenderedBody> {
    let req = RenderRequest { html: html.into(), width: 600, scale: 2.0, scheme: Scheme::Light, theme_css: None, reader_css: None, net: Arc::new(LocalNet::default()) };
    BlitzEngine.render(req, Duration::from_secs(60)).expect("rendered")
}

#[test]
fn src_13_case_does_not_matter_and_places_are_those_of_the_text() {
    assert_eq!(found("Escrow, ESCROW and escrow", "eScRoW"), ["Escrow", "ESCROW", "escrow"]);
    // İ is two bytes and its lower case three; ẞ is three and ß two. What
    // follows them is still found where it is.
    assert_eq!(found("İİİ ẞẞ the Escrow clause", "escrow"), ["Escrow"]);
    assert_eq!(found("STRAẞE and Straße", "straße"), ["STRAẞE", "Straße"]);
    // Part of a letter's lower case stands for the letter.
    assert_eq!(found("xİx", "i"), ["İ"]);
    assert_eq!(found("École école", "ÉCOLE"), ["École", "école"]);
    assert_eq!(found("two\u{a0}words", "two words"), ["two\u{a0}words"]);
    assert_eq!(found("aaaa", "aa"), ["aa", "aa"]);
    assert!(found("anything", "").is_empty() && found("", "x").is_empty());
}

#[test]
fn src_13_places_are_where_the_text_is_drawn() {
    let p = "<p>Some <b>ordinary</b> words that wrap over a few lines in this column, enough of them to be cut, then the Escrow clause.</p>";
    let mut b = body(&p.repeat(60));
    let f = Folded::new(b.visible_text());
    let hits: Arc<[_]> = f.find("escrow").into();
    assert_eq!(hits.len(), 60);
    let h = b.height();
    let all = b.places(hits.clone(), 0.0, h);
    assert_eq!(all.len(), 60, "one rectangle each");
    for (i, r) in &all {
        assert_eq!(b.select_range(hits[*i].clone()).unwrap().rects, [*r], "as selecting it would draw it");
    }
    let band = b.places(hits.clone(), h / 2.0, h / 2.0 + 200.0);
    assert!(!band.is_empty() && band.len() < 15, "only those there: {}", band.len());
    let want: Vec<_> = all.iter().copied().filter(|(_, r)| r.y1 > h / 2.0 && r.y0 < h / 2.0 + 200.0).collect();
    assert_eq!(band, want);
    // A narrower column moves them; the text and the ranges stay.
    assert!(b.resize(400));
    assert_eq!(b.visible_text(), f.text);
    let h = b.height();
    assert_ne!(b.places(hits, 0.0, h), all);
}

#[test]
fn src_13_text_that_cannot_be_seen_is_not_found() {
    let html = "<div style=\"display:none\">secret preheader</div><p>Seen</p><p style=\"font-size:1px\">secret</p>";
    let mut b = body(html);
    assert!(Folded::new(b.visible_text()).find("secret").is_empty());
    // Before it is laid out nobody knows, so it may be there.
    assert!(!Folded::new(unopened_text(&sanitize(html)).1).find("secret").is_empty());
}

#[test]
fn src_13_unopened_text_knows_what_a_quote_holds() {
    let s = sanitize("<p>Sounds good.</p><div class=\"gmail_quote\"><blockquote>the escrow clause stays</blockquote></div>");
    let (folded, whole) = unopened_text(&s);
    assert!(folded.contains("Sounds good.") && !folded.contains("escrow"));
    assert!(whole.contains("Sounds good.") && whole.contains("escrow"));
}
