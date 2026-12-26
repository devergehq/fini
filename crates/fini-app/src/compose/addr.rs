//! RFC 5322 address lists as people paste them (REQ-CMP-26), and the small
//! helpers compose needs to compare addresses.

use fini_core::mail::Address;

/// One recipient token: valid, or the text that failed to parse (shown red).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Valid(Address),
    Invalid(String),
}

impl Token {
    pub fn is_valid(&self) -> bool {
        matches!(self, Token::Valid(_))
    }
    pub fn text(&self) -> String {
        match self {
            Token::Valid(a) => display(a),
            Token::Invalid(s) => s.clone(),
        }
    }
}

/// `Name <email>` or the bare address. A name holding a character that
/// means something in a list is quoted, so that [`parse_list`] reads the same
/// one address back: names come from received mail too.
pub fn display(a: &Address) -> String {
    match &a.name {
        Some(n) if n.contains(|c: char| matches!(c, ',' | ';' | '<' | '>' | '"' | '\\') || c.is_control()) => {
            let n: String = n.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
            format!("{} <{}>", quoted(&n), a.email)
        }
        Some(n) if !n.is_empty() => format!("{n} <{}>", a.email),
        _ => a.email.clone(),
    }
}

/// An RFC 5322 quoted string.
pub fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The name written as `s`: a quoted string without its quotes and
/// backslashes, anything else as it is.
fn unquoted(s: &str) -> String {
    if let Some(rest) = s.strip_prefix('"') {
        let (mut out, mut chars) = (String::new(), rest.chars());
        while let Some(c) = chars.next() {
            match c {
                '\\' => out.extend(chars.next()),
                '"' if chars.as_str().is_empty() => return out.trim().to_string(),
                '"' => break,
                _ => out.push(c),
            }
        }
    }
    s.trim_matches('"').trim().to_string()
}

/// Byte ranges of the separators in a list: each `,`, `;` and newline outside
/// quotes and angle brackets. In quotes, a backslash takes the next character
/// as it is.
fn separators(s: &str) -> Vec<std::ops::Range<usize>> {
    let (mut out, mut q, mut angle) = (vec![], false, false);
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' if q => {
                chars.next();
            }
            '"' => q = !q,
            '<' if !q => angle = true,
            '>' if !q => angle = false,
            ',' | ';' | '\n' | '\r' if !q && !angle => out.push(i..i + c.len_utf8()),
            _ => {}
        }
    }
    out
}

fn split(s: &str) -> Vec<String> {
    let (mut out, mut at) = (vec![], 0);
    for r in separators(s) {
        out.push(&s[at..r.start]);
        at = r.end;
    }
    out.push(&s[at..]);
    out.into_iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect()
}

/// A plausible addr-spec: one `@`, a non-empty local part, a dotted domain, no spaces.
pub fn valid_email(e: &str) -> bool {
    let Some((local, domain)) = e.split_once('@') else { return false };
    !local.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !e.chars().any(|c| c.is_whitespace() || c == '<' || c == '>' || c == '"' || c == ',')
}

fn parse_one(t: &str) -> Token {
    let t = t.trim();
    if let (Some(a), Some(b)) = (t.rfind('<'), t.rfind('>')) {
        if a < b {
            let email = t[a + 1..b].trim().to_string();
            let name = unquoted(t[..a].trim());
            if valid_email(&email) {
                return Token::Valid(Address { name: (!name.is_empty()).then_some(name), email });
            }
            return Token::Invalid(t.to_string());
        }
    }
    if valid_email(t) {
        Token::Valid(Address { name: None, email: t.to_string() })
    } else {
        Token::Invalid(t.to_string())
    }
}

/// A recipient field as it is edited: the committed list (tokens) and the
/// text still being typed after it, which is never judged until committed.
pub fn split_pending(s: &str) -> (&str, &str) {
    s.split_at(separators(s).last().map_or(0, |r| r.end))
}

/// Commit what is being typed (comma, Enter, Tab or leaving the field): the
/// field then ends in a separator, so every address in it is a token.
pub fn commit(s: &str) -> String {
    let (_, pending) = split_pending(s);
    if pending.trim().is_empty() {
        return s.to_string();
    }
    format!("{}, ", s.trim_end())
}

/// Backspace with nothing typed: the field without its last token, or None
/// when there is typed text (Backspace edits it) or no token to remove.
pub fn drop_last_token(s: &str) -> Option<String> {
    let (committed, pending) = split_pending(s);
    if !pending.trim().is_empty() {
        return None;
    }
    let mut tokens = split(committed);
    tokens.pop()?;
    Some(if tokens.is_empty() { String::new() } else { format!("{}, ", tokens.join(", ")) })
}

/// Parse a pasted or typed recipient list into tokens.
pub fn parse_list(s: &str) -> Vec<Token> {
    split(s).iter().map(|t| parse_one(t)).collect()
}

/// The valid addresses of a field.
pub fn addresses(s: &str) -> Vec<Address> {
    parse_list(s)
        .into_iter()
        .filter_map(|t| match t {
            Token::Valid(a) => Some(a),
            Token::Invalid(_) => None,
        })
        .collect()
}

/// Back to field text, one token per comma.
pub fn join(addrs: &[Address]) -> String {
    addrs.iter().map(display).collect::<Vec<_>>().join(", ")
}

pub fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Remove duplicates (case-insensitive), keeping the first.
pub fn dedupe(v: Vec<Address>) -> Vec<Address> {
    let mut out: Vec<Address> = vec![];
    for a in v {
        if !out.iter().any(|b| same(&a.email, &b.email)) {
            out.push(a);
        }
    }
    out
}
