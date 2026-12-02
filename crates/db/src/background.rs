//! The thread database writes run on, so callers (often the main or audio thread) never wait on the
//! database.

use std::sync::mpsc::channel;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{
    mpsc::{Receiver, Sender},
    Arc, Mutex, OnceLock,
};

#[cfg(not(target_arch = "wasm32"))]
type Job = Box<dyn FnOnce() + Send>;

/// Runs jobs one after another on its own thread, started at the first job; the thread ends with the
/// last clone. The web has no threads (and builds without unwinding): there a job runs at once.
#[derive(Clone, Default)]
pub struct Writer {
    #[cfg(not(target_arch = "wasm32"))]
    jobs: Arc<OnceLock<Sender<Job>>>,
    /// A held writer's jobs: they run only in [`Writer::flush`].
    #[cfg(not(target_arch = "wasm32"))]
    held: Option<Arc<Mutex<Receiver<Job>>>>,
}

#[cfg(not(target_arch = "wasm32"))]
fn caught(job: Job) {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    if catch_unwind(AssertUnwindSafe(job)).is_err() {
        nori_model::alog::info("background: a write panicked");
    }
}

impl Writer {
    /// A writer that has no thread: its jobs wait until [`Writer::flush`] runs them on the caller's
    /// thread. A test's, so a write lands only where something waits for it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn held() -> Writer {
        let (tx, rx) = channel::<Job>();
        Writer { jobs: Arc::new(OnceLock::from(tx)), held: Some(Arc::new(Mutex::new(rx))) }
    }

    /// Runs `job` after earlier jobs. A job that panics is logged; the jobs after it still run.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn run(&self, job: impl FnOnce() + Send + 'static) {
        let jobs = self.jobs.get_or_init(|| {
            let (tx, rx) = channel::<Job>();
            std::thread::Builder::new()
                .name("nori-core".into())
                .spawn(move || rx.into_iter().for_each(caught))
                .expect("spawn the background thread");
            tx
        });
        let _ = jobs.send(Box::new(job));
    }

    #[cfg(target_arch = "wasm32")]
    pub fn run(&self, job: impl FnOnce() + Send + 'static) {
        job();
    }

    /// Waits until the jobs sent so far have run: a client quitting, so its last writes are kept.
    pub fn flush(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(held) = &self.held {
            let jobs = held.lock().unwrap_or_else(|e| e.into_inner());
            jobs.try_iter().for_each(caught);
            return;
        }
        let (tx, rx) = channel();
        self.run(move || {
            let _ = tx.send(());
        });
        let _ = rx.recv();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panicking_write_stops_no_other() {
        let w = Writer::default();
        w.run(|| panic!("a broken write"));
        let (tx, rx) = channel();
        w.run(move || tx.send(()).unwrap());
        w.flush();
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn held_jobs_run_at_the_flush() {
        let w = Writer::held();
        let (tx, rx) = channel();
        let again = w.clone();
        let tx2 = tx.clone();
        w.run(move || again.run(move || tx2.send(2).unwrap()));
        w.run(move || tx.send(1).unwrap());
        assert!(rx.try_recv().is_err());
        w.flush();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [1, 2]);
    }
}
