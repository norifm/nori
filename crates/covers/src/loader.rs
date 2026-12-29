//! Cover requests by URL and size, served from memory, disk or network on a few worker threads.
//!
//! - Concurrent requests for the same cover and size share one fetch and decode (a "flight").
//! - A flight whose tickets are all dropped is skipped before it starts, or before decoding (the bytes
//!   are still kept on disk).
//! - Newest request first (LIFO), so the covers on screen after a fling come before the ones scrolled
//!   past.
//! - Workers start on demand up to the limit and sleep on a condvar; the disk cache is opened by the
//!   first worker, so the requesting (UI) thread never touches the disk.
//! - Workers only read what is kept and decode. A cover to fetch goes to a fetch thread of its own (up
//!   to [`Config::fetches`] at once), then back to a worker: a server that makes each size on demand
//!   never keeps a kept cover waiting.
//! - Covers of a server that has the account locked for a moment are set aside until one thread finds it
//!   unlocked, and take no fetch thread from other servers' meanwhile.
//! - A tile drawn from a large picture of this device's own (a folder's, a song's) is kept as a small
//!   lossless copy ([`COPY_FROM_PIXELS`]), so the original is read and decoded once per drawn size.
//! - Workers exit and free their buffers when the loader rests: after [`Config::idle`] with no work,
//!   when hidden ([`Loader::show`]) or on low memory ([`Loader::trim`]). While hidden no worker waits.
//!
//! [`Paint`] decides the output: RGBA rows ([`Rgba`]) or a platform picture (Android Bitmaps).

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use nori_core::covers::is_provider_cover;
use nori_core::covers::CoverNet;
use nori_core::transport::{FailureKind, Transport, TransportError, TransportResponse};
use parking_lot::{Condvar, Mutex, MutexGuard};

/// What idle workers wait on; in tests, the rig's ([`tests::WorkSignal`]).
#[cfg(not(test))]
use parking_lot::Condvar as WorkSignal;
#[cfg(test)]
use tests::WorkSignal;

use crate::decode::{self, header, Decoder};
use crate::disk::{DiskCache, Key};
use crate::kept::KeptCovers;
use crate::lru::Lru;
use crate::memory::{Image, MemoryCache, Sized};
use crate::scale::Alpha;

pub struct Config {
    /// Disk cache directory; None disables the disk cache.
    pub dir: Option<PathBuf>,
    /// Most bytes of fetched covers on disk; copies of local ones take up to a quarter more.
    pub disk_bytes: u64,
    /// Where the covers of downloads are kept ([`Loader::keep`]); None keeps none.
    pub kept_dir: Option<PathBuf>,
    /// Memory cache limit in bytes; 0 for a client with its own cache (Android keeps its Bitmaps).
    pub memory_bytes: usize,
    /// Maximum worker threads.
    pub workers: usize,
    /// Most covers fetched at once, each on a thread of its own.
    pub fetches: usize,
    /// Alpha encoding for [`Rgba`].
    pub alpha: Alpha,
    /// Fetch timeout; 0 uses the transport's default.
    pub timeout_ms: u32,
    /// Idle time after which a visible loader rests ([`Loader::rest`]).
    pub idle: Duration,
}

impl Config {
    /// Defaults: the core's disk limit (`cover_rules`), 64 MB in memory, 2 to 4 workers (decoding is
    /// CPU-bound; more threads do not help).
    pub fn new(dir: impl Into<PathBuf>) -> Config {
        Config {
            dir: Some(dir.into()),
            disk_bytes: nori_core::covers::cover_rules().disk_bytes,
            kept_dir: None,
            memory_bytes: 64 << 20,
            workers: thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4)),
            fetches: FETCHES,
            alpha: Alpha::Straight,
            timeout_ms: 0,
            idle: IDLE,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The request failed.
    Transport { kind: FailureKind, detail: Option<String> },
    /// Non-2xx status or empty body.
    Status(u16),
    Decode(decode::Error),
    /// The loader was dropped.
    Closed,
    /// Processing this cover panicked; the loader continues with the next.
    Panicked(String),
    /// Asked from what is kept only ([`Loader::request_kept`]), and the file is not.
    NotKept,
    /// The system refused a thread for this cover and none was running to take it; asking again may work.
    NoThread,
}

impl Error {
    /// How long the cover is not asked for again; None for a failure that says nothing of it. Not there, or
    /// too large, is the cover's own. A server too busy or down behind its proxy, and a page in the picture's
    /// place (a captive portal's), pass: those are kept only from being asked for with every frame.
    fn rests(&self) -> Option<Duration> {
        match self {
            Error::Status(404 | 410) | Error::Decode(decode::Error::TooLarge) => Some(FAILURE_REST),
            Error::Status(_) | Error::Decode(decode::Error::Unknown) => Some(PASSING_REST),
            _ => None,
        }
    }

    /// Nothing answers where the server is: every other cover fails alike.
    fn unreached(&self) -> bool {
        use FailureKind::{Connect, Metered, NoRoute, ProxyNoRoute, ProxyUnreachable, UnknownHost};
        matches!(self, Error::Transport { kind: Metered | UnknownHost | Connect | NoRoute | ProxyUnreachable | ProxyNoRoute, .. })
    }

    /// The server did not get to this one: it may be down, or slow with this cover alone.
    fn unserved(&self) -> bool {
        match self {
            Error::Transport { kind, .. } => *kind != FailureKind::Other,
            Error::Status(status) => *status >= 500 || matches!(status, 408 | 429),
            _ => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Transport { detail, .. } => f.write_str(detail.as_deref().unwrap_or("network error")),
            Error::Status(s) => write!(f, "HTTP {s}"),
            Error::Decode(e) => e.fmt(f),
            Error::Closed => f.write_str("closed"),
            Error::Panicked(why) => write!(f, "panicked: {why}"),
            Error::NotKept => f.write_str("not kept"),
            Error::NoThread => f.write_str("no thread"),
        }
    }
}

impl std::error::Error for Error {}

impl From<TransportError> for Error {
    fn from(e: TransportError) -> Error {
        let TransportError::Failed { kind, detail } = e;
        Error::Transport { kind, detail }
    }
}

/// Turns a cover file into the client's picture type, on a worker thread.
pub trait Paint: Send + Sync + 'static {
    /// Decoded cover, cloned to every waiter (should be cheap: an `Arc` or a handle).
    type Picture: Clone + Send + 'static;

    /// Decodes `bytes` for a `width` x `height` view (0 x 0: own size, capped at `decode::WHOLE_SIDE`).
    fn paint(&self, decoder: &mut Decoder, bytes: &[u8], width: u32, height: u32) -> Result<Self::Picture, decode::Error>;

    /// Size in bytes, for the memory cache.
    fn bytes(picture: &Self::Picture) -> usize;

    /// Limit square stand-ins to the file's size. Painters that already do so need no extra header read.
    const LIMIT_STAND_INS: bool = false;

    /// Whether [`Paint::paint_tile`] gives tiles.
    const COPIES: bool = false;

    /// [`Paint::paint`], with the tile a copy of the picture keeps; None where it can't be drawn again as it is.
    fn paint_tile(&self, decoder: &mut Decoder, bytes: &[u8], width: u32, height: u32) -> Result<(Self::Picture, Option<Tile>), decode::Error> {
        Ok((self.paint(decoder, bytes, width, height)?, None))
    }

    /// Draws `copy`, the file of a [`Tile`] painted for a `width` x `height` view: the same picture again.
    fn paint_copy(&self, decoder: &mut Decoder, copy: &[u8], width: u32, height: u32) -> Result<Self::Picture, decode::Error> {
        self.paint(decoder, copy, width, height)
    }

    /// Frees per-cover scratch when the loader rests. Called outside the loader lock, possibly while
    /// other covers are painted.
    fn rest(&self) {}
}

