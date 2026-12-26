//! Whatever Fini offers does something (REQ-MNU-08): every command of the
//! menus, the row and attachment menus, the Dock menu, the footer and the
//! palette is run in each kind of window, and one that changes nothing and
//! says nothing anywhere fails here. `WindowModel::run` cannot tell: it
//! answers true for a command nothing handles.

use fini_app::commands::{self, UNSHIPPED};
use fini_app::design_capture as dc;
use fini_app::menus::{self, ContextItem, Node};
use fini_app::palette::EntryKind;
use fini_app::state::mailbox::View;
use fini_app::views::main::model::{Overlay, Pane, WindowModel};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

/// Offered, and nothing happens yet. Each waits for the pull request that
/// builds it; the test fails when one starts to work and is still listed.
const NOT_YET: &[(&str, &str)] = &[
    ("fini.account.add", "PR 2 opens the add-account sheet"),
    ("fini.settings.accounts", "PR 2 opens Settings › Accounts"),
    ("fini.sync_account", "PR 2 syncs the one account"),
    ("fini.sync_status", "PR 2 opens Sync Activity"),
    ("fini.copy_gmail_link", "PR 2 copies the link"),
    ("fini.copy_message_id", "PR 2 copies the Message-ID"),
    ("fini.copy_sender", "PR 2 copies the address"),
    ("fini.open_in_gmail", "PR 2 opens the browser"),
    ("fini.next_message", "PR 2 moves between messages"),
    ("fini.previous_message", "PR 2 moves between messages"),
    ("fini.expand_all", "PR 2 expands the thread"),
    ("fini.collapse_all", "PR 2 collapses the thread"),
    ("fini.page_down", "PR 2 scrolls the message"),
    ("fini.page_up", "PR 2 scrolls the message"),
    ("window.close_all", "PR 2 closes the windows"),
    ("window.minimize_all", "PR 2 minimises the windows"),
    ("text.paste_plain", "PR 2 pastes without style"),
    ("fini.find", "PR 2 draws the find field, or hides the three"),
    ("fini.find_next", "with fini.find"),
    ("fini.find_previous", "with fini.find"),
];

/// Works, but not where this test can see it. The reason names what it needs.
const NEEDS_MORE: &[(&str, &str)] = &[
    ("fini.attachment.next", "moves between files, and these messages have one: tests/app/attachments.rs"),
    ("fini.attachment.previous", "as next"),
    ("fini.attachment.open", "is handed to the desktop, which this test cannot watch: tests/app/attachments.rs"),
    ("fini.attachment.copy", "as open"),
    ("fini.attachment.reveal", "as open"),
    ("fini.view.raw_source", "needs the message's source from the store: tests/app/reader.rs"),
    ("fini.view.load_images", "needs a message with remote pictures: tests/app/reader.rs"),
    ("fini.view.original_colours", "needs a message drawn in dark mode: tests/app/reader.rs"),
];

/// Named in a view though the command is hidden from every list.
const DRAWN: &[(&str, &str)] = &[
    (
        "fini.window.agent_activity",
        "the toolbar button and the agent card's Review link: frames window-unified-inbox draw the button and REQ-WIN-14 asks for the link. Both wait for the Agent Activity window",
    ),
    ("fini.go_to.snoozed", "the key for a Snoozed row, which the sidebar leaves out while the command is hidden"),
];

const WINDOWS: [&str; 7] = ["list", "reader", "strip", "inline", "compose", "search", "drafts"];

fn window(kind: &str) -> WindowModel {
    let scene = if kind == "compose" { "compose" } else { "invite" };
    let shared = dc::shared(scene, false);
    dc::prepare_reader(scene);
    let mut m = if kind == "compose" { dc::compose_window(&shared) } else { dc::scene_model(shared, scene) };
    m.key_window = true;
    if m.width == 0.0 {
        (m.width, m.height) = (1440.0, 900.0);
    }
    match kind {
        "reader" => m.focus = Pane::Reader,
        "strip" => {
            m.focus = Pane::Reader;
            m.run("fini.attachment.focus_strip");
        }
        "inline" => {
            m.run("fini.reply_all");
        }
        "search" => m.go(View::Search("agreement".into())),
        "drafts" => {
            m.run("fini.go_to.agent_drafts");
        }
        _ => {}
    }
    m
}

