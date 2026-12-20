//! D169 (sidebar-only navigation) and D170 (unread dot, fade and account
//! stripe), rendered through GPUI: the sidebar's lit row names the list
//! shown, the bar over a mail list only filters it (All · Unread), an empty
//! list keeps its bar, and a row says unread with a dot, weight and a tint
//! while the account colour is a stripe at its edge. Light, dark and Compact.

use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::{Mailbox, View};
use fini_app::theme::{AccentRole, Density, Theme, ThemeMode};
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_app::views::probe;
use fini_core::class::MailClass::{Important, Marketing, Notification};
use fini_core::ids::AccountId;
use fini_core::label::Label;
use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;

/// Two accounts; in each of Important and Notifications one unread thread
/// and one read; Marketing read only, so its Unread is empty.
fn mailbox() -> Mailbox {
    Builder::default()
        .account("me", "ME", "pat@example.com")
        .account("dev", "DEV", "pat@deverge.example")
        .thread("me", "t-mia", "Mia Chen", "Dinner Saturday?", Important, &[])
        .at("t-mia", 6_000_000)
        .thread("dev", "t-xero", "Xero", "BAS is ready to lodge", Important, &[])
        .at("t-xero", 5_000_000)
        .without("t-xero", &[Label::Unread])
        .thread("dev", "t-ci", "GitHub", "CI failed on main", Notification, &[Label::Important])
        .at("t-ci", 4_000_000)
        .thread("me", "t-linear", "Linear", "Weekly digest", Notification, &[])
        .at("t-linear", 3_000_000)
        .without("t-linear", &[Label::Unread])
        .thread("me", "t-sale", "Shop", "Winter sale", Marketing, &[])
        .at("t-sale", 2_000_000)
        .without("t-sale", &[Label::Unread])
        .build()
}

fn open(cx: &mut TestAppContext, mb: Mailbox) -> (gpui::Entity<MainView>, &mut VisualTestContext, SharedRef) {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    // Read state changes only when a test says so: the reader's mark-read
    // on open would otherwise read the cursor's row as soon as it draws.
    fini_app::reader::configure(|s| s.mark_read = fini_render::readstate::MarkRead::Manually);
    let s3 = shared.clone();
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.run_until_parked();
    (view, vcx, shared)
}

fn go(view: &gpui::Entity<MainView>, vcx: &mut VisualTestContext, v: View) {
    view.update(vcx, |m, cx| {
        m.model.go(v);
        cx.notify();
    });
    vcx.run_until_parked();
}

fn click(vcx: &mut VisualTestContext, sel: &str) {
    let at = vcx.debug_bounds(Box::leak(sel.to_string().into_boxed_str())).unwrap_or_else(|| panic!("{sel} drawn")).center();
    vcx.simulate_click(at, Modifiers::default());
    vcx.run_until_parked();
}

fn has(vcx: &mut VisualTestContext, sel: String) -> bool {
    vcx.debug_bounds(Box::leak(sel.into_boxed_str())).is_some()
}

/// The sidebar rows that are lit, by view.
fn lit(m: &WindowModel) -> Vec<View> {
    m.sidebar().into_iter().filter_map(|(_, v)| v).filter(|v| m.sidebar_lit(Some(v))).collect()
}

