//! Classification pipeline tests: REQ-TRI-07, 09, 10, 11, 33, 41.

mod common;
use common::*;
use fini_core::{AccountId, Label, MailClass};
use fini_rules::*;

use MailClass::{Critical as C, Important as I, Marketing as M, Notification as N};
use Stage as S;

fn from_rule(id: &str, pattern: &str, class: MailClass) -> UserRule {
    UserRule::class_rule(id, vec![Condition::From { pattern: pattern.into() }], class)
}

/// The rule set and memory the 100-fixture suite runs against.
fn test_pipeline() -> Pipeline {
    let rules = vec![
        // GitHub → Notifications, scoped to the work account so the pack
        // stage can be exercised on the main account.
        UserRule::class_rule(
            "gh-work",
            vec![Condition::Account { account: "acct-work".into() }, Condition::From { pattern: "*@github.com".into() }],
            N,
        ),
        UserRule::class_rule("ci-list", vec![Condition::Header { name: "List-Id".into(), contains: Some("ci.example".into()), regex: None }], N),
        from_rule("client-a", "*@client-a.example", I),
        UserRule::class_rule("newsletter-subject", vec![Condition::Subject { regex: r"^\[newsletter\]".into() }], M),
        UserRule::class_rule(
            "client-alias",
            vec![Condition::Account { account: "acct-client".into() }, Condition::To { pattern: "*@deverge.example".into() }],
            I,
        ),
        UserRule::class_rule("mailchimp", vec![Condition::Header { name: "X-Mailer".into(), contains: Some("mailchimp".into()), regex: None }], M),
        // Opted in to critical mail: wins over the Stripe detector.
        UserRule { applies_to_critical: true, ..from_rule("stripe-optin", "*@stripe.com", N) },
        // Actions only (no class): labels and stops.
        UserRule {
            actions: vec![RuleAction::AddLabel { label: "fini/receipts".into() }],
            ..UserRule { class: None, ..UserRule::class_rule("receipts", vec![Condition::Subject { regex: "receipt".into() }], N) }
        },
    ];
    let acct = AccountId::new("acct");
    let mut memory = SenderMemory::default();
    memory.remember(&acct, SenderKey::Address("news@substack.example".into()), M);
    memory.remember(&acct, SenderKey::ListId("weekly.list.example".into()), N);
    memory.remember(&acct, SenderKey::Address("ceo@bigco.example".into()), C);
    memory.remember(&acct, SenderKey::Address("no-reply@accounts.google.com".into()), N);
    memory.remember(&acct, SenderKey::Address("dse@docusign.net".into()), M);
    memory.remember(&acct, SenderKey::Address("partner@friend.example".into()), I);
    memory.remember(&acct, SenderKey::Address("deals@shop.example".into()), M);
    Pipeline::new(&rules, memory, PackSet::shipped()).unwrap()
}

fn screened() -> ClassifyContext {
    ClassifyContext { thread_override: None, screened_in: true, screener_on: true }
}
fn overridden(c: MailClass) -> ClassifyContext {
    ClassifyContext { thread_override: Some(c), ..screened() }
}
fn first_time() -> ClassifyContext {
    ClassifyContext { thread_override: None, screened_in: false, screener_on: true }
}
fn screener_off() -> ClassifyContext {
    ClassifyContext { thread_override: None, screened_in: false, screener_on: false }
}

struct Case {
    item: MailItem,
    ctx: ClassifyContext,
    class: MailClass,
    stage: Stage,
    /// An authenticated detector overrode a rule or sender memory.
    detector_override: bool,
}

fn case(item: MailItem, ctx: ClassifyContext, class: MailClass, stage: Stage) -> Case {
    Case { item, ctx, class, stage, detector_override: false }
}
fn over(item: MailItem, ctx: ClassifyContext) -> Case {
    Case { item, ctx, class: C, stage: S::CriticalDetector, detector_override: true }
}

