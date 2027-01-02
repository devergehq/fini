//! Commands that were offered and did nothing (REQ-MNU-08), each run in a drawn
//! window through its key or its item in the menu bar as built. Moving through a
//! conversation is in reader.rs; syncing one account in tests/inbox.rs.

use fini_app::app::{self, RunCommand};
use fini_app::keymap::{Keymap, Platform, Preset};
use fini_app::menus::BuiltItem;
use fini_app::state::fixture::{self, Builder};
use fini_app::state::layout::{ReaderPosition, WindowKind};
use fini_app::state::mailbox::Mailbox;
use fini_app::theme::{Density, ThemeMode};
use fini_app::views::main::model::{Pane, Shared, SharedRef, WindowModel};
use fini_app::views::main::MainView;
use fini_app::views::{activity, settings};
use fini_core::account::ProviderKind;
use fini_core::class::MailClass;
use fini_core::ids::{MessageId, ThreadId};
use gpui::{px, size, App, ClipboardItem, Entity, TestAppContext, VisualTestContext};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The menu bar's item for `cmd` as it was last built.
pub fn item(cx: &App, cmd: &str, arg: Option<&str>) -> BuiltItem {
    let menus = cx.global::<app::FiniGlobal>().last_menus.clone().expect("menus are built");
    let all: Vec<BuiltItem> = menus.iter().flat_map(|m| m.flat()).cloned().collect();
    all.into_iter().find(|i| i.command.as_deref() == Some(cmd) && i.arg.as_deref() == arg).unwrap_or_else(|| panic!("{cmd} is not in the menu bar"))
}

struct Opened<'a> {
    view: Entity<MainView>,
    vcx: &'a mut VisualTestContext,
    shared: SharedRef,
}

fn open(cx: &mut TestAppContext, mb: Mailbox) -> Opened<'_> {
    let shared: SharedRef = Rc::new(RefCell::new(Shared::new(mb, Keymap::defaults(Platform::Mac, Preset::Fini))));
    let (s2, s3) = (shared.clone(), shared.clone());
    let dir = crate::scratch::dir().join(format!("fini-small-commands-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    cx.update(|cx| {
        app::init(cx, s2);
        settings::init_in(cx, dir.clone(), dir.join("keymap.json"));
    });
    let (view, vcx) = cx.add_window_view(move |window, cx| MainView::new(WindowModel::new(s3, WindowKind::Viewer), None, window, cx));
    vcx.simulate_resize(size(px(1300.), px(800.)));
    vcx.update(|w, _| w.activate_window());
    vcx.run_until_parked();
    Opened { view, vcx, shared }
}

impl Opened<'_> {
    fn choose_arg(&mut self, cmd: &str, arg: Option<&str>) {
        let i = self.vcx.update(|_, cx| item(cx, cmd, arg));
        assert!(i.enabled, "{cmd} is grey");
        self.vcx.dispatch_action(RunCommand { id: cmd.into(), arg: arg.map(String::from) });
        self.vcx.run_until_parked();
    }

    fn choose(&mut self, cmd: &str) {
        self.choose_arg(cmd, None)
    }

    fn enabled(&mut self, cmd: &str) -> bool {
        self.vcx.update(|_, cx| item(cx, cmd, None)).enabled
    }

    /// Run from the palette, which gives no choice.
    fn palette(&mut self, cmd: &str) {
        self.view.update_in(self.vcx, |v, w, cx| v.run(cmd, None, w, cx));
        self.vcx.run_until_parked();
    }

    /// What `key` leaves on the clipboard, which starts out as "before".
    fn copied(&mut self, run: impl FnOnce(&mut Self)) -> String {
        self.vcx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        run(self);
        self.vcx.run_until_parked();
        self.vcx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default()
    }

    fn toast(&mut self) -> String {
        self.view.read_with(self.vcx, |v, _| v.model.toast.as_ref().map(|t| t.parts().0.to_string()).unwrap_or_default())
    }

    fn windows(&mut self) -> usize {
        self.vcx.update(|_, cx| cx.windows().len())
    }

    fn select(&mut self, threads: &[&str]) {
        self.view.update_in(self.vcx, |v, w, cx| {
            v.model.selection = threads.iter().map(|t| ThreadId::new(*t)).collect();
            v.after_change(w, cx);
        });
    }
}

