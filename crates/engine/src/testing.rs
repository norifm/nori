//! A virtual clock for tests: time moves only while the engine sleeps, and the test's device pulls on that
//! time, so results do not depend on machine load and minutes of music run in moments. [`Stepper`]
//! waits for the engine to sleep, then advances to the next engine timer or device pull. Time moves only
//! once every thread the clock counts has done its work or said what it waits for: the engine its next
//! timer, a loader this clock's time ([`Virtual::wait_until`], [`Clock::rest_until`]) or a server's hold
//! ([`Virtual::hang_while`]), however slowly the machine runs them. The long bound ([`STUCK`]) is only a hang
//! diagnostic.

use std::sync::Arc;
use std::thread::Thread;
use nori_time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::Clock;

pub use nori_player::files::{flac, sine, wav, wav_bits};

/// Real time after which a thread the clock waits for is taken as stuck.
const STUCK: Duration = Duration::from_secs(120);

#[derive(Default)]
struct State {
    now_ns: i64,
    /// The engine has slept once: wakes from the test reach it from then on.
    running: bool,
    /// The engine sleeps (until `deadline_ns`, if any).
    parked: bool,
    deadline_ns: Option<i64>,
    /// Sleeps so far.
    sleeps: u64,
    /// Each sleep: when (ms) and for how long it asked (ms; `None` until a command).
    naps: Vec<(i64, Option<u64>)>,
    /// Servers waiting for the clock ([`Virtual::wait_until`]), and the times they wait for: the clock
    /// stops at each until its server ran.
    time_waiters: u32,
    due_ns: Vec<i64>,
    /// Loaders resting before a retry ([`Clock::rest_until`]): their times are in `due_ns`, and nothing comes of
    /// them before the clock reaches it.
    resting: u32,
    /// Deliveries whose bytes are being taken ([`Delivery`]): the clock waits for them.
    handing: u32,
    /// Woken by the test and no turn taken since.
    woken: bool,
    /// Loader threads taking bytes in.
    loading: u32,
    /// Servers hanging while a condition holds ([`Virtual::hang_while`], [`Virtual::hold_until`]), and
    /// those let go that have yet to finish ([`Hang`]): the clock waits for them.
    hangs: Vec<Hanging>,
    next_hang: u64,
    leaving: u32,
    /// The test is over ([`Stepper`] dropped): servers still hanging let go.
    over: bool,
}

/// A server hanging while `on` holds, until `until_ns` of the clock if given.
#[derive(Clone)]
struct Hanging {
    id: u64,
    on: Arc<dyn Fn() -> bool + Send + Sync>,
    until_ns: Option<i64>,
}

impl Hanging {
    fn holds(&self, now_ns: i64) -> bool {
        (self.on)() && self.until_ns.is_none_or(|t| now_ns < t)
    }
}

impl State {
    /// A loader takes bytes in, not counting one in a server waiting for this clock or resting.
    fn loaders_busy(&self) -> bool {
        self.loading > self.time_waiters + self.resting
    }

    /// What the clock waits on, for a test stuck on it.
    fn counts(&self) -> String {
        format!(
            "{} loading, {} waiting for the clock, {} resting, {} hanging, {} leaving, parked {}, woken {}, due {:?}",
            self.loading, self.time_waiters, self.resting, self.hangs.len(), self.leaving, self.parked, self.woken, self.due_ns
        )
    }

    /// A hanging server was let go and has not finished.
    fn hang_ended(&self) -> bool {
        self.leaving > 0 || self.hangs.iter().any(|h| !h.holds(self.now_ns))
    }
}

#[derive(Default)]
struct Shared {
    s: Mutex<State>,
    cv: Condvar,
    stall_ms: Option<u64>,
}

#[derive(Clone, Default)]
pub struct Virtual(Arc<Shared>);

impl Clock for Virtual {
    /// A request stalls after ten minutes of this clock, longer than any test plays; a read waits for its
    /// bytes however long the machine takes to bring them. Retries rest on this clock ([`Clock::rest_until`]), as
    /// long as on one.
    fn waits(&self) -> crate::Waits {
        crate::Waits { stall_ms: self.0.stall_ms.unwrap_or(600_000), read_ms: None, ..crate::Waits::default() }
    }

