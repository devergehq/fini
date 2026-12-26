//! Selection identity (D162): the row the cursor is on is the thread the
//! reader shows and the thread R, A and F answer, in every list and tab.
//!
//! The fixture is built so that each list's order differs from the
//! unfiltered list it is cut from: the Unread filter from the whole list
//! (D169), Important/Other from the Inbox, a label from All Mail, and
//! the critical band leads every inbox view. A row index read against the
//! wrong list shows a different thread here, as it did in 0.1.12's
//! Notifications › Unimportant, a cut the Unread filter now makes.

use fini_app::compose::{self, EngineRef};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::{Mailbox, View};
use fini_app::views::main::model::{Request, Shared, SharedRef, WindowModel};
use fini_core::class::MailClass::{Critical, Important, Marketing, Notification};
use fini_core::ids::{AccountId, ThreadId};
use fini_core::label::Label;
use fini_core::HumanCaller;
use std::cell::RefCell;
use std::rc::Rc;

fn mailbox() -> Mailbox {
    let imp = [Label::Important];
    let work = [Label::User("Work".into())];
    // Threads are added oldest first; the lists sort newest first.
    Builder::default()
        .account("me", "ME", "pat@example.com")
        .account("dev", "DEV", "pat@deverge.example")
        .thread("me", "t-kate", "Kate Client", "Invoice 42", Important, &work)
        .thread("dev", "t-run", "GitHub", "Run failed: CI on main", Notification, &imp)
        .thread("me", "t-apple", "Apple Store", "E-invoice for your order", Notification, &[])
        .thread("dev", "t-sale", "Shop", "Big sale ends tonight", Marketing, &[])
        .thread("me", "t-linear", "Linear", "Nathan changed status to Done for [PN-188]", Notification, &imp)
        .thread("dev", "t-court", "Court Registry", "Hearing listed tomorrow", Critical, &[])
        .thread("me", "t-jobs", "LinkedIn Job Alerts", "Software Engineer job at Kraken", Notification, &[])
        .thread("dev", "t-sam", "Sam Vendor", "Contract", Important, &work)
        .thread("me", "t-teams", "Matthew Allan in Teams", "Matthew sent a message", Notification, &imp)
        .thread("dev", "t-fire", "Fred from Fireflies.ai", "Fireflies was denied entry", Notification, &[])
        .thread("me", "t-news", "Weekly News", "This week in Rust", Marketing, &work)
        // Read notifications, so the Unread filter cuts the list (D169).
        .without("t-run", &[Label::Unread])
        .without("t-linear", &[Label::Unread])
        .without("t-teams", &[Label::Unread])
        .build()
}

struct Env {
    shared: SharedRef,
    eng: EngineRef,
}

