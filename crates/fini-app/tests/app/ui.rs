//! Rendered-window tests through GPUI's VisualTestContext (WIN, APP, MNU, PLT).

use gpui::{point, px, size, Modifiers, MouseButton, MouseDownEvent, TestAppContext, VisualTestContext, WindowAppearance};
use fini_app::app::{self, RunCommand};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture::{self, Builder};
use fini_app::state::layout::WindowKind;
use fini_app::theme::{Appearance, Density};
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::class::MailClass;
use std::cell::RefCell;
use std::rc::Rc;

fn open(cx: &mut TestAppContext, mb: fini_app::state::mailbox::Mailbox) -> (gpui::Entity<MainView>, &mut VisualTestContext, SharedRef) {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let s3 = shared.clone();
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.run_until_parked();
    (view, vcx, shared)
}

fn x(b: gpui::Bounds<gpui::Pixels>) -> f32 {
    f32::from(b.origin.x)
}

#[gpui::test]
fn win_01_toolbar_band_is_44pt_in_every_density(cx: &mut TestAppContext) {
    let (_view, vcx, shared) = open(cx, fixture::demo());
    for d in Density::ALL {
        shared.borrow_mut().settings.density = d;
        vcx.update(|w, _| w.refresh());
        vcx.run_until_parked();
        let tb = vcx.debug_bounds("toolbar").expect("toolbar drawn");
        assert_eq!(f32::from(tb.size.height), 44.0, "{d:?}");
        assert_eq!(f32::from(tb.origin.y), 0.0, "no separate title strip above the band");
    }
    let opts = app::window_options(WindowKind::Viewer, gpui::Bounds::default());
    let tl = opts.titlebar.unwrap();
    assert!(tl.appears_transparent, "unified titlebar");
    let centre = f32::from(tl.traffic_light_position.unwrap().y) + app::TRAFFIC_LIGHT_SIZE / 2.0;
    assert!((centre - 22.0).abs() <= 1.0, "{centre}");
}

#[gpui::test]
fn win_02_toolbar_title_over_list_and_actions_at_the_right(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, fixture::demo());
    vcx.simulate_resize(gpui::size(gpui::px(1440.), gpui::px(944.)));
    vcx.run_until_parked();
    let title0 = x(vcx.debug_bounds("view-title").unwrap());
    let list0 = x(vcx.debug_bounds("list").unwrap());
    assert!(title0 >= list0 && title0 - list0 <= 24.0, "title {title0} sits over the list {list0}");
    // Search, then Compose, then Agents, at the right end; no thread action buttons.
    let search = vcx.debug_bounds("search").unwrap();
    let compose = vcx.debug_bounds("compose").unwrap();
    let agents = vcx.debug_bounds("agents").unwrap();
    assert_eq!(f32::from(search.size.width), 320.0);
    assert!(x(search) < x(compose) && x(compose) < x(agents), "search, compose, agents in order");
    assert!(1440.0 - (x(agents) + f32::from(agents.size.width)) <= 24.0, "agents at the right edge");
    assert!(vcx.debug_bounds("thread-actions").is_none());
    // Resize the sidebar: the title moves with the list column; search stays at the right.
    view.update(vcx, |v, cx| {
        v.model.layout.set_width(fini_app::state::layout::Column::Sidebar, 300.0);
        cx.notify();
    });
    vcx.run_until_parked();
    let title1 = x(vcx.debug_bounds("view-title").unwrap());
    assert!((title1 - title0 - 76.0).abs() < 1.0, "{title0} -> {title1}");
    assert_eq!(x(vcx.debug_bounds("search").unwrap()), x(search));
}

#[gpui::test]
fn win_04_divider_drag_clamps_and_double_click_resets(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, fixture::demo());
    let d = vcx.debug_bounds("divider-sidebar").unwrap();
    let c = d.center();
    vcx.simulate_mouse_down(c, MouseButton::Left, Modifiers::default());
    vcx.simulate_mouse_move(point(c.x - px(200.), c.y), MouseButton::Left, Modifiers::default());
    assert_eq!(view.read_with(vcx, |v, _| v.model.layout.sidebar_width), 180.0);
    vcx.simulate_mouse_move(point(c.x + px(300.), c.y), MouseButton::Left, Modifiers::default());
    assert_eq!(view.read_with(vcx, |v, _| v.model.layout.sidebar_width), 320.0);
    vcx.simulate_mouse_up(point(c.x + px(300.), c.y), MouseButton::Left, Modifiers::default());
    vcx.run_until_parked();
    let c = vcx.debug_bounds("divider-sidebar").unwrap().center();
    vcx.simulate_event(MouseDownEvent { button: MouseButton::Left, position: c, modifiers: Modifiers::default(), click_count: 2, first_mouse: false });
    assert_eq!(view.read_with(vcx, |v, _| v.model.layout.sidebar_width), 224.0);
}

#[gpui::test]
fn win_06_icon_rail_then_stacked_when_narrowing(cx: &mut TestAppContext) {
    let (_view, vcx, _) = open(cx, fixture::demo());
    assert!(vcx.debug_bounds("sidebar").is_some());
    vcx.simulate_resize(size(px(1000.), px(800.)));
    vcx.run_until_parked();
    let rail = vcx.debug_bounds("icon-rail").expect("icon rail");
    assert_eq!(f32::from(rail.size.width), 52.0);
    vcx.simulate_resize(size(px(700.), px(800.)));
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("stacked").is_some());
    assert!(vcx.debug_bounds("icon-rail").is_none() && vcx.debug_bounds("sidebar").is_none());
    vcx.simulate_keystrokes("enter");
    assert!(vcx.debug_bounds("reader").is_some(), "thread opens full width");
    vcx.simulate_keystrokes("escape");
    assert!(vcx.debug_bounds("list").is_some());
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("sidebar").is_some(), "reverses as the window widens");
}

#[gpui::test]
fn win_07_minimum_window_sizes(_cx: &mut TestAppContext) {
    for (k, w, h) in [(WindowKind::Viewer, 640., 480.), (WindowKind::Compose, 520., 400.), (WindowKind::Thread, 480., 400.)] {
        let o = app::window_options(k, gpui::Bounds::default());
        assert_eq!(o.window_min_size, Some(size(px(w), px(h))), "{k:?}");
    }
}

#[gpui::test]
fn app_02_system_appearance_switches_theme_without_relaunch(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, fixture::demo());
    assert_eq!(view.read_with(vcx, |v, _| v.current_theme().appearance), Appearance::Light);
    view.update(vcx, |v, cx| v.system_appearance_changed(WindowAppearance::Dark, cx));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.current_theme().appearance), Appearance::Dark);
    assert!(vcx.debug_bounds("toolbar").is_some(), "redrawn");
}

#[gpui::test]
fn key_06_e_in_rendered_list_removes_row(cx: &mut TestAppContext) {
    let mb = fixture::many(1000);
    let (view, vcx, _) = open(cx, mb);
    let first = view.read_with(vcx, |v, _| v.model.focused_thread()).unwrap();
    let t = std::time::Instant::now();
    vcx.simulate_keystrokes("e");
    let elapsed = t.elapsed();
    view.read_with(vcx, |v, _| {
        assert!(!v.model.rows().iter().any(|r| r.thread == first));
        assert_eq!(v.model.rows().len(), 999);
    });
    assert!(vcx.debug_bounds("row-0").is_some());
    eprintln!("E with redraw: {elapsed:?}");
}

#[gpui::test]
fn win_03_app_19_critical_chip_renders_and_jumps(cx: &mut TestAppContext) {
    // Critical counts come from the hub: two Critical threads (Harbour Legal,
    // Google) synced through the offline provider.
    let shared = fini_app::design_capture::shared("inbox", false);
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(shared, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.run_until_parked();
    view.update(vcx, |v, _| v.model.go(fini_app::state::mailbox::View::Starred));
    vcx.run_until_parked();
    let chip = vcx.debug_bounds("critical-chip").expect("chip drawn");
    vcx.simulate_click(chip.center(), Modifiers::default());
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.view, fini_app::state::mailbox::View::Inbox);
        assert!(v.model.rows()[v.model.cursor].critical_band);
    });
    vcx.update(|w, _| w.remove_window());
    vcx.run_until_parked();
    fini_app::integration::runtime::uninstall();
}

