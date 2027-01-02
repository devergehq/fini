//! Undo and Edit after a start give back the whole message of the Outbox
//! (REQ-CMP-29, decisions.md D228).

use super::*;
use fini_app::compose::composer::{AsWritten, ComposerId, Kind};
use fini_app::compose::engine::ComposeEngine;
use fini_app::compose::identity::AccountIdentity;
use fini_app::compose::original::Original;
use fini_app::compose::sig_images::SigPart;
use fini_app::compose::store::{JsonFileStore, StoredSend};
use fini_app::compose::{mime, quote};
use fini_core::ids::MessageId;
use fini_mime::message::{all_files_and_html, InlinePart};
use fini_mime::ParsedMessage;

const LOGO: &str = "0123456789abcdef0123.png";

fn file(name: &str, mime: &str, bytes: &[u8]) -> Attachment {
    Attachment { name: name.into(), mime: mime.into(), bytes: bytes.to_vec(), inline_cid: None }
}

fn picture(cid: &str, bytes: &[u8]) -> Attachment {
    Attachment { name: "p.png".into(), mime: "image/png".into(), bytes: bytes.to_vec(), inline_cid: Some(cid.into()) }
}

fn original(html: Option<&str>) -> Original {
    let who = |n: &str, e: &str| fini_core::mail::Address { name: Some(n.into()), email: e.into() };
    Original {
        account: AccountId::new("me"),
        message: MessageId::new("m1"),
        thread: fini_core::ids::ThreadId::new("t1"),
        message_id: Some("<first@example.net>".into()),
        references: vec![],
        delivered_to: vec![],
        from: who("Kate Lee", "kate@example.net"),
        reply_to: vec![],
        to: vec![who("Pat", "pat@example.com")],
        cc: vec![],
        subject: "Plans".into(),
        date: "Mon, 5 Jan 2026 at 09:00".into(),
        html: html.map(str::to_string),
        text: Some("Line one\n\n> older\nLine two".into()),
        inline: vec![InlinePart { content_id: "q1".into(), mime_type: "image/gif".into(), bytes: b"GIF89a".to_vec() }, InlinePart { content_id: format!("{LOGO}@sig.fini"), mime_type: "image/png".into(), bytes: vec![9, 9] }],
        attachments: vec![],
    }
}

fn base() -> Composer {
    let mut c = Composer::new(ComposerId(1), Kind::New, AccountId::new("me"), "pat@example.com".into(), 1);
    c.from_name = Some("Pat D'Example".into());
    c.to = "\"Lee, Kate\" <kate@example.net>, sam@example.net, ".into();
    c.cc = "Zoë <zoe@example.net>".into();
    c.bcc = "quiet@example.net".into();
    c.subject = "Plans for Zürich".into();
    c.body = TEXT.into();
    c
}

fn signed(c: &mut Composer) {
    c.signature_html = Some(format!("<b style=\"color:red\">Pat</b><br>Harbour &amp; Co <a href=\"https://example.com/\">site</a><br><img src=\"fini-sig:{LOGO}\" width=\"64\">"));
    c.signature_parts = vec![SigPart { name: LOGO.into(), mime: "image/png".into(), bytes: vec![0x89, b'P', b'N', b'G', 1, 2] }];
}

fn answers(c: &mut Composer, html: Option<&str>) {
    c.kind = Kind::Reply;
    c.quote = Some(quote::reply(&original(html), None));
    c.in_reply_to = Some("<first@example.net>".into());
    c.references = (0..30).map(|n| format!("<a-rather-long-reference-{n}@mail.example.net>")).chain(["<first@example.net>".to_string()]).collect();
    c.thread = Some(fini_core::ids::ThreadId::new("g1"));
    c.reply_thread = Some(fini_core::ids::ThreadId::new("t1"));
}

const HTML: &str = "<div>Hi <img src=\"cid:q1\"><img src=\"cid:0123456789abcdef0123.png@sig.fini\"><blockquote class=\"gmail_quote\">On Monday, Sam wrote:<br>x</blockquote></div>";

