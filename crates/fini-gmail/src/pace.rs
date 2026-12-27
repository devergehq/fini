//! Client-side pacing of Gmail API calls (REQ-PRV-39).
//!
//! Gmail allows a user [`GMAIL_QUOTA_UNITS_PER_MIN`] quota units a minute and answers
//! anything above with `429`. Fini paces itself instead of reacting: every call of one
//! account draws its cost ([`units_for`]) from one budget, and no 61 seconds in a row
//! carry more than that budget.
//!
//! Three priorities share it. [`Priority::Interactive`] (the default: what the user is
//! waiting for) goes first and may use [`USER_SHARE`] of the quota. [`Priority::Sync`]
//! (new mail, and the inbox of a first sync) may use [`SYNC_SHARE`], so some of every
//! minute is always left for a message the user opens. [`Priority::Backfill`] (old mail in
//! the background) comes last. Set one with [`with_priority`].
//!
//! The first [`START_SHARE`] of a minute goes out at once, so a first page of mail shows
//! quickly; after that, sync's calls are spread over the minute rather than sent in a
//! lump followed by silence.
//!
//! When Gmail refuses a call all the same ([`Ticket::refused`]):
//! - the account waits, longer with each refusal in a row, and at least as long as a
//!   `Retry-After`. Several calls refused together count once.
//! - afterwards one call goes alone; the others follow when it is answered. What the user
//!   waits for goes first, and may try before a wait that Fini chose itself is over.
//! - the account's budget shrinks to a little under what Gmail had let through, and grows
//!   back slowly. That carries a cost that is wrong in the table, and another device that
//!   spends the same user's quota.
//!
//! Time is `tokio::time`, so tests pause and advance it.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::Mutex;
use tokio::time::{Duration, Instant};

/// Gmail's quota for one user of one Cloud project, in units a minute, since 1 May 2026.
/// Projects used between November 2025 and April 2026 keep a larger one; Fini cannot tell
/// which kind it runs on, so it keeps to this. Source: see [`units_for`].
pub const GMAIL_QUOTA_UNITS_PER_MIN: u32 = 6_000;
/// Share of the quota all calls together may use.
pub const USER_SHARE: f64 = 0.95;
/// Share of the quota used up to which sync may go on.
pub const SYNC_SHARE: f64 = 0.85;
/// Share of the quota used up to which a backfill may go on.
pub const BACKFILL_SHARE: f64 = 0.80;
/// Share of the quota that may go out without spreading.
pub const START_SHARE: f64 = 0.50;

/// What the budget is counted over: a minute, and a second for calls that take
/// unequally long to reach Gmail.
const WINDOW: Duration = Duration::from_secs(61);
/// Idle time that sync may make up for (it pauses for a second between two passes).
const CREDIT: Duration = Duration::from_secs(2);
/// The wait after a first refusal without `Retry-After`; doubled by each one after it.
const FIRST_HOLD_MS: u64 = 1_000;
/// The longest wait Fini chooses itself.
const MAX_HOLD_MS: u64 = 60_000;
/// What the user waits for is tried again this long after a refusal, unless Gmail named a
/// time.
const USER_HOLD: Duration = Duration::from_secs(3);
/// The longest that work the user does not wait for waits here; for longer it is told to
/// come back.
const PATIENCE: Duration = Duration::from_secs(5);
/// The budget grows back by this share of the full one for each minute without a refusal.
const REGROWTH: f64 = 0.05;
/// The smallest share of the budget refusals leave.
const LEAST: f64 = 0.1;

/// Which queue a call waits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    /// The user is waiting. Served first.
    Interactive,
    /// New mail and the inbox.
    Sync,
    /// Old mail loading in the background.
    Backfill,
}

impl Priority {
    fn share(self) -> f64 {
        match self {
            Priority::Interactive => USER_SHARE,
            Priority::Sync => SYNC_SHARE,
            Priority::Backfill => BACKFILL_SHARE,
        }
    }
}

tokio::task_local! {
    static PRIORITY: Priority;
}

/// Run `f` with every Gmail call inside it at priority `p`.
pub async fn with_priority<F: Future>(p: Priority, f: F) -> F::Output {
    PRIORITY.scope(p, f).await
}

