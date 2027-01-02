//! A minimal editable text buffer with its own typing undo (D77): used by the
//! search box, the palette query and the compose host's fields.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextBuffer {
    pub text: String,
    /// Cursor as a char offset.
    pub cursor: usize,
    /// The other end of the selection, when one is made (shift+arrows);
    /// the selection runs between it and the cursor (REQ-CMP-19).
    pub anchor: Option<usize>,
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
}

/// `s` with every kind of line break as `\n`.
pub fn line_breaks(s: &str) -> String {
    s.replace("\r\n", "\n").replace(['\r', '\u{2028}', '\u{2029}'], "\n")
}

/// `s` for a field of one line: line breaks and tabs are one space, and the
/// other control characters go.
pub fn one_line(s: &str) -> String {
    let parts = s.split(|c: char| matches!(c, '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}'));
    let parts: Vec<String> = parts.map(|p| p.chars().filter(|c| !c.is_control()).collect()).collect();
    parts.into_iter().filter(|p: &String| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

impl TextBuffer {
    pub fn new(text: &str) -> Self {
        TextBuffer { text: text.to_string(), cursor: text.chars().count(), ..Default::default() }
    }

    fn snapshot(&mut self) {
        self.undo.push((self.text.clone(), self.cursor));
        self.redo.clear();
    }

    fn byte(&self, ch: usize) -> usize {
        self.text.char_indices().nth(ch).map(|(b, _)| b).unwrap_or(self.text.len())
    }

    /// The selected char range, if any is non-empty.
    pub fn selection(&self) -> Option<std::ops::Range<usize>> {
        let a = self.anchor?;
        (a != self.cursor).then(|| a.min(self.cursor)..a.max(self.cursor))
    }

    /// Select a char range; the cursor goes to its end.
    pub fn select(&mut self, r: std::ops::Range<usize>) {
        let n = self.text.chars().count();
        self.anchor = Some(r.start.min(n));
        self.cursor = r.end.min(n);
    }

    /// ← / → move the cursor one char; with shift they extend the selection.
    /// Without shift, a selection collapses to its start or end.
    pub fn move_cursor(&mut self, d: isize, extend: bool) {
        if extend {
            self.anchor.get_or_insert(self.cursor);
        } else if let Some(r) = self.selection() {
            self.cursor = if d < 0 { r.start } else { r.end };
            self.anchor = None;
            return;
        } else {
            self.anchor = None;
        }
        let n = self.text.chars().count() as isize;
        self.cursor = (self.cursor as isize + d).clamp(0, n) as usize;
    }

    /// Remove the selected text (no undo snapshot); returns whether there was one.
    fn cut_selection(&mut self) -> bool {
        let Some(r) = self.selection() else {
            self.anchor = None;
            return false;
        };
        let (a, b) = (self.byte(r.start), self.byte(r.end));
        self.text.replace_range(a..b, "");
        self.cursor = r.start;
        self.anchor = None;
        true
    }

    /// Do `e`; the text that goes to the clipboard, if any.
    pub fn edit(&mut self, e: TextEdit) -> Option<String> {
        if e == TextEdit::SelectAll {
            self.select(0..self.text.chars().count());
            return None;
        }
        let r = self.selection()?;
        let s = self.text[self.byte(r.start)..self.byte(r.end)].to_string();
        if e == TextEdit::Cut {
            self.snapshot();
            self.cut_selection();
        }
        Some(s)
    }

    pub fn insert(&mut self, s: &str) {
        self.snapshot();
        self.cut_selection();
        let b = self.byte(self.cursor);
        self.text.insert_str(b, s);
        self.cursor += s.chars().count();
    }

    pub fn backspace(&mut self) {
        if self.selection().is_some() {
            self.snapshot();
            self.cut_selection();
            return;
        }
        self.anchor = None;
        if self.cursor == 0 {
            return;
        }
        self.snapshot();
        let a = self.byte(self.cursor - 1);
        let b = self.byte(self.cursor);
        self.text.replace_range(a..b, "");
        self.cursor -= 1;
    }

    pub fn set_cursor(&mut self, c: usize) {
        self.anchor = None;
        self.cursor = c.min(self.text.chars().count());
    }

    pub fn clear(&mut self) {
        self.snapshot();
        self.text.clear();
        self.cursor = 0;
        self.anchor = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some((t, c)) = self.undo.pop() else { return false };
        self.redo.push((std::mem::replace(&mut self.text, t), self.cursor));
        self.cursor = c;
        self.anchor = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some((t, c)) = self.redo.pop() else { return false };
        self.undo.push((std::mem::replace(&mut self.text, t), self.cursor));
        self.cursor = c;
        self.anchor = None;
        true
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// Where `unit` lands from the cursor, as a char offset.
    fn target(&self, unit: Unit) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let n = chars.len();
        let c = self.cursor.min(n);
        let word = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '\'';
        match unit {
            Unit::Char(d) => (c as isize + d).clamp(0, n as isize) as usize,
            Unit::WordLeft => {
                let mut i = c;
                while i > 0 && !word(chars[i - 1]) {
                    i -= 1;
                }
                while i > 0 && word(chars[i - 1]) {
                    i -= 1;
                }
                i
            }
            Unit::WordRight => {
                let mut i = c;
                while i < n && !word(chars[i]) {
                    i += 1;
                }
                while i < n && word(chars[i]) {
                    i += 1;
                }
                i
            }
            Unit::LineStart => chars[..c].iter().rposition(|&ch| ch == '\n').map(|p| p + 1).unwrap_or(0),
            Unit::LineEnd => chars[c..].iter().position(|&ch| ch == '\n').map(|p| c + p).unwrap_or(n),
            Unit::DocStart => 0,
            Unit::DocEnd => n,
        }
    }

    /// Remove the chars between the cursor and `to` (either side), with undo.
    fn delete_to(&mut self, to: usize) {
        let (a, b) = (to.min(self.cursor), to.max(self.cursor));
        self.anchor = None;
        if a == b {
            return;
        }
        self.snapshot();
        let (ba, bb) = (self.byte(a), self.byte(b));
        self.text.replace_range(ba..bb, "");
        self.cursor = a;
    }

    /// Apply one macOS text-editing operation (D164).
    pub fn apply(&mut self, op: TextOp) {
        match op {
            TextOp::Move(unit, extend) => {
                if extend {
                    self.anchor.get_or_insert(self.cursor);
                } else if let Some(r) = self.selection() {
                    // A move without Shift starts from the selection's
                    // edge on its side; a char move stops there.
                    self.anchor = None;
                    let backward = matches!(unit, Unit::Char(-1) | Unit::WordLeft | Unit::LineStart | Unit::DocStart);
                    self.cursor = if backward { r.start } else { r.end };
                    if matches!(unit, Unit::Char(_)) {
                        return;
                    }
                } else {
                    self.anchor = None;
                }
                self.cursor = self.target(unit);
                if self.anchor == Some(self.cursor) {
                    self.anchor = None;
                }
            }
            TextOp::Delete(unit) => {
                if self.selection().is_some() {
                    self.snapshot();
                    self.cut_selection();
                    return;
                }
                let to = self.target(unit);
                self.delete_to(to);
            }
            TextOp::Kill => {
                if self.selection().is_some() {
                    self.snapshot();
                    self.cut_selection();
                    return;
                }
                // At a line's end ⌃K joins the next line, as in Cocoa.
                let end = self.target(Unit::LineEnd);
                let to = if end == self.cursor { self.target(Unit::Char(1)) } else { end };
                self.delete_to(to);
            }
        }
    }
}

impl std::fmt::Display for TextBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// How far a text move or delete reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Char(isize),
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
}

/// A macOS text-editing key, the same in every Fini text field (D164).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextOp {
    /// Move the cursor; `true` extends the selection (Shift).
    Move(Unit, bool),
    /// Delete from the cursor to the unit (or the selection).
    Delete(Unit),
    /// ⌃K: delete to the line's end, or join the next line at its end.
    Kill,
}

