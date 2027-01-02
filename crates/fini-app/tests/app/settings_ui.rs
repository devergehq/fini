//! The Settings window through GPUI's TestAppContext (SET, PRV-26/27, AGT-25):
//! clicks, typing and drags on the drawn window, checked against the model,
//! `settings.json` and the main window.

use gpui::{px, Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowHandle};
use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::settings::schema::Pane;
use fini_app::state::fixture;
use fini_app::state::layout::WindowKind;
use fini_app::theme::{Density, ThemeMode};
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_app::views::settings::{self as sv, SettingsView};
use fini_core::{AccountId, Address, Label, MailClass, Message, MessageId, Ownership, ProviderKind, ThreadId};
use fini_rules::{MailItem, Pipeline};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

fn sel(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

struct Harness {
    shared: SharedRef,
    dir: PathBuf,
}

fn setup(cx: &mut TestAppContext, name: &str, prep: impl FnOnce(&mut fini_app::settings::Settings)) -> Harness {
    let dir = crate::scratch::dir().join(format!("fini-settings-ui-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(fixture::demo(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    prep(&mut shared.borrow_mut().settings);
    let s2 = shared.clone();
    let d2 = dir.clone();
    cx.update(|cx| {
        app::init(cx, s2);
        sv::init_in(cx, d2.clone(), d2.join("keymap.json"));
    });
    Harness { shared, dir }
}

fn open(cx: &mut TestAppContext) -> (WindowHandle<SettingsView>, VisualTestContext) {
    cx.update(sv::open);
    cx.run_until_parked();
    let h = cx.update(|cx| sv::window(cx)).expect("settings window");
    let mut vcx = VisualTestContext::from_window(h.into(), cx);
    // Tall enough that no row is below the fold (the body scrolls in the app).
    vcx.simulate_resize(gpui::size(px(sv::WIDTH), px(2400.)));
    vcx.run_until_parked();
    (h, vcx)
}

fn click(vcx: &mut VisualTestContext, selector: &str) {
    let b = vcx.debug_bounds(sel(selector.to_string())).unwrap_or_else(|| panic!("{selector} drawn"));
    vcx.simulate_click(b.center(), Modifiers::none());
    vcx.run_until_parked();
}

fn has(vcx: &mut VisualTestContext, selector: &str) -> bool {
    vcx.debug_bounds(sel(selector.to_string())).is_some()
}

fn pane(vcx: &mut VisualTestContext, p: Pane) {
    click(vcx, &format!("pane-{}", p.id()));
}

fn file(h: &Harness) -> Value {
    serde_json::from_str(&std::fs::read_to_string(h.dir.join("settings.json")).unwrap()).unwrap()
}

#[gpui::test]
fn set_01_cmd_comma_twice_shows_one_900pt_window_with_eleven_panes(cx: &mut TestAppContext) {
    let _h = setup(cx, "set01", |_| {});
    cx.update(sv::open);
    cx.update(sv::open); // the second ⌘, before the first window is up
    cx.run_until_parked();
    cx.update(sv::open); // and once it is
    cx.run_until_parked();
    let n = cx.update(|cx| cx.windows().into_iter().filter(|w| w.downcast::<SettingsView>().is_some()).count());
    assert_eq!(n, 1, "one Settings window");
    let handle = cx.update(|cx| sv::window(cx)).unwrap();
    let w = cx.update(|cx| handle.update(cx, |_, window, _| window.bounds().size.width)).unwrap();
    assert_eq!(w, px(sv::WIDTH), "opened 900 pt wide");
    let (_h, mut vcx) = open(cx);
    let xs: Vec<f32> = Pane::ALL.iter().map(|p| f32::from(vcx.debug_bounds(sel(format!("pane-{}", p.id()))).unwrap().origin.x)).collect();
    assert!(xs.windows(2).all(|w| w[0] < w[1]), "toolbar order: {xs:?}");
    assert_eq!(xs.len(), 11);
}

#[gpui::test]
fn set_02_density_compact_redraws_main_window_and_writes_file(cx: &mut TestAppContext) {
    let h = setup(cx, "set02", |_| {});
    let s3 = h.shared.clone();
    let (_main, _mcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Appearance);
    click(&mut vcx, "opt-appearance.density-0");
    assert_eq!(h.shared.borrow().theme().density, Density::Compact, "open windows read Compact on their next frame");
    assert_eq!(file(&h)["appearance"]["density"], json!("compact"));
}

#[gpui::test]
fn set_03_every_pane_draws_its_defaults(cx: &mut TestAppContext) {
    let _h = setup(cx, "set03", |_| {});
    let (_sh, mut vcx) = open(cx);
    for p in Pane::ALL {
        pane(&mut vcx, p);
        assert!(has(&mut vcx, "settings-body"), "{p:?}");
        let first = fini_app::settings::schema::controls(p).next().unwrap();
        let probe = if p == Pane::Accounts { "accounts-list".to_string() } else { first.row_id() };
        assert!(has(&mut vcx, &probe), "{p:?} draws {probe}");
        assert_eq!(sv::window_height(p) > 100.0, true);
    }
    pane(&mut vcx, Pane::SignaturesCompose);
    assert!(has(&mut vcx, "set-row-compose.undo_send_secs"));
    pane(&mut vcx, Pane::AgentsMcp);
    assert!(has(&mut vcx, "ctl-mcp.enabled"));
}

#[gpui::test]
fn set_04_live_edit_applies_and_invalid_file_shows_banner(cx: &mut TestAppContext) {
    let h = setup(cx, "set04", |_| {});
    let (_sh, mut vcx) = open(cx);
    let path = h.dir.join("settings.json");
    let mut v: Value = serde_json::to_value(&h.shared.borrow().settings).unwrap();
    v["appearance"]["theme"] = json!("dark");
    std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    assert_eq!(h.shared.borrow().settings.theme, ThemeMode::Dark, "applied within 1 s");
    let bad = "{\n  \"appearance\": {\n    \"theme\": \"light\",\n    \"density\": \"compact\"\n  },\n  \"general\": {\n    \"open_at_login\": false\n  },\n  \"inbox\": {\n    \"undo_depth\": 60\n  },\n}\n";
    std::fs::write(&path, bad).unwrap();
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    vcx.run_until_parked();
    assert!(has(&mut vcx, "settings-banner"), "banner drawn");
    let banner = cx.update(|cx| cx.global::<sv::SettingsGlobal>().store.borrow().banner.clone()).unwrap();
    assert!(banner.starts_with("settings.json line 12:"), "{banner}");
    assert_eq!(h.shared.borrow().settings.theme, ThemeMode::Dark);
}

#[gpui::test]
fn set_05_typing_undo_filters_all_panes_and_highlights(cx: &mut TestAppContext) {
    let _h = setup(cx, "set05", |_| {});
    let (_sh, mut vcx) = open(cx);
    vcx.simulate_input("undo");
    vcx.run_until_parked();
    assert!(has(&mut vcx, "search-pane-inbox"));
    assert!(has(&mut vcx, "search-pane-compose"));
    assert!(!has(&mut vcx, "search-pane-general"));
    assert!(has(&mut vcx, "set-row-inbox.undo_depth"));
    assert!(has(&mut vcx, "set-row-inbox.undo_toast_secs"));
    assert!(has(&mut vcx, "set-row-compose.undo_send_secs"));
    assert!(has(&mut vcx, "search-highlight"));
}

#[gpui::test]
fn set_06_restore_defaults_in_appearance_keeps_undo_send(cx: &mut TestAppContext) {
    let h = setup(cx, "set06", |_| {});
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Appearance);
    click(&mut vcx, "opt-appearance.density-0");
    pane(&mut vcx, Pane::SignaturesCompose);
    click(&mut vcx, "ctl-compose.undo_send_secs");
    click(&mut vcx, "opt-compose.undo_send_secs-4");
    assert_eq!(h.shared.borrow().settings.compose.undo_send_secs, 30);
    pane(&mut vcx, Pane::Appearance);
    click(&mut vcx, "restore-defaults");
    assert_eq!(h.shared.borrow().settings.density, Density::Comfortable);
    assert_eq!(h.shared.borrow().settings.compose.undo_send_secs, 30);
}

fn accounts(s: &mut fini_app::settings::Settings) {
    s.add_account("a", ProviderKind::Gmail, "pat@example.com", "Pat", Ownership::Mine);
    s.add_account("b", ProviderKind::Gmail, "b@b.example", "B", Ownership::Mine);
    s.add_account("i", ProviderKind::Imap, "pat@imap.example", "IMAP", Ownership::Mine);
    let list = vec![
        fini_provider::model::SendAsAlias { email: "pat@example.com".into(), display_name: None, reply_to: None, signature_html: None, is_primary: true, is_default: true, verified: true },
        fini_provider::model::SendAsAlias { email: "alias@example.com".into(), display_name: None, reply_to: None, signature_html: None, is_primary: false, is_default: false, verified: true },
    ];
    s.apply_send_as("a", &list);
}

#[gpui::test]
fn set_07_accounts_pane_send_as_orchid_and_imap_alias(cx: &mut TestAppContext) {
    let h = setup(cx, "set07", accounts);
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    assert!(has(&mut vcx, "send-as-0") && has(&mut vcx, "send-as-1"), "both Gmail addresses listed");
    click(&mut vcx, "swatch-Mauve");
    let orchid = fini_app::theme::tokens::ACCOUNT_COLORS.iter().position(|c| c.name == "Mauve").unwrap() as u8 + 1;
    assert_eq!(h.shared.borrow().settings.account("a").unwrap().color, orchid);
    assert_eq!(file(&h)["accounts"][0]["color"], json!(orchid));
    // IMAP: add an alias by hand, then it is a From choice.
    click(&mut vcx, "account-row-i");
    click(&mut vcx, "field-NewAlias--i--");
    vcx.simulate_input("billing@imap.example");
    vcx.simulate_keystrokes("enter");
    assert!(h.shared.borrow().settings.account("i").unwrap().from_addresses().contains(&"billing@imap.example".to_string()));
    // Default From is drawn (settings-accounts frame) but greyed: nothing reads it yet.
    assert!(has(&mut vcx, "ctl-from") && has(&mut vcx, "greyed-set-row-default-from-address"));
}

/// How a text field of Settings is left without Enter or Escape (D269).
mod leaving_a_field {
    use super::*;

    const DESCRIPTION: &str = "field-AccountName--a--";

    fn typed(vcx: &mut VisualTestContext, field: &str, text: &str) {
        click(vcx, field);
        vcx.simulate_keystrokes("cmd-backspace");
        vcx.simulate_input(text);
    }

    fn name(h: &Harness) -> String {
        h.shared.borrow().settings.account("a").unwrap().name.clone()
    }

    #[gpui::test]
    fn set_02_a_click_elsewhere_saves_it_and_does_its_own_work(cx: &mut TestAppContext) {
        let h = setup(cx, "leave-click", accounts);
        let (sh, mut vcx) = open(cx);
        pane(&mut vcx, Pane::Accounts);
        typed(&mut vcx, DESCRIPTION, "Studio");
        assert_ne!(name(&h), "Studio", "not while it is typed");
        click(&mut vcx, "swatch-Mauve");
        assert_eq!(name(&h), "Studio");
        assert_eq!(file(&h)["accounts"][0]["name"], json!("Studio"));
        let mauve = fini_app::theme::tokens::ACCOUNT_COLORS.iter().position(|c| c.name == "Mauve").unwrap() as u8 + 1;
        assert_eq!(h.shared.borrow().settings.account("a").unwrap().color, mauve, "the click counts too");
        // From one field into the next, and then to another account.
        let addr = h.shared.borrow().settings.account("a").unwrap().from_addresses()[1].clone();
        typed(&mut vcx, DESCRIPTION, "Workshop");
        typed(&mut vcx, "from-name-1", "Pat D'Example");
        assert_eq!(name(&h), "Workshop");
        click(&mut vcx, "account-row-i");
        assert_eq!(file(&h)["accounts"][0]["from_names"], json!([{"address": addr, "name": "Pat D'Example"}]));
        let eng = fini_app::compose::engine(&h.shared);
        assert!(eng.borrow().from_names.contains(&(addr, Some("Pat D'Example".into()))), "compose has it at once");
        assert_eq!(sh.read_with(&vcx, |v, _| (v.selected_account.clone(), v.editing.is_some())).unwrap(), (Some("i".into()), false));
    }

    #[gpui::test]
    fn set_02_an_error_on_screen_does_not_take_the_click(cx: &mut TestAppContext) {
        let h = setup(cx, "leave-error", accounts);
        let (sh, mut vcx) = open(cx);
        pane(&mut vcx, Pane::Accounts);
        click(&mut vcx, "account-row-i");
        typed(&mut vcx, "field-NewAlias--i--", "no address");
        vcx.simulate_keystrokes("enter");
        let error = sh.read_with(&vcx, |v, _| v.error.clone()).unwrap();
        assert!(error.is_some(), "an error is shown");
        typed(&mut vcx, "field-AccountName--i--", "Studio");
        let at = vcx.debug_bounds("account-row-a").unwrap().center();
        vcx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(h.shared.borrow().settings.account("i").unwrap().name, "Studio");
        assert_eq!(vcx.debug_bounds("account-row-a").unwrap().center(), at, "nothing moved under the mouse");
        vcx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(sh.read_with(&vcx, |v, _| v.selected_account.clone()).unwrap().as_deref(), Some("a"));
    }

    #[gpui::test]
    fn set_02_another_pane_saves_it(cx: &mut TestAppContext) {
        let h = setup(cx, "leave-pane", accounts);
        let (sh, mut vcx) = open(cx);
        pane(&mut vcx, Pane::Accounts);
        typed(&mut vcx, DESCRIPTION, "Studio");
        pane(&mut vcx, Pane::General);
        assert_eq!(file(&h)["accounts"][0]["name"], json!("Studio"));
        // Without a click in the window: a menu item that opens a pane.
        pane(&mut vcx, Pane::Accounts);
        typed(&mut vcx, DESCRIPTION, "Workshop");
        vcx.update(|_, cx| cx.defer(sv::open_accounts)); // as the menu does
        vcx.run_until_parked();
        assert_eq!(file(&h)["accounts"][0]["name"], json!("Workshop"));
        assert!(sh.read_with(&vcx, |v, _| v.editing.is_none()).unwrap());
    }

    #[gpui::test]
    fn set_02_closing_settings_saves_it(cx: &mut TestAppContext) {
        let h = setup(cx, "leave-close", accounts);
        for (i, how) in ["window.close", "window.close_all", "the red button"].into_iter().enumerate() {
            let (w, mut vcx) = open(cx);
            pane(&mut vcx, Pane::Accounts);
            typed(&mut vcx, DESCRIPTION, &format!("Studio {i}"));
            w.update(&mut vcx, |_, window, cx| if i < 2 { app::window_item(how, window, cx) } else { window.remove_window() }).unwrap();
            vcx.run_until_parked();
            assert!(w.read_with(&vcx, |_, _| ()).is_err(), "{how}: closed");
            assert_eq!(file(&h)["accounts"][0]["name"], json!(format!("Studio {i}")), "{how}");
        }
    }

    #[gpui::test]
    fn set_02_quitting_saves_it(cx: &mut TestAppContext) {
        let h = setup(cx, "leave-quit", accounts);
        let (_sh, mut vcx) = open(cx);
        pane(&mut vcx, Pane::Accounts);
        typed(&mut vcx, DESCRIPTION, "Studio");
        assert_ne!(file(&h)["accounts"][0]["name"], json!("Studio"));
        vcx.update(|_, cx| cx.defer(|cx| cx.shutdown()));
        assert_eq!(file(&h)["accounts"][0]["name"], json!("Studio"));
    }

    #[gpui::test]
    fn set_02_escape_drops_it(cx: &mut TestAppContext) {
        let h = setup(cx, "leave-escape", accounts);
        let (w, mut vcx) = open(cx);
        pane(&mut vcx, Pane::Accounts);
        let before = name(&h);
        typed(&mut vcx, DESCRIPTION, "Studio");
        vcx.simulate_keystrokes("escape");
        click(&mut vcx, "account-row-i");
        w.update(&mut vcx, |_, window, _| window.remove_window()).unwrap();
        vcx.run_until_parked();
        assert_eq!(name(&h), before);
    }

    #[gpui::test]
    fn set_02_a_new_alias_or_keyword_needs_enter(cx: &mut TestAppContext) {
        let h = setup(cx, "leave-new", accounts);
        let (w, mut vcx) = open(cx);
        let all = |h: &Harness| {
            let s = &h.shared.borrow().settings;
            (s.account("i").unwrap().from_addresses(), s.inbox.possibly_critical_keywords.clone())
        };
        let before = all(&h);
        pane(&mut vcx, Pane::Accounts);
        click(&mut vcx, "account-row-i");
        typed(&mut vcx, "field-NewAlias--i--", "billing@imap.example");
        click(&mut vcx, "account-row-a");
        pane(&mut vcx, Pane::InboxTriage);
        click(&mut vcx, "keywords-summary");
        typed(&mut vcx, "field-NewKeyword", "tender");
        click(&mut vcx, "settings-search");
        assert_eq!(all(&h), before, "a click adds neither");
        typed(&mut vcx, "field-NewKeyword", "tender");
        w.update(&mut vcx, |_, window, _| window.remove_window()).unwrap();
        vcx.run_until_parked();
        assert_eq!(all(&h), before, "nor does closing");
        let (_w, mut vcx) = open(cx);
        click(&mut vcx, "keywords-summary");
        typed(&mut vcx, "field-NewKeyword", "tender");
        vcx.simulate_keystrokes("enter");
        assert!(all(&h).1.contains(&"tender".to_string()), "Enter does");
    }

    /// The name that Gmail has stays Gmail's: a later one takes its place.
    #[gpui::test]
    fn set_02_a_field_that_was_only_opened_saves_nothing(cx: &mut TestAppContext) {
        let h = setup(cx, "leave-same", accounts);
        let (_sh, mut vcx) = open(cx);
        pane(&mut vcx, Pane::Accounts);
        let addr = h.shared.borrow().settings.account("a").unwrap().from_addresses()[1].clone();
        for field in ["from-name-1", DESCRIPTION] {
            click(&mut vcx, field);
            {
                let s = &mut h.shared.borrow_mut().settings;
                let a = s.account_mut("a").unwrap();
                a.name = "Newer".into();
                a.send_as.iter_mut().find(|x| x.address == addr).unwrap().name = "Newer Name".into();
            }
            click(&mut vcx, "account-row-a");
            let s = &h.shared.borrow().settings;
            let a = s.account("a").unwrap();
            assert_eq!((a.name.as_str(), a.from_names.len()), ("Newer", 0), "{field}");
            assert_eq!(a.from_name(&addr).as_deref(), Some("Newer Name"), "{field}");
        }
    }

    #[gpui::test]
    fn set_02_a_second_click_in_the_field_keeps_the_text(cx: &mut TestAppContext) {
        let h = setup(cx, "leave-twice", accounts);
        let (sh, mut vcx) = open(cx);
        pane(&mut vcx, Pane::Accounts);
        let before = name(&h);
        typed(&mut vcx, DESCRIPTION, "Studio");
        click(&mut vcx, DESCRIPTION);
        assert_eq!(sh.read_with(&vcx, |v, _| v.editing.as_ref().map(|(_, b)| b.text.clone())).unwrap().as_deref(), Some("Studio"));
        assert_eq!(name(&h), before, "still being typed");
        vcx.simulate_keystrokes("escape");
        assert_eq!(name(&h), before);
    }
}

#[gpui::test]
fn set_07_from_name_typed_per_address(cx: &mut TestAppContext) {
    let h = setup(cx, "set07name", accounts);
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    assert!(has(&mut vcx, "from-name-0") && has(&mut vcx, "from-name-1"), "a field for each From address");
    let addr = h.shared.borrow().settings.account("a").unwrap().from_addresses()[1].clone();
    click(&mut vcx, "from-name-1");
    vcx.simulate_keystrokes("cmd-a");
    vcx.simulate_input("Pat D'Example");
    vcx.simulate_keystrokes("enter");
    assert_eq!(h.shared.borrow().settings.account("a").unwrap().from_name(&addr).as_deref(), Some("Pat D'Example"));
    assert_eq!(file(&h)["accounts"][0]["from_names"], json!([{"address": addr, "name": "Pat D'Example"}]));
    let eng = fini_app::compose::engine(&h.shared);
    assert!(eng.borrow().from_names.contains(&(addr, Some("Pat D'Example".into()))), "compose has it at once");
}

/// Serves the fixture logo and counts; anything else fails. Never the network.
struct LogoHost(std::sync::Arc<std::sync::atomic::AtomicUsize>);
impl fini_render::fetch::Fetcher for LogoHost {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if url.starts_with("https://img.example/logo") {
            Ok(include_bytes!("../fixtures/signature-logo.png").to_vec())
        } else {
            Err("fixture: no such image".into())
        }
    }
}

#[gpui::test]
fn set_13_cmp_14_remote_logo_kept_once_at_launch_seeding_and_save(cx: &mut TestAppContext) {
    use fini_app::compose::{self, mime, sig_fetch, sig_images};
    use std::sync::atomic::Ordering::SeqCst;
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    sig_fetch::set_fetcher(Some(std::sync::Arc::new(LogoHost(calls.clone()))));
    let tick = |cx: &mut TestAppContext| {
        for _ in 0..3 {
            cx.executor().advance_clock(Duration::from_millis(300));
            cx.run_until_parked();
        }
    };
    // A row saved before D183: its logo a link, and an image that is gone.
    let h = setup(cx, "set13remote", |s| {
        accounts(s);
        let addr = s.account("a").unwrap().address.clone();
        s.compose.signatures.clear();
        s.set_signature("a", &addr, "<div><img src=\"https://img.example/logo.png?a=1&amp;b=2\" width=\"128\" height=\"34\" alt=\"Logo\"><b>Pat</b><img src=\"https://gone.example/x.png\"></div>").unwrap();
    });
    let addr = h.shared.borrow().settings.account("a").unwrap().address.clone();
    // A composer already open on it.
    let eng = compose::engine(&h.shared);
    compose::sync_signatures(&h.shared, &eng);
    let entry = h.shared.borrow().mailbox.accounts[0].id().clone();
    let id = eng.borrow_mut().new_message(&entry);
    eng.borrow_mut().get_mut(id).unwrap().from = addr.clone();
    tick(cx);
    let html = h.shared.borrow().settings.signature_for(&addr).unwrap();
    let names = sig_images::refs(&html);
    assert_eq!(names.len(), 1, "{html}");
    assert!(!html.contains("img.example") && html.contains("width=\"128\""), "{html}");
    assert!(html.contains("src=\"https://gone.example/x.png\""), "a failed download keeps its link: {html}");
    assert!(h.dir.join("signature-images").join(&names[0]).exists());
    assert_eq!(file(&h)["compose"]["signatures"][0]["html"], json!(html), "written back");
    assert_eq!(calls.load(SeqCst), 2, "each link once, however many polls");
    // The open composer sends it inline: multipart/related, no file name, no paperclip.
    let raw = {
        let mut e = eng.borrow_mut();
        let c = e.get_mut(id).unwrap();
        assert_eq!(c.signature_parts.len(), 1, "the open composer took the kept logo");
        c.from_name = Some("Pat D'Example".into());
        c.to = "kate@client.example".into();
        c.subject = "Hello".into();
        c.body = "Hi Kate".into();
        mime::build(c, 1_765_700_000).unwrap()
    };
    let text = String::from_utf8_lossy(&raw).to_string();
    assert!(text.contains("Content-Type: multipart/related") && text.contains("Content-Disposition: inline") && !text.contains("filename"), "{text}");
    assert!(text.contains(&format!("Content-ID: <{}@sig.fini>", names[0])), "{text}");
    assert_eq!(fini_app::attachments::meta::summary(&raw), Default::default(), "no paperclip in Fini's own list");
    // Seeded later from the provider: the same link is not downloaded again.
    h.shared.borrow_mut().settings.compose.signatures.clear();
    let seed = fini_provider::model::SendAsAlias { email: addr.clone(), display_name: None, reply_to: None, signature_html: Some("<img src=\"https://img.example/logo.png?a=1&amp;b=2\">".into()), is_primary: true, is_default: true, verified: true };
    h.shared.borrow_mut().settings.apply_send_as("a", &[seed]);
    tick(cx);
    assert_eq!(sig_images::refs(&h.shared.borrow().settings.signature_for(&addr).unwrap()), names);
    assert_eq!(calls.load(SeqCst), 2);
    sig_fetch::set_fetcher(None);
}

#[gpui::test]
fn prv_27_drag_b_above_a_sets_cmd1_and_default_from(cx: &mut TestAppContext) {
    let h = setup(cx, "prv27", accounts);
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    let from = vcx.debug_bounds("account-row-b").unwrap().center();
    let to = vcx.debug_bounds("account-row-a").unwrap().center();
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(from + gpui::point(px(0.), px(-4.)), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let s = h.shared.borrow().settings.clone();
    assert_eq!(s.accounts[0].id, "b", "B dragged above A");
    assert_eq!(s.shortcut_account(1).as_deref(), Some("b"));
    assert_eq!(s.new_message_from().as_deref(), Some("b@b.example"));
}

#[gpui::test]
fn prv_26_colour_change_updates_row_marker_and_persists(cx: &mut TestAppContext) {
    let h = setup(cx, "prv26", accounts);
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    assert_eq!(h.shared.borrow().settings.account("i").unwrap().color, 3, "third account, colour 3");
    click(&mut vcx, "account-row-i");
    let name = fini_app::theme::tokens::ACCOUNT_COLORS[5].name;
    click(&mut vcx, &format!("swatch-{name}"));
    assert_eq!(h.shared.borrow().settings.account_colour_token("i"), Some("account.6"));
    assert!(has(&mut vcx, "account-marker-i"));
    let back = fini_app::settings::Settings::load(&h.dir);
    assert_eq!(back.account("i").unwrap().color, 6, "survives relaunch");
}

/// A command with nothing behind it has no row to give a key to.
#[gpui::test]
fn mnu_08_the_shortcut_table_leaves_out_hidden_commands(cx: &mut TestAppContext) {
    let _h = setup(cx, "mnu08", |_| {});
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Keyboard);
    for (cmd, listed) in [("fini.star", true), ("fini.print", false), ("fini.compose", true)] {
        click(&mut vcx, "field-ShortcutFilter");
        for _ in 0..20 {
            vcx.simulate_keystrokes("backspace");
        }
        vcx.simulate_input(cmd);
        vcx.simulate_keystrokes("enter");
        assert_eq!(has(&mut vcx, &format!("bind-{cmd}")), listed, "{cmd}");
    }
}

#[gpui::test]
fn set_12_recording_shows_spotlight_conflict(cx: &mut TestAppContext) {
    let h = setup(cx, "set12", |_| {});
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Keyboard);
    click(&mut vcx, "field-ShortcutFilter");
    vcx.simulate_input("fini.star");
    vcx.simulate_keystrokes("enter");
    click(&mut vcx, "bind-fini.star");
    vcx.simulate_keystrokes("cmd-space");
    assert!(has(&mut vcx, "conflict-fini.star"), "conflict marker drawn");
    let txt = std::fs::read_to_string(h.dir.join("keymap.json")).unwrap();
    let v: Value = serde_json::from_str(&txt).unwrap();
    assert_eq!(v.as_array().unwrap().iter().map(|g| g["bindings"].as_object().unwrap().len()).sum::<usize>(), 1);
}

