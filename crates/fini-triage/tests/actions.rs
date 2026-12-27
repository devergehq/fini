//! Triage actions: REQ-TRI-15, 20, 21, 22, 23, 25, 26, 27, 42.

mod common;
use common::*;
use fini_core::{Label, MailClass, TriageAction, UndoEntry};
use fini_rules::Stage;
use fini_triage::*;

#[test]
fn tri_15_reclassify_moves_thread_and_always_teaches_the_sender_at_stage_3() {
    let mut t = triage();
    let mut g = Gmail::default();
    let newsletter = |id: &str, thread: &str, d| {
        msg(DEVERGE, thread, id, "editor@substack-like.example", "Issue", d).h("List-Unsubscribe", "<mailto:u@x>")
    };
    deliver(&mut t, &mut g, newsletter("n1", "nl", NOW - MIN), NOW);
    assert_eq!(t.inbox.thread_class(&key(DEVERGE, "nl")), Some(MailClass::Notification));
    t.reclassify(&key(DEVERGE, "nl"), MailClass::Marketing, true, NOW);
    // Moved in the same update (the next frame renders this list).
    assert!(t.inbox.view_threads(&View::OtherMarketing, &AccountFilter::All).contains(&key(DEVERGE, "nl")));
    assert!(!t.inbox.view_threads(&View::OtherNotifications, &AccountFilter::All).contains(&key(DEVERGE, "nl")));
    // The next message from that sender, in a new thread, is Marketing at stage 3.
    let out = deliver(&mut t, &mut g, newsletter("n2", "nl2", NOW), NOW);
    assert_eq!(out.class, MailClass::Marketing);
    let meta = t.inbox.meta(&MessageKey { account: DEVERGE.into(), message: "n2".into() }).unwrap();
    assert_eq!(meta.classification.stage, Stage::SenderMemory);
    // Undo removes the memory entry as well as the override.
    t.undo(NOW); // undoes nothing about n2; it undoes the reclassify
    let out = deliver(&mut t, &mut g, newsletter("n3", "nl3", NOW + MIN), NOW);
    assert_eq!(out.class, MailClass::Notification);
}

#[test]
fn tri_20_done_removes_inbox_on_provider_and_selects_the_thread_below() {
    let mut t = triage();
    let mut g = Gmail::default();
    for i in 0..3 {
        let mut it = important(DEVERGE, &format!("t{i}"), NOW - i * MIN);
        let mut second = it.clone();
        second.message.id = format!("t{i}-b").into();
        second.message.date_ms -= 30_000;
        g.deliver(&second.message);
        t.ingest(second, NOW);
        it.message.id = format!("t{i}-a").into();
        deliver(&mut t, &mut g, it, NOW);
    }
    drain(&mut t, &mut g, NOW);
    let order = t.display_order();
    t.select(&order[1]);
    t.done_selected(NOW).unwrap();
    assert!(!t.display_order().contains(&order[1]), "removed from the list at once");
    assert_eq!(t.ui.selected.as_ref(), Some(&order[2]), "the thread below is selected");
    drain(&mut t, &mut g, NOW);
    for id in ["t1-a", "t1-b"] {
        let l = g.get(DEVERGE, id);
        assert!(!l.contains(&Label::Inbox), "{id} still in INBOX on the provider");
    }
    assert!(g.has(DEVERGE, "t0-a", &Label::Inbox));
    // Done on the last thread selects the one above.
    t.done_selected(NOW);
    assert_eq!(t.ui.selected.as_ref(), Some(&order[0]));
}

