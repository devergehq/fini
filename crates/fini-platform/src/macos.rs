//! The macOS implementation of [`PlatformServices`] (objc2, Security.framework, IOKit).

use std::cell::RefCell;
use std::ops::Range;
use std::path::Path;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::{CFString, CFStringRef};
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSSpellChecker, NSStatusBar, NSStatusItem, NSWorkspace};
use objc2_foundation::{
    NSActivityOptions, NSAppleEventManager, NSArray, NSBundle, NSDictionary, NSError, NSFileManager, NSObjectProtocol, NSProcessInfo, NSSet,
    NSString, NSURL,
};
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification, UNNotificationAction,
    UNNotificationActionOptions, UNNotificationCategory, UNNotificationCategoryOptions, UNNotificationContent,
    UNNotificationDefaultActionIdentifier, UNNotificationDismissActionIdentifier,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse, UNNotificationSettings,
    UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use security_framework_sys::base::{errSecDuplicateItem, errSecItemNotFound, errSecSuccess};
use security_framework_sys::item::{
    kSecAttrAccessGroup, kSecAttrAccount, kSecAttrService, kSecAttrSynchronizable, kSecClass,
    kSecClassGenericPassword, kSecMatchLimit, kSecMatchLimitAll, kSecReturnAttributes, kSecReturnData, kSecUseDataProtectionKeychain,
    kSecValueData,
};
use security_framework_sys::keychain_item::{SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate};

use crate::ipc::unix;
use crate::secrets::{parse_item_account, KeychainAttr, KeychainSpec, SecretKey, SecretStore, SecretStoreError, SecretValue};
use crate::{
    identity, ActivityGuard, IpcListener, IpcStream, NotificationAction, NotificationClickHandler, NotificationStatus, PlatformError,
    PlatformServices, PowerState, Result, ServiceStatus, StatusCounts, UserNotification,
};

const ERR_SEC_MISSING_ENTITLEMENT: i32 = -34018;
const ERR_SEC_INTERACTION_NOT_ALLOWED: i32 = -25308;

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecAttrAccessible: CFStringRef;
    static kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly: CFStringRef;
    static kSecMatchLimitOne: CFStringRef;
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOPSGetTimeRemainingEstimate() -> f64;
}
/// `kIOPSTimeRemainingUnlimited`: on AC power.
const IOPS_TIME_REMAINING_UNLIMITED: f64 = -2.0;

/// `keyAEPropData` / `keyAELaunchedAsLogInItem` (four-char codes 'prdt' / 'lgit').
const KEY_AE_PROP_DATA: u32 = u32::from_be_bytes(*b"prdt");
const KEY_AE_LAUNCHED_AS_LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");

pub struct MacPlatform;

impl MacPlatform {
    pub fn new() -> Self {
        MacPlatform
    }
}

