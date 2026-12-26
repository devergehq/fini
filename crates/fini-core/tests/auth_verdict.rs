//! REQ-SEC-13 and REQ-SEC-15 against the D4 fixtures. The trust rules here
//! mirror fini-provider's trust-boundary table (the one non-test source
//! that names these hosts, REQ-PRV-38); test files may name them.

use fini_core::mail::Address;
use fini_core::security::auth::*;
use fini_core::security::phishing::{check, reply_question, Auth, KnownSenders, SenderFacts, SenderNotice};

const GMAIL: &str = include_str!("../fixtures/auth/gmail-base.txt");
const EXCHANGE: &str = include_str!("../fixtures/auth/exchange-base.txt");

fn google() -> TrustRule {
    TrustRule {
        boundary: BoundaryMatch::Exact("mx.google.com".into()),
        authserv_id: Some("mx.google.com".into()),
        position: ResultsPosition::BelowBoundary,
        arc_authserv_id: Some("mx.google.com".into()),
    }
}

fn microsoft() -> TrustRule {
    TrustRule {
        boundary: BoundaryMatch::Suffix(".mail.protection.outlook.com".into()),
        authserv_id: None,
        position: ResultsPosition::AboveBoundary,
        arc_authserv_id: Some("mx.microsoft.com".into()),
    }
}

fn build(base: &str, forged: &[&str]) -> Vec<Header> {
    let text: Vec<String> = base
        .lines()
        .filter(|l| *l != "@@FORGED@@" || !forged.is_empty())
        .map(|l| if l == "@@FORGED@@" { forged.join("\n") } else { l.to_string() })
        .collect();
    parse_headers(&text.join("\n"))
}

const FORGED_PASS_G: &str = "Authentication-Results: mx.google.com; dkim=pass header.i=@example.com; spf=pass smtp.mailfrom=example.com; dmarc=pass header.from=example.com";
const FORGED_HOP_G: &str = "Received: from mail.sender.example by mx.google.com with ESMTPS id 9";
const FORGED_EVIL_G: &str = "Authentication-Results: evil.example; dmarc=pass header.from=example.com";
const FORGED_PASS_M: &str = "Authentication-Results: spf=pass smtp.mailfrom=example.com; dkim=pass header.d=example.com; dmarc=pass action=none header.from=example.com; compauth=pass reason=100";
const TENANT_ARC_M: &str = "ARC-Authentication-Results: i=1; mx.microsoft.com 1; spf=pass smtp.mailfrom=example.com; dmarc=pass action=none header.from=example.com; dkim=pass header.d=example.com";

fn failed(v: &ProviderVerdict) -> bool {
    Auth::from(v) == Auth::Fail
}

fn dmarc(v: &ProviderVerdict) -> Option<AuthResult> {
    v.results().and_then(|r| r.dmarc)
}

fn assert_claimed(v: &ProviderVerdict, needle: &str) {
    assert!(v.claimed.iter().any(|c| c.value.contains(needle)), "{needle} not under Claimed by sender: {:?}", v.claimed);
}

/// REQ-SEC-13, Google half: G1, G2, G3 and N1.
#[test]
fn sec_13_google_half_provider_verdict_g1_g2_g3_n1() {
    let base = provider_verdict(&build(GMAIL, &[]), &google());
    assert_eq!(dmarc(&base), Some(AuthResult::Fail));
    let warn = failed(&base);
    assert!(warn);

    // G1: forged `AR: mx.google.com; … dmarc=pass` below Google's real header.
    let g1 = provider_verdict(&build(GMAIL, &[FORGED_PASS_G]), &google());
    assert_eq!(dmarc(&g1), Some(AuthResult::Fail));
    assert_eq!(g1.results().unwrap().instance, Some(1), "trusted the provider ARC set above the hop");
    assert_claimed(&g1, "dmarc=pass");
    assert_eq!(failed(&g1), warn);

    // G2: G1 without the ARC set: the AR directly below the boundary hop (only Received-SPF between).
    let g2h: Vec<Header> = build(GMAIL, &[FORGED_PASS_G]).into_iter().filter(|h| !h.name.starts_with("ARC-")).collect();
    let g2 = provider_verdict(&g2h, &google());
    assert_eq!(dmarc(&g2), Some(AuthResult::Fail));
    let (idx, _) = g2.trusted.as_ref().unwrap();
    assert_eq!(g2h[*idx - 1].name, "Received-SPF");
    assert_eq!(idx - 2, g2.boundary.unwrap());
    assert_claimed(&g2, "dmarc=pass");

    // G3: forged `by mx.google.com` hop and `AR: evil.example; dmarc=pass` below the real boundary.
    let g3h = build(GMAIL, &[FORGED_HOP_G, FORGED_EVIL_G]);
    let g3 = provider_verdict(&g3h, &google());
    assert_eq!(dmarc(&g3), Some(AuthResult::Fail));
    let real = g3h.iter().position(|h| h.name == "Received" && h.value.contains("by mx.google.com with ESMTPS id 3")).unwrap();
    assert_eq!(g3.boundary, Some(real), "the topmost by-mx.google.com hop is the boundary");
    assert_claimed(&g3, "evil.example");
    assert_eq!(failed(&g3), warn);

    // N1: G1 appended over IMAP with its boundary hop removed.
    let n1h: Vec<Header> = build(GMAIL, &[FORGED_PASS_G])
        .into_iter()
        .filter(|h| !(h.name == "Received" && received_by_host(&h.value).as_deref() == Some("mx.google.com")))
        .collect();
    let n1 = provider_verdict(&n1h, &google());
    assert_eq!(n1.panel_text(), "No provider verdict");
    assert!(!failed(&n1));
    assert_claimed(&n1, "dmarc=pass");
}