/// The priority of the running task ([`Priority::Interactive`] unless set).
pub fn current_priority() -> Priority {
    PRIORITY.try_with(|p| *p).unwrap_or(Priority::Interactive)
}

/// Gmail's quota cost of one request. `path` is relative to `/gmail/v1/users/me/`;
/// `format` is the request's `format`, which since 1 May 2026 decides what a message costs.
///
/// Source: <https://developers.google.com/workspace/gmail/api/guides/quotas>, as quoted by
/// web search on 2026-12-27; the page itself was not read. Google's release notes of
/// 1 May 2026 list the methods whose cost changed: `drafts.get`,
/// `messages.attachments.get`, `messages.get`, `messages.trash`, `threads.get` and
/// `threads.trash`. Marks below:
/// - (a) quoted from Google's current page;
/// - (b) from Google's page before May 2026, and not among the changed methods;
/// - (c) from third parties only;
/// - (d) not confirmed.
pub fn units_for(method: &str, path: &str, format: Option<&str>) -> u32 {
    let parts: Vec<&str> = path.split('/').collect();
    // `full` is Gmail's default.
    let whole = !matches!(format, Some("metadata" | "minimal"));
    match (method, parts.as_slice()) {
        ("GET", ["profile"]) => 1,                                                         // (d)
        ("GET", ["labels", ..]) => 1,                                                      // (d)
        ("POST", ["labels"]) | ("PUT" | "PATCH" | "DELETE", ["labels", _]) => 5,           // (d)
        ("GET", ["messages"]) => 5,                                                        // (a)
        ("POST", ["messages", "batchModify" | "batchDelete"]) => 50,                       // (b)
        ("POST", ["messages"]) | ("POST", ["messages", "import"]) => 25,                   // (a)
        ("POST", ["messages", "send"]) => 100,                                             // (a)
        ("GET", ["messages", _]) => if whole { 60 } else { 20 },                           // (a)
        ("GET", ["messages", _, "attachments", _]) => 20,                                  // (a)
        ("POST", ["messages", _, "trash"]) => 20,                                          // (a)
        ("POST", ["messages", _, "modify" | "untrash"]) => 5,                              // (a)
        ("GET", ["history"]) => 2,                                                         // (a)
        ("GET", ["threads"]) => 10,                                                        // (d)
        ("GET", ["threads", _]) => if whole { 120 } else { 40 },                           // (c)
        ("GET", ["drafts"]) => 5,                                                          // (d)
        ("GET", ["drafts", _]) => if whole { 60 } else { 20 },                             // (a)
        ("POST", ["drafts"]) => 10,                                                        // (a)
        ("DELETE", ["drafts", _]) => 10,                                                   // (d)
        ("PUT", ["drafts", _]) => 15,                                                      // (b)
        ("POST", ["drafts", "send"]) => 100,                                               // (d)
        ("GET", ["settings", ..]) => 1,                                                    // (b)
        _ => 5,                                                                            // (d)
    }
}

/// Calls and quota units spent in the last minute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub calls: u32,
    pub units: u32,
}

struct State {
    /// (when, units) of every call the budget still counts.
    recent: VecDeque<(Instant, u32)>,
    /// When sync's next call may go, once the start of the minute is used up.
    next: Instant,
    /// Calls waiting, by priority.
    waiting: [usize; 3],
    /// No call before this, by Fini's own choice.
    hold: Option<Instant>,
    /// No call before this, by Gmail's `Retry-After`.
    named: Option<Instant>,
    /// Refusals since the last call that worked.
    refusals: u32,
    last_refusal: Instant,
    /// Calls let go so far, and how many had been at the last refusal: one let go before
    /// it and refused after it says nothing new.
    let_go: u64,
    let_go_at_refusal: u64,
    /// The one call that is out to see whether Gmail answers again.
    trying: bool,
    /// Share of the budget in use: 1 until Gmail refuses.
    room: f64,
    room_since: Instant,
    rng: u64,
    total_calls: u64,
    total_units: u64,
}