#[gpui::test]
fn mnu_01_plt_04_menu_bar_set_from_keymap(cx: &mut TestAppContext) {
    let (view, vcx, shared) = open(cx, fixture::demo());
    view.update_in(vcx, |v, window, cx| v.after_change(window, cx));
    vcx.run_until_parked();
    let names: Vec<String> = vcx.update(|_, cx| cx.get_menus().unwrap().iter().map(|m| m.name.to_string()).collect());
    assert_eq!(names, ["Fini", "File", "Edit", "View", "Go", "Mailbox", "Message", "Format", "Window", "Help"]);
    let reply = RunCommand { id: "fini.reply".into(), arg: None };
    let done = RunCommand { id: "fini.done".into(), arg: None };
    let keys = |vcx: &mut VisualTestContext, a: &RunCommand| -> Vec<String> {
        vcx.update(|_, cx| cx.key_bindings().borrow().bindings_for_action(a).map(|b| b.keystrokes().iter().map(|k| k.unparse(gpui::OperatingSystem::Mac)).collect::<Vec<_>>().join(" ")).collect())
    };
    assert_eq!(keys(vcx, &reply), vec!["cmd-r".to_string()]);
    assert!(keys(vcx, &done).is_empty(), "Done's single key is never a key equivalent");
    // Rebind Reply to ⌘⇧Y and Done to D: menus follow without restart.
    let (km, _) = fini_app::keymap::user::build(
        Platform::Mac,
        Preset::Fini,
        Some(r#"[{"context":"Global","bindings":{"cmd-shift-y":"fini.reply","cmd-r":null}},{"context":"Mail","bindings":{"d":"fini.done","e":null}}]"#),
    )
    .unwrap();
    shared.borrow_mut().keymap = km;
    view.update_in(vcx, |v, window, cx| v.after_change(window, cx));
    vcx.run_until_parked();
    assert_eq!(keys(vcx, &reply), vec!["cmd-shift-y".to_string()]);
    assert!(keys(vcx, &done).is_empty());
    // ⌘⇧Y now replies through the same dispatcher; ⌘R does not.
    vcx.simulate_keystrokes("cmd-r");
    assert!(view.read_with(vcx, |v, _| v.model.compose.is_none()));
    vcx.simulate_keystrokes("cmd-shift-y");
    assert!(view.read_with(vcx, |v, _| v.model.compose.is_some()));
}

#[gpui::test]
fn plt_05_controls_and_rows_expose_roles_and_labels(cx: &mut TestAppContext) {
    let (_view, vcx, _) = open(cx, fixture::demo());
    vcx.simulate_accessibility_activation();
    vcx.update(|w, _| w.refresh());
    vcx.run_until_parked();
    let json = vcx.update(|w, _| w.debug_a11y_tree_json()).expect("a11y tree");
    let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
    let mut nodes = Vec::new();
    fn walk(v: &serde_json::Value, out: &mut Vec<(String, String)>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(r) = m.get("role").and_then(|r| r.as_str()) {
                    let l = m.get("label").and_then(|l| l.as_str()).unwrap_or("").to_string();
                    out.push((r.to_string(), l));
                }
                m.values().for_each(|x| walk(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    walk(&tree, &mut nodes);
    let interactive = ["Button", "Link", "ListItem", "SearchInput", "TextInput", "Splitter", "CheckBox", "ListBoxOption"];
    let controls: Vec<&(String, String)> = nodes.iter().filter(|(r, _)| interactive.contains(&r.as_str())).collect();
    assert!(controls.len() > 20, "{} controls in {json}", controls.len());
    for (r, l) in &controls {
        assert!(!l.is_empty(), "{r} has no label");
    }
    assert!(nodes.iter().any(|(r, l)| r == "ListItem" && l == "GitHub, Review requested #812, DEV, Important, unread"), "{nodes:?}");
    assert!(nodes.iter().any(|(r, l)| r == "Button" && l == "Compose"));
}

/// REQ-USR-20 (D125): Help › Use Fini with Your Phone is in the live menu
/// bar, runs `fini.help.phone` through the menu action, and draws a sheet
/// explaining the Gmail mobile app pairing. (The palette half of USR-20 is
/// `usr_20_palette_offers_no_chat_calendar_crm_or_assignment_commands`.)
#[gpui::test]
fn usr_20_help_menu_use_fini_with_your_phone_opens_gmail_app_pairing_help(cx: &mut TestAppContext) {
    use fini_app::help::{HelpArea, Topic};
    let (view, vcx, _) = open(cx, fixture::demo());
    view.update_in(vcx, |v, window, cx| v.after_change(window, cx));
    vcx.run_until_parked();
    let action = vcx.update(|_, cx| {
        let menus = cx.get_menus().unwrap();
        let help = menus.iter().find(|m| m.name.as_ref() == "Help").expect("Help menu");
        help.items
            .iter()
            .find_map(|i| match i {
                gpui::OwnedMenuItem::Action { name, action, disabled, .. } if name == "Use Fini with Your Phone" => {
                    assert!(!disabled, "always enabled (11 Help table)");
                    Some(action.boxed_clone())
                }
                _ => None,
            })
            .expect("Help › Use Fini with Your Phone")
    });
    let run = action.as_any().downcast_ref::<RunCommand>().expect("runs a Fini command");
    assert_eq!(run.id, "fini.help.phone");
    assert!(vcx.debug_bounds("help-phone").is_none());
    // Choose the menu item: the same action AppKit sends.
    view.update_in(vcx, |v, window, cx| v.run(&run.id, run.arg.as_deref(), window, cx));
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("help-phone").is_some(), "the help sheet is drawn");
    let open = view.update(vcx, |v, _| fini_app::areas::with_area::<HelpArea, _>(&mut v.model, |a, _| a.open).flatten());
    assert_eq!(open, Some(Topic::Phone));
    let text = Topic::Phone.paragraphs().join(" ");
    assert!(text.contains("Gmail app"), "{text}");
    assert!(text.contains("same Google accounts"), "explains how to pair: {text}");
    // Escape closes it.
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("help-phone").is_none());
}

/// ⌘V in a composer body: an image on the pasteboard becomes an inline
/// `cid:` part (REQ-CMP-22) and text is typed in; Attach with no paths shows
/// the file picker and attaches what it returns.
#[gpui::test]
fn cmp_22_cmd_v_pastes_image_inline_and_attach_uses_file_picker(cx: &mut TestAppContext) {
    use fini_app::state::compose::ComposeFocus;
    let (view, vcx, shared) = open(cx, fixture::demo());
    vcx.simulate_keystrokes("cmd-r");
    view.update(vcx, |v, _| {
        v.model.compose.as_mut().expect("reply open").draft.focus = ComposeFocus::Body;
        v.model.focus = fini_app::views::main::model::Pane::Compose;
    });
    let eng = fini_app::compose::engine(&shared);
    let composer = || eng.borrow().composers.values().last().map(|c| (c.body.clone(), c.attachments.iter().map(|a| (a.name.clone(), a.inline_cid.clone())).collect::<Vec<_>>())).unwrap();
    vcx.write_to_clipboard(gpui::ClipboardItem::new_string("Thanks ".into()));
    vcx.simulate_keystrokes("cmd-v");
    vcx.write_to_clipboard(gpui::ClipboardItem::new_image(&gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![0x89, b'P', b'N', b'G'])));
    vcx.simulate_keystrokes("cmd-v");
    vcx.run_until_parked();
    view.update(vcx, |v, _| {
        v.model.run("fini.compose.tick");
    });
    let (body, atts) = composer();
    assert!(body.starts_with("Thanks ![image](cid:"), "{body}");
    assert_eq!(atts.len(), 1, "{atts:?}");
    assert!(atts[0].1.is_some() && atts[0].0 == "image.png", "inline part: {atts:?}");
    // Attach… with no paths asks the picker; the chosen file is attached.
    let file = crate::scratch::dir().join(format!("fini-cmp22-{}.txt", std::process::id()));
    std::fs::write(&file, b"notes").unwrap();
    let (f2, asked) = (file.clone(), Rc::new(std::cell::Cell::new(0)));
    let a2 = asked.clone();
    fini_app::views::compose::set_file_picker(Rc::new(move |window, cx, done| {
        a2.set(a2.get() + 1);
        let p = f2.clone();
        cx.spawn_in(window, async move |this, cx| {
            let _ = this.update_in(cx, |v, w, cx| done(vec![p], v, w, cx));
        })
        .detach();
    }));
    view.update_in(vcx, |v, w, cx| v.run("fini.compose.attach", None, w, cx));
    vcx.run_until_parked();
    assert_eq!(asked.get(), 1, "the picker was shown once");
    let (_, atts) = composer();
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    assert!(atts.iter().any(|(n, cid)| *n == name && cid.is_none()), "{atts:?}");
    let _ = std::fs::remove_file(file);
}

#[gpui::test]
fn win_13_agents_card_shows_presence_and_opens_activity(cx: &mut TestAppContext) {
    use fini_app::state::mailbox::AgentPresence;
    // No agent: no AGENTS section (D135).
    let (_view, vcx, _) = open(cx, fixture::many(3));
    assert!(vcx.debug_bounds("sidebar-agents").is_none());
    let mut mb = fixture::many(3);
    mb.mcp_enabled = true;
    mb.agents = vec![AgentPresence { name: "Bob via MCP".into(), live: true, summary: "Starred 1 contract.".into(), to_review: 3 }];
    let (view, vcx, _) = open(cx, mb);
    let card = vcx.debug_bounds("agent-card-0").expect("agent card drawn");
    let sidebar = vcx.debug_bounds("sidebar").unwrap();
    assert!(sidebar.contains(&card.origin), "card inside the sidebar");
    let link = vcx.debug_bounds("agent-review-0").expect("review link drawn");
    vcx.simulate_click(link.center(), Modifiers::default());
    view.read_with(vcx, |v, _| assert!(v.model.ran.iter().any(|c| c == "fini.window.agent_activity"), "{:?}", v.model.ran));
}

/// The Screener frame (D138): New senders / Allowed / Blocked tabs, a lane
/// chip per new sender, and the cursor row's four decisions, which act.
#[gpui::test]
fn screener_frame_tabs_lane_chips_and_decisions(cx: &mut TestAppContext) {
    use fini_app::state::mailbox::View;
    use fini_core::ids::{AccountId, ThreadId};
    use fini_core::label::Label;
    let mut mb = Builder::default()
        .account("me", "ME", "me@example.com")
        .thread("me", "t-new", "Olivia Park", "Intro", MailClass::Important, &[Label::Screener])
        .from_addr("t-new", "olivia@northwind.example")
        .at("t-new", 2_000_000)
        .thread("me", "t-feed", "status", "Maintenance", MailClass::Notification, &[Label::Screener])
        .at("t-feed", 1_000_000)
        .thread("me", "t-out", "promo", "Won", MailClass::Marketing, &[Label::ScreenedOut])
        .without("t-out", &[Label::Inbox])
        .build();
    mb.allowed = vec![fini_triage::AllowedSender {
        account: AccountId::new("me"),
        key: fini_rules::SenderKey::Address("ana@studio.example".into()),
        name: Some("Ana Ruiz".into()),
        lane: Some(MailClass::Notification),
        decided: true,
    }]
    .into();
    mb.screener_waiting.insert(AccountId::new("me"), 2);
    let (view, vcx, shared) = open(cx, mb);
    view.update(vcx, |v, cx| {
        v.model.go(View::Screener);
        cx.notify();
    });
    vcx.run_until_parked();
    for k in ["list-tab-0", "list-tab-1", "list-tab-2"] {
        assert!(vcx.debug_bounds(k).is_some(), "{k}");
    }
    assert!(vcx.debug_bounds("row-lane-0").is_some() && vcx.debug_bounds("row-lane-1").is_some(), "lane chips");
    for k in ["screener-action-0", "screener-action-1", "screener-action-2", "screener-action-3"] {
        assert!(vcx.debug_bounds(k).is_some(), "{k}");
    }
    // Only the cursor row carries the decisions.
    let chips = vcx.debug_bounds("screener-action-0").unwrap();
    let row0 = vcx.debug_bounds("row-0").unwrap();
    assert!(row0.contains(&chips.origin));
    // New senders counts the senders waiting; Allowed carries no count (D171).
    assert!(vcx.debug_bounds("list-tab-count-0").is_some());
    assert!(vcx.debug_bounds("list-tab-count-1").is_none(), "Allowed has no count");
    // Allow → Notifications screens the sender into Notifications.
    let at = vcx.debug_bounds("screener-action-1").unwrap().center();
    vcx.simulate_click(at, Modifiers::default());
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert!(v.model.ran.iter().any(|c| c == "fini.screener.allow_notifications"), "{:?}", v.model.ran));
    {
        let s = shared.borrow();
        let id = ThreadId::new("t-new");
        assert!(!s.mailbox.belongs(&View::Screener, &id), "left the Screener");
        assert!(s.mailbox.belongs(&View::Notifications, &id), "landed in Notifications");
        assert_eq!(s.mailbox.allowed_senders(&[]), 1);
    }
    // Allowed opens its own list (D171): one row per sender, its lane, and on
    // the cursor row the moves and Block. The Screener row stays lit.
    let at = vcx.debug_bounds("list-tab-1").unwrap().center();
    vcx.simulate_click(at, Modifiers::default());
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.view, View::Allowed);
        assert!(v.model.sidebar_lit(Some(&View::Screener)));
    });
    assert!(vcx.debug_bounds("allowed-sender-0").is_some() && vcx.debug_bounds("allowed-lane-0").is_some());
    for k in ["allowed-action-0", "allowed-action-1", "allowed-action-2"] {
        assert!(vcx.debug_bounds(k).is_some(), "{k}: Inbox, Marketing, Block (not the lane it is in)");
    }
    assert!(vcx.debug_bounds("allowed-action-3").is_none());
    // Blocked opens Screened Out.
    let at = vcx.debug_bounds("list-tab-2").unwrap().center();
    vcx.simulate_click(at, Modifiers::default());
    view.read_with(vcx, |v, _| assert_eq!(v.model.view, View::ScreenedOut));
    // P and M are the Screener's lane keys (09, D138).
    let km = Keymap::defaults(Platform::Mac, Preset::Fini);
    assert_eq!(km.get("Screener", "p"), Some("fini.screener.allow_notifications"));
    assert_eq!(km.get("Screener", "m"), Some("fini.screener.allow_marketing"));
}

