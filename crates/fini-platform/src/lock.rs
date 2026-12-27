//! `writer.lock` (14 Process model, D85): the app holds an exclusive `flock` on
//! `<store dir>/writer.lock` for its whole life; `fini-sendd` tries it non-blocking and exits
//! at once if the app holds it. `fini-store` and `fini-sendd` both use this type.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const LOCK_FILE: &str = "writer.lock";
/// How long the app waits at launch, for a Fini that is ending or a
/// `fini-sendd` run, before a small window says so (Process model, "Hand-over").
/// Just past the 5 s an ending Fini may take to save drafts.
pub const HANDOVER_LINE_AFTER: Duration = Duration::from_secs(6);

/// An exclusive hold on `writer.lock`. Released when dropped.
#[derive(Debug)]
pub struct WriterLock {
    file: File,
    path: PathBuf,
}

impl Drop for WriterLock {
    /// Closing the file is not enough: `flock` belongs to the open file, and a
    /// child process being started at that moment holds a copy of it until it
    /// runs its own program. If this fails, closing the file still frees the
    /// lock once no copy is left.
    fn drop(&mut self) {
        if let Err(e) = sys::unlock(&self.file) {
            tracing::warn!(error = %e, "writer.lock: not released at once");
        }
    }
}

impl WriterLock {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Takes the lock without blocking. `Ok(None)` means another holder has it.
    pub fn try_acquire(store_dir: &Path) -> std::io::Result<Option<WriterLock>> {
        std::fs::create_dir_all(store_dir)?;
        let path = store_dir.join(LOCK_FILE);
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)?;
        if sys::try_lock_exclusive(&file)? {
            Ok(Some(WriterLock { file, path }))
        } else {
            Ok(None)
        }
    }

    /// Retries until `timeout`, calling `waiting` once if the first try fails. It blocks the
    /// thread; the app waits without blocking (`fini_app::launch::handover`).
    pub fn acquire_within(
        store_dir: &Path,
        timeout: Duration,
        mut waiting: impl FnMut(),
    ) -> std::io::Result<Option<WriterLock>> {
        let start = Instant::now();
        let mut told = false;
        loop {
            if let Some(lock) = Self::try_acquire(store_dir)? {
                return Ok(Some(lock));
            }
            if !told {
                waiting();
                told = true;
            }
            if start.elapsed() >= timeout {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(unix)]
mod sys {
    use std::fs::File;
    use std::os::fd::AsRawFd;

    pub fn try_lock_exclusive(file: &File) -> std::io::Result<bool> {
        // SAFETY: valid fd.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
            Ok(false)
        } else {
            Err(err)
        }
    }

    pub fn unlock(file: &File) -> std::io::Result<()> {
        // SAFETY: valid fd.
        match unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        }
    }
}

#[cfg(not(unix))]
mod sys {
    use std::fs::File;

    pub fn try_lock_exclusive(file: &File) -> std::io::Result<bool> {
        match file.try_lock() {
            Ok(()) => Ok(true),
            Err(std::fs::TryLockError::WouldBlock) => Ok(false),
            Err(std::fs::TryLockError::Error(e)) => Err(e),
        }
    }

    pub fn unlock(file: &File) -> std::io::Result<()> {
        file.unlock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plt_25_writer_lock_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let held = WriterLock::try_acquire(dir.path()).unwrap().expect("first holder");
        assert!(WriterLock::try_acquire(dir.path()).unwrap().is_none());
        drop(held);
        assert!(WriterLock::try_acquire(dir.path()).unwrap().is_some());
    }

    /// A child process being started holds a copy of every open file until it
    /// runs its own program. The lock belongs to the open file, not to our
    /// handle on it, so it must be given up, not only closed.
    #[test]
    fn plt_25_writer_lock_is_released_while_a_copy_of_its_file_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let held = WriterLock::try_acquire(dir.path()).unwrap().expect("first holder");
        let copy = held.file.try_clone().unwrap();
        assert!(WriterLock::try_acquire(dir.path()).unwrap().is_none(), "held");
        drop(held);
        assert!(WriterLock::try_acquire(dir.path()).unwrap().is_some(), "free, although a copy is open");
        drop(copy);
    }

    #[test]
    fn plt_25_app_waits_for_running_sendd_then_takes_lock() {
        let dir = tempfile::tempdir().unwrap();
        let sendd = WriterLock::try_acquire(dir.path()).unwrap().unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(sendd);
        });
        let mut shown = 0;
        let lock = WriterLock::acquire_within(dir.path(), Duration::from_secs(30), || shown += 1).unwrap();
        releaser.join().unwrap();
        assert!(lock.is_some());
        assert_eq!(shown, 1, "told once that it waits");
    }
}
