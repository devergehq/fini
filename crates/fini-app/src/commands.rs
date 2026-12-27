//! The command registry (09 "Model"): every user action is a named command
//! with a title, aliases, a category and an enabled-when predicate. Menus,
//! the palette, toolbar buttons, footer hints and the keymap all use these
//! ids. Ids come from 09 (binding table plus registry); titles come from
//! 11's menu items where a command has one, else 09's action text.

use crate::keymap::{known_commands, table_rows};
use crate::spec::{self, marked_table, unquote};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// The shortcut-overlay groups (REQ-KEY-14), in display order.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Category {
    Navigation,
    Triage,
    Classify,
    Compose,
    View,
    Search,
    GoTo,
    Accounts,
    Attachments,
    Agents,
}

impl Category {
    pub const ALL: [Category; 10] = [
        Category::Navigation,
        Category::Triage,
        Category::Classify,
        Category::Compose,
        Category::View,
        Category::Search,
        Category::GoTo,
        Category::Accounts,
        Category::Attachments,
        Category::Agents,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Category::Navigation => "Navigation",
            Category::Triage => "Triage",
            Category::Classify => "Classify",
            Category::Compose => "Compose",
            Category::View => "View",
            Category::Search => "Search",
            Category::GoTo => "Go to",
            Category::Accounts => "Accounts",
            Category::Attachments => "Attachments",
            Category::Agents => "Agents",
        }
    }

    pub fn of(id: &str) -> Category {
        let has = |p: &str| id.starts_with(p);
        if has("fini.go_to.") {
            Category::GoTo
        } else if has("fini.classify.") {
            Category::Classify
        } else if has("fini.attachment.") {
            Category::Attachments
        } else if has("agents.") || has("fini.agent_draft.") || id == "fini.window.agent_activity" {
            Category::Agents
        } else if has("fini.account.") || has("fini.sync") || id == "fini.reauth_account" || id == "fini.toggle_offline" {
            Category::Accounts
        } else if has("fini.search") || has("fini.find") || id == "text.find" {
            Category::Search
        } else if has("fini.compose")
            || has("fini.send")
            || has("fini.reply")
            || has("fini.forward")
            || has("fini.quote.")
            || has("text.")
            || has("spelling.")
            || has("autocomplete.")
            || id == "fini.redirect"
        {
            Category::Compose
        } else if [
            "fini.next",
            "fini.previous",
            "fini.first",
            "fini.last",
            "fini.open",
            "fini.open_in_window",
            "fini.back",
            "fini.next_split",
            "fini.previous_split",
            "fini.select",
            "fini.select_next",
            "fini.select_previous",
            "fini.select_all",
            "fini.focus_next_pane",
            "fini.focus_previous_pane",
            "fini.history.back",
            "fini.history.forward",
            "fini.next_message",
            "fini.previous_message",
            "fini.page_down",
            "fini.page_up",
            "fini.expand_all",
            "fini.collapse_all",
            "fini.calendar.today",
            "fini.calendar.previous_day",
            "fini.calendar.next_day",
            "fini.calendar.open",
            "palette.next",
            "palette.previous",
            "palette.run",
            "palette.go_to",
        ]
        .contains(&id)
        {
            Category::Navigation
        } else if [
            "fini.done",
            "fini.undone",
            "fini.star",
            "fini.undo",
            "fini.redo",
            "fini.toggle_read",
            "fini.snooze",
            "fini.mute",
            "fini.label",
            "fini.move",
            "fini.trash",
            "fini.spam",
            "fini.screener.allow",
            "fini.screener.block",
            "fini.screener.allow_notifications",
            "fini.screener.allow_marketing",
            "fini.screener.unblock",
            "fini.copy_thread",
            "fini.copy_message_id",
            "fini.copy_gmail_link",
            "fini.copy_sender",
            "fini.done_all_in_view",
            "fini.mark_all_read",
            "fini.unsubscribe",
            "fini.save_as",
            "fini.print",
            "fini.empty_trash",
            "fini.empty_spam",
            "fini.rule_from_message",
        ]
        .contains(&id)
        {
            Category::Triage
        } else {
            Category::View
        }
    }
}

