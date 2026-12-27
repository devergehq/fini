//! Is a process still there?

/// Whether process `pid` runs now, whoever owns it.
#[cfg(unix)]
pub fn running(pid: u32) -> bool {
    // 0 and what does not fit name groups of processes, not one.
    let Some(pid) = libc::pid_t::try_from(pid).ok().filter(|p| *p > 0) else { return false };
    // SAFETY: signal 0 sends nothing, it only asks.
    unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) }
}

/// Whether process `pid` runs now, whoever owns it.
#[cfg(windows)]
pub fn running(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, STILL_ACTIVE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is ours from here to CloseHandle.
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let mut code = 0;
                let ended = GetExitCodeProcess(h, &mut code).is_ok() && code != STILL_ACTIVE.0 as u32;
                let _ = CloseHandle(h);
                !ended
            }
            Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rdr_32_a_process_runs_until_it_has_ended() {
        assert!(running(std::process::id()));
        // It ends when we close its input.
        let mut child = std::process::Command::new(if cfg!(windows) { "more" } else { "cat" }).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
        assert!(running(child.id()));
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(!running(child.id()));
    }

    #[cfg(unix)]
    #[test]
    fn rdr_32_another_users_process_runs_and_a_group_is_no_process() {
        assert!(running(1), "launchd or init");
        assert!(!running(0) && !running(u32::MAX));
    }
}
