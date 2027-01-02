//! A conversation whose newest message is the person's own draft, written
//! elsewhere and brought in by the real sync side against the local Gmail
//! mock; no network. The commands act on the mail (decisions.md D241).

use fini_app::app;
use fini_app::compose;
use fini_app::integration::{runtime, Integration};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::reader;
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::View;
use fini_app::storage::{self, Storage};
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::account::{Account, Ownership, ProviderKind};
use fini_core::ids::{AccountId, ThreadId};
use fini_core::label::Label;
use fini_sync::test_support::{google_account_on_mock, MockGmail, MockMessage};
use fini_sync::{ManualClock, MemorySyncStore};
use fini_rules::SenderKey;
use fini_triage::{AccountInfo, Triage};
use gpui::{px, size, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

const DAY: i64 = 86_400_000;

struct Rig<'a> {
    ui: runtime::UiLoop,
    integ: Integration,
    mock: Arc<MockGmail>,
    clock: Arc<ManualClock>,
    view: gpui::Entity<MainView>,
    vcx: &'a mut VisualTestContext,
    storage: Storage,
    _dir: tempfile::TempDir,
}

impl Drop for Rig<'_> {
    fn drop(&mut self) {
        runtime::uninstall();
        storage::uninstall();
        reader::configure(|r| r.source = Box::new(reader::source::MemorySource::default()));
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

fn mail(id: &str, from: &str, to: &str, labels: &[&str], date: i64) -> MockMessage {
    MockMessage {
        id: id.into(),
        thread_id: "t".into(),
        labels: labels.iter().map(|l| l.to_string()).collect(),
        raw: format!("From: {from}\r\nTo: {to}\r\nSubject: Papers\r\nMessage-ID: <{id}@x.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nText of {id}.\r\n").into_bytes(),
        internal_date: date,
        snippet: format!("Text of {id}"),
    }
}

/// Gmail holds Sam's mail to the person and Kim, unless `alone`. The account
/// syncs for the first time.
fn rig<'a>(cx: &'a mut TestAppContext, alone: bool) -> Rig<'a> {
    let rt = runtime::runtime();
    let mock = rt.block_on(MockGmail::start_empty());
    if !alone {
        mock.with(|s| s.insert_message(mail("sams", "Sam Vendor <sam@vendor.example>", "me@a.example, Kim <kim@vendor.example>", &["INBOX"], now() - DAY)));
    }
    let (provider, auth, _secrets) = google_account_on_mock(&mock, "a", "me@a.example");
    let mut a = Account::new(AccountId::new("a"), "me@a.example", ProviderKind::Gmail, Ownership::Mine);
    a.screener_on = false;
    let clock = ManualClock::new(now() as u64);
    let mut integ = Integration::new(Triage::with_defaults());
    integ.add_account(AccountInfo::new(a, "A", "account.1"), provider, Arc::new(MemorySyncStore::new()), auth, clock.clone());
    runtime::install(integ.hub.clone());
    let dir = tempfile::tempdir().unwrap();
    let paths = fini_store::StorePaths { data_dir: dir.path().join("data"), cache_dir: dir.path().join("cache") };
    let store = Arc::new(fini_store::Store::open(paths, &fini_core::secret::MemorySecretStore::new()).unwrap());
    let storage = Storage::new(store, Arc::new(fini_app::attachments::desktop::RecordingDesktop::default()), dir.path().join("dl"));
    storage.install(None);
    let mb = Builder::default().account("a", "A", "me@a.example").build();
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    let ui = runtime::UiLoop::new(integ.hub.clone(), shared.clone());
    cx.update(|cx| app::init(cx, s2));
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(shared, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(900.)));
    let mut r = Rig { ui, integ, mock, clock, view, vcx, storage, _dir: dir };
    r.sync();
    r
}

