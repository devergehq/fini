//! Settings (12, SET): the one settings model every control of the ten
//! panes reads and writes, persisted as `settings.json` in the store
//! directory ([`support_dir`]).
//!
//! The shell reads a few values as plain fields (`theme`, `accent`,
//! `density`, `font_size`, `dark_html`, `keyboard_preset`, `footer`); they
//! stay fields on [`Settings`] and are nested in the file under 12's keys
//! (`appearance.density`, `keyboard.preset`, `view.footer`, …). Everything
//! else lives in one section struct per pane ([`model`]).
//!
//! - [`schema`]: the eleven panes and every control, with its key (search, Restore Defaults).
//! - [`store`]: the file: instant save, live reload, the invalid-file banner.
//! - [`accounts`]: the Accounts pane over `fini_provider::accounts::AccountRegistry`.
//! - [`apply`]: what other crates read from settings (triage, notifications, remote content).
//! - [`keys`]: the Keyboard pane's recorder and `keymap.json` overrides.
//! - [`rules`]: the Rules editor's Preview over `fini_rules::Pipeline::dry_run`.

pub mod accounts;
pub mod apply;
pub mod keys;
pub mod model;
mod rescue;
pub mod rules;
pub mod schema;
pub mod store;
pub mod unread;

use crate::keymap::Preset;
use crate::theme::{dark_html::DarkHtmlSetting, AccentChoice, Density, ThemeMode};
use model::*;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// `~/Library/Application Support/Fini` (macOS) or `%APPDATA%\Fini`.
/// `FINI_SUPPORT_DIR` overrides it, and holds the cache and the logs too
/// ([`fini_platform::dirs`]).
pub fn support_dir() -> PathBuf {
    fini_platform::dirs::current().map_or_else(|| "./Library/Application Support/Fini".into(), |d| d.support)
}

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    // Read by the shell as fields.
    /// `appearance.theme`
    pub theme: ThemeMode,
    /// `appearance.accent`
    pub accent: AccentChoice,
    /// `appearance.density`
    pub density: Density,
    /// `appearance.font_size`
    pub font_size: f32,
    /// `appearance.dark_html`
    pub dark_html: DarkHtmlSetting,
    /// `keyboard.preset`: "fini" or "superhuman".
    pub keyboard_preset: String,
    /// `view.footer`
    pub footer: bool,

    // One section per pane.
    pub general: General,
    /// `accounts[]`, in account position order.
    pub accounts: Vec<AccountSettings>,
    pub inbox: Inbox,
    pub mcp: Mcp,
    pub agent: Agent,
    pub keyboard: Keyboard,
    pub appearance: AppearanceMore,
    pub compose: Compose,
    pub calendar: Calendar,
    pub notify: Notify,
    pub privacy: Privacy,
    pub advanced: Advanced,
    /// Accounts whose removal is not finished (REQ-SEC-29, D201). An account
    /// comes here in the same write that takes it out of `accounts`.
    pub removing: Vec<Leaving>,
    /// Top-level keys this version does not know; preserved, ignored.
    pub extra: Extra,
    /// Not in the file: there is one, and it can't be opened (D257). Until it can, an
    /// account that is not here is not gone: nothing of it is sent, changed or cleaned up.
    pub unopened: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: ThemeMode::System,
            accent: AccentChoice::default(),
            density: Density::Comfortable,
            font_size: 13.0,
            dark_html: DarkHtmlSetting::Adapt,
            keyboard_preset: "fini".into(),
            footer: true,
            general: General::default(),
            accounts: vec![],
            inbox: Inbox::default(),
            mcp: Mcp::default(),
            agent: Agent::default(),
            keyboard: Keyboard::default(),
            appearance: AppearanceMore::default(),
            compose: Compose::default(),
            calendar: Calendar::default(),
            notify: Notify::default(),
            privacy: Privacy::default(),
            advanced: Advanced::default(),
            removing: vec![],
            extra: Extra::new(),
            unopened: false,
        }
    }
}

/// What is in the place of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    /// No file, or an empty one.
    Nothing,
    Whole,
    /// It has its second name.
    Damaged,
}