impl TextOp {
    /// The editing operation a keystroke means in a text field (Cocoa's
    /// standard key bindings), or None. Plain ⌫ is left to the field, which
    /// may give it a meaning of its own (a recipient token comes off).
    pub fn from_stroke(s: &crate::keymap::Stroke) -> Option<TextOp> {
        let (cmd, ctrl, alt, shift) = (s.cmd, s.ctrl, s.alt, s.shift);
        let plain = !cmd && !ctrl && !alt;
        let mv = |u: Unit| Some(TextOp::Move(u, shift));
        match s.key.as_str() {
            "left" if plain => mv(Unit::Char(-1)),
            "right" if plain => mv(Unit::Char(1)),
            "left" if alt && !cmd && !ctrl => mv(Unit::WordLeft),
            "right" if alt && !cmd && !ctrl => mv(Unit::WordRight),
            "left" if (cmd || ctrl) && !alt => mv(Unit::LineStart),
            "right" if (cmd || ctrl) && !alt => mv(Unit::LineEnd),
            "up" if cmd && !ctrl && !alt => mv(Unit::DocStart),
            "down" if cmd && !ctrl && !alt => mv(Unit::DocEnd),
            "home" if plain => mv(Unit::DocStart),
            "end" if plain => mv(Unit::DocEnd),
            "a" if ctrl && !cmd && !alt => mv(Unit::LineStart),
            "e" if ctrl && !cmd && !alt => mv(Unit::LineEnd),
            "b" if ctrl && !cmd && !alt => mv(Unit::Char(-1)),
            "f" if ctrl && !cmd && !alt => mv(Unit::Char(1)),
            "backspace" if alt && !cmd && !ctrl => Some(TextOp::Delete(Unit::WordLeft)),
            "backspace" if cmd && !alt && !ctrl => Some(TextOp::Delete(Unit::LineStart)),
            "h" if ctrl && !cmd && !alt && !shift => Some(TextOp::Delete(Unit::Char(-1))),
            "delete" if plain => Some(TextOp::Delete(Unit::Char(1))),
            "delete" if alt && !cmd && !ctrl => Some(TextOp::Delete(Unit::WordRight)),
            "delete" if cmd && !alt && !ctrl => Some(TextOp::Delete(Unit::LineEnd)),
            "d" if ctrl && !cmd && !alt && !shift => Some(TextOp::Delete(Unit::Char(1))),
            "k" if ctrl && !cmd && !alt && !shift => Some(TextOp::Kill),
            _ => None,
        }
    }
}

