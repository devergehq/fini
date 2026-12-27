//! Fini state storage per account: REQ-TRI-47 (and the label side of
//! REQ-TRI-14).

mod common;
use common::*;
use fini_core::{Label, MailClass, StateStorage, TriageAction};
use fini_rules::SenderKey;
use fini_triage::*;

fn class_labels(g: &Gmail, a: &str, id: &str) -> Vec<Label> {
    g.get(a, id).into_iter().filter(|l| matches!(l, Label::Class(_))).collect()
}

#[test]
fn tri_14_exactly_one_class_label_on_the_provider_and_none_for_local_only() {
    let mut t = triage();
    let mut g = Gmail::default();
    // A message that arrives carrying a stale class label from another device.
    deliver(&mut t, &mut g, notification(DEVERGE, "d", NOW).label(Label::Class(MailClass::Marketing)), NOW);
    deliver(&mut t, &mut g, important(PERSONAL, "p", NOW), NOW);
    deliver(&mut t, &mut g, important(CLIENT, "c", NOW), NOW);
    drain(&mut t, &mut g, NOW);
    assert_eq!(class_labels(&g, DEVERGE, "d-m"), vec![Label::Class(MailClass::Notification)]);
    assert_eq!(class_labels(&g, PERSONAL, "p-m"), vec![Label::Class(MailClass::Important)]);
    t.reclassify(&key(DEVERGE, "d"), MailClass::Critical, false, NOW);
    drain(&mut t, &mut g, NOW);
    assert_eq!(class_labels(&g, DEVERGE, "d-m"), vec![Label::Class(MailClass::Critical)]);
    // Local only: the class lives in Fini, not on the provider.
    assert!(class_labels(&g, CLIENT, "c-m").is_empty());
    assert_eq!(t.inbox.thread_class(&key(CLIENT, "c")), Some(MailClass::Important));
    assert!(g.labels_list(CLIENT).iter().all(|l| !fini_core::label::is_fini_name(l)));
}

#[test]
fn tri_47_local_only_account_gets_no_fini_labels_or_state_and_survives_restart() {
    let mut t = triage();
    let mut g = Gmail::default();
    let client = t.inbox.account(&CLIENT.into()).unwrap();
    assert_eq!(client.account.state_storage, StateStorage::LocalOnly, "client Workspace defaults to Local only");
    assert!(client.local_only());
    assert_eq!(t.inbox.account(&PERSONAL.into()).unwrap().account.state_storage, StateStorage::OnAccount);

    t.inbox.account_mut(&CLIENT.into()).unwrap().account.screener_on = true;
    deliver(&mut t, &mut g, important(CLIENT, "cls", NOW - 4 * MIN), NOW); // classified
    deliver(&mut t, &mut g, msg(CLIENT, "scr", "scr-m", "new@stranger.example", "Hi", NOW - 3 * MIN), NOW); // screened
    deliver(&mut t, &mut g, important(CLIENT, "snz", NOW - 2 * MIN), NOW);
    deliver(&mut t, &mut g, important(CLIENT, "mut", NOW - MIN), NOW);
    deliver(&mut t, &mut g, msg(CLIENT, "out", "out-m", "spam@stranger2.example", "Buy", NOW), NOW);
    t.snooze(&key(CLIENT, "snz"), SnoozePreset::Custom(NOW + DAY), NOW);
    t.act(TriageAction::Mute, &[key(CLIENT, "mut")], NOW);
    t.screen_out(&CLIENT.into(), &SenderKey::Address("spam@stranger2.example".into()), NOW);
    t.reclassify(&key(CLIENT, "cls"), MailClass::Critical, false, NOW);
    drain(&mut t, &mut g, NOW);

    assert!(g.labels_list(CLIENT).iter().all(|l| !fini_core::label::is_fini_name(l)), "{:?}", g.labels_list(CLIENT));
    assert!(t.state_record(&CLIENT.into()).is_none(), "no fini/state message for a Local-only account");
    assert!(t.state_record(&PERSONAL.into()).is_some());
    // The user's own triage still reaches the provider.
    assert!(!g.has(CLIENT, "snz-m", &Label::Inbox));
    assert!(!g.has(CLIENT, "mut-m", &Label::Inbox));
    assert!(!g.has(CLIENT, "out-m", &Label::Inbox));
    assert!(g.has(CLIENT, "scr-m", &Label::Inbox));

    // Restart: a new process restores the state file, then hydrates the
    // cached mail as the provider has it.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("triage.json");
    t.save(&path).unwrap();
    let mut r = triage();
    r.inbox.account_mut(&CLIENT.into()).unwrap().account.screener_on = true;
    r.load(&path).unwrap();
    for (th, id, from) in [
        ("cls", "cls-m", "notifications@github.com"),
        ("scr", "scr-m", "new@stranger.example"),
        ("snz", "snz-m", "notifications@github.com"),
        ("mut", "mut-m", "notifications@github.com"),
        ("out", "out-m", "spam@stranger2.example"),
    ] {
        let mut it = msg(CLIENT, th, id, from, "x", NOW);
        if from == "notifications@github.com" {
            it = it.h("X-GitHub-Reason", "review_requested").dkim("github.com");
        }
        it.message.labels = g.get(CLIENT, id);
        r.hydrate(it);
    }
    assert_eq!(r.inbox.thread_class(&key(CLIENT, "cls")), Some(MailClass::Critical), "thread override restored");
    assert!(r.inbox.view_threads(&View::Screener, &AccountFilter::All).contains(&key(CLIENT, "scr")));
    assert!(r.inbox.view_threads(&View::Snoozed, &AccountFilter::All).contains(&key(CLIENT, "snz")));
    assert_eq!(r.snoozes.get(&key(CLIENT, "snz")), Some(NOW + DAY));
    assert!(r.inbox.view_threads(&View::Muted, &AccountFilter::All).contains(&key(CLIENT, "mut")));
    assert!(r.inbox.view_threads(&View::ScreenedOut, &AccountFilter::All).contains(&key(CLIENT, "out")));
    // and future mail from the screened-out sender is still kept out
    let later = msg(CLIENT, "out2", "out2-m", "spam@stranger2.example", "Again", NOW + MIN);
    g.deliver(&later.message);
    r.ingest(later, NOW + MIN);
    assert!(r.inbox.view_threads(&View::ScreenedOut, &AccountFilter::All).contains(&key(CLIENT, "out2")));
}

