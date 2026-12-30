//! The renderer's only window to resources (REQ-RDR-04, REQ-RDR-10, REQ-RDR-16).
//!
//! Blitz asks this provider for every URL in the document. It answers
//! `fini-cid:` from the message's own MIME parts, `fini-blocked:<id>` from
//! bytes Fini has already fetched under the remote-content policy, and raster
//! `data:` URLs locally. Every other request fails. It never opens a socket.

use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use std::collections::HashMap;
use crate::pictures::{Pictures, Place};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct LocalNet {
    cids: HashMap<String, Vec<u8>>,
    fetched: Mutex<HashMap<usize, Vec<u8>>>,
    /// Still to come, by id: where from, and its URL there.
    coming: Mutex<HashMap<usize, (Arc<Pictures>, String)>>,
    log: Mutex<Vec<String>>,
}

impl LocalNet {
    pub fn new(cids: HashMap<String, Vec<u8>>) -> Self {
        Self { cids, ..Default::default() }
    }

    /// Make a fetched resource available to the renderer.
    pub fn provide(&self, id: usize, bytes: Vec<u8>) {
        self.fetched.lock().unwrap().insert(id, bytes);
    }

    /// A resource that lands in the document once it has been fetched.
    pub fn expect(&self, id: usize, from: Arc<Pictures>, url: String) {
        self.coming.lock().unwrap().insert(id, (from, url));
    }

    fn coming(&self, url: &str) -> Option<(Arc<Pictures>, String)> {
        let id: usize = url.strip_prefix("fini-blocked:")?.parse().ok()?;
        self.coming.lock().unwrap().get(&id).cloned()
    }

    /// What became of a `fini-blocked:` URL that was to come.
    pub fn place(&self, url: &str) -> Option<Place> {
        self.coming(url).map(|(from, u)| from.place(&u))
    }

    /// Every URL the renderer asked for, in order.
    pub fn requests(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn resolve(&self, url: &str) -> Option<Vec<u8>> {
        if let Some(cid) = url.strip_prefix("fini-cid:") {
            let cid = percent_decode(cid);
            return self
                .cids
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&cid))
                .map(|(_, v)| v.clone());
        }
        if let Some(id) = url.strip_prefix("fini-blocked:") {
            let id: usize = id.parse().ok()?;
            return self.fetched.lock().unwrap().get(&id).cloned();
        }
        if url.starts_with("data:") && crate::css::is_raster_data_url(url) {
            let (meta, data) = url[5..].split_once(',')?;
            if meta.ends_with(";base64") {
                use base64::Engine;
                return base64::engine::general_purpose::STANDARD.decode(data.trim()).ok();
            }
            return Some(percent_decode(data).into_bytes());
        }
        None
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl NetProvider for LocalNet {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        self.log.lock().unwrap().push(url.clone());
        if let Some((from, u)) = self.coming(&url) {
            return from.when_here(&u, url, handler);
        }
        match self.resolve(&url) {
            Some(bytes) => handler.bytes(url, Bytes::from(bytes)),
            None => handler.error(url, "blocked by Fini".into()),
        }
    }
}
