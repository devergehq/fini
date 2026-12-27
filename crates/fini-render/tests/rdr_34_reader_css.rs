//! REQ-RDR-34 (D166): the reader stylesheet under mail that ships no styles,
//! and nothing at all under mail that does. Every render is real Blitz at
//! scale 1; measurements are read from the painted pixels.

mod common;
use common::*;

use fini_mime::ParsedMessage;
use fini_render::darkmode::plan;
use fini_render::reader::{Body, OpenedBody, ReaderSettings, Services};
use fini_render::remote::RemotePolicy;
use fini_render::render::{reader_css, BlitzEngine, Bitmap, HtmlEngine, ReaderInk, RenderRequest, Scheme};
use fini_render::sanitize::sanitize;
use std::sync::Arc;

const GITHUB: &str = include_str!("fixtures/github-notification.html");
const NEWSLETTER: &str = include_str!("fixtures/styled-newsletter.html");
const WIDTH: u32 = 400;

fn settings(dark: bool) -> ReaderSettings {
    ReaderSettings { width: WIDTH, scale: 1.0, dark, deadline: common::PATIENT, ..Default::default() }
}

fn open(html: &str, dark: bool) -> OpenedBody {
    let fetcher = CountingFetcher::default();
    let t = trackers();
    let svc = Services { engine: &BlitzEngine, fetcher: &fetcher, trackers: &t };
    OpenedBody::open(&ParsedMessage::parse(&html_message("notifications@github.com", html)), &settings(dark), &RemotePolicy::default(), &svc)
}

fn paint(b: &mut OpenedBody) -> Bitmap {
    match &mut b.body {
        Body::Html(r) => {
            let h = r.height().clamp(1.0, 3000.0);
            r.paint(0.0, h).unwrap()
        }
        _ => panic!("expected an HTML body"),
    }
}

/// Render a whole document straight through Blitz, outside the reader pipeline.
fn raw(html: &str, scheme: Scheme, theme_css: Option<String>, reader: Option<String>) -> Bitmap {
    let req = RenderRequest {
        html: html.to_string(),
        width: WIDTH,
        scale: 1.0,
        scheme,
        theme_css,
        reader_css: reader,
        net: Arc::new(fini_render::net::LocalNet::default()),
    };
    let mut r = BlitzEngine.render(req, common::PATIENT).unwrap();
    let h = r.height().clamp(1.0, 3000.0);
    r.paint(0.0, h).unwrap()
}

fn luma(p: [u8; 4]) -> f32 {
    0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32
}

/// A premultiplied pixel composited onto white, as the light card draws it
/// (a body with no background of its own paints nothing there).
fn px(b: &Bitmap, x: u32, y: u32) -> [u8; 4] {
    let p = b.pixel(x, y);
    let k = 255 - p[3];
    [p[0].saturating_add(k), p[1].saturating_add(k), p[2].saturating_add(k), 255]
}

/// Pixels that differ from the background `bg` by more than a faint edge.
fn ink(b: &Bitmap, bg: [u8; 4], x: u32, y: u32) -> bool {
    let p = px(b, x, y);
    (luma(p) - luma(bg)).abs() > 60.0
}

/// The ink's bounding box: (left, top, right, bottom), in px.
fn ink_box(b: &Bitmap) -> (u32, u32, u32, u32) {
    let bg = px(b, b.width - 1, 0);
    let (mut l, mut t, mut r, mut btm) = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..b.height {
        for x in 0..b.width {
            if ink(b, bg, x, y) {
                l = l.min(x);
                t = t.min(y);
                r = r.max(x);
                btm = btm.max(y);
            }
        }
    }
    assert!(l != u32::MAX, "nothing was drawn");
    (l, t, r, btm)
}

/// The top row of each run of rows that carries ink.
fn line_tops(b: &Bitmap) -> Vec<u32> {
    let bg = px(b, b.width - 1, 0);
    let mut tops = vec![];
    let mut inside = false;
    for y in 0..b.height {
        let any = (0..b.width).any(|x| ink(b, bg, x, y));
        if any && !inside {
            tops.push(y);
        }
        inside = any;
    }
    tops
}

