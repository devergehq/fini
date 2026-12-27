//! Menus (11, MNU; 14 REQ-PLT-04). The tree is 11's, the keys are the live
//! keymap's, and every item runs a command through the same dispatcher as the
//! keymap and the palette.
//!
//! Single keys and chords are never registered as key equivalents
//! (REQ-MNU-19): they are drawn as a hint after a tab in the item title.

pub mod model;

use crate::commands::UNSHIPPED;
use crate::keymap::{KeySeq, Keymap, Platform};
use crate::state::layout::ReaderPosition;
use crate::theme::{Density, ThemeMode};
use model::{spec_items, Cond, MenuState, SpecItem};

/// Per-account rows for the account submenus.
#[derive(Clone, Debug, PartialEq)]
pub struct AccountMenuInfo {
    pub id: String,
    pub label: String,
    pub email: String,
    pub online_authorised: bool,
    pub trash: u32,
    pub spam: u32,
    pub needs_reauth: bool,
}

/// State that changes titles, checks and dynamic items (11 "Dynamic menu state").
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Dynamic {
    pub sidebar_visible: bool,
    pub footer_visible: bool,
    pub reader: ReaderPosition,
    pub density: Density,
    pub theme: ThemeMode,
    pub starred: bool,
    pub unread: bool,
    pub muted: bool,
    pub agents_paused: bool,
    pub offline: bool,
    pub original_colours: bool,
    pub full_screen: bool,
    pub undo_title: String,
    /// "Redo" when there is nothing to redo.
    pub redo_title: String,
    pub spellcheck: bool,
    pub plain_text: bool,
    pub account_sync_paused: bool,
    pub accounts: Vec<AccountMenuInfo>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BuiltItem {
    pub title: String,
    pub command: Option<String>,
    pub arg: Option<String>,
    /// Registered as the key equivalent: a modifier shortcut only.
    pub key_equivalent: Option<KeySeq>,
    /// Drawn after a tab when there is no key equivalent.
    pub hint: Option<String>,
    pub enabled: bool,
    pub checked: bool,
    /// AppKit-provided item (Cut, Copy, Paste, Services, …).
    pub system: bool,
}

impl BuiltItem {
    /// The title as drawn, with a single-key hint after a tab.
    pub fn display_title(&self) -> String {
        match &self.hint {
            Some(h) if self.key_equivalent.is_none() => format!("{}\t{}", self.title, h),
            _ => self.title.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Item(BuiltItem),
    Separator,
    Submenu { title: String, items: Vec<Node> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct BuiltMenu {
    pub title: String,
    pub items: Vec<Node>,
}

impl BuiltMenu {
    /// Every item, depth first.
    pub fn flat(&self) -> Vec<&BuiltItem> {
        fn walk<'a>(n: &'a [Node], out: &mut Vec<&'a BuiltItem>) {
            for x in n {
                match x {
                    Node::Item(i) => out.push(i),
                    Node::Submenu { items, .. } => walk(items, out),
                    Node::Separator => {}
                }
            }
        }
        let mut v = Vec::new();
        walk(&self.items, &mut v);
        v
    }

    pub fn find(&self, title: &str) -> Option<&BuiltItem> {
        self.flat().into_iter().find(|i| i.title == title)
    }

    pub fn submenu(&self, title: &str) -> Option<&[Node]> {
        self.items.iter().find_map(|n| match n {
            Node::Submenu { title: t, items } if t == title => Some(items.as_slice()),
            _ => None,
        })
    }
}

fn pick<'a>(parts: &[&'a str], first: bool) -> &'a str {
    if first { parts[0] } else { parts[parts.len() - 1] }
}

/// The current title for an item whose cell names two states ("Star / Unstar").
fn dynamic_title(item: &str, cmd: Option<&str>, d: &Dynamic) -> String {
    let parts: Vec<&str> = item.split(" / ").collect();
    if parts.len() < 2 {
        return item.to_string();
    }
    let first = match cmd {
        Some("fini.view.sidebar") => !d.sidebar_visible,
        Some("fini.view.shortcut_bar") => !d.footer_visible,
        Some("fini.star") => !d.starred,
        Some("fini.toggle_read") => d.unread,
        Some("fini.mute") => !d.muted,
        Some("agents.toggle_pause") => !d.agents_paused,
        Some("fini.toggle_offline") => !d.offline,
        Some("fini.view.original_colours") => !d.original_colours,
        Some("window.full_screen") => !d.full_screen,
        Some("fini.account.toggle_sync") => !d.account_sync_paused,
        _ => return item.to_string(),
    };
    pick(&parts, first).to_string()
}

fn hint_for(keymap: &Keymap, cmd: &str) -> Option<String> {
    keymap.key_hint(cmd).map(|k| k.display(keymap.platform))
}

/// A menu-bar row's hint (D152): the keys 11's Key cell lists that the
/// keymap still binds to the command, in the cell's order and joined as the
/// menu-bar frame draws them ("⌫ / #"). A user who rebinds the command gets
/// the keymap's key instead.
fn item_hint(keymap: &Keymap, cmd: &str, key_cell: &str) -> Option<String> {
    let bound: Vec<String> = keymap.bindings_for(cmd).into_iter().filter(|b| !b.keys.is_modifier_shortcut()).map(|b| b.keys.display(keymap.platform)).collect();
    let listed: Vec<String> = key_cell.split(" / ").map(|k| k.trim().trim_matches('`').to_string()).filter(|k| bound.contains(k)).collect();
    if listed.is_empty() { hint_for(keymap, cmd) } else { Some(listed.join(" / ")) }
}

/// 11's ⌘-shortcut cell ("⌥⇧⌘V", "⌘X") as a key sequence; `None` for an
/// empty cell, "system" or anything that is not one modifier chord.
fn system_shortcut(cell: &str) -> Option<KeySeq> {
    let cell = cell.trim();
    let mut mods = Vec::new();
    let mut key = None;
    for ch in cell.chars() {
        match ch {
            '⌃' => mods.push("ctrl"),
            '⌥' => mods.push("alt"),
            '⇧' => mods.push("shift"),
            '⌘' => mods.push("cmd"),
            c if key.is_none() && !c.is_whitespace() => key = Some(c.to_ascii_lowercase()),
            _ => return None,
        }
    }
    let key = key?;
    if !mods.contains(&"cmd") {
        return None;
    }
    let order = ["ctrl", "alt", "shift", "cmd"];
    let mut parts: Vec<&str> = order.iter().copied().filter(|m| mods.contains(m)).collect();
    let k = key.to_string();
    parts.push(&k);
    KeySeq::parse(&parts.join("-")).ok()
}

fn item_for(si: &SpecItem, title: String, enabled: bool, keymap: &Keymap) -> BuiltItem {
    let cmd = si.command.clone();
    let key_equivalent = match &cmd {
        // 11 can withhold the key equivalent from a row (Edit › Delete: a
        // bare ⌫ would fire while typing, and ⌘⌫ is Move to Trash's).
        Some(_) if si.enabled_cell.contains("No key equivalent") => None,
        Some(c) => keymap.modifier_shortcut(c),
        // A system item shows the Kept standard shortcut from 11's cell.
        None => system_shortcut(&si.shortcut_cell),
    };
    BuiltItem {
        title,
        hint: cmd.as_deref().and_then(|c| item_hint(keymap, c, &si.key_cell)),
        command: cmd,
        arg: None,
        key_equivalent,
        enabled,
        checked: false,
        system: si.system && si.command.is_none(),
    }
}

fn radio(prefix: &str, options: &[&str], current: &str, cmd: &str, enabled: bool) -> Node {
    Node::Submenu {
        title: prefix.to_string(),
        items: options
            .iter()
            .map(|o| {
                Node::Item(BuiltItem {
                    title: o.to_string(),
                    command: Some(cmd.to_string()),
                    arg: Some(o.to_string()),
                    key_equivalent: None,
                    hint: None,
                    enabled,
                    checked: *o == current,
                    system: false,
                })
            })
            .collect(),
    }
}

fn account_items(si: &SpecItem, d: &Dynamic, keymap: &Keymap, enabled_for: impl Fn(&AccountMenuInfo) -> bool) -> Vec<Node> {
    let cmd = si.command.clone().unwrap_or_default();
    d.accounts
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let key = if cmd == "fini.account.n" {
                keymap
                    .bindings_for(&cmd)
                    .into_iter()
                    .find(|b| b.keys.is_modifier_shortcut() && b.keys.first().key == (i + 1).to_string())
                    .map(|b| b.keys.clone())
            } else {
                None
            };
            Node::Item(BuiltItem {
                title: a.label.clone(),
                command: Some(cmd.clone()),
                arg: Some(if cmd == "fini.account.n" { (i + 1).to_string() } else { a.id.clone() }),
                key_equivalent: key,
                hint: None,
                enabled: enabled_for(a),
                checked: false,
                system: false,
            })
        })
        .collect()
}

