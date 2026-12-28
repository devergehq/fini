//! Per-account status (02 "Re-authentication", REQ-PRV-11; 14 REQ-PLT-18), the banner
//! each state shows, and the mapping from provider errors to states.

use fini_gmail::onboarding::CREDENTIALS_PAGE_URL;
use fini_provider::AuthFailure;

/// The account state shown in the sidebar: exactly one at a time (REQ-PRV-11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncState {
    Ok,
    Syncing,
    /// A history cursor expired; a resumable full sync is running (REQ-PRV-13).
    FullResync { pages_done: u32, messages_fetched: u32 },
    NeedsReauth { testing_hint: bool },
    BlockedByAdmin { code: String, conditional_access: bool },
    ClientInvalid { code: String },
    Offline,
    /// A non-auth provider failure that persists (REQ-PLT-18 `error <reason>`). Not one of
    /// 02's seven states; see the report to the orchestrator.
    Error { reason: String },
    /// Fini itself stopped with a panic while syncing the account (D214). The account is
    /// tried again by itself.
    Stopped { address: String },
}

/// What the user reads when Fini could not sync an account through a fault of its own
/// (D214): the one place for it.
pub fn stopped_text(address: &str) -> String {
    format!("Fini couldn't sync {address}. It will try again by itself.")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountStatus {
    pub state: SyncState,
    /// Queued label operations not yet applied by the provider.
    pub pending: usize,
    /// Rate-limited and backing off: shown as "catching up", never as an error (REQ-PRV-28).
    pub catching_up: bool,
    /// The wait is a few seconds only: Sync Activity does not mention it.
    pub short_wait: bool,
    /// When the last cycle succeeded (ms since the epoch), for the Sync Activity window.
    pub last_ok_ms: Option<u64>,
    /// When the next cycle is due (ms since the epoch).
    pub next_due_ms: Option<u64>,
    /// Queued changes the provider refused and that were set aside, since launch.
    pub set_aside: usize,
    /// A first sync in progress: messages loaded, of the mailbox's total (10 "First
    /// sync", REQ-PRV-42). `None` once every message is in.
    pub first_sync: Option<(u32, u32)>,
}

impl Default for AccountStatus {
    fn default() -> Self {
        Self { state: SyncState::Syncing, pending: 0, catching_up: false, short_wait: false, last_ok_ms: None, next_due_ms: None, set_aside: 0, first_sync: None }
    }
}

/// How a state looks in the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateDescriptor {
    /// The state's name as 02 spells it.
    pub id: &'static str,
    /// SF Symbol name.
    pub icon: &'static str,
    pub tooltip: String,
    /// The screen-reader label; it names the state.
    pub accessibility_label: String,
}

impl SyncState {
    pub fn id(&self) -> &'static str {
        match self {
            SyncState::Ok => "ok",
            SyncState::Syncing => "syncing",
            SyncState::FullResync { .. } => "full_resync",
            SyncState::NeedsReauth { .. } => "needs_reauth",
            SyncState::BlockedByAdmin { .. } => "blocked_by_admin",
            SyncState::ClientInvalid { .. } => "client_invalid",
            SyncState::Offline => "offline",
            SyncState::Error { .. } | SyncState::Stopped { .. } => "error",
        }
    }

    /// Whether the engine may call the provider. Auth states wait for the user: no silent
    /// retry loop (REQ-PLT-18, REQ-PRV-08, REQ-PRV-30).
    pub fn allows_network(&self) -> bool {
        !matches!(self, SyncState::NeedsReauth { .. } | SyncState::BlockedByAdmin { .. } | SyncState::ClientInvalid { .. })
    }

    pub fn descriptor(&self, account_name: &str) -> StateDescriptor {
        let (icon, words, tooltip): (&str, &str, String) = match self {
            SyncState::Ok => ("checkmark.circle", "up to date", "Up to date".into()),
            SyncState::Syncing => ("arrow.triangle.2.circlepath", "syncing", "Syncing".into()),
            SyncState::FullResync { pages_done, messages_fetched } => (
                "arrow.clockwise.circle",
                "full resync",
                format!("Rebuilding the local copy: {messages_fetched} messages, {pages_done} pages so far. Mail stays readable."),
            ),
            SyncState::NeedsReauth { .. } => ("person.crop.circle.badge.exclamationmark", "needs re-authentication", "Sign-in expired. Re-authenticate to resume sync.".into()),
            SyncState::BlockedByAdmin { conditional_access, .. } => (
                "lock.shield",
                "blocked by admin",
                if *conditional_access {
                    "Blocked by Conditional Access. The tenant admin has to act.".into()
                } else {
                    "Blocked by the domain admin. They have to allow Fini's client ID.".into()
                },
            ),
            SyncState::ClientInvalid { .. } => ("key.slash", "OAuth client invalid", "The OAuth client is deleted or disabled. Restore it or enter a new client ID.".into()),
            SyncState::Offline => ("wifi.slash", "offline", "Offline. Changes are queued.".into()),
            SyncState::Error { reason } => ("exclamationmark.triangle", "error", format!("Error: {reason}")),
            SyncState::Stopped { address } => ("exclamationmark.triangle", "error", stopped_text(address)),
        };
        StateDescriptor {
            id: self.id(),
            icon,
            tooltip,
            accessibility_label: format!("{account_name}: {words}"),
        }
    }

    /// The REQ-PLT-18 state, as `fini-core` names it.
    pub fn to_core(&self, pending: usize) -> fini_core::AccountState {
        use fini_core::AccountState as C;
        match self {
            SyncState::Ok => C::UpToDate,
            SyncState::Syncing | SyncState::FullResync { .. } => C::Syncing,
            SyncState::Offline => C::Offline { pending: pending as u32 },
            SyncState::NeedsReauth { .. } => C::AuthExpired,
            SyncState::BlockedByAdmin { code, .. } => C::Error(format!("blocked by admin ({code})")),
            SyncState::ClientInvalid { code } => C::Error(format!("OAuth client invalid ({code})")),
            SyncState::Error { reason } => C::Error(reason.clone()),
            SyncState::Stopped { address } => C::Error(stopped_text(address)),
        }
    }
}

