//! Compose (05 CMP) against local mocks only: the mock Gmail server (through
//! fini-sync's test support, D120) for drafts and send-as, fini-send's mock send endpoint for
//! sends, both on 127.0.0.1:0. No network, no real account, no real send.

use fini_app::compose::composer::{Field, SigState};
use fini_app::compose::signature;
use fini_app::compose::original::Attachment;
use fini_app::compose::store::{MemoryStore, SendState};
use fini_app::compose::{self, engine::Backend, EngineRef};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::compose::ComposeFocus;
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::{Health, Mailbox, View};
use fini_app::views::main::model::{Pane, Placement, Request, Shared, SharedRef, WindowModel};
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::label::Label;
use fini_core::mail::Address;
use fini_core::HumanCaller;
use fini_sync::test_support::{google_account_on_mock, MockGmail, SendAs};
use fini_provider::model::DraftContent;
use fini_provider::Provider;
use fini_send::mock::{offline_url, MockGmail as MockSend, StaticTokens};
use fini_send::GmailSendProvider;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

pub const T0: i64 = 1_765_700_000_000;

// ------------------------------------------------------------------ harness

pub struct Account {
    pub gmail: Arc<MockGmail>,
    pub provider: Arc<dyn Provider>,
    pub send: MockSend,
}

pub struct Env {
    pub rt: tokio::runtime::Runtime,
    pub shared: SharedRef,
    pub eng: EngineRef,
    pub me: Account,
    pub dev: Account,
    store: MemoryStore,
    /// The store, once a test has put a source in it.
    sealed: std::cell::OnceCell<whole_source::Stored>,
}

fn send_as(list: &[(&str, &str, &str, bool)]) -> Vec<SendAs> {
    list.iter()
        .map(|(email, name, sig, primary)| {
            serde_json::from_value(serde_json::json!({
                "sendAsEmail": email, "displayName": name, "signature": sig,
                "isPrimary": primary, "isDefault": primary,
                "verificationStatus": if *primary { serde_json::Value::Null } else { "accepted".into() }
            }))
            .unwrap()
        })
        .collect()
}

async fn account(id: &str, aliases: &[(&str, &str, &str, bool)]) -> Account {
    let gmail = MockGmail::start_empty().await;
    gmail.with(|s| s.send_as = send_as(aliases));
    let (provider, _auth, _secrets) = google_account_on_mock(&gmail, id, aliases[0].0);
    Account { gmail, provider, send: MockSend::start() }
}

const ME_SIG: &str = "<div><b>Pat Example</b><br><a href=\"https://pat.example.com\">pat.example.com</a></div>";
const BILLING_SIG: &str = "<div><b>Deverge Billing</b><br><a href=\"https://deverge.example\">Deverge</a></div>";
const DEV_SIG: &str = "<div>Pat — Deverge</div>";

pub fn mailbox() -> Mailbox {
    Builder::default()
        .account("me", "ME", "pat@example.com")
        .account("dev", "DEV", "pat@deverge.example")
        .thread("me", "t1", "Kate Client", "Invoice 42", fini_core::class::MailClass::Important, &[])
        .thread("dev", "t2", "Sam Vendor", "Contract", fini_core::class::MailClass::Important, &[])
        .thread("me", "t3", "Lee Other", "Lunch", fini_core::class::MailClass::Important, &[])
        .build()
}

pub fn env() -> Env {
    env_with(false)
}

/// `launch_order`: the send-as lists arrive before compose knows the
/// accounts, as at a real launch (the account list reaches compose only when
/// a window first links it). The other order is how the tests always ran.
fn env_with(launch_order: bool) -> Env {
    let _ = HumanCaller::for_tests();
    compose::install_human(HumanCaller::for_tests());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (me, dev) = rt.block_on(async {
        let me = account("me", &[("pat@example.com", "Pat Example", ME_SIG, true), ("alias@example.com", "Pat (Alias)", "<div>Pat — alias desk</div>", false)]).await;
        let dev = account("dev", &[("pat@deverge.example", "Pat", DEV_SIG, true), ("billing@deverge.example", "Deverge Billing", BILLING_SIG, false), ("empty@deverge.example", "No Sig", "", false)]).await;
        (me, dev)
    });
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mailbox(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let eng = compose::engine(&shared);
    let store = MemoryStore::default();
    {
        let mut e = eng.borrow_mut();
        e.set_store(Box::new(store.clone()));
        e.set_clock(T0);
        e.recovered = true;
        for (id, a) in [("me", &me), ("dev", &dev)] {
            let send = Arc::new(GmailSendProvider::with_base_url(a.send.url.clone(), Arc::new(StaticTokens("ya29.test"))));
            e.register(AccountId::new(id), Backend { drafts: a.provider.clone(), send });
        }
        if !launch_order {
            e.sync_accounts(&shared.borrow().mailbox.accounts);
        }
    }
    let env = Env { rt, shared, eng, me, dev, store, sealed: Default::default() };
    env.pump();
    if launch_order {
        env.eng.borrow_mut().sync_accounts(&env.shared.borrow().mailbox.accounts);
    }
    env
}

/// The HTML a Gmail signature becomes once it has seeded Fini's copy
/// (D175): Gmail's own HTML, through the signature policy.
fn seeded(html: &str) -> String {
    signature::sanitize(html)
}

/// What the banner has said and compose has still to say, oldest first.
pub fn said(shared: &SharedRef, eng: &EngineRef) -> Vec<String> {
    shared.borrow().mailbox.notices.iter().chain(&eng.borrow().notices).cloned().collect()
}

impl Env {
    pub fn said(&self) -> Vec<String> {
        said(&self.shared, &self.eng)
    }

    /// The person has read it all.
    pub fn read(&self) {
        self.shared.borrow_mut().mailbox.notices.clear();
        self.eng.borrow_mut().notices.clear();
    }

    fn pump(&self) {
        self.rt.block_on(compose::pump(&self.eng));
    }

    pub fn window(&self) -> WindowModel {
        let mut w = WindowModel::new(self.shared.clone(), WindowKind::Viewer);
        w.width = 1300.0;
        w.height = 800.0;
        w
    }

    /// Open the window a compose request asked for.
    pub fn compose_window(&self, w: &mut WindowModel) -> WindowModel {
        let d = w.requests.iter().rev().find_map(|r| if let Request::OpenCompose(d) = r { Some(d.clone()) } else { None }).expect("compose window requested");
        w.requests.clear();
        let mut cw = WindowModel::compose_window(self.shared.clone(), *d);
        cw.run("fini.compose.tick");
        cw
    }

    pub fn advance(&self, ms: i64) {
        self.eng.borrow_mut().advance(ms);
    }

    /// Open a draft: it is fetched, then shown.
    fn open_draft(&self, w: &mut WindowModel, draft: &str) {
        w.run_arg("fini.draft.open", Some(draft));
        self.pump();
        w.run("fini.compose.tick");
    }

    /// Wait for autosave and run every provider call.
    fn settle(&self, w: &mut WindowModel) {
        w.run("fini.compose.tick");
        self.advance(compose::engine::AUTOSAVE_MS + 1);
        w.run("fini.compose.tick");
        self.pump();
    }

    pub fn drafts(&self, a: &Account) -> Vec<(String, Vec<u8>)> {
        self.rt.block_on(async {
            let mut out = vec![];
            for d in a.provider.list_drafts().await.unwrap() {
                out.push((d.provider_draft_id.clone(), a.provider.get_raw(&d.provider_message_id).await.unwrap()));
            }
            out
        })
    }

    pub fn sent(&self, a: &Account) -> Vec<Vec<u8>> {
        a.send.sent_raw()
    }

    fn select(&self, w: &mut WindowModel, thread: &str) {
        let i = w.rows().iter().position(|r| r.thread.as_str() == thread).expect("row");
        w.cursor = i;
        w.run("fini.open");
    }

    /// Give a synced message raw bytes (the reader's cache) and matching headers.
    fn original(&self, thread: &str, raw: &str) {
        let mid = MessageId::new(format!("{thread}-m1"));
        let raw = raw.replace('\n', "\r\n");
        let p = mail_parser::MessageParser::new().parse(raw.as_bytes()).unwrap();
        {
            let mut s = self.shared.borrow_mut();
            let m = s.mailbox.messages.get_mut(&mid).unwrap();
            if let Some(id) = p.message_id() {
                m.rfc822_id = Some(format!("<{id}>"));
            }
            // Sync keeps these from the same headers; a Reply-To it does not.
            let o = compose::original::Original::parse(m.account_id.clone(), mid.clone(), m.thread_id.clone(), raw.as_bytes());
            (m.from, m.to, m.cc) = (o.from, o.to, o.cc);
        }
        self.sealed.get_or_init(whole_source::stored).seal(mid.as_str(), &raw);
    }

    /// Reply, reply all or forward, once the message's source has been read
    /// from the store. A message no test gave one has a plain one there.
    fn answer(&self, w: &mut WindowModel, cmd: &str) {
        if let Some(m) = w.focused_thread().and_then(|t| self.shared.borrow().mailbox.latest(&t).cloned()) {
            let st = self.sealed.get_or_init(whole_source::stored);
            if !st.has(m.id.as_str()) {
                let id = m.rfc822_id.clone().unwrap_or_default();
                let to = m.to.iter().map(|a| a.email.clone()).collect::<Vec<_>>().join(", ");
                st.seal(m.id.as_str(), &format!("From: {}\nTo: {to}\nSubject: {}\nDate: Mon, 8 Dec 2026 09:00:00 +1100\nMessage-ID: {id}\nContent-Type: text/plain; charset=utf-8\n\n{}\n", m.from.email, m.subject, m.snippet));
            }
        }
        w.run(cmd);
        self.pump();
        w.run("fini.compose.tick");
    }

    fn active(&self, w: &WindowModel) -> compose::composer::ComposerId {
        let e = self.eng.borrow();
        let host = w.compose.as_ref().expect("composer open");
        e.composers
            .values()
            .filter(|c| !e.closed.contains(&c.id))
            .find(|c| c.body == host.draft.body.text && c.reply_thread == host.draft.reply_to)
            .map(|c| c.id)
            .expect("composer for host")
    }

    pub fn type_body(&self, w: &mut WindowModel, s: &str) {
        if let Some(h) = w.compose.as_mut() {
            h.draft.focus = ComposeFocus::Body;
        }
        w.edit(Some(s));
        w.run("fini.compose.tick");
    }

    pub fn type_field(&self, w: &mut WindowModel, s: &str) {
        if let Some(h) = w.compose.as_mut() {
            h.draft.focus = ComposeFocus::Recipients;
        }
        w.edit(Some(s));
        w.run("fini.compose.tick");
    }
}

fn parse(raw: &[u8]) -> fini_mime::ParsedMessage {
    fini_mime::ParsedMessage::parse(raw)
}

fn header(raw: &[u8], name: &str) -> Option<String> {
    parse(raw).headers.iter().find(|h| h.name.eq_ignore_ascii_case(name)).map(|h| h.value.clone())
}

fn text_part(raw: &[u8]) -> String {
    parse(raw).text_bodies.first().map(|t| t.text.clone()).unwrap_or_default()
}

fn html_part(raw: &[u8]) -> Option<String> {
    parse(raw).html_bodies.first().cloned()
}

/// Content types of every part, in order.
fn part_types(raw: &[u8]) -> Vec<String> {
    let m = mail_parser::MessageParser::new().parse(raw).unwrap();
    m.parts()
        .filter_map(|p| p.content_type().map(|c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or("")).to_ascii_lowercase()))
        .collect()
}

const HTML_ORIGINAL: &str = "From: Kate Client <kate@client.example>
To: Pat <pat@example.com>
Subject: Invoice 42
Date: Mon, 8 Dec 2026 09:00:00 +1100
Message-ID: <orig-42@client.example>
References: <earlier-1@client.example>
MIME-Version: 1.0
Content-Type: multipart/related; boundary=\"rel\"

--rel
Content-Type: text/html; charset=utf-8

<div dir=\"ltr\"><p>Hi Pat,</p><p>Please find <b>invoice 42</b>.</p><img src=\"cid:logo@client\" alt=\"logo\"><p>Second sentence here.</p></div>
--rel
Content-Type: image/png
Content-ID: <logo@client>
Content-Disposition: inline
Content-Transfer-Encoding: base64

iVBORw0KGgo=
--rel--
";

fn sent_one(env: &Env, a: &Account) -> Vec<u8> {
    let v = env.sent(a);
    assert_eq!(v.len(), 1, "exactly one message sent");
    v[0].clone()
}

/// Press Send, let the hold expire, run the send.
fn send_and_release(env: &Env, w: &mut WindowModel) {
    w.run("fini.send");
    env.advance(10_001);
    w.run("fini.compose.tick");
    env.pump();
}

// ---------------------------------------------------------------- surfaces

/// A received subject can decode to several lines. What Fini sends from it has
/// one subject line and only the recipients the composer shows.
/// Every account has synced: its drafts are looked at.
pub fn sync_all(eng: &compose::EngineRef) {
    let mut e = eng.borrow_mut();
    for a in e.backends.keys().cloned().collect::<Vec<_>>() {
        e.sync_drafts(&a);
    }
}

#[test]
fn cmp_26_a_subject_of_several_lines_is_sent_as_one() {
    use fini_app::compose::composer::{Composer, Kind};
    use fini_app::compose::{mime, original::{Attachment, Original}};
    use fini_core::ids::{AccountId, MessageId, ThreadId};
    let env = env();
    let raw = b"From: Kate <kate@client.example>\r\nTo: pat@example.com\r\nMessage-ID: <a@client.example>\r\nSubject: =?utf-8?Q?Hi=0D=0ABcc:_other@example.net?=\r\n\r\nHello\r\n";
    let o = Original::parse(AccountId::new("me"), MessageId::new("m"), ThreadId::new("t"), raw);
    assert!(o.subject.contains('\n'), "the fixture has a line break: {:?}", o.subject);
    let check = |c: &Composer, what: &str| {
        let sent = mime::build(c, 1_765_700_000).unwrap();
        let m = mail_parser::MessageParser::new().parse(&sent).unwrap();
        assert!(m.bcc().is_none(), "{what}: {}", String::from_utf8_lossy(&sent));
        assert!(m.subject().unwrap().ends_with("Hi Bcc: other@example.net"), "{what}: {:?}", m.subject());
    };
    for kind in [Kind::Reply, Kind::ReplyAll, Kind::Forward] {
        let id = env.eng.borrow_mut().respond(kind, &o, None);
        let c = env.eng.borrow().get(id).unwrap().clone();
        check(&c, &format!("{kind:?}"));
        // However the text got there, and whichever line break it uses.
        for brk in ["\n", "\r", "\r\n", "\u{2028}", "\u{85}", "\n\r\n "] {
            let mut c = c.clone();
            c.subject = format!("Hi{brk}Bcc: other@example.net");
            c.attachments.push(Attachment { name: format!("a{brk}Bcc: other@example.net"), mime: "text/plain".into(), bytes: b"x".to_vec(), inline_cid: None });
            check(&c, brk);
        }
    }
}

/// Text of several lines pasted into the header fields, up to the message in
/// Gmail: each header is its own, and a line in To, Cc or Bcc is a recipient.
#[test]
fn cmp_26_lines_pasted_into_the_header_fields_add_no_header() {
    // A break that is sent, or one that leaves no address: then Send waits.
    for brk in ["\n", "\r\n", "\r", "\u{85}", "\u{2028}"] {
        for (field, text) in [
            ("subject", format!("Plans{brk}X-Extra: yes")),
            ("to", format!("kate@client.example{brk}lee@client.example")),
            ("cc", format!("kate@client.example{brk}lee@client.example")),
            ("bcc", format!("kate@client.example{brk}lee@client.example")),
            ("to", format!("\"Kate{brk}X-Extra: yes\" <kate@client.example>")),
            ("to", format!("kate@client.example{brk}X-Extra: yes")),
        ] {
            let case = format!("{field}: {text:?}");
            let env = env();
            let mut w = env.window();
            w.run("fini.compose");
            let mut cw = env.compose_window(&mut w);
            env.type_body(&mut cw, "Words");
            if field != "to" {
                cw.run_arg("fini.compose.field", Some("to"));
                cw.edit(Some("pat@client.example, "));
            }
            cw.run_arg("fini.compose.field", Some(field));
            cw.edit(Some(&text));
            cw.run("fini.compose.tick");
            let id = env.active(&cw);
            let stands = {
                let e = env.eng.borrow();
                let c = e.get(id).unwrap();
                match field {
                    "subject" => c.subject.clone(),
                    "to" => c.to.clone(),
                    "cc" => c.cc.clone(),
                    _ => c.bcc.clone(),
                }
            };
            cw.run("fini.send");
            env.advance(10_001);
            w.run("fini.compose.tick");
            env.pump();
            let sent = env.sent(&env.me);
            println!("PASTED {case} stands as {stands:?}, sent {}", sent.len());
            let ends_a_line = brk != "\u{85}";
            let goes = field == "subject" || text.starts_with('"') || ends_a_line && text.ends_with("lee@client.example");
            assert_eq!(sent.len(), usize::from(goes), "{case}");
            let Some(raw) = sent.first() else { continue };
            let raw = String::from_utf8_lossy(raw).into_owned();
            let head = raw.split("\r\n\r\n").next().unwrap();
            println!("HEAD {head:?}");
            assert!(!head.split(['\r', '\n']).any(|l| l.to_ascii_lowercase().starts_with("x-extra")), "{case}: {head}");
            let m = mail_parser::MessageParser::new().parse(raw.as_bytes()).unwrap();
            if text.ends_with("lee@client.example") {
                let name = match field {
                    "to" => "To",
                    "cc" => "Cc",
                    _ => "Bcc",
                };
                let value = parse(raw.as_bytes()).header(name).unwrap().value.clone();
                let got: Vec<String> = compose::addr::addresses(&value.replace(['\r', '\n'], "")).into_iter().map(|a| a.email).collect();
                assert_eq!(got, ["kate@client.example", "lee@client.example"], "{case}");
            }
            if field == "subject" {
                assert_eq!(m.subject(), Some("Plans X-Extra: yes"), "{case}");
            }
        }
    }
}

#[test]
fn cmp_01_r_opens_inline_reply_with_body_focus() {
    // Seven first replies, judged on the median: one pause of the machine does
    // not count, slowness that most of them have does.
    let mut times = vec![];
    let mut reply = || {
        let env = env();
        let mut w = env.window();
        env.select(&mut w, "t1");
        w.focus = Pane::Reader;
        let start = std::time::Instant::now();
        w.run("fini.reply");
        times.push(start.elapsed());
        (env, w)
    };
    for _ in 0..6 {
        reply();
    }
    let (_env, mut w) = reply();
    eprintln!("cmp_01 R {times:?}");
    times.sort();
    assert!(times[3] < std::time::Duration::from_millis(100), "the median of {times:?}");
    let host = w.compose.as_ref().expect("inline composer");
    assert_eq!(host.placement, Placement::Inline);
    assert_eq!(host.draft.reply_to, Some(ThreadId::new("t1")));
    assert_eq!(host.draft.focus, ComposeFocus::Body);
    assert_eq!(w.focus, Pane::Compose);
    // Typed characters reach the body with no click.
    w.edit(Some("Thanks Kate"));
    assert_eq!(w.compose.as_ref().unwrap().draft.body.text, "Thanks Kate");
    // A and F open reply-all and forward inline too.
    w.run("fini.compose.discard");
    w.run("fini.forward");
    assert_eq!(w.compose.as_ref().unwrap().placement, Placement::Inline);
}

#[test]
fn cmp_02_c_three_times_three_windows_three_drafts() {
    let env = env();
    let mut w = env.window();
    let mut windows = vec![];
    for i in 0..3 {
        w.run("fini.compose");
        let mut cw = env.compose_window(&mut w);
        env.type_body(&mut cw, &format!("draft number {i}"));
        windows.push(cw);
    }
    env.pump();
    for cw in &mut windows {
        env.settle(cw);
    }
    let drafts = env.drafts(&env.me);
    assert_eq!(drafts.len(), 3, "three distinct provider drafts");
    let bodies: Vec<String> = drafts.iter().map(|(_, r)| text_part(r)).collect();
    for i in 0..3 {
        assert!(bodies.iter().any(|b| b.contains(&format!("draft number {i}"))), "{bodies:?}");
    }
}

#[test]
fn cmp_03_pop_out_keeps_text_recipients_attachments_cursor() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t3");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Inline text here");
    w.compose.as_mut().unwrap().draft.body.set_cursor(6);
    w.run("fini.compose.field");
    env.type_field(&mut w, ", extra@example.com");
    let dir = crate::scratch::dir().join(format!("fini-cmp03-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("notes.pdf");
    std::fs::write(&f, b"%PDF-1.4 notes").unwrap();
    w.run_arg("fini.compose.attach", Some(f.to_str().unwrap()));
    let before = env.eng.borrow().get(env.active(&w)).unwrap().clone();
    w.compose.as_mut().unwrap().draft.body.set_cursor(6);
    w.run("fini.compose.pop_out");
    assert!(w.compose.is_none(), "inline composer gone");
    let cw = env.compose_window(&mut w);
    let host = cw.compose.as_ref().unwrap();
    assert_eq!(host.placement, Placement::Window);
    assert_eq!(host.draft.body.text, "Inline text here");
    assert_eq!(host.draft.body.cursor, 6);
    let e = env.eng.borrow();
    let c = e.composers.values().find(|c| c.id == before.id).unwrap();
    assert_eq!(c.to, before.to);
    assert!(c.to.contains("extra@example.com"));
    assert_eq!(c.attachments.len(), 1);
    assert_eq!(c.attachments[0].name, "notes.pdf");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn cmp_04_leaving_thread_keeps_draft_marker_and_restores() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Half-written reply");
    w.run("fini.compose.close"); // Esc
    assert!(w.compose.is_none());
    w.run("fini.next"); // J: leave the thread
    w.run("fini.next");
    let row = w.rows().into_iter().find(|r| r.thread.as_str() == "t1").unwrap();
    let has_marker = env.shared.borrow().mailbox.thread_messages(&row.thread).iter().any(|m| m.labels.contains(&Label::Draft));
    assert!(has_marker, "thread row shows the draft marker");
    env.select(&mut w, "t1"); // return to it
    let host = w.compose.as_ref().expect("composer reopens");
    assert_eq!(host.draft.body.text, "Half-written reply");
    env.pump();
    assert_eq!(env.drafts(&env.me).len(), 1, "saved as a provider draft on close");
}

// --------------------------------------------------- reply, reply-all, forward

#[test]
fn cmp_05_reply_sets_in_reply_to_references_and_thread() {
    let env = env();
    env.original("t1", HTML_ORIGINAL);
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Paid, thanks.");
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.me);
    assert_eq!(header(&raw, "In-Reply-To").unwrap().trim(), "<orig-42@client.example>");
    let refs = header(&raw, "References").unwrap();
    assert!(refs.contains("<earlier-1@client.example>") && refs.contains("<orig-42@client.example>"), "{refs}");
    let req = &env.me.send.sent()[0];
    assert_eq!(req.body["threadId"], "t1", "sent into the provider thread");
    assert!(header(&raw, "Subject").unwrap().starts_with("Re: Invoice 42"));
}

#[test]
fn cmp_06_reply_all_drops_every_connected_address() {
    let env = env();
    env.original(
        "t2",
        "From: Sam Vendor <sam@vendor.example>
To: pat@deverge.example, billing@deverge.example, colleague@vendor.example
Cc: pat@example.com, sam@vendor.example
Subject: Contract
Message-ID: <c1@vendor.example>
Content-Type: text/plain

Here is the contract.
",
    );
    let mut w = env.window();
    env.select(&mut w, "t2");
    env.answer(&mut w, "fini.reply_all");
    let e = env.eng.borrow();
    let c = e.get(env.active(&w)).unwrap();
    let all: Vec<String> = compose::addr::addresses(&format!("{}, {}", c.to, c.cc)).into_iter().map(|a| a.email).collect();
    assert_eq!(all, vec!["sam@vendor.example", "colleague@vendor.example"]);
}

#[test]
fn cmp_07_bcc_only_reply_all_needs_second_send() {
    let env = env();
    env.original(
        "t1",
        "From: Kate Client <kate@client.example>
To: team@client.example
Subject: Invoice 42
Message-ID: <bcc1@client.example>
Content-Type: text/plain

Secret list.
",
    );
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply_all");
    env.type_body(&mut w, "Noted");
    w.run("fini.send");
    assert!(w.compose.is_some(), "warning instead of sending");
    assert!(w.hint.as_deref().unwrap().contains("Bcc"));
    assert!(env.eng.borrow().sends.is_empty());
    w.run("fini.send");
    assert!(w.compose.is_none());
    env.advance(10_001);
    w.run("fini.compose.tick");
    env.pump();
    assert_eq!(env.sent(&env.me).len(), 1);
}

#[test]
fn cmp_08_forward_header_block_and_removable_attachments() {
    let env = env();
    env.original(
        "t1",
        "From: Kate Client <kate@client.example>
To: pat@example.com
Subject: Invoice 42
Date: Mon, 8 Dec 2026 09:00:00 +1100
Message-ID: <f1@client.example>
MIME-Version: 1.0
Content-Type: multipart/mixed; boundary=\"mix\"

--mix
Content-Type: text/plain

Two invoices attached.
--mix
Content-Type: application/pdf; name=\"a.pdf\"
Content-Disposition: attachment; filename=\"a.pdf\"
Content-Transfer-Encoding: base64

JVBERi0xLjQgYQ==
--mix
Content-Type: application/pdf; name=\"b.pdf\"
Content-Disposition: attachment; filename=\"b.pdf\"
Content-Transfer-Encoding: base64

JVBERi0xLjQgYg==
--mix--
",
    );
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.forward");
    assert_eq!(w.compose.as_ref().unwrap().draft.attachments, vec!["a.pdf", "b.pdf"], "two removable chips");
    env.type_field(&mut w, "accounts@deverge.example");
    w.run_arg("fini.compose.remove_attachment", Some("1"));
    assert_eq!(w.compose.as_ref().unwrap().draft.attachments, vec!["a.pdf"]);
    w.run_arg("fini.compose.attach", None);
    // Put b back by re-forwarding: instead check both in a fresh forward.
    w.run("fini.compose.discard");
    env.answer(&mut w, "fini.forward");
    env.type_field(&mut w, "accounts@deverge.example");
    w.compose.as_mut().unwrap().draft.focus = ComposeFocus::Body;
    w.focus = Pane::Compose;
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.me);
    let m = mail_parser::MessageParser::new().parse(&raw).unwrap();
    let names: Vec<String> = m.root().attachments().filter_map(|p| p.attachment_name().map(str::to_string)).collect();
    assert_eq!(names, vec!["a.pdf", "b.pdf"]);
    let text = text_part(&raw);
    assert!(text.contains("---------- Forwarded message ---------"));
    assert!(text.contains("From: Kate Client <kate@client.example>"));
    assert!(text.contains("Subject: Invoice 42"));
    assert!(text.contains("To: pat@example.com"));
    assert!(text.contains("Date: Mon, 8 Dec 2026"));
}

