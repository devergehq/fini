//! Choosing the one trusted provider authentication verdict (15 D4,
//! REQ-SEC-13; decisions D46, D48, D62; 02 "Provider trust boundaries").
//!
//! Headers are read top-down (newest hop first). Trust is anchored on the
//! provider's **boundary hop**: the topmost `Received` whose `by` host is the
//! provider's inbound edge. Everything above it was written by the provider;
//! anything below may be forged by the sender.
//!
//! The provider data (boundary host, authserv-id, ARC identity, where the
//! provider writes its header) is **not** named here: it lives once, in
//! fini-provider's trust-boundary table (02, decisions D48, REQ-PRV-38),
//! and the caller passes it in as a [`TrustRule`].
//!
//! - `BelowBoundary` (Google): the `ARC-Authentication-Results` above the
//!   boundary with the provider's ARC authserv-id and the highest instance;
//!   else the first `Authentication-Results` below the boundary, if its
//!   authserv-id is the provider's and only `Received-SPF` lies between.
//! - `AboveBoundary` (Microsoft): the topmost `Authentication-Results` above
//!   the boundary (Exchange Online writes it without an authserv-id); else
//!   an `ARC-Authentication-Results` with the provider's ARC id above it.
//! - `TopmostWithAuthservId` (other providers): the topmost header whose
//!   authserv-id is the configured one.
//! - No boundary hop: no provider verdict.
//!
//! Every other `Authentication-Results` / `ARC-Authentication-Results` is
//! **claimed by sender**: listed for display, never used for a verdict,
//! warning, badge or class decision.

/// One header, unfolded, in message order (top-down).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Header {
    pub name: String,
    pub value: String,
}

/// Split a header block (up to the first blank line) into unfolded headers.
pub fn parse_headers(raw: &str) -> Vec<Header> {
    let mut out: Vec<Header> = Vec::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(h) = out.last_mut() {
                h.value.push(' ');
                h.value.push_str(line.trim());
            }
        } else if let Some((n, v)) = line.split_once(':') {
            out.push(Header { name: n.trim().to_owned(), value: v.trim().to_owned() });
        }
    }
    out
}

/// How the trusted provider's boundary host is matched.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BoundaryMatch {
    /// `Received: … by <host>` equals this host.
    Exact(String),
    /// `Received: … by <host>` ends with this suffix (starting with a dot).
    Suffix(String),
}

/// Where the provider writes its own `Authentication-Results`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResultsPosition {
    BelowBoundary,
    AboveBoundary,
    TopmostWithAuthservId,
}

/// One row of 02's "Provider trust boundaries" table, as the parser needs
/// it. Built from `fini_provider::trust_boundary::TrustBoundary`
/// (`inbound_boundary`, `authserv_id`, `auth_results_position`,
/// `arc.authserv_id`; a `Configured` boundary becomes `Exact` of the
/// account's receiving host).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TrustRule {
    pub boundary: BoundaryMatch,
    /// `None` where the provider omits it.
    pub authserv_id: Option<String>,
    pub position: ResultsPosition,
    pub arc_authserv_id: Option<String>,
}

impl TrustRule {
    fn is_boundary_host(&self, host: &str) -> bool {
        let h = host.to_ascii_lowercase();
        match &self.boundary {
            BoundaryMatch::Exact(x) => h == x.to_ascii_lowercase(),
            BoundaryMatch::Suffix(x) => h.ends_with(&x.to_ascii_lowercase()),
        }
    }
    fn authserv(&self) -> String {
        self.authserv_id.clone().unwrap_or_default().to_ascii_lowercase()
    }
    fn arc_id(&self) -> Option<String> {
        self.arc_authserv_id.as_ref().map(|a| a.to_ascii_lowercase())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AuthResult {
    Pass,
    Fail,
    SoftFail,
    Neutral,
    None,
    TempError,
    PermError,
    Other,
}

impl AuthResult {
    fn parse(s: &str) -> AuthResult {
        match s.to_ascii_lowercase().as_str() {
            "pass" => AuthResult::Pass,
            "fail" => AuthResult::Fail,
            "softfail" => AuthResult::SoftFail,
            "neutral" => AuthResult::Neutral,
            "none" => AuthResult::None,
            "temperror" => AuthResult::TempError,
            "permerror" => AuthResult::PermError,
            _ => AuthResult::Other,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            AuthResult::Pass => "pass",
            AuthResult::Fail => "fail",
            AuthResult::SoftFail => "softfail",
            AuthResult::Neutral => "neutral",
            AuthResult::None => "none",
            AuthResult::TempError => "temperror",
            AuthResult::PermError => "permerror",
            AuthResult::Other => "other",
        }
    }
}

/// Parsed results from one `Authentication-Results`-style header.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct AuthResults {
    /// Empty when the header has none (Exchange Online).
    pub authserv_id: String,
    /// ARC instance, for `ARC-Authentication-Results`.
    pub instance: Option<u32>,
    pub spf: Option<AuthResult>,
    pub dkim: Option<AuthResult>,
    pub dmarc: Option<AuthResult>,
    pub compauth: Option<AuthResult>,
    /// Domain in `header.from=`, if given.
    pub header_from: Option<String>,
}

const METHODS: &[&str] = &["spf", "dkim", "dmarc", "compauth", "arc"];

fn is_method_segment(seg: &str) -> bool {
    let s = seg.trim_start().to_ascii_lowercase();
    METHODS.iter().any(|m| s.starts_with(&format!("{m}=")))
}

/// Parse an `Authentication-Results` or `ARC-Authentication-Results` value.
pub fn parse_auth_results(value: &str, arc: bool) -> AuthResults {
    let mut segs: Vec<&str> = value.split(';').map(str::trim).filter(|s| !s.is_empty()).collect();
    let mut r = AuthResults::default();
    if arc {
        if let Some(first) = segs.first() {
            if let Some(i) = first.strip_prefix("i=") {
                r.instance = i.trim().parse().ok();
                segs.remove(0);
            }
        }
    }
    if let Some(first) = segs.first() {
        if !is_method_segment(first) {
            // An ARC authserv-id may carry a version after it (`host 1`).
            r.authserv_id = first.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
            segs.remove(0);
        }
    }
    for seg in segs {
        let Some((method, rest)) = seg.split_once('=') else { continue };
        let result = AuthResult::parse(rest.split(|c: char| c.is_whitespace() || c == '(').next().unwrap_or(""));
        match method.trim().to_ascii_lowercase().as_str() {
            "spf" => r.spf = r.spf.or(Some(result)),
            "dkim" => r.dkim = r.dkim.or(Some(result)),
            "dmarc" => {
                r.dmarc = r.dmarc.or(Some(result));
                if let Some(i) = seg.find("header.from=") {
                    let d = seg[i + 12..].split(|c: char| c.is_whitespace() || c == ';').next().unwrap_or("");
                    r.header_from = Some(d.to_ascii_lowercase());
                }
            }
            "compauth" => r.compauth = r.compauth.or(Some(result)),
            _ => {}
        }
    }
    r
}

/// The `by` host of a `Received` value.
pub fn received_by_host(value: &str) -> Option<String> {
    let toks: Vec<&str> = value.split_whitespace().collect();
    toks.iter().position(|t| t.eq_ignore_ascii_case("by")).and_then(|i| toks.get(i + 1)).map(|h| h.trim_end_matches(';').to_ascii_lowercase())
}

fn is_ar(h: &Header) -> bool {
    h.name.eq_ignore_ascii_case("Authentication-Results")
}
fn is_aar(h: &Header) -> bool {
    h.name.eq_ignore_ascii_case("ARC-Authentication-Results")
}

/// A header that claimed results but is not the trusted one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClaimedHeader {
    /// Position in the header list.
    pub index: usize,
    pub name: String,
    pub value: String,
}