fn env() -> Env {
    let _ = HumanCaller::for_tests();
    compose::install_human(HumanCaller::for_tests());
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mailbox(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    let eng = compose::engine(&shared);
    eng.borrow_mut().sync_accounts(&shared.borrow().mailbox.accounts);
    Env { shared, eng }
}

impl Env {
    fn window(&self) -> WindowModel {
        let mut w = WindowModel::new(self.shared.clone(), WindowKind::Viewer);
        w.width = 1300.0;
        w.height = 800.0;
        w
    }
}

/// Every list and tab the matrix covers, with how to put a window on it.
fn lists() -> Vec<(&'static str, Box<dyn Fn(&mut WindowModel)>)> {
    let view = |v: View| -> Box<dyn Fn(&mut WindowModel)> { Box::new(move |w: &mut WindowModel| w.go(v.clone())) };
    vec![
        ("Inbox", view(View::Inbox)),
        ("Important", view(View::Important)),
        ("Other", view(View::Other)),
        ("Notifications", view(View::Notifications)),
        (
            "Notifications › Unread",
            Box::new(|w: &mut WindowModel| {
                w.go(View::Notifications);
                w.set_unread_only(true);
            }),
        ),
        ("Marketing", view(View::Marketing)),
        ("Critical", view(View::Critical)),
        ("Label Work (me)", view(View::Folder { account: AccountId::new("me"), folder: "Work".into() })),
        ("Search invoice", view(View::Search("invoice".into()))),
        ("All Mail", view(View::AllMail)),
        (
            "Inbox, ME only",
            Box::new(|w: &mut WindowModel| {
                w.go(View::Inbox);
                w.filter = vec![AccountId::new("me")];
            }),
        ),
    ]
}

fn row_ids(w: &WindowModel) -> Vec<ThreadId> {
    w.rows().into_iter().map(|r| r.thread).collect()
}

/// The fixture makes the filtered and unfiltered orders differ where the
/// matrix needs them to, so an index into the wrong list is caught.
#[test]
fn sel_00_fixture_lists_differ_from_their_source() {
    let env = env();
    let mut w = env.window();
    w.go(View::Notifications);
    w.set_unread_only(true);
    let quiet = row_ids(&w);
    let all = env.shared.borrow().mailbox.rows(&View::Notifications, &[]).into_iter().map(|r| r.thread).collect::<Vec<_>>();
    assert_ne!(quiet, all, "Unread is a cut of all notifications");
    assert!(quiet.len() >= 3 && quiet.iter().enumerate().any(|(i, t)| all.get(i) != Some(t)));
    // The critical band leads every inbox view.
    w.go(View::Important);
    assert!(w.rows()[0].critical_band);
}

/// Clicking any row, or moving the cursor onto it, shows that row's thread.
#[test]
fn sel_01_click_and_cursor_show_that_rows_thread_in_every_list() {
    let env = env();
    for (name, open) in lists() {
        let mut w = env.window();
        open(&mut w);
        let ids = row_ids(&w);
        assert!(!ids.is_empty(), "{name}: the fixture puts rows in it");
        for (i, id) in ids.iter().enumerate() {
            w.click_row(i, false);
            assert_eq!(w.focused_thread().as_ref(), Some(id), "{name}: click on row {i}");
            w.run("fini.open");
            assert_eq!(w.focused_thread().as_ref(), Some(id), "{name}: open row {i}");
            assert_eq!(w.targets(), vec![id.clone()], "{name}: actions target row {i}");
            // A double-click opens the row's thread in its own window.
            w.requests.clear();
            w.click_row(i, false);
            w.run("fini.open_in_window");
            assert!(matches!(w.requests.last(), Some(Request::OpenThread(t)) if t == id), "{name}: double-click row {i}");
        }
        // j / k walk the same list.
        w.click_row(0, false);
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(w.focused_thread().as_ref(), Some(id), "{name}: cursor on row {i}");
            w.run("fini.next");
        }
        for (i, id) in ids.iter().enumerate().rev() {
            assert_eq!(w.focused_thread().as_ref(), Some(id), "{name}: cursor back on row {i}");
            w.run("fini.previous");
        }
    }
}

fn composer(env: &Env, w: &WindowModel) -> fini_app::compose::composer::Composer {
    let host = w.compose.as_ref().expect("a composer opened");
    let e = env.eng.borrow();
    let id = *e.hosts.get(&host.draft.id).expect("the composer is hosted");
    e.get(id).expect("composer").clone()
}

/// R, A and F answer the thread that is shown: recipients, subject and the
/// In-Reply-To / References headers all come from it.
#[test]
fn sel_02_reply_all_forward_prefill_from_the_shown_thread_in_every_list() {
    let env = env();
    for (name, open) in lists() {
        let mut w = env.window();
        open(&mut w);
        let ids = row_ids(&w);
        for (i, id) in ids.iter().enumerate() {
            let msg = env.shared.borrow().mailbox.latest(id).cloned().expect("message");
            for cmd in ["fini.reply", "fini.reply_all", "fini.forward"] {
                w.click_row(i, false);
                w.run("fini.open");
                assert!(w.run(cmd), "{name}: {cmd} on row {i}");
                let c = composer(&env, &w);
                let ctx = format!("{name}: {cmd} on row {i} ({id})");
                assert_eq!(c.reply_thread.as_ref(), Some(id), "{ctx}: composer thread");
                assert_eq!(w.compose.as_ref().unwrap().draft.reply_to.as_ref(), Some(id), "{ctx}: inline under the thread");
                let rfc = msg.rfc822_id.clone().unwrap();
                assert_eq!(c.in_reply_to.as_deref(), Some(rfc.as_str()), "{ctx}: In-Reply-To");
                assert!(c.references.contains(&rfc), "{ctx}: References");
                if cmd == "fini.forward" {
                    assert_eq!(c.subject, format!("Fwd: {}", msg.subject), "{ctx}: subject");
                } else {
                    assert_eq!(c.subject, format!("Re: {}", msg.subject), "{ctx}: subject");
                    assert!(c.to.contains(&msg.from.email), "{ctx}: To {:?} has {}", c.to, msg.from.email);
                }
                w.run("fini.compose.discard");
                assert!(w.compose.is_none(), "{ctx}: discarded");
            }
        }
    }
}

