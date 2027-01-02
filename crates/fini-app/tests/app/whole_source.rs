//! Reply and Forward quote the message Fini has stored, not its snippet
//! (REQ-CMP-05, 08, 11, 20, 43, 44). The source is sealed in the store's
//! raw cache, as sync leaves it, and the commands are the ones that the menu, the
//! keys and the buttons run. Nothing here hands compose a source.

use super::*;
use fini_app::compose::composer::{ComposerId, Kind};
use fini_app::storage::{self, Storage};

/// The store, installed as at launch, with what sync has put in its raw cache.
pub(crate) struct Stored {
    storage: Storage,
    _dir: tempfile::TempDir,
}

impl Drop for Stored {
    fn drop(&mut self) {
        storage::uninstall();
        fini_app::reader::configure(|r| r.source = Box::new(fini_app::reader::source::MemorySource::default()));
    }
}

pub(crate) fn stored() -> Stored {
    let dir = tempfile::tempdir().unwrap();
    let paths = fini_store::StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = fini_store::Store::open(paths, &fini_core::secret::MemorySecretStore::new()).unwrap();
    let desktop = Arc::new(fini_app::attachments::desktop::RecordingDesktop::default());
    let storage = Storage::new(Arc::new(store), desktop, dir.path().join("dl"));
    storage.install(None);
    Stored { storage, _dir: dir }
}

impl Stored {
    pub(crate) fn has(&self, message: &str) -> bool {
        self.storage.raw.get(message).ok().flatten().is_some()
    }

    pub(crate) fn seal(&self, message: &str, raw: &str) {
        self.storage.raw.put(message, raw.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes()).unwrap();
    }
}

const WHOLE: &str = "Delivered-To: alias@example.com
From: Kate Client <kate@client.example>
To: list@client.example
Subject: Invoice 42
Date: Mon, 8 Dec 2026 09:00:00 +1100
Message-ID: <orig-42@client.example>
References: <earlier-1@client.example>
MIME-Version: 1.0
Content-Type: multipart/mixed; boundary=\"mix\"

--mix
Content-Type: multipart/related; boundary=\"rel\"

--rel
Content-Type: text/html; charset=utf-8

<div dir=\"ltr\"><p>Hi Pat,</p><img src=\"cid:logo@client\"><p>The very last sentence.</p></div>
--rel
Content-Type: image/png
Content-ID: <logo@client>
Content-Disposition: inline
Content-Transfer-Encoding: base64

iVBORw0KGgo=
--rel--
--mix
Content-Type: application/pdf; name=\"invoice.pdf\"
Content-Disposition: attachment; filename=\"invoice.pdf\"
Content-Transfer-Encoding: base64

JVBERi0xLjQgYQ==
--mix--
";

/// Run `cmd` on t1, whose whole source is in the store.
fn started(cmd: &str) -> (Env, compose::composer::Composer) {
    let env = env();
    env.original("t1", WHOLE);
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, cmd);
    let c = env.eng.borrow().get(env.active(&w)).unwrap().clone();
    (env, c)
}

/// Run `cmd` on t1, whose source is not on this Mac: it is being downloaded.
fn waiting(cmd: &str) -> (Env, WindowModel, ComposerId) {
    let env = env();
    env.sealed.get_or_init(stored);
    let mut w = env.window();
    env.select(&mut w, "t1");
    w.run(cmd);
    env.pump();
    w.run("fini.compose.tick");
    let id = env.active(&w);
    assert_eq!(line(&env, id), Some(compose::whole::DOWNLOADING));
    (env, w, id)
}

fn line(env: &Env, id: ComposerId) -> Option<&'static str> {
    env.eng.borrow().get(id).unwrap().original_line()
}

fn key() -> (AccountId, MessageId) {
    (AccountId::new("me"), MessageId::new("t1-m1"))
}

/// The download of t1's source ended well.
fn arrive(env: &Env, w: &mut WindowModel) {
    env.sealed.get().unwrap().seal("t1-m1", WHOLE);
    fini_app::reader::bodies_arrived(&[key()]);
    env.eng.borrow_mut().originals_settled(&[key()], &[]);
    env.pump();
    w.run("fini.compose.tick");
}

/// The download of t1's source failed.
fn fail(env: &Env, w: &mut WindowModel) {
    fini_app::reader::bodies_failed(&[(key().0, key().1, fini_app::reader::fetch::Why::Connection)]);
    env.eng.borrow_mut().originals_settled(&[], &[key()]);
    w.run("fini.compose.tick");
}

#[test]
fn cmp_08_a_forward_has_the_whole_body() {
    let (_e, c) = started("fini.forward");
    let q = c.quote.unwrap();
    assert!(q.text.contains("The very last sentence."), "forwarded: {:?}", q.text);
}

#[test]
fn cmp_08_a_forward_has_the_files() {
    let (_e, c) = started("fini.forward");
    assert_eq!(c.attachments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["invoice.pdf"]);
    assert_eq!(c.attachments[0].bytes, b"%PDF-1.4 a");
}

#[test]
fn cmp_08_a_forward_says_when_it_was_sent() {
    let (_e, c) = started("fini.forward");
    let date = c.forward_headers.iter().find(|(k, _)| k == "Date").unwrap();
    assert_eq!(date.1, "Mon, 8 Dec 2026 09:00:00 +1100");
}

#[test]
fn cmp_20_a_reply_quotes_the_html() {
    let (_e, c) = started("fini.reply");
    let q = c.quote.unwrap();
    assert!(!q.from_plain && q.inner_html.contains("<p>The very last sentence.</p>"), "quoted: {:?}", q.inner_html);
}

#[test]
fn cmp_44_a_reply_says_when_it_was_sent() {
    let (_e, c) = started("fini.reply");
    let a = c.quote.unwrap().attribution;
    assert_eq!(a, "On Mon, 8 Dec 2026 09:00:00 +1100, Kate Client <kate@client.example> wrote:");
}

#[test]
fn cmp_43_a_reply_carries_the_pictures_it_quotes() {
    let (_e, c) = started("fini.reply");
    assert_eq!(c.quote.unwrap().cids.iter().map(|p| p.content_id.as_str()).collect::<Vec<_>>(), ["logo@client"]);
}

#[test]
fn cmp_05_a_reply_keeps_the_whole_chain_of_references() {
    let (_e, c) = started("fini.reply");
    assert_eq!(c.references, ["<earlier-1@client.example>", "<orig-42@client.example>"]);
}

