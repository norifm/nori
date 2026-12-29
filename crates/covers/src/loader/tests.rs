//! Loader tests on real worker threads over a transport that records requests and can hold them. A
//! test holds a worker or a fetch thread at a [`Point`] to force the order it is about, and the loader's
//! clock stands still until the test moves it ([`pass`]).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use nori_core::covers::CoverNet;
use nori_core::transport::{Exchange, FailureKind, Transport, TransportError, TransportResponse};
use nori_testdir::STUCK;
use parking_lot::{Condvar, Mutex, MutexGuard};

use super::{Config, Error, FlightState, Loader, Paint, Shown, FAILURE_REST, IDLE};
use crate::decode::{header, Decoder, Error as DecodeError};
use crate::disk::{DiskCache, Key};
use crate::memory::{Image, Sized};
use crate::scale::Alpha;

/// Where a worker or a fetch thread can be held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Point {
    /// A worker handed its cover to a fetch thread and is not yet back at the queue.
    Handed,
    /// A fetch thread queued the cover it fetched for decoding, or, no worker starting, is about to fail it.
    Fetched,
    /// A worker is ending.
    Leaving,
    /// A worker counted itself idle (under the loader's lock: never held).
    Waiting,
    /// A fetch thread waits for fetched covers to be taken (under the loader's lock: never held).
    Full,
}

/// The loader's side of a test: the points reached, the point held, and a clock that moves only when the
/// test moves it.
pub(super) struct Rig {
    points: Mutex<Points>,
    passed: Condvar,
    clock: Mutex<Clock>,
    armed: Condvar,
    started: Instant,
    starts: Mutex<Starts>,
}

/// The loader's threads the system refuses (by name), and how many it refused.
#[derive(Default)]
struct Starts {
    refusing: Option<&'static str>,
    refused: usize,
}

#[derive(Default)]
struct Points {
    reached: [usize; 5],
    held: Option<Point>,
}

#[derive(Default)]
struct Clock {
    /// Time since the loader was made.
    now: Duration,
    /// When each worker waiting on the idle clock times out, and how many times one began or ended.
    deadlines: Vec<Duration>,
    turns: u64,
}

impl Default for Rig {
    fn default() -> Rig {
        Rig { points: Mutex::default(), passed: Condvar::new(), clock: Mutex::default(), armed: Condvar::new(), started: Instant::now(), starts: Mutex::default() }
    }
}

impl Rig {
    /// A thread reached `point`: counted, and held there while the test holds it.
    pub(super) fn at(&self, point: Point) {
        let mut p = self.points.lock();
        p.reached[point as usize] += 1;
        self.passed.notify_all();
        while p.held == Some(point) {
            self.passed.wait(&mut p);
        }
    }

    /// The loader's thread start: refused while the test refuses threads of that name.
    pub(super) fn start(&self, name: &str, f: impl FnOnce() + Send + 'static) -> bool {
        let mut starts = self.starts.lock();
        if starts.refusing == Some(name) {
            starts.refused += 1;
            return false;
        }
        super::start(name, f)
    }

    /// Sets which threads are refused; how many were refused so far.
    fn refuse(&self, refusing: Option<&'static str>) -> usize {
        let mut starts = self.starts.lock();
        starts.refusing = refusing;
        starts.refused
    }

    pub(super) fn now(&self) -> Instant {
        self.started + self.clock.lock().now
    }

    /// The loader's idle wait on this clock, as `Condvar::wait_for`: woken only by work (also a wake it
    /// missed while it looked at the clock), else timed out once [`pass`] moved the clock past `idle`,
    /// looked at every [`LOOK`].
    pub(super) fn wait_idle<T>(&self, work: &WorkSignal, jobs: &mut MutexGuard<'_, T>, idle: Duration) -> bool {
        let deadline = {
            let mut c = self.clock.lock();
            let deadline = c.now + idle;
            c.deadlines.push(deadline);
            c.turns += 1;
            self.armed.notify_all();
            deadline
        };
        let timed_out = loop {
            let missed = work.missed.load(Ordering::SeqCst);
            if !work.cv.wait_for(jobs, LOOK).timed_out() || work.missed.load(Ordering::SeqCst) != missed {
                break false;
            }
            if self.clock.lock().now >= deadline {
                break true;
            }
        };
        let mut c = self.clock.lock();
        let i = c.deadlines.iter().position(|&d| d == deadline).expect("its deadline");
        c.deadlines.swap_remove(i);
        c.turns += 1;
        self.armed.notify_all();
        timed_out
    }

    fn hold(&self, point: Point) {
        assert!(!matches!(point, Point::Waiting | Point::Full), "reached under the loader's lock");
        self.points.lock().held = Some(point);
    }

    fn open(&self) {
        self.points.lock().held = None;
        self.passed.notify_all();
    }

    /// Waits until `point` was reached `n` times.
    fn until(&self, point: Point, n: usize) {
        let mut p = self.points.lock();
        let deadline = Instant::now() + STUCK;
        while p.reached[point as usize] < n {
            assert!(!self.passed.wait_until(&mut p, deadline).timed_out(), "{point:?} reached {} times, not {n}", p.reached[point as usize]);
        }
    }
}

/// The loader's condvar for idle workers. It counts the wakes a worker on the idle clock missed while it
/// looked at the clock: those `Condvar::wait_for` would have woken it for.
pub(super) struct WorkSignal {
    cv: Condvar,
    missed: AtomicU64,
}

impl WorkSignal {
    pub(super) fn new() -> WorkSignal {
        WorkSignal { cv: Condvar::new(), missed: AtomicU64::new(0) }
    }