/// window-critical-lane and window-notifications-lane (D139, D169): the band
/// opens out into the Critical lane, which keeps its tabs; Notifications is
/// one list, Gmail's Important marker no longer splits it, and its top bar
/// only filters it, All or Unread, never leaving it.
#[gpui::test]
fn lane_frames_critical_lane_and_notification_tabs(cx: &mut TestAppContext) {
    use fini_app::state::mailbox::View;
    use fini_core::ids::ThreadId;
    use fini_core::label::Label;
    let mut mb = Builder::default()
        .account("me", "ME", "me@example.com")
        .thread("me", "t-crit", "Harbour Legal", "Countersign", MailClass::Critical, &[])
        .at("t-crit", 5_000_000)
        .thread("me", "t-imp", "Mia", "Dinner", MailClass::Important, &[])
        .at("t-imp", 4_000_000)
        .thread("me", "t-review", "GitHub", "Review requested", MailClass::Notification, &[Label::Important])
        .at("t-review", 3_000_000)
        .without("t-review", &[Label::Unread])
        .thread("me", "t-ci", "GitHub", "CI passed", MailClass::Notification, &[])
        .at("t-ci", 2_000_000)
        .thread("me", "t-sale", "Shop", "Sale", MailClass::Marketing, &[])
        .at("t-sale", 1_000_000)
        .build();
    mb.tags.insert(ThreadId::new("t-crit"), "Contract".into());
    mb.tags.insert(ThreadId::new("t-ci"), "Muted rule".into());
    let (view, vcx, _shared) = open(cx, mb);
    vcx.run_until_parked();
    // The band header opens the Critical lane: only critical mail, no band.
    let at = vcx.debug_bounds("critical-band").unwrap().center();
    vcx.simulate_click(at, Modifiers::default());
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.view, View::Critical);
        let rows = v.model.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].thread.as_str(), "t-crit");
        assert!(!rows[0].critical_band);
        assert_eq!(v.model.title(), "Critical — Fini");
    });
    assert!(vcx.debug_bounds("critical-band").is_none(), "the lane has no band over it");
    for k in ["list-tab-0", "list-tab-1", "list-tab-2"] {
        assert!(vcx.debug_bounds(k).is_some(), "{k}");
    }
    assert!(vcx.debug_bounds("row-tag-0").is_some(), "the critical row's reason chip");
    // Waiting on you has no list yet: clicking it stays in the lane.
    let at = vcx.debug_bounds("list-tab-1").unwrap().center();
    vcx.simulate_click(at, Modifiers::default());
    view.read_with(vcx, |v, _| assert_eq!(v.model.view, View::Critical));
    // Notifications is one list: Gmail's Important marker does not split it.
    view.update(vcx, |v, cx| {
        v.model.go(View::Notifications);
        cx.notify();
    });
    vcx.run_until_parked();
    let ids = |v: &MainView| v.model.rows().iter().filter(|r| !r.critical_band).map(|r| r.thread.as_str().to_string()).collect::<Vec<_>>();
    view.read_with(vcx, |v, _| assert_eq!(ids(v), vec!["t-review", "t-ci"]));
    // Two tabs, All and Unread; no third, and no Marketing tab.
    assert!(vcx.debug_bounds("list-tab-2").is_none(), "no third tab over a mail list");
    let label = |vcx: &mut VisualTestContext, k: usize| vcx.debug_bounds(Box::leak(format!("list-tab-label-{k}").into_boxed_str())).is_some();
    assert!(label(vcx, 0) && label(vcx, 1));
    // Unread filters the list in place: the view, and the sidebar, stay.
    let at = vcx.debug_bounds("list-tab-1").unwrap().center();
    vcx.simulate_click(at, Modifiers::default());
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.view, View::Notifications);
        assert!(v.model.unread_only);
        assert_eq!(ids(v), vec!["t-ci"]);
    });
    // All brings the read notification back.
    let at = vcx.debug_bounds("list-tab-0").unwrap().center();
    vcx.simulate_click(at, Modifiers::default());
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.view, View::Notifications);
        assert_eq!(ids(v), vec!["t-review", "t-ci"]);
    });
}