/// One account's budget. Shared by every call the account's provider makes.
pub struct Pacer {
    /// The quota, in units a minute; `0` spreads and limits nothing (a local mock).
    quota: u32,
    state: Mutex<State>,
}

/// Gmail refused a moment ago: ask again after this many milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held(pub u64);

/// A call that may go. Say how it was answered; dropped without a word (the connection
/// failed, the caller gave up) it says nothing about Gmail.
pub struct Ticket<'a> {
    pacer: &'a Pacer,
    nr: u64,
    trying: bool,
}

impl Ticket<'_> {
    /// Gmail took the call (whatever it answered, other than "too many").
    pub fn worked(self) {
        let mut s = self.pacer.state.lock().unwrap();
        if s.refusals > 0 && self.nr >= s.let_go_at_refusal {
            s.refusals = 0;
            s.hold = None;
            s.named = None;
        }
    }

    /// Gmail refused the call for its quota. Returns how long the account now waits, in ms.
    pub fn refused(self, retry_after_ms: Option<u64>) -> u64 {
        let now = Instant::now();
        let mut s = self.pacer.state.lock().unwrap();
        if s.refusals == 0 || self.nr >= s.let_go_at_refusal {
            s.refusals += 1;
            s.last_refusal = now;
            s.let_go_at_refusal = s.let_go;
            let cap = FIRST_HOLD_MS.saturating_mul(1 << (s.refusals - 1).min(20)).min(MAX_HOLD_MS);
            let ms = cap / 2 + s.random() % (cap / 2 + 1);
            s.hold = Some(now + Duration::from_millis(ms));
            // The first of a run says how much Gmail lets through; those after it only
            // that the minute is not over.
            if s.refusals == 1 && self.pacer.quota > 0 {
                let through = Pacer::used(&s, now) as f64 * 0.9 / (self.pacer.quota as f64 * SYNC_SHARE);
                s.room = through.clamp(s.room / 2.0, s.room).max(LEAST);
                s.room_since = now;
            }
        }
        if let Some(ms) = retry_after_ms {
            s.named = s.named.max(Some(now + Duration::from_millis(ms)));
        }
        s.hold.max(s.named).map_or(0, |h| h.saturating_duration_since(now).as_millis() as u64)
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if self.trying {
            self.pacer.state.lock().unwrap().trying = false;
        }
    }
}

impl State {
    fn random(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }
}

enum Turn {
    Go,
    Wait(Duration),
    Held(Duration),
}

/// How soon a call looks again when it waits for another call rather than for a time.
const LOOK_AGAIN: Duration = Duration::from_millis(10);