    fn rest_until(&self, at_us: i64) -> bool {
        let mut s = self.0.s.lock();
        let ns = at_us.saturating_mul(1_000);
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

    /// Waits on this clock's own condition, never the thread's park token: a device's pull that reaches
    /// the ring's low mark unparks the engine itself, and the test's device delivers that wake through
    /// [`Virtual::woke_engine`] when its tick ends, so one pull is one wake however the threads run.
    fn sleep(&self, ms: Option<u64>) {
        let mut s = self.0.s.lock();
        s.running = true;
        if s.woken {
            // Woken during the turn: turn again.
            return;
        }
        s.parked = true;
        s.deadline_ns = ms.map(|ms| s.now_ns.saturating_add(ms as i64 * 1_000_000));
        s.sleeps += 1;
        let at = s.now_ns / 1_000_000;
        s.naps.push((at, ms));
        self.0.cv.notify_all();
        while !s.woken {
            self.0.cv.wait(&mut s);
        }
        s.parked = false;
        s.deadline_ns = None;
    }

    fn woke(&self) {
        self.0.s.lock().woken = false;
    }

    /// Wakes the engine; `thread` is unparked too, being another thread waiting for a song's bytes.
    fn wake(&self, thread: &Thread) {
        let mut s = self.0.s.lock();
        s.woken = true;
        self.0.cv.notify_all();
        thread.unpark();
    }

    fn let_loaders_run(&self) {
        let started = Instant::now();
        let mut s = self.0.s.lock();
        while s.loaders_busy() {
            assert!(started.elapsed() < STUCK, "a loader never finished taking bytes in: {}", s.counts());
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
        self.0.cv.notify_all();
    }
}

impl Virtual {
    /// A clock with a shorter request stall for tests that wait for one.
    pub fn with_stall_ms(stall_ms: u64) -> Self {
        Self(Arc::new(Shared { stall_ms: Some(stall_ms), ..Shared::default() }))
    }

    pub fn now_ns(&self) -> i64 {
        self.0.s.lock().now_ns
    }

    /// Blocks until the engine sleeps with nothing due now, and no loader takes bytes in (one blocked
    /// in a server waiting for this clock does not count).
    pub fn settle(&self) {
        let started = Instant::now();
        let mut s = self.0.s.lock();
        while !(s.parked && !s.woken && !s.hang_ended() && !s.loaders_busy()) {
            assert!(started.elapsed() < STUCK, "the engine did not go to sleep, or a loader never finished taking bytes in: {}", s.counts());
            self.0.cv.wait_for(&mut s, Duration::from_millis(1));
        }
    }

    /// Blocks a server thread until the clock reaches `ns`.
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

    /// Blocks until a server or loader waits for a time of this clock still to come, or `done` holds; that
    /// time, the earliest, unless done. For a test with no engine, which moves the clock to it.
    pub fn next_due(&self, done: impl Fn() -> bool) -> Option<i64> {
        loop {
            if done() {
                return None;
            }
            let mut s = self.0.s.lock();
            // A loader still at work, or let go and not yet running, may come to wait for a nearer time.
            match s.due_ns.iter().min() {
                Some(&t) if t > s.now_ns && !s.loaders_busy() => return Some(t),
                _ => {}
            }
            self.0.cv.wait_for(&mut s, Duration::from_millis(1));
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

    /// Blocks a server thread while `on` holds (a hung request), at most `limit` of real time; the clock
    /// moves meanwhile. Once `on` no longer holds, the clock waits until the [`Hang`] is dropped.
    pub fn hang_while(&self, on: impl Fn() -> bool + Send + Sync + 'static, limit: Duration) -> Hang {
        self.hang(Arc::new(on), None, limit)
    }

    /// Blocks a server thread while `on` holds, until the clock reaches `ns` (stopping there); the clock
    /// moves meanwhile. Let go, the clock waits until the [`Hang`] is dropped.
    pub fn hold_until(&self, ns: i64, on: impl Fn() -> bool + Send + Sync + 'static) -> Hang {
        let hang = self.hang(Arc::new(on), Some(ns), STUCK);
        assert!(!hang.held, "the test's clock never reached {ns} ns");
        hang
    }

    fn hang(&self, on: Arc<dyn Fn() -> bool + Send + Sync>, until_ns: Option<i64>, limit: Duration) -> Hang {
        let started = Instant::now();
        let mut s = self.0.s.lock();
        let id = s.next_hang;
        s.next_hang += 1;
        let hanging = Hanging { id, on, until_ns };
        s.hangs.push(hanging.clone());
        s.due_ns.extend(until_ns);
        s.time_waiters += 1;
        let held = loop {
            if !hanging.holds(s.now_ns) {
                break false;
            }
            if s.over || started.elapsed() >= limit {
                break true;
            }
            self.0.cv.wait_for(&mut s, Duration::from_millis(1));
        };
        s.hangs.retain(|g| g.id != id);
        if let Some(k) = until_ns.and_then(|t| s.due_ns.iter().position(|&d| d == t)) {
            s.due_ns.remove(k);
        }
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
        self.advance(&mut self.0.s.lock(), ns);
    }

    fn advance(&self, s: &mut State, ns: i64) {
        s.now_ns = s.now_ns.max(ns);
        self.0.cv.notify_all();
        if s.deadline_ns.is_some_and(|d| d <= s.now_ns) {
            s.deadline_ns = None;
            self.poke(s);
        }
    }

    /// The test woke the engine (e.g. a pull reached the ring's low mark).
    pub fn woke_engine(&self) {
        self.poke(&mut self.0.s.lock());
    }

    fn poke(&self, s: &mut State) {
        if s.running {
            s.woken = true;
            self.0.cv.notify_all();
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
    /// It ran out of real time while its condition still held, or the test ended first.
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

/// The test is over: servers still waiting for its clock or hanging run on, so their threads end.
impl<D: Device> Drop for Stepper<D> {
    fn drop(&mut self) {
        // Under one lock: a server holding until a time finds it reached whenever it finds the test over.
        let mut s = self.clock.0.s.lock();
        s.over = true;
        self.clock.advance(&mut s, i64::MAX);
    }
}

/// A clock that never moves, for fetches a test starts without an engine: no request stalls and no read
/// gives up however slowly the machine runs, so only the test ends either; a seek is far by its bytes
/// alone, no arrival rate being measured; a retry rests in real time, cut short when its song is let go.
#[derive(Clone, Copy)]
pub struct Still;

impl Clock for Still {
    fn now_ms(&self) -> i64 {
        0
    }

    fn sleep(&self, _: Option<u64>) {
        unreachable!("no engine runs on a still clock")
    }

    fn waits(&self) -> crate::Waits {
        crate::Waits { read_ms: None, ..crate::Waits::default() }
    }
}

