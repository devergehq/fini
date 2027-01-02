//! `fini-platform`: every piece of OS integration Fini uses, behind [`PlatformServices`]
//! (14-platform-architecture, REQ-PLT-03).
//!
//! `objc2*` and `windows*` are used only in this crate. Callers obtain the host
//! implementation with [`host()`]; `stub::StubPlatform` answers `Unsupported` for every
//! service and is what non-macOS, non-Windows targets get.
//!
//! Besides the trait, this crate holds the OS-independent logic that sits right next to the
//! OS calls and is tested without them: the badge controller, the notification-prompt
//! policy, `mailto:` parsing, the Windows credential splitter, the writer lock, the
//! `fini-sendd` launch-agent reconciler, the update gate and the redacting log writer.

use std::fmt;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub mod appevents;
pub mod badge;
pub mod capture;
pub mod clock;
pub mod contain;
pub mod credsplit;
pub mod dirs;
pub mod fake;
pub mod fonts;
pub mod identity;
pub mod ipc;
pub mod lock;
pub mod log;
pub mod login;
pub mod mailto;
pub mod notify;
pub mod process;
pub mod secrets;
pub mod sendagent;
pub mod spelling;
pub mod stub;
pub mod update;
pub mod webedit;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

pub use secrets::{SecretKey, SecretKind, SecretStore, SecretStoreError, SecretValue};
pub use spelling::{Misspelling, PlatformSpellCheck, SpellCheck};

/// Error returned by every [`PlatformServices`] method.
#[derive(Debug)]
pub enum PlatformError {
    /// The service does not exist on this target (the stub, or a Windows gap).
    Unsupported(&'static str),
    /// An AppKit call that must run on the main thread was made from another thread.
    NotMainThread,
    /// The process is not running from an app bundle, so the service cannot work.
    NotInAppBundle,
    /// A peer on the local IPC socket belongs to a different user.
    PeerRejected { uid: u32 },
    /// The socket path does not fit in `sun_path` (D6), even after the fallback.
    SocketPathTooLong(PathBuf),
    /// An OS call failed with this code.
    Os { code: i64, context: String },
    Io(std::io::Error),
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlatformError::Unsupported(what) => write!(f, "{what} is not supported on this platform"),
            PlatformError::NotMainThread => write!(f, "must be called on the main thread"),
            PlatformError::NotInAppBundle => write!(f, "not running from an app bundle"),
            PlatformError::PeerRejected { uid } => write!(f, "rejected IPC peer with uid {uid}"),
            PlatformError::SocketPathTooLong(p) => write!(f, "socket path too long: {}", p.display()),
            PlatformError::Os { code, context } => write!(f, "{context} failed ({code})"),
            PlatformError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PlatformError {}

impl From<std::io::Error> for PlatformError {
    fn from(e: std::io::Error) -> Self {
        PlatformError::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, PlatformError>;

/// Status of an `SMAppService` (the main-app login item or the `fini-sendd` agent).
/// Windows maps its Run-key / scheduled-task state onto the same values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStatus {
    NotRegistered,
    Enabled,
    /// Registered, but the user must allow it in System Settings → Login Items.
    RequiresApproval,
    /// The service's plist or bundle could not be found.
    NotFound,
}

/// Notification permission as Settings shows it (REQ-PLT-07). GPUI exposes none of this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationStatus {
    NotDetermined,
    Denied,
    Authorized,
    Provisional,
    /// Not running from the installed, signed app (e.g. `cargo run`): nothing can be posted.
    NotInAppBundle,
}

/// What the power source and the system say about doing background work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerState {
    pub on_battery: bool,
    pub low_power_mode: bool,
    /// 0 nominal, 1 fair, 2 serious, 3 critical (`NSProcessInfoThermalState`).
    pub thermal_state: u8,
}

/// Counts shown by the menu bar extra (REQ-PLT-09).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StatusCounts {
    pub critical: u32,
    pub important: u32,
    pub agents_paused: bool,
}

/// A process activity (App Nap / idle-sleep assertion). Ends when dropped.
pub struct ActivityGuard {
    _inner: Box<dyn Send>,
}

impl ActivityGuard {
    pub fn new(inner: Box<dyn Send>) -> Self {
        ActivityGuard { _inner: inner }
    }
}

/// A user notification (REQ-TRI-42): account, sender and subject of a Critical or Important
/// thread. `id` comes back to the click handler, so it names the thread to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserNotification {
    /// Opaque to the platform; reported on click. One notification per id (a repost replaces).
    pub id: String,
    /// The sender.
    pub title: String,
    /// The account.
    pub subtitle: Option<String>,
    /// The subject.
    pub body: String,
    /// Banner + sound (Critical by default) or banner only.
    pub sound: Option<Sound>,
    /// The banner's buttons, in order. Clicking the banner itself reports no button.
    pub actions: Vec<NotificationAction>,
    /// Kept with it by the system and given back by
    /// [`PlatformServices::delivered_notifications`]. Ids and flags only, never text of a mail.
    pub note: Option<String>,
}

/// A notification the system still shows, maybe from an earlier run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveredNotification {
    pub id: String,
    pub note: Option<String>,
}

/// What a notification plays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sound {
    /// The system's notification sound.
    Default,
    /// One of the system's alert sounds by name, such as `Glass`.
    Named(String),
}

