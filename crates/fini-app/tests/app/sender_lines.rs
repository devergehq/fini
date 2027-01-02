//! The line about a sender, Reply's question and the attachment's risk, from
//! mail that came in through the hub, in a drawn window (REQ-SEC-15,
//! REQ-SEC-16, REQ-ATT-38, D192).

use fini_app::app;
use fini_app::integration::{mirror::mirror, runtime, Hub};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::reader::{self, MemorySource};
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::Mailbox;
use fini_app::views::main::model::{Dialog, Pane, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::ids::{AccountId, MessageId};
use fini_core::label::Label;
use fini_core::mail::{Address, Message};
use fini_core::MailClass;
use fini_mime::localauth::LocalAuthResult;
use fini_render::links::LinkAction;
use fini_rules::{MailItem, SenderKey};
use fini_triage::{AccountInfo, Triage};
use gpui::{px, size, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext};
use std::sync::Arc;
use std::time::Duration;

const NOW: i64 = 1_765_400_000_000;
const PASS: &str = "spf=pass smtp.mailfrom=x; dkim=pass header.d=@D; dmarc=pass (p=REJECT) header.from=@D";
const FAIL: &str = "spf=fail smtp.mailfrom=x; dkim=none; dmarc=fail (p=NONE) header.from=@D";

/// One received message: From, the provider's results (`@D`: From's domain)
/// and more headers of the sender's.
struct Mail<'a> {
    name: &'a str,
    email: &'a str,
    results: &'a str,
    more: &'a str,
}

fn mail<'a>(name: &'a str, email: &'a str, results: &'a str, more: &'a str) -> Mail<'a> {
    Mail { name, email, results, more }
}

impl Mail<'_> {
    fn raw(&self, above: &str) -> Vec<u8> {
        let d = self.email.rsplit('@').next().unwrap();
        format!(
            "{above}Received: from mx.{d} (mx.{d} [203.0.113.9]) by mx.google.com with ESMTPS id a1; Thu, 11 Dec 2025 09:00:02 +0000\r\n\
             Authentication-Results: mx.google.com; {}\r\n{}From: {} <{}>\r\nTo: me@fini-user.com.au\r\nSubject: Hello\r\nMessage-ID: <m@{d}>\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nHello.\r\n--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=statement.pdf\r\n\r\n%PDF-1.4\r\n--b--\r\n",
            self.results.replace("@D", d), self.more, self.name, self.email
        )
        .into_bytes()
    }
}

struct Open<'a> {
    view: gpui::Entity<MainView>,
    vcx: &'a mut VisualTestContext,
    hub: Arc<Hub>,
    shared: SharedRef,
}

fn me() -> AccountId {
    AccountId::new("me")
}

/// Mail the user sent to these people.
fn sent(t: &mut Triage, to: &[(&str, &str)]) {
    for (i, (n, e)) in to.iter().enumerate() {
        let mut m = Message::fixture(&format!("s{i}"), &format!("st{i}"), "me");
        m.from = Address::new(Some("Pat Example"), "me@fini-user.com.au");
        m.to = vec![Address::new((!n.is_empty()).then_some(*n), *e)];
        m.labels = [Label::Sent].into();
        m.date_ms = NOW - 1000;
        t.ingest(MailItem::new(m), NOW);
    }
}

const PEOPLE: &[(&str, &str)] = &[("Jane Smith", "jane@acme.com.au"), ("Kim Ito", "kim@harbourside.com")];

