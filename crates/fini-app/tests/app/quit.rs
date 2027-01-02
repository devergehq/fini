//! Quitting with unsaved drafts (REQ-CMP-56): real keystrokes into real
//! windows, GPUI's own quit, then a second start on the same files. Gmail is
//! the local mock; no network and no real send.

use fini_app::compose::composer::{Composer, ComposerId};
use fini_app::compose::engine::{Backend, Job};
use fini_app::compose::original::Attachment;
use fini_app::compose::quit::{save_unsaved, Results, WAIT};
use fini_app::compose::{self, kept, EngineRef};
use fini_app::state::layout::{Frame, WindowKind};
use fini_app::state::session::Session;
use fini_app::views::main::model::{Placement, SharedRef};
use fini_app::views::main::MainView;
use fini_core::HumanCaller;
use fini_provider::model::DraftContent;
use fini_provider::Provider;
use fini_send::mock::{MockGmail as MockSend, StaticTokens};
use fini_send::GmailSendProvider;
use fini_sync::test_support::{google_account_on_mock, MockGmail};
use gpui::{AnyWindowHandle, Entity, TestAppContext, VisualTestContext};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What outlives a quit: Gmail, and this Mac's folder.
struct World {
    rt: tokio::runtime::Runtime,
    gmail: Arc<MockGmail>,
    provider: Arc<dyn Provider>,
    send: MockSend,
    dir: tempfile::TempDir,
}

/// One start of the app.
struct Run {
    cx: TestAppContext,
    shared: SharedRef,
    eng: EngineRef,
}

fn world() -> World {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let gmail = rt.block_on(MockGmail::start_empty());
    let (provider, _, _) = google_account_on_mock(&gmail, "me", "pat@example.com");
    World { rt, gmail, provider, send: MockSend::start(), dir: tempfile::tempdir().unwrap() }
}

impl World {
    fn file(&self) -> PathBuf {
        self.dir.path().join("drafts.json")
    }

    /// Start the app; `first` shows the reading scene, a later one the
    /// windows of the last quit.
    fn start(&self, first: bool) -> Run {
        self.start_with(first, false)
    }

    /// The same, with the Outbox's file too, as the app does.
    fn start_with(&self, first: bool, outbox: bool) -> Run {
        compose::install_human(HumanCaller::for_tests());
        let text = Arc::new(gpui_platform_apple::AppleTextSystem::new());
        let mut cx = TestAppContext::build_with_text_system(gpui::TestDispatcher::new(0), None, text);
        let shared = fini_app::design_capture::shared("reading", false);
        {
            // Every account here is this Gmail's: Settings knows its address.
            let own = fini_provider::model::SendAsAlias { email: "pat@example.com".into(), display_name: None, reply_to: None, signature_html: None, is_primary: true, is_default: true, verified: true };
            let settings = &mut shared.borrow_mut().settings;
            for id in settings.accounts.iter().map(|a| a.id.clone()).collect::<Vec<_>>() {
                settings.apply_send_as(&id, std::slice::from_ref(&own));
            }
        }
        let eng = compose::engine(&shared);
        {
            let mut e = eng.borrow_mut();
            e.recovered = true;
            let ids: Vec<_> = e.backends.keys().cloned().collect();
            for id in ids {
                let send = Arc::new(GmailSendProvider::with_base_url(self.send.url.clone(), Arc::new(StaticTokens("ya29.test"))));
                e.register(id, Backend { drafts: self.provider.clone(), send });
            }
            e.jobs.clear();
        }
        let (s, dir, file) = (shared.clone(), self.dir.path().to_path_buf(), self.file());
        cx.update(|cx| {
            fini_app::app::init(cx, s.clone());
            compose::keep_drafts(cx, &s, file);
            if outbox {
                compose::use_file_store(&s, dir.join(compose::store::FILE));
            }
            // As the app does, after the drafts.
            let d = dir.clone();
            cx.on_app_quit(move |cx| {
                let mut out = Session::default();
                for h in cx.windows().into_iter().filter_map(|w| w.downcast::<MainView>()) {
                    let _ = h.update(cx, |v, _, _| out.windows.push(v.model.saved(Frame { x: 10., y: 10., w: 720., h: 600. })));
                }
                out.save(&d).unwrap();
                fini_app::state::session::opened(&d);
                async {}
            })
            .detach();
        });
        if first {
            fini_app::design_capture::prepare_reader("reading");
            let s = shared.clone();
            cx.add_window(move |window, cx| MainView::new(fini_app::design_capture::scene_model(s, "reading"), None, window, cx));
        } else {
            cx.update(|cx| fini_app::app::open_windows(cx, &s, &dir));
        }
        cx.run_until_parked();
        Run { cx, shared, eng }
    }

    /// Every draft in Gmail.
    fn drafts(&self) -> Vec<(String, String)> {
        self.rt.block_on(async {
            let mut out = vec![];
            for d in self.provider.list_drafts().await.unwrap() {
                out.push((d.provider_draft_id, String::from_utf8(self.provider.get_raw(&d.provider_message_id).await.unwrap()).unwrap()));
            }
            out
        })
    }

    /// Each draft with the message it is now: both stay while nothing writes.
    fn ids(&self) -> Vec<(String, String)> {
        self.rt.block_on(self.provider.list_drafts()).unwrap().into_iter().map(|d| (d.provider_draft_id, d.provider_message_id)).collect()
    }

    /// The entries of the file.
    fn kept(&self) -> Vec<serde_json::Value> {
        let Ok(b) = std::fs::read(self.file()) else { return vec![] };
        serde_json::from_slice::<serde_json::Value>(&b).unwrap()["drafts"].as_array().unwrap().clone()
    }

    /// Another device writes over the only draft, or takes it away.
    fn elsewhere(&self, gone: bool) {
        let id = self.drafts()[0].0.clone();
        self.rt.block_on(async {
            if gone {
                self.provider.delete_draft(&id).await.unwrap();
            } else {
                let raw = b"From: pat@example.com\r\nTo: kate@example.net\r\nSubject: Plans\r\n\r\nFrom the phone\r\n".to_vec();
                self.provider.update_draft(&id, &DraftContent { rfc822: raw, thread_id: None }).await.unwrap();
            }
        });
    }

    fn online(&self) {
        self.rt.block_on(self.gmail.go_online());
    }

    /// Nothing was sent, and nothing waits to be.
    fn nothing_sent(&self, r: &Run) {
        assert_eq!(self.send.sent().len(), 0, "nothing is sent");
        assert!(r.eng.borrow().sends.is_empty(), "nothing is in the Outbox");
    }
}

impl Run {
    fn windows(&mut self, kind: WindowKind) -> Vec<(Entity<MainView>, AnyWindowHandle)> {
        let mut out = vec![];
        for w in self.cx.windows() {
            let Some(h) = w.downcast::<MainView>() else { continue };
            let v = h.root(&mut self.cx).unwrap();
            if v.read_with(&self.cx, |v, _| v.model.kind == kind) {
                out.push((v, w));
            }
        }
        out
    }

    fn keys(&mut self, h: AnyWindowHandle, k: &str) {
        let mut c = VisualTestContext::from_window(h, &mut self.cx);
        c.simulate_keystrokes(k);
        c.run_until_parked();
        self.disk();
    }