#[gpui::test]
fn set_23_menu_bar_toggle_disabled_when_keep_running_off(cx: &mut TestAppContext) {
    let h = setup(cx, "set23", |s| s.set("general.keep_running", json!(false)).unwrap());
    let (_sh, mut vcx) = open(cx);
    assert!(!h.shared.borrow().settings.general.menu_bar_extra_shown());
    let before = h.shared.borrow().settings.general.menu_bar_extra;
    // Both are greyed until something in Fini acts on them.
    click(&mut vcx, "ctl-general.menu_bar_extra");
    click(&mut vcx, "ctl-general.keep_running");
    assert_eq!(h.shared.borrow().settings.general.menu_bar_extra, before);
    assert!(!h.shared.borrow().settings.general.keep_running);
}

fn msg(id: &str, list_id: Option<&str>, class: MailClass, days_ago: i64, now: i64) -> MailItem {
    let m = Message {
        id: MessageId::new(id),
        thread_id: ThreadId::new(format!("t-{id}")),
        account_id: AccountId::new("a"),
        rfc822_id: None,
        from: Address::new(None, "notifications@vercel.com"),
        reply_to: vec![],
        to: vec![],
        cc: vec![],
        subject: format!("Deploy {id}"),
        snippet: String::new(),
        date_ms: now - days_ago * 86_400_000,
        labels: [Label::Inbox, Label::Class(class)].into_iter().collect(),
        history_id: None,
    };
    let it = MailItem::new(m);
    match list_id {
        Some(l) => it.with_header("List-Id", l),
        None => it,
    }
}