fn open<'a>(cx: &'a mut TestAppContext, m: &Mail, above: &str, screener: bool, before: impl Fn(&mut Triage)) -> Open<'a> {
    let raw = m.raw(above);
    let mut t = Triage::with_defaults();
    let mut a = Account::new(me(), "me@fini-user.com.au", ProviderKind::Gmail, Ownership::Mine);
    a.display_name = "Pat Example".into();
    a.screener_on = screener;
    t.add_account(AccountInfo::new(a, "ME", "account.1"));
    sent(&mut t, PEOPLE);
    before(&mut t);
    let mut msg = Message::fixture("r1-m", "r1", "me");
    msg.from = Address::new((!m.name.is_empty()).then_some(m.name), m.email);
    msg.subject = "Hello".into();
    msg.date_ms = NOW;
    msg.labels = [Label::Inbox, Label::Unread].into();
    let mut it = MailItem::new(msg);
    it.headers = fini_mime::message::ParsedMessage::parse(&raw).headers.iter().map(|h| (h.name.clone(), h.value.clone())).collect();
    t.ingest(it, NOW);
    let hub = Hub::new(t);
    runtime::install(hub.clone());
    let mut src = MemorySource::default();
    src.insert(MessageId::new("r1-m"), raw);
    // What sync stored: no DKIM signature, so its DMARC result is a fail
    // even for honest mail that passes by SPF. No line may come from it.
    src.local.insert(MessageId::new("r1-m"), LocalAuthResult { dmarc: Some(fini_mime::authres::AuthStatus::Fail), ..Default::default() });
    reader::configure(|s| {
        s.source = Box::new(src);
        s.scale = 1.0;
        s.deadline = Duration::from_secs(30);
    });
    let shared: SharedRef = std::rc::Rc::new(std::cell::RefCell::new(fini_app::views::main::model::Shared::new(Mailbox::default(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    mirror(&hub, &mut shared.borrow_mut().mailbox);
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    let s3 = shared.clone();
    let (view, vcx) = cx.add_window_view(move |window, cx| {
        let mut m = WindowModel::new(s3, WindowKind::Viewer);
        m.width = 1300.0;
        MainView::new(m, None, window, cx)
    });
    vcx.simulate_resize(size(px(1300.), px(900.)));
    let mut o = Open { view, vcx, hub, shared };
    let class = |o: &Open| o.shared.borrow().mailbox.display_class(&fini_core::ids::ThreadId::new("r1"));
    if class(&o) == MailClass::Notification {
        o.run("fini.go_to.notifications");
    }
    if screener && o.shared.borrow().mailbox.messages[&MessageId::new("r1-m")].labels.contains(&Label::Screener) {
        o.run("fini.go_to.screener");
    }
    o.pick();
    o
}

impl Open<'_> {
    /// Put the received message on screen.
    fn pick(&mut self) {
        self.view.update(self.vcx, |v, cx| {
            v.model.focus = Pane::List;
            let i = v.model.list().iter().position(|r| r.thread.as_str() == "r1").expect("the message is listed");
            v.model.cursor = i;
            cx.notify();
        });
        self.vcx.run_until_parked();
    }
    fn run(&mut self, cmd: &str) {
        self.view.update(self.vcx, |v, cx| {
            v.model.run(cmd);
            cx.notify();
        });
        self.vcx.run_until_parked();
    }
    fn key(&mut self, k: &'static str) {
        self.vcx.simulate_keystrokes(k);
        self.vcx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse(k).unwrap() });
        self.vcx.run_until_parked();
    }
    fn click(&mut self, sel: &'static str) {
        let b = self.vcx.debug_bounds(sel).unwrap_or_else(|| panic!("{sel} is not drawn"));
        self.vcx.simulate_click(b.center(), Modifiers::none());
        self.vcx.run_until_parked();
    }
    fn mirror(&mut self) {
        mirror(&self.hub, &mut self.shared.borrow_mut().mailbox);
        self.vcx.update(|w, _| w.refresh());
        self.vcx.run_until_parked();
    }
    fn drawn(&mut self, sel: &'static str) -> bool {
        self.vcx.debug_bounds(sel).is_some()
    }
    /// (red, amber, Reply-To) lines drawn.
    fn lines(&mut self) -> [bool; 3] {
        ["sender-banner-0", "sender-notice-0", "reply-to-mismatch-0"].map(|s| self.drawn(s))
    }
    fn text(&self) -> String {
        let st = reader::states().last().unwrap().clone();
        let st = st.borrow();
        st.cards[0].notice.as_ref().map(|n| n.text()).unwrap_or_default()
    }
    fn asks(&mut self) -> bool {
        self.view.read_with(self.vcx, |v, _| matches!(v.model.dialog, Some(Dialog::ReplyAnyway { .. })))
    }
    fn replying(&mut self) -> bool {
        self.view.read_with(self.vcx, |v, _| v.model.compose.is_some())
    }
    fn close(self) {
        self.vcx.update(|w, _| w.remove_window());
        self.vcx.run_until_parked();
        runtime::uninstall();
    }
}