/// Two accounts: Gmail and one that is not.
fn two_kinds() -> Mailbox {
    let mut mb = Builder::default()
        .account("g", "GML", "me@example.com")
        .account("i", "IMP", "me@imap.example")
        .thread("g", "t1", "Ana Reyes", "Lease", MailClass::Important, &[])
        .from_addr("t1", "ana@vendor.example")
        .at("t1", 9_000)
        .thread("i", "t2", "Bo Lind", "Quote", MailClass::Important, &[])
        .from_addr("t2", "bo@vendor.example")
        .at("t2", 8_000)
        .thread("g", "t3", "Ana Reyes", "Keys", MailClass::Important, &[])
        .from_addr("t3", "Ana@vendor.example")
        .at("t3", 7_000)
        .build();
    mb.accounts[1].account.provider = ProviderKind::Imap;
    mb
}

#[gpui::test]
fn settings_accounts_and_add_account_open_settings_there(cx: &mut TestAppContext) {
    let mut o = open(cx, fixture::demo());
    o.choose("fini.settings.accounts");
    let h = o.vcx.update(|_, cx| settings::window(cx)).expect("Settings opened");
    let pane = |o: &mut Opened| o.vcx.update(|_, cx| h.read(cx).map(|v| (v.pane, v.adding.is_some())).unwrap());
    assert_eq!(pane(&mut o), (settings_pane("Accounts"), false));
    // With Settings already open somewhere else, Add Account goes to Accounts.
    let general = fini_app::settings::schema::Pane::ALL[0];
    o.vcx.update(|_, cx| h.update(cx, |v, w, cx| v.select_pane(general, w, cx)).unwrap());
    assert_eq!(pane(&mut o).0, general);
    o.vcx.update(|w, _| w.activate_window());
    o.vcx.run_until_parked();
    o.choose("fini.account.add");
    o.vcx.executor().advance_clock(std::time::Duration::from_millis(200));
    o.vcx.run_until_parked();
    assert_eq!(pane(&mut o), (settings_pane("Accounts"), true), "Accounts, with the sheet open");
    assert_eq!(o.windows(), 2, "in the Settings window that was open");
}

fn settings_pane(title: &str) -> fini_app::settings::schema::Pane {
    fini_app::settings::schema::Pane::ALL.into_iter().find(|p| p.title() == title).unwrap()
}

#[gpui::test]
fn sync_status_opens_sync_activity(cx: &mut TestAppContext) {
    let mut o = open(cx, fixture::demo());
    o.choose("fini.sync_status");
    assert!(o.vcx.update(|_, cx| activity::window(cx)).is_some());
}

#[gpui::test]
fn gmail_link_is_copied_and_opened_for_gmail_only(cx: &mut TestAppContext) {
    let mut o = open(cx, two_kinds());
    let link = "https://mail.google.com/mail/?authuser=me%40example.com#all/t1";
    assert_eq!(o.copied(|o| o.choose("fini.copy_gmail_link")), link);
    assert_eq!(o.copied(|o| o.vcx.simulate_keystrokes("cmd-alt-l")), link, "and by its key");
    o.choose("fini.open_in_gmail");
    assert_eq!(o.vcx.opened_url().as_deref(), Some(link));
    // The next row is in the account that is not Gmail.
    o.vcx.simulate_keystrokes("j");
    assert!(!o.enabled("fini.copy_gmail_link") && !o.enabled("fini.open_in_gmail"));
    assert_eq!(o.copied(|o| o.vcx.simulate_keystrokes("cmd-alt-l")), "before");
    assert_eq!(o.toast(), "Only conversations in a Gmail account have a link");
    // Several: a link a line, and no row of browser tabs.
    o.select(&["t3", "t1"]);
    let both = o.copied(|o| o.vcx.simulate_keystrokes("cmd-alt-l"));
    assert_eq!(both.lines().map(|l| l.rsplit('/').next().unwrap()).collect::<Vec<_>>(), ["t1", "t3"], "in the list's order");
    o.vcx.simulate_keystrokes("cmd-alt-g");
    assert_eq!(o.vcx.opened_url().as_deref(), Some(link), "nothing more was opened");
    assert_eq!(o.toast(), "Select one conversation to open it in Gmail");
}