    /// This Mac's disk has answered.
    fn disk(&mut self) {
        let t = Instant::now();
        loop {
            crate::outbox_beside::disk(&mut self.eng.borrow_mut());
            self.cx.run_until_parked();
            if !self.eng.borrow().outbox_waits() || t.elapsed() > Duration::from_secs(5) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn type_text(&mut self, h: AnyWindowHandle, s: &str) {
        let mut c = VisualTestContext::from_window(h, &mut self.cx);
        c.simulate_input(s);
        c.run_until_parked();
    }

    fn command(&mut self, h: AnyWindowHandle, cmd: &'static str, arg: Option<&'static str>) {
        let v = h.downcast::<MainView>().unwrap();
        v.update(&mut self.cx, |v, w, cx| v.run(cmd, arg, w, cx)).unwrap();
        self.cx.run_until_parked();
        self.disk();
    }

    /// What was typed reaches its composer, as at a tick.
    fn reach(&mut self) {
        for k in [WindowKind::Viewer, WindowKind::Compose] {
            for (_, h) in self.windows(k) {
                self.command(h, "fini.compose.tick", None);
            }
        }
    }

    /// Provider calls and ticks, until all is quiet.
    fn settle(&mut self, w: &World) {
        for _ in 0..4 {
            compose::tick_engine(&self.shared, &self.eng);
            w.rt.block_on(compose::pump(&self.eng));
        }
        self.cx.run_until_parked();
    }

    /// The composer of the message on screen.
    fn shown(&mut self) -> ComposerId {
        for k in [WindowKind::Compose, WindowKind::Viewer] {
            for (v, _) in self.windows(k) {
                let host = v.read_with(&self.cx, |v, _| v.model.compose.as_ref().map(|c| c.draft.id));
                if let Some(id) = host {
                    return self.eng.borrow().hosts[&id];
                }
            }
        }
        panic!("no message on screen")
    }

    /// The composer that has this text.
    fn with(&self, text: &str) -> Composer {
        let e = self.eng.borrow();
        let mut found = e.composers.values().filter(|c| c.body.contains(text));
        let c = found.next().unwrap_or_else(|| panic!("no message has `{text}`")).clone();
        assert!(found.next().is_none(), "one message has `{text}`");
        c
    }

    fn quit(self) {
        fini_app::integration::runtime::uninstall();
        self.cx.quit();
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum What {
    New,
    InGmail,
    Reply,
}

/// Write a message and type its last letters; the caller quits at once.
fn write(w: &World, r: &mut Run, what: What) -> AnyWindowHandle {
    let main = r.windows(WindowKind::Viewer)[0].1;
    if what == What::Reply {
        r.keys(main, "r");
        crate::arrive::arrive(&r.shared);
        r.type_text(main, "First words");
        r.type_text(main, " and the last");
        return main;
    }
    r.keys(main, "c");
    let win = r.windows(WindowKind::Compose)[0].1;
    r.type_text(win, "kate@example.net");
    r.command(win, "fini.compose.field", Some("subject"));
    r.type_text(win, "Plans");
    r.command(win, "fini.compose.field", Some("body"));
    r.type_text(win, "First words");
    if what == What::InGmail {
        r.command(win, "fini.compose.save", None);
        r.settle(w);
        assert_eq!(w.drafts().len(), 1);
    }
    r.type_text(win, " and the last");
    win
}

const TEXT: &str = "First words and the last";

fn field(raw: &str, name: &str) -> String {
    let p = fini_mime::ParsedMessage::parse(raw.as_bytes());
    p.headers.iter().find(|h| h.name.eq_ignore_ascii_case(name)).map(|h| h.value.trim().to_string()).unwrap_or_default()
}

fn saved_whole(raw: &str, what: What) {
    assert!(raw.contains(TEXT), "{what:?}: the last letters are in Gmail: {raw}");
    if what == What::Reply {
        assert!(!field(raw, "In-Reply-To").is_empty(), "it answers its mail");
        assert!(!field(raw, "To").is_empty());
    } else {
        assert_eq!(field(raw, "To"), "<kate@example.net>");
        assert_eq!(field(raw, "Subject"), "Plans");
    }
}

fn online(what: What) {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, what);
    r.quit();
    let d = w.drafts();
    assert_eq!(d.len(), 1, "one draft");
    saved_whole(&d[0].1, what);
    let kept = w.kept();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["saved"], true, "Gmail has it: it is there for its window only");
    assert_eq!(w.send.sent().len(), 0);

    // At the next start it is the same draft, whole.
    let ids = w.ids();
    let mut r = w.start(false);
    let wins = r.windows(WindowKind::Compose);
    assert_eq!(wins.len(), 1);
    r.settle(&w);
    r.reach();
    r.eng.borrow_mut().advance(60_000);
    r.settle(&w);
    assert_eq!(w.ids(), ids, "opening it writes nothing");
    let c = r.with(TEXT);
    assert!(c.warnings.is_empty() && !c.to.is_empty());
    assert_eq!(c.quote.is_some(), what == What::Reply);
    assert!(!r.eng.borrow().busy(), "and nothing ticks");
    r.type_text(wins[0].1, "!");
    r.reach();
    r.eng.borrow_mut().advance(3_000);
    r.settle(&w);
    let after = w.drafts();
    assert_eq!(after.len(), 1, "one letter: still one draft");
    assert_eq!(after[0].0, d[0].0);
    assert!(after[0].1.contains(&format!("{TEXT}!")));
    for f in ["To", "Subject", "In-Reply-To", "References"] {
        assert_eq!(field(&after[0].1, f), field(&d[0].1, f), "{f}");
    }
    w.nothing_sent(&r);
    r.quit();
    assert_eq!(w.drafts().len(), 1);
}

fn offline(what: What) {
    let w = world();
    let mut r = w.start(true);
    let had = usize::from(what == What::InGmail);
    write(&w, &mut r, what);
    // Read from the shell, not the composer: the last letters are only there.
    let before = {
        let id = r.shown();
        let c = r.eng.borrow().get(id).unwrap().clone();
        c
    };
    w.gmail.go_offline();
    r.quit();
    assert!(w.file().exists());

    // Started and quit again without a network: it is all still there.
    let mut r = w.start(false);
    r.settle(&w);
    r.quit();

    let mut r = w.start(false);
    let wins = r.windows(WindowKind::Compose);
    assert_eq!(wins.len(), 1, "one window, not a second one with the old text");
    assert!(r.windows(WindowKind::Viewer).len() == 1);
    let shown = wins[0].0.read_with(&r.cx, |v, _| v.model.compose.as_ref().unwrap().draft.body.text.clone());
    assert_eq!(shown, TEXT);
    let c = r.with(TEXT);
    assert_eq!((&c.to, &c.subject, &c.from), (&before.to, &before.subject, &before.from));
    assert_eq!((&c.in_reply_to, &c.references, &c.thread), (&before.in_reply_to, &before.references, &before.thread));
    assert_eq!(c.quote.as_ref().map(|q| q.inner_html.clone()), before.quote.as_ref().map(|q| q.inner_html.clone()));
    assert_eq!(c.quote.is_some(), what == What::Reply);

    w.online();
    assert_eq!(w.drafts().len(), had);
    r.eng.borrow_mut().advance(60_000);
    r.settle(&w);
    let d = w.drafts();
    assert_eq!(d.len(), 1, "saved, and in the draft it was: {}", d.len());
    saved_whole(&d[0].1, what);
    assert!(r.with(TEXT).warnings.is_empty());
    assert!(!w.file().exists(), "Gmail has it: it leaves the file");
    w.nothing_sent(&r);
    r.quit();
    assert_eq!(w.drafts().len(), 1);
}

#[test]
fn cmp_56_a_new_message_is_saved_by_the_quit() {
    online(What::New);
}

#[test]
fn cmp_56_a_draft_gmail_has_is_saved_by_the_quit() {
    online(What::InGmail);
}

#[test]
fn cmp_56_a_reply_in_its_conversation_is_saved_by_the_quit() {
    online(What::Reply);
}

#[test]
fn cmp_56_a_new_message_quit_offline_comes_back() {
    offline(What::New);
}

#[test]
fn cmp_56_a_draft_gmail_has_quit_offline_comes_back() {
    offline(What::InGmail);
}

#[test]
fn cmp_56_a_reply_quit_offline_comes_back() {
    offline(What::Reply);
}

/// macOS ends Fini during the wait: only the file written first is there.
/// Gmail may have taken the save, or not.
#[test]
fn cmp_56_killed_during_the_wait() {
    for what in [What::New, What::InGmail] {
        for reached in [false, true] {
            let w = world();
            let mut r = w.start(true);
            write(&w, &mut r, what);
            r.reach();
            r.eng.borrow_mut().jobs.clear();
            r.eng.borrow_mut().keep_unsaved().unwrap();
            let file = std::fs::read(w.file()).unwrap();
            if reached {
                let id = r.with(TEXT).id;
                r.eng.borrow_mut().get_mut(id).unwrap().saving = false;
                r.eng.borrow_mut().save_now(id);
                w.rt.block_on(compose::pump(&r.eng));
                assert!(w.drafts()[0].1.contains(TEXT));
            }
            w.gmail.go_offline();
            r.quit();
            std::fs::write(w.file(), file).unwrap();
            w.online();

            let mut r = w.start(false);
            assert!(r.with(TEXT).to.starts_with("kate@example.net"));
            r.settle(&w);
            let d = w.drafts();
            assert_eq!(d.len(), 1, "{what:?}, reached {reached}: never a second draft");
            saved_whole(&d[0].1, what);
            assert!(r.with(TEXT).warnings.is_empty(), "Fini's own save is no change from elsewhere");
            assert!(!w.file().exists());
            r.quit();
        }
    }
}

/// Another device changes or takes away the draft between the two starts.
fn elsewhere(gone: bool, act: impl Fn(&World, &mut Run, AnyWindowHandle)) -> (World, Run, Vec<(String, String)>) {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    w.gmail.go_offline();
    r.quit();
    w.online();
    w.elsewhere(gone);
    let before = w.drafts();

    let mut r = w.start(false);
    r.settle(&w);
    let line = if gone { kept::GONE } else { kept::CHANGED };
    assert_eq!(r.with(TEXT).warnings, [line], "one line says why");
    assert_eq!(r.with(TEXT).save_status(0), None, "and nothing says it is saved");
    r.eng.borrow_mut().advance(600_000);
    r.settle(&w);
    assert_eq!(w.drafts(), before, "nothing is written before the person acts");
    assert!(!r.eng.borrow().busy(), "and nothing ticks");
    r.quit();
    assert_eq!(w.drafts(), before, "nor by quitting");

    let mut r = w.start(false);
    r.settle(&w);
    assert_eq!(r.with(TEXT).warnings, [line], "it still waits after another start");
    assert_eq!(w.drafts(), before);
    let win = r.windows(WindowKind::Compose)[0].1;
    act(&w, &mut r, win);
    r.settle(&w);
    (w, r, before)
}

fn is_a_new_draft(w: &World, r: &Run, before: &[(String, String)], text: &str) {
    let after = w.drafts();
    assert_eq!(after.len(), before.len() + 1, "a new draft");
    for b in before {
        assert!(after.contains(b), "the other device's draft is as it was");
    }
    let new = after.iter().find(|d| !before.contains(d)).unwrap();
    assert!(new.1.contains(text));
    assert_eq!(field(&new.1, "To"), "<kate@example.net>");
    assert!(r.with(TEXT).warnings.is_empty(), "the line has done its work");
    assert!(!w.file().exists());
    w.nothing_sent(r);
}

#[test]
fn cmp_56_changed_on_the_phone_in_between() {
    let (w, r, before) = elsewhere(false, |_, r, win| {
        r.type_text(win, "!");
        r.reach();
        r.eng.borrow_mut().advance(3_000);
    });
    is_a_new_draft(&w, &r, &before, "First words and the last!");
    r.quit();
}

#[test]
fn cmp_56_gone_in_between() {
    let (w, r, before) = elsewhere(true, |_, r, win| r.command(win, "fini.compose.save", None));
    is_a_new_draft(&w, &r, &before, TEXT);
    r.quit();
}

#[test]
fn cmp_56_a_kept_draft_leaves_the_file_when_it_is_discarded() {
    let (w, r, before) = elsewhere(false, |_, r, win| r.command(win, "fini.compose.discard", None));
    assert_eq!(w.drafts(), before, "the other device's draft stays");
    assert!(!w.file().exists());
    r.quit();
}

/// A reply from the last quit that asks, in its conversation: going past it,
/// or Done on that conversation, is no answer. Nothing is saved, and it asks
/// again when the person comes back, and after another start.
#[test]
fn cmp_56_going_past_a_kept_reply_does_not_answer_it() {
    for (gone, how) in [(false, "click"), (true, "click"), (false, "next"), (false, "view"), (false, "done"), (false, "esc")] {
        let w = world();
        let mut r = w.start(true);
        let main = r.windows(WindowKind::Viewer)[0].1;
        r.keys(main, "r");
        crate::arrive::arrive(&r.shared);
        r.type_text(main, "First words");
        r.command(main, "fini.compose.save", None);
        r.settle(&w);
        assert_eq!(w.drafts().len(), 1);
        r.type_text(main, " and the last");
        w.gmail.go_offline();
        r.quit();
        w.online();
        let draft: &'static str = w.drafts()[0].0.clone().leak();
        w.elsewhere(gone);
        let before = w.drafts();
        w.gmail.go_offline();

        // Without a network its window is closed and the draft opened again:
        // now it is in its conversation. Then Gmail is there.
        let mut r = w.start(false);
        let win = r.windows(WindowKind::Compose)[0].1;
        r.command(win, "window.close", None);
        let (view, main) = r.windows(WindowKind::Viewer).remove(0);
        r.command(main, "fini.draft.open", Some(draft));
        w.online();
        r.eng.borrow_mut().advance(60_000);
        r.settle(&w);
        let line = if gone { kept::GONE } else { kept::CHANGED };
        let state = |r: &mut Run| view.read_with(&r.cx, |v, _| (v.model.focused_thread(), v.model.compose.as_ref().map(|c| (c.placement, c.draft.reply_to.clone(), c.draft.body.text.clone()))));
        let inline = state(&mut r);
        let t = inline.0.clone().unwrap();
        assert_eq!(inline.1, Some((Placement::Inline, Some(t.clone()), TEXT.to_string())), "{how}");
        assert_eq!(r.with(TEXT).warnings, [line], "{how}: it asks");

        match how {
            "click" => {
                let h = main.downcast::<MainView>().unwrap();
                h.update(&mut r.cx, |v, window, cx| {
                    let i = v.model.list().iter().position(|x| x.thread != t).unwrap();
                    v.model.click_row(i, false);
                    v.after_change(window, cx);
                })
                .unwrap();
            }
            "next" => r.command(main, "fini.next", None),
            "view" => r.command(main, "fini.go_to.sent", None),
            "done" => r.command(main, "fini.done", None),
            // On the reply itself: the person's own answer.
            _ => {
                r.command(main, "fini.compose.close", None);
                r.settle(&w);
                assert_eq!(state(&mut r).1, None);
                assert_eq!(w.drafts().len(), before.len() + 1, "a new draft");
                assert!(r.with(TEXT).warnings.is_empty());
                r.quit();
                continue;
            }
        }
        r.cx.run_until_parked();
        assert_eq!(state(&mut r).1, None, "{how}: it closes");
        assert!(!r.eng.borrow().jobs.iter().any(|j| matches!(j, Job::SaveDraft { .. })), "{how}: no save");
        r.eng.borrow_mut().advance(600_000);
        r.settle(&w);
        assert_eq!(w.drafts(), before, "{how}: nothing is written");
        assert!(r.eng.borrow().draft_marks().replies.iter().any(|(_, x)| *x == t), "{how}: its row has the marker");

        if how == "done" {
            r.command(main, "fini.undo", None);
        }
        r.command(main, "fini.go_to.all_mail", None);
        main.downcast::<MainView>()
            .unwrap()
            .update(&mut r.cx, |v, window, cx| {
                let i = v.model.list().iter().position(|x| x.thread == t).expect("its row");
                v.model.click_row(i, false);
                v.after_change(window, cx);
            })
            .unwrap();
        r.command(main, "fini.open", None);
        assert_eq!(state(&mut r), inline, "{how}: back, in its conversation");
        assert_eq!(r.with(TEXT).warnings, [line], "{how}: it still asks");
        r.command(main, "fini.next", None);
        r.quit();
        assert_eq!(w.drafts(), before, "{how}: nor by quitting");

        let mut r = w.start(false);
        r.settle(&w);
        assert_eq!(r.with(TEXT).warnings, [line], "{how}: and after another start");
        assert_eq!(w.drafts(), before, "{how}");
        let win = r.windows(WindowKind::Compose)[0].1;
        r.type_text(win, "!");
        r.reach();
        r.eng.borrow_mut().advance(3_000);
        r.settle(&w);
        assert_eq!(w.drafts().len(), before.len() + 1, "{how}: an edit makes it a draft");
        w.nothing_sent(&r);
        r.quit();
    }
}

/// Before Gmail was looked at, a draft it had is not sent: it may be gone
/// because it was sent.
#[test]
fn cmp_56_a_kept_draft_is_not_sent_unseen() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    w.gmail.go_offline();
    r.quit();
    let mut r = w.start(false);
    r.settle(&w);
    let id = r.with(TEXT).id;
    assert!(r.eng.borrow_mut().preflight(id).is_err());
    w.online();
    r.eng.borrow_mut().advance(60_000);
    r.settle(&w);
    assert_eq!(r.eng.borrow_mut().preflight(id), Ok(None));
    r.quit();
}

#[test]
fn cmp_56_an_unreadable_file_is_set_aside() {
    let w = world();
    std::fs::write(w.file(), "{ not json").unwrap();
    let mut r = w.start(true);
    let said = r.shared.borrow().mailbox.notices.clone();
    assert!(said.iter().any(|n| n == kept::UNREADABLE), "{said:?}");
    let aside = w.dir.path().join("drafts.unreadable-1.json");
    assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ not json");
    // Fini works on, and keeps drafts in a new file.
    write(&w, &mut r, What::New);
    w.gmail.go_offline();
    r.quit();
    assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ not json");
    let r = w.start(false);
    r.with(TEXT);
    r.quit();
}

#[cfg(unix)]
#[test]
fn cmp_56_the_file_is_for_this_user_only() {
    use std::os::unix::fs::PermissionsExt;
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    w.gmail.go_offline();
    r.quit();
    assert_eq!(std::fs::metadata(w.file()).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!w.dir.path().join("drafts.tmp").exists());
}

/// Neither Gmail nor the disk takes it: ⌘Q says so and Fini stays.
#[test]
fn cmp_56_a_quit_that_would_lose_text_is_refused() {
    let w = world();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::New);
    // A folder in the file's place: it cannot be written.
    std::fs::create_dir_all(w.dir.path().join("drafts.json/x")).unwrap();
    w.gmail.go_offline();
    r.keys(win, "cmd-q");
    assert!(r.cx.has_pending_prompt(), "it says so");
    assert_eq!(r.cx.pending_prompt().unwrap().0, fini_app::compose::quit::REFUSED);
    assert_eq!(r.windows(WindowKind::Compose).len(), 1);
    assert!(!r.cx.update(fini_app::compose::quit::quit), "it does not quit");
    // Gmail alone is enough.
    w.online();
    assert!(r.cx.update(fini_app::compose::quit::quit));
    assert!(w.drafts()[0].1.contains(TEXT));
    r.quit();
}