#[test]
fn cmp_11_a_reply_is_from_the_address_it_was_delivered_to() {
    let (_e, c) = started("fini.reply");
    assert_eq!(c.from, "alias@example.com");
}

/// The whole way: the body and the file reach the message given to Gmail.
#[test]
fn cmp_08_a_forward_is_sent_with_its_text_and_files() {
    let env = env();
    env.original("t1", WHOLE);
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.forward");
    env.type_field(&mut w, "accounts@deverge.example");
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.me);
    assert!(html_part(&raw).unwrap().contains("The very last sentence."));
    assert!(part_types(&raw).contains(&"application/pdf".to_string()), "{:?}", part_types(&raw));
    assert_eq!(header(&raw, compose::whole::HEADER), None);
}

#[test]
fn cmp_08_a_late_source_completes_the_forward() {
    let (env, mut w, id) = waiting("fini.forward");
    env.type_field(&mut w, "accounts@deverge.example");
    w.run("fini.send");
    assert_eq!(w.hint.as_deref(), Some(compose::whole::WAITING));
    assert!(env.eng.borrow().sends.is_empty(), "not even held");
    arrive(&env, &mut w);
    assert_eq!((line(&env, id), w.hint.as_deref()), (None, None));
    let host = &w.compose.as_ref().unwrap().draft;
    assert!(host.quote.is_some() && host.attachments.len() == 1, "the window shows them");
    send_and_release(&env, &mut w);
    let raw = sent_one(&env, &env.me);
    assert!(html_part(&raw).unwrap().contains("The very last sentence."));
    assert!(part_types(&raw).contains(&"application/pdf".to_string()));
}

/// The arrival leaves everything the person did as it is.
#[test]
fn cmp_08_a_late_source_changes_nothing_the_person_did() {
    let (env, mut w, id) = waiting("fini.reply");
    env.type_field(&mut w, ", more@client.example");
    env.type_body(&mut w, "Half a sentence");
    w.compose.as_mut().unwrap().draft.body.cursor = 4;
    w.run("fini.compose.tick");
    let seen = |w: &WindowModel| {
        let d = &w.compose.as_ref().unwrap().draft;
        (format!("{:?}", d.body), format!("{:?}", d.recipients), d.focus)
    };
    let (host, c) = (seen(&w), env.eng.borrow().get(id).unwrap().clone());
    arrive(&env, &mut w);
    assert_eq!(seen(&w), host, "text, cursor, selection and undo steps");
    let now = env.eng.borrow().get(id).unwrap().clone();
    assert_eq!((&now.to, &now.cc, &now.subject, &now.body, now.cursor), (&c.to, &c.cc, &c.subject, &c.body, c.cursor));
    assert!(now.quote.is_some() && !now.quote_removed);
    assert_eq!(now.from, "alias@example.com", "nobody chose another");
    w.run("text.undo");
    assert_ne!(seen(&w).0, host.0, "undo is still the person's");
    assert!(env.eng.borrow().get(id).unwrap().quote.is_some());
}

#[test]
fn cmp_11_a_late_source_keeps_the_from_that_was_chosen() {
    let (env, mut w, id) = waiting("fini.reply");
    env.eng.borrow_mut().set_from(id, "pat@example.com");
    arrive(&env, &mut w);
    assert_eq!(env.eng.borrow().get(id).unwrap().from, "pat@example.com");
    let (env, mut w, id) = waiting("fini.reply");
    w.run("fini.send");
    arrive(&env, &mut w);
    assert_eq!(env.eng.borrow().get(id).unwrap().from, "pat@example.com", "Send was pressed with this one shown");
}

#[test]
fn cmp_21_a_late_source_keeps_the_selection() {
    let env = env();
    env.sealed.get_or_init(stored);
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.eng.borrow_mut().reader_selection = Some("Hi Pat,".into());
    w.run("fini.forward");
    env.pump();
    arrive(&env, &mut w);
    let c = env.eng.borrow().get(env.active(&w)).unwrap().clone();
    let q = c.quote.unwrap();
    assert!(q.text.contains("Hi Pat,") && !q.text.contains("The very last sentence."), "{:?}", q.text);
    assert_eq!(c.attachments.len(), 1, "its files go along");
}

/// It never comes: Send asks once, in its own words, then sends without.
#[test]
fn cmp_08_without_its_source_the_second_press_sends() {
    for (cmd, ask) in [("fini.forward", compose::whole::FORWARD_WITHOUT), ("fini.reply", compose::whole::REPLY_WITHOUT)] {
        let (env, mut w, id) = waiting(cmd);
        if cmd == "fini.forward" {
            env.type_field(&mut w, "accounts@deverge.example");
        }
        env.type_body(&mut w, "Hello");
        fail(&env, &mut w);
        assert_eq!(line(&env, id), Some(compose::whole::NOT_LOADED));
        w.run("fini.send");
        assert_eq!(w.hint.as_deref(), Some(ask));
        assert!(env.eng.borrow().sends.is_empty());
        send_and_release(&env, &mut w);
        let raw = sent_one(&env, &env.me);
        assert!(text_part(&raw).contains("Hello"));
        assert_eq!(header(&raw, compose::whole::HEADER), None, "a message sent says nothing of it");
    }
}

/// An answer that never comes at all is a failure too.
#[test]
fn cmp_08_a_silent_download_is_given_up() {
    let (env, mut w, id) = waiting("fini.forward");
    env.advance(91_000);
    w.run("fini.compose.tick");
    assert_eq!(line(&env, id), Some(compose::whole::NOT_LOADED));
}

/// A download that ends well and leaves nothing is not repeated for ever.
#[test]
fn cmp_08_a_source_that_is_not_kept_is_asked_for_once() {
    let (env, mut w, id) = waiting("fini.forward");
    fini_app::reader::bodies_arrived(&[key()]);
    env.eng.borrow_mut().originals_settled(&[key()], &[]);
    env.pump();
    w.run("fini.compose.tick");
    assert_eq!(line(&env, id), Some(compose::whole::NOT_LOADED));
}

