//! The eleven panes of 12 and every control in them, with the key it reads and
//! writes. The pane views draw from this table, Settings search filters it
//! (REQ-SET-05) and Restore Defaults resets a pane's keys from it (REQ-SET-06).

use super::Settings;
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Pane {
    General,
    Accounts,
    InboxTriage,
    AgentsMcp,
    Keyboard,
    Appearance,
    SignaturesCompose,
    Calendar,
    Notifications,
    PrivacySecurity,
    Advanced,
}

impl Pane {
    /// REQ-SET-01's order.
    pub const ALL: [Pane; 11] = [
        Pane::General,
        Pane::Accounts,
        Pane::InboxTriage,
        Pane::AgentsMcp,
        Pane::Keyboard,
        Pane::Appearance,
        Pane::SignaturesCompose,
        Pane::Calendar,
        Pane::Notifications,
        Pane::PrivacySecurity,
        Pane::Advanced,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Pane::General => "General",
            Pane::Accounts => "Accounts",
            Pane::InboxTriage => "Inbox & Triage",
            Pane::AgentsMcp => "Agents & MCP",
            Pane::Keyboard => "Keyboard",
            Pane::Appearance => "Appearance",
            Pane::SignaturesCompose => "Signatures & Compose",
            Pane::Calendar => "Calendar",
            Pane::Notifications => "Notifications",
            Pane::PrivacySecurity => "Privacy & Security",
            Pane::Advanced => "Advanced",
        }
    }

    /// Stable id, used for selectors and the remembered pane.
    pub fn id(self) -> &'static str {
        match self {
            Pane::General => "general",
            Pane::Accounts => "accounts",
            Pane::InboxTriage => "inbox",
            Pane::AgentsMcp => "agents",
            Pane::Keyboard => "keyboard",
            Pane::Appearance => "appearance",
            Pane::SignaturesCompose => "compose",
            Pane::Calendar => "calendar",
            Pane::Notifications => "notifications",
            Pane::PrivacySecurity => "privacy",
            Pane::Advanced => "advanced",
        }
    }

    /// The short label under the toolbar icon (the design frames' labels).
    pub fn short(self) -> &'static str {
        match self {
            Pane::InboxTriage => "Triage",
            Pane::AgentsMcp => "Agents",
            Pane::SignaturesCompose => "Compose",
            Pane::PrivacySecurity => "Privacy",
            p => p.title(),
        }
    }

    /// A line above the pane's rows.
    pub fn note(self) -> Option<&'static str> {
        (self == Pane::AgentsMcp).then_some("Agents can't connect to this version of Fini yet. Your settings here are kept.")
    }

    pub fn from_id(id: &str) -> Option<Pane> {
        Pane::ALL.into_iter().find(|p| p.id() == id)
    }
}

