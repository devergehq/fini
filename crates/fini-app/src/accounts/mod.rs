//! Adding and removing accounts (Settings › Accounts › + and −; REQ-PRV-29,
//! REQ-USR-25, D126).
//!
//! The add flow is: the picker (four tiles, only Google enabled in M1), the
//! client ID step on the first Google account only (REQ-PRV-32), the
//! provider's own sign-in and consent in the browser, then exactly one Fini
//! screen — the account's name, colour and the Mine / client choice with one
//! Confirm button — after which the sheet closes and the account syncs. The
//! picker and client step come before consent; nothing but Confirm comes
//! after it.
//!
//! [`AddAccount`] is the flow's state; it does no I/O. The sign-in it asks
//! for is a future ([`sign_in`]) the caller runs on the app's tokio runtime,
//! and [`commit`] hands the confirmed account to the integration (through
//! [`Hub::connect`]) and to compose (`ComposeEngine::register`).

use crate::compose::engine::Backend;
use crate::compose::EngineRef;
use crate::integration::engine::{Hub, NewAccount};
use crate::settings::Settings;
use crate::state::mailbox::Mailbox;
use crate::views::main::model::SharedRef;
use fini_core::account::Ownership;
use fini_core::send::BoxFuture;
use fini_core::wipe::{RevokeOutcome, WipeReport};
use fini_core::{AccessToken, SecretStore, SendError};
use fini_provider::catalog::{add_account_tiles, BuildProviders, ProviderTile};
use fini_provider::{AccountId, ProviderKind};
use fini_sync::auth::Clock;
use fini_sync::{google_account_parts, AccessTokenError, BrowserOpener, GoogleAccessTokens, GoogleAccountSpec, GoogleOrigin, SyncStore};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

pub mod leaving;
pub mod opening;

/// Where new accounts are connected: the OAuth origin, the secret store, the
/// browser, the sync store and (for Remove) the store to wipe.
#[derive(Clone)]
pub struct Connector {
    pub origin: GoogleOrigin,
    pub secrets: Arc<dyn SecretStore>,
    pub opener: Arc<dyn BrowserOpener>,
    pub clock: Arc<dyn Clock>,
    /// Every account's sync store.
    pub store: Arc<dyn SyncStore>,
    /// The encrypted store Remove wipes (REQ-SEC-28..30); `None` keeps
    /// Remove to the model and the Keychain's refresh token.
    pub wipe: Option<Arc<fini_store::Store>>,
}

thread_local! {
    static CONNECTOR: RefCell<Option<Rc<Connector>>> = const { RefCell::new(None) };
}

/// Install the connector Settings' + and − use (main.rs at startup; tests).
pub fn install(c: Connector) {
    CONNECTOR.with(|x| *x.borrow_mut() = Some(Rc::new(c)));
}

pub fn connector() -> Option<Rc<Connector>> {
    CONNECTOR.with(|x| x.borrow().clone())
}

/// Why this run has no connector. Every start looks again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoConnector {
    /// The Keychain refuses, or its answers don't agree.
    Keychain,
    /// It has no key for the store that is there (D262): it said so twice, in two
    /// ways. Nothing less counts as missing (D270).
    KeyMissing,
    /// The store does not open.
    Store,
}

impl NoConnector {
    fn of(e: &fini_store::StoreError) -> NoConnector {
        match e {
            fini_store::StoreError::Secret(_) => NoConnector::Keychain,
            fini_store::StoreError::KeyMissing => NoConnector::KeyMissing,
            _ => NoConnector::Store,
        }
    }

    /// What the person reads, in Settings and in the banner (D270).
    pub fn says(self) -> &'static str {
        match self {
            NoConnector::KeyMissing => "Fini can't open the mail stored on this Mac, because its key is missing from the Keychain. Quit Fini and open it again.",
            NoConnector::Keychain => "Fini can't use the Keychain, so your accounts can't connect. Quit Fini and open it again.",
            NoConnector::Store => "Fini can't open the mail stored on this Mac. Quit Fini and open it again.",
        }
    }
}

thread_local! {
    static WHY_NOT: std::cell::Cell<Option<NoConnector>> = const { std::cell::Cell::new(None) };
}

/// Accounts can't connect in this run, and this is why. The banner says it once:
/// a click takes it away, and the next start says it again if it is still so.
pub fn not_available(shared: &SharedRef, why: NoConnector) {
    WHY_NOT.set(Some(why));
    crate::views::main::model::notice(shared, why.says().into());
}

