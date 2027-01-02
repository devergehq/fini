//! A draft that Fini can't read stays in Gmail as it is, and the others open
//! and are saved as usual (decisions.md D224). A mark in the text
//! (`fini_core::fault`) makes one step of the reading fail. Calls to Gmail run
//! as in the app: each on its executor, the answers applied on this thread.

use super::*;
use async_trait::async_trait;
use fini_app::compose::composer::Formatted;
use fini_app::compose::elsewhere::{not_shown, stays, Why};
use fini_app::compose::engine::{job_futures, DraftRef, OpenDraft, AUTOSAVE_MS};
use fini_app::compose::store::{SendState, UNSURE_WAIT_MS};
use fini_core::ids::AccountId;
use fini_provider::model::*;
use fini_provider::provider::{ProviderError, ProviderResult};
use std::sync::Mutex;

fn mark(step: &str) -> String {
    format!("fini-test-fault:{step};")
}

fn plain(text: &str) -> Vec<u8> {
    format!("From: pat@example.com\r\nTo: kate@example.net\r\nSubject: Plans\r\n\r\n{text}\r\n").into_bytes()
}

fn html(text: &str) -> Vec<u8> {
    format!("From: pat@example.com\r\nTo: kate@example.net\r\nSubject: Plans\r\nContent-Type: text/html\r\n\r\n<div>{text}</div>\r\n").into_bytes()
}