/// Build the whole menu bar for a state.
pub fn build(state: &MenuState, d: &Dynamic, keymap: &Keymap) -> Vec<BuiltMenu> {
    let mut menus: Vec<BuiltMenu> = model::TOP_LEVEL.iter().map(|t| BuiltMenu { title: t.to_string(), items: vec![] }).collect();
    let items = spec_items();
    let mut i = 0;
    while i < items.len() {
        let si = &items[i];
        let menu = menus.iter_mut().find(|m| m.title == si.menu).expect("top-level");
        i += 1;
        if si.is_separator() {
            if !matches!(menu.items.last(), Some(Node::Separator) | None) {
                menu.items.push(Node::Separator);
            }
            continue;
        }
        if si.item.starts_with('*') {
            continue; // the system's open-windows list
        }
        let enabled = match si.cond.as_ref().ok().map(|c| state.eval(c)) {
            Some(Some(e)) => e,
            Some(None) => continue, // hidden until the feature ships
            None => false,
        };
        if si.command.as_deref().is_some_and(|c| UNSHIPPED.contains(&c)) || matches!(si.cond, Ok(Cond::Hidden)) {
            continue;
        }
        // "Services ▸": a system submenu with nothing after the arrow. It
        // must be titled "Services" for app.rs to hand it to AppKit; before
        // D152 it fell through as a plain item called "Services ▸".
        if let Some(prefix) = si.item.strip_suffix(" ▸").filter(|_| si.system && si.command.is_none()) {
            menu.items.push(Node::Submenu { title: prefix.trim().to_string(), items: vec![] });
            continue;
        }
        if let Some((prefix, rest)) = si.item.split_once(" ▸ ") {
            let prefix = prefix.trim().to_string();
            let rest = rest.trim();
            // Radio submenus.
            let radio_node = match si.command.as_deref() {
                Some("fini.view.reader_position") => {
                    Some(radio(&prefix, &["Right", "Below", "Off"], d.reader.title(), "fini.view.reader_position", enabled))
                }
                Some("fini.view.density") => {
                    Some(radio(&prefix, &["Compact", "Comfortable", "Roomy"], d.density.title(), "fini.view.density", enabled))
                }
                Some("fini.view.theme") => {
                    let cur = match d.theme {
                        ThemeMode::System => "System",
                        ThemeMode::Light => "Light",
                        ThemeMode::Dark => "Dark",
                    };
                    Some(radio(&prefix, &["System", "Light", "Dark"], cur, "fini.view.theme", enabled))
                }
                _ => None,
            };
            if let Some(n) = radio_node {
                menu.items.push(n);
                continue;
            }
            if si.system && si.command.is_none() {
                if prefix == "Services" {
                    menu.items.push(Node::Submenu { title: prefix, items: vec![] });
                }
                continue;
            }
            let children: Vec<Node> = if rest.starts_with("*each account") {
                match si.command.as_deref() {
                    Some("fini.sync_account") => account_items(si, d, keymap, |a| a.online_authorised),
                    Some("fini.empty_trash") => account_items(si, d, keymap, |a| a.trash > 0),
                    Some("fini.empty_spam") => account_items(si, d, keymap, |a| a.spam > 0),
                    _ => account_items(si, d, keymap, |_| true),
                }
            } else {
                let title = dynamic_title(rest, si.command.as_deref(), d);
                let mut it = item_for(si, title, enabled, keymap);
                if si.command.as_deref() == Some("fini.compose.spellcheck_toggle") {
                    it.checked = d.spellcheck;
                }
                vec![Node::Item(it)]
            };
            match menu.items.last_mut() {
                Some(Node::Submenu { title, items }) if *title == prefix => items.extend(children),
                _ => menu.items.push(Node::Submenu { title: prefix, items: children }),
            }
            continue;
        }
        let title = if si.command.as_deref() == Some("fini.undo") {
            d.undo_title.clone()
        } else if si.command.as_deref() == Some("fini.redo") && !d.redo_title.is_empty() {
            d.redo_title.clone()
        } else {
            // The menu-bar frames keep a title's parenthetical ("Save As…
            // (.eml or PDF)"), so only context menus drop it (D152).
            dynamic_title(si.item.replace('*', "").trim(), si.command.as_deref(), d)
        };
        let mut it = item_for(si, title, enabled, keymap);
        if si.command.as_deref() == Some("fini.compose.plain_text") {
            it.checked = d.plain_text;
        }
        if si.system && si.command.is_none() && (si.item.starts_with("Fill") || si.item.starts_with("Search")) {
            continue;
        }
        menu.items.push(Node::Item(it));
    }
    for m in &mut menus {
        while matches!(m.items.last(), Some(Node::Separator)) {
            m.items.pop();
        }
    }
    menus
}

