//! Evidence tests for the RDR ids whose logic lives in fini-mime.
//! Test names carry the requirement slug (WORKER.md).

use fini_mime::authres::AuthStatus;
use fini_mime::headers::parse_header_section;
use fini_mime::localauth::{verify_at_sync, LocalAuthResult, TxtSource, MOST_SIGNATURES};
use fini_mime::metadata::{Method, MetadataPanel, ProviderFacts, NONE_VALUE, PROVIDER_ONLY};
use fini_mime::raw::{RawMode, RawSource};
use fini_mime::received::{received_chain, total_transit_secs};
use fini_mime::text::{blocks, linkify, paragraphs, wrap, Span, TextBlock};
use fini_mime::trust::{select_verdict, ProviderBoundary, CLAIMED_BY_SENDER, NO_PROVIDER_VERDICT};
use fini_provider::model::ProviderKind;
use fini_provider::trust_boundary::{trust_boundary, BoundaryHost};
use std::cell::Cell;
use std::collections::HashMap;

const G1: &str = include_str!("fixtures/gmail-g1.eml");
const M1: &str = include_str!("fixtures/exchange-m1.eml");

fn google() -> ProviderBoundary {
    ProviderBoundary::for_kind(ProviderKind::Gmail)
}
fn microsoft() -> ProviderBoundary {
    ProviderBoundary::for_kind(ProviderKind::Microsoft)
}

/// Remove whole header fields whose first line starts with `prefix`.
fn drop_fields(msg: &str, pred: impl Fn(&str) -> bool) -> String {
    let mut out = String::new();
    let mut skipping = false;
    let mut in_body = false;
    for line in msg.split_inclusive("\r\n") {
        if in_body {
            out.push_str(line);
            continue;
        }
        if line == "\r\n" {
            in_body = true;
            out.push_str(line);
            continue;
        }
        let cont = line.starts_with(' ') || line.starts_with('\t');
        if !cont {
            skipping = pred(line);
        }
        if !skipping {
            out.push_str(line);
        }
    }
    out
}

fn insert_after_field(msg: &str, field_pred: impl Fn(&str) -> bool, new: &str) -> String {
    // Insert `new` after the complete field whose first line matches.
    let lines: Vec<&str> = msg.split_inclusive("\r\n").collect();
    let start = lines.iter().position(|l| field_pred(l)).unwrap();
    let mut end = start + 1;
    while lines[end].starts_with(' ') || lines[end].starts_with('\t') {
        end += 1;
    }
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        if i == end {
            out.push_str(new);
        }
        out.push_str(l);
    }
    out
}

fn claimed_values(v: &fini_mime::trust::AuthVerdict) -> Vec<String> {
    v.claimed.iter().map(|c| c.raw_value.clone()).collect()
}

// ---- REQ-RDR-21 (and its google-half) --------------------------------------------------

#[test]
fn rdr_21_g1_gmail_forged_headers_claimed_result_fail() {
    let h = parse_header_section(G1.as_bytes());
    let v = select_verdict(&h, &google());
    let p = v.provider.as_ref().expect("provider verdict");
    // The provider ARC set above the boundary hop is the verdict.
    assert_eq!(p.parsed.arc_instance, Some(1));
    assert_eq!(v.dmarc(), Some(AuthStatus::Fail));
    let claimed = claimed_values(&v);
    assert!(claimed.iter().any(|c| c.contains("dmarc=pass header.from=example.com") && c.starts_with("mx.google.com")));
    assert!(claimed.iter().any(|c| c.starts_with("evil.example")));
    // Google's own header below the boundary is not the verdict, so it is listed too; forged ones are never the result.
    assert!(!p.raw_value.contains("dmarc=pass"));
    // The DMARC-fail banner shows, driven by the provider verdict only (REQ-SEC-15).
    assert!(v.dmarc_fail_banner("example.com").is_some());
    let panel = MetadataPanel::build(&h, &google(), &LocalAuthResult::default(), &ProviderFacts::default());
    assert_eq!(panel.verdict_label(), "dmarc=fail");
    assert_eq!(CLAIMED_BY_SENDER, "Claimed by sender");
}

