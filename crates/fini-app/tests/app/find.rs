//! Find in the open conversation (REQ-SRC-13), in a drawn window over real
//! messages: ⌘G and ⇧⌘G step, and the reader opens and scrolls to the match.

use fini_app::app;
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::reader::fetch::Why;
use fini_app::reader::find::Status;
use fini_app::reader::state::ReaderState;
use fini_app::reader::{self, MemorySource};
use fini_app::state::fixture::Builder;
use fini_app::state::layout::WindowKind;
use fini_app::state::mailbox::Mailbox;
use fini_app::state::text::TextBuffer;
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_core::class::MailClass;
use fini_core::ids::{AccountId, MessageId, ThreadId};
use fini_core::label::Label;
use fini_render::fetch::Fetcher;
use fini_render::readstate::MarkRead;
use fini_render::reader::Body;
use fini_render::remote::RemoteMode;
use fini_render::render::{Bitmap, BlitzEngine, HtmlEngine, LinkHit, RenderError, RenderRequest, RenderedBody};
use fini_render::thread::CardState;
use gpui::{Keystroke, px, size, Modifiers, TestAppContext, VisualTestContext};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Default)]
struct CountingFetcher(Arc<AtomicUsize>);

impl Fetcher for CountingFetcher {
    fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("no network in tests".into())
    }
}

fn html(body: &str) -> Vec<u8> {
    format!("From: Vendor <billing@vendor.example>\r\nTo: me@example.com\r\nSubject: S\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body>{body}</body></html>\r\n").into_bytes()
}

fn plain(body: &str) -> Vec<u8> {
    format!("From: Vendor <billing@vendor.example>\r\nTo: me@example.com\r\nSubject: S\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}\r\n", body.replace('\n', "\r\n")).into_bytes()
}

/// `text` as quoted history under `reply`, as Gmail sends it.
fn quoting(reply: &str, text: &str) -> Vec<u8> {
    html(&format!("<p>{reply}</p><div class=\"gmail_quote\"><blockquote><p>{text}</p></blockquote></div>"))
}

fn filler(n: usize) -> String {
    "<p>Some ordinary words that fill a line or two of this column and are not looked for.</p>".repeat(n)
}

/// Conversations, each of these messages, oldest first, all read. None: its
/// source is not here yet.
fn mailbox(threads: &[Vec<Option<Vec<u8>>>]) -> (Mailbox, MemorySource) {
    let mut b = Builder::default().account("a1", "PER", "me@example.com");
    for i in 1..=threads.len() {
        b = b.thread("a1", &format!("t{i}"), "Vendor", &format!("Subject {i}"), MailClass::Important, &[]);
    }
    let mut mb = b.build();
    let mut src = MemorySource::default();
    for (i, raws) in threads.iter().enumerate() {
        let t = ThreadId::new(format!("t{}", i + 1));
        let first = mb.messages[&MessageId::new(format!("{t}-m1"))].clone();
        let mut ids = vec![];
        for (k, raw) in raws.iter().enumerate() {
            let mut m = first.clone();
            m.id = MessageId::new(format!("{t}-m{}", k + 1));
            m.date_ms = 1_000_000 - i as i64 * 10_000 + k as i64;
            m.labels.remove(&Label::Unread);
            if let Some(raw) = raw {
                src.insert(m.id.clone(), raw.clone());
            }
            ids.push(m.id.clone());
            mb.messages.insert(m.id.clone(), m);
        }
        let th = mb.threads.iter_mut().find(|x| x.id == t).unwrap();
        th.messages = ids;
        th.last_date_ms = 1_000_000 - i as i64 * 10_000 + raws.len() as i64;
    }
    mb.reindex();
    (mb, src)
}

struct Opened<'a> {
    view: gpui::Entity<MainView>,
    vcx: &'a mut VisualTestContext,
    shared: SharedRef,
    fetches: Arc<AtomicUsize>,
    state: Rc<RefCell<ReaderState>>,
}

fn open_all(cx: &mut TestAppContext, threads: &[Vec<Option<Vec<u8>>>]) -> Opened<'static> {
    open_marking(cx, threads, MarkRead::Manually)
}

/// With Mark as read set before the reader opens: it takes the setting then.
fn open_marking(cx: &mut TestAppContext, threads: &[Vec<Option<Vec<u8>>>], mark_read: MarkRead) -> Opened<'static> {
    let (mb, src) = mailbox(threads);
    let fetches = Arc::new(AtomicUsize::new(0));
    let f = CountingFetcher(fetches.clone());
    reader::configure(|s| {
        s.source = Box::new(src);
        s.fetcher = std::sync::Arc::new(f);
        s.scale = 1.0;
        s.deadline = Duration::from_secs(30);
        s.mark_read = mark_read;
        s.policy.mode = RemoteMode::Ask;
    });
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let s2 = shared.clone();
    cx.update(|cx| app::init(cx, s2));
    window(cx, shared, fetches)
}

fn open_with_engine(cx: &mut TestAppContext, raws: &[Vec<u8>], odd: Odd) -> Opened<'static> {
    reader::configure(|s| s.engine = Box::new(Engine(odd)));
    open(cx, raws)
}

fn window(cx: &mut TestAppContext, shared: SharedRef, fetches: Arc<AtomicUsize>) -> Opened<'static> {
    let s3 = shared.clone();
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    let vcx: &'static mut VisualTestContext = Box::leak(Box::new(vcx.clone()));
    vcx.simulate_resize(size(px(1300.), px(900.)));
    vcx.update(|w, _| w.activate_window());
    view.update(vcx, |v, cx| {
        v.model.focus = Pane::Reader;
        cx.notify();
    });
    vcx.run_until_parked();
    let state = reader::states().last().cloned().expect("a reader");
    Opened { view, vcx, shared, fetches, state }
}

fn open(cx: &mut TestAppContext, raws: &[Vec<u8>]) -> Opened<'static> {
    open_all(cx, &[raws.iter().cloned().map(Some).collect()])
}

/// Far more steps than any test here takes between two drawings.
const MOST_STEPS: usize = 5_000;