#[test]
fn tri_21_snooze_returns_the_thread_to_the_top_when_due() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(DEVERGE, "old", NOW - 60 * MIN), NOW);
    deliver(&mut t, &mut g, important(DEVERGE, "new", NOW - MIN), NOW);
    t.snooze(&key(DEVERGE, "old"), SnoozePreset::Custom(NOW + 2 * MIN), NOW);
    drain(&mut t, &mut g, NOW);
    assert!(!t.display_order().contains(&key(DEVERGE, "old")));
    assert!(g.has(DEVERGE, "old-m", &Label::Snoozed));
    assert!(!g.has(DEVERGE, "old-m", &Label::Inbox));
    assert!(t.inbox.view_threads(&View::Snoozed, &AccountFilter::All).contains(&key(DEVERGE, "old")));
    assert!(t.wake_snoozed(NOW + MIN).is_empty(), "not due yet");
    let woke = t.wake_snoozed(NOW + 2 * MIN);
    assert_eq!(woke, vec![key(DEVERGE, "old")]);
    assert_eq!(t.display_order()[0], key(DEVERGE, "old"), "back at the top of its view");
    drain(&mut t, &mut g, NOW + 2 * MIN);
    assert!(g.has(DEVERGE, "old-m", &Label::Inbox));
    assert!(!g.has(DEVERGE, "old-m", &Label::Snoozed));

    // Launch after the due time: the restored due time returns the thread.
    t.snooze(&key(DEVERGE, "new"), SnoozePreset::Custom(NOW + 10 * MIN), NOW);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.json");
    t.save(&path).unwrap();
    let mut relaunched = triage();
    relaunched.load(&path).unwrap();
    let mut cached = important(DEVERGE, "new", NOW - MIN);
    cached.message.labels.remove(&Label::Inbox);
    cached.message.labels.insert(Label::Snoozed);
    relaunched.hydrate(cached);
    assert_eq!(relaunched.wake_snoozed(NOW + 60 * MIN), vec![key(DEVERGE, "new")]);
    assert_eq!(relaunched.display_order()[0], key(DEVERGE, "new"));
}

#[test]
fn tri_21_snooze_presets() {
    // 2027-01-13 (a Wednesday) 10:15 UTC, in UTC+11 (Sydney summer) = 21:15 local.
    let now = 1_799_835_300_000;
    let tz = 11 * 60;
    let local = |ms: i64| ms + tz as i64 * MIN;
    let day = |ms: i64| local(ms).div_euclid(DAY);
    let hour = |ms: i64| local(ms).rem_euclid(DAY) / (60 * MIN);
    let later = SnoozePreset::LaterToday.due_ms(now, tz);
    assert!(later >= now + 3 * 60 * MIN && later < now + 4 * 60 * MIN);
    assert_eq!(local(later).rem_euclid(60 * MIN), 0, "on the hour");
    let tomorrow = SnoozePreset::TomorrowMorning.due_ms(now, tz);
    assert_eq!((day(tomorrow) - day(now), hour(tomorrow)), (1, 8));
    let next_week = SnoozePreset::NextWeek.due_ms(now, tz);
    assert_eq!((day(next_week) + 3).rem_euclid(7), 0, "a Monday");
    assert_eq!(hour(next_week), 8);
    assert!(next_week > now && next_week - now <= 7 * DAY);
    assert_eq!(SnoozePreset::Custom(now + 5).due_ms(now, tz), now + 5);
    assert_eq!(SnoozePreset::MENU.map(|p| p.label()), ["Later today", "Tomorrow morning", "Next week"]);
}

#[test]
fn tri_22_star_moves_a_notification_thread_to_important_and_back() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, notification(DEVERGE, "n", NOW), NOW);
    t.act(TriageAction::ToggleStar, &[key(DEVERGE, "n")], NOW);
    drain(&mut t, &mut g, NOW);
    assert!(g.has(DEVERGE, "n-m", &Label::Starred));
    assert!(t.inbox.view_threads(&View::Important, &AccountFilter::All).contains(&key(DEVERGE, "n")));
    assert!(!t.inbox.view_threads(&View::OtherNotifications, &AccountFilter::All).contains(&key(DEVERGE, "n")));
    t.act(TriageAction::ToggleStar, &[key(DEVERGE, "n")], NOW);
    drain(&mut t, &mut g, NOW);
    assert!(!g.has(DEVERGE, "n-m", &Label::Starred));
    assert!(t.inbox.view_threads(&View::OtherNotifications, &AccountFilter::All).contains(&key(DEVERGE, "n")));
}

