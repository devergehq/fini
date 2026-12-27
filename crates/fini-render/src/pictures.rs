//! The remote pictures of one message, downloaded beside the window
//! (REQ-RDR-39): a few at a time, in the order the message names them, each
//! once. What has arrived is kept as long as the message is shown.
//!
//! A message that was left asks for nothing more, and what still arrives for
//! it goes nowhere: only its own document waits for it.

use crate::fetch::{Answer, Fetcher};
use blitz_traits::net::{Bytes, NetHandler};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// Downloads running at once for one message.
pub const AT_ONCE: usize = 6;

/// Downloads running at once for all messages: those of a message that was
/// left run out by themselves.
const WORKERS: usize = 24;

/// A message is shown this long before anything is asked for, so that moving
/// through the list with a key held down asks no server anything.
pub const SHOWN_FIRST: Duration = Duration::from_millis(100);

/// What one message may download, over all its pictures.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub bytes: usize,
    /// From the first download to the last one that still counts.
    pub time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self { bytes: 50 << 20, time: Duration::from_secs(60) }
    }
}

/// What became of a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Coming,
    Here,
    Missing,
}

struct State {
    queue: VecDeque<String>,
    running: HashSet<String>,
    /// `None`: it did not come, or was over a limit. It is not asked for again.
    kept: HashMap<String, Option<Bytes>>,
    /// The places in the open document that wait for a URL.
    waiting: HashMap<String, Vec<(String, Box<dyn NetHandler>)>>,
    bytes: usize,
    since: Instant,
    landed: u64,
}

pub struct Pictures {
    fetcher: Arc<dyn Fetcher>,
    loader: Loader,
    limits: Limits,
    state: Mutex<State>,
}

impl Pictures {
    pub fn new(fetcher: Arc<dyn Fetcher>, loader: &Loader, limits: Limits) -> Arc<Self> {
        let state = State { queue: VecDeque::new(), running: HashSet::new(), kept: HashMap::new(), waiting: HashMap::new(), bytes: 0, since: Instant::now(), landed: 0 };
        Arc::new(Self { fetcher, loader: loader.clone(), limits, state: Mutex::new(state) })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The picture at `url`, if it is here; otherwise it is asked for once.
    pub fn ask(self: &Arc<Self>, url: &str) -> Answer {
        let mut s = self.state();
        match s.kept.get(url) {
            Some(Some(b)) => return Answer::Here(b.to_vec()),
            // Its place in the message says that it is missing.
            Some(None) => return Answer::Later(self.clone()),
            None => {}
        }
        // The document that waited for it is about to be laid out again.
        s.waiting.remove(url);
        if !s.running.contains(url) && !s.queue.iter().any(|q| q == url) {
            if s.queue.is_empty() && s.running.is_empty() {
                s.since = Instant::now();
            }
            s.queue.push_back(url.to_string());
            drop(s);
            self.loader.wake(self);
        }
        Answer::Later(self.clone())
    }

    /// Ask for nothing more. What has arrived stays.
    pub fn stop(&self) {
        let mut s = self.state();
        s.queue.clear();
        s.waiting.clear();
    }

    /// The message is opened again: what did not come may be asked for again.
    pub fn again(&self) {
        self.state().kept.retain(|_, b| b.is_some());
    }

    /// The size of what is kept.
    pub fn bytes(&self) -> usize {
        self.state().kept.values().flatten().map(|b| b.len()).sum()
    }

    pub(crate) fn place(&self, url: &str) -> Place {
        match self.state().kept.get(url) {
            None => Place::Coming,
            Some(Some(_)) => Place::Here,
            Some(None) => Place::Missing,
        }
    }

    /// Give `handler` the picture as soon as it is here.
    pub(crate) fn when_here(&self, url: &str, asked: String, handler: Box<dyn NetHandler>) {
        let mut s = self.state();
        match s.kept.get(url).cloned() {
            None => s.waiting.entry(url.to_string()).or_default().push((asked, handler)),
            Some(found) => {
                drop(s);
                give(handler, asked, found);
            }
        }
    }

    /// How many pictures have landed so far, those that did not come too.
    pub fn landed(&self) -> u64 {
        self.state().landed
    }

    /// Whether pictures are still to come.
    pub fn loading(&self) -> bool {
        let s = self.state();
        !s.queue.is_empty() || !s.running.is_empty()
    }

    fn over(&self, s: &State) -> bool {
        s.bytes >= self.limits.bytes || s.since.elapsed() >= self.limits.time
    }

    /// The next URL to download now, or how long until there may be one.
    fn next(&self) -> Result<String, Option<Duration>> {
        let mut s = self.state();
        if s.queue.is_empty() {
            return Err(None);
        }
        if self.over(&s) {
            for url in std::mem::take(&mut s.queue) {
                s.waiting.remove(&url);
                s.kept.insert(url, None);
                s.landed += 1;
            }
            return Err(None);
        }
        // Those that run take the next one when they are done.
        if s.running.len() >= AT_ONCE {
            return Err(None);
        }
        if let Some(wait) = SHOWN_FIRST.checked_sub(s.since.elapsed()).filter(|w| !w.is_zero()) {
            return Err(Some(wait));
        }
        let url = s.queue.pop_front().expect("not empty");
        s.running.insert(url.clone());
        Ok(url)
    }

    fn land(&self, url: String, got: Result<Vec<u8>, String>) {
        let mut s = self.state();
        let late = s.since.elapsed() >= self.limits.time;
        let found = got.ok().filter(|b| !late && s.bytes + b.len() <= self.limits.bytes).map(Bytes::from);
        s.bytes += found.as_ref().map_or(0, |b| b.len());
        s.kept.insert(url.clone(), found.clone());
        let waiting = s.waiting.remove(&url).unwrap_or_default();
        drop(s);
        // The document reads the picture here, not on the window's thread.
        for (asked, handler) in waiting {
            give(handler, asked, found.clone());
        }
        let mut s = self.state();
        s.running.remove(&url);
        s.landed += 1;
    }
}

fn give(handler: Box<dyn NetHandler>, asked: String, found: Option<Bytes>) {
    // A picture that cannot be read is one that did not come.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match found {
        Some(b) => handler.bytes(asked, b),
        None => handler.error(asked, "it did not come".into()),
    }));
}