impl Opened<'_> {
    /// What was downloaded, once nothing more is to come.
    fn fetched(&self) -> usize {
        reader::states().iter().for_each(|s| s.borrow().downloads_done());
        self.fetches.load(Ordering::SeqCst)
    }

    fn redraw(&mut self) {
        for _ in 0..3 {
            self.vcx.update(|w, _| w.refresh());
            self.settle();
        }
    }

    /// Run what is waiting to run, with an end: reading that asked for itself
    /// again and again would keep `run_until_parked` going for ever.
    fn settle(&mut self) {
        let mut steps = 0;
        while self.vcx.executor().tick() {
            steps += 1;
            if steps > MOST_STEPS {
                let s = self.state.borrow();
                let (messages, read) = (s.cards.len(), s.find.as_ref().map(|f| f.read));
                panic!("no end after {MOST_STEPS} steps; Find says {:?}, {read:?} texts read, {messages} messages", s.find_status().map(|s| s.text()));
            }
        }
        // Timers, which a step does not wait for.
        self.vcx.run_until_parked();
    }

    fn find(&mut self, q: &str) -> Status {
        self.view.update_in(self.vcx, |v, w, cx| v.run("fini.find", Some(q), w, cx));
        self.redraw();
        self.status()
    }

    fn keys(&mut self, k: &'static str) -> Status {
        for k in k.split_whitespace() {
            let k = Keystroke::parse(k).expect("a key");
            self.vcx.update(|w, cx| w.dispatch_keystroke(k, cx));
            self.settle();
        }
        self.redraw();
        self.status()
    }

    fn status(&self) -> Status {
        self.state.borrow().find_status().expect("Find is open")
    }

    /// "at of total".
    fn count(&self) -> (Option<usize>, usize) {
        let s = self.status();
        (s.at, s.total)
    }

    fn open_cards(&self) -> Vec<bool> {
        self.state.borrow().cards.iter().map(|c| c.state == CardState::Expanded).collect()
    }

    fn quotes_open(&self, i: usize) -> bool {
        self.state.borrow().cards[i].body.as_ref().is_some_and(|b| b.quotes_expanded)
    }

    fn scroll(&self) -> f32 {
        -f32::from(self.state.borrow().scroll.offset().y)
    }

    /// Where the match shown in HTML card `i` is on screen, which must be in
    /// the pane: its middle, in window pt.
    fn seen(&mut self, i: usize, body: &'static str) -> f32 {
        let b = self.vcx.debug_bounds(body).unwrap_or_else(|| panic!("{body} is not drawn"));
        let rects = self.state.borrow_mut().find_places(i, 0.0, f32::from(b.size.height));
        let r = rects.into_iter().find(|(now, _)| *now).expect("the match shown is drawn").1;
        let y = f32::from(b.origin.y) + (r.y0 + r.y1) / 2.0;
        let pane = self.state.borrow().scroll.bounds();
        assert!(y > f32::from(pane.top()) && y < f32::from(pane.bottom()), "{y} is in the pane {pane:?}");
        y
    }
}

/// The spec's own case: the word is only in the quoted history of an earlier
/// message that is folded to its line.
#[gpui::test]
fn src_13_find_in_thread_expands_collapsed_message_and_quote(cx: &mut TestAppContext) {
    let mut o = open(cx, &[quoting("Sounds good.", "On Monday: the escrow clause stays."), html("<p>Nothing here.</p>"), html("<p>Latest reply, nothing here.</p>")]);
    assert_eq!(o.open_cards(), [false, false, true]);
    let s = o.find("Escrow");
    assert_eq!((s.at, s.total, s.text()), (Some(1), 1, "1 of 1".to_string()));
    assert_eq!(o.open_cards(), [true, false, true], "only the message that has it");
    assert!(o.quotes_open(0), "and its quote");
    o.seen(0, "reader-body-0");
}

#[gpui::test]
fn src_13_a_plain_text_quote_is_found_and_scrolled_to(cx: &mut TestAppContext) {
    let long = "A line of the reply.\n\n".repeat(80);
    let mut o = open(cx, &[plain(&format!("{long}On Monday Ana wrote:\n> the escrow clause\n> stays")), plain("Latest.")]);
    let s = o.find("escrow");
    assert_eq!((s.at, s.total), (Some(1), 1));
    assert_eq!(o.open_cards(), [true, true]);
    let (st, pane) = (o.state.clone(), o.state.borrow().scroll.bounds());
    let j = st.borrow_mut().paragraphs(0).iter().position(|p| p.contains("escrow")).unwrap();
    let text = st.borrow_mut().paragraphs(0)[j].clone();
    let hit = st.borrow().find_in_text(0, Some(j), &text);
    assert_eq!(hit.iter().map(|(now, r)| (*now, &text[r.clone()])).collect::<Vec<_>>(), [(true, "escrow")]);
    let name: &'static str = Box::leak(format!("reader-para-0-{j}").into_boxed_str());
    let b = o.vcx.debug_bounds(name).expect("the paragraph is drawn");
    assert!(b.top() >= pane.top() && b.bottom() <= pane.bottom(), "{b:?} in {pane:?}");
    assert!(o.scroll() > 100.0);
}

#[gpui::test]
fn src_13_next_and_previous_go_round_and_scroll(cx: &mut TestAppContext) {
    let gap = filler(40);
    let mut o = open(cx, &[html("<p>escrow one</p>"), html(&format!("<p>escrow two</p>{gap}<p>Escrow three</p>{gap}<p>ESCROW four</p>"))]);
    // What can be seen comes first; the folded message counts all the same.
    let s = o.find("escrow");
    assert_eq!((s.at, s.total), (Some(2), 4));
    assert_eq!(o.open_cards(), [false, true]);
    let top = o.scroll();
    assert_eq!(o.keys("cmd-g").at, Some(3));
    o.seen(1, "reader-body-1");
    let lower = o.scroll();
    assert!(lower > top + 300.0);
    assert_eq!(o.keys("cmd-g").at, Some(4));
    o.seen(1, "reader-body-1");
    // Past the last is the first, in the message that was folded.
    assert_eq!(o.keys("cmd-g").at, Some(1));
    assert_eq!(o.open_cards(), [true, true]);
    o.seen(0, "reader-body-0");
    // And before the first is the last.
    assert_eq!(o.keys("cmd-shift-g").at, Some(4));
    o.seen(1, "reader-body-1");
    assert_eq!(o.keys("cmd-shift-g").at, Some(3));
}

