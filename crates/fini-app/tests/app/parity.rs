//! The design-parity gate, structural half (docs/design/PARITY.md).
//!
//! For every manifest in docs/design/parity/frames (generated from the .pen
//! frames by scripts/parity-manifest.py) the frame's scene is built through
//! the offline provider — the design's mail synced by the real hub, sync,
//! rules, triage and mirror, as a person's mail is — rendered at the frame's
//! size, and every manifest node is checked:
//!
//! - its debug selector is drawn (a missing selector fails);
//! - its edges are within ±2 pt of the design's (the node's `check` edges:
//!   x, y, w, h, b for the bottom edge and r for the right edge);
//! - a text node's size, weight and colour are the design's, read back from
//!   the element's own style by `views::probe`.
//!
//! A divergence that waits on a product decision is listed, with its reason,
//! in docs/design/parity/waivers.json; that file is flagged for review in
//! the PR template. A waived node that now matches fails too: drop its waiver.
//!
//! Text is shaped by Core Text (see `real_text`), so text widths are real.
//! A text node's width is still checked only when its map asks, because
//! Pencil's text boxes are often wider than their text. The pixel half is
//! tests/app/pixels.rs.

use gpui::{px, size, TestAppContext, VisualTestContext};
use fini_app::app;
use fini_app::views::main::MainView;
use fini_app::views::probe;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Tolerance in points for every edge.
const TOL: f32 = 2.0;

fn design_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/design/parity")
}

fn manifest(frame: &str) -> Value {
    let p = design_dir().join("frames").join(format!("{frame}.json"));
    serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).unwrap()
}

