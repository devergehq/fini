//! Opening the mail stored on this Mac and connecting the accounts to it: at a launch, and
//! when the person chose to start again because the store's key is missing (D271).

use super::{connector, install, leaving, not_available, on, reconnect_all, Connector, DesktopOpener, NoConnector};
use crate::attachments::desktop::Desktop;
use crate::integration::engine::Hub;
use crate::storage::Storage;
use crate::views::main::model::SharedRef;
use fini_core::ids::{AccountId, DraftId};
use fini_core::SecretStore;
use fini_platform::lock::WriterLock;
use fini_sync::GoogleOrigin;
use fini_store::{swap, StoreError, StorePaths};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const TITLE: &str = "Fini can't open the mail stored on this Mac";
/// Approved by Patrick (Q40 and Q44): not one word may change without a new yes.
pub const TEXT: [&str; 3] = [
    "Its key is missing from the Keychain. This happens after a move to a new Mac. Fini can start again and load your mail from Gmail. You then sign in to each account again.",
    "You lose: snooze times, Screener decisions, the classes you chose, which senders may load pictures, and changes and calendar answers that had not reached Google.",
    "You keep: your mail in Gmail, settings, signatures, drafts and unsent messages. Fini asks before it sends one of those.",
];

/// Where the mail is, and what an open store needs around it.
#[derive(Clone)]
pub struct Place {
    pub secrets: Arc<dyn SecretStore>,
    pub paths: StorePaths,
    /// Held as long as the app runs.
    pub lock: &'static WriterLock,
    pub hub: Arc<Hub>,
    /// Whose sign-in and mail: Google's, and a local one in tests.
    pub origin: GoogleOrigin,
    pub desktop: Arc<dyn Desktop>,
    pub downloads: PathBuf,
    /// From [`leaving::texts`]: accounts on their way out with texts that could not be deleted.
    /// They keep their mark, however often the store is opened in this run.
    pub left: Vec<AccountId>,
    /// [`leaving::AFTER`], less in tests.
    pub after: Duration,
}

thread_local! {
    static PLACE: RefCell<Option<Place>> = const { RefCell::new(None) };
    static ASKS: Cell<bool> = const { Cell::new(false) };
}

/// Open the store, and every account in Settings goes back to sync and compose. If the store
/// does not open, the person is told why; if its key is missing, they are asked too.
/// Whether it is open.
pub fn open(cx: &mut gpui::App, shared: &SharedRef, place: Place) -> bool {
    let opened = on(place.secrets.clone(), place.paths.clone(), place.lock);
    ASKS.set(opened.as_ref().err() == Some(&NoConnector::KeyMissing));
    PLACE.set(Some(place.clone()));
    let c = match opened {
        Ok(c) => Connector { origin: place.origin.clone(), opener: Arc::new(DesktopOpener(place.desktop.clone())), ..c },
        Err(why) => {
            not_available(shared, why);
            return false;
        }
    };
    // The store behind the reader (raw cache), the attachment strip and sync's per-message
    // hook (cache::from_source), before any window opens.
    let settings = shared.borrow().settings.clone();
    if let Some(store) = c.wipe.clone() {
        let storage = Storage::new(store, place.desktop, place.downloads);
        storage.install(Some(&place.hub));
        let accounts = settings.accounts.iter().map(|a| a.account_id()).collect();
        if !settings.unopened {
            crate::storage::sweep::later(storage.store, storage.raw, accounts);
        }
    }
    let compose = crate::compose::engine(shared);
    reconnect_all(&c, &settings, &place.hub, &compose);
    leaving::finish(cx, shared, &c, &place.hub, place.left, place.after);
    install(c);
    // All in them can be loaded again. What can't be deleted now goes at a later start.
    let paths = place.paths;
    crate::integration::runtime::runtime().spawn_blocking(move || {
        if let Err(e) = swap::delete_old_caches(&paths) {
            tracing::warn!(kind = ?e.kind(), "store: an old cache could not be deleted");
        }
    });
    true
}

/// Whether the person is asked to start again.
pub fn asks() -> bool {
    ASKS.get()
}

/// *Not Now*: nothing happens. The next start asks again.
pub fn not_now() {
    ASKS.set(false);
}

/// The banner says `why`, and no other reason any more.
fn says(shared: &SharedRef, why: Option<NoConnector>) {
    let reason = |l: &String| [NoConnector::KeyMissing, NoConnector::Keychain, NoConnector::Store].iter().any(|n| n.says() == l);
    if let Some(hub) = crate::integration::hub() {
        hub.triage.lock().unwrap().banners.retain(|l| !reason(l));
    }
    shared.borrow_mut().mailbox.notices.retain(|l| !reason(l));
    super::WHY_NOT.set(None);
    if let Some(why) = why {
        not_available(shared, why);
    }
}

/// *Start Again*: the store is set aside, and a new one takes its place. First every message
/// in the Outbox waits for the person's answer. If that can't be saved nothing happens, and
/// the Outbox's own line says so.
pub fn start_again(cx: &mut gpui::App, shared: &SharedRef) {
    if !ASKS.replace(false) {
        return;
    }
    let Some(place) = PLACE.with(|p| p.borrow().clone()) else { return };
    // The Keychain may have answered late, or the key may be back since the question came.
    match swap::key_is_missing(&place.paths, &*place.secrets) {
        Ok(true) => {}
        Ok(false) => {
            // The store there is opens, and the Outbox stays as it is. If it doesn't open after
            // all, `open` says why.
            says(shared, None);
            open(cx, shared, place);
            return;
        }
        Err(e) => return says(shared, Some(NoConnector::of(&e))),
    }
    let compose = crate::compose::engine(shared);
    let held = compose.borrow_mut().all_ask(Instant::now() + crate::compose::outbox_write::SAVE_WAIT);
    let Ok(held) = held else {
        tracing::warn!("store: not started again, because the Outbox could not be saved");
        return;
    };
    for key in held {
        shared.borrow_mut().mailbox.undo.remove_send_hold(&DraftId::new(key));
    }
    let r = swap::begin(&place.paths, &*place.secrets, place.lock, swap::Swap::StartAgain, &swap::go);
    let why = match &r {
        // `Back`: the key came while the Outbox was being saved, and the store that is there
        // opens. The messages go on asking: a question too many is better than a second send.
        Ok(swap::Settled::Done | swap::Settled::Back) => None,
        Ok(swap::Settled::Nothing | swap::Settled::Waits) => Some(NoConnector::Store),
        Err(e @ StoreError::Secret(_)) => Some(NoConnector::of(e)),
        Err(_) => Some(NoConnector::Store),
    };
    says(shared, why);
    if why.is_none() {
        open(cx, shared, place);
    }
}

/// A Google client was typed in: the accounts that waited for one connect, and ask for their
/// sign-in.
pub fn client_is_here(shared: &SharedRef) {
    let (Some(c), Some(hub)) = (connector(), crate::integration::hub()) else { return };
    let settings = shared.borrow().settings.clone();
    reconnect_all(&c, &settings, &hub, &crate::compose::engine(shared));
}