#[gpui::test]
fn src_13_one_match_stays_and_none_says_so(cx: &mut TestAppContext) {
    let mut o = open(cx, &[html("<p>Sounds good.</p>"), html("<p>the escrow clause</p>")]);
    assert_eq!(o.find("escrow").text(), "1 of 1");
    assert_eq!(o.keys("cmd-g").text(), "1 of 1");
    assert_eq!(o.keys("cmd-shift-g").text(), "1 of 1");
    let s = o.find("zebra");
    assert_eq!((s.at, s.text()), (None, "No matches".to_string()));
    assert_eq!(o.open_cards(), [false, true], "nothing was opened");
    assert_eq!(o.keys("cmd-g").text(), "No matches");
    assert_eq!(o.find("").text(), "");
}

/// A preheader nobody sees holds the word: it counts until its message is laid
/// out, and the same press goes on to the next one there is.
#[gpui::test]
fn src_13_a_step_never_lands_on_hidden_text(cx: &mut TestAppContext) {
    let hidden = html("<div style=\"display:none\">escrow in the preheader</div><p>Nothing to see.</p>");
    let both = html("<div style=\"display:none\">escrow in the preheader</div><p>The escrow clause.</p>");
    let mut o = open(cx, &[html("<p>first escrow</p>"), hidden.clone(), both, hidden, html("<p>escrow last</p>")]);
    let s = o.find("escrow");
    assert_eq!((s.at, s.total), (Some(6), 6), "two of these are not there to see");
    assert_eq!(o.keys("cmd-g").at, Some(1));
    // One press goes past the second message to the third.
    let s = o.keys("cmd-g");
    assert_eq!((s.at, s.total), (Some(2), 4), "the total is put right");
    assert_eq!(o.open_cards(), [true, false, true, false, true], "what was opened for nothing is folded again");
    assert_eq!(o.state.borrow().focus, 2);
    o.seen(2, "reader-body-2");
    let s = o.keys("cmd-g");
    assert_eq!((s.at, s.total), (Some(3), 3));
    o.seen(4, "reader-body-4");
    // Backwards the same.
    assert_eq!(o.keys("cmd-shift-g").at, Some(2));
}

#[gpui::test]
fn src_13_only_hidden_text_comes_to_no_matches(cx: &mut TestAppContext) {
    let hidden = html("<div style=\"display:none\">escrow</div><p>Nothing to see.</p>");
    let mut o = open(cx, &[hidden.clone(), hidden, html("<p>Latest.</p>")]);
    assert_eq!(o.find("escrow").text(), "No matches");
    assert_eq!(o.open_cards(), [false, false, true]);
    assert_eq!(o.state.borrow().focus, 2);
}

/// The open message has the word before, inside and after its quoted history.
#[gpui::test]
fn src_13_quoted_history_opens_only_for_a_match_in_it(cx: &mut TestAppContext) {
    let mut o = open(cx, &[quoting("The escrow clause.", "Your escrow, as I wrote, and escrow again.")]);
    let s = o.find("escrow");
    assert_eq!((s.at, s.total, o.quotes_open(0)), (Some(1), 3, false));
    assert_eq!((o.keys("cmd-g").at, o.quotes_open(0)), (Some(2), true));
    o.seen(0, "reader-body-0");
    assert_eq!(o.keys("cmd-g").at, Some(3));
    assert_eq!(o.keys("cmd-g").at, Some(1));
}

/// Going back from the first match reaches the last one, in a closed quote.
#[gpui::test]
fn src_13_previous_opens_the_quote_it_goes_back_into(cx: &mut TestAppContext) {
    let mut o = open(cx, &[quoting("The escrow clause.", "Your escrow, as I wrote, and escrow again.")]);
    o.find("escrow");
    assert_eq!((o.keys("cmd-shift-g").at, o.count().1), (Some(3), 3));
}

/// Letter by letter: the match stays where it is while it still is one, and a
/// message opened for a shorter word is folded again.
#[gpui::test]
fn src_13_typing_stays_put_and_folds_what_it_opened(cx: &mut TestAppContext) {
    let mut o = open(cx, &[html("<p>esplanade</p>"), html("<p>the escrow clause</p>"), html("<p>Latest.</p>")]);
    assert_eq!(o.find("es").total, 3, "Latest has one too");
    assert_eq!(o.open_cards(), [false, false, true], "the one to be seen comes first");
    o.find("esp");
    assert_eq!(o.open_cards(), [true, false, true]);
    o.find("escr");
    assert_eq!(o.open_cards(), [false, true, true]);
    assert_eq!(o.find("escrow").text(), "1 of 1");
    assert_eq!(o.open_cards(), [false, true, true]);
    // A step says the user wants it: it stays.
    o.keys("cmd-g");
    o.find("Latest");
    assert_eq!(o.open_cards(), [false, true, true]);
}

/// `word` beside a remote picture whose address has the word too.
fn picture(word: &str) -> Vec<u8> {
    html(&format!("<p>{word}</p><img src=\"https://img.vendor.example/escrow.png\" width=\"30\" height=\"20\">"))
}

/// The second match is shown; more letters keep it, though the first has them too.
#[gpui::test]
fn src_13_typing_on_keeps_a_later_match(cx: &mut TestAppContext) {
    let mut o = open(cx, &[html("<p>escrow one</p><p>escrow two</p><p>escrow three</p>")]);
    o.find("escr");
    assert_eq!(o.keys("cmd-g").at, Some(2));
    let s = o.find("escrow");
    assert_eq!((s.at, s.total), (Some(2), 3));
    assert_eq!(o.find("escrow t").text(), "1 of 2", "still the second line, now the first match");
}

