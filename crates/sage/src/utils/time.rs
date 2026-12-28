use std::time::{SystemTime, UNIX_EPOCH};

/// The current time, in whole seconds since the Unix epoch.
pub fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time is before the UNIX epoch")
        .as_secs()
}
