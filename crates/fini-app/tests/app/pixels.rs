//! The design-parity gate, pixel half (docs/design/PARITY.md).
//!
//! Each frame in docs/design/parity/thresholds.json is rendered offscreen:
//! the live offline path (the design's mail through the real hub), real
//! Core Text shaping and GPUI's headless Metal renderer, at the frame's
//! size and at 2x like a Retina screen. Nothing depends on the screen
//! the test runs on. The render is box-averaged to the frame's 1x and
//! compared with its PNG:
//!
//! - mean_abs_diff: the mean luma of the per-pixel difference (0..255);
//! - changed_px: the share of pixels whose difference exceeds 24.
//!
//! Either one above the frame's stored maximum fails. The renders and
//! side-by-sides go to target/design-diff/ (CI uploads them).

use fini_app::views::main::MainView;
use gpui::{px, size, AppContext, HeadlessAppContext};
use image::{imageops, GrayImage, Rgb, RgbImage, RgbaImage};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn thresholds() -> Value {
    serde_json::from_str(&std::fs::read_to_string(root().join("docs/design/parity/thresholds.json")).unwrap()).unwrap()
}

/// Render the frame's scene offscreen through the offline provider.
fn render(frame: &str, scene: &str, dark: bool, window: &str, w: f32, h: f32) -> RgbaImage {
    render_with(frame, scene, dark, window, w, h, || {})
}

/// [`render`], with `then` run once the scene has been drawn.
fn render_with(frame: &str, scene: &str, dark: bool, window: &str, w: f32, h: f32, then: impl FnOnce()) -> RgbaImage {
    let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
        Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
    });
    let shared = fini_app::design_capture::shared(scene, dark);
    let s2 = shared.clone();
    cx.update(|cx| fini_app::app::init(cx, s2));
    let handle: gpui::AnyWindowHandle = match window {
        "settings" => {
            let dir = crate::scratch::dir().join(format!("fini-pixels-{frame}-{}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            shared.borrow().settings.save(&dir).unwrap();
            cx.update(|cx| fini_app::views::settings::init_in(cx, dir.clone(), dir.join("keymap.json")));
            // At the frame's size, as the structural test lays it out: the
            // app's window is 900 pt wide too (P6, D159).
            cx.open_window(size(px(w), px(h)), |window, cx| {
                cx.new(|cx| {
                    let mut v = fini_app::views::settings::SettingsView::new(window, cx);
                    if scene == "settings-calendar" {
                        // The frame draws the lead-time menu open.
                        v.open_popup = Some("calendar.reminders.lead_minutes".into());
                    }
                    v
                })
            })
            .unwrap()
            .into()
        }
        "invites" => cx.open_window(size(px(w), px(h)), move |_, cx| cx.new(|_| fini_app::design_capture::InviteBoard::new(dark))).unwrap().into(),
        "calendar-states" => {
            let s3 = shared.clone();
            cx.open_window(size(px(w), px(h)), move |window, cx| cx.new(|cx| fini_app::design_capture::CalendarBoard::new(&s3, window, cx))).unwrap().into()
        }
        "calendar-week-month" => {
            let s3 = shared.clone();
            cx.open_window(size(px(w), px(h)), move |window, cx| cx.new(|cx| fini_app::design_capture::WeekMonthBoard::new(&s3, window, cx))).unwrap().into()
        }
        "compose" => {
            let s3 = shared.clone();
            cx.open_window(size(px(w), px(h)), move |window, cx| cx.new(|cx| MainView::new(fini_app::design_capture::compose_window(&s3), None, window, cx))).unwrap().into()
        }
        _ => {
            fini_app::design_capture::prepare_reader(scene);
            let scene = scene.to_string();
            let s3 = shared.clone();
            cx.open_window(size(px(w), px(h)), move |window, cx| cx.new(|cx| MainView::new(fini_app::design_capture::scene_model(s3, &scene), None, window, cx)))
                .unwrap()
                .into()
        }
    };
    cx.run_until_parked();
    fini_app::design_capture::show_metadata();
    then();
    cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
    cx.run_until_parked();
    let img = cx.capture_screenshot(handle).expect("headless render");
    cx.update_window(handle, |_, window, _| window.remove_window()).ok();
    cx.run_until_parked();
    fini_app::integration::runtime::uninstall();
    img
}

fn compare(frame: &str) -> (f64, f64) {
    let t = thresholds();
    let v = &t[frame];
    let (scene, dark, window) = (v["scene"].as_str().unwrap(), v["appearance"] == "dark", v["window"].as_str().unwrap_or("main"));
    let reference = image::open(root().join(format!("docs/design/frames/{frame}.png"))).unwrap().to_rgb8();
    let (rw, rh) = reference.dimensions();
    let (w, h) = (v["size"][0].as_f64().unwrap() as f32, v["size"][1].as_f64().unwrap() as f32);
    let app = render(frame, scene, dark, window, w, h);
    // 2x down to the frame's 1x by averaging each 2x2 block: exact, and
    // cheap enough not to slow the timing-budget tests running beside it.
    let app = image::DynamicImage::ImageRgba8(app).to_rgb8();
    let (aw, ah) = (app.width() / 2, app.height() / 2);
    let app = RgbImage::from_fn(aw, ah, |x, y| {
        let mut c = [0u32; 3];
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let p = app.get_pixel(2 * x + dx, 2 * y + dy);
            for i in 0..3 {
                c[i] += p[i] as u32;
            }
        }
        Rgb(c.map(|v| ((v + 2) / 4) as u8))
    });
    // The frames are exported 1 px wider and taller than the window (their
    // outer stroke): compare the window's area.
    let (rw, rh) = (rw.min(aw), rh.min(ah));
    // "crop": [x, y, w, h] compares that part only: a sheet whose frame is
    // drawn over a view this build does not have yet.
    let crop = v["crop"].as_array().map_or([0, 0, rw, rh], |c| [0, 1, 2, 3].map(|k| c[k].as_u64().unwrap() as u32));
    let inside = |x: u32, y: u32| x >= crop[0] && y >= crop[1] && x < (crop[0] + crop[2]).min(rw) && y < (crop[1] + crop[3]).min(rh);
    let mut diff = GrayImage::new(rw, rh);
    let (mut sum, mut changed) = (0u64, 0u64);
    for (x, y, q) in app.enumerate_pixels().filter(|(x, y, _)| inside(*x, *y)) {
        let p = reference.get_pixel(x, y);
        let d = |i: usize| (p[i] as i32 - q[i] as i32).unsigned_abs() as f64;
        // Luma of the difference image, as PIL's convert("L").
        let l = (d(0) * 299. + d(1) * 587. + d(2) * 114.) / 1000.;
        let l = l.round() as u8;
        diff.put_pixel(x, y, image::Luma([l]));
        sum += l as u64;
        if l > 24 {
            changed += 1;
        }
    }
    let n = (crop[2] * crop[3]) as f64;
    let out = root().join("target/design-diff");
    std::fs::create_dir_all(&out).unwrap();
    app.save(out.join(format!("{frame}.app.png"))).unwrap();
    let mut side = RgbImage::from_pixel(reference.width() + 20 + app.width(), reference.height(), Rgb([255, 255, 255]));
    imageops::replace(&mut side, &reference, 0, 0);
    imageops::replace(&mut side, &app, (reference.width() + 20) as i64, 0);
    side.save(out.join(format!("{frame}.side.png"))).unwrap();
    (sum as f64 / n, changed as f64 / n * 100.)
}

/// One frame renders at a time: the renders are heavy, and the timing
/// budgets of REQ-USR-28 run in the same test binary.
static RENDER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn gate(frame: &str) {
    let _one = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let t = thresholds();
    let (max_mean, max_changed) = (t[frame]["max_mean_abs_diff"].as_f64().unwrap(), t[frame]["max_changed_px"].as_f64().unwrap());
    let (mean, changed) = compare(frame);
    let ok = mean <= max_mean && changed <= max_changed;
    println!(
        "DESIGN-GATE frame={frame} {} mean_abs_diff={mean:.1} (max {max_mean}) changed_px={changed:.1}% (max {max_changed}%)",
        if ok { "PASS" } else { "FAIL" }
    );
    assert!(ok, "{frame}: mean_abs_diff {mean:.1} (max {max_mean}), changed_px {changed:.1}% (max {max_changed}%); see target/design-diff/{frame}.side.png");
}

#[test]
fn pixels_window_unified_inbox_light() {
    gate("window-unified-inbox-light");
}

#[test]
fn pixels_window_unified_inbox_dark() {
    gate("window-unified-inbox-dark");
}

#[test]
fn pixels_window_thread_reading_light() {
    gate("window-thread-reading-light");
}

#[test]
fn pixels_window_thread_reading_dark() {
    gate("window-thread-reading-dark");
}

#[test]
fn pixels_compose_new_message_light() {
    gate("compose-new-message-light");
}