impl Pacer {
    /// A budget for `quota` units a minute; `0` is unlimited.
    pub fn new(quota: u32) -> Self {
        let now = Instant::now();
        // Two devices must not wait equally long; `RandomState` differs by process.
        let seed = std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), quota);
        Pacer {
            quota,
            state: Mutex::new(State {
                recent: VecDeque::new(),
                next: now,
                waiting: [0; 3],
                hold: None,
                named: None,
                refusals: 0,
                last_refusal: now,
                let_go: 0,
                let_go_at_refusal: 0,
                trying: false,
                room: 1.0,
                room_since: now,
                rng: seed | 1,
                total_calls: 0,
                total_units: 0,
            }),
        }
    }

    fn used(s: &State, now: Instant) -> u32 {
        s.recent.iter().filter(|(t, _)| now.saturating_duration_since(*t) < WINDOW).map(|(_, u)| *u).sum()
    }

    fn turn(&self, s: &mut State, now: Instant, units: u32, p: Priority) -> Turn {
        while s.recent.front().is_some_and(|(t, _)| now.saturating_duration_since(*t) >= WINDOW) {
            s.recent.pop_front();
        }
        let user = p == Priority::Interactive;
        let own = if user { s.hold.map(|h| h.min(s.last_refusal + USER_HOLD)) } else { s.hold };
        if let Some(until) = own.max(s.named).filter(|h| *h > now) {
            return Turn::Held(until - now);
        }
        if s.waiting[..p as usize].iter().any(|n| *n > 0) || (s.refusals > 0 && s.trying) {
            return Turn::Wait(LOOK_AGAIN);
        }
        if self.quota == 0 {
            return Turn::Go;
        }
        while s.room < 1.0 && now.saturating_duration_since(s.room_since) >= Duration::from_secs(60) {
            s.room = (s.room + REGROWTH).min(1.0);
            s.room_since += Duration::from_secs(60);
        }
        let full = self.quota as f64 * s.room;
        let limit = (full * p.share()).max(units as f64);
        let mut used: u32 = s.recent.iter().map(|(_, u)| *u).sum();
        if (used + units) as f64 > limit {
            // Wait until enough of it is more than a minute ago.
            for (t, u) in &s.recent {
                used -= u;
                if (used + units) as f64 <= limit {
                    return Turn::Wait(*t + WINDOW - now);
                }
            }
        }
        if user || (used + units) as f64 <= full * START_SHARE {
            return Turn::Go;
        }
        if s.next > now {
            return Turn::Wait(s.next - now);
        }
        // What is left, spread over the time until some of the minute is free again.
        let ends = s.recent.front().map_or(WINDOW, |(t, _)| *t + WINDOW - now).as_secs_f64().max(0.001);
        let rate = ((limit - used as f64) / ends).min(limit / WINDOW.as_secs_f64());
        let from = now.checked_sub(CREDIT).map_or(s.next, |t| s.next.max(t));
        s.next = from + Duration::from_secs_f64(units as f64 / rate);
        Turn::Go
    }

    /// Wait until a call costing `units` may go, at the running task's priority.
    pub async fn acquire(&self, units: u32) -> Result<Ticket<'_>, Held> {
        self.acquire_at(units, current_priority()).await
    }

    /// Wait until a call costing `units` may go at priority `p`. Only what the user waits
    /// for sits out the wait after a refusal, or any other long one, here; other work gets
    /// [`Held`], so that it can keep what it has and let the rest of the app go on.
    pub async fn acquire_at(&self, units: u32, p: Priority) -> Result<Ticket<'_>, Held> {
        // Counted among the waiting until this returns or is dropped mid-wait (a cancelled
        // search), so nothing waits for a call that is gone.
        struct Waiting<'a>(&'a Pacer, Priority, bool);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                if self.2 {
                    self.0.state.lock().unwrap().waiting[self.1 as usize] -= 1;
                }
            }
        }
        let mut queued = Waiting(self, p, false);
        loop {
            let wait = {
                let mut s = self.state.lock().unwrap();
                let now = Instant::now();
                match self.turn(&mut s, now, units, p) {
                    Turn::Go => {
                        s.recent.push_back((now, units));
                        s.total_calls += 1;
                        s.total_units += units as u64;
                        let nr = s.let_go;
                        s.let_go += 1;
                        let trying = s.refusals > 0;
                        s.trying |= trying;
                        return Ok(Ticket { pacer: self, nr, trying });
                    }
                    Turn::Held(w) if p != Priority::Interactive => return Err(Held(w.as_millis() as u64 + 1)),
                    Turn::Wait(w) if p != Priority::Interactive && w > PATIENCE => return Err(Held(w.as_millis() as u64 + 1)),
                    Turn::Held(w) | Turn::Wait(w) => {
                        if !queued.2 {
                            queued.2 = true;
                            s.waiting[p as usize] += 1;
                        }
                        w
                    }
                }
            };
            tokio::time::sleep(wait.max(Duration::from_millis(1))).await;
        }
    }

    /// Calls and units in the last minute.
    pub fn usage(&self) -> Usage {
        let s = self.state.lock().unwrap();
        let now = Instant::now();
        let last = s.recent.iter().filter(|(t, _)| now.saturating_duration_since(*t) < Duration::from_secs(60));
        last.fold(Usage::default(), |u, (_, n)| Usage { calls: u.calls + 1, units: u.units + n })
    }

    /// Calls and units since the budget was made.
    pub fn totals(&self) -> (u64, u64) {
        let s = self.state.lock().unwrap();
        (s.total_calls, s.total_units)
    }
}

impl Default for Pacer {
    fn default() -> Self {
        Pacer::new(GMAIL_QUOTA_UNITS_PER_MIN)
    }
}

#[cfg(test)]
#[path = "pace_tests.rs"]
mod tests;
