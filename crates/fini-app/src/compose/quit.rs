//! Quitting (REQ-CMP-56): every way Fini ends runs [`before_quit`] in GPUI's
//! quit hook, log out and shut down included. It keeps the unsaved drafts on
//! this Mac first, saves them to Gmail next, and waits [`WAIT`] at most. In the
//! same time the changes that wait for sync's outbox are saved on this Mac
//! (D242). It runs draft saves only: nothing is sent by quitting.

use super::composer::ComposerId;
use super::engine::{futures_of, Done, EngineRef, Job, QuitState};
use super::ComposeArea;
use crate::views::main::model::SharedRef;
use crate::views::main::MainView;
use fini_provider::ProviderError;
use std::collections::HashSet;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

/// The longest a quit waits, for all drafts and changes together.
pub const WAIT: Duration = Duration::from_secs(5);

/// Where finished provider calls arrive. The quit hook reads it while it
/// holds the UI thread, so a save already under way is not lost.
pub struct Results {
    tx: Sender<Done>,
    rx: Receiver<Done>,
}

impl Default for Results {
    fn default() -> Self {
        let (tx, rx) = channel();
        Results { tx, rx }
    }
}

impl Results {
    /// Run a provider call on the app's executor; its result arrives here.
    pub fn run(&self, f: super::JobFuture) -> tokio::task::JoinHandle<()> {
        let tx = self.tx.clone();
        crate::integration::runtime::spawn(async move {
            if let Some(d) = f.await {
                let _ = tx.send(d);
            }
        })
    }

    pub fn take(&self) -> Option<Done> {
        self.rx.try_recv().ok()
    }
}

/// Save every unsaved draft to Gmail and wait for the answers. One that
/// fails is not tried again, one whose formatting is asked about is left as it is.
pub fn save_unsaved(eng: &EngineRef, results: &Results, wait: Duration) {
    if !eng.borrow().online {
        return;
    }
    eng.borrow_mut().try_before_quit();
    let until = Instant::now() + wait;
    let mut failed: HashSet<ComposerId> = HashSet::new();
    loop {
        let (jobs, backends) = {
            let mut e = eng.borrow_mut();
            for id in e.unsaved() {
                if !failed.contains(&id) {
                    e.save_now(id);
                }
            }
            let (saves, rest): (Vec<_>, Vec<_>) = e.take_jobs().into_iter().partition(|j| matches!(j, Job::SaveDraft { .. }));
            e.jobs = rest;
            (saves, e.backends.clone())
        };
        for f in futures_of(jobs, backends) {
            results.run(f);
        }
        if !eng.borrow().composers.values().any(|c| c.saving) {
            return;
        }
        let Ok(done) = results.rx.recv_timeout(until.saturating_duration_since(Instant::now())) else {
            tracing::warn!("quit: the wait for Gmail ran out");
            return;
        };
        if let Done::DraftSaved { composer, result: Err(e), .. } = &done {
            if *e != ProviderError::NotFound {
                failed.insert(*composer);
            }
        }
        eng.borrow_mut().apply(done);
    }
}

/// What was typed last reaches its composer, and the engine knows which
/// drafts a window shows.
fn gather(cx: &mut gpui::App, shared: &SharedRef, eng: &EngineRef) {
    let mut open = HashSet::new();
    for h in cx.windows().into_iter().filter_map(|w| w.downcast::<MainView>()) {
        let _ = h.update(cx, |v, _, _| {
            if std::rc::Rc::ptr_eq(&v.model.shared, shared) {
                crate::areas::with_area(&mut v.model, |a: &mut ComposeArea, w| {
                    a.link(w, eng);
                    open.extend(a.active());
                });
            }
        });
    }
    eng.borrow_mut().open = open;
}

