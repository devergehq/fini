//! The offline provider: an in-memory Gmail (the same label-shaped mock the
//! integration tests drive) behind the app's real account path, hub, sync,
//! store and mirror. It never opens a socket.
//!
//! The design captures (`scripts/design-diff.sh`) and the parity tests
//! (`tests/app/parity.rs`) boot through it, so every capture exercises the
//! code a person runs: only the provider at the bottom of the stack differs.
//! Nothing here touches the shell's `Mailbox`: mail reaches the views only
//! through sync → rules → triage → `mirror`.

use async_trait::async_trait;
use fini_core::account::ProviderKind;
use fini_core::class::MailClass;
use fini_core::ids::AccountId;
use fini_provider::model::{
    Address, Change, ChangeSet, Draft, DraftContent, LabelOp, Mailbox as PMailbox, MailboxKind, MailboxShape, Memberships, MessageMeta,
    MessageRef, Page, SendAsAlias, SyncCursor, TriageVerb,
};
use fini_provider::calendar::{Brief, CalendarApi, CalendarError, CalendarEvent, CalendarInfo, Consent, Event, Guest, NewEvent, Person, Response, When};
use fini_provider::{Provider, ProviderError, ProviderResult};
use fini_sync::auth::{AccountAuth, ReauthError};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

/// One message as Gmail holds it.
#[derive(Clone, Debug)]
pub struct OfflineMessage {
    pub id: String,
    pub thread: String,
    /// Gmail label ids (`INBOX`, `UNREAD`, `STARRED`, `IMPORTANT`, user label ids).
    pub labels: BTreeSet<String>,
    pub raw: Vec<u8>,
    pub date_ms: i64,
    pub from: Address,
    pub to: Vec<Address>,
    pub subject: String,
    /// Gmail's snippet: the start of the body, as plain text.
    pub snippet: String,
}

#[derive(Default)]
struct State {
    messages: BTreeMap<String, OfflineMessage>,
    history: Vec<(u64, Change)>,
    hid: u64,
    /// User label id → name.
    labels: BTreeMap<String, String>,
}

/// An in-memory Gmail account: label-shaped mailboxes, a history log for
/// incremental sync, raw RFC 5322 sources. Label writes apply locally.
#[derive(Default)]
pub struct OfflineGmail {
    s: Mutex<State>,
    address: String,
}

impl OfflineGmail {
    pub fn new(address: &str) -> Self {
        OfflineGmail { s: Mutex::default(), address: address.into() }
    }

    /// Deliver a message: it is in the mailbox and in the history log.
    pub fn deliver(&self, m: OfflineMessage) {
        let mut s = self.s.lock().unwrap();
        s.hid += 1;
        let h = s.hid;
        s.history.push((h, Change::MessageAdded(MessageRef { provider_message_id: m.id.clone(), provider_thread_id: m.thread.clone() })));
        s.messages.insert(m.id.clone(), m);
    }

    /// A user label (`Clients/Acme`); returns its id.
    pub fn add_label(&self, name: &str) -> String {
        let mut s = self.s.lock().unwrap();
        if let Some((id, _)) = s.labels.iter().find(|(_, n)| *n == name) {
            return id.clone();
        }
        let id = format!("Label_{}", s.labels.len() + 1);
        s.labels.insert(id.clone(), name.into());
        id
    }

    fn meta(&self, m: &OfflineMessage) -> MessageMeta {
        MessageMeta {
            provider_message_id: m.id.clone(),
            provider_thread_id: m.thread.clone(),
            rfc822_message_id: Some(format!("<{}@offline.example>", m.id)),
            mailboxes: Memberships::from_ids(MailboxShape::Label, m.labels.iter().cloned()).expect("label ids"),
            from: Some(m.from.clone()),
            to: if m.to.is_empty() { vec![Address { name: None, email: self.address.clone() }] } else { m.to.clone() },
            cc: vec![],
            delivered_to: vec![self.address.clone()],
            subject: Some(m.subject.clone()),
            snippet: m.snippet.clone(),
            internal_date_ms: m.date_ms,
        }
    }
}