const NONE: [bool; 3] = [false; 3];
const RED: [bool; 3] = [true, false, false];
const AMBER: [bool; 3] = [false, true, false];

#[gpui::test]
fn sec_15_an_unconfirmed_sender_shows_red_and_reply_asks_first(cx: &mut TestAppContext) {
    // Reply-To elsewhere and a known name as well: red wins, one line.
    let mut o = open(cx, &mail("Jane Smith", "jane@strict.example", FAIL, "Reply-To: x@evil.example\r\n"), "", false, |_| {});
    assert_eq!(o.lines(), RED);
    assert!(o.text().contains("strict.example"), "{}", o.text());
    for k in ["r", "a"] {
        o.key(k);
        assert!(o.asks() && !o.replying(), "{k} asks first");
        assert!(o.drawn("dialog"));
        o.key("e");
        assert!(o.asks(), "no other key reaches the mail behind the question");
        o.key("escape");
        assert!(!o.asks() && !o.replying(), "Escape leaves it");
    }
    o.key("r");
    o.key("enter");
    assert!(!o.asks() && o.replying(), "Enter replies");
    o.close();
}

#[gpui::test]
fn sec_15_the_questions_button_replies_and_forward_never_asks(cx: &mut TestAppContext) {
    let mut o = open(cx, &mail("New", "new@strict.example", FAIL, ""), "", false, |_| {});
    o.key("r");
    let b = o.vcx.debug_bounds("dialog-confirm").expect("drawn");
    o.vcx.simulate_click(b.center(), Modifiers::none());
    o.vcx.run_until_parked();
    assert!(o.replying());
    o.close();
}

/// The reader asks about a link, and Reply's question comes over it.
fn two_questions(cx: &mut TestAppContext) -> Open<'_> {
    let mut o = open(cx, &mail("New", "new@strict.example", FAIL, ""), "", false, |_| {});
    let st = reader::states().last().unwrap().clone();
    st.borrow_mut().confirm = Some(LinkAction::Confirm { real_host: "evil.example".into(), shown: "bank.example".into(), url: "https://evil.example/".into() });
    o.vcx.update(|w, _| w.refresh());
    o.vcx.run_until_parked();
    assert!(o.drawn("link-confirm") && o.drawn("ring-link-confirm-cancel"));
    o.run("fini.reply");
    assert!(o.asks() && o.drawn("dialog") && o.drawn("ring-dialog-confirm"), "Reply's question has the ring");
    assert!(!o.drawn("ring-link-confirm-cancel"), "one ring at a time");
    o
}

fn link_asked() -> bool {
    reader::states().last().unwrap().borrow().confirm.is_some()
}

#[gpui::test]
fn sec_15_two_questions_answer_to_keys_one_after_the_other(cx: &mut TestAppContext) {
    let mut o = two_questions(cx);
    o.key("tab");
    assert!(o.drawn("ring-dialog-cancel"));
    o.key("enter");
    assert!(!o.asks() && !o.replying(), "Cancel leaves it");
    assert!(link_asked() && o.drawn("ring-link-confirm-cancel"), "the link's question waited");
    o.run("fini.reply");
    o.key("escape");
    assert!(!o.asks() && link_asked(), "Escape answers the one on top");
    o.key("escape");
    assert!(!link_asked() && !o.replying());
    o.close();
}

#[gpui::test]
fn sec_15_two_questions_answer_to_clicks_one_after_the_other(cx: &mut TestAppContext) {
    let mut o = two_questions(cx);
    assert!(!o.drawn("link-confirm-open") && !o.drawn("link-confirm-cancel"), "the one behind can't be clicked");
    o.click("dialog-cancel");
    assert!(!o.asks() && link_asked() && !o.replying());
    o.click("link-confirm-cancel");
    assert!(!link_asked());
    o.run("fini.reply");
    o.click("dialog-confirm");
    assert!(!o.asks() && o.replying());
    o.close();
}

