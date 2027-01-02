//! Secrets (15 D1, REQ-SEC-01..04, decisions D84).
//!
//! Every secret Fini holds goes through the [`SecretStore`] trait, which
//! this crate declares and fini-platform implements (macOS data-protection
//! Keychain, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, Fini's
//! Team-ID access group; Windows Credential Manager split over numbered
//! entries). [`MemorySecretStore`] is an in-memory implementation for tests
//! and for code that needs a store before the platform one is wired.
//!
//! Secret values are zeroed when dropped and never print: `Debug` shows
//! `SecretValue(***)` / `AccessToken(***)`.

use crate::ids::AccountId;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// Keychain service name for every Fini item (14 REQ-PLT-06).
pub const KEYCHAIN_SERVICE: &str = "Fini";
/// Service prefix used by the dev-build login-keychain fallback (15 D1).
pub const DEV_SERVICE_PREFIX: &str = "dev.fini.";

/// The nine secret kinds of 15 D1.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum SecretKind {
    GoogleRefreshToken,
    GoogleClientSecret,
    MicrosoftRefreshToken,
    ImapSmtpPassword,
    JmapToken,
    ImapOAuthRefreshToken,
    CacheRootKey,
    McpClientToken,
    ModelEndpointApiKey,
}

impl SecretKind {
    pub const ALL: [SecretKind; 9] = [
        SecretKind::GoogleRefreshToken,
        SecretKind::GoogleClientSecret,
        SecretKind::MicrosoftRefreshToken,
        SecretKind::ImapSmtpPassword,
        SecretKind::JmapToken,
        SecretKind::ImapOAuthRefreshToken,
        SecretKind::CacheRootKey,
        SecretKind::McpClientToken,
        SecretKind::ModelEndpointApiKey,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            SecretKind::GoogleRefreshToken => "google-refresh",
            SecretKind::GoogleClientSecret => "google-client-secret",
            SecretKind::MicrosoftRefreshToken => "microsoft-refresh",
            SecretKind::ImapSmtpPassword => "imap-password",
            SecretKind::JmapToken => "jmap-token",
            SecretKind::ImapOAuthRefreshToken => "imap-oauth-refresh",
            SecretKind::CacheRootKey => "cache-root-key",
            SecretKind::McpClientToken => "mcp-client-token",
            SecretKind::ModelEndpointApiKey => "model-endpoint-key",
        }
    }
}

/// Identifies one secret item.
///
/// `account` scopes per-account secrets (refresh tokens, passwords) so an
/// account wipe can delete them all (REQ-SEC-28). `name` distinguishes
/// several items of one kind (an OAuth client id, an MCP client name).
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct SecretKey {
    pub kind: SecretKind,
    pub account: Option<AccountId>,
    pub name: Option<String>,
}

impl SecretKey {
    pub fn new(kind: SecretKind) -> Self {
        SecretKey { kind, account: None, name: None }
    }
    pub fn for_account(kind: SecretKind, account: AccountId) -> Self {
        SecretKey { kind, account: Some(account), name: None }
    }
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
    /// The store's single cache root key (15 D2).
    pub fn cache_root() -> Self {
        SecretKey::new(SecretKind::CacheRootKey)
    }

    /// The Keychain `kSecAttrAccount` value: `<kind>/<account>/<name>`.
    pub fn item_account(&self) -> String {
        format!(
            "{}/{}/{}",
            self.kind.slug(),
            self.account.as_ref().map(|a| a.as_str()).unwrap_or("-"),
            self.name.as_deref().unwrap_or("-")
        )
    }
}

/// Secret bytes, zeroed on drop, never printed.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct SecretValue(Vec<u8>);

impl SecretValue {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        SecretValue(bytes.into())
    }
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
    /// Copy out into a buffer that is itself zeroed on drop.
    pub fn to_zeroizing(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(self.0.clone())
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<&str> for SecretValue {
    fn from(s: &str) -> Self {
        SecretValue(s.as_bytes().to_vec())
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue(***)")
    }
}

/// An OAuth access token. Held only in process memory, zeroed on drop
/// (REQ-SEC-02), never printed (REQ-SEC-04). It deliberately has no
/// `Display`; use [`AccessToken::bearer_header`] to build the header.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct AccessToken {
    token: String,
    /// Expiry, ms since epoch.
    #[zeroize(skip)]
    pub expires_at_ms: i64,
}

impl AccessToken {
    pub fn new(token: impl Into<String>, expires_at_ms: i64) -> Self {
        AccessToken { token: token.into(), expires_at_ms }
    }
    pub fn expose(&self) -> &str {
        &self.token
    }
    /// `Bearer <token>`, in a buffer zeroed on drop.
    pub fn bearer_header(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("Bearer {}", self.token))
    }
    pub fn is_expired(&self, now_ms: i64) -> bool {
        now_ms >= self.expires_at_ms
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AccessToken(***, expires_at_ms: {})", self.expires_at_ms)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SecretStoreError {
    /// Release build without the provisioning profile (macOS
    /// `errSecMissingEntitlement`, -34018): refuse to store (15 D1).
    MissingEntitlement,
    /// The platform store refused for another reason; never contains the
    /// secret value.
    Platform(String),
    Unsupported,
}

impl fmt::Display for SecretStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretStoreError::MissingEntitlement => {
                f.write_str("Fini cannot use the Keychain: the app's provisioning profile is missing")
            }
            SecretStoreError::Platform(m) => write!(f, "secret store error: {m}"),
            SecretStoreError::Unsupported => f.write_str("secret store unsupported on this platform"),
        }
    }
}
impl std::error::Error for SecretStoreError {}

