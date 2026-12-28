//! Settings › Accounts (12 pane 2, REQ-SET-07; REQ-PRV-26, REQ-PRV-27).
//!
//! `accounts[]` is kept in account position order. Position and colour go
//! through `fini_provider::accounts::AccountRegistry`, the model the
//! sidebar, the account switcher, `⌘1`…`⌘9` and the default From read, so
//! Settings and those surfaces can never disagree.

use super::model::{AccountSettings, Alias, Leaving, SignatureRow};
use super::Settings;
use fini_core::account::Ownership;
use fini_provider::accounts::{AccountRegistry, PaletteColour};
use fini_provider::model::SendAsAlias;
use fini_provider::{AccountId, ProviderKind};

pub fn kind_str(k: ProviderKind) -> &'static str {
    match k {
        ProviderKind::Gmail => "gmail",
        ProviderKind::Microsoft => "microsoft",
        ProviderKind::Imap => "imap",
        ProviderKind::Jmap => "jmap",
    }
}

pub fn kind_parse(s: &str) -> ProviderKind {
    match s {
        "microsoft" => ProviderKind::Microsoft,
        "imap" => ProviderKind::Imap,
        "jmap" => ProviderKind::Jmap,
        _ => ProviderKind::Gmail,
    }
}

/// The default account name (D158): `Personal` for consumer webmail, otherwise the
/// domain's first part with a capital (`deverge.com.au` → `Deverge`).
pub fn default_name(address: &str) -> String {
    let domain = fini_core::account::domain_of(address).to_ascii_lowercase();
    if fini_core::account::CONSUMER_WEBMAIL_DOMAINS.contains(&domain.as_str()) {
        return "Personal".into();
    }
    let stem = domain.split('.').next().unwrap_or("");
    let mut c = stem.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => address.to_string(),
    }
}

/// The name an account is shown by (D158): its Description, unless that is
/// empty or an address (what onboarding stored before D158), then
/// [`default_name`].
pub fn account_name(name: &str, address: &str) -> String {
    let n = name.trim();
    if n.is_empty() || n.contains('@') {
        default_name(address)
    } else {
        n.to_string()
    }
}

impl AccountSettings {
    pub fn ownership(&self) -> Ownership {
        Ownership::parse(&self.ownership).unwrap_or(Ownership::Mine)
    }

    pub fn kind(&self) -> ProviderKind {
        kind_parse(&self.kind)
    }

    /// The name the account is shown by (D158). A Description that is only
    /// the sender's own display name ("Patrick D'Orival"), as onboarding filled
    /// it in before D158, is not an account name: the default stands in.
    pub fn shown_name(&self) -> String {
        let n = self.name.trim();
        let sender = !n.is_empty() && self.send_as.iter().chain(&self.aliases).any(|a| a.name.trim() == n);
        account_name(if sender { "" } else { n }, &self.address)
    }

    pub fn account_id(&self) -> AccountId {
        AccountId::new(self.id.clone())
    }

    /// Gmail and JMAP read send-as identities from the provider; Graph and
    /// IMAP have only the primary address plus hand-added aliases.
    pub fn aliases_editable(&self) -> bool {
        matches!(self.kind(), ProviderKind::Microsoft | ProviderKind::Imap)
    }

    /// Every address the From popup offers, primary first.
    pub fn from_addresses(&self) -> Vec<String> {
        let mut v = vec![self.address.clone()];
        let extra = if self.aliases_editable() { &self.aliases } else { &self.send_as };
        for a in extra {
            if !v.iter().any(|x| x.eq_ignore_ascii_case(&a.address)) {
                v.push(a.address.clone());
            }
        }
        v
    }

    fn sends_from(&self, address: &str) -> bool {
        self.from_addresses().iter().any(|x| x.eq_ignore_ascii_case(address.trim()))
    }

    /// The name `address` is sent under (D183): the one typed in Settings,
    /// else the provider's; `None` when there is neither. Never the
    /// account's own label ("Deverge").
    pub fn from_name(&self, address: &str) -> Option<String> {
        let find = |v: &[Alias]| v.iter().find(|a| a.address.eq_ignore_ascii_case(address.trim())).map(|a| a.name.trim().to_string());
        find(&self.from_names).or_else(|| find(&self.send_as).filter(|n| !n.is_empty())).or_else(|| find(&self.aliases)).filter(|n| !n.is_empty())
    }

    /// The account's default From: the chosen one, else the primary address.
    pub fn default_from(&self) -> String {
        self.default_from.clone().filter(|f| self.from_addresses().contains(f)).unwrap_or_else(|| self.address.clone())
    }
}