// ------------------------------------------------------------------ drafts

#[test]
fn cmp_09_draft_created_on_first_edit_saved_after_two_seconds() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t3");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "H");
    env.pump();
    assert_eq!(env.drafts(&env.me).len(), 1, "created on the first edit");
    env.type_body(&mut w, "ello there");
    env.advance(1_000);
    w.run("fini.compose.tick");
    env.pump();
    assert!(!text_part(&env.drafts(&env.me)[0].1).contains("Hello there"), "not yet: typing continues");
    env.advance(2_000);
    w.run("fini.compose.tick");
    env.pump();
    let d = env.drafts(&env.me);
    assert_eq!(d.len(), 1, "updated, not duplicated");
    assert!(text_part(&d[0].1).contains("Hello there"));
    // Blur saves at once.
    env.type_body(&mut w, "!");
    w.focus = Pane::List;
    w.run("fini.compose.tick");
    env.pump();
    assert!(text_part(&env.drafts(&env.me)[0].1).contains("Hello there!"));
}

#[test]
fn cmp_10_remote_edit_applies_and_conflict_offers_both() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Original text");
    env.settle(&mut cw);
    let id = env.active(&cw);
    // Edited in Gmail iOS while closed in Fini: shown after the next sync.
    cw.run("window.close");
    env.pump();
    let (draft_id, raw) = env.drafts(&env.me).remove(0);
    assert!(text_part(&raw).starts_with("Original text"));
    let edited = String::from_utf8(raw.clone()).unwrap().replace("Original text", "Edited on phone");
    env.rt.block_on(env.me.provider.update_draft(&draft_id, &DraftContent { rfc822: edited.into_bytes(), thread_id: None })).unwrap();
    crate::compose::sync_all(&env.eng);
    env.pump();
    assert!(env.eng.borrow().get(id).is_none(), "the old text is not kept");
    // Both changed: a banner offers both versions.
    let mut w2 = env.window();
    env.open_draft(&mut w2, &draft_id);
    let mut cw2 = env.compose_window(&mut w2);
    let id = env.active(&cw2);
    assert_eq!(env.eng.borrow().get(id).unwrap().body, "Edited on phone");
    env.eng.borrow_mut().online = false;
    env.type_body(&mut cw2, " plus desk");
    let raw2 = env.drafts(&env.me).remove(0).1;
    let other = String::from_utf8(raw2).unwrap().replace("Edited on phone", "Phone again");
    env.rt.block_on(env.me.provider.update_draft(&draft_id, &DraftContent { rfc822: other.into_bytes(), thread_id: None })).unwrap();
    // Our autosave has not reached the provider yet (offline): drop the queued write.
    env.eng.borrow_mut().jobs.clear();
    env.eng.borrow_mut().get_mut(id).unwrap().saving = false;
    env.eng.borrow_mut().online = true;
    crate::compose::sync_all(&env.eng);
    env.pump();
    let conflict = env.eng.borrow().get(id).unwrap().conflict.clone().expect("banner");
    assert_eq!(conflict.other_body, "Phone again");
    cw2.run("fini.compose.use_other");
    env.settle(&mut cw2);
    let d = env.drafts(&env.me);
    assert_eq!(d.len(), 1);
    assert_eq!(compose::engine::strip_added(&text_part(&d[0].1)), "Phone again");
    assert!(env.eng.borrow().get(id).unwrap().conflict.is_none());
}

#[test]
fn cmp_10_conflict_keep_this_writes_local_text() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Mine");
    env.settle(&mut cw);
    let (draft_id, raw) = env.drafts(&env.me).remove(0);
    let id = env.active(&cw);
    env.type_body(&mut cw, " edited offline");
    env.eng.borrow_mut().jobs.clear();
    let other = String::from_utf8(raw).unwrap().replace("Mine", "Theirs");
    env.rt.block_on(env.me.provider.update_draft(&draft_id, &DraftContent { rfc822: other.into_bytes(), thread_id: None })).unwrap();
    crate::compose::sync_all(&env.eng);
    env.pump();
    assert!(env.eng.borrow().get(id).unwrap().conflict.is_some());
    cw.run("fini.compose.keep_this");
    env.settle(&mut cw);
    let d = env.drafts(&env.me);
    assert_eq!(d.len(), 1);
    assert!(text_part(&d[0].1).contains("Mine edited offline"));
}

// ------------------------------------------------------------- identity

#[test]
fn cmp_11_reply_from_is_the_alias_it_was_delivered_to() {
    let env = env();
    env.original(
        "t2",
        "Delivered-To: billing@deverge.example
From: Sam Vendor <sam@vendor.example>
To: accounts@deverge.example
Subject: Contract
Message-ID: <d1@vendor.example>
Content-Type: text/plain

Invoice query.
",
    );
    let mut w = env.window();
    env.select(&mut w, "t2");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Looking into it");
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.dev);
    assert!(header(&raw, "From").unwrap().contains("billing@deverge.example"));
}

#[test]
fn cmp_12_from_lists_every_alias_grouped_and_keyboard_picks() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    cw.run("fini.compose.from"); // Cmd-Shift-M
    let list = env.eng.borrow().identities.picker();
    let emails: Vec<(String, String)> = list.iter().map(|(a, al)| (a.to_string(), al.email.clone())).collect();
    assert_eq!(
        emails,
        vec![
            ("me".into(), "pat@example.com".into()),
            ("me".into(), "alias@example.com".into()),
            ("dev".into(), "pat@deverge.example".into()),
            ("dev".into(), "billing@deverge.example".into()),
            ("dev".into(), "empty@deverge.example".into()),
        ],
        "all aliases from all accounts, grouped by account"
    );
    assert_eq!(cw.context(), "Autocomplete", "arrows and Enter drive the list");
    cw.run("autocomplete.next");
    cw.run("autocomplete.next");
    cw.run("autocomplete.next");
    cw.run("autocomplete.accept");
    let id = env.active(&cw);
    let e = env.eng.borrow();
    assert_eq!(e.get(id).unwrap().from, "billing@deverge.example");
    assert!(e.picker.is_none());
}

#[test]
fn cmp_13_cross_account_from_moves_draft_and_warns() {
    let env = env();
    env.original("t1", HTML_ORIGINAL);
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Moving this");
    env.settle(&mut w);
    assert_eq!(env.drafts(&env.me).len(), 1);
    w.run_arg("fini.compose.from.choose", Some("pat@deverge.example"));
    env.pump();
    assert!(env.drafts(&env.me).is_empty(), "deleted from the old account");
    let d = env.drafts(&env.dev);
    assert_eq!(d.len(), 1, "exists only in Deverge's Drafts");
    assert_eq!(header(&d[0].1, "In-Reply-To").unwrap().trim(), "<orig-42@client.example>");
    let id = env.active(&w);
    let e = env.eng.borrow();
    let c = e.get(id).unwrap();
    assert!(c.thread.is_none(), "provider thread id dropped");
    assert!(c.warnings.iter().any(|x| x.starts_with("Sending from DEV starts a new thread in DEV's mailbox")), "{:?}", c.warnings);
}

#[test]
fn cmp_14_aliases_fetched_before_compose_knows_the_account_still_sign() {
    // Patrick's 0.1.17 bug (D174): at launch the sendAs list reached the
    // engine before the account did and was dropped, so no signature.
    let env = env_with(true);
    let mut w = env.window();
    w.run("fini.compose");
    let cw = env.compose_window(&mut w);
    let id = env.active(&cw);
    assert_eq!(env.eng.borrow().get(id).unwrap().signature_html.as_deref(), Some(seeded(ME_SIG).as_str()), "the new message is signed");
    // Settings holds the seeded row: Gmail's HTML as Gmail held it (D175).
    assert_eq!(env.shared.borrow().settings.signature_for("pat@example.com").as_deref(), Some(seeded(ME_SIG).as_str()));
    // The aliases are kept too, so the From picker offers them (0.1.17 had none).
    let aliases: Vec<String> = env.eng.borrow().identities.account(&AccountId::new("me")).unwrap().aliases.iter().map(|a| a.email.clone()).collect();
    assert_eq!(aliases, ["pat@example.com", "alias@example.com"]);
}

#[test]
fn cmp_14_fini_signature_seeded_once_and_kept_over_gmail_changes() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let cw = env.compose_window(&mut w);
    let id = env.active(&cw);
    let first = env.eng.borrow().get(id).unwrap().signature_html.clone().unwrap();
    assert!(first.contains("<b>Pat Example</b>") && first.contains("<a href=\"https://pat.example.com\">"), "seeded from Gmail: {first}");
    // Edited in Settings (D174, D175: Fini owns it from here).
    let mine = "<b>Pat</b> in Fini · <a href=\"https://example.com\">site</a>";
    {
        let mut sh = env.shared.borrow_mut();
        let r = sh.settings.compose.signatures.iter_mut().find(|r| r.address == "pat@example.com").unwrap();
        r.html = mine.into();
    }
    // Changed in Gmail web, then refreshed: the Fini text stays.
    env.me.gmail.with(|s| s.send_as[0].signature = Some("<div>New sig v2</div>".into()));
    w.run("fini.signatures.refresh");
    env.pump();
    w.run("fini.compose");
    let cw2 = env.compose_window(&mut w);
    let id2 = env.active(&cw2);
    let sig = env.eng.borrow().get(id2).unwrap().signature_html.clone().unwrap();
    assert_eq!(sig, mine);
    assert!(!sig.contains("New sig v2"));
    assert_eq!(env.shared.borrow().settings.signature_for("pat@example.com").as_deref(), Some(mine));
    // Never written back: every sendAs request was a read.
    let writes: Vec<String> = env.me.gmail.with(|s| s.requests.iter().filter(|r| r.path.contains("settings")).filter(|r| r.method != "GET").map(|r| format!("{} {}", r.method, r.path)).collect());
    assert!(writes.is_empty(), "{writes:?}");
}

#[test]
fn cmp_14_failed_alias_fetch_warns_and_logs_no_content() {
    let env = env();
    env.me.gmail.script(Some("GET"), "settings/sendAs", 403, r#"{"error":{"code":403,"message":"Request had insufficient authentication scopes."}}"#, None, 1);
    let mut w = env.window();
    w.run("fini.signatures.refresh");
    env.pump();
    // Deverge's fetch succeeds in the same refresh; Pat's warning stays.
    let notice = env.eng.borrow().signature_notice().expect("a visible warning");
    assert!(notice.contains("Signatures not loaded") && notice.contains("permission refused"), "{notice}");
    assert!(!notice.contains("insufficient"), "no response body in the warning: {notice}");
    // The window shows it as a banner.
    assert!(w.banners().iter().any(|b| b.text == notice), "banner shown");
    // The next good fetch clears it.
    w.run("fini.signatures.refresh");
    env.pump();
    assert!(env.eng.borrow().signature_notice().is_none());
}

/// The fixture logo (a PNG made for the tests; no real brand asset).
const LOGO: &[u8] = include_bytes!("../fixtures/signature-logo.png");

/// A signature with a stored logo, a remote logo and Gmail-style
/// formatting, for `pat@example.com`; the engine keeps images in `dir`.
fn logo_signature(env: &Env, dir: &std::path::Path) -> (String, String) {
    let store = fini_app::compose::sig_images::SigImages::new(dir.join("signature-images"));
    let url = store.put(LOGO).unwrap();
    env.eng.borrow_mut().set_signature_images(store);
    let html = format!(
        "<table><tr><td><img src=\"{url}\" width=\"128\" height=\"34\" alt=\"Deverge\"></td><td><font face=\"georgia, serif\" color=\"#1155cc\"><b>Pat Example</b></font><br><span style=\"background-color:#fff2cc\">Director</span><br><img src=\"https://cdn.deverge.example/badge.png\" width=\"16\" alt=\"\"> <a href=\"https://deverge.example\">deverge.example</a></td></tr></table>"
    );
    env.shared.borrow_mut().settings.compose.signatures.push(fini_app::settings::model::SignatureRow { account: "me".into(), address: "pat@example.com".into(), html: html.clone(), ..Default::default() });
    (html, url.trim_start_matches("fini-sig:").to_string())
}

#[test]
fn cmp_14_cmp_41_html_signature_logo_sent_inline_remote_logo_stays_url() {
    let env = env();
    let dir = tempfile::tempdir().unwrap();
    let (_html, name) = logo_signature(&env, dir.path());
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Hello");
    send_and_release(&env, &mut cw);
    let raw = sent_one(&env, &env.me);
    let cid = format!("{name}@sig.fini");
    // The stored logo is an inline part of multipart/related, never an attachment.
    let types = part_types(&raw);
    assert!(types.contains(&"multipart/related".to_string()) && types.contains(&"image/png".to_string()), "{types:?}");
    let p = parse(&raw);
    let part = p.inline_part(&cid).expect("logo sent as an inline cid part");
    assert_eq!(part.bytes, LOGO);
    // Not an attachment: every part beyond the bodies is inline with a
    // Content-ID and no file name (as compose/original.rs tells them apart).
    let m = mail_parser::MessageParser::new().parse(&raw[..]).unwrap();
    for a in m.attachments() {
        assert!(a.is_inline() && a.content_id().is_some() && a.attachment_name().is_none(), "an attachment: {:?}", a.content_type());
    }
    let text = String::from_utf8_lossy(&raw).to_string();
    assert!(text.contains("Content-Disposition: inline"), "inline disposition");
    // The HTML part: the logo by cid, the remote image by its URL, formatting kept.
    let html = html_part(&raw).unwrap();
    assert!(html.contains(&format!("src=\"cid:{cid}\"")), "{html}");
    assert!(html.contains("src=\"https://cdn.deverge.example/badge.png\""), "remote image stays a URL: {html}");
    assert!(html.contains("face=\"georgia, serif\"") && html.contains("color=\"#1155cc\"") && html.contains("background-color:#fff2cc") && html.contains("width=\"128\""), "{html}");
    assert!(!html.contains("fini-sig:") && !html.contains("data:"), "{html}");
    // The plain part: readable text, the logo by its alt text.
    let plain = text_part(&raw);
    assert!(plain.contains("Deverge") && plain.contains("Pat Example") && plain.contains("Director") && plain.contains("deverge.example"), "{plain}");
    assert!(plain.replace("\r\n", "\n").contains("Deverge\nPat Example"), "a table cell is a line: {plain}");
    assert!(!plain.contains("<img") && !plain.contains("<td") && !plain.contains("<b>"), "{plain}");
}

#[test]
fn cmp_14_cmp_18_compose_preview_draws_the_logo() {
    use fini_app::compose::sig_render;
    let env = env();
    let dir = tempfile::tempdir().unwrap();
    logo_signature(&env, dir.path());
    let mut w = env.window();
    w.run("fini.compose");
    let cw = env.compose_window(&mut w);
    let c = env.eng.borrow().get(env.active(&cw)).unwrap().clone();
    assert_eq!(c.signature_parts.len(), 1, "the stored logo travels with the composer");
    // Prepared as the preview prepares it: the stored logo resolves, and an
    // image that is still a link is blocked, never fetched (D183).
    let prepared = sig_render::prepare(&fini_app::compose::mime::html_part(&c), &c.signature_parts, Default::default());
    assert!(!prepared.html.contains("https://cdn.deverge.example") && prepared.html.contains("fini-blocked:"), "{}", prepared.html);
    let (img, h) = sig_render::render(&prepared, 600, fini_render::render::Scheme::Light, None).expect("drawn");
    assert!(h > 30.0, "the logo has height: {h}");
    // The logo's blue (#1a73e8) is in the picture.
    let bytes = img.as_bytes(0).expect("frame");
    let blue = bytes.chunks(4).filter(|p| (p[0] as i32 - 0xe8).abs() < 12 && (p[1] as i32 - 0x73).abs() < 12 && (p[2] as i32 - 0x1a).abs() < 12).count();
    assert!(blue > 400, "logo pixels drawn: {blue}");
}

/// The edges of a signature's letters keep its colour: the window mixes them
/// with what is behind.
#[test]
fn cmp_14_the_edges_of_a_signature_keep_its_colour() {
    use fini_app::compose::sig_render;
    let prepared = sig_render::prepare("<p style=\"color:#d9480f;font-size:20px\">Pat Example, Director</p>", &[], Default::default());
    let (img, _) = sig_render::render(&prepared, 600, fini_render::render::Scheme::Light, None).expect("drawn");
    // A pixel with little ink holds its colour only roughly.
    let edges: Vec<_> = img.as_bytes(0).unwrap().chunks_exact(4).filter(|p| (64..255).contains(&p[3])).collect();
    assert!(edges.len() > 100, "{} edge pixels", edges.len());
    for p in edges {
        assert!([0x0f, 0x48, 0xd9].iter().zip(p).all(|(c, v)| v.abs_diff(*c) <= 4), "{p:?}");
    }
}

/// Put a message Pat sent into the mock mailbox, `from` as its From header.
fn sent_message(a: &Account, id: &str, at: i64, from: &str) {
    a.gmail.with(|s| {
        s.insert_message(fini_sync::test_support::MockMessage {
            id: id.into(),
            thread_id: id.into(),
            labels: ["SENT".to_string()].into_iter().collect(),
            raw: format!("From: {from}\r\nTo: kate@client.example\r\nSubject: Hi\r\n\r\nHello\r\n").into_bytes(),
            internal_date: at,
            snippet: String::new(),
        })
    });
}

#[test]
fn cmp_12_set_07_from_name_prefilled_from_sent_mail_then_typed() {
    let env = env();
    // As Patrick's account is: sendAs gives the primary address no name, the
    // newest sent mail is Fini's own (bare), and Gmail's web app sent the rest.
    env.me.gmail.with(|s| s.send_as = send_as(&[("pat@example.com", "", ME_SIG, true), ("alias@example.com", "Pat (Alias)", "", false)]));
    sent_message(&env.me, "s1", 1, "Old Name <pat@example.com>");
    sent_message(&env.me, "s2", 2, "\"Pat O'Example\" <pat@example.com>");
    sent_message(&env.me, "s3", 3, "Pat (Alias) <alias@example.com>");
    sent_message(&env.me, "s4", 4, "<pat@example.com>");
    env.shared.borrow_mut().settings.add_account("me", fini_provider::ProviderKind::Gmail, "pat@example.com", "Personal", fini_core::account::Ownership::Mine);
    let mut w = env.window();
    w.run("fini.signatures.refresh");
    env.pump();
    compose::sync_signatures(&env.shared, &env.eng);
    let name = |a: &str| env.shared.borrow().settings.account("me").unwrap().from_name(a);
    assert_eq!(name("pat@example.com").as_deref(), Some("Pat O'Example"), "the newest sent mail that has a name");
    assert_eq!(name("alias@example.com").as_deref(), Some("Pat (Alias)"), "sendAs first");
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    let id = env.active(&cw);
    assert_eq!(env.eng.borrow().get(id).unwrap().from_name.as_deref(), Some("Pat O'Example"));
    // Typed in Settings: an open composer takes it, and a later refresh leaves it.
    env.shared.borrow_mut().settings.set_from_name("me", "pat@example.com", "Zoë\r\nBcc: x@evil.example").unwrap();
    compose::sync_signatures(&env.shared, &env.eng);
    assert_eq!(env.eng.borrow().get(id).unwrap().from_name.as_deref(), Some("Zoë Bcc: x@evil.example"), "one line");
    env.shared.borrow_mut().settings.set_from_name("me", "pat@example.com", "Pat D'Example").unwrap();
    w.run("fini.signatures.refresh");
    env.pump();
    compose::sync_signatures(&env.shared, &env.eng);
    // A message started after the name was typed has it too, and so does one
    // moved to another address and back.
    let new = env.eng.borrow_mut().new_message(&AccountId::new("me"));
    let from = |id| env.eng.borrow().get(id).unwrap().from_name.clone();
    assert_eq!(from(new).as_deref(), Some("Pat D'Example"), "a new message");
    assert!(env.eng.borrow_mut().set_from(new, "alias@example.com"));
    assert_eq!(from(new).as_deref(), Some("Pat (Alias)"));
    assert!(env.eng.borrow_mut().set_from(new, "pat@example.com"));
    assert_eq!(from(new).as_deref(), Some("Pat D'Example"), "From changed back");
    env.eng.borrow_mut().composers.remove(&new);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Hello");
    send_and_release(&env, &mut cw);
    let raw = sent_one(&env, &env.me);
    assert!(String::from_utf8_lossy(&raw).starts_with("From: \"Pat D'Example\" <pat@example.com>\r\n"), "{}", String::from_utf8_lossy(&raw));
}

#[test]
fn cmp_12_from_header_encoded_for_any_name() {
    use fini_app::compose::mime::mailbox;
    assert_eq!(mailbox(None, "pat@example.com"), "<pat@example.com>");
    assert_eq!(mailbox(Some("Pat D'Example"), "pat@example.com"), "\"Pat D'Example\" <pat@example.com>");
    assert_eq!(mailbox(Some("Zoë Example"), "z@example.com"), "=?utf-8?B?Wm/DqyBFeGFtcGxl?=\r\n <z@example.com>");
    let long = "Zoë-Marie Ångström de la Très Longue Compagnie d'Électricité 日本語の名前がここに続きます";
    for name in ["Pat D'Example", "Example, \"Pat\" \\ Co", "Zoë Example", long, "Pat\r\nBcc: x@evil.example"] {
        let h = mailbox(Some(name), "pat@example.com");
        let raw = format!("From: {h}\r\nSubject: s\r\n\r\nb");
        assert!(raw.lines().all(|l| l.len() <= 76), "{raw}");
        assert!(!name.is_ascii() || !h.contains("=?"), "{h}");
        let m = mail_parser::MessageParser::new().parse(raw.as_bytes()).unwrap();
        let from = m.from().unwrap();
        assert_eq!(from.iter().count(), 1);
        let a = from.first().unwrap();
        assert_eq!((a.name().unwrap(), a.address().unwrap()), (name.replace(['\r', '\n'], "").as_str(), "pat@example.com"));
        assert!(m.bcc().is_none(), "no header slipped in");
    }
}

/// Names a recipient can have, with the way each must be written: `true` for
/// encoded words, `false` for a quoted string.
fn recipient_names() -> Vec<(String, bool)> {
    vec![
        ("Kate Example".into(), false),
        ("Example, Kate".into(), false),
        ("Kate \"KJ\" O'Example \\ Co".into(), false),
        ("x@evil.example, Kate <y@evil.example>; z@evil.example".into(), false),
        ("Zoë Example".into(), true),
        ("Example, \"Zoë\"".into(), true),
        ("日本語の名前".into(), true),
        ("Zoë-Marie Ångström de la Très Longue Compagnie d'Électricité 日本語の名前がここに続きます".into(), true),
        ("Long ".repeat(300).trim().into(), true),
        ("=?utf-8?Q?Not_Encoded?=".into(), true),
    ]
}

#[test]
fn cmp_26_recipient_names_are_sent_as_any_mail_app_reads_them() {
    let env = env();
    let id = env.eng.borrow_mut().new_message(&AccountId::new("me"));
    let names = recipient_names();
    let list: Vec<Address> = names.iter().enumerate().map(|(i, (n, _))| Address { name: Some(n.clone()), email: format!("r{i}@client.example") }).chain([Address { name: None, email: "bare@client.example".into() }]).collect();
    let field = compose::addr::join(&list);
    for which in ["To", "Cc", "Bcc"] {
        let mut e = env.eng.borrow_mut();
        let c = e.get_mut(id).unwrap();
        (c.to, c.cc, c.bcc) = (String::new(), String::new(), String::new());
        *match which {
            "To" => &mut c.to,
            "Cc" => &mut c.cc,
            _ => &mut c.bcc,
        } = field.clone();
        let raw = compose::mime::build(c, 0).unwrap();
        let text = String::from_utf8_lossy(&raw);
        let head = text.split("\r\n\r\n").next().unwrap();
        assert!(!head.contains("\"=?"), "{which}: no encoded word inside quotes\n{head}");
        assert!(head.split("\r\n").all(|l| l.len() <= 76), "{which}: {head}");
        let m = mail_parser::MessageParser::new().parse(&raw[..]).unwrap();
        let got = |a: Option<mail_parser::AddressList>| -> Vec<(Option<String>, String)> {
            a.map(|a| a.mailboxes().map(|x| (x.name().map(str::to_string), x.address().unwrap().to_string())).collect()).unwrap_or_default()
        };
        let want: Vec<(Option<String>, String)> = list.iter().map(|a| (a.name.clone(), a.email.clone())).collect();
        for (h, a) in [("To", m.to()), ("Cc", m.cc()), ("Bcc", m.bcc())] {
            assert_eq!(got(a), if h == which { want.clone() } else { vec![] }, "{which} written, {h} read");
        }
        // One recipient on each line it starts, and its name in the right form.
        let at = head.split("\r\n").position(|l| l.starts_with(&format!("{which}: "))).unwrap();
        let value = head.split("\r\n").skip(at).enumerate().take_while(|(i, l)| *i == 0 || l.starts_with(' ')).map(|(_, l)| l).collect::<Vec<_>>().join("\r\n");
        let parts: Vec<&str> = value.trim_start_matches(&format!("{which}: ")).split(",\r\n ").collect();
        assert_eq!(parts.len(), list.len(), "{value}");
        for ((n, encoded), p) in names.iter().zip(&parts) {
            assert_eq!(p.starts_with("=?utf-8?B?"), *encoded, "{n}: {p}");
        }
    }
}

#[test]
fn cmp_26_a_recipient_name_with_line_breaks_adds_no_header() {
    let env = env();
    let id = env.eng.borrow_mut().new_message(&AccountId::new("me"));
    let mut e = env.eng.borrow_mut();
    let c = e.get_mut(id).unwrap();
    for name in ["Kate\r\nBcc: x@evil.example", "Zoë\r\nBcc: x@evil.example", "Kate\"\r\nBcc: x@evil.example, \""] {
        c.to = compose::addr::join(&[Address { name: Some(name.into()), email: "kate@client.example".into() }]);
        assert_eq!(c.tokens(Field::To).len(), 1, "one recipient in the field: {:?}", c.to);
        let raw = compose::mime::build(c, 0).unwrap();
        let m = mail_parser::MessageParser::new().parse(&raw[..]).unwrap();
        assert!(m.bcc().is_none(), "{}", String::from_utf8_lossy(&raw));
        let to: Vec<_> = m.to().unwrap().mailboxes().map(|a| a.address().unwrap().to_string()).collect();
        assert_eq!(to, ["kate@client.example"], "{name:?}");
    }
}

#[test]
fn cmp_26_a_received_name_stays_one_recipient_in_a_reply() {
    let env = env();
    env.original(
        "t1",
        "From: =?utf-8?Q?x=40evil.example=2C_Zo=C3=AB?= <zoe@vendor.example>
To: pat@example.com, \"Example, Kate \\\"KJ\\\"\" <kate@client.example>
Subject: Contract
Message-ID: <c1@vendor.example>
Content-Type: text/plain

Here is the contract.
",
    );
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply_all");
    {
        let e = env.eng.borrow();
        let c = e.get(env.active(&w)).unwrap();
        assert!(!c.has_invalid_recipient(), "{} / {}", c.to, c.cc);
        let all: Vec<_> = compose::addr::addresses(&format!("{}, {}", c.to, c.cc)).into_iter().map(|a| (a.name.unwrap(), a.email)).collect();
        assert_eq!(all, [("x@evil.example, Zoë".to_string(), "zoe@vendor.example".to_string()), ("Example, Kate \"KJ\"".to_string(), "kate@client.example".to_string())]);
    }
    env.type_body(&mut w, "Thanks.");
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.me);
    let m = mail_parser::MessageParser::new().parse(&raw[..]).unwrap();
    let to: Vec<_> = m.to().into_iter().chain(m.cc()).flat_map(|a| a.mailboxes()).map(|a| a.address().unwrap().to_string()).collect();
    assert_eq!(to, ["zoe@vendor.example", "kate@client.example"]);
}

