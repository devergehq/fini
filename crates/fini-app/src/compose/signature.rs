//! Signatures (05 D3, D174): Fini's Markdown signature per alias, rendered
//! to HTML and sanitised like the reader; its plain-text form for the
//! `text/plain` part (REQ-CMP-41/42); a Gmail signature converted to that
//! Markdown when it seeds Fini's copy; and the styled runs Settings previews.

use crate::state::text::{decode_entities, entity};

/// The signature as it goes into the HTML part: through the reader's sanitiser.
pub fn sanitize(html: &str) -> String {
    fini_render::sanitize::sanitize(html).html
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(p) = lower[from..].find(name) {
        let at = from + p;
        let before = lower[..at].chars().last().unwrap_or(' ');
        let rest = lower[at + name.len()..].trim_start();
        if before.is_whitespace() && rest.starts_with('=') {
            let off = tag.len() - rest.len() + 1;
            let v = tag[off..].trim_start();
            let (q, body) = match v.chars().next() {
                Some(q @ ('"' | '\'')) => (Some(q), &v[1..]),
                _ => (None, v),
            };
            let end = match q {
                Some(q) => body.find(q).unwrap_or(body.len()),
                None => body.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(body.len()),
            };
            return Some(decode_entities(&body[..end]));
        }
        from = at + name.len();
    }
    None
}

const BLOCKS: &[&str] = &["div", "p", "br", "tr", "li", "h1", "h2", "h3", "h4", "h5", "h6", "table", "blockquote", "ul", "ol", "hr"];

/// HTML to readable text (05 D3 "Plain part"): block elements and `<br>`
/// become line breaks, links become `text <url>`, images their `alt` text,
/// and no tag survives.
pub fn html_to_text(html: &str) -> String {
    convert(html, false)
}

/// A Gmail (HTML) signature as Fini's Markdown (D174): text, line breaks,
/// bold, italic and links survive; every other tag is dropped.
pub fn html_to_markdown(html: &str) -> String {
    convert(html, true)
}

fn md_escape(c: char, out: &mut String) {
    if matches!(c, '*' | '_' | '[' | ']' | '\\' | '`') {
        out.push('\\');
    }
    out.push(c);
}

