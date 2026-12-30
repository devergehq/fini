//! The local Gmail/OAuth mock, re-exported for other crates' tests (feature `test-support`),
//! so they can drive a Google account without naming the provider crate (REQ-PRV-01).

use crate::auth::{AccountAuth, ManualClock};
use crate::google::{BrowserOpener, GoogleAccountSpec, GoogleOrigin};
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
    let (a, secrets) = build(mock, account.into(), address, Default::default(), false);
    (a.provider, a.auth, secrets)
}

/// The same with its calendar, which was granted, and other limits on silence
/// than the app's.
pub fn google_account_with(
    mock: &MockGmail,
    account: impl Into<AccountId>,
    address: &str,
    limits: fini_http::Limits,
) -> crate::google::GoogleAccount {
    build(mock, account.into(), address, limits, true).0
}

fn build(mock: &MockGmail, account: AccountId, address: &str, limits: fini_http::Limits, calendar_granted: bool) -> (crate::google::GoogleAccount, Arc<dyn SecretStore>) {
    mock.register_client(MOCK_CLIENT_ID, MOCK_CLIENT_SECRET);
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    let rt = if calendar_granted { mock.issue_calendar_token(MOCK_CLIENT_ID) } else { mock.issue_refresh_token(MOCK_CLIENT_ID) };
    secrets.put(&crate::google::google_refresh_token_key(&account), &SecretValue::from(rt.as_str())).expect("memory store");
    let spec = GoogleAccountSpec {
        account,
        address: address.into(),
        client_id: MOCK_CLIENT_ID.into(),
        client_secret: MOCK_CLIENT_SECRET.into(),
        origin: GoogleOrigin::Local(mock.origin()),
        secrets: secrets.clone(),
        opener: Arc::new(NoBrowser),
        clock: ManualClock::new(0),
        calendar_granted,
    };
    (crate::google::parts_over(spec, fini_gmail::Http::new(limits)).expect("test client is valid"), secrets)
}
