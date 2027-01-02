//! Live search: what turns a typed query into rows on screen (07 "How they
//! combine").
//!
//! [`SearchArea::run_query`](super::SearchArea) calls [`start`]. With a
//! [`Backend`] installed (the integration installs one over its hub at boot),
//! it:
//! 1. paints the local full-text results at once, before any provider answers
//!    (07: "Local results paint first");
//! 2. starts one task on the app's tokio runtime (`integration::runtime::spawn`)
//!    that fans the query out to every searchable account's
//!    `Arc<dyn Provider>` (`search_threads`, then `thread_meta`) through the
//!    [`Engine`], streaming each change of the merge back;
//! 3. delivers every change on the UI thread with [`super::deliver`], so the
//!    selection and its screen position hold while late accounts arrive
//!    (REQ-SRC-28).
//!
//! The task stays alive after the first pages to serve Load more (REQ-SRC-27)
//! and the error chip's retry (REQ-SRC-05). A new query aborts the previous
//! task, and anything it had in flight is dropped on arrival.
//!
//! Saved-search counts (REQ-SRC-20) go the same way: the provider pages are
//! fetched on the runtime and recorded on the UI thread.

use super::engine::{Engine, LocalData};
use super::merge::Merge;
use super::plan::SearchAccount;
use super::query::Node;
use super::saved::{Trigger, COUNT_PAGE};
use super::source::{Hit, SearchSource};
use super::SearchArea;
use futures::channel::mpsc::{unbounded, UnboundedSender};

use futures::StreamExt;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_provider::ProviderError;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// How often the UI thread offers saved searches a count refresh. Each
/// (search, account) still fetches at most every 5 minutes (REQ-SRC-20).
pub const COUNT_TICK: Duration = Duration::from_secs(60);
/// Load more starts when the cursor comes within this many rows of the end.
pub const LOAD_MORE_WITHIN: usize = 10;

/// What a live search needs from the running app.
pub trait Backend {
    /// Every searchable account with its provider-backed source.
    fn accounts(&self) -> Vec<(SearchAccount, Arc<dyn SearchSource>)>;
    /// The store and audit log (Local-only `class:`, `agent:`, recent sync).
    fn local(&self) -> Arc<dyn LocalData>;
    /// The local full-text index's matches for `query`, on `accounts`.
    fn fts(&self, _query: &Node, _accounts: &[AccountId]) -> Vec<Hit> {
        vec![]
    }
    /// Fetch one result thread through its account's provider, for a row
    /// the synced mailbox does not hold. `None` when the account has no
    /// provider.
    fn fetch_thread(&self, _account: &AccountId, _thread: &ThreadId) -> Option<futures::future::BoxFuture<'static, Result<Fetched, ProviderError>>> {
        None
    }
    /// Milliseconds since the epoch.
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
    }
}

/// A thread fetched for the reader: its messages and their raw sources.
pub struct Fetched {
    pub messages: Vec<fini_core::mail::Message>,
    pub raw: Vec<(MessageId, Vec<u8>)>,
}

/// A control message to a running search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ctl {
    LoadMore,
    Retry(AccountId),
}

/// The running search behind a window's result list.
pub struct Running {
    pub id: u64,
    /// The text of the view it serves (a query, or a saved search's name).
    pub view: String,
    /// The query that ran.
    pub query: String,
    ctl: UnboundedSender<Ctl>,
    abort: tokio::task::AbortHandle,
    /// A Load more is in flight; the next delivery clears it.
    pub loading: bool,
    /// When the servers are asked (the results footer's time starts here).
    pub started: std::time::Instant,
}

impl Running {
    pub fn send(&self, c: Ctl) {
        let _ = self.ctl.unbounded_send(c);
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Cancellation: a replaced or closed search stops paging.
        self.abort.abort();
    }
}

struct Driver {
    acx: gpui::AsyncApp,
    backend: Rc<dyn Backend>,
}

thread_local! {
    static DRIVER: RefCell<Option<Rc<Driver>>> = const { RefCell::new(None) };
}