impl Settings {
    pub fn preset(&self) -> Preset {
        if self.keyboard_preset == "superhuman" { Preset::Superhuman } else { Preset::Fini }
    }

    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join("settings.json")
    }

    /// Settings from `dir`: of a damaged file what can be read (D257), and the defaults
    /// for the rest, or for all of it when the file is missing or can't be opened.
    pub fn load(dir: &Path) -> Settings {
        let bytes = match std::fs::read(Self::path_in(dir)) {
            Ok(b) => b,
            Err(e) => return Settings { unopened: e.kind() != std::io::ErrorKind::NotFound, ..Settings::default() },
        };
        Self::parse_bytes(&bytes).unwrap_or_else(|| rescue::settings(&bytes))
    }

    fn parse_bytes(b: &[u8]) -> Option<Settings> {
        std::str::from_utf8(b).ok().and_then(|s| Settings::parse(s).ok())
    }

    /// Before the file in `dir` is written over: one that can't be read as a whole gets a
    /// second name first. An error, and nothing is written: it can't be opened, and may
    /// well be whole, or it can't be set aside.
    fn keep_damaged(path: &Path) -> std::io::Result<Found> {
        match std::fs::read(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Found::Nothing),
            Err(e) => Err(e),
            Ok(b) if b.is_empty() => Ok(Found::Nothing),
            Ok(b) if Self::parse_bytes(&b).is_some() => Ok(Found::Whole),
            Ok(_) => {
                tracing::warn!("settings: the file could not be read as a whole; it is set aside");
                crate::compose::kept::link_aside(path).map(|()| Found::Damaged)
            }
        }
    }

    pub fn parse(src: &str) -> Result<Settings, serde_json::Error> {
        serde_json::from_str::<Settings>(src).map(Settings::migrated)
    }

    /// Signature rows saved by 0.1.17 or earlier become Fini's own (D174):
    /// a `fini` source keeps its text, a `gmail` source converts its last
    /// Gmail signature to Markdown, `none` is empty. Runs once per row.
    /// Move signature rows saved by earlier builds to D175's HTML, once:
    /// D174's Markdown and 0.1.17's Fini Markdown become HTML through the
    /// composer's Markdown; 0.1.17's Gmail signature is kept as Gmail held
    /// it (sanitised), logo URL included. The old fields are never written.
    pub fn migrated(mut self) -> Settings {
        use crate::compose::signature::{markdown_html, sanitize};
        // An account that is here is not being removed, whatever a mark says.
        let accounts = &self.accounts;
        self.removing.retain(|r| !accounts.iter().any(|a| a.id == r.id));
        for r in &mut self.compose.signatures {
            let legacy = !r.text.is_empty() || !r.source.is_empty() || !r.fini.is_empty() || !r.gmail.is_empty();
            if !legacy {
                continue;
            }
            if r.html.is_empty() {
                r.html = if !r.text.trim().is_empty() {
                    sanitize(&markdown_html(&r.text))
                } else {
                    match r.source.as_str() {
                        "fini" if !r.fini.trim().is_empty() => sanitize(&markdown_html(&r.fini)),
                        "fini" | "none" => String::new(),
                        _ => sanitize(&r.gmail),
                    }
                };
            }
            r.text.clear();
            r.source.clear();
            r.fini.clear();
            r.gmail.clear();
        }
        self
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("settings serialise")
    }

    /// Write `settings.json` atomically (a reader never sees half a file, and nor does the
    /// next start after a power cut). A damaged file there is set aside first (D257).
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        Self::keep_damaged(&Self::path_in(dir))?;
        self.replace(dir)
    }

    /// [`Settings::save`] over a file that is known to be whole.
    fn replace(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let path = Self::path_in(dir);
        let tmp = dir.join(".settings.json.tmp");
        crate::compose::kept::write_private(&tmp, self.to_json().as_bytes())?;
        std::fs::rename(tmp, path)
    }

    /// The settings as their JSON tree.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("settings serialise")
    }

    /// The value at a dotted key (`inbox.undo_depth`), if any.
    pub fn get(&self, key: &str) -> Option<Value> {
        let v = self.to_value();
        let mut cur = &v;
        for part in key.split('.') {
            cur = cur.get(part)?;
        }
        Some(cur.clone())
    }

    /// Set the value at a dotted key. The result must still be valid
    /// settings; otherwise nothing changes and the error is returned.
    pub fn set(&mut self, key: &str, value: Value) -> Result<(), String> {
        let mut tree = self.to_value();
        let mut cur = &mut tree;
        let parts: Vec<&str> = key.split('.').collect();
        for (i, part) in parts.iter().enumerate() {
            let obj = cur.as_object_mut().ok_or_else(|| format!("{key}: not an object at {part}"))?;
            if i + 1 == parts.len() {
                obj.insert(part.to_string(), value);
                break;
            }
            cur = obj.entry(part.to_string()).or_insert_with(|| Value::Object(Default::default()));
        }
        let next: Settings = serde_json::from_value(tree).map_err(|e| format!("{key}: {e}"))?;
        *self = Settings { unopened: self.unopened, ..next.normalised() };
        Ok(())
    }

    /// Rules that tie controls together, applied after every change.
    pub fn normalised(self) -> Settings {
        let mut self_ = self.migrated();
        self_.normalise_rest();
        self_
    }

    fn normalise_rest(&mut self) {
        // Undo history and toast never go below 03's minimums.
        self.inbox.undo_depth = self.inbox.undo_depth.clamp(UNDO_DEPTH_RANGE.0 as u32, UNDO_DEPTH_RANGE.1 as u32);
        self.inbox.undo_toast_secs = self.inbox.undo_toast_secs.max(5);
        // Inbox can never be unticked.
        if !self.inbox.views.iter().any(|v| v == "inbox") {
            self.inbox.views.insert(0, "inbox".into());
        }
        // The menu bar extra is off while Keep running is off (12 General).
        if !self.general.keep_running {
            self.general.menu_bar_extra = false;
        }
        // Tracking pixels are blocked in every remote-content mode (D167).
        self.privacy.block_trackers = true;
        // 08's hard ceiling for a tool call.
        self.mcp.max_batch = self.mcp.max_batch.clamp(1, 100);
        self.keyboard.chord_timeout_ms = self.keyboard.chord_timeout_ms.clamp(CHORD_TIMEOUT_RANGE.0 as u32, CHORD_TIMEOUT_RANGE.1 as u32);
        let (lo, hi) = crate::theme::FONT_SIZE_RANGE;
        self.font_size = self.font_size.clamp(lo, hi);
        if !UNDO_SEND_CHOICES.contains(&self.compose.undo_send_secs) {
            self.compose.undo_send_secs = 10;
        }
        // Debug carries the time it was chosen, so it can revert in 24 h.
        if self.advanced.log_level != "debug" {
            self.advanced.log_level_debug_since_ms = None;
        }
    }

    /// Debug logging reverts to Info 24 hours after it was chosen (REQ-SET-18).
    /// Returns true when it reverted.
    pub fn tick(&mut self, now_ms: i64) -> bool {
        if self.advanced.log_level != "debug" {
            return false;
        }
        match self.advanced.log_level_debug_since_ms {
            None => {
                self.advanced.log_level_debug_since_ms = Some(now_ms);
                false
            }
            Some(t) if now_ms - t >= DEBUG_REVERT_MS => {
                self.advanced.log_level = "info".into();
                self.advanced.log_level_debug_since_ms = None;
                true
            }
            Some(_) => false,
        }
    }
}