/// While it waits, what is typed goes to this Mac as often as it would go to
/// Gmail, and a crash loses none of it. Afterwards the forward is completed.
#[test]
fn cmp_08_typed_text_outlives_a_crash_while_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("drafts.json");
    let (env, mut w, _) = waiting("fini.forward");
    env.eng.borrow_mut().keep_drafts_in(file.clone());
    for text in ["First words", ", and more"] {
        env.type_body(&mut w, text);
        env.settle(&mut w);
        let kept = std::fs::read_to_string(&file).unwrap();
        assert!(kept.contains(text), "{text:?} is on this Mac");
    }
    assert!(env.drafts(&env.me).is_empty(), "Gmail has no draft without its quote");
    // No quit: a new engine opens what the file has.
    let after = env_with(false);
    env.sealed.get().unwrap().seal("t1-m1", WHOLE);
    after.eng.borrow_mut().keep_drafts_in(file);
    let mut w = after.window();
    after.settle(&mut w);
    after.settle(&mut w);
    let c = after.eng.borrow().composers.values().next().unwrap().clone();
    assert_eq!(c.body, "First words, and more");
    assert!(c.quote.unwrap().text.contains("The very last sentence.") && c.attachments.len() == 1);
    let drafts = after.drafts(&after.me);
    assert_eq!(drafts.len(), 1, "whole now, so Gmail has it");
    assert_eq!(header(&drafts[0].1, compose::whole::HEADER), None);
}

/// This Mac cannot keep it: Gmail does.
#[test]
fn cmp_08_what_this_mac_cannot_keep_goes_to_gmail() {
    let (env, mut w, _) = waiting("fini.forward");
    env.type_body(&mut w, "Typed");
    env.settle(&mut w);
    assert!(text_part(&env.drafts(&env.me)[0].1).contains("Typed"));
}

/// It never came: the draft is saved to Gmail, and still knows what it lacks
/// when it is opened again.
#[test]
fn cmp_47_a_reopened_draft_knows_that_its_original_is_missing() {
    let (env, mut w, _) = waiting("fini.forward");
    env.type_body(&mut w, "Typed");
    fail(&env, &mut w);
    env.settle(&mut w);
    let (draft, raw) = env.drafts(&env.me).remove(0);
    assert_eq!(header(&raw, compose::whole::HEADER).as_deref(), Some("forward t1-m1"));
    w.run("fini.compose.close");
    env.pump();
    // As another start of Fini would: no composer has it.
    env.eng.borrow_mut().composers.clear();
    env.open_draft(&mut w, &draft);
    let id = env.active(&w);
    assert!(env.eng.borrow().get(id).unwrap().awaits.as_ref().unwrap().forward);
    w.run("fini.compose.tick");
    env.pump();
    arrive(&env, &mut w);
    let c = env.eng.borrow().get(id).unwrap().clone();
    assert!(c.body.contains("Typed") && c.quote.unwrap().text.contains("The very last sentence."));
    assert_eq!(c.attachments.len(), 1);
}

/// Put a draft of `account` in Gmail that says `note`, and open it.
fn noted(note: &str) -> (Env, WindowModel, ComposerId) {
    let env = env();
    // t2 is in the other account, and its source is on this Mac.
    env.sealed.get_or_init(stored).seal("t2-m1", WHOLE);
    let raw = format!("{}: {note}\r\nFrom: pat@example.com\r\nTo: accounts@deverge.example\r\nSubject: Fwd: Invoice 42\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nTyped\r\n", compose::whole::HEADER);
    let d = env.rt.block_on(env.me.provider.create_draft(&DraftContent { rfc822: raw.into_bytes(), thread_id: None })).unwrap();
    sync_all(&env.eng);
    env.pump();
    let mut main = env.window();
    env.open_draft(&mut main, &d.provider_draft_id);
    let mut w = env.compose_window(&mut main);
    for _ in 0..2 {
        w.run("fini.compose.tick");
        env.pump();
    }
    let id = env.active(&w);
    (env, w, id)
}

/// A note that names no mail of the draft's own account only says that the
/// original is missing: Send asks, and the note is not sent.
#[test]
fn cmp_47_a_note_that_names_no_mail_here_means_missing() {
    for note in ["forward", "forward nowhere", "forward t1-m1 t3-m1", "something else", "../../t1-m1", "forward t2-m1"] {
        let (env, mut w, id) = noted(note);
        let c = env.eng.borrow().get(id).unwrap().clone();
        assert!(c.quote.is_none() && c.attachments.is_empty(), "{note:?}");
        assert_eq!(c.original_line(), Some(compose::whole::NOT_LOADED), "{note:?}");
        w.run("fini.send");
        assert!(env.eng.borrow().sends.is_empty() && w.hint.is_some(), "{note:?}: Send asks first");
        send_and_release(&env, &mut w);
        let raw = sent_one(&env, &env.me);
        assert!(!String::from_utf8_lossy(&raw).to_lowercase().contains("x-fini-original"), "{note:?}: never sent");
    }
}

/// Only a draft's own note counts: one in received mail means nothing.
#[test]
fn cmp_08_a_note_in_received_mail_means_nothing() {
    let env = env();
    env.original("t1", &format!("{}: forward t3-m1\n{WHOLE}", compose::whole::HEADER));
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.forward");
    let c = env.eng.borrow().get(env.active(&w)).unwrap().clone();
    assert!(c.awaits.is_none() && c.quote.unwrap().text.contains("The very last sentence."));
    env.type_field(&mut w, "accounts@deverge.example");
    send_and_release(&env, &mut w);
    assert!(!String::from_utf8_lossy(&sent_one(&env, &env.me)).to_lowercase().contains("x-fini-original"));
}

#[test]
fn cmp_08_an_account_removed_while_its_source_is_awaited() {
    let (env, mut w, id) = waiting("fini.forward");
    env.type_body(&mut w, "Typed");
    env.eng.borrow_mut().set_from(id, "pat@deverge.example");
    env.eng.borrow_mut().remove_account(&AccountId::new("me"));
    let c = env.eng.borrow().get(id).cloned().expect("moved to the other account, it stays");
    assert_eq!((c.body.as_str(), c.original_line()), ("Typed", Some(compose::whole::NOT_LOADED)));
    let (env, mut w, id) = waiting("fini.forward");
    env.eng.borrow_mut().remove_account(&AccountId::new("me"));
    assert!(env.eng.borrow().get(id).is_none());
    env.eng.borrow_mut().originals_settled(&[key()], &[]);
    env.pump();
    w.run("fini.compose.tick");
    assert!(env.eng.borrow().get(id).is_none(), "a late source brings nothing back");
}