/// The threads that download, shared by the messages of an app.
#[derive(Clone, Default)]
pub struct Loader(Arc<Mutex<Queue>>);

#[derive(Default)]
struct Queue {
    /// Messages with pictures to ask for, the last opened last.
    open: Vec<Weak<Pictures>>,
    workers: usize,
}

impl Loader {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake(&self, p: &Arc<Pictures>) {
        let mut q = self.lock();
        if !q.open.iter().any(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(p))) {
            q.open.push(Arc::downgrade(p));
        }
        let wanted = p.state().queue.len().min(AT_ONCE);
        let running = p.state().running.len();
        if running < wanted && q.workers < WORKERS {
            let me = self.clone();
            if std::thread::Builder::new().name("fini-pictures".into()).spawn(move || me.work()).is_ok() {
                q.workers += 1;
            }
        }
    }

    fn work(&self) {
        while let Some((p, url)) = self.take() {
            // Only the message holds on to its pictures: once it is left,
            // what comes back has nowhere to go.
            let (fetcher, p) = (p.fetcher.clone(), Arc::downgrade(&p));
            let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fetcher.get(&url))).unwrap_or_else(|_| Err("the download failed".into()));
            if let Some(p) = p.upgrade() {
                p.land(url, got);
            }
        }
    }

    /// The next picture to download, the message opened last first. None ends
    /// the thread.
    fn take(&self) -> Option<(Arc<Pictures>, String)> {
        loop {
            let mut q = self.lock();
            let mut soonest: Option<Duration> = None;
            let mut i = q.open.len();
            while i > 0 {
                i -= 1;
                let Some(p) = q.open[i].upgrade() else {
                    q.open.remove(i);
                    continue;
                };
                match p.next() {
                    Ok(url) => return Some((p, url)),
                    Err(Some(wait)) => soonest = Some(soonest.map_or(wait, |s| s.min(wait))),
                    Err(None) => {
                        if p.state().queue.is_empty() {
                            q.open.remove(i);
                        }
                    }
                }
            }
            let Some(wait) = soonest else {
                q.workers -= 1;
                return None;
            };
            drop(q);
            std::thread::sleep(wait);
        }
    }
}
