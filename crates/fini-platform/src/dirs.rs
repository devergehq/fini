//! Where Fini keeps its files: one answer for the app, `fini-sendd` and
//! `fini`.
//!
//! `FINI_SUPPORT_DIR` moves all of them into one folder, for a second copy or
//! a test. Moving only the store would leave that copy in the installed
//! Fini's cache, whose decrypt folder every launch empties.

use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirs {
    /// `fini.db`, `writer.lock`, settings, the Outbox and the socket.
    pub support: PathBuf,
    /// Sealed blobs, raw sources and the decrypt folder.
    pub cache: PathBuf,
    /// `None` without a home folder.
    pub logs: Option<PathBuf>,
}

/// This process's folders. `None` when nothing says where they are.
pub fn current() -> Option<Dirs> {
    resolve(|name| std::env::var_os(name), cfg!(target_os = "windows"))
}

fn resolve(var: impl Fn(&str) -> Option<OsString>, windows: bool) -> Option<Dirs> {
    let var = |name| var(name).map(PathBuf::from);
    if let Some(own) = var("FINI_SUPPORT_DIR") {
        return Some(Dirs { cache: own.join("cache"), logs: Some(own.join("logs")), support: own });
    }
    let library = var("HOME").map(|h| h.join("Library"));
    let app_data = if windows { var("APPDATA") } else { None };
    let support = match (app_data, &library) {
        (Some(a), _) => a.join("Fini"),
        (None, Some(l)) => l.join("Application Support/Fini"),
        (None, None) => return None,
    };
    let cache = library.as_ref().map_or_else(|| support.join("cache"), |l| l.join("Caches/Fini"));
    Some(Dirs { cache, logs: library.map(|l| l.join("Logs/Fini")), support })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(vars: &[(&str, &str)], windows: bool) -> Option<Dirs> {
        resolve(|n| vars.iter().find(|(k, _)| *k == n).map(|(_, v)| v.into()), windows)
    }
    fn dirs(support: &str, cache: &str, logs: Option<&str>) -> Option<Dirs> {
        Some(Dirs { support: support.into(), cache: cache.into(), logs: logs.map(Into::into) })
    }

    /// The installed app's folders: moving one would lose what is in it.
    #[test]
    fn plt_15_plt_23_the_usual_folders() {
        let usual = dirs("/h/Library/Application Support/Fini", "/h/Library/Caches/Fini", Some("/h/Library/Logs/Fini"));
        assert_eq!(with(&[("HOME", "/h")], false), usual);
        assert_eq!(with(&[("HOME", "/h"), ("APPDATA", "/a")], false), usual, "APPDATA is Windows' own");
        assert_eq!(with(&[("APPDATA", "/a")], true), dirs("/a/Fini", "/a/Fini/cache", None));
        assert_eq!(with(&[("HOME", "/h"), ("APPDATA", "/a")], true), dirs("/a/Fini", "/h/Library/Caches/Fini", Some("/h/Library/Logs/Fini")));
        assert_eq!(with(&[], false), None);
    }

    #[test]
    fn plt_15_plt_23_a_folder_of_its_own_holds_everything() {
        for windows in [false, true] {
            assert_eq!(with(&[("FINI_SUPPORT_DIR", "/own"), ("HOME", "/h"), ("APPDATA", "/a")], windows), dirs("/own", "/own/cache", Some("/own/logs")));
        }
        assert_eq!(with(&[("FINI_SUPPORT_DIR", "/own")], false), dirs("/own", "/own/cache", Some("/own/logs")));
    }
}
