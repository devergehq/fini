//! Invite cards end to end (REQ-ATT-22, REQ-ATT-23, REQ-ATT-41, REQ-PRV-31):
//! the live offline path with an in-memory calendar, driven by clicks. No
//! network, no real account, no real send.

use fini_app::design_capture::{self as dc, INVITES};
use fini_app::compose::store::MemoryStore;
use fini_app::integration::offline::OfflineCalendar;
use fini_app::reader::invite::{self, desk, face, Act, Button, Entry, Face, Facts, Lookup, Who};
use fini_app::views::main::model::SharedRef;
use fini_app::views::main::MainView;
use fini_core::ids::AccountId;
use fini_core::HumanCaller;
use fini_mime::invite::When;
use fini_provider::calendar::{CalendarError, CalendarEvent, Consent, Response};
use gpui::{px, size, Modifiers, TestAppContext, VisualTestContext};
use fini_app::integration::runtime::UiLoop;
use std::sync::Arc;
use std::time::Duration;

fn event(uid: &str, me: &str, r: Response) -> CalendarEvent {
    CalendarEvent { id: format!("e-{uid}"), ical_uid: uid.into(), cancelled: false, me: Some((me.into(), r)), mine: false, link: None, imported: false, original_start_ms: None }
}

struct Rig<'a> {
    vcx: &'a mut VisualTestContext,
    shared: SharedRef,
    cal: Arc<OfflineCalendar>,
    ui: UiLoop,
    view: gpui::Entity<MainView>,
}

/// The reader showing fixture invite `n` in Client's mail, with `cal` as Client's calendar.
fn open<'a>(cx: &'a mut TestAppContext, n: usize, cal: OfflineCalendar) -> Rig<'a> {
    fini_app::compose::install_human(HumanCaller::for_tests());
    let shared = dc::shared_with_invite(n);
    let cal = Arc::new(cal);
    fini_app::integration::hub().unwrap().calendars.lock().unwrap().insert(AccountId::new("client"), cal.clone());
    let s2 = shared.clone();
    cx.update(|cx| fini_app::app::init(cx, s2));
    dc::prepare_reader("invite");
    let s3 = shared.clone();
    let handle = cx.add_window(move |window, cx| MainView::new(dc::scene_model(s3, "invite"), None, window, cx));
    let view = handle.root(cx).unwrap();
    let vcx = Box::leak(Box::new(VisualTestContext::from_window(handle.into(), cx)));
    vcx.simulate_resize(size(px(1440.), px(944.)));
    vcx.run_until_parked();
    let ui = UiLoop::new(fini_app::integration::hub().unwrap(), shared.clone());
    let mut r = Rig { vcx, shared, cal, ui, view };
    r.settle();
    r
}

impl Rig<'_> {
    /// Let the I/O runtime finish what was asked and the UI take it.
    fn settle(&mut self) {
        for _ in 0..12 {
            crate::calendar_view::work_done();
            self.vcx.executor().advance_clock(Duration::from_millis(60));
            self.vcx.run_until_parked();
            self.pass();
        }
    }
    /// A pass of the app's UI loop: it draws the window only if it has to.
    fn pass(&mut self) -> bool {
        let drew = gpui::TestAppContext::update(self.vcx, |cx| self.ui.pass(cx, 0));
        self.vcx.run_until_parked();
        drew
    }
    /// Pass until there is nothing to do, and see that the window is then left alone.
    fn idle(&mut self) {
        self.settle();
        for _ in 0..5 {
            assert!(!self.pass(), "an idle window is left alone");
        }
    }
    fn click(&mut self, sel: &'static str) {
        let b = self.vcx.debug_bounds(sel).unwrap_or_else(|| panic!("`{sel}` is not drawn"));
        self.vcx.simulate_click(b.center(), Modifiers::default());
        self.settle();
    }
    /// The commands run so far.
    fn ran(&mut self) -> String {
        self.view.read_with(self.vcx, |v, _| format!("{:?}", v.model.ran))
    }
    fn key(&mut self, k: &'static str) {
        self.vcx.simulate_keystrokes(k);
        self.vcx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(k).unwrap() });
        self.settle();
    }
    fn drawn(&mut self, sel: &'static str) -> bool {
        self.vcx.debug_bounds(sel).is_some()
    }
    fn calls(&self) -> Vec<String> {
        self.cal.calls.lock().unwrap().clone()
    }
    fn entry(&self, n: usize) -> Entry {
        desk().borrow_mut().entry(&invite::Key::new(&AccountId::new("client"), &INVITES[n].invite())).clone()
    }
    fn sends(&self) -> usize {
        fini_app::compose::engine(&self.shared).borrow().sends.len()
    }
}