#[test]
fn tri_23_muted_thread_stays_out_unless_a_reply_is_critical() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(DEVERGE, "th", NOW - 10 * MIN), NOW);
    t.act(TriageAction::Mute, &[key(DEVERGE, "th")], NOW);
    drain(&mut t, &mut g, NOW);
    assert!(!g.has(DEVERGE, "th-m", &Label::Inbox));
    // A new reply at the next sync: Fini removes INBOX.
    let reply = { let mut r = important(DEVERGE, "th", NOW - 5 * MIN); r.message.id = "th-r".into(); r };
    deliver(&mut t, &mut g, reply, NOW);
    drain(&mut t, &mut g, NOW);
    assert!(!g.has(DEVERGE, "th-r", &Label::Inbox), "Fini removed INBOX on the provider");
    for v in [View::Important, View::Other, View::Screener] {
        let l = t.inbox.list(&v, &AccountFilter::All);
        assert!(l.rows.iter().chain(l.band.iter().flat_map(|b| b.rows.iter())).all(|r| r.key != key(DEVERGE, "th")), "{v:?}");
    }
    assert!(t.inbox.view_threads(&View::Muted, &AccountFilter::All).contains(&key(DEVERGE, "th")));
    // A critical reply does appear, in the Critical band.
    let crit = { let mut c = critical(DEVERGE, "th", NOW); c.message.id = "th-c".into(); c };
    deliver(&mut t, &mut g, crit, NOW);
    drain(&mut t, &mut g, NOW);
    assert!(g.has(DEVERGE, "th-c", &Label::Inbox));
    assert!(t.list().band.unwrap().rows.iter().any(|r| r.key == key(DEVERGE, "th")));
}

/// What keeps an invite's own banner and badge back (REQ-SET-28, D185).
#[test]
fn set_28_blocked_and_muted_mail_is_quiet_unless_the_inbox_takes_it() {
    let mut t = triage();
    let mut g = Gmail::default();
    let mut quiet = |t: &mut Triage, id: &str, mut it: fini_rules::MailItem| {
        it.message.id = id.into();
        deliver(t, &mut g, it, NOW).quiet
    };
    assert!(!quiet(&mut t, "m1", important(DEVERGE, "th", NOW)));
    t.act(TriageAction::Mute, &[key(DEVERGE, "th")], NOW);
    assert!(quiet(&mut t, "m2", important(DEVERGE, "th", NOW)), "muted");
    assert!(!quiet(&mut t, "m3", critical(DEVERGE, "th", NOW)), "the inbox takes critical mail");
    let other = |th: &str| msg(DEVERGE, th, "x", "sam@elsewhere.example", "Lunch", NOW);
    assert!(!quiet(&mut t, "b1", other("b1")));
    t.screen_out(&DEVERGE.into(), &fini_rules::SenderKey::Address("sam@elsewhere.example".into()), NOW);
    assert!(quiet(&mut t, "b2", other("b2")), "blocked");
    // Kept out by another of the user's Macs, or by a Gmail filter, before this one saw it.
    let mut elsewhere = other("b3");
    elsewhere.message.labels.remove(&Label::Inbox);
    assert!(quiet(&mut t, "b3", elsewhere), "blocked, and never in the inbox");
}