impl Default for MacPlatform {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether this process runs from an `.app` bundle with a bundle identifier. GPUI and
/// `UNUserNotificationCenter` refuse to work otherwise.
pub fn in_app_bundle() -> bool {
    let bundle = NSBundle::mainBundle();
    bundle.bundleIdentifier().is_some() && bundle.bundlePath().to_string().ends_with(".app")
}

fn os_err(code: i64, context: &str) -> PlatformError {
    PlatformError::Os { code, context: context.to_string() }
}

fn ns_err(e: Retained<NSError>, context: &str) -> PlatformError {
    os_err(e.code() as i64, &format!("{context}: {}", e.localizedDescription()))
}

fn map_status(s: SMAppServiceStatus) -> ServiceStatus {
    match s {
        SMAppServiceStatus::Enabled => ServiceStatus::Enabled,
        SMAppServiceStatus::RequiresApproval => ServiceStatus::RequiresApproval,
        SMAppServiceStatus::NotFound => ServiceStatus::NotFound,
        _ => ServiceStatus::NotRegistered,
    }
}

fn send_agent_service() -> Retained<SMAppService> {
    // SAFETY: plain class method.
    unsafe { SMAppService::agentServiceWithPlistName(&NSString::from_str(identity::SEND_AGENT_PLIST)) }
}

fn main_app_service() -> Retained<SMAppService> {
    // SAFETY: plain class method.
    unsafe { SMAppService::mainAppService() }
}

fn set_service(service: &SMAppService, on: bool, context: &str) -> Result<ServiceStatus> {
    // SAFETY: ServiceManagement calls with no preconditions beyond macOS 13.
    unsafe {
        let r = if on { service.registerAndReturnError() } else { service.unregisterAndReturnError() };
        match r {
            Ok(()) => Ok(map_status(service.status())),
            // Unregistering something not registered is success for our purposes.
            Err(_) if !on && service.status() == SMAppServiceStatus::NotRegistered => {
                Ok(ServiceStatus::NotRegistered)
            }
            Err(e) => Err(ns_err(e, context)),
        }
    }
}

thread_local! {
    static STATUS_ITEM: RefCell<Option<Retained<NSStatusItem>>> = const { RefCell::new(None) };
}

struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);
// SAFETY: the activity token is an immutable object; NSProcessInfo's begin/end activity
// methods are thread-safe.
unsafe impl Send for Activity {}

impl Drop for Activity {
    fn drop(&mut self) {
        // SAFETY: the token came from beginActivityWithOptions_reason on the same object.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}

impl PlatformServices for MacPlatform {
    fn secret_store(&self) -> Result<Arc<dyn SecretStore>> {
        let spec = KeychainSpec::for_this_build()
            .map_err(|_| os_err(ERR_SEC_MISSING_ENTITLEMENT as i64, "keychain access group"))?;
        Ok(Arc::new(KeychainSecretStore::new(spec)))
    }

    fn set_badge_label(&self, label: Option<&str>) -> Result<()> {
        let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        let tile = NSApplication::sharedApplication(mtm).dockTile();
        tile.setBadgeLabel(label.map(NSString::from_str).as_deref());
        Ok(())
    }

    fn set_status_item(&self, counts: Option<StatusCounts>) -> Result<()> {
        let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        STATUS_ITEM.with(|cell| {
            let mut slot = cell.borrow_mut();
            match counts {
                None => {
                    if let Some(item) = slot.take() {
                        NSStatusBar::systemStatusBar().removeStatusItem(&item);
                    }
                }
                Some(c) => {
                    let item = slot.get_or_insert_with(|| {
                        // NSVariableStatusItemLength
                        NSStatusBar::systemStatusBar().statusItemWithLength(-1.0)
                    });
                    let paused = if c.agents_paused { " ⏸" } else { "" };
                    let title = format!("{} · {}{}", c.critical, c.important, paused);
                    if let Some(button) = item.button(mtm) {
                        button.setTitle(&NSString::from_str(&title));
                    }
                }
            }
        });
        Ok(())
    }

    fn login_item_status(&self) -> Result<ServiceStatus> {
        // SAFETY: plain property read.
        Ok(map_status(unsafe { main_app_service().status() }))
    }

    fn set_login_item_enabled(&self, enabled: bool) -> Result<ServiceStatus> {
        set_service(&main_app_service(), enabled, "SMAppService.mainApp")
    }

    /// Valid only while the launch Apple Event is current, i.e. when the app calls this from
    /// `applicationWillFinishLaunching` (fini-app's launch path).
    fn launched_as_login_item(&self) -> bool {
        let manager = NSAppleEventManager::sharedAppleEventManager();
        let Some(event) = manager.currentAppleEvent() else { return false };
        event
            .paramDescriptorForKeyword(KEY_AE_PROP_DATA)
            .map(|d| d.enumCodeValue() == KEY_AE_LAUNCHED_AS_LOGIN_ITEM)
            .unwrap_or(false)
    }

    fn send_agent_status(&self) -> Result<ServiceStatus> {
        // SAFETY: plain property read.
        Ok(map_status(unsafe { send_agent_service().status() }))
    }

    fn register_send_agent(&self) -> Result<ServiceStatus> {
        set_service(&send_agent_service(), true, "SMAppService.agent")
    }

    fn unregister_send_agent(&self) -> Result<ServiceStatus> {
        set_service(&send_agent_service(), false, "SMAppService.agent")
    }

    fn default_mail_handler(&self) -> Result<Option<crate::MailHandler>> {
        let url = NSURL::URLWithString(&NSString::from_str("mailto:"))
            .ok_or_else(|| os_err(-1, "NSURL mailto:"))?;
        let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url);
        Ok(app.and_then(|u| u.path()).map(|p| {
            let name = NSFileManager::defaultManager().displayNameAtPath(&p).to_string();
            let id = NSBundle::bundleWithPath(&p).and_then(|b| b.bundleIdentifier());
            crate::MailHandler {
                // Finder can be set to show the ending.
                name: name.strip_suffix(".app").unwrap_or(&name).to_string(),
                is_fini: id.is_some_and(|i| i.to_string() == crate::identity::BUNDLE_ID),
            }
        }))
    }

    fn make_default_mail_handler(&self) -> Result<()> {
        if !in_app_bundle() {
            return Err(PlatformError::NotInAppBundle);
        }
        let app_url = NSBundle::mainBundle().bundleURL();
        let done = RcBlock::new(|err: *mut NSError| {
            if let Some(err) = unsafe { err.as_ref() } {
                tracing::warn!(code = err.code(), "setDefaultApplication for mailto failed");
            }
        });
        NSWorkspace::sharedWorkspace().setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
            &app_url,
            &NSString::from_str("mailto"),
            Some(&done),
        );
        Ok(())
    }

