//! The local Gmail/OAuth mock, re-exported for other crates' tests (feature `test-support`),
//! so they can drive a Google account without naming the provider crate (REQ-PRV-01).

use crate::auth::{AccountAuth, ManualClock};
use crate::google::{google_account, BrowserOpener, GoogleAccountSpec, GoogleOrigin};
use fini_core::secret::MemorySecretStore;
use fini_core::{SecretStore, SecretValue};
use fini_provider::{AccountId, Provider};
use std::sync::Arc;

pub use fini_gmail::mock::{fixtures, LoggedRequest, MockGmail, MockMessage, MockState};
/// The send-as wire shape the mock serves (`users.settings.sendAs`).
pub use fini_gmail::wire::SendAs;

pub const MOCK_CLIENT_ID: &str = "000000000000-test.example";
pub const MOCK_CLIENT_SECRET: &str = "test-secret";

/// A browser that opens nothing.
pub struct NoBrowser;

#[async_trait::async_trait]
impl BrowserOpener for NoBrowser {
    async fn open(&self, _url: &url::Url) {}
}

/// One call: registers the test client with `mock`, issues a refresh token into a fresh
/// `MemorySecretStore`, and builds the account's provider and auth on the mock's origin.
pub fn google_account_on_mock(
    mock: &MockGmail,
    account: impl Into<AccountId>,
    address: &str,
) -> (Arc<dyn Provider>, Arc<dyn AccountAuth>, Arc<dyn SecretStore>) {
    let account = account.into();
    mock.register_client(MOCK_CLIENT_ID, MOCK_CLIENT_SECRET);
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    let rt = mock.issue_refresh_token(MOCK_CLIENT_ID);
    secrets.put(&crate::google::google_refresh_token_key(&account), &SecretValue::from(rt.as_str())).expect("memory store");
    let (p, a) = google_account(GoogleAccountSpec {
        account,
        address: address.into(),
        client_id: MOCK_CLIENT_ID.into(),
        client_secret: MOCK_CLIENT_SECRET.into(),
        origin: GoogleOrigin::Local(mock.origin()),
        secrets: secrets.clone(),
        opener: Arc::new(NoBrowser),
        clock: ManualClock::new(0),
        calendar_granted: false,
    })
    .expect("test client is valid");
    (p, a, secrets)
}