/// Gmail, where the work on some calls fails before or after Gmail did it.
struct Through {
    gmail: Arc<dyn Provider>,
    fails: Mutex<Vec<(&'static str, bool)>>,
    calls: Mutex<Vec<&'static str>>,
}

impl Through {
    fn before(&self, call: &'static str) {
        self.calls.lock().unwrap().push(call);
        self.at(call, false);
    }
    fn at(&self, call: &'static str, after: bool) {
        let now = self.fails.lock().unwrap().contains(&(call, after));
        assert!(!now, "PRIVATE WORDS of {call}");
    }
    fn fail(&self, what: &[(&'static str, bool)]) {
        *self.fails.lock().unwrap() = what.to_vec();
    }
    fn count(&self, call: &str) -> usize {
        self.calls.lock().unwrap().iter().filter(|c| **c == call).count()
    }
}

#[async_trait]
impl Provider for Through {
    fn kind(&self) -> ProviderKind {
        self.gmail.kind()
    }
    async fn list_mailboxes(&self) -> ProviderResult<Vec<Mailbox>> {
        self.gmail.list_mailboxes().await
    }
    async fn list_messages(&self, page: Option<&str>) -> ProviderResult<Page<MessageRef>> {
        self.gmail.list_messages(page).await
    }
    async fn get_messages(&self, ids: &[String]) -> ProviderResult<Vec<MessageMeta>> {
        self.gmail.get_messages(ids).await
    }
    async fn get_raw(&self, id: &str) -> ProviderResult<Vec<u8>> {
        self.before("get_raw");
        self.gmail.get_raw(id).await
    }
    async fn current_cursor(&self) -> ProviderResult<SyncCursor> {
        self.gmail.current_cursor().await
    }
    async fn changes_since(&self, cursor: &SyncCursor) -> ProviderResult<ChangeSet> {
        self.gmail.changes_since(cursor).await
    }
    fn translate(&self, message_id: &str, verb: &TriageVerb) -> LabelOp {
        self.gmail.translate(message_id, verb)
    }
    async fn apply_label_ops(&self, ops: &[LabelOp]) -> ProviderResult<()> {
        self.gmail.apply_label_ops(ops).await
    }
    async fn ensure_label(&self, name: &str) -> ProviderResult<String> {
        self.gmail.ensure_label(name).await
    }
    async fn list_drafts(&self) -> ProviderResult<Vec<Draft>> {
        self.before("list_drafts");
        self.gmail.list_drafts().await
    }
    async fn create_draft(&self, content: &DraftContent) -> ProviderResult<Draft> {
        self.before("write");
        let r = self.gmail.create_draft(content).await;
        self.at("write", true);
        if self.fails.lock().unwrap().contains(&("answer", true)) {
            return Err(ProviderError::Offline("the answer was lost".into()));
        }
        r
    }
    async fn update_draft(&self, id: &str, content: &DraftContent) -> ProviderResult<Draft> {
        self.before("write");
        let r = self.gmail.update_draft(id, content).await;
        self.at("write", true);
        if self.fails.lock().unwrap().contains(&("later answers", true)) {
            return Err(ProviderError::Offline("the answer was lost".into()));
        }
        r
    }
    async fn delete_draft(&self, id: &str) -> ProviderResult<()> {
        self.before("delete");
        let r = self.gmail.delete_draft(id).await;
        self.at("delete", true);
        r
    }
    async fn draft_now(&self, id: &str) -> ProviderResult<Option<Draft>> {
        self.before("draft_now");
        self.gmail.draft_now(id).await
    }
    async fn get_draft(&self, id: &str) -> ProviderResult<(Draft, Vec<u8>)> {
        self.before("get_draft");
        self.gmail.get_draft(id).await
    }
    async fn list_send_as(&self) -> ProviderResult<Vec<SendAsAlias>> {
        self.before("send_as");
        self.gmail.list_send_as().await
    }
    async fn find_sent(&self, rfc822: &[u8]) -> ProviderResult<Option<MessageRef>> {
        self.before("find_sent");
        self.gmail.find_sent(rfc822).await
    }
    async fn read_state_record(&self) -> ProviderResult<Option<serde_json::Value>> {
        self.gmail.read_state_record().await
    }
    async fn write_state_record(&self, body: &serde_json::Value) -> ProviderResult<()> {
        self.gmail.write_state_record(body).await
    }
}

/// A world whose calls to Gmail can be made to fail.
fn through() -> (World, Arc<Through>) {
    let mut w = world();
    let t = Arc::new(Through { gmail: w.provider.clone(), fails: Mutex::default(), calls: Mutex::default() });
    w.provider = t.clone();
    (w, t)
}

impl World {
    fn on_phone(&self, raw: Vec<u8>) {
        let id = self.ids()[0].0.clone();
        self.rt.block_on(self.provider.update_draft(&id, &DraftContent { rfc822: raw, thread_id: None })).unwrap();
    }

    fn add(&self, raw: Vec<u8>) -> String {
        self.rt.block_on(self.provider.create_draft(&DraftContent { rfc822: raw, thread_id: None })).unwrap().provider_draft_id
    }

    /// The draft in Gmail that has this text, or none.
    fn has(&self, text: &str) -> usize {
        self.drafts().iter().filter(|(_, raw)| raw.contains(text)).count()
    }

    fn asides(&self) -> usize {
        std::fs::read_dir(self.dir.path()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("unreadable")).count()
    }
}

impl Run {
    /// Every call that waits, and its answer: each has one.
    fn answers(&mut self, w: &World) {
        for _ in 0..10 {
            let calls = job_futures(&self.eng);
            for f in calls {
                let results = Results::default();
                w.rt.block_on(results.run(f)).expect("every call ends");
                let mut n = 0;
                while let Some(done) = results.take() {
                    n += 1;
                    self.eng.borrow_mut().apply(done);
                }
                assert_eq!(n, 1, "every call is answered");
            }
        }
    }

    fn tick(&mut self, w: &World) {
        compose::tick_engine(&self.shared, &self.eng);
        self.answers(w);
        self.cx.run_until_parked();
    }

    /// No save of a message just begun has started yet.
    fn never_saved(&mut self) {
        self.reach();
        let mut e = self.eng.borrow_mut();
        e.jobs.clear();
        for c in e.composers.values_mut() {
            c.saving = false;
        }
    }

    /// Time goes on, with a tick each half second.
    fn wait(&mut self, w: &World, ticks: usize) {
        for _ in 0..ticks {
            self.eng.borrow_mut().advance(500);
            self.tick(w);
        }
    }

    fn account(&self) -> AccountId {
        let e = self.eng.borrow();
        let first = e.identities.accounts.first().map(|a| a.account.clone());
        first.unwrap_or_else(|| e.composers.values().next().expect("a message").account.clone())
    }

    fn sync(&mut self, w: &World) {
        let a = self.account();
        self.eng.borrow_mut().sync_drafts(&a);
        self.answers(w);
    }

    fn said(&self) -> Vec<String> {
        self.shared.borrow().mailbox.notices.clone()
    }

    /// A save failed: its own window says that Fini tries again, and the
    /// banner nothing (D268).
    fn says_it_in_its_window(&self) {
        let e = self.eng.borrow();
        assert!(e.composers.keys().any(|id| e.tries_again(*id)));
        assert!(self.said().is_empty() && e.notices.is_empty(), "{:?}", self.said());
    }

    fn told(&self, line: &str) -> usize {
        self.said().iter().chain(&self.eng.borrow().notices).filter(|n| n.starts_with(line)).count()
    }

    /// Fini ended without its quit hook.
    fn ended(self) {
        fini_app::integration::runtime::uninstall();
    }
}

/// Another message is written, saved, and is in Gmail once.
fn another_is_saved(w: &World, r: &mut Run) {
    let a = r.account();
    let id = {
        let mut e = r.eng.borrow_mut();
        let id = e.new_message(&a);
        e.get_mut(id).unwrap().body = "Another text".into();
        e.edited(id);
        id
    };
    r.answers(w);
    let c = r.eng.borrow().get(id).unwrap().clone();
    assert!(!c.dirty() && !c.saving, "another draft is saved as usual");
    assert_eq!(w.has("Another text"), 1);
}

// ------------------------------------------------------------- at a start

#[test]
fn cmp_56_a_kept_draft_that_cannot_be_read_in_gmail_is_not_written_over() {
    // Gmail has just what Fini saved.
    let w = world();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    r.type_text(win, &mark("parse"));
    r.command(win, "fini.compose.save", None);
    r.settle(&w);
    r.quit();
    let (before, file) = (w.drafts(), std::fs::read(w.file()).unwrap());
    for _ in 0..2 {
        std::fs::write(w.file(), &file).unwrap();
        let mut r = w.start(false);
        r.wait(&w, 6);
        assert!(!r.with(TEXT).dirty() && r.with(TEXT).warnings.is_empty(), "it opens as usual");
        another_is_saved(&w, &mut r);
        r.ended();
        w.rt.block_on(async {
            for d in w.provider.list_drafts().await.unwrap() {
                if d.provider_draft_id != before[0].0 {
                    w.provider.delete_draft(&d.provider_draft_id).await.unwrap();
                }
            }
        });
        assert_eq!(w.drafts(), before);
    }

    // It was changed on the phone, and text here never got to Gmail.
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    w.gmail.go_offline();
    r.quit();
    w.online();
    w.on_phone(plain(&mark("parse")));
    let before = w.drafts();
    for _ in 0..2 {
        let mut r = w.start(false);
        r.wait(&w, 6);
        assert_eq!(r.with(TEXT).warnings, [kept::CHANGED], "it asks");
        assert_eq!(w.drafts(), before, "nothing is written");
        another_is_saved(&w, &mut r);
        let ids = w.ids();
        w.rt.block_on(w.provider.delete_draft(&ids.iter().find(|i| i.0 != before[0].0).unwrap().0)).unwrap();
        r.ended();
    }
    let mut r = w.start(false);
    r.wait(&w, 6);
    let win = r.windows(WindowKind::Compose)[0].1;
    r.type_text(win, "!");
    r.reach();
    r.wait(&w, 10);
    assert!(!r.with(TEXT).dirty());
    assert_eq!((w.drafts().len(), w.has(&mark("parse"))), (2, 1), "both are there");
    assert!(w.drafts().contains(&before[0]), "the phone's is as it was");
    r.ended();
}

/// What stands for a text that could not be read is in the file. A Fini that
/// can read it finds something else there.
#[test]
fn cmp_56_a_text_that_can_be_read_after_an_update_is_not_taken_for_finis_own() {
    use sha2::Digest;
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    w.gmail.go_offline();
    r.quit();
    w.online();
    w.on_phone(plain("From the phone"));
    let hex: String = sha2::Sha256::digest(plain("From the phone")).iter().map(|b| format!("{b:02x}")).collect();
    let mut file: serde_json::Value = serde_json::from_slice(&std::fs::read(w.file()).unwrap()).unwrap();
    file["drafts"][0]["tried"] = serde_json::json!([format!("bytes:{hex}")]);
    file["losers"] = serde_json::json!([]);
    std::fs::write(w.file(), file.to_string()).unwrap();
    let before = w.drafts();
    let mut r = w.start(false);
    r.wait(&w, 6);
    assert_eq!(r.with(TEXT).warnings, [kept::CHANGED], "it asks");
    assert_eq!(w.drafts(), before);
    let win = r.windows(WindowKind::Compose)[0].1;
    r.command(win, "fini.compose.save", None);
    r.wait(&w, 6);
    assert_eq!(w.drafts().len(), 2, "and keeps both");
    assert!(w.drafts().contains(&before[0]));
    r.ended();
}

#[test]
fn cmp_56_an_entry_that_cannot_be_read_leaves_the_others() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.reach();
    w.gmail.go_offline();
    let a = r.account();
    for text in ["The second", "The third"] {
        let mut e = r.eng.borrow_mut();
        let id = e.new_message(&a);
        let c = e.get_mut(id).unwrap();
        c.body = text.into();
        c.touch(0);
    }
    r.quit();
    assert_eq!(w.kept().len(), 3);
    let whole = std::fs::read_to_string(w.file()).unwrap();
    let aside = w.dir.path().join("drafts.unreadable-1.json");
    // Its reading fails, or it is damaged.
    for bad in [whole.replacen("The second", &mark("entry"), 1), whole.replacen("\"The second\"", "12", 1)] {
        assert_ne!(bad, whole);
        std::fs::write(w.file(), &bad).unwrap();
        // The new file can't be written: the next start does not add a copy.
        std::fs::create_dir(w.dir.path().join("drafts.1.tmp")).unwrap();
        for _ in 0..2 {
            let r = w.start(false);
            assert_eq!(r.said(), [kept::SOME_UNREADABLE]);
            r.with(TEXT);
            r.with("The third");
            assert_eq!(r.eng.borrow().composers.len(), 2);
            r.ended();
            assert_eq!(w.asides(), 1);
            assert_eq!(std::fs::read_to_string(w.file()).unwrap(), bad);
        }
        std::fs::remove_dir(w.dir.path().join("drafts.1.tmp")).unwrap();
        w.start(false).ended();
        assert_eq!(w.kept().len(), 2, "the file is written anew at once");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), bad, "the old one has another name");
        for _ in 0..2 {
            let r = w.start(false);
            assert!(r.said().is_empty(), "it is said once");
            r.with("The third");
            r.ended();
        }
        assert_eq!(w.asides(), 1);
        std::fs::remove_file(&aside).unwrap();
    }
}