pub fn why_not() -> Option<NoConnector> {
    WHY_NOT.get()
}

/// What Settings' + says without a connector: why, or that this build has none.
pub fn cannot_add() -> &'static str {
    why_not().map_or("Accounts cannot be added in this build", NoConnector::says)
}

/// A Fini screen of the add-account sheet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Picker,
    Client,
    /// "Continue in your browser": shown while the provider's own screens are up.
    Waiting,
    Confirm,
}

/// The one screen after consent (REQ-PRV-29).
#[derive(Clone, Debug, PartialEq)]
pub struct ConfirmForm {
    /// Where the sign-in is.
    pub account: AccountId,
    /// The account in Settings that it is for (D263): the form starts with what
    /// that one is called, and Confirm goes to no other.
    pub into: Option<AccountId>,
    pub address: String,
    pub name: String,
    /// 1..=8, the Settings swatches.
    pub colour: u8,
    pub ownership: Ownership,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Picker,
    Client { client_id: String, client_secret: String },
    Waiting { account: AccountId },
    Confirm(ConfirmForm),
    Failed(String),
}

impl Step {
    pub fn screen(&self) -> Option<Screen> {
        match self {
            Step::Picker | Step::Failed(_) => Some(Screen::Picker),
            Step::Client { .. } => Some(Screen::Client),
            Step::Waiting { .. } => Some(Screen::Waiting),
            Step::Confirm(_) => Some(Screen::Confirm),
        }
    }
}

/// What the sign-in learned: the account's primary address and name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedIn {
    pub account: AccountId,
    pub address: String,
    pub display_name: String,
    /// What the store has at this address.
    pub stored: Vec<fini_core::Account>,
}

/// The add-account sheet's state.
#[derive(Clone, Debug)]
pub struct AddAccount {
    pub step: Step,
    pub tiles: Vec<ProviderTile>,
    /// The picker row the keyboard and Continue act on (onboarding frame,
    /// D151): the first enabled provider until 1–4 or ↑ ↓ moves it.
    pub selected: usize,
    /// Every Fini screen shown, in order, each marked whether it came
    /// after the consent callback returned (the D126 count).
    pub shown: Vec<(Screen, bool)>,
    consent_returned: bool,
}

impl AddAccount {
    /// Open the picker. M1 builds Google only (02 tier table).
    pub fn new() -> AddAccount {
        let tiles = add_account_tiles(BuildProviders::MVP);
        let selected = tiles.iter().position(|t| t.enabled).unwrap_or(0);
        let mut a = AddAccount { step: Step::Picker, tiles, selected, shown: vec![], consent_returned: false };
        a.show();
        a
    }

    /// Select picker row `i` if its provider is in this build.
    pub fn select(&mut self, i: usize) -> bool {
        if self.tiles.get(i).is_some_and(|t| t.enabled) {
            self.selected = i;
            true
        } else {
            false
        }
    }

    /// Move the picker selection by `d` over the enabled rows.
    pub fn step_selection(&mut self, d: i64) {
        let enabled: Vec<usize> = self.tiles.iter().enumerate().filter(|(_, t)| t.enabled).map(|(i, _)| i).collect();
        if enabled.is_empty() {
            return;
        }
        let at = enabled.iter().position(|&i| i == self.selected).unwrap_or(0) as i64;
        self.selected = enabled[(at + d).rem_euclid(enabled.len() as i64) as usize];
    }

    fn show(&mut self) {
        if let Some(s) = self.step.screen() {
            if self.shown.last() != Some(&(s, self.consent_returned)) {
                self.shown.push((s, self.consent_returned));
            }
        }
    }

    fn go(&mut self, s: Step) {
        self.step = s;
        self.show();
    }

    /// Fini screens shown after the consent callback returned.
    pub fn screens_after_consent(&self) -> Vec<Screen> {
        self.shown.iter().filter(|(_, after)| *after).map(|(s, _)| *s).collect()
    }

    /// Choose a tile. Disabled tiles do nothing. Google goes to the client
    /// step when no shared client is stored (first Google account only,
    /// REQ-PRV-32), else straight to sign-in: returns the account to sign in.
    pub fn choose(&mut self, kind: ProviderKind, secrets: &dyn SecretStore, settings: &Settings) -> Option<AccountId> {
        let enabled = self.tiles.iter().any(|t| t.kind == kind && t.enabled);
        if !enabled || kind != ProviderKind::Gmail || !matches!(self.step, Step::Picker | Step::Failed(_)) {
            return None;
        }
        if fini_sync::google_shared_client(secrets).is_none() {
            self.go(Step::Client { client_id: String::new(), client_secret: String::new() });
            return None;
        }
        let account = new_account_id(settings);
        self.go(Step::Waiting { account: account.clone() });
        Some(account)
    }

