//! Accounts, ownership and the data-owner class (15 D7, REQ-SEC-25,
//! REQ-SEC-39; decisions D16, D35, D45).

use crate::ids::AccountId;

/// Which provider an account talks to (02). Only Gmail ships in M1.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ProviderKind {
    Gmail,
    Microsoft,
    Imap,
    Jmap,
}

/// Who the mailbox belongs to. Stored as `accounts[].ownership` (12).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ownership {
    /// The user's own mailbox. Settings label "Mine".
    Mine,
    /// A Workspace or tenant the user administers for their own
    /// organisation. Settings label "I administer this Workspace".
    Administered,
    /// A mailbox in a client's Workspace or tenant. Settings label
    /// "Client's Workspace".
    Client,
}

impl Ownership {
    /// The settings value (`mine`, `administered`, `client`).
    pub fn as_str(self) -> &'static str {
        match self {
            Ownership::Mine => "mine",
            Ownership::Administered => "administered",
            Ownership::Client => "client",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "mine" => Some(Ownership::Mine),
            "administered" => Some(Ownership::Administered),
            "client" => Some(Ownership::Client),
            _ => None,
        }
    }

    /// Data-owner class derived from ownership (15 D7): Mine and
    /// Administered are `own`, Client is `client`.
    pub fn data_owner_class(self) -> DataOwnerClass {
        match self {
            Ownership::Mine | Ownership::Administered => DataOwnerClass::Own,
            Ownership::Client => DataOwnerClass::Client,
        }
    }

    /// Screener default (decisions D35): on for Mine only.
    pub fn screener_default_on(self) -> bool {
        matches!(self, Ownership::Mine)
    }

    /// State storage default (decisions D16): on the account for Mine and
    /// Administered, local only for Client.
    pub fn default_state_storage(self) -> StateStorage {
        match self {
            Ownership::Mine | Ownership::Administered => StateStorage::OnAccount,
            Ownership::Client => StateStorage::LocalOnly,
        }
    }
}

/// The data-owner class (15 D7).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DataOwnerClass {
    Own,
    Client,
}

/// Where Fini's own state (`Fini/*` labels, the `fini/state` record) lives
/// (03 REQ-TRI-47).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum StateStorage {
    OnAccount,
    LocalOnly,
}

/// Explicit per-account state shown in the UI (14 REQ-PLT-18).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AccountState {
    Syncing,
    UpToDate,
    Offline { pending: u32 },
    AuthExpired,
    Error(String),
}

/// A connected mail account.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Account {
    pub id: AccountId,
    pub email: String,
    pub display_name: String,
    pub provider: ProviderKind,
    pub ownership: Ownership,
    pub state_storage: StateStorage,
    pub screener_on: bool,
}

impl Account {
    /// A new account with the ownership-derived defaults.
    pub fn new(id: AccountId, email: impl Into<String>, provider: ProviderKind, ownership: Ownership) -> Self {
        let email = email.into();
        Account {
            id,
            display_name: email.clone(),
            email,
            provider,
            ownership,
            state_storage: ownership.default_state_storage(),
            screener_on: ownership.screener_default_on(),
        }
    }

    pub fn data_owner_class(&self) -> DataOwnerClass {
        self.ownership.data_owner_class()
    }

    pub fn domain(&self) -> &str {
        domain_of(&self.email)
    }
}

/// The domain part of an address, lower-cased comparison left to callers.
pub fn domain_of(email: &str) -> &str {
    email.rsplit_once('@').map(|(_, d)| d).unwrap_or("")
}

/// Consumer webmail domains seeded into the own-domains list (decisions D45).
pub const CONSUMER_WEBMAIL_DOMAINS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "icloud.com",
    "me.com",
    "fastmail.com",
];

/// The user's own-domains list (decisions D45), editable in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnDomains(pub Vec<String>);

impl Default for OwnDomains {
    fn default() -> Self {
        let mut v = vec!["deverge.com.au".to_owned()];
        v.extend(CONSUMER_WEBMAIL_DOMAINS.iter().map(|s| s.to_string()));
        OwnDomains(v)
    }
}

/// What onboarding does with a new address's ownership (15 D7).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OwnershipDefault {
    /// Set without asking: consumer webmail on the list → Mine; unlisted → Client.
    Set(Ownership),
    /// Ask "Mine or Administered", with Mine preselected.
    AskMineOrAdministered,
}

impl OwnDomains {
    pub fn contains(&self, domain: &str) -> bool {
        self.0.iter().any(|d| d.eq_ignore_ascii_case(domain))
    }