#[async_trait]
impl Provider for OfflineGmail {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gmail
    }
    async fn list_mailboxes(&self) -> ProviderResult<Vec<PMailbox>> {
        let s = self.s.lock().unwrap();
        Ok(s.labels
            .iter()
            .map(|(id, name)| PMailbox { provider_mailbox_id: id.clone(), name: name.clone(), kind: MailboxKind::User, role: None, shape: MailboxShape::Label })
            .collect())
    }
    async fn list_messages(&self, _t: Option<&str>) -> ProviderResult<Page<MessageRef>> {
        let s = self.s.lock().unwrap();
        Ok(Page {
            items: s.messages.values().map(|m| MessageRef { provider_message_id: m.id.clone(), provider_thread_id: m.thread.clone() }).collect(),
            next_page_token: None,
        })
    }
    async fn get_messages(&self, ids: &[String]) -> ProviderResult<Vec<MessageMeta>> {
        let s = self.s.lock().unwrap();
        Ok(ids.iter().filter_map(|id| s.messages.get(id).map(|m| self.meta(m))).collect())
    }
    async fn get_raw(&self, id: &str) -> ProviderResult<Vec<u8>> {
        self.s.lock().unwrap().messages.get(id).map(|m| m.raw.clone()).ok_or(ProviderError::NotFound)
    }
    async fn current_cursor(&self) -> ProviderResult<SyncCursor> {
        Ok(SyncCursor(self.s.lock().unwrap().hid.to_string()))
    }
    async fn changes_since(&self, c: &SyncCursor) -> ProviderResult<ChangeSet> {
        let from: u64 = c.0.parse().unwrap_or(0);
        let s = self.s.lock().unwrap();
        Ok(ChangeSet { changes: s.history.iter().filter(|(h, _)| *h > from).map(|(_, ch)| ch.clone()).collect(), new_cursor: SyncCursor(s.hid.to_string()) })
    }
    fn translate(&self, message_id: &str, _verb: &TriageVerb) -> LabelOp {
        LabelOp { message_ids: vec![message_id.into()], add: vec![], remove: vec![] }
    }
    async fn apply_label_ops(&self, ops: &[LabelOp]) -> ProviderResult<()> {
        let mut s = self.s.lock().unwrap();
        for op in ops {
            for id in &op.message_ids {
                s.hid += 1;
                let h = s.hid;
                if let Some(m) = s.messages.get_mut(id) {
                    for l in &op.remove {
                        m.labels.remove(l);
                    }
                    for l in &op.add {
                        m.labels.insert(l.clone());
                    }
                }
                s.history.push((h, Change::LabelsAdded { provider_message_id: id.clone(), mailbox_ids: op.add.clone() }));
                s.history.push((h, Change::LabelsRemoved { provider_message_id: id.clone(), mailbox_ids: op.remove.clone() }));
            }
        }
        Ok(())
    }
    async fn ensure_label(&self, name: &str) -> ProviderResult<String> {
        Ok(self.add_label(name))
    }
    async fn list_drafts(&self) -> ProviderResult<Vec<Draft>> {
        Ok(vec![])
    }
    async fn create_draft(&self, _c: &DraftContent) -> ProviderResult<Draft> {
        Err(ProviderError::Protocol("offline: drafts are not kept".into()))
    }
    async fn update_draft(&self, _id: &str, _c: &DraftContent) -> ProviderResult<Draft> {
        Err(ProviderError::Protocol("offline: drafts are not kept".into()))
    }
    async fn delete_draft(&self, _id: &str) -> ProviderResult<()> {
        Ok(())
    }
    async fn draft_now(&self, _id: &str) -> ProviderResult<Option<Draft>> {
        Err(ProviderError::Protocol("offline: drafts are not kept".into()))
    }
    async fn get_draft(&self, _id: &str) -> ProviderResult<(Draft, Vec<u8>)> {
        Err(ProviderError::Protocol("offline: drafts are not kept".into()))
    }
    async fn list_send_as(&self) -> ProviderResult<Vec<SendAsAlias>> {
        Ok(vec![])
    }
    async fn read_state_record(&self) -> ProviderResult<Option<serde_json::Value>> {
        Ok(None)
    }
    async fn write_state_record(&self, _b: &serde_json::Value) -> ProviderResult<()> {
        Ok(())
    }
}

/// The grant never lapses offline.
pub struct OfflineAuth;