/// An option: its JSON value written as JSON text, and its title.
pub type Opt = (&'static str, &'static str);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Toggle,
    Popup(&'static [Opt]),
    Segmented(&'static [Opt]),
    Radio(&'static [Opt]),
    Stepper { min: i64, max: i64, step: i64 },
    Slider { min: f64, max: f64, step: f64 },
    Text,
    Path,
    Table,
    Swatches,
    Button,
    Info,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Control {
    pub pane: Pane,
    pub label: &'static str,
    /// The dotted settings key, for controls the generic form edits. Per-account
    /// and table controls have none: their pane edits them.
    pub key: Option<&'static str>,
    pub kind: Kind,
    pub help: Option<&'static str>,
    /// Nothing in this version acts on it: drawn greyed, and neither the mouse
    /// nor the keyboard changes it. What is stored stays stored.
    pub not_yet: bool,
}

impl Control {
    /// The option values, parsed.
    pub fn options(&self) -> Vec<(Value, &'static str)> {
        match self.kind {
            Kind::Popup(o) | Kind::Segmented(o) | Kind::Radio(o) => o.iter().map(|(v, t)| (serde_json::from_str(v).expect("option JSON"), *t)).collect(),
            _ => vec![],
        }
    }

    /// The current value as Fini acts on it. A preview stored as `unlocked`,
    /// which is no longer offered, counts as `always` (D189); the file keeps it.
    pub fn value(&self, s: &Settings) -> Option<Value> {
        let v = s.get(self.key?)?;
        Some(if self.key == Some("notify.preview") && v == "unlocked" { "always".into() } else { v })
    }

    /// The title shown for the current value of a choice control.
    pub fn value_title(&self, s: &Settings) -> Option<&'static str> {
        let v = self.value(s)?;
        self.options().into_iter().find(|(o, _)| *o == v).map(|(_, t)| t)
    }

    /// Clamp a value to the control's bounds (steppers and sliders).
    pub fn clamp(&self, v: Value) -> Value {
        match self.kind {
            Kind::Stepper { min, max, .. } => v.as_i64().map(|n| Value::from(n.clamp(min, max))).unwrap_or(v),
            Kind::Slider { min, max, .. } => v.as_f64().map(|n| Value::from(n.clamp(min, max))).unwrap_or(v),
            _ => v,
        }
    }

    /// Selector for a control's row, from its key or label.
    pub fn row_id(&self) -> String {
        format!("set-row-{}", self.key.map(str::to_string).unwrap_or_else(|| self.label.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "-")))
    }
}

/// Under a control that is drawn greyed because nothing in this version acts on it.
pub const NOT_YET: &str = "Not in this version yet";

const fn c(pane: Pane, label: &'static str, key: &'static str, kind: Kind) -> Control {
    Control { pane, label, key: Some(key), kind, help: None, not_yet: false }
}

const fn h(pane: Pane, label: &'static str, key: &'static str, kind: Kind, help: &'static str) -> Control {
    Control { pane, label, key: Some(key), kind, help: Some(help), not_yet: false }
}

/// A control without a generic key (buttons, info rows, tables, per-account rows).
const fn x(pane: Pane, label: &'static str, kind: Kind) -> Control {
    Control { pane, label, key: None, kind, help: None, not_yet: false }
}

/// A control nothing in this version acts on. Its row says so in one line; the
/// Agents & MCP pane, where that is every row, says it once ([`Pane::note`]).
const fn later(c: Control) -> Control {
    Control { help: if matches!(c.pane, Pane::AgentsMcp) { None } else { Some(NOT_YET) }, not_yet: true, ..c }
}

use Kind::*;
use Pane::*;

const ALERTS: &[Opt] = &[("\"banner_sound\"", "Banner + sound"), ("\"banner\"", "Banner"), ("\"badge\"", "Badge only"), ("\"none\"", "None")];

pub const CONTROLS: &[Control] = &[
    // 1. General
    x(General, "Default mail app", Info),
    later(c(General, "Open at login", "general.open_at_login", Toggle)),
    later(h(General, "Keep running when the last window closes", "general.keep_running", Toggle, "Sync and MCP keep working; the Dock icon stays.")),
    later(c(General, "Show in menu bar", "general.menu_bar_extra", Toggle)),
    later(c(General, "Restore windows at launch", "general.restore_windows", Toggle)),
    c(
        General,
        "Dock badge shows",
        "general.badge",
        Popup(&[("\"critical\"", "Critical only"), ("\"critical_important\"", "Critical + Important unread"), ("\"all_inbox\"", "All inbox unread"), ("\"nothing\"", "Nothing")]),
    ),
    c(General, "Check for new mail", "general.sync_interval_secs", Popup(&[("30", "Every 30 s"), ("60", "Every 60 s"), ("120", "Every 2 min"), ("300", "Every 5 min"), ("0", "Manually")])),
    later(c(General, "Keep message bodies offline for", "general.body_cache_days", Popup(&[("30", "30 days"), ("90", "90 days"), ("365", "1 year"), ("0", "All mail")]))),
    later(c(General, "Download attachments automatically up to", "general.attachment_autodownload_mb", Popup(&[("0", "Never"), ("5", "5 MB"), ("10", "10 MB"), ("25", "25 MB"), ("-1", "Always")]))),
    later(h(
        General,
        "Attachment cache size",
        "general.attachment_cache_gb",
        Popup(&[("1", "1 GB"), ("2", "2 GB"), ("5", "5 GB"), ("10", "10 GB"), ("20", "20 GB"), ("0", "No limit")]),
        "Least recently used files are removed first; pinned files never are.",
    )),
    c(General, "Downloads folder", "general.downloads_dir", Path),
    later(c(General, "Open links in", "general.browser", Popup(&[("\"default\"", "Default browser")]))),
    c(General, "Check for updates automatically", "general.auto_update", Toggle),
    later(c(General, "Update channel", "general.update_channel", Segmented(&[("\"stable\"", "Stable"), ("\"beta\"", "Beta")]))),
    // 2. Accounts (per account; edited by the Accounts pane)
    x(Accounts, "Description", Text),
    x(Accounts, "Short label", Text),
    x(Accounts, "Colour", Swatches),
    x(Accounts, "Ownership", Radio(&[("\"mine\"", "Mine"), ("\"administered\"", "I administer this Workspace"), ("\"client\"", "Client's Workspace")])),
    later(x(Accounts, "Include in unified views", Toggle)),
    later(x(Accounts, "Sync this account", Toggle)),
    x(Accounts, "Send-as addresses", Table),
    x(Accounts, "Name", Text),
    x(Accounts, "Screen first-time senders", Toggle),
    later(x(Accounts, "Default From address", Popup(&[]))),
    x(Accounts, "OAuth client", Popup(&[])),
    x(Accounts, "Status", Info),
    x(Accounts, "Re-authenticate…", Button),
    x(Accounts, "Full Resync…", Button),
    x(Accounts, "Revoke Access and Remove…", Button),
    // 3. Inbox & Triage
    later(x(InboxTriage, "Views in the sidebar", Table)),
    later(c(
        InboxTriage,
        "View at launch",
        "inbox.launch_view",
        Popup(&[("\"inbox\"", "Inbox"), ("\"important\"", "Important"), ("\"other\"", "Other"), ("\"screener\"", "Screener"), ("\"starred\"", "Starred")]),
    )),
    c(InboxTriage, "Done does", "inbox.done_action", Radio(&[("\"archive\"", "Archive (remove from Inbox)"), ("\"label\"", "Add the Fini/Done label, keep in Inbox")])),
    later(c(InboxTriage, "After Done, show", "inbox.after_done", Popup(&[("\"next_older\"", "Next older thread"), ("\"next_newer\"", "Next newer thread"), ("\"list\"", "Back to list")]))),
    later(c(InboxTriage, "Undo history", "inbox.undo_depth", Stepper { min: 50, max: 500, step: 10 })),
    c(InboxTriage, "Undo toast stays for", "inbox.undo_toast_secs", Popup(&[("5", "5 s"), ("8", "8 s"), ("10", "10 s")])),
    c(InboxTriage, "Mark as read", "inbox.mark_read", Popup(&[("\"opened\"", "When opened"), ("\"after_2s\"", "After 2 s in reader"), ("\"manual\"", "Manually")])),
    later(c(InboxTriage, "Conversation order", "inbox.thread_order", Segmented(&[("\"oldest_first\"", "Oldest first"), ("\"newest_first\"", "Newest first")]))),
    later(c(InboxTriage, "Bundle unimportant notifications", "inbox.bundle_notifications", Toggle)),
    Control {
        pane: InboxTriage,
        label: "Screener",
        key: None,
        kind: Table,
        help: Some("Mail that rules, packs or detectors recognise never waits in the Screener. On accounts with the Screener off, first-time senders go straight to Important or Other."),
        not_yet: false,
    },
    later(c(InboxTriage, "Classification", "inbox.classifier", Radio(&[("\"rules\"", "Rules only"), ("\"rules_agents\"", "Rules + connected agents")]))),
    later(x(InboxTriage, "Rules…", Button)),
    x(InboxTriage, "Possibly-critical keywords", Table),
    later(c(InboxTriage, "Confirm bulk actions above", "inbox.bulk_confirm_threshold", Stepper { min: 10, max: 500, step: 5 })),
    // 4. Agents & MCP
    later(c(AgentsMcp, "Enable MCP server", "mcp.enabled", Toggle)),
    later(x(AgentsMcp, "Local socket and stdio", Info)),
    later(h(AgentsMcp, "Loopback HTTP", "mcp.http.enabled", Toggle, "Cloud-hosted agents such as ChatGPT cannot connect to Fini in v1. Run your agent locally over stdio or the socket.")),
    later(x(AgentsMcp, "Clients", Table)),
    later(x(AgentsMcp, "New Client…", Button)),
    later(c(AgentsMcp, "Max messages per tool call", "mcp.max_batch", Stepper { min: 1, max: 100, step: 1 })),
    later(c(AgentsMcp, "Pause agents", "mcp.paused", Toggle)),
    later(c(AgentsMcp, "Process new mail as it arrives", "mcp.background_processing", Toggle)),
    later(x(AgentsMcp, "Agent label prefix", Info)),
    later(c(AgentsMcp, "Show Agent Drafts in the sidebar", "mcp.drafts_view", Toggle)),
    later(c(AgentsMcp, "Keep audit log for", "mcp.audit_retention_days", Popup(&[("30", "30 days"), ("90", "90 days"), ("365", "1 year"), ("0", "Forever")]))),
    later(x(AgentsMcp, "Open Audit Log", Button)),
    later(x(AgentsMcp, "Revert agent changes…", Button)),
    later(c(AgentsMcp, "Enable inbox agent", "agent.enabled", Toggle)),
    later(c(
        AgentsMcp,
        "Endpoint",
        "agent.endpoint",
        Popup(&[
            ("\"ollama\"", "Ollama"),
            ("\"lmstudio\"", "LM Studio"),
            ("\"llamacpp\"", "llama.cpp server"),
            ("\"custom\"", "Custom URL…"),
            ("\"cloud_openai\"", "Cloud: OpenAI-compatible…"),
            ("\"cloud_anthropic\"", "Cloud: Anthropic"),
        ]),
    )),
    later(c(AgentsMcp, "Model", "agent.model", Text)),
    later(x(AgentsMcp, "Test connection", Button)),
    later(c(AgentsMcp, "Confidence needed to classify", "agent.confidence_threshold", Slider { min: 0.5, max: 0.95, step: 0.05 })),
    later(c(AgentsMcp, "Pause on Low Power Mode or battery below 20 %", "agent.pause_on_low_power", Toggle)),
    // 5. Keyboard
    c(Keyboard, "Shortcut preset", "keyboard.preset", Popup(&[("\"fini\"", "Fini"), ("\"superhuman\"", "Superhuman")])),
    later(h(Keyboard, "Single-key shortcuts", "keyboard.single_keys", Toggle, "Off leaves only ⌘ shortcuts.")),
    later(c(Keyboard, "Chord timeout (G then I)", "keyboard.chord_timeout_ms", Slider { min: 1000.0, max: 2500.0, step: 100.0 })),
    c(Keyboard, "Show shortcut bar", "view.footer", Toggle),
    later(c(Keyboard, "Show shortcuts in tooltips", "keyboard.tooltips", Toggle)),
    x(Keyboard, "Shortcuts", Table),
    x(Keyboard, "Conflicts", Info),
    later(x(Keyboard, "Global shortcut for New Message", Text)),
    later(x(Keyboard, "Open keymap.json", Button)),
    x(Keyboard, "Restore Preset Shortcuts", Button),
    // 6. Appearance
    c(Appearance, "Theme", "appearance.theme", Segmented(&[("\"system\"", "System"), ("\"light\"", "Light"), ("\"dark\"", "Dark")])),
    c(
        Appearance,
        "Accent colour",
        "appearance.accent",
        Popup(&[
            ("\"Fini Blue\"", "Fini Blue"),
            ("\"Indigo\"", "Indigo"),
            ("\"Purple\"", "Purple"),
            ("\"Pink\"", "Pink"),
            ("\"Teal\"", "Teal"),
            ("\"Green\"", "Green"),
            ("\"Sky\"", "Sky"),
            ("\"Graphite\"", "Graphite"),
            ("\"follow_system\"", "Follow system"),
        ]),
    ),
    c(Appearance, "Density", "appearance.density", Segmented(&[("\"compact\"", "Compact"), ("\"comfortable\"", "Comfortable"), ("\"roomy\"", "Roomy")])),
    c(Appearance, "Text size", "appearance.font_size", Slider { min: 11.0, max: 18.0, step: 1.0 }),
    later(c(Appearance, "Reader font", "appearance.reader_font", Popup(&[("\"system\"", "System"), ("\"serif\"", "Serif (New York)")]))),
    later(c(Appearance, "Show account colour on rows", "appearance.row_account_marker", Toggle)),
    later(c(
        Appearance,
        "HTML mail in dark mode",
        "appearance.dark_html",
        Radio(&[("\"adapt\"", "Adapt colours"), ("\"original_on_card\"", "Original on a light card"), ("\"always_original\"", "Always original")]),
    )),
    later(c(Appearance, "Reader width", "appearance.reader_width", Popup(&[("\"readable\"", "Readable (720 pt)"), ("\"full\"", "Full")]))),
    // 7. Signatures & Compose
    later(c(SignaturesCompose, "Compose format", "compose.format", Segmented(&[("\"markdown\"", "Markdown"), ("\"plain\"", "Plain text")]))),
    x(SignaturesCompose, "Signatures", Table),
    later(c(SignaturesCompose, "Signature position in replies", "compose.signature_position", Segmented(&[("\"above\"", "Above quoted text"), ("\"below\"", "Below quoted text")]))),
    c(SignaturesCompose, "Undo send delay", "compose.undo_send_secs", Popup(&[("0", "Off"), ("5", "5 s"), ("10", "10 s"), ("20", "20 s"), ("30", "30 s")])),
    later(c(SignaturesCompose, "Default reply", "compose.default_reply", Segmented(&[("\"reply\"", "Reply"), ("\"reply_all\"", "Reply All")]))),
    later(c(SignaturesCompose, "Reply from", "compose.reply_from", Popup(&[("\"sent_to\"", "Address the message was sent to"), ("\"default_from\"", "Account's default From")]))),
    later(c(SignaturesCompose, "Quote in replies", "compose.quote", Popup(&[("\"whole\"", "Whole message"), ("\"selection\"", "Selected text when there is a selection")]))),
    later(c(SignaturesCompose, "Include attachments when forwarding", "compose.forward_attachments", Toggle)),
    later(c(SignaturesCompose, "Mark thread Done after sending a reply", "compose.send_and_done", Toggle)),
    later(c(SignaturesCompose, "Check spelling while typing", "compose.spellcheck", Toggle)),
    later(c(SignaturesCompose, "Warn about a missing attachment", "compose.warn_missing_attachment", Toggle)),
    later(h(SignaturesCompose, "Warn before sending outside the client's domain", "compose.warn_external_client", Toggle, "Only for Client's Workspace accounts.")),
    later(c(SignaturesCompose, "Suggest a link instead of attaching files above", "compose.large_file_mb", Popup(&[("10", "10 MB"), ("25", "25 MB"), ("0", "Never")]))),
    // 7a. Calendar (D180, D182)
    later(c(Calendar, "Show Calendar in the sidebar", "calendar.show_in_sidebar", Toggle)),
    later(c(Calendar, "Week starts on", "calendar.week_start", Popup(&[("\"monday\"", "Monday"), ("\"sunday\"", "Sunday"), ("\"saturday\"", "Saturday")]))),
    later(c(Calendar, "Show events you declined", "calendar.show_declined", Toggle)),
    x(Calendar, "Time zone", Info),
    x(Calendar, "Accounts", Table),
    x(Calendar, "Calendar permission", Table),
    c(
        Calendar,
        "New invite",
        "calendar.notify.new_invite",
        Popup(&[("\"banner_actions\"", "Banner with Yes, Maybe, No"), ("\"banner\"", "Banner"), ("\"badge\"", "Badge only"), ("\"none\"", "None")]),
    ),
    c(Calendar, "Updated or cancelled invite", "calendar.notify.changed_invite", Popup(&[("\"banner\"", "Banner"), ("\"badge\"", "Badge only"), ("\"none\"", "None")])),
    c(Calendar, "Remind me before meetings", "calendar.reminders.enabled", Toggle),
    c(
        Calendar,
        "How long before",
        "calendar.reminders.lead_minutes",
        Popup(&[("5", "5 minutes"), ("10", "10 minutes"), ("15", "15 minutes"), ("20", "20 minutes"), ("30", "30 minutes"), ("60", "1 hour")]),
    ),
    c(Calendar, "Also remind when it starts", "calendar.reminders.at_start", Toggle),
    c(
        Calendar,
        "Remind for",
        "calendar.reminders.scope",
        Popup(&[("\"accepted_or_unanswered\"", "Events I accepted or haven't answered"), ("\"accepted\"", "Only events I accepted")]),
    ),
    c(Calendar, "Sound", "calendar.reminders.sound", Popup(&[("\"Glass\"", "Glass"), ("\"none\"", "None")])),
    // 8. Notifications
    x(Notifications, "Allow notifications", Info),
    c(Notifications, "Critical", "notify.critical", Popup(ALERTS)),
    c(Notifications, "Important", "notify.important", Popup(ALERTS)),
    c(Notifications, "Notifications", "notify.notifications", Popup(ALERTS)),
    c(Notifications, "Marketing", "notify.marketing", Popup(ALERTS)),
    later(c(Notifications, "New sender waiting in Screener", "notify.screener", Popup(ALERTS))),
    c(Notifications, "Possibly critical in the Screener", "notify.possibly_critical_screener", Toggle),
    later(c(Notifications, "Agent draft ready for review", "notify.agent_draft", Toggle)),
    later(c(Notifications, "Account needs attention (auth or sync error)", "notify.account_health", Toggle)),
    h(Notifications, "Show message preview", "notify.preview", Popup(&[("\"always\"", "Always"), ("\"never\"", "Never")]), "To hide it only while the Mac is locked, use System Settings › Notifications."),
    c(Notifications, "Sound", "notify.sound", Popup(&[("\"Glass\"", "Glass"), ("\"Ping\"", "Ping"), ("\"Hero\"", "Hero"), ("\"none\"", "None")])),
    x(Notifications, "Per-account", Table),
    h(Notifications, "Quiet hours", "notify.quiet_hours.enabled", Toggle, "22:00–07:00. Critical mail and meeting reminders still come."),
    // 9. Privacy & Security
    c(PrivacySecurity, "Remote content in messages", "privacy.remote_content", Radio(&[("\"ask\"", "Ask"), ("\"always\"", "Always"), ("\"never\"", "Never")])),
    later(x(PrivacySecurity, "Also load for people I have written to", Table)),
    x(PrivacySecurity, "Remote content exceptions", Table),
    c(PrivacySecurity, "Block tracking pixels", "privacy.block_trackers", Toggle),
    later(c(PrivacySecurity, "Show authentication warnings (SPF, DKIM, DMARC failures)", "privacy.auth_warnings", Toggle)),
    later(c(PrivacySecurity, "Warn about lookalike sender domains", "privacy.lookalike_warnings", Toggle)),
    later(c(PrivacySecurity, "Show the real address when link text differs", "privacy.link_reveal", Toggle)),
    later(c(PrivacySecurity, "Confirm before opening mismatched links", "privacy.link_confirm", Toggle)),
    later(h(
        PrivacySecurity,
        "Ask when a message requests a read receipt",
        "privacy.read_receipt_prompt",
        Toggle,
        "Off: the request is ignored. Fini never sends a receipt automatically.",
    )),
    x(PrivacySecurity, "Encrypt local mail cache", Info),
    later(c(PrivacySecurity, "Lock Fini after inactivity", "privacy.lock_after", Popup(&[("0", "Never"), ("5", "5 min"), ("15", "15 min"), ("60", "1 hour")]))),
    later(c(PrivacySecurity, "Unlock with Touch ID", "privacy.touch_id", Toggle)),
    later(h(PrivacySecurity, "Send crash reports", "privacy.crash_reports", Toggle, "Reports never include subjects, addresses, bodies or tokens.")),
    x(PrivacySecurity, "Usage analytics", Info),
    later(x(PrivacySecurity, "Clear local cache…", Button)),
    later(x(PrivacySecurity, "Export my data…", Button)),
    // 10. Advanced
    x(Advanced, "Data folder", Info),
    x(Advanced, "Settings file", Info),
    later(h(Advanced, "Log level", "advanced.log_level", Popup(&[("\"error\"", "Error"), ("\"warning\"", "Warning"), ("\"info\"", "Info"), ("\"debug\"", "Debug")]), "Debug reverts to Info after 24 hours.")),
    later(x(Advanced, "Open Logs Folder", Button)),
    later(c(Advanced, "Concurrent sync requests per account", "advanced.sync_concurrency", Stepper { min: 1, max: 8, step: 1 })),
    later(c(Advanced, "Sync page size", "advanced.sync_page_size", Popup(&[("100", "100"), ("250", "250"), ("500", "500")]))),
    later(x(Advanced, "Provider limits", Info)),
    later(c(Advanced, "HTML rendering engine", "advanced.renderer", Popup(&[("\"default\"", "Default"), ("\"experimental\"", "Experimental")]))),
    later(c(Advanced, "Network proxy", "advanced.proxy", Popup(&[("\"system\"", "Use system settings"), ("\"none\"", "None")]))),
    later(c(Advanced, "MCP traffic inspector", "advanced.mcp_inspector", Toggle)),
    later(x(Advanced, "Full Resync All Accounts…", Button)),
    later(x(Advanced, "Export Diagnostics…", Button)),
    later(x(Advanced, "Reset All Settings…", Button)),
];

pub fn controls(pane: Pane) -> impl Iterator<Item = &'static Control> {
    CONTROLS.iter().filter(move |c| c.pane == pane)
}

