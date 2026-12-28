//! What each account is asked (07 "The documented rewrites"):
//! 1. `account:` and `agent:` are removed (routing; a local id filter);
//! 2. `class:` becomes `{label:fini-<class> label:fini-class-<class>}` on "On this account" accounts,
//!    and a local filter on "Local only" accounts;
//! 3. Gmail `from:me` becomes `from:(me OR <alias> …)`;
//!
//! and nothing else changes (REQ-SRC-03, REQ-SRC-04, REQ-SRC-22).

use super::query::{map_terms, without, Node, OrStyle, Term, Value};
use fini_core::account::StateStorage;
use fini_core::class::MailClass;
use fini_core::ids::AccountId;

/// What the planner needs to know about one account.
#[derive(Clone, Debug)]
pub struct SearchAccount {
    pub id: AccountId,
    /// The name it is shown by ("Deverge").
    pub name: String,
    /// What a search may call it besides: its Description, and the short
    /// label it had before D215.
    pub words: Vec<String>,
    pub address: String,
    pub storage: StateStorage,
    /// Send-as aliases (`users.settings.sendAs`), primary excluded.
    pub aliases: Vec<String>,
}

/// An account's name as a search has it: a quote mark ends a phrase, so the
/// name goes without them (D215).
pub fn spoken(name: &str) -> String {
    name.replace('"', "").split_whitespace().collect::<Vec<_>>().join(" ")
}

impl SearchAccount {
    /// Whether `account:<v>` names this account.
    pub fn matches(&self, v: &str) -> bool {
        let v = spoken(v).to_lowercase();
        if v.is_empty() {
            return false;
        }
        std::iter::once(&self.name).chain(&self.words).any(|n| spoken(n).to_lowercase() == v) || self.address.to_lowercase() == v || self.id.as_str().eq_ignore_ascii_case(&v) || self.address.to_lowercase().contains(&v)
    }
}

/// One account's share of a query.
#[derive(Clone, Debug, PartialEq)]
pub struct AccountPlan {
    pub account: AccountId,
    /// The `q` sent to the provider; `None` sends no search request.
    pub q: Option<String>,
    /// Local-only `class:` filter (D16): resolved from the store.
    pub local_class: Option<MailClass>,
    /// `agent:<client>` values: resolved from the audit log.
    pub agents: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub accounts: Vec<AccountPlan>,
    /// Rewrites applied, for the request log.
    pub rewrites: Vec<String>,
}

pub fn class_of(v: &str) -> Option<MailClass> {
    match v.to_ascii_lowercase().as_str() {
        "critical" => Some(MailClass::Critical),
        "important" => Some(MailClass::Important),
        "notification" | "notifications" => Some(MailClass::Notification),
        "marketing" => Some(MailClass::Marketing),
        _ => None,
    }
}

/// The Gmail label search name of a class (REQ-TRI-14's `Fini/<class>` label;
/// Gmail searches a nested label with `/` and spaces as `-`, lower-cased).
pub fn class_label(c: MailClass) -> &'static str {
    match c {
        MailClass::Critical => "fini-critical",
        MailClass::Important => "fini-important",
        MailClass::Notification => "fini-notification",
        MailClass::Marketing => "fini-marketing",
    }
}

/// The search name of the class's label up to 0.1.5 (`fini/class/critical`),
/// which an account holds until its labels are renamed (fini-gmail).
pub fn legacy_class_label(c: MailClass) -> &'static str {
    match c {
        MailClass::Critical => "fini-class-critical",
        MailClass::Important => "fini-class-important",
        MailClass::Notification => "fini-class-notification",
        MailClass::Marketing => "fini-class-marketing",
    }
}

/// `class:<c>` as Gmail search: either name of the class label, so mail is found
/// before and after the account's labels are renamed.
fn class_search(c: MailClass) -> Node {
    Node::Or(vec![Node::word(Some("label"), class_label(c)), Node::word(Some("label"), legacy_class_label(c))], OrStyle::Braces)
}

fn is_op(t: &Term, op: &str) -> bool {
    t.op.as_deref() == Some(op)
}

fn value_text(t: &Term) -> Option<String> {
    match &t.value {
        Value::Word(w) | Value::Phrase(w) => Some(w.clone()),
        Value::Group(g) => Some(g.to_string()),
    }
}

/// Plan `query` over `accounts`.
pub fn plan(query: &Node, accounts: &[SearchAccount]) -> Plan {
    let mut rewrites = vec![];
    let terms = query.terms();
    let named: Vec<String> = terms.iter().filter(|(t, neg)| !neg && is_op(t, "account")).filter_map(|(t, _)| value_text(t)).collect();
    let agents: Vec<String> = terms.iter().filter(|(t, neg)| !neg && is_op(t, "agent")).filter_map(|(t, _)| value_text(t)).collect();
    if !named.is_empty() {
        rewrites.push("account: routed".into());
    }
    if !agents.is_empty() {
        rewrites.push("agent: resolved from the audit log".into());
    }
    let routed: Vec<&SearchAccount> = accounts.iter().filter(|a| named.is_empty() || named.iter().any(|n| a.matches(n))).collect();
    let base = without(query, &|t| is_op(t, "account") || is_op(t, "agent"));
    let mut out = vec![];
    for a in routed {
        let mut local_class = None;
        let node = match (&base, a.storage) {
            (None, _) => None,
            (Some(n), StateStorage::OnAccount) => Some(map_terms(n, &|t| {
                if is_op(t, "class") {
                    let c = value_text(t).and_then(|v| class_of(&v))?;
                    Some(class_search(c))
                } else {
                    None
                }
            })),
            (Some(n), StateStorage::LocalOnly) => {
                for (t, neg) in n.terms() {
                    if !neg && is_op(t, "class") {
                        local_class = value_text(t).and_then(|v| class_of(&v));
                    }
                }
                without(n, &|t| is_op(t, "class"))
            }
        };
        // Rewrite 3: from:me with the account's aliases.
        let node = node.map(|n| {
            if a.aliases.is_empty() {
                return n;
            }
            map_terms(&n, &|t| {
                if is_op(t, "from") && matches!(&t.value, Value::Word(w) if w.eq_ignore_ascii_case("me")) {
                    let mut alts = vec![Node::word(None, "me")];
                    alts.extend(a.aliases.iter().map(|x| Node::word(None, x)));
                    Some(Node::Term(Term { op: Some("from".into()), value: Value::Group(Box::new(Node::Or(alts, OrStyle::Keyword))) }))
                } else {
                    None
                }
            })
        });
        out.push(AccountPlan { account: a.id.clone(), q: node.map(|n| n.to_string()), local_class, agents: agents.clone() });
    }
    if terms.iter().any(|(t, _)| is_op(t, "class")) {
        rewrites.push("class: translated per account storage".into());
    }
    if terms.iter().any(|(t, _)| is_op(t, "from") && t.value == Value::Word("me".into())) && accounts.iter().any(|a| !a.aliases.is_empty()) {
        rewrites.push("from:me expanded with send-as aliases".into());
    }
    Plan { accounts: out, rewrites }
}
