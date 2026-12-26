//! A revision: tells whoever keeps a copy of something derived from a store
//! whether the store has changed since.

use std::sync::atomic::{AtomicU64, Ordering};

/// Changes with every [`Rev::bump`]. No two stores ever share one, unless one
/// is an unchanged clone of the other, so a store that is replaced as a whole
/// (restored at launch, say) counts as changed too.
#[derive(Clone, Debug)]
pub struct Rev(u64);

impl Rev {
    pub fn bump(&mut self) {
        *self = Rev::default();
    }

    pub fn id(&self) -> u64 {
        self.0
    }
}

impl Default for Rev {
    fn default() -> Rev {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Rev(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Two stores that hold the same are equal, whatever happened to them before.
impl PartialEq for Rev {
    fn eq(&self, _: &Rev) -> bool {
        true
    }
}
impl Eq for Rev {}