/// Send's question, in the window: ⌘↩ again does not answer it, Escape goes back to the
/// text, Enter sends (D265).
#[gpui::test]
fn sec_15_sends_question_answers_to_keys(cx: &mut TestAppContext) {
    let mut o = open(cx, &mail("New", "new@strict.example", PASS, ""), "", false, |_| {});
    o.key("r");
    assert!(o.replying());
    let eng = fini_app::compose::engine(&o.shared);
    for c in eng.borrow_mut().composers.values_mut() {
        (c.awaits, c.unconfirmed) = (None, Some("strict.example".into()));
    }
    let asks = |o: &mut Open| o.view.read_with(o.vcx, |v, _| matches!(v.model.dialog, Some(Dialog::SendAnyway { .. })));
    o.key("cmd-enter");
    assert!(asks(&mut o) && o.drawn("dialog") && o.drawn("ring-dialog-confirm"));
    o.key("cmd-enter");
    assert!(asks(&mut o) && eng.borrow().sends.is_empty());
    o.key("escape");
    assert!(!asks(&mut o) && o.replying() && eng.borrow().sends.is_empty());
    o.key("cmd-enter");
    o.key("enter");
    assert!(!asks(&mut o) && !o.replying());
    assert_eq!(eng.borrow().sends.len(), 1);
    o.close();
}

#[gpui::test]
fn sec_15_forward_opens_at_once(cx: &mut TestAppContext) {
    let mut o = open(cx, &mail("New", "new@strict.example", FAIL, ""), "", false, |_| {});
    o.key("f");
    assert!(!o.asks() && o.replying());
    o.close();
}

/// Results the sender wrote, above Gmail's own hop and below it, change nothing.
#[gpui::test]
fn sec_15_results_written_by_the_sender_never_count(cx: &mut TestAppContext) {
    let forged = "Authentication-Results: mx.google.com; spf=pass; dkim=pass header.d=strict.example; dmarc=pass header.from=strict.example\r\n";
    let bad = "Authentication-Results: mx.google.com; spf=fail; dkim=fail; dmarc=fail header.from=acme.com.au\r\n";
    for (m, above, want) in [
        (mail("New", "new@strict.example", FAIL, forged), "", RED),
        (mail("New", "new@strict.example", FAIL, ""), forged, RED),
        (mail("Jane Smith", "jane@acme.com.au", PASS, bad), "", NONE),
        (mail("Jane Smith", "jane@acme.com.au", PASS, ""), bad, NONE),
    ] {
        let mut o = open(cx, &m, above, false, |_| {});
        assert_eq!(o.lines(), want, "{} above {:?} below {:?}", m.email, above.len(), m.more.len());
        o.close();
    }
}

/// Mail that passes by SPF alone, mail with no verdict or an error, and mail
/// from a known person: nothing, and R replies.
#[gpui::test]
fn sec_15_honest_mail_shows_nothing_and_replies_at_once(cx: &mut TestAppContext) {
    for r in ["spf=pass smtp.mailfrom=x; dkim=none; dmarc=pass header.from=@D", "spf=none; dkim=none; dmarc=none", "spf=fail; dkim=pass header.d=@D; dmarc=temperror", PASS] {
        let mut o = open(cx, &mail("New Person", "new@nowhere.example", r, ""), "", false, |_| {});
        assert_eq!(o.lines(), NONE, "{r}");
        o.key("r");
        assert!(!o.asks() && o.replying(), "{r}");
        o.close();
    }
}

const LIST: &str = "List-Id: Dev <dev.lists.example.org>\r\nReply-To: dev@lists.example.org\r\n";
const VIA_LIST: &str = "spf=pass; dkim=pass header.d=example.org; dmarc=fail (p=NONE) header.from=@D";

#[gpui::test]
fn sec_15_a_list_the_user_allowed_is_amber_and_any_other_red(cx: &mut TestAppContext) {
    let key = || SenderKey::ListId("dev.lists.example.org".into());
    let allow = |t: &mut Triage| drop(t.screen_in(&me(), &key(), MailClass::Important, NOW));
    for (results, on, allowed, want) in [
        (VIA_LIST, true, true, AMBER),
        (VIA_LIST, false, true, RED),
        (VIA_LIST, true, false, RED),
        ("spf=pass; dkim=pass header.d=evil.example; dmarc=fail header.from=@D", true, true, RED),
    ] {
        let mut o = open(cx, &mail("Ada Byron", "ada@strict.example", results, LIST), "", on, |t| if allowed { allow(t) });
        assert_eq!(o.lines(), want, "{results}, Screener {on}, allowed {allowed}");
        o.key("r");
        assert_eq!(o.asks(), want == RED);
        o.close();
    }
}