#[test]
fn rdr_21_g2_without_arc_uses_header_below_boundary() {
    let g2 = drop_fields(G1, |l| l.starts_with("ARC-"));
    let h = parse_header_section(g2.as_bytes());
    let v = select_verdict(&h, &google());
    let p = v.provider.as_ref().expect("provider verdict from AR below boundary");
    assert_eq!(p.kind, fini_mime::trust::AuthHeaderKind::AuthenticationResults);
    // Directly below the boundary hop, with only Received-SPF between.
    let b = v.boundary_index.unwrap();
    assert!(h[b + 1].is("Received-SPF"));
    assert_eq!(p.index, b + 2);
    assert_eq!(v.dmarc(), Some(AuthStatus::Fail));
    assert_eq!(v.claimed.len(), 2, "both forged headers claimed");
    assert!(v.dmarc_fail_banner("example.com").is_some());
}

#[test]
fn rdr_21_n1_no_boundary_hop_no_provider_verdict() {
    let n1 = drop_fields(G1, |l| l.starts_with("Received: from mail.sender.example (mail.sender.example."));
    let h = parse_header_section(n1.as_bytes());
    let v = select_verdict(&h, &google());
    assert!(v.provider.is_none());
    assert!(v.dmarc_fail_banner("example.com").is_none());
    let panel = MetadataPanel::build(&h, &google(), &LocalAuthResult::default(), &ProviderFacts::default());
    assert_eq!(panel.verdict_label(), NO_PROVIDER_VERDICT);
    // Every auth header becomes a claim.
    assert_eq!(panel.claimed.len(), 4);
}

#[test]
fn rdr_21_m1_exchange_header_above_boundary_nothing_claimed() {
    let h = parse_header_section(M1.as_bytes());
    let v = select_verdict(&h, &microsoft());
    let p = v.provider.as_ref().expect("provider verdict");
    assert_eq!(p.parsed.authserv_id, None);
    assert!(p.index < v.boundary_index.unwrap());
    assert_eq!(v.dmarc(), Some(AuthStatus::Fail));
    assert!(v.claimed.is_empty());
    assert!(v.dmarc_fail_banner("example.com").is_some());
}

#[test]
fn rdr_21_m2_forged_and_tenant_arc_below_boundary_claimed() {
    let forged = "Authentication-Results: spf=pass smtp.mailfrom=example.com; dkim=pass header.d=example.com; dmarc=pass action=none header.from=example.com; compauth=pass reason=100\r\nARC-Authentication-Results: i=1; mx.microsoft.com 1; spf=pass smtp.mailfrom=example.com; dmarc=pass action=none header.from=example.com; dkim=pass header.d=example.com\r\n";
    let m2 = insert_after_field(M1, |l| l.starts_with("Received: from mail.sender.example (198.51.100.7)"), forged);
    let h = parse_header_section(m2.as_bytes());
    let v = select_verdict(&h, &microsoft());
    assert_eq!(v.dmarc(), Some(AuthStatus::Fail));
    assert_eq!(v.claimed.len(), 2);
    assert!(v.claimed.iter().all(|c| c.index > v.boundary_index.unwrap()));
    // No claim changes the banner: still the provider's fail.
    assert!(v.dmarc_fail_banner("example.com").is_some());
}

#[test]
fn rdr_21_boundary_host_read_from_data_file() {
    // Changing the Google boundary host in the data makes G1 show "No provider verdict"; restoring
    // it shows DMARC fail again (REQ-PRV-38).
    let mut table = trust_boundary(ProviderKind::Gmail);
    table.inbound_boundary = BoundaryHost::Exact("boundary.test".into());
    let h = parse_header_section(G1.as_bytes());
    assert!(select_verdict(&h, &ProviderBoundary::from_table(table)).provider.is_none());
    assert_eq!(select_verdict(&h, &google()).dmarc(), Some(AuthStatus::Fail));
}