/// Kept for `a`, or for an address it sends from.
fn is_signature_of(a: &AccountSettings, r: &SignatureRow) -> bool {
    r.account == a.id || a.sends_from(&r.address)
}

/// The stored pictures these signatures show, once each.
pub fn pictures_of(rows: &[SignatureRow]) -> Vec<String> {
    let mut out: Vec<String> = rows.iter().flat_map(|r| crate::compose::sig_images::refs(&r.html)).collect();
    out.sort();
    out.dedup();
    out
}

impl Settings {
    pub fn account(&self, id: &str) -> Option<&AccountSettings> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn account_mut(&mut self, id: &str) -> Option<&mut AccountSettings> {
        self.accounts.iter_mut().find(|a| a.id == id)
    }

    /// The registry, in position order with each account's colour.
    pub fn registry(&self) -> AccountRegistry {
        let mut r = AccountRegistry::new();
        for a in &self.accounts {
            let id = a.account_id();
            r.add(id.clone(), a.kind(), a.address.clone(), a.name.clone());
            if let Some(c) = PaletteColour::new(a.color) {
                r.set_colour(&id, c).expect("just added");
            }
        }
        r
    }

    /// Take order and colours back from the registry.
    fn adopt(&mut self, r: &AccountRegistry) {
        let mut rows = std::mem::take(&mut self.accounts);
        for e in r.ordered() {
            if let Some(i) = rows.iter().position(|a| a.id == e.id.0) {
                let mut a = rows.remove(i);
                a.color = e.colour.number();
                self.accounts.push(a);
            }
        }
        self.accounts.extend(rows);
    }

    /// A newly connected account goes last, with the first unused colour
    /// (REQ-PRV-26).
    pub fn add_account(&mut self, id: &str, kind: ProviderKind, address: &str, name: &str, ownership: Ownership) -> &AccountSettings {
        let mut r = self.registry();
        let colour = r.add(AccountId::new(id), kind, address, name).colour.number();
        self.accounts.push(AccountSettings {
            id: id.into(),
            kind: kind_str(kind).into(),
            address: address.into(),
            name: name.into(),
            color: colour,
            ownership: ownership.as_str().into(),
            ..AccountSettings::default()
        });
        self.accounts.last().expect("just pushed")
    }

    /// Remove Account: the row goes; the rest keep their order and colours.
    /// `removing` has it until all that Fini kept for it is gone. Its
    /// signatures go too (D203), except one of an address that another
    /// account sends from: that account has it from now on.
    pub fn remove_account(&mut self, id: &str) -> Option<AccountSettings> {
        let i = self.accounts.iter().position(|a| a.id == id)?;
        self.calendar.accounts.remove(id);
        let a = self.accounts.remove(i);
        let mut gone = vec![];
        for mut r in std::mem::take(&mut self.compose.signatures) {
            if !is_signature_of(&a, &r) {
                self.compose.signatures.push(r);
            } else if let Some(other) = self.accounts.iter().find(|o| o.sends_from(&r.address)) {
                r.account = other.id.clone();
                self.compose.signatures.push(r);
            } else {
                gone.push(r);
            }
        }
        let pictures = pictures_of(&gone).into_iter().filter(|n| crate::compose::sig_images::is_name(n)).collect();
        self.removing.push(Leaving { id: a.id.clone(), address: a.address.clone(), pictures, ..Default::default() });
        Some(a)
    }

    /// What the question before a removal says about the signatures that go
    /// with the account (D203); `None` when none with content does.
    pub fn signatures_line(&self, id: &str) -> Option<String> {
        let a = self.account(id)?;
        let stays = |r: &SignatureRow| self.accounts.iter().any(|o| o.id != id && o.sends_from(&r.address));
        let n = self.compose.signatures.iter().filter(|r| is_signature_of(a, r) && !stays(r) && !crate::compose::signature::is_empty(Some(&r.html))).count();
        match n {
            0 => None,
            1 => Some("Its signature will be deleted too.".into()),
            n => Some(format!("Its {n} signatures will be deleted too.")),
        }
    }

    /// The drag in the accounts table: move `id` to 1-based `position`.
    pub fn move_account(&mut self, id: &str, position: usize) -> Result<(), String> {
        let mut r = self.registry();
        r.move_to(&AccountId::new(id), position).map_err(|e| e.to_string())?;
        self.adopt(&r);
        Ok(())
    }

    /// Choose a colour from the eight swatches (1..=8).
    pub fn set_account_colour(&mut self, id: &str, colour: u8) -> Result<(), String> {
        let c = PaletteColour::new(colour).ok_or_else(|| format!("colour {colour} is not in the palette"))?;
        let mut r = self.registry();
        r.set_colour(&AccountId::new(id), c).map_err(|e| e.to_string())?;
        self.adopt(&r);
        Ok(())
    }

