//! Log and error scrubbing (15 REQ-SEC-04, 14 REQ-PLT-23).
//!
//! [`Redactor`] removes secrets from text before it reaches a log file, a
//! crash report, an MCP response or a UI error string:
//! - every exact secret value registered with it (tokens as they are
//!   issued, passwords, client secrets);
//! - `Authorization:` header values and `Bearer …` credentials;
//! - OAuth JSON/form fields (`access_token`, `refresh_token`, `id_token`,
//!   `client_secret`, `code`, `password`);
//! - Google token shapes (`ya29.…`, `1//…`, `GOCSPX-…`);
//! - email addresses (REQ-PLT-23 redacts them by default).
//!
//! [`ScrubbingWriter`] applies it line by line to any `io::Write`; fini-app
//! installs it as the `tracing` file writer.

use std::io::{self, Write};
use std::sync::{Arc, RwLock};

pub const REDACTED: &str = "[redacted]";

#[derive(Clone, Default)]
pub struct Redactor {
    secrets: Arc<RwLock<Vec<String>>>,
    pub redact_emails: bool,
}

const FIELD_KEYS: &[&str] = &["access_token", "refresh_token", "id_token", "client_secret", "code", "password", "token"];
const TOKEN_PREFIXES: &[&str] = &["ya29.", "1//", "GOCSPX-", "Bearer "];

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '+' | '=' | '~')
}

impl Redactor {
    pub fn new() -> Self {
        Redactor { secrets: Arc::default(), redact_emails: true }
    }

    /// Register a value to scrub wherever it appears (call when a token is
    /// issued or a secret is read). Values under 6 bytes are ignored.
    pub fn register(&self, secret: &str) {
        if secret.len() >= 6 {
            self.secrets.write().unwrap().push(secret.to_owned());
        }
    }

    pub fn redact(&self, input: &str) -> String {
        let mut s = input.to_owned();
        for v in self.secrets.read().unwrap().iter() {
            if s.contains(v.as_str()) {
                s = s.replace(v.as_str(), REDACTED);
            }
        }
        s = redact_after_ci(&s, "authorization:", |c| c != '\n' && c != '\r' && c != '"' && c != ',');
        for p in TOKEN_PREFIXES {
            s = redact_after_ci(&s, p, is_token_char);
        }
        for k in FIELD_KEYS {
            for pat in [format!("\"{k}\":\""), format!("\"{k}\": \""), format!("{k}=")] {
                s = redact_after_ci(&s, &pat, |c| c != '"' && c != '&' && !c.is_whitespace() && c != ',');
            }
        }
        if self.redact_emails {
            s = redact_emails(&s);
        }
        s
    }
}

/// Replace the run of chars matching `keep` after each (ASCII
/// case-insensitive) occurrence of `pat`.
fn redact_after_ci(s: &str, pat: &str, keep: impl Fn(char) -> bool) -> String {
    let lower = s.to_ascii_lowercase();
    let pl = pat.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(off) = lower[i..].find(&pl) {
        let start = i + off + pl.len();
        out.push_str(&s[i..start]);
        let rest = &s[start..];
        let lead = rest.len() - rest.trim_start_matches(' ').len();
        out.push_str(&rest[..lead]);
        let body = &rest[lead..];
        let len: usize = body.chars().take_while(|c| keep(*c)).map(char::len_utf8).sum();
        if len > 0 && !body[..len].starts_with(REDACTED) {
            out.push_str(REDACTED);
        } else {
            out.push_str(&body[..len]);
        }
        i = start + lead + len;
    }
    out.push_str(&s[i..]);
    out
}