#[test]
fn cmp_08_two_composers_wait_for_one_source() {
    let (env, mut w, first) = waiting("fini.forward");
    let second = {
        let mut e = env.eng.borrow_mut();
        let m = env.shared.borrow().mailbox.messages.get(&key().1).unwrap().clone();
        let o = compose::original::Original::from_meta(&m);
        e.respond(Kind::Reply, &o, None)
    };
    env.pump();
    arrive(&env, &mut w);
    let e = env.eng.borrow();
    for id in [first, second] {
        assert!(e.get(id).unwrap().quote.as_ref().unwrap().text.contains("The very last sentence."));
    }
    assert_eq!((e.get(first).unwrap().attachments.len(), e.get(second).unwrap().attachments.len()), (1, 0), "a reply carries no files");
}

/// A message in its hold or in the Outbox is what the person sent.
#[test]
fn cmp_28_a_source_that_comes_after_send_changes_nothing() {
    let (env, mut w, _) = waiting("fini.forward");
    env.type_field(&mut w, "accounts@deverge.example");
    env.type_body(&mut w, "As sent");
    fail(&env, &mut w);
    w.run("fini.send");
    // It came after all, and is being read as the second press sends.
    env.sealed.get().unwrap().seal("t1-m1", WHOLE);
    env.eng.borrow_mut().originals_settled(&[key()], &[]);
    w.run("fini.send");
    let held = env.eng.borrow().sends[0].rfc822.clone();
    env.pump();
    w.run("fini.compose.tick");
    assert_eq!(env.eng.borrow().sends[0].rfc822, held);
    arrive(&env, &mut w);
    assert_eq!(env.eng.borrow().sends[0].rfc822, held);
    env.advance(10_001);
    w.run("fini.compose.tick");
    env.pump();
    assert!(!String::from_utf8_lossy(&sent_one(&env, &env.me)).contains("The very last sentence."));
}

/// t1's source with these header lines more, or in place of its own.
fn with(headers: &str) -> String {
    let own = |l: &&str| !headers.lines().any(|h| h.split(':').next() == l.split(':').next());
    let (top, rest) = WHOLE.split_once("\n\n").unwrap();
    format!("{}\n{}\n\n{rest}", headers.trim_end(), top.lines().filter(own).collect::<Vec<_>>().join("\n"))
}

/// Reply or reply all to `raw`, whose source comes after `before` ran. With
/// `seen`, the recipients were on screen by then.
fn late(cmd: &str, raw: &str, seen: bool, before: impl FnOnce(&Env, &mut WindowModel, ComposerId)) -> (Env, WindowModel, ComposerId) {
    let env = env();
    env.original("t1", raw);
    env.sealed.get().unwrap().storage.raw.remove("t1-m1").unwrap();
    let mut w = env.window();
    env.select(&mut w, "t1");
    w.run(cmd);
    env.pump();
    w.run("fini.compose.tick");
    let id = env.active(&w);
    env.eng.borrow().get(id).unwrap().awaits.as_ref().unwrap().drawn.set(seen);
    before(&env, &mut w, id);
    w.toast = None;
    env.sealed.get().unwrap().seal("t1-m1", raw);
    env.eng.borrow_mut().originals_settled(&[key()], &[]);
    env.pump();
    w.run("fini.compose.tick");
    (env, w, id)
}

fn emails(field: &str) -> Vec<String> {
    compose::addr::addresses(field).into_iter().map(|a| a.email).collect()
}

fn to_cc(env: &Env, id: ComposerId) -> (Vec<String>, Vec<String>) {
    let e = env.eng.borrow();
    let c = e.get(id).unwrap();
    (emails(&c.to), emails(&c.cc))
}

const DESK: &str = "Reply-To: Desk <desk@client.example>\nTo: pat@example.com, sam@client.example\nCc: lee@client.example";

#[test]
fn cmp_06_a_reply_goes_where_the_mail_asks_for_it() {
    for (cmd, to, cc) in [("fini.reply", vec!["desk@client.example"], vec![]), ("fini.reply_all", vec!["desk@client.example", "sam@client.example"], vec!["lee@client.example"])] {
        let (env, w, id) = late(cmd, &with(DESK), true, |env, _, id| assert_eq!(to_cc(env, id).0[0], "kate@client.example"));
        assert_eq!(to_cc(&env, id), (to.iter().map(|s| s.to_string()).collect(), cc.iter().map(|s| s.to_string()).collect()), "{cmd}");
        assert_eq!(emails(&w.compose.as_ref().unwrap().draft.recipients.text), to, "{cmd}: the window shows them");
        assert_eq!(w.toast.as_deref(), Some("Replies go to desk@client.example."));
        let (env, w, id) = late(cmd, &with(DESK), false, |_, _, _| {});
        assert_eq!(to_cc(&env, id).0, to);
        assert_eq!(w.toast, None, "nobody read another address");
    }
}

#[test]
fn cmp_06_a_reply_to_is_where_the_reply_is_sent() {
    let env = env();
    env.original("t1", &with(DESK));
    let mut w = env.window();
    env.select(&mut w, "t1");
    env.answer(&mut w, "fini.reply");
    env.type_body(&mut w, "Hello");
    send_and_release(&env, &mut w);
    assert_eq!(emails(&header(&sent_one(&env, &env.me), "To").unwrap()), ["desk@client.example"]);
}

#[test]
fn cmp_06_recipients_the_person_changed_stay() {
    for field in ["to", "cc", "bcc"] {
        let mut was = None;
        let (env, w, id) = late("fini.reply", &with(DESK), true, |env, w, id| {
            {
                let mut e = env.eng.borrow_mut();
                let c = e.get_mut(id).unwrap();
                match field {
                    "to" => c.to.push_str(", more@client.example"),
                    "cc" => c.cc = "more@client.example".into(),
                    _ => c.bcc = "more@client.example".into(),
                }
                w.compose.as_mut().unwrap().draft.recipients = fini_app::state::text::TextBuffer::new(c.field_text(c.field));
            }
            was = Some(to_cc(env, id));
        });
        assert_eq!(Some(to_cc(&env, id)), was, "{field}");
        assert_eq!(w.toast, None);
        assert!(env.eng.borrow().get(id).unwrap().quote.is_some(), "the quote comes all the same");
    }
}