/// WCAG contrast ratio of two sRGB pixels.
fn contrast(a: [u8; 4], b: [u8; 4]) -> f32 {
    let lum = |p: [u8; 4]| {
        let c = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * c(p[0]) + 0.7152 * c(p[1]) + 0.0722 * c(p[2])
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// The text pixel furthest from the background: the glyphs' solid colour.
fn strongest_ink(b: &Bitmap) -> [u8; 4] {
    let bg = px(b, b.width - 1, 0);
    let mut best = bg;
    for y in 0..b.height {
        for x in 0..b.width {
            let p = px(b, x, y);
            if (luma(p) - luma(bg)).abs() > (luma(best) - luma(bg)).abs() {
                best = p;
            }
        }
    }
    best
}

const PROBE: &str = "Hamburgefonstiv quickly jumped";

/// The ink inside its bounding box, as rows of on/off pixels.
fn glyphs(b: &Bitmap) -> Vec<Vec<bool>> {
    let bg = px(b, b.width - 1, 0);
    let (l, t, r, btm) = ink_box(b);
    (t..=btm).map(|y| (l..=r).map(|x| ink(b, bg, x, y)).collect()).collect()
}

/// Share of pixels that differ between two ink crops (1.0 when the sizes differ).
fn glyph_diff(a: &[Vec<bool>], b: &[Vec<bool>]) -> f32 {
    if a.len() != b.len() || a[0].len() != b[0].len() {
        return 1.0;
    }
    let n = a.len() * a[0].len();
    let d = a.iter().zip(b).map(|(x, y)| x.iter().zip(y).filter(|(p, q)| p != q).count()).sum::<usize>();
    d as f32 / n as f32
}

#[test]
fn rdr_34_unstyled_mail_renders_in_the_system_font_not_times() {
    let mut m = open(&format!("<p>{PROBE}</p>"), false);
    assert!(!m.sanitized().unwrap().own_styles, "a bare paragraph ships no styles");
    let ours = glyphs(&paint(&mut m));
    let in_font = |family: &str, size: u32| glyphs(&raw(&format!("<p style=\"font-family:{family};font-size:{size}px\">{PROBE}</p>"), Scheme::Light, None, None));
    let system = in_font("system-ui", 14);
    let ua_times = in_font("'Times New Roman'", 16);
    let times_14 = in_font("'Times New Roman'", 14);
    let (w, h) = (ours[0].len(), ours.len());
    assert!(glyph_diff(&ours, &system) < 0.02, "the glyph run is system-ui at 14 px: ours {w}×{h}, system-ui {}×{}, diff {}", system[0].len(), system.len(), glyph_diff(&ours, &system));
    assert!(glyph_diff(&ours, &ua_times) > 0.2, "not the user-agent Times at 16 px ({}×{})", ua_times[0].len(), ua_times.len());
    assert!(glyph_diff(&ours, &times_14) > 0.2, "not Times at 14 px either ({}×{})", times_14[0].len(), times_14.len());
}

#[test]
fn rdr_34_unstyled_mail_is_padded_and_spaced() {
    let mut m = open("<div>Hxxxx</div><div>Hxxxx</div><div>Hxxxx</div>", false);
    let b = paint(&mut m);
    let (left, top, _, _) = ink_box(&b);
    assert!(left >= 16, "16 px of padding on the left, not the user-agent 8 px margin: first ink at x={left}");
    assert!(top >= 16, "and at the top: first ink at y={top}");
    let tops = line_tops(&b);
    assert_eq!(tops.len(), 3, "three lines: {tops:?}");
    for w in tops.windows(2) {
        assert!((w[1] - w[0]).abs_diff(21) <= 1, "lines 21 px apart (14 px × 1.5): {tops:?}");
    }
}

#[test]
fn rdr_34_unstyled_links_take_the_theme_link_colour() {
    let ink = ReaderInk::default();
    let link = ink.link_light.trim_start_matches('#');
    let rgb = [0, 2, 4].map(|i| u8::from_str_radix(&link[i..i + 2], 16).unwrap());
    let mut m = open("<p><a href=\"https://example.org\">a link to example dot org</a></p>", false);
    let b = paint(&mut m);
    let n = count_near(&b, rgb, 24);
    assert!(n > 40, "the link is drawn in the theme's link colour #{link}: {n} pixels near it");
    assert_eq!(count_near(&b, [0, 0, 0xee], 24), 0, "not the user-agent link blue");
}

#[test]
fn rdr_34_unstyled_text_is_readable_in_light_and_dark() {
    // Light: the GitHub fixture as it arrives.
    let mut light = open(GITHUB, false);
    let b = paint(&mut light);
    let (bg, fg) = (px(&b, b.width - 1, 0), strongest_ink(&b));
    assert!(contrast(bg, fg) >= 4.5, "light: {fg:?} on {bg:?}");
    // Dark, a message with no colours: theme text on the theme background.
    let mut dark = open("<p>Plain words with no colours at all.</p>", true);
    let b = paint(&mut dark);
    let (bg, fg) = (px(&b, b.width - 1, 0), strongest_ink(&b));
    assert!(luma(bg) < 60.0, "dark background: {bg:?}");
    assert!(contrast(bg, fg) >= 4.5, "dark: {fg:?} on {bg:?}");
    // Dark, the GitHub fixture: its inline colour puts it on the light paper
    // card, so its text must stay dark there.
    let mut card = open(GITHUB, true);
    assert!(card.dark.as_ref().unwrap().paper_card, "GitHub's inline colour makes it designed mail");
    let b = paint(&mut card);
    let (bg, fg) = (px(&b, b.width - 1, 0), strongest_ink(&b));
    assert!(contrast(bg, fg) >= 4.5, "paper card: {fg:?} on {bg:?}");
}

#[test]
fn rdr_34_unstyled_images_fit_the_column() {
    let wide = png(1200, 30, [200, 30, 30]);
    let data = base64_encode(&wide);
    let html = format!("<p>Banner below</p><img src=\"data:image/png;base64,{data}\" width=\"1200\" height=\"30\">");
    let m = open(&html, false);
    let Body::Html(r) = &m.body else { panic!("html") };
    let lw = r.layout_width().unwrap_or(WIDTH);
    assert!(lw <= WIDTH, "a 1200 px image lays out within the {WIDTH} px column: laid out at {lw} px");
}

#[test]
fn rdr_34_github_fixture_differs_from_user_agent_defaults() {
    // The fixture of 26.png: rendered by the pipeline, then without the
    // reader stylesheet. They must differ (the stylesheet is applied).
    let mut m = open(GITHUB, false);
    let s = m.sanitized().unwrap().clone();
    assert!(!s.own_styles, "GitHub's mail has inline colour and size, but no style block and no font");
    let ours = paint(&mut m);
    let d = m.dark.clone().unwrap();
    let bare = raw(&s.html, d.scheme, d.theme_css.clone(), None);
    assert_ne!(ours.rgba, bare.rgba, "the reader stylesheet changed how it draws");
}

#[test]
fn rdr_34_styled_mail_renders_pixel_identical() {
    for dark in [false, true] {
        let mut m = open(NEWSLETTER, dark);
        let s = m.sanitized().unwrap().clone();
        assert!(s.own_styles, "a style block and fonts: the mail ships its own styles");
        let ours = paint(&mut m);
        let d = plan(dark, fini_render::darkmode::classify(&s.colours), fini_render::darkmode::DarkToggle::Original);
        let bare = raw(&s.html, d.scheme, d.theme_css.clone(), None);
        assert_eq!((ours.width, ours.height), (bare.width, bare.height), "same size (dark {dark})");
        assert!(ours.rgba == bare.rgba, "pixel-identical to a render with no reader stylesheet (dark {dark})");
        // The check can see a difference: forcing the stylesheet on does change it.
        let forced = raw(&s.html, d.scheme, d.theme_css.clone(), Some(reader_css(&ReaderInk::default(), d.scheme)));
        assert!(forced.rgba != bare.rgba, "control: the stylesheet would have changed this mail (dark {dark})");
    }
}

fn base64_encode(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}