    /// A wake that finds no thread waiting was for one looking at the idle clock: the others wait for good.
    pub(super) fn notify_one(&self) {
        if !self.cv.notify_one() {
            self.missed.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub(super) fn notify_all(&self) {
        self.cv.notify_all();
        self.missed.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn wait<T>(&self, jobs: &mut MutexGuard<'_, T>) {
        self.cv.wait(jobs);
    }
}

/// How often a worker on the idle clock looks at it.
const LOOK: Duration = Duration::from_millis(5);

/// Lets `by` pass on `loader`'s clock.
fn pass<P: Paint>(loader: &Loader<P>, by: Duration) {
    loader.inner.test.clock.lock().now += by;
}

/// Waits until every worker waits for work, one of them on the idle clock.
fn until_resting<P: Paint>(loader: &Loader<P>) {
    let rig = &loader.inner.test;
    let deadline = Instant::now() + STUCK;
    loop {
        // Workers go idle under `jobs`, the last of them arming a deadline: a change to look at again.
        let turns = {
            let jobs = loader.inner.jobs.lock();
            let c = rig.clock.lock();
            if jobs.workers > 0 && jobs.idle == jobs.workers && !c.deadlines.is_empty() {
                return;
            }
            c.turns
        };
        let mut c = rig.clock.lock();
        while c.turns == turns {
            assert!(!rig.armed.wait_until(&mut c, deadline).timed_out(), "the workers never all waited");
        }
    }
}

/// Waits until every worker whose idle time is up has seen it.
fn until_timers_seen<P: Paint>(loader: &Loader<P>) {
    let rig = &loader.inner.test;
    let deadline = Instant::now() + STUCK;
    let mut c = rig.clock.lock();
    while c.deadlines.iter().any(|&d| d <= c.now) {
        assert!(!rig.armed.wait_until(&mut c, deadline).timed_out(), "a worker never saw its idle time up");
    }
}

/// The loader's threads.
const WORKER: &str = "nori-covers";
const FETCH: &str = "nori-covers-fetch";

const PHOTO: &str = "http://s/rest/getCoverArt.view?u=a&t=b&s=c&id=al-1&size=320";

struct Server {
    calls: Count,
    /// Requested URLs, in order.
    asked: Mutex<Vec<String>>,
    open: Mutex<bool>,
    opened: Condvar,
    status: u16,
    body: Mutex<Vec<u8>>,
}

impl Server {
    fn new(status: u16) -> Arc<Server> {
        let body = std::fs::read(format!("{}/testdata/photo.jpg", std::env::var("CARGO_MANIFEST_DIR").unwrap())).unwrap();
        Arc::new(Server { calls: Count::default(), asked: Mutex::new(Vec::new()), open: Mutex::new(true), opened: Condvar::new(), status, body: Mutex::new(body) })
    }

    fn hold(&self) {
        *self.open.lock() = false;
    }

    fn release(&self) {
        *self.open.lock() = true;
        self.opened.notify_all();
    }

    fn calls(&self) -> usize {
        self.calls.get()
    }

    /// Waits until `n` requests arrived.
    fn wait_calls(&self, n: usize) {
        self.calls.until(|c| c >= n);
    }
}

#[async_trait::async_trait]
impl Transport for Server {
    async fn get(&self, url: String, _timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        self.asked.lock().push(url);
        self.calls.add(1);
        let mut open = self.open.lock();
        while !*open {
            self.opened.wait(&mut open);
        }
        if self.status == 0 {
            return Err(TransportError::Failed { kind: FailureKind::Connect, detail: Some("refused".into()) });
        }
        Ok(TransportResponse { status: self.status, body: self.body.lock().clone(), headers: Vec::new() })
    }

    async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
        self.get(request.url, request.timeout_ms).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> nori_core::transport::Network {
        nori_core::transport::Network::Unmetered
    }
}

fn dir(name: &str) -> nori_testdir::TempDir {
    nori_testdir::TempDir::new(&format!("covers-loader-{name}"))
}

fn config(dir: Option<PathBuf>, workers: usize) -> Config {
    Config { dir, disk_bytes: 1 << 20, kept_dir: None, memory_bytes: 1 << 20, workers, fetches: workers, alpha: Alpha::Straight, timeout_ms: 0, idle: IDLE }
}

/// Receives `n` answers.
fn answers(rx: &mpsc::Receiver<Result<Arc<Image>, Error>>, n: usize) -> Vec<Result<Arc<Image>, Error>> {
    (0..n).map(|_| rx.recv_timeout(STUCK).expect("an answer")).collect()
}

#[test]
fn trim_drops_decoded_covers() {
    let server = Server::new(200);
    let loader = Loader::new(config(None, 1), CoverNet::over(server.clone()));
    let first = loader.load(PHOTO, 8, 8).unwrap();
    assert!(Arc::ptr_eq(&first, &loader.load(PHOTO, 8, 8).unwrap()));
    assert_eq!(server.calls(), 1);
    loader.trim();
    assert_eq!(loader.inner.memory.bytes(), 0);
    let reloaded = loader.load(PHOTO, 8, 8).unwrap();
    assert!(!Arc::ptr_eq(&first, &reloaded));
    assert_eq!(server.calls(), 2, "with no disk cache the cover is fetched again");
}

#[test]
fn shared_fetches() {
    let server = Server::new(200);
    server.hold();
    let loader = Loader::new(config(None, 3), CoverNet::over(server.clone()));
    let (tx, rx) = mpsc::channel();
    let tickets: Vec<_> = (0..5)
        .map(|_| {
            let tx = tx.clone();
            loader.request(PHOTO, 16, 16, move |r| tx.send(r).unwrap())
        })
        .collect();
    server.release();
    let got = answers(&rx, 5);
    assert_eq!(server.calls(), 1);
    let first = got[0].as_ref().unwrap();
    assert_eq!((first.width, first.height, first.pixels.len()), (16, 16, 16 * 16 * 4));
    assert!(got.iter().all(|r| Arc::ptr_eq(r.as_ref().unwrap(), first)));
    // Served from memory afterwards.
    assert!(Arc::ptr_eq(&loader.load(PHOTO, 16, 16).unwrap(), first));
    assert_eq!(server.calls(), 1);
    // Another size decodes again.
    assert_eq!(loader.load(PHOTO, 8, 8).unwrap().width, 8);
    drop(tickets);

    // Custom painter decodes once for all waiters.
    let server = Server::new(200);
    server.hold();
    let painted = Arc::new(AtomicUsize::new(0));
    let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(None, 2) }, CoverNet::over(server.clone()), Counted(painted.clone()));
    let (tx, rx) = mpsc::channel();
    let tickets: Vec<_> = (0..3)
        .map(|i| {
            let tx = tx.clone();
            loader.request(PHOTO, 30, 30, move |r| tx.send((i, r, std::thread::current().name().map(String::from))).unwrap())
        })
        .collect();
    server.release();
    let mut got: Vec<_> = (0..3).map(|_| rx.recv_timeout(STUCK).expect("a callback")).collect();
    got.sort_by_key(|(i, ..)| *i);
    assert_eq!(got.iter().map(|(i, ..)| *i).collect::<Vec<_>>(), [0, 1, 2], "one call back each");
    let first = got[0].1.as_ref().unwrap();
    assert!(got.iter().all(|(_, r, _)| Arc::ptr_eq(r.as_ref().unwrap(), first)));
    // Callbacks run on a worker thread.
    assert!(got.iter().all(|(.., thread)| thread.as_deref() == Some("nori-covers")));
    // photo.jpg is 40x30.
    assert_eq!(**first, Picture { asked: (30, 30), got: (30, 30) });
    assert_eq!(painted.load(Ordering::SeqCst), 1);
    // memory_bytes 0: nothing cached, so it decodes again.
    loader.load(PHOTO, 30, 30).unwrap();
    assert_eq!(painted.load(Ordering::SeqCst), 2);
    drop(tickets);
}

/// Navidrome refusing its account's right login until the test lets it in. Its own API takes the login.
struct Locks {
    photos: Arc<Server>,
    locked: AtomicBool,
}

#[async_trait::async_trait]
impl Transport for Locks {
    async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        let cover = url.contains("getCoverArt");
        let mut answer = self.photos.get(url.clone(), timeout_ms).await?;
        if url.starts_with("http://nav/") {
            answer.body = match self.locked.load(Ordering::SeqCst) {
                true => br#"{"subsonic-response":{"status":"failed","type":"navidrome","error":{"code":40,"message":"Wrong"}}}"#.to_vec(),
                false if cover => answer.body,
                false => br#"{"subsonic-response":{"status":"ok","type":"navidrome"}}"#.to_vec(),
            };
        }
        Ok(answer)
    }

    async fn send(&self, _: Exchange) -> Result<TransportResponse, TransportError> {
        Ok(TransportResponse { status: 200, body: br#"{"token":"t"}"#.to_vec(), headers: Vec::new() })
    }

    fn address_changed(&self) {}

    fn network(&self) -> nori_core::transport::Network {
        nori_core::transport::Network::Unmetered
    }
}

/// Covers of a server that has the account locked wait beside the fetch threads: another server's come
/// meanwhile, those left are not fetched, and the rest come once it is unlocked.
#[test]
fn covers_of_a_locked_account_hold_up_no_others() {
    let server = Arc::new(Locks { photos: Server::new(200), locked: AtomicBool::new(true) });
    let net = CoverNet::over(server.clone());
    let core = nori_core::Core::new(String::new(), "nav".into(), Default::default()).unwrap();
    let saved = nori_core::settings::SavedServer { id: "nav".into(), url: "http://nav".into(), user: "ann".into(), password: "new".into(), ..Default::default() };
    core.configure_profile(saved).unwrap();
    let client = nori_core::client::Client::new(core, server.clone(), net.clone());
    client.set_profile(nori_core::client::NetProfile { url: "http://nav".into(), ..Default::default() });
    let loader = Loader::new(config(None, 2), net);
    let (tx, rx) = mpsc::channel();
    let cover = |i: usize| format!("http://nav/rest/getCoverArt.view?u=ann&id=al-{i}&size=320");
    let mut tickets: Vec<_> = (0..6)
        .map(|i| {
            let tx = tx.clone();
            loader.request(&cover(i), 8, 8, move |r| tx.send((i, r.is_ok())).unwrap())
        })
        .collect();
    let deadline = Instant::now() + STUCK;
    while loader.inner.jobs.lock().locked.len() < 6 {
        assert!(Instant::now() < deadline, "not all set aside");
        std::thread::yield_now();
    }
    assert!(loader.load(PHOTO, 8, 8).is_ok(), "another server's cover comes");
    assert!(rx.try_recv().is_err());
    drop(tickets.pop());
    server.locked.store(false, Ordering::SeqCst);
    let mut got: Vec<_> = (0..5).map(|_| rx.recv_timeout(STUCK).expect("a cover")).collect();
    got.sort();
    assert_eq!(got, (0..5).map(|i| (i, true)).collect::<Vec<_>>());
    let asked = server.photos.asked.lock();
    let times = |i| asked.iter().filter(|u| **u == cover(i)).count();
    assert_eq!((times(0), times(5)), (2, 1), "the one left was not asked for again");
}

#[test]
fn dropped_tickets() {
    let server = Server::new(200);
    server.hold();
    let loader = Loader::new(config(None, 1), CoverNet::over(server.clone()));
    let (tx, rx) = mpsc::channel();
    let tx2 = tx.clone();
    // The single fetch thread is held on `a`; `b` is queued and cancelled.
    let first = loader.request("http://s/a", 8, 8, move |r| tx.send(r).unwrap());
    server.wait_calls(1);
    let second = loader.request("http://s/b", 8, 8, move |r| tx2.send(r).unwrap());
    second.cancel();
    server.release();
    assert!(answers(&rx, 1)[0].is_ok());
    assert!(loader.load("http://s/c", 8, 8).is_ok());
    assert_eq!(*server.asked.lock(), ["http://s/a", "http://s/c"], "b was never fetched");
    // The single worker served c after b's slot, so b would have been answered by now.
    assert!(rx.try_recv().is_err(), "the cancelled request was answered");
    first.detach();

    // Dropping one of two tickets still answers the other.
    let server = Server::new(200);
    server.hold();
    let loader = Loader::new(config(None, 1), CoverNet::over(server.clone()));
    let (tx, rx) = mpsc::channel();
    let busy = loader.request("http://s/busy", 8, 8, |_| {});
    server.wait_calls(1);
    let (called, dropped) = mpsc::channel();
    let gone = loader.request(PHOTO, 8, 8, move |_| called.send(()).unwrap());
    let kept = loader.request(PHOTO, 8, 8, move |r| tx.send(r).unwrap());
    drop(gone);
    server.release();
    let got = rx.recv_timeout(STUCK).expect("the view still there gets the cover").unwrap();
    assert_eq!((got.width, got.height), (8, 8));
    assert_eq!(dropped.recv_timeout(STUCK), Err(mpsc::RecvTimeoutError::Disconnected), "the view that let go was called back");
    assert_eq!(*server.asked.lock(), ["http://s/busy", PHOTO], "one fetch for the two views");
    drop((busy, kept));

    // Ticket dropped during fetch skips decode and callback.
    let server = Server::new(200);
    server.hold();
    let painted = Arc::new(AtomicUsize::new(0));
    let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(None, 1) }, CoverNet::over(server.clone()), Counted(painted.clone()));
    let (tx, rx) = mpsc::channel::<()>();
    let ticket = loader.request(PHOTO, 8, 8, move |_| tx.send(()).unwrap());
    server.wait_calls(1);
    drop(ticket);
    server.release();
    // Once the worker is free, the dropped cover was neither decoded nor answered.
    loader.load("http://s/next", 8, 8).unwrap();
    assert!(rx.try_recv().is_err(), "the view that left was called back");
    assert_eq!(painted.load(Ordering::SeqCst), 1, "decoded only the cover still wanted");

