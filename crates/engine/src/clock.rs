//! The engine thread's clock. Clients use [`Monotonic`] ([`crate::Engine::start`]); tests pass a clock
//! they move by hand ([`crate::Engine::start_on`]). Generic, so the real one is just `Instant` and
//! `park_timeout`.

use std::thread::Thread;
use nori_time::{Duration, Instant};

/// Time as the engine's thread sees it. Every call but [`Clock::wake`], [`Clock::now_us`] and
/// [`Clock::loading`] is made on that thread.
pub trait Clock: Clone + Send + 'static {
    /// Monotonic milliseconds since creation.
    fn now_ms(&self) -> i64;
    /// [`Clock::now_ms`] in µs, from any thread: a followed device's place is timed on it.
    fn now_us(&self) -> i64 {
        self.now_ms() * 1000
    }
    /// Sleeps until unparked or `ms` passed (`None`: until unparked). `waiting` says whether the engine
    /// awaits a song's bytes; a test clock holds time still then, as if the network were instant.
    fn sleep(&self, ms: Option<u64>, waiting: impl FnOnce() -> bool);
    /// The thread woke and is about to take its commands.
    fn woke(&self) {}
    /// Wakes `engine` for a command or a song's bytes; called on the waker's thread.
    fn wake(&self, engine: &Thread) {
        engine.unpark();
    }
    /// A loader's or an opening's thread starts (true) or stops (false) taking a song's bytes in; called on
    /// any thread. A test clock stands still while one does, as if the network were instant.
    fn loading(&self, _working: bool) {}
    /// The engine is about to look at what its loaders hold. A test clock first lets those taking bytes
    /// in finish, so what the engine finds does not depend on how threads were scheduled.
    fn let_loaders_run(&self) {}
    /// Real-time limits of the songs' fetches; a test clock cannot see real time and may change them.
    fn waits(&self) -> crate::source::Waits {
        crate::source::Waits::default()
    }
    /// Rests a loader's thread `ms` of this clock before it asks a server again; false for a clock on the
    /// machine's time, whose loaders rest in real time (and stop resting once let go).
    fn rest(&self, _ms: u64) -> bool {
        false
    }
}

/// The machine's monotonic clock and thread parking.
#[derive(Clone, Copy)]
pub struct Monotonic(Instant);

impl Monotonic {
    pub fn new() -> Monotonic {
        Monotonic(Instant::now())
    }
}

impl Default for Monotonic {
    fn default() -> Self {
        Monotonic::new()
    }
}

impl Clock for Monotonic {
    #[inline]
    fn now_ms(&self) -> i64 {
        self.0.elapsed().as_millis() as i64
    }

    fn now_us(&self) -> i64 {
        self.0.elapsed().as_micros() as i64
    }

    #[inline]
    fn sleep(&self, ms: Option<u64>, _waiting: impl FnOnce() -> bool) {
        match ms {
            Some(ms) => std::thread::park_timeout(Duration::from_millis(ms)),
            None => std::thread::park(),
        }
    }
}
