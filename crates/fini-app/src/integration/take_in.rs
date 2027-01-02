//! Taking a conversation in before sync comes to it (REQ-SRC-11, D240): a
//! command was run on a search result that is not on this Mac. Its rows go into
//! sync's own store, as a first sync's do, and into triage in one step with the
//! command. Until that step the sync loop leaves them alone.

use super::engine::{fetch_one, log_stopped, Cmd, Hub, OPENED_PATIENCE, OPENED_TRIES};
use super::guard::caught_now;
use super::item::{labels_of, read_mail, Read};
use crate::reader::fetch::Why;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::label::Label;
use fini_provider::{MessageMeta, ProviderError};
use fini_sync::RawCache;
use fini_triage::{MessageKey, Triage};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

/// The message is in Trash or Spam at the provider.
pub(crate) fn away(m: &MessageMeta) -> bool {
    m.mailboxes.contains("TRASH") || m.mailboxes.contains("SPAM")
}

/// How long to wait for a poll that may bring the conversation as new mail.
const POLL_PATIENCE: Duration = Duration::from_secs(5);

/// The messages being taken in: `None` until they are in triage, then the
/// labels they went in with, until the loop has seen it. Locked after `triage`.
pub type Taking = BTreeMap<(AccountId, String), Option<BTreeSet<Label>>>;

/// What came of asking for a conversation.
pub enum Asked {
    /// Sync brought it meanwhile.
    Here,
    /// Its mail, for [`TakenIn::enter`].
    Come(TakenIn),
    Failed(Why),
}

/// A conversation in the store and not yet in triage. Dropped without
/// [`TakenIn::enter`], its mail loads as any that sync finds.
pub struct TakenIn {
    hub: Arc<Hub>,
    account: AccountId,
    mail: Vec<(Read, BTreeSet<Label>)>,
    ids: Vec<String>,
}

impl TakenIn {
    /// Put the mail into the model. The caller holds the model until its command
    /// has run, so nothing shows, counts or announces the mail before that.
    pub fn enter(mut self, t: &mut Triage, now_ms: i64) {
        for (read, labels) in std::mem::take(&mut self.mail) {
            let id = read.mail.item.message.id.clone();
            let key = MessageKey { account: self.account.clone(), message: id.clone() };
            if t.inbox.message(&key).is_some() {
                continue;
            }
            if let Some(a) = read.mail.local_auth {
                self.hub.local_auth.lock().unwrap().insert(id.clone(), a);
            }
            if let Some(p) = read.parts {
                self.hub.parts.lock().unwrap().insert(id.clone(), p);
            }
            t.take_in(read.mail.item, now_ms);
            self.hub.taking.lock().unwrap().insert((self.account.clone(), id.0), Some(labels));
        }
        log_stopped(&self.account, t.take_stopped());
    }
}

impl Drop for TakenIn {
    fn drop(&mut self) {
        let mut taking = self.hub.taking.lock().unwrap();
        for id in self.ids.drain(..) {
            let k = (self.account.clone(), id);
            if taking.get(&k).is_some_and(Option::is_none) {
                taking.remove(&k);
            }
        }
    }
}

/// Ask the account for a conversation and put it into its store. `have`:
/// sources the reader fetched already.
pub async fn ask(hub: Arc<Hub>, account: AccountId, thread: ThreadId, have: Vec<(MessageId, Arc<Vec<u8>>)>) -> Asked {
    let it = get(&hub, &account, &thread, have);
    match tokio::time::timeout(OPENED_PATIENCE, it).await {
        Ok(Ok(got)) => got,
        Ok(Err(why)) => Asked::Failed(why),
        Err(_) => {
            tracing::warn!(account = %account.as_str(), "search: a conversation took too long to come");
            Asked::Failed(Why::Connection)
        }
    }
}

