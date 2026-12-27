//! Local wall-clock time, for the `clock` style.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Minutes since local midnight.
pub fn minutes() -> f32 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let local = now + utc_offset(now);
    (local.rem_euclid(86_400) / 60) as f32
}

/// When the minute changes next (the clock needs a redraw then).
pub fn next_minute(now: Instant) -> Instant {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let into_minute = Duration::from_millis((since_epoch.as_millis() % 60_000) as u64);
    // A little late rather than early, so the new minute is surely there.
    now + Duration::from_secs(60) - into_minute + Duration::from_millis(20)
}

/// Seconds east of UTC at `unix`, from the C library's time zone.
#[cfg(unix)]
fn utc_offset(unix: i64) -> i64 {
    // time_t is 64 bits on every platform asciiwall supports.
    let t: libc::time_t = unix;
    // SAFETY: localtime_r writes only into `tm`, which outlives the call.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff
    }
}

#[cfg(not(unix))]
fn utc_offset(_: i64) -> i64 {
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn minutes_are_in_a_day() {
        let m = super::minutes();
        assert!((0.0..1440.0).contains(&m), "{m}");
        let now = std::time::Instant::now();
        let next = super::next_minute(now);
        assert!(next > now && next <= now + std::time::Duration::from_secs(61));
    }
}