/// Opening Find, looking and stepping ask for nothing remote, and paint
/// nothing again to tint a match.
#[gpui::test]
fn src_13_nothing_remote_is_loaded_and_nothing_painted_again(cx: &mut TestAppContext) {
    let mut o = open(cx, &[picture("the escrow clause"), picture("escrow and escrow")]);
    let paints = o.state.borrow().paints;
    assert_eq!(o.find("escrow").total, 3, "an address is not text");
    assert_eq!(o.keys("cmd-g").at, Some(3));
    assert_eq!(o.state.borrow().paints, paints, "tints are drawn over the picture");
    assert_eq!(o.keys("cmd-g").at, Some(1));
    assert_eq!(o.open_cards(), [true, true]);
    assert_eq!(o.fetched(), 0);
}

/// Where pictures always load, looking still loads none.
#[gpui::test]
fn src_13_looking_loads_nothing_where_pictures_always_load(cx: &mut TestAppContext) {
    let mut o = open(cx, &[picture("the escrow clause"), html("<p>escrow</p>")]);
    reader::set_remote_mode(RemoteMode::Always);
    o.redraw();
    let before = o.fetched();
    assert_eq!(o.find("escrow").total, 2);
    assert_eq!(o.fetched(), before);
    // Going to the match opens the message, as a click on it would.
    o.keys("cmd-g");
    assert_eq!(o.fetched(), before + 1);
    reader::set_remote_mode(RemoteMode::Ask);
}

/// A message whose source is not here: Find asks for it again as opening it
/// does, says it is coming or cannot be loaded, and finds it once it is here.
#[gpui::test]
fn src_13_a_message_not_here_yet_joins_or_is_said_to_have_failed(cx: &mut TestAppContext) {
    let mut o = open_all(cx, &[vec![None, None, Some(html(&format!("{}<p>escrow at the end</p>", filler(60))))]]);
    let key = |k: usize| (AccountId::new("a1"), MessageId::new(format!("t1-m{k}")));
    assert_eq!(reader::take_wanted_bodies().len(), 2, "asked for when the conversation opened");
    reader::bodies_failed(&[(key(1).0, key(1).1, Why::Connection), (key(2).0, key(2).1, Why::Gone)]);
    let s = o.find("escrow");
    assert_eq!(reader::take_wanted_bodies(), [key(1)], "one that is gone is not asked for again");
    assert_eq!((s.at, s.total, s.waiting, s.failed), (Some(1), 1, 1, 1));
    assert_eq!(s.text(), "1 of 1 · 1 message still loading · 1 message could not be loaded");
    let y = o.seen(2, "reader-body-2");
    // It arrives: the cards are built again, and the match shown is still the
    // one shown, in view.
    let (_, src) = mailbox(&[vec![Some(html("<p>the escrow clause</p>")), None, Some(html(&format!("{}<p>escrow at the end</p>", filler(60))))]]);
    reader::configure(|s| s.source = Box::new(src));
    reader::bodies_arrived(&[key(1)]);
    o.redraw();
    let s = o.status();
    assert_eq!((s.at, s.total, s.waiting, s.failed), (Some(2), 2, 0, 1));
    assert!((o.seen(2, "reader-body-2") - y).abs() < 60.0);
    assert_eq!(o.keys("cmd-g").at, Some(1));
}

/// What was opened for a match is open after the cards are built again, its
/// quote too.
#[gpui::test]
fn src_13_an_arrival_keeps_the_message_and_quote_open(cx: &mut TestAppContext) {
    let quote = quoting("Sounds good.", "the escrow clause");
    let mut o = open_all(cx, &[vec![Some(quote.clone()), None, Some(html("<p>Latest.</p>"))]]);
    o.find("escrow");
    assert_eq!((o.open_cards(), o.quotes_open(0)), (vec![true, false, true], true));
    let (_, src) = mailbox(&[vec![Some(quote), Some(html("<p>came late</p>")), Some(html("<p>Latest.</p>"))]]);
    reader::configure(|s| s.source = Box::new(src));
    reader::bodies_arrived(&[(AccountId::new("a1"), MessageId::new("t1-m2"))]);
    o.redraw();
    assert_eq!((o.open_cards(), o.quotes_open(0)), (vec![true, false, true], true));
    assert_eq!(o.count(), (Some(1), 1));
    o.seen(0, "reader-body-0");
}

/// Which messages are unread, by number.
fn unread(o: &Opened, n: usize) -> Vec<usize> {
    let s = o.shared.borrow();
    (1..=n).filter(|k| s.mailbox.messages[&MessageId::new(format!("t1-m{k}"))].is_unread()).collect()
}

/// The first message is folded and unread, as one that came in after the
/// conversation was opened; it has the word. Open it and give what is unread.
fn unread_after(cx: &mut TestAppContext, setting: MarkRead, open: impl FnOnce(&mut Opened)) -> Vec<usize> {
    let two = [Some(html("<p>the escrow clause</p>")), Some(html("<p>Latest.</p>"))];
    let mut o = open_marking(cx, &[two.to_vec()], setting);
    o.shared.borrow_mut().mailbox.messages.get_mut(&MessageId::new("t1-m1")).unwrap().labels.insert(Label::Unread);
    o.redraw();
    assert_eq!((unread(&o, 2), o.open_cards()), (vec![1], vec![false, true]));
    open(&mut o);
    assert_eq!(o.open_cards(), [true, true]);
    unread(&o, 2)
}

/// Mark as read is about opening the conversation: a click on a folded message
/// in it marks nothing, whatever the setting, and so a match shown there.
#[gpui::test]
fn src_13_a_click_on_a_folded_message_marks_nothing(cx: &mut TestAppContext) {
    let left = unread_after(cx, MarkRead::WhenOpened, |o| {
        let l = o.vcx.debug_bounds("reader-card-line-0").unwrap();
        o.vcx.simulate_click(l.center(), Modifiers::none());
        o.redraw();
    });
    assert_eq!(left, [1]);
}

#[gpui::test]
fn src_13_nor_does_a_match_shown_in_one(cx: &mut TestAppContext) {
    assert_eq!(unread_after(cx, MarkRead::WhenOpened, |o| assert_eq!(o.find("escrow").at, Some(1))), [1]);
}