#[test]
fn pixels_compose_new_message_dark() {
    gate("compose-new-message-dark");
}

#[test]
fn pixels_compose_reply_inline() {
    gate("compose-reply-inline");
}

#[test]
fn pixels_settings_accounts() {
    gate("settings-accounts");
}

#[test]
fn pixels_reader_invite_cards_light() {
    gate("reader-invite-cards-light");
}

#[test]
fn pixels_reader_invite_cards_dark() {
    gate("reader-invite-cards-dark");
}

#[test]
fn pixels_calendar_consent_light() {
    gate("calendar-consent-light");
}

#[test]
fn pixels_calendar_consent_dark() {
    gate("calendar-consent-dark");
}


#[test]
fn pixels_settings_calendar_light() {
    gate("settings-calendar-light");
}


#[test]
fn pixels_settings_calendar_dark() {
    gate("settings-calendar-dark");
}

#[test]
fn pixels_calendar_event_detail_light() {
    gate("calendar-event-detail-light");
}

#[test]
fn pixels_calendar_event_detail_dark() {
    gate("calendar-event-detail-dark");
}

#[test]
fn pixels_calendar_agenda_light() {
    gate("calendar-agenda-light");
}

#[test]
fn pixels_calendar_agenda_dark() {
    gate("calendar-agenda-dark");
}

#[test]
fn pixels_calendar_week_light() {
    gate("calendar-week-light");
}

#[test]
fn pixels_calendar_week_dark() {
    gate("calendar-week-dark");
}

#[test]
fn pixels_calendar_month_light() {
    gate("calendar-month-light");
}

#[test]
fn pixels_calendar_month_dark() {
    gate("calendar-month-dark");
}

#[test]
fn pixels_calendar_week_month_states_light() {
    gate("calendar-week-month-states-light");
}

#[test]
fn pixels_calendar_week_month_states_dark() {
    gate("calendar-week-month-states-dark");
}

#[test]
fn pixels_calendar_event_from_week_light() {
    gate("calendar-event-from-week-light");
}

#[test]
fn pixels_calendar_event_from_week_dark() {
    gate("calendar-event-from-week-dark");
}

#[test]
fn pixels_calendar_agenda_past_day_light() {
    gate("calendar-agenda-past-day-light");
}

#[test]
fn pixels_calendar_agenda_past_day_dark() {
    gate("calendar-agenda-past-day-dark");
}

#[test]
fn pixels_calendar_states_light() {
    gate("calendar-states-light");
}

#[test]
fn pixels_calendar_states_dark() {
    gate("calendar-states-dark");
}

/// Every thresholds entry has a test above, so a frame added to the gate is checked.
#[test]
fn pixels_every_threshold_has_a_test() {
    let src = include_str!("pixels.rs");
    for (frame, _) in thresholds().as_object().unwrap().iter().filter(|(k, _)| !k.starts_with('_')) {
        let test = format!("fn pixels_{}(", frame.replace('-', "_"));
        assert!(src.contains(&test), "thresholds.json has {frame} but tests/app/pixels.rs has no `{test}`");
    }
}