impl Rig<'_> {
    fn sync(&mut self) {
        for _ in 0..6 {
            self.clock.advance(120_000);
            gpui::TestAppContext::update(self.vcx, |cx| self.ui.pass(cx, 0));
            self.vcx.run_until_parked();
            runtime::runtime().block_on(self.integ.tick(now()));
            gpui::TestAppContext::update(self.vcx, |cx| self.ui.pass(cx, 0));
            self.vcx.run_until_parked();
        }
    }

    /// The person writes to `to` in the conversation: a draft on another
    /// device, or a mail that was sent.
    fn mine(&mut self, to: &str, label: &str) {
        self.mock.with(|s| s.insert_message(mail("mine", "Me <me@a.example>", to, &[label], now() - 60_000)));
        self.sync();
    }

    /// The conversation's messages as the window has them: id, whether a draft.
    fn here(&self) -> Vec<(String, bool)> {
        self.view.read_with(self.vcx, |v, _| {
            let s = v.model.shared.borrow();
            let mut m: Vec<_> = s.mailbox.thread_messages(&ThreadId::new("t")).into_iter().map(|m| (m.date_ms, m.id.to_string(), m.labels.contains(&Label::Draft))).collect();
            m.sort();
            m.into_iter().map(|(_, id, d)| (id, d)).collect()
        })
    }

    fn open(&mut self) {
        self.view.update(self.vcx, |v, cx| {
            v.model.go(View::AllMail);
            v.model.place_cursor(0, Some(ThreadId::new("t")));
            v.model.focus = Pane::Reader;
            cx.notify();
        });
        self.vcx.run_until_parked();
    }

    fn key(&mut self, key: &str) {
        self.vcx.simulate_keystrokes(key);
        self.vcx.run_until_parked();
    }

    /// A command of the list, as the menu bar sends it.
    fn run(&mut self, cmd: &'static str) {
        self.view.update_in(self.vcx, |v, w, cx| {
            v.model.focus = Pane::List;
            v.run(cmd, None, w, cx)
        });
        self.vcx.run_until_parked();
    }

    fn eng(&self) -> compose::EngineRef {
        compose::engine(&self.view.read_with(self.vcx, |v, _| v.model.shared.clone()))
    }

    /// Press `key`, with the sources on this Mac, and build the message:
    /// its header, unfolded, and the whole of it.
    fn built(&mut self, key: &str) -> (String, String) {
        for id in ["sams", "mine"] {
            if let Some(raw) = self.mock.with(|s| s.messages.get(id).map(|m| m.raw.clone())) {
                self.storage.raw.put(id, &raw).unwrap();
            }
        }
        self.open();
        self.key(key);
        let (eng, shared) = (self.eng(), self.view.read_with(self.vcx, |v, _| v.model.shared.clone()));
        for _ in 0..3 {
            self.view.update(self.vcx, |v, _| v.model.run("fini.compose.tick"));
            runtime::runtime().block_on(compose::pump(&eng));
            compose::fill_arrived(&shared, &eng);
        }
        let c = eng.borrow().composers.values().last().cloned().unwrap_or_else(|| panic!("{key} opens a composer"));
        assert!(c.awaits.is_none(), "{key}: the original is here");
        let all = String::from_utf8(compose::mime::build(&c, 0).unwrap()).unwrap();
        let head = all.split("\r\n\r\n").next().unwrap().replace("\r\n ", " ").replace("\r\n\t", " ");
        self.key("escape");
        (head, all)
    }

    fn copied(&mut self, cmd: &'static str) -> String {
        self.vcx.write_to_clipboard(gpui::ClipboardItem::new_string("nothing".into()));
        self.run(cmd);
        self.vcx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default()
    }

    /// What was decided about each address, and the class it is remembered by.
    fn known(&self, address: &str) -> (Option<fini_triage::Decision>, Option<fini_core::class::MailClass>) {
        let t = self.integ.hub.triage.lock().unwrap();
        let (a, k) = (AccountId::new("a"), SenderKey::Address(address.into()));
        (t.screener.decide(&a, std::slice::from_ref(&k)).map(|(_, d)| d), t.pipeline.memory.get(&a, &k))
    }
}