/// Lines as other apps put them on the clipboard.
fn pasted(ends: &str) -> String {
    ["One  ", "", "\ttwo\u{2028}three \t", "- a", "- b", &"long ".repeat(400), "", "> four", "last "].join(ends) + ends
}

/// Every kind of message, by name.
fn messages() -> Vec<(&'static str, Composer)> {
    let mut out: Vec<(&'static str, Composer)> = vec![];
    let mut add = |name, f: &dyn Fn(&mut Composer)| {
        let mut c = base();
        f(&mut c);
        out.push((name, c));
    };
    add("words", &|_| {});
    add("no words", &|c| c.body.clear());
    add("only a signature", &|c| {
        c.body.clear();
        signed(c);
    });
    add("a signature", &|c| signed(c));
    add("a signature that is only a picture", &|c| {
        signed(c);
        c.signature_html = Some(format!("<img src=\"fini-sig:{LOGO}\">"));
    });
    add("a signature taken off", &|c| {
        signed(c);
        c.sig = SigState::Removed;
    });
    add("a signature in the text", &|c| {
        signed(c);
        c.sig = SigState::Converted;
        c.body.push_str("\n\nPat");
    });
    add("Markdown", &|c| {
        signed(c);
        c.body = "\n  # Title\n\n- **a**\n- [b](https://example.com/x?a=1&b=2)\n\n> quoted by me\n\n```\ncode  <b>\n```\n\nüñí 🎉\n\n\n".into();
    });
    add("words like a signature and a quote", &|c| {
        signed(c);
        c.body = "One\n-- \nPat\nOn Friday, Kate wrote:\n> no\n---------- Forwarded message ---------\nx".into();
    });
    add("words like the HTML of a signature", &|c| {
        signed(c);
        c.body = "a <br><div dir=\"ltr\" class=\"gmail_signature\">b</div> <div class=\"gmail_quote\">c</div>".into();
    });
    add("words from a link", &|c| {
        c.body = "![x](https://example.com/p.png) *as typed*".into();
        c.as_written = AsWritten::all(&c.body);
    });
    add("files", &|c| {
        signed(c);
        c.attachments = vec![
            file("plan.txt", "text/plain", b"a\nb\r\nc"),
            file("page.html", "text/html", b"<p>x</p>\n"),
            file("invite.ics", "text/calendar", b"BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n"),
            file("mail.eml", "message/rfc822", b"From: a@example.net\r\nSubject: in it\r\n\r\nhello\r\n"),
            file("Übersicht für Zoë.pdf", "application/pdf", &(0..=255).collect::<Vec<u8>>()),
            file("twice.bin", "application/octet-stream", b"1"),
            file("twice.bin", "application/octet-stream", b"2"),
            file("empty.dat", "application/octet-stream", b""),
        ];
    });
    add("pictures in the text", &|c| {
        signed(c);
        c.body = format!("{TEXT} ![one](cid:pic1) and ![two](cid:pic2)");
        c.attachments = vec![picture("pic1", &[1, 2, 3]), file("a.txt", "text/plain", b"A"), picture("pic2", &[4]), picture("pic3", &[5])];
    });
    for (name, plain) in [("pasted lines", false), ("pasted lines as plain text", true)] {
        for (ends, quoted) in [("\r\n", false), ("\r\n", true), ("\r", false), ("\r", true)] {
            add(name, &|c| {
                signed(c);
                if quoted {
                    answers(c, Some(HTML));
                }
                c.body = pasted(ends);
                c.plain_only = plain;
                c.attachments = vec![file("a.txt", "text/plain", b"A")];
            });
        }
    }
    for (name, html) in [("a reply", Some(HTML)), ("a reply to plain text", None)] {
        add(name, &|c| {
            signed(c);
            answers(c, html);
            c.attachments = vec![file("a.txt", "text/plain", b"A"), picture("pic1", &[1])];
        });
    }
    add("a reply without words", &|c| {
        c.body.clear();
        answers(c, Some(HTML));
    });
    add("a reply without its quote", &|c| {
        signed(c);
        answers(c, Some(HTML));
        c.quote_removed = true;
    });
    for (name, html) in [("a forward", Some(HTML)), ("a forward of plain text", None)] {
        add(name, &|c| {
            signed(c);
            let o = original(html);
            c.kind = Kind::Forward;
            let q = quote::forward(&o, None);
            c.forward_headers = q.headers(&o);
            c.quote = Some(q);
            c.attachments = vec![file("theirs.pdf", "application/pdf", b"%PDF")];
        });
    }
    add("plain text only", &|c| {
        signed(c);
        c.plain_only = true;
        c.attachments = vec![file("a.txt", "text/plain", b"A")];
    });
    add("a plain reply", &|c| {
        signed(c);
        answers(c, Some(HTML));
        c.plain_only = true;
    });
    add("a plain forward", &|c| {
        signed(c);
        let o = original(None);
        c.kind = Kind::Forward;
        let q = quote::forward(&o, None);
        c.forward_headers = q.headers(&o);
        c.quote = Some(q);
        c.plain_only = true;
    });
    out
}

/// Send `c`, and a new start with the Outbox's file.
fn sent(dir: &std::path::Path, c: Composer) -> (ComposeEngine, StoredSend) {
    let store = || Box::new(JsonFileStore::new(dir.join("outbox-2.json")));
    let mut e = ComposeEngine::with_store(store());
    let id = c.id;
    e.composers.insert(id, c);
    e.hold(id, None).unwrap();
    crate::outbox_beside::disk(&mut e);
    let mut e = ComposeEngine::with_store(Box::new(fini_app::compose::store::MemoryStore::default()));
    e.set_store(store());
    let s = e.sends[0].clone();
    (e, s)
}

fn back(e: &mut ComposeEngine, edit: bool) -> Composer {
    let key = e.sends[0].key.clone();
    let id = if edit { e.outbox_action(&key, "edit") } else { e.cancel_hold(&key).map(|(id, _)| id) }.expect("a composer");
    e.get(id).unwrap().clone()
}

/// All that a message says and carries, but its name and date.
fn said(raw: &[u8]) -> (Vec<(String, String)>, Vec<String>, Vec<String>, Vec<(String, String, Vec<u8>, Option<String>, bool)>) {
    let p = ParsedMessage::parse(raw);
    let headers = p.headers.iter().filter(|h| !["message-id", "date", "content-type"].contains(&h.name.to_ascii_lowercase().as_str())).map(|h| (h.name.clone(), h.value.split_whitespace().collect::<Vec<_>>().join(" "))).collect();
    let files = all_files_and_html(raw).0.into_iter().map(|f| (f.file_name, f.mime_type, f.bytes, f.content_id, f.inline)).collect();
    (headers, p.text_bodies.iter().map(|t| t.text.clone()).collect(), p.html_bodies.clone(), files)
}

#[test]
fn cmp_29_the_message_that_comes_back_is_the_one_that_was_sent() {
    for (name, c) in messages() {
        for edit in [false, true] {
            let case = format!("{name}, edit {edit}");
            let dir = tempfile::tempdir().unwrap();
            let was = c.clone();
            let (mut e, stored) = sent(dir.path(), c.clone());
            let now = back(&mut e, edit);
            let (a, b) = (said(&stored.rfc822), said(&mime::build(&now, 9).unwrap()));
            assert_eq!(a.0, b.0, "{case}: recipients, subject and reply headers");
            assert_eq!(a.1, b.1, "{case}: its text part");
            assert_eq!(a.2, b.2, "{case}: its HTML part");
            assert_eq!(a.3, b.3, "{case}: its files");
            assert_eq!(a.3.len(), was.attachments.len() + was.live_quote().map_or(0, |q| if was.plain_only { 0 } else { q.cids.len() }) + mime::signature_parts(&was).len(), "{case}");

            assert_eq!((&now.to, &now.cc, &now.bcc, &now.subject, &now.body), (&was.to, &was.cc, &was.bcc, &was.subject, &was.body), "{case}: as it was typed");
            assert_eq!((&now.from, &now.from_name, &now.account), (&was.from, &was.from_name, &was.account), "{case}");
            assert_eq!((&now.in_reply_to, &now.references, &now.thread, &now.reply_thread), (&was.in_reply_to, &was.references, &was.thread, &was.reply_thread), "{case}");
            assert_eq!((now.as_written.clone(), now.plain_only, now.kind), (was.as_written.clone(), was.plain_only, was.kind), "{case}");
            if was.live_signature().is_some() && !was.plain_only {
                assert_eq!((now.sig, &now.signature_html, &now.signature_parts), (SigState::Block, &was.signature_html, &was.signature_parts), "{case}: its signature is a block");
            }
            let own = |c: &Composer| c.attachments.iter().map(|a| (a.bytes.clone(), a.inline_cid.clone())).collect::<Vec<_>>();
            let (mut a, mut b) = (own(&was), own(&now));
            a.sort();
            b.sort();
            assert_eq!(a, b, "{case}: its own files");
            assert_eq!(now.quote.as_ref().map(|q| q.cids.clone()), was.live_quote().map(|q| if was.plain_only { vec![] } else { q.cids.clone() }), "{case}: the pictures of the quoted mail");
            assert!(now.show_cc && now.show_bcc, "{case}");
            assert!(now.dirty() && now.formatted.is_none() && !now.asks(), "{case}: a text to edit and to save");
            assert_ne!(ParsedMessage::parse(&stored.rfc822).header("Message-ID").unwrap().value.trim(), now.message_id, "{case}: a message of its own");
            assert!(e.sends.is_empty(), "{case}");
        }
    }
}

/// The words were drawn as another HTML by the Fini that sent them.
#[test]
fn cmp_29_a_message_of_another_version_comes_back_whole() {
    for (name, c) in messages().into_iter().filter(|(_, c)| c.body == TEXT && !c.plain_only) {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, stored) = sent(dir.path(), c);
        let html = &mut e.sends[0].rfc822;
        swap(html, "<p style=", "<p  style=");
        let now = back(&mut e, false);
        assert_eq!(said(&stored.rfc822), said(&mime::build(&now, 9).unwrap()), "{name}");
    }
}