#[test]
fn cmp_47_a_reopened_draft_shows_recipient_names_as_written() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    let id = env.active(&cw);
    let long = "Zoë-Marie Ångström de la Très Longue Compagnie d'Électricité";
    let to = compose::addr::join(&[Address { name: Some(long.into()), email: "zoe@client.example".into() }, Address { name: Some("Example, Kate".into()), email: "kate@client.example".into() }]);
    let cc = compose::addr::join(&[Address { name: Some("日本語の名前".into()), email: "nihon@client.example".into() }]);
    env.type_field(&mut cw, &to);
    env.type_body(&mut cw, "Draft text");
    env.eng.borrow_mut().get_mut(id).unwrap().cc = cc.clone();
    env.settle(&mut cw);
    cw.run("window.close");
    env.pump();
    let (draft_id, _) = env.drafts(&env.me).remove(0);
    env.eng.borrow_mut().composers.remove(&id);
    env.eng.borrow_mut().closed.remove(&id);
    crate::compose::sync_all(&env.eng);
    env.pump();
    let mut w2 = env.window();
    env.open_draft(&mut w2, &draft_id);
    let cw2 = env.compose_window(&mut w2);
    let e = env.eng.borrow();
    let c = e.get(env.active(&cw2)).unwrap();
    use compose::addr::addresses;
    assert_eq!(addresses(&c.to), addresses(&to));
    assert_eq!(addresses(&c.to)[0].name.as_deref(), Some(long));
    assert_eq!(addresses(&c.cc), addresses(&cc));
}

#[test]
fn cmp_14_fini_draft_reopened_keeps_its_signature_block() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Draft text");
    env.settle(&mut cw);
    let id = env.active(&cw);
    cw.run("window.close");
    env.pump();
    let (draft_id, raw) = env.drafts(&env.me).remove(0);
    assert!(html_part(&raw).unwrap().contains("gmail_signature"));
    // Opened later from the synced draft (not the composer still in memory).
    env.eng.borrow_mut().composers.remove(&id);
    env.eng.borrow_mut().closed.remove(&id);
    crate::compose::sync_all(&env.eng);
    env.pump();
    let mut w2 = env.window();
    env.open_draft(&mut w2, &draft_id);
    let cw2 = env.compose_window(&mut w2);
    let id2 = env.active(&cw2);
    let e = env.eng.borrow();
    let c = e.get(id2).unwrap();
    assert_eq!(c.body, "Draft text", "the signature's text left the body");
    assert_eq!(c.sig, fini_app::compose::composer::SigState::Block, "shown as a block, rendered");
    assert_eq!(c.live_signature(), Some(seeded(ME_SIG).as_str()));
}

#[test]
fn cmp_15_from_switch_swaps_signature_keeps_body() {
    let env = env();
    let mut w = env.window();
    w.run_arg("fini.account.n", Some("2"));
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_body(&mut cw, "Body stays *exactly*");
    let id = env.active(&cw);
    assert_eq!(env.eng.borrow().get(id).unwrap().signature_html.as_deref(), Some(seeded(DEV_SIG).as_str()));
    cw.run_arg("fini.compose.from.choose", Some("billing@deverge.example"));
    let e = env.eng.borrow();
    let c = e.get(id).unwrap();
    assert_eq!(c.signature_html.as_deref(), Some(seeded(BILLING_SIG).as_str()));
    assert_eq!(c.body, "Body stays *exactly*");
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "Body stays *exactly*");
}

// ------------------------------------------------------- body and quoting

#[test]
fn cmp_17_markdown_sent_as_multipart_alternative() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "**bold** and a [link](https://example.com)");
    send_and_release(&env, &mut cw);
    let raw = sent_one(&env, &env.me);
    assert!(part_types(&raw).contains(&"multipart/alternative".to_string()));
    assert!(text_part(&raw).starts_with("**bold** and a [link](https://example.com)"));
    let html = html_part(&raw).unwrap();
    assert!(html.contains("<strong>bold</strong>"));
    assert!(html.contains("<a href=\"https://example.com\">link</a>"));
}

/// One Enter is a new line in the HTML part and in the preview, wherever it is
/// in a paragraph. The text part is what was typed (D266).
#[test]
fn cmp_17_one_enter_is_a_new_line() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    let body = "Hi Kate,\nthanks for **the\nplan**.\n\n- one\n  more of one\n- two\n\n> hers\n> and hers\n\n```\nlet a = 1;\nlet b = 2;\n```\n\nSee `x\ny` and ![a\nb](https://img.example/p.png)\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nPat";
    env.type_body(&mut cw, body);
    let preview = compose::mime::html_part(env.eng.borrow().get(env.active(&cw)).unwrap());
    send_and_release(&env, &mut cw);
    let raw = sent_one(&env, &env.me);
    assert!(text_part(&raw).replace("\r\n", "\n").starts_with(body));
    let html = html_part(&raw).unwrap().replace("\r\n", "\n");
    assert_eq!(html.trim_end(), preview.trim_end());
    for there in ["Hi Kate,<br />\nthanks for <strong>the<br />\nplan</strong>.</p>", "one<br />\nmore of one</li>", "hers<br />\nand hers</p>", "let a = 1;\nlet b = 2;\n</code>", "<code>x y</code>", "alt=\"a b\""] {
        assert!(html.contains(there), "{there:?} in {html}");
    }
    assert_eq!(html.matches("<br />\n").count(), 4, "and nowhere else: {html}");
}

#[test]
fn cmp_18_preview_toggle_and_plain_text_only() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Plain *please*");
    cw.run("fini.compose.preview");
    let id = env.active(&cw);
    {
        let e = env.eng.borrow();
        let c = e.get(id).unwrap();
        assert!(c.preview);
        let preview = compose::mime::html_part(c);
        assert!(preview.contains("<em>please</em>") && preview.contains("gmail_signature"), "preview includes signature");
    }
    cw.run("fini.compose.preview");
    cw.run("fini.compose.plain_text");
    send_and_release(&env, &mut cw);
    let raw = sent_one(&env, &env.me);
    assert_eq!(part_types(&raw), vec!["text/plain"], "a single text/plain part");
    assert!(html_part(&raw).is_none());
}

#[test]
fn cmp_19_cmd_b_i_k_wrap_selection() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_body(&mut cw, "a word here");
    let id = env.active(&cw);
    env.eng.borrow_mut().get_mut(id).unwrap().selection = Some(2..6);
    cw.run("fini.compose.bold");
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "a **word** here");
    cw.run_arg("fini.compose.italic", Some("11..15"));
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "a **word** *here*");
    cw.run_arg("fini.compose.link", Some("0..1"));
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "[a]() **word** *here*");
}

#[test]
fn cmp_20_quote_is_byte_identical_collapsed_block() {
    let env = env();
    env.original("t1", HTML_ORIGINAL);
    let original_html = parse(HTML_ORIGINAL.replace('\n', "\r\n").as_bytes()).html_bodies[0].clone();
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    let q = w.compose.as_ref().unwrap().draft.quote.clone().expect("one quote block");
    assert!(!q.expanded, "collapsed");
    // Space expands it when the block is focused.
    w.compose.as_mut().unwrap().draft.focus = ComposeFocus::Quote;
    assert_eq!(w.context(), "QuoteBlock");
    w.run("fini.quote.toggle");
    assert!(w.compose.as_ref().unwrap().draft.quote.as_ref().unwrap().expanded);
    w.compose.as_mut().unwrap().draft.focus = ComposeFocus::Body;
    env.type_body(&mut w, "See below");
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.me);
    let html = html_part(&raw).unwrap();
    assert!(html.contains("class=\"gmail_quote\""));
    assert!(html.contains(&original_html), "quoted HTML byte-identical");
}

#[test]
fn cmp_20_delete_removes_quote_and_cmd_z_restores() {
    let env = env();
    env.original("t1", HTML_ORIGINAL);
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    w.compose.as_mut().unwrap().draft.focus = ComposeFocus::Quote;
    w.run("fini.quote.remove");
    w.run("fini.compose.tick");
    let id = env.active(&w);
    assert!(env.eng.borrow().get(id).unwrap().live_quote().is_none());
    w.run("text.undo");
    w.run("fini.compose.tick");
    assert!(env.eng.borrow().get(id).unwrap().live_quote().is_some());
}

#[test]
fn cmp_21_reader_selection_limits_quote() {
    let env = env();
    env.original("t1", HTML_ORIGINAL);
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.eng.borrow_mut().reader_selection = Some("Second sentence here.".into());
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "On that point");
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.me);
    let html = html_part(&raw).unwrap();
    let quote = &html[html.find("gmail_quote").unwrap()..];
    assert!(quote.contains("Second sentence here."));
    assert!(!quote.contains("Hi Pat"), "only the selection");
    assert!(text_part(&raw).contains("> Second sentence here."));
}

// ------------------------------------------------------------ attachments

#[test]
fn cmp_22_pasted_image_is_inline_cid_part() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Screenshot: ");
    let id = env.active(&cw);
    let cid = env.eng.borrow_mut().paste_image(id, "image/png", vec![0x89, b'P', b'N', b'G']).unwrap();
    {
        let e = env.eng.borrow();
        let preview = compose::mime::html_part(e.get(id).unwrap());
        assert!(preview.contains(&format!("src=\"cid:{cid}\"")), "inline in the preview");
    }
    cw.run("fini.compose.tick");
    let body = env.eng.borrow().get(id).unwrap().body.clone();
    cw.compose.as_mut().unwrap().draft.body = fini_app::state::text::TextBuffer::new(&body);
    send_and_release(&env, &mut cw);
    let raw = sent_one(&env, &env.me);
    assert!(part_types(&raw).contains(&"multipart/related".to_string()));
    let p = parse(&raw);
    assert!(p.inline_part(&cid).is_some(), "Content-ID part");
    let m = mail_parser::MessageParser::new().parse(&raw).unwrap();
    assert_eq!(m.root().attachments().filter(|a| a.content_id().is_none()).count(), 0, "not a separate file");
}

#[test]
fn cmp_23_over_limit_blocks_send_and_names_sizes() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Big files");
    let id = env.active(&cw);
    for i in 0..2 {
        env.eng.borrow_mut().attach(id, Attachment { name: format!("f{i}.bin"), mime: "application/octet-stream".into(), bytes: vec![7u8; 10 * 1024 * 1024], inline_cid: None });
    }
    let line = compose::engine::size_line(env.eng.borrow().get(id).unwrap().encoded_attachment_bytes());
    assert_eq!(line, "27 MB of 25 MB limit");
    cw.run("fini.send");
    assert!(cw.compose.is_some(), "Send disabled");
    assert!(cw.hint.as_deref().unwrap().ends_with("MB of 25 MB limit"));
    assert!(env.eng.borrow().sends.is_empty());
}

#[test]
fn cmp_24_attachment_word_asks_once() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Please see attached");
    cw.run("fini.send");
    assert!(cw.compose.is_some());
    assert!(cw.hint.as_deref().unwrap().contains("nothing is attached"));
    cw.run("fini.send");
    assert!(cw.compose.is_none(), "second ⌘↩ sends");
    assert_eq!(env.eng.borrow().sends.len(), 1);
}

// ------------------------------------------------------------- recipients

fn add_message(env: &Env, id: &str, account: &str, from: &str, to: &str, date: i64, sent: bool) {
    let mut s = env.shared.borrow_mut();
    let mut m = fini_core::mail::Message::fixture(id, &format!("x-{id}"), account);
    m.from = Address::new(None, from);
    m.to = vec![compose::addr::addresses(to).remove(0)];
    m.date_ms = date;
    if sent {
        m.labels.insert(Label::Sent);
    }
    s.mailbox.messages.insert(MessageId::new(id), m);
}

#[test]
fn cmp_25_autocomplete_ranks_most_sent_first_across_accounts() {
    let env = env();
    // Kai: received often in ME. Karen: sent to most often, in DEV.
    for i in 0..5 {
        add_message(&env, &format!("r{i}"), "me", "kai@ex.example", "pat@example.com", 10 + i, false);
    }
    for i in 0..3 {
        add_message(&env, &format!("s{i}"), "dev", "pat@deverge.example", "Karen Smith <karen@ex.example>", 5 + i, true);
    }
    add_message(&env, "s9", "me", "pat@example.com", "kate@client.example", 50, true);
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "ka");
    assert_eq!(cw.context(), "Autocomplete");
    cw.run("autocomplete.next");
    cw.run("autocomplete.previous");
    let book = env.eng.borrow().contacts(&env.shared.borrow().mailbox);
    let s = book.suggest("ka", 5);
    assert_eq!(s[0].address.email, "karen@ex.example", "most sent-to first, whichever account");
    assert_eq!(s[0].account().unwrap().as_str(), "dev", "shows the account that knows them");
    let pos = |e: &str| s.iter().position(|k| k.address.email == e).unwrap();
    assert!(pos("karen@ex.example") < pos("kate@client.example"), "more sends rank higher");
    assert!(pos("kate@client.example") < pos("kai@ex.example"), "sent-to ranks above received-only");
    assert!(pos("kai@ex.example") < pos("kate.client@example.com"), "then by how often received");
    cw.run("autocomplete.accept");
    let id = env.active(&cw);
    assert!(env.eng.borrow().get(id).unwrap().to.contains("karen@ex.example"));
}

#[test]
fn cmp_26_pasted_list_tokens_and_invalid_blocks_send() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "a@x.com; \"B\" <b@y.com>, bad@");
    env.type_body(&mut cw, "hello");
    let id = env.active(&cw);
    let toks = env.eng.borrow().get(id).unwrap().tokens(Field::To);
    assert_eq!(toks.len(), 3);
    assert!(toks[0].is_valid() && toks[1].is_valid());
    assert!(!toks[2].is_valid(), "red token");
    assert_eq!(toks[1].text(), "B <b@y.com>");
    cw.run("fini.send");
    assert!(cw.compose.is_some(), "Send disabled");
    // Fix the red token.
    cw.compose.as_mut().unwrap().draft.recipients = fini_app::state::text::TextBuffer::new("a@x.com; \"B\" <b@y.com>, bad@y.com");
    cw.run("fini.compose.tick");
    cw.compose.as_mut().unwrap().draft.focus = ComposeFocus::Body;
    cw.run("fini.send");
    assert!(cw.compose.is_none());
}

#[test]
fn cmp_27_cc_bcc_hidden_until_revealed() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    let id = env.active(&cw);
    {
        let e = env.eng.borrow();
        let c = e.get(id).unwrap();
        assert!(!c.show_cc && !c.show_bcc, "no Cc or Bcc rows");
    }
    cw.run("fini.compose.bcc");
    let e = env.eng.borrow();
    let c = e.get(id).unwrap();
    assert!(c.show_bcc && c.field == Field::Bcc);
    assert_eq!(cw.compose.as_ref().unwrap().draft.focus, ComposeFocus::Recipients, "cursor in the Bcc row");
    drop(e);
    env.type_field(&mut cw, "secret@ex.example");
    assert_eq!(env.eng.borrow().get(id).unwrap().bcc, "secret@ex.example");
    cw.run("fini.compose.cc");
    assert!(env.eng.borrow().get(id).unwrap().show_cc);
}

// ---------------------------------------------------------- send and undo

#[test]
fn cmp_28_hold_then_send_with_countdown_toast() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Held message");
    cw.run("fini.send");
    assert_eq!(cw.toast.as_deref(), Some("Sending in 10 s · Undo"));
    for s in 1..10 {
        env.advance(1_000);
        w.run("fini.compose.tick");
        env.pump();
        assert!(env.sent(&env.me).is_empty(), "nothing sent at {s} s");
        assert_eq!(w.toast.as_deref(), Some(format!("Sending in {} s · Undo", 10 - s).as_str()));
    }
    env.advance(1_000);
    w.run("fini.compose.tick");
    env.pump();
    assert_eq!(env.sent(&env.me).len(), 1);
    w.run("fini.compose.tick");
    assert_eq!(w.toast.as_deref(), Some("Message sent"));
    // Other windows: Off, 5, 20, 30 s.
    for secs in [5u32, 20, 30] {
        env.eng.borrow_mut().settings.undo_secs = secs;
        w.run("fini.compose");
        let mut cw = env.compose_window(&mut w);
        env.type_field(&mut cw, "kate@client.example");
        env.type_body(&mut cw, "again");
        cw.run("fini.send");
        let rel = env.eng.borrow().sends.last().unwrap().release_at_ms - env.eng.borrow().now();
        assert_eq!(rel, secs as i64 * 1000);
    }
}

#[test]
fn cmp_29_u_during_hold_cancels_and_reopens_unchanged() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t3");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Never arrives");
    w.compose.as_mut().unwrap().draft.body.set_cursor(5);
    w.run("fini.compose.tick");
    w.run("fini.send");
    assert!(w.compose.is_none());
    env.advance(3_000);
    w.run("fini.compose.tick");
    w.run("fini.undo"); // U
    let host = w.compose.as_ref().expect("composer reopened");
    assert_eq!(host.draft.body.text, "Never arrives");
    assert_eq!(host.draft.body.cursor, 5);
    env.advance(60_000);
    w.run("fini.compose.tick");
    env.pump();
    assert!(env.sent(&env.me).is_empty(), "nothing reaches the recipient");
    assert!(env.store.load_all().is_empty());
}

trait LoadAll {
    fn load_all(&self) -> Vec<fini_app::compose::store::StoredSend>;
}
impl LoadAll for MemoryStore {
    fn load_all(&self) -> Vec<fini_app::compose::store::StoredSend> {
        use fini_app::compose::store::SendStore;
        self.load().sends
    }
}

#[test]
fn cmp_30_send_and_done_then_undo_restores_both() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t3");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Done with this");
    w.run("fini.send_and_done");
    assert!(!env.shared.borrow().mailbox.in_inbox(&ThreadId::new("t3")), "thread leaves the inbox");
    w.run("fini.undo");
    assert!(env.shared.borrow().mailbox.in_inbox(&ThreadId::new("t3")), "back in the inbox");
    assert_eq!(w.compose.as_ref().unwrap().draft.body.text, "Done with this");
    // Without undo: sent, and Done stays.
    w.compose.as_mut().unwrap().draft.focus = ComposeFocus::Body;
    w.focus = Pane::Compose;
    w.run("fini.send_and_done");
    env.advance(10_001);
    w.run("fini.compose.tick");
    env.pump();
    assert_eq!(env.sent(&env.me).len(), 1);
    assert!(!env.shared.borrow().mailbox.in_inbox(&ThreadId::new("t3")));
}

/// A reply that isn't sent does not make its conversation Done (D235).
#[test]
fn cmp_30_send_and_done_without_a_send_is_not_done() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t3");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Not yet fini-test-fault:dated;");
    let toast = w.toast.clone();
    w.run("fini.send_and_done");
    assert!(env.shared.borrow().mailbox.in_inbox(&ThreadId::new("t3")), "still in the inbox");
    assert_eq!(w.hint.as_deref(), Some(fini_app::compose::engine::NOT_PREPARED));
    assert_eq!(w.toast, toast, "no Done to undo");
    assert_eq!(w.compose.as_ref().unwrap().draft.body.text, "Not yet fini-test-fault:dated;");
    assert!(env.store.load_all().is_empty());
}

#[test]
fn cmp_31_offline_send_waits_in_outbox_then_delivers() {
    let env = env();
    // Networking off: the send endpoint cannot be reached, and sync has seen it.
    env.shared.borrow_mut().mailbox.online = false;
    let offline = Arc::new(GmailSendProvider::with_base_url(offline_url(), Arc::new(StaticTokens("ya29.test"))));
    env.eng.borrow_mut().backends.get_mut(&AccountId::new("me")).unwrap().send = offline;
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Offline send");
    send_and_release(&env, &mut cw);
    let outbox = env.eng.borrow().outbox();
    assert_eq!(outbox, vec![(String::new(), "Offline — will send".to_string())]);
    assert!(matches!(env.store.load_all()[0].state, SendState::Queued { .. }), "never silently dropped");
    // Networking on.
    let online = Arc::new(GmailSendProvider::with_base_url(env.me.send.url.clone(), Arc::new(StaticTokens("ya29.test"))));
    env.eng.borrow_mut().backends.get_mut(&AccountId::new("me")).unwrap().send = online;
    env.shared.borrow_mut().mailbox.set_online(false);
    w.run("fini.toggle_offline");
    env.pump();
    assert_eq!(env.sent(&env.me).len(), 1, "delivered");
    assert!(env.eng.borrow().outbox().is_empty(), "Outbox empties");
}

/// Point an account's sends at a server that answers, or at nothing.
pub fn set_network(env: &Env, id: &str, on: bool) {
    let a = if id == "me" { &env.me } else { &env.dev };
    let url = if on { a.send.url.clone() } else { offline_url() };
    let send = Arc::new(GmailSendProvider::with_base_url(url, Arc::new(StaticTokens("ya29.test"))));
    env.eng.borrow_mut().backends.get_mut(&AccountId::new(id)).unwrap().send = send;
}

fn set_health(env: &Env, id: &str, h: Health) {
    env.shared.borrow_mut().mailbox.account_mut(&AccountId::new(id)).unwrap().health = h;
}

fn tick(env: &Env) {
    compose::tick_engine(&env.shared, &env.eng);
    env.pump();
}

/// What the send server accepted, put in the account's Sent as Gmail does.
pub fn file_in_sent(a: &Account, change: impl Fn(String) -> String) {
    for (i, raw) in a.send.sent_raw().into_iter().enumerate() {
        let raw = change(String::from_utf8(raw).unwrap()).into_bytes();
        a.gmail.with(|s| {
            s.insert_message(fini_sync::test_support::MockMessage {
                id: format!("sent-{i}"),
                thread_id: format!("sent-{i}"),
                labels: ["SENT".to_string()].into(),
                raw: raw.clone(),
                internal_date: T0,
                snippet: String::new(),
            });
        });
    }
}

const UNREACHED: &str = "Not sent: Could not reach Gmail — will retry";
const UNSURE: &str = "Not sure this was sent. Fini will check Sent before trying again.";

#[test]
fn cmp_31_a_send_that_met_no_network_goes_out_by_itself() {
    let env = env();
    let mut w = env.window();
    set_network(&env, "me", false);
    send_titled(&env, &mut w, "Plan", "Hello");
    env.advance(10_001);
    tick(&env);
    assert_eq!(env.eng.borrow().outbox()[0].1, UNREACHED, "sync has not found the Mac offline");
    // Ten more tries fail: the wait never grows past 15 minutes.
    for _ in 0..10 {
        env.advance(15 * 60_000);
        tick(&env);
    }
    assert!(env.sent(&env.me).is_empty());
    set_network(&env, "me", true);
    env.advance(15 * 60_000);
    tick(&env);
    assert_eq!(env.sent(&env.me).len(), 1, "sent with nobody pressing anything");
    assert!(env.eng.borrow().outbox().is_empty());
}