fn field(head: &str, name: &str) -> String {
    head.lines().find_map(|l| l.strip_prefix(&format!("{name}: "))).unwrap_or_default().to_string()
}

const DRAFT: &str = "DRAFT";
const ZOE: &str = "zoe@other.example";
const SAM: &str = "sam@vendor.example";
const ME: &str = "me@a.example";

#[gpui::test]
fn cmp_05_the_mail_is_answered_and_not_a_newer_draft_to_its_sender(cx: &mut TestAppContext) {
    the_mail_is_answered(cx, SAM);
}

#[gpui::test]
fn cmp_05_the_mail_is_answered_and_not_a_newer_draft_to_someone_else(cx: &mut TestAppContext) {
    the_mail_is_answered(cx, ZOE);
}

fn the_mail_is_answered(cx: &mut TestAppContext, to: &str) {
    let mut r = rig(cx, false);
    r.mine(to, DRAFT);
    assert_eq!(r.here(), [("sams".to_string(), false), ("mine".to_string(), true)]);
    for key in ["r", "a", "f"] {
        let (head, all) = r.built(key);
        let people = field(&head, "To") + &field(&head, "Cc");
        assert!(!people.contains("zoe@") && !people.contains(ME), "{key}: {head}");
        assert_eq!((people.contains(SAM), people.contains("kim@")), (key != "f", key == "a"), "{key}: {head}");
        assert!(field(&head, "In-Reply-To").contains("sams@x.example"), "{key}: {head}");
        assert!(!all.contains("mine@x.example") && !all.contains("Text of mine"), "{key}: nothing of the draft in {all}");
        assert!(all.contains("Text of sams."), "{key}: {all}");
    }
    assert!(r.mock.with(|s| s.messages.contains_key("mine")), "the draft stays");
}

/// A reply begun here comes back with its text, once, also beside a draft.
#[gpui::test]
fn cmp_04_a_reply_begun_here_comes_back_beside_a_newer_draft(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.open();
    r.key("r");
    r.vcx.simulate_input("begun here");
    r.key("escape");
    r.mine(ZOE, DRAFT);
    r.open();
    r.key("r");
    let eng = r.eng();
    let bodies: Vec<String> = eng.borrow().composers.values().map(|c| c.body.clone()).collect();
    assert!(bodies.len() == 1 && bodies[0].contains("begun here"), "{bodies:?}");
    assert!(r.view.read_with(r.vcx, |v, _| v.model.compose.is_some()));
}

/// With nothing but a draft there is no mail to answer, and no sender.
#[gpui::test]
fn cmp_05_a_draft_alone_is_not_answered(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    r.mine(ZOE, DRAFT);
    assert_eq!(r.here(), [("mine".to_string(), true)]);
    for key in ["r", "a", "f"] {
        r.open();
        let said = |r: &Rig| r.view.read_with(r.vcx, |v, _| v.model.shared.borrow().mailbox.notices.iter().filter(|n| *n == "The original message could not be loaded.").count());
        let before = said(&r);
        r.key(key);
        assert_eq!(said(&r), before + 1, "{key}");
        assert!(r.eng().borrow().composers.is_empty() && r.view.read_with(r.vcx, |v, _| v.model.compose.is_none()), "{key}");
    }
    for cmd in ["fini.classify.sender", "fini.screener.block", "fini.screener.allow"] {
        r.open();
        r.run(cmd);
        assert_eq!((r.known(ME), r.known(ZOE)), ((None, None), (None, None)), "{cmd}");
    }
    r.open();
    assert_eq!(r.copied("fini.copy_sender"), "nothing");
}

