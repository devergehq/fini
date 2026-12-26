//! `mailto:` links that macOS hands to Fini (14 REQ-PLT-10, REQ-CMP-50).
//!
//! macOS may deliver one at any moment: with the link that starts Fini, while
//! the start waits for `writer.lock`, with no window open, before an account
//! exists, or to a Fini that is ending. So a link goes into a queue, in memory
//! only, and becomes a compose window when there is an account to write from
//! and a main window behind it. Nothing here can send.

use crate::app;
use crate::compose;
use fini_platform::mailto::Mailto;
use futures::channel::mpsc::{unbounded, UnboundedReceiver};
use futures::StreamExt;
use gpui::{App, Global};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A web page can open links by itself: no more than this many in [`WITHIN`],
/// and no more than this many wait.
pub const MOST: usize = 5;
pub const WITHIN: Duration = Duration::from_secs(10);
/// How often waiting links look for their account and window.
const LOOK: Duration = Duration::from_millis(100);
/// An account Settings names may not come back (its sign-in ended): after this
/// a link opens from another one.
const ACCOUNT_WITHIN: Duration = Duration::from_secs(15);

#[derive(Default)]
struct Post {
    links: Vec<String>,
    ending: bool,
}

/// The app's end of the queue [`receiver`] fills.
pub struct Queue {
    post: Arc<Mutex<Post>>,
    came: UnboundedReceiver<()>,
}

/// What `Application::on_open_urls` calls, and the queue it fills. Made before
/// the app runs: a link that starts Fini is delivered during the launch.
pub fn receiver() -> (impl FnMut(Vec<String>) + 'static, Queue) {
    let post = Arc::new(Mutex::new(Post::default()));
    let (tx, came) = unbounded();
    let to = post.clone();
    let receive = move |links: Vec<String>| {
        let mut p = to.lock().unwrap();
        if p.ending {
            return not_opened(links.len());
        }
        p.links.extend(links);
        let _ = tx.unbounded_send(());
    };
    (receive, Queue { post, came })
}

struct Links {
    post: Arc<Mutex<Post>>,
    /// Links that can be read, oldest first.
    waiting: Vec<String>,
    /// When the last ones came.
    came: Vec<Instant>,
    /// The windows of this start are open.
    ready: Option<Instant>,
    looking: bool,
    /// Add Account was opened for the links that wait.
    asked: bool,
}
impl Global for Links {}

/// Take links from `queue` for as long as Fini runs.
pub fn watch(cx: &mut App, mut queue: Queue) {
    cx.set_global(Links { post: queue.post, waiting: vec![], came: vec![], ready: None, looking: false, asked: false });
    cx.on_app_quit(|cx| {
        ending(cx);
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        while queue.came.next().await.is_some() {
            cx.update(arrived);
        }
    })
    .detach();
}

/// The windows of this start are open: links may open theirs.
pub fn ready(cx: &mut App) {
    if cx.has_global::<Links>() {
        let now = cx.background_executor().now();
        cx.global_mut::<Links>().ready.get_or_insert(now);
        look(cx);
    }
}

/// Fini is ending: no link opens a window any more, and the log says how many
/// did not, never what was in them. macOS does not hand them to the next Fini.
pub fn ending(cx: &mut App) {
    if !cx.has_global::<Links>() {
        return;
    }
    let l = cx.global_mut::<Links>();
    let mut p = l.post.lock().unwrap();
    p.ending = true;
    let left = std::mem::take(&mut p.links).len() + std::mem::take(&mut l.waiting).len();
    drop(p);
    if left > 0 {
        not_opened(left);
    }
}

fn not_opened(links: usize) {
    tracing::warn!(links, "mailto: not opened, Fini is ending");
}

fn arrived(cx: &mut App) {
    let now = cx.background_executor().now();
    let l = cx.global_mut::<Links>();
    let links = std::mem::take(&mut l.post.lock().unwrap().links);
    l.came.retain(|t| now.duration_since(*t) < WITHIN);
    let mut too_many = 0;
    for url in links {
        if l.came.len() >= MOST || l.waiting.len() >= MOST {
            too_many += 1;
        } else if let Err(e) = Mailto::read(&url) {
            tracing::info!(reason = ?e, "mailto link not opened");
        } else {
            l.came.push(now);
            l.waiting.push(url);
            l.asked = false;
        }
    }
    if too_many > 0 {
        tracing::warn!(links = too_many, "mailto: not opened, too many at once");
    }
    look(cx);
}

/// Open what waits, one window per turn, until nothing does.
fn look(cx: &mut App) {
    let l = cx.global_mut::<Links>();
    if l.looking || l.ready.is_none() || l.waiting.is_empty() {
        return;
    }
    l.looking = true;
    cx.spawn(async move |cx| {
        while cx.update(step) {
            cx.background_executor().timer(LOOK).await;
        }
    })
    .detach();
}

/// Whether links still wait.
fn step(cx: &mut App) -> bool {
    let l = cx.global_mut::<Links>();
    if l.waiting.is_empty() {
        l.looking = false;
        return false;
    }
    let shared = app::shared(cx);
    let late = {
        let now = cx.background_executor().now();
        cx.global::<Links>().ready.is_some_and(|r| now.duration_since(r) >= ACCOUNT_WITHIN)
    };
    let Some(account) = compose::link_account(&shared, late) else {
        let none = shared.borrow().settings.accounts.is_empty();
        if none && !std::mem::replace(&mut cx.global_mut::<Links>().asked, true) {
            crate::views::settings::open_add_account(cx);
            cx.activate(true);
        }
        return true;
    };
    let Some(main) = app::viewer_windows(cx).into_iter().next() else {
        app::show_main(cx, "a mail link");
        return true;
    };
    // The main window comes to the front once more when it has opened.
    if cx.global::<app::FiniGlobal>().reopening {
        return true;
    }
    let url = cx.global_mut::<Links>().waiting.remove(0);
    if let Some(d) = compose::from_link(&shared, &url, &account) {
        let opening = app::opening(cx, move |s| crate::views::main::model::WindowModel::compose_window(s, d), Some(main.into()));
        cx.spawn(async move |cx| match opening.await {
            Ok(w) => cx.update(|cx| {
                let _ = w.update(cx, |_, window, _| window.activate_window());
                cx.activate(true);
            }),
            Err(e) => tracing::warn!(error = %e, "mailto: no window"),
        })
        .detach();
    }
    true
}
