//! Who waits in the Screener and what each sender calls themselves, kept from
//! one change of the mail to the next: working either out goes through all of it.

use crate::model::{Inbox, ThreadKey};
use fini_core::rev::Rev;
use fini_core::{AccountId, Label, MessageId};
use fini_rules::SenderKey;
use std::cell::Ref;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The name on a sender's latest mail, and which mail that is.
#[derive(Clone, Debug)]
struct Named {
    date_ms: i64,
    message: MessageId,
    name: String,
    thread: ThreadKey,
}

impl Named {
    /// Of two from the same moment, the message id decides.
    fn when(&self) -> (i64, &MessageId) {
        (self.date_ms, &self.message)
    }
}

#[derive(Debug, Default)]
pub(crate) struct KeptSenders {
    /// [`Inbox::mail_rev`] of the mail they were kept from.
    at: Option<u64>,
    /// Threads waiting per sender.
    waiting: BTreeMap<AccountId, BTreeMap<SenderKey, usize>>,
    waits: HashMap<ThreadKey, BTreeSet<SenderKey>>,
    names: HashMap<(AccountId, SenderKey), Named>,
    /// The other way round: whose names are from a thread.
    named_in: HashMap<ThreadKey, BTreeSet<SenderKey>>,
    /// Change with the names, and with how many wait.
    revs: [Rev; 2],
    looked: usize,
}

impl KeptSenders {
    pub fn revs(&self) -> [u64; 2] {
        [self.revs[0].id(), self.revs[1].id()]
    }

    /// Senders waiting for a decision on one account.
    pub fn waiting(&self, a: &AccountId) -> usize {
        self.waiting.get(a).map_or(0, BTreeMap::len)
    }

    pub fn name(&self, a: &AccountId, k: &SenderKey) -> Option<String> {
        self.names.get(&(a.clone(), k.clone())).map(|n| n.name.clone())
    }

    /// Take one thread as it is now. `false` when that is not enough: a name
    /// came from it that is there no more, so an older one counts again.
    fn take(&mut self, ib: &Inbox, k: &ThreadKey) -> bool {
        self.looked += 1;
        let mail = ib.meta_for_thread(k);

        let waits: BTreeSet<SenderKey> = if ib.in_screener(k) {
            mail.iter().filter(|(m, _)| m.in_inbox() && m.labels.contains(&Label::Screener)).map(|(_, meta)| meta.sender_key.clone()).collect()
        } else {
            BTreeSet::new()
        };
        if self.waits.get(k).map_or(!waits.is_empty(), |w| *w != waits) {
            let was = self.waiting(&k.account);
            let of = self.waiting.entry(k.account.clone()).or_default();
            for s in self.waits.remove(k).into_iter().flatten() {
                if let Some(n) = of.get_mut(&s) {
                    *n -= 1;
                    if *n == 0 {
                        of.remove(&s);
                    }
                }
            }
            for s in &waits {
                *of.entry(s.clone()).or_default() += 1;
            }
            if of.len() != was {
                self.revs[1].bump();
            }
            if of.is_empty() {
                self.waiting.remove(&k.account);
            }
            if !waits.is_empty() {
                self.waits.insert(k.clone(), waits);
            }
        }

        let mut names: BTreeMap<SenderKey, Named> = BTreeMap::new();
        for (m, meta) in mail {
            let Some(name) = m.from.name.as_ref().filter(|n| !n.trim().is_empty() && !m.labels.contains(&Label::Sent)) else { continue };
            for key in [meta.sender_key.clone(), SenderKey::Address(m.from.email.trim().to_ascii_lowercase())] {
                let n = Named { date_ms: m.date_ms, message: m.id.clone(), name: name.clone(), thread: k.clone() };
                let e = names.entry(key).or_insert_with(|| n.clone());
                if n.when() > e.when() {
                    *e = n;
                }
            }
        }
        for key in self.named_in.get(k).into_iter().flatten() {
            let held = &self.names[&(k.account.clone(), key.clone())];
            if !names.get(key).is_some_and(|n| n.when() >= held.when()) {
                return false;
            }
        }
        for (key, n) in names {
            let at = (k.account.clone(), key);
            let held = self.names.get(&at);
            if held.is_some_and(|h| n.when() < h.when()) {
                continue;
            }
            if held.is_none_or(|h| h.name != n.name) {
                self.revs[0].bump();
            }
            if let Some(from) = held.and_then(|h| self.named_in.get_mut(&h.thread)) {
                from.remove(&at.1);
            }
            self.named_in.entry(k.clone()).or_default().insert(at.1.clone());
            self.names.insert(at, n);
        }
        true
    }

    fn take_all(&mut self, ib: &Inbox) {
        let [mut names, mut waiting] = std::mem::take(&mut self.revs);
        // Whoever shows them asks again: an account may have come or gone.
        names.bump();
        waiting.bump();
        *self = KeptSenders { looked: self.looked, ..Default::default() };
        for k in ib.thread_keys() {
            self.take(ib, k);
        }
        self.revs = [names, waiting];
    }
}

impl Inbox {
    /// Who waits and the senders' names, as the mail is now.
    pub(crate) fn senders(&self) -> Ref<'_, KeptSenders> {
        let now = self.mail_rev();
        if self.senders.borrow().at != Some(now) {
            let mut s = self.senders.borrow_mut();
            let changed = s.at.and_then(|at| self.changed_since(at));
            if !changed.is_some_and(|c| c.iter().all(|k| s.take(self, k))) {
                s.take_all(self);
            }
            s.at = Some(now);
            #[cfg(debug_assertions)]
            if self.message_count() <= 400 {
                let mut whole = KeptSenders::default();
                whole.take_all(self);
                assert_eq!(s.waiting, whole.waiting, "who waits is not what the mail says: a change was not noted");
                let names = |s: &KeptSenders| s.names.iter().map(|(k, n)| (k.clone(), (n.date_ms, n.message.clone(), n.name.clone()))).collect::<HashMap<_, _>>();
                assert_eq!(names(&s), names(&whole), "the senders' names are not what the mail says: a change was not noted");
            }
        }
        self.senders.borrow()
    }

    /// How many threads were gone through for the senders, over all changes.
    pub fn times_looked_for_senders(&self) -> usize {
        self.senders.borrow().looked
    }
}
