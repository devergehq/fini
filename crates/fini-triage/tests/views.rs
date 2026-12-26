//! Views, placement, band, counts, badge, empty state, navigation:
//! REQ-TRI-01 to 06, 08, 28 to 31, 38 to 40, 43 to 46.

mod common;
use common::*;
use fini_core::{Label, MailClass, TriageAction};
use fini_rules::SenderKey;
use fini_triage::*;

#[test]
fn tri_01_unified_inbox_interleaves_three_accounts_by_latest_time() {
    let mut t = triage();
    let mut g = Gmail::default();
    // Times interleave across accounts; ingest out of order.
    let plan = [(PERSONAL, 5), (DEVERGE, 9), (CLIENT, 1), (PERSONAL, 7), (CLIENT, 8), (DEVERGE, 2), (CLIENT, 4), (PERSONAL, 3), (DEVERGE, 6)];
    for (acct, minute) in plan {
        deliver(&mut t, &mut g, important(acct, &format!("{acct}-{minute}"), NOW - 100 * MIN + minute * MIN), NOW);
    }
    assert_eq!(t.ui.view, View::Important, "the default view is the unified inbox");
    let rows = t.list().rows;
    let minutes: Vec<i64> = rows.iter().map(|r| (r.date_ms - (NOW - 100 * MIN)) / MIN).collect();
    assert_eq!(minutes, vec![9, 8, 7, 6, 5, 4, 3, 2, 1]);
    let accounts: std::collections::BTreeSet<_> = rows.iter().map(|r| r.key.account.0.clone()).collect();
    assert_eq!(accounts.len(), 3);
}

#[test]
fn tri_02_every_row_carries_its_account_marker_and_short_name() {
    let mut t = triage();
    let mut g = Gmail::default();
    for (i, acct) in [PERSONAL, DEVERGE, CLIENT].into_iter().enumerate() {
        deliver(&mut t, &mut g, important(acct, &format!("t{i}"), NOW - i as i64 * MIN), NOW);
    }
    for r in t.list().rows {
        let info = t.inbox.account(&r.key.account).unwrap();
        assert_eq!(r.account_short_name, info.short_name);
        assert_eq!(r.account_color, info.color);
        assert!(!r.account_color.is_empty());
    }
}

#[test]
fn tri_03_account_filter_limits_views_and_persists_across_relaunch() {
    let mut t = triage();
    let mut g = Gmail::default();
    t.inbox.account_mut(&DEVERGE.into()).unwrap().account.screener_on = true;
    for acct in [PERSONAL, DEVERGE, CLIENT] {
        deliver(&mut t, &mut g, important(acct, &format!("{acct}-i"), NOW - 3 * MIN), NOW);
        deliver(&mut t, &mut g, notification(acct, &format!("{acct}-n"), NOW - 2 * MIN), NOW);
    }
    deliver(&mut t, &mut g, msg(PERSONAL, "p-s", "p-s1", "stranger@new.example", "hello", NOW - MIN), NOW);
    deliver(&mut t, &mut g, msg(DEVERGE, "d-s", "d-s1", "stranger@new.example", "hello", NOW - MIN), NOW);

    t.set_filter(AccountFilter::one(DEVERGE));
    for v in [View::Important, View::Other, View::Screener] {
        let rows = t.inbox.list(&v, &t.ui.filter).rows;
        assert!(!rows.is_empty(), "{v:?}");
        assert!(rows.iter().all(|r| r.key.account.as_str() == DEVERGE), "{v:?}");
    }
    assert_eq!(t.ui.filter.label(&t.inbox), "Deverge");

    // Quit and relaunch: the filter comes back from the saved state.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("triage.json");
    t.save(&path).unwrap();
    let mut relaunched = triage();
    relaunched.load(&path).unwrap();
    assert_eq!(relaunched.ui.filter, AccountFilter::one(DEVERGE));
    assert_eq!(relaunched.ui.filter.label(&relaunched.inbox), "Deverge");

    // A subset of accounts works the same way.
    t.set_filter(AccountFilter::Only([PERSONAL.into(), CLIENT.into()].into_iter().collect()));
    let accts: std::collections::BTreeSet<_> = t.list().rows.iter().map(|r| r.key.account.0.clone()).collect();
    assert_eq!(accts, [PERSONAL.to_string(), CLIENT.to_string()].into_iter().collect());
}