/// The command palette's selected row, as drawn, stands out from its
/// neighbours in light and dark; in dark (the one frame there is) both have
/// the frame's own colours. The queries differ (D143: Snooze is unshipped),
/// so the pixels compared are in the rows' padding, above the text.
#[test]
fn pixels_palette_selected_row_stands_out_as_in_the_frame() {
    use fini_app::theme::color::{contrast, Rgba};
    let _one = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let frame = image::open(root().join("docs/design/frames/command-palette.png")).unwrap().to_rgb8();
    let hex = |p: &[u8]| Rgba::hex((p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32);
    let out = root().join("target/design-diff/shots");
    std::fs::create_dir_all(&out).unwrap();
    for dark in [true, false] {
        let mode = if dark { "dark" } else { "light" };
        let app = render("command-palette", "palette", dark, "main", 1440., 944.);
        app.save(out.join(format!("command-palette-{mode}.png"))).unwrap();
        // Rows are 34 pt from y 203; the first is selected.
        let row = |i: u32| (700, 203 + 34 * i + 3);
        let at = |i: u32| hex(&app.get_pixel(row(i).0 * 2, row(i).1 * 2).0);
        let (selected, second, third) = (at(0), at(1), at(2));
        assert_eq!(second, third, "{mode}: rows that are not selected look alike");
        let c = contrast(selected, second);
        assert!(c >= 1.1, "{mode}: the selected row against its neighbour is {c:.2}:1");
        if dark {
            let design = |i: u32| hex(&frame.get_pixel(row(i).0, row(i).1).0);
            assert_eq!((selected, second), (design(0), design(1)), "the selected row and its neighbour are the frame's");
        }
    }
}

/// A named offscreen render for the PR's screenshots (fixture data only),
/// saved at 2x to target/design-diff/shots/<name>.png.
pub fn shot(name: &str, scene: &str, dark: bool, window: &str, w: f32, h: f32) -> std::path::PathBuf {
    let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let img = render(name, scene, dark, window, w, h);
    let out = root().join("target/design-diff/shots");
    std::fs::create_dir_all(&out).unwrap();
    let p = out.join(format!("{name}.png"));
    img.save(&p).unwrap();
    p
}

/// The Signatures & Compose pane offscreen, with `prep` run on the view
/// first (an Edit opened), for the PR's screenshots (fixture data only).
fn settings_shot(name: &str, dark: bool, w: f32, h: f32, prep: impl FnOnce(&mut fini_app::views::settings::SettingsView)) -> std::path::PathBuf {
    settings_shot_with(name, dark, w, h, |_, _| {}, prep)
}

/// [`settings_shot`], with `seed` run on the settings (and their folder)
/// before the window opens.
fn settings_shot_with(
    name: &str,
    dark: bool,
    w: f32,
    h: f32,
    seed: impl FnOnce(&mut fini_app::settings::Settings, &std::path::Path),
    prep: impl FnOnce(&mut fini_app::views::settings::SettingsView),
) -> std::path::PathBuf {
    let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
        Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
    });
    let shared = fini_app::design_capture::shared("settings-compose", dark);
    let s2 = shared.clone();
    cx.update(|cx| fini_app::app::init(cx, s2));
    let dir = crate::scratch::dir().join(format!("fini-shots-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    seed(&mut shared.borrow_mut().settings, &dir);
    shared.borrow().settings.save(&dir).unwrap();
    cx.update(|cx| fini_app::views::settings::init_in(cx, dir.clone(), dir.join("keymap.json")));
    let handle = cx.open_window(size(px(w), px(h)), |window, cx| cx.new(|cx| fini_app::views::settings::SettingsView::new(window, cx))).unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |root, _, cx| {
        let view = root.downcast::<fini_app::views::settings::SettingsView>().unwrap();
        view.update(cx, |v, cx| {
            prep(v);
            cx.notify();
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, _| window.refresh()).unwrap();
    cx.run_until_parked();
    let img = cx.capture_screenshot(handle.into()).expect("headless render");
    cx.update_window(handle.into(), |_, window, _| window.remove_window()).ok();
    cx.run_until_parked();
    fini_app::integration::runtime::uninstall();
    let out = root().join("target/design-diff/shots");
    std::fs::create_dir_all(&out).unwrap();
    let p = out.join(format!("{name}.png"));
    img.save(&p).unwrap();
    p
}

const SIG_LOGO: &[u8] = include_bytes!("../fixtures/signature-logo.png");

/// A formatted signature with a stored logo (fixture data only), the way the
/// editor saves one: the logo as a `fini-sig:` file beside the settings.
fn seed_logo_signature(s: &mut fini_app::settings::Settings, dir: &std::path::Path) {
    let images = fini_app::compose::sig_images::SigImages::new(fini_app::compose::sig_images::dir_for(dir));
    let logo = images.put(SIG_LOGO).unwrap();
    let html = format!(
        "<div><img src=\"{logo}\" width=\"180\" height=\"48\" alt=\"Deverge\"></div><div><font face=\"georgia, serif\" size=\"4\" color=\"#0b5394\"><b>Patrick D'Orival</b></font></div><div><i>Director</i>, Deverge Consulting</div><div><span style=\"background-color: rgb(255, 242, 204);\">Accounts · billing</span> · <a href=\"https://deverge.example\">deverge.example</a></div>"
    );
    s.set_signature("deverge", "patrick@deverge.example", &html).unwrap();
}

/// The Signatures pane (D175) rendered offscreen in light and dark: every
/// From address of the design's accounts, each signature drawn as it is
/// sent (a formatted one with a logo); and with that signature open in the
/// editor. The headless renderer draws no native view, so the editor's
/// frame is recorded (`signatures-editor-{mode}.json`) for the WebKit
/// test's snapshot of the page to be laid into it.
#[test]
fn shots_signatures_pane() {
    for dark in [false, true] {
        let mode = if dark { "dark" } else { "light" };
        assert!(settings_shot_with(&format!("signatures-pane-{mode}"), dark, 900., 760., seed_logo_signature, |_| {}).exists());
        let opened = std::rc::Rc::new(std::cell::RefCell::new(None::<std::path::PathBuf>));
        let o2 = opened.clone();
        let p = settings_shot_with(
            &format!("signatures-editor-{mode}"),
            dark,
            900.,
            900.,
            |s, dir| {
                seed_logo_signature(s, dir);
                *o2.borrow_mut() = Some(dir.to_path_buf());
            },
            |v| {
                let html = v.shared.borrow().settings.signature_for("patrick@deverge.example").unwrap();
                let t = fini_app::theme::Theme { appearance: if dark { fini_app::theme::Appearance::Dark } else { fini_app::theme::Appearance::Light }, ..Default::default() };
                let dir = opened.borrow().clone().unwrap();
                v.sig_editor = Some(fini_app::views::settings::sig_editor::SigEditor::open(
                    "deverge",
                    "patrick@deverge.example",
                    &html,
                    fini_app::compose::sig_images::SigImages::new(fini_app::compose::sig_images::dir_for(&dir)),
                    &t,
                    std::rc::Rc::new(|| {}),
                ));
            },
        );
        assert!(p.exists());
        let (x, y, w, h) = fini_app::views::settings::sig_editor::surface_bounds().expect("the editor's frame was drawn");
        std::fs::write(p.with_extension("json"), format!("{{\"x\":{x},\"y\":{y},\"w\":{w},\"h\":{h}}}")).unwrap();
    }
}

/// Serves the fixture logo; never the network.
struct LogoHost;
impl fini_render::fetch::Fetcher for LogoHost {
    fn get(&self, _: &str) -> Result<Vec<u8>, String> {
        Ok(SIG_LOGO.to_vec())
    }
}

/// Compose (05 D3, D175, D183) with a signature whose logo came as a web
/// link, and the From name set in Settings, drawn as it is
/// sent, offscreen in light and dark for the PR (fixture data only).
#[test]
fn shots_compose_signature() {
    for dark in [false, true] {
        let mode = if dark { "dark" } else { "light" };
        let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
        let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
            Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
        });
        let shared = fini_app::design_capture::shared("compose", dark);
        let s2 = shared.clone();
        cx.update(|cx| fini_app::app::init(cx, s2));
        let dir = crate::scratch::dir().join(format!("fini-shots-compose-sig-{mode}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        {
            // As Gmail seeded it: the logo a web link (D183).
            let mut s = shared.borrow_mut();
            seed_logo_signature(&mut s.settings, &dir);
            let html = s.settings.signature_for("patrick@deverge.example").unwrap();
            let stored = fini_app::compose::sig_images::refs(&html).remove(0);
            let html = html.replace(&format!("fini-sig:{stored}"), "https://img.example/logo.png");
            s.settings.set_signature("deverge", "patrick@deverge.example", &html).unwrap();
            s.settings.save(&dir).unwrap();
        }
        std::fs::remove_dir_all(dir.join("signature-images")).unwrap();
        fini_app::compose::sig_fetch::set_fetcher(Some(Arc::new(LogoHost)));
        cx.update(|cx| fini_app::views::settings::init_in(cx, dir.clone(), dir.join("keymap.json")));
        let model = fini_app::design_capture::compose_window(&shared);
        {
            // The scene's composer is built by hand: give it the signature
            // of Settings' row, the link still in it, and type a From name.
            let eng = fini_app::compose::engine(&shared);
            let id = *eng.borrow().hosts.values().next().expect("a composer");
            let link = shared.borrow().settings.signature_for("patrick@deverge.example");
            assert!(link.as_ref().unwrap().contains("https://img.example/logo.png"));
            eng.borrow_mut().get_mut(id).unwrap().signature_html = link;
            shared.borrow_mut().settings.set_from_name("deverge", "patrick@deverge.example", "Pat D'Example").unwrap();
        }
        // Launch's polls: the logo is downloaded, kept, and reaches the open composer.
        for _ in 0..3 {
            cx.update(fini_app::views::settings::poll);
            cx.run_until_parked();
        }
        fini_app::compose::sig_fetch::set_fetcher(None);
        {
            let eng = fini_app::compose::engine(&shared);
            let e = eng.borrow();
            let c = e.composers.values().next().expect("a composer");
            assert_eq!((c.signature_parts.len(), c.from_name.as_deref()), (1, Some("Pat D'Example")));
        }
        let handle: gpui::AnyWindowHandle = cx.open_window(size(px(820.), px(720.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap().into();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
        cx.run_until_parked();
        let img = cx.capture_screenshot(handle).expect("headless render");
        cx.update_window(handle, |_, window, _| window.remove_window()).ok();
        cx.run_until_parked();
        fini_app::integration::runtime::uninstall();
        let out = root().join("target/design-diff/shots");
        std::fs::create_dir_all(&out).unwrap();
        // The logo is drawn: its blue is in the signature.
        let blue = img.pixels().filter(|p| p[2] > 200 && p[0] < 60 && p[1] > 90 && p[1] < 140).count();
        assert!(blue > 500, "the logo's blue drawn: {blue} px");
        img.save(out.join(format!("compose-signature-{mode}.png"))).unwrap();
    }
}

/// A compose window whose Send did not go ahead, light and dark, offscreen
/// for the PR (fixture data only).
#[test]
fn shots_compose_refused() {
    for dark in [false, true] {
        let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
        let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
            Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
        });
        let shared = fini_app::design_capture::shared("compose", dark);
        let s2 = shared.clone();
        cx.update(|cx| fini_app::app::init(cx, s2));
        let model = fini_app::design_capture::compose_window(&shared);
        {
            let eng = fini_app::compose::engine(&shared);
            let mut e = eng.borrow_mut();
            let c = e.composers.values_mut().next().expect("a composer");
            c.refused = Some((c.rev, "You mentioned an attachment, but nothing is attached. Press ⌘↩ again to send anyway.".into()));
        }
        let handle: gpui::AnyWindowHandle = cx.open_window(size(px(820.), px(720.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap().into();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
        cx.run_until_parked();
        let img = cx.capture_screenshot(handle).expect("headless render");
        cx.update_window(handle, |_, window, _| window.remove_window()).ok();
        cx.run_until_parked();
        fini_app::integration::runtime::uninstall();
        let out = root().join("target/design-diff/shots");
        std::fs::create_dir_all(&out).unwrap();
        img.save(out.join(format!("compose-refused-{}.png", if dark { "dark" } else { "light" }))).unwrap();
    }
}

/// A forward while its original downloads, and when it could not be had, light
/// and dark, offscreen for the PR (fixture data only).
#[test]
fn shots_compose_original() {
    use fini_app::compose::{composer::Kind, whole::{Awaited, Stage}};
    for (name, stage) in [("downloading", Stage::Downloading), ("missing", Stage::Missing)] {
        for dark in [false, true] {
            let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
            let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
                Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
            });
            let shared = fini_app::design_capture::shared("compose", dark);
            let s2 = shared.clone();
            cx.update(|cx| fini_app::app::init(cx, s2));
            let model = fini_app::design_capture::compose_window(&shared);
            {
                let eng = fini_app::compose::engine(&shared);
                let mut e = eng.borrow_mut();
                let c = e.composers.values_mut().next().expect("a composer");
                let mut a = Awaited::new(c.account.clone(), fini_core::ids::MessageId::new("m"), Kind::Forward, None);
                a.stage = stage;
                c.awaits = Some(a);
            }
            let handle: gpui::AnyWindowHandle = cx.open_window(size(px(820.), px(720.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap().into();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
            let img = cx.capture_screenshot(handle).expect("headless render");
            cx.update_window(handle, |_, window, _| window.remove_window()).ok();
            cx.run_until_parked();
            fini_app::integration::runtime::uninstall();
            let out = root().join("target/design-diff/shots");
            std::fs::create_dir_all(&out).unwrap();
            img.save(out.join(format!("compose-original-{name}-{}.png", if dark { "dark" } else { "light" }))).unwrap();
        }
    }
}

/// The reader's From Row with a long From, To and a Reply-To on another
/// domain, in a narrow (~420 pt) and a wide reading pane, light and dark,
/// offscreen for the PR (fixture data only).
#[test]
fn shots_reader_from_row() {
    for dark in [false, true] {
        let mode = if dark { "dark" } else { "light" };
        for (width, w) in [("narrow", 1060.), ("wide", 1600.)] {
            assert!(shot(&format!("reader-from-row-{width}-{mode}"), "reader-header", dark, "main", w, 520.).exists());
        }
    }
}

/// A GitHub-style table notification in a narrow (~420 pt) and a wide
/// reading pane, light and dark, offscreen for the PR (fixture data only).
#[test]
fn shots_reader_table() {
    for dark in [false, true] {
        let mode = if dark { "dark" } else { "light" };
        for (width, w) in [("narrow", 1060.), ("wide", 1600.)] {
            assert!(shot(&format!("reader-table-{width}-{mode}"), "reader-table", dark, "main", w, 1000.).exists());
        }
    }
}

/// A Teams-style invite and a PDF in the list and reader, light and dark,
/// offscreen for the PR (fixture data only, D181).
#[test]
fn shots_invite_chip_and_paperclip() {
    for dark in [false, true] {
        let mode = if dark { "dark" } else { "light" };
        assert!(shot(&format!("invite-{mode}"), "invite", dark, "main", 1440., 900.).exists());
    }
}

/// The reader with fixture invite `n` open and its card brought to a state no
/// frame draws in a window, for the PR's screenshots (fixture data only).
fn invite_shot(name: &str, n: usize, dark: bool, w: f32, prep: impl FnOnce(&mut fini_app::views::main::model::WindowModel, &fini_app::reader::invite::Key)) {
    use fini_app::design_capture as dc;
    let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
        Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
    });
    let shared = dc::shared_with_invite(n);
    shared.borrow_mut().settings.theme = if dark { fini_app::theme::ThemeMode::Dark } else { fini_app::theme::ThemeMode::Light };
    let client = fini_core::ids::AccountId::new("client");
    fini_app::integration::hub().unwrap().calendars.lock().unwrap().insert(client.clone(), Arc::new(fini_app::integration::offline::OfflineCalendar::new(true, vec![])));
    let s2 = shared.clone();
    cx.update(|cx| fini_app::app::init(cx, s2));
    dc::prepare_reader("invite");
    let key = fini_app::reader::invite::Key::new(&client, &dc::INVITES[n].invite());
    let handle = cx
        .open_window(size(px(w), px(944.)), move |window, cx| {
            let mut m = dc::scene_model(shared, "invite");
            prep(&mut m, &key);
            cx.new(|cx| MainView::new(m, None, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, _| window.refresh()).unwrap();
    cx.run_until_parked();
    let img = cx.capture_screenshot(handle.into()).expect("headless render");
    cx.update_window(handle.into(), |_, window, _| window.remove_window()).ok();
    cx.run_until_parked();
    fini_app::integration::runtime::uninstall();
    let out = root().join("target/design-diff/shots");
    std::fs::create_dir_all(&out).unwrap();
    img.save(out.join(format!("{name}.png"))).unwrap();
}

#[test]
fn shots_invite_cards_in_the_reader() {
    use fini_app::reader::invite::{desk, Done, Lookup};
    use fini_mime::invite::Answer;
    use fini_provider::calendar::{CalendarEvent, Response};
    let event = |r, imported| CalendarEvent { id: "e".into(), ical_uid: String::new(), cancelled: false, me: Some(("patrick@client.example".into(), r)), mine: false, link: None, imported, original_start_ms: None };
    let looked = |found| move |_: &mut _, key: &fini_app::reader::invite::Key| desk().borrow_mut().done(Done::Lookup { key: key.clone(), found }, |_| String::new(), 0);
    invite_shot("invite-new-light", 0, false, 1440., looked(Lookup::Found(event(Response::NeedsAction, false))));
    invite_shot("invite-missing-narrow-dark", 4, true, 1000., looked(Lookup::Missing));
    invite_shot("invite-email-answer-light", 4, false, 1440., move |_, key| {
        let now = fini_app::design_capture::NOW;
        desk().borrow_mut().done(Done::Answered { key: key.clone(), answer: Answer::Yes, start: String::new(), result: Ok(event(Response::Accepted, true)) }, |_| String::new(), now);
    });
    for (name, declined) in [("consent-waiting-light", false), ("consent-declined-dark", true)] {
        let s = render(name, if declined { "consent-declined" } else { "consent-waiting" }, declined, "main", 1440., 944.);
        let out = root().join("target/design-diff/shots");
        std::fs::create_dir_all(&out).unwrap();
        s.save(out.join(format!("{name}.png"))).unwrap();
    }
}

/// What the reader says about a download, light and dark, offscreen for the
/// PR (fixture data only): a file on its way; and a message that could not
/// be loaded, with the banner for a file that could not be downloaded.
#[test]
fn shots_failed_downloads() {
    use fini_app::attachments as att;
    for dark in [false, true] {
        for state in ["downloading", "failed"] {
            let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
            let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
                Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
            });
            let shared = fini_app::design_capture::shared("invite", dark);
            let s2 = shared.clone();
            cx.update(|cx| fini_app::app::init(cx, s2));
            fini_app::design_capture::prepare_reader("invite");
            let model = fini_app::design_capture::scene_model(shared.clone(), "invite");
            let handle = cx.open_window(size(px(1440.), px(900.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap();
            cx.run_until_parked();
            let (account, message) = {
                let st = fini_app::reader::states().last().cloned().unwrap();
                let st = st.borrow();
                (st.cards[0].account.clone(), st.cards[0].id.clone())
            };
            if state == "failed" {
                fini_app::reader::configure(|s| s.source = Box::new(fini_app::reader::source::MemorySource::default()));
                let key = (account, message);
                fini_app::reader::bodies_arrived(std::slice::from_ref(&key));
                fini_app::reader::bodies_failed(&[(key.0, key.1, fini_app::reader::fetch::Why::Connection)]);
                fini_app::views::main::model::notice(&shared, "Could not download agenda.pdf".into());
            } else {
                cx.update_window(handle.into(), |root, _, cx| {
                    root.downcast::<MainView>().unwrap().update(cx, |v, _| {
                        att::area(&mut v.model, |a, _| a.note = Some(att::Note { message, line: "Downloading…".into() }));
                    });
                })
                .unwrap();
            }
            for _ in 0..2 {
                cx.update_window(handle.into(), |_, window, _| window.refresh()).unwrap();
                cx.run_until_parked();
            }
            let img = cx.capture_screenshot(handle.into()).expect("headless render");
            cx.update_window(handle.into(), |_, window, _| window.remove_window()).ok();
            cx.run_until_parked();
            fini_app::integration::runtime::uninstall();
            let out = root().join("target/design-diff/shots");
            std::fs::create_dir_all(&out).unwrap();
            img.save(out.join(format!("download-{state}-{}.png", if dark { "dark" } else { "light" }))).unwrap();
        }
    }
}

/// The toast in a main window, a narrow one and a thread window, light and
/// dark, offscreen for the PR (fixture data only).
#[test]
fn shots_toast() {
    use fini_app::state::toast::Toast;
    use fini_app::views::main::model::WindowModel;
    for dark in [false, true] {
        for (name, w, cmd) in [("done", 1440., "fini.done"), ("sending", 1440., ""), ("saved", 1060., ""), ("thread", 820., "fini.star")] {
            let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
            let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
                Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
            });
            let shared = fini_app::design_capture::shared("invite", dark);
            let s2 = shared.clone();
            cx.update(|cx| fini_app::app::init(cx, s2));
            fini_app::design_capture::prepare_reader("invite");
            let mut model = fini_app::design_capture::scene_model(shared.clone(), "invite");
            if name == "thread" {
                let open = model.focused_thread().unwrap();
                model = WindowModel::thread_window(shared.clone(), open);
            }
            let handle = cx.open_window(size(px(w), px(900.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |root, window, cx| {
                root.downcast::<MainView>().unwrap().update(cx, |v, cx| {
                    match name {
                        "saved" => v.model.toast = Some("Saved to /Users/sam/Downloads/Quarterly plan and agenda (2).pdf".into()),
                        "sending" => {
                            // A held send, as the window shows it; nothing is sent.
                            let held = fini_app::compose::store::StoredSend {
                                key: "k".into(),
                                account: "work".into(),
                                draft: None,
                                thread: None,
                                rfc822: vec![].into(),
                                release_at_ms: i64::MAX,
                                state: fini_app::compose::store::SendState::Held,
                                done_thread: None,
                                snapshot: Default::default(),
                                attempts: 0,
                                next_try_ms: i64::MAX,
                                draft_gone: false,
                                send_anyway: false,
                                seen: Default::default(),
                                unsure_since_ms: None,
                                was: None,
                            };
                            fini_app::compose::engine(&v.model.shared).borrow_mut().sends.push(held);
                            v.model.toast = Some(Toast::sending(8, "k"));
                        }
                        _ => v.run(cmd, None, window, cx),
                    }
                    cx.notify();
                });
            })
            .unwrap();
            cx.run_until_parked();
            let img = cx.capture_screenshot(handle.into()).expect("headless render");
            cx.update_window(handle.into(), |_, window, _| window.remove_window()).ok();
            cx.run_until_parked();
            fini_app::integration::runtime::uninstall();
            let out = root().join("target/design-diff/shots");
            std::fs::create_dir_all(&out).unwrap();
            img.save(out.join(format!("toast-{name}-{}.png", if dark { "dark" } else { "light" }))).unwrap();
        }
    }
}

/// The question about a message whose draft is gone (REQ-CMP-54), light and
/// dark, wide and narrow, offscreen for the PR (fixture data only).
#[test]
fn shots_draft_gone() {
    use fini_app::compose::store::{SendState, StoredSend};
    for dark in [false, true] {
        for (name, w) in [("wide", 1440.), ("narrow", 820.)] {
            let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
            let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
                Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
            });
            let shared = fini_app::design_capture::shared("inbox", dark);
            let s2 = shared.clone();
            cx.update(|cx| fini_app::app::init(cx, s2));
            let mut model = fini_app::design_capture::scene_model(shared.clone(), "inbox");
            model.view = fini_app::state::mailbox::View::Outbox;
            fini_app::compose::engine(&shared).borrow_mut().sends.push(StoredSend {
                key: "k".into(),
                account: "work".into(),
                draft: None,
                thread: None,
                rfc822: vec![].into(),
                release_at_ms: 0,
                state: SendState::Overdue,
                done_thread: None,
                snapshot: fini_app::compose::store::Snapshot { to: "Kate <kate@client.example>".into(), subject: "Plan for the quarterly review".into(), ..Default::default() },
                attempts: 0,
                next_try_ms: i64::MAX,
                draft_gone: true,
                send_anyway: false,
                seen: Default::default(),
                unsure_since_ms: None,
                was: None,
            });
            let handle: gpui::AnyWindowHandle = cx.open_window(size(px(w), px(700.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap().into();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
            let img = cx.capture_screenshot(handle).expect("headless render");
            cx.update_window(handle, |_, window, _| window.remove_window()).ok();
            cx.run_until_parked();
            fini_app::integration::runtime::uninstall();
            let out = root().join("target/design-diff/shots");
            std::fs::create_dir_all(&out).unwrap();
            img.save(out.join(format!("draft-gone-{name}-{}.png", if dark { "dark" } else { "light" }))).unwrap();
        }
    }
}

/// The question about a draft's formatting (REQ-CMP-55), light and dark, wide
/// and narrow, offscreen for the PR (fixture data only).
#[test]
fn shots_draft_formatting() {
    for dark in [false, true] {
        for (name, w) in [("wide", 821.), ("narrow", 520.)] {
            let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
            let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
                Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
            });
            let shared = fini_app::design_capture::shared("compose", dark);
            let s2 = shared.clone();
            cx.update(|cx| fini_app::app::init(cx, s2));
            let model = fini_app::design_capture::compose_window(&shared);
            {
                let eng = fini_app::compose::engine(&shared);
                let mut e = eng.borrow_mut();
                let id = *e.hosts.values().next().unwrap();
                let c = e.get_mut(id).unwrap();
                c.formatted = Some(Box::new(fini_app::compose::composer::Formatted { opened: c.clone(), raw: vec![], unsaved: false }));
                c.touch(0);
            }
            let handle: gpui::AnyWindowHandle = cx.open_window(size(px(w), px(721.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap().into();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
            let img = cx.capture_screenshot(handle).expect("headless render");
            cx.update_window(handle, |_, window, _| window.remove_window()).ok();
            cx.run_until_parked();
            fini_app::integration::runtime::uninstall();
            let out = root().join("target/design-diff/shots");
            std::fs::create_dir_all(&out).unwrap();
            img.save(out.join(format!("draft-formatting-{name}-{}.png", if dark { "dark" } else { "light" }))).unwrap();
        }
    }
}

/// A draft that changed on another device (REQ-CMP-10): the banner, the new
/// version and the text of a draft that is gone, offscreen for the PR.
#[test]
fn shots_draft_elsewhere() {
    for dark in [false, true] {
        for (name, w) in [("banner", 821.), ("banner-narrow", 520.), ("replaced", 821.), ("recreated", 821.)] {
            let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
            let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
                Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
            });
            let shared = fini_app::design_capture::shared("compose", dark);
            let s2 = shared.clone();
            cx.update(|cx| fini_app::app::init(cx, s2));
            let model = fini_app::design_capture::compose_window(&shared);
            {
                let eng = fini_app::compose::engine(&shared);
                let mut e = eng.borrow_mut();
                let id = *e.hosts.values().next().unwrap();
                let c = e.get_mut(id).unwrap();
                use fini_app::compose::{composer::Conflict, elsewhere};
                match name {
                    "replaced" => c.warnings.push(elsewhere::REPLACED.into()),
                    "recreated" => c.warnings.push(elsewhere::RECREATED.into()),
                    _ => {
                        let other_body = "Can we move the review to Thursday instead?".into();
                        c.conflict = Some(Conflict { account: c.account.clone(), draft: "r-1".into(), message: "m-1".into(), thread: None, other_body, unread: false, raw: vec![] });
                    }
                }
            }
            let handle: gpui::AnyWindowHandle = cx.open_window(size(px(w), px(721.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap().into();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
            let img = cx.capture_screenshot(handle).expect("headless render");
            cx.update_window(handle, |_, window, _| window.remove_window()).ok();
            cx.run_until_parked();
            fini_app::integration::runtime::uninstall();
            let out = root().join("target/design-diff/shots");
            std::fs::create_dir_all(&out).unwrap();
            img.save(out.join(format!("draft-elsewhere-{name}-{}.png", if dark { "dark" } else { "light" }))).unwrap();
        }
    }
}

/// What Fini says about a draft it can't read, and about a message of which
/// only the words came back (D234), light and dark, wide and narrow, offscreen
/// for the PR (fixture data only).
#[test]
fn shots_draft_texts() {
    use fini_app::compose::{back::WORDS_ONLY, composer::Conflict, elsewhere, engine::MAYBE_SENT, kept::SOME_UNREADABLE};
    for dark in [false, true] {
        for name in ["not-opened", "unread", "unread-both", "kept", "words", "words-maybe-sent"] {
            for (wide, w) in [("wide", 821.), ("narrow", 520.)] {
                let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
                let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
                    Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
                });
                let banner = matches!(name, "not-opened" | "kept");
                let shared = fini_app::design_capture::shared(if banner { "inbox" } else { "compose" }, dark);
                let s2 = shared.clone();
                cx.update(|cx| fini_app::app::init(cx, s2));
                let model = if banner {
                    if name == "kept" {
                        fini_app::views::main::model::notice(&shared, SOME_UNREADABLE.into());
                    } else {
                        shared.borrow_mut().not_opened = Some("https://mail.google.com/mail/".into());
                        fini_app::views::main::model::notice(&shared, elsewhere::not_shown());
                    }
                    fini_app::design_capture::scene_model(shared.clone(), "inbox")
                } else {
                    let model = fini_app::design_capture::compose_window(&shared);
                    let eng = fini_app::compose::engine(&shared);
                    let mut e = eng.borrow_mut();
                    let id = *e.hosts.values().next().unwrap();
                    let c = e.get_mut(id).unwrap();
                    match name {
                        "unread" => c.warnings.push(elsewhere::UNREAD.into()),
                        "unread-both" => c.conflict = Some(Conflict { account: c.account.clone(), draft: "r-1".into(), message: "m-1".into(), thread: None, other_body: String::new(), unread: true, raw: vec![] }),
                        "words" => c.warnings.push(WORDS_ONLY.into()),
                        _ => c.warnings.extend([WORDS_ONLY.to_string(), MAYBE_SENT.to_string()]),
                    }
                    drop(e);
                    model
                };
                let handle: gpui::AnyWindowHandle = cx.open_window(size(px(w), px(721.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap().into();
                cx.run_until_parked();
                cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
                cx.run_until_parked();
                let img = cx.capture_screenshot(handle).expect("headless render");
                cx.update_window(handle, |_, window, _| window.remove_window()).ok();
                cx.run_until_parked();
                fini_app::integration::runtime::uninstall();
                let out = root().join("target/design-diff/shots");
                std::fs::create_dir_all(&out).unwrap();
                img.save(out.join(format!("draft-texts-{name}-{wide}-{}.png", if dark { "dark" } else { "light" }))).unwrap();
            }
        }
    }
}

/// The line on a draft kept on this Mac (REQ-CMP-56), light and dark, wide and
/// narrow, offscreen for the PR (fixture data only).
#[test]
fn shots_draft_kept() {
    use fini_app::compose::kept::{CHANGED, GONE, NO_ACCOUNT};
    for dark in [false, true] {
        for (name, w, line) in [("wide", 821., CHANGED), ("narrow", 520., CHANGED), ("gone", 821., GONE), ("no-account", 821., NO_ACCOUNT)] {
            let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
            let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
                Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
            });
            let shared = fini_app::design_capture::shared("compose", dark);
            let s2 = shared.clone();
            cx.update(|cx| fini_app::app::init(cx, s2));
            let model = fini_app::design_capture::compose_window(&shared);
            {
                let eng = fini_app::compose::engine(&shared);
                let mut e = eng.borrow_mut();
                let id = *e.hosts.values().next().unwrap();
                let c = e.get_mut(id).unwrap();
                c.warnings.push(line.into());
                c.saved_at_ms = None;
            }
            let model = if name == "no-account" {
                // As the start shows it: From waits for an address.
                let (eng, dir) = (fini_app::compose::engine(&shared), tempfile::tempdir().unwrap());
                {
                    let mut e = eng.borrow_mut();
                    e.keep_drafts_in(dir.path().join("drafts.json"));
                    let id = *e.hosts.values().next().unwrap();
                    let c = e.get_mut(id).unwrap();
                    c.account = fini_core::ids::AccountId::new("old");
                    c.warnings.clear();
                    c.touch(0);
                    e.keep_unsaved().unwrap();
                    e.composers.clear();
                    e.keep_drafts_in(dir.path().join("drafts.json"));
                }
                let (_, d) = fini_app::compose::kept_hosts(&shared).remove(0);
                fini_app::views::main::model::WindowModel::compose_window(shared.clone(), d)
            } else {
                model
            };
            let handle: gpui::AnyWindowHandle = cx.open_window(size(px(w), px(721.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap().into();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
            let img = cx.capture_screenshot(handle).expect("headless render");
            cx.update_window(handle, |_, window, _| window.remove_window()).ok();
            cx.run_until_parked();
            fini_app::integration::runtime::uninstall();
            let out = root().join("target/design-diff/shots");
            std::fs::create_dir_all(&out).unwrap();
            img.save(out.join(format!("draft-kept-{name}-{}.png", if dark { "dark" } else { "light" }))).unwrap();
        }
    }
}

/// Both questions before an account is removed, with and without text that is
/// only on this Mac and a signature (REQ-SEC-29), offscreen for the PR (fixture data only).
#[test]
fn shots_remove_account() {
    let sign = |shared: &fini_app::views::main::model::SharedRef, account: &str, with: bool| {
        let mut s = shared.borrow_mut();
        s.settings.compose.signatures.clear();
        let from = s.settings.account(account).expect("in Settings").address.clone();
        if with {
            s.settings.set_signature(account, &from, "<b>Pat Example</b>").unwrap();
        }
    };
    let unsent = |shared: &fini_app::views::main::model::SharedRef, account: &str| {
        let eng = fini_app::compose::engine(shared);
        let mut e = eng.borrow_mut();
        for body in ["One", "Two"] {
            let id = e.new_message(&account.into());
            e.get_mut(id).unwrap().body = body.into();
            e.edited(id);
        }
    };
    for (name, dark, with) in [("dark", true, true), ("light", false, true), ("none", false, false)] {
        settings_shot(&format!("remove-settings-{name}"), dark, 1000., 760., |v| {
            v.pane = fini_app::settings::schema::Pane::Accounts;
            let id = v.shared.borrow().settings.accounts[0].id.clone();
            sign(&v.shared, &id, with);
            if with {
                unsent(&v.shared, &id);
            }
            v.removing = Some(id);
        });
        let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
        let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
            Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
        });
        let shared = fini_app::design_capture::shared("reading", dark);
        let s2 = shared.clone();
        cx.update(|cx| fini_app::app::init(cx, s2));
        fini_app::design_capture::prepare_reader("reading");
        let mut model = fini_app::design_capture::scene_model(shared.clone(), "reading");
        let account = shared.borrow().mailbox.accounts[0].account.id.to_string();
        sign(&shared, &account, with);
        if with {
            unsent(&shared, &account);
        }
        model.run_arg("fini.account.remove", Some(&account));
        let handle: gpui::AnyWindowHandle = cx.open_window(size(px(1000.), px(640.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap().into();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
        cx.run_until_parked();
        let img = cx.capture_screenshot(handle).expect("headless render");
        cx.update_window(handle, |_, window, _| window.remove_window()).ok();
        cx.run_until_parked();
        fini_app::integration::runtime::uninstall();
        let out = root().join("target/design-diff/shots");
        std::fs::create_dir_all(&out).unwrap();
        img.save(out.join(format!("remove-window-{name}.png"))).unwrap();
    }
}

/// Text selected in an HTML email, light and dark, narrow and wide (the same
/// email with nothing selected is `shots_reader_table`), offscreen for the PR.
/// The tint must change only pixels in the reader's body (REQ-RDR-37).
#[test]
fn rdr_37_shots_reader_selection_tints_only_the_text() {
    let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    for dark in [false, true] {
        let mode = if dark { "dark" } else { "light" };
        for (width, w) in [("narrow", 1060.), ("wide", 1600.)] {
            let name = format!("reader-selection-{width}-{mode}");
            let plain = render(&name, "reader-table", dark, "main", w, 1000.);
            let selected = render_with(&name, "reader-table", dark, "main", w, 1000., || {
                let state = fini_app::reader::states().last().cloned().unwrap();
                state.borrow_mut().select_message();
                assert!(state.borrow().selection.as_ref().is_some_and(|s| s.contains("Lovely. Tried")));
            });
            let out = root().join("target/design-diff/shots");
            std::fs::create_dir_all(&out).unwrap();
            selected.save(out.join(format!("{name}.png"))).unwrap();
            let changed: Vec<u32> = plain.enumerate_pixels().filter(|(x, y, p)| *p != selected.get_pixel(*x, *y)).map(|(x, _, _)| x).collect();
            assert!(changed.len() > 5_000, "{name}: the selection is drawn: {} pixels", changed.len());
            // The list and the sidebar are the window's left half.
            assert!(changed.iter().all(|x| *x > plain.width() / 3), "{name}: only the reading pane changed");
        }
    }
}

/// One body at several places and sizes, side by side.
struct Strips(Vec<(std::rc::Rc<std::cell::RefCell<fini_app::reader::state::ReaderState>>, f32, f32)>);

impl gpui::Render for Strips {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{prelude::*, *};
        div().size_full().bg(rgb(0xffffff)).children(self.0.iter().enumerate().map(|(k, (st, top, per_pt))| {
            let rows = st.borrow().cards[0].painted_size().unwrap().1;
            div()
                .absolute()
                .left(px(k as f32 * 20.))
                .top(px(*top))
                .w(px(20.))
                .h(px(rows as f32 / per_pt))
                .child(fini_app::views::reader::strips::layer(st, 0, rows, *per_pt))
        }))
    }
}

/// REQ-RDR-38 (D186): one strip ends where the next starts, wherever the body
/// is scrolled to and however much it is shrunk: no line shows between them.
#[test]
fn pixels_no_line_between_the_strips_of_an_email() {
    use fini_app::reader::{self, state::ReaderState};
    use fini_core::ids::ThreadId;
    let raw = "From: Vendor <news@vendor.example>\r\nTo: me@example.com\r\nSubject: Red\r\nMessage-ID: <red@vendor.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<div style=\"height:400000px;background:rgba(204,0,0,.5)\"></div>\r\n";
    let mb = fini_app::state::fixture::Builder::default().account("a1", "PER", "me@example.com").thread("a1", "t1", "Vendor", "Red", fini_core::class::MailClass::Important, &[]).build();
    let messages: Vec<_> = mb.thread_messages(&ThreadId::new("t1")).into_iter().cloned().collect();
    let mut src = reader::source::MemorySource::default();
    src.insert(messages[0].id.clone(), raw.as_bytes().to_vec());
    reader::configure(|s| {
        s.source = Box::new(src);
        s.scale = 2.0;
        s.deadline = std::time::Duration::from_secs(30);
    });
    // Where each body's top is, and how much it is shrunk, in percent: a few
    // where a strip's end and the next one's start, worked out apart, round
    // to different pixels. See-through, so that an overlap shows too.
    let places = [(-225481., 78.), (-294236., 77.), (-290139., 76.), (-233522., 73.), (-179926., 53.), (-246128., 83.), (-184278., 82.), (-214921., 82.)];
    let columns: Vec<_> = places
        .iter()
        .map(|(top, percent)| {
            let mut st = ReaderState::default();
            st.show(Some(ThreadId::new("t1")), messages.clone(), false, std::time::Instant::now());
            (std::rc::Rc::new(std::cell::RefCell::new(st)), *top, 2.0 / (percent / 100.0))
        })
        .collect();
    let wide = columns.len() as u32 * 20;
    let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
        Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
    });
    let handle: gpui::AnyWindowHandle = cx.open_window(size(px(wide as f32), px(1200.)), |_, cx| cx.new(|_| Strips(columns))).unwrap().into();
    cx.run_until_parked();
    let img = cx.capture_screenshot(handle).expect("headless render");
    cx.update_window(handle, |_, window, _| window.remove_window()).ok();
    cx.run_until_parked();
    let dpr = img.width() / wide;
    for k in 0..wide / 20 {
        let at = |y| img.get_pixel((k * 20 + 10) * dpr, y).0;
        assert!(at(0)[0] > at(0)[1] + 50, "the body is drawn: {:?}", at(0));
        for y in 0..img.height() {
            assert!(at(y).iter().zip(at(0)).all(|(a, b)| a.abs_diff(b) <= 2), "column {k}, row {y}: {:?} among {:?}", at(y), at(0));
        }
    }
}

/// An HTML email's body on the reading pane's ground.
struct OnGround(std::rc::Rc<std::cell::RefCell<fini_app::reader::state::ReaderState>>, u32);

impl gpui::Render for OnGround {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{prelude::*, *};
        let rows = self.0.borrow().cards[0].painted_size().unwrap().1;
        div().size_full().bg(rgb(self.1)).child(fini_app::views::reader::strips::layer(&self.0, 0, rows, 2.0))
    }
}

/// A letter's or a rounded box's edges look the same whether the reading pane's
/// ground shows through the email or the email paints that ground itself.
#[test]
fn pixels_the_edges_in_an_email_mix_with_the_ground_behind_it() {
    use fini_app::reader::{self, state::ReaderState};
    use fini_core::ids::ThreadId;
    let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let picture = |html: &str, dark: bool, ground: u32| {
        let raw = format!("From: Vendor <news@vendor.example>\r\nTo: me@example.com\r\nSubject: S\r\nMessage-ID: <s@vendor.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n");
        let mb = fini_app::state::fixture::Builder::default().account("a1", "PER", "me@example.com").thread("a1", "t1", "Vendor", "S", fini_core::class::MailClass::Important, &[]).build();
        let messages: Vec<_> = mb.thread_messages(&ThreadId::new("t1")).into_iter().cloned().collect();
        let mut src = reader::source::MemorySource::default();
        src.insert(messages[0].id.clone(), raw.into_bytes());
        reader::configure(|s| {
            s.source = Box::new(src);
            s.scale = 2.0;
            s.deadline = std::time::Duration::from_secs(60);
        });
        let mut st = ReaderState::default();
        st.show(Some(ThreadId::new("t1")), messages, dark, std::time::Instant::now());
        // At its own width: one pixel of the picture is one of the window.
        let wide = st.cards[0].painted_size().unwrap().0 as f32 / 2.0;
        let st = std::rc::Rc::new(std::cell::RefCell::new(st));
        let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
            Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
        });
        let handle: gpui::AnyWindowHandle = cx.open_window(size(px(wide), px(60.)), |_, cx| cx.new(|_| OnGround(st, ground))).unwrap().into();
        cx.run_until_parked();
        let img = cx.capture_screenshot(handle).expect("headless render");
        cx.update_window(handle, |_, window, _| window.remove_window()).ok();
        cx.run_until_parked();
        img
    };
    let own_dark = "<meta name=\"color-scheme\" content=\"light dark\"><style>@media (prefers-color-scheme:dark){body{color:#e6e6e6}}</style>";
    let words = "<p style=\"font-size:20px\">Your order is on its way</p>";
    for (name, dark, head, inside, ground) in [
        ("words, light", false, "", format!("<div style=\"color:#d9480f\">{words}</div>"), 0xffffff),
        ("rounded box, light", false, "", "<div style=\"background:#ffd43b;border-radius:18px;height:36px\"></div>".to_string(), 0xffffff),
        ("words, dark colours of its own", true, own_dark, words.to_string(), 0x1c1c1e),
    ] {
        let through = picture(&format!("{head}<body>{inside}"), dark, ground);
        let itself = picture(&format!("{head}<body style=\"background:#{ground:06x}\">{inside}"), dark, ground);
        let bare = through.get_pixel(0, 0);
        let drawn = itself.pixels().filter(|p| *p != bare).count();
        assert!(drawn > 1_000, "{name}: drawn: {drawn} pixels");
        let off = through.pixels().zip(itself.pixels()).flat_map(|(a, b)| (0..3).map(|c| a[c].abs_diff(b[c]))).max().unwrap();
        assert!(off <= 2, "{name}: an edge is off by {off}");
    }
}

/// The sheet that shows an HTML or SVG attachment, light and dark, offscreen
/// for the PR (made-up files only): a page, a drawing, one that can't be shown.
#[test]
fn shots_attachment_sheet() {
    use fini_app::attachments as att;
    let page = "<html><body style='font-family:Helvetica;margin:24px'><h1 style='color:#0b5394'>Harbour Kayaks</h1><p>Invoice 1042, 12 December 2026. Thank you for your order.</p><img src='https://example.com/logo.png'><table width='100%' cellpadding='10' style='border-collapse:collapse'><tr style='background:#e8eef7'><th align='left'>Item</th><th align='right'>Amount</th></tr><tr><td>Two-seat kayak, one week</td><td align='right'>$420.00</td></tr><tr><td>Life jackets</td><td align='right'>$36.00</td></tr></table><p><a href='https://example.com/'>View this invoice online</a></p></body></html>";
    let drawing = "<svg xmlns='http://www.w3.org/2000/svg' width='420' height='260'><rect width='420' height='260' rx='16' fill='#e8eef7'/><circle cx='120' cy='130' r='70' fill='#0b5394'/><path d='M230 190 L300 70 L370 190 Z' fill='#f2a33a'/></svg>";
    for dark in [false, true] {
        for (state, file, body) in [("page", "invoice-1042.html", page), ("drawing", "logo.svg", drawing), ("cannot", "broken.svg", "not a drawing")] {
            let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
            let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
                Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
            });
            let shared = fini_app::design_capture::shared("invite", dark);
            let s2 = shared.clone();
            cx.update(|cx| fini_app::app::init(cx, s2));
            fini_app::design_capture::prepare_reader("invite");
            let mut model = fini_app::design_capture::scene_model(shared.clone(), "invite");
            let thread = model.focused_thread().unwrap();
            let raw = format!("From: a@client.example\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\nContent-Type: application/octet-stream; name=\"{file}\"\r\nContent-Disposition: attachment; filename=\"{file}\"\r\n\r\n{body}\r\n--m--\r\n");
            let (record, bytes) = att::meta::from_raw(&"client".into(), &fini_core::ids::MessageId::new("m"), &thread, "", 0, raw.as_bytes()).remove(0);
            let sheet = att::sheet::Sheet::new(record, thread, bytes, crate::drawing::program().into());
            att::area(&mut model, |a, _| a.sheet = Some(std::rc::Rc::new(std::cell::RefCell::new(sheet))));
            let handle = cx.open_window(size(px(1440.), px(900.)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap();
            for _ in 0..4 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, _| window.refresh()).unwrap();
            }
            cx.run_until_parked();
            let img = cx.capture_screenshot(handle.into()).expect("headless render");
            cx.update_window(handle.into(), |_, window, _| window.remove_window()).ok();
            cx.run_until_parked();
            fini_app::integration::runtime::uninstall();
            let out = root().join("target/design-diff/shots");
            std::fs::create_dir_all(&out).unwrap();
            img.save(out.join(format!("attachment-sheet-{state}-{}.png", if dark { "dark" } else { "light" }))).unwrap();
        }
    }
}

/// How GPUI shortens a file's name on its chip, in the app's own font: the
/// ending stays, and no letter or emoji is cut in two.
#[test]
fn a_long_file_name_is_shortened_in_the_middle_and_keeps_its_ending() {
    use gpui::{font, TextRun, TruncateFrom};
    let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
        Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
    });
    let shared = fini_app::design_capture::shared("inbox", false);
    cx.update(|cx| {
        fini_app::app::init(cx, shared);
        let mut w = cx.text_system().line_wrapper(font("Inter"), px(12.));
        let mut short = |name: &str, wide: f32| {
            let run = TextRun { len: name.len(), font: font("Inter"), color: gpui::black(), background_color: None, underline: None, strikethrough: None };
            w.truncate_line(name.to_string().into(), px(wide), "…", &[run], TruncateFrom::Middle).0.to_string()
        };
        let (family, accent) = ("👨‍👩‍👧‍👦", "e\u{301}");
        for (name, ending) in [
            ("statement_of_work_".repeat(9) + "final.pdf", ".pdf"),
            ("W".repeat(120) + ".xlsx", ".xlsx"),
            ("見積書".repeat(40) + ".pdf", ".pdf"),
            (family.repeat(40) + ".png", ".png"),
            (accent.repeat(150) + ".txt", ".txt"),
            ("no ending ".repeat(20), ""),
            (format!("a.{}", "x".repeat(200)), "xxx"),
        ] {
            for wide in [120., 200., 380.] {
                let s = short(&name, wide);
                let (front, back) = s.split_once('…').unwrap_or_else(|| panic!("{wide}: not shortened: {s}"));
                assert!(!front.is_empty() && name.starts_with(front) && name.ends_with(back) && s.ends_with(ending), "{wide}: {s}");
                for whole in [family, accent] {
                    if name.starts_with(whole) {
                        assert_eq!(front.replace(whole, ""), "", "{wide}: only whole ones: {s}");
                        assert_eq!(back.replace(whole, ""), ending, "{wide}: only whole ones: {s}");
                    }
                }
            }
        }
        assert_eq!(short("agenda.pdf", 200.), "agenda.pdf", "one that fits stays as it is");
    });
}

/// Long file names on the chips of the reader and of compose, and the whole
/// name while the mouse is over one, offscreen for the PR (made-up names).
#[test]
fn shots_long_file_names() {
    let names = ["Statement_of_work_with_every_page_and_appendix_signed_by_both_sides_December_2026_final_version_3.pdf", "Minutes of the meeting with all the notes, the open questions and the list of who was there.docx", "plan.pdf", "budget.xlsx"];
    let _g = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    for (scene, dark) in [("reader", false), ("reader", true), ("narrow", false), ("narrow", true), ("low", false), ("compose", false), ("compose", true)] {
        let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
            Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
        });
        let compose = scene == "compose";
        let shared = fini_app::design_capture::shared(if compose { "compose" } else { "invite" }, dark);
        let s2 = shared.clone();
        cx.update(|cx| fini_app::app::init(cx, s2));
        let (model, wide, high) = if compose {
            let model = fini_app::design_capture::compose_window(&shared);
            let eng = fini_app::compose::engine(&shared);
            let id = *eng.borrow().hosts.values().next().expect("a composer");
            let mut e = eng.borrow_mut();
            let files = &mut e.get_mut(id).unwrap().attachments;
            for n in names {
                let mut f = files[0].clone();
                f.name = n.into();
                files.push(f);
            }
            files.remove(0);
            (model, 600., 721.)
        } else {
            fini_app::design_capture::prepare_reader("invite");
            let mut model = fini_app::design_capture::scene_model(shared.clone(), "invite");
            model.stacked_open = true;
            let thread = model.focused_thread().unwrap();
            let id = shared.borrow().mailbox.thread_messages(&thread)[0].id.clone();
            let parts: String = names.iter().map(|n| format!("--m\r\nContent-Type: application/octet-stream; name=\"{n}\"\r\nContent-Disposition: attachment; filename=\"{n}\"\r\n\r\nx\r\n")).collect();
            let mut src = fini_app::reader::source::MemorySource::default();
            src.insert(id, format!("From: Sam <sam@client.example>\r\nTo: {}\r\nSubject: Files\r\nMessage-ID: <f@client.example>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\nContent-Type: text/plain\r\n\r\nHello, here are the files.\r\n{parts}--m--\r\n", (0..40).map(|n| format!("person{n}@client.example")).collect::<Vec<_>>().join(", ")).into_bytes());
            fini_app::reader::configure(|s| s.source = Box::new(src));
            if scene == "narrow" { (model, 520., 700.) } else if scene == "low" { (model, 520., 310.) } else { (model, 1440., 900.) }
        };
        let handle = cx.open_window(size(px(wide), px(high)), move |window, cx| cx.new(|cx| MainView::new(model, None, window, cx))).unwrap();
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, _| window.refresh()).unwrap();
        }
        cx.run_until_parked();
        let out = root().join("target/design-diff/shots");
        std::fs::create_dir_all(&out).unwrap();
        cx.capture_screenshot(handle.into()).expect("headless render").save(out.join(format!("long-names-{scene}-{dark}.png"))).unwrap();
        let points: &[(&str, f32, f32)] = match scene {
            "reader" => &[("chip", 900., 253.), ("chip-right", 1395., 253.), ("sender", 1012., 156.), ("account", 893., 83.), ("stripe", 234., 345.), ("stripe-low", 234., 750.)],
            "compose" => &[("chip", 60., 460.), ("chip-right", 540., 460.)],
            _ => &[("chip", 60., 253.), ("chip-right", 470., 253.), ("sender", 150., 155.), ("account", 70., 83.)],
        };
        for (what, x, y) in points {
            for at in [gpui::point(px(wide - 2.), px(2.)), gpui::point(px(*x), px(*y))] {
                cx.update_window(handle.into(), |_, window, cx| window.dispatch_event(gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent { position: at, pressed_button: None, modifiers: Default::default() }), cx)).unwrap();
                cx.advance_clock(std::time::Duration::from_millis(600));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, _| window.refresh()).unwrap();
                cx.run_until_parked();
            }
            cx.capture_screenshot(handle.into()).expect("headless render").save(out.join(format!("tooltip-{scene}-{dark}-{what}.png"))).unwrap();
        }
        cx.update_window(handle.into(), |_, window, _| window.remove_window()).ok();
        cx.run_until_parked();
        fini_app::integration::runtime::uninstall();
    }
}

