//! CPAL 0.18 reports WASAPI capture overruns, but a delayed render callback can
//! empty the endpoint without ever running the engine's ring dry.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[derive(Default)]
pub(super) struct Diagnostics {
    last_us: AtomicU64,
    longest_us: AtomicU64,
    priority_denied: AtomicBool,
}

impl Diagnostics {
    // CPAL reports this one startup warning through the same callback as fatal errors.
    // Its worker continues after both MMCSS and its thread-priority fallback fail.
    pub(super) fn priority_warning(&self, error: &cpal::Error) -> bool {
        if error.message().is_some_and(|s| s.starts_with("Failed to promote audio thread to real-time priority:")) {
            self.priority_denied.store(true, Relaxed);
            return true;
        }
        false
    }

    pub(super) fn resume(&self) {
        self.last_us.store(0, Relaxed);
    }

    pub(super) fn callback(&self, now_us: u64, buffer_us: u64) {
        let last = self.last_us.swap(now_us, Relaxed);
        let gap = now_us.saturating_sub(last);
        if last != 0 && gap > buffer_us {
            self.longest_us.fetch_max(gap, Relaxed);
        }
    }

    pub(super) fn take_warning(&self) -> Option<String> {
        if self.priority_denied.swap(false, Relaxed) {
            return Some("WASAPI could not raise audio thread priority, continuing at normal priority".into());
        }
        let gap = self.longest_us.swap(0, Relaxed);
        (gap > 0).then(|| format!("WASAPI callbacks were {:.1} ms apart, longer than the requested buffer", gap as f64 / 1000.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_the_longest_gap_once_and_ignore_pauses() {
        let d = Diagnostics::default();
        for ms in [10, 20, 120, 260, 380] {
            d.callback(ms * 1000, 100_000);
        }
        assert!(d.take_warning().unwrap().contains("140.0 ms"));
        d.resume();
        d.callback(5_000_000, 100_000);
        d.callback(5_010_000, 100_000);
        assert_eq!(d.take_warning(), None);
    }

    #[test]
    fn priority_denial_is_recoverable_but_other_backend_errors_still_stop_playback() {
        let d = Diagnostics::default();
        let error = |msg| cpal::Error::with_message(cpal::ErrorKind::BackendError, msg);
        assert!(d.priority_warning(&error("Failed to promote audio thread to real-time priority: Access denied")));
        assert!(d.take_warning().is_some());
        assert!(!d.priority_warning(&error("Failed to start audio client: Access denied")));
        assert_eq!(d.take_warning(), None);
    }
}