#[gpui::test]
fn src_13_nor_when_marking_is_manual(cx: &mut TestAppContext) {
    assert_eq!(unread_after(cx, MarkRead::Manually, |o| assert_eq!(o.find("escrow").at, Some(1))), [1]);
}

#[gpui::test]
fn src_13_closing_leaves_the_reader_as_it_is(cx: &mut TestAppContext) {
    let mut o = open(cx, &[quoting("Sounds good.", &format!("{}the escrow clause", filler(40))), html(&filler(40))]);
    o.find("escrow");
    let was = (o.scroll(), o.open_cards(), o.quotes_open(0), o.state.borrow().focus);
    assert!(was.0 > 100.0);
    o.state.borrow_mut().find_close();
    o.redraw();
    assert_eq!((o.scroll(), o.open_cards(), o.quotes_open(0), o.state.borrow().focus), was);
    assert!(o.state.borrow().find_status().is_none());
}

#[gpui::test]
fn src_13_another_conversation_closes_it(cx: &mut TestAppContext) {
    let mut o = open_all(cx, &[vec![Some(html("<p>escrow</p>"))], vec![Some(html("<p>escrow too</p>"))]]);
    o.find("escrow");
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.next", None, w, cx));
    o.redraw();
    assert!(o.state.borrow().find_status().is_none());
}

/// Each window has its own Find, on the same conversation too.
#[gpui::test]
fn src_13_two_windows_find_apart(cx: &mut TestAppContext) {
    let mut a = open(cx, &[html("<p>the escrow clause</p>"), html("<p>Latest zebra, zebra.</p>")]);
    let mut b = window(cx, a.shared.clone(), a.fetches.clone());
    a.find("escrow");
    assert!(b.state.borrow().find_status().is_none());
    assert_eq!(b.open_cards(), [false, true]);
    assert_eq!(b.find("zebra").text(), "1 of 2");
    assert_eq!(b.keys("cmd-g").text(), "2 of 2");
    assert_eq!(a.status().text(), "1 of 1");
}

/// A new width lays the message out again: the match shown is the same one and
/// its tint is where the words now are.
#[gpui::test]
fn src_13_a_new_width_keeps_the_match(cx: &mut TestAppContext) {
    let mut o = open(cx, &[html(&format!("{}<p>the escrow clause</p>{}<p>escrow</p>", filler(5), filler(5)))]);
    o.find("escrow");
    o.keys("cmd-g");
    let y = |o: &Opened| o.state.borrow_mut().find_places(0, 0.0, 1e6).iter().find(|(now, _)| *now).unwrap().1;
    let was = y(&o);
    o.vcx.simulate_resize(size(px(1800.), px(900.)));
    o.redraw();
    assert_eq!(o.count(), (Some(2), 2));
    let now = y(&o);
    assert_ne!(was, now);
    let range = o.state.borrow_mut().cards[0].body.as_mut().map(|b| match &mut b.body {
        fini_render::reader::Body::Html(r) => {
            let at = r.visible_text().rfind("escrow").unwrap();
            r.select_range(at..at + 6).unwrap().rects[0]
        }
        _ => panic!("html"),
    });
    assert_eq!(range, Some(now));
}

#[gpui::test]
fn src_13_find_next_is_grey_without_a_match(cx: &mut TestAppContext) {
    let mut o = open(cx, &[html("<p>the escrow clause</p>")]);
    let active = |o: &mut Opened| o.view.read_with(o.vcx, |v, _| v.model.menu_state().active_find);
    assert!(!active(&mut o));
    o.find("escrow");
    assert!(active(&mut o));
    o.find("zebra");
    assert!(!active(&mut o));
}

/// In a narrow pane mail keeps a readable width and scrolls sideways
/// (REQ-RDR-35), to the match too.
#[gpui::test]
fn src_13_a_match_off_to_the_side_is_scrolled_to(cx: &mut TestAppContext) {
    let mut o = open(cx, &[html("<p>escrow first</p><p style=\"margin-left:430px\">escrow</p>")]);
    o.vcx.simulate_resize(size(px(1072.), px(900.)));
    o.redraw();
    let view = o.vcx.debug_bounds("reader-body-scroll-0").expect("scrolls sideways");
    let x = |o: &Opened| -f32::from(o.state.borrow().cards[0].scroll_x.offset().x);
    o.find("escrow");
    assert_eq!(x(&o), 0.0);
    assert_eq!(o.keys("cmd-g").at, Some(2));
    let body = o.vcx.debug_bounds("reader-body-0").unwrap();
    let r = o.state.borrow_mut().find_places(0, 0.0, 1e6).into_iter().find(|(now, _)| *now).unwrap().1;
    let (l, right) = (body.left() + px(r.x0), body.left() + px(r.x1));
    assert!(x(&o) > 0.0 && l >= view.left() && right <= view.right(), "{l:?}..{right:?} in {view:?}");
    o.keys("cmd-g");
    assert_eq!(x(&o), 0.0, "and back");
}

// ---- a long conversation is read bit by bit ------

/// `n` folded messages, the word in those `with` says, and an open last one.
fn many(n: usize, with: impl Fn(usize) -> bool) -> Vec<Option<Vec<u8>>> {
    (1..=n).map(|k| Some(html(&format!("<p>message {k}{}</p>", if with(k) { " escrow" } else { "" })))).chain([Some(html("<p>Latest.</p>"))]).collect()
}

fn reads(o: &Opened) -> usize {
    o.state.borrow().find.as_ref().unwrap().read
}