/// A picture's pixels as they were drawn, for a copy to keep.
pub struct Tile {
    /// Premultiplied or not is the painter's to know.
    pub image: Arc<Image>,
    /// Kept without alpha, which is 255 throughout.
    pub opaque: bool,
}

impl Tile {
    /// The tile as a PNG that holds exactly its pixels.
    pub fn file(&self) -> Option<Vec<u8>> {
        let Image { width, height, pixels } = &*self.image;
        let rgb: Option<Vec<u8>> = self.opaque.then(|| pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect());
        let mut out = Vec::new();
        let mut png = png::Encoder::new(&mut out, *width, *height);
        png.set_color(if self.opaque { png::ColorType::Rgb } else { png::ColorType::Rgba });
        png.set_compression(png::Compression::Fast);
        png.write_header().ok()?.write_image_data(rgb.as_deref().unwrap_or(pixels)).ok()?;
        Some(out)
    }

    /// Whether the tile in `file` was opaque: the PNG's color type, in its header, is RGB.
    pub fn opaque_in(file: &[u8]) -> bool {
        file.get(25) == Some(&(png::ColorType::Rgb as u8))
    }
}

/// Paints tight RGBA rows at exactly the requested size.
pub struct Rgba(pub Alpha);

impl Paint for Rgba {
    type Picture = Arc<Image>;

    fn paint(&self, decoder: &mut Decoder, bytes: &[u8], width: u32, height: u32) -> Result<Arc<Image>, decode::Error> {
        let (w, h) = if width == 0 || height == 0 {
            header(bytes)?.fill(0, 0)
        } else {
            (width as usize, height as usize)
        };
        let pixels = decoder.decode(bytes, w, h, self.0)?;
        Ok(Arc::new(Image { width: w as u32, height: h as u32, pixels: pixels.into_boxed_slice() }))
    }

    fn bytes(picture: &Arc<Image>) -> usize {
        picture.pixels.len()
    }

    const LIMIT_STAND_INS: bool = true;
    const COPIES: bool = true;

    /// Straight alpha only: a premultiplied picture would be premultiplied again.
    fn paint_tile(&self, decoder: &mut Decoder, bytes: &[u8], width: u32, height: u32) -> Result<(Arc<Image>, Option<Tile>), decode::Error> {
        let image = self.paint(decoder, bytes, width, height)?;
        let opaque = image.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
        let tile = (self.0 == Alpha::Straight).then(|| Tile { image: image.clone(), opaque });
        Ok((image, tile))
    }
}

/// The answer for this exact cover and, on a network failure, an older download to stand in.
type Done<P> = Box<dyn FnOnce(Result<P, Error>, Option<P>) + Send>;

/// What a flight makes. Only requests of the same kind share a flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Job {
    Picture(Sized),
    /// Like `Picture`, from what is kept only (never fetched).
    Kept(Sized),
    /// Like `Kept`, but may be smaller than requested.
    StandIn(Sized),
    /// Only the file on disk ([`Loader::warm`]).
    Disk(Key),
}

impl Job {
    fn key(&self) -> Key {
        match self {
            Job::Picture(s) | Job::Kept(s) | Job::StandIn(s) => s.key,
            Job::Disk(k) => *k,
        }
    }

    /// Keep a square stand-in at its own size when it would be enlarged. Leave other crops alone.
    fn smaller_stand_in(self, bytes: &[u8]) -> Option<Sized> {
        let Job::StandIn(size) = self else { return None };
        let h = header(bytes).ok()?;
        (h.width == h.height && h.width < size.width as usize).then_some(Sized { key: size.key, width: h.width as u32, height: h.height as u32 })
    }
}

/// Default [`Config::fetches`]: a screen of covers asked of a server that makes each one on demand.
const FETCHES: usize = 8;

/// Default [`Config::idle`]: well above the gaps between covers while scrolling.
const IDLE: Duration = Duration::from_secs(20);

/// How long a cover the server answered without a picture is answered from memory.
const FAILURE_REST: Duration = Duration::from_secs(600);
/// The rest after one that may pass by itself ([`Error::rests`]).
const PASSING_REST: Duration = Duration::from_secs(10);

/// Room for the provider covers of a few screens of lists.
const PROVIDER_FILES_BYTES: u64 = 4 << 20;

/// One in-progress cover at one size and its waiters.
struct Flight<P> {
    state: FlightState,
    waiters: Vec<(u64, Done<P>)>,
}

impl<P> Flight<P> {
    fn queued(url: &str, waiters: Vec<(u64, Done<P>)>) -> Flight<P> {
        Flight { state: FlightState::Queued { url: url.to_owned() }, waiters }
    }
}

enum FlightState {
    /// For a worker to read what is kept.
    Queued { url: String },
    /// A worker took it.
    Running,
    /// Not kept: for a fetch thread, also while set aside ([`Jobs::locked`]).
    ToFetch { url: String },
    /// A fetch thread took it.
    Fetching,
    /// Waiting for a worker to decode (counted in [`Jobs::fetched`]). With `failed`, the bytes are an
    /// older download and the error explains why this version could not be fetched.
    Fetched { bytes: Vec<u8>, failed: Option<Error> },
}

/// What a worker does with a flight it took.
enum Work {
    /// Reads the kept file at `url`, or hands the flight to a fetch thread.
    Look(String),
    Decode { bytes: Vec<u8>, failed: Option<Error> },
}

/// Whether workers wait for more covers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pool {
    Shown,
    /// Set by [`Loader::show`]: workers exit as soon as they run out of work.
    Hidden,
    /// The loader is gone: workers exit after their current cover.
    Closed,
}

struct Jobs<P> {
    flights: HashMap<Job, Flight<P>>,
    /// Flights waiting for a worker, newest last: each once, while it waits.
    queue: Vec<Job>,
    /// Running worker threads, how many of them are waiting, and how many are on their way back to the
    /// queue: handing a cover to its callbacks, or done with one they gave to a fetch thread. A cover
    /// queued meanwhile is theirs to take.
    workers: usize,
    idle: usize,
    returning: usize,
    /// Covers taken off the queue: the idle timer rests the loader only if none was taken while it ran.
    taken: u64,
    /// Bumped on each rest; workers from an older generation exit when out of work.
    generation: u64,
    /// Workers of the current generation (counted against the limit).
    current: usize,
    pool: Pool,
    next_id: u64,
    /// Flights to fetch, newest last, and the fetch threads running.
    to_fetch: Vec<Job>,
    fetchers: usize,
    /// Flights set aside, newest last, while their server has the account locked, and whether a thread waits
    /// for its end.
    locked: Vec<Job>,
    unlocking: bool,
    /// Fetched files waiting for a worker; a fetch thread takes no other cover while there are as many as
    /// workers.
    fetched: usize,
}

impl<P> Default for Jobs<P> {
    fn default() -> Jobs<P> {
        Jobs { flights: HashMap::new(), queue: Vec::new(), workers: 0, idle: 0, returning: 0, taken: 0, generation: 0, current: 0, pool: Pool::Shown, next_id: 0, to_fetch: Vec::new(), fetchers: 0, locked: Vec::new(), unlocking: false, fetched: 0 }
    }
}

impl<P> Jobs<P> {
    /// Starts a new generation so running workers exit when idle; returns whether any are running.
    fn retire(&mut self) -> bool {
        self.generation += 1;
        self.current = 0;
        self.workers > 0
    }
}

