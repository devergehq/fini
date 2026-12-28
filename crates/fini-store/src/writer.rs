//! The single-writer actor (14 "Local store", REQ-PLT-15).
//!
//! One thread owns the only write connection. Every write is a closure sent
//! to it over a channel and run in arrival order, so writes never interleave
//! and never contend for SQLite's write lock inside the process. Reads use
//! separate connections (see [`crate::Store::read`]).

use crate::StoreError;
use rusqlite::Connection;
use std::sync::mpsc;
use std::thread::JoinHandle;

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

pub struct Writer {
    tx: Option<mpsc::Sender<Job>>,
    handle: Option<JoinHandle<()>>,
}

impl Writer {
    pub(crate) fn spawn(mut conn: Connection) -> Writer {
        let (tx, rx) = mpsc::channel::<Job>();
        let handle = std::thread::Builder::new()
            .name("fini-store-writer".into())
            .spawn(move || {
                for job in rx {
                    // A write that panics ends itself, not the writer: its transaction
                    // is undone as it unwinds, and its caller hears `WriterGone`.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&mut conn)));
                }
                // Channel closed: checkpoint the WAL before closing.
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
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
            let _ = rtx.send(f(c));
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
        let w = Writer::spawn(Connection::open_in_memory().unwrap());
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
}