#[test]
fn cmp_31_coming_back_online_makes_waiting_messages_due_at_once() {
    // Two accounts, one still out of reach.
    let env = env();
    let mut w = env.window();
    set_network(&env, "me", false);
    set_network(&env, "dev", false);
    send_titled(&env, &mut w, "One", "1");
    send_titled(&env, &mut w, "Two", "2");
    send_titled(&env, &mut w, "Three", "3");
    env.eng.borrow_mut().sends[2].account = "dev".into();
    env.advance(10_001);
    tick(&env);
    set_health(&env, "me", Health::Paused);
    set_health(&env, "dev", Health::Paused);
    tick(&env);
    let texts = |e: &Env| e.eng.borrow().outbox().into_iter().map(|(_, t)| t).collect::<Vec<_>>();
    assert_eq!(texts(&env), vec!["Offline — will send"; 3]);
    set_network(&env, "me", true);
    set_health(&env, "me", Health::Ok);
    tick(&env);
    assert_eq!(env.sent(&env.me).len(), 2, "due at once, with no time passed");
    assert_eq!(env.eng.borrow().outbox(), vec![("Three".to_string(), "Offline — will send".to_string())]);
    // The other account's network works although sync has not seen it yet:
    // its own backoff sends the message.
    set_network(&env, "dev", true);
    env.advance(15 * 60_000);
    tick(&env);
    assert_eq!(env.sent(&env.dev).len(), 1);
    assert!(env.eng.borrow().sends.is_empty());
}

#[test]
fn cmp_31_a_lost_reply_never_sends_a_second_copy() {
    // Gmail kept our Message-ID; wrote its own but kept the date and
    // subject; and, last, never got the message.
    let own_id = |s: String| {
        let line = s.lines().find(|l| l.to_ascii_lowercase().starts_with("message-id:")).unwrap().to_string();
        s.replace(&line, "Message-ID: <gmail-made@mail.example>")
    };
    for (kept, change) in [(true, None), (true, Some(own_id)), (false, None)] {
        let env = env();
        let mut w = env.window();
        *env.me.send.drop_reply.lock().unwrap() = true;
        send_titled(&env, &mut w, "Café plan", "Hello");
        env.advance(10_001);
        tick(&env);
        assert_eq!(env.sent(&env.me).len(), 1, "accepted");
        assert_eq!(env.eng.borrow().outbox()[0].1, UNSURE, "but Fini heard nothing");
        *env.me.send.drop_reply.lock().unwrap() = false;
        if kept {
            file_in_sent(&env.me, |s| change.map_or(s.clone(), |f| f(s)));
        }
        env.advance(60_001);
        tick(&env);
        assert_eq!(env.sent(&env.me).len(), if kept { 1 } else { 2 });
        assert!(env.eng.borrow().sends.is_empty(), "and the Outbox is empty");
    }
}

/// Short limits on silence for `me`, for sending and for reading.
fn impatient(env: &Env) {
    let ms = std::time::Duration::from_millis;
    let limits = fini_http::Limits { connect: ms(2_000), silence: ms(300), answer: ms(300) };
    let drafts = fini_sync::test_support::google_account_with(&env.me.gmail, "me", "pat@example.com", limits).provider;
    let send = Arc::new(GmailSendProvider::with_base_url(env.me.send.url.clone(), Arc::new(StaticTokens("ya29.test"))).with_limits(limits));
    env.eng.borrow_mut().register(AccountId::new("me"), Backend { drafts, send });
    env.pump();
}

/// `Plan` was sent and Gmail took it, but the connection broke, or Gmail said
/// nothing until Fini's limit. It is not in Sent yet.
fn cut_off(env: &Env, stalled: bool) -> WindowModel {
    impatient(env);
    let mut w = env.window();
    let how = if stalled { &env.me.send.stall_reply } else { &env.me.send.drop_reply };
    *how.lock().unwrap() = true;
    send_titled(env, &mut w, "Plan", "Hello");
    env.advance(10_001);
    tick(env);
    *how.lock().unwrap() = false;
    assert_eq!(env.sent(&env.me).len(), 1, "accepted");
    assert_eq!(env.eng.borrow().outbox(), [("Plan".to_string(), UNSURE.to_string())]);
    env.me.gmail.clear_requests();
    w
}

/// Gmail may still be working on it: for a minute a look in Sent proves
/// nothing, whatever asks for another try.
#[test]
fn cmp_31_nothing_hurries_the_look_for_a_message_that_may_have_gone() {
    for stalled in [false, true] {
        for what in ["send now", "online", "account back", "relaunch"] {
            let env = env();
            let mut w = cut_off(&env, stalled);
            env.advance(1_000);
            let mut now = (env.shared.clone(), env.eng.clone());
            match what {
                "send now" => {
                    let key = env.eng.borrow().sends[0].key.clone();
                    w.run_arg("fini.outbox.send_now", Some(&key));
                }
                "online" => {
                    w.run("fini.toggle_offline");
                    w.run("fini.toggle_offline");
                }
                "account back" => {
                    set_health(&env, "me", Health::Paused);
                    tick(&env);
                    set_health(&env, "me", Health::Ok);
                }
                _ => now = relaunch(&env, 0),
            }
            let turn = |ms: i64| {
                now.1.borrow_mut().advance(ms);
                compose::tick_engine(&now.0, &now.1);
                env.rt.block_on(compose::pump(&now.1));
            };
            turn(0);
            turn(58_000);
            let why = format!("{what}, stalled {stalled}");
            assert_eq!(env.me.gmail.requests().iter().filter(|r| r.query.contains("SENT")).count(), 0, "{why}: no look yet");
            assert_eq!(env.sent(&env.me).len(), 1, "{why}: nothing sent");
            assert_eq!(now.1.borrow().outbox(), [("Plan".to_string(), UNSURE.to_string())], "{why}");
            // Only now has Gmail put it in Sent.
            file_in_sent(&env.me, |s| s);
            turn(2_000);
            assert_eq!(env.sent(&env.me).len(), 1, "{why}: one copy");
            assert_eq!(now.1.borrow().outbox(), [], "{why}: found in Sent");
        }
    }
}

/// The look itself meets a silent server, or a sign-in that ended: the message
/// still may have gone, and says so.
#[test]
fn cmp_31_a_look_in_sent_that_fails_leaves_it_unsure() {
    let env = env();
    let _w = cut_off(&env, true);
    file_in_sent(&env.me, |s| s);
    env.me.gmail.stall(Some("GET"), "/messages", 1);
    env.advance(60_001);
    tick(&env);
    assert_eq!(env.eng.borrow().outbox()[0].1, UNSURE, "the look ended by itself");
    env.me.gmail.script(Some("GET"), "/messages", 401, "{}", None, 2);
    env.advance(15 * 60_000);
    tick(&env);
    assert_eq!(env.eng.borrow().outbox()[0].1, "Not sure this was sent. Sign in again so Fini can check Sent.");
    env.advance(15 * 60_000);
    tick(&env);
    assert_eq!((env.sent(&env.me).len(), env.eng.borrow().sends.len()), (1, 0), "found in Sent");
}

/// It is not in Sent after all: it goes out, and what that try says counts.
#[test]
fn cmp_31_once_sent_was_looked_through_it_is_not_unsure_any_more() {
    let env = env();
    let _w = cut_off(&env, false);
    *env.me.send.fail_status.lock().unwrap() = Some(400);
    env.advance(60_001);
    tick(&env);
    assert_eq!(env.eng.borrow().outbox()[0].1, "Not sent: Gmail 400 Bad Request: mock failure");
    assert_eq!(env.eng.borrow().sends[0].unsure_since_ms, None);
}

/// Edit, Discard, a waiting update and the account's removal all say that the
/// message may have gone.
#[test]
fn cmp_31_a_person_is_told_that_it_may_have_gone() {
    for what in ["edit", "discard", "update", "remove", "removed elsewhere"] {
        let env = env();
        let mut w = cut_off(&env, false);
        let key = env.eng.borrow().sends[0].key.clone();
        match what {
            "edit" => {
                w.run_arg("fini.outbox.edit", Some(&key));
                let e = env.eng.borrow();
                let c = e.composers.values().last().unwrap();
                assert_eq!(c.warnings, ["This message may already have been sent. Check Sent before you send it again."]);
            }
            "discard" => {
                env.eng.borrow_mut().outbox_action(&key, "discard");
                assert_eq!(env.said(), ["You discarded “Plan”, but it may already have been sent. Check Sent."]);
            }
            "update" => assert_eq!(env.eng.borrow().blocking_send().unwrap(), "“Plan” may already have been sent and is waiting in the Outbox"),
            "remove" => {
                env.eng.borrow_mut().remove_account(&AccountId::new("me"));
                assert_eq!(env.said(), ["“Plan” may have been sent before its account was removed. Check Sent in Gmail."]);
            }
            _ => {
                env.eng.borrow_mut().backends.remove(&AccountId::new("me"));
                tick(&env);
                assert_eq!(env.eng.borrow().outbox()[0].1, "Not sure this was sent: its account was removed. Edit or Discard");
            }
        }
    }
}

#[test]
fn cmp_31_a_retry_waits_while_sent_cannot_be_read() {
    let env = env();
    let mut w = env.window();
    *env.me.send.drop_reply.lock().unwrap() = true;
    send_titled(&env, &mut w, "Plan", "Hello");
    env.advance(10_001);
    tick(&env);
    *env.me.send.drop_reply.lock().unwrap() = false;
    env.me.gmail.go_offline();
    env.advance(60_001);
    tick(&env);
    assert_eq!(env.sent(&env.me).len(), 1, "not sent blind");
    assert_eq!(env.eng.borrow().sends.len(), 1, "still waiting");
    env.rt.block_on(env.me.gmail.go_online());
    file_in_sent(&env.me, |s| s);
    env.advance(15 * 60_000);
    tick(&env);
    assert_eq!(env.sent(&env.me).len(), 1);
    assert_eq!(env.eng.borrow().outbox(), vec![], "found in Sent");
}

#[test]
fn cmp_31_go_offline_holds_every_send_until_go_online() {
    use fini_app::integration::{mirror::mirror, Hub};
    let env = env();
    let mut w = env.window();
    let hub = Hub::new(fini_triage::Triage::with_defaults());
    for id in ["me", "dev"] {
        hub.status.lock().unwrap().insert(AccountId::new(id), fini_sync::AccountStatus { state: fini_sync::SyncState::Ok, ..Default::default() });
    }
    send_titled(&env, &mut w, "One", "1");
    w.run("fini.toggle_offline");
    // Sync still reaches Gmail and says so: the choice stays.
    let agree = |w: &WindowModel, offline: bool| {
        mirror(&hub, &mut env.shared.borrow_mut().mailbox);
        compose::tick_engine(&env.shared, &env.eng);
        assert_eq!(env.shared.borrow().mailbox.online, !offline);
        assert_eq!(w.footer_status().starts_with("Sending paused"), offline, "{}", w.footer_status());
        assert_eq!(w.banners().iter().any(|b| b.text.starts_with("Sending is paused")), offline);
        assert!(!w.banners().iter().any(|b| b.text.contains("offline")), "the network is there");
        assert_eq!(env.eng.borrow().online, !offline);
    };
    agree(&w, true);
    env.advance(10_001);
    tick(&env);
    assert_eq!(env.eng.borrow().outbox(), vec![("One".to_string(), "Offline — will send".to_string())]);
    let key = env.eng.borrow().sends[0].key.clone();
    env.eng.borrow_mut().outbox_action(&key, "send_now");
    env.pump();
    env.eng.borrow_mut().release_due(true);
    env.pump();
    env.advance(3_600_000);
    tick(&env);
    assert!(env.sent(&env.me).is_empty(), "nothing is sent while the user is offline by choice");
    w.run("fini.toggle_offline");
    env.pump();
    agree(&w, false);
    assert_eq!(env.sent(&env.me).len(), 1);
    assert!(env.eng.borrow().outbox().is_empty());
}

#[test]
fn cmp_31_after_a_relaunch_waiting_messages_go_out() {
    // Two accounts, one failing; one message on its way when the app ended.
    let env = env();
    let mut w = env.window();
    set_network(&env, "me", false);
    for t in ["One", "Two", "Three", "Four"] {
        send_titled(&env, &mut w, t, t);
    }
    env.eng.borrow_mut().sends[3].account = "dev".into();
    env.advance(10_001);
    tick(&env);
    assert_eq!(env.sent(&env.dev).len(), 1);
    *env.dev.send.fail_status.lock().unwrap() = Some(503);
    {
        let mut all = env.store.0.borrow_mut();
        assert_eq!(all.len(), 3);
        all[1].state = SendState::Sending;
        let mut other = all[2].clone();
        other.key = "other".into();
        other.account = "dev".into();
        other.snapshot.subject = "Five".into();
        all.push(other);
    }
    let (shared, eng) = relaunch(&env, 3 * 3_600_000);
    // The one that was on its way may have gone: a look in Sent must be able to tell.
    assert_eq!(env.sent(&env.me).len(), 2);
    assert_eq!(eng.borrow().outbox()[0], ("Two".to_string(), UNSURE.to_string()));
    eng.borrow_mut().advance(60_000);
    compose::tick_engine(&shared, &eng);
    env.rt.block_on(compose::pump(&eng));
    assert_eq!(env.sent(&env.me).len(), 3, "every message of the working account, once");
    assert_eq!(eng.borrow().outbox(), vec![("Five".to_string(), "Not sent: Gmail 503 Service Unavailable — will retry".to_string())]);
    *env.dev.send.fail_status.lock().unwrap() = None;
    eng.borrow_mut().advance(15 * 60_000);
    compose::tick_engine(&shared, &eng);
    env.rt.block_on(compose::pump(&eng));
    assert_eq!(env.sent(&env.dev).len(), 2);
    assert!(eng.borrow().sends.is_empty());
}

#[test]
fn cmp_31_after_sleep_waiting_messages_go_out() {
    let env = env();
    let mut w = env.window();
    set_network(&env, "me", false);
    set_network(&env, "dev", false);
    for t in ["One", "Two", "Three"] {
        send_titled(&env, &mut w, t, t);
    }
    env.eng.borrow_mut().sends[2].account = "dev".into();
    env.advance(10_001);
    tick(&env);
    // Asleep for eight hours; on waking one account's network works.
    set_network(&env, "me", true);
    env.advance(8 * 3_600_000);
    tick(&env);
    assert_eq!(env.sent(&env.me).len(), 2);
    assert_eq!(env.eng.borrow().outbox(), vec![("Three".to_string(), UNREACHED.to_string())]);
}

#[test]
fn cmp_31_a_send_waits_for_its_account_to_connect_at_launch() {
    let env = env();
    let mut w = env.window();
    set_network(&env, "me", false);
    send_titled(&env, &mut w, "One", "1");
    env.advance(10_001);
    tick(&env);
    set_network(&env, "me", true);
    env.shared.borrow_mut().settings.add_account("me", fini_core::ProviderKind::Gmail, "pat@example.com", "Me", fini_core::Ownership::Mine);
    let b = env.eng.borrow_mut().backends.remove(&AccountId::new("me")).unwrap();
    env.advance(15 * 60_000);
    tick(&env);
    assert_eq!(env.eng.borrow().outbox()[0].1, UNREACHED);
    env.eng.borrow_mut().register(AccountId::new("me"), b);
    tick(&env);
    assert_eq!(env.sent(&env.me).len(), 1, "at the next tick, not after another wait");
}

/// A draft that was sent but could not be deleted is opened and sent again:
/// the new message is not taken for the old one, which carries its draft's id.
#[test]
fn cmp_31_a_draft_sent_again_is_a_new_message() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "First");
    env.settle(&mut cw);
    let (draft, raw) = env.drafts(&env.me).remove(0);
    send_and_release(&env, &mut cw);
    assert_eq!(env.sent(&env.me).len(), 1);
    file_in_sent(&env.me, |s| s);
    // Gmail still has the draft.
    env.rt.block_on(env.me.provider.create_draft(&DraftContent { rfc822: raw, thread_id: None })).unwrap();
    crate::compose::sync_all(&env.eng);
    env.pump();
    let left = env.drafts(&env.me).remove(0).0;
    assert_ne!(left, draft);
    let mut w2 = env.window();
    env.open_draft(&mut w2, &left);
    let mut cw2 = env.compose_window(&mut w2);
    env.type_body(&mut cw2, " and more");
    set_network(&env, "me", false);
    send_and_release(&env, &mut cw2);
    set_network(&env, "me", true);
    env.advance(15 * 60_000);
    tick(&env);
    assert_eq!(env.sent(&env.me).len(), 2, "the second message is sent, not dropped");
    assert!(env.eng.borrow().sends.is_empty());
}

fn ident(raw: &[u8]) -> fini_mime::headers::SentIdentity {
    fini_mime::headers::SentIdentity::of(raw)
}

fn without_line(s: &str, name: &str) -> String {
    s.split_inclusive("\r\n").filter(|l| !l.to_ascii_lowercase().starts_with(name)).collect()
}

#[test]
fn cmp_31_send_undo_and_send_again_is_one_message_with_a_new_id() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t3");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Once");
    w.run("fini.send");
    let first = ident(&env.store.load_all()[0].rfc822).message_ids;
    env.advance(3_000);
    w.run("fini.compose.tick");
    w.run("fini.undo");
    w.run("fini.compose.tick");
    w.run("fini.send");
    let second = ident(&env.store.load_all()[0].rfc822).message_ids;
    assert_ne!(first, second);
    // Its first try meets no network; the retry keeps the id.
    set_network(&env, "me", false);
    env.advance(10_001);
    tick(&env);
    set_network(&env, "me", true);
    env.advance(15 * 60_000);
    tick(&env);
    let sent = env.sent(&env.me);
    assert_eq!(sent.len(), 1);
    assert_eq!(ident(&sent[0]).message_ids, second);
}

#[test]
fn cmp_31_a_retry_after_a_relaunch_is_known_by_the_id_of_its_press_of_send() {
    let env = env();
    let mut w = env.window();
    *env.me.send.drop_reply.lock().unwrap() = true;
    send_titled(&env, &mut w, "Plan", "Hello");
    env.advance(10_001);
    tick(&env);
    *env.me.send.drop_reply.lock().unwrap() = false;
    // Only the id can tell: the copy in Sent has no Date.
    file_in_sent(&env.me, |s| without_line(&s, "date:"));
    let (_shared, eng) = relaunch(&env, 3_600_000);
    assert_eq!(env.sent(&env.me).len(), 1);
    assert!(eng.borrow().sends.is_empty(), "found in Sent");
}

/// A reply was lost, and the message is edited in the Outbox and sent again.
/// Gmail kept Fini's id on the first copy, or wrote its own.
#[test]
fn cmp_31_a_message_edited_in_the_outbox_is_not_taken_for_the_first_copy() {
    for kept in [true, false] {
        let env = env();
        let mut w = env.window();
        *env.me.send.drop_reply.lock().unwrap() = true;
        send_titled(&env, &mut w, "Plan", "Hello");
        env.advance(10_001);
        tick(&env);
        file_in_sent(&env.me, |s| if kept { s } else { format!("Message-ID: <made@mail.example>\r\n{}", without_line(&s, "message-id:")) });
        *env.me.send.drop_reply.lock().unwrap() = false;
        let key = env.eng.borrow().sends[0].key.clone();
        w.run_arg("fini.outbox.edit", Some(&key));
        let id = *env.eng.borrow().composers.keys().last().unwrap();
        env.eng.borrow_mut().get_mut(id).unwrap().body = "Hello again".into();
        env.eng.borrow_mut().hold(id, None);
        set_network(&env, "me", false);
        env.advance(10_001);
        tick(&env);
        set_network(&env, "me", true);
        env.advance(15 * 60_000);
        tick(&env);
        let sent = env.sent(&env.me);
        assert_eq!(sent.len(), 2, "the edited message is sent");
        let (a, b) = (ident(&sent[0]), ident(&sent[1]));
        assert_ne!(a.message_ids, b.message_ids);
        assert_eq!(a.subject, b.subject);
        assert_eq!(b.date.unwrap() - a.date.unwrap(), 10, "each has the time of its own press of Send");
    }
}

#[test]
fn cmp_31_a_waiting_message_says_its_account_was_removed() {
    let env = env();
    let mut w = env.window();
    env.shared.borrow_mut().settings.add_account("me", fini_core::ProviderKind::Gmail, "pat@example.com", "Me", fini_core::Ownership::Mine);
    set_network(&env, "me", false);
    send_titled(&env, &mut w, "One", "1");
    send_titled(&env, &mut w, "Two", "2");
    env.advance(10_001);
    tick(&env);
    env.eng.borrow_mut().unregister(&AccountId::new("me"));
    tick(&env);
    assert_eq!(env.eng.borrow().outbox()[0].1, UNREACHED, "still in Settings: not connected yet");
    env.shared.borrow_mut().settings.remove_account("me");
    tick(&env);
    for (_, line) in env.eng.borrow().outbox() {
        assert_eq!(line, "Not sent: its account was removed. Edit or Discard");
    }
    assert!(!env.eng.borrow().busy(), "nothing left to wait for");
    // Added again, nothing goes by itself: the person is asked (D260).
    let send = Arc::new(GmailSendProvider::with_base_url(offline_url(), Arc::new(StaticTokens("ya29.test"))));
    env.eng.borrow_mut().register(AccountId::new("me"), Backend { drafts: env.me.provider.clone(), send });
    assert!(!env.eng.borrow().busy() && env.eng.borrow().overdue_asked().is_some());
    env.eng.borrow_mut().unregister(&AccountId::new("me"));
    tick(&env);
    let keys: Vec<String> = env.eng.borrow().sends.iter().map(|s| s.key.clone()).collect();
    let id = env.eng.borrow_mut().outbox_action(&keys[0], "edit").expect("Edit brings the message back");
    assert_eq!(env.eng.borrow().get(id).unwrap().subject, "One");
    env.eng.borrow_mut().outbox_action(&keys[1], "discard");
    assert!(env.eng.borrow().sends.is_empty());
}