/// D169: the sidebar is the only navigation. Each list is its own row and
/// the lit one; its bar has All and Unread only, Unread counts and keeps the
/// list's unread mail, and neither tab leaves the view.
#[gpui::test]
fn win_22_tri_28_sidebar_names_the_list_and_the_bar_only_filters_it(cx: &mut TestAppContext) {
    let (view, vcx, shared) = open(cx, mailbox());
    // Agent drafts is a sidebar row, directly under the Screener.
    let order: Vec<View> = view.read_with(vcx, |v, _| v.model.sidebar().into_iter().filter_map(|(_, v)| v).collect());
    let at = order.iter().position(|v| *v == View::Screener).unwrap();
    assert_eq!(order.get(at + 1), Some(&View::AgentDrafts), "{order:?}");
    assert!(has(vcx, "sidebar-item-agent-drafts".into()), "Agent drafts row drawn");
    for v in [View::Inbox, View::Important, View::Other, View::Notifications, View::Marketing, View::AgentDrafts] {
        go(&view, vcx, v.clone());
        view.read_with(vcx, |m, _| assert_eq!(lit(&m.model), vec![v.clone()], "{v:?}: the lit row names the list"));
        // All and Unread, nothing else.
        assert!(has(vcx, "list-tab-0".into()) && has(vcx, "list-tab-1".into()), "{v:?}: All and Unread");
        assert!(!has(vcx, "list-tab-2".into()), "{v:?}: no third tab");
        let (unread, rows) = view.read_with(vcx, |m, _| {
            let s = m.model.shared.borrow();
            (s.mailbox.unread_in(&v, &m.model.filter), m.model.rows().into_iter().filter(|r| !r.critical_band).count())
        });
        // Unread's count is the list's unread mail, drawn when there is some.
        assert_eq!(has(vcx, "list-tab-count-1".into()), unread > 0, "{v:?}: Unread count shown iff unread mail");
        assert!(!has(vcx, "list-tab-count-0".into()), "{v:?}: All carries no count");
        click(vcx, "list-tab-1");
        view.read_with(vcx, |m, _| {
            assert_eq!(m.model.view, v, "{v:?}: Unread stays in the view");
            assert!(m.model.unread_only);
            assert_eq!(lit(&m.model), vec![v.clone()], "{v:?}: the sidebar does not move");
            let s = m.model.shared.borrow();
            let list: Vec<_> = m.model.rows().into_iter().filter(|r| !r.critical_band).collect();
            assert_eq!(list.len(), unread, "{v:?}: Unread lists its unread mail");
            assert!(list.iter().all(|r| s.mailbox.is_unread(&r.thread)), "{v:?}: only unread rows");
        });
        // An empty list keeps its bar, the card under it.
        if unread == 0 {
            assert!(has(vcx, "empty-state".into()), "{v:?}: the empty card");
            let bar = vcx.debug_bounds("list-tab-1").expect("bar kept over the empty list");
            let card = vcx.debug_bounds("empty-state").unwrap();
            assert!(bar.origin.y + bar.size.height <= card.origin.y, "{v:?}: the bar sits above the card");
        }
        click(vcx, "list-tab-0");
        view.read_with(vcx, |m, _| {
            assert_eq!(m.model.view, v);
            assert!(!m.model.unread_only);
            assert_eq!(m.model.rows().into_iter().filter(|r| !r.critical_band).count(), rows, "{v:?}: All brings every row back");
        });
    }
    // Agent drafts is empty in M1: the bar stays over its empty card.
    go(&view, vcx, View::AgentDrafts);
    assert!(has(vcx, "empty-state".into()) && has(vcx, "list-tab-0".into()), "the empty Agent drafts list keeps its bar");
    // A list opens on All.
    go(&view, vcx, View::Notifications);
    click(vcx, "list-tab-1");
    go(&view, vcx, View::Important);
    view.read_with(vcx, |m, _| assert!(!m.model.unread_only, "another list opens on All"));
    // G O cycles Other › Notifications › Marketing and the lit row follows.
    for want in [View::Other, View::Notifications, View::Marketing, View::Other] {
        view.update(vcx, |m, cx| {
            m.model.run("fini.go_to.other");
            cx.notify();
        });
        vcx.run_until_parked();
        view.read_with(vcx, |m, _| {
            assert_eq!(m.model.view, want);
            assert_eq!(lit(&m.model), vec![want.clone()], "G O lights {want:?}");
        });
    }
    // The Critical lane has no row: the Inbox row, which carries its chip, is lit.
    go(&view, vcx, View::Critical);
    view.read_with(vcx, |m, _| assert_eq!(lit(&m.model), vec![View::Inbox]));
    // The Screener keeps its own tabs.
    go(&view, vcx, View::Screener);
    assert!(has(vcx, "list-tab-2".into()), "Screener: New senders / Allowed / Blocked");
    drop(shared);
}

