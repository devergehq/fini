//! fini-render: the HTML sanitising and rendering pipeline, remote-content
//! blocking and dark-mode adaptation (04-reading-rendering; S1 spike in
//! docs/spikes/html-rendering.md).

pub mod css;
pub mod resources;
pub mod sanitize;
pub mod fetch;
pub mod fonts;
pub mod find;
pub mod nesting;
pub mod net;
pub mod pictures;
pub mod remote;
pub mod render;
pub mod select;
pub mod darkmode;
pub mod links;
pub mod reader;
pub mod form;
pub mod simplified;
pub mod export;
pub mod quarantine;
pub mod rawcache;
pub mod readstate;
pub mod thread;

/// The primary HTML renderers 04 allows (REQ-RDR-05's decision rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renderer {
    /// Blitz layout painted to a bitmap inside GPUI.
    Blitz,
    /// One pooled `WKWebView` per expanded card (REQ-RDR-30, REQ-RDR-31 apply only to this).
    WebView,
    /// Option C: the simplified document (`simplified.rs`).
    Simplified,
}

/// The renderer chosen by the S1 spike (docs/spikes/html-rendering.md; provisional, D121).
/// Changing this to `WebView` makes REQ-RDR-30 and REQ-RDR-31 apply, and their
/// condition test fails until a WebView implementation and its own tests exist.
pub const SELECTED_RENDERER: Renderer = Renderer::Blitz;
