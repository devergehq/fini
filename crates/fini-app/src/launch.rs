//! Startup, shared by the app and the design captures: one path from
//! Settings to the first window. Only the mail source differs — Google
//! (the Keychain, the browser and the encrypted store under `writer.lock`)
//! or the offline provider (`integration::offline`) — so a capture draws
//! exactly what a person's launch draws.

use crate::accounts::opening::Place;
use crate::integration::offline::{self, OfflineMail};
use crate::keymap::user::KeymapFile;
use crate::keymap::Platform;
use crate::settings::Settings;
use crate::state::mailbox::Mailbox;
use crate::views::main::model::{Shared, SharedRef};
use gpui::App;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

pub mod handover;
pub mod links;

/// Where the mail comes from.
pub enum MailSource {
    /// Configured Gmail accounts, signed in through Google.
    Google,
    /// The offline provider with this mail; nothing leaves the machine.
    Offline(OfflineMail),
}

/// A fixed clock: Unix ms and the UTC offset in minutes.
#[derive(Clone, Copy, Debug)]
pub struct FixedClock {
    pub now_ms: i64,
    pub tz_offset_min: i32,
}

pub struct Launch {
    /// `writer.lock`, from [`handover::when_free`]: without it nothing in the
    /// support directory may be read or written.
    pub lock: fini_platform::lock::WriterLock,
    /// The support directory (settings.json, the store, the outbox).
    pub dir: PathBuf,
    pub mail: MailSource,
    /// `None` follows the system clock.
    pub clock: Option<FixedClock>,
}

/// What `start` produced.
pub struct Started {
    pub shared: SharedRef,
    pub keymap: KeymapFile,
    pub first_launch: bool,
}

/// Load Settings and the keymap, boot the integration, connect every account
/// and initialise the app. Opens no window.
pub fn start(cx: &mut App, l: Launch) -> Started {
    let settings = Settings::load(&l.dir);
    let file = KeymapFile::new(crate::keymap::user::default_path(), Platform::current(), settings.preset());
    // Empty until sync mirrors the configured accounts in (integration::mirror).
    let mut shared = Shared::new(Mailbox::empty(), file.keymap.clone());
    // Accounts that are in a file which can't be opened are not missing (D257).
    let first_launch = settings.accounts.is_empty() && !settings.unopened;
    shared.folder = Some(l.dir.clone());
    shared.unread_settings = crate::settings::unread::Unread::after_read(&l.dir, &settings);
    shared.keymap_issues = file.issues.clone();
    shared.settings = settings;
    match l.clock {
        Some(c) => {
            shared.now_ms = c.now_ms;
            shared.tz_offset_min = c.tz_offset_min;
        }
        None => {
            shared.live_clock = true;
            shared.tz_offset_min = fini_platform::clock::local_utc_offset_min();
        }
    }
    let shared = Rc::new(RefCell::new(shared));
    let integration = match &l.mail {
        MailSource::Google => crate::integration::runtime::default_integration(),
        MailSource::Offline(_) => offline::integration(),
    };
    // Boot first: claims HumanCaller, keeps writer.lock, starts sync (integration worker).
    let mut boot = crate::integration::runtime::boot(cx, shared.clone(), integration, l.lock);
    // Compose: the HumanCaller for sends, the on-disk Outbox, the provider driver.
    crate::compose::boot(cx, &shared, boot.human.take());
    let boot: &'static crate::integration::runtime::Boot = Box::leak(Box::new(boot)); // holds writer.lock for the app's life
    // A removal that was cut off: its texts go before anything can be sent.
    let left = crate::accounts::leaving::texts(&shared, &l.dir);
    match l.mail {
        MailSource::Google => {
            crate::settings::unread::show_in(Arc::new(crate::attachments::desktop::MacDesktop));
            // A Google client JSON, when present, makes Add Account › Google go
            // straight to sign-in (REQ-PRV-03, D128).
            match fini_sync::use_google_client_file(&crate::accounts::google_client_file_candidates()) {
                Some(p) => eprintln!("fini: Google OAuth client from {}", p.display()),
                None => eprintln!("fini: no Google client file; Add Account asks for a client"),
            }
            // Accounts: Google, the Keychain, the browser and the encrypted store
            // under writer.lock; configured accounts reconnect (REQ-PRV-29).
            let desktop = Arc::new(crate::attachments::desktop::MacDesktop);
            match fini_platform::host().secret_store() {
                Ok(secrets) => {
                    let (paths, downloads) = (crate::accounts::store_paths(), crate::storage::downloads_dir());
                    let place = Place { secrets, paths, lock: &boot.writer_lock, hub: boot.hub.clone(), origin: fini_sync::GoogleOrigin::Google, desktop, downloads, left, after: crate::accounts::leaving::AFTER };
                    crate::accounts::opening::open(cx, &shared, place);
                }
                Err(e) => {
                    tracing::error!(error = %e, "accounts: no Keychain, so none connects");
                    crate::accounts::not_available(&shared, crate::accounts::NoConnector::Keychain);
                }
            }
        }
        MailSource::Offline(mail) => {
            let store = offline::open_store(&l.dir).expect("offline store");
            let desktop = Arc::new(crate::attachments::desktop::RecordingDesktop::default());
            crate::storage::Storage::new(store.clone(), desktop, l.dir.join("Downloads")).install(Some(&boot.hub));
            let settings = shared.borrow().settings.clone();
            offline::connect(&settings, &mail, &boot.hub, &crate::compose::engine(&shared), store);
        }
    }
    crate::app::init(cx, shared.clone());
    Started { shared, keymap: file, first_launch }
}