#[test]
fn cmp_31_a_message_that_cannot_be_read_leaves_the_rest_of_the_outbox() {
    let m = Mail::held(true);
    let good = std::fs::read_to_string(m.w.outbox()).unwrap();
    let mut lines = good.trim_end().split('\n');
    let (_, line) = (lines.next().unwrap(), lines.next().unwrap());
    let other = line.replacen("Plans", &mark("entry"), 1);
    assert_ne!(other, line);
    std::fs::write(m.w.outbox(), format!("{{\"version\":2,\"messages\":2}}\n{other}\n{line}\n")).unwrap();
    let store = fini_app::compose::store::JsonFileStore::new(m.w.outbox());
    let loaded = fini_app::compose::store::SendStore::load(&store);
    assert_eq!(loaded.sends.len(), 1);
    assert!(loaded.say.unwrap().starts_with("Fini could not read every message in its Outbox."));
    assert_eq!(m.w.asides(), 1);

    // The older file, too.
    std::fs::remove_file(m.w.outbox()).unwrap();
    std::fs::write(m.w.dir.path().join("outbox.json"), format!("[{other},{line}]")).unwrap();
    let store = fini_app::compose::store::JsonFileStore::new(m.w.outbox());
    assert_eq!(fini_app::compose::store::SendStore::load(&store).sends.len(), 1);
    assert_eq!(m.w.asides(), 2);
}