    fn power_state(&self) -> Result<PowerState> {
        let info = NSProcessInfo::processInfo();
        // SAFETY: IOKit power-source query with no arguments.
        let remaining = unsafe { IOPSGetTimeRemainingEstimate() };
        Ok(PowerState {
            on_battery: remaining != IOPS_TIME_REMAINING_UNLIMITED,
            low_power_mode: info.isLowPowerModeEnabled(),
            thermal_state: info.thermalState().0.clamp(0, 3) as u8,
        })
    }

    fn begin_activity(&self, reason: &str) -> Result<ActivityGuard> {
        let token = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
            NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
            &NSString::from_str(reason),
        );
        Ok(ActivityGuard::new(Box::new(Activity(token))))
    }

    fn check_spelling(&self, text: &str) -> Result<Vec<Range<usize>>> {
        let checker = NSSpellChecker::sharedSpellChecker();
        let ns = NSString::from_str(text);
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let mut out = Vec::new();
        let mut start = 0usize;
        while start < utf16.len() {
            // SAFETY: start is within the string.
            let r = checker.checkSpellingOfString_startingAt(&ns, start as isize);
            if r.length == 0 || r.location == usize::MAX || r.location < start {
                break;
            }
            out.push(utf16_to_byte(text, r.location)..utf16_to_byte(text, r.location + r.length));
            start = r.location + r.length;
        }
        Ok(out)
    }

    fn notification_status(&self) -> Result<NotificationStatus> {
        if !in_app_bundle() {
            return Ok(NotificationStatus::NotInAppBundle);
        }
        let (tx, rx) = mpsc::channel();
        let block = RcBlock::new(move |settings: std::ptr::NonNull<UNNotificationSettings>| {
            // SAFETY: the system passes a valid settings object.
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            let _ = tx.send(status);
        });
        UNUserNotificationCenter::currentNotificationCenter().getNotificationSettingsWithCompletionHandler(&block);
        let status = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| os_err(-1, "getNotificationSettings timed out"))?;
        Ok(match status {
            UNAuthorizationStatus::Denied => NotificationStatus::Denied,
            UNAuthorizationStatus::Authorized => NotificationStatus::Authorized,
            UNAuthorizationStatus::Provisional | UNAuthorizationStatus::Ephemeral => {
                NotificationStatus::Provisional
            }
            _ => NotificationStatus::NotDetermined,
        })
    }

    fn request_notification_authorization(&self) -> Result<()> {
        if !in_app_bundle() {
            return Err(PlatformError::NotInAppBundle);
        }
        let block = RcBlock::new(|granted: Bool, _err: *mut NSError| {
            tracing::info!(granted = granted.as_bool(), "notification authorisation answered");
        });
        UNUserNotificationCenter::currentNotificationCenter().requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &block,
        );
        Ok(())
    }

    fn spelling_guesses(&self, word: &str) -> Result<Vec<String>> {
        let checker = NSSpellChecker::sharedSpellChecker();
        let ns = NSString::from_str(word);
        let range = objc2_foundation::NSRange::new(0, word.encode_utf16().count());
        let guesses = checker.guessesForWordRange_inString_language_inSpellDocumentWithTag(range, &ns, None, 0);
        Ok(guesses.map(|a| a.iter().map(|g| g.to_string()).collect()).unwrap_or_default())
    }

    fn show_spelling_panel(&self) -> Result<()> {
        let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        NSSpellChecker::sharedSpellChecker().spellingPanel(mtm).orderFront(None);
        Ok(())
    }

    fn post_notification(&self, n: &UserNotification) -> Result<()> {
        if !in_app_bundle() {
            return Err(PlatformError::NotInAppBundle);
        }
        install_notification_delegate();
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&n.title));
        if let Some(sub) = &n.subtitle {
            content.setSubtitle(&NSString::from_str(sub));
        }
        content.setBody(&NSString::from_str(&n.body));
        if let Some(s) = &n.sound {
            content.setSound(Some(&notification_sound(s)));
        }
        if let Some(note) = &n.note {
            keep_note(&content, note);
        }
        if !n.actions.is_empty() {
            content.setCategoryIdentifier(&NSString::from_str(&register_category(&n.actions)));
        }
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&n.id), &content, None);
        let id = n.id.clone();
        let done = RcBlock::new(move |err: *mut NSError| {
            if !err.is_null() {
                tracing::warn!(id = %id, "notification was not posted");
            }
        });
        UNUserNotificationCenter::currentNotificationCenter().addNotificationRequest_withCompletionHandler(&request, Some(&done));
        Ok(())
    }

    fn withdraw_notification(&self, id: &str) -> Result<()> {
        if !in_app_bundle() {
            return Err(PlatformError::NotInAppBundle);
        }
        let ids = NSArray::from_retained_slice(&[NSString::from_str(id)]);
        UNUserNotificationCenter::currentNotificationCenter().removeDeliveredNotificationsWithIdentifiers(&ids);
        Ok(())
    }

    fn delivered_notifications(&self, then: Box<dyn FnOnce(Vec<crate::DeliveredNotification>) + Send>) -> Result<()> {
        if !in_app_bundle() {
            return Err(PlatformError::NotInAppBundle);
        }
        let then = std::sync::Mutex::new(Some(then));
        let block = RcBlock::new(move |list: std::ptr::NonNull<NSArray<UNNotification>>| {
            // SAFETY: the system passes a valid array for the length of the call.
            let list = unsafe { list.as_ref() };
            let found = list.iter().map(|n| n.request()).map(|r| crate::DeliveredNotification { id: r.identifier().to_string(), note: note_of(&r.content()) }).collect();
            if let Some(then) = then.lock().unwrap().take() {
                then(found);
            }
        });
        UNUserNotificationCenter::currentNotificationCenter().getDeliveredNotificationsWithCompletionHandler(&block);
        Ok(())
    }

    fn set_notification_click_handler(&self, handler: NotificationClickHandler) -> Result<()> {
        *CLICK_HANDLER.lock().unwrap() = Some(handler);
        if in_app_bundle() {
            install_notification_delegate();
        }
        Ok(())
    }

    fn ipc_listen(&self, path: &Path) -> Result<Box<dyn IpcListener>> {
        Ok(Box::new(unix::UnixIpcListener::bind(path)?))
    }

    fn ipc_connect(&self, path: &Path) -> Result<Box<dyn IpcStream>> {
        unix::connect(path)
    }
}