    /// The client step's Continue: store the shared client, then sign in.
    pub fn submit_client(&mut self, secrets: &dyn SecretStore, settings: &Settings) -> Result<AccountId, String> {
        let Step::Client { client_id, client_secret } = &self.step else { return Err("not at the client step".into()) };
        fini_sync::set_google_shared_client(secrets, client_id.trim(), client_secret.trim()).map_err(|e| e.to_string())?;
        let account = new_account_id(settings);
        self.go(Step::Waiting { account: account.clone() });
        Ok(account)
    }

    /// The consent callback returned (or the sign-in failed).
    pub fn signed_in(&mut self, r: Result<SignedIn, String>, settings: &Settings, compose: &EngineRef) {
        match r {
            Ok(s) => {
                self.consent_returned = true;
                // One that is in Settings keeps what it is called there (D263).
                if let Some(a) = in_settings(settings, &s.address, compose, None).and_then(|id| settings.account(id.as_str())) {
                    let form = ConfirmForm { account: s.account, into: Some(a.account_id()), address: a.address.clone(), name: a.name.clone(), colour: a.color, ownership: a.ownership() };
                    return self.go(Step::Confirm(form));
                }
                // The account's name is its label ("Deverge"), not the sender's
                // name: the sidebar and the reader's chip show it (D158).
                let name = crate::settings::accounts::default_name(&s.address);
                // As it was, for an account that comes back. The person confirms it.
                let ownership = lost(&s.stored, settings).map_or(Ownership::Mine, |a| a.ownership);
                let used: Vec<u8> = settings.accounts.iter().map(|a| a.color).collect();
                let colour = (1..=8).find(|c| !used.contains(c)).unwrap_or(1);
                self.go(Step::Confirm(ConfirmForm { account: s.account, into: None, address: s.address, name, colour, ownership }));
            }
            Err(e) => self.go(Step::Failed(e)),
        }
    }

    pub fn form_mut(&mut self) -> Option<&mut ConfirmForm> {
        match &mut self.step {
            Step::Confirm(f) => Some(f),
            _ => None,
        }
    }
}

impl Default for AddAccount {
    fn default() -> Self {
        AddAccount::new()
    }
}

/// Where Fini looks for a Google client JSON at launch (REQ-PRV-03, D128), in
/// order: `FINI_GOOGLE_CLIENT_JSON`, `google-client.json` in the support
/// directory, then the git-ignored `config/google-client.json` in the source tree.
pub fn google_client_file_candidates() -> Vec<std::path::PathBuf> {
    let mut v = Vec::new();
    if let Ok(p) = std::env::var("FINI_GOOGLE_CLIENT_JSON") {
        v.push(std::path::PathBuf::from(p));
    }
    v.push(crate::settings::support_dir().join("google-client.json"));
    v.push(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/google-client.json"));
    v
}

/// The id of a new account. It is random, so no account ever gets the id of
/// one that was here before, with what may still be stored under it.
pub fn new_account_id(settings: &Settings) -> AccountId {
    loop {
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).expect("OS randomness");
        let id = format!("google-{:016x}", u64::from_be_bytes(b));
        if settings.account(&id).is_none() {
            return AccountId::new(id);
        }
    }
}

fn spec(c: &Connector, account: &AccountId, address: &str, calendar_granted: bool) -> Result<GoogleAccountSpec, String> {
    let (client_id, client_secret) = fini_sync::google_shared_client(c.secrets.as_ref()).ok_or("No Google OAuth client is stored")?;
    Ok(GoogleAccountSpec {
        account: account.clone(),
        address: address.into(),
        client_id,
        client_secret,
        origin: c.origin.clone(),
        secrets: c.secrets.clone(),
        opener: c.opener.clone(),
        clock: c.clock.clone(),
        calendar_granted,
    })
}