/// The text of a file. In place of a broken byte it has a character that no JSON string
/// may hold, so that the line counts as damaged.
fn text_of(b: Vec<u8>) -> String {
    String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).replace('\u{fffd}', "\0"))
}

// ---------------------------------------------------------------- the file's shape

fn theme_str(t: ThemeMode) -> &'static str {
    match t {
        ThemeMode::System => "system",
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
    }
}

fn theme_parse(s: &str) -> Option<ThemeMode> {
    Some(match s {
        "system" => ThemeMode::System,
        "light" => ThemeMode::Light,
        "dark" => ThemeMode::Dark,
        _ => return None,
    })
}

pub fn density_str(d: Density) -> &'static str {
    match d {
        Density::Compact => "compact",
        Density::Comfortable => "comfortable",
        Density::Roomy => "roomy",
    }
}

fn density_parse(s: &str) -> Option<Density> {
    Density::ALL.into_iter().find(|d| density_str(*d) == s)
}

fn dark_html_str(d: DarkHtmlSetting) -> &'static str {
    match d {
        DarkHtmlSetting::Adapt => "adapt",
        DarkHtmlSetting::OriginalOnCard => "original_on_card",
        DarkHtmlSetting::AlwaysOriginal => "always_original",
    }
}

fn dark_html_parse(s: &str) -> Option<DarkHtmlSetting> {
    [DarkHtmlSetting::Adapt, DarkHtmlSetting::OriginalOnCard, DarkHtmlSetting::AlwaysOriginal].into_iter().find(|d| dark_html_str(*d) == s)
}

/// Accent in the file: the set's name ("Fini Blue") or `follow_system`.
fn accent_str(a: &AccentChoice) -> String {
    match a {
        AccentChoice::Set(n) => n.clone(),
        AccentChoice::FollowSystem => "follow_system".into(),
    }
}

