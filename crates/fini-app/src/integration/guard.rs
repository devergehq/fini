//! What lets sync go on after a panic in one account's part of a pass.
//!
//! - [`Mutex`]: the hub's locks. A panic under one does not poison it: the
//!   window reads the same locks, and would end the app with its next frame.
//! - [`caught`], [`caught_now`]: run something, and say where it panicked.

use futures::FutureExt as _;
use std::cell::RefCell;
use std::convert::Infallible;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{MutexGuard, Once, TryLockError};

/// Someone holds the lock.
#[derive(Debug)]
pub struct Held;

/// A lock that a panic leaves usable. Whoever catches the panic puts right what
/// was being changed under it (`Integration::stopped`).
#[derive(Default)]
pub struct Mutex<T>(std::sync::Mutex<T>);

impl<T> Mutex<T> {
    pub fn new(value: T) -> Self {
        Mutex(std::sync::Mutex::new(value))
    }

    /// It never fails: `lock().unwrap()` reads as it does on the standard lock.
    pub fn lock(&self) -> Result<MutexGuard<'_, T>, Infallible> {
        Ok(self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The lock, unless someone holds it.
    pub fn try_lock(&self) -> Result<MutexGuard<'_, T>, Held> {
        match self.0.try_lock() {
            Ok(g) => Ok(g),
            Err(TryLockError::Poisoned(e)) => Ok(e.into_inner()),
            Err(TryLockError::WouldBlock) => Err(Held),
        }
    }
}

thread_local! {
    static PLACE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Note where each panic is, on its thread. Its message is not kept: it can
/// hold what was being worked on, which is mail.
fn note_places() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let place = info.location().map(|l| format!("{}:{}", l.file(), l.line()));
            let _ = PLACE.try_with(|p| *p.borrow_mut() = place);
            before(info);
        }));
    });
}

fn place() -> String {
    PLACE.with(|p| p.borrow_mut().take()).unwrap_or_else(|| "an unknown place".into())
}

/// Run `f` to its end, or answer the file and line it panicked at.
pub async fn caught<T>(f: impl Future<Output = T>) -> Result<T, String> {
    note_places();
    // The poll that panics is this one, so the place is this thread's.
    AssertUnwindSafe(f).catch_unwind().await.map_err(|_| place())
}

/// [`caught`], for what does not wait.
pub fn caught_now<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    note_places();
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| place())
}