#[async_trait]
impl AccountAuth for OfflineAuth {
    fn client_id(&self) -> String {
        "offline.invalid".into()
    }
    fn refresh_issued_at(&self) -> Option<u64> {
        None
    }
    fn refresh_token_expires_in(&self) -> Option<u64> {
        None
    }
    async fn reauthenticate(&self) -> Result<(), ReauthError> {
        Ok(())
    }
}

/// A message to deliver, in the terms a fixture is written in.
#[derive(Clone, Debug)]
pub struct Letter {
    pub account: String,
    pub thread: String,
    pub id: String,
    pub from_name: String,
    pub from_email: String,
    pub subject: String,
    /// The plain-text body; Gmail's snippet is its start unless `snippet` is set.
    pub body: String,
    pub snippet: Option<String>,
    pub date_ms: i64,
    pub unread: bool,
    pub starred: bool,
    pub important: bool,
    pub inbox: bool,
    /// User label names on the message.
    pub labels: Vec<String>,
    /// The full RFC 5322 source, when the fixture has one (else built from the fields).
    pub raw: Option<Vec<u8>>,
    /// Extra header lines (`List-Unsubscribe: …`), CRLF-terminated.
    pub headers: String,
}

impl Letter {
    pub fn new(account: &str, thread: &str, id: &str, from: (&str, &str), subject: &str, date_ms: i64) -> Self {
        Letter {
            account: account.into(),
            thread: thread.into(),
            id: id.into(),
            from_name: from.0.into(),
            from_email: from.1.into(),
            subject: subject.into(),
            body: String::new(),
            snippet: None,
            date_ms,
            unread: true,
            starred: false,
            important: false,
            inbox: true,
            labels: vec![],
            raw: None,
            headers: String::new(),
        }
    }

    fn source(&self, to: &str) -> Vec<u8> {
        if let Some(r) = &self.raw {
            return r.clone();
        }
        let date = rfc2822(self.date_ms);
        format!(
            "From: {} <{}>\r\nTo: {to}\r\nSubject: {}\r\nDate: {date}\r\nMessage-ID: <{}@offline.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n{}\r\n{}\r\n",
            self.from_name,
            self.from_email,
            encode_subject(&self.subject),
            self.id,
            self.headers,
            self.body
        )
        .into_bytes()
    }
}

/// An offline mailbox: messages per account, and what the person's sender
/// memory already says (the "Always Critical for …" they set earlier).
#[derive(Clone, Debug, Default)]
pub struct OfflineMail {
    pub letters: Vec<Letter>,
    pub memory: Vec<(String, String, MailClass)>,
    /// Mail that arrives after each account's first sync: new mail, which
    /// the Screener sees (existing mail never is, REQ-TRI-37).
    pub later: Vec<Letter>,
}

/// Each configured account's in-memory Gmail, filled from `mail`.
pub fn providers(settings: &crate::settings::Settings, mail: &OfflineMail) -> BTreeMap<AccountId, Arc<OfflineGmail>> {
    let mut out = BTreeMap::new();
    for a in &settings.accounts {
        let g = Arc::new(OfflineGmail::new(&a.address));
        for l in mail.letters.iter().filter(|l| l.account == a.id) {
            deliver_letter(&g, l);
        }
        out.insert(AccountId::new(a.id.as_str()), g);
    }
    out
}

/// Put `l` in `g`'s mailbox, as Gmail would hold it.
pub fn deliver_letter(g: &OfflineGmail, l: &Letter) {
    let mut labels: BTreeSet<String> = BTreeSet::new();
    for (on, id) in [(l.inbox, "INBOX"), (l.unread, "UNREAD"), (l.starred, "STARRED"), (l.important, "IMPORTANT")] {
        if on {
            labels.insert(id.into());
        }
    }
    for name in &l.labels {
        labels.insert(g.add_label(name));
    }
    let snippet = l.snippet.clone().unwrap_or_else(|| l.body.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect());
    g.deliver(OfflineMessage {
        id: l.id.clone(),
        thread: l.thread.clone(),
        labels,
        raw: l.source(&g.address),
        date_ms: l.date_ms,
        from: Address { name: Some(l.from_name.clone()), email: l.from_email.clone() },
        to: vec![],
        subject: l.subject.clone(),
        snippet,
    });
}