#[test]
fn cmp_56_a_draft_kept_byte_for_byte_leaves_the_others() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    r.reach();
    w.gmail.go_offline();
    let a = r.account();
    {
        let mut e = r.eng.borrow_mut();
        let other = e.new_message(&a);
        let c = e.get_mut(other).unwrap();
        c.body = "Another".into();
        c.formatted = Some(Box::new(Formatted { opened: c.clone(), raw: plain(&mark("parse")), unsaved: true }));
    }
    r.quit();
    assert_eq!(w.kept().len(), 2, "both are kept");
    w.online();
    let mut r = w.start(false);
    r.wait(&w, 6);
    assert_eq!((w.has(TEXT), w.has(&mark("parse")), w.drafts().len()), (1, 1, 2), "both are saved");
    r.ended();
}

// ------------------------------------------------- changed on another device

#[test]
fn cmp_10_a_version_that_cannot_be_read_changes_nothing_in_the_window() {
    for raw in [plain(&mark("parse")), html(&mark("form"))] {
        let w = world();
        let mut r = w.start(true);
        let win = write(&w, &mut r, What::InGmail);
        r.command(win, "fini.compose.save", None);
        r.settle(&w);
        w.on_phone(raw.clone());
        let theirs = w.drafts();
        for _ in 0..3 {
            r.sync(&w);
            r.command(win, "fini.compose.tick", None);
            r.wait(&w, 6);
        }
        let c = r.with(TEXT);
        assert!(!c.dirty() && c.conflict.is_none());
        assert_eq!(c.warnings, [fini_app::compose::elsewhere::UNREAD]);
        assert_eq!(w.drafts(), theirs, "nothing is written");

        // An edit finds the other version: both stay, whatever is chosen.
        r.type_text(win, "!");
        r.reach();
        r.wait(&w, 10);
        assert!(r.with(TEXT).conflict.is_some());
        assert_eq!(w.drafts().len(), 2);
        assert!(w.drafts().contains(&theirs[0]));
        let id = r.with(TEXT).id;
        r.command(win, "fini.compose.use_other", None);
        assert!(r.with(TEXT).conflict.unwrap().unread, "the banner says so");
        assert!(r.with(TEXT).conflict.is_some(), "the question stays");
        r.wait(&w, 6);
        assert_eq!(w.drafts().len(), 2, "and so does the text here");
        r.command(win, "fini.compose.keep_this", None);
        r.wait(&w, 100);
        assert!(r.eng.borrow().get(id).unwrap().conflict.is_none());
        assert_eq!(w.drafts().len(), 2);
        assert!(w.drafts().contains(&theirs[0]), "nobody has seen it, so it is not deleted");
        r.ended();
    }
}

