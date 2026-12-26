//! Fini's entry point: load settings and the user keymap, then reopen the
//! saved windows (REQ-WIN-20) or one viewer.

use gpui::App;
use fini_app::app;
use fini_app::launch::{self, Launch, MailSource};
use fini_app::settings;
use fini_app::state::session::{self, Session};
use fini_app::views::main::model::WindowModel;

fn main() {
    let application = gpui_platform::application().with_assets(fini_app::icons::Assets);
    // A Dock click (or a second launch) with no window showing reopens the
    // viewer; macOS itself brings a visible one forward (REQ-WIN-26, D173).
    application.on_reopen(fini_app::app::reopen_main);
    application.run(|cx: &mut App| {
        // Design-conformance capture: a normal launch whose mail comes from the
        // offline provider (the design's messages through the real hub, sync
        // and store), one window; screenshot, then quit.
        if let Some(req) = fini_app::design_capture::CaptureRequest::from_env() {
            let dir = settings::support_dir();
            let _ = std::fs::create_dir_all(&dir);
            let _ = fini_app::design_capture::settings(&req.scene, req.dark).save(&dir);
            let mail = fini_app::design_capture::mail(&req.scene);
            let letters = mail.letters.len();
            let launch = Launch { dir, mail: MailSource::Offline(mail), clock: Some(fini_app::design_capture::CLOCK) };
            let started = launch::start(cx, launch);
            // An interactive copy (FINI_STAY=1) spells as the app does;
            // a capture keeps the fixed word list, so frames are stable.
            if req.stay {
                fini_app::platform::spelling::install(std::sync::Arc::new(fini_platform::spelling::PlatformSpellCheck(fini_platform::host())));
            }
            fini_app::design_capture::run(cx, started.shared, req, letters);
            return;
        }
        let started = launch::start(cx, Launch { dir: settings::support_dir(), mail: MailSource::Google, clock: None });
        // Dock clicks with only Settings or a compose window showing, and the
        // log lines for hidden and minimised windows (REQ-WIN-26).
        app::watch_app_events(cx);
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
        let saved = Session::load(&dir);
        if saved.windows.is_empty() {
            app::open_main(cx, WindowModel::new(shared, fini_app::state::layout::WindowKind::Viewer), "launch").detach();
        } else {
            for w in saved.windows {
                let m = WindowModel::restore(shared.clone(), &w);
                app::open_main(cx, m, "launch, as at the last quit").detach();
            }
        }
        let _ = session::view_key;
        // No accounts yet: the onboarding picker (10 "No accounts", D151).
        if first_launch {
            fini_app::views::settings::open_add_account(cx);
        }
        cx.activate(true);
    });
}
