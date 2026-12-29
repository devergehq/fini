//! The classifier's input: a synced [`Message`] plus the parts the pipeline
//! reads that `fini-core::Message` does not carry (headers, plain-text
//! body, attachment filenames, authentication results).
//!
//! `fini-core` keeps `Message` to synced metadata only; bodies live in the
//! encrypted blob cache. The sync layer builds a `MailItem` from the parsed
//! MIME (fini-mime) before the message is stored or shown (REQ-TRI-08).

use fini_core::{Label, Message};

/// Outcome of one authentication mechanism, as verified by Fini
/// (Gmail's trusted `Authentication-Results`, re-verified upstream).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AuthVerdict {
    Pass,
    Fail,
    #[default]
    None,
}

impl AuthVerdict {
    pub fn parse(s: &str) -> AuthVerdict {
        match s.trim().to_ascii_lowercase().as_str() {
            "pass" => AuthVerdict::Pass,
            "fail" | "softfail" | "permerror" | "temperror" => AuthVerdict::Fail,
            _ => AuthVerdict::None,
        }
    }
}

/// One DKIM signature and whether it verified.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DkimSignature {
    /// The signing domain (`d=`), lower case.
    pub domain: String,
    pub pass: bool,
}

/// Verified authentication results for a message. Only results Fini
/// trusts go here: claimed results from untrusted `Authentication-Results`
/// headers are never used for a verdict (decisions D46).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct AuthResults {
    pub dkim: Vec<DkimSignature>,
    pub dmarc: AuthVerdict,
    pub spf: AuthVerdict,
}

impl AuthResults {
    /// A passing, aligned DKIM signature for `domain`.
    pub fn dkim_pass(domain: &str) -> Self {
        AuthResults {
            dkim: vec![DkimSignature { domain: domain.to_ascii_lowercase(), pass: true }],
            dmarc: AuthVerdict::Pass,
            spf: AuthVerdict::Pass,
        }
    }

    /// The overall DKIM verdict: pass if any signature passed.
    pub fn dkim_verdict(&self) -> AuthVerdict {
        if self.dkim.iter().any(|s| s.pass) {
            AuthVerdict::Pass
        } else if self.dkim.is_empty() {
            AuthVerdict::None
        } else {
            AuthVerdict::Fail
        }
    }

    /// True when a passing DKIM signature's domain is `domain` or one of
    /// its subdomains (`d=accounts.google.com` is aligned with `google.com`;
    /// `d=google.com` is not aligned with `docs.google.com`).
    pub fn dkim_aligned_with(&self, domain: &str) -> bool {
        self.dkim.iter().any(|s| s.pass && domain_within(&s.domain, domain))
    }
}

/// Relaxed alignment: equal, or one is a subdomain of the other.
pub fn domains_aligned(a: &str, b: &str) -> bool {
    let a = a.trim().trim_end_matches('.').to_ascii_lowercase();
    let b = b.trim().trim_end_matches('.').to_ascii_lowercase();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
}

/// `domain` is `parent` or a subdomain of it.
pub fn domain_within(domain: &str, parent: &str) -> bool {
    let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let p = parent.trim().trim_end_matches('.').to_ascii_lowercase();
    !d.is_empty() && !p.is_empty() && (d == p || d.ends_with(&format!(".{p}")))
}

/// A message as the pipeline sees it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MailItem {
    pub message: Message,
    /// Raw headers in order, names as received.
    pub headers: Vec<(String, String)>,
    /// The text part, or the HTML converted to text.
    pub body_text: String,
    pub attachment_names: Vec<String>,
    pub auth: AuthResults,
    /// Its source could not be taken apart, or never came: only `message` counts,
    /// and it is not to be sorted (D220).
    pub unreadable: bool,
}

impl MailItem {
    pub fn new(message: Message) -> Self {
        MailItem { message, headers: vec![], body_text: String::new(), attachment_names: vec![], auth: AuthResults::default(), unreadable: false }
    }