/// The question outlives a quit, and with it that nobody saw that version.
#[test]
fn cmp_10_an_unread_version_stays_after_a_quit() {
    let w = world();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    w.on_phone(plain(&mark("parse")));
    r.command(win, "fini.compose.save", None);
    r.answers(&w);
    r.type_text(win, " and more");
    w.gmail.go_offline();
    r.quit();
    w.online();
    let mut r = w.start(false);
    r.wait(&w, 6);
    assert!(r.with(TEXT).conflict.unwrap().unread);
    let win = r.windows(WindowKind::Compose)[0].1;
    r.command(win, "fini.compose.keep_this", None);
    r.wait(&w, 100);
    assert_eq!((w.drafts().len(), w.has(&mark("parse"))), (2, 1));
    r.ended();
}

#[test]
fn cmp_10_once_the_version_can_be_read_it_comes_as_usual() {
    let w = world();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    r.command(win, "fini.compose.save", None);
    r.settle(&w);
    w.on_phone(plain(&mark("parse")));
    r.sync(&w);
    w.on_phone(plain("From the phone"));
    r.sync(&w);
    r.command(win, "fini.compose.tick", None);
    assert_eq!(r.with("From the phone").warnings, [fini_app::compose::elsewhere::REPLACED]);
    r.ended();
}

/// Discarded offline, then a quit, and the phone changes the draft meanwhile:
/// the next start still says which one stays. With and without the subject in
/// the file.
#[test]
fn cmp_10_a_draft_that_stays_is_named_after_a_quit() {
    for known in [true, false] {
        let w = world();
        let mut r = w.start(true);
        let win = write(&w, &mut r, What::InGmail);
        r.command(win, "fini.compose.save", None);
        r.settle(&w);
        w.gmail.go_offline();
        r.command(win, "fini.compose.discard", None);
        r.settle(&w);
        r.quit();
        if !known {
            let text = std::fs::read_to_string(w.file()).unwrap();
            let older = text.replacen("\"subject\":\"Plans\"", "\"unknown\":0", 1);
            assert_ne!(text, older);
            std::fs::write(w.file(), older).unwrap();
        }
        w.online();
        w.on_phone(plain("From the phone"));
        let before = w.drafts();
        let mut r = w.start(false);
        r.wait(&w, 100);
        assert_eq!(w.drafts(), before, "{known}");
        assert_eq!(r.said(), known.then(|| stays("Plans", Why::Discarded)).into_iter().collect::<Vec<_>>());
        assert!(!r.eng.borrow().busy(), "{known}");
        r.ended();
    }
}

#[test]
fn cmp_10_a_delete_leaves_a_version_that_cannot_be_read() {
    let w = world();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    w.on_phone(plain(&mark("parse")));
    let before = w.drafts();
    r.command(win, "fini.compose.discard", None);
    r.wait(&w, 100);
    assert_eq!(w.drafts(), before);
    assert_eq!(r.told(&stays("Plans", Why::Discarded)), 1);
    assert!(!r.eng.borrow().busy(), "it is not asked again");
    r.ended();
}

// ------------------------------------------------------------------ opening

