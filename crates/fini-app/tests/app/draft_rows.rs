//! What a conversation shows of itself where the person's own draft is newer
//! than its mail (decisions.md D244): the mail's name and text beside the
//! draft marker, the same wherever the row is drawn, spoken, marked or titled.

use fini_app::app;
use fini_app::inbox::present::{self, Line};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::{ReaderPosition, WindowKind};
use fini_app::state::mailbox::{Mailbox, View};
use fini_app::theme::Density;
use fini_app::views::main::model::{Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, ThreadId};
use fini_core::label::Label;
use gpui::{px, size, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;

const NOW: i64 = 1_796_942_460_000;
const MIN: i64 = 60_000;
const LONG: &str = "What the person has written so far is long enough to need more than one line of the preview in a list as narrow as this one, whatever the font is.";

/// One conversation: Sam's mail of a year ago (`sams`), and the person's own
/// newest message with `mine`'s label, a minute old.
fn mailbox(sams: bool, mine: Option<Label>, class: MailClass, also: &[Label]) -> Mailbox {
    let b = Builder::default().account("a", "A", "me@a.example");
    let long_ago = NOW - 400 * 24 * 60 * MIN;
    let b = match (&mine, sams) {
        (Some(_), true) => b.thread("a", "t", "Me", "Papers", class, also).snippet("t", LONG).from_addr("t", "me@a.example").at("t", NOW - MIN).earlier("t", 1, "Sam Vendor", "sam@vendor.example", "The zebra.", long_ago),
        (Some(_), false) => b.thread("a", "t", "Me", "Papers", class, also).snippet("t", LONG).from_addr("t", "me@a.example").at("t", NOW - MIN),
        (None, _) => b.thread("a", "t", "Sam Vendor", "Papers", class, also).snippet("t", "The zebra.").from_addr("t", "sam@vendor.example").at("t", long_ago),
    };
    let mut mb = b.build();
    for m in mb.messages.values_mut() {
        m.labels.remove(&Label::Unread);
        if let Some(l) = mine.as_ref().filter(|_| m.from.email == "me@a.example") {
            m.labels = [l.clone()].into();
        }
    }
    mb
}

/// What the window shows of the conversation. The widths and the height are
/// the drawn texts': another name or text has another one.
#[derive(Debug, PartialEq)]
struct Shown {
    sender: Option<f32>,
    snippet: Option<f32>,
    time: Option<f32>,
    /// The rows as VoiceOver reads them, the band's too.
    spoken: Vec<String>,
    /// The rows as plain data: sender and snippet.
    plain: Vec<(String, String)>,
    marked: Vec<std::ops::Range<usize>>,
}

struct Win<'a> {
    view: gpui::Entity<MainView>,
    shared: SharedRef,
    vcx: &'a mut VisualTestContext,
}

fn labels(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) if s.contains("Papers") => out.push(s.clone()),
        serde_json::Value::Object(o) => o.values().for_each(|x| labels(x, out)),
        serde_json::Value::Array(a) => a.iter().for_each(|x| labels(x, out)),
        _ => {}
    }
}

fn open(cx: &mut TestAppContext) -> Win<'_> {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(Builder::default().account("a", "A", "me@a.example").build(), Keymap::defaults(Platform::Mac, Preset::Fini))));
    shared.borrow_mut().settings.density = Density::Roomy;
    let (s1, s2) = (shared.clone(), shared.clone());
    cx.update(|cx| app::init(cx, s1));
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s2, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(900.)));
    vcx.simulate_accessibility_activation();
    Win { view, shared, vcx }
}