#[gpui::test]
fn sec_16_known_name_lookalike_and_reply_to_are_named_in_amber(cx: &mut TestAppContext) {
    for (m, want, says) in [
        (mail("Jane Smith", "jane.smith.ceo@gmail.com", PASS, ""), AMBER, "jane@acme.com.au"),
        (mail("Smith, Jane", "js@other.example", PASS, ""), AMBER, "jane@acme.com.au"),
        (mail("Pat Example", "pat@other.example", PASS, ""), AMBER, "me@fini-user.com.au"),
        (mail("Service", "service@paypa1.com", PASS, ""), AMBER, "paypal.com"),
        (mail("Accounts", "a@harboursyde.com", PASS, ""), AMBER, "harbourside.com"),
        (mail("Shop", "news@shop.example", PASS, "Reply-To: a@elsewhere.example\r\n"), [false, false, true], "a@elsewhere.example"),
    ] {
        let mut o = open(cx, &m, "", false, |_| {});
        assert_eq!(o.lines(), want, "{}", m.email);
        assert!(o.text().contains(says), "{}", o.text());
        o.key("r");
        assert!(!o.asks() && o.replying(), "amber never asks");
        o.close();
    }
}

#[gpui::test]
fn sec_16_people_services_and_replies_the_user_knows_are_quiet(cx: &mut TestAppContext) {
    for m in [
        mail("Jane Smith", "jane@acme.com.au", PASS, "Reply-To: jane@mail.acme.com.au\r\n"),
        mail("Jane Smith", "jane.smith@acme.com.au", "spf=none; dkim=none; dmarc=none", ""),
        mail("Jane Smith", "notifications@github.com", PASS, ""),
        mail("Jane Smith", "jane@harbourside.com", PASS, ""),
        mail("Shop", "news@shop.example", PASS, "Reply-To: me@fini-user.com.au\r\n"),
        mail("Shop", "news@shop.example", PASS, "Reply-To: Kim <kim@harbourside.com>\r\n"),
        mail("PayPal", "service@mail.paypal.com", PASS, ""),
        mail("Someone", "someone@gmial.com", PASS, ""),
    ] {
        let mut o = open(cx, &m, "", false, |_| {});
        assert_eq!(o.lines(), NONE, "{} {}: {}", m.name, m.email, o.text());
        o.close();
    }
}

/// SPF failed and nothing is signed, at a domain that asks for nothing: a
/// word when the user knows the domain, as forgers use those; never red,
/// because forwarded mail can look the same.
#[gpui::test]
fn sec_15_nothing_confirms_mail_from_a_domain_the_user_knows(cx: &mut TestAppContext) {
    const SOFT: &str = "spf=softfail smtp.mailfrom=x; dkim=none; dmarc=none";
    const HARD: &str = "spf=fail smtp.mailfrom=x";
    for (name, email, results, says) in [
        ("Jane Smith", "jane@acme.com.au", SOFT, Some("acme.com.au")),
        ("Jane Smith", "jane@acme.com.au", HARD, Some("acme.com.au")),
        ("Someone New", "new@mail.acme.com.au", SOFT, Some("mail.acme.com.au")),
        ("Boss", "boss@fini-user.com.au", SOFT, Some("fini-user.com.au")),
        ("Xero", "billing@post.xero.com", SOFT, Some("post.xero.com")),
        ("New Person", "new@nowhere.example", SOFT, None),
        ("Bob", "bob@gmail.com", SOFT, None),
        ("Jane Smith", "jane@acme.com.au", "dkim=none; dmarc=none", None),
        ("Jane Smith", "jane@acme.com.au", "spf=softfail; dkim=pass header.d=acme.com.au; dmarc=none", None),
    ] {
        let mut o = open(cx, &mail(name, email, results, ""), "", false, |_| {});
        assert_eq!(o.lines(), if says.is_some() { AMBER } else { NONE }, "{email}, {results}: {}", o.text());
        assert_eq!(o.text(), says.map(|d| format!("Nothing confirms this is from {d}")).unwrap_or_default());
        o.key("r");
        assert!(!o.asks() && o.replying(), "Reply opens at once");
        o.close();
    }
}