/// The thread-reading frame (D140): Reader Off on a wide window keeps the
/// sidebar; the open thread shows "Thread" and its breadcrumb, the newest
/// message's from-row under the subject, the summary, the earlier messages as
/// rows that expand on click, and a reply prompt that starts the reply.
#[gpui::test]
fn reading_frame_full_width_thread(cx: &mut TestAppContext) {
    use fini_app::state::layout::ReaderPosition;
    use fini_app::views::main::model::Pane;
    use fini_core::ids::ThreadId;
    let now = 1_796_942_460_000_i64;
    let mut mb = Builder::default()
        .account("me", "ME", "me@example.com")
        .thread("me", "t-h", "Harbour Legal", "Countersign by Fri", MailClass::Important, &[fini_core::label::Label::Starred])
        .at("t-h", now)
        .earlier("t-h", 1, "Jordan", "jordan@harbour.example", "Attaching v2", now - 5491 * 60_000)
        .earlier("t-h", 2, "Patrick", "me@example.com", "Thanks", now - 5349 * 60_000)
        .build();
    mb.summaries.insert(ThreadId::new("t-h"), fini_app::state::mailbox::ThreadSummary { by: "local model (test)".into(), text: "3 messages.".into() });
    mb.starred_by.insert(ThreadId::new("t-h"), "Bob".into());
    let (view, vcx, _shared) = open(cx, mb);
    vcx.simulate_resize(size(px(1440.), px(900.)));
    view.update(vcx, |v, cx| {
        v.model.layout.reader = ReaderPosition::Off;
        cx.notify();
    });
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("stacked").is_some());
    assert!(vcx.debug_bounds("sidebar").is_some(), "Reader Off on a wide window keeps the sidebar");
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| {
        assert_eq!(v.model.focus, Pane::Reader);
        assert_eq!(v.model.thread_breadcrumb().as_deref(), Some("Inbox › Harbour Legal"));
        let labels: Vec<String> = v.model.footer_hint_pairs().into_iter().map(|(_, l)| l).collect();
        assert_eq!(labels, ["Done", "Star", "Reply", "Reply all", "Forward", "Compose", "Headers", "Next message", "Commands"]);
    });
    assert!(vcx.debug_bounds("thread-breadcrumb").is_some());
    // The column is the frame's 976 pt, centred in the pane.
    let subject = vcx.debug_bounds("reader-subject").unwrap();
    assert_eq!(f32::from(subject.size.width), 976.0);
    // From-row (newest, index 2) above the summary, summary above the rows.
    let from = vcx.debug_bounds("reader-from-2").expect("lifted from-row");
    let summary = vcx.debug_bounds("thread-summary").expect("summary block");
    let line0 = vcx.debug_bounds("reader-card-line-0").expect("collapsed row");
    assert!(from.origin.y < summary.origin.y && summary.origin.y < line0.origin.y);
    assert!(vcx.debug_bounds("reader-card-line-1").is_some());
    let reply = vcx.debug_bounds("reply-prompt").expect("reply prompt");
    assert!(reply.origin.y > line0.origin.y);
    // A collapsed row still expands on click.
    vcx.simulate_click(line0.center(), Modifiers::default());
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("reader-card-line-0").is_none(), "expanded");
    assert!(vcx.debug_bounds("reader-card-0").is_some());
    // The prompt starts the reply.
    let reply = vcx.debug_bounds("reply-prompt").unwrap();
    vcx.simulate_click(reply.center(), Modifiers::default());
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert!(v.model.compose.is_some(), "reply opened"));
    // Narrowed below 772 pt, stacked mode drops the sidebar again.
    vcx.simulate_resize(size(px(700.), px(800.)));
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("sidebar").is_none() && vcx.debug_bounds("icon-rail").is_none());
}

// ---- Compose window (compose-new-message frames, D144) ---------------------

#[gpui::test]
fn compose_window_follows_the_new_message_frame(cx: &mut TestAppContext) {
    use fini_app::design_capture;
    let shared: SharedRef = design_capture::shared("compose", false);
    shared.borrow_mut().now_ms = design_capture::NOW;
    shared.borrow_mut().tz_offset_min = design_capture::TZ;
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let model = design_capture::compose_window(&shared);
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(model, None, window, cx));
    vcx.simulate_resize(size(px(821.), px(721.)));
    vcx.run_until_parked();
    // The band: the title centred, the draft status at the right, no buttons.
    let title = vcx.debug_bounds("view-title").expect("title");
    let mid = x(title) + f32::from(title.size.width) / 2.;
    assert!((mid - 410.5).abs() < 8., "title centred: {mid}");
    let status = vcx.debug_bounds("draft-status").expect("draft status");
    assert!(x(status) > 600., "status at the right");
    assert!(vcx.debug_bounds("compose").is_none(), "no Compose button in a compose window");
    // Header rows top to bottom: From, To, the Cc/Bcc hint, Subject.
    let ys: Vec<f32> = ["compose-from", "compose-to", "compose-cc-hint", "compose-subject"].iter().map(|id| f32::from(vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id}")).origin.y)).collect();
    assert!(ys.windows(2).all(|w| w[0] < w[1]), "rows in order: {ys:?}");
    // Recipient chips show the display name; the aria label keeps the address.
    assert!(vcx.debug_bounds("compose-to-token-0").is_some() && vcx.debug_bounds("compose-to-token-1").is_some());
    // Body, signature with its caption, then the attachment chip.
    let body = vcx.debug_bounds("compose-body").expect("body");
    let sig = vcx.debug_bounds("compose-signature").expect("signature");
    assert!(vcx.debug_bounds("compose-signature-caption").is_some());
    let att = vcx.debug_bounds("attachment-Services_Agreement_v3_countersigned.pdf").expect("attachment chip");
    assert!(body.origin.y < sig.origin.y && sig.origin.y < att.origin.y);
    // The action bar at the bottom edge, in place of the footer.
    let bar = vcx.debug_bounds("compose-actions").expect("action bar");
    assert!((f32::from(bar.bottom_left().y) - 721.).abs() < 2., "bar at the bottom: {bar:?}");
    assert!(vcx.debug_bounds("footer").is_none(), "no window footer");
    let send = vcx.debug_bounds("compose-send").expect("Send");
    let undo = vcx.debug_bounds("compose-undo").expect("undo-send label");
    assert!(x(send) < 40. && x(undo) > 600.);
    assert!(vcx.debug_bounds("compose-hint-attach").is_some() && vcx.debug_bounds("compose-hint-preview").is_some());
    let status_text = view.read_with(vcx, |v, _| fini_app::views::compose::window_title(&v.model)).expect("title");
    assert_eq!(status_text.0, "New message");
    assert_eq!(status_text.1.as_deref(), Some("Draft saved 9:52"));
}

// ---- Inline reply (compose-reply-inline frame, D145) -------------------------

