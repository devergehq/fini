//! Design-conformance capture (`scripts/design-diff.sh`) and the design's
//! mail. A capture is a normal launch (`launch::start`) whose mail comes
//! from the offline provider: the frames' messages go through the real hub,
//! sync, rules, triage, store and mirror, exactly as Gmail mail does, and
//! nothing here writes the shell's `Mailbox` directly. Driven by
//! environment variables so the product binary is the thing captured:
//!
//! - `FINI_CAPTURE=<out.png>` turns capture mode on.
//! - `FINI_SCENE=<name>` picks the scene (default `inbox`).
//! - `FINI_APPEARANCE=light|dark` (default `light`).
//! - `FINI_STAY=1` keeps the scene open for interactive use instead of
//!   capturing and quitting (the real-app run in PR #51).

use crate::integration::offline::{Letter, OfflineMail};
use crate::launch::FixedClock;
use crate::state::layout::{Frame, WindowKind};
use crate::theme::ThemeMode;
use crate::views::main::model::{SharedRef, WindowModel};
use fini_core::class::MailClass;
use gpui::App;
use std::path::PathBuf;
use std::time::Duration;

/// What to capture, from the environment. `None` outside capture mode.
#[derive(Debug, Clone)]
pub struct CaptureRequest {
    pub out: PathBuf,
    pub scene: String,
    pub dark: bool,
    /// Keep the window open for interactive use: no capture, no quit.
    pub stay: bool,
}

impl CaptureRequest {
    pub fn from_env() -> Option<Self> {
        let out = PathBuf::from(std::env::var("FINI_CAPTURE").ok()?);
        let scene = std::env::var("FINI_SCENE").unwrap_or_else(|_| "inbox".into());
        let dark = std::env::var("FINI_APPEARANCE").is_ok_and(|a| a == "dark");
        let stay = std::env::var("FINI_STAY").is_ok_and(|v| v == "1");
        Some(CaptureRequest { out, scene, dark, stay })
    }

    pub fn theme(&self) -> ThemeMode {
        if self.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        }
    }
}

/// The design's clock: 9:41 on Friday 11 December 2026, AEDT (UTC+11).
pub const NOW: i64 = 1_796_942_460_000;
pub const TZ: i32 = 660;

pub const CLOCK: FixedClock = FixedClock { now_ms: NOW, tz_offset_min: TZ };

/// Minutes before 9:41, in Unix ms.
fn t(mins_before_941: i64) -> i64 {
    NOW - mins_before_941 * 60_000
}

/// The design's Settings for `scene`: the frames' three accounts in the
/// sidebar's order, and the appearance. A capture writes this as its
/// settings.json, so the app loads it as it loads a person's.
pub fn settings(scene: &str, dark: bool) -> crate::settings::Settings {
    let mut s = crate::settings::Settings::default();
    s.theme = if dark { ThemeMode::Dark } else { ThemeMode::Light };
    accounts(&mut s);
    match scene {
        "settings" => settings_pane(&mut s, "compose"),
        x if x.starts_with("settings-") => settings_pane(&mut s, &x["settings-".len()..]),
        x if x.starts_with("add-") => settings_pane(&mut s, "accounts"),
        _ => {}
    }
    if scene == "settings-calendar" {
        // As drawn: two accounts connected, the third not asked yet.
        for a in &mut s.accounts {
            a.calendar_access = a.id != "client";
        }
    }
    s
}

/// The frames' three accounts, in the order the inbox sidebar lists them.
fn accounts(s: &mut crate::settings::Settings) {
    use crate::settings::model::AccountSettings;
    if !s.accounts.is_empty() {
        return;
    }
    let acc = |id: &str, address: &str, name: &str, label: &str, color: u8, ownership: &str| AccountSettings {
        id: id.into(),
        kind: "gmail".into(),
        address: address.into(),
        name: name.into(),
        label: label.into(),
        color,
        ownership: ownership.into(),
        unified: true,
        sync_enabled: true,
        ..Default::default()
    };
    s.accounts = vec![
        acc("personal", "patrick@personal.example", "Personal", "PER", 1, "mine"),
        acc("deverge", "patrick@deverge.example", "Deverge", "DEV", 2, "mine"),
        acc("client", "patrick@client.example", "Client", "CLI", 3, "client"),
    ];
}

fn letter(account: &str, thread: &str, from: (&str, &str), subject: &str, mins: i64, class: MailClass, mail: &mut OfflineMail) -> Letter {
    mail.memory.push((account.into(), from.1.to_lowercase(), class));
    Letter::new(account, thread, &format!("{thread}-m1"), from, subject, t(mins))
}

/// The mail the design frames show (window-unified-inbox-*.png and the
/// frames built on it), as Gmail would hold it, plus the sender memory that
/// classes it. Read rows are read in Gmail; the classes come from the rules
/// pipeline at sync.
pub fn mail(scene: &str) -> OfflineMail {
    use MailClass::*;
    let mut m = OfflineMail::default();
    let mut v = vec![];
    let mut l = letter("deverge", "t-harbour", ("Harbour Legal", "contracts@harbourlegal.example"), "Signed: Services Agreement v3 — countersign by Fri", 0, Critical, &mut m);
    l.raw = Some(harbour_raw());
    l.starred = true;
    l.important = true;
    l.snippet = Some("Both parties have signed except Deverge. Please countersign by Friday 5pm AEDT.".into());
    v.push(l);
    let mut l = letter("personal", "t-google", ("Google", "no-reply@accounts.google.com"), "New sign-in on Windows", 3, Critical, &mut m);
    l.body = "A new sign-in on Windows was detected for your account.".into();
    v.push(l);
    // Rows 2–6: Sam is unread (the frame draws him at 600 in text), the rest read.
    let rows: &[(&str, &str, &str, &str, &str, &str, i64, bool)] = &[
        ("client", "t-sam", "Sam Okafor", "sam@client.example", "Re: Sprint 12 scope — one change on payments", "Thanks for the breakdown. Can we move the refund flow into the next sprint?", 29, true),
        ("personal", "t-mia", "Mia Chen", "mia@personal-friends.example", "Dinner Saturday?", "We could do the new place on Brunswick St, 7pm works for us.", 46, false),
        ("deverge", "t-xero", "Xero", "messaging@xero.example", "BAS for Oct–Dec is ready to lodge", "Your activity statement has been prepared and is ready for review.", 81, false),
        ("client", "t-github", "GitHub", "notifications@github.example", "[shop-site] Review requested on #2048", "Patrick, you have been requested to review: Simplify delivery time slots.", 60 * 24, false),
        ("deverge", "t-aws", "AWS Billing", "billing@aws.example", "Your invoice for November is available", "Total due: USD 412.88. View the invoice in the Billing and Cost Management console.", 60 * 24 + 30, false),
    ];
    for (acct, th, name, email, subject, body, mins, unread) in rows {
        let mut l = letter(acct, th, (name, email), subject, *mins, Important, &mut m);
        l.body = (*body).into();
        l.unread = *unread;
        v.push(l);
    }
    let mut l = letter("deverge", "t-linear", ("Linear", "digest@linear.example"), "Weekly digest", 120, Notification, &mut m);
    l.body = "Your weekly summary.".into();
    v.push(l);
    let mut l = letter("personal", "t-shop", ("Shop", "sale@shop.example"), "Winter sale", 150, Marketing, &mut m);
    l.body = "Up to 40% off.".into();
    v.push(l);
    if scene == "inbox" {
        // The inbox frames' Other tab reads 23: older notifications, read,
        // so the sidebar's unread counts stay as drawn.
        for n in 0..21 {
            let th = format!("t-update-{n}");
            let from = format!("updates{n}@service{n}.example");
            let mut l = letter(["deverge", "personal", "client"][n % 3], &th, ("Service update", &from), &format!("Your weekly update #{n}"), 60 * 24 * (2 + n as i64), Notification, &mut m);
            l.body = "Your weekly summary.".into();
            l.unread = false;
            v.push(l);
        }
    }
    scene_mail(scene, &mut v, &mut m);
    m.letters = v;
    m
}

