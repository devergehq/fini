//! The app's one async executor, and startup.
//!
//! fini-sync and the providers run on tokio (reqwest), so the app owns one
//! tokio runtime for its whole life. Everything that does provider I/O —
//! sync, compose's provider writes and send release — goes through
//! [`spawn`]. GPUI's own executors stay for UI timers.

use super::engine::{Hub, Integration};
use super::mirror::mirror;
use crate::views::main::model::SharedRef;
use fini_core::caller::HumanCaller;
use fini_triage::Triage;
use std::cell::RefCell;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// The app's tokio runtime (two worker threads), started on first use.
pub fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("fini-io")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

/// Run a future on the app's executor. Use this for any provider I/O.
pub fn spawn<F>(f: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(f)
}

thread_local! {
    static HUB: RefCell<Option<Arc<Hub>>> = const { RefCell::new(None) };
}

/// Make `hub` the one the inbox area drives on this (the UI) thread. Until a
/// hub is installed the inbox area leaves the shell's own handling alone.
pub fn install(hub: Arc<Hub>) {
    HUB.with(|h| *h.borrow_mut() = Some(hub));
}

pub fn uninstall() {
    HUB.with(|h| *h.borrow_mut() = None);
}

/// The installed hub, if the integration is running.
pub fn hub() -> Option<Arc<Hub>> {
    HUB.with(|h| h.borrow().clone())
}