static RUN: AtomicU64 = AtomicU64::new(1);

/// Install the live search backend for this (the UI) thread, and start the
/// saved-search count refresh.
pub fn install(cx: &mut gpui::App, backend: Rc<dyn Backend>) {
    let d = Rc::new(Driver { acx: cx.to_async(), backend });
    DRIVER.with(|x| *x.borrow_mut() = Some(d));
    cx.spawn(async move |cx| loop {
        let _ = cx.update(|cx| refresh_counts(cx, Trigger::Sync));
        cx.background_executor().timer(COUNT_TICK).await;
    })
    .detach();
    // A search view opened without typing (sidebar, palette, split) gets a run.
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(ENSURE_TICK).await;
        let _ = cx.update(ensure_all);
    })
    .detach();
}

/// How often windows showing a search with no live run are given one.
pub const ENSURE_TICK: Duration = Duration::from_millis(200);

/// Give every window that shows a search without a live run one.
pub fn ensure_all(cx: &mut gpui::App) {
    for win in cx.windows() {
        let Some(h) = win.downcast::<crate::views::main::MainView>() else { continue };
        let _ = h.update(cx, |v, window, cx| {
            if super::reply::reply_when_here(&mut v.model) | crate::inbox::when_here::run_what_is_here(&mut v.model) {
                v.after_change(window, cx);
            }
            if !matches!(v.model.view, crate::state::mailbox::View::Search(_)) {
                // Coming back to the results selects the row again.
                super::area(&mut v.model, |s, _| s.looked = None);
                return;
            }
            if super::area(&mut v.model, |s, w| s.ensure_live(w)).unwrap_or(false) {
                cx.notify();
            }
            // The selected row may be one the mailbox never synced.
            open_remote(&mut v.model);
        });
    }
}

/// Remove the backend (tests).
pub fn uninstall() {
    DRIVER.with(|x| *x.borrow_mut() = None);
}

fn driver() -> Option<Rc<Driver>> {
    DRIVER.with(|x| x.borrow().clone())
}

/// Whether a backend is installed on this thread.
pub fn installed() -> bool {
    driver().is_some()
}

/// Start `text` for the window that owns `area`: local results first, then,
/// once `pause` has passed without a newer search, the provider
/// fan-out. Replaces (and so cancels) the area's previous run.
pub fn start(area: &mut SearchArea, w: &mut crate::views::main::model::WindowModel, view: &str, text: &str, pause: Duration) {
    let Some(d) = driver() else { return };
    let Ok(Some(query)) = super::query::parse(text) else { return };
    area.current = None;
    area.looked = None;
    let accounts = d.backend.accounts();
    for (a, _) in &accounts {
        area.account_names.insert(a.id.to_string(), a.name.clone());
    }
    let engine = Engine { accounts, local: d.backend.local() };
    let now = d.backend.now_ms();
    let Ok(Some(mut session)) = engine.start(text, now) else { return };
    let routed: Vec<AccountId> = session.plan.accounts.iter().map(|p| p.account.clone()).collect();
    let plain = session.plan.accounts.iter().all(|p| p.agents.is_empty() && p.local_class.is_none());
    if plain && !routed.is_empty() {
        let fts = d.backend.fts(&query, &routed);
        let have: std::collections::BTreeSet<_> = session.merge.local.iter().map(|h| h.key()).collect();
        session.merge.local.extend(fts.into_iter().filter(|h| !have.contains(&h.key())));
    }
    // Paint the local rows now, before any provider has been asked.
    super::deliver_into(area, w, text, &session.merge);

    let id = RUN.fetch_add(1, Ordering::Relaxed);
    let (out_tx, out_rx) = std::sync::mpsc::channel::<Merge>();
    let (ctl_tx, mut ctl_rx) = unbounded::<Ctl>();
    let handle = crate::integration::runtime::spawn(async move {
        let send = |m: &Merge| {
            let _ = out_tx.send(m.clone());
        };
        if !pause.is_zero() {
            // Typed over within the pause: this task is aborted unsent.
            tokio::time::sleep(pause).await;
        }
        session.run(send).await;
        while let Some(c) = ctl_rx.next().await {
            match c {
                Ctl::LoadMore => {
                    session.load_more().await;
                }
                Ctl::Retry(a) => session.retry(&a).await,
            }
            send(&session.merge);
        }
    });
    area.current = Some(Running { id, view: view.to_string(), query: text.to_string(), ctl: ctl_tx, abort: handle.abort_handle(), loading: false, started: std::time::Instant::now() + pause });
    let q = text.to_string();
    d.acx
        .spawn(async move |cx| loop {
            cx.background_executor().timer(POLL).await;
            // Each merge holds everything so far: only the newest matters.
            let (latest, done) = drain(&out_rx);
            if let Some(m) = latest {
                if !cx.update(|cx| deliver_to_run(cx, id, &q, &m)) {
                    break;
                }
            }
            if done {
                break;
            }
        })
        .detach();
}