/// A start of Fini with what the Outbox file has: whether Settings has the
/// account, and whether it is connected yet.
fn start(env: &Env, later: i64, in_settings: bool, connected: bool) -> (SharedRef, EngineRef) {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mailbox(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    if in_settings {
        shared.borrow_mut().settings.add_account("me", fini_core::ProviderKind::Gmail, "pat@example.com", "Me", fini_core::Ownership::Mine);
    }
    let eng = compose::engine(&shared);
    eng.borrow_mut().set_store(Box::new(env.store.clone()));
    eng.borrow_mut().set_clock(env.eng.borrow().now() + later);
    if connected {
        connect(env, &eng);
    }
    ticks(env, &shared, &eng);
    (shared, eng)
}

fn connect(env: &Env, eng: &EngineRef) {
    let send = Arc::new(GmailSendProvider::with_base_url(env.me.send.url.clone(), Arc::new(StaticTokens("ya29.test"))));
    eng.borrow_mut().register(AccountId::new("me"), Backend { drafts: env.me.provider.clone(), send });
}

fn ticks(env: &Env, shared: &SharedRef, eng: &EngineRef) {
    for _ in 0..3 {
        compose::tick_engine(shared, eng);
        env.rt.block_on(compose::pump(eng));
    }
}

/// One message that waits for the network, and one in its hold.
fn two_waiting(env: &Env) {
    let mut w = env.window();
    set_network(env, "me", false);
    send_titled(env, &mut w, "Waits", "1");
    env.advance(10_001);
    tick(env);
    send_titled(env, &mut w, "Held", "2");
    assert!(matches!(env.store.load_all()[0].state, SendState::Queued { .. }) && env.store.load_all()[1].state == SendState::Held);
}

/// Settings lost the account (D257), and it comes back later: nothing that waited
/// goes by itself, also not after another relaunch. A click sends it.
#[test]
fn cmp_40_what_waited_for_an_account_that_was_missing_asks_first() {
    let env = env();
    two_waiting(&env);
    start(&env, 1_000, false, false);
    assert!(env.store.load_all().iter().all(|s| s.state == SendState::Overdue), "on the disk");
    for later in [2_000, 20 * 24 * 3_600_000] {
        let (_shared, eng) = start(&env, later, true, true);
        assert!(env.sent(&env.me).is_empty(), "sent by itself");
        assert!(eng.borrow().outbox().iter().all(|(_, l)| l == "Overdue — not sent. Send now, Edit or Discard"), "{:?}", eng.borrow().outbox());
        assert!(eng.borrow().overdue_asked().is_some());
    }
    let (shared, eng) = start(&env, 2_000, true, true);
    let key = env.store.load_all()[0].key.clone();
    eng.borrow_mut().outbox_action(&key, "send_now");
    ticks(&env, &shared, &eng);
    assert_eq!(env.sent(&env.me).len(), 1);
}

/// settings.json can't be opened at the start, and can be a moment later (D257). Until
/// then nothing is marked, sent or cut off from its account; then both messages go.
#[test]
fn cmp_40_settings_that_open_late_make_nothing_overdue() {
    use std::os::unix::fs::PermissionsExt;
    let env = env();
    let dir = tempfile::tempdir().unwrap();
    let kept = dir.path().join("drafts.json");
    env.eng.borrow_mut().keep_drafts_in(kept.clone());
    two_waiting(&env);
    draft(&env, "me", "words-kept");
    env.eng.borrow_mut().keep_unsaved().unwrap();
    let words = std::fs::read(&kept).unwrap();
    let before = env.store.load_all();

    let mut whole = fini_app::settings::Settings::default();
    whole.add_account("me", fini_core::ProviderKind::Gmail, "pat@example.com", "Me", fini_core::Ownership::Mine);
    whole.save(dir.path()).unwrap();
    let mode = |m| std::fs::set_permissions(fini_app::settings::Settings::path_in(dir.path()), std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mailbox(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let (mut file, loaded) = fini_app::settings::store::SettingsStore::open(dir.path());
    shared.borrow_mut().settings = loaded;
    let eng = compose::engine(&shared);
    eng.borrow_mut().set_store(Box::new(env.store.clone()));
    eng.borrow_mut().keep_drafts_in(kept.clone());
    eng.borrow_mut().set_clock(env.eng.borrow().now() + 20_000);
    assert!(compose::kept_hosts(&shared).is_empty());
    // A click in Settings can't be saved, and the file is still not known.
    file.set(&mut shared.borrow_mut().settings, "view.footer", serde_json::json!(false), 0).unwrap_err();
    assert!(shared.borrow().settings.unopened);
    ticks(&env, &shared, &eng);
    eng.borrow_mut().keep_unsaved().unwrap();
    assert_eq!(env.store.load_all(), before);
    assert!(eng.borrow().outbox().iter().all(|(_, l)| !l.contains("removed")), "{:?}", eng.borrow().outbox());
    let now: serde_json::Value = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
    let was: serde_json::Value = serde_json::from_slice(&words).unwrap();
    assert_eq!(now["drafts"][0]["composer"]["account"], was["drafts"][0]["composer"]["account"], "the draft keeps its account");

    mode(0o600);
    assert!(file.sync(&mut shared.borrow_mut().settings, 0).reloaded);
    assert!(!shared.borrow().settings.unopened && shared.borrow().settings.footer, "what the file says");
    connect(&env, &eng);
    eng.borrow_mut().set_clock(env.eng.borrow().now() + 120_000);
    ticks(&env, &shared, &eng);
    assert_eq!(env.sent(&env.me).len(), 2);
}

/// One that may have gone keeps its own line.
#[test]
fn cmp_40_what_may_have_gone_says_so_when_its_account_returns() {
    let env = env();
    cut_off(&env, false);
    start(&env, 1_000, false, false);
    let (_shared, eng) = start(&env, 3_600_000, true, true);
    assert_eq!(eng.borrow().outbox()[0].1, "May already have been sent. Send now, Edit or Discard");
    assert_eq!(env.sent(&env.me).len(), 1, "not a second time");
}

/// Every normal launch: the account is in Settings and only connects later, or waits
/// for a sign-in. What waits goes by itself as soon as it is there.
#[test]
fn cmp_40_an_account_that_is_slow_to_connect_makes_nothing_overdue() {
    let env = env();
    two_waiting(&env);
    for later in [1_000, 2_000] {
        start(&env, later, true, false);
        assert!(!env.store.load_all().iter().any(|s| s.state == SendState::Overdue), "{:?}", env.store.load_all().iter().map(|s| &s.state).collect::<Vec<_>>());
    }
    let (shared, eng) = start(&env, 20_000, true, false);
    connect(&env, &eng);
    eng.borrow_mut().set_clock(env.eng.borrow().now() + 120_000);
    ticks(&env, &shared, &eng);
    assert_eq!(env.sent(&env.me).len(), 2);
}

#[test]
fn cmp_31_rejected_send_shows_provider_error() {
    let env = env();
    *env.me.send.fail_status.lock().unwrap() = Some(400);
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Refused");
    send_and_release(&env, &mut cw);
    let ob = env.eng.borrow().outbox();
    assert_eq!(ob.len(), 1);
    assert!(ob[0].1.contains("Gmail 400") && ob[0].1.contains("mock failure"), "{ob:?}");
    // Backoff retry once the failure clears.
    *env.me.send.fail_status.lock().unwrap() = None;
    env.advance(60_001);
    w.run("fini.compose.tick");
    env.pump();
    assert_eq!(env.sent(&env.me).len(), 1);
}

#[test]
fn cmp_38_hold_persisted_before_toast_and_quit_choices() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Quit test");
    cw.run("fini.send");
    let stored = env.store.load_all();
    assert_eq!(stored.len(), 1, "Outbox entry exists once the toast shows");
    assert_eq!(stored[0].state, SendState::Held);
    assert!(cw.toast.is_some());
    env.advance(2_000);
    w.run("app.quit");
    assert!(w.requests.is_empty(), "quit confirmation instead of quitting");
    assert_eq!(env.eng.borrow().quit, Some(compose::engine::QuitState::Asking));
    w.run("fini.quit.send_now");
    env.pump();
    w.run("fini.compose.tick");
    assert!(w.requests.contains(&Request::Quit));
    assert_eq!(env.sent(&env.me).len(), 1, "in Gmail Sent before quitting");
    assert!(env.store.load_all().is_empty(), "Outbox empty on relaunch");

    // Quit and Send at Next Launch.
    w.requests.clear();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Next launch");
    cw.run("fini.send");
    env.advance(2_000);
    w.run("app.quit");
    w.run("fini.quit.later");
    assert!(w.requests.contains(&Request::Quit));
    assert_eq!(env.sent(&env.me).len(), 1, "nothing more sent while closed");
    // Relaunch 5 minutes later with the same store.
    let relaunch = relaunch(&env, 5 * 60_000);
    assert_eq!(env.sent(&env.me).len(), 2, "sent at once on relaunch");
    drop(relaunch);
}

/// A fresh engine on the same store and mocks, `later` ms after the old clock.
fn relaunch(env: &Env, later: i64) -> (SharedRef, EngineRef) {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mailbox(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let eng = compose::engine(&shared);
    let now = env.eng.borrow().now();
    {
        let mut e = eng.borrow_mut();
        e.set_store(Box::new(env.store.clone()));
        e.set_clock(now + later);
        for (id, a) in [("me", &env.me), ("dev", &env.dev)] {
            let send = Arc::new(GmailSendProvider::with_base_url(a.send.url.clone(), Arc::new(StaticTokens("ya29.test"))));
            e.register(AccountId::new(id), Backend { drafts: a.provider.clone(), send });
        }
    }
    let mut w = WindowModel::new(shared.clone(), WindowKind::Viewer);
    w.run("fini.compose.tick");
    env.rt.block_on(compose::pump(&eng));
    w.run("fini.compose.tick");
    (shared, eng)
}

#[test]
fn cmp_39_one_undo_stack_shared_with_triage() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t3");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Reply first");
    w.run("fini.send");
    // E on another thread.
    let i = w.rows().iter().position(|r| r.thread.as_str() == "t1").unwrap();
    w.cursor = i;
    w.focus = Pane::List;
    w.run("fini.done");
    assert!(!env.shared.borrow().mailbox.in_inbox(&ThreadId::new("t1")));
    w.run("fini.undo");
    assert!(env.shared.borrow().mailbox.in_inbox(&ThreadId::new("t1")), "that thread returns");
    assert_eq!(env.eng.borrow().held_keys().len(), 1, "send still counting down");
    assert!(w.compose.is_none());
    w.run("fini.undo");
    assert!(env.eng.borrow().held_keys().is_empty(), "send cancelled");
    assert_eq!(w.compose.as_ref().unwrap().draft.body.text, "Reply first");
    // A hold that expires leaves the stack.
    w.compose.as_mut().unwrap().draft.focus = ComposeFocus::Body;
    w.focus = Pane::Compose;
    w.run("fini.send");
    assert!(matches!(env.shared.borrow().mailbox.undo.peek(), Some(fini_core::undo::UndoEntry::SendHold { .. })));
    env.advance(10_001);
    w.run("fini.compose.tick");
    assert!(!matches!(env.shared.borrow().mailbox.undo.peek(), Some(fini_core::undo::UndoEntry::SendHold { .. })));
}

#[test]
fn cmp_40_overdue_rule_after_crash_or_sleep() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Crash soon");
    cw.run("fini.send");
    // Force quit 2 s later; relaunch after 1 minute: sent at launch.
    let _r = relaunch(&env, 60_000);
    assert_eq!(env.sent(&env.me).len(), 1);

    // Sleep 20 minutes: not sent, the prompt appears.
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "Sleep through it");
    cw.run("fini.send");
    let (_s, eng) = relaunch(&env, 20 * 60_000);
    assert_eq!(env.sent(&env.me).len(), 1, "Gmail Sent does not contain it");
    let key = {
        let e = eng.borrow();
        let s = e.sends.iter().find(|s| s.state == SendState::Overdue).expect("prompt: Send now, Edit, Discard");
        s.key.clone()
    };
    eng.borrow_mut().overdue(&key, "send_now");
    env.rt.block_on(compose::pump(&eng));
    assert_eq!(env.sent(&env.me).len(), 2);
}

/// Escape on the overdue question puts it aside for this run of Fini only.
#[test]
fn cmp_40_an_overdue_question_put_aside_is_back_after_a_launch() {
    let env = env();
    let mut w = env.window();
    send_titled(&env, &mut w, "hi there mate", "Late");
    let (_s, eng) = relaunch(&env, 20 * 60_000);
    let key = eng.borrow().overdue_asked().expect("asked").key.clone();
    eng.borrow_mut().put_aside(&key);
    assert!(eng.borrow().overdue_asked().is_none());
    assert_eq!(eng.borrow().sends.len(), 1, "it stays in the Outbox");
    let (_s, eng) = relaunch(&env, 30 * 60_000);
    assert_eq!(eng.borrow().overdue_asked().map(|s| s.key.clone()), Some(key), "asked again");
    assert!(env.sent(&env.me).is_empty());
}

/// Compose a message to Kate in a compose window with this subject, and press Send.
pub fn send_titled(env: &Env, w: &mut WindowModel, subject: &str, body: &str) {
    w.run("fini.compose");
    let mut cw = env.compose_window(w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, body);
    let id = *env.eng.borrow().composers.keys().last().unwrap();
    env.eng.borrow_mut().get_mut(id).unwrap().subject = subject.into();
    cw.run("fini.send");
}

/// Two messages that may have gone leave with their account: each has its line,
/// and a click on one takes that one away (D268).
#[test]
fn cmp_31_a_click_takes_one_line_away() {
    let env = env();
    let mut w = env.window();
    for subject in ["One", "Two"] {
        send_titled(&env, &mut w, subject, "x");
    }
    let now = env.eng.borrow().now();
    env.eng.borrow_mut().sends.iter_mut().for_each(|s| s.unsure_since_ms = Some(now));
    env.eng.borrow_mut().remove_account(&AccountId::new("me"));
    assert!(env.eng.borrow().busy(), "the app's ticker brings them");
    tick(&env);
    let line = |x: &str| format!("“{x}” may have been sent before its account was removed. Check Sent in Gmail.");
    let shown = |w: &WindowModel| w.banners().into_iter().map(|b| b.text).filter(|t| t.contains("before its account")).collect::<Vec<_>>();
    assert_eq!(shown(&w), [line("Two")], "the newest");
    w.click_banner("another line");
    assert_eq!(shown(&w), [line("Two")]);
    w.click_banner(&line("Two"));
    assert_eq!(shown(&w), [line("One")], "then the one before it");
    w.click_banner(&line("One"));
    assert!(shown(&w).is_empty() && env.said().is_empty());
}

#[test]
fn cmp_40_hold_found_overdue_in_a_running_process_asks_instead_of_sending() {
    // D168: the process kept running (the Mac slept, or nothing ticked) and
    // the hold is found 16 minutes past its release. It is not sent.
    let env = env();
    let mut w = env.window();
    send_titled(&env, &mut w, "hi there mate", "Late");
    assert_eq!(env.eng.borrow().sends[0].state, SendState::Held);
    env.advance(10_000 + 16 * 60_000);
    w.run("fini.compose.tick");
    env.pump();
    assert!(env.sent(&env.me).is_empty(), "an overdue hold is never sent unasked");
    assert_eq!(env.eng.borrow().sends[0].state, SendState::Overdue);
    assert_eq!(env.store.load_all()[0].state, SendState::Overdue, "persisted");
    assert!(!matches!(env.shared.borrow().mailbox.undo.peek(), Some(fini_core::undo::UndoEntry::SendHold { .. })), "its undo entry is gone");
    // Asked: Send now sends it.
    let key = env.eng.borrow().sends[0].key.clone();
    w.run_arg("fini.outbox.send_now", Some(&key));
    env.pump();
    assert_eq!(env.sent(&env.me).len(), 1);
    assert!(env.eng.borrow().sends.is_empty());

    // At most 15 minutes late in a running process: sent at once.
    send_titled(&env, &mut w, "a bit late", "Fine");
    env.advance(10_000 + 14 * 60_000);
    w.run("fini.compose.tick");
    env.pump();
    assert_eq!(env.sent(&env.me).len(), 2, "14 minutes late still sends");

    // Send Now and Quit sends every hold, however late.
    send_titled(&env, &mut w, "quit", "Now");
    env.advance(10_000 + 30 * 60_000);
    w.run("fini.quit.send_now");
    env.pump();
    assert_eq!(env.sent(&env.me).len(), 3);
}

#[test]
fn cmp_31_outbox_row_lists_engine_sends_with_their_state() {
    let env = env();
    let mut w = env.window();
    let row = |w: &WindowModel| w.sidebar().iter().position(|(_, v)| v == &Some(View::Outbox));
    assert_eq!(row(&w), None, "no Outbox row while nothing waits");
    send_titled(&env, &mut w, "hi there mate", "Held");
    let i = row(&w).expect("Outbox row while a send is held");
    assert_eq!(w.sidebar()[i].0, "Outbox");
    assert_eq!(w.sidebar_count_labels()[i].as_deref(), Some("1"), "the row counts the sends");
    {
        let e = env.eng.borrow();
        assert_eq!(e.outbox_status(&e.sends[0]), "Sending in 10 s");
    }
    // Edit from the Outbox: the composer comes back, the send and its undo entry go.
    let key = env.eng.borrow().sends[0].key.clone();
    w.run_arg("fini.outbox.edit", Some(&key));
    assert!(env.eng.borrow().sends.is_empty());
    assert!(env.eng.borrow().composers.values().any(|c| c.subject == "hi there mate"), "back in compose");
    assert!(!matches!(env.shared.borrow().mailbox.undo.peek(), Some(fini_core::undo::UndoEntry::SendHold { .. })));
    assert_eq!(row(&w), None);

    // Queued after a refusal: "Not sent: reason", then Discard.
    *env.me.send.fail_status.lock().unwrap() = Some(400);
    let mut w2 = env.window();
    send_titled(&env, &mut w2, "refused", "No");
    env.advance(10_001);
    w2.run("fini.compose.tick");
    env.pump();
    let (key, status) = {
        let e = env.eng.borrow();
        let s = e.sends.iter().find(|s| s.snapshot.subject == "refused").unwrap();
        (s.key.clone(), e.outbox_status(s))
    };
    assert!(status.starts_with("Not sent: ") && status.contains("Gmail 400"), "{status}");
    w2.run_arg("fini.outbox.discard", Some(&key));
    assert!(env.eng.borrow().sends.iter().all(|s| s.key != key));
    assert!(env.sent(&env.me).is_empty(), "discarded, never sent");
    // Overdue reads as Overdue.
    send_titled(&env, &mut w2, "slept", "Zz");
    env.advance(10_000 + 20 * 60_000);
    w2.run("fini.compose.tick");
    let e = env.eng.borrow();
    assert!(e.outbox_status(&e.sends[0]).starts_with("Overdue"));
}

#[test]
fn plt_14_update_refusal_names_the_unsent_message_and_offers_the_outbox() {
    use fini_platform::update::{may_install, InstallBlockers, InstallDecision};
    let env = env();
    let mut w = env.window();
    send_titled(&env, &mut w, "hi there mate", "Waiting");
    let blockers = InstallBlockers { compose_has_unsaved_changes: false, outbox_len: env.eng.borrow().sends.len() };
    let InstallDecision::Defer(why) = may_install(blockers) else { panic!("a held send blocks the install") };
    let (detail, show_outbox) = fini_app::update::refusal(&env.shared, why);
    assert!(detail.starts_with("\u{201c}hi there mate\u{201d} is waiting to send."), "{detail}");
    assert!(show_outbox);
    assert_eq!(fini_app::update::REFUSAL_BUTTONS[0], "Show Outbox");
    // Show Outbox opens the view that lists it.
    w.run("fini.go_to.outbox");
    assert_eq!(w.view, View::Outbox);
    // Unsaved compose text is not named as mail.
    let (detail, show_outbox) = fini_app::update::refusal(&env.shared, "compose has unsaved changes");
    assert!(!show_outbox && detail.starts_with("Compose has unsaved changes"), "{detail}");
}

// ------------------------------------------------------------- signatures

#[test]
fn cmp_41_signature_placement_and_delimiter_rule() {
    let env = env();
    env.original(
        "t2",
        "Delivered-To: billing@deverge.example
From: Sam Vendor <sam@vendor.example>
To: billing@deverge.example
Subject: Contract
Message-ID: <s41@vendor.example>
Content-Type: text/plain

Line one
Line two
",
    );
    let mut w = env.window();
    env.select(&mut w, "t2");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Reply body");
    w.run("fini.compose.plain_text");
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.dev);
    assert_eq!(part_types(&raw), vec!["text/plain"]);
    let text = text_part(&raw);
    assert!(!text.contains('<') || !text.contains("<b>"), "no tags");
    assert!(!text.lines().any(|l| l == "-- " || l == "--"), "{text}");
    let body = text.find("Reply body").unwrap();
    let sig = text.find("Deverge Billing").unwrap();
    let quote = text.find("> Line one").unwrap();
    assert!(body < sig && sig < quote, "{text}");
    assert!(text.contains("Deverge <https://deverge.example>"), "link as text <url>: {text}");
    for l in text.lines() {
        assert!(!(l.contains('<') && l.contains('>') && (l.contains("<b") || l.contains("<div") || l.contains("<a "))), "tag in {l}");
    }

    // A new message from the same alias ends with "-- " and the signature.
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    cw.run_arg("fini.compose.from.choose", Some("billing@deverge.example"));
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "New message");
    send_and_release(&env, &mut cw);
    let text = text_part(&env.sent(&env.dev)[1]);
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let dash = lines.iter().position(|l| *l == "-- ").expect("delimiter");
    assert_eq!(lines[dash + 1], "Deverge Billing");

    // A reply whose quote was removed ends with the delimiter and signature too.
    env.select(&mut w, "t2");
    env.answer(&mut w, "fini.reply");
    w.compose.as_mut().unwrap().draft.focus = ComposeFocus::Quote;
    w.run("fini.quote.remove");
    env.type_body(&mut w, "No quote");
    send_and_release(&env, &mut w);
    let text = text_part(&env.sent(&env.dev)[2]);
    assert!(text.lines().any(|l| l == "-- "), "{text}");
    assert!(!text.contains("> Line one"));
}

#[test]
fn cmp_42_remove_or_convert_signature_per_message() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, "No signature please");
    cw.run("fini.signature.remove");
    // Cmd-Z restores, remove again.
    cw.run("text.undo");
    let id = env.active(&cw);
    assert_eq!(env.eng.borrow().get(id).unwrap().sig, SigState::Block);
    cw.run("fini.signature.remove");
    send_and_release(&env, &mut cw);
    let raw = sent_one(&env, &env.me);
    assert!(!text_part(&raw).contains("Pat Example"));
    assert!(!html_part(&raw).unwrap().contains("gmail_signature"));
    // The next draft from that alias has it again.
    w.run("fini.compose");
    let cw2 = env.compose_window(&mut w);
    let id2 = env.active(&cw2);
    assert_eq!(env.eng.borrow().get(id2).unwrap().sig, SigState::Block);
    assert_eq!(env.eng.borrow().get(id2).unwrap().signature_html.as_deref(), Some(seeded(ME_SIG).as_str()));
    // Convert to text: editable in the body; the stored signature is unchanged.
    let mut cw2 = cw2;
    cw2.run("fini.signature.to_text");
    assert!(cw2.compose.as_ref().unwrap().draft.body.text.contains("Pat Example"));
    assert_eq!(env.shared.borrow().settings.signature_for("pat@example.com").as_deref(), Some(seeded(ME_SIG).as_str()));
    // An alias with an empty signature adds nothing.
    let mut w3 = env.window();
    w3.run("fini.compose");
    let mut cw3 = env.compose_window(&mut w3);
    cw3.run_arg("fini.compose.from.choose", Some("empty@deverge.example"));
    env.type_field(&mut cw3, "kate@client.example");
    env.type_body(&mut cw3, "Plain");
    env.settle(&mut cw3);
    let d = env.drafts(&env.dev);
    let raw = &d.last().unwrap().1;
    assert!(!text_part(raw).lines().any(|l| l == "-- "));
    assert!(!html_part(raw).unwrap().contains("gmail_signature"));
}

#[test]
fn cmp_43_quoted_cid_parts_carried_with_original_ids() {
    let env = env();
    env.original("t1", HTML_ORIGINAL);
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "With logo");
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.me);
    assert!(part_types(&raw).contains(&"multipart/related".to_string()));
    let p = parse(&raw);
    let logo = p.inline_part("logo@client").expect("inline part with the original Content-ID");
    assert_eq!(logo.mime_type, "image/png");
    assert!(html_part(&raw).unwrap().contains("src=\"cid:logo@client\""));
}

#[test]
fn cmp_44_plain_text_original_escaped_and_prefixed() {
    let env = env();
    env.original(
        "t1",
        "From: Kate Client <kate@client.example>
To: pat@example.com
Subject: Invoice 42
Message-ID: <p44@client.example>
Content-Type: text/plain

Look: <b>hi</b>
",
    );
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Literal");
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.me);
    let html = html_part(&raw).unwrap();
    assert!(html.contains("<blockquote class=\"gmail_quote\" style=\"white-space:pre-wrap\">Look: &lt;b&gt;hi&lt;/b&gt;"), "{html}");
    assert!(text_part(&raw).lines().any(|l| l == "> Look: <b>hi</b>"));
}

#[test]
fn cmp_45_quote_preview_blocks_remote_content() {
    use fini_render::fetch::Fetcher;
    use std::sync::Mutex;
    struct Log(Mutex<Vec<String>>);
    impl Fetcher for Log {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            self.0.lock().unwrap().push(url.to_string());
            Ok(vec![])
        }
    }
    let env = env();
    env.original(
        "t1",
        "From: Kate Client <kate@client.example>
To: pat@example.com
Subject: Invoice 42
Message-ID: <r45@client.example>
Content-Type: text/html

<p>Hi</p><img src=\"https://images.tracker.example/pixel.png\" width=\"600\" height=\"200\">
",
    );
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    w.run("fini.compose.preview");
    let id = env.active(&w);
    let log = Log(Mutex::new(vec![]));
    let e = env.eng.borrow();
    let c = e.get(id).unwrap();
    let preview = compose::mime::html_part(c);
    let allowed = compose::quote_remote::fetch_allowed(&preview, c.live_quote().unwrap(), &fini_render::remote::RemotePolicy::default(), &log);
    assert_eq!(allowed, 0);
    assert!(log.0.lock().unwrap().is_empty(), "no request to the image host");
    // Allowed sender: the same code path fetches.
    let mut policy = fini_render::remote::RemotePolicy::default();
    policy.senders.insert("kate@client.example".into());
    let n = compose::quote_remote::fetch_allowed(&preview, c.live_quote().unwrap(), &policy, &log);
    assert_eq!(n, 1);
}

// ------------------------------------------------------------ lifecycle

#[test]
fn cmp_46_discard_deletes_and_undo_recreates() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "To be discarded");
    env.settle(&mut w);
    assert_eq!(env.drafts(&env.me).len(), 1);
    w.run("fini.compose.discard"); // Cmd-Shift-Delete
    env.pump();
    assert!(w.compose.is_none());
    assert!(env.drafts(&env.me).is_empty(), "gone from Drafts");
    w.focus = Pane::Reader;
    w.run("fini.undo"); // U in the reader
    env.pump();
    let d = env.drafts(&env.me);
    assert_eq!(d.len(), 1, "back in Drafts");
    assert!(text_part(&d[0].1).contains("To be discarded"));
    let host = w.compose.as_ref().expect("inline composer reopened");
    assert_eq!(host.placement, Placement::Inline);
    assert_eq!(host.draft.body.text, "To be discarded");
}

#[test]
fn cmp_47_existing_draft_opens_in_its_surface() {
    let env = env();
    env.original("t1", HTML_ORIGINAL);
    // Drafts created in Gmail web: a reply into t1, and a new message.
    let reply = "From: pat@example.com\r\nTo: kate@client.example\r\nSubject: Re: Invoice 42\r\nIn-Reply-To: <orig-42@client.example>\r\nContent-Type: text/plain\r\n\r\nWeb reply\r\n";
    let fresh = "From: pat@example.com\r\nTo: x@y.example\r\nSubject: Hello\r\nContent-Type: text/plain\r\n\r\nWeb new\r\n";
    let (r, n) = env.rt.block_on(async {
        let r = env.me.provider.create_draft(&DraftContent { rfc822: reply.as_bytes().to_vec(), thread_id: None }).await.unwrap();
        let n = env.me.provider.create_draft(&DraftContent { rfc822: fresh.as_bytes().to_vec(), thread_id: None }).await.unwrap();
        (r, n)
    });
    crate::compose::sync_all(&env.eng);
    env.pump();
    // Its conversation is in Drafts, as Gmail lists it.
    env.shared.borrow_mut().mailbox.messages.get_mut(&MessageId::new("t1-m1")).unwrap().labels.insert(Label::Draft);
    env.shared.borrow_mut().mailbox.touch();
    let mut w = env.window();
    w.go(View::Drafts);
    env.open_draft(&mut w, &r.provider_draft_id);
    let host = w.compose.as_ref().expect("inline");
    assert_eq!(host.placement, Placement::Inline);
    assert_eq!(host.draft.reply_to, Some(ThreadId::new("t1")));
    assert_eq!(host.draft.body.text, "Web reply");
    env.open_draft(&mut w, &n.provider_draft_id);
    assert!(w.requests.iter().any(|r| matches!(r, Request::OpenCompose(_))), "compose window");
    let cw = env.compose_window(&mut w);
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "Web new");
    // Choosing either again focuses the open composer.
    env.open_draft(&mut w, &n.provider_draft_id);
    assert!(!w.requests.iter().any(|r| matches!(r, Request::OpenCompose(_))), "not opened twice");
    assert_eq!(env.eng.borrow().focus_requests.len(), 1);
    w.focus = Pane::List;
    env.open_draft(&mut w, &r.provider_draft_id);
    assert_eq!(w.focus, Pane::Compose);
}