fn clean_item(s: &str) -> String {
    let s = s.replace('*', "");
    match s.find(" (") {
        Some(i) if s.ends_with(')') => s[..i].trim().to_string(),
        _ => s.trim().to_string(),
    }
}

/// The Dock menu (11 "Dock menu", REQ-MNU-09).
pub fn dock(state: &MenuState, d: &Dynamic) -> Vec<BuiltItem> {
    let mut out = Vec::new();
    for (item, cmd) in model::dock_items() {
        let Some(cmd) = cmd else { continue };
        if item == "—" || UNSHIPPED.contains(&cmd.as_str()) {
            continue;
        }
        if item.starts_with("*one line per account") {
            for a in d.accounts.iter().filter(|a| a.needs_reauth) {
                out.push(BuiltItem {
                    title: format!("{}: sign-in expired", a.label),
                    command: Some(cmd.clone()),
                    arg: Some(a.id.clone()),
                    key_equivalent: None,
                    hint: None,
                    enabled: true,
                    checked: false,
                    system: false,
                });
            }
            continue;
        }
        let enabled = match cmd.as_str() {
            "fini.compose" => state.accounts >= 1,
            "fini.sync_now" => state.online,
            _ => true,
        };
        if cmd == "agents.toggle_pause" && !state.mcp_enabled {
            continue;
        }
        let title = dynamic_title(&item, Some(&cmd), d);
        out.push(BuiltItem { title, command: Some(cmd), arg: None, key_equivalent: None, hint: None, enabled, checked: false, system: false });
    }
    out
}

