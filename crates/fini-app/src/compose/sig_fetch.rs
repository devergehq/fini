//! A signature's remote images, kept once (D183): a logo that came as a web
//! link (Gmail's signatures do) is downloaded, stored beside uploaded logos
//! ([`SigImages`]) and its `src` becomes `fini-sig:`, so it is sent inline.
//!
//! This is the only place Fini downloads an image nobody asked to load, and
//! only for the person's own signature rows in Settings: seeded from the
//! provider, already there at launch, or saved in the editor. The reader,
//! compose and received mail never come here. The client sends no cookies
//! and no `Referer`. No client is installed until the app installs one
//! (tests install a fixture and never reach the network).

use super::sig_images::{sniff, SigImages};
use super::sig_render::{encode_attr, remote_urls};
use fini_render::fetch::Fetcher;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// The largest image kept.
pub const MAX_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Fetching,
    /// Stored: its `fini-sig:` URL.
    Kept(String),
    /// Not asked for again this run, unless the signature is saved again.
    Failed,
}

thread_local! {
    static FETCHER: RefCell<Option<Arc<dyn Fetcher>>> = const { RefCell::new(None) };
    static STATE: RefCell<HashMap<String, State>> = RefCell::new(HashMap::new());
}

/// Install the client (the app: `HttpFetcher`; tests: fixtures). `None`
/// downloads nothing, and every link stays a link.
pub fn set_fetcher(f: Option<Arc<dyn Fetcher>>) {
    FETCHER.with(|x| *x.borrow_mut() = f);
    STATE.with(|s| s.borrow_mut().clear());
}

/// The images of `html` not asked for yet, each with the client to get it
/// from. They count as being fetched from here on: hand each to [`finish`].
pub fn begin(html: &str) -> Vec<(String, Arc<dyn Fetcher>)> {
    let Some(f) = FETCHER.with(|x| x.borrow().clone()) else { return vec![] };
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        remote_urls(html)
            .into_iter()
            .filter(|u| {
                let fresh = !s.contains_key(u);
                if fresh {
                    s.insert(u.clone(), State::Fetching);
                }
                fresh
            })
            .map(|u| (u, f.clone()))
            .collect()
    })
}

/// Store what a download brought. An image that can't be kept leaves its
/// link as it is, with one log line that names neither the link nor what
/// came back.
/// Nothing is stored for a link that was forgotten meanwhile ([`forget`]).
pub fn finish(url: &str, got: Result<Vec<u8>, String>, store: &SigImages) {
    if !STATE.with(|s| s.borrow().contains_key(url)) {
        return;
    }
    let kept = match got {
        Err(_) => Err("not downloaded, or over 1 MB"),
        Ok(b) if b.len() > MAX_BYTES => Err("over 1 MB"),
        Ok(b) if sniff(&b).is_none() => Err("not a PNG, JPEG, GIF or WebP image"),
        Ok(b) => store.put(&b).map_err(|_| "could not be written"),
    };
    let state = match kept {
        Ok(u) => State::Kept(u),
        Err(why) => {
            tracing::warn!(why, "signature: a remote image was not kept; its link stays");
            State::Failed
        }
    };
    STATE.with(|s| s.borrow_mut().insert(url.to_string(), state));
}

/// Signatures went with their account (D203), and `deleted` files with them.
/// Links that none of the signatures left (`rows`) has are as new: an
/// account added again has its pictures downloaded again.
pub fn forget<'a>(deleted: &[String], rows: impl Iterator<Item = &'a str>) {
    let used: Vec<String> = rows.flat_map(remote_urls).collect();
    STATE.with(|s| {
        s.borrow_mut().retain(|url, state| match state {
            State::Kept(to) => !super::sig_images::refs(to).iter().any(|n| deleted.contains(n)),
            State::Fetching | State::Failed => used.contains(url),
        })
    });
}

/// Ask again for this signature's images that failed (it was saved again).
pub fn retry(html: &str) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        for u in remote_urls(html) {
            if s.get(&u) == Some(&State::Failed) {
                s.remove(&u);
            }
        }
    });
}

/// `html` with every kept image's link replaced by its `fini-sig:` URL;
/// `None` when there is nothing to replace.
pub fn localise(html: &str) -> Option<String> {
    let mut out = html.to_string();
    for u in remote_urls(html) {
        if let Some(State::Kept(to)) = STATE.with(|s| s.borrow().get(&u).cloned()) {
            out = out.replace(&format!("src=\"{}\"", encode_attr(&u)), &format!("src=\"{to}\""));
        }
    }
    (out != html).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct None_;
    impl Fetcher for None_ {
        fn get(&self, _: &str) -> Result<Vec<u8>, String> {
            Err("fixture".into())
        }
    }

    #[test]
    fn only_small_raster_images_are_kept_and_a_failure_keeps_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let store = SigImages::new(dir.path());
        let html = "<img src=\"https://a.example/l.png?a=1&amp;b=2\"><img src=\"http://a.example/x\"><img src=\"fini-sig:q.png\">";
        assert!(begin(html).is_empty(), "no client, no download");
        set_fetcher(Some(Arc::new(None_)));
        let urls: Vec<String> = begin(html).into_iter().map(|(u, _)| u).collect();
        assert_eq!(urls, ["https://a.example/l.png?a=1&b=2", "http://a.example/x"]);
        assert!(begin(html).is_empty(), "asked once");
        let png = [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], &[0; 8]].concat();
        for bad in [Err("offline".to_string()), Ok(b"<svg onload=x()></svg>".to_vec()), Ok([&png[..], &vec![0; MAX_BYTES]].concat())] {
            finish(&urls[0], bad, &store);
            assert_eq!(localise(html), None, "the link stays");
        }
        assert!(begin(html).is_empty(), "not asked again by itself");
        retry(html);
        assert_eq!(begin(html).len(), 1, "saved again: only the failed one");
        finish(&urls[0], Ok(png), &store);
        let out = localise(html).unwrap();
        assert!(out.starts_with("<img src=\"fini-sig:") && out.contains("\"http://a.example/x\"") && !out.contains("l.png"), "{out}");
        set_fetcher(None);
    }
}