/// What some commands act on: something to undo, a filter to clear. Whether it
/// changed the window.
fn prepare(m: &mut WindowModel, cmd: &str) -> bool {
    let before: &[&str] = match cmd {
        "fini.undo" => &["fini.star"],
        "fini.redo" => &["fini.star", "fini.undo"],
        "fini.history.back" => &["fini.go_to.sent"],
        "fini.history.forward" => &["fini.go_to.sent", "fini.history.back"],
        "fini.view.zoom_reset" => &["fini.view.zoom_in"],
        "fini.undone" => &["fini.done"],
        _ => &[],
    };
    let at = m.focused_thread();
    for c in before {
        m.run(c);
    }
    let mut touched = true;
    match cmd {
        "fini.account.all" => {
            let first = m.shared.borrow().mailbox.accounts[0].id().clone();
            m.filter = vec![first];
        }
        // Done took the conversation out of the inbox: stand on it in All mail.
        "fini.undone" => {
            m.go(View::AllMail);
            m.cursor = m.rows().iter().position(|r| Some(&r.thread) == at.as_ref()).unwrap_or(0);
        }
        "text.undo" | "text.redo" => {
            m.key(fini_app::keymap::Stroke::key("a"), Instant::now());
            if cmd == "text.redo" {
                m.run("text.undo");
            }
        }
        "fini.search.run" | "fini.search.recent_next" | "fini.search.recent_previous" => {
            m.shared.borrow_mut().mailbox.saved_searches.push("from:ana".into());
            m.run("fini.search");
            m.key(fini_app::keymap::Stroke::key("a"), Instant::now());
        }
        _ => touched = !before.is_empty(),
    }
    m.requests.clear();
    m.hint = None;
    m.toast = None;
    touched
}

/// All that a command can change or say in a window.
fn seen(m: &WindowModel) -> String {
    let engine = fini_app::compose::engine(&m.shared);
    let e = engine.borrow();
    let compose: Vec<_> = e.composers.values().map(|c| format!("{:?}", (&c.body, c.cursor, &c.selection, c.show_cc, c.show_bcc, c.rev, &c.warnings))).collect();
    let readers: Vec<_> = fini_app::reader::states()
        .iter()
        .map(|s| {
            let s = s.borrow();
            format!("{:?}", (s.metadata, s.raw.is_some(), s.focus, &s.selection))
        })
        .collect();
    // A sheet an area opens (the phone help) takes the keyboard.
    let sheets: Vec<_> = m.areas.iter().map(|a| a.context(m)).collect();
    // What the reader draws about a file: the one in focus, a download, a save panel.
    let files: Vec<_> = m
        .areas
        .iter()
        .filter_map(|a| a.as_any()?.downcast_ref::<fini_app::attachments::AttachmentsArea>())
        .map(|a| (a, a.services.as_ref().is_some_and(|s| s.handoff.quick_look.is_some())))
        .map(|(a, quick_look)| format!("{:?}", (quick_look, a.strip.focused, a.note.as_ref().map(|n| &n.line), a.waiting.is_some(), &a.save_panel, a.confirm.is_some())))
        .collect();
    let s = m.shared.borrow();
    let mail: Vec<_> = s.mailbox.messages.values().map(|x| format!("{:?}{:?}", x.id, x.labels)).collect();
    [
        format!("{:?}", (&m.view, &m.filter, m.focus, m.cursor, &m.selection, &m.layout, m.zoom, m.stacked_open)),
        format!("{:?}", (&m.dialog, &m.requests, &m.hint, &m.toast, m.spellcheck, m.unread_only, m.full_screen, &m.thread)),
        format!("{:?}", (m.compose.as_ref().map(|c| format!("{:?}{:?}", c.placement, c.draft)), &m.search.text, format!("{:?}", m.overlay), e.picker.is_some(), e.want_file_picker, sheets, files)),
        format!("{:?}", (&s.mailbox.notices, &s.mailbox.saved_searches, s.mailbox.offline_by_choice, s.settings.density, s.settings.theme)),
        format!("{compose:?}{readers:?}{mail:?}{:?}", fini_app::integration::hub().map(|h| h.cmds.lock().unwrap().len())),
    ]
    .join("\n")
}

type Offered = BTreeMap<String, BTreeSet<Option<String>>>;

fn add(out: &mut Offered, cmd: &str, arg: Option<String>) {
    out.entry(cmd.into()).or_default().insert(arg);
}

fn menu_nodes(nodes: &[Node], out: &mut Offered) {
    for n in nodes {
        match n {
            Node::Item(i) => {
                if let Some(c) = &i.command {
                    add(out, c, i.arg.clone());
                }
            }
            Node::Submenu { items, .. } => menu_nodes(items, out),
            Node::Separator => {}
        }
    }
}

fn context_items(items: Vec<Option<ContextItem>>, out: &mut Offered) {
    for i in items.into_iter().flatten() {
        if let Some(c) = &i.command {
            add(out, c, i.arg.clone());
        }
        context_items(i.submenu.into_iter().map(Some).collect(), out);
    }
}