    // Rerequest after drop during fetch is answered.
    // Regression: skipping away and back while the cover downloads left the placeholder forever. The
    // new request must be answered whether it joins the running fetch or comes after it ended unwatched.
    let d = dir("again");
    let server = Server::new(200);
    server.hold();
    let loader = Loader::new(Config { memory_bytes: 0, ..config(Some(d.path().to_path_buf()), 1) }, CoverNet::over(server.clone()));
    let (tx, rx) = mpsc::channel();
    let first = loader.request(PHOTO, 8, 8, |_| {});
    server.wait_calls(1);
    drop(first);
    let tx2 = tx.clone();
    let back = loader.request(PHOTO, 8, 8, move |r| tx2.send(r).unwrap());
    server.release();
    assert!(answers(&rx, 1)[0].is_ok(), "joined the fetch that was out");
    drop(back);
    server.hold();
    let gone = loader.request("http://s/other", 8, 8, |_| {});
    server.wait_calls(2);
    drop(gone);
    server.release();
    // The unwatched fetch has ended; a new request is served from disk.
    loader.load("http://s/next", 8, 8).unwrap();
    let again = loader.request("http://s/other", 8, 8, move |r| tx.send(r).unwrap());
    assert!(answers(&rx, 1)[0].is_ok(), "asked again after the flight ended with nobody waiting");
    assert_eq!(server.calls(), 3, "the second ask was answered from the disk");
    drop(again);
}

#[test]
fn not_kept() {
    let d = dir("no-picture");
    let server = Server::new(200);
    *server.body.lock() = br#"{"subsonic-response":{"status":"failed"}}"#.to_vec();
    let loader = Loader::new(config(Some(d.to_path_buf()), 1), CoverNet::over(server.clone()));
    assert!(matches!(loader.load(PHOTO, 8, 8), Err(Error::Decode(DecodeError::Unknown))));
    assert_eq!(loader.disk().unwrap().bytes(), 0);

    let d = dir("error");
    let server = Server::new(404);
    let loader = Loader::new(config(Some(d.to_path_buf()), 1), CoverNet::over(server.clone()));
    assert_eq!(loader.load(PHOTO, 8, 8), Err(Error::Status(404)));
    assert_eq!(loader.disk().unwrap().bytes(), 0);
    drop(loader);
}

#[test]
fn failures_remembered_unless_unreachable() {
    for (status, error) in [(404, Error::Status(404)), (200, Error::Decode(DecodeError::Unknown))] {
        let server = Server::new(status);
        *server.body.lock() = b"not a picture".to_vec();
        let loader = Loader::new(config(None, 1), CoverNet::over(server.clone()));
        for _ in 0..10 {
            assert_eq!(loader.load(PHOTO, 8, 8), Err(error.clone()));
        }
        // Any size of the same cover.
        assert_eq!(loader.load(PHOTO, 16, 16), Err(error));
        assert_eq!(server.calls(), 1);
        loader.trim();
        let _ = loader.load(PHOTO, 8, 8);
        assert_eq!(server.calls(), 2);
        // Asked again once the failure has rested.
        pass(&loader, FAILURE_REST);
        let _ = loader.load(PHOTO, 8, 8);
        assert_eq!(server.calls(), 3);
    }

    let server = Server::new(0);
    let loader = Loader::new(config(None, 1), CoverNet::over(server.clone()));
    for _ in 0..3 {
        assert!(matches!(loader.load(PHOTO, 8, 8), Err(Error::Transport { .. })));
    }
    assert_eq!(server.calls(), 3);
}

#[test]
fn disk_keys() {
    // Playlist covers (`pl-<id>_<changed>`) are kept like albums', and a cached cover is found offline
    // under another token/salt or the server's alternate address, but not at another size.
    let d = dir("playlist");
    let net = |over: Arc<Server>| {
        let net = CoverNet::over(over);
        net.alike("http://lan.test:4533", "https://wan.test");
        net
    };
    let id = "pl-6b2d0c1e-5f7a-4e21-9d3c-0a1b2c3d4e5f_65f0a1b2";
    let at = |base: &str, t: &str, s: &str, size: u32| format!("{base}/rest/getCoverArt?u=a&t={t}&s={s}&v=1.16.1&c=nori&f=json&id={id}&size={size}");
    let first = at("http://lan.test:4533", "tok1", "salt1", 320);
    {
        let loader = Loader::new(config(Some(d.to_path_buf()), 2), net(Server::new(200)));
        loader.load(&first, 8, 8).unwrap();
        assert!(loader.disk().unwrap().contains(Key::of(&CoverNet::default(), &first)), "the playlist's cover is kept");
    }
    let down = Server::new(0);
    let loader = Loader::new(config(Some(d.to_path_buf()), 2), net(down.clone()));
    for url in [first.clone(), at("http://lan.test:4533", "tok2", "salt2", 320), at("https://wan.test", "tok1", "salt1", 320), at("http://wan.test", "tok3", "salt3", 320)] {
        assert_eq!(loader.load(&url, 8, 8).map(|p| p.width), Ok(8), "{url}");
    }
    assert_eq!(down.calls(), 0);
    for url in [at("http://lan.test:4533", "tok2", "salt2", 320), at("https://wan.test", "tok1", "salt1", 320)] {
        assert_eq!(loader.key(&url), loader.key(&first), "{url}");
    }
    assert_ne!(loader.key(&at("http://lan.test:4533", "tok1", "salt1", 800)), loader.key(&first));
    assert!(loader.load(&at("http://lan.test:4533", "tok1", "salt1", 800), 8, 8).is_err(), "another size is another file");
    assert!(loader.load(&at("http://elsewhere.test", "tok1", "salt1", 320), 8, 8).is_err(), "another server's is its own");
    // Provider playlists are never kept.
    let provider = "http://lan.test:4533/rest/getCoverArt?u=a&id=pl-deezer-9&size=320";
    let up = Loader::new(config(Some(d.to_path_buf()), 1), CoverNet::over(Server::new(200)));
    up.load(provider, 8, 8).unwrap();
    assert!(!up.disk().unwrap().contains(Key::of(&CoverNet::default(), provider)));
    drop((loader, up));

    // Legacy full url key is found and migrated.
    let d = dir("legacy");
    let bytes = std::fs::read(format!("{}/testdata/photo.jpg", std::env::var("CARGO_MANIFEST_DIR").unwrap())).unwrap();
    DiskCache::open(d.to_path_buf(), 1 << 20).unwrap().put(Key::of_address(PHOTO), &bytes).unwrap();
    let down = Server::new(0);
    let loader = Loader::new(config(Some(d.to_path_buf()), 1), CoverNet::over(down.clone()));
    assert_eq!(loader.load(PHOTO, 8, 8).map(|p| p.width), Ok(8));
    assert_eq!(down.calls(), 0);
    let disk = loader.disk().unwrap();
    assert!(disk.contains(Key::of(&CoverNet::default(), PHOTO)) && !disk.contains(Key::of_address(PHOTO)));
    drop(loader);

    // Disk cache survives restart except provider covers.
    let d = dir("disk");
    let provider = "http://s/rest/getCoverArt.view?u=a&id=ext-deezer-1&size=320";
    {
        let loader = Loader::new(config(Some(d.to_path_buf()), 2), CoverNet::over(Server::new(200)));
        loader.load(PHOTO, 8, 8).unwrap();
        loader.load(provider, 8, 8).unwrap();
        let disk = loader.disk().unwrap();
        assert!(disk.contains(Key::of(&CoverNet::default(), PHOTO)) && disk.path(Key::of(&CoverNet::default(), PHOTO)).exists());
        assert!(!disk.contains(Key::of(&CoverNet::default(), provider)));
    }
    // Server down: the kept cover loads, the provider's fails.
    let down = Server::new(0);
    let loader = Loader::new(config(Some(d.to_path_buf()), 2), CoverNet::over(down.clone()));
    assert_eq!(loader.load(PHOTO, 8, 8).unwrap().width, 8);
    assert_eq!(down.calls(), 0);
    assert!(matches!(loader.load(provider, 8, 8), Err(Error::Transport { kind: FailureKind::Connect, .. })));
    drop(loader);
}