#[test]
fn cmp_48_reply_to_own_message_addresses_original_recipients() {
    let env = env();
    env.original(
        "t2",
        "From: Deverge Billing <billing@deverge.example>
To: Client <client@acme.example>
Cc: pat@example.com, cfo@acme.example
Subject: Contract
Message-ID: <own48@deverge.example>
Content-Type: text/plain

Our invoice.
",
    );
    let mut w = env.window();
    env.select(&mut w, "t2");
    env.answer(&mut w, "fini.reply");
    let id = env.active(&w);
    {
        let e = env.eng.borrow();
        let c = e.get(id).unwrap();
        assert_eq!(compose::addr::addresses(&c.to).iter().map(|a| a.email.clone()).collect::<Vec<_>>(), vec!["client@acme.example"]);
        assert_eq!(c.from, "billing@deverge.example");
        assert!(c.cc.is_empty());
    }
    w.run("fini.compose.discard");
    env.answer(&mut w, "fini.reply_all");
    let id = env.active(&w);
    let e = env.eng.borrow();
    let c = e.get(id).unwrap();
    assert!(c.cc.contains("cfo@acme.example"), "reply all adds Cc");
    assert_eq!(c.from, "billing@deverge.example");
}

#[test]
fn cmp_50_mailto_prefills_and_never_sends() {
    let env = env();
    let mut w = env.window();
    w.run_arg("fini.mailto", Some("mailto:a@x.com?subject=Hi&body=Test&from=evil@x.com&in-reply-to=%3Cx%40y%3E"));
    let cw = env.compose_window(&mut w);
    assert_eq!(cw.kind, WindowKind::Compose);
    let id = env.active(&cw);
    {
        let e = env.eng.borrow();
        let c = e.get(id).unwrap();
        assert_eq!(c.to, "a@x.com");
        assert_eq!(c.subject, "Hi");
        assert_eq!(c.body, "Test");
        assert_eq!(c.from, "pat@example.com", "From stays the default account");
        assert!(c.in_reply_to.is_none());
    }
    env.advance(60_000);
    w.run("fini.compose.tick");
    env.pump();
    assert!(env.sent(&env.me).is_empty());
    assert!(env.eng.borrow().sends.is_empty(), "no Outbox entry");
    // Cc, Bcc and percent-decoding.
    w.run_arg("fini.mailto", Some("mailto:?to=b%40x.com&cc=c@x.com&bcc=d@x.com&subject=A%20B"));
    let cw2 = env.compose_window(&mut w);
    let id2 = env.active(&cw2);
    let e = env.eng.borrow();
    let c = e.get(id2).unwrap();
    assert_eq!((c.to.as_str(), c.cc.as_str(), c.bcc.as_str(), c.subject.as_str()), ("b@x.com", "c@x.com", "d@x.com", "A B"));
}

/// The window a link opens, and its composer.
fn linked(env: &Env, w: &mut WindowModel, url: &str) -> (WindowModel, compose::composer::Composer) {
    w.run_arg("fini.mailto", Some(url));
    let cw = env.compose_window(w);
    let c = env.eng.borrow().get(env.active(&cw)).unwrap().clone();
    (cw, c)
}

/// The body's HTML, without the signature.
fn html_of(env: &Env, cw: &WindowModel) -> String {
    let id = env.active(cw);
    let html = compose::mime::html_part(env.eng.borrow().get(id).unwrap());
    html.split("<br><div dir=\"ltr\" class=\"gmail_signature\">").next().unwrap().to_string()
}

#[test]
fn cmp_50_links_are_read_as_written() {
    let env = env();
    let mut w = env.window();
    let (_, c) = linked(&env, &mut w, "MailTo:a@x.com?cc=b@x.com&cc=c@x.com&subject=5%aé&body=one&attach=/etc/hosts&attachment=file:///etc/hosts");
    assert_eq!((c.to.as_str(), c.cc.as_str(), c.subject.as_str(), c.body.as_str()), ("a@x.com", "b@x.com, c@x.com", "5%aé", "one"));
    assert!(c.attachments.is_empty() && !c.show_bcc);
    // A line break adds no recipient, in the window or in the mail.
    let (_, c) = linked(&env, &mut w, "mailto:a@x.com?subject=Hi%0D%0ABcc:%20e@x.com&bcc=d@x.com&body=two");
    assert_eq!((c.subject.as_str(), c.bcc.as_str(), c.show_bcc), ("Hi Bcc: e@x.com", "d@x.com", true));
    let raw = String::from_utf8(compose::mime::build(&c, 0).unwrap()).unwrap();
    assert_eq!(raw.lines().filter(|l| l.starts_with("Bcc")).collect::<Vec<_>>(), ["Bcc: <d@x.com>"]);
    // Too long, or another kind of link: no window.
    let n = env.eng.borrow().composers.len();
    for url in [format!("mailto:a@x.com?body={}", "x".repeat(200_000)), "https://x.example".into()] {
        w.run_arg("fini.mailto", Some(&url));
    }
    assert!(w.requests.is_empty());
    assert_eq!(env.eng.borrow().composers.len(), n);
}

/// Everything a link could want to be read as something else.
const MARKED: &str = "# Hi *you* & **me** `x`\n    code\n\n- 1. ![p](https://t.example/p.png) <img src=https://t.example/q.png>\n[a]: https://t.example/r\n<style>@import '//t.example/s'</style> &lt; https://t.example/u \\";

fn as_url(text: &str) -> String {
    text.bytes().map(|b| format!("%{b:02X}")).collect()
}

/// What a reader of the HTML part sees: tags gone, references decoded.
fn seen(html: &str) -> String {
    let mut out = String::new();
    for part in html.replace("<br />\n", "\n").split('<') {
        out.push_str(part.split_once('>').map_or(part, |(_, t)| t));
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&").trim_end().to_string()
}

#[test]
fn cmp_50_the_body_of_a_link_arrives_as_the_characters_themselves() {
    let env = env();
    let mut w = env.window();
    let (mut cw, c) = linked(&env, &mut w, &format!("mailto:a@x.com?body={}", as_url(MARKED)));
    assert_eq!(c.body, MARKED, "the window shows the text itself");
    assert!(compose::mime::plain_part(&c).starts_with(MARKED));
    let html = html_of(&env, &cw);
    assert!(seen(&html).starts_with(MARKED), "{html}");
    for tag in ["<img", "<style", "<h1", "<li", "<code", "<pre", "<strong", "<em", "<a "] {
        assert!(!html.contains(tag), "{tag} in {html}");
    }
    // Typed around it, Markdown works as always, and the link's text stays as it is.
    let edit = |cw: &mut WindowModel, text: String| {
        cw.compose.as_mut().unwrap().draft.body = fini_app::state::text::TextBuffer::new(&text);
        cw.run("fini.compose.tick");
    };
    edit(&mut cw, format!("{MARKED}\n\nand **mine**"));
    edit(&mut cw, format!("*Dear* all,\n\n{MARKED}\n\nand **mine**"));
    let html = html_of(&env, &cw);
    assert!(html.contains("<em>Dear</em>") && html.contains("<strong>mine</strong>"), "{html}");
    assert!(seen(&html).contains(MARKED) && !html.contains("<img"), "{html}");
    // An edit inside it does not wake it up.
    let inside = MARKED.replace("q.png", "Q.png");
    edit(&mut cw, format!("*Dear* all,\n\n{inside}\n\nand **mine**"));
    let html = html_of(&env, &cw);
    assert!(seen(&html).contains(&inside) && !html.contains("<img") && html.contains("<strong>mine</strong>"), "{html}");
}

/// Reopening a draft: only what its own HTML has, or what cannot load
/// anything, may become a tag again.
#[test]
fn cmp_50_only_harmless_tags_come_back_from_the_text_of_a_draft() {
    use compose::markdown::{adds_picture, to_html};
    let loads = [
        r#"<img src="https://t.example/x.png">"#,
        r#"<img src="https:&#x2f;&#x2f;t.example/x.png">"#,
        r#"<img src="https:\\t.example\x.png">"#,
        r#"<img src="https:/t.example/x.png">"#,
        r#"<a style="background:url(https://t.example/x.png)">x</a>"#,
        r#"<a href="https://t.example" style="background:url(//t.example/x.png)">x</a>"#,
        r#"<p style="background:url(https:\\t.example\x.png)">x</p>"#,
        "<style>@import 'https://t.example/s.css';</style>",
        "<style>\np { background: url(https://t.example/x.png) }\n</style>",
        "<!-- x --><b>x</b>",
        "![p](https:/t.example/x.png)",
    ];
    let missed: Vec<_> = loads.iter().filter(|md| !adds_picture(md, "<div>x</div>")).collect();
    assert!(missed.is_empty(), "{missed:#?}");
    // The draft has a tag like it, with something else to load.
    let near = [("<style>@import 'https://t.example/s.css';</style>", "<style>p{}</style>"), (r#"<img alt=">" src="https://t.example/x.png">"#, r#"<img alt=">" src="cid:a">"#)];
    for (md, html) in near {
        assert!(adds_picture(md, html), "{md}");
    }
    // All that Markdown writes is harmless, or stands in a draft Fini wrote.
    let plain = "# H\n\n*a* **b** ~~c~~ `d` [e](https://x.example) https://y.example\n\n> q\n\n- l\n\n1. n\n\n---\n\n```\ncode\n```\n\n| t |\n|---|\n| u |\n\nx\\\ny";
    assert!(!adds_picture(plain, ""));
    for md in loads.iter().copied().chain([plain, "3. three", "```rust\nx\n```", "[t](https://x.example \"title\")"]) {
        assert!(!adds_picture(md, &to_html(md).replace('\n', "\r\n")), "{md}");
    }
}

#[test]
fn cmp_50_the_sent_mail_holds_the_text_of_a_link_also_after_undo_and_a_restart() {
    let env = env();
    let mut w = env.window();
    let (mut cw, _) = linked(&env, &mut w, &format!("mailto:a@x.com?subject=Hi&body={}", as_url(MARKED)));
    cw.run("fini.send");
    let key = env.store.load_all()[0].key.clone();
    // Another Fini knows only what the store holds.
    let mut later = compose::ComposeEngine::default();
    later.set_store(Box::new(env.store.clone()));
    let (id, _) = later.cancel_hold(&key).expect("back in compose");
    let c = later.get(id).unwrap();
    assert_eq!(c.body, MARKED);
    assert!(!compose::mime::html_part(c).contains("<img"));

    env.advance(10_001);
    cw.run("fini.compose.tick");
    env.pump();
    let sent = env.sent(&env.me);
    assert_eq!(sent.len(), 1);
    let p = fini_mime::ParsedMessage::parse(&sent[0]);
    assert!(p.text_bodies[0].text.replace("\r\n", "\n").starts_with(MARKED));
    let html = p.html_bodies[0].replace("\r\n", "\n");
    assert!(seen(&html).starts_with(MARKED) && !html.contains("<img"), "{html}");
}

#[test]
fn cmp_50_a_saved_draft_from_a_link_shows_no_picture_when_opened_again() {
    let env = env();
    let mut w = env.window();
    let (mut cw, _) = linked(&env, &mut w, &format!("mailto:a@x.com?body={}", as_url(MARKED)));
    cw.compose.as_mut().unwrap().draft.body = fini_app::state::text::TextBuffer::new(&format!("Hello\n\n{MARKED}"));
    env.settle(&mut cw);
    let raw = env.drafts(&env.me).pop().expect("saved").1;
    let html = fini_mime::ParsedMessage::parse(&raw).html_bodies.remove(0);
    assert!(text_part(&raw).contains("<img src=") && !html.contains("<img"));
    assert!(compose::markdown::adds_picture(&text_part(&raw), &html), "the text alone would show one");
    let l = Later::new(&String::from_utf8(raw).unwrap(), false);
    let mut cw = l.open();
    let c = l.composer(&cw);
    assert_eq!(c.body, format!("Hello\n\n{MARKED}"));
    assert!(!compose::mime::html_part(&c).contains("<img"));
    // It holds nothing Fini cannot write, so an edit asks nothing.
    l.env.type_body(&mut cw, "Hey. ");
    l.settle(&mut cw);
    assert!(!l.composer(&cw).asks());
    assert_eq!(l.writes(), 1);
    let html = html_part(&l.gmail()).unwrap().replace("\r\n", "\n");
    assert!(seen(&html).starts_with(&format!("Hey. Hello\n\n{MARKED}")) && !html.contains("<img"), "{html}");
}

/// A picture the user put in by hand is in the draft's HTML, and stays.
#[test]
fn cmp_50_a_picture_put_in_by_hand_stays_when_the_draft_is_opened_again() {
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_body(&mut cw, "![p](https://t.example/p.png)");
    env.settle(&mut cw);
    let l = Later::new(&String::from_utf8(env.drafts(&env.me).remove(0).1).unwrap(), false);
    let mut cw = l.open();
    l.env.type_body(&mut cw, "Hey. ");
    l.settle(&mut cw);
    assert!(html_part(&l.gmail()).unwrap().contains("<img src=\"https://t.example/p.png\""));
}

/// "Edit anyway" on a draft with colour: the pictures and bold text Gmail
/// has in it stay, and text that only looks like a picture stays text.
#[test]
fn cmp_55_edit_anyway_shows_the_pictures_of_the_draft_and_no_other() {
    let own = "<b>Hi</b> <font color=\"#cc0000\">there</font> <img src=\"https://t.example/own.png\" alt=\"a &amp; b\" width=\"200\">";
    for (html, kept) in [
        (format!("<div dir=\"ltr\">{own}</div>"), true),
        (format!("<div dir=\"ltr\">{own} ![p](https://t.example/p.png)</div>"), false),
        (format!("<div dir=\"ltr\">{own} &lt;img src=https://t.example/q.png&gt;</div>"), false),
        (format!("<div dir=\"ltr\">{own} &lt;img src=\"https://t.example/own.png\" alt=\"\" srcset=\"https://t.example/r.png\" /&gt;</div>"), false),
    ] {
        let l = Later::new(&html_draft(&html), false);
        let mut cw = l.open();
        l.env.type_body(&mut cw, "Hey. ");
        assert!(l.composer(&cw).asks(), "{html}");
        cw.run("fini.compose.formatting.edit");
        l.env.type_body(&mut cw, "You. ");
        l.settle(&mut cw);
        assert_eq!(l.writes(), 2, "{html}");
        let saved = html_part(&l.gmail()).unwrap();
        let pictures = fini_render::form::Form::read(&saved, false).pictures();
        if kept {
            assert_eq!(pictures, ["https://t.example/own.png"], "{saved}");
            assert!(saved.contains("<strong>Hi</strong>"), "{saved}");
        } else {
            assert!(pictures.is_empty(), "{saved}");
            assert!(seen(&saved).contains("t.example"), "its text is there: {saved}");
        }
    }
}

#[test]
fn cmp_51_spelling_underlines_and_replaces_skipping_urls() {
    use fini_app::platform::spelling::WordList;
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_body(&mut cw, "I recieve mail at https://x.example/recieve and `recieve`");
    let body = cw.compose.as_ref().unwrap().draft.body.text.clone();
    let start = std::time::Instant::now();
    let marks = compose::spell::check(&WordList::default(), &body, true);
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!(marks.len(), 1, "the URL and code span are not underlined");
    assert_eq!(&body[marks[0].range.clone()], "recieve");
    assert_eq!(marks[0].suggestions, vec!["receive"]);
    let arg = format!("{}:{}:receive", marks[0].range.start, marks[0].range.end);
    cw.run_arg("fini.compose.spelling", Some(&arg));
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "I receive mail at https://x.example/recieve and `recieve`");
    assert!(compose::spell::check(&WordList::default(), "write to recieve@x.example", true).is_empty(), "addresses skipped");
}

#[test]
fn win_12_card_composer_closes_on_esc() {
    let env = env();
    let mut w = env.window();
    w.full_screen = true;
    w.run("fini.compose");
    assert_eq!(w.compose.as_ref().unwrap().placement, Placement::Card);
    env.type_body(&mut w, "card text");
    w.run("fini.compose.close"); // Esc
    assert!(w.compose.is_none(), "Esc closes the card");
    env.pump();
    assert_eq!(env.drafts(&env.me).len(), 1, "closing saved the draft");
}

/// The app's executor path: provider calls run as `Send` futures on a tokio
/// multi-thread runtime (as `integration::spawn` does) and their results
/// are applied back on the UI thread.
#[test]
fn cmp_09_drafts_save_through_spawned_executor() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t3");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Via the executor");
    loop {
        let futs = compose::job_futures(&env.eng);
        if futs.is_empty() {
            break;
        }
        for f in futs {
            let done = env.rt.block_on(env.rt.spawn(f)).unwrap();
            if let Some(d) = done {
                env.eng.borrow_mut().apply(d);
            }
        }
    }
    let d = env.drafts(&env.me);
    assert_eq!(d.len(), 1);
    assert!(text_part(&d[0].1).starts_with("Via the executor"));
}

/// ⌘B / ⌘I / ⌘⇧K wrap what the user selected in the body with shift+arrows,
/// driven only by key events (REQ-CMP-19).
#[test]
fn cmp_19_shift_arrow_selection_then_bold_italic_link_by_keys() {
    use fini_app::keymap::Stroke;
    let env = env();
    let mut w = env.window();
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_body(&mut cw, "make it bold");
    let key = |cw: &mut WindowModel, k: &str| assert!(cw.key(Stroke::parse(k).unwrap(), std::time::Instant::now()), "{k} consumed");
    for _ in 0..4 {
        key(&mut cw, "shift-left");
    }
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.selection(), Some(8..12), "\"bold\" selected");
    key(&mut cw, "cmd-b");
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "make it **bold**");
    // A plain arrow collapses; shift+arrows select "make"; ⌘I wraps it.
    for _ in 0..16 {
        key(&mut cw, "left");
    }
    for _ in 0..4 {
        key(&mut cw, "shift-right");
    }
    key(&mut cw, "cmd-i");
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "*make* it **bold**");
    // Insert Link (⌘⇧K; ⌘K is the palette) wraps the selection as a link.
    // The cursor is after "*make*"; three rights reach the end of "it".
    for _ in 0..3 {
        key(&mut cw, "right");
    }
    key(&mut cw, "shift-left");
    key(&mut cw, "shift-left");
    key(&mut cw, "cmd-shift-k");
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "*make* [it]() **bold**");
}

// ------------------------------------------ a draft that is gone (REQ-CMP-54)

const GONE: &str = "Not sent: its draft is no longer in Gmail. It may have been sent from another device";

/// A message to Kate whose draft Gmail holds: its compose window and draft.
fn with_draft(env: &Env, w: &mut WindowModel, body: &str) -> (WindowModel, String) {
    w.run("fini.compose");
    let mut cw = env.compose_window(w);
    env.type_field(&mut cw, "kate@client.example");
    env.type_body(&mut cw, body);
    env.settle(&mut cw);
    let draft = env.drafts(&env.me).pop().expect("saved").0;
    (cw, draft)
}

/// The draft is sent or deleted on the phone: either way Gmail has it no more.
fn gone_elsewhere(env: &Env, draft: &str) {
    env.rt.block_on(env.me.provider.delete_draft(draft)).unwrap();
}

/// Not sent, and waiting for an answer however long it takes.
fn assert_asks(env: &Env) {
    for wait in [0, 60_001, 3_600_000] {
        env.advance(wait);
        tick(env);
        assert!(env.sent(&env.me).is_empty(), "nothing is sent unasked");
        assert_eq!(env.eng.borrow().outbox()[0].1, GONE);
        assert!(env.eng.borrow().sends[0].asks_about_draft());
        assert!(env.store.load_all()[0].asks_about_draft(), "kept in the store");
    }
}

#[test]
fn cmp_54_a_message_whose_draft_is_gone_asks_first() {
    for when in ["before Send", "during the hold", "in the Outbox"] {
        let env = env();
        let mut w = env.window();
        let (mut cw, draft) = with_draft(&env, &mut w, "Hello");
        if when == "before Send" {
            gone_elsewhere(&env, &draft);
        }
        cw.run("fini.send");
        if when == "during the hold" {
            env.advance(5_000);
            tick(&env);
            gone_elsewhere(&env, &draft);
        }
        if when == "in the Outbox" {
            set_network(&env, "me", false);
            env.advance(10_001);
            tick(&env);
            assert_eq!(env.eng.borrow().outbox()[0].1, UNREACHED);
            gone_elsewhere(&env, &draft);
            set_network(&env, "me", true);
            env.advance(60_001);
        }
        env.advance(10_001);
        tick(&env);
        assert_asks(&env);
        // Asked again after a relaunch, and still nothing goes.
        let (shared, eng) = relaunch(&env, 86_400_000);
        assert!(env.sent(&env.me).is_empty(), "{when}");
        assert_eq!(eng.borrow().outbox()[0].1, GONE, "{when}");
        // Send anyway: one copy, no draft left, however often time passes.
        let key = eng.borrow().sends[0].key.clone();
        WindowModel::new(shared.clone(), WindowKind::Viewer).run_arg("fini.outbox.send_now", Some(&key));
        for _ in 0..3 {
            env.rt.block_on(compose::pump(&eng));
            eng.borrow_mut().advance(3_600_000);
            compose::tick_engine(&shared, &eng);
        }
        assert_eq!(env.sent(&env.me).len(), 1, "{when}");
        assert!(eng.borrow().sends.is_empty() && env.store.load_all().is_empty(), "{when}");
        assert!(env.drafts(&env.me).is_empty(), "{when}");
    }
}

#[test]
fn cmp_54_send_anyway_with_a_lost_reply_still_sends_one() {
    let env = env();
    let mut w = env.window();
    let (mut cw, draft) = with_draft(&env, &mut w, "Hello");
    gone_elsewhere(&env, &draft);
    send_and_release(&env, &mut cw);
    assert_asks(&env);
    *env.me.send.drop_reply.lock().unwrap() = true;
    let key = env.eng.borrow().sends[0].key.clone();
    w.run_arg("fini.outbox.send_now", Some(&key));
    env.pump();
    *env.me.send.drop_reply.lock().unwrap() = false;
    assert_eq!(env.eng.borrow().outbox()[0].1, UNSURE);
    file_in_sent(&env.me, |s| s);
    env.advance(60_001);
    tick(&env);
    assert_eq!(env.sent(&env.me).len(), 1);
    assert!(env.eng.borrow().sends.is_empty(), "found in Sent, and not asked again");
}

/// Only a clear "no such draft" asks. Everything else waits and tries again.
#[test]
fn cmp_54_when_gmail_cannot_say_the_send_waits() {
    for status in [401, 403, 429, 500, 0] {
        let env = env();
        let mut w = env.window();
        let (mut cw, _) = with_draft(&env, &mut w, "Hello");
        if status == 0 {
            env.me.gmail.hang_up(Some("GET"), "/drafts/", 100);
        } else {
            env.me.gmail.script(Some("GET"), "/drafts/", status, "{}", Some(0), 100);
        }
        send_and_release(&env, &mut cw);
        assert!(env.sent(&env.me).is_empty(), "{status}: not known, not sent");
        assert!(matches!(env.eng.borrow().sends[0].state, SendState::Queued { .. }), "{status}: {:?}", env.eng.borrow().sends[0].state);
        env.me.gmail.with(|s| s.clear_scripts());
        env.advance(15 * 60_000);
        tick(&env);
        assert_eq!(env.sent(&env.me).len(), 1, "{status}: sent by itself");
        assert!(env.eng.borrow().sends.is_empty() && env.drafts(&env.me).is_empty(), "{status}");
    }
}

/// The message went out and its draft with it, but Fini did not hear so, or
/// ended before it could note it: Sent answers first, nobody is asked.
#[test]
fn cmp_54_finis_own_send_is_never_asked_about() {
    for ended in [false, true] {
        let env = env();
        let mut w = env.window();
        let (mut cw, draft) = with_draft(&env, &mut w, "Hello");
        *env.me.send.drop_reply.lock().unwrap() = true;
        send_and_release(&env, &mut cw);
        *env.me.send.drop_reply.lock().unwrap() = false;
        assert_eq!(env.sent(&env.me).len(), 1);
        file_in_sent(&env.me, |s| s);
        gone_elsewhere(&env, &draft);
        let eng = if ended {
            env.store.0.borrow_mut()[0].state = SendState::Sending;
            // When the try ended is not known, so the wait starts at the launch.
            let (shared, eng) = relaunch(&env, 60_001);
            eng.borrow_mut().advance(60_000);
            compose::tick_engine(&shared, &eng);
            env.rt.block_on(compose::pump(&eng));
            eng
        } else {
            env.advance(60_001);
            tick(&env);
            env.eng.clone()
        };
        assert_eq!(env.sent(&env.me).len(), 1, "ended {ended}");
        assert!(eng.borrow().sends.is_empty(), "ended {ended}: {:?}", eng.borrow().outbox());
    }
}

/// Send is pressed while an autosave is on its way. The draft stays: the send
/// is checked against it, and Undo Send goes on in it.
#[test]
fn cmp_54_a_save_that_ends_during_the_hold_leaves_the_draft() {
    for undo in [false, true] {
        let env = env();
        let mut w = env.window();
        let (mut cw, draft) = with_draft(&env, &mut w, "Hello");
        env.type_body(&mut cw, " again");
        let id = env.active(&cw);
        env.eng.borrow_mut().save_now(id);
        let saves = compose::engine::job_futures(&env.eng);
        assert_eq!(saves.len(), 1, "the save is on its way");
        cw.run("fini.send");
        for f in saves {
            let done = env.rt.block_on(f).unwrap();
            env.eng.borrow_mut().apply(done);
        }
        env.pump();
        assert_eq!(env.drafts(&env.me)[0].0, draft, "still in Gmail");
        if undo {
            w.run("fini.undo");
            assert_eq!(env.eng.borrow().composers.len(), 1);
            let mut cw = if w.compose.is_some() { w } else { env.compose_window(&mut w) };
            env.settle(&mut cw);
            assert_eq!(env.drafts(&env.me).len(), 1);
            send_and_release(&env, &mut cw);
        } else {
            env.advance(10_001);
            tick(&env);
        }
        assert_eq!(env.sent(&env.me).len(), 1, "undo {undo}: {:?}", env.eng.borrow().outbox());
        assert!(text_part(&env.sent(&env.me)[0]).starts_with("Hello again"));
        assert!(env.eng.borrow().sends.is_empty() && env.drafts(&env.me).is_empty(), "undo {undo}");
    }
}