/// What the Edit menu and its keys do in a text field (D272).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextEdit {
    SelectAll,
    Copy,
    Cut,
}

impl TextEdit {
    pub fn from_stroke(s: &crate::keymap::Stroke) -> Option<TextEdit> {
        if !s.cmd || s.ctrl || s.alt || s.shift {
            return None;
        }
        match s.key.as_str() {
            "a" => Some(TextEdit::SelectAll),
            "c" => Some(TextEdit::Copy),
            "x" => Some(TextEdit::Cut),
            _ => None,
        }
    }

    /// By the menu item's command.
    pub fn from_command(id: &str) -> Option<TextEdit> {
        match id {
            "fini.select_all" => Some(TextEdit::SelectAll),
            "fini.copy_thread" => Some(TextEdit::Copy),
            "text.cut" => Some(TextEdit::Cut),
            _ => None,
        }
    }
}

/// The entity at the start of `s` (which starts with `&`): its character and length.
pub fn entity(s: &str) -> Option<(char, usize)> {
    let end = s.find(';')?;
    if end > 10 {
        return None;
    }
    let name = &s[1..end];
    let c = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" | "#39" => '\'',
        "nbsp" => ' ',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "ndash" => '–',
        n if n.starts_with("#x") => char::from_u32(u32::from_str_radix(&n[2..], 16).ok()?)?,
        n if n.starts_with('#') => char::from_u32(n[1..].parse().ok()?)?,
        _ => return None,
    };
    Some((c, end + 1))
}

/// Decode the common HTML entities. Gmail sends a message's snippet
/// HTML-escaped (`Haven&#39;t`); Fini shows it as text (D162). Unknown
/// entities and a bare `&` are left as they are.
pub fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap();
        if c == '&' {
            if let Some((d, n)) = entity(&s[i..]) {
                out.push(d);
                i += n;
                continue;
            }
        }
        out.push(c);
        i += c.len_utf8();
    }
    out
}