/// Pixels a local picture has at least for the tiles drawn from it to be kept as copies: a smaller one is
/// decoded about as fast as its copy.
const COPY_FROM_PIXELS: usize = 1_000_000;
/// And how many times the pixels drawn.
const COPY_FROM_TIMES: usize = 8;
/// Longest side of a tile kept as a copy: one larger is a page's single picture, and a big file.
const COPY_SIDE: u32 = 512;
/// The copies' folder, in the cache's. Their limit is their own (this part of [`Config::disk_bytes`]), so a
/// large local library never pushes out covers that would have to be fetched again.
const COPIES_DIR: &str = "local";
const COPIES_SHARE: u64 = 4;

/// Covers unserved in a row before the server is taken to be away ([`Loader::keep_only`]).
const UNSERVED_MOST: usize = 8;

struct Inner<P: Paint> {
    net: Arc<CoverNet>,
    dir: Option<PathBuf>,
    disk_bytes: u64,
    /// Opened lazily, off the requesting thread.
    disk: OnceLock<Option<DiskCache>>,
    /// The copies of tiles drawn from this device's own pictures ([`Inner::copy_key`]), opened as `disk` is.
    copies: OnceLock<Option<DiskCache>>,
    kept: Option<KeptCovers>,
    memory: MemoryCache<P::Picture>,
    /// Provider covers' files, which never reach the disk: the page a list's tile opens measures the
    /// picture the tile just drew without asking the provider again.
    provider_files: Mutex<Lru<Key, Arc<[u8]>>>,
    /// Where in the covers missing the next [`Loader::keep_only`] begins.
    kept_from: AtomicUsize,
    /// Covers the server answered without a picture, and when; unreachable servers are not kept.
    failures: Mutex<HashMap<Key, (Instant, Error)>>,
    jobs: Mutex<Jobs<P::Picture>>,
    work: WorkSignal,
    /// Fetch threads wait on it while the fetched files fill the workers' room ([`Jobs::fetched`]).
    room: Condvar,
    workers: usize,
    fetches: usize,
    paint: P,
    timeout_ms: u32,
    idle: Duration,
    /// Where a test holds a thread, and the clock it moves ([`tests::Rig`]).
    #[cfg(test)]
    test: tests::Rig,
}

pub struct Loader<P: Paint = Rgba> {
    inner: Arc<Inner<P>>,
}

/// Type-erased loader handle so [`Ticket`] is not generic over [`Paint`].
trait Leave: Send + Sync {
    fn leave(&self, job: &Job, id: u64);
}

impl<P: Paint> Leave for Inner<P> {
    fn leave(&self, job: &Job, id: u64) {
        let mut guard = self.jobs.lock();
        let jobs = &mut *guard;
        let Some(f) = jobs.flights.get_mut(job) else { return };
        f.waiters.retain(|(i, _)| *i != id);
        if !f.waiters.is_empty() {
            return;
        }
        // A flight waiting for a thread ends with its entry there: asked for again, it is a new one.
        let queue = match f.state {
            FlightState::Queued { .. } => &mut jobs.queue,
            FlightState::ToFetch { .. } => {
                jobs.locked.retain(|j| j != job);
                &mut jobs.to_fetch
            }
            FlightState::Fetched { .. } => {
                jobs.fetched -= 1;
                self.room.notify_one();
                &mut jobs.queue
            }
            FlightState::Running | FlightState::Fetching => return,
        };
        queue.retain(|j| j != job);
        jobs.flights.remove(job);
    }
}

/// A request's handle. Dropping it (or [`Ticket::cancel`]) cancels the callback; [`Ticket::detach`]
/// lets the request finish unobserved. A cover completing concurrently with the drop may still be
/// delivered once: callbacks run outside the loader lock so a drop never waits on client code (on
/// Android a `@FastNative` call waiting on Java could stall the GC). Clients ignore such late covers.
#[must_use = "dropping a ticket cancels its request"]
pub struct Ticket {
    inner: Option<Arc<dyn Leave>>,
    job: Job,
    id: u64,
    /// A stand-in's request beside it ([`Loader::request_standing_in`]).
    stand_in: Option<Box<Ticket>>,
}

impl Ticket {
    pub fn cancel(self) {}

    pub fn detach(mut self) {
        self.inner = None;
        if let Some(t) = self.stand_in.take() {
            t.detach();
        }
    }

    fn answered(job: Job) -> Ticket {
        Ticket { inner: None, job, id: 0, stand_in: None }
    }
}

/// What a view is given of its cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// Another size, rendition or previous download, while the requested picture is missing.
    StandIn,
    /// The picture asked for, or why there is none.
    Own,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.take() {
            inner.leave(&self.job, self.id);
        }
    }
}

impl Loader {
    /// A loader producing RGBA rows.
    pub fn new(config: Config, net: Arc<CoverNet>) -> Loader {
        let alpha = config.alpha;
        Loader::with_paint(config, net, Rgba(alpha))
    }
}

impl<P: Paint> Loader<P> {
    pub fn with_paint(config: Config, net: Arc<CoverNet>, paint: P) -> Loader<P> {
        let inner = Inner {
            net,
            dir: config.dir,
            disk_bytes: config.disk_bytes,
            disk: OnceLock::new(),
            copies: OnceLock::new(),
            kept: config.kept_dir.map(KeptCovers::new),
            memory: MemoryCache::new(config.memory_bytes),
            provider_files: Mutex::new(Lru::default()),
            kept_from: AtomicUsize::new(0),
            failures: Mutex::new(HashMap::new()),
            jobs: Mutex::new(Jobs::default()),
            work: WorkSignal::new(),
            room: Condvar::new(),
            workers: config.workers.max(1),
            fetches: config.fetches.max(1),
            paint,
            timeout_ms: config.timeout_ms,
            idle: config.idle,
            #[cfg(test)]
            test: tests::Rig::default(),
        };
        Loader { inner: Arc::new(inner) }
    }

    /// Requests `url` decoded for `width` x `height` (0 x 0: own size, capped at `decode::WHOLE_SIDE`).
    /// This single answer can be an older download offline. Views caching the result should use
    /// [`Loader::request_standing_in`] to distinguish temporary pictures.
    /// `done` runs on a worker thread, or synchronously on a memory hit or when no thread can take it
    /// ([`Error::NoThread`]); not after the ticket is dropped (see [`Ticket`]).
    pub fn request(&self, url: &str, width: u32, height: u32, done: impl FnOnce(Result<P::Picture, Error>) + Send + 'static) -> Ticket {
        let key = Sized { key: Key::of(&self.inner.net, url), width, height };
        self.ask(Job::Picture(key), url, Box::new(move |r, previous| done(previous.map_or(r, Ok))))
    }

    /// Only the exact picture kept on this device. A client warming its own cache must never put an
    /// older download under this version's key. A miss answers [`Error::NotKept`] without fetching.
    pub fn request_kept(&self, url: &str, width: u32, height: u32, done: impl FnOnce(Result<P::Picture, Error>) + Send + 'static) -> Ticket {
        let key = Sized { key: Key::of(&self.inner.net, url), width, height };
        self.ask(Job::Kept(key), url, Box::new(move |r, _| done(r)))
    }