/// Opening Find and typing read no folded message on the spot, and say that
/// they are still counting; a step reads on to the next match and no further.
#[gpui::test]
fn src_13_folded_messages_are_read_later_or_when_a_step_needs_them(cx: &mut TestAppContext) {
    let mut o = open_all(cx, &[many(30, |k| k % 10 == 0)]);
    let t = ThreadId::new("t1");
    // As typed: the reader looks for what its field says.
    o.view.update(o.vcx, |v, _| v.model.find = TextBuffer::new("escrow"));
    {
        let mut s = o.state.borrow_mut();
        s.find_open(t.clone(), Some("escrow"));
        s.find_settle();
        let now = s.find_status().unwrap();
        assert_eq!((now.at, now.total, now.counting, now.text().as_str()), (None, 0, true, "Counting…"));
        assert_eq!(s.find.as_ref().unwrap().read, 0);
        s.find_step(true);
        assert_eq!(s.find.as_ref().unwrap().read, 10, "up to the first that has it");
        assert_eq!(s.find_status().unwrap().text(), "1 of 1 · counting");
        // Back from the first: from the end, past the last message.
        s.find_step(false);
        assert_eq!(s.find.as_ref().unwrap().read, 11);
        assert_eq!((s.focus, s.find_status().unwrap().at), (29, Some(2)));
    }
    o.redraw();
    assert_eq!((o.status().text().as_str(), reads(&o)), ("3 of 3", 30), "each was read once");
    assert_eq!(o.open_cards().iter().filter(|c| **c).count(), 3);
}

/// The background gives what it read in any part: typing goes to the first
/// match there is, not to the first that happens to be read.
#[gpui::test]
fn src_13_typing_waits_for_the_first_match(cx: &mut TestAppContext) {
    let o = open_all(cx, &[many(5, |k| k == 2 || k == 4)]);
    let mut s = o.state.borrow_mut();
    s.find_open(ThreadId::new("t1"), Some("escrow"));
    s.find_settle();
    let mut unread = s.find_unread().expect("five to read");
    assert!(s.find_unread().is_none(), "handed out once");
    // A step has read the fourth, going back; typing on starts afresh.
    s.find_step(false);
    assert_eq!(s.focus, 3);
    s.find_open(ThreadId::new("t1"), Some("message 2"));
    s.find_settle();
    assert_eq!(s.find_status().unwrap().at, None, "the second is not read yet");
    while let Some(b) = unread.read_some() {
        s.find_read(b);
    }
    s.find_settle();
    assert_eq!((s.focus, s.find_status().unwrap().text().as_str()), (1, "1 of 1"));
}

#[gpui::test]
fn src_13_closing_stops_the_reading(cx: &mut TestAppContext) {
    let o = open_all(cx, &[many(5, |_| true)]);
    let mut s = o.state.borrow_mut();
    s.find_open(ThreadId::new("t1"), Some("escrow"));
    s.find_settle();
    let mut unread = s.find_unread().unwrap();
    s.find_close();
    assert!(unread.read_some().is_none());
}

/// A message arrives: it alone is read, the others are kept.
#[gpui::test]
fn src_13_an_arrival_reads_only_what_arrived(cx: &mut TestAppContext) {
    let all = many(30, |k| k == 20);
    let mut first = all.clone();
    first[4] = None;
    let mut o = open_all(cx, &[first]);
    assert_eq!(o.find("escrow").total, 1);
    let before = reads(&o);
    let mut then = all;
    then[4] = Some(html("<p>came late with escrow</p>"));
    let (_, src) = mailbox(&[then]);
    reader::configure(|s| s.source = Box::new(src));
    reader::bodies_arrived(&[(AccountId::new("a1"), MessageId::new("t1-m5"))]);
    o.redraw();
    assert_eq!((o.count(), reads(&o) - before), ((Some(2), 2), 1));
}

/// "After 2 s in reader" runs on a timer: it goes for what was open and unread
/// when the conversation was opened, not for what Find opened since.
#[gpui::test]
fn src_13_nor_when_the_two_seconds_are_over(cx: &mut TestAppContext) {
    let left = unread_after(cx, MarkRead::After2s, |o| {
        assert_eq!(o.find("escrow").at, Some(1));
        std::thread::sleep(fini_render::readstate::MARK_READ_DELAY + Duration::from_millis(100));
        o.redraw();
    });
    assert_eq!(left, [1]);
}

/// The renderer, except as `Odd` says.
struct Engine(Odd);

#[derive(Clone, Copy, PartialEq)]
enum Odd {
    /// It renders nothing: messages are shown simplified.
    Fails,
    /// It can't say where text is drawn.
    NoPlaces,
}

struct NoPlaces(Box<dyn RenderedBody>);

impl HtmlEngine for Engine {
    fn render(&self, req: RenderRequest, deadline: Duration) -> Result<Box<dyn RenderedBody>, RenderError> {
        match self.0 {
            Odd::Fails => Err(RenderError::Failed("test".into())),
            Odd::NoPlaces => Ok(Box::new(NoPlaces(BlitzEngine.render(req, deadline)?))),
        }
    }
}

impl RenderedBody for NoPlaces {
    fn height(&self) -> f32 {
        self.0.height()
    }
    fn painted_size(&self) -> (u32, u32) {
        self.0.painted_size()
    }
    fn paint_rows(&mut self, y0: u32, rows: u32) -> Result<Bitmap, RenderError> {
        self.0.paint_rows(y0, rows)
    }
    fn paint(&mut self, y: f32, h: f32) -> Result<Bitmap, RenderError> {
        self.0.paint(y, h)
    }
    fn link_at(&mut self, x: f32, y: f32) -> Option<LinkHit> {
        self.0.link_at(x, y)
    }
    fn text(&mut self) -> String {
        self.0.text()
    }
    fn visible_text(&mut self) -> String {
        self.0.visible_text()
    }
}

/// A match that is drawn nowhere is asked for once, and does not scroll the
/// reader later.
#[gpui::test]
fn src_13_a_match_drawn_nowhere_is_asked_for_once(cx: &mut TestAppContext) {
    let mut o = open_with_engine(cx, &[html("<p>the escrow clause</p>")], Odd::NoPlaces);
    assert_eq!(o.find("escrow").text(), "1 of 1");
    assert!(!o.state.borrow().find_bringing());
}

