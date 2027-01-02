//! Mirror the triage model into the shell's `Mailbox`, which every shell
//! view (reader, menus, palette, sidebar, footer) reads. The shell's list
//! fixture is replaced by this: after a mirror, `Mailbox::rows` lists the
//! synced, classified threads (REQ-USR-01, REQ-USR-02).

use super::engine::Hub;
use crate::state::mailbox::{AccountEntry, Health, Mailbox};
use fini_core::mail::Thread;
use fini_sync::SyncState;
use fini_core::{Account, AccountId};
use fini_sync::AccountStatus;
use fini_core::Message;
use fini_triage::model::{MessageMeta, ThreadState};
use fini_triage::{AccountHealth, AccountInfo, MessageKey, ThreadKey, Triage};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The shell's health for a sync state (10 "States", REQ-USR-14).
pub fn shell_health(s: &SyncState) -> Health {
    match s {
        SyncState::Ok | SyncState::Syncing => Health::Ok,
        SyncState::FullResync { pages_done, messages_fetched } => Health::FirstSync { done: *messages_fetched, total: *messages_fetched + *pages_done },
        SyncState::NeedsReauth { .. } => Health::AuthExpired,
        SyncState::BlockedByAdmin { .. } | SyncState::ClientInvalid { .. } => Health::ProviderError { status: 403, retry_in: 0, detail: String::new() },
        SyncState::Error { reason } => {
            let (code, rest) = reason.split_once(' ').unwrap_or((reason.as_str(), ""));
            match code.parse() {
                Ok(status) => Health::ProviderError { status, retry_in: 0, detail: rest.trim().to_string() },
                Err(_) => Health::ProviderError { status: 0, retry_in: 0, detail: reason.clone() },
            }
        }
        SyncState::Stopped { .. } => Health::Stopped,
        SyncState::Offline => Health::Paused,
    }
}

/// What the window shows of an account's sync status. The rest of it, such as
/// when the last and next polls are, changes with every poll.
#[derive(Clone, PartialEq, Debug)]
pub struct ShownStatus {
    pub health: Health,
    pub offline: bool,
    /// Settings › Accounts' status line.
    pub first_sync: Option<(u32, u32)>,
    pub catching_up: bool,
    pub synced: bool,
    pub pending: usize,
}

impl ShownStatus {
    pub fn of(s: &AccountStatus) -> ShownStatus {
        ShownStatus {
            health: match (s.first_sync, &s.state) {
                // A first sync's progress line: "Deverge: syncing 1,240 of 8,000"
                // (10 "First sync", REQ-PRV-42).
                (Some((done, total)), SyncState::Ok | SyncState::Syncing) => Health::FirstSync { done, total },
                (_, state) => shell_health(state),
            },
            offline: s.state == SyncState::Offline,
            first_sync: s.first_sync,
            catching_up: s.catching_up,
            synced: s.last_ok_ms.is_some(),
            pending: s.pending,
        }
    }
}

/// What the window shows of an account in the triage model.
#[derive(Clone, PartialEq, Debug)]
struct ShownAccount {
    account: Account,
    name: String,
    needs_auth: bool,
    synced: bool,
}

impl ShownAccount {
    fn of(i: &AccountInfo) -> ShownAccount {
        ShownAccount {
            account: i.account.clone(),
            name: i.name.clone(),
            needs_auth: i.health == AccountHealth::AuthNeeded,
            synced: i.last_sync_ms.is_some(),
        }
    }
}

/// Everything the windows draw from the hub: revisions for the mail, values for the rest.
/// The window is out of date when this differs from what it was mirrored from,
/// so a change shows whether or not whoever made it said so.
#[derive(Clone, PartialEq, Debug)]
pub struct Shown {
    pub(crate) mail: u64,
    senders: ([u64; 3], u64),
    parts: u64,
    accounts: Vec<ShownAccount>,
    status: BTreeMap<AccountId, ShownStatus>,
    notices: Vec<String>,
    removed: BTreeSet<AccountId>,
    order: Vec<(AccountId, u8)>,
    /// Whether each account has the calendar permission, for an invite's card (REQ-ATT-23).
    calendars: BTreeMap<AccountId, bool>,
    /// Aliases read so far: the card names the one an invite went to.
    aliases: BTreeMap<AccountId, Vec<String>>,
    /// The account's own labels, for the Label list.
    labels: BTreeMap<AccountId, BTreeSet<String>>,
}

impl Shown {
    pub fn of(hub: &Hub) -> Shown {
        Shown::read(hub, &hub.triage.lock().unwrap())
    }

    fn read(hub: &Hub, t: &Triage) -> Shown {
        Shown {
            mail: t.inbox.mail_rev(),
            senders: t.senders_rev(),
            parts: hub.parts.lock().unwrap().rev(),
            accounts: t.inbox.accounts.values().map(ShownAccount::of).collect(),
            status: hub.status.lock().unwrap().iter().map(|(id, s)| (id.clone(), ShownStatus::of(s))).collect(),
            notices: t.banners.clone(),
            removed: hub.removed.lock().unwrap().clone(),
            order: hub.account_order.lock().unwrap().clone(),
            calendars: hub.calendars.lock().unwrap().iter().map(|(id, c)| (id.clone(), c.granted())).collect(),
            aliases: hub.aliases.lock().unwrap().iter().filter(|(_, a)| !a.is_empty()).map(|(id, a)| (id.clone(), a.clone())).collect(),
            labels: hub.labels.lock().unwrap().clone(),
        }
    }
}

