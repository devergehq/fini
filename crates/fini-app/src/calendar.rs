//! Invite banners and meeting reminders (D180, D182; REQ-SET-28), without
//! GPUI: what to post and when, and what a click on it means. The UI loop
//! (`integration::runtime`) drives it with the window open or closed.
//!
//! Nothing here answers an invite: a click on a banner's Yes, Maybe or No
//! goes to the invite card's own `Desk`, which needs the human caller.

pub mod agenda;
pub mod answers;
pub mod area;
pub mod book;
pub mod detail;
pub mod live;
pub mod months;

use crate::reader::invite;
use agenda::{Agenda, Outcome};
use crate::settings::Settings;
use fini_core::ids::{AccountId, ThreadId};
use fini_mime::invite::{Answer, Invite};
use fini_mime::ParsedMessage;
use fini_triage::ThreadKey;
use fini_platform::{NotificationAction, Sound, UserNotification};
use fini_provider::calendar::Upcoming;
use jiff::tz::TimeZone;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

const SEP: char = '\u{1f}';
const INVITE: &str = "fini-invite";
const REMINDER: &str = "fini-reminder";
const MIN: i64 = 60_000;
/// How often the events ahead are read again.
const REFRESH: i64 = 5 * MIN;
/// How long a reminder's mark is kept, and the longest wait Google may ask for.
const AHEAD: i64 = 24 * 60 * MIN;
/// How late a start reminder may still be posted (the Mac was asleep).
const LATE: i64 = 2 * MIN;
const SNOOZE: i64 = 5 * MIN;
/// The wait after each refusal in a row; the last one repeats.
const WAITS: [i64; 4] = [REFRESH, 10 * MIN, 20 * MIN, 60 * MIN];
/// The marks kept beside the events ([`agenda`]). The invites' rows
/// (`invite:`, `invite-seen:`) are not the calendar's: they come from its mail
/// and the user's answers.
const REMINDED: &str = "calendar:reminded";
const BADGED: &str = "calendar:badged";

/// New mail that holds a `text/calendar` part, as sync found it.
#[derive(Clone, Debug)]
pub struct Arrived {
    pub account: AccountId,
    pub thread: ThreadId,
    pub raw: Vec<u8>,
    /// Its sender waits in the Screener or is blocked, or its thread is muted.
    pub quiet: bool,
    /// What the mail rules would post for it. An invite's banner replaces it.
    pub mail: Option<fini_triage::NotificationRequest>,
}

/// Whether raw mail may hold an invite; [`Center::arrived`] parses it.
pub fn may_hold_invite(raw: &[u8]) -> bool {
    raw.windows(13).any(|w| w.eq_ignore_ascii_case(b"text/calendar"))
}

pub fn is_calendar_notification(id: &str) -> bool {
    id.split(SEP).next().is_some_and(|k| k == INVITE || k == REMINDER)
}

/// The message an invite's banner is about.
pub fn thread_of_invite(id: &str) -> Option<ThreadKey> {
    let p: Vec<&str> = id.split(SEP).collect();
    match p.as_slice() {
        [k, account, thread, ..] if *k == INVITE => Some(ThreadKey { account: AccountId::new(*account), thread: ThreadId::new(*thread) }),
        _ => None,
    }
}

/// What new mail posts.
#[derive(Clone, Debug, PartialEq)]
pub enum Post {
    Banner(UserNotification),
    /// Not an invite after all, or its account's calendar is off: as other mail.
    AsMail(fini_triage::NotificationRequest),
    /// "Badge only": counted on the Dock until it is read.
    Badge(ThreadKey),
    Nothing,
}

/// What a click on a banner asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Click {
    Answer { account: AccountId, thread: ThreadId, invite: Rc<Invite>, answer: Answer },
    OpenThread(ThreadKey),
    /// Yes, Maybe or No on a banner from before a relaunch: the invite is
    /// known only to its message.
    Stale { thread: ThreadKey, uid: String, answer: Answer },
    Join(String),
    Snoozed,
    OpenFini,
}