/// Send Now and Quit, chosen with Tab and Enter, and then the quit is refused: the
/// sheet is gone and the keys work again, Enter too.
#[test]
fn cmp_56_after_a_refused_quit_the_keys_work_again() {
    use fini_app::compose::engine::QuitState;
    use fini_app::compose::store::{SendState, Snapshot, StoredSend};
    use fini_app::views::question;
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    let main = r.windows(WindowKind::Viewer)[0].clone();
    let held = |r: &Run, key: &str| {
        let mut e = r.eng.borrow_mut();
        let at = e.now() + 9_000;
        let account = e.backends.keys().next().unwrap().to_string();
        e.sends.push(StoredSend {
            key: key.into(),
            account,
            draft: None,
            thread: None,
            rfc822: b"Subject: Hi\r\n\r\nHello".to_vec().into(),
            release_at_ms: at,
            state: SendState::Held,
            done_thread: None,
            snapshot: Snapshot::default(),
            attempts: 0,
            next_try_ms: at,
            draft_gone: false,
            send_anyway: false,
            seen: Default::default(),
            unsure_since_ms: None,
            was: None,
        });
    };
    held(&r, "k1");
    std::fs::create_dir_all(w.dir.path().join("drafts.json/x")).unwrap();
    w.gmail.go_offline();

    r.keys(main.1, "cmd-q");
    assert_eq!(r.eng.borrow().quit, Some(QuitState::Asking));
    // The ring starts on Cancel (D197).
    r.keys(main.1, "shift-tab enter");
    for _ in 0..3 {
        r.settle(&w);
        // The app's own ticker takes the quit on.
        r.cx.executor().advance_clock(Duration::from_secs(1));
        r.cx.run_until_parked();
    }
    assert_eq!(w.send.sent().len(), 1, "the message is sent");
    assert_eq!(r.cx.pending_prompt().expect("Fini says so").0, fini_app::compose::quit::REFUSED);
    // macOS draws the alert: it takes the keys, and Enter's way up with them.
    let mut c = VisualTestContext::from_window(main.1, &mut r.cx);
    c.deactivate_window();
    r.cx.simulate_prompt_answer("OK");
    r.cx.run_until_parked();

    assert_eq!(r.eng.borrow().quit, None, "the sheet is gone");
    assert!(main.0.read_with(&r.cx, |v, _| question::asked(&v.model).is_none()));
    let at = |r: &Run| main.0.read_with(&r.cx, |v, _| v.model.focused_thread());
    let before = at(&r);
    r.keys(main.1, "j");
    assert_ne!(at(&r), before, "J goes to the list");
    // The next quit asks again, and Enter answers it.
    held(&r, "k2");
    r.keys(main.1, "cmd-q");
    assert_eq!(r.eng.borrow().quit, Some(QuitState::Asking));
    r.keys(main.1, "enter");
    assert_ne!(r.eng.borrow().quit, Some(QuitState::Asking));
    r.quit();
}

