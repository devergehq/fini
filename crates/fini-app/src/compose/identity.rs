//! Who a message is from (05 D6, REQ-CMP-06/07/11/12/48): every send-as
//! address of every connected account, the reply's default From, and the
//! recipients of reply and reply-all.

use super::addr::{dedupe, same};
use super::original::Original;
use fini_core::ids::AccountId;
use fini_core::mail::Address;
use fini_provider::model::SendAsAlias;

#[derive(Clone, Debug)]
pub struct AccountIdentity {
    pub account: AccountId,
    /// The name the account is shown by ("Deverge", D215).
    pub name: String,
    /// The account colour index (REQ-APP-08).
    pub colour: usize,
    pub primary: String,
    pub display_name: String,
    /// From `users.settings.sendAs` (REQ-CMP-14), or the primary address alone.
    pub aliases: Vec<SendAsAlias>,
}

impl AccountIdentity {
    pub fn usable(&self) -> Vec<SendAsAlias> {
        let mut v: Vec<SendAsAlias> = self.aliases.iter().filter(|a| a.verified || a.is_primary).cloned().collect();
        if !v.iter().any(|a| same(&a.email, &self.primary)) {
            v.insert(
                0,
                SendAsAlias {
                    email: self.primary.clone(),
                    display_name: Some(self.display_name.clone()).filter(|d| !d.is_empty()),
                    reply_to: None,
                    signature_html: None,
                    is_primary: true,
                    is_default: true,
                    verified: true,
                },
            );
        }
        v
    }

    pub fn default_alias(&self) -> SendAsAlias {
        let v = self.usable();
        v.iter().find(|a| a.is_default).or(v.first()).cloned().expect("primary alias")
    }

    pub fn alias(&self, email: &str) -> Option<SendAsAlias> {
        self.usable().into_iter().find(|a| same(&a.email, email))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Identities {
    pub accounts: Vec<AccountIdentity>,
}

impl Identities {
    pub fn account(&self, id: &AccountId) -> Option<&AccountIdentity> {
        self.accounts.iter().find(|a| &a.account == id)
    }

    pub fn account_mut(&mut self, id: &AccountId) -> Option<&mut AccountIdentity> {
        self.accounts.iter_mut().find(|a| &a.account == id)
    }

    /// The account and alias that own an address.
    pub fn owner(&self, email: &str) -> Option<(&AccountIdentity, SendAsAlias)> {
        self.accounts.iter().find_map(|a| a.alias(email).map(|al| (a, al)))
    }

    /// Any connected address, including unverified aliases (they are still the user).
    pub fn is_mine(&self, email: &str) -> bool {
        self.accounts.iter().any(|a| same(&a.primary, email) || a.aliases.iter().any(|al| same(&al.email, email)))
    }

    /// The From picker (REQ-CMP-12): every usable alias, grouped by account.
    pub fn picker(&self) -> Vec<(AccountId, SendAsAlias)> {
        self.accounts.iter().flat_map(|a| a.usable().into_iter().map(move |al| (a.account.clone(), al))).collect()
    }

    /// A reply's default From (REQ-CMP-11, REQ-CMP-48): the original's own
    /// From if it is one of the user's addresses, else the first alias of
    /// the receiving account matched in `Delivered-To`, `To`, `Cc`, else the
    /// account's default send-as.
    pub fn reply_from(&self, o: &Original) -> (AccountId, SendAsAlias) {
        let Some(acc) = self.account(&o.account) else {
            return (o.account.clone(), SendAsAlias { email: String::new(), display_name: None, reply_to: None, signature_html: None, is_primary: true, is_default: true, verified: true });
        };
        if let Some(al) = acc.alias(&o.from.email) {
            return (acc.account.clone(), al);
        }
        let candidates = o.delivered_to.iter().cloned().chain(o.to.iter().map(|a| a.email.clone())).chain(o.cc.iter().map(|a| a.email.clone()));
        for c in candidates {
            if let Some(al) = acc.alias(&c) {
                return (acc.account.clone(), al);
            }
        }
        (acc.account.clone(), acc.default_alias())
    }

    fn without_mine(&self, v: Vec<Address>) -> Vec<Address> {
        dedupe(v).into_iter().filter(|a| !self.is_mine(&a.email)).collect()
    }

    /// `(to, cc)` for Reply or Reply all (REQ-CMP-06, REQ-CMP-48).
    pub fn reply_recipients(&self, o: &Original, all: bool) -> (Vec<Address>, Vec<Address>) {
        if self.is_mine(&o.from.email) {
            let to = dedupe(o.to.clone());
            let cc = if all { dedupe(o.cc.clone()).into_iter().filter(|a| !to.iter().any(|t| same(&t.email, &a.email))).collect() } else { vec![] };
            return (to, cc);
        }
        let sender = if o.reply_to.is_empty() { vec![o.from.clone()] } else { o.reply_to.clone() };
        if !all {
            return (sender, vec![]);
        }
        let to = self.without_mine(sender.into_iter().chain(o.to.iter().cloned()).collect());
        let cc: Vec<Address> = self.without_mine(o.cc.clone()).into_iter().filter(|a| !to.iter().any(|t| same(&t.email, &a.email))).collect();
        (to, cc)
    }

    /// The recipients that a message's Reply-To asks for, and the addresses it
    /// names. `None` when it asks for nothing else than From: none, none that
    /// can be read, or only the user's own.
    pub fn reply_to_recipients(&self, o: &Original, all: bool) -> Option<(Vec<Address>, Vec<Address>, String)> {
        let asked = self.without_mine(o.reply_to.clone());
        if asked.is_empty() || self.is_mine(&o.from.email) || asked.len() == 1 && same(&asked[0].email, &o.from.email) {
            return None;
        }
        let names = asked.iter().map(|a| a.email.as_str()).collect::<Vec<_>>().join(", ");
        let (to, cc) = self.reply_recipients(&Original { reply_to: asked, ..o.clone() }, all);
        Some((to, cc, names))
    }

    /// The user was only Bcc'd: none of their addresses is in `To` or `Cc` (REQ-CMP-07).
    pub fn bcc_only(&self, o: &Original) -> bool {
        !self.is_mine(&o.from.email) && !o.to.iter().chain(o.cc.iter()).any(|a| self.is_mine(&a.email))
    }
}

/// `Re: ` / `Fwd: ` once.
pub fn subject(prefix: &str, s: &str) -> String {
    let t = s.trim();
    let lower = t.to_ascii_lowercase();
    if lower.starts_with(&format!("{}:", prefix.to_ascii_lowercase())) || (prefix == "Fwd" && lower.starts_with("fw:")) {
        t.to_string()
    } else {
        format!("{prefix}: {t}")
    }
}
