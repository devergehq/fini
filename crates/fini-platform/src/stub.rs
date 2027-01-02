//! The implementation for targets Fini does not ship on: every service is `Unsupported`.
//! `fini-mcp`'s tests use it so they run on Linux CI (REQ-PLT-03).

use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use crate::{
    ActivityGuard, IpcListener, IpcStream, NotificationStatus, PlatformError, PlatformServices,
    PowerState, Result, SecretStore, ServiceStatus, StatusCounts,
};

#[derive(Debug, Default, Clone, Copy)]
pub struct StubPlatform;

fn no<T>(what: &'static str) -> Result<T> {
    Err(PlatformError::Unsupported(what))
}

impl PlatformServices for StubPlatform {
    fn secret_store(&self) -> Result<Arc<dyn SecretStore>> {
        no("secret store")
    }
    fn set_badge_label(&self, _: Option<&str>) -> Result<()> {
        no("badge")
    }
    fn set_status_item(&self, _: Option<StatusCounts>) -> Result<()> {
        no("status item")
    }
    fn login_item_status(&self) -> Result<ServiceStatus> {
        no("login item")
    }
    fn set_login_item_enabled(&self, _: bool) -> Result<ServiceStatus> {
        no("login item")
    }
    fn launched_as_login_item(&self) -> bool {
        false
    }
    fn send_agent_status(&self) -> Result<ServiceStatus> {
        no("send agent")
    }
    fn register_send_agent(&self) -> Result<ServiceStatus> {
        no("send agent")
    }
    fn unregister_send_agent(&self) -> Result<ServiceStatus> {
        no("send agent")
    }
    fn default_mail_handler(&self) -> Result<Option<crate::MailHandler>> {
        no("default mail handler")
    }
    fn make_default_mail_handler(&self) -> Result<()> {
        no("default mail handler")
    }
    fn power_state(&self) -> Result<PowerState> {
        no("power state")
    }
    fn begin_activity(&self, _: &str) -> Result<ActivityGuard> {
        no("activity assertion")
    }
    fn check_spelling(&self, _: &str) -> Result<Vec<Range<usize>>> {
        no("spell check")
    }
    fn spelling_guesses(&self, _: &str) -> Result<Vec<String>> {
        no("spelling suggestions")
    }
    fn show_spelling_panel(&self) -> Result<()> {
        no("spelling panel")
    }
    fn post_notification(&self, _: &crate::UserNotification) -> Result<()> {
        no("user notifications")
    }
    fn withdraw_notification(&self, _: &str) -> Result<()> {
        no("user notifications")
    }
    fn delivered_notifications(&self, _: Box<dyn FnOnce(Vec<crate::DeliveredNotification>) + Send>) -> Result<()> {
        no("user notifications")
    }
    fn set_notification_click_handler(&self, _: crate::NotificationClickHandler) -> Result<()> {
        no("user notifications")
    }
    fn notification_status(&self) -> Result<NotificationStatus> {
        no("notification status")
    }
    fn request_notification_authorization(&self) -> Result<()> {
        no("notification authorisation")
    }
    fn ipc_listen(&self, _: &Path) -> Result<Box<dyn IpcListener>> {
        no("local IPC")
    }
    fn ipc_connect(&self, _: &Path) -> Result<Box<dyn IpcStream>> {
        no("local IPC")
    }
}
