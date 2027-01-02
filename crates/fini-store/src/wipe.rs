//! Account wipe in the store (15 REQ-SEC-29). See `fini_core::wipe`.

use crate::{Store, StoreError};
use fini_core::ids::AccountId;
use fini_core::secret::SecretStore;
use fini_core::wipe::{RevokeOutcome, WipeReport};
use rusqlite::params;

/// Tables holding an account's rows, deleted on wipe (child tables first).
const ACCOUNT_TABLES: &[&str] =
    &["message_fts", "message_labels", "messages", "threads", "snoozes", "outbox", "consent_records", "agent_drafts", "addresses", "address_trigram", "account_state", "scheduled_sends", "events", "attachments"];

impl Store {
    /// Wipe everything Fini holds for `account`: its `SecretStore` items,
    /// every row (messages, threads, labels, FTS entries, drafts queue,
    /// consent, outbox, snoozes), its blob files, and the account row; then
    /// `VACUUM`. Audit rows are kept with message ids and label content
    /// redacted. `revoke` is the result of the provider revoke the caller
    /// made first (REQ-SEC-28).
    pub fn wipe_account(&self, account: &AccountId, secrets: &dyn SecretStore, revoke: Option<RevokeOutcome>) -> Result<WipeReport, StoreError> {
        let email = self.accounts()?.into_iter().find(|a| &a.id == account).map(|a| a.email).unwrap_or_default();
        let secrets_deleted = secrets.delete_account(account)?;
        self.kept.lock().unwrap().retain(|(a, _), _| a != account);
        let a = account.clone();
        let (rows, audit) = self.writer().call(move |c| {
            let tx = c.transaction()?;
            let mut rows = Vec::new();
            for t in ACCOUNT_TABLES {
                let n = tx.execute(&format!("DELETE FROM {t} WHERE account_id=?1"), params![a.as_str()])?;
                rows.push((t.to_string(), n));
            }
            let n = tx.execute("DELETE FROM accounts WHERE id=?1", params![a.as_str()])?;
            rows.push(("accounts".into(), n));
            let audit = tx.execute(
                "UPDATE audit SET message_ids='[]', before='[redacted]', after='[redacted]', redacted=1 WHERE account_id=?1",
                params![a.as_str()],
            )?;
            tx.commit()?;
            c.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
            Ok((rows, audit))
        })?;
        let files_deleted = self.blobs().remove_account(account)?;
        Ok(WipeReport { account_email: email, revoke, secrets_deleted, rows_deleted: rows, files_deleted, audit_kept_redacted: audit, ..Default::default() })
    }

    /// Delete what a sync that ended after the wipe still wrote for the
    /// account. The wipe's report is out by then.
    pub fn wipe_late(&self, account: &AccountId) -> Result<(), StoreError> {
        let a = account.clone();
        self.writer().transaction(move |tx| {
            for t in ACCOUNT_TABLES {
                tx.execute(&format!("DELETE FROM {t} WHERE account_id=?1"), params![a.as_str()])?;
            }
            Ok(())
        })?;
        self.blobs().remove_account(account).map(|_| ())
    }
}
