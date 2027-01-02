//! Commands on search results that are not on this Mac (REQ-SRC-11, D240): each
//! waits until all its conversations are here, then runs once on all of them.
//! They run in the order pressed, also when the person has gone on.

use super::{live_hub, newest_undo, now_ms, run_on};
use crate::compose::whole::{DOWNLOADING, NOT_LOADED};
use crate::integration::engine::{key_for, Hub};
use crate::integration::take_in::{ask, Asked, TakenIn};
use crate::reader::fetch::Why;
use crate::state::mailbox::View;
use crate::views::main::model::{notice, WindowModel};
use fini_core::ids::{AccountId, DraftId, MessageId, ThreadId};
use fini_triage::ThreadKey;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

type Conversation = (AccountId, ThreadId);

/// Send and Done, and the conversation could not be fetched (D268).
pub const NOT_DONE: &str = "Fini couldn't mark the conversation you replied to as Done.";

enum What {
    Command { cmd: String, arg: Option<String>, view: View, selection: BTreeSet<ThreadId> },
    /// The Done of Send and Done, for the send with this key.
    DoneOf(String),
}

struct Entry {
    what: What,
    on: Vec<Conversation>,
    /// The window it was pressed in.
    from: Weak<()>,
    /// The newest entry `U` had to undo when it was pressed.
    after: Option<u64>,
}

enum Job {
    Coming(Receiver<Asked>),
    Come(TakenIn),
    Here,
    Failed(Why),
}

/// What waits, oldest first, and the conversations on their way.
#[derive(Default)]
pub struct WhenHere {
    entries: Vec<Entry>,
    jobs: BTreeMap<Conversation, Job>,
}

