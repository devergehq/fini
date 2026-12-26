//! Who a message is from, as the reader, Reply and the attachment chips
//! judge it (REQ-SEC-15, REQ-SEC-16, REQ-ATT-38, D192). The rules are in
//! `fini_core::security::phishing`; this gathers what they need: the
//! provider's verdict from the message's own headers, and the people the user
//! knows from the mail held here. Nothing is fetched for it.

use super::state::{raw_in_memory, shared, ReaderState};
use crate::compose::addr;
use crate::state::mailbox::Mailbox;
use crate::views::main::model::SharedRef;
use fini_core::account::domain_of;
use fini_core::ids::AccountId;
use fini_core::label::Label;
use fini_core::mail::{Address, Message};
use fini_core::security::phishing::{check, Auth, KnownSenders, SenderFacts, SenderNotice};
use fini_mime::authres::AuthStatus;
use fini_mime::headers::RawHeader;
use fini_mime::trust::{select_verdict, ProviderBoundary};
use fini_rules::SenderKey;
use std::collections::BTreeSet;
use std::rc::Rc;

/// What [`Known`] was worked out from.
#[derive(Clone, PartialEq, Debug)]
struct Stamp {
    messages: u64,
    allowed: u64,
    own: Vec<(String, Option<String>)>,
    outbox: Vec<[String; 3]>,
    screeners: Vec<AccountId>,
}

/// The people the user knows and the lists they allowed, worked out once per
/// change. Right after an account is added little is held here, so fewer
/// lines are shown, never wrong ones.
pub struct Known {
    stamp: Stamp,
    people: KnownSenders,
    /// Lists allowed in the Screener of an account that has it on.
    lists: BTreeSet<(AccountId, String)>,
}

impl Known {
    fn notice(&self, account: &AccountId, f: &SenderFacts) -> Option<SenderNotice> {
        let allowed = f.list.as_ref().is_some_and(|l| self.lists.contains(&(account.clone(), l.clone())));
        check(f, &self.people, allowed)
    }
}

/// The user's own addresses: accounts and their aliases.
fn own(shared: &SharedRef) -> Vec<(String, Option<String>)> {
    let named = |n: &str| (!n.trim().is_empty()).then(|| n.to_owned());
    let mut v: Vec<_> = shared.borrow().mailbox.accounts.iter().map(|a| (a.account.email.clone(), named(&a.account.display_name))).collect();
    for a in &crate::compose::engine(shared).borrow().identities.accounts {
        v.extend(a.aliases.iter().map(|al| (al.email.clone(), al.display_name.as_deref().and_then(named).or_else(|| named(&a.display_name)))));
    }
    v
}

fn stamp(shared: &SharedRef) -> Stamp {
    let own = own(shared);
    let outbox = crate::compose::engine(shared).borrow().sends.iter().map(|s| [s.snapshot.to.clone(), s.snapshot.cc.clone(), s.snapshot.bcc.clone()]).collect();
    let s = shared.borrow();
    let mb = &s.mailbox;
    Stamp {
        messages: mb.messages.rev(),
        allowed: mb.allowed.rev(),
        own,
        outbox,
        screeners: mb.accounts.iter().filter(|a| a.account.screener_on).map(|a| a.id().clone()).collect(),
    }
}

/// Everyone the user has written to: Sent mail held here, and the Outbox.
fn written(mb: &Mailbox, outbox: &[[String; 3]]) -> Vec<Address> {
    let sent = mb.messages.values().filter(|m| m.labels.contains(&Label::Sent)).flat_map(|m| m.to.iter().chain(&m.cc).cloned());
    sent.chain(outbox.iter().flatten().flat_map(|f| addr::addresses(f))).collect()
}

/// The people and lists known now; the last answer while nothing changed.
pub fn known(shared_ref: &SharedRef) -> Rc<Known> {
    let stamp = stamp(shared_ref);
    if let Some(k) = shared().borrow().known.as_ref().filter(|k| k.stamp == stamp) {
        return k.clone();
    }
    let k = {
        let s = shared_ref.borrow();
        let mb = &s.mailbox;
        let own = stamp.own.iter().map(|(e, n)| Address::new(n.as_deref(), e.as_str()));
        let lists = mb.allowed.iter().filter(|a| stamp.screeners.contains(&a.account)).filter_map(|a| match &a.key {
            SenderKey::ListId(l) => Some((a.account.clone(), l.clone())),
            SenderKey::Address(_) => None,
        });
        Rc::new(Known { people: KnownSenders::new(own, written(mb, &stamp.outbox), fini_rules::pack::shipped_domains()), lists: lists.collect(), stamp })
    };
    shared().borrow_mut().known = Some(k.clone());
    k
}