/// A message the renderer can't draw is shown simplified: found, tinted and
/// scrolled to all the same.
#[gpui::test]
fn src_13_a_simplified_message_is_found_and_scrolled_to(cx: &mut TestAppContext) {
    let mut o = open_with_engine(cx, &[html(&format!("{}<p>the escrow clause</p>{}", filler(60), filler(20)))], Odd::Fails);
    assert!(matches!(o.state.borrow().cards[0].body.as_ref().unwrap().body, Body::Simplified(_)));
    assert_eq!(o.find("Escrow").text(), "1 of 1");
    let text = o.state.borrow_mut().cards[0].body_text();
    let hits = o.state.borrow().find_in_text(0, None, &text);
    assert_eq!(hits.iter().map(|(now, r)| (*now, &text[r.clone()])).collect::<Vec<_>>(), [(true, "escrow")]);
    // Three quarters of the way down the text.
    let (b, pane) = (o.vcx.debug_bounds("reader-body-0").expect("drawn"), o.state.borrow().scroll.bounds());
    let at = f32::from(b.top()) + f32::from(b.size.height) * 0.75;
    assert!(o.scroll() > 300.0 && at > f32::from(pane.top()) && at < f32::from(pane.bottom()), "{at} in {pane:?}, scrolled {}", o.scroll());
    assert!(!o.state.borrow().find_bringing());
}

// ---- the bar ---------------------------------------------------------------

impl Opened<'_> {
    /// Real keys, whether or not Find is open after them.
    fn press(&mut self, k: &'static str) {
        for k in k.split_whitespace() {
            let k = Keystroke::parse(k).expect("a key");
            self.vcx.update(|w, cx| w.dispatch_keystroke(k, cx));
            self.settle();
        }
        self.redraw();
    }

    fn focus(&self) -> Pane {
        self.view.read_with(self.vcx, |v, _| v.model.focus)
    }

    fn typed(&self) -> String {
        self.view.read_with(self.vcx, |v, _| v.model.find.text.clone())
    }

    fn click(&mut self, what: &'static str) {
        let b = self.vcx.debug_bounds(what).unwrap_or_else(|| panic!("{what} is not drawn"));
        self.vcx.simulate_click(b.center(), Modifiers::default());
        self.redraw();
    }

    /// In the message, wherever it is scrolled to.
    fn click_message(&mut self) {
        let at = self.state.borrow().scroll.bounds().center();
        self.vcx.simulate_click(at, Modifiers::default());
        self.redraw();
    }

    fn drawn(&mut self, what: &'static str) -> bool {
        self.vcx.debug_bounds(what).is_some()
    }
}

/// Three matches in two messages, the older one folded.
fn three() -> Vec<Vec<u8>> {
    vec![html("<p>escrow one</p>"), html(&format!("<p>escrow two</p>{}<p>escrow three</p>{}", filler(40), filler(40)))]
}

#[gpui::test]
fn src_13_the_bar_opens_with_its_field_and_takes_typing(cx: &mut TestAppContext) {
    let mut o = open(cx, &three());
    assert!(!o.drawn("find-bar"));
    o.press("cmd-f");
    assert!(o.drawn("find-bar") && o.drawn("find-caret"));
    assert_eq!((o.focus(), o.status().text().as_str()), (Pane::Find, ""));
    let mail = |o: &Opened| format!("{:?}", o.shared.borrow().mailbox.threads.iter().map(|t| (&t.id, &t.messages)).collect::<Vec<_>>());
    let before = mail(&o);
    // Letters that are shortcuts outside a field: E is Done, S is Star, R Reply.
    o.press("e s c r o w");
    assert_eq!((o.typed().as_str(), o.count()), ("escrow", (Some(2), 3)));
    assert_eq!(mail(&o), before);
    assert!(o.view.read_with(o.vcx, |v, _| v.model.compose.is_none() && v.model.requests.is_empty()));
    o.press("backspace x");
    assert_eq!((o.typed().as_str(), o.status().text().as_str()), ("escrox", "No matches"));
    // ⌘Z takes back typing, not the last thing done to mail.
    o.press("cmd-z");
    assert!(o.typed().starts_with("escro") && o.typed() != "escrox", "{}", o.typed());
}

#[gpui::test]
fn src_13_return_is_next_and_shift_return_previous(cx: &mut TestAppContext) {
    let mut o = open(cx, &three());
    o.press("cmd-f e s c r o w");
    assert_eq!(o.count(), (Some(2), 3));
    o.press("enter");
    assert_eq!(o.count(), (Some(3), 3));
    o.seen(1, "reader-body-1");
    o.press("enter");
    assert_eq!(o.count(), (Some(1), 3), "round to the first");
    assert_eq!(o.open_cards(), [true, true]);
    o.press("shift-enter");
    assert_eq!(o.count(), (Some(3), 3), "and back to the last");
    // The keys Find has in the reader work in its field too.
    assert_eq!(o.keys("cmd-shift-g").at, Some(2));
    assert_eq!(o.keys("cmd-g").at, Some(3));
    assert_eq!((o.focus(), o.typed().as_str()), (Pane::Find, "escrow"), "and the field keeps the keys");
    assert!(o.view.read_with(o.vcx, |v, _| v.model.compose.is_none()), "Return is Reply only in the message");
}

#[gpui::test]
fn src_13_esc_closes_the_bar_and_nothing_else(cx: &mut TestAppContext) {
    let mut o = open(cx, &three());
    o.press("cmd-f e s c r o w enter");
    let (top, open) = (o.scroll(), o.open_cards());
    assert!(top > 100.0);
    o.press("escape");
    assert!(!o.drawn("find-bar") && o.state.borrow().find.is_none());
    assert_eq!((o.focus(), o.scroll(), o.open_cards()), (Pane::Reader, top, open));
    // Opened again it starts empty.
    o.press("cmd-f");
    assert_eq!((o.typed().as_str(), o.status().text().as_str()), ("", ""));
    // After a click in the message Esc still closes the bar first; the next one goes back to the list.
    o.press("e s c r o w");
    o.click_message();
    assert_eq!(o.focus(), Pane::Reader);
    assert!(o.drawn("find-bar") && !o.drawn("find-caret"));
    o.press("escape");
    assert_eq!((o.drawn("find-bar"), o.focus()), (false, Pane::Reader));
    o.press("escape");
    assert_eq!(o.focus(), Pane::List);
}

