//! The body is Markdown (05 D2, REQ-CMP-17/19): CommonMark plus GFM tables,
//! strikethrough and autolinks, converted to style-inlined HTML at send. A
//! line end in a paragraph is a line break (decisions.md D266).

use fini_render::form::Form;
use pulldown_cmark::{html, Event, Options, Parser};

/// Inline styles for the elements Markdown produces, so clients that drop
/// `<style>` still render the message sensibly.
const STYLES: &[(&str, &str)] = &[
    ("<p>", "<p style=\"margin:0 0 1em 0\">"),
    ("<blockquote>", "<blockquote style=\"margin:0 0 1em 0;padding-left:1ex;border-left:3px solid silver;color:dimgray\">"),
    ("<pre>", "<pre style=\"background:whitesmoke;padding:8px;border-radius:4px;overflow:auto\">"),
    ("<table>", "<table style=\"border-collapse:collapse\">"),
    ("<th>", "<th style=\"border:1px solid silver;padding:4px 8px;text-align:left\">"),
    ("<td>", "<td style=\"border:1px solid silver;padding:4px 8px\">"),
    ("<ul>", "<ul style=\"margin:0 0 1em 0\">"),
    ("<ol>", "<ol style=\"margin:0 0 1em 0\">"),
];

/// HTML without the styles [`to_html`] adds: they are no formatting of the
/// person's own.
pub fn unstyled(html: &str) -> String {
    STYLES.iter().fold(html.to_string(), |h, (plain, styled)| h.replace(styled, plain))
}

/// Bare `http(s)://` URLs become `<…>` autolinks (GFM's extended autolink),
/// except inside code spans and existing link syntax.
pub(crate) fn autolink(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut in_code = false;
    let mut i = 0;
    let b = md.as_bytes();
    while i < md.len() {
        let c = md[i..].chars().next().unwrap();
        if c == '`' {
            in_code = !in_code;
        }
        let rest = &md[i..];
        let prev = if i == 0 { b' ' } else { b[i - 1] };
        if !in_code && (rest.starts_with("http://") || rest.starts_with("https://")) && !matches!(prev, b'(' | b'<' | b'[' | b'"' | b'=') {
            let end = rest.find(|ch: char| ch.is_whitespace() || ch == '<' || ch == '>').unwrap_or(rest.len());
            let url = rest[..end].trim_end_matches(['.', ',', ')', ';', ':', '!', '?']);
            out.push('<');
            out.push_str(url);
            out.push('>');
            i += url.len();
            continue;
        }
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Markdown that shows `text` as it is: every sign that could mean something
/// becomes a character reference, which CommonMark never reads as structure.
pub fn as_written(text: &str) -> String {
    let kept = text.trim_end_matches('\n');
    let mut out = String::with_capacity(text.len() * 2);
    let mut line_start = true;
    for c in kept.chars() {
        match c {
            '\n' => out.push_str("\\\n"),
            c if c.is_ascii_punctuation() || c == '\t' || (c == ' ' && line_start) => out.push_str(&format!("&#{};", c as u32)),
            c => out.push(c),
        }
        line_start = c == '\n' || (line_start && c == ' ');
    }
    out.push_str(&text[kept.len()..]);
    out
}

/// What Markdown writes without attributes, and cannot load anything.
const PLAIN: &[&str] = &[
    "a", "blockquote", "br", "code", "del", "em", "h1", "h2", "h3", "h4", "h5", "h6", "hr", "li", "ol", "p", "pre", "strong", "table", "tbody", "td", "th", "thead", "tr", "ul",
];

/// Whether `md` could show a picture, or load anything else, that `html` does
/// not have. A tag is harmless when it is plain, has one of [`STYLES`] or is a
/// link with nothing but its address. A picture that `html` shows too, with
/// nothing but its address and text, is no new one. Any other tag must stand
/// in `html` word for word, with the text up to the next tag: mail apps read
/// far more than `<img src="https://…">` as something to load.
pub fn adds_picture(md: &str, html: &str) -> bool {
    let html = html.replace("\r\n", "\n");
    let shown = Form::read(&html, false).pictures();
    let there = |s: &str| picture(s).is_some_and(|p| shown.contains(&p));
    to_html(md).split('<').skip(1).any(|s| !harmless(s) && !there(s) && !html.contains(&format!("<{}", s.trim_end())))
}

/// The address of a picture as Markdown writes it, with no other attribute.
fn picture(s: &str) -> Option<String> {
    let (tag, _) = s.split_once('>')?;
    let (src, alt) = tag.strip_prefix("img src=\"")?.strip_suffix("\" /")?.split_once("\" alt=\"")?;
    if src.contains('"') || alt.contains('"') {
        return None;
    }
    Form::read(&format!("<{tag}>"), false).pictures().pop()
}

/// `s` is a tag without its `<`, and what follows it.
fn harmless(s: &str) -> bool {
    let Some((tag, _)) = s.split_once('>') else { return false };
    let tag = tag.strip_prefix('/').unwrap_or(tag).trim_end_matches(" /");
    PLAIN.contains(&tag)
        || STYLES.iter().any(|(_, styled)| styled[1..styled.len() - 1] == *tag)
        || tag.strip_prefix("a href=\"").and_then(|t| t.strip_suffix('"')).is_some_and(|address| !address.contains('"'))
}

/// Markdown to the HTML part's body.
pub fn to_html(md: &str) -> String {
    drawn(md, |e| if e == Event::SoftBreak { Event::HardBreak } else { e })
}

/// The same as Fini drew it before D266: a line end in a paragraph was only
/// white space. To recognise what was written then, never to write.
pub(super) fn to_html_before_d266(md: &str) -> String {
    drawn(md, |e| e)
}

fn drawn(md: &str, each: fn(Event) -> Event) -> String {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    let src = autolink(md);
    let mut out = String::new();
    html::push_html(&mut out, Parser::new_ext(&src, opts).map(each));
    for (from, to) in STYLES {
        out = out.replace(from, to);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrap {
    Bold,
    Italic,
    Link,
}

fn byte(s: &str, ch: usize) -> usize {
    s.char_indices().nth(ch).map(|(b, _)| b).unwrap_or(s.len())
}

/// Wrap the selection (char range) in Markdown syntax (REQ-CMP-19). Returns
/// the new text and the new cursor (after the wrapped text; for a link,
/// inside the empty URL parentheses).
pub fn wrap(text: &str, sel: std::ops::Range<usize>, how: Wrap) -> (String, usize) {
    let (a, b) = (byte(text, sel.start), byte(text, sel.end));
    let inner = &text[a..b];
    let (pre, post) = match how {
        Wrap::Bold => ("**", "**".to_string()),
        Wrap::Italic => ("*", "*".to_string()),
        Wrap::Link => ("[", "]()".to_string()),
    };
    let out = format!("{}{pre}{inner}{post}{}", &text[..a], &text[b..]);
    let n = inner.chars().count();
    let cursor = match how {
        Wrap::Link => sel.start + 1 + n + 2,
        _ => sel.start + pre.len() + n + post.len(),
    };
    (out, cursor)
}
