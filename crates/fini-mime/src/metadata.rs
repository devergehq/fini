//! The metadata panel model behind `H` (REQ-RDR-19 to REQ-RDR-24).
//!
//! Pure data: the GPUI panel in fini-app draws these rows. Nothing here
//! touches DNS; local results come from the value stored at sync time.

use crate::authres::{AuthStatus, MethodResult};
use crate::headers::{address_domain, RawHeader};
use crate::localauth::LocalAuthResult;
use crate::received::{received_chain, Hop};
use crate::trust::{select_verdict, AuthHeader, AuthVerdict, ProviderBoundary};
use serde::{Deserialize, Serialize};

/// Shown for a missing header (REQ-RDR-23).
pub const NONE_VALUE: &str = "none";
/// Label on the SPF row: SPF is never re-checked locally (D61).
pub const PROVIDER_ONLY: &str = "provider only";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    Spf,
    Dkim,
    Dmarc,
    Arc,
}

/// One authentication row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthRow {
    pub method: Method,
    pub provider: AuthStatus,
    /// DKIM `d=` / DMARC `header.from` / SPF `smtp.mailfrom`.
    pub domain: Option<String>,
    /// DKIM `s=`.
    pub selector: Option<String>,
    /// DMARC policy (`p=` or Microsoft `action=`).
    pub policy: Option<String>,
    /// Fini's local result (DKIM and DMARC only).
    pub local: Option<AuthStatus>,
    /// Set on the SPF row: "provider only".
    pub note: Option<&'static str>,
    /// Provider and local results disagree: highlighted.
    pub disagrees: bool,
}

/// A copyable field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Field {
    pub label: &'static str,
    /// What the panel shows: the value or "none".
    pub display: String,
    /// What the copy button puts on the clipboard: exactly the header value (or "none").
    pub copy: String,
    pub highlighted: bool,
}

/// Provider facts that are not headers (Gmail labels, ids, size, internal date).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderFacts {
    pub labels: Vec<String>,
    pub message_id: Option<String>,
    pub thread_id: Option<String>,
    pub size_bytes: Option<u64>,
    /// Display form of the internal date.
    pub internal_date: Option<String>,
}

/// Everything the panel shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MetadataPanel {
    /// `None` → "No provider verdict".
    pub auth_rows: Option<Vec<AuthRow>>,
    /// Local-only rows when there is no provider verdict.
    pub local_only: Vec<AuthRow>,
    /// Shown collapsed under "Claimed by sender" (D46).
    pub claimed: Vec<AuthHeader>,
    pub received: Vec<Hop>,
    pub identity: Vec<Field>,
    pub lists: Vec<Field>,
    pub provider: Vec<Field>,
    pub reply_to_mismatch: bool,
}

fn status_of(m: Option<&MethodResult>) -> AuthStatus {
    m.map(|m| m.status).unwrap_or(AuthStatus::None)
}

fn rows_from(v: &AuthHeader, local: &LocalAuthResult) -> Vec<AuthRow> {
    let r = &v.parsed;
    let mut rows = Vec::new();
    for spf in r.methods("spf") {
        rows.push(AuthRow {
            method: Method::Spf,
            provider: spf.status,
            domain: spf.prop("smtp.mailfrom").map(str::to_string),
            selector: None,
            policy: None,
            local: None,
            note: Some(PROVIDER_ONLY),
            disagrees: false,
        });
    }
    for dkim in r.methods("dkim") {
        let domain = dkim.dkim_domain();
        let selector = dkim.prop("header.s").map(str::to_string);
        let local_hit = local.dkim.iter().find(|l| {
            Some(&l.domain) == domain.as_ref()
                && selector.as_ref().is_none_or(|s| s.eq_ignore_ascii_case(&l.selector))
        });
        let lstat = local_hit.map(|l| l.status);
        rows.push(AuthRow {
            method: Method::Dkim,
            provider: dkim.status,
            domain,
            selector,
            policy: None,
            local: lstat,
            note: None,
            disagrees: lstat.is_some_and(|l| differs(dkim.status, l)),
        });
    }
    for dmarc in r.methods("dmarc") {
        rows.push(AuthRow {
            method: Method::Dmarc,
            provider: dmarc.status,
            domain: dmarc.prop("header.from").map(str::to_string),
            selector: None,
            policy: dmarc.dmarc_policy(),
            local: local.dmarc,
            note: None,
            disagrees: local.dmarc.is_some_and(|l| differs(dmarc.status, l)),
        });
    }
    let arc = r.first("arc");
    if arc.is_some() || v.kind == crate::trust::AuthHeaderKind::ArcAuthenticationResults {
        rows.push(AuthRow {
            method: Method::Arc,
            provider: if arc.is_some() {
                status_of(arc)
            } else {
                // The verdict itself is the provider's ARC set.
                AuthStatus::Pass
            },
            domain: v.parsed.authserv_id.clone(),
            selector: None,
            policy: None,
            local: None,
            note: None,
            disagrees: false,
        });
    }
    rows
}