#[gpui::test]
fn agt_25_preview_button_lists_matches_and_saves_nothing(cx: &mut TestAppContext) {
    let _h = setup(cx, "agt25", accounts);
    let now = 1_800_000_000_000i64;
    let cached = Rc::new(vec![msg("v1", Some("deploys <d.vercel.com>"), MailClass::Important, 1, now), msg("x", None, MailClass::Important, 1, now)]);
    let c2 = cached.clone();
    cx.update(|cx| sv::set_preview_source(cx, Rc::new(move |_| (Pipeline::shipped(), (*c2).clone(), now))));
    let (h, mut vcx) = open(cx);
    pane(&mut vcx, Pane::InboxTriage);
    // The button is greyed until rules can be saved, so the sheet is opened here.
    click(&mut vcx, "rules-open");
    assert!(!has(&mut vcx, "rule-sheet"), "a click opens nothing");
    h.update(&mut vcx, |v, _, cx| {
        v.rule = Some(fini_app::settings::rules::RuleDraft { field: fini_app::settings::rules::Field::Header, header: "List-Id".into(), value: String::new(), class: MailClass::Notification });
        cx.notify();
    })
    .unwrap();
    vcx.run_until_parked();
    click(&mut vcx, "field-RuleValue");
    vcx.simulate_input("vercel");
    click(&mut vcx, "rule-preview");
    assert!(has(&mut vcx, "rule-preview-row-0"));
    assert!(!has(&mut vcx, "rule-preview-row-1"));
    let p = cx.update(|cx| h.read(cx).unwrap().preview.clone()).unwrap().unwrap();
    assert_eq!(p.rows[0].current, "Important");
    assert_eq!(p.rows[0].new, "Notifications");
    assert_eq!(cached[0].message.labels, [Label::Inbox, Label::Class(MailClass::Important)].into_iter().collect(), "labels unchanged");
}

mod add_account {
    use super::*;
    use fini_app::accounts::{self, Connector, Screen, Step};
    use fini_app::integration::engine::{Cmd, Integration};
    use fini_app::integration::runtime;
    use fini_sync::test_support::{MockGmail, MOCK_CLIENT_ID, MOCK_CLIENT_SECRET};
    use fini_sync::{BrowserOpener, GoogleOrigin, ManualClock, MemorySyncStore, SyncStore};
    use std::sync::Arc;

    /// The user's browser: signs in and clicks Allow on the mock's consent page.
    struct Allow;