/// 0.1.12's report, as a case of its own: Notifications › Unimportant, the
/// Apple row selected, the reader showed LinkedIn and R answered Linear.
/// The same cut is now Notifications › Unread (D169).
#[test]
fn sel_03_unread_filter_apple_row_is_apple() {
    let env = env();
    let mut w = env.window();
    w.go(View::Notifications);
    w.set_unread_only(true);
    let i = w.rows().iter().position(|r| r.thread.as_str() == "t-apple").expect("Apple is unread");
    w.click_row(i, false);
    assert_eq!(w.focused_thread(), Some(ThreadId::new("t-apple")));
    w.run("fini.reply");
    let c = composer(&env, &w);
    assert_eq!(c.subject, "Re: E-invoice for your order");
}

/// The cursor holds its thread, not its position: mail arriving above it,
/// or a tab switch, never swaps the thread under the reader.
#[test]
fn sel_04_cursor_keeps_its_thread_when_the_list_changes() {
    let env = env();
    let mut w = env.window();
    w.go(View::Notifications);
    w.set_unread_only(true);
    let i = w.rows().iter().position(|r| r.thread.as_str() == "t-apple").unwrap();
    w.click_row(i, false);
    // A new notification lands at the top of the list.
    {
        let mut s = env.shared.borrow_mut();
        let extra = Builder::default()
            .account("me", "ME", "pat@example.com")
            .thread("me", "t-new", "New Sender", "Just arrived", Notification, &[])
            .at("t-new", i64::MAX / 2)
            .build();
        let t = extra.threads[0].clone();
        let m = extra.messages.values().next().unwrap().clone();
        s.mailbox.threads.push(t);
        s.mailbox.messages.insert(m.id.clone(), m);
        s.mailbox.reindex();
    }
    assert_eq!(w.rows()[1].thread.as_str(), "t-new", "the new row is above the cursor (after the band)");
    assert_eq!(w.focused_thread(), Some(ThreadId::new("t-apple")), "the reader stays on Apple");
    // k moves from Apple, not from the position Apple had.
    let rows = w.rows();
    let at = rows.iter().position(|r| r.thread.as_str() == "t-apple").unwrap();
    w.run("fini.previous");
    assert_eq!(w.focused_thread(), Some(rows[at - 1].thread.clone()), "k moves up from Apple");
    assert_eq!(w.cursor, at - 1, "the highlighted row is the reader's row");
}

/// Gmail sends snippets HTML-escaped. They are decoded once, where a cached
/// message becomes the app's message, so the list shows `Haven't`, not
/// `Haven&#39;t` (0.1.12's Notifications list).
#[test]
fn sel_05_snippet_entities_are_decoded_once_at_ingest() {
    use fini_app::integration::item::message_of;
    use fini_app::state::text::decode_entities;
    use fini_provider::model::{MailboxShape, Memberships, MessageMeta};
    let meta = MessageMeta {
        provider_message_id: "m".into(),
        provider_thread_id: "th".into(),
        rfc822_message_id: Some("<m@example.com>".into()),
        mailboxes: Memberships::from_ids(MailboxShape::Label, ["INBOX"]).unwrap(),
        from: None,
        to: vec![],
        cc: vec![],
        delivered_to: vec![],
        subject: Some("Claude's notes & more".into()),
        snippet: "Haven&#39;t told the team. Q&amp;A &lt;today&gt; &quot;soon&quot; Patrick D&#39;Orival &#x2014; AT&T &bogus; 5 &lt 6".into(),
        internal_date_ms: 0,
    };
    let m = message_of(&AccountId::new("me"), &meta, &Default::default());
    assert_eq!(m.snippet, "Haven't told the team. Q&A <today> \"soon\" Patrick D'Orival — AT&T &bogus; 5 &lt 6");
    // The subject is a header, not escaped: it is left exactly as sent.
    assert_eq!(m.subject, "Claude's notes & more");
    // Once only: an escaped ampersand stays one level escaped.
    assert_eq!(decode_entities("&amp;#39;"), "&#39;");
    assert_eq!(decode_entities("plain text"), "plain text");
}