#[test]
fn cmp_56_a_removed_accounts_draft_still_opens() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.reach();
    let here = r.with(TEXT);
    w.gmail.go_offline();
    r.quit();
    w.online();
    // It was written in an account that is not in Settings any more.
    let mut f: serde_json::Value = serde_json::from_slice(&std::fs::read(w.file()).unwrap()).unwrap();
    f["drafts"][0]["composer"]["account"] = "old".into();
    f["drafts"][0]["composer"]["from"] = "old@example.org".into();
    f["drafts"][0]["composer"]["draft_id"] = "r-old".into();
    std::fs::write(w.file(), f.to_string()).unwrap();

    let mut r = w.start(false);
    assert_eq!(r.windows(WindowKind::Compose).len(), 1);
    let c = r.with(TEXT);
    assert_eq!(c.warnings, [kept::NO_ACCOUNT]);
    assert!(r.eng.borrow().needs_from(c.id), "From shows no address");
    r.settle(&w);
    assert!(w.drafts().is_empty(), "it is saved nowhere yet");
    assert!(r.eng.borrow_mut().preflight(c.id).is_err());
    assert!(!r.eng.borrow().busy());
    r.reach();
    let from = r.eng.borrow().identities.accounts[0].primary.clone();
    assert!(r.eng.borrow_mut().set_from(c.id, &from), "{from}");
    assert_eq!(r.with(TEXT).account, here.account);
    assert!(!r.eng.borrow().needs_from(c.id));
    r.settle(&w);
    assert!(w.drafts()[0].1.contains(TEXT));
    assert!(r.with(TEXT).warnings.is_empty());
    assert!(!w.file().exists());
    r.quit();
}

/// Nor is the one about formatting (REQ-CMP-55), at a log out for instance,
/// where Fini cannot wait for the answer.
#[test]
fn cmp_56_an_open_question_about_formatting_is_kept() {
    use fini_app::compose::engine::{DraftRef, OpenDraft};
    let w = world();
    let red = b"From: pat@example.com\r\nTo: kate@example.net\r\nSubject: Plans\r\nContent-Type: text/html\r\n\r\n<div>Hello <font color=\"#cc0000\">there</font></div>\r\n".to_vec();
    let d = w.rt.block_on(w.provider.create_draft(&DraftContent { rfc822: red, thread_id: None })).unwrap();
    let ids = w.ids();
    let mut r = w.start(true);
    r.reach();
    let account = r.eng.borrow().identities.accounts[0].account.clone();
    let token = r.eng.borrow_mut().fetch_draft(&account, DraftRef::Id(d.provider_draft_id));
    w.rt.block_on(compose::pump(&r.eng));
    let got = r.eng.borrow_mut().take_opened(token).unwrap().unwrap();
    let OpenDraft::Show(id, None) = r.eng.borrow_mut().open_draft(got, |_, _| None) else { panic!("opens") };
    {
        let mut e = r.eng.borrow_mut();
        let c = e.get_mut(id).unwrap();
        c.body = format!("{TEXT}. {}", c.body);
        c.touch(0);
        assert!(c.asks());
    }
    r.quit();
    assert_eq!(w.ids(), ids, "the quit saves nothing over it");
    let mut r = w.start(false);
    r.settle(&w);
    assert!(r.with(TEXT).asks(), "the question is still open");
    assert_eq!(w.ids(), ids);
    assert_eq!(r.windows(WindowKind::Compose).len(), 1);
    // Cancel still has the draft as it was opened.
    let win = r.windows(WindowKind::Compose)[0].1;
    r.command(win, "fini.compose.formatting.cancel", None);
    r.settle(&w);
    assert_eq!(w.ids(), ids);
    assert!(r.eng.borrow().unsaved().is_empty());
    r.quit();
}

/// A draft with formatting whose discard was undone while Gmail took no new
/// draft: the quit tries the save, and the file keeps it, byte for byte.
#[test]
fn cmp_10_formatting_put_back_outlives_a_quit() {
    use fini_app::compose::engine::{DraftRef, OpenDraft};
    for offline in [false, true] {
        let w = world();
        let red = b"From: pat@example.com\r\nTo: kate@example.net\r\nSubject: Plans\r\nMessage-ID: <red@phone.example>\r\nContent-Type: text/html\r\n\r\n<div>Hello <font color=\"#cc0000\">there</font></div>\r\n".to_vec();
        let d = w.rt.block_on(w.provider.create_draft(&DraftContent { rfc822: red.clone(), thread_id: None })).unwrap();
        let mut r = w.start(true);
        r.reach();
        let account = r.eng.borrow().identities.accounts[0].account.clone();
        // Its number in this run is not the one it gets in the next.
        let other = r.eng.borrow_mut().new_message(&account);
        r.eng.borrow_mut().discard(other);
        let token = r.eng.borrow_mut().fetch_draft(&account, DraftRef::Id(d.provider_draft_id));
        w.rt.block_on(compose::pump(&r.eng));
        let got = r.eng.borrow_mut().take_opened(token).unwrap().unwrap();
        let OpenDraft::Show(id, None) = r.eng.borrow_mut().open_draft(got, |_, _| None) else { panic!("opens") };
        let key = r.eng.borrow_mut().discard(id).unwrap();
        w.rt.block_on(compose::pump(&r.eng));
        assert!(w.drafts().is_empty());
        w.gmail.script(Some("POST"), "/drafts", 500, "{}", None, 100);
        r.eng.borrow_mut().restore_discard(&key).unwrap();
        w.rt.block_on(compose::pump(&r.eng));
        w.gmail.with(|s| s.clear_scripts());
        if offline {
            w.gmail.go_offline();
        }
        r.quit();
        if offline {
            w.online();
            assert!(w.drafts().is_empty());
            let mut r = w.start(false);
            let c = r.with("Hello");
            assert!(!c.asks(), "nothing is asked");
            // An edit and Cancel before Gmail is reached.
            r.eng.borrow_mut().take_jobs();
            r.eng.borrow_mut().get_mut(c.id).unwrap().touch(0);
            r.eng.borrow_mut().answer_formatting(c.id, false);
            assert_eq!(r.with("Hello").id, c.id);
            r.settle(&w);
            assert!(!r.with("Hello").dirty());
            r.quit();
        }
        let d = w.drafts();
        assert_eq!(d.len(), 1, "offline: {offline}");
        assert_eq!(d[0].1.as_bytes(), red, "byte for byte");
    }
}

/// The quit finds that the phone changed the draft too: both texts are in
/// Gmail, and the next start still asks. Each answer leaves one draft.
#[test]
fn cmp_10_a_conflict_outlives_a_quit() {
    for (keep, offline) in [(true, false), (false, false), (true, true), (false, true)] {
        let w = world();
        let mut r = w.start(true);
        write(&w, &mut r, What::InGmail);
        w.elsewhere(false);
        if offline {
            // Found while Fini runs; the quit cannot save the second draft.
            r.reach();
            let id = r.with(TEXT).id;
            r.eng.borrow_mut().save_now(id);
            for f in compose::engine::job_futures(&r.eng) {
                let d = w.rt.block_on(f).unwrap();
                r.eng.borrow_mut().apply(d);
            }
            assert!(r.with(TEXT).conflict.is_some());
            r.eng.borrow_mut().take_jobs();
            r.eng.borrow_mut().get_mut(id).unwrap().saving = false;
            w.gmail.go_offline();
        }
        r.quit();
        if offline {
            w.online();
        }
        assert_eq!(w.drafts().len(), if offline { 1 } else { 2 });
        let mut r = w.start(false);
        r.settle(&w);
        assert_eq!(w.drafts().len(), 2, "both are in Gmail");
        assert_eq!(r.with(TEXT).conflict.expect("it still asks").other_body, "From the phone");
        let win = r.windows(WindowKind::Compose)[0].1;
        r.command(win, if keep { "fini.compose.keep_this" } else { "fini.compose.use_other" }, None);
        r.settle(&w);
        let d = w.drafts();
        assert_eq!(d.len(), 1, "keep: {keep}, offline: {offline}");
        assert!(d[0].1.contains(if keep { TEXT } else { "From the phone" }));
        w.nothing_sent(&r);
        r.quit();
    }
}

/// The answer is given, then Fini ends before the other draft is deleted.
#[test]
fn cmp_10_the_other_version_is_deleted_after_a_quit() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    w.elsewhere(false);
    r.quit();
    let mut r = w.start(false);
    r.settle(&w);
    let win = r.windows(WindowKind::Compose)[0].1;
    w.gmail.go_offline();
    r.command(win, "fini.compose.keep_this", None);
    r.settle(&w);
    r.quit();
    w.online();
    assert_eq!(w.drafts().len(), 2);
    let mut r = w.start(false);
    r.settle(&w);
    let d = w.drafts();
    assert_eq!(d.len(), 1);
    assert!(d[0].1.contains(TEXT));
    r.quit();
    assert!(!std::fs::read_to_string(w.file()).unwrap_or_default().contains("\"message\""), "nothing is left to delete");
}

/// Discarded without a network: no window and no text is left, and the draft
/// goes at the next start all the same, also when Fini was killed.
#[test]
fn cmp_10_a_discard_is_finished_after_a_quit() {
    for killed in [false, true] {
        let w = world();
        let mut r = w.start(true);
        let win = write(&w, &mut r, What::InGmail);
        w.gmail.go_offline();
        r.command(win, "fini.compose.discard", None);
        r.settle(&w);
        if killed {
            let file = std::fs::read(w.file()).expect("written at once");
            r.quit();
            std::fs::write(w.file(), file).unwrap();
        } else {
            r.quit();
        }
        w.online();
        assert_eq!(w.drafts().len(), 1);
        let mut r = w.start(false);
        assert_eq!(r.windows(WindowKind::Compose).len(), 0);
        r.settle(&w);
        assert!(w.drafts().is_empty(), "killed: {killed}");
        r.quit();
    }
}