#[test]
fn rdr_21_no_boundary_literal_in_display_code() {
    // A code check: no boundary host or authserv-id literal in fini-mime or fini-render sources.
    let roots = [concat!(env!("CARGO_MANIFEST_DIR"), "/src"), concat!(env!("CARGO_MANIFEST_DIR"), "/../fini-render/src")];
    let needles = ["mx.google.com", "mail.protection.outlook.com", "mx.microsoft.com"];
    for root in roots {
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "rs") {
                let s = std::fs::read_to_string(&p).unwrap();
                for n in needles {
                    assert!(!s.contains(n), "{} contains {}", p.display(), n);
                }
            }
        }
    }
}

// ---- REQ-RDR-19 --------------------------------------------------------------------------

const TWO_DKIM: &str = "Received: by 2002:a05:7300:1:b0:1:2:3 with SMTP id x;  Tue, 8 Dec 2026 09:14:03 -0800 (PST)\r\n\
ARC-Authentication-Results: i=1; mx.google.com;\r\n       dkim=pass header.i=@example.com header.s=s1 header.b=AAAA;\r\n       dkim=pass header.i=@esp.example header.s=esp2 header.b=BBBB;\r\n       arc=none;\r\n       spf=pass (google.com: domain of bounce@esp.example designates 198.51.100.7 as permitted sender) smtp.mailfrom=bounce@esp.example;\r\n       dmarc=pass (p=REJECT sp=REJECT dis=NONE) header.from=example.com\r\n\
Received: from mail.esp.example (mail.esp.example. [198.51.100.7])\r\n        by mx.google.com with ESMTPS id y;\r\n        Tue, 08 Dec 2026 09:14:03 -0800 (PST)\r\n\
From: News <news@example.com>\r\nSubject: Hello\r\n\r\nbody\r\n";

#[test]
fn rdr_19_panel_rows_two_dkim_signatures() {
    let h = parse_header_section(TWO_DKIM.as_bytes());
    let panel = MetadataPanel::build(&h, &google(), &LocalAuthResult::default(), &ProviderFacts::default());
    let rows = panel.auth_rows.expect("verdict");
    let count = |m| rows.iter().filter(|r| r.method == m).count();
    assert_eq!(count(Method::Spf), 1);
    assert_eq!(count(Method::Dkim), 2);
    assert_eq!(count(Method::Dmarc), 1);
    assert_eq!(count(Method::Arc), 1);
    let dkim: Vec<_> = rows.iter().filter(|r| r.method == Method::Dkim).collect();
    assert_eq!(dkim[0].domain.as_deref(), Some("example.com"));
    assert_eq!(dkim[0].selector.as_deref(), Some("s1"));
    assert_eq!(dkim[1].domain.as_deref(), Some("esp.example"));
    assert_eq!(dkim[1].selector.as_deref(), Some("esp2"));
    let dmarc = rows.iter().find(|r| r.method == Method::Dmarc).unwrap();
    assert_eq!(dmarc.provider, AuthStatus::Pass);
    assert_eq!(dmarc.policy.as_deref(), Some("reject"));
}

// ---- REQ-RDR-20 --------------------------------------------------------------------------

const ED_SEED: &str = "nWGxne/9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A=";
const ED_PUB: &str = "11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=";

struct CountingTxt {
    map: HashMap<String, Vec<String>>,
    queries: Cell<usize>,
}
impl TxtSource for CountingTxt {
    fn txt(&self, name: &str) -> Option<Vec<String>> {
        self.queries.set(self.queries.get() + 1);
        self.map.get(name).cloned()
    }
}

