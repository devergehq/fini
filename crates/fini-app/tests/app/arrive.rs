//! For tests about something else than quoting: the source of every message
//! that a reply or forward waits for arrives, sealed in a real store and read
//! by compose's own job. The reader keeps the source it has.

use fini_app::compose::{self, engine::Job};
use fini_app::reader;
use fini_app::storage::{installed, Storage};
use fini_app::views::main::model::SharedRef;
use std::cell::RefCell;
use std::sync::Arc;

thread_local! {
    static DIR: RefCell<Option<tempfile::TempDir>> = const { RefCell::new(None) };
}

fn storage() -> Storage {
    if let Some(s) = installed() {
        return s;
    }
    let dir = tempfile::tempdir().unwrap();
    let paths = fini_store::StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = fini_store::Store::open(paths, &fini_core::secret::MemorySecretStore::new()).unwrap();
    let desktop = Arc::new(fini_app::attachments::desktop::RecordingDesktop::default());
    let storage = Storage::new(Arc::new(store), desktop, dir.path().join("dl"));
    let mut had: Box<dyn reader::source::BodySource> = Box::new(reader::source::MemorySource::default());
    reader::configure(|r| std::mem::swap(&mut r.source, &mut had));
    storage.install(None);
    reader::configure(|r| r.source = had);
    DIR.with(|d| *d.borrow_mut() = Some(dir));
    storage
}

pub fn arrive(shared: &SharedRef) {
    let eng = compose::engine(shared);
    let awaited: Vec<_> = eng.borrow().composers.values().filter_map(|c| c.awaits.as_ref()).map(|a| (a.account.clone(), a.message.clone())).collect();
    for (account, id) in &awaited {
        let m = shared.borrow().mailbox.messages.get(id).cloned().expect("the message is listed");
        let raw = reader::state::raw_in_memory(account, id).unwrap_or_else(|| reader::source::synthesise(&m));
        storage().raw.put(id.as_str(), &raw).unwrap();
    }
    // Only the reads run here: what else compose has to do is the test's.
    let rest = {
        let mut e = eng.borrow_mut();
        // A read asked for before the store was there finds nothing.
        e.jobs.retain(|j| !matches!(j, Job::ReadOriginal { .. }));
        let rest = std::mem::take(&mut e.jobs);
        for a in e.composers.values_mut().filter_map(|c| c.awaits.as_mut()) {
            a.stage = compose::whole::Stage::Downloading;
        }
        e.originals_settled(&awaited, &[]);
        rest
    };
    fini_app::integration::runtime::runtime().block_on(compose::pump(&eng));
    eng.borrow_mut().jobs.extend::<Vec<Job>>(rest);
    compose::fill_arrived(shared, &eng);
    assert!(eng.borrow().composers.values().all(|c| c.awaits.is_none()), "every original is here");
}