impl Win<'_> {
    fn go(&mut self, mb: Mailbox, view: View) {
        self.shared.borrow_mut().mailbox = mb;
        self.view.update(self.vcx, |v, cx| {
            v.model.go(view);
            cx.notify();
        });
        self.vcx.run_until_parked();
    }

    fn shown(&mut self, mb: Mailbox, view: View) -> Shown {
        self.go(mb, view);
        let mut spoken = vec![];
        let json = self.vcx.update(|w, _| w.debug_a11y_tree_json()).expect("a11y tree");
        labels(&serde_json::from_str(&json).unwrap(), &mut spoken);
        let (plain, marked) = self.view.update(self.vcx, |v, _| {
            v.model.highlight = vec!["zebra".into()];
            let rows = present::lines(&v.model).into_iter().filter_map(|l| match l {
                Line::Row(r) => Some((r.sender, r.snippet)),
                _ => None,
            });
            (rows.collect(), v.model.row_highlights(0).1)
        });
        Shown {
            sender: self.vcx.debug_bounds("row-sender-0").map(|b| b.size.width.into()),
            snippet: self.vcx.debug_bounds("row-snippet-0").map(|b| b.size.height.into()),
            time: self.vcx.debug_bounds("row-time-0").map(|b| b.size.width.into()),
            spoken,
            plain,
            marked,
        }
    }
}

fn drafts_folder() -> View {
    View::Folder { account: AccountId::new("a"), folder: "Drafts".into() }
}

/// Sender, text, VoiceOver, the marked words and the plain row are those of
/// the mail; the time is the one the list is sorted by, the draft's.
#[gpui::test]
fn cmp_04_a_row_with_a_newer_draft_shows_the_mail(cx: &mut TestAppContext) {
    let mut w = open(cx);
    for view in [View::Inbox, View::AllMail, View::Search("papers".into())] {
        let mail = w.shown(mailbox(true, None, MailClass::Important, &[]), view.clone());
        let draft = w.shown(mailbox(false, Some(Label::Draft), MailClass::Important, &[]), View::AllMail);
        let both = w.shown(mailbox(true, Some(Label::Draft), MailClass::Important, &[]), view.clone());
        assert_eq!(mail.plain, [("Sam Vendor".to_string(), "The zebra.".to_string())], "{view:?}");
        assert_eq!(mail.marked, vec![4..9], "{view:?}");
        assert!(mail.sender != draft.sender && mail.snippet < draft.snippet && mail.time != draft.time, "{view:?}: the texts differ in size: {mail:?} {draft:?}");
        assert_eq!(both, Shown { time: draft.time, ..mail }, "{view:?}");
    }
}

#[gpui::test]
fn cmp_04_a_conversation_with_nothing_but_a_draft_shows_the_draft(cx: &mut TestAppContext) {
    let s = open(cx).shown(mailbox(false, Some(Label::Draft), MailClass::Important, &[]), View::AllMail);
    assert_eq!(s.plain, [("Me".to_string(), LONG.to_string())]);
    assert!(s.spoken.iter().any(|l| l.starts_with("Me, Papers")), "{s:?}");
}

#[gpui::test]
fn cmp_04_drafts_shows_the_draft(cx: &mut TestAppContext) {
    let mut w = open(cx);
    for view in [View::Drafts, drafts_folder()] {
        let alone = w.shown(mailbox(false, Some(Label::Draft), MailClass::Important, &[]), view.clone());
        let both = w.shown(mailbox(true, Some(Label::Draft), MailClass::Important, &[]), view.clone());
        assert_eq!(both.plain, [("Me".to_string(), LONG.to_string())], "{view:?}");
        assert_eq!((both.sender, both.snippet, both.marked), (alone.sender, alone.snippet, vec![]), "{view:?}");
        assert!(both.spoken.iter().any(|l| l.starts_with("Me, Papers")), "{view:?}: {:?}", both.spoken);
    }
}

