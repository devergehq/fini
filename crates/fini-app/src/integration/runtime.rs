//! The app's one async executor, and startup.
//!
//! fini-sync and the providers run on tokio (reqwest), so the app owns one
//! tokio runtime for its whole life. Everything that does provider I/O —
//! sync, compose's provider writes and send release — goes through
//! [`spawn`]. GPUI's own executors stay for UI timers.

use super::engine::{Hub, Integration};
use super::mirror::mirror_shared;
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
    /// Held by each piece of the calendar's work that this thread has out.
    static OUT: Arc<()> = Arc::new(());
}

/// [`spawn`] for the calendar's reads, its answers and the making of its days.
pub fn spawn_calendar<F>(f: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let out = OUT.with(Arc::clone);
    spawn(async move {
        f.await;
        drop(out);
    });
}

/// Whether calendar work that this thread began is still out (for tests).
pub fn calendar_at_work() -> bool {
    OUT.with(|o| Arc::strong_count(o) > 1)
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
    // As the thread ends it may be gone already.
    let _ = HUB.try_with(|h| h.borrow_mut().take());
}

/// The installed hub, if the integration is running.
pub fn hub() -> Option<Arc<Hub>> {
    HUB.with(|h| h.borrow().clone())
}

/// Mirror the hub into the shared mailbox if it changed since `seen`, or if the
/// mailbox is no longer what the hub's data makes it. Returns the generation mirrored.
pub fn mirror_if_changed(hub: &Hub, shared: &SharedRef, seen: u64) -> u64 {
    // Before the first account the shell keeps its own list; once mirrored,
    // keep mirroring, so removing the last account empties the list.
    let any = !hub.triage.lock().unwrap().inbox.accounts.is_empty();
    let mirroring = any || hub.mirrored.load(std::sync::atomic::Ordering::SeqCst);
    if mirroring && !super::mirror::is_current(hub, shared) {
        hub.bump();
    }
    let g = hub.generation();
    if g != seen && mirroring {
        // The window mirrors its own changes as it makes them.
        if seen == 0 || shared.borrow().mailbox.generation != Some(g) {
            mirror_shared(hub, shared);
        }
        hub.mirrored.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    g
}

/// The UI thread's side of the integration, run every [`UI_TICK`]: it hands
/// requests over in both directions, and mirrors and redraws when something
/// the windows show has changed. Nothing redraws an idle app but this.
pub struct UiLoop {
    hub: Arc<Hub>,
    shared: SharedRef,
    seen: u64,
    applied: crate::settings::Settings,
    /// The local date and UTC offset last drawn.
    day: (i64, i32),
    /// The time zone invites were last drawn in.
    zone: jiff::tz::TimeZone,
    calendar: Option<CalendarLoop>,
    /// The UTC offset the triage engine has, for quiet hours.
    tz: Option<i32>,
    /// The sync after which each account's drafts were last asked for.
    drafts: std::collections::HashMap<fini_provider::AccountId, u64>,
}

pub const UI_TICK: Duration = Duration::from_millis(250);

impl UiLoop {
    pub fn new(hub: Arc<Hub>, shared: SharedRef) -> UiLoop {
        let (applied, day) = {
            let s = shared.borrow();
            (s.settings.clone(), s.local_day())
        };
        let zone = crate::reader::invite::desk().borrow().zone();
        set_undo_delay(&shared, &applied);
        UiLoop { hub, shared, seen: 0, applied, day, zone, tz: None, calendar: None, drafts: Default::default() }
    }

    /// With invite banners and meeting reminders (REQ-SET-28).
    pub fn with_calendar(mut self, c: CalendarLoop) -> UiLoop {
        self.calendar = Some(c);
        self
    }

    /// One pass, with the Mac's UTC offset as it is now. Returns whether it
    /// asked for a redraw.
    pub fn pass(&mut self, cx: &mut gpui::App, tz_offset_min: i32) -> bool {
        // Settings changed (the window or the file): re-apply them.
        let changed = self.shared.borrow().settings != self.applied;
        if changed {
            let now = self.shared.borrow().settings.clone();
            let before = std::mem::replace(&mut self.applied, now);
            apply_settings(&self.hub, &self.applied);
            if before.compose.undo_send_secs != self.applied.compose.undo_send_secs {
                set_undo_delay(&self.shared, &self.applied);
            }
        }
        // Bodies the reader opened without a stored source: fetch them, and
        // show what came or failed (REQ-PRV-40).
        let sources = exchange_sources(&self.hub, &self.shared, cx);
        // List times say "9:41", "Yesterday" or "Tue": they change with the date
        // and the time zone. Compared here, not timed, so that a Mac that sleeps
        // through midnight or travels is right within a pass of waking.
        let day = {
            let mut s = self.shared.borrow_mut();
            if s.live_clock {
                s.tz_offset_min = tz_offset_min;
            }
            s.local_day()
        };
        // An invite's times are in the Mac's zone by name. jiff keeps the one it
        // read for five minutes, so a new offset has it read again.
        if day.1 != self.day.1 {
            jiff::tz::reset_system_time_zone_cache();
        }
        if let Some(c) = &mut self.calendar {
            let now = self.shared.borrow().clock_ms();
            c.tick(&self.hub, &self.shared, now, cx);
        }
        let zone = crate::reader::invite::desk().borrow().zone();
        if self.tz != Some(day.1) {
            self.hub.triage.lock().unwrap().settings.tz_offset_min = day.1;
            self.tz = Some(day.1);
        }
        self.sync_drafts();
        crate::accounts::leaving::settle(&self.hub, &self.shared);
        let g = mirror_if_changed(&self.hub, &self.shared, self.seen);
        let opens = take_open_requests(&self.hub);
        let redraw = g != self.seen || !opens.is_empty() || sources || day != self.day || zone != self.zone;
        (self.seen, self.day, self.zone) = (g, day, zone);
        if redraw {
            open_threads(cx, &opens);
            cx.refresh_windows();
        }
        if redraw || changed {
            // A mail link may wait for an account that is here now.
            crate::launch::links::look(cx);
        }
        redraw
    }

    /// Each account that has synced since the last pass: compose looks for
    /// drafts that changed on another device (REQ-CMP-10).
    fn sync_drafts(&mut self) {
        let eng = crate::compose::engine(&self.shared);
        // Compose is running: the next pass asks.
        let Ok(mut e) = eng.try_borrow_mut() else { return };
        for (a, s) in self.hub.status.lock().unwrap().iter() {
            if let Some(t) = s.last_ok_ms.filter(|t| self.drafts.get(a) != Some(t)) {
                self.drafts.insert(a.clone(), t);
                e.sync_drafts(a);
            }
        }
        drop(e);
        crate::views::compose::kick(&eng);
    }
}

/// Hand *Undo send delay* to the composer: the next send is held for it. One
/// already held keeps the time it was given.
fn set_undo_delay(shared: &SharedRef, s: &crate::settings::Settings) {
    crate::compose::engine(shared).borrow_mut().settings.undo_secs = s.compose.undo_send_secs;
}

/// Run `fut` on the app's runtime and hand its result to `done` on the UI
/// thread.
pub fn then<T: Send + 'static>(cx: &gpui::App, fut: impl Future<Output = T> + Send + 'static, done: impl FnOnce(T, &mut gpui::App) + 'static) {
    let slot: Arc<std::sync::Mutex<Option<T>>> = Default::default();
    let s2 = slot.clone();
    spawn(async move {
        let r = fut.await;
        *s2.lock().unwrap() = Some(r);
    });
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(Duration::from_millis(50)).await;
        let r = slot.lock().unwrap().take();
        if let Some(r) = r {
            let _ = cx.update(|cx| done(r, cx));
            return;
        }
    })
    .detach();
}

