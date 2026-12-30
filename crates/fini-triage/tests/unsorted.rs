//! A message Fini cannot sort goes on as its row: seen, marked, and with no class
//! that Fini does not know (D220).

mod common;
use common::*;
use fini_core::{AccountId, Label, LabelDelta, MailClass, MessageId, TriageAction};
use fini_rules::keywords::MatchedIn;
use fini_rules::{MailItem, SenderKey};
use fini_triage::*;

const FAULT: &str = "fini-test-fault:sort;";

/// Mail whose sorting stops, from `from`.
fn odd(account: &str, th: &str, from: &str) -> MailItem {
    msg(account, th, &format!("{th}-m"), from, "Hello", NOW).body(FAULT)
}
fn row_only(it: &MailItem) -> MailItem {
    MailItem::unreadable(it.message.clone())
}
fn mk(account: &str, th: &str) -> MessageKey {
    MessageKey { account: account.into(), message: format!("{th}-m").as_str().into() }
}
fn labels(t: &Triage, account: &str, th: &str) -> Vec<String> {
    let l = &t.inbox.message(&mk(account, th)).unwrap().labels;
    l.iter().map(Label::name).filter(|n| fini_core::label::is_fini_name(n)).collect()
}
fn marked(t: &Triage, account: &str, th: &str) -> bool {
    let hits = &t.inbox.meta(&mk(account, th)).unwrap().possibly_critical;
    hits.iter().any(|h| h.matched_in == MatchedIn::NotRead)
}
fn listed(t: &Triage, v: View, account: &str, th: &str) -> bool {
    t.inbox.view_threads(&v, &AccountFilter::All).contains(&key(account, th))
}

/// Whether the source could not be taken apart or the rules stopped on it.
#[test]
fn tri_50_mail_that_cannot_be_sorted_is_in_important_and_has_no_class() {
    for as_row in [false, true] {
        let (mut t, mut g) = (triage(), Gmail::default());
        let it = odd(DEVERGE, "odd", "a@b.example");
        let it = if as_row { row_only(&it) } else { it };
        let out = deliver(&mut t, &mut g, it, NOW);
        assert_eq!((out.class, out.screened), (MailClass::Important, false));
        assert!(out.notification.is_some(), "it is announced as Important mail");
        assert!(listed(&t, View::Important, DEVERGE, "odd") && !listed(&t, View::OtherNotifications, DEVERGE, "odd"));
        assert!(marked(&t, DEVERGE, "odd") && listed(&t, View::PossiblyCritical, DEVERGE, "odd"));
        assert_eq!(t.inbox.sidebar_counts(&AccountFilter::All).view(&View::Important), 1);
        assert!(labels(&t, DEVERGE, "odd").is_empty());
        assert!(t.queue.is_idle(), "nothing is sent for it");
        assert_eq!(t.take_stopped().len(), usize::from(!as_row));
    }
}

/// Mail without a class that Fini never tried to sort, or whose labels were deleted in
/// Gmail, stays where it was.
#[test]
fn tri_43_mail_that_only_lost_its_class_keeps_its_lane() {
    let mut t = triage();
    t.ingest(important(DEVERGE, "a", NOW), NOW);
    let remove = [Label::Class(MailClass::Important)].into();
    t.inbox.apply_delta(&DEVERGE.into(), &LabelDelta { message: "a-m".into(), add: [].into(), remove });
    assert_eq!(t.inbox.thread_class(&key(DEVERGE, "a")), Some(MailClass::Notification));
}

/// The address is in the row, so what the user decided about it holds.
#[test]
fn tri_50_the_screener_and_a_block_hold_for_mail_that_cannot_be_sorted() {
    let (mut t, mut g) = (triage(), Gmail::default());
    let out = deliver(&mut t, &mut g, odd(PERSONAL, "new", "who@strangers.example"), NOW);
    assert!(out.screened && out.quiet);
    assert!(listed(&t, View::Screener, PERSONAL, "new") && !listed(&t, View::Important, PERSONAL, "new"));
    assert!(marked(&t, PERSONAL, "new"));
    assert_eq!(t.inbox.sidebar_counts(&AccountFilter::All).screener_possibly_critical, 1);

    t.screen_out(&PERSONAL.into(), &SenderKey::Address("spam@x.example".into()), NOW);
    let out = deliver(&mut t, &mut g, odd(PERSONAL, "out", "spam@x.example"), NOW);
    assert!(out.quiet && out.notification.is_none());
    assert!(listed(&t, View::ScreenedOut, PERSONAL, "out") && !marked(&t, PERSONAL, "out"));

    t.screener.account_mut(&PERSONAL.into()).screened_in.insert(SenderKey::Address("friend@x.example".into()));
    deliver(&mut t, &mut g, odd(PERSONAL, "friend", "friend@x.example"), NOW);
    assert!(listed(&t, View::Important, PERSONAL, "friend"));

    drain(&mut t, &mut g, NOW);
    let fini = |id: &str| g.get(PERSONAL, id).iter().map(Label::name).filter(|n| fini_core::label::is_fini_name(n)).collect::<Vec<_>>();
    assert_eq!(fini("new-m"), ["Fini/Screener"]);
    assert_eq!(fini("out-m"), ["Fini/Screened Out"]);
    assert!(!g.has(PERSONAL, "out-m", &Label::Inbox) && fini("friend-m").is_empty());
}