/// A list of drafts can arrive before Fini looked at a draft from the last
/// quit: the look decides, not the list.
#[test]
fn cmp_10_a_list_leaves_a_draft_from_the_last_quit_to_its_look() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    r.quit();
    w.elsewhere(false);
    let mut r = w.start(false);
    r.eng.borrow_mut().take_jobs();
    crate::compose::sync_all(&r.eng);
    w.rt.block_on(compose::pump(&r.eng));
    r.reach();
    assert!(r.with(TEXT).warnings.is_empty());
    r.settle(&w);
    r.reach();
    assert_eq!(r.windows(WindowKind::Compose).len(), 0, "as REQ-CMP-56 says");
    assert!(!r.eng.borrow().busy());
    r.quit();
}

/// Discarded without a network, then opened again from Drafts: the file has
/// no delete any more, so a new run does not make it.
#[test]
fn cmp_10_a_draft_opened_again_leaves_the_file_too() {
    let w = world();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    r.command(win, "fini.compose.save", None);
    r.settle(&w);
    w.gmail.go_offline();
    r.command(win, "fini.compose.discard", None);
    r.settle(&w);
    let losers = || {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(w.file()).unwrap_or(b"{}".to_vec())).unwrap();
        v["losers"].as_array().map_or(0, |l| l.len())
    };
    assert_eq!(losers(), 1);
    w.online();
    let draft: &'static str = w.drafts()[0].0.clone().leak();
    let main = r.windows(WindowKind::Viewer)[0].1;
    r.command(main, "fini.draft.open", Some(draft));
    w.rt.block_on(compose::pump(&r.eng));
    r.reach();
    assert!(r.eng.borrow().draft_here(draft).is_some(), "it is open");
    assert_eq!(losers(), 0);
    r.quit();
}

/// A file that names a draft both as open and as one to delete: it stays.
#[test]
fn cmp_10_an_open_draft_in_the_file_is_not_deleted() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    r.quit();
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(w.file()).unwrap()).unwrap();
    let c = v["drafts"][0]["composer"].clone();
    v["losers"] = serde_json::json!([{ "account": c["account"], "draft": c["draft_id"], "seen": { "message": c["base"], "tried": [] }, "why": "Discarded", "after": null }]);
    std::fs::write(w.file(), v.to_string()).unwrap();
    let id = w.drafts()[0].0.clone();
    let mut r = w.start(false);
    // Before the look at the draft itself.
    r.eng.borrow_mut().take_jobs();
    r.eng.borrow_mut().autosave();
    assert!(!r.eng.borrow_mut().take_jobs().iter().any(|j| matches!(j, compose::engine::Job::DropDraft { .. })), "no delete is asked for");
    assert_eq!(w.drafts()[0].0, id);
    r.windows(WindowKind::Compose);
    r.quit();
}

/// Changed on the phone after Fini looked at it in the new run: the version
/// that look found is what the next save is compared with.
#[test]
fn cmp_10_a_draft_from_the_last_quit_knows_its_version() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    r.quit();
    let mut r = w.start(false);
    r.settle(&w);
    r.reach();
    w.elsewhere(false);
    let win = r.windows(WindowKind::Compose)[0].1;
    r.type_text(win, " of all");
    r.command(win, "fini.compose.save", None);
    r.settle(&w);
    let d = w.drafts();
    assert_eq!(d.len(), 2, "{d:?}");
    assert!(d.iter().any(|(_, raw)| raw.contains("From the phone")));
    assert!(d.iter().any(|(_, raw)| raw.contains(&format!("{TEXT} of all"))));
    r.quit();
}

/// The file of a Fini that knew none of this is read as it is.
#[test]
fn cmp_10_an_older_file_of_kept_drafts_is_read() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    w.gmail.go_offline();
    r.quit();
    w.online();
    let mut f: serde_json::Value = serde_json::from_slice(&std::fs::read(w.file()).unwrap()).unwrap();
    f.as_object_mut().unwrap().remove("losers").expect("written now");
    let c = f["drafts"][0]["composer"].as_object_mut().unwrap();
    for k in ["base", "unanswered", "draft_gone", "formatted"] {
        c.remove(k).expect(k);
    }
    std::fs::write(w.file(), serde_json::to_vec(&f).unwrap()).unwrap();
    let mut r = w.start(false);
    r.settle(&w);
    assert!(r.eng.borrow().kept_read);
    let d = w.drafts();
    assert_eq!(d.len(), 1);
    saved_whole(&d[0].1, What::InGmail);
    r.quit();
}

#[test]
fn cmp_56_attachments_and_bcc_come_back() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.reach();
    let id = r.with("First words").id;
    {
        let mut e = r.eng.borrow_mut();
        e.attach(id, Attachment { name: "terms.pdf".into(), mime: "application/pdf".into(), bytes: vec![0, 159, 255, 10], inline_cid: None });
        e.get_mut(id).unwrap().bcc = "lee@example.net".into();
        e.take_jobs();
    }
    w.gmail.go_offline();
    r.quit();
    w.online();
    let mut r = w.start(false);
    let c = r.with(TEXT);
    assert_eq!((c.attachments[0].name.as_str(), c.attachments[0].bytes.as_slice()), ("terms.pdf", &[0u8, 159, 255, 10][..]));
    assert_eq!(c.bcc, "lee@example.net");
    r.settle(&w);
    let raw = w.drafts()[0].1.clone();
    assert!(raw.contains("terms.pdf") && field(&raw, "Bcc").contains("lee@example.net"));
    let ids = w.ids();
    r.quit();

    // Saved, it comes back with its file too, and keeps it.
    let mut r = w.start(false);
    r.settle(&w);
    assert_eq!(w.ids(), ids);
    assert_eq!(r.with(TEXT).attachments[0].bytes, [0u8, 159, 255, 10]);
    let win = r.windows(WindowKind::Compose)[0].1;
    r.type_text(win, "!");
    r.reach();
    r.eng.borrow_mut().advance(3_000);
    r.settle(&w);
    let d = w.drafts();
    assert_eq!((d.len(), &d[0].0), (1, &ids[0].0));
    assert!(d[0].1.contains(&format!("{TEXT}!")) && d[0].1.contains("terms.pdf") && field(&d[0].1, "Bcc").contains("lee@example.net"));
    r.quit();
}

/// Gmail had all of it, and another device went on with it or sent it: there
/// is nothing to protect here, so its window does not stay.
#[test]
fn cmp_56_a_saved_draft_that_went_on_elsewhere_is_not_reopened() {
    for gone in [false, true] {
        let w = world();
        let mut r = w.start(true);
        write(&w, &mut r, What::InGmail);
        r.quit();
        w.elsewhere(gone);
        let ids = w.ids();
        let mut r = w.start(false);
        r.settle(&w);
        r.reach();
        assert_eq!(r.windows(WindowKind::Compose).len(), 0, "gone {gone}");
        assert_eq!(r.windows(WindowKind::Viewer).len(), 1);
        assert!(r.eng.borrow().composers.is_empty() && !r.eng.borrow().busy());
        r.quit();
        assert_eq!(w.ids(), ids, "nothing is written");
        assert!(!w.file().exists());
        let mut r = w.start(false);
        assert_eq!(r.windows(WindowKind::Compose).len(), 0);
        r.quit();
    }
}

/// The same, but a letter was typed: before Gmail answered, or after its
/// answer and before the window closed.
#[test]
fn cmp_56_a_letter_typed_around_the_look_is_not_lost() {
    for (gone, answered) in [(false, false), (true, false), (false, true), (true, true)] {
        let w = world();
        let mut r = w.start(true);
        write(&w, &mut r, What::InGmail);
        r.quit();
        w.elsewhere(gone);
        let before = w.drafts();
        let mut r = w.start(false);
        let win = r.windows(WindowKind::Compose)[0].1;
        if answered {
            r.settle(&w);
        }
        r.type_text(win, "!");
        r.settle(&w);
        r.reach();
        r.settle(&w);
        assert_eq!(r.windows(WindowKind::Compose).len(), 1, "gone {gone}, answered {answered}");
        is_a_new_draft(&w, &r, &before, &format!("{TEXT}!"));
        r.quit();
    }
}

/// A list of drafts can be behind, right after a save above all. Only Gmail's
/// "not found" about the draft itself says that it is gone.
#[test]
fn cmp_56_a_list_that_lacks_the_draft_does_not_mean_gone() {
    for saved in [true, false] {
        let w = world();
        let mut r = w.start(true);
        write(&w, &mut r, What::InGmail);
        if !saved {
            w.gmail.go_offline();
        }
        r.quit();
        if !saved {
            w.online();
        }
        w.gmail.with(|s| s.drafts_list_lags = true);
        let mut r = w.start(false);
        r.settle(&w);
        r.reach();
        r.settle(&w);
        assert_eq!(r.windows(WindowKind::Compose).len(), 1, "saved {saved}: its window stays");
        assert!(r.with(TEXT).warnings.is_empty(), "saved {saved}: no line");
        r.quit();
        w.gmail.with(|s| s.drafts_list_lags = false);
        let d = w.drafts();
        assert_eq!(d.len(), 1, "saved {saved}: still one draft");
        saved_whole(&d[0].1, What::InGmail);
    }
}

/// The words are the same, the text is not: it goes to Gmail all the same.
#[test]
fn cmp_56_line_breaks_alone_are_saved_too() {
    let w = world();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    r.command(win, "fini.compose.save", None);
    r.settle(&w);
    let had = w.drafts();
    assert!(had[0].1.contains(TEXT));
    r.keys(win, "alt-left enter enter");
    w.gmail.go_offline();
    r.quit();
    w.online();
    let mut r = w.start(false);
    r.settle(&w);
    let d = w.drafts();
    assert_eq!((d.len(), &d[0].0), (1, &had[0].0), "one draft, the same one");
    assert!(!d[0].1.contains(TEXT), "the line breaks are in Gmail: {}", d[0].1);
    assert!(!w.file().exists());
    r.quit();
}