#[gpui::test]
fn att_23_opening_an_invite_only_looks_and_yes_is_one_patch(cx: &mut TestAppContext) {
    let mut r = open(cx, 0, OfflineCalendar::new(true, vec![event("quarterly", "patrick@client.example", Response::NeedsAction)]));
    assert_eq!(r.calls(), ["list quarterly"], "opening the message writes nothing");
    r.click("invite-0-button-0");
    assert_eq!(r.calls(), ["list quarterly", "answer e-quarterly patrick@client.example accepted"]);
    assert_eq!(r.entry(0).remembered.answer(), Some(fini_mime::invite::Answer::Yes));
    assert_eq!(r.sends(), 0, "no mail is sent");
    // Change answer folds the three out; No replaces Yes.
    r.click("invite-0-button-0");
    assert_eq!(r.calls().len(), 2, "Change answer alone writes nothing");
    r.click("invite-0-button-2");
    assert_eq!(r.calls()[2], "answer e-quarterly patrick@client.example declined");
}

#[gpui::test]
fn prv_31_first_answer_explains_then_asks_google_once_then_answers(cx: &mut TestAppContext) {
    let mut r = open(cx, 0, OfflineCalendar::new(false, vec![event("quarterly", "patrick@client.example", Response::NeedsAction)]));
    assert!(r.calls().is_empty(), "nothing is asked of Google before the permission");
    r.click("invite-0-button-0");
    assert!(r.drawn("calendar-consent") && r.calls().is_empty(), "Fini explains first");
    r.click("consent-continue");
    assert_eq!(r.calls(), ["consent", "list quarterly", "answer e-quarterly patrick@client.example accepted"]);
    assert!(!r.drawn("calendar-consent") && !r.drawn("consent-waiting"));
    assert!(r.shared.borrow().settings.account("client").unwrap().calendar_access, "Settings keeps the permission");
    r.click("invite-0-button-0");
    r.click("invite-0-button-1");
    assert_eq!(r.calls().iter().filter(|c| *c == "consent").count(), 1, "once per account");
}

#[gpui::test]
fn prv_31_declined_or_closed_consent_sends_no_answer(cx: &mut TestAppContext) {
    let mut r = open(cx, 0, OfflineCalendar::new(false, vec![event("quarterly", "patrick@client.example", Response::NeedsAction)]));
    r.click("invite-0-button-1");
    r.click("consent-not-now");
    assert!(!r.drawn("calendar-consent") && r.calls().is_empty());
    for how in [Consent::Declined, Consent::WrongAccount("other@example.com".into()), Consent::Failed("no".into())] {
        *r.cal.consent.lock().unwrap() = how;
        r.click("invite-0-button-1");
        r.click("consent-continue");
        assert!(r.drawn("consent-declined"));
        desk().borrow_mut().consent_close();
        r.vcx.update(|_, cx| cx.refresh_windows());
        r.settle();
    }
    assert!(r.calls().iter().all(|c| c == "consent"), "{:?}", r.calls());
    assert!(!r.shared.borrow().settings.account("client").unwrap().calendar_access);
}

/// The sheet has the keys: nothing is chosen until Tab, Escape is Not now,
/// and no key reaches the mail behind.
#[gpui::test]
fn prv_31_the_consent_sheet_answers_to_enter_escape_and_tab(cx: &mut TestAppContext) {
    let mut r = open(cx, 0, OfflineCalendar::new(false, vec![event("quarterly", "patrick@client.example", Response::NeedsAction)]));
    let rings = ["ring-consent-not-now", "ring-consent-continue"];
    r.click("invite-0-button-0");
    let ran = r.ran();
    for k in ["enter", "e", "j"] {
        r.key(k);
        assert!(r.drawn("calendar-consent") && r.calls().is_empty(), "{k}");
    }
    assert!(!rings.iter().any(|s| r.drawn(s)), "nothing is chosen for the user");
    r.key("escape");
    assert!(!r.drawn("calendar-consent") && r.calls().is_empty(), "Escape is Not now");
    assert_eq!(r.ran(), ran, "no command ran behind it");
    // Tab to Not now, and on to Continue. Google says no: Try again asks once more.
    *r.cal.consent.lock().unwrap() = Consent::Declined;
    r.click("invite-0-button-0");
    r.key("tab");
    assert!(r.drawn(rings[0]) && !r.drawn(rings[1]));
    r.key("tab");
    assert!(!r.drawn(rings[0]) && r.drawn(rings[1]));
    r.key("enter");
    assert!(r.drawn("consent-declined"));
    assert_eq!(r.calls(), ["consent"], "no answer is sent");
    r.key("shift-tab");
    assert!(r.drawn("ring-consent-try-again"));
    r.key("enter");
    assert_eq!(r.calls(), ["consent", "consent"]);
    r.key("escape");
    assert!(!r.drawn("consent-declined"));
}

