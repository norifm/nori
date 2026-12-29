//! The engine thread's clock. Clients use [`Monotonic`] ([`crate::Engine::start`]); tests pass a clock
//! they move by hand ([`crate::Engine::start_on`]). Generic, so the real one is just the machine's clock and
//! `park_timeout`.

use std::thread::Thread;
use nori_time::Duration;

/// Time as the engine's thread sees it. Every call but [`Clock::wake`], [`Clock::now_us`] and
/// [`Clock::loading`] is made on that thread.
pub trait Clock: Clone + Send + 'static {
    /// Monotonic milliseconds since creation.
    fn now_ms(&self) -> i64;
    /// [`Clock::now_ms`] in µs, from any thread: a followed device's place is timed on it.
    fn now_us(&self) -> i64 {
        self.now_ms() * 1000
    }
    /// Presentation timestamps for an external stream. Test clocks use their own epoch.
    #[cfg(feature = "plugins")]
    fn music_us(&self) -> i64 {
        self.now_us()
    }
    /// Sleeps until unparked or `ms` passed (`None`: until unparked).
    fn sleep(&self, ms: Option<u64>);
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
    /// Rests a loader's thread until `at_us` of this clock (before it asks a server again, or till a
    /// stall is due); false for a clock on the machine's time, whose loaders rest in real time (and stop
    /// resting once let go).
    fn rest_until(&self, _at_us: i64) -> bool {
        false
    }
}

/// The clock music plays by ([`nori_time::music_us`]) and thread parking. On Android it runs on while
/// the device sleeps: an offloaded track plays on through the sleep, and its count is held to this
/// clock; on `Instant`, which stops there, a count that played on read as ahead of the clock.
#[derive(Clone, Copy)]
pub struct Monotonic(i64);

impl Monotonic {
    pub fn new() -> Monotonic {
        Monotonic(nori_time::music_us())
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
        self.now_us() / 1000
    }

    fn now_us(&self) -> i64 {
        nori_time::music_us() - self.0
    }

    #[cfg(feature = "plugins")]
    fn music_us(&self) -> i64 {
        nori_time::music_us()
    }

    #[inline]
    fn sleep(&self, ms: Option<u64>) {
        match ms {
            Some(ms) => std::thread::park_timeout(Duration::from_millis(ms)),
            None => std::thread::park(),
        }
    }
}
