//! The Screener: REQ-TRI-16, 17, 18, 19, 35, 36, 37.

mod common;
use common::*;
use fini_core::triage::TriageAction;
use fini_core::{Address, Label, MailClass, Message};
use fini_rules::SenderKey;
use fini_triage::*;

fn in_any_inbox_list(t: &Triage, k: &ThreadKey, views: &[View]) -> bool {
    views.iter().any(|v| {
        let l = t.inbox.list(v, &AccountFilter::All);
        l.rows.iter().chain(l.band.iter().flat_map(|b| b.rows.iter())).any(|r| &r.key == k)
    })
}

#[test]
fn tri_16_first_time_sender_screened_on_mine_accounts_only_by_default() {
    let mut t = triage();
    let mut g = Gmail::default();
    let plain = |acct: &str, th: &str| msg(acct, th, &format!("{th}-m"), "never.seen@new.example", "Hello there", NOW);

    deliver(&mut t, &mut g, plain(PERSONAL, "p"), NOW);
    drain(&mut t, &mut g, NOW);
    let k = key(PERSONAL, "p");
    assert!(t.inbox.view_threads(&View::Screener, &AccountFilter::All).contains(&k));
    assert!(!in_any_inbox_list(&t, &k, &[View::Important, View::Other]));
    assert!(g.has(PERSONAL, "p-m", &Label::Inbox));
    assert!(g.has(PERSONAL, "p-m", &Label::Screener));

    // Client Workspace, default settings: straight to Important.
    deliver(&mut t, &mut g, plain(CLIENT, "c"), NOW);
    drain(&mut t, &mut g, NOW);
    let k = key(CLIENT, "c");
    assert!(t.inbox.view_threads(&View::Important, &AccountFilter::All).contains(&k));
    assert!(!t.inbox.view_threads(&View::Screener, &AccountFilter::All).contains(&k));
    assert!(!g.has(CLIENT, "c-m", &Label::Screener));
    // Administered Workspace defaults off too.
    assert!(!t.inbox.account(&DEVERGE.into()).unwrap().account.screener_on);

    // Turn the Screener on for the client account: the next one is screened.
    t.inbox.account_mut(&CLIENT.into()).unwrap().account.screener_on = true;
    let next = msg(CLIENT, "c2", "c2-m", "another.stranger@new.example", "Hi", NOW);
    deliver(&mut t, &mut g, next, NOW);
    assert!(t.inbox.view_threads(&View::Screener, &AccountFilter::All).contains(&key(CLIENT, "c2")));
}

fn sent(acct: &str, id: &str, thread: &str, to: &[&str], date: i64) -> Message {
    let mut m = Message::fixture(id, thread, acct);
    m.labels = [Label::Sent].into_iter().collect();
    m.from = Address::new(None, "patrick@gmail.example");
    m.to = to.iter().map(|a| Address::new(None, a)).collect();
    m.date_ms = date;
    m
}

fn received(acct: &str, id: &str, thread: &str, from: &str, labels: &[Label], date: i64) -> Message {
    let mut m = Message::fixture(id, thread, acct);
    m.labels = labels.iter().cloned().collect();
    m.from = Address::new(None, from);
    m.date_ms = date;
    m
}

#[test]
fn tri_17_sent_recipients_from_24_months_are_screened_in() {
    let mut t = triage();
    let mut g = Gmail::default();
    let recipients: Vec<String> = (0..50).map(|i| format!("contact{i}@people.example")).collect();
    let mut history = vec![];
    for (i, r) in recipients.iter().enumerate() {
        history.push(sent(PERSONAL, &format!("s{i}"), &format!("st{i}"), &[r], NOW - (i as i64 + 1) * 10 * DAY));
    }
    // Older than 24 months: not seeded.
    history.push(sent(PERSONAL, "old", "old", &["ancient@people.example"], NOW - 800 * DAY));
    let seeded = t.connect_account(&PERSONAL.into(), &history, vec![], &["patrick@gmail.example".into()], NOW);
    assert_eq!(seeded, 50);
    for (i, r) in recipients.iter().enumerate() {
        let out = deliver(&mut t, &mut g, msg(PERSONAL, &format!("n{i}"), &format!("n{i}-m"), r, "Hi again", NOW), NOW);
        assert!(!out.screened, "{r} was screened");
        assert!(!t.inbox.in_screener(&out.key));
    }
    let out = deliver(&mut t, &mut g, msg(PERSONAL, "anc", "anc-m", "ancient@people.example", "Long time", NOW), NOW);
    assert!(out.screened);
}

#[test]
fn tri_36_seeding_includes_senders_read_starred_or_replied_to() {
    let mut t = triage();
    let mut g = Gmail::default();
    let history = vec![
        received(PERSONAL, "v", "vt", "alerts@vercel.com", &[], NOW - 30 * DAY), // read (no UNREAD)
        received(PERSONAL, "x", "xt", "billing@xero.com", &[Label::Unread, Label::Starred], NOW - 60 * DAY),
        received(PERSONAL, "j", "jt", "jane@client.example", &[Label::Unread], NOW - 90 * DAY),
        sent(PERSONAL, "jr", "jt", &["someone-else@cc.example"], NOW - 89 * DAY), // the reply in Jane's thread
        received(PERSONAL, "u", "ut", "ignored@unread.example", &[Label::Unread, Label::Inbox], NOW - 10 * DAY),
    ];
    t.connect_account(&PERSONAL.into(), &history, vec![], &["patrick@gmail.example".into()], NOW);
    for (i, from) in ["alerts@vercel.com", "billing@xero.com", "jane@client.example"].into_iter().enumerate() {
        let out = deliver(&mut t, &mut g, msg(PERSONAL, &format!("t{i}"), &format!("t{i}-m"), from, "New", NOW), NOW);
        assert!(!out.screened, "{from} should be seeded");
    }
    let out = deliver(&mut t, &mut g, msg(PERSONAL, "tu", "tu-m", "ignored@unread.example", "New", NOW), NOW);
    assert!(out.screened, "an unread, unstarred, unreplied sender is not seeded");
}

#[test]
fn tri_37_mail_in_the_inbox_at_connection_is_never_screened() {
    let mut t = triage();
    let mut g = Gmail::default();
    let existing: Vec<_> = (0..30)
        .map(|i| {
            let it = msg(PERSONAL, &format!("e{i}"), &format!("e{i}-m"), &format!("sender{i}@unknown.example"), "Existing", NOW - i * MIN);
            g.deliver(&it.message);
            it
        })
        .collect();
    t.connect_account(&PERSONAL.into(), &[], existing, &[], NOW);
    drain(&mut t, &mut g, NOW);
    let mut placed = 0;
    for i in 0..30 {
        let k = key(PERSONAL, &format!("e{i}"));
        assert!(!t.inbox.in_screener(&k));
        assert!(!g.has(PERSONAL, &format!("e{i}-m"), &Label::Screener));
        if in_any_inbox_list(&t, &k, &[View::Important, View::Other]) {
            placed += 1;
        }
    }
    assert_eq!(placed, 30);
    assert!(t.inbox.view_threads(&View::Screener, &AccountFilter::All).is_empty());
}