fn convert(html: &str, md: bool) -> String {
    let mut out = String::new();
    let mut link: Option<(String, usize)> = None;
    let mut skip = 0usize; // inside <style>/<script>
    let mut i = 0;
    while i < html.len() {
        let rest = &html[i..];
        if rest.starts_with('<') {
            let end = rest.find('>').map(|e| e + 1).unwrap_or(rest.len());
            let tag = &rest[1..end.saturating_sub(1)];
            let closing = tag.starts_with('/');
            let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
            if name == "style" || name == "script" || name == "head" {
                if closing {
                    skip = skip.saturating_sub(1);
                } else if !tag.ends_with('/') {
                    skip += 1;
                }
            } else if skip == 0 {
                if BLOCKS.contains(&name.as_str()) && !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                if name == "br" && out.ends_with('\n') && closing {
                    // </br>: nothing
                }
                if md && matches!(name.as_str(), "b" | "strong") {
                    out.push_str("**");
                } else if md && matches!(name.as_str(), "i" | "em") {
                    out.push('*');
                } else if name == "a" && !closing {
                    link = attr(tag, "href").map(|h| (h, out.len()));
                } else if name == "a" && closing {
                    if let Some((href, start)) = link.take() {
                        let text = out[start..].trim().to_string();
                        let href_shown = href.trim_start_matches("mailto:");
                        if md {
                            if !href.is_empty() && text != href && text != href_shown {
                                out.truncate(start);
                                out.push_str(&format!("[{text}]({href})"));
                            }
                        } else if !href.is_empty() && text != href && text != href_shown {
                            out.push_str(&format!(" <{href_shown}>"));
                        }
                    }
                } else if name == "img" {
                    if let Some(alt) = attr(tag, "alt") {
                        out.push_str(&alt);
                    }
                }
            }
            i += end;
            continue;
        }
        let c = rest.chars().next().unwrap();
        if skip == 0 {
            if c == '&' {
                if let Some((d, n)) = entity(rest) {
                    if md {
                        md_escape(d, &mut out);
                    } else {
                        out.push(d);
                    }
                    i += n;
                    continue;
                }
            }
            if c == '\n' || c == '\r' || c == '\t' {
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
            } else if md {
                md_escape(c, &mut out);
            } else {
                out.push(c);
            }
        }
        i += c.len_utf8();
    }
    // Tidy: trim each line, collapse runs of blank lines.
    let mut lines: Vec<String> = vec![];
    for l in out.lines() {
        let l = l.trim().to_string();
        if l.is_empty() && lines.last().is_none_or(|p: &String| p.is_empty()) {
            continue;
        }
        lines.push(l);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// Whether an alias signature is empty (nothing is inserted, REQ-CMP-42).
pub fn is_empty(html: Option<&str>) -> bool {
    html.is_none_or(|h| html_to_text(h).trim().is_empty() && !h.contains("<img"))
}

/// Each line break of a signature is a line break when sent (a signature is
/// lines, not paragraphs): Markdown's hard break on every non-blank line.
fn hard_breaks(md: &str) -> String {
    let lines: Vec<&str> = md.trim_end().lines().collect();
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        out.push_str(l.trim_end());
        let next_blank = lines.get(i + 1).is_none_or(|n| n.trim().is_empty());
        if i + 1 < lines.len() {
            out.push_str(if l.trim().is_empty() || next_blank { "\n" } else { "\\\n" });
        }
    }
    out
}

/// Fini's Markdown signature as the HTML part carries it (D174), through
/// the composer's Markdown (05 D2), one `<div>` per paragraph.
pub fn markdown_html(md: &str) -> String {
    use pulldown_cmark::{html, Options, Parser};
    let mut out = String::new();
    html::push_html(&mut out, Parser::new_ext(&super::markdown::autolink(&hard_breaks(md)), Options::ENABLE_STRIKETHROUGH));
    out.trim_end().replace("<p>", "<div>").replace("</p>", "</div>")
}

/// One styled piece of a previewed signature line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub link: Option<String>,
}

/// The signature as Settings previews it, as it will look when sent:
/// lines of bold, italic and link runs (D174).
pub fn runs(md: &str) -> Vec<Vec<Run>> {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd};
    let mut lines: Vec<Vec<Run>> = vec![vec![]];
    let (mut bold, mut italic, mut link) = (0usize, 0usize, None::<String>);
    let push = |lines: &mut Vec<Vec<Run>>, t: &str, bold: usize, italic: usize, link: &Option<String>| {
        let r = Run { text: t.to_string(), bold: bold > 0, italic: italic > 0, link: link.clone() };
        let line = lines.last_mut().unwrap();
        match line.last_mut() {
            Some(l) if l.bold == r.bold && l.italic == r.italic && l.link == r.link => l.text.push_str(t),
            _ => line.push(r),
        }
    };
    for ev in Parser::new(&super::markdown::autolink(&hard_breaks(md))) {
        match ev {
            Event::Start(Tag::Strong) => bold += 1,
            Event::End(TagEnd::Strong) => bold = bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic = italic.saturating_sub(1),
            Event::Start(Tag::Link { dest_url, .. }) => link = Some(dest_url.to_string()),
            Event::End(TagEnd::Link) => link = None,
            Event::Text(t) | Event::Code(t) => push(&mut lines, &t, bold, italic, &link),
            Event::SoftBreak => push(&mut lines, " ", bold, italic, &link),
            Event::HardBreak => lines.push(vec![]),
            Event::End(TagEnd::Paragraph) => lines.push(vec![]),
            _ => {}
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}