    /// [`Loader::request`] of a cover whose other renditions are at `stand_ins`, best first: while its
    /// own picture comes, `done` is given the largest one of the cover kept in memory at any size, at
    /// once, else the first stand-in kept on disk ([`Shown::StandIn`]); then its own ([`Shown::Own`]). A
    /// stand-in may be smaller than the view. It never comes after the cover's own picture, nor when
    /// that is in memory. An older download can stand in offline, followed by the failure so that
    /// the view can retry when the network returns.
    pub fn request_standing_in(&self, url: &str, stand_ins: &[String], width: u32, height: u32, done: impl FnMut(Result<P::Picture, Error>, Shown) + Send + 'static) -> Ticket {
        let own = Sized { key: self.key(url), width, height };
        let mut done = done;
        if let Some(picture) = self.inner.memory.get(&own) {
            done(Ok(picture), Shown::Own);
            return Ticket::answered(Job::Picture(own));
        }
        // The callback, and whether any picture or the final answer has already arrived.
        let shared = Arc::new(Mutex::new((done, false)));
        let keys: Vec<Key> = std::iter::once(own.key).chain(stand_ins.iter().map(|u| self.key(u))).collect();
        let stand_in = match (self.inner.memory.largest(&keys), stand_ins.first()) {
            (Some(picture), _) => {
                let mut s = shared.lock();
                s.1 = true;
                (s.0)(Ok(picture), Shown::StandIn);
                None
            }
            (None, Some(first)) => {
                let shown = shared.clone();
                let size = Sized { key: keys[1], ..own };
                let job = if P::LIMIT_STAND_INS && width != 0 && width == height && nori_core::local::cover_path(first).is_none() {
                    Job::StandIn(size)
                } else {
                    Job::Kept(size)
                };
                let ready = move |r, _| {
                    let mut s = shown.lock();
                    if let (Ok(picture), false) = (r, s.1) {
                        s.1 = true;
                        (s.0)(Ok(picture), Shown::StandIn);
                    }
                };
                Some(Box::new(self.ask(job, first, Box::new(ready))))
            }
            (None, None) => None,
        };
        let ready = move |r, previous| {
            let mut s = shared.lock();
            if let (Some(picture), false) = (previous, s.1) {
                (s.0)(Ok(picture), Shown::StandIn);
            }
            s.1 = true;
            (s.0)(r, Shown::Own);
        };
        let mut ticket = self.ask(Job::Picture(own), url, Box::new(ready));
        ticket.stand_in = stand_in;
        ticket
    }

    fn ask(&self, job: Job, url: &str, done: Done<P::Picture>) -> Ticket {
        let (Job::Picture(key) | Job::Kept(key) | Job::StandIn(key)) = job else { unreachable!("a view asks for a picture") };
        let inner = &self.inner;
        if let Some(picture) = inner.memory.get(&key) {
            done(Ok(picture), None);
            return Ticket::answered(job);
        }
        if let Some(e) = inner.failed(key.key) {
            done(Err(e), None);
            return Ticket::answered(job);
        }
        let mut jobs = inner.jobs.lock();
        jobs.next_id += 1;
        let id = jobs.next_id;
        match jobs.flights.entry(job) {
            Entry::Occupied(mut f) => f.get_mut().waiters.push((id, done)),
            Entry::Vacant(v) => {
                // A flight may have completed between the first lookup and taking the lock.
                if let Some(picture) = inner.memory.get(&key) {
                    drop(jobs);
                    done(Ok(picture), None);
                    return Ticket::answered(job);
                }
                v.insert(Flight::queued(url, vec![(id, done)]));
                if !inner.enqueue(&mut jobs, job, true) {
                    drop(jobs);
                    inner.deliver(job, Err(Error::NoThread), None);
                    return Ticket::answered(job);
                }
            }
        }
        Ticket { inner: Some(inner.clone()), job, id, stand_in: None }
    }

    /// What the cover at `url` is kept under: the same through either of its server's addresses and under
    /// any token, so a view keeping covers by it still has one after the address in use changes.
    pub fn key(&self, url: &str) -> Key {
        Key::of(&self.inner.net, url)
    }

    /// Prefetches `url` to disk without decoding (e.g. for a downloaded song). Queued behind every view
    /// request. No-op for provider covers, which are never kept, and this device's own, read where they are.
    pub fn warm(&self, url: &str) {
        if is_provider_cover(url) || nori_core::local::cover_path(url).is_some() || self.inner.dir.is_none() {
            return;
        }
        let job = Job::Disk(Key::of(&self.inner.net, url));
        let inner = &self.inner;
        let mut jobs = inner.jobs.lock();
        if let Entry::Vacant(v) = jobs.flights.entry(job) {
            v.insert(Flight::queued(url, Vec::new()));
            if !inner.enqueue(&mut jobs, job, false) {
                jobs.flights.remove(&job);
            }
        }
    }

    /// Blocking [`Loader::request`]. Must not be called from a request callback (deadlock).
    pub fn load(&self, url: &str, width: u32, height: u32) -> Result<P::Picture, Error> {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ticket = self.request(url, width, height, move |r| {
            let _ = tx.send(r);
        });
        rx.recv().unwrap_or(Err(Error::Closed))
    }

    /// Reads the raw cover file into `out` on this thread. An older download can stand in offline.
    pub fn read(&self, url: &str, out: &mut Vec<u8>) -> Result<(), Error> {
        match self.read_exact(self.key(url), url, out) {
            Err(e) if e.unserved() && self.inner.previous(url, out) => Ok(()),
            result => result,
        }
    }

    fn read_exact(&self, key: Key, url: &str, out: &mut Vec<u8>) -> Result<(), Error> {
        let waker = Waker::from(Arc::new(Unpark(thread::current())));
        self.inner.bytes(key, url, out, Some(&waker))
    }

    /// Makes the covers at `urls` the ones `owner` (a profile) keeps for its downloads: the others go, and
    /// each not kept yet is, fetched if it is not on this device. On this thread.
    pub fn keep_only(&self, owner: &str, urls: &[String]) {
        let Some(kept) = &self.inner.kept else { return };
        let missing: Vec<_> = urls.iter().map(String::as_str).filter(|url| !is_provider_cover(url) && nori_core::local::cover_path(url).is_none() && !kept.contains(owner, self.key(url))).collect();
        self.keep_missing(kept, owner, &missing);
        // Several versions may have shared a file. Keep it until every replacement is safely written.
        let mut keys: HashSet<_> = urls.iter().map(|u| self.key(u)).collect();
        for url in missing {
            if let Some(old) = Key::previous(&self.inner.net, url) {
                if !kept.contains(owner, self.key(url)) {
                    keys.insert(old);
                }
            }
        }
        kept.keep_only(owner, &keys);
    }

    fn keep_missing(&self, kept: &KeptCovers, owner: &str, missing: &[&str]) {
        if missing.is_empty() {
            return;
        }
        // As many at once as a screen of covers. Once the server is away the rest are left for the next pass,
        // rather than have each wait out its connecting; a cover it can't make alone is passed over.
        let (next, away, failing) = (AtomicUsize::new(0), AtomicBool::new(false), AtomicUsize::new(0));
        let failed: Mutex<Vec<Error>> = Mutex::new(Vec::new());
        // Those it stopped at are not the next pass's first again.
        let from = self.inner.kept_from.load(Ordering::Relaxed);
        let work = || {
            while !away.load(Ordering::Relaxed) {
                let at = next.fetch_add(1, Ordering::Relaxed);
                if at >= missing.len() {
                    return;
                }
                let Err(e) = self.keep(kept, owner, missing[(from + at) % missing.len()]) else {
                    failing.store(0, Ordering::Relaxed);
                    continue;
                };
                let in_a_row = if e.unserved() { failing.fetch_add(1, Ordering::Relaxed) + 1 } else { 0 };
                if e.unreached() || in_a_row >= UNSERVED_MOST {
                    away.store(true, Ordering::Relaxed);
                    self.inner.kept_from.store(from + at + 1, Ordering::Relaxed);
                }
                failed.lock().push(e);
            }
        };
        thread::scope(|s| {
            for _ in 1..self.inner.fetches.min(missing.len()) {
                let _ = thread::Builder::new().name("nori-covers-keep".into()).spawn_scoped(s, work);
            }
            work();
        });
        let failed = failed.into_inner();
        if let Some(e) = failed.last() {
            let rest = if away.load(Ordering::Relaxed) { ", the rest left for later" } else { "" };
            nori_core::alog::info(&format!("covers: {} of {} download covers not kept ({e}){rest}", failed.len(), missing.len()));
        }
    }