/// What startup produced. Keep it alive for the life of the app.
pub struct Boot {
    pub hub: Arc<Hub>,
    /// The process's one `HumanCaller` (D119), for the UI's send path.
    /// Hand it to the composer: `crate::compose::install_human(boot.human.take())`.
    pub human: Option<HumanCaller>,
    /// `writer.lock` (D85): held while the app runs, so `fini-sendd` stands down.
    pub writer_lock: fini_platform::lock::WriterLock,
    /// Whether this launch came from the login item (launch hidden).
    pub login_launch: bool,
}

/// Claim the `HumanCaller` (D119). Call before any other code runs; a second
/// claim anywhere in the process gets `None`.
pub fn claim_human() -> Option<HumanCaller> {
    HumanCaller::claim()
}

/// Start the integration: claim `HumanCaller`, run fini-platform's startup
/// hooks (logging, the Dock badge, the launch mode), start
/// the sync loop on the runtime and mirror its model into `shared` on the UI
/// thread. `integration` carries the accounts; pass
/// `Integration::new(Triage::with_defaults())` when there are none yet.
/// `writer_lock` is the proof that no other Fini uses the folder.
pub fn boot(cx: &mut gpui::App, shared: SharedRef, integration: Integration, writer_lock: fini_platform::lock::WriterLock) -> Boot {
    let human = claim_human();
    let platform = fini_platform::host();
    if let Some(dir) = fini_platform::log::default_dir() {
        let _ = fini_platform::log::init(&dir);
    }
    let login_launch = matches!(fini_platform::login::launch_mode(platform.as_ref()), fini_platform::login::LaunchMode::Hidden);
    let hub = integration.hub.clone();
    *hub.badge.lock().unwrap() = Some(fini_platform::badge::BadgeController::for_platform(
        &fini_platform::badge::BadgeController::DEFAULT_CLASSES,
        platform,
    ));
    hub.update_badge();
    super::engine::route_notification_clicks(fini_platform::host().as_ref(), &hub);
    super::engine::take_up_notifications(&fini_platform::host(), &hub, &shared.borrow().settings);
    hub.triage.lock().unwrap().settings.tz_offset_min = shared.borrow().tz_offset_min;
    apply_settings(&hub, &shared.borrow().settings);
    install(hub.clone());
    crate::search::live::install(cx, std::rc::Rc::new(super::search::HubBackend::new(hub.clone())));
    start(integration);
    let mut ui = UiLoop::new(hub.clone(), shared).with_calendar(CalendarLoop::new(&hub, fini_platform::host()));
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(UI_TICK).await;
        let _ = cx.update(|cx| ui.pass(cx, fini_platform::clock::local_utc_offset_min()));
    })
    .detach();
    Boot { hub, human, writer_lock, login_launch }
}

/// How long Fini tries to open a window for the explanation sheet.
const SHEET_WAIT_MS: i64 = 10_000;

