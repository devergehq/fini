//! Writing the file of kept drafts beside the window's thread (REQ-CMP-56,
//! decisions.md D226). A write is a snapshot with a number. It is made ready
//! under a name of its own; only its rename holds the lock, and one that is
//! older than what the file has by then is thrown away. So a write that must
//! be there at once waits for no slow one, and no slow one undoes it.

use super::composer::ComposerId;
use super::engine::{ComposeEngine, Job};
use super::kept::{write_private, File, Sent};
use fini_core::guard::caught_now;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// The newest number the file has; an older write does not land any more.
type Newest = Arc<Mutex<u64>>;

/// What the engine knows of the writes.
#[derive(Default)]
pub(super) struct Writer {
    newest: Newest,
    /// The number given last.
    last: u64,
    /// The number of the write that said last what the file has.
    told: u64,
    /// The one write under way.
    on_way: Option<OnWay>,
    /// Something changed since its snapshot: another follows.
    again: bool,
    /// Revisions whose write failed: not tried again as they are.
    failed: HashMap<ComposerId, u64>,
}

struct OnWay {
    no: u64,
    revs: Vec<(ComposerId, u64)>,
    /// The messages of the Outbox it has.
    sent: Vec<Sent>,
}

/// One snapshot, ready to be written.
pub struct Write {
    no: u64,
    path: PathBuf,
    file: File,
    newest: Newest,
}

impl std::fmt::Debug for Write {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Write({})", self.no)
    }
}

/// `drafts.json` is written as `drafts.<number>.tmp` first.
fn tmp(path: &Path, no: u64) -> PathBuf {
    path.with_extension(format!("{no}.tmp"))
}

