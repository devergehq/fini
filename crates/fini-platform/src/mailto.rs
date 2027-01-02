//! `mailto:` links (RFC 6068, REQ-PLT-10, REQ-CMP-50): the one place that reads them. The app
//! receives them through GPUI `App::on_open_urls` or from a click in a message. A link is
//! somebody else's text: only the five fields below are read, and nothing in one can send.

/// Links longer than this are not opened. Browsers and mail apps stay far below it.
pub const MAX_LINK: usize = 100 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Mailto {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    /// One line.
    pub subject: Option<String>,
    /// Line breaks normalised to `\n`.
    pub body: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailtoError {
    NotMailto,
    BadEncoding,
    TooLong,
}

impl Mailto {
    /// Every field must be readable.
    pub fn parse(url: &str) -> Result<Mailto, MailtoError> {
        match Self::read(url)? {
            (m, true) => Ok(m),
            (_, false) => Err(MailtoError::BadEncoding),
        }
    }

    /// The readable fields, and whether that is all of them. A field that is not UTF-8 is left
    /// out: a window with the rest helps more than none.
    pub fn read(url: &str) -> Result<(Mailto, bool), MailtoError> {
        let rest = strip_scheme(url.trim()).ok_or(MailtoError::NotMailto)?;
        if url.len() > MAX_LINK {
            return Err(MailtoError::TooLong);
        }
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let mut m = Mailto::default();
        let mut all = true;
        let fields = query.split('&').filter(|f| !f.is_empty()).map(|f| f.split_once('=').unwrap_or((f, "")));
        for (name, value) in std::iter::once(("to", path)).chain(fields) {
            let (Some(name), Some(value)) = (decode(name), decode(value)) else {
                all = false;
                continue;
            };
            match name.to_ascii_lowercase().as_str() {
                "to" => m.to.extend(addresses(&value)),
                "cc" => m.cc.extend(addresses(&value)),
                "bcc" => m.bcc.extend(addresses(&value)),
                "subject" => m.subject = Some(one_line(&value)),
                "body" => m.body = Some(text(&value)),
                // RFC 6068 §6, 05 D10: any other field is ignored (From, In-Reply-To, attach …).
                _ => {}
            }
        }
        Ok((m, all))
    }
}

fn strip_scheme(s: &str) -> Option<&str> {
    let (scheme, rest) = s.split_once(':')?;
    scheme.eq_ignore_ascii_case("mailto").then_some(rest)
}

fn addresses(s: &str) -> Vec<String> {
    one_line(s).split(',').map(str::trim).filter(|a| !a.is_empty()).map(str::to_string).collect()
}

/// Characters that make text read in another order than it is written.
pub fn reorders(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// For a header field: control characters and line breaks become one space.
fn one_line(s: &str) -> String {
    let brk = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    let s: String = s.chars().filter(|c| !reorders(*c)).collect();
    s.split(brk).map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

/// For the body: line breaks and tabs stay, other control characters go.
fn text(s: &str) -> String {
    let s = s.replace("\r\n", "\n").replace(['\r', '\u{2028}', '\u{2029}'], "\n");
    s.chars().filter(|c| matches!(c, '\n' | '\t') || !(c.is_control() || reorders(*c))).collect()
}

/// Percent-decoding as UTF-8. `+` is literal in RFC 6068 (not a space), and so is a `%` without
/// two hex digits after it. `None`: the bytes are not UTF-8.
fn decode(s: &str) -> Option<String> {
    let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match (bytes[i], hex(bytes.get(i + 1)), hex(bytes.get(i + 2))) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (b, ..) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plt_10_acceptance_mailto_fills_to_cc_subject_and_two_line_body() {
        let m = Mailto::parse("mailto:a@x.com?cc=b@x.com&subject=Hi%20there&body=Line1%0ALine2").unwrap();
        assert_eq!(m.to, ["a@x.com"]);
        assert_eq!(m.cc, ["b@x.com"]);
        assert_eq!(m.subject.as_deref(), Some("Hi there"));
        assert_eq!(m.body.as_deref(), Some("Line1\nLine2"));
        assert_eq!(m.body.unwrap().lines().count(), 2);
    }

    #[test]
    fn plt_10_rfc6068_fields_bcc_multiple_to_and_utf8() {
        let m = Mailto::parse(
            "MAILTO:a@x.com,%20c@x.com?to=d@x.com&bcc=e@x.com&body=caf%C3%A9%0D%0A1+1&X-Evil=1",
        )
        .unwrap();
        assert_eq!(m.to, ["a@x.com", "c@x.com", "d@x.com"]);
        assert_eq!(m.bcc, ["e@x.com"]);
        assert_eq!(m.body.as_deref(), Some("café\n1+1"));
        assert_eq!(Mailto::parse("http://x"), Err(MailtoError::NotMailto));
        assert_eq!(Mailto::parse("mailto:a?subject=%E9"), Err(MailtoError::BadEncoding));
    }

    #[test]
    fn plt_10_fields_are_read_as_written() {
        let m = |u: &str| Mailto::parse(u).unwrap();
        for u in ["MailTo:a@x.com", " mailto:a@x.com ", "mailto:?TO=a@x.com", "mailto:?%74o=a@x.com"] {
            assert_eq!(m(u).to, ["a@x.com"], "{u}");
        }
        assert_eq!(m("mailto:?cc=b@x.com&cc=c@x.com").cc, ["b@x.com", "c@x.com"]);
        // A percent sign that encodes nothing is a percent sign.
        for (u, want) in [("100%", "100%"), ("100%25", "100%"), ("100% off", "100% off"), ("5%é", "5%é"), ("5%aé", "5%aé"), ("%é%", "%é%"), ("%+1", "%+1"), ("%e2%82%ac", "€")] {
            assert_eq!(m(&format!("mailto:a@x.com?subject={u}")).subject.as_deref(), Some(want), "{u}");
        }
        assert_eq!(m("mailto:"), Mailto::default());
    }

    #[test]
    fn plt_10_header_fields_stay_on_one_line_and_text_in_order() {
        let m = Mailto::parse("mailto:a@x.com%0D%0ABcc:%20e@x.com?subject=Hi%0D%0ABcc:%20e@x.com%E2%80%AE&body=a%0Db%0D%0Ac%00%09d%E2%80%AEe").unwrap();
        assert_eq!(m.to, ["a@x.com Bcc: e@x.com"]);
        assert!(m.bcc.is_empty());
        assert_eq!(m.subject.as_deref(), Some("Hi Bcc: e@x.com"));
        assert_eq!(m.body.as_deref(), Some("a\nb\nc\tde"));
    }

    #[test]
    fn plt_10_what_cannot_be_read_is_left_out_and_long_links_are_refused() {
        let (m, all) = Mailto::read("mailto:a@x.com?subject=%E9t%E9&body=Hi").unwrap();
        assert_eq!((m.to, m.subject, m.body.as_deref(), all), (vec!["a@x.com".to_string()], None, Some("Hi"), false));
        let link = |n: usize| format!("mailto:a@x.com?body={}", "x".repeat(n - "mailto:a@x.com?body=".len()));
        assert!(Mailto::parse(&link(MAX_LINK)).is_ok());
        assert_eq!(Mailto::parse(&link(MAX_LINK + 1)), Err(MailtoError::TooLong));
    }
}
