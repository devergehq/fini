//! Inbox and triage views (TRI) over fini_triage::Triage.
//! Logic without GPUI lives here. The list is drawn by the one list renderer,
//! `MainView::list` / `MainView::row` (crate::views::main), live or not.
//! Owned by the inbox area worker: the shell does not edit this module.
//!
//! When the integration is running (`crate::integration::hub()` is set and
//! has accounts), this area owns the triage loop: triage commands go to
//! `fini_triage::Triage` (optimistic, queued to sync's outbox, undoable),
//! the result is mirrored into the shell's mailbox in the same call
//! (REQ-USR-08), and the designed list is drawn from it. Without the integration the
//! shell's own handling runs unchanged.

pub mod labels;
pub mod present;
pub mod when_here;

use crate::areas::Area;
use crate::integration::engine::{key_for, Cmd, Hub};
use crate::integration::mirror::{mark_drafts, mirror_shared};
use crate::state::mailbox::View;
use crate::state::toast::{Toast, Undoes};
use crate::views::main::model::WindowModel;
use fini_core::class::MailClass;
use fini_core::ids::ThreadId;
use fini_core::label::Label;
use fini_core::triage::TriageAction;
use fini_triage::{MessageKey, ThreadKey, Triage};
use std::sync::{Arc, MutexGuard};

#[derive(Default)]
pub struct InboxArea {}

/// The view `fini.go_to.other` opens from `from`: repeating it cycles
/// Other › Notifications › Marketing (REQ-TRI-44).
pub fn other_cycle(from: &View) -> View {
    match from {
        View::Other => View::Notifications,
        View::Notifications => View::Marketing,
        _ => View::Other,
    }
}

fn class_of_cmd(cmd: &str) -> Option<MailClass> {
    Some(match cmd {
        "fini.classify.critical" => MailClass::Critical,
        "fini.classify.important" => MailClass::Important,
        "fini.classify.notification" => MailClass::Notification,
        "fini.classify.marketing" => MailClass::Marketing,
        _ => return None,
    })
}

/// The running hub, if the integration has accounts.
pub fn live_hub() -> Option<Arc<Hub>> {
    let hub = crate::integration::hub()?;
    let live = !hub.triage.lock().unwrap().inbox.accounts.is_empty();
    live.then_some(hub)
}