fn google_alert() -> MailItem {
    mail("Google", "no-reply@accounts.google.com", "Security alert: new sign-in on Windows").dkim("accounts.google.com")
}
fn gh(reason: &str, subject: &str) -> MailItem {
    mail("GitHub", "notifications@github.com", subject).h("X-GitHub-Reason", reason).h("List-Id", "acme/api <api.acme.github.com>").dkim("github.com")
}

#[allow(clippy::vec_init_then_push)]
fn hundred_cases() -> Vec<Case> {
    let mut v = vec![];

    // ── Stage 1: thread override wins over everything (12) ──
    v.push(case(google_alert(), overridden(N), N, S::UserOverride));
    v.push(case(gh("ci_activity", "Run failed: CI"), overridden(I), I, S::UserOverride));
    v.push(case(mail("Jane", "jane@client-a.example", "Lunch?"), overridden(M), M, S::UserOverride));
    v.push(case(mail("News", "news@substack.example", "Issue 41"), overridden(I), I, S::UserOverride));
    v.push(case(mail("DocuSign", "dse@docusign.net", "Please DocuSign: MSA").dkim("docusign.net"), overridden(I), I, S::UserOverride));
    v.push(case(mail("Shop", "deals@shop.example", "50% off").cat("PROMOTIONS"), overridden(C), C, S::UserOverride));
    v.push(case(mail("Bob", "bob@person.example", "hi"), overridden(N), N, S::UserOverride));
    v.push(case(mail("CI", "ci@build.example", "green").h("List-Id", "<ci.example.org>"), overridden(C), C, S::UserOverride));
    v.push(case(mail("Vercel", "notifications@vercel.com", "Deployment failed").dkim("vercel.com"), overridden(M), M, S::UserOverride));
    v.push(case(mail("x", "noreply@x.example", "auto").h("Auto-Submitted", "auto-generated"), overridden(I), I, S::UserOverride));
    v.push(case(mail("Stranger", "stranger@new.example", "hello"), ClassifyContext { thread_override: Some(I), ..first_time() }, I, S::UserOverride));
    v.push(case(mail("ATO", "noreply@ato.gov.au", "Notice of assessment").dkim("ato.gov.au"), overridden(N), N, S::UserOverride));

    // ── Stage 2: user rules (14) ──
    v.push(case(gh("ci_activity", "Run failed: CI").account("acct-work"), screened(), N, S::UserRule));
    v.push(case(gh("review_requested", "Review requested #812").account("acct-work"), screened(), N, S::UserRule));
    v.push(case(mail("CI", "builds@jenkins.example", "Build 44 ok").h("List-Id", "Builds <builds.ci.example.net>"), screened(), N, S::UserRule));
    v.push(case(mail("CI", "bot@ci.example", "nightly").h("List-Id", "<nightly.ci.example>"), screened(), N, S::UserRule));
    v.push(case(mail("Jane", "jane@client-a.example", "Contract draft"), screened(), I, S::UserRule));
    v.push(case(mail("Ops", "ops@client-a.example", "Weekly report").h("List-Id", "<ops.client-a.example>"), screened(), I, S::UserRule));
    v.push(case(mail("Blog", "blog@vendor.example", "[newsletter] December"), screened(), M, S::UserRule));
    v.push(case(mail("Blog", "hello@other.example", "[Newsletter] Edition 12").h("List-Unsubscribe", "<mailto:u@x>"), screened(), M, S::UserRule));
    v.push(case(mail("Sam", "sam@client.example", "Q").account("acct-client").to("patrick@deverge.example"), screened(), I, S::UserRule));
    v.push(case(mail("Lee", "lee@client.example", "R").account("acct-client").to("pd@deverge.example"), first_time(), I, S::UserRule));
    v.push(case(mail("Promo", "promo@store.example", "Sale").h("X-Mailer", "Mailchimp Mailer"), screened(), M, S::UserRule));
    v.push(case(mail("Promo", "info@brand.example", "Launch").h("X-Mailer", "MailChimp/1.0").cat("UPDATES"), screened(), M, S::UserRule));
    // Opted-in rule beats an authenticated Stripe detector (D17 exception).
    v.push(case(mail("Stripe", "notifications@stripe.com", "Payment failed for Acme").dkim("stripe.com"), screened(), N, S::UserRule));
    v.push(case(mail("Stripe", "support@stripe.com", "Action required: verify your business").dkim("stripe.com"), screened(), N, S::UserRule));

    // ── Stage 3: sender memory (12) ──
    v.push(case(mail("News", "news@substack.example", "Issue 42"), screened(), M, S::SenderMemory));
    v.push(case(mail("News", "News@Substack.example", "Issue 43").h("List-Unsubscribe", "<x>"), screened(), M, S::SenderMemory));
    v.push(case(mail("W", "editor@weekly.example", "This week").h("List-Id", "Weekly <weekly.list.example>"), screened(), N, S::SenderMemory));
    v.push(case(mail("W", "other@weekly.example", "Last week").h("List-Id", "<weekly.list.example>").h("Precedence", "bulk"), screened(), N, S::SenderMemory));
    v.push(case(mail("CEO", "ceo@bigco.example", "Board pack"), screened(), C, S::SenderMemory));
    v.push(case(mail("CEO", "ceo@bigco.example", "re: board pack"), first_time(), C, S::SenderMemory));
    v.push(case(mail("P", "partner@friend.example", "Weekend").h("Precedence", "bulk"), screened(), I, S::SenderMemory));
    v.push(case(mail("P", "partner@friend.example", "Photos").cat("SOCIAL"), screened(), I, S::SenderMemory));
    v.push(case(mail("Deals", "deals@shop.example", "Hello"), screened(), M, S::SenderMemory));
    v.push(case(mail("Deals", "deals@shop.example", "Your order"), first_time(), M, S::SenderMemory));
    // Unauthenticated Google lookalike from remembered address: memory wins
    // (only authenticated detectors outrank memory).
    v.push(case(mail("Google", "no-reply@accounts.google.com", "Security alert"), screened(), N, S::SenderMemory));
    v.push(case(mail("DocuSign", "dse@docusign.net", "Please DocuSign: NDA"), screened(), M, S::SenderMemory));

    // ── Stage 4: critical detectors (20; 7 override a rule or memory) ──
    v.push(over(google_alert(), screened())); // memory says Notifications
    v.push(over(mail("DocuSign", "dse@docusign.net", "Please DocuSign: Services Agreement").dkim("docusign.net"), screened())); // memory says Marketing
    v.push(over(gh("security_alert", "[acme/api] Dependabot alert: lodash").account("acct-work"), screened())); // rule gh-work
    v.push(over(mail("GitHub", "noreply@github.com", "[GitHub] A new SSH key was added").dkim("github.com").account("acct-work"), screened())); // rule gh-work
    v.push(over(mail("GitHub", "noreply@github.com", "[GitHub] Please verify your device").dkim("github.com").account("acct-work"), first_time())); // rule gh-work
    v.push(over(
        mail("Google", "no-reply@accounts.google.com", "Critical security alert").dkim("google.com").h("List-Id", "<alerts.ci.example>"),
        screened(),
    )); // rule ci-list
    v.push(over(mail("DocuSign", "dse@docusign.net", "Review and sign: SOW").dkim("docusign.net").h("X-Mailer", "Mailchimp"), screened())); // rule mailchimp + memory
    v.push(case(mail("Xero", "billing@xero.com", "Your Xero payment has failed").dkim("xero.com"), first_time(), C, S::CriticalDetector));
    v.push(case(mail("ATO", "noreply@ato.gov.au", "Notice of assessment available").dkim("ato.gov.au"), first_time(), C, S::CriticalDetector));
    v.push(case(mail("Microsoft", "account-security-noreply@accountprotection.microsoft.com", "Microsoft account unusual sign-in activity").dkim("accountprotection.microsoft.com"), screened(), C, S::CriticalDetector));
    v.push(case(mail("Apple", "noreply@id.apple.com", "Your Apple Account was used to sign in to iCloud").dkim("id.apple.com"), screened(), C, S::CriticalDetector));
    v.push(case(mail("AWS", "aws-billing@amazon.com", "Action required: payment declined").dkim("amazon.com"), screened(), C, S::CriticalDetector));
    v.push(case(mail("PayPal", "service@paypal.com.au", "Your account access has been limited").dkim("paypal.com.au"), screened(), C, S::CriticalDetector));
    v.push(case(mail("Adobe Sign", "adobesign@adobesign.com", "Signature requested on \"Lease\"").dkim("adobesign.com"), first_time(), C, S::CriticalDetector));
    v.push(case(mail("Vercel", "billing@vercel.com", "Payment failed for team Deverge").dkim("vercel.com"), screened(), C, S::CriticalDetector));
    v.push(case(mail("myGov", "noreply@my.gov.au", "You have a new message in your myGov inbox").dkim("my.gov.au"), screened(), C, S::CriticalDetector));
    // Unauthenticated matches: Important with the lookalike flag.
    v.push(case(mail("Google", "security-noreply@google.com", "Security alert: new sign-in"), screened(), I, S::CriticalDetector));
    v.push(case(mail("DocuSign", "dse@docusign-mail.example", "Please DocuSign: Invoice 993").dkim("docusign-mail.example"), first_time(), I, S::CriticalDetector));
    v.push(case(mail("PayPal Support", "service@paypa1-secure.example", "Your account has been limited"), screened(), I, S::CriticalDetector));
    v.push(case(mail("Stripe", "notifications@stripe.example", "Payout failed"), first_time(), I, S::CriticalDetector));

    // ── Stage 5: notification packs (14) ──
    v.push(case(gh("review_requested", "[acme/api] Review requested #812"), first_time(), I, S::NotificationPack));
    v.push(case(gh("assign", "[acme/api] You were assigned #77"), screened(), I, S::NotificationPack));
    v.push(case(gh("mention", "[acme/api] @patrick mentioned you"), screened(), I, S::NotificationPack));
    v.push(case(gh("ci_activity", "[acme/api] Run failed: CI - main"), first_time(), N, S::NotificationPack));
    v.push(case(gh("push", "[acme/api] 3 new commits"), screened(), N, S::NotificationPack));
    v.push(case(gh("subscribed", "[acme/api] Release v2.1"), screened(), N, S::NotificationPack));
    v.push(case(mail("Vercel", "notifications@vercel.com", "Failed production deployment on deverge-site").dkim("vercel.com"), first_time(), I, S::NotificationPack));
    v.push(case(mail("Vercel", "notifications@vercel.com", "Deployed deverge-site to production").dkim("vercel.com"), first_time(), N, S::NotificationPack));
    v.push(case(mail("Netlify", "team@netlify.com", "Deploy failed for blog").dkim("netlify.com"), screened(), I, S::NotificationPack));
    v.push(case(mail("Linear", "notifications@linear.app", "DEV-512 assigned to you"), first_time(), I, S::NotificationPack));
    v.push(case(mail("Linear", "notifications@linear.app", "DEV-512 status changed"), screened(), N, S::NotificationPack));
    v.push(case(mail("Google Calendar", "calendar-notification@google.com", "Invitation: Sprint review @ Thu").dkim("google.com"), first_time(), I, S::NotificationPack));
    v.push(case(mail("Xero", "messaging-service@post.xero.com", "Invoice INV-0042 from Acme Supplies").dkim("post.xero.com"), first_time(), I, S::NotificationPack));
    v.push(case(mail("Jira", "jira@deverge.atlassian.net", "[JIRA] (OPS-12) status changed to Done"), screened(), N, S::NotificationPack));

    // ── Stage 6: agent input label ai/class/* (8) ──
    let ai = |c: &str| Label::Ai(format!("class/{c}"));
    v.push(case(mail("Vendor", "accounts@vendor.example", "Your invoice").label(ai("important")), first_time(), I, S::Agent));
    v.push(case(mail("Bob", "bob@person.example", "deal").label(ai("marketing")), screened(), M, S::Agent));
    v.push(case(mail("x", "noreply@x.example", "auto").h("Auto-Submitted", "auto-generated").label(ai("critical")), screened(), C, S::Agent));
    v.push(case(gh("ci_activity", "Run failed").label(ai("critical")), screened(), C, S::Agent)); // raise over stage 5
    v.push(case(gh("ci_activity", "Run failed again").label(ai("important")), screened(), I, S::Agent)); // raise over stage 5
    v.push(case(gh("review_requested", "Review").label(ai("marketing")), screened(), I, S::NotificationPack)); // cannot lower stage 5
    v.push(case(google_alert().label(ai("marketing")), screened(), C, S::CriticalDetector)); // cannot lower stage 4
    v.push(case(mail("Jane", "jane@client-a.example", "fyi").label(ai("notification")), screened(), I, S::UserRule)); // cannot lower stage 2

    // ── Stage 7: header heuristics (12) ──
    v.push(case(mail("Shop", "hi@shop2.example", "Sale").h("List-Unsubscribe", "<mailto:u@shop2>").h("Precedence", "bulk"), screened(), M, S::HeaderHeuristic));
    v.push(case(mail("Shop", "hi@shop3.example", "New arrivals").cat("PROMOTIONS"), screened(), M, S::HeaderHeuristic));
    v.push(case(mail("Shop", "hi@shop4.example", "Back in stock").cat("PROMOTIONS").h("List-Id", "<x.shop4>"), first_time(), M, S::HeaderHeuristic));
    v.push(case(mail("Bot", "bot@svc.example", "Job done").h("Auto-Submitted", "auto-generated"), screened(), N, S::HeaderHeuristic));
    v.push(case(mail("Bot", "bot@svc2.example", "Out of office").h("Auto-Submitted", "auto-replied"), screened(), N, S::HeaderHeuristic));
    v.push(case(mail("List", "dev@lists.example", "Re: RFC").h("List-Id", "Dev <dev.lists.example>"), screened(), N, S::HeaderHeuristic));
    v.push(case(mail("List", "users@lists2.example", "digest").h("Precedence", "list"), screened(), N, S::HeaderHeuristic));
    v.push(case(mail("Bank", "alerts@bank.example", "Statement ready").cat("UPDATES"), screened(), N, S::HeaderHeuristic));
    v.push(case(mail("Social", "notify@social.example", "New follower").cat("SOCIAL"), first_time(), N, S::HeaderHeuristic));
    v.push(case(mail("Forum", "forum@board.example", "New reply").cat("FORUMS"), screened(), N, S::HeaderHeuristic));
    v.push(case(mail("Svc", "noreply@svc3.example", "Your code"), screened(), N, S::HeaderHeuristic));
    v.push(case(mail("Svc", "do-not-reply@svc4.example", "Reminder"), screened(), N, S::HeaderHeuristic));

    // ── Stage 8: default (8) ──
    v.push(case(mail("Alice", "alice@person.example", "Coffee next week?"), screened(), I, S::Default));
    v.push(case(mail("Carol", "carol@person.example", "Quote"), screener_off(), I, S::Default));
    v.push(case(mail("Dan", "dan@new.example", "Intro"), first_time(), N, S::Default));
    v.push(case(mail("Erin", "erin@new.example", "Hi").label(Label::Important), first_time(), I, S::Default));
    v.push(case(mail("Feed", "feed@blog.example", "Post").h("List-Unsubscribe", "<x>"), screened(), N, S::Default));
    v.push(case(mail("Gus", "gus@person.example", "Re: plans"), screened(), I, S::Default));
    v.push(case(mail("Hal", "hal@new.example", "Partnership"), screener_off(), I, S::Default));
    v.push(case(mail("Ivy", "ivy@new.example", "Question").h("List-Unsubscribe", "<x>").label(Label::Important), first_time(), I, S::Default));

    v
}

