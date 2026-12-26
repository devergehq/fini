//! The clock follows the Mac's time zone while the app runs. Alone in this
//! program, because it changes the process's `TZ`.
#![cfg(target_os = "macos")]

use fini_platform::clock::local_utc_offset_min;

#[test]
fn the_utc_offset_follows_a_new_time_zone() {
    for (zone, minutes) in [("Asia/Kolkata", 330), ("Australia/Brisbane", 600), ("Asia/Tokyo", 540)] {
        std::env::set_var("TZ", zone);
        assert_eq!(local_utc_offset_min(), minutes, "{zone}");
    }
}