/// Every command a window lists anywhere, with the choices it is offered with.
fn offered(m: &mut WindowModel) -> Offered {
    let mut out = Offered::new();
    let km = m.shared.borrow().keymap.clone();
    m.shared.borrow_mut().mailbox.mcp_enabled = true;
    for menu in menus::build(&m.menu_state(), &m.dynamic(), &km) {
        menu_nodes(&menu.items, &mut out);
    }
    for i in menus::dock(&m.menu_state(), &m.dynamic()) {
        add(&mut out, i.command.as_deref().unwrap(), i.arg.clone());
    }
    for (screener, blocked) in [(true, false), (false, true)] {
        context_items(menus::message_row_menu(&km, 1, screener, blocked), &mut out);
    }
    context_items(menus::attachment_chip_menu(&km, 2, &[]), &mut out);
    for e in m.palette_entries() {
        if let EntryKind::Command(c) = &e.kind {
            add(&mut out, c, None);
        }
    }
    out
}

#[test]
fn mnu_08_every_command_on_offer_does_something() {
    let mut all = Offered::new();
    for kind in WINDOWS {
        for (c, args) in offered(&mut window(kind)) {
            all.entry(c).or_default().extend(args);
        }
    }
    assert!(all.len() > 120, "only {} commands found", all.len());
    let excused = |c: &str| NOT_YET.iter().chain(NEEDS_MORE).any(|(x, _)| *x == c);
    // Building a window is slow, so one is kept until a command changes it.
    let mut works = BTreeSet::new();
    for kind in WINDOWS {
        let mut kept: Option<WindowModel> = None;
        for (cmd, args) in &all {
            for arg in args {
                if works.contains(cmd) {
                    break;
                }
                let mut m = kept.take().unwrap_or_else(|| window(kind));
                let touched = prepare(&mut m, cmd);
                let before = seen(&m);
                m.run_arg(cmd, arg.as_deref());
                if before != seen(&m) {
                    works.insert(cmd.clone());
                } else if !touched {
                    kept = Some(m);
                }
            }
        }
    }
    let (mut dead, mut stale) = (vec![], vec![]);
    for cmd in all.keys() {
        match (works.contains(cmd), excused(cmd)) {
            (false, false) => dead.push(format!("{cmd} ({})", commands::title(cmd))),
            (true, true) => stale.push(cmd.clone()),
            _ => {}
        }
    }
    assert!(dead.is_empty(), "offered, but they change nothing and say nothing; build them or add them to UNSHIPPED: {dead:#?}");
    assert!(stale.is_empty(), "these work now; take them off the exceptions: {stale:#?}");
    for (c, why) in NOT_YET.iter().chain(NEEDS_MORE) {
        assert!(all.contains_key(*c), "{c} is not offered, so it needs no exception ({why})");
    }
}

#[test]
fn mnu_08_a_hidden_command_is_listed_nowhere_and_its_key_does_nothing() {
    for c in UNSHIPPED {
        assert!(commands::info(c).is_some(), "{c} is not a command");
    }
    for kind in WINDOWS {
        let mut m = window(kind);
        let on = offered(&mut m);
        let bad: Vec<_> = UNSHIPPED.iter().filter(|c| on.contains_key(**c)).collect();
        assert!(bad.is_empty(), "{kind}: {bad:?}");
        let titles: Vec<String> = UNSHIPPED.iter().map(|c| commands::title(c)).collect();
        m.run("fini.shortcuts");
        assert!(matches!(m.overlay, Some(Overlay::Shortcuts(_))));
        for r in m.overlay_sections().iter().flat_map(|s| &s.rows) {
            assert!(!UNSHIPPED.contains(&r.command.as_str()), "{kind}: {} in the shortcut list", r.command);
        }
        m.run("overlay.close");
        let hints = m.footer_hint_pairs();
        assert!(!hints.iter().any(|(_, l)| titles.contains(l)), "{kind}: {hints:?}");
        let mut m = window(kind);
        let before = seen(&m);
        for c in UNSHIPPED {
            assert!(!m.run(c), "{c} is refused");
            assert_eq!(before, seen(&m), "{kind}: {c}");
        }
    }
}

/// A view that draws a hidden command must be on the list above, so that it is
/// not forgotten when the command ships.
#[test]
fn mnu_08_views_that_draw_a_hidden_command_are_known() {
    let views = [include_str!("../../src/views/main/mod.rs"), include_str!("../../src/views/reader/mod.rs"), include_str!("../../src/views/compose/mod.rs")];
    for c in UNSHIPPED {
        let drawn = views.iter().any(|v| v.contains(&format!("\"{c}\"")));
        assert_eq!(drawn, DRAWN.iter().any(|(x, _)| x == c), "{c}");
    }
    for (c, why) in DRAWN {
        assert!(UNSHIPPED.contains(c), "{c} ships now: {why}");
    }
}