/// The addresses of a header; what stands in its angle brackets when the
/// rest cannot be read, so that an odd one is not passed over.
fn addresses(value: &str) -> Vec<Address> {
    let v = addr::addresses(value);
    if !v.is_empty() {
        return v;
    }
    let inner = match (value.rfind('<'), value.rfind('>')) {
        (Some(a), Some(b)) if b > a => &value[a + 1..b],
        _ => value,
    };
    if domain_of(inner).is_empty() { vec![] } else { vec![Address::new(None, inner.trim())] }
}

fn auth(headers: &[RawHeader], boundary: &ProviderBoundary) -> (Auth, Vec<String>) {
    let Some(p) = select_verdict(headers, boundary).provider.map(|h| h.parsed) else { return (Auth::Unknown, vec![]) };
    let is = |m: &str, want: &[AuthStatus]| p.methods(m).any(|r| want.contains(&r.status));
    let signed = p.methods("dkim").filter(|r| r.status == AuthStatus::Pass).filter_map(|r| r.dkim_domain()).collect();
    let both = is("spf", &[AuthStatus::Fail, AuthStatus::SoftFail]) && is("dkim", &[AuthStatus::Fail]) && !is("dkim", &[AuthStatus::Pass]);
    let auth = if is("dmarc", &[AuthStatus::Fail]) {
        Auth::Fail
    } else if is("dmarc", &[AuthStatus::Pass]) {
        Auth::Pass
    } else if both {
        Auth::Fail
    } else {
        Auth::Unknown
    };
    (auth, signed)
}

/// What a message says about its sender, from its source. Nothing for mail
/// the user sent.
pub fn facts(m: &Message, headers: &[RawHeader], boundary: &ProviderBoundary) -> Option<SenderFacts> {
    if m.labels.contains(&Label::Sent) || m.labels.contains(&Label::Draft) {
        return None;
    }
    let header = |n: &str| headers.iter().find(|h| h.is(n)).map(|h| h.value.as_str());
    let written = header("From").and_then(|v| addresses(v).into_iter().next());
    let name = m.from.name.clone().or_else(|| written.as_ref().and_then(|a| a.name.clone()));
    let email = written.map_or_else(|| m.from.email.clone(), |a| a.email);
    let (auth, signed_by) = auth(headers, boundary);
    Some(SenderFacts {
        from: Address::new(name.as_deref(), email.as_str()),
        reply_to: header("Reply-To").map(addresses).unwrap_or_default(),
        auth,
        list: header("List-Id").and_then(fini_rules::item::list_id),
        signed_by,
    })
}

/// [`facts`] of a message whose source is held here.
pub fn facts_here(m: &Message) -> Option<SenderFacts> {
    let raw = raw_in_memory(&m.account_id, &m.id)?;
    let boundary = shared().borrow().boundary.clone();
    facts(m, &fini_mime::message::ParsedMessage::parse(&raw).headers, &boundary)
}

/// The line the reader shows for `m`; none until its source is here.
pub fn notice(shared: &SharedRef, m: &Message) -> Option<SenderNotice> {
    known(shared).notice(&m.account_id, &facts_here(m)?)
}

/// Waiting in the Screener (REQ-ATT-38).
pub fn in_screener(m: &Message) -> bool {
    m.in_inbox() && m.labels.contains(&Label::Screener)
}

/// Judge the open cards again when they, or the people known, have changed.
pub fn refresh(st: &mut ReaderState, shared: &SharedRef) {
    let k = known(shared);
    if st.judged_by.as_ref().is_some_and(|j| Rc::ptr_eq(j, &k)) {
        return;
    }
    let s = shared.borrow();
    for c in &mut st.cards {
        c.notice = c.facts.as_ref().and_then(|f| k.notice(&c.account, f));
        c.in_screener = s.mailbox.messages.get(&c.id).is_some_and(in_screener);
    }
    drop(s);
    st.judged_by = Some(k);
}
