//! Menu bar, Dock and context menus (11 MNU; 14 REQ-PLT-04).

use fini_app::commands::UNSHIPPED;
use fini_app::keymap::user;
use fini_app::keymap::{KeySeq, Keymap, Platform, Preset};
use fini_app::menus::model::{spec_items, Cond, MenuState, TOP_LEVEL};
use fini_app::menus::{self, BuiltItem, BuiltMenu, Dynamic, AccountMenuInfo};
use fini_app::platform::spelling::{underlines, WordList};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::Health;
use fini_app::views::main::model::{Request, Shared, WindowModel};
use fini_core::class::MailClass;
use fini_core::ids::AccountId;
use std::cell::RefCell;
use std::rc::Rc;

fn mac() -> Keymap {
    Keymap::defaults(Platform::Mac, Preset::Fini)
}

fn item<'a>(menus: &'a [BuiltMenu], menu: &str, cmd: &str) -> &'a BuiltItem {
    menus.iter().find(|m| m.title == menu).unwrap().flat().into_iter().find(|i| i.command.as_deref() == Some(cmd)).unwrap_or_else(|| panic!("{menu} has {cmd}"))
}

fn base_state() -> MenuState {
    MenuState { main_window: true, window_key: true, windows_open: 1, online: true, accounts: 3, gmail_account: true, ..Default::default() }
}

fn user_km(src: &str) -> Keymap {
    let (km, issues) = user::build(Platform::Mac, Preset::Fini, Some(src)).unwrap();
    assert!(issues.is_empty(), "{issues:?}");
    km
}

#[test]
fn mnu_01_ten_top_level_menus_in_order() {
    let built = menus::build(&base_state(), &Dynamic::default(), &mac());
    let titles: Vec<&str> = built.iter().map(|m| m.title.as_str()).collect();
    assert_eq!(titles, ["Fini", "File", "Edit", "View", "Go", "Mailbox", "Message", "Format", "Window", "Help"]);
    assert_eq!(titles, TOP_LEVEL);
}

#[test]
fn mnu_03_every_enabled_when_cell_parses() {
    let bad: Vec<String> = spec_items().iter().filter_map(|i| i.cond.as_ref().err().cloned()).collect();
    assert!(bad.is_empty(), "{} unparsed:\n{}", bad.len(), bad.join("\n"));
    assert!(spec_items().iter().filter(|i| matches!(i.cond, Ok(Cond::Any(_)))).count() > 150);
}

/// One fixture state per condition term, plus item-specific ones.
fn states() -> Vec<(&'static str, MenuState)> {
    let b = base_state();
    let mut v = vec![
        ("selection 0", MenuState { selection: 0, ..b.clone() }),
        ("selection 1", MenuState { selection: 1, list_focus: true, inbox_view: true, view_threads: 5, selection_in_inbox: true, ..b.clone() }),
        ("selection 3", MenuState { selection: 3, list_focus: true, inbox_view: true, view_threads: 5, ..b.clone() }),
        ("compose inline", MenuState { compose: true, compose_text: true, compose_inline: true, draft_is_reply: true, editable_focus: true, text_undo: true, ..b.clone() }),
        ("compose window", MenuState { compose: true, compose_text: true, draft_has_recipient: true, editable_focus: true, ..b.clone() }),
        ("reader with message", MenuState { reader: true, reader_focus: true, selection: 1, html_message: true, thread_messages: 3, ..b.clone() }),
        ("reader without message", MenuState { reader: false, ..b.clone() }),
        ("offline", MenuState { online: false, selection: 1, ..b.clone() }),
        ("2+ recipients", MenuState { reader: true, selection: 1, recipients: 2, ..b.clone() }),
        ("has attachments", MenuState { reader: true, selection: 1, attachments: 3, ..b.clone() }),
        ("dark, zoomed, history", MenuState { dark_mode: true, zoom_not_100: true, history_back: true, history_forward: true, ..b.clone() }),
        ("mcp, undo, searches", MenuState { mcp_enabled: true, undo: true, redo: true, saved_searches: 2, search_active: true, possibly_critical: true, ..b.clone() }),
        ("account state", MenuState { selected_account: true, selected_account_online: true, trash_not_empty: true, spam_not_empty: true, banner_account: true, ..b.clone() }),
        ("no accounts", MenuState { accounts: 0, gmail_account: false, ..b.clone() }),
    ];
    v.push(("thread window", MenuState { main_window: false, thread_window_key: true, reader: true, selection: 1, ..b }));
    v
}

