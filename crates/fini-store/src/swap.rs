//! Another store takes the place of `fini.db` (decisions.md D271).
//!
//! A note beside the store says what is under way. Every start of the app reads it before
//! anything opens `fini.db` ([`settle`]) and finishes what it says, or takes it back. The new
//! store is complete before anything old moves, and gets the name last. Nothing that is there
//! is ever replaced: a name that is taken stops the swap.
//!
//! The old store goes into a folder `set-aside-N` with its log files, all under their own
//! names, so it can be opened there.

use crate::keys::{self, StoreKeys};
use crate::{blob, schema, StoreError, StorePaths, DB_FILE};
use fini_core::secret::{SecretKey, SecretKind, SecretStore};
use fini_platform::lock::WriterLock;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

const NOTE: &str = "store-swap.json";
const ASIDE: &str = "set-aside-";
/// At the end of a folder's name: nobody needs it any more.
const OLD: &str = ".old";
const VERSION: u32 = 1;
/// The log files first: without a key `fini.db` opens for nobody, so nobody opens it without
/// its log in between.
const FILES: [&str; 3] = ["fini.db-wal", "fini.db-shm", DB_FILE];
/// Sealed with the old store's key. Their names don't say so.
const CACHES: [&str; 2] = ["raw", "blobs"];

/// What takes the place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Swap {
    /// An empty store with a key of its own.
    StartAgain,
    /// This file in the store's folder, under the same key: complete, and read back.
    Repaired { new: PathBuf },
}

/// How a swap stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settled {
    /// There was none.
    Nothing,
    /// The new store is in use.
    Done,
    /// The old store is back.
    Back,
    /// It could not be finished or taken back. The next start tries again; until then no
    /// store opens.
    Waits,
}

/// A change to the disk or the Keychain that is about to be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Note,
    AddKey,
    NewStore,
    Folder,
    Move,
    Sync,
    /// The repaired file is open under the store's name, to be read whole.
    Check,
    Delete,
    DeleteKey,
}

/// Asked before every [`Step`]. An error is as if the disk had refused it: a test ends the
/// process there.
pub type Before<'a> = &'a dyn Fn(Step, &Path) -> io::Result<()>;

/// Nothing in the way.
pub fn go(_: Step, _: &Path) -> io::Result<()> {
    Ok(())
}

