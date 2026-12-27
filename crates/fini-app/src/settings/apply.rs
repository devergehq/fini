//! What the rest of Fini reads from settings, built as the types the
//! owning crates already take: `fini_triage::TriageSettings` and
//! `NotifyPolicy`, `fini_core::TriageAction` label plans,
//! `fini_render::remote::RemotePolicy`, and the undo-send window.

use super::model::RemoteException;
use super::Settings;
use fini_core::{LabelDelta, MailClass, Message, TriageAction};
use fini_render::remote::{RemoteChoice, RemoteMode, RemotePolicy};
use fini_render::readstate::MarkRead;
use fini_triage::notify::{Alert, NotifyPolicy};
use fini_triage::{BadgeSource, TriageSettings};

/// The label "Add the Fini/Done label, keep in Inbox" adds.
pub use fini_core::triage::DONE_LABEL;

fn alert(s: &str) -> Alert {
    match s {
        "banner_sound" => Alert::BannerSound,
        "banner" => Alert::Banner,
        "badge" => Alert::BadgeOnly,
        _ => Alert::None,
    }
}

impl Settings {
    // ------------------------------------------------------------ Inbox & Triage

    /// The label operation `E` (Done) performs under `inbox.done_action`
    /// (REQ-SET-09): Archive removes `INBOX`; the label option adds
    /// `Fini/Done` and leaves `INBOX` in place.
    pub fn done_plan(&self, messages: &[Message]) -> Vec<LabelDelta> {
        self.done_action().plan(messages)
    }

    /// The triage action `E` runs under `inbox.done_action` (REQ-SET-09):
    /// the live triage engine and the shell's own list both use it.
    pub fn done_action(&self) -> TriageAction {
        if self.inbox.done_action == "label" {
            TriageAction::DoneLabel
        } else {
            TriageAction::Done
        }
    }

    /// The engine settings for `fini_triage::Triage` (undo depth and toast,
    /// REQ-SET-24; the Dock badge's source; notification policy, REQ-SET-15).
    pub fn triage_settings(&self) -> TriageSettings {
        TriageSettings {
            undo_toast_secs: self.inbox.undo_toast_secs.max(5),
            undo_depth: self.inbox.undo_depth.clamp(50, 500) as usize,
            badge: match self.general.badge.as_str() {
                "critical" => BadgeSource::CriticalOnly,
                "all_inbox" => BadgeSource::AllInbox,
                "nothing" => BadgeSource::None,
                _ => BadgeSource::CriticalAndImportant,
            },
            notify: self.notify_policy(),
            ..TriageSettings::default()
        }
    }

    /// When the reader marks an opened message read (REQ-RDR-29).
    pub fn mark_read(&self) -> MarkRead {
        match self.inbox.mark_read.as_str() {
            "after_2s" => MarkRead::After2s,
            "manual" => MarkRead::Manually,
            _ => MarkRead::WhenOpened,
        }
    }

    /// Possibly-critical keyword list for the triage engine (REQ-TRI-38, D122).
    pub fn keyword_list(&self) -> fini_rules::KeywordList {
        fini_rules::KeywordList::new(&self.inbox.possibly_critical_keywords).unwrap_or_else(|_| fini_rules::KeywordList::shipped())
    }

    // ------------------------------------------------------------ Notifications

    /// One row per 03 class (D37), with accounts switched off in the
    /// Per-account table silenced, quiet hours and the message preview.
    pub fn notify_policy(&self) -> NotifyPolicy {
        let n = &self.notify;
        let mut p = NotifyPolicy {
            enabled: n.enabled,
            quiet: n.quiet_hours.range(),
            preview: n.preview != "never",
            critical: alert(&n.critical),
            important: alert(&n.important),
            notification: alert(&n.notifications),
            marketing: alert(&n.marketing),
            screener_possibly_critical: n.possibly_critical_screener,
            sound: Some(n.sound.clone()).filter(|s| s != "none"),
            ..NotifyPolicy::default()
        };
        for (id, on) in &n.accounts {
            if !on {
                p.per_account.insert(fini_core::AccountId::new(id.clone()), [Alert::None; 4]);
            }
        }
        p
    }

    /// Whether an arriving message posts a notification (`Some(sound)`), with
    /// quiet hours applied: during them only Critical notifies (REQ-SET-15).
    /// `minute_of_day` is local time.
    pub fn notification(&self, account: &str, class: MailClass, in_screener: bool, possibly_critical: bool, minute_of_day: u32) -> Option<bool> {
        self.notify_policy().decide_at(minute_of_day, &fini_core::AccountId::new(account.to_string()), class, in_screener, possibly_critical, false)
    }

    /// An account finished connecting: ask for notification permission the
    /// first time there is an account, and never again (REQ-SET-21, D93).
    /// Returns whether the OS prompt was requested.
    pub fn account_connected(&mut self, platform: &dyn fini_platform::PlatformServices) -> bool {
        let mut o = fini_platform::notify::NotificationOnboarding::restore(self.notify.permission_requested);
        let asked = o.onboarding_finished(self.accounts.len(), platform).unwrap_or(false);
        self.notify.permission_requested = o.requested();
        asked
    }

    // ------------------------------------------------------------ Privacy & Security

