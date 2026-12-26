//! The local clock's offset from UTC, for formatting list times.

/// Minutes east of UTC for the Mac's time zone as it is now (0 elsewhere):
/// Foundation keeps the one it read first until it is told to forget it.
pub fn local_utc_offset_min() -> i32 {
    #[cfg(target_os = "macos")]
    {
        objc2_foundation::NSTimeZone::resetSystemTimeZone();
        let tz = objc2_foundation::NSTimeZone::systemTimeZone();
        (tz.secondsFromGMT() / 60) as i32
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}