#[test]
fn remove_account_drops_its_threads_and_keeps_the_others() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(DEVERGE, "d", NOW), NOW);
    deliver(&mut t, &mut g, important(PERSONAL, "p", NOW), NOW);
    assert!(t.inbox.thread_class(&key(DEVERGE, "d")).is_some());
    let gone = t.remove_account(&fini_core::AccountId::new(DEVERGE)).expect("was there");
    assert_eq!(gone.account.id.as_str(), DEVERGE);
    assert!(t.inbox.account(&fini_core::AccountId::new(DEVERGE)).is_none());
    assert_eq!(t.inbox.thread_class(&key(DEVERGE, "d")), None, "its threads are gone");
    assert_eq!(t.inbox.thread_class(&key(PERSONAL, "p")), Some(MailClass::Important), "others stay");
    assert!(t.inbox.thread_keys().all(|k| k.account.as_str() != DEVERGE));
}

/// Saving while mail is still loading keeps restored state whose mail has not
/// loaded yet (D187), and an undo of a restored class is not undone by it.
#[test]
fn tri_47_saving_before_the_mail_has_loaded_loses_nothing() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(CLIENT, "one", NOW - MIN), NOW);
    deliver(&mut t, &mut g, important(CLIENT, "two", NOW), NOW);
    t.reclassify(&key(CLIENT, "one"), MailClass::Critical, false, NOW);
    t.reclassify(&key(CLIENT, "two"), MailClass::Marketing, true, NOW);
    t.snooze(&key(CLIENT, "two"), SnoozePreset::Custom(NOW + DAY), NOW);
    let ids: Vec<fini_core::MessageId> = t.take_unsaved()[&CLIENT.into()].labels.iter().cloned().collect();
    let save = |t: &Triage| {
        let mut s = t.snapshot_account(&CLIENT.into());
        s.overrides.sort_by(|a, b| a.thread.cmp(&b.thread));
        (s, ids.iter().map(|m| (m.clone(), t.labels_to_save(&CLIENT.into(), m))).collect::<Vec<_>>())
    };
    let saved = save(&t);
    assert_eq!((saved.0.overrides.len(), saved.0.memory.len(), saved.0.snoozes.due.len()), (2, 1, 1));
    assert!(saved.1.len() == 2 && saved.1.iter().all(|(_, l)| !l.is_empty()), "{:?}", saved.1);

    let mut r = triage();
    r.restore_account(&CLIENT.into(), saved.0.clone());
    r.restore_labels(&CLIENT.into(), saved.1.clone());
    assert_eq!(save(&r), saved, "nothing loaded");
    let mut it = important(CLIENT, "one", NOW - MIN);
    it.message.labels = g.get(CLIENT, "one-m");
    r.hydrate(it);
    assert_eq!(save(&r), saved, "one of two loaded");
    assert_eq!(r.snapshot_account(&PERSONAL.into()).memory, vec![], "another account's state holds none of it");
}