/// A message that waited in the Outbox since before D266 has no line breaks in
/// its HTML. It comes back whole, and has them when it is sent again.
#[test]
fn cmp_29_a_message_from_before_d266_comes_back_whole() {
    let mut old = 0;
    for (name, mut c) in messages().into_iter().filter(|(_, c)| !c.plain_only && !c.body.is_empty() && c.as_written.is_none() && c.body.lines().all(|l| !l.ends_with("  "))) {
        c.body = format!("First\nsecond\n\n{}", c.body);
        let dir = tempfile::tempdir().unwrap();
        let (body, kind) = (c.body.clone(), c.kind);
        let (mut e, stored) = sent(dir.path(), c);
        let html = &mut e.sends[0].rfc822;
        while html.windows(6).any(|w| w == b"<br />") {
            swap(html, "<br />", "");
            old += 1;
        }
        let now = back(&mut e, false);
        assert_eq!((&now.body, now.kind), (&body, kind), "{name}");
        assert!(now.warnings.is_empty(), "{name}: {:?}", now.warnings);
        assert_eq!(said(&stored.rfc822), said(&mime::build(&now, 9).unwrap()), "{name}");
    }
    assert!(old > 10, "{old}");
}

/// Send, a start and Undo, again and again.
#[test]
fn cmp_29_it_stays_the_same_message_each_time() {
    for (name, c) in messages() {
        let mut now = c;
        let mut first = None;
        for _ in 0..3 {
            let dir = tempfile::tempdir().unwrap();
            let (mut e, stored) = sent(dir.path(), now);
            let first = first.get_or_insert_with(|| said(&stored.rfc822));
            assert_eq!(*first, said(&stored.rfc822), "{name}");
            now = back(&mut e, false);
        }
    }
}