#[gpui::test]
fn inline_reply_follows_the_reply_frame(cx: &mut TestAppContext) {
    use fini_app::design_capture;
    use fini_app::views::main::model::Pane;
    let shared: SharedRef = design_capture::shared("reply", false);
    shared.borrow_mut().now_ms = design_capture::NOW;
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let mut model = WindowModel::new(shared.clone(), WindowKind::Viewer);
    model.view = fini_app::state::mailbox::View::Important;
    model.layout.reader = fini_app::state::layout::ReaderPosition::Off;
    model.cursor = model.rows().iter().position(|r| r.thread.as_str() == "t-harbour").unwrap();
    model.stacked_open = true;
    model.focus = Pane::Reader;
    design_capture::open_reply(&mut model);
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(model, None, window, cx));
    vcx.simulate_resize(size(px(1440.), px(944.)));
    vcx.run_until_parked();
    // One header line with From in it, and the pop-out key at its right.
    let header = vcx.debug_bounds("compose-inline-header").expect("header line");
    let from = vcx.debug_bounds("compose-from").expect("From stays visible (REQ-CMP-12)");
    assert!(header.contains(&from.origin), "From sits in the header line");
    let pop = vcx.debug_bounds("compose-popout-hint").expect("pop-out hint");
    assert!(x(pop) > x(from), "pop-out at the right");
    // While the body has focus the recipient rows give way.
    assert!(vcx.debug_bounds("compose-to").is_none(), "no To row while writing");
    assert!(vcx.debug_bounds("compose-subject").is_none());
    let body = vcx.debug_bounds("compose-body").expect("body");
    assert!(body.origin.y > header.origin.y);
    // Send and the key line under the body.
    let send = vcx.debug_bounds("compose-send").expect("Send");
    let hints = vcx.debug_bounds("compose-inline-hints").expect("key hints");
    assert!(send.origin.y > body.origin.y && x(hints) > x(send));
    // The card sits inside the reader, under the thread.
    let reader = vcx.debug_bounds("reader").expect("reader");
    let composer = vcx.debug_bounds("composer").expect("composer");
    assert!(reader.contains(&composer.origin));
    // The reply opened scrolled into view: Send is inside the reader, whole.
    vcx.update(|w, _| w.refresh());
    vcx.run_until_parked();
    let send = vcx.debug_bounds("compose-send").expect("Send");
    assert!(send.bottom_left().y <= reader.bottom_left().y, "Send in view: {send:?} vs {reader:?}");
    // Focusing recipients brings the rows back.
    view.update(vcx, |v, cx| {
        v.model.compose.as_mut().unwrap().draft.focus = fini_app::state::compose::ComposeFocus::Recipients;
        cx.notify();
    });
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("compose-to").is_some(), "To row while editing recipients");
    // The reply line stays above the rows: it carries pop-out and the close
    // control, which must always be reachable (D163).
    assert!(vcx.debug_bounds("compose-close").is_some(), "close control while editing recipients");
}

/// D148: a Critical band item from a sender still waiting in the Screener is
/// marked "New sender"; a screened sender's is not. D148's two-thirds snippet cap
/// is withdrawn (Patrick, 2026-12-16): snippets run to the row's content edge.
#[gpui::test]
fn critical_band_marks_unscreened_senders_and_snippets_reach_the_edge(cx: &mut TestAppContext) {
    use fini_core::label::Label;
    let mb = Builder::default()
        .account("me", "ME", "me@example.com")
        .thread("me", "t-known", "Harbour Legal", "Countersign", MailClass::Critical, &[])
        .at("t-known", 5_000_000)
        .thread("me", "t-new", "Bank Security", "Verify your account now", MailClass::Critical, &[Label::Screener])
        .at("t-new", 4_000_000)
        .thread("me", "t-imp", "Mia", "Dinner", MailClass::Important, &[])
        .at("t-imp", 3_000_000)
        .build();
    let (view, vcx, _shared) = open(cx, mb);
    vcx.run_until_parked();
    let rows = view.read_with(vcx, |v, _| v.model.rows().into_iter().filter(|r| r.critical_band).map(|r| r.thread.as_str().to_string()).collect::<Vec<_>>());
    let k_new = rows.iter().position(|t| t == "t-new").expect("t-new in the band");
    let k_known = rows.iter().position(|t| t == "t-known").expect("t-known in the band");
    assert!(vcx.debug_bounds(Box::leak(format!("band-new-sender-{k_new}").into_boxed_str())).is_some(), "unscreened sender marked");
    assert!(vcx.debug_bounds(Box::leak(format!("band-new-sender-{k_known}").into_boxed_str())).is_none(), "screened sender not marked");
    let hint = vcx.debug_bounds("row-done-hint");
    let mut checked = 0;
    for i in 0..6 {
        if let Some(sn) = vcx.debug_bounds(Box::leak(format!("row-snippet-{i}").into_boxed_str())) {
            let row = vcx.debug_bounds(Box::leak(format!("row-{i}").into_boxed_str())).expect("row drawn");
            // The content edge: the row's padding, or 12 pt before the cursor row's done hint.
            let edge = match hint {
                Some(h) if h.origin.y >= row.origin.y && h.origin.y < row.origin.y + row.size.height => h.origin.x - gpui::px(12.),
                _ => row.origin.x + row.size.width - gpui::px(12.),
            };
            let end = sn.origin.x + sn.size.width;
            assert!((end - edge).abs() <= gpui::px(2.), "snippet {i} ends at {end:?}, not the content edge {edge:?}");
            checked += 1;
        }
    }
    assert!(checked > 0, "some snippet drawn");
}

/// window-empty-loading-offline-states (D149): the empty list is a centred
/// card in four states, its buttons run their commands, and 03's lines
/// (REQ-WIN-19) still label it.
#[gpui::test]
fn empty_list_follows_the_states_frame(cx: &mut TestAppContext) {
    use fini_app::state::mailbox::{Health, View};
    use fini_app::views::main::model::EmptyKind;
    let base = || {
        let mut b = Builder::default().account("me", "Personal", "me@example.com").account("dev", "Deverge", "dev@example.com");
        for i in 0..3 {
            b = b.thread("dev", &format!("n{i}"), "GitHub", "CI", MailClass::Notification, &[]);
        }
        b
    };
    // Inbox zero: "All clear." with Open Other and its go-to key.
    let (view, vcx, shared) = open(cx, base().build());
    view.update(vcx, |v, _| v.model.go(View::Important));
    vcx.run_until_parked();
    let card = view.read_with(vcx, |v, _| v.model.empty_card().unwrap());
    assert_eq!(card.kind, EmptyKind::Clear);
    assert_eq!((card.eyebrow.as_str(), card.title.as_str()), ("INBOX ZERO", "All clear."));
    assert_eq!(card.body, "Nothing important across 2 accounts. 3 in Other.");
    assert_eq!(card.actions[0].0, "Open Other");
    assert_eq!(card.actions[0].1, "G O");
    assert!(card.footer.contains(&"Deverge synced 09:14".to_string()), "REQ-WIN-19 lines kept: {:?}", card.footer);
    let lines = view.read_with(vcx, |v, _| v.model.empty_state().unwrap());
    assert_eq!(lines[1], "Nothing here", "03's lines unchanged");
    assert!(vcx.debug_bounds("empty-card").is_some());
    let b = vcx.debug_bounds("empty-action-0").expect("Open Other drawn");
    vcx.simulate_click(b.center(), Modifiers::default());
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert_eq!(v.model.view, View::Other, "the button opens Other"));
    // Offline: Retry with the live sync key; the queue count in the sentence.
    view.update(vcx, |v, _| v.model.go(View::Important));
    shared.borrow_mut().mailbox.online = false;
    vcx.update(|w, _| w.refresh());
    vcx.run_until_parked();
    let card = view.read_with(vcx, |v, _| v.model.empty_card().unwrap());
    assert_eq!(card.kind, EmptyKind::Offline);
    assert_eq!(card.title, "You're offline");
    assert_eq!(card.actions[0].0, "Retry");
    assert_eq!(card.actions[0].2, "fini.sync_now");
    assert!(!card.actions[0].1.is_empty(), "Retry shows its key");
    assert!(vcx.debug_bounds("empty-action-0").is_some());
    // Loading: the first sync's progress, numbers grouped.
    shared.borrow_mut().mailbox.online = true;
    shared.borrow_mut().mailbox.accounts[1].health = Health::FirstSync { done: 1204, total: 3880 };
    vcx.update(|w, _| w.refresh());
    vcx.run_until_parked();
    let card = view.read_with(vcx, |v, _| v.model.empty_card().unwrap());
    assert_eq!(card.kind, EmptyKind::Loading);
    assert_eq!(card.title, "Syncing Deverge…");
    assert_eq!(card.body, "Fetching 1,204 of 3,880 messages. You can triage what has already arrived.");
    assert!(card.actions.is_empty());
    // Auth expired comes first: Sign in again (primary) and Remove.
    shared.borrow_mut().mailbox.accounts[0].health = Health::AuthExpired;
    vcx.update(|w, _| w.refresh());
    vcx.run_until_parked();
    let card = view.read_with(vcx, |v, _| v.model.empty_card().unwrap());
    assert_eq!(card.kind, EmptyKind::AuthExpired);
    assert_eq!(card.title, "Personal account needs you");
    assert!(card.body.contains("me@example.com") && card.body.contains("Mail is not syncing."), "{}", card.body);
    assert_eq!(card.actions.iter().map(|a| a.2.as_str()).collect::<Vec<_>>(), ["fini.reauth_account", "fini.account.remove"]);
    assert_eq!(card.actions[1].3.as_deref(), Some("me"), "Remove names the account");
    let b = vcx.debug_bounds("empty-action-1").expect("Remove drawn");
    vcx.simulate_click(b.center(), Modifiers::default());
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert!(matches!(&v.model.dialog, Some(fini_app::views::main::model::Dialog::Revoke { account, .. }) if account.as_str() == "me"), "Remove asks first"));
}