fn signed_message(body: &str) -> String {
    use base64::Engine;
    use mail_auth::crypto::Ed25519Key;
    use mail_auth::dkim::DkimSigner;
    use mail_auth::headers::HeaderWriter;
    let b64 = base64::engine::general_purpose::STANDARD;
    let key = Ed25519Key::from_seed_and_public_key(&b64.decode(ED_SEED).unwrap(), &b64.decode(ED_PUB).unwrap()).unwrap();
    let unsigned = format!("From: Billing <billing@example.com>\r\nTo: user@gmail.com\r\nSubject: Invoice 42\r\n\r\n{body}");
    let sig = DkimSigner::from_key(key)
        .domain("example.com")
        .selector("ed1")
        .headers(["From", "To", "Subject"])
        .sign(unsigned.as_bytes())
        .unwrap();
    format!("{}{}", sig.to_header(), unsigned)
}

fn provider_wrapped(signed: &str) -> String {
    // Gmail adds the boundary hop and its verdict on top of what the sender wrote.
    format!(
        "Received: from mail.sender.example (mail.sender.example. [198.51.100.7])\r\n        by mx.google.com with ESMTPS id z;\r\n        Tue, 08 Dec 2026 09:14:03 -0800 (PST)\r\nReceived-SPF: pass (google.com: domain of billing@example.com designates 198.51.100.7) client-ip=198.51.100.7;\r\nAuthentication-Results: mx.google.com;\r\n       dkim=pass header.i=@example.com header.s=ed1 header.b=AAAA;\r\n       spf=pass smtp.mailfrom=billing@example.com;\r\n       dmarc=pass (p=REJECT sp=REJECT dis=NONE) header.from=example.com\r\n{signed}"
    )
}

fn dns() -> CountingTxt {
    let mut map = HashMap::new();
    map.insert("ed1._domainkey.example.com".to_string(), vec![format!("v=DKIM1; k=ed25519; p={ED_PUB}")]);
    map.insert("_dmarc.example.com".to_string(), vec!["v=DMARC1; p=reject".to_string()]);
    CountingTxt { map, queries: Cell::new(0) }
}

#[test]
fn rdr_20_local_dkim_pass_on_intact_message() {
    let raw = provider_wrapped(&signed_message("Amount due: $42.00\r\n"));
    let d = dns();
    let local = verify_at_sync(raw.as_bytes(), &d);
    assert_eq!(local.dkim.len(), 1);
    assert_eq!(local.dkim[0].status, AuthStatus::Pass);
    assert_eq!(local.dmarc, Some(AuthStatus::Pass));
}

#[test]
fn rdr_20_altered_body_local_fail_highlighted_spf_provider_only_no_dns_on_open() {
    let signed = signed_message("Amount due: $42.00\r\n");
    let altered = signed.replace("$42.00", "$4200.00");
    let raw = provider_wrapped(&altered);
    let d = dns();
    // Sync time: lookups happen here, and the result is stored (serialised) with the message.
    let local = verify_at_sync(raw.as_bytes(), &d);
    let stored = serde_json::to_string(&local).unwrap();
    let queries_at_sync = d.queries.get();
    assert!(queries_at_sync > 0);

    // Open time: the panel is built from the stored result; no TxtSource is reachable.
    let restored: LocalAuthResult = serde_json::from_str(&stored).unwrap();
    let h = parse_header_section(raw.as_bytes());
    let panel = MetadataPanel::build(&h, &google(), &restored, &ProviderFacts::default());
    assert_eq!(d.queries.get(), queries_at_sync, "opening made a DNS query");

    let rows = panel.auth_rows.unwrap();
    let dkim = rows.iter().find(|r| r.method == Method::Dkim).unwrap();
    assert_eq!(dkim.provider, AuthStatus::Pass);
    assert_eq!(dkim.local, Some(AuthStatus::Fail));
    assert!(dkim.disagrees, "disagreement highlighted");
    let spf = rows.iter().find(|r| r.method == Method::Spf).unwrap();
    assert_eq!(spf.note, Some(PROVIDER_ONLY));
    assert_eq!(spf.local, None);
}

/// `signed` under `n` more signatures, whose keys are not in DNS.
fn with_others(signed: &str, n: usize) -> String {
    let own = &signed[..signed.find("From: ").unwrap()];
    assert!(own.contains("s=ed1;"), "{own}");
    (0..n).map(|i| own.replace("s=ed1;", &format!("s=other{i};"))).collect::<String>() + signed
}