/// Done, a star and a read mark on received mail leave the people as they
/// were; a new sent message does not.
#[gpui::test]
fn sec_16_the_people_are_worked_out_once_per_change_of_the_sent_mail(cx: &mut TestAppContext) {
    let worked = || reader::shared().borrow().people_worked_out;
    let mut o = open(cx, &mail("Jane Smith", "jane@new-job.example", PASS, ""), "", false, |_| {});
    let n = worked();
    for (add, remove) in [(Label::Starred, Label::Unread), (Label::Unread, Label::Starred), (Label::Starred, Label::Inbox)] {
        let d = fini_core::LabelDelta { message: MessageId::new("r1-m"), add: [add].into(), remove: [remove].into() };
        o.hub.triage.lock().unwrap().inbox.apply_delta(&me(), &d);
        let rev = o.shared.borrow().mailbox.messages.rev();
        o.mirror();
        reader::sender::known(&o.shared);
        assert_ne!(o.shared.borrow().mailbox.messages.rev(), rev, "the window has the change");
        assert_eq!(worked(), n, "not worked out again");
    }
    sent(&mut o.hub.triage.lock().unwrap(), &[("Jane", "jane@new-job.example")]);
    o.mirror();
    reader::sender::known(&o.shared);
    assert_eq!(worked(), n + 1);
    o.close();
}

/// Someone who only wrote to the user is not known, and a person becomes
/// known when the user writes to them, on the open message too.
#[gpui::test]
fn sec_16_known_means_written_to(cx: &mut TestAppContext) {
    let m = mail("Jane Smith", "jane@new-job.example", PASS, "");
    let mut o = open(cx, &m, "", false, |_| {});
    assert_eq!(o.lines(), AMBER);
    sent(&mut o.hub.triage.lock().unwrap(), &[("Jane Smith", "jane@acme.com.au"), ("Jane", "jane@new-job.example")]);
    o.mirror();
    assert_eq!(o.lines(), NONE, "written to at this address now");
    o.close();
    // Both of Jane's addresses are known; at a public mail domain nothing
    // but the address itself says so.
    let two = |t: &mut Triage| sent(t, &[("Jane Smith", "jane@acme.com.au"), ("Jane Smith", "jane.s@gmail.com")]);
    let mut o = open(cx, &mail("Jane Smith", "jane.s@gmail.com", PASS, ""), "", false, two);
    assert_eq!(o.lines(), NONE, "{}", o.text());
    o.close();
    // A message waiting in the Outbox counts as written.
    let mut o = open(cx, &m, "", false, |_| {});
    assert_eq!(o.lines(), AMBER);
    let send = fini_app::compose::store::StoredSend {
        key: "k1".into(),
        account: "me".into(),
        draft: None,
        thread: None,
        rfc822: vec![].into(),
        release_at_ms: i64::MAX,
        state: fini_app::compose::store::SendState::Held,
        done_thread: None,
        snapshot: fini_app::compose::store::Snapshot { cc: "Jane <jane@new-job.example>".into(), ..Default::default() },
        attempts: 0,
        next_try_ms: i64::MAX,
        draft_gone: false,
        send_anyway: false,
        seen: Default::default(),
        unsure_since_ms: None,
        was: None,
    };
    fini_app::compose::engine(&o.shared).borrow_mut().sends.push(send);
    o.vcx.update(|w, _| w.refresh());
    o.vcx.run_until_parked();
    assert_eq!(o.lines(), NONE, "in the Outbox");
    o.close();
    // Lee wrote first from one address; another Lee is no surprise.
    let mut o = open(cx, &mail("Lee Wong", "lee@two.example", PASS, ""), "", false, |t| {
        let mut m = Message::fixture("l1", "l1", "me");
        m.from = Address::new(Some("Lee Wong"), "lee@one.example");
        t.ingest(MailItem::new(m), NOW);
    });
    assert_eq!(o.lines(), NONE);
    o.close();
}