/// The four empty-list capture scenes draw headless before any capture
/// (D149): each gives its card, with no list rows and no Critical band.
#[gpui::test]
fn empty_list_capture_scenes_draw_headless(cx: &mut TestAppContext) {
    use fini_app::views::main::model::EmptyKind;
    for (state, kind) in [("clear", EmptyKind::Clear), ("loading", EmptyKind::Loading), ("offline", EmptyKind::Offline), ("auth", EmptyKind::AuthExpired)] {
        let shared: SharedRef = fini_app::design_capture::shared("inbox", false);
        let s2 = shared.clone();
        cx.update(|cx| app::init(cx, s2));
        let s3 = shared.clone();
        let (view, vcx) = cx.add_window_view(move |window, cx| {
            let mut m = WindowModel::new(s3, WindowKind::Viewer);
            fini_app::design_capture::empty_list(&mut m, state);
            MainView::new(m, None, window, cx)
        });
        vcx.simulate_resize(size(px(1440.), px(944.)));
        vcx.run_until_parked();
        let card = view.read_with(vcx, |v, _| v.model.empty_card()).unwrap_or_else(|| panic!("{state}: no card"));
        assert_eq!(card.kind, kind, "{state}");
        assert!(vcx.debug_bounds("empty-card").is_some(), "{state}: card drawn");
        assert!(vcx.debug_bounds("critical-band").is_none(), "{state}: no band");
        if state == "offline" {
            assert!(card.body.contains("6 changes"), "{}", card.body);
        }
        if state == "auth" {
            assert_eq!(card.title, "Client account needs you");
        }
        vcx.update(|w, _| w.remove_window());
        cx.run_until_parked();
    }
}

/// D149: the empty card sits in the middle of the list column, as the frame
/// centres it, not at the top.
#[gpui::test]
fn empty_card_is_centred_in_the_list(cx: &mut TestAppContext) {
    use fini_app::state::mailbox::View;
    let (view, vcx, _shared) = open(cx, Builder::default().account("me", "ME", "me@example.com").build());
    view.update(vcx, |v, _| v.model.go(View::Important));
    vcx.run_until_parked();
    let list = vcx.debug_bounds("empty-state").expect("empty state");
    let card = vcx.debug_bounds("empty-card").expect("card");
    let mid_list = f32::from(list.origin.y) + f32::from(list.size.height) / 2.;
    let mid_card = f32::from(card.origin.y) + f32::from(card.size.height) / 2.;
    assert!(f32::from(list.size.height) > 400., "fills the column: {list:?}");
    assert!((mid_list - mid_card).abs() < 4., "centred: list {list:?} card {card:?}");
}

/// Context Menus — Message Row (D150): right-click draws the menu at the
/// pointer; hovering Classify opens its submenu; a click runs the item and
/// closes it; Escape and a click outside close it; arrows move the highlight.
#[gpui::test]
fn row_context_menu_follows_the_frame(cx: &mut TestAppContext) {
    use gpui::MouseUpEvent;
    let (view, vcx, _shared) = open(cx, fixture::demo());
    vcx.run_until_parked();
    let rows_before = view.read_with(vcx, |v, _| v.model.rows().len());
    // The first list row: band rows are the band card's lines, not rows (P5).
    let first = view.read_with(vcx, |v, _| v.model.rows().iter().position(|r| !r.critical_band).expect("a list row"));
    let r = vcx.debug_bounds(Box::leak(format!("row-{first}").into_boxed_str())).expect("first list row drawn");
    let at = r.center();
    vcx.simulate_event(MouseDownEvent { position: at, button: MouseButton::Right, modifiers: Modifiers::default(), click_count: 1, first_mouse: false });
    vcx.simulate_event(MouseUpEvent { position: at, button: MouseButton::Right, modifiers: Modifiers::default(), click_count: 1 });
    vcx.run_until_parked();
    let menu = vcx.debug_bounds("row-menu").expect("menu drawn");
    assert!((f32::from(menu.origin.x) - f32::from(at.x)).abs() < 2., "at the pointer: {menu:?} {at:?}");
    // Opens at the pointer, moved up only as far as keeps it in the window.
    let bottom = f32::from(menu.origin.y) + f32::from(menu.size.height);
    assert!(f32::from(menu.origin.y) <= f32::from(at.y) + 1. && bottom <= 800. - 7., "in the window: {menu:?}");
    assert!((f32::from(menu.origin.y) - f32::from(at.y)).abs() < 2. || (bottom - 792.).abs() < 2., "at the pointer or flush with the bottom margin: {menu:?}");
    assert_eq!(f32::from(menu.size.width), 260.);
    let item0 = vcx.debug_bounds("row-menu-item-0").unwrap();
    assert_eq!(f32::from(item0.size.height), 26.);
    // Arrow keys move the highlight; Escape closes.
    vcx.simulate_keystrokes("down");
    assert_eq!(view.read_with(vcx, |v, _| v.model.row_menu.as_ref().unwrap().highlight), Some(0));
    vcx.simulate_keystrokes("escape");
    assert!(view.read_with(vcx, |v, _| v.model.row_menu.is_none()), "Escape closes");
    assert_eq!(view.read_with(vcx, |v, _| v.model.rows().len()), rows_before, "Escape ran nothing");
    // Reopen, open Classify's submenu, close by clicking outside.
    vcx.simulate_event(MouseDownEvent { position: at, button: MouseButton::Right, modifiers: Modifiers::default(), click_count: 1, first_mouse: false });
    vcx.run_until_parked();
    let items = view.read_with(vcx, |v, _| v.model.row_menu.as_ref().unwrap().items.clone());
    let classify = items.iter().position(|i| i.as_ref().is_some_and(|i| i.title == "Classify")).unwrap();
    let done = items.iter().position(|i| i.as_ref().is_some_and(|i| i.title == "Done")).unwrap();
    let c = vcx.debug_bounds(Box::leak(format!("row-menu-item-{classify}").into_boxed_str())).unwrap();
    vcx.simulate_click(c.center(), Modifiers::default());
    vcx.run_until_parked();
    let sub = vcx.debug_bounds("row-submenu").expect("submenu drawn");
    assert!(f32::from(sub.origin.x) > f32::from(menu.origin.x) + 200., "beside the menu: {sub:?}");
    vcx.simulate_click(gpui::point(px(5.), px(790.)), Modifiers::default());
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("row-menu").is_none(), "a click outside closes it");
    // Reopen and choose Done: the clicked row leaves the list.
    vcx.simulate_event(MouseDownEvent { position: at, button: MouseButton::Right, modifiers: Modifiers::default(), click_count: 1, first_mouse: false });
    vcx.run_until_parked();
    let thread = view.read_with(vcx, |v, _| v.model.rows()[first].thread.clone());
    let d = vcx.debug_bounds(Box::leak(format!("row-menu-item-{done}").into_boxed_str())).unwrap();
    vcx.simulate_click(d.center(), Modifiers::default());
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("row-menu").is_none(), "closes after running");
    assert!(view.read_with(vcx, |v, _| !v.model.rows().iter().any(|r| r.thread == thread)), "Done ran on the right-clicked row");
}