/// The OS credential store (15 D1). Implemented in fini-platform.
/// Synchronous: Keychain and Credential Manager calls are.
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError>;
    fn put(&self, key: &SecretKey, value: &SecretValue) -> Result<(), SecretStoreError>;
    /// Store it only if there is none yet, whatever [`SecretStore::get`]
    /// said. `Ok(false)` if there is one; it stays as it is.
    fn add(&self, key: &SecretKey, value: &SecretValue) -> Result<bool, SecretStoreError>;
    /// Delete one item; `Ok(false)` if it did not exist.
    fn delete(&self, key: &SecretKey) -> Result<bool, SecretStoreError>;
    /// Every key held, for wipe and diagnostics. Never returns values.
    fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError>;

    /// Delete every item scoped to `account` (REQ-SEC-28). Returns the
    /// count deleted.
    fn delete_account(&self, account: &AccountId) -> Result<usize, SecretStoreError> {
        let mut n = 0;
        for k in self.keys()?.into_iter().filter(|k| k.account.as_ref() == Some(account)) {
            if self.delete(&k)? {
                n += 1;
            }
        }
        Ok(n)
    }
}

impl<T: SecretStore + ?Sized> SecretStore for std::sync::Arc<T> {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
        (**self).get(key)
    }
    fn put(&self, key: &SecretKey, value: &SecretValue) -> Result<(), SecretStoreError> {
        (**self).put(key, value)
    }
    fn add(&self, key: &SecretKey, value: &SecretValue) -> Result<bool, SecretStoreError> {
        (**self).add(key, value)
    }
    fn delete(&self, key: &SecretKey) -> Result<bool, SecretStoreError> {
        (**self).delete(key)
    }
    fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
        (**self).keys()
    }
}

/// In-memory `SecretStore`. Nothing touches disk.
#[derive(Default)]
pub struct MemorySecretStore {
    items: Mutex<BTreeMap<SecretKey, SecretValue>>,
    refuse: bool,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
    /// A store that behaves like a release build missing its profile.
    pub fn without_entitlement() -> Self {
        MemorySecretStore { items: Mutex::default(), refuse: true }
    }
    pub fn len(&self) -> usize {
        self.items.lock().unwrap().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, SecretStoreError> {
        if self.refuse {
            return Err(SecretStoreError::MissingEntitlement);
        }
        Ok(self.items.lock().unwrap().get(key).cloned())
    }
    fn put(&self, key: &SecretKey, value: &SecretValue) -> Result<(), SecretStoreError> {
        if self.refuse {
            return Err(SecretStoreError::MissingEntitlement);
        }
        self.items.lock().unwrap().insert(key.clone(), value.clone());
        Ok(())
    }
    fn add(&self, key: &SecretKey, value: &SecretValue) -> Result<bool, SecretStoreError> {
        if self.refuse {
            return Err(SecretStoreError::MissingEntitlement);
        }
        let mut items = self.items.lock().unwrap();
        let new = !items.contains_key(key);
        items.entry(key.clone()).or_insert_with(|| value.clone());
        Ok(new)
    }
    fn delete(&self, key: &SecretKey) -> Result<bool, SecretStoreError> {
        if self.refuse {
            return Err(SecretStoreError::MissingEntitlement);
        }
        Ok(self.items.lock().unwrap().remove(key).is_some())
    }
    fn keys(&self) -> Result<Vec<SecretKey>, SecretStoreError> {
        if self.refuse {
            return Err(SecretStoreError::MissingEntitlement);
        }
        Ok(self.items.lock().unwrap().keys().cloned().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_never_print() {
        let v = SecretValue::from("1//refresh-abc");
        let t = AccessToken::new("ya29.secret-token", 5);
        assert!(!format!("{v:?}").contains("refresh-abc"));
        assert!(!format!("{t:?}").contains("ya29"));
        assert_eq!(&*t.bearer_header(), "Bearer ya29.secret-token");
    }

    #[test]
    fn memory_store_round_trip_and_account_delete() {
        let s = MemorySecretStore::new();
        let a: AccountId = "acct-1".into();
        s.put(&SecretKey::for_account(SecretKind::GoogleRefreshToken, a.clone()), &"r1".into()).unwrap();
        s.put(&SecretKey::for_account(SecretKind::GoogleRefreshToken, "acct-2".into()), &"r2".into()).unwrap();
        s.put(&SecretKey::cache_root(), &SecretValue::new(vec![7u8; 32])).unwrap();
        assert_eq!(s.delete_account(&a).unwrap(), 1);
        assert_eq!(s.len(), 2);
        assert_eq!(s.get(&SecretKey::cache_root()).unwrap().unwrap().len(), 32);
        // `add` never replaces, through an `Arc` too.
        let s = std::sync::Arc::new(s);
        assert!(!SecretStore::add(&s, &SecretKey::cache_root(), &"another".into()).unwrap());
        assert_eq!(s.get(&SecretKey::cache_root()).unwrap().unwrap().expose(), [7u8; 32]);
        assert!(SecretStore::add(&s, &SecretKey::for_account(SecretKind::GoogleRefreshToken, a), &"r3".into()).unwrap());
        assert_eq!(s.len(), 3);
        assert_eq!(MemorySecretStore::without_entitlement().put(&SecretKey::cache_root(), &"x".into()), Err(SecretStoreError::MissingEntitlement));
    }
}
