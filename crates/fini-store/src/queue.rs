//! Durable sync state, the label-operation outbox and the scheduled-send
//! queue.
//!
//! `fini_sync::SyncStore` and `fini_sendd::ScheduledQueue` are
//! implemented over these in their own crates: fini-sync depends on
//! fini-store (so fini-store cannot name its trait without a cycle),
//! and fini-store must not depend on fini-sendd, which links fini-send
//! (REQ-PLT-24: nothing reachable from fini-mcp may reach send code).

use crate::{Store, StoreError};
use fini_core::ids::{AccountId, DraftId, ThreadId};
use fini_core::send::OutgoingMessage;
use rusqlite::{params, OptionalExtension};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// A scheduled send as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduledRow {
    pub id: String,
    pub provider: String,
    pub message: OutgoingMessage,
    pub due_at_ms: i64,
}

/// A recorded result for a scheduled send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduledStatus {
    /// Sent; detail is the provider message id.
    Sent(String),
    /// Refused by the provider; the app shows it.
    Failed(String),
    /// Left for the app to ask about (more than 15 minutes late).
    Overdue,
    /// Left for the app to ask about: its draft is no longer in Gmail.
    DraftGone,
    /// Transient failure: stays pending for the next run.
    Retry(String),
}

impl Store {
    // ---- per-account state ----

    pub fn put_state(&self, account: &AccountId, key: &str, value: &[u8]) -> Result<(), StoreError> {
        let (a, k, v) = (account.clone(), key.to_owned(), value.to_vec());
        self.writer().call(move |c| {
            c.execute("INSERT INTO account_state VALUES (?1,?2,?3) ON CONFLICT(account_id,key) DO UPDATE SET value=?3", params![a.as_str(), k, v])?;
            Ok(())
        })
    }