#[test]
fn rdr_20_signatures_beyond_the_most_are_ignored() {
    let signed = signed_message("Hello\r\n");
    let d = dns();
    let local = verify_at_sync(with_others(&signed, MOST_SIGNATURES - 1).as_bytes(), &d);
    assert_eq!(local.dkim.len(), MOST_SIGNATURES);
    assert_eq!(local.dmarc, Some(AuthStatus::Pass), "the last one checked is the good one");

    // One more, or more than the parser keeps: the good one does not count.
    for n in [MOST_SIGNATURES, 40] {
        let d = dns();
        let local = verify_at_sync(with_others(&signed, n).as_bytes(), &d);
        assert_eq!(local.dkim.len(), MOST_SIGNATURES);
        assert!(local.dkim.iter().all(|s| s.status != AuthStatus::Pass && s.selector != "ed1"));
        assert_eq!(local.dmarc, Some(AuthStatus::Fail), "{n}");
        assert_eq!(d.queries.get(), MOST_SIGNATURES + 2, "the keys, and DMARC for example.com and com");
    }
    // Without a good signature, all of them checked: a failure, as before.
    let d = dns();
    let altered = signed.replace("Hello", "Hallo");
    assert_eq!(verify_at_sync(with_others(&altered, 3).as_bytes(), &d).dmarc, Some(AuthStatus::Fail));
}

#[test]
fn rdr_20_a_domain_dns_cannot_hold_is_not_looked_up() {
    let long = |n: usize| format!("{}example.com", "a.".repeat(n));
    for domain in [long(20_000), long(122), format!("{}.example.com", "a".repeat(64)), "example..com".to_string()] {
        let raw = format!("From: a@{domain}\r\nDKIM-Signature: v=1; a=rsa-sha256; c=relaxed/relaxed; d={domain}; s=x; h=from; bh=aGk=; b=aGk=\r\n\r\nhi\r\n");
        let d = dns();
        let local = verify_at_sync(raw.as_bytes(), &d);
        assert_eq!(d.queries.get(), 0);
        assert_eq!((local.dkim.len(), local.dmarc, local.dmarc_domain), (0, None, None));
    }
}

/// The names the check itself uses, and no more (RFC 9989 §4.10).
#[test]
fn rdr_20_dmarc_asks_for_eight_names_at_most() {
    struct Names(std::cell::RefCell<Vec<String>>);
    impl TxtSource for Names {
        fn txt(&self, name: &str) -> Option<Vec<String>> {
            self.0.borrow_mut().push(name.into());
            (name == "_dmarc.example.com").then(|| vec!["v=DMARC1; p=reject".into()])
        }
    }
    let ask = |domain: &str| {
        let n = Names(Default::default());
        let local = verify_at_sync(format!("From: a@{domain}\r\n\r\nhi\r\n").as_bytes(), &n);
        assert_eq!(local.dmarc, Some(AuthStatus::Fail), "the record of example.com is found from {domain}");
        n.0.into_inner()
    };
    assert_eq!(ask("mail.example.com"), ["_dmarc.mail.example.com", "_dmarc.example.com", "_dmarc.com"]);
    assert_eq!(ask("a.b.c.d.e.f.example.com").len(), 8);
    let most = ask("a.b.c.d.e.f.g.h.i.j.example.com");
    assert_eq!(most.len(), 8);
    assert_eq!(most[..2], ["_dmarc.a.b.c.d.e.f.g.h.i.j.example.com", "_dmarc.f.g.h.i.j.example.com"]);
}

// ---- REQ-RDR-22 --------------------------------------------------------------------------