#[test]
fn provider_files_kept_in_memory() {
    // A page measures the provider cover its list just drew without asking the provider again; the file
    // never reaches the disk and goes with the loader's memory.
    let d = dir("provider-memory");
    let server = Server::new(200);
    let provider = "http://s/rest/getCoverArt.view?u=a&id=pl-ytmusic-LM&size=320";
    let loader = Loader::new(config(Some(d.to_path_buf()), 1), CoverNet::over(server.clone()));
    loader.load(provider, 8, 8).unwrap();
    let mut file = Vec::new();
    loader.read(provider, &mut file).unwrap();
    assert!(header(&file).is_ok());
    assert_eq!(server.calls(), 1);
    assert!(!loader.disk().unwrap().contains(Key::of(&CoverNet::default(), provider)));
    loader.trim();
    loader.read(provider, &mut file).unwrap();
    assert_eq!(server.calls(), 2);
}

#[test]
fn dropped_loader_answers_closed() {
    let server = Server::new(200);
    server.hold();
    let loader = Loader::new(config(None, 1), CoverNet::over(server.clone()));
    let (tx, rx) = mpsc::channel();
    let _held = loader.request("http://s/a", 8, 8, |_| {});
    server.wait_calls(1);
    let _waiting = loader.request("http://s/b", 8, 8, move |r| tx.send(r).unwrap());
    drop(loader);
    assert_eq!(answers(&rx, 1)[0], Err(Error::Closed));
    server.release();
}

/// Custom painter recording the requested and computed sizes and counting decodes.
struct Counted(Arc<AtomicUsize>);

#[derive(Debug, Clone, PartialEq)]
struct Picture {
    asked: (u32, u32),
    got: (usize, usize),
}

impl Paint for Counted {
    type Picture = Arc<Picture>;

    fn paint(&self, _: &mut Decoder, bytes: &[u8], width: u32, height: u32) -> Result<Arc<Picture>, DecodeError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let h = header(bytes)?;
        Ok(Arc::new(Picture { asked: (width, height), got: h.fill(width as usize, height as usize) }))
    }

    fn bytes(_: &Arc<Picture>) -> usize {
        100
    }
}

/// Painter counting its paints, each waiting while `shut`.
struct Gated {
    painted: Arc<Count>,
    shut: Arc<(Mutex<bool>, Condvar)>,
}

impl Paint for Gated {
    type Picture = ();

    fn paint(&self, _: &mut Decoder, _: &[u8], _: u32, _: u32) -> Result<(), DecodeError> {
        self.painted.add(1);
        let mut shut = self.shut.0.lock();
        while *shut {
            self.shut.1.wait(&mut shut);
        }
        Ok(())
    }

    fn bytes(_: &()) -> usize {
        0
    }
}

#[test]
fn warm_fetches_without_decoding() {
    let d = dir("warm");
    let server = Server::new(200);
    let (painted, shut) = (Arc::new(Count::default()), Arc::new((Mutex::new(true), Condvar::new())));
    let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(Some(d.to_path_buf()), 1) }, CoverNet::over(server.clone()), Gated { painted: painted.clone(), shut: shut.clone() });
    // The one worker is decoding; warm-ups and a later view queue behind it.
    let busy = loader.request("http://s/busy", 8, 8, |_| {});
    painted.until(|n| n == 1);
    loader.warm(PHOTO);
    loader.warm("http://s/rest/getCoverArt.view?u=a&id=ext-deezer-1&size=320");
    let late = loader.request("http://s/late", 8, 8, |_| {});
    let next = "http://s/rest/getCoverArt.view?u=a&id=al-2&size=320";
    loader.warm(next);
    *shut.0.lock() = false;
    shut.1.notify_all();
    server.wait_calls(4);
    // The view decoded.
    painted.until(|n| n == 2);
    // Warm-ups are fetched in order: once `next` is asked for, the photo is on the disk.
    assert!(loader.disk().unwrap().contains(Key::of(&CoverNet::default(), PHOTO)), "warmed");
    // The view went before the warm-ups, the provider cover was skipped, nothing warmed was decoded.
    assert_eq!(*server.asked.lock(), ["http://s/busy", "http://s/late", PHOTO, next]);
    // Warming a cached cover does not refetch: once `then` is asked for, the repeated warm was processed.
    loader.warm(PHOTO);
    let then = "http://s/rest/getCoverArt.view?u=a&id=al-3&size=320";
    loader.warm(then);
    server.wait_calls(5);
    assert_eq!(*server.asked.lock(), ["http://s/busy", "http://s/late", PHOTO, next, then], "the warmed cover not fetched again");
    assert_eq!(painted.get(), 2);
    // `read` serves the raw bytes from disk.
    let mut bytes = Vec::new();
    loader.read(PHOTO, &mut bytes).unwrap();
    assert_eq!(bytes, *server.body.lock());
    assert_eq!(server.calls(), 5, "read from the disk, not fetched: {:?}", server.asked.lock());
    drop((busy, late));
    drop(loader);
}

#[test]
fn kept_never_waits_on_the_network() {
    let d = dir("kept");
    let server = Server::new(200);
    let loader = Loader::new(config(Some(d.to_path_buf()), 1), CoverNet::over(server.clone()));
    server.hold();
    let mut bytes = Vec::new();
    assert!(!loader.kept(PHOTO, &mut bytes), "a miss answers at once while the server holds");
    server.wait_calls(1);
    // One worker: once `next` is asked for, the photo is on the disk.
    loader.warm("http://s/rest/getCoverArt.view?u=a&id=al-2&size=320");
    server.release();
    server.wait_calls(2);
    assert!(loader.kept(PHOTO, &mut bytes));
    assert_eq!(bytes, *server.body.lock());
    assert_eq!(server.calls(), 2, "read from the disk, not fetched again");
}

#[test]
fn a_downloads_cover_outlives_the_cache_and_the_server() {
    let (cache, kept) = (dir("keep-cache"), dir("keep-kept"));
    let server = Server::new(200);
    let loader = Loader::new(Config { kept_dir: Some(kept.to_path_buf()), ..config(Some(cache.to_path_buf()), 1) }, CoverNet::over(server.clone()));
    loader.keep_only("p1", &[PHOTO.into()]);
    loader.keep_only("p1", &[PHOTO.into()]);
    assert_eq!(server.calls(), 1, "fetched once");

    // An empty cache (its limit reached, or the platform cleared it) and no server.
    let (empty, offline) = (dir("keep-empty"), Server::new(0));
    let loader = Loader::new(Config { kept_dir: Some(kept.to_path_buf()), ..config(Some(empty.to_path_buf()), 1) }, CoverNet::over(offline.clone()));
    let mut bytes = Vec::new();
    assert!(loader.kept(PHOTO, &mut bytes));
    assert_eq!(bytes, *server.body.lock());

    loader.keep_only("p1", &[]);
    assert!(!loader.kept(PHOTO, &mut bytes), "let go once no download has it");
}

#[test]
fn a_cached_palette_never_uses_another_versions_download() {
    let d = dir("palette-version");
    let kept = crate::kept::KeptCovers::new(d.path());
    let url = "https://img.example/album.jpg?v=5&w=1";
    let old = Key::of_address("img.example/album.jpg&w=1");
    let original = noise(8, 1, false);
    kept.put("p1", old, &original).unwrap();
    let loader = Loader::new(Config { kept_dir: Some(d.to_path_buf()), ..config(None, 1) }, CoverNet::over(Server::new(0)));
    let mut bytes = Vec::new();
    assert!(loader.kept(url, &mut bytes), "the offline picture can still be displayed");
    assert_eq!(bytes, original);
    assert!(!loader.read_for_cache(url, &mut bytes, true), "prewarming must skip a stand-in");
    assert!(!loader.read_for_cache(url, &mut bytes, false), "a page or widget must skip it too");

    let replacement = noise(8, 3, false);
    kept.put("p1", loader.key(url), &replacement).unwrap();
    for kept_only in [true, false] {
        assert!(loader.read_for_cache(url, &mut bytes, kept_only));
        assert_eq!(bytes, replacement);
    }
}