/// An answer given on a banner. It has no card in view, so its failure is
/// posted (REQ-SET-28); only closing the explanation sheet ends it quietly.
struct Waiting {
    key: crate::reader::invite::Key,
    thread: fini_triage::ThreadKey,
    title: String,
    answer: fini_mime::invite::Answer,
}

/// The explanation sheet waits for a window to be drawn in.
struct ShowSheet {
    /// The message to open under it.
    thread: Option<fini_triage::ThreadKey>,
    since: i64,
    reopened: bool,
}

/// A calendar that Google could not be reached for is tried again after this long.
const OFFLINE_AGAIN_MS: i64 = fini_sync::ROUND_MS as i64;

/// Invite banners and meeting reminders (REQ-SET-28), a step of the UI loop,
/// so they run with the window closed too. The clock is given, for tests.
pub struct CalendarLoop {
    center: crate::calendar::Center,
    platform: Arc<dyn fini_platform::PlatformServices>,
    /// Reads that finished.
    loaded: Arc<std::sync::Mutex<Vec<(fini_core::AccountId, crate::calendar::agenda::Came)>>>,
    answering: Vec<Waiting>,
    show: Option<ShowSheet>,
    /// The accounts whose badged invites were read back since the launch.
    badges_read: std::collections::BTreeSet<fini_core::AccountId>,
    /// The accounts being read, and how many events have come.
    reading: std::collections::BTreeMap<fini_core::AccountId, Arc<std::sync::atomic::AtomicUsize>>,
    /// Why each account's last read ended early.
    failed: std::collections::BTreeMap<fini_core::AccountId, fini_provider::calendar::CalendarError>,
    /// When the mail of a failed account had last come through by then, and when
    /// it failed.
    mail_was: std::collections::BTreeMap<fini_core::AccountId, (Option<u64>, i64)>,
    /// Failed accounts whose Retry has not ended, and when it did.
    retrying: std::collections::BTreeSet<fini_core::AccountId>,
    tried: std::collections::BTreeMap<fini_core::AccountId, i64>,
    /// Agenda's days, and those of Week and Month.
    days: Days,
    wide: Days,
    /// The minute the windows were last drawn for: the now line moves, and
    /// "in 25 min" changes.
    minute: i64,
    /// Accounts whose months stopped for want of a connection, when their mail
    /// had last come through by then, and when they stopped.
    months_off: std::collections::BTreeMap<fini_core::AccountId, (Option<u64>, i64)>,
    /// The mails of opened events, as they are found.
    mails: Mails,
}

type Mails = Arc<std::sync::Mutex<Vec<((fini_core::AccountId, String), Option<fini_core::ids::ThreadId>)>>>;

/// Makes the Calendar view's days, beside the window.
#[derive(Default)]
struct Days {
    /// What the last ones were made of.
    of: Option<crate::calendar::live::Made>,
    making: bool,
    made: Arc<std::sync::Mutex<Option<crate::calendar::book::Book>>>,
    /// Ones a window may still hold. The last to let go frees them, and that
    /// takes time too.
    old: Vec<Arc<crate::calendar::book::Book>>,
}

impl Days {
    /// The days, if they are ready.
    fn take(&mut self) -> Option<Arc<crate::calendar::book::Book>> {
        let b = self.made.lock().unwrap().take()?;
        self.making = false;
        Some(Arc::new(b))
    }

    /// Those that no window holds any more are freed, beside the window.
    fn free(&mut self) {
        let (free, held) = std::mem::take(&mut self.old).into_iter().partition::<Vec<_>, _>(|b| Arc::strong_count(b) == 1);
        self.old = held;
        if !free.is_empty() {
            spawn(async move { drop(tokio::task::spawn_blocking(move || drop(free)).await) });
        }
    }

    /// Make them again when what they are made of has changed.
    fn make(&mut self, of: crate::calendar::live::Made, center: &crate::calendar::Center) {
        use crate::calendar::book::Book;
        if self.making || self.of.as_ref() == Some(&of) {
            return;
        }
        let with: Vec<_> = of.accounts.iter().map(|a| (a.clone(), center.agenda(&a.id).cloned().unwrap_or_default())).collect();
        let slot = self.made.clone();
        (self.making, self.of) = (true, Some(of.clone()));
        spawn_calendar(async move {
            let b = tokio::task::spawn_blocking(move || match of.wide {
                Some((_, first)) => Book::wide(with, of.zone, of.today, of.declined, first),
                None => Book::new(with, of.zone, of.today, of.declined),
            })
            .await;
            // One that cannot be made shows nothing, and the next change tries again.
            *slot.lock().unwrap() = Some(b.unwrap_or_default());
        });
    }
}

impl CalendarLoop {
    pub fn new(hub: &Hub, platform: Arc<dyn fini_platform::PlatformServices>) -> CalendarLoop {
        hub.wants_invites.store(true, std::sync::atomic::Ordering::SeqCst);
        CalendarLoop { center: Default::default(), platform, loaded: Default::default(), answering: vec![], show: None, badges_read: Default::default(), reading: Default::default(), failed: Default::default(), mail_was: Default::default(), retrying: Default::default(), tried: Default::default(), days: Default::default(), wide: Default::default(), minute: 0, months_off: Default::default(), mails: Default::default() }
    }