#[test]
fn tri_07_hundred_fixtures_each_decided_by_their_stage() {
    let p = test_pipeline();
    let cases = hundred_cases();
    assert_eq!(cases.len(), 100);
    let mut overrides = 0;
    let mut per_stage = std::collections::BTreeMap::new();
    for (i, c) in cases.iter().enumerate() {
        let got = p.classify(&c.item, &c.ctx);
        assert_eq!(
            (got.class, got.stage),
            (c.class, c.stage),
            "fixture {i} ({:?}: {}) → {}",
            c.item.from_email(),
            c.item.message.subject,
            got.reason
        );
        *per_stage.entry(got.stage).or_insert(0) += 1;
        if c.detector_override {
            assert!(got.overridden.is_some(), "fixture {i} should record the overridden rule or memory: {}", got.reason);
            overrides += 1;
        }
    }
    assert!(overrides >= 5, "only {overrides} detector-override fixtures");
    // every stage is exercised
    assert_eq!(per_stage.len(), 8, "{per_stage:?}");
}

#[test]
fn tri_07_rule_actions_collected_in_same_pass() {
    let p = test_pipeline();
    let got = p.classify(&mail("Shop", "orders@shop9.example", "Your receipt #1"), &screened());
    assert_eq!(got.actions, vec![RuleAction::AddLabel { label: "fini/receipts".into() }]);
    assert!(got.matched_rules.contains(&"receipts".to_string()));
    // a classless rule does not decide the class
    assert_eq!(got.stage, S::Default);
}

