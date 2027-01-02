//! fini-gmail against the local mock Gmail server (127.0.0.1:0). No network.

use fini_gmail::mock::{fixtures, MockGmail};
use fini_gmail::oauth::{self, AuthFlowError, AuthRequestOptions, BrowserOpener, LoopbackListener, Pkce};
use fini_gmail::onboarding::{self, ClientStep, GoogleClientRegistry};
use fini_gmail::wire::*;
use fini_gmail::{http_client, GmailProvider, GoogleCredentials, GoogleOAuthClient, BASE_SCOPES};
use fini_provider::model::*;
use fini_provider::reply_from::default_reply_from;
use fini_core::{SecretStore, SecretValue};
use fini_core::secret::MemorySecretStore;
use fini_provider::{AuthFailure, Provider, ProviderError};
use std::sync::Arc;
use std::time::Duration;

const CLIENT_ID: &str = "000000000000-test.example";
const SECRET: &str = "test-secret";

fn rt_key() -> fini_core::SecretKey {
    onboarding::refresh_token_key(&AccountId::new("acct-1"))
}

async fn provider(mock: &Arc<MockGmail>) -> (GmailProvider, Arc<MemorySecretStore>) {
    mock.register_client(CLIENT_ID, SECRET);
    let secrets = Arc::new(MemorySecretStore::new());
    let rt = mock.issue_refresh_token(CLIENT_ID);
    secrets.put(&rt_key(), &SecretValue::from(rt.as_str())).unwrap();
    let creds = Arc::new(GoogleCredentials::new(GoogleOAuthClient::new(CLIENT_ID, SECRET).unwrap(), secrets.clone(), rt_key()));
    (GmailProvider::new(http_client(), mock.endpoints(), creds, "pat@example.com"), secrets)
}

/// A fake browser: follows the mock's authorization redirect to the loopback listener.
struct FollowRedirect;

#[async_trait::async_trait]
impl BrowserOpener for FollowRedirect {
    async fn open(&self, url: &url::Url) {
        let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::limited(3)).build().unwrap();
        let _ = c.get(url.clone()).send().await;
    }
}

#[test]
fn recorded_fixtures_parse_as_wire_types() {
    let p: Profile = serde_json::from_str(fixtures::PROFILE).unwrap();
    assert_eq!(p.history_id, "1007");
    let h: ListHistoryResponse = serde_json::from_str(fixtures::HISTORY_LIST).unwrap();
    assert_eq!(h.history.len(), 2);
    assert_eq!(h.history[0].labels_added[0].label_ids, ["STARRED"]);
    let l: ListMessagesResponse = serde_json::from_str(fixtures::MESSAGES_LIST).unwrap();
    assert_eq!(l.next_page_token.as_deref(), Some("04512345678901234567"));
    let m: Message = serde_json::from_str(fixtures::MESSAGE_METADATA).unwrap();
    assert_eq!(m.label_ids.len(), 3);
    let t: TokenResponse = serde_json::from_str(fixtures::TOKEN_RESPONSE).unwrap();
    assert!(t.refresh_token_expires_in.is_none());
    for f in [fixtures::ERROR_401, fixtures::ERROR_404, fixtures::ERROR_429, fixtures::ERROR_403_RATE] {
        let _: ApiErrorEnvelope = serde_json::from_str(f).unwrap();
    }
    let s: ListSendAsResponse = serde_json::from_str(fixtures::SEND_AS).unwrap();
    assert_eq!(s.send_as.len(), 3);
}

// ---------------- REQ-PRV-04 / REQ-SEC-35: PKCE + loopback ----------------

#[tokio::test]
async fn prv_04_auth_url_has_s256_loopback_and_exactly_base_scopes() {
    let mock = MockGmail::start().await;
    mock.register_client(CLIENT_ID, SECRET);
    let client = GoogleOAuthClient::new(CLIENT_ID, SECRET).unwrap();
    let result = oauth::sign_in(
        &http_client(),
        &mock.endpoints(),
        &client,
        &FollowRedirect,
        &AuthRequestOptions::default(),
        Duration::from_secs(10),
    )
    .await
    .expect("sign-in completes");
    let logged = url::Url::parse(&result.logged_auth_url).unwrap();
    let q: std::collections::HashMap<_, _> = logged.query_pairs().into_owned().collect();
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["state"], "REDACTED");
    let redirect = url::Url::parse(&q["redirect_uri"]).unwrap();
    assert_eq!(redirect.scheme(), "http");
    assert_eq!(redirect.host_str(), Some("127.0.0.1"));
    assert!(redirect.port().unwrap() > 0);
    let scopes: std::collections::BTreeSet<&str> = q["scope"].split(' ').collect();
    assert_eq!(scopes, BASE_SCOPES.iter().copied().collect());
    assert!(!q["scope"].contains("gmail.settings.basic"));
    assert!(!q.contains_key("include_granted_scopes"));
    // The mock verified the PKCE verifier against the challenge before issuing tokens.
    assert!(result.tokens.refresh_token.is_some());
    // S256 per RFC 7636 appendix B.
    let p = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
    assert_eq!(p.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
}

#[tokio::test]
async fn prv_04_loopback_wrong_state_keeps_listening_then_real_redirect_completes() {
    let l = LoopbackListener::bind().await.unwrap();
    assert_eq!(l.local_addr().unwrap().ip().to_string(), "127.0.0.1");
    let base = l.redirect_uri();
    let wait = tokio::spawn(l.wait("good-state", Duration::from_secs(10)));
    let c = reqwest::Client::new();
    let bad = c.get(format!("{base}/?code=x&state=evil")).send().await.unwrap();
    assert_eq!(bad.status(), 400);
    let missing = c.get(format!("{base}/?code=x")).send().await.unwrap();
    assert_eq!(missing.status(), 400);
    let good = c.get(format!("{base}/?code=the-code&state=good-state")).send().await.unwrap();
    assert_eq!(good.status(), 200);
    assert_eq!(wait.await.unwrap().unwrap().code, "the-code");
    // The listener closed after the one accepted redirect.
    assert!(c.get(format!("{base}/?state=good-state&code=y")).send().await.is_err());
}

#[tokio::test(start_paused = true)]
async fn prv_04_loopback_times_out_after_five_minutes() {
    let l = LoopbackListener::bind().await.unwrap();
    let r = l.wait("s", oauth::LOOPBACK_TIMEOUT).await;
    assert_eq!(r.unwrap_err(), AuthFlowError::TimedOut);
}

// ---------------- REQ-PRV-03 ----------------