static CLICK_HANDLER: std::sync::Mutex<Option<NotificationClickHandler>> = std::sync::Mutex::new(None);
static DELEGATE_INSTALLED: std::sync::Once = std::sync::Once::new();

objc2::define_class!(
    /// Receives notification clicks and lets banners show while Fini is frontmost.
    #[unsafe(super(objc2_foundation::NSObject))]
    #[name = "FiniNotificationDelegate"]
    struct NotificationDelegate;

    unsafe impl NSObjectProtocol for NotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(&self, _center: &UNUserNotificationCenter, response: &UNNotificationResponse, completion: &block2::DynBlock<dyn Fn()>) {
            let id = response.notification().request().identifier().to_string();
            let action = response.actionIdentifier().to_string();
            // SAFETY: constant strings of the framework.
            let (default, dismiss) = unsafe { (UNNotificationDefaultActionIdentifier.to_string(), UNNotificationDismissActionIdentifier.to_string()) };
            let handler = CLICK_HANDLER.lock().unwrap().clone();
            if let Some(h) = handler.filter(|_| action != dismiss) {
                h(&id, (action != default).then_some(action.as_str()));
            }
            completion.call(());
        }

        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(&self, _center: &UNUserNotificationCenter, _n: &UNNotification, completion: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>) {
            completion.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::Sound | UNNotificationPresentationOptions::List,));
        }
    }
);

