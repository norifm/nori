//! A virtual clock for tests: time moves only while the engine sleeps, and the test's device pulls on that
//! time, so results do not depend on machine load and minutes of music run in moments. [`Stepper`]
//! waits for the engine to sleep, then advances to the next engine timer or device pull. While the engine
//! waits for a song's bytes, or a loader takes bytes in, time stands still (up to [`BYTES_WAIT`] of real
//! time without either moving on).

use std::sync::Arc;
use std::thread::Thread;
use nori_time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::Clock;

pub use nori_player::files::{flac, sine, wav, wav_bits};

/// Real time the clock waits for bytes the engine awaits, or a loader takes in, without either moving on;
/// longer than any in-memory server takes.
pub(crate) const BYTES_WAIT: Duration = Duration::from_millis(2_000);
/// The shorter wait while a server itself waits for the clock (a paced transcode).
pub(crate) const TIME_WAIT: Duration = Duration::from_millis(20);
/// Real time after which an engine that never sleeps is taken as stuck.
const STUCK: Duration = Duration::from_secs(120);

#[derive(Default)]
struct State {
    now_ns: i64,
    engine: Option<Thread>,
    /// The engine sleeps (until `deadline_ns`, if any), awaiting bytes if `bytes`.
    parked: bool,
    deadline_ns: Option<i64>,
    bytes: bool,
    /// Sleeps so far, and the one whose byte wait was given up.
    sleeps: u64,
    /// Each sleep: when (ms) and for how long it asked (ms; `None` until a command).
    naps: Vec<(i64, Option<u64>)>,
    gave_up: u64,
    /// Servers waiting for the clock ([`Virtual::wait_until`]), and the times they wait for: the clock
    /// stops at each until its server ran.
    time_waiters: u32,
    due_ns: Vec<i64>,
    /// Loaders resting before a retry ([`Clock::rest`]): their times are in `due_ns`, and nothing comes of
    /// them before the clock reaches it.
    resting: u32,
    /// Deliveries whose bytes are being taken ([`Delivery`]): the clock waits for them.
    handing: u32,
    /// Woken by the test and no turn taken since.
    woken: bool,
    /// Loader threads taking bytes in, their changes so far, and the count at which waiting for them was
    /// given up.
    loading: u32,
    loads: u64,
    loads_gave_up: u64,
    /// Servers hanging while a condition holds ([`Virtual::hang_while`]), and those let go that have yet to
    /// finish ([`Hang`]): the clock waits for them.
    hangs: Vec<(u64, Arc<dyn Fn() -> bool + Send + Sync>)>,
    next_hang: u64,
    leaving: u32,
}

impl State {
    /// A loader takes bytes in, not counting one in a server waiting for this clock or resting, nor those
    /// given up on.
    fn loaders_busy(&self) -> bool {
        self.loading > self.time_waiters + self.resting && self.loads_gave_up != self.loads
    }

    /// A hanging server was let go and has not finished.
    fn hang_ended(&self) -> bool {
        self.leaving > 0 || self.hangs.iter().any(|(_, on)| !on())
    }

    /// Real time to wait for bytes or loaders that do not move on: a loader taking bytes in works in real
    /// time, while the bytes the engine awaits may wait for a server waiting for this clock, or for a
    /// resting loader, which brings nothing before the clock moves.
    fn hold(&self) -> Duration {
        match (self.loaders_busy(), self.time_waiters, self.resting) {
            (false, 0, 1..) => Duration::ZERO,
            (false, 1.., _) => TIME_WAIT,
            _ => BYTES_WAIT,
        }
    }
}

#[derive(Default)]
struct Shared {
    s: Mutex<State>,
    cv: Condvar,
}

#[derive(Clone, Default)]
pub struct Virtual(Arc<Shared>);