/// The context-menu capture scene draws headless before any capture (D150).
#[gpui::test]
fn row_menu_capture_scene_draws_headless(cx: &mut TestAppContext) {
    let shared: SharedRef = fini_app::design_capture::shared("inbox", false);
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let s3 = shared.clone();
    let (view, vcx) = cx.add_window_view(move |window, cx| {
        let mut m = WindowModel::new(s3, WindowKind::Viewer);
        m.view = fini_app::state::mailbox::View::Important;
        fini_app::design_capture::row_menu(&mut m);
        MainView::new(m, None, window, cx)
    });
    vcx.simulate_resize(size(px(1440.), px(944.)));
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("row-menu").is_some(), "menu drawn");
    let h = view.read_with(vcx, |v, _| v.model.row_menu.as_ref().and_then(|m| m.highlight));
    assert!(h.is_some(), "Done highlighted");
}

/// menu-bar-app-file-edit-view (D152): Fini › Services reaches AppKit as
/// the system Services submenu, not a plain item titled "Services ▸".
#[gpui::test]
fn fini_menu_services_is_the_system_submenu(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, fixture::demo());
    view.update_in(vcx, |v, window, cx| v.after_change(window, cx));
    vcx.run_until_parked();
    vcx.update(|_, cx| {
        let menus = cx.get_menus().unwrap();
        let app = menus.iter().find(|m| m.name.as_ref() == "Fini").expect("Fini menu");
        assert!(app.items.iter().any(|i| matches!(i, gpui::OwnedMenuItem::SystemMenu(m) if m.name.as_ref() == "Services")), "Services is AppKit's submenu");
        assert!(!app.items.iter().any(|i| matches!(i, gpui::OwnedMenuItem::Action { name, .. } if name.contains('▸'))), "no item carries a ▸ in its title");
    });
}

/// In the narrowest sidebar an account's long name gives way: "⚠ auth", the triangle
/// and the count stay whole and in the row (D212).
#[gpui::test]
fn win_22_a_long_account_name_never_pushes_out_what_follows(cx: &mut TestAppContext) {
    let (view, vcx, shared) = open_active(cx);
    let [long, other] = [0, 1].map(|i| shared.borrow().mailbox.accounts[i].id().clone());
    {
        let a = &mut shared.borrow_mut().mailbox.accounts[0];
        a.name = "The Northwind Trading Company of Melbourne".into();
        a.health = fini_app::state::mailbox::Health::AuthExpired;
    }
    view.update(vcx, |v, cx| {
        v.model.layout.sidebar_width = 180.;
        cx.notify();
    });
    vcx.run_until_parked();
    let i = view.read_with(vcx, |v, _| (0..v.model.sidebar().len()).find(|&i| v.model.sidebar_account(i).is_some_and(|a| a == long))).unwrap();
    let mut at = |sel: String| vcx.debug_bounds(Box::leak(sel.clone().into_boxed_str())).unwrap_or_else(|| panic!("`{sel}` is not drawn"));
    let row = at(format!("sidebar-item-{long}"));
    let [name, auth, triangle, count] = [format!("sidebar-label-{long}"), format!("sidebar-auth-{i}"), format!("sidebar-disclosure-{i}"), format!("sidebar-count-{i}")].map(&mut at);
    assert!(row.size.width <= px(180.));
    assert!(name.size.width >= px(10.), "some of the name is left: {name:?}");
    for (a, b) in [(name, auth), (auth, triangle), (triangle, count)] {
        assert!(a.right() <= b.left(), "{a:?} before {b:?}");
    }
    assert!(auth.size.width > px(25.) && triangle.size.width == px(22.) && count.right() <= row.right(), "{auth:?} {triangle:?} {count:?}");
    // One line: as high as the row beside it.
    assert_eq!(row.size.height, at(format!("sidebar-item-{other}")).size.height);
}

// ⌘-hold sidebar hints (D161) ------------------------------------------------

/// The main window, active (as the frontmost window is): the hints only
/// show in the key window.
fn open_active(cx: &mut TestAppContext) -> (gpui::Entity<MainView>, &mut VisualTestContext, SharedRef) {
    // The inbox frame's mail: counts on Inbox, Other, the accounts…
    let shared = fini_app::design_capture::shared("inbox", false);
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let s3 = shared.clone();
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.run_until_parked();
    vcx.update(|w, _| w.activate_window());
    vcx.run_until_parked();
    assert!(vcx.update(|w, _| w.is_window_active()));
    (view, vcx, shared)
}

fn cmd_down() -> Modifiers {
    Modifiers { platform: true, ..Default::default() }
}

/// The sidebar rows and labels whose geometry must not move when hints show.
const HINT_ROWS: [&str; 8] = ["inbox", "important", "other", "notifications", "marketing", "screener", "starred", "muted"];

fn sidebar_geometry(vcx: &mut VisualTestContext) -> Vec<(String, gpui::Bounds<gpui::Pixels>)> {
    let mut v = vec![];
    for r in HINT_ROWS {
        for sel in [format!("sidebar-item-{r}"), format!("sidebar-label-{r}")] {
            if let Some(b) = vcx.debug_bounds(Box::leak(sel.clone().into_boxed_str())) {
                // A label's width is the slot it fills; where its text sits is
                // its origin and height.
                let b = if sel.starts_with("sidebar-label") { gpui::Bounds { origin: b.origin, size: gpui::size(px(0.), b.size.height) } } else { b };
                v.push((sel, b));
            }
        }
    }
    if let Some(b) = vcx.debug_bounds("sidebar-all-accounts") {
        v.push(("sidebar-all-accounts".into(), b));
    }
    v
}

fn shows_hints(view: &gpui::Entity<MainView>, vcx: &mut VisualTestContext) -> bool {
    let flag = view.read_with(vcx, |v, _| v.cmd_hints);
    let drawn = vcx.debug_bounds("sidebar-hint-inbox").is_some();
    assert_eq!(flag, drawn, "the drawn hints follow the state");
    drawn
}

fn reveal(view: &gpui::Entity<MainView>, vcx: &mut VisualTestContext) {
    vcx.simulate_modifiers_change(cmd_down());
    vcx.run_until_parked();
    vcx.executor().advance_clock(fini_app::views::main::HINT_DELAY + std::time::Duration::from_millis(20));
    vcx.run_until_parked();
    assert!(shows_hints(view, vcx), "⌘ held past the delay shows the hints");
}

#[gpui::test]
fn win_25_sidebar_hints_hidden_by_default(cx: &mut TestAppContext) {
    let (view, vcx, _) = open_active(cx);
    assert!(!shows_hints(&view, vcx));
    assert!(vcx.debug_bounds("sidebar-hint-screener").is_none() && vcx.debug_bounds("sidebar-hint-all-accounts").is_none());
    // A row shows its label and its count, and no key.
    assert!(vcx.debug_bounds("sidebar-label-inbox").is_some());
    let counts = HINT_ROWS.iter().filter(|r| vcx.debug_bounds(Box::leak(format!("sidebar-countv-{r}").into_boxed_str())).is_some()).count();
    assert!(counts > 0, "counts drawn");
}

#[gpui::test]
fn win_25_holding_cmd_past_the_delay_shows_hints_in_the_count_slot(cx: &mut TestAppContext) {
    let (view, vcx, _) = open_active(cx);
    let before = sidebar_geometry(vcx);
    assert!(before.len() >= 10, "{before:?}");
    vcx.simulate_modifiers_change(cmd_down());
    vcx.run_until_parked();
    vcx.executor().advance_clock(fini_app::views::main::HINT_DELAY - std::time::Duration::from_millis(50));
    vcx.run_until_parked();
    assert!(!shows_hints(&view, vcx), "not before the delay");
    vcx.executor().advance_clock(std::time::Duration::from_millis(100));
    vcx.run_until_parked();
    assert!(shows_hints(&view, vcx), "after the delay");
    assert!(vcx.debug_bounds("sidebar-hint-screener").is_some() && vcx.debug_bounds("sidebar-hint-all-accounts").is_some());
    assert!(vcx.debug_bounds("sidebar-hint-important").is_none(), "Important has no Go item of its own (09, D73)");
    // The hint takes the count's slot: no row or label moves or resizes.
    assert_eq!(sidebar_geometry(vcx), before);
}

#[gpui::test]
fn win_25_a_quick_cmd_shortcut_never_shows_hints(cx: &mut TestAppContext) {
    let (view, vcx, _) = open_active(cx);
    vcx.simulate_modifiers_change(cmd_down());
    vcx.run_until_parked();
    vcx.executor().advance_clock(std::time::Duration::from_millis(120));
    vcx.simulate_keystrokes("cmd-1");
    // ⌘ is still down, well past the delay: the shortcut cancelled the reveal.
    vcx.executor().advance_clock(std::time::Duration::from_millis(900));
    vcx.run_until_parked();
    assert!(!shows_hints(&view, vcx));
    vcx.simulate_modifiers_change(Modifiers::none());
    vcx.run_until_parked();
    assert!(!shows_hints(&view, vcx));
}

