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
    /// Where updates are downloaded and staged. `None` without a
    /// home folder.
    pub updates: Option<PathBuf>,
}

/// This process's folders. `None` when nothing says where they are.
pub fn current() -> Option<Dirs> {
    let dirs = resolve(|name| std::env::var_os(name), cfg!(target_os = "windows"));
    #[cfg(all(debug_assertions, unix))]
    if let Some(d) = &dirs {
        in_tests::refuse_the_persons_own(d);
    }
    dirs
}

/// No test may reach the Fini folders of the person who runs it. Not in a
/// release build, and in a debug build only for test programs.
#[cfg(all(debug_assertions, unix))]
mod in_tests {
    use super::Dirs;
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    pub(super) const REFUSED: &str = "a test reached for the real Fini folder of the person running it";

    pub(super) fn refuse_the_persons_own(d: &Dirs) {
        let is_test = std::env::current_exe().is_ok_and(|e| e.file_name().is_some_and(|n| names_a_test(&n.to_string_lossy())));
        let Some(library) = home().filter(|_| is_test).map(|h| h.join("Library")) else { return };
        let own = [library.join("Application Support/Fini"), library.join("Caches/Fini"), library.join("Logs/Fini")];
        let Some(at) = [Some(&d.support), Some(&d.cache), d.logs.as_ref()].into_iter().flatten().find(|p| own.iter().any(|o| p.starts_with(o))) else { return };
        let thread = std::thread::current();
        let why = format!("{REFUSED}: {} (thread {}). Give it a folder of its own: pass a temporary one, or set FINI_SUPPORT_DIR or HOME in a process of its own.", at.display(), thread.name().unwrap_or("without a name"));
        // A panic fails the test on its own thread, which has the test's name.
        // On a worker's (no name, or one with a hyphen) nobody may see it.
        if thread.name().is_some_and(|n| !n.contains('-')) {
            panic!("{why}");
        }
        let _ = writeln!(std::io::stderr(), "{why}\n{}", std::backtrace::Backtrace::force_capture());
        std::process::abort();
    }

    /// Cargo ends a test program's name with a hash. `fini-app` as built, run
    /// or packaged has none.
    pub(super) fn names_a_test(program: &str) -> bool {
        program.rsplit_once('-').is_some_and(|(_, h)| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    /// The home folder in the user's account record, whatever `HOME` says.
    pub(super) fn home() -> Option<PathBuf> {
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found = std::ptr::null_mut();
        let mut buf = vec![0 as libc::c_char; 16 * 1024];
        // SAFETY: every pointer is valid for the call, `buf.len()` is its true
        // length, and `pw_dir` is read only when an entry was found.
        unsafe {
            let e = libc::getpwuid_r(libc::getuid(), entry.as_mut_ptr(), buf.as_mut_ptr(), buf.len(), &mut found);
            if e != 0 || found.is_null() || (*found).pw_dir.is_null() {
                return None;
            }
            let dir = std::ffi::CStr::from_ptr((*found).pw_dir);
            Some(PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes())))
        }
    }
}