impl Clock for Virtual {
    /// A request never stalls: this clock cannot see real time, and a server paced on it takes far longer
    /// in real time than any stall on a phone. Retries rest on this clock ([`Clock::rest`]), as long as on one.
    fn waits(&self) -> crate::Waits {
        crate::Waits { stall_ms: 600_000, ..crate::Waits::default() }
    }

    fn rest(&self, ms: u64) -> bool {
        let mut s = self.0.s.lock();
        let ns = s.now_ns + ms as i64 * 1_000_000;
        s.resting += 1;
        self.wait_for_time(s, ns, |s| s.resting -= 1);
        true
    }

    fn now_ms(&self) -> i64 {
        self.0.s.lock().now_ns / 1_000_000
    }

    fn now_us(&self) -> i64 {
        self.0.s.lock().now_ns / 1_000
    }

    fn sleep(&self, ms: Option<u64>, waiting: impl FnOnce() -> bool) {
        let bytes = waiting();
        let mut s = self.0.s.lock();
        s.engine.get_or_insert_with(std::thread::current);
        if s.woken {
            // Woken during the turn: turn again.
            return;
        }
        s.parked = true;
        s.deadline_ns = ms.map(|ms| s.now_ns + ms as i64 * 1_000_000);
        s.bytes = bytes;
        s.sleeps += 1;
        let at = s.now_ns / 1_000_000;
        s.naps.push((at, ms));
        self.0.cv.notify_all();
        drop(s);
        std::thread::park();
        let mut s = self.0.s.lock();
        s.parked = false;
        s.deadline_ns = None;
    }

    fn woke(&self) {
        let mut s = self.0.s.lock();
        if std::mem::take(&mut s.woken) {
            // Consume the wake's unpark so it cannot cut the next sleep short.
            std::thread::park_timeout(Duration::ZERO);
        }
    }

    fn wake(&self, engine: &Thread) {
        let mut s = self.0.s.lock();
        s.woken = true;
        engine.unpark();
    }

    fn let_loaders_run(&self) {
        let mut s = self.0.s.lock();
        let mut still_since: Option<(u64, Instant)> = None;
        while s.loaders_busy() {
            match still_since {
                Some((n, t)) if n == s.loads => {
                    if t.elapsed() >= s.hold() {
                        s.loads_gave_up = s.loads;
                        return;
                    }
                }
                _ => still_since = Some((s.loads, Instant::now())),
            }
            self.0.cv.wait_for(&mut s, Duration::from_millis(1));
        }
    }

    fn loading(&self, working: bool) {
        let mut s = self.0.s.lock();
        if working {
            s.loading += 1;
        } else {
            s.loading -= 1;
        }
        s.loads += 1;
        self.0.cv.notify_all();
    }
}

impl Virtual {
    pub fn now_ns(&self) -> i64 {
        self.0.s.lock().now_ns
    }

    /// Blocks until the engine sleeps with nothing due now, and no loader takes bytes in (one blocked
    /// in a server waiting for this clock does not count).
    pub fn settle(&self) {
        let started = Instant::now();
        let mut s = self.0.s.lock();
        let mut still_since: Option<((u64, u64), Instant)> = None;
        loop {
            if s.parked && !s.woken && !s.hang_ended() {
                if !(s.bytes && s.gave_up != s.sleeps) && !s.loaders_busy() {
                    return;
                }
                match still_since {
                    Some((n, t)) if n == (s.sleeps, s.loads) => {
                        if t.elapsed() >= s.hold() {
                            s.gave_up = s.sleeps;
                            s.loads_gave_up = s.loads;
                            return;
                        }
                    }
                    _ => still_since = Some(((s.sleeps, s.loads), Instant::now())),
                }
            }
            assert!(started.elapsed() < STUCK, "the engine did not go to sleep");
            self.0.cv.wait_for(&mut s, Duration::from_millis(1));
        }
    }

    /// Blocks a server thread until the clock reaches `ns`; meanwhile byte waits are [`TIME_WAIT`].
    pub fn wait_until(&self, ns: i64) {
        self.wait_then(ns, &mut false, false);
    }