/// Sets the notification centre's delegate once. The centre holds it weakly, so the delegate
/// is kept for the life of the process.
fn install_notification_delegate() {
    DELEGATE_INSTALLED.call_once(|| {
        use objc2::AllocAnyThread;
        // SAFETY: plain NSObject subclass with no ivars.
        let delegate: Retained<NotificationDelegate> = unsafe { objc2::msg_send![NotificationDelegate::alloc(), init] };
        UNUserNotificationCenter::currentNotificationCenter().setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        std::mem::forget(delegate);
    });
}

/// Registers the set of buttons with the system once and returns its category.
/// The call replaces every category, so the ones already registered go with it.
fn register_category(actions: &[NotificationAction]) -> String {
    static KNOWN: std::sync::Mutex<Vec<(String, Vec<NotificationAction>)>> = std::sync::Mutex::new(Vec::new());
    let name = actions.iter().map(|a| format!("{}={}", a.id, a.label)).collect::<Vec<_>>().join("|");
    let mut known = KNOWN.lock().unwrap();
    if known.iter().any(|(n, _)| *n == name) {
        return name;
    }
    known.push((name.clone(), actions.to_vec()));
    let all: Vec<Retained<UNNotificationCategory>> = known
        .iter()
        .map(|(n, actions)| {
            let buttons: Vec<Retained<UNNotificationAction>> = actions
                .iter()
                .map(|a| {
                    let o = if a.opens_app { UNNotificationActionOptions::Foreground } else { UNNotificationActionOptions::empty() };
                    UNNotificationAction::actionWithIdentifier_title_options(&NSString::from_str(a.id), &NSString::from_str(&a.label), o)
                })
                .collect();
            UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
                &NSString::from_str(n),
                &NSArray::from_retained_slice(&buttons),
                &NSArray::new(),
                UNNotificationCategoryOptions::empty(),
            )
        })
        .collect();
    UNUserNotificationCenter::currentNotificationCenter().setNotificationCategories(&NSSet::from_retained_slice(&all));
    name
}

fn utf16_to_byte(text: &str, utf16_index: usize) -> usize {
    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        if units >= utf16_index {
            return byte;
        }
        units += ch.len_utf16();
    }
    text.len()
}