/// How often the UI thread collects a running search's pages. The runtime
/// never wakes a UI task itself; the UI polls, as the hub's mirror does.
pub const POLL: Duration = Duration::from_millis(30);

/// Everything waiting on `rx`: the newest value, and whether the sender is gone.
fn drain<T>(rx: &std::sync::mpsc::Receiver<T>) -> (Option<T>, bool) {
    let mut latest = None;
    loop {
        match rx.try_recv() {
            Ok(m) => latest = Some(m),
            Err(std::sync::mpsc::TryRecvError::Empty) => return (latest, false),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return (latest, true),
        }
    }
}

/// Deliver `m` to the window whose current run is `id`. False once no
/// window holds that run (it was replaced or the window closed).
fn deliver_to_run(cx: &mut gpui::App, id: u64, q: &str, m: &Merge) -> bool {
    let mut alive = false;
    for win in cx.windows() {
        let Some(h) = win.downcast::<crate::views::main::MainView>() else { continue };
        let _ = h.update(cx, |v, _, cx| {
            let ours = super::area(&mut v.model, |a, _| {
                let ours = a.current.as_ref().is_some_and(|r| r.id == id);
                if ours {
                    if let Some(r) = a.current.as_mut() {
                        r.loading = false;
                    }
                }
                ours
            })
            .unwrap_or(false);
            if ours {
                alive = true;
                super::deliver(&mut v.model, q, m);
                cx.notify();
            }
        });
    }
    alive
}

/// Ask the window's running search for more rows, unless every account is
/// exhausted or a Load more is already in flight.
pub fn load_more(area: &mut SearchArea) -> bool {
    let Some(r) = area.current.as_mut() else { return false };
    if r.loading || area.merges.get(&r.query).is_some_and(|m| m.load_more_targets().is_empty()) {
        return false;
    }
    r.loading = true;
    r.send(Ctl::LoadMore);
    true
}

/// Refresh every window's saved-search counts that are due, through the
/// providers on the runtime; each count lands on the UI thread.
pub fn refresh_counts(cx: &mut gpui::App, why: Trigger) {
    for win in cx.windows() {
        let Some(h) = win.downcast::<crate::views::main::MainView>() else { continue };
        let _ = h.update(cx, |v, _, _| {
            let names: Vec<String> = super::area(&mut v.model, |a, _| a.saved.list.iter().map(|s| s.name.clone()).collect()).unwrap_or_default();
            for n in names {
                super::area(&mut v.model, |a, _| refresh_count(a, &n, why));
            }
        });
    }
}