/// Unread at the cursor: opening a thread under Unread marks it read, and it
/// stays in the list until the cursor leaves it (D169).
#[gpui::test]
fn win_22_unread_keeps_the_open_thread_until_the_cursor_moves(cx: &mut TestAppContext) {
    let mb = Builder::default()
        .account("me", "ME", "pat@example.com")
        .thread("me", "t-a", "A", "First", Important, &[])
        .at("t-a", 3_000)
        .thread("me", "t-b", "B", "Second", Important, &[])
        .at("t-b", 2_000)
        .thread("me", "t-c", "C", "Third", Important, &[])
        .at("t-c", 1_000)
        .build();
    let (view, vcx, shared) = open(cx, mb);
    go(&view, vcx, View::Important);
    view.update(vcx, |m, _| {
        m.model.set_unread_only(true);
        m.model.put_cursor(0);
    });
    // Reading A marks it read; the reader keeps it.
    shared.borrow_mut().mailbox.mark_read_quietly(&[fini_core::ids::ThreadId::new("t-a")]);
    view.read_with(vcx, |m, _| {
        assert_eq!(m.model.focused_thread().unwrap().as_str(), "t-a");
        assert_eq!(m.model.rows().len(), 3, "the open thread stays");
    });
    view.update(vcx, |m, _| {
        m.model.run("fini.next");
        m.model.settle_cursor();
    });
    view.read_with(vcx, |m, _| {
        assert_eq!(m.model.focused_thread().unwrap().as_str(), "t-b", "the cursor moved to B");
        let ids: Vec<_> = m.model.rows().into_iter().map(|r| r.thread.as_str().to_string()).collect();
        assert_eq!(ids, vec!["t-b", "t-c"], "A left once the cursor did");
    });
}

/// D170 at every look the row has: light, dark and Compact. The unread row
/// has the accent dot, a 700 sender and a 600 subject in text.primary; the
/// read row no dot, a 400 sender in text.secondary, a text.secondary subject
/// and a text.tertiary snippet; both carry the account stripe with two
/// accounts in view, and neither with one.
#[gpui::test]
fn tri_02_app_06_unread_dot_fade_and_account_stripe(cx: &mut TestAppContext) {
    let (view, vcx, shared) = open(cx, mailbox());
    for (mode, density) in [(ThemeMode::Light, Density::Comfortable), (ThemeMode::Dark, Density::Comfortable), (ThemeMode::Light, Density::Compact)] {
        {
            let mut s = shared.borrow_mut();
            s.settings.theme = mode;
            s.settings.density = density;
        }
        view.update(vcx, |m, cx| {
            m.model.filter.clear();
            m.model.go(View::Inbox);
            m.model.go(View::Important);
            cx.notify();
        });
        vcx.update(|w, _| w.refresh());
        probe::clear();
        vcx.run_until_parked();
        let t: Theme = shared.borrow().theme();
        let ctx = format!("{mode:?} {density:?}");
        let (u, r) = view.read_with(vcx, |m, _| {
            let rows = m.model.rows();
            let at = |id: &str| rows.iter().position(|r| r.thread.as_str() == id).unwrap();
            (at("t-mia"), at("t-xero"))
        });
        // Put the cursor on neither row, so both draw their own background.
        view.update(vcx, |m, cx| {
            m.model.cursor = 99;
            cx.notify();
        });
        vcx.run_until_parked();
        let hex = |name: &str| probe::hex(t.hsla(name));
        let style = |sel: String| probe::text_style(&sel).unwrap_or_else(|| panic!("{sel} probed"));
        // The leading slot: the unread dot only.
        assert!(has(vcx, format!("row-unread-{u}")), "{ctx}: unread dot");
        assert!(!has(vcx, format!("row-unread-{r}")), "{ctx}: no dot on a read row");
        // Sender: unread 700 primary, read 400 secondary.
        let (su, sr) = (style(format!("row-sender-{u}")), style(format!("row-sender-{r}")));
        assert_eq!((su.weight, su.colour.as_deref()), (Some(700.), Some(hex("text.primary").as_str())), "{ctx}: unread sender");
        assert_eq!((sr.weight, sr.colour.as_deref()), (Some(400.), Some(hex("text.secondary").as_str())), "{ctx}: read sender");
        if t.metrics().snippet_lines > 0 {
            let (ju, jr) = (style(format!("row-subject-{u}")), style(format!("row-subject-{r}")));
            assert_eq!((ju.weight, ju.colour.as_deref()), (Some(600.), Some(hex("text.primary").as_str())), "{ctx}: unread subject");
            assert_eq!((jr.weight, jr.colour.as_deref()), (Some(400.), Some(hex("text.secondary").as_str())), "{ctx}: read subject");
            assert_eq!(style(format!("row-snippet-{u}")).colour.as_deref(), Some(hex("text.secondary").as_str()), "{ctx}: unread snippet");
            assert_eq!(style(format!("row-snippet-{r}")).colour.as_deref(), Some(hex("text.tertiary").as_str()), "{ctx}: read snippet fades");
        } else {
            assert!(probe::text_style(&format!("row-subject-{u}")).is_none(), "{ctx}: Compact has no subject line");
        }
        // The unread tint is its own colour: not the selected fill, not hover, not the window.
        let tint = t.accent(AccentRole::UnreadRow);
        for other in [t.accent(AccentRole::Selection), t.c("bg.row.hover"), t.c("bg.window"), t.c("bg.row.selected.inactive")] {
            assert_ne!(tint, other, "{ctx}: unread tint distinct");
        }
        assert!(fini_app::theme::color::delta_e00(tint, t.accent(AccentRole::Selection)) > 4.0, "{ctx}: tint well short of the selected fill");
        // Two accounts in view: both rows carry the stripe, 3 pt, at the row's left edge.
        for i in [u, r] {
            let stripe = vcx.debug_bounds(Box::leak(format!("account-marker-{i}").into_boxed_str())).unwrap_or_else(|| panic!("{ctx}: stripe on row {i}"));
            let row = vcx.debug_bounds(Box::leak(format!("row-{i}").into_boxed_str())).unwrap();
            assert_eq!(stripe.size.width, px(3.), "{ctx}: 3 pt stripe");
            assert!(stripe.origin.x - row.origin.x <= px(2.), "{ctx}: at the row's left edge");
            assert!(has(vcx, format!("account-short-{i}")), "{ctx}: the short name's tooltip target");
        }
        // One account in view: no stripe.
        view.update(vcx, |m, cx| {
            m.model.filter = vec![AccountId::new("me")];
            cx.notify();
        });
        vcx.run_until_parked();
        let mia = view.read_with(vcx, |m, _| m.model.rows().iter().position(|r| r.thread.as_str() == "t-mia").unwrap());
        assert!(!has(vcx, format!("account-marker-{mia}")), "{ctx}: no stripe with one account in view");
        assert!(has(vcx, format!("row-unread-{mia}")), "{ctx}: the unread dot stays");
    }
}