#[test]
fn an_old_download_cover_stands_in_until_each_version_is_kept() {
    let d = dir("keep-versions");
    let kept = crate::kept::KeptCovers::new(d.path());
    let urls = [4, 5].map(|v| format!("https://img.example/album.jpg?v={v}&w=1"));
    // The old key dropped v but kept w.
    let old = Key::of_address("img.example/album.jpg&w=1");
    let original = noise(8, 1, false);
    kept.put("p1", old, &original).unwrap();

    let net = CoverNet::over(Server::new(0));
    let loader = Loader::new(Config { kept_dir: Some(d.to_path_buf()), ..config(None, 1) }, net.clone());
    loader.keep_only("p1", &urls);
    let mut bytes = Vec::new();
    assert!(loader.kept(&urls[0], &mut bytes));
    assert_eq!(bytes, original);
    loader.read(&urls[1], &mut bytes).unwrap();
    assert_eq!(bytes, original);
    let shown = loader.load(&urls[0], 8, 8).unwrap();
    assert_eq!(*shown.pixels, *whole(&original, 8));
    assert!(!kept.contains("p1", loader.key(&urls[0])));

    // A view gets a stand-in and the failure to retry. Warming a client's own cache gets no picture.
    let (tx, rx) = mpsc::channel();
    let ask = || {
        let tx = tx.clone();
        loader.request_standing_in(&urls[0], &[], 8, 8, move |r, shown| tx.send((shown, r)).unwrap())
    };
    let next = || rx.recv_timeout(STUCK).expect("a cover callback");
    let _offline = ask();
    assert_eq!(next(), (Shown::StandIn, Ok(shown)));
    assert!(matches!(next(), (Shown::Own, Err(Error::Transport { kind: FailureKind::Connect, .. }))));
    let (send, receive) = mpsc::channel();
    let _warm = loader.request_kept(&urls[0], 8, 8, move |r| send.send(r).unwrap());
    assert_eq!(receive.recv_timeout(STUCK).unwrap(), Err(Error::NotKept));

    // One replacement alone cannot retire the shared file.
    let other = noise(8, 3, false);
    kept.put("p1", loader.key(&urls[1]), &other).unwrap();
    loader.keep_only("p1", &urls);
    assert!(kept.contains("p1", old));
    let online = Server::new(200);
    net.set_transport(online.clone());
    loader.keep_only("p1", &urls);
    assert_eq!(online.asked.lock().as_slice(), &urls[..1]);
    assert!(!kept.contains("p1", old));

    net.set_transport(Server::new(0));
    let _again = ask();
    let (shown, picture) = next();
    assert_eq!(shown, Shown::Own);
    assert_eq!(*picture.unwrap().pixels, *whole(&online.body.lock(), 8));
    assert_eq!(*loader.load(&urls[0], 8, 8).unwrap().pixels, *whole(&online.body.lock(), 8));
    assert!(loader.kept(&urls[0], &mut bytes));
    assert_eq!(bytes, *online.body.lock());
    assert!(loader.kept(&urls[1], &mut bytes));
    assert_eq!(bytes, other);
}

/// Painter that panics at width 13.
struct Fragile;

impl Paint for Fragile {
    type Picture = (usize, usize);

    fn paint(&self, _: &mut Decoder, bytes: &[u8], width: u32, height: u32) -> Result<(usize, usize), DecodeError> {
        assert!(width != 13, "a decoder bug");
        Ok(header(bytes)?.fill(width as usize, height as usize))
    }

    fn bytes(_: &(usize, usize)) -> usize {
        100
    }
}

#[test]
fn panic_fails_only_that_cover() {
    let d = dir("panic");
    let server = Server::new(200);
    let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(Some(d.to_path_buf()), 1) }, CoverNet::over(server.clone()), Fragile);
    for _ in 0..3 {
        assert!(matches!(loader.load(PHOTO, 13, 13), Err(Error::Panicked(why)) if why == "a decoder bug"));
        // The file is dropped from disk: it may be what broke the decoder.
        assert!(!loader.disk().unwrap().contains(Key::of(&CoverNet::default(), PHOTO)));
        assert_eq!(loader.load(PHOTO, 8, 8), Ok((8, 8)));
    }
    // A panicking callback does not kill the worker.
    let (tx, rx) = mpsc::channel();
    let t = loader.request(PHOTO, 9, 9, move |_| {
        tx.send(()).unwrap();
        panic!("a client bug")
    });
    rx.recv_timeout(STUCK).expect("the call back ran");
    drop(t);
    assert_eq!(loader.load(PHOTO, 10, 10), Ok((10, 10)));
    drop(loader);
}

/// Painter counting live worker threads (via a thread-local guard) and `rest` calls; a paint waits while
/// held: every one, or those at one width.
struct Threads {
    alive: Arc<Count>,
    rests: Arc<AtomicUsize>,
    held: Arc<(Mutex<Held>, Condvar)>,
}

/// Which paints wait: every one, or those at one width.
#[derive(Default)]
struct Held {
    all: bool,
    width: Option<u32>,
}

impl Threads {
    fn new(alive: Arc<Count>, rests: Arc<AtomicUsize>) -> Threads {
        Threads { alive, rests, held: Arc::default() }
    }

    fn hold(&self, on: bool) {
        self.held.0.lock().all = on;
        self.held.1.notify_all();
    }

    fn hold_width(&self, width: Option<u32>) {
        self.held.0.lock().width = width;
        self.held.1.notify_all();
    }
}

struct Alive(Arc<Count>);

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.add(-1);
    }
}

thread_local! {
    static ALIVE: std::cell::RefCell<Option<Alive>> = const { std::cell::RefCell::new(None) };
}

impl Paint for Threads {
    type Picture = ();

    fn paint(&self, _: &mut Decoder, _: &[u8], width: u32, _: u32) -> Result<(), DecodeError> {
        ALIVE.with_borrow_mut(|a| {
            if a.is_none() {
                self.alive.add(1);
                *a = Some(Alive(self.alive.clone()));
            }
        });
        let mut held = self.held.0.lock();
        while held.all || held.width == Some(width) {
            self.held.1.wait(&mut held);
        }
        Ok(())
    }

    fn bytes(_: &()) -> usize {
        0
    }

    fn rest(&self) {
        self.rests.fetch_add(1, Ordering::SeqCst);
    }
}

/// A count tests wait on.
#[derive(Default)]
struct Count(Mutex<usize>, Condvar);

impl Count {
    fn add(&self, n: isize) {
        let mut c = self.0.lock();
        *c = c.checked_add_signed(n).expect("a count stays positive");
        self.1.notify_all();
    }

    fn get(&self) -> usize {
        *self.0.lock()
    }

    /// Waits until `done` holds of the count.
    fn until(&self, done: impl Fn(usize) -> bool) {
        let mut c = self.0.lock();
        let deadline = Instant::now() + STUCK;
        while !done(*c) {
            assert!(!self.1.wait_until(&mut c, deadline).timed_out(), "the count stayed {}", *c);
        }
    }
}

fn until(count: &Count, n: usize) {
    count.until(|c| c == n);
}

/// Waits until `n` workers wait for work.
fn until_idle<P: Paint>(loader: &Loader<P>, n: usize) {
    let rig = &loader.inner.test;
    let deadline = Instant::now() + STUCK;
    loop {
        // A worker counts itself idle and reaches `Waiting` under `jobs`: a change to look at again.
        let seen = {
            let jobs = loader.inner.jobs.lock();
            if jobs.idle == n {
                return;
            }
            rig.points.lock().reached[Point::Waiting as usize]
        };
        let mut p = rig.points.lock();
        while p.reached[Point::Waiting as usize] == seen {
            assert!(!rig.passed.wait_until(&mut p, deadline).timed_out(), "{n} workers never waited");
        }
    }
}

/// Starts three workers by holding three covers' decoding at once.
fn three_at_once(loader: &Loader<Threads>, alive: &Count) {
    loader.paint().hold(true);
    let (tx, rx) = mpsc::channel();
    let tickets: Vec<_> = (0..3u32)
        .map(|i| {
            let tx = tx.clone();
            loader.request(&format!("http://s/{i}"), 8, 8, move |r| tx.send(r).unwrap())
        })
        .collect();
    alive.until(|n| n == 3);
    loader.paint().hold(false);
    for _ in 0..3 {
        rx.recv_timeout(STUCK).expect("an answer").unwrap();
    }
    drop(tickets);
}