/// Sign in to `account`: the provider's browser screens through the
/// connector's opener, then the primary send-as address. Run it on the app's
/// runtime; hand the result to [`AddAccount::signed_in`].
pub fn sign_in(c: &Connector, account: AccountId) -> impl std::future::Future<Output = Result<SignedIn, String>> + Send + 'static {
    let parts = spec(c, &account, "", false).and_then(|s| google_account_parts(s).map_err(|e| e.to_string()));
    let store = c.wipe.clone();
    async move {
        let parts = parts?;
        parts.auth.reauthenticate().await.map_err(|e| format!("Sign-in did not finish: {e:?}"))?;
        let aliases = parts.provider.list_send_as().await.map_err(|e| format!("Could not read the account's address: {e:?}"))?;
        let primary = aliases.iter().find(|a| a.is_primary).or(aliases.first()).ok_or("The account has no address")?;
        let stored = store.and_then(|s| s.accounts_at(&primary.email, ProviderKind::Gmail).ok()).unwrap_or_default();
        Ok(SignedIn { account, address: primary.email.clone(), display_name: primary.display_name.clone().unwrap_or_default(), stored })
    }
}

/// Fini-send's token source over one account's Google tokens.
pub struct SendTokens(pub Arc<GoogleAccessTokens>);

impl fini_send::AccessTokenSource for SendTokens {
    fn access_token<'a>(&'a self, _account: &'a AccountId) -> BoxFuture<'a, Result<AccessToken, SendError>> {
        Box::pin(async move {
            match self.0.access_token().await {
                // Google's access tokens live an hour; refresh well before.
                Ok(t) => Ok(AccessToken::new(t, now_ms() + 50 * 60_000)),
                Err(AccessTokenError::Auth(_)) => Err(SendError::AuthExpired),
                Err(AccessTokenError::Transient(e)) => Err(SendError::Transient(e)),
            }
        })
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Confirm: write the account into Settings, hand it to the integration
/// (which starts syncing it) and register it with compose. The sheet closes.
/// Returns the id it has: that of the account in Settings with this address
/// (D263), or its old one, if the address was here before (D260).
pub fn commit(form: &ConfirmForm, c: &Connector, settings: &mut Settings, hub: &Hub, compose: &EngineRef) -> Result<AccountId, String> {
    if settings.unopened {
        // It may be there already, or on its way out.
        return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).to_string());
    }
    let form = &ConfirmForm { account: as_before(form, c, settings, hub, compose)?, ..form.clone() };
    let id = form.account.as_str().to_string();
    match settings.account_mut(&id) {
        None => {
            settings.add_account(&id, ProviderKind::Gmail, &form.address, &form.name, form.ownership);
        }
        Some(a) => {
            a.name = form.name.clone();
            if a.ownership() != form.ownership {
                settings.set_ownership(&id, form.ownership)?;
            }
        }
    }
    settings.set_account_colour(&id, form.colour)?;
    let calendar = settings.account(&id).is_some_and(|a| a.calendar_access);
    let parts = google_account_parts(spec(c, &form.account, &form.address, calendar)?).map_err(|e| e.to_string())?;
    let send = Arc::new(fini_send::GmailSendProvider::with_base_url(parts.tokens.api_base(), Arc::new(SendTokens(parts.tokens.clone()))));
    connect(&form.account, settings, hub, compose, Linked { provider: parts.provider, auth: parts.auth, store: c.store.clone(), clock: c.clock.clone(), send, calendar: Some(parts.calendar) })?;
    remember_address(c, settings, &form.account);
    if let Err(e) = delete_copy(c, settings, &form.account, &form.account) {
        tracing::warn!(account = %form.account.as_str(), error = %e, "accounts: a second copy of its sign-in is still in the Keychain");
    }
    Ok(form.account.clone())
}

/// Of the accounts that the store has at an address, the one Settings lost
/// (D257). Never one that is being removed.
fn lost<'a>(at: &'a [fini_core::Account], settings: &Settings) -> Option<&'a fini_core::Account> {
    at.iter().find(|a| settings.account(a.id.as_str()).is_none() && !settings.removing.iter().any(|r| r.id == a.id.as_str()))
}

/// The accounts that Settings has at an address.
fn at_address<'a>(settings: &'a Settings, address: &'a str) -> impl Iterator<Item = &'a crate::settings::model::AccountSettings> {
    settings.accounts.iter().filter(move |a| a.kind() == ProviderKind::Gmail && !a.address.is_empty() && a.address.eq_ignore_ascii_case(address))
}