#[test]
fn tri_18_critical_from_a_new_sender_bypasses_the_screener_with_a_marker() {
    let mut t = triage();
    let mut g = Gmail::default();
    let env = msg(PERSONAL, "ds", "ds-m", "dse_na2@docusign.net", "Please DocuSign: Contract", NOW).dkim("docusign.net");
    let out = deliver(&mut t, &mut g, env, NOW);
    assert_eq!(out.class, MailClass::Critical);
    let k = key(PERSONAL, "ds");
    let band = t.list().band.unwrap();
    let row = band.rows.iter().find(|r| r.key == k).expect("in the Critical band");
    assert!(row.markers.new_sender);
    assert!(!t.inbox.view_threads(&View::Screener, &AccountFilter::All).contains(&k));
    drain(&mut t, &mut g, NOW);
    assert!(!g.has(PERSONAL, "ds-m", &Label::Screener));
    // A known sender's critical mail carries no marker.
    t.screener.account_mut(&PERSONAL.into()).screened_in.insert(SenderKey::Address("no-reply@accounts.google.com".into()));
    deliver(&mut t, &mut g, critical(PERSONAL, "g", NOW), NOW);
    assert!(!t.inbox.row(&key(PERSONAL, "g")).markers.new_sender);
}

#[test]
fn tri_19_screen_in_moves_mail_to_the_chosen_class_and_screen_out_removes_it() {
    let mut t = triage();
    let mut g = Gmail::default();
    let from_a = |th: &str, d| msg(PERSONAL, th, &format!("{th}-m"), "updates@newtool.example", "Your weekly update", d);
    deliver(&mut t, &mut g, from_a("a1", NOW - 2 * MIN), NOW);
    deliver(&mut t, &mut g, from_a("a2", NOW - MIN), NOW);
    let sender = SenderKey::Address("updates@newtool.example".into());
    assert_eq!(t.waiting_from(&PERSONAL.into(), &sender).len(), 2);
    t.screen_in(&PERSONAL.into(), &sender, MailClass::Notification, NOW);
    drain(&mut t, &mut g, NOW);
    let notif = t.inbox.view_threads(&View::OtherNotifications, &AccountFilter::All);
    for th in ["a1", "a2"] {
        assert!(notif.contains(&key(PERSONAL, th)), "{th} in Other › Notifications");
        assert!(!g.has(PERSONAL, &format!("{th}-m"), &Label::Screener));
        assert!(g.has(PERSONAL, &format!("{th}-m"), &Label::Class(MailClass::Notification)));
    }
    let out = deliver(&mut t, &mut g, from_a("a3", NOW), NOW);
    assert!(!out.screened);
    assert_eq!(out.class, MailClass::Notification);
    assert!(t.inbox.view_threads(&View::OtherNotifications, &AccountFilter::All).contains(&key(PERSONAL, "a3")));

    // Screen out a sender with three waiting messages.
    let from_b = |th: &str, d| msg(PERSONAL, th, &format!("{th}-m"), "growth@spammy.example", "Quick question", d);
    for (i, th) in ["b1", "b2", "b3"].into_iter().enumerate() {
        deliver(&mut t, &mut g, from_b(th, NOW - i as i64), NOW);
    }
    let sender = SenderKey::Address("growth@spammy.example".into());
    t.screen_out(&PERSONAL.into(), &sender, NOW);
    drain(&mut t, &mut g, NOW);
    for th in ["b1", "b2", "b3"] {
        assert!(!g.has(PERSONAL, &format!("{th}-m"), &Label::Inbox));
        assert!(g.has(PERSONAL, &format!("{th}-m"), &Label::ScreenedOut));
    }
    // A fourth message later: never in an inbox view, listed in Screened Out.
    deliver(&mut t, &mut g, from_b("b4", NOW + MIN), NOW);
    drain(&mut t, &mut g, NOW);
    let k = key(PERSONAL, "b4");
    assert!(!in_any_inbox_list(&t, &k, &[View::Important, View::Other, View::OtherNotifications, View::OtherMarketing, View::Screener]));
    assert!(t.inbox.view_threads(&View::ScreenedOut, &AccountFilter::All).contains(&k));
    assert!(!g.has(PERSONAL, "b4-m", &Label::Inbox));
}

#[test]
fn tri_35_recognised_machine_mail_bypasses_the_screener() {
    let mut t = triage();
    let mut g = Gmail::default();
    t.connect_account(&PERSONAL.into(), &[], vec![], &[], NOW);
    let gh = msg(PERSONAL, "gh", "gh-m", "notifications@github.com", "[acme/api] Review requested #812", NOW)
        .h("X-GitHub-Reason", "review_requested")
        .dkim("github.com");
    let out = deliver(&mut t, &mut g, gh, NOW);
    drain(&mut t, &mut g, NOW);
    assert!(!out.screened);
    assert!(t.inbox.view_threads(&View::Important, &AccountFilter::All).contains(&key(PERSONAL, "gh")));
    assert!(!t.inbox.view_threads(&View::Screener, &AccountFilter::All).contains(&key(PERSONAL, "gh")));
    assert!(!g.has(PERSONAL, "gh-m", &Label::Screener));
    // The same holds for a user rule (stage 2): a rule-matched first-time sender.
    t.pipeline
        .push_rule(&fini_rules::UserRule::class_rule(
            "r",
            vec![fini_rules::Condition::From { pattern: "*@vendor.example".into() }],
            MailClass::Notification,
        ))
        .unwrap();
    let out = deliver(&mut t, &mut g, msg(PERSONAL, "v", "v-m", "billing@vendor.example", "Statement", NOW), NOW);
    assert!(!out.screened);
}

const LISTS: [View; 5] = [View::Important, View::Other, View::OtherNotifications, View::OtherMarketing, View::Screener];

/// D171: a blocked sender is unblocked from the Blocked tab with a lane. The
/// block goes, their blocked mail comes back in that lane, their next mail
/// goes there too, and Undo puts the block back exactly.
#[test]
fn tri_48_unblock_routes_blocked_and_future_mail_into_the_chosen_lane_and_undoes() {
    let mut t = triage();
    let mut g = Gmail::default();
    let from = |th: &str, d| msg(PERSONAL, th, &format!("{th}-m"), "kate@friend.example", "Dinner on Friday?", d);
    deliver(&mut t, &mut g, from("k1", NOW - 2 * MIN), NOW);
    deliver(&mut t, &mut g, from("k2", NOW - MIN), NOW);
    let sender = SenderKey::Address("kate@friend.example".into());
    let acct = PERSONAL.into();
    t.screen_out(&acct, &sender, NOW);
    drain(&mut t, &mut g, NOW);
    assert_eq!(t.blocked_from(&acct, &sender).len(), 2);

    // Unblock into Notifications.
    let toast = t.screen_in(&acct, &sender, MailClass::Notification, NOW);
    assert_eq!(toast.text, "Unblocked kate@friend.example → Notifications · U to undo");
    drain(&mut t, &mut g, NOW);
    assert_eq!(t.screener.account(&acct).unwrap().decision(&sender), Some(screener::Decision::In { class: MailClass::Notification }));
    assert!(t.blocked_from(&acct, &sender).is_empty());
    let notif = t.inbox.view_threads(&View::OtherNotifications, &AccountFilter::All);
    for th in ["k1", "k2"] {
        let id = format!("{th}-m");
        assert!(notif.contains(&key(PERSONAL, th)), "{th} back, in Notifications");
        assert!(g.has(PERSONAL, &id, &Label::Inbox), "{th}: INBOX back on Gmail");
        assert!(!g.has(PERSONAL, &id, &Label::ScreenedOut), "{th}: the block label is gone on Gmail");
        assert!(g.has(PERSONAL, &id, &Label::Class(MailClass::Notification)));
        assert!(!t.inbox.view_threads(&View::ScreenedOut, &AccountFilter::All).contains(&key(PERSONAL, th)));
    }
    // Their next mail goes straight to the lane: no block, no Screener.
    let out = deliver(&mut t, &mut g, from("k3", NOW + MIN), NOW);
    assert!(!out.screened);
    assert_eq!(out.class, MailClass::Notification);
    assert!(t.inbox.view_threads(&View::OtherNotifications, &AccountFilter::All).contains(&key(PERSONAL, "k3")));
    assert!(g.has(PERSONAL, "k3-m", &Label::Inbox));

    // Undo the unblock (k3 aside): the block and its labels come back.
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, from("k1", NOW - MIN), NOW);
    t.screen_out(&acct, &sender, NOW);
    drain(&mut t, &mut g, NOW);
    t.screen_in(&acct, &sender, MailClass::Important, NOW);
    drain(&mut t, &mut g, NOW);
    assert!(t.inbox.view_threads(&View::Important, &AccountFilter::All).contains(&key(PERSONAL, "k1")));
    t.undo(NOW).unwrap();
    drain(&mut t, &mut g, NOW);
    assert_eq!(t.screener.account(&acct).unwrap().decision(&sender), Some(screener::Decision::Out));
    assert!(t.inbox.view_threads(&View::ScreenedOut, &AccountFilter::All).contains(&key(PERSONAL, "k1")));
    assert!(!g.has(PERSONAL, "k1-m", &Label::Inbox) && g.has(PERSONAL, "k1-m", &Label::ScreenedOut));
    assert!(t.pipeline.memory.get(&acct, &sender).is_none(), "sender memory restored");
    let again = deliver(&mut t, &mut g, from("k4", NOW + MIN), NOW);
    assert!(!in_any_inbox_list(&t, &again.key, &LISTS), "blocked again after undo");
}