/// With Find open the sheet lies over its bar too, and has the keys first.
#[gpui::test]
fn prv_31_the_consent_sheet_comes_before_find(cx: &mut TestAppContext) {
    let mut r = open(cx, 0, OfflineCalendar::new(false, vec![event("quarterly", "patrick@client.example", Response::NeedsAction)]));
    r.view.update_in(r.vcx, |v, w, cx| v.run("fini.find", Some("quarterly"), w, cx));
    r.settle();
    let find = |r: &mut Rig| fini_app::reader::states().last().unwrap().borrow().find_status().map(|s| (s.at, s.total)).inspect(|_| assert!(r.drawn("find-bar")));
    let before = find(&mut r);
    assert!(before.is_some());
    r.click("invite-0-button-0");
    assert!(r.drawn("calendar-consent"));
    for k in ["x", "enter", "cmd-g"] {
        r.key(k);
        assert!(r.drawn("calendar-consent"), "{k}");
    }
    r.key("escape");
    assert!(!r.drawn("calendar-consent") && r.calls().is_empty(), "Escape is the sheet's");
    assert_eq!(find(&mut r), before, "Find stays open with its text");
    r.key("escape");
    assert!(!r.drawn("find-bar"), "and the next Escape is Find's");
}

#[test]
fn prv_31_cancel_while_waiting_drops_the_answer_even_if_google_says_yes() {
    let (mut d, i, account) = (invite::Desk::default(), INVITES[0].invite(), AccountId::new("client"));
    let key = invite::Key::new(&account, &i);
    let who = [who("client", false)];
    d.click(&key, &i, &who, Act::Answer(fini_mime::invite::Answer::Yes));
    d.consent_continue();
    let jobs = d.take_jobs();
    let invite::Job::Consent { ticket, .. } = jobs[0] else { panic!("{jobs:?}") };
    d.consent_close();
    d.done(invite::Done::Consent { calendar: account.clone(), ticket, result: Consent::Granted }, |_| String::new(), 0);
    assert!(d.take_jobs().is_empty(), "the answer is not sent");
    assert_eq!(d.take_grants(), [(account, true)], "the permission itself is kept");
}

#[gpui::test]
fn att_41_add_then_answer_then_email_only_on_a_click_and_undo_takes_it_back(cx: &mut TestAppContext) {
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    r.click("invite-0-button-0");
    assert_eq!(r.calls().last().unwrap(), "import vendor patrick@client.example");
    r.click("invite-0-button-0");
    assert_eq!(r.calls().last().unwrap(), "answer imported-vendor patrick@client.example accepted");
    assert_eq!(r.sends(), 0, "answering an added event emails nobody");
    // Change answer, then Email my answer beside it.
    r.click("invite-0-button-1");
    let eng = fini_app::compose::engine(&r.shared);
    let raw = {
        let e = eng.borrow();
        assert_eq!(e.sends.len(), 1);
        assert_eq!(e.sends[0].state, fini_app::compose::store::SendState::Held, "it waits in the undo-send hold");
        String::from_utf8(e.sends[0].rfc822.to_vec()).unwrap()
    };
    let m = fini_mime::ParsedMessage::parse(raw.as_bytes());
    let (parts, _) = fini_mime::message::parts_and_html(&m.raw);
    let ics = parts.iter().find(|p| p.mime_type == "text/calendar").map(|p| String::from_utf8(p.bytes.clone()).unwrap()).expect("a calendar part").replace("\r\n ", "");
    assert!(ics.contains("METHOD:REPLY") && ics.contains("UID:vendor"), "{ics}");
    assert!(ics.contains("PARTSTAT=ACCEPTED") && ics.contains("mailto:billing@deverge.example"), "the invited address answers: {ics}");
    assert_eq!(ics.matches("ATTENDEE").count(), 1, "nobody else's answer");
    assert!(m.header("To").unwrap().value.contains("omar@suppliers.example"));
    assert!(raw.contains("method=REPLY") || raw.contains("method=\"REPLY\""), "{raw}");
    // Undo: gone, and no composer is left behind.
    r.vcx.update(|w, cx| {
        let v = w.root::<MainView>().flatten().unwrap();
        v.update(cx, |v, cx| v.run("fini.undo", None, w, cx));
    });
    r.settle();
    assert_eq!(eng.borrow().sends.len(), 0);
    assert_eq!(eng.borrow().composers.len(), 0);
    assert!(r.drawn("invite-0-button-1"), "Email my answer is offered again");
}

