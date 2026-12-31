//! The header section as written: every field, top-down, with its exact value.
//!
//! mail-parser decodes bodies; this module keeps the raw header order and the
//! exact value bytes, which the trust-boundary rule (REQ-SEC-13, REQ-RDR-21)
//! and the copy buttons (REQ-RDR-23) depend on.

/// One header field, in message order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawHeader {
    /// Field name as written.
    pub name: String,
    /// Value exactly as written after the colon (folding kept, leading space and final CRLF removed).
    pub raw_value: String,
    /// Value unfolded: CRLF + WSP collapsed to the WSP, trimmed.
    pub value: String,
}

impl RawHeader {
    /// Case-insensitive name comparison.
    pub fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }
}

/// Split the header section of `raw` into fields, top-down.
pub fn parse_header_section(raw: &[u8]) -> Vec<RawHeader> {
    let text = String::from_utf8_lossy(raw);
    let mut out: Vec<RawHeader> = Vec::new();
    let mut current: Option<(String, String)> = None;
    for line in split_lines(&text) {
        if line.is_empty() {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some((_, v)) = current.as_mut() {
                v.push_str("\r\n");
                v.push_str(line);
            }
            continue;
        }
        if let Some((n, v)) = current.take() {
            out.push(make(n, v));
        }
        match line.find(':') {
            Some(i) => {
                let name = line[..i].trim_end().to_string();
                let rest = &line[i + 1..];
                let rest = rest.strip_prefix(' ').unwrap_or(rest);
                current = Some((name, rest.to_string()));
            }
            None => {
                // Not a header line: the body starts here (malformed message).
                break;
            }
        }
    }
    if let Some((n, v)) = current.take() {
        out.push(make(n, v));
    }
    out
}

fn make(name: String, raw_value: String) -> RawHeader {
    let value = unfold(&raw_value);
    RawHeader { name, raw_value, value }
}

/// RFC 5322 unfolding, then collapse runs of whitespace introduced by folding.
pub fn unfold(v: &str) -> String {
    let mut s = String::with_capacity(v.len());
    let mut chars = v.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            continue;
        }
        if c == '\n' {
            continue;
        }
        s.push(c);
    }
    s.trim().to_string()
}

fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l))
}

/// Byte offset where the body starts (after the blank line), or the length.
pub fn body_offset(raw: &[u8]) -> usize {
    let mut i = 0;
    while i < raw.len() {
        if raw[i..].starts_with(b"\r\n\r\n") {
            return i + 4;
        }
        if raw[i..].starts_with(b"\n\n") {
            return i + 2;
        }
        i += 1;
    }
    raw.len()
}

/// First header with `name`.
pub fn first<'a>(headers: &'a [RawHeader], name: &str) -> Option<&'a RawHeader> {
    headers.iter().find(|h| h.is(name))
}

/// Domain part of the first address in an address header value.
pub fn address_domain(value: &str) -> Option<String> {
    let addr = match (value.rfind('<'), value.rfind('>')) {
        (Some(a), Some(b)) if b > a => &value[a + 1..b],
        _ => value.split(',').next().unwrap_or(value),
    };
    let at = addr.rfind('@')?;
    let d = addr[at + 1..].trim().trim_end_matches('>').to_ascii_lowercase();
    if d.is_empty() {
        None
    } else {
        Some(d)
    }
}

/// A header value with its RFC 2047 words decoded.
pub fn decode_words(s: &str) -> String {
    if !s.contains("=?") {
        return s.to_string();
    }
    // mail-parser decodes them in a message of one header.
    let raw = format!("Subject: {s}\r\n\r\n");
    let msg = mail_parser::MessageParser::new().parse(raw.as_bytes());
    msg.and_then(|m| m.subject().map(str::to_string)).unwrap_or_else(|| s.to_string())
}

/// The display name of an address header's first address, when that address
/// is `email`: unquoted, RFC 2047 words decoded. `None` when it has none.
pub fn display_name_of(value: &str, email: &str) -> Option<String> {
    let raw = format!("From: {}\r\n\r\n", unfold(value).replace(['\r', '\n'], " "));
    let msg = mail_parser::MessageParser::new().parse(raw.as_bytes())?;
    let a = msg.from()?.first()?;
    if !a.address()?.trim().eq_ignore_ascii_case(email.trim()) {
        return None;
    }
    // Some mailers repeat the address as its own name: that is not a name.
    a.name().map(str::trim).filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(email.trim())).map(str::to_string)
}

/// How every Message-ID Fini makes starts.
pub const FINI_ID: &str = "fini.";

/// What tells one sent message from another in its headers.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SentIdentity {
    /// Message-ID, and the one a provider replaced, without angle brackets.
    pub message_ids: Vec<String>,
    /// The Date header, in seconds since the epoch.
    pub date: Option<i64>,
    /// Decoded, with runs of white space as one space.
    pub subject: String,
}