    /// A message of which only the list's row can be used.
    pub fn unreadable(message: Message) -> Self {
        MailItem { unreadable: true, ..MailItem::new(message) }
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// First header with this name (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn has_header(&self, name: &str) -> bool {
        self.header(name).is_some()
    }

    /// `List-Id` without the angle brackets and display phrase, lower case:
    /// `"CI <ci.example.github.com>"` → `ci.example.github.com`.
    pub fn list_id(&self) -> Option<String> {
        list_id(self.header("List-Id")?)
    }

    pub fn from_email(&self) -> String {
        self.message.from.email.trim().to_ascii_lowercase()
    }

    pub fn from_domain(&self) -> String {
        self.message.from.domain().to_ascii_lowercase()
    }

    pub fn from_display(&self) -> &str {
        self.message.from.name.as_deref().unwrap_or("")
    }

    /// `Precedence` value, lower case.
    pub fn precedence(&self) -> Option<String> {
        self.header("Precedence").map(|v| v.trim().to_ascii_lowercase())
    }

    /// `Auto-Submitted` present with a value other than `no` (RFC 3834).
    pub fn auto_submitted(&self) -> bool {
        self.header("Auto-Submitted").is_some_and(|v| !v.trim().eq_ignore_ascii_case("no"))
    }

    /// Gmail `CATEGORY_*` labels on the message.
    pub fn has_category(&self, cat: &str) -> bool {
        self.message.labels.contains(&Label::Category(cat.to_owned()))
    }

    /// Any list or bulk header (03 stage 8's "list or bulk headers").
    pub fn has_list_or_bulk_headers(&self) -> bool {
        self.has_header("List-Id")
            || self.has_header("List-Unsubscribe")
            || self.auto_submitted()
            || matches!(self.precedence().as_deref(), Some("bulk" | "list" | "junk"))
    }

    /// The sender's local part is a no-reply variant.
    pub fn from_noreply(&self) -> bool {
        let email = self.from_email();
        let local = email.split('@').next().unwrap_or("");
        let squashed: String = local.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        squashed.starts_with("noreply") || squashed.starts_with("donotreply")
    }

    /// All recipient addresses (To and Cc), lower case.
    pub fn recipients(&self) -> impl Iterator<Item = String> + '_ {
        self.message.to.iter().chain(self.message.cc.iter()).map(|a| a.email.trim().to_ascii_lowercase())
    }
}

/// A `List-Id` header's value as [`MailItem::list_id`] gives it.
pub fn list_id(v: &str) -> Option<String> {
    let inner = match (v.rfind('<'), v.rfind('>')) {
        (Some(s), Some(e)) if e > s => &v[s + 1..e],
        _ => v,
    };
    let inner = inner.trim().to_ascii_lowercase();
    (!inner.is_empty()).then_some(inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_is_relaxed() {
        assert!(domains_aligned("accounts.google.com", "google.com"));
        assert!(domains_aligned("google.com", "google.com"));
        assert!(!domains_aligned("google.com.evil.example", "google.com"));
        assert!(!domains_aligned("g00gle.com", "google.com"));
        assert!(domain_within("accounts.google.com", "google.com"));
        assert!(!domain_within("google.com", "docs.google.com"));
    }

    #[test]
    fn list_id_parsing_and_noreply() {
        let mut m = Message::fixture("a", "t", "acct");
        m.from = fini_core::Address::new(None, "No-Reply@Example.com");
        let it = MailItem::new(m).with_header("list-id", "CI <ci.example.github.com>");
        assert_eq!(it.list_id().as_deref(), Some("ci.example.github.com"));
        assert!(it.from_noreply());
    }

    /// Not a key that unrelated senders would share.
    #[test]
    fn an_empty_list_id_is_none() {
        for v in ["", " ", "<>", "< >", "Studio <>", "\t<\r\n >"] {
            assert_eq!(list_id(v), None, "{v:?}");
        }
    }
}
