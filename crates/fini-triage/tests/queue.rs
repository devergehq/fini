//! Optimistic queue, retry, revert and bulk batching: REQ-TRI-24, REQ-TRI-34.

mod common;
use common::*;
use fini_core::{Label, TriageAction};
use fini_triage::*;

#[test]
fn tri_24_offline_actions_apply_at_once_wait_and_drain_on_reconnect() {
    let mut t = triage();
    let mut g = Gmail::default();
    for i in 0..6 {
        deliver(&mut t, &mut g, important(DEVERGE, &format!("t{i}"), NOW - i * MIN), NOW);
    }
    drain(&mut t, &mut g, NOW);
    g.offline = true;
    let five: Vec<ThreadKey> = (0..5).map(|i| key(DEVERGE, &format!("t{i}"))).collect();
    for k in &five {
        t.act(TriageAction::Done, std::slice::from_ref(k), NOW);
    }
    assert_eq!(t.display_order(), vec![key(DEVERGE, "t5")], "removed at once");
    let r = t.sync_queue(NOW, &mut g, 50);
    assert!(r.offline);
    assert_eq!(t.queue.waiting_text().as_deref(), Some("5 changes waiting"));
    for i in 0..5 {
        assert!(g.has(DEVERGE, &format!("t{i}-m"), &Label::Inbox), "nothing reached Gmail while offline");
    }
    g.offline = false;
    drain(&mut t, &mut g, NOW + 1000);
    assert_eq!(t.queue.waiting_text(), None);
    for i in 0..5 {
        assert!(!g.has(DEVERGE, &format!("t{i}-m"), &Label::Inbox), "t{i} done in Gmail");
    }
}

#[test]
fn tri_24_transient_failures_retry_and_a_403_reverts_with_a_banner() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(DEVERGE, "ok", NOW - MIN), NOW);
    deliver(&mut t, &mut g, important(DEVERGE, "no", NOW), NOW);
    drain(&mut t, &mut g, NOW);

    // A 503 then success: retried after backoff, applied once.
    g.script.push_back(Err(ProviderError::Transient("503".into())));
    t.act(TriageAction::Done, &[key(DEVERGE, "ok")], NOW);
    let r = t.sync_queue(NOW, &mut g, 10);
    assert_eq!(r.retried, 1);
    assert!(g.has(DEVERGE, "ok-m", &Label::Inbox));
    assert_eq!(t.sync_queue(NOW + 10, &mut g, 10).calls, 0, "waits for its backoff");
    drain(&mut t, &mut g, NOW);
    assert!(!g.has(DEVERGE, "ok-m", &Label::Inbox));
    assert!(t.banners.is_empty());

    // A forced 403: the row comes back and an error banner shows.
    g.forbidden.insert("no-m".into());
    t.act(TriageAction::Done, &[key(DEVERGE, "no")], NOW);
    assert!(!t.display_order().contains(&key(DEVERGE, "no")));
    drain(&mut t, &mut g, NOW);
    assert!(t.display_order().contains(&key(DEVERGE, "no")), "reverted");
    assert_eq!(t.banners, vec!["Couldn't apply Done to 1 thread: the server refused it (403)".to_string()]);
    assert!(g.has(DEVERGE, "no-m", &Label::Inbox));
    assert_eq!(t.queue.waiting_text(), None);
}

/// A change that must wait holds up the later changes of its own account, in their
/// order, and nobody else's.
#[test]
fn tri_24_a_change_that_waits_holds_up_its_own_account_only() {
    let mut t = triage();
    let mut g = Gmail::default();
    for a in [DEVERGE, PERSONAL] {
        deliver(&mut t, &mut g, important(a, "one", NOW), NOW);
        deliver(&mut t, &mut g, important(a, "two", NOW), NOW);
    }
    drain(&mut t, &mut g, NOW);
    g.script.push_back(Err(ProviderError::Transient("503".into())));
    for (a, th) in [(DEVERGE, "one"), (DEVERGE, "two"), (PERSONAL, "one")] {
        t.act(TriageAction::Done, &[key(a, th)], NOW);
    }
    let r = t.sync_queue(NOW, &mut g, 10);
    assert_eq!((r.calls, r.retried, r.applied_batches), (2, 1, 1));
    assert!(!g.has(PERSONAL, "one-m", &Label::Inbox), "the other account's went");
    assert!(g.has(DEVERGE, "one-m", &Label::Inbox) && g.has(DEVERGE, "two-m", &Label::Inbox), "both wait");
    assert!(t.queue.next_due_ms().is_some_and(|due| due > NOW), "nothing is due before the first");
    drain(&mut t, &mut g, NOW);
    assert!(!g.has(DEVERGE, "one-m", &Label::Inbox) && !g.has(DEVERGE, "two-m", &Label::Inbox));
}

