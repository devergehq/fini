//! Select All, Copy, Cut, Paste, Undo and Redo in a text field: by key as macOS
//! gives it, and by the menu (decisions.md D272, D273).

use super::*;
use fini_app::views::main::model::{Dialog, Overlay};

impl Mail {
    fn model<R>(&mut self, h: AnyWindowHandle, f: impl FnOnce(&mut WindowModel) -> R) -> R {
        h.downcast::<MainView>().unwrap().update(&mut self.r.cx, |v, _, _| f(&mut v.model)).unwrap()
    }

    /// The mail window in front, with every row of its list.
    fn listed(&mut self) -> (AnyWindowHandle, usize) {
        let main = self.main;
        self.r.command(main, "fini.compose.tick", None);
        self.activate(main);
        let n = self.model(main, |m| m.rows().len());
        assert!(n > 1, "a list with {n}");
        (main, n)
    }
}

/// The fields of a main window, by the keys that put the cursor there, and the
/// part of a reply.
const FIELDS: [(&str, &[&str], Option<&str>); 9] = [
    ("search", &["/"], None),
    ("palette", &["cmd-k"], None),
    ("label list", &["l"], None),
    ("shortcut list", &["?"], None),
    ("find", &[], None),
    ("reply, To", &["r"], Some("to")),
    ("reply, Cc", &["r"], Some("cc")),
    ("reply, Subject", &["r"], Some("subject")),
    ("reply, body", &["r"], Some("body")),
];

impl Mail {
    fn into_field(&mut self, h: AnyWindowHandle, keys: &[&'static str], part: Option<&'static str>) {
        for k in keys {
            self.stroke(k);
        }
        if keys.is_empty() {
            self.r.command(h, "fini.find", None);
            assert_eq!(self.model(h, |m| m.context()), "FindText");
        }
        if part.is_some() {
            self.r.command(h, "fini.compose.field", part);
            assert_eq!(self.model(h, |m| fini_app::compose::focused_field(m)), part);
        }
    }
}

/// ⌘A in a field, then Escape and E: one mail is Done, not the list.
#[test]
fn mnu_02_select_all_in_a_field_leaves_the_list_alone() {
    for (field, keys, part) in FIELDS {
        let mut m = Mail::idle();
        let (main, n) = m.listed();
        m.into_field(main, keys, part);
        m.stroke("cmd-a");
        assert_eq!(m.model(main, |m| m.selection.len()), 0, "{field}: of {n} rows");
        for _ in 0..4 {
            if m.model(main, |m| m.text_buffer().is_some()) {
                m.stroke("escape");
            }
        }
        assert_eq!(m.model(main, |m| m.rows().len()), n, "{field}");
        m.stroke("e");
        assert_eq!(m.model(main, |m| m.rows().len()), n - 1, "{field}");
    }
}

const MARK: &str = "nothing was copied";

impl Mail {
    fn clipboard(&mut self) -> Option<String> {
        self.r.cx.update(|cx| cx.read_from_clipboard()).and_then(|c| c.text())
    }

    fn mark(&mut self) {
        self.r.cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(MARK.into())));
    }

    /// An item of the Edit menu, by its key or by the menu. Whether the menu had it.
    fn edit(&mut self, menu: bool, title: &str) -> bool {
        if menu {
            return self.choose(|t, _| t == title);
        }
        self.stroke(match title {
            "Select All" => "cmd-a",
            "Copy" => "cmd-c",
            "Cut" => "cmd-x",
            "Paste" => "cmd-v",
            "Undo" => "cmd-z",
            "Redo" => "cmd-shift-z",
            _ => panic!("{title}"),
        })
    }

    fn types(&mut self, text: &'static str) {
        for k in text.split_inclusive(|_: char| true) {
            assert!(self.stroke(if k == " " { "space" } else { k }), "{k} is typed");
        }
    }

    fn field(&mut self, h: AnyWindowHandle) -> (String, Option<std::ops::Range<usize>>) {
        self.model(h, |m| m.text_buffer().map(|b| (b.text.clone(), b.selection())).expect("a field has the cursor"))
    }

    /// The three, in the field that has the cursor. What a reply filled in goes first.
    fn edits(&mut self, h: AnyWindowHandle, menu: bool, case: &str) {
        if !self.field(h).0.is_empty() {
            self.edit(menu, "Select All");
            self.stroke("backspace");
        }
        assert_eq!(self.field(h), (String::new(), None), "{case}: empty");
        self.mark();
        self.types("one two");
        self.edit(menu, "Copy");
        self.edit(menu, "Cut");
        assert_eq!((self.field(h).0.as_str(), self.clipboard().as_deref()), ("one two", Some(MARK)), "{case}: nothing is selected");
        assert!(self.edit(menu, "Select All"), "{case}");
        assert_eq!(self.field(h), ("one two".into(), Some(0..7)), "{case}");
        assert!(self.edit(menu, "Copy"), "{case}");
        assert_eq!(self.clipboard().as_deref(), Some("one two"), "{case}");
        self.types("x");
        assert_eq!(self.field(h).0, "x", "{case}: typing takes its place");
        self.edit(menu, "Select All");
        assert!(self.edit(menu, "Cut"), "{case}");
        assert_eq!((self.field(h).0.as_str(), self.clipboard().as_deref()), ("", Some("x")), "{case}: cut");
        self.edit(menu, "Select All");
        self.edit(menu, "Copy");
        assert_eq!(self.clipboard().as_deref(), Some("x"), "{case}: an empty field gives nothing");
        assert_eq!(self.model(h, |m| m.selection.len()), 0, "{case}: no mail is selected");
    }
}