/// A cover fetched before the worker that handed it over is back at the queue waits for that worker:
/// no second one is hired for it.
#[test]
fn a_worker_handing_over_a_cover_takes_the_next_one() {
    let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(None, 3) }, CoverNet::over(Server::new(200)), Threads::new(Arc::default(), Arc::default()));
    let rig = &loader.inner.test;
    let (handing, handed) = (mpsc::channel(), mpsc::channel::<()>());
    let (in_callback, release) = (handing.0, handed.1);
    let _first = loader.request("http://s/first", 8, 8, move |_| {
        in_callback.send(thread::current().id()).unwrap();
        release.recv().unwrap();
    });
    let first = handing.1.recv_timeout(STUCK).expect("the first cover");
    rig.hold(Point::Handed);
    let (tx, rx) = mpsc::channel();
    let _next = loader.request("http://s/next", 8, 8, move |_| tx.send(thread::current().id()).unwrap());
    handed.0.send(()).unwrap();
    // The next cover is fetched and queued while its worker is held on its way back.
    rig.until(Point::Fetched, 2);
    rig.until(Point::Handed, 2);
    assert_eq!(loader.inner.jobs.lock().workers, 1, "a second worker was hired");
    rig.open();
    assert_eq!(rx.recv_timeout(STUCK).expect("the next cover"), first);
}

#[test]
fn resting() {
    {
        let server = Server::new(200);
        let (alive, rests) = (Arc::new(Count::default()), Arc::new(AtomicUsize::new(0)));
        let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(None, 3) }, CoverNet::over(server.clone()), Threads::new(alive.clone(), rests.clone()));
        three_at_once(&loader, &alive);
        assert_eq!(alive.get(), 3);
        loader.rest();
        until(&alive, 0);
        assert_eq!(rests.load(Ordering::SeqCst), 1);
        loader.load("http://s/after", 8, 8).unwrap();
        assert_eq!(alive.get(), 1);
        // Shorter than `idle`: the thread stays.
        loader.load("http://s/again", 8, 8).unwrap();
        assert_eq!((alive.get(), rests.load(Ordering::SeqCst)), (1, 1));
    }

    // Idle loader rests.
    {
        let server = Server::new(200);
        let (alive, rests) = (Arc::new(Count::default()), Arc::new(AtomicUsize::new(0)));
        let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(None, 3) }, CoverNet::over(server.clone()), Threads::new(alive.clone(), rests.clone()));
        three_at_once(&loader, &alive);
        // Requests within `idle` of the workers resting keep the threads.
        until_resting(&loader);
        pass(&loader, IDLE - Duration::from_millis(1));
        for i in 0..5 {
            loader.load(&format!("http://s/soon-{i}"), 8, 8).unwrap();
        }
        assert_eq!((alive.get(), rests.load(Ordering::SeqCst)), (3, 0));
        until_resting(&loader);
        pass(&loader, IDLE);
        until(&alive, 0);
        assert_eq!(rests.load(Ordering::SeqCst), 1);
        loader.load("http://s/after", 8, 8).unwrap();
        assert_eq!(alive.get(), 1);
    }

    // Hidden loader rests and keeps no idle thread.
    {
        let server = Server::new(200);
        let (alive, rests) = (Arc::new(Count::default()), Arc::new(AtomicUsize::new(0)));
        let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(None, 3) }, CoverNet::over(server.clone()), Threads::new(alive.clone(), rests.clone()));
        three_at_once(&loader, &alive);
        loader.show(false);
        until(&alive, 0);
        assert_eq!(rests.load(Ordering::SeqCst), 1);
        // A request while hidden (a notification's cover): its worker exits right after.
        loader.load("http://s/notification", 8, 8).unwrap();
        until(&alive, 0);
        loader.show(true);
        loader.load("http://s/shown", 8, 8).unwrap();
        // Shown, the worker stays for the next: that one takes the same thread.
        loader.load("http://s/shown-again", 8, 8).unwrap();
        assert_eq!((alive.get(), rests.load(Ordering::SeqCst)), (1, 1));
    }
}

/// A cover fetched as the last worker of a hidden loader leaves is still decoded: the worker leaving
/// makes room for another.
#[test]
fn a_cover_fetched_as_its_last_worker_leaves_is_decoded() {
    let server = Server::new(200);
    server.hold();
    let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(None, 1) }, CoverNet::over(server.clone()), Threads::new(Arc::default(), Arc::default()));
    loader.show(false);
    let rig = &loader.inner.test;
    rig.hold(Point::Leaving);
    let (tx, rx) = mpsc::channel();
    let _ticket = loader.request(PHOTO, 8, 8, move |r| tx.send(r.is_ok()).unwrap());
    // Its worker handed it to a fetch thread, found nothing else to do and is ending.
    rig.until(Point::Leaving, 1);
    server.release();
    let got = rx.recv_timeout(STUCK);
    rig.open();
    assert_eq!(got, Ok(true), "the cover was never decoded");
}

/// The workers rest `idle` after the last cover, not after the first of them waited: one waiting without
/// the timer takes the cover, and the one on it, its time up, waits again.
#[test]
fn a_cover_asked_just_before_the_idle_time_keeps_the_workers() {
    let alive = Arc::new(Count::default());
    let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(None, 3) }, CoverNet::over(Server::new(200)), Threads::new(alive.clone(), Arc::default()));
    three_at_once(&loader, &alive);
    until_resting(&loader);
    let generation = loader.inner.jobs.lock().generation;
    pass(&loader, IDLE - Duration::from_millis(1));
    loader.load("http://s/soon", 8, 8).unwrap();
    until_resting(&loader);
    pass(&loader, Duration::from_millis(2));
    until_timers_seen(&loader);
    assert_eq!(loader.inner.jobs.lock().generation, generation, "rested 1 ms after a cover");
    assert_eq!(alive.get(), 3);
}

/// A worker waiting while one from before a rest still paints rests once that one has left.
#[test]
fn a_worker_left_alone_after_a_rest_rests() {
    let (alive, rests) = (Arc::new(Count::default()), Arc::new(AtomicUsize::new(0)));
    let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(None, 2) }, CoverNet::over(Server::new(200)), Threads::new(alive.clone(), rests.clone()));
    loader.paint().hold_width(Some(9));
    let _old = loader.request("http://s/old", 9, 9, |_| {});
    alive.until(|n| n == 1);
    loader.rest();
    // A worker of the new generation serves this one and waits without the timer, the old one still
    // painting.
    loader.load("http://s/new", 8, 8).unwrap();
    assert_eq!(alive.get(), 2);
    until_idle(&loader, 1);
    loader.paint().hold_width(None);
    until_resting(&loader);
    pass(&loader, IDLE);
    until(&alive, 0);
    assert_eq!(rests.load(Ordering::SeqCst), 2);
}

#[test]
fn a_kept_only_request_never_asks_the_server() {
    let d = dir("kept-only");
    let server = Server::new(200);
    let loader = Loader::new(config(Some(d.to_path_buf()), 2), CoverNet::over(server.clone()));
    let kept = |w| {
        let (tx, rx) = mpsc::channel();
        let _ticket = loader.request_kept(PHOTO, w, w, move |r| tx.send(r).unwrap());
        answers(&rx, 1).remove(0)
    };
    assert_eq!(kept(16), Err(Error::NotKept));
    assert_eq!(server.calls(), 0, "not fetched");
    loader.load(PHOTO, 8, 8).unwrap();
    assert_eq!(server.calls(), 1);
    loader.trim();
    assert_eq!(kept(16).unwrap().width, 16, "decoded from the disk");
    assert_eq!(server.calls(), 1);
}

/// A page's head asks for the larger rendition of a cover its tile drew: the tile's picture stands in,
/// read from the disk, or at once from memory at whatever size it is there, until the cover's own comes.
#[test]
fn a_kept_rendition_stands_in_until_the_cover_comes() {
    const HEAD: &str = "http://s/rest/getCoverArt.view?u=a&t=b&s=c&id=al-1&size=800";
    let d = dir("stand-in");
    let server = Server::new(200);
    let loader = Loader::new(config(Some(d.to_path_buf()), 2), CoverNet::over(server.clone()));
    let (tx, rx) = mpsc::channel();
    let ask = |px: u32| {
        let tx = tx.clone();
        loader.request_standing_in(HEAD, &[PHOTO.to_string()], px, px, move |r, shown| tx.send((shown, r.map(|i| i.width))).unwrap())
    };
    let next = || rx.recv_timeout(STUCK).expect("an answer");
    loader.load(PHOTO, 16, 16).unwrap();
    loader.trim();
    server.hold();
    let head = ask(40);
    assert_eq!(next(), (Shown::StandIn, Ok(40)), "the tile's file, from the disk");
    server.release();
    assert_eq!(next(), (Shown::Own, Ok(40)));
    drop(head);
    let _again = ask(40);
    assert_eq!(rx.try_recv(), Ok((Shown::Own, Ok(40))), "its own in memory: nothing stands in");
    let _larger = ask(50);
    assert_eq!(rx.try_recv(), Ok((Shown::StandIn, Ok(40))), "at once, from memory, at another size");
    assert_eq!(next(), (Shown::Own, Ok(50)));
    drop(tx);
    assert_eq!(rx.recv_timeout(STUCK), Err(mpsc::RecvTimeoutError::Disconnected), "nothing after its own");
}

