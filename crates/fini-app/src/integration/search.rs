//! Live search over the running integration (07): every connected account's
//! `Arc<dyn Provider>` from the [`Hub`], the triage model for what Fini
//! answers locally, and the store's full-text index for the results that
//! paint first. Installed at boot by [`super::runtime::boot`].

use super::engine::Hub;
use crate::search::engine::LocalData;
use crate::search::live::{Backend, Fetched};
use crate::search::local::{self, Doc};
use crate::search::plan::SearchAccount;
use crate::search::query::Node;
use crate::search::source::{Hit, ProviderSource, SearchSource};
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, ThreadId};
use fini_core::label::Label;
use fini_core::mail::Message;
use std::sync::Arc;

/// Most local full-text matches painted before the providers answer.
pub const FTS_LIMIT: usize = 200;

pub struct HubBackend {
    pub hub: Arc<Hub>,
}

impl HubBackend {
    pub fn new(hub: Arc<Hub>) -> Self {
        HubBackend { hub }
    }

    /// Fetch send-as aliases for accounts that have none yet (REQ-SRC-22),
    /// on the runtime; later searches expand `from:me` with them.
    fn warm_aliases(&self, ids: &[(AccountId, Arc<dyn fini_provider::Provider>)]) {
        let mut have = self.hub.aliases.lock().unwrap();
        for (id, p) in ids {
            if have.contains_key(id) {
                continue;
            }
            have.insert(id.clone(), vec![]);
            let (hub, id, p) = (self.hub.clone(), id.clone(), p.clone());
            let _ = super::runtime::spawn(async move {
                match p.list_send_as().await {
                    Ok(list) => {
                        let v = list.into_iter().filter(|a| !a.is_primary).map(|a| a.email).collect();
                        hub.aliases.lock().unwrap().insert(id, v);
                    }
                    Err(_) => {
                        hub.aliases.lock().unwrap().remove(&id);
                    }
                }
            });
        }
    }
}

impl Backend for HubBackend {
    fn accounts(&self) -> Vec<(SearchAccount, Arc<dyn SearchSource>)> {
        let providers: Vec<(AccountId, Arc<dyn fini_provider::Provider>)> =
            self.hub.providers.lock().unwrap().iter().map(|(a, p)| (a.clone(), p.clone())).collect();
        self.warm_aliases(&providers);
        let removed = self.hub.removed.lock().unwrap().clone();
        let t = self.hub.triage.lock().unwrap();
        let aliases = self.hub.aliases.lock().unwrap();
        providers
            .into_iter()
            .filter(|(id, _)| !removed.contains(id))
            .filter_map(|(id, p)| {
                let info = t.inbox.accounts.get(&id)?;
                let account = SearchAccount {
                    id: id.clone(),
                    name: info.name.clone(),
                    words: vec![info.account.display_name.clone(), info.search_word.clone()],
                    address: info.account.email.clone(),
                    storage: info.account.state_storage,
                    aliases: aliases.get(&id).cloned().unwrap_or_default(),
                };
                let src: Arc<dyn SearchSource> = Arc::new(ProviderSource::new(id, p));
                Some((account, src))
            })
            .collect()
    }

    /// `thread_meta` for the thread, then `get_raw` for each message.
    fn fetch_thread(&self, account: &AccountId, thread: &ThreadId) -> Option<futures::future::BoxFuture<'static, Result<Fetched, fini_provider::ProviderError>>> {
        let p = self.hub.providers.lock().unwrap().get(account).cloned()?;
        let (account, thread) = (account.clone(), thread.clone());
        Some(Box::pin(async move {
            let metas = p.thread_meta(thread.as_str()).await?;
            let names = std::collections::HashMap::new();
            let mut messages: Vec<Message> = metas.iter().map(|m| super::item::message_of(&account, m, &names)).collect();
            messages.sort_by_key(|m| m.date_ms);
            let mut raw = vec![];
            for m in &messages {
                if let Ok(b) = p.get_raw(m.id.as_str()).await {
                    raw.push((m.id.clone(), b));
                }
            }
            Ok(Fetched { messages, raw })
        }))
    }

    fn local(&self) -> Arc<dyn LocalData> {
        Arc::new(TriageLocal { hub: self.hub.clone() })
    }

    /// The store's FTS5 index over the query's free-text and `subject:`
    /// words, each match then checked against the whole query.
    fn fts(&self, query: &Node, accounts: &[AccountId]) -> Vec<Hit> {
        let Some(storage) = crate::storage::installed() else { return vec![] };
        fts_hits(&storage.store, query, accounts)
    }
}