#[gpui::test]
fn sec_15_mail_the_user_sent_is_never_judged(cx: &mut TestAppContext) {
    let mut o = open(cx, &mail("Pat Example", "me@fini-user.com.au", FAIL, ""), "", false, |_| {});
    assert_eq!(o.lines(), RED, "received in the user's own name");
    o.shared.borrow_mut().mailbox.messages.get_mut(&MessageId::new("r1-m")).unwrap().labels.insert(Label::Sent);
    let m = o.shared.borrow().mailbox.messages[&MessageId::new("r1-m")].clone();
    assert_eq!(reader::sender::notice(&o.shared, &m), None);
    o.close();
}

fn risk(o: &mut Open) -> (fini_store::attachments::Risk, String) {
    let t = fini_core::ids::ThreadId::new("r1");
    o.view.update(o.vcx, |v, _| {
        fini_app::attachments::area(&mut v.model, |a, w| {
            assert!(a.show_message(w, &t, &MessageId::new("r1-m")));
            let x = a.strip.assessment(a.strip.chips()[0]);
            (x.level, x.tooltip())
        })
        .unwrap()
    })
}

/// The reader's chip and the strip behind Open say the same.
#[gpui::test]
fn att_38_the_files_of_an_unconfirmed_or_waiting_sender_are_marked(cx: &mut TestAppContext) {
    use fini_store::attachments::Risk;
    let mut o = open(cx, &mail("New", "new@strict.example", FAIL, ""), "", false, |_| {});
    assert!(o.drawn("attachment-0-0") && o.drawn("attachment-risk-0-0"));
    assert_eq!(risk(&mut o), (Risk::Caution, "raised: sender failed DMARC".into()));
    o.close();

    let mut o = open(cx, &mail("New", "new@nowhere.example", PASS, ""), "", true, |_| {});
    assert!(o.drawn("attachment-risk-0-0"), "waiting in the Screener");
    assert_eq!(risk(&mut o).1, "raised: first-time sender in Screener");
    // Out of the Screener by any other way, the open card follows too.
    let id = MessageId::new("r1-m");
    for waiting in [false, true] {
        let mut st = o.shared.borrow().mailbox.messages[&id].labels.clone();
        if waiting { st.insert(Label::Screener) } else { st.remove(&Label::Screener) };
        o.shared.borrow_mut().mailbox.messages.get_mut(&id).unwrap().labels = st;
        let card = reader::states().last().unwrap().clone();
        reader::sender::refresh(&mut card.borrow_mut(), &o.shared);
        assert_eq!(card.borrow().cards[0].in_screener, waiting);
    }
    drop(o.hub.triage.lock().unwrap().screen_in(&me(), &SenderKey::Address("new@nowhere.example".into()), MailClass::Important, NOW));
    o.mirror();
    o.run("fini.go_to.inbox");
    o.pick();
    assert!(o.drawn("attachment-0-0") && !o.drawn("attachment-risk-0-0"), "allowed");
    assert_eq!(risk(&mut o).0, Risk::None);
    o.close();
}

// ---- how much honest mail carries a line (D192) ---------------------------

/// The labelled mail of fini-rules' fixture: name, address, results, flags.
fn corpus() -> Vec<(String, String, String, String)> {
    include_str!("../../../fini-rules/tests/fixtures/patrick-100.txt")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split('|').map(str::trim).collect();
            let dmarc = if f.get(6).is_some_and(|x| x.contains("dmarc")) { "fail" } else { "pass" };
            let dkim = if f[5] == "-" || f[5].is_empty() { "none".into() } else { format!("pass header.d={}", f[5]) };
            (f[1].into(), f[2].into(), format!("spf=none; dkim={dkim}; dmarc={dmarc} header.from=@D"), f[4].replace(" ;; ", "\r\n"))
        })
        .collect()
}

/// The examples the shipped packs are tested with, and mail from every domain in them.
fn pack_examples() -> Vec<(String, String, String, String)> {
    let src = include_str!("../../../fini-rules/tests/pipeline.rs");
    let row = |n: &str, e: &str| (n.to_string(), e.to_string(), PASS.to_string(), String::new());
    let mut v: Vec<_> = src
        .split("mail(\"")
        .skip(1)
        .filter_map(|c| {
            let mut f = c.split('"');
            let (name, _, email) = (f.next()?, f.next()?, f.next()?);
            email.contains('@').then(|| row(name, email))
        })
        .collect();
    assert!(v.len() > 60, "{} examples read", v.len());
    v.extend(fini_rules::pack::shipped_domains().into_iter().map(|d| row("Service", &format!("no-reply@{d}"))));
    v
}

