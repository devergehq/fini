//! Tests that hold wall-clock time to a budget. Beside the several hundred
//! tests of `app` they measured the machine's load, not Fini (CI: a search's
//! worst at 204 and 217 ms against 200). Cargo runs test binaries one after
//! another, so here nothing runs beside them, and [`alone`] keeps them from
//! running beside each other. A new test here takes that lock first.

use fini_app::commands;
use fini_app::keymap::{Keymap, Platform, Preset, Stroke};
use fini_app::palette::{self, Entry, Usage};
use fini_app::reader::state::ReaderState;
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::Mailbox;
use fini_app::views::main::model::{Overlay, Shared, SharedRef, WindowModel};
use fini_core::class::MailClass;
use fini_core::ids::ThreadId;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

fn alone() -> MutexGuard<'static, ()> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

fn shared_with(mb: Mailbox) -> SharedRef {
    Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))))
}

fn viewer(shared: SharedRef) -> WindowModel {
    let mut m = WindowModel::new(shared, WindowKind::Viewer);
    m.width = 1300.0;
    m
}

fn press(m: &mut WindowModel, seq: &str) {
    for k in seq.split(' ') {
        m.key(Stroke::parse(k).unwrap(), Instant::now());
    }
}

// ──────────── REQ-USR-26, 27, 28 (headless part of the manual items) ────────────

const N: usize = 50_000;

/// Three accounts, 50,000 cached one-message threads (the acceptance's mailbox).
fn big() -> Mailbox {
    let mut b = Builder::default().account("me", "ME", "me@personal.example").account("dev", "DEV", "patrick@deverge.example").account("cla", "CLA", "patrick@client-a.example");
    let senders = ["Ann Lee", "Bob Stone", "GitHub", "Vercel", "Linear", "Acme Legal", "Stripe", "Notion"];
    let accounts = ["me", "dev", "cla"];
    let classes = [MailClass::Important, MailClass::Important, MailClass::Notification, MailClass::Marketing, MailClass::Critical];
    for i in 0..N {
        b = b.thread(accounts[i % 3], &format!("t{i:05}"), senders[i % senders.len()], &format!("Subject {i}"), classes[i % classes.len()].clone(), &[]);
    }
    b.build()
}

fn p95(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[(v.len() * 95).div_ceil(100) - 1]
}

/// For a budget on one key press, or on a first, uncached run: a single pause
/// of the machine does not count, slowness that most of them have does.
fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

/// Cheap stand-in for "random": a fixed LCG, so failures reproduce.
fn picks(n: usize, k: usize) -> Vec<usize> {
    let mut x: u64 = 0x2545_F491_4F6C_DD1D;
    (0..k)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) as usize % n
        })
        .collect()
}

/// The headless part of REQ-USR-26: from a loaded 50,000-message cache,
/// building the window model and its first unified list until Next
/// thread is accepted takes well under the 1.0 s launch budget (p95 of
/// 20), and so does the first list of a mailbox just loaded (median of 5).
/// Process start and the first drawn frame are the manual part.
#[test]
fn usr_26_unified_list_accepts_next_thread_from_a_50k_cache_within_budget() {
    let _alone = alone();
    let start = |shared: SharedRef| {
        let t0 = Instant::now();
        let mut m = viewer(shared);
        assert!(!m.rows().is_empty());
        press(&mut m, "j");
        assert_eq!(m.ran.last().map(String::as_str), Some("fini.next"));
        t0.elapsed()
    };
    let shared = shared_with(big());
    let times: Vec<_> = (0..20).map(|_| start(shared.clone())).collect();
    let first: Vec<_> = (0..5).map(|_| start(shared_with(big()))).collect();
    let (p, f) = (p95(times.clone()), median(first.clone()));
    eprintln!("usr_26 p95 {p:?} of {times:?}; first list {f:?}, the median of {first:?}");
    assert!(p <= Duration::from_millis(1000), "p95 {p:?} of {times:?}");
    assert!(f <= Duration::from_millis(1000), "first list {f:?}, the median of {first:?}");
}

/// The headless part of REQ-USR-27: Open thread on 100 random cached
/// threads produces the first message body within 100 ms (p95).
#[test]
fn usr_27_open_thread_shows_first_body_within_100ms_on_50k_cache() {
    let _alone = alone();
    let mb = big();
    let mut reader = ReaderState::default();
    let mut times = vec![];
    for i in picks(N, 100) {
        let id = ThreadId::new(format!("t{i:05}"));
        let t0 = Instant::now();
        let msgs: Vec<_> = mb.thread_messages(&id).into_iter().cloned().collect();
        assert_eq!(msgs.len(), 1);
        reader.show(Some(id.clone()), msgs, false, Instant::now());
        let body = reader.focused().map(|c| c.body_text()).unwrap_or_default();
        times.push(t0.elapsed());
        assert!(!body.is_empty(), "{id:?} has a body");
    }
    let p = p95(times.clone());
    eprintln!("usr_27 p95 {p:?} of {times:?}");
    assert!(p <= Duration::from_millis(100), "p95 {p:?}");
}

