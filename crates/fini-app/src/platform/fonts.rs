//! The fonts that mail is drawn with (REQ-RDR-40).

/// Read the system's fonts beside the window, and again whenever macOS says
/// that they changed.
pub fn install() {
    fini_render::fonts::prepare();
    fini_platform::fonts::on_change(fini_render::fonts::changed);
}