#[test]
fn tri_25_undo_reverses_actions_across_accounts_in_fini_and_gmail() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(PERSONAL, "a", NOW - 3 * MIN).h("X-Seed", "1"), NOW);
    deliver(&mut t, &mut g, notification(DEVERGE, "b", NOW - 2 * MIN), NOW);
    deliver(&mut t, &mut g, notification(CLIENT, "c", NOW - MIN), NOW);
    drain(&mut t, &mut g, NOW);
    let snapshot = |t: &Triage, g: &Gmail| {
        (
            [(PERSONAL, "a"), (DEVERGE, "b"), (CLIENT, "c")].map(|(a, th)| t.inbox.thread_messages_cloned(&key(a, th))[0].labels.clone()),
            [(PERSONAL, "a-m"), (DEVERGE, "b-m"), (CLIENT, "c-m")].map(|(a, id)| g.get(a, id)),
            t.inbox.thread_class(&key(CLIENT, "c")),
        )
    };
    let before = snapshot(&t, &g);
    t.act(TriageAction::Done, &[key(PERSONAL, "a")], NOW);
    t.act(TriageAction::ToggleStar, &[key(DEVERGE, "b")], NOW);
    t.reclassify(&key(CLIENT, "c"), MailClass::Critical, false, NOW);
    drain(&mut t, &mut g, NOW);
    assert_ne!(snapshot(&t, &g), before);
    let mut toasts = vec![];
    for _ in 0..3 {
        let (toast, other) = t.undo(NOW).unwrap();
        assert!(other.is_none());
        toasts.push(toast.text);
    }
    drain(&mut t, &mut g, NOW);
    assert_eq!(snapshot(&t, &g), before, "Fini and Gmail both restored");
    assert_eq!(toasts, vec!["Undid Reclassified as Critical (1 message)", "Undid Star (1 message)", "Undid Done (1 message)"]);
    assert!(t.undo(NOW).is_none());

    // At least the last 50 actions are kept; non-triage entries share the stack.
    for i in 0..60 {
        t.act(TriageAction::ToggleStar, &[key(PERSONAL, "a")], NOW + i);
    }
    assert_eq!(t.undo_len(), 50);
    t.push_undo(UndoEntry::DiscardedDraft { account: PERSONAL.into(), draft: "d1".into() });
    let (toast, other) = t.undo(NOW).unwrap();
    assert_eq!(toast.text, "Draft restored");
    assert!(matches!(other, Some(UndoEntry::DiscardedDraft { .. })), "handed back to compose");
}

#[test]
fn tri_26_toast_names_the_action_and_undo_key_for_five_seconds() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(DEVERGE, "x", NOW), NOW);
    let toast = t.act(TriageAction::Done, &[key(DEVERGE, "x")], NOW);
    assert_eq!(toast.text, "Done · U to undo");
    assert!(toast.visible_ms >= 5000);
    assert!(toast.visible_at(NOW + 4999));
    assert!(!toast.visible_at(NOW + 5000));
    // Undo during that time restores the thread.
    assert!(!t.display_order().contains(&key(DEVERGE, "x")));
    t.undo(NOW + 3000);
    assert!(t.display_order().contains(&key(DEVERGE, "x")));
    // A shorter setting is raised to the five-second minimum.
    t.settings.undo_toast_secs = 2;
    assert_eq!(t.act(TriageAction::ToggleStar, &[key(DEVERGE, "x")], NOW).visible_ms, 5000);
}

#[test]
fn tri_27_mark_all_in_view_done_confirms_and_leaves_the_critical_band() {
    let mut t = triage();
    let mut g = Gmail::default();
    for i in 0..200 {
        deliver(&mut t, &mut g, marketing(DEVERGE, &format!("m{i}"), NOW - i * MIN), NOW);
    }
    t.go_to(GoTo::Other);
    t.go_to(GoTo::Other);
    t.go_to(GoTo::Other);
    assert_eq!(t.ui.view, View::OtherMarketing);
    let c = t.prepare_mark_all_done(false);
    assert_eq!(c.threads.len(), 200);
    assert_eq!(c.prompt(), "Mark all 200 threads in Marketing done?");
    assert_eq!(t.list().rows.len(), 200, "nothing happens before confirmation");
    t.confirm_mark_all_done(c, NOW);
    assert!(t.list().rows.is_empty());

    for i in 0..3 {
        deliver(&mut t, &mut g, critical(DEVERGE, &format!("c{i}"), NOW - i * MIN), NOW);
    }
    for i in 0..10 {
        deliver(&mut t, &mut g, important(DEVERGE, &format!("i{i}"), NOW - i * MIN), NOW);
    }
    t.go_to(GoTo::Important);
    let c = t.prepare_mark_all_done(false);
    assert_eq!(c.threads.len(), 10);
    t.confirm_mark_all_done(c, NOW);
    let l = t.list();
    assert!(l.rows.is_empty());
    assert_eq!(l.band.unwrap().count, 3, "critical threads left");
    // Including the band explicitly clears it too.
    let c = t.prepare_mark_all_done(true);
    assert_eq!(c.threads.len(), 3);
    t.confirm_mark_all_done(c, NOW);
    assert_eq!(t.list().band.unwrap().count, 0);
}

