//! "Remove account and wipe", provider half (15 REQ-SEC-28): revoke Fini's grant at
//! Google's revoke endpoint before the store wipe deletes the tokens.
//!
//! Revoking the refresh token ends the whole grant: every access token dies, a later refresh
//! returns `invalid_grant`, and Fini's entry leaves the account's third-party access page.
//! The outcome is fed into `fini_store::Store::wipe_account`, which deletes the Keychain
//! items whatever happened here.

use crate::oauth::GoogleEndpoints;
use crate::onboarding::refresh_token_key;
use fini_core::wipe::RevokeOutcome;
use fini_core::{AccountId, SecretStore};

/// Revoke `account`'s Google grant. `None` when no refresh token is stored (nothing to
/// revoke); otherwise the outcome, which is `Failed` when Google could not be reached or did
/// not accept the token (the wipe report then tells the user to check the access page).
pub async fn revoke_grant(http: &crate::Http, endpoints: &GoogleEndpoints, secrets: &dyn SecretStore, account: &AccountId) -> Option<RevokeOutcome> {
    let token = match secrets.get(&refresh_token_key(account)) {
        Ok(Some(t)) => t,
        Ok(None) => return None,
        Err(e) => return Some(RevokeOutcome::Failed(format!("could not read the token: {e}"))),
    };
    let token = String::from_utf8_lossy(token.expose()).into_owned();
    let resp = http.send(http.request(reqwest::Method::POST, endpoints.revoke.clone()).form(&[("token", token.as_str())])).await;
    Some(match resp {
        Ok(r) if r.status().is_success() => RevokeOutcome::Revoked,
        Ok(r) => {
            let status = r.status().as_u16();
            let body: serde_json::Value = r.text().await.ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(serde_json::Value::Null);
            let err = body.get("error").and_then(|e| e.as_str()).unwrap_or("");
            if err == "invalid_token" {
                RevokeOutcome::Failed("Google did not recognise the token (already revoked or expired)".into())
            } else {
                RevokeOutcome::Failed(format!("Google answered {status} {err}").trim_end().to_string())
            }
        }
        Err(e) => RevokeOutcome::Failed(format!("could not reach Google: {}", if e.unreached() { "offline".to_string() } else { e.to_string() })),
    })
}
