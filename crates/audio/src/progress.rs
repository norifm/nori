//! A provider's resume request and the playback states it receives.
use std::sync::Arc;

/// A provider answers on its own worker, then wakes the engine. Dropping the
/// answer (including a plugin trap) lets the entry start at zero.
pub struct Resume {
    answer: std::sync::Weak<std::sync::OnceLock<i64>>,
    wake: Option<Box<dyn FnOnce() + Send>>,
    duration_ms: i64,
}

impl Resume {
    pub fn new(duration_ms: i64, wake: impl FnOnce() + Send + 'static) -> (Self, Arc<std::sync::OnceLock<i64>>) {
        let result = Arc::new(std::sync::OnceLock::new());
        (Self { answer: Arc::downgrade(&result), wake: Some(Box::new(wake)), duration_ms }, result)
    }

    pub fn answer(mut self, ms: Option<u64>) {
        let position = ms.and_then(|ms| i64::try_from(ms).ok()).filter(|&ms| {
            ms < i64::MAX / 1_000_000 && (self.duration_ms <= 0 || ms < self.duration_ms)
        }).unwrap_or(0);
        self.finish(position);
    }

    fn finish(&mut self, ms: i64) {
        if let (Some(wake), Some(answer)) = (self.wake.take(), self.answer.upgrade()) {
            let _ = answer.set(ms);
            wake();
        }
    }
}

impl Drop for Resume {
    fn drop(&mut self) {
        self.finish(0);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProgressState {
    Playing,
    Paused,
    Stopped,
    Ended,
}