/// Typing after the draft went makes a new draft. Send asks all the same, and
/// Edit answers: from there on it is a new message, with all it had.
#[test]
fn cmp_54_text_saved_in_a_new_draft_still_asks_and_edit_answers() {
    let env = env();
    let mut w = env.window();
    let (mut cw, draft) = with_draft(&env, &mut w, "Hello");
    let id = env.active(&cw);
    env.eng.borrow_mut().attach(id, Attachment { name: "plan.pdf".into(), mime: "application/pdf".into(), bytes: b"%PDF".to_vec(), inline_cid: None });
    env.settle(&mut cw);
    gone_elsewhere(&env, &draft);
    env.type_body(&mut cw, " there");
    env.settle(&mut cw);
    env.settle(&mut cw);
    let new = env.drafts(&env.me);
    assert_eq!(new.len(), 1, "the text is kept in Gmail");
    assert_ne!(new[0].0, draft);
    send_and_release(&env, &mut cw);
    assert_asks(&env);
    let key = env.eng.borrow().sends[0].key.clone();
    w.run_arg("fini.outbox.edit", Some(&key));
    env.pump();
    assert!(env.eng.borrow().sends.is_empty());
    let mut cw = env.compose_window(&mut w);
    env.type_body(&mut cw, " Kate");
    env.settle(&mut cw);
    send_and_release(&env, &mut cw);
    let sent = env.sent(&env.me);
    assert_eq!(sent.len(), 1, "{:?}", env.eng.borrow().outbox());
    assert!(String::from_utf8_lossy(&sent[0]).contains("plan.pdf"), "with its attachment");
    assert!(env.eng.borrow().sends.is_empty());
    assert!(env.drafts(&env.me).is_empty(), "no draft is left: {:?}", env.drafts(&env.me).len());
}

/// The check asks once, at the real send, and only about a draft Gmail had.
#[test]
fn cmp_54_the_check_is_one_request_and_none_without_a_draft() {
    let env = env();
    let mut w = env.window();
    let (mut cw, _) = with_draft(&env, &mut w, "Hello");
    // Its saves looked too (REQ-CMP-10).
    let saves = env.me.gmail.count_prefix("GET", "/drafts/");
    let looks = || env.me.gmail.count_prefix("GET", "/drafts/") - saves;
    cw.run("fini.send");
    env.advance(9_000);
    tick(&env);
    assert_eq!(looks(), 0, "not while it can be undone");
    env.advance(1_001);
    tick(&env);
    assert_eq!((looks(), env.sent(&env.me).len()), (2, 1), "one before the send, one before its draft is deleted");
    // Sent before its first save.
    w.run("fini.compose");
    let mut cw = env.compose_window(&mut w);
    env.type_field(&mut cw, "kate@client.example");
    env.eng.borrow_mut().jobs.clear();
    cw.run("fini.send");
    assert_eq!(env.eng.borrow().sends[0].draft, None);
    env.advance(10_001);
    tick(&env);
    assert_eq!((looks(), env.sent(&env.me).len()), (2, 2));
}

/// The Outbox file of an older Fini loads, and an older Fini reads this one's:
/// it shows the message as overdue, which it does not send by itself.
#[test]
fn cmp_54_the_outbox_file_reads_both_ways() {
    let env = env();
    let mut w = env.window();
    let (mut cw, draft) = with_draft(&env, &mut w, "Hello");
    gone_elsewhere(&env, &draft);
    send_and_release(&env, &mut cw);
    let mut v = serde_json::to_value(&env.store.load_all()[0]).unwrap();
    assert_eq!(v["state"], "Overdue");
    let o = v.as_object_mut().unwrap();
    assert!(o.remove("draft_gone").is_some() && o.remove("send_anyway").is_some());
    let old: fini_app::compose::store::StoredSend = serde_json::from_value(v).unwrap();
    assert!(!old.draft_gone && !old.send_anyway);
}

/// Send Now and Quit: a message that turns out to have no draft keeps Fini
/// open to ask, whichever of two is answered first. The other goes out.
#[test]
fn cmp_54_send_now_and_quit_stays_open_to_ask() {
    for (other, gone_first) in [(false, true), (true, true), (true, false)] {
        let env = env();
        let mut w = env.window();
        let (mut cw, draft) = with_draft(&env, &mut w, "Gone one");
        cw.run("fini.send");
        if other {
            send_titled(&env, &mut w, "Other", "Goes out");
        }
        env.pump();
        gone_elsewhere(&env, &draft);
        w.run("app.quit");
        w.run("fini.quit.send_now");
        // The answers come one at a time, with a tick after each.
        let mut jobs = compose::engine::job_futures(&env.eng);
        if !gone_first {
            jobs.reverse();
        }
        assert_eq!(jobs.len(), 1 + usize::from(other));
        for f in jobs {
            let done = env.rt.block_on(f).unwrap();
            env.eng.borrow_mut().apply(done);
            w.run("fini.compose.tick");
        }
        env.pump();
        w.run("fini.compose.tick");
        let case = format!("other {other}, gone first {gone_first}");
        assert!(!w.requests.contains(&Request::Quit), "{case}: Fini stays open");
        assert_eq!(env.eng.borrow().quit, None, "{case}");
        assert_eq!(env.sent(&env.me).len(), usize::from(other), "{case}");
        assert_eq!(env.eng.borrow().outbox().len(), 1, "{case}");
        assert_eq!(env.eng.borrow().outbox()[0].1, GONE, "{case}");
        // It was asked: Quit now ends Fini, and the next start asks again.
        assert!(env.eng.borrow().held_keys().is_empty());
        w.run("app.quit");
        assert!(w.requests.contains(&Request::Quit), "{case}: {:?}", w.requests);
        let (_shared, eng) = relaunch(&env, 60_000);
        assert_eq!(eng.borrow().outbox()[0].1, GONE, "{case}");
        assert_eq!(env.sent(&env.me).len(), usize::from(other), "{case}");
    }
}

// ------------------------------------------- continue a draft (REQ-CMP-47)

/// A draft in Gmail, and in the mirror after a relaunch: a conversation of
/// its own, or one more message of `t1`.
struct Later {
    env: Env,
    shared: SharedRef,
    eng: EngineRef,
    draft: String,
    raw: Vec<u8>,
}

impl Later {
    fn new(raw: &str, reply: bool) -> Later {
        let env = env();
        let thread = if reply { "t1" } else { "t3" };
        let raw = raw.replace("\r\n", "\n").replace('\n', "\r\n").into_bytes();
        // Gmail knows the conversation the draft is in.
        env.me.gmail.with(|s| {
            s.insert_message(fini_sync::test_support::MockMessage {
                id: format!("{thread}-m1"),
                thread_id: thread.into(),
                labels: ["INBOX".to_string()].into_iter().collect(),
                raw: b"Subject: Plan\r\n\r\nHi\r\n".to_vec(),
                internal_date: T0,
                snippet: String::new(),
            })
        });
        let d = env.rt.block_on(env.me.provider.create_draft(&DraftContent { rfc822: raw.clone(), thread_id: Some(thread.into()) })).unwrap();
        let (shared, eng) = relaunch(&env, 0);
        eng.borrow_mut().sync_accounts(&shared.borrow().mailbox.accounts);
        {
            let mut s = shared.borrow_mut();
            let mut m = s.mailbox.messages[&MessageId::new(format!("{thread}-m1"))].clone();
            m.id = MessageId::new(d.provider_message_id.clone());
            m.labels = [Label::Draft].into_iter().collect();
            let t = s.mailbox.threads.iter_mut().find(|t| t.id.as_str() == thread).unwrap();
            if reply {
                t.messages.push(m.id.clone());
            } else {
                t.messages = vec![m.id.clone()];
            }
            s.mailbox.messages.insert(m.id.clone(), m);
            s.mailbox.touch();
        }
        env.me.gmail.clear_requests();
        Later { env, shared, eng, draft: d.provider_draft_id, raw }
    }

    fn drafts_view(&self) -> WindowModel {
        let mut w = WindowModel::new(self.shared.clone(), WindowKind::Viewer);
        (w.width, w.height) = (1300.0, 800.0);
        w.go(View::Drafts);
        w.cursor = 0;
        w
    }

    fn pump(&self) {
        self.env.rt.block_on(compose::pump(&self.eng));
    }

    /// Enter on the draft, and its compose window (or the inline composer).
    fn open(&self) -> WindowModel {
        let mut w = self.drafts_view();
        w.run("fini.open");
        self.pump();
        w.run("fini.compose.tick");
        if w.compose.is_some() {
            return w;
        }
        self.window(&mut w).unwrap_or_else(|| panic!("not opened: {}", self.notices()))
    }

    fn window(&self, w: &mut WindowModel) -> Option<WindowModel> {
        let d = w.requests.iter().find_map(|r| if let Request::OpenCompose(d) = r { Some(d.clone()) } else { None })?;
        w.requests.clear();
        let mut cw = WindowModel::compose_window(self.shared.clone(), *d);
        cw.run("fini.compose.tick");
        Some(cw)
    }

    fn composer(&self, w: &WindowModel) -> compose::composer::Composer {
        let e = self.eng.borrow();
        e.get(e.hosts[&w.compose.as_ref().unwrap().draft.id]).unwrap().clone()
    }

    fn settle(&self, w: &mut WindowModel) {
        w.run("fini.compose.tick");
        self.eng.borrow_mut().advance(compose::engine::AUTOSAVE_MS + 1);
        w.run("fini.compose.tick");
        self.pump();
    }

    fn gmail(&self) -> Vec<u8> {
        let mut d = self.env.drafts(&self.env.me);
        assert_eq!(d.len(), 1, "one draft in Gmail");
        d.remove(0).1
    }

    fn writes(&self) -> usize {
        ["POST", "PUT", "DELETE"].iter().map(|m| self.env.me.gmail.count_prefix(m, "drafts")).sum()
    }

    fn notices(&self) -> String {
        self.shared.borrow().mailbox.notices.join("\n")
    }
}

/// As Gmail writes a draft: a reply with a quote, a picture in the quote and
/// one in the text, a file, Cc and Bcc.
const FULL: &str = "From: Pat Example <pat@example.com>
To: Kate Client <kate@client.example>
Cc: Sam <sam@client.example>
Bcc: Lee <lee@client.example>
Subject: Re: Invoice 42
In-Reply-To: <orig-42@client.example>
References: <earlier-1@client.example> <orig-42@client.example>
MIME-Version: 1.0
Content-Type: multipart/mixed; boundary=\"mix\"

--mix
Content-Type: multipart/related; boundary=\"rel\"

--rel
Content-Type: multipart/alternative; boundary=\"alt\"

--alt
Content-Type: text/plain; charset=utf-8

Hi *Kate*,

[image: chart]
On Mon, Dec 8, 2026 at 9:00 AM Kate Client <kate@client.example> wrote:

> Please find *invoice 42*.
>

--alt
Content-Type: text/html; charset=utf-8

<div dir=\"ltr\">Hi <b>Kate</b>,<div><br></div><div><img src=\"cid:chart@pat\" alt=\"chart\"></div></div><br><div class=\"gmail_quote gmail_quote_container\"><div dir=\"ltr\" class=\"gmail_attr\">On Mon, Dec 8, 2026 at 9:00 AM Kate Client &lt;<a href=\"mailto:kate@client.example\">kate@client.example</a>&gt; wrote:<br></div><blockquote class=\"gmail_quote\" style=\"margin:0px 0px 0px 0.8ex\"><p style=\"color:teal\">Please find <b>invoice 42</b>.</p><img src=\"cid:logo@client\"></blockquote></div>

--alt--
--rel
Content-Type: image/png; name=\"chart.png\"
Content-ID: <chart@pat>
Content-Disposition: inline; filename=\"chart.png\"
Content-Transfer-Encoding: base64

iVBORw0KGgoB
--rel
Content-Type: image/png; name=\"logo.png\"
Content-ID: <logo@client>
Content-Disposition: inline; filename=\"logo.png\"
Content-Transfer-Encoding: base64

iVBORw0KGgo=
--rel--
--mix
Content-Type: application/pdf; name=\"terms.pdf\"
Content-ID: <f_1>
Content-Disposition: attachment; filename=\"terms.pdf\"
Content-Transfer-Encoding: base64

JVBERi0A/w==
--mix--
";

fn html_draft(html: &str) -> String {
    format!("From: pat@example.com\nTo: kate@client.example\nSubject: Plan\nMIME-Version: 1.0\nContent-Type: multipart/alternative; boundary=\"a\"\n\n--a\nContent-Type: text/plain; charset=utf-8\n\nHello\n--a\nContent-Type: text/html; charset=utf-8\n\n{html}\n--a--\n")
}

const RED: &str = "<div dir=\"ltr\">Hello <font color=\"#cc0000\">there</font></div>";

fn quote_html(raw: &[u8]) -> String {
    let h = html_part(raw).unwrap();
    h[h.find("<div class=\"gmail_quote").expect("a quote")..].trim_end().to_string()
}

#[test]
fn cmp_47_a_draft_opens_complete_after_a_relaunch() {
    let l = Later::new(FULL, true);
    let mut w = l.open();
    assert_eq!(w.compose.as_ref().unwrap().placement, Placement::Inline, "in its conversation");
    let c = l.composer(&w);
    use compose::addr::addresses;
    assert_eq!(addresses(&c.to), addresses("Kate Client <kate@client.example>"));
    assert_eq!(addresses(&c.cc), addresses("Sam <sam@client.example>"));
    assert_eq!(addresses(&c.bcc), addresses("Lee <lee@client.example>"));
    assert!(c.show_cc && c.show_bcc);
    assert_eq!(c.body, "Hi **Kate**,\n\n![chart](cid:chart@pat)");
    assert!(c.formatted.is_none(), "nothing in it is lost");
    let files: Vec<_> = c.attachments.iter().map(|a| (a.name.as_str(), a.mime.as_str(), a.bytes.as_slice(), a.inline_cid.as_deref())).collect();
    assert_eq!(files, [("chart.png", "image/png", &b"\x89PNG\r\n\x1a\n\x01"[..], Some("chart@pat")), ("terms.pdf", "application/pdf", b"%PDF-\x00\xff", None)]);
    assert_eq!(w.compose.as_ref().unwrap().draft.attachments, ["terms.pdf"]);
    // Looking, leaving and closing write nothing.
    l.settle(&mut w);
    w.focus = Pane::Reader;
    l.settle(&mut w);
    w.focus = Pane::Compose;
    w.run("window.close");
    l.pump();
    assert_eq!(l.writes(), 0, "opening alone writes nothing");
    assert_eq!(l.gmail(), l.raw);
}

#[test]
fn cmp_47_an_edit_keeps_the_rest_of_the_draft() {
    let l = Later::new(FULL, true);
    let mut w = l.open();
    l.env.type_body(&mut w, "Dear all. ");
    l.settle(&mut w);
    assert_eq!(l.env.me.gmail.count_prefix("PUT", "drafts"), 1, "the same draft is updated");
    let raw = l.gmail();
    assert!(html_part(&raw).unwrap().contains("Dear all. Hi <strong>Kate</strong>"), "{:?}", html_part(&raw));
    assert_eq!(quote_html(&raw), quote_html(&l.raw), "the quote is as it was");
    assert!(text_part(&raw).replace("\r\n", "\n").contains("Kate Client <kate@client.example> wrote:\n\n> Please find *invoice 42*."), "{}", text_part(&raw));
    for name in ["To", "Cc", "Bcc", "Subject", "In-Reply-To"] {
        let v = |r: &[u8]| header(r, name).map(|v| v.replace('"', "").trim().to_string());
        assert_eq!(v(&raw), v(&l.raw), "{name}");
    }
    let parts = |r: &[u8]| {
        let mut v: Vec<_> = fini_mime::message::attachment_parts(r).into_iter().map(|a| (a.mime_type, a.bytes)).collect();
        v.sort();
        v
    };
    assert_eq!(parts(&raw), parts(&l.raw), "every file, byte for byte");
}

/// Fini's own draft, signature and quote included, is the same after it was
/// opened again and edited there and back.
#[test]
fn cmp_47_a_draft_of_finis_own_opens_as_it_was_typed() {
    let env = env();
    env.original("t1", HTML_ORIGINAL);
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    let body = "Dear Kate,\n\n- *one*\n- two `x`\n\n5 * 3 and a_b_c\nnext line";
    env.type_body(&mut w, body);
    env.settle(&mut w);
    let (_, raw) = env.drafts(&env.me).remove(0);
    let l = Later::new(&String::from_utf8(raw).unwrap(), true);
    let mut w = l.open();
    let c = l.composer(&w);
    assert_eq!(c.body, body);
    assert_eq!(c.sig, SigState::Block);
    assert!(c.formatted.is_none());
    assert_eq!(c.attachments.len(), 0, "the quote's picture is not a file: {:?}", c.attachments.iter().map(|a| &a.name).collect::<Vec<_>>());
    l.env.type_body(&mut w, "x");
    w.compose.as_mut().unwrap().draft.body.backspace();
    l.settle(&mut w);
    assert!(l.writes() > 0);
    assert_eq!(html_part(&l.gmail()), html_part(&l.raw));
    assert_eq!(text_part(&l.gmail()), text_part(&l.raw));
}

#[test]
fn cmp_47_a_draft_is_fetched_every_time_it_is_opened() {
    let l = Later::new(&html_draft("<div dir=\"ltr\">Hello</div>"), false);
    let mut cw = l.open();
    assert_eq!(l.composer(&cw).body, "Hello");
    cw.run("window.close");
    // Edited on the phone since; the mirror still names the old message.
    let phone = html_draft("<div dir=\"ltr\">From the phone</div>");
    l.env.rt.block_on(l.env.me.provider.update_draft(&l.draft, &DraftContent { rfc822: phone.into_bytes(), thread_id: Some("t3".into()) })).unwrap();
    let cw = l.open();
    assert_eq!(l.composer(&cw).body, "From the phone");
    assert_eq!(l.eng.borrow().composers.len(), 1, "not the one from before beside it");
}

#[test]
fn cmp_47_a_draft_that_cannot_be_fetched_is_not_opened() {
    let gone = "no longer in Gmail";
    let away = "Gmail could not be reached";
    for (case, says) in [("deleted", gone), ("offline", away), ("no answer", away), ("refused", "not opened")] {
        let l = Later::new(&html_draft("<div dir=\"ltr\">Hello</div>"), false);
        // Opened and closed once: its text is still in memory.
        l.open().run("window.close");
        match case {
            "deleted" => gone_elsewhere(&l.env, &l.draft),
            "offline" => l.eng.borrow_mut().set_online(false),
            "no answer" => {}
            _ => l.env.me.gmail.script(Some("GET"), "drafts", 403, "{}", None, 100),
        }
        if case == "no answer" {
            let mut w = l.drafts_view();
            w.run("fini.open");
            l.eng.borrow_mut().jobs.clear();
            l.eng.borrow_mut().advance(180_001);
            w.run("fini.compose.tick");
            assert!(l.window(&mut w).is_none());
            assert!(!l.eng.borrow().busy(), "nothing waits any more");
        } else {
            let mut w = l.drafts_view();
            w.run("fini.open");
            l.pump();
            w.run("fini.compose.tick");
            assert!(w.compose.is_none() && l.window(&mut w).is_none(), "{case}: not opened");
        }
        assert!(l.notices().contains(says), "{case}: {}", l.notices());
    }
}

#[test]
fn cmp_47_a_draft_is_opened_once() {
    let l = Later::new(&html_draft("<div dir=\"ltr\">Hello</div>"), false);
    let mut w = l.drafts_view();
    w.run("fini.open");
    w.run("fini.open");
    l.pump();
    w.run("fini.compose.tick");
    let windows = w.requests.iter().filter(|r| matches!(r, Request::OpenCompose(_))).count();
    assert_eq!((windows, l.eng.borrow().composers.len()), (1, 1), "a second Enter while it loads");
    l.window(&mut w).unwrap();
    l.env.me.gmail.clear_requests();
    w.run("fini.open");
    assert_eq!(l.eng.borrow().focus_requests.len(), 1, "open already: brought forward");
    l.pump();
    assert_eq!(l.env.me.gmail.requests().len(), 0);
}

/// The Mac slept between the answer and the next tick.
#[test]
fn cmp_47_a_draft_dropped_while_it_waited_can_be_opened_again() {
    let l = Later::new(&html_draft("<div dir=\"ltr\">Hello</div>"), false);
    let mut w = l.drafts_view();
    w.run("fini.open");
    l.pump();
    l.eng.borrow_mut().advance(3_600_000);
    w.run("fini.compose.tick");
    assert!(l.window(&mut w).is_none() && !l.eng.borrow().busy());
    w.run("fini.open");
    l.pump();
    w.run("fini.compose.tick");
    assert!(l.window(&mut w).is_some());
}

#[test]
fn cmp_47_a_draft_does_not_take_the_place_of_what_is_being_written() {
    let l = Later::new(FULL, true);
    let mut w = l.drafts_view();
    w.run("fini.open");
    w.go(View::Inbox);
    w.cursor = w.list().iter().position(|r| r.thread.as_str() == "t3").unwrap();
    w.run("fini.reply");
    l.env.type_body(&mut w, "Writing");
    l.pump();
    w.run("fini.compose.tick");
    assert_eq!(w.compose.as_ref().unwrap().draft.body.text, "Writing");
    let cw = l.window(&mut w).expect("in a window of its own");
    assert!(l.composer(&cw).body.starts_with("Hi **Kate**"));
}

#[test]
fn cmp_47_a_draft_being_sent_is_not_opened_beside_it() {
    let l = Later::new(&html_draft("<div dir=\"ltr\">Hello</div>"), false);
    let mut cw = l.open();
    let mut w = l.drafts_view();
    cw.run("fini.send");
    assert_eq!(l.eng.borrow().sends.len(), 1);
    w.run("fini.open");
    l.pump();
    w.run("fini.compose.tick");
    assert!(l.window(&mut w).is_none());
    assert!(l.notices().contains("in the Outbox"), "{}", l.notices());
}

// --------------------------------------- formatting to lose (REQ-CMP-55)

#[test]
fn cmp_55_an_edit_that_loses_formatting_asks_before_anything_is_saved() {
    let l = Later::new(&html_draft(RED), false);
    let mut cw = l.open();
    assert!(!l.composer(&cw).asks(), "looking asks nothing");
    l.env.type_body(&mut cw, "Hey. ");
    l.settle(&mut cw);
    assert!(l.composer(&cw).asks());
    assert!(!l.eng.borrow().busy(), "it waits for the person, not for time");
    assert_eq!(l.composer(&cw).save_status(0), None, "the edit on screen is saved nowhere");
    // Neither leaving, saving, closing nor quitting loses it or saves it.
    cw.focus = Pane::Reader;
    for cmd in ["fini.compose.tick", "fini.compose.save", "window.close", "app.quit"] {
        cw.run(cmd);
        l.pump();
    }
    assert!(!cw.requests.iter().any(|r| matches!(r, Request::Close | Request::Quit)));
    assert_eq!(l.composer(&cw).body, "Hey. Hello there");
    assert_eq!((l.writes(), l.gmail()), (0, l.raw.clone()));
    cw.focus = Pane::Compose;
    // Cancel: as it was opened, and the next edit asks again.
    cw.run("fini.compose.formatting.cancel");
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "Hello there");
    l.settle(&mut cw);
    assert_eq!((l.writes(), l.gmail()), (0, l.raw.clone()));
    l.env.type_body(&mut cw, "Hey. ");
    assert!(l.composer(&cw).asks());
    // Edit anyway: saved, and never asked again.
    cw.run("fini.compose.formatting.edit");
    l.env.type_body(&mut cw, "You. ");
    l.settle(&mut cw);
    assert!(!l.composer(&cw).asks());
    assert!(text_part(&l.gmail()).contains("Hello there"));
    cw.run("window.close");
    assert!(cw.requests.iter().any(|r| matches!(r, Request::Close)));
}

#[test]
fn cmp_55_a_draft_with_nothing_to_lose_never_asks() {
    for html in [
        "<div dir=\"ltr\">Hello</div>",
        "<div dir=\"ltr\"><div>Hello <b>you</b> and <i>you</i></div><div><br></div><ul><li>one</li><li>two</li></ul><div><a href=\"https://x.example\">site</a></div></div>",
    ] {
        let l = Later::new(&html_draft(html), false);
        let mut cw = l.open();
        l.env.type_body(&mut cw, "Hey. ");
        assert!(!l.composer(&cw).asks(), "{html}");
        l.settle(&mut cw);
        assert_eq!(l.writes(), 1, "{html}");
    }
}

/// Text that Markdown reads as a list or as italics would change, so it asks
/// too, although nothing in the draft is formatted (D194).
#[test]
fn cmp_55_text_that_markdown_would_change_asks() {
    for html in ["<div dir=\"ltr\">- milk</div>", "<div dir=\"ltr\">a *note* here</div>"] {
        let l = Later::new(&html_draft(html), false);
        let mut cw = l.open();
        l.env.type_body(&mut cw, "Hey. ");
        assert!(l.composer(&cw).asks(), "{html}");
        l.settle(&mut cw);
        assert_eq!((l.writes(), l.gmail()), (0, l.raw.clone()), "{html}");
    }
}

#[test]
fn cmp_55_text_alone_stays_text_alone() {
    let raw = "From: pat@example.com\nTo: kate@client.example\nSubject: Plan\nContent-Type: text/plain; charset=utf-8\n\nHello\n-- \nPat\n\n> old\n";
    let l = Later::new(raw, false);
    let mut cw = l.open();
    assert_eq!(l.composer(&cw).body, "Hello\n-- \nPat\n\n> old");
    l.env.type_body(&mut cw, "Hey. ");
    l.settle(&mut cw);
    assert_eq!(html_part(&l.gmail()), None);
    assert_eq!(text_part(&l.gmail()).replace("\r\n", "\n").trim_end(), "Hey. Hello\n-- \nPat\n\n> old");
}