/// Started without a network, a saved draft is there, and still the same one.
#[test]
fn cmp_56_a_saved_draft_opens_offline_too() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    r.quit();
    let ids = w.ids();
    w.gmail.go_offline();
    let mut r = w.start(false);
    r.settle(&w);
    assert!(r.with(TEXT).to.starts_with("kate@example.net"));
    assert!(r.eng.borrow().busy(), "it looks again by itself");
    r.quit();
    assert_eq!(w.kept()[0]["saved"], true);
    w.online();
    let mut r = w.start(false);
    r.settle(&w);
    r.reach();
    assert_eq!(r.windows(WindowKind::Compose).len(), 1);
    assert_eq!(w.ids(), ids);
    r.quit();
}

/// Fini may know the other device's version from a list of drafts before it
/// looked at this one. A quit then must not take it for the text's own base.
#[test]
fn cmp_56_a_newer_version_seen_before_the_look_is_not_written_over() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    w.gmail.go_offline();
    r.quit();
    w.online();
    w.elsewhere(false);
    let before = w.drafts();
    let r = w.start(false);
    crate::compose::sync_all(&r.eng);
    w.rt.block_on(compose::pump(&r.eng));
    w.gmail.go_offline();
    r.quit();
    w.online();
    let mut r = w.start(false);
    r.settle(&w);
    assert_eq!(r.with(TEXT).warnings, [kept::CHANGED]);
    assert_eq!(w.drafts(), before);
    r.quit();
}

/// A window whose draft left the file went on in Gmail (Fini was killed since
/// the last quit): with its old text only it would start a second draft.
#[test]
fn cmp_56_a_window_without_its_draft_is_not_reopened() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    r.quit();
    std::fs::remove_file(w.file()).unwrap();
    let mut r = w.start(false);
    assert_eq!(r.windows(WindowKind::Compose).len(), 0);
    assert_eq!(r.windows(WindowKind::Viewer).len(), 1);
    r.quit();
    // With a file that cannot be read, its text is all there is.
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.quit();
    std::fs::write(w.file(), "{ not json").unwrap();
    let mut r = w.start(false);
    assert_eq!(r.windows(WindowKind::Compose).len(), 1);
    r.quit();
}

#[test]
fn cmp_56_a_saved_draft_of_a_removed_account_is_not_reopened() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    r.quit();
    let mut f: serde_json::Value = serde_json::from_slice(&std::fs::read(w.file()).unwrap()).unwrap();
    f["drafts"][0]["composer"]["account"] = "old".into();
    std::fs::write(w.file(), f.to_string()).unwrap();
    let mut r = w.start(false);
    assert_eq!(r.windows(WindowKind::Compose).len(), 0);
    r.quit();
}

/// Letters typed while a save is on its way are saved too, and both answers
/// are waited for.
#[test]
fn cmp_56_a_save_already_under_way_is_waited_for() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.reach();
    let results = Results::default();
    for f in compose::job_futures(&r.eng) {
        r.cx.update(|_| results.run(f));
    }
    let id: ComposerId = r.with("First words").id;
    assert!(r.eng.borrow().get(id).unwrap().saving);
    {
        let mut e = r.eng.borrow_mut();
        let c = e.get_mut(id).unwrap();
        c.body = format!("{TEXT} of all");
        c.touch(0);
    }
    save_unsaved(&r.eng, &results, WAIT);
    let d = w.drafts();
    assert_eq!(d.len(), 1);
    assert!(d[0].1.contains("and the last of all"));
    assert!(r.eng.borrow().unsaved().is_empty());
    r.quit();
}

/// Gmail never answers: the quit goes on after its time.
#[test]
fn cmp_56_the_wait_ends() {
    assert_eq!(WAIT, Duration::from_secs(5));
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.reach();
    let id = r.with("First words").id;
    {
        let mut e = r.eng.borrow_mut();
        // Its call is lost.
        e.get_mut(id).unwrap().saving = true;
        e.jobs.clear();
    }
    let t = Instant::now();
    save_unsaved(&r.eng, &Results::default(), Duration::from_millis(200));
    let took = t.elapsed();
    assert!(took >= Duration::from_millis(200) && took < Duration::from_secs(2), "{took:?}");
    assert_eq!(r.eng.borrow().unsaved(), [id]);
    r.eng.borrow_mut().get_mut(id).unwrap().saving = false;
    r.quit();
}

/// The file is there before the wait ends: macOS may end Fini during it.
#[test]
fn cmp_56_the_file_is_written_before_the_wait() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.reach();
    let id = r.with(TEXT).id;
    {
        let mut e = r.eng.borrow_mut();
        // Its call is lost.
        e.get_mut(id).unwrap().saving = true;
        e.jobs.clear();
    }
    let file = w.file();
    let seen = std::thread::spawn(move || {
        let t = Instant::now();
        while !file.exists() && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Instant::now()
    });
    let (shared, wait) = (r.shared.clone(), Duration::from_millis(1_500));
    let results = Results::default();
    r.cx.update(|cx| compose::quit::before_quit(cx, &shared, &results, wait)).unwrap();
    let after = Instant::now().duration_since(seen.join().unwrap());
    assert!(after > Duration::from_millis(700), "written {after:?} before the end");
    r.eng.borrow_mut().get_mut(id).unwrap().saving = false;
    r.quit();
}

/// A message on its way out stays the Outbox's.
#[test]
fn cmp_56_quitting_sends_nothing() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.reach();
    let id = r.with("First words").id;
    let (_, at) = r.eng.borrow_mut().hold(id, None).unwrap();
    r.eng.borrow_mut().set_clock(at + 1);
    r.eng.borrow_mut().release_due(false);
    save_unsaved(&r.eng, &Results::default(), WAIT);
    assert_eq!(w.send.sent().len(), 0);
    assert!(r.eng.borrow().unsaved().is_empty(), "a message being sent is no draft to keep");
    r.eng.borrow_mut().keep_unsaved().unwrap();
    assert!(!w.file().exists());
    assert_eq!(r.eng.borrow().sends.len(), 1);
    r.quit();
    assert_eq!(w.send.sent().len(), 0);
}

// ------------------------------------ the Outbox when Fini ends

/// Fini on an Outbox file of its own, and whether it has ended.
struct Mail {
    w: World,
    r: Run,
    main: AnyWindowHandle,
    link: Box<dyn FnMut(Vec<String>)>,
    ring: fini_platform::log::ActivityRing,
    _on: (tracing::subscriber::DefaultGuard, tracing::Dispatch),
    _logs: tempfile::TempDir,
}

impl World {
    fn outbox(&self) -> PathBuf {
        self.dir.path().join("outbox-2.json")
    }

    /// The disk takes no Outbox: folders are where its new file is written.
    fn disk_full(&self, full: bool) {
        for name in ["tmp", "beside.tmp"] {
            let tmp = self.outbox().with_extension(name);
            if full { std::fs::create_dir(tmp) } else { std::fs::remove_dir(tmp) }.unwrap();
        }
    }

    /// The subjects of the messages in the Outbox after the next start.
    fn next_start(&self) -> Vec<String> {
        let r = self.start(false);
        compose::use_file_store(&r.shared, self.outbox());
        let v = r.eng.borrow().sends.iter().map(|s| s.snapshot.subject.clone()).collect();
        r.quit();
        v
    }
}

impl Mail {
    /// A message was just sent and is in its hold.
    fn held(saved: bool) -> Mail {
        let w = world();
        let mut r = w.start(true);
        compose::use_file_store(&r.shared, w.outbox());
        r.settle(&w);
        let (link, queue) = fini_app::launch::links::receiver();
        r.cx.update(|cx| fini_app::launch::links::watch(cx, queue));
        let logs = tempfile::tempdir().unwrap();
        let (ring, _on) = crate::reopen::log_ring(logs.path());
        if !saved {
            w.disk_full(true);
        }
        let main = r.windows(WindowKind::Viewer)[0].1;
        let win = write(&w, &mut r, What::New);
        r.keys(win, "cmd-enter");
        let m = Mail { w, r, main, link: Box::new(link), ring, _on, _logs: logs };
        assert_eq!(m.states(), [fini_app::compose::store::SendState::Held]);
        assert_eq!(m.r.eng.borrow().save_failed, !saved);
        m
    }

    /// The person is offline by choice and the hold is over: it is queued.
    fn queued(saved: bool) -> Mail {
        let mut m = Mail::held(saved);
        m.offline();
        m.r.eng.borrow_mut().advance(60_000);
        m.ticks();
        assert!(matches!(m.states()[..], [fini_app::compose::store::SendState::Queued { .. }]), "{:?}", m.states());
        assert_eq!(m.r.eng.borrow().save_failed, !saved);
        m
    }

    fn offline(&mut self) {
        self.r.command(self.main, "fini.toggle_offline", None);
        assert!(!self.r.eng.borrow().online);
    }

    fn states(&self) -> Vec<fini_app::compose::store::SendState> {
        self.r.eng.borrow().sends.iter().map(|s| s.state.clone()).collect()
    }

    /// The app's own ticker, and the provider's answers.
    fn ticks(&mut self) {
        for _ in 0..3 {
            self.r.settle(&self.w);
            self.r.cx.executor().advance_clock(Duration::from_secs(1));
            self.r.cx.run_until_parked();
        }
    }

    /// Fini has told macOS to end it: from then on it refuses mail links.
    fn ended(&mut self) -> bool {
        (self.link)(vec!["mailto:later@x.example".into()]);
        self.ring.lines().iter().any(|l| l.text.contains("Fini is ending"))
    }

    fn asks(&self) -> bool {
        self.r.eng.borrow().quit == Some(fini_app::compose::engine::QuitState::Asking) || self.r.cx.has_pending_prompt()
    }

    /// Fini ended, and the message is sent or in the next start's Outbox.
    fn is_kept(mut self) {
        assert!(self.ended() && !self.asks(), "Fini ends");
        self.r.quit();
        let sent = self.w.send.sent().len();
        assert_eq!(sent + self.w.next_start().len(), 1);
    }

