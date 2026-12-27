//! Message sources that belong to no message on this Mac (REQ-SEC-29), left
//! by a removal or a delete that did not get to them. They go some seconds
//! after a launch, on a thread of their own, without a word.
//!
//! A source is only deleted when the store says, twice, that no account has
//! its message. What cannot be known for sure is left for another launch.

use fini_core::ids::AccountId;
use fini_render::rawcache::{RawFile, RawSourceCache};
use fini_store::{Store, StoreError};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// The launch comes first.
const AFTER: Duration = Duration::from_secs(15);
/// Files looked up again, then deleted, at a time.
const BATCH: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swept {
    /// An account in Settings is not fully in the store: its first sync or a
    /// resync is not done, or the store does not know it.
    NotNow,
    Done { files: usize, deleted: usize, failed: usize },
}

/// Delete the sources written before `before` whose message no account has.
/// `accounts` are the ones in Settings, signed in or not.
pub fn sweep(store: &Store, raw: &RawSourceCache, accounts: &[AccountId], before: SystemTime) -> Result<Swept, StoreError> {
    for a in accounts {
        if !fini_sync::durable::fully_synced(store, a)? {
            return Ok(Swept::NotNow);
        }
    }
    // The files first: a message that comes in after this has its row before
    // it has a file, and its file is not in the list.
    let files = raw.files()?;
    let all = files.len();
    let ids = fini_sync::durable::all_message_ids(store)?;
    let loose: Vec<RawFile> = files.into_iter().filter(|f| f.modified < before && (f.unfinished || !ids.contains(&f.message_id))).collect();
    drop(ids);
    let (mut deleted, mut failed) = (0, 0);
    for batch in loose.chunks(BATCH) {
        let held = fini_sync::durable::held_ids(store, batch.iter().map(|f| f.message_id.as_str()))?;
        for f in batch.iter().filter(|f| f.unfinished || !held.contains(&f.message_id)) {
            match delete_if_old(f, before) {
                Ok(true) => deleted += 1,
                Ok(false) => {}
                Err(_) => failed += 1,
            }
        }
    }
    Ok(Swept::Done { files: all, deleted, failed })
}

/// `false`: it is gone, or was written again meanwhile.
fn delete_if_old(f: &RawFile, before: SystemTime) -> std::io::Result<bool> {
    let r = std::fs::symlink_metadata(&f.path).and_then(|m| m.modified()).and_then(|at| if at < before { std::fs::remove_file(&f.path).map(|_| true) } else { Ok(false) });
    match r {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        r => r,
    }
}

/// [`sweep`] once, a while after this launch.
pub fn later(store: Arc<Store>, raw: Arc<RawSourceCache>, accounts: Vec<AccountId>) {
    let launch = SystemTime::now();
    let _ = crate::integration::runtime::spawn(async move {
        tokio::time::sleep(AFTER).await;
        let _ = tokio::task::spawn_blocking(move || {
            let started = std::time::Instant::now();
            match sweep(&store, &raw, &accounts, launch) {
                Ok(Swept::NotNow) => tracing::info!("sources of no message: not looked at, mail is still loading"),
                Ok(Swept::Done { files, deleted, failed }) => {
                    tracing::info!(files, deleted, failed, ms = started.elapsed().as_millis() as u64, "sources of no message: looked at")
                }
                Err(e) => tracing::warn!(error = %e, "sources of no message: not looked at to the end"),
            }
        })
        .await;
    });
}
