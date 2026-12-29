//! Run something, and say where it panicked if it did.
//!
//! What is caught here is told by its place alone, in Fini's log and on
//! standard error: a panic's message can hold what was being worked on, which
//! is mail. A panic that nobody catches is still reported whole.

use std::cell::{Cell, RefCell};
use std::future::{poll_fn, Future};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Once;

thread_local! {
    static PLACE: RefCell<Option<String>> = const { RefCell::new(None) };
    /// How many [`caught_now`] this thread is inside of.
    static CATCHING: Cell<usize> = const { Cell::new(0) };
}

fn note_places() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if CATCHING.try_with(Cell::get).unwrap_or(0) == 0 {
                return before(info);
            }
            let place = info.location().map_or("an unknown place".into(), |l| format!("{}:{}", l.file(), l.line()));
            eprintln!("caught a panic at {place}");
            let _ = PLACE.try_with(|p| *p.borrow_mut() = Some(place));
        }));
    });
}

/// Run `f`, or answer the file and line it panicked at. What `f` was changing
/// is the caller's to put right.
pub fn caught_now<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    note_places();
    CATCHING.with(|c| c.set(c.get() + 1));
    let r = catch_unwind(AssertUnwindSafe(f));
    CATCHING.with(|c| c.set(c.get() - 1));
    r.map_err(|_| PLACE.with(|p| p.borrow_mut().take()).unwrap_or_else(|| "an unknown place".into()))
}

/// [`caught_now`], for what waits.
pub async fn caught<T>(f: impl Future<Output = T>) -> Result<T, String> {
    let mut f = Box::pin(f);
    // The poll that panics is this one, so the place is this thread's.
    poll_fn(move |cx| match caught_now(|| f.as_mut().poll(cx)) {
        Ok(p) => p.map(Ok),
        Err(place) => std::task::Poll::Ready(Err(place)),
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_is_told_by_its_place_and_the_work_after_it_goes_on() {
        let place = caught_now(|| -> u8 { panic!("what was read") }).unwrap_err();
        assert!(place.contains("guard.rs:"), "{place}");
        assert!(!place.contains("what was read"), "{place}");
        assert_eq!(caught_now(|| 7), Ok(7));
    }

    #[test]
    fn one_inside_another_is_told_by_the_inner_and_leaves_the_outer_running() {
        let outer = caught_now(|| {
            let inner = caught_now(|| panic!("inner"));
            (inner.is_err(), CATCHING.with(Cell::get))
        });
        assert_eq!(outer, Ok((true, 1)));
        assert_eq!(CATCHING.with(Cell::get), 0);
    }
}