    /// [`Virtual::wait_until`]; with `hand`, a delivery's bytes are then handed over (`handing`), the
    /// last ones taken.
    fn wait_then(&self, ns: i64, handing: &mut bool, hand: bool) {
        let mut s = self.0.s.lock();
        if std::mem::replace(handing, hand) {
            s.handing -= 1;
        }
        s.time_waiters += 1;
        self.wait_for_time(s, ns, |s| {
            s.time_waiters -= 1;
            s.handing += hand as u32;
        });
    }

    /// Blocks until the clock reaches `ns`, the clock stopping there, then counts the waiter `out`.
    fn wait_for_time(&self, mut s: parking_lot::MutexGuard<State>, ns: i64, out: impl FnOnce(&mut State)) {
        let started = Instant::now();
        s.due_ns.push(ns);
        while s.now_ns < ns {
            assert!(started.elapsed() < STUCK, "the test's clock never reached {ns} ns (it stays at {} ns)", s.now_ns);
            self.0.cv.wait_for(&mut s, Duration::from_millis(1));
        }
        if let Some(k) = s.due_ns.iter().position(|&d| d == ns) {
            s.due_ns.remove(k);
        }
        out(&mut s);
        self.0.cv.notify_all();
    }

    /// A server's bytes handed over at times of this clock.
    pub fn delivery(&self) -> Delivery {
        Delivery { clock: self.clone(), handing: false }
    }

    fn handed(&self, handing: &mut bool) {
        if std::mem::take(handing) {
            self.0.s.lock().handing -= 1;
            self.0.cv.notify_all();
        }
    }

    /// The earliest time a server waits for.
    fn server_due_ns(&self) -> Option<i64> {
        self.0.s.lock().due_ns.iter().min().copied()
    }

    /// Blocks until every server waiting for a time now passed has run on, and every delivery's bytes
    /// were taken.
    fn let_servers_run(&self) {
        let started = Instant::now();
        let mut s = self.0.s.lock();
        while s.handing > 0 || s.due_ns.iter().any(|&d| d <= s.now_ns) {
            assert!(started.elapsed() < STUCK, "a server never ran on");
            self.0.cv.wait_for(&mut s, Duration::from_millis(1));
        }
    }

    /// Blocks a server thread while `on` holds (a hung request), at most `limit`. Meanwhile byte waits are
    /// [`TIME_WAIT`]; once `on` no longer holds, the clock waits until the [`Hang`] is dropped.
    pub fn hang_while(&self, on: impl Fn() -> bool + Send + Sync + 'static, limit: Duration) -> Hang {
        let started = Instant::now();
        let on: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(on);
        let mut s = self.0.s.lock();
        let id = s.next_hang;
        s.next_hang += 1;
        s.hangs.push((id, on.clone()));
        s.time_waiters += 1;
        let held = loop {
            if !on() {
                break false;
            }
            if started.elapsed() >= limit {
                break true;
            }
            self.0.cv.wait_for(&mut s, Duration::from_millis(1));
        };
        s.hangs.retain(|(h, _)| *h != id);
        s.time_waiters -= 1;
        s.leaving += !held as u32;
        self.0.cv.notify_all();
        Hang { clock: self.clone(), held }
    }

    /// Sleeps so far.
    pub fn sleeps(&self) -> u64 {
        self.0.s.lock().sleeps
    }

    /// Each sleep since the clock started: when (ms) and for how long it asked.
    pub fn naps(&self) -> Vec<(i64, Option<u64>)> {
        self.0.s.lock().naps.clone()
    }

    /// When the engine asked to be woken.
    pub fn deadline_ns(&self) -> Option<i64> {
        self.0.s.lock().deadline_ns
    }