/// Settings has another signature, or none, by now: the message has one
/// signature, its own, until the person chooses another From.
#[test]
fn cmp_29_its_signature_is_the_one_it_was_sent_with() {
    for new in ["<i>New</i>", ""] {
        let dir = tempfile::tempdir().unwrap();
        let mut c = base();
        signed(&mut c);
        let was = c.signature_html.clone();
        let (mut e, _) = sent(dir.path(), c);
        let id = back(&mut e, false).id;
        e.set_signatures(vec![("pat@example.com".into(), new.into())]);
        let now = e.get(id).unwrap().clone();
        assert_eq!((&now.signature_html, now.sig), (&was, SigState::Block), "{new}");
        assert!(!now.body.contains("Harbour"), "{new}: once");
    }
    // Another From has its own signature, as in any message.
    let dir = tempfile::tempdir().unwrap();
    let mut c = base();
    signed(&mut c);
    let (mut e, _) = sent(dir.path(), c);
    let alias = |email: &str, first| fini_provider::model::SendAsAlias { email: email.into(), display_name: None, reply_to: None, signature_html: None, is_primary: first, is_default: first, verified: true };
    let aliases = vec![alias("pat@example.com", true), alias("desk@example.com", false)];
    e.identities.accounts.push(AccountIdentity { account: AccountId::new("me"), name: "Pat".into(), colour: 0, primary: "pat@example.com".into(), display_name: String::new(), aliases });
    let id = back(&mut e, false).id;
    for (from, text) in [(true, "Desk"), (false, "New desk")] {
        e.set_signatures(vec![("desk@example.com".into(), text.into())]);
        assert!(!from || e.set_from(id, "desk@example.com"));
        assert_eq!(e.get(id).unwrap().signature_html.as_deref(), Some(text));
    }
}

