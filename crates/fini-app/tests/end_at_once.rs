//! How the process ends once GPUI's quit hooks have run (REQ-PLT-12, D259).
//!
//! Its own test binary: it starts itself once more for every end it looks at.

use fini_core::account::Account;
use fini_core::ids::AccountId;
use fini_core::secret::MemorySecretStore;
use fini_core::{Ownership, ProviderKind};
use fini_store::{Store, StorePaths};
use gpui::TestAppContext;
use std::process::{Command, Output};
use std::sync::Arc;
use std::time::Duration;

const HOW: &str = "FINI_TEST_END";

/// This program again, as the process that ends in the way `how`. Its files are in a
/// folder of this one, which is there to remove them.
fn process(how: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    Command::new(std::env::current_exe().unwrap()).args(["--exact", "the_process_that_ends", "--nocapture"]).env(HOW, how).env("TMPDIR", dir.path()).output().unwrap()
}

fn code(o: &Output) -> Option<i32> {
    o.status.code()
}

fn others_ran(o: &Output) -> bool {
    String::from_utf8_lossy(&o.stderr).contains("another exit step")
}

/// Not a test by itself: [`process`] runs it.
#[gpui::test]
fn the_process_that_ends(cx: &mut TestAppContext) {
    let Ok(how) = std::env::var(HOW) else { return };
    extern "C" fn another() {
        eprintln!("another exit step");
    }
    // SAFETY: `another` may run at any time.
    assert_eq!(unsafe { libc::atexit(another) }, 0);
    if how != "as macOS does" {
        cx.update(fini_app::app::end_at_once);
    }
    let dir = tempfile::tempdir().unwrap();
    if how == "the store is busy" {
        let paths = StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
        let store = Arc::new(Store::open(paths, &MemorySecretStore::new()).unwrap());
        let account = AccountId::new("a");
        store.upsert_account(&Account::new(account.clone(), "ana@x.example", ProviderKind::Gmail, Ownership::Mine)).unwrap();
        for t in 0..2 {
            let (store, account) = (store.clone(), account.clone());
            std::thread::spawn(move || {
                for i in 0u64.. {
                    let _ = store.put_state(&account, &format!("{t}-{}", i % 40), &vec![i as u8; 60_000]);
                }
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if how == "a failure" {
        std::process::exit(3);
    }
    cx.quit();
    std::process::exit(0);
}

#[test]
fn plt_12_after_a_quit_no_other_exit_step_runs() {
    let as_macos_does = process("as macOS does");
    assert!(code(&as_macos_does) == Some(0) && others_ran(&as_macos_does), "without Fini's own step they do");
    let fini = process("a quit");
    assert!(code(&fini) == Some(0) && !others_ran(&fini), "{fini:?}");
}

#[test]
fn plt_12_an_end_without_a_quit_keeps_its_code() {
    let failed = process("a failure");
    assert!(code(&failed) == Some(3) && others_ran(&failed), "{failed:?}");
}

/// Sync goes on writing until the process is gone.
#[test]
fn plt_12_a_quit_while_the_store_is_busy_ends_well() {
    for _ in 0..4 {
        let at_once: Vec<_> = (0..4).map(|_| std::thread::spawn(|| process("the store is busy"))).collect();
        for p in at_once {
            let p = p.join().unwrap();
            assert_eq!(code(&p), Some(0), "{p:?}");
        }
    }
}