const LIST: &str = "news.studio.example";

fn addr(a: &str) -> SenderKey {
    SenderKey::Address(a.into())
}

fn list() -> SenderKey {
    SenderKey::ListId(LIST.into())
}

/// A mail on `PERSONAL` in a thread of its own, sent to the list or directly.
fn from(who: &str, th: &str, to_list: bool, date: i64) -> fini_rules::MailItem {
    let it = msg(PERSONAL, th, &format!("{th}-m"), who, "Hello", date);
    if to_list { it.h("List-Id", &format!("Studio <{LIST}>")) } else { it }
}

fn is_blocked(t: &Triage, th: &str) -> bool {
    t.inbox.view_threads(&View::ScreenedOut, &AccountFilter::All).contains(&key(PERSONAL, th))
}

/// Every decision on `PERSONAL`, and the labels of its mail.
fn all_state(t: &Triage) -> (Option<screener::AccountScreener>, Vec<(String, std::collections::BTreeSet<Label>)>) {
    let mut mail: Vec<_> = t.inbox.messages().map(|(_, m)| (m.id.0.clone(), m.labels.clone())).collect();
    mail.sort();
    (t.screener.account(&PERSONAL.into()).cloned(), mail)
}

/// A sender blocked from mail without a List-Id, then allowed from their mail with
/// one: the block of the address goes too, their blocked mail comes back, and one
/// undo puts all of it back.
#[test]
fn tri_48_allowing_list_mail_also_ends_the_block_of_its_address() {
    let (mut t, mut g) = (triage(), Gmail::default());
    let (acct, ann) = (PERSONAL.into(), addr("ann@studio.example"));
    deliver(&mut t, &mut g, from("ann@studio.example", "p1", false, NOW - 3 * MIN), NOW);
    t.screen_out(&acct, &ann, NOW);
    deliver(&mut t, &mut g, from("ann@studio.example", "l1", true, NOW - 2 * MIN), NOW);
    drain(&mut t, &mut g, NOW);
    assert!(is_blocked(&t, "p1") && is_blocked(&t, "l1"), "both are blocked by the address");
    let before = all_state(&t);

    let toast = t.screen_in_threads(&[key(PERSONAL, "l1")], MailClass::Notification, NOW);
    assert!(toast.text.starts_with("Unblocked"), "{}", toast.text);
    drain(&mut t, &mut g, NOW);
    let decision = |t: &Triage, k: &SenderKey| t.screener.account(&acct).unwrap().decision(k);
    assert_eq!((decision(&t, &ann), decision(&t, &list())), (None, Some(screener::Decision::In { class: MailClass::Notification })));
    assert!(!is_blocked(&t, "p1") && !is_blocked(&t, "l1"));
    let next = deliver(&mut t, &mut g, from("ann@studio.example", "l2", true, NOW + MIN), NOW);
    assert_eq!(next.class, MailClass::Notification);
    drain(&mut t, &mut g, NOW);
    assert!(!is_blocked(&t, "l2") && g.has(PERSONAL, "l2-m", &Label::Inbox), "their next mail comes in");

    t.undo(NOW).unwrap();
    let mut after = all_state(&t);
    after.1.retain(|(id, _)| id != "l2-m");
    assert_eq!(after, before, "one undo");
}

/// Two blocked addresses write to one list. Allow on a mail of one, with the list
/// itself blocked or not: the other stays blocked, their mail through the list too,
/// also where both wrote in the chosen thread.
#[test]
fn tri_48_allowing_list_mail_leaves_the_others_on_the_list_blocked() {
    for list_blocked in [false, true] {
        let (mut t, mut g) = (triage(), Gmail::default());
        let acct = PERSONAL.into();
        for (who, th) in [("ann@studio.example", "a"), ("bob@studio.example", "b")] {
            deliver(&mut t, &mut g, from(who, &format!("{th}-direct"), false, NOW - 9 * MIN), NOW);
            t.screen_out(&acct, &addr(who), NOW);
            deliver(&mut t, &mut g, from(who, &format!("{th}-list"), true, NOW - 8 * MIN), NOW);
        }
        // Bob wrote in Ann's thread before her newest mail there.
        let mut bobs = from("bob@studio.example", "a-list", true, NOW - 9 * MIN);
        bobs.message.id = "bob-in-ann".into();
        deliver(&mut t, &mut g, bobs, NOW);
        if list_blocked {
            t.screen_out(&acct, &list(), NOW);
        }
        let before = all_state(&t);

        t.screen_in_threads(&[key(PERSONAL, "a-list")], MailClass::Important, NOW);
        let decision = |k: &SenderKey| t.screener.account(&acct).unwrap().decision(k);
        assert_eq!((decision(&addr("ann@studio.example")), decision(&addr("bob@studio.example"))), (None, Some(screener::Decision::Out)));
        let held = |id: &str| all_state(&t).1.into_iter().find(|(m, _)| m == id).unwrap().1;
        for (id, blocked) in [("a-direct-m", false), ("a-list-m", false), ("b-direct-m", true), ("b-list-m", true), ("bob-in-ann", true)] {
            let l = held(id);
            assert_eq!((l.contains(&Label::ScreenedOut), l.contains(&Label::Inbox)), (blocked, !blocked), "{id}, list blocked: {list_blocked}");
        }
        t.undo(NOW).unwrap();
        assert_eq!(all_state(&t), before);

        t.screen_in_threads(&[key(PERSONAL, "a-list")], MailClass::Important, NOW);
        for (who, th, blocked) in [("ann@studio.example", "a-next", false), ("bob@studio.example", "b-next", true)] {
            deliver(&mut t, &mut g, from(who, th, true, NOW), NOW);
            assert_eq!(is_blocked(&t, th), blocked, "{th}");
        }
    }
}