    /// Advances to `ns`, waking the engine if its timer ran out.
    pub fn move_to(&self, ns: i64) {
        let mut s = self.0.s.lock();
        s.now_ns = s.now_ns.max(ns);
        self.0.cv.notify_all();
        if s.deadline_ns.is_some_and(|d| d <= s.now_ns) {
            s.deadline_ns = None;
            Self::poke(&mut s);
        }
    }

    /// The test woke the engine (e.g. a pull reached the ring's low mark).
    pub fn woke_engine(&self) {
        Self::poke(&mut self.0.s.lock());
    }

    fn poke(s: &mut State) {
        if let Some(t) = &s.engine {
            s.woken = true;
            t.unpark();
        }
    }
}

/// Bytes a server hands over at times of the clock: the clock stops at each, and goes on once they were
/// taken (the reader asks for the next, or the delivery is dropped).
pub struct Delivery {
    clock: Virtual,
    handing: bool,
}

impl Delivery {
    /// Blocks until the clock reaches `ns`, the bytes before it taken.
    pub fn at(&mut self, ns: i64) {
        self.clock.wait_then(ns, &mut self.handing, true);
    }
}

impl Drop for Delivery {
    fn drop(&mut self) {
        self.clock.handed(&mut self.handing);
    }
}

/// A server's hang ([`Virtual::hang_while`]); one let go holds the clock until dropped.
pub struct Hang {
    clock: Virtual,
    held: bool,
}

impl Hang {
    /// It ran out of real time while its condition still held.
    pub fn held(&self) -> bool {
        self.held
    }
}

impl Drop for Hang {
    fn drop(&mut self) {
        if !self.held {
            self.clock.0.s.lock().leaving -= 1;
            self.clock.0.cv.notify_all();
        }
    }
}

/// A device on the clock.
pub trait Device: Send {
    /// When it next pulls, ns.
    fn due_ns(&self) -> i64;
    /// Pulls at `now_ns`; true when that woke the engine.
    fn tick(&mut self, now_ns: i64) -> bool;
}

/// Drives a [`Virtual`] clock through engine timers and device pulls.
pub struct Stepper<D: Device> {
    pub clock: Virtual,
    pub device: Arc<Mutex<D>>,
}

impl<D: Device> Stepper<D> {
    pub fn new(clock: Virtual, device: Arc<Mutex<D>>) -> Self {
        Stepper { clock, device }
    }

    /// Runs the next due event: the engine's timer or the device's pull.
    pub fn step(&self) {
        self.step_by(i64::MAX);
    }

    /// [`Stepper::step`], the clock going no further than `limit_ns`.
    fn step_by(&self, limit_ns: i64) {
        self.clock.settle();
        let pull = self.device.lock().due_ns();
        let t = self.clock.deadline_ns().map_or(pull, |d| d.min(pull)).min(limit_ns);
        let t = self.clock.server_due_ns().map_or(t, |d| d.min(t));
        self.clock.move_to(t);
        self.clock.let_servers_run();
        self.clock.settle();
        if t >= pull {
            let woke = self.device.lock().tick(t);
            if woke {
                self.clock.woke_engine();
                self.clock.settle();
            }
        }
    }

    /// Advances by `d`.
    pub fn run(&self, d: Duration) {
        let until = self.clock.now_ns() + d.as_nanos() as i64;
        while self.clock.now_ns() < until {
            self.step_by(until);
        }
        self.clock.settle();
    }

    /// Advances until `done`, at most `limit`; returns whether it came.
    pub fn until(&self, limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let until = self.clock.now_ns() + limit.as_nanos() as i64;
        self.clock.settle();
        loop {
            if done() {
                return true;
            }
            if self.clock.now_ns() >= until {
                return false;
            }
            self.step();
        }
    }
}

/// The test is over: servers still waiting for its clock run on, so their threads end.
impl<D: Device> Drop for Stepper<D> {
    fn drop(&mut self) {
        self.clock.move_to(i64::MAX);
    }
}