/// The numbers at the end of the sidebar's rows, top to bottom, cut from the
/// picture: each is the block of lines with ink in the numbers' column.
fn sidebar_numbers(img: &RgbaImage) -> Vec<RgbaImage> {
    let (x, width) = (2 * 182, 2 * 24);
    let ground = img.get_pixel(x, 2 * 60)[0];
    // Text, not the light ground of the selected row.
    let inked = |y: u32| (x..x + width).any(|x| img.get_pixel(x, y)[0].abs_diff(ground) > 40);
    let (mut out, mut from) = (vec![], None);
    for y in 2 * 100..img.height() - 2 * 60 {
        match (inked(y), from) {
            (true, None) => from = Some(y),
            (false, Some(top)) => {
                out.push(imageops::crop_imm(img, x, top, width, y - top).to_image());
                from = None;
            }
            _ => {}
        }
    }
    out
}

/// REQ-TRI-28: with one account, "All accounts" and the account draw the
/// same number.
#[test]
fn pixels_all_accounts_and_the_only_account_draw_the_same_number() {
    let _one = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
        Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
    });
    let shared = crate::shell::one_account_some_read();
    let s2 = shared.clone();
    cx.update(|cx| fini_app::app::init(cx, s2));
    let kind = fini_app::state::layout::WindowKind::Viewer;
    let handle: gpui::AnyWindowHandle = cx
        .open_window(size(px(1300.), px(800.)), move |window, cx| {
            cx.new(|cx| MainView::new(fini_app::views::main::model::WindowModel::new(shared, kind), None, window, cx))
        })
        .unwrap()
        .into();
    cx.run_until_parked();
    let img = cx.capture_screenshot(handle).expect("headless render");
    cx.update_window(handle, |_, window, _| window.remove_window()).ok();
    cx.run_until_parked();
    fini_app::integration::runtime::uninstall();
    let numbers = sidebar_numbers(&img);
    let out = root().join("target/design-diff");
    std::fs::create_dir_all(&out).unwrap();
    img.save(out.join("all-accounts.png")).unwrap();
    // Other, its Notifications, All accounts and the account; no other row
    // has unread mail.
    assert_eq!(numbers.len(), 4, "numbers drawn in the sidebar");
    assert!(numbers[2] == numbers[3], "All accounts draws another number than the only account");
}