/// A choice the user made for the thread wins over all this.
#[test]
fn tri_43_a_class_the_user_chose_holds_for_mail_that_cannot_be_sorted() {
    let mut t = triage();
    t.ingest(important(DEVERGE, "a", NOW - MIN), NOW);
    t.reclassify(&key(DEVERGE, "a"), MailClass::Marketing, false, NOW);
    t.ingest(msg(DEVERGE, "a", "a2-m", "x@y.example", "Re", NOW).body(FAULT), NOW);
    assert_eq!(t.inbox.thread_class(&key(DEVERGE, "a")), Some(MailClass::Marketing));
    let meta = t.inbox.meta(&MessageKey { account: DEVERGE.into(), message: "a2-m".into() }).unwrap();
    assert!(meta.possibly_critical.is_empty());
}

/// The next load that can read it gives it its class, with no banner, and sends it.
#[test]
fn tri_50_the_next_load_sorts_it() {
    let (mut t, mut g) = (triage(), Gmail::default());
    let whole = notification(DEVERGE, "late", NOW);
    deliver(&mut t, &mut g, row_only(&whole), NOW);
    drain(&mut t, &mut g, NOW);
    let mut r = triage();
    r.connect_account(&DEVERGE.into(), &[], vec![whole.clone()], &[], NOW);
    assert!(listed(&r, View::OtherNotifications, DEVERGE, "late") && !listed(&r, View::Important, DEVERGE, "late"));
    assert!(!marked(&r, DEVERGE, "late") && !r.inbox.unsorted(&DEVERGE.into(), &"late-m".into()));
    drain(&mut r, &mut g, NOW);
    assert!(g.has(DEVERGE, "late-m", &Label::Class(MailClass::Notification)));

    // The same in this session, when its source comes late.
    assert!(t.sort_again(whole.clone(), NOW));
    assert!(listed(&t, View::OtherNotifications, DEVERGE, "late"));
    assert!(!t.sort_again(whole, NOW), "it is sorted: once");
}

/// Mail that waits in the Screener unsorted stays there once it is sorted, but for what
/// the Screener would not have held: stages 1 to 5, and Critical.
#[test]
fn tri_16_mail_sorted_later_stays_in_the_screener_unless_it_is_recognised() {
    let plain = msg(PERSONAL, "plain", "plain-m", "who@strangers.example", "Hello", NOW);
    let alert = critical(PERSONAL, "alert", NOW);
    let pack = notification(PERSONAL, "pack", NOW);
    for (it, stays) in [(plain, true), (alert, false), (pack, false)] {
        let th = it.message.thread_id.clone();
        let (mut t, mut g) = (triage(), Gmail::default());
        deliver(&mut t, &mut g, row_only(&it), NOW);
        assert!(listed(&t, View::Screener, PERSONAL, th.as_str()));
        drain(&mut t, &mut g, NOW);
        let mut later = it.clone();
        later.message.labels = g.get(PERSONAL, it.message.id.as_str());
        let mut r = triage();
        r.connect_account(&PERSONAL.into(), &[], vec![later], &[], NOW);
        assert_eq!(listed(&r, View::Screener, PERSONAL, th.as_str()), stays, "{th:?}");
        drain(&mut r, &mut g, NOW);
        assert_eq!(g.has(PERSONAL, it.message.id.as_str(), &Label::Screener), stays, "{th:?}");
    }
}

/// Mail listed without a sender: once it is known, the address decides.
#[test]
fn tri_19_a_block_holds_as_soon_as_the_sender_is_known() {
    let (mut t, mut g) = (triage(), Gmail::default());
    t.screen_out(&DEVERGE.into(), &SenderKey::Address("spam@x.example".into()), NOW);
    let whole = msg(DEVERGE, "a", "a-m", "spam@x.example", "Hello", NOW);
    let mut bare = row_only(&whole);
    bare.message.from.email = String::new();
    deliver(&mut t, &mut g, bare, NOW);
    assert!(listed(&t, View::Important, DEVERGE, "a"));
    // Also when only the sender could be read.
    t.sort_again(row_only(&whole), NOW);
    assert!(listed(&t, View::ScreenedOut, DEVERGE, "a") && !listed(&t, View::Important, DEVERGE, "a"));
    drain(&mut t, &mut g, NOW);
    assert!(!g.has(DEVERGE, "a-m", &Label::Inbox) && g.has(DEVERGE, "a-m", &Label::ScreenedOut));
}