#[test]
fn prv_03_no_embedded_client_id_and_empty_client_id_cannot_pass() {
    // The Add Google Account client step cannot complete with the ID field empty.
    let step = ClientStep { in_production_confirmed: true, client_id: "  ".into(), client_secret: "s".into() };
    assert!(matches!(step.submit(), Err(onboarding::OnboardingError::Client(oauth::ClientError::EmptyClientId))));
    // No Google client ID value (`*.apps.` + Google's user-content domain) in this binary (which links the Gmail
    // provider) or in any workspace source file.
    // Built at run time (reversed) so the needle itself is not a literal in the binary.
    let needle: String = "moc.tnetnocresuelgoog.sppa.".chars().rev().collect();
    let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    assert!(!exe.windows(needle.len()).any(|w| w == needle.as_bytes()), "client id embedded in binary");
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut stack = vec![crates.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n != "target") {
                    stack.push(p);
                }
            } else if p.extension().is_some_and(|x| x == "rs" || x == "toml" || x == "json") {
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                assert!(!text.contains(&needle), "{} embeds a Google client id", p.display());
            }
        }
    }
}

// ---------------- REQ-PRV-05 (checklist gate) ----------------

#[test]
fn prv_05_client_step_requires_in_production_with_audience_link() {
    let mut step = ClientStep { in_production_confirmed: false, client_id: CLIENT_ID.into(), client_secret: SECRET.into() };
    let items = step.checklist();
    assert_eq!(items[0].label, "Publishing status: In production");
    assert_eq!(items[0].link, "https://console.cloud.google.com/auth/audience");
    assert_eq!(step.submit().unwrap_err(), onboarding::OnboardingError::NotConfirmedInProduction);
    step.in_production_confirmed = true;
    assert_eq!(step.submit().unwrap().client_id, CLIENT_ID);
}

// ---------------- REQ-PRV-32 ----------------

#[test]
fn prv_32_one_client_serves_every_google_account() {
    let store = MemorySecretStore::new();
    let reg = GoogleClientRegistry::new(&store);
    // First account: the client step is shown and the client stored once.
    assert!(reg.needs_client_entry());
    let client = GoogleOAuthClient::new(CLIENT_ID, SECRET).unwrap();
    reg.set_shared(&client);
    let personal = reg.client_ref_for(&AccountId::new("personal"), None).unwrap();
    // Workspace and a second Gmail: no client ID field, same SecretStore item.
    assert!(!reg.needs_client_entry());
    let workspace = reg.client_ref_for(&AccountId::new("workspace"), None).unwrap();
    let second = reg.client_ref_for(&AccountId::new("gmail-2"), None).unwrap();
    assert_eq!(personal, workspace);
    assert_eq!(workspace, second);
    assert_eq!(reg.load(&second).unwrap(), client);
    assert_eq!(store.keys().unwrap().len(), 1, "one SecretStore item for all three accounts");
    // Optional per-account override for an Internal project.
    let internal = GoogleOAuthClient::new("111-internal.example", "s2").unwrap();
    let r = reg.client_ref_for(&AccountId::new("deverge"), Some(&internal)).unwrap();
    assert_ne!(r, personal);
    assert_eq!(reg.load(&r).unwrap(), internal);
}

// ---------------- REQ-PRV-07 (Google case): per-account client override ----------------

#[tokio::test]
async fn prv_07_override_client_refreshes_with_entered_id_and_old_id_is_rejected() {
    let mock = MockGmail::start().await;
    let (p, secrets) = provider(&mock).await;
    let new_id = "222222222222-override.example";
    mock.register_client(new_id, "override-secret");
    let override_client = GoogleOAuthClient::new(new_id, "override-secret").unwrap();
    // Enter the new client and re-authenticate with it.
    p.credentials().set_client(override_client.clone());
    let res = oauth::sign_in(&http_client(), &mock.endpoints(), &override_client, &FollowRedirect, &Default::default(), Duration::from_secs(10))
        .await
        .unwrap();
    p.credentials().install(&res.tokens, 1_765_400_000).await;
    assert_eq!(p.credentials().client_id(), new_id);
    // A refresh presenting only the entered client_id and the stored refresh token succeeds.
    let rt = String::from_utf8(secrets.get(&rt_key()).unwrap().unwrap().expose().to_vec()).unwrap();
    let ok = oauth::refresh(&http_client(), &mock.endpoints(), &override_client, &rt).await;
    assert!(ok.is_ok());
    let last = mock.requests().into_iter().rev().find(|r| r.path == "/token").unwrap();
    assert_eq!(last.client_id.as_deref(), Some(new_id));
    // The same refresh token with the old client ID is rejected.
    let old = GoogleOAuthClient::new(CLIENT_ID, SECRET).unwrap();
    let err = oauth::refresh(&http_client(), &mock.endpoints(), &old, &rt).await.unwrap_err();
    assert!(matches!(err, oauth::TokenError::Auth(AuthFailure::InvalidGrant { .. })));
    // And the provider keeps working through the override.
    assert!(p.list_mailboxes().await.is_ok());
}

// ---------------- REQ-PRV-19 (Google case) ----------------

#[tokio::test]
async fn prv_19_gmail_message_with_inbox_and_two_labels_has_three_memberships() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let metas = p.get_messages(&["18c1a0000000a002".to_string()]).await.unwrap();
    let mb = &metas[0].mailboxes;
    assert_eq!(mb.shape(), MailboxShape::Label);
    assert_eq!(mb.rows().len(), 3);
    assert!(mb.contains("INBOX") && mb.contains("Label_1") && mb.contains("Label_2"));
    // The schema rule for folder-shaped accounts: at most one membership.
    assert_eq!(p.mailbox_shape(), MailboxShape::Label);
    let mut folder = Memberships::new(mailbox_shape(ProviderKind::Microsoft));
    folder.insert("inbox").unwrap();
    assert!(folder.insert("archive").is_err());
    assert_eq!(folder.len(), 1);
    // Mailboxes come back label-shaped with roles.
    let boxes = p.list_mailboxes().await.unwrap();
    assert!(boxes.iter().all(|b| b.shape == MailboxShape::Label));
    assert_eq!(boxes.iter().find(|b| b.provider_mailbox_id == "INBOX").unwrap().role, Some(MailboxRole::Inbox));
}

// ---------------- REQ-PRV-20 (Google case) ----------------

#[tokio::test]
async fn prv_20_done_star_label_translate_to_gmail_label_ops() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let id = "18c1a0000000a001";
    let label = p.ensure_label("Clients/Acme").await.unwrap();
    assert_eq!(label, "Label_1", "existing label reused, not duplicated");
    let ops = [
        p.translate(id, &TriageVerb::Done),
        p.translate(id, &TriageVerb::Star),
        p.translate(id, &TriageVerb::AddLabel(label.clone())),
    ];
    assert_eq!(ops[0].remove, ["INBOX"]);
    assert_eq!(ops[1].add, ["STARRED"]);
    assert_eq!(ops[2].add, [label.clone()]);
    let before = mock.with(|s| s.messages.len());
    p.apply_label_ops(&ops).await.unwrap();
    let labels = mock.labels_of(id);
    assert!(!labels.contains("INBOX"), "Done removes INBOX");
    assert!(labels.contains("STARRED"), "Star adds STARRED");
    assert!(labels.contains(&label), "Label adds the label");
    // A label is never a copy of the message.
    assert_eq!(mock.with(|s| s.messages.len()), before);
    // Unstar toggles back.
    p.apply_label_ops(&[p.translate(id, &TriageVerb::Unstar)]).await.unwrap();
    assert!(!mock.labels_of(id).contains("STARRED"));
}