#[test]
fn cmp_47_a_draft_that_cannot_be_read_is_not_opened() {
    let w = world();
    let mut r = w.start(true);
    r.reach();
    let a = r.account();
    for raw in [plain(&mark("parse")), html(&mark("form"))] {
        let id = w.add(raw);
        let before = w.drafts();
        let n = r.eng.borrow().composers.len();
        let token = r.eng.borrow_mut().fetch_draft(&a, DraftRef::Id(id));
        r.answers(&w);
        let got = r.eng.borrow_mut().take_opened(token).unwrap();
        match got {
            Err(line) => assert_eq!(line, not_shown()),
            Ok(f) => assert_eq!(r.eng.borrow_mut().open_draft(f, |_, _| None), OpenDraft::Unread),
        }
        assert_eq!(r.eng.borrow().composers.len(), n);
        r.wait(&w, 10);
        assert_eq!(w.drafts(), before);
    }
    // From the list, in the window: the line is said once for each.
    r.sync(&w);
    let main = r.windows(WindowKind::Viewer)[0].1;
    for (n, (id, _)) in w.ids().into_iter().enumerate() {
        r.command(main, "fini.draft.open", Some(Box::leak(id.into_boxed_str())));
        r.answers(&w);
        r.command(main, "fini.compose.tick", None);
        assert_eq!(r.said(), vec![not_shown(); n + 1]);
        assert!(r.windows(WindowKind::Compose).is_empty());
    }
    assert_eq!(not_shown(), "Fini couldn't open this draft. It is still in Gmail.");
    let id = w.add(plain("A good one"));
    let token = r.eng.borrow_mut().fetch_draft(&a, DraftRef::Id(id));
    r.answers(&w);
    let got = r.eng.borrow_mut().take_opened(token).unwrap().unwrap();
    assert!(matches!(r.eng.borrow_mut().open_draft(got, |_, _| None), OpenDraft::Show(..)));
    r.ended();
}

// ------------------------------------------------------------------- saving

#[test]
fn cmp_56_a_kept_text_is_saved_beside_a_draft_that_cannot_be_read() {
    let w = world();
    let mut r = w.start(true);
    write(&w, &mut r, What::New);
    w.gmail.go_offline();
    r.quit();
    w.online();
    w.add(plain(&mark("parse")));
    let before = w.drafts();
    let mut r = w.start(false);
    r.wait(&w, 6);
    assert!(!r.with(TEXT).dirty());
    assert_eq!((w.drafts().len(), w.has(TEXT)), (2, 1));
    assert!(w.drafts().contains(&before[0]));
    r.ended();
}

/// The first save arrived and its answer was lost; what Gmail has can't be
/// read back. Its Message-ID is found in the lines of its header.
#[test]
fn cmp_09_a_save_without_an_answer_makes_one_more_draft_at_most() {
    let (w, t) = through();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::New);
    r.type_text(win, &mark("parse"));
    r.never_saved();
    t.fail(&[("answer", true)]);
    r.command(win, "fini.compose.save", None);
    r.answers(&w);
    let first = w.drafts();
    assert_eq!(first.len(), 1);
    // No answer to any later one either.
    r.wait(&w, 60);
    assert_eq!(w.drafts().len(), 2, "one more, however often it is tried");
    assert!(w.drafts().contains(&first[0]), "the first is as it was");
    assert!(r.with(TEXT).conflict.is_some_and(|c| c.unread));
    let writes = t.count("write");
    r.wait(&w, 60);
    assert_eq!(t.count("write"), writes);
    // The answers are back, and the person writes on.
    t.fail(&[]);
    r.type_text(win, "!");
    r.reach();
    r.wait(&w, 60);
    assert_eq!(w.drafts().len(), 2);
    assert!(w.drafts().contains(&first[0]));
    // The text here is not lost: a quit keeps it.
    r.quit();
    assert!(w.kept()[0]["composer"]["body"].as_str().unwrap().ends_with('!'));
}

/// The same after a start: nothing is made until the person does something.
#[test]
fn cmp_56_a_kept_text_finds_its_own_draft_by_the_lines_of_its_header() {
    let (w, t) = through();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::New);
    r.type_text(win, &mark("parse"));
    r.never_saved();
    t.fail(&[("answer", true)]);
    r.quit();
    t.fail(&[]);
    let first = w.drafts();
    assert_eq!(first.len(), 1);
    let mut r = w.start(false);
    r.wait(&w, 60);
    assert_eq!(w.drafts(), first);
    assert_eq!(r.with(TEXT).warnings, [kept::CHANGED]);
    let win = r.windows(WindowKind::Compose)[0].1;
    r.type_text(win, "!");
    r.reach();
    r.wait(&w, 60);
    assert_eq!(w.drafts().len(), 2);
    assert!(w.drafts().contains(&first[0]));
    r.ended();
}