/// The lines over that mail, the packs' examples and the design's mail, for a user who has written to `known`.
fn lines_over(known: &[(&str, &str)]) -> Vec<String> {
    let shared: SharedRef = std::rc::Rc::new(std::cell::RefCell::new(fini_app::views::main::model::Shared::new(Mailbox::default(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let mut t = Triage::with_defaults();
    t.add_account(AccountInfo::new(Account::new(me(), "me@fini-user.com.au", ProviderKind::Gmail, Ownership::Mine), "ME", "account.1"));
    sent(&mut t, known);
    mirror(&Hub::new(t), &mut shared.borrow_mut().mailbox);
    let mut all = corpus();
    all.extend(pack_examples());
    for scene in ["inbox", "critical", "screener", "thread", "marketing", "notifications"] {
        all.extend(fini_app::design_capture::mail(scene).letters.into_iter().map(|l| (l.from_name, l.from_email, PASS.to_string(), l.headers)));
    }
    let mut out: Vec<String> = vec![];
    all.sort();
    all.dedup();
    for (name, email, results, more) in &all {
        let more = if more.is_empty() || more.ends_with("\r\n") { more.clone() } else { format!("{more}\r\n") };
        let raw = mail(name, email, results, &more).raw("");
        let mut m = Message::fixture("c", "c", "me");
        m.from = Address::new(Some(name.as_str()), email.as_str());
        let id = m.id.clone();
        reader::configure(|s| {
            let mut src = MemorySource::default();
            src.insert(id, raw);
            s.source = Box::new(src);
        });
        out.extend(reader::sender::notice(&shared, &m).map(|n| format!("{name} <{email}>: {}{}", if n.is_red() { "RED " } else { "" }, n.text())));
    }
    out.sort();
    out.dedup();
    println!("{} messages, {} lines\n{}", all.len(), out.len(), out.join("\n"));
    out
}

/// The fixture has one failed message, a forged DocuSign, and it is the only
/// one named for someone who has written to nobody. Writing to one client
/// names the clients whose domains differ from it in a letter.
#[test]
fn sec_16_the_lines_over_the_fixture_mail() {
    let red = "DocuSign <dse@docusign.net>: RED This may not be from docusign.net: it failed the sender check";
    assert_eq!(lines_over(&[]), [red]);
    let near = |n: &str, e: &str| format!("{n} <{e}>: {} looks like client-a.example but is a different domain", e.split('@').nth(1).unwrap());
    let want = [red.to_string(), near("Kate", "kate@client-b.example"), near("Lee", "lee@client-c.example"), near("Sam", "sam@client-b.example")];
    assert_eq!(lines_over(&[("Jane Client", "jane@client-a.example")]), want);
}

/// Said without a warning, because honest invoices look like this, and never
/// hidden, because false ones sent through a real service do too.
#[gpui::test]
fn sec_16_a_service_says_plainly_where_replies_go(cx: &mut TestAppContext) {
    const UNKNOWN: &str = "spf=none; dkim=none; dmarc=none";
    for from in ["messaging-service@post.xero.com", "dse_na2@docusign.net", "calendar-notification@google.com"] {
        for (who, results, plain, amber) in [
            ("sales@supplier.example", PASS, true, false),
            ("sales@supplier.example", UNKNOWN, false, true),
            ("kim@harbourside.com", PASS, false, false),
        ] {
            let more = format!("Reply-To: {who}\r\n");
            let mut o = open(cx, &mail("Supplier", from, results, &more), "", false, |_| {});
            assert_eq!(o.lines(), [false, false, amber], "{from} to {who}: {}", o.text());
            assert_eq!(o.drawn("reply-to-service-0"), plain, "{from} to {who}: {}", o.text());
            if plain {
                assert_eq!(o.text(), format!("Replies go to {who}"));
                o.key("r");
                assert!(!o.asks() && o.replying(), "Reply opens at once");
            }
            o.close();
        }
    }
}