/// Move to Trash goes to Gmail as `messages.trash`, the call Gmail's own Delete makes,
/// and its undo as `messages.untrash`; the rest of each operation (INBOX) stays a
/// `batchModify`. Before, Fini had no trash call at all.
#[tokio::test]
async fn trash_and_its_undo_use_messages_trash_and_untrash() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let id = "18c1a0000000a001";
    assert!(mock.labels_of(id).contains("INBOX"));
    mock.clear_requests();
    let trash = LabelOp { message_ids: vec![id.into()], add: vec!["TRASH".into()], remove: vec!["INBOX".into()] };
    p.apply_label_ops(std::slice::from_ref(&trash)).await.unwrap();
    assert_eq!(mock.count("POST", &format!("messages/{id}/trash")), 1, "one messages.trash");
    assert_eq!(mock.count("POST", "messages/batchModify"), 1, "INBOX off in one batchModify");
    let labels = mock.labels_of(id);
    assert!(labels.contains("TRASH") && !labels.contains("INBOX"), "{labels:?}");

    mock.clear_requests();
    let undo = LabelOp { message_ids: vec![id.into()], add: vec!["INBOX".into()], remove: vec!["TRASH".into()] };
    p.apply_label_ops(&[undo]).await.unwrap();
    assert_eq!(mock.count("POST", &format!("messages/{id}/untrash")), 1, "one messages.untrash");
    let labels = mock.labels_of(id);
    assert!(!labels.contains("TRASH") && labels.contains("INBOX"), "{labels:?}");
}

/// Move to Inbox and its undo, of a message in Trash and Spam (D248): out of Trash
/// first, then the labels; and back the same way.
#[tokio::test]
async fn out_of_trash_and_spam_and_back_again() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let id = "18c1a0000000a001";
    let op = |add: &[&str], remove: &[&str]| LabelOp { message_ids: vec![id.into()], add: add.iter().map(|l| l.to_string()).collect(), remove: remove.iter().map(|l| l.to_string()).collect() };
    let posts = || -> Vec<String> { mock.requests().iter().filter(|r| r.method == "POST").map(|r| r.path.rsplit('/').next().unwrap().to_string()).collect() };
    p.apply_label_ops(&[op(&["TRASH", "SPAM"], &["INBOX"])]).await.unwrap();
    let there = mock.labels_of(id);
    mock.clear_requests();
    p.apply_label_ops(&[op(&["INBOX"], &["SPAM", "TRASH"])]).await.unwrap();
    assert_eq!(posts(), ["untrash", "batchModify"]);
    let labels = mock.labels_of(id);
    assert!(labels.contains("INBOX") && !labels.contains("TRASH") && !labels.contains("SPAM"), "{labels:?}");
    mock.clear_requests();
    p.apply_label_ops(&[op(&["SPAM", "TRASH"], &["INBOX"])]).await.unwrap();
    assert_eq!(posts(), ["trash", "batchModify"]);
    assert_eq!(mock.labels_of(id), there);
}

/// Other operations around a trash keep their order: a Star queued before the trash
/// is sent before it, a Done after it after it.
#[tokio::test]
async fn trash_keeps_the_order_of_surrounding_label_ops() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let id = "18c1a0000000a001";
    mock.clear_requests();
    let ops = [
        p.translate(id, &TriageVerb::Star),
        LabelOp { message_ids: vec![id.into()], add: vec!["TRASH".into()], remove: vec![] },
        p.translate(id, &TriageVerb::Done),
    ];
    p.apply_label_ops(&ops).await.unwrap();
    let posts: Vec<String> = mock.with(|s| s.requests.iter().filter(|r| r.method == "POST").map(|r| r.path.clone()).collect());
    let trash_at = posts.iter().position(|p| p.ends_with("/trash")).expect("trash sent");
    assert!(posts[..trash_at].iter().any(|p| p.ends_with("batchModify")), "star before: {posts:?}");
    assert!(posts[trash_at..].iter().any(|p| p.ends_with("batchModify")), "done after: {posts:?}");
    let labels = mock.labels_of(id);
    assert!(labels.contains("STARRED") && labels.contains("TRASH") && !labels.contains("INBOX"), "{labels:?}");
}

// ---------------- REQ-PRV-28 (batching) ----------------

#[tokio::test]
async fn prv_28_two_thousand_done_use_at_most_two_batch_modify_calls() {
    let mock = MockGmail::start_empty().await;
    let (p, _) = provider(&mock).await;
    let ids = mock.add_synthetic(2000, "example.org");
    let ops: Vec<LabelOp> = ids.iter().map(|id| p.translate(id, &TriageVerb::Done)).collect();
    mock.clear_requests();
    p.apply_label_ops(&ops).await.unwrap();
    assert_eq!(mock.count("POST", "messages/batchModify"), 2);
    assert!(ids.iter().all(|id| !mock.labels_of(id).contains("INBOX")));
}

#[tokio::test]
async fn prv_28_rate_limit_responses_map_to_rate_limited() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    mock.script(Some("POST"), "batchModify", 429, fixtures::ERROR_429, Some(2), 1);
    let op = p.translate("18c1a0000000a001", &TriageVerb::Done);
    assert_eq!(p.apply_label_ops(&[op.clone()]).await, Err(ProviderError::RateLimited { retry_after_ms: Some(2000) }));
    mock.script(Some("POST"), "batchModify", 403, fixtures::ERROR_403_RATE, None, 1);
    // No `Retry-After`: the error says how long the account waits by itself.
    let e = p.apply_label_ops(&[op]).await.unwrap_err();
    assert!(matches!(e, ProviderError::RateLimited { retry_after_ms: Some(ms) } if ms <= 2_000), "{e:?}");
}

// ---------------- history.list ----------------

#[tokio::test]
async fn history_list_reports_label_changes_and_404_means_cursor_expired() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let cur = p.current_cursor().await.unwrap();
    mock.external_modify("18c1a0000000a005", &["Label_2"], &[]);
    let cs = p.changes_since(&cur).await.unwrap();
    assert_eq!(
        cs.changes,
        vec![Change::LabelsAdded { provider_message_id: "18c1a0000000a005".into(), mailbox_ids: vec!["Label_2".into()] }]
    );
    assert_ne!(cs.new_cursor, cur);
    mock.expire_history();
    assert_eq!(p.changes_since(&cur).await, Err(ProviderError::CursorExpired));
    assert!(mock.requests().iter().any(|r| r.path.ends_with("/history") && r.query.contains("startHistoryId")));
}