/// The other frames' extra mail: the reading frame's earlier messages, the
/// lanes' threads, the Screener's new senders and the search result.
fn scene_mail(scene: &str, v: &mut Vec<Letter>, m: &mut OfflineMail) {
    use MailClass::*;
    let plain = |l: &mut Letter, body: &str| l.body = body.into();
    match scene {
        "html-mail" | "html-reading" => {
            // The newsletter, delivered as Gmail would hold it: its own raw
            // source, its own row, classed Important so it is in the list.
            let mut l = letter("deverge", "t-digest", ("Network Digest", "digest@network.example"), "You have 1 new invitation", 0, Important, m);
            l.raw = Some(html_newsletter_raw());
            v.push(l);
        }
        "reader-header" => {
            // The From Row in a narrow pane (a run-failed notification):
            // long From and To, and a Reply-To on another domain.
            let mut l = letter("client", "t-run-failed", ("Release Robot", "notifications@builds.vendor.example"), "[Acme-Corp/community-board] Run failed: Weekly link checker run", 0, Important, m);
            l.raw = Some(
                "From: Release Robot <notifications@builds.vendor.example>\r\nTo: \"Acme-Corp/community-board\" <community-board@noreply.builds.vendor.example>\r\nReply-To: Acme-Corp/community-board <community-board@noreply.other-domain.example>\r\nSubject: [Acme-Corp/community-board] Run failed: Weekly link checker run\r\nDate: Fri, 11 Dec 2026 09:41:00 +1100\r\nMessage-ID: <run-failed@fixture.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThe weekly link checker run failed on dev.\r\n"
                    .as_bytes()
                    .to_vec(),
            );
            v.push(l);
        }
        "consent" | "consent-waiting" | "consent-declined" => {
            // The consent frame's pending answer: Quarterly numbers review on Client.
            let f = &INVITES[0];
            let mut l = letter("client", "t-invite", f.from, f.subject, 0, Important, m);
            l.raw = Some(f.raw());
            v.push(l);
        }
        "invite" => {
            // A made-up Teams-style invite (an unnamed text/calendar part) and
            // a contract with a PDF: the invite chip, the list's calendar
            // icon and its paperclip (D181).
            let from = ("Organiser", "organiser@client.example");
            let mut l = letter("client", "t-invite", from, "Design sync — Thursday 10:00", 0, Important, m);
            l.raw = Some(invite_raw(from, "Design sync — Thursday 10:00", true, ""));
            v.push(l);
            let from = ("Harbour Legal", "contracts@harbourlegal.example");
            let mut l = letter("deverge", "t-agreement", from, "Agreement for your records", 3, Important, m);
            l.raw = Some(invite_raw(from, "Agreement for your records", false, "--m\r\nContent-Type: application/pdf; name=\"Agreement_signed.pdf\"\r\nContent-Disposition: attachment; filename=\"Agreement_signed.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n"));
            v.push(l);
        }
        "reader-table" => {
            // A GitHub-style table notification (name | comment | time), whose
            // comment a narrow pane squashed to a few characters a line (D176).
            let gh = include_str!("../../fini-render/tests/fixtures/github-comment-table.html");
            let from = ("octo-reviewer[bot]", "notifications@github.example");
            let mut l = letter("client", "t-gh-table", from, "Re: [example/book-store] Update a page's header photo (PR #42)", 0, Important, m);
            l.raw = Some(html_raw(from, "Re: [example/book-store] Update a page's header photo (PR #42)", gh, "gh-table"));
            v.push(l);
        }
        "dogfood-reader" => {
            // The real-app run for D166 and D167: unstyled GitHub mail, and a
            // newsletter whose images come from a loopback server
            // (`FINI_FIXTURE_IMAGES`, default http://127.0.0.1:8765), never
            // the internet.
            let gh = include_str!("../../fini-render/tests/fixtures/github-notification.html");
            m.memory.push(("client".into(), "notifications@github.example".into(), Important));
            for (n, mins) in [(1, 30), (2, 20), (3, 10)] {
                let mut l = Letter::new("client", "t-gh-notif", &format!("t-gh-notif-{n}"), ("Robin Lowe", "notifications@github.example"), "Re: [example/garden] ABC-123 new (PR #1234)", t(mins));
                l.raw = Some(html_raw(("Robin Lowe", "notifications@github.example"), "Re: [example/garden] ABC-123 new (PR #1234)", gh, &format!("gh-{n}")));
                l.unread = n == 3;
                v.push(l);
            }
            let base = std::env::var("FINI_FIXTURE_IMAGES").unwrap_or_else(|_| "http://127.0.0.1:8765".into());
            let html = format!(
                "<p>Fresh out of the oven this morning:</p><img src=\"{base}/photo.png\" width=\"320\" height=\"160\" alt=\"Loaves\"><p>See you Saturday.</p><img src=\"{base}/open.gif\" width=\"1\" height=\"1\" alt=\"\">"
            );
            let mut l = letter("personal", "t-bakery", ("Corner Bakery", "news@bakery.example"), "This week's bread", 5, Important, m);
            l.raw = Some(html_raw(("Corner Bakery", "news@bakery.example"), "This week's bread", &html, "bakery-1"));
            v.push(l);
        }
        "reading" | "reply" => {
            let earlier: &[(u8, &str, &str, &str, i64)] = &[
                (1, "Jordan — Harbour Legal", "jordan@harbourlegal.example", "Attaching v2 with the liability changes you asked for...", 5491),
                (2, "Patrick D'Orival", "patrick@deverge.example", "Thanks — happy with 9.2 if the cap is fees paid in the prior 12 months.", 5349),
                (3, "Jordan — Harbour Legal", "jordan@harbourlegal.example", "Agreed. Sending v3 through DocuSign shortly.", 4356),
            ];
            for (n, name, email, body, mins) in earlier {
                let mut l = Letter::new("deverge", "t-harbour", &format!("t-harbour-e{n}"), (name, email), "Re: Services Agreement v3", t(*mins));
                l.body = (*body).into();
                l.unread = false;
                l.inbox = *n != 2;
                v.push(l);
            }
        }
        "critical" => {
            let mut l = letter("deverge", "t-ato", ("ATO", "noreply@ato.example"), "Your BAS for Oct–Dec is due 28 Feb", 81, Critical, m);
            plain(&mut l, "Amount payable $4,812.00 · lodge via Xero");
            v.push(l);
            let mut l = letter("client", "t-sam-cr", ("Sam Okafor", "sam@client.example"), "Change request: refund flow into Sprint 12", 60 * 24, Critical, m);
            plain(&mut l, "Needs your yes/no before Thursday standup");
            v.push(l);
        }
        "notifications" => {
            let rows: &[(&str, &str, &str, &str, &str, &str, i64)] = &[
                ("client", "t-gh-review", "GitHub", "review@github.example", "Review requested: shop-site #2048", "You were requested by a teammate · 3 files", 11),
                ("deverge", "t-vercel", "Vercel", "notifications@vercel.example", "Deploy failed: my-website production", "Build error in app/layout.tsx", 39),
                ("deverge", "t-aws-inv", "AWS Billing", "invoices@aws.example", "November invoice available — USD 412.88", "", 90),
                ("client", "t-gh-ci", "GitHub", "ci@github.example", "[shop-site] CI passed on dev", "", 103),
                ("personal", "t-linear-d", "Linear", "assigned@linear.example", "3 issues assigned to you this week", "", 121),
                ("deverge", "t-sentry", "Sentry", "alerts@sentry.example", "New issue: TypeError in checkout.ts", "12 events · 4 users", 166),
            ];
            for (acct, th, name, email, subject, body, mins) in rows {
                let mut l = letter(acct, th, (name, email), subject, *mins, Notification, m);
                l.important = true;
                plain(&mut l, body);
                v.push(l);
            }
        }
        "screener" => {
            // First-time senders: no sender memory, and they arrive after the
            // first sync (new mail), so the Screener holds them.
            let rows: &[(&str, &str, &str, &str, &str, &str, i64)] = &[
                ("deverge", "t-olivia", "Olivia Park", "olivia@northwind.example", "Intro: design partnership for Q1?", "Hi Patrick — I run a small product studio in Melbourne and saw your work on Allele.", -21),
                ("personal", "t-deals", "deals@shopmail.example", "deals@shopmail.example", "48 hours only: 40% off everything", "List-Unsubscribe present · bulk sender", 26),
                ("client", "t-status", "noreply@status.example", "noreply@status.example", "Scheduled maintenance 14 Dec", "Planned maintenance window, 14 Dec 02:00–04:00 UTC.", 61),
            ];
            for (acct, th, name, email, subject, body, mins) in rows {
                let mut l = Letter::new(acct, th, &format!("{th}-m1"), (name, email), subject, t(*mins));
                plain(&mut l, body);
                m.later.push(l);
            }
        }
        "search" => {
            let mut l = letter("personal", "t-qantas", ("Qantas", "bookings@qantas.example"), "Your booking is confirmed — SYD to MEL", 4 * 60 * 24, Important, m);
            plain(&mut l, "Booking reference QF7K2P. Check in opens 24 hours before departure.");
            l.unread = false;
            l.starred = true;
            v.push(l);
        }
        _ => {}
    }
}

/// A design scene's app state without a window server (tests): the scene's
/// mail synced through the offline provider, the hub installed, its model
/// mirrored. The integration lives for the rest of the thread.
pub fn shared(scene: &str, dark: bool) -> SharedRef {
    shared_holding(scene, dark, &mail(scene))
}

fn shared_holding(scene: &str, dark: bool, mail: &OfflineMail) -> SharedRef {
    use crate::keymap::{Keymap, Platform, Preset};
    use crate::views::main::model::Shared;
    let mut s = Shared::new(crate::state::mailbox::Mailbox::empty(), Keymap::defaults(Platform::Mac, Preset::Fini));
    s.settings = settings(scene, dark);
    s.now_ms = NOW;
    s.tz_offset_min = TZ;
    crate::reader::invite::desk().borrow_mut().set_zone(melbourne());
    let shared: SharedRef = std::rc::Rc::new(std::cell::RefCell::new(s));
    sync_offline(&shared, mail);
    shared
}

/// The app with fixture invite `n` in Client's mail as thread `t-invite`,
/// for tests that click its card.
pub fn shared_with_invite(n: usize) -> SharedRef {
    let mut m = mail("inbox");
    let f = &INVITES[n];
    let mut l = letter("client", "t-invite", f.from, f.subject, 0, MailClass::Important, &mut m);
    l.raw = Some(f.raw());
    m.letters.push(l);
    shared_holding("inbox", false, &m)
}

