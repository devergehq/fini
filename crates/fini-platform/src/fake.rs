//! A recording [`PlatformServices`] for tests in this and other crates. It keeps state the way
//! the OS would (badge label, service registrations, notification status) and logs every call.

use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex};

use fini_core::secret::MemorySecretStore;
use crate::{
    ActivityGuard, IpcListener, IpcStream, NotificationClickHandler, NotificationStatus, PlatformError,
    PlatformServices, PowerState, Result, SecretStore, ServiceStatus, StatusCounts, UserNotification,
};

#[derive(Debug)]
pub struct FakeState {
    pub calls: Vec<String>,
    pub badge: Option<String>,
    pub login_item: ServiceStatus,
    pub send_agent: ServiceStatus,
    pub notification: NotificationStatus,
    pub authorization_requests: u32,
    pub launched_as_login_item: bool,
    /// What opens `mailto:` links.
    pub mail_handler: Option<crate::MailHandler>,
    /// Notifications posted, oldest first.
    pub posted: Vec<UserNotification>,
    /// Word → suggestions; any word listed here is treated as misspelt.
    pub spelling: Vec<(String, Vec<String>)>,
}

pub struct FakePlatform {
    pub state: Mutex<FakeState>,
    secrets: Arc<MemorySecretStore>,
    click: Mutex<Option<NotificationClickHandler>>,
}

impl Default for FakePlatform {
    fn default() -> Self {
        FakePlatform {
            state: Mutex::new(FakeState {
                calls: Vec::new(),
                badge: None,
                login_item: ServiceStatus::NotRegistered,
                send_agent: ServiceStatus::NotRegistered,
                notification: NotificationStatus::NotDetermined,
                authorization_requests: 0,
                launched_as_login_item: false,
                mail_handler: None,
                posted: Vec::new(),
                spelling: vec![("teh".into(), vec!["the".into(), "tech".into()])],
            }),
            secrets: Arc::new(MemorySecretStore::default()),
            click: Mutex::new(None),
        }
    }
}

impl FakePlatform {
    fn log(&self, call: &str) -> std::sync::MutexGuard<'_, FakeState> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(call.to_string());
        s
    }

    pub fn calls(&self) -> Vec<String> {
        self.state.lock().unwrap().calls.clone()
    }

    /// The user clicks the posted notification `id`, as the system would report it.
    /// Returns whether a handler received it.
    pub fn click_notification(&self, id: &str) -> bool {
        self.click_action(id, None)
    }

    /// As [`Self::click_notification`], on one of the banner's buttons.
    pub fn click_action(&self, id: &str, action: Option<&str>) -> bool {
        let posted = self.state.lock().unwrap().posted.iter().any(|n| n.id == id);
        match (posted, self.click.lock().unwrap().clone()) {
            (true, Some(h)) => {
                h(id, action);
                true
            }
            _ => false,
        }
    }
}

impl PlatformServices for FakePlatform {
    fn secret_store(&self) -> Result<Arc<dyn SecretStore>> {
        drop(self.log("secret_store"));
        Ok(self.secrets.clone())
    }
    fn set_badge_label(&self, label: Option<&str>) -> Result<()> {
        self.log("set_badge_label").badge = label.map(str::to_string);
        Ok(())
    }
    fn set_status_item(&self, _: Option<StatusCounts>) -> Result<()> {
        drop(self.log("set_status_item"));
        Ok(())
    }
    fn login_item_status(&self) -> Result<ServiceStatus> {
        Ok(self.log("login_item_status").login_item)
    }
    fn set_login_item_enabled(&self, enabled: bool) -> Result<ServiceStatus> {
        let mut s = self.log("set_login_item_enabled");
        s.login_item = if enabled { ServiceStatus::Enabled } else { ServiceStatus::NotRegistered };
        Ok(s.login_item)
    }
    fn launched_as_login_item(&self) -> bool {
        self.state.lock().unwrap().launched_as_login_item
    }
    fn send_agent_status(&self) -> Result<ServiceStatus> {
        Ok(self.log("send_agent_status").send_agent)
    }
    fn register_send_agent(&self) -> Result<ServiceStatus> {
        let mut s = self.log("register_send_agent");
        s.send_agent = ServiceStatus::Enabled;
        Ok(s.send_agent)
    }
    fn unregister_send_agent(&self) -> Result<ServiceStatus> {
        let mut s = self.log("unregister_send_agent");
        s.send_agent = ServiceStatus::NotRegistered;
        Ok(s.send_agent)
    }
    fn default_mail_handler(&self) -> Result<Option<crate::MailHandler>> {
        Ok(self.log("default_mail_handler").mail_handler.clone())
    }
    fn make_default_mail_handler(&self) -> Result<()> {
        drop(self.log("make_default_mail_handler"));
        Ok(())
    }
    fn power_state(&self) -> Result<PowerState> {
        drop(self.log("power_state"));
        Ok(PowerState { on_battery: false, low_power_mode: false, thermal_state: 0 })
    }
    fn begin_activity(&self, _: &str) -> Result<ActivityGuard> {
        drop(self.log("begin_activity"));
        Ok(ActivityGuard::new(Box::new(())))
    }
    fn check_spelling(&self, text: &str) -> Result<Vec<Range<usize>>> {
        let s = self.log("check_spelling");
        Ok(crate::spelling::words(text).filter(|r| s.spelling.iter().any(|(w, _)| w.eq_ignore_ascii_case(&text[r.clone()]))).collect())
    }
    fn spelling_guesses(&self, word: &str) -> Result<Vec<String>> {
        let s = self.log("spelling_guesses");
        Ok(s.spelling.iter().find(|(w, _)| w.eq_ignore_ascii_case(word)).map(|(_, g)| g.clone()).unwrap_or_default())
    }
    fn show_spelling_panel(&self) -> Result<()> {
        drop(self.log("show_spelling_panel"));
        Ok(())
    }
    fn post_notification(&self, n: &UserNotification) -> Result<()> {
        let mut s = self.log("post_notification");
        s.posted.retain(|p| p.id != n.id);
        s.posted.push(n.clone());
        Ok(())
    }
    fn withdraw_notification(&self, id: &str) -> Result<()> {
        self.log("withdraw_notification").posted.retain(|p| p.id != id);
        Ok(())
    }
    fn delivered_notifications(&self, then: Box<dyn FnOnce(Vec<crate::DeliveredNotification>) + Send>) -> Result<()> {
        let posted = self.log("delivered_notifications").posted.iter().map(|n| crate::DeliveredNotification { id: n.id.clone(), note: n.note.clone() }).collect();
        then(posted);
        Ok(())
    }
    fn set_notification_click_handler(&self, handler: NotificationClickHandler) -> Result<()> {
        drop(self.log("set_notification_click_handler"));
        *self.click.lock().unwrap() = Some(handler);
        Ok(())
    }
    fn notification_status(&self) -> Result<NotificationStatus> {
        Ok(self.log("notification_status").notification)
    }
    fn request_notification_authorization(&self) -> Result<()> {
        let mut s = self.log("request_notification_authorization");
        s.authorization_requests += 1;
        Ok(())
    }
    fn ipc_listen(&self, _: &Path) -> Result<Box<dyn IpcListener>> {
        drop(self.log("ipc_listen"));
        Err(PlatformError::Unsupported("fake IPC"))
    }
    fn ipc_connect(&self, _: &Path) -> Result<Box<dyn IpcStream>> {
        drop(self.log("ipc_connect"));
        Err(PlatformError::Unsupported("fake IPC"))
    }
}