// ---------------- drafts ----------------

#[tokio::test]
async fn drafts_create_update_list_delete() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let c1 = DraftContent { rfc822: b"To: a@example.org\r\nSubject: d\r\n\r\none".to_vec(), thread_id: None };
    let d = p.create_draft(&c1).await.unwrap();
    assert_eq!(p.list_drafts().await.unwrap().len(), 1);
    let c2 = DraftContent { rfc822: b"To: a@example.org\r\nSubject: d\r\n\r\ntwo".to_vec(), thread_id: None };
    let d2 = p.update_draft(&d.provider_draft_id, &c2).await.unwrap();
    assert_eq!(d2.provider_draft_id, d.provider_draft_id);
    assert!(p.get_raw(&d2.provider_message_id).await.unwrap().ends_with(b"two"));
    p.delete_draft(&d.provider_draft_id).await.unwrap();
    assert!(p.list_drafts().await.unwrap().is_empty());
}

/// REQ-CMP-54: only Gmail's own "no such draft" is a no.
#[tokio::test]
async fn draft_now_is_none_only_when_gmail_says_so() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let d = p.create_draft(&DraftContent { rfc822: b"To: a@example.org\r\nSubject: d\r\n\r\none".to_vec(), thread_id: None }).await.unwrap();
    let id = d.provider_draft_id.as_str();
    assert_eq!(p.draft_now(id).await, Ok(Some(d.clone())), "which message it is");
    let asked = mock.requests().into_iter().rfind(|r| r.path.contains("/drafts/")).unwrap();
    assert!(asked.query.contains("format=minimal"), "asks for no content: {}", asked.query);
    p.delete_draft(id).await.unwrap();
    assert_eq!(p.draft_now(id).await, Ok(None));
    for status in [401, 403, 429, 500, 503] {
        mock.with(|s| s.clear_scripts());
        mock.script(Some("GET"), "/drafts/", status, "{}", Some(0), 100);
        assert!(p.draft_now(id).await.is_err(), "{status} is not a no");
    }
}

/// REQ-CMP-47: one call brings the draft and its whole message.
#[tokio::test]
async fn get_draft_is_the_draft_as_gmail_has_it_now() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let content = |s: &str| DraftContent { rfc822: format!("To: a@example.org\r\nSubject: d\r\n\r\n{s}").into_bytes(), thread_id: None };
    let d = p.create_draft(&content("one")).await.unwrap();
    let id = d.provider_draft_id.as_str();
    assert_eq!(p.get_draft(id).await, Ok((d.clone(), content("one").rfc822)));
    let d2 = p.update_draft(id, &content("two \u{e9}")).await.unwrap();
    assert_eq!(p.get_draft(id).await, Ok((d2, content("two \u{e9}").rfc822)));
    p.delete_draft(id).await.unwrap();
    assert_eq!(p.get_draft(id).await, Err(ProviderError::NotFound));
}

// ---------------- REQ-PRV-23 / REQ-PRV-24 ----------------

#[tokio::test]
async fn prv_23_send_as_import_includes_verified_aliases_with_signatures() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let a = p.list_send_as().await.unwrap();
    let emails: Vec<_> = a.iter().map(|x| x.email.as_str()).collect();
    assert_eq!(emails, ["pat@example.com", "alias@example.com"], "pending alias left out");
    let alias = &a[1];
    assert_eq!(alias.display_name.as_deref(), Some("Pat (Alias)"));
    assert_eq!(alias.signature_html.as_deref(), Some("<div>Pat — alias desk</div>"));
    assert!(alias.reply_to.is_none());
}

#[tokio::test]
async fn prv_23_sent_name_reads_only_from_headers_of_recent_sent_mail() {
    let mock = MockGmail::start_empty().await;
    let (p, _) = provider(&mock).await;
    let add = |id: &str, label: &str, at: i64, from: &str| {
        mock.with(|s| {
            s.insert_message(fini_gmail::mock::MockMessage {
                id: id.into(),
                thread_id: id.into(),
                labels: [label.to_string()].into_iter().collect(),
                raw: format!("From: {from}\r\nSubject: secret\r\n\r\nbody\r\n").into_bytes(),
                internal_date: at,
                snippet: String::new(),
            })
        })
    };
    assert_eq!(p.sent_name("pat@example.com").await.unwrap(), None);
    add("m1", "SENT", 1, "Older <pat@example.com>");
    add("m2", "SENT", 2, "=?UTF-8?Q?Zo=C3=AB_O'Example?= <pat@example.com>");
    add("m3", "SENT", 3, "pat@example.com");
    add("m4", "INBOX", 4, "Spoofed <pat@example.com>");
    add("m5", "SENT", 5, "Alias <alias@example.com>");
    mock.with(|s| s.requests.clear());
    assert_eq!(p.sent_name("pat@example.com").await.unwrap().as_deref(), Some("Zoë O'Example"));
    let reqs = mock.with(|s| s.requests.iter().map(|r| format!("{r:?}")).collect::<Vec<_>>());
    let gets: Vec<&String> = reqs.iter().filter(|r| r.contains("messages/")).collect();
    assert_eq!(gets.len(), 2, "stops at the first name: {reqs:?}");
    assert!(gets.iter().all(|r| r.contains("metadata") && !r.contains("Subject") && !r.contains("full")), "{gets:?}");
}

#[tokio::test]
async fn prv_24_reply_from_is_the_alias_the_original_was_sent_to() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let aliases = p.list_send_as().await.unwrap();
    let msgs = p.get_messages(&["18c1a0000000a003".into(), "18c1a0000000a001".into()]).await.unwrap();
    let to_alias = msgs.iter().find(|m| m.provider_message_id == "18c1a0000000a003").unwrap();
    let r = default_reply_from(to_alias, &aliases, "pat@example.com");
    assert_eq!(r.email, "alias@example.com");
    assert_eq!(r.signature_html.as_deref(), Some("<div>Pat — alias desk</div>"));
    let to_primary = msgs.iter().find(|m| m.provider_message_id == "18c1a0000000a001").unwrap();
    let r = default_reply_from(to_primary, &aliases, "pat@example.com");
    assert_eq!(r.email, "pat@example.com");
    assert_eq!(r.signature_html.as_deref(), Some("<div>Pat</div>"));
    // An address that is not a verified alias falls back to the primary.
    let mut other = to_alias.clone();
    other.delivered_to = vec!["pending@example.com".into()];
    other.to = vec![Address { name: None, email: "pending@example.com".into() }];
    assert_eq!(default_reply_from(&other, &aliases, "pat@example.com").email, "pat@example.com");
}