#[test]
fn key_25_select_all_copy_and_cut_in_each_field_of_a_main_window() {
    for (field, keys, part) in FIELDS {
        for menu in [false, true] {
            let mut m = Mail::idle();
            let (main, _) = m.listed();
            m.into_field(main, keys, part);
            m.edits(main, menu, &format!("{field}, by {}", if menu { "menu" } else { "key" }));
        }
    }
}

#[test]
fn key_25_select_all_copy_and_cut_in_a_compose_window() {
    for menu in [false, true] {
        let mut m = Mail::idle();
        m.put(Front::Compose);
        let h = m.active().unwrap();
        for field in ["to", "cc", "bcc", "subject", "body"] {
            m.r.command(h, "fini.compose.field", Some(field));
            m.edits(h, menu, &format!("{field}, by {}", if menu { "menu" } else { "key" }));
        }
        // From has no text, and the window has no list.
        m.types("text");
        m.r.command(h, "fini.compose.field", Some("from"));
        m.mark();
        for title in ["Select All", "Copy", "Cut"] {
            m.edit(menu, title);
        }
        assert_eq!((m.clipboard().as_deref(), m.model(h, |m| m.selection.len())), (Some(MARK), 0));
        // The preview is read, not written in.
        m.r.command(h, "fini.compose.field", Some("body"));
        m.edit(menu, "Select All");
        m.r.command(h, "fini.compose.preview", None);
        m.edit(menu, "Cut");
        assert_eq!(m.model(h, |m| m.compose.as_ref().unwrap().draft.body.text.clone()), "text");
    }
}

/// With everything selected, ⌫ takes all recipients and not only the last.
#[test]
fn key_25_backspace_takes_the_selected_recipients() {
    let mut m = Mail::idle();
    m.put(Front::Compose);
    let h = m.active().unwrap();
    m.r.command(h, "fini.compose.field", Some("to"));
    m.model(h, |m| m.edit(Some("kate@client.example, lee@client.example, ")));
    m.stroke("cmd-a");
    m.stroke("backspace");
    assert_eq!(m.field(h).0, "");
}

/// Outside a field: every row, and the conversation's line.
#[test]
fn mnu_02_select_all_and_copy_in_the_list() {
    for menu in [false, true] {
        let mut m = Mail::idle();
        let (main, n) = m.listed();
        m.model(main, |m| m.click_row(0, false));
        m.r.command(main, "fini.compose.tick", None);
        assert_eq!(m.model(main, |m| m.context()), "List");
        m.mark();
        assert!(m.edit(menu, "Select All"));
        assert_eq!(m.model(main, |m| m.selection.len()), n);
        assert!(m.edit(menu, "Copy"));
        let copied = m.clipboard().unwrap();
        assert!(copied != MARK && copied.lines().count() >= n, "{copied}");
        m.mark();
        m.edit(menu, "Cut");
        assert_eq!((m.clipboard().as_deref(), m.model(main, |m| m.rows().len())), (Some(MARK), n), "nothing to cut");
    }
}