    fn keep(&self, kept: &KeptCovers, owner: &str, url: &str) -> Result<(), Error> {
        let key = self.key(url);
        let mut bytes = Vec::new();
        self.read_exact(key, url, &mut bytes)?;
        if decode::format(&bytes).is_none() {
            return Err(Error::Decode(decode::Error::Unknown));
        }
        kept.put(owner, key, &bytes).map_err(|e| Error::Transport { kind: FailureKind::Other, detail: Some(e.to_string()) })
    }

    /// Reads the raw cover file into `out` from what this device keeps only, for a thread that must not
    /// wait on the network. On a miss, warm it for next time and try an older download.
    pub fn kept(&self, url: &str, out: &mut Vec<u8>) -> bool {
        self.read_for_cache(url, out, true) || self.inner.previous(url, out)
    }

    /// Reads only this version for results cached under its key, such as a page's colors.
    /// With `kept_only`, a miss schedules a fetch without waiting for it.
    pub fn read_for_cache(&self, url: &str, out: &mut Vec<u8>, kept_only: bool) -> bool {
        let key = self.key(url);
        if !kept_only {
            return self.read_exact(key, url, out).is_ok();
        }
        if self.inner.bytes(key, url, out, None).is_ok() {
            return true;
        }
        self.warm(url);
        false
    }

    pub fn paint(&self) -> &P {
        &self.inner.paint
    }

    /// Drops decoded covers and provider files and rests the workers. A low-memory signal.
    pub fn trim(&self) {
        self.inner.memory.clear();
        *self.inner.provider_files.lock() = Lru::default();
        self.inner.failures.lock().clear();
        self.rest();
    }

    /// Frees worker threads and their buffers once idle, and calls [`Paint::rest`]. The memory cache
    /// is kept; the next request starts a worker again.
    pub fn rest(&self) {
        if self.inner.jobs.lock().retire() {
            self.inner.work.notify_all();
        }
        self.inner.paint.rest();
    }

    /// Sets whether covers are on screen (initially true). Hidden, the loader rests and workers exit as
    /// soon as they run out of work instead of waiting.
    pub fn show(&self, shown: bool) {
        self.inner.jobs.lock().pool = if shown { Pool::Shown } else { Pool::Hidden };
        if !shown {
            self.rest();
        }
    }

    /// The disk cache, opening it (reads the directory) if no worker has.
    pub fn disk(&self) -> Option<&DiskCache> {
        self.inner.disk()
    }

    /// Bytes the covers take on disk, those of downloads aside. Opens the caches as [`Loader::disk`] does.
    pub fn disk_bytes(&self) -> u64 {
        self.inner.disk().into_iter().chain(self.inner.copies()).map(DiskCache::bytes).sum()
    }

    /// Deletes every cover [`Loader::disk_bytes`] counts.
    pub fn clear_disk(&self) {
        self.inner.disk().into_iter().chain(self.inner.copies()).for_each(DiskCache::clear);
    }
}

impl<P: Paint> Drop for Loader<P> {
    /// Stops workers after their current cover; pending waiters get `Closed`.
    fn drop(&mut self) {
        let flights = {
            let mut jobs = self.inner.jobs.lock();
            jobs.pool = Pool::Closed;
            jobs.queue.clear();
            std::mem::take(&mut jobs.flights)
        };
        self.inner.work.notify_all();
        self.inner.room.notify_all();
        for (_, f) in flights {
            for (_, done) in f.waiters {
                done(Err(Error::Closed), None);
            }
        }
    }
}

/// The server a cover's `url` is at.
fn server_of(url: &str) -> &str {
    url.split("/rest/").next().unwrap_or(url)
}

/// Waker that unparks the thread blocked in [`block_on`].
struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// Starts thread `name` running `f`; whether the system gave one.
fn start(name: &str, f: impl FnOnce() + Send + 'static) -> bool {
    thread::Builder::new().name(name.into()).spawn(f).is_ok()
}

/// Polls `f` to completion, parking between polls (Android's transport completes on OkHttp threads).
fn block_on<F: Future>(f: F, waker: &Waker) -> F::Output {
    let mut cx = Context::from_waker(waker);
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        thread::park();
    }
}

/// Per-worker state reused across covers.
#[derive(Default)]
struct Worker {
    decoder: Decoder,
    bytes: Vec<u8>,
    /// The tile just drawn and what to keep its copy under, once it is delivered.
    copy: Option<(Key, Tile)>,
}

/// When the file was last changed in any way, which a rewrite keeping its length and time still moves.
fn changed(meta: &std::fs::Metadata) -> (i64, i64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.ctime(), meta.ctime_nsec())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        (0, 0)
    }
}

/// A worker's place in the counts (of its `generation`), and whether it is on its way back to the queue
/// (`returning`): given back under the lock where it decides to leave ([`Leaving::leave`]), else as it
/// unwinds.
struct Leaving<'a, P: Paint> {
    inner: &'a Inner<P>,
    generation: u64,
    returning: bool,
    left: bool,
}

impl<P: Paint> Leaving<'_, P> {
    /// Takes the worker out of the counts: a cover queued from now on hires another. If the rest all wait,
    /// one looks again to wait on the idle timer, or, all of an older generation, every one leaves.
    fn leave(&mut self, jobs: &mut Jobs<P::Picture>) {
        jobs.workers -= 1;
        if jobs.generation == self.generation {
            jobs.current -= 1;
        }
        if std::mem::take(&mut self.returning) {
            jobs.returning -= 1;
        }
        self.left = true;
        if jobs.idle > 0 && jobs.idle == jobs.workers {
            if jobs.current == 0 {
                self.inner.work.notify_all();
            } else {
                self.inner.work.notify_one();
            }
        }
    }
}

impl<P: Paint> Drop for Leaving<'_, P> {
    fn drop(&mut self) {
        #[cfg(test)]
        self.inner.test.at(tests::Point::Leaving);
        if !self.left {
            let inner = self.inner;
            self.leave(&mut inner.jobs.lock());
        }
    }
}

/// The panic payload's message, if it is a string.
fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default()
}

impl<P: Paint> Inner<P> {
    fn disk(&self) -> Option<&DiskCache> {
        self.disk.get_or_init(|| self.dir.as_ref().and_then(|d| DiskCache::open(d, self.disk_bytes).ok())).as_ref()
    }

    fn copies(&self) -> Option<&DiskCache> {
        let open = || DiskCache::open(self.dir.as_ref()?.join(COPIES_DIR), self.disk_bytes / COPIES_SHARE).ok();
        self.copies.get_or_init(|| P::COPIES.then(open).flatten()).as_ref()
    }

    /// What the tile `size` drawn from the local picture at `url` is kept under: another once the file is
    /// changed or replaced. None for a cover that is not local, a size not kept and a file out of reach.
    fn copy_key(&self, url: &str, size: &Sized) -> Option<Key> {
        let path = nori_core::local::cover_path(url)?;
        if !P::COPIES || !(1..=COPY_SIDE).contains(&size.width) || !(1..=COPY_SIDE).contains(&size.height) {
            return None;
        }
        let meta = std::fs::metadata(path).ok()?;
        let modified = meta.modified().ok()?;
        Some(Key::of_address(&format!("{path}\0{} {modified:?} {:?} {}x{}", meta.len(), changed(&meta), size.width, size.height)))
    }