/// A square stand-in can serve a row again, but never as the exact picture for a larger view.
#[test]
fn a_disk_stand_in_is_cached_at_its_own_size() {
    let d = dir("square-stand-in");
    let server = Server::new(200);
    let loader = Loader::new(config(Some(d.to_path_buf()), 2), CoverNet::over(server.clone()));
    let row = noise(32, 7, false);
    loader.disk().unwrap().put(loader.key(PHOTO), &row).unwrap();
    server.hold();
    let (tx, rx) = mpsc::channel();
    let _ticket = loader.request_standing_in("http://s/head", &[PHOTO.to_string()], 50, 50, move |r, shown| tx.send((shown, r)).unwrap());
    let first = rx.recv_timeout(STUCK);
    server.release();
    let (shown, picture) = first.unwrap();
    let picture = picture.unwrap();
    assert_eq!(shown, Shown::StandIn);
    assert_eq!((picture.width, picture.height), (32, 32));
    assert!(Arc::ptr_eq(&picture, &loader.load(PHOTO, 32, 32).unwrap()));
    assert_eq!(*loader.load(PHOTO, 50, 50).unwrap().pixels, *whole(&row, 50));
    let (shown, own) = rx.recv_timeout(STUCK).unwrap();
    assert_eq!(shown, Shown::Own);
    assert_eq!(*own.unwrap().pixels, *whole(&server.body.lock(), 50));
    assert_eq!(*server.asked.lock(), ["http://s/head"]);
}

/// A cover kept on the disk is not held up by covers the server is still answering: a slow server (one
/// that makes each size on demand) never keeps the workers from what this device already has.
#[test]
fn a_kept_cover_does_not_wait_behind_fetches() {
    let d = dir("kept-first");
    let server = Server::new(200);
    let loader = Loader::new(Config { fetches: 8, ..config(Some(d.to_path_buf()), 2) }, CoverNet::over(server.clone()));
    loader.load(PHOTO, 8, 8).unwrap();
    server.hold();
    let asked: Vec<_> = (0..4).map(|i| loader.request(&format!("http://s/rest/getCoverArt.view?id=al-held-{i}&size=320"), 8, 8, |_| {})).collect();
    // The four are asked at once, not two at a time: the server holds every one.
    server.wait_calls(5);
    let (tx, rx) = mpsc::channel();
    let _kept = loader.request(PHOTO, 16, 16, move |r| tx.send(r.map(|i| i.width)).unwrap());
    // Answered while the server still holds the others.
    let got = rx.recv_timeout(STUCK);
    server.release();
    assert_eq!(got, Ok(Ok(16)));
    drop(asked);
}

/// A worker that can't start a second one for the cover queued behind the one it took serves both.
#[test]
fn a_worker_refused_help_serves_the_covers_itself() {
    let d = dir("refused-help");
    let loader = Loader::with_paint(Config { memory_bytes: 0, ..config(Some(d.to_path_buf()), 2) }, CoverNet::over(Server::new(200)), Threads::new(Arc::default(), Arc::default()));
    let rig = &loader.inner.test;
    // Kept on disk: no fetch thread hands them back, so the worker's call for help is the one start.
    loader.load("http://s/a", 8, 8).unwrap();
    loader.load("http://s/b", 8, 8).unwrap();
    let (in_callback, release) = (mpsc::channel(), mpsc::channel::<()>());
    let (entered, go) = (in_callback.0, release.1);
    let _first = loader.request("http://s/first", 8, 8, move |_| {
        entered.send(()).unwrap();
        go.recv().unwrap();
    });
    in_callback.1.recv_timeout(STUCK).expect("the first cover");
    // Queued while the one worker hands out its cover: it takes one and asks for help with the other.
    let (tx, rx) = mpsc::channel();
    let ask = |url: &str| {
        let tx = tx.clone();
        loader.request(url, 8, 8, move |r| tx.send(r.is_ok()).unwrap())
    };
    let _waiting = [ask("http://s/a"), ask("http://s/b")];
    rig.refuse(Some(WORKER));
    release.0.send(()).unwrap();
    assert_eq!([rx.recv_timeout(STUCK), rx.recv_timeout(STUCK)], [Ok(true), Ok(true)], "both covers answered");
    assert_eq!(rig.refuse(None), 1, "help was asked for");
}

/// A cover no thread can take is answered at once, and the loader works once threads start again: no
/// count is left behind for a thread that never ran.
#[test]
fn a_refused_thread_fails_its_cover_and_counts_nothing() {
    // Where the start is refused: the worker for a request, the fetch thread a worker hands it to, or the
    // worker a fetch thread hands the fetched file to.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Refused {
        Worker,
        Fetch,
        Decode,
    }
    for refused in [Refused::Worker, Refused::Fetch, Refused::Decode] {
        let server = Server::new(200);
        let loader = Loader::with_paint(Config { memory_bytes: 0, fetches: 1, ..config(None, 1) }, CoverNet::over(server.clone()), Threads::new(Arc::default(), Arc::default()));
        let rig = &loader.inner.test;
        let (tx, rx) = mpsc::channel();
        let ask = |url: &str| {
            let tx = tx.clone();
            loader.request(url, 8, 8, move |r| tx.send(r.map(drop)).unwrap())
        };
        match refused {
            Refused::Worker => {
                rig.refuse(Some(WORKER));
            }
            Refused::Fetch => {
                rig.refuse(Some(FETCH));
            }
            // Hidden, the worker leaves once it handed the cover over; the fetch thread then needs a new one.
            Refused::Decode => {
                loader.show(false);
                server.hold();
            }
        }
        let _first = ask("http://s/first");
        if refused == Refused::Decode {
            rig.until(Point::Leaving, 1);
            rig.refuse(Some(WORKER));
            server.release();
        }
        assert_eq!(rx.recv_timeout(STUCK), Ok(Err(Error::NoThread)), "{refused:?}: the cover answered");
        assert!(rig.refuse(None) > 0, "{refused:?}: a start was refused");
        loader.show(true);
        let _second = ask("http://s/second");
        assert_eq!(rx.recv_timeout(STUCK), Ok(Ok(())), "{refused:?}: the next cover fetched and painted");
    }
}

/// A cover dropped while it waits for a fetch thread and asked again is answered: the fetch thread does
/// not take the new request for the one that left.
#[test]
fn a_cover_dropped_while_it_waits_for_a_fetch_and_asked_again_comes() {
    let server = Server::new(200);
    server.hold();
    let loader = Loader::new(Config { fetches: 1, ..config(None, 2) }, CoverNet::over(server.clone()));
    let rig = &loader.inner.test;
    // The single fetch thread is held on `busy`; `later` waits behind `again` for it.
    let _busy = loader.request("http://s/busy", 8, 8, |_| {});
    server.wait_calls(1);
    let _later = loader.request("http://s/later", 8, 8, |_| {});
    rig.until(Point::Handed, 2);
    rig.hold(Point::Handed);
    let gone = loader.request(PHOTO, 8, 8, |_| {});
    rig.until(Point::Handed, 3);
    drop(gone);
    // Queued for the worker, which is held on its way back from handing over the one that left.
    let (tx, rx) = mpsc::channel();
    let _again = loader.request(PHOTO, 8, 8, move |r| tx.send(r).unwrap());
    server.release();
    // The fetch thread has gone past the cover that left once it asks for `later`.
    server.wait_calls(2);
    rig.open();
    assert_eq!(answers(&rx, 1).remove(0).map(|i| i.width), Ok(8));
}

/// A fetch thread takes no more covers while as many fetched ones wait for a worker as there are workers:
/// the files waiting to be decoded stay bounded however fast the server answers.
#[test]
fn fetched_covers_waiting_for_a_worker_are_bounded() {
    let server = Server::new(200);
    server.hold();
    let loader = Loader::with_paint(Config { memory_bytes: 0, fetches: 1, ..config(None, 2) }, CoverNet::over(server.clone()), Threads::new(Arc::default(), Arc::default()));
    let rig = &loader.inner.test;
    let (tx, rx) = mpsc::channel();
    let url = |i: usize| format!("http://s/{i}");
    let mut tickets: Vec<_> = (0..5)
        .map(|i| {
            let tx = tx.clone();
            Some(loader.request(&url(i), 8, 8, move |r| tx.send(r).unwrap()))
        })
        .collect();
    rig.until(Point::Handed, 5);
    loader.paint().hold(true);
    server.release();
    // Both workers paint a cover each, two more wait for them, and the fetch thread waits with the fifth.
    let deadline = Instant::now() + STUCK;
    loop {
        // A fetch thread reaches `Full` under `jobs`: a change to look at again.
        let seen = {
            let jobs = loader.inner.jobs.lock();
            let waiting = jobs.flights.values().filter(|f| matches!(f.state, FlightState::Fetched { .. })).count();
            if (waiting, jobs.to_fetch.len(), server.calls()) == (2, 1, 4) {
                break;
            }
            rig.points.lock().reached[Point::Full as usize]
        };
        let mut p = rig.points.lock();
        while p.reached[Point::Full as usize] == seen {
            assert!(!rig.passed.wait_until(&mut p, deadline).timed_out(), "fetched {} covers while the workers painted", server.calls());
        }
    }
    // A view leaving a fetched cover makes room: the fetch thread takes the fifth.
    let waiting = loader.inner.jobs.lock().flights.iter().find(|(_, f)| matches!(f.state, FlightState::Fetched { .. })).map(|(job, _)| job.key()).expect("a fetched cover");
    let left = (0..5).find(|&i| loader.key(&url(i)) == waiting).expect("its view");
    tickets[left] = None;
    server.wait_calls(5);
    loader.paint().hold(false);
    for _ in 0..4 {
        rx.recv_timeout(STUCK).expect("an answer").expect("the cover");
    }
    drop(tickets);
}