/// The inbox scene rendered offscreen (headless Metal, 2x) through the live
/// offline path, as the pixel gate renders it, with `tweak` applied to the
/// settings and the window first.
fn render_scene(scene: &str, dark: bool, density: Density, tweak: impl FnOnce(&mut WindowModel)) -> image::RgbaImage {
    use gpui::{AppContext, HeadlessAppContext};
    use std::sync::Arc;
    let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(fini_app::icons::Assets), || {
        Ok(Some(Box::new(gpui_platform_apple::metal_renderer::MetalHeadlessRenderer::new()?) as Box<dyn gpui::PlatformHeadlessRenderer>))
    });
    let shared = fini_app::design_capture::shared(scene, dark);
    shared.borrow_mut().settings.density = density;
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let s3 = shared.clone();
    let scene = scene.to_string();
    let handle: gpui::AnyWindowHandle = cx
        .open_window(size(px(1440.), px(944.)), move |window, cx| {
            let mut m = fini_app::design_capture::scene_model(s3, &scene);
            tweak(&mut m);
            cx.new(|cx| MainView::new(m, None, window, cx))
        })
        .unwrap()
        .into();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, _| window.refresh()).unwrap();
    cx.run_until_parked();
    let img = cx.capture_screenshot(handle).expect("headless render");
    cx.update_window(handle, |_, window, _| window.remove_window()).ok();
    cx.run_until_parked();
    fini_app::integration::runtime::uninstall();
    img
}