    /// Fini asks and does not end, and the message still waits.
    fn stays(mut self) {
        assert!(!self.ended(), "Fini stays open");
        assert!(self.asks());
        assert_eq!(self.states().len(), 1);
        self.r.quit();
    }
}

/// Fini ends without a question, and the next start has the message.
#[test]
fn cmp_31_the_next_start_has_a_queued_message() {
    let mut m = Mail::queued(true);
    m.r.keys(m.main, "cmd-q");
    m.is_kept();
}

/// The same after Go Offline and Send Now and Quit.
#[test]
fn cmp_38_the_next_start_has_a_message_after_send_now_and_quit_offline() {
    let mut m = Mail::held(true);
    m.offline();
    m.r.keys(m.main, "cmd-q");
    assert!(m.asks());
    m.r.keys(m.main, "tab tab enter");
    m.ticks();
    m.is_kept();
}

/// Log out, shut down or the Dock's Quit: only the quit hook runs. It saves
/// the Outbox again.
#[test]
fn cmp_31_the_outbox_is_saved_again_at_a_log_out() {
    let m = Mail::queued(false);
    m.w.disk_full(false);
    m.r.quit();
    assert_eq!(m.w.next_start(), ["Plans"]);
}

/// A write that has no answer yet as Fini ends: the message is saved at once.
#[test]
fn cmp_38_a_quit_does_not_wait_for_a_write_under_way() {
    let m = Mail::held(true);
    {
        let mut e = m.r.eng.borrow_mut();
        let account = fini_core::ids::AccountId::new(e.sends[0].account.clone());
        let id = e.new_message(&account);
        let c = e.get_mut(id).unwrap();
        (c.to, c.subject, c.body) = ("kate@example.net".into(), "Other".into(), "Other words".into());
        e.hold(id, None).unwrap();
        // The write is started, and never heard of again.
        assert!(e.outbox_waits());
        e.jobs.clear();
    }
    m.r.quit();
    let mut next = m.w.next_start();
    next.sort();
    assert_eq!(next, ["Other", "Plans"]);
}

/// ⌘Q saves the Outbox again.
#[test]
fn cmp_31_the_outbox_is_saved_again_at_a_quit() {
    let mut m = Mail::queued(false);
    m.w.disk_full(false);
    m.r.keys(m.main, "cmd-q");
    m.is_kept();
}

/// The message in the Outbox's file, if it is there.
fn in_file(w: &World) -> bool {
    w.outbox().exists() && String::from_utf8_lossy(&crate::outbox_file::bytes(&w.outbox())).contains("\"subject\":\"Plans\"")
}

/// The Outbox is saved again before the quit question, which then offers the
/// next launch.
#[test]
fn cmp_38_the_quit_question_saves_the_outbox_first() {
    let mut m = Mail::held(false);
    m.w.disk_full(false);
    m.r.keys(m.main, "cmd-q");
    assert!(m.asks() && in_file(&m.w) && !m.r.eng.borrow().save_failed);
    m.r.keys(m.main, "tab enter");
    m.is_kept();
}

/// Every end that Fini starts itself saves before macOS is told.
#[test]
fn cmp_31_a_quit_saves_the_outbox_before_fini_ends() {
    let mut m = Mail::queued(false);
    m.w.disk_full(false);
    assert!(m.r.cx.update(compose::quit::quit));
    assert!(in_file(&m.w));
    m.is_kept();
}

/// In the quit hook the Outbox comes before the wait for a draft.
#[test]
fn cmp_31_the_outbox_is_saved_before_the_wait_for_drafts() {
    let mut m = Mail::queued(false);
    write(&m.w, &mut m.r, What::New);
    m.r.reach();
    let id = m.r.with(TEXT).id;
    {
        let mut e = m.r.eng.borrow_mut();
        // Its call gets no answer.
        e.get_mut(id).unwrap().saving = true;
        e.jobs.clear();
        e.online = true;
    }
    m.w.disk_full(false);
    let file = m.w.outbox();
    let had = std::fs::metadata(&file).ok().and_then(|f| f.modified().ok());
    let seen = std::thread::spawn(move || {
        let t = Instant::now();
        while std::fs::metadata(&file).ok().and_then(|f| f.modified().ok()) == had && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Instant::now()
    });
    let (shared, wait) = (m.r.shared.clone(), Duration::from_millis(1_500));
    m.r.cx.update(|cx| compose::quit::before_quit(cx, &shared, &Results::default(), wait)).unwrap();
    let after = Instant::now().duration_since(seen.join().unwrap());
    assert!(after > Duration::from_millis(700) && in_file(&m.w), "saved {after:?} before the end");
    m.r.eng.borrow_mut().get_mut(id).unwrap().saving = false;
    m.r.quit();
}

/// Discard, Edit and Undo hold at the next start, also when the Outbox cannot
/// be written, and however Fini ends. The text of Edit and Undo is a draft.
#[test]
fn cmp_31_discard_edit_and_undo_hold_at_the_next_start() {
    for crash in [false, true] {
        for (queued, how) in [(true, "discard"), (true, "edit"), (false, "discard"), (false, "undo")] {
            let case = format!("queued {queued}, {how}, crash {crash}");
            let mut m = if queued { Mail::queued(true) } else { Mail::held(true) };
            assert!(in_file(&m.w), "{case}");
            m.w.disk_full(true);
            let key = m.r.eng.borrow().sends[0].key.clone();
            if how == "undo" {
                m.r.eng.borrow_mut().cancel_hold(&key).unwrap();
            } else {
                m.r.eng.borrow_mut().outbox_action(&key, how);
            }
            m.r.disk();
            assert!(!in_file(&m.w), "{case}: at once");
            assert!(!m.r.eng.borrow().save_failed, "{case}");
            if crash {
                // Nothing runs at the end. The draft had time to be saved.
                m.r.eng.borrow_mut().advance(3_000);
                m.ticks();
                fini_app::integration::runtime::uninstall();
                std::mem::forget(m.r);
            } else {
                m.r.keys(m.main, "cmd-q");
                assert!(m.ended(), "{case}: nothing to ask");
                m.r.quit();
            }
            m.w.disk_full(false);

            let mut r = m.w.start(false);
            compose::use_file_store(&r.shared, m.w.outbox());
            assert!(r.eng.borrow().sends.is_empty(), "{case}");
            r.settle(&m.w);
            r.eng.borrow_mut().advance(120_000);
            r.settle(&m.w);
            assert_eq!(m.w.send.sent().len(), 0, "{case}: nothing is sent");
            if how != "discard" {
                let saved = m.w.drafts().iter().filter(|d| d.1.contains(TEXT)).count();
                assert_eq!(saved, 1, "{case}: its text is a draft");
            }
            r.quit();
        }
    }
}

// ------------------------- the Outbox keeps what was decided, with more than one message

/// How a message left the Outbox.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Left {
    Discard,
    Edit,
    Undo,
    /// The provider has it, and Fini knows.
    Gone,
    /// The provider has it, and Fini ended before its answer.
    Unanswered,
}