/// What is in Trash or Spam doesn't count (D249), with a draft in the
/// conversation too; the views of Trash and Spam show the mail that is there.
#[test]
fn tri_24_a_draft_changes_nothing_about_trash_and_spam() {
    let folder = |f: &str| View::Folder { account: AccountId::new("a"), folder: f.into() };
    for (name, label) in [("Trash", Label::Trash), ("Spam", Label::Spam)] {
        // Kate's mail, Sam's newer one that is away, and the newest: a draft.
        let mut mb = Builder::default().account("a", "A", "me@a.example").thread("a", "t", "Me", "Papers", MailClass::Important, &[]).from_addr("t", "me@a.example").at("t", NOW)
            .earlier("t", 1, "Sam Vendor", "sam@vendor.example", "away", NOW - MIN).earlier("t", 2, "Kate", "kate@client.example", "here", NOW - 2 * MIN).build();
        for m in mb.messages.values_mut() {
            match m.from.email.as_str() {
                "me@a.example" => m.labels = [Label::Draft].into(),
                "sam@vendor.example" => m.labels = [label.clone()].into(),
                _ => {}
            }
        }
        let t = ThreadId::new("t");
        let from = |mb: &Mailbox, v: &View| mb.shown_mail(v, &t).unwrap().from.email.clone();
        for (view, who) in [(View::Inbox, "kate@client.example"), (View::Screener, "kate@client.example"), (folder(name), "sam@vendor.example"), (View::Drafts, "me@a.example")] {
            assert_eq!(from(&mb, &view), who, "{name}, {view:?}");
        }
        // All of the mail is there: the one that Reply answers.
        mb.messages.values_mut().filter(|m| m.from.email == "kate@client.example").for_each(|m| m.labels = [label.clone()].into());
        assert_eq!((from(&mb, &View::AllMail), from(&mb, &folder(name))), ("sam@vendor.example".into(), "sam@vendor.example".into()), "{name}");
    }
}

/// The Critical band's line, as drawn and as VoiceOver reads it.
#[gpui::test]
fn tri_31_the_band_names_the_mails_sender_beside_a_newer_draft(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let mail = w.shown(mailbox(true, None, MailClass::Critical, &[]), View::Inbox);
    let both = w.shown(mailbox(true, Some(Label::Draft), MailClass::Critical, &[]), View::Inbox);
    assert!(both.spoken.iter().any(|l| l == "Sam Vendor — Papers"), "{both:?}");
    assert_eq!((both.spoken, both.plain), (mail.spoken, mail.plain));
}

/// The Screener's rows name whom Allow and Block mean (D243), also after the
/// person's own answer; the other lists then show the answer.
#[gpui::test]
fn tri_19_a_screener_row_names_whom_its_keys_mean(cx: &mut TestAppContext) {
    let mut w = open(cx);
    for (view, label) in [(View::Screener, Label::Screener), (View::ScreenedOut, Label::ScreenedOut)] {
        let also = std::slice::from_ref(&label);
        let mail = w.shown(mailbox(true, None, MailClass::Important, also), view.clone());
        for own in [Label::Draft, Label::Sent] {
            let s = w.shown(mailbox(true, Some(own.clone()), MailClass::Important, also), view.clone());
            assert_eq!((s.sender, &s.snippet, &s.spoken, &s.plain, &s.marked), (mail.sender, &mail.snippet, &mail.spoken, &mail.plain, &mail.marked), "{view:?}, {own:?}");
        }
    }
    let s = w.shown(mailbox(true, Some(Label::Sent), MailClass::Important, &[]), View::AllMail);
    assert_eq!(s.plain, [("Me".to_string(), LONG.to_string())]);
}

/// A row in the Critical band is not the Screener's, also above its list.
#[test]
fn tri_31_a_band_row_shows_the_same_in_the_screener() {
    let mb = mailbox(true, Some(Label::Sent), MailClass::Critical, &[]);
    let row = |critical_band| fini_app::state::mailbox::Row { thread: ThreadId::new("t"), account: AccountId::new("a"), critical_band };
    let from = |view: &View, band| mb.row_mail(view, &row(band)).unwrap().from.email.clone();
    assert_eq!((from(&View::Screener, true), from(&View::Inbox, true), from(&View::Screener, false)), ("me@a.example".into(), "me@a.example".into(), "sam@vendor.example".into()));
}