/// Done, Star and Mute on an ordinary account are Gmail's to hold: they leave
/// nothing to save, so the key press writes nothing (D187).
#[test]
fn tri_47_actions_gmail_holds_leave_nothing_to_save() {
    let mut t = triage();
    let mut g = Gmail::default();
    for (i, id) in ["a", "b", "c"].into_iter().enumerate() {
        deliver(&mut t, &mut g, important(PERSONAL, id, NOW - i as i64), NOW);
    }
    t.take_unsaved();
    t.act(TriageAction::Done, &[key(PERSONAL, "a")], NOW);
    t.act(TriageAction::ToggleStar, &[key(PERSONAL, "b")], NOW);
    t.act(TriageAction::Mute, &[key(PERSONAL, "c")], NOW);
    assert!(t.take_unsaved().is_empty());
    t.reclassify(&key(PERSONAL, "b"), MailClass::Critical, false, NOW);
    assert!(t.take_unsaved()[&PERSONAL.into()].decisions, "a class the user gave is ours to save");
}

/// The window takes a new copy of the mail only when `mail_rev` changes: it
/// must change with every way to write to it, and not with reading, nor with
/// the time sync notes on an account at each poll.
#[test]
fn mail_rev_changes_with_every_write_to_the_mail() {
    use fini_core::{Account, AccountId, Label, LabelDelta, Message, Ownership, ProviderKind};
    use fini_triage::{AccountInfo, MessageKey, ThreadKey, Triage};
    let id = AccountId::new("a");
    let info = || AccountInfo::new(Account::new(AccountId::new("a"), "a@fini.example", ProviderKind::Gmail, Ownership::Mine), "A", "account.1");
    let k = MessageKey { account: id.clone(), message: fini_core::ids::MessageId::new("m") };
    let th = ThreadKey { account: id.clone(), thread: fini_core::ids::ThreadId::new("t") };
    let mut t = Triage::with_defaults();
    let mut step = |what: &str, changes: bool, f: &mut dyn FnMut(&mut Triage)| {
        let rev = t.inbox.mail_rev();
        f(&mut t);
        assert_eq!(t.inbox.mail_rev() != rev, changes, "{what}");
    };
    step("an account added", true, &mut |t| t.inbox.add_account(info()));
    step("a message", true, &mut |t| {
        let mut other = Triage::with_defaults();
        other.inbox.add_account(info());
        other.ingest(fini_rules::MailItem::new(Message::fixture("m", "t", "a")), 0);
        let (m, meta) = (other.inbox.message(&k).unwrap().clone(), other.inbox.meta(&k).unwrap().clone());
        t.inbox.insert_classified(m, meta);
    });
    step("its fields", true, &mut |t| t.inbox.message_mut(&k).unwrap().subject = "New".into());
    step("its marks", true, &mut |t| t.inbox.markers_mut(&k).unwrap().clear());
    step("its thread", true, &mut |t| t.inbox.thread_mut(&th).unwrap().class_override = None);
    step("its labels", true, &mut |t| t.inbox.apply_delta(&id, &LabelDelta { message: k.message.clone(), add: [Label::Starred].into(), remove: Default::default() }));
    step("the last sync", false, &mut |t| t.inbox.account_mut(&id).unwrap().last_sync_ms = Some(1));
    step("reading", false, &mut |t| assert!(t.inbox.message(&k).is_some() && t.inbox.thread(&th).is_some()));
    step("a message deleted", true, &mut |t| assert!(t.inbox.remove_message(&k).is_some()));
    step("one that is not there deleted", false, &mut |t| assert!(t.inbox.remove_message(&k).is_none()));
    step("an account removed", true, &mut |t| assert!(t.inbox.remove_account(&id).is_some()));
}