/// An account that takes no changes for now (D245) gets them as soon as it does, in
/// their order: no try is counted, so none waits for a backoff. The others' go on.
#[test]
fn tri_24_changes_wait_for_an_account_that_takes_none_now() {
    let mut t = triage();
    let mut g = Gmail::default();
    for a in [DEVERGE, PERSONAL] {
        deliver(&mut t, &mut g, important(a, "one", NOW), NOW);
        deliver(&mut t, &mut g, important(a, "two", NOW), NOW);
    }
    drain(&mut t, &mut g, NOW);
    for a in [DEVERGE, PERSONAL] {
        t.act(TriageAction::Done, &[key(a, "one")], NOW);
        t.act(TriageAction::Done, &[key(a, "two")], NOW);
    }
    g.script.push_back(Err(ProviderError::NotNow));
    let r = t.sync_queue(NOW, &mut g, 100);
    assert_eq!((r.applied_batches, r.retried, r.rejections.len()), (2, 0, 0));
    assert!(g.has(DEVERGE, "one-m", &Label::Inbox) && g.has(DEVERGE, "two-m", &Label::Inbox));
    assert!(!g.has(PERSONAL, "one-m", &Label::Inbox) && !g.has(PERSONAL, "two-m", &Label::Inbox));
    assert_eq!(t.queue.waiting_changes(), 2);
    let r = t.sync_queue(NOW, &mut g, 100);
    assert_eq!((r.applied_batches, r.offline), (2, false), "at the same moment");
    assert!(!g.has(DEVERGE, "one-m", &Label::Inbox) && !g.has(DEVERGE, "two-m", &Label::Inbox));
    assert!(t.banners.is_empty());
}

#[test]
fn tri_34_bulk_done_of_3000_threads_batches_retries_429_and_reports_progress() {
    let mut t = triage();
    let mut g = Gmail::default();
    for i in 0..3000 {
        deliver(&mut t, &mut g, marketing(DEVERGE, &format!("m{i}"), NOW - i), NOW);
    }
    let mut now = drain(&mut t, &mut g, NOW);
    t.go_to(GoTo::Other);
    t.go_to(GoTo::Other);
    t.go_to(GoTo::Other);
    let c = t.prepare_mark_all_done(false);
    assert_eq!(c.threads.len(), 3000);
    t.confirm_mark_all_done(c, now);
    let calls_before = g.calls;
    g.rate_limit_every = Some(2);
    let mut seen = vec![];
    let mut rate_limited = 0;
    for _ in 0..1000 {
        if t.queue.is_idle() {
            break;
        }
        if let Some(p) = t.queue.progress().first() {
            seen.push((p.applied, p.total));
        }
        if let Some(due) = t.queue.next_due_ms() {
            now = now.max(due);
        }
        rate_limited += t.sync_queue(now, &mut g, 1).rate_limited;
    }
    assert!(t.queue.is_idle(), "every batch applied in the end");
    assert!(rate_limited > 0, "the mock did return 429s");
    assert!(g.max_ids_in_a_call <= 1000);
    assert_eq!(g.calls - calls_before, 3 + rate_limited, "three batches of 1,000, each 429 retried once");
    assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0), "progress only moves forward");
    assert!(seen.iter().all(|(_, total)| *total == 3000));
    assert!(seen.iter().any(|(a, _)| *a == 1000) && seen.iter().any(|(a, _)| *a == 2000), "{seen:?}");
    for i in 0..3000 {
        assert!(!g.has(DEVERGE, &format!("m{i}-m"), &Label::Inbox));
    }
    assert!(t.banners.is_empty());
}

