//! FTS5 search tables inside the SQLCipher store (07, decisions D39/D60,
//! 15 REQ-SEC-38, 14 REQ-PLT-26). See `docs/spikes/fts5-sqlcipher.md`.
//!
//! - `message_fts`: subject, from, to, body text and extracted attachment
//!   text, `unicode61` with diacritics folded. Written in the same
//!   transaction as the message row.
//! - `address_trigram`: addresses and display names for autocomplete, with
//!   the `trigram` tokenizer (substring match).

use crate::StoreError;
use fini_core::ids::{AccountId, MessageId};
use fini_core::mail::{Address, Message};
use rusqlite::{params, Connection, Transaction};

fn addr_text(a: &Address) -> String {
    match &a.name {
        Some(n) => format!("{n} {}", a.email),
        None => a.email.clone(),
    }
}

/// (Re)index one message. Called inside the message's write transaction,
/// after the message row is written.
pub fn index_message(tx: &Transaction<'_>, m: &Message, body: &str, attachment_text: &str) -> Result<(), StoreError> {
    let rowid: i64 =
        tx.query_row("SELECT rowid FROM messages WHERE account_id=?1 AND id=?2", params![m.account_id.as_str(), m.id.as_str()], |r| r.get(0))?;
    tx.execute("DELETE FROM message_fts WHERE rowid=?1", params![rowid])?;
    let to: Vec<String> = m.to.iter().chain(&m.cc).map(addr_text).collect();
    tx.execute(
        "INSERT INTO message_fts (rowid,subject,from_text,to_text,body,attachment_text,account_id,message_id) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![rowid, m.subject, addr_text(&m.from), to.join(", "), body, attachment_text, m.account_id.as_str(), m.id.as_str()],
    )?;
    for a in std::iter::once(&m.from).chain(&m.to).chain(&m.cc) {
        let new = tx.execute(
            "INSERT OR IGNORE INTO addresses (account_id, address) VALUES (?1,?2)",
            params![m.account_id.as_str(), a.email.to_ascii_lowercase()],
        )?;
        if new == 1 {
            tx.execute(
                "INSERT INTO address_trigram (address, display_name, account_id) VALUES (?1,?2,?3)",
                params![a.email.to_ascii_lowercase(), a.name.as_deref().unwrap_or(""), m.account_id.as_str()],
            )?;
        }
    }
    Ok(())
}

/// One search hit.
#[derive(Clone, PartialEq, Debug)]
pub struct Hit {
    pub account: AccountId,
    pub message: MessageId,
    pub rank: f64,
}

/// Quote user text as FTS5 phrase terms, so operators in input are inert.
pub fn to_fts_query(text: &str) -> String {
    text.split_whitespace().map(|w| format!("\"{}\"", w.replace('"', "\"\""))).collect::<Vec<_>>().join(" ")
}

/// [`to_fts_query`] with the last word a prefix, for a query still being
/// typed: `invo` finds "invoice".
pub fn to_fts_prefix_query(text: &str) -> String {
    let q = to_fts_query(text);
    if q.is_empty() { q } else { format!("{q}*") }
}

/// Full-text search, best match first. `accounts` empty means every account.
pub fn search(c: &Connection, text: &str, accounts: &[AccountId], limit: usize) -> Result<Vec<Hit>, StoreError> {
    matching(c, to_fts_query(text), accounts, limit)
}

fn matching(c: &Connection, q: String, accounts: &[AccountId], limit: usize) -> Result<Vec<Hit>, StoreError> {
    if q.is_empty() {
        return Ok(vec![]);
    }
    let mut st = c.prepare("SELECT account_id, message_id, bm25(message_fts) FROM message_fts WHERE message_fts MATCH ?1 ORDER BY bm25(message_fts) LIMIT ?2")?;
    let rows = st.query_map(params![q, (limit * 4).max(limit) as i64], |r| {
        Ok(Hit { account: AccountId::new(r.get::<_, String>(0)?), message: MessageId::new(r.get::<_, String>(1)?), rank: r.get(2)? })
    })?;
    let mut out = vec![];
    for h in rows {
        let h = h?;
        if accounts.is_empty() || accounts.contains(&h.account) {
            out.push(h);
            if out.len() == limit {
                break;
            }
        }
    }
    Ok(out)
}

/// Address autocomplete by substring (trigram; needs 3+ characters).
pub fn autocomplete(c: &Connection, fragment: &str, limit: usize) -> Result<Vec<Address>, StoreError> {
    let f = fragment.trim().to_ascii_lowercase();
    if f.chars().count() < 3 {
        return Ok(vec![]);
    }
    let mut st = c.prepare("SELECT DISTINCT address, display_name FROM address_trigram WHERE address_trigram MATCH ?1 LIMIT ?2")?;
    let rows = st.query_map(params![to_fts_query(&f), limit as i64], |r| {
        let name: String = r.get(1)?;
        Ok(Address { name: if name.is_empty() { None } else { Some(name) }, email: r.get(0)? })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

impl crate::Store {
    pub fn search(&self, text: &str, accounts: &[AccountId], limit: usize) -> Result<Vec<Hit>, StoreError> {
        self.read(|c| search(c, text, accounts, limit))
    }
    /// [`Store::search`] with the last word matched as a prefix.
    pub fn search_prefix(&self, text: &str, accounts: &[AccountId], limit: usize) -> Result<Vec<Hit>, StoreError> {
        self.read(|c| matching(c, to_fts_prefix_query(text), accounts, limit))
    }
    pub fn autocomplete(&self, fragment: &str, limit: usize) -> Result<Vec<Address>, StoreError> {
        self.read(|c| autocomplete(c, fragment, limit))
    }
}