/// Keep, save, and keep what is left. The file comes first, so that a Mac
/// that ends Fini during the wait loses nothing. An error: some draft is
/// neither in Gmail nor on this Mac.
pub fn before_quit(cx: &mut gpui::App, shared: &SharedRef, results: &Results, wait: Duration) -> std::io::Result<()> {
    let until = Instant::now() + wait;
    let hub = crate::integration::hub();
    // Written beside the drafts, which may have to wait for Gmail. They don't
    // wait for it: if sync has the model now, `finish_waiting` asks again.
    if let Some(h) = &hub {
        h.try_keep_waiting();
    }
    let drafts = keep_and_save(cx, shared, results, wait);
    if let Some(h) = &hub {
        h.finish_waiting(until);
    }
    drafts
}

fn keep_and_save(cx: &mut gpui::App, shared: &SharedRef, results: &Results, wait: Duration) -> std::io::Result<()> {
    let eng = super::engine(shared);
    // Before the drafts, which may have to wait for Gmail.
    save_outbox(&eng);
    gather(cx, shared, &eng);
    let first = eng.borrow_mut().keep_unsaved();
    if eng.borrow().unsaved().is_empty() {
        // Gmail has every text; only the windows are not remembered whole.
        if let Err(e) = first {
            tracing::warn!(kind = ?e.kind(), "quit: the open drafts could not be written");
        }
        return Ok(());
    }
    save_unsaved(&eng, results, wait);
    let mut e = eng.borrow_mut();
    let left = e.unsaved().len();
    tracing::info!(left, "quit: drafts saved");
    let last = e.keep_unsaved();
    if left == 0 {
        return Ok(());
    }
    // The first file holds the same texts, if only the second failed.
    first.or(last)
}

/// An Outbox whose last save failed is saved again: the first step of
/// whatever comes before the end of Fini.
fn save_outbox(eng: &EngineRef) {
    eng.borrow_mut().save_again();
}

/// Say `line` in the main windows' banner, once.
fn say(shared: &SharedRef, line: String) {
    if !shared.borrow().mailbox.notices.contains(&line) {
        crate::views::main::model::notice(shared, line);
    }
}

/// What a quit asks before anything else: about a draft whose own question is
/// open (REQ-CMP-55), else about a message that waits (REQ-CMP-38). Returns
/// whether it asks. Asked again, it is the same question.
pub(super) fn asks(shared: &SharedRef, eng: &EngineRef) -> bool {
    let drafts = eng.borrow().asking();
    if !drafts.is_empty() {
        eng.borrow_mut().focus_requests.extend(drafts);
        say(shared, DRAFT_ASKS.into());
        return true;
    }
    save_outbox(eng);
    let asks = eng.borrow_mut().ask_to_quit();
    asks
}

/// Every quit begins here, whichever window is in front, and with none open
/// (D251). In a mail window [`asks`] and [`quit`] are its two halves. Returns
/// whether Fini quits. Not from inside a window's update.
pub fn ask(cx: &mut gpui::App) -> bool {
    let ends = may_end(cx);
    if ends {
        end(cx);
    }
    ends
}

/// Whether Fini may end now: nothing is left to ask, and every draft is kept.
/// If not, what is asked is in front.
pub fn may_end(cx: &mut gpui::App) -> bool {
    let shared = crate::app::shared(cx);
    let eng = super::engine(&shared);
    let draft = !eng.borrow().asking().is_empty();
    if asks(&shared, &eng) {
        show(cx, &eng, draft);
        return false;
    }
    ready(cx)
}

/// Go on with a quit whose question is answered, or that had none. It still
/// asks if a message waits that the Outbox's file does not have, and says so
/// if an unsaved draft can be kept nowhere. Returns whether it quits. Not from
/// inside a window's update.
pub fn quit(cx: &mut gpui::App) -> bool {
    let ends = ready(cx);
    if ends {
        end(cx);
    }
    ends
}

/// End Fini. macOS asks once more whether it may, and is not kept waiting.
pub fn end(cx: &mut gpui::App) {
    fini_platform::appevents::ending();
    cx.quit();
}