/// An account made Local only (REQ-TRI-47, D207): what waits for it goes without
/// Fini's labels. A change of nothing else goes away, the others keep their order,
/// a refusal still puts the whole action back, and other accounts are not touched.
#[test]
fn tri_47_waiting_changes_lose_fini_labels_and_keep_their_order() {
    let mut t = triage();
    let mut g = Gmail::default();
    for th in ["mute", "class", "star"] {
        deliver(&mut t, &mut g, important(DEVERGE, th, NOW), NOW);
        deliver(&mut t, &mut g, important(PERSONAL, th, NOW), NOW);
    }
    drain(&mut t, &mut g, NOW);
    let before = g.labels.clone();
    for a in [DEVERGE, PERSONAL] {
        t.act(TriageAction::Reclassify(fini_core::MailClass::Marketing), &[key(a, "class")], NOW);
        t.act(TriageAction::Mute, &[key(a, "mute")], NOW);
        t.act(TriageAction::ToggleStar, &[key(a, "star")], NOW);
        t.act(TriageAction::MoveToInbox, &[key(a, "mute")], NOW);
    }
    assert_eq!((t.queue.pending_batches(), t.queue.waiting_changes()), (8, 8));
    let mut account = t.inbox.account(&DEVERGE.into()).unwrap().account.clone();
    account.state_storage = fini_core::StateStorage::LocalOnly;
    t.set_account(&DEVERGE.into(), account);
    assert_eq!((t.queue.pending_batches(), t.queue.waiting_changes()), (7, 7), "the class alone goes away");
    let kept = t.take_unsaved().remove(&DEVERGE.into()).expect("saved here instead").labels;
    assert_eq!(kept.iter().map(|m| m.as_str()).collect::<Vec<_>>(), ["class-m", "mute-m"]);

    // The first change left for this account, "INBOX off", is refused.
    g.script.push_back(Err(ProviderError::Rejected { status: 403, message: "Forbidden".into() }));
    t.sync_queue(NOW, &mut g, 1);
    assert!(!t.inbox.any_label(&key(DEVERGE, "mute"), &Label::Muted), "the whole mute is put back");
    drain(&mut t, &mut g, NOW);
    assert!(g.has(DEVERGE, "mute-m", &Label::Inbox));
    assert!(g.has(DEVERGE, "star-m", &Label::Starred));
    let fini = |ls: &std::collections::BTreeSet<Label>| ls.iter().filter(|l| fini_core::label::is_fini_name(&l.name())).cloned().collect::<Vec<_>>();
    for id in ["mute-m", "class-m", "star-m"] {
        assert_eq!(fini(&g.get(DEVERGE, id)), fini(&before[&(DEVERGE.to_string(), id.to_string())]), "{id}");
    }
    assert!(g.has(PERSONAL, "mute-m", &Label::Muted) && g.has(PERSONAL, "class-m", &Label::Class(fini_core::MailClass::Marketing)));
}

/// What waits comes back after a quit in its order (D242): without what the sink
/// took since, before what waits already, and with numbers that go on rising.
#[test]
fn tri_24_waiting_changes_come_back_in_order_and_only_once() {
    let mut t = triage();
    let mut g = Gmail::default();
    for th in ["a", "b", "c", "d"] {
        deliver(&mut t, &mut g, important(DEVERGE, th, NOW), NOW);
    }
    assert!(!t.queue.is_idle() && t.queue.to_keep(&DEVERGE.into()).is_empty(), "sorting is worked out again");
    drain(&mut t, &mut g, NOW);
    for th in ["a", "b", "c"] {
        t.act(TriageAction::Done, &[key(DEVERGE, th)], NOW);
    }
    t.undo(NOW);
    let kept = t.queue.to_keep(&DEVERGE.into());
    let ids = |k: &[Kept]| k.iter().map(|k| k.ids[0].0.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&kept), ["a-m", "b-m", "c-m", "c-m"]);
    assert!(t.queue.to_keep(&PERSONAL.into()).is_empty());

    let mut next = triage();
    deliver(&mut next, &mut g, important(DEVERGE, "d", NOW), NOW);
    next.act(TriageAction::Done, &[key(DEVERGE, "d")], NOW);
    next.queue.put_back(&DEVERGE.into(), kept.clone(), kept[0].number);
    let now = next.queue.to_keep(&DEVERGE.into());
    assert_eq!(ids(&now), ["b-m", "c-m", "c-m", "d-m"], "the first was taken");
    assert!(now.windows(2).all(|w| w[0].number < w[1].number), "{now:?}");
    drain(&mut next, &mut g, NOW);
    assert!(next.queue.is_idle() && next.queue.waiting_changes() == 0);
    let inbox = |th: &str| g.has(DEVERGE, &format!("{th}-m"), &Label::Inbox);
    assert_eq!([inbox("a"), inbox("b"), inbox("c"), inbox("d")], [true, false, true, false]);

    // With nothing put back, a new change is still newer than the last one taken.
    let mut later = triage();
    later.queue.put_back(&DEVERGE.into(), vec![], 900);
    deliver(&mut later, &mut g, important(DEVERGE, "d", NOW), NOW);
    later.act(TriageAction::ToggleStar, &[key(DEVERGE, "d")], NOW);
    assert!(later.queue.to_keep(&DEVERGE.into())[0].number > 900);
    later.queue.drop_account(&DEVERGE.into());
    assert!(later.queue.is_idle() && later.queue.waiting_changes() == 0);
}

