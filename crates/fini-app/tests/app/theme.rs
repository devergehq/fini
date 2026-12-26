//! Appearance tokens (13 APP).

use fini_app::state::layout::WindowKind;
use fini_app::theme::color::{contrast, delta_e00, in_critical_band, Rgba};
use fini_app::theme::dark_html::{present, DarkHtmlSetting, OriginalToggles, Presentation};
use fini_app::theme::tokens::*;
use fini_app::theme::*;
use fini_app::settings::Settings;
use std::path::{Path, PathBuf};

fn themes() -> Vec<Theme> {
    let mut v = Vec::new();
    for set in ACCENT_SETS.iter() {
        for appearance in [Appearance::Light, Appearance::Dark] {
            v.push(Theme { appearance, accent: set, ..Theme::default() });
        }
    }
    v
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            walk(&p, out)
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p)
        }
    }
}

#[test]
fn app_01_no_literal_colours_outside_theme() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    let mut hits = Vec::new();
    for f in files.iter().filter(|f| !f.starts_with(src.join("theme"))) {
        let text = std::fs::read_to_string(f).unwrap();
        let b = text.as_bytes();
        for i in 0..b.len() {
            if b[i] == b'#' && i + 7 <= b.len() && b[i + 1..i + 7].iter().all(|c| c.is_ascii_hexdigit()) {
                hits.push(format!("{}: {}", f.display(), &text[i..i + 7]));
            }
        }
        if text.contains("rgb(") {
            hits.push(format!("{}: rgb(", f.display()));
        }
    }
    assert!(files.len() > 15);
    assert!(hits.is_empty(), "{hits:#?}");
}