static RENDER: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// D169 and D170 as drawn: the inbox and notifications scenes, light, dark
/// and Compact, rendered offscreen. Each render shows the unread tint and
/// the accent dot in the list, and Notifications shows its All · Unread bar.
/// The renders land in target/d169-d170/ for the design pass and the PR.
#[test]
fn tri_02_app_06_win_22_rows_and_bar_render_light_dark_compact() {
    let _one = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let out = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/d169-d170");
    std::fs::create_dir_all(&out).unwrap();
    let cases: [(&str, &str, bool, Density, bool); 5] = [
        ("inbox-light", "inbox", false, Density::Comfortable, false),
        ("inbox-dark", "inbox", true, Density::Comfortable, false),
        ("inbox-compact", "inbox", false, Density::Compact, false),
        ("notifications-light", "notifications", false, Density::Comfortable, false),
        ("notifications-unread-light", "notifications", false, Density::Comfortable, true),
    ];
    for (name, scene, dark, density, unread) in cases {
        let img = render_scene(scene, dark, density, |m| {
            if unread {
                m.set_unread_only(true);
            }
        });
        img.save(out.join(format!("{name}.png"))).unwrap();
        let t = Theme { appearance: if dark { fini_app::theme::Appearance::Dark } else { fini_app::theme::Appearance::Light }, density, ..Theme::default() };
        let count = |c: fini_app::theme::color::Rgba| {
            // The list column at 2x: x 448..1648 (sidebar 224, list 600 pt).
            img.enumerate_pixels().filter(|(x, _, p)| (448..1648).contains(x) && (p[0] as i32 - c.r as i32).abs() <= 1 && (p[1] as i32 - c.g as i32).abs() <= 1 && (p[2] as i32 - c.b as i32).abs() <= 1).count()
        };
        let tint = count(t.accent(AccentRole::UnreadRow));
        let dot = count(t.accent(AccentRole::UnreadDot));
        assert!(tint > 2_000, "{name}: unread rows drawn on the tint ({tint} px)");
        assert!(dot > 50, "{name}: unread dots drawn ({dot} px)");
    }
}

/// D171 and D172 as drawn: the Screener's three tabs and the Sent row,
/// rendered offscreen through the live offline path. The scene's new senders
/// arrive after the first sync, so the Screener holds them; Blocked comes from
/// a real Screen out and Allowed from real decisions. The renders land in
/// target/d171-d172/ for the PR.
#[test]
fn tri_48_tri_49_win_22_screener_tabs_and_sent_render() {
    let _one = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    let out = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/d171-d172");
    std::fs::create_dir_all(&out).unwrap();
    let at = |m: &WindowModel, thread: &str| m.rows().iter().position(|r| r.thread.as_str() == thread);
    let cases: [(&str, bool, &str); 5] = [("screener-light", false, "new"), ("screener-dark", true, "new"), ("blocked-light", false, "blocked"), ("allowed-light", false, "allowed"), ("allowed-dark", true, "allowed")];
    for (name, dark, tab) in cases {
        let mut seen = None;
        let img = render_scene("screener", dark, Density::Comfortable, |m| {
            let (olivia, deals) = (at(m, "t-olivia"), at(m, "t-deals"));
            assert!(olivia.is_some() && deals.is_some(), "{name}: both new senders wait in the Screener");
            match tab {
                "blocked" => {
                    m.cursor = deals.unwrap();
                    assert!(m.run("fini.screener.block"));
                    m.go(View::ScreenedOut);
                    m.cursor = at(m, "t-deals").expect("the blocked sender's mail is in Blocked");
                }
                "allowed" => {
                    m.cursor = olivia.unwrap();
                    assert!(m.run("fini.screener.allow"));
                    m.cursor = at(m, "t-deals").unwrap();
                    assert!(m.run("fini.screener.allow_marketing"));
                    m.go(View::Allowed);
                    m.cursor = 0;
                }
                _ => m.cursor = olivia.unwrap(),
            }
            m.toast = None;
            seen = Some((m.view.clone(), m.rows().len()));
        });
        img.save(out.join(format!("{name}.png"))).unwrap();
        let (view, rows) = seen.unwrap();
        match tab {
            "blocked" => assert_eq!(view, View::ScreenedOut, "{name}"),
            "allowed" => assert!(view == View::Allowed && rows >= 2, "{name}: both allowed senders ({rows})"),
            _ => assert_eq!(view, View::Screener, "{name}"),
        }
    }
}