/// The outcome of D4 for one message.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ProviderVerdict {
    /// Index of the boundary hop, if found.
    pub boundary: Option<usize>,
    /// Index and parsed results of the trusted header; `None` shows
    /// "No provider verdict".
    pub trusted: Option<(usize, AuthResults)>,
    /// Every other AR/AAR header, shown under "Claimed by sender".
    pub claimed: Vec<ClaimedHeader>,
}

impl ProviderVerdict {
    pub fn results(&self) -> Option<&AuthResults> {
        self.trusted.as_ref().map(|(_, r)| r)
    }

    /// The metadata panel's summary line.
    pub fn panel_text(&self) -> String {
        match self.results() {
            None => "No provider verdict".into(),
            Some(r) => {
                let f = |n: &str, v: Option<AuthResult>| v.map(|v| format!("{n} {}", v.as_str()));
                [f("SPF", r.spf), f("DKIM", r.dkim), f("DMARC", r.dmarc), f("compauth", r.compauth)].into_iter().flatten().collect::<Vec<_>>().join(" · ")
            }
        }
    }
}

/// Apply D4 to a message's headers with the account provider's rule.
pub fn provider_verdict(headers: &[Header], rule: &TrustRule) -> ProviderVerdict {
    let boundary = headers
        .iter()
        .position(|h| h.name.eq_ignore_ascii_case("Received") && received_by_host(&h.value).is_some_and(|b| rule.is_boundary_host(&b)));
    let mut trusted: Option<(usize, AuthResults)> = None;
    if let Some(b) = boundary {
        let arc_above = |pick_max: bool| {
            let id = rule.arc_id()?;
            let it = headers[..b]
                .iter()
                .enumerate()
                .filter(|(_, h)| is_aar(h))
                .map(|(i, h)| (i, parse_auth_results(&h.value, true)))
                .filter(move |(_, r)| r.authserv_id == id);
            if pick_max {
                it.max_by_key(|(_, r)| r.instance.unwrap_or(0))
            } else {
                it.min_by_key(|(i, _)| *i)
            }
        };
        trusted = match rule.position {
            ResultsPosition::BelowBoundary => arc_above(true).or_else(|| {
                headers[b + 1..]
                    .iter()
                    .enumerate()
                    .find(|(_, h)| !h.name.eq_ignore_ascii_case("Received-SPF"))
                    .filter(|(_, h)| is_ar(h))
                    .map(|(j, h)| (b + 1 + j, parse_auth_results(&h.value, false)))
                    .filter(|(_, r)| r.authserv_id == rule.authserv())
            }),
            ResultsPosition::AboveBoundary => headers[..b]
                .iter()
                .enumerate()
                .find(|(_, h)| is_ar(h))
                .map(|(i, h)| (i, parse_auth_results(&h.value, false)))
                .or_else(|| arc_above(false)),
            ResultsPosition::TopmostWithAuthservId => headers
                .iter()
                .enumerate()
                .filter(|(_, h)| is_ar(h))
                .map(|(i, h)| (i, parse_auth_results(&h.value, false)))
                .find(|(_, r)| !r.authserv_id.is_empty() && r.authserv_id == rule.authserv()),
        };
    }
    let trusted_idx = trusted.as_ref().map(|(i, _)| *i);
    let claimed = headers
        .iter()
        .enumerate()
        .filter(|(i, h)| (is_ar(h) || is_aar(h)) && Some(*i) != trusted_idx)
        .map(|(i, h)| ClaimedHeader { index: i, name: h.name.clone(), value: h.value.clone() })
        .collect();
    ProviderVerdict { boundary, trusted, claimed }
}