/// The toolbar's "Inbox › name" over a conversation that fills the window.
#[gpui::test]
fn win_the_breadcrumb_names_the_mails_sender_beside_a_newer_draft(cx: &mut TestAppContext) {
    let mut w = open(cx);
    for (view, name) in [(View::Inbox, "Inbox › Sam Vendor"), (View::Drafts, "Drafts › Me")] {
        w.go(mailbox(true, Some(Label::Draft), MailClass::Important, &[]), view);
        w.view.update(w.vcx, |v, _| {
            v.model.layout.reader = ReaderPosition::Off;
            v.model.stacked_open = true;
            assert_eq!(v.model.thread_breadcrumb().as_deref(), Some(name));
        });
    }
}

/// Out of the inbox the class is still the mail's: a draft has none.
#[test]
fn tri_43_a_done_conversation_has_the_mails_class_beside_a_newer_draft() {
    let mut mb = mailbox(true, Some(Label::Draft), MailClass::Marketing, &[]);
    mb.messages.values_mut().for_each(|m| _ = m.labels.remove(&Label::Inbox));
    assert_eq!(mb.display_class(&ThreadId::new("t")), MailClass::Marketing);
}

/// Moved to a label and out of the inbox, the row still names the mail's sender.
#[test]
fn tri_21_a_moved_conversation_shows_the_mail_beside_a_newer_draft() {
    let mut mb = mailbox(true, Some(Label::Draft), MailClass::Important, &[]);
    for m in mb.messages.values_mut().filter(|m| m.from.email != "me@a.example") {
        m.labels.remove(&Label::Inbox);
        m.labels.insert(Label::User("Receipts".into()));
    }
    let t = ThreadId::new("t");
    assert!(!mb.in_inbox(&t));
    for view in [View::AllMail, View::Folder { account: AccountId::new("a"), folder: "Receipts".into() }] {
        assert_eq!(mb.shown_mail(&view, &t).unwrap().from.email, "sam@vendor.example", "{view:?}");
    }
}

/// Original Colours, while the reader does not show the conversation, is the
/// mail's.
#[gpui::test]
fn rdr_original_colours_is_the_mails_beside_a_newer_draft(cx: &mut TestAppContext) {
    let mut w = open(cx);
    for (view, id) in [(View::Inbox, "sam@vendor.example"), (View::Drafts, "me@a.example")] {
        w.go(mailbox(true, Some(Label::Draft), MailClass::Important, &[]), view.clone());
        w.view.update(w.vcx, |v, _| {
            v.model.areas.clear();
            v.model.original = Default::default();
            v.model.run("fini.view.original_colours");
            let s = v.model.shared.borrow();
            let on: Vec<_> = s.mailbox.messages.values().filter(|m| v.model.original.is_original(m.id.as_str())).map(|m| m.from.email.as_str()).collect();
            assert_eq!(on, [id], "{view:?}");
        });
    }
}

/// A window without a reader of its own shows the preview line there.
#[gpui::test]
fn win_the_plain_reader_shows_the_mails_text_beside_a_newer_draft(cx: &mut TestAppContext) {
    let mut w = open(cx);
    let mut height = |mb: Mailbox| {
        w.view.update(w.vcx, |v, _| v.model.areas.clear());
        w.go(mb, View::Inbox);
        w.vcx.debug_bounds("reader-body").expect("the plain reader").size.height
    };
    let mail = height(mailbox(true, None, MailClass::Important, &[]));
    assert_eq!(height(mailbox(true, Some(Label::Draft), MailClass::Important, &[])), mail);
    assert!(height(mailbox(true, Some(Label::Sent), MailClass::Important, &[])) > mail, "the long text takes more lines");
}