/// `with` in place of `what`, once.
fn swap(raw: &mut Vec<u8>, what: &str, with: &str) {
    let at = raw.windows(what.len()).position(|w| w == what.as_bytes()).unwrap_or_else(|| panic!("`{what}`"));
    raw.splice(at..at + what.len(), with.bytes());
}

#[test]
fn cmp_29_a_message_that_is_not_whole_gives_its_words_and_leaves_gmails_draft() {
    let cases: [(&str, fn(&mut Vec<u8>)); 8] = [
        ("nothing", |r| r.clear()),
        ("no message", |r| *r = b"x".to_vec()),
        ("cut off", |r| r.truncate(r.len() - 30)),
        ("a fault while it is read", |r| swap(r, "X-None: 1", &format!("X-None: {}", mark("parts")))),
        ("another text", |r| swap(r, "MORE", "LESS")),
        ("another signature in its text", |r| swap(r, "Harbour & Co", "Harbour & Son")),
        ("a part more", |r| swap(r, "Content-Disposition: attachment", "X-Other: attachment")),
        ("a signature it does not end", |r| swap(r, "gmail_signature", "gmail_signaturf")),
    ];
    for (name, change) in cases {
        for edit in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut c = base();
            c.body = format!("{TEXT} MORE");
            signed(&mut c);
            c.attachments = vec![file("a.pdf", "application/pdf", b"%PDF")];
            c.draft_id = Some("r-1".into());
            c.base = Some("m-1".into());
            let (mut e, _) = sent(dir.path(), c);
            if name.starts_with("a fault") {
                e.sends[0].rfc822.splice(0..0, b"X-None: 1\r\n".iter().copied());
            }
            change(&mut e.sends[0].rfc822);
            let now = back(&mut e, edit);
            assert_eq!(now.body, format!("{TEXT} MORE"), "{name}");
            assert_eq!((now.to, now.bcc, now.subject), (base().to, base().bcc, base().subject), "{name}");
            assert_eq!((now.draft_id.clone(), now.base.clone(), now.unanswered.clone()), (None, None, vec![]), "{name}: Gmail's draft is not its own");
            assert!(now.rev != now.saved_rev && now.attachments.is_empty() && now.formatted.is_none(), "{name}");
            assert_eq!(now.warnings, [fini_app::compose::back::WORDS_ONLY], "{name}");
        }
    }
}