    /// The tile kept under `copy`; None where there is none or it is damaged (it is then deleted).
    fn copied(&self, copy: Key, key: &Sized, w: &mut Worker) -> Option<P::Picture> {
        let copies = self.copies().filter(|c| c.read(copy, &mut w.bytes))?;
        let picture = match self.paint.paint_copy(&mut w.decoder, &w.bytes, key.width, key.height) {
            Ok(picture) => picture,
            Err(e) => {
                // Without memory to draw in, the copy is as good as it was.
                if e != decode::Error::Target {
                    copies.remove(copy);
                }
                return None;
            }
        };
        self.memory.put(*key, picture.clone(), P::bytes(&picture));
        Some(picture)
    }

    /// Whether a tile drawn from the picture `file` is worth a copy.
    fn worth_a_copy(file: &[u8], size: &Sized) -> bool {
        header(file).is_ok_and(|h| h.width * h.height >= COPY_FROM_PIXELS.max(size.width as usize * size.height as usize * COPY_FROM_TIMES))
    }

    /// What failures are remembered by.
    #[cfg(not(test))]
    fn now(&self) -> Instant {
        Instant::now()
    }

    /// Waits for work, `idle` at most; whether the time ran out first.
    #[cfg(not(test))]
    fn wait_idle(&self, jobs: &mut MutexGuard<'_, Jobs<P::Picture>>) -> bool {
        self.work.wait_for(jobs, self.idle).timed_out()
    }

    /// What failures are remembered by, on the test's clock.
    #[cfg(test)]
    fn now(&self) -> Instant {
        self.test.now()
    }

    /// Waits for work, `idle` at most on the test's clock; whether the time ran out first.
    #[cfg(test)]
    fn wait_idle(&self, jobs: &mut MutexGuard<'_, Jobs<P::Picture>>) -> bool {
        self.test.wait_idle(&self.work, jobs, self.idle)
    }

    /// The remembered failure for `key`, while it rests.
    fn failed(&self, key: Key) -> Option<Error> {
        let mut failures = self.failures.lock();
        let (at, e) = failures.get(&key)?;
        if self.now().duration_since(*at) < e.rests()? {
            return Some(e.clone());
        }
        failures.remove(&key);
        None
    }

    /// Queues flight `job` (`first`: served next, else last), waking an idle worker or starting one
    /// below the limit. False when no worker can take it: no thread started and none runs to come back to
    /// the queue. The job is then off the queue and its flight the caller's to end.
    fn enqueue(self: &Arc<Self>, jobs: &mut Jobs<P::Picture>, job: Job, first: bool) -> bool {
        if first {
            jobs.queue.push(job);
        } else {
            jobs.queue.insert(0, job);
        }
        if jobs.idle == 0 && jobs.returning == 0 && jobs.current < self.workers {
            if !self.hire(jobs) && jobs.workers == 0 {
                if first {
                    jobs.queue.pop();
                } else {
                    jobs.queue.remove(0);
                }
                return false;
            }
        } else {
            self.work.notify_one();
        }
        true
    }

    /// Starts a worker; whether one started. Counted once it runs; it waits for the lock held here.
    fn hire(self: &Arc<Self>, jobs: &mut Jobs<P::Picture>) -> bool {
        let (inner, generation) = (self.clone(), jobs.generation);
        if !self.start("nori-covers", move || inner.work(generation)) {
            return false;
        }
        jobs.workers += 1;
        jobs.current += 1;
        true
    }

    /// Starts thread `name` running `f`; whether the system gave one.
    #[cfg(not(test))]
    fn start(&self, name: &str, f: impl FnOnce() + Send + 'static) -> bool {
        start(name, f)
    }

    /// Starts thread `name` running `f`, unless the test refuses it.
    #[cfg(test)]
    fn start(&self, name: &str, f: impl FnOnce() + Send + 'static) -> bool {
        self.test.start(name, f)
    }

    fn work(self: Arc<Self>, generation: u64) {
        let mut leaving = Leaving { inner: &self, generation, returning: false, left: false };
        let mut w = Worker::default();
        loop {
            let (job, work) = {
                let mut jobs = self.jobs.lock();
                if std::mem::take(&mut leaving.returning) {
                    jobs.returning -= 1;
                }
                loop {
                    if jobs.pool == Pool::Closed {
                        leaving.leave(&mut jobs);
                        return;
                    }
                    // A worker from an old generation leaves the queue to newer ones, taking it only if
                    // none exist (rest was called with covers queued).
                    if jobs.generation != generation && jobs.current > 0 {
                        if !jobs.queue.is_empty() {
                            self.work.notify_one();
                        }
                        leaving.leave(&mut jobs);
                        return;
                    }
                    if let Some(job) = jobs.queue.pop() {
                        jobs.taken += 1;
                        // Two covers queued while one worker waited woke only it: the other gets a worker too,
                        // else this one takes it next.
                        if !jobs.queue.is_empty() && jobs.idle == 0 && jobs.current < self.workers && jobs.generation == generation {
                            self.hire(&mut jobs);
                        }
                        if let Some(f) = jobs.flights.get_mut(&job) {
                            match std::mem::replace(&mut f.state, FlightState::Running) {
                                FlightState::Queued { url } => break (job, Work::Look(url)),
                                FlightState::Fetched { bytes, failed } => {
                                    jobs.fetched -= 1;
                                    self.room.notify_one();
                                    break (job, Work::Decode { bytes, failed });
                                }
                                other => f.state = other,
                            }
                        }
                        continue;
                    }
                    if jobs.generation != generation || jobs.pool == Pool::Hidden {
                        leaving.leave(&mut jobs);
                        return;
                    }
                    jobs.idle += 1;
                    #[cfg(test)]
                    self.test.at(tests::Point::Waiting);
                    // The last idle worker waits `idle` at most, then rests the loader. Another waiting
                    // worker may take a cover meanwhile.
                    let taken = jobs.taken;
                    let timed_out = if jobs.idle == jobs.workers {
                        self.wait_idle(&mut jobs)
                    } else {
                        self.work.wait(&mut jobs);
                        false
                    };
                    jobs.idle -= 1;
                    if timed_out && jobs.taken == taken && jobs.idle + 1 == jobs.workers && jobs.queue.is_empty() && jobs.generation == generation {
                        jobs.retire();
                        leaving.leave(&mut jobs);
                        drop(jobs);
                        self.paint.rest();
                        return;
                    }
                }
            };
            // A panic fails only this cover.
            let returning = &mut leaving.returning;
            let mut previous = None;
            let made = panic::catch_unwind(AssertUnwindSafe(|| match (job, work) {
                (Job::Disk(key), Work::Look(url)) => {
                    self.warm(key, url, returning);
                    None
                }
                (Job::Disk(_), Work::Decode { .. }) => None,
                (Job::Picture(sized) | Job::Kept(sized) | Job::StandIn(sized), Work::Look(url)) => self.look(job, &sized, url, &mut w, returning),
                (Job::Picture(sized) | Job::Kept(sized) | Job::StandIn(sized), Work::Decode { bytes, failed }) => {
                    w.bytes = bytes;
                    let picture = self.decode(job, &sized, &mut w, None, failed.is_some())?;
                    Some(match failed {
                        Some(e) => {
                            previous = picture.ok();
                            Err(e)
                        }
                        None => picture,
                    })
                }
            }));
            let result = match made {
                Ok(Some(result)) => result,
                // The flight has already ended.
                Ok(None) => continue,
                Err(p) => {
                    // Reset possibly inconsistent buffers and refetch the file next time.
                    w = Worker::default();
                    if let Some(d) = self.disk() {
                        d.remove(job.key());
                    }
                    Err(Error::Panicked(panic_message(&*p)))
                }
            };
            let copy = w.copy.take();
            self.jobs.lock().returning += 1;
            leaving.returning = true;
            self.deliver(job, result, previous);
            // After the picture is shown. One that can't be written is only drawn from its original again.
            if let Some((key, tile)) = copy {
                if let (Some(copies), Some(file)) = (self.copies(), tile.file()) {
                    let _ = copies.put(key, &file);
                }
            }
        }
    }