/// Waiting changes as the first version that kept them wrote them (D242, D250).
#[test]
fn plt_15_waiting_changes_of_earlier_versions_are_read() {
    let text = r#"[{"number":7,"ids":["18c1","18c2"],"add":["Fini/Important"],"remove":["INBOX"]}]"#;
    let kept: Vec<fini_triage::queue::Kept> = serde_json::from_str(text).expect("the changes");
    assert_eq!((kept[0].number, kept[0].ids.len(), kept[0].add[0].as_str(), kept[0].remove[0].as_str()), (7, 2, "Fini/Important", "INBOX"));
}

/// Which class a thread has after a refusal, by what its messages have without the change.
#[test]
fn tri_24_a_refused_class_goes_only_if_it_is_the_one_refused() {
    use fini_core::MailClass::{self, *};
    let of = |t: &Triage| t.inbox.thread(&key(DEVERGE, "t")).unwrap().class_override;
    // Before the change; then for each message its class, and whether it was refused.
    type Case<'a> = (&'a str, &'a [(&'a str, &'a [MailClass], bool)], Option<MailClass>);
    let cases: [Case; 6] = [
        ("all of it", &[("t-m", &[Important], true), ("t-2", &[Critical], true)], None),
        ("one of two", &[("t-m", &[Important], true), ("t-2", &[Marketing], false)], None),
        ("a new message", &[("t-m", &[Marketing], false), ("t-2", &[], true)], Some(Marketing)),
        ("mail that never had one", &[("t-m", &[], true), ("t-2", &[], true)], None),
        ("an older change", &[("t-m", &[Important, Marketing], true)], Some(Marketing)),
        ("nothing", &[("t-m", &[Important], false)], Some(Marketing)),
    ];
    for (what, messages, want) in cases {
        let mut t = triage();
        let mut g = Gmail::default();
        deliver(&mut t, &mut g, important(DEVERGE, "t", NOW), NOW);
        t.reclassify(&key(DEVERGE, "t"), Marketing, false, NOW);
        drain(&mut t, &mut g, NOW);
        let now: Vec<_> = messages.iter().map(|(id, c, refused)| (fini_core::MessageId::new(*id), c.iter().map(|c| Label::Class(*c)).collect(), *refused)).collect();
        assert_eq!(t.class_refused(&key(DEVERGE, "t"), &now), want.is_none(), "{what}");
        assert_eq!(of(&t), want, "{what}");
    }
}

/// The user's earlier class is kept for a refusal only while a change may still be refused.
#[test]
fn tri_24_an_earlier_class_is_kept_while_changes_wait() {
    use fini_core::MailClass::*;
    let (me, k) = (DEVERGE.into(), key(DEVERGE, "t"));
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(DEVERGE, "t", NOW), NOW);
    t.reclassify(&k, Marketing, false, NOW);
    t.reclassify(&k, Critical, false, NOW);
    assert_eq!(t.snapshot_account(&me).earlier.len(), 1);
    t.all_answered(&me);
    assert!(t.keeps_earlier(&me), "both changes wait");
    drain(&mut t, &mut g, NOW);
    t.take_unsaved();
    t.all_answered(&me);
    assert!(!t.keeps_earlier(&me) && t.take_unsaved()[&me].decisions, "gone, and saved so");
    t.all_answered(&me);
    assert!(t.take_unsaved().is_empty());
}