/// The one of them that a new sign-in is for: the one chosen before, else rather
/// one that is not connected. Never one that was removed in this run and is in an
/// old copy of the file.
fn in_settings(settings: &Settings, address: &str, compose: &EngineRef, chosen: Option<&AccountId>) -> Option<AccountId> {
    let e = compose.borrow();
    let at: Vec<_> = at_address(settings, address).map(|a| a.account_id()).filter(|a| e.may_connect(a) || e.backends.contains_key(a)).collect();
    at.iter().find(|a| chosen == Some(*a)).or_else(|| at.iter().find(|a| e.may_connect(a))).or(at.first()).cloned()
}

/// Connected, with a sign-in that sync has nothing against.
fn signed_in_and_well(c: &Connector, hub: &Hub, compose: &EngineRef, account: &AccountId) -> bool {
    compose.borrow().backends.contains_key(account)
        && matches!(c.secrets.get(&fini_sync::google_refresh_token_key(account)), Ok(Some(_)))
        && hub.status.lock().unwrap().get(account).is_none_or(|s| s.state.allows_network())
}

/// The id for an account that is being added. One that is in Settings, or that
/// Settings lost, has its old id, and the new sign-in goes there. If that can't
/// be saved nothing is added, and the sign-in stays where it is for the next try.
/// A sign-in of its own that works stays: the new one covers mail alone, and that
/// one may cover the calendar too.
fn as_before(form: &ConfirmForm, c: &Connector, settings: &Settings, hub: &Hub, compose: &EngineRef) -> Result<AccountId, String> {
    let new = &form.account;
    if settings.account(new.as_str()).is_some() {
        return Ok(new.clone());
    }
    let old = match (in_settings(settings, &form.address, compose, form.into.as_ref()), &c.wipe) {
        (Some(here), _) => Some(here),
        (None, Some(store)) => {
            let at = store.accounts_at(&form.address, ProviderKind::Gmail).map_err(|e| e.to_string())?;
            lost(&at, settings).map(|a| a.id.clone())
        }
        (None, None) => None,
    };
    let Some(old) = &old.filter(|old| old != new) else { return Ok(new.clone()) };
    let works = signed_in_and_well(c, hub, compose, old);
    let (from, to) = (fini_sync::google_refresh_token_key(new), fini_sync::google_refresh_token_key(old));
    if let Some(token) = c.secrets.get(&from).map_err(|e| e.to_string())? {
        // Noted first, so that the copy goes at the next start if it can't now.
        delete_copy(c, settings, old, new)?;
        c.store.save_state(old, SIGN_IN_COPY, Some(new.as_str().as_bytes()))?;
        if !works {
            c.secrets.put(&to, &token).map_err(|e| e.to_string())?;
        }
    }
    tracing::info!(account = %old.as_str(), works, "accounts: added again, it is the one that was here");
    Ok(old.clone())
}

/// The id under which a second copy of an account's sign-in may still be.
const SIGN_IN_COPY: &str = "sign_in.copy";

/// Delete that copy, if there is one. Not the one at `new`, which is the
/// sign-in itself until it is moved.
fn delete_copy(c: &Connector, settings: &Settings, account: &AccountId, new: &AccountId) -> Result<(), String> {
    let Some(id) = c.store.saved_state(account, SIGN_IN_COPY)?.and_then(|b| String::from_utf8(b).ok()).filter(|id| id != new.as_str()) else { return Ok(()) };
    if settings.account(&id).is_none() {
        c.secrets.delete(&fini_sync::google_refresh_token_key(&AccountId::new(id))).map_err(|e| e.to_string())?;
    }
    c.store.save_state(account, SIGN_IN_COPY, None)
}

/// The store has each account's address beside its id.
fn remember_address(c: &Connector, settings: &Settings, account: &AccountId) {
    let (Some(store), Some(a)) = (&c.wipe, settings.core_account(account.as_str())) else { return };
    let kept = store.accounts().and_then(|all| if all.contains(&a) { Ok(()) } else { store.upsert_account(&a) });
    if let Err(e) = kept {
        tracing::warn!(account = %account.as_str(), error = %e, "accounts: its address is not in the store");
    }
}

/// What an account syncs and sends through: Google's (`commit`) or the
/// offline provider's (`integration::offline`).
pub struct Linked {
    pub provider: Arc<dyn fini_provider::Provider>,
    pub auth: Arc<dyn fini_sync::auth::AccountAuth>,
    pub store: Arc<dyn fini_sync::SyncStore>,
    pub clock: Arc<dyn fini_sync::auth::Clock>,
    pub send: Arc<dyn fini_core::SendProvider>,
    pub calendar: Option<Arc<dyn fini_provider::calendar::CalendarApi>>,
}