/// The To and From lines of an emailed answer, exactly. To is the organiser's
/// address alone, so a comma or an accent in their name can neither split it
/// into two recipients nor go out unencoded. From is the account's own name,
/// quoted or encoded (D183).
#[gpui::test]
fn att_41_emailed_answer_has_exact_to_and_from_lines_for_any_name(cx: &mut TestAppContext) {
    let r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    let (eng, client) = (fini_app::compose::engine(&r.shared), AccountId::new("client"));
    let mut e = eng.borrow_mut();
    let me = fini_mime::invite::Person { name: String::new(), email: "patrick@client.example".into() };
    let names = [("Example, Pat", "\"Example, Pat\" <patrick@client.example>"), ("Zoë Example", "=?utf-8?B?Wm/DqyBFeGFtcGxl?=\r\n <patrick@client.example>")];
    for organiser in ["Haddad, Omar", "Zoë Ångström", "Haddad, Zoë"] {
        for (mine, from) in names {
            let mut i = (*INVITES[4].invite()).clone();
            i.organizer.as_mut().unwrap().name = organiser.into();
            let l = invite::letter(&i, &me, fini_mime::invite::Answer::Yes, 0, &dc::melbourne()).unwrap();
            e.set_from_names(vec![(me.email.clone(), Some(mine.into()))]);
            e.hold_invite_reply(&client, &me.email, l).unwrap();
            let raw = String::from_utf8(e.sends.last().unwrap().rfc822.to_vec()).unwrap();
            let head = format!("\r\n{}\r\n", raw.split("\r\n\r\n").next().unwrap());
            for (line, want) in [("From", from), ("To", "<omar@suppliers.example>")] {
                assert!(head.contains(&format!("\r\n{line}: {want}\r\n")), "{organiser} / {mine}: {line}\n{head}");
                assert_eq!(head.matches(&format!("\r\n{line}: ")).count(), 1, "one {line} line");
            }
            assert!(!head.contains("\r\nCc:") && !head.contains("\r\nBcc:"), "nobody else is written to\n{head}");
        }
    }
}

/// The vendor invite added, answered Yes and emailed, with the Outbox in a
/// store that outlives a relaunch. Returns the send's key.
fn emailed(r: &mut Rig, outbox: &MemoryStore) -> String {
    let eng = fini_app::compose::engine(&r.shared);
    eng.borrow_mut().set_store(Box::new(outbox.clone()));
    r.click("invite-0-button-0");
    r.click("invite-0-button-0");
    r.click("invite-0-button-1");
    let key = eng.borrow().sends[0].key.clone();
    assert!(!r.drawn("invite-0-button-1"), "not offered while it waits");
    key
}

fn accepted(r: &Rig, key: &str) {
    let done = fini_app::compose::engine::Done::Sent { key: key.into(), result: Ok(fini_core::SendReceipt { message: "m".into(), thread: "t".into() }) };
    fini_app::compose::engine(&r.shared).borrow_mut().apply(done);
}

#[gpui::test]
fn att_41_an_answer_that_goes_out_after_a_relaunch_is_not_offered_again(cx: &mut TestAppContext) {
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    let outbox = MemoryStore::default();
    let key = emailed(&mut r, &outbox);
    // Relaunched: the desk starts empty, the Outbox and the store do not.
    *desk().borrow_mut() = invite::Desk::default();
    desk().borrow_mut().set_zone(dc::melbourne());
    fini_app::compose::engine(&r.shared).borrow_mut().set_store(Box::new(outbox));
    accepted(&r, &key);
    assert_eq!(r.sends(), 0);
    r.settle();
    assert_eq!(r.calls().last().unwrap(), "list vendor", "the card was read afresh");
    assert!(r.drawn("invite-0-button-0") && !r.drawn("invite-0-button-1"), "Email my answer is not offered twice");
}

