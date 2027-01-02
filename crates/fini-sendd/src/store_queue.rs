//! The scheduled-send queue over `fini_store::Store`, and the Google access-token source
//! `fini-sendd` sends with.

use std::collections::HashMap;
use std::sync::Arc;

use fini_core::secret::AccessToken;
use fini_core::send::BoxFuture;
use fini_core::{AccountId, SecretStore, SendError};
use fini_platform::lock::WriterLock;
use fini_store::queue::ScheduledStatus;
use fini_store::{Store, StorePaths};

use crate::{ScheduledOutcome, ScheduledQueue, ScheduledSend};

/// The provider name the store's queue uses for Gmail.
pub const GMAIL: &str = "gmail";

/// `ScheduledQueue` over the SQLCipher store. Opened only under `writer.lock` (the lock
/// `run` holds and lends), and dropped before the lock is released.
pub struct StoreQueue {
    store: Store,
    now_ms: fn() -> i64,
}

impl StoreQueue {
    /// Open the store while `lock` (held by the caller) is held. `None`: another store is taking
    /// its place, and only the app finishes that (D271).
    pub fn open(paths: StorePaths, secrets: &dyn SecretStore, lock: &WriterLock) -> Result<Option<Self>, String> {
        match Store::open_under_lock(paths, secrets, lock) {
            Ok(store) => Ok(Some(StoreQueue { store, now_ms: wall_ms })),
            Err(fini_store::StoreError::Swapping) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }
}

fn wall_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl ScheduledQueue for StoreQueue {
    fn due(&mut self, now_ms: i64) -> Result<Vec<ScheduledSend>, String> {
        Ok(self
            .store
            .due_sends(now_ms)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|r| r.provider == GMAIL)
            .map(|r| ScheduledSend { id: r.id, message: r.message, due_at_ms: r.due_at_ms })
            .collect())
    }

    fn record(&mut self, id: &str, outcome: &ScheduledOutcome) -> Result<(), String> {
        let status = match outcome {
            ScheduledOutcome::Sent(receipt) => ScheduledStatus::Sent(receipt.message.as_str().to_owned()),
            ScheduledOutcome::Failed(why) => ScheduledStatus::Failed(why.clone()),
            ScheduledOutcome::Overdue => ScheduledStatus::Overdue,
            ScheduledOutcome::DraftGone => ScheduledStatus::DraftGone,
            ScheduledOutcome::Retry(why) => ScheduledStatus::Retry(why.clone()),
        };
        self.store.record_send(id, &status, (self.now_ms)()).map_err(|e| e.to_string())
    }

    fn remaining_gmail(&self) -> Result<usize, String> {
        self.store.remaining_scheduled(GMAIL).map_err(|e| e.to_string())
    }
}

/// Access tokens for `fini-sendd`: refreshed from each account's refresh token and OAuth
/// client in the shared Keychain access group (15 D1, REQ-PLT-27). Never written to disk.
pub struct GoogleTokens {
    secrets: Arc<dyn SecretStore>,
    endpoints: fini_gmail::GoogleEndpoints,
    http: fini_gmail::Http,
    creds: tokio::sync::Mutex<HashMap<AccountId, Arc<fini_gmail::GoogleCredentials>>>,
}

impl GoogleTokens {
    pub fn new(secrets: Arc<dyn SecretStore>) -> Self {
        Self::with_endpoints(secrets, fini_gmail::GoogleEndpoints::default())
    }

    /// Tests point this at the local mock.
    pub fn with_endpoints(secrets: Arc<dyn SecretStore>, endpoints: fini_gmail::GoogleEndpoints) -> Self {
        GoogleTokens { secrets, endpoints, http: fini_gmail::http_client(), creds: Default::default() }
    }

    fn client_for(&self, account: &AccountId) -> Option<fini_gmail::GoogleOAuthClient> {
        use fini_gmail::onboarding::{override_client_key, shared_client_key, ClientRef, GoogleClientRegistry};
        let reg = GoogleClientRegistry::new(&*self.secrets);
        reg.load(&ClientRef(override_client_key(account))).or_else(|| reg.load(&ClientRef(shared_client_key())))
    }
}

impl fini_send::AccessTokenSource for GoogleTokens {
    fn access_token<'a>(&'a self, account: &'a AccountId) -> BoxFuture<'a, Result<AccessToken, SendError>> {
        Box::pin(async move {
            let creds = {
                let mut map = self.creds.lock().await;
                match map.get(account) {
                    Some(c) => c.clone(),
                    None => {
                        let client = self.client_for(account).ok_or(SendError::AuthExpired)?;
                        let c = Arc::new(fini_gmail::GoogleCredentials::new(
                            client,
                            self.secrets.clone(),
                            fini_gmail::onboarding::refresh_token_key(account),
                        ));
                        map.insert(account.clone(), c.clone());
                        c
                    }
                }
            };
            match creds.access_token(&self.http, &self.endpoints).await {
                // Tokens live under an hour; this run is over long before.
                Ok(t) => Ok(AccessToken::new(t, wall_ms() + 50 * 60_000)),
                Err(fini_gmail::oauth::TokenError::Auth(_)) => Err(SendError::AuthExpired),
                Err(e) => Err(SendError::Transient(e.to_string())),
            }
        })
    }
}