fn resolve(var: impl Fn(&str) -> Option<OsString>, windows: bool) -> Option<Dirs> {
    let var = |name| var(name).map(PathBuf::from);
    if let Some(own) = var("FINI_SUPPORT_DIR") {
        return Some(Dirs { cache: own.join("cache"), logs: Some(own.join("logs")), updates: Some(own.join("cache/updates")), support: own });
    }
    let library = var("HOME").map(|h| h.join("Library"));
    let app_data = if windows { var("APPDATA") } else { None };
    let support = match (app_data, &library) {
        (Some(a), _) => a.join("Fini"),
        (None, Some(l)) => l.join("Application Support/Fini"),
        (None, None) => return None,
    };
    let cache = library.as_ref().map_or_else(|| support.join("cache"), |l| l.join("Caches/Fini"));
    let updates = library.as_ref().map(|l| l.join("Caches").join(crate::identity::BUNDLE_ID).join("updates"));
    Some(Dirs { cache, logs: library.map(|l| l.join("Logs/Fini")), updates, support })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(vars: &[(&str, &str)], windows: bool) -> Option<Dirs> {
        resolve(|n| vars.iter().find(|(k, _)| *k == n).map(|(_, v)| v.into()), windows)
    }
    fn dirs(support: &str, cache: &str, logs: Option<&str>, updates: Option<&str>) -> Option<Dirs> {
        Some(Dirs { support: support.into(), cache: cache.into(), logs: logs.map(Into::into), updates: updates.map(Into::into) })
    }

    /// The installed app's folders: moving one would lose what is in it.
    #[test]
    fn plt_15_plt_23_the_usual_folders() {
        let updates = Some("/h/Library/Caches/au.com.deverge.fini/updates");
        let usual = dirs("/h/Library/Application Support/Fini", "/h/Library/Caches/Fini", Some("/h/Library/Logs/Fini"), updates);
        assert_eq!(with(&[("HOME", "/h")], false), usual);
        assert_eq!(with(&[("HOME", "/h"), ("APPDATA", "/a")], false), usual, "APPDATA is Windows' own");
        assert_eq!(with(&[("APPDATA", "/a")], true), dirs("/a/Fini", "/a/Fini/cache", None, None));
        assert_eq!(with(&[("HOME", "/h"), ("APPDATA", "/a")], true), dirs("/a/Fini", "/h/Library/Caches/Fini", Some("/h/Library/Logs/Fini"), updates));
        assert_eq!(with(&[], false), None);
    }

    #[test]
    fn plt_15_plt_23_a_folder_of_its_own_holds_everything() {
        for windows in [false, true] {
            assert_eq!(with(&[("FINI_SUPPORT_DIR", "/own"), ("HOME", "/h"), ("APPDATA", "/a")], windows), dirs("/own", "/own/cache", Some("/own/logs"), Some("/own/cache/updates")));
        }
        assert_eq!(with(&[("FINI_SUPPORT_DIR", "/own")], false), dirs("/own", "/own/cache", Some("/own/logs"), Some("/own/cache/updates")));
    }

    /// Not a test by itself: what the next one starts. It only asks where the
    /// folders are.
    #[cfg(unix)]
    #[test]
    fn asks_in_a_process_of_its_own() {
        match std::env::var("FINI_DIRS_ASK").as_deref() {
            Ok("here") => drop(current()),
            Ok("worker") => drop(std::thread::spawn(current).join()),
            Ok("named worker") => drop(std::thread::Builder::new().name("fini-worker".into()).spawn(current).unwrap().join()),
            _ => {}
        }
    }

    /// A test that reaches the folders of the person running it fails, on
    /// whatever thread it does; with folders of its own it runs.
    #[cfg(all(debug_assertions, unix))]
    #[test]
    fn a_test_cannot_reach_the_real_folders() {
        assert!(in_tests::names_a_test("inbox-6ebfbc95f3b46e96"));
        assert!(!["fini-app", "fini-sendd", "fini", "Fini"].iter().any(|p| in_tests::names_a_test(p)), "the app itself is never refused");
        let home = in_tests::home().expect("the user has a home folder");
        let own = tempfile::tempdir().unwrap();
        let ask = |on: &str, vars: &[(&str, &std::path::Path)]| {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            c.args(["--exact", "dirs::tests::asks_in_a_process_of_its_own", "--nocapture"]).env_remove("FINI_SUPPORT_DIR").env("FINI_DIRS_ASK", on);
            let out = c.envs(vars.iter().copied()).output().unwrap();
            let text = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
            assert!(text.contains("running 1 test"), "{text}");
            (out.status.success(), text)
        };
        let support = home.join("Library/Application Support/Fini");
        for on in ["here", "worker", "named worker"] {
            for vars in [("HOME", home.as_path()), ("FINI_SUPPORT_DIR", &support)] {
                let (passed, text) = ask(on, &[vars]);
                assert!(!passed && text.contains(in_tests::REFUSED), "{on}, {vars:?}: {text}");
            }
            for vars in [&[("HOME", own.path())][..], &[("HOME", &home), ("FINI_SUPPORT_DIR", own.path())]] {
                let (passed, text) = ask(on, vars);
                assert!(passed, "{on}, {vars:?}: {text}");
            }
        }
    }
}