#[gpui::test]
fn att_41_undo_after_a_relaunch_drops_the_answer_and_offers_it_again(cx: &mut TestAppContext) {
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    let outbox = MemoryStore::default();
    let key = emailed(&mut r, &outbox);
    // Relaunched: only what the Outbox's file holds is left of the send.
    let file = serde_json::to_string(&*outbox.0.borrow()).unwrap();
    *outbox.0.borrow_mut() = serde_json::from_str(&file).unwrap();
    *desk().borrow_mut() = invite::Desk::default();
    desk().borrow_mut().set_zone(dc::melbourne());
    r.shared.borrow_mut().mailbox.undo.remove_send_hold(&fini_core::ids::DraftId::new(key));
    let eng = fini_app::compose::engine(&r.shared);
    *eng.borrow_mut() = fini_app::compose::engine::ComposeEngine::with_store(Box::new(outbox.clone()));
    assert!(fini_app::compose::tick_engine(&r.shared, &eng), "the hold is resumed");
    r.vcx.update(|w, cx| {
        let v = w.root::<MainView>().flatten().unwrap();
        v.update(cx, |v, cx| v.run("fini.undo", None, w, cx));
    });
    r.settle();
    assert!(outbox.0.borrow().is_empty(), "nothing is left to send");
    assert_eq!(eng.borrow().composers.len(), 0, "no draft opens");
    assert!(r.drawn("invite-0-button-1"), "Email my answer is offered again");
}

/// An Outbox file written before the calendar part was kept still loads.
#[test]
fn att_41_an_older_outbox_entry_still_loads() {
    let old = r#"{"from":"a@x.example","to":"b@x.example","cc":"","bcc":"","subject":"s","body":"b","reply_thread":null}"#;
    let s: fini_app::compose::store::Snapshot = serde_json::from_str(old).unwrap();
    assert_eq!((s.subject.as_str(), s.calendar_reply), ("s", None));
}

#[gpui::test]
fn att_41_an_answer_that_goes_out_while_the_desk_is_in_use_is_recorded(cx: &mut TestAppContext) {
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    let key = emailed(&mut r, &MemoryStore::default());
    let d = desk();
    let busy = d.borrow_mut();
    accepted(&r, &key);
    drop(busy);
    r.settle();
    assert!(r.drawn("invite-0-button-0") && !r.drawn("invite-0-button-1"));
}

/// The permission given elsewhere (Settings, another window, a token Google
/// renewed) reaches an open card: it looks its event up without a click.
#[gpui::test]
fn prv_31_an_idle_card_sees_the_permission_given_elsewhere(cx: &mut TestAppContext) {
    let mut r = open(cx, 0, OfflineCalendar::new(false, vec![event("quarterly", "patrick@client.example", Response::Accepted)]));
    r.idle();
    assert!(r.calls().is_empty() && r.drawn("invite-0-button-2"), "Yes, Maybe and No");
    let cal = r.cal.clone();
    fini_app::integration::runtime::spawn_calendar(async move { let _ = fini_provider::calendar::CalendarApi::request_access(&*cal).await; });
    r.idle();
    assert_eq!(r.calls(), ["consent", "list quarterly"]);
    assert!(!r.drawn("invite-0-button-2"), "Change answer alone");
}

/// The account's aliases are read in the background; the card names the one
/// the invite went to.
#[gpui::test]
fn att_22_an_idle_card_is_drawn_again_when_the_aliases_arrive(cx: &mut TestAppContext) {
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    r.idle();
    let hub = fini_app::integration::hub().unwrap();
    hub.aliases.lock().unwrap().insert(AccountId::new("client"), vec!["billing@deverge.example".into()]);
    assert!(r.pass(), "drawn by the next pass");
    r.idle();
}

/// An invite's times are the Mac's, so another time zone draws them again,
/// also one with the same UTC offset today.
#[gpui::test]
fn att_22_an_idle_card_follows_the_time_zone(cx: &mut TestAppContext) {
    let mut r = open(cx, 0, OfflineCalendar::new(true, vec![event("quarterly", "patrick@client.example", Response::NeedsAction)]));
    r.idle();
    desk().borrow_mut().set_zone(jiff::tz::TimeZone::get("Australia/Brisbane").unwrap());
    assert!(r.pass(), "drawn by the next pass");
    r.idle();
}

/// "Emailing in a moment", "in the Outbox" and the finished answer follow the
/// send without a click.
#[gpui::test]
fn att_41_an_idle_card_follows_the_emailed_answer(cx: &mut TestAppContext) {
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    let key = emailed(&mut r, &MemoryStore::default());
    r.idle();
    fini_app::views::probe::clear();
    let card = || fini_app::views::probe::text_style("invite-0-note").is_some();
    accepted(&r, &key);
    assert!(!card());
    r.settle();
    assert!(card(), "drawn after the send went");
    r.idle();
}