#[gpui::test]
fn tri_15_always_for_this_sender_means_the_sender_of_the_mail(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.mine(ZOE, DRAFT);
    r.open();
    r.run("fini.classify.sender");
    assert!(r.known(SAM).1.is_some(), "Sam is remembered");
    assert_eq!((r.known(ME), r.known(ZOE)), ((None, None), (None, None)));
}

#[gpui::test]
fn tri_19_block_means_the_sender_of_the_mail(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.mine(ZOE, DRAFT);
    r.open();
    r.run("fini.screener.block");
    assert_eq!(r.known(SAM).0, Some(fini_triage::Decision::Out));
    assert_eq!((r.known(ME), r.known(ZOE)), ((None, None), (None, None)));
}

#[gpui::test]
fn tri_19_allow_means_the_sender_of_the_mail(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.mine(ZOE, DRAFT);
    r.open();
    r.run("fini.screener.allow");
    assert!(r.known(SAM).0.is_some_and(|d| d != fini_triage::Decision::Out));
    assert_eq!((r.known(ME), r.known(ZOE)), ((None, None), (None, None)));
}

#[gpui::test]
fn mnu_what_is_copied_is_of_the_mail(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.mine(ZOE, DRAFT);
    r.open();
    assert_eq!(r.copied("fini.copy_sender"), SAM);
    assert_eq!(r.copied("fini.copy_message_id"), "<sams@x.example>");
    let text = r.copied("fini.copy_thread");
    assert!(text.contains("Sam Vendor <sam@vendor.example>") && !text.contains(ME), "{text}");
}

/// The person's own mail, sent, is mail: a reply to it goes where it went.
#[gpui::test]
fn cmp_05_a_newer_mail_that_was_sent_is_answered(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.mine(ZOE, "SENT");
    let (head, all) = r.built("r");
    assert!(field(&head, "To").contains(ZOE) && field(&head, "In-Reply-To").contains("mine@x.example"), "{head}");
    assert!(all.contains("Text of mine."));
}

// The sender a command means where the person wrote too (decisions.md D243).

const NONE: (Option<fini_triage::Decision>, Option<fini_core::class::MailClass>) = (None, None);
const OUT: Option<fini_triage::Decision> = Some(fini_triage::Decision::Out);

impl Rig<'_> {
    /// A mail in thread `t`, as Gmail has it: one to oneself is one message
    /// with both `SENT` and `INBOX`; one that fakes the address has no `SENT`.
    fn arrives(&mut self, id: &str, t: &str, from: &str, to: &str, labels: &[&str]) {
        let mut m = mail(id, from, to, labels, now() - 30_000);
        m.thread_id = t.into();
        self.mock.with(|s| s.insert_message(m));
        self.sync();
    }

    /// Whether message `id` has `label` in Gmail, by its name.
    fn has(&self, id: &str, label: &str) -> bool {
        self.mock.with(|s| s.messages[id].labels.iter().any(|x| x == label || s.labels.iter().any(|l| &l.id == x && l.name == label)))
    }

    /// Whether message `id` is in the inbox, and whether it is blocked, in Gmail.
    fn place(&self, id: &str) -> (bool, bool) {
        (self.has(id, "INBOX"), self.has(id, "Fini/Screened Out"))
    }

    fn choose(&mut self, view: View, t: &str) {
        self.view.update(self.vcx, |v, cx| {
            v.model.go(view);
            v.model.place_cursor(0, Some(ThreadId::new(t)));
            cx.notify();
        });
        self.vcx.run_until_parked();
    }

    fn triage<R>(&mut self, f: impl FnOnce(&mut Triage) -> R) -> R {
        let r = f(&mut self.integ.hub.triage.lock().unwrap());
        self.sync();
        r
    }

    /// The person's own address is blocked, and the block took conversation `t`.
    fn own_block_took(&mut self, t: &str) {
        let k = fini_triage::ThreadKey { account: AccountId::new("a"), thread: ThreadId::new(t) };
        self.triage(|x| {
            x.screener.account_mut(&AccountId::new("a")).set_decision(SenderKey::Address(ME.into()), OUT);
            x.act(fini_core::triage::TriageAction::ScreenOut, &[k], now())
        });
    }
}