// ---------------- REQ-PRV-34 (Google case): fini/state record ----------------

#[tokio::test]
async fn prv_34_state_record_restores_snooze_after_local_wipe() {
    let mock = MockGmail::start().await;
    let (p, secrets) = provider(&mock).await;
    let due = "2026-12-12T08:00:00Z";
    let record = serde_json::json!({"version":1,"snoozes":{"18c1a0000000a001":due},"screener":{}});
    p.write_state_record(&record).await.unwrap();
    // Replace once more: exactly one live record remains.
    let record2 = serde_json::json!({"version":1,"snoozes":{"18c1a0000000a001":due,"18c1a0000000a005":"2026-12-13T08:00:00Z"},"screener":{}});
    p.write_state_record(&record2).await.unwrap();
    // "Wipe the local store": a brand-new provider with only the credentials.
    drop(p);
    let creds = Arc::new(GoogleCredentials::new(GoogleOAuthClient::new(CLIENT_ID, SECRET).unwrap(), secrets, rt_key()));
    let fresh = GmailProvider::new(http_client(), mock.endpoints(), creds, "pat@example.com");
    let got = fresh.read_state_record().await.unwrap().unwrap();
    assert_eq!(got["snoozes"]["18c1a0000000a001"], due);
    assert_eq!(got, record2);
    // Hidden label, and the record is not in the mailbox list.
    let state_label = mock.with(|s| s.labels.iter().find(|l| l.name == "fini/state").cloned()).unwrap();
    assert_eq!(state_label.label_list_visibility.as_deref(), Some("labelHide"));
    assert!(!fresh.list_mailboxes().await.unwrap().iter().any(|m| m.name == "fini/state"));
    let live = mock.with(|s| {
        s.messages.values().filter(|m| m.labels.contains(&state_label.id) && !m.labels.contains("TRASH")).count()
    });
    assert_eq!(live, 1);
}

// ---------------- auth errors from the provider ----------------

#[tokio::test]
async fn prv_09_revoked_grant_surfaces_as_invalid_grant_not_a_stall() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    p.list_mailboxes().await.unwrap();
    mock.revoke_grant();
    let e = p.list_mailboxes().await.unwrap_err();
    assert!(matches!(e, ProviderError::Auth(AuthFailure::InvalidGrant { .. })), "{e:?}");
}

#[tokio::test]
async fn prv_30_deleted_client_on_refresh_is_client_invalid() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    mock.set_client_error(CLIENT_ID, "deleted_client");
    let e = p.list_mailboxes().await.unwrap_err();
    assert_eq!(e, ProviderError::Auth(AuthFailure::ClientInvalid { code: "deleted_client".into() }));
}

#[tokio::test]
async fn prv_08_admin_policy_on_sign_in_is_blocked_by_admin() {
    let mock = MockGmail::start().await;
    mock.register_client(CLIENT_ID, SECRET);
    mock.set_authorize_error(Some("admin_policy_enforced"));
    let client = GoogleOAuthClient::new(CLIENT_ID, SECRET).unwrap();
    let e = oauth::sign_in(&http_client(), &mock.endpoints(), &client, &FollowRedirect, &Default::default(), Duration::from_secs(10))
        .await
        .unwrap_err();
    assert_eq!(
        e,
        AuthFlowError::Refused(AuthFailure::BlockedByAdmin { code: "admin_policy_enforced".into(), conditional_access: false })
    );
}

fn label_posts(mock: &MockGmail) -> Vec<serde_json::Value> {
    mock.requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path.ends_with("/labels"))
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect()
}

fn label_named(mock: &MockGmail, name: &str) -> Option<Label> {
    mock.with(|s| s.labels.iter().find(|l| l.name == name).cloned())
}

/// Seeds `name` as an existing label (as Fini 0.1.5 left it) on message `msg`; returns its id.
fn seed_label(mock: &MockGmail, name: &str, msg: &str) -> String {
    mock.with(|s| {
        let id = format!("Label_{}", s.labels.len() + 100);
        s.labels.push(Label { id: id.clone(), name: name.into(), label_type: Some("user".into()), message_list_visibility: None, label_list_visibility: None });
        s.messages.get_mut(msg).expect("fixture message").labels.insert(id.clone());
        id
    })
}

/// Patrick's 0.1.4: Gmail answered `labels.create` with 400 "Invalid request" when the
/// body carried the hide fields. Labels are created with the name alone: no output-only
/// `id` or `type`, and no visibility fields.
#[tokio::test]
async fn prv_28_label_create_sends_the_name_only() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    p.ensure_label("Fini/Critical").await.unwrap();
    p.ensure_label("Clients/Acme").await.unwrap();
    let posts = label_posts(&mock);
    assert!(!posts.is_empty());
    for body in &posts {
        let keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["name"], "only the name is sent: {body}");
    }
}

