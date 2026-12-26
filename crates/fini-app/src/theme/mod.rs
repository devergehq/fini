//! Appearance (13, APP): the `Theme` every view reads. No view holds a colour,
//! font, size, spacing or radius of its own; they all come from here.

pub mod color;
pub mod dark_html;
pub mod tokens;

use color::Rgba;
use tokens::{AccentSet, ACCENT_SETS, ACCOUNT_COLORS, PAPER_CARD, SCRIM_DARK, SCRIM_LIGHT, STATIC_TOKENS};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Appearance {
    #[default]
    Light,
    Dark,
}

/// Settings › Appearance › Theme.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    /// The effective appearance given the system's (REQ-APP-02/03).
    pub fn resolve(self, system: Appearance) -> Appearance {
        match self {
            ThemeMode::System => system,
            ThemeMode::Light => Appearance::Light,
            ThemeMode::Dark => Appearance::Dark,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum Density {
    Compact,
    #[default]
    Comfortable,
    Roomy,
}

impl Density {
    pub const ALL: [Density; 3] = [Density::Compact, Density::Comfortable, Density::Roomy];
    pub fn title(self) -> &'static str {
        match self {
            Density::Compact => "Compact",
            Density::Comfortable => "Comfortable",
            Density::Roomy => "Roomy",
        }
    }
}

/// The nine macOS accent values (13 "Follow system accent").
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SystemAccent {
    Multicolor,
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Graphite,
}

impl SystemAccent {
    pub const ALL: [SystemAccent; 9] = [
        SystemAccent::Multicolor,
        SystemAccent::Blue,
        SystemAccent::Purple,
        SystemAccent::Pink,
        SystemAccent::Red,
        SystemAccent::Orange,
        SystemAccent::Yellow,
        SystemAccent::Green,
        SystemAccent::Graphite,
    ];

    /// The fixed mapping table; never a colour-distance guess.
    pub fn fini_set(self) -> &'static str {
        match self {
            SystemAccent::Multicolor | SystemAccent::Blue => "Fini Blue",
            SystemAccent::Purple => "Purple",
            SystemAccent::Pink | SystemAccent::Red => "Pink",
            SystemAccent::Orange | SystemAccent::Yellow | SystemAccent::Graphite => "Graphite",
            SystemAccent::Green => "Green",
        }
    }

    /// `AppleAccentColor` user-default values (absent = Multicolor).
    pub fn from_apple_value(v: Option<i64>) -> SystemAccent {
        match v {
            None => SystemAccent::Multicolor,
            Some(-1) => SystemAccent::Graphite,
            Some(0) => SystemAccent::Red,
            Some(1) => SystemAccent::Orange,
            Some(2) => SystemAccent::Yellow,
            Some(3) => SystemAccent::Green,
            Some(4) => SystemAccent::Blue,
            Some(5) => SystemAccent::Purple,
            Some(6) => SystemAccent::Pink,
            Some(_) => SystemAccent::Multicolor,
        }
    }
}

/// Settings › Appearance › Accent.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum AccentChoice {
    Set(String),
    FollowSystem,
}

impl Default for AccentChoice {
    fn default() -> Self {
        AccentChoice::Set("Fini Blue".into())
    }
}

impl AccentChoice {
    pub fn resolve(&self, system: SystemAccent) -> &'static AccentSet {
        let name = match self {
            AccentChoice::Set(n) => n.as_str(),
            AccentChoice::FollowSystem => system.fini_set(),
        };
        accent_set(name).unwrap_or(&ACCENT_SETS[0])
    }
}

pub fn accent_set(name: &str) -> Option<&'static AccentSet> {
    ACCENT_SETS.iter().find(|s| s.name == name)
}

/// The five things the accent may mark (REQ-APP-06). Accent colours are only
/// reachable through this enum; `Theme::color` does not serve them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AccentRole {
    Selection,
    /// Selected text in a message body: the fill, see-through, laid over the
    /// drawn email (D184).
    SelectedText,
    UnreadDot,
    /// An unread row's background: a faint wash of the accent over the
    /// window, lighter than the selected row (D170).
    UnreadRow,
    Link,
    DefaultButton,
    FocusRing,
}

