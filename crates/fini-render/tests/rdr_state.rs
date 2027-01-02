//! Evidence tests: thread layout, read state, Open in browser, raw source at rest.

use fini_render::export::{wipe_session_dir, BrowserExport, BROWSER_WARNING, CSP_META};
use fini_render::quarantine::QUARANTINE_ATTR;
use fini_render::rawcache::{save_eml, RawSourceCache};
use fini_render::readstate::{LabelChange, MarkRead, ReadTracker, UNREAD};
use fini_render::sanitize::sanitize;
use fini_render::thread::{layout, CardState};
use std::collections::{BTreeSet, HashMap};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fini-rdr-{name}-{}-{}", std::process::id(), Instant::now().elapsed().as_nanos()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

// ---- REQ-RDR-01 ------------------------------------------------------------------------------

#[test]
fn rdr_01_thread_expand_and_focus_rule() {
    let all_read = layout(&[false; 10]);
    assert_eq!(all_read.cards.iter().filter(|c| **c == CardState::Collapsed).count(), 9);
    assert_eq!(all_read.cards.iter().filter(|c| **c == CardState::Expanded).count(), 1);
    assert_eq!(all_read.cards[9], CardState::Expanded);
    assert_eq!(all_read.focus, 9);

    let mut unread = [false; 10];
    for u in unread.iter_mut().skip(6) {
        *u = true; // messages 7–10
    }
    let l = layout(&unread);
    assert_eq!(l.cards.iter().filter(|c| **c == CardState::Collapsed).count(), 6);
    assert_eq!(l.cards.iter().filter(|c| **c == CardState::Expanded).count(), 4);
    assert_eq!(l.focus, 6, "focus on message 7");
}

// ---- REQ-RDR-29 ------------------------------------------------------------------------------

/// Stands in for Gmail: applies label changes and answers `messages.get` label lists.
#[derive(Default)]
struct Labels(HashMap<String, BTreeSet<String>>);

impl Labels {
    fn with(ids: &[(&str, bool)]) -> Self {
        let mut m = HashMap::new();
        for (id, unread) in ids {
            let mut s = BTreeSet::from(["INBOX".to_string()]);
            if *unread {
                s.insert(UNREAD.into());
            }
            m.insert(id.to_string(), s);
        }
        Self(m)
    }
    fn apply(&mut self, cs: &[LabelChange]) {
        for c in cs {
            let s = self.0.get_mut(&c.message_id).unwrap();
            for a in &c.add {
                s.insert(a.clone());
            }
            for r in &c.remove {
                s.remove(r);
            }
        }
    }
    fn unread(&self, id: &str) -> bool {
        self.0[id].contains(UNREAD)
    }
}

#[test]
fn rdr_29_mark_read_settings_undo_and_shift_u() {
    let t0 = Instant::now();
    // Default: When opened.
    assert_eq!(MarkRead::default(), MarkRead::WhenOpened);
    let mut g = Labels::with(&[("m1", true)]);
    let mut r = ReadTracker::new(MarkRead::default());
    g.apply(&r.thread_opened("t1", &["m1".into()], t0));
    assert!(!g.unread("m1"));
    // Shift-U restores UNREAD (the automatic mark-read is not an undo entry; D127).
    g.apply(&[r.mark_thread_unread("t1", "m1")]);
    assert!(g.unread("m1"));

    // After 2 s: leaving after 1 s keeps UNREAD; staying 2.5 s removes it.
    let mut g = Labels::with(&[("m1", true)]);
    let mut r = ReadTracker::new(MarkRead::After2s);
    g.apply(&r.thread_opened("t1", &["m1".into()], t0));
    g.apply(&r.tick(t0 + Duration::from_millis(1000)));
    r.thread_closed();
    g.apply(&r.tick(t0 + Duration::from_millis(2500)));
    assert!(g.unread("m1"));
    g.apply(&r.thread_opened("t1", &["m1".into()], t0 + Duration::from_secs(10)));
    g.apply(&r.tick(t0 + Duration::from_millis(12_500)));
    assert!(!g.unread("m1"));

    // Manually: opening never changes read state.
    let mut g = Labels::with(&[("m1", true)]);
    let mut r = ReadTracker::new(MarkRead::Manually);
    g.apply(&r.thread_opened("t1", &["m1".into()], t0));
    g.apply(&r.tick(t0 + Duration::from_secs(5)));
    assert!(g.unread("m1"));

    // Shift-U on a read thread adds UNREAD to its newest message only, and holds until reopened.
    let mut g = Labels::with(&[("a", false), ("b", false), ("c", false)]);
    let mut r = ReadTracker::new(MarkRead::WhenOpened);
    let c = r.mark_thread_unread("t2", "c");
    g.apply(&[c]);
    assert!(!g.unread("a") && !g.unread("b") && g.unread("c"));
}