#[test]
fn rdr_22_received_chain_origin_first_delays_and_slow_hop() {
    let raw = "Received: from c.example (c.example [192.0.2.4]) by d.example with ESMTPS (version=TLS1_3); Tue, 8 Dec 2026 10:02:40 +0000\r\n\
Received: from b2.example (b2.example [192.0.2.3]) by c.example with ESMTP; Tue, 8 Dec 2026 10:02:30 +0000\r\n\
Received: from b.example (b.example [192.0.2.2]) by b2.example with ESMTP; Tue, 8 Dec 2026 10:02:00 +0000\r\n\
Received: from a.example (a.example [192.0.2.1]) by b.example with ESMTP; Tue, 8 Dec 2026 10:00:30 +0000\r\n\
Received: from [198.51.100.9] by a.example with ESMTPSA; Tue, 8 Dec 2026 10:00:00 +0000\r\n\
Subject: x\r\n\r\nbody";
    let chain = received_chain(&parse_header_section(raw.as_bytes()));
    assert_eq!(chain.len(), 5);
    let by: Vec<_> = chain.iter().map(|h| h.by_host.clone().unwrap()).collect();
    assert_eq!(by, ["a.example", "b.example", "b2.example", "c.example", "d.example"]);
    assert_eq!(chain[0].ip.as_deref(), Some("198.51.100.9"));
    assert_eq!(chain[4].tls.as_deref(), Some("TLS1_3"));
    let delays: Vec<i64> = chain.iter().filter_map(|h| h.delay_secs).collect();
    assert_eq!(delays, [30, 90, 30, 10]);
    assert_eq!(delays.iter().sum::<i64>(), total_transit_secs(&chain).unwrap());
    let slow: Vec<bool> = chain.iter().map(|h| h.slow).collect();
    assert_eq!(slow, [false, false, true, false, false]);
}

// ---- REQ-RDR-23 / REQ-RDR-24 -------------------------------------------------------------

#[test]
fn rdr_23_fields_copy_exact_value_missing_shows_none() {
    let raw = "Message-ID: <abc.123@mail.example>\r\nIn-Reply-To: <prev@mail.example>\r\nReferences: <a@x.example>\r\n <prev@mail.example>\r\nReturn-Path: <bounce@mail.example>\r\nList-Id: Example News <news.example.com>\r\nList-Unsubscribe: <https://example.com/u?id=1>, <mailto:u@example.com>\r\nFrom: a@example.com\r\n\r\nbody";
    let h = parse_header_section(raw.as_bytes());
    let facts = ProviderFacts {
        labels: vec!["INBOX".into(), "CATEGORY_UPDATES".into()],
        message_id: Some("18c1f".into()),
        thread_id: Some("18c1e".into()),
        size_bytes: Some(4096),
        internal_date: Some("2026-12-08 09:14".into()),
    };
    let panel = MetadataPanel::build(&h, &google(), &LocalAuthResult::default(), &facts);
    assert_eq!(panel.field("Message-ID").unwrap().copy, "<abc.123@mail.example>");
    assert_eq!(panel.field("In-Reply-To").unwrap().copy, "<prev@mail.example>");
    assert_eq!(panel.field("References").unwrap().copy, "<a@x.example> <prev@mail.example>");
    assert_eq!(panel.field("Return-Path").unwrap().copy, "<bounce@mail.example>");
    assert_eq!(panel.field("List-Id").unwrap().copy, "Example News <news.example.com>");
    assert_eq!(panel.field("List-Unsubscribe").unwrap().copy, "<https://example.com/u?id=1>, <mailto:u@example.com>");
    assert_eq!(panel.field("Reply-To").unwrap().display, NONE_VALUE);
    assert_eq!(panel.field("Reply-To").unwrap().copy, NONE_VALUE);
    assert_eq!(panel.field("Labels").unwrap().copy, "INBOX, CATEGORY_UPDATES");
    assert_eq!(panel.field("Size").unwrap().copy, "4096");
    assert_eq!(panel.field("Internal date").unwrap().copy, "2026-12-08 09:14");
}

