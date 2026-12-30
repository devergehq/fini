//! Building `fini_rules::MailItem` at ingest, from what sync cached
//! (`fini_provider::MessageMeta`) plus the raw message parsed by fini-mime.
//!
//! Authentication is the locally verified result (REQ-SEC-14, REQ-RDR-20):
//! `fini_mime::localauth::verify_at_sync` runs here, at sync, against a
//! [`TxtSource`], never when a message is opened (REQ-USR-10). Claimed
//! `Authentication-Results` headers are never trusted for a verdict (D46).

use crate::attachments::meta::{summary, Summary};
use fini_core::guard::caught_now;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::label::Label;
use fini_core::mail::{Address, Message};
use fini_mime::authres::AuthStatus;
use fini_mime::localauth::{verify_at_sync, LocalAuthResult, TxtSource};
use fini_mime::ParsedMessage;
use fini_provider::model::MessageMeta;
use fini_rules::{AuthResults, AuthVerdict, DkimSignature, MailItem};
use std::collections::{BTreeSet, HashMap};

/// A `TxtSource` that answers nothing: every DKIM key and DMARC record is
/// missing, so signatures come out `None`/`TempError`, never `Pass`.
pub struct NoDns;

impl TxtSource for NoDns {
    fn txt(&self, _name: &str) -> Option<Vec<String>> {
        None
    }
}

/// Map a provider mailbox id to a core label, using the account's
/// id → name table (user labels have opaque ids like `Label_12`).
pub fn label_of(id: &str, names: &HashMap<String, String>) -> Label {
    Label::parse(names.get(id).map(String::as_str).unwrap_or(id))
}

/// The core labels for a cached message.
pub fn labels_of(meta: &MessageMeta, names: &HashMap<String, String>) -> BTreeSet<Label> {
    meta.mailboxes.iter().map(|id| label_of(id, names)).collect()
}

fn address(a: &fini_provider::model::Address) -> Address {
    Address { name: a.name.clone(), email: a.email.clone() }
}

/// The core message for a cached provider message.
pub fn message_of(account: &AccountId, meta: &MessageMeta, names: &HashMap<String, String>) -> Message {
    Message {
        id: MessageId::new(meta.provider_message_id.clone()),
        thread_id: ThreadId::new(meta.provider_thread_id.clone()),
        account_id: account.clone(),
        rfc822_id: meta.rfc822_message_id.clone(),
        from: meta.from.as_ref().map(address).unwrap_or(Address { name: None, email: String::new() }),
        // Only the source has it: compose takes it from there (REQ-CMP-06).
        reply_to: vec![],
        to: meta.to.iter().map(address).collect(),
        cc: meta.cc.iter().map(address).collect(),
        subject: meta.subject.clone().unwrap_or_default(),
        // Gmail's snippet is HTML-escaped; decoded once, here (D162).
        snippet: crate::state::text::decode_entities(&meta.snippet),
        date_ms: meta.internal_date_ms,
        labels: labels_of(meta, names),
        history_id: None,
    }
}

/// Convert fini-mime's stored local result into the rules' verdicts.
pub fn auth_results(local: &LocalAuthResult) -> AuthResults {
    let verdict = |s: AuthStatus| match s {
        AuthStatus::Pass => AuthVerdict::Pass,
        AuthStatus::Fail | AuthStatus::SoftFail | AuthStatus::PermError => AuthVerdict::Fail,
        _ => AuthVerdict::None,
    };
    AuthResults {
        dkim: local
            .dkim
            .iter()
            .map(|d| DkimSignature { domain: d.domain.to_ascii_lowercase(), pass: d.status == AuthStatus::Pass })
            .collect(),
        dmarc: local.dmarc.map(verdict).unwrap_or_default(),
        // SPF is never evaluated locally (D4, D61).
        spf: AuthVerdict::None,
    }
}

/// What ingest knows about one message: the classifier input and the stored
/// local authentication result (shown later by the metadata panel).
pub struct Ingested {
    pub item: MailItem,
    pub local_auth: Option<LocalAuthResult>,
}

/// Build the classifier's input. `raw` is the RFC 5322 source when sync could
/// fetch it; without it the item carries no headers and no auth (stage 7/8
/// still classify it, REQ-USR-09).
pub fn mail_item(account: &AccountId, meta: &MessageMeta, names: &HashMap<String, String>, raw: Option<&[u8]>, dns: &dyn TxtSource) -> Ingested {
    let local = raw.map(|r| verify_at_sync(r, dns));
    mail_item_verified(account, meta, names, raw, local)
}

/// Build the classifier's input with the local DKIM/DMARC verdict sync
/// already stored for the message (`SyncStore::local_auth`, REQ-SEC-14), so
/// ingest makes no DNS lookup of its own.
pub fn mail_item_verified(account: &AccountId, meta: &MessageMeta, names: &HashMap<String, String>, raw: Option<&[u8]>, local: Option<LocalAuthResult>) -> Ingested {
    let message = message_of(account, meta, names);
    let mut item = MailItem::new(message);
    let Some(raw) = raw else {
        return Ingested { item, local_auth: None };
    };
    let parsed = ParsedMessage::parse(raw);
    item.headers = parsed.headers.iter().map(|h| (h.name.clone(), h.value.clone())).collect();
    item.body_text = parsed
        .text_bodies
        .iter()
        .map(|b| b.text.clone())
        .next()
        .or_else(|| parsed.html_as_text())
        .unwrap_or_default();
    if let Some(local) = &local {
        item.auth = auth_results(local);
    }
    Ingested { item, local_auth: local }
}

/// What a load made of one message.
pub struct Read {
    pub mail: Ingested,
    /// What the list shows of its files, from its source.
    pub parts: Option<Summary>,
    /// The row, where the source had what it lacked: to be stored.
    pub row: Option<MessageMeta>,
    /// The places in Fini's code that stopped on it, for the log.
    pub stopped: Vec<String>,
}

/// Read one message for the list. This is work on its bytes alone: a message it stops on
/// goes on as its row (D220). The store, the network and every lock are outside.
pub fn read_mail(account: &AccountId, meta: &MessageMeta, names: &HashMap<String, String>, raw: Option<&[u8]>, local: Option<LocalAuthResult>) -> Read {
    let mut stopped = vec![];
    let filled = match raw.map(|r| caught_now(|| fini_sync::fill_from_source(meta, r))) {
        Some(Ok(row)) => Some(row),
        Some(Err(place)) => {
            stopped.push(place);
            None
        }
        // Its source did not come. With neither sender nor subject, nothing did: there is
        // nothing to sort it by.
        None if meta.mailboxes.contains("INBOX") && meta.from.is_none() && meta.subject.is_none() => None,
        None => Some(None),
    };
    let parts = raw.and_then(|r| caught_now(|| summary(r)).map_err(|place| stopped.push(place)).ok());
    let readable = filled.is_some();
    let row = filled.flatten();
    let meta = row.as_ref().unwrap_or(meta);
    let whole = readable.then(|| caught_now(|| mail_item_verified(account, meta, names, raw, local.clone())).map_err(|place| stopped.push(place)).ok()).flatten();
    let mail = whole.unwrap_or_else(|| {
        let message = caught_now(|| message_of(account, meta, names)).unwrap_or_else(|place| {
            stopped.push(place);
            message_of(account, &MessageMeta { snippet: String::new(), ..meta.clone() }, names)
        });
        Ingested { item: MailItem::unreadable(message), local_auth: raw.and(local) }
    });
    Read { mail, parts, row, stopped }
}