pub fn control(key: &str) -> Option<&'static Control> {
    CONTROLS.iter().find(|c| c.key == Some(key))
}

/// One search hit: the control and the byte ranges of its label to highlight.
#[derive(Clone, PartialEq, Debug)]
pub struct Match {
    pub control: &'static Control,
    pub ranges: Vec<std::ops::Range<usize>>,
}

/// Settings search across every pane (REQ-SET-05): each control whose label
/// contains the query, ignoring case, with every occurrence highlighted.
pub fn search(query: &str) -> Vec<Match> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    CONTROLS
        .iter()
        .filter_map(|c| {
            let l = c.label.to_lowercase();
            let ranges: Vec<_> = l.match_indices(&q).map(|(i, m)| i..i + m.len()).collect();
            (!ranges.is_empty()).then_some(Match { control: c, ranges })
        })
        .collect()
}

/// Panes with at least one match, in toolbar order.
pub fn panes_matching(query: &str) -> Vec<Pane> {
    let hits = search(query);
    Pane::ALL.into_iter().filter(|p| hits.iter().any(|m| m.control.pane == *p)).collect()
}

/// Restore Defaults for one pane (REQ-SET-06): every key of that pane goes
/// back to its default; other panes are untouched.
pub fn restore_pane(s: &mut Settings, pane: Pane) {
    let d = Settings::default();
    for k in controls(pane).filter_map(|c| c.key) {
        if let Some(v) = d.get(k) {
            s.set(k, v).expect("a default is valid");
        }
    }
    // The pane's table and per-account values.
    match pane {
        Pane::Accounts => {
            s.inbox.screener_scope.clear();
            for a in &mut s.accounts {
                a.unified = true;
                a.sync_enabled = true;
                a.label = super::accounts::default_label(&a.address);
            }
        }
        Pane::InboxTriage => {
            s.inbox.views = d.inbox.views;
            s.inbox.screener_scope.clear();
            s.inbox.possibly_critical_keywords = d.inbox.possibly_critical_keywords;
        }
        Pane::Calendar => s.calendar.accounts.clear(),
        Pane::Notifications => {
            s.notify.accounts.clear();
            s.notify.quiet_hours = d.notify.quiet_hours;
        }
        Pane::PrivacySecurity => {
            for a in &mut s.accounts {
                a.remote_content_sent_to = false;
            }
        }
        _ => {}
    }
}