#[test]
fn key_25_select_all_copy_and_cut_in_settings() {
    for menu in [false, true] {
        let mut m = Mail::idle();
        m.put(Front::SettingsOverMail);
        let w = m.active().unwrap().downcast::<sv::SettingsView>().unwrap();
        for filter in [false, true] {
            let case = format!("shortcut filter {filter}, menu {menu}");
            if filter {
                w.update(&mut m.r.cx, |v, window, cx| {
                    v.select_pane(fini_app::settings::schema::Pane::Keyboard, window, cx);
                    v.editing = Some((sv::EditTarget::ShortcutFilter, Default::default()));
                    cx.notify();
                })
                .unwrap();
                m.r.cx.run_until_parked();
            }
            let text = |m: &mut Mail| w.read_with(&m.r.cx, |v, _| v.editing.as_ref().map_or(&v.query, |(_, b)| b).text.clone()).unwrap();
            m.mark();
            for k in ["u", "n", "d", "o"] {
                m.stroke(k);
            }
            m.edit(menu, "Copy");
            assert_eq!((text(&mut m).as_str(), m.clipboard().as_deref()), ("undo", Some(MARK)), "{case}: nothing is selected");
            m.edit(menu, "Select All");
            m.edit(menu, "Copy");
            assert_eq!(m.clipboard().as_deref(), Some("undo"), "{case}");
            m.stroke("x");
            assert_eq!(text(&mut m), "x", "{case}");
            m.edit(menu, "Select All");
            m.edit(menu, "Cut");
            assert_eq!((text(&mut m).as_str(), m.clipboard().as_deref()), ("", Some("x")), "{case}");
            let main = m.main;
            assert_eq!(m.model(main, |m| m.selection.len()), 0, "{case}");
        }
    }
}

/// The field takes the keys itself, whichever keys the menu's items have.
#[test]
fn key_25_a_field_takes_the_keys_before_the_menu() {
    for front in [Front::Mail, Front::Compose, Front::Settings] {
        let mut m = Mail::idle();
        m.put(front);
        let h = m.active().unwrap();
        match front {
            Front::Mail => assert!(m.stroke("/")),
            Front::Compose => m.r.command(h, "fini.compose.field", Some("subject")),
            _ => {}
        }
        m.stroke("a");
        m.stroke("b");
        for key in ["cmd-a", "cmd-c", "cmd-x", "cmd-v", "cmd-z", "cmd-shift-z"] {
            let took = h.update(&mut m.r.cx, |_, w, cx| w.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx)).unwrap();
            m.r.cx.run_until_parked();
            assert!(took, "{front:?}: {key}");
        }
        assert_eq!(m.clipboard().as_deref(), Some("ab"), "{front:?}");
    }
}

/// A conversation's own window shows no list: nothing is selected there.
#[test]
fn mnu_02_select_all_selects_no_mail_in_a_window_without_a_list() {
    let mut m = Mail::idle();
    m.put(Front::Message);
    let h = m.active().unwrap();
    let (rows, selected) = m.model(h, |m| {
        m.run_arg("fini.select_all", None);
        (m.rows().len(), m.selection.len())
    });
    assert!(rows > 0);
    assert_eq!(selected, 0);
}

impl Mail {
    fn put_on_clipboard(&mut self, text: &str) {
        self.r.cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into())));
    }
}

/// Settings: what is pasted is one line, and Undo and Redo are about the field.
#[test]
fn key_25_paste_undo_and_redo_in_settings() {
    let fields = [None, Some(sv::EditTarget::ShortcutFilter), Some(sv::EditTarget::AddClientId), Some(sv::EditTarget::AddClientSecret)];
    for (field, menu) in fields.into_iter().flat_map(|f| [(f.clone(), false), (f, true)]) {
        let case = format!("{field:?}, menu {menu}");
        let mut m = Mail::idle();
        m.put(Front::SettingsOverMail);
        let w = m.active().unwrap().downcast::<sv::SettingsView>().unwrap();
        w.update(&mut m.r.cx, |v, _, cx| {
            v.editing = field.map(|f| (f, Default::default()));
            cx.notify();
        })
        .unwrap();
        m.r.cx.run_until_parked();
        let main = m.main;
        let n = m.model(main, |m| m.rows().len());
        let text = |m: &mut Mail| w.read_with(&m.r.cx, |v, _| v.editing.as_ref().map_or(&v.query, |(_, b)| b).text.clone()).unwrap();
        m.put_on_clipboard("one\r\n\r\ntwo\tthree\u{7}\n");
        m.edit(menu, "Paste");
        assert_eq!(text(&mut m), "one two three", "{case}");
        m.stroke("x");
        m.edit(menu, "Undo");
        assert_eq!(text(&mut m), "one two three", "{case}: the letter is undone");
        m.edit(menu, "Undo");
        assert_eq!(text(&mut m), "", "{case}: and the paste");
        m.edit(menu, "Undo");
        m.edit(menu, "Redo");
        assert_eq!(text(&mut m), "one two three", "{case}: redone");
        m.edit(menu, "Select All");
        m.put_on_clipboard("four");
        m.edit(menu, "Paste");
        assert_eq!(text(&mut m), "four", "{case}: in place of the selection");
        m.put_on_clipboard("\n");
        m.edit(menu, "Paste");
        assert_eq!(text(&mut m), "four", "{case}: nothing to paste");
        assert_eq!(m.model(main, |m| m.rows().len()), n, "{case}: no mail is touched");
    }
}