impl SentIdentity {
    pub fn of(raw: &[u8]) -> Self {
        crate::fault::at("identity", raw);
        let headers = parse_header_section(&raw[..body_offset(raw)]);
        let message_ids = ["Message-ID", "X-Google-Original-Message-ID"]
            .iter()
            .filter_map(|n| first(&headers, n))
            .map(|h| h.value.trim().trim_matches(['<', '>']).to_string())
            .filter(|v| !v.is_empty())
            .collect();
        let date = first(&headers, "Date").and_then(|h| mail_parser::DateTime::parse_rfc822(&h.value)).map(|d| d.to_timestamp());
        let line = first(&headers, "Subject").map(|h| format!("Subject: {}\r\n\r\n", h.value.replace(['\r', '\n'], " "))).unwrap_or_default();
        let parsed = mail_parser::MessageParser::new().parse(line.as_bytes());
        let subject = parsed.as_ref().and_then(|m| m.subject()).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
        SentIdentity { message_ids, date, subject }
    }

    /// The same message: a shared Message-ID or, where the provider wrote
    /// its own, the same Date to the second with the same subject.
    pub fn same_message(&self, other: &Self) -> bool {
        if self.message_ids.iter().any(|a| other.message_ids.contains(a)) {
            return true;
        }
        // An id Fini made is still there and is another one: another message.
        let kept = other.message_ids.iter().any(|a| a.starts_with(FINI_ID));
        !kept && self.date.is_some() && self.date == other.date && self.subject == other.subject
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_sent_message_is_known_by_its_id_or_by_date_and_subject() {
        let of = |s: &str| super::SentIdentity::of(format!("{s}\r\n\r\nbody").as_bytes());
        let mine = of("Message-ID: <a@example.com>\r\nDate: Sat, 26 Dec 2026 10:00:00 +1100\r\nSubject: =?utf-8?Q?Caf=C3=A9_plan?=");
        assert!(mine.same_message(&of("Message-Id: <a@example.com>")));
        assert!(mine.same_message(&of("Message-ID: <new@mail.example>\r\nX-Google-Original-Message-ID: <a@example.com>")));
        assert!(mine.same_message(&of("Message-ID: <new@mail.example>\r\nDate: Fri, 25 Dec 2026 23:00:00 +0000\r\nSubject: Caf\u{e9} plan")));
        assert!(!mine.same_message(&of("Message-ID: <b@example.com>\r\nDate: Fri, 25 Dec 2026 23:00:01 +0000\r\nSubject: Caf\u{e9} plan")), "sent a second later");
        assert!(!mine.same_message(&of("Message-ID: <b@example.com>\r\nDate: Fri, 25 Dec 2026 23:00:00 +0000\r\nSubject: Other")));
        assert!(!of("Subject: x").same_message(&of("Subject: x")), "no id and no date: not known");
        let sent = of("Message-ID: <fini.1.s1@example.com>\r\nDate: Fri, 25 Dec 2026 23:00:00 +0000\r\nSubject: Plan");
        assert!(!of("Message-ID: <fini.1.s2@example.com>\r\nDate: Fri, 25 Dec 2026 23:00:00 +0000\r\nSubject: Plan").same_message(&sent), "two sends in one second");
    }

    #[test]
    fn display_name_unquotes_and_decodes_for_that_address_only() {
        use super::display_name_of as n;
        assert_eq!(n("\"Pat O'Example\" <pat@example.com>", "PAT@example.com").as_deref(), Some("Pat O'Example"));
        assert_eq!(n("Pat O'Example <pat@example.com>", "pat@example.com").as_deref(), Some("Pat O'Example"));
        assert_eq!(n("\"Example, \\\"Pat\\\"\" <pat@example.com>", "pat@example.com").as_deref(), Some("Example, \"Pat\""));
        assert_eq!(n("=?UTF-8?Q?Zo=C3=AB_Example?= <pat@example.com>", "pat@example.com").as_deref(), Some("Zoë Example"));
        assert_eq!(n("pat@example.com", "pat@example.com"), None);
        assert_eq!(n("\"pat@example.com\" <pat@example.com>", "pat@example.com"), None);
        assert_eq!(n("Other <other@example.com>", "pat@example.com"), None);
    }

    use super::*;

    #[test]
    fn unfolds_and_keeps_order() {
        let raw = b"Received: from a\r\n by b; Tue, 8 Dec 2026 09:00:00 +0000\r\nSubject: Hi\r\n\r\nbody";
        let h = parse_header_section(raw);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].value, "from a by b; Tue, 8 Dec 2026 09:00:00 +0000");
        assert_eq!(h[0].raw_value, "from a\r\n by b; Tue, 8 Dec 2026 09:00:00 +0000");
        assert_eq!(&raw[body_offset(raw)..], b"body");
    }

    #[test]
    fn address_domain_reads_angle_form() {
        assert_eq!(address_domain("Bill <billing@Vendor.com>").as_deref(), Some("vendor.com"));
        assert_eq!(address_domain("pay@other.net").as_deref(), Some("other.net"));
        assert_eq!(address_domain("undisclosed"), None);
    }
}