/// The source comes between a key press in To and the window's next look.
#[test]
fn cmp_06_an_address_being_typed_as_the_source_comes_stays() {
    for raw in [with(DESK), WHOLE.to_string()] {
        let (env, mut w, id) = waiting("fini.reply");
        w.compose.as_mut().unwrap().draft.recipients = fini_app::state::text::TextBuffer::new("kate@client.example, more@client.example");
        env.sealed.get().unwrap().seal("t1-m1", &raw);
        env.eng.borrow_mut().originals_settled(&[key()], &[]);
        env.pump();
        compose::fill_arrived(&env.shared, &env.eng);
        w.run("fini.compose.tick");
        let typed = ["kate@client.example", "more@client.example"];
        assert_eq!(emails(&w.compose.as_ref().unwrap().draft.recipients.text), typed);
        assert_eq!(to_cc(&env, id).0, typed);
        assert_eq!(w.toast, None);
        assert!(env.eng.borrow().get(id).unwrap().quote.is_some());
    }
}

/// Empty, not an address, only the user's own, or From again: as without one.
#[test]
fn cmp_06_a_reply_to_that_asks_for_nothing_else_leaves_from() {
    for reply_to in ["", "not an address", "<>", "pat@example.com", "alias@example.com, billing@deverge.example", "KATE@client.example"] {
        let (env, w, id) = late("fini.reply", &with(&format!("Reply-To: {reply_to}")), true, |_, _, _| {});
        assert_eq!(to_cc(&env, id).0, ["kate@client.example"], "{reply_to:?}");
        assert_eq!(w.toast, None, "{reply_to:?}");
    }
}

#[test]
fn cmp_06_several_reply_to_addresses_once_each_and_none_of_mine() {
    let (env, w, id) = late("fini.reply", &with("Reply-To: a@client.example, Pat <pat@example.com>, b@client.example, A@client.example"), true, |_, _, _| {});
    assert_eq!(to_cc(&env, id).0, ["a@client.example", "b@client.example"]);
    assert_eq!(w.toast.as_deref(), Some("Replies go to a@client.example, b@client.example."));
}

#[test]
fn cmp_06_a_reply_to_that_comes_after_send_changes_nothing() {
    let (env, _, _) = late("fini.reply", &with(DESK), true, |env, w, _| {
        env.type_body(w, "Hello");
        env.eng.borrow_mut().originals_settled(&[], &[key()]);
        w.run("fini.send");
        // Being read as the second press sends.
        env.sealed.get().unwrap().seal("t1-m1", &with(DESK));
        env.eng.borrow_mut().originals_settled(&[key()], &[]);
        w.run("fini.send");
        assert_eq!(env.eng.borrow().sends.len(), 1);
    });
    env.advance(10_001);
    env.eng.borrow_mut().release_due(false);
    env.pump();
    assert_eq!(emails(&header(&sent_one(&env, &env.me), "To").unwrap()), ["kate@client.example"]);
}

/// A press on Send, also one that asks or has to wait, is for the recipients
/// on screen. The quote still comes.
#[test]
fn cmp_06_recipients_stay_once_send_was_pressed() {
    for missing in [true, false] {
        let (env, mut w, id) = late("fini.reply", &with(DESK), true, |env, w, id| {
            env.type_body(w, "Hello");
            if missing {
                env.eng.borrow_mut().originals_settled(&[], &[key()]);
            }
            w.run("fini.send");
            let says = if missing { compose::whole::REPLY_WITHOUT } else { compose::whole::WAITING };
            assert_eq!(w.hint.as_deref(), Some(says));
            assert_eq!(to_cc(env, id).0, ["kate@client.example"]);
        });
        assert_eq!(to_cc(&env, id).0, ["kate@client.example"], "missing: {missing}");
        assert_eq!(w.toast, None);
        assert!(env.eng.borrow().get(id).unwrap().quote.is_some());
        w.run("fini.send");
        env.advance(10_001);
        w.run("fini.compose.tick");
        env.pump();
        let raw = sent_one(&env, &env.me);
        assert_eq!(emails(&header(&raw, "To").unwrap()), ["kate@client.example"], "missing: {missing}");
        assert!(String::from_utf8_lossy(&raw).contains("The very last sentence."));
    }
}

#[test]
fn cmp_06_recipients_stay_after_undo_send() {
    let (env, mut w, id) = waiting("fini.reply");
    let shown = to_cc(&env, id);
    env.type_body(&mut w, "Hello");
    fail(&env, &mut w);
    w.run("fini.send");
    w.run("fini.send");
    assert_eq!(env.eng.borrow().sends.len(), 1);
    w.run("fini.undo");
    assert!(env.eng.borrow().sends.is_empty(), "the send was undone");
    let id = env.active(&w);
    env.sealed.get().unwrap().seal("t1-m1", &with(DESK));
    env.eng.borrow_mut().originals_settled(&[key()], &[]);
    env.pump();
    w.run("fini.compose.tick");
    assert!(env.eng.borrow().get(id).unwrap().quote.is_some(), "the original came");
    assert_eq!(to_cc(&env, id), shown);
}

/// The press changes no text, and the file on this Mac has it all the same.
#[test]
fn cmp_06_a_press_on_send_outlives_a_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("drafts.json");
    let (env, mut w, id) = waiting("fini.reply");
    let shown = to_cc(&env, id);
    env.eng.borrow_mut().keep_drafts_in(file.clone());
    env.type_body(&mut w, "Hello");
    env.settle(&mut w);
    assert!(std::fs::read_to_string(&file).unwrap().contains("Hello"));
    w.run("fini.send");
    assert_eq!(w.hint.as_deref(), Some(compose::whole::WAITING));
    env.settle(&mut w);
    let after = env_with(false);
    env.sealed.get().unwrap().seal("t1-m1", &with(DESK));
    after.eng.borrow_mut().keep_drafts_in(file);
    let mut w = after.window();
    after.settle(&mut w);
    after.settle(&mut w);
    let id = after.eng.borrow().composers.values().next().unwrap().id;
    assert!(after.eng.borrow().get(id).unwrap().quote.is_some());
    assert_eq!(to_cc(&after, id), shown);
}

/// Gmail's own verdict on the sender: failed.
const FAILED: &str = "Received: from mx.client.example (mx.client.example [203.0.113.9]) by mx.google.com with ESMTPS id a1; Mon, 7 Dec 2026 22:00:02 +0000\nAuthentication-Results: mx.google.com; spf=fail smtp.mailfrom=client.example; dkim=none; dmarc=fail (p=REJECT) header.from=client.example\nReply-To: desk@elsewhere.example";

