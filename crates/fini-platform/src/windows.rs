//! The Windows implementation of [`PlatformServices`] (windows-rs). Windows is built and
//! tested in CI but not shipped in v1 (REQ-PLT-02).
//!
//! Implemented: Credential Manager secrets split over numbered entries (REQ-SEC-03), the
//! named-pipe IPC endpoint with an owner-only DACL and a client-token SID check (15 D6), the
//! `mailto` protocol and Default Programs registration plus opening Default Apps (REQ-PLT-10),
//! the Run-key login item, power status and the execution-state assertion. The taskbar overlay
//! badge, the status item, the toast-permission read and spell check need the window or WinRT
//! and answer `Unsupported` until Windows ships; `fini-sendd` does not exist on Windows.

use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, ERROR_NOT_FOUND, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_FLAGS,
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
};
use windows::Win32::Security::{
    EqualSid, GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::credsplit::{CredentialBackend, SplitCredentialStore};
use crate::secrets::{SecretStore, SecretStoreError};
use crate::{
    ActivityGuard, IpcListener, IpcStream, NotificationStatus, PlatformError, PlatformServices,
    PowerState, Result, ServiceStatus, StatusCounts,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_VALUE: &str = "Fini";

pub struct WindowsPlatform;

impl WindowsPlatform {
    pub fn new() -> Self {
        WindowsPlatform
    }
}

impl Default for WindowsPlatform {
    fn default() -> Self {
        Self::new()
    }
}

fn win_err(e: windows::core::Error, context: &str) -> PlatformError {
    PlatformError::Os { code: e.code().0 as i64, context: context.to_string() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn reg_set(subkey: &str, value: Option<&str>, data: &str) -> Result<()> {
    let data = wide(data);
    let name = value.map(HSTRING::from);
    // SAFETY: valid NUL-terminated buffers that outlive the call.
    let rc = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(subkey),
            name.as_ref().map(|n| PCWSTR(n.as_ptr())).unwrap_or(PCWSTR::null()),
            REG_SZ.0,
            Some(data.as_ptr() as *const c_void),
            (data.len() * 2) as u32,
        )
    };
    rc.ok().map_err(|e| win_err(e, "RegSetKeyValueW"))
}

fn reg_get(subkey: &str, value: &str) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: buffer and length describe the same allocation.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(subkey),
            &HSTRING::from(value),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut len),
        )
    };
    rc.ok().ok()?;
    let n = (len as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// Credential Manager generic credentials, one blob per target.
pub struct CredentialManager;

impl CredentialBackend for CredentialManager {
    fn write(&self, target: &str, blob: &[u8]) -> std::result::Result<(), SecretStoreError> {
        let mut target_w = wide(target);
        let mut user = wide("Fini");
        let cred = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target_w.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_ptr() as *mut u8,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: every pointer in `cred` outlives the call.
        unsafe { CredWriteW(&cred, 0) }.map_err(|e| SecretStoreError::Platform(format!("CredWriteW {}", e.code().0)))
    }

    fn read(&self, target: &str) -> std::result::Result<Option<Vec<u8>>, SecretStoreError> {
        let mut out: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: valid target string and out-pointer; freed with CredFree below.
        match unsafe { CredReadW(&HSTRING::from(target), CRED_TYPE_GENERIC, None, &mut out) } {
            Ok(()) => {
                // SAFETY: CredReadW succeeded, so `out` points at a CREDENTIALW.
                let blob = unsafe {
                    let c = &*out;
                    let v = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec();
                    CredFree(out as *const c_void);
                    v
                };
                Ok(Some(blob))
            }
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
            Err(e) => Err(SecretStoreError::Platform(format!("CredReadW {}", e.code().0))),
        }
    }

    fn delete(&self, target: &str) -> std::result::Result<(), SecretStoreError> {
        // SAFETY: valid target string.
        match unsafe { CredDeleteW(&HSTRING::from(target), CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
            Err(e) => Err(SecretStoreError::Platform(format!("CredDeleteW {}", e.code().0))),
        }
    }

    fn list(&self, prefix: &str) -> std::result::Result<Vec<String>, SecretStoreError> {
        let filter = HSTRING::from(format!("{prefix}*"));
        let mut count = 0u32;
        let mut creds: *mut *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: valid filter and out-pointers; freed with CredFree below.
        match unsafe { CredEnumerateW(&filter, None, &mut count, &mut creds) } {
            Ok(()) => {
                // SAFETY: CredEnumerateW returned `count` valid credential pointers.
                let names = unsafe {
                    let v = std::slice::from_raw_parts(creds, count as usize)
                        .iter()
                        .filter_map(|c| (**c).TargetName.to_string().ok())
                        .collect();
                    CredFree(creds as *const c_void);
                    v
                };
                Ok(names)
            }
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(Vec::new()),
            Err(e) => Err(SecretStoreError::Platform(format!("CredEnumerateW {}", e.code().0))),
        }
    }
}

struct ExecutionState;

impl Drop for ExecutionState {
    fn drop(&mut self) {
        // SAFETY: clears this thread's assertion.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

impl PlatformServices for WindowsPlatform {
    fn secret_store(&self) -> Result<Arc<dyn SecretStore>> {
        Ok(Arc::new(SplitCredentialStore::new(CredentialManager)))
    }

    fn set_badge_label(&self, _: Option<&str>) -> Result<()> {
        Err(PlatformError::Unsupported("taskbar overlay badge (needs the window handle; Windows not shipped in v1)"))
    }

    fn set_status_item(&self, _: Option<StatusCounts>) -> Result<()> {
        Err(PlatformError::Unsupported("notification-area icon (Windows not shipped in v1)"))
    }

    fn login_item_status(&self) -> Result<ServiceStatus> {
        Ok(if reg_get(RUN_KEY, APP_VALUE).is_some() { ServiceStatus::Enabled } else { ServiceStatus::NotRegistered })
    }

    fn set_login_item_enabled(&self, enabled: bool) -> Result<ServiceStatus> {
        if enabled {
            let exe = std::env::current_exe()?;
            reg_set(RUN_KEY, Some(APP_VALUE), &format!("\"{}\" --background", exe.display()))?;
        } else {
            // SAFETY: valid strings.
            let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), &HSTRING::from(APP_VALUE)) };
        }
        self.login_item_status()
    }

    fn launched_as_login_item(&self) -> bool {
        std::env::args().any(|a| a == "--background")
    }

    fn send_agent_status(&self) -> Result<ServiceStatus> {
        Err(PlatformError::Unsupported("fini-sendd (macOS only, D33)"))
    }

    fn register_send_agent(&self) -> Result<ServiceStatus> {
        Err(PlatformError::Unsupported("fini-sendd (macOS only, D33)"))
    }

    fn unregister_send_agent(&self) -> Result<ServiceStatus> {
        Err(PlatformError::Unsupported("fini-sendd (macOS only, D33)"))
    }

    fn default_mail_handler(&self) -> Result<Option<crate::MailHandler>> {
        let progid = reg_get(r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\mailto\UserChoice", "ProgId");
        Ok(progid.map(|id| crate::MailHandler { is_fini: id == "Fini.mailto", name: if id == "Fini.mailto" { "Fini".into() } else { id } }))
    }

    /// Registers `Fini.mailto` and the Default Programs capabilities under HKCU, then opens
    /// Settings → Default apps, because Windows does not let an app make itself the default.
    fn make_default_mail_handler(&self) -> Result<()> {
        let exe = std::env::current_exe()?;
        let command = format!("\"{}\" \"%1\"", exe.display());
        reg_set(r"Software\Classes\Fini.mailto", None, "Fini mailto")?;
        reg_set(r"Software\Classes\Fini.mailto", Some("URL Protocol"), "")?;
        reg_set(r"Software\Classes\Fini.mailto\shell\open\command", None, &command)?;
        reg_set(r"Software\Fini\Capabilities", Some("ApplicationName"), "Fini")?;
        reg_set(r"Software\Fini\Capabilities", Some("ApplicationDescription"), "Fini mail")?;
        reg_set(r"Software\Fini\Capabilities\URLAssociations", Some("mailto"), "Fini.mailto")?;
        reg_set(r"Software\RegisteredApplications", Some("Fini"), r"Software\Fini\Capabilities")?;
        // SAFETY: valid strings; no window owner.
        unsafe {
            ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from("ms-settings:defaultapps"), None, None, SW_SHOWNORMAL);
        }
        Ok(())
    }

    fn power_state(&self) -> Result<PowerState> {
        let mut s = SYSTEM_POWER_STATUS::default();
        // SAFETY: valid out-pointer.
        unsafe { GetSystemPowerStatus(&mut s) }.map_err(|e| win_err(e, "GetSystemPowerStatus"))?;
        Ok(PowerState { on_battery: s.ACLineStatus == 0, low_power_mode: s.SystemStatusFlag == 1, thermal_state: 0 })
    }

    fn begin_activity(&self, _reason: &str) -> Result<ActivityGuard> {
        // SAFETY: sets this thread's execution state; cleared on drop.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        Ok(ActivityGuard::new(Box::new(ExecutionState)))
    }

    fn check_spelling(&self, _: &str) -> Result<Vec<Range<usize>>> {
        Err(PlatformError::Unsupported("spell check (ISpellChecker; Windows not shipped in v1)"))
    }

    fn spelling_guesses(&self, _: &str) -> Result<Vec<String>> {
        Err(PlatformError::Unsupported("spelling suggestions (ISpellChecker; Windows not shipped in v1)"))
    }

    fn show_spelling_panel(&self) -> Result<()> {
        Err(PlatformError::Unsupported("spelling panel (Windows not shipped in v1)"))
    }

    fn post_notification(&self, _: &crate::UserNotification) -> Result<()> {
        // Toast notifications arrive with Windows support (M4); until then posting is a no-op.
        Ok(())
    }

    fn withdraw_notification(&self, _: &str) -> Result<()> {
        Ok(())
    }

    fn delivered_notifications(&self, _: Box<dyn FnOnce(Vec<crate::DeliveredNotification>) + Send>) -> Result<()> {
        Ok(())
    }

    fn set_notification_click_handler(&self, _: crate::NotificationClickHandler) -> Result<()> {
        Ok(())
    }

    fn notification_status(&self) -> Result<NotificationStatus> {
        Err(PlatformError::Unsupported("toast notifier setting (Windows not shipped in v1)"))
    }

    fn request_notification_authorization(&self) -> Result<()> {
        // Windows needs no authorisation request (REQ-PLT-07).
        Ok(())
    }

    fn ipc_listen(&self, path: &Path) -> Result<Box<dyn IpcListener>> {
        Ok(Box::new(PipeListener { name: pipe_name(path), path: path.to_path_buf() }))
    }

    fn ipc_connect(&self, path: &Path) -> Result<Box<dyn IpcStream>> {
        let name = HSTRING::from(pipe_name(path));
        // SAFETY: valid name; the handle is owned by PipeStream.
        let handle = unsafe {
            CreateFileW(
                &name,
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .map_err(|e| win_err(e, "CreateFileW pipe"))?;
        Ok(Box::new(PipeStream { handle, server: false, uid: 0 }))
    }
}

/// `\\.\pipe\fini-<file name>`: the socket path's last component names the pipe.
fn pipe_name(path: &Path) -> String {
    let leaf = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "mcp".into());
    format!(r"\\.\pipe\fini-{leaf}")
}

pub struct PipeListener {
    name: String,
    path: PathBuf,
}

/// The SID of the user owning `process`.
fn process_user_sid(process: HANDLE) -> Result<Vec<u8>> {
    let mut token = HANDLE::default();
    // SAFETY: valid process handle and out-pointer; the token is closed below.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.map_err(|e| win_err(e, "OpenProcessToken"))?;
    let mut buf = vec![0u8; 256];
    let mut len = 0u32;
    // SAFETY: buffer and length describe the same allocation.
    let r = unsafe { GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as *mut c_void), buf.len() as u32, &mut len) };
    // SAFETY: we own the token handle.
    unsafe {
        let _ = CloseHandle(token);
    }
    r.map_err(|e| win_err(e, "GetTokenInformation"))?;
    Ok(buf)
}

