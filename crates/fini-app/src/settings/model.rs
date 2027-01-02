//! The settings model: one struct per pane section of 12, each field one key
//! of `settings.json`. Defaults are 12's defaults tables.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Unknown keys inside a section, kept so a newer Fini's keys survive.
pub type Extra = Map<String, Value>;

// ---------------------------------------------------------------- General

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    pub open_at_login: bool,
    pub keep_running: bool,
    /// The menu bar extra (REQ-PLT-09). Forced off while `keep_running` is off.
    pub menu_bar_extra: bool,
    pub restore_windows: bool,
    /// `critical` | `critical_important` | `all_inbox` | `nothing`
    pub badge: String,
    /// 30, 60, 120, 300, or 0 for Manually.
    pub sync_interval_secs: u32,
    /// 30, 90, 365, or 0 for All mail.
    pub body_cache_days: u32,
    /// 0 Never, 5, 10, 25, or -1 Always.
    pub attachment_autodownload_mb: i32,
    /// 1, 2, 5, 10, 20, or 0 for No limit.
    pub attachment_cache_gb: u32,
    pub downloads_dir: String,
    pub browser: String,
    pub auto_update: bool,
    /// `stable` | `beta`
    pub update_channel: String,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for General {
    fn default() -> Self {
        General {
            open_at_login: false,
            keep_running: true,
            menu_bar_extra: true,
            restore_windows: true,
            badge: "critical_important".into(),
            sync_interval_secs: 30,
            body_cache_days: 90,
            attachment_autodownload_mb: 10,
            attachment_cache_gb: 5,
            downloads_dir: "~/Downloads".into(),
            browser: "default".into(),
            auto_update: true,
            update_channel: "stable".into(),
            extra: Extra::new(),
        }
    }
}

impl General {
    /// Whether the menu bar extra is shown: only while Keep running is on (REQ-SET-23).
    pub fn menu_bar_extra_shown(&self) -> bool {
        self.keep_running && self.menu_bar_extra
    }

    /// Whether the menu bar toggle can be changed.
    pub fn menu_bar_extra_enabled(&self) -> bool {
        self.keep_running
    }

    /// Poll interval in milliseconds, `None` for Manually. The same whether
    /// the window is shown, hidden or closed (REQ-SET-21).
    pub fn poll_interval_ms(&self) -> Option<u64> {
        (self.sync_interval_secs > 0).then_some(self.sync_interval_secs as u64 * 1000)
    }

    /// Help text under the interval popup for the slower choices.
    pub fn poll_help(&self) -> Option<&'static str> {
        (self.sync_interval_secs == 0 || self.sync_interval_secs >= 120).then_some("Critical notifications can be delayed by up to this interval.")
    }

    /// The attachment cache limit in bytes, `None` for No limit.
    pub fn attachment_cache_bytes(&self) -> Option<u64> {
        (self.attachment_cache_gb > 0).then_some(self.attachment_cache_gb as u64 * 1024 * 1024 * 1024)
    }
}

// ---------------------------------------------------------------- Calendar

