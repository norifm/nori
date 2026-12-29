//! Where the core's async work runs. A [`Tasks`] spawns futures and makes timers: natively [`Native`],
//! one thread that parks while no task is ready and no timer is due; in a browser `Local`, the page's
//! event loop and `setTimeout`. Work waits on futures (a request, a [`Tasks::sleep`], a [`Notify`]),
//! picks the first of two with `futures_util::future::select`, and is cancelled by dropping what it waits on.
//!
//! A task's futures must not block the thread they are polled on: a request answers from the
//! platform's own threads or event loop and wakes its task then.

use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use nori_time::Duration;

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
mod native;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub use native::{Busy, Native};
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod web;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub use web::{Local, OneThread};

thread_local! {
    static BACKGROUND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `work` nobody looks at while it goes on (an update by itself): what it asks of a source that answers one
/// call at a time waits behind what a page asks ([`in_background`]).
pub fn background<F: Future>(work: F) -> Background<F> {
    Background(Box::pin(work))
}

/// [`background`]'s work.
pub struct Background<F>(Pin<Box<F>>);

impl<F: Future> Future for Background<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        struct Back(bool);
        impl Drop for Back {
            fn drop(&mut self) {
                BACKGROUND.set(self.0);
            }
        }
        let _back = Back(BACKGROUND.replace(true));
        self.0.as_mut().poll(cx)
    }
}

/// Whether what runs on this thread now is [`background`] work.
pub fn in_background() -> bool {
    BACKGROUND.get()
}

/// A spawned piece of work.
pub type Task = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// A timer: ready once its time has passed. Dropping it cancels it.
pub type Sleep = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// When a thread outside the executor stops waiting (a held request, a pause): [`Tasks::deadline`].
pub enum Deadline {
    /// The thread waits until then on its own: no task or timer of the executor's has a part in it.
    At(nori_time::Instant),
    /// A simulated clock runs the deadline's `due` once it is moved there, on the thread that moves it;
    /// dropping this first cancels it.
    Simulated(Box<dyn Send>),
}

/// Runs tasks and keeps time for them.
pub trait Tasks: Send + Sync {
    /// Runs `task` until it ends.
    fn spawn(&self, task: Task);

    /// Ready once `after` has passed on this executor's clock.
    fn sleep(&self, after: Duration) -> Sleep;

    /// This device's clock, µs, as the executor's timers keep it ([`nori_time::device_us`]; a simulated
    /// executor's own).
    fn now_us(&self) -> i64 {
        nori_time::device_us()
    }

    /// The wall clock, ms since the Unix epoch, as the executor keeps it ([`nori_time::unix_ms`]; a
    /// simulated executor's own clock).
    fn unix_ms(&self) -> i64 {
        nori_time::unix_ms()
    }

    /// Outside work that now waits for the executor's own work (a request held until something
    /// changes): while the guard lives it does not keep a simulated clock from moving. None elsewhere.
    fn waiting(&self) -> Option<Box<dyn Send>> {
        None
    }

    /// A deadline `after` from now for a thread outside the executor, which nothing the executor runs
    /// can hold up: on a real clock the thread waits out [`Deadline::At`] itself and `due` is dropped; a
    /// simulated clock runs `due` when moved past it.
    fn deadline(&self, after: Duration, due: Box<dyn FnOnce() + Send>) -> Deadline {
        drop(due);
        Deadline::At(nori_time::Instant::now() + after)
    }

