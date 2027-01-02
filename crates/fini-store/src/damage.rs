//! An account's rows from a file with damaged pages (decisions.md D250).
//!
//! SQLCipher refuses a damaged page as a whole, and with it every query that needs it: one
//! bad page empties a list of thousands. Here the rows are read by their number, in halves
//! around what fails, so that only the rows of the bad pages are missing.

use crate::{Store, StoreError};
use fini_core::ids::AccountId;
use rusqlite::params;
use std::time::{Duration, Instant};

/// From one row number to another, both included.
type Span = (i64, i64);

/// How long one list may look for the readable rows. The next one goes on from there.
const LOOK_FOR: Duration = Duration::from_millis(100);
/// How long bad rows are left alone before they are tried again.
const LEAVE_FOR: Duration = Duration::from_secs(60);

/// What is known of an account's rows. The spans are of the whole table and `told` is of
/// one prefix, so an account has one prefix that is read this way: its messages.
pub(crate) struct Damage {
    good: Vec<Span>,
    /// Each of these holds something bad; not looked at yet. The newest rows are last.
    todo: Vec<Span>,
    bad: Vec<Span>,
    looked: Instant,
    /// How many can't be read was told.
    told: bool,
}

/// An account's rows under a prefix.
#[derive(Debug, Default)]
pub struct Rows {
    /// In no order, if some can't be read.
    pub rows: Vec<(String, Vec<u8>)>,
    /// How many there are that can't be read, once all of the file was looked at.
    pub unreadable: Option<usize>,
    /// `unreadable` is told for the first time.
    pub news: bool,
    /// Not all of the file was looked at yet: the next list may have more.
    pub looking: bool,
}

impl Store {
    /// All that can be read of an account's keys under `prefix`, with their values.
    pub fn readable_with_prefix(&self, account: &AccountId, prefix: &str) -> Result<Rows, StoreError> {
        let known = self.damaged.lock().unwrap().remove(account);
        let mut d = match known {
            Some(d) if d.looked.elapsed() < LEAVE_FOR => d,
            known => match self.state_with_prefix(account, prefix) {
                Ok(rows) => return Ok(Rows { rows, ..Rows::default() }),
                Err(e) if !e.is_bad_read() => {
                    if let Some(d) = known {
                        self.damaged.lock().unwrap().insert(account.clone(), d);
                    }
                    return Err(e);
                }
                Err(_) => match known {
                    Some(d) => Damage { todo: [d.todo, d.bad].concat(), bad: vec![], looked: Instant::now(), ..d },
                    None => Damage { good: vec![], todo: vec![(1, self.last_row()?)], bad: vec![], looked: Instant::now(), told: false },
                },
            },
        };
        let mut rows = vec![];
        for span in std::mem::take(&mut d.good) {
            match self.rows_in(account, prefix, span) {
                Ok(r) => {
                    rows.extend(r);
                    d.good.push(span);
                }
                Err(_) => d.todo.push(span),
            }
        }
        // What was written since the file was looked at.
        let seen = [&d.good, &d.todo, &d.bad].into_iter().flatten().map(|s| s.1).max().unwrap_or(0);
        let last = self.last_row().unwrap_or(seen);
        if last > seen {
            d.todo.push((seen + 1, last));
        }
        let until = Instant::now() + LOOK_FOR;
        while let Some((from, to)) = d.todo.pop_if(|_| Instant::now() < until) {
            match self.rows_in(account, prefix, (from, to)) {
                Ok(r) => {
                    rows.extend(r);
                    join(&mut d.good, (from, to));
                }
                Err(e) if !e.is_bad_read() => {
                    d.todo.push((from, to));
                    break;
                }
                Err(_) if from == to => join(&mut d.bad, (from, to)),
                Err(_) => {
                    let half = from + (to - from) / 2;
                    d.todo.extend([(from, half), (half + 1, to)]);
                }
            }
        }
        let bad: i64 = d.bad.iter().map(|(from, to)| to - from + 1).sum();
        let unreadable = d.todo.is_empty().then(|| self.count(account, prefix).map_or(bad as usize, |n| n.saturating_sub(rows.len())));
        let news = unreadable.is_some() && !d.told;
        d.told |= news;
        self.damaged.lock().unwrap().insert(account.clone(), d);
        Ok(Rows { rows, unreadable, news, looking: unreadable.is_none() })
    }