/// An allowed address, then Block on their mail through a list: the list's next mail
/// is blocked, also theirs, and their direct mail still comes in.
#[test]
fn tri_19_blocking_a_list_keeps_the_direct_mail_of_an_allowed_address() {
    let (mut t, mut g) = (triage(), Gmail::default());
    let (acct, ann) = (PERSONAL.into(), addr("ann@studio.example"));
    deliver(&mut t, &mut g, from("ann@studio.example", "d1", false, NOW - 3 * MIN), NOW);
    t.screen_in(&acct, &ann, MailClass::Important, NOW);
    deliver(&mut t, &mut g, from("ann@studio.example", "l1", true, NOW - 2 * MIN), NOW);
    assert!(!is_blocked(&t, "l1"));
    let before = all_state(&t);

    t.screen_out(&acct, &list(), NOW);
    let decision = |t: &Triage, k: &SenderKey| t.screener.account(&acct).unwrap().decision(k);
    assert_eq!((decision(&t, &ann), decision(&t, &list())), (Some(screener::Decision::In { class: MailClass::Important }), Some(screener::Decision::Out)));
    assert!(is_blocked(&t, "l1") && !is_blocked(&t, "d1"));
    t.undo(NOW).unwrap();
    assert_eq!(all_state(&t), before);

    t.screen_out(&acct, &list(), NOW);
    let next = deliver(&mut t, &mut g, from("ann@studio.example", "l2", true, NOW), NOW);
    assert!(is_blocked(&t, "l2") && !in_any_inbox_list(&t, &next.key, &LISTS), "the list's next mail");
    let next = deliver(&mut t, &mut g, from("ann@studio.example", "d2", false, NOW), NOW);
    assert!(!is_blocked(&t, "d2") && next.class == MailClass::Important && !next.screened, "their next direct mail");
}

/// Whatever was decided and seeded for the two keys of a mail, its readers agree: a
/// block on either wins, and blocked mail is neither screened in nor first-time.
#[test]
fn tri_19_every_question_about_a_sender_follows_one_rule() {
    use screener::Decision::{In, Out};
    let acct: fini_core::AccountId = PERSONAL.into();
    let ways = [None, Some(In { class: MailClass::Important }), Some(Out)];
    let it = from("ann@studio.example", "x", true, NOW);
    for (address, of_list, seeded_a, seeded_l) in ways.iter().flat_map(|a| ways.iter().flat_map(move |l| [(false, false), (true, false), (false, true), (true, true)].map(|(x, y)| (*a, *l, x, y)))) {
        let mut t = triage();
        let s = t.screener.account_mut(&acct);
        for (k, d, seeded) in [(addr("ann@studio.example"), address, seeded_a), (list(), of_list, seeded_l)] {
            s.set_decision(k.clone(), d);
            if seeded {
                s.screened_in.insert(k);
            }
        }
        let case = format!("{address:?} {of_list:?} seeded {seeded_a} {seeded_l}");
        let blocked = [address, of_list].contains(&Some(Out));
        let known = address.is_some() || of_list.is_some() || seeded_a || seeded_l;
        assert_eq!(matches!(t.screener.decision_for(&acct, &it), Some((_, Out))), blocked, "{case}");
        assert_eq!(t.screener.is_screened_in(&acct, &it), known && !blocked, "{case}");
        assert_eq!(t.screener.is_first_time(&acct, &it), !known, "{case}");
        t.ingest(it.clone(), NOW);
        assert_eq!(is_blocked(&t, "x"), blocked, "{case}");
        assert_eq!(t.inbox.view_threads(&View::Screener, &AccountFilter::All).len(), usize::from(!known), "{case}");
    }
}

/// The Allowed tab with an address and a list it writes to: Block and Move change the
/// row they are used on, and only that one.
#[test]
fn tri_49_an_address_and_its_list_are_two_rows_on_allowed() {
    let (mut t, mut g) = (triage(), Gmail::default());
    let (acct, ann) = (PERSONAL.into(), addr("ann@studio.example"));
    t.screen_in(&acct, &ann, MailClass::Important, NOW);
    t.screen_in(&acct, &list(), MailClass::Notification, NOW);
    let rows = |t: &Triage| t.allowed_senders(&AccountFilter::All).into_iter().map(|s| (s.key, s.lane.unwrap())).collect::<std::collections::BTreeMap<_, _>>();
    let both = rows(&t);
    assert_eq!(both, [(ann.clone(), MailClass::Important), (list(), MailClass::Notification)].into());
    let mut n = 0;
    let mut comes_in = |t: &mut Triage, to_list: bool| {
        n += 1;
        let th = format!("n{n}");
        deliver(t, &mut g, from("ann@studio.example", &th, to_list, NOW + n), NOW);
        !is_blocked(t, &th)
    };

    // The address: their mail stays out, through the list too.
    t.screen_out(&acct, &ann, NOW);
    assert_eq!(rows(&t).into_keys().collect::<Vec<_>>(), [list()]);
    assert_eq!((comes_in(&mut t, false), comes_in(&mut t, true)), (false, false));
    t.undo(NOW).unwrap();
    assert_eq!(rows(&t), both);

    // The list: only what comes through it stays out.
    t.screen_out(&acct, &list(), NOW);
    assert_eq!(rows(&t).into_keys().collect::<Vec<_>>(), [ann.clone()]);
    assert_eq!((comes_in(&mut t, false), comes_in(&mut t, true)), (true, false));
    // Moving the address does not touch the list's block.
    t.move_sender(&acct, &ann, MailClass::Marketing, NOW);
    assert_eq!(rows(&t), [(ann.clone(), MailClass::Marketing)].into());
    assert_eq!((comes_in(&mut t, false), comes_in(&mut t, true)), (true, false));
    t.undo(NOW).unwrap();
    t.undo(NOW).unwrap();
    assert_eq!(rows(&t), both);
    t.move_sender(&acct, &list(), MailClass::Marketing, NOW);
    assert_eq!(rows(&t), [(ann, MailClass::Important), (list(), MailClass::Marketing)].into());
}