impl WhenHere {
    /// The waiting command that `U` takes back in `w`: the newest, unless
    /// something was done since.
    pub fn newest(&self, w: &WindowModel) -> Option<usize> {
        let i = self.entries.iter().rposition(|e| matches!(e.what, What::Command { .. }))?;
        (newest_undo(w) <= self.entries[i].after).then_some(i)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Fini quits: what still waits is not made.
    pub fn log_at_quit(&self) {
        if !self.is_empty() {
            tracing::info!(commands = self.entries.len(), "quit: commands still waited for their conversation");
        }
    }

    fn waits(&self, t: &ThreadId) -> bool {
        self.entries.iter().any(|e| e.on.iter().any(|(_, x)| x == t))
    }

    fn start(&mut self, hub: &Arc<Hub>, c: &Conversation) {
        if self.jobs.contains_key(c) {
            return;
        }
        let have: Vec<(MessageId, Arc<Vec<u8>>)> = {
            let sh = crate::reader::shared();
            let s = sh.borrow();
            let of = s.remote.threads.get(&c.1).into_iter().flatten().filter(|m| m.account_id == c.0);
            of.filter_map(|m| Some((m.id.clone(), s.remote.raw.get(&(c.0.clone(), m.id.clone()))?.clone()))).collect()
        };
        let (tx, rx) = channel();
        let (hub, (account, thread)) = (hub.clone(), c.clone());
        let _ = crate::integration::runtime::spawn(async move {
            let _ = tx.send(ask(hub, account, thread, have).await);
        });
        self.jobs.insert(c.clone(), Job::Coming(rx));
    }

    /// Forget the conversations nothing waits for.
    fn tidy(&mut self) {
        let wanted: BTreeSet<&Conversation> = self.entries.iter().flat_map(|e| &e.on).collect();
        self.jobs.retain(|c, _| wanted.contains(c));
    }
}

/// Have `cmd` wait if one of `targets` is a search result that is not here, or
/// has a command waiting already. False: it can run now.
pub(super) fn wait_for(hub: &Hub, w: &mut WindowModel, cmd: &str, arg: Option<&str>, targets: &[ThreadId]) -> bool {
    if !crate::search::live::installed() {
        return false;
    }
    let here: BTreeMap<ThreadId, AccountId> = {
        let t = hub.triage.lock().unwrap();
        targets.iter().filter_map(|id| key_for(&t, id)).map(|k| (k.thread, k.account)).collect()
    };
    let missing = |id: &&ThreadId| !here.contains_key(*id);
    if !targets.iter().any(|t| w.shared.borrow().when_here.waits(t)) && !(matches!(w.view, View::Search(_)) && targets.iter().any(|t| missing(&t))) {
        return false;
    }
    let rows = w.list();
    let account = |t: &ThreadId| here.get(t).cloned().or_else(|| rows.iter().find(|r| r.thread == *t).map(|r| r.account.clone()));
    let on: Vec<Conversation> = targets.iter().filter_map(|t| Some((account(t)?, t.clone()))).collect();
    if on.is_empty() {
        return false;
    }
    let Some(hub) = live_hub() else { return false };
    let what = What::Command { cmd: cmd.into(), arg: arg.map(Into::into), view: w.view.clone(), selection: w.selection.clone() };
    let entry = Entry { what, from: Rc::downgrade(&w.me), after: newest_undo(w), on };
    let mut s = w.shared.borrow_mut();
    for c in entry.on.iter().filter(|c| !here.contains_key(&c.1)) {
        s.when_here.start(&hub, c);
    }
    s.when_here.entries.push(entry);
    drop(s);
    w.toast = Some(DOWNLOADING.into());
    true
}

/// Send and Done on a conversation that is not here: the message is in its hold
/// as `key`, and the Done follows.
pub fn done_later(w: &mut WindowModel, account: &AccountId, thread: &ThreadId, key: &str) {
    let Some(hub) = live_hub().filter(|_| crate::search::live::installed()) else { return };
    if key_for(&hub.triage.lock().unwrap(), thread).is_some() {
        return; // It is Done already.
    }
    crate::compose::engine(&w.shared).borrow_mut().done_later.insert(key.into());
    let c = (account.clone(), thread.clone());
    let mut s = w.shared.borrow_mut();
    s.when_here.start(&hub, &c);
    s.when_here.entries.push(Entry { what: What::DoneOf(key.into()), on: vec![c], from: Rc::downgrade(&w.me), after: None });
}

/// `U`: take back the newest command that waits.
pub fn take_back(w: &mut WindowModel) -> bool {
    let Some(i) = w.shared.borrow().when_here.newest(w) else { return false };
    {
        let mut s = w.shared.borrow_mut();
        s.when_here.entries.remove(i);
        s.when_here.tidy();
    }
    line(w);
    true
}

/// "Downloading…" for as long as a command waits, unless something else shows.
fn line(w: &mut WindowModel) -> bool {
    let me = Rc::downgrade(&w.me);
    let waits = w.shared.borrow().when_here.entries.iter().any(|e| matches!(e.what, What::Command { .. }) && e.from.ptr_eq(&me));
    let shown = w.toast.as_ref().is_some_and(|t| t.parts().0 == DOWNLOADING);
    if waits && w.toast.is_none() {
        w.toast = Some(DOWNLOADING.into());
    } else if !waits && shown && w.reply_when_here.is_none() {
        w.toast = None;
    } else {
        return false;
    }
    true
}

/// Run what waits and can run now, in the order pressed. A window runs its own,
/// and those of a window that closed. Whether anything changed.
pub fn run_what_is_here(w: &mut WindowModel) -> bool {
    if w.shared.borrow().when_here.is_empty() {
        return false;
    }
    let mut all = std::mem::take(&mut w.shared.borrow_mut().when_here);
    for j in all.jobs.values_mut() {
        if let Job::Coming(rx) = j {
            *j = match rx.try_recv() {
                Ok(Asked::Here) => Job::Here,
                Ok(Asked::Come(t)) => Job::Come(t),
                Ok(Asked::Failed(why)) => Job::Failed(why),
                Err(TryRecvError::Disconnected) => Job::Failed(Why::Other),
                Err(TryRecvError::Empty) => continue,
            };
        }
    }
    let hub = live_hub();
    let (mut changed, mut failed, mut not_done) = (false, false, false);
    let mut before: BTreeSet<Conversation> = BTreeSet::new();
    let mut wait = vec![];
    for mut e in std::mem::take(&mut all.entries) {
        // A removed account takes its part with it, and a message its Done.
        e.on.retain(|(a, _)| w.shared.borrow().mailbox.account(a).is_some());
        let taken_back = matches!(&e.what, What::DoneOf(key) if !crate::compose::engine(&w.shared).borrow().done_later.contains(key));
        let Some(hub) = hub.as_ref().filter(|_| !e.on.is_empty() && !taken_back) else {
            changed = true;
            continue;
        };
        let mine = e.from.upgrade().is_none_or(|from| Rc::ptr_eq(&from, &w.me));
        let coming = e.on.iter().any(|c| matches!(all.jobs.get(c), Some(Job::Coming(_))));
        if !mine || coming || e.on.iter().any(|c| before.contains(c)) {
            before.extend(e.on.iter().cloned());
            wait.push(e);
            continue;
        }
        changed = true;
        // One that Gmail doesn't have any more is left out.
        let gone = |c: &Conversation| matches!(all.jobs.get(c), Some(Job::Failed(Why::Gone)));
        let on: Vec<Conversation> = e.on.iter().filter(|c| !gone(c)).cloned().collect();
        if on.is_empty() || on.iter().any(|c| matches!(all.jobs.get(c), Some(Job::Failed(_)))) {
            match &e.what {
                What::Command { .. } => failed = true,
                What::DoneOf(key) => {
                    crate::compose::engine(&w.shared).borrow_mut().done_later.remove(key);
                    tracing::warn!("search: the conversation of a Send and Done did not come; it is not marked Done");
                    not_done = true;
                }
            }
            continue;
        }
        let mut t = hub.triage.lock().unwrap();
        for c in &on {
            if let Some(Job::Come(mail)) = all.jobs.insert(c.clone(), Job::Here) {
                mail.enter(&mut t, now_ms(w));
            }
        }
        let keys: Vec<ThreadKey> = on.iter().filter_map(|(_, thread)| key_for(&t, thread)).collect();
        match e.what {
            What::Command { cmd, arg, view, selection } => {
                run_on(hub, w, t, &keys, &cmd, arg.as_deref(), &view, true);
                if w.selection == selection {
                    w.selection.clear();
                }
            }
            What::DoneOf(key) => {
                let (shown, newest) = (w.toast.clone(), t.peek_undo_id());
                run_on(hub, w, t, &keys, "fini.done", None, &View::Inbox, true);
                w.toast = shown;
                done_ran(w, hub, &key, &keys, newest);
            }
        }
        // Mail that came in is shown, also where the command changed nothing.
        hub.bump();
    }
    all.entries = wait;
    all.tidy();
    w.shared.borrow_mut().when_here = all;
    if failed {
        notice(&w.shared, NOT_LOADED.into());
    }
    if not_done {
        notice(&w.shared, NOT_DONE.into());
    }
    line(w) | changed
}

/// The Done of a message in its hold ran: one undo takes both back.
fn done_ran(w: &mut WindowModel, hub: &Hub, key: &str, keys: &[ThreadKey], newest: Option<u64>) {
    let eng = crate::compose::engine(&w.shared);
    let mut e = eng.borrow_mut();
    e.done_later.remove(key);
    let Some(k) = keys.first() else { return };
    let changed = hub.triage.lock().unwrap().peek_undo_id() > newest;
    if changed && e.done_ran(key, &k.thread) {
        let undo = &mut w.shared.borrow_mut().mailbox.undo;
        if let Some(hold) = undo.remove_send_hold(&DraftId::new(key)) {
            undo.push(hold);
        }
    }
}