    #[async_trait::async_trait]
    impl BrowserOpener for Allow {
        async fn open(&self, url: &url::Url) {
            let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::limited(3)).build().unwrap();
            let _ = c.get(url.clone()).send().await;
        }
    }

    fn sheet(h: &WindowHandle<SettingsView>, vcx: &mut VisualTestContext) -> Option<Step> {
        h.update(vcx, |v, _, _| v.adding.as_ref().map(|a| a.step.clone())).unwrap()
    }

    /// Settings › Accounts › +: picker tile, the provider's consent in the
    /// browser, the one Confirm screen, then the first synced row in the main
    /// window (REQ-PRV-29, REQ-USR-25, D126). Then the account's buttons reach
    /// sync and compose, and − removes it.
    #[gpui::test]
    fn prv_29_usr_25_settings_plus_adds_a_google_account_through_one_confirm_screen(cx: &mut TestAppContext) {
        let h = setup(cx, "add-account", |s| s.accounts.clear());
        let mock = runtime::runtime().block_on(MockGmail::start());
        mock.register_client(MOCK_CLIENT_ID, MOCK_CLIENT_SECRET);
        let secrets: Arc<dyn fini_core::SecretStore> = Arc::new(fini_core::secret::MemorySecretStore::new());
        fini_sync::set_google_shared_client(secrets.as_ref(), MOCK_CLIENT_ID, MOCK_CLIENT_SECRET).unwrap();
        accounts::install(Connector {
            origin: GoogleOrigin::Local(mock.origin()),
            secrets: secrets.clone(),
            opener: Arc::new(Allow),
            clock: ManualClock::new(1_765_400_000_000),
            store: Arc::new(MemorySyncStore::new()) as Arc<dyn SyncStore>,
            wipe: None,
        });
        let mut integ = Integration::new(fini_triage::Triage::with_defaults());
        runtime::install(integ.hub.clone());
        let s3 = h.shared.clone();
        let (main, mcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
        let _ = mcx;
        let (sh, mut vcx) = open(cx);
        pane(&mut vcx, Pane::Accounts);

        // +: the picker, four tiles, only Google enabled.
        click(&mut vcx, "account-add");
        assert_eq!(sheet(&sh, &mut vcx), Some(Step::Picker));
        click(&mut vcx, "add-tile-microsoft");
        assert_eq!(sheet(&sh, &mut vcx), Some(Step::Picker), "Microsoft is coming later");
        click(&mut vcx, "add-tile-gmail");
        assert!(matches!(sheet(&sh, &mut vcx), Some(Step::Waiting { .. })), "the client is stored: straight to the browser");

        // The provider's own screens run on the app's runtime; wait for the callback.
        for _ in 0..500 {
            if matches!(sheet(&sh, &mut vcx), Some(Step::Confirm(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            vcx.executor().advance_clock(Duration::from_millis(60));
            vcx.run_until_parked();
        }
        let after = sh.update(&mut vcx, |v, _, _| v.adding.as_ref().unwrap().screens_after_consent()).unwrap();
        assert_eq!(after, [Screen::Confirm], "exactly one Fini screen after consent");
        assert!(has(&mut vcx, "add-confirm-screen"));
        click(&mut vcx, "add-swatch-Mauve");
        click(&mut vcx, "add-ownership-client");
        click(&mut vcx, "add-confirm");
        assert!(sh.update(&mut vcx, |v, _, _| v.adding.is_none()).unwrap(), "the sheet closes on Confirm");
        let account = h.shared.borrow().settings.accounts[0].account_id();
        let a = h.shared.borrow().settings.account(account.as_str()).cloned().expect("in Settings");
        assert_eq!((a.address.as_str(), a.ownership()), ("pat@example.com", Ownership::Client));
        assert_eq!(file(&h)["accounts"][0]["address"], json!("pat@example.com"), "written to settings.json");

        // Sync takes it; the first synced row reaches the main window.
        let mut seen = 0;
        for _ in 0..20 {
            runtime::runtime().block_on(integ.tick(1_765_400_000_000));
            seen = runtime::mirror_if_changed(&integ.hub, &h.shared, seen);
            if accounts::has_row(&h.shared.borrow().mailbox, &account) {
                break;
            }
        }
        assert!(main.read_with(&vcx, |v, _| v.model.rows().iter().any(|r| r.account == account)), "first synced row in the inbox");

        // The account's buttons reach sync (and compose for send-as).
        integ.hub.cmds.lock().unwrap().clear();
        vcx.run_until_parked();
        click(&mut vcx, "btn-Re-authenticate…");
        click(&mut vcx, "btn-Full Resync…");
        click(&mut vcx, "send-as-refresh");
        let cmds = integ.hub.cmds.lock().unwrap().clone();
        assert_eq!(cmds, [Cmd::Reauth(account.clone()), Cmd::FullResync(account.clone()), Cmd::RefreshSendAs(account.clone())]);
        let before = mock.count("GET", "settings/sendAs");
        runtime::runtime().block_on(integ.tick(1_765_400_000_000));
        assert!(mock.count("GET", "settings/sendAs") > before, "Refresh read sendAs");

        // −, confirmed: gone from Settings, sync and the list.
        click(&mut vcx, "account-remove");
        assert!(has(&mut vcx, "remove-confirm"));
        click(&mut vcx, "remove-confirm-button");
        assert!(h.shared.borrow().settings.account(account.as_str()).is_none());
        runtime::runtime().block_on(integ.tick(1_765_400_000_000));
        runtime::mirror_if_changed(&integ.hub, &h.shared, 0);
        assert!(!integ.accounts.contains_key(&account));
        assert!(!main.read_with(&vcx, |v, _| v.model.rows().iter().any(|r| r.account == account)));
        runtime::uninstall();
    }

    /// The Keychain is empty: the Google client, typed in by hand, is gone with the
    /// sign-ins. Add Account asks for it, the account is itself again, and the other one
    /// connects too and asks to sign in (D263).
    #[gpui::test]
    fn prv_29_with_a_new_client_every_account_is_back(cx: &mut TestAppContext) {
        let h = setup(cx, "lost-client", |s| {
            s.accounts.clear();
            for (id, at, name) in [("google-pat", "pat@example.com", "Pat"), ("google-sam", "sam@example.com", "Sam")] {
                s.add_account(id, fini_core::account::ProviderKind::Gmail, at, name, Ownership::Mine);
            }
        });
        let mock = runtime::runtime().block_on(MockGmail::start());
        mock.register_client(MOCK_CLIENT_ID, MOCK_CLIENT_SECRET);
        let c = Connector {
            origin: GoogleOrigin::Local(mock.origin()),
            secrets: Arc::new(fini_core::secret::MemorySecretStore::new()),
            opener: Arc::new(Allow),
            clock: ManualClock::new(1_765_400_000_000),
            store: Arc::new(MemorySyncStore::new()) as Arc<dyn SyncStore>,
            wipe: None,
        };
        accounts::install(c.clone());
        let mut integ = Integration::new(fini_triage::Triage::with_defaults());
        runtime::install(integ.hub.clone());
        let compose = fini_app::compose::engine(&h.shared);
        let settings = h.shared.borrow().settings.clone();
        assert_eq!(accounts::reconnect_all(&c, &settings, &integ.hub, &compose), 0, "no client, no account");

        let (sh, mut vcx) = open(cx);
        pane(&mut vcx, Pane::Accounts);
        click(&mut vcx, "account-add");
        click(&mut vcx, "add-tile-gmail");
        sh.update(&mut vcx, |v, _, cx| {
            match v.adding.as_mut().map(|a| &mut a.step) {
                Some(Step::Client { client_id, client_secret }) => (*client_id, *client_secret) = (MOCK_CLIENT_ID.into(), MOCK_CLIENT_SECRET.into()),
                other => panic!("the client is asked for, not {other:?}"),
            }
            v.submit_client(cx);
        })
        .unwrap();
        // Both accounts waited for a client, and connect with it (D271).
        assert_eq!(compose.borrow().backends.len(), 2);
        for _ in 0..500 {
            if matches!(sheet(&sh, &mut vcx), Some(Step::Confirm(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            vcx.executor().advance_clock(Duration::from_millis(60));
            vcx.run_until_parked();
        }
        click(&mut vcx, "add-confirm");
        let ids: Vec<_> = h.shared.borrow().settings.accounts.iter().map(|a| a.id.clone()).collect();
        assert_eq!(ids, ["google-pat", "google-sam"]);
        let (pat, sam) = (fini_core::AccountId::new("google-pat"), fini_core::AccountId::new("google-sam"));
        let mut seen = 0;
        for _ in 0..20 {
            runtime::runtime().block_on(integ.tick(1_765_400_000_000));
            seen = runtime::mirror_if_changed(&integ.hub, &h.shared, seen);
        }
        let s = h.shared.borrow();
        let asks = |id| s.mailbox.account(id).expect("connected").needs_reauth();
        assert!(accounts::has_row(&s.mailbox, &pat) && !asks(&pat));
        assert!(asks(&sam));
        drop(s);
        runtime::uninstall();
    }
}

// ---- The settings frames (settings-signatures-and-compose, D146) -------------

#[gpui::test]
fn settings_window_follows_the_compose_frame(cx: &mut TestAppContext) {
    let _h = setup(cx, "frame", fini_app::design_capture::settings_compose);
    let (_w, mut vcx) = open(&mut cx.clone());
    // The title row: the pane's name, the search field at its right.
    let title = vcx.debug_bounds("settings-title").expect("pane title drawn");
    let search = vcx.debug_bounds("settings-search").expect("search kept (REQ-SET-05)");
    assert!(search.origin.x > title.origin.x, "search right of the title");
    // Every pane tab has its icon above its label.
    for p in Pane::ALL {
        let tab = vcx.debug_bounds(sel(format!("pane-{}", p.id()))).expect("tab");
        let icon = vcx.debug_bounds(sel(format!("pane-icon-{}", p.id()))).expect("tab icon");
        assert!(tab.contains(&icon.origin), "{p:?} icon inside its tab: {tab:?} {icon:?}");
    }
    // The Compose pane: segmented format, pop-up undo delay, and every
    // account's From addresses with their signatures (D174, D175).
    assert!(has(&mut vcx, "opt-compose.format-0") && has(&mut vcx, "ctl-compose.undo_send_secs"));
    assert!(has(&mut vcx, "signatures") && has(&mut vcx, "signatures-note"));
    assert!(has(&mut vcx, "signature-account-deverge") && has(&mut vcx, "signature-account-personal"));
    assert!(has(&mut vcx, "signature-preview-1"), "Deverge's seeded signature drawn as sent");
    assert!(has(&mut vcx, "sig-edit-0") && !has(&mut vcx, "signature-editor"));
    // Restore Defaults is still at the foot (REQ-SET-06).
    assert!(has(&mut vcx, "restore-defaults"));
}

// ---- Signatures: one editable signature per From address (D174, D175) -------

fn type_text(vcx: &mut VisualTestContext, s: &str) {
    for ch in s.chars() {
        let key = if ch == ' ' { "space".to_string() } else { ch.to_string() };
        vcx.simulate_keystrokes(&key);
    }
}

/// The editor's web view in tests: records what Fini runs in the page and
/// lets the test post as the page would.
#[derive(Default)]
struct FakePage {
    page: RefCell<String>,
    evals: RefCell<Vec<String>>,
    pastes: std::cell::Cell<usize>,
    post: RefCell<Option<Box<dyn Fn(String)>>>,
}

struct FakeHost(Rc<FakePage>);

impl sv::sig_editor::EditorHost for FakeHost {
    fn view(&self) -> Option<std::ptr::NonNull<std::ffi::c_void>> {
        // The test window keeps the handle without touching it.
        Some(std::ptr::NonNull::dangling())
    }
    fn eval(&self, js: &str) {
        self.0.evals.borrow_mut().push(js.to_string());
    }
    fn paste(&self) {
        self.0.pastes.set(self.0.pastes.get() + 1);
    }
    fn edit_action(&self, _selector: &str) {}
}

fn fake_page() -> Rc<FakePage> {
    let page = Rc::new(FakePage::default());
    let p2 = page.clone();
    sv::sig_editor::set_host_factory(Some(Rc::new(move |html: &str, _dir: PathBuf, on: Box<dyn Fn(String)>| {
        *p2.page.borrow_mut() = html.to_string();
        *p2.post.borrow_mut() = Some(on);
        Some(Rc::new(FakeHost(p2.clone())) as Rc<dyn sv::sig_editor::EditorHost>)
    })));
    page
}

fn post(page: &FakePage, vcx: &mut VisualTestContext, msg: Value) {
    (page.post.borrow().as_ref().expect("page open"))(msg.to_string());
    vcx.run_until_parked();
}

fn last_eval(page: &FakePage) -> String {
    page.evals.borrow().last().cloned().unwrap_or_default()
}

#[gpui::test]
fn cmp_16_set_13_signature_editor_keeps_html_images_and_pastes(cx: &mut TestAppContext) {
    use base64::Engine;
    let png: &[u8] = include_bytes!("../fixtures/signature-logo.png");
    let data_url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png));
    // Rows: a's two Gmail aliases, b's address, IMAP's address and its hand-added alias.
    let h = setup(cx, "sig-editor", |s| {
        accounts(s);
        s.add_alias("i", "billing@imap.example", "Billing").unwrap();
    });
    let page = fake_page();
    let fixture = h.dir.join("picked-logo.png");
    std::fs::write(&fixture, png).unwrap();
    let f2 = fixture.clone();
    sv::sig_editor::set_image_picker(Some(Rc::new(move || Some(f2.clone()))));
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::SignaturesCompose);
    assert!(has(&mut vcx, "sig-edit-4"), "the IMAP alias has a row");
    click(&mut vcx, "sig-edit-4");
    assert!(has(&mut vcx, "signature-editor") && has(&mut vcx, "signature-editor-surface"));
    assert!(has(&mut vcx, "sig-save") && has(&mut vcx, "sig-cancel"));
    // The page: WYSIWYG with Gmail's toolbar, scripts only with its nonce.
    let html = page.page.borrow().clone();
    assert!(html.contains("contenteditable=\"true\"") && !html.contains("{{"), "filled template");
    for cmd in ["undo", "redo", "bold", "italic", "underline", "ol", "ul", "indent", "outdent", "clear"] {
        assert!(html.contains(&format!("data-cmd=\"{cmd}\"")), "{cmd} button");
    }
    for pop in ["fontpop", "sizepop", "colourpop", "linkpop", "imagepop", "alignpop"] {
        assert!(html.contains(&format!("data-pop=\"{pop}\"")), "{pop}");
    }
    for font in ["Sans Serif", "Serif", "Fixed width", "Wide", "Narrow", "Comic Sans", "Garamond", "Georgia", "Tahoma", "Trebuchet", "Verdana"] {
        assert!(html.contains(&format!("[\"{font}\",")), "{font} in the font list");
    }
    let csp = html.split("Content-Security-Policy").nth(1).and_then(|c| c.split("\">").next()).unwrap_or_default().to_string();
    assert!(csp.contains("script-src 'nonce-") && !csp.split("script-src").nth(1).unwrap_or_default().contains("unsafe-inline"), "no inline script without the nonce: {csp}");
    // Ready: Fini loads the stored signature (none yet).
    post(&page, &mut vcx, json!({"t": "ready"}));
    assert_eq!(last_eval(&page), "fini.load(\"\")");
    // Pasted rich HTML comes back sanitised, formatting kept, its image a file.
    post(&page, &mut vcx, json!({"t": "paste", "id": "p1", "html": format!("<span style=\"color:#cc0000;font-family:georgia\"><b>Pat</b></span><script>steal()</script><img src=\"{data_url}\" onerror=\"x()\">")}));
    let fill = last_eval(&page);
    assert!(fill.starts_with("fini.fill(\"p1\", "), "{fill}");
    assert!(fill.contains("color:#cc0000") && fill.contains("\\u003cb>Pat") && fill.contains("fini-sig:"), "{fill}");
    assert!(!fill.contains("steal") && !fill.contains("onerror") && !fill.contains("data:"), "{fill}");
    // A dropped or pasted image file becomes a stored image.
    post(&page, &mut vcx, json!({"t": "image", "id": "p2", "data": data_url}));
    assert!(last_eval(&page).starts_with("fini.fill(\"p2\", \"\\u003cimg src=\\\"fini-sig:"), "{}", last_eval(&page));
    // Upload from file… through the open panel.
    post(&page, &mut vcx, json!({"t": "pick", "id": "p3"}));
    assert!(last_eval(&page).starts_with("fini.fill(\"p3\", \"\\u003cimg src=\\\"fini-sig:"), "{}", last_eval(&page));
    // ⌘V in the editor pastes into the page (WebKit leaves it to the app).
    vcx.simulate_keystrokes("cmd-v");
    assert_eq!(page.pastes.get(), 1, "cmd-v reached the page");
    // The page's HTML at Save: sanitised, data images moved to files.
    post(&page, &mut vcx, json!({"t": "change", "html": format!("<font face=\"georgia, serif\" color=\"#cc0000\"><b>Pat</b></font><div align=\"center\"><u>Billing</u></div><img src=\"{data_url}\" width=\"128\" onclick=\"x()\"><a href=\"javascript:alert(1)\">bad</a>")}));
    click(&mut vcx, "sig-save");
    assert!(!has(&mut vcx, "signature-editor"));
    let stored = h.shared.borrow().settings.signature_for("billing@imap.example").unwrap();
    for keep in ["face=\"georgia, serif\"", "color=\"#cc0000\"", "<b>Pat</b>", "align=\"center\"", "<u>Billing</u>", "width=\"128\"", "src=\"fini-sig:"] {
        assert!(stored.contains(keep), "{keep} in {stored}");
    }
    assert!(!stored.contains("data:") && !stored.contains("onclick") && !stored.contains("javascript"), "{stored}");
    let row = file(&h)["compose"]["signatures"].as_array().unwrap().iter().find(|r| r["address"] == "billing@imap.example").unwrap().clone();
    assert_eq!(row["html"], json!(stored), "saved with the other settings");
    let name = fini_app::compose::sig_images::refs(&stored).remove(0);
    assert!(h.dir.join("signature-images").join(&name).exists(), "the image is a file beside settings.json");
    assert!(has(&mut vcx, "signature-preview-4"), "drawn in its row");
    // Cancel leaves the stored signature alone.
    click(&mut vcx, "sig-edit-0");
    post(&page, &mut vcx, json!({"t": "change", "html": "<b>never saved</b>"}));
    click(&mut vcx, "sig-cancel");
    assert_eq!(h.shared.borrow().settings.signature_for("pat@example.com"), None);
    // The Google half: the same editor changes a Gmail alias's signature.
    click(&mut vcx, "sig-edit-1");
    post(&page, &mut vcx, json!({"t": "ready"}));
    post(&page, &mut vcx, json!({"t": "change", "html": "<b>Desk</b>"}));
    click(&mut vcx, "sig-save");
    assert_eq!(h.shared.borrow().settings.signature_for("alias@example.com").as_deref(), Some("<b>Desk</b>"));
    assert!(has(&mut vcx, "signature-preview-1"), "drawn in its row");
    sv::sig_editor::set_host_factory(None);
    sv::sig_editor::set_image_picker(None);
}

/// A signature that is being edited is there again when Settings opens again,
/// until it is saved or cancelled, and never in a file (D252).
#[gpui::test]
fn set_13_an_unsaved_signature_is_there_when_settings_opens_again(cx: &mut TestAppContext) {
    const TYPED: &str = "<b>Typed, not saved</b>";
    let h = setup(cx, "sig-again", accounts);
    let page = fake_page();
    let stored = |h: &Harness| h.shared.borrow().settings.signature_for("pat@example.com");
    // Closed as ⌘W does, and as the red button does.
    let close = |w: WindowHandle<SettingsView>, vcx: &mut VisualTestContext, menu: bool| {
        w.update(vcx, |_, window, cx| if menu { app::window_item("window.close", window, cx) } else { window.remove_window() }).unwrap();
        vcx.run_until_parked();
    };
    let edited = |w: WindowHandle<SettingsView>, vcx: &mut VisualTestContext| w.read_with(vcx, |v, _| v.sig_editor.as_ref().map(|e| (e.address.clone(), e.html.clone()))).unwrap();
    for menu in [true, false] {
        let (w, mut vcx) = open(cx);
        pane(&mut vcx, Pane::SignaturesCompose);
        click(&mut vcx, "sig-edit-0");
        post(&page, &mut vcx, json!({"t": "ready"}));
        // The last change is still in the queue when the window goes.
        (page.post.borrow().as_ref().unwrap())(json!({"t": "change", "html": TYPED}).to_string());
        close(w, &mut vcx, menu);
        assert_eq!(stored(&h), None);
        for f in std::fs::read_dir(&h.dir).unwrap().filter_map(|f| std::fs::read_to_string(f.unwrap().path()).ok()) {
            assert!(!f.contains("Typed, not saved"), "in no file");
        }
        // Opened on another tab it stays there, with the keys.
        // `open` would give the open window the keys back, so it is not used here.
        cx.update(|cx| sv::open_accounts(cx));
        cx.run_until_parked();
        let w = cx.update(|cx| sv::window(cx)).expect("settings window");
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        assert_eq!(w.read_with(&vcx, |v, _| v.pane).unwrap(), Pane::Accounts);
        assert!(!has(&mut vcx, "signature-editor"));
        let keys = w.update(&mut vcx, |v, window, cx| v.sig_editor.as_ref().and_then(|e| e.native.as_ref()).map(|n| gpui::Focusable::focus_handle(n, cx)).unwrap().is_focused(window)).unwrap();
        assert!(!keys, "the editor that is not shown has no keys");
        // Closed once more without a look at it: still there.
        close(w, &mut vcx, menu);
        let (w, mut vcx) = open(cx);
        pane(&mut vcx, Pane::SignaturesCompose);
        assert!(has(&mut vcx, "signature-editor"));
        assert_eq!(edited(w, &mut vcx), Some(("pat@example.com".into(), TYPED.into())));
        post(&page, &mut vcx, json!({"t": "ready"}));
        assert_eq!(last_eval(&page), "fini.load(\"\\u003cb>Typed, not saved\\u003c/b>\")", "the page shows it");
        // Cancelled or saved: gone.
        click(&mut vcx, if menu { "sig-cancel" } else { "sig-save" });
        close(w, &mut vcx, menu);
        let (w, mut vcx) = open(cx);
        assert_eq!(edited(w, &mut vcx), None, "nothing old comes back");
        close(w, &mut vcx, menu);
        assert_eq!(stored(&h).as_deref(), (!menu).then_some(TYPED));
    }
    sv::sig_editor::set_host_factory(None);
}

/// Fini's own copy of a web image in the stored signature (D183) is no newer
/// signature.
#[gpui::test]
fn set_13_an_unsaved_signature_outlives_finis_copy_of_its_logo(cx: &mut TestAppContext) {
    use fini_app::compose::{sig_fetch, sig_images};
    const LINK: &str = "<img src=\"https://img.example/logo.png\">";
    let h = setup(cx, "sig-logo", |s| {
        accounts(s);
        s.set_signature("a", "pat@example.com", LINK).unwrap();
    });
    let page = fake_page();
    sig_fetch::set_fetcher(Some(std::sync::Arc::new(LogoHost(Default::default()))));
    let before = h.shared.borrow().settings.signature_for("pat@example.com").unwrap();
    let (w, mut vcx) = open(cx);
    pane(&mut vcx, Pane::SignaturesCompose);
    click(&mut vcx, "sig-edit-0");
    post(&page, &mut vcx, json!({"t": "change", "html": "<b>Mine</b>"}));
    w.update(&mut vcx, |_, window, _| window.remove_window()).unwrap();
    vcx.run_until_parked();
    for (url, f) in sig_fetch::begin(&before) {
        sig_fetch::finish(&url, f.get(&url), &sig_images::SigImages::new(sig_images::dir_for(&h.dir)));
    }
    cx.update(sv::poll);
    let now = h.shared.borrow().settings.signature_for("pat@example.com").unwrap();
    assert!(now != before && now.contains("fini-sig:"), "{now}");
    let (w, vcx) = open(cx);
    assert_eq!(w.read_with(&vcx, |v, _| v.sig_editor.as_ref().map(|e| e.html.clone())).unwrap().as_deref(), Some("<b>Mine</b>"));
    sig_fetch::set_fetcher(None);
    sv::sig_editor::set_host_factory(None);
}

/// It does not come back over a signature that is another by now, and an editor
/// in which nothing was typed leaves nothing.
#[gpui::test]
fn set_13_an_unsaved_signature_gives_way_to_a_newer_one(cx: &mut TestAppContext) {
    type Change = fn(&mut fini_app::settings::Settings);
    let cases: [(&str, bool, Change, bool); 4] = [
        ("nothing changed", true, |_| {}, true),
        ("nothing typed", false, |_| {}, false),
        ("changed meanwhile", true, |s| s.set_signature("a", "pat@example.com", "<i>Newer</i>").unwrap(), false),
        ("its account is gone", true, |s| s.accounts.retain(|a| a.id != "a"), false),
    ];
    let h = setup(cx, "sig-newer", accounts);
    let page = fake_page();
    for (case, typed, change, back) in cases {
        // Cases one and two leave the settings alone; the third gives it a text.
        let (w, mut vcx) = open(cx);
        pane(&mut vcx, Pane::SignaturesCompose);
        if has(&mut vcx, "sig-cancel") {
            click(&mut vcx, "sig-cancel");
        }
        click(&mut vcx, "sig-edit-0");
        let id = w.read_with(&vcx, |v, _| v.sig_editor.as_ref().unwrap().account.clone()).unwrap();
        assert_eq!(id, "a", "{case}");
        post(&page, &mut vcx, json!({"t": "ready"}));
        if typed {
            post(&page, &mut vcx, json!({"t": "change", "html": "<b>Mine</b>"}));
        }
        w.update(&mut vcx, |_, window, _| window.remove_window()).unwrap();
        vcx.run_until_parked();
        change(&mut h.shared.borrow_mut().settings);
        let now = h.shared.borrow().settings.signature_for("pat@example.com");
        let (w, mut vcx) = open(cx);
        assert_eq!(w.read_with(&vcx, |v, _| v.sig_editor.is_some()).unwrap(), back, "{case}");
        assert_eq!(h.shared.borrow().settings.signature_for("pat@example.com"), now, "{case}: the stored one is left alone");
        w.update(&mut vcx, |_, window, _| window.remove_window()).unwrap();
        vcx.run_until_parked();
    }
    sv::sig_editor::set_host_factory(None);
}

/// The address and the text of the signature that is open.
fn being_edited(w: WindowHandle<SettingsView>, vcx: &VisualTestContext) -> Option<(String, String)> {
    w.read_with(vcx, |v, _| v.sig_editor.as_ref().map(|e| (e.address.clone(), e.html.clone()))).unwrap()
}

/// Edit on another signature keeps the text of the one before, for its own Edit
/// and over a close of Settings, until it is saved or cancelled (D258).
#[gpui::test]
fn set_13_each_signature_keeps_its_own_unsaved_text(cx: &mut TestAppContext) {
    let h = setup(cx, "sig-each", accounts);
    let page = fake_page();
    let stored = |h: &Harness, a: &str| h.shared.borrow().settings.signature_for(a);
    let is = |a: &str, t: &str| Some((a.to_string(), t.to_string()));
    let (w, mut vcx) = open(cx);
    pane(&mut vcx, Pane::SignaturesCompose);
    click(&mut vcx, "sig-edit-0");
    post(&page, &mut vcx, json!({"t": "ready"}));
    // Still in the queue when the other one is opened.
    (page.post.borrow().as_ref().unwrap())(json!({"t": "change", "html": "<b>One</b>"}).to_string());
    click(&mut vcx, "sig-edit-1");
    assert_eq!(being_edited(w, &vcx), is("alias@example.com", ""), "it begins with its own");
    post(&page, &mut vcx, json!({"t": "change", "html": "<b>Two</b>"}));
    click(&mut vcx, "sig-edit-0");
    assert_eq!(being_edited(w, &vcx), is("pat@example.com", "<b>One</b>"));
    post(&page, &mut vcx, json!({"t": "ready"}));
    assert_eq!(last_eval(&page), "fini.load(\"\\u003cb>One\\u003c/b>\")", "the page shows it");
    assert_eq!((stored(&h, "pat@example.com"), stored(&h, "alias@example.com")), (None, None), "nothing is saved");
    for f in std::fs::read_dir(&h.dir).unwrap().filter_map(|f| std::fs::read_to_string(f.unwrap().path()).ok()) {
        assert!(!f.contains("<b>One") && !f.contains("<b>Two"), "in no file");
    }

    // Settings closes and opens: the one that was open is, and the other waits.
    w.update(&mut vcx, |_, window, _| window.remove_window()).unwrap();
    vcx.run_until_parked();
    let (w, mut vcx) = open(cx);
    assert_eq!(being_edited(w, &vcx), is("pat@example.com", "<b>One</b>"));
    // Another tab, and back.
    pane(&mut vcx, Pane::Accounts);
    pane(&mut vcx, Pane::SignaturesCompose);
    click(&mut vcx, "sig-edit-1");
    assert_eq!(being_edited(w, &vcx), is("alias@example.com", "<b>Two</b>"));

    // Saved: only this one. Cancelled: only that one.
    click(&mut vcx, "sig-save");
    assert_eq!((stored(&h, "pat@example.com"), stored(&h, "alias@example.com").as_deref()), (None, Some("<b>Two</b>")));
    click(&mut vcx, "sig-edit-0");
    assert_eq!(being_edited(w, &vcx), is("pat@example.com", "<b>One</b>"));
    click(&mut vcx, "sig-cancel");
    click(&mut vcx, "sig-edit-0");
    assert_eq!(being_edited(w, &vcx), is("pat@example.com", ""), "cancelled");
    click(&mut vcx, "sig-edit-1");
    assert_eq!(being_edited(w, &vcx), is("alias@example.com", "<b>Two</b>"), "the saved one");
    // Nothing was typed in either: no editor comes back.
    w.update(&mut vcx, |_, window, _| window.remove_window()).unwrap();
    vcx.run_until_parked();
    let (w, vcx) = open(cx);
    assert_eq!(being_edited(w, &vcx), None);
    sv::sig_editor::set_host_factory(None);
}

/// A text that waits gives way to a newer stored signature, goes with its
/// account, and keeps its pictures meanwhile.
#[gpui::test]
fn set_13_an_unsaved_text_that_waits_gives_way_and_keeps_its_pictures(cx: &mut TestAppContext) {
    let h = setup(cx, "sig-waits", accounts);
    let page = fake_page();
    let (w, mut vcx) = open(cx);
    pane(&mut vcx, Pane::SignaturesCompose);
    // From below: an open editor moves the rows under it out of the window.
    for (row, text) in [(2, "<img src=\"fini-sig:three.png\">"), (1, "<b>Two</b>"), (0, "<img src=\"fini-sig:one.png\">")] {
        click(&mut vcx, &format!("sig-edit-{row}"));
        post(&page, &mut vcx, json!({"t": "change", "html": text}));
    }
    let pictures = |vcx: &mut VisualTestContext, removed: Option<&str>| {
        // As Fini asks: not from inside the window.
        let mut p = vcx.cx.update(|cx| sv::editor_pictures(cx, removed));
        p.sort();
        p
    };
    assert_eq!(pictures(&mut vcx, None), ["one.png", "three.png"], "the waiting one's too");
    h.shared.borrow_mut().settings.set_signature("a", "alias@example.com", "<i>Newer</i>").unwrap();
    vcx.update(|window, _| window.refresh());
    vcx.run_until_parked();
    click(&mut vcx, "sig-edit-1");
    assert_eq!(being_edited(w, &vcx), Some(("alias@example.com".into(), "<i>Newer</i>".into())));
    assert_eq!(pictures(&mut vcx, Some("a")), ["three.png"], "gone with its account");
    sv::sig_editor::set_host_factory(None);
}

/// A picture chosen after another signature was opened does not go into that one.
#[gpui::test]
fn set_13_a_picture_goes_only_into_the_signature_it_was_chosen_for(cx: &mut TestAppContext) {
    let h = setup(cx, "sig-late-picture", accounts);
    let page = fake_page();
    sv::sig_editor::set_image_picker(None);
    let file = h.dir.join("picked-logo.png");
    std::fs::write(&file, include_bytes!("../fixtures/signature-logo.png")).unwrap();
    for (late, fills) in [(false, 1), (true, 0)] {
        let (w, mut vcx) = open(cx);
        pane(&mut vcx, Pane::SignaturesCompose);
        click(&mut vcx, "sig-edit-0");
        post(&page, &mut vcx, json!({"t": "pick", "id": "p1"}));
        assert!(vcx.did_prompt_for_paths());
        if late {
            click(&mut vcx, "sig-edit-1");
        }
        page.evals.borrow_mut().clear();
        vcx.simulate_path_prompt_response(|_| Some(vec![file.clone()]));
        vcx.run_until_parked();
        assert_eq!(page.evals.borrow().iter().filter(|e| e.starts_with("fini.fill(")).count(), fills, "late: {late}");
        w.update(&mut vcx, |_, window, _| window.remove_window()).unwrap();
        vcx.run_until_parked();
    }
    sv::sig_editor::set_host_factory(None);
}

// ---- Every pane renders from the capture scene's settings (D147) -------------

#[gpui::test]
fn every_settings_pane_opens_from_the_capture_scene(cx: &mut TestAppContext) {
    for p in Pane::ALL {
        let id = p.id();
        let _h = setup(cx, &format!("pane-{id}"), |s| fini_app::design_capture::settings_pane(s, id));
        let (_w, mut vcx) = open(cx);
        assert!(has(&mut vcx, "settings-body"), "{id} body drawn");
        assert!(has(&mut vcx, &format!("pane-{id}")), "{id} tab drawn");
        vcx.update(|w, _| w.remove_window());
        cx.run_until_parked();
    }
}

#[gpui::test]
fn settings_panes_follow_their_frames(cx: &mut TestAppContext) {
    let _h = setup(cx, "panes-frames", |s| fini_app::design_capture::settings_pane(s, "inbox"));
    let (_w, mut vcx) = open(cx);
    // Views in the sidebar: one line, greyed until the sidebar follows it.
    assert!(has(&mut vcx, "views-summary"), "views summarised");
    click(&mut vcx, "views-summary");
    assert!(!has(&mut vcx, "view-important"), "greyed: the checklist stays closed");
    // A radio choice is a pop-up: its options appear only once opened.
    assert!(has(&mut vcx, "ctl-inbox.done_action"));
    assert!(!has(&mut vcx, "opt-inbox.done_action-1"), "options closed");
    click(&mut vcx, "ctl-inbox.done_action");
    assert!(has(&mut vcx, "opt-inbox.done_action-1"), "options open");
    // The shortcut table spans the pane under its label.
    pane(&mut vcx, Pane::Keyboard);
    let body = vcx.debug_bounds("settings-body").expect("body");
    let table = vcx.debug_bounds("shortcuts").expect("shortcuts");
    assert!(table.size.width > body.size.width * 0.8, "full width: {table:?} in {body:?}");
    // Accounts: the scene's three accounts are listed.
    pane(&mut vcx, Pane::Accounts);
    for id in ["deverge", "personal", "client"] {
        assert!(has(&mut vcx, &format!("account-row-{id}")), "{id} listed");
    }
}

#[gpui::test]
fn settings_tables_summarise_and_account_detail_uses_switches(cx: &mut TestAppContext) {
    let _h = setup(cx, "tables-summary", |s| fini_app::design_capture::settings_pane(s, "inbox"));
    let (_w, mut vcx) = open(cx);
    // Screener and keywords: one line each, opening to their tables.
    assert!(has(&mut vcx, "screener-summary") && !has(&mut vcx, "screener-deverge"));
    click(&mut vcx, "screener-summary");
    assert!(has(&mut vcx, "screener-deverge"), "checklist open");
    assert!(has(&mut vcx, "keywords-summary") && !has(&mut vcx, "kw-remove-0"));
    click(&mut vcx, "keywords-summary");
    assert!(has(&mut vcx, "kw-remove-0"), "keyword list open");
    // Account detail: switches, and Ownership as a pop-up.
    pane(&mut vcx, Pane::Accounts);
    click(&mut vcx, "account-row-deverge");
    assert!(has(&mut vcx, "acct-toggle-0"));
    assert!(has(&mut vcx, "ctl-ownership") && !has(&mut vcx, "ownership-client"));
    click(&mut vcx, "ctl-ownership");
    assert!(has(&mut vcx, "ownership-client"), "ownership options open");
    // Accent colour: swatches, clickable without opening anything.
    pane(&mut vcx, Pane::Appearance);
    click(&mut vcx, "opt-appearance.accent-1");
    assert_eq!(_h.shared.borrow().settings.get("appearance.accent"), Some(json!("Indigo")));
}

/// onboarding-add-account-provider-picker (D151): + opens the picker over
/// the whole Accounts pane: four 62 pt rows, Google selected with its
/// Continue button, the other three "coming later" (REQ-PRV-29) and not
/// selectable by key; Escape closes it.
#[gpui::test]
fn add_account_picker_follows_the_onboarding_frame(cx: &mut TestAppContext) {
    let _h = setup(cx, "picker-frame", |_| {});
    let (h, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    assert!(has(&mut vcx, "accounts-list"));
    click(&mut vcx, "account-add");
    assert!(has(&mut vcx, "add-picker"));
    assert!(!has(&mut vcx, "accounts-list"), "the picker takes the whole pane");
    for k in ["gmail", "microsoft", "jmap", "imap"] {
        let b = vcx.debug_bounds(sel(format!("add-tile-{k}"))).unwrap_or_else(|| panic!("{k} row"));
        assert_eq!(f32::from(b.size.height), 62., "{k}");
    }
    let g = vcx.debug_bounds(sel("add-tile-gmail".into())).unwrap();
    let m = vcx.debug_bounds(sel("add-tile-microsoft".into())).unwrap();
    assert!(f32::from(m.origin.y) > f32::from(g.origin.y) + 62., "a list, not a row of tiles");
    assert!(f32::from(g.size.width) > 500., "rows run the pane's width: {g:?}");
    assert!(has(&mut vcx, "add-continue"));
    let selected = |vcx: &mut VisualTestContext| h.update(vcx, |v, _, _| v.adding.as_ref().map(|a| a.selected)).unwrap();
    assert_eq!(selected(&mut vcx), Some(0), "Google selected");
    let tiles = h.update(&mut vcx, |v, _, _| v.adding.as_ref().unwrap().tiles.iter().map(|t| (t.enabled, t.badge)).collect::<Vec<_>>()).unwrap();
    assert_eq!(tiles.iter().filter(|t| t.0).count(), 1, "only Google in M1");
    assert!(tiles.iter().filter(|t| !t.0).all(|t| t.1 == Some("coming later")));
    vcx.simulate_keystrokes("2");
    assert_eq!(selected(&mut vcx), Some(0), "Microsoft is coming later: 2 does not select it");
    vcx.simulate_keystrokes("down");
    assert_eq!(selected(&mut vcx), Some(0), "↓ stays on the one enabled row");
    vcx.simulate_keystrokes("escape");
    assert!(h.update(&mut vcx, |v, _, _| v.adding.is_none()).unwrap(), "Escape closes the picker");
}

/// The onboarding capture scenes draw headless before any capture (D151):
/// the picker, and the waiting step with REQ-PRV-04's base scopes only.
#[gpui::test]
fn add_account_capture_scenes_draw_headless(cx: &mut TestAppContext) {
    for state in ["picker", "waiting"] {
        let _h = setup(cx, &format!("add-{state}"), |s| fini_app::design_capture::settings_pane(s, "accounts"));
        let (h, mut vcx) = open(cx);
        h.update(&mut vcx, |v, _, cx| {
            fini_app::design_capture::add_account(v, state);
            cx.notify();
        })
        .unwrap();
        vcx.run_until_parked();
        let want = if state == "picker" { "add-picker" } else { "add-waiting" };
        assert!(has(&mut vcx, want), "{state}: {want} drawn");
        if state == "waiting" {
            assert!(has(&mut vcx, "add-waiting-details"));
        }
        vcx.update(|w, _| w.remove_window());
        cx.run_until_parked();
    }
}

/// P6 (D159): Settings › Accounts is the settings-accounts frame. The window
/// is 900 pt; the chosen account's settings are full-width rows (40 pt in,
/// 820 pt wide) in the frame's order with a Status row; the account chooser
/// sits under the last row and switches the rows to another account.
#[gpui::test]
fn p6_accounts_pane_is_full_width_rows_with_status_and_a_chooser_below(cx: &mut TestAppContext) {
    let h = setup(cx, "p6", accounts);
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    let keys = [
        "description", "colour", "ownership", "include-in-unified-views", "sync-this-account", "send-as-addresses",
        "screen-first-time-senders", "default-from-address", "oauth-client", "status", "re-authenticate-", "full-resync-", "revoke-access-and-remove-",
    ];
    let mut last_bottom = 0.0f32;
    for k in keys {
        let r = vcx.debug_bounds(sel(format!("set-row-{k}"))).unwrap_or_else(|| panic!("{k} row drawn"));
        assert!((f32::from(r.origin.x) - 40.).abs() < 1. && (f32::from(r.size.width) - 820.).abs() < 1., "{k}: full width {r:?}");
        assert!(f32::from(r.origin.y) >= last_bottom - 0.5, "{k}: in the frame's order");
        last_bottom = f32::from(r.origin.y + r.size.height);
    }
    assert!(!has(&mut vcx, "accounts-list") || {
        let list = vcx.debug_bounds("accounts-list").unwrap();
        f32::from(list.origin.y) >= last_bottom
    }, "the chooser is below the rows, not beside them");
    // Status: the engine is not running in this test, and says so.
    assert!(has(&mut vcx, "account-status"));
    let a = h.shared.borrow().settings.account("a").unwrap().clone();
    assert_eq!(sv::account_status(&a), "Gmail: not connected");
    let mut off = a.clone();
    off.sync_enabled = false;
    assert_eq!(sv::account_status(&off), "Stored as off, but still syncs in this version. Gmail: not connected");
    // The switch is greyed: nothing in this version stops an account's sync.
    click(&mut vcx, "acct-toggle-1");
    assert!(h.shared.borrow().settings.account("a").unwrap().sync_enabled, "a click changes nothing");
    // The chooser switches the rows to another account: IMAP has aliases.
    assert!(has(&mut vcx, "send-as-refresh"), "Gmail's send-as is read from the provider");
    click(&mut vcx, "account-row-i");
    assert!(has(&mut vcx, "field-NewAlias--i--") && !has(&mut vcx, "send-as-refresh"), "IMAP's aliases are typed in");
    // + and − and Restore Defaults live in the chooser.
    assert!(has(&mut vcx, "account-add") && has(&mut vcx, "account-remove") && has(&mut vcx, "restore-defaults"));
}

/// The macOS text-editing keys in the settings search and in a settings
/// text field (D164).
#[gpui::test]
fn settings_fields_take_the_macos_text_keys(cx: &mut TestAppContext) {
    let _h = setup(cx, "textkeys", |_| {});
    let (sh, mut vcx) = open(cx);
    crate::text_keys::single_line(&mut vcx, "settings search", &mut |c| sh.read_with(c, |v, _| v.query.to_string()).unwrap());
    pane(&mut vcx, Pane::Keyboard);
    click(&mut vcx, "field-ShortcutFilter");
    crate::text_keys::single_line(&mut vcx, "shortcut filter", &mut |c| sh.read_with(c, |v, _| v.editing.as_ref().map(|(_, b)| b.to_string()).unwrap_or_default()).unwrap());
}

/// Lock and Touch ID do nothing in this version: greyed, they say so, and
/// neither a click nor the keyboard changes them.
#[gpui::test]
fn set_16_lock_and_touch_id_are_greyed(cx: &mut TestAppContext) {
    let h = setup(cx, "lockgrey", |_| {});
    let (sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::PrivacySecurity);
    let before = h.shared.borrow().settings.privacy.clone();
    let keys = ["privacy.lock_after", "privacy.touch_id"];
    for key in keys {
        assert_eq!(fini_app::settings::schema::control(key).unwrap().help, Some("Not in this version yet"));
        click(&mut vcx, &format!("ctl-{key}"));
    }
    assert!(!has(&mut vcx, "opt-privacy.lock_after-1"), "its menu does not open");
    let mut reached = 0;
    for _ in 0..40 {
        vcx.simulate_keystrokes("tab");
        let at = sh.read_with(&vcx, |v, _| v.kb_control().and_then(|c| c.key)).unwrap();
        if at.is_some_and(|k| keys.contains(&k)) {
            reached += 1;
            vcx.simulate_keystrokes("space right left");
        }
    }
    assert!(reached >= 2, "the keyboard reaches them");
    assert!(h.shared.borrow().settings.privacy == before);
}

/// "When unlocked" is no longer offered. A file that holds it shows Always,
/// and is not rewritten; another change keeps the stored word.
#[gpui::test]
fn set_15_a_stored_when_unlocked_shows_always_and_stays_in_the_file(cx: &mut TestAppContext) {
    let h = setup(cx, "unlocked", |_| {});
    let path = h.dir.join("settings.json");
    let text = r#"{ "notify": { "preview": "unlocked" } }"#;
    std::fs::write(&path, text).unwrap();
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    let c = fini_app::settings::schema::control("notify.preview").unwrap();
    assert_eq!(h.shared.borrow().settings.notify.preview, "unlocked", "read");
    assert_eq!(c.value_title(&h.shared.borrow().settings), Some("Always"));
    assert_eq!(c.options().into_iter().map(|(_, t)| t).collect::<Vec<_>>(), ["Always", "Never"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "the file is left alone");
    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Notifications);
    click(&mut vcx, "ctl-notify.quiet_hours.enabled");
    assert_eq!(file(&h)["notify"]["preview"], json!("unlocked"));
    click(&mut vcx, "ctl-notify.preview");
    click(&mut vcx, "opt-notify.preview-1");
    assert_eq!(file(&h)["notify"]["preview"], json!("never"));
}

/// Every control nothing acts on yet is drawn greyed, says so, and changes
/// nothing for the mouse; every other one is drawn live.
#[gpui::test]
fn set_03_controls_nothing_reads_are_greyed_and_a_click_changes_nothing(cx: &mut TestAppContext) {
    let h = setup(cx, "greyed", accounts);
    let (sh, mut vcx) = open(cx);
    let before = h.shared.borrow().settings.clone();
    let mut greyed = 0;
    for p in Pane::ALL {
        pane(&mut vcx, p);
        assert_eq!(has(&mut vcx, "settings-pane-note"), p == Pane::AgentsMcp, "{p:?}: the pane's line");
        for c in fini_app::settings::schema::controls(p) {
            let id = format!("greyed-{}", c.row_id());
            let fixed = c.key == Some("privacy.block_trackers");
            assert_eq!(has(&mut vcx, &id), c.not_yet || fixed, "{p:?} › {}", c.label);
            if !c.not_yet {
                continue;
            }
            greyed += 1;
            match p {
                Pane::AgentsMcp => assert_eq!(c.help, None, "{}: said once, above the rows", c.label),
                _ => assert_eq!(c.help, Some("Not in this version yet"), "{}", c.label),
            }
            // Across the control, so that every segment and both steps are tried.
            let b = vcx.debug_bounds(sel(id)).unwrap();
            for i in 1..12 {
                let at = gpui::point(b.origin.x + b.size.width * (i as f32 / 12.), b.center().y);
                vcx.simulate_click(at, Modifiers::none());
            }
            vcx.run_until_parked();
            let opened = sh.read_with(&vcx, |v, _| (v.open_popup.clone(), v.rule.is_some(), v.editing.is_some())).unwrap();
            assert_eq!(opened, (None, false, false), "{} opens nothing", c.label);
        }
    }
    assert!(greyed > 80, "only {greyed} greyed");
    assert!(has(&mut vcx, "settings-body"));
    let mut after = h.shared.borrow().settings.clone();
    after.extra = before.extra.clone(); // the pane Settings remembers
    assert_eq!(serde_json::to_value(&after).unwrap(), serde_json::to_value(&before).unwrap());
    pane(&mut vcx, Pane::Accounts);
    assert!(has(&mut vcx, "accounts-not-yet"), "one line under the accounts");
}

/// The keyboard changes no greyed control, and what is stored for one stays.
#[gpui::test]
fn set_03_the_keyboard_changes_no_greyed_control(cx: &mut TestAppContext) {
    let h = setup(cx, "greyedkeys", |s| {
        s.set("compose.default_reply", json!("reply_all")).unwrap();
        s.set("mcp.enabled", json!(true)).unwrap();
        s.set("inbox.undo_depth", json!(120)).unwrap();
    });
    let (sh, mut vcx) = open(cx);
    let mut tried = std::collections::BTreeSet::new();
    for p in Pane::ALL {
        pane(&mut vcx, p);
        let n = sh.read_with(&vcx, |v, _| v.kb_controls().len()).unwrap();
        for _ in 0..n {
            vcx.simulate_keystrokes("tab");
            let c = sh.read_with(&vcx, |v, _| v.kb_control()).unwrap().unwrap();
            if !c.not_yet {
                continue;
            }
            let key = c.key.unwrap();
            let before = h.shared.borrow().settings.get(key);
            for k in ["space", "right", "left", "left"] {
                vcx.simulate_keystrokes(k);
                assert_eq!(h.shared.borrow().settings.get(key), before, "{key} after {k}");
            }
            tried.insert(key);
        }
        vcx.simulate_keystrokes("escape");
    }
    let all: std::collections::BTreeSet<_> = fini_app::settings::schema::CONTROLS.iter().filter(|c| c.not_yet && c.kind != fini_app::settings::schema::Kind::Text).filter_map(|c| c.key).collect();
    assert_eq!(tried, all, "every greyed control the keyboard reaches was tried");
    // A live change saves the file with the stored values in it.
    pane(&mut vcx, Pane::Appearance);
    click(&mut vcx, "opt-appearance.density-0");
    let f = file(&h);
    assert_eq!((&f["compose"]["default_reply"], &f["mcp"]["enabled"], &f["inbox"]["undo_depth"]), (&json!("reply_all"), &json!(true), &json!(120)));
}

/// A search shows no dead button for a setting that belongs to an account.
#[gpui::test]
fn set_05_a_search_draws_account_settings_as_a_pointer_to_their_pane(cx: &mut TestAppContext) {
    let _h = setup(cx, "searchacct", accounts);
    let (_sh, mut vcx) = open(cx);
    vcx.simulate_input("resync");
    vcx.run_until_parked();
    assert!(has(&mut vcx, "search-pane-accounts") && has(&mut vcx, "search-pane-advanced"));
    assert!(!has(&mut vcx, "btn-set-row-full-resync-"), "no button that does nothing");
    assert!(has(&mut vcx, "greyed-set-row-full-resync-all-accounts-"), "the greyed one stays greyed");
}

/// "Show shortcut bar" reaches the windows that are already open. One whose
/// bar was switched with its own command keeps that until the setting changes.
#[gpui::test]
fn set_02_the_shortcut_bar_follows_its_setting_in_open_windows(cx: &mut TestAppContext) {
    let h = setup(cx, "shortcut-bar", |_| {});
    let main: Vec<WindowHandle<MainView>> = (0..2)
        .map(|_| {
            let s = h.shared.clone();
            cx.add_window(move |window, cx| MainView::new(WindowModel::new(s, WindowKind::Viewer), None, window, cx))
        })
        .collect();
    let bars = |cx: &mut TestAppContext| -> Vec<bool> {
        cx.run_until_parked();
        main.iter().map(|w| has(&mut VisualTestContext::from_window((*w).into(), cx), "footer")).collect()
    };
    // Settings' own loop reads the file: what a person edits by hand arrives there.
    let by_hand = |cx: &mut TestAppContext, on: bool| {
        let mut v = file(&h);
        v["view"]["footer"] = json!(on);
        std::fs::write(h.dir.join("settings.json"), v.to_string()).unwrap();
        cx.executor().advance_clock(Duration::from_millis(600));
    };
    let menu_shows_bar = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let bar = cx.global::<app::FiniGlobal>().last_menus.as_ref().unwrap();
            let v = format!("{bar:?}");
            v.contains("Hide Shortcut Bar")
        })
    };
    assert_eq!(bars(cx), [true, true]);

    let (_sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Keyboard);
    click(&mut vcx, "ctl-view.footer");
    assert_eq!(file(&h)["view"]["footer"], json!(false));
    assert_eq!(bars(cx), [false, false], "switched off in Settings");

    main[0].update(cx, |v, window, cx| {
        window.activate_window();
        v.run("fini.view.shortcut_bar", None, window, cx);
        cx.notify();
    })
    .unwrap();
    assert_eq!(bars(cx), [true, false], "the command is for its own window");
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.update(|cx| cx.refresh_windows());
    assert_eq!(bars(cx), [true, false], "and it lasts while the setting stays");
    h.shared.borrow_mut().settings.density = Density::Compact;
    cx.executor().advance_clock(Duration::from_millis(600));
    assert_eq!(bars(cx), [true, false], "also when another setting changes");

    by_hand(cx, true);
    assert_eq!(bars(cx), [true, true]);
    assert!(menu_shows_bar(cx), "the View menu agrees");
    by_hand(cx, false);
    assert_eq!(bars(cx), [false, false], "the setting changed, so it wins in both");
    assert!(!menu_shows_bar(cx), "the View menu follows without a command");
}

// ------------------------------------------------------------- questions from the keyboard

fn keys(vcx: &mut VisualTestContext, k: &str) {
    vcx.simulate_keystrokes(k);
    vcx.run_until_parked();
}

#[gpui::test]
fn remove_account_is_never_one_enter_away(cx: &mut TestAppContext) {
    let h = setup(cx, "remove-keys", accounts);
    let n = h.shared.borrow().settings.accounts.len();
    let (_, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    for k in ["enter", "escape"] {
        click(&mut vcx, "account-remove");
        assert!(has(&mut vcx, "ring-remove-cancel"), "Cancel is the default");
        // Nothing typed reaches the search field or the panes behind.
        keys(&mut vcx, "x down cmd-]");
        assert!(has(&mut vcx, "remove-confirm"));
        keys(&mut vcx, k);
        assert!(!has(&mut vcx, "remove-confirm"), "{k}");
        assert_eq!(h.shared.borrow().settings.accounts.len(), n, "{k}");
    }
    click(&mut vcx, "account-remove");
    keys(&mut vcx, "tab");
    assert!(has(&mut vcx, "ring-remove-confirm-button"));
}

#[gpui::test]
fn add_account_answers_to_tab_and_escape(cx: &mut TestAppContext) {
    use fini_app::accounts::Step;
    let _h = setup(cx, "add-keys", accounts);
    let (sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    click(&mut vcx, "account-add");
    assert!(has(&mut vcx, "ring-add-continue"));
    keys(&mut vcx, "tab enter");
    assert!(sh.update(&mut vcx, |v, _, _| v.adding.is_none()).unwrap(), "Tab to Cancel, Enter");
    // While the browser is open, Enter must not break off the sign-in.
    let step = |vcx: &mut VisualTestContext, s: Step| {
        sh.update(vcx, |v, _, cx| {
            let mut a = fini_app::accounts::AddAccount::new();
            a.step = s;
            v.adding = Some(a);
            cx.notify();
        })
        .unwrap();
        vcx.run_until_parked();
    };
    step(&mut vcx, Step::Waiting { account: "a3".into() });
    keys(&mut vcx, "enter");
    assert!(sh.update(&mut vcx, |v, _, _| v.adding.is_some()).unwrap());
    keys(&mut vcx, "escape");
    assert!(sh.update(&mut vcx, |v, _, _| v.adding.is_none()).unwrap());
    // In a field, Escape and Enter are the field's first.
    step(&mut vcx, Step::Client { client_id: String::new(), client_secret: String::new() });
    assert!(has(&mut vcx, "ring-add-client-continue"));
    keys(&mut vcx, "escape");
    assert!(sh.update(&mut vcx, |v, _, _| v.adding.is_none()).unwrap());
}

#[gpui::test]
fn a_new_rule_is_previewed_with_enter_and_dropped_with_escape(cx: &mut TestAppContext) {
    let _h = setup(cx, "rule-keys", |_| {});
    let (sh, mut vcx) = open(cx);
    pane(&mut vcx, Pane::InboxTriage);
    // Its button is greyed until rules can be saved.
    sh.update(&mut vcx, |v, _, cx| {
        v.rule = Some(fini_app::settings::rules::RuleDraft { field: fini_app::settings::rules::Field::Header, header: "List-Id".into(), value: String::new(), class: MailClass::Notification });
        cx.notify();
    })
    .unwrap();
    vcx.run_until_parked();
    assert!(has(&mut vcx, "ring-rule-preview"));
    keys(&mut vcx, "enter");
    assert!(sh.update(&mut vcx, |v, _, _| v.preview.is_some()).unwrap(), "previewed");
    keys(&mut vcx, "escape");
    assert!(sh.update(&mut vcx, |v, _, _| v.rule.is_none() && v.preview.is_none()).unwrap());
}

/// The question before a removal says what is only on this Mac, and only
/// then. Enter is Cancel.
#[gpui::test]
fn sec_29_remove_account_names_unsent_text(cx: &mut TestAppContext) {
    let h = setup(cx, "remove-unsent", accounts);
    let n = h.shared.borrow().settings.accounts.len();
    let (_, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    click(&mut vcx, "account-remove");
    assert!(!has(&mut vcx, "remove-unsent"));
    keys(&mut vcx, "escape");
    let eng = fini_app::compose::engine(&h.shared);
    {
        let mut e = eng.borrow_mut();
        for a in ["a", "b"] {
            let id = e.new_message(&a.into());
            e.get_mut(id).unwrap().body = "Only here".into();
            e.edited(id);
        }
    }
    click(&mut vcx, "account-remove");
    assert!(has(&mut vcx, "remove-unsent"));
    keys(&mut vcx, "enter");
    assert!(!has(&mut vcx, "remove-confirm"));
    assert_eq!(h.shared.borrow().settings.accounts.len(), n);
    assert_eq!(eng.borrow().composers.len(), 2);
}

/// It asks about each file that was set aside with a part nobody can assign (D275), and
/// keeps it unless the person says otherwise. Tab reaches both answers.
#[gpui::test]
fn sec_29_remove_account_asks_about_files_set_aside(cx: &mut TestAppContext) {
    let h = setup(cx, "remove-copies", accounts);
    for n in [1, 3] {
        std::fs::write(h.dir.join(format!("drafts.unreadable-{n}.json")), "not a list").unwrap();
    }
    std::fs::write(h.dir.join("outbox-2.unreadable-1.json"), "{\"key\":\"k\",\"account\":\"b\"}\n").unwrap();
    let (_, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    let chosen = || h.shared.borrow().unassigned["a"].to_delete().into_iter().map(|f| f.name).collect::<Vec<_>>();
    click(&mut vcx, "account-remove");
    assert!(has(&mut vcx, "remove-copy-0") && has(&mut vcx, "remove-copy-1") && !has(&mut vcx, "remove-copy-2"));
    assert!(chosen().is_empty(), "Keep it");
    click(&mut vcx, "copy-delete-1");
    assert_eq!(chosen(), ["drafts.unreadable-3.json"]);
    click(&mut vcx, "copy-keep-1");
    assert!(chosen().is_empty());
    // From Cancel: Revoke and Remove, then the first file's answers.
    keys(&mut vcx, "tab tab tab enter");
    assert_eq!(chosen(), ["drafts.unreadable-1.json"]);
    keys(&mut vcx, "escape");
    assert!(!has(&mut vcx, "remove-confirm"));
    click(&mut vcx, "account-remove");
    assert!(chosen().is_empty(), "a new question");
    keys(&mut vcx, "enter");
    assert!(!has(&mut vcx, "remove-confirm"), "Enter is Cancel");
    assert!(h.dir.join("drafts.unreadable-1.json").exists());
}

/// So does it for a signature with content, and only then (D203).
#[gpui::test]
fn sec_29_remove_account_names_its_signature(cx: &mut TestAppContext) {
    let h = setup(cx, "remove-signature", accounts);
    let (_, mut vcx) = open(cx);
    pane(&mut vcx, Pane::Accounts);
    click(&mut vcx, "account-remove");
    assert!(has(&mut vcx, "remove-confirm") && !has(&mut vcx, "remove-signatures"), "an empty one is not named");
    keys(&mut vcx, "escape");
    h.shared.borrow_mut().settings.set_signature("a", "pat@example.com", "<b>Pat</b>").unwrap();
    let before = h.shared.borrow().settings.clone();
    click(&mut vcx, "account-remove");
    assert!(has(&mut vcx, "remove-signatures"));
    keys(&mut vcx, "enter");
    assert!(!has(&mut vcx, "remove-confirm"));
    assert_eq!(h.shared.borrow().settings, before);
}

/// + says why no account can be added. Only a run with nothing to connect with
/// says that it is the build (D270).
#[gpui::test]
fn sec_05_adding_an_account_says_why_it_cannot(cx: &mut TestAppContext) {
    use fini_app::accounts::{not_available, NoConnector};
    let h = setup(cx, "storage-words", |_| {});
    let (sh, mut vcx) = open(cx);
    let mut says = || {
        pane(&mut vcx, Pane::Accounts);
        click(&mut vcx, "account-add");
        click(&mut vcx, "add-tile-gmail");
        let said = sh.read_with(&vcx, |v, _| v.error.clone()).unwrap();
        click(&mut vcx, "add-cancel");
        said
    };
    assert_eq!(says().as_deref(), Some("Accounts cannot be added in this build"));
    for why in [NoConnector::KeyMissing, NoConnector::Keychain, NoConnector::Store] {
        not_available(&h.shared, why);
        assert_eq!(says().as_deref(), Some(why.says()));
    }
}