/// `SecretStore` on the Keychain, addressed by a [`KeychainSpec`].
pub struct KeychainSecretStore {
    spec: KeychainSpec,
}

impl KeychainSecretStore {
    pub fn new(spec: KeychainSpec) -> Self {
        KeychainSecretStore { spec }
    }

    fn dict(attrs: &[KeychainAttr], extra: Vec<(CFString, CFType)>) -> CFDictionary<CFString, CFType> {
        // SAFETY: the Security framework constants are valid static CFStrings.
        let k = |s: CFStringRef| unsafe { CFString::wrap_under_get_rule(s) };
        let mut pairs: Vec<(CFString, CFType)> = Vec::new();
        for a in attrs {
            let pair = unsafe {
                match a {
                    KeychainAttr::ClassGenericPassword => {
                        (k(kSecClass), k(kSecClassGenericPassword).as_CFType())
                    }
                    KeychainAttr::Service(s) => (k(kSecAttrService), CFString::new(s).as_CFType()),
                    KeychainAttr::Account(s) => (k(kSecAttrAccount), CFString::new(s).as_CFType()),
                    KeychainAttr::AccessGroup(s) => (k(kSecAttrAccessGroup), CFString::new(s).as_CFType()),
                    KeychainAttr::UseDataProtectionKeychain(b) => {
                        (k(kSecUseDataProtectionKeychain), CFBoolean::from(*b).as_CFType())
                    }
                    KeychainAttr::AccessibleAfterFirstUnlockThisDeviceOnly => (
                        k(kSecAttrAccessible),
                        k(kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly).as_CFType(),
                    ),
                    KeychainAttr::Synchronizable(b) => {
                        (k(kSecAttrSynchronizable), CFBoolean::from(*b).as_CFType())
                    }
                }
            };
            pairs.push(pair);
        }
        pairs.extend(extra);
        CFDictionary::from_CFType_pairs(&pairs)
    }

    /// `SecItemAdd`, which refuses an item that exists.
    fn add_item(&self, key: &SecretKey, value: &SecretValue) -> i32 {
        // SAFETY: valid static CFString.
        let vkey = unsafe { CFString::wrap_under_get_rule(kSecValueData) };
        let add = Self::dict(&self.spec.add_attributes(key), vec![(vkey, CFData::from_buffer(value.expose()).as_CFType())]);
        // SAFETY: valid dictionary; no result requested.
        unsafe { SecItemAdd(add.as_concrete_TypeRef(), std::ptr::null_mut()) }
    }

    fn status_err(status: i32) -> SecretStoreError {
        match status {
            ERR_SEC_MISSING_ENTITLEMENT => SecretStoreError::MissingEntitlement,
            ERR_SEC_INTERACTION_NOT_ALLOWED => SecretStoreError::Platform("keychain locked".into()),
            other => SecretStoreError::Platform(format!("OSStatus {other}")),
        }
    }
}

impl SecretStore for KeychainSecretStore {
    fn get(&self, key: &SecretKey) -> std::result::Result<Option<SecretValue>, SecretStoreError> {
        // SAFETY: valid static CFStrings.
        let (ret, limit, one) = unsafe {
            (
                CFString::wrap_under_get_rule(kSecReturnData),
                CFString::wrap_under_get_rule(kSecMatchLimit),
                CFString::wrap_under_get_rule(kSecMatchLimitOne),
            )
        };
        let query = Self::dict(
            &self.spec.attributes(key),
            vec![(ret, CFBoolean::true_value().as_CFType()), (limit, one.as_CFType())],
        );
        let mut result: core_foundation::base::CFTypeRef = std::ptr::null();
        // SAFETY: valid dictionary and out-pointer.
        let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
        match status {
            s if s == errSecSuccess && !result.is_null() => {
                // SAFETY: kSecReturnData with match limit one returns a CFData (create rule).
                let data = unsafe { CFData::wrap_under_create_rule(result as _) };
                Ok(Some(SecretValue::new(data.bytes().to_vec())))
            }
            s if s == errSecItemNotFound => Ok(None),
            s => Err(Self::status_err(s)),
        }
    }

