//! Fini's self-updater (REQ-PLT-14, D156), ported from Allele's (DEV-1494).
//!
//! A release build made by `.github/workflows/release.yml` checks GitHub's release list,
//! downloads the newest `Fini-vX.Y.Z-macos.zip`, checks its sha256, its Developer ID
//! signature against the team and its version, and stages it. The staged app is swapped
//! in by a small detached helper after Fini quits, never while compose has unsaved
//! changes or the outbox holds mail ([`may_install`]).
//!
//! - [`release`]: which release to take (pure).
//! - [`verify`]: the checks a download must pass.
//! - [`check`]: one check, download and staging (blocking; uses `/usr/bin/curl`).
//! - [`install`]: where Fini runs from, and the swap helper.

use std::path::Path;
use std::time::Duration;

pub mod check;
/// macOS only: the helper uses `ditto` and `open`, and swaps an `.app` bundle.
#[cfg(target_os = "macos")]
pub mod install;
pub mod release;
pub mod verify;

/// The only hosts the updater may contact: GitHub's API for the release list, `github.com`
/// for the asset links, and the CDN hosts those links redirect to (D38 as amended by D156).
/// [`check`] holds every address to this list before asking for it, also one it is
/// redirected to. A download today goes from `github.com` to `release-assets`.
pub const ALLOWED_UPDATE_HOSTS: [&str; 4] =
    ["api.github.com", "github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];

/// How often a running Fini checks (when `general.auto_update` is on).
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// How long after launch the first check waits, so start-up is not slowed.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(60);

/// Whether the updater may load `url`: HTTPS to an allowed host only.
pub fn url_allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = authority.split(':').next().unwrap_or("").to_ascii_lowercase();
    ALLOWED_UPDATE_HOSTS.contains(&host.as_str())
}

/// The release channel compiled in by the release workflow (`FINI_UPDATE_CHANNEL=stable`).
/// Local builds have none, so they never replace themselves.
pub fn channel() -> Option<&'static str> {
    option_env!("FINI_UPDATE_CHANNEL").filter(|c| !c.is_empty())
}

/// Why this build does not update itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disabled {
    /// Not built by the release workflow.
    NoChannel,
    /// No Team ID compiled in, so there is no signature to require.
    NoTeam,
    /// A pre-release build (`0.2.0-rc1`): its version is not on the stable channel.
    PreRelease,
    /// Not running from a `.app` bundle (`cargo run`, a test).
    NotBundled,
    /// Running from a translocated download or a folder this user cannot write.
    Location(install_location::Problem),
}

impl Disabled {
    /// The sentence "Check for Updates…" shows.
    pub fn explain(&self) -> String {
        match self {
            Disabled::PreRelease => "This test build of Fini does not update itself. Install a release from GitHub.".into(),
            Disabled::NoChannel | Disabled::NoTeam | Disabled::NotBundled => {
                "This build of Fini does not update itself. Download releases from GitHub.".into()
            }
            Disabled::Location(install_location::Problem::Translocated) => {
                "Move Fini to your Applications folder, then open it again, to let it update itself.".into()
            }
            Disabled::Location(install_location::Problem::NotWritable) => {
                "Fini cannot update itself here: its folder is not writable by you.".into()
            }
        }
    }
}

/// Re-exported so [`Disabled`] names the problem on every platform.
pub mod install_location {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Problem {
        Translocated,
        NotWritable,
    }
}

/// Whether a build with `channel`, `team` and `version` (`None` for a suffixed pre-release
/// version), running from `bundle` (writable or not), may
/// update itself. Pure, so every refusal is tested.
pub fn gate(
    channel: Option<&str>,
    team: Option<&str>,
    version: Option<release::Version>,
    bundle: Option<&Path>,
    writable: bool,
) -> Result<(), Disabled> {
    if channel.is_none() {
        return Err(Disabled::NoChannel);
    }
    if team.is_none() {
        return Err(Disabled::NoTeam);
    }
    if version.is_none() {
        return Err(Disabled::PreRelease);
    }
    let Some(bundle) = bundle else { return Err(Disabled::NotBundled) };
    if bundle.components().any(|c| c.as_os_str() == "AppTranslocation") {
        return Err(Disabled::Location(install_location::Problem::Translocated));
    }
    if !writable {
        return Err(Disabled::Location(install_location::Problem::NotWritable));
    }
    Ok(())
}