/// A button on a notification (D180): an invite's Yes, a reminder's Join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationAction {
    /// Reported to the click handler.
    pub id: &'static str,
    pub label: String,
    /// The button brings Fini forward; the others answer without it.
    pub opens_app: bool,
}

/// Called with a notification's `id` when the user clicks it, and the button's id when they
/// clicked one; a click on the banner brings Fini forward with that thread open. Dismissing
/// a banner is not a click. Called on an arbitrary thread.
pub type NotificationClickHandler = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

/// A connected local-IPC stream whose peer has passed the same-user check.
pub trait IpcStream: Read + Write + Send {
    /// The peer's user id (macOS) or a stable hash of its SID (Windows).
    fn peer_uid(&self) -> u32;
    /// Bounds how long a read may block; `None` blocks forever. Clients that must never
    /// hang (such as `fini doctor`) set one before reading.
    fn set_read_timeout(&self, _timeout: Option<std::time::Duration>) -> std::io::Result<()> {
        Ok(())
    }
}

/// A listening local-IPC endpoint: the MCP socket or named pipe (15 D6).
pub trait IpcListener: Send {
    /// Accepts the next connection. A peer owned by another user is closed and reported as
    /// [`PlatformError::PeerRejected`]; the listener stays usable.
    fn accept(&self) -> Result<Box<dyn IpcStream>>;
    fn path(&self) -> &Path;
}

/// The application that opens `mailto:` links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailHandler {
    /// Its name as the system shows it: "Mail", "Fini".
    pub name: String,
    pub is_fini: bool,
}

/// All OS integration Fini uses (14 "PlatformServices covers").
pub trait PlatformServices: Send + Sync {
    /// The `SecretStore` implementation: data-protection Keychain / Credential Manager.
    fn secret_store(&self) -> Result<Arc<dyn SecretStore>>;

    /// Dock badge (`NSApp.dockTile.badgeLabel`) or taskbar overlay. `None` clears it.
    fn set_badge_label(&self, label: Option<&str>) -> Result<()>;

    /// Shows, updates (`Some`) or removes (`None`) the menu bar extra.
    fn set_status_item(&self, counts: Option<StatusCounts>) -> Result<()>;

    /// "Open at login" (`SMAppService.mainApp`).
    fn login_item_status(&self) -> Result<ServiceStatus>;
    fn set_login_item_enabled(&self, enabled: bool) -> Result<ServiceStatus>;
    /// Whether this launch was started by the login item (launch hidden, no window).
    fn launched_as_login_item(&self) -> bool;

    /// The `fini-sendd` launch agent (`SMAppService.agent`, D85).
    fn send_agent_status(&self) -> Result<ServiceStatus>;
    fn register_send_agent(&self) -> Result<ServiceStatus>;
    fn unregister_send_agent(&self) -> Result<ServiceStatus>;

    /// The application currently registered for `mailto:` URLs.
    fn default_mail_handler(&self) -> Result<Option<MailHandler>>;
    /// Asks the OS to make this app the `mailto:` handler. On macOS this shows the system
    /// confirmation; on Windows it registers the protocol and opens Default Apps.
    fn make_default_mail_handler(&self) -> Result<()>;

    fn power_state(&self) -> Result<PowerState>;
    /// Holds off App Nap while sync or a send is in progress.
    fn begin_activity(&self, reason: &str) -> Result<ActivityGuard>;

    /// Byte ranges of misspelled words in `text`.
    fn check_spelling(&self, text: &str) -> Result<Vec<Range<usize>>>;

    /// Spelling suggestions for `word`, best first (`NSSpellChecker` guesses; REQ-MNU-20).
    fn spelling_guesses(&self, word: &str) -> Result<Vec<String>>;
    /// Opens the system spelling panel (Edit › Spelling › Show Spelling and Grammar). Main
    /// thread only.
    fn show_spelling_panel(&self) -> Result<()>;

    /// Posts a user notification (REQ-TRI-42). On macOS this needs the installed app bundle.
    fn post_notification(&self, n: &UserNotification) -> Result<()>;
    /// Takes the notification posted with this id out of Notification Centre.
    fn withdraw_notification(&self, id: &str) -> Result<()>;
    /// Asks which notifications are in Notification Centre. Returns at once; `then` gets the
    /// answer on an arbitrary thread.
    fn delivered_notifications(&self, then: Box<dyn FnOnce(Vec<DeliveredNotification>) + Send>) -> Result<()>;
    /// Installs the handler clicks are reported to (replacing any earlier one).
    fn set_notification_click_handler(&self, handler: NotificationClickHandler) -> Result<()>;

    fn notification_status(&self) -> Result<NotificationStatus>;
    /// Requests alert + sound authorisation (onboarding end, REQ-PLT-07). Returns at once;
    /// the system shows its prompt asynchronously.
    fn request_notification_authorization(&self) -> Result<()>;

    /// Local IPC: binds a same-user-only endpoint at `path`.
    fn ipc_listen(&self, path: &Path) -> Result<Box<dyn IpcListener>>;
    fn ipc_connect(&self, path: &Path) -> Result<Box<dyn IpcStream>>;
}

/// The implementation for the platform this binary was built for.
pub fn host() -> Arc<dyn PlatformServices> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacPlatform::new())
    }
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsPlatform::new())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Arc::new(stub::StubPlatform)
    }
}
