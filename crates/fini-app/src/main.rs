//! Fini's entry point: load settings and the user keymap, then reopen the
//! saved windows (REQ-WIN-20) or one viewer.

use gpui::App;
use fini_app::app;
use fini_app::launch::{self, Launch, MailSource};
use fini_app::settings;
use fini_app::state::session;

fn main() {
    // The process that draws an attachment is this program too: before
    // anything of the app starts.
    if std::env::args_os().nth(1).is_some_and(|a| a == fini_app::attachments::drawing::ARGUMENT) {
        fini_app::attachments::drawing::run();
    }
    let application = gpui_platform::application().with_assets(fini_app::icons::Assets);
    // A Dock click (or a second launch) with no window showing reopens the
    // viewer; macOS itself brings a visible one forward (REQ-WIN-26, D173).
    application.on_reopen(fini_app::app::reopen_main);
    // Before `run`: a mail link that starts Fini comes during the launch.
    let (receive, links) = launch::links::receiver();
    application.on_open_urls(receive);
    // The lock first: nothing in the support directory is read or written
    // while another Fini, or `fini-sendd`, still uses it.
    application.run(|cx: &mut App| {
        app::end_at_once(cx);
        launch::links::watch(cx, links);
        launch::handover::when_free(cx, settings::support_dir(), start)
    });
}

fn start(cx: &mut App, lock: fini_platform::lock::WriterLock) {
    // Design-conformance capture: a normal launch whose mail comes from the
    // offline provider (the design's messages through the real hub, sync
    // and store), one window; screenshot, then quit.
    if let Some(req) = fini_app::design_capture::CaptureRequest::from_env() {
        let dir = settings::support_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = fini_app::design_capture::settings(&req.scene, req.dark).save(&dir);
        let mail = fini_app::design_capture::mail(&req.scene);
        let letters = mail.letters.len();
        let launch = Launch { lock, dir, mail: MailSource::Offline(mail), clock: Some(fini_app::design_capture::CLOCK) };
        let started = launch::start(cx, launch);
        // An interactive copy (FINI_STAY=1) spells as the app does;
        // a capture keeps the fixed word list, so frames are stable.
        if req.stay {
            app::answer_quits(cx);
            fini_app::platform::spelling::install(std::sync::Arc::new(fini_platform::spelling::PlatformSpellCheck(fini_platform::host())));
        }
        fini_app::design_capture::run(cx, started.shared, req, letters);
        return;
    }
    let started = launch::start(cx, Launch { lock, dir: settings::support_dir(), mail: MailSource::Google, clock: None });
    // Dock clicks with only Settings or a compose window showing, and the
    // log lines for hidden and minimised windows (REQ-WIN-26).
    app::watch_app_events(cx);
    app::answer_quits(cx);
    // Signatures: the editor is a WKWebView (D175), and a signature's own
    // remote logo is downloaded once, cookie-less, and kept (D183).
    fini_app::views::settings::sig_editor::use_webkit();
    fini_app::compose::sig_fetch::set_fetcher(Some(std::sync::Arc::new(fini_render::fetch::HttpFetcher::with_limit(fini_app::compose::sig_fetch::MAX_BYTES as u64))));
    let (shared, file, first_launch) = (started.shared, started.keymap, started.first_launch);
    let dir = settings::support_dir();
    // Self-update from GitHub Releases, release builds only (REQ-PLT-14, D156).
    fini_app::update::start(cx, shared.clone());
    // Edit › Spelling and compose underlines: the system spell checker (REQ-MNU-20).
    fini_app::platform::spelling::install(std::sync::Arc::new(fini_platform::spelling::PlatformSpellCheck(fini_platform::host())));
    // Live settings: outside edits apply within 250 ms; shell-side changes are written back.
    fini_app::views::settings::init(cx);
    app::watch_keymap(cx, file);
    app::open_windows(cx, &shared, &dir);
    fini_app::platform::fonts::install();
    let _ = session::view_key;
    // No accounts yet: the onboarding picker (10 "No accounts", D151).
    if first_launch {
        fini_app::views::settings::open_add_account(cx);
    }
    // The "Default mail app" row and menu item.
    fini_app::platform::default_mail::install(cx, fini_platform::host());
    cx.activate(true);
}