#[gpui::test]
fn message_id_is_copied_or_said_to_be_missing(cx: &mut TestAppContext) {
    let mut mb = two_kinds();
    for (id, value) in [("t1-m1", Some("lease-1@vendor.example")), ("t2-m1", None)] {
        mb.messages.get_mut(&MessageId::new(id)).unwrap().rfc822_id = value.map(String::from);
    }
    let mut o = open(cx, mb);
    assert_eq!(o.copied(|o| o.choose("fini.copy_message_id")), "<lease-1@vendor.example>");
    o.vcx.simulate_keystrokes("j");
    let none = o.copied(|o| o.vcx.simulate_keystrokes("cmd-alt-shift-c"));
    assert_eq!((none.as_str(), o.toast().as_str()), ("before", "This message has no Message-ID"));
}

/// The list means the message its row shows; the reading pane the one in focus.
#[gpui::test]
fn sender_is_the_rows_or_the_focused_messages(cx: &mut TestAppContext) {
    let mut mb = Builder::default()
        .account("g", "GML", "me@example.com")
        .thread("g", "t1", "Ana Reyes", "Lease", MailClass::Important, &[])
        .from_addr("t1", "ana@vendor.example")
        .at("t1", 9_000_000)
        .earlier("t1", 1, "Cy Moss", "cy@vendor.example", "First", 1_000)
        .build();
    // The reader starts at the oldest unread message, which is not the row's.
    let first = mb.messages.values_mut().find(|m| m.from.email == "cy@vendor.example").unwrap();
    first.labels.insert(fini_core::label::Label::Unread);
    let mut o = open(cx, mb);
    assert_eq!(o.copied(|o| o.palette("fini.copy_sender")), "ana@vendor.example");
    o.view.update_in(o.vcx, |v, w, cx| {
        v.model.focus = Pane::Reader;
        v.after_change(w, cx);
    });
    assert_eq!(o.copied(|o| o.palette("fini.copy_sender")), "cy@vendor.example");
    o.vcx.simulate_keystrokes("n");
    o.vcx.run_until_parked();
    assert_eq!(o.copied(|o| o.palette("fini.copy_sender")), "ana@vendor.example");
}

#[gpui::test]
fn senders_of_several_conversations_are_copied_once_each(cx: &mut TestAppContext) {
    let mut o = open(cx, two_kinds());
    o.select(&["t1", "t2", "t3"]);
    assert_eq!(o.copied(|o| o.palette("fini.copy_sender")), "ana@vendor.example\nbo@vendor.example");
}