#[test]
fn app_02_app_03_system_appearance_and_override() {
    let mut s = Settings::default();
    assert_eq!(s.theme, ThemeMode::System);
    assert_eq!(s.theme.resolve(Appearance::Dark), Appearance::Dark);
    assert_eq!(s.theme.resolve(Appearance::Light), Appearance::Light);
    s.theme = ThemeMode::Dark;
    let dir = std::env::temp_dir().join(format!("fini-app03-{}", std::process::id()));
    s.save(&dir).unwrap();
    let back = Settings::load(&dir);
    assert_eq!(back.theme.resolve(Appearance::Light), Appearance::Dark, "dark wins over system light after relaunch");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn app_04_app_07_contrast_for_every_set_and_theme() {
    let mut lowest_text = f64::MAX;
    let mut lowest_non_text = f64::MAX;
    let mut fails = Vec::new();
    for t in themes() {
        for (fg, surfaces, min) in USAGE_MATRIX {
            for s in surfaces.iter() {
                let r = contrast(t.any(fg).unwrap(), t.any(s).unwrap());
                if *min >= 4.5 { lowest_text = lowest_text.min(r) } else { lowest_non_text = lowest_non_text.min(r) }
                if r < *min {
                    fails.push(format!("{} {:?} {fg} on {s}: {r:.2}", t.accent.name, t.appearance));
                }
            }
        }
        for (fg, bg, min) in OWN_FILL_PAIRS {
            let r = contrast(t.any(fg).unwrap(), t.any(bg).unwrap());
            lowest_text = lowest_text.min(r);
            if r < *min {
                fails.push(format!("{fg} on {bg}: {r:.2}"));
            }
        }
        for i in 0..8 {
            for s in ACCOUNT_MARKER_SURFACES {
                let r = contrast(t.account_color(i), t.any(s).unwrap());
                lowest_non_text = lowest_non_text.min(r);
                if r < 3.0 {
                    fails.push(format!("account {i} on {s}: {r:.2}"));
                }
            }
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
    assert!((lowest_text - 4.72).abs() < 0.01, "lowest text {lowest_text:.3}");
    assert!((lowest_non_text - 3.21).abs() < 0.01, "lowest non-text {lowest_non_text:.3}");
    // Follow system accent.
    let pick = |a| AccentChoice::FollowSystem.resolve(a).name;
    assert_eq!(pick(SystemAccent::Red), "Pink");
    assert_eq!(pick(SystemAccent::Orange), "Graphite");
    assert_eq!(pick(SystemAccent::Yellow), "Graphite");
    assert_eq!(ACCENT_SETS.len(), 8);
    assert_eq!(ACCENT_SETS[0].name, "Fini Blue");
}

/// Account colours 1–3 are the design frames' own (D130), exempt from the
/// accent and Critical-hue distinctness rules; 4–8 keep them.
const DESIGN_ACCOUNTS: usize = 3;

#[test]
fn app_05_critical_hue_band_only_in_critical_tokens() {
    let mut inband = std::collections::BTreeSet::new();
    for t in STATIC_TOKENS {
        for c in [t.light, t.dark] {
            if in_critical_band(c) {
                inband.insert(t.name);
            }
        }
    }
    for s in ACCENT_SETS.iter() {
        for c in [s.light_fill, s.light_selected, s.dark_fill, s.dark_text, s.dark_selected] {
            assert!(!in_critical_band(c), "accent set {}", s.name);
        }
    }
    // The design's three account colours are fixed by the frames (D130); the rest stay out of the band.
    for a in ACCOUNT_COLORS.iter().skip(DESIGN_ACCOUNTS) {
        assert!(!in_critical_band(a.light) && !in_critical_band(a.dark), "account {}", a.name);
    }
    let want: std::collections::BTreeSet<&str> = ["critical.text", "critical.bar", "danger.fill", "bg.critical.tint"].into_iter().collect();
    assert_eq!(inband, want);
}

#[test]
fn app_06_accent_reaches_views_only_through_five_roles() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    for f in files.iter().filter(|f| !f.starts_with(src.join("theme"))) {
        let text = std::fs::read_to_string(f).unwrap();
        for name in ["\"accent.fill\"", "\"accent.text\"", "\"focus.ring\"", "\"unread.dot\"", "\"bg.row.selected\""] {
            assert!(!text.contains(name), "{} names {name} directly", f.display());
        }
    }
    // No account dot is mistakable for the accent: ΔE00 > 5 in every set and theme.
    for t in themes() {
        for i in DESIGN_ACCOUNTS..8 {
            for role in [AccentRole::DefaultButton, AccentRole::Link] {
                let d = delta_e00(t.account_color(i), t.accent(role));
                assert!(d > 5.0, "account {i} vs {} {:?}: {d:.1}", t.accent.name, role);
            }
        }
    }
}

#[test]
fn app_08_three_accounts_get_cyan_ochre_orchid_with_labels() {
    use fini_app::state::fixture::Builder;
    let mb = Builder::default().account("me", "ME", "me@x").account("dev", "DEV", "dev@deverge.example").account("acme", "ACME", "a@x").build();
    let names: Vec<&str> = mb.accounts.iter().map(|a| ACCOUNT_COLORS[a.color].name).collect();
    assert_eq!(names, ["Teal", "Orange", "Blue"]);
    for a in &mb.accounts {
        assert!((2..=4).contains(&a.short_label.chars().count()));
    }
    let row = fini_app::views::main::a11y::row_label(&{
        let mut b = Builder::default().account("dev", "DEV", "dev@deverge.example");
        b = b.thread("dev", "t", "S", "s", fini_core::class::MailClass::Important, &[]);
        b.build()
    }, &fini_core::ids::ThreadId::new("t"));
    assert!(row.contains("DEV"));
}

#[test]
fn app_09_density_heights_and_fixed_toolbar() {
    let mut t = Theme::default();
    let mut rows = Vec::new();
    for d in Density::ALL {
        t.density = d;
        let m = t.metrics();
        rows.push(m.list_row_height);
        assert_eq!(m.toolbar_height, 44.0);
    }
    assert_eq!(rows, vec![32.0, 79.0, 98.0]);
    assert_eq!(Theme::default().density, Density::Comfortable);
    let t = Theme { font_size: 18.0, ..Theme::default() };
    let m = t.metrics();
    assert_eq!(m.list_row_height, 109.0);
    let need = t.font("font.list.subject").line + m.snippet_lines as f32 * t.font("font.list.snippet").line;
    assert!(need <= m.list_row_height, "{need} > {}", m.list_row_height);
}

/// The inbox row's hierarchy (Patrick, 0.1.11; window-unified-inbox): the sender
/// leads, larger or heavier than everything under it, and the row's stack (padding,
/// sender line, gap, subject, gap, snippet lines, padding) adds up to the density's
/// fixed row height, so nothing is clipped and virtualisation keeps its heights.
#[test]
fn app_09b_inbox_row_tokens_stack_to_the_row_height() {
    let mut t = Theme::default();
    // (density, sender size/line, row padding y)
    let want = [(Density::Compact, 13.0, 16.0, 8.0), (Density::Comfortable, 14.0, 18.0, 10.0), (Density::Roomy, 14.0, 18.0, 12.0)];
    for (d, size, line, pad) in want {
        t.density = d;
        let m = t.metrics();
        let read = t.font("font.list.sender");
        let unread = t.font("font.list.sender.unread");
        // Read 400, unread 700 (D170): a read row fades.
        assert_eq!((read.size, read.line, read.weight), (size, line, 400), "{d:?} read sender");
        assert_eq!((unread.size, unread.line, unread.weight), (size, line, 700), "{d:?} unread sender");
        assert_eq!(m.list_row_padding_y, pad, "{d:?} row padding");
        assert_eq!((m.list_line_gap, m.list_snippet_gap), (4.0, 6.0), "{d:?} gaps");
        let snippet = t.font("font.list.snippet");
        assert!(read.size > snippet.size || read.weight > snippet.weight, "{d:?}: the sender outranks the snippet");
        let stack = if m.snippet_lines == 0 {
            pad + read.line + pad
        } else {
            pad + read.line + m.list_line_gap + t.font("font.list.subject").line + m.list_snippet_gap + m.snippet_lines as f32 * snippet.line + pad
        };
        assert_eq!(stack, m.list_row_height, "{d:?}: the row's stack is its height");
    }
    // At 18 pt everything scales with f and still fits the scaled row.
    for d in Density::ALL {
        let t = Theme { font_size: 18.0, density: d, ..Theme::default() };
        let m = t.metrics();
        let s = t.font("font.list.sender");
        let stack = if m.snippet_lines == 0 {
            2. * m.list_row_padding_y + s.line
        } else {
            2. * m.list_row_padding_y + s.line + m.list_line_gap + t.font("font.list.subject").line + m.list_snippet_gap + m.snippet_lines as f32 * t.font("font.list.snippet").line
        };
        assert!((stack - m.list_row_height).abs() <= 2.0, "{d:?} at 18 pt: stack {stack} vs row {}", m.list_row_height);
    }
}

#[test]
fn app_10_system_ui_and_mono_fonts() {
    let t = Theme { windows: false, ..Theme::default() };
    assert_eq!(t.font("font.list.subject").family, "Inter");
    let mono = t.font("font.mono");
    assert_eq!((mono.family, mono.fallback), ("JetBrains Mono", Some("Menlo")));
    let w = Theme { windows: true, ..Theme::default() };
    assert_eq!(w.font("font.ui").family, "Inter");
}

#[test]
fn app_11_font_size_scales_tokens() {
    let t = Theme { font_size: 16.0, ..Theme::default() };
    assert_eq!(t.font("font.list.subject").size, 16.0);
    let body = t.font("font.reader.body").size;
    assert!((body - 17.2).abs() < 0.05, "{body}");
    assert_eq!(t.font("font.list.subject").line, (16.0f32 * 16.0 / 13.0).round());
    assert_eq!(Theme { font_size: 40.0, ..Theme::default() }.scale(), 18.0 / 13.0);
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
}

#[test]
fn app_12_dark_mode_adapt_branches() {
    let t = Theme { appearance: Appearance::Dark, ..Theme::default() };
    match present(&t, DarkHtmlSetting::Adapt, Some(&fixture("dark-mq.eml")), false) {
        Presentation::OwnDarkScheme { background, text } => {
            assert_eq!(background, Some(Rgba::hex(0x101010)));
            assert_eq!(text, Some(Rgba::hex(0xEEEEEE)));
        }
        p => panic!("{p:?}"),
    }
    match present(&t, DarkHtmlSetting::Adapt, Some(&fixture("plain.eml")), false) {
        Presentation::ThemeColours { text, background, .. } => {
            assert_eq!(text, t.c("text.primary"));
            assert_eq!(background, t.c("bg.window"));
        }
        p => panic!("{p:?}"),
    }
    // Branded: unchanged on a white card; nothing is inverted.
    assert_eq!(present(&t, DarkHtmlSetting::Adapt, Some(&fixture("branded-bg.eml")), false), Presentation::PaperCard { card: Rgba::hex(0xFFFFFF) });
}

#[test]
fn app_13_per_message_original_toggle() {
    let t = Theme { appearance: Appearance::Dark, ..Theme::default() };
    let mut o = OriginalToggles::default();
    o.toggle("A");
    assert!(o.is_original("A") && !o.is_original("B"));
    let html = fixture("plain.eml");
    assert!(matches!(present(&t, DarkHtmlSetting::Adapt, Some(&html), o.is_original("A")), Presentation::PaperCard { .. }));
    assert!(matches!(present(&t, DarkHtmlSetting::Adapt, Some(&html), o.is_original("B")), Presentation::ThemeColours { .. }));
    o.toggle("A");
    assert!(!o.is_original("A"));
}

/// The lit row of a list on a raised sheet (palette, search suggestions,
/// compose's pickers) shows, and its text can be read, with Increase
/// Contrast on as well.
#[test]
fn app_07_a_lit_row_on_a_raised_sheet_shows_and_reads() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        for high_contrast in [false, true] {
            let t = Theme { appearance, high_contrast, ..Theme::default() };
            let r = contrast(t.sheet_row_lit(), t.c("bg.raised"));
            assert!(r >= 1.1, "{appearance:?} high_contrast={high_contrast}: row on sheet {r:.2}");
            for text in ["text.primary", "text.secondary", "text.tertiary"] {
                let r = contrast(t.c(text), t.sheet_row_lit());
                assert!(r >= 4.5, "{appearance:?} high_contrast={high_contrast}: {text} on the row {r:.2}");
            }
        }
    }
}