fn now_ms(w: &WindowModel) -> i64 {
    let n = w.shared.borrow().now_ms;
    if n > 0 {
        return n;
    }
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn sender_of(t: &Triage, k: &ThreadKey, there: Option<&Label>) -> Option<fini_rules::SenderKey> {
    let m = t.inbox.sender_mail_in(k, there)?;
    t.inbox.meta(&MessageKey { account: k.account.clone(), message: m.id.clone() }).map(|x| x.sender_key.clone())
}

/// Triage's toast, tied to the entry its action pushed on the undo stack;
/// `None` when it pushed none, because it changed nothing. `before` is the
/// newest entry's id from before the action.
fn toast_naming(t: &Triage, before: Option<u64>, toast: fini_triage::Toast) -> Option<Toast> {
    let pushed = t.peek_undo_id().filter(|id| Some(*id) > before)?;
    Some(Toast::new(toast.text, Some(Undoes::Entry(pushed))))
}

/// Whether triage's newest action changed mail in thread `k`.
fn newest_changed(t: &Triage, k: &ThreadKey) -> bool {
    matches!(t.peek_undo(), Some(fini_core::UndoEntry::Triage { deltas, .. }) if deltas.iter().any(|(a, d)| {
        a == &k.account && t.inbox.message(&MessageKey { account: a.clone(), message: d.message.clone() }).is_some_and(|m| m.thread_id == k.thread)
    }))
}

/// The newest entries of the two undo stacks a window has on live mail:
/// triage's, and the window mailbox's own (sends in their hold and discarded
/// drafts; without a live hub, everything).
fn newest_ids(w: &WindowModel) -> (Option<u64>, Option<u64>) {
    let triage = live_hub().and_then(|h| h.triage.lock().unwrap().peek_undo_id());
    (triage, w.shared.borrow().mailbox.undo.peek_id())
}

/// The id of the entry `U` undoes: the newest of both stacks (REQ-TRI-25).
pub fn newest_undo(w: &WindowModel) -> Option<u64> {
    let (triage, own) = newest_ids(w);
    triage.max(own)
}

/// Whether that entry is triage's to undo, not compose's.
pub fn triage_is_newest(w: &WindowModel) -> bool {
    let (triage, own) = newest_ids(w);
    triage > own
}

/// The Edit menu's Undo title: what `U` undoes (REQ-MNU-06).
pub fn undo_title(w: &WindowModel) -> String {
    if w.shared.borrow().when_here.newest(w).is_some() {
        return crate::state::mailbox::undo_title_of(None);
    }
    if triage_is_newest(w) {
        if let Some(hub) = live_hub() {
            return crate::state::mailbox::undo_title_of(hub.triage.lock().unwrap().peek_undo());
        }
    }
    w.shared.borrow().mailbox.undo_title()
}

/// The Edit menu's Redo title: what Redo does again, `None` when nothing. On
/// live mail that is triage's to say, as it is triage that redoes.
pub fn redo_title(w: &WindowModel) -> Option<String> {
    match live_hub() {
        Some(hub) => hub.triage.lock().unwrap().peek_redo().map(crate::state::mailbox::redo_title_of),
        None => w.shared.borrow().mailbox.redo.last().map(crate::state::mailbox::redo_title_of),
    }
}

/// Move to Inbox as pressed in `view`: Trash and Spam bring back what is
/// there (decisions.md D248).
pub fn to_inbox(view: &View) -> TriageAction {
    view.there().map_or(TriageAction::MoveToInbox, TriageAction::MoveToInboxFrom)
}

/// What the Label list and Move to… run, with the label's name.
const LABEL_ON: &str = "fini.label.on";
const LABEL_OFF: &str = "fini.label.off";
const MOVE_TO: &str = "fini.move.to";

/// The commands that act on conversations.
const ON_THREADS: [&str; 20] = [
    "fini.done", "fini.undone", "fini.star", "fini.mute", "fini.toggle_read", "fini.trash", "fini.spam", "fini.classify.critical",
    "fini.classify.important", "fini.classify.notification", "fini.classify.marketing", "fini.classify.sender",
    "fini.screener.allow", "fini.screener.block", "fini.screener.allow_notifications", "fini.screener.allow_marketing", "fini.screener.unblock",
    LABEL_ON, LABEL_OFF, MOVE_TO,
];

/// Run a triage command against the hub. Returns `None` when the command is
/// not one of the triage loop's.
pub fn run_triage(hub: &Hub, w: &mut WindowModel, cmd: &str, arg: Option<&str>) -> Option<bool> {
    if w.view == View::Allowed && cmd.starts_with("fini.screener.") {
        return Some(run_allowed(hub, w, cmd));
    }
    let targets = w.targets();
    run_for(hub, w, cmd, arg, &targets)
}

/// [`run_triage`] on `targets`.
fn run_for(hub: &Hub, w: &mut WindowModel, cmd: &str, arg: Option<&str>, targets: &[ThreadId]) -> Option<bool> {
    if ON_THREADS.contains(&cmd) && when_here::wait_for(hub, w, cmd, arg, targets) {
        return Some(true);
    }
    let t = hub.triage.lock().unwrap();
    let keys: Vec<ThreadKey> = targets.iter().filter_map(|id| key_for(&t, id)).collect();
    let view = w.view.clone();
    run_on(hub, w, t, &keys, cmd, arg, &view, false)
}

/// [`run_triage`] on `keys`, as pressed in `view`. `later`: the person may be
/// elsewhere by now, and what they selected there stays.
#[allow(clippy::too_many_arguments)]
fn run_on(hub: &Hub, w: &mut WindowModel, mut t: MutexGuard<'_, Triage>, keys: &[ThreadKey], cmd: &str, arg: Option<&str>, view: &View, later: bool) -> Option<bool> {
    let now = now_ms(w);
    const TAKE_AWAY: [&str; 6] = ["fini.done", MOVE_TO, "fini.mute", "fini.trash", "fini.spam", "fini.screener.block"];
    if ON_THREADS.contains(&cmd) && keys.is_empty() {
        return Some(true);
    }
    if ON_THREADS.contains(&cmd) || matches!(cmd, "fini.undo" | "fini.redo") {
        // One line per action, so fini.log shows what the user did before
        // the queue and sync lines show what reached the provider.
        tracing::info!(command = cmd, threads = keys.len(), "triage: action");
    }
    let before = t.peek_undo_id();
    let toast = match cmd {
        // E follows Settings › Inbox › Done does (REQ-SET-09).
        "fini.done" => {
            let action = w.shared.borrow().settings.done_action();
            Some(t.act(action, keys, now))
        }
        "fini.undone" => Some(t.act(to_inbox(view), keys, now)),
        "fini.star" => Some(t.act(TriageAction::ToggleStar, keys, now)),
        "fini.mute" => Some(t.act(TriageAction::Mute, keys, now)),
        // Delete and Report spam go through triage like every other change:
        // queued for Gmail, laid over stale syncs, reverted if refused.
        "fini.trash" => Some(t.act(TriageAction::Trash, keys, now)),
        "fini.spam" => Some(t.act(TriageAction::Spam, keys, now)),
        LABEL_ON => Some(t.act(TriageAction::AddLabel(arg?.into()), keys, now)),
        MOVE_TO => Some(t.act(TriageAction::Move(arg?.into()), keys, now)),
        LABEL_OFF => Some(t.act(TriageAction::RemoveLabel(arg?.into()), keys, now)),
        "fini.toggle_read" => {
            let unread = keys.iter().any(|k| t.inbox.is_unread(k));
            Some(t.act(if unread { TriageAction::MarkRead } else { TriageAction::MarkUnread }, keys, now))
        }
        c if class_of_cmd(c).is_some() => {
            let class = class_of_cmd(c).unwrap();
            Some(t.act(TriageAction::Reclassify(class), keys, now))
        }
        // "Always for this sender": this thread's class becomes the sender's
        // or List-Id's default (stage 3, REQ-TRI-15).
        "fini.classify.sender" => match keys.first() {
            Some(k) => {
                let class = t.inbox.thread_class(k).unwrap_or(MailClass::Notification);
                Some(t.reclassify(k, class, true, now))
            }
            None => None,
        },
        // On a blocked thread, Allow is Unblock: it replaces the
        // block with the lane and brings the sender's blocked mail back (D171).
        "fini.screener.allow" | "fini.screener.block" | "fini.screener.allow_notifications" | "fini.screener.allow_marketing" | "fini.screener.unblock" => {
            // In Trash and Spam the sender on the row, too (D249).
            let there = view.there();
            let senders: Vec<_> = keys.iter().filter_map(|k| Some((k.account.clone(), sender_of(&t, k, there.as_ref())?))).collect();
            let block = cmd == "fini.screener.block";
            if keys.is_empty() || block && senders.is_empty() {
                return Some(true);
            }
            if !block {
                // The lane: P and M pick Notifications and Marketing (D138).
                let lane = match cmd {
                    "fini.screener.allow_notifications" => Some(MailClass::Notification),
                    "fini.screener.allow_marketing" => Some(MailClass::Marketing),
                    _ => None,
                };
                let class = lane.or_else(|| arg.and_then(|a| MailClass::ALL.into_iter().find(|c| c.short_name().eq_ignore_ascii_case(a)))).unwrap_or(MailClass::Important);
                Some(match &there {
                    Some(l) => t.screen_in_threads_there(keys, l, class, now),
                    None if *view == View::ScreenedOut => t.unblock_threads(keys, class, now),
                    None => t.screen_in_threads(keys, class, now),
                })
            } else {
                Some(t.screen_out_all(&senders, now))
            }
        }
        "fini.undo" => t.undo(now).map(|(toast, _)| toast),
        // The shell's own redo would replay into the mirror only.
        "fini.redo" => t.redo(now),
        _ => return None,
    };
    let history = matches!(cmd, "fini.undo" | "fini.redo");
    let toast = toast.and_then(|x| if history { Some(Toast::new(x.text, None)) } else { toast_naming(&t, before, x) });
    // Block leaves the sender's Critical mail where it is.
    let taken = TAKE_AWAY.contains(&cmd) && toast.is_some() && keys.iter().any(|k| newest_changed(&t, k));
    drop(t);
    // Nothing changed: the selection, the toast and the window stay.
    let Some(toast) = toast else { return Some(true) };
    w.toast = Some(toast);
    after_change(hub, w);
    if !history && !later {
        w.selection.clear();
    }
    if taken && (!later || w.focused_thread().is_some_and(|t| keys.iter().any(|k| k.thread == t))) {
        w.thread_taken();
    }
    Some(true)
}

/// A Screener decision on the Allowed tab's selected rows, else the cursor's (D171): Y / P / M
/// move the sender to Inbox / Notifications / Marketing, N blocks them.
/// Always handled: an Allowed row is a sender, never a thread.
fn run_allowed(hub: &Hub, w: &mut WindowModel, cmd: &str) -> bool {
    let now = now_ms(w);
    let rows: Vec<_> = if w.selection.is_empty() { w.focused_row().into_iter().collect() } else { w.rows().into_iter().filter(|r| w.selection.contains(&r.thread)).collect() };
    let senders: Vec<_> = rows.iter().filter_map(|r| w.shared.borrow().mailbox.allowed_sender(r).map(|s| (s.account.clone(), s.key.clone()))).collect();
    if senders.is_empty() {
        return true;
    }
    let class = match cmd {
        "fini.screener.allow" | "fini.screener.unblock" => Some(MailClass::Important),
        "fini.screener.allow_notifications" => Some(MailClass::Notification),
        "fini.screener.allow_marketing" => Some(MailClass::Marketing),
        "fini.screener.block" => None,
        _ => return true,
    };
    tracing::info!(command = cmd, "triage: allowed sender");
    let toast = {
        let mut t = hub.triage.lock().unwrap();
        let before = t.peek_undo_id();
        let toast = match class {
            Some(c) => t.move_senders(&senders, c, now),
            None => t.screen_out_all(&senders, now),
        };
        toast_naming(&t, before, toast)
    };
    if toast.is_some() {
        w.toast = toast;
        after_change(hub, w);
        w.selection.clear();
    }
    true
}

/// Run `action` on `threads` through triage when the integration is live
/// (the Mark-all-done dialog, Send and Done): queued for the provider,
/// undoable, mirrored into the window. Returns `None` without a live hub,
/// for the caller's offline handling; otherwise whether anything changed.
/// Changing only the window's mailbox would never reach Gmail, and the next
/// mirror would put the old labels back.
pub fn act_live(w: &mut WindowModel, action: TriageAction, threads: &[fini_core::ids::ThreadId]) -> Option<bool> {
    let hub = live_hub()?;
    let now = now_ms(w);
    // E follows Settings › Inbox › Done does (REQ-SET-09).
    let action = if action == TriageAction::Done { w.shared.borrow().settings.done_action() } else { action };
    let toast = {
        let mut t = hub.triage.lock().unwrap();
        let keys: Vec<ThreadKey> = threads.iter().filter_map(|id| key_for(&t, id)).collect();
        if keys.is_empty() {
            return Some(false);
        }
        tracing::info!(action = %action.toast_name(), threads = keys.len(), "triage: action");
        let before = t.peek_undo_id();
        let toast = t.act(action, &keys, now);
        toast_naming(&t, before, toast)
    };
    let changed = toast.is_some();
    if changed {
        w.toast = toast;
        after_change(&hub, w);
    }
    Some(changed)
}

/// Undo Send after Send and Done (05 D5): when the next entry on triage's
/// undo stack is the Done of `thread`, undo it too, so cancelling the send
/// brings the thread back. `None` without a live hub; otherwise whether a
/// Done was undone.
pub fn undo_done_of(w: &mut WindowModel, thread: &fini_core::ids::ThreadId) -> Option<bool> {
    let hub = live_hub()?;
    let now = now_ms(w);
    let undone = {
        let mut t = hub.triage.lock().unwrap();
        let Some(k) = key_for(&t, thread) else { return Some(false) };
        let is_done = matches!(t.peek_undo(), Some(fini_core::UndoEntry::Triage { action: TriageAction::Done | TriageAction::DoneLabel, .. })) && newest_changed(&t, &k);
        is_done && t.undo(now).is_some()
    };
    if undone {
        tracing::info!(threads = 1, "triage: action Done undone with its send");
        after_change(&hub, w);
    }
    Some(undone)
}

/// Save what was decided (D187), mirror the model into the window's mailbox,
/// keep the cursor on a row (the next one after a removal), push the badge and
/// wake the sync side.
pub fn after_change(hub: &Hub, w: &mut WindowModel) {
    hub.save_triage();
    hub.bump();
    mirror_shared(hub, &w.shared);
    let n = w.list().len();
    if w.cursor >= n {
        w.cursor = n.saturating_sub(1);
    }
    hub.update_badge();
}

/// The reader opened `thread` (REQ-RDR-29): mark it read in the triage
/// model, which queues one change for the provider and pushes no undo
/// entry, then put its messages in the window's mailbox: mirroring goes
/// through all the mail, and this runs after every Done, for the next thread.
/// Returns whether anything changed.
pub fn mark_read_quietly(hub: &Hub, w: &WindowModel, thread: &fini_core::ids::ThreadId) -> bool {
    let mut t = hub.triage.lock().unwrap();
    let Some(k) = key_for(&t, thread) else { return false };
    let mail = t.inbox.mail_rev();
    if !t.mark_read_quietly(std::slice::from_ref(&k)) {
        return false;
    }
    let before = hub.bump();
    // A borrowed mailbox catches up at the next mirror the bump triggers.
    if let Ok(mut s) = w.shared.try_borrow_mut() {
        s.mailbox.refresh_messages(t.inbox.thread_messages(&k), mail, t.inbox.mail_rev());
        mark_drafts(&w.shared, &mut s.mailbox);
        // Only if nothing else waits to be mirrored.
        if s.mailbox.generation == Some(before) {
            s.mailbox.generation = Some(before + 1);
        }
    }
    drop(t);
    hub.keep_waiting();
    hub.update_badge();
    true
}

/// `fini.reauth_account` (REQ-PRV-10, REQ-USR-14): the account of
/// [`WindowModel::reauth_target`] re-authenticates through
/// `AccountSync::reauthenticate` on the sync side.
pub fn reauth(hub: &Hub, w: &mut WindowModel, arg: Option<&str>) -> bool {
    match w.reauth_target(arg) {
        Some(a) => {
            hub.request(Cmd::Reauth(a));
            hub.bump();
        }
        None => w.requests.push(crate::views::main::model::Request::Accounts),
    }
    true
}

impl Area for InboxArea {
    fn name(&self) -> &'static str {
        "inbox"
    }

    fn run(&mut self, w: &mut WindowModel, cmd: &str, arg: Option<&str>) -> bool {
        if cmd == "fini.go_to.other" {
            let next = other_cycle(&w.view);
            w.go(next);
            return true;
        }
        let Some(hub) = live_hub() else { return false };
        if matches!(cmd, "fini.label" | "fini.move") {
            labels::open(w, cmd == "fini.move");
            return true;
        }
        if cmd == "fini.reauth_account" {
            return reauth(&hub, w, arg);
        }
        run_triage(&hub, w, cmd, arg).unwrap_or(false)
    }
}