/// Bring what the quit asks to the front: the `draft`'s own window, or a mail
/// window, as each of them shows the question about a message.
fn show(cx: &mut gpui::App, eng: &EngineRef, draft: bool) {
    let mail: Vec<_> = cx.windows().into_iter().filter_map(|w| w.downcast::<MainView>()).collect();
    let front = cx.active_window();
    let mail_in_front = front.and_then(|w| w.downcast::<MainView>()).is_some();
    tracing::info!(draft, window_in_front = front.is_some(), mail_in_front, "quit: asking");
    // Another app may be in front, as when the Dock asks.
    cx.activate(true);
    if !(mail_in_front || draft && !mail.is_empty()) {
        let why = "a quit asks about a message";
        match mail.first() {
            Some(h) if crate::app::viewer_windows(cx).is_empty() => crate::app::bring_forward(cx, *h, why),
            _ => crate::app::show_main(cx, why),
        }
    }
    cx.refresh_windows();
    // The ticker brings the draft's window.
    eng.borrow().wake();
}

fn ready(cx: &mut gpui::App) -> bool {
    let shared = crate::app::shared(cx);
    let eng = super::engine(&shared);
    let as_drafts = eng.borrow().quit == Some(QuitState::AsDrafts);
    save_outbox(&eng);
    let asks = {
        let mut e = eng.borrow_mut();
        !as_drafts && e.save_failed && e.ask_to_quit()
    };
    if asks {
        tracing::info!("quit: a message waits and the Outbox is not saved; asking");
        show(cx, &eng, false);
        return false;
    }
    gather(cx, &shared, &eng);
    let kept = eng.borrow_mut().keep_unsaved();
    if let Err(e) = kept {
        tracing::warn!(kind = ?e.kind(), "quit: drafts could not be kept on this Mac");
        let results = super::results(cx);
        if before_quit(cx, &shared, &results, WAIT).is_err() && !eng.borrow().unsaved().is_empty() {
            if as_drafts {
                // Fini goes on, and so do the messages.
                let mut e = eng.borrow_mut();
                e.quit = None;
                e.persist();
            }
            refuse(cx);
            return false;
        }
    }
    // macOS ends Fini a moment later: a mail link may still come.
    crate::launch::links::ending(cx);
    true
}

pub const DRAFT_ASKS: &str = "Fini did not quit: a draft has a change that is not saved. Choose Edit anyway or Cancel in it first.";
pub const REFUSED: &str = "Fini did not quit";
pub const REFUSED_WHY: &str = "A draft is not saved: Fini could not reach Gmail, and could not write to this Mac's disk. Free some space or go online, then quit again.";

/// The window with the alert that Fini did not quit, while it is open.
struct Refused(gpui::AnyWindowHandle);
impl gpui::Global for Refused {}

fn refuse(cx: &mut gpui::App) {
    const WHY: &str = "a quit was refused";
    let open = cx.try_global::<Refused>().map(|r| r.0);
    if let Some(h) = open.filter(|h| cx.windows().contains(h)) {
        return crate::app::bring_forward(cx, h, WHY);
    }
    let Some(h) = cx.windows().into_iter().find_map(|w| w.downcast::<MainView>()) else {
        say(&crate::app::shared(cx), format!("{REFUSED}. {REFUSED_WHY}"));
        crate::app::show_main(cx, WHY);
        return;
    };
    // First, so that the alert comes once the window is back from the Dock.
    crate::app::bring_forward(cx, h, WHY);
    let answer = h.update(cx, |_, window, cx| window.prompt(gpui::PromptLevel::Warning, REFUSED, Some(REFUSED_WHY), &["OK"], cx));
    let Ok(answer) = answer else { return };
    cx.set_global(Refused(h.into()));
    cx.spawn(async move |cx| {
        // Also over when its window closes, and another may have one by then.
        let _ = answer.await;
        cx.update(|cx| {
            if cx.try_global::<Refused>().is_some_and(|r| r.0 == h.into()) {
                cx.remove_global::<Refused>();
            }
        });
    })
    .detach();
}