fn same_user(a: &[u8], b: &[u8]) -> bool {
    // SAFETY: both buffers hold a TOKEN_USER written by GetTokenInformation.
    unsafe {
        let ua = &*(a.as_ptr() as *const TOKEN_USER);
        let ub = &*(b.as_ptr() as *const TOKEN_USER);
        EqualSid(ua.User.Sid, ub.User.Sid).is_ok()
    }
}

impl IpcListener for PipeListener {
    fn accept(&self) -> Result<Box<dyn IpcStream>> {
        // Owner (the current user) and SYSTEM only; nobody else may even open the pipe.
        let sddl = HSTRING::from("D:P(A;;GA;;;OW)(A;;GA;;;SY)");
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: valid SDDL string and out-pointer; freed with LocalFree below.
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None) }
            .map_err(|e| win_err(e, "ConvertStringSecurityDescriptor"))?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: valid name and security attributes.
        let handle = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(self.name.as_str()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                Some(&sa),
            )
        };
        // SAFETY: sd came from ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
        if handle.is_invalid() {
            return Err(PlatformError::Io(io::Error::last_os_error()));
        }
        // SAFETY: valid pipe handle.
        if let Err(e) = unsafe { ConnectNamedPipe(handle, None) } {
            if e.code() != ERROR_PIPE_CONNECTED.to_hresult() {
                // SAFETY: we own the handle.
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return Err(win_err(e, "ConnectNamedPipe"));
            }
        }
        // Client-token SID check: the connecting process must run as this user.
        let check = (|| -> Result<bool> {
            let mut pid = 0u32;
            // SAFETY: valid pipe handle and out-pointer.
            unsafe { GetNamedPipeClientProcessId(handle, &mut pid) }.map_err(|e| win_err(e, "GetNamedPipeClientProcessId"))?;
            // SAFETY: plain process open; closed below.
            let client = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.map_err(|e| win_err(e, "OpenProcess"))?;
            let theirs = process_user_sid(client);
            // SAFETY: we own the handle.
            unsafe {
                let _ = CloseHandle(client);
            }
            // SAFETY: pseudo-handle for this process.
            let mine = process_user_sid(unsafe { GetCurrentProcess() })?;
            Ok(same_user(&theirs?, &mine))
        })();
        match check {
            Ok(true) => Ok(Box::new(PipeStream { handle, server: true, uid: 0 })),
            other => {
                // SAFETY: we own the handle.
                unsafe {
                    let _ = DisconnectNamedPipe(handle);
                    let _ = CloseHandle(handle);
                }
                match other {
                    Err(e) => Err(e),
                    _ => Err(PlatformError::PeerRejected { uid: u32::MAX }),
                }
            }
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

pub struct PipeStream {
    handle: HANDLE,
    server: bool,
    uid: u32,
}

// SAFETY: a pipe handle may be used from any thread.
unsafe impl Send for PipeStream {}

impl Read for PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = 0u32;
        // SAFETY: valid handle and buffer.
        unsafe { ReadFile(self.handle, Some(buf), Some(&mut n), None) }.map_err(io::Error::from)?;
        Ok(n as usize)
    }
}

impl Write for PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut n = 0u32;
        // SAFETY: valid handle and buffer.
        unsafe { WriteFile(self.handle, Some(buf), Some(&mut n), None) }.map_err(io::Error::from)?;
        Ok(n as usize)
    }
    fn flush(&mut self) -> io::Result<()> {
        // SAFETY: valid handle.
        unsafe { FlushFileBuffers(self.handle) }.map_err(io::Error::from)
    }
}

impl IpcStream for PipeStream {
    fn peer_uid(&self) -> u32 {
        self.uid
    }
}

impl Drop for PipeStream {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        unsafe {
            if self.server {
                let _ = DisconnectNamedPipe(self.handle);
            }
            let _ = CloseHandle(self.handle);
        }
    }
}