    /// Ownership radio. Choosing Client's Workspace also turns on the
    /// external-domain send warning (REQ-SET-08), and the Screener follows
    /// the new ownership's default unless it was set by hand (D35).
    pub fn set_ownership(&mut self, id: &str, o: Ownership) -> Result<(), String> {
        let a = self.account_mut(id).ok_or_else(|| format!("unknown account {id}"))?;
        a.ownership = o.as_str().into();
        if o == Ownership::Client {
            self.compose.warn_external_client = true;
        }
        Ok(())
    }

    /// The Screener for an account: its own setting, else the ownership
    /// default — on for Mine, off for administered and client accounts (D35).
    pub fn screener_on(&self, id: &str) -> bool {
        if let Some(v) = self.inbox.screener_scope.get(id) {
            return *v;
        }
        self.account(id).map(|a| a.ownership().screener_default_on()).unwrap_or(false)
    }

    pub fn set_screener(&mut self, id: &str, on: bool) {
        self.inbox.screener_scope.insert(id.into(), on);
    }

    /// Add a hand alias. Only Graph and IMAP accounts take one.
    pub fn add_alias(&mut self, id: &str, address: &str, name: &str) -> Result<(), String> {
        let a = self.account_mut(id).ok_or_else(|| format!("unknown account {id}"))?;
        if !a.aliases_editable() {
            return Err("send-as addresses for this account come from the provider".into());
        }
        if !address.contains('@') {
            return Err(format!("{address} is not an address"));
        }
        if !a.aliases.iter().any(|x| x.address.eq_ignore_ascii_case(address)) {
            a.aliases.push(Alias { address: address.into(), name: name.into() });
        }
        Ok(())
    }

    pub fn remove_alias(&mut self, id: &str, address: &str) {
        if let Some(a) = self.account_mut(id) {
            a.aliases.retain(|x| !x.address.eq_ignore_ascii_case(address));
        }
    }

    /// Store the send-as list a sync read from Gmail (`users.settings.sendAs`)
    /// or JMAP (`Identity/get`) (REQ-SET-07), and seed a signature row for
    /// each address seen for the first time from its provider signature
    /// (D175, REQ-SET-13): Gmail's HTML as Gmail holds it, sanitised, its
    /// logo URL included. An address that already has a row keeps it: after
    /// the first sight the signature is Fini's. Returns true when anything changed.
    pub fn apply_send_as(&mut self, id: &str, list: &[SendAsAlias]) -> bool {
        let before = (self.account(id).map(|a| a.send_as.clone()), self.compose.signatures.clone());
        if let Some(a) = self.account_mut(id) {
            // A name found before stays when this read brought none (the
            // Sent lookup can fail while the list loads, D183).
            let old = std::mem::take(&mut a.send_as);
            let kept = |email: &str| old.iter().find(|o| o.address.eq_ignore_ascii_case(email)).map(|o| o.name.clone());
            a.send_as = list
                .iter()
                .filter(|s| s.verified || s.is_primary)
                .map(|s| Alias { address: s.email.clone(), name: s.display_name.clone().filter(|n| !n.trim().is_empty()).or_else(|| kept(&s.email)).unwrap_or_default() })
                .collect();
        }
        for s in list.iter().filter(|s| s.verified || s.is_primary) {
            if self.signature_row(&s.email).is_none() {
                let html = s.signature_html.as_deref().map(crate::compose::signature::sanitize).unwrap_or_default();
                let html = if crate::compose::signature::is_empty(Some(&html)) { String::new() } else { html };
                self.compose.signatures.push(SignatureRow { account: id.into(), address: s.email.clone(), html, ..Default::default() });
            }
        }
        before != (self.account(id).map(|a| a.send_as.clone()), self.compose.signatures.clone())
    }