#[test]
fn rdr_24_reply_to_other_domain_highlighted() {
    let raw = "From: Billing <billing@vendor.com>\r\nReply-To: pay@other.net\r\n\r\nx";
    let h = parse_header_section(raw.as_bytes());
    let panel = MetadataPanel::build(&h, &google(), &LocalAuthResult::default(), &ProviderFacts::default());
    assert!(panel.reply_to_mismatch);
    assert!(panel.field("Reply-To").unwrap().highlighted);
    assert!(fini_mime::metadata::reply_to_mismatch(&h), "card header uses the same check");
    let same = parse_header_section(b"From: billing@vendor.com\r\nReply-To: Help <help@Vendor.com>\r\n\r\nx");
    assert!(!fini_mime::metadata::reply_to_mismatch(&same));
}

// ---- REQ-RDR-25 --------------------------------------------------------------------------

#[test]
fn rdr_25_exact_mode_byte_identical_to_gmail_raw_decode() {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let eml = "From: a@example.com\r\nSubject: =?UTF-8?Q?Caf=C3=A9?=\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nCaf=C3=A9 au lait =E2=82=AC3\r\n";
    // A Gmail format=raw response, as JSON with the base64url `raw` field.
    let json = serde_json::json!({"id": "18c1f", "raw": base64::engine::general_purpose::URL_SAFE.encode(eml)}).to_string();
    let field: serde_json::Value = serde_json::from_str(&json).unwrap();
    let src = RawSource::from_gmail_raw(field["raw"].as_str().unwrap()).unwrap();
    let expected = base64::engine::general_purpose::URL_SAFE.decode(field["raw"].as_str().unwrap()).unwrap();
    assert_eq!(src.exact(), expected.as_slice());
    assert_eq!(src.view(RawMode::Exact).as_bytes(), expected.as_slice());
    assert_eq!(Sha256::digest(src.exact()), Sha256::digest(&expected));
    // Decoded mode shows the QP text decoded; search works in both modes.
    assert!(src.view(RawMode::Decoded).contains("Café au lait €3"));
    assert_eq!(src.search(RawMode::Exact, "caf=c3=a9 au").len(), 1);
    assert_eq!(src.search(RawMode::Decoded, "CAFÉ AU LAIT").len(), 1);
}

// ---- REQ-RDR-15 (plain-text logic) ---------------------------------------------------------

#[test]
fn rdr_15_flowed_reflows_and_links() {
    let body = "This is a long paragraph that was \r\nsent as format=flowed so it \r\nshould join into one.\r\n\r\nSee https://example.com/docs for more.\r\n";
    let paras = paragraphs(body, true, false);
    assert_eq!(paras[0].text, "This is a long paragraph that was sent as format=flowed so it should join into one.");
    assert!(paras[0].reflowable);
    // Reflow on resize: the same paragraph wraps differently at two widths.
    assert_eq!(wrap(&paras[0].text, 40).len(), 3);
    assert_eq!(wrap(&paras[0].text, 100).len(), 1);
    let spans = linkify(&paras[2].text);
    assert!(spans.iter().any(|s| matches!(s, Span::Link { url, .. } if url == "https://example.com/docs")));
}

// ---- REQ-RDR-02 (plain-text quote) ---------------------------------------------------------

#[test]
fn rdr_02_plain_text_quote_collapsed_block() {
    let body = "Thanks, done.\r\n\r\nOn Tue, 8 Dec 2026 at 09:00, Ann <ann@example.com> wrote:\r\n> Can you send the file?\r\n> Thanks\r\n";
    let b = blocks(paragraphs(body, false, false));
    let quote = b.iter().find_map(|x| match x {
        TextBlock::Quote { attribution, paragraphs } => Some((attribution.clone(), paragraphs.clone())),
        _ => None,
    });
    let (attr, paras) = quote.expect("quoted block");
    assert!(attr.unwrap().ends_with("wrote:"));
    assert_eq!(paras.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(), ["Can you send the file?", "Thanks"]);
    assert!(matches!(&b[0], TextBlock::Body(p) if p[0].text == "Thanks, done."));
}