#[test]
fn app_15_increase_contrast_token_set() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let t = Theme { appearance, high_contrast: true, ..Theme::default() };
        assert_eq!(t.c("border.subtle"), t.c("text.secondary"), "dividers");
        let r = contrast(t.c("text.tertiary"), t.c("bg.window"));
        assert!(r >= 5.8, "{appearance:?} timestamps {r:.2}");
    }
}

#[test]
fn app_17_account_colours_distinct_from_accents_and_critical() {
    let mut lo_blue = f64::MAX;
    let mut lo_alt = f64::MAX;
    let mut lo_crit = f64::MAX;
    for dark in [false, true] {
        let crit = STATIC_TOKENS.iter().find(|t| t.name == "critical.text").map(|t| if dark { t.dark } else { t.light }).unwrap();
        for a in ACCOUNT_COLORS.iter().skip(DESIGN_ACCOUNTS) {
            let c = if dark { a.dark } else { a.light };
            assert!(!in_critical_band(c));
            lo_crit = lo_crit.min(delta_e00(c, crit));
            for (i, s) in ACCENT_SETS.iter().enumerate() {
                let vals: Vec<Rgba> = if dark { vec![s.dark_fill, s.dark_text, s.dark_selected] } else { vec![s.light_fill, s.light_selected] };
                for v in vals {
                    let d = delta_e00(c, v);
                    if i == 0 { lo_blue = lo_blue.min(d) } else { lo_alt = lo_alt.min(d) }
                }
            }
        }
    }
    assert!(lo_blue >= 20.0 && lo_alt >= 10.0 && lo_crit >= 20.0, "{lo_blue:.1} {lo_alt:.1} {lo_crit:.1}");
    assert!((lo_blue - 23.8).abs() < 0.1, "{lo_blue:.2}");
    assert!((lo_alt - 13.1).abs() < 0.1, "{lo_alt:.2}");
    assert!((lo_crit - 21.2).abs() < 0.1, "{lo_crit:.2}");
}