    /// Type the name one From address is sent under (D183). One line; empty
    /// sends the address alone.
    pub fn set_from_name(&mut self, id: &str, address: &str, name: &str) -> Result<(), String> {
        let a = self.account_mut(id).ok_or_else(|| format!("unknown account {id}"))?;
        let name = name.split(|c: char| c.is_control() || c.is_whitespace()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        if a.from_name(address).unwrap_or_default() == name {
            return Ok(());
        }
        match a.from_names.iter_mut().find(|x| x.address.eq_ignore_ascii_case(address)) {
            Some(x) => x.name = name,
            None => a.from_names.push(Alias { address: address.into(), name }),
        }
        Ok(())
    }

    /// Every From address with the name it is sent under (`None`: the
    /// address alone), for compose (D183).
    pub fn from_names(&self) -> Vec<(String, Option<String>)> {
        self.accounts.iter().flat_map(|a| a.from_addresses().into_iter().map(|x| (x.clone(), a.from_name(&x)))).collect()
    }

    fn signature_row(&self, address: &str) -> Option<&SignatureRow> {
        self.compose.signatures.iter().find(|r| r.address.eq_ignore_ascii_case(address.trim()))
    }

    /// Fini's signature for `address`, sanitised HTML (D175); `None` when empty.
    pub fn signature_for(&self, address: &str) -> Option<String> {
        self.signature_row(address).map(|r| r.html.clone()).filter(|h| !crate::compose::signature::is_empty(Some(h)))
    }

    /// Set the signature of one From address of an account, from Settings
    /// (D175). The HTML is sanitised again here; a signature with no text
    /// and no image is stored empty. Images should already be files
    /// (`SigImages::store_html`).
    pub fn set_signature(&mut self, id: &str, address: &str, html: &str) -> Result<(), String> {
        let a = self.account(id).ok_or_else(|| format!("unknown account {id}"))?;
        if !a.from_addresses().iter().any(|x| x.eq_ignore_ascii_case(address)) {
            return Err(format!("{address} is not a From address of this account"));
        }
        let html = crate::compose::signature::sanitize(html);
        let html = if crate::compose::signature::is_empty(Some(&html)) { String::new() } else { html };
        match self.compose.signatures.iter_mut().find(|r| r.address.eq_ignore_ascii_case(address)) {
            Some(r) => {
                r.html = html;
                r.account = id.into();
            }
            None => self.compose.signatures.push(SignatureRow { account: id.into(), address: address.into(), html, ..Default::default() }),
        }
        Ok(())
    }

    /// The Signatures table (D175, REQ-SET-13): every account in order, each
    /// From address with its signature (empty when it has none):
    /// `(account id, account name, address, HTML)`.
    pub fn signature_table(&self) -> Vec<(String, String, String, String)> {
        let mut out = vec![];
        for a in &self.accounts {
            for addr in a.from_addresses() {
                let text = self.signature_row(&addr).map(|r| r.html.clone()).unwrap_or_default();
                out.push((a.id.clone(), a.shown_name(), addr, text));
            }
        }
        out
    }

    /// What compose inserts per From address: `(address, HTML)` (D175).
    pub fn compose_signatures(&self) -> Vec<(String, String)> {
        self.compose.signatures.iter().map(|r| (r.address.clone(), r.html.clone())).collect()
    }

    /// The From a new message defaults to: position 1's default From (REQ-PRV-27).
    pub fn new_message_from(&self) -> Option<String> {
        let first = self.registry().default_compose_account()?.id.0.clone();
        self.account(&first).map(|a| a.default_from())
    }

    /// The account `⌘n` filters to (REQ-PRV-27, D23).
    pub fn shortcut_account(&self, n: u8) -> Option<String> {
        self.registry().shortcut_account(n).map(|e| e.id.0.clone())
    }

    /// The colour token the sidebar dot and row marker draw for an account.
    pub fn account_colour_token(&self, id: &str) -> Option<&'static str> {
        self.account(id).and_then(|a| PaletteColour::new(a.color)).map(|c| c.token())
    }

    /// The name each account is shown by, in position order: its own name
    /// (D158), or its address as long as another account has the same name
    /// (D215). The one place that decides it.
    pub fn shown_names(&self) -> Vec<(AccountId, String)> {
        let own: Vec<String> = self.accounts.iter().map(|a| a.shown_name()).collect();
        let same = |a: &str, b: &str| a.trim().to_lowercase() == b.trim().to_lowercase();
        let name = |a: &AccountSettings, n: &String| if own.iter().filter(|o| same(o, n)).count() > 1 { a.address.clone() } else { n.clone() };
        self.accounts.iter().zip(&own).map(|(a, n)| (a.account_id(), name(a, n))).collect()
    }

    /// [`shown_names`](Self::shown_names) for one account; empty if there is none.
    pub fn shown_name_of(&self, id: &str) -> String {
        self.shown_names().into_iter().find(|(a, _)| a.as_str() == id).map(|(_, n)| n).unwrap_or_default()
    }

    /// A `fini_core::Account` carrying this account's settings (the triage
    /// engine reads `screener_on` from it).
    pub fn core_account(&self, id: &str) -> Option<fini_core::Account> {
        let a = self.account(id)?;
        let mut acc = fini_core::Account::new(a.account_id(), a.address.clone(), a.kind(), a.ownership());
        acc.display_name = a.shown_name();
        acc.screener_on = self.screener_on(id);
        Some(acc)
    }
}
