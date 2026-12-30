//! A copy started with FINI_SUPPORT_DIR keeps everything in that folder: an
//! installed Fini beside it loses and gains nothing. Without it, the folders
//! are the installed app's.
//!
//! Its own test binary: it changes this process's environment.

use fini_app::attachments::desktop::RecordingDesktop;
use fini_app::{accounts, settings, storage::Storage};
use fini_core::secret::MemorySecretStore;
use fini_store::{HandOff, Store};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Every file and folder under `dir`, from it.
fn tree(dir: &Path) -> Vec<PathBuf> {
    fn walk(at: &Path, root: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(at).unwrap() {
            let p = e.unwrap().path();
            out.push(p.strip_prefix(root).unwrap().into());
            if p.is_dir() {
                walk(&p, root, out);
            }
        }
    }
    let mut out = vec![];
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn plt_15_plt_23_a_copy_with_its_own_folder_leaves_the_installed_one_alone() {
    let (home, own) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // One test, one thread: nothing else reads the environment meanwhile.
    std::env::set_var("HOME", home.path());
    std::env::remove_var("FINI_SUPPORT_DIR");

    // An installed Fini is running, with an attachment open in Preview.
    let library = home.path().join("Library");
    let paths = accounts::store_paths();
    assert_eq!((&paths.data_dir, &paths.cache_dir), (&library.join("Application Support/Fini"), &library.join("Caches/Fini")));
    assert_eq!(settings::support_dir(), library.join("Application Support/Fini"));
    assert_eq!(fini_platform::log::default_dir(), Some(library.join("Logs/Fini")));
    assert_eq!(fini_platform::update::check::cache_root(), Some(library.join("Caches/au.com.deverge.fini/updates")));
    let secrets = MemorySecretStore::new();
    let installed = Storage::new(Arc::new(Store::open(paths, &secrets).unwrap()), Arc::new(RecordingDesktop::default()), home.path().join("Downloads"));
    let mut hands = fini_store::DecryptDir::start_session(installed.decrypt.join("w0")).unwrap();
    let open = hands.hand_off(HandOff::QuickLook, "invoice.pdf", b"%PDF", "ann@x.example").unwrap();
    let before = tree(home.path());

    // A second copy starts with a folder of its own, as launch does it.
    std::env::set_var("FINI_SUPPORT_DIR", own.path());
    fini_platform::log::init(&fini_platform::log::default_dir().unwrap()).unwrap();
    tracing::info!("started");
    assert_eq!(fini_platform::update::check::cache_root(), Some(own.path().join("cache/updates")));
    let second = Storage::new(Arc::new(Store::open(accounts::store_paths(), &MemorySecretStore::new()).unwrap()), Arc::new(RecordingDesktop::default()), own.path().join("Downloads"));
    let raw = second.raw.put("m1", b"Subject: Hello\r\n\r\nHello");
    assert!(raw.is_ok());

    assert!(open.exists(), "the open attachment is still there");
    assert_eq!(tree(home.path()), before, "nothing came or went in the home folder");
    let mine = tree(own.path());
    for p in ["fini.db", "writer.lock", "cache/decrypt", "cache/raw", "logs/fini.log"] {
        assert!(mine.contains(&p.into()), "{p} is in the copy's folder: {mine:?}");
    }
    assert!(std::fs::read_to_string(own.path().join("logs/fini.log")).unwrap().contains("started"));
}