/// Hand an account in Settings to sync and compose: its name and
/// colour come from Settings, whatever provider it syncs through.
pub fn connect(account: &AccountId, settings: &Settings, hub: &Hub, compose: &EngineRef, l: Linked) -> Result<(), String> {
    let id = account.as_str();
    let name = settings.shown_name_of(id);
    let colour = settings.account_colour_token(id).unwrap_or("account.1");
    let core = settings.core_account(id).ok_or("account not in settings")?;
    let mut info = fini_triage::AccountInfo::new(core, &name, colour);
    info.search_word = settings.account(id).map(|a| a.label.clone()).unwrap_or_default();
    hub.connect(NewAccount { info, provider: l.provider.clone(), store: l.store, auth: l.auth, clock: l.clock });
    crate::reader::invite::connected(account);
    if let Some(c) = l.calendar {
        hub.calendars.lock().unwrap().insert(account.clone(), c);
    }
    {
        let mut e = compose.borrow_mut();
        e.register(account.clone(), Backend { drafts: l.provider, send: l.send });
        e.sync_drafts(account);
    }
    hub.bump();
    Ok(())
}

/// Whether the mailbox shows a row of `account` (the flow's end: the first synced row).
pub fn has_row(mb: &Mailbox, account: &AccountId) -> bool {
    mb.threads.iter().any(|t| &t.account_id == account)
}

/// How long a removal waits for sync to let go of the account.
pub const LET_GO: std::time::Duration = std::time::Duration::from_secs(20);

/// Remove an account that has just left Settings: out of compose and the
/// integration at once, with the drafts and unsent messages that are only on
/// this Mac. Then (when the connector has the store) wait until sync has let
/// go of it, revoke the Google grant and wipe its mail and Keychain items
/// (REQ-SEC-28, REQ-SEC-29). Returns the wipe's future, to run on the app's
/// runtime.
pub fn remove(account: &AccountId, address: &str, c: &Connector, hub: &Arc<Hub>, compose: &EngineRef) -> impl std::future::Future<Output = Removal> + Send + 'static {
    remove_within(account, address, c, hub, compose, LET_GO)
}

/// [`remove`], waiting at most `wait` for sync.
pub fn remove_within(
    account: &AccountId,
    address: &str,
    c: &Connector,
    hub: &Arc<Hub>,
    compose: &EngineRef,
    wait: std::time::Duration,
) -> impl std::future::Future<Output = Removal> + Send + 'static {
    remove_rest(account, address, c, hub, compose, wait, true)
}

/// `windows`: the file of windows and the files set aside have nothing of the account any more.
fn remove_rest(
    account: &AccountId,
    address: &str,
    c: &Connector,
    hub: &Arc<Hub>,
    compose: &EngineRef,
    wait: std::time::Duration,
    windows: bool,
) -> impl std::future::Future<Output = Removal> + Send + 'static {
    let mut texts = compose.borrow_mut().remove_account(account);
    texts.written &= windows;
    hub.disconnect(account.clone());
    hub.calendars.lock().unwrap().remove(account);
    crate::reader::invite::forget(account, &hub.others(account));
    crate::reader::pictures::forget(Some(account));
    hub.bump();
    let (c, account, address, hub) = (c.clone(), account.clone(), address.to_string(), hub.clone());
    async move {
        // The mark in Settings goes when both parts are done: the wipe, and
        // what sync wrote after it. Files that could not be rewritten are
        // tried again at the next start.
        let parts = Arc::new(AtomicUsize::new(1 + !texts.written as usize));
        let (h, a, p) = (hub.clone(), account.clone(), parts.clone());
        let part_done = move || {
            if p.fetch_sub(1, Ordering::SeqCst) == 1 {
                h.wiped.lock().unwrap().insert(a.clone());
            }
        };
        let Some(store) = c.wipe.clone() else {
            // Its mail is still in the store: the mark stays.
            let _ = c.secrets.delete_account(&account);
            return Ok(None);
        };
        if let Err(e) = store.forget_address(&account) {
            tracing::warn!(account = %account.as_str(), error = %e, "account removal: its address is still in the store");
        }
        if !hub.let_go(&account, wait).await {
            // Sync is held up, on the network perhaps. The removal goes on,
            // and what that pass still writes goes when it ends.
            tracing::warn!(account = %account.as_str(), "account removal: sync is still busy with it");
            parts.fetch_add(1, Ordering::SeqCst);
            let (s, a, done) = (store.clone(), account.clone(), part_done.clone());
            hub.when_let_go(&account, move || match s.wipe_late(&a) {
                Ok(()) => done(),
                Err(e) => tracing::error!(account = %a.as_str(), error = %e, "account removal: what sync wrote last is still here"),
            });
        }
        let mut rep = wipe(&store, &c, &hub, &account, &address).await?;
        if !rep.texts_left {
            part_done();
        }
        rep.drafts_deleted = texts.unsent.drafts;
        rep.unsent_deleted = texts.unsent.messages;
        rep.texts_left |= !texts.written;
        Ok(Some(rep))
    }
}