/// `{frame: {"node name" or "node name | aspect": reason}}`.
fn waivers() -> BTreeMap<String, BTreeMap<String, String>> {
    let p = design_dir().join("waivers.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    v.as_object()
        .unwrap()
        .iter()
        .filter(|(k, _)| !k.starts_with('_'))
        .map(|(f, nodes)| (f.clone(), nodes.as_object().unwrap().iter().map(|(n, r)| (n.clone(), r.as_str().unwrap_or_default().to_string())).collect()))
        .collect()
}

fn sel(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

/// One node's divergences, or empty when it matches.
fn check_node(vcx: &mut VisualTestContext, n: &Value) -> Vec<String> {
    let name = n["name"].as_str().unwrap();
    let selector = n["selector"].as_str().unwrap();
    let d: Vec<f32> = n["bounds"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
    let mask = n["check"].as_str().unwrap_or("xywh");
    let mut out = vec![];
    let Some(b) = vcx.debug_bounds(sel(selector)) else {
        return vec![format!("{name}: selector `{selector}` not drawn")];
    };
    let a = [f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)];
    let dims = [('x', d[0], a[0]), ('y', d[1], a[1]), ('w', d[2], a[2]), ('h', d[3], a[3]), ('b', d[1] + d[3], a[1] + a[3]), ('r', d[0] + d[2], a[0] + a[2])];
    let off: Vec<String> = dims.iter().filter(|(k, x, y)| mask.contains(*k) && (x - y).abs() > TOL).map(|(k, x, y)| format!("{k} {x:.0}→{y:.0}")).collect();
    if !off.is_empty() {
        out.push(format!("{name} ({selector}): bounds {}", off.join(", ")));
    }
    if let Some(t) = n.get("text").filter(|t| t.is_object()) {
        let checks = n["check_text"].as_str().unwrap_or("size,weight,colour");
        match probe::text_style(selector) {
            None => out.push(format!("{name} ({selector}): no text style probed (put `.probe(\"{selector}\")` on the styled text element)")),
            Some(p) => {
                let size = t["size"].as_f64().map(|v| v as f32);
                if checks.contains("size") && size.is_some() && p.size.map(|s| (s - size.unwrap()).abs() > 0.05).unwrap_or(true) {
                    out.push(format!("{name} ({selector}): size {:?}→{:?}", size.unwrap(), p.size));
                }
                let weight = t["weight"].as_f64().map(|v| v as f32);
                if checks.contains("weight") && weight.is_some() && p.weight.map(|w| (w - weight.unwrap()).abs() > 0.5).unwrap_or(true) {
                    out.push(format!("{name} ({selector}): weight {}→{:?}", weight.unwrap(), p.weight));
                }
                if let (true, Some(c)) = (checks.contains("colour"), t["colour"].as_str()) {
                    if p.colour.as_deref() != Some(c) {
                        out.push(format!("{name} ({selector}): colour ${} {c}→{:?}", t["colour_token"].as_str().unwrap_or("?"), p.colour));
                    }
                }
            }
        }
    }
    out
}

/// Build the frame's scene through the offline provider, render it at the
/// frame's size and check every manifest node.
fn run(cx: &mut TestAppContext, frame: &str) {
    let m = manifest(frame);
    let scene = m["scene"].as_str().unwrap();
    let dark = m["appearance"] == "dark";
    let w = m["size"][0].as_f64().unwrap() as f32;
    let h = m["size"][1].as_f64().unwrap() as f32;
    let shared = fini_app::design_capture::shared(scene, dark);
    probe::clear();
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let mut vcx = match m["window"].as_str().unwrap_or("main") {
        "settings" => {
            let dir = crate::scratch::dir().join(format!("fini-parity-{frame}-{}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            shared.borrow().settings.save(&dir).unwrap();
            cx.update(|cx| fini_app::views::settings::init_in(cx, dir.clone(), dir.join("keymap.json")));
            cx.update(fini_app::views::settings::open);
            cx.run_until_parked();
            let handle = cx.update(|cx| fini_app::views::settings::window(cx)).expect("settings window");
            if scene == "settings-calendar" {
                // The frame draws the lead-time menu open.
                handle.update(cx, |v, _, cx| { v.open_popup = Some("calendar.reminders.lead_minutes".into()); cx.notify() }).unwrap();
            }
            VisualTestContext::from_window(handle.into(), cx)
        }
        "invites" => {
            let handle = cx.add_window(move |_, _| fini_app::design_capture::InviteBoard::new(dark));
            VisualTestContext::from_window(handle.into(), cx)
        }
        "calendar-states" => {
            let s3 = shared.clone();
            let handle = cx.add_window(move |window, cx| fini_app::design_capture::CalendarBoard::new(&s3, window, cx));
            VisualTestContext::from_window(handle.into(), cx)
        }
        "calendar-week-month" => {
            let s3 = shared.clone();
            let handle = cx.add_window(move |window, cx| fini_app::design_capture::WeekMonthBoard::new(&s3, window, cx));
            VisualTestContext::from_window(handle.into(), cx)
        }
        "compose" => {
            let s3 = shared.clone();
            let handle = cx.add_window(move |window, cx| MainView::new(fini_app::design_capture::compose_window(&s3), None, window, cx));
            VisualTestContext::from_window(handle.into(), cx)
        }
        _ => {
            fini_app::design_capture::prepare_reader(scene);
            let s3 = shared.clone();
            let scene = scene.to_string();
            let handle = cx.add_window(move |window, cx| MainView::new(fini_app::design_capture::scene_model(s3, &scene), None, window, cx));
            VisualTestContext::from_window(handle.into(), cx)
        }
    };
    vcx.simulate_resize(size(px(w), px(h)));
    vcx.run_until_parked();
    fini_app::design_capture::show_metadata();
    vcx.update(|w, _| w.refresh());
    vcx.run_until_parked();

    let waived = waivers().remove(frame).unwrap_or_default();
    let mut failures = vec![];
    let mut waived_hits = vec![];
    let mut seen = BTreeSet::new();
    let mut used: Vec<Vec<String>> = vec![];
    println!("PARITY frame={frame} nodes={}", m["nodes"].as_array().unwrap().len());
    for n in m["nodes"].as_array().unwrap() {
        let name = n["name"].as_str().unwrap().to_string();
        let found = check_node(&mut vcx, n);
        // A waiver names a node ("Inbox Label") or one aspect of it
        // ("Inbox Label | colour"): bounds, size, weight, colour or drawn.
        let keys: Vec<(&String, &String, Option<&str>)> = waived
            .iter()
            .filter_map(|(k, r)| match k.split_once(" | ") {
                Some((node, aspect)) if node == name => Some((k, r, Some(aspect))),
                None if *k == name => Some((k, r, None)),
                _ => None,
            })
            .collect();
        let covers = |line: &str, aspect: Option<&str>| match aspect {
            None => true,
            Some("drawn") => line.contains("not drawn") || line.contains("no text style probed"),
            Some(a) => line.contains(&format!("): {a} ")),
        };
        for line in found {
            used.push(keys.iter().filter(|(_, _, a)| covers(&line, *a)).map(|(k, _, _)| (*k).clone()).collect::<Vec<_>>());
            // An aspect waiver ("Node | colour") wins over a whole-node one.
            match keys.iter().filter(|(_, _, a)| a.is_some()).chain(keys.iter().filter(|(_, _, a)| a.is_none())).find(|(_, _, a)| covers(&line, *a)) {
                Some((_, reason, _)) => waived_hits.push(format!("{line} [waived: {reason}]")),
                None => failures.push(line),
            }
        }
        for (k, _, _) in &keys {
            seen.insert((*k).clone());
        }
    }
    let used: BTreeSet<String> = used.into_iter().flatten().collect();
    for k in waived.keys().filter(|k| seen.contains(*k) && !used.contains(*k)) {
        failures.push(format!("{k}: matches the design now; remove its waiver from docs/design/parity/waivers.json"));
    }
    for name in waived.keys().filter(|k| !seen.contains(*k)) {
        failures.push(format!("waiver for `{name}` names no node of {frame}"));
    }
    for line in &waived_hits {
        println!("  WAIVED {line}");
    }
    for line in &failures {
        println!("  DIVERGES {line}");
    }
    println!("PARITY-RESULT frame={frame} diverges={} waived={}", failures.len(), waived_hits.len());
    fini_app::integration::runtime::uninstall();
    assert!(failures.is_empty(), "{frame}: {} node(s) off the design (run with --nocapture for the table):\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn parity_window_unified_inbox_light() {
    real_text("window-unified-inbox-light");
}

#[test]
fn parity_window_unified_inbox_dark() {
    real_text("window-unified-inbox-dark");
}

#[test]
fn parity_window_thread_reading_light() {
    real_text("window-thread-reading-light");
}

#[test]
fn parity_window_thread_reading_dark() {
    real_text("window-thread-reading-dark");
}

#[test]
fn parity_compose_new_message_light() {
    real_text("compose-new-message-light");
}

#[test]
fn parity_compose_new_message_dark() {
    real_text("compose-new-message-dark");
}

#[test]
fn parity_compose_reply_inline() {
    real_text("compose-reply-inline");
}

#[test]
fn parity_settings_accounts() {
    real_text("settings-accounts");
}

#[test]
fn parity_reader_invite_cards_light() {
    real_text("reader-invite-cards-light");
}

#[test]
fn parity_reader_invite_cards_dark() {
    real_text("reader-invite-cards-dark");
}

#[test]
fn parity_calendar_consent_light() {
    real_text("calendar-consent-light");
}

#[test]
fn parity_calendar_consent_dark() {
    real_text("calendar-consent-dark");
}


#[test]
fn parity_settings_calendar_light() {
    real_text("settings-calendar-light");
}


#[test]
fn parity_settings_calendar_dark() {
    real_text("settings-calendar-dark");
}

#[test]
fn parity_calendar_event_detail_light() {
    real_text("calendar-event-detail-light");
}

#[test]
fn parity_calendar_event_detail_dark() {
    real_text("calendar-event-detail-dark");
}

#[test]
fn parity_calendar_agenda_light() {
    real_text("calendar-agenda-light");
}

#[test]
fn parity_calendar_agenda_dark() {
    real_text("calendar-agenda-dark");
}

#[test]
fn parity_calendar_week_light() {
    real_text("calendar-week-light");
}

#[test]
fn parity_calendar_week_dark() {
    real_text("calendar-week-dark");
}

#[test]
fn parity_calendar_month_light() {
    real_text("calendar-month-light");
}

#[test]
fn parity_calendar_month_dark() {
    real_text("calendar-month-dark");
}

#[test]
fn parity_calendar_week_month_states_light() {
    real_text("calendar-week-month-states-light");
}

#[test]
fn parity_calendar_week_month_states_dark() {
    real_text("calendar-week-month-states-dark");
}

#[test]
fn parity_calendar_event_from_week_light() {
    real_text("calendar-event-from-week-light");
}

#[test]
fn parity_calendar_event_from_week_dark() {
    real_text("calendar-event-from-week-dark");
}

#[test]
fn parity_calendar_agenda_past_day_light() {
    real_text("calendar-agenda-past-day-light");
}

#[test]
fn parity_calendar_agenda_past_day_dark() {
    real_text("calendar-agenda-past-day-dark");
}

#[test]
fn parity_calendar_states_light() {
    real_text("calendar-states-light");
}

#[test]
fn parity_calendar_states_dark() {
    real_text("calendar-states-dark");
}

/// Lays the frame out with the macOS text system, so every text run has
/// Inter's real advances. GPUI's test platform measures glyphs with a no-op
/// system, which would put everything after a word in the wrong place.
fn real_text(frame: &str) {
    let text = std::sync::Arc::new(gpui_platform_apple::AppleTextSystem::new());
    let mut cx = TestAppContext::build_with_text_system(gpui::TestDispatcher::new(0), None, text);
    run(&mut cx, frame);
    cx.quit();
}

/// Every manifest has a test above, so a frame added to the gate is checked.
#[test]
fn parity_every_manifest_has_a_test() {
    let src = include_str!("parity.rs");
    for e in std::fs::read_dir(design_dir().join("frames")).unwrap() {
        let name = e.unwrap().file_name().to_string_lossy().trim_end_matches(".json").to_string();
        let test = format!("fn parity_{}(", name.replace('-', "_"));
        assert!(src.contains(&test), "docs/design/parity/frames/{name}.json has no `{test}` in tests/app/parity.rs");
    }
}