/// "Email my answer" is never a draft (REQ-ATT-41).
#[test]
fn att_41_an_answer_that_is_taken_back_is_not_a_draft() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = base();
    c.plain_only = true;
    c.calendar_reply = Some("BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".into());
    let (mut e, _) = sent(dir.path(), c.clone());
    let now = back(&mut e, false);
    assert_eq!((now.calendar_reply.clone(), now.dirty()), (c.calendar_reply, false));
}

/// A message with everything, sent and still in the Outbox after a start.
fn waiting(what: What, bytes: usize) -> (World, Run) {
    let (w, _) = through();
    let mut r = w.start_with(true, true);
    r.settle(&w);
    write(&w, &mut r, what);
    r.reach();
    let id = r.with(TEXT).id;
    {
        let mut e = r.eng.borrow_mut();
        let c = e.get_mut(id).unwrap();
        c.attachments.push(Attachment { bytes: vec![7; bytes], ..plan() });
        c.touch(0);
    }
    if what != What::New {
        r.eng.borrow_mut().save_now(id);
        r.answers(&w);
        assert_eq!(w.has("plan.txt"), 1);
    }
    r.eng.borrow_mut().hold(id, None).unwrap();
    crate::outbox_beside::disk(&mut r.eng.borrow_mut());
    r.ended();
    let r = w.with_outbox();
    assert_eq!(r.places(), (0, 1));
    (w, r)
}

impl Run {
    pub(super) fn take(&self, edit: bool) -> ComposerId {
        let mut e = self.eng.borrow_mut();
        let key = e.sends[0].key.clone();
        let id = if edit { e.outbox_action(&key, "edit").unwrap() } else { e.cancel_hold(&key).unwrap().0 };
        crate::outbox_beside::disk(&mut e);
        id
    }
}

const SMALL: usize = 100;
const LONG: usize = 2 << 20;

/// Nothing is typed: Gmail has the whole message, in one draft.
#[test]
fn cmp_29_gmail_gets_the_whole_message_that_was_taken_back() {
    for what in [What::New, What::InGmail, What::Reply] {
        for edit in [false, true] {
            for bytes in [SMALL, LONG] {
                let case = format!("{what:?}, edit {edit}, {bytes}");
                let (w, mut r) = waiting(what, bytes);
                let id = r.take(edit);
                assert_eq!(r.eng.borrow().get(id).unwrap().attachments[0].bytes.len(), bytes, "{case}");
                r.wait(&w, 70);
                assert_eq!((w.drafts().len(), w.has(TEXT), w.has("plan.txt")), (1, 1, 1), "{case}");
                assert!(!r.eng.borrow().get(id).unwrap().dirty(), "{case}");
                assert_eq!(w.send.sent().len(), 0, "{case}");
                r.ended();
            }
        }
    }
}

/// The words are pasted, with the line ends of another app.
#[test]
fn cmp_29_pasted_words_come_back_with_their_files() {
    for (keys, ends) in [("cmd-v", "\r\n"), ("cmd-v", "\r"), ("plain", "\r\n")] {
        for what in [What::New, What::InGmail, What::Reply] {
            let case = format!("{what:?} {keys} {ends:?}");
            let (w, _) = through();
            let mut r = w.start_with(true, true);
            r.settle(&w);
            let win = write(&w, &mut r, what);
            r.cx.write_to_clipboard(gpui::ClipboardItem::new_string(pasted(ends)));
            if keys == "plain" { r.command(win, "text.paste_plain", None) } else { r.keys(win, keys) }
            r.reach();
            let was = r.with(TEXT);
            assert!(was.body.contains("three"), "{case}: pasted");
            {
                let mut e = r.eng.borrow_mut();
                let c = e.get_mut(was.id).unwrap();
                c.attachments.push(plan());
                c.touch(0);
                e.hold(was.id, None).unwrap();
                crate::outbox_beside::disk(&mut e);
            }
            r.ended();
            let r = w.with_outbox();
            let id = r.take(false);
            let c = r.eng.borrow().get(id).unwrap().clone();
            assert_eq!((c.body, c.attachments, c.draft_id), (was.body, vec![plan()], was.draft_id), "{case}");
            r.ended();
        }
    }
}