#[test]
fn tri_09_header_heuristics_each_header_alone() {
    let p = Pipeline::default();
    let cases: Vec<(MailItem, MailClass)> = vec![
        (mail("", "a@h1.example", "x").h("List-Unsubscribe", "<mailto:u@x>").h("Precedence", "bulk"), M),
        (mail("", "a@h2.example", "x").h("Auto-Submitted", "auto-generated"), N),
        (mail("", "a@h3.example", "x").h("List-Id", "<l.example>"), N),
        (mail("", "a@h4.example", "x").h("Precedence", "list"), N),
        (mail("", "a@h5.example", "x").cat("PROMOTIONS"), M),
        (mail("", "a@h6.example", "x").cat("UPDATES"), N),
        (mail("", "a@h7.example", "x").cat("SOCIAL"), N),
        (mail("", "a@h8.example", "x").cat("FORUMS"), N),
        (mail("", "noreply@h9.example", "x"), N),
        (mail("", "no-reply@h10.example", "x"), N),
        (mail("", "no_reply@h11.example", "x"), N),
        (mail("", "donotreply@h12.example", "x"), N),
    ];
    for (it, want) in cases {
        let got = p.classify(&it, &screened());
        assert_eq!((got.class, got.stage), (want, S::HeaderHeuristic), "{:?} {:?}", it.headers, it.message.labels);
    }
    // Auto-Submitted: no is not automatic mail; plain mail falls to stage 8.
    let got = p.classify(&mail("", "a@h13.example", "x").h("Auto-Submitted", "no"), &screened());
    assert_eq!(got.stage, S::Default);
}