    /// Try the bad rows again with the next list, not only after a minute.
    pub fn look_again(&self) {
        let long_ago = Instant::now().checked_sub(LEAVE_FOR);
        self.damaged.lock().unwrap().values_mut().for_each(|d| d.looked = long_ago.unwrap_or(d.looked));
    }

    /// The rows from one number to another, by the table and not by its index.
    fn rows_in(&self, account: &AccountId, prefix: &str, (from, to): Span) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
        self.read_once(|c| {
            let mut st = c.prepare_cached("SELECT key, value FROM account_state NOT INDEXED WHERE rowid BETWEEN ?1 AND ?2 AND account_id=?3 AND substr(key,1,length(?4))=?4")?;
            let rows = st.query_map(params![from, to, account.as_str(), prefix], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// The highest row number: from the table, or else from its index.
    fn last_row(&self) -> Result<i64, StoreError> {
        let of = |sql: &'static str| self.read_once(|c| Ok(c.query_row(sql, [], |r| r.get::<_, Option<i64>>(0))?.unwrap_or(0)));
        of("SELECT max(rowid) FROM account_state").or_else(|_| of("SELECT max(+rowid) FROM account_state INDEXED BY sqlite_autoindex_account_state_1"))
    }

    /// How many keys there are, by the index: it has those of the bad pages too.
    fn count(&self, account: &AccountId, prefix: &str) -> Result<usize, StoreError> {
        self.read_once(|c| Ok(c.query_row("SELECT count(*) FROM account_state WHERE account_id=?1 AND substr(key,1,length(?2))=?2", params![account.as_str(), prefix], |r| r.get::<_, i64>(0))? as usize))
    }
}

/// Adds a span, as one with its neighbours.
fn join(spans: &mut Vec<Span>, mut new: Span) {
    spans.retain(|s| {
        let next = s.1 + 1 == new.0 || new.1 + 1 == s.0;
        if next {
            new = (s.0.min(new.0), s.1.max(new.1));
        }
        !next
    });
    spans.push(new);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StorePaths;
    use fini_core::secret::MemorySecretStore;
    use std::cell::Cell;

    struct Env {
        _tmp: tempfile::TempDir,
        paths: StorePaths,
        secrets: MemorySecretStore,
    }

    impl Env {
        fn new() -> Env {
            let tmp = tempfile::tempdir().unwrap();
            let paths = StorePaths { data_dir: tmp.path().join("data"), cache_dir: tmp.path().join("cache") };
            Env { _tmp: tmp, paths, secrets: MemorySecretStore::new() }
        }
        fn open(&self) -> Store {
            Store::open(self.paths.clone(), &self.secrets).unwrap()
        }
        /// One byte of each of these pages is another one, or what it was.
        fn flip(&self, pages: &[i64]) {
            let mut b = std::fs::read(self.paths.db()).unwrap();
            for p in pages {
                b[(*p as usize - 1) * 4096 + 2000] ^= 0xff;
            }
            std::fs::write(self.paths.db(), b).unwrap();
        }
    }

    fn a() -> AccountId {
        AccountId::new("dev")
    }

    /// An account with `n` rows as long as a message's, and a second one with a few.
    fn filled(n: usize) -> (Env, Vec<i64>) {
        let e = Env::new();
        let s = e.open();
        for part in (0..n).collect::<Vec<_>>().chunks(1000) {
            s.put_states(&a(), part.iter().map(|i| (format!("sync.msg:{i:05}"), Some(vec![b'x'; 600]))).collect()).unwrap();
        }
        s.put_state(&a(), "sync.cursor", b"1").unwrap();
        s.put_state(&AccountId::new("me"), "sync.msg:other", b"y").unwrap();
        let leaves = s.read(|c| Ok(c.prepare("SELECT pageno FROM dbstat WHERE name='account_state' AND pagetype='leaf' ORDER BY path")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)).unwrap();
        (e, leaves)
    }

    fn whole(s: &Store) -> Rows {
        for _ in 0..1000 {
            let r = s.readable_with_prefix(&a(), "sync.msg:").unwrap();
            if r.unreadable.is_some() {
                return r;
            }
        }
        panic!("never looked at all of it");
    }

    /// Every page of the table and its index in turn: what is missing is what one page holds.
    #[test]
    fn plt_15_a_damaged_page_hides_its_own_rows_only() {
        let (e, _) = filled(400);
        let pages: Vec<(i64, String)> = e.open().read(|c| Ok(c.prepare("SELECT pageno, name || '/' || pagetype FROM dbstat WHERE name LIKE '%account_state%'")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?)).unwrap();
        assert!(pages.len() > 60);
        for (page, name) in pages {
            e.flip(&[page]);
            let s = e.open();
            if name == "account_state/leaf" {
                let r = whole(&s);
                assert!(r.rows.len() >= 390 && r.rows.len() + r.unreadable.unwrap() == 400, "{page}: {} {:?}", r.rows.len(), r.unreadable);
                assert!(r.news && !whole(&s).news, "told once");
                // Who asks for the ids, as the clean-up of the sources does, gets them all.
                assert_eq!(s.message_ids(&a(), "sync.msg:").unwrap().len(), 400);
                assert_eq!(s.held_ids((0..400).map(|i| format!("{i:05}")).collect::<Vec<_>>().iter().map(String::as_str), "sync.msg:").unwrap().len(), 400);
            } else if name.starts_with("sqlite_autoindex") {
                assert_eq!(whole(&s).rows.len(), 400, "{name} {page}: by the table");
            }
            drop(s);
            e.flip(&[page]);
        }
    }

    /// Rows that can be read again are in the list again; rows written meanwhile are too.
    #[test]
    fn plt_15_rows_come_back_and_new_ones_are_listed() {
        let (e, leaves) = filled(400);
        let page = leaves[leaves.len() / 2];
        e.flip(&[page]);
        let s = e.open();
        let some = whole(&s).rows.len();
        assert!((390..400).contains(&some));
        s.put_state(&a(), "sync.msg:new", b"z").unwrap();
        assert_eq!(whole(&s).rows.len(), some + 1);
        // A list that fails for another reason forgets nothing: here there is no such table.
        s.look_again();
        *s.readers.lock().unwrap() = vec![rusqlite::Connection::open_in_memory().unwrap()];
        assert!(s.readable_with_prefix(&a(), "sync.msg:").is_err());
        s.readers.lock().unwrap().clear();
        assert!(!whole(&s).news, "told already");
        e.flip(&[page]);
        assert_eq!(whole(&s).rows.len(), some + 1, "not tried again at once");
        s.look_again();
        let r = s.readable_with_prefix(&a(), "sync.msg:").unwrap();
        assert_eq!((r.rows.len(), r.unreadable), (401, None));
    }

    /// A read that fails once is not seen by who asked; its connection is not used again.
    #[test]
    fn plt_15_a_failed_read_is_run_again_on_a_new_connection() {
        use rusqlite::ffi;
        let (e, _) = filled(1);
        let s = e.open();
        let failing = |code: i32, times: usize| {
            let runs = Cell::new(0);
            let r = s.read(|c| {
                runs.set(runs.get() + 1);
                let n: i64 = c.query_row("SELECT count(*) FROM account_state", [], |r| r.get(0))?;
                match runs.get() <= times {
                    true => Err(rusqlite::Error::SqliteFailure(ffi::Error::new(code), None).into()),
                    false => Ok(n),
                }
            });
            (r.ok(), runs.get(), s.readers.lock().unwrap().len())
        };
        for code in [ffi::SQLITE_CORRUPT, ffi::SQLITE_NOTADB, ffi::SQLITE_IOERR] {
            assert_eq!(failing(code, 1), (Some(3), 2, 1), "{code}");
            assert_eq!(failing(code, 9), (None, 2, 0), "{code}: once more, not for ever");
        }
        for code in [ffi::SQLITE_BUSY, ffi::SQLITE_FULL, ffi::SQLITE_CANTOPEN, ffi::SQLITE_ERROR] {
            assert_eq!(failing(code, 1), (None, 1, 1), "{code}: a new connection cures nothing");
        }
        // Three are open: the second try is on a new one, not on one of the other two.
        s.read(|_| s.read(|_| s.read(|_| Ok(())))).unwrap();
        assert_eq!(s.readers.lock().unwrap().len(), 3);
        assert_eq!(failing(ffi::SQLITE_CORRUPT, 1), (Some(3), 2, 1));
        // The file is gone: no new one is made in its place.
        std::fs::remove_file(e.paths.db()).unwrap();
        assert_eq!(failing(ffi::SQLITE_IOERR, 1).1, 1);
        assert!(!e.paths.db().exists());
    }

    /// A write that meets a damaged page fails, and nothing of it stays. The writes after it
    /// that don't need the page work: in the table, for another account, in the outbox.
    #[test]
    fn plt_15_a_write_onto_a_damaged_page_stops_no_other() {
        let (e, leaves) = filled(400);
        e.flip(&[leaves[30]]);
        let s = e.open();
        let key = |i: usize| format!("sync.msg:{i:05}");
        let bad = (0..400).map(key).find(|k| s.get_state(&a(), k).is_err()).expect("a row that can't be read");
        let me = AccountId::new("me");
        let fails: [(&str, Box<dyn Fn() -> bool>); 3] = [
            ("overwrite", Box::new(|| s.put_state(&a(), &bad, b"new").is_err())),
            ("delete", Box::new(|| s.delete_state(&a(), &bad).is_err())),
            ("one of several", Box::new(|| s.put_states(&a(), vec![("half".into(), Some(b"1".to_vec())), (bad.clone(), Some(b"2".to_vec()))]).is_err())),
        ];
        let set_up = || {
            let of = |c: &rusqlite::Connection, p: &str| c.query_row(&format!("PRAGMA {p}"), [], |r| r.get::<_, rusqlite::types::Value>(0));
            let all = ["journal_mode", "synchronous", "busy_timeout", "foreign_keys", "secure_delete", "cipher_page_size", "user_version"];
            s.writer().call(move |c| Ok(all.iter().map(|p| of(c, p)).collect::<Result<Vec<_>, _>>()?)).unwrap()
        };
        let first = set_up();
        for (what, fails) in fails {
            let before = format!("before {what}");
            s.put_state(&a(), &before, b"1").unwrap();
            assert!(fails(), "{what}");
            assert_eq!(set_up(), first, "the new connection is like the first");
            assert!(s.get_state(&a(), &before).unwrap().is_some(), "what was saved {before} is there");
            s.put_state(&a(), &format!("z.{what}"), b"1").unwrap_or_else(|e| panic!("a new row after {what}: {e}"));
            s.put_state(&a(), &key(0), b"1").unwrap_or_else(|e| panic!("a row after {what}: {e}"));
            s.put_state(&me, "k", b"1").unwrap_or_else(|e| panic!("another account after {what}: {e}"));
            s.outbox_push(&a(), b"{}", 1).unwrap_or_else(|e| panic!("the outbox after {what}: {e}"));
        }
        assert_eq!(s.get_state(&a(), "half").unwrap(), None);
        assert_eq!(s.outbox(&a()).unwrap().len(), 3);
        drop(s);
        e.flip(&[leaves[30]]);
        let s = e.open();
        assert_eq!(s.get_state(&a(), &bad).unwrap().unwrap(), vec![b'x'; 600], "as it was");
        for what in ["overwrite", "delete", "one of several"] {
            assert!(s.get_state(&a(), &format!("before {what}")).unwrap().is_some(), "saved before {what}, on disk");
        }
        assert!(s.get_state(&a(), "z.delete").unwrap().is_some() && s.get_state(&me, "k").unwrap().is_some(), "on disk");
    }
}