#[gpui::test]
fn att_23_an_event_the_account_organises_is_never_patched(cx: &mut TestAppContext) {
    let mut own = event("quarterly", "patrick@client.example", Response::NeedsAction);
    own.mine = true;
    // Without the permission the card cannot know yet, so Yes is there to click.
    let mut r = open(cx, 0, OfflineCalendar::new(false, vec![own]));
    r.click("invite-0-button-0");
    r.click("consent-continue");
    assert_eq!(r.calls(), ["consent", "list quarterly"], "looked up, not answered");
    let e = r.entry(0);
    assert!(e.error.as_ref().unwrap().contains("You organise this event, so your Yes wasn't sent"), "{:?}", e.error);
    assert_eq!(e.remembered.answer(), None);
    assert!(r.drawn("invite-0-button-0") && !r.drawn("invite-0-button-1"));
    let f = shown(0, e.lookup, &[who("client", true)]);
    assert_eq!(labels(&f), ["Open in Google Calendar"]);
    assert!(f.note.1.contains("You organise this event"), "{}", f.note.1);
}

#[gpui::test]
fn att_22_a_narrow_pane_keeps_the_card_readable(cx: &mut TestAppContext) {
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    r.vcx.simulate_resize(size(px(1000.), px(944.)));
    r.settle();
    let card = r.vcx.debug_bounds("invite-0").unwrap();
    for s in ["title", "time", "sub", "chip", "button-0", "picker", "note"] {
        let b = r.vcx.debug_bounds(Box::leak(format!("invite-0-{s}").into_boxed_str())).unwrap();
        assert!(b.right() <= card.right() && b.left() >= card.left(), "{s} {b:?} leaves the card {card:?}");
    }
    assert!(r.vcx.debug_bounds("invite-0-title").unwrap().size.width > px(100.), "the title is not squeezed to nothing");
}

fn who(id: &str, granted: bool) -> Who {
    Who { id: AccountId::new(id), label: "Client".into(), address: format!("patrick@{id}.example"), colour: 3, granted }
}