/// Context-menu entry.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextItem {
    pub title: String,
    pub command: Option<String>,
    pub hint: Option<String>,
    /// Items of a ▸ submenu (Classify, From Sender); empty for a plain item.
    pub submenu: Vec<ContextItem>,
    /// The command's argument (Open With's app).
    pub arg: Option<String>,
}

impl ContextItem {
    fn new(title: impl Into<String>, command: Option<String>, hint: Option<String>) -> Self {
        ContextItem { title: title.into(), command, hint, submenu: vec![], arg: None }
    }
}

/// A context menu's hint: the single key as 11's table shows it (`S`, `E`),
/// else the modifier shortcut (`⌥⏎`, `⌥⌘L`) when the command has no single
/// key (D150).
fn row_hint(keymap: &Keymap, cmd: &str) -> Option<String> {
    hint_for(keymap, cmd).or_else(|| keymap.modifier_shortcut(cmd).map(|k| k.display(keymap.platform)))
}

/// The message-row context menu (11, REQ-MNU-10) for a selection of `count`.
/// `blocked_sender`: the row's sender is blocked (Screened Out), so From
/// Sender offers Unblock Sender (D171).
pub fn message_row_menu(keymap: &Keymap, count: usize, screener_sender: bool, blocked_sender: bool) -> Vec<Option<ContextItem>> {
    let mut out = Vec::new();
    for r in model::context_table("Message row (list)") {
        let item = r[0].trim();
        if item == "—" {
            if !matches!(out.last(), Some(None) | None) {
                out.push(None);
            }
            continue;
        }
        let notes = r.get(3).map(|s| s.as_str()).unwrap_or("");
        if notes.contains("*single* only") && count != 1 {
            continue;
        }
        let cmds = crate::spec::code_spans(&r[1]);
        if item.starts_with("Reply / Reply All / Forward") {
            for (t, c) in [("Reply", "fini.reply"), ("Reply All", "fini.reply_all"), ("Forward", "fini.forward")] {
                out.push(Some(ContextItem::new(t, Some(c.into()), row_hint(keymap, c))));
            }
            continue;
        }
        if item.starts_with("From *sender*") {
            let mut v = vec![("Show All from Sender", "fini.search"), ("Create Rule…", "fini.rule_from_message")];
            if screener_sender {
                v.insert(1, ("Allow Sender…", "fini.screener.allow"));
                v.insert(2, ("Screen Out Sender", "fini.screener.block"));
            } else if blocked_sender {
                v.insert(1, ("Unblock Sender", "fini.screener.unblock"));
            }
            let sub = v.into_iter().filter(|(_, c)| !UNSHIPPED.contains(c)).map(|(t, c)| ContextItem::new(t, Some(c.into()), row_hint(keymap, c))).collect();
            out.push(Some(ContextItem { submenu: sub, ..ContextItem::new("From Sender", None, None) }));
            continue;
        }
        if item.starts_with("Classify ▸") {
            let sub = [("Critical", "fini.classify.critical"), ("Important", "fini.classify.important"), ("Notifications", "fini.classify.notification"), ("Marketing", "fini.classify.marketing")]
                .into_iter()
                .map(|(t, c)| ContextItem::new(t, Some(c.into()), row_hint(keymap, c)))
                .collect();
            out.push(Some(ContextItem { submenu: sub, ..ContextItem::new("Classify", None, None) }));
            continue;
        }
        let cmd = cmds.first().cloned();
        if cmd.as_deref().is_some_and(|c| UNSHIPPED.contains(&c)) {
            continue;
        }
        let picker = item.contains(" ▸");
        let mut title = clean_item(item.split(" ▸").next().unwrap_or(item));
        // Move to and Label open their pickers: "…", as the frame's "Label…".
        if picker {
            title.push('…');
        }
        if cmd.as_deref() == Some("fini.done") && count > 1 {
            title = format!("Done ({count})");
        }
        let hint = cmd.as_deref().and_then(|c| if c.contains('*') { None } else { row_hint(keymap, c) });
        out.push(Some(ContextItem::new(title, cmd.filter(|c| !c.contains('*')), hint)));
    }
    out
}