    /// Runs `waited` to completion on this thread, as [`block_on`] does; a simulated executor moves its
    /// clock meanwhile.
    fn block_on(&self, waited: Pin<&mut (dyn Future<Output = ()> + Send + '_)>) {
        block_on(waited)
    }

    /// Runs `waited` on this thread until it ends or `within` has passed on this executor's clock; false
    /// then, even when `waited` ended meanwhile. It waits on the calling thread alone, as [`block_within`] does: the executor's own work never
    /// holds it past `within` (a simulated executor's clock moves only when its test moves it).
    fn block_within(&self, within: Duration, waited: Pin<&mut (dyn Future<Output = ()> + Send + '_)>) -> bool {
        block_within(within, waited)
    }
}

/// Wakes the parked thread.
struct Unpark(std::thread::Thread);

impl std::task::Wake for Unpark {
    fn wake(self: std::sync::Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &std::sync::Arc<Self>) {
        self.0.unpark();
    }
}

/// A waker that unparks `thread`.
pub fn unparks(thread: std::thread::Thread) -> Waker {
    Waker::from(std::sync::Arc::new(Unpark(thread)))
}

/// Runs `f` to completion on this thread, parking while it waits (a platform transport answers from its
/// own threads; a blocking one is ready at the first poll).
pub fn block_on<F: Future>(f: F) -> F::Output {
    let waker = unparks(std::thread::current());
    let mut cx = Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

/// Runs `f` on this thread until it ends or `within` has passed in real time; false then, even when `f`
/// ended meanwhile. A timed park on this thread: no timer, no executor.
pub fn block_within(within: Duration, f: impl Future<Output = ()>) -> bool {
    let deadline = nori_time::Instant::now().checked_add(within);
    let waker = unparks(std::thread::current());
    let mut cx = Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    loop {
        let left = deadline.map(|d| d.saturating_duration_since(nori_time::Instant::now()));
        if left.is_some_and(|l| l.is_zero()) {
            return false;
        }
        if f.as_mut().poll(&mut cx).is_ready() {
            return true;
        }
        match left {
            Some(left) => std::thread::park_timeout(left),
            None => std::thread::park(),
        }
    }
}

/// Wakes every task waiting on it. A [`Notify::notified`] made before a notice is ready after it, so a
/// task makes it, checks what it waits for, then awaits it, and misses nothing in between.
#[derive(Default)]
pub struct Notify {
    /// Notices so far, and the tasks waiting for the next.
    inner: Mutex<(u64, Vec<Waker>)>,
}

impl Notify {
    pub fn notify(&self) {
        let waiting = {
            let mut n = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            n.0 += 1;
            std::mem::take(&mut n.1)
        };
        waiting.into_iter().for_each(Waker::wake);
    }

    /// Ready once `done` holds, checked now and after each notice.
    pub async fn until(&self, done: impl Fn() -> bool) {
        loop {
            let notified = self.notified();
            if done() {
                return;
            }
            notified.await;
        }
    }

    /// Ready at the next notice after now.
    pub fn notified(&self) -> Notified<'_> {
        let seen = self.inner.lock().unwrap_or_else(|e| e.into_inner()).0;
        Notified { notify: self, seen }
    }
}

/// See [`Notify::notified`].
pub struct Notified<'a> {
    notify: &'a Notify,
    seen: u64,
}

impl Future for Notified<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut n = self.notify.inner.lock().unwrap_or_else(|e| e.into_inner());
        if n.0 != self.seen {
            return Poll::Ready(());
        }
        if !n.1.iter().any(|w| w.will_wake(cx.waker())) {
            n.1.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::pin;
    use std::sync::Arc;
    use std::task::Wake;

    struct Count(std::sync::atomic::AtomicUsize);

    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[test]
    fn a_notice_reaches_what_was_made_before_it() {
        let notify = Notify::default();
        let woken = Arc::new(Count(Default::default()));
        let waker = Waker::from(woken.clone());
        let mut cx = Context::from_waker(&waker);
        let mut before = pin!(notify.notified());
        let mut unpolled = pin!(notify.notified());
        assert!(before.as_mut().poll(&mut cx).is_pending());
        assert!(before.as_mut().poll(&mut cx).is_pending(), "polled twice, it waits once");
        notify.notify();
        assert_eq!(woken.0.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(before.as_mut().poll(&mut cx).is_ready());
        assert!(unpolled.as_mut().poll(&mut cx).is_ready(), "the notice came before the first poll");
        let mut after = pin!(notify.notified());
        assert!(after.as_mut().poll(&mut cx).is_pending(), "a notice is not kept for what comes after it");
    }
}