    fn put(&self, key: &SecretKey, value: &SecretValue) -> std::result::Result<(), SecretStoreError> {
        // SAFETY: valid static CFString.
        let vkey = unsafe { CFString::wrap_under_get_rule(kSecValueData) };
        let data = CFData::from_buffer(value.expose());
        let query = Self::dict(&self.spec.attributes(key), vec![]);
        let update = CFDictionary::from_CFType_pairs(&[(vkey, data.as_CFType())]);
        // SAFETY: valid dictionaries.
        let status = unsafe { SecItemUpdate(query.as_concrete_TypeRef(), update.as_concrete_TypeRef()) };
        if status == errSecSuccess {
            return Ok(());
        }
        if status != errSecItemNotFound {
            return Err(Self::status_err(status));
        }
        match self.add_item(key, value) {
            s if s == errSecSuccess => Ok(()),
            s => Err(Self::status_err(s)),
        }
    }

    fn add(&self, key: &SecretKey, value: &SecretValue) -> std::result::Result<bool, SecretStoreError> {
        match self.add_item(key, value) {
            s if s == errSecSuccess => Ok(true),
            s if s == errSecDuplicateItem => Ok(false),
            s => Err(Self::status_err(s)),
        }
    }

    fn delete(&self, key: &SecretKey) -> std::result::Result<bool, SecretStoreError> {
        let query = Self::dict(&self.spec.attributes(key), vec![]);
        // SAFETY: valid dictionary.
        let status = unsafe { SecItemDelete(query.as_concrete_TypeRef()) };
        match status {
            s if s == errSecSuccess => Ok(true),
            s if s == errSecItemNotFound => Ok(false),
            s => Err(Self::status_err(s)),
        }
    }

    fn keys(&self) -> std::result::Result<Vec<SecretKey>, SecretStoreError> {
        // SAFETY: valid static CFStrings.
        let (ret, limit, all, account) = unsafe {
            (
                CFString::wrap_under_get_rule(kSecReturnAttributes),
                CFString::wrap_under_get_rule(kSecMatchLimit),
                CFString::wrap_under_get_rule(kSecMatchLimitAll),
                CFString::wrap_under_get_rule(kSecAttrAccount),
            )
        };
        let query = Self::dict(
            &self.spec.base_attributes(),
            vec![(ret, CFBoolean::true_value().as_CFType()), (limit, all.as_CFType())],
        );
        let mut result: core_foundation::base::CFTypeRef = std::ptr::null();
        // SAFETY: valid dictionary and out-pointer.
        let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
        if status == errSecItemNotFound {
            return Ok(Vec::new());
        }
        if status != errSecSuccess || result.is_null() {
            return Err(Self::status_err(status));
        }
        // SAFETY: kSecReturnAttributes with kSecMatchLimitAll returns a CFArray of
        // CFDictionaries (create rule).
        let items: CFArray<CFDictionary<CFString, CFType>> = unsafe { CFArray::wrap_under_create_rule(result as _) };
        Ok(items
            .iter()
            .filter_map(|item| {
                let value = item.find(&account)?;
                let s = value.downcast::<CFString>()?.to_string();
                parse_item_account(&s)
            })
            .collect())
    }
}

/// The key of [`UserNotification::note`] in the notification's `userInfo`.
const NOTE: &str = "fini";

fn keep_note(content: &UNMutableNotificationContent, note: &str) {
    let info = NSDictionary::from_slices(&[&*NSString::from_str(NOTE)], &[&*NSString::from_str(note)]);
    // SAFETY: a dictionary of strings, which is a property list as `userInfo` has to be.
    unsafe { content.setUserInfo(&Retained::cast_unchecked::<NSDictionary>(info)) };
}