/// The attachment context menu (REQ-MNU-11).
pub fn attachment_menu(attachments_in_message: usize) -> Vec<Option<String>> {
    let mut out = Vec::new();
    for r in model::context_table("Attachment (reader chip or attachment library)") {
        let item = r[0].trim();
        if item == "—" {
            out.push(None);
            continue;
        }
        let notes = r.get(1).map(|s| s.as_str()).unwrap_or("");
        if notes.contains("2+ attachments") && attachments_in_message < 2 {
            continue;
        }
        out.push(Some(item.trim_end_matches(" ▸").to_string()));
    }
    out
}

/// The reader chip's context menu (REQ-MNU-11, REQ-ATT-39): the items of
/// [`attachment_menu`] that run a command today, in its order, each with its
/// key. Open With lists `apps` (the remembered one first) and is left out
/// when there are none. Items with nothing behind them yet (Share, Forward
/// Attachment, Show in Attachment Library, Show File Details) are left out
/// rather than drawn dead.
pub fn attachment_chip_menu(keymap: &Keymap, attachments_in_message: usize, apps: &[String]) -> Vec<Option<ContextItem>> {
    let mut out: Vec<Option<ContextItem>> = Vec::new();
    for item in attachment_menu(attachments_in_message) {
        let Some(item) = item else {
            if out.last().is_some_and(|x| x.is_some()) {
                out.push(None);
            }
            continue;
        };
        let cmd = match item.as_str() {
            "Quick Look" => "fini.attachment.quick_look",
            "Open" => "fini.attachment.open",
            "Open With" => {
                if !apps.is_empty() {
                    let sub = apps.iter().map(|a| ContextItem { arg: Some(a.clone()), ..ContextItem::new(a.clone(), Some("fini.attachment.open_with".into()), None) }).collect();
                    out.push(Some(ContextItem { submenu: sub, ..ContextItem::new("Open With", None, None) }));
                }
                continue;
            }
            "Save to Downloads" => "fini.attachment.save",
            "Save As…" => "fini.attachment.save_as",
            "Save All Attachments…" => "fini.attachment.save_all",
            "Copy" => "fini.attachment.copy",
            _ => continue,
        };
        let hint = keymap.bindings_for(cmd).into_iter().find(|b| b.context == "AttachmentStrip").map(|b| b.keys.display(keymap.platform));
        out.push(Some(ContextItem::new(item, Some(cmd.into()), hint)));
    }
    while out.last().is_some_and(|x| x.is_none()) {
        out.pop();
    }
    out
}

/// The account context menu (REQ-MNU-12).
pub fn account_menu(paused: bool) -> Vec<Option<String>> {
    model::context_table("Account (sidebar account row)")
        .into_iter()
        .map(|r| {
            let item = r[0].trim();
            if item == "—" {
                None
            } else if item.starts_with("Pause Sync") {
                Some(if paused { "Resume Sync".into() } else { "Pause Sync".into() })
            } else {
                Some(item.split(" ▸").next().unwrap_or(item).trim().to_string())
            }
        })
        .collect()
}

/// The label for a palette or overlay row on a platform.
pub fn shortcut_text(keymap: &Keymap, cmd: &str) -> Option<String> {
    keymap.shortcut_label(cmd)
}

pub fn platform_name(p: Platform) -> &'static str {
    match p {
        Platform::Mac => "macOS",
        Platform::Windows => "Windows",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frame's "⌫ / #", tested here while its row is hidden (REQ-MNU-08).
    #[test]
    fn a_row_with_two_listed_keys_shows_both() {
        let km = Keymap::defaults(Platform::Mac, crate::keymap::Preset::Fini);
        assert_eq!(item_hint(&km, "fini.agent_draft.discard", "`⌫` / `#`").as_deref(), Some("⌫ / #"));
    }
}