    /// The ownership default for an address being added (15 D7, REQ-SEC-39).
    /// Never Client for a listed domain.
    pub fn default_for(&self, email: &str) -> OwnershipDefault {
        let domain = domain_of(email);
        if !self.contains(domain) {
            return OwnershipDefault::Set(Ownership::Client);
        }
        if CONSUMER_WEBMAIL_DOMAINS.iter().any(|d| d.eq_ignore_ascii_case(domain)) {
            OwnershipDefault::Set(Ownership::Mine)
        } else {
            OwnershipDefault::AskMineOrAdministered
        }
    }
}

/// An agent client allowed by a consent record, with its model provider
/// named (15 D7: the grant cannot be saved without it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentedAgent {
    pub client: String,
    pub model_provider: String,
}

/// Recorded consent for a `client` account (REQ-SEC-25).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentRecord {
    pub account: AccountId,
    pub grantor: String,
    /// ISO 8601 date.
    pub date: String,
    pub document_ref: String,
    pub agents: Vec<ConsentedAgent>,
    pub model_endpoints: Vec<String>,
}

impl ConsentRecord {
    /// Validation run before saving. Returns the user-facing refusal.
    pub fn validate(&self) -> Result<(), String> {
        for a in &self.agents {
            if a.model_provider.trim().is_empty() {
                return Err(format!("Name the model provider for {}", a.client));
            }
        }
        Ok(())
    }

    pub fn allows_agent(&self, client: &str) -> bool {
        self.agents.iter().any(|a| a.client == client)
    }
}

/// Whether an MCP agent client may see an account (REQ-SEC-39).
/// The longest account name inside a sentence, a menu, a title or a notification (D215).
pub const NAME_IN_TEXT: usize = 40;

/// An account's name for running text: whole, or its first 39 characters and "…".
pub fn brief_name(name: &str) -> String {
    if name.chars().count() <= NAME_IN_TEXT {
        return name.to_string();
    }
    let cut: String = name.chars().take(NAME_IN_TEXT - 1).collect();
    format!("{}…", cut.trim_end())
}

pub fn agent_may_see(account: &Account, consent: Option<&ConsentRecord>, client: &str) -> bool {
    match account.data_owner_class() {
        DataOwnerClass::Own => true,
        DataOwnerClass::Client => consent.is_some_and(|c| c.account == account.id && c.allows_agent(client)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_maps_to_class_and_defaults() {
        assert_eq!(Ownership::Mine.data_owner_class(), DataOwnerClass::Own);
        assert_eq!(Ownership::Administered.data_owner_class(), DataOwnerClass::Own);
        assert_eq!(Ownership::Client.data_owner_class(), DataOwnerClass::Client);
        let a = Account::new("a".into(), "x@client.example", ProviderKind::Gmail, Ownership::Administered);
        assert!(!a.screener_on);
        assert_eq!(a.state_storage, StateStorage::OnAccount);
        for o in [Ownership::Mine, Ownership::Administered, Ownership::Client] {
            assert_eq!(Ownership::parse(o.as_str()), Some(o));
        }
    }

    #[test]
    fn own_domains_default() {
        let d = OwnDomains::default();
        assert_eq!(d.default_for("p@gmail.com"), OwnershipDefault::Set(Ownership::Mine));
        assert_eq!(d.default_for("p@deverge.com.au"), OwnershipDefault::AskMineOrAdministered);
        assert_eq!(d.default_for("p@client.example"), OwnershipDefault::Set(Ownership::Client));
    }

    #[test]
    fn consent_needs_named_provider_and_scopes_agents() {
        let acct = Account::new("c".into(), "p@client.example", ProviderKind::Gmail, Ownership::Client);
        let mut rec = ConsentRecord {
            account: acct.id.clone(),
            grantor: "Client admin".into(),
            date: "2026-12-11".into(),
            document_ref: "doc-1".into(),
            agents: vec![ConsentedAgent { client: "A".into(), model_provider: "".into() }],
            model_endpoints: vec![],
        };
        assert_eq!(rec.validate(), Err("Name the model provider for A".into()));
        rec.agents[0].model_provider = "Anthropic".into();
        assert!(rec.validate().is_ok());
        assert!(!agent_may_see(&acct, None, "A"));
        assert!(agent_may_see(&acct, Some(&rec), "A"));
        assert!(!agent_may_see(&acct, Some(&rec), "B"));
    }
}
