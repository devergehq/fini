//! Where a test puts its files.

use std::path::PathBuf;

thread_local! {
    static DIR: tempfile::TempDir = tempfile::Builder::new().prefix("fini-test-").tempdir().unwrap();
}

/// This test's own temporary folder. It goes when the test ends, also when it fails.
pub fn dir() -> PathBuf {
    DIR.with(|d| d.path().to_path_buf())
}
