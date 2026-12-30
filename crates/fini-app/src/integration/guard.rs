//! What lets sync go on after a panic in one account's part of a pass.
//!
//! - [`Mutex`]: the hub's locks. A panic under one does not poison it: the
//!   window reads the same locks, and would end the app with its next frame.
//! - [`caught`], [`caught_now`]: run something, and say where it panicked.

pub use fini_core::guard::{caught, caught_now};
use std::convert::Infallible;
use std::sync::{MutexGuard, TryLockError};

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