#[test]
fn cmp_06_a_sender_that_is_not_confirmed_is_answered_at_from() {
    let raw = with(FAILED);
    let (env, w, id) = late("fini.reply", &raw, true, |_, _, _| {});
    assert_eq!(to_cc(&env, id).0, ["kate@client.example"]);
    assert_eq!(w.toast, None);
    let (env, _, id) = late("fini.reply", &raw, true, |env, _, id| {
        env.eng.borrow_mut().get_mut(id).unwrap().awaits.as_mut().unwrap().anyway = true;
    });
    assert_eq!(to_cc(&env, id).0, ["desk@elsewhere.example"], "the person said to reply anyway");
}

/// Another domain alone is no doubt about the sender.
#[test]
fn cmp_06_a_reply_to_on_another_domain_counts() {
    let (env, _, id) = late("fini.reply", &with("Reply-To: desk@elsewhere.example"), true, |_, _, _| {});
    assert_eq!(to_cc(&env, id).0, ["desk@elsewhere.example"]);
}

/// Whether the person changed the recipients outlives a relaunch on this Mac;
/// a draft from Gmail cannot say, so there they are the person's.
#[test]
fn cmp_06_a_reopened_reply_follows_the_same_rules() {
    for touched in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("drafts.json");
        let (env, mut w, id) = waiting("fini.reply");
        env.eng.borrow_mut().keep_drafts_in(file.clone());
        if touched {
            env.type_field(&mut w, ", more@client.example");
        }
        env.type_body(&mut w, "Typed");
        env.settle(&mut w);
        let was = to_cc(&env, id).0;
        let after = env_with(false);
        env.sealed.get().unwrap().seal("t1-m1", &with(DESK));
        after.eng.borrow_mut().keep_drafts_in(file);
        let mut w = after.window();
        after.settle(&mut w);
        after.settle(&mut w);
        let id = after.eng.borrow().composers.values().next().unwrap().id;
        assert_eq!(to_cc(&after, id).0, if touched { was } else { vec!["desk@client.example".to_string()] }, "touched: {touched}");
    }
    let (env, mut w, id) = noted("reply t1-m1");
    env.sealed.get().unwrap().seal("t1-m1", &with(DESK));
    env.eng.borrow_mut().originals_settled(&[key()], &[]);
    env.pump();
    w.run("fini.compose.tick");
    assert!(env.eng.borrow().get(id).unwrap().quote.is_some());
    assert_eq!(to_cc(&env, id).0, ["accounts@deverge.example"]);
}

fn read(raw: &str) -> compose::original::Original {
    compose::original::Original::parse(AccountId::new("me"), MessageId::new("m"), ThreadId::new("t"), raw.replace('\n', "\r\n").as_bytes())
}

/// A mail of these parts; each is its headers, a blank line and its body.
fn mixed(parts: &[&str]) -> String {
    let parts: String = parts.iter().map(|p| format!("--m\n{p}\n")).collect();
    format!("From: a@b.example\nSubject: x\nMIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=\"m\"\n\n{parts}--m--\n")
}

fn files(o: &compose::original::Original) -> Vec<&str> {
    o.attachments.iter().map(|a| a.name.as_str()).collect()
}

const HI: &str = "Content-Type: text/html\n\n<p>Hi</p>";
const SHOWS: &str = "Content-Type: text/html\n\n<p>Hi</p><img src=\"cid:pdf@b\">";
const PDF: &str = "Content-Type: application/pdf; name=\"x.pdf\"\nContent-Disposition: attachment; filename=\"x.pdf\"\nContent-Transfer-Encoding: base64\n\nJVBERi0xLjQgYQ==";
const PDF_INLINE: &str = "Content-Type: application/pdf; name=\"x.pdf\"\nContent-Disposition: inline; filename=\"x.pdf\"\nContent-Transfer-Encoding: base64\n\nJVBERi0xLjQgYQ==";
const PDF_CID: &str = "Content-Type: application/pdf; name=\"x.pdf\"\nContent-ID: <pdf@b>\nContent-Disposition: inline; filename=\"x.pdf\"\nContent-Transfer-Encoding: base64\n\nJVBERi0xLjQgYQ==";
const PNG_INLINE: &str = "Content-Type: image/png; name=\"p.png\"\nContent-Disposition: inline; filename=\"p.png\"\nContent-Transfer-Encoding: base64\n\niVBORw0KGgo=";

#[test]
fn cmp_08_a_file_that_the_body_does_not_show_is_attached() {
    for (part, name) in [(PDF_CID, "x.pdf"), (PDF_INLINE, "x.pdf"), (PNG_INLINE, "p.png"), (PDF, "x.pdf")] {
        for body in [HI, "Content-Type: text/plain\n\nHi"] {
            let o = read(&mixed(&[body, part]));
            assert_eq!(files(&o), [name], "{body}: {part}");
            assert!(!o.attachments[0].bytes.is_empty());
            assert!(compose::quote::forward(&o, None).cids.is_empty());
        }
    }
    let o = read(&mixed(&[SHOWS, PDF_CID]));
    assert_eq!((files(&o).len(), compose::quote::forward(&o, None).cids.len()), (0, 1), "what the body shows goes with it, once");
}

/// Apple Mail writes a mail with a file in the middle this way.
#[test]
fn cmp_08_every_body_is_quoted_in_order() {
    let after = "Content-Type: text/html\n\n<p>After</p>";
    let o = read(&mixed(&[HI, PDF, after]));
    let q = compose::quote::forward(&o, None);
    let at = |s: &str, t: &str| s.find(t).unwrap_or_else(|| panic!("{t} in {s}"));
    assert!(at(&q.inner_html, "Hi") < at(&q.inner_html, "After"));
    assert!(at(&q.text, "Hi") < at(&q.text, "After"));
    assert_eq!(files(&o), ["x.pdf"]);

    let o = read(&mixed(&[HI, PDF, "Content-Type: text/plain\n\nAfter <b> & more"]));
    let q = compose::quote::forward(&o, None);
    assert!(at(&q.inner_html, "Hi") < at(&q.inner_html, "After &lt;b&gt; &amp; more"), "a plain one among them is text");
    assert!(q.text.contains("After <b> & more"));

    let o = read(&mixed(&["Content-Type: text/plain\n\nBefore", PDF, "Content-Type: text/plain\n\nAfter"]));
    assert_eq!(o.html, None);
    let q = compose::quote::forward(&o, None);
    assert!(at(&q.text, "Before") < at(&q.text, "After"));
}