/// Density metrics in points at the current text size (13 "Density modes").
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Metrics {
    pub list_row_height: f32,
    pub list_row_padding_x: f32,
    /// Above the sender and below the last line (Compact 8, Comfortable 10, Roomy 12).
    pub list_row_padding_y: f32,
    /// Sender line → subject.
    pub list_line_gap: f32,
    /// Subject → snippet: a little more than the line gap, so the preview reads as a
    /// separate, quieter block (Patrick, 0.1.11).
    pub list_snippet_gap: f32,
    pub sidebar_row_height: f32,
    pub toolbar_height: f32,
    pub footer_height: f32,
    pub reader_padding_x: f32,
    pub snippet_lines: u8,
}

/// A typography token: family, size and line height in points, weight.
#[derive(Clone, PartialEq, Debug)]
pub struct TypeToken {
    pub family: &'static str,
    pub fallback: Option<&'static str>,
    pub size: f32,
    pub line: f32,
    pub weight: u16,
}

pub const TOOLBAR_HEIGHT: f32 = 44.0;
pub const BASE_FONT_SIZE: f32 = 13.0;
pub const FONT_SIZE_RANGE: (f32, f32) = (11.0, 18.0);
pub const SPACING: [f32; 8] = [2.0, 4.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0];
pub const RADIUS_CHIP: f32 = 4.0;
pub const RADIUS_INPUT: f32 = 6.0;
pub const RADIUS_POPOVER: f32 = 10.0;
pub const RADIUS_CARD: f32 = 12.0;
pub const ROW_REMOVAL_MS: u64 = 120;
pub const PALETTE_OPEN_MS: u64 = 90;
pub const ZOOM_MIN: f32 = 0.5;
pub const ZOOM_MAX: f32 = 3.0;
pub const ZOOM_STEP: f32 = 0.1;

/// Everything a view needs to draw.
#[derive(Clone, Debug)]
pub struct Theme {
    pub appearance: Appearance,
    pub accent: &'static AccentSet,
    pub density: Density,
    pub font_size: f32,
    pub high_contrast: bool,
    pub reduce_motion: bool,
    pub windows: bool,
}

/// The light paper a signature designed in colours sits on in dark mode
/// (D175, as the reader's paper card, REQ-RDR-13), with Gmail's default
/// signature text and link colours: background, text, link.
pub const SIGNATURE_PAPER: (&str, &str, &str) = ("#ffffff", "#222222", "#1155cc");

impl Default for Theme {
    fn default() -> Self {
        Theme {
            appearance: Appearance::Light,
            accent: &ACCENT_SETS[0],
            density: Density::Comfortable,
            font_size: BASE_FONT_SIZE,
            high_contrast: false,
            reduce_motion: false,
            windows: cfg!(target_os = "windows"),
        }
    }
}

impl Theme {
    pub fn dark(&self) -> bool {
        self.appearance == Appearance::Dark
    }

    fn pick(&self, light: Rgba, dark: Rgba) -> Rgba {
        if self.dark() { dark } else { light }
    }

    /// A non-accent colour token by name. With Increase Contrast on, borders
    /// and tertiary text become `text.secondary` (REQ-APP-15).
    pub fn color(&self, name: &str) -> Option<Rgba> {
        let name = if self.high_contrast {
            match name {
                "border.subtle" | "border.strong" | "text.tertiary" => "text.secondary",
                n => n,
            }
        } else {
            name
        };
        if name == "bg.overlay.scrim" {
            return Some(self.pick(SCRIM_LIGHT, SCRIM_DARK));
        }
        STATIC_TOKENS.iter().find(|t| t.name == name).map(|t| self.pick(t.light, t.dark))
    }

    /// Like [`Theme::color`] but for tokens that must exist.
    pub fn c(&self, name: &str) -> Rgba {
        self.color(name).unwrap_or_else(|| panic!("unknown colour token {name}"))
    }

    pub fn hsla(&self, name: &str) -> gpui::Hsla {
        to_hsla(self.c(name))
    }