fn at(s: &str) -> i64 {
    s.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

fn shown(n: usize, lookup: Lookup, accounts: &[Who]) -> Face {
    let e = Entry { lookup, ..Entry::default() };
    let i = INVITES[n].invite();
    face(&e, &Facts { invite: &i, accounts, sent_to: "patrick@client.example", earlier: None, now_ms: at("2026-12-21T00:00:00Z"), zone: &dc::melbourne(), email: None })
}

fn labels(f: &Face) -> Vec<&str> {
    f.buttons.iter().map(|b: &Button| b.label.as_str()).collect()
}

#[test]
fn att_23_the_card_never_claims_more_than_google_said() {
    let ok = [who("client", true)];
    let me = "patrick@client.example";
    // An event Fini added: Google does not tell the organiser.
    let mut added = event("quarterly", me, Response::Accepted);
    added.imported = true;
    let f = shown(0, Lookup::Found(added), &ok);
    assert!(f.note.1.contains("Google doesn't tell Ava") && !f.note.1.contains("told"), "{}", f.note.1);
    assert_eq!(labels(&f), ["Change answer", "Email my answer"]);
    assert!(f.note.1.contains("goes to ava@northwind.example"), "the address, before the click: {}", f.note.1);
    // An ordinary answer offers no email.
    assert_eq!(labels(&shown(0, Lookup::Found(event("quarterly", me, Response::Accepted)), &ok)), ["Change answer"]);
    // Not a guest, or one date of a series that cannot be told: no answer buttons.
    let mut stranger = event("quarterly", me, Response::Accepted);
    stranger.me = None;
    for l in [Lookup::Found(stranger), Lookup::NoInstance] {
        assert_eq!(labels(&shown(0, l, &ok)), ["Open in Google Calendar"]);
    }
    // A cancellation claims removal only once Google Calendar was asked.
    assert_eq!(shown(2, Lookup::NotAsked, &[who("client", false)]).note.1, "Lena cancelled it.");
    assert!(shown(2, Lookup::Found(event("contract", me, Response::Accepted)), &ok).note.1.contains("still in Google Calendar"));
    // The API switched off is named, and offline does not lose the buttons.
    assert!(shown(0, Lookup::Failed(CalendarError::ApiDisabled), &ok).note.1.contains("Google Calendar API is off"));
    assert_eq!(labels(&shown(0, Lookup::Failed(CalendarError::Offline(String::new())), &ok)), ["Yes", "Maybe", "No"]);
}

#[test]
fn att_41_an_organiser_that_is_not_one_address_gets_no_email() {
    let raw = String::from_utf8(INVITES[0].raw()).unwrap().replace("mailto:ava@northwind.example", "mailto:ava@northwind.example,x@evil.example");
    let i = invite::of_message(&fini_mime::ParsedMessage::parse(raw.as_bytes()), &dc::melbourne()).unwrap();
    let mut added = event("quarterly", "patrick@client.example", Response::Accepted);
    added.imported = true;
    let e = Entry { lookup: Lookup::Found(added), ..Entry::default() };
    let f = face(&e, &Facts { invite: &i, accounts: &[who("client", true)], sent_to: "", earlier: None, now_ms: 0, zone: &dc::melbourne(), email: None });
    assert_eq!(labels(&f), ["Change answer"]);
    assert!(invite::letter(&i, &Default::default(), fini_mime::invite::Answer::Yes, 0, &dc::melbourne()).is_none());
}

#[test]
fn att_22_times_are_the_users_own() {
    let mel = dc::melbourne();
    let now = at("2026-12-21T00:00:00Z");
    let t = |a: &str, b: &str| invite::time_line(&When::At { ms: at(a), zone: None }, Some(&When::At { ms: at(b), zone: None }), now, &mel);
    assert_eq!(t("2026-12-22T04:00:00Z", "2026-12-22T04:30:00Z"), "Tue 22 Dec · 3:00 – 3:30 pm (Melbourne)");
    assert_eq!(t("2026-12-21T00:30:00Z", "2026-12-21T02:00:00Z"), "Today · 11:30 am – 1:00 pm (Melbourne)");
    assert_eq!(t("2026-12-22T11:00:00Z", "2026-12-22T14:00:00Z"), "Tue 22 Dec · 10:00 pm – Wed 23 Dec 1:00 am (Melbourne)");
    // Past the end of daylight saving, and in another year.
    assert_eq!(t("2027-06-22T05:00:00Z", "2027-06-22T05:30:00Z"), "Tue 22 Jun 2027 · 3:00 – 3:30 pm (Melbourne)");
    let day = |d: i8| When::Day(jiff::civil::date(2026, 12, d));
    assert_eq!(invite::time_line(&day(24), Some(&day(25)), now, &mel), "Thu 24 Dec · All day");
    assert_eq!(invite::time_line(&day(24), Some(&day(27)), now, &mel), "Thu 24 Dec – Sat 26 Dec · All day");
}

#[test]
fn att_22_another_time_zone_shows_both_clocks() {
    let sub = |start: &str, end: &str, tz: &str| {
        let mut i = (*INVITES[0].invite()).clone();
        i.start = When::At { ms: at(start), zone: Some(tz.into()) };
        i.end = Some(When::At { ms: at(end), zone: Some(tz.into()) });
        let e = Entry::default();
        face(&e, &Facts { invite: &i, accounts: &[who("client", true)], sent_to: "", earlier: None, now_ms: at("2026-12-21T00:00:00Z"), zone: &dc::melbourne(), email: None })
    };
    let f = sub("2026-12-22T04:00:00Z", "2026-12-22T04:30:00Z", "Asia/Tokyo");
    assert_eq!(f.time, "Tue 22 Dec · 3:00 – 3:30 pm (Melbourne)");
    assert!(f.sub.starts_with("1:00 – 1:30 pm in Tokyo · "), "{}", f.sub);
    // The day before, there.
    let f = sub("2026-12-22T04:00:00Z", "2026-12-22T04:30:00Z", "America/New_York");
    assert!(f.sub.starts_with("Mon 21 Dec 11:00 – 11:30 pm in New York · "), "{}", f.sub);
    // Sydney's clock reads the same as Melbourne's.
    assert!(!sub("2026-12-22T04:00:00Z", "2026-12-22T04:30:00Z", "Australia/Sydney").sub.contains(" in "));
}

#[test]
fn att_23_one_date_of_a_series_never_answers_the_series() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let account = AccountId::new("client");
    let mut one = event("weekly", "patrick@client.example", Response::NeedsAction);
    (one.id, one.original_start_ms) = ("one-date".into(), Some(at("2026-12-22T04:00:00Z")));
    let run = |events: Vec<CalendarEvent>| {
        let cal = Arc::new(OfflineCalendar::new(true, events));
        let all: invite::Calendars = [(account.clone(), cal.clone() as Arc<dyn fini_provider::calendar::CalendarApi>)].into();
        let key = invite::Key { account: account.clone(), uid: "weekly".into(), instance: at("2026-12-22T04:00:00Z").to_string() };
        let job = invite::Job::Answer { key, calendar: account.clone(), event: None, answer: fini_mime::invite::Answer::No, start: String::new() };
        rt.block_on(invite::run(job, all, Some(&HumanCaller::for_tests())));
        let calls = cal.calls.lock().unwrap().clone();
        calls
    };
    let series = event("weekly", "patrick@client.example", Response::Accepted);
    assert_eq!(run(vec![series.clone()]), ["list weekly"], "the series is left alone");
    assert_eq!(run(vec![series, one])[1], "answer one-date patrick@client.example declined");
}