/// Make the mailbox's accounts, threads and messages the hub's. Mail that did
/// not change since the last mirror stays as it is, unless the window wrote to
/// its copy.
pub fn mirror(hub: &Hub, mb: &mut Mailbox) {
    // Read before the model: a change made meanwhile bumps it past this.
    mb.generation = Some(hub.generation());
    let t = hub.triage.lock().unwrap();
    let shown = Shown::read(hub, &t);
    // Asked before anything below writes to the mailbox.
    let last = mb.untouched().map(|s| (s.mail, s.parts));
    mb.name_changes();
    for id in &shown.removed {
        mb.accounts.retain(|a| a.id() != id);
        let _ = mb.registry.remove(id);
    }
    mirror_changes(&t, mb, last.and_then(|(mail, _)| t.inbox.changed_since(mail)));
    {
        // Sync adds to them meanwhile: asked, taken and compared under one lock.
        let parts = hub.parts.lock().unwrap();
        if last.is_none_or(|(_, rev)| rev != parts.rev()) {
            mirror_parts(parts.all(), mb);
        }
        #[cfg(debug_assertions)]
        check_mirrored(&t, parts.all(), mb);
    }
    mb.notices = shown.notices.clone();
    order_accounts(&shown.order, mb);
    for a in &mut mb.accounts {
        if let Some(s) = shown.status.get(a.id()) {
            a.health = s.health.clone();
        }
    }
    mb.network_lost = !shown.status.is_empty() && shown.status.values().all(|s| s.offline);
    mb.online = !mb.offline_by_choice && !mb.network_lost;
    mb.mirrored(shown);
}

/// [`mirror`] into the windows' mailbox, with what compose knows on top: the
/// Draft marker of replies saved here (REQ-CMP-04).
pub fn mirror_shared(hub: &Hub, shared: &crate::views::main::model::SharedRef) {
    let mb = &mut shared.borrow_mut().mailbox;
    mirror(hub, mb);
    mark_drafts(shared, mb);
}

/// Put compose's Draft markers on messages just taken from the sync side.
pub fn mark_drafts(shared: &crate::views::main::model::SharedRef, mb: &mut Mailbox) {
    let compose = crate::compose::engine(shared);
    // Borrowed only while compose itself is running; the next mirror marks them.
    let engine = compose.try_borrow();
    if let Ok(e) = engine {
        mb.mark_drafts(e.draft_marks());
    }
}

/// The windows' mailbox is what [`mirror_shared`] would make it now.
pub fn is_current(hub: &Hub, shared: &crate::views::main::model::SharedRef) -> bool {
    let compose = crate::compose::engine(shared);
    // Compose is running: the next pass asks again.
    let Ok(e) = compose.try_borrow() else { return true };
    let marks = e.draft_marks();
    shared.borrow().mailbox.is_mirror_of(&Shown::of(hub), &marks)
}

/// A row's reason chip from what classed it (D139): a critical detector's
/// kind ("Contract", "Money due", "Security") or a notification pack's
/// ("Failed", "Invoice", "Digest", "Alert"). None when nothing named it.
pub fn row_tag(c: &fini_rules::pipeline::Classification) -> Option<&'static str> {
    use fini_rules::pipeline::Stage;
    let name = match c.stage {
        Stage::CriticalDetector if !c.auth_warning => c.detector.as_deref()?,
        Stage::NotificationPack => c.reason.split_once("pack: ")?.1,
        _ => return None,
    }
    .to_lowercase();
    // Whole words by prefix ("fail" matches "failed"; "ato" is not "notification").
    let tokens: Vec<&str> = name.split(|c: char| !c.is_alphanumeric() && c != '-').filter(|t| !t.is_empty()).collect();
    let any = |words: &[&str]| words.iter().any(|w| tokens.iter().any(|t| t.starts_with(w)));
    Some(if any(&["sign-in", "password", "security", "login", "verification", "2fa", "suspicious"]) {
        "Security"
    } else if any(&["sign", "agreement", "envelope", "contract"]) {
        "Contract"
    } else if c.stage == Stage::CriticalDetector && any(&["payment", "overdue", "due", "invoice", "tax", "bas", "lodge", "debt", "billing", "ato", "mygov"]) {
        "Money due"
    } else if any(&["fail", "error"]) {
        "Failed"
    } else if any(&["invoice", "receipt", "billing", "payment"]) {
        "Invoice"
    } else if any(&["digest", "weekly", "summary"]) {
        "Digest"
    } else if any(&["alert", "issue", "incident"]) {
        "Alert"
    } else if c.stage == Stage::CriticalDetector {
        "Critical"
    } else {
        return None;
    })
}

/// Put the mailbox's accounts in Settings › Accounts' order with Settings'
/// colours (REQ-PRV-26). Triage keeps accounts by id, so without this the
/// sidebar listed Client, Deverge, Personal, and colours went by id too.
/// Accounts Settings does not list yet keep their place after the rest.
pub fn order_accounts(order: &[(fini_core::ids::AccountId, u8)], mb: &mut Mailbox) {
    let mut pos = 1;
    for (id, colour) in order {
        if mb.registry.get(id).is_none() {
            continue;
        }
        let _ = mb.registry.move_to(id, pos);
        if let Some(c) = fini_provider::accounts::PaletteColour::new(*colour) {
            let _ = mb.registry.set_colour(id, c);
        }
        pos += 1;
    }
    mb.arrange_accounts();
}

/// The list's paperclip and invite icon from each message's parts (REQ-ATT-40).
pub fn mirror_parts(parts: &std::collections::BTreeMap<fini_core::ids::MessageId, crate::attachments::meta::Summary>, mb: &mut Mailbox) {
    for (id, p) in parts {
        if p.files > 0 {
            mb.attachments.insert(id.clone(), p.files);
        } else {
            mb.attachments.remove(id);
        }
        if p.invite {
            mb.invites.insert(id.clone());
        } else {
            mb.invites.remove(id);
        }
    }
}

/// The triage half of [`mirror`] (no sync status).
pub fn mirror_triage(t: &Triage, mb: &mut Mailbox) {
    mirror_changes(t, mb, None);
}