impl AccountStatus {
    /// The status line under the account name, e.g. "Offline · 5 pending" (REQ-PLT-16).
    pub fn status_line(&self) -> String {
        let base = match &self.state {
            SyncState::Ok if self.catching_up => "Catching up".to_string(),
            SyncState::Syncing if self.catching_up => "Catching up".to_string(),
            SyncState::Ok => "Up to date".to_string(),
            SyncState::Syncing => "Syncing".to_string(),
            SyncState::FullResync { messages_fetched, .. } => format!("Full resync · {messages_fetched} messages"),
            SyncState::NeedsReauth { .. } => "Auth expired".to_string(),
            SyncState::BlockedByAdmin { .. } => "Blocked by admin".to_string(),
            SyncState::ClientInvalid { .. } => "OAuth client invalid".to_string(),
            SyncState::Offline => "Offline".to_string(),
            SyncState::Error { reason } => format!("Error {reason}"),
            SyncState::Stopped { address } => stopped_text(address),
        };
        if self.pending > 0 {
            format!("{base} · {} pending", self.pending)
        } else {
            base
        }
    }

    pub fn to_core(&self) -> fini_core::AccountState {
        self.state.to_core(self.pending)
    }
}

/// Maps an auth failure to a state. `testing_hint` applies to `needs_reauth` only.
pub fn state_for_auth_failure(f: &AuthFailure, testing_hint: bool) -> SyncState {
    match f {
        AuthFailure::InvalidGrant { .. } => SyncState::NeedsReauth { testing_hint },
        AuthFailure::BlockedByAdmin { code, conditional_access } => {
            SyncState::BlockedByAdmin { code: code.clone(), conditional_access: *conditional_access }
        }
        AuthFailure::ClientInvalid { code } => SyncState::ClientInvalid { code: code.clone() },
    }
}

pub const TESTING_HINT: &str = "Your project may be in Testing; set it to In production.";
pub const TESTING_WINDOW_SECS: u64 = 8 * 24 * 3600;

/// REQ-PRV-05: an `invalid_grant` within 8 days of the refresh token's issue is a likely
/// Testing-mode expiry. `refresh_token_expires_in` is an extra signal when present.
pub fn likely_testing_expiry(now_unix: u64, issued_at: Option<u64>, expires_in: Option<u64>) -> bool {
    let Some(issued) = issued_at else { return false };
    let age = now_unix.saturating_sub(issued);
    age < TESTING_WINDOW_SECS || expires_in.is_some_and(|e| age >= e)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BannerAction {
    /// `fini.reauth_account` (09 binds `R`/`Enter` in the banner, `Shift-R` in Mail).
    Reauthenticate,
    CopyClientId(String),
    CopyAdminRequest(String),
    RestoreDeletedClient { url: String },
    EnterNewClientId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Banner {
    pub title: String,
    pub body: String,
    pub actions: Vec<BannerAction>,
}

impl Banner {
    /// Whether this banner can start an auth flow at all. `client_invalid` cannot
    /// (REQ-PRV-30): pressing `R` on it opens no browser.
    pub fn offers_reauth(&self) -> bool {
        self.actions.contains(&BannerAction::Reauthenticate)
    }
}

/// The admin request text for a Google Workspace block (02 "Workspace and tenant admin blocking").
pub fn google_admin_request(client_id: &str) -> String {
    format!(
        "Please allow Fini for my account: in the Google Admin console go to Security → Access and data control → API controls → Manage third-party app access, add the OAuth client ID {client_id} and mark it Trusted."
    )
}

/// The banner a state shows, if any.
pub fn banner_for(state: &SyncState, account_name: &str, client_id: &str) -> Option<Banner> {
    match state {
        SyncState::NeedsReauth { testing_hint } => Some(Banner {
            title: format!("{account_name} needs you to sign in again"),
            body: if *testing_hint {
                format!("Google stopped accepting Fini's sign-in. {TESTING_HINT} Your mail stays readable and queued changes are kept.")
            } else {
                "Google stopped accepting Fini's sign-in. Your mail stays readable and queued changes are kept.".into()
            },
            actions: vec![BannerAction::Reauthenticate],
        }),
        SyncState::BlockedByAdmin { conditional_access, .. } => Some(Banner {
            title: format!("{account_name} is blocked by an administrator"),
            body: if *conditional_access {
                "A Conditional Access policy blocks Fini. Only the tenant admin can change this; retrying will not help.".into()
            } else {
                "This domain's admin has not allowed Fini's OAuth client. Send them the request below with the client ID.".into()
            },
            actions: vec![BannerAction::CopyClientId(client_id.into()), BannerAction::CopyAdminRequest(google_admin_request(client_id))],
        }),
        SyncState::ClientInvalid { .. } => Some(Banner {
            title: format!("{account_name}: the OAuth client is gone"),
            body: "Signing in again will not help: the client itself was deleted or disabled. Restore it within 30 days, or enter a new client ID.".into(),
            actions: vec![
                BannerAction::RestoreDeletedClient { url: CREDENTIALS_PAGE_URL.into() },
                BannerAction::EnterNewClientId,
            ],
        }),
        _ => None,
    }
}