    /// Ends flight `job` with `result`, called back to each of its waiters; a failure the server gave is
    /// remembered.
    fn deliver(&self, job: Job, result: Result<P::Picture, Error>, previous: Option<P::Picture>) {
        if let Some(e) = result.as_ref().err().filter(|e| previous.is_none() && e.rests().is_some()) {
            self.failures.lock().insert(job.key(), (self.now(), e.clone()));
        }
        let waiters = self.jobs.lock().flights.remove(&job).map(|f| f.waiters).unwrap_or_default();
        for (_, done) in waiters {
            let (r, previous) = (result.clone(), previous.clone());
            // A panicking callback loses its own cover, not the thread.
            let _ = panic::catch_unwind(AssertUnwindSafe(move || done(r, previous)));
        }
    }

    /// Hands flight `job` to a fetch thread, starting one below the limit. A view's cover goes before the
    /// warm-ups, as on the workers' queue. The worker handing it over is `returning` from then on: the
    /// fetch may end before it is back at the queue. [`Error::NoThread`] when no fetch thread started and
    /// none runs: the flight stays the worker's.
    fn to_fetch(self: &Arc<Self>, job: Job, url: String, returning: &mut bool) -> Result<(), Error> {
        let mut jobs = self.jobs.lock();
        let Some(f) = jobs.flights.get(&job) else { return Ok(()) };
        // Every view left while it was looked for (a warm-up has none).
        if f.waiters.is_empty() && !matches!(job, Job::Disk(_)) {
            jobs.flights.remove(&job);
            return Ok(());
        }
        if jobs.fetchers < self.fetches {
            let inner = self.clone();
            // Counted once it runs; it waits for the lock held here.
            if self.start("nori-covers-fetch", move || inner.fetching()) {
                jobs.fetchers += 1;
            }
        }
        if jobs.fetchers == 0 {
            return Err(Error::NoThread);
        }
        if let Some(f) = jobs.flights.get_mut(&job) {
            f.state = FlightState::ToFetch { url };
        }
        if matches!(job, Job::Disk(_)) {
            jobs.to_fetch.insert(0, job);
        } else {
            jobs.to_fetch.push(job);
        }
        jobs.returning += 1;
        *returning = true;
        drop(jobs);
        #[cfg(test)]
        self.test.at(tests::Point::Handed);
        Ok(())
    }

    /// A fetch thread: fetches the newest flight to fetch until none is left, keeping each file, and hands
    /// each still awaited to a worker to decode.
    fn fetching(self: Arc<Self>) {
        let waker = Waker::from(Arc::new(Unpark(thread::current())));
        loop {
            let (job, url) = {
                let mut jobs = self.jobs.lock();
                let taken = loop {
                    if jobs.pool == Pool::Closed {
                        break None;
                    }
                    if jobs.fetched >= self.workers && !jobs.to_fetch.is_empty() {
                        #[cfg(test)]
                        self.test.at(tests::Point::Full);
                        self.room.wait(&mut jobs);
                        continue;
                    }
                    let Some(job) = jobs.to_fetch.pop() else { break None };
                    if let Some(f) = jobs.flights.get_mut(&job) {
                        if let FlightState::ToFetch { url } = std::mem::replace(&mut f.state, FlightState::Fetching) {
                            break Some((job, url));
                        }
                    }
                };
                match taken {
                    Some(t) => t,
                    None => {
                        jobs.fetchers -= 1;
                        return;
                    }
                }
            };
            let fetched = panic::catch_unwind(AssertUnwindSafe(|| self.fetch(job.key(), &url, &waker))).unwrap_or_else(|p| Err(Error::Panicked(panic_message(&*p))));
            let mut fallback = Vec::new();
            let (fetched, failed) = match fetched {
                Err(e) if matches!(job, Job::Picture(_)) && e.unserved() && self.previous(&url, &mut fallback) => (Ok(Some(fallback)), Some(e)),
                other => (other, None),
            };
            let mut jobs = self.jobs.lock();
            let Some(f) = jobs.flights.get_mut(&job) else { continue };
            let fetched = match fetched {
                Ok(Some(bytes)) => Ok(bytes),
                Ok(None) if f.waiters.is_empty() && !matches!(job, Job::Disk(_)) => Ok(Vec::new()),
                Ok(None) if jobs.unlocking || self.unlock(&url) => {
                    jobs.unlocking = true;
                    jobs.locked.push(job);
                    jobs.flights.get_mut(&job).expect("held under the lock").state = FlightState::ToFetch { url };
                    continue;
                }
                Ok(None) => Err(Error::NoThread),
                Err(e) => Err(e),
            };
            let Some(f) = jobs.flights.get_mut(&job) else { continue };
            match (job, fetched) {
                (Job::Disk(_), _) => {
                    jobs.flights.remove(&job);
                }
                // Kept for later: nobody waits for it now.
                _ if f.waiters.is_empty() => {
                    jobs.flights.remove(&job);
                }
                (_, Ok(bytes)) => {
                    // `Fetched` only while it waits in the queue, counted: else it stays `Fetching` until
                    // it is failed, and a view leaving it meanwhile counts nothing.
                    let queued = self.enqueue(&mut jobs, job, true);
                    if queued {
                        jobs.fetched += 1;
                        jobs.flights.get_mut(&job).expect("held under the lock").state = FlightState::Fetched { bytes, failed };
                    }
                    drop(jobs);
                    #[cfg(test)]
                    self.test.at(tests::Point::Fetched);
                    if !queued {
                        self.deliver(job, Err(Error::NoThread), None);
                    }
                }
                (_, Err(e)) => {
                    drop(jobs);
                    self.deliver(job, Err(e), None);
                }
            }
        }
    }

    /// Starts the thread that waits until the server of the cover at `url` takes the login again; whether one
    /// started. It waits for the lock held here.
    fn unlock(self: &Arc<Self>, url: &str) -> bool {
        // Waiting keeps no loader that is gone.
        let (inner, net, url) = (Arc::downgrade(self), self.net.clone(), url.to_owned());
        self.start("nori-covers-locked", move || {
            let waker = Waker::from(Arc::new(Unpark(thread::current())));
            let unlocked = panic::catch_unwind(AssertUnwindSafe(|| block_on(net.unlocked(&url), &waker))).unwrap_or(false);
            if let Some(inner) = inner.upgrade() {
                inner.unlocked(&url, unlocked);
            }
        })
    }

    /// Has the covers set aside fetched now that the server of the cover at `url` was waited for; those of
    /// another one still locked are set aside again. A server that stays locked fails its own.
    fn unlocked(self: Arc<Self>, url: &str, unlocked: bool) {
        let mut jobs = self.jobs.lock();
        jobs.unlocking = false;
        let locked = std::mem::take(&mut jobs.locked);
        if jobs.pool == Pool::Closed {
            return;
        }
        let (mut again, failed): (Vec<Job>, Vec<Job>) = locked.into_iter().partition(|job| {
            unlocked || !matches!(jobs.flights.get(job).map(|f| &f.state), Some(FlightState::ToFetch { url: u }) if server_of(u) == server_of(url))
        });
        let mut failed: Vec<_> = failed.into_iter().map(|job| (job, Error::Status(429))).collect();
        // Before those asked for since, which are newer.
        jobs.to_fetch.splice(0..0, again.iter().copied());
        while jobs.fetchers < self.fetches.min(jobs.to_fetch.len()) {
            let inner = self.clone();
            if !self.start("nori-covers-fetch", move || inner.fetching()) {
                break;
            }
            jobs.fetchers += 1;
        }
        if jobs.fetchers == 0 {
            jobs.to_fetch.clear();
            failed.extend(again.drain(..).map(|job| (job, Error::NoThread)));
        }
        drop(jobs);
        for (job, e) in failed {
            self.deliver(job, Err(e), None);
        }
    }