#[test]
fn tri_42_notification_defaults_per_class() {
    let mut t = triage();
    let mut g = Gmail::default();
    let n = deliver(&mut t, &mut g, critical(DEVERGE, "c", NOW), NOW).notification.expect("critical posts");
    assert_eq!((n.account.as_str(), n.sender.as_str(), n.subject.as_str(), n.sound.as_deref()), ("Deverge", "no-reply@accounts.google.com", "Security alert: new sign-in", Some("Glass")));
    assert_eq!(n.thread, key(DEVERGE, "c"), "clicking opens this thread");
    let n = deliver(&mut t, &mut g, important(DEVERGE, "i", NOW), NOW).notification.expect("important posts");
    assert_eq!(n.sound, None, "banner without sound");
    assert!(deliver(&mut t, &mut g, notification(DEVERGE, "n", NOW), NOW).notification.is_none());
    assert!(deliver(&mut t, &mut g, marketing(DEVERGE, "m", NOW), NOW).notification.is_none());
    // Configurable per class and per account.
    t.settings.notify.notification = Alert::Banner;
    assert!(deliver(&mut t, &mut g, notification(DEVERGE, "n2", NOW), NOW).notification.is_some());
    t.settings.notify.per_account.insert(DEVERGE.into(), [Alert::None; 4]);
    assert!(deliver(&mut t, &mut g, critical(DEVERGE, "c2", NOW), NOW).notification.is_none());
}

/// Trash and Report spam are triage actions like Done: Inbox off, TRASH or
/// SPAM on, sent to the provider, undone exactly (REQ-TRI-25).
#[test]
fn trash_and_spam_leave_the_inbox_reach_the_provider_and_undo() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(DEVERGE, "a", NOW - MIN), NOW);
    deliver(&mut t, &mut g, important(DEVERGE, "b", NOW - 2 * MIN), NOW);
    drain(&mut t, &mut g, NOW);
    t.act(TriageAction::Trash, &[key(DEVERGE, "a")], NOW);
    t.act(TriageAction::Spam, &[key(DEVERGE, "b")], NOW);
    let a = &t.inbox.thread_messages_cloned(&key(DEVERGE, "a"))[0].labels;
    assert!(a.contains(&Label::Trash) && !a.contains(&Label::Inbox), "{a:?}");
    let b = &t.inbox.thread_messages_cloned(&key(DEVERGE, "b"))[0].labels;
    assert!(b.contains(&Label::Spam) && !b.contains(&Label::Inbox), "{b:?}");
    drain(&mut t, &mut g, NOW);
    let (ga, gb) = (g.get(DEVERGE, "a-m"), g.get(DEVERGE, "b-m"));
    assert!(ga.contains(&Label::Trash) && !ga.contains(&Label::Inbox), "{ga:?}");
    assert!(gb.contains(&Label::Spam) && !gb.contains(&Label::Inbox), "{gb:?}");
    t.undo(NOW);
    t.undo(NOW);
    drain(&mut t, &mut g, NOW);
    let (ga, gb) = (g.get(DEVERGE, "a-m"), g.get(DEVERGE, "b-m"));
    assert!(!ga.contains(&Label::Trash) && ga.contains(&Label::Inbox), "{ga:?}");
    assert!(!gb.contains(&Label::Spam) && gb.contains(&Label::Inbox), "{gb:?}");
}