/// The work on a save fails, before Gmail wrote or after it.
#[test]
fn cmp_09_a_save_whose_work_fails_is_tried_again_after_an_edit() {
    for what in [What::New, What::InGmail] {
        for after in [false, true] {
            let (w, t) = through();
            let mut r = w.start(true);
            let win = write(&w, &mut r, what);
            let had = w.drafts().len();
            r.never_saved();
            t.fail(&[("write", after)]);
            let from = t.count("write");
            r.eng.borrow_mut().advance(AUTOSAVE_MS);
            r.wait(&w, 200);
            assert_eq!(t.count("write") - from, 1, "{what:?} {after}: one try");
            assert_eq!(w.drafts().len(), (had + usize::from(after)).min(1));
            assert!(r.said().is_empty(), "{:?}", r.said());
            assert!(r.with(TEXT).dirty() && !r.with(TEXT).saving);

            // An edit is one more try, and says nothing new.
            r.type_text(win, "!");
            r.reach();
            r.wait(&w, 200);
            assert_eq!(t.count("write") - from, 2, "{what:?} {after}");
            assert_eq!(w.drafts().len(), (had + usize::from(after)).min(1));
            assert!(r.said().is_empty(), "{:?}", r.said());
            // So is Save.
            r.command(win, "fini.compose.save", None);
            r.wait(&w, 20);
            assert_eq!(t.count("write") - from, 3);

            // A quit keeps it on this Mac, and the next start saves it.
            r.quit();
            assert_eq!(w.kept().len(), 1);
            assert!(w.kept()[0]["composer"]["body"].as_str().unwrap().contains(&format!("{TEXT}!")));
            t.fail(&[]);
            let mut r = w.start(false);
            r.wait(&w, 20);
            assert!(!r.with(TEXT).dirty());
            assert_eq!((w.drafts().len(), w.has(&format!("{TEXT}!"))), (1, 1), "{what:?} {after}: one draft");

            // After a save that worked, the next that fails keeps the text too.
            let win = r.windows(WindowKind::Compose)[0].1;
            for _ in 0..2 {
                t.fail(&[("write", after)]);
                r.type_text(win, "?");
                r.reach();
                r.wait(&w, 20);
                assert!(r.with(TEXT).dirty() && r.said().is_empty(), "{:?}", r.said());
                t.fail(&[]);
                r.type_text(win, "?");
                r.reach();
                r.wait(&w, 20);
                assert!(!r.with(TEXT).dirty());
            }
            assert_eq!(w.drafts().len(), 1);
            r.ended();
        }
    }
}

/// The other calls: each waits before it is made again, or ends.
#[test]
fn cmp_10_a_call_whose_work_fails_is_not_repeated_at_every_tick() {
    let (w, t) = through();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    r.command(win, "fini.compose.save", None);
    r.answers(&w);
    // 100 s: at most one try each 30 s.
    t.fail(&[("delete", false), ("list_drafts", false), ("send_as", false)]);
    r.command(win, "fini.compose.discard", None);
    let lists = t.count("list_drafts");
    r.sync(&w);
    r.eng.borrow_mut().refresh_signatures();
    let names = t.count("send_as");
    r.wait(&w, 200);
    assert!((2..=4).contains(&t.count("delete")), "{}", t.count("delete"));
    assert!(r.said().is_empty(), "{:?}", r.said());
    assert_eq!(t.count("list_drafts") - lists, 1, "until the next sync");
    let accounts = r.eng.borrow().backends.len();
    assert_eq!(t.count("send_as") - names, accounts, "until the next start");
    t.fail(&[("delete", true)]);
    r.wait(&w, 200);
    assert!(w.drafts().is_empty() && !r.eng.borrow().busy(), "it is deleted, and that is the end");
    r.ended();

    // The look at a kept draft.
    let (w, t) = through();
    let mut r = w.start(true);
    write(&w, &mut r, What::InGmail);
    w.gmail.go_offline();
    r.quit();
    w.online();
    t.fail(&[("get_draft", false)]);
    let mut r = w.start(false);
    let from = t.count("get_draft");
    r.wait(&w, 200);
    assert!((2..=5).contains(&(t.count("get_draft") - from)), "{}", t.count("get_draft") - from);
    t.fail(&[]);
    r.wait(&w, 70);
    assert!(!r.with(TEXT).dirty());
    assert_eq!(w.drafts().len(), 1);
    r.ended();
}

// ------------------------------------------------------------------ sending

#[test]
fn cmp_31_a_message_gmail_took_is_done_whatever_its_draft_says() {
    let w = world();
    let mut r = w.start(true);
    compose::use_file_store(&r.shared, w.outbox());
    r.settle(&w);
    let win = write(&w, &mut r, What::InGmail);
    r.type_text(win, &mark("parse"));
    r.command(win, "fini.compose.save", None);
    r.settle(&w);
    r.keys(win, "cmd-enter");
    r.eng.borrow_mut().advance(60_000);
    r.wait(&w, 6);
    assert_eq!(w.send.sent().len(), 1);
    assert!(r.eng.borrow().sends.is_empty());
    assert!(w.drafts().is_empty(), "its draft is deleted: it is the message Fini saved");
    r.ended();
    let mut r = w.start(false);
    compose::use_file_store(&r.shared, w.outbox());
    r.eng.borrow_mut().advance(UNSURE_WAIT_MS + 1_000);
    r.wait(&w, 6);
    assert!(r.eng.borrow().sends.is_empty());
    assert_eq!(w.send.sent().len(), 1, "it went once");
    r.ended();
}