/// Commands with nothing behind them yet: hidden from the menus, the palette,
/// the shortcut list and the hints, and their keys do nothing (REQ-MNU-08).
/// Take one out when it works; tests/app/offered.rs runs all that is offered.
/// Empty Trash and Empty Spam wait for a provider call that deletes: synced
/// accounts have no Trash or Spam count, and nothing would be emptied.
/// Pause Agents waits for a pause that stops an agent (REQ-KEY-31).
pub const UNSHIPPED: &[&str] = &[
    "fini.snooze",
    "fini.go_to.snoozed",
    "fini.send_later",
    "fini.redirect",
    "fini.empty_trash",
    "fini.empty_spam",
    "agents.toggle_pause",
    "app.quit_keep_windows",
    "fini.account.resync",
    "fini.account.toggle_sync",
    "fini.agent_draft.approve",
    "fini.agent_draft.approve_first",
    "fini.agent_draft.discard",
    "fini.agent_draft.edit",
    "fini.agent_draft.finish_edit",
    "fini.agent_draft.reject",
    "fini.attachment.show_duplicates",
    "fini.attachment.show_source",
    "fini.attachment.toggle_layout",
    "fini.compose.quote_decrease",
    "fini.compose.quote_increase",
    "fini.export_diagnostics",
    "fini.forward_as_attachment",
    "fini.go_to.label",
    "fini.help",
    "fini.help.mcp",
    "fini.help.whats_new",
    "fini.label",
    "fini.mark_all_read",
    "fini.move",
    "fini.print",
    "fini.report_issue",
    "fini.rule_from_message",
    "fini.rules",
    "fini.save_as",
    "fini.search.edit_saved",
    "fini.unsubscribe",
    "fini.view.all_headers",
    "fini.window.agent_activity",
    "fini.window.viewer",
    "spelling.next",
    "spelling.panel",
    "text.find",
];

/// Commands that operate a transient surface and are not listed in the palette.
fn palette_internal(id: &str) -> bool {
    // A key or a click answers an invite, nothing else (D204).
    matches!(id, "fini.calendar.yes" | "fini.calendar.maybe" | "fini.calendar.no") || id.starts_with("palette.") || id.starts_with("overlay.") || id.starts_with("autocomplete.")
}

#[derive(Clone, Debug)]
pub struct CommandInfo {
    pub id: String,
    pub title: String,
    pub aliases: Vec<&'static str>,
    pub category: Category,
}

impl CommandInfo {
    pub fn hidden(&self) -> bool {
        UNSHIPPED.contains(&self.id.as_str())
    }
    pub fn in_palette(&self) -> bool {
        !self.hidden() && !palette_internal(&self.id)
    }
}

/// 09 "Command palette": other clients' vocabulary (REQ-KEY-11).
pub fn aliases(id: &str) -> Vec<&'static str> {
    match id {
        "fini.done" => vec!["archive"],
        "fini.snooze" => vec!["remind", "later"],
        "fini.trash" => vec!["trash", "delete"],
        "fini.view.metadata" => vec!["headers"],
        "fini.view.raw_source" => vec!["source"],
        "fini.go_to.inbox" => vec!["inbox", "important"],
        "fini.go_to.attachments" => vec!["files"],
        "fini.classify.critical" | "fini.classify.important" | "fini.classify.notification" | "fini.classify.marketing" => {
            vec!["reclassify", "class"]
        }
        _ => vec![],
    }
}

fn clean_title(s: &str) -> String {
    let mut t = s.replace("*(Later)*", "").replace('*', "").replace('`', "");
    if let Some(i) = t.find(" (") {
        if !t.starts_with('(') {
            t.truncate(i);
        }
    }
    t.replace(" ▸ ", " › ").trim().to_string()
}

/// Menu item names from 11's menu-bar tables, first occurrence per command.
fn menu_titles() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for t in spec::tables(spec::SPEC_11) {
        let (Some(ic), Some(cc)) = (t.col("Item"), t.col("Command")) else { continue };
        for r in &t.rows {
            let item = r[ic].trim();
            if item == "—" || item.starts_with('*') {
                continue;
            }
            for cmd in spec::code_spans(&r[cc]) {
                if cmd.contains('.') && !out.contains_key(&cmd) && !cmd.contains('*') && spec::code_spans(&r[cc]).len() == 1 {
                    out.insert(cmd, clean_title(item));
                }
            }
        }
    }
    out
}

pub fn registry() -> &'static BTreeMap<String, CommandInfo> {
    static R: OnceLock<BTreeMap<String, CommandInfo>> = OnceLock::new();
    R.get_or_init(|| {
        let menus = menu_titles();
        let mut table_titles: BTreeMap<String, String> = BTreeMap::new();
        for row in table_rows() {
            table_titles.entry(row.command.clone()).or_insert_with(|| clean_title(&row.action));
        }
        for r in marked_table(spec::SPEC_09, "registry").rows {
            table_titles.entry(unquote(&r[0])).or_insert_with(|| clean_title(&r[1]));
        }
        known_commands()
            .iter()
            .map(|id| {
                let title = menus.get(id).or_else(|| table_titles.get(id)).cloned().unwrap_or_else(|| id.clone());
                (id.clone(), CommandInfo { id: id.clone(), title, aliases: aliases(id), category: Category::of(id) })
            })
            .collect()
    })
}

pub fn info(id: &str) -> Option<&'static CommandInfo> {
    registry().get(id)
}

pub fn title(id: &str) -> String {
    info(id).map(|c| c.title.clone()).unwrap_or_else(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_prefer_menu_names() {
        assert_eq!(title("fini.view.raw_source"), "Raw Source");
        assert_eq!(title("fini.send_and_done"), "Send and Done");
        assert_eq!(title("fini.done"), "Done");
    }
}