thread_local! {
    static OFFLINE: std::cell::RefCell<Vec<Offline>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What [`sync_offline`] made. It goes with its thread, so with the test that
/// asked for it, also when that failed.
struct Offline {
    runs: Option<(tokio::runtime::Runtime, crate::integration::Integration)>,
    dir: PathBuf,
}

impl Drop for Offline {
    fn drop(&mut self) {
        // The last ones to hold the store: with them gone it is closed, and only
        // then its folder goes.
        crate::integration::runtime::uninstall();
        crate::storage::let_go();
        self.runs = None;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const OFFLINE_DIR: &str = "fini-offline-";

/// The process that made the folder `name`, if [`sync_offline`] named it.
fn made_by(name: &str) -> Option<u32> {
    let (pid, n) = name.strip_prefix(OFFLINE_DIR)?.split_once('-')?;
    let (pid, n) = (pid.parse::<u32>().ok()?, n.parse::<usize>().ok()?);
    (name == format!("{OFFLINE_DIR}{pid}-{n}")).then_some(pid)
}

/// Remove the folders in `temp` of processes that ended without doing so.
fn remove_left_behind(temp: &std::path::Path) {
    for e in std::fs::read_dir(temp).into_iter().flatten().flatten() {
        let gone = e.file_name().to_str().and_then(made_by).is_some_and(|pid| !fini_platform::process::running(pid));
        if gone && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Connect `shared`'s accounts to the offline provider holding `mail`, sync
/// them to the end on this thread, install the hub and mirror it.
pub fn sync_offline(shared: &SharedRef, mail: &OfflineMail) -> std::sync::Arc<crate::integration::Hub> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    static LEFT: std::sync::Once = std::sync::Once::new();
    // Beside the tests: there can be many, and no test waits for them.
    LEFT.call_once(|| drop(std::thread::spawn(|| remove_left_behind(&std::env::temp_dir()))));
    let dir = std::env::temp_dir().join(format!("{OFFLINE_DIR}{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&dir);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let mut integ = crate::integration::offline::integration();
    let hub = integ.hub.clone();
    let store = crate::integration::offline::open_store(&dir).expect("offline store");
    let desktop = std::sync::Arc::new(crate::attachments::desktop::RecordingDesktop::default());
    crate::storage::Storage::new(store.clone(), desktop, dir.join("Downloads")).install(Some(&hub));
    let settings = shared.borrow().settings.clone();
    crate::integration::runtime::apply_settings(&hub, &settings);
    let gmails = crate::integration::offline::connect(&settings, mail, &hub, &crate::compose::engine(shared), store);
    let mut sync_to = |want: usize| {
        for _ in 0..20 {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
            rt.block_on(integ.tick(now));
            if hub.triage.lock().unwrap().inbox.message_count() >= want {
                break;
            }
        }
    };
    sync_to(mail.letters.len());
    // New mail, after the first sync: the Screener's first-time senders.
    if !mail.later.is_empty() {
        for l in &mail.later {
            if let Some(g) = gmails.get(&fini_core::ids::AccountId::new(l.account.as_str())) {
                crate::integration::offline::deliver_letter(g, l);
            }
        }
        hub.cmds.lock().unwrap().push(crate::integration::Cmd::PollNow);
        sync_to(mail.letters.len() + mail.later.len());
    }
    crate::integration::install(hub.clone());
    crate::integration::runtime::mirror_if_changed(&hub, shared, 0);
    OFFLINE.with(|o| o.borrow_mut().push(Offline { runs: Some((rt, integ)), dir }));
    hub
}

/// Harbour Legal's message as the frame's reader shows it: the body, the
/// signed PDF (412 KB) and the headers the metadata panel parses.
pub fn harbour_raw() -> Vec<u8> {
    // Headers and body up to the PDF part, kept as a raw message (and out of
    // the .rs sources, which may not name the boundary host, REQ-PRV-38).
    let head: &[u8] = include_bytes!("../fixtures/harbour-legal.eml");
    let mut raw = head.to_vec();
    // 412 KB of filler lines standing in for the PDF.
    let line = [b'x'; 76];
    while raw.len() - head.len() < 412 * 1024 - 77 {
        raw.extend_from_slice(&line);
        raw.extend_from_slice(b"\r\n");
    }
    raw.extend_from_slice(b"\r\n--b1--\r\n");
    raw
}

/// The `html-mail` scenes' body: a synthetic designed newsletter (a centred
/// 600 px table on a tinted page, taller than the window, with buttons and a
/// remote logo), delivered as Harbour Legal's message through the offline
/// provider, for capturing how the reader draws HTML mail.
/// A single-part HTML message's raw source (the dogfood-reader scene).
/// A made-up invite of the invite card frames, as it would arrive.
pub struct InviteFixture {
    /// The panel's name in the frame, lower case.
    pub name: &'static str,
    pub account: &'static str,
    pub from: (&'static str, &'static str),
    pub subject: &'static str,
    /// The event's lines, with `{me}` for the invited address.
    pub event: &'static str,
    pub cancel: bool,
    pub to: &'static str,
    pub guests: usize,
}

pub const INVITES: [InviteFixture; 6] = [
    InviteFixture {
        name: "new",
        account: "client",
        from: ("Ava Lindqvist", "ava@northwind.example"),
        subject: "Invitation: Quarterly numbers review",
        event: "UID:quarterly\r\nSUMMARY:Quarterly numbers review\r\nDTSTART;TZID=Australia/Melbourne:20261222T150000\r\nDTEND;TZID=Australia/Melbourne:20261222T153000\r\nLOCATION:https://teams.microsoft.com/l/meetup-join/fixture",
        cancel: false,
        to: "patrick@client.example",
        guests: 5,
    },
    InviteFixture {
        name: "updated",
        account: "deverge",
        from: ("Theo Marsh", "theo@deverge.example"),
        subject: "Updated invitation: Team dinner",
        event: "UID:dinner\r\nSEQUENCE:1\r\nSUMMARY:Team dinner\r\nDTSTART;TZID=Australia/Melbourne:20261224T183000\r\nDTEND;TZID=Australia/Melbourne:20261224T210000\r\nLOCATION:Lygon St",
        cancel: false,
        to: "patrick@deverge.example",
        guests: 8,
    },
    InviteFixture {
        name: "cancelled",
        account: "client",
        from: ("Lena Okoye", "lena@harbourview.example"),
        subject: "Cancelled: Contract walkthrough",
        event: "UID:contract\r\nSEQUENCE:1\r\nSUMMARY:Contract walkthrough\r\nDTSTART;TZID=Australia/Melbourne:20261223T140000\r\nDTEND;TZID=Australia/Melbourne:20261223T150000\r\nLOCATION:https://zoom.us/j/123456789",
        cancel: true,
        to: "patrick@client.example",
        guests: 2,
    },
    InviteFixture {
        name: "consent",
        account: "personal",
        from: ("Priya Natarajan", "priya@fieldnotes.example"),
        subject: "Invitation: Roadmap planning",
        event: "UID:roadmap\r\nSUMMARY:Roadmap planning\r\nDTSTART;TZID=Australia/Melbourne:20261229T100000\r\nDTEND;TZID=Australia/Melbourne:20261229T113000\r\nX-GOOGLE-CONFERENCE:https://meet.google.com/abc-defg-hij",
        cancel: false,
        to: "patrick@personal.example",
        guests: 4,
    },
    InviteFixture {
        name: "missing",
        account: "deverge",
        from: ("Omar Haddad", "omar@suppliers.example"),
        subject: "Vendor onboarding",
        event: "UID:vendor\r\nSUMMARY:Vendor onboarding\r\nDTSTART;TZID=Australia/Melbourne:20261230T090000\r\nDTEND;TZID=Australia/Melbourne:20261230T094500\r\nLOCATION:https://teams.microsoft.com/l/meetup-join/fixture",
        cancel: false,
        to: "billing@deverge.example",
        guests: 3,
    },
    InviteFixture {
        name: "answered",
        account: "deverge",
        from: ("Kenji Abe", "kenji@studio-abe.example"),
        subject: "Invitation: Design review: onboarding",
        event: "UID:review\r\nSUMMARY:Design review: onboarding\r\nDTSTART;TZID=Australia/Melbourne:20261222T103000\r\nDTEND;TZID=Australia/Melbourne:20261222T113000\r\nX-GOOGLE-CONFERENCE:https://meet.google.com/abc-defg-hij",
        cancel: false,
        to: "patrick@deverge.example",
        guests: 6,
    },
];

impl InviteFixture {
    pub fn raw(&self) -> Vec<u8> {
        let method = if self.cancel { "CANCEL" } else { "REQUEST" };
        let guests: String = (1..self.guests).map(|n| format!("ATTENDEE;CN=Guest {n}:mailto:guest{n}@example.com\r\n")).collect();
        format!(
            "From: {0} <{1}>\r\nTo: {2}\r\nSubject: {3}\r\nDate: Fri, 11 Dec 2026 09:41:00 +1100\r\nMessage-ID: <{4}@fixture.example>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"a\"\r\n\r\n--a\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{0} has invited you to a meeting.\r\n--a\r\nContent-Type: text/calendar; charset=utf-8; method={method}\r\n\r\nBEGIN:VCALENDAR\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\n{5}\r\nORGANIZER;CN={0}:mailto:{1}\r\nATTENDEE;CN=Patrick:mailto:{2}\r\n{guests}END:VEVENT\r\nEND:VCALENDAR\r\n--a--\r\n",
            self.from.0, self.from.1, self.to, self.subject, self.name, self.event
        )
        .into_bytes()
    }

    pub fn invite(&self) -> std::rc::Rc<fini_mime::invite::Invite> {
        crate::reader::invite::of_message(&fini_mime::ParsedMessage::parse(&self.raw()), &melbourne()).expect("an invite")
    }
}

/// The frames' time zone.
pub fn melbourne() -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::get("Australia/Melbourne").expect("bundled or system zone")
}

/// The consent frame: Yes was clicked on an account without the permission.
/// `step` is `-waiting` or `-declined` for what follows Continue to Google.
fn ask_consent(model: &mut WindowModel, step: &str) {
    use crate::reader::invite::{desk, Act, Key};
    let (account, i) = (fini_core::ids::AccountId::new("client"), INVITES[0].invite());
    let who = crate::views::reader::invite::accounts(&model.shared, &account);
    desk().borrow_mut().click(&Key::new(&account, &i), &i, &who, Act::Answer(fini_mime::invite::Answer::Yes));
    if let Some(s) = desk().borrow_mut().sheet.as_mut() {
        s.step = match step {
            "-waiting" => crate::reader::invite::Step::Waiting,
            "-declined" => crate::reader::invite::Step::Declined,
            _ => s.step,
        };
    }
    crate::views::reader::invite::show_sheet(model, true);
}

/// The "Invite Card States" frame: the app's own cards ([`views::reader::invite::card`]),
/// each brought to its state through the desk, on the frame's board.
pub struct InviteBoard {
    theme: crate::theme::Theme,
    cards: Vec<(usize, crate::reader::invite::Face)>,
    accounts: Vec<crate::reader::invite::Who>,
}

impl InviteBoard {
    pub fn new(dark: bool) -> InviteBoard {
        use crate::reader::invite::{face, Desk, Done, Facts, Key, Lookup, Who};
        use fini_mime::invite::{Answer, When};
        use fini_provider::calendar::{CalendarEvent, Response};
        let zone = melbourne();
        let s = settings("inbox", dark);
        let mut sh = crate::views::main::model::Shared::new(crate::state::mailbox::Mailbox::empty(), crate::keymap::Keymap::defaults(crate::keymap::Platform::Mac, crate::keymap::Preset::Fini));
        sh.settings = s.clone();
        // Personal has not given the permission.
        let all: Vec<Who> = s.accounts.iter().map(|a| Who { id: a.account_id(), label: a.name.clone(), address: a.address.clone(), colour: a.color, granted: a.id != "personal" }).collect();
        let at = |t: &str| t.parse::<jiff::Timestamp>().expect("a time").as_millisecond();
        // Mon 21 Dec, and the morning of the 22nd for the answered card.
        let (monday, tuesday) = (at("2026-12-21T00:00:00Z"), at("2026-12-21T23:05:00Z"));
        let mut desk = Desk::default();
        let cards = INVITES
            .iter()
            .enumerate()
            .map(|(n, f)| {
                let i = f.invite();
                let account = fini_core::ids::AccountId::new(f.account);
                let key = Key::new(&account, &i);
                let event = |r| CalendarEvent { id: f.name.into(), ical_uid: i.uid.clone(), cancelled: false, me: Some((f.to.into(), r)), mine: false, link: None, imported: false, original_start_ms: None };
                let mut done = |d| desk.done(d, |_| String::new(), monday);
                let mut earlier = None;
                match f.name {
                    "new" => done(Done::Lookup { key: key.clone(), found: Lookup::Found(event(Response::NeedsAction)) }),
                    "updated" => {
                        let (s, e) = (at("2026-12-24T08:00:00Z"), at("2026-12-24T10:30:00Z"));
                        earlier = Some((When::At { ms: s, zone: None }, Some(When::At { ms: e, zone: None })));
                        done(Done::Answered { key: key.clone(), answer: Answer::Yes, start: s.to_string(), result: Ok(event(Response::Accepted)) });
                        done(Done::Lookup { key: key.clone(), found: Lookup::Found(event(Response::NeedsAction)) });
                    }
                    "cancelled" | "missing" => done(Done::Lookup { key: key.clone(), found: Lookup::Missing }),
                    "answered" => done(Done::Answered { key: key.clone(), answer: Answer::Yes, start: String::new(), result: Ok(event(Response::Accepted)) }),
                    _ => {}
                }
                let mut accounts = all.clone();
                accounts.sort_by_key(|w| w.id != account);
                let now_ms = if f.name == "answered" { tuesday } else { monday };
                let face = face(desk.entry(&key), &Facts { invite: &i, accounts: &accounts, sent_to: f.to, earlier, now_ms, zone: &zone, email: None });
                (n, face)
            })
            .collect();
        InviteBoard { theme: sh.theme(), cards, accounts: all }
    }
}

impl gpui::Render for InviteBoard {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use crate::views::reader::tx;
        use gpui::{div, px, IntoElement, ParentElement, Styled};
        let t = self.theme.clone();
        let faint = t.hsla("text.tertiary");
        let put = |x: f32, y: f32, e: gpui::AnyElement| div().absolute().left(px(x)).top(px(y)).child(e).into_any_element();
        let mut out = vec![
            put(48., 48., tx("Invite card in the reader", 20., 24., 600., t.hsla("text.primary"), false).into_any_element()),
            put(48., 78., tx("Above the body of any message with a text/calendar part. Answers go to Google Calendar, never as a silent email. Fixture data.", 13., 16., 400., t.hsla("text.secondary"), false).into_any_element()),
        ];
        let labels = ["NEW INVITE", "UPDATED", "CANCELLED", "FIRST ANSWER ON THIS ACCOUNT", "NOT IN YOUR CALENDAR", "ANSWERED"];
        for (n, face) in &self.cards {
            let f = &INVITES[*n];
            let (x, y) = ([48., 732.][n % 2], [118., 460., 802.][n / 2]);
            let h = if f.name == "missing" { 333. } else { 318. };
            let colour = self.accounts.iter().find(|a| a.id.as_str() == f.account).map_or(1, |a| a.colour);
            let stripe = crate::views::reader::invite::account_colour(&t, colour);
            let card = crate::views::reader::invite::card(&t, &format!("invite-{}", f.name), face, stripe, &self.accounts, cx, |_, _, _, _| {});
            let line = |w: f32| div().w(px(w)).h(px(8.)).rounded(px(4.)).bg(t.hsla("bg.row.hover"));
            out.push(put(
                x,
                y,
                div()
                    .w(px(660.))
                    .h(px(h))
                    .rounded(px(10.))
                    .bg(t.hsla("bg.window"))
                    .border_1()
                    .border_color(t.hsla("border.subtle"))
                    .p(px(23.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(tx(labels[*n], 11., 13., 600., faint, false))
                    .child(div().flex().flex_col().gap(px(2.)).child(tx(f.subject, 15., 18., 600., t.hsla("text.primary"), false)).child(tx(format!("{} <{}>", f.from.0, f.from.1), 12., 15., 400., faint, false)))
                    .child(card)
                    .child(div().flex().flex_col().gap(px(6.)).child(line(612.)).child(line(420.)))
                    .into_any_element(),
            ));
        }
        div().relative().size_full().bg(t.hsla("bg.sidebar")).children(out)
    }
}

/// A Teams-style invite: HTML with a join link, an unnamed `text/calendar`
/// part when `calendar`, then `extra` parts. Made up; no real invite.
fn invite_raw(from: (&str, &str), subject: &str, calendar: bool, extra: &str) -> Vec<u8> {
    let cal = if calendar { "--a\r\nContent-Type: text/calendar; charset=utf-8; method=REQUEST\r\n\r\nBEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:fixture-invite\r\nSUMMARY:Design sync\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n" } else { "" };
    let html = "<p style=\"font-size:15px\">You have been invited to a meeting.</p><p><a href=\"https://meet.example/join\">Join the meeting now</a></p><p style=\"color:#666\">Meeting ID: 123 456 789</p><p><a href=\"https://meet.example/help\">Need help?</a> | <a href=\"https://meet.example/options\">Meeting options</a></p>";
    format!(
        "From: {} <{}>\r\nTo: patrick@client.example\r\nSubject: {subject}\r\nDate: Fri, 11 Dec 2026 09:00:00 +1100\r\nMessage-ID: <{}@fixture.example>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"m\"\r\n\r\n--m\r\nContent-Type: multipart/alternative; boundary=\"a\"\r\n\r\n--a\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n{cal}--a--\r\n{extra}--m--\r\n",
        from.0,
        from.1,
        subject.len()
    )
    .into_bytes()
}

fn html_raw(from: (&str, &str), subject: &str, html: &str, id: &str) -> Vec<u8> {
    format!(
        "From: {} <{}>\r\nTo: patrick@client.example\r\nSubject: {subject}\r\nDate: Fri, 11 Dec 2026 09:00:00 +1100\r\nMessage-ID: <{id}@fixture.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n",
        from.0, from.1
    )
    .into_bytes()
}

pub fn html_newsletter_raw() -> Vec<u8> {
    include_bytes!("../fixtures/html-newsletter.eml").to_vec()
}

/// Open the metadata panel in every reader, as the frame draws it.
pub fn show_metadata() {
    for s in crate::reader::states() {
        s.borrow_mut().metadata = true;
    }
}

/// The search frame's query (window-search-results).
pub const SEARCH_QUERY: &str = "from:harbourlegal has:attachment after:2026/11/01";

/// Show the search frame's results: the query in the box and seven rows,
/// every account answered by the server.
pub fn search_results(model: &mut WindowModel) {
    use crate::search::source::{Hit, Page};
    let ids = ["t-harbour", "t-sam", "t-mia", "t-xero", "t-github", "t-aws", "t-qantas"];
    let (accounts, hits): (Vec<_>, Vec<Hit>) = {
        let s = model.shared.borrow();
        let mb = &s.mailbox;
        let accounts = mb.accounts.iter().map(|a| (a.account.id.clone(), a.name())).collect();
        let hits = ids
            .iter()
            .filter_map(|id| mb.threads.iter().find(|t| t.id.as_str() == *id))
            .map(|t| {
                let m = t.messages.last().and_then(|m| mb.messages.get(m));
                Hit {
                    account: t.account_id.clone(),
                    thread: t.id.clone(),
                    message: m.map(|m| m.id.clone()).unwrap_or_else(|| fini_core::ids::MessageId::new(format!("{}-m1", t.id.as_str()))),
                    date_ms: t.last_date_ms,
                    subject: t.subject.clone(),
                    from: m.map(|m| m.from.name.clone().unwrap_or_default()).unwrap_or_default(),
                    snippet: m.map(|m| m.snippet.clone()).unwrap_or_default(),
                }
            })
            .collect();
        (accounts, hits)
    };
    let mut merge = crate::search::merge::Merge::new(accounts.iter().map(|(a, _): &(fini_core::ids::AccountId, String)| a.clone()));
    for (a, _) in &accounts {
        let page = hits.iter().filter(|h| &h.account == a).cloned().collect();
        merge.page(a, Page { hits: page, next: None });
    }
    // The frame's footer: the local index answered too, in 84 ms overall.
    merge.local = hits.iter().filter(|h| h.thread.as_str() == "t-harbour").cloned().collect();
    model.search.text = SEARCH_QUERY.into();
    model.go(crate::state::mailbox::View::Search(SEARCH_QUERY.into()));
    crate::search::area(model, |a, w| {
        for (id, name) in &accounts {
            a.account_names.insert(id.to_string(), name.clone());
        }
        crate::search::deliver_into(a, w, SEARCH_QUERY, &merge);
        a.timings.insert(SEARCH_QUERY.into(), 84);
    });
    model.cursor = 0;
}

/// The compose-new-message frames: a new message from Deverge to Jordan
/// and Sam, with body, signature and one attachment. Returns the compose
/// window's model, sized as the frame.
pub fn compose_window(shared: &SharedRef) -> WindowModel {
    let mut viewer = WindowModel::new(shared.clone(), WindowKind::Viewer);
    viewer.view = crate::state::mailbox::View::Important;
    viewer.cursor = viewer.rows().iter().position(|r| r.thread.as_str() == "t-harbour").unwrap_or(0);
    viewer.run("fini.compose");
    let eng = crate::compose::engine(shared);
    let draft = {
        let mut e = eng.borrow_mut();
        let id = *e.hosts.values().next().expect("a composer");
        let c = e.get_mut(id).expect("composer");
        c.account = fini_core::ids::AccountId::new("deverge");
        c.from = "patrick@deverge.example".into();
        c.saved_at_ms = Some(NOW + 11 * 60_000);
        c.from_name = Some("Patrick D'Orival".into());
        c.to = "Jordan Lee <jordan@harbourlegal.example>, Sam Okafor <sam@deverge.example>".into();
        c.subject = "Re: Services Agreement v3".into();
        c.body = "Hi Jordan,\n\nCountersigned — you should have the completed envelope now. Thanks for turning 9.2 around quickly.\n\n**Next:** can you send the executed PDF to accounts@ for our records?".into();
        c.signature_html = Some("Patrick D'Orival<br>Director, Deverge Consulting".into());
        c.attachments.push(crate::compose::original::Attachment { name: "Services_Agreement_v3_countersigned.pdf".into(), mime: "application/pdf".into(), bytes: vec![0; 418 * 1024], inline_cid: None });
        c.field = crate::compose::composer::Field::To;
        c.to = crate::compose::addr::commit(&c.to);
        let mut d = crate::compose::host_draft(c);
        // The frame shows To being edited, its caret after the chips.
        d.focus = crate::state::compose::ComposeFocus::Recipients;
        d.recipients = crate::state::text::TextBuffer::new(&c.to);
        e.hosts.clear();
        e.hosts.insert(d.id, id);
        d
    };
    let mut m = WindowModel::compose_window(shared.clone(), draft);
    m.frame = Some(Frame { x: 80.0, y: 60.0, w: 821.0, h: 721.0 });
    m
}

/// The compose-reply-inline frame: a reply open at the foot of the thread
/// with the frame's sentence typed, the body focused.
pub fn open_reply(model: &mut WindowModel) {
    model.run("fini.reply");
    const BODY: &str = "Thanks Jordan — countersigned just now. Please send the executed copy to accounts@.";
    let eng = crate::compose::engine(&model.shared);
    if let Some(host) = model.compose.as_mut() {
        host.draft.body = crate::state::text::TextBuffer::new(BODY);
        host.draft.focus = crate::state::compose::ComposeFocus::Body;
        let mut e = eng.borrow_mut();
        if let Some(id) = e.hosts.get(&host.draft.id).copied() {
            if let Some(c) = e.get_mut(id) {
                c.body = BODY.into();
            }
        }
    }
}

/// The settings-signatures-and-compose frame's settings: the Compose pane
/// remembered, Deverge's two Gmail aliases seeded with their signatures.
pub fn settings_compose(s: &mut crate::settings::Settings) {
    settings_pane(s, "compose");
}

/// The settings frames: Deverge's two Gmail aliases seeded from their
/// sendAs signatures as a first sync seeds them (D174), and the pane `id`
/// remembered so Settings opens on it.
pub fn settings_pane(s: &mut crate::settings::Settings, id: &str) {
    use fini_provider::model::SendAsAlias;
    accounts(s);
    let alias = |email: &str, sig: &str, primary: bool| SendAsAlias {
        email: email.into(),
        display_name: None,
        reply_to: None,
        signature_html: Some(sig.into()),
        is_primary: primary,
        is_default: primary,
        verified: true,
    };
    s.apply_send_as(
        "deverge",
        &[
            alias("patrick@deverge.example", "<div><b>Patrick D'Orival</b></div><div>Director, Deverge Consulting</div>", true),
            alias("accounts@deverge.example", "<div><b>Deverge Accounts</b></div><div>Accounts · <a href=\"https://deverge.example\">deverge.example</a></div>", false),
        ],
    );
    // The Accounts pane opens on the first account: two addresses with the
    // names the frame shows (D183).
    if id == "accounts" {
        let named = |email: &str, name: &str, primary: bool| SendAsAlias { display_name: Some(name.into()), signature_html: None, ..alias(email, "", primary) };
        s.apply_send_as("personal", &[named("patrick@personal.example", "Pat Example", true), named("accounts@personal.example", "Example Accounts", false)]);
    }
    let ui = s.extra.entry("ui").or_insert_with(|| serde_json::Value::Object(Default::default()));
    if let Some(o) = ui.as_object_mut() {
        o.insert("settings_pane".into(), serde_json::Value::from(id));
    }
}

/// The add-account sheet in the state an onboarding frame draws (D151):
/// `picker` or `waiting` (the browser sign-in under way).
pub fn add_account(v: &mut crate::views::settings::SettingsView, state: &str) {
    let mut a = crate::accounts::AddAccount::new();
    if state == "waiting" {
        a.step = crate::accounts::Step::Waiting { account: fini_core::ids::AccountId::new("new") };
    }
    v.adding = Some(a);
}

/// Context Menus — Message Row (D150): the menu open on the second row of
/// the Important list, Done highlighted as the frame draws it.
pub fn row_menu(model: &mut WindowModel) {
    model.open_row_menu(1, (430.0, 250.0));
    if let Some(m) = model.row_menu.as_mut() {
        m.highlight = m.items.iter().position(|i| i.as_ref().is_some_and(|i| i.title == "Done"));
    }
}

/// window-empty-loading-offline-states (D149): Important emptied (Critical
/// too, so no band), then the state the panel shows: `clear`, `loading`
/// (Deverge's first sync), `offline` (six changes queued) or `auth`
/// (Client's sign-in expired, filtered to Client).
pub fn empty_list(model: &mut WindowModel, state: &str) {
    use crate::state::mailbox::{Health, View};
    let gone: std::collections::BTreeSet<_> = model.rows().into_iter().map(|r| r.thread).collect();
    let mut s = model.shared.borrow_mut();
    s.mailbox.threads.retain(|t| !gone.contains(&t.id));
    s.mailbox.touch();
    let id_of = |s: &crate::views::main::model::Shared, short: &str| s.mailbox.accounts.iter().find(|a| a.name == short || a.account.display_name == short).map(|a| a.id().clone());
    match state {
        "loading" => {
            if let Some(a) = s.mailbox.accounts.iter_mut().find(|a| a.account.display_name == "Deverge") {
                a.health = Health::FirstSync { done: 1204, total: 3880 };
            }
        }
        "offline" => {
            s.mailbox.online = false;
            if let Some(a) = id_of(&s, "Deverge") {
                for i in 0..6 {
                    let d = fini_core::triage::LabelDelta { message: fini_core::ids::MessageId::new(format!("queued-{i}")), add: Default::default(), remove: Default::default() };
                    s.mailbox.queue.push((a.clone(), d));
                }
            }
        }
        "auth" => {
            if let Some(a) = s.mailbox.accounts.iter_mut().find(|a| a.account.display_name == "Client") {
                a.health = Health::AuthExpired;
            }
            if let Some(a) = id_of(&s, "Client") {
                drop(s);
                model.filter = vec![a];
                model.view = View::Important;
                return;
            }
        }
        _ => {}
    }
    drop(s);
    model.view = View::Important;
}

/// Sync Activity (REQ-WIN-24): Deverge up to date, Client rate limited with a refused
/// label set aside, Personal in its first full sync, and the feed those cycles logged.
pub fn sync_activity(cx: &mut App) {
    use fini_core::ids::AccountId;
    use fini_platform::log::{ActivityLine, ActivityRing};
    use fini_sync::{AccountStatus, SyncState};
    use tracing::Level;
    let at = |secs_before: i64| (NOW - secs_before * 1000) as u64;
    let statuses = vec![
        (AccountId::new("deverge"), AccountStatus { state: SyncState::Ok, last_ok_ms: Some(at(12)), next_due_ms: Some(at(-48)), ..Default::default() }),
        (AccountId::new("client"), AccountStatus { state: SyncState::Syncing, catching_up: true, pending: 3, set_aside: 2, last_ok_ms: Some(at(340)), next_due_ms: Some(at(-25)), ..Default::default() }),
        (AccountId::new("personal"), AccountStatus { state: SyncState::FullResync { pages_done: 7, messages_fetched: 3_480 }, last_ok_ms: None, next_due_ms: Some(at(-1)), ..Default::default() }),
    ];
    let ring = ActivityRing::new(fini_platform::log::ACTIVITY_LINES);
    let lines: &[(i64, Level, &str, &str)] = &[
        (95, Level::INFO, "fini_sync::engine", "sync: cycle account=deverge state=ok ms=742 pending=0 set_aside=0 next_in_s=60"),
        (88, Level::INFO, "fini_app::integration", "inbox: loading messages=3480 first_load=true"),
        (79, Level::WARN, "fini_sync::engine", "sync: label refused, changes needing it set aside account=client label=fini/class/critical status=400 Invalid request"),
        (79, Level::WARN, "fini_sync::engine", "sync: outbox flushed with refusals account=client set_aside=2 of=5 labels=[\"fini/class/critical\"]"),
        (61, Level::INFO, "fini_sync::engine", "sync: cycle account=personal state=full_resync ms=2310 pending=0 set_aside=0 full_sync_fetched=3480 next_in_s=1"),
        (47, Level::INFO, "fini_app::integration", "inbox: loaded messages=3480 ms=1904 in_model=3480"),
        (35, Level::WARN, "fini_sync::engine", "sync: cycle failed account=client error=RateLimited { retry_after_ms: Some(60000) }"),
        (12, Level::INFO, "fini_sync::engine", "sync: cycle account=deverge state=ok ms=655 pending=0 set_aside=0 next_in_s=60"),
        (2, Level::INFO, "fini_sync::engine", "sync: cycle account=personal state=full_resync ms=1988 pending=0 set_aside=0 full_sync_fetched=3480 next_in_s=1"),
    ];
    for (b, level, target, text) in lines {
        ring.push(ActivityLine { at_ms: NOW - b * 1000, level: *level, target: (*target).into(), text: (*text).into() });
    }
    crate::views::activity::set_sources(cx, std::rc::Rc::new(move |_| statuses.clone()), ring);
}

/// The main window a scene shows, set up as its frame draws it: the view,
/// the cursor, the reader layout and any open overlay. The capture and the
/// parity tests both start from this.
pub fn scene_model(shared: SharedRef, scene: &str) -> WindowModel {
    let mut model = WindowModel::new(shared, WindowKind::Viewer);
    model.frame = Some(Frame { x: 80.0, y: 60.0, w: 1440.0, h: 944.0 });
    // The inbox frames show the Important tab; the Screener frame its list.
    model.view = match scene {
        "screener" => crate::state::mailbox::View::Screener,
        "critical" => crate::state::mailbox::View::Critical,
        "notifications" => crate::state::mailbox::View::Notifications,
        "raw" => crate::state::mailbox::View::Inbox,
        _ => crate::state::mailbox::View::Important,
    };
    // The thread the scene opens: the newsletter in the html-mail scenes,
    // else Harbour Legal.
    let open = match scene {
        "html-mail" | "html-reading" => "t-digest",
        "reader-header" => "t-run-failed",
        "reader-table" => "t-gh-table",
        "invite" | "consent" | "consent-waiting" | "consent-declined" => "t-invite",
        _ => "t-harbour",
    };
    if matches!(scene, "reading" | "reply" | "html-reading") {
        // Reader Off (stacked) with the thread open full width.
        model.layout.reader = crate::state::layout::ReaderPosition::Off;
        model.cursor = model.rows().iter().position(|r| r.thread.as_str() == open).unwrap_or(0);
        model.stacked_open = true;
        model.focus = crate::views::main::model::Pane::Reader;
    }
    if matches!(scene, "html-mail" | "reader-header" | "reader-table" | "invite" | "consent" | "consent-waiting" | "consent-declined") {
        model.cursor = model.rows().iter().position(|r| r.thread.as_str() == open).unwrap_or(0);
    }
    if let Some(step) = scene.strip_prefix("consent") {
        ask_consent(&mut model, step);
    }
    if scene.starts_with("calendar") {
        show_calendar(&model.shared, if scene.starts_with("calendar-month") { calendar_month() } else { calendar_agendas() });
        model.view = crate::state::mailbox::View::Calendar;
    }
    if scene == "calendar-detail" {
        open_event(&mut model);
    }
    if matches!(scene, "calendar-week" | "calendar-from-week" | "calendar-past-day") {
        use crate::calendar::area::{CalendarArea, Mode};
        crate::areas::with_area(&mut model, |a: &mut CalendarArea, w| {
            // The frame of a day that has passed comes from Month.
            a.turn(w, if scene == "calendar-past-day" { Mode::Month } else { Mode::Week });
            let past = jiff::civil::date(2026, 12, 17);
            let day = a.page(w).and_then(|p| p.book.days.iter().position(|d| d.date == past));
            if let Some(day) = day.filter(|_| scene == "calendar-past-day") {
                a.open_day(w, day);
            }
        });
    }
    if scene == "calendar-from-week" {
        open_event(&mut model);
    }
    if scene.starts_with("calendar-month") {
        use crate::calendar::area::{CalendarArea, Mode};
        crate::areas::with_area(&mut model, |a: &mut CalendarArea, w| {
            a.turn(w, Mode::Month);
            if let Some(p) = a.page(w).filter(|_| scene == "calendar-month-card") {
                a.open_card(w, p.today);
            }
        });
    }
    if scene == "search" {
        search_results(&mut model);
    }
    if scene == "menu" {
        row_menu(&mut model);
    }
    if let Some(state) = scene.strip_prefix("empty-") {
        empty_list(&mut model, state);
    }
    if scene == "reply" {
        open_reply(&mut model);
    }
    // The palette and shortcut frames: open over the Important list, the
    // palette with a query typed in (Snooze is unshipped in M1, so not the frame's "snooze").
    if scene == "palette" {
        model.run("fini.palette");
        model.palette_type("go to");
    }
    if scene == "shortcuts" {
        model.run("fini.shortcuts");
    }
    if matches!(scene, "screener" | "notifications") {
        // The cursor on the first new sender, below the Critical band's rows.
        model.cursor = model.rows().iter().position(|r| !r.critical_band).unwrap_or(0);
    }
    model
}

/// Open readers as the scene's frame draws them: with the metadata panel
/// showing (a late toggle may never be drawn), or the raw source frame's raw
/// view. Returns whether the scene shows the raw view.
pub fn prepare_reader(scene: &str) -> bool {
    let raw = scene == "raw";
    // The html-mail scenes show the body with no metadata panel over it.
    let html = matches!(scene, "html-mail" | "html-reading" | "reader-header" | "reader-table" | "invite" | "consent" | "consent-waiting" | "consent-declined");
    crate::reader::configure(|s| if raw { s.raw_on_open = true } else if !html { s.metadata_on_open = true });
    raw || html
}

/// Once sync has brought in all `letters` messages and the mirror has run,
/// open the scene's window and capture it once it has painted, then quit.
pub fn run(cx: &mut App, shared: SharedRef, req: CaptureRequest, letters: usize) {
    cx.spawn(async move |cx| {
        for _ in 0..200 {
            let synced = crate::integration::hub().is_some_and(|h| h.triage.lock().unwrap().inbox.message_count() >= letters);
            if synced {
                break;
            }
            cx.background_executor().timer(Duration::from_millis(50)).await;
        }
        let _ = cx.update(|cx| {
            if let Some(h) = crate::integration::hub() {
                crate::integration::runtime::mirror_if_changed(&h, &shared, 0);
            }
            open_scene(cx, shared, req)
        });
    })
    .detach();
}

/// Open the scene's window and capture it once it has painted, then quit.
fn open_scene(cx: &mut App, shared: SharedRef, req: CaptureRequest) {
    if let Some(state) = req.scene.strip_prefix("add-") {
        // onboarding frames (D151): Settings › Accounts with the add sheet open.
        settings_pane(&mut shared.borrow_mut().settings, "accounts");
        crate::views::settings::open(cx);
        // The window opens on a later turn of the loop: open the sheet then.
        let state = state.to_string();
        cx.spawn(async move |cx| {
            for _ in 0..40 {
                cx.background_executor().timer(Duration::from_millis(25)).await;
                let done = cx
                    .update(|cx| match crate::views::settings::window(cx) {
                        Some(w) => w
                            .update(cx, |v, _, cx| {
                                add_account(v, &state);
                                cx.notify();
                            })
                            .is_ok(),
                        None => false,
                    });
                if done {
                    break;
                }
            }
        })
        .detach();
        cx.activate(true);
        return capture_after(cx, req, false);
    }
    if req.scene == "settings" || req.scene.starts_with("settings-") {
        let id = req.scene.strip_prefix("settings-").unwrap_or("compose").to_string();
        settings_pane(&mut shared.borrow_mut().settings, &id);
        crate::views::settings::open(cx);
        cx.activate(true);
        return capture_after(cx, req, false);
    }
    if req.scene == "sync-activity" {
        sync_activity(cx);
        crate::views::activity::open(cx, None);
        cx.activate(true);
        return capture_after(cx, req, false);
    }
    if req.scene == "compose" {
        let model = compose_window(&shared);
        crate::app::open_main(cx, model, "design capture").detach();
        cx.activate(true);
        return capture_after(cx, req, false);
    }
    let model = scene_model(shared, &req.scene);
    // No metadata panel for the raw and html-mail scenes.
    let no_panel = prepare_reader(&req.scene);
    crate::app::open_main(cx, model, "design capture").detach();
    cx.activate(true);
    capture_after(cx, req, !no_panel);
}

/// Wait for the window to paint, capture it, then quit.
fn capture_after(cx: &mut App, req: CaptureRequest, metadata: bool) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(1000)).await;
        let _ = cx.update(|cx| {
            if metadata {
                show_metadata();
            }
            cx.refresh_windows();
        });
        if req.stay {
            return;
        }
        cx.background_executor().timer(Duration::from_millis(1500)).await;
        let _ = cx.update(|cx| {
            let n = fini_platform::capture::own_window_numbers();
            let r = match n.first() {
                Some(&w) => fini_platform::capture::capture_window(w, &req.out).map_err(|e| e.to_string()),
                None => Err("no window to capture".into()),
            };
            match r {
                Ok(()) => eprintln!("fini: captured {} ({}) to {}", req.scene, if req.dark { "dark" } else { "light" }, req.out.display()),
                Err(e) => eprintln!("fini: capture failed: {e}"),
            }
            cx.quit();
        });
    })
    .detach();
}

/// 10:05 on Tuesday 22 December 2026 in Melbourne: the calendar frames' time.
pub const CALENDAR_NOW: i64 = 1_797_894_300_000;

/// The events the calendar frames draw, by account.
pub fn calendar_agendas() -> Vec<(&'static str, crate::calendar::agenda::Agenda)> {
    agendas(false)
}

/// The same with all of the frame "Calendar — Month": the frames of Agenda have
/// no more days than theirs.
pub fn calendar_month() -> Vec<(&'static str, crate::calendar::agenda::Agenda)> {
    agendas(true)
}

fn agendas(whole: bool) -> Vec<(&'static str, crate::calendar::agenda::Agenda)> {
    use crate::calendar::agenda::{Agenda, Outcome, Part, Range, Read};
    use fini_provider::calendar::{CalendarInfo, Event, Guest, Person, Response, When};
    use Response::*;
    // `22`, or `01-03` in another month than December.
    let full = |s: &str| match s.split_once('-') {
        Some((month, day)) => format!("{}-{month}-{day}", if month == "01" { 2027 } else { 2026 }),
        None => format!("2026-12-{s}"),
    };
    let at = |s: &str| format!("{}:00+11:00", full(s)).parse::<jiff::Timestamp>().expect("a time").as_millisecond();
    let guest = |name: &str, answer, organizer, me| Guest { person: Person { name: name.into(), address: format!("{}@example.test", name.to_lowercase().replace(' ', ".")) }, answer, organizer, optional: false, me };
    // (title, from, to, place, join, organiser and the user's answer, guests)
    type Row<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str, Option<(&'a str, Response)>, usize);
    let event = |(title, from, to, place, join, by, guests): Row| Event {
        id: format!("{title} {from}"),
        ical_uid: format!("{title}@example.test"),
        series: None,
        when: match from.contains('T') {
            false => When::Days { from: full(from), to: full(to) },
            true => When::At { start_ms: at(from), end_ms: at(to), zone: None },
        },
        title: title.into(),
        location: place.into(),
        description: String::new(),
        organizer: by.map_or(Person::default(), |(n, _)| guest(n, Accepted, true, false).person),
        mine: by.is_none(),
        guests: match by {
            Some((n, answer)) => vec![guest(n, Accepted, true, false), guest("Patrick", answer, false, true)],
            None => (0..guests).map(|n| guest(&format!("Guest {n}"), Accepted, false, n == 0)).collect(),
        },
        guests_omitted: false,
        join: (!join.is_empty()).then(|| (join.into(), "https://meet.example.test/room".into())),
        link: None,
    };
    let calendar = |id: &str, primary: bool| CalendarInfo { id: id.into(), name: id.into(), primary, owned: primary, shown: true };
    // The days before today are of a month, as Week and Month read them.
    // `more`: what only the frame of the month has, `ahead` within Agenda's days.
    let agenda = |own: &[Row], team: &[Row], past: &[Row], more: &[Row], ahead: &[Row]| {
        let (more, ahead) = if whole { (more, ahead) } else { (&[][..], &[][..]) };
        let (own, past) = ([own, ahead].concat(), [past, more].concat());
        let part = |id: &str, rows: &[Row]| Part::new(Range::Near, id, Read { read_ms: CALENDAR_NOW - 7 * 60_000, to_ms: i64::MAX, events: std::sync::Arc::new(rows.iter().map(|r| event(*r)).map(|mut e| { if e.title.starts_with("Design review") { design_review(&mut e) } e }).collect()) }, None);
        let mut a = Agenda::default();
        a.take(Outcome { calendars: Some(vec![calendar("primary", true), calendar("team", false)]), reads: vec![part("primary", &own), part("team", team)], failed: None }, CALENDAR_NOW);
        let months = [(12, "2026-12-01", "2027-01-01"), (11, "2026-11-01", "2026-12-01")];
        for ((nr, from, to), id) in months.into_iter().take(if whole { 2 } else { 1 }).flat_map(|m| [(m, "primary"), (m, "team")]) {
            use crate::calendar::months::{Came, Month};
            let edge = |s: &str| s.parse::<jiff::Timestamp>().expect("a time").as_millisecond();
            let events = std::sync::Arc::new(past.iter().filter(|r| id == "primary" && r.1.starts_with("11-") == (nr == 11)).map(|r| fini_provider::calendar::Brief::of(&event(*r))).collect());
            let month = Month { read_ms: CALENDAR_NOW, from_ms: edge(&format!("{from}T00:00:00+11:00")), to_ms: edge(&format!("{to}T00:00:00+11:00")), events };
            a.months.take(Came { key: (jiff::civil::date(2026, nr, 1), id.into()), month: Some(month), at: CALENDAR_NOW });
        }
        a
    };
    vec![
        ("personal", agenda(&[("Lunch with Mia", "22T13:00", "22T14:00", "Brunswick St", "", None, 0), ("Dentist", "22T16:30", "22T17:00", "Carlton Dental", "", None, 0)], &[], &[("Gym with Ana", "21T17:30", "21T18:30", "", "", None, 0)], &[
                ("Book club", "01T18:00", "01T19:00", "", "", None, 0),
                ("Lunch with Mia", "03T13:00", "03T14:00", "", "", None, 0),
                ("Brunch, Ana", "06T10:30", "06T11:30", "", "", None, 0),
                ("Physio", "09T17:00", "09T17:30", "", "", None, 0),
                ("Mia's birthday", "12", "13", "", "", None, 0),
            ], &[
                ("New Year's Eve", "31T20:00", "31T23:00", "", "", None, 0),
                ("New Year's Day", "01-01", "01-02", "", "", None, 0),
                ("Beach, Ana", "01-03T11:00", "01-03T13:00", "", "", None, 0),
            ])),
        (
            "deverge",
            agenda(
                &[
                    ("Standup", "22T09:00", "22T09:30", "", "Google Meet", None, 6),
                    ("Design review: onboarding", "22T10:30", "22T11:30", "", "Google Meet", Some(("Kenji Abe", Accepted)), 0),
                    ("Standup", "23T09:00", "23T09:30", "", "Google Meet", None, 0),
                    ("Team dinner", "24T19:00", "24T21:30", "Lygon St", "", Some(("Theo Marsh", NeedsAction)), 0),
                ],
                &[("Sam Ortiz — annual leave", "22", "23", "", "", None, 0), ("Office closed", "24", "25", "", "", None, 0)],
                &[
                    ("Standup", "17T09:00", "17T09:30", "", "Google Meet", None, 6),
                    ("Team lunch", "17T12:30", "17T13:30", "Lygon St", "", None, 0),
                    ("Standup", "21T09:00", "21T09:30", "", "Google Meet", None, 6),
                    ("Sprint planning", "21T10:00", "21T11:00", "", "", None, 0),
                ],
                &[
                    ("Standup", "11-30T09:00", "11-30T09:30", "", "", None, 0),
                    ("Standup", "01T09:00", "01T09:30", "", "", None, 0),
                    ("Standup", "02T09:00", "02T09:30", "", "", None, 0),
                    ("Standup", "03T09:00", "03T09:30", "", "", None, 0),
                    ("Demo", "04T15:00", "04T16:00", "", "", None, 0),
                    ("Standup", "07T09:00", "07T09:30", "", "", None, 0),
                    ("Sprint planning", "07T10:00", "07T11:00", "", "", None, 0),
                    ("Standup", "08T09:00", "08T09:30", "", "", None, 0),
                    ("Standup", "09T09:00", "09T09:30", "", "", None, 0),
                    ("Standup", "10T09:00", "10T09:30", "", "", None, 0),
                    ("Hiring sync", "10T14:00", "10T14:30", "", "", None, 0),
                    ("Standup", "14T09:00", "14T09:30", "", "", None, 0),
                    ("Retro", "14T10:00", "14T11:00", "", "", None, 0),
                    ("Standup", "15T09:00", "15T09:30", "", "", None, 0),
                    ("Standup", "16T09:00", "16T09:30", "", "", None, 0),
                ],
                &[("Year-end numbers", "30T10:00", "30T11:00", "", "", None, 0)],
            ),
        ),
        (
            "client",
            agenda(
                &[
                    ("Northwind weekly sync", "22T11:00", "22T11:45", "", "Teams meeting", None, 0),
                    ("Quarterly numbers review", "22T15:00", "22T15:30", "", "Teams meeting", Some(("Ava Lindqvist", NeedsAction)), 0),
                    ("Contract walkthrough", "23T14:00", "23T15:00", "", "Zoom", Some(("Lena Okoye", Tentative)), 0),
                ],
                &[],
                &[],
                &[
                    ("Budget call", "11-30T14:00", "11-30T14:30", "", "", None, 0),
                    ("Northwind kickoff", "03T11:00", "03T12:00", "", "", None, 0),
                    ("Northwind weekly", "08T11:00", "08T11:45", "", "", None, 0),
                    ("Contract terms", "10T16:00", "10T17:00", "", "", None, 0),
                    ("Northwind weekly", "15T11:00", "15T11:45", "", "", None, 0),
                    ("Quarter close", "18T10:00", "18T11:00", "", "", None, 0),
                ],
                &[],
            ),
        ),
    ]
}

/// The frame "Calendar — Event Detail": the next event, open.
fn open_event(m: &mut crate::views::main::model::WindowModel) {
    use crate::calendar::{answers, detail};
    use fini_mime::invite::Answer;
    m.run("fini.calendar.open");
    let account = fini_core::AccountId::new("deverge");
    let uid = "Design review: onboarding@example.test";
    let key = crate::reader::invite::Key { account: account.clone(), uid: uid.into(), instance: String::new() };
    answers::forget(&account);
    crate::reader::invite::desk().borrow_mut().entry(&key).remembered.set(Answer::Yes, CALENDAR_NOW - 24 * 60 * 60_000, true);
    detail::take_wanted();
    detail::looked((account, uid.into()), Some(fini_core::ids::ThreadId::new("invite")));
}

/// The frames' event with all that the detail shows.
fn design_review(e: &mut fini_provider::calendar::Event) {
    use fini_provider::calendar::{Guest, Person, Response::*, When};
    let person = |name: &str, address: &str| Person { name: name.into(), address: address.into() };
    let kenji = person("Kenji Abe", "kenji@studio-abe.example");
    let guest = |person: Person, answer, me: bool| Guest { organizer: person.name == "Kenji Abe", person, answer, optional: false, me };
    let other = |name: &str, answer| guest(person(name, &format!("{}@example.test", name.to_lowercase().replace(' ', "."))), answer, false);
    e.guests = vec![guest(kenji.clone(), Accepted, false), guest(person("Patrick", "patrick@example.test"), Accepted, true), other("Sam Ortiz", Declined), other("Lena Okoye", Tentative), other("Priya Natarajan", Accepted), other("Theo Marsh", NeedsAction)];
    e.organizer = kenji;
    e.location = "Level 3, 12 Example Lane, Fitzroy".into();
    e.join = Some(("Google Meet".into(), "https://meet.google.com/abc-defg-hij".into()));
    e.description = "Walk through the new onboarding flow end to end: sign-up, first sync, the empty inbox. Bring questions on the consent screens. Notes doc is linked in the invite.".into();
    if let When::At { zone, .. } = &mut e.when {
        *zone = Some("Asia/Tokyo".into());
    }
}

/// Put `agendas` on screen as the calendar loop does, at the frames' time.
pub fn show_calendar(shared: &SharedRef, agendas: Vec<(&'static str, crate::calendar::agenda::Agenda)>) {
    use crate::calendar::{book, live};
    let mut s = shared.borrow_mut();
    (s.now_ms, s.live_clock) = (CALENDAR_NOW, false);
    for a in &mut s.settings.accounts {
        a.calendar_access = true;
    }
    crate::reader::invite::desk().borrow_mut().set_zone(melbourne());
    let of = |a: &fini_core::AccountId| agendas.iter().find(|(id, _)| *id == a.as_str()).map(|(_, x)| x.clone());
    let with = live::accounts(&s.settings).into_iter().map(|a| (a.clone(), of(&a.id).unwrap_or_default())).collect();
    let (with, today, declined): (Vec<_>, _, _) = (with, book::date(CALENDAR_NOW, &melbourne()), s.settings.calendar.show_declined);
    live::publish_wide(Some(std::sync::Arc::new(book::Book::wide(with.clone(), melbourne(), today, declined, live::week_start(&s.settings)))));
    live::publish(std::sync::Arc::new(book::Book::new(with, melbourne(), today, declined)));
    live::set_status(live::states(&s.settings, |a| of(a)?.read_at(), |_| 0, |_| None, |_| Default::default()));
}

/// The frame "Calendar — Week and Month States": Week and Month in a narrow
/// window, and a full day's card, at the frame's places.
pub struct WeekMonthBoard {
    week: gpui::Entity<crate::views::main::MainView>,
    month: gpui::Entity<crate::views::main::MainView>,
}

impl WeekMonthBoard {
    pub fn new(shared: &SharedRef, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> WeekMonthBoard {
        use crate::calendar::area::{CalendarArea, Mode};
        use gpui::AppContext;
        let mut of = |mode: Mode| {
            let mut model = scene_model(shared.clone(), "calendar-month");
            crate::areas::with_area(&mut model, |a: &mut CalendarArea, w| a.turn(w, mode));
            cx.new(|cx| crate::views::main::MainView::new(model, None, window, cx))
        };
        WeekMonthBoard { week: of(Mode::Week), month: of(Mode::Month) }
    }
}

impl gpui::Render for WeekMonthBoard {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use crate::views::{calendar, probe::Probe, reader::tx};
        use gpui::{div, px, IntoElement, ParentElement, Styled};
        let t = self.month.read(cx).model.shared.borrow().theme();
        let line = t.hsla("border.subtle");
        let mut out = vec![];
        for (view, x) in [(&self.week, 48.), (&self.month, 532.)] {
            let pane = view.update(cx, |v, cx| calendar::pane(v, &t, 460., cx));
            let bar = div().h(px(39.)).flex_none().bg(t.hsla("bg.sidebar")).border_b_1().border_color(line).pl(px(70.)).flex().items_center();
            let bar = bar.child(tx("  Calendar", 13., 16., 600., t.hsla("text.primary"), false));
            let window = div().absolute().left(px(x)).top(px(96.)).w(px(460.)).h(px(742.)).overflow_hidden().rounded(px(10.)).border_1().border_color(line).bg(t.hsla("bg.window")).flex().flex_col();
            out.push(window.child(bar).child(div().flex_1().min_h_0().child(pane)).into_any_element());
        }
        let card = self.month.update(cx, |v, cx| calendar::month::todays_card(v, cx));
        out.push(div().absolute().left(px(1032.)).top(px(96.)).children(card).into_any_element());
        let title = tx("Week and Month: narrow window, and a full day", 20., 24., 600., t.hsla("text.primary"), false).probe("cal-board-title");
        div().relative().size_full().bg(t.hsla("bg.window")).child(div().absolute().left(px(48.)).top(px(44.)).child(title)).children(out)
    }
}

/// The frame "Calendar — States": the view's own panels and its narrow pane,
/// at the frame's places.
pub struct CalendarBoard {
    main: gpui::Entity<crate::views::main::MainView>,
}

impl CalendarBoard {
    pub fn new(shared: &SharedRef, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> CalendarBoard {
        use gpui::AppContext;
        let shared = shared.clone();
        CalendarBoard { main: cx.new(|cx| crate::views::main::MainView::new(scene_model(shared, "calendar"), None, window, cx)) }
    }
}

impl gpui::Render for CalendarBoard {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use crate::calendar::area::Panel;
        use crate::views::{calendar, probe::Probe, reader::tx};
        use gpui::{div, px, InteractiveElement, IntoElement, ParentElement, Styled};
        let t = self.main.read(cx).model.shared.borrow().theme();
        let names = |n: &[&str]| n.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let panels = [
            Panel::Empty { names: names(&["Personal", "Deverge", "Client"]) },
            Panel::Loading { name: "Deverge".into(), fetched: 42, others: true },
            Panel::Offline { as_of: Some(CALENDAR_NOW - 7 * 60_000), waiting: 1, attempt: Default::default() },
            Panel::Connect { account: fini_core::AccountId::new("client"), name: "Client".into(), connected: names(&["Personal", "Deverge"]) },
        ];
        let line = t.hsla("border.subtle");
        let put = |x: f32, y: f32, w: f32, h: f32| div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h)).overflow_hidden().rounded(px(10.)).border_1().border_color(line);
        let (panels, pane) = self.main.update(cx, |v, cx| (panels.map(|p| calendar::panel(&t, &p, CALENDAR_NOW, cx)), calendar::pane(v, &t, 460., cx)));
        let mut out = vec![];
        for (n, p) in panels.into_iter().enumerate() {
            // Each kind of panel by itself, for the selectors.
            let sel = ["empty", "loading", "offline", "connect"][n];
            let at = put([48., 490.][n % 2], [96., 479.][n / 2], 418., 359.);
            out.push(at.bg(t.hsla("bg.sidebar")).debug_selector(move || format!("cal-state-{sel}")).child(p).into_any_element());
        }
        let bar = div().h(px(39.)).flex_none().bg(t.hsla("bg.sidebar")).border_b_1().border_color(line).pl(px(70.)).flex().items_center();
        let bar = bar.child(tx("  Calendar", 13., 16., 600., t.hsla("text.primary"), false));
        out.push(put(932., 96., 460., 742.).bg(t.hsla("bg.window")).flex().flex_col().child(bar).child(div().flex_1().min_h_0().child(pane)).into_any_element());
        let title = tx("Calendar states", 20., 24., 600., t.hsla("text.primary"), false).probe("cal-states-title");
        div().relative().size_full().bg(t.hsla("bg.window")).child(div().absolute().left(px(48.)).top(px(48.)).child(title)).children(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// The sample mailbox's folder goes with its test, whose store is closed by then,
    /// also when the test fails.
    #[test]
    fn a_sample_mailbox_goes_with_its_test() {
        for fails in [false, true] {
            let (tell, told) = mpsc::channel();
            let test = std::thread::spawn(move || {
                let _first = shared("inbox", false);
                let first = crate::storage::installed().unwrap().store;
                let _second = shared("inbox", false);
                let second = crate::storage::installed().unwrap().store;
                let made = [first, second].map(|s| (s.paths().db(), std::sync::Arc::downgrade(&s)));
                assert!(made.iter().all(|(db, _)| db.exists()));
                tell.send(made).unwrap();
                if fails {
                    std::panic::resume_unwind(Box::new("the test fails"));
                }
            });
            assert_eq!(test.join().is_err(), fails);
            for (db, store) in told.recv().unwrap() {
                assert_eq!(store.strong_count(), 0, "the store is closed");
                let dir = db.ancestors().nth(3).unwrap();
                assert_eq!(made_by(dir.file_name().unwrap().to_str().unwrap()), Some(std::process::id()));
                assert!(!dir.exists(), "{dir:?}");
            }
        }
    }

    /// The store is closed by the time its folder goes, not at some later moment of
    /// the thread's end: here the thread goes on.
    #[test]
    fn a_sample_mailbox_closes_its_store_before_its_folder_goes() {
        let app = shared("inbox", false);
        let (db, store) = {
            let s = crate::storage::installed().unwrap().store;
            (s.paths().db(), std::sync::Arc::downgrade(&s))
        };
        assert!(db.exists() && store.strong_count() > 0);
        drop(app);
        drop(OFFLINE.take());
        assert_eq!(store.strong_count(), 0, "nothing holds the store");
        assert!(!db.exists());
    }

    /// Only folders of processes that are gone are removed, and only those named as
    /// [`sync_offline`] names them.
    #[test]
    fn what_a_process_left_behind_goes_at_the_next_start() {
        let mut ended = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        ended.wait().unwrap();
        let (gone, runs) = (ended.id(), std::process::id());
        let temp = tempfile::tempdir().unwrap();
        let at = |name: &str| temp.path().join(name);
        let left = [format!("fini-offline-{gone}-0"), format!("fini-offline-{gone}-12")];
        let stay = [
            format!("fini-offline-{runs}-0"),
            format!("fini-offline-{gone}"),
            format!("fini-offline-{gone}-"),
            format!("fini-offline-{gone}-x"),
            format!("fini-offline-{gone}-1-2"),
            format!("fini-offline-{gone}-01"),
            format!("fini-offline-+{gone}-1"),
            format!("fini-offline-{gone}-1.bak"),
            format!("my-fini-offline-{gone}-1"),
            format!("fini-settings-{gone}-1"),
        ];
        for d in left.iter().chain(&stay) {
            std::fs::create_dir_all(at(d).join("offline/data")).unwrap();
        }
        // A file and a link of such a name: neither is a folder Fini made.
        let (file, link) = (format!("fini-offline-{gone}-7"), format!("fini-offline-{gone}-8"));
        std::fs::write(at(&file), b"x").unwrap();
        std::os::unix::fs::symlink(at(&stay[0]), at(&link)).unwrap();

        remove_left_behind(temp.path());
        for d in &left {
            assert!(!at(d).exists(), "{d} is left");
        }
        for d in &stay {
            assert!(at(d).join("offline/data").is_dir(), "{d} is gone");
        }
        assert!(at(&file).is_file() && at(&link).is_symlink());
    }
}