/// State the gate needs from the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InstallBlockers {
    pub compose_has_unsaved_changes: bool,
    pub outbox_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallDecision {
    Install,
    /// Defer: the staged update is kept and installs at the next quit with no blockers.
    Defer(&'static str),
}

pub fn may_install(b: InstallBlockers) -> InstallDecision {
    if b.compose_has_unsaved_changes {
        InstallDecision::Defer("compose has unsaved changes")
    } else if b.outbox_len > 0 {
        InstallDecision::Defer("the outbox is not empty")
    } else {
        InstallDecision::Install
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plt_14_never_installs_with_unsaved_compose_or_pending_outbox() {
        assert_eq!(may_install(InstallBlockers::default()), InstallDecision::Install);
        assert!(matches!(
            may_install(InstallBlockers { compose_has_unsaved_changes: true, outbox_len: 0 }),
            InstallDecision::Defer(_)
        ));
        assert!(matches!(
            may_install(InstallBlockers { compose_has_unsaved_changes: false, outbox_len: 1 }),
            InstallDecision::Defer(_)
        ));
    }

    #[test]
    fn plt_14_updater_contacts_only_allowed_https_hosts() {
        assert!(url_allowed(&release::releases_url()));
        assert!(url_allowed("https://github.com/devergehq/fini/releases/download/v0.2.0/Fini-v0.2.0-macos.zip"));
        assert!(url_allowed("https://objects.githubusercontent.com/x/Fini.zip"));
        assert!(url_allowed("https://release-assets.githubusercontent.com:443/a"));
        assert!(!url_allowed("http://github.com/devergehq/fini"));
        assert!(!url_allowed("https://evil.example/Fini.zip"));
        assert!(!url_allowed("https://api.github.com.evil.example/x"));
        assert!(!url_allowed("https://github.com.evil.example/x"));
        assert!(!url_allowed("https://github.com@evil.example/x"));
    }

    const V: Option<release::Version> = Some(release::Version::new(0, 1, 0));

    #[test]
    fn plt_14_local_builds_never_update_themselves() {
        let app = Path::new("/Applications/Fini.app");
        assert_eq!(gate(None, Some("X5QKPRCC72"), V, Some(app), true), Err(Disabled::NoChannel));
        assert_eq!(gate(Some("stable"), None, V, Some(app), true), Err(Disabled::NoTeam));
        assert_eq!(gate(Some("stable"), Some("X5QKPRCC72"), V, None, true), Err(Disabled::NotBundled));
        assert_eq!(gate(Some("stable"), Some("X5QKPRCC72"), V, Some(app), true), Ok(()));
        // A release-candidate build parses no version: it says so rather than checking.
        assert_eq!(gate(Some("stable"), Some("X5QKPRCC72"), None, Some(app), true), Err(Disabled::PreRelease));
    }

    #[test]
    fn plt_14_a_translocated_or_unwritable_app_does_not_update() {
        let t = Path::new("/private/var/folders/x/T/AppTranslocation/ABC/d/Fini.app");
        assert_eq!(
            gate(Some("stable"), Some("X5QKPRCC72"), V, Some(t), true),
            Err(Disabled::Location(install_location::Problem::Translocated))
        );
        assert_eq!(
            gate(Some("stable"), Some("X5QKPRCC72"), V, Some(Path::new("/Applications/Fini.app")), false),
            Err(Disabled::Location(install_location::Problem::NotWritable))
        );
        assert!(Disabled::Location(install_location::Problem::Translocated).explain().contains("Applications"));
    }

    #[test]
    fn plt_14_this_test_build_has_no_channel() {
        // `cargo test` never sets FINI_UPDATE_CHANNEL: the updater is off in every test.
        assert_eq!(channel(), None);
    }
}