/// Redo replays an undone label change and queues it again (REQ-TRI-25). An
/// entry that also changed local state (a reclassify's override) is not
/// redone by replaying labels, and nothing older is redone past it; a new
/// action clears what could be redone.
#[test]
fn redo_replays_label_only_actions_and_stops_at_side_state() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(DEVERGE, "a", NOW - MIN), NOW);
    drain(&mut t, &mut g, NOW);
    assert!(t.redo(NOW).is_none(), "nothing undone yet");
    t.act(TriageAction::Trash, &[key(DEVERGE, "a")], NOW);
    t.undo(NOW);
    let toast = t.redo(NOW).expect("redoable");
    assert_eq!(toast.text, "Redid Moved to Trash");
    drain(&mut t, &mut g, NOW);
    assert!(g.get(DEVERGE, "a-m").contains(&Label::Trash), "redo reached the provider");
    assert!(t.redo(NOW).is_none(), "redo once");
    // Undo the trash again, then undo a reclassify made before it: the
    // reclassify is not redoable, and the trash behind it is not redone first.
    t.undo(NOW);
    t.reclassify(&key(DEVERGE, "a"), MailClass::Marketing, false, NOW);
    assert!(t.redo(NOW).is_none(), "a new action clears redo");
    t.undo(NOW);
    assert!(t.redo(NOW).is_none(), "a reclassify is not redone by labels alone");
}

/// An action that changes nothing pushes no undo step, queues nothing and
/// leaves what can be redone.
#[test]
fn tri_25_an_action_that_changes_nothing_is_not_an_undo_step() {
    let mut t = triage();
    let mut g = Gmail::default();
    for id in ["a", "b"] {
        deliver(&mut t, &mut g, important(DEVERGE, id, NOW), NOW);
    }
    let (a, b) = ([key(DEVERGE, "a")], [key(DEVERGE, "b")]);
    t.act(TriageAction::Done, &a, NOW);
    t.act(TriageAction::ToggleStar, &b, NOW);
    t.undo(NOW);
    drain(&mut t, &mut g, NOW);
    let newest = t.peek_undo_id();
    t.mark_read_quietly(&a);
    for (action, on) in [(TriageAction::Done, &a), (TriageAction::MarkRead, &a), (TriageAction::MoveToInbox, &b)] {
        t.act(action.clone(), on, NOW);
        assert_eq!((t.undo_len(), t.peek_undo_id()), (1, newest), "{action:?}");
    }
    assert!(t.redo(NOW).is_some(), "the star can still be redone");
}

/// "Always for this sender" where the thread has the class already: the
/// sender's default is what changed, and it is a step of its own.
#[test]
fn tri_15_always_alone_is_its_own_undo_step() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(DEVERGE, "a", NOW), NOW);
    let k = key(DEVERGE, "a");
    t.reclassify(&k, MailClass::Marketing, false, NOW);
    t.reclassify(&k, MailClass::Marketing, true, NOW);
    assert_eq!(t.undo_len(), 2);
    t.reclassify(&k, MailClass::Marketing, true, NOW);
    assert_eq!(t.undo_len(), 2, "nothing left to change");
    let sender = t.inbox.meta_for_thread(&k)[0].1.sender_key.clone();
    let taught = |t: &Triage| t.pipeline.memory.get(&DEVERGE.into(), &sender);
    assert_eq!(taught(&t), Some(MailClass::Marketing));
    t.undo(NOW);
    assert_eq!(taught(&t), None, "undone alone");
    assert_eq!(t.inbox.thread_class(&k), Some(MailClass::Marketing), "the thread keeps its class");
}