/// Mirror the hub into the shared mailbox if it changed since `seen`.
/// Returns the generation mirrored.
pub fn mirror_if_changed(hub: &Hub, shared: &SharedRef, seen: u64) -> u64 {
    let g = hub.generation();
    // Before the first account the shell keeps its own list; once mirrored,
    // keep mirroring, so removing the last account empties the list.
    let any = !hub.triage.lock().unwrap().inbox.accounts.is_empty();
    if g != seen && (any || hub.mirrored.load(std::sync::atomic::Ordering::SeqCst)) {
        mirror(hub, &mut shared.borrow_mut().mailbox);
        hub.mirrored.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    g
}

/// What startup produced. Keep it alive for the life of the app.
pub struct Boot {
    pub hub: Arc<Hub>,
    /// The process's one `HumanCaller` (D119), for the UI's send path.
    /// Hand it to the composer: `crate::compose::install_human(boot.human.take())`.
    pub human: Option<HumanCaller>,
    /// `writer.lock` (D85): held while the app runs, so `fini-sendd` stands down.
    pub writer_lock: Option<fini_platform::lock::WriterLock>,
    /// Whether this launch came from the login item (launch hidden).
    pub login_launch: bool,
}

/// Claim the `HumanCaller` (D119). Call before any other code runs; a second
/// claim anywhere in the process gets `None`.
pub fn claim_human() -> Option<HumanCaller> {
    HumanCaller::claim()
}

/// Start the integration: claim `HumanCaller`, run fini-platform's startup
/// hooks (logging, the writer lock, the Dock badge, the launch mode), start
/// the sync loop on the runtime and mirror its model into `shared` on the UI
/// thread. `integration` carries the accounts; pass
/// `Integration::new(Triage::with_defaults())` when there are none yet.
pub fn boot(cx: &mut gpui::App, shared: SharedRef, integration: Integration) -> Boot {
    let human = claim_human();
    let platform = fini_platform::host();
    if let Some(dir) = fini_platform::log::default_dir() {
        let _ = fini_platform::log::init(&dir);
    }
    let store_dir = crate::settings::support_dir();
    let _ = std::fs::create_dir_all(&store_dir);
    let writer_lock = fini_platform::lock::WriterLock::try_acquire(&store_dir).ok().flatten();
    let login_launch = matches!(fini_platform::login::launch_mode(platform.as_ref()), fini_platform::login::LaunchMode::Hidden);
    let hub = integration.hub.clone();
    *hub.badge.lock().unwrap() = Some(fini_platform::badge::BadgeController::for_platform(
        &fini_platform::badge::BadgeController::DEFAULT_CLASSES,
        platform,
    ));
    hub.update_badge();
    super::engine::route_notification_clicks(fini_platform::host().as_ref(), &hub);
    apply_settings(&hub, &shared.borrow().settings);
    install(hub.clone());
    crate::search::live::install(cx, std::rc::Rc::new(super::search::HubBackend::new(hub.clone())));
    start(integration);
    let ui_hub = hub.clone();
    let mut calendar = CalendarLoop::new(&hub, fini_platform::host());
    cx.spawn(async move |cx| {
        let mut seen = 0;
        let mut applied = shared.borrow().settings.clone();
        loop {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            // Settings changed (the window or the file): re-apply them.
            if shared.borrow().settings != applied {
                applied = shared.borrow().settings.clone();
                apply_settings(&ui_hub, &applied);
            }
            // Bodies the reader opened without a stored source: fetch them (REQ-PRV-40).
            let wanted = crate::reader::take_wanted_bodies();
            if !wanted.is_empty() {
                ui_hub.request(super::engine::Cmd::FetchBodies(wanted));
            }
            let arrived = std::mem::take(&mut *ui_hub.bodies_arrived.lock().unwrap());
            crate::reader::bodies_arrived(&arrived);
            let _ = cx.update(|cx| calendar.tick(&ui_hub, &shared, now_ms(), cx));
            let g = mirror_if_changed(&ui_hub, &shared, seen);
            let opens = take_open_requests(&ui_hub);
            if g != seen || !opens.is_empty() {
                seen = g;
                let _ = cx.update(|cx| {
                    open_threads(cx, &opens);
                    cx.refresh_windows();
                });
            }
        }
    })
    .detach();
    Boot { hub, human, writer_lock, login_launch }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Invite banners and meeting reminders (REQ-SET-28), a step of the UI loop,
/// so they run with the window closed too. The clock is given, for tests.
pub struct CalendarLoop {
    center: crate::calendar::Center,
    platform: Arc<dyn fini_platform::PlatformServices>,
    loaded: Arc<std::sync::Mutex<Vec<(fini_core::AccountId, Vec<fini_provider::calendar::Upcoming>)>>>,
    /// Answers given on a banner, until Google has taken them.
    answering: Vec<(crate::reader::invite::Key, String)>,
}

impl CalendarLoop {
    pub fn new(hub: &Hub, platform: Arc<dyn fini_platform::PlatformServices>) -> CalendarLoop {
        hub.wants_invites.store(true, std::sync::atomic::Ordering::SeqCst);
        CalendarLoop { center: Default::default(), platform, loaded: Default::default(), answering: vec![] }
    }

    pub fn tick(&mut self, hub: &Hub, shared: &SharedRef, now: i64, cx: &mut gpui::App) {
        use crate::calendar::{Click, Post};
        let settings = shared.borrow().settings.clone();
        let zone = crate::reader::invite::desk().borrow().zone();
        for (account, events) in std::mem::take(&mut *self.loaded.lock().unwrap()) {
            self.center.loaded(&account, events);
        }
        for (account, from, to) in self.center.refresh(now, &settings) {
            let Some(api) = hub.calendars.lock().unwrap().get(&account).cloned() else { continue };
            let slot = self.loaded.clone();
            spawn(async move {
                match api.upcoming(from, to).await {
                    Ok(e) => slot.lock().unwrap().push((account, e)),
                    Err(e) => tracing::warn!(account = %account.as_str(), error = %e, "calendar: events not read"),
                }
            });
        }
        let arrived = std::mem::take(&mut *hub.invites_arrived.lock().unwrap());
        for a in arrived {
            match self.center.arrived(a, &settings, now, &zone) {
                Post::Banner(n) => drop(self.platform.post_notification(&n)),
                Post::AsMail(m) => super::engine::Notifier::post(&mut super::engine::PlatformNotifier(self.platform.clone()), &m),
                Post::Nothing => {}
            }
        }
        for n in self.center.due(now, &settings, &zone) {
            let _ = self.platform.post_notification(&n);
        }
        let clicks = std::mem::take(&mut *hub.calendar_clicks.lock().unwrap());
        for (id, action) in clicks {
            match self.center.click(&id, action.as_deref(), now) {
                Click::Answer { account, thread, invite, answer } => self.answer(shared, account, thread, invite, answer, cx),
                Click::OpenThread(k) => open_threads(cx, &[k]),
                Click::Join(url) => cx.open_url(&url),
                Click::OpenFini => cx.activate(true),
                Click::Snoozed => {}
            }
        }
        // A banner's answer has no card in view, so a failure says so itself.
        let desk = crate::reader::invite::desk();
        let mut failed = vec![];
        self.answering.retain(|(key, title)| {
            let mut d = desk.borrow_mut();
            let e = d.entry(key);
            if e.busy {
                return true;
            }
            failed.extend(e.error.clone().map(|why| (key.clone(), title.clone(), why)));
            false
        });
        for (key, title, why) in failed {
            let id = format!("fini-invite\u{1f}{}\u{1f}\u{1f}{}\u{1f}failed", key.account.as_str(), key.uid);
            let _ = self.platform.post_notification(&fini_platform::UserNotification { id, title, subtitle: Some("Your answer wasn't sent".into()), body: why, sound: false, actions: vec![] });
        }
    }

    /// Yes, Maybe or No on a banner: the card's own path (REQ-ATT-23). Without
    /// the permission nothing is sent and Fini opens at the explanation sheet.
    fn answer(&mut self, shared: &SharedRef, account: fini_core::AccountId, thread: fini_core::ids::ThreadId, i: std::rc::Rc<fini_mime::invite::Invite>, answer: fini_mime::invite::Answer, cx: &mut gpui::App) {
        use crate::reader::invite::{desk, Act, Key};
        use crate::views::reader::invite as card;
        let key = Key::new(&account, &i);
        let who = card::accounts(shared, &account);
        desk().borrow_mut().click(&key, &i, &who, Act::Answer(answer));
        let asks = desk().borrow().sheet.as_ref().is_some_and(|s| s.key == key);
        if asks {
            open_threads(cx, &[fini_triage::ThreadKey { account, thread }]);
            for w in cx.windows() {
                let Some(h) = w.downcast::<crate::views::main::MainView>() else { continue };
                let shown = h.update(cx, |v, _, cx| {
                    card::show_sheet(&mut v.model, true);
                    cx.notify();
                });
                if shown.is_ok() {
                    break;
                }
            }
        } else {
            self.answering.push((key, i.summary.clone()));
        }
        card::kick(shared, cx);
        cx.refresh_windows();
    }
}

/// Run the sync loop: one tick a second (each account syncs on its own
/// 30/60 s schedule inside `tick`; the queue drains every second).
pub fn start(mut integration: Integration) -> tokio::task::JoinHandle<()> {
    spawn(async move {
        loop {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
            integration.tick(now).await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

/// Default triage engine for a fresh profile: sync verifies DKIM/DMARC
/// against the system resolver at sync time (REQ-SEC-14), and notifications
/// go to the platform (REQ-TRI-42).
pub fn default_integration() -> Integration {
    Integration::new(Triage::with_defaults())
        .with_dns(Box::new(fini_sync::SystemTxtSource::new()))
        .with_notifier(Box::new(super::engine::PlatformNotifier(fini_platform::host())))
}

/// Push Settings into the running integration, at boot and on every change:
/// the triage engine's settings (undo depth and toast, notification policy;
/// REQ-SET-24, REQ-SET-15), the possibly-critical keywords (REQ-TRI-38), each
/// account's Screener switch and identity (D35), and the poll interval
/// (REQ-SET-21).
pub fn apply_settings(hub: &Hub, s: &crate::settings::Settings) {
    {
        let mut t = hub.triage.lock().unwrap();
        let badge = t.settings.badge;
        let tz = t.settings.tz_offset_min;
        t.settings = s.triage_settings();
        t.settings.badge = badge;
        t.settings.tz_offset_min = tz;
        t.keywords = s.keyword_list();
        let ids: Vec<_> = t.inbox.accounts.keys().cloned().collect();
        for id in ids {
            if let (Some(core), Some(a)) = (s.core_account(id.as_str()), t.inbox.account_mut(&id)) {
                a.account = core;
                if let Some(label) = s.account(id.as_str()).map(|x| x.label.clone()).filter(|l| !l.is_empty()) {
                    a.short_name = label;
                }
            }
        }
    }
    *hub.account_order.lock().unwrap() = s.accounts.iter().map(|a| (a.account_id(), a.color)).collect();
    // The reader's remote-content mode (REQ-SET-26, D167).
    crate::reader::apply_remote_settings(s);
    hub.request(super::engine::Cmd::PollInterval(s.general.poll_interval_ms()));
    hub.bump();
}

/// Threads a notification click asked to open.
pub fn take_open_requests(hub: &Hub) -> Vec<fini_triage::ThreadKey> {
    std::mem::take(&mut *hub.open_requests.lock().unwrap())
}

/// Open each thread in the frontmost main window and bring the app forward.
pub fn open_threads(cx: &mut gpui::App, keys: &[fini_triage::ThreadKey]) {
    if keys.is_empty() {
        return;
    }
    cx.activate(true);
    for w in cx.windows() {
        let Some(h) = w.downcast::<crate::views::main::MainView>() else { continue };
        let ok = h
            .update(cx, |v, window, cx| {
                let opened = keys.iter().any(|k| v.model.open_thread(&k.thread));
                if opened {
                    window.activate_window();
                    cx.notify();
                }
                opened
            })
            .unwrap_or(false);
        if ok {
            return;
        }
    }
}