/// D171: the Allowed tab lists every allowed sender, seeded or decided, with
/// the lane their mail goes to; Move changes the lane of their mail now and
/// later, and Block from there screens them out. Both undo.
#[test]
fn tri_49_allowed_lists_senders_with_their_lane_and_moves_or_blocks_them() {
    let mut t = triage();
    let mut g = Gmail::default();
    let acct: fini_core::AccountId = PERSONAL.into();
    // Seeded from Sent: Ana. Decided: a newsletter screened in as Marketing.
    t.screener.account_mut(&acct).screened_in.insert(SenderKey::Address("ana@studio.example".into()));
    let mut it = msg(PERSONAL, "n1", "n1-m", "news@letter.example", "Issue 1", NOW - 3 * MIN);
    it.message.from = fini_core::Address::new(Some("The Letter".into()), "news@letter.example");
    deliver(&mut t, &mut g, it, NOW);
    let letter = SenderKey::Address("news@letter.example".into());
    t.screen_in(&acct, &letter, MailClass::Marketing, NOW);
    let mut it = msg(PERSONAL, "a1", "a1-m", "ana@studio.example", "Draft contract", NOW - 2 * MIN);
    it.message.from = fini_core::Address::new(Some("Ana Ruiz".into()), "ana@studio.example");
    deliver(&mut t, &mut g, it, NOW);
    drain(&mut t, &mut g, NOW);
    assert!(t.inbox.view_threads(&View::Important, &AccountFilter::All).contains(&key(PERSONAL, "a1")), "a seeded sender skips the Screener");

    let allowed = t.allowed_senders(&AccountFilter::All);
    let rows: Vec<(Option<String>, String, Option<MailClass>, bool)> = allowed.iter().map(|s| (s.name.clone(), s.address(), s.lane, s.decided)).collect();
    assert_eq!(
        rows,
        vec![
            (Some("Ana Ruiz".into()), "ana@studio.example".into(), None, false),
            (Some("The Letter".into()), "news@letter.example".into(), Some(MailClass::Marketing), true),
        ],
        "by name; a seeded sender's lane is the rules' (None), a decided one's is its lane"
    );
    assert_eq!(t.screener.allowed_count(&acct), 2, "the list and the old count agree");
    assert!(t.allowed_senders(&AccountFilter::one(DEVERGE)).is_empty(), "the account filter applies");

    // Move Ana to Notifications: her inbox mail moves now and later.
    let ana = SenderKey::Address("ana@studio.example".into());
    let toast = t.move_sender(&acct, &ana, MailClass::Notification, NOW);
    assert_eq!(toast.text, "Moved ana@studio.example → Notifications · U to undo");
    drain(&mut t, &mut g, NOW);
    assert!(t.inbox.view_threads(&View::OtherNotifications, &AccountFilter::All).contains(&key(PERSONAL, "a1")));
    assert!(g.has(PERSONAL, "a1-m", &Label::Class(MailClass::Notification)));
    assert_eq!(t.allowed_senders(&AccountFilter::All)[0].lane, Some(MailClass::Notification));
    let later = deliver(&mut t, &mut g, msg(PERSONAL, "a2", "a2-m", "ana@studio.example", "Signed", NOW), NOW);
    assert_eq!(later.class, MailClass::Notification);
    // Undo the move: Important again, and Ana is a seeded sender again.
    t.undo(NOW).unwrap();
    drain(&mut t, &mut g, NOW);
    assert!(t.inbox.view_threads(&View::Important, &AccountFilter::All).contains(&key(PERSONAL, "a1")));
    assert!(!t.allowed_senders(&AccountFilter::All)[0].decided);

    // Block the newsletter from Allowed: its mail leaves the inbox, it leaves
    // Allowed and its future mail is screened out.
    t.screen_out(&acct, &letter, NOW);
    drain(&mut t, &mut g, NOW);
    assert!(!in_any_inbox_list(&t, &key(PERSONAL, "n1"), &LISTS));
    assert!(t.inbox.view_threads(&View::ScreenedOut, &AccountFilter::All).contains(&key(PERSONAL, "n1")));
    assert!(!g.has(PERSONAL, "n1-m", &Label::Inbox));
    assert_eq!(t.allowed_senders(&AccountFilter::All).len(), 1);
    let next = deliver(&mut t, &mut g, msg(PERSONAL, "n2", "n2-m", "news@letter.example", "Issue 2", NOW), NOW);
    assert!(!in_any_inbox_list(&t, &next.key, &LISTS));
    t.undo(NOW).unwrap();
    assert_eq!(t.allowed_senders(&AccountFilter::All).len(), 2, "undo puts the sender back on Allowed");
}

/// The Allowed tab says where a sender's mail goes, also when "Always for this
/// sender" was chosen after they were allowed to another place.
#[test]
fn tri_49_allowed_says_where_mail_goes_after_always_for_this_sender() {
    let (mut t, mut g) = (triage(), Gmail::default());
    let (acct, ann) = (PERSONAL.into(), addr("ann@studio.example"));
    deliver(&mut t, &mut g, from("ann@studio.example", "n1", false, NOW), NOW);
    t.screen_in(&acct, &ann, MailClass::Important, NOW);
    let lane = |t: &Triage| t.allowed_senders(&AccountFilter::All).into_iter().map(|s| (s.key, s.lane, s.decided)).collect::<Vec<_>>();
    assert_eq!(lane(&t), [(ann.clone(), Some(MailClass::Important), true)]);

    let rev = t.senders_rev();
    t.reclassify(&key(PERSONAL, "n1"), MailClass::Marketing, true, NOW);
    let next = deliver(&mut t, &mut g, from("ann@studio.example", "n2", false, NOW + 1), NOW);
    assert_eq!(next.class, MailClass::Marketing, "their next mail");
    assert_eq!(lane(&t), [(ann.clone(), Some(MailClass::Marketing), true)]);
    assert_ne!(t.senders_rev(), rev, "the tab is drawn again");

    t.undo(NOW).unwrap();
    let next = deliver(&mut t, &mut g, from("ann@studio.example", "n3", false, NOW + 2), NOW);
    assert_eq!(next.class, MailClass::Important, "undone");
    assert_eq!(lane(&t), [(ann.clone(), Some(MailClass::Important), true)]);

    // Nothing remembered: the rules sort their mail, whatever the decision named.
    t.screener.account_mut(&acct).set_decision(ann.clone(), Some(Decision::In { class: MailClass::Marketing }));
    t.pipeline.memory.forget(&acct, &ann);
    let next = deliver(&mut t, &mut g, from("ann@studio.example", "n4", false, NOW + 3), NOW);
    assert_eq!(next.class, MailClass::Important, "by the rules");
    assert_eq!(lane(&t), [(ann, None, true)]);
}

/// D171: the Screener's count is the senders waiting for a decision, read or
/// unread, one per sender however many threads they sent.
#[test]
fn tri_28_screener_counts_waiting_senders_read_or_unread() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, msg(PERSONAL, "s1", "s1-m", "one@new.example", "Hi", NOW - 3 * MIN), NOW);
    deliver(&mut t, &mut g, msg(PERSONAL, "s2", "s2-m", "one@new.example", "Hi again", NOW - 2 * MIN), NOW);
    deliver(&mut t, &mut g, msg(PERSONAL, "s3", "s3-m", "two@new.example", "Hello", NOW - MIN).read(), NOW);
    let c = t.inbox.sidebar_counts(&AccountFilter::All);
    assert_eq!(c.screener_senders, 2, "two senders, three threads, one of them read");
    assert_eq!(c.view(&View::Screener), 2, "the unread count it replaces would say 2 threads");
    assert_eq!(t.inbox.screener_senders(&AccountFilter::one(DEVERGE)), 0, "the account filter applies");
    t.act(fini_core::TriageAction::MarkRead, &[key(PERSONAL, "s1"), key(PERSONAL, "s2")], NOW);
    assert_eq!(t.inbox.sidebar_counts(&AccountFilter::All).screener_senders, 2, "reading does not decide");
    t.screen_in(&PERSONAL.into(), &SenderKey::Address("one@new.example".into()), MailClass::Important, NOW);
    assert_eq!(t.inbox.sidebar_counts(&AccountFilter::All).screener_senders, 1, "a decision does");
}

