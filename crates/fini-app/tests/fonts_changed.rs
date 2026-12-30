//! macOS says that the fonts changed, and Fini reads them again beside the
//! window (REQ-RDR-40). A program of its own: the news comes on the main
//! thread's run loop.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use fini_platform::fonts::testing::{self, For};
    use fini_render::fonts::readers;
    use fini_render::render::{BlitzEngine, HtmlEngine, RenderRequest, Scheme};
    use std::time::{Duration, Instant};

    let until = |ok: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(20);
        while !ok() && Instant::now() < end {
            testing::listen(Duration::from_millis(20));
        }
        ok()
    };
    let quiet = || (0..25).for_each(|_| testing::listen(Duration::from_millis(20)));
    let mut passed = 0;
    let mut check = |name: &str, ok: bool, why: &str| {
        println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
        assert!(ok, "{why}");
        passed += 1;
    };
    let draw = |family: &str| {
        let req = RenderRequest {
            html: format!("<p style=\"font-family:{family}\">Hello there</p>"),
            width: 400,
            scale: 1.0,
            scheme: Scheme::Light,
            theme_css: None,
            reader_css: None,
            net: Default::default(),
        };
        let mut b = BlitzEngine.render(req, Duration::from_secs(60)).expect("rendered");
        let h = b.height();
        b.paint(0.0, h).unwrap().rgba
    };

    fini_app::platform::fonts::install();
    let read = until(&|| readers().len() == 1);
    quiet();
    check("rdr_40_the_fonts_are_read_once_at_the_start", read && readers().len() == 1, &format!("{:?}", readers()));

    // A font of this Mac's under a name of its own.
    let mut font = std::fs::read("/System/Library/Fonts/Supplemental/Impact.ttf").unwrap();
    let wide = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(b"Impact".to_vec(), b"Fininy".to_vec()), (wide("Impact"), wide("Fininy"))] {
        for i in 0..font.len() - from.len() {
            if font[i..].starts_with(&from) {
                font[i..i + from.len()].copy_from_slice(&to);
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fininy.ttf");
    std::fs::write(&file, &font).unwrap();

    let mail = "Fininy,'Courier New'";
    let next = draw("'Courier New'");
    assert!(draw(mail) == next, "not installed yet");
    assert!(testing::install(&file, For::Program));
    check("rdr_40_a_font_installed_while_fini_runs_is_used", until(&|| draw(mail) != next), "macOS told, and the next message has it");

    // Its file is gone, and macOS has not said so.
    std::fs::remove_file(&file).unwrap();
    let passed_over = draw(mail) == next;
    // Removed in the usual way, for which macOS wants the file, and told.
    std::fs::write(&file, &font).unwrap();
    let before = readers().len();
    testing::remove(&file, For::Program);
    let heard = until(&|| readers().len() > before);
    check("rdr_40_a_removed_font_is_passed_over", passed_over && heard && draw(mail) == next, &format!("at once: {passed_over}, told: {heard}"));

    // The way Font Book's news takes. It changes the fonts of the whole login
    // session for a moment, so only on GitHub's Macs, never on a person's.
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        quiet();
        std::fs::write(&file, &font).unwrap();
        let before = readers().len();
        let installed = testing::install(&file, For::LoginSession);
        let heard = until(&|| readers().len() > before);
        // Whatever came of it, the font goes again.
        testing::remove(&file, For::LoginSession);
        check("rdr_40_a_new_font_of_the_login_session_is_heard", installed && heard, &format!("installed: {installed}, told: {heard}"));
    }
    check("rdr_40_the_window_never_reads_the_fonts", readers().iter().all(|t| t == "fini-fonts"), &format!("{:?}", readers()));
    println!("\ntest result: ok. {passed} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out");
}