/// Who the user writes to is read again only when `sent_rev` changes: with
/// every write to a sent message, and with nothing done to other mail.
#[test]
fn sent_rev_changes_with_the_sent_mail_alone() {
    use fini_core::{Account, AccountId, Label, LabelDelta, Message, Ownership, ProviderKind};
    use fini_triage::{AccountInfo, MessageKey, Triage};
    let id = AccountId::new("a");
    let key = |m: &str| MessageKey { account: AccountId::new("a"), message: fini_core::ids::MessageId::new(m) };
    let msg = |m: &str, l: &[Label]| {
        let mut x = Message::fixture(m, m, "a");
        x.labels = l.iter().cloned().collect();
        fini_rules::MailItem::new(x)
    };
    let delta = |m: &str, add: &[Label], remove: &[Label]| LabelDelta { message: key(m).message, add: add.iter().cloned().collect(), remove: remove.iter().cloned().collect() };
    let mut t = Triage::with_defaults();
    t.add_account(AccountInfo::new(Account::new(AccountId::new("a"), "a@fini.example", ProviderKind::Gmail, Ownership::Mine), "A", "account.1"));
    let mut step = |what: &str, changes: bool, f: &mut dyn FnMut(&mut Triage)| {
        let rev = t.inbox.sent_rev();
        f(&mut t);
        assert_eq!(t.inbox.sent_rev() != rev, changes, "{what}");
    };
    step("mail received", false, &mut |t| drop(t.ingest(msg("in", &[Label::Inbox, Label::Unread]), 0)));
    step("mail sent", true, &mut |t| drop(t.ingest(msg("out", &[Label::Sent]), 0)));
    step("received mail read", false, &mut |t| t.inbox.apply_delta(&id, &delta("in", &[], &[Label::Unread])));
    step("received mail done", false, &mut |t| t.inbox.apply_delta(&id, &delta("in", &[], &[Label::Inbox])));
    step("sent mail starred", false, &mut |t| t.inbox.apply_delta(&id, &delta("out", &[Label::Starred], &[])));
    step("no longer sent", true, &mut |t| t.inbox.apply_delta(&id, &delta("out", &[], &[Label::Sent])));
    step("sent", true, &mut |t| t.inbox.apply_delta(&id, &delta("out", &[Label::Sent], &[])));
    step("read again without Sent", true, &mut |t| drop(t.ingest(msg("out", &[Label::Inbox]), 0)));
    step("a message's fields", true, &mut |t| t.inbox.message_mut(&key("out")).unwrap().to.clear());
    step("received mail deleted", false, &mut |t| assert!(t.inbox.remove_message(&key("in")).is_some()));
    step("more mail sent", true, &mut |t| drop(t.ingest(msg("out2", &[Label::Sent]), 0)));
    step("sent mail deleted", true, &mut |t| assert!(t.inbox.remove_message(&key("out2")).is_some()));
    step("an account removed", true, &mut |t| assert!(t.inbox.remove_account(&id).is_some()));
}