/// Local full-text matches for `query` from `store`, newest first.
pub fn fts_hits(store: &fini_store::Store, query: &Node, accounts: &[AccountId]) -> Vec<Hit> {
    let words = local::highlight_terms(query);
    if words.is_empty() {
        return vec![];
    }
    let Ok(found) = store.search_prefix(&words.join(" "), accounts, FTS_LIMIT) else { return vec![] };
    let mut out: Vec<Hit> = found
        .into_iter()
        .filter_map(|f| store.message(&f.account, &f.message).ok().flatten())
        .filter(|m| local::matches(query, &doc(m)))
        .map(|m| hit(&m))
        .collect();
    out.sort_by(|a, b| b.date_ms.cmp(&a.date_ms));
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|h| seen.insert(h.key()));
    out
}

fn addr(a: &fini_core::mail::Address) -> String {
    match &a.name {
        Some(n) if !n.is_empty() => format!("{n} <{}>", a.email),
        _ => a.email.clone(),
    }
}

/// A message as a result row.
pub fn hit(m: &Message) -> Hit {
    Hit {
        account: m.account_id.clone(),
        thread: m.thread_id.clone(),
        message: m.id.clone(),
        date_ms: m.date_ms,
        subject: m.subject.clone(),
        from: addr(&m.from),
        snippet: m.snippet.clone(),
    }
}

/// A message's searchable text, for local matching.
pub fn doc(m: &Message) -> Doc {
    Doc {
        subject: m.subject.clone(),
        from: addr(&m.from),
        to: m.to.iter().chain(&m.cc).map(addr).collect::<Vec<_>>().join(", "),
        body: m.snippet.clone(),
        labels: m.labels.iter().map(|l| l.to_string()).collect(),
        unread: m.labels.contains(&Label::Unread),
        starred: m.labels.contains(&Label::Starred),
        has_attachment: false,
    }
}

/// What the triage model answers locally.
pub struct TriageLocal {
    pub hub: Arc<Hub>,
}

impl LocalData for TriageLocal {
    /// A Local-only account's threads of `class` (D16): the thread's
    /// Reclassify override, else its newest message's class.
    fn class_messages(&self, account: &AccountId, class: MailClass) -> Vec<Hit> {
        let t = self.hub.triage.lock().unwrap();
        let mut out = vec![];
        for k in t.inbox.thread_keys().filter(|k| &k.account == account) {
            let msgs = t.inbox.thread_messages(k);
            let Some(newest) = msgs.iter().max_by_key(|m| m.date_ms) else { continue };
            let c = t.inbox.thread(k).and_then(|th| th.class_override).or_else(|| {
                t.inbox.meta(&fini_triage::MessageKey { account: account.clone(), message: newest.id.clone() }).map(|m| m.classification.class)
            });
            if c == Some(class) {
                out.push(hit(newest));
            }
        }
        out.sort_by(|a, b| b.date_ms.cmp(&a.date_ms));
        out
    }

    /// No agent touches mail in M1 (agents are M2): the audit log is empty.
    fn audit_ids(&self, _: &AccountId, _: &str) -> Vec<String> {
        vec![]
    }

    /// Messages in the synced model dated within the window: mail that
    /// arrived in the last five minutes has necessarily just been synced
    /// (REQ-SRC-23).
    fn synced_since(&self, since_ms: i64) -> Vec<(Hit, Doc)> {
        let t = self.hub.triage.lock().unwrap();
        let mut out = vec![];
        for k in t.inbox.thread_keys() {
            for m in t.inbox.thread_messages(k) {
                if m.date_ms >= since_ms {
                    out.push((hit(m), doc(m)));
                }
            }
        }
        out
    }
}