    pub fn tick(&mut self, hub: &Hub, shared: &SharedRef, now: i64, cx: &mut gpui::App) {
        use crate::calendar::agenda::{self, Agenda, Came};
        use crate::calendar::{answers, not_sent, Click, Post};
        use crate::calendar::live::Told;
        use fini_provider::calendar::CalendarError;
        // First, so that a read ending now finds no place for a calendar that is off.
        self.put_away(hub, shared);
        let zone = crate::reader::invite::desk().borrow().zone();
        let loaded = std::mem::take(&mut *self.loaded.lock().unwrap());
        for (account, came) in loaded {
            let read = match came {
                Came::Stored(a) => {
                    self.center.stored(&account, a);
                    continue;
                }
                Came::Month(m) => {
                    self.center.month_came(&account, m);
                    continue;
                }
                Came::MonthsEnded(failed) => {
                    self.center.months_ended(&account, failed.is_some(), now);
                    if matches!(failed, Some(CalendarError::Offline(_))) {
                        let ok = hub.status.lock().unwrap().get(&account).and_then(|s| s.last_ok_ms);
                        self.months_off.insert(account.clone(), (ok, now));
                    }
                    match failed {
                        None => {}
                        Some(CalendarError::NotGranted) => self.permission_gone(hub, shared, account, cx),
                        Some(CalendarError::Busy { retry_after_ms }) => self.center.refused(&account, now, retry_after_ms),
                        Some(e) => tracing::warn!(account = %account.as_str(), error = %e, "calendar: months not read"),
                    }
                    continue;
                }
                Came::Event(of, said) => {
                    let told = match said {
                        Ok(e) => {
                            self.center.opened(&account, &of.calendar, &of.id, e.as_ref(), of.asked(), &zone);
                            e.map_or(Told::Gone, |e| Told::Is(Box::new(e)))
                        }
                        Err(e) => Told::Failed(e),
                    };
                    crate::calendar::live::told(&of, &told);
                    cx.refresh_windows();
                    if told == Told::Failed(CalendarError::NotGranted) {
                        self.permission_gone(hub, shared, account, cx);
                    }
                    continue;
                }
                Came::Read(r) => r,
            };
            self.reading.remove(&account);
            let failed = read.failed.clone();
            let nothing = read.reads.is_empty();
            self.center.read_ended(&account, read, now);
            match &failed {
                Some(e) => drop(self.failed.insert(account.clone(), e.clone())),
                // Each of its calendars was refused.
                None if nothing => drop(self.failed.insert(account.clone(), CalendarError::Other("Google Calendar didn't give any of this account's calendars.".into()))),
                None => drop(self.failed.remove(&account)),
            }
            match self.failed.contains_key(&account) {
                true => {
                    let ok = hub.status.lock().unwrap().get(&account).and_then(|s| s.last_ok_ms);
                    self.mail_was.insert(account.clone(), (ok, now));
                    answers::unreached(&account);
                }
                false => {
                    answers::reached(&account);
                    if self.months_off.remove(&account).is_some() {
                        self.center.resume_months(&account);
                    }
                }
            }
            let retried = self.retrying.remove(&account);
            if !self.failed.contains_key(&account) {
                self.tried.remove(&account);
            } else if retried {
                self.tried.insert(account.clone(), now);
            }
            match failed {
                None => {}
                Some(CalendarError::NotGranted) => self.permission_gone(hub, shared, account, cx),
                Some(CalendarError::Busy { retry_after_ms }) => self.center.refused(&account, now, retry_after_ms),
                Some(e) => tracing::warn!(account = %account.as_str(), error = %e, "calendar: events not read"),
            }
        }
        let settings = shared.borrow().settings.clone();
        {
            let desk = crate::reader::invite::desk();
            let mut desk = desk.borrow_mut();
            desk.lost.retain(|a| settings.account(a.as_str()).is_some_and(|x| !x.calendar_access));
            let found: Vec<_> = desk.lost.difference(&self.center.lost).cloned().collect();
            self.center.lost = desk.lost.clone();
            drop(desk);
            for a in found {
                crate::views::main::model::notice(shared, crate::calendar::withdrawn(&settings, &a));
            }
        }
        let retried = crate::calendar::live::take_retry();
        if retried {
            self.retrying.extend(self.failed.keys().cloned());
            self.center.retry_months();
        }
        if let Some(older) = crate::calendar::live::take_ask() {
            self.center.read_again(now, older, |a| self.reading.contains_key(a));
        }
        // The mail came through again: so will the calendar. New mail may be asked for
        // seldom or never (REQ-SET-21), so it is also tried every 30 s (D247).
        let again = |was: &(Option<u64>, i64), mail: Option<u64>| was.0 != mail || !(0..OFFLINE_AGAIN_MS).contains(&(now - was.1));
        for (a, s) in hub.status.lock().unwrap().iter() {
            let back = matches!(self.failed.get(a), Some(CalendarError::Offline(_))) && self.mail_was.get(a).is_some_and(|was| again(was, s.last_ok_ms));
            if back {
                self.center.read_again(now, 0, |x| x != a || self.reading.contains_key(x));
            }
            if self.months_off.get(a).is_some_and(|was| again(was, s.last_ok_ms)) {
                self.months_off.remove(a);
                self.center.resume_months(a);
            }
        }
        answers::load(crate::calendar::live::accounts(&settings).into_iter().map(|a| a.id), now);
        {
            let desk = crate::reader::invite::desk();
            let mut desk = desk.borrow_mut();
            let answered = desk.take_answered();
            desk.send_waiting(now);
            let mut news = desk.take_news();
            drop(desk);
            for a in answered {
                self.center.answered(&a.account, &a.event, a.to, now);
                // It leaves the view, so where it went is said.
                if let Some(t) = a.title.filter(|_| a.to == fini_provider::calendar::Response::Declined && !settings.calendar.show_declined) {
                    news.push(format!("You said No to “{t}”. Settings › Calendar can show events you declined."));
                }
            }
            news.into_iter().for_each(|n| crate::views::main::model::notice(shared, n));
        }
        crate::views::reader::invite::kick(shared, cx);
        for (account, have) in self.center.refresh(now, &settings) {
            let api = hub.calendars.lock().unwrap().get(&account).cloned();
            let store = crate::storage::installed().map(|s| s.store);
            let (slot, zone) = (self.loaded.clone(), zone.clone());
            let fetched: Arc<std::sync::atomic::AtomicUsize> = Default::default();
            if api.is_some() {
                self.reading.insert(account.clone(), fetched.clone());
            }
            spawn_calendar(async move {
                let have = match have {
                    Some(a) => a,
                    None => {
                        let a = store.map(|s| Agenda::stored(&s, &account)).unwrap_or_default();
                        slot.lock().unwrap().push((account.clone(), Came::Stored(a.clone())));
                        a
                    }
                };
                if let Some(api) = api {
                    let read = agenda::read(api.as_ref(), &have, now, &zone, &fetched).await;
                    slot.lock().unwrap().push((account, Came::Read(read)));
                }
            });
        }
        for (account, wants) in self.center.months_due(&crate::calendar::live::shown_months(), now, &zone) {
            let api = hub.calendars.lock().unwrap().get(&account).cloned();
            let slot = self.loaded.clone();
            spawn_calendar(async move {
                let put = |came| slot.lock().unwrap().push((account.clone(), came));
                let failed = match api {
                    Some(api) => crate::calendar::months::read(api.as_ref(), wants, now, |m| put(Came::Month(m))).await,
                    None => Some(CalendarError::Other("the account is not ready".into())),
                };
                put(Came::MonthsEnded(failed));
            });
        }
        for of in crate::calendar::live::events_due(now, retried) {
            let api = hub.calendars.lock().unwrap().get(&of.account).cloned();
            let slot = self.loaded.clone();
            spawn_calendar(async move {
                let said = match api {
                    Some(api) => api.event(&of.calendar, &of.id).await,
                    None => Err(CalendarError::Other("the account is not ready".into())),
                };
                slot.lock().unwrap().push((of.account.clone(), Came::Event(of, said)));
            });
        }
        self.find_mails(&zone, cx);
        self.show_days(&settings, &zone, now, cx);
        let arrived = std::mem::take(&mut *hub.invites_arrived.lock().unwrap());
        let mut badge = vec![];
        for a in arrived {
            match self.center.arrived(a, &settings, now, &zone) {
                Post::Banner(n) => self.post(&n),
                Post::AsMail(m) => {
                    hub.post_mail(&mut super::engine::PlatformNotifier(self.platform.clone()), &m);
                }
                Post::Badge(k) => badge.push(k),
                Post::Nothing => {}
            }
        }
        self.badge(hub, &settings, badge);
        for n in self.center.due(now, &settings, &zone) {
            self.post(&n);
        }
        let clicks = std::mem::take(&mut *hub.calendar_clicks.lock().unwrap());
        for (id, action) in clicks {
            match self.center.click(&id, action.as_deref(), now) {
                Click::Answer { account, thread, invite, answer } => self.answer(shared, account, thread, invite, answer, now, cx),
                Click::OpenThread(k) => open_threads(cx, &[k]),
                Click::Stale { thread, uid, answer } => {
                    self.post(&not_sent(&settings, &thread, &uid, "Meeting invite", format!("Fini restarted after this notification, so your {} wasn't sent. Answer in the message.", answer.label())));
                    open_threads(cx, &[thread]);
                }
                Click::Join(url) => cx.open_url(&url),
                Click::OpenFini => cx.activate(true),
                Click::Snoozed => {}
            }
        }
        self.show_sheet(now, cx);
        self.settle(&settings, now, cx);
    }