#[test]
fn app_18_zoom_scales_reader_only() {
    let t = Theme::default();
    let z = Zoom::default().bigger().bigger();
    assert!((z.reader_body(&t) - 16.8).abs() < 0.01, "{}", z.reader_body(&t));
    assert_eq!(t.metrics().list_row_height, 79.0, "rows keep their height");
    assert_eq!(z.reset().reader_body(&t), 14.0);
    let mut lo = Zoom::default();
    for _ in 0..20 {
        lo = lo.smaller();
    }
    assert_eq!(lo.0, 50);
    let mut hi = Zoom::default();
    for _ in 0..40 {
        hi = hi.bigger();
    }
    assert_eq!(hi.0, 300);
    let _ = WindowKind::Viewer;
}

#[test]
fn app_19_new_tokens_and_composites_resolve() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let t = Theme { appearance, ..Theme::default() };
        for n in ["bg.warning.tint", "bg.agent.tint", "bg.badge", "danger.fill", "danger.on", "critical.bar"] {
            assert!(t.color(n).is_some(), "{n}");
        }
        for want in ["chip.critical", "banner.critical", "banner.warning", "marker.possibly_critical", "marker.new_sender", "button.destructive", "summary.block"] {
            let (_, fgs, bg) = COMPOSITES.iter().find(|c| c.0 == want).unwrap_or_else(|| panic!("{want}"));
            for f in fgs.iter() {
                assert!(t.any(f).is_some(), "{want} {f}");
            }
            assert!(t.any(bg).is_some(), "{want} {bg}");
        }
        let (_, fg, bg) = COMPOSITES.iter().find(|c| c.0 == "chip.critical").unwrap();
        assert_eq!((fg[0], *bg), ("critical.text", "bg.critical.tint"));
    }
}