/// REQ-TRI-14: Fini's labels nest under one `Fini` label, created before its child so
/// Gmail draws a tree, and shown (Gmail's defaults: no hide fields).
#[tokio::test]
async fn tri_14_class_label_created_under_its_fini_parent_first() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let crit = p.ensure_label("Fini/Critical").await.unwrap();
    let names: Vec<String> = label_posts(&mock).iter().map(|b| b["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["Fini", "Fini/Critical"], "parent before child");
    let c = label_named(&mock, "Fini/Critical").unwrap();
    assert_eq!(c.id, crit);
    assert_eq!(c.label_list_visibility, None, "not hidden");
    assert_eq!(c.message_list_visibility, None, "not hidden");
    // The parent is created once; a second class reuses it.
    p.ensure_label("Fini/Marketing").await.unwrap();
    let names: Vec<String> = label_posts(&mock).iter().map(|b| b["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["Fini", "Fini/Critical", "Fini/Marketing"]);
    // Asking again finds the existing label rather than creating a second one.
    assert_eq!(p.ensure_label("Fini/Critical").await.unwrap(), crit);
    // A deeper label gets every missing ancestor, outermost first.
    p.ensure_label("Fini/Receipts/2026").await.unwrap();
    let names: Vec<String> = label_posts(&mock).iter().map(|b| b["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(&names[3..], ["Fini/Receipts", "Fini/Receipts/2026"]);
    // A user label outside Fini gets no Fini parent.
    p.ensure_label("Clients/Acme").await.unwrap();
    assert!(label_named(&mock, "Clients/Acme").is_some());
    assert!(label_named(&mock, "Clients").is_none());
}

/// Patrick's account after 0.1.5: visible flat `fini/class/*` labels already on messages.
/// The first label listing renames them in place under a new `Fini` parent: same ids, so
/// every message keeps its label, and nothing is created beside an old name.
#[tokio::test]
async fn tri_14_legacy_flat_labels_are_renamed_in_place_on_first_sync() {
    let mock = MockGmail::start().await;
    let msg = mock.with(|s| s.messages.keys().next().cloned()).unwrap();
    let important = seed_label(&mock, "fini/class/important", &msg);
    let marketing = seed_label(&mock, "fini/class/marketing", &msg);
    let notification = seed_label(&mock, "fini/class/notification", &msg);
    let done = seed_label(&mock, "fini/done", &msg);
    let screened = seed_label(&mock, "fini/screened-out", &msg);
    let (p, _) = provider(&mock).await;

    let boxes = p.list_mailboxes().await.unwrap();

    for (id, name) in [
        (&important, "Fini/Important"),
        (&marketing, "Fini/Marketing"),
        (&notification, "Fini/Notification"),
        (&done, "Fini/Done"),
        (&screened, "Fini/Screened Out"),
    ] {
        assert_eq!(label_named(&mock, name).map(|l| l.id).as_ref(), Some(id), "{name} keeps the old id");
        assert!(boxes.iter().any(|b| &b.provider_mailbox_id == id && b.name == name), "listed as {name}");
    }
    assert!(mock.with(|s| s.labels.iter().all(|l| !l.name.starts_with("fini/"))), "no old name left");
    assert!(label_named(&mock, "Fini").is_some(), "the parent exists");
    // Renamed, not recreated: one POST (the parent), and the parent came before any rename.
    let reqs: Vec<_> = mock.requests().into_iter().filter(|r| r.path.contains("/labels")).collect();
    let posts: Vec<_> = reqs.iter().filter(|r| r.method == "POST").collect();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(posts[0].body.contains("\"Fini\""));
    let first_patch = reqs.iter().position(|r| r.method == "PATCH").expect("renamed by labels.patch");
    assert!(reqs.iter().position(|r| r.method == "POST").unwrap() < first_patch, "parent before the renames");
    // The message still carries every label, by the same ids.
    let on_msg = mock.labels_of(&msg);
    for id in [&important, &marketing, &notification, &done, &screened] {
        assert!(on_msg.contains(id));
    }
    // Once per launch: a later listing renames nothing.
    mock.clear_requests();
    p.list_mailboxes().await.unwrap();
    assert_eq!(mock.requests().iter().filter(|r| r.method != "GET").count(), 0);
    // A class label asked for by its new name is the renamed one, not a new label.
    assert_eq!(p.ensure_label("Fini/Important").await.unwrap(), important);
    assert_eq!(mock.requests().iter().filter(|r| r.method == "POST").count(), 0);
}

/// The labels cache fills only once the legacy labels are renamed (REQ-PRV-43,
/// REQ-TRI-14): the first call after launch is `ensure_label` itself, and every later
/// lookup comes from the cache, by the new names and the old ids, with no listing.
#[tokio::test]
async fn prv_43_tri_14_label_cache_holds_the_renamed_labels() {
    let mock = MockGmail::start().await;
    let msg = mock.with(|s| s.messages.keys().next().cloned()).unwrap();
    let important = seed_label(&mock, "fini/class/important", &msg);
    let done = seed_label(&mock, "fini/done", &msg);
    let (p, _) = provider(&mock).await;
    // No list_mailboxes first: ensure_label's own lookup runs the migration.
    assert_eq!(p.ensure_label("Fini/Important").await.unwrap(), important);
    assert!(mock.with(|s| s.labels.iter().all(|l| !l.name.starts_with("fini/"))), "migrated");
    mock.clear_requests();
    assert_eq!(p.ensure_label("Fini/Done").await.unwrap(), done);
    assert_eq!(p.ensure_label("Fini/Important").await.unwrap(), important);
    // The old name is canonicalised to the new one and found in the cache.
    assert_eq!(p.ensure_label("fini/class/important").await.unwrap(), important);
    let reqs = mock.requests();
    assert_eq!(reqs.iter().filter(|r| r.path.ends_with("/labels") && r.method == "GET").count(), 0, "served from the cache: {reqs:?}");
    assert_eq!(reqs.iter().filter(|r| r.method == "POST" || r.method == "PATCH").count(), 0, "nothing created or renamed again");
}

/// Gmail names are case-insensitive: while an old `fini/done` is still there (its rename
/// refused), asking for `Fini/Done` reuses it instead of creating a conflicting label.
#[tokio::test]
async fn tri_14_ensure_label_reuses_a_legacy_label_whose_rename_was_refused() {
    let mock = MockGmail::start().await;
    let msg = mock.with(|s| s.messages.keys().next().cloned()).unwrap();
    let done = seed_label(&mock, "fini/done", &msg);
    let important = seed_label(&mock, "fini/class/important", &msg);
    mock.script(Some("PATCH"), "/labels/", 400, r#"{"error":{"code":400,"message":"Invalid request"}}"#, None, 2);
    let (p, _) = provider(&mock).await;
    let boxes = p.list_mailboxes().await.unwrap();
    assert!(boxes.iter().any(|b| b.name == "fini/done"), "old name still listed");
    assert_eq!(p.ensure_label("Fini/Done").await.unwrap(), done);
    assert_eq!(p.ensure_label("Fini/Important").await.unwrap(), important);
    // Mid-migration the old names still read as Fini's labels.
    assert_eq!(fini_core::Label::parse("fini/class/important"), fini_core::Label::Class(fini_core::MailClass::Important));
    assert_eq!(fini_core::Label::parse("fini/done"), fini_core::Label::parse("Fini/Done"));
    assert_eq!(mock.with(|s| s.labels.iter().filter(|l| l.name.eq_ignore_ascii_case("fini/done") || l.name.eq_ignore_ascii_case("Fini/Done")).count()), 1);
}

/// A label hidden by an older Fini is shown again when it is renamed.
#[tokio::test]
async fn tri_14_rename_shows_a_label_an_older_fini_hid() {
    let mock = MockGmail::start().await;
    let msg = mock.with(|s| s.messages.keys().next().cloned()).unwrap();
    let crit = seed_label(&mock, "fini/class/critical", &msg);
    mock.with(|s| {
        let l = s.labels.iter_mut().find(|l| l.id == crit).unwrap();
        l.label_list_visibility = Some("labelHide".into());
        l.message_list_visibility = Some("hide".into());
    });
    let (p, _) = provider(&mock).await;
    p.list_mailboxes().await.unwrap();
    let c = label_named(&mock, "Fini/Critical").unwrap();
    assert_eq!(c.id, crit);
    assert_eq!(c.label_list_visibility.as_deref(), Some("labelShow"));
    assert_eq!(c.message_list_visibility.as_deref(), Some("show"));
}

/// The state record's label keeps its name `fini/state` (older Fini builds find it by
/// that name) and is not renamed by the migration.
#[tokio::test]
async fn prv_34_state_label_keeps_its_name_through_the_migration() {
    let mock = MockGmail::start().await;
    let msg = mock.with(|s| s.messages.keys().next().cloned()).unwrap();
    seed_label(&mock, "fini/class/important", &msg);
    let (p, _) = provider(&mock).await;
    p.write_state_record(&serde_json::json!({"version":1})).await.unwrap();
    let state = label_named(&mock, "fini/state").expect("state label kept its name");
    assert_eq!(state.label_list_visibility.as_deref(), Some("labelHide"));
    assert!(label_named(&mock, "Fini/Important").is_some(), "the class label was still renamed");
    assert_eq!(p.read_state_record().await.unwrap(), Some(serde_json::json!({"version":1})));
    let body: serde_json::Value = serde_json::from_str(
        &mock.requests().into_iter().find(|r| r.method == "POST" && r.path.ends_with("/labels") && r.body.contains("fini/state")).unwrap().body,
    )
    .unwrap();
    let keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
    assert!(!keys.contains(&"id") && !keys.contains(&"type"), "output-only fields sent: {keys:?}");
}

/// If Gmail refuses the hidden state label as it refused the hidden class labels, the
/// record is still written, under a label with the name alone.
#[tokio::test]
async fn prv_34_state_record_written_when_the_hidden_label_is_refused() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    mock.script(Some("POST"), "/labels", 400, r#"{"error":{"code":400,"message":"Invalid request"}}"#, None, 1);
    p.write_state_record(&serde_json::json!({"version":1})).await.unwrap();
    assert!(label_named(&mock, "fini/state").is_some());
    assert_eq!(p.read_state_record().await.unwrap(), Some(serde_json::json!({"version":1})));
}

/// REQ-WIN-24: an event fini-gmail emits passes Fini's log filter and reaches both the
/// log file and the Sync Activity ring. 0.1.4's refusal left no gmail line because that
/// build had no warn there; this pins that one now does, through the real subscriber.
#[tokio::test]
async fn win_24_gmail_events_reach_the_activity_ring_and_the_log_file() {
    let dir = tempfile::tempdir().unwrap();
    let ring = fini_platform::log::ActivityRing::new(50);
    let writer = fini_platform::log::RotatingRedactedWriter::new(dir.path()).unwrap();
    let _g = tracing::subscriber::set_default(fini_platform::log::subscriber_with(writer, ring.clone()));
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    mock.script(Some("POST"), "/labels", 400, r#"{"error":{"code":400,"message":"Invalid request"}}"#, None, 1);
    p.ensure_label("fini/class/critical").await.expect("created on the retry");
    let line = ring.lines().into_iter().find(|l| l.target == "fini_gmail::provider").expect("a fini_gmail line in the ring");
    assert_eq!(line.level, tracing::Level::WARN);
    assert!(line.text.contains("labels.create refused") && line.text.contains("Invalid request"), "{}", line.text);
    let file = std::fs::read_to_string(dir.path().join(fini_platform::log::LOG_FILE)).unwrap();
    assert!(file.contains("fini_gmail::provider") && file.contains("labels.create refused"), "{file}");
}

// ---------------- a connection that closes before the answer ----------------

const SOME_ID: &str = "18c1a0000000a001";

/// A server that is not Gmail: `answer` gets each connection once its request was
/// read (or at once, for `read: false`). Returns its address and how many came.
async fn raw_server(read: bool, answer: &'static [u8], then: Duration) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let (addr, came) = (l.local_addr().unwrap().to_string(), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    let n = came.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                if read {
                    let (mut buf, mut got) = ([0u8; 4096], vec![]);
                    while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut buf).await {
                            Ok(k) if k > 0 => got.extend_from_slice(&buf[..k]),
                            _ => return,
                        }
                    }
                }
                let _ = s.write_all(answer).await;
                tokio::time::sleep(then).await;
            });
        }
    });
    (addr, came)
}