#[gpui::test]
fn win_25_releasing_cmd_hides_hints_at_once(cx: &mut TestAppContext) {
    let (view, vcx, _) = open_active(cx);
    reveal(&view, vcx);
    vcx.simulate_modifiers_change(Modifiers::none());
    vcx.run_until_parked();
    assert!(!shows_hints(&view, vcx), "no delay on release");
    // ⌘ plus another modifier is not "⌘ held" either.
    reveal(&view, vcx);
    vcx.simulate_modifiers_change(Modifiers { platform: true, shift: true, ..Default::default() });
    vcx.run_until_parked();
    assert!(!shows_hints(&view, vcx));
}

#[gpui::test]
fn win_25_losing_focus_hides_hints(cx: &mut TestAppContext) {
    let (view, vcx, _) = open_active(cx);
    reveal(&view, vcx);
    vcx.deactivate_window();
    vcx.run_until_parked();
    assert!(!shows_hints(&view, vcx), "⌘-Tab away must not leave them on");
}

/// The audit: every sidebar destination with a hint has a Go menu item with
/// the same key, and the hint is the keymap's binding (so Screener is G Y,
/// as 09 binds it, not the frame's old G K).
#[gpui::test]
fn win_25_every_sidebar_hint_is_its_go_menu_items_key(cx: &mut TestAppContext) {
    use fini_app::views::main::{sidebar_command, sidebar_hint};
    let (view, vcx, shared) = open_active(cx);
    let (state, dynamic, entries) = view.read_with(vcx, |v, _| (v.model.menu_state(), v.model.dynamic(), v.model.sidebar()));
    let sh = shared.borrow();
    let menus = fini_app::menus::build(&state, &dynamic, &sh.keymap);
    let go = menus.iter().find(|m| m.title == "Go").unwrap().flat();
    let key_of = |i: &fini_app::menus::BuiltItem| i.key_equivalent.as_ref().map(|k| k.display(sh.keymap.platform)).or(i.hint.clone());
    let mut checked = 0;
    for (k, (_, v)) in entries.iter().enumerate() {
        match v {
            Some(fini_app::state::mailbox::View::Important) => assert_eq!(sidebar_hint(&sh, None, v.as_ref()), None),
            Some(v) => {
                let Some(c) = sidebar_command(v) else { continue };
                let hint = sidebar_hint(&sh, None, Some(v)).unwrap_or_else(|| panic!("{v:?} has a key"));
                let item = go.iter().find(|i| i.command.as_deref() == Some(c)).unwrap_or_else(|| panic!("Go has {c}"));
                assert_eq!(key_of(item).as_deref(), Some(hint.as_str()), "{c}");
                checked += 1;
            }
            None => {
                let Some(a) = view.read_with(vcx, |m, _| m.model.sidebar_account(k)) else { continue };
                let hint = sidebar_hint(&sh, Some(&a), None).unwrap_or_else(|| panic!("{a:?} has ⌘n"));
                let item = go.iter().find(|i| i.command.as_deref() == Some("fini.account.n") && key_of(i).as_deref() == Some(hint.as_str()));
                assert!(item.is_some(), "Go › Account has {hint} for {a:?}");
                checked += 1;
            }
        }
    }
    assert!(checked >= 9, "{checked}");
    assert_eq!(sidebar_hint(&sh, None, Some(&fini_app::state::mailbox::View::Screener)).as_deref(), Some("G Y"));
    assert_eq!(sidebar_hint(&sh, None, Some(&fini_app::state::mailbox::View::Other)).as_deref(), Some("G O"));
    assert_eq!(sidebar_hint(&sh, Some(&fini_core::ids::AccountId::from("personal")), None).as_deref(), Some("⌘1"));
    drop(sh);
    assert_eq!(view.read_with(vcx, |v, _| v.model.sidebar_count_labels())[entries.iter().position(|(_, v)| *v == Some(fini_app::state::mailbox::View::Other)).unwrap()].as_deref(), Some("2"));
}

/// A long file name on a compose chip leaves room for the size and for the
/// button that removes it.
#[gpui::test]
fn a_long_file_name_stays_inside_the_compose_window(cx: &mut TestAppContext) {
    use fini_app::design_capture;
    let shared = design_capture::shared("compose", false);
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let model = design_capture::compose_window(&shared);
    let eng = fini_app::compose::engine(&shared);
    let id = *eng.borrow().hosts.values().next().expect("a composer");
    let name = "statement_of_work_with_every_page_".repeat(6) + ".pdf";
    eng.borrow_mut().get_mut(id).unwrap().attachments[0].name = name.clone();
    let (_, vcx) = cx.add_window_view(move |window, cx| MainView::new(model, None, window, cx));
    let chip_id: &'static str = Box::leak(format!("attachment-{name}").into_boxed_str());
    for wide in [821., 520.] {
        vcx.simulate_resize(size(px(wide), px(721.)));
        vcx.run_until_parked();
        let chip = vcx.debug_bounds(chip_id).expect("the chip");
        let remove = vcx.debug_bounds("attachment-remove").expect("its remove button");
        assert!(chip.right() <= px(wide), "at {wide}: {chip:?}");
        assert!(remove.right() <= chip.right() && remove.size.width > px(8.), "at {wide}: {remove:?} in {chip:?}");
    }
}

// One name per account (D215) -------------------------------------------------

/// The filter tag: one dot, the name cut at its end, and the × always there.
#[gpui::test]
fn win_23_a_long_name_leaves_the_tag_its_cross(cx: &mut TestAppContext) {
    let (view, vcx, shared) = open_active(cx);
    let id = shared.borrow().mailbox.accounts[0].id().clone();
    for (name, wide) in [("The Northwind Trading Company of Melbourne", 1300.), ("The Northwind Trading Company of Melbourne", 700.), ("Me", 1300.)] {
        shared.borrow_mut().mailbox.accounts[0].name = name.into();
        vcx.simulate_resize(size(px(wide), px(800.)));
        view.update(vcx, |v, cx| {
            v.model.filter = vec![id.clone()];
            cx.notify();
        });
        vcx.run_until_parked();
        let [tag, text, cross] = ["filter-token", "filter-token-name", "filter-token-x"].map(|s| vcx.debug_bounds(s).unwrap_or_else(|| panic!("{s} is not drawn at {wide}")));
        assert!(tag.size.width <= px(160.), "{name} at {wide}: {tag:?}");
        assert!(text.size.width > px(8.) && text.right() <= cross.left(), "{name} at {wide}: {text:?} {cross:?}");
        assert!(cross.size.width > px(4.) && cross.right() <= tag.right(), "{name} at {wide}: {cross:?} in {tag:?}");
        view.read_with(vcx, |v, _| assert!(!v.model.filter_tokens()[0].name.contains('●')));
    }
    let cross = vcx.debug_bounds("filter-token-x").unwrap();
    vcx.simulate_click(cross.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(view.read_with(vcx, |v, _| v.model.filter.is_empty()));
}

/// In a sentence, a title and a menu a name has 40 characters at most, so that
/// what follows it is still read.
#[gpui::test]
fn win_23_a_long_name_is_cut_in_sentences(cx: &mut TestAppContext) {
    let (view, vcx, shared) = open_active(cx);
    let long = "The Northwind Trading Company of Melbourne";
    let cut = "The Northwind Trading Company of Melbou…";
    assert_eq!(cut.chars().count(), 40);
    let id = {
        let a = &mut shared.borrow_mut().mailbox.accounts[0];
        a.name = long.into();
        a.health = fini_app::state::mailbox::Health::AuthExpired;
        a.id().clone()
    };
    view.update(vcx, |v, _| v.model.filter = vec![id]);
    view.read_with(vcx, |v, _| {
        let m = &v.model;
        assert!(m.title().contains(&format!("· {cut} — Fini")), "{}", m.title());
        assert!(m.banners().iter().any(|b| b.text == format!("{cut}: sign-in expired. Press ⏎ to sign in again.")));
        assert_eq!(m.dynamic().accounts[0].label, cut);
        assert_eq!(shared.borrow().mailbox.accounts[0].unhealthy_line().unwrap(), format!("{cut}: sign-in expired"));
        assert_eq!(m.filter_tokens()[0].name, long, "the tag cuts by width, and is read whole");
    });
}