/// The compose window closes on Send, before the Outbox's file has the
/// message. Its countdown comes up in the main window, in place of an older
/// toast, as soon as the file has it and not at the next tick.
#[test]
fn cmp_28_the_countdown_comes_up_in_the_main_window_once_it_is_saved() {
    let w = world();
    let mut r = w.start(true);
    compose::use_file_store(&r.shared, w.outbox());
    r.settle(&w);
    r.cx.executor().allow_parking();
    let win = write(&w, &mut r, What::New);
    let (main, h) = r.windows(WindowKind::Viewer).remove(0);
    r.cx.update(|cx| main.update(cx, |v, _| v.model.toast = Some("Older".into())));
    r.eng.borrow_mut().take_jobs();
    let shared = r.shared.clone();
    r.cx.update(|cx| compose::drive(cx, &shared, Default::default()));
    let toast = |r: &Run| main.read_with(&r.cx, |v, _| v.model.toast.as_deref().map(str::to_string));
    let v = win.downcast::<MainView>().unwrap();
    v.update(&mut r.cx, |v, w, cx| v.run("fini.send", None, w, cx)).unwrap();
    assert_eq!(toast(&r).as_deref(), Some("Older"));
    let t = Instant::now();
    while toast(&r).as_deref() == Some("Older") && t.elapsed() < Duration::from_secs(5) {
        r.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(toast(&r).as_deref(), Some("Sending in 10 s · Undo"));
    assert!(std::fs::read_to_string(w.outbox()).unwrap().contains("Plans"));
    assert!(r.windows(WindowKind::Compose).is_empty());
    let _ = h;
    fini_app::views::compose::set_driver(std::rc::Rc::new(|_| {}));
}

/// The subjects of what reached the provider.
fn went(w: &World) -> Vec<String> {
    let mut v: Vec<String> = w.send.sent_raw().iter().map(|m| fini_mime::ParsedMessage::parse(m).subject.unwrap_or_default()).collect();
    v.sort();
    v
}

/// "Plans" and "Other" are in the Outbox's file. With `full`, no save works
/// from then on. "Plans" leaves the Outbox, and Fini ends. The next start
/// keeps to that, and "Other" is sent or waits.
fn one_of_two_leaves(how: Left, crash: bool, full: bool) {
    let case = format!("{how:?}, crash {crash}, full {full}");
    let queued = matches!(how, Left::Discard | Left::Edit);
    let mut m = Mail::held(true);
    m.r.settle(&m.w);
    let first = m.r.eng.borrow().sends[0].key.clone();
    let release = m.r.eng.borrow().sends[0].release_at_ms;
    {
        // "Other" is written a little later, so its hold ends later.
        let mut e = m.r.eng.borrow_mut();
        e.advance(2_000);
        let account = fini_core::ids::AccountId::new(e.sends[0].account.clone());
        let id = e.new_message(&account);
        let c = e.get_mut(id).unwrap();
        (c.to, c.subject, c.body) = ("kate@example.net".into(), "Other".into(), "Other words".into());
        e.hold(id, None).unwrap();
        crate::outbox_beside::disk(&mut e);
    }
    if queued {
        m.offline();
        m.r.eng.borrow_mut().advance(60_000);
        m.ticks();
    }
    let text = std::fs::read_to_string(m.w.outbox()).unwrap();
    assert!(in_file(&m.w) && text.contains("\"subject\":\"Other\""), "{case}");
    if full {
        m.w.disk_full(true);
    }
    let wanted: usize = match how {
        Left::Discard | Left::Edit => {
            let choice = if how == Left::Edit { "edit" } else { "discard" };
            m.r.eng.borrow_mut().outbox_action(&first, choice);
            0
        }
        Left::Undo => {
            m.r.eng.borrow_mut().cancel_hold(&first).unwrap();
            0
        }
        Left::Gone | Left::Unanswered => {
            m.r.eng.borrow_mut().set_clock(release);
            compose::tick_engine(&m.r.shared, &m.r.eng);
            m.r.disk();
            // Its text goes to the provider, whose answer may come too late.
            let jobs = compose::engine::job_futures(&m.r.eng);
            for f in jobs {
                let done = m.w.rt.block_on(f);
                if let (Left::Gone, Some(d)) = (how, done) {
                    m.r.eng.borrow_mut().apply(d);
                }
            }
            1
        }
    };
    m.r.disk();
    assert_eq!(went(&m.w).len(), wanted, "{case}: before the end");
    let left: Vec<String> = m.r.eng.borrow().sends.iter().map(|s| s.snapshot.subject.clone()).collect();
    assert_eq!(left.contains(&"Plans".to_string()), how == Left::Unanswered, "{case}");
    assert!(left.contains(&"Other".to_string()) && m.r.eng.borrow().save_failed == full, "{case}");
    if crash {
        fini_app::integration::runtime::uninstall();
        std::mem::forget(m.r);
    } else {
        // Log out: only the quit hook runs.
        m.r.quit();
    }
    if full {
        m.w.disk_full(false);
    }

    let mut r = m.w.start(false);
    compose::use_file_store(&r.shared, m.w.outbox());
    r.settle(&m.w);
    for _ in 0..3 {
        r.eng.borrow_mut().advance(120_000);
        r.settle(&m.w);
    }
    let sent = went(&m.w);
    let plans = sent.iter().filter(|s| *s == "Plans").count();
    let other = sent.iter().filter(|s| *s == "Other").count() + r.eng.borrow().sends.iter().filter(|s| s.snapshot.subject == "Other").count();
    r.quit();
    assert_eq!(other, 1, "{case}: the other message is there once");
    assert_eq!(plans, wanted, "{case}: what was decided holds");
}

#[test]
fn cmp_31_one_of_two_discarded_then_a_crash() {
    one_of_two_leaves(Left::Discard, true, true);
}

#[test]
fn cmp_31_one_of_two_discarded_then_a_log_out() {
    one_of_two_leaves(Left::Discard, false, true);
}

#[test]
fn cmp_31_one_of_two_edited_then_a_crash() {
    one_of_two_leaves(Left::Edit, true, true);
}

#[test]
fn cmp_31_one_of_two_edited_then_a_log_out() {
    one_of_two_leaves(Left::Edit, false, true);
}

#[test]
fn cmp_31_one_of_two_undone_then_a_crash() {
    one_of_two_leaves(Left::Undo, true, true);
}

#[test]
fn cmp_31_one_of_two_undone_then_a_log_out() {
    one_of_two_leaves(Left::Undo, false, true);
}

#[test]
fn cmp_31_one_of_two_gone_then_a_crash() {
    one_of_two_leaves(Left::Gone, true, true);
}

#[test]
fn cmp_31_one_of_two_gone_then_a_log_out() {
    one_of_two_leaves(Left::Gone, false, true);
}

#[test]
fn cmp_31_one_of_two_gone_without_an_answer_then_a_crash() {
    one_of_two_leaves(Left::Unanswered, true, true);
}

#[test]
fn cmp_31_one_of_two_gone_without_an_answer_then_a_log_out() {
    one_of_two_leaves(Left::Unanswered, false, true);
}

/// The same with a disk that works.
#[test]
fn cmp_31_one_of_two_leaves_a_saved_outbox() {
    for how in [Left::Discard, Left::Edit, Left::Undo, Left::Gone] {
        for crash in [false, true] {
            one_of_two_leaves(how, crash, false);
        }
    }
}

/// ⌘Q while a message is queued and the Outbox could not be saved.
#[test]
fn cmp_31_a_queued_message_that_is_not_saved_keeps_fini_open() {
    let mut m = Mail::queued(false);
    m.r.keys(m.main, "cmd-q");
    m.stays();
}

/// Send Now and Quit after Go Offline: nothing can be sent.
#[test]
fn cmp_38_send_now_and_quit_offline_asks_again() {
    let mut m = Mail::held(false);
    m.offline();
    m.r.keys(m.main, "cmd-q");
    assert!(m.asks());
    m.r.keys(m.main, "tab tab enter");
    m.ticks();
    m.stays();
}

/// The same online, when Gmail does not take it.
#[test]
fn cmp_38_send_now_and_quit_asks_again_when_gmail_refuses() {
    let mut m = Mail::held(false);
    *m.w.send.fail_status.lock().unwrap() = Some(503);
    m.r.keys(m.main, "cmd-q");
    m.r.keys(m.main, "tab tab enter");
    m.ticks();
    m.stays();
}

/// ⌘Q in the Sync Activity window during a hold.
#[test]
fn cmp_38_a_quit_from_sync_activity_asks() {
    let mut m = Mail::held(false);
    let origin = m.main;
    m.r.cx.update(|cx| fini_app::views::activity::open(cx, Some(origin)));
    m.r.cx.run_until_parked();
    let win = m.r.cx.windows().into_iter().find(|w| w.downcast::<fini_app::views::activity::SyncActivityView>().is_some()).unwrap();
    let mut c = VisualTestContext::from_window(win, &mut m.r.cx);
    c.dispatch_action(fini_app::app::QuitApp);
    c.run_until_parked();
    m.stays();
}

/// The file that says which windows were open.
fn windows_file(w: &World) -> String {
    std::fs::read_to_string(Session::path_in(w.dir.path())).unwrap()
}

/// The file of windows has a draft's words while Fini is closed, and not once its draft is
/// open again: what is sent, discarded or removed then is in no file (D264).
#[test]
fn win_20_the_words_leave_the_file_of_windows_once_the_draft_is_open() {
    use std::os::unix::fs::PermissionsExt;
    let w = world();
    let file = Session::path_in(w.dir.path());
    std::fs::write(&file, "{}").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    w.gmail.go_offline();
    r.quit();
    assert!(windows_file(&w).contains(TEXT));
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "only this user reads it, whatever the older file was");
    // Twice: the second start follows one that ended without a quit.
    for _ in 0..2 {
        let mut r = w.start(false);
        assert_eq!(r.windows(WindowKind::Compose).len(), 1);
        r.with(TEXT);
        assert!(!windows_file(&w).contains(TEXT));
        fini_app::integration::runtime::uninstall();
    }
}

/// A reply in a mail window comes back from the kept drafts alone.
#[test]
fn win_20_a_reply_in_a_mail_window_is_not_in_the_file_of_windows() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::Reply);
    w.gmail.go_offline();
    r.quit();
    assert!(!windows_file(&w).contains(TEXT));
    w.start(false).with(TEXT);
}

/// Words that only the file of windows has open, and stay in it until the next quit: the
/// kept drafts can't be read, or an older Fini did not write them.
#[test]
fn win_20_words_that_are_nowhere_else_stay_in_the_file_of_windows() {
    for older in [false, true] {
        let w = world();
        let mut r = w.start(true);
        write(&w, &mut r, What::New);
        w.gmail.go_offline();
        r.quit();
        if older {
            std::fs::remove_file(w.file()).unwrap();
            let mut s = Session::load(w.dir.path());
            s.windows.iter_mut().for_each(|w| w.kept = None);
            s.save(w.dir.path()).unwrap();
        } else {
            std::fs::write(w.file(), "damaged").unwrap();
        }
        for start in 1..=2 {
            let mut r = w.start(false);
            r.reach();
            r.with(TEXT);
            assert!(windows_file(&w).contains(TEXT), "start {start}, older: {older}");
            fini_app::integration::runtime::uninstall();
        }
    }
}

/// The kept drafts can't be opened for a moment, nor set aside: their window has the words.
/// At the start after that they can, and the draft opens once, whole.
#[cfg(target_os = "macos")]
#[test]
fn win_20_a_draft_opens_once_when_the_kept_drafts_can_be_read_again() {
    use std::os::unix::fs::PermissionsExt;
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    w.gmail.go_offline();
    r.quit();
    let locked = |yes: bool| {
        let flag = |f| assert!(std::process::Command::new("/usr/bin/chflags").arg(f).arg(w.file()).status().unwrap().success());
        flag("nouchg");
        std::fs::set_permissions(w.file(), std::fs::Permissions::from_mode(if yes { 0 } else { 0o600 })).unwrap();
        if yes {
            flag("uchg");
        }
    };
    locked(true);
    let mut r = w.start(false);
    r.reach();
    assert!(r.with(TEXT).to.is_empty(), "the words alone");
    fini_app::integration::runtime::uninstall();
    locked(false);
    let mut r = w.start(false);
    r.reach();
    assert_eq!(r.windows(WindowKind::Compose).len(), 1);
    assert!(!r.with(TEXT).to.is_empty(), "the whole draft");
    fini_app::integration::runtime::uninstall();
}

#[path = "draft_reading.rs"]
mod draft_reading;

#[path = "quit_anywhere.rs"]
mod quit_anywhere;

#[path = "quit_slow_disk.rs"]
mod quit_slow_disk;