/// A refusal is about the mail. The thread's own class is back; what the user decided about
/// the sender stays and holds for their later mail (D256).
#[test]
fn tri_24_a_refusal_leaves_what_the_user_decided_about_a_sender() {
    use fini_core::MailClass::*;
    use fini_triage::screener::Decision;
    let sender = fini_rules::SenderKey::Address("never.seen@new.example".into());
    let me: fini_core::AccountId = PERSONAL.into();
    let plain = |th: &str| msg(PERSONAL, th, &format!("{th}-m"), "never.seen@new.example", "Hello there", NOW);
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, plain("a"), NOW);
    drain(&mut t, &mut g, NOW);
    let in_screener = |t: &Triage, th: &str| t.inbox.view_threads(&View::Screener, &AccountFilter::All).contains(&key(PERSONAL, th));
    g.forbidden.insert("a-m".into());

    t.screen_out(&me, &sender, NOW);
    assert!(!in_screener(&t, "a"));
    drain(&mut t, &mut g, NOW);
    assert!(in_screener(&t, "a"), "the mail is back");
    assert_eq!(t.screener.account(&me).unwrap().decision(&sender), Some(Decision::Out));
    deliver(&mut t, &mut g, plain("b"), NOW);
    assert!(t.inbox.any_label(&key(PERSONAL, "b"), &Label::ScreenedOut), "later mail stays out");

    t.screen_in(&me, &sender, Important, NOW);
    drain(&mut t, &mut g, NOW);
    assert!(in_screener(&t, "a"));
    g.forbidden.clear();
    t.screen_in(&me, &sender, Important, NOW);
    drain(&mut t, &mut g, NOW);
    assert!(!in_screener(&t, "a") && !g.has(PERSONAL, "a-m", &Label::Screener), "pressed again, it goes");

    // A class the user gave the thread, then another lane for the sender, refused.
    t.reclassify(&key(PERSONAL, "a"), Notification, false, NOW);
    drain(&mut t, &mut g, NOW);
    g.forbidden.insert("a-m".into());
    t.move_sender(&me, &sender, Marketing, NOW);
    drain(&mut t, &mut g, NOW);
    assert_eq!(t.inbox.thread(&key(PERSONAL, "a")).unwrap().class_override, Some(Notification), "the thread's own class");
    assert_eq!(t.pipeline.memory.get(&me, &sender), Some(Marketing));
}

/// A change the person makes says so, and what Fini queues by itself does not (D246).
#[test]
fn tri_24_only_the_persons_changes_are_pressed() {
    use fini_core::ids::{AccountId, MessageId};
    use std::collections::BTreeSet;
    #[derive(Default)]
    struct Pressed(Vec<bool>);
    impl LabelSink for Pressed {
        fn batch_modify(&mut self, _: &AccountId, _: &[MessageId], _: &BTreeSet<Label>, _: &BTreeSet<Label>) -> Result<(), ProviderError> {
            unreachable!()
        }
        fn take(&mut self, b: &Batch) -> Result<(), ProviderError> {
            self.0.push(b.pressed);
            Ok(())
        }
    }
    fn queued(t: &mut Triage) -> Vec<bool> {
        let mut p = Pressed::default();
        t.sync_queue(NOW, &mut p, usize::MAX);
        p.0
    }
    let mut t = triage();
    let k = key(DEVERGE, "t");
    t.ingest(important(DEVERGE, "t", NOW), NOW);
    assert_eq!(queued(&mut t), [false], "sorted");
    t.act(TriageAction::ToggleStar, std::slice::from_ref(&k), NOW);
    assert_eq!(queued(&mut t), [true], "Star");
    t.undo(NOW);
    assert_eq!(queued(&mut t), [true], "Undo");
    t.redo(NOW);
    assert_eq!(queued(&mut t), [true], "Redo");
    t.act(TriageAction::Snooze { until_ms: NOW + 1 }, std::slice::from_ref(&k), NOW);
    assert_eq!(queued(&mut t), [true], "Snooze");
    assert_eq!(t.wake_snoozed(NOW + 1), [k]);
    assert_eq!(queued(&mut t), [false], "snoozed mail that is due");
}