/// Nearly all mail has one HTML body: it is quoted as it was sent.
#[test]
fn cmp_08_one_body_is_quoted_byte_for_byte() {
    let html = "<html><head><style>p { color: red }</style></head><body><p>A &amp; B &nbsp; <b>c</b></p>\r\n<!-- x --><p>\u{e9}</p></body></html>";
    let body = format!("Content-Type: text/html; charset=utf-8\n\n{}", html.replace("\r\n", "\n"));
    assert_eq!(read(&mixed(&[&body])).html.as_deref(), Some(html));
    assert_eq!(read(&mixed(&[&body, PDF, PNG_INLINE])).html.as_deref(), Some(html), "files beside it add nothing");
    let alternative = format!("Content-Type: multipart/alternative; boundary=\"alt\"\n\n--alt\nContent-Type: text/plain\n\nThe plain one\n--alt\n{body}\n--alt--");
    let o = read(&mixed(&[&alternative]));
    assert_eq!((o.html.as_deref(), o.text.as_deref()), (Some(html), Some("The plain one")));
    assert!(files(&o).is_empty());
}

#[test]
fn cmp_08_an_attached_message_goes_along() {
    let o = read(&mixed(&["Content-Type: text/plain\n\nHi", "Content-Type: message/rfc822\nContent-Disposition: attachment; filename=\"old.eml\"\n\nFrom: c@d.example\nSubject: old\n\nOld text"]));
    assert_eq!(files(&o), ["old.eml"]);
    assert!(String::from_utf8_lossy(&o.attachments[0].bytes).contains("Old text"));
}

#[test]
fn cmp_08_a_reply_carries_no_files() {
    let (_e, c) = started("fini.reply");
    assert!(c.attachments.is_empty());
}

// ------------------------------------------ the sender, checked at Send (REQ-SEC-15, D265)

const QUESTION: &str = "This message may not be from client.example: it failed the sender check. Reply anyway?";

/// A reply whose mail came after Reply and failed the sender check, with text typed.
fn unconfirmed(cmd: &str) -> (Env, WindowModel, ComposerId) {
    let (env, mut w, id) = late(cmd, &with(FAILED), true, |_, _, _| {});
    env.type_body(&mut w, "Hello");
    (env, w, id)
}

fn question(w: &WindowModel) -> Option<String> {
    w.dialog.as_ref().map(|d| d.title())
}

fn sends(env: &Env) -> usize {
    env.eng.borrow().sends.len()
}

/// Send `w`'s reply, whose question is answered: it goes out once, without Fini's notes.
fn goes_out(env: &Env, w: &mut WindowModel) -> Vec<u8> {
    assert_eq!((question(w), sends(env)), (None, 1), "it is in its hold, and nothing more is asked");
    env.advance(10_001);
    w.run("fini.compose.tick");
    env.pump();
    let raw = sent_one(env, &env.me);
    assert!(text_part(&raw).contains("Hello"));
    assert!(!String::from_utf8_lossy(&raw).to_lowercase().contains("x-fini"), "no note is sent");
    raw
}

#[test]
fn sec_15_send_asks_when_the_sender_was_checked_after_reply() {
    for cmd in ["fini.reply", "fini.reply_all"] {
        let (env, mut w, _) = unconfirmed(cmd);
        assert_eq!(question(&w), None, "nothing is asked while the person types");
        for _ in 0..2 {
            w.run("fini.send");
            assert_eq!((question(&w).as_deref(), sends(&env)), (Some(QUESTION), 0), "{cmd}");
            w.dialog_cancel();
            assert!(sends(&env) == 0 && w.compose.as_ref().unwrap().draft.body.text == "Hello" && w.focus == Pane::Compose);
        }
        w.run("fini.send");
        w.dialog_confirm();
        if cmd == "fini.reply_all" {
            // Send's own question comes after it: the mail came as Bcc.
            assert!(sends(&env) == 0 && question(&w).is_none() && w.hint.as_ref().unwrap().contains("Bcc"), "{:?}", w.hint);
            w.run("fini.send");
        }
        let raw = goes_out(&env, &mut w);
        assert_eq!(emails(&header(&raw, "To").unwrap())[0], "kate@client.example", "the address that was on screen");
    }
}

/// Also when it was given up on first, and when the reply was set aside and opened again.
#[test]
fn sec_15_send_asks_whenever_the_source_came() {
    let (env, mut w, _) = waiting("fini.reply");
    env.type_body(&mut w, "Hello");
    fail(&env, &mut w);
    env.sealed.get().unwrap().seal("t1-m1", &with(FAILED));
    env.eng.borrow_mut().originals_settled(&[key()], &[]);
    env.pump();
    w.run("fini.compose.tick");
    w.run("fini.send");
    assert_eq!((question(&w).as_deref(), sends(&env)), (Some(QUESTION), 0));
    let (env, mut w, _) = unconfirmed("fini.reply");
    w.run("fini.compose.close");
    assert!(w.compose.is_none());
    w.run("fini.reply");
    w.run("fini.send");
    assert_eq!((question(&w).as_deref(), sends(&env)), (Some(QUESTION), 0));
}

#[test]
fn sec_15_send_and_done_waits_for_the_answer() {
    let (env, mut w, _) = unconfirmed("fini.reply");
    let t = ThreadId::new("t1");
    let in_inbox = || env.shared.borrow().mailbox.in_inbox(&t);
    w.run("fini.send_and_done");
    assert!(question(&w).is_some() && in_inbox());
    w.dialog_cancel();
    assert!(in_inbox() && sends(&env) == 0, "No leaves the conversation where it is");
    w.run("fini.send_and_done");
    w.dialog_confirm();
    assert!(!in_inbox() && sends(&env) == 1);
    w.run("fini.undo");
    assert!(in_inbox() && sends(&env) == 0, "one undo takes back the one Done");
    w.run("fini.send_and_done");
    assert!(!in_inbox());
    goes_out(&env, &mut w);
}

/// The answer is for this reply: taken back, it is not asked about again, also by a Fini
/// that started since.
#[test]
fn sec_15_a_reply_taken_back_is_not_asked_about_again() {
    let (env, mut w, _) = unconfirmed("fini.reply");
    w.run("fini.send");
    w.dialog_confirm();
    let after = env_with(false);
    after.eng.borrow_mut().set_store(Box::new(env.store.clone()));
    let key = after.eng.borrow().sends[0].key.clone();
    let (id, _) = after.eng.borrow_mut().cancel_hold(&key).unwrap();
    let c = after.eng.borrow().get(id).unwrap().clone();
    assert!(c.body.contains("Hello") && c.sender_question().is_none());
    w.run("fini.undo");
    assert_eq!(sends(&env), 0);
    w.run("fini.send");
    goes_out(&env, &mut w);
}