    /// Look for the mails of the events that were opened.
    fn find_mails(&mut self, zone: &jiff::tz::TimeZone, cx: &mut gpui::App) {
        use crate::calendar::detail;
        let found = std::mem::take(&mut *self.mails.lock().unwrap());
        if !found.is_empty() {
            found.into_iter().for_each(|(e, t)| detail::looked(e, t));
            cx.refresh_windows();
        }
        let wanted = detail::take_wanted();
        let Some(s) = crate::storage::installed().filter(|_| !wanted.is_empty()) else { return };
        let (slot, zone) = (self.mails.clone(), zone.clone());
        spawn_calendar(async move {
            let _ = tokio::task::spawn_blocking(move || {
                for e in wanted {
                    let t = detail::find(&s.store, &s.raw, &e, &zone);
                    slot.lock().unwrap().push((e, t));
                }
            })
            .await;
        });
    }

    /// Keep the Calendar view's days and each account's state up to date, and
    /// redraw when they changed or a minute has passed.
    fn show_days(&mut self, settings: &crate::settings::Settings, zone: &jiff::tz::TimeZone, now: i64, cx: &mut gpui::App) {
        use crate::calendar::{book, live};
        let (center, reading, failed, tried) = (&self.center, &self.reading, &self.failed, &self.tried);
        let states = live::states(
            settings,
            |a| center.agenda(a)?.read_at(),
            |a| reading.get(a).map_or(0, |n| n.load(std::sync::atomic::Ordering::SeqCst)),
            |a| failed.get(a).cloned(),
            |a| live::Attempt { trying: reading.contains_key(a), tried: tried.get(a).copied(), next: center.waits_until(a, now) },
        );
        let mut redraw = live::set_status(states);
        if let Some(b) = self.days.take() {
            self.days.old.push(live::publish(b));
            redraw = true;
        }
        // Only while a window has the view open.
        let open = live::is_open();
        let came = self.wide.take();
        if open {
            if came.is_some() {
                self.wide.old.extend(live::publish_wide(came));
                redraw = true;
            }
        } else {
            self.wide.old.extend(came.into_iter().chain(live::publish_wide(None)));
            if !self.wide.making {
                self.wide.of = None;
            }
        }
        let of = live::Made { changes: self.center.changes, accounts: live::accounts(settings), zone: zone.clone(), today: book::date(now, zone), declined: settings.calendar.show_declined, wide: None };
        if open {
            self.wide.make(live::Made { wide: Some((self.center.month_changes, live::week_start(settings))), ..of.clone() }, &self.center);
        }
        self.days.make(of, &self.center);
        self.days.free();
        self.wide.free();
        let minute = now.div_euclid(60_000);
        redraw |= std::mem::replace(&mut self.minute, minute) != minute && live::offered(settings);
        if redraw {
            cx.refresh_windows();
        }
    }