/// [`mirror_triage`], taking only the threads in `changed` if they are known.
fn mirror_changes(t: &Triage, mb: &mut Mailbox, changed: Option<BTreeSet<ThreadKey>>) {
    for info in t.inbox.accounts.values() {
        let id = &info.account.id;
        if mb.registry.get(id).is_none() {
            mb.registry.add(id.clone(), info.account.provider, info.account.email.clone(), info.name.clone());
        }
        let shown = ShownAccount::of(info);
        let last_sync = shown.synced.then(|| "now".to_string());
        match mb.account_mut(id) {
            Some(e) => {
                e.account = shown.account;
                e.name = shown.name;
                if last_sync.is_some() {
                    e.last_sync = last_sync;
                }
                if shown.needs_auth {
                    e.health = Health::AuthExpired;
                }
            }
            None => mb.accounts.push(AccountEntry {
                account: shown.account,
                name: shown.name,
                color: 0,
                health: Health::Ok,
                last_sync,
                labels: vec![],
                trash: 0,
                spam: 0,
            }),
        }
    }
    // Most changes (a Done, say) leave both as they are.
    let (allowed, waiting) = t.senders_rev();
    let had = mb.senders_rev.replace((allowed, waiting));
    if had.is_none_or(|(a, _)| a != allowed) {
        mb.allowed = t.allowed_senders(&fini_triage::AccountFilter::All).into();
    }
    if had.is_none_or(|(_, w)| w != waiting) {
        mb.screener_waiting =
            t.inbox.accounts.keys().map(|a| (a.clone(), t.inbox.screener_senders(&fini_triage::AccountFilter::one(a.clone())))).collect();
    }
    mb.sent_rev = Some(t.inbox.sent_rev());
    let took = changed.and_then(|changed| take_threads(t, mb, &changed));
    let took = took.unwrap_or_else(|| take_all(t, mb));
    mb.took(took);
    // The shell keeps no undo of its own while triage owns the loop.
    mb.redo.clear();
    mb.arrange_accounts();
}

type Shared<'a> = (&'a Arc<Message>, Option<&'a MessageMeta>);

/// What the window keeps of a thread beside its messages.
struct Taken {
    thread: Thread,
    possibly_critical: bool,
    tag: Option<&'static str>,
}

fn taken<'a>(k: &ThreadKey, st: &ThreadState, msgs: &[Shared<'a>], newest: &mut Vec<Shared<'a>>) -> Option<Taken> {
    let (latest, _) = msgs.iter().max_by_key(|(m, _)| m.date_ms)?;
    // The newest message a detector or pack named gives the row its chip.
    newest.clear();
    let counts = fini_core::mail::Counts::of(msgs.iter().map(|(m, _)| &***m), None);
    newest.extend(msgs.iter().filter(|(m, _)| counts.has(m)));
    newest.sort_by_key(|(m, _)| std::cmp::Reverse(m.date_ms));
    Some(Taken {
        thread: Thread {
            id: k.thread.clone(),
            account_id: k.account.clone(),
            subject: latest.subject.clone(),
            messages: st.messages.clone(),
            class_override: st.class_override,
            // As [`fini_triage::Inbox::sort_time`]: a thread back from snooze sorts at the top.
            last_date_ms: latest.date_ms.max(st.resurfaced_ms.unwrap_or(i64::MIN)),
        },
        possibly_critical: msgs.iter().any(|(m, meta)| m.in_inbox() && counts.has(m) && meta.is_some_and(|x| !x.possibly_critical.is_empty())),
        tag: newest.iter().find_map(|(_, meta)| row_tag(&meta.as_ref()?.classification)),
    })
}

/// Take all the mail afresh. Returns the number of threads.
fn take_all(t: &Triage, mb: &mut Mailbox) -> usize {
    mb.threads.clear();
    mb.messages.clear();
    mb.possibly_critical.clear();
    mb.unsorted.clear();
    mb.tags.clear();
    let mut newest = Vec::new();
    t.inbox.each_thread_shared(|k, st, msgs| {
        let Some(x) = taken(k, st, msgs, &mut newest) else { return };
        mb.threads.push(x.thread);
        for (m, meta) in msgs {
            mb.messages.share(m);
            if meta.is_some_and(|x| x.unsorted) {
                mb.unsorted.insert(m.id.clone());
            }
        }
        if x.possibly_critical {
            mb.possibly_critical.insert(k.thread.clone());
        }
        if let Some(tag) = x.tag {
            mb.tags.insert(k.thread.clone(), tag.to_string());
        }
    });
    mb.index_threads();
    mb.took_everything();
    mb.threads.len()
}

/// Take only the threads that changed since the last mirror, into a mailbox
/// nobody wrote to since. `None` when that can't give what [`take_all`] does;
/// the mailbox may then be half done.
fn take_threads(t: &Triage, mb: &mut Mailbox, changed: &BTreeSet<ThreadKey>) -> Option<usize> {
    // The window's copy is by id alone, and there the last account wins.
    if changed.iter().any(|k| t.inbox.id_in_two_accounts(k)) {
        return None;
    }
    // Compose's Draft markers come off; it puts them on again after this.
    for id in mb.marked() {
        if let Some(m) = mb.messages.get(&id) {
            let (of, k) = (ThreadKey { account: m.account_id.clone(), thread: m.thread_id.clone() }, MessageKey { account: m.account_id.clone(), message: id });
            mb.name(&of);
            mb.messages.share(t.inbox.message_shared(&k)?);
        }
    }
    let (mut new, mut newest) = (false, Vec::new());
    for k in changed {
        let Some((st, msgs)) = t.inbox.thread_shared(k) else {
            // Named, but in neither.
            if mb.thread(&k.thread).is_some() {
                return None;
            }
            continue;
        };
        let x = taken(k, st, &msgs, &mut newest)?;
        mb.name(k);
        // In the model's order: by account, then id.
        match mb.threads.binary_search_by(|t| (&t.account_id, &t.id).cmp(&(&k.account, &k.thread))) {
            Ok(i) => {
                let was = std::mem::replace(&mut mb.threads[i], x.thread);
                for id in was.messages.iter().filter(|id| !st.messages.contains(id)) {
                    mb.messages.remove(id);
                    mb.unsorted.remove(id);
                }
            }
            Err(i) => {
                mb.threads.insert(i, x.thread);
                new = true;
            }
        }
        for (m, meta) in &msgs {
            mb.messages.share(m);
            // Most mail is in neither, and a set that is written to counts as changed.
            match (meta.is_some_and(|x| x.unsorted), mb.unsorted.contains(&m.id)) {
                (true, false) => drop(mb.unsorted.insert(m.id.clone())),
                (false, true) => drop(mb.unsorted.remove(&m.id)),
                _ => {}
            }
        }
        if x.possibly_critical {
            mb.possibly_critical.insert(k.thread.clone());
        } else {
            mb.possibly_critical.remove(&k.thread);
        }
        match x.tag {
            Some(tag) => mb.tags.insert(k.thread.clone(), tag.to_string()),
            None => mb.tags.remove(&k.thread),
        };
    }
    if new {
        mb.index_threads();
    }
    Some(changed.len())
}