    /// The accent, only for its roles.
    pub fn accent(&self, role: AccentRole) -> Rgba {
        let s = self.accent;
        match (role, self.dark()) {
            // 5 % of the fill over the light window, 10 % over the dark one:
            // visible on a row, and well short of the selected fill.
            (AccentRole::UnreadRow, false) => s.light_fill.with_alpha(13).over(self.c("bg.window")),
            (AccentRole::UnreadRow, true) => s.dark_fill.with_alpha(26).over(self.c("bg.window")),
            (AccentRole::Selection, false) => s.light_selected,
            (AccentRole::Selection, true) => s.dark_selected,
            (AccentRole::SelectedText, false) => s.light_fill.with_alpha(77),
            (AccentRole::SelectedText, true) => s.dark_fill.with_alpha(102),
            (AccentRole::DefaultButton, false) => s.light_fill,
            (AccentRole::DefaultButton, true) => s.dark_fill,
            (_, false) => s.light_fill,
            (_, true) => s.dark_text,
        }
    }

    /// The reader stylesheet's colours (REQ-RDR-34, D166): `text.primary`
    /// and the link accent, for the light and the dark scheme alike, because
    /// a message renders in the scheme its dark-mode case picks, not always
    /// the app's (designed mail sits on a light card in dark mode).
    pub fn reader_ink(&self) -> fini_render::render::ReaderInk {
        let light = Theme { appearance: Appearance::Light, ..self.clone() };
        let dark = Theme { appearance: Appearance::Dark, ..self.clone() };
        let hex = |c: Rgba| c.to_hex().to_lowercase();
        fini_render::render::ReaderInk {
            text_light: hex(light.c("text.primary")),
            text_dark: hex(dark.c("text.primary")),
            link_light: hex(light.accent(AccentRole::Link)),
            link_dark: hex(dark.accent(AccentRole::Link)),
        }
    }

    pub fn accent_hsla(&self, role: AccentRole) -> gpui::Hsla {
        to_hsla(self.accent(role))
    }

    /// Any token including the accent ones (used by the contrast tests).
    pub fn any(&self, name: &str) -> Option<Rgba> {
        match name {
            "bg.row.selected" => Some(self.accent(AccentRole::Selection)),
            "accent.fill" => Some(self.accent(AccentRole::DefaultButton)),
            "accent.text" => Some(self.accent(AccentRole::Link)),
            "focus.ring" => Some(self.accent(AccentRole::FocusRing)),
            "unread.dot" => Some(self.accent(AccentRole::UnreadDot)),
            "bg.row.unread" => Some(self.accent(AccentRole::UnreadRow)),
            n => self.color(n),
        }
    }

    /// The selected-row background: focused or inactive (REQ-WIN-21).
    pub fn row_selected(&self, focused: bool) -> gpui::Hsla {
        if focused { self.accent_hsla(AccentRole::Selection) } else { self.hsla("bg.row.selected.inactive") }
    }

    /// The selected (or hovered) row of a list on a raised sheet: the command
    /// palette, search suggestions, compose's pickers. In dark, `bg.row.hover`
    /// is all but `bg.raised` itself (1.01:1), so the command-palette frame
    /// fills the row with the dark value of `border.subtle`. Taken from the
    /// table, not through [`Theme::color`]: Increase Contrast turns borders
    /// into a text colour, which no text can be read on.
    pub fn sheet_row_lit(&self) -> Rgba {
        let token = |name: &str| STATIC_TOKENS.iter().find(|t| t.name == name).expect("a static token");
        self.pick(token("bg.row.hover").light, token("border.subtle").dark)
    }

    /// Account colour by palette index, in this theme.
    pub fn account_color(&self, index: usize) -> Rgba {
        let c = &ACCOUNT_COLORS[index % ACCOUNT_COLORS.len()];
        self.pick(c.light, c.dark)
    }

    pub fn paper_card(&self) -> Rgba {
        PAPER_CARD
    }

    /// The text-size factor `f = font_size / 13`.
    pub fn scale(&self) -> f32 {
        self.font_size.clamp(FONT_SIZE_RANGE.0, FONT_SIZE_RANGE.1) / BASE_FONT_SIZE
    }

    fn sc(&self, v: f32) -> f32 {
        (v * self.scale()).round()
    }

