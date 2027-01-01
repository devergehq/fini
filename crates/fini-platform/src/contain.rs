//! How a process of Fini's ends: one that does one risky thing for the app and
//! may end at any moment, and the app itself.

/// Leave without running anything more.
pub fn leave(code: i32) -> ! {
    // SAFETY: `_exit` has no preconditions.
    #[cfg(unix)]
    unsafe {
        libc::_exit(code)
    }
    #[cfg(not(unix))]
    std::process::exit(code)
}

/// From now on a normal exit is [`leave`]: no exit step registered before this
/// runs.
pub fn leave_at_exit() {
    #[cfg(unix)]
    {
        extern "C" fn end() {
            leave(0)
        }
        // SAFETY: `end` only calls `_exit`. The step registered last runs first.
        if unsafe { libc::atexit(end) } != 0 {
            tracing::warn!("the last exit step could not be registered");
        }
    }
}

/// A fault ends this process quietly: the system writes no crash report, and
/// shows none, in the app's name.
#[cfg(unix)]
pub fn end_quietly() {
    extern "C" fn end(_: libc::c_int) {
        leave(2)
    }
    for signal in [libc::SIGSEGV, libc::SIGBUS, libc::SIGABRT, libc::SIGILL, libc::SIGTRAP, libc::SIGFPE] {
        // SAFETY: `end` only calls `_exit`, which a signal handler may. It runs
        // on the stack Rust gives each thread for this, so also when a
        // thread's own is full.
        unsafe {
            let mut a: libc::sigaction = std::mem::zeroed();
            a.sa_sigaction = end as extern "C" fn(libc::c_int) as usize;
            a.sa_flags = libc::SA_ONSTACK;
            libc::sigaction(signal, &a, std::ptr::null_mut());
        }
    }
}

#[cfg(not(unix))]
pub fn end_quietly() {}

/// End this process once it has used more than `most` bytes of memory.
#[cfg(unix)]
pub fn limit_memory(most: u64) {
    std::thread::spawn(move || loop {
        // SAFETY: `getrusage` fills the struct it is given.
        let peak = unsafe {
            let mut u: libc::rusage = std::mem::zeroed();
            libc::getrusage(libc::RUSAGE_SELF, &mut u);
            u.ru_maxrss as u64 * if cfg!(target_os = "macos") { 1 } else { 1024 }
        };
        if peak > most {
            leave(3);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    });
}

#[cfg(not(unix))]
pub fn limit_memory(_: u64) {}