/// A view leaving a fetched cover that no worker can start for (it is failed) counts nothing: the fetch
/// threads go on fetching once threads start again.
#[test]
fn a_fetched_cover_no_worker_takes_counts_nothing_when_its_view_leaves() {
    let server = Server::new(200);
    let loader = Loader::with_paint(Config { memory_bytes: 0, fetches: 1, ..config(None, 1) }, CoverNet::over(server.clone()), Threads::new(Arc::default(), Arc::default()));
    let rig = &loader.inner.test;
    // Hidden, the worker leaves once it handed the cover over; the fetch thread then needs a new one.
    loader.show(false);
    server.hold();
    let first = loader.request("http://s/first", 8, 8, |_| {});
    rig.until(Point::Leaving, 1);
    rig.refuse(Some(WORKER));
    rig.hold(Point::Fetched);
    server.release();
    rig.until(Point::Fetched, 1);
    drop(first);
    rig.open();
    assert!(rig.refuse(None) > 0, "no worker started");
    loader.show(true);
    let (tx, rx) = mpsc::channel();
    let _second = loader.request("http://s/second", 8, 8, move |r| tx.send(r.map(drop)).unwrap());
    assert_eq!(rx.recv_timeout(STUCK), Ok(Ok(())), "the next cover fetched and painted");
    assert_eq!(loader.inner.jobs.lock().fetched, 0);
}

/// A cover of this device's own files is kept where it is: a thread that must not wait on the network
/// reads it there (a cast's cover), and nothing is fetched for it.
#[test]
fn a_local_cover_is_kept_where_it_is() {
    let d = dir("local");
    let server = Server::new(200);
    let loader = Loader::new(config(Some(d.to_path_buf()), 1), CoverNet::over(server.clone()));
    let photo = format!("{}/testdata/photo.jpg", std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let address = nori_core::local::cover_address(&photo);
    let mut bytes = Vec::new();
    assert!(loader.kept(&address, &mut bytes));
    assert_eq!(bytes, std::fs::read(&photo).unwrap());
    loader.warm(&address);
    assert!(loader.inner.jobs.lock().flights.is_empty(), "warmed through the network");
}

/// A square PNG of noise, opaque or with noise for its alpha too.
fn noise(side: u32, seed: u32, alpha: bool) -> Vec<u8> {
    let mut x = seed | 1;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as u8
    };
    let pixels: Vec<u8> = (0..side * side).flat_map(|_| [next(), next(), next(), if alpha { next() } else { 255 }]).collect();
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, side, side);
    e.set_color(png::ColorType::Rgba);
    e.set_compression(png::Compression::NoCompression);
    e.write_header().unwrap().write_image_data(&pixels).unwrap();
    out
}

/// A local picture's tile, drawn by a loader started anew over `cache` that has finished keeping its copy.
fn drawn_anew(cache: &std::path::Path, address: &str, side: u32) -> (Result<Arc<Image>, Error>, usize) {
    let loader = Loader::new(config(Some(cache.to_path_buf()), 1), CoverNet::new());
    let drawn = loader.load(address, side, side);
    until_resting(&loader);
    let copies = loader.inner.copies().map_or(0, |c| std::fs::read_dir(c.path(Key([0; 16])).parent().unwrap()).unwrap().count());
    (drawn, copies)
}

fn whole(file: &[u8], side: u32) -> Vec<u8> {
    Decoder::new().decode(file, side as usize, side as usize, Alpha::Straight).unwrap()
}

/// The copy of a large local picture's tile has the original's pixels, stands in for it on the next start,
/// and never for another file: one rewritten with the same length and time, replaced, or gone.
#[test]
fn a_large_local_covers_tiles_are_kept_as_copies() {
    let d = dir("copies");
    let (cache, path) = (d.join("cache"), d.join("cover.png"));
    let address = nori_core::local::cover_address(path.to_str().unwrap());
    for alpha in [false, true] {
        let _ = std::fs::remove_dir_all(&cache);
        let file = noise(1024, 7, alpha);
        std::fs::write(&path, &file).unwrap();
        for side in [48, 100] {
            assert_eq!(*drawn_anew(&cache, &address, side).0.unwrap().pixels, *whole(&file, side));
            assert_eq!(*drawn_anew(&cache, &address, side).0.unwrap().pixels, *whole(&file, side), "from its copy");
        }
        assert_eq!(drawn_anew(&cache, &address, 48).1, 2, "one a size");
    }
    // The second view reads the copy: marked, it is what shows.
    let copy = {
        let loader = Loader::new(config(Some(cache.clone()), 1), CoverNet::new());
        loader.inner.copy_key(&address, &Sized { key: loader.key(&address), width: 48, height: 48 }).unwrap()
    };
    let copy = cache.join("local").join(copy.name());
    let marked = noise(48, 99, false);
    std::fs::write(&copy, &marked).unwrap();
    assert_eq!(*drawn_anew(&cache, &address, 48).0.unwrap().pixels, *whole(&marked, 48));
    // Damaged ones, whole or in part, give way to the original and are written again.
    let file = std::fs::read(&path).unwrap();
    let good = marked.len();
    for damaged in [Vec::new(), vec![0; good], marked[..good / 2].to_vec(), { let mut m = marked.clone(); m[good / 2] ^= 1; m }] {
        std::fs::write(&copy, damaged).unwrap();
        assert_eq!(*drawn_anew(&cache, &address, 48).0.unwrap().pixels, *whole(&file, 48));
        assert_eq!(*whole(&std::fs::read(&copy).unwrap(), 48), *whole(&file, 48));
    }
    // Rewritten with the same length and time.
    #[cfg(unix)]
    {
        let then = std::fs::metadata(&path).unwrap().modified().unwrap();
        let other = noise(1024, 8, true);
        assert_eq!(other.len(), file.len());
        std::fs::write(&path, &other).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(then).unwrap();
        assert_eq!(*drawn_anew(&cache, &address, 48).0.unwrap().pixels, *whole(&other, 48));
    }
    // Replaced by a small one, then gone: no copy stands for it.
    std::fs::write(&path, noise(64, 9, false)).unwrap();
    assert_eq!(*drawn_anew(&cache, &address, 48).0.unwrap().pixels, *whole(&noise(64, 9, false), 48));
    std::fs::remove_file(&path).unwrap();
    assert!(matches!(drawn_anew(&cache, &address, 48).0, Err(Error::Transport { .. })));
}

/// Small pictures and large tiles leave no copy, a cache that can't be written loses only the copy, and
/// clearing the covers takes the copies too.
#[test]
fn local_copies_are_few_and_go_with_the_covers() {
    let d = dir("copies-few");
    let at = |name: &str, side| {
        std::fs::write(d.join(name), noise(side, 3, false)).unwrap();
        nori_core::local::cover_address(d.join(name).to_str().unwrap())
    };
    let (small, large) = (at("small.png", 900), at("large.png", 1500));
    let cache = d.join("cache");
    assert_eq!(drawn_anew(&cache, &small, 48).1, 0);
    assert_eq!(drawn_anew(&cache, &large, 513).1, 0);
    assert_eq!(drawn_anew(&cache, &large, 48).1, 1);
    let loader = Loader::new(config(Some(cache.clone()), 1), CoverNet::new());
    loader.disk().unwrap().put(Key([1; 16]), &[1; 100]).unwrap();
    let copies = loader.inner.copies().unwrap().bytes();
    assert!(copies > 0);
    assert_eq!(loader.disk_bytes(), copies + 100);
    loader.clear_disk();
    assert_eq!((loader.disk_bytes(), drawn_anew(&cache, &small, 48).1), (0, 0));
    // Where the copies' folder can't be.
    let blocked = d.join("blocked");
    std::fs::create_dir(&blocked).unwrap();
    std::fs::write(blocked.join("local"), b"").unwrap();
    assert!(drawn_anew(&blocked, &large, 48).0.is_ok());
    // Where a copy can't be written.
    let loader = Loader::new(config(Some(cache.clone()), 1), CoverNet::new());
    assert!(loader.inner.copies().is_some());
    std::fs::remove_dir_all(cache.join("local")).unwrap();
    assert!(loader.load(&large, 48, 48).is_ok() && loader.load(&small, 48, 48).is_ok());
}