    pub fn metrics(&self) -> Metrics {
        let (row, pad, pad_y, side, foot, reader, snippet) = match self.density {
            Density::Compact => (32.0, 12.0, 8.0, 24.0, 24.0, 24.0, 0),
            Density::Comfortable => (79.0, 16.0, 10.0, 28.0, 37.0, 40.0, 1),
            Density::Roomy => (98.0, 20.0, 12.0, 32.0, 37.0, 48.0, 2),
        };
        Metrics {
            list_row_height: self.sc(row),
            list_row_padding_x: self.sc(pad),
            list_row_padding_y: self.sc(pad_y),
            list_line_gap: self.sc(4.0),
            list_snippet_gap: self.sc(6.0),
            sidebar_row_height: self.sc(side),
            toolbar_height: TOOLBAR_HEIGHT,
            footer_height: self.sc(foot),
            reader_padding_x: self.sc(reader),
            snippet_lines: snippet,
        }
    }

    fn ui_family(&self) -> &'static str {
        // The design frames' typeface on every platform (D130).
        "Inter"
    }

    fn type_token(&self, size: f32, line: f32, weight: u16) -> TypeToken {
        TypeToken { family: self.ui_family(), fallback: None, size: self.sc(size), line: self.sc(line), weight }
    }

    /// Typography tokens by name (13 "Typography").
    pub fn font(&self, name: &str) -> TypeToken {
        match name {
            "font.ui" => self.type_token(13.0, 18.0, 400),
            "font.ui.emphasis" => self.type_token(13.0, 18.0, 600),
            // The row's lead line: 14 / 18 where the row has a subject under it,
            // 13 / 16 in Compact's one-line row. Read 400, unread 700 (D170).
            "font.list.sender" | "font.list.sender.unread" => {
                let (size, line) = if self.density == Density::Compact { (13.0, 16.0) } else { (14.0, 18.0) };
                self.type_token(size, line, if name.ends_with(".unread") { 700 } else { 400 })
            }
            "font.list.subject" => self.type_token(13.0, 16.0, 400),
            "font.list.subject.unread" => self.type_token(13.0, 16.0, 600),
            "font.list.snippet" => self.type_token(12.0, 15.0, 400),
            "font.list.meta" => self.type_token(11.0, 14.0, 400),
            "font.footer" => self.type_token(11.0, 14.0, 400),
            "font.reader.subject" => self.type_token(22.0, 27.0, 600),
            "font.reader.body" => {
                // Rounded to 0.1 pt: 14 × 16/13 = 17.2 (REQ-APP-11 "about 17").
                let f = self.scale();
                TypeToken { family: self.ui_family(), fallback: None, size: (140.0 * f).round() / 10.0, line: (22.0 * f).round(), weight: 400 }
            }
            "font.mono" => {
                let (fam, fb) = ("JetBrains Mono", if self.windows { "Consolas" } else { "Menlo" });
                TypeToken { family: fam, fallback: Some(fb), size: self.sc(12.0), line: self.sc(18.0), weight: 400 }
            }
            other => panic!("unknown font token {other}"),
        }
    }

    /// Row-removal animation: 120 ms, 0 with Reduce Motion (REQ-APP-14).
    pub fn row_removal_ms(&self) -> u64 {
        if self.reduce_motion { 0 } else { ROW_REMOVAL_MS }
    }

    pub fn palette_open_ms(&self) -> u64 {
        if self.reduce_motion { 0 } else { PALETTE_OPEN_MS }
    }
}

/// Convert to GPUI's colour type.
pub fn to_hsla(c: Rgba) -> gpui::Hsla {
    gpui::Rgba { r: c.r as f32 / 255.0, g: c.g as f32 / 255.0, b: c.b as f32 / 255.0, a: c.a as f32 / 255.0 }.into()
}

/// Reader and compose zoom (REQ-APP-18): 50 %–300 % in 10 % steps.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Zoom(pub u16); // percent

impl Default for Zoom {
    fn default() -> Self {
        Zoom(100)
    }
}

impl Zoom {
    pub fn bigger(self) -> Zoom {
        Zoom((self.0 + 10).min(300))
    }
    pub fn smaller(self) -> Zoom {
        Zoom(self.0.saturating_sub(10).max(50))
    }
    pub fn reset(self) -> Zoom {
        Zoom(100)
    }
    pub fn factor(self) -> f32 {
        self.0 as f32 / 100.0
    }
    /// The reader body size under this zoom.
    pub fn reader_body(self, theme: &Theme) -> f32 {
        ((theme.font("font.reader.body").size * self.factor()) * 10.0).round() / 10.0
    }
}
