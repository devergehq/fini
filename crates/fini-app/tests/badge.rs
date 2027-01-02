//! The number on the Dock tile (REQ-TRI-29, REQ-TRI-40): what the app hands
//! the badge controller, and what the controller makes of it.

#[path = "../../fini-triage/tests/common/mod.rs"]
mod common;
use common::*;
use fini_app::integration::engine::badge_inputs;
use fini_core::{MailClass, TriageAction};
use fini_platform::badge::BadgeController;
use fini_rules::SenderKey;
use fini_triage::*;
use std::sync::{Arc, Mutex};

/// The number on the tile with `general.badge` set to `source`; 0 is no badge.
fn badge(t: &mut Triage, source: BadgeSource) -> usize {
    t.settings.badge = source;
    let shown: Arc<Mutex<Option<String>>> = Arc::default();
    let s = shown.clone();
    let (classes, counts) = badge_inputs(t);
    let mut tile = BadgeController::new(
        &BadgeController::DEFAULT_CLASSES,
        Box::new(move |l| {
            *s.lock().unwrap() = l.map(String::from);
            Ok(())
        }),
    );
    tile.set_classes(&classes, counts).unwrap();
    let label = shown.lock().unwrap().clone();
    label.map_or(0, |l| l.parse().unwrap())
}

#[test]
fn tri_29_dock_badge_counts_critical_and_important_by_default() {
    let (mut t, _g) = counts_fixture();
    assert_eq!(t.settings.badge, BadgeSource::CriticalAndImportant);
    assert_eq!(badge(&mut t, BadgeSource::CriticalAndImportant), 9);
    assert_eq!(badge(&mut t, BadgeSource::CriticalOnly), 2);
    assert_eq!(badge(&mut t, BadgeSource::AllInbox), 50);
    assert_eq!(badge(&mut t, BadgeSource::None), 0);
}

#[test]
fn tri_40_screener_possibly_critical_counts_in_badge_until_screened() {
    let mut t = triage();
    let mut g = Gmail::default();
    deliver(&mut t, &mut g, critical(DEVERGE, "c1", NOW - 2 * MIN), NOW);
    deliver(&mut t, &mut g, critical(DEVERGE, "c2", NOW - MIN), NOW);
    deliver(&mut t, &mut g, msg(PERSONAL, "agr", "agr1", "new.person@unknown.example", "Docs", NOW).attach("Services Agreement.pdf"), NOW);
    let sources = [BadgeSource::CriticalOnly, BadgeSource::CriticalAndImportant, BadgeSource::AllInbox];
    for src in sources {
        assert_eq!(badge(&mut t, src), 3, "{src:?}");
    }
    assert_eq!(badge(&mut t, BadgeSource::None), 0);
    // Read but still waiting: still counted.
    t.act(TriageAction::MarkRead, &[key(PERSONAL, "agr")], NOW);
    for src in sources {
        assert_eq!(badge(&mut t, src), 3, "read, {src:?}");
    }
    t.screen_in(&PERSONAL.into(), &SenderKey::Address("new.person@unknown.example".into()), MailClass::Important, NOW);
    assert_eq!(badge(&mut t, BadgeSource::CriticalOnly), 2);
    assert!(!t.inbox.row(&key(PERSONAL, "agr")).markers.possibly_critical, "screening clears the marker");
    // Undo brings the marker and the count back.
    t.undo(NOW);
    assert_eq!(badge(&mut t, BadgeSource::CriticalOnly), 3);
    // Marking done also clears it.
    t.act(TriageAction::Done, &[key(PERSONAL, "agr")], NOW);
    assert_eq!(badge(&mut t, BadgeSource::CriticalOnly), 2);
}

#[test]
fn tri_52_a_move_clears_the_possibly_critical_mark_as_done_does() {
    for action in [TriageAction::Done, TriageAction::Move("Receipts".into())] {
        let mut t = triage();
        let mut g = Gmail::default();
        deliver(&mut t, &mut g, msg(PERSONAL, "agr", "agr1", "new.person@unknown.example", "Docs", NOW).attach("Services Agreement.pdf"), NOW);
        // The stored mark: a row shows none once its mail is out of the inbox.
        let marked = |t: &Triage| !t.inbox.meta(&MessageKey { account: PERSONAL.into(), message: "agr1".into() }).unwrap().possibly_critical.is_empty();
        assert!(marked(&t), "{action:?}");
        t.act(action.clone(), &[key(PERSONAL, "agr")], NOW);
        assert!(!marked(&t), "{action:?}");
        t.undo(NOW);
        assert!(marked(&t), "undone, {action:?}");
    }
}