/// Everything Fini keeps for the account outside Settings and compose. Each
/// step may have been done before (`leaving`).
async fn wipe(store: &Arc<fini_store::Store>, c: &Connector, hub: &Arc<Hub>, account: &AccountId, address: &str) -> Result<WipeReport, String> {
    let ids = fini_sync::durable::message_ids(store, account);
    let mut rep = fini_sync::remove_google_account(store, c.secrets.as_ref(), &c.origin, account, hub.has_address(address, account)).await.map_err(|e| e.to_string())?;
    // The rows went first. Cut off here, a source has no message any more,
    // and goes at a later start (`storage::sweep`).
    let ids = ids.map_err(|e| format!("its message sources are still on this Mac: {e}"))?;
    let (raw, a) = (hub.raw.clone(), fini_provider::AccountId::new(account.as_str()));
    let (deleted, left) = tokio::task::spawn_blocking(move || {
        let (mut deleted, mut left) = (0, 0);
        for id in &ids {
            match fini_sync::RawCache::remove(raw.as_ref(), &a, id) {
                Ok(there) => deleted += there as usize,
                Err(_) => left += 1,
            }
        }
        (deleted, left)
    })
    .await
    .map_err(|e| e.to_string())?;
    (rep.sources_deleted, rep.sources_left) = (deleted, left);
    // A store that was set aside has its mail too, and no account can be taken out of it
    // without its key: all of it goes (D271).
    let paths = store.paths().clone();
    let aside = tokio::task::spawn_blocking(move || fini_store::swap::delete_set_aside(&paths)).await.map_err(|e| e.to_string())?;
    if let Err(e) = aside {
        tracing::warn!(kind = ?e.kind(), "account removal: a store that was set aside could not be deleted");
        rep.texts_left = true;
    }
    Ok(rep)
}

/// What a removal came to: the wipe's report, or why it did not finish.
pub type Removal = Result<Option<WipeReport>, String>;

/// Remove an account for good: what Settings' − and the main window's
/// "Revoke Access and Remove…" both run once confirmed (REQ-MNU-12). `done`
/// gets the result on the UI thread. When sync is not running nothing is
/// removed, and this says so.
pub fn remove_everywhere(cx: &mut gpui::App, shared: &SharedRef, account: &AccountId, done: impl FnOnce(Removal, &mut gpui::App) + 'static) -> Result<(), String> {
    let (Some(c), Some(hub)) = (connector(), crate::integration::runtime::hub()) else {
        return Err("Sync is not running".into());
    };
    let compose = crate::compose::engine(shared);
    // Settings first, in one write: the account out, its mark in. From then
    // on the removal is finished whatever happens (`leaving`); before, and if
    // the write fails, nothing is touched.
    let before = shared.borrow().settings.clone();
    let mut address = String::new();
    // What the person chose about files in which a part is nobody's.
    let unassigned = shared.borrow_mut().unassigned.remove(account.as_str()).map(|u| u.to_delete()).unwrap_or_default();
    let saved = crate::views::settings::change(cx, shared, |s| {
        // Pictures downloaded since the last look: their files are known now.
        for r in &mut s.compose.signatures {
            r.html = crate::compose::sig_fetch::localise(&r.html).unwrap_or_else(|| std::mem::take(&mut r.html));
        }
        address = s.remove_account(account.as_str()).ok_or("it is not in Settings")?.address;
        if let Some(mark) = s.removing.iter_mut().find(|r| r.id == account.as_str()) {
            mark.copies = unassigned.clone();
        }
        Ok(())
    });
    if let Err(e) = saved {
        shared.borrow_mut().settings = before;
        return Err(format!("The account was not removed: {e}"));
    }
    let windows = crate::views::settings::dir(cx).is_none_or(|d| leaving::forget_files(&d, account, &unassigned));
    crate::compose::copies::settle(shared);
    let wipe = remove_rest(account, &address, &c, &hub, &compose, LET_GO, windows);
    shared.borrow_mut().mailbox.undo.remove_texts_of(account);
    // The windows of its drafts close now, not when something next waits, and
    // so does the editor of its signature. After that its pictures can go.
    let (windows, id) = (shared.clone(), account.clone());
    cx.defer(move |cx| {
        crate::compose::sync_signatures(&windows, &crate::compose::engine(&windows));
        let open = crate::views::settings::editor_pictures(cx, Some(id.as_str()));
        leaving::pictures(&windows, &open);
        crate::views::compose::tick_app(cx, &windows);
    });
    crate::integration::runtime::then(cx, wipe, move |r, cx| {
        done(r, cx);
        cx.refresh_windows();
    });
    cx.refresh_windows();
    Ok(())
}