/// Neither the message nor the draft's new version can be read: that does not
/// make them the same.
#[test]
fn cmp_10_two_texts_that_cannot_be_read_are_not_the_same() {
    let w = world();
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    r.type_text(win, &mark("parse"));
    r.command(win, "fini.compose.save", None);
    r.settle(&w);
    r.keys(win, "cmd-enter");
    w.on_phone(plain(&mark("parse")));
    let theirs = w.drafts();
    r.eng.borrow_mut().advance(60_000);
    r.wait(&w, 6);
    assert_eq!(w.send.sent().len(), 1);
    assert_eq!(w.drafts(), theirs, "the phone's version stays");
    assert_eq!(r.told(&stays("Plans", Why::Sent)), 1);
    r.ended();
}

/// Every look in Sent fails. The person is asked, in D221's words, and it is
/// never sent again by itself.
#[test]
fn cmp_31_when_sent_cannot_be_looked_at_the_person_is_asked() {
    for how in ["identity", "find_sent"] {
        let (w, t) = through();
        let mut r = w.start(true);
        compose::use_file_store(&r.shared, w.outbox());
        r.settle(&w);
        let win = write(&w, &mut r, What::New);
        if how == "identity" {
            r.type_text(win, &mark("identity"));
        } else {
            t.fail(&[("find_sent", false)]);
        }
        r.keys(win, "cmd-enter");
        *w.send.drop_reply.lock().unwrap() = true;
        r.eng.borrow_mut().advance(60_000);
        r.tick(&w);
        assert!(matches!(r.eng.borrow().sends[0].state, SendState::Queued { .. }));
        let key = r.eng.borrow().sends[0].key.clone();
        for _ in 0..2 {
            r.eng.borrow_mut().advance(UNSURE_WAIT_MS + 1_000);
            r.wait(&w, 2);
            assert!(r.eng.borrow().sends[0].asks_if_sent(), "{how}");
            let looks = t.count("find_sent");
            for _ in 0..50 {
                r.eng.borrow_mut().advance(900_000);
                r.tick(&w);
            }
            assert_eq!(t.count("find_sent"), looks, "nothing more by itself");
            assert_eq!(w.send.sent().len(), 1);
            // Send now looks in Sent first, and asks again.
            r.eng.borrow_mut().outbox_action(&key, "send_now");
            r.tick(&w);
        }
        r.wait(&w, 2);
        assert!(r.eng.borrow().sends[0].asks_if_sent());
        assert_eq!(w.send.sent().len(), 1, "it went once");

        // It is asked after a start too.
        r.ended();
        let mut r = w.start(false);
        compose::use_file_store(&r.shared, w.outbox());
        r.eng.borrow_mut().advance(900_000);
        r.wait(&w, 6);
        assert!(r.eng.borrow().sends[0].asks_if_sent());
        assert_eq!(w.send.sent().len(), 1);
        let id = r.eng.borrow_mut().outbox_action(&key, "edit").expect("it can be edited");
        assert!(r.eng.borrow().get(id).unwrap().body.contains(TEXT));
        r.ended();
    }
}

// ---------------------------------------------------------------------- log

#[test]
fn log_a_draft_that_cannot_be_read_is_told_by_the_place_only() {
    let w = world();
    let logs = tempfile::tempdir().unwrap();
    let (ring, _on) = crate::reopen::log_ring(logs.path());
    let mut r = w.start(true);
    let win = write(&w, &mut r, What::InGmail);
    r.command(win, "fini.compose.save", None);
    r.settle(&w);
    w.on_phone(plain(&format!("Private words {}", mark("parse"))));
    r.sync(&w);
    let lines: Vec<String> = ring.lines().into_iter().map(|l| l.text).collect();
    let told: Vec<&String> = lines.iter().filter(|l| l.contains("draft: it could not be read")).collect();
    assert!(!told.is_empty() && told.iter().all(|l| l.contains("fault.rs:")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("Private") || l.contains("example.")), "{lines:?}");
    r.ended();
}

#[path = "draft_waits.rs"]
mod draft_waits;