    /// A calendar turned off, or whose permission was removed, leaves nothing
    /// behind: no events, no marks, no banners (REQ-SET-28).
    fn put_away(&mut self, hub: &Hub, shared: &SharedRef) {
        let lost = crate::reader::invite::desk().borrow().lost.clone();
        let gone = self.center.put_away(&shared.borrow().settings, &lost);
        for id in &gone.banners {
            if let Err(e) = self.platform.withdraw_notification(id) {
                tracing::warn!(error = %e, "calendar: notification not withdrawn");
            }
        }
        if !gone.unbadge.is_empty() {
            hub.badged_invites.lock().unwrap().retain(|k| !gone.unbadge.contains(&k.account));
            hub.update_badge();
        }
    }

    /// Google took the permission away: Settings stops saying Connected, as
    /// when a card finds out (REQ-SET-27).
    fn permission_gone(&mut self, hub: &Hub, shared: &SharedRef, account: fini_core::AccountId, cx: &mut gpui::App) {
        // Given again while the read was out.
        if hub.calendars.lock().unwrap().get(&account).is_none_or(|c| c.granted()) {
            return;
        }
        let desk = crate::reader::invite::desk();
        let mut desk = desk.borrow_mut();
        desk.permission_gone(account);
        crate::views::reader::invite::keep_grants(shared, &mut desk);
        cx.refresh_windows();
    }

    fn post(&self, n: &fini_platform::UserNotification) {
        if let Err(e) = self.platform.post_notification(n) {
            tracing::warn!(error = %e, "calendar: notification not posted");
        }
    }

    /// Count `new` invites on the Dock, and forget those read since.
    fn badge(&mut self, hub: &Hub, s: &crate::settings::Settings, new: Vec<fini_triage::ThreadKey>) {
        let mut changed: std::collections::BTreeSet<_> = new.iter().map(|k| k.account.clone()).collect();
        let mut back = vec![];
        if crate::storage::installed().is_some() {
            for a in s.accounts.iter().map(|a| a.account_id()) {
                if self.badges_read.insert(a.clone()) {
                    back.extend(crate::calendar::badged(&a));
                }
            }
        }
        let known = !back.is_empty();
        {
            let t = hub.triage.lock().unwrap();
            let mut all = hub.badged_invites.lock().unwrap();
            all.extend(back);
            all.extend(new);
            all.retain(|k| {
                if crate::reader::invite::is_gone(&k.account) {
                    return false;
                }
                // Not loaded yet since the launch: still to be judged.
                let keep = t.inbox.thread(k).is_none() || t.inbox.is_unread(k);
                if !keep {
                    changed.insert(k.account.clone());
                }
                keep
            });
            for a in &changed {
                crate::calendar::keep_badged(a, &all);
            }
        }
        if known || !changed.is_empty() {
            hub.update_badge();
        }
    }