#[test]
fn tri_04_critical_band_tops_every_inbox_view_and_never_label_or_search_views() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, critical(DEVERGE, "crit", NOW - 400 * MIN), NOW); // oldest of all
    for i in 0..500 {
        let it = match i % 3 {
            0 => important(PERSONAL, &format!("i{i}"), NOW - i * MIN),
            1 => notification(DEVERGE, &format!("n{i}"), NOW - i * MIN),
            _ => marketing(CLIENT, &format!("m{i}"), NOW - i * MIN),
        };
        deliver(&mut t, &mut g, it, NOW);
    }
    // A Screener item so the Screener view has rows too.
    deliver(&mut t, &mut g, msg(PERSONAL, "scr", "scr1", "stranger@new.example", "hi", NOW), NOW);
    // Star one thread for the Starred view.
    t.act(TriageAction::ToggleStar, &[key(PERSONAL, "i0")], NOW);

    let crit = key(DEVERGE, "crit");
    for filter in [AccountFilter::All, AccountFilter::one(DEVERGE), AccountFilter::Only([DEVERGE.into(), PERSONAL.into()].into_iter().collect())] {
        for v in [View::Important, View::Other, View::OtherNotifications, View::OtherMarketing, View::Screener] {
            let l = t.inbox.list(&v, &filter);
            let band = l.band.as_ref().unwrap_or_else(|| panic!("no band in {v:?}"));
            assert_eq!(band.count, 1, "{v:?}");
            assert_eq!(l.top_rows(1)[0].key, crit, "critical thread is first in {v:?} {filter:?}");
            assert!(l.rows.iter().all(|r| r.key != crit), "critical thread duplicated below the band in {v:?}");
        }
    }
    // Filtered to an account without critical mail: band present, count 0.
    assert_eq!(t.inbox.list(&View::Important, &AccountFilter::one(CLIENT)).band.unwrap().count, 0);
    for v in [View::Starred, View::Snoozed, View::Muted, View::ScreenedOut, View::AllMail, View::Search(vec![crit.clone()])] {
        assert!(t.inbox.list(&v, &AccountFilter::All).band.is_none(), "band shown in {v:?}");
    }
}

#[test]
fn tri_05_important_lists_starred_non_critical_and_important_class() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, marketing(DEVERGE, "mk", NOW - 3 * MIN), NOW);
    deliver(&mut t, &mut g, important(PERSONAL, "imp", NOW - 2 * MIN), NOW);
    deliver(&mut t, &mut g, notification(PERSONAL, "ntf", NOW - MIN), NOW);
    assert!(!t.inbox.in_screener(&key(DEVERGE, "mk")));
    deliver(&mut t, &mut g, critical(PERSONAL, "crit", NOW), NOW);
    t.act(TriageAction::ToggleStar, &[key(DEVERGE, "mk"), key(PERSONAL, "crit")], NOW);
    let keys: Vec<_> = t.inbox.view_threads(&View::Important, &AccountFilter::All);
    assert!(keys.contains(&key(DEVERGE, "mk")), "starred marketing");
    assert!(keys.contains(&key(PERSONAL, "imp")), "unstarred important");
    assert!(!keys.contains(&key(PERSONAL, "ntf")), "unstarred notification");
    assert!(!keys.contains(&key(PERSONAL, "crit")), "a starred critical thread stays in the band");
}

#[test]
fn tri_06_other_lists_classes_3_and_4_with_sub_views() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, notification(PERSONAL, "n1", NOW - 3 * MIN), NOW);
    deliver(&mut t, &mut g, notification(DEVERGE, "n2", NOW - 2 * MIN), NOW);
    deliver(&mut t, &mut g, marketing(DEVERGE, "m1", NOW - MIN), NOW);
    deliver(&mut t, &mut g, important(PERSONAL, "i1", NOW), NOW);
    let other = t.inbox.view_threads(&View::Other, &AccountFilter::All);
    assert_eq!(other, vec![key(DEVERGE, "m1"), key(DEVERGE, "n2"), key(PERSONAL, "n1")]);
    assert_eq!(t.inbox.view_threads(&View::OtherMarketing, &AccountFilter::All), vec![key(DEVERGE, "m1")]);
    assert_eq!(t.inbox.view_threads(&View::OtherNotifications, &AccountFilter::All), vec![key(DEVERGE, "n2"), key(PERSONAL, "n1")]);
}