    /// The reader's allow list for an account (REQ-SET-22): the exception
    /// rows for that account (or for every account when the row has none).
    pub fn remote_policy(&self, account: &str) -> RemotePolicy {
        let mut p = RemotePolicy { mode: self.remote_mode(), ..Default::default() };
        for e in self.privacy.remote_content_exceptions.iter().filter(|e| e.account.is_empty() || e.account == account) {
            match e.kind.as_str() {
                "domain" => p.domains.insert(e.value.to_ascii_lowercase()),
                _ => p.senders.insert(e.value.to_ascii_lowercase()),
            };
        }
        p
    }

    /// The global remote-content mode (REQ-SET-26, D167).
    pub fn remote_mode(&self) -> RemoteMode {
        RemoteMode::parse(&self.privacy.remote_content)
    }

    /// Whether remote content loads for a message (REQ-SET-16, REQ-SET-22,
    /// REQ-SET-26). `written_to` says whether the sender is in this account's
    /// Sent mail.
    pub fn remote_allowed(&self, account: &str, sender: &str, written_to: bool) -> bool {
        match self.remote_mode() {
            RemoteMode::Always => return true,
            RemoteMode::Never => return false,
            RemoteMode::Ask => {}
        }
        if self.account(account).is_some_and(|a| a.remote_content_sent_to) && written_to {
            return true;
        }
        self.remote_policy(account).allows(sender)
    }

    /// Whether tracking pixels are blocked: in every mode (D167).
    pub fn blocks_trackers(&self) -> bool {
        true
    }

    /// The reader banner's "Always from this sender / domain" adds a row (REQ-RDR-11).
    pub fn add_remote_exception(&mut self, choice: RemoteChoice, sender: &str, account: &str, date: &str) {
        let sender = sender.to_ascii_lowercase();
        let (kind, value) = match choice {
            RemoteChoice::LoadOnce => return,
            RemoteChoice::AlwaysFromSender => ("sender", sender),
            RemoteChoice::AlwaysFromDomain => ("domain", sender.rsplit('@').next().unwrap_or("").to_string()),
        };
        self.add_remote_exception_row(RemoteException { kind: kind.into(), value, account: account.into(), added: date.into() });
    }

    /// Add one exception row unless the same kind, value and account is there.
    pub fn add_remote_exception_row(&mut self, row: RemoteException) {
        let rows = &mut self.privacy.remote_content_exceptions;
        if !rows.iter().any(|r| r.kind == row.kind && r.value == row.value && r.account == row.account) {
            rows.push(row);
        }
    }

    /// The table's − button.
    pub fn remove_remote_exception(&mut self, index: usize) -> Option<RemoteException> {
        (index < self.privacy.remote_content_exceptions.len()).then(|| self.privacy.remote_content_exceptions.remove(index))
    }

    /// Whether a `Disposition-Notification-To` request shows the inline
    /// prompt. Fini never sends a receipt on its own (REQ-SET-22).
    pub fn read_receipt_prompt(&self, has_request: bool) -> bool {
        has_request && self.privacy.read_receipt_prompt
    }

    /// The crash report to upload, or `None` while Send crash reports is off
    /// (REQ-SET-17). The report is scrubbed by the log redactor, and every
    /// cached subject in `subjects` is removed, so no address or subject leaves.
    pub fn crash_report(&self, raw: &str, subjects: &[String]) -> Option<String> {
        if !self.privacy.crash_reports {
            return None;
        }
        let mut out = fini_platform::log::redact(raw);
        for s in subjects.iter().filter(|s| !s.trim().is_empty()) {
            out = out.replace(s.as_str(), "[subject]");
        }
        // Anything address-shaped the redactor did not catch.
        Some(out.split_inclusive(char::is_whitespace).map(|w| if w.contains('@') { "[redacted] " } else { w }).collect())
    }

    // ------------------------------------------------------------ Signatures & Compose

    /// The undo-send window in milliseconds; 0 when Off (REQ-SET-14).
    pub fn undo_send_ms(&self) -> i64 {
        self.compose.undo_send_secs as i64 * 1000
    }
}

/// A sent message waits here for the undo-send delay before it is handed to
/// `fini-send` (REQ-SET-14). Undo inside the window takes it back.
#[derive(Default, Debug)]
pub struct UndoSendQueue<T> {
    items: Vec<(u64, i64, T)>,
    next: u64,
}

impl<T> UndoSendQueue<T> {
    /// Queue a message at `now_ms`; returns the id the Undo toast carries.
    pub fn push(&mut self, item: T, now_ms: i64) -> u64 {
        self.next += 1;
        self.items.push((self.next, now_ms, item));
        self.next
    }

    /// Undo: take the message back, if its window has not closed.
    pub fn undo(&mut self, id: u64) -> Option<T> {
        let i = self.items.iter().position(|(x, ..)| *x == id)?;
        Some(self.items.remove(i).2)
    }

    /// Messages whose window has closed, oldest first, ready to send.
    pub fn due(&mut self, s: &Settings, now_ms: i64) -> Vec<T> {
        let window = s.undo_send_ms();
        let (due, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.items).into_iter().partition(|(_, at, _)| now_ms - at >= window);
        self.items = keep;
        due.into_iter().map(|(.., t)| t).collect()
    }

    /// Whether the Undo toast for `id` is still showing.
    pub fn toast_visible(&self, id: u64) -> bool {
        self.items.iter().any(|(x, ..)| *x == id)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}