#[gpui::test]
fn src_13_the_bars_buttons(cx: &mut TestAppContext) {
    let mut o = open(cx, &three());
    o.press("cmd-f z");
    o.click("find-next");
    assert_eq!(o.status().text(), "No matches");
    o.press("backspace e s c r o w");
    o.click("find-next");
    assert_eq!((o.count(), o.focus()), ((Some(3), 3), Pane::Find));
    o.click("find-previous");
    assert_eq!((o.count(), o.focus()), ((Some(2), 3), Pane::Find));
    // The field takes the keys back with a click.
    o.click_message();
    assert_eq!(o.focus(), Pane::Reader);
    o.click("find-field");
    assert_eq!((o.focus(), o.typed().as_str()), (Pane::Find, "escrow"));
    o.click("find-close");
    assert_eq!((o.drawn("find-bar"), o.focus()), (false, Pane::Reader));
}

#[gpui::test]
fn src_13_find_again_selects_what_is_typed(cx: &mut TestAppContext) {
    let mut o = open(cx, &three());
    o.press("cmd-f e s c r o w enter cmd-f");
    assert_eq!((o.typed().as_str(), o.count()), ("escrow", (Some(3), 3)), "nothing moved");
    o.press("t h r e e");
    assert_eq!((o.typed().as_str(), o.count()), ("three", (Some(1), 1)));
}

#[gpui::test]
fn src_13_another_conversation_has_no_bar(cx: &mut TestAppContext) {
    let one = || three().into_iter().map(Some).collect::<Vec<_>>();
    let mut o = open_all(cx, &[one(), one()]);
    o.press("cmd-f e s c r o w");
    o.view.update_in(o.vcx, |v, w, cx| {
        v.model.cursor = 1;
        v.model.settle_cursor();
        v.after_change(w, cx);
    });
    o.redraw();
    assert_eq!(o.state.borrow().thread, Some(ThreadId::new("t2")));
    assert_eq!((o.drawn("find-bar"), o.focus()), (false, Pane::Reader));
    o.press("cmd-f");
    assert_eq!((o.drawn("find-bar"), o.typed().as_str()), (true, ""));
}

/// The bar takes its height from the message, which still scrolls to its
/// matches below it, also in a narrow window with a long text typed.
#[gpui::test]
fn src_13_the_bar_fits_and_covers_no_match(cx: &mut TestAppContext) {
    let mut o = open(cx, &three());
    let whole = o.state.borrow().scroll.bounds();
    o.press("cmd-f e s c r o w");
    for (w, h) in [(1300., 900.), (820., 420.), (520., 320.)] {
        o.vcx.simulate_resize(size(px(w), px(h)));
        o.redraw();
        if !o.drawn("reader") {
            // Only the list fits: the field that is gone has no keys either.
            assert_eq!(o.focus(), Pane::List);
            o.press("enter");
        }
        let (bar, pane, reader) = (o.vcx.debug_bounds("find-bar").expect("the bar"), o.state.borrow().scroll.bounds(), o.vcx.debug_bounds("reader").unwrap());
        assert_eq!((bar.top(), bar.left(), bar.right()), (reader.top(), reader.left(), reader.right()), "{w}");
        assert_eq!(pane.top(), bar.bottom(), "{w}: the message starts under the bar");
        assert_eq!(pane.bottom(), reader.bottom(), "{w}");
        o.click("find-field");
        o.press("enter enter enter");
        let y = o.seen(1, "reader-body-1");
        assert!(y > f32::from(bar.bottom()), "{w}: {y}");
        // Each part is there, in the bar, and none on another.
        let parts = ["find-field", "find-count", "find-previous", "find-next", "find-close"].map(|p| (p, o.vcx.debug_bounds(p).unwrap_or_else(|| panic!("{w}: {p}"))));
        for (i, (p, b)) in parts.iter().enumerate() {
            assert!(b.left() >= bar.left() && b.right() <= bar.right() && b.top() >= bar.top() && b.bottom() <= bar.bottom(), "{w}: {p} {b:?} in {bar:?}");
            assert!(b.size.width >= px(24.), "{w}: {p} {b:?}");
            assert!(parts[..i].iter().all(|(_, o)| !o.intersects(b)), "{w}: {p} is on another");
        }
    }
    let field = o.vcx.debug_bounds("find-field").unwrap();
    o.view.update_in(o.vcx, |v, w, cx| {
        v.model.edit(Some(&" and many more words".repeat(20)));
        v.after_change(w, cx);
    });
    o.redraw();
    assert_eq!(o.vcx.debug_bounds("find-field").unwrap(), field, "a long text stays in the field");
    let caret = o.vcx.debug_bounds("find-caret").expect("the caret is drawn");
    assert!(caret.left() > field.left() && caret.right() < field.right(), "{caret:?} in {field:?}");
    o.vcx.simulate_resize(size(px(1300.), px(900.)));
    o.press("escape");
    assert_eq!(o.state.borrow().scroll.bounds(), whole, "closed, the message has the pane again");
}

/// A window that shows only its list opens the conversation to find in it.
#[gpui::test]
fn src_13_find_from_the_list_of_a_narrow_window_opens_the_conversation(cx: &mut TestAppContext) {
    let mut o = open(cx, &three());
    o.press("escape");
    o.vcx.simulate_resize(size(px(520.), px(700.)));
    o.redraw();
    assert!(!o.drawn("reader"), "only the list");
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.find", None, w, cx));
    o.redraw();
    assert!(o.drawn("find-bar"));
    assert_eq!(o.focus(), Pane::Find);
}

/// A message that nests deeper than Fini draws is read, counted and shown like
/// any other.
#[gpui::test]
fn src_13_a_deeply_nested_message_is_searched(cx: &mut TestAppContext) {
    let n = fini_render::nesting::MOST * 3;
    let deep = html(&format!("<p>escrow above</p>{}<p>escrow inside</p>{}<p>escrow below</p>", "<div>".repeat(n), "</div>".repeat(n)));
    let mut o = open(cx, &[deep, html("<p>Latest.</p>")]);
    o.press("cmd-f e s c r o w");
    assert_eq!(o.count(), (Some(1), 3));
    for at in [2, 3, 1] {
        o.press("enter");
        assert_eq!(o.count(), (Some(at), 3));
        o.seen(0, "reader-body-0");
    }
}