/// The headless part of REQ-USR-28: on the 50,000-message mailbox the
/// palette is open and has taken a typed character within 50 ms (p95 of
/// 20; the first time in a window: median of 5), and a local search for a sender's name has first results within
/// 200 ms (p95 of 20). Frame timing and the provider leg are manual.
#[test]
fn usr_28_palette_within_50ms_and_local_search_within_200ms_on_50k_cache() {
    let _alone = alone();
    let window = || {
        let m = viewer(shared_with(big()));
        // The list is drawn before ⌘K can be pressed, as in the app.
        assert!(!m.rows().is_empty() && m.sidebar_counts().len() == m.sidebar().len());
        m
    };
    let open = |m: &mut WindowModel| {
        let t0 = Instant::now();
        press(m, "cmd-k");
        m.palette_type("a");
        let ok = matches!(&m.overlay, Some(Overlay::Palette(p)) if p.query.text == "a" && !p.results.is_empty());
        let t = t0.elapsed();
        assert!(ok, "palette open with the typed query ranked");
        press(m, "escape");
        t
    };
    let first: Vec<_> = (0..5).map(|_| open(&mut window())).collect();
    let mut m = window();
    let pal: Vec<_> = (0..20).map(|_| open(&mut m)).collect();
    let mut search = vec![];
    // Another query each time: the mailbox keeps a search's rows until the
    // mail changes, and a person searches for something new.
    let queries = [
        "stripe", "notion", "github", "vercel", "linear", "acme", "legal", "stone", "ann", "lee", "bob", "strip", "tripe", "notio", "otion",
        "githu", "ithub", "verce", "ercel", "linea",
    ];
    for q in queries {
        press(&mut m, "/");
        while !m.search.text.is_empty() {
            press(&mut m, "backspace"); // the field keeps the last query
        }
        for c in q.chars() {
            press(&mut m, &c.to_string());
        }
        let t0 = Instant::now();
        press(&mut m, "enter");
        let n = m.rows().len();
        search.push(t0.elapsed());
        assert!(n > 0, "{q}'s threads found: q {:?} view {:?} focus {:?} overlay {} ran {:?}", m.search.text, m.view, m.focus, m.overlay.is_some(), &m.ran[m.ran.len().saturating_sub(6)..]);
        press(&mut m, "escape");
        press(&mut m, "escape");
    }
    let (pp, pf, sp) = (p95(pal.clone()), median(first.clone()), p95(search.clone()));
    eprintln!("usr_28 palette p95 {pp:?} of {pal:?}; first opening {pf:?}, the median of {first:?}; local search p95 {sp:?} of {search:?}");
    assert!(pp <= Duration::from_millis(50), "palette p95 {pp:?} of {pal:?}");
    assert!(pf <= Duration::from_millis(50), "palette, first opening {pf:?}, the median of {first:?}");
    assert!(sp <= Duration::from_millis(200), "search p95 {sp:?} of {search:?}");
}

// ──────────── REQ-KEY-06, 13 ────────────

#[test]
fn key_06_e_removes_row_and_focuses_next_within_a_frame() {
    let _alone = alone();
    let mb = {
        let mut b = Builder::default().account("dev", "DEV", "d@example.com");
        // Seven presses, the last on 1,000 rows.
        for i in 0..1006 {
            b = b.thread("dev", &format!("t{i:04}"), "S", "x", MailClass::Important, &[]);
        }
        b.build()
    };
    let mut m = viewer(shared_with(mb));
    m.cursor = 10;
    let mut times = vec![];
    for _ in 0..7 {
        let target = m.focused_thread().unwrap();
        let next = m.rows()[11].thread.clone();
        let t = Instant::now();
        press(&mut m, "e");
        let rows = m.rows();
        times.push(t.elapsed());
        assert!(rows.len() >= 999 && !rows.iter().any(|r| r.thread == target));
        assert_eq!(m.focused_thread(), Some(next));
    }
    eprintln!("key_06 E {times:?}");
    assert!(median(times.clone()) < Duration::from_millis(16), "the median of {times:?}");
    // S, U, J, K act on the focused thread too.
    let f = m.focused_thread().unwrap();
    press(&mut m, "s");
    assert!(m.shared.borrow().mailbox.is_starred(&f));
    press(&mut m, "shift-u");
    assert!(!m.shared.borrow().mailbox.is_unread(&f));
    press(&mut m, "j");
    assert_eq!(m.cursor, 11);
    press(&mut m, "k");
    assert_eq!(m.cursor, 10);
}

fn palette_entries(km: &Keymap) -> Vec<Entry> {
    commands::registry()
        .values()
        .filter(|i| i.in_palette() && !commands::UNSHIPPED.contains(&i.id.as_str()))
        .map(|i| {
            let mut e = Entry::command(&i.id, &i.title, &i.aliases);
            e.shortcut = km.shortcut_label(&i.id);
            e
        })
        .collect()
}

#[test]
fn key_13_palette_query_under_16ms_with_2000_entries() {
    let _alone = alone();
    let km = Keymap::defaults(Platform::Mac, Preset::Fini);
    let mut entries = palette_entries(&km);
    let mut i = 0;
    while entries.len() < 2000 {
        entries.push(Entry::command(&format!("label.{i}"), &format!("Label {i} Project folder"), &[]));
        i += 1;
    }
    let mut times = Vec::new();
    for q in ["d", "do", "don", "reply", "lab", "label 19", "proj", "zzz", "sad", "raw"].iter().cycle().take(100) {
        let t = Instant::now();
        let _ = palette::rank(&entries, q, &Usage::default(), 0);
        times.push(t.elapsed());
    }
    times.sort();
    let p95 = times[94];
    eprintln!("key_13 palette p95 {p95:?} at {} entries", entries.len());
    assert!(p95 < Duration::from_millis(16), "p95 {p95:?}");
}