/// Which swap a note is of, and what only that one needs. In the file its fields stand among
/// the note's own, and `what` has its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "kebab-case")]
enum What {
    StartAgain {
        /// The name of the new store's key.
        key: String,
        /// The old store's, by name: they are under its key.
        caches: Vec<String>,
    },
    /// The key and the caches stay.
    Repair {
        /// The repaired file's inode: under any name it is the same file.
        new_file: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct OldFile {
    name: String,
    size: u64,
    /// Nanoseconds since 1970.
    modified: u64,
    /// Its inode: a copy of it is another file.
    file: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Note {
    v: u32,
    #[serde(flatten)]
    what: What,
    /// From here on every start goes back, whatever it finds.
    back: bool,
    aside: String,
    /// In the order they move.
    files: Vec<OldFile>,
    /// Folders with a store that another version of Fini made or changed in between.
    others: Vec<String>,
    new: String,
}

impl Note {
    /// The caches that go aside with the store.
    fn caches(&self) -> &[String] {
        match &self.what {
            What::StartAgain { caches, .. } => caches,
            What::Repair { .. } => &[],
        }
    }
}

fn stamp(name: &str, p: &Path) -> io::Result<OldFile> {
    let m = p.metadata()?;
    let modified = m.modified()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    #[cfg(unix)]
    let file = std::os::unix::fs::MetadataExt::ino(&m);
    #[cfg(not(unix))]
    let file = 0;
    Ok(OldFile { name: name.into(), size: m.len(), modified, file })
}

/// Whether something has this name, a link that leads nowhere too.
fn there(p: &Path) -> io::Result<bool> {
    match p.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Rename, but never in place of something.
#[cfg(target_os = "macos")]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(io::Error::other);
    let (from, to) = (c(from)?, c(to)?);
    // SAFETY: two valid C strings.
    match unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "macos"))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    if there(to)? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

fn gone(r: io::Result<()>) -> io::Result<()> {
    r.or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

/// The number in a name that [`begin`] gave.
fn number(name: &str) -> Option<u32> {
    let n = name.strip_prefix(ASIDE)?.parse::<u32>().ok()?;
    (name == format!("{ASIDE}{n}")).then_some(n)
}

/// The folders in `dir` whose name is one that `ours` knows.
fn folders(dir: &Path, ours: impl Fn(&str) -> bool) -> io::Result<Vec<PathBuf>> {
    let all = match std::fs::read_dir(dir) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut out = vec![];
    for e in all {
        let e = e?;
        if e.file_name().to_str().is_some_and(&ours) && e.file_type()?.is_dir() {
            out.push(e.path());
        }
    }
    out.sort();
    Ok(out)
}

fn is_aside(name: &str) -> bool {
    number(name).is_some()
}

fn is_old(name: &str) -> bool {
    name.strip_suffix(OLD).is_some_and(is_aside)
}

/// The log of a store file: SQLite finds it by this name.
pub(crate) fn log_of(db: &Path) -> PathBuf {
    let mut p = db.as_os_str().to_owned();
    p.push("-wal");
    p.into()
}

/// A store key's item: the usual one has no name.
fn is_store_key(k: &SecretKey) -> bool {
    k.kind == SecretKind::CacheRootKey && k.account.is_none()
}

struct Work<'a> {
    paths: &'a StorePaths,
    secrets: &'a dyn SecretStore,
    before: Before<'a>,
}

impl Work<'_> {
    fn at(&self, name: &str) -> PathBuf {
        self.paths.data_dir.join(name)
    }
    fn note(&self) -> PathBuf {
        self.at(NOTE)
    }

    // ---- single steps ----

    fn sync(&self, p: &Path) -> io::Result<()> {
        (self.before)(Step::Sync, p)?;
        #[cfg(test)]
        if tests::NO_DISK.get() {
            return Ok(());
        }
        // On macOS this is F_FULLFSYNC: the disk has it, not only its cache.
        std::fs::File::open(p)?.sync_all()
    }

    fn write(&self, n: &Note) -> io::Result<()> {
        let beside = self.note().with_extension("json.new");
        (self.before)(Step::Note, &self.note())?;
        std::fs::write(&beside, serde_json::to_vec_pretty(n).map_err(io::Error::other)?)?;
        blob::set_mode(&beside, 0o600)?;
        self.sync(&beside)?;
        (self.before)(Step::Note, &self.note())?;
        std::fs::rename(&beside, self.note())?;
        self.sync(&self.paths.data_dir)
    }

    fn delete(&self, p: &Path) -> io::Result<()> {
        if there(p)? {
            (self.before)(Step::Delete, p)?;
            gone(std::fs::remove_file(p))?;
        }
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        (self.before)(Step::Move, from)?;
        rename_new(from, to)
    }

    fn folder(&self, p: &Path) -> io::Result<()> {
        if !there(p)? {
            (self.before)(Step::Folder, p)?;
            std::fs::create_dir_all(p)?;
            blob::set_mode(p, 0o700)?;
        }
        Ok(())
    }

    fn sync_folders(&self, n: &Note) -> io::Result<()> {
        for base in [&self.paths.data_dir, &self.paths.cache_dir] {
            let aside = base.join(&n.aside);
            if aside.is_dir() {
                self.sync(&aside)?;
            }
            if base.is_dir() {
                self.sync(base)?;
            }
        }
        Ok(())
    }

    // ---- what is where ----

    fn key(&self, n: &Note) -> Option<SecretKey> {
        match &n.what {
            What::StartAgain { key, .. } => Some(SecretKey::cache_root().named(key.as_str())),
            What::Repair { .. } => None,
        }
    }

    /// Does the key in this item open `db` with this log? Neither is changed.
    fn opens(&self, item: &SecretKey, db: &Path, log: &Path) -> Result<bool, StoreError> {
        match self.secrets.get(item)? {
            Some(v) if v.len() == 32 => keys::opens(db, log, &self.paths.data_dir, &StoreKeys::derive(v.expose())),
            Some(_) => Ok(false),
            None => Ok(false),
        }
    }

    /// Something old has moved.
    fn moved(&self, n: &Note) -> io::Result<bool> {
        for folder in n.others.iter().chain([&n.aside]) {
            for f in FILES {
                if there(&self.at(folder).join(f))? {
                    return Ok(true);
                }
            }
        }
        for c in n.caches() {
            if there(&self.paths.cache_dir.join(&n.aside).join(c))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Is `fini.db` the new store? A start that was cut off may have named it already.
    fn named(&self, n: &Note) -> Result<bool, StoreError> {
        let db = self.paths.db();
        if !there(&db)? {
            return Ok(false);
        }
        match &n.what {
            What::StartAgain { key, .. } => self.opens(&SecretKey::cache_root().named(key.as_str()), &db, &log_of(&db)),
            What::Repair { new_file } => Ok(*new_file == stamp(DB_FILE, &db)?.file),
        }
    }

    /// Another version of Fini, which doesn't know the note, used `fini.db` after its log was
    /// set aside: the two don't belong together any more.
    fn used_without_its_log(&self, n: &Note) -> io::Result<bool> {
        let aside = self.at(&n.aside);
        if there(&aside.join(DB_FILE))? || !there(&self.paths.db())? {
            return Ok(false);
        }
        let (mut log, mut another) = (false, false);
        for f in &FILES[..2] {
            let set_aside = there(&aside.join(f))?;
            log |= set_aside;
            another |= set_aside && there(&self.at(f))?;
        }
        Ok(log && (another || !self.as_noted(n, DB_FILE)?))
    }

    /// Something else has the store's name, or a log does. All of it goes into a folder of
    /// its own, which the note names first: a start that is cut off goes on with the same one.
    fn make_room(&self, n: &mut Note) -> io::Result<()> {
        let begun = match n.others.last() {
            Some(o) => !there(&self.at(o).join(DB_FILE))?,
            None => false,
        };
        if !begun {
            n.others.push(self.free(n)?);
            self.write(n)?;
        }
        let name = n.others.last().expect("there is one now").clone();
        let to = self.at(&name);
        self.folder(&to)?;
        if let What::StartAgain { caches, .. } = &n.what {
            // Its caches too: they are under its own key, and their names don't say so.
            let (aside, to) = (self.paths.cache_dir.join(&n.aside), self.paths.cache_dir.join(&name));
            for c in CACHES {
                let here = self.paths.cache_dir.join(c);
                let its_own = there(&aside.join(c))? || !caches.iter().any(|o| o == c);
                if its_own && there(&here)? {
                    self.folder(&to)?;
                    self.rename(&here, &to.join(c))?;
                }
            }
            if there(&to)? {
                self.sync(&to)?;
                self.sync(&self.paths.cache_dir)?;
            }
        }
        for f in FILES {
            if there(&self.at(f))? {
                self.rename(&self.at(f), &to.join(f))?;
            }
        }
        self.sync(&to)?;
        self.sync(&self.paths.data_dir)
    }

    fn any_here(&self) -> io::Result<bool> {
        for f in FILES {
            if there(&self.at(f))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The first name that no set-aside folder has.
    fn free(&self, n: &Note) -> io::Result<String> {
        for i in 1.. {
            let name = format!("{ASIDE}{i}");
            let mut taken = name == n.aside || n.others.contains(&name);
            for base in [&self.paths.data_dir, &self.paths.cache_dir] {
                taken |= there(&base.join(&name))? || there(&base.join(format!("{name}{OLD}")))?;
            }
            if !taken {
                return Ok(name);
            }
        }
        unreachable!("the numbers don't end")
    }

    // ---- the ways ----

    /// The new store and its key. What an earlier start left unfinished is made anew: it
    /// holds nothing.
    fn make(&self, n: &Note) -> Result<(), StoreError> {
        let Some(item) = self.key(n) else {
            return if there(&self.at(&n.new))? { Ok(()) } else { Err(StoreError::Other("the repaired file is gone".into())) };
        };
        let keys = match self.secrets.get(&item)? {
            Some(v) => v,
            None => {
                let v = keys::new_root()?;
                (self.before)(Step::AddKey, &self.paths.data_dir)?;
                if !self.secrets.add(&item, &v)? {
                    return Err(keys::disagrees());
                }
                v
            }
        };
        let new = self.at(&n.new);
        self.delete_new(n)?;
        (self.before)(Step::NewStore, &new)?;
        let mut c = schema::open_keyed(&new, &StoreKeys::derive(keys.expose()))?;
        schema::migrate(&mut c)?;
        blob::set_mode(&new, 0o600)?;
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        c.close().map_err(|(_, e)| e)?;
        self.sync(&new)?;
        self.sync(&self.paths.data_dir)?;
        Ok(())
    }

    fn delete_new(&self, n: &Note) -> io::Result<()> {
        for end in ["-wal", "-shm", "-journal", ""] {
            self.delete(&self.at(&format!("{}{end}", n.new)))?;
        }
        Ok(())
    }

    fn forward(&self, n: &mut Note) -> Result<Settled, StoreError> {
        if !self.named(n)? {
            self.make(n)?;
            let aside = self.at(&n.aside);
            self.folder(&aside)?;
            // One that [`Self::make_room`] had begun to move.
            let begun = match n.others.last() {
                Some(o) => there(&self.at(o))? && !there(&self.at(o).join(DB_FILE))?,
                None => false,
            };
            if begun || self.used_without_its_log(n)? {
                self.make_room(n)?;
            } else if !there(&aside.join(DB_FILE))? {
                for f in FILES {
                    if there(&self.at(f))? {
                        self.rename(&self.at(f), &aside.join(f))?;
                    }
                }
            }
            for c in n.caches() {
                let to = self.paths.cache_dir.join(&n.aside);
                self.folder(&to)?;
                if there(&self.paths.cache_dir.join(c))? && !there(&to.join(c))? {
                    self.rename(&self.paths.cache_dir.join(c), &to.join(c))?;
                }
            }
            // Beside the new store another one's log would be taken for its own.
            if self.any_here()? {
                self.make_room(n)?;
            }
            self.sync_folders(n)?;
            self.rename(&self.at(&n.new), &self.paths.db())?;
            self.sync(&self.paths.data_dir)?;
        }
        if matches!(n.what, What::Repair { .. }) {
            // The Keychain's answer, or its silence, says nothing about the file: an error.
            if !self.whole(&self.paths.db())? {
                return self.back(n);
            }
            // The old set is not needed from here on. It goes at once, not at the next start:
            // the file was read whole before the swap too, and the disk had it before it got
            // the name.
            let aside = self.at(&n.aside);
            if there(&aside)? {
                self.rename(&aside, &self.at(&format!("{}{OLD}", n.aside)))?;
                self.sync(&self.paths.data_dir)?;
            }
        }
        self.note_goes()?;
        self.delete_old();
        Ok(Settled::Done)
    }

    /// Old sets that a repair left. One that can't be deleted stops nobody: every start tries
    /// again.
    fn delete_old(&self) {
        let all = folders(&self.paths.data_dir, is_old).and_then(|all| {
            all.iter().try_for_each(|f| {
                (self.before)(Step::Delete, f)?;
                std::fs::remove_dir_all(f)
            })
        });
        if let Err(e) = all {
            tracing::warn!(error = %e.kind(), "store: an old set of files could not be deleted");
        }
    }

    /// The old store takes its name again, and only then does anything new go.
    fn back(&self, n: &mut Note) -> Result<Settled, StoreError> {
        n.back = true;
        self.write(n)?;
        let aside = self.at(&n.aside);
        if self.named(n)? {
            // Its log first: beside the old store it would be taken for that one's.
            for f in &FILES[..2] {
                self.delete(&self.at(f))?;
            }
            self.rename(&self.paths.db(), &self.at(&n.new))?;
        } else if there(&aside.join(DB_FILE))? && self.any_here()? {
            self.make_room(n)?;
        }
        let used = self.used_without_its_log(n)?;
        for f in FILES.iter().rev() {
            if !there(&aside.join(f))? {
                continue;
            }
            if *f != DB_FILE && (used || !self.as_noted(n, DB_FILE)?) {
                // A log is of one state of its store: beside another it would spoil it.
                if matches!(n.what, What::StartAgain { .. }) && there(&self.paths.db())? {
                    // The store has been in use without it. It stays aside.
                    continue;
                }
                return Err(StoreError::Other("fini.db has changed since its log was set aside".into()));
            }
            self.rename(&aside.join(f), &self.at(f))?;
        }
        for c in n.caches() {
            let (here, from) = (self.paths.cache_dir.join(c), self.paths.cache_dir.join(&n.aside).join(c));
            if there(&from)? && !there(&here)? {
                self.rename(&from, &here)?;
            }
        }
        self.sync_folders(n)?;
        self.take_away(n)?;
        Ok(Settled::Back)
    }

    /// The new file, its key and the note go. All that is old is in its place.
    fn take_away(&self, n: &Note) -> Result<(), StoreError> {
        self.delete_new(n)?;
        // One that is no use to any store would hide that the old store's is missing (D270).
        if let Some(k) = self.key(n) {
            if self.secrets.get(&k)?.is_some() {
                (self.before)(Step::DeleteKey, &self.paths.data_dir)?;
                self.secrets.delete(&k)?;
            }
        }
        for base in [&self.paths.data_dir, &self.paths.cache_dir] {
            let aside = base.join(&n.aside);
            // Only an empty one: nothing that is in it is lost.
            if aside.is_dir() && std::fs::read_dir(&aside)?.next().is_none() {
                (self.before)(Step::Delete, &aside)?;
                std::fs::remove_dir(&aside)?;
            }
        }
        self.note_goes()?;
        Ok(())
    }

    /// The end of a swap. Without the note a store opens, so a disk that only fails to confirm
    /// it stops nobody: if the note is there again after a power cut, a start settles it.
    fn note_goes(&self) -> io::Result<()> {
        self.delete(&self.note())?;
        if let Err(e) = self.sync(&self.paths.data_dir) {
            tracing::warn!(error = %e.kind(), "store: the end of the swap is not confirmed by the disk");
        }
        Ok(())
    }

    fn as_noted(&self, n: &Note, name: &str) -> io::Result<bool> {
        let Some(f) = n.files.iter().find(|f| f.name == name) else { return Ok(false) };
        let here = self.at(name);
        Ok(there(&here)? && stamp(name, &here)? == *f)
    }

    /// Is a key of another name than the note's there that opens the old `fini.db`?
    fn old_key_is_back(&self, n: &Note) -> Result<bool, StoreError> {
        let aside = self.at(&n.aside).join(DB_FILE);
        let old = if there(&aside)? { aside } else { self.paths.db() };
        // Its log may have moved without it.
        let moved = log_of(&self.at(&n.aside).join(DB_FILE));
        let log = if there(&moved)? { moved } else { log_of(&self.paths.db()) };
        let new = self.key(n);
        for k in self.secrets.keys()?.into_iter().filter(|k| is_store_key(k) && Some(k) != new.as_ref()) {
            if self.secrets.get(&k)?.is_none() {
                return Err(keys::disagrees());
            }
            if self.opens(&k, &old, &log)? {
                return Ok(true);
            }
        }
        // The same question in the other way (D270).
        if self.secrets.get(&SecretKey::cache_root())?.is_some() && !self.secrets.keys()?.contains(&SecretKey::cache_root()) {
            return Err(keys::disagrees());
        }
        Ok(false)
    }

    /// Every page of a repaired file, against its seal and its structure. `Ok(false)`: the
    /// file is at fault.
    fn whole(&self, db: &Path) -> Result<bool, StoreError> {
        let c = match StoreKeys::find(self.secrets, db).and_then(|keys| schema::open_keyed(db, &keys)) {
            Ok(c) => c,
            Err(StoreError::WrongKey) => return Ok(false),
            Err(e) if e.is_bad_read() => return Ok(false),
            Err(e) => return Err(e),
        };
        (self.before)(Step::Check, db)?;
        let bad = |e: rusqlite::Error| match StoreError::from(e) {
            e if e.is_bad_read() => Ok(false),
            e => Err(e),
        };
        let seals = c.prepare("PRAGMA cipher_integrity_check").and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>());
        match seals {
            Ok(faults) if !faults.is_empty() => return Ok(false),
            Ok(_) => {}
            Err(e) => return bad(e),
        }
        match c.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0)) {
            Ok(s) if s == "ok" => {}
            Ok(_) => return Ok(false),
            Err(e) => return bad(e),
        }
        match c.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0)) {
            Ok(v) => Ok(v as usize == schema::MIGRATIONS.len()),
            Err(e) => bad(e),
        }
    }