    /// Yes, Maybe or No on a banner: the card's own path (REQ-ATT-23). Without
    /// the permission nothing is sent and Fini opens at the explanation sheet.
    #[allow(clippy::too_many_arguments)]
    fn answer(&mut self, shared: &SharedRef, account: fini_core::AccountId, thread: fini_core::ids::ThreadId, i: std::rc::Rc<fini_mime::invite::Invite>, answer: fini_mime::invite::Answer, now: i64, cx: &mut gpui::App) {
        use crate::reader::invite::{desk, Act, Key, Want};
        use crate::views::reader::invite as card;
        let key = Key::new(&account, &i);
        let who = card::accounts(shared, &account);
        let settings = shared.borrow().settings.clone();
        let thread = fini_triage::ThreadKey { account, thread };
        let said = answer.label();
        let desk = desk();
        let mut d = desk.borrow_mut();
        let entry = d.entry(&key);
        if entry.busy {
            drop(d);
            if !self.answering.iter().any(|w| w.key == key && w.answer == answer) {
                self.post(&crate::calendar::not_sent(&settings, &thread, &key.uid, &i.summary, format!("Fini was still sending your earlier answer, so your {said} wasn't sent. Change it in the message.")));
            }
            return;
        }
        let calendar = entry.remembered.calendar_of(&key.account);
        let asks = !who.iter().any(|w| w.id == calendar && w.granted);
        let mut under = Some(thread.clone());
        match d.sheet.as_mut().filter(|_| asks) {
            // One question at a time: the open one stays, and is brought back.
            Some(s) if !s.is_for(&key) => {
                drop(d);
                self.post(&crate::calendar::not_sent(&settings, &thread, &key.uid, &i.summary, format!("Fini is still asking for permission to use your calendar, so your {said} wasn't sent. Finish that, then answer in the message.")));
                under = None;
            }
            Some(s) => {
                s.want = Want::Answer(answer);
                drop(d);
                self.wait(key, thread, &i, answer);
            }
            None => {
                d.click(&key, &i, &who, Act::Answer(answer));
                drop(d);
                self.wait(key, thread, &i, answer);
            }
        }
        if asks {
            self.show = Some(ShowSheet { thread: under, since: now, reopened: false });
        }
        card::kick(shared, cx);
        cx.refresh_windows();
    }

    fn wait(&mut self, key: crate::reader::invite::Key, thread: fini_triage::ThreadKey, i: &fini_mime::invite::Invite, answer: fini_mime::invite::Answer) {
        self.answering.retain(|w| w.key != key);
        self.answering.push(Waiting { key, thread, title: i.summary.clone(), answer });
    }

    /// Draw the waiting sheet, opening a window for it when there is none.
    fn show_sheet(&mut self, now: i64, cx: &mut gpui::App) {
        let Some(mut show) = self.show.take() else { return };
        if crate::reader::invite::desk().borrow().sheet.is_none() || now - show.since > SHEET_WAIT_MS {
            return;
        }
        if let Some(h) = crate::app::viewer_windows(cx).into_iter().next() {
            open_threads(cx, show.thread.as_slice());
            let shown = h.update(cx, |v, _, cx| {
                crate::views::reader::invite::show_sheet(&mut v.model, true);
                cx.notify();
            });
            if shown.is_ok() {
                crate::app::bring_forward(cx, h, "calendar permission to ask for");
                return;
            }
        } else if !show.reopened {
            show.reopened = true;
            crate::app::show_main(cx, "calendar permission to ask for");
        }
        self.show = Some(show);
    }

    /// Drop the answers that ended, and post why for those that failed.
    fn settle(&mut self, s: &crate::settings::Settings, now: i64, cx: &mut gpui::App) {
        use crate::reader::invite::{desk, Step};
        if self.answering.is_empty() {
            return;
        }
        let waiting_for_window = self.show.as_ref().is_some_and(|w| now - w.since <= SHEET_WAIT_MS);
        let shown = waiting_for_window || crate::app::viewer_windows(cx).into_iter().any(|h| h.read(cx).is_ok_and(|v| crate::views::reader::invite::sheet_shown(&v.model)));
        let desk = desk();
        let mut failed = vec![];
        self.answering.retain(|w| {
            let mut d = desk.borrow_mut();
            let said = w.answer.label();
            let why = match d.sheet.as_ref().filter(|x| x.is_for(&w.key)) {
                Some(x) if s.account(x.calendar.as_str()).is_none() => {
                    d.consent_close();
                    Some(format!("This account is no longer in Fini, so your {said} wasn't sent."))
                }
                // While Google's page is open, its answer may still come.
                Some(x) if x.step != Step::Waiting && !shown => {
                    d.consent_close();
                    Some(format!("Fini needs your permission to use this calendar, so your {said} wasn't sent. Answer in the message to give it."))
                }
                Some(_) => return true,
                None => {
                    let e = d.entry(&w.key);
                    if e.busy {
                        return true;
                    }
                    e.error.clone()
                }
            };
            failed.extend(why.map(|why| crate::calendar::not_sent(s, &w.thread, &w.key.uid, &w.title, why)));
            false
        });
        for n in failed {
            self.post(&n);
        }
    }
}

/// Message sources, between the UI and the sync side: hand the readers what
/// arrived or failed, finish what waited for it, ask again for what an account
/// back online can now answer, and request what is wanted (REQ-PRV-40). Returns
/// whether something came back, for the window to be drawn.
fn exchange_sources(hub: &Hub, shared: &SharedRef, cx: &mut gpui::App) -> bool {
    let arrived = std::mem::take(&mut *hub.bodies_arrived.lock().unwrap());
    let failed = std::mem::take(&mut *hub.bodies_failed.lock().unwrap());
    crate::reader::bodies_arrived(&arrived);
    crate::reader::bodies_failed(&failed);
    let settled = !arrived.is_empty() || !failed.is_empty();
    if settled {
        crate::attachments::sources_settled(cx, &arrived, &failed);
        let eng = crate::compose::engine(shared);
        let failed: Vec<_> = failed.iter().map(|(a, m, _)| (a.clone(), m.clone())).collect();
        eng.borrow_mut().originals_settled(&arrived, &failed);
        crate::views::compose::kick(&eng);
    }
    let synced = hub.status.lock().unwrap().iter().filter_map(|(a, s)| Some((a.clone(), s.last_ok_ms?))).collect();
    let lacked = crate::compose::engine(shared).borrow().missing_originals();
    crate::reader::accounts_synced(synced, lacked);
    let wanted = crate::reader::take_wanted_bodies();
    if !wanted.is_empty() {
        hub.request(super::engine::Cmd::FetchBodies(wanted));
    }
    settled
}