/// The main window in full screen with a new message as a card, after `then`.
fn card(then: impl FnOnce(&mut fini_app::views::main::model::WindowModel) + 'static) -> RgbaImage {
    let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
        Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
    });
    let shared = fini_app::design_capture::shared("reading", false);
    let s2 = shared.clone();
    cx.update(|cx| fini_app::app::init(cx, s2));
    fini_app::design_capture::prepare_reader("reading");
    let w = cx.open_window(size(px(1440.), px(944.)), move |window, cx| {
        let mut m = fini_app::design_capture::scene_model(shared, "reading");
        m.full_screen = true;
        m.run("fini.compose");
        assert_eq!(m.compose.as_ref().unwrap().placement, fini_app::views::main::model::Placement::Card);
        then(&mut m);
        cx.new(|cx| MainView::new(m, None, window, cx))
    });
    let handle: gpui::AnyWindowHandle = w.unwrap().into();
    cx.run_until_parked();
    let img = cx.capture_screenshot(handle).expect("headless render");
    cx.update_window(handle, |_, window, _| window.remove_window()).ok();
    cx.run_until_parked();
    fini_app::integration::runtime::uninstall();
    img
}

/// Each question, and the palette, is drawn over a message shown as a card (D265): the
/// card does not look as it does alone.
#[test]
fn pixels_a_question_is_drawn_over_the_card() {
    use fini_app::views::main::model::Dialog;
    let _one = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let plain = card(|_| {});
    let send = Dialog::SendAnyway { question: "Reply anyway?".into(), composer: fini_app::compose::composer::ComposerId(1), done: false };
    let all = Dialog::MarkAllDone { critical: vec![], others: vec![], include_critical: false };
    let over = [card(move |m| m.dialog = Some(send)), card(move |m| m.dialog = Some(all)), card(|m| drop(m.run("fini.palette")))];
    for (i, img) in over.iter().enumerate() {
        // Points inside the card, which is 720 by 560 pt in the middle of the window.
        let points = (370..1070).step_by(10).flat_map(|x| (200..740).step_by(10).map(move |y| (x * 2, y * 2)));
        let differs = points.filter(|(x, y)| img.get_pixel(*x, *y) != plain.get_pixel(*x, *y)).count();
        assert!(differs > 1000, "question {i}: {differs} of 3780 points of the card differ");
    }
}