/// Offline sends never leave: the token source refuses, so fini-send's
/// Gmail provider fails before any request (only fini-send implements
/// `SendProvider`, REQ-PLT-24).
pub struct OfflineTokens;

impl fini_send::AccessTokenSource for OfflineTokens {
    fn access_token<'a>(&'a self, _account: &'a AccountId) -> fini_core::send::BoxFuture<'a, Result<fini_core::AccessToken, fini_core::SendError>> {
        Box::pin(async { Err(fini_core::SendError::Rejected("offline: nothing is sent".into())) })
    }
}

/// The send provider an offline account registers with compose.
pub fn send_provider() -> Arc<dyn fini_core::SendProvider> {
    Arc::new(fini_send::GmailSendProvider::with_base_url("http://offline.invalid", Arc::new(OfflineTokens)))
}

/// RFC 2822 date in UTC for `ms`.
fn rfc2822(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const DOW: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    format!("{}, {:02} {} {} {:02}:{:02}:{:02} +0000", DOW[days.rem_euclid(7) as usize], d, MON[(m - 1) as usize], y, rem / 3600, rem % 3600 / 60, rem % 60)
}

/// RFC 2047 for a subject with non-ASCII characters.
fn encode_subject(s: &str) -> String {
    if s.is_ascii() {
        return s.into();
    }
    use base64::Engine;
    format!("=?utf-8?b?{}?=", base64::engine::general_purpose::STANDARD.encode(s.as_bytes()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn rfc2822_formats_the_design_clock() {
        // 9:41 AEDT on Fri 11 Dec 2026 is 22:41 UTC on Thu 10 Dec.
        assert_eq!(super::rfc2822(1_796_942_460_000), "Thu, 10 Dec 2026 22:41:00 +0000");
    }
}

/// The integration an offline launch runs: no DNS (local DKIM/DMARC checks
/// find no keys and say so) and notifications recorded, not posted.
pub fn integration() -> super::Integration {
    super::Integration::new(fini_triage::Triage::with_defaults())
        .with_dns(Box::new(super::item::NoDns))
        .with_notifier(Box::new(super::RecordingNotifier::default()))
}

/// The encrypted store an offline launch keeps under `dir/offline`, keyed
/// by an in-memory secret store (nothing reaches the Keychain).
pub fn open_store(dir: &std::path::Path) -> Result<Arc<fini_store::Store>, String> {
    let root = dir.join("offline");
    let paths = fini_store::StorePaths { data_dir: root.join("data"), cache_dir: root.join("cache") };
    let secrets = fini_core::secret::MemorySecretStore::new();
    fini_store::Store::open(paths, &secrets).map(Arc::new).map_err(|e| e.to_string())
}

/// Connect every account in Settings to its offline Gmail through the same
/// path a signed-in account takes (`accounts::connect`), and give sender
/// memory what `mail` says it already holds. The next `tick` syncs them.
/// Returns each account's mailbox, for mail delivered later.
pub fn connect(settings: &crate::settings::Settings, mail: &OfflineMail, hub: &super::Hub, compose: &crate::compose::EngineRef, store: Arc<fini_store::Store>) -> BTreeMap<AccountId, Arc<OfflineGmail>> {
    let clock: Arc<dyn fini_sync::auth::Clock> = Arc::new(fini_sync::SystemClock);
    let gmails = providers(settings, mail);
    for (id, gmail) in &gmails {
        let (id, gmail) = (id.clone(), gmail.clone());
        let linked = crate::accounts::Linked { provider: gmail, auth: Arc::new(OfflineAuth), store: store.clone(), clock: clock.clone(), send: send_provider(), calendar: Some(Arc::new(OfflineCalendar::new(false, vec![]))) };
        if let Err(e) = crate::accounts::connect(&id, settings, hub, compose, linked) {
            eprintln!("fini: offline account {id}: {e}");
        }
    }
    remember(hub, mail);
    gmails
}

/// Sender memory from `mail`: each sender's class, as the person set it.
pub fn remember(hub: &super::Hub, mail: &OfflineMail) {
    let mut t = hub.triage.lock().unwrap();
    for (account, sender, class) in &mail.memory {
        t.pipeline.memory.remember(&AccountId::new(account.as_str()), fini_rules::SenderKey::Address(sender.clone()), *class);
    }
}

const PRIMARY: &str = "primary";

fn utc(day: &str) -> Option<i64> {
    format!("{day}T00:00:00Z").parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

/// The whole event behind a reminder.
fn event_of(u: &fini_provider::calendar::Upcoming) -> Event {
    let answer = if u.declined { Response::Declined } else if u.accepted { Response::Accepted } else { Response::NeedsAction };
    let guest = |i: usize| Guest { person: Person { name: format!("Guest {i}"), address: format!("guest{i}@example.com") }, answer, organizer: false, optional: false, me: i == 0 };
    Event {
        id: u.id.clone(),
        ical_uid: u.id.clone(),
        series: None,
        when: When::At { start_ms: u.start_ms, end_ms: u.end_ms, zone: None },
        title: u.title.clone(),
        location: u.location.clone(),
        description: String::new(),
        organizer: Person { name: u.organizer.clone(), address: String::new() },
        mine: false,
        guests: (0..u.guests).map(guest).collect(),
        guests_omitted: false,
        join: u.join.clone(),
        link: None,
    }
}

fn touches(e: &Event, from: i64, to: i64) -> bool {
    match &e.when {
        When::At { start_ms, end_ms, .. } => *end_ms > from && *start_ms < to,
        // A date counts in UTC here.
        When::Days { from: first, to: end } => utc(end).is_some_and(|t| t > from) && utc(first).is_some_and(|t| t < to),
    }
}

/// An in-memory Google Calendar: events by UID, answers and additions kept in
/// place, every call written down. It never opens a socket.
pub struct OfflineCalendar {
    events: Mutex<Vec<CalendarEvent>>,
    /// Timed events of the primary calendar, as a reminder needs them.
    pub ahead: Mutex<Vec<fini_provider::calendar::Upcoming>>,
    /// The calendars the account reads; the primary one at first.
    pub calendars: Mutex<Vec<CalendarInfo>>,
    /// Whole events, by calendar.
    pub agenda: Mutex<BTreeMap<String, Vec<Event>>>,
    /// Calendars that answer with an error of their own.
    pub broken: Mutex<Vec<String>>,
    /// The reads in the background, in order: `calendars`, `near work`,
    /// `later work`. The near events of the primary calendar are `upcoming` in
    /// `calls`.
    pub background: Mutex<Vec<String>>,
    granted: std::sync::atomic::AtomicBool,
    /// How the next request for the permission ends.
    pub consent: Mutex<Consent>,
    /// Every call, in order: `list u-1`, `answer e-1 yes`, `import u-1`, `consent`.
    pub calls: Mutex<Vec<String>>,
    /// Set to make every call fail with it.
    pub failing: Mutex<Option<CalendarError>>,
    /// How long the look at one event takes.
    pub event_takes: Mutex<std::time::Duration>,
}

impl OfflineCalendar {
    pub fn new(granted: bool, events: Vec<CalendarEvent>) -> OfflineCalendar {
        OfflineCalendar { events: Mutex::new(events), ahead: Mutex::default(), calendars: Mutex::new(vec![CalendarInfo { id: PRIMARY.into(), name: "Client".into(), primary: true, owned: true, shown: true }]), agenda: Mutex::default(), broken: Mutex::default(), background: Mutex::default(), granted: granted.into(), consent: Mutex::new(Consent::Granted), calls: Mutex::default(), failing: Mutex::default(), event_takes: Mutex::default() }
    }

    fn call(&self, what: String) -> Result<(), CalendarError> {
        self.calls.lock().unwrap().push(what);
        self.answers()
    }

    fn answers(&self) -> Result<(), CalendarError> {
        match self.failing.lock().unwrap().clone() {
            Some(e) => Err(e),
            None if !self.granted() => Err(CalendarError::NotGranted),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl CalendarApi for OfflineCalendar {
    fn granted(&self) -> bool {
        self.granted.load(std::sync::atomic::Ordering::SeqCst)
    }
    async fn request_access(&self) -> Consent {
        self.calls.lock().unwrap().push("consent".into());
        let c = self.consent.lock().unwrap().clone();
        if c == Consent::Granted {
            self.granted.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        c
    }
    fn forget(&self) {
        self.calls.lock().unwrap().push("forget".into());
        self.granted.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    async fn events_by_uid(&self, uid: &str) -> Result<Vec<CalendarEvent>, CalendarError> {
        self.call(format!("list {uid}"))?;
        Ok(self.events.lock().unwrap().iter().filter(|e| e.ical_uid == uid).cloned().collect())
    }
    async fn calendars(&self) -> Result<Vec<CalendarInfo>, CalendarError> {
        self.background.lock().unwrap().push("calendars".into());
        self.answers()?;
        Ok(self.calendars.lock().unwrap().clone())
    }
    async fn events(&self, calendar: &str, from: i64, to: i64) -> Result<Vec<Event>, CalendarError> {
        let near = to - from < 10 * 86_400_000;
        if near && calendar == PRIMARY {
            self.call("upcoming".into())?;
        } else {
            self.background.lock().unwrap().push(format!("{} {calendar}", if near { "near" } else { "later" }));
            self.answers()?;
        }
        let range = format!("{} {calendar}", if near { "near" } else { "later" });
        if self.broken.lock().unwrap().iter().any(|b| b == calendar || *b == range) {
            return Err(CalendarError::Other("Google Calendar answered 404".into()));
        }
        let mut all = self.agenda.lock().unwrap().get(calendar).cloned().unwrap_or_default();
        if calendar == PRIMARY {
            all.extend(self.ahead.lock().unwrap().iter().map(event_of));
        }
        all.retain(|e| touches(e, from, to));
        Ok(all)
    }
    async fn briefs(&self, calendar: &str, from: i64, to: i64) -> Result<Vec<Brief>, CalendarError> {
        self.background.lock().unwrap().push(format!("month {calendar}"));
        self.answers()?;
        if self.broken.lock().unwrap().iter().any(|b| b == calendar || *b == format!("month {calendar}")) {
            return Err(CalendarError::Other("Google Calendar answered 400".into()));
        }
        let all = self.agenda.lock().unwrap().get(calendar).cloned().unwrap_or_default();
        Ok(all.iter().filter(|e| touches(e, from, to)).map(Brief::of).collect())
    }
    async fn event(&self, calendar: &str, id: &str) -> Result<Option<Event>, CalendarError> {
        self.background.lock().unwrap().push(format!("event {calendar} {id}"));
        let takes = *self.event_takes.lock().unwrap();
        tokio::time::sleep(takes).await;
        self.answers()?;
        Ok(self.agenda.lock().unwrap().get(calendar).and_then(|all| all.iter().find(|e| e.id == id).cloned()))
    }
    async fn answer(&self, _: &fini_core::HumanCaller, id: &str, me: &str, r: Response) -> Result<CalendarEvent, CalendarError> {
        self.call(format!("answer {id} {me} {}", r.as_str()))?;
        // An event of the Calendar view, or every date of its series.
        let mut done = None;
        for e in self.agenda.lock().unwrap().values_mut().flatten().filter(|e| e.id == id || e.series.as_deref() == Some(id)) {
            e.guests.iter_mut().filter(|g| g.me).for_each(|g| g.answer = r);
            done = Some(CalendarEvent { id: id.into(), ical_uid: e.ical_uid.clone(), cancelled: false, me: Some((me.into(), r)), mine: false, link: None, imported: false, original_start_ms: None });
        }
        if let Some(e) = done {
            return Ok(e);
        }
        let mut events = self.events.lock().unwrap();
        let e = events.iter_mut().find(|e| e.id == id).ok_or(CalendarError::Other("no such event".into()))?;
        e.me = Some((me.into(), r));
        Ok(e.clone())
    }
    async fn import(&self, _: &fini_core::HumanCaller, n: &NewEvent) -> Result<CalendarEvent, CalendarError> {
        self.call(format!("import {} {}", n.ical_uid, n.me))?;
        let e = CalendarEvent { id: format!("imported-{}", n.ical_uid), ical_uid: n.ical_uid.clone(), cancelled: false, me: Some((n.me.clone(), Response::NeedsAction)), mine: false, link: None, imported: true, original_start_ms: None };
        self.events.lock().unwrap().push(e.clone());
        Ok(e)
    }
}
