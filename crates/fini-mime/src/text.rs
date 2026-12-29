//! Plain text: HTML→text, RFC 3676 `format=flowed`, quote blocks and link detection (REQ-RDR-15, REQ-RDR-02).

use serde::{Deserialize, Serialize};

/// HTML → readable text (mail-parser's converter).
pub fn html_to_text(html: &str) -> String {
    mail_parser::html_to_text(html)
}

/// One logical paragraph of a plain-text body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paragraph {
    /// Quote depth (`>` count); 0 is the author's own text.
    pub quote_depth: usize,
    /// For flowed text, the joined paragraph that the view wraps at any width.
    /// For fixed text, one line.
    pub text: String,
    /// True when the text may be re-wrapped to the window width.
    pub reflowable: bool,
}

/// Decode a body into paragraphs. With `flowed`, soft line breaks (a line
/// ending in a space) are joined (RFC 3676 §4.2), space-stuffing is removed,
/// and `delsp=yes` drops the trailing space before joining.
pub fn paragraphs(text: &str, flowed: bool, delsp: bool) -> Vec<Paragraph> {
    crate::fault::at("text", text.as_bytes());
    let mut out: Vec<Paragraph> = Vec::new();
    let mut open: Option<Paragraph> = None;
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let depth = line.chars().take_while(|&c| c == '>').count();
        let mut content = &line[depth..];
        if flowed {
            content = content.strip_prefix(' ').unwrap_or(content);
        } else if depth > 0 {
            content = content.strip_prefix(' ').unwrap_or(content);
        }
        // The signature separator is never soft (RFC 3676 §4.3).
        let soft = flowed && content.ends_with(' ') && content != "-- ";
        if let Some(p) = open.as_mut() {
            if p.quote_depth == depth {
                p.text.push_str(content);
                if soft {
                    if delsp {
                        p.text.pop();
                    }
                } else {
                    out.push(open.take().unwrap());
                }
                continue;
            }
            out.push(open.take().unwrap());
        }
        let mut para = Paragraph {
            quote_depth: depth,
            text: content.to_string(),
            reflowable: flowed,
        };
        if soft {
            if delsp {
                para.text.pop();
            }
            open = Some(para);
        } else {
            out.push(para);
        }
    }
    if let Some(p) = open.take() {
        out.push(p);
    }
    // Drop the empty paragraph produced by a trailing newline.
    if out.last().is_some_and(|p| p.text.is_empty() && p.quote_depth == 0) {
        out.pop();
    }
    out
}

/// Wrap a paragraph at `width` columns (what the view does on resize).
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split(' ') {
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    lines.push(cur);
    lines
}

/// A run of text that is either plain or a link target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Span {
    Text(String),
    Link { text: String, url: String },
}

/// Split text into plain and linkified spans (URLs and e-mail addresses).
pub fn linkify(text: &str) -> Vec<Span> {
    let finder = linkify::LinkFinder::new();
    let mut spans = Vec::new();
    for s in finder.spans(text) {
        match s.kind() {
            Some(linkify::LinkKind::Url) => spans.push(Span::Link {
                text: s.as_str().into(),
                url: s.as_str().into(),
            }),
            Some(linkify::LinkKind::Email) => spans.push(Span::Link {
                text: s.as_str().into(),
                url: format!("mailto:{}", s.as_str()),
            }),
            _ => spans.push(Span::Text(s.as_str().into())),
        }
    }
    spans
}

/// A block of a plain-text message for display: the author's text, or a quote
/// that starts collapsed (REQ-RDR-02).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextBlock {
    Body(Vec<Paragraph>),
    /// Quoted history, with its attribution line ("On …, X wrote:") if one precedes it.
    Quote {
        attribution: Option<String>,
        paragraphs: Vec<Paragraph>,
    },
}

/// Group paragraphs into author text and quoted blocks.
pub fn blocks(paras: Vec<Paragraph>) -> Vec<TextBlock> {
    let mut out: Vec<TextBlock> = Vec::new();
    let mut body: Vec<Paragraph> = Vec::new();
    let mut quote: Vec<Paragraph> = Vec::new();
    let mut attribution = None;
    for p in paras {
        if p.quote_depth > 0 {
            if quote.is_empty() {
                // An attribution line directly above the quote moves into it.
                if body.last().is_some_and(|l| is_attribution(&l.text)) {
                    attribution = body.pop().map(|l| l.text);
                }
                if !body.is_empty() {
                    out.push(TextBlock::Body(std::mem::take(&mut body)));
                }
            }
            quote.push(p);
        } else {
            if !quote.is_empty() {
                out.push(TextBlock::Quote {
                    attribution: attribution.take(),
                    paragraphs: std::mem::take(&mut quote),
                });
            }
            body.push(p);
        }
    }
    if !quote.is_empty() {
        out.push(TextBlock::Quote {
            attribution: attribution.take(),
            paragraphs: quote,
        });
    }
    if !body.is_empty() {
        out.push(TextBlock::Body(body));
    }
    out
}

fn is_attribution(line: &str) -> bool {
    let l = line.trim();
    (l.starts_with("On ") && l.ends_with("wrote:")) || l.ends_with("wrote:")
}