    /// Has the file fetched to disk if missing, else ends the (waiter-less) flight.
    fn warm(self: &Arc<Self>, key: Key, url: String, returning: &mut bool) {
        if self.disk().is_some_and(|d| !d.contains(key)) && self.to_fetch(Job::Disk(key), url, returning).is_ok() {
            return;
        }
        self.jobs.lock().flights.remove(&Job::Disk(key));
    }

    /// Reads the kept file (a local picture's tile from its copy) and decodes it; a file not kept is handed
    /// to a fetch thread for a [`Job::Picture`] (None: the flight goes on there) and is
    /// [`Error::NotKept`] for a [`Job::Kept`] or [`Job::StandIn`].
    fn look(self: &Arc<Self>, job: Job, key: &Sized, url: String, w: &mut Worker, returning: &mut bool) -> Option<Result<P::Picture, Error>> {
        // Named before the original is read: one changed meanwhile leaves a copy that is never asked for.
        let copy = self.copy_key(&url, key);
        if let Some(picture) = copy.and_then(|c| self.copied(c, key, w)) {
            return Some(Ok(picture));
        }
        match self.bytes(key.key, &url, &mut w.bytes, None) {
            Ok(()) => self.decode(job, key, w, copy, false),
            Err(Error::NotKept) if matches!(job, Job::Picture(_)) => self.to_fetch(job, url, returning).err().map(Err),
            Err(e) => Some(Err(e)),
        }
    }

    /// The file at `url`, fetched and kept (provider covers: in memory).
    fn fetch(&self, key: Key, url: &str, waker: &Waker) -> Result<Option<Vec<u8>>, Error> {
        let Some(answer) = block_on(self.net.unless_locked(url, self.timeout_ms), waker)? else { return Ok(None) };
        let mut bytes = Vec::new();
        self.answered(key, url, &mut bytes, answer)?;
        Ok(Some(bytes))
    }

    /// Decodes `w.bytes` for `key`, its tile left in `w` for `copy` to keep where it is worth one. None when
    /// every waiter left, in which case the flight is already ended.
    fn decode(&self, job: Job, key: &Sized, w: &mut Worker, copy: Option<Key>, previous: bool) -> Option<Result<P::Picture, Error>> {
        {
            let mut jobs = self.jobs.lock();
            if jobs.flights.get(&job).is_none_or(|f| f.waiters.is_empty()) {
                // End the flight under the same lock as the check, so a request arriving later starts
                // its own flight instead of joining one that will never answer.
                jobs.flights.remove(&job);
                return None;
            }
        }
        // A row may already have decoded the stand-in while we read its file. Use the same cache
        // entry, leaving the requested size for an exact decode.
        let smaller = job.smaller_stand_in(&w.bytes);
        if let Some(picture) = smaller.as_ref().and_then(|size| self.memory.get(size)) {
            return Some(Ok(picture));
        }
        let key = smaller.as_ref().unwrap_or(key);
        // A previous download can stand in offline, but must never fill this version's cache entry.
        if previous {
            return Some(self.paint.paint(&mut w.decoder, &w.bytes, key.width, key.height).map_err(Error::Decode));
        }
        let copy = copy.filter(|_| Self::worth_a_copy(&w.bytes, key));
        let painted = match copy {
            Some(copy) => self.paint.paint_tile(&mut w.decoder, &w.bytes, key.width, key.height).map(|(picture, tile)| {
                w.copy = tile.map(|t| (copy, t));
                picture
            }),
            None => self.paint.paint(&mut w.decoder, &w.bytes, key.width, key.height),
        };
        Some(match painted {
            Ok(picture) => {
                self.memory.put(*key, picture.clone(), P::bytes(&picture));
                Ok(picture)
            }
            Err(e) => {
                // Drop corrupt files (maybe truncated) so they are refetched; keep unsupported formats
                // so they are not refetched every time.
                if let (decode::Error::Corrupt(_), Some(d)) = (&e, self.disk()) {
                    d.remove(key.key);
                }
                Err(Error::Decode(e))
            }
        })
    }

    /// Only download artwork survives under the old, ambiguous key. Never migrate it as an exact match.
    fn previous(&self, url: &str, out: &mut Vec<u8>) -> bool {
        self.kept.as_ref().is_some_and(|kept| !is_provider_cover(url) && Key::previous(&self.net, url).is_some_and(|old| kept.read(old, out)))
    }

    /// Reads the cover file into `out` from disk (provider covers: memory), or, with a waker to fetch on,
    /// fetches it and keeps it; without, a file not kept is [`Error::NotKept`].
    fn bytes(&self, key: Key, url: &str, out: &mut Vec<u8>, fetch: Option<&Waker>) -> Result<(), Error> {
        // A cover on this device is read where it is; its file is never kept again.
        if let Some(path) = nori_core::local::cover_path(url) {
            *out = nori_core::local::cover_bytes(path).map_err(|e| Error::Transport { kind: FailureKind::Other, detail: Some(e.to_string()) })?;
            return Ok(());
        }
        if let Some(tile) = nori_core::radio::station_tile(url) {
            // Kept as a fetched one is: the system's media controls take a file.
            if let Some(d) = self.disk().filter(|d| !d.contains(key)) {
                let _ = d.put(key, &tile);
            }
            *out = tile;
            return Ok(());
        }
        let provider = is_provider_cover(url);
        if provider {
            if let Some(file) = self.provider_files.lock().touch(key) {
                out.clear();
                out.extend_from_slice(file);
                return Ok(());
            }
        } else if let Some(d) = self.disk() {
            if d.read(key, out) {
                return Ok(());
            }
            // Migrate a file stored under the legacy full-URL key.
            let whole = Key::of_address(url);
            if whole != key && d.read(whole, out) {
                let _ = d.put(key, out);
                d.remove(whole);
                return Ok(());
            }
        }
        if !provider && self.kept.as_ref().is_some_and(|k| k.read(key, out)) {
            return Ok(());
        }
        let Some(waker) = fetch else { return Err(Error::NotKept) };
        self.fetched(key, url, out, waker)
    }

    /// Fetches the file at `url` into `out` and keeps it.
    fn fetched(&self, key: Key, url: &str, out: &mut Vec<u8>, waker: &Waker) -> Result<(), Error> {
        let answer = block_on(self.net.get(url.to_owned(), self.timeout_ms), waker)?;
        self.answered(key, url, out, answer)
    }

    /// Takes the answer to a fetch into `out` and keeps it.
    fn answered(&self, key: Key, url: &str, out: &mut Vec<u8>, r: TransportResponse) -> Result<(), Error> {
        let provider = is_provider_cover(url);
        if !(200..300).contains(&r.status) || r.body.is_empty() {
            return Err(Error::Status(r.status));
        }
        *out = r.body;
        // An answer that is no picture (a Subsonic error sent with 200) is not kept. Provider artwork
        // changes under the same URL once the item is in the library, so it stays in memory only.
        if decode::format(out).is_none() {
            return Ok(());
        }
        if provider {
            let mut files = self.provider_files.lock();
            files.insert(key, out.as_slice().into(), out.len() as u64);
            files.fit(PROVIDER_FILES_BYTES, |_| {});
        } else if let Some(d) = self.disk() {
            let _ = d.put(key, out);
        }
        Ok(())
    }

}

#[cfg(test)]
mod tests;