fn accent_parse(s: &str) -> Option<AccentChoice> {
    if s == "follow_system" {
        return Some(AccentChoice::FollowSystem);
    }
    crate::theme::accent_set(s).map(|_| AccentChoice::Set(s.into()))
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct AppearanceFile {
    theme: String,
    accent: String,
    density: String,
    font_size: f32,
    dark_html: String,
    #[serde(flatten)]
    more: AppearanceMore,
}

impl Default for AppearanceFile {
    fn default() -> Self {
        AppearanceFile::from(&Settings::default())
    }
}

impl From<&Settings> for AppearanceFile {
    fn from(s: &Settings) -> Self {
        AppearanceFile {
            theme: theme_str(s.theme).into(),
            accent: accent_str(&s.accent),
            density: density_str(s.density).into(),
            font_size: s.font_size,
            dark_html: dark_html_str(s.dark_html).into(),
            more: s.appearance.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct KeyboardFile {
    preset: String,
    #[serde(flatten)]
    rest: Keyboard,
}

impl Default for KeyboardFile {
    fn default() -> Self {
        KeyboardFile { preset: "fini".into(), rest: Keyboard::default() }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct ViewFile {
    footer: bool,
    #[serde(flatten)]
    extra: Extra,
}

impl Default for ViewFile {
    fn default() -> Self {
        ViewFile { footer: true, extra: Extra::new() }
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SettingsFile {
    general: General,
    accounts: Vec<AccountSettings>,
    inbox: Inbox,
    mcp: Mcp,
    agent: Agent,
    keyboard: KeyboardFile,
    view: ViewFile,
    appearance: AppearanceFile,
    compose: Compose,
    calendar: Calendar,
    notify: Notify,
    privacy: Privacy,
    advanced: Advanced,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    removing: Vec<Leaving>,
    #[serde(flatten)]
    extra: Extra,
}

impl Serialize for Settings {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        let f = SettingsFile {
            general: self.general.clone(),
            accounts: self.accounts.clone(),
            inbox: self.inbox.clone(),
            mcp: self.mcp.clone(),
            agent: self.agent.clone(),
            keyboard: KeyboardFile { preset: self.keyboard_preset.clone(), rest: self.keyboard.clone() },
            view: ViewFile { footer: self.footer, extra: Extra::new() },
            appearance: AppearanceFile::from(self),
            compose: self.compose.clone(),
            calendar: self.calendar.clone(),
            notify: self.notify.clone(),
            privacy: self.privacy.clone(),
            advanced: self.advanced.clone(),
            removing: self.removing.clone(),
            extra: self.extra.clone(),
        };
        f.serialize(ser)
    }
}

impl<'de> Deserialize<'de> for Settings {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let f = SettingsFile::deserialize(de)?;
        let a = &f.appearance;
        let bad = |k: &str, v: &str| D::Error::custom(format!("appearance.{k}: unknown value \"{v}\""));
        let s = Settings {
            theme: theme_parse(&a.theme).ok_or_else(|| bad("theme", &a.theme))?,
            accent: accent_parse(&a.accent).ok_or_else(|| bad("accent", &a.accent))?,
            density: density_parse(&a.density).ok_or_else(|| bad("density", &a.density))?,
            font_size: a.font_size,
            dark_html: dark_html_parse(&a.dark_html).ok_or_else(|| bad("dark_html", &a.dark_html))?,
            keyboard_preset: match f.keyboard.preset.as_str() {
                "fini" | "superhuman" => f.keyboard.preset.clone(),
                other => return Err(D::Error::custom(format!("keyboard.preset: unknown value \"{other}\""))),
            },
            footer: f.view.footer,
            general: f.general,
            accounts: f.accounts,
            inbox: f.inbox,
            mcp: f.mcp,
            agent: f.agent,
            keyboard: f.keyboard.rest,
            appearance: f.appearance.more,
            compose: f.compose,
            calendar: f.calendar,
            notify: f.notify,
            privacy: f.privacy,
            advanced: f.advanced,
            removing: f.removing,
            extra: f.extra,
            unopened: false,
        };
        Ok(s)
    }
}

/// The settings area (SET). The Settings window is a separate GPUI window
/// (`views::settings`); in a mail window the area contributes the Rules
/// Preview command only through the window itself.
#[derive(Default)]
pub struct SettingsArea {}

impl crate::areas::Area for SettingsArea {
    fn name(&self) -> &'static str {
        "settings"
    }
}
