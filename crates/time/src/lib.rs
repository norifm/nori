//! The core's clock. Every crate reads time here rather than through `std::time`, whose `Instant::now`
//! and `SystemTime::now` panic in a browser. Natively these are std's own types.

pub use std::time::Duration;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub use std::time::{Instant, SystemTime, UNIX_EPOCH};
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub use web_time::{Instant, SystemTime, UNIX_EPOCH};

/// The wall clock since the Unix epoch; zero for a clock set before it.
pub fn since_epoch() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// Monotonic time since the process first asked.
pub fn monotonic() -> Duration {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

/// The wall clock in milliseconds since the Unix epoch.
pub fn unix_ms() -> i64 {
    since_epoch().as_millis() as i64
}

/// This device's clock for remote timing, µs: monotonic, and running on while the device sleeps
/// (CLOCK_BOOTTIME on Android and Linux, which Android's `SystemClock.elapsedRealtimeNanos` reads).
/// On Apple's systems CLOCK_MONOTONIC_RAW, `mach_continuous_time`: their CLOCK_MONOTONIC is the wall
/// clock less the boot time, so NTP's corrections slew it, and `mach_absolute_time` (CLOCK_UPTIME_RAW,
/// the audio timestamps' clock) stops while the device sleeps.
#[cfg(unix)]
#[allow(clippy::unnecessary_cast, reason = "time_t and c_long are 32 bits on 32-bit Android")]
pub fn device_us() -> i64 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
    #[cfg(target_vendor = "apple")]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC_RAW;
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` is a valid timespec to write into.
    unsafe { libc::clock_gettime(CLOCK, &mut t) };
    t.tv_sec as i64 * 1_000_000 + t.tv_nsec as i64 / 1_000
}

#[cfg(not(unix))]
pub fn device_us() -> i64 {
    monotonic().as_micros() as i64
}

/// The clock music plays by, µs since the process first asked: on Android it runs on while the device
/// sleeps (CLOCK_BOOTTIME), as an offloaded track plays on through the sleep with the CPU off; `Instant`
/// (CLOCK_MONOTONIC) stops there. Elsewhere [`monotonic`]: a computer that sleeps stops its music too.
pub fn music_us() -> i64 {
    #[cfg(target_os = "android")]
    {
        static START: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
        let start = *START.get_or_init(device_us);
        device_us() - start
    }
    #[cfg(not(target_os = "android"))]
    {
        monotonic().as_micros() as i64
    }
}

/// A moment on [`music_us`]: an `Instant` for a place in the music run on by the time since.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Moment(i64);

impl Moment {
    pub fn now() -> Moment {
        Moment(music_us())
    }

    /// The time since, none when it is later.
    pub fn elapsed(self) -> Duration {
        Moment::now().saturating_duration_since(self)
    }

    /// The time from `earlier` to this, none when `earlier` is later.
    pub fn saturating_duration_since(self, earlier: Moment) -> Duration {
        Duration::from_micros(self.0.saturating_sub(earlier.0).max(0) as u64)
    }
}

impl std::ops::Add<Duration> for Moment {
    type Output = Moment;
    fn add(self, d: Duration) -> Moment {
        Moment(self.0.saturating_add(i64::try_from(d.as_micros()).unwrap_or(i64::MAX)))
    }
}

impl std::ops::Sub<Duration> for Moment {
    type Output = Moment;
    fn sub(self, d: Duration) -> Moment {
        Moment(self.0.saturating_sub(i64::try_from(d.as_micros()).unwrap_or(i64::MAX)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moment_runs_on_and_steps_by_durations() {
        let a = Moment::now();
        let b = a + Duration::from_millis(1500);
        assert_eq!(b.saturating_duration_since(a), Duration::from_millis(1500));
        assert_eq!(a.saturating_duration_since(b), Duration::ZERO, "none when the other is later");
        assert_eq!(b - Duration::from_millis(1500), a);
        assert!(Moment::now() >= a);
    }
}