/// A window takes only the threads named here, so every way to write to the
/// mail must name its thread, or say that it can't.
#[test]
fn every_write_to_the_mail_names_its_thread() {
    use fini_core::ids::MessageId;
    use fini_core::{Account, AccountId, Label, LabelDelta, Message, Ownership, ProviderKind};
    use fini_triage::{AccountInfo, MessageKey, ThreadKey, Triage};
    let info = |a: &str| AccountInfo::new(Account::new(AccountId::new(a), format!("{a}@fini.example"), ProviderKind::Gmail, Ownership::Mine), a, "account.1");
    let key = |m: &str| MessageKey { account: AccountId::new("a"), message: MessageId::new(m) };
    let th = |t: &str| ThreadKey::new("a", t);
    let mail = |t: &mut Triage, a: &str, m: &str, thread: &str| {
        t.ingest(fini_rules::MailItem::new(Message::fixture(m, thread, a)), 0);
    };
    let star = |m: &str| LabelDelta { message: MessageId::new(m), add: [Label::Starred].into(), remove: Default::default() };
    let mut t = Triage::with_defaults();
    let start = t.inbox.mail_rev();
    t.inbox.add_account(info("a"));
    assert_eq!(t.inbox.changed_since(start), None, "an account added");
    let first = t.inbox.mail_rev();
    assert_eq!(t.inbox.changed_since(first), Some([].into()), "nothing yet");
    let step = |t: &mut Triage, what: &str, named: Option<&[&str]>, f: &mut dyn FnMut(&mut Triage)| {
        let rev = t.inbox.mail_rev();
        f(t);
        assert_eq!(t.inbox.changed_since(rev), named.map(|n| n.iter().map(|x| th(x)).collect()), "{what}");
    };
    step(&mut t, "a message", Some(&["t"]), &mut |t| mail(t, "a", "m", "t"));
    step(&mut t, "another", Some(&["u"]), &mut |t| mail(t, "a", "n", "u"));
    step(&mut t, "its marks", Some(&["t"]), &mut |t| t.inbox.markers_mut(&key("m")).unwrap().clear());
    step(&mut t, "its thread", Some(&["t"]), &mut |t| t.inbox.thread_mut(&th("t")).unwrap().class_override = None);
    step(&mut t, "its labels", Some(&["t"]), &mut |t| t.inbox.apply_delta(&"a".into(), &star("m")));
    step(&mut t, "its saved labels", Some(&["t"]), &mut |t| t.restore_labels(&"a".into(), vec![(MessageId::new("m"), vec!["Fini/Muted".into()])]));
    step(&mut t, "two of them", Some(&["t", "u"]), &mut |t| {
        t.inbox.apply_delta(&"a".into(), &star("n"));
        t.inbox.apply_delta(&"a".into(), &star("m"));
    });
    assert_eq!(t.inbox.changed_since(first), Some([th("t"), th("u")].into()), "a window that is further behind");

    // A message that changes threads stays in the old one too.
    step(&mut t, "a message in another thread", None, &mut |t| mail(t, "a", "n", "t"));
    step(&mut t, "and its labels after that", None, &mut |t| t.inbox.apply_delta(&"a".into(), &star("n")));
    step(&mut t, "the others", Some(&["t"]), &mut |t| t.inbox.apply_delta(&"a".into(), &star("m")));
    // Handed out whole, so its thread can be another.
    step(&mut t, "the whole message", None, &mut |t| t.inbox.message_mut(&key("m")).unwrap().thread_id = "v".into());
    step(&mut t, "and its labels after that", None, &mut |t| t.inbox.apply_delta(&"a".into(), &star("m")));

    // Ids another account uses too, in `accounts` or not.
    mail(&mut t, "a", "own", "w");
    assert!(!t.inbox.id_in_two_accounts(&th("w")));
    mail(&mut t, "b", "x", "w");
    assert!(t.inbox.id_in_two_accounts(&th("w")), "the thread's");
    mail(&mut t, "a", "shared", "y");
    mail(&mut t, "b", "shared", "z");
    assert!(t.inbox.id_in_two_accounts(&th("y")), "a message's");
    let rev = t.inbox.mail_rev();
    t.inbox.remove_account(&"b".into());
    assert_eq!(t.inbox.changed_since(rev), None, "an account removed");
    assert!(!t.inbox.id_in_two_accounts(&th("w")));

    // Too far behind.
    let rev = t.inbox.mail_rev();
    for _ in 0..256 {
        t.inbox.markers_mut(&key("own"));
    }
    assert_eq!(t.inbox.changed_since(rev), Some([th("w")].into()));
    t.inbox.markers_mut(&key("own"));
    assert_eq!(t.inbox.changed_since(rev), None);
    // Another model, as after a restore.
    assert_eq!(Triage::with_defaults().inbox.changed_since(rev), None);
}

/// A deleted message leaves every conversation that names it, also the one it
/// was in before the provider moved it, and so does what was known about it.
#[test]
fn a_deleted_message_leaves_every_conversation_that_names_it() {
    use fini_triage::{MessageKey, ThreadKey};
    let mut t = Triage::with_defaults();
    let account = fini_core::AccountId::new("a");
    let put = |t: &mut Triage, id: &str, thread: &str| {
        t.ingest(fini_rules::MailItem::new(fini_core::Message::fixture(id, thread, "a")), 0);
    };
    put(&mut t, "m1", "old");
    put(&mut t, "m2", "old");
    put(&mut t, "m1", "new");
    let (k, new, old) = (MessageKey { account: account.clone(), message: "m1".into() }, ThreadKey { account: account.clone(), thread: "new".into() }, ThreadKey { account, thread: "old".into() });
    assert_eq!(t.inbox.remove_message(&k), Some(new.clone()));
    assert!(t.inbox.message(&k).is_none() && t.inbox.meta(&k).is_none());
    assert!(t.inbox.thread(&new).is_none(), "its last message");
    assert_eq!(t.inbox.thread(&old).unwrap().messages, vec!["m2".into()]);
    assert_eq!(t.inbox.remove_message(&k), None, "a second time changes nothing");
}
