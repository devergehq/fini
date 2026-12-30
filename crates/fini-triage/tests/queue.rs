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
