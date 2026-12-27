//! Quoting (05 D7): the original's HTML byte for byte inside a Gmail-compatible
//! `gmail_quote` block, the plain-text `> ` form, the `cid:` parts the quote
//! references, and the forward header block (REQ-CMP-08/20/21/43/44).

use super::original::Original;
use fini_mime::message::InlinePart;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Quote {
    /// The quoted HTML exactly as the original had it (or escaped text).
    pub inner_html: String,
    /// "On {date}, {name} <{addr}> wrote:" or the forward header block.
    pub attribution: String,
    pub text: String,
    pub forward: bool,
    /// The original had no HTML part.
    pub from_plain: bool,
    /// Inline parts the quoted HTML references (REQ-CMP-43).
    #[serde(with = "super::kept::parts")]
    pub cids: Vec<InlinePart>,
    /// Sender, for the remote-content policy (REQ-CMP-45).
    pub sender: String,
    pub expanded: bool,
    /// The quote of a draft opened again (REQ-CMP-47): written back as it was.
    pub kept: Option<Kept>,
}

/// A draft's quoted mail, as its HTML and its text part had it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Kept {
    pub html: String,
    pub plain: String,
}

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Every `cid:` reference in some HTML, without the scheme.
pub fn cid_refs(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut out: Vec<String> = vec![];
    let mut from = 0;
    while let Some(p) = lower[from..].find("cid:") {
        let s = from + p + 4;
        let end = html[s..].find(|c: char| c == '"' || c == '\'' || c == ')' || c == '>' || c.is_whitespace()).map(|e| s + e).unwrap_or(html.len());
        let id = html[s..end].trim_start_matches('<').trim_end_matches('>').to_string();
        if !id.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&id)) {
            out.push(id);
        }
        from = end;
    }
    out
}

fn who(o: &Original) -> String {
    match &o.from.name {
        Some(n) if !n.is_empty() => format!("{n} <{}>", o.from.email),
        _ => format!("<{}>", o.from.email),
    }
}

fn header_block(o: &Original) -> Vec<(String, String)> {
    vec![
        ("From".into(), who(o)),
        ("Date".into(), o.date.clone()),
        ("Subject".into(), o.subject.clone()),
        ("To".into(), super::addr::join(&o.to)),
    ]
}

/// A reply's quote; `selection` limits it to text selected in the reader (REQ-CMP-21).
pub fn reply(o: &Original, selection: Option<&str>) -> Quote {
    let attribution = format!("On {}, {} wrote:", o.date, who(o));
    let (inner_html, text, from_plain) = match (selection.filter(|s| !s.trim().is_empty()), &o.html) {
        (Some(sel), _) => (escape(sel), sel.to_string(), true),
        (None, Some(h)) => (h.clone(), o.plain(), false),
        (None, None) => (escape(&o.plain()), o.plain(), true),
    };
    let cids = cid_refs(&inner_html).iter().filter_map(|c| o.inline.iter().find(|p| p.content_id.eq_ignore_ascii_case(c)).cloned()).collect();
    Quote { inner_html, attribution, text, forward: false, from_plain, cids, sender: o.from.email.clone(), expanded: false, kept: None }
}

/// A forward's quoted original with its header block (REQ-CMP-08).
pub fn forward(o: &Original, selection: Option<&str>) -> Quote {
    let mut q = reply(o, selection);
    q.forward = true;
    q.attribution = "---------- Forwarded message ---------".into();
    q
}

impl Quote {
    pub fn headers(&self, o: &Original) -> Vec<(String, String)> {
        header_block(o)
    }

    /// The quote as it goes into the HTML part.
    pub fn html(&self, fwd_headers: &[(String, String)]) -> String {
        if let Some(k) = &self.kept {
            return k.html.clone();
        }
        let body = if self.from_plain {
            format!("<blockquote class=\"gmail_quote\" style=\"white-space:pre-wrap\">{}</blockquote>", self.inner_html)
        } else if self.forward {
            self.inner_html.clone()
        } else {
            format!(
                "<blockquote class=\"gmail_quote\" style=\"margin:0px 0px 0px 0.8ex;border-left:1px solid silver;padding-left:1ex\">{}</blockquote>",
                self.inner_html
            )
        };
        if self.forward {
            let hdr: String = fwd_headers.iter().map(|(k, v)| format!("{k}: {}<br>", escape(v))).collect();
            format!("<div class=\"gmail_quote\"><div dir=\"ltr\" class=\"gmail_attr\">{}<br>{hdr}</div><br><br>{body}</div>", self.attribution)
        } else {
            format!("<div class=\"gmail_quote\"><div dir=\"ltr\" class=\"gmail_attr\">{}<br></div>{body}</div>", escape(&self.attribution))
        }
    }

    /// The quote as it goes into the `text/plain` part.
    pub fn plain(&self, fwd_headers: &[(String, String)]) -> String {
        if let Some(k) = &self.kept {
            return k.plain.clone();
        }
        if self.forward {
            let hdr: String = fwd_headers.iter().map(|(k, v)| format!("{k}: {v}\n")).collect();
            format!("{}\n{hdr}\n{}", self.attribution, self.text.trim_end())
        } else {
            let lines: Vec<String> = self.text.trim_end().lines().map(|l| if l.is_empty() { ">".to_string() } else { format!("> {l}") }).collect();
            format!("{}\n{}", self.attribution, lines.join("\n"))
        }
    }
}