/// A change to the mail that nobody noted would leave old mail on screen, and
/// nothing would say so. In a debug build with little mail, compare with
/// taking everything.
#[cfg(debug_assertions)]
fn check_mirrored(t: &Triage, parts: &BTreeMap<fini_core::MessageId, crate::attachments::meta::Summary>, mb: &Mailbox) {
    if mb.messages.len() > 400 {
        return;
    }
    let mut whole = Mailbox::default();
    whole.attachments = mb.attachments.clone();
    whole.invites = mb.invites.clone();
    take_all(t, &mut whole);
    mirror_parts(parts, &mut whole);
    if let Some(what) = mb.mail_differs(&whole) {
        panic!("the window's {what} are not the model's after a mirror of {} threads: a change was not noted", mb.threads_taken());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fini_core::class::MailClass;
    use fini_rules::pipeline::{Classification, Stage};

    fn c(stage: Stage, detector: Option<&str>, reason: &str) -> Classification {
        Classification { class: MailClass::Critical, stage, reason: reason.into(), detector: detector.map(Into::into), overridden: None, auth_warning: false, actions: vec![], matched_rules: vec![] }
    }

    /// The lane frames' chips come from the shipped detector and pack names (D139).
    #[test]
    fn row_tags_from_detector_and_pack_names() {
        let d = |n: &str| row_tag(&c(Stage::CriticalDetector, Some(n), ""));
        assert_eq!(d("DocuSign envelope to sign"), Some("Contract"));
        assert_eq!(d("Google sign-in and security alert"), Some("Security"));
        assert_eq!(d("ATO notice"), Some("Money due"));
        assert_eq!(d("Stripe payment or account problem"), Some("Money due"));
        let p = |n: &str| row_tag(&c(Stage::NotificationPack, None, &format!("Vercel pack: {n}")));
        assert_eq!(p("Vercel deployment failed"), Some("Failed"));
        assert_eq!(p("Slack digest or notice"), Some("Digest"));
        assert_eq!(p("Invoice or statement sent through Xero"), Some("Invoice"));
        assert_eq!(p("Google Calendar invitation"), None);
        // A lookalike that failed authentication earns no critical chip.
        let mut w = c(Stage::CriticalDetector, Some("GitHub security alert"), "");
        w.auth_warning = true;
        assert_eq!(row_tag(&w), None);
        assert_eq!(row_tag(&c(Stage::Default, None, "")), None);
    }

    /// A Done reads neither the Allowed list nor the Screener's count again:
    /// both go through all the mail. A Block, an Allow and new mail do.
    #[test]
    fn a_done_leaves_the_allowed_list_and_the_screener_count_alone() {
        use super::{mirror_triage, Mailbox};
        use fini_core::{Account, AccountId, Address, Message, Ownership, ProviderKind, TriageAction};
        use fini_rules::{MailItem, SenderKey};
        use fini_triage::{AccountInfo, ThreadKey, Triage};
        const NOW: i64 = 1_800_000_000_000;
        let me = AccountId::new("me");
        let mut t = Triage::with_defaults();
        t.add_account(AccountInfo::new(Account::new(me.clone(), "me@personal.example", ProviderKind::Gmail, Ownership::Mine), "ME", "blue"));
        let mail = |t: &mut Triage, id: &str, from: &str| {
            let mut m = Message::fixture(id, id, "me");
            m.from = Address::new(None, from);
            m.date_ms = NOW;
            t.ingest(MailItem::new(m), NOW);
        };
        let addr = |a: &str| SenderKey::Address(a.into());
        let mut mb = Mailbox::default();
        let shown = |mb: &Mailbox| (mb.allowed.iter().map(|a| a.address()).collect::<Vec<_>>(), mb.screener_senders(&[]));

        for from in ["ann@a.example", "bob@b.example", "cat@c.example"] {
            mail(&mut t, from, from);
        }
        mirror_triage(&t, &mut mb);
        assert_eq!(shown(&mb), (vec![], 3), "three strangers wait");
        t.screen_in(&me, &addr("ann@a.example"), MailClass::Important, NOW);
        mirror_triage(&t, &mut mb);
        assert_eq!(shown(&mb), (vec!["ann@a.example".to_string()], 2), "Allow");

        // Emptied by hand, so that reading them again would show.
        mb.allowed.clear();
        mb.screener_waiting.clear();
        t.act(TriageAction::Done, &[ThreadKey::new("me", "ann@a.example")], NOW);
        mirror_triage(&t, &mut mb);
        assert_eq!(shown(&mb), (vec![], 0), "a Done reads neither again");

        t.screen_out(&me, &addr("bob@b.example"), NOW);
        mirror_triage(&t, &mut mb);
        assert_eq!(shown(&mb), (vec!["ann@a.example".to_string()], 1), "Block");
        mail(&mut t, "d", "dan@d.example");
        mirror_triage(&t, &mut mb);
        assert_eq!(shown(&mb), (vec!["ann@a.example".to_string()], 2), "new mail");

        let mut m = Message::fixture("ann-2", "ann-2", "me");
        m.from = Address::new(Some("Ann Lee"), "ann@a.example");
        m.date_ms = NOW + 1;
        t.ingest(MailItem::new(m), NOW);
        mirror_triage(&t, &mut mb);
        assert_eq!(mb.allowed[0].name.as_deref(), Some("Ann Lee"), "an allowed sender's new name");
    }

    /// The mail half of a mirror as it was before it became one pass over
    /// shared messages: each thread asked by itself, each message copied.
    fn one_thread_at_a_time(t: &Triage, mb: &mut Mailbox) {
        mb.threads.clear();
        mb.messages.clear();
        mb.possibly_critical.clear();
        mb.unsorted.clear();
        mb.tags.clear();
        for k in t.inbox.thread_keys() {
            let Some(st) = t.inbox.thread(k) else { continue };
            let msgs = t.inbox.thread_messages(k);
            let Some(latest) = msgs.iter().max_by_key(|m| m.date_ms) else { continue };
            mb.threads.push(Thread {
                id: k.thread.clone(),
                account_id: k.account.clone(),
                subject: latest.subject.clone(),
                messages: st.messages.clone(),
                class_override: st.class_override,
                last_date_ms: t.inbox.sort_time(k),
            });
            for m in msgs {
                mb.messages.insert(m.id.clone(), m.clone());
                if t.inbox.unsorted(&k.account, &m.id) {
                    mb.unsorted.insert(m.id.clone());
                }
            }
            if t.inbox.possibly_critical(k) {
                mb.possibly_critical.insert(k.thread.clone());
            }
            // The newest message a detector or pack named gives the row its chip.
            // One in Trash or Spam only if all are there (D249).
            let mut metas = t.inbox.meta_for_thread(k);
            if metas.iter().any(|(m, _)| !m.is_away()) {
                metas.retain(|(m, _)| !m.is_away());
            }
            metas.sort_by_key(|(m, _)| std::cmp::Reverse(m.date_ms));
            if let Some(tag) = metas.iter().find_map(|(_, meta)| row_tag(&meta.classification)) {
                mb.tags.insert(k.thread.clone(), tag.to_string());
            }
        }
        mb.reindex();
    }

    /// A few lists by chance, as each mailbox gives them. `afresh` was written
    /// to past what it keeps, so it works everything out.
    fn same_lists(kept: &Mailbox, afresh: &Mailbox, ids: &[AccountId], d: &mut Dice, at: &str) {
        use crate::state::mailbox::View::{self, *};
        let folder = |f: &str| View::Folder { account: ids[0].clone(), folder: f.into() };
        let views = [Inbox, Important, Other, Notifications, Marketing, Screener, Starred, Muted, Critical, PossiblyCritical, Drafts, Sent, AllMail, folder("Work"), folder("Drafts"), folder("Trash"), Search("sender".into()), Search("invoice".into()), Allowed];
        for v in views {
            // Most of them most times, so that the rest are let go and come back.
            if d.to(5) == 0 {
                continue;
            }
            for f in [&[][..], &ids[..1], &ids[ids.len() - 1..]] {
                assert_eq!(kept.rows(&v, f), afresh.rows(&v, f), "{at}: rows of {v:?} for {f:?}");
                assert_eq!((kept.count(&v, f), kept.unread_in(&v, f)), (afresh.count(&v, f), afresh.unread_in(&v, f)), "{at}: counts of {v:?} for {f:?}");
                // The cursor stays or moves, now and then onto nothing.
                for among in [2, 30] {
                    if among == 30 && d.to(2) == 0 {
                        continue;
                    }
                    let keep = afresh.threads.get(d.to(among)).map(|t| t.id.clone());
                    let mut want = afresh.rows(&v, f);
                    want.retain(|r| r.critical_band || afresh.is_unread(&r.thread) || Some(&r.thread) == keep.as_ref());
                    assert_eq!(*kept.unread_rows(&v, f, keep.as_ref()), want, "{at}: unread rows of {v:?} for {f:?}, keeping {keep:?}");
                }
            }
        }
    }

    struct Dice(u64);
    impl Dice {
        fn to(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % n
        }
    }

    /// Mailboxes made by chance, changed step by step: accounts that come,
    /// change places and go, ids two accounts share, messages that change
    /// threads, invites, labels, overrides, snoozed threads, Draft markers and
    /// the window's own edits. A second window mirrors only now and then, so it
    /// catches up from an older revision than the first. The lists each keeps
    /// from change to change are what the mail gives worked out afresh.
    #[test]
    fn one_pass_over_shared_messages_mirrors_what_asking_each_thread_did() {
        use crate::state::mailbox::DraftMarks;
        use fini_core::account::{Account, Ownership, ProviderKind};
        use fini_core::ids::{MessageId, ThreadId};
        use fini_core::{Label, LabelDelta, Message};
        use fini_triage::{MessageKey, ThreadKey};
        let labels = [Label::Inbox, Label::Unread, Label::Starred, Label::Draft, Label::Sent, Label::Screener, Label::Muted, Label::Trash, Label::User("Work".into())];
        let subjects = ["Lunch", "Invoice 12", "Weekly report", ""];
        let mut seen = [0usize; 13];
        for seed in 1..=18u64 {
            // Ids are shared by accounts in one mailbox of three, message ids in two.
            let (own_threads, own_messages) = (seed % 3 > 0, seed % 3 == 1);
            let mut d = Dice(seed * 0x9E37_79B9);
            let hub = Hub::new(Triage::with_defaults());
            let mut ids: Vec<AccountId> = vec![];
            for i in 0..2 + d.to(3) {
                let id = AccountId::new(format!("a{i}"));
                let mut a = Account::new(id.clone(), format!("a{i}@fini.example"), ProviderKind::Gmail, Ownership::Mine);
                a.screener_on = d.to(2) == 0;
                hub.triage.lock().unwrap().inbox.add_account(AccountInfo::new(a, &format!("A{i}"), "account.1"));
                ids.push(id);
            }
            let (mut now, mut before, mut late) = (Mailbox::default(), Mailbox::default(), Mailbox::default());
            let mut n = 0;
            for step in 0..60 {
                for _ in 0..1 + d.to(4) {
                    let mut t = hub.triage.lock().unwrap();
                    let a = ids[d.to(ids.len())].clone();
                    let key = |d: &mut Dice| MessageKey { account: a.clone(), message: MessageId::new(format!("m{}", d.to(n + 1))) };
                    let thread_id = |a: &AccountId, i: usize| ThreadId::new(if own_threads { format!("{a}-t{i}") } else { format!("t{i}") });
                    let thread = ThreadKey { account: a.clone(), thread: thread_id(&a, d.to(25)) };
                    match d.to(11) {
                        0..=3 => {
                            // Now and then the id and the thread of another account's message.
                            let id = if !own_messages && d.to(6) == 0 { d.to(n + 1) } else { n };
                            n += 1;
                            let mut m = Message::fixture(&format!("m{id}"), thread.thread.as_str(), a.as_str());
                            m.from = fini_core::Address::new(Some("Sender"), &format!("s{}@mail.example", d.to(12)));
                            m.subject = subjects[d.to(subjects.len())].into();
                            // Few dates, so that messages of one thread share one.
                            m.date_ms = 1_700_000_000_000 + d.to(8) as i64 * 60_000;
                            let k = MessageKey { account: a.clone(), message: m.id.clone() };
                            // Now and then one that cannot be sorted.
                            let unsorted = d.to(6) == 0;
                            seen[12] += usize::from(unsorted);
                            let it = if unsorted { fini_rules::MailItem::unreadable(m) } else { fini_rules::MailItem::new(m) };
                            t.ingest(it, 1_700_000_000_000);
                            // Named by a detector or a pack, which gives the row its chip.
                            let named = match d.to(5) {
                                0 => c(Stage::CriticalDetector, Some("DocuSign envelope to sign"), ""),
                                1 => c(Stage::NotificationPack, None, "Vercel pack: Vercel deployment failed"),
                                2 => c(Stage::NotificationPack, None, "Slack pack: Slack digest or notice"),
                                _ => continue,
                            };
                            let (m, mut meta) = (t.inbox.message(&k).unwrap().clone(), t.inbox.meta(&k).unwrap().clone());
                            meta.classification = named;
                            t.inbox.insert_classified(m, meta);
                        }
                        4 | 5 => {
                            let (add, remove) = (labels[d.to(labels.len())].clone(), labels[d.to(labels.len())].clone());
                            let delta = LabelDelta { message: key(&mut d).message, add: [add].into(), remove: [remove].into() };
                            t.inbox.apply_delta(&a, &delta);
                        }
                        6 => {
                            if let Some(st) = t.inbox.thread_mut(&thread) {
                                if d.to(2) == 0 {
                                    st.class_override = [None, Some(MailClass::Critical), Some(MailClass::Marketing)][d.to(3)];
                                } else {
                                    st.resurfaced_ms = Some(1_700_000_000_000 + d.to(16) as i64 * 60_000);
                                }
                            }
                        }
                        7 => {
                            if let Some(hits) = t.inbox.markers_mut(&key(&mut d)) {
                                if hits.is_empty() {
                                    hits.push(fini_rules::KeywordHit { keyword: "contract".into(), matched_in: fini_rules::keywords::MatchedIn::Subject });
                                } else {
                                    hits.clear();
                                }
                            }
                        }
                        // Deleted for good at the provider.
                        10 => {
                            let k = key(&mut d);
                            let more = t.inbox.message(&k).map(|m| t.inbox.thread_messages(&ThreadKey { account: a.clone(), thread: m.thread_id.clone() }).len() > 1);
                            t.inbox.remove_message(&k);
                            assert!(t.inbox.message(&k).is_none());
                            if let Some(more) = more {
                                seen[if more { 10 } else { 11 }] += 1;
                            }
                        }
                        // The reader marks a thread read in the model and the window at once.
                        8 if own_messages => {
                            let was = t.inbox.mail_rev();
                            let read: Vec<_> = t.inbox.thread_messages(&thread).iter().map(|m| m.id.clone()).collect();
                            if let Some(message) = read.last() {
                                t.inbox.apply_delta(&a, &LabelDelta { message: message.clone(), add: [].into(), remove: [Label::Unread].into() });
                                now.refresh_messages(t.inbox.thread_messages(&thread), was, t.inbox.mail_rev());
                                seen[5] += 1;
                            }
                        }
                        _ => {
                            let s = crate::attachments::meta::Summary { files: d.to(3) as u8, invite: d.to(2) == 0 };
                            hub.parts.lock().unwrap().insert(key(&mut d).message, s);
                        }
                    }
                }
                if d.to(6) == 0 {
                    let a = ids[d.to(ids.len())].clone();
                    let sender = fini_rules::SenderKey::Address(format!("s{}@mail.example", d.to(12)));
                    hub.triage.lock().unwrap().screen_in(&a, &sender, MailClass::Important, 1_700_000_000_000);
                }
                if d.to(12) == 0 {
                    let mut order: Vec<_> = ids.iter().map(|a| (a.clone(), 1 + d.to(6) as u8)).collect();
                    let by = d.to(order.len());
                    order.rotate_left(by);
                    *hub.account_order.lock().unwrap() = order;
                }
                if step > 30 && ids.len() > 1 && d.to(20) == 0 {
                    let gone = ids.remove(d.to(ids.len()));
                    hub.removed.lock().unwrap().insert(gone.clone());
                    hub.triage.lock().unwrap().remove_account(&gone);
                    seen[0] += 1;
                }
                mirror(&hub, &mut now);
                mirror(&hub, &mut before);
                one_thread_at_a_time(&hub.triage.lock().unwrap(), &mut before);
                assert_eq!(now.all_mirrored(), before.all_mirrored(), "seed {seed}, step {step}");
                seen[6] += usize::from(now.threads_taken() < now.threads.len());
                if d.to(5) == 0 {
                    mirror(&hub, &mut late);
                    assert_eq!(late.mail_differs(&before), None, "seed {seed}, step {step}: the window that lags");
                    seen[7] += usize::from(late.threads_taken() < late.threads.len());
                }
                // Now and then a list is asked for before the markers are on.
                if d.to(4) == 0 {
                    same_lists(&now, &before, &ids, &mut d, &format!("seed {seed}, step {step}, no markers yet"));
                }
                let marks = DraftMarks {
                    ended: [MessageId::new(format!("m{}", d.to(n + 1)))].into(),
                    replies: [ids[d.to(ids.len())].clone()].map(|a| (a.clone(), ThreadId::new(if own_threads { format!("{a}-t{}", d.to(25)) } else { format!("t{}", d.to(25)) }))).into(),
                };
                if late.untouched().is_some() {
                    late.mark_drafts(marks.clone());
                }
                now.mark_drafts(marks.clone());
                before.mark_drafts(marks);
                assert_eq!(now.messages, before.messages, "seed {seed}, step {step}: Draft markers");
                // Not after every step, so that several changes are taken at once.
                if d.to(3) > 0 {
                    let looked = now.threads_looked_at();
                    same_lists(&now, &before, &ids, &mut d, &format!("seed {seed}, step {step}"));
                    seen[8] += usize::from((1..now.threads.len()).contains(&(now.threads_looked_at() - looked)));
                }
                if late.mail_differs(&before).is_none() && late.senders_rev == before.senders_rev {
                    let looked = late.threads_looked_at();
                    same_lists(&late, &before, &ids, &mut d, &format!("seed {seed}, step {step}: the window that lags"));
                    seen[9] += usize::from((1..late.threads.len()).contains(&(late.threads_looked_at() - looked)));
                }
                seen[1] += now.tags.len();
                seen[2] += now.possibly_critical.len();
                seen[3] += now.invites.len();
                seen[4] += now.threads.iter().filter(|t| t.messages.len() > 1).count();
                // The window's own edit goes with the next mirror.
                if d.to(3) == 0 {
                    let nth = d.to(n + 1);
                    for mb in [&mut now, &mut before] {
                        if let Some(m) = mb.messages.values_mut().nth(nth) {
                            m.subject = "edited in the window".into();
                            m.labels.clear();
                        }
                    }
                    same_lists(&now, &before, &ids, &mut d, &format!("seed {seed}, step {step}: edited"));
                }
            }
        }
        assert!(seen.iter().all(|n| *n > 0) && seen[8] > 100 && seen[9] > 10, "accounts removed, chips, possibly critical, invites, longer threads, read, only the changes taken by the first window and the second, lists put right in the first and the second, one message of several and the last one deleted, not sorted: {seen:?}");
    }

    /// A thread that moved twice before anyone looked comes out of the place the
    /// list still has it in.
    #[test]
    fn a_thread_that_moved_twice_unseen_is_still_found() {
        use crate::state::mailbox::View;
        let hub = Hub::new(Triage::with_defaults());
        let mail = |id: &str, thread: &str, date_ms: i64| {
            let mut m = Message::fixture(id, thread, "me");
            m.date_ms = date_ms;
            hub.triage.lock().unwrap().ingest(fini_rules::MailItem::new(m), 0);
        };
        (0..40).for_each(|i| mail(&format!("m{i}"), &format!("t{i}"), 1_000 - i));
        let mut mb = Mailbox::default();
        mirror(&hub, &mut mb);
        assert_eq!(mb.rows(&View::AllMail, &[])[30].thread.as_str(), "t30");
        let looked = mb.threads_looked_at();
        for (id, date) in [("again", 2_000), ("and again", 3_000)] {
            mail(id, "t30", date);
            mirror(&hub, &mut mb);
        }
        let rows = mb.rows(&View::AllMail, &[]);
        assert_eq!((rows[0].thread.as_str(), rows.len(), mb.threads_looked_at() - looked), ("t30", 40, 1));
    }

    /// Threads the window put in an order of its own are in no place a change
    /// could be looked up by, so the lists are worked out again.
    #[test]
    fn markers_on_threads_in_another_order_are_in_the_lists() {
        use crate::state::mailbox::{DraftMarks, View};
        let hub = Hub::new(Triage::with_defaults());
        for i in 0..5 {
            hub.triage.lock().unwrap().ingest(fini_rules::MailItem::new(Message::fixture(&format!("m{i}"), &format!("t{i}"), "me")), 0);
        }
        let mut mb = Mailbox::default();
        mirror(&hub, &mut mb);
        mb.threads.reverse();
        mb.index_threads();
        assert_eq!((mb.rows(&View::AllMail, &[]).len(), mb.rows(&View::Drafts, &[]).len()), (5, 0));
        mb.mark_drafts(DraftMarks { ended: [].into(), replies: ["t0", "t4"].map(|t| (AccountId::new("me"), t.into())).into() });
        assert_eq!(mb.rows(&View::Drafts, &[]).len(), 2);
    }

    /// One change takes one thread from the model, whatever the mailbox holds.
    #[test]
    fn a_change_takes_only_its_own_thread() {
        use fini_core::account::{Account, Ownership, ProviderKind};
        use fini_core::ids::MessageId;
        use fini_core::{Label, TriageAction};
        const NOW: i64 = 1_800_000_000_000;
        let hub = Hub::new(Triage::with_defaults());
        let mail = |id: &str, thread: &str| {
            hub.triage.lock().unwrap().ingest(fini_rules::MailItem::new(Message::fixture(id, thread, "me")), NOW);
        };
        hub.triage.lock().unwrap().add_account(AccountInfo::new(Account::new(AccountId::new("me"), "me@fini.example", ProviderKind::Gmail, Ownership::Mine), "ME", "account.1"));
        for i in 0..40 {
            mail(&format!("m{i}"), &format!("t{i}"));
        }
        let mut mb = Mailbox::default();
        let mut taken = |mb: &mut Mailbox| {
            mirror(&hub, mb);
            mb.threads_taken()
        };
        let act = |a: TriageAction, threads: &[&str]| {
            let keys: Vec<_> = threads.iter().map(|t| ThreadKey::new("me", *t)).collect();
            hub.triage.lock().unwrap().act(a, &keys, NOW);
        };
        assert_eq!(taken(&mut mb), 40, "the first time");
        assert_eq!(taken(&mut mb), 0, "nothing changed");
        act(TriageAction::Done, &["t7"]);
        assert_eq!(taken(&mut mb), 1, "a Done");
        assert!(!mb.in_inbox(&"t7".into()));
        act(TriageAction::ToggleStar, &["t1", "t2"]);
        assert_eq!(taken(&mut mb), 2, "a star on two");
        hub.triage.lock().unwrap().undo(NOW);
        assert_eq!(taken(&mut mb), 2, "and its undo");
        mail("new", "t3");
        assert_eq!(taken(&mut mb), 1, "new mail in a thread");
        mail("new2", "t100");
        assert_eq!((taken(&mut mb), mb.threads.len()), (1, 41), "a new thread");
        assert!(mb.thread(&"t9".into()).is_some_and(|t| t.id.as_str() == "t9"), "found where it is now");
        // The window's own edit goes, so everything is taken.
        mb.messages.get_mut(&MessageId::new("m5")).unwrap().labels.insert(Label::Muted);
        assert_eq!(taken(&mut mb), 41, "after an edit in the window");
        assert!(!mb.messages[&MessageId::new("m5")].labels.contains(&Label::Muted));

        // Classified again, the row gets its chip and loses it.
        let k = MessageKey { account: AccountId::new("me"), message: MessageId::new("m6") };
        let classed = |as_: Classification| {
            let mut t = hub.triage.lock().unwrap();
            let (m, mut meta) = (t.inbox.message(&k).unwrap().clone(), t.inbox.meta(&k).unwrap().clone());
            meta.classification = as_;
            t.inbox.insert_classified(m, meta);
        };
        for (as_, chip) in [(c(Stage::CriticalDetector, Some("DocuSign envelope to sign"), ""), Some("Contract")), (c(Stage::NotificationPack, None, ""), None)] {
            classed(as_);
            assert_eq!((taken(&mut mb), mb.tags.get(&"t6".into()).map(String::as_str)), (1, chip));
        }

        // What the window writes beside the mail goes too.
        hub.parts.lock().unwrap().insert(MessageId::new("m6"), crate::attachments::meta::Summary { files: 2, invite: true });
        assert_eq!((taken(&mut mb), mb.attachments.get(&MessageId::new("m6"))), (0, Some(&2)));
        mb.tags.insert("t8".into(), "Mine".into());
        assert_eq!((taken(&mut mb), mb.tags.len()), (41, 0), "a chip");
        mb.attachments.clear();
        assert_eq!((taken(&mut mb), mb.attachments.len()), (41, 1), "the paperclips");
        mb.invites.clear();
        assert_eq!((taken(&mut mb), mb.invites.len()), (41, 1), "the invites");
    }

    /// The window and the model share a message until one of them changes it.
    #[test]
    fn a_window_and_the_model_never_edit_each_others_mail() {
        use fini_core::account::{Account, Ownership, ProviderKind};
        use fini_core::ids::MessageId;
        use fini_core::{Label, LabelDelta, Message};
        use fini_triage::MessageKey;
        let a = AccountId::new("me");
        let hub = Hub::new(Triage::with_defaults());
        {
            let mut t = hub.triage.lock().unwrap();
            t.inbox.add_account(AccountInfo::new(Account::new(a.clone(), "me@fini.example", ProviderKind::Gmail, Ownership::Mine), "ME", "account.1"));
            for id in ["m1", "m2"] {
                t.ingest(fini_rules::MailItem::new(Message::fixture(id, "t1", "me")), 1_700_000_000_000);
            }
        }
        let key = |id: &str| MessageKey { account: a.clone(), message: MessageId::new(id) };
        let model = |id: &str| hub.triage.lock().unwrap().inbox.message(&key(id)).unwrap().clone();
        let at = |id: &str| hub.triage.lock().unwrap().inbox.message(&key(id)).unwrap() as *const Message;
        let mut mb = Mailbox::default();
        mirror(&hub, &mut mb);
        let (m1, m2) = (MessageId::new("m1"), MessageId::new("m2"));
        assert!(std::ptr::eq(&mb.messages[&m1], at("m1")) && std::ptr::eq(&mb.messages[&m2], at("m2")), "mirrored without a copy");

        // An edit in the window.
        let was = model("m1");
        mb.messages.get_mut(&m1).unwrap().labels.insert(Label::Starred);
        mb.messages.get_mut(&m1).unwrap().subject = "edited".into();
        assert_eq!(model("m1"), was, "the model's message is as it was");
        assert!(std::ptr::eq(&mb.messages[&m2], at("m2")), "only the edited message was copied");

        // An edit in the model.
        let was = mb.messages[&m2].clone();
        hub.triage.lock().unwrap().inbox.apply_delta(&a, &LabelDelta { message: m2.clone(), add: [Label::Starred].into(), remove: [Label::Unread].into() });
        assert_ne!(model("m2"), was);
        assert_eq!(mb.messages[&m2], was, "the window's message is as it was until the next mirror");
        hub.triage.lock().unwrap().inbox.message_mut(&key("m1")).unwrap().subject = "model".into();
        assert_eq!(mb.messages[&m1].subject, "edited");
        mirror(&hub, &mut mb);
        assert_eq!((&mb.messages[&m1], &mb.messages[&m2]), (&model("m1"), &model("m2")));
    }
}