/// What Google answers after an account was removed writes nothing for it: the
/// wipe has passed. An open question about it goes too.
#[gpui::test]
fn sec_29_an_answer_that_comes_after_the_removal_stores_nothing(cx: &mut TestAppContext) {
    let client = AccountId::new("client");
    let mut r = open(cx, 0, OfflineCalendar::new(true, vec![event("quarterly", "patrick@client.example", Response::NeedsAction)]));
    let store = fini_app::storage::installed().expect("the offline store").store;
    let rows = || store.state_with_prefix(&client, "invite").unwrap().len();
    r.click("invite-0-button-0");
    assert_eq!(rows(), 1, "a given answer is remembered");
    let key = invite::Key::new(&client, &INVITES[0].invite());
    let i = INVITES[0].invite();
    desk().borrow_mut().click(&key, &i, &[who("client", false)], Act::Answer(fini_mime::invite::Answer::No));
    assert!(desk().borrow().sheet.is_some());

    for (k, _) in store.state_with_prefix(&client, "").unwrap() {
        store.delete_state(&client, &k).unwrap();
    }
    invite::forget(&client, &[]);
    assert!(desk().borrow().sheet.is_none() && desk().borrow_mut().take_jobs().is_empty());
    let late = invite::Done::Answered { key, answer: fini_mime::invite::Answer::No, start: String::new(), result: Ok(event("quarterly", "patrick@client.example", Response::Declined)) };
    desk().borrow_mut().done(late, |_| String::new(), 0);
    assert_eq!(rows(), 0, "nothing is stored for an account that is gone");
}

/// An event added to another account's calendar, and that account removed: the
/// invite can be added and answered again, in the calendar that is left.
#[gpui::test]
fn sec_29_an_invite_whose_calendar_was_removed_can_be_answered_again(cx: &mut TestAppContext) {
    let (client, other) = (AccountId::new("client"), AccountId::new("deverge"));
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    let key = invite::Key::new(&client, &INVITES[4].invite());
    let added = invite::Done::Added { key: key.clone(), calendar: other.clone(), result: Ok(event("vendor", "pat@deverge.example", Response::NeedsAction)) };
    desk().borrow_mut().done(added, |_| String::new(), 0);
    assert_eq!(desk().borrow_mut().entry(&key).remembered.calendar_of(&client), other);
    // Also after a relaunch, when only the store knows.
    *desk().borrow_mut() = invite::Desk::default();
    desk().borrow_mut().set_zone(dc::melbourne());

    invite::forget(&other, &[client.clone()]);
    assert_eq!(desk().borrow_mut().entry(&key).remembered.calendar_of(&client), client);
    r.vcx.update(|_, cx| cx.refresh_windows());
    r.settle();
    r.click("invite-0-button-0");
    assert_eq!(r.calls().last().unwrap(), "import vendor patrick@client.example");
}

#[gpui::test]
fn att_41_an_answer_that_cant_be_prepared_says_so(cx: &mut TestAppContext) {
    let mut r = open(cx, 4, OfflineCalendar::new(true, vec![]));
    r.click("invite-0-button-0");
    r.click("invite-0-button-0");
    let eng = fini_app::compose::engine(&r.shared);
    let stops = Some("fini-test-fault:from;".to_string());
    eng.borrow_mut().set_from_names(vec![("patrick@client.example".into(), stops.clone()), ("billing@deverge.example".into(), stops)]);
    r.click("invite-0-button-1");
    let toast = r.vcx.update(|w, cx| w.root::<MainView>().flatten().unwrap().read(cx).model.toast.clone().map(|t| format!("{t:?}")));
    assert!(toast.as_deref().is_some_and(|t| t.contains("Fini couldn't prepare your answer, so it was not sent.")), "{toast:?}");
    assert_eq!((eng.borrow().sends.len(), eng.borrow().composers.len()), (0, 0));
    assert!(r.drawn("invite-0-button-1"), "Email my answer is still offered");
}