async fn get(hub: &Arc<Hub>, account: &AccountId, thread: &ThreadId, have: Vec<(MessageId, Arc<Vec<u8>>)>) -> Result<Asked, Why> {
    let provider = hub.providers.lock().unwrap().get(account).cloned().ok_or(Why::Other)?;
    let (store, on) = hub.waiting.store_of(account).ok_or(Why::Connection)?;
    let mut tries = 1;
    let mut metas = loop {
        match provider.thread_meta(thread.as_str()).await {
            Err(ProviderError::RateLimited { .. }) if tries < OPENED_TRIES => tries += 1,
            Err(e) => {
                tracing::warn!(account = %account.as_str(), error = ?e, "search: a conversation did not come");
                return Err((&e).into());
            }
            Ok(m) => break m,
        }
    };
    // As a first sync does: nothing from Trash or Spam, unless all of it is there.
    metas = fini_core::mail::that_count(metas, away);
    let inbox = |m: &MessageMeta| m.mailboxes.contains("INBOX");
    // What came a moment ago is new mail, and sync brings it as that: screened
    // and announced. A first sync still on its way brings it as this does.
    if metas.iter().any(inbox) && !matches!(store.cursor(account), Ok(None)) {
        let (tell, told) = tokio::sync::oneshot::channel();
        hub.looks.lock().unwrap().push((account.clone(), tell));
        hub.request(Cmd::PollAccount(account.clone()));
        let _ = tokio::time::timeout(POLL_PATIENCE, told).await;
    }
    let is_here = || hub.triage.lock().unwrap().inbox.thread_keys().any(|k| k.account == *account && k.thread == *thread);
    if is_here() {
        return Ok(Asked::Here);
    }
    // The sources of inbox mail, as sync has them; what is elsewhere is sorted
    // by its row, unless its source is here.
    let pid = fini_provider::AccountId::new(account.as_str());
    for (id, raw) in have {
        if metas.iter().any(|m| m.provider_message_id == id.0) && !hub.raw.contains(&pid, id.as_str()) {
            hub.raw.put(&pid, id.as_str(), &raw);
        }
    }
    let ids: Vec<MessageId> = metas.iter().filter(|m| inbox(m)).map(|m| MessageId::new(m.provider_message_id.as_str())).collect();
    let got = futures::future::join_all(ids.iter().map(|id| fetch_one(hub, account, id))).await;
    for (id, got) in ids.iter().zip(got) {
        match got {
            Ok(()) => {}
            Err(Why::Gone) => metas.retain(|m| m.provider_message_id != id.0),
            Err(why) => return Err(why),
        }
    }
    if metas.is_empty() {
        return Err(Why::Gone);
    }
    let dns = hub.dns.lock().unwrap().clone();
    let mut verdicts = HashMap::new();
    for m in metas.iter().filter(|m| inbox(m)) {
        let id = &m.provider_message_id;
        let verdict = match (store.local_auth(account, id).ok().flatten(), hub.raw.get(&pid, id), dns.clone()) {
            (Some(v), _, _) => Some(v),
            (None, Some(raw), Some(dns)) => tokio::task::spawn_blocking(move || caught_now(|| fini_mime::localauth::verify_at_sync(&raw, &*dns)).ok()).await.ok().flatten(),
            _ => None,
        };
        verdicts.extend(verdict.map(|v| (id.clone(), v)));
    }
    let names = store.label_names(account).map_err(|why| {
        tracing::error!(account = %account.as_str(), %why, "search: a conversation could not be taken in");
        Why::Other
    })?;
    let read = |m: &MessageMeta| read_mail(account, m, &names, hub.raw.get(&pid, &m.provider_message_id).as_deref(), verdicts.get(&m.provider_message_id).cloned());
    // From here on the loop waits for the command, or for the drop.
    let mut taken = TakenIn { hub: hub.clone(), account: account.clone(), mail: vec![], ids: vec![] };
    {
        let t = hub.triage.lock().unwrap();
        let mut taking = hub.taking.lock().unwrap();
        for m in &metas {
            let (k, message) = ((account.clone(), m.provider_message_id.clone()), MessageId::new(m.provider_message_id.as_str()));
            if t.inbox.message(&MessageKey { account: account.clone(), message }).is_none() && !taking.contains_key(&k) {
                taken.ids.push(k.1.clone());
                taking.insert(k, None);
            }
        }
    }
    let rows: Vec<(MessageMeta, Read)> = metas.into_iter().map(|m| (read(&m), m)).map(|(r, m)| (r.row.clone().unwrap_or(m), r)).collect();
    store.add_messages(account, rows.iter().map(|(m, _)| m.clone()).collect(), &on).map_err(|why| {
        tracing::error!(account = %account.as_str(), %why, "search: a conversation could not be saved on this Mac");
        Why::Other
    })?;
    for (row, r) in rows {
        let id = &row.provider_message_id;
        // Sync may have stored it first, and knows it better.
        let Ok(Some(now)) = store.message(account, id) else { return Err(Why::Other) };
        let r = if now == row { r } else { read(&now) };
        if let Some(v) = verdicts.get(id) {
            store.set_local_auth(account, id, v);
        }
        log_stopped(account, r.stopped.clone());
        taken.mail.push((r, labels_of(&now, &names)));
    }
    if is_here() {
        return Ok(Asked::Here);
    }
    Ok(Asked::Come(taken))
}