/// Fetch `name`'s unread count from every account it is due on.
pub fn refresh_count(area: &mut SearchArea, name: &str, _why: Trigger) {
    let Some(d) = driver() else { return };
    let now = d.backend.now_ms();
    let Some(q) = area.saved.count_query(name) else { return };
    let due: Vec<(AccountId, Arc<dyn SearchSource>)> =
        d.backend.accounts().into_iter().filter(|(a, _)| area.saved.claim(name, &a.id, now)).map(|(a, s)| (a.id, s)).collect();
    if due.is_empty() {
        return;
    }
    let name = name.to_string();
    let (tx, rx) = std::sync::mpsc::channel::<(AccountId, Option<(u32, bool)>)>();
    let _ = crate::integration::runtime::spawn(async move {
        for (a, src) in due {
            let r = src.threads(&q, None, COUNT_PAGE).await.ok().map(|p| (p.hits.len() as u32, p.next.is_some()));
            let _ = tx.send((a, r));
        }
    });
    d.acx
        .spawn(async move |cx| loop {
            cx.background_executor().timer(POLL).await;
            let mut got = vec![];
            let done = loop {
                match rx.try_recv() {
                    Ok(x) => got.push(x),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break false,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break true,
                }
            };
            for (a, r) in got {
                let _ = cx.update(|cx| {
                    for win in cx.windows() {
                        let Some(h) = win.downcast::<crate::views::main::MainView>() else { continue };
                        let _ = h.update(cx, |v, _, cx| {
                            super::area(&mut v.model, |s, _| match r {
                                Some((n, more)) => s.saved.record(&name, &a, n, more, now),
                                None => s.saved.release(&name, &a),
                            });
                            v.model.refresh_derived();
                            cx.notify();
                        });
                    }
                });
            }
            if done {
                break;
            }
        })
        .detach();
}

/// The focused search row is a thread the synced mailbox does not hold:
/// fetch it through its account's provider on the runtime, and hand it to the
/// reader on the UI thread. True when a fetch started.
pub fn open_remote(w: &mut crate::views::main::model::WindowModel) -> bool {
    super::area(w, |a, w| open_remote_from(a, w)).unwrap_or(false)
}

/// [`open_remote`] with the window's search area in hand.
pub fn open_remote_from(a: &mut SearchArea, w: &mut crate::views::main::model::WindowModel) -> bool {
    let Some(d) = driver() else { return false };
    // The area is detached from `w` here, so read the focused row from it.
    if w.search_preview {
        return false; // nothing is selected while the query is typed
    }
    let Some(hit) = a.query_of(&w.view).and_then(|q| a.under(w, &q, &a.tab).into_iter().nth(w.cursor)) else { return false };
    let (account, thread) = (hit.account, hit.thread);
    let selected = a.looked.as_ref() != Some(&thread);
    a.looked = Some(thread.clone());
    if w.shared.borrow().mailbox.thread(&thread).is_some() {
        return false;
    }
    let key = (account.clone(), thread.clone());
    {
        // This runs on every [`ENSURE_TICK`]: a failed fetch waits for the
        // user to select the row again, or for the account to be back.
        let sh = crate::reader::shared();
        let s = sh.borrow();
        if s.remote.threads.contains_key(&thread) || !s.remote.results.wants(&key, selected) {
            return false;
        }
    }
    let Some(fut) = d.backend.fetch_thread(&account, &thread) else { return false };
    crate::reader::shared().borrow_mut().remote.results.start(key);
    let (tx, rx) = std::sync::mpsc::channel::<Result<Fetched, ProviderError>>();
    let _ = crate::integration::runtime::spawn(async move {
        let _ = tx.send(fut.await);
    });
    d.acx
        .spawn(async move |cx| loop {
            cx.background_executor().timer(POLL).await;
            let (got, done) = drain(&rx);
            if let Some(r) = got {
                match r {
                    Ok(f) => {
                        let raw = f.raw.into_iter().map(|(id, b)| (account.clone(), id, b)).collect();
                        crate::reader::remote_arrived(thread.clone(), f.messages, raw);
                    }
                    Err(e) => {
                        eprintln!("fini: fetching a search result: {e}");
                        crate::reader::remote_failed(&account, &thread, (&e).into());
                    }
                }
                let _ = cx.update(|cx| cx.refresh_windows());
                break;
            }
            if done {
                crate::reader::remote_failed(&account, &thread, crate::reader::fetch::Why::Other);
                let _ = cx.update(|cx| cx.refresh_windows());
                break;
            }
        })
        .detach();
    true
}