/// Whoever shows the Allowed list and the Screener's count reads them again
/// only when `senders_rev` changes: it must change with every step that
/// changes either, and stay put for the triage that changes neither.
#[test]
fn tri_49_senders_rev_changes_with_the_allowed_list_and_the_waiting_count() {
    type Lists = (Vec<(String, Option<String>, Option<MailClass>, bool)>, Vec<usize>);
    fn lists(t: &Triage) -> Lists {
        let allowed = t.allowed_senders(&AccountFilter::All).iter().map(|s| (format!("{} {}", s.account.as_str(), s.address()), s.name.clone(), s.lane, s.decided)).collect();
        (allowed, [PERSONAL, DEVERGE, CLIENT].map(|a| t.inbox.screener_senders(&AccountFilter::one(a))).to_vec())
    }
    /// Run a step; the lists must change exactly when `changes` says so.
    fn step(t: &mut Triage, what: &str, changes: bool, f: impl FnOnce(&mut Triage)) {
        let (rev, before) = (t.senders_rev(), lists(t));
        f(t);
        assert_eq!(lists(t) != before, changes, "{what}: the lists");
        assert_eq!(t.senders_rev() != rev, changes, "{what}: the revision");
    }
    fn named(thread: &str, name: &str, email: &str, at: i64) -> fini_rules::MailItem {
        let mut it = msg(PERSONAL, thread, &format!("{thread}-m"), email, "Hello", at);
        it.message.from = Address::new(Some(name.into()), email);
        it
    }
    let acct: fini_core::AccountId = PERSONAL.into();
    let addr = |a: &str| SenderKey::Address(a.into());
    let act = |a: fini_core::TriageAction, th: &'static str| move |t: &mut Triage| drop(t.act(a, &[key(PERSONAL, th)], NOW));
    use fini_core::TriageAction as A;

    let t = &mut triage();
    step(t, "new mail from a stranger", true, |t| drop(t.ingest(named("s1", "One", "one@new.example", NOW - 9 * MIN), NOW)));
    step(t, "new mail from another", true, |t| drop(t.ingest(named("s2", "Two", "two@new.example", NOW - 8 * MIN), NOW)));
    step(t, "and a third", true, |t| drop(t.ingest(named("s3", "Three", "three@new.example", NOW - 7 * MIN), NOW)));
    step(t, "Allow", true, |t| drop(t.screen_in(&acct, &addr("one@new.example"), MailClass::Important, NOW)));
    step(t, "undo Allow", true, |t| drop(t.undo(NOW)));
    step(t, "Allow again", true, |t| drop(t.screen_in(&acct, &addr("one@new.example"), MailClass::Important, NOW)));
    step(t, "a later name of an allowed sender", true, |t| drop(t.ingest(named("a1", "One Ltd", "one@new.example", NOW - 6 * MIN), NOW)));

    // The triage of ordinary mail.
    step(t, "Done", false, act(A::Done, "a1"));
    step(t, "undo Done", false, |t| drop(t.undo(NOW)));
    step(t, "Star", false, act(A::ToggleStar, "a1"));
    step(t, "Mark as Read", false, act(A::MarkRead, "a1"));
    step(t, "opened in the reader", false, |t| assert!(t.mark_read_quietly(&[key(PERSONAL, "s1")])));

    step(t, "Move", true, |t| drop(t.move_sender(&acct, &addr("one@new.example"), MailClass::Marketing, NOW)));
    step(t, "a sender let in by the history", true, |t| assert!(t.screener.account_mut(&acct).screened_in.insert(addr("four@old.example"))));
    step(t, "their name, with their mail", true, |t| drop(t.ingest(named("a4", "Four", "four@old.example", NOW - 5 * MIN), NOW)));
    step(t, "Always for this sender", true, |t| drop(t.reclassify(&key(PERSONAL, "a4"), MailClass::Notification, true, NOW)));
    step(t, "undo Always", true, |t| drop(t.undo(NOW)));
    step(t, "Block an allowed sender", true, |t| drop(t.screen_out(&acct, &addr("one@new.example"), NOW)));
    step(t, "Block a waiting sender", true, |t| drop(t.screen_out(&acct, &addr("three@new.example"), NOW)));
    step(t, "undo Block", true, |t| drop(t.undo(NOW)));
    step(t, "Done in the Screener", true, act(A::Done, "s3"));
    step(t, "undo it", true, |t| drop(t.undo(NOW)));
    step(t, "Critical leaves the Screener", true, act(A::Reclassify(MailClass::Critical), "s3"));

    step(t, "back to Important", true, |t| t.inbox.thread_mut(&key(PERSONAL, "s3")).unwrap().class_override = Some(MailClass::Important));
    step(t, "saved labels put back", true, |t| t.restore_labels(&acct, vec![("s3-m".into(), vec![])]));

    let saved = t.snapshot();
    step(t, "saved state put back over an empty one", true, |t| {
        t.restore(triage().snapshot());
        assert!(t.allowed_senders(&AccountFilter::All).is_empty());
    });
    step(t, "and the real one", true, |t| t.restore(saved));
    let info = t.inbox.account(&acct).unwrap().clone();
    step(t, "account and its mail removed", true, |t| drop(t.inbox.remove_account(&acct)));
    step(t, "account added", true, |t| t.add_account(info));
    step(t, "account removed with its decisions", true, |t| drop(t.remove_account(&acct)));
}

/// Two selected senders in one thread: the thread's labels change once, and
/// one undo puts back the mail and both decisions.
#[test]
fn tri_19_two_senders_of_one_thread_are_one_change() {
    let mut t = triage();
    let mut g = Gmail::default();
    for (id, who) in [("m1", "ann@x.example"), ("m2", "bob@x.example")] {
        deliver(&mut t, &mut g, msg(PERSONAL, "talk", id, who, "Hello", NOW), NOW);
    }
    drain(&mut t, &mut g, NOW);
    let k = key(PERSONAL, "talk");
    let me = fini_core::AccountId::from(PERSONAL);
    let senders: Vec<_> = ["ann@x.example", "bob@x.example", "ann@x.example"].map(|a| (me.clone(), SenderKey::Address(a.into()))).into();
    let before: Vec<_> = t.inbox.thread_messages_cloned(&k).iter().map(|m| m.labels.clone()).collect();
    assert!(before.iter().any(|l| l.contains(&Label::Screener)));
    for block in [false, true] {
        if block {
            t.screen_out_all(&senders, NOW);
        } else {
            t.screen_in_all(&senders, MailClass::Marketing, NOW);
        }
        let Some(fini_core::UndoEntry::Triage { deltas, .. }) = t.peek_undo() else { panic!() };
        let mut seen = std::collections::HashSet::new();
        assert!(deltas.iter().all(|d| seen.insert(format!("{d:?}"))), "no change twice: {deltas:?}");
        assert!(senders.iter().all(|(a, s)| t.screener.account(a).unwrap().decision(s).is_some()));
        t.undo(NOW);
        let after: Vec<_> = t.inbox.thread_messages_cloned(&k).iter().map(|m| m.labels.clone()).collect();
        assert_eq!(after, before, "block: {block}");
        assert!(senders.iter().all(|(a, s)| t.screener.account(a).unwrap().decision(s).is_none()));
        assert_eq!(t.undo_len(), 0);
    }
}