/// Run the sync loop: one tick a second (each account has its own
/// schedule inside `tick`; the queue drains every second).
///
/// Messages the user opens are fetched beside it: a pass can take seconds, and an opened
/// message does not wait for it (REQ-PRV-39).
pub fn start(mut integration: Integration) -> tokio::task::JoinHandle<()> {
    let hub = integration.hub.clone();
    spawn(async move {
        loop {
            let list = hub.next_opened().await;
            let hub = hub.clone();
            tokio::spawn(async move { super::engine::fetch_opened(&hub, list).await });
        }
    });
    spawn(async move {
        let mut in_a_row = 0;
        loop {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
            // An account that panics is seen to inside the pass. This is for the rest of
            // it: the loop goes on whatever happens, and waits longer each time.
            let wait = match super::guard::caught(integration.tick(now)).await {
                Ok(()) => {
                    in_a_row = 0;
                    1_000
                }
                Err(place) => {
                    in_a_row += 1;
                    let wait = super::engine::wait_ms(in_a_row);
                    tracing::error!(%place, in_a_row, next_in_s = wait / 1000, "sync: a pass stopped with a panic");
                    integration.pass_stopped(&place);
                    wait
                }
            };
            tokio::time::sleep(Duration::from_millis(wait as u64)).await;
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

/// Give the connected accounts the names Settings shows them by. All at once:
/// one account's name can change another's (D215).
fn name_accounts(hub: &Hub, s: &crate::settings::Settings) {
    // Those the next tick adds, too.
    let mut adds = hub.adds.lock().unwrap();
    let mut t = hub.triage.lock().unwrap();
    for (id, name) in s.shown_names() {
        let waiting = adds.iter_mut().map(|a| &mut a.info).find(|i| i.account.id == id);
        for a in waiting.into_iter().chain(t.inbox.account_mut(&id)) {
            a.name = name.clone();
        }
    }
}

/// Push Settings into the running integration, at boot and on every change:
/// the triage engine's settings (undo depth and toast, notification policy;
/// REQ-SET-24, REQ-SET-15), the Dock badge, the possibly-critical keywords (REQ-TRI-38), each
/// account's Screener switch and identity (D35), and the poll interval
/// (REQ-SET-21).
pub fn apply_settings(hub: &Hub, s: &crate::settings::Settings) {
    hub.set_addresses(s);
    name_accounts(hub, s);
    {
        let mut t = hub.triage.lock().unwrap();
        let tz = t.settings.tz_offset_min;
        t.settings = s.triage_settings();
        t.settings.tz_offset_min = tz;
        t.keywords = s.keyword_list();
        let ids: Vec<_> = t.inbox.accounts.keys().cloned().collect();
        for id in ids {
            if let Some(core) = s.core_account(id.as_str()) {
                t.set_account(&id, core);
            }
        }
    }
    // An account made Local only keeps here what had not gone to it yet (D207).
    hub.save_triage();
    hub.update_badge();
    *hub.account_order.lock().unwrap() = s.accounts.iter().map(|a| (a.account_id(), a.color)).collect();
    // The reader's remote-content mode (REQ-SET-26, D167).
    crate::reader::apply_remote_settings(s);
    crate::reader::apply_mark_read(s.mark_read());
    hub.request(super::engine::Cmd::PollInterval(s.general.poll_interval_ms()));
    hub.bump();
}

/// Threads a notification click asked to open.
pub fn take_open_requests(hub: &Hub) -> Vec<fini_triage::ThreadKey> {
    std::mem::take(&mut *hub.open_requests.lock().unwrap())
}

/// Open the first of `keys` that a main window lists, and bring that window
/// and the app forward. With no main window open, one is opened and shows it.
pub fn open_threads(cx: &mut gpui::App, keys: &[fini_triage::ThreadKey]) {
    use crate::app;
    if keys.is_empty() {
        return;
    }
    const WHY: &str = "notification click";
    let viewers = app::viewer_windows(cx);
    if viewers.is_empty() {
        if cx.has_global::<app::FiniGlobal>() {
            cx.global_mut::<app::FiniGlobal>().open_when_ready = keys.to_vec();
        }
        return app::show_main(cx, WHY);
    }
    for h in &viewers {
        let opened = h.update(cx, |v, _, cx| {
            cx.notify();
            keys.iter().any(|k| v.model.open_thread(&k.thread))
        });
        if opened.unwrap_or(false) {
            return app::bring_forward(cx, *h, WHY);
        }
    }
    tracing::warn!("notification click: no main window lists that mail");
    app::bring_forward(cx, viewers[0], WHY);
}