fn pastes(m: &mut Mail, h: AnyWindowHandle) -> bool {
    h.downcast::<MainView>().unwrap().update(&mut m.r.cx, |v, _, cx| app::paste_here(v, cx)).unwrap()
}

#[test]
fn mnu_02_paste_in_each_field_of_a_mail_window() {
    for (field, keys, part) in FIELDS {
        for menu in [false, true] {
            let mut m = Mail::idle();
            let (main, _) = m.listed();
            m.into_field(main, keys, part);
            let was = m.field(main).0;
            m.put_on_clipboard("four");
            assert!(m.edit(menu, "Paste"), "{field}, menu {menu}");
            assert_eq!(m.field(main).0, format!("{was}four"), "{field}, menu {menu}");
        }
    }
    // With no field there is nothing to paste into.
    let mut m = Mail::idle();
    let (main, _) = m.listed();
    m.model(main, |m| m.click_row(0, false));
    m.r.command(main, "fini.compose.tick", None);
    assert!(!m.model(main, |m| m.menu_state().editable_focus));
    m.put_on_clipboard("four");
    assert!(!pastes(&mut m, main));
}

/// The keys that delete a word or the line: the list shows what fits the text
/// that is left, as when that text is typed.
#[test]
fn key_25_the_list_follows_the_keys_that_delete() {
    /// The list opened by `open`, with two labels in every account.
    fn opened(open: &'static str) -> (Mail, AnyWindowHandle) {
        let mut m = Mail::idle();
        let (main, _) = m.listed();
        let accounts = m.model(main, |m| m.rows().into_iter().map(|r| r.account).collect::<Vec<_>>());
        let hub = fini_app::inbox::live_hub().expect("live mail");
        for a in accounts {
            hub.labels.lock().unwrap().insert(a, ["Invoices".to_string(), "Travel".to_string()].into());
        }
        m.stroke(open);
        (m, main)
    }
    fn shown(m: &mut Mail, h: AnyWindowHandle) -> usize {
        m.model(h, |m| match m.overlay.as_ref().expect("the list is open") {
            Overlay::Palette(p) => p.results.len(),
            Overlay::Labels(l) => l.names().len(),
            Overlay::Shortcuts(_) => panic!("not this one"),
        })
    }
    for (open, key) in [("cmd-k", "cmd-backspace"), ("cmd-k", "alt-backspace"), ("l", "cmd-backspace"), ("l", "alt-backspace")] {
        let (mut m, main) = opened(open);
        m.types("i");
        assert!(shown(&mut m, main) > 0, "{open}: something fits");
        m.types(" zqzq");
        assert_eq!(shown(&mut m, main), 0, "{open}: nothing fits");
        m.stroke(key);
        let left = m.field(main).0;
        let now = shown(&mut m, main);
        m.r.quit();
        let (mut n, other) = opened(open);
        for c in left.chars() {
            n.stroke(if c == ' ' { "space" } else { "i" });
        }
        assert_eq!(n.field(other).0, left);
        assert_eq!(now, shown(&mut n, other), "{open}, {key}: “{left}”");
        n.r.quit();
    }
}