#[test]
fn tri_08_no_message_rendered_before_its_class_across_a_1000_message_sync() {
    let mut t = triage();
    let mut g = Gmail::default();
    for i in 0..1000i64 {
        let acct = [PERSONAL, DEVERGE, CLIENT][(i % 3) as usize];
        let it = match i % 4 {
            0 => important(acct, &format!("t{}", i / 2), NOW - i),
            1 => notification(acct, &format!("t{}", i / 2), NOW - i),
            2 => marketing(acct, &format!("t{i}"), NOW - i),
            _ => msg(acct, &format!("t{i}"), &format!("x{i}"), &format!("p{i}@person.example"), "hi", NOW - i),
        };
        let mut it = it;
        it.message.id = format!("msg{i}").into();
        let out = deliver(&mut t, &mut g, it, NOW);
        // The render the UI would do right after each sync step.
        let list = t.list();
        for r in list.rows.iter().chain(list.band.iter().flat_map(|b| b.rows.iter())) {
            for m in t.inbox.thread_messages(&r.key) {
                assert!(fini_core::class::class_of(&m.labels).is_some(), "rendered without a class");
            }
        }
        assert!(t.inbox.meta(&MessageKey { account: out.key.account.clone(), message: out.delta.message.clone() }).is_some());
    }
    assert_eq!(t.inbox.message_count(), 1000);
    assert_eq!(t.inbox.render_before_classify(), 0);
}

fn counts_fixture() -> (Triage, Gmail) {
    let mut t = triage();
    let mut g = Gmail::default();
    for i in 0..2 {
        deliver(&mut t, &mut g, critical(DEVERGE, &format!("c{i}"), NOW - i * MIN), NOW);
    }
    for i in 0..7 {
        deliver(&mut t, &mut g, important(PERSONAL, &format!("i{i}"), NOW - i * MIN), NOW);
    }
    for i in 0..41 {
        let it = if i % 2 == 0 { notification(CLIENT, &format!("o{i}"), NOW - i * MIN) } else { marketing(DEVERGE, &format!("o{i}"), NOW - i * MIN) };
        deliver(&mut t, &mut g, it, NOW);
    }
    (t, g)
}

#[test]
fn tri_28_sidebar_unread_counts_per_view_and_account_update_on_done() {
    let (mut t, _g) = counts_fixture();
    let c = t.inbox.sidebar_counts(&AccountFilter::All);
    assert_eq!((c.critical, c.view(&View::Important), c.view(&View::Other)), (2, 7, 41));
    assert!(c.critical_highlighted());
    assert_eq!(c.accounts[&PERSONAL.into()], 7);
    assert_eq!(c.accounts[&DEVERGE.into()], 2 + 20);
    assert_eq!(c.accounts[&CLIENT.into()], 21);
    t.act(TriageAction::Done, &[key(DEVERGE, "c0")], NOW);
    let c = t.inbox.sidebar_counts(&AccountFilter::All);
    assert_eq!(c.critical, 1, "updated by the optimistic action itself");
}

#[test]
fn tri_29_dock_badge_counts_critical_and_important_by_default() {
    let (mut t, _g) = counts_fixture();
    assert_eq!(t.settings.badge, BadgeSource::CriticalAndImportant);
    assert_eq!(t.inbox.badge(t.settings.badge), 9);
    t.settings.badge = BadgeSource::CriticalOnly;
    assert_eq!(t.inbox.badge(t.settings.badge), 2);
    assert_eq!(t.inbox.badge(BadgeSource::AllInbox), 50);
    assert_eq!(t.inbox.badge(BadgeSource::None), 0);
}

#[test]
fn tri_30_empty_view_shows_nothing_here_with_sync_times_and_unhealthy_accounts() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(PERSONAL, "last", NOW), NOW);
    t.select(&key(PERSONAL, "last"));
    t.done_selected(NOW);
    let l = t.list();
    assert!(l.rows.is_empty());
    let e = l.empty.expect("empty state");
    assert_eq!((e.view_name.as_str(), e.message), ("Important", "Nothing here"));
    assert_eq!(e.sync.len(), 3);
    assert!(e.sync.iter().all(|s| s.last_sync_ms == Some(NOW - MIN)));
    assert!(e.unhealthy.is_empty());
    // A disconnected token adds that account's line.
    t.inbox.account_mut(&CLIENT.into()).unwrap().health = AccountHealth::AuthNeeded;
    let e = t.list().empty.unwrap();
    assert_eq!(e.unhealthy, vec![("Client A".to_string(), "auth needed".to_string())]);
}

