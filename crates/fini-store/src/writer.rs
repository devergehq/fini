//! The single-writer actor (14 "Local store", REQ-PLT-15).
//!
//! One thread owns the only write connection. Every write is a closure sent
//! to it over a channel and run in arrival order, so writes never interleave
//! and never contend for SQLite's write lock inside the process. Reads use
//! separate connections (see [`crate::Store::read`]).
//!
//! A connection that met a page it can't read goes on failing, also for what is whole:
//! the next write gets a new one (decisions.md D253).

use crate::StoreError;
use rusqlite::Connection;
use std::sync::mpsc;
use std::thread::JoinHandle;

/// Gets the connection, or why there is none. Answers whether the write met a page that
/// can't be read.
type Job = Box<dyn FnOnce(Result<&mut Connection, StoreError>) -> bool + Send>;
/// Opens the store once more.
type Open = Box<dyn Fn() -> Result<Connection, StoreError> + Send>;

pub struct Writer {
    tx: Option<mpsc::Sender<Job>>,
    handle: Option<JoinHandle<()>>,
}

impl Writer {
    pub(crate) fn spawn(conn: Connection, open: Open) -> Writer {
        let (tx, rx) = mpsc::channel::<Job>();
        let handle = std::thread::Builder::new()
            .name("fini-store-writer".into())
            .spawn(move || {
                let mut conn = Some(conn);
                for job in rx {
                    // A write that panics ends itself, not the writer: its transaction
                    // is undone as it unwinds, and its caller hears `WriterGone`.
                    let bad = fini_core::guard::caught_now(|| {
                        job(match &mut conn {
                            Some(c) => Ok(c),
                            None => open().map(|c| conn.insert(c)),
                        })
                    })
                    .unwrap_or(false);
                    if bad {
                        // Closed before another is opened: there is one writer at a time.
                        conn = None;
                    }
                }
                // Channel closed: checkpoint the WAL before closing.
                if let Some(conn) = conn {
                    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                }
            })
            .expect("spawn writer thread");
        Writer { tx: Some(tx), handle: Some(handle) }
    }

    /// Queue `f` on the writer and return a receiver for its result.
    pub fn submit<R, F>(&self, f: F) -> mpsc::Receiver<Result<R, StoreError>>
    where
        R: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<R, StoreError> + Send + 'static,
    {
        let (rtx, rrx) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |c| {
            let r = c.and_then(f);
            let bad = r.as_ref().is_err_and(StoreError::is_bad_read);
            let _ = rtx.send(r);
            bad
        });
        if let Some(tx) = &self.tx {
            let _ = tx.send(job);
        }
        rrx
    }

    /// Run `f` on the writer and wait for it.
    pub fn call<R, F>(&self, f: F) -> Result<R, StoreError>
    where
        R: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<R, StoreError> + Send + 'static,
    {
        self.submit(f).recv().map_err(|_| StoreError::WriterGone)?
    }

    /// Run `f` inside one transaction on the writer.
    pub fn transaction<R, F>(&self, f: F) -> Result<R, StoreError>
    where
        R: Send + 'static,
        F: FnOnce(&rusqlite::Transaction<'_>) -> Result<R, StoreError> + Send + 'static,
    {
        self.call(move |c| {
            let tx = c.transaction()?;
            let r = f(&tx)?;
            tx.commit()?;
            Ok(r)
        })
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A write that panics is undone and fails; the writes after it work.
    #[test]
    fn a_write_that_panics_does_not_end_the_writer() {
        let w = Writer::spawn(Connection::open_in_memory().unwrap(), Box::new(|| unreachable!("no page is bad")));
        w.transaction(|t| Ok(t.execute_batch("CREATE TABLE x (n INTEGER)")?)).unwrap();
        let r = w.transaction(|t| -> Result<(), StoreError> {
            t.execute("INSERT INTO x VALUES (1)", [])?;
            panic!("stopped");
        });
        assert!(matches!(r, Err(StoreError::WriterGone)));
        w.transaction(|t| Ok(t.execute("INSERT INTO x VALUES (2)", []).map(|_| ())?)).unwrap();
        let rows: Vec<i64> = w.call(|c| Ok(c.prepare("SELECT n FROM x")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)).unwrap();
        assert_eq!(rows, [2]);
    }

    /// Only a page that can't be read calls for a new connection, before the next write. One
    /// that can't be opened is tried again at the write after that.
    #[test]
    fn a_new_connection_only_after_a_page_that_cannot_be_read() {
        use rusqlite::ffi;
        use std::sync::{atomic::{AtomicUsize, Ordering::SeqCst}, Arc};
        let opened = Arc::new(AtomicUsize::new(0));
        let n = opened.clone();
        let open = move || match n.fetch_add(1, SeqCst) {
            0 => Err(StoreError::Other("not now".into())),
            1 => panic!("stopped while it opened"),
            _ => Ok(Connection::open_in_memory()?),
        };
        let w = Writer::spawn(Connection::open_in_memory().unwrap(), Box::new(open));
        let fail = |code: i32| w.call(move |_| Err::<(), _>(rusqlite::Error::SqliteFailure(ffi::Error::new(code), None).into())).unwrap_err();
        for code in [ffi::SQLITE_BUSY, ffi::SQLITE_FULL, ffi::SQLITE_CONSTRAINT] {
            fail(code);
            w.call(|_| Ok(())).unwrap();
            assert_eq!(opened.load(SeqCst), 0, "{code}");
        }
        assert!(fail(ffi::SQLITE_CORRUPT).is_bad_read(), "the caller hears what went wrong");
        assert_eq!(opened.load(SeqCst), 0, "not before it is needed");
        assert_eq!(w.call(|_| Ok(())).unwrap_err().to_string(), "not now");
        assert!(matches!(w.call(|_| Ok(())), Err(StoreError::WriterGone)), "a panic ends the write, not the writer");
        for _ in 0..2 {
            w.call(|_| Ok(())).unwrap();
            assert_eq!(opened.load(SeqCst), 3);
        }
    }

    /// The old connection is closed when the new one opens, and what it wrote is there.
    #[test]
    fn one_connection_writes_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("x.db");
        let conn = |db: &std::path::Path| -> Result<Connection, StoreError> {
            let c = Connection::open(db)?;
            c.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
            Ok(c)
        };
        let (path, wal) = (db.clone(), dir.path().join("x.db-wal"));
        // SQLite takes the log away when the last connection closes.
        let open = move || match wal.exists() {
            true => Err(StoreError::Other("the old one is open".into())),
            false => conn(&path),
        };
        let w = Writer::spawn(conn(&db).unwrap(), Box::new(open));
        w.transaction(|t| Ok(t.execute_batch("CREATE TABLE x (n INTEGER); INSERT INTO x VALUES (7)")?)).unwrap();
        assert!(dir.path().join("x.db-wal").exists());
        w.call(|_| Err::<(), _>(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT), None).into())).unwrap_err();
        assert_eq!(w.call(|c| Ok(c.query_row("SELECT n FROM x", [], |r| r.get::<_, i64>(0))?)).unwrap(), 7);
    }
}