fn hex(c: Rgba) -> String {
    if c.a == 255 {
        format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
    } else {
        format!("#{:02X}{:02X}{:02X}{:02X}", c.r, c.g, c.b, c.a)
    }
}

#[test]
fn app_16_design_frame_export_matches_tokens() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/design/design-tokens.txt");
    let text = std::fs::read_to_string(&path).expect("docs/design/design-tokens.txt (exported from the design frame)");
    let rows: Vec<Vec<&str>> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| l.split_whitespace().collect()).collect();
    let mut names: Vec<&str> = rows.iter().map(|r| r[0]).collect();
    names.sort();
    assert_eq!(names, all_token_names(), "token names in the frame differ from tokens.rs: redraw and re-export the frame");
    let light = Theme { appearance: Appearance::Light, ..Theme::default() };
    let dark = Theme { appearance: Appearance::Dark, ..Theme::default() };
    let mut diffs = Vec::new();
    for r in &rows {
        assert_eq!(r.len(), 3, "{r:?}");
        let (l, d) = (hex(light.any(r[0]).unwrap()), hex(dark.any(r[0]).unwrap()));
        if !r[1].eq_ignore_ascii_case(&l) || !r[2].eq_ignore_ascii_case(&d) {
            diffs.push(format!("{}: frame {} {} vs tokens.rs {l} {d}", r[0], r[1], r[2]));
        }
    }
    assert!(diffs.is_empty(), "{diffs:#?}");
}

// ───────────────────────── REQ-RDR-34 (D166) ─────────────────────────

#[test]
fn rdr_34_reader_ink_is_the_theme_text_and_link_colour() {
    let t = Theme::default();
    let ink = t.reader_ink();
    // fini-render's defaults are Fini Blue's: the two must not drift apart.
    assert_eq!(ink, fini_render::render::ReaderInk::default());
    let dark = Theme { appearance: Appearance::Dark, ..t.clone() };
    assert_eq!(ink.text_light, t.c("text.primary").to_hex().to_lowercase());
    assert_eq!(ink.text_dark, dark.c("text.primary").to_hex().to_lowercase());
    assert_eq!(ink.link_light, t.accent(AccentRole::Link).to_hex().to_lowercase());
    assert_eq!(ink.link_dark, dark.accent(AccentRole::Link).to_hex().to_lowercase());
    // Another accent gives another link colour, whatever the app's appearance.
    let teal = Theme { accent: &ACCENT_SETS[4], appearance: Appearance::Dark, ..Theme::default() };
    assert_eq!(teal.reader_ink().link_light, "#0b7471");
    assert_eq!(teal.reader_ink().link_dark, "#4fc9c2");
}