/// Close All closes every kind of window, and a draft in one of them is saved.
#[gpui::test]
fn close_all_closes_every_window_and_keeps_the_draft(cx: &mut TestAppContext) {
    let mut o = open(cx, fixture::demo());
    assert!(!o.enabled("window.close_all"), "one window");
    o.vcx.simulate_keystrokes("c");
    o.vcx.run_until_parked();
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.open_in_window", None, w, cx));
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.settings.accounts", None, w, cx));
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.window.sync_activity", None, w, cx));
    o.vcx.run_until_parked();
    assert_eq!(o.windows(), 5, "main, compose, thread, Settings, Sync Activity");
    let compose = o.vcx.update(|_, cx| cx.windows().into_iter().filter_map(|w| w.downcast::<MainView>()).find(|w| w.read(cx).is_ok_and(|v| v.model.kind == WindowKind::Compose))).unwrap();
    o.vcx.update(|_, cx| {
        compose
            .update(cx, |v, w, cx| {
                v.model.compose.as_mut().unwrap().draft.focus = fini_app::state::compose::ComposeFocus::Body;
                v.model.edit(Some("Half a thought"));
                v.after_change(w, cx);
            })
            .unwrap()
    });
    // A palette left open takes the first close.
    o.view.update_in(o.vcx, |v, w, cx| v.run("fini.palette", None, w, cx));
    o.vcx.update(|w, _| w.activate_window());
    o.vcx.run_until_parked();
    let eng = fini_app::compose::engine(&o.shared);
    let vcx = o.vcx;
    let i = vcx.update(|_, cx| item(cx, "window.close_all", None));
    assert!(i.enabled, "five windows");
    vcx.dispatch_action(RunCommand { id: "window.close_all".into(), arg: None });
    vcx.cx.run_until_parked();
    assert_eq!(vcx.cx.windows().len(), 0);
    let e = eng.borrow();
    let saved = e.composers.iter().find(|(_, c)| c.body.contains("Half a thought")).map(|(id, _)| e.closed.contains(id));
    assert_eq!(saved, Some(true), "the draft was saved and closed, not dropped");
}

#[gpui::test]
fn minimise_all_takes_every_window(cx: &mut TestAppContext) {
    let mut o = open(cx, fixture::demo());
    assert!(o.enabled("window.minimize_all"));
    o.choose("fini.settings.accounts");
    o.choose_arg("fini.sync_status", None);
    let n = Rc::new(Cell::new(0));
    let n2 = n.clone();
    o.vcx.update(|_, cx| app::minimise_all(cx, move |_| n2.set(n2.get() + 1)));
    // The window this runs in is borrowed by the test itself.
    assert_eq!(n.get(), 2);
    let mut m = WindowModel::new(o.shared.clone(), WindowKind::Viewer);
    m.run("window.minimize_all");
    assert_eq!(m.requests, [fini_app::views::main::model::Request::MinimizeAll]);
}

#[gpui::test]
fn paste_plain_takes_the_text_beside_a_picture(cx: &mut TestAppContext) {
    let mut o = open(cx, fixture::demo());
    o.vcx.simulate_keystrokes("cmd-r");
    o.view.update_in(o.vcx, |v, w, cx| {
        v.model.compose.as_mut().expect("reply open").draft.focus = fini_app::state::compose::ComposeFocus::Body;
        v.model.focus = Pane::Compose;
        v.after_change(w, cx);
    });
    let picture = gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![0x89, b'P', b'N', b'G']);
    let mut both = ClipboardItem::new_image(&picture);
    both.entries.push(gpui::ClipboardEntry::String(gpui::ClipboardString::new("Two words".into())));
    o.vcx.write_to_clipboard(both);
    o.choose("text.paste_plain");
    let eng = fini_app::compose::engine(&o.shared);
    let body = |o: &mut Opened| {
        o.view.update(o.vcx, |v, _| v.model.run("fini.compose.tick"));
        eng.borrow().composers.values().last().map(|c| (c.body.clone(), c.attachments.len())).unwrap()
    };
    let first = body(&mut o);
    assert!(first.0.starts_with("Two words"), "{first:?}");
    o.vcx.simulate_keystrokes("cmd-alt-shift-v");
    let twice = body(&mut o);
    assert!(twice.0.starts_with("Two wordsTwo words"), "and by its key: {twice:?}");
    assert_eq!(twice.1, 0, "no picture");
}