    /// Put (`Some`) or delete (`None`) several keys at once: all of them, or none.
    pub fn put_states(&self, account: &AccountId, changes: Vec<(String, Option<Vec<u8>>)>) -> Result<(), StoreError> {
        let a = account.clone();
        self.writer().call(move |c| {
            let tx = c.transaction()?;
            for (k, v) in &changes {
                match v {
                    Some(v) => tx.execute("INSERT INTO account_state VALUES (?1,?2,?3) ON CONFLICT(account_id,key) DO UPDATE SET value=?3", params![a.as_str(), k, v])?,
                    None => tx.execute("DELETE FROM account_state WHERE account_id=?1 AND key=?2", params![a.as_str(), k])?,
                };
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Put (`Some`) or delete (`None`) a key, unless `on` says no by the time
    /// the writer comes to it. Turn `on` off, then delete, and nothing queued
    /// before comes back.
    pub fn put_state_while(&self, account: &AccountId, key: &str, value: Option<Vec<u8>>, on: &Arc<AtomicBool>) -> Result<(), StoreError> {
        let (a, k, on) = (account.clone(), key.to_owned(), on.clone());
        self.writer().call(move |c| {
            if on.load(Ordering::SeqCst) {
                match value {
                    Some(v) => c.execute("INSERT INTO account_state VALUES (?1,?2,?3) ON CONFLICT(account_id,key) DO UPDATE SET value=?3", params![a.as_str(), k, v])?,
                    None => c.execute("DELETE FROM account_state WHERE account_id=?1 AND key=?2", params![a.as_str(), k])?,
                };
            }
            Ok(())
        })
    }

    /// Delete every key under `prefix` but `keep`.
    pub fn delete_states(&self, account: &AccountId, prefix: &str, keep: Option<&str>) -> Result<(), StoreError> {
        let (a, p, keep) = (account.clone(), prefix.to_owned(), keep.map(str::to_owned));
        self.writer().call(move |c| {
            c.execute("DELETE FROM account_state WHERE account_id=?1 AND substr(key,1,length(?2))=?2 AND key IS NOT ?3", params![a.as_str(), p, keep])?;
            Ok(())
        })
    }

    pub fn get_state(&self, account: &AccountId, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let (a, k) = (account.clone(), key.to_owned());
        self.read(move |c| Ok(c.query_row("SELECT value FROM account_state WHERE account_id=?1 AND key=?2", params![a.as_str(), k], |r| r.get(0)).optional()?))
    }

    /// Keeps a value in memory, until Fini quits, that can't be saved; `None` ends it.
    pub fn keep_for_run(&self, account: &AccountId, key: &str, value: Option<Vec<u8>>) {
        let (mut kept, k) = (self.kept.lock().unwrap(), (account.clone(), key.to_owned()));
        match value {
            Some(v) => kept.insert(k, v),
            None => kept.remove(&k),
        };
    }

    /// What [`Store::keep_for_run`] keeps.
    pub fn kept_for_run(&self, account: &AccountId, key: &str) -> Option<Vec<u8>> {
        let kept = self.kept.lock().unwrap();
        (!kept.is_empty()).then(|| kept.get(&(account.clone(), key.to_owned())).cloned()).flatten()
    }

    pub fn delete_state(&self, account: &AccountId, key: &str) -> Result<(), StoreError> {
        let (a, k) = (account.clone(), key.to_owned());
        self.writer().call(move |c| {
            c.execute("DELETE FROM account_state WHERE account_id=?1 AND key=?2", params![a.as_str(), k])?;
            Ok(())
        })
    }

    /// Keys under `prefix` with their values, in key order.
    pub fn state_with_prefix(&self, account: &AccountId, prefix: &str) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
        let (a, p) = (account.clone(), format!("{}%", prefix.replace('%', "\\%").replace('_', "\\_")));
        self.read(move |c| {
            let mut st = c.prepare("SELECT key, value FROM account_state WHERE account_id=?1 AND key LIKE ?2 ESCAPE '\\' ORDER BY key")?;
            let rows = st.query_map(params![a.as_str(), p], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    // ---- outbox (REQ-PLT-16) ----

    /// Append an operation; returns its sequence number (increasing).
    pub fn outbox_push(&self, account: &AccountId, payload: &[u8], now_ms: i64) -> Result<u64, StoreError> {
        let (a, p) = (account.clone(), payload.to_vec());
        self.writer().call(move |c| {
            c.execute("INSERT INTO outbox (account_id, payload, created_ms) VALUES (?1,?2,?3)", params![a.as_str(), p, now_ms])?;
            Ok(c.last_insert_rowid() as u64)
        })
    }

    /// [`Store::outbox_push`] that also keeps `value` under `key` in the
    /// account's state: both, or neither.
    pub fn outbox_push_with(&self, account: &AccountId, payload: &[u8], now_ms: i64, key: &str, value: &[u8]) -> Result<u64, StoreError> {
        let (a, p, k, v) = (account.clone(), payload.to_vec(), key.to_owned(), value.to_vec());
        self.writer().transaction(move |tx| {
            tx.execute("INSERT INTO outbox (account_id, payload, created_ms) VALUES (?1,?2,?3)", params![a.as_str(), p, now_ms])?;
            let seq = tx.last_insert_rowid() as u64;
            tx.execute("INSERT INTO account_state VALUES (?1,?2,?3) ON CONFLICT(account_id,key) DO UPDATE SET value=?3", params![a.as_str(), k, v])?;
            Ok(seq)
        })
    }

    /// The account's outbox, oldest first.
    pub fn outbox(&self, account: &AccountId) -> Result<Vec<(u64, Vec<u8>)>, StoreError> {
        let a = account.clone();
        self.read(move |c| {
            let mut st = c.prepare("SELECT seq, payload FROM outbox WHERE account_id=?1 ORDER BY seq")?;
            let rows = st.query_map(params![a.as_str()], |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Remove the account's entries up to and including `seq`.
    pub fn outbox_ack(&self, account: &AccountId, seq: u64) -> Result<usize, StoreError> {
        let a = account.clone();
        self.writer().call(move |c| Ok(c.execute("DELETE FROM outbox WHERE account_id=?1 AND seq<=?2", params![a.as_str(), seq as i64])?))
    }

    /// Give entries another payload, in their place, or take them out (`None`).
    /// All of them or none.
    pub fn outbox_rewrite(&self, account: &AccountId, changes: Vec<(u64, Option<Vec<u8>>)>) -> Result<(), StoreError> {
        let a = account.clone();
        self.writer().call(move |c| {
            let tx = c.transaction()?;
            for (seq, p) in &changes {
                match p {
                    Some(p) => tx.execute("UPDATE outbox SET payload=?3 WHERE account_id=?1 AND seq=?2", params![a.as_str(), *seq as i64, p])?,
                    None => tx.execute("DELETE FROM outbox WHERE account_id=?1 AND seq=?2", params![a.as_str(), *seq as i64])?,
                };
            }
            tx.commit()?;
            Ok(())
        })
    }

    // ---- scheduled sends ----

    pub fn schedule_send(&self, row: &ScheduledRow) -> Result<(), StoreError> {
        let r = row.clone();
        self.writer().call(move |c| {
            c.execute(
                "INSERT INTO scheduled_sends (id,account_id,provider,draft_id,thread_id,rfc822,due_at_ms) VALUES (?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(id) DO UPDATE SET due_at_ms=?7, rfc822=?6, status='pending', detail=NULL",
                params![
                    r.id,
                    r.message.account.as_str(),
                    r.provider,
                    r.message.draft.as_ref().map(|d| d.as_str().to_owned()),
                    r.message.thread.as_ref().map(|t| t.as_str().to_owned()),
                    r.message.rfc822,
                    r.due_at_ms
                ],
            )?;
            Ok(())
        })
    }

    /// Pending sends due at or before `now_ms`, earliest first.
    pub fn due_sends(&self, now_ms: i64) -> Result<Vec<ScheduledRow>, StoreError> {
        self.read(move |c| {
            let mut st = c.prepare(
                "SELECT id,account_id,provider,draft_id,thread_id,rfc822,due_at_ms FROM scheduled_sends
                 WHERE status='pending' AND due_at_ms<=?1 ORDER BY due_at_ms, id",
            )?;
            let rows = st.query_map(params![now_ms], |r| {
                Ok(ScheduledRow {
                    id: r.get(0)?,
                    provider: r.get(2)?,
                    message: OutgoingMessage {
                        account: AccountId::new(r.get::<_, String>(1)?),
                        draft: r.get::<_, Option<String>>(3)?.map(DraftId::new),
                        thread: r.get::<_, Option<String>>(4)?.map(ThreadId::new),
                        rfc822: r.get(5)?,
                    },
                    due_at_ms: r.get(6)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    /// Record a run's result and log it to the event log.
    pub fn record_send(&self, id: &str, status: &ScheduledStatus, now_ms: i64) -> Result<(), StoreError> {
        let (id, st) = (id.to_owned(), status.clone());
        self.writer().transaction(move |tx| {
            let (s, detail, kind) = match &st {
                ScheduledStatus::Sent(m) => ("sent", Some(m.clone()), "scheduled_sent"),
                ScheduledStatus::Failed(e) => ("failed", Some(e.clone()), "scheduled_failed"),
                ScheduledStatus::Overdue => ("overdue", None, "scheduled_overdue"),
                ScheduledStatus::DraftGone => ("overdue", Some("its draft is no longer in Gmail".into()), "scheduled_draft_gone"),
                ScheduledStatus::Retry(e) => ("pending", Some(e.clone()), "scheduled_retry"),
            };
            let n = tx.execute("UPDATE scheduled_sends SET status=?2, detail=?3, updated_ms=?4 WHERE id=?1", params![id, s, detail, now_ms])?;
            if n == 0 {
                return Err(StoreError::Other(format!("no scheduled send {id}")));
            }
            let account: Option<String> = tx.query_row("SELECT account_id FROM scheduled_sends WHERE id=?1", params![id], |r| r.get(0)).optional()?;
            tx.execute(
                "INSERT INTO events (ts_ms, account_id, kind, detail) VALUES (?1,?2,?3,?4)",
                params![now_ms, account, kind, format!("{id}{}", detail.map(|d| format!(": {d}")).unwrap_or_default())],
            )?;
            Ok(())
        })
    }

    /// Scheduled sends for `provider` still waiting: pending or overdue.
    pub fn remaining_scheduled(&self, provider: &str) -> Result<usize, StoreError> {
        let p = provider.to_owned();
        self.read(move |c| {
            Ok(c.query_row("SELECT count(*) FROM scheduled_sends WHERE provider=?1 AND status IN ('pending','overdue')", params![p], |r| r.get::<_, i64>(0))? as usize)
        })
    }

    /// Event log entries, oldest first (kind, detail).
    pub fn events(&self) -> Result<Vec<(String, String)>, StoreError> {
        self.read(|c| {
            let mut st = c.prepare("SELECT kind, detail FROM events ORDER BY seq")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }
}