#[test]
fn tri_31_empty_critical_band_collapses_to_one_line() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(PERSONAL, "i", NOW), NOW);
    let band = t.list().band.unwrap();
    assert!(band.is_collapsed());
    assert_eq!(band.collapsed_line(), Some("No critical mail"));
    assert!(band.rows.is_empty() && band.possibly_critical_line().is_none());
    deliver(&mut t, &mut g, critical(PERSONAL, "c", NOW), NOW);
    let band = t.list().band.unwrap();
    assert!(!band.is_collapsed());
    assert_eq!(band.collapsed_line(), None);
}

#[test]
fn tri_38_possibly_critical_marker_on_non_critical_items_except_hand_reclassified() {
    let mut t = triage();
    let mut g = Gmail::default();
    let mk = marketing(DEVERGE, "mk", NOW - 3 * MIN);
    let mk = { let mut m = mk; m.message.subject = "Your account is overdue".into(); m };
    deliver(&mut t, &mut g, mk, NOW);
    deliver(&mut t, &mut g, notification(DEVERGE, "nt", NOW - 2 * MIN).body("This is a final notice about your plan."), NOW);
    deliver(&mut t, &mut g, msg(PERSONAL, "scr", "scr1", "someone@new.example", "Documents", NOW - MIN).attach("Agreement.pdf"), NOW);
    deliver(&mut t, &mut g, notification(DEVERGE, "plain", NOW), NOW);
    let marked = |t: &Triage, k: &ThreadKey| t.inbox.row(k).markers.possibly_critical;
    assert_eq!(t.inbox.thread_class(&key(DEVERGE, "mk")), Some(MailClass::Marketing));
    assert!(marked(&t, &key(DEVERGE, "mk")));
    assert!(marked(&t, &key(DEVERGE, "nt")));
    assert!(t.inbox.in_screener(&key(PERSONAL, "scr")));
    assert!(marked(&t, &key(PERSONAL, "scr")));
    assert!(!marked(&t, &key(DEVERGE, "plain")));

    // The same Marketing fixture reclassified by hand to Marketing: no marker,
    // and a new message in that thread is not scanned either (stage 1).
    t.reclassify(&key(DEVERGE, "mk"), MailClass::Marketing, false, NOW);
    assert!(!marked(&t, &key(DEVERGE, "mk")));
    let again = { let mut m = marketing(DEVERGE, "mk", NOW + MIN); m.message.id = "mk-2".into(); m.message.subject = "Still overdue".into(); m };
    deliver(&mut t, &mut g, again, NOW);
    assert!(!marked(&t, &key(DEVERGE, "mk")));
}

#[test]
fn tri_39_band_counts_possibly_critical_and_opens_the_view() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, msg(PERSONAL, "agr", "agr1", "new.person@unknown.example", "Documents for you", NOW - MIN).attach("Services Agreement.pdf"), NOW);
    assert!(t.inbox.in_screener(&key(PERSONAL, "agr")));
    let band = t.list().band.unwrap();
    assert_eq!(band.possibly_critical_line().as_deref(), Some("1 possibly critical"));
    // An Important-class item from a screened-in sender counts too.
    t.screener.account_mut(&PERSONAL.into()).screened_in.insert(SenderKey::Address("kim@supplier.example".into()));
    deliver(&mut t, &mut g, msg(PERSONAL, "inv", "inv1", "kim@supplier.example", "Invoice overdue", NOW), NOW);
    assert_eq!(t.inbox.thread_class(&key(PERSONAL, "inv")), Some(MailClass::Important));
    assert_eq!(t.list().band.unwrap().possibly_critical_line().as_deref(), Some("2 possibly critical"));
    // Open Possibly critical lists exactly those two.
    let v = t.go_to(GoTo::PossiblyCritical);
    assert_eq!(v.name(), "Possibly critical");
    let mut listed: Vec<_> = t.list().rows.into_iter().map(|r| r.key).collect();
    listed.sort();
    assert_eq!(listed, vec![key(PERSONAL, "agr"), key(PERSONAL, "inv")]);
}