    fn run(&self, n: &mut Note) -> Result<Settled, StoreError> {
        // Cut off after the old set was given up. Until the note is gone it is needed.
        let (aside, old) = (self.at(&n.aside), self.at(&format!("{}{OLD}", n.aside)));
        if there(&old)? && !there(&aside)? {
            self.rename(&old, &aside)?;
        }
        let back = n.back
            || match n.what {
                What::StartAgain { .. } => self.old_key_is_back(n)?,
                // The repaired file is gone.
                What::Repair { .. } => !self.named(n)? && !there(&self.at(&n.new))?,
            };
        if back { self.back(n) } else { self.forward(n) }
    }

    fn end(&self, n: &Note, r: Result<Settled, StoreError>) -> Result<Settled, StoreError> {
        match r {
            // Nothing is deleted while the Keychain can't be asked.
            Err(e @ StoreError::Secret(_)) => Err(e),
            Err(e) if !self.moved(n)? && !self.named(n)? => {
                tracing::error!(error = %e.without_path(), "store: the swap did not begin, nothing has moved");
                self.take_away(n)?;
                Err(e)
            }
            Err(e) => {
                tracing::error!(error = %e.without_path(), "store: the swap waits for the next start");
                Ok(Settled::Waits)
            }
            r => r,
        }
    }
}

/// Is a swap under way? Then no store opens before [`settle`].
pub(crate) fn under_way(paths: &StorePaths) -> io::Result<bool> {
    there(&paths.data_dir.join(NOTE))
}

/// Is there a store whose key is missing (D270)? An error: it can't be told.
pub fn key_is_missing(paths: &StorePaths, secrets: &dyn SecretStore) -> Result<bool, StoreError> {
    match StoreKeys::find(secrets, &paths.db()) {
        Ok(_) => Ok(false),
        Err(StoreError::KeyMissing) => Ok(true),
        Err(e) => Err(e),
    }
}

/// Put another store in the place of `fini.db`. Nobody has it open: `_held` is the proof.
///
/// Start Again: only while the store's key is missing (D270). Otherwise nothing changes, and
/// this says what opening the store would say, or [`Settled::Back`] if it opens.
/// An error: nothing has moved, and all that is new is gone again.
pub fn begin(paths: &StorePaths, secrets: &dyn SecretStore, _held: &WriterLock, what: Swap, before: Before) -> Result<Settled, StoreError> {
    if under_way(paths)? {
        return settle(paths, secrets, _held, before);
    }
    let w = Work { paths, secrets, before };
    let (what, new) = match what {
        Swap::StartAgain => {
            match StoreKeys::find(secrets, &paths.db()) {
                Err(StoreError::KeyMissing) => {}
                Err(e) => return Err(e),
                Ok(k) if keys::opens(&paths.db(), &log_of(&paths.db()), &paths.data_dir, &k)? => return Ok(Settled::Back),
                Ok(_) => return Err(StoreError::WrongKey),
            }
            // Never one that another store's key has, or had: that key can come back.
            let mut name = [0u8; 4];
            getrandom::fill(&mut name).map_err(|e| StoreError::Random(e.to_string()))?;
            let key = keys::hex(&name);
            let new = (1u32..).map(|n| if n == 1 { "fini.new.db".to_string() } else { format!("fini.new-{n}.db") });
            let new = new.map(|n| Ok((there(&w.at(&n))?, n))).find(|r| !matches!(r, Ok((true, _)))).expect("the numbers don't end");
            let caches: Vec<String> = CACHES.iter().filter(|c| paths.cache_dir.join(c).is_dir()).map(|c| c.to_string()).collect();
            (What::StartAgain { key, caches }, new.map_err(StoreError::Io)?.1)
        }
        Swap::Repaired { new } => {
            let name = new.file_name().and_then(|n| n.to_str()).filter(|_| new.parent() == Some(&paths.data_dir)).map(str::to_string);
            let name = name.ok_or_else(|| StoreError::Other("the repaired file is not beside the store".into()))?;
            (What::Repair { new_file: stamp(&name, &new)?.file }, name)
        }
    };
    let mut files = vec![];
    for f in FILES {
        if there(&w.at(f))? {
            files.push(stamp(f, &w.at(f))?);
        }
    }
    let mut n = Note { v: VERSION, what, back: false, aside: String::new(), files, others: vec![], new };
    n.aside = w.free(&n)?;
    let r = w.write(&n).map_err(StoreError::Io).and_then(|()| w.forward(&mut n));
    w.end(&n, r)
}

/// Finish what a note says, or take it back. At every start of the app, before anything opens
/// `fini.db`. An error is one that opening the store would give: the Keychain can't be asked,
/// or nothing has moved and nothing will.
pub fn settle(paths: &StorePaths, secrets: &dyn SecretStore, _held: &WriterLock, before: Before) -> Result<Settled, StoreError> {
    if let Err(e) = keys::forget_looks(&paths.data_dir) {
        tracing::warn!(error = %e.kind(), "store: an old copy could not be deleted; the next start tries again");
    }
    let w = Work { paths, secrets, before };
    // One that never got its name says nothing.
    w.delete(&w.note().with_extension("json.new"))?;
    if !under_way(paths)? {
        w.delete_old();
        return Ok(Settled::Nothing);
    }
    let note = std::fs::read(w.note())?;
    let Some(mut n) = serde_json::from_slice::<Note>(&note).ok().filter(|n| n.v == VERSION && n.others.iter().chain([&n.aside]).all(|f| is_aside(f))) else {
        // Logs without their store: something has moved.
        let half = folders(&paths.data_dir, is_aside)?.iter().any(|f| !f.join(DB_FILE).exists());
        if half || !there(&paths.db())? {
            tracing::error!("store: the swap's note can't be read, and something has moved");
            return Ok(Settled::Waits);
        }
        tracing::warn!("store: the swap's note can't be read, and nothing has moved");
        w.delete(&w.note())?;
        return Ok(Settled::Nothing);
    };
    let r = w.run(&mut n);
    w.end(&n, r)
}

/// The caches of stores that were set aside: all in them can be loaded again. Not while a swap
/// is under way.
pub fn delete_old_caches(paths: &StorePaths) -> io::Result<()> {
    if under_way(paths)? {
        return Ok(());
    }
    folders(&paths.cache_dir, is_aside)?.iter().try_for_each(std::fs::remove_dir_all)
}