fn files_left(address: &str) -> String {
    format!("Removed {address}, but some of its files could not be deleted from this Mac.")
}

/// One line for a finished removal, for the main window's banner.
pub fn removal_line(address: &str, r: &Removal) -> String {
    match r {
        Ok(Some(WipeReport { revoke: Some(RevokeOutcome::Failed(why)), .. })) => format!("Removed {address} from this Mac, but its access could not be revoked: {why}"),
        Ok(Some(r)) if r.incomplete() => files_left(address),
        Ok(_) => format!("Removed {address}."),
        Err(e) => format!("Removed {address} from Fini; cleanup failed: {e}"),
    }
}

/// Opens the consent page in the default browser through the app's desktop
/// services (`open` on macOS).
pub struct DesktopOpener(pub Arc<dyn crate::attachments::desktop::Desktop>);

#[async_trait::async_trait]
impl BrowserOpener for DesktopOpener {
    async fn open(&self, url: &url::Url) {
        self.0.open_url(url.as_str());
    }
}

/// Where the running app's store and its cache are.
pub fn store_paths() -> fini_store::StorePaths {
    let data_dir = crate::settings::support_dir();
    let cache_dir = fini_platform::dirs::current().map_or_else(|| data_dir.join("cache"), |d| d.cache);
    fini_store::StorePaths { data_dir, cache_dir }
}

/// A connector on this Keychain and the encrypted store in these folders, opened under
/// `writer.lock`: Google's endpoints and the system browser. A swap of the store that was cut
/// off is settled first (D271). The error says why there is none.
pub fn on(secrets: Arc<dyn SecretStore>, paths: fini_store::StorePaths, lock: &fini_platform::lock::WriterLock) -> Result<Connector, NoConnector> {
    let settled = fini_store::swap::settle(&paths, secrets.as_ref(), lock, &fini_store::swap::go);
    let store = settled.and_then(|_| fini_store::Store::open_under_lock(paths, secrets.as_ref(), lock)).map_err(|e| {
        let why = NoConnector::of(&e);
        tracing::error!(?why, error = %e.without_path(), "accounts: the store does not open, so none connects");
        why
    })?;
    let store = Arc::new(store);
    Ok(Connector {
        origin: GoogleOrigin::Google,
        secrets,
        opener: Arc::new(DesktopOpener(Arc::new(crate::attachments::desktop::MacDesktop))),
        clock: Arc::new(fini_sync::SystemClock),
        store: store.clone() as Arc<dyn SyncStore>,
        wipe: Some(store),
    })
}

/// At launch, and when settings.json has changed: every Google account in
/// Settings goes back to sync and compose, as if just confirmed. One without a
/// sign-in in the Keychain then asks for it (REQ-PRV-10, D263). Not one that is
/// connected already, or that was removed in this run, and none while the
/// Keychain refuses.
pub fn reconnect_all(c: &Connector, settings: &Settings, hub: &Hub, compose: &EngineRef) -> usize {
    let mut n = 0;
    for a in settings.accounts.iter().filter(|a| a.kind() == ProviderKind::Gmail) {
        let account = AccountId::new(a.id.as_str());
        if !compose.borrow().may_connect(&account) || c.secrets.get(&fini_sync::google_refresh_token_key(&account)).is_err() {
            continue;
        }
        let form = ConfirmForm { account, into: None, address: a.address.clone(), name: a.name.clone(), colour: a.color, ownership: a.ownership() };
        let mut s = settings.clone();
        if commit(&form, c, &mut s, hub, compose).is_ok() {
            n += 1;
        }
    }
    n
}