#[derive(Clone, Debug)]
struct Snooze {
    account: AccountId,
    event: Upcoming,
    at: i64,
}

/// Google refused a read for a while.
struct Held {
    refusals: usize,
    since: i64,
    wait: i64,
}

/// What [`Center::put_away`] leaves to the loop.
#[derive(Debug, Default, PartialEq)]
pub struct PutAway {
    /// Notifications to take off the screen, by id.
    pub banners: Vec<String>,
    /// Accounts whose invites the Dock stops counting.
    pub unbadge: Vec<AccountId>,
}

#[derive(Default)]
pub struct Center {
    agendas: BTreeMap<AccountId, Agenda>,
    /// Those of them that may remind.
    events: BTreeMap<AccountId, Vec<Upcoming>>,
    /// The accounts being read, and when each was last asked: `None` before
    /// the first time.
    asked: BTreeMap<AccountId, Option<i64>>,
    held: BTreeMap<AccountId, Held>,
    /// The accounts whose months are being read.
    paging: BTreeSet<AccountId>,
    /// When a month read last ended early, and nothing was wrong with the month.
    stopped: BTreeMap<AccountId, i64>,
    /// Whether each account's calendar was on at the last pass.
    was_on: BTreeMap<AccountId, bool>,
    /// Reminders already posted, with the event's start.
    reminded: BTreeMap<AccountId, BTreeMap<String, i64>>,
    snoozed: Vec<Snooze>,
    /// Invites whose banner may still be clicked, by notification id.
    invites: BTreeMap<String, (AccountId, ThreadId, Rc<Invite>)>,
    /// Accounts whose permission Google took away: nothing more is read, and
    /// the events already read still remind.
    pub lost: BTreeSet<AccountId>,
    /// Goes up when events come, change or go.
    pub changes: u64,
    /// The same for the months of Week and Month.
    pub month_changes: u64,
}

/// Whether the account's calendar is on (12 §7a): permission given, and not turned off.
pub fn calendar_on(s: &Settings, id: &str) -> bool {
    s.account(id).is_some_and(|a| a.calendar_access) && s.calendar.accounts.get(id) != Some(&false)
}