/// How the names and the waiting count were worked out before they were kept:
/// from all the mail, on every call.
fn senders_from_nothing(t: &Triage) -> (Vec<(fini_core::AccountId, String, Option<String>)>, Vec<usize>) {
    use std::collections::{BTreeSet, HashMap};
    let mut names: HashMap<(fini_core::AccountId, SenderKey), (i64, fini_core::ids::MessageId, String)> = HashMap::new();
    for (k, m) in t.inbox.messages().filter(|(_, m)| !m.labels.contains(&Label::Sent)) {
        let Some(name) = m.from.name.clone().filter(|n| !n.trim().is_empty()) else { continue };
        for key in [t.inbox.meta(k).unwrap().sender_key.clone(), SenderKey::Address(m.from.email.trim().to_ascii_lowercase())] {
            let n = (m.date_ms, m.id.clone(), name.clone());
            let e = names.entry((k.account.clone(), key)).or_insert_with(|| n.clone());
            if (n.0, &n.1) > (e.0, &e.1) {
                *e = n;
            }
        }
    }
    let mut allowed = vec![];
    for a in t.inbox.accounts.keys() {
        for (key, _) in t.screener.allowed(a) {
            allowed.push((a.clone(), format!("{key:?}"), names.get(&(a.clone(), key)).map(|n| n.2.clone())));
        }
    }
    allowed.sort();
    let waiting = |a: &fini_core::AccountId| {
        let screener = t.inbox.view_threads(&View::Screener, &AccountFilter::one(a.clone()));
        let mail = screener.iter().flat_map(|k| t.inbox.meta_for_thread(k));
        mail.filter(|(m, _)| m.in_inbox() && m.labels.contains(&Label::Screener)).map(|(_, meta)| meta.sender_key.clone()).collect::<BTreeSet<_>>().len()
    };
    (allowed, t.inbox.accounts.keys().map(waiting).collect())
}

/// Over mail and changes made by chance, the kept names and count are what
/// working them out from all the mail gives, and nobody is told to keep what
/// they have when either changed.
#[test]
fn tri_49_kept_senders_are_what_all_the_mail_gives() {
    use fini_core::{LabelDelta, TriageAction as A};
    let mut seen = [0usize; 4];
    for seed in 1..=30u64 {
        let mut x = seed * 0x9E37_79B9;
        let mut d = |n: usize| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) as usize % n
        };
        let mut t = triage();
        let accounts = [PERSONAL, DEVERGE, CLIENT];
        let mut asked: Option<(_, _)> = None;
        for step in 0..80 {
            let a: fini_core::AccountId = accounts[d(3)].into();
            let (thread, id) = (format!("{}-t{}", a.as_str(), d(8)), format!("m{}", d(60)));
            let sender = SenderKey::Address(format!("s{}@new.example", d(6)));
            match d(10) {
                // Now and then a message that is here already: in another thread, from another sender, of another date.
                0..=3 => {
                    let mut it = msg(a.as_str(), &thread, &id, &format!("s{}@new.example", d(6)), "Hello", NOW - d(5) as i64 * MIN);
                    it.message.from.name = ["Ann", "Ann Lee", "Bob", " "].get(d(5)).map(|n| n.to_string());
                    t.ingest(it, NOW);
                }
                4 | 5 => {
                    let labels = [Label::Inbox, Label::Sent, Label::Screener, Label::Unread, Label::Trash];
                    let (add, remove) = (labels[d(5)].clone(), labels[d(5)].clone());
                    t.inbox.apply_delta(&a, &LabelDelta { message: id.as_str().into(), add: [add].into(), remove: [remove].into() });
                }
                6 => drop(t.act([A::Done, A::Reclassify(MailClass::Critical), A::Trash][d(3)].clone(), &[key(a.as_str(), &thread)], NOW)),
                7 => drop(t.screen_in(&a, &sender, MailClass::Important, NOW)),
                8 => drop(t.screen_out(&a, &sender, NOW)),
                _ => drop(t.undo(NOW)),
            }
            // Asked only now and then, so that several changes are taken at once.
            if d(3) == 0 {
                let want = senders_from_nothing(&t);
                let mut allowed: Vec<_> = t.allowed_senders(&AccountFilter::All).into_iter().map(|s| (s.account, format!("{:?}", s.key), s.name)).collect();
                allowed.sort();
                let waiting: Vec<_> = t.inbox.accounts.keys().map(|a| t.inbox.screener_senders(&AccountFilter::one(a.clone()))).collect();
                assert_eq!((&allowed, &waiting), (&want.0, &want.1), "seed {seed}, step {step}");
                let rev = t.senders_rev();
                if let Some((was, had)) = asked.replace((rev, want.clone())) {
                    let had: (Vec<_>, Vec<_>) = had;
                    assert!(was.0 != rev.0 || had.0 == want.0, "seed {seed}, step {step}: a name changed unsaid");
                    assert!(was.1 != rev.1 || had.1 == want.1, "seed {seed}, step {step}: the count changed unsaid");
                    seen[0] += usize::from(was.0 == rev.0);
                    seen[1] += usize::from(was.1 == rev.1);
                }
                seen[2] += want.0.iter().filter(|s| s.2.is_some()).count();
                seen[3] += want.1.iter().sum::<usize>();
            }
        }
    }
    assert!(seen.iter().all(|n| *n > 50), "names kept, count kept, names, waiting: {seen:?}");
}

/// New mail and a decision look at the threads they touch, not at all the mail.
#[test]
fn tri_49_a_change_looks_only_at_its_own_thread_for_the_senders() {
    let mut t = triage();
    let mail = |t: &mut Triage, i: usize, who: &str| drop(t.ingest(msg(PERSONAL, &format!("t{i}"), &format!("m{i}"), who, "Hello", NOW + i as i64), NOW));
    for i in 0..60 {
        mail(&mut t, i, &format!("s{i}@new.example"));
    }
    let looked = |t: &Triage| {
        t.senders_rev();
        t.inbox.times_looked_for_senders()
    };
    let start = looked(&t);
    assert_eq!(looked(&t), start, "nothing changed");
    mail(&mut t, 60, "s60@new.example");
    assert_eq!(looked(&t), start + 1, "new mail");
    t.act(fini_core::TriageAction::Done, &[key(PERSONAL, "t7")], NOW);
    assert_eq!(looked(&t), start + 2, "a Done in the Screener");
    assert_eq!(t.inbox.screener_senders(&AccountFilter::All), 60);
    t.screen_in(&PERSONAL.into(), &SenderKey::Address("s8@new.example".into()), MailClass::Important, NOW);
    assert_eq!(looked(&t), start + 3, "Allow");
    assert_eq!(t.inbox.screener_senders(&AccountFilter::All), 59);
    // Named by later mail in another thread, the first thread names them no more.
    let named = |i: usize| {
        let mut it = msg(PERSONAL, &format!("t{i}"), &format!("m{i}"), "s8@new.example", "Hello", NOW + i as i64);
        it.message.from.name = Some("Ann".into());
        it
    };
    t.ingest(named(70), NOW);
    t.ingest(named(71), NOW);
    let start = looked(&t);
    t.inbox.apply_delta(&PERSONAL.into(), &fini_core::LabelDelta { message: "m70".into(), add: [Label::Sent].into(), remove: Default::default() });
    assert_eq!(looked(&t), start + 1, "the older of two threads");
}

