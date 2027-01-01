//! Which message ids the store knows, over all accounts: a file kept for a
//! message outside the store is kept as long as one of them has it.
//!
//! A message is known by its `messages` row or by sync's own record, a state
//! key made of `prefix` and its id. Reads fail loudly: "not known" is a
//! reason to delete.

use crate::{Store, StoreError};
use fini_core::ids::AccountId;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;

/// Every account with a message or a state, listed in Settings or not. One
/// step per account, not per row.
fn accounts(c: &Connection) -> Result<Vec<String>, StoreError> {
    let mut out = HashSet::new();
    for t in ["messages", "account_state"] {
        let mut last = String::new();
        let mut next = c.prepare(&format!("SELECT account_id FROM {t} WHERE account_id > ?1 ORDER BY account_id LIMIT 1"))?;
        while let Some(a) = next.query_row(params![last], |r| r.get::<_, String>(0)).optional()? {
            out.insert(a.clone());
            last = a;
        }
    }
    Ok(out.into_iter().collect())
}

/// The first key after every key that starts with `prefix`.
fn end_of(prefix: &str) -> String {
    let mut c: Vec<char> = prefix.chars().collect();
    let last = c.pop().expect("a prefix");
    c.push(char::from_u32(last as u32 + 1).expect("an ASCII prefix"));
    c.into_iter().collect()
}

fn ids_of(c: &Connection, account: &str, prefix: &str, out: &mut HashSet<String>) -> Result<(), StoreError> {
    for id in c.prepare("SELECT id FROM messages WHERE account_id=?1")?.query_map(params![account], |r| r.get(0))? {
        out.insert(id?);
    }
    let mut st = c.prepare("SELECT key FROM account_state WHERE account_id=?1 AND key>=?2 AND key<?3")?;
    for key in st.query_map(params![account, prefix, end_of(prefix)], |r| r.get::<_, String>(0))? {
        out.insert(key?[prefix.len()..].to_string());
    }
    Ok(())
}

impl Store {
    /// The ids of an account's messages.
    pub fn message_ids(&self, account: &AccountId, prefix: &str) -> Result<HashSet<String>, StoreError> {
        self.read(|c| {
            let mut out = HashSet::new();
            ids_of(c, account.as_str(), prefix, &mut out)?;
            Ok(out)
        })
    }

    /// The ids of every account's messages.
    pub fn all_message_ids(&self, prefix: &str) -> Result<HashSet<String>, StoreError> {
        self.read(|c| {
            let mut out = HashSet::new();
            for a in accounts(c)? {
                ids_of(c, &a, prefix, &mut out)?;
            }
            Ok(out)
        })
    }

    /// Whether the account has the message, by the indexes: also one that can't be read.
    pub fn has_message(&self, account: &AccountId, id: &str, prefix: &str) -> Result<bool, StoreError> {
        let has = |sql: &'static str, id: String| self.read(|c| Ok(c.query_row(sql, params![account.as_str(), id], |_| Ok(())).optional()?.is_some()));
        let state = has("SELECT 1 FROM account_state WHERE account_id=?1 AND key=?2", format!("{prefix}{id}"));
        match state {
            Ok(false) | Err(_) if has("SELECT 1 FROM messages WHERE account_id=?1 AND id=?2", id.into()).unwrap_or(false) => Ok(true),
            state => state,
        }
    }

    /// Those of `ids` that some account has.
    pub fn held_ids<'a>(&self, ids: impl IntoIterator<Item = &'a str>, prefix: &str) -> Result<HashSet<String>, StoreError> {
        let ids: Vec<&str> = ids.into_iter().collect();
        self.read(|c| {
            let accounts = accounts(c)?;
            let mut row = c.prepare("SELECT 1 FROM messages WHERE account_id=?1 AND id=?2")?;
            let mut state = c.prepare("SELECT 1 FROM account_state WHERE account_id=?1 AND key=?2")?;
            let mut out = HashSet::new();
            for id in &ids {
                let key = format!("{prefix}{id}");
                for a in &accounts {
                    if row.exists(params![a, id])? || state.exists(params![a, key])? {
                        out.insert(id.to_string());
                        break;
                    }
                }
            }
            Ok(out)
        })
    }
}