fn redact_emails(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' {
            let mut l = out.len();
            let local_ok = |c: char| c.is_ascii_alphanumeric() || "._%+-".contains(c);
            let local: String = out.chars().rev().take_while(|c| local_ok(*c)).collect();
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '.' || chars[j] == '-') {
                j += 1;
            }
            let domain: String = chars[i + 1..j].iter().collect();
            if !local.is_empty() && domain.contains('.') {
                l -= local.len();
                out.truncate(l);
                out.push_str("[email]");
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Line-buffered writer that scrubs every line before writing it.
pub struct ScrubbingWriter<W: Write> {
    inner: W,
    redactor: Redactor,
    buf: Vec<u8>,
}

impl<W: Write> ScrubbingWriter<W> {
    pub fn new(inner: W, redactor: Redactor) -> Self {
        ScrubbingWriter { inner, redactor, buf: Vec::new() }
    }
    fn flush_lines(&mut self, all: bool) -> io::Result<()> {
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            let text = String::from_utf8_lossy(&line);
            self.inner.write_all(self.redactor.redact(&text).as_bytes())?;
        }
        if all && !self.buf.is_empty() {
            let text = String::from_utf8_lossy(&self.buf).into_owned();
            self.buf.clear();
            self.inner.write_all(self.redactor.redact(&text).as_bytes())?;
        }
        Ok(())
    }
}

impl<W: Write> Write for ScrubbingWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        self.flush_lines(false)?;
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.flush_lines(true)?;
        self.inner.flush()
    }
}

impl<W: Write> Drop for ScrubbingWriter<W> {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REQ-SEC-04: trace-level lines from an OAuth flow, a sync and a forced
    /// 401, written through the scrubbing writer to a log file, contain none
    /// of the issued token values, the client secret or Authorization values.
    #[test]
    fn sec_04_log_scrubber_removes_tokens_secrets_and_auth_headers() {
        let access = "ya29.a0AfB_IssuedAccessTokenValue123";
        let refresh = "1//0gIssuedRefreshTokenValue456";
        let client_secret = "GOCSPX-IssuedClientSecret789";
        let code = "4/0AeanS0IssuedAuthCode";
        let opaque_ms = "EwBwA8l6BAAUOpaqueMicrosoftToken0000";
        let r = Redactor::new();
        // Tokens are registered as they are issued (the token endpoint response).
        r.register(opaque_ms);
        let dir = std::env::temp_dir().join(format!("fini-sec04-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("fini.log");
        {
            let mut w = ScrubbingWriter::new(std::fs::File::create(&log).unwrap(), r.clone());
            let lines = [
                format!("TRACE oauth: redirect received code={code}&state=xyz"),
                format!("TRACE http: POST https://oauth2.googleapis.com/token body=grant_type=authorization_code&code={code}&client_secret={client_secret}"),
                format!(r#"TRACE http: 200 {{"access_token":"{access}","expires_in":3599,"refresh_token":"{refresh}","scope":"https://mail.google.com/"}}"#),
                format!("TRACE http: GET https://gmail.googleapis.com/gmail/v1/users/me/history headers={{\"Authorization\": \"Bearer {access}\"}}"),
                format!("DEBUG sync: account sam.sample@personal.example history 1234 -> 1240"),
                format!("TRACE http: GET /gmail/v1/users/me/messages Authorization: Bearer {access}"),
                "WARN http: 401 Unauthorized {\"error\":\"invalid_token\"}".to_string(),
                format!("TRACE oauth: refreshing with refresh_token={refresh}"),
                format!("TRACE http: graph authorization: {opaque_ms}"),
                format!("ERROR ui: Sign-in failed for token {opaque_ms}"),
            ];
            for l in &lines {
                write!(w, "{l}\n").unwrap();
            }
        }
        let text = std::fs::read_to_string(&log).unwrap();
        for v in [access, refresh, client_secret, code, opaque_ms, "sam.sample@personal.example"] {
            assert!(!text.contains(v), "{v} leaked:\n{text}");
        }
        assert!(text.contains("401 Unauthorized"), "non-secret content kept");
        assert!(text.contains("history 1234 -> 1240"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