#[test]
fn cmp_55_sending_a_draft_as_opened_asks_first() {
    let l = Later::new(&html_draft(RED), false);
    let mut cw = l.open();
    cw.run("fini.send");
    assert!(l.eng.borrow().sends.is_empty());
    assert!(cw.hint.as_deref().is_some_and(|h| h.contains("formatting")), "{:?}", cw.hint);
    cw.run("fini.send");
    assert_eq!(l.eng.borrow().sends.len(), 1, "the second press sends");
}

#[test]
fn cmp_55_undoing_a_discard_brings_the_formatting_back() {
    let l = Later::new(&html_draft(RED), false);
    let mut cw = l.open();
    cw.run("fini.compose.discard");
    l.pump();
    assert!(l.env.drafts(&l.env.me).is_empty());
    let mut w = l.drafts_view();
    w.run("fini.undo");
    l.pump();
    assert_eq!(l.gmail(), l.raw);
    // Cancel after it keeps the new draft, not the deleted one.
    let mut cw = l.window(&mut w).unwrap();
    assert!(l.composer(&cw).save_status(0).unwrap().starts_with("Draft saved"));
    l.env.type_body(&mut cw, "Hey. ");
    assert_eq!(l.composer(&cw).save_status(0), None, "the edit on screen is saved nowhere");
    cw.run("fini.compose.formatting.cancel");
    let now = l.env.drafts(&l.env.me).remove(0).0;
    assert_eq!(l.composer(&cw).draft_id, Some(now));
}

#[test]
fn cmp_55_another_account_waits_for_the_answer() {
    let l = Later::new(&html_draft(RED), false);
    let mut cw = l.open();
    cw.run_arg("fini.compose.from.choose", Some("pat@deverge.example"));
    l.pump();
    assert!(l.composer(&cw).asks());
    assert_eq!((l.writes(), l.gmail()), (0, l.raw.clone()), "not deleted there");
}

#[path = "elsewhere.rs"]
mod elsewhere;

// ---------------------------------------------------- a removed account (SEC-29)

fn draft(env: &Env, account: &str, body: &str) -> compose::composer::ComposerId {
    let mut e = env.eng.borrow_mut();
    let id = e.new_message(&account.into());
    let c = e.get_mut(id).unwrap();
    c.to = "kate@client.example".into();
    c.body = body.into();
    e.edited(id);
    id
}

#[test]
fn sec_29_what_goes_with_an_account_is_said_in_words() {
    use fini_app::compose::removal::Unsent;
    let line = |messages, drafts| Unsent { messages, drafts }.line();
    assert_eq!(line(0, 0), None);
    assert_eq!(line(1, 0).unwrap(), "1 unsent message will be deleted too.");
    assert_eq!(line(0, 1).unwrap(), "1 draft with text that is not in Gmail will be deleted too.");
    assert_eq!(line(2, 3).unwrap(), "2 unsent messages and 3 drafts with text that is not in Gmail will be deleted too.");
}

/// Its waiting messages and unsaved drafts leave the engine and both files.
/// The other account's stay, and so does what Gmail has.
#[test]
fn sec_29_a_removed_account_takes_its_unsent_text() {
    use fini_app::compose::removal::Unsent;
    use fini_app::compose::store::JsonFileStore;
    let env = env();
    let dir = tempfile::tempdir().unwrap();
    let (outbox, drafts) = (dir.path().join("outbox-2.json"), dir.path().join("drafts.json"));
    let me = AccountId::new("me");
    {
        let mut e = env.eng.borrow_mut();
        e.set_store(Box::new(JsonFileStore::new(outbox.clone())));
        e.recovered = true;
        e.keep_drafts_in(drafts.clone());
    }
    let mut w = env.window();
    set_network(&env, "me", false);
    send_titled(&env, &mut w, "Waiting", "words-queued");
    env.advance(10_001);
    tick(&env);
    send_titled(&env, &mut w, "Held", "words-held");
    // One draft Gmail has, one it does not, and the other account's.
    let saved = draft(&env, "me", "words-saved");
    env.eng.borrow_mut().save_now(saved);
    env.pump();
    draft(&env, "me", "words-draft");
    draft(&env, "dev", "words-dev");
    let gone = draft(&env, "me", "words-discarded");
    let undo = env.eng.borrow_mut().discard(gone).unwrap();
    // As a quit writes them, so both files have it all.
    env.eng.borrow_mut().keep_unsaved().unwrap();
    let kept = ComposeFiles(&outbox, &drafts);
    assert!(kept.have("words-draft") && kept.have("Waiting") && kept.have("Held"));
    assert_eq!(kept.modes(), [0o600, 0o600], "for this user only");

    assert_eq!(env.eng.borrow().unsent_of(&me), Unsent { messages: 2, drafts: 1 });
    let r = env.eng.borrow_mut().remove_account(&me);
    assert!(r.written);
    assert_eq!(r.unsent, Unsent { messages: 2, drafts: 1 });
    for words in ["words-draft", "Waiting", "Held", "words-queued", "words-held"] {
        assert!(!kept.have(words), "{words} is still in a file");
    }
    let e = env.eng.borrow();
    assert!(e.sends.is_empty());
    assert_eq!(e.composers.values().map(|c| c.body.as_str()).collect::<Vec<_>>(), ["words-dev"]);
    drop(e);
    assert!(env.eng.borrow_mut().restore_discard(&undo).is_none(), "nor by Undo");
    env.advance(120_000);
    tick(&env);
    assert!(env.sent(&env.me).is_empty(), "nothing was sent");
    let there: Vec<String> = env.drafts(&env.me).into_iter().map(|(_, raw)| String::from_utf8(raw).unwrap()).collect();
    assert!(there.len() == 1 && there[0].contains("words-saved"), "the draft in Gmail stays there");
}

struct ComposeFiles<'a>(&'a std::path::Path, &'a std::path::Path);

impl ComposeFiles<'_> {
    fn have(&self, words: &str) -> bool {
        [self.0, self.1].iter().any(|p| std::fs::read(p).is_ok_and(|b| String::from_utf8_lossy(&b).contains(words)))
    }
    fn modes(&self) -> [u32; 2] {
        use std::os::unix::fs::PermissionsExt;
        [self.0, self.1].map(|p| std::fs::metadata(p).unwrap().permissions().mode() & 0o777)
    }
}

/// A message on its way when its account goes is not stopped. If it fails it
/// is deleted, never tried again, and the person is told: that it was not
/// sent where the error proves it, else to look in Sent.
#[test]
fn sec_29_a_message_on_its_way_ends_with_its_account() {
    const NOT: &str = "“On its way” wasn't sent before its account was removed. Fini deleted it with the account.";
    const UNSURE: &str = "“On its way” may have been sent before its account was removed. Check Sent in Gmail.";
    use fini_core::SendError as E;
    // The error, whether the message was tried before, what is said.
    let cases: [(Option<E>, bool, Option<&str>); 9] = [
        (None, false, None),
        (Some(E::Rejected("Gmail 400".into())), false, Some(NOT)),
        (Some(E::Rejected("Gmail 400".into())), true, Some(NOT)),
        (Some(E::DraftGone), false, Some(NOT)),
        (Some(E::DraftGone), true, Some(NOT)),
        (Some(E::AuthExpired), false, Some(NOT)),
        // It can come from the look in Sent for the earlier try.
        (Some(E::AuthExpired), true, Some(UNSURE)),
        (Some(E::Transient("network".into())), false, Some(UNSURE)),
        (Some(E::Transient("Gmail 503".into())), true, Some(UNSURE)),
    ];
    for (error, retried, said) in cases {
        let env = env();
        let mut w = env.window();
        send_titled(&env, &mut w, "On its way", "x");
        env.advance(10_001);
        compose::tick_engine(&env.shared, &env.eng);
        let on_its_way = compose::engine::job_futures(&env.eng);
        let key = {
            let mut e = env.eng.borrow_mut();
            assert_eq!(e.sends[0].state, SendState::Sending);
            e.sends[0].attempts = 1 + retried as u32;
            let r = e.remove_account(&AccountId::new("me"));
            assert_eq!(r.unsent.messages, 0, "it is not said to be deleted");
            e.sends[0].key.clone()
        };
        let what = format!("{error:?}, tried before: {retried}");
        match error {
            // The error comes in place of the provider's answer.
            Some(x) => env.eng.borrow_mut().apply(compose::engine::Done::Sent { key, result: Err(x) }),
            None => {
                for f in on_its_way {
                    if let Some(done) = env.rt.block_on(f) {
                        env.eng.borrow_mut().apply(done);
                    }
                }
                assert_eq!(env.sent(&env.me).len(), 1);
            }
        }
        tick(&env);
        let e = env.eng.borrow();
        assert!(e.sends.is_empty() && env.store.0.borrow().is_empty(), "{what}");
        assert!(e.notices.is_empty(), "{what}: the banner has it");
        assert_eq!(env.shared.borrow().mailbox.notices, said.into_iter().collect::<Vec<_>>(), "{what}");
        assert!(!e.busy(), "{what}");
    }
}

/// What Gmail answers after the account is gone brings nothing back.
#[test]
fn sec_29_late_answers_bring_nothing_back() {
    let env = env();
    let id = draft(&env, "me", "Being saved");
    env.eng.borrow_mut().save_now(id);
    sync_all(&env.eng);
    let under_way = compose::engine::job_futures(&env.eng);
    env.eng.borrow_mut().remove_account(&AccountId::new("me"));
    for f in under_way {
        if let Some(done) = env.rt.block_on(f) {
            env.eng.borrow_mut().apply(done);
        }
    }
    tick(&env);
    let e = env.eng.borrow();
    assert!(e.composers.is_empty());
    assert!(e.known_drafts.iter().all(|k| k.account.as_str() != "me"), "{:?}", e.known_drafts);
    assert!(!e.busy(), "nothing is left to do for it");
    assert_eq!(env.drafts(&env.me).len(), 1, "the draft that got there stays");
}

/// The app's next start on the same Outbox file, with "me" and "dev" in
/// Settings; `aliases` are me's.
fn next_start(env: &Env, aliases: &[&str]) {
    let store = env.store.clone();
    let mut s = env.shared.borrow_mut();
    if s.settings.account("me").is_none() {
        for (id, address) in [("me", "pat@example.com"), ("dev", "pat@deverge.example")] {
            s.settings.add_account(id, fini_core::ProviderKind::Gmail, address, id, fini_core::Ownership::Mine);
        }
    }
    let alias = |e: &&str| fini_provider::model::SendAsAlias { email: e.to_string(), display_name: None, reply_to: None, signature_html: None, is_primary: false, is_default: false, verified: true };
    s.settings.apply_send_as("me", &aliases.iter().map(alias).collect::<Vec<_>>());
    drop(s);
    env.eng.borrow_mut().set_store(Box::new(store));
}

/// A message that was waiting at the last start goes only from an address of
/// the account it is stored under. Else it waits for the person, who can
/// edit or discard it, and an edit is saved in no account until they choose
/// a From address.
#[test]
fn cmp_31_a_waiting_message_goes_only_from_its_own_account() {
    // The stored From, me's aliases, whether it may go.
    let cases: [(&str, &[&str], bool); 5] = [
        ("Pat@Example.com", &[], true),
        ("sales@example.com", &["sales@example.com"], true),
        ("sales@example.com", &[], false),
        ("old@other.example", &["sales@example.com"], false),
        ("", &[], false),
    ];
    for (from, aliases, goes) in cases {
        for was in [SendState::Sending, SendState::Held, SendState::Queued { error: "x".into() }] {
            let env = env();
            let mut w = env.window();
            send_titled(&env, &mut w, "Left", "words-left");
            env.pump();
            {
                let mut stored = env.store.0.borrow_mut();
                assert_eq!(stored.len(), 1);
                (stored[0].state, stored[0].snapshot.from, stored[0].draft) = (was.clone(), from.into(), None);
            }
            env.eng.borrow_mut().composers.clear();
            next_start(&env, aliases);
            let there = env.drafts(&env.me).len();
            let what = format!("{from:?} {aliases:?} {was:?}");
            for _ in 0..3 {
                tick(&env);
                env.advance(60_000);
            }
            assert_eq!(env.sent(&env.me).len(), goes as usize, "{what}");
            assert!(env.sent(&env.dev).is_empty(), "{what}");
            if goes {
                continue;
            }
            let key = {
                let mut e = env.eng.borrow_mut();
                // One that was on its way at the quit may have gone.
                let says = if was == SendState::Sending { "Not sure this was sent" } else { "Not sent" };
                assert_eq!(e.outbox_status(&e.sends[0]), format!("{says}: its From address is not one of this account. Edit or Discard"), "{what}");
                assert!(e.cannot_go(&e.sends[0]) && !e.busy(), "{what}");
                let key = e.sends[0].key.clone();
                e.outbox_action(&key, "send_now");
                e.release_due(true);
                key
            };
            tick(&env);
            assert!(env.sent(&env.me).is_empty(), "nor by Send now: {what}");
            let id = env.eng.borrow_mut().outbox_action(&key, "edit").expect("Edit brings it back");
            {
                let e = env.eng.borrow();
                let c = e.get(id).unwrap();
                assert!(c.body.contains("words-left") && e.needs_from(id), "{what}");
            }
            env.advance(60_000);
            tick(&env);
            assert_eq!(env.drafts(&env.me).len(), there, "it is saved nowhere yet: {what}");
            assert!(env.eng.borrow_mut().set_from(id, "pat@example.com"));
            env.advance(60_000);
            tick(&env);
            assert_eq!(env.drafts(&env.me).len(), there + 1, "the person chose: {what}");
        }
    }
}

/// The same for the drafts a quit kept on this Mac.
#[test]
fn cmp_56_a_kept_draft_is_saved_only_in_its_own_account() {
    for (from, own) in [("sales@example.com", true), ("old@other.example", false)] {
        let env = env();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("drafts.json");
        env.eng.borrow_mut().keep_drafts_in(file.clone());
        let id = draft(&env, "me", "words-kept");
        {
            let mut e = env.eng.borrow_mut();
            e.get_mut(id).unwrap().from = from.into();
            // The save its edit asked for never got to Gmail.
            e.jobs.clear();
            e.keep_unsaved().unwrap();
            e.composers.clear();
            e.keep_drafts_in(file);
        }
        next_start(&env, &["sales@example.com"]);
        let hosts = compose::kept_hosts(&env.shared);
        assert_eq!(hosts.len(), 1, "it is shown either way");
        let shown = *env.eng.borrow().composers.keys().next().unwrap();
        assert_eq!(env.eng.borrow().needs_from(shown), !own, "nor can it be sent before Gmail is asked");
        for _ in 0..3 {
            env.advance(60_000);
            tick(&env);
        }
        assert_eq!(env.drafts(&env.me).len(), own as usize, "{from}");
        let e = env.eng.borrow();
        let c = e.composers.values().next().unwrap();
        assert_eq!((c.body.contains("words-kept"), e.needs_from(c.id)), (true, !own), "{from}");
    }
}

/// A message carries its signature's pictures from the moment it has them:
/// an open draft, one kept over a restart and a waiting message read no file
/// when they are sent. So a removal may delete a picture that no signature in
/// Settings shows any more (D203).
#[test]
fn sec_29_messages_carry_their_pictures_whatever_becomes_of_the_files() {
    let env = env();
    let dir = tempfile::tempdir().unwrap();
    let (_, name) = logo_signature(&env, dir.path());
    let cid = format!("{name}@sig.fini");
    let logo = |raw: &[u8]| parse(raw).inline_part(&cid).map(|p| p.bytes.clone());
    let me = fini_core::ids::AccountId::new("me");
    // Begun in the other account, then moved here: the signature follows From.
    let mut w = env.window();
    w.run("fini.compose.tick");
    let draft = |body: &str| {
        let mut e = env.eng.borrow_mut();
        let id = e.new_message(&"dev".into());
        assert!(e.set_from(id, "pat@example.com"));
        let c = e.get_mut(id).unwrap();
        (c.to, c.subject, c.body) = ("kate@client.example".into(), body.into(), body.into());
        assert_eq!((&c.account, c.signature_parts.len()), (&me, 1));
        e.edited(id);
        id
    };
    let (open, waits) = (draft("Open"), draft("Waits"));
    env.eng.borrow_mut().hold(waits, None).unwrap();
    let file = dir.path().join("drafts.json");
    env.eng.borrow_mut().keep_drafts_in(file.clone());
    env.eng.borrow_mut().keep_unsaved().unwrap();
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();

    std::fs::remove_dir_all(dir.path().join("signature-images")).unwrap();
    // Another account goes meanwhile.
    env.eng.borrow_mut().remove_account(&"dev".into());
    let parts = &kept["drafts"][0]["composer"]["signature_parts"];
    assert_eq!(parts[0]["name"], name.as_str(), "the file has the picture itself: {parts}");
    assert!(parts[0]["bytes"].as_str().unwrap().len() > LOGO.len());
    env.eng.borrow_mut().hold(open, None).unwrap();
    env.advance(10_001);
    w.run("fini.compose.tick");
    env.pump();
    let sent = env.sent(&env.me);
    assert_eq!(sent.len(), 2);
    for raw in &sent {
        assert_eq!(logo(raw).as_deref(), Some(LOGO));
    }
}

/// A draft as multipart, its two parts as given.
fn two_parts(text: &str, html: &str) -> String {
    format!("From: pat@example.com\nTo: kate@client.example\nSubject: Plan\nMIME-Version: 1.0\nContent-Type: multipart/alternative; boundary=\"a\"\n\n--a\nContent-Type: text/plain; charset=utf-8\n\n{text}\n--a\nContent-Type: text/html; charset=utf-8\n\n{html}\n--a--\n")
}

/// A draft that Fini saved before D266 has no line breaks in its HTML. It opens
/// as it was typed, and gets them with the next save (D266).
#[test]
fn cmp_47_a_draft_from_before_d266_keeps_its_lines() {
    let signature = |html: &str| format!("<br><div dir=\"ltr\" class=\"gmail_signature\">{html}</div>");
    let quote = "<br><div class=\"gmail_quote\"><div dir=\"ltr\" class=\"gmail_attr\">On Monday, Kate wrote:<br></div><blockquote class=\"gmail_quote\">Hi</blockquote></div>";
    let quoted = "\n\nOn Monday, Kate wrote:\n> Hi";
    let (own, own_text) = (signature(ME_SIG), "Pat Example\npat.example.com <https://pat.example.com>");
    let words = "Dear Kate,\nfirst *line*\nsecond\n\n- a\n  b";
    let cases = [
        ("words", words, String::new(), String::new(), ""),
        ("a signature", words, own.clone(), format!("\n\n-- \n{own_text}"), ""),
        ("words that end like the signature", "Thanks,\nPat Example\npat.example.com <https://pat.example.com>", own.clone(), format!("\n\n-- \n{own_text}"), ""),
        ("a signature and a quote", words, own, format!("\n\n{own_text}{quoted}"), quote),
        ("a quote", words, String::new(), quoted.to_string(), quote),
        ("another signature and a quote", words, signature("<div>Sales</div>"), format!("\n\nSales{quoted}"), quote),
    ];
    for (case, words, sig, under, quote) in cases {
        let now = compose::markdown::to_html(words);
        let before = now.replace("<br />\n", "\n");
        assert_ne!(now, before, "{case}");
        let l = Later::new(&two_parts(&format!("{words}{under}"), &format!("<div dir=\"ltr\">{before}</div>{sig}{quote}")), false);
        let mut cw = l.open();
        let c = l.composer(&cw);
        let typed = if case.starts_with("another") { format!("{words}\n\nSales") } else { words.to_string() };
        assert_eq!((c.body.as_str(), c.formatted.is_none(), c.dirty()), (typed.as_str(), true, false), "{case}");
        l.env.type_body(&mut cw, "Hey. ");
        l.settle(&mut cw);
        let saved = html_part(&l.gmail()).unwrap().replace("\r\n", "\n");
        assert_eq!(saved.matches("<br />\n").count(), now.matches("<br />\n").count(), "{case}: {saved}");
    }
}

/// Another program wraps its text part at a width, and its HTML has one long
/// line: those line ends are not the person's (D266).
#[test]
fn cmp_47_lines_another_program_wrapped_do_not_become_line_breaks() {
    for html in [
        "<div dir=\"ltr\">A long line that another program wrapped here, and then goes on.</div>",
        "<p>A long line that another program wrapped here, and then goes on.</p>",
        "<div dir=\"ltr\"><p>A long line that another program wrapped\nhere, and then goes on.</p>\n</div>",
    ] {
        let l = Later::new(&two_parts("A long line that another program wrapped\nhere, and then goes on.", html), false);
        let cw = l.open();
        assert_eq!(l.composer(&cw).body, "A long line that another program wrapped here, and then goes on.", "{html}");
    }
    // Lines that its HTML has, too, are the person's.
    let l = Later::new(&two_parts("One\nTwo", "<div dir=\"ltr\"><div>One</div><div>Two</div></div>"), false);
    let cw = l.open();
    assert_eq!(l.composer(&cw).body, "One\nTwo");
}

/// A reply whose conversation this list does not have opens in a window, not
/// under the conversation that happens to be shown (REQ-CMP-04, D205).
#[test]
fn cmp_47_a_reply_is_not_opened_under_another_conversation() {
    let env = env();
    let reply = "From: pat@example.com\r\nTo: kate@client.example\r\nSubject: Re: Invoice 42\r\nIn-Reply-To: <orig-42@client.example>\r\nContent-Type: text/plain\r\n\r\nWeb reply\r\n";
    env.original("t1", HTML_ORIGINAL);
    let r = env.rt.block_on(env.me.provider.create_draft(&DraftContent { rfc822: reply.as_bytes().to_vec(), thread_id: None })).unwrap();
    crate::compose::sync_all(&env.eng);
    env.pump();
    let mut w = env.window();
    w.filter = vec![AccountId::new("dev")];
    assert_eq!(w.rows().iter().map(|r| r.thread.to_string()).collect::<Vec<_>>(), ["t2"]);
    env.open_draft(&mut w, &r.provider_draft_id);
    assert!(w.compose.is_none());
    let cw = env.compose_window(&mut w);
    assert_eq!(cw.compose.as_ref().unwrap().draft.body.text, "Web reply");
}

/// A draft opens with its line breaks, of every kind, and opening it is no edit.
#[test]
fn cmp_47_a_draft_opens_with_its_line_breaks() {
    let env = env();
    let mut other = vec![];
    for html in [false, true] {
        for end in ["\r\n", "\n", "\r"] {
            let text = ["One", "Two", "", "Three"].join(end);
            let head = format!("From: pat@example.com\r\nTo: kate@client.example\r\nSubject: Lines {html} {}\r\nMIME-Version: 1.0\r\n", end.escape_debug());
            let coded = text.replace('\r', "=0D").replace('\n', "=0A");
            let part = format!("Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{coded}\r\n");
            let raw = if html {
                format!("{head}Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n--b\r\n{part}--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<div dir=\"ltr\">{}</div>\r\n--b--\r\n", compose::markdown::to_html(&text))
            } else {
                format!("{head}{part}")
            };
            let d = env.rt.block_on(env.me.provider.create_draft(&DraftContent { rfc822: raw.into_bytes(), thread_id: None })).unwrap();
            crate::compose::sync_all(&env.eng);
            env.pump();
            let before = env.drafts(&env.me);
            let mut w = env.window();
            env.open_draft(&mut w, &d.provider_draft_id);
            let (body, dirty) = env.eng.borrow().composers.values().find(|c| c.draft_id.as_ref() == Some(&d.provider_draft_id)).map(|c| (c.body.clone(), c.dirty())).expect("it opens");
            env.settle(&mut w);
            if body.trim_end() != "One\nTwo\n\nThree" || dirty || env.drafts(&env.me) != before {
                other.push((html, end, body, dirty, env.drafts(&env.me) != before));
            }
        }
    }
    assert!(other.is_empty(), "{other:#?}");
}

/// Undo Send while another reply is being written: both are kept, each with
/// its own conversation.
#[test]
fn cmp_04_undo_send_keeps_the_reply_that_was_open() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "First");
    w.run("fini.send");
    env.select(&mut w, "t3");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Second");
    w.run("fini.undo_send");
    assert_eq!(w.focused_thread(), Some(ThreadId::new("t1")));
    assert_eq!(w.compose.as_ref().unwrap().draft.reply_to, Some(ThreadId::new("t1")));
    env.select(&mut w, "t3");
    assert_eq!(w.compose.as_ref().map(|c| (c.draft.reply_to.clone(), c.draft.body.text.clone())), Some((Some(ThreadId::new("t3")), "Second".into())));
}

/// Done in a conversation's own window closes that window: the reply in it is
/// kept, and opens with the conversation in the main window.
#[test]
fn cmp_04_done_in_a_conversation_window_keeps_its_reply() {
    let env = env();
    let mut w = WindowModel::thread_window(env.shared.clone(), ThreadId::new("t1"));
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "From the window");
    w.run("fini.done");
    assert!(w.compose.is_none() && w.requests.contains(&Request::Close));
    let mut main = env.window();
    main.go(View::AllMail);
    env.select(&mut main, "t1");
    assert_eq!(main.compose.as_ref().unwrap().draft.body.text, "From the window");
}

/// Mark All Done takes the conversation of an open reply too.
#[test]
fn cmp_04_mark_all_done_keeps_the_open_reply() {
    let env = env();
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Half-written");
    let others: Vec<ThreadId> = w.rows().into_iter().map(|r| r.thread).collect();
    w.dialog = Some(fini_app::views::main::model::Dialog::MarkAllDone { critical: vec![], others, include_critical: false });
    assert!(w.dialog_confirm());
    assert!(w.compose.is_none() && w.rows().is_empty(), "{:?}", w.rows());
    w.go(View::AllMail);
    env.select(&mut w, "t1");
    assert_eq!(w.compose.as_ref().unwrap().draft.body.text, "Half-written");
}

#[path = "whole_source.rs"]
pub(crate) mod whole_source;

#[path = "silent.rs"]
mod silent;