fn differs(provider: AuthStatus, local: AuthStatus) -> bool {
    let pass = |s: AuthStatus| matches!(s, AuthStatus::Pass);
    pass(provider) != pass(local)
}

fn field(headers: &[RawHeader], name: &'static str) -> Field {
    match headers.iter().find(|h| h.is(name)) {
        Some(h) => Field {
            label: name,
            display: h.value.clone(),
            copy: h.value.clone(),
            highlighted: false,
        },
        None => Field {
            label: name,
            display: NONE_VALUE.into(),
            copy: NONE_VALUE.into(),
            highlighted: false,
        },
    }
}

fn opt_field(label: &'static str, v: Option<String>) -> Field {
    let s = v.unwrap_or_else(|| NONE_VALUE.into());
    Field {
        label,
        display: s.clone(),
        copy: s,
        highlighted: false,
    }
}

/// `Reply-To` domain differs from `From` domain (REQ-RDR-24). Shown in the card header too.
pub fn reply_to_mismatch(headers: &[RawHeader]) -> bool {
    let from = headers.iter().find(|h| h.is("From")).and_then(|h| address_domain(&h.value));
    let rt = headers.iter().find(|h| h.is("Reply-To")).and_then(|h| address_domain(&h.value));
    matches!((from, rt), (Some(f), Some(r)) if f != r)
}

impl MetadataPanel {
    /// Build the panel for a message from its headers, the account's trust row,
    /// the local result stored at sync time, and provider facts.
    pub fn build(
        headers: &[RawHeader],
        boundary: &ProviderBoundary,
        local: &LocalAuthResult,
        facts: &ProviderFacts,
    ) -> Self {
        headers.iter().for_each(|h| crate::fault::at("panel", h.value.as_bytes()));
        let AuthVerdict { provider, claimed, .. } = select_verdict(headers, boundary);
        let auth_rows = provider.as_ref().map(|v| rows_from(v, local));
        let local_only = if provider.is_none() {
            let mut rows: Vec<AuthRow> = local
                .dkim
                .iter()
                .map(|d| AuthRow {
                    method: Method::Dkim,
                    provider: AuthStatus::None,
                    domain: Some(d.domain.clone()),
                    selector: Some(d.selector.clone()),
                    policy: None,
                    local: Some(d.status),
                    note: None,
                    disagrees: false,
                })
                .collect();
            if let Some(dm) = local.dmarc {
                rows.push(AuthRow {
                    method: Method::Dmarc,
                    provider: AuthStatus::None,
                    domain: local.dmarc_domain.clone(),
                    selector: None,
                    policy: None,
                    local: Some(dm),
                    note: None,
                    disagrees: false,
                });
            }
            rows
        } else {
            vec![]
        };
        let mismatch = reply_to_mismatch(headers);
        let mut identity = vec![
            field(headers, "Message-ID"),
            field(headers, "In-Reply-To"),
            field(headers, "References"),
            field(headers, "Return-Path"),
            field(headers, "Reply-To"),
            field(headers, "Sender"),
        ];
        identity[4].highlighted = mismatch;
        let lists = vec![
            field(headers, "List-Id"),
            field(headers, "List-Unsubscribe"),
            field(headers, "List-Unsubscribe-Post"),
            field(headers, "Precedence"),
            field(headers, "Auto-Submitted"),
            field(headers, "Feedback-ID"),
        ];
        let provider_fields = vec![
            opt_field(
                "Labels",
                (!facts.labels.is_empty()).then(|| facts.labels.join(", ")),
            ),
            opt_field("Provider message ID", facts.message_id.clone()),
            opt_field("Provider thread ID", facts.thread_id.clone()),
            opt_field("Size", facts.size_bytes.map(|s| s.to_string())),
            opt_field("Internal date", facts.internal_date.clone()),
        ];
        Self {
            auth_rows,
            local_only,
            claimed,
            received: received_chain(headers),
            identity,
            lists,
            provider: provider_fields,
            reply_to_mismatch: mismatch,
        }
    }

    pub fn field(&self, label: &str) -> Option<&Field> {
        self.identity
            .iter()
            .chain(&self.lists)
            .chain(&self.provider)
            .find(|f| f.label == label)
    }

    /// The headline result line: provider DMARC, or "No provider verdict".
    pub fn verdict_label(&self) -> String {
        match &self.auth_rows {
            None => crate::trust::NO_PROVIDER_VERDICT.into(),
            Some(rows) => rows
                .iter()
                .find(|r| r.method == Method::Dmarc)
                .map(|r| format!("dmarc={}", r.provider.label()))
                .unwrap_or_else(|| "dmarc=none".into()),
        }
    }
}