/// The Edit menu stays about Settings' field while a mail window behind it
/// does something, and when the default mail app changes.
#[test]
fn mnu_03_the_edit_menu_is_about_the_window_in_front() {
    let edit = |m: &mut Mail| -> Vec<String> {
        let all = ["Undo", "Redo", "Cut", "Copy", "Paste", "Select All"];
        m.menu().into_iter().map(|(t, _, _)| t).filter(|t| all.iter().any(|a| t.starts_with(a)) && !t.starts_with("Copy ") && !t.starts_with("Paste ")).collect()
    };
    let mut m = Mail::idle();
    m.put(Front::SettingsOverMail);
    let settings = m.active().unwrap();
    m.stroke("a");
    m.stroke("b");
    let was = edit(&mut m);
    assert!(was.iter().any(|t| t == "Undo") && was.iter().any(|t| t == "Paste"), "{was:?}");
    let main = m.main;
    m.r.command(main, "fini.done", None);
    assert_eq!(m.active(), Some(settings));
    assert_eq!(edit(&mut m), was, "after a command in the mail window");
    main.downcast::<MainView>().unwrap().update(&mut m.r.cx, |v, _, cx| app::refresh_menus(cx, &v.model)).unwrap();
    m.r.cx.run_until_parked();
    assert_eq!(edit(&mut m), was, "after the default mail app changed");
    // In front again, the mail window has its own.
    m.activate(main);
    m.r.command(main, "fini.compose.tick", None);
    let now = edit(&mut m);
    assert!(now.iter().any(|t| t == "Undo Done") && !now.iter().any(|t| t == "Undo"), "{now:?}");
}

impl Mail {
    /// The Undo and Redo that the menu bar offers.
    fn history(&mut self) -> Vec<String> {
        self.menu().into_iter().map(|(t, _, _)| t).filter(|t| t.starts_with("Undo") || t.starts_with("Redo")).collect()
    }

    /// The cursor in the list, and its first mail is Done.
    fn one_done(&mut self, h: AnyWindowHandle) -> usize {
        self.model(h, |m| m.click_row(0, false));
        self.r.command(h, "fini.compose.tick", None);
        let n = self.model(h, |m| m.rows().len());
        self.stroke("e");
        assert_eq!(self.model(h, |m| m.rows().len()), n - 1);
        n
    }

    fn last_action(&mut self, h: AnyWindowHandle) -> String {
        self.model(h, |m| fini_app::inbox::undo_title(m))
    }
}

/// With the cursor in a field, Undo and Redo are about its typing (D274).
#[test]
fn key_25_undo_and_redo_in_each_field_of_a_mail_window() {
    for (field, keys, part) in FIELDS {
        for menu in [false, true] {
            let case = format!("{field}, menu {menu}");
            let mut m = Mail::idle();
            let (main, _) = m.listed();
            m.one_done(main);
            m.into_field(main, keys, part);
            let was = m.field(main).0;
            if part.is_none() {
                assert_eq!(m.history(), Vec::<String>::new(), "{case}: nothing typed yet");
            }
            m.types("ab");
            assert_eq!(m.history(), ["Undo"], "{case}");
            assert!(m.edit(menu, "Undo"), "{case}");
            assert_eq!(m.field(main).0, format!("{was}a"), "{case}: undone");
            assert_eq!(m.history(), ["Undo", "Redo"], "{case}");
            assert!(m.edit(menu, "Redo"), "{case}");
            assert_eq!(m.field(main).0, format!("{was}ab"), "{case}: redone");
            assert_eq!(m.last_action(main), "Undo Done", "{case}: the mail stays Done");
        }
    }
}

#[test]
fn key_25_undo_and_redo_in_a_compose_window() {
    for menu in [false, true] {
        let mut m = Mail::idle();
        m.put(Front::Compose);
        let h = m.active().unwrap();
        for field in ["to", "subject", "body"] {
            m.r.command(h, "fini.compose.field", Some(field));
            let was = m.field(h).0;
            m.types("ab");
            assert!(m.edit(menu, "Undo"), "{field}, menu {menu}");
            assert_eq!(m.field(h).0, format!("{was}a"), "{field}, menu {menu}");
            assert!(m.edit(menu, "Redo"), "{field}, menu {menu}");
            assert_eq!(m.field(h).0, format!("{was}ab"), "{field}, menu {menu}");
        }
    }
}