// ---- REQ-RDR-32 ------------------------------------------------------------------------------

#[test]
#[cfg(unix)]
fn rdr_32_open_in_browser_csp_0700_blocked_refs_warning_cleanup() {
    let html = r#"<p>Hi</p><img src="https://images.example/a.png"><div style="background:url(https://images.example/b.png)">x</div><img src="cid:logo@x">"#;
    let s = sanitize(html);
    let png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
    let cids = HashMap::from([("logo@x".to_string(), png)]);
    let dir = tmpdir("export");
    let mut ex = BrowserExport::new(dir.clone());
    // First export of a session warns first; export is refused until accepted.
    assert!(ex.needs_warning());
    assert_eq!(BROWSER_WARNING, "Links clicked in the browser skip Fini's lookalike-link checks.");
    assert!(ex.export(&s.html, &cids).is_err());
    ex.accept_warning();
    let path = ex.export(&s.html, &cids).unwrap();
    assert!(!ex.needs_warning());
    assert!(path.starts_with(&dir));
    assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    let out = std::fs::read_to_string(&path).unwrap();
    // CSP is the first element of <head>.
    assert!(out.contains(&format!("<head>{CSP_META}")));
    assert!(out.contains("default-src 'none'"));
    // Remote references still blocked; nothing a browser could fetch.
    assert!(!out.contains("https://images.example"));
    assert!(out.contains("fini-blocked:"));
    assert!(out.contains("data:image/png;base64,"), "cid inlined as raster data URL");
    assert!(xattr::get(&path, QUARANTINE_ATTR).unwrap().is_some());
    // Quit: the directory is gone. The next launch wipes again without error.
    wipe_session_dir(&dir).unwrap();
    assert!(!path.exists());
    wipe_session_dir(&dir).unwrap();
}

// ---- REQ-RDR-33 / REQ-RDR-25 -------------------------------------------------------------------

#[test]
#[cfg(unix)]
fn rdr_33_raw_source_cached_encrypted_eml_quarantined() {
    let subject = format!("Unique subject {}", std::process::id() as u64 * 7919);
    let raw = format!("From: a@example.com\r\nSubject: {subject}\r\n\r\nBody {subject}\r\n");
    let cache_dir = tmpdir("cache");
    let cache = RawSourceCache::new(cache_dir.clone(), &[7u8; 32]);
    cache.put("18c1f", raw.as_bytes()).unwrap();
    assert_eq!(cache.get("18c1f").unwrap().unwrap(), raw.as_bytes());
    // `strings -a` over the whole cache directory does not find the subject.
    for e in std::fs::read_dir(&cache_dir).unwrap() {
        let bytes = std::fs::read(e.unwrap().path()).unwrap();
        assert!(!bytes.windows(subject.len()).any(|w| w == subject.as_bytes()));
        assert!(!bytes.windows(6).any(|w| w == b"Unique"));
    }
    let out = tmpdir("save").with_extension("eml");
    save_eml(&out, raw.as_bytes()).unwrap();
    let q = xattr::get(&out, QUARANTINE_ATTR).unwrap().expect("quarantine attribute");
    assert!(String::from_utf8(q).unwrap().contains(";Fini;"));
    let _ = std::fs::remove_file(out);
    let _ = std::fs::remove_dir_all(cache_dir);
}

#[test]
fn rdr_25_saved_eml_sha256_matches_decoded_raw() {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let eml = b"From: a@example.com\r\nSubject: raw\r\n\r\nexact bytes \xe2\x82\xac\r\n";
    let field = base64::engine::general_purpose::URL_SAFE.encode(eml);
    let src = fini_mime::raw::RawSource::from_gmail_raw(&field).unwrap();
    let out = tmpdir("eml").with_extension("eml");
    save_eml(&out, src.exact()).unwrap();
    let decoded = base64::engine::general_purpose::URL_SAFE.decode(&field).unwrap();
    assert_eq!(Sha256::digest(std::fs::read(&out).unwrap()), Sha256::digest(&decoded));
    let _ = std::fs::remove_file(out);
}

/// A message in Trash or Spam is collapsed, also unread, and not in focus (D249).
#[test]
fn rdr_01_what_does_not_count_stays_collapsed() {
    use CardState::{Collapsed, Expanded};
    let l = fini_render::thread::layout_of(&[false, false, true], &[true, true, false]);
    assert_eq!((l.cards, l.focus), (vec![Collapsed, Expanded, Collapsed], 1));
    let l = fini_render::thread::layout_of(&[true, true, false], &[false, true, true]);
    assert_eq!((l.cards, l.focus), (vec![Collapsed, Expanded, Expanded], 1));
}
