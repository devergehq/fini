//! HTML and SVG attachments are previewed by Fini itself, never by Quick Look
//! (REQ-ATT-36): which files those are. [`super::sheet`] shows them and
//! [`super::drawing`] draws them.

use super::drawing::Kind;
use super::risk;
use fini_store::attachments::AttachmentRecord;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    QuickLook,
    /// Fini's sanitised sheet.
    FiniSheet,
}

pub fn is_markup(r: &AttachmentRecord) -> bool {
    let ext = risk::extension(&r.filename).unwrap_or_default();
    matches!(ext.as_str(), "html" | "htm" | "xhtml" | "svg" | "svgz")
        || matches!(r.declared_type.as_str(), "text/html" | "application/xhtml+xml" | "image/svg+xml")
        || matches!(r.sniffed_type.as_deref(), Some("text/html" | "image/svg+xml"))
}

pub fn route(r: &AttachmentRecord) -> Route {
    if is_markup(r) {
        Route::FiniSheet
    } else {
        Route::QuickLook
    }
}

/// How the sheet draws a file: by its name, else by its type.
pub fn kind(r: &AttachmentRecord) -> Kind {
    let ext = risk::extension(&r.filename).unwrap_or_default();
    let svg = match ext.as_str() {
        "svg" | "svgz" => true,
        "html" | "htm" | "xhtml" => false,
        _ => r.declared_type == "image/svg+xml" || r.sniffed_type.as_deref() == Some("image/svg+xml"),
    };
    if svg {
        Kind::Svg
    } else {
        Kind::Html
    }
}