/// Labels that only this Mac has survive a load that cannot sort their mail, and the
/// load after that.
#[test]
fn tri_47_saved_labels_survive_mail_that_cannot_be_sorted() {
    let account: AccountId = CLIENT.into();
    let mut t = triage();
    t.ingest(important(CLIENT, "a", NOW), NOW);
    t.act(TriageAction::Mute, &[key(CLIENT, "a")], NOW);
    let id: MessageId = "a-m".into();
    let saved = t.labels_to_save(&account, &id);
    assert_eq!(saved.len(), 2, "{saved:?}");
    let mut it = important(CLIENT, "a", NOW);
    it.message.labels = [Label::Unread].into();
    let load = |it: MailItem, saved: &[String]| {
        let mut r = triage();
        r.restore_labels(&account, vec![(id.clone(), saved.to_vec())]);
        assert!(r.has_saved_class(&account, &id));
        r.hydrate(it);
        (r.labels_to_save(&account, &id), r.inbox.unsorted(&account, &id))
    };
    assert_eq!(load(it.clone().body(FAULT), &saved), (saved.clone(), true));
    assert_eq!(load(row_only(&it), &saved), (saved.clone(), true));
    assert_eq!(load(it, &saved), (saved.clone(), false));
}

/// A Local-only account's mark that mail waits in the Screener is kept without a class,
/// and the class joins it when the mail can be sorted.
#[test]
fn tri_47_a_saved_mark_without_a_class_is_put_on_first() {
    let account: AccountId = CLIENT.into();
    let id: MessageId = "a-m".into();
    let mut t = triage();
    t.inbox.account_mut(&account).unwrap().account.screener_on = true;
    let whole = msg(CLIENT, "a", "a-m", "who@strangers.example", "Hello", NOW);
    t.ingest(row_only(&whole), NOW);
    assert!(t.take_unsaved()[&account].labels.contains(&id));
    let saved = t.labels_to_save(&account, &id);
    assert_eq!(saved, ["Fini/Screener"]);
    for it in [row_only(&whole), whole] {
        let sorted = !it.unreadable;
        let mut r = triage();
        r.inbox.account_mut(&account).unwrap().account.screener_on = true;
        r.restore_labels(&account, vec![(id.clone(), saved.clone())]);
        assert!(!r.has_saved_class(&account, &id));
        r.connect_account(&account, &[], vec![it], &[], NOW);
        assert!(listed(&r, View::Screener, CLIENT, "a"));
        assert_eq!(r.labels_to_save(&account, &id).len(), 1 + usize::from(sorted));
    }
}

/// Mail that stops the rules in a load costs the mail after it nothing.
#[test]
fn tri_17_the_mail_after_it_in_a_load_is_sorted() {
    let mut t = triage();
    let load = vec![important(DEVERGE, "a", NOW), odd(DEVERGE, "odd", "a@b.example"), odd(DEVERGE, "odd2", "a@b.example"), marketing(DEVERGE, "z", NOW)];
    t.connect_account(&DEVERGE.into(), &[], load, &[], NOW);
    assert_eq!(t.inbox.message_count(), 4);
    assert_eq!(t.inbox.thread_class(&key(DEVERGE, "z")), Some(MailClass::Marketing));
    let places = t.take_stopped();
    assert!(places.len() == 2 && places.iter().all(|p| p.contains("fault.rs:")), "{places:?}");
}

/// A late source the rules stop on leaves the class the mail has.
#[test]
fn prv_42_a_late_source_that_cannot_be_sorted_changes_nothing() {
    let mut t = triage();
    let it = odd(DEVERGE, "a", "a@b.example");
    t.connect_account(&DEVERGE.into(), &[], vec![MailItem::new(it.message.clone())], &[], NOW);
    let was = fini_core::class::class_of(&t.inbox.message(&mk(DEVERGE, "a")).unwrap().labels).unwrap();
    assert!(!t.classify_late(it, was));
    assert_eq!(t.inbox.thread_class(&key(DEVERGE, "a")), Some(was));
    assert_eq!(t.take_stopped().len(), 1);
}

/// In a muted thread it is shown, because it may be critical; once it can be sorted the
/// mute holds as for any mail.
#[test]
fn tri_23_a_muted_thread_shows_it_until_it_is_sorted() {
    let (mut t, mut g) = (triage(), Gmail::default());
    deliver(&mut t, &mut g, notification(DEVERGE, "a", NOW - MIN), NOW);
    t.act(TriageAction::Mute, &[key(DEVERGE, "a")], NOW);
    assert!(!listed(&t, View::OtherNotifications, DEVERGE, "a") && listed(&t, View::Muted, DEVERGE, "a"));
    let mut whole = notification(DEVERGE, "a", NOW);
    whole.message.id = "a2-m".into();
    let out = deliver(&mut t, &mut g, row_only(&whole), NOW);
    assert!(out.notification.is_some());
    assert!(listed(&t, View::Important, DEVERGE, "a"));
    assert!(t.sort_again(whole, NOW));
    assert!(!listed(&t, View::Important, DEVERGE, "a") && !listed(&t, View::OtherNotifications, DEVERGE, "a"));
    assert!(listed(&t, View::Muted, DEVERGE, "a"));
    drain(&mut t, &mut g, NOW);
    assert!(!g.has(DEVERGE, "a2-m", &Label::Inbox));
}
