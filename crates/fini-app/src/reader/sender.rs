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
use fini_core::security::auth::AuthResult;
use fini_core::security::phishing::{check, Auth, KnownSenders, SenderFacts, SenderNotice};
use fini_mime::authres::AuthStatus;
use fini_mime::headers::RawHeader;
use fini_mime::trust::{select_verdict, ProviderBoundary};
use fini_rules::SenderKey;
use std::collections::BTreeSet;
use std::rc::Rc;

/// What the people in [`Known`] were worked out from.
#[derive(Clone, PartialEq, Debug)]
struct Stamp {
    /// The Sent mail held: no other change of the mail counts.
    sent: u64,
    own: Vec<(String, Option<String>)>,
    outbox: Vec<[String; 3]>,
}

/// The people the user knows and the lists they allowed, each worked out once
/// per change. Right after an account is added little is held here, so fewer
/// lines are shown, never wrong ones.
pub struct Known {
    stamp: Stamp,
    people: Rc<KnownSenders>,
    /// The allowed senders, and the accounts with the Screener on, that
    /// `lists` was read from.
    allowed: (u64, Vec<AccountId>),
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
    // Mail that came from no hub has no such number: any change counts.
    Stamp { sent: s.mailbox.sent_rev.unwrap_or_else(|| s.mailbox.messages.rev()), own, outbox }
}

/// Everyone the user has written to: Sent mail held here, and the Outbox.
fn written(mb: &Mailbox, outbox: &[[String; 3]]) -> Vec<Address> {
    let sent = mb.messages.values().filter(|m| m.labels.contains(&Label::Sent)).flat_map(|m| m.to.iter().chain(&m.cc).cloned());
    sent.chain(outbox.iter().flatten().flat_map(|f| addr::addresses(f))).collect()
}

/// The people and lists known now; the last answer while nothing changed.
pub fn known(shared_ref: &SharedRef) -> Rc<Known> {
    let stamp = stamp(shared_ref);
    let s = shared_ref.borrow();
    let mb = &s.mailbox;
    let allowed = (mb.allowed.rev(), mb.accounts.iter().filter(|a| a.account.screener_on).map(|a| a.id().clone()).collect::<Vec<_>>());
    let last = shared().borrow().known.clone();
    let people = match &last {
        Some(k) if k.stamp == stamp && k.allowed == allowed => return k.clone(),
        Some(k) if k.stamp == stamp => k.people.clone(),
        _ => {
            shared().borrow_mut().people_worked_out += 1;
            let own = stamp.own.iter().map(|(e, n)| Address::new(n.as_deref(), e.as_str()));
            Rc::new(KnownSenders::new(own, written(mb, &stamp.outbox), fini_rules::pack::shipped_domains()))
        }
    };
    let lists = mb.allowed.iter().filter(|a| allowed.1.contains(&a.account)).filter_map(|a| match &a.key {
        SenderKey::ListId(l) => Some((a.account.clone(), l.clone())),
        SenderKey::Address(_) => None,
    });
    let k = Rc::new(Known { people, lists: lists.collect(), stamp, allowed });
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

fn result(s: &AuthStatus) -> AuthResult {
    match s {
        AuthStatus::Pass => AuthResult::Pass,
        AuthStatus::Fail => AuthResult::Fail,
        AuthStatus::SoftFail => AuthResult::SoftFail,
        AuthStatus::Neutral => AuthResult::Neutral,
        AuthStatus::None => AuthResult::None,
        AuthStatus::TempError => AuthResult::TempError,
        AuthStatus::PermError => AuthResult::PermError,
        AuthStatus::Policy | AuthStatus::BestGuessPass | AuthStatus::Other => AuthResult::Other,
    }
}

/// The provider's verdict, and the domains whose signature it found valid.
fn auth(headers: &[RawHeader], boundary: &ProviderBoundary) -> (Auth, Vec<String>) {
    let Some(p) = select_verdict(headers, boundary).provider.map(|h| h.parsed) else { return (Auth::Unknown, vec![]) };
    let of = |m: &str| p.methods(m).map(|r| result(&r.status)).collect::<Vec<_>>();
    let signed = p.methods("dkim").filter(|r| r.status == AuthStatus::Pass).filter_map(|r| r.dkim_domain()).collect();
    (Auth::of(&of("spf"), &of("dkim"), &of("dmarc")), signed)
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

/// [`facts`] of a message whose source is held here; none if it can't be read.
pub fn facts_here(m: &Message) -> Option<SenderFacts> {
    let raw = raw_in_memory(&m.account_id, &m.id)?;
    let boundary = shared().borrow().boundary.clone();
    let facts = || facts(m, &fini_mime::message::ParsedMessage::parse(&raw).headers, &boundary);
    crate::integration::guard::caught_now(facts)
        .inspect_err(|place| tracing::warn!(account = %m.account_id.as_str(), place, "reader: a message's sender can't be read"))
        .ok()?
}

/// The line the reader shows for `m`; none until its source is here.
pub fn notice(shared: &SharedRef, m: &Message) -> Option<SenderNotice> {
    known(shared).notice(&m.account_id, &facts_here(m)?)
}

/// What a source says of its sender when it comes after Reply (REQ-SEC-15).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Late {
    /// Reply would have opened without a question.
    Fine,
    /// It failed the sender check: the domain it claims to be from.
    Unconfirmed(String),
    /// It can't be worked out.
    Unknown,
}

/// The sender of `m`, whose headers these are.
pub fn late(shared_ref: &SharedRef, m: &Message, headers: &[RawHeader]) -> Late {
    let boundary = shared().borrow().boundary.clone();
    let Ok(facts) = crate::integration::guard::caught_now(|| facts(m, headers, &boundary)) else { return Late::Unknown };
    match facts.and_then(|f| known(shared_ref).notice(&m.account_id, &f)) {
        Some(SenderNotice::Unconfirmed { domain }) => Late::Unconfirmed(domain),
        _ => Late::Fine,
    }
}

/// Waiting in the Screener (REQ-ATT-38).
pub fn in_screener(m: &Message) -> bool {
    m.in_inbox() && m.labels.contains(&Label::Screener)
}

/// Judge the open cards again when they, the people known, or the mail (a
/// sender let in from the Screener) have changed.
pub fn refresh(st: &mut ReaderState, shared: &SharedRef) {
    let k = known(shared);
    let s = shared.borrow();
    let mail = s.mailbox.messages.rev();
    if st.judged_by.as_ref().is_some_and(|(j, m)| Rc::ptr_eq(j, &k) && *m == mail) {
        return;
    }
    for c in &mut st.cards {
        c.notice = c.facts.as_ref().and_then(|f| k.notice(&c.account, f));
        c.in_screener = s.mailbox.messages.get(&c.id).is_some_and(in_screener);
    }
    drop(s);
    st.judged_by = Some((k, mail));
}