#[test]
fn mnu_03_enabled_state_matches_rule_for_every_row_and_state() {
    let km = mac();
    let mut checked = 0;
    let mut mismatches = Vec::new();
    for (name, st) in states() {
        let built = menus::build(&st, &Dynamic::default(), &km);
        for si in spec_items() {
            let (Some(cmd), Ok(Cond::Any(_))) = (&si.command, &si.cond) else { continue };
            if si.item.contains("*each account") {
                continue;
            }
            // Rows naming the same command twice in one menu are ambiguous; skip them.
            if spec_items().iter().filter(|o| o.menu == si.menu && o.command == si.command).count() > 1 {
                continue;
            }
            let Some(menu) = built.iter().find(|m| m.title == si.menu) else { continue };
            let Some(b) = menu.flat().into_iter().find(|i| i.command.as_deref() == Some(cmd)) else { continue };
            let want = st.eval(si.cond.as_ref().unwrap()).unwrap();
            checked += 1;
            if b.enabled != want {
                mismatches.push(format!("{name}: {} › {} expected {want}", si.menu, si.item));
            }
        }
    }
    assert!(checked > 1500, "checked {checked}");
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn mnu_03_selection_terms_drive_done_and_reply_all() {
    let km = mac();
    let s0 = menus::build(&MenuState { selection: 0, ..base_state() }, &Dynamic::default(), &km);
    let s3 = menus::build(&MenuState { selection: 3, inbox_view: true, ..base_state() }, &Dynamic::default(), &km);
    assert!(!item(&s0, "Message", "fini.done").enabled);
    assert!(item(&s3, "Message", "fini.done").enabled);
}

#[test]
fn mnu_02_key_equivalents_match_keymap_and_palette() {
    let km = mac();
    let mut n = 0;
    for (_, st) in states() {
        for m in menus::build(&st, &Dynamic::default(), &km) {
            for i in m.flat() {
                let Some(cmd) = &i.command else { continue };
                if i.arg.is_some() {
                    continue;
                }
                n += 1;
                let withheld = spec_items().iter().any(|si| si.menu == m.title && si.item == i.title && si.enabled_cell.contains("No key equivalent"));
                let want = if withheld { None } else { km.modifier_shortcut(cmd) };
                assert_eq!(i.key_equivalent, want, "{} › {}", m.title, i.title);
                // The palette shows the same shortcut.
                let drawn = i.key_equivalent.as_ref().or(km.key_hint(cmd).as_ref()).map(|k| k.display(Platform::Mac));
                let _ = drawn;
                if let Some(k) = &i.key_equivalent {
                    assert_eq!(km.shortcut_label(cmd).as_deref(), Some(k.display(Platform::Mac).as_str()), "{cmd}");
                }
            }
        }
    }
    assert!(n > 1000);
    // 11's ⌘ cells agree with what is drawn.
    let built = menus::build(&MenuState { selection: 1, reader: true, compose: true, ..base_state() }, &Dynamic::default(), &km);
    for si in spec_items() {
        let (Some(cmd), false) = (&si.command, si.shortcut_cell.is_empty()) else { continue };
        if si.item.contains("*each account") || si.item.contains("▸") {
            continue;
        }
        let Some(menu) = built.iter().find(|m| m.title == si.menu) else { continue };
        if let Some(b) = menu.flat().into_iter().find(|i| i.command.as_deref() == Some(cmd)) {
            if let Some(k) = &b.key_equivalent {
                assert!(si.shortcut_cell.contains(&k.display(Platform::Mac)), "{} › {}: cell {} vs {}", si.menu, si.item, si.shortcut_cell, k.display(Platform::Mac));
            }
        }
    }
}

#[test]
fn mnu_05_key_22_rebinding_updates_menu_shortcuts() {
    let km = user_km(r#"[{"context":"Global","bindings":{"cmd-alt-r":"fini.reply","cmd-r":null}}]"#);
    let built = menus::build(&MenuState { selection: 1, ..base_state() }, &Dynamic::default(), &km);
    let reply = item(&built, "Message", "fini.reply");
    assert_eq!(reply.key_equivalent.as_ref().unwrap().display(Platform::Mac), "⌥⌘R");
    assert_eq!(km.get("Global", "cmd-r"), None, "⌘R no longer replies");
    let km = user_km(r#"[{"context":"Global","bindings":{"cmd-alt-r":"fini.reply_all","cmd-shift-r":null}}]"#);
    let built = menus::build(&MenuState { selection: 1, ..base_state() }, &Dynamic::default(), &km);
    let all = item(&built, "Message", "fini.reply_all");
    assert_eq!(all.key_equivalent.as_ref().unwrap().display(Platform::Mac), "⌥⌘R");
}

#[test]
fn plt_04_mnu_19_menu_shortcuts_follow_keymap_single_keys_are_hints() {
    let km = user_km(r#"[{"context":"Global","bindings":{"cmd-shift-y":"fini.reply","cmd-r":null}},{"context":"Mail","bindings":{"d":"fini.done","e":null}}]"#);
    let sel = menus::build(&MenuState { selection: 1, inbox_view: true, ..base_state() }, &Dynamic::default(), &km);
    assert_eq!(item(&sel, "Message", "fini.reply").key_equivalent, Some(KeySeq::parse("cmd-shift-y").unwrap()));
    let done = item(&sel, "Message", "fini.done");
    assert_eq!(done.key_equivalent, None, "single key never a key equivalent");
    assert_eq!(done.display_title(), "Done\tD");
    let none = menus::build(&MenuState { selection: 0, ..base_state() }, &Dynamic::default(), &km);
    assert!(!item(&none, "Message", "fini.done").enabled, "greyed with no selection");
    // No item anywhere registers a single key or a chord.
    for (_, st) in states() {
        for m in menus::build(&st, &Dynamic::default(), &mac()) {
            for i in m.flat() {
                if let Some(k) = &i.key_equivalent {
                    assert!(k.is_modifier_shortcut() && !k.is_chord(), "{} › {}", m.title, i.title);
                }
            }
        }
    }
}

#[test]
fn mnu_09_dock_menu_with_auth_expired_line() {
    let d = Dynamic {
        accounts: vec![
            AccountMenuInfo { id: "dev".into(), label: "DEV".into(), email: "d@x".into(), online_authorised: true, trash: 0, spam: 0, needs_reauth: false },
            AccountMenuInfo { id: "acme".into(), label: "Acme".into(), email: "a@x".into(), online_authorised: false, trash: 0, spam: 0, needs_reauth: true },
        ],
        ..Default::default()
    };
    let st = MenuState { mcp_enabled: true, ..base_state() };
    let dock = menus::dock(&st, &d);
    let titles: Vec<&str> = dock.iter().map(|i| i.title.as_str()).collect();
    for want in ["New Message", "New Viewer Window", "Sync All Accounts", "Go Offline", "Acme: sign-in expired"] {
        assert!(titles.contains(&want), "{want} in {titles:?}");
    }
    assert!(!titles.contains(&"Pause Agents"), "hidden until a pause stops an agent (REQ-KEY-31)");
    assert!(!titles.iter().any(|t| t.starts_with("DEV:")));
    // Clicking it opens the Acme OAuth flow.
    let line = dock.iter().find(|i| i.title == "Acme: sign-in expired").unwrap();
    let mb = Builder::default().account("dev", "DEV", "d@x").account("acme", "Acme", "a@x").health("acme", Health::AuthExpired).build();
    let shared = Rc::new(RefCell::new(Shared::new(mb, mac())));
    let mut m = WindowModel::new(shared, WindowKind::Viewer);
    m.run_arg(line.command.as_deref().unwrap(), line.arg.as_deref());
    assert!(m.requests.contains(&Request::OAuth(AccountId::new("acme"))));
}

#[test]
fn mnu_11_attachment_menu_items() {
    let three: Vec<String> = menus::attachment_menu(3).into_iter().flatten().collect();
    let want = ["Quick Look", "Open", "Open With", "Save to Downloads", "Save As…", "Save All…", "Copy", "Share", "Forward Attachment", "Show in Attachment Library", "Show File Details"];
    assert_eq!(three.len(), 11, "{three:?}");
    for w in want {
        assert!(three.iter().any(|t| t.starts_with(w.trim_end_matches('…'))), "{w} in {three:?}");
    }
    let one: Vec<String> = menus::attachment_menu(1).into_iter().flatten().collect();
    assert_eq!(one.len(), 10);
    assert!(!one.iter().any(|t| t.starts_with("Save All")));
}

#[test]
fn mnu_20_spelling_runs_through_trait_and_edit_has_no_unimplemented_submenus() {
    let built = menus::build(&MenuState { compose: true, compose_text: true, editable_focus: true, ..base_state() }, &Dynamic { spellcheck: true, ..Default::default() }, &mac());
    let edit = built.iter().find(|m| m.title == "Edit").unwrap();
    let spelling = edit.submenu("Spelling").or_else(|| edit.submenu("Spelling and Grammar")).expect("Spelling submenu");
    let titles: Vec<String> = spelling.iter().filter_map(|n| if let menus::Node::Item(i) = n { Some(i.title.clone()) } else { None }).collect();
    assert!(titles.iter().any(|t| t.contains("Show Spelling and Grammar")), "{titles:?}");
    assert!(titles.iter().any(|t| t.contains("Check Document Now")));
    let toggle = edit.flat().into_iter().find(|i| i.title.contains("Check Spelling While Typing")).unwrap();
    assert!(toggle.checked);
    for n in &edit.items {
        let t = match n {
            menus::Node::Item(i) => i.title.clone(),
            menus::Node::Submenu { title, .. } => title.clone(),
            _ => continue,
        };
        for banned in ["Substitutions", "Transformations", "Speech", "AutoFill", "Start Dictation", "Emoji & Symbols"] {
            assert!(!t.contains(banned), "{t}");
        }
    }
    let marks = underlines(&WordList::default(), "I saw teh cat", true);
    assert_eq!(marks.len(), 1);
    assert_eq!(&"I saw teh cat"[marks[0].range.clone()], "teh");
    assert_eq!(marks[0].suggestions, vec!["the".to_string()]);
    assert!(underlines(&WordList::default(), "teh", false).is_empty());
}

#[test]
fn mnu_22_format_and_compose_message_items() {
    let km = mac();
    let compose = menus::build(&MenuState { compose: true, compose_text: true, editable_focus: true, accounts: 3, draft_has_recipient: true, draft_is_reply: true, ..base_state() }, &Dynamic::default(), &km);
    let list = menus::build(&MenuState { list_focus: true, selection: 1, ..base_state() }, &Dynamic::default(), &km);
    for (menu, cmd, keys) in [
        ("Format", "fini.compose.bold", "⌘B"),
        ("Format", "fini.compose.italic", "⌘I"),
        ("Format", "fini.compose.link", "⇧⌘K"),
        ("Format", "fini.compose.plain_text", "⇧⌘T"),
        ("Format", "fini.compose.preview", "⌥⌘P"),
        ("Message", "fini.send_and_done", "⇧⌘⏎"),
        ("Message", "fini.compose.from", "⇧⌘M"),
        ("Message", "fini.compose.cc", "⇧⌘C"),
        ("Message", "fini.compose.bcc", "⇧⌘B"),
    ] {
        let i = item(&compose, menu, cmd);
        assert_eq!(i.key_equivalent.as_ref().map(|k| k.display(Platform::Mac)).as_deref(), Some(keys), "{cmd}");
        assert!(i.enabled, "{cmd} enabled in compose");
        assert!(!item(&list, menu, cmd).enabled, "{cmd} disabled with the list focused");
    }
    let fmt = compose.iter().find(|m| m.title == "Format").unwrap();
    assert!(fmt.submenu("Quote Level").is_none(), "hidden until it changes the draft (REQ-MNU-08)");
}

#[test]
fn win_11_no_tab_bar_or_merge_items() {
    let built = menus::build(&base_state(), &Dynamic::default(), &mac());
    for m in &built {
        for i in m.flat() {
            assert!(!i.title.contains("Show Tab Bar") && !i.title.contains("Merge All Windows") && !i.title.contains("Show All Tabs"), "{}", i.title);
        }
    }
    let opts = fini_app::app::window_options(WindowKind::Viewer, gpui::Bounds::default());
    assert_eq!(opts.tabbing_identifier, None);
}

#[test]
fn mnu_13_dock_lines_follow_health() {
    let mb = Builder::default().account("dev", "DEV", "d@x").thread("dev", "t", "S", "s", MailClass::Important, &[]).build();
    let shared = Rc::new(RefCell::new(Shared::new(mb, mac())));
    let m = WindowModel::new(shared.clone(), WindowKind::Viewer);
    assert!(!menus::dock(&m.menu_state(), &m.dynamic()).iter().any(|i| i.title.contains("sign-in expired")));
    shared.borrow_mut().mailbox.account_mut(&AccountId::new("dev")).unwrap().health = Health::AuthExpired;
    assert!(menus::dock(&m.menu_state(), &m.dynamic()).iter().any(|i| i.title == "DEV: sign-in expired"));
}

// ───────────────────────── REQ-USR-16 ─────────────────────────

/// Every standard App, File, Edit and Window item and shortcut of the Apple
/// HIG that 11 keeps is in the built menu bar with 11's shortcut, and works:
/// each shortcut, pressed in the window, does what the item says.
#[test]
fn usr_16_standard_edit_and_window_items_present_with_shortcuts_and_working() {
    use fini_app::keymap::Stroke;
    use fini_app::views::main::model::Pane;
    use std::time::Instant;
    let mb = Builder::default()
        .account("me", "ME", "me@example.com")
        .thread("me", "t1", "Ann", "One", MailClass::Important, &[])
        .thread("me", "t2", "Bob", "Two", MailClass::Important, &[])
        .thread("me", "t3", "Cy", "Three", MailClass::Important, &[])
        .build();
    let shared = Rc::new(RefCell::new(Shared::new(mb, mac())));
    let mut m = WindowModel::new(shared, WindowKind::Viewer);
    m.width = 1300.0;
    let menus = menus::build(&m.menu_state(), &m.dynamic(), &mac());
    let shortcut = |menu: &str, title: &str| -> (bool, Option<String>) {
        let it = menus
            .iter()
            .find(|x| x.title == menu)
            .unwrap_or_else(|| panic!("no {menu} menu"))
            .flat()
            .into_iter()
            .find(|i| i.title == title || i.title.starts_with(&format!("{title} ")))
            .unwrap_or_else(|| panic!("{menu} › {title} missing"))
            .clone();
        (it.system, it.key_equivalent.map(|k| k.display(Platform::Mac)))
    };
    // (menu, HIG item, 11's shortcut; None where 11 has none)
    let hig: &[(&str, &str, Option<&str>)] = &[
        ("Fini", "Settings…", Some("⌘,")),
        ("Fini", "Hide Fini", Some("⌘H")),
        ("Fini", "Hide Others", Some("⌥⌘H")),
        ("Fini", "Quit Fini", Some("⌘Q")),
        ("File", "Close Window", Some("⌘W")),
        ("Edit", "Undo", Some("⌘Z")),
        ("Edit", "Redo", Some("⇧⌘Z")),
        ("Edit", "Cut", Some("⌘X")),
        ("Edit", "Copy", Some("⌘C")),
        ("Edit", "Paste", Some("⌘V")),
        ("Edit", "Paste and Match Style", Some("⌥⇧⌘V")),
        ("Edit", "Delete", None),
        ("Edit", "Select All", Some("⌘A")),
        ("Edit", "Find in Message…", Some("⌘F")),
        ("Edit", "Find Next", Some("⌘G")),
        ("Edit", "Find Previous", Some("⇧⌘G")),
        ("Window", "Minimize", Some("⌘M")),
        ("Window", "Minimize All", Some("⌥⌘M")),
        ("Window", "Zoom", None),
        ("Window", "Bring All to Front", None),
    ];
    for (menu, title, want) in hig {
        let (_, got) = shortcut(menu, title);
        assert_eq!(got.as_deref(), *want, "{menu} › {title}");
    }
    // AppKit's own items stay AppKit's (Cut, Copy, Paste, Zoom, Bring All to Front).
    for (menu, title) in [("Edit", "Cut"), ("Edit", "Paste"), ("Window", "Zoom"), ("Window", "Bring All to Front")] {
        assert!(shortcut(menu, title).0, "{menu} › {title} is the system item");
    }
    let press = |m: &mut WindowModel, k: &str| {
        m.key(Stroke::parse(k).unwrap(), Instant::now());
    };
    // Select All selects every row.
    m.focus = Pane::List;
    press(&mut m, "cmd-a");
    assert_eq!(m.selection.len(), 3);
    press(&mut m, "escape");
    // Undo and Redo reverse and repeat the last triage action.
    let before = m.rows().len();
    press(&mut m, "e");
    assert_eq!(m.rows().len(), before - 1);
    press(&mut m, "cmd-z");
    assert_eq!(m.rows().len(), before, "⌘Z undid Done");
    press(&mut m, "cmd-shift-z");
    assert_eq!(m.rows().len(), before - 1, "⇧⌘Z redid it");
    // In a text field ⌘Z undoes typing.
    press(&mut m, "/");
    for c in ["a", "b"] {
        press(&mut m, c);
    }
    assert_eq!(m.search.text, "ab");
    press(&mut m, "cmd-z");
    assert_ne!(m.search.text, "ab", "⌘Z undoes text in a field");
    press(&mut m, "escape");
    // Window items: Minimize, full screen, Close.
    m.requests.clear();
    press(&mut m, "cmd-m");
    assert!(m.requests.contains(&Request::Minimize));
    press(&mut m, "ctrl-cmd-f");
    assert!(m.requests.contains(&Request::ToggleFullScreen));
    press(&mut m, "cmd-w");
    assert!(m.requests.contains(&Request::Close));
    // Find in Message is enabled with a message in the reader.
    m.focus = Pane::Reader;
    let menus = menus::build(&m.menu_state(), &m.dynamic(), &mac());
    let find = menus.iter().find(|x| x.title == "Edit").unwrap().find("Find in Message…").unwrap().clone();
    assert!(find.enabled, "Find in Message enabled in the reader");
}

/// The menu-bar frames (menu-bar-app-file-edit-view and
/// menu-bar-go-message-mailbox-window-help, D152), transcribed row by row.
/// A frame row drawn once per submenu child ("Find" ×4) is one submenu here.
/// Rows the app leaves out on purpose are marked: `-` hidden until the
/// feature ships (11), `~` drawn by AppKit, not by Fini. `+` is a row the
/// app keeps that the frame lacks (REQ-USR-20's Phone help, a tested M1
/// requirement).
const MENU_BAR_FRAMES: &[(&str, &[&str])] = &[
    ("Fini", &["About Fini", "Check for Updates…", "Settings…", "Accounts…", "-Make Fini the Default Mail App", "-Pause Agents / Resume Agents", "Services", "Hide Fini", "Hide Others", "Show All", "Quit Fini", "-Quit and Keep Windows"]),
    ("File", &["New Message", "New Viewer Window", "Open Thread in New Window", "Open in Window (pop out draft)", "Close Window", "Close All", "Save Draft", "Discard Draft", "Attach Files…", "Save Attachments…", "Quick Look Attachments", "-Save As… (.eml or PDF)", "Add Account…", "Page Setup…", "-Print…"]),
    ("Edit", &["Undo", "Redo", "Cut", "Copy", "Paste", "Paste and Match Style", "Delete", "Select All", "Find", "Spelling"]),
    ("View", &["Show Sidebar / Hide Sidebar", "Reader", "Show Shortcut Bar / Hide Shortcut Bar", "Density", "Appearance", "Show Metadata Panel", "-All Headers", "Raw Source", "Load Remote Content", "Show Original Colours / Adapt Colours", "Expand All Messages", "Collapse All Messages", "Make Text Bigger", "Make Text Smaller", "Actual Size", "Enter Full Screen / Exit Full Screen"]),
    ("Go", &["Command Palette…", "Inbox", "Other", "Notifications", "Marketing", "Screener", "Possibly Critical", "Starred", "-Snoozed", "Muted", "Screened Out", "Drafts", "Sent", "Outbox", "Done — All Mail", "Agent Drafts", "Attachments", "-Go to Label or View…", "All Accounts", "Account", "Next Account", "Previous Account", "Back", "Forward", "Next Thread", "Previous Thread", "Next Message in Thread", "Previous Message in Thread", "Open Thread", "Back to List", "Next Split", "Previous Split", "Focus Next Pane", "Focus Previous Pane", "First Thread", "Last Thread"]),
    ("Mailbox", &["Sync All Accounts", "Sync Account", "Go Offline / Go Online", "-Mark All as Read in View", "Mark All in View Done…", "New Saved Search…", "-Edit Saved Searches…", "-Rules…", "-Empty Trash", "-Empty Spam", "Account", "Sync Status…"]),
    ("Message", &["Send", "Send and Done", "-Send Later…", "Reply", "Reply All", "Forward", "-Forward as Attachment", "-Redirect…", "Choose From Address…", "Show Cc Field", "Show Bcc Field", "Done", "Move to Inbox", "Star / Unstar", "Mark as Read / Mark as Unread", "Mute Thread / Unmute Thread", "-Snooze…", "-Label…", "-Move to…", "Classify", "Screener", "Mark as Spam", "Move to Trash", "-Unsubscribe…", "-Create Rule from Message…", "-Approve Agent Draft (open in compose)", "-Edit Agent Draft", "-Discard Agent Draft", "-Reject Agent Draft with Reason…", "Copy Message-ID", "Copy Link to Message (Gmail web)", "Open in Gmail"]),
    ("Format", &["Bold", "Italic", "Insert Link…", "-Quote Level", "Plain Text Only", "Show HTML Preview"]),
    ("Window", &["Minimize", "Minimize All", "Zoom", "~Fill / Centre / Move & Resize", "-Message Viewer", "-Agent Activity", "Agent Drafts Review", "Sync Activity", "Bring All to Front", "~open windows list"]),
    ("Help", &["~Search", "-Fini Help", "Keyboard Shortcuts", "-Connect an Agent (MCP Guide)", "-What's New in Fini", "+Use Fini with Your Phone", "-Report an Issue…", "-Export Diagnostics…"]),
];

/// The frames' `-` marks and UNSHIPPED say the same: a command that ships
/// cannot stay marked, nor one be hidden without its mark.
#[test]
fn menu_bar_marks_agree_with_the_hidden_commands() {
    let items = spec_items();
    for (title, rows) in MENU_BAR_FRAMES {
        for row in rows.iter().filter(|r| !r.starts_with('~')) {
            let name = row.trim_start_matches(['-', '+']);
            let commands: Vec<&str> = items
                .iter()
                .filter(|i| i.menu == *title && i.item.replace('*', "").split(" ▸").next().unwrap().trim() == name)
                .filter_map(|i| i.command.as_deref())
                .collect();
            let hidden = !commands.is_empty() && commands.iter().all(|c| UNSHIPPED.contains(c));
            assert_eq!(row.starts_with('-'), hidden, "{title} › {name}: {commands:?}");
        }
    }
}

#[test]
fn menu_bar_follows_the_menu_bar_frames() {
    let d = Dynamic { undo_title: "Undo".into(), ..Default::default() };
    let built = menus::build(&base_state(), &d, &mac());
    // Services is the system's submenu (app.rs matches the exact title).
    assert!(built[0].items.iter().any(|n| matches!(n, menus::Node::Submenu { title, .. } if title == "Services")), "Services is a submenu");
    assert_eq!(built.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(), MENU_BAR_FRAMES.iter().map(|(t, _)| *t).collect::<Vec<_>>(), "top level, in the frames' order");
    for (title, rows) in MENU_BAR_FRAMES {
        let menu = built.iter().find(|m| m.title == *title).unwrap();
        let got: Vec<String> = menu
            .items
            .iter()
            .filter_map(|n| match n {
                menus::Node::Item(i) => Some(i.title.clone()),
                menus::Node::Submenu { title, .. } => Some(title.clone()),
                menus::Node::Separator => None,
            })
            .collect();
        let want: Vec<&str> = rows.iter().filter(|r| !r.starts_with('-') && !r.starts_with('~')).map(|r| r.trim_start_matches('+')).collect();
        assert_eq!(got.len(), want.len(), "{title}: {got:?}");
        for (g, w) in got.iter().zip(&want) {
            // A two-state row ("Star / Unstar") shows one of its states.
            assert!(g == w || w.split(" / ").any(|p| p == g), "{title}: built {g:?}, frame {w:?}");
        }
    }
    let hint = |menu: &str, cmd: &str| item(&built, menu, cmd).display_title();
    assert_eq!(hint("Edit", "fini.trash"), "Delete\t⌫", "the frame's Delete shows ⌫, not #");
    assert_eq!(hint("Go", "fini.go_to.inbox"), "Inbox\tG I");
    // A user who rebinds Delete's keys gets the keymap's key back.
    let km = user_km(r##"[{"context":"List","bindings":{"delete":null,"x":"fini.trash"}},{"context":"Mail","bindings":{"#":null}}]"##);
    let rebound = menus::build(&base_state(), &d, &km);
    assert_eq!(item(&rebound, "Edit", "fini.trash").display_title(), "Delete\tX");
}
