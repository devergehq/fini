//! Select All, Copy and Cut in a text field: by key as macOS gives it, and by
//! the menu (decisions.md D272).

use super::*;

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

    /// Select All, Copy or Cut, by its key or by the menu. Whether the menu had it.
    fn edit(&mut self, menu: bool, title: &str) -> bool {
        if menu {
            return self.choose(|t, _| t == title);
        }
        self.stroke(match title {
            "Select All" => "cmd-a",
            "Copy" => "cmd-c",
            _ => "cmd-x",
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
        for key in ["cmd-a", "cmd-c", "cmd-x"] {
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
