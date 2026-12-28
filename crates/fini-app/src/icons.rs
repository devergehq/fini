//! Lucide icons (ISC; assets/icons/LICENSE), the set the design frames use.
//! Embedded, served to GPUI as `icons/<name>.svg`, drawn as a mask in the
//! element's text colour.

use gpui::{px, svg, AssetSource, Hsla, SharedString, Styled};
use std::borrow::Cow;

const ICONS: &[(&str, &[u8])] = &[
    ("alarm-clock", include_bytes!("../assets/icons/alarm-clock.svg")),
    ("apple", include_bytes!("../assets/icons/apple.svg")),
    ("at-sign", include_bytes!("../assets/icons/at-sign.svg")),
    ("bell", include_bytes!("../assets/icons/bell.svg")),
    ("bell-off", include_bytes!("../assets/icons/bell-off.svg")),
    ("bot", include_bytes!("../assets/icons/bot.svg")),
    ("building-2", include_bytes!("../assets/icons/building-2.svg")),
    ("calendar", include_bytes!("../assets/icons/calendar.svg")),
    ("calendar-check", include_bytes!("../assets/icons/calendar-check.svg")),
    ("calendar-check-2", include_bytes!("../assets/icons/calendar-check-2.svg")),
    ("calendar-plus", include_bytes!("../assets/icons/calendar-plus.svg")),
    ("calendar-search", include_bytes!("../assets/icons/calendar-search.svg")),
    ("calendar-sync", include_bytes!("../assets/icons/calendar-sync.svg")),
    ("calendar-x", include_bytes!("../assets/icons/calendar-x.svg")),
    ("check", include_bytes!("../assets/icons/check.svg")),
    ("chevron-down", include_bytes!("../assets/icons/chevron-down.svg")),
    ("arrow-left", include_bytes!("../assets/icons/arrow-left.svg")),
    ("chevron-left", include_bytes!("../assets/icons/chevron-left.svg")),
    ("chevron-right", include_bytes!("../assets/icons/chevron-right.svg")),
    ("chevron-up", include_bytes!("../assets/icons/chevron-up.svg")),
    ("chevrons-up-down", include_bytes!("../assets/icons/chevrons-up-down.svg")),
    ("circle-alert", include_bytes!("../assets/icons/circle-alert.svg")),
    ("circle-check", include_bytes!("../assets/icons/circle-check.svg")),
    ("circle-question-mark", include_bytes!("../assets/icons/circle-question-mark.svg")),
    ("circle-x", include_bytes!("../assets/icons/circle-x.svg")),
    ("clock-3", include_bytes!("../assets/icons/clock-3.svg")),
    ("clock-4", include_bytes!("../assets/icons/clock-4.svg")),
    ("command", include_bytes!("../assets/icons/command.svg")),
    ("copy", include_bytes!("../assets/icons/copy.svg")),
    ("external-link", include_bytes!("../assets/icons/external-link.svg")),
    ("file-archive", include_bytes!("../assets/icons/file-archive.svg")),
    ("file-text", include_bytes!("../assets/icons/file-text.svg")),
    ("globe", include_bytes!("../assets/icons/globe.svg")),
    ("history", include_bytes!("../assets/icons/history.svg")),
    ("image", include_bytes!("../assets/icons/image.svg")),
    ("inbox", include_bytes!("../assets/icons/inbox.svg")),
    ("info", include_bytes!("../assets/icons/info.svg")),
    ("key-round", include_bytes!("../assets/icons/key-round.svg")),
    ("keyboard", include_bytes!("../assets/icons/keyboard.svg")),
    ("layers", include_bytes!("../assets/icons/layers.svg")),
    ("layers-2", include_bytes!("../assets/icons/layers-2.svg")),
    ("list-filter", include_bytes!("../assets/icons/list-filter.svg")),
    ("loader", include_bytes!("../assets/icons/loader.svg")),
    ("lock", include_bytes!("../assets/icons/lock.svg")),
    ("mail", include_bytes!("../assets/icons/mail.svg")),
    ("map-pin", include_bytes!("../assets/icons/map-pin.svg")),
    ("megaphone", include_bytes!("../assets/icons/megaphone.svg")),
    ("message-square-reply", include_bytes!("../assets/icons/message-square-reply.svg")),
    ("palette", include_bytes!("../assets/icons/palette.svg")),
    ("paperclip", include_bytes!("../assets/icons/paperclip.svg")),
    ("pen-line", include_bytes!("../assets/icons/pen-line.svg")),
    ("reply", include_bytes!("../assets/icons/reply.svg")),
    ("scan-search", include_bytes!("../assets/icons/scan-search.svg")),
    ("search", include_bytes!("../assets/icons/search.svg")),
    ("send", include_bytes!("../assets/icons/send.svg")),
    ("server", include_bytes!("../assets/icons/server.svg")),
    ("settings", include_bytes!("../assets/icons/settings.svg")),
    ("sheet", include_bytes!("../assets/icons/sheet.svg")),
    ("shield", include_bytes!("../assets/icons/shield.svg")),
    ("shield-alert", include_bytes!("../assets/icons/shield-alert.svg")),
    ("sliders-horizontal", include_bytes!("../assets/icons/sliders-horizontal.svg")),
    ("sparkles", include_bytes!("../assets/icons/sparkles.svg")),
    ("square-pen", include_bytes!("../assets/icons/square-pen.svg")),
    ("star", include_bytes!("../assets/icons/star.svg")),
    ("triangle-alert", include_bytes!("../assets/icons/triangle-alert.svg")),
    ("user-check", include_bytes!("../assets/icons/user-check.svg")),
    ("user-round", include_bytes!("../assets/icons/user-round.svg")),
    ("users", include_bytes!("../assets/icons/users.svg")),
    ("video", include_bytes!("../assets/icons/video.svg")),
    ("wifi-off", include_bytes!("../assets/icons/wifi-off.svg")),
    ("x", include_bytes!("../assets/icons/x.svg")),
    ("zap", include_bytes!("../assets/icons/zap.svg")),
];

/// The app's asset source: the embedded icons.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let name = path.strip_prefix("icons/").and_then(|p| p.strip_suffix(".svg"));
        Ok(name.and_then(|n| ICONS.iter().find(|(k, _)| *k == n)).map(|(_, b)| Cow::Borrowed(*b)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(if path.trim_end_matches('/') == "icons" { ICONS.iter().map(|(n, _)| SharedString::from(format!("icons/{n}.svg"))).collect() } else { vec![] })
    }
}

/// Whether `name` is an embedded icon.
pub fn has(name: &str) -> bool {
    ICONS.iter().any(|(k, _)| *k == name)
}

/// A `size`-pt icon in `color`.
pub fn icon(name: &str, size: f32, color: Hsla) -> gpui::Svg {
    svg().path(SharedString::from(format!("icons/{name}.svg"))).size(px(size)).flex_none().text_color(color)
}

/// The design's typefaces (SIL OFL 1.1; assets/fonts/*-OFL.txt), D130.
const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
];

/// Register Inter and JetBrains Mono with the text system. Call once at startup.
pub fn register_fonts(cx: &gpui::App) {
    let _ = cx.text_system().add_fonts(FONTS.iter().map(|b| Cow::Borrowed(*b)).collect());
}