/// Every store that was set aside, whole: without its key no single account can be taken out of
/// it (REQ-SEC-29). `Ok`: no copy of a store is left beside the one in use.
pub fn delete_set_aside(paths: &StorePaths) -> io::Result<()> {
    keys::forget_looks(&paths.data_dir)?;
    if under_way(paths)? {
        return Err(io::Error::other("a swap is under way"));
    }
    folders(&paths.data_dir, |n| is_aside(n) || is_old(n))?.iter().try_for_each(std::fs::remove_dir_all)?;
    delete_old_caches(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use fini_core::account::{Account, Ownership, ProviderKind};
    use fini_core::ids::AccountId;
    use fini_core::mail::Message;
    use fini_core::secret::{MemorySecretStore, SecretStoreError, SecretValue};
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    /// A Mac with a store whose last change is only in its log, as after a crash, and
    /// without the store's key.
    struct Mac {
        _tmp: tempfile::TempDir,
        paths: StorePaths,
        secrets: MemorySecretStore,
        key: SecretValue,
        lock: WriterLock,
    }

    thread_local! {
        /// The tests that end the process after every step don't wait for the disk each time.
        pub static NO_DISK: Cell<bool> = const { Cell::new(false) };
    }

    fn usual() -> SecretKey {
        SecretKey::cache_root()
    }

    fn add_mail(s: &Store, id: &str) {
        s.upsert_account(&Account::new("a".into(), "ana@x.example", ProviderKind::Gmail, Ownership::Mine)).unwrap();
        let mut m = Message::fixture(id, &format!("t-{id}"), "a");
        m.subject = format!("subject {id}");
        s.upsert_message(&m, "body", "").unwrap();
    }

    fn mail(s: &Store) -> Vec<&'static str> {
        ["in the file", "in the log", "new", "theirs"].into_iter().filter(|id| s.message(&AccountId::new("a"), &(*id).into()).unwrap().is_some()).collect()
    }

    /// The store's files and its key, made once.
    fn first() -> &'static (Vec<(&'static str, Vec<u8>)>, Vec<u8>) {
        static FIRST: std::sync::OnceLock<(Vec<(&'static str, Vec<u8>)>, Vec<u8>)> = std::sync::OnceLock::new();
        FIRST.get_or_init(|| {
            let tmp = tempfile::tempdir().unwrap();
            let secrets = MemorySecretStore::new();
            let s = Store::open(StorePaths { data_dir: tmp.path().join("first"), cache_dir: tmp.path().join("cache") }, &secrets).unwrap();
            add_mail(&s, "in the file");
            s.writer().call(|c| Ok(c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?)).unwrap();
            add_mail(&s, "in the log");
            // So that the log has the file's first page too.
            s.writer().call(|c| {
                let v: u32 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
                c.pragma_update(None, "user_version", v + 1)?;
                Ok(c.pragma_update(None, "user_version", v)?)
            }).unwrap();
            let files = FILES.iter().map(|f| (*f, std::fs::read(tmp.path().join("first").join(f)).unwrap())).collect();
            (files, secrets.get(&usual()).unwrap().unwrap().expose().to_vec())
        })
    }

    fn mac() -> Mac {
        let tmp = tempfile::tempdir().unwrap();
        let paths = StorePaths { data_dir: tmp.path().join("data"), cache_dir: tmp.path().join("cache") };
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let (files, key) = first();
        for (f, bytes) in files {
            std::fs::write(paths.data_dir.join(f), bytes).unwrap();
        }
        for c in CACHES {
            std::fs::create_dir_all(paths.cache_dir.join(c)).unwrap();
            std::fs::write(paths.cache_dir.join(c).join("sealed"), c).unwrap();
        }
        std::fs::write(paths.data_dir.join("settings.json"), "{}").unwrap();
        let lock = WriterLock::try_acquire(&paths.data_dir).unwrap().unwrap();
        Mac { _tmp: tmp, paths, secrets: MemorySecretStore::new(), key: SecretValue::new(key.clone()), lock }
    }

    /// Every file and folder, with what is in it.
    type Disk = BTreeMap<PathBuf, Option<Vec<u8>>>;

    impl Mac {
        fn disk(&self) -> Disk {
            fn walk(p: &Path, out: &mut Disk) {
                for e in std::fs::read_dir(p).unwrap() {
                    let p = e.unwrap().path();
                    if p.is_dir() {
                        out.insert(p.clone(), None);
                        walk(&p, out);
                    } else {
                        out.insert(p.clone(), Some(std::fs::read(&p).unwrap()));
                    }
                }
            }
            let mut out = Disk::new();
            walk(&self.paths.data_dir, &mut out);
            walk(&self.paths.cache_dir, &mut out);
            out
        }
        fn begin(&self, before: Before) -> Result<Settled, StoreError> {
            begin(&self.paths, &self.secrets, &self.lock, Swap::StartAgain, before)
        }
        fn settle(&self, before: Before) -> Result<Settled, StoreError> {
            settle(&self.paths, &self.secrets, &self.lock, before)
        }
        fn open(&self) -> Result<Store, StoreError> {
            Store::open_under_lock(self.paths.clone(), &self.secrets, &self.lock)
        }
        fn key_comes_back(&self) {
            self.secrets.put(&usual(), &self.key).unwrap();
        }
        fn store_keys(&self) -> Vec<Option<String>> {
            self.secrets.keys().unwrap().into_iter().filter(is_store_key).map(|k| k.name).collect()
        }
        /// The store in this folder, with the first key.
        fn opens_from(&self, folder: &str) -> Vec<&'static str> {
            let s = MemorySecretStore::new();
            s.put(&usual(), &self.key).unwrap();
            let paths = StorePaths { data_dir: self.paths.data_dir.join(folder), cache_dir: self._tmp.path().join("other-cache") };
            mail(&Store::open(paths, &s).unwrap())
        }
        /// As before the press, and the question can come again.
        fn untouched(&self, was: &Disk, case: &str) {
            assert!(self.disk() == *was, "{case}: {:?}", self.disk().keys().collect::<Vec<_>>());
            assert_eq!(self.store_keys(), [], "{case}");
            assert!(matches!(self.open(), Err(StoreError::KeyMissing)), "{case}");
        }
        fn started_again(&self, case: &str) {
            assert_eq!(mail(&self.open().unwrap()), [""; 0], "{case}");
            assert!(matches!(&self.store_keys()[..], [Some(name)] if name.len() == 8), "{case}: {:?}", self.store_keys());
            assert_eq!(self.opens_from("set-aside-1"), ["in the file", "in the log"], "{case}");
            for c in CACHES {
                assert!(!self.paths.cache_dir.join(c).join("sealed").exists(), "{case}: {c}");
            }
            assert!(!self.paths.data_dir.join("fini.new.db").exists() && !under_way(&self.paths).unwrap(), "{case}");
        }
    }

    /// The process ends before the change number `n` (from 0). Whether it came to that.
    fn cut(n: usize) -> (impl Fn(Step, &Path) -> io::Result<()>, std::rc::Rc<Cell<bool>>) {
        NO_DISK.set(true);
        let (count, hit) = (Cell::new(0), std::rc::Rc::new(Cell::new(false)));
        let h = hit.clone();
        let f = move |_: Step, _: &Path| {
            count.set(count.get() + 1);
            if count.get() > n {
                h.set(true);
                return Err(io::Error::other("the process has ended"));
            }
            Ok(())
        };
        (f, hit)
    }

    /// Runs `check` once for each place where Start Again can be cut off.
    fn at_every_cut(mut check: impl FnMut(usize, Mac, Disk)) {
        for n in 0.. {
            let m = mac();
            let was = m.disk();
            let (before, hit) = cut(n);
            let _ = m.begin(&before);
            if !hit.get() {
                assert!(n > 15, "only {n} changes: the cuts don't reach it");
                return;
            }
            check(n, m, was);
        }
    }

    /// The note is read as it stands on a disk, for both kinds: this text is its form.
    #[test]
    fn sec_05_the_note_of_a_swap_keeps_its_form() {
        let file = r#"{ "name": "fini.db", "size": 4096, "modified": 1799960000000000001, "file": 77 }"#;
        let rest = format!(r#""v": 1, "back": true, "aside": "set-aside-2", "files": [{file}], "others": ["set-aside-3"]"#);
        let of = |what, new: &str| Note {
            v: 1,
            what,
            back: true,
            aside: "set-aside-2".into(),
            files: vec![OldFile { name: "fini.db".into(), size: 4096, modified: 1799960000000000001, file: 77 }],
            others: vec!["set-aside-3".into()],
            new: new.into(),
        };
        let start_again = format!(r#"{{ {rest}, "what": "start-again", "caches": ["raw", "blobs"], "key": "0a1b2c3d", "new": "fini.new.db", "new_file": null }}"#);
        let repair = format!(r#"{{ {rest}, "what": "repair", "caches": [], "key": null, "new": "fini.repaired.db", "new_file": 18446744073709551615 }}"#);
        for (text, note) in [
            (start_again, of(What::StartAgain { key: "0a1b2c3d".into(), caches: vec!["raw".into(), "blobs".into()] }, "fini.new.db")),
            (repair, of(What::Repair { new_file: u64::MAX }, "fini.repaired.db")),
        ] {
            assert_eq!(serde_json::from_str::<Note>(&text).unwrap(), note);
            // Written again it says the same; only what the other kind has is left out.
            let (is, mut was): (serde_json::Value, serde_json::Value) = (serde_json::to_value(&note).unwrap(), serde_json::from_str(&text).unwrap());
            was.as_object_mut().unwrap().retain(|_, v| !v.is_null() && *v != serde_json::json!([]));
            assert_eq!(is, was);
        }
    }

    #[test]
    fn sec_05_start_again_sets_the_store_aside_and_makes_a_new_one() {
        let m = mac();
        assert!(matches!(m.open(), Err(StoreError::KeyMissing)));
        assert_eq!(m.begin(&go).unwrap(), Settled::Done);
        m.started_again("whole");
        // The old caches are there until they are deleted; the store that is aside stays.
        assert!(m.paths.cache_dir.join("set-aside-1/raw/sealed").exists());
        delete_old_caches(&m.paths).unwrap();
        assert!(!m.paths.cache_dir.join("set-aside-1").exists());
        add_mail(&m.open().unwrap(), "new");
        assert_eq!(m.settle(&go).unwrap(), Settled::Nothing);
        assert_eq!(mail(&m.open().unwrap()), ["new"]);
        // Its key comes back: the new store stays in use, and the old one can be opened.
        m.key_comes_back();
        assert_eq!(m.settle(&go).unwrap(), Settled::Nothing);
        assert_eq!(mail(&m.open().unwrap()), ["new"]);
        assert_eq!(m.opens_from("set-aside-1"), ["in the file", "in the log"]);
    }

    /// Every cut with the disk's own word for each step, as in the app. The tests below it
    /// don't wait for that.
    #[test]
    fn sec_05_start_again_cut_off_anywhere_on_a_real_disk() {
        for n in 0.. {
            let m = mac();
            let was = m.disk();
            let (before, hit) = cut(n);
            NO_DISK.set(false);
            let _ = m.begin(&before);
            let s = m.settle(&go).unwrap();
            assert!(!NO_DISK.get());
            let case = format!("cut {n}: {s:?}");
            if m.paths.data_dir.join("set-aside-1").exists() { m.started_again(&case) } else { m.untouched(&was, &case) }
            if !hit.get() {
                assert!(n > 15, "only {n} changes");
                return;
            }
        }
    }

    /// Cut off anywhere, and the key is still missing: the next start finishes it, or
    /// nothing has begun and the person is asked again. Also if that start is cut off too.
    #[test]
    fn sec_05_start_again_cut_off_anywhere_is_finished() {
        at_every_cut(|n, m, was| {
            match m.settle(&go).unwrap() {
                Settled::Done => m.started_again(&format!("cut {n}")),
                // Only the disk's word was missing.
                Settled::Nothing if m.paths.data_dir.join("set-aside-1").exists() => m.started_again(&format!("cut {n}")),
                Settled::Nothing => m.untouched(&was, &format!("cut {n}")),
                s => panic!("cut {n}: {s:?}"),
            }
        });
        for n in (0..).step_by(3) {
            for k in 0.. {
                let m = mac();
                let was = m.disk();
                let (first, hit) = cut(n);
                let _ = m.begin(&first);
                if !hit.get() {
                    return;
                }
                let (second, again) = cut(k);
                let _ = m.settle(&second);
                let case = format!("cuts {n} and {k}");
                match m.settle(&go).unwrap() {
                    Settled::Done => m.started_again(&case),
                    Settled::Nothing if m.paths.data_dir.join("set-aside-1").exists() => m.started_again(&case),
                    Settled::Nothing => m.untouched(&was, &case),
                    s => panic!("{case}: {s:?}"),
                }
                if !again.get() {
                    break;
                }
            }
        }
    }

    /// Cut off anywhere, and the key is back at the next start: the old store is in use, its
    /// last change too, and nothing of the new one is left. So the question comes again when
    /// the key is missing once more (D270).
    #[test]
    fn sec_05_start_again_cut_off_anywhere_goes_back_to_a_key_that_is_back() {
        let check = |m: &Mac, was: &Disk, case: &str| {
            // Cut off after its last change but one: it was done.
            if m.paths.data_dir.join("set-aside-1").exists() {
                assert!(!under_way(&m.paths).unwrap(), "{case}");
                return assert_eq!(m.opens_from("set-aside-1"), ["in the file", "in the log"], "{case}");
            }
            assert!(m.disk() == *was, "{case}: {:?}", m.disk().keys().collect::<Vec<_>>());
            assert_eq!(m.store_keys(), [None], "{case}");
            m.secrets.delete(&usual()).unwrap();
            m.untouched(was, case);
            m.key_comes_back();
            assert_eq!(mail(&m.open().unwrap()), ["in the file", "in the log"], "{case}");
        };
        at_every_cut(|n, m, was| {
            m.key_comes_back();
            let s = m.settle(&go).unwrap();
            assert!(matches!(s, Settled::Back | Settled::Nothing), "cut {n}: {s:?}");
            check(&m, &was, &format!("cut {n}"));
        });
        // The way back is cut off as well, and the key is gone again or not.
        for (n, missing) in (0..).step_by(3).flat_map(|n| [(n, false), (n, true)]) {
            for k in 0.. {
                let m = mac();
                let was = m.disk();
                let (first, hit) = cut(n);
                let _ = m.begin(&first);
                if !hit.get() {
                    return;
                }
                m.key_comes_back();
                let (second, again) = cut(k);
                let _ = m.settle(&second);
                let on_the_way_back = std::fs::read_to_string(m.paths.data_dir.join(NOTE)).is_ok_and(|t| t.contains("\"back\": true"));
                if missing {
                    m.secrets.delete(&usual()).unwrap();
                }
                let s = m.settle(&go).unwrap();
                let case = format!("cuts {n} and {k}, missing {missing}: {s:?}");
                if missing {
                    assert!(!on_the_way_back || s == Settled::Back, "{case}");
                    m.key_comes_back();
                    if s != Settled::Done {
                        check(&m, &was, &case);
                    }
                } else {
                    check(&m, &was, &case);
                }
                if !again.get() {
                    break;
                }
            }
        }
    }

    /// The Keychain can't be asked at the next start, or says two things: nothing moves, and
    /// nothing is deleted.
    #[test]
    fn sec_05_start_again_waits_for_a_keychain_without_an_answer() {
        struct Locked<'a>(&'a MemorySecretStore, bool);
        impl SecretStore for Locked<'_> {
            fn get(&self, k: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
                if self.1 { self.0.get(k).map(|_| None) } else { Err(SecretStoreError::Platform("keychain locked".into())) }
            }
            fn put(&self, _: &SecretKey, _: &SecretValue) -> Result<(), SecretStoreError> {
                panic!("nothing is written")
            }
            fn add(&self, _: &SecretKey, _: &SecretValue) -> Result<bool, SecretStoreError> {
                panic!("nothing is written")
            }
            fn delete(&self, _: &SecretKey) -> Result<bool, SecretStoreError> {
                panic!("nothing is deleted")
            }
            fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
                if self.1 { Ok(vec![usual()]) } else { Err(SecretStoreError::Platform("keychain locked".into())) }
            }
        }
        for contradicts in [false, true] {
            at_every_cut(|n, m, _| {
                if !under_way(&m.paths).unwrap() {
                    return;
                }
                let beside = m.paths.data_dir.join("store-swap.json.new");
                let _ = std::fs::remove_file(&beside);
                let (was, keys) = (m.disk(), m.store_keys());
                let r = settle(&m.paths, &Locked(&m.secrets, contradicts), &m.lock, &go);
                assert!(matches!(r, Err(StoreError::Secret(_))), "cut {n}: {r:?}");
                assert!(m.disk() == was && m.store_keys() == keys, "cut {n}");
                assert!(matches!(m.open(), Err(StoreError::Swapping)), "cut {n}: no store opens in between");
            });
        }
        let m = mac();
        let was = m.disk();
        assert!(matches!(begin(&m.paths, &Locked(&m.secrets, false), &m.lock, Swap::StartAgain, &go), Err(StoreError::Secret(_))));
        m.untouched(&was, "locked at the press");
    }

    /// Start Again is for a missing key only.
    #[test]
    fn sec_05_start_again_does_nothing_to_a_store_whose_key_is_there() {
        let m = mac();
        m.key_comes_back();
        let was = m.disk();
        assert_eq!(m.begin(&go).unwrap(), Settled::Back);
        m.secrets.put(&usual(), &SecretValue::new(vec![9; 32])).unwrap();
        assert!(matches!(m.begin(&go), Err(StoreError::WrongKey)));
        assert!(m.disk() == was);
        assert_eq!(m.store_keys(), [None]);
    }

    /// A key that doesn't open the old store is not its key come back: the swap is finished.
    #[test]
    fn sec_05_another_key_does_not_turn_start_again_round() {
        at_every_cut(|n, m, _| {
            m.secrets.put(&usual(), &SecretValue::new(vec![9; 32])).unwrap();
            if !under_way(&m.paths).unwrap() {
                return;
            }
            assert_eq!(m.settle(&go).unwrap(), Settled::Done, "cut {n}");
            assert_eq!(mail(&m.open().unwrap()), [""; 0], "cut {n}");
            assert_eq!(m.opens_from("set-aside-1"), ["in the file", "in the log"], "cut {n}");
        });
    }

    /// The disk refuses one change. Before the first move all is taken away again; after it,
    /// the next start goes on.
    #[test]
    fn sec_05_start_again_on_a_disk_that_refuses() {
        NO_DISK.set(true);
        for step in [Step::Note, Step::AddKey, Step::NewStore, Step::Folder, Step::Move, Step::Sync] {
            for nth in 0.. {
                let m = mac();
                let was = m.disk();
                let (count, hit, moves) = (Cell::new(0), Cell::new(false), Cell::new(0));
                let r = m.begin(&|s, _| {
                    if s == step {
                        count.set(count.get() + 1);
                        if count.get() == nth + 1 {
                            hit.set(true);
                            return Err(io::Error::from_raw_os_error(libc::ENOTSUP));
                        }
                    }
                    moves.set(moves.get() + usize::from(s == Step::Move));
                    Ok(())
                });
                if !hit.get() {
                    break;
                }
                let case = format!("{step:?} number {nth}: {r:?}");
                if moves.get() == 0 {
                    assert!(matches!(r, Err(StoreError::Io(_))), "{case}");
                    let _ = std::fs::remove_file(m.paths.data_dir.join("store-swap.json.new"));
                    m.untouched(&was, &case);
                } else if r.as_ref().is_ok_and(|s| *s == Settled::Done) {
                    assert!(!under_way(&m.paths).unwrap(), "{case}");
                    m.started_again(&case);
                } else if r.as_ref().is_ok_and(|s| *s == Settled::Waits) {
                    assert!(matches!(m.open(), Err(StoreError::Swapping)), "{case}");
                    assert_eq!(m.settle(&go).unwrap(), Settled::Done, "{case}");
                    m.started_again(&case);
                } else {
                    panic!("{case}");
                }
            }
        }
    }

    /// An older version of Fini, which doesn't know the note, makes a store in between. It
    /// is set aside too, and nothing of it is lost.
    #[test]
    fn sec_05_a_store_made_in_between_is_set_aside_too() {
        // `fini.db` is away; then the caches are away too.
        for after in [3, 5] {
            let m = mac();
            let moves = Cell::new(0);
            // Cut off when `fini.db` is away and the new store has no name yet.
            let _ = m.begin(&|s, _| {
                moves.set(moves.get() + usize::from(s == Step::Move));
                if moves.get() > after { Err(io::Error::other("the process has ended")) } else { Ok(()) }
            });
            assert!(!m.paths.db().exists() && m.paths.data_dir.join("fini.new.db").exists());
            let note = std::fs::read(m.paths.data_dir.join(NOTE)).unwrap();
            std::fs::remove_file(m.paths.data_dir.join(NOTE)).unwrap();
            add_mail(&m.open().unwrap(), "theirs");
            for c in CACHES {
                std::fs::create_dir_all(m.paths.cache_dir.join(c)).unwrap();
                std::fs::write(m.paths.cache_dir.join(c).join("theirs"), "sealed with their key").unwrap();
            }
            let theirs = m.secrets.get(&usual()).unwrap().unwrap();
            std::fs::write(m.paths.data_dir.join(NOTE), note).unwrap();

            assert_eq!(m.settle(&go).unwrap(), Settled::Done);
            for c in CACHES {
                assert!(!m.paths.cache_dir.join(c).join("theirs").exists(), "{c} would hide mail from the new store");
            }
            assert_eq!(mail(&m.open().unwrap()), [""; 0]);
            assert_eq!(m.opens_from("set-aside-1"), ["in the file", "in the log"]);
            delete_old_caches(&m.paths).unwrap();
            assert!(!m.paths.cache_dir.join("set-aside-2").exists());
            let s = MemorySecretStore::new();
            s.put(&usual(), &theirs).unwrap();
            let paths = StorePaths { data_dir: m.paths.data_dir.join("set-aside-2"), cache_dir: m._tmp.path().join("third-cache") };
            assert_eq!(mail(&Store::open(paths, &s).unwrap()), ["theirs"]);
        }
    }

    /// A note that says nothing: it goes if nothing has moved, and nothing opens otherwise.
    #[test]
    fn sec_05_a_note_that_cannot_be_read() {
        let newer = |t: &str| t.replace("\"v\": 1", "\"v\": 2");
        let changes: [&dyn Fn(&str) -> String; 3] = [&newer, &|_| "{".into(), &|t| t.replace("set-aside-1", "../elsewhere")];
        for (i, change) in changes.iter().enumerate() {
            at_every_cut(|n, m, _| {
                let note = m.paths.data_dir.join(NOTE);
                let Ok(text) = std::fs::read_to_string(&note) else { return };
                std::fs::write(&note, change(&text)).unwrap();
                let _ = std::fs::remove_file(note.with_extension("json.new"));
                let was = m.disk();
                let moved = FILES.iter().any(|f| m.paths.data_dir.join("set-aside-1").join(f).exists());
                let named = m.paths.data_dir.join("set-aside-1").join(DB_FILE).exists() && m.paths.db().exists();
                let empty = m.paths.data_dir.join("set-aside-1").exists() && !moved;
                let s = m.settle(&go).unwrap();
                if (moved && !named) || empty {
                    assert_eq!(s, Settled::Waits, "{i}, cut {n}");
                    assert!(m.disk() == was, "{i}, cut {n}");
                } else {
                    assert_eq!(s, Settled::Nothing, "{i}, cut {n}");
                    assert!(!note.exists(), "{i}, cut {n}");
                }
            });
        }
    }

    /// Twice: each store has its own folder and its own key, under a name of its own. All the
    /// keys come back, and each of the three stores opens beside all of them.
    #[test]
    fn sec_05_start_again_twice() {
        let m = mac();
        assert_eq!(m.begin(&go).unwrap(), Settled::Done);
        add_mail(&m.open().unwrap(), "new");
        let second = m.secrets.keys().unwrap().into_iter().find(is_store_key).unwrap();
        let key = m.secrets.get(&second).unwrap().unwrap();
        m.secrets.delete(&second).unwrap();
        assert!(matches!(m.open(), Err(StoreError::KeyMissing)));
        assert_eq!(m.begin(&go).unwrap(), Settled::Done);
        add_mail(&m.open().unwrap(), "theirs");
        m.key_comes_back();
        assert!(m.secrets.add(&second, &key).unwrap(), "the third store's key has another name");
        assert_eq!(m.settle(&go).unwrap(), Settled::Nothing);
        assert_eq!(m.store_keys().len(), 3);
        assert_eq!(mail(&m.open().unwrap()), ["theirs"]);
        for (folder, has) in [("set-aside-1", vec!["in the file", "in the log"]), ("set-aside-2", vec!["new"])] {
            let paths = StorePaths { data_dir: m.paths.data_dir.join(folder), cache_dir: m._tmp.path().join(folder) };
            assert_eq!(mail(&Store::open(paths, &m.secrets).unwrap()), has, "{folder}");
        }
    }

    /// The Mac lost power while SQLite wrote the first page back from the log: it is broken
    /// in `fini.db` and whole in the log. That is the same store, and SQLite repairs it.
    fn first_page_is_only_in_the_log(m: &Mac) {
        let mut bytes = std::fs::read(m.paths.db()).unwrap();
        bytes[200] ^= 0xff;
        std::fs::write(m.paths.db(), bytes).unwrap();
    }

    #[test]
    fn sec_05_a_first_page_that_is_only_in_the_log_is_no_wrong_key() {
        for others in 0..3u8 {
            let m = mac();
            first_page_is_only_in_the_log(&m);
            m.key_comes_back();
            for i in 0..others {
                m.secrets.put(&usual().named(format!("other{i}")), &SecretValue::new(vec![i; 32])).unwrap();
            }
            assert!(keys::file_opens(&m.paths.db(), &StoreKeys::derive(m.key.expose())).is_err(), "the file alone doesn't open");
            let was = m.disk();
            StoreKeys::find(&m.secrets, &m.paths.db()).unwrap();
            assert!(m.disk() == was, "a look changes nothing");
            assert_eq!(mail(&m.open().unwrap()), ["in the file", "in the log"], "{others} other keys");
        }
        // The store's own key is the one with a name.
        let m = mac();
        first_page_is_only_in_the_log(&m);
        m.secrets.put(&usual(), &SecretValue::new(vec![9; 32])).unwrap();
        m.secrets.put(&usual().named("own"), &m.key).unwrap();
        assert_eq!(mail(&m.open().unwrap()), ["in the file", "in the log"]);
        // And no key of several fits.
        m.secrets.delete(&usual().named("own")).unwrap();
        m.secrets.put(&usual().named("other"), &SecretValue::new(vec![8; 32])).unwrap();
        assert!(matches!(m.open(), Err(StoreError::WrongKey)));
    }

    fn looks(m: &Mac) -> Vec<PathBuf> {
        folders(&m.paths.data_dir, |n| n.starts_with("fini.look")).unwrap()
    }

    /// Fini ended during a look: the copy goes at the next start, before anything else, whether
    /// a swap is under way or not.
    #[test]
    fn sec_29_a_copy_left_by_a_look_goes_at_the_next_start() {
        let leave = |m: &Mac| {
            for name in ["fini.look", "fini.look-2"] {
                std::fs::create_dir(m.paths.data_dir.join(name)).unwrap();
                std::fs::copy(m.paths.db(), m.paths.data_dir.join(name).join(DB_FILE)).unwrap();
            }
        };
        let m = mac();
        leave(&m);
        let first = Cell::new(None);
        assert_eq!(m.settle(&|_, _| Ok(first.set(first.get().or(Some(looks(&m).len()))))).unwrap(), Settled::Nothing);
        assert!(looks(&m).is_empty());
        // The send helper opens a store without settling anything.
        leave(&m);
        assert!(matches!(m.open(), Err(StoreError::KeyMissing)));
        assert!(looks(&m).is_empty());
        // With a swap under way, before its first step.
        leave(&m);
        let (before, _) = cut(11);
        let _ = m.begin(&before);
        assert!(under_way(&m.paths).unwrap() && looks(&m).len() == 2);
        assert_eq!(m.settle(&|_, _| Ok(first.set(first.get().or(Some(looks(&m).len()))))).unwrap(), Settled::Done);
        assert_eq!(first.get(), Some(0));
    }

    /// A copy that can't be deleted: the store opens all the same, also if it takes another
    /// look, and a removal doesn't say that all is gone.
    #[test]
    fn sec_29_a_copy_that_cannot_be_deleted() {
        let m = mac();
        first_page_is_only_in_the_log(&m);
        m.key_comes_back();
        m.secrets.put(&usual().named("other"), &SecretValue::new(vec![8; 32])).unwrap();
        let dir = m.paths.data_dir.join("fini.look");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(DB_FILE), "a copy").unwrap();
        blob::set_mode(&dir, 0o500).unwrap();
        assert_eq!(m.settle(&go).unwrap(), Settled::Nothing);
        assert_eq!(mail(&m.open().unwrap()), ["in the file", "in the log"]);
        assert_eq!(looks(&m), [dir.clone()], "the new look is gone");
        assert!(delete_set_aside(&m.paths).is_err());
        blob::set_mode(&dir, 0o700).unwrap();
        delete_set_aside(&m.paths).unwrap();
        assert!(looks(&m).is_empty());
    }

    /// The copy can't be made: that is no answer, and not "the key doesn't fit".
    #[test]
    fn sec_05_a_look_that_cannot_be_made_is_no_answer() {
        let m = mac();
        first_page_is_only_in_the_log(&m);
        m.key_comes_back();
        m.secrets.put(&usual().named("other"), &SecretValue::new(vec![8; 32])).unwrap();
        blob::set_mode(&m.paths.data_dir, 0o500).unwrap();
        let found = StoreKeys::find(&m.secrets, &m.paths.db());
        // With one key there is nothing to choose, and no copy is made.
        let one = MemorySecretStore::new();
        one.put(&usual(), &m.key).unwrap();
        let only = StoreKeys::find(&one, &m.paths.db()).map(drop);
        let log = log_of(&m.paths.db());
        let other = keys::opens(&m.paths.db(), &log, &m.paths.data_dir, &StoreKeys::derive(&[8; 32]));
        blob::set_mode(&m.paths.data_dir, 0o700).unwrap();
        assert!(matches!(found, Err(StoreError::Io(_))), "{found:?}");
        assert!(matches!(other, Err(StoreError::Io(_))), "{other:?}");
        assert!(only.is_ok(), "{only:?}");
        // The log can't be read, so it can't be copied: nothing of the look stays.
        blob::set_mode(&log, 0).unwrap();
        let found = StoreKeys::find(&m.secrets, &m.paths.db());
        blob::set_mode(&log, 0o600).unwrap();
        assert!(matches!(found, Err(StoreError::Io(_))), "{found:?}");
        assert!(looks(&m).is_empty());

        // In a swap: nothing is decided by it.
        let m = mac();
        first_page_is_only_in_the_log(&m);
        let (before, _) = cut(12);
        let _ = m.begin(&before);
        m.key_comes_back();
        let log = log_of(&m.paths.data_dir.join("set-aside-1").join(DB_FILE));
        blob::set_mode(&log, 0).unwrap();
        let (was_db, s) = (m.paths.db().exists(), m.settle(&go));
        assert_eq!(s.unwrap(), Settled::Waits);
        assert_eq!(m.paths.db().exists(), was_db);
        blob::set_mode(&log, 0o600).unwrap();
        assert_eq!(m.settle(&go).unwrap(), Settled::Back);
        assert_eq!(mail(&m.open().unwrap()), ["in the file", "in the log"]);
    }

    /// The Keychain gives the usual key and can't list the others: that one is used.
    #[test]
    fn sec_05_a_key_without_a_list_of_the_others_is_used() {
        struct NoList<'a>(&'a MemorySecretStore);
        impl SecretStore for NoList<'_> {
            fn get(&self, k: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
                self.0.get(k)
            }
            fn put(&self, _: &SecretKey, _: &SecretValue) -> Result<(), SecretStoreError> {
                panic!("nothing is written")
            }
            fn add(&self, _: &SecretKey, _: &SecretValue) -> Result<bool, SecretStoreError> {
                panic!("nothing is written")
            }
            fn delete(&self, _: &SecretKey) -> Result<bool, SecretStoreError> {
                panic!("nothing is deleted")
            }
            fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
                Err(SecretStoreError::Platform("no list".into()))
            }
        }
        let m = mac();
        first_page_is_only_in_the_log(&m);
        m.key_comes_back();
        let s = Store::open_under_lock(m.paths.clone(), &NoList(&m.secrets), &m.lock).unwrap();
        assert_eq!(mail(&s), ["in the file", "in the log"]);
    }

    /// The same store, and Start Again cut off anywhere: its key is back, and it is known.
    #[test]
    fn sec_05_a_key_that_is_back_is_known_by_the_log_too() {
        for n in 0.. {
            let m = mac();
            first_page_is_only_in_the_log(&m);
            let was = m.disk();
            let (before, hit) = cut(n);
            let _ = m.begin(&before);
            let begun = under_way(&m.paths).unwrap();
            m.key_comes_back();
            let s = m.settle(&go).unwrap();
            assert_eq!(s, if begun { Settled::Back } else { Settled::Nothing }, "cut {n}");
            if begun {
                assert!(m.disk() == was, "cut {n}: {:?}", m.disk().keys().collect::<Vec<_>>());
                assert_eq!(mail(&m.open().unwrap()), ["in the file", "in the log"], "cut {n}");
            }
            if !hit.get() {
                return;
            }
        }
    }

    /// The note is on the disk before anything else changes, the new store before anything
    /// old moves, every move before the note goes.
    #[test]
    fn sec_05_start_again_is_on_the_disk_in_order() {
        let m = mac();
        let log = RefCell::new(vec![]);
        m.begin(&|s, p| {
            log.borrow_mut().push((s, p.strip_prefix(m._tmp.path()).unwrap().display().to_string()));
            Ok(())
        })
        .unwrap();
        let log = log.into_inner();
        let log: Vec<(Step, &str)> = log.iter().map(|(s, p)| (*s, p.as_str())).collect();
        use Step::*;
        assert_eq!(log, [
            (Note, "data/store-swap.json"),
            (Sync, "data/store-swap.json.new"),
            (Note, "data/store-swap.json"),
            (Sync, "data"),
            (AddKey, "data"),
            (NewStore, "data/fini.new.db"),
            (Sync, "data/fini.new.db"),
            (Sync, "data"),
            (Folder, "data/set-aside-1"),
            (Move, "data/fini.db-wal"),
            (Move, "data/fini.db-shm"),
            (Move, "data/fini.db"),
            (Folder, "cache/set-aside-1"),
            (Move, "cache/raw"),
            (Move, "cache/blobs"),
            (Sync, "data/set-aside-1"),
            (Sync, "data"),
            (Sync, "cache/set-aside-1"),
            (Sync, "cache"),
            (Move, "data/fini.new.db"),
            (Sync, "data"),
            (Delete, "data/store-swap.json"),
            (Sync, "data"),
        ]);
    }

    /// The way back is in the note, on the disk, before anything moves or goes on it.
    #[test]
    fn sec_05_the_way_back_is_noted_first() {
        let m = mac();
        let (before, _) = cut(12);
        let _ = m.begin(&before);
        assert!(m.paths.data_dir.join("set-aside-1").exists());
        m.key_comes_back();
        let changes = Cell::new(0);
        let s = m.settle(&|s, _| {
            if matches!(s, Step::Move | Step::Delete | Step::DeleteKey) {
                changes.set(changes.get() + 1);
                assert!(std::fs::read_to_string(m.paths.data_dir.join(NOTE)).unwrap().contains("\"back\": true"), "{s:?}");
            }
            Ok(())
        });
        assert!(s.unwrap() == Settled::Back && changes.get() > 3);
    }

    /// A name that is taken stops a move, and both files stay.
    #[test]
    fn sec_05_no_move_replaces_anything() {
        let m = mac();
        let w = Work { paths: &m.paths, secrets: &m.secrets, before: &go };
        let (a, b) = (m.paths.data_dir.join("a"), m.paths.data_dir.join("b"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        assert_eq!(w.rename(&a, &b).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!((std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()), (b"a".to_vec(), b"b".to_vec()));
    }

    /// A removal takes the stores that are aside, and only folders Fini named so.
    #[test]
    fn sec_29_what_is_set_aside_is_deleted_whole() {
        let m = mac();
        m.begin(&go).unwrap();
        add_mail(&m.open().unwrap(), "new");
        let others = ["set-aside-", "set-aside-01", "set-aside-x", "set-aside-1.bak", "my-set-aside-1"];
        for o in others {
            std::fs::create_dir(m.paths.data_dir.join(o)).unwrap();
        }
        std::fs::write(m.paths.data_dir.join("set-aside-7"), "a file").unwrap();
        delete_set_aside(&m.paths).unwrap();
        assert!(!m.paths.data_dir.join("set-aside-1").exists() && !m.paths.cache_dir.join("set-aside-1").exists());
        assert!(others.iter().all(|o| m.paths.data_dir.join(o).is_dir()) && m.paths.data_dir.join("set-aside-7").is_file());
        assert_eq!(mail(&m.open().unwrap()), ["new"]);
        // Not while a swap is under way: it could be the only store there is.
        std::fs::write(m.paths.data_dir.join(NOTE), "{}").unwrap();
        assert!(delete_set_aside(&m.paths).is_err());
    }

    /// A Mac whose store is in use, and a repaired copy of it under `fini.repaired.db`.
    fn repaired() -> (Mac, PathBuf) {
        let m = mac();
        m.key_comes_back();
        let new = m.paths.data_dir.join("fini.repaired.db");
        let keys = StoreKeys::derive(m.key.expose());
        let mut c = schema::open_keyed(&new, &keys).unwrap();
        schema::migrate(&mut c).unwrap();
        c.execute_batch("INSERT INTO accounts (id,email,display_name,provider,ownership,state_storage,screener_on) VALUES ('a','repaired@x.example','','gmail','mine','on_account',0); PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        c.close().unwrap();
        (m, new)
    }

    fn address(m: &Mac) -> String {
        m.open().unwrap().accounts().unwrap()[0].email.clone()
    }

    /// The repair's swap: cut off anywhere, one of the two stores is in use, whole. The key
    /// and the caches stay as they are, and no second copy of the mail is left.
    #[test]
    fn sec_05_a_repaired_store_takes_the_place() {
        for n in 0.. {
            let (m, new) = repaired();
            let (before, hit) = cut(n);
            let _ = begin(&m.paths, &m.secrets, &m.lock, Swap::Repaired { new: new.clone() }, &before);
            let s = m.settle(&go).unwrap();
            let case = format!("cut {n}: {s:?}");
            if s == Settled::Nothing && new.exists() {
                assert_eq!(mail(&m.open().unwrap()), ["in the file", "in the log"], "{case}");
            } else {
                assert_eq!(address(&m), "repaired@x.example", "{case}");
                assert!(!new.exists(), "{case}");
                assert!(folders(&m.paths.data_dir, |n| n.starts_with(ASIDE)).unwrap().is_empty(), "{case}");
            }
            assert_eq!(m.store_keys(), [None], "{case}");
            assert!(m.paths.cache_dir.join("raw/sealed").exists(), "{case}");
            if !hit.get() {
                assert_eq!(s, Settled::Nothing);
                break;
            }
        }
    }

    /// A repaired file with a damaged page, or with none that can be read: the old store comes
    /// back, whole, and the file goes. Also if the process ends while the file is being read,
    /// with SQLite's own files beside it.
    #[test]
    fn sec_05_a_repaired_store_that_is_damaged_goes_again() {
        for (first_page, n) in [false, true].into_iter().flat_map(|f| (0..60).map(move |n| (f, n))) {
            let (m, new) = repaired();
            let mut bytes = std::fs::read(&new).unwrap();
            let at = if first_page { 200 } else { bytes.len() - 2_000 };
            bytes[at] ^= 0xff;
            std::fs::write(&new, &bytes).unwrap();
            let mut was = m.disk();
            let (ends, _) = cut(n);
            let open_files = RefCell::new(vec![]);
            let r = begin(&m.paths, &m.secrets, &m.lock, Swap::Repaired { new: new.clone() }, &|s, p| {
                let r = ends(s, p);
                if s == Step::Check && r.is_err() {
                    *open_files.borrow_mut() = FILES[..2].iter().filter_map(|f| Some((m.paths.data_dir.join(f), std::fs::read(m.paths.data_dir.join(f)).ok()?))).collect();
                }
                r
            });
            for (p, b) in open_files.into_inner() {
                std::fs::write(p, b).unwrap();
            }
            let s = m.settle(&go).unwrap();
            let case = format!("first page {first_page}, cut {n}: {r:?}, {s:?}");
            if s == Settled::Nothing && matches!(r, Err(_) | Ok(Settled::Waits)) && new.exists() {
                // Nothing had begun.
            } else {
                assert!(!new.exists(), "{case}");
                was.remove(&new);
            }
            assert!(m.disk() == was, "{case}: {:?}", m.disk().keys().collect::<Vec<_>>());
            assert_eq!(mail(&m.open().unwrap()), ["in the file", "in the log"], "{case}");
        }
    }

    /// The damaged file could not be closed cleanly: SQLite's own files are still beside it
    /// when the way back begins. They go with it, and the old store gets its own log back.
    #[test]
    fn sec_05_the_new_stores_log_does_not_stay_for_the_old_one() {
        let (m, new) = repaired();
        let mut was = m.disk();
        was.remove(&new);
        let mut bytes = std::fs::read(&new).unwrap();
        let at = bytes.len() - 2_000;
        bytes[at] ^= 0xff;
        std::fs::write(&new, &bytes).unwrap();
        let logs = || FILES[..2].iter().map(|f| m.paths.data_dir.join(f));
        let (open_files, left) = (RefCell::new(vec![]), Cell::new(false));
        let s = begin(&m.paths, &m.secrets, &m.lock, Swap::Repaired { new }, &|s, _| {
            if s == Step::Check {
                *open_files.borrow_mut() = logs().map(|p| std::fs::read(p).unwrap()).collect();
            } else if s == Step::Note && !open_files.borrow().is_empty() && !left.replace(true) {
                logs().zip(open_files.borrow().iter()).for_each(|(p, b)| std::fs::write(p, b).unwrap());
            }
            Ok(())
        });
        assert!(left.get());
        assert_eq!(s.unwrap(), Settled::Back);
        assert!(m.disk() == was, "{:?}", m.disk().keys().collect::<Vec<_>>());
        assert_eq!(mail(&m.open().unwrap()), ["in the file", "in the log"]);
    }

    /// The disk refuses to delete the old set: the repaired store is in use all the same, and
    /// the next start deletes it.
    #[test]
    fn sec_05_an_old_set_that_cannot_be_deleted_is_tried_again() {
        let (m, new) = repaired();
        let refuse = |s: Step, p: &Path| if s == Step::Delete && p.is_dir() { Err(io::Error::other("busy")) } else { Ok(()) };
        assert_eq!(begin(&m.paths, &m.secrets, &m.lock, Swap::Repaired { new }, &refuse).unwrap(), Settled::Done);
        let old = m.paths.data_dir.join("set-aside-1.old");
        assert!(old.exists());
        assert_eq!(address(&m), "repaired@x.example");
        assert_eq!(m.settle(&go).unwrap(), Settled::Nothing);
        assert!(!old.exists());
    }

    /// The repaired file is gone, and another store has the name: that one is not taken for
    /// it, and the old set is not deleted.
    #[test]
    fn sec_05_another_file_is_not_taken_for_the_repaired_one() {
        let (m, new) = repaired();
        let moves = Cell::new(0);
        let _ = begin(&m.paths, &m.secrets, &m.lock, Swap::Repaired { new: new.clone() }, &|s, _| {
            moves.set(moves.get() + usize::from(s == Step::Move));
            if moves.get() > 3 { Err(io::Error::other("the process has ended")) } else { Ok(()) }
        });
        assert!(!m.paths.db().exists());
        // A copy is another file, so the original keeps its inode while the copy is made.
        std::fs::copy(&new, m.paths.db()).unwrap();
        std::fs::remove_file(&new).unwrap();
        assert_eq!(m.settle(&go).unwrap(), Settled::Back);
        assert_eq!(mail(&m.open().unwrap()), ["in the file", "in the log"]);
        assert!(m.paths.data_dir.join("set-aside-2/fini.db").exists());
    }

    /// An older version of Fini uses `fini.db` after its log was set aside. Cut off anywhere
    /// after that, no log ends beside a store that is not its own.
    #[test]
    fn sec_05_a_store_used_in_between_keeps_its_own_log() {
        for closed in [false, true] {
            for n in 0.. {
                let (m, new) = repaired();
                let moves = Cell::new(0);
                let _ = begin(&m.paths, &m.secrets, &m.lock, Swap::Repaired { new }, &|s, _| {
                    moves.set(moves.get() + usize::from(s == Step::Move));
                    if moves.get() > 2 { Err(io::Error::other("the process has ended")) } else { Ok(()) }
                });
                let note = std::fs::read(m.paths.data_dir.join(NOTE)).unwrap();
                std::fs::remove_file(m.paths.data_dir.join(NOTE)).unwrap();
                let s = m.open().unwrap();
                add_mail(&s, "theirs");
                // Ended without closing it: its log is still there.
                let log: Vec<_> = FILES[..2].iter().map(|f| (m.paths.data_dir.join(f), std::fs::read(m.paths.data_dir.join(f)).unwrap())).collect();
                let db = std::fs::read(m.paths.db()).unwrap();
                drop(s);
                if !closed {
                    std::fs::write(m.paths.db(), db).unwrap();
                    log.iter().for_each(|(p, b)| std::fs::write(p, b).unwrap());
                }
                std::fs::write(m.paths.data_dir.join(NOTE), note).unwrap();
                let (before, hit) = cut(n);
                let _ = m.settle(&before);
                let s = m.settle(&go).unwrap();
                let case = format!("closed {closed}, cut {n}: {s:?}");
                assert_eq!(address(&m), "repaired@x.example", "{case}");
                assert_eq!(mail(&m.open().unwrap()), [""; 0], "{case}");
                assert_eq!(m.opens_from("set-aside-2"), ["in the file", "theirs"], "{case}");
                if !hit.get() {
                    break;
                }
            }
        }
    }

    /// The old `fini.db` was changed after its log was set aside: the log does not go back
    /// beside it.
    #[test]
    fn sec_05_a_log_goes_back_only_beside_its_own_store() {
        let (m, new) = repaired();
        let moves = Cell::new(0);
        let _ = begin(&m.paths, &m.secrets, &m.lock, Swap::Repaired { new }, &|s, _| {
            moves.set(moves.get() + usize::from(s == Step::Move));
            if moves.get() > 1 { Err(io::Error::other("the process has ended")) } else { Ok(()) }
        });
        let log = m.paths.data_dir.join("set-aside-1/fini.db-wal");
        assert!(log.exists() && m.paths.db().exists());
        let note = m.paths.data_dir.join(NOTE);
        let text = std::fs::read_to_string(&note).unwrap();
        std::fs::write(&note, text.replace("\"back\": false", "\"back\": true")).unwrap();
        let mut bytes = std::fs::read(m.paths.db()).unwrap();
        bytes.push(0);
        std::fs::write(m.paths.db(), bytes).unwrap();
        assert_eq!(m.settle(&go).unwrap(), Settled::Waits);
        assert!(log.exists() && !m.paths.data_dir.join("fini.db-wal").exists());
    }

    #[test]
    fn only_names_that_fini_gives_are_numbers() {
        assert_eq!(["set-aside-1", "set-aside-12", "set-aside-01", "set-aside-", "set-aside-+1", "aside-1"].map(number), [Some(1), Some(12), None, None, None, None]);
    }
}
