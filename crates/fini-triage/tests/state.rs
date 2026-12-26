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