fn note_of(content: &UNNotificationContent) -> Option<String> {
    let value = content.userInfo().objectForKey(&NSString::from_str(NOTE))?;
    value.downcast::<NSString>().ok().map(|s| s.to_string())
}

/// macOS looks a named sound up as a file, `/System/Library/Sounds` included,
/// and plays its default when there is none.
fn notification_sound(s: &crate::Sound) -> Retained<UNNotificationSound> {
    match s {
        crate::Sound::Default => UNNotificationSound::defaultSound(),
        crate::Sound::Named(n) => UNNotificationSound::soundNamed(&NSString::from_str(&format!("{n}.aiff"))),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn set_28_a_named_sound_is_not_the_default_one() {
        use crate::Sound;
        let glass = super::notification_sound(&Sound::Named("Glass".into()));
        assert_eq!(glass, super::notification_sound(&Sound::Named("Glass".into())));
        assert_ne!(glass, super::notification_sound(&Sound::Default));
        assert!(std::path::Path::new("/System/Library/Sounds/Glass.aiff").exists());
    }

    /// The note is in the notification's `userInfo`, alone, and is read back from it. Nothing is
    /// posted here.
    #[test]
    fn tri_42_a_notification_keeps_its_note() {
        let content = UNMutableNotificationContent::new();
        assert_eq!(note_of(&content), None, "one without a note");
        keep_note(&content, "m-1\u{1f}ui");
        assert_eq!(note_of(&content).as_deref(), Some("m-1\u{1f}ui"));
        assert_eq!(content.userInfo().count(), 1);
    }

    use super::*;
    use crate::secrets::SecretKind;

    /// An unsigned test binary holds no provisioning profile, so the data-protection Keychain
    /// with Fini's access group must refuse it with errSecMissingEntitlement, and the
    /// store reports that rather than falling back to the login keychain (15 D1).
    #[test]
    fn plt_06_unentitled_binary_is_refused_by_data_protection_keychain() {
        let store = KeychainSecretStore::new(KeychainSpec::release("ZZZZZZZZZZ"));
        let key = SecretKey::for_account(SecretKind::GoogleRefreshToken, "plt06-probe".into());
        let value = SecretValue::from("1//never-stored");
        assert_eq!(store.put(&key, &value), Err(SecretStoreError::MissingEntitlement));
        assert_eq!(store.add(&key, &value), Err(SecretStoreError::MissingEntitlement));
        assert_eq!(store.get(&key), Err(SecretStoreError::MissingEntitlement));
        assert_eq!(store.keys(), Err(SecretStoreError::MissingEntitlement));
    }

    #[test]
    fn plt_03_macos_power_state_and_default_mail_handler_answer() {
        let p = MacPlatform::new();
        let power = p.power_state().unwrap();
        assert!(power.thermal_state <= 3);
        // Some application is always registered for mailto: (Mail.app at least).
        let handler = p.default_mail_handler().unwrap().expect("a mailto handler");
        assert!(!handler.name.is_empty() && !handler.name.contains('/') && !handler.name.ends_with(".app"), "{handler:?}");
        // Outside a bundle, Fini cannot make itself the handler, and says why.
        assert!(matches!(p.make_default_mail_handler(), Err(PlatformError::NotInAppBundle)));
        // Badge calls off the main thread are refused rather than crashing AppKit.
        let t = std::thread::spawn(|| MacPlatform::new().set_badge_label(Some("1")));
        assert!(matches!(t.join().unwrap(), Err(PlatformError::NotMainThread)));
        let _guard = p.begin_activity("test sync").unwrap();
    }

    #[test]
    fn plt_03_utf16_offsets_map_to_byte_ranges() {
        let s = "café teh";
        assert_eq!(utf16_to_byte(s, 5), 6);
        assert_eq!(&s[utf16_to_byte(s, 5)..utf16_to_byte(s, 8)], "teh");
    }
}