#[test]
fn tri_40_screener_possibly_critical_counts_in_badge_until_screened() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, critical(DEVERGE, "c1", NOW - 2 * MIN), NOW);
    deliver(&mut t, &mut g, critical(DEVERGE, "c2", NOW - MIN), NOW);
    deliver(&mut t, &mut g, msg(PERSONAL, "agr", "agr1", "new.person@unknown.example", "Docs", NOW).attach("Services Agreement.pdf"), NOW);
    for src in [BadgeSource::CriticalOnly, BadgeSource::CriticalAndImportant] {
        assert_eq!(t.inbox.badge(src), 3, "{src:?}");
    }
    // Read but still waiting: still counted.
    t.act(TriageAction::MarkRead, &[key(PERSONAL, "agr")], NOW);
    assert_eq!(t.inbox.badge(BadgeSource::CriticalOnly), 3);
    t.screen_in(&PERSONAL.into(), &SenderKey::Address("new.person@unknown.example".into()), MailClass::Important, NOW);
    assert_eq!(t.inbox.badge(BadgeSource::CriticalOnly), 2);
    assert!(!t.inbox.row(&key(PERSONAL, "agr")).markers.possibly_critical, "screening clears the marker");
    // Undo brings the marker and the count back.
    t.undo(NOW);
    assert_eq!(t.inbox.badge(BadgeSource::CriticalOnly), 3);
    // Marking done also clears it.
    t.act(TriageAction::Done, &[key(PERSONAL, "agr")], NOW);
    assert_eq!(t.inbox.badge(BadgeSource::CriticalOnly), 2);
}

#[test]
fn tri_43_thread_placed_by_highest_inbox_class_with_override_winning() {
    let mut t = triage();
    let mut g = Gmail::default();
    // CI notification, then a critical reply in the same thread.
    deliver(&mut t, &mut g, notification(PERSONAL, "ci", NOW - 2 * MIN), NOW);
    let reply = { let mut c = critical(PERSONAL, "ci", NOW - MIN); c.message.id = "ci-crit".into(); c };
    deliver(&mut t, &mut g, reply, NOW);
    assert_eq!(t.inbox.thread_class(&key(PERSONAL, "ci")), Some(MailClass::Critical));
    assert!(t.list().band.unwrap().rows.iter().any(|r| r.key == key(PERSONAL, "ci")));

    // A done Important thread revived by a Notifications message.
    deliver(&mut t, &mut g, important(DEVERGE, "rev", NOW - 10 * MIN), NOW);
    t.act(TriageAction::Done, &[key(DEVERGE, "rev")], NOW);
    let ci = { let mut n = notification(DEVERGE, "rev", NOW - 5 * MIN); n.message.id = "rev-ci".into(); n };
    deliver(&mut t, &mut g, ci, NOW);
    assert_eq!(t.inbox.thread_class(&key(DEVERGE, "rev")), Some(MailClass::Notification));
    // Reclassify… → Important holds even when Marketing arrives.
    t.reclassify(&key(DEVERGE, "rev"), MailClass::Important, false, NOW);
    let mk = { let mut m = marketing(DEVERGE, "rev", NOW - MIN); m.message.id = "rev-mk".into(); m };
    deliver(&mut t, &mut g, mk, NOW);
    assert_eq!(t.inbox.thread_class(&key(DEVERGE, "rev")), Some(MailClass::Important));
    assert!(t.inbox.view_threads(&View::Important, &AccountFilter::All).contains(&key(DEVERGE, "rev")));
}

#[test]
fn tri_44_go_to_commands_open_each_view_and_other_cycles() {
    let mut t = triage();
    for (g, name) in [
        (GoTo::Important, "Important"),
        (GoTo::Screener, "Screener"),
        (GoTo::Starred, "Starred"),
        (GoTo::Snoozed, "Snoozed"),
        (GoTo::Muted, "Muted"),
        (GoTo::AllMail, "All Mail"),
    ] {
        assert_eq!(t.go_to(g).name(), name);
        assert_eq!(t.ui.view.name(), name);
    }
    t.go_to(GoTo::Important);
    t.go_to(GoTo::Other);
    t.go_to(GoTo::Other);
    let v = t.go_to(GoTo::Other);
    assert_eq!(v, View::OtherMarketing, "three presses from Important end on Other › Marketing");
    assert_eq!(t.go_to(GoTo::Other), View::Other, "and the cycle repeats");
}

