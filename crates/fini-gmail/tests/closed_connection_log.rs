//! What a second try writes to the log. In a program of its own: whether anyone
//! listens to a log line is remembered for the whole process, so tests running
//! beside this one could hide the line.

use fini_core::secret::MemorySecretStore;
use fini_core::{SecretStore, SecretValue};
use fini_gmail::mock::MockGmail;
use fini_gmail::{http_client, onboarding, GmailProvider, GoogleCredentials, GoogleOAuthClient};
use fini_platform::log::{subscriber_with, ActivityRing, RotatingRedactedWriter};
use fini_provider::model::AccountId;
use fini_provider::Provider;
use std::sync::Arc;

#[tokio::test]
async fn a_second_try_is_logged_once_without_the_message_or_the_address() {
    const ID: &str = "18c1a0000000a001";
    let dir = tempfile::tempdir().unwrap();
    let ring = ActivityRing::new(50);
    let _g = tracing::subscriber::set_default(subscriber_with(RotatingRedactedWriter::new(dir.path()).unwrap(), ring.clone()));
    let mock = MockGmail::start().await;
    mock.register_client("000000000000-test.example", "test-secret");
    let (secrets, key) = (Arc::new(MemorySecretStore::new()), onboarding::refresh_token_key(&AccountId::new("acct-1")));
    secrets.put(&key, &SecretValue::from(mock.issue_refresh_token("000000000000-test.example").as_str())).unwrap();
    let creds = Arc::new(GoogleCredentials::new(GoogleOAuthClient::new("000000000000-test.example", "test-secret").unwrap(), secrets, key));
    let p = GmailProvider::new(http_client(), mock.endpoints(), creds, "pat@example.com");
    mock.hang_up(Some("GET"), "messages/", 1);
    p.get_raw(ID).await.unwrap();
    let lines: Vec<String> = ring.lines().into_iter().map(|l| l.text).filter(|l| l.contains("connection closed")).collect();
    assert_eq!(lines, ["gmail: connection closed before the answer; reading once more kind=messages"]);
}