fn read<T: serde::de::DeserializeOwned + Default>(a: &AccountId, key: &str) -> T {
    crate::storage::installed().and_then(|s| s.store.get_state(a, key).ok().flatten()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write<T: serde::Serialize>(a: &AccountId, key: &str, v: &T) {
    if invite::is_gone(a) {
        return;
    }
    if let (Some(s), Ok(b)) = (crate::storage::installed(), serde_json::to_vec(v)) {
        if let Err(e) = s.store.put_state(a, key, &b) {
            tracing::warn!(error = %e, key, "calendar: not stored");
        }
    }
}

/// Delete all that is stored of a calendar, except the invites on the Dock
/// when `badged` says so. What stays is tried again at the next launch.
fn delete(store: &fini_store::Store, a: &AccountId, badged: bool) {
    agenda::stop_storing(a);
    let done = store.delete_states(a, "calendar:", Some(BADGED).filter(|_| !badged));
    if let Err(e) = done {
        tracing::warn!(account = %a.as_str(), error = %e, "calendar: off, but its stored events were not deleted");
    }
}

/// One id per meeting: the start reminder takes the earlier one's place.
fn reminder_id(account: &AccountId, event: &str, start: &str) -> String {
    [REMINDER, account.as_str(), event, start].join(&SEP.to_string())
}

/// The banner of a mark in `reminded`: `kind|event|start`.
fn reminder_of(account: &AccountId, mark: &str) -> Option<String> {
    let (event, start) = mark.split_once('|')?.1.rsplit_once('|')?;
    Some(reminder_id(account, event, start))
}

fn label(s: &Settings, id: &AccountId) -> String {
    s.account(id.as_str()).map_or_else(|| id.to_string(), |a| a.name.clone())
}

/// The banner's line when Google took the permission away.
pub fn withdrawn(s: &Settings, id: &AccountId) -> String {
    let reminds = s.calendar.reminders.enabled && s.calendar.accounts.get(id.as_str()) != Some(&false);
    let then = if reminds { "Reminders will stop until you allow it again in Settings." } else { "You can allow it again in Settings." };
    format!("Calendar access for {} was withdrawn. {then}", label(s, id))
}

/// The invites "Badge only" counts on the Dock, kept for the next launch.
pub fn badged(a: &AccountId) -> BTreeSet<ThreadKey> {
    read::<Vec<String>>(a, BADGED).into_iter().map(|t| ThreadKey { account: a.clone(), thread: ThreadId::new(t) }).collect()
}

pub fn keep_badged(a: &AccountId, all: &BTreeSet<ThreadKey>) {
    write(a, BADGED, &all.iter().filter(|k| k.account == *a).map(|k| k.thread.as_str()).collect::<Vec<_>>());
}

/// Whether Settings › Notifications silences this account: all notifications
/// off, or its own switch (D198).
pub fn silenced(s: &Settings, id: &str) -> bool {
    !s.notify.enabled || s.notify.accounts.get(id) == Some(&false)
}

/// Whether *Show message preview* is off: a notification then says only what
/// it is and on which account, with nothing of the mail or the event (D189).
fn hides(s: &Settings) -> bool {
    !s.notify_policy().preview
}

/// The notice that a banner's answer failed. A click on it opens the message.
pub fn not_sent(s: &Settings, thread: &ThreadKey, uid: &str, title: &str, why: String) -> UserNotification {
    let title = if title.trim().is_empty() { "(No title)" } else { title.trim() };
    let failed = "Your answer wasn't sent";
    let (title, subtitle, body) = match hides(s) {
        // `why` may quote Google, and Google the event.
        true => (failed.into(), label(s, &thread.account), "Click to see why in the message.".into()),
        false => (title.into(), failed.into(), why),
    };
    UserNotification {
        id: [INVITE, thread.account.as_str(), thread.thread.as_str(), uid, "failed"].join(&SEP.to_string()),
        title,
        subtitle: Some(subtitle),
        body,
        sound: None,
        actions: vec![],
        note: None,
    }
}

fn button(id: &'static str, label: impl Into<String>, opens_app: bool) -> NotificationAction {
    NotificationAction { id, label: label.into(), opens_app }
}

impl Center {
    /// Forget the calendars that are off, once when each goes off and once at
    /// the launch: the events, what was reminded and the banners. Call it
    /// before [`Self::loaded`], so that a read still out finds no place.
    ///
    /// `lost` are the accounts whose permission Google took away: what was
    /// read of them still reminds. Invites arrive as mail, on accounts that
    /// never had the permission too, so their marks and banners go only when
    /// the user turned the calendar off or removed the permission.
    pub fn put_away(&mut self, s: &Settings, lost: &BTreeSet<AccountId>) -> PutAway {
        self.was_on.retain(|a, _| s.account(a.as_str()).is_some());
        self.held.retain(|a, _| s.account(a.as_str()).is_some());
        let mut out = PutAway::default();
        for a in s.accounts.iter().map(|a| a.account_id()) {
            let turned_off = s.calendar.accounts.get(a.as_str()) == Some(&false);
            let before = self.was_on.get(&a).copied();
            if calendar_on(s, a.as_str()) || lost.contains(&a) && !turned_off {
                self.was_on.insert(a, true);
                continue;
            }
            if before == Some(false) {
                continue;
            }
            let mut reminded: BTreeMap<String, i64> = read(&a, REMINDED);
            reminded.extend(self.reminded.remove(&a).unwrap_or_default());
            out.banners.extend(reminded.keys().filter_map(|k| reminder_of(&a, k)));
            self.agendas.remove(&a);
            self.stopped.remove(&a);
            self.month_changes += 1;
            answers::forget(&a);
            self.changes += 1;
            self.events.remove(&a);
            self.asked.remove(&a);
            self.snoozed.retain(|z| z.account != a);
            let badged = turned_off || before == Some(true);
            if badged {
                // The invites stay known: a click made just before still counts.
                out.banners.extend(self.invites.iter().filter(|(_, i)| i.0 == a).map(|(id, _)| id.clone()));
                out.unbadge.push(a.clone());
            }
            // The store may open after the first pass: then this comes again.
            if let Some(storage) = crate::storage::installed() {
                delete(&storage.store, &a, badged);
                self.was_on.insert(a, false);
            }
        }
        out.banners.sort();
        out.banners.dedup();
        out
    }

    /// Google refused a read: the account's next one waits, longer each time,
    /// and at least as long as Google said. The events already read still
    /// remind, and what the user clicks does not come here.
    pub fn refused(&mut self, account: &AccountId, now: i64, retry_after_ms: Option<u64>) {
        let h = self.held.entry(account.clone()).or_insert(Held { refusals: 0, since: now, wait: 0 });
        let said = retry_after_ms.map_or(0, |ms| i64::try_from(ms).unwrap_or(AHEAD).min(AHEAD));
        (h.since, h.wait) = (now, WAITS[h.refusals.min(WAITS.len() - 1)].max(said));
        h.refusals += 1;
        tracing::warn!(account = %account.as_str(), wait_ms = h.wait, "calendar: Google asks to wait");
    }

    /// The accounts whose events should be read now, marked as asked, with
    /// what is known of each. `None`: look in the store first, away from the
    /// window's thread, and hand it to [`Self::stored`].
    pub fn refresh(&mut self, now: i64, s: &Settings) -> Vec<(AccountId, Option<Agenda>)> {
        let on: BTreeSet<AccountId> = s.accounts.iter().filter(|a| calendar_on(s, &a.id)).map(|a| a.account_id()).collect();
        let kept = |a: &AccountId| {
            let lost = self.lost.contains(a) && s.account(a.as_str()).is_some() && s.calendar.accounts.get(a.as_str()) != Some(&false);
            on.contains(a) || lost
        };
        let had = self.agendas.len();
        self.agendas.retain(|a, _| kept(a));
        self.changes += u64::from(self.agendas.len() != had);
        self.events.retain(|a, _| kept(a));
        self.snoozed.retain(|z| kept(&z.account));
        self.asked.retain(|a, _| on.contains(a));
        let mut out = vec![];
        for a in on {
            if !self.asked.contains_key(&a) {
                self.reminded.insert(a.clone(), read(&a, REMINDED));
                self.asked.insert(a.clone(), None);
            }
            // A clock set back must not stop the reads.
            let within = |since: i64, wait: i64| (0..wait).contains(&(now - since));
            if self.asked[&a].is_some_and(|t| within(t, REFRESH)) || self.held.get(&a).is_some_and(|h| within(h.since, h.wait)) {
                continue;
            }
            self.asked.insert(a.clone(), Some(now));
            let have = self.agendas.get(&a).cloned();
            out.push((a, have));
        }
        out
    }

    /// Read the accounts again at the next [`Self::refresh`] that were last
    /// asked longer than `older_ms` ago. One that Google asked to wait waits.
    pub fn read_again(&mut self, now: i64, older_ms: i64, except: impl Fn(&AccountId) -> bool) {
        for (_, t) in self.asked.iter_mut().filter(|(a, t)| !except(a) && t.is_some_and(|t| !(0..older_ms).contains(&(now - t)))) {
            *t = None;
        }
    }

    /// When an account that Google asked to wait is read next.
    pub fn waits_until(&self, a: &AccountId, now: i64) -> Option<i64> {
        let h = self.held.get(a).filter(|h| (0..h.wait).contains(&(now - h.since)))?;
        let due = self.asked.get(a).copied().flatten().map_or(0, |t| t + REFRESH);
        Some(due.max(h.since + h.wait))
    }

    pub fn agenda(&self, account: &AccountId) -> Option<&Agenda> {
        self.agendas.get(account)
    }

    /// What the store holds, so that a launch without a connection reminds.
    pub fn stored(&mut self, account: &AccountId, stored: Agenda) {
        // Turned off since, or read already.
        if !self.asked.contains_key(account) || self.agendas.contains_key(account) {
            return;
        }
        self.events.insert(account.clone(), stored.upcoming());
        self.agendas.insert(account.clone(), stored);
        self.changes += 1;
    }

    /// Google took an answer: the days and the reminders know it at once, and
    /// a series' dates are read again.
    pub fn answered(&mut self, account: &AccountId, id: &str, to: fini_provider::calendar::Response, now: i64) {
        let Some(agenda) = self.agendas.get_mut(account) else { return };
        let mut rows = vec![agenda.answered(id, to, now)];
        rows.extend(agenda.months.answered(id, to, now));
        let one = agenda.has(id) || agenda.months.has(id);
        self.month_changes += 1;
        self.events.insert(account.clone(), agenda.upcoming());
        self.changes += 1;
        if !one {
            if let Some(t) = self.asked.get_mut(account) {
                *t = None;
            }
        }
        if let Some(s) = crate::storage::installed().filter(|_| !invite::is_gone(account)) {
            agenda::store(&s.store, account, rows);
        }
    }

    /// The months to read now of those on screen, by account, and marked as
    /// being read. Those that are over by the Mac's date go first, with their
    /// rows, whether Google can be reached or not.
    pub fn months_due(&mut self, wanted: &[jiff::civil::Date], now: i64, zone: &TimeZone) -> Vec<(AccountId, Vec<months::Want>)> {
        let today = book::date(now, zone);
        let (first, end) = months::range(today);
        let mut out = vec![];
        for (a, agenda) in &mut self.agendas {
            let gone = agenda.months.clear(|(m, _)| (first..end).contains(m));
            if !gone.is_empty() {
                self.month_changes += 1;
                if let Some(s) = crate::storage::installed().filter(|_| !invite::is_gone(a)) {
                    agenda::store(&s.store, a, gone);
                }
            }
            let within = |since: i64, wait: i64| (0..wait).contains(&(now - since));
            let held = self.held.get(a).is_some_and(|h| within(h.since, h.wait)) || self.stopped.get(a).is_some_and(|t| within(*t, REFRESH));
            if held || self.lost.contains(a) || self.paging.contains(a) || !self.asked.contains_key(a) {
                continue;
            }
            let due = agenda.months.due(wanted, agenda.calendars(), today, zone, now);
            if !due.is_empty() {
                self.paging.insert(a.clone());
                out.push((a.clone(), due));
            }
        }
        out
    }

    /// A month came, or was refused.
    pub fn month_came(&mut self, account: &AccountId, came: months::Came) {
        // Turned off, or no longer shown, while the read was out.
        let Some(agenda) = self.agendas.get_mut(account).filter(|_| self.asked.contains_key(account)) else { return };
        if !agenda.calendars().iter().any(|c| c.id == came.key.1 && c.shown) {
            return;
        }
        let (row, changed) = agenda.months.take(came);
        self.month_changes += u64::from(changed);
        let rows = row.into_iter().chain([agenda.times()]).collect();
        if let Some(s) = crate::storage::installed().filter(|_| !invite::is_gone(account)) {
            agenda::store(&s.store, account, rows);
        }
    }

    /// The months asked for were read, or the reading stopped.
    pub fn months_ended(&mut self, account: &AccountId, failed: bool, now: i64) {
        self.paging.remove(account);
        self.stopped.remove(account);
        if failed {
            self.stopped.insert(account.clone(), now);
        }
    }

    /// Whether the last read of the months on screen stopped early.
    pub fn months_stopped(&self, account: &AccountId) -> bool {
        self.stopped.contains_key(account)
    }

    /// Google can be reached again: the months on screen need not wait.
    pub fn resume_months(&mut self, account: &AccountId) {
        self.stopped.remove(account);
    }

    /// The person's Retry, for the months too.
    pub fn retry_months(&mut self) {
        self.stopped.clear();
        self.agendas.values_mut().for_each(|a| a.months.retry());
    }

    /// What Google says of an event opened from a month, asked for at `asked`:
    /// `None` when it is gone.
    pub fn opened(&mut self, account: &AccountId, calendar: &str, id: &str, now_is: Option<&fini_provider::calendar::Event>, asked: i64, zone: &TimeZone) {
        let Some(agenda) = self.agendas.get_mut(account) else { return };
        let rows = agenda.months.correct(calendar, id, now_is, asked, zone);
        if rows.is_empty() {
            return;
        }
        self.month_changes += 1;
        if let Some(s) = crate::storage::installed().filter(|_| !invite::is_gone(account)) {
            agenda::store(&s.store, account, rows);
        }
    }

    /// A read finished. What failed of it leaves the events as they were.
    pub fn read_ended(&mut self, account: &AccountId, read: Outcome, now: i64) {
        // Turned off while the read was out.
        if !self.asked.contains_key(account) {
            return;
        }
        let whole = read.failed.is_none() && !read.reads.is_empty();
        let agenda = self.agendas.entry(account.clone()).or_default();
        let (before, said) = (agenda.calendars().to_vec(), agenda.has_said());
        let rows = agenda.take(read, now);
        self.changes += u64::from(rows.iter().any(agenda::Row::holds_events) || agenda.calendars() != before || said);
        let events = agenda.upcoming();
        if let Some(s) = crate::storage::installed().filter(|_| !rows.is_empty() && !invite::is_gone(account)) {
            agenda::store(&s.store, account, rows);
        }
        if whole {
            self.loaded(account, events);
        } else {
            self.events.insert(account.clone(), events);
        }
    }

    /// The events that may remind, after a read that worked.
    pub fn loaded(&mut self, account: &AccountId, events: Vec<Upcoming>) {
        // Turned off while the read was out.
        if !self.asked.contains_key(account) {
            return;
        }
        self.held.remove(account);
        self.events.insert(account.clone(), events);
    }

    /// The reminders to post now.
    pub fn due(&mut self, now: i64, s: &Settings, zone: &TimeZone) -> Vec<UserNotification> {
        let r = &s.calendar.reminders;
        if !r.enabled {
            return vec![];
        }
        let lead = i64::from(r.lead_minutes) * MIN;
        let mut out = vec![];
        for (account, events) in self.events.iter().filter(|(a, _)| !silenced(s, a.as_str())) {
            let done = self.reminded.entry(account.clone()).or_default();
            let before = done.len();
            done.retain(|_, start| *start > now - AHEAD);
            let mut changed = done.len() != before;
            for e in events.iter().filter(|e| !e.declined && (e.accepted || r.scope != "accepted")) {
                let kind = if (e.start_ms - lead..e.start_ms).contains(&now) {
                    "lead"
                } else if r.at_start && (e.start_ms..e.start_ms + LATE).contains(&now) {
                    "start"
                } else {
                    continue;
                };
                // The start is in the key: a meeting that moved reminds again.
                if done.insert(format!("{kind}|{}|{}", e.id, e.start_ms), e.start_ms).is_none() {
                    changed = true;
                    out.push(reminder(account, e, now, s, zone));
                }
            }
            if changed {
                write(account, REMINDED, done);
            }
        }
        let (ready, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.snoozed).into_iter().partition(|z| z.at <= now);
        self.snoozed = wait;
        for z in ready {
            // Moved, cancelled or declined since, or the start reminder has it.
            let current = self.events.get(&z.account).is_some_and(|v| v.iter().any(|e| e.id == z.event.id && e.start_ms == z.event.start_ms && !e.declined));
            if current && !silenced(s, z.account.as_str()) && (now < z.event.start_ms || !r.at_start) && now < z.event.end_ms {
                out.push(reminder(&z.account, &z.event, now, s, zone));
            }
        }
        out
    }

    /// What newly arrived mail with a calendar part posts.
    pub fn arrived(&mut self, a: Arrived, s: &Settings, now: i64, zone: &TimeZone) -> Post {
        // Removed while its mail waited here.
        if invite::is_gone(&a.account) {
            return Post::Nothing;
        }
        let mail = a.mail.map_or(Post::Nothing, Post::AsMail);
        if s.calendar.accounts.get(a.account.as_str()) == Some(&false) {
            return mail;
        }
        // One that can't be read is told of as the mail it came in.
        let found = crate::integration::guard::caught_now(|| invite::of_message(&ParsedMessage::parse(&a.raw), zone));
        let found = found.inspect_err(|place| tracing::warn!(account = %a.account.as_str(), place, "calendar: an invite can't be read"));
        let Some(i) = found.ok().flatten() else { return mail };
        let key = invite::Key::new(&a.account, &i);
        let seen_key = format!("invite-seen:{}|{}", key.uid, key.instance);
        let seen: bool = read(&a.account, &seen_key);
        write(&a.account, &seen_key, &true);
        let changed = i.cancelled || seen;
        let how = if changed { &s.calendar.notify.changed_invite } else { &s.calendar.notify.new_invite };
        // D185: a stranger's, a blocked sender's or a muted thread's invite waits without a word.
        if a.quiet || silenced(s, a.account.as_str()) || invite::is_over(&i, now, zone) {
            return Post::Nothing;
        }
        if how == "badge" {
            return Post::Badge(ThreadKey { account: a.account, thread: a.thread });
        }
        if !how.starts_with("banner") {
            return Post::Nothing;
        }
        // Quiet hours: as its mail, which notifies only when it is Critical.
        let policy = s.notify_policy();
        if policy.quiet.is_some_and(|q| q.contains(minute_of_day(now, zone))) {
            return mail;
        }
        let id = [INVITE, a.account.as_str(), a.thread.as_str(), &key.uid, &key.instance].join(&SEP.to_string());
        let who = i.organizer.as_ref().map_or("Someone".to_string(), |o| o.display().to_string());
        let did = if i.cancelled { "cancelled" } else if changed { "updated the invite" } else { "invited you" };
        let mut body = vec![format!("{who} {did}"), invite::when_short(&i.start, i.end.as_ref(), now, zone)];
        body.extend(i.join.as_ref().map(|j| short(j.service)));
        let actions = if !changed && how == "banner_actions" {
            vec![button("yes", "Yes", false), button("maybe", "Maybe", false), button("no", "No", false), button("open", "Open in Fini", true)]
        } else {
            vec![]
        };
        let kind = if i.cancelled { "Cancelled" } else if changed { "Updated invite" } else { "Invite" };
        let title = if i.summary.trim().is_empty() { "(No title)".into() } else { i.summary.trim().to_string() };
        let account = label(s, &a.account);
        self.invites.insert(id.clone(), (a.account, a.thread, i));
        let (title, subtitle, body) = match (policy.preview, kind) {
            (true, _) => (title, format!("{kind} · {account}"), body.join(" · ")),
            (false, "Invite") => ("New invite".into(), account, String::new()),
            (false, "Cancelled") => ("Cancelled invite".into(), account, String::new()),
            (false, _) => (kind.into(), account, String::new()),
        };
        Post::Banner(UserNotification { id, title, subtitle: Some(subtitle), body, sound: None, actions, note: None })
    }

    /// What a click means.
    pub fn click(&mut self, id: &str, action: Option<&str>, now: i64) -> Click {
        let p: Vec<&str> = id.split(SEP).collect();
        match p.as_slice() {
            [k, account, thread, ..] if *k == INVITE => {
                let answer = match action {
                    Some("yes") => Some(Answer::Yes),
                    Some("maybe") => Some(Answer::Maybe),
                    Some("no") => Some(Answer::No),
                    _ => None,
                };
                let opened = ThreadKey { account: AccountId::new(*account), thread: ThreadId::new(*thread) };
                match (answer, self.invites.get(id)) {
                    (Some(answer), Some((account, thread, invite))) => Click::Answer { account: account.clone(), thread: thread.clone(), invite: invite.clone(), answer },
                    (Some(answer), None) => Click::Stale { thread: opened, uid: p.get(3).copied().unwrap_or_default().into(), answer },
                    _ => Click::OpenThread(opened),
                }
            }
            [k, account, event, start] if *k == REMINDER => {
                let account = AccountId::new(*account);
                // The click that started Fini comes before the stored events:
                // it waits for them here, so that Join joins.
                let stored = || crate::storage::installed().map(|s| Agenda::stored(&s.store, &account).upcoming()).unwrap_or_default();
                let known = self.events.get(&account).cloned().unwrap_or_else(stored);
                let Some(e) = known.into_iter().find(|e| e.id == *event && e.start_ms.to_string() == *start) else { return Click::OpenFini };
                match (action, &e.join) {
                    (Some("join"), Some((_, url))) => Click::Join(url.clone()),
                    (Some("snooze"), _) => {
                        self.snoozed.push(Snooze { account, event: e, at: now + SNOOZE });
                        Click::Snoozed
                    }
                    _ => Click::OpenFini,
                }
            }
            _ => Click::OpenFini,
        }
    }
}

/// `Teams meeting` → `Teams`, as the banner has little room.
fn short(service: &str) -> String {
    service.trim_end_matches(" meeting").to_string()
}

fn minute_of_day(now: i64, zone: &TimeZone) -> u32 {
    let t = jiff::Timestamp::from_millisecond(now).unwrap_or_default().to_zoned(zone.clone());
    t.hour() as u32 * 60 + t.minute() as u32
}

/// Posted in quiet hours too: a meeting does not wait for them to end.
fn reminder(account: &AccountId, e: &Upcoming, now: i64, s: &Settings, zone: &TimeZone) -> UserNotification {
    let mins = (e.start_ms - now + MIN - 1).div_euclid(MIN);
    let started = mins <= 0;
    let when = match mins {
        i64::MIN..=0 => "Starting now".to_string(),
        60 => "In 1 hour".into(),
        m => format!("In {m} min"),
    };
    let mut body = vec![invite::clock_span(e.start_ms, e.end_ms, zone)];
    match &e.join {
        Some((service, _)) => body.push(short(service)),
        None if !e.location.trim().is_empty() => body.push(e.location.trim().replace('\n', ", ")),
        None => {}
    }
    if !e.organizer.is_empty() && e.guests > 0 {
        body.push(if e.guests > 1 { format!("{} + {}", e.organizer, e.guests - 1) } else { e.organizer.clone() });
    }
    let mut actions: Vec<_> = e.join.iter().map(|(service, _)| button("join", format!("Join {service}"), false)).collect();
    if !started {
        actions.push(button("snooze", "Snooze 5 min", false));
    }
    let account_label = label(s, account);
    let (title, subtitle, body) = if hides(s) {
        (format!("Meeting {}", when.to_lowercase()), account_label, String::new())
    } else {
        let title = if e.title.trim().is_empty() { "(No title)" } else { e.title.trim() };
        (title.into(), format!("{when} · {account_label}"), body.join(" · "))
    };
    UserNotification {
        id: reminder_id(account, &e.id, &e.start_ms.to_string()),
        title,
        subtitle: Some(subtitle),
        body,
        sound: Some(&s.calendar.reminders.sound).filter(|n| *n != "none").map(|n| Sound::Named(n.clone())),
        actions,
        note: None,
    }
}