/// A line break in the clipboard's text, of any kind, is one in both parts of
/// the message, and two are two.
#[gpui::test]
fn cmp_22_pasted_line_breaks_are_line_breaks_in_the_message(cx: &mut TestAppContext) {
    let mut o = open(cx, fixture::demo());
    o.vcx.simulate_keystrokes("cmd-r");
    let eng = fini_app::compose::engine(&o.shared);
    let mut parts = vec![];
    for end in ["\n", "\r\n", "\r", "\u{2028}", "\u{2029}"] {
        for plain in [false, true] {
            o.view.update_in(o.vcx, |v, w, cx| {
                let d = &mut v.model.compose.as_mut().expect("reply open").draft;
                d.focus = fini_app::state::compose::ComposeFocus::Body;
                d.body.clear();
                v.model.focus = Pane::Compose;
                v.after_change(w, cx);
            });
            o.vcx.write_to_clipboard(ClipboardItem::new_string(["One", "Two", "", "Three"].join(end)));
            if plain { o.choose("text.paste_plain") } else { o.vcx.simulate_keystrokes("cmd-v") }
            o.view.update(o.vcx, |v, _| v.model.run("fini.compose.tick"));
            let mut c = eng.borrow().composers.values().last().unwrap().clone();
            assert!(c.body.starts_with("One"), "{end:?} {plain}: pasted");
            (c.quote_removed, c.sig) = (true, fini_app::compose::composer::SigState::Removed);
            let m = fini_mime::message::built(&fini_app::compose::mime::build(&c, 0).unwrap()).unwrap();
            parts.push((end, plain, m.text.replace("\r\n", "\n").trim_end().to_string(), m.html.unwrap()));
        }
    }
    let html = parts[0].3.clone();
    let other: Vec<_> = parts.iter().filter(|p| p.2 != "One\nTwo\n\nThree" || p.3 != html).collect();
    assert!(other.is_empty(), "{other:#?}");
}

#[gpui::test]
fn plain_text_only_is_ticked_while_it_is_on(cx: &mut TestAppContext) {
    let mut o = open(cx, fixture::demo());
    o.vcx.simulate_keystrokes("cmd-r");
    o.vcx.run_until_parked();
    let ticked = |o: &mut Opened| o.vcx.update(|_, cx| item(cx, "fini.compose.plain_text", None)).checked;
    assert!(!ticked(&mut o));
    o.choose("fini.compose.plain_text");
    assert!(ticked(&mut o));
    o.choose("fini.compose.plain_text");
    assert!(!ticked(&mut o));
}

/// The palette gives no choice, so it takes the next one and says which.
#[gpui::test]
fn density_appearance_and_reader_take_the_next_choice_from_the_palette(cx: &mut TestAppContext) {
    let mut o = open(cx, fixture::demo());
    let start = o.shared.borrow().settings.density;
    let mut seen = vec![];
    for _ in 0..3 {
        o.palette("fini.view.density");
        let d = o.shared.borrow().settings.density;
        assert_eq!(o.toast(), format!("Density: {}", d.title()));
        seen.push(d);
    }
    assert_eq!(seen[2], start, "round to where it began");
    assert!(Density::ALL.iter().all(|d| seen.contains(d)));
    o.shared.borrow_mut().settings.theme = ThemeMode::System;
    for (want, name) in [(ThemeMode::Light, "Light"), (ThemeMode::Dark, "Dark"), (ThemeMode::System, "System")] {
        o.palette("fini.view.theme");
        let theme = o.shared.borrow().settings.theme;
        assert_eq!((theme, o.toast()), (want, format!("Appearance: {name}")));
    }
    for (want, name) in [(ReaderPosition::Below, "Below"), (ReaderPosition::Off, "Off"), (ReaderPosition::Right, "Right")] {
        o.palette("fini.view.reader_position");
        assert_eq!((o.view.read_with(o.vcx, |v, _| v.model.layout.reader), o.toast()), (want, format!("Reader: {name}")));
    }
}