/// With no cursor in a field they are about mail, and the titles say what. The
/// Done of a mail marked as possibly critical takes the mark away too: that is
/// undone, and not offered again.
#[test]
fn mnu_06_undo_and_redo_of_mail_outside_a_field() {
    for (menu, marked) in [(false, false), (true, false), (false, true), (true, true)] {
        let case = format!("menu {menu}, marked {marked}");
        let mut m = Mail::idle();
        let (main, n) = m.listed();
        let at = m.model(main, |m| {
            let marks: Vec<_> = m.shared.borrow().mailbox.possibly_critical.iter().cloned().collect();
            m.rows().iter().position(|r| marks.contains(&r.thread) == marked)
        });
        let at = at.unwrap_or_else(|| panic!("{case}: no such mail"));
        m.model(main, |m| m.click_row(at, false));
        m.r.command(main, "fini.compose.tick", None);
        m.stroke("e");
        assert_eq!(m.model(main, |m| m.rows().len()), n - 1, "{case}");
        assert_eq!(m.history(), ["Undo Done"], "{case}");
        assert!(if menu { m.choose(|t, _| t == "Undo Done") } else { m.stroke("cmd-z") }, "{case}");
        assert_eq!(m.model(main, |m| m.rows().len()), n, "{case}: back");
        if marked {
            assert_eq!(m.history(), Vec::<String>::new(), "{case}");
            continue;
        }
        assert_eq!(m.history(), ["Redo Done"], "{case}");
        assert!(if menu { m.choose(|t, _| t == "Redo Done") } else { m.stroke("cmd-shift-z") }, "{case}");
        assert_eq!(m.model(main, |m| m.rows().len()), n - 1, "{case}: Done again");
    }
}

/// While the preview shows, or a question waits, they change nothing: in a
/// reply's text, and in the list.
#[test]
fn key_25_undo_changes_nothing_under_the_preview_or_a_question() {
    for (over, covered) in [("preview", "reply"), ("question", "reply"), ("question", "list")] {
        let case = format!("{over} over the {covered}");
        let mut m = Mail::idle();
        let (main, _) = m.listed();
        let n = m.one_done(main);
        if covered == "reply" {
            m.into_field(main, &["r"], Some("body"));
            m.types("abc");
            // Something to undo and something to redo.
            m.stroke("cmd-z");
            assert_eq!(m.history(), ["Undo", "Redo"], "{case}");
        }
        let text = |m: &mut Mail| m.model(main, |m| m.compose.as_ref().map(|c| c.draft.body.text.clone()));
        let was = text(&mut m);
        if over == "preview" {
            m.r.command(main, "fini.compose.preview", None);
        } else {
            m.model(main, |m| m.dialog = Some(Dialog::MarkAllDone { critical: vec![], others: vec![], include_critical: false }));
            m.r.command(main, "fini.compose.tick", None);
            assert!(m.model(main, |m| question::asked(m).is_some()), "{case}: it waits");
        }
        assert_eq!(m.history(), Vec::<String>::new(), "{case}");
        for key in ["cmd-z", "cmd-shift-z"] {
            m.stroke(key);
            assert_eq!(text(&mut m), was, "{case}: {key}");
        }
        for id in ["fini.undo", "fini.redo"] {
            m.r.cx.update(|cx| cx.dispatch_action(&app::EditItem { id: id.into() }));
            m.r.cx.run_until_parked();
            assert_eq!(text(&mut m), was, "{case}: {id}");
        }
        assert_eq!(m.last_action(main), "Undo Done", "{case}");
        assert_eq!(m.model(main, |m| m.rows().len()), n - 1, "{case}: the mail stays Done");
    }
}

/// During a send's hold: right after Send the cursor is in no field, and Undo
/// takes the message back. In a field it is about the typing, and the message
/// goes out once.
#[test]
fn cmp_29_undo_during_the_hold() {
    for what in [What::New, What::Reply] {
        for menu in [false, true] {
            for in_field in [false, true] {
                let case = format!("{what:?}, menu {menu}, in a field {in_field}");
                let mut m = Mail::idle();
                let from = write(&m.w, &mut m.r, what);
                let main = m.main;
                m.r.command(from, "fini.send", None);
                m.activate(main);
                m.r.command(main, "fini.compose.tick", None);
                assert!(m.model(main, |m| m.text_buffer().is_none()), "{case}: the cursor is in no field");
                assert_eq!(m.r.eng.borrow().held_keys().len(), 1, "{case}: held");
                if in_field {
                    m.stroke("/");
                    m.types("ab");
                    assert!(m.edit(menu, "Undo"), "{case}");
                    assert_eq!(m.field(main).0, "a", "{case}");
                } else {
                    assert!(if menu { m.choose(|t, _| t.starts_with("Undo")) } else { m.stroke("cmd-z") }, "{case}");
                }
                assert_eq!(m.r.eng.borrow().held_keys().len(), usize::from(in_field), "{case}");
                m.r.eng.borrow_mut().advance(11_000);
                for _ in 0..4 {
                    m.ticks();
                }
                assert_eq!(m.w.send.sent().len(), usize::from(in_field), "{case}");
                m.r.quit();
            }
        }
    }
}