const ME_NAMED: &str = "Me <me@a.example>";
const BOTH: &[&str] = &["SENT", "INBOX"];

#[gpui::test]
fn tri_15_always_after_an_own_answer_means_the_other_person(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.mine(SAM, "SENT");
    r.open();
    r.run("fini.classify.sender");
    assert!(r.known(SAM).1.is_some());
    assert_eq!(r.known(ME), NONE);
}

#[gpui::test]
fn tri_19_block_after_an_own_answer_means_the_other_person(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.mine(SAM, "SENT");
    r.open();
    r.run("fini.screener.block");
    r.sync();
    assert_eq!((r.known(SAM).0, r.known(ME)), (OUT, NONE));
    assert_eq!(r.place("sams"), (false, true));
}

#[gpui::test]
fn tri_19_allow_after_an_own_answer_means_the_other_person(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.mine(SAM, "SENT");
    r.open();
    r.run("fini.screener.allow");
    assert!(r.known(SAM).0.is_some_and(|d| Some(d) != OUT));
    assert_eq!(r.known(ME), NONE);
}

#[gpui::test]
fn mnu_copy_sender_after_an_own_answer_is_the_other_person(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.mine(SAM, "SENT");
    r.open();
    assert_eq!(r.copied("fini.copy_sender"), SAM);
}

#[gpui::test]
fn tri_19_with_only_own_mail_no_sender_is_changed(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    r.arrives("note", "n", ME_NAMED, ME, BOTH);
    for cmd in ["fini.classify.sender", "fini.screener.block", "fini.screener.allow"] {
        r.choose(View::AllMail, "n");
        r.run(cmd);
        r.sync();
        assert_eq!((r.known(ME), r.place("note")), (NONE, (true, false)), "{cmd}");
    }
    r.choose(View::AllMail, "n");
    assert_eq!(r.copied("fini.copy_sender"), ME);
}

/// Anyone can write the person's address in From: that mail can be blocked,
/// and what the person sends themselves still arrives.
#[gpui::test]
fn tri_19_mail_that_fakes_the_own_address_can_be_blocked(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    r.arrives("note", "n", ME_NAMED, ME, BOTH);
    r.arrives("fake", "f", ME_NAMED, ME, &["INBOX"]);
    r.choose(View::AllMail, "f");
    r.run("fini.screener.block");
    r.sync();
    assert_eq!((r.known(ME).0, r.place("fake"), r.place("note")), (OUT, (false, true), (true, false)));
    r.arrives("fake2", "f2", ME_NAMED, ME, &["INBOX"]);
    r.arrives("note2", "n2", ME_NAMED, ME, BOTH);
    assert_eq!((r.place("fake2"), r.place("note2")), ((false, true), (true, false)));
}

#[gpui::test]
fn tri_15_a_class_of_the_own_address_is_not_for_sent_mail(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    r.triage(|t| t.pipeline.memory.remember(&AccountId::new("a"), SenderKey::Address(ME.into()), fini_core::class::MailClass::Marketing));
    r.arrives("note", "n", ME_NAMED, ME, BOTH);
    r.arrives("fake", "f", ME_NAMED, ME, &["INBOX"]);
    assert!(r.has("note", "Fini/Important") && !r.has("note", "Fini/Marketing"));
    assert!(r.has("fake", "Fini/Marketing"));
}

