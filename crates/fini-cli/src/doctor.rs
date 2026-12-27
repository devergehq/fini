//! `fini doctor` (REQ-PLT-23): versions (including the resolved gpui), the socket, the
//! store size, and one status line per account with its last sync. Always exits 0: it is a
//! diagnostic, and "Fini is not running" is a finding, not a failure.

use std::fmt::Write as _;
use std::path::PathBuf;

use fini_mcp::status;
use fini_platform::PlatformServices;

pub struct Env {
    pub support_dir: PathBuf,
    pub socket: PathBuf,
}

impl Env {
    pub fn from_process() -> Env {
        let support_dir = fini_platform::dirs::current().map_or_else(|| "Library/Application Support/Fini".into(), |d| d.support);
        let socket = std::env::var_os("FINI_SOCKET")
            .map(PathBuf::from)
            .unwrap_or_else(|| support_dir.join("mcp.sock"));
        Env { support_dir, socket }
    }
}

pub fn run(env: &Env, platform: &dyn PlatformServices) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "fini {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(out, "gpui {}", env!("FINI_GPUI_VERSION"));
    let _ = writeln!(out, "os {} {}", std::env::consts::OS, std::env::consts::ARCH);

    let db = env.support_dir.join("fini.db");
    match std::fs::metadata(&db) {
        Ok(m) => {
            let _ = writeln!(out, "store {} ({})", db.display(), human_size(m.len()));
        }
        Err(_) => {
            let _ = writeln!(out, "store {} (absent)", db.display());
        }
    }

    let report = fini_mcp::connect(platform, &env.socket)
        .map_err(|e| e.to_string())
        .and_then(|mut s| {
            // A wedged app must not hang doctor: give up after 3 s and report "not answering".
            s.set_read_timeout(Some(std::time::Duration::from_secs(3))).map_err(|e| e.to_string())?;
            status::query(s.as_mut()).map_err(|e| e.to_string())
        });
    match report {
        Ok(report) => {
            let _ = writeln!(out, "socket {} (answering, app {})", env.socket.display(), report.version);
            for a in &report.accounts {
                let last = a.last_sync.as_deref().unwrap_or("never");
                let _ = writeln!(out, "account {} [{}]: {} (last sync {})", a.id, a.provider, a.state, last);
            }
            if report.accounts.is_empty() {
                let _ = writeln!(out, "accounts: none");
            }
        }
        Err(e) => {
            let _ = writeln!(out, "socket {} (not answering: {e})", env.socket.display());
            let _ = writeln!(out, "accounts: unavailable while Fini is not running");
        }
    }
    out
}

fn human_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}
