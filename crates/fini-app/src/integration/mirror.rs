//! Mirror the triage model into the shell's `Mailbox`, which every shell
//! view (reader, menus, palette, sidebar, footer) reads. The shell's list
//! fixture is replaced by this: after a mirror, `Mailbox::rows` lists the
//! synced, classified threads (REQ-USR-01, REQ-USR-02).

use super::engine::Hub;
use crate::state::mailbox::{AccountEntry, Health, Mailbox};
use fini_core::mail::Thread;
use fini_sync::SyncState;
use fini_triage::Triage;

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
        SyncState::Offline => Health::Paused,
    }
}

/// Rebuild the mailbox's accounts, threads and messages from the hub.
pub fn mirror(hub: &Hub, mb: &mut Mailbox) {
    // Read before the model: a change made meanwhile bumps it past this.
    mb.generation = Some(hub.generation());
    let t = hub.triage.lock().unwrap();
    let status = hub.status.lock().unwrap().clone();
    for id in hub.removed.lock().unwrap().iter() {
        mb.accounts.retain(|a| a.id() != id);
        let _ = mb.registry.remove(id);
    }
    mirror_triage(&t, mb);
    mirror_parts(&hub.parts.lock().unwrap(), mb);
    mb.notices = t.banners.clone();
    order_accounts(&hub.account_order.lock().unwrap(), mb);
    for a in &mut mb.accounts {
        if let Some(s) = status.get(a.id()) {
            a.health = shell_health(&s.state);
            // A first sync's progress line: "Deverge: syncing 1,240 of 8,000"
            // (10 "First sync", REQ-PRV-42).
            if let (Some((done, total)), SyncState::Ok | SyncState::Syncing) = (s.first_sync, &s.state) {
                a.health = crate::state::mailbox::Health::FirstSync { done, total };
            }
        }
    }
    mb.online = !mb.offline_by_choice && (status.is_empty() || status.values().any(|s| s.state != SyncState::Offline));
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
        e.mark_drafts(mb);
    }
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
    mb.reindex();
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
    for info in t.inbox.accounts.values() {
        let id = &info.account.id;
        if mb.registry.get(id).is_none() {
            mb.registry.add(id.clone(), info.account.provider, info.account.email.clone(), info.short_name.clone());
        }
        let last_sync = info.last_sync_ms.map(|_| "now".to_string());
        match mb.account_mut(id) {
            Some(e) => {
                e.account = info.account.clone();
                e.short_label = info.short_name.clone();
                if last_sync.is_some() {
                    e.last_sync = last_sync;
                }
                e.health = match info.health {
                    fini_triage::AccountHealth::AuthNeeded => Health::AuthExpired,
                    _ => e.health.clone(),
                };
            }
            None => mb.accounts.push(AccountEntry {
                account: info.account.clone(),
                short_label: info.short_name.clone(),
                color: 0,
                health: Health::Ok,
                last_sync,
                labels: vec![],
                trash: 0,
                spam: 0,
            }),
        }
    }
    // Both go through all the mail, and most changes (a Done, say) leave them as they are.
    let senders = Some(t.senders_rev());
    if mb.senders_rev != senders {
        mb.allowed = t.allowed_senders(&fini_triage::AccountFilter::All);
        mb.screener_waiting =
            t.inbox.accounts.keys().map(|a| (a.clone(), t.inbox.screener_senders(&fini_triage::AccountFilter::one(a.clone())))).collect();
        mb.senders_rev = senders;
    }
    mb.threads.clear();
    mb.messages.clear();
    mb.possibly_critical.clear();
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
        }
        if t.inbox.possibly_critical(k) {
            mb.possibly_critical.insert(k.thread.clone());
        }
        // The newest message a detector or pack named gives the row its chip.
        let mut metas = t.inbox.meta_for_thread(k);
        metas.sort_by_key(|(m, _)| std::cmp::Reverse(m.date_ms));
        if let Some(tag) = metas.iter().find_map(|(_, meta)| row_tag(&meta.classification)) {
            mb.tags.insert(k.thread.clone(), tag.to_string());
        }
    }
    // The shell keeps no undo of its own while triage owns the loop.
    mb.redo.clear();
    mb.reindex();
}

#[cfg(test)]
mod tests {
    use super::row_tag;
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
    }
}