/// Settings › Calendar (12 §7a; D180, D182).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Calendar {
    pub show_in_sidebar: bool,
    /// `monday` | `sunday` | `saturday`
    pub week_start: String,
    pub show_declined: bool,
    /// Account → its calendar turned on or off by hand. An account not here
    /// follows its permission: on once Google has granted it.
    pub accounts: BTreeMap<String, bool>,
    pub notify: CalendarNotify,
    pub reminders: Reminders,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Calendar {
    fn default() -> Self {
        Calendar { show_in_sidebar: true, week_start: "monday".into(), show_declined: false, accounts: BTreeMap::new(), notify: CalendarNotify::default(), reminders: Reminders::default(), extra: Extra::new() }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CalendarNotify {
    /// `banner_actions` | `banner` | `badge` | `none`
    pub new_invite: String,
    /// `banner` | `badge` | `none`
    pub changed_invite: String,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for CalendarNotify {
    fn default() -> Self {
        CalendarNotify { new_invite: "banner_actions".into(), changed_invite: "banner".into(), extra: Extra::new() }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Reminders {
    pub enabled: bool,
    /// 5, 10, 15, 20, 30 or 60.
    pub lead_minutes: u32,
    pub at_start: bool,
    /// `accepted_or_unanswered` | `accepted`
    pub scope: String,
    /// A system sound's name, or `none`.
    pub sound: String,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Reminders {
    fn default() -> Self {
        Reminders { enabled: true, lead_minutes: 15, at_start: true, scope: "accepted_or_unanswered".into(), sound: "Glass".into(), extra: Extra::new() }
    }
}

// ---------------------------------------------------------------- Accounts

/// One hand-added send-as alias (Graph and IMAP only).
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Alias {
    pub address: String,
    pub name: String,
}

/// One row of `accounts[]`, in account position order.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountSettings {
    pub id: String,
    /// `gmail` | `microsoft` | `imap` | `jmap`
    pub kind: String,
    pub address: String,
    /// Description; the provider's display name by default.
    pub name: String,
    /// The short label accounts had before D215. Never shown and never written
    /// anew: a search that names the account by it goes on working.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// Account palette colour, 1..=8 (13's eight account colours).
    pub color: u8,
    /// `mine` | `administered` | `client`
    pub ownership: String,
    pub unified: bool,
    pub sync_enabled: bool,
    /// Hand-added aliases (Graph and IMAP).
    pub aliases: Vec<Alias>,
    /// Send-as addresses read from the provider (Gmail `sendAs`, JMAP
    /// `Identity/get`); read-only here, refreshed on sync.
    pub send_as: Vec<Alias>,
    /// Names typed in Settings for From addresses (D183). A row here wins
    /// over the provider's name, an empty one included: that address is
    /// sent without a name.
    pub from_names: Vec<Alias>,
    pub default_from: Option<String>,
    pub oauth_client: Option<String>,
    /// Privacy › "Also load for people I have written to".
    pub remote_content_sent_to: bool,
    /// The account gave Fini the calendar permission (REQ-PRV-31), so signing
    /// in again asks for it too. Google's own answer corrects it.
    pub calendar_access: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for AccountSettings {
    fn default() -> Self {
        AccountSettings {
            id: String::new(),
            kind: "gmail".into(),
            address: String::new(),
            name: String::new(),
            label: String::new(),
            color: 1,
            ownership: "mine".into(),
            unified: true,
            sync_enabled: true,
            aliases: vec![],
            send_as: vec![],
            from_names: vec![],
            default_from: None,
            oauth_client: None,
            remote_content_sent_to: false,
            calendar_access: false,
            extra: Extra::new(),
        }
    }
}

// ---------------------------------------------------------------- Inbox & Triage

/// 03's views, in 03's order. Inbox cannot be unticked.
pub const VIEWS: [(&str, &str); 10] = [
    ("inbox", "Inbox"),
    ("important", "Important"),
    ("other", "Other"),
    ("other.notifications", "Other › Notifications"),
    ("other.marketing", "Other › Marketing"),
    ("screener", "Screener"),
    ("starred", "Starred"),
    ("snoozed", "Snoozed"),
    ("muted", "Muted"),
    ("screened_out", "Screened Out"),
];

pub const UNDO_DEPTH_RANGE: (i64, i64) = (50, 500);

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Inbox {
    /// Ticked views, by id from [`VIEWS`].
    pub views: Vec<String>,
    pub launch_view: String,
    /// `archive` | `label`
    pub done_action: String,
    /// `next_older` | `next_newer` | `list`
    pub after_done: String,
    pub undo_depth: u32,
    /// 5, 8 or 10.
    pub undo_toast_secs: u32,
    /// `opened` | `after_2s` | `manual`
    pub mark_read: String,
    /// `oldest_first` | `newest_first`
    pub thread_order: String,
    pub bundle_notifications: bool,
    /// Per account id. Absent means the ownership default (D35).
    pub screener_scope: BTreeMap<String, bool>,
    /// `rules` | `rules_agents`
    pub classifier: String,
    pub possibly_critical_keywords: Vec<String>,
    pub bulk_confirm_threshold: u32,
    #[serde(flatten)]
    pub extra: Extra,
}

/// D122's shipped list, read from fini-rules so the two never differ.
pub fn default_keywords() -> Vec<String> {
    fini_rules::KeywordList::shipped().keywords().map(str::to_string).collect()
}

impl Default for Inbox {
    fn default() -> Self {
        Inbox {
            views: VIEWS.iter().map(|(k, _)| k.to_string()).collect(),
            launch_view: "inbox".into(),
            done_action: "archive".into(),
            after_done: "next_older".into(),
            undo_depth: 50,
            undo_toast_secs: 5,
            mark_read: "opened".into(),
            thread_order: "oldest_first".into(),
            bundle_notifications: true,
            screener_scope: BTreeMap::new(),
            classifier: "rules_agents".into(),
            possibly_critical_keywords: default_keywords(),
            bulk_confirm_threshold: 25,
            extra: Extra::new(),
        }
    }
}

// ---------------------------------------------------------------- Agents & MCP (M2 surface; values only)

pub const SCOPES: [&str; 9] =
    ["read:meta", "read:body", "read:headers", "read:raw", "read:rules", "write:labels", "write:triage", "write:drafts", "write:summaries"];

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct McpHttp {
    pub enabled: bool,
    pub port: Option<u16>,
}

impl Default for McpHttp {
    fn default() -> Self {
        McpHttp { enabled: false, port: None }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Mcp {
    pub enabled: bool,
    pub http: McpHttp,
    /// Clients made by a human (08). Rows are kept as written.
    pub clients: Vec<Value>,
    pub max_batch: u32,
    pub paused: bool,
    pub background_processing: bool,
    pub drafts_view: bool,
    pub audit_retention_days: u32,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Mcp {
    fn default() -> Self {
        Mcp {
            enabled: false,
            http: McpHttp::default(),
            clients: vec![],
            max_batch: 50,
            paused: false,
            background_processing: false,
            drafts_view: true,
            audit_retention_days: 90,
            extra: Extra::new(),
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Agent {
    pub enabled: bool,
    pub endpoint: String,
    pub endpoint_url: Option<String>,
    pub model: String,
    pub cloud_accounts: Vec<String>,
    pub confidence_threshold: f32,
    pub pause_on_low_power: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Agent {
    fn default() -> Self {
        Agent {
            enabled: false,
            endpoint: "ollama".into(),
            endpoint_url: None,
            model: String::new(),
            cloud_accounts: vec![],
            confidence_threshold: 0.8,
            pause_on_low_power: true,
            extra: Extra::new(),
        }
    }
}

// ---------------------------------------------------------------- Keyboard (preset and footer live on `Settings`)

pub const CHORD_TIMEOUT_RANGE: (i64, i64) = (1000, 2500);

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Keyboard {
    pub single_keys: bool,
    pub chord_timeout_ms: u32,
    pub tooltips: bool,
    pub global_compose: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Keyboard {
    fn default() -> Self {
        Keyboard { single_keys: true, chord_timeout_ms: 1500, tooltips: true, global_compose: None, extra: Extra::new() }
    }
}

// ---------------------------------------------------------------- Appearance (theme, accent, density, size, dark HTML live on `Settings`)

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceMore {
    /// `system` | `serif`
    pub reader_font: String,
    pub row_account_marker: bool,
    /// `readable` | `full`
    pub reader_width: String,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for AppearanceMore {
    fn default() -> Self {
        AppearanceMore { reader_font: "system".into(), row_account_marker: true, reader_width: "readable".into(), extra: Extra::new() }
    }
}

/// A file that was set aside. A later one can get the same name, so its time counts too.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SetAside {
    pub name: String,
    /// When it was last changed, in nanoseconds since 1970.
    pub modified: u64,
}

/// An account that was removed, until the last of it is gone from this Mac.
/// Its address is only for what the person is told, and is never logged.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Leaving {
    /// The id it had in `accounts`.
    pub id: String,
    pub address: String,
    /// A message was on its way when Fini closed, and the person has not been
    /// told yet that Fini does not know what became of it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unconfirmed: bool,
    /// The pictures of its signatures, files in `signature-images/`, until
    /// each is deleted or found in another signature (D203).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<String>,
    /// Files that were set aside and in which a part is nobody's: that part goes too
    /// (`compose::copies`). Saved before any of it is deleted, so nobody is asked twice.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<SetAside>,
}

// ---------------------------------------------------------------- Signatures & Compose

/// One From address's signature (D174): Fini's own, in Markdown (plain
/// text, bold, italic, links). A Gmail alias's row is seeded once from its
/// `sendAs` signature; after that only Settings changes it.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SignatureRow {
    /// The account the address belongs to (its settings id).
    pub account: String,
    pub address: String,
    /// The signature, sanitised HTML (D175). Its own images are
    /// `fini-sig:<file>` under `signature-images/`; a remote image becomes one
    /// once downloaded (D183).
    /// Empty adds nothing to a message.
    pub html: String,
    /// D174 builds: the signature as Markdown. Read once by
    /// [`Settings::migrated`], never written.
    #[serde(skip_serializing)]
    pub text: String,
    /// 0.1.17 and earlier: `gmail` | `fini` | `none`. Read once by
    /// [`Settings::migrated`], never written.
    #[serde(skip_serializing)]
    pub source: String,
    /// 0.1.17 and earlier: the Fini signature, Markdown. Read once, never written.
    #[serde(skip_serializing)]
    pub fini: String,
    /// 0.1.17 and earlier: the last Gmail signature (HTML). Read once, never written.
    #[serde(skip_serializing)]
    pub gmail: String,
}

pub const UNDO_SEND_CHOICES: [u32; 5] = [0, 5, 10, 20, 30];

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Compose {
    /// `markdown` | `plain`
    pub format: String,
    pub signatures: Vec<SignatureRow>,
    /// `above` | `below`
    pub signature_position: String,
    /// One of [`UNDO_SEND_CHOICES`]; 0 is Off.
    pub undo_send_secs: u32,
    /// `reply` | `reply_all`
    pub default_reply: String,
    /// `sent_to` | `default_from`
    pub reply_from: String,
    /// `whole` | `selection`
    pub quote: String,
    pub forward_attachments: bool,
    pub send_and_done: bool,
    pub spellcheck: bool,
    pub warn_missing_attachment: bool,
    pub warn_external_client: bool,
    /// 10, 25, or 0 for Never.
    pub large_file_mb: u32,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Compose {
    fn default() -> Self {
        Compose {
            format: "markdown".into(),
            signatures: vec![],
            signature_position: "above".into(),
            undo_send_secs: 10,
            default_reply: "reply".into(),
            reply_from: "sent_to".into(),
            quote: "selection".into(),
            forward_attachments: true,
            send_and_done: false,
            spellcheck: true,
            warn_missing_attachment: true,
            warn_external_client: true,
            large_file_mb: 25,
            extra: Extra::new(),
        }
    }
}

// ---------------------------------------------------------------- Notifications

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct QuietHours {
    pub enabled: bool,
    /// "22:00"
    pub from: String,
    /// "07:00"
    pub to: String,
}

impl Default for QuietHours {
    fn default() -> Self {
        QuietHours { enabled: false, from: "22:00".into(), to: "07:00".into() }
    }
}

impl QuietHours {
    fn minutes(s: &str) -> Option<u32> {
        let (h, m) = s.split_once(':')?;
        let (h, m): (u32, u32) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    }

    /// The quiet range while it is on and both times can be read.
    pub fn range(&self) -> Option<fini_triage::QuietRange> {
        let (from, to) = (Self::minutes(&self.from)?, Self::minutes(&self.to)?);
        self.enabled.then_some(fini_triage::QuietRange { from, to })
    }
}

/// Per-class popup values: `banner_sound` | `banner` | `badge` | `none`.
pub const ALERT_CHOICES: [(&str, &str); 4] = [("banner_sound", "Banner + sound"), ("banner", "Banner"), ("badge", "Badge only"), ("none", "None")];

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Notify {
    pub enabled: bool,
    pub critical: String,
    pub important: String,
    pub notifications: String,
    pub marketing: String,
    pub screener: String,
    pub possibly_critical_screener: bool,
    pub agent_draft: bool,
    pub account_health: bool,
    /// `always` | `never`. `unlocked`, offered until D189, is kept as it is
    /// stored and read as `always`.
    pub preview: String,
    pub sound: String,
    /// Per account id; absent means on.
    pub accounts: BTreeMap<String, bool>,
    pub quiet_hours: QuietHours,
    /// The OS permission prompt has been shown (it appears once, after the
    /// first account connects: D93, REQ-SET-21).
    pub permission_requested: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Notify {
    fn default() -> Self {
        Notify {
            enabled: true,
            critical: "banner_sound".into(),
            important: "banner".into(),
            notifications: "none".into(),
            marketing: "none".into(),
            screener: "badge".into(),
            possibly_critical_screener: true,
            agent_draft: true,
            account_health: true,
            preview: "always".into(),
            sound: "Glass".into(),
            accounts: BTreeMap::new(),
            quiet_hours: QuietHours::default(),
            permission_requested: false,
            extra: Extra::new(),
        }
    }
}

// ---------------------------------------------------------------- Privacy & Security

/// One Remote content exceptions row.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteException {
    /// `sender` | `domain`
    pub kind: String,
    pub value: String,
    pub account: String,
    /// ISO date the row was added.
    pub added: String,
}

/// `privacy.remote_content` as stored, with 0.1.14's values renamed (D167).
/// Any other string is kept as it is.
fn remote_content_value<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    Ok(match s.as_str() {
        "block" => "ask".into(),
        "load" => "always".into(),
        _ => s,
    })
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Privacy {
    /// `ask` | `always` | `never` (D167). 0.1.14's `block` and `load` read as
    /// `ask` and `always`.
    #[serde(deserialize_with = "remote_content_value")]
    pub remote_content: String,
    pub remote_content_exceptions: Vec<RemoteException>,
    pub block_trackers: bool,
    pub auth_warnings: bool,
    pub lookalike_warnings: bool,
    pub link_reveal: bool,
    pub link_confirm: bool,
    pub read_receipt_prompt: bool,
    /// Minutes; 0 is Never.
    pub lock_after: u32,
    pub touch_id: bool,
    pub crash_reports: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Privacy {
    fn default() -> Self {
        Privacy {
            remote_content: "ask".into(),
            remote_content_exceptions: vec![],
            block_trackers: true,
            auth_warnings: true,
            lookalike_warnings: true,
            link_reveal: true,
            link_confirm: true,
            read_receipt_prompt: false,
            lock_after: 0,
            touch_id: false,
            crash_reports: false,
            extra: Extra::new(),
        }
    }
}

// ---------------------------------------------------------------- Advanced

pub const DEBUG_REVERT_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Advanced {
    /// `error` | `warning` | `info` | `debug`
    pub log_level: String,
    /// When Debug was chosen, ms since the epoch; Debug reverts 24 h later.
    pub log_level_debug_since_ms: Option<i64>,
    pub sync_concurrency: u32,
    /// 100, 250 or 500.
    pub sync_page_size: u32,
    pub renderer: String,
    /// `system` | `none`
    pub proxy: String,
    pub mcp_inspector: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Advanced {
    fn default() -> Self {
        Advanced {
            log_level: "info".into(),
            log_level_debug_since_ms: None,
            sync_concurrency: 4,
            sync_page_size: 500,
            renderer: "default".into(),
            proxy: "system".into(),
            mcp_inspector: false,
            extra: Extra::new(),
        }
    }
}