/// What a window asks to put on the clipboard for Copy on `threads`.
fn copied(w: &mut WindowModel, threads: &[&str]) -> Option<String> {
    w.selection = threads.iter().map(|t| ThreadId::new(*t)).collect();
    w.requests.clear();
    w.run("fini.copy_thread");
    w.requests.iter().find_map(|r| if let Request::Copy(t) = r { Some(t.clone()) } else { None })
}

/// Copy on a conversation: subject, sender and Gmail link, a line each
/// (REQ-MNU-24). The link names the conversation's own account.
#[test]
fn mnu_24_copy_puts_subject_sender_and_gmail_link_on_three_lines() {
    let env = env();
    let mut w = env.window();
    w.go(View::AllMail);
    let from = env.shared.borrow().mailbox.latest(&ThreadId::new("t-sam")).unwrap().from.email.clone();
    w.cursor = row_ids(&w).iter().position(|t| t.as_str() == "t-sam").unwrap();
    let want = format!("Contract\nSam Vendor <{from}>\nhttps://mail.google.com/mail/?authuser=pat%40deverge.example#all/t-sam");
    assert_eq!(copied(&mut w, &[]), Some(want), "the cursor's conversation");
}

/// Several selected: in the order the list shows them, a blank line between.
#[test]
fn mnu_24_copy_of_several_keeps_the_lists_order_with_a_blank_line_between() {
    let env = env();
    let mut w = env.window();
    w.go(View::AllMail);
    let picked = ["t-apple", "t-kate", "t-sam"];
    let shown: Vec<String> = row_ids(&w).iter().map(|t| t.to_string()).filter(|t| picked.contains(&t.as_str())).collect();
    assert_ne!(shown, picked, "the list's order is not the ids' order");
    let text = copied(&mut w, &picked).unwrap();
    let blocks: Vec<&str> = text.split("\n\n").collect();
    assert_eq!(blocks.len(), 3, "{text}");
    for (b, id) in blocks.iter().zip(&shown) {
        assert_eq!(b.lines().count(), 3, "{b}");
        assert!(b.ends_with(&format!("#all/{id}")), "{id}: {b}");
    }
}

/// A subject or name with line breaks stays on its line; a missing name is the
/// address alone; no subject says so; an account that is not Gmail has no link.
#[test]
fn mnu_24_copy_keeps_each_part_on_its_own_line() {
    let env = env();
    let id = ThreadId::new("t-sam");
    {
        let mut s = env.shared.borrow_mut();
        let m = s.mailbox.latest(&id).unwrap().id.clone();
        s.mailbox.messages.get_mut(&m).unwrap().from = fini_core::Address::new(Some("Sam\r\nVendor"), "sam@vendor.example");
        s.mailbox.threads.iter_mut().find(|t| t.id == id).unwrap().subject = " Contract\n\tdraft ".into();
        s.mailbox.account_mut(&AccountId::new("dev")).unwrap().account.email = "pat+work@deverge.example".into();
    }
    let mut w = env.window();
    w.go(View::AllMail);
    assert_eq!(
        copied(&mut w, &["t-sam"]).as_deref(),
        Some("Contract draft\nSam Vendor <sam@vendor.example>\nhttps://mail.google.com/mail/?authuser=pat%2Bwork%40deverge.example#all/t-sam")
    );
    {
        let mut s = env.shared.borrow_mut();
        let m = s.mailbox.latest(&id).unwrap().id.clone();
        s.mailbox.messages.get_mut(&m).unwrap().from = fini_core::Address::new(None, "sam@vendor.example");
        s.mailbox.threads.iter_mut().find(|t| t.id == id).unwrap().subject = "".into();
        s.mailbox.account_mut(&AccountId::new("dev")).unwrap().account.provider = fini_core::account::ProviderKind::Imap;
    }
    assert_eq!(copied(&mut w, &["t-sam"]).as_deref(), Some("(no subject)\nsam@vendor.example"));
}
