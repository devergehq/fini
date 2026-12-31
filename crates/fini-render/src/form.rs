//! What some mail HTML says and how it is formatted, in a form two texts can
//! be compared in (REQ-CMP-47): whether a draft written elsewhere survives
//! being kept as Markdown. Anything not known here stays in the form as it
//! is, so a doubt shows as a difference and never as a match.

use crate::nesting::parse as dom;
use markup5ever_rcdom::{Handle, NodeData};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Style {
    strong: bool,
    em: bool,
    del: bool,
    code: bool,
    link: Option<String>,
    /// What Markdown has no word for: colours, fonts, underline, alignment.
    other: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Text(String, Style),
    /// A new line, and a new paragraph.
    Break,
    Gap,
    Open(String),
    Close(String),
    Img { src: String, alt: String, size: String },
    Pre(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form {
    toks: Vec<Tok>,
}

/// Lists deeper than this are written as if they were this deep.
const DEEPEST: usize = 12;

enum Step {
    Enter(Handle, Style),
    Fresh,
    Gap,
    Close(String),
}

#[derive(Default)]
struct Build {
    toks: Vec<Tok>,
    /// Lines ended since the last content: 1 is a new line, 2 a paragraph.
    lines: usize,
    space: bool,
    /// Nothing on this line yet.
    empty: bool,
}

impl Build {
    fn fresh(&mut self) {
        if !self.empty {
            self.lines = self.lines.max(1);
            self.empty = true;
        }
    }
    fn gap(&mut self) {
        self.fresh();
        self.lines = 2;
    }
    fn newline(&mut self) {
        self.lines = if self.empty { self.lines + 1 } else { 1 };
        self.empty = true;
    }
    /// Before content on a line: the line ends that led to it.
    fn begin(&mut self) {
        if self.empty {
            let inside = !matches!(self.toks.last(), None | Some(Tok::Open(_) | Tok::Close(_) | Tok::Pre(_)));
            if inside && self.lines > 0 {
                self.toks.push(if self.lines > 1 { Tok::Gap } else { Tok::Break });
            }
            self.space = false;
        }
        (self.lines, self.empty) = (0, false);
    }
    fn structure(&mut self, t: Tok) {
        self.toks.push(t);
        (self.lines, self.empty, self.space) = (0, true, false);
    }
    fn text(&mut self, s: &str, style: &Style) {
        let white = |c: char| c.is_whitespace();
        if s.is_empty() {
            return;
        }
        let words = s.split(white).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        self.space |= s.starts_with(white);
        if words.is_empty() {
            return;
        }
        self.begin();
        let space = std::mem::replace(&mut self.space, s.ends_with(white));
        let plain = Style::default();
        // A space between two styles belongs to neither, wherever it was.
        match self.toks.last_mut() {
            Some(Tok::Text(t, st)) if st == style => {
                if space {
                    t.push(' ');
                }
                t.push_str(&words);
            }
            Some(Tok::Text(t, st)) if space && *st == plain => {
                t.push(' ');
                self.toks.push(Tok::Text(words, style.clone()));
            }
            Some(Tok::Text(..) | Tok::Img { .. }) if space && *style == plain => self.toks.push(Tok::Text(format!(" {words}"), plain)),
            Some(Tok::Text(..) | Tok::Img { .. }) if space => {
                self.toks.push(Tok::Text(" ".into(), plain));
                self.toks.push(Tok::Text(words, style.clone()));
            }
            _ => self.toks.push(Tok::Text(words, style.clone())),
        }
    }
}

fn attr(h: &Handle, name: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &h.data else { return None };
    attrs.borrow().iter().find(|a| &*a.name.local == name).map(|a| a.value.to_string())
}

fn has_class(h: &Handle, want: &str) -> bool {
    attr(h, "class").is_some_and(|c| c.split_whitespace().any(|x| x == want))
}

fn all_text(h: &Handle) -> String {
    let mut out = String::new();
    let mut todo = vec![h.clone()];
    while let Some(n) = todo.pop() {
        if let NodeData::Text { contents } = &n.data {
            out.push_str(&contents.borrow());
        }
        todo.extend(n.children.borrow().iter().rev().cloned());
    }
    out
}

fn restyle(h: &Handle, tag: &str, st: &mut Style) {
    match tag {
        "b" | "strong" => st.strong = true,
        "i" | "em" => st.em = true,
        "s" | "strike" | "del" => st.del = true,
        "code" => st.code = true,
        "a" => st.link = attr(h, "href").or(st.link.take()),
        "u" | "ins" | "sub" | "sup" | "big" | "small" | "center" | "mark" | "tt" => {
            st.other.insert(tag.into());
        }
        _ => {}
    }
    for name in ["align", "bgcolor", "color", "face", "size"] {
        if let Some(v) = attr(h, name) {
            st.other.insert(format!("{name}={v}"));
        }
    }
    if attr(h, "dir").is_some_and(|d| d.eq_ignore_ascii_case("rtl")) {
        st.other.insert("rtl".into());
    }
    for d in attr(h, "style").unwrap_or_default().split(';') {
        let Some((k, v)) = d.split_once(':') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase());
        match (k.as_str(), v.as_str()) {
            ("font-weight", "bold" | "700") => st.strong = true,
            ("font-style", "italic") => st.em = true,
            _ => {
                st.other.insert(format!("{k}:{v}"));
            }
        }
    }
}

impl Form {
    /// Read some HTML. `without_signature`: leave out Gmail's signature block
    /// and the `-- ` line before it.
    pub fn read(html: &str, without_signature: bool) -> Form {
        fini_mime::fault::at("form", html.as_bytes());
        let dom = dom(html);
        let mut b = Build { empty: true, ..Default::default() };
        // The steps still to do, the next one last.
        let mut todo = vec![Step::Enter(dom.document.clone(), Style::default())];
        while let Some(step) = todo.pop() {
            let (h, mut st) = match step {
                Step::Enter(h, st) => (h, st),
                Step::Fresh => {
                    b.fresh();
                    continue;
                }
                Step::Gap => {
                    b.gap();
                    continue;
                }
                Step::Close(t) => {
                    b.structure(Tok::Close(t));
                    continue;
                }
            };
            let tag = match &h.data {
                NodeData::Text { contents } => {
                    b.text(&contents.borrow(), &st);
                    continue;
                }
                NodeData::Element { name, .. } => name.local.to_string(),
                NodeData::Document => String::new(),
                _ => continue,
            };
            if without_signature && (has_class(&h, "gmail_signature") || has_class(&h, "gmail_signature_prefix")) {
                if matches!(b.toks.last(), Some(Tok::Text(t, _)) if t == "--") {
                    b.toks.pop();
                }
                continue;
            }
            restyle(&h, &tag, &mut st);
            match tag.as_str() {
                "script" | "title" | "meta" | "link" | "wbr" => continue,
                "style" => {
                    b.toks.push(Tok::Open(tag));
                    continue;
                }
                "br" => {
                    b.newline();
                    continue;
                }
                "img" => {
                    b.begin();
                    let size = ["width", "height"].iter().filter_map(|n| attr(&h, n).map(|v| format!("{n}={v} "))).chain(st.other.iter().cloned()).collect();
                    if std::mem::take(&mut b.space) {
                        b.toks.push(Tok::Text(" ".into(), Style::default()));
                    }
                    b.toks.push(Tok::Img { src: attr(&h, "src").unwrap_or_default(), alt: attr(&h, "alt").unwrap_or_default(), size });
                    continue;
                }
                "pre" => {
                    b.structure(Tok::Pre(all_text(&h).trim_end().to_string()));
                    continue;
                }
                "" | "html" | "head" | "body" | "span" | "font" | "a" | "b" | "strong" | "i" | "em" | "s" | "strike" | "del" | "code" | "u" | "ins" | "sub" | "sup" | "big" | "small" | "mark" | "tt" => {}
                "div" | "section" | "article" | "header" | "footer" | "main" | "center" => {
                    b.fresh();
                    todo.push(Step::Fresh);
                }
                "p" => {
                    b.gap();
                    todo.push(Step::Gap);
                }
                _ => {
                    let open = match attr(&h, "start") {
                        Some(n) if tag == "ol" && n != "1" => format!("ol {n}"),
                        _ => tag.clone(),
                    };
                    b.structure(Tok::Open(open));
                    todo.push(Step::Close(tag));
                }
            }
            todo.extend(h.children.borrow().iter().rev().map(|c| Step::Enter(c.clone(), st.clone())));
        }
        Form { toks: b.toks }
    }

    /// All text of some HTML, without white space.
    pub fn words(html: &str) -> String {
        all_text(&dom(html).document).split_whitespace().collect()
    }

    /// The same for the first signature block Gmail or Fini marked.
    pub fn signature(html: &str) -> Option<String> {
        let dom = dom(html);
        let mut todo = vec![dom.document.clone()];
        while let Some(h) = todo.pop() {
            if has_class(&h, "gmail_signature") {
                return Some(all_text(&h).split_whitespace().collect());
            }
            todo.extend(h.children.borrow().iter().rev().cloned());
        }
        None
    }

    /// The addresses of its pictures.
    pub fn pictures(&self) -> Vec<String> {
        self.toks.iter().filter_map(|t| if let Tok::Img { src, .. } = t { Some(src.clone()) } else { None }).collect()
    }

    /// The form as Markdown: all its text, and the formatting Markdown has.
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        // The lists open here: the next number, or `None` for bullets.
        let mut lists: Vec<Option<u64>> = vec![];
        let line = |out: &mut String, n: usize| {
            let kept = out.trim_end_matches([' ', '\n']).len();
            out.truncate(kept);
            if kept > 0 {
                out.push_str(&"\n".repeat(n));
            }
        };
        for t in &self.toks {
            let pad = "    ".repeat(lists.len().min(DEEPEST));
            match t {
                Tok::Text(s, st) => {
                    let lead = &s[..s.len() - s.trim_start().len()];
                    let mut w = s.trim().to_string();
                    if !w.is_empty() {
                        if st.code {
                            w = format!("`{w}`");
                        }
                        for (on, mark) in [(st.strong, "**"), (st.em, "*"), (st.del, "~~")] {
                            if on {
                                w = format!("{mark}{w}{mark}");
                            }
                        }
                        if let Some(u) = st.link.as_ref().filter(|u| **u != w) {
                            w = format!("[{w}]({u})");
                        }
                    }
                    let tail = if s.trim().is_empty() { "" } else { &s[s.trim_end().len()..] };
                    out.push_str(&format!("{lead}{w}{tail}"));
                }
                Tok::Break => out.push_str(&format!("  \n{pad}")),
                Tok::Gap => out.push_str(&format!("\n\n{pad}")),
                Tok::Img { src, alt, .. } => out.push_str(&format!("![{alt}]({src})")),
                Tok::Pre(s) => {
                    line(&mut out, 2);
                    out.push_str(&format!("```\n{s}\n```\n\n"));
                }
                Tok::Open(t) if t == "ul" || t.starts_with("ol") => {
                    line(&mut out, if lists.is_empty() { 2 } else { 1 });
                    lists.push(t.strip_prefix("ol").map(|n| n.trim().parse().unwrap_or(1)));
                }
                Tok::Close(t) if t == "ul" || t == "ol" => {
                    lists.pop();
                    line(&mut out, if lists.is_empty() { 2 } else { 1 });
                }
                Tok::Open(t) if t == "li" => {
                    let n = if out.ends_with("\n\n") { 2 } else { 1 };
                    line(&mut out, n);
                    out.push_str(&"    ".repeat(lists.len().saturating_sub(1).min(DEEPEST)));
                    match lists.last_mut() {
                        Some(Some(n)) => {
                            out.push_str(&format!("{n}. "));
                            *n += 1;
                        }
                        _ => out.push_str("- "),
                    }
                }
                Tok::Open(t) if t == "hr" => {
                    line(&mut out, 2);
                    out.push_str("---\n\n");
                }
                Tok::Open(t) if t == "style" => {}
                Tok::Open(t) => match t.strip_prefix('h').and_then(|n| n.parse::<usize>().ok()) {
                    Some(n) => {
                        line(&mut out, 2);
                        out.push_str(&format!("{} ", "#".repeat(n)));
                    }
                    None if t == "td" || t == "th" => {
                        if !out.ends_with('\n') && !out.is_empty() {
                            out.push(' ');
                        }
                    }
                    None => line(&mut out, if t == "tr" { 1 } else { 2 }),
                },
                Tok::Close(t) if t == "td" || t == "th" || t == "hr" => {}
                Tok::Close(t) => line(&mut out, if t == "tr" || t == "li" { 1 } else { 2 }),
            }
        }
        out.trim_end().to_string()
    }
}

