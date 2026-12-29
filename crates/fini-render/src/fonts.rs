//! The list of the system's fonts (REQ-RDR-40). Reading it takes some 26 ms,
//! many times what an ordinary email takes to lay out, so it is read once and
//! every message gets a copy of its own: what a message does to its copy, no
//! other message sees.

use blitz_dom::{FontContext, BULLET_FONT};
use parley::fontique::{Blob, Collection, CollectionOptions, SourceCache};
use fini_core::guard::caught_now;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};

/// Held while the list is first read, so that a message opened meanwhile
/// waits for the rest of that instead of reading it a second time.
static LIST: Mutex<Option<FontContext>> = Mutex::new(None);

/// The names of the threads that read it, one for each time.
static READERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// How many messages were given their fonts here.
static COPIES: AtomicUsize = AtomicUsize::new(0);

/// Tests: reading the shared list fails.
static BROKEN: AtomicBool = AtomicBool::new(false);

fn list() -> MutexGuard<'static, Option<FontContext>> {
    LIST.lock().unwrap_or_else(|e| e.into_inner())
}

/// The system's fonts and Blitz's own for list bullets, as Blitz reads them
/// for a document that is given none. Not `shared`: that would let one
/// document's fonts reach the others.
fn read() -> FontContext {
    READERS.lock().unwrap_or_else(|e| e.into_inner()).push(std::thread::current().name().unwrap_or_default().into());
    let mut f = FontContext { source_cache: SourceCache::new_shared(), collection: Collection::new(CollectionOptions { shared: false, system_fonts: true }) };
    f.collection.register_fonts(Blob::new(Arc::new(BULLET_FONT) as _), None);
    f
}

fn read_shared() -> Option<FontContext> {
    let r = caught_now(|| {
        assert!(!BROKEN.load(SeqCst), "broken by a test");
        read()
    });
    if r.is_err() {
        tracing::error!("fonts: the system's fonts could not be read for all messages");
    }
    r.ok()
}

/// A message's own copy. When the shared list cannot be read, the message
/// reads one for itself.
pub(crate) fn copy() -> FontContext {
    COPIES.fetch_add(1, SeqCst);
    let mut l = list();
    if l.is_none() {
        *l = read_shared();
    }
    let copy = l.clone();
    drop(l);
    copy.unwrap_or_else(read)
}

/// Read the list beside the window, before the first message needs it.
pub fn prepare() {
    beside(|| {
        let mut l = list();
        if l.is_none() {
            *l = read_shared();
        }
    });
}

/// Fonts were installed or removed: read the list again beside the window.
/// Messages opened from then on use it. A list never read needs nothing, and
/// one that cannot be read leaves the old one. Many changes in a row are read
/// once now and once when they are over.
pub fn changed() {
    static WANTED: AtomicBool = AtomicBool::new(false);
    static READING: Mutex<()> = Mutex::new(());
    if WANTED.swap(true, SeqCst) {
        return;
    }
    beside(|| {
        let _one = READING.lock().unwrap_or_else(|e| e.into_inner());
        WANTED.store(false, SeqCst);
        if list().is_none() {
            return;
        }
        if let Some(new) = read_shared() {
            *list() = Some(new);
        }
    });
}

/// Reads that were asked for and are not over.
static BESIDE: AtomicUsize = AtomicUsize::new(0);

fn beside(f: fn()) {
    BESIDE.fetch_add(1, SeqCst);
    let run = move || {
        let r = caught_now(f);
        BESIDE.fetch_sub(1, SeqCst);
        drop(r);
    };
    if let Err(e) = std::thread::Builder::new().name("fini-fonts".into()).spawn(run) {
        BESIDE.fetch_sub(1, SeqCst);
        tracing::warn!(error = %e, "fonts: not read beside the window");
    }
}

/// The thread of each time the list was read since the start (tests).
#[doc(hidden)]
pub fn readers() -> Vec<String> {
    READERS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// How many messages were given their fonts here (tests). One that was not
/// has made Blitz read a list, which `readers` does not know of.
#[doc(hidden)]
pub fn copies() -> usize {
    COPIES.load(SeqCst)
}

/// Make reading the shared list fail (tests).
#[doc(hidden)]
pub fn break_it(broken: bool) {
    BROKEN.store(broken, SeqCst);
}

/// Forget the list, as if none had been read yet, once nobody is reading (tests).
#[doc(hidden)]
pub fn forget() {
    while BESIDE.load(SeqCst) > 0 {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    *list() = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use parley::fontique::{FontInfoOverride, GenericFamily};

    /// A message cannot change the fonts of the next one: not by a font named
    /// like the system's, nor by what a generic family means.
    #[test]
    fn rdr_40_a_font_on_one_copy_reaches_no_other() {
        let look = |c: &mut FontContext| {
            let named = c.collection.family_by_name("Helvetica").map(|f| f.fonts().len());
            let sans: Vec<_> = c.collection.generic_families(GenericFamily::SansSerif).collect();
            (named, c.collection.family_by_name("Mail Font").is_some(), sans, c.collection.family_names().count())
        };
        let (mut one, mut other) = (copy(), copy());
        let before = look(&mut other);
        for name in ["Helvetica", "Mail Font"] {
            one.collection.register_fonts(Blob::new(Arc::new(BULLET_FONT) as _), Some(FontInfoOverride { family_name: Some(name), ..Default::default() }));
        }
        let mine: Vec<_> = one.collection.family_id("Mail Font").into_iter().collect();
        one.collection.set_generic_families(GenericFamily::SansSerif, mine.into_iter());
        assert_ne!(look(&mut one), before);
        assert_eq!(look(&mut other), before);
        assert_eq!(look(&mut copy()), before);
    }
}