/// Fini quits at once, with Gmail or without.
#[test]
fn cmp_29_a_quit_after_undo_keeps_the_whole_message() {
    for what in [What::New, What::InGmail, What::Reply] {
        for online in [true, false] {
            let case = format!("{what:?}, online {online}");
            let (w, r) = waiting(what, SMALL);
            r.take(false);
            if !online {
                w.gmail.go_offline();
            }
            r.quit();
            if !online {
                w.online();
            }
            let mut r = w.with_outbox();
            r.wait(&w, 70);
            assert_eq!((w.drafts().len(), w.has(TEXT), w.has("plan.txt")), (1, 1, 1), "{case}");
            assert_eq!(w.send.sent().len(), 0, "{case}");
            r.ended();
        }
    }
}

/// The draft in Gmail has more than what came back: both are there.
#[test]
fn cmp_29_words_that_come_back_alone_are_a_draft_of_their_own() {
    for what in [What::InGmail, What::Reply] {
        for edit in [false, true] {
            let (w, mut r) = waiting(what, SMALL);
            r.eng.borrow_mut().sends[0].rfc822 = b"x".to_vec().into();
            r.take(edit);
            r.wait(&w, 70);
            assert_eq!((w.drafts().len(), w.has(TEXT), w.has("plan.txt")), (2, 2, 1), "{what:?}, edit {edit}");
            r.ended();
        }
    }
}

/// A long message is read beside the window's thread, at the start.
#[test]
fn cmp_29_a_long_message_is_read_before_it_is_asked_for() {
    let reads = |r: &Run| r.eng.borrow().jobs.iter().filter(|j| matches!(j, Job::ReadBack { .. })).count();
    let read = |w: &World, r: &Run| {
        let all = std::mem::take(&mut r.eng.borrow_mut().jobs);
        let (reads, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|j| matches!(j, Job::ReadBack { .. }));
        r.eng.borrow_mut().jobs = reads;
        let calls = job_futures(&r.eng);
        r.eng.borrow_mut().jobs = rest;
        calls.into_iter().map(|f| w.rt.block_on(f).expect("an answer")).collect::<Vec<_>>()
    };
    let (_w, r) = waiting(What::New, SMALL);
    assert_eq!(reads(&r), 0, "a short one is read when it is asked for");
    r.ended();

    // Read, then Undo: what was read is what comes back.
    let (w, r) = waiting(What::New, LONG);
    assert_eq!(reads(&r), 1);
    read(&w, &r).into_iter().for_each(|d| r.eng.borrow_mut().apply(d));
    r.eng.borrow_mut().sends[0].rfc822 = b"x".to_vec().into();
    let id = r.take(false);
    assert_eq!(r.eng.borrow().get(id).unwrap().attachments[0].bytes.len(), LONG);
    r.ended();

    // Undo comes first, and the person types and sends again. The answer
    // changes nothing.
    for again in [false, true] {
        let (w, r) = waiting(What::InGmail, LONG);
        let done = read(&w, &r);
        let id = r.take(false);
        r.eng.borrow_mut().get_mut(id).unwrap().body.push_str(" typed");
        if again {
            r.eng.borrow_mut().hold(id, None).unwrap();
        }
        done.into_iter().for_each(|d| r.eng.borrow_mut().apply(d));
        if again {
            r.take(false);
        }
        let c = r.with(TEXT);
        assert!(c.body.ends_with(" typed") && c.attachments.len() == 1, "again {again}");
        r.ended();
    }
}