/// The block of the own address took Sam's conversation: Unblock in the
/// Blocked tab ends that block, brings all of it back and decides nothing
/// about anyone. One undo.
#[gpui::test]
fn tri_48_unblock_brings_back_what_a_block_of_the_own_address_took(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.arrives("mine", "t", ME_NAMED, "sam@vendor.example, me@a.example", BOTH);
    r.arrives("note", "n", ME_NAMED, ME, BOTH);
    r.own_block_took("t");
    r.own_block_took("n");
    assert_eq!((r.place("sams"), r.place("mine"), r.place("note")), ((false, true), (false, true), (false, true)));
    for t in ["t", "n"] {
        r.choose(View::ScreenedOut, t);
        r.run("fini.screener.unblock");
        r.sync();
        assert_eq!((r.known(ME), r.known(SAM)), (NONE, NONE), "{t}");
        assert_eq!((r.place("sams"), r.place("mine"), r.place("note")), ((true, false), (true, false), (true, false)), "{t}");
        r.run("fini.undo");
        r.sync();
        assert_eq!((r.known(ME).0, r.place("sams"), r.place("note")), (OUT, (false, true), (false, true)), "{t}, undone");
    }
}

/// Sam wrote again since: the conversation is in the inbox and still on Blocked.
#[gpui::test]
fn tri_48_unblock_works_on_a_conversation_that_is_in_the_inbox_again(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    r.arrives("mine", "t", ME_NAMED, "sam@vendor.example, me@a.example", BOTH);
    r.own_block_took("t");
    r.arrives("sams2", "t", "Sam Vendor <sam@vendor.example>", ME, &["INBOX"]);
    r.choose(View::ScreenedOut, "t");
    r.run("fini.screener.unblock");
    r.sync();
    assert_eq!((r.known(ME), r.known(SAM)), (NONE, NONE));
    assert_eq!((r.place("sams"), r.place("mine"), r.place("sams2")), ((true, false), (true, false), (true, false)));
}

/// What the person sends themselves is not a first-time sender's; one that
/// waits in the Screener comes in with Allow, and nothing is stored.
#[gpui::test]
fn tri_16_a_mail_to_oneself_does_not_wait_in_the_screener(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    r.triage(|t| t.inbox.accounts.get_mut(&AccountId::new("a")).unwrap().account.screener_on = true);
    r.arrives("note", "n", ME_NAMED, ME, BOTH);
    r.arrives("fake", "f", ME_NAMED, ME, &["INBOX"]);
    assert_eq!((r.has("note", "Fini/Screener"), r.has("fake", "Fini/Screener")), (false, true));
    let k = fini_triage::ThreadKey { account: AccountId::new("a"), thread: ThreadId::new("n") };
    r.triage(|t| {
        t.inbox.apply_delta(&k.account, &fini_core::triage::LabelDelta { message: "note".into(), add: [Label::Screener].into(), remove: [].into() });
        assert!(t.inbox.in_screener(&k));
    });
    r.choose(View::Screener, "n");
    r.run("fini.screener.allow");
    assert!(!r.integ.hub.triage.lock().unwrap().inbox.in_screener(&k));
    assert_eq!(r.known(ME), NONE);
}

/// The list says whose mail it is, also with a newer draft from elsewhere
/// that the sync brought (decisions.md D244).
#[gpui::test]
fn cmp_04_the_synced_row_shows_the_mail_beside_a_draft_from_elsewhere(cx: &mut TestAppContext) {
    use fini_app::inbox::present::{lines, Line};
    let mut r = rig(cx, false);
    r.mine(ZOE, DRAFT);
    for (view, want) in [(View::AllMail, ("Sam Vendor", "Text of sams")), (View::Drafts, ("Me", "Text of mine"))] {
        r.choose(view.clone(), "t");
        let rows: Vec<_> = r.view.read_with(r.vcx, |v, _| lines(&v.model).into_iter().filter_map(|l| if let Line::Row(r) = l { Some((r.sender, r.snippet)) } else { None }).collect());
        assert_eq!(rows, [(want.0.to_string(), want.1.to_string())], "{view:?}");
    }
}