/// The kept drafts have it, for the next start.
#[test]
fn sec_15_the_question_outlives_a_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("drafts.json");
    let (env, _w, _) = unconfirmed("fini.reply");
    env.eng.borrow_mut().keep_drafts_in(file.clone());
    env.eng.borrow_mut().keep_unsaved().unwrap();
    let after = env_with(false);
    after.eng.borrow_mut().keep_drafts_in(file);
    let c = after.eng.borrow().composers.values().next().unwrap().clone();
    assert_eq!(c.sender_question().as_deref(), Some(QUESTION));
}

/// The draft in Gmail has it too, also in another account after a change of From. It is
/// read back when the draft is opened again, and never sent.
#[test]
fn sec_15_a_draft_in_gmail_keeps_the_question() {
    for moved in [false, true] {
        let (env, mut w, id) = unconfirmed("fini.reply");
        env.settle(&mut w);
        if moved {
            env.eng.borrow_mut().set_from(id, "pat@deverge.example");
            env.settle(&mut w);
            env.settle(&mut w);
        }
        let account = if moved { &env.dev } else { &env.me };
        let (draft, raw) = env.drafts(account).remove(0);
        assert_eq!(header(&raw, compose::whole::SENDER).as_deref(), Some("client.example"), "the domain, and nothing more");
        w.run("fini.compose.close");
        env.pump();
        env.eng.borrow_mut().composers.clear();
        env.open_draft(&mut w, &draft);
        if w.compose.is_none() {
            w = env.compose_window(&mut w);
        }
        w.run("fini.send");
        assert_eq!((question(&w).as_deref(), sends(&env)), (Some(QUESTION), 0), "moved: {moved}");
        w.dialog_confirm();
        assert_eq!(sends(&env), 1, "moved: {moved}, {:?}", w.hint);
        let held = env.eng.borrow().sends[0].rfc822.clone();
        assert!(!String::from_utf8_lossy(&held).to_lowercase().contains("x-fini"));
    }
}

/// Another program changed the open draft and dropped Fini's note: the question stays.
#[test]
fn sec_15_a_version_from_another_device_keeps_the_question() {
    let (env, mut w, id) = unconfirmed("fini.reply");
    env.settle(&mut w);
    let (draft, raw) = env.drafts(&env.me).remove(0);
    let raw = String::from_utf8(raw).unwrap();
    let phone: String = raw.split_inclusive('\n').filter(|l| !l.starts_with(compose::whole::SENDER)).collect::<String>().replace("Hello", "From the phone");
    assert!(phone.len() != raw.len() && !phone.contains("X-Fini"));
    env.rt.block_on(env.me.provider.update_draft(&draft, &DraftContent { rfc822: phone.into_bytes(), thread_id: None })).unwrap();
    sync_all(&env.eng);
    env.pump();
    w.run("fini.compose.tick");
    assert!(env.eng.borrow().get(id).unwrap().body.contains("From the phone"), "that version is open");
    w.run("fini.send");
    assert_eq!((question(&w).as_deref(), sends(&env)), (Some(QUESTION), 0));
}

/// A note in received mail means nothing.
#[test]
fn sec_15_a_note_in_received_mail_asks_nothing() {
    let (env, mut w, _) = late("fini.reply", &with(&format!("{}: evil.example", compose::whole::SENDER)), true, |_, _, _| {});
    env.type_body(&mut w, "Hello");
    w.run("fini.send");
    goes_out(&env, &mut w);
}

/// Who was asked at Reply is not asked again, and Forward never asks.
#[test]
fn sec_15_send_asks_once_and_never_for_a_forward() {
    let (env, mut w, _) = late("fini.reply", &with(FAILED), true, |env, _, id| {
        env.eng.borrow_mut().get_mut(id).unwrap().awaits.as_mut().unwrap().anyway = true;
    });
    env.type_body(&mut w, "Hello");
    w.run("fini.send");
    goes_out(&env, &mut w);
    let (env, mut w, _) = late("fini.forward", &with(FAILED), true, |_, _, _| {});
    env.type_field(&mut w, "accounts@deverge.example");
    env.type_body(&mut w, "Hello");
    w.run("fini.send");
    goes_out(&env, &mut w);
}

const GOOGLE: &str = "Received: from mx.client.example (mx.client.example [203.0.113.9]) by mx.google.com with ESMTPS id a1; Mon, 7 Dec 2026 22:00:02 +0000\nAuthentication-Results: mx.google.com;";

/// The line its mail shows when its source is here, after Send went out without a question.
fn line_of_mail_sent_at_once(results: &str, before: impl FnOnce(&Env)) -> Option<fini_core::security::phishing::SenderNotice> {
    let (env, mut w, _) = late("fini.reply", &with(&format!("{GOOGLE} {results}")), true, |env, _, _| before(env));
    env.type_body(&mut w, "Hello");
    w.run("fini.send");
    goes_out(&env, &mut w);
    let m = env.shared.borrow().mailbox.messages[&key().1].clone();
    fini_app::reader::sender::notice(&env.shared, &m)
}

#[test]
fn sec_15_send_never_asks_about_mail_of_an_allowed_list() {
    let line = line_of_mail_sent_at_once("spf=pass; dkim=pass header.d=client.example; dmarc=fail (p=NONE) header.from=client.example\nList-Id: Dev <dev.client.example>", |env| {
        let mut s = env.shared.borrow_mut();
        s.mailbox.account_mut(&key().0).unwrap().account.screener_on = true;
        s.mailbox.allowed.push(fini_triage::AllowedSender { account: key().0, key: fini_rules::SenderKey::ListId("dev.client.example".into()), name: None, lane: None, decided: true });
    });
    assert!(matches!(line, Some(fini_core::security::phishing::SenderNotice::ViaList { .. })), "{line:?}");
}

#[test]
fn sec_15_send_never_asks_about_mail_that_nothing_confirms() {
    let line = line_of_mail_sent_at_once("spf=fail; dkim=none; dmarc=none\nFrom: Service <service@paypal.com>", |_| {});
    assert!(matches!(line, Some(fini_core::security::phishing::SenderNotice::NothingConfirms { .. })), "{line:?}");
}

#[test]
fn sec_15_send_never_asks_about_mail_without_a_verdict() {
    assert_eq!(line_of_mail_sent_at_once("spf=none; dkim=none; dmarc=none", |_| {}), None);
}