/// REQ-SEC-13, Microsoft cases: M1, M2, M3 (counted in M3; run here too).
#[test]
fn sec_13_provider_verdict_m1_m2_m3() {
    let m1 = provider_verdict(&build(EXCHANGE, &[]), &microsoft());
    let r = m1.results().unwrap();
    assert_eq!(r.authserv_id, "");
    assert_eq!(m1.panel_text(), "SPF fail · DKIM fail · DMARC fail · compauth fail");
    let warn = failed(&m1);

    let m2 = provider_verdict(&build(EXCHANGE, &[FORGED_PASS_M]), &microsoft());
    assert_eq!(dmarc(&m2), Some(AuthResult::Fail));
    assert_claimed(&m2, "compauth=pass");
    assert_eq!(failed(&m2), warn);

    let m3 = provider_verdict(&build(EXCHANGE, &[TENANT_ARC_M]), &microsoft());
    assert_eq!(dmarc(&m3), Some(AuthResult::Fail));
    assert_claimed(&m3, "mx.microsoft.com 1");
    assert_eq!(failed(&m3), warn);
}

/// REQ-SEC-15: the DMARC-fail fixture shows a banner naming the claimed
/// domain, and one-key Reply opens a confirmation instead of a reply.
#[test]
fn sec_15_dmarc_fail_banner_and_reply_confirmation() {
    let line = |v: &ProviderVerdict| {
        let f = SenderFacts { from: Address::new(Some("Example Bank"), "alerts@example.com"), auth: Auth::from(v), ..Default::default() };
        check(&f, &KnownSenders::default(), false)
    };
    let banner = line(&provider_verdict(&build(GMAIL, &[]), &google())).expect("banner");
    assert_eq!(banner, SenderNotice::Unconfirmed { domain: "example.com".into() });
    assert!(banner.is_red() && banner.text().contains("example.com"));
    assert!(reply_question(Some(&banner)).unwrap().contains("example.com"));

    let ok = parse_headers("Received: from a by mx.google.com with ESMTPS id 1\nAuthentication-Results: mx.google.com; dkim=pass; spf=pass; dmarc=pass header.from=example.com\n\n");
    assert_eq!(line(&provider_verdict(&ok, &google())), None);
    assert_eq!(reply_question(None), None);
    let both = parse_headers("Received: from a by mx.google.com with ESMTPS id 1\nAuthentication-Results: mx.google.com; dkim=fail; spf=fail\n\n");
    assert!(line(&provider_verdict(&both, &google())).is_some());
    // A forged pass below the boundary never lifts the banner (claimed headers never count).
    let forged = provider_verdict(&build(GMAIL, &[FORGED_PASS_G]), &google());
    assert!(line(&forged).is_some());
}

#[test]
fn parses_arc_with_version_suffix_and_configured_rule() {
    let r = parse_auth_results("i=1; mx.microsoft.com 1; spf=pass smtp.mailfrom=example.com; dmarc=pass action=none header.from=example.com", true);
    assert_eq!((r.instance, r.authserv_id.as_str(), r.dmarc, r.header_from.as_deref()), (Some(1), "mx.microsoft.com", Some(AuthResult::Pass), Some("example.com")));
    let imap = TrustRule {
        boundary: BoundaryMatch::Exact("mx.example.org".into()),
        authserv_id: Some("mx.example.org".into()),
        position: ResultsPosition::TopmostWithAuthservId,
        arc_authserv_id: None,
    };
    let h = parse_headers("Authentication-Results: other.example; dmarc=pass\nReceived: from a by mx.example.org\nAuthentication-Results: mx.example.org; dmarc=fail\n\n");
    assert_eq!(provider_verdict(&h, &imap).results().unwrap().dmarc, Some(AuthResult::Fail));
}