/// The name shown is the one on the latest mail they sent, so an older one
/// counts again when that mail is gone from it. A list has a name too.
#[test]
fn tri_49_an_older_name_counts_again_and_a_list_has_one() {
    let mut t = triage();
    let a: fini_core::AccountId = PERSONAL.into();
    let list = SenderKey::ListId("news.studio.example".into());
    let own = SenderKey::Address("ann@studio.example".into());
    for k in [&list, &own] {
        t.screener.account_mut(&a).screened_in.insert(k.clone());
    }
    let mail = |t: &mut Triage, i: i64, name: &str, headers: &[(&str, &str)]| {
        let mut it = msg(PERSONAL, &format!("t{i}"), &format!("m{i}"), "ann@studio.example", "Hello", NOW + i);
        it.message.from.name = Some(name.into());
        it.headers.extend(headers.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        t.ingest(it, NOW);
    };
    let name = |t: &Triage, k: &SenderKey| t.allowed_senders(&AccountFilter::All).into_iter().find(|s| s.key == *k).unwrap().name;
    mail(&mut t, 1, "Ann", &[]);
    mail(&mut t, 2, "Ann Lee", &[]);
    assert_eq!((name(&t, &own).as_deref(), name(&t, &list)), (Some("Ann Lee"), None));
    let sent = |t: &mut Triage, on: bool| {
        let label = || [Label::Sent].into();
        let d = fini_core::LabelDelta { message: "m2".into(), add: if on { label() } else { Default::default() }, remove: if on { Default::default() } else { label() } };
        t.inbox.apply_delta(&PERSONAL.into(), &d);
    };
    sent(&mut t, true);
    assert_eq!(name(&t, &own).as_deref(), Some("Ann"), "the later mail is the user's own");
    sent(&mut t, false);
    assert_eq!(name(&t, &own).as_deref(), Some("Ann Lee"));
    mail(&mut t, 3, "Studio News", &[("List-Id", "Studio <news.studio.example>")]);
    assert_eq!(name(&t, &list).as_deref(), Some("Studio News"));
}

/// Another account of the user wrote last: the sender is the other person, and
/// that account's address only where nobody else wrote (D243).
#[test]
fn tri_19_a_sender_is_someone_else_before_another_own_account() {
    let mut t = triage();
    let mine = t.inbox.accounts.values().map(|a| a.account.email.clone()).find(|e| *e != t.inbox.accounts[&PERSONAL.into()].account.email).unwrap();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, from("ann@studio.example", "th", false, NOW - 3 * MIN), NOW);
    let mut own = from(&mine, "th", false, NOW - 2 * MIN);
    own.message.id = "own".into();
    deliver(&mut t, &mut g, own, NOW);
    deliver(&mut t, &mut g, from(&mine, "alone", false, NOW - MIN), NOW);
    let of = |th: &str| t.inbox.sender_mail(&key(PERSONAL, th)).unwrap().from.email.clone();
    assert_eq!((of("th"), of("alone")), ("ann@studio.example".to_string(), mine));
}

/// Bob is blocked, and Ann wrote last in his conversation: Unblock there ends
/// Bob's block and stores nothing for Ann. Allow on Ann's mail in the inbox
/// leaves him blocked.
#[test]
fn tri_48_unblock_ends_the_block_that_took_the_conversation() {
    let (mut t, mut g, acct) = (triage(), Gmail::default(), PERSONAL.into());
    let (ann, bob) = (addr("ann@studio.example"), addr("bob@studio.example"));
    deliver(&mut t, &mut g, from("bob@studio.example", "th", false, NOW - 3 * MIN), NOW);
    let mut anns = from("ann@studio.example", "th", false, NOW - 2 * MIN);
    anns.message.id = "anns".into();
    deliver(&mut t, &mut g, anns, NOW);
    t.screen_out(&acct, &bob, NOW);
    let blocked = all_state(&t);
    let decided = |t: &Triage| (t.screener.decide(&acct, std::slice::from_ref(&ann)).map(|d| d.1), t.screener.decide(&acct, std::slice::from_ref(&bob)).map(|d| d.1));
    assert_eq!(decided(&t), (None, Some(screener::Decision::Out)));

    t.unblock_threads(&[key(PERSONAL, "th")], MailClass::Important, NOW);
    assert_eq!(decided(&t), (None, Some(screener::Decision::In { class: MailClass::Important })));
    assert!(all_state(&t).1.iter().all(|(_, l)| l.contains(&Label::Inbox) && !l.contains(&Label::ScreenedOut)));
    t.undo(NOW).unwrap();
    assert_eq!(all_state(&t), blocked);

    let mut next = from("ann@studio.example", "th", false, NOW);
    next.message.id = "next".into();
    deliver(&mut t, &mut g, next, NOW);
    t.screen_in_threads(&[key(PERSONAL, "th")], MailClass::Important, NOW);
    assert_eq!(decided(&t), (Some(screener::Decision::In { class: MailClass::Important }), Some(screener::Decision::Out)));
}

/// Unblocking a sender brings back no mail of theirs that is in Trash or Spam (D248).
#[test]
fn tri_48_unblock_leaves_deleted_mail_where_it_is() {
    let mut t = triage();
    let mut g = Gmail::default();
    for (th, d) in [("k1", NOW - 2 * MIN), ("k2", NOW - MIN)] {
        deliver(&mut t, &mut g, msg(PERSONAL, th, &format!("{th}-m"), "kate@friend.example", "Dinner on Friday?", d), NOW);
    }
    let (sender, acct) = (SenderKey::Address("kate@friend.example".into()), PERSONAL.into());
    t.screen_out(&acct, &sender, NOW);
    t.act(TriageAction::Trash, &[key(PERSONAL, "k1")], NOW);
    drain(&mut t, &mut g, NOW);
    let before = g.get(PERSONAL, "k1-m");
    t.screen_in(&acct, &sender, MailClass::Important, NOW);
    drain(&mut t, &mut g, NOW);
    let now = g.get(PERSONAL, "k1-m");
    assert!(now.contains(&Label::Trash) && !now.contains(&Label::Inbox) && !now.contains(&Label::ScreenedOut), "{now:?}");
    assert!(g.has(PERSONAL, "k2-m", &Label::Inbox), "the other comes back");
    t.undo(NOW);
    drain(&mut t, &mut g, NOW);
    assert_eq!(g.get(PERSONAL, "k1-m"), before);
}

/// A deleted message puts no conversation in the Screener or in the band, and mail
/// that arrives in Spam or Trash isn't announced (D249).
#[test]
fn tri_24_a_deleted_message_decides_no_list() {
    let mut t = triage();
    let mut g = Gmail::default();
    let k = key(PERSONAL, "k1");
    for (id, d) in [("a", NOW - 2 * MIN), ("b", NOW - MIN)] {
        deliver(&mut t, &mut g, msg(PERSONAL, "k1", id, "kate@friend.example", "Dinner on Friday?", d), NOW);
    }
    let set = |t: &mut Triage, id: &str, add: &[Label], remove: &[Label]| {
        t.inbox.apply_delta(&PERSONAL.into(), &fini_core::triage::LabelDelta { message: id.into(), add: add.iter().cloned().collect(), remove: remove.iter().cloned().collect() });
    };
    let classes = |c: MailClass| MailClass::ALL.into_iter().filter(|o| *o != c).map(Label::Class).collect::<Vec<_>>();
    set(&mut t, "a", &[Label::Inbox, Label::Class(MailClass::Important)], &[classes(MailClass::Important), vec![Label::Screener]].concat());
    set(&mut t, "b", &[Label::Inbox, Label::Trash, Label::Screener, Label::Class(MailClass::Critical)], &classes(MailClass::Critical));
    assert_eq!(t.inbox.thread_class(&k), Some(MailClass::Important));
    assert!(!t.inbox.in_screener(&k));
    assert_eq!(t.inbox.sidebar_counts(&AccountFilter::All).critical, 0);
    set(&mut t, "a", &[Label::Screener], &[]);
    assert!(t.inbox.in_screener(&k), "by the message that counts");

    for (id, l) in [("s", Label::Spam), ("d", Label::Trash)] {
        let mut m = important(DEVERGE, id, NOW);
        m.message.labels.insert(l);
        assert!(t.ingest(m, NOW).notification.is_none());
    }
    assert!(t.ingest(important(DEVERGE, "n", NOW), NOW).notification.is_some());
}