#[tokio::test]
async fn a_read_whose_connection_closed_is_sent_once_more() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let raw = p.get_raw(SOME_ID).await.unwrap();
    mock.clear_requests();
    let calls = p.pacer().usage().calls;
    mock.hang_up(Some("GET"), "messages/", 1);
    assert_eq!(p.get_raw(SOME_ID).await.unwrap(), raw);
    assert_eq!(mock.count("GET", &format!("messages/{SOME_ID}")), 2);
    assert_eq!(p.pacer().usage().calls - calls, 2, "both went through the pacer");
}

#[tokio::test]
async fn a_read_whose_connection_closes_every_time_is_offline_after_two_tries() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    p.get_raw(SOME_ID).await.unwrap();
    mock.clear_requests();
    mock.hang_up(None, "messages/", 100);
    assert!(matches!(p.get_raw(SOME_ID).await, Err(ProviderError::Offline(_))));
    assert_eq!(mock.count("GET", &format!("messages/{SOME_ID}")), 2);
}

/// Gmail may have done what a write asked before the connection closed.
#[tokio::test]
async fn a_write_whose_connection_closes_is_sent_exactly_once() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let draft = p.create_draft(&DraftContent { rfc822: b"Subject: Hi\r\n\r\nHi".to_vec(), thread_id: None }).await.unwrap();
    let content = DraftContent { rfc822: b"Subject: Hi\r\n\r\nHello".to_vec(), thread_id: None };
    mock.clear_requests();
    mock.hang_up(None, "/me/", 100);
    let op = p.translate(SOME_ID, &TriageVerb::Done);
    assert!(matches!(p.apply_label_ops(&[op]).await, Err(ProviderError::Offline(_))));
    assert!(matches!(p.create_draft(&content).await, Err(ProviderError::Offline(_))));
    assert!(matches!(p.update_draft(&draft.provider_draft_id, &content).await, Err(ProviderError::Offline(_))));
    assert!(matches!(p.delete_draft(&draft.provider_draft_id).await, Err(ProviderError::Offline(_))));
    let sent: Vec<String> = mock.requests().into_iter().filter(|r| r.path.contains("/me/")).map(|r| r.method).collect();
    assert_eq!(sent, ["POST", "POST", "PUT", "DELETE"]);
}