#[test]
fn tri_10_packs_dir_has_a_file_per_service_and_new_pack_reclassifies_without_rebuild() {
    let packs_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packs");
    for svc in ["github", "google", "microsoft", "apple", "stripe", "xero", "docusign", "vercel", "ato"] {
        assert!(packs_dir.join(format!("{svc}.toml")).is_file(), "missing pack file {svc}.toml");
    }
    // The embedded list matches the directory exactly.
    let mut on_disk: Vec<String> =
        std::fs::read_dir(&packs_dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    on_disk.sort();
    let embedded: Vec<String> = fini_rules::pack::SHIPPED_PACKS.iter().map(|(n, _)| n.to_string()).collect();
    assert_eq!(on_disk, embedded);

    // A user packs directory: install the shipped packs, then add a pack.
    let dir = tempfile::tempdir().unwrap();
    PackSet::install_shipped(dir.path()).unwrap();
    let fixture = mail("Acme Bank", "alerts@acmebank.example", "Payment overdue on account 1234").dkim("acmebank.example");
    let before = Pipeline::new(&[], SenderMemory::default(), PackSet::load_dir(dir.path()).unwrap()).unwrap();
    let ctx = screened();
    assert_ne!(before.classify(&fixture, &ctx).class, C);
    let ci_fixture = mail("Builder", "ci@builder.example", "Build #9 passed").h("X-Builder-Event", "build");
    assert_eq!(before.classify(&ci_fixture, &ctx).stage, S::Default);

    std::fs::write(
        dir.path().join("acmebank.toml"),
        r#"service = "Acme Bank"
[[detector]]
name = "Acme Bank payment problem"
sender_domains = ["acmebank.example"]
claims = ["Acme Bank"]
subject = "(?i)overdue|payment failed"

[[notification]]
name = "Builder events"
from_domains = ["builder.example"]
headers = [{ name = "X-Builder-Event" }]
class = "notification"
"#,
    )
    .unwrap();
    let after = Pipeline::new(&[], SenderMemory::default(), PackSet::load_dir(dir.path()).unwrap()).unwrap();
    let got = after.classify(&fixture, &ctx);
    assert_eq!((got.class, got.stage), (C, S::CriticalDetector), "{}", got.reason);
    let got = after.classify(&ci_fixture, &ctx);
    assert_eq!((got.class, got.stage), (N, S::NotificationPack));
    // A user edit to an installed file is kept on reinstall.
    std::fs::write(dir.path().join("github.toml"), "service = \"GitHub (edited)\"\n").unwrap();
    PackSet::install_shipped(dir.path()).unwrap();
    assert!(std::fs::read_to_string(dir.path().join("github.toml")).unwrap().contains("edited"));
}

#[test]
fn tri_11_detector_counts_only_with_aligned_dkim() {
    let p = Pipeline::shipped();
    let signed = mail("Google", "no-reply@accounts.google.com", "Security alert: New sign-in on Windows").dkim("accounts.google.com");
    let got = p.classify(&signed, &screened());
    assert_eq!((got.class, got.stage, got.auth_warning), (C, S::CriticalDetector, false));

    let mut stripped = signed.clone();
    stripped.auth = AuthResults::default();
    let got = p.classify(&stripped, &screened());
    assert_eq!((got.class, got.auth_warning), (I, true));
    assert!(got.reason.starts_with(LOOKALIKE_WARNING), "{}", got.reason);

    // A passing signature from an unaligned domain does not count either.
    let mut unaligned = signed.clone();
    unaligned.auth = AuthResults::dkim_pass("mailer.example");
    let got = p.classify(&unaligned, &screened());
    assert_eq!((got.class, got.auth_warning), (I, true));
}

#[test]
fn tri_41_authenticated_detector_overrides_rule_unless_rule_opts_in() {
    let rule = from_rule("gh", "*@github.com", N);
    let alert = mail("GitHub", "noreply@github.com", "[acme/api] Dependabot alert: critical vulnerability in openssl")
        .h("X-GitHub-Reason", "security_alert")
        .dkim("github.com");
    let p = Pipeline::new(std::slice::from_ref(&rule), SenderMemory::default(), PackSet::shipped()).unwrap();
    let got = p.classify(&alert, &screened());
    assert_eq!((got.class, got.stage), (C, S::CriticalDetector));
    assert!(got.reason.contains("overrode rule 'from: *@github.com → Notifications'"), "{}", got.reason);
    assert_eq!(got.overridden.as_deref(), Some("rule 'from: *@github.com → Notifications'"));

    let opted = UserRule { applies_to_critical: true, ..rule };
    let p = Pipeline::new(&[opted], SenderMemory::default(), PackSet::shipped()).unwrap();
    let got = p.classify(&alert, &screened());
    assert_eq!((got.class, got.stage), (N, S::UserRule));

    // Sender memory has no opt-in: the detector always wins.
    let mut memory = SenderMemory::default();
    memory.remember(&AccountId::new("acct"), SenderKey::Address("noreply@github.com".into()), M);
    let p = Pipeline::new(&[], memory, PackSet::shipped()).unwrap();
    let got = p.classify(&alert, &screened());
    assert_eq!(got.class, C);
    assert!(got.reason.contains("overrode sender memory"), "{}", got.reason);
}

/// Ann writes directly and through a list; `lanes` are what "acct" remembers.
fn anns_mail(lanes: &[(SenderKey, MailClass)]) -> (Pipeline, MailItem, MailItem) {
    let mut memory = SenderMemory::default();
    for (key, class) in lanes {
        memory.remember(&AccountId::new("acct"), key.clone(), *class);
    }
    let direct = mail("Ann", "ann@studio.example", "Hello");
    let through_list = direct.clone().h("List-Id", "Studio <news.studio.example>");
    (Pipeline::new(&[], memory, PackSet::shipped()).unwrap(), direct, through_list)
}

/// D217: on a list's mail the list's lane wins, and the reason names the List-Id.
/// Ann's direct mail follows her address.
#[test]
fn tri_15_the_lists_lane_wins_on_its_mail() {
    let (ann, list) = (SenderKey::Address("ann@studio.example".into()), SenderKey::ListId("news.studio.example".into()));
    let (p, direct, through_list) = anns_mail(&[(ann, I), (list, M)]);
    let got = p.classify(&through_list, &screened());
    assert_eq!((got.class, got.stage, got.reason.as_str()), (M, S::SenderMemory, "Always Marketing for List-Id news.studio.example"));
    let got = p.classify(&direct, &screened());
    assert_eq!((got.class, got.stage, got.reason.as_str()), (I, S::SenderMemory, "Always Important for ann@studio.example"));

    // The same entry is the one a critical detector names as overridden.
    let (alerts, list) = (SenderKey::Address("noreply@github.com".into()), SenderKey::ListId("api.acme.github.com".into()));
    let (p, ..) = anns_mail(&[(alerts, N), (list, M)]);
    let alert = mail("GitHub", "noreply@github.com", "[acme/api] Dependabot alert: critical vulnerability in openssl")
        .h("X-GitHub-Reason", "security_alert")
        .h("List-Id", "<api.acme.github.com>")
        .dkim("github.com");
    let got = p.classify(&alert, &screened());
    assert_eq!((got.class, got.overridden.as_deref()), (C, Some("sender memory 'List-Id api.acme.github.com → Marketing'")));
}

/// D217: a list without a lane, or a `List-Id` that names none, leaves the mail to the
/// address's lane; a lane on another account counts for nothing.
#[test]
fn tri_15_without_a_lane_of_the_list_the_address_decides() {
    let ann = SenderKey::Address("ann@studio.example".into());
    let (mut p, direct, through_list) = anns_mail(&[(ann, I)]);
    p.memory.remember(&AccountId::new("other"), SenderKey::ListId("news.studio.example".into()), M);
    for it in [&through_list, &direct.clone().h("List-Id", "<>"), &direct.clone().h("List-Id", " ")] {
        let got = p.classify(it, &screened());
        assert_eq!((got.class, got.reason.as_str()), (I, "Always Important for ann@studio.example"));
    }
    assert_eq!(p.classify(&through_list.account("other"), &screened()).class, M);
    assert_eq!(p.classify(&direct.account("other"), &screened()).stage, S::Default);
}

#[test]
fn tri_33_unclassified_exactly_at_stages_7_and_8() {
    let p = test_pipeline();
    let bulk = mail("Unknown", "promo@unknown-bulk.example", "Big sale").h("List-Unsubscribe", "<mailto:x>").h("Precedence", "bulk");
    let got = p.classify(&bulk, &first_time());
    assert_eq!(got.reason, "Unclassified (header heuristic)");
    assert!(got.is_unclassified());

    let plain = mail("Z", "z@person.example", "hey");
    let got = p.classify(&plain, &screened());
    assert_eq!(got.reason, "Unclassified (default)");
    assert!(got.is_unclassified());

    let ruled = mail("Jane", "jane@client-a.example", "x").h("List-Unsubscribe", "<x>").h("Precedence", "bulk");
    let got = p.classify(&ruled, &screened());
    assert_eq!(got.reason, "Rule 'from: *@client-a.example → Important'");
    assert!(!got.is_unclassified());
    for c in hundred_cases() {
        let got = p.classify(&c.item, &c.ctx);
        assert_eq!(got.is_unclassified(), got.reason.starts_with("Unclassified"), "{}", got.reason);
        assert_eq!(got.is_unclassified(), matches!(got.stage, S::HeaderHeuristic | S::Default));
    }
}