#[test]
fn tri_45_next_previous_and_open_thread() {
    let mut t = triage();
    let mut g = Gmail::default();
    for i in 0..10 {
        deliver(&mut t, &mut g, important(PERSONAL, &format!("t{i}"), NOW - i * MIN), NOW);
    }
    let order = t.display_order();
    t.select(&order[0]);
    for _ in 0..4 {
        t.next_thread();
    }
    assert_eq!(t.ui.selected.as_ref(), Some(&order[4]), "fifth thread selected");
    assert_eq!(t.open_thread().as_ref(), Some(&order[4]));
    t.previous_thread();
    assert_eq!(t.open(), Some(&order[3]), "previous opens the fourth without leaving the reader");
    assert!(t.ui.reading);
}

#[test]
fn tri_46_mark_read_unread_toggles_unread_and_counts() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, important(PERSONAL, "th", NOW - MIN).read(), NOW);
    let second = { let mut m = important(PERSONAL, "th", NOW).read(); m.message.id = "th-2".into(); m };
    deliver(&mut t, &mut g, second, NOW);
    drain(&mut t, &mut g, NOW);
    let before = t.inbox.sidebar_counts(&AccountFilter::All).view(&View::Important);
    t.toggle_read(&key(PERSONAL, "th"), NOW);
    assert_eq!(t.inbox.sidebar_counts(&AccountFilter::All).view(&View::Important), before + 1, "count rises before the provider answers");
    drain(&mut t, &mut g, NOW);
    assert!(g.has(PERSONAL, "th-2", &Label::Unread), "UNREAD on the latest message");
    assert!(!g.has(PERSONAL, "th-m", &Label::Unread));
    t.toggle_read(&key(PERSONAL, "th"), NOW);
    drain(&mut t, &mut g, NOW);
    assert!(!g.has(PERSONAL, "th-2", &Label::Unread) && !g.has(PERSONAL, "th-m", &Label::Unread), "UNREAD gone from every message");
    assert_eq!(t.inbox.sidebar_counts(&AccountFilter::All).view(&View::Important), before);
}

#[test]
fn tri_11_aligned_alert_in_band_and_stripped_lookalike_flagged_in_row() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, critical(DEVERGE, "signed", NOW), NOW);
    let mut stripped = critical(DEVERGE, "stripped", NOW - MIN);
    stripped.auth = fini_rules::AuthResults::default();
    deliver(&mut t, &mut g, stripped, NOW);
    let band = t.list().band.unwrap();
    assert_eq!(band.rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>(), vec![key(DEVERGE, "signed")]);
    assert!(!band.rows[0].markers.auth_warning);
    let row = t.list().rows.into_iter().find(|r| r.key == key(DEVERGE, "stripped")).expect("in Important");
    assert_eq!(row.class, Some(MailClass::Important));
    assert!(row.markers.auth_warning, "lookalike flag on the row");
}

/// The sidebar's counts as they were worked out before the single pass: one
/// filtered list per view, by the rules written out here.
fn counts_view_by_view(i: &Inbox, filter: &AccountFilter) -> SidebarCounts {
    let shown = |k: &ThreadKey, v: &View| {
        let (class, screener, starred) = (i.thread_class(k), i.in_screener(k), i.is_starred(k));
        match v {
            View::Important => !screener && (class == Some(MailClass::Important) || (starred && class.is_some_and(|c| c != MailClass::Critical))),
            View::Other => !screener && !starred && matches!(class, Some(MailClass::Notification | MailClass::Marketing)),
            View::OtherNotifications => !screener && !starred && class == Some(MailClass::Notification),
            View::OtherMarketing => !screener && !starred && class == Some(MailClass::Marketing),
            View::Screener => screener,
            View::Starred => starred,
            View::Snoozed => i.any_label(k, &Label::Snoozed),
            View::Muted => i.any_label(k, &Label::Muted),
            v => unreachable!("{v:?} has no count"),
        }
    };
    let in_filter = || i.thread_keys().filter(|k| filter.allows(&k.account));
    let views = [View::Important, View::Other, View::OtherNotifications, View::OtherMarketing, View::Screener, View::Starred, View::Snoozed, View::Muted];
    SidebarCounts {
        critical: in_filter().filter(|k| i.thread_class(k) == Some(MailClass::Critical) && i.is_unread(k)).count(),
        views: views.into_iter().map(|v| (v.clone(), in_filter().filter(|k| shown(k, &v) && i.is_unread(k)).count())).collect(),
        accounts: i
            .accounts
            .keys()
            .map(|a| (a.clone(), i.thread_keys().filter(|k| &k.account == a && i.thread_class(k).is_some() && i.is_unread(k)).count()))
            .collect(),
        screener_senders: i.screener_senders(filter),
        screener_possibly_critical: in_filter().filter(|k| i.in_screener(k) && i.possibly_critical(k)).count(),
    }
}

