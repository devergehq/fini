//! Invite banners and meeting reminders (D180, D182; REQ-SET-28), without
//! GPUI: what to post and when, and what a click on it means. The UI loop
//! (`integration::runtime`) drives it with the window open or closed.
//!
//! Nothing here answers an invite: a click on a banner's Yes, Maybe or No
//! goes to the invite card's own `Desk`, which needs the human caller.

use crate::reader::invite;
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
/// The events kept: enough to remind through a day without a connection.
const AHEAD: i64 = 24 * 60 * MIN;
/// How late a start reminder may still be posted (the Mac was asleep).
const LATE: i64 = 2 * MIN;
const SNOOZE: i64 = 5 * MIN;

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

#[derive(Default)]
pub struct Center {
    events: BTreeMap<AccountId, Vec<Upcoming>>,
    /// When each account's events were last asked for.
    asked: BTreeMap<AccountId, i64>,
    /// Reminders already posted, with the event's start.
    reminded: BTreeMap<AccountId, BTreeMap<String, i64>>,
    snoozed: Vec<Snooze>,
    /// Invites whose banner may still be clicked, by notification id.
    invites: BTreeMap<String, (AccountId, ThreadId, Rc<Invite>)>,
    /// Accounts whose permission Google took away: nothing more is read, and
    /// the events already read still remind.
    pub lost: BTreeSet<AccountId>,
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
    read::<Vec<String>>(a, "calendar:badged").into_iter().map(|t| ThreadKey { account: a.clone(), thread: ThreadId::new(t) }).collect()
}

pub fn keep_badged(a: &AccountId, all: &BTreeSet<ThreadKey>) {
    write(a, "calendar:badged", &all.iter().filter(|k| k.account == *a).map(|k| k.thread.as_str()).collect::<Vec<_>>());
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
    }
}

fn button(id: &'static str, label: impl Into<String>, opens_app: bool) -> NotificationAction {
    NotificationAction { id, label: label.into(), opens_app }
}

impl Center {
    /// The accounts whose events should be read now, marked as asked.
    pub fn refresh(&mut self, now: i64, s: &Settings) -> Vec<(AccountId, i64, i64)> {
        let on: BTreeSet<AccountId> = s.accounts.iter().filter(|a| s.calendar.reminders.enabled && calendar_on(s, &a.id)).map(|a| a.account_id()).collect();
        let kept = |a: &AccountId| {
            let lost = self.lost.contains(a) && s.account(a.as_str()).is_some() && s.calendar.accounts.get(a.as_str()) != Some(&false);
            on.contains(a) || s.calendar.reminders.enabled && lost
        };
        self.events.retain(|a, _| kept(a));
        self.snoozed.retain(|z| kept(&z.account));
        self.asked.retain(|a, _| on.contains(a));
        let mut out = vec![];
        for a in on {
            // A clock set back must not stop the reads.
            if self.asked.get(&a).is_some_and(|t| (0..REFRESH).contains(&(now - t))) {
                continue;
            }
            if !self.asked.contains_key(&a) {
                // The last read, so a launch without a connection still reminds.
                self.events.insert(a.clone(), read(&a, "calendar:upcoming"));
                self.reminded.insert(a.clone(), read(&a, "calendar:reminded"));
            }
            self.asked.insert(a.clone(), now);
            out.push((a, now - LATE, now + AHEAD));
        }
        out
    }

    /// A read finished. One that failed leaves the events as they were.
    pub fn loaded(&mut self, account: &AccountId, events: Vec<Upcoming>) {
        // Turned off while the read was out.
        if !self.asked.contains_key(account) {
            return;
        }
        write(account, "calendar:upcoming", &events);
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
                write(account, "calendar:reminded", done);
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
        let Some(i) = invite::of_message(&ParsedMessage::parse(&a.raw), zone) else { return mail };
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
        Post::Banner(UserNotification { id, title, subtitle: Some(subtitle), body, sound: None, actions })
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
                let known = self.events.get(&account).cloned().unwrap_or_else(|| read(&account, "calendar:upcoming"));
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
        // One id per meeting: the start reminder takes the earlier one's place.
        id: [REMINDER, account.as_str(), &e.id, &e.start_ms.to_string()].join(&SEP.to_string()),
        title,
        subtitle: Some(subtitle),
        body,
        sound: Some(&s.calendar.reminders.sound).filter(|n| *n != "none").map(|n| Sound::Named(n.clone())),
        actions,
    }
}