/// Asked once: an answer that broke off part way, one that never came in time, and
/// a connection that failed while it was being made.
#[tokio::test]
async fn other_failures_of_a_read_are_offline_at_once() {
    let mock = MockGmail::start().await;
    mock.register_client(CLIENT_ID, SECRET);
    let quick = fini_gmail::Http::new(fini_http::Limits { silence: Duration::from_millis(300), ..Default::default() });
    let broken = b"HTTP/1.1 200 OK\r\ncontent-length: 50\r\n\r\n{\"id\"";
    let long = Duration::from_secs(60);
    for (what, scheme, http, server) in [
        ("broke off", "http", http_client(), raw_server(true, broken, Duration::ZERO).await),
        ("too slow", "http", quick, raw_server(true, b"", long).await),
        ("no connection", "https", http_client(), raw_server(false, b"", Duration::ZERO).await),
    ] {
        let secrets = Arc::new(MemorySecretStore::new());
        secrets.put(&rt_key(), &SecretValue::from(mock.issue_refresh_token(CLIENT_ID).as_str())).unwrap();
        let creds = Arc::new(GoogleCredentials::new(GoogleOAuthClient::new(CLIENT_ID, SECRET).unwrap(), secrets, rt_key()));
        let mut endpoints = mock.endpoints();
        endpoints.api = url::Url::parse(&format!("{scheme}://{}", server.0)).unwrap();
        let r = GmailProvider::new(http, endpoints, creds, "pat@example.com").get_raw(SOME_ID).await;
        assert!(matches!(r, Err(ProviderError::Offline(_))), "{what}: {r:?}");
        assert_eq!(server.1.load(std::sync::atomic::Ordering::SeqCst), 1, "{what}");
    }
}

// ---------------- REQ-PRV-40: a message in one call ----------------

/// The row of a message fetched whole is the row its metadata gives, for the mock's mail
/// and for headers in RFC 2047 words, which Gmail decodes in its metadata.
#[tokio::test]
async fn prv_40_a_whole_message_gives_the_same_row_as_its_metadata() {
    let mock = MockGmail::start().await;
    let (p, _) = provider(&mock).await;
    let ids: Vec<String> = mock.with(|s| s.messages.keys().cloned().collect());
    let (rows, err) = p.get_messages_kept(&ids).await;
    assert_eq!((rows.len(), err), (ids.len(), None));
    mock.clear_requests();
    let (whole, err) = p.get_whole_kept(&ids).await;
    assert_eq!(err, None);
    assert_eq!(mock.requests().len(), ids.len(), "one call for each message");
    for ((id, row), (id2, got)) in rows.into_iter().zip(whole) {
        let (meta, raw) = got.unwrap();
        assert_eq!((id.clone(), row.unwrap()), (id2, meta));
        assert_eq!(raw, fini_gmail::mock::raw_of(&mock, &id));
    }
    let raw = "From: =?utf-8?Q?Zo=C3=AB_Q=2C_Ltd?= <zoe@example.org>\r\nto: \"Pat, P\" <pat@example.com>,\r\n =?utf-8?B?w4RubmE=?= <anna@example.org>\r\nSubject: =?utf-8?Q?Caf=C3=A9?=\r\n =?utf-8?Q?_au_lait?=\r\nDelivered-To: a@example.com\r\nDelivered-To: b@example.com\r\nMessage-ID: <w@example.org>\r\n\r\nSubject: not this\r\n";
    mock.with(|s| {
        s.insert_message(fini_gmail::mock::MockMessage {
            id: "words".into(),
            thread_id: "t".into(),
            labels: ["INBOX".to_string()].into(),
            raw: raw.into(),
            internal_date: 5,
            snippet: "not this".into(),
        })
    });
    let (mut whole, _) = p.get_whole_kept(&["words".into(), "gone".into()]).await;
    assert_eq!(whole.pop().unwrap(), ("gone".into(), None));
    let (m, _) = whole.pop().unwrap().1.unwrap();
    let addr = |n: &str, e: &str| Address { name: Some(n.into()), email: e.into() };
    assert_eq!(m.from, Some(addr("Zo\u{eb} Q, Ltd", "zoe@example.org")));
    assert_eq!(m.to, [addr("Pat, P", "pat@example.com"), addr("\u{c4}nna", "anna@example.org")]);
    assert_eq!(m.subject.as_deref(), Some("Caf\u{e9} au lait"));
    assert_eq!(m.delivered_to, ["a@example.com", "b@example.com"]);
    assert_eq!((m.rfc822_message_id.as_deref(), m.provider_thread_id.as_str(), m.internal_date_ms), (Some("<w@example.org>"), "t", 5));
    assert!(m.mailboxes.contains("INBOX"));
}

/// One message whose headers stop Fini's code comes with what Gmail made of them, and the
/// others are whole. A row that lacks its sender takes it from the source, and nothing
/// that Gmail told is changed (D220).
#[tokio::test]
async fn prv_40_a_message_that_cannot_be_read_leaves_the_row() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_mailbox(3, 3, 1_790_000_000_000);
    let (p, _) = provider(&mock).await;
    let clean = fini_gmail::mock::raw_of(&mock, &ids[1]).unwrap();
    let odd = [&clean[..], b"fini-test-fault:headers;"].concat();
    mock.with(|s| s.messages.get_mut(&ids[1]).unwrap().raw = String::from_utf8(odd).unwrap().into());
    let (got, err) = p.get_whole_kept(&ids).await;
    assert_eq!(err, None);
    let sources: Vec<bool> = got.iter().map(|(_, m)| m.as_ref().unwrap().1.is_some()).collect();
    assert_eq!(sources, [true, false, true]);
    let row = got[1].1.clone().unwrap().0;
    assert_eq!(row.subject.as_deref(), Some("Mail 1"));

    use fini_gmail::provider::fill_from_source;
    assert_eq!(fill_from_source(&row, &clean), None, "nothing is missing");
    let bare = fini_provider::model::MessageMeta { from: None, subject: None, ..row.clone() };
    let full = fill_from_source(&bare, &clean).unwrap();
    assert_eq!((&full.from, &full.subject), (&row.from, &row.subject));
    let named = fini_provider::model::MessageMeta { subject: Some("As Gmail told".into()), ..bare };
    assert_eq!(fill_from_source(&named, &clean).unwrap().subject.as_deref(), Some("As Gmail told"));
}

/// One message whose source will not come does not hold up the others: its row comes
/// without it. A refusal stops the rest and keeps what came.
#[tokio::test]
async fn prv_40_a_source_that_fails_leaves_the_row() {
    let mock = MockGmail::start_empty().await;
    let ids = mock.add_mailbox(3, 3, 1_790_000_000_000);
    let (p, _) = provider(&mock).await;
    mock.script(Some("GET"), &format!("messages/{}", ids[1]), 400, "{}", None, 1);
    let (got, err) = p.get_whole_kept(&ids).await;
    assert_eq!(err, None);
    let sources: Vec<bool> = got.iter().map(|(_, m)| m.as_ref().unwrap().1.is_some()).collect();
    assert_eq!(sources, [true, false, true]);
    assert_eq!(got[1].1.as_ref().unwrap().0.subject.as_deref(), Some("Mail 1"));
    mock.script(Some("GET"), &format!("messages/{}", ids[2]), 429, fixtures::ERROR_429, None, 1);
    let (got, err) = p.get_whole_kept(&ids).await;
    assert!(matches!(err, Some(ProviderError::RateLimited { .. })));
    assert_eq!(got.len(), 2);
}