#[test]
fn tri_28_one_pass_counts_what_the_views_list_over_a_mixed_mailbox() {
    let mut t = triage();
    let mut g = Gmail::default();
    for a in [PERSONAL, DEVERGE] {
        t.inbox.account_mut(&a.into()).unwrap().account.screener_on = true;
    }
    // A fixed sequence that looks random (xorshift), so every run is the same.
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut one_in = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 20) % n == 0
    };
    for n in 0..300 {
        let acct = [PERSONAL, DEVERGE, CLIENT][n % 3];
        let (thread, date) = (format!("t{n}"), NOW - n as i64 * MIN);
        let first = match n / 3 % 5 {
            0 => critical(acct, &thread, date),
            1 => important(acct, &thread, date),
            2 => notification(acct, &thread, date),
            3 => marketing(acct, &thread, date),
            // Strangers: some write twice, some look urgent.
            _ => {
                let m = msg(acct, &thread, &format!("{thread}-m"), &format!("s{}@new.example", n % 40), "hello", date);
                if one_in(3) { m.attach("Services Agreement.pdf") } else { m }
            }
        };
        deliver(&mut t, &mut g, first, NOW);
        if one_in(3) {
            deliver(&mut t, &mut g, msg(acct, &thread, &format!("{thread}-2"), &format!("s{}@new.example", n % 40), "Re: hello", date + 1), NOW);
        }
        let k = key(acct, &thread);
        if one_in(12) {
            t.act(TriageAction::Done, std::slice::from_ref(&k), NOW);
        }
        if one_in(12) {
            t.act(TriageAction::Mute, std::slice::from_ref(&k), NOW);
        }
        if one_in(12) {
            t.act(TriageAction::Snooze { until_ms: NOW + DAY }, std::slice::from_ref(&k), NOW);
        }
        if one_in(15) {
            t.act(TriageAction::Reclassify(MailClass::Important), std::slice::from_ref(&k), NOW);
        }
        // Labels as another mail app may leave them, message by message.
        for m in t.inbox.thread(&k).unwrap().messages.clone() {
            let m = t.inbox.message_mut(&MessageKey { account: acct.into(), message: m }).unwrap();
            for (l, n) in [(Label::Unread, 3), (Label::Starred, 6), (Label::Inbox, 12), (Label::Snoozed, 15), (Label::Muted, 15), (Label::Screener, 15)] {
                if one_in(n) && !m.labels.remove(&l) {
                    m.labels.insert(l);
                }
            }
        }
    }
    t.screen_out(&PERSONAL.into(), &SenderKey::Address("s27@new.example".into()), NOW);

    let one = AccountFilter::one;
    let two = AccountFilter::Only([PERSONAL.into(), CLIENT.into()].into_iter().collect());
    for f in [AccountFilter::All, one(PERSONAL), one(DEVERGE), one(CLIENT), two, one("nobody"), AccountFilter::Only(Default::default())] {
        assert_eq!(t.inbox.sidebar_counts(&f), counts_view_by_view(&t.inbox, &f), "{f:?}");
    }
    // The mailbox holds some of everything, so no figure matched as 0 and 0.
    let c = t.inbox.sidebar_counts(&AccountFilter::All);
    assert!(c.critical > 0 && c.screener_senders > 0 && c.screener_possibly_critical > 0, "{c:?}");
    assert!(c.views.values().chain(c.accounts.values()).all(|n| *n > 0), "{c:?}");
    assert!(!t.inbox.view_threads(&View::ScreenedOut, &AccountFilter::All).is_empty(), "a blocked sender");
}
