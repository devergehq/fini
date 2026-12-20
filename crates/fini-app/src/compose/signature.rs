//! Signatures (05 D3, D175): Fini's HTML signature per alias, sanitised on
//! the reader's allow-list; its plain-text form for the `text/plain` part
//! (REQ-CMP-41/42); and the one-time move of Markdown signatures (0.1.17's
//! Fini signatures, and D174's) to HTML.

use crate::state::text::{decode_entities, entity};

/// A signature as Fini stores, previews and sends it (D175): the reader's
/// allow-list, with its images keeping their address.
pub fn sanitize(html: &str) -> String {
    fini_render::sanitize::sanitize_signature(html)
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

// A table cell starts a line too: a logo beside the name is a two-cell row.
const BLOCKS: &[&str] = &["div", "p", "br", "tr", "td", "th", "li", "h1", "h2", "h3", "h4", "h5", "h6", "table", "blockquote", "ul", "ol", "hr"];

/// HTML to readable text (05 D3 "Plain part"): block elements and `<br>`
/// become line breaks, links become `text <url>`, images their `alt` text,
/// and no tag survives.
pub fn html_to_text(html: &str) -> String {
    convert(html)
}

fn convert(html: &str) -> String {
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
                if name == "a" && !closing {
                    link = attr(tag, "href").map(|h| (h, out.len()));
                } else if name == "a" && closing {
                    if let Some((href, start)) = link.take() {
                        let text = out[start..].trim().to_string();
                        let href_shown = href.trim_start_matches("mailto:");
                        if !href.is_empty() && text != href && text != href_shown {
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
                    out.push(d);
                    i += n;
                    continue;
                }
            }
            if c == '\n' || c == '\r' || c == '\t' {
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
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

/// A Markdown signature (0.1.17's Fini signature, D174's stored form) as
/// HTML, once, when its row moves to D175's HTML: through the composer's
/// Markdown (05 D2), one `<div>` per paragraph, each line kept.
pub fn markdown_html(md: &str) -> String {
    use pulldown_cmark::{html, Options, Parser};
    let mut out = String::new();
    html::push_html(&mut out, Parser::new_ext(&super::markdown::autolink(&hard_breaks(md)), Options::ENABLE_STRIKETHROUGH));
    out.trim_end().replace("<p>", "<div>").replace("</p>", "</div>")
}