/// Remove what a run that ended during a write left beside the file.
pub(super) fn tidy(path: &Path) {
    let (Some(dir), Some(stem)) = (path.parent(), path.file_stem().and_then(|s| s.to_str())) else { return };
    let ours = |name: &str| {
        let Some(mid) = name.strip_prefix(stem).and_then(|n| n.strip_suffix(".tmp")) else { return false };
        mid.is_empty() || mid.strip_prefix('.').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_str().is_some_and(ours) && e.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

impl Write {
    pub(super) fn no(&self) -> u64 {
        self.no
    }

    /// Whether the file has it now; `false`: something newer is there.
    pub(super) fn land(self) -> io::Result<bool> {
        let tmp = tmp(&self.path, self.no);
        let r = self.put(&tmp);
        if !matches!(r, Ok(true)) {
            let _ = std::fs::remove_file(&tmp);
        }
        r
    }

    fn put(&self, tmp: &Path) -> io::Result<bool> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        write_private(tmp, &serde_json::to_vec(&self.file).map_err(io::Error::other)?)?;
        let mut newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        if self.no < *newest {
            return Ok(false);
        }
        std::fs::rename(tmp, &self.path)?;
        *newest = self.no;
        Ok(true)
    }

    /// The same beside the window's thread. It has an answer whatever happens.
    pub(super) async fn land_beside(self) -> Result<bool, String> {
        let left = tmp(&self.path, self.no);
        let work = move || {
            caught_now(|| {
                self.file.stop_for_tests();
                self.land()
            })
        };
        let r = match tokio::task::spawn_blocking(work).await {
            Ok(Ok(r)) => r.map_err(|e| format!("{:?}", e.kind())),
            Ok(Err(place)) => Err(place),
            Err(_) => Err("the work ended".into()),
        };
        if r.is_err() {
            let _ = std::fs::remove_file(left);
        }
        r
    }
}

impl ComposeEngine {
    /// The file is another one, or read again: nothing is on its way to it.
    pub(super) fn new_writer(&mut self) {
        self.writer = Writer::default();
    }

    pub(super) fn writes_wait(&self) -> bool {
        self.writer.on_way.is_some()
    }

    /// The file is to have these, a moment from now. One write is under way
    /// at a time; what comes meanwhile is in the next.
    pub(super) fn write_later(&mut self, ids: Vec<ComposerId>) {
        if self.writer.on_way.is_some() {
            self.writer.again = true;
            return;
        }
        let Some(w) = self.snapshot(&ids) else { return };
        let revs = self.revs(&ids);
        self.kept_revs.extend(revs.iter().copied());
        self.writer.on_way = Some(OnWay { no: w.no, revs, sent: self.sent_here() });
        self.jobs.push(Job::WriteKept(Box::new(w)));
        self.wake();
    }

    /// The file has these when this returns. `gone`: something was taken out
    /// of it, so not even if this fails may an older write land.
    pub(super) fn write_now(&mut self, ids: Vec<ComposerId>, gone: bool) -> io::Result<()> {
        let r = match self.snapshot(&ids) {
            Some(w) => {
                let (no, newest) = (w.no, w.newest.clone());
                let r = w.land().map(|_| ());
                if r.is_err() && gone {
                    *newest.lock().unwrap_or_else(PoisonError::into_inner) = no;
                }
                r
            }
            None => self.remove_file(gone),
        };
        if r.is_ok() {
            self.writer.told = self.writer.last;
            self.writer.again = false;
            let revs = self.revs(&ids);
            for (id, _) in &revs {
                self.writer.failed.remove(id);
            }
            self.kept_revs.extend(revs);
            self.filed = ids.into_iter().collect();
            self.sent_filed = self.sent_here();
        }
        r
    }

    /// Nothing is kept: no file, and no older write that brings one back.
    fn remove_file(&mut self, gone: bool) -> io::Result<()> {
        let Some(path) = &self.kept_file else { return Ok(()) };
        self.writer.last += 1;
        let mut newest = self.writer.newest.lock().unwrap_or_else(PoisonError::into_inner);
        let r = match std::fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
        if r.is_ok() || gone {
            *newest = self.writer.last;
        }
        r
    }

    /// `None`: the file would be empty, or there is none to write.
    fn snapshot(&mut self, ids: &[ComposerId]) -> Option<Write> {
        let path = self.kept_file.clone()?;
        let file = self.file_of(ids)?;
        self.writer.last += 1;
        Some(Write { no: self.writer.last, path, file, newest: self.writer.newest.clone() })
    }

    fn revs(&self, ids: &[ComposerId]) -> Vec<(ComposerId, u64)> {
        ids.iter().filter_map(|id| Some((*id, self.composers.get(id)?.rev))).collect()
    }

    /// Whether the write of this draft, as it is now, failed.
    pub(super) fn write_failed(&self, id: ComposerId, rev: u64) -> bool {
        self.writer.failed.get(&id) == Some(&rev)
    }

    /// The answer of a write beside the window's thread.
    pub(super) fn kept_written(&mut self, no: u64, result: Result<bool, String>) {
        let Some(w) = self.writer.on_way.take_if(|w| w.no == no) else { return };
        let newest = no > self.writer.told;
        match result {
            Ok(true) if newest => {
                self.writer.told = no;
                for (id, _) in &w.revs {
                    self.writer.failed.remove(id);
                }
                self.filed = w.revs.into_iter().map(|(id, _)| id).collect();
                self.sent_filed = w.sent;
                // The Outbox's file may have had its answer first.
                let now = self.sent_here();
                self.writer.again |= self.sent_filed.iter().any(|s| !now.contains(s));
            }
            // Thrown away for one that then failed itself.
            Ok(false) if newest => self.writer.again = true,
            Ok(_) => {}
            Err(why) => {
                tracing::warn!(why, "kept drafts: the file could not be written");
                for (id, rev) in w.revs {
                    if newest && self.kept_revs.get(&id) == Some(&rev) {
                        self.kept_revs.remove(&id);
                        self.writer.failed.insert(id, rev);
                    }
                }
            }
        }
        if std::mem::take(&mut self.writer.again) {
            self.keep_kept();
        }
    }
}