/// Send asks again when Gmail no longer has the draft (REQ-CMP-54).
#[test]
fn cmp_54_undo_remembers_that_the_draft_is_gone() {
    let (_w, r) = waiting(What::InGmail, SMALL);
    r.eng.borrow_mut().sends[0].draft_gone = true;
    let id = r.take(false);
    assert!(r.eng.borrow().get(id).unwrap().draft_gone);
    r.ended();
}

/// What Fini learns of the message's draft while a long message is read
/// counts, not what the entry said at the start.
#[test]
fn cmp_54_a_long_message_has_the_draft_its_entry_has_now() {
    let (w, r) = waiting(What::InGmail, LONG);
    let calls = job_futures(&r.eng);
    let done: Vec<_> = calls.into_iter().map(|f| w.rt.block_on(f).expect("an answer")).collect();
    {
        let s = &mut r.eng.borrow_mut().sends[0];
        assert!(s.draft.is_some() && s.seen.message.is_some());
        s.draft_gone = true;
        s.draft = None;
        s.seen.message = Some("newer".into());
        s.seen.tried = vec!["a try".into()];
    }
    done.into_iter().for_each(|d| r.eng.borrow_mut().apply(d));
    r.eng.borrow_mut().sends[0].rfc822 = b"x".to_vec().into();
    let id = r.take(false);
    let c = r.eng.borrow().get(id).unwrap().clone();
    assert_eq!(c.attachments[0].bytes.len(), LONG, "it was read before");
    assert_eq!((c.draft_gone, c.draft_id, c.base.as_deref(), c.unanswered), (true, None, Some("newer"), vec!["a try".to_string()]));
    r.ended();

    // Words that came back alone get no draft from the entry either.
    let (w, r) = waiting(What::InGmail, LONG);
    r.eng.borrow_mut().sends[0].rfc822 = vec![b'x'; LONG].into();
    r.eng.borrow_mut().jobs.clear();
    let s = r.eng.borrow().sends[0].clone();
    r.eng.borrow_mut().jobs.push(Job::ReadBack { entry: Box::new(s), id: ComposerId(900), now: 0 });
    let done: Vec<_> = job_futures(&r.eng).into_iter().map(|f| w.rt.block_on(f).expect("an answer")).collect();
    done.into_iter().for_each(|d| r.eng.borrow_mut().apply(d));
    let id = r.take(false);
    assert_eq!(id, ComposerId(900));
    let c = r.eng.borrow().get(id).unwrap().clone();
    assert_eq!((c.draft_id, c.base, c.unanswered, c.attachments.len()), (None, None, vec![], 0));
    r.ended();
}

/// The question about a message stays, and what comes back is not that
/// message once more.
#[test]
fn cmp_54_edit_from_a_question_keeps_what_it_says() {
    for (name, gone, unsure) in [("its draft is gone", true, false), ("it may have been sent", false, true)] {
        let (w, r) = waiting(What::InGmail, SMALL);
        {
            let mut e = r.eng.borrow_mut();
            e.sends[0].state = SendState::Overdue;
            e.sends[0].draft_gone = gone;
            e.sends[0].unsure_since_ms = unsure.then_some(1);
        }
        let sent = r.eng.borrow().sends[0].rfc822.clone();
        let id = r.take(true);
        let c = r.eng.borrow().get(id).unwrap().clone();
        assert_eq!((c.attachments.len(), c.draft_gone), (1, false), "{name}: the person knows");
        assert_eq!(c.warnings.len(), usize::from(unsure), "{name}");
        assert_ne!(ParsedMessage::parse(&sent).header("Message-ID").unwrap().value.trim(), c.message_id, "{name}");
        assert_eq!(w.send.sent().len(), 0, "{name}");
        r.ended();
    }
}

#[path = "draft_texts.rs"]
mod draft_texts;