/// Where the quoted mail begins: the first block Gmail marks as a quote.
/// What comes before is the person's text; the rest is kept as it is.
pub fn quote_start(html: &str) -> Option<usize> {
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    while let Some(p) = lower[from..].find('<') {
        let s = from + p;
        let end = lower[s..].find('>').map_or(lower.len(), |e| s + e);
        let tag = &lower[s..end];
        if tag.starts_with("<!--") {
            from = lower[s..].find("-->").map_or(lower.len(), |e| s + e + 3);
            continue;
        }
        if (tag.starts_with("<div") || tag.starts_with("<blockquote")) && tag.contains("gmail_quote") {
            return Some(s);
        }
        from = end;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(html: &str) -> String {
        Form::read(html, false).markdown()
    }

    #[test]
    fn the_same_text_written_two_ways_is_the_same() {
        for (a, b) in [
            ("<div>a</div><div>b</div>", "<p>a<br>\nb</p>"),
            ("<div>a</div><div><br></div><div>b</div>", "<p>a</p><p>b</p>"),
            ("a<b> b</b> c", "a <strong>b</strong> c"),
            ("<div>x&nbsp;y</div><br>", "x y"),
            ("<span style=\"font-weight:bold\">a</span>", "<b>a</b>"),
            ("<ul><li>a</li></ul>", "<div><ul>\n<li><p>a</p></li>\n</ul></div>"),
        ] {
            assert_eq!(Form::read(a, false), Form::read(b, false), "{a}");
        }
    }

    #[test]
    fn what_markdown_has_no_word_for_differs() {
        for html in ["<font color=\"red\">a</font>", "<u>a</u>", "<span style=\"font-size:large\">a</span>", "<div align=\"center\">a</div>", "<div dir=\"rtl\">a</div>", "<table><tr><td>a</td></tr></table>", "<div>a<style>div{color:red}</style></div>"] {
            assert_ne!(Form::read(html, false), Form::read("<p>a</p>", false), "{html}");
        }
    }

    #[test]
    fn markdown_keeps_all_text() {
        assert_eq!(md("<div>Hi <b>Kate</b>,</div><div><br></div><div>one<br>two</div>"), "Hi **Kate**,\n\none  \ntwo");
        assert_eq!(md("<ol><li>a</li><li>b</li></ol>c"), "1. a\n2. b\n\nc");
        assert_eq!(md("<a href=\"https://x.example\">site</a>"), "[site](https://x.example)");
        assert_eq!(md("<table><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></table>"), "a b\nc");
    }

    #[test]
    fn a_signature_block_can_be_left_out() {
        let h = "<div>Hi</div><span class=\"gmail_signature_prefix\">-- </span><br><div class=\"gmail_signature\">Pat</div>";
        assert_eq!(Form::read(h, true), Form::read("Hi", false));
        assert_eq!(Form::signature(h).as_deref(), Some("Pat"));
    }

    #[test]
    fn deep_mail_is_read_in_a_short_time() {
        for tag in ["div", "ul><li", "blockquote", "b", "span style=\"color:red\""] {
            let html = format!("{}deep", format!("<{tag}>").repeat(20_000));
            let t = std::time::Instant::now();
            let f = Form::read(&html, true);
            assert!(f.markdown().contains("deep"), "{tag}");
            assert!(t.elapsed().as_secs() < 10, "{tag}: {:?}", t.elapsed());
        }
    }

    #[test]
    fn quote_start_finds_the_marked_block() {
        let h = "<div>gmail_quote <!-- <div class=gmail_quote> --></div><div class=\"gmail_quote gmail_quote_container\">q</div>";
        assert_eq!(quote_start(h), h.find("<div class=\"gmail_quote gmail"));
        assert_eq!(quote_start("<div>a</div>"), None);
    }
}
