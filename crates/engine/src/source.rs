//! A song's bytes over the network, fetched in bursts through the client's [`ByteSource`]. One loader
//! thread per song fills a window ahead of the demuxer up to the `load_control` high mark, closes the
//! connection, and sleeps until the reader comes within the low mark. Most songs fit the memory cap and
//! arrive in one burst. The cap is shared: a song fetched ahead gets what the playing one leaves
//! (`Loader::limit`). With a stream cache entry, each burst is written to it; once the entry is whole
//! the loader drops its memory copy and reads the file.
//!
//! Until then only the bytes around the reader and the last to come stay in memory ([`Span`]), where the song is written to a
//! file that can be read meanwhile ([`ByteSource::written`]). The reader never touches that file: a thread of the loader's
//! reads back what it comes to ([`Loaded::read_back`]), and the song is not ready until it has.
//!
//! A live stream keeps one connection open and a window that moves with the reader ([`Loader::live`]);
//! ICY `StreamTitle`s are taken out of the bytes and said once the reader passes them
//! ([`Loader::announced`]).

use std::collections::VecDeque;
use std::fs::File;
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Context, Poll, Waker};
use std::thread::Thread;
use nori_time::{Duration, Instant};

use nori_player::pipeline::Patience;
use nori_player::queue::PlaybackError;
use parking_lot::{Condvar, Mutex};
use symphonia::core::io::MediaSource;

use crate::arriving::{Listening, Written, WAKE};
use crate::fragment::Entry;
use crate::span::{self, Missing, Span};
use crate::store::Writer;
use crate::Clock;

/// A short source cannot match a header. An I/O error still fails the open.
pub(crate) fn read_header(source: &mut dyn Read, mut buf: &mut [u8]) -> io::Result<bool> {
    while !buf.is_empty() {
        match source.read(buf) {
            Ok(0) => return Ok(false),
            Ok(n) => buf = &mut buf[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Makes the stream cache entry a loader writes into, on the loader's thread (it may wait for the
/// fetching ahead to hand the song over, `Store::writer_for_player`). A partly written entry is continued.
pub type Keep = Box<dyn FnOnce() -> Option<Writer> + Send>;

/// A response body: its offset in the resource (0 when the server ignores ranges), the resource's
/// length when known, and the bytes.
pub struct Body {
    pub start: u64,
    pub len: Option<u64>,
    pub reader: Box<dyn Read + Send>,
}

/// Why [`ByteSource::open`] gave no body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// Nothing at or after `from` (HTTP 416, or a rangeless answer shorter than `from`); `len` from
    /// `Content-Range: bytes */N` if given. Not a failure: how a transcode's real end is learned when
    /// its promised length was an estimate (Navidrome's `estimateContentLength`).
    PastEnd { len: Option<u64> },
    /// The server answered with this error status (retried as [`RETRIES`] and [`ANSWERED_RETRIES`] say; not
    /// the network's failure).
    Status(u16),
    /// Unreachable now (retried).
    Failed(String),
    /// The provider answered that it will not serve the song, and why: not the network's failure, and
    /// not retried.
    Refused(String),
    /// The server refuses the profile's login: no song of it plays until it is signed in again. Not retried.
    SignIn,
    /// The song's provider refuses to play it to a listener who is signed in already. Not retried.
    Blocked,
    /// The server refuses the right login while the account is locked for wrong ones from another device: asked
    /// again every [`LOCKED_REST`], which is no failure.
    Locked,
    /// No answer or next byte within [`Waits::stall_ms`]. Fails a song whose first bytes never come;
    /// a body that stalls half way is asked again from where it stopped.
    TimedOut,
    /// The source refused the song and another way to it is left ([`ResolveStream::refused`]): no
    /// failure of the song's. Before any of its bytes came the loader opens that way at once; after,
    /// the song opens again from scratch, as another source's bytes need not go on from these.
    ///
    /// [`ResolveStream::refused`]: nori_core::providers::ResolveStream::refused
    Moved,
}

impl OpenError {
    /// The source would not serve the song (a client error status, or an answer in place of audio), as
    /// against the network or the server failing.
    pub fn refusal(&self) -> bool {
        matches!(self, OpenError::Status(400..=499) | OpenError::Refused(_))
    }

    pub(crate) fn unavailable(&self) -> bool {
        matches!(self, OpenError::Failed(_) | OpenError::TimedOut | OpenError::Status(500..=599))
    }

    pub fn stream_response() -> Self {
        Self::Refused("The server returned an API response in place of audio".into())
    }
}

/// Where an HTTP answer to a request for a song from byte `from` starts in the song, and the song's
/// length: from its `status`, its `Content-Range` (`range`) and its `Content-Length` (`length`). A 206
/// whose range cannot be read (a browser hides it on another origin's answer, as on Navidrome's share
/// addresses) starts at the byte asked for.
pub fn answer_span(from: u64, status: u16, range: Option<&str>, length: Option<u64>) -> Result<(u64, Option<u64>), OpenError> {
    match status {
        200 => Ok((0, length)),
        206 => Ok(range.and_then(content_range).unwrap_or((from, length.map(|l| from + l)))),
        416 => Err(OpenError::PastEnd { len: range.and_then(|r| r.strip_prefix("bytes */")).and_then(|n| n.parse().ok()) }),
        status => Err(OpenError::Status(status)),
    }
}

/// `bytes 100-199/5000` as its first byte and the whole length (None for `*`).
fn content_range(range: &str) -> Option<(u64, Option<u64>)> {
    let (span, len) = range.strip_prefix("bytes ")?.split_once('/')?;
    let start = span.split_once('-')?.0.parse().ok()?;
    Some((start, len.parse().ok()))
}

impl From<String> for OpenError {
    fn from(why: String) -> OpenError {
        OpenError::Failed(why)
    }
}

impl From<&str> for OpenError {
    fn from(why: &str) -> OpenError {
        OpenError::Failed(why.to_string())
    }
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::PastEnd { len: Some(l) } => write!(f, "past the end, which is at byte {l}"),
            OpenError::PastEnd { len: None } => f.write_str("past the end"),
            OpenError::Status(status) => write!(f, "HTTP {status}"),
            OpenError::Failed(why) | OpenError::Refused(why) => f.write_str(why),
            OpenError::SignIn => f.write_str("The server refuses the login"),
            OpenError::Blocked => f.write_str("The provider refuses to play it though signed in"),
            OpenError::Locked => f.write_str("The server has the account locked for a moment"),
            OpenError::TimedOut => f.write_str("The audio stream timed out"),
            OpenError::Moved => f.write_str("The song's source refused it; another is left"),
        }
    }
}

// ---- requests called off ----

/// Time limits of a song's fetch ([`crate::Clock::waits`]), on its [`Fetching`]'s clock but for a reader's.
/// A read's limit is set only here: outside, a `Waits` is [`Waits::default`] or a test clock's (`testing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waits {
    /// A request with no answer, or no next byte, for this long is called off ([`OpenError::TimedOut`]).
    /// Well under `read_ms`, so a server that never answers fails as the network's failure.
    pub stall_ms: u64,
    /// A dropped connection is tried again after twice this, doubled for each retry after it.
    pub retry_ms: u64,
    /// A read waiting this long of real time for bytes fails; None: it waits until they come or the song
    /// fails (a test's clock, which cannot see real time).
    pub(crate) read_ms: Option<u64>,
}

impl Default for Waits {
    fn default() -> Self {
        Waits { stall_ms: 20_000, retry_ms: 500, read_ms: Some(30_000) }
    }
}

/// Cancels a running request from another thread: its song was let go, it stalled, or newer requests
/// crowded it out ([`MAX_ASKING`]). The client's HTTP stack registers [`Cancel::on_cancel`] or polls
/// [`Cancel::cancelled`]. One per loader, reset for each request ([`Cancel::begin`]).
#[derive(Clone)]
pub struct Cancel(Arc<Mutex<CallState>>);

/// Why a request was called off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Off {
    Asked,
    Stalled,
}

struct CallState {
    /// The song was let go: every request of it is off.
    closed: bool,
    request: Request,
    /// The stall watch holds it.
    watched: bool,
    stall_ms: u64,
    /// Until the first body bytes arrive, a download is ready to play instead.
    local_fallback: bool,
    /// Whose watch calls it off when it stalls, and counts it among the requests asking; none for a
    /// request only cancelled by hand.
    fetching: Weak<Fetching>,
}

/// The loader's last request.
enum Request {
    Idle,
    /// Running: how the client cancels it, and when it is called off unless it moves first.
    Asking { hook: Option<Box<dyn FnOnce() + Send>>, deadline: Option<Instant> },
    /// Called off, and why.
    Off(Off),
}

impl Default for Cancel {
    fn default() -> Self {
        Cancel::of(Weak::new(), Waits::default().stall_ms)
    }
}

enum Progress {
    Start,
    Headers,
    Body,
}

/// Maximum initial wait when the track can also play from disk.
const FALLBACK_MS: u64 = 2_000;

impl Cancel {
    /// A request only cancelled by hand.
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// A request of `fetching`'s, called off after `ms` without an answer or a byte.
    pub(crate) fn stalling_after(fetching: &Arc<Fetching>, ms: u64) -> Cancel {
        Cancel::of(Arc::downgrade(fetching), ms)
    }

    fn of(fetching: Weak<Fetching>, stall_ms: u64) -> Cancel {
        let s = CallState { closed: false, request: Request::Idle, watched: false, stall_ms, local_fallback: false, fetching };
        Cancel(Arc::new(Mutex::new(s)))
    }

    fn fetching(&self) -> Option<Arc<Fetching>> {
        self.0.lock().fetching.upgrade()
    }

    /// Whether the request is off (for an HTTP stack that polls).
    pub fn cancelled(&self) -> bool {
        let s = self.0.lock();
        s.closed || matches!(s.request, Request::Off(_))
    }

    /// Whether it was called off for stalling.
    pub fn timed_out(&self) -> bool {
        matches!(self.0.lock().request, Request::Off(Off::Stalled))
    }

    /// Registers how to cancel the running request; runs it at once if already off. Replaces the last.
    pub fn on_cancel(&self, off: impl FnOnce() + Send + 'static) {
        let mut s = self.0.lock();
        let deadline = match s.request {
            _ if s.closed => None,
            Request::Off(_) => None,
            Request::Idle => Some(None),
            Request::Asking { deadline, .. } => Some(deadline),
        };
        match deadline {
            Some(deadline) => s.request = Request::Asking { hook: Some(Box::new(off)), deadline },
            None => {
                drop(s);
                off();
            }
        }
    }

    /// A prefetched request may already be waiting when its download becomes available.
    fn local_fallback(&self) {
        let mut s = self.0.lock();
        s.local_fallback = true;
        let Some(fetching) = s.fetching.upgrade() else { return };
        let limit = fetching.now() + Duration::from_millis(FALLBACK_MS);
        if let Request::Asking { deadline: Some(at), .. } = &mut s.request {
            if *at > limit {
                *at = limit;
                drop(s);
                let mut watch = fetching.watch.lock();
                watch.changed = true;
                fetching.watch_cv.notify_all();
            }
        }
    }

    /// A new request begins: clears the last one's cancellation (not a closed song) and arms the stall.
    pub(crate) fn begin(&self) {
        self.stalls(Progress::Start);
    }

    /// Clear a seek's cancellation for the new range. Pushed requests use the platform's stall timer.
    fn resume_pushed(&self) {
        let mut s = self.0.lock();
        if !s.closed && matches!(s.request, Request::Off(Off::Asked)) {
            s.request = Request::Idle;
        }
    }

    /// Arm the deadline and clear cancellation atomically when starting a new request.
    fn stalls(&self, progress: Progress) {
        let mut s = self.0.lock();
        let anew = matches!(progress, Progress::Start);
        if matches!(progress, Progress::Body) {
            s.local_fallback = false;
        }
        let fetching = s.fetching.upgrade();
        let timeout = if s.local_fallback { s.stall_ms.min(FALLBACK_MS) } else { s.stall_ms };
        let initial = s.local_fallback;
        let at = fetching.as_ref().map_or_else(Instant::now, |f| f.now()) + Duration::from_millis(timeout);
        match &mut s.request {
            Request::Asking { deadline, .. } if !anew => {
                // Receiving headers alone should not extend the initial wait for playable bytes.
                *deadline = Some(if initial { deadline.map_or(at, |d| d.min(at)) } else { at });
            }
            // Called off already: nothing more to stall.
            Request::Off(_) if !anew => {}
            _ => s.request = Request::Asking { hook: None, deadline: Some(at) },
        }
        if !s.watched {
            let Some(fetching) = fetching else { return };
            s.watched = true;
            drop(s);
            fetching.watch(Arc::downgrade(&self.0));
        }
    }

    /// Nothing is asked of the request for now: it may not stall meanwhile.
    fn rests(&self) {
        if let Request::Asking { deadline, .. } = &mut self.0.lock().request {
            *deadline = None;
        }
    }

    /// The request is over (its body dropped).
    pub(crate) fn end(&self) {
        let mut s = self.0.lock();
        if let Request::Asking { .. } = s.request {
            s.request = Request::Idle;
        }
    }

    /// Cancels the running request.
    pub(crate) fn call_off(&self, stalled: bool) {
        let hook = {
            let mut s = self.0.lock();
            let why = if stalled { Off::Stalled } else { Off::Asked };
            match std::mem::replace(&mut s.request, Request::Off(why)) {
                Request::Asking { hook, .. } => hook,
                Request::Idle => None,
                Request::Off(was) => {
                    s.request = Request::Off(if stalled { why } else { was });
                    None
                }
            }
        };
        if let Some(h) = hook {
            h();
        }
    }

    /// Cancels this and every later request sharing the handle.
    pub fn close(&self) {
        self.0.lock().closed = true;
        self.call_off(false);
    }

    pub(crate) fn closed(&self) -> bool {
        self.0.lock().closed
    }
}

/// One owner's song fetches (an engine's loaders, a fetch-ahead): the watch that calls off stalled
/// requests, on one sleeping thread alive only while a request has a deadline; the requests waiting for
/// an answer, by source ([`MAX_ASKING`]); the loaders alive, for the memory report ([`Fetching::held`]);
/// and the clock their arrival rates are measured on, told when a loader's thread takes bytes in.
#[derive(Default)]
pub struct Fetching {
    watch: Mutex<Watch>,
    watch_cv: Condvar,
    /// The requests waiting for an answer, oldest first, by the source they go to.
    asking: Mutex<Vec<(usize, Cancel)>>,
    alive: Mutex<Vec<Weak<Loaded>>>,
    /// The engine's clock, from `epoch` on ([`Fetching::timed`]); the machine's without one.
    clock: Option<(Instant, Box<dyn Told>)>,
}

/// What the loaders tell the engine's clock: [`Clock`] without its generic methods.
trait Told: Send + Sync {
    fn now_us(&self) -> i64;
    fn loading(&self, working: bool);
    fn let_loaders_run(&self);
    fn wake(&self, engine: &Thread);
    fn rest_until(&self, at_us: i64) -> bool;
}

impl<C: Clock + Sync> Told for C {
    fn now_us(&self) -> i64 {
        Clock::now_us(self)
    }

    fn loading(&self, working: bool) {
        Clock::loading(self, working)
    }

    fn let_loaders_run(&self) {
        Clock::let_loaders_run(self)
    }

    fn wake(&self, engine: &Thread) {
        Clock::wake(self, engine)
    }

    fn rest_until(&self, at_us: i64) -> bool {
        Clock::rest_until(self, at_us)
    }
}

/// Requests with a stall deadline, and whether the thread that cancels stalled ones runs.
#[derive(Default)]
struct Watch {
    changed: bool,
    calls: Vec<Weak<Mutex<CallState>>>,
    running: bool,
}

/// Requests to one [`ByteSource`] waiting for an answer at once. A server that never answers must not
/// take every request the client's HTTP stack lets run to it (OkHttp's per-host cap): past this many the
/// oldest still waiting is called off, the newest being the one wanted. Each source keeps under its own
/// cap (the fetch-ahead asks once at a time, so the player's and its stay within OkHttp's five per host).
const MAX_ASKING: usize = 4;

/// What the loaders hold, for the perf report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    /// Loaders alive.
    pub songs: u32,
    /// Bytes allocated for them.
    pub bytes: u64,
    /// Of them, those reading from disk.
    pub on_disk: u32,
}

impl Fetching {
    /// Fetches on the engine's `clock` (which a test moves): their arrival rates are measured on it, and it
    /// is told when their loaders take bytes in.
    pub fn timed<C: Clock + Sync>(clock: C) -> Fetching {
        // Windows' `Instant` can't go below its start, which a clock counting from boot read a moment later would.
        let now = Instant::now();
        let epoch = now.checked_sub(Duration::from_micros(clock.now_us().max(0) as u64)).unwrap_or(now);
        Fetching { clock: Some((epoch, Box::new(clock))), ..Fetching::default() }
    }

    fn loading(&self, working: bool) {
        if let Some((_, c)) = &self.clock {
            c.loading(working);
        }
    }

    /// Before the engine looks at what a loader holds.
    fn look(&self) {
        if let Some((_, c)) = &self.clock {
            c.let_loaders_run();
        }
    }

    /// Wakes the engine through its clock, which a test's clock waits on.
    pub(crate) fn wake(&self, engine: &Thread) {
        match &self.clock {
            Some((_, c)) => c.wake(engine),
            None => engine.unpark(),
        }
    }

    fn now(&self) -> Instant {
        match &self.clock {
            Some((epoch, c)) => *epoch + Duration::from_micros(c.now_us().max(0) as u64),
            None => Instant::now(),
        }
    }

    /// Rests `d` on the engine's clock when it keeps its own time ([`Clock::rest_until`]); false otherwise.
    pub(crate) fn rest(&self, d: Duration) -> bool {
        self.rest_until(self.now() + d)
    }

    /// Rests until `at` on the engine's clock when it keeps its own time; false otherwise.
    fn rest_until(&self, at: Instant) -> bool {
        self.clock.as_ref().is_some_and(|(epoch, c)| c.rest_until(at.saturating_duration_since(*epoch).as_micros() as i64))
    }

    fn watch(self: &Arc<Self>, call: Weak<Mutex<CallState>>) {
        let mut w = self.watch.lock();
        w.calls.push(call);
        w.changed = true;
        if w.running {
            self.watch_cv.notify_all();
            return;
        }
        w.running = true;
        drop(w);
        let fetching = self.clone();
        // Loading while it runs: a test's clock moves on only once the watch rests on it.
        self.loading(true);
        let watching = move || {
            fetching.watching();
            fetching.loading(false);
        };
        if std::thread::Builder::new().name("nori-stall".into()).spawn(watching).is_err() {
            self.watch.lock().running = false;
            self.loading(false);
        }
    }

    fn watching(&self) {
        let mut w = self.watch.lock();
        loop {
            let now = self.now();
            let mut due = Vec::new();
            let mut next: Option<Instant> = None;
            w.changed = false;
            w.calls.retain(|c| {
                let Some(c) = c.upgrade() else { return false };
                let mut s = c.lock();
                match s.request {
                    Request::Asking { deadline: Some(at), .. } if at <= now => {
                        due.push(c.clone());
                        s.watched = false;
                        false
                    }
                    Request::Asking { deadline: Some(at), .. } => {
                        next = Some(next.map_or(at, |n| n.min(at)));
                        true
                    }
                    _ => {
                        s.watched = false;
                        false
                    }
                }
            });
            if !due.is_empty() {
                drop(w);
                for c in due {
                    Cancel(c).call_off(true);
                }
                w = self.watch.lock();
                continue;
            }
            match next {
                Some(at) => {
                    // Recheck after releasing the lock: a new request with a local fallback
                    // can have a shorter deadline even though it started later.
                    drop(w);
                    let rested = self.rest_until(at);
                    w = self.watch.lock();
                    if !rested && !w.changed {
                        self.watch_cv.wait_for(&mut w, at.saturating_duration_since(self.now()));
                    }
                }
                None => {
                    w.running = false;
                    return;
                }
            }
        }
    }

    /// `cancel`'s request to `source` is about to be made: it counts until [`Fetching::answered`], and the
    /// oldest waiting on the same source is called off when there are too many.
    fn asking(&self, source: usize, cancel: &Cancel) {
        let crowded = {
            let mut a = self.asking.lock();
            a.retain(|(_, c)| !c.cancelled());
            a.push((source, cancel.clone()));
            let same = a.iter().filter(|(s, _)| *s == source).count();
            (same > MAX_ASKING).then(|| a.iter().position(|(s, _)| *s == source).map(|k| a.remove(k).1)).flatten()
        };
        if let Some(c) = crowded {
            c.call_off(false);
        }
    }

    fn answered(&self, cancel: &Cancel) {
        self.asking.lock().retain(|(_, c)| !Arc::ptr_eq(&c.0, &cancel.0));
    }

    fn alive(&self, loaded: &Arc<Loaded>) {
        let mut all = self.alive.lock();
        all.retain(|w| w.strong_count() > 0);
        all.push(Arc::downgrade(loaded));
    }

    /// What every loader alive holds now.
    pub fn held(&self) -> Held {
        let all: Vec<Arc<Loaded>> = self.alive.lock().iter().filter_map(Weak::upgrade).collect();
        let mut h = Held::default();
        for l in all {
            let s = l.state.lock();
            h.songs += 1;
            h.bytes += s.data.allocated() as u64 + s.pieces.iter().map(|p| p.allocated() as u64).sum::<u64>();
            h.on_disk += s.disk.is_some() as u32;
        }
        h
    }
}

/// Opens `url` from `from` through `source` (cache `key` if it keeps what it reads) as `cancel`'s
/// request, watched for stalls and crowding while it opens and while its body is read.
pub(crate) fn open_watched(source: &dyn ByteSource, url: &str, key: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
    if cancel.closed() {
        return Err("the song is no longer wanted".into());
    }
    cancel.begin();
    let fetching = cancel.fetching();
    if let Some(f) = &fetching {
        f.asking(source as *const dyn ByteSource as *const () as usize, cancel);
    }
    let opened = source.open_cancellable(url, key, from, cancel);
    if let Some(f) = &fetching {
        f.answered(cancel);
    }
    let stalled = cancel.timed_out();
    match opened {
        Ok(mut b) if !cancel.cancelled() => {
            cancel.stalls(Progress::Headers);
            b.reader = Box::new(Watched { inner: b.reader, cancel: cancel.clone() });
            Ok(b)
        }
        Ok(_) if stalled => Err(OpenError::TimedOut),
        Ok(_) => Err("called off".into()),
        // Cancelled for stalling, whatever error the client made of it.
        Err(OpenError::Failed(_)) if stalled => Err(OpenError::TimedOut),
        Err(e) => {
            cancel.end();
            Err(e)
        }
    }
}

/// Opens the live stream at `url` as `cancel`'s request, watched for stalls as [`open_watched`]'s, but
/// only while a read waits: a station is read no further than what is wanted ahead, its body kept open.
fn open_live_watched(source: &dyn ByteSource, url: &str, cancel: &Cancel) -> Result<(Body, Option<usize>), String> {
    if cancel.closed() {
        return Err("the station is no longer wanted".into());
    }
    cancel.begin();
    let opened = source.open_live(url, cancel);
    let stalled = cancel.timed_out();
    match opened {
        Ok((mut b, every)) if !cancel.cancelled() => {
            cancel.rests();
            b.reader = Box::new(LiveWatched { inner: b.reader, cancel: cancel.clone() });
            Ok((b, every))
        }
        _ if stalled => Err(OpenError::TimedOut.to_string()),
        Ok(_) => Err("called off".into()),
        Err(e) => {
            cancel.end();
            Err(e)
        }
    }
}

/// A live stream's body under watch ([`open_live_watched`]).
struct LiveWatched {
    inner: Box<dyn Read + Send>,
    cancel: Cancel,
}

impl Read for LiveWatched {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.cancel.stalls(Progress::Headers);
        let got = self.inner.read(buf);
        self.cancel.rests();
        match got {
            Err(_) if self.cancel.timed_out() => Err(io::Error::new(io::ErrorKind::TimedOut, OpenError::TimedOut.to_string())),
            got => got,
        }
    }
}

impl Drop for LiveWatched {
    fn drop(&mut self) {
        self.cancel.end();
    }
}

/// A body under watch: each read re-arms the stall; the end disarms it.
struct Watched {
    inner: Box<dyn Read + Send>,
    cancel: Cancel,
}

impl Read for Watched {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let got = self.inner.read(buf);
        match &got {
            Ok(0) => self.cancel.end(),
            Ok(_) => self.cancel.stalls(Progress::Body),
            Err(_) if self.cancel.timed_out() => return Err(io::Error::new(io::ErrorKind::TimedOut, OpenError::TimedOut.to_string())),
            Err(_) => {}
        }
        got
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.cancel.end();
    }
}

/// The client's HTTP for audio: GET `url` from byte `from` (a `Range` request), blocking on the loader's
/// thread. A range at or past the end is [`OpenError::PastEnd`].
pub trait ByteSource: Send + Sync {
    fn open(&self, url: &str, from: u64) -> Result<Body, OpenError>;

    /// [`ByteSource::open`] that `cancel` can abort, cached under `key` by a client whose HTTP stack caches
    /// (media3 on Android): the client should hook [`Cancel::on_cancel`] so a hung request frees its
    /// connection and dispatcher slot. By default the request is neither cancellable nor cached.
    fn open_cancellable(&self, url: &str, _key: Option<&str>, from: u64, _cancel: &Cancel) -> Result<Body, OpenError> {
        self.open(url, from)
    }

    /// [`ByteSource::open_cancellable`] of bytes `from` up to `end` (exclusive) alone, a `Range` with an
    /// end: for a server that sends a longer range no faster than it plays (YouTube's). By default the
    /// rest is asked for, and the reader stops at `end`.
    fn open_part(&self, url: &str, key: Option<&str>, from: u64, _end: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        self.open_cancellable(url, key, from, cancel)
    }

    /// `url` from byte `from`, outside any cache the client keeps (a stream's segment, a URL of its own).
    fn open_plain(&self, url: &str, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
        self.open_cancellable(url, None, from, cancel)
    }

    /// A live stream with `Icy-MetaData: 1`: the body and the answer's `icy-metaint`, if any.
    /// `cancel` can abort it, as [`ByteSource::open_cancellable`]'s.
    fn open_live(&self, url: &str, _cancel: &Cancel) -> Result<(Body, Option<usize>), String> {
        self.open(url, 0).map(|b| (b, None)).map_err(|e| e.to_string())
    }

    /// Whether `url` is asked for from its start only and read forward to where it is wanted: its server
    /// answers a request for part of it with that part labeled as the whole file (octo-fiesta in front of
    /// Navidrome), so no `Range` is ever sent for it.
    fn whole(&self, _url: &str) -> bool {
        false
    }

    /// Where the stream of `url`, bytes `held` of which are at hand, is entered to hear `ms` without
    /// reading all that lies before: a stream in segments (HLS), whose bytes are only counted as they are
    /// read. A segment whose byte isn't known starts at a multiple of [`APART`]. None to read it as any
    /// stream.
    fn enter(&self, _url: &str, _ms: i64, _held: std::ops::Range<u64>) -> Option<Entry> {
        None
    }

    /// Whether the device has no network at all now to reach `url`'s server by, as against that server being out
    /// of reach: a download that failed then waits for the network instead of failing. Asked of the system, nothing is sent. False where
    /// the platform can't tell, or never says that the network came back.
    fn network_gone(&self, _url: &str) -> bool {
        false
    }

    /// Drops the copy of `url` the client's own cache holds (media3's on Android); true if one went.
    fn forget(&self, _url: &str) -> bool {
        false
    }

    /// The files, in order, in which the client's own cache (media3's on Android) holds all of `url`;
    /// None when it does not. Asked once a song has arrived whole, to read it from there.
    fn files(&self, _url: &str) -> Option<Vec<PathBuf>> {
        None
    }

    /// The file the client's own cache writes `url` (cache `key`) into as it is read through here, if it can be read
    /// meanwhile. Asked now and then while a song arrives, to measure it from there and to keep little of it in memory.
    fn written(&self, _url: &str, _key: Option<&str>) -> Option<crate::arriving::Written> {
        None
    }

    /// Takes a loader's fetching to run on the platform's own events, where nothing may block (the
    /// web's fetch). Given back, the loader reads [`ByteSource::open`]'s bodies on a thread of its own.
    fn push(&self, fill: Filling) -> Option<Filling> {
        Some(fill)
    }

    /// [`ByteSource::push`] for a live stream.
    fn push_live(&self, tuning: Tuning) -> Option<Tuning> {
        Some(tuning)
    }

    #[cfg(feature = "core")]
    fn peer_song(&self, _url: &str) -> Option<nori_core::remote::PeerSong> {
        None
    }

    /// The URL a pushed loader asks for `url` at now ([`Filling::at`]): `url` itself unless a provider
    /// resolves it.
    fn resolve(&self, url: &str) -> Result<String, OpenError> {
        Ok(url.to_string())
    }

    /// The URL `url` resolved to was refused: the next [`ByteSource::resolve`] asks anew. True when
    /// another way to the song is left to ask for at once.
    fn refused(&self, _url: &str) -> bool {
        false
    }

    /// A pushed open failed before an answer. Keep normal retries unless another route is ready.
    fn unavailable(&self, _url: &str) -> bool {
        false
    }

    /// `e`, a song the server of `url` refused, as that server means it: [`OpenError::SignIn`] or
    /// [`OpenError::Locked`] when it is for the profile's login, asked of it.
    fn meant<'a>(&'a self, _url: &'a str, e: OpenError) -> Pin<Box<dyn Future<Output = OpenError> + Send + 'a>> {
        Box::pin(std::future::ready(e))
    }
}

/// Bytes from a multiple of this on are a stream read from a segment on ([`ByteSource::enter`]): counted
/// from there, they follow none of the song's others and never make it whole.
pub const APART: u64 = 1 << 40;

/// Fill up to `high` bytes ahead of the reader, start again below `low`, hold at most `cap`
/// (from `nori_player::transport::load_control`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub low: u64,
    pub high: u64,
    pub cap: u64,
}

/// Bytes per ms assumed when unknown (320 kbps, erring towards fetching more).
const BYTES_PER_MS_GUESS: u64 = 40;
/// Read size: as much as makes a song ready ([`READY`]), so a burst is a few large reads.
pub(crate) const CHUNK: usize = 256 * 1024;
/// A reader this far past what is loaded has seeked: fetch from there. Once the running burst's rate and
/// a request's answer are known, a reader further than the burst brings in that time ([`State::reach`]),
/// but no nearer than [`NEAR`].
const FAR: u64 = 1024 * 1024;
const NEAR: u64 = 64 * 1024;
/// Bytes ahead that make a song ready to read without waiting.
pub(crate) const READY: u64 = 256 * 1024;
/// A song is ready sooner when the rate it arrives at keeps ahead of the music ([`arrives_in_time`]):
/// with up to this much of it at hand, and at least [`START_BYTES`] for its header and first packets.
const START_MS: f64 = 1_000.0;
const START_BYTES: u64 = 16 * 1024;
/// The rate is known once a burst has brought bytes for this long.
const RATE_MS: f64 = 250.0;
/// The rest is counted as arriving this much slower than measured.
const RATE_MARGIN: f64 = 1.25;

/// Whether a song read as it arrives can be played from now without running dry: `ahead` bytes at
/// hand (at least `reserve_ms` of music and [`START_BYTES`]), and the music at hand and still to come
/// (`rest` bytes) lasts as long as the rest takes to arrive at `rate`, with [`RATE_MARGIN`]. `per_ms`:
/// the song's bytes per ms of music; `rate`: bytes per ms arriving.
fn arrives_in_time(ahead: u64, rest: u64, per_ms: f64, rate: f64, reserve_ms: f64) -> bool {
    if per_ms <= 0.0 || rate <= 0.0 || ahead < ((per_ms * reserve_ms) as u64).max(START_BYTES) {
        return false;
    }
    (ahead + rest) as f64 / per_ms >= rest as f64 / rate * RATE_MARGIN
}
/// A dropped connection is tried again this many times before the song counts as failed, as is a server
/// answering with an error that may pass ([`passes`]) for a song read on past its start or opened with
/// [`Patience::Full`]: over 1 + 2 + 4 seconds.
const RETRIES: u32 = 3;
/// Any other error status is asked again this many times: once, for a provider's address resolved anew
/// or a gateway restarting. The server was reached, so waiting longer only keeps the player buffering.
const ANSWERED_RETRIES: u32 = 1;

/// A song whose account is locked ([`OpenError::Locked`]) is asked for again after this, at most
/// [`LOCKED_TRIES`] times: Navidrome's lock lasts 20 s.
pub(crate) const LOCKED_REST: Duration = Duration::from_secs(1);
pub(crate) const LOCKED_TRIES: u32 = 25;

/// An error status that may pass by itself: the server or a gateway in front of it failing, or asking
/// the client to slow down. A 401 does not: the same credentials are sent again.
fn passes(status: u16) -> bool {
    status >= 500 || matches!(status, 408 | 429)
}
/// A live stream is ready with this much: two seconds at 128 kbps.
const LIVE_READY: u64 = 32 * 1024;
/// Live read size, below [`LIVE_READY`]: a reader that fills the whole buffer (Android's) returns as
/// the station sends, in real time.
const LIVE_CHUNK: usize = 16 * 1024;
/// A live stream keeps this much behind the reader (for the demuxer) and at most this much ahead
/// (reached only while paused; the connection then waits in the socket).
const LIVE_BEHIND: u64 = 256 * 1024;
const LIVE_AHEAD: u64 = 2 * 1024 * 1024;

impl Window {
    /// The window for a song of `duration_ms` and `len` bytes (either may be unknown), from
    /// `load_control` (min ms, max ms, .., .., byte cap).
    pub fn for_song(load: [i64; 5], duration_ms: Option<i64>, len: Option<u64>) -> Window {
        let per_ms = match (duration_ms, len) {
            (Some(d), Some(l)) if d > 0 => (l / d as u64).max(1),
            _ => BYTES_PER_MS_GUESS,
        };
        let cap = load[4].max(1) as u64;
        Window { low: (load[0] as u64 * per_ms).min(cap / 2), high: (load[1] as u64 * per_ms).min(cap), cap }
    }
}

/// What came of the fetch from where it last started.
#[derive(Default)]
enum Outcome {
    /// More bytes may come.
    #[default]
    Fetching,
    /// Loaded to the end.
    Ended,
    /// Given up, and why.
    Failed(String, Failure),
}

/// Whose failure a fetch given up was.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Failure {
    Network,
    /// The server answered with an error status or a refusal.
    Server,
    /// The server refuses the profile's login.
    Login,
    /// The provider refuses the signed-in listener.
    Blocked,
    Missing,
    /// The loader itself died (panicked): the song's failure.
    Loader,
    /// The server's copy changed while it was read ([`Loader::changed`]): the bytes after are another file's.
    Changed,
}

/// How much the next demuxer read needs. Only raw frame streams can draw
/// from the startup reserve. Other containers can read a whole page at once.
#[derive(Clone, Copy, Default)]
pub(crate) enum ReadAhead {
    #[default]
    Container,
    Frame { first: bool, bytes: u64 },
}

/// Whether a cold start can seek over an embedded cover.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Ranges {
    #[default]
    Allowed,
    /// A cache writer or analysis needs every byte, or a provider starts a download on each request.
    KeepPrefix,
    /// This server must always be read from byte zero ([`ByteSource::whole`]).
    Whole,
}

#[derive(Default)]
struct State {
    ranges: Ranges,
    /// The bytes at hand without a gap, up to where more come: the window.
    data: Span,
    /// The whole song on disk, in pieces read in order, read instead of `data` (then empty).
    disk: Option<Arc<[(File, u64)]>>,
    len: Option<u64>,
    outcome: Outcome,
    /// Where the demuxer reads.
    reader_at: u64,
    /// The reader wants bytes from here, outside what is kept.
    restart: Option<u64>,
    closed: bool,
    /// The loader's thread waits for the reader ([`Next::Wait`]).
    idle: bool,
    /// The waiting engine and the read that will wake it.
    waiter: Option<(Thread, ReadAhead)>,
    /// The engine thread to wake once no more bytes come in ([`State::settled`]).
    settle_waiter: Option<Thread>,
    /// Readers blocked in a read. A count: one giving up must not leave another unwoken.
    blocked: u32,
    /// Of them, openings' threads ([`Loader::opener`]) the clock was told are not working.
    openings: Openings,
    /// Connections opened: one per burst.
    bursts: u32,
    window: Option<Window>,
    /// Bytes held at most, below the window's cap (`Loader::limit`).
    budget: Option<u64>,
    /// A live stream.
    live: bool,
    /// ICY titles not yet passed by the reader (with their byte), and the last one passed.
    titles: VecDeque<(u64, Announced)>,
    announced: Option<Announced>,
    /// Times the length turned out shorter than promised ([`Loader::shortened`]).
    shortened: u32,
    /// The song ends before this byte ([`State::not_at`]): a promised length at or past it is ignored.
    before: Option<u64>,
    /// How long its server is waited for while the song opens.
    patience: Patience,
    /// A local download exists as a fallback: fail immediately on an initial open failure instead of
    /// sleeping through network retries.
    fail_fast: bool,
    /// A provider's song (octo-fiesta's, a plugin's): its server answers once the provider gives the song,
    /// so a request that times out before any of its bytes came is the song's failure, not the network's.
    provider: bool,
    /// Some of the song's bytes came.
    came: bool,
    /// Its source changed after some of its bytes came ([`OpenError::Moved`]): nothing more is fetched,
    /// and the song opens again from scratch ([`Loader::moved`]).
    moved: bool,
    /// The first answer came, and whether it said the song's length.
    first_sized: Option<bool>,
    /// It stopped at its window's high mark, until the reader nears the low.
    full: bool,
    /// Fetched by the platform ([`ByteSource::push`]): readers never block, and it is woken through
    /// `pusher` when the next step may have changed.
    pushed: bool,
    pusher: Option<Waker>,
    /// A pushed loader's earlier windows, kept while a song opens on it and until the reader reads the
    /// window again: an opening tried again finds what the last try read, wherever it was.
    pieces: Vec<Span>,
    /// The readers, each with the byte it reads next once it read.
    readers: Vec<(u64, Option<u64>)>,
    next_reader: u64,
    back: Back,
    /// Openings under way on a pushed loader ([`Loader::opening`]).
    opening: u32,
    /// Where the reader reads an earlier window; `reader_at` is where it last read the window.
    in_piece: Option<u64>,
    /// The song's bytes per ms of music, from its length and tagged duration.
    per_ms: Option<f64>,
    /// The running burst's first bytes: when they came, and the end then (its rate is measured from
    /// there).
    burst_from: Option<(Instant, u64)>,
    /// When the request under way was asked and from which byte, and how long the last took to bring
    /// its first bytes.
    asked: Option<(Instant, u64)>,
    answer_ms: Option<f64>,
    /// Readers woken, counted as they are woken.
    #[cfg(test)]
    readers_woken: usize,
    /// The cache entry is being taken over from the fetching ahead ([`Filling::begin`]).
    begins: bool,
    /// Requests that failed so far and why the last did, for a stall report.
    failed_tries: Option<(u32, String)>,
}

/// The thread that reads bytes back from the file they are written to ([`Loaded::read_back`]).
#[derive(Default)]
struct Back {
    runs: bool,
    /// It waits until a reader comes near what is in the file alone.
    idle: bool,
    /// The earlier windows are to go: it closes their files, which the reader must not wait for.
    clears: bool,
    /// A file did not hold what it was said to: everything stays in memory from then on.
    distrusted: bool,
}

impl State {
    /// Where the readers are: the one that read last (or is to read first), then each that is there.
    fn places(&self) -> impl Iterator<Item = u64> + '_ {
        std::iter::once(self.in_piece.unwrap_or(self.reader_at)).chain(self.readers.iter().filter_map(|r| r.1))
    }

    /// The bytes at hand that `at` is among.
    fn span(&self, at: u64) -> Option<&Span> {
        if self.data.holds(at) { Some(&self.data) } else { self.piece_at(at) }
    }

    /// What to read back for a reader with less than `want` ahead of it in memory, and where that reader is.
    fn missing(&self, want: u64) -> Option<(u64, Missing)> {
        if self.disk.is_some() || self.restart.is_some() {
            return None;
        }
        self.places().find_map(|at| Some((at, self.span(at)?.missing(at, want)?)))
    }

    /// Whether `need` bytes from `at` on are in memory, or all that are at hand; if not, they are being read back.
    fn in_memory(&self, at: u64, need: u64) -> bool {
        let Some(span) = self.span(at).filter(|s| self.disk.is_none() && s.spilled()) else { return true };
        let run = span.run(at);
        run >= need || at + run >= span.end() || !(self.restart.is_some() || span.is_filed(at + run))
    }

    fn failed_try(&mut self, why: &str) {
        let n = self.failed_tries.take().map_or(0, |(n, _)| n);
        self.failed_tries = Some((n + 1, why.to_string()));
    }

    /// No more bytes come from the fetch under way: it ended or failed.
    fn done(&self) -> bool {
        !matches!(self.outcome, Outcome::Fetching)
    }

    fn error(&self) -> Option<&str> {
        match &self.outcome {
            Outcome::Failed(why, _) => Some(why),
            _ => None,
        }
    }

    fn failed(&self) -> bool {
        matches!(self.outcome, Outcome::Failed(..))
    }

    fn stopped(&self) -> bool {
        self.closed || self.failed()
    }

    /// The fetch reached the end, unless it failed before.
    fn ended(&mut self) {
        if !self.failed() {
            self.outcome = Outcome::Ended;
        }
    }

    /// The resource ends at `at`, shortening a promised length. Read from a segment on, how long it is
    /// stays unknown.
    fn ends_at(&mut self, at: u64) {
        if at >= APART {
            return;
        }
        match self.len {
            Some(l) if l <= at => {}
            Some(_) => {
                self.len = Some(at);
                self.shortened += 1;
            }
            None => self.len = Some(at),
        }
    }

    /// Whether an answer saying the song is `promised` bytes long means another file than the one read:
    /// longer than a length never found to be an estimate, or ending before bytes already held.
    fn changed_to(&self, promised: Option<u64>) -> bool {
        match (self.len, promised) {
            (Some(had), Some(l)) => (l > had && self.shortened == 0) || l < self.end(),
            _ => false,
        }
    }

    fn mark_changed(&mut self) {
        self.outcome = Outcome::Failed("its server's copy changed while it was read".into(), Failure::Changed);
    }

    /// The resource ends somewhere before `at`: drops a promised length at or past it.
    fn not_at(&mut self, at: u64) {
        self.before = Some(self.before.map_or(at, |b| b.min(at)));
        if self.len.is_some_and(|l| l >= at) {
            self.len = None;
            self.shortened += 1;
        }
    }

    /// The song's window, within the budget.
    fn window(&self, load: [i64; 5], duration_ms: Option<i64>) -> Window {
        self.within_budget(self.window.unwrap_or_else(|| Window::for_song(load, duration_ms, self.len)))
    }

    fn within_budget(&self, w: Window) -> Window {
        match self.budget {
            Some(b) if b < w.cap => Window { low: w.low.min(b / 2), high: w.high.min(b), cap: b },
            _ => w,
        }
    }

    /// A request that timed out fails the song itself ([`State::provider`]), not the network.
    fn timeout_is_the_songs(&self) -> bool {
        self.provider && !self.came && self.data.is_empty()
    }

    fn end(&self) -> u64 {
        match (&self.disk, self.len) {
            (Some(_), Some(len)) => len,
            _ => self.data.end(),
        }
    }

    /// Bytes at hand from the reader on: in the window, or in the earlier window it reads (and the window
    /// right after it).
    fn ahead(&self) -> u64 {
        self.end().saturating_sub(self.reader_at)
    }

    /// Bytes at hand from `at` on, without a gap.
    fn held_from(&self, at: u64) -> u64 {
        self.held_run(at).0 - at
    }

    /// Where the bytes at hand from `at` stop, through earlier windows that follow one another, and
    /// whether they run into the window, where more come.
    fn held_run(&self, at: u64) -> (u64, bool) {
        let mut end = at;
        loop {
            if self.in_window(end) || self.data.base == end {
                return (self.end().max(end), true);
            }
            match self.piece_at(end) {
                Some(piece) => end = piece.end(),
                None => return (end, false),
            }
        }
    }

    /// Whether a read from `at` would find its bytes at `now`: enough of them (or of a song arriving in
    /// time), all up to the end, or no more to come.
    fn ready_from(&self, at: u64, now: Instant) -> bool {
        let (end, window) = self.held_run(at);
        let held = end - at;
        self.failed() || self.closed || held >= self.ready_bytes() || self.len.is_some_and(|l| end >= l) || (held > 0 && window && (self.done() || self.in_time(held, now, false)))
    }

    /// Bytes ahead that make a read ready: [`READY`], or the window's high mark when that is less (no
    /// more is fetched ahead); a live stream, which comes no faster than it plays, needs only [`LIVE_READY`].
    fn ready_bytes(&self) -> u64 {
        if self.live {
            return LIVE_READY;
        }
        self.window.map_or(READY, |w| self.within_budget(w).high.clamp(1, READY))
    }

    /// At low bitrates the decoder can stop for bytes before it reaches the low mark.
    /// Once the connection closes, neither side would make progress in that gap.
    fn needs_refill(&self, low: u64) -> bool {
        self.ahead() < low.max(self.ready_bytes())
    }

    fn in_window(&self, at: u64) -> bool {
        at >= self.data.base && at < self.end()
    }

    /// The earlier window holding byte `at`.
    fn piece_at(&self, at: u64) -> Option<&Span> {
        self.pieces.iter().find(|p| p.holds(at))
    }

    /// The end of the earlier windows the reader reads, once within `low` of it with nothing after it at
    /// hand: where the window goes on.
    fn piece_running_out(&self, low: u64) -> Option<u64> {
        let at = self.in_piece?;
        let (end, window) = self.held_run(at);
        (!window && end - at < low.max(READY)).then_some(end)
    }

    /// Room for `n` more bytes: a little while they may go to a file, then for the burst, which is what is kept behind the
    /// reader (at least [`FAR`], what a song over its cap keeps) and `high` ahead of it, up to the song's end.
    fn reserve(&mut self, high: u64, n: usize) {
        if n > 0 && self.data.has_room(n) {
            return;
        }
        let (from, held) = self.data.tail();
        let left = self.len.map(|len| len.saturating_sub(from));
        let little = [span::LAST, span::WINDOW].into_iter().find(|most| !self.pushed && held + n <= *most);
        let most = match little {
            Some(most) => most as u64,
            None if left.is_none() => return,
            None => self.reader_at.min(self.end()).saturating_sub(from).max(FAR) + high + CHUNK as u64,
        };
        self.data.reserve((left.map_or(most, |l| l.min(most)) as usize).max(held + n));
    }

    fn at_end(&self) -> bool {
        self.done() || self.len.is_some_and(|l| self.end() >= l)
    }

    /// Every byte of the song, as long as its length says, has come: all of it is in `data`, or the
    /// window of it a song over its cap keeps.
    fn all_came(&self) -> bool {
        self.disk.is_none() && self.at_end() && !self.failed() && self.len.is_some()
    }

    /// No bytes are coming in: all are here, the fetch failed, or it holds its window's high mark until
    /// the reader nears the low.
    fn settled(&self) -> bool {
        self.at_end() || self.failed() || self.closed || self.window.is_some_and(|w| self.ahead() >= self.within_budget(w).high)
    }

    /// The first answer said the song's length ([`Loader::wait_sized`]); None until it came.
    fn sized(&self) -> Option<bool> {
        self.first_sized.or((self.failed() || self.closed || self.done()).then_some(false))
    }

    /// Whether an opening blocked on `a` goes on; one awaiting bytes looks again at every change.
    fn goes_on(&self, a: Awaits) -> bool {
        match a {
            Awaits::Whole => self.whole().is_some(),
            Awaits::Sized => self.sized().is_some(),
            Awaits::Bytes => true,
        }
    }

    /// Whether the whole song is in memory: None while it may yet be; false when it never will be
    /// (failed, or larger than one burst).
    fn whole(&self) -> Option<bool> {
        if self.failed() || self.closed {
            return Some(false);
        }
        if self.data.base == 0 && self.at_end() {
            return Some(true);
        }
        if self.window.is_some_and(|w| self.len.is_some_and(|len| len > w.high)) {
            return Some(false);
        }
        None
    }

    /// Whether a read would find its bytes at `now`.
    fn ready(&self, now: Instant, read: ReadAhead) -> bool {
        let need = match read {
            ReadAhead::Container => READY,
            ReadAhead::Frame { bytes, .. } => bytes.max(START_BYTES),
        };
        if !self.in_memory(self.in_piece.unwrap_or(self.reader_at), need) {
            return false;
        }
        if let Some(at) = self.in_piece {
            return self.ready_from(at, now);
        }
        let ahead = self.ahead();
        if self.at_end() || self.failed() || ahead >= self.ready_bytes() {
            return true;
        }
        if let ReadAhead::Frame { first, bytes } = read {
            if ahead < bytes.max(START_BYTES) {
                return false;
            }
            // Let the running decoder draw on half a rate sample while more bytes
            // arrive. Waiting for the full startup reserve before every packet would
            // leave it untouched even as the output runs dry.
            if !first && !self.live && self.per_ms.is_some_and(|p| ahead >= (p * RATE_MS / 2.0) as u64) {
                return true;
            }
        }
        self.in_time(ahead, now, matches!(read, ReadAhead::Frame { .. }))
    }

    /// The running burst's rate, bytes per ms, once it ran for [`RATE_MS`].
    fn rate(&self, now: Instant) -> Option<f64> {
        let (since, from) = self.burst_from?;
        let ms = now.saturating_duration_since(since).as_secs_f64() * 1000.0;
        (ms >= RATE_MS).then(|| self.end().saturating_sub(from) as f64 / ms)
    }

    /// Bytes past the end the running burst brings sooner than a request from further on would answer:
    /// at its rate, or before that is known at what it brought since it was asked.
    fn reach(&self, now: Instant) -> u64 {
        let so_far = || {
            let (asked, from) = self.asked.filter(|_| self.burst_from.is_some())?;
            let ms = now.saturating_duration_since(asked).as_secs_f64() * 1000.0;
            (ms > 0.0).then(|| self.end().saturating_sub(from) as f64 / ms)
        };
        match (self.rate(now).or_else(so_far), self.answer_ms) {
            (Some(rate), Some(answer)) => ((rate * answer) as u64).max(NEAR),
            _ => FAR,
        }
    }

    /// A read from `at` is outside what is kept and what the running burst brings soon: fetched from there.
    fn far(&self, at: u64, now: Instant) -> bool {
        // A server serving only whole files would send this same prefix a
        // second time. Read forward on the open body while the window can hold it.
        // What went to a file takes none of that.
        let from = if self.data.spilled() { self.end() } else { self.data.base };
        if self.ranges == Ranges::Whole && at >= from && self.window.is_some_and(|w| at - from < self.within_budget(w).cap) {
            return false;
        }
        at < self.data.base || at > self.end() + self.reach(now)
    }

    /// The song's bytes arrive fast enough to play from what is at hand ([`arrives_in_time`]).
    fn in_time(&self, ahead: u64, now: Instant, framed: bool) -> bool {
        let (false, Some(per_ms), Some(len)) = (self.live, self.per_ms, self.len) else { return false };
        let Some((since, from)) = self.burst_from else { return false };
        // Count only bytes after the first read and charge for a full sample
        // even on fast links, as if no more came until its end.
        let ms = now.saturating_duration_since(since).as_secs_f64() * 1000.0;
        let rate = self.end().saturating_sub(from) as f64 / ms.max(RATE_MS);
        // On a link keeping ahead of playback, keep enough music for another
        // request to answer or a full rate sample, whichever takes longer.
        let reserve = if framed && rate >= per_ms * RATE_MARGIN {
            self.answer_ms.unwrap_or(START_MS).clamp(RATE_MS, START_MS)
        } else {
            START_MS
        };
        arrives_in_time(ahead, len.saturating_sub(self.end()), per_ms, rate, reserve)
    }

    /// Takes the titles the reader passed; keeps the last.
    fn passed(&mut self) {
        while self.titles.front().is_some_and(|(at, _)| *at <= self.reader_at) {
            self.announced = self.titles.pop_front().map(|(_, t)| t);
        }
    }
}

/// A loader's next step ([`Filling::poll_next`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Ask for the song from this byte.
    Open(u64),
    /// Read the open body: its next bytes are the song's from this byte.
    Read(u64),
    /// Nothing until the reader moves; the open body, if any, is closed ([`Filling::open`]).
    Wait,
    /// The song was let go: its request is dropped.
    Stop,
}

/// What a loader's fetching keeps between its steps.
struct Run {
    load: [i64; 5],
    duration_ms: Option<i64>,
    /// A body is open.
    open: bool,
    /// Failures in a row.
    failures: u32,
    /// Opens in a row that found the account locked.
    locked: u32,
    /// The open body brought bytes.
    brought: bool,
    /// An entry the fetching ahead began: its start is read from disk and the rest fetched at once.
    go_on: bool,
    keep: Option<Writer>,
    taker: Option<Listening>,
    /// The source and the song's address there: its cache may write what the taker hears ([`ByteSource::written`]).
    source: (Arc<dyn ByteSource>, String),
    /// The file the bytes went to when last asked, and how many came since.
    file: Option<(Written, Arc<File>)>,
    unasked: usize,
}

impl Run {
    /// The open body is let go, ending its burst.
    fn let_go(&mut self, s: &mut State) {
        self.open = false;
        s.asked = None;
        s.burst_from = None;
    }
}

/// A rangeless answer to a request from `asked`, read from `at` up to it.
struct Skip {
    asked: u64,
    at: u64,
    len: Option<u64>,
}

/// A loader's fetching apart from its I/O: what to ask for next ([`Filling::poll_next`]) and what came of
/// it ([`Filling::opened`], [`Filling::took`]). Natively the loader's own thread runs it over
/// [`ByteSource::open`]'s blocking bodies; a platform where nothing may block (the web) takes it in
/// [`ByteSource::push`] and runs it on its own events.
pub struct Filling {
    loaded: Arc<Loaded>,
    run: Run,
    url: String,
    /// The cache entry and the taker, made at the first step.
    start: Option<(Option<Keep>, Option<Listening>)>,
    skipping: Option<Skip>,
    /// The byte wanted when the open asked for the start instead.
    rewound: Option<u64>,
    /// What resolves `url` at each open, for a pushed loader of a provider's address.
    resolving: Option<Arc<dyn ByteSource>>,
}

impl Filling {
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Pushed, its address resolves with `by` at each open ([`Filling::at`]).
    pub fn resolved_by(self, by: Option<Arc<dyn ByteSource>>) -> Filling {
        Filling { resolving: by, ..self }
    }

    #[cfg(feature = "core")]
    pub fn peer_song(&self, url: &str) -> Option<nori_core::remote::PeerSong> {
        self.resolving.as_ref()?.peer_song(url)
    }

    /// The URL to ask for at [`Next::Open`].
    pub fn at(&self) -> Result<String, OpenError> {
        match &self.resolving {
            Some(by) => by.resolve(&self.url),
            None => Ok(self.url.clone()),
        }
    }

    /// `e`, a pushed open's failure, as its server means it: a song refused for the login is
    /// [`OpenError::SignIn`] or [`OpenError::Locked`]. Asked before [`Filling::opened`].
    pub async fn meant(&self, e: OpenError) -> OpenError {
        match &self.resolving {
            Some(by) if e.refusal() => by.meant(&self.url, e).await,
            _ => e,
        }
    }

    /// The body is still wanted; once not, the platform drops it.
    pub fn open(&self) -> bool {
        self.run.open || self.skipping.is_some()
    }

    /// The next step; pending until it may have changed, when `cx`'s waker is woken.
    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Next> {
        self.begin();
        let loaded = self.loaded.clone();
        let mut s = loaded.state.lock();
        if s.restart.is_some() && loaded.cancel.cancelled() {
            // The abandoned request may have been reading forward from the start.
            self.rewound = None;
            self.skipping = None;
        }
        match self.next_locked(&mut s) {
            Next::Wait => {
                s.pusher = Some(cx.waker().clone());
                Poll::Pending
            }
            next => Poll::Ready(next),
        }
    }

    /// The answer to [`Next::Open`] from `from`: where its body starts and the song's length, or why there
    /// is none. Rest this long before the next step, if any.
    pub fn opened(&mut self, from: u64, answer: Result<(u64, Option<u64>), OpenError>) -> Option<Duration> {
        let answer = match (answer, &self.resolving) {
            (Err(e), Some(by)) if e.refusal() && by.refused(&self.url) => Err(OpenError::Moved),
            (Err(e), Some(by)) if e.unavailable() && by.unavailable(&self.url) => Err(OpenError::Moved),
            (answer, _) => answer,
        };
        let from = self.rewound.take().unwrap_or(from);
        match answer {
            // A rangeless answer: read forward to `from`.
            Ok((start, len)) if start < from => {
                self.skipping = Some(Skip { asked: from, at: start, len });
                None
            }
            Ok((_, len)) => self.loaded.opened(&mut self.run, from, Ok(len)),
            Err(e) => self.loaded.opened(&mut self.run, from, Err(e)),
        }
    }

    /// What reading the body at [`Next::Read`]'s `from` brought: bytes, nothing at its end, or why it
    /// broke. Rest this long before the next step, if any.
    pub fn took(&mut self, from: u64, got: Result<&[u8], String>) -> Option<Duration> {
        let Some(k) = &mut self.skipping else { return self.loaded.took(&mut self.run, from, got) };
        let asked = k.asked;
        match got {
            // Ended before the byte asked for.
            Ok([]) => {
                let len = k.at;
                self.skipping = None;
                self.loaded.opened(&mut self.run, asked, Err(OpenError::PastEnd { len: Some(len) }))
            }
            Ok(bytes) => {
                let n = bytes.len().min((asked - k.at) as usize);
                k.at += n as u64;
                if k.at < asked {
                    return None;
                }
                let len = k.len.filter(|&l| l >= asked);
                self.skipping = None;
                let rest = self.loaded.opened(&mut self.run, asked, Ok(len));
                match &bytes[n..] {
                    [] => rest,
                    more => self.loaded.took(&mut self.run, asked, Ok(more)),
                }
            }
            Err(e) => {
                self.skipping = None;
                let e = if self.loaded.cancel.timed_out() { OpenError::TimedOut } else { OpenError::Failed(e) };
                self.loaded.opened(&mut self.run, asked, Err(e))
            }
        }
    }

    /// The cancellation of the running request: a platform hooks it to abort its request
    /// ([`Cancel::on_cancel`]).
    pub fn cancel(&self) -> &Cancel {
        &self.loaded.cancel
    }

    /// Makes the cache entry and the taker; an entry the fetching ahead began is read back from disk.
    fn begin(&mut self) {
        let Some((keep, taker)) = self.start.take() else { return };
        self.run.taker = taker;
        if let Some(keep) = keep {
            self.loaded.state.lock().begins = true;
            self.run.keep = keep();
            self.loaded.state.lock().begins = false;
        }
        let Some(k) = self.run.keep.as_mut().filter(|k| k.written() > 0) else { return };
        self.run.go_on = true;
        let all = k.written();
        let Ok(file) = k.read_back() else {
            self.run.keep = None;
            return;
        };
        let (mut chunk, mut at) = (vec![0u8; CHUNK], 0);
        while at < all {
            // What came before a read that fails is the song's all the same: the rest is asked for from there.
            let Ok(n @ 1..) = read_at(&file, &mut chunk, at) else {
                self.run.keep = None;
                return;
            };
            let bytes = &chunk[..n.min((all - at) as usize)];
            {
                let mut s = self.loaded.state.lock();
                s.reserve(all - at, bytes.len());
                s.data.push(bytes);
                self.loaded.wake(&mut s);
            }
            at += bytes.len() as u64;
            self.loaded.kept(&mut self.run, bytes);
        }
    }

    fn next_locked(&mut self, s: &mut State) -> Next {
        match &self.skipping {
            Some(_) if s.closed => Next::Stop,
            Some(k) => Next::Read(k.at),
            None => match self.loaded.next(s, &mut self.run) {
                // Read forward from the start, as a server that ignores ranges is.
                Next::Open(from) if s.ranges == Ranges::Whole && from > 0 => {
                    self.rewound = Some(from);
                    Next::Open(0)
                }
                next => next,
            },
        }
    }
}

/// A live stream's fetching apart from its I/O, as [`Filling`] is a song's: one connection held open and
/// a window that moves with the reader. A dropped connection is opened again (the stream goes on where
/// the station is now, whatever byte its [`Next::Open`] names); one that cannot be is the end.
pub struct Tuning {
    loaded: Arc<Loaded>,
    url: String,
    /// The open connection's announcements, taken out of its bytes; None while none is open.
    icy: Option<Icy>,
    /// Failures in a row.
    failures: u32,
    /// Bytes the open connection has given: one that gave [`LIVE_AHEAD`] plays on, and its close is not
    /// a failure.
    fed: u64,
    /// What resolves `url` at each open, for a pushed loader of a provider's address.
    resolving: Option<Arc<dyn ByteSource>>,
}

impl Tuning {
    /// Pushed, its address resolves with `by` at each open ([`Tuning::at`]).
    pub fn resolved_by(self, by: Option<Arc<dyn ByteSource>>) -> Tuning {
        Tuning { resolving: by, ..self }
    }

    /// The URL to ask for at [`Next::Open`].
    pub fn at(&self) -> Result<String, OpenError> {
        match &self.resolving {
            Some(by) => by.resolve(&self.url),
            None => Ok(self.url.clone()),
        }
    }

    /// The station was let go or failed, even if a request is still opening.
    pub fn stopped(&self) -> bool {
        self.loaded.state.lock().stopped()
    }

    /// Lets the platform interrupt a pending connection or read when the listener leaves.
    pub fn cancel(&self) -> &Cancel {
        &self.loaded.cancel
    }

    /// A connection is open. False during setup and between connections.
    pub fn open(&self) -> bool {
        self.icy.is_some()
    }

    /// The next step; pending until it may have changed, when `cx`'s waker is woken. The connection
    /// stays open meanwhile: it waits in the socket.
    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Next> {
        let loaded = self.loaded.clone();
        let mut s = loaded.state.lock();
        match self.next_locked(&mut s) {
            Next::Wait => {
                s.pusher = Some(cx.waker().clone());
                Poll::Pending
            }
            next => Poll::Ready(next),
        }
    }

    fn next_locked(&mut self, s: &mut State) -> Next {
        if s.stopped() {
            self.icy = None;
            return Next::Stop;
        }
        if self.icy.is_some() && s.ahead() >= LIVE_AHEAD {
            return Next::Wait;
        }
        let keep_from = s.reader_at.saturating_sub(LIVE_BEHIND);
        // A pushed loader's opening tries again from the start.
        if keep_from > s.data.base && !(s.pushed && s.opening > 0) {
            s.data.drop_before(keep_from);
        }
        if self.icy.is_some() { Next::Read(s.end()) } else { Next::Open(s.end()) }
    }

    /// The station's answer: its `icy-metaint` where it sends announcements, or why there is none. Rest
    /// this long before the next step, if any.
    pub fn opened(&mut self, answer: Result<Option<usize>, String>) -> Option<Duration> {
        match answer {
            Ok(every) => {
                self.loaded.state.lock().bursts += 1;
                (self.icy, self.fed) = (Some(Icy::new(every)), 0);
                None
            }
            Err(e) => self.failed(e),
        }
    }

    /// What reading the connection brought: bytes, nothing at its end, or why it broke. Rest this long
    /// before the next step, if any.
    pub fn took(&mut self, got: Result<&[u8], String>) -> Option<Duration> {
        let icy = self.icy.as_mut()?;
        let why = match got {
            Ok(bytes) if !bytes.is_empty() => {
                self.fed += bytes.len() as u64;
                if self.fed >= LIVE_AHEAD {
                    self.failures = 0;
                }
                let mut s = self.loaded.state.lock();
                let s = &mut *s;
                icy.split(bytes, |part| match part {
                    Aired::Music(m) => s.data.push(m),
                    Aired::Title(t) => s.titles.push_back((s.data.end(), t)),
                });
                self.loaded.wake(s);
                return None;
            }
            Ok(_) => "the station closed the connection".to_string(),
            Err(e) => e,
        };
        // Closed or broken: connected again; one that gave too little to play on counts as a failure.
        self.icy = None;
        if self.fed >= LIVE_AHEAD { None } else { self.failed(why) }
    }

    /// One more failure in a row to get bytes from the station: ends the stream once they pass `RETRIES`,
    /// otherwise the rest before the next try.
    fn failed(&mut self, why: String) -> Option<Duration> {
        self.failures += 1;
        if self.failures > RETRIES {
            let mut s = self.loaded.state.lock();
            s.outcome = Outcome::Failed(why, Failure::Network);
            self.loaded.wake(&mut s);
            return None;
        }
        Some(self.loaded.resting(self.failures))
    }
}

/// An opening's thread as the clock counts it ([`Loader::opener`]).
pub(crate) struct Opener(Arc<Fetching>);

impl Drop for Opener {
    fn drop(&mut self) {
        self.0.loading(false);
    }
}

/// What an opening's thread blocks on.
#[derive(Clone, Copy)]
enum Awaits {
    Whole,
    Sized,
    Bytes,
}

/// Openings' threads blocked, by what they await, which the clock was told are not working. Each is
/// counted back once: by the change that lets those blocked go on, or by itself when it wakes without one.
#[derive(Default)]
struct Openings {
    blocked: [u32; 3],
    /// Changes that let those blocked on each go on, so far.
    changes: [u64; 3],
}

impl Openings {
    /// One blocks on `a`; what it hands [`Openings::woke`].
    fn block(&mut self, a: Awaits) -> u64 {
        self.blocked[a as usize] += 1;
        self.changes[a as usize]
    }

    /// A change lets those blocked on `a` go on: how many to count back.
    fn go_on(&mut self, a: Awaits) -> u32 {
        self.changes[a as usize] += 1;
        std::mem::take(&mut self.blocked[a as usize])
    }

    /// One that blocked on `a` when `seen` changes had come woke: whether it counts itself back, no
    /// change having counted it.
    fn woke(&mut self, a: Awaits, seen: u64) -> bool {
        let uncounted = self.changes[a as usize] == seen;
        if uncounted {
            self.blocked[a as usize] -= 1;
        }
        uncounted
    }
}

/// One song's bytes, shared by its loader thread and readers.
struct Loaded {
    state: Mutex<State>,
    /// Readers blocked on the song wait on this.
    readers: Condvar,
    /// The loader's thread waits on this; a reader asking for its bytes wakes only it.
    fetch: Condvar,
    /// The thread that reads back ([`Back`]) waits on this.
    back: Condvar,
    /// Its running request, cancelled when the song is let go.
    cancel: Cancel,
    retry_ms: u64,
    /// How long a read waits for bytes ([`Waits::read_ms`]).
    read_timeout: Option<Duration>,
    /// Whose watch its requests are under, and whose clock times their arrival.
    fetching: Arc<Fetching>,
}

/// A song being loaded from `url` of a source; dropping the last handle stops the loader and frees its
/// memory.
pub struct Loader(Arc<Loaded>, Arc<dyn ByteSource>, String);

impl Loader {
    /// Starts loading `url` on a thread of its own, writing into `keep` if given.
    pub fn start(source: Arc<dyn ByteSource>, url: String, load: [i64; 5], duration_ms: Option<i64>, keep: Option<Writer>) -> Arc<Loader> {
        Loader::start_within(&Arc::default(), source, url, load, duration_ms, keep.map(|w| Box::new(move || Some(w)) as Keep), None, None, Waits::default(), Patience::Full, false)
    }

    /// [`Loader::start`] among `fetching`'s, with a `budget` (`Loader::limit`), a lazily made cache entry,
    /// a `taker` fed every byte in order from the first (AutoMix's measuring, `crate::arriving`; a seek
    /// drops it), and its server waited for as `patience` says.
    #[allow(clippy::too_many_arguments)]
    pub fn start_within(fetching: &Arc<Fetching>, source: Arc<dyn ByteSource>, url: String, load: [i64; 5], duration_ms: Option<i64>, keep: Option<Keep>, budget: Option<u64>, taker: Option<Listening>, waits: Waits, patience: Patience, provider: bool) -> Arc<Loader> {
        Loader::start_with(fetching, source, url, load, duration_ms, keep, budget, taker, waits, patience, provider, false)
    }

    /// [`Loader::start_within`], with `fail_fast` set before the loader thread starts (so a song with
    /// a local download fallback gives up on an unreachable server without backoff retries).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_with(fetching: &Arc<Fetching>, source: Arc<dyn ByteSource>, url: String, load: [i64; 5], duration_ms: Option<i64>, keep: Option<Keep>, budget: Option<u64>, taker: Option<Listening>, waits: Waits, patience: Patience, provider: bool, fail_fast: bool) -> Arc<Loader> {
        let ranges = if source.whole(&url) {
            Ranges::Whole
        } else if provider || keep.is_some() || taker.is_some() {
            Ranges::KeepPrefix
        } else {
            Ranges::Allowed
        };
        let loaded = Arc::new(Loaded::new(fetching, State { ranges, budget, pushed: true, patience, fail_fast, provider, ..State::default() }, waits));
        fetching.alive(&loaded);
        let run = Run { load, duration_ms, open: false, failures: 0, locked: 0, brought: false, go_on: false, keep: None, taker: None, source: (source.clone(), url.clone()), file: None, unasked: WAKE };
        let fill = Filling { loaded: loaded.clone(), run, url: url.clone(), start: Some((keep, taker)), skipping: None, rewound: None, resolving: None };
        if let Some(fill) = source.push(fill) {
            loaded.state.lock().pushed = false;
            let (l, from) = (loaded.clone(), source.clone());
            fetching.loading(true);
            let spawned = std::thread::Builder::new()
                .name("nori-load".into())
                .spawn(move || {
                    // A panicking loader fails its song rather than leaving readers waiting.
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l.run(fill, &*from))).is_err() {
                        l.gave_up("the song's loader failed");
                    }
                    l.ended();
                });
            if let Err(e) = spawned {
                loaded.gave_up(&format!("no thread to load the song on: {e}"));
                loaded.ended();
            }
        }
        Arc::new(Loader(loaded, source, url))
    }

    /// Bytes are still on their way: wanted, not failed, not complete, its source not changed.
    pub fn fetching(&self) -> bool {
        self.0.fetching.look();
        let s = self.0.state.lock();
        !s.closed && !s.failed() && !s.at_end() && !s.moved
    }

    /// Its source changed after some of its bytes came ([`OpenError::Moved`]): the song is to open again
    /// from scratch, its bytes and cache entry dropped.
    pub fn moved(&self) -> bool {
        self.0.state.lock().moved
    }

    /// A live stream at `url` among `fetching`'s, loaded while held.
    pub fn live(fetching: &Arc<Fetching>, source: Arc<dyn ByteSource>, url: String, waits: Waits) -> Arc<Loader> {
        let loaded = Arc::new(Loaded::new(fetching, State { live: true, pushed: true, ..State::default() }, waits));
        fetching.alive(&loaded);
        let tuning = Tuning {
            loaded: loaded.clone(),
            url: url.clone(),
            icy: None,
            failures: 0,
            fed: 0,
            resolving: None,
        };
        if let Some(tuning) = source.push_live(tuning) {
            loaded.state.lock().pushed = false;
            let (l, from) = (loaded.clone(), source.clone());
            fetching.loading(true);
            let spawned = std::thread::Builder::new().name("nori-live".into()).spawn(move || {
                l.run_live(tuning, &*from);
                l.ended();
            });
            if let Err(e) = spawned {
                loaded.gave_up(&format!("no thread to load the station on: {e}"));
                loaded.ended();
            }
        }
        Arc::new(Loader(loaded, source, url))
    }

    /// The latest ICY title the reader reached, once.
    pub fn announced(&self) -> Option<Announced> {
        let mut s = self.0.state.lock();
        s.passed();
        s.announced.take()
    }

    /// Its state in words, for a stall report.
    pub fn words(&self) -> String {
        let s = self.0.state.lock();
        let len = s.len.map_or("?".to_string(), |l| l.to_string());
        let mut w = format!("{}..{} of {len} bytes, reader at {}", s.data.base, s.end(), s.reader_at);
        if s.disk.is_some() {
            w.push_str(", read from the disk");
        }
        if s.disk.is_none() && s.data.spilled() {
            w.push_str(&format!(", {} of them in memory", s.data.in_memory()));
        }
        if s.done() {
            w.push_str(", loaded to its end");
        }
        if let Some(at) = s.restart {
            w.push_str(&format!(", wanted from {at}"));
        }
        if s.blocked > 0 {
            w.push_str(&format!(", {} readers blocked", s.blocked));
        }
        if s.waiter.is_some() {
            w.push_str(", the engine waits on it");
        }
        if !s.ready(self.0.now(), s.waiter.as_ref().map_or(ReadAhead::Container, |w| w.1)) {
            w.push_str(", not ready");
        }
        if let Some(e) = s.error() {
            w.push_str(&format!(", gave up: {e}"));
        }
        if s.closed {
            w.push_str(", closed");
        }
        w.push_str(&format!(", {} bursts", s.bursts));
        if s.begins {
            w.push_str(", its cache entry not handed over yet");
        }
        if let Some((n, why)) = &s.failed_tries {
            w.push_str(&format!(", {n} failed tries, the last: {why}"));
        }
        w
    }

    /// Connections opened: one per burst.
    pub fn bursts(&self) -> u32 {
        self.0.state.lock().bursts
    }

    /// Bytes held in memory.
    pub fn held(&self) -> usize {
        self.0.state.lock().data.in_memory()
    }

    /// Bytes it will hold in memory once its burst is in (capped); 0 once read from disk.
    pub fn holding(&self) -> u64 {
        let s = self.0.state.lock();
        if s.disk.is_some() {
            return 0;
        }
        if s.data.spilled() {
            return (span::WINDOW + span::LAST) as u64;
        }
        let cap = s.window.map_or(u64::MAX, |w| w.cap).min(s.budget.unwrap_or(u64::MAX));
        s.len.map_or(s.data.in_memory() as u64, |l| l.saturating_sub(s.data.base)).min(cap)
    }

    /// Holds at most `bytes` (None: its window's cap). A song fetched ahead gets what the playing one
    /// leaves; opened to play, it gets the whole cap.
    pub fn limit(&self, bytes: Option<u64>) {
        let mut s = self.0.state.lock();
        if s.budget != bytes {
            s.budget = bytes;
            self.0.stir(&mut s);
        }
    }

    /// Where the song is entered to hear `ms` ([`ByteSource::enter`]), unless all of it is here.
    pub(crate) fn enter(&self, ms: i64) -> Option<Entry> {
        let (held, len) = {
            let s = self.0.state.lock();
            if s.disk.is_some() || (s.data.base == 0 && s.at_end()) {
                return None;
            }
            (s.data.base..s.end(), s.len)
        };
        // A length known ends the song: nothing is read past it.
        self.1.enter(&self.2, ms, held).filter(|e| len.is_none() || e.at < APART)
    }

    /// Its server is waited for as `patience` says from now: the song is opened again.
    pub fn wait_for_server(&self, patience: Patience) {
        self.0.state.lock().patience = patience;
    }

    /// Fails without backoff retries if the initial request cannot reach the server (used when a
    /// local download fallback is ready on disk).
    pub fn fail_fast(&self) {
        let mut state = self.0.state.lock();
        if !state.came && !state.fail_fast {
            state.fail_fast = true;
            self.0.cancel.local_fallback();
        }
    }

    /// No bytes are coming in: all are here, the fetch failed, or it holds its window's high mark until
    /// the reader nears the low.
    /// [`State::settled`]; if not, `engine` is woken once it is.
    pub(crate) fn settled_or_wake(&self, engine: &Thread) -> bool {
        self.0.fetching.look();
        let mut s = self.0.state.lock();
        if s.settled() {
            return true;
        }
        s.settle_waiter = Some(engine.clone());
        false
    }

    /// No bytes are coming in, for good or until the reader nears the end of those that are here.
    pub(crate) fn at_rest(&self) -> bool {
        self.0.fetching.look();
        let s = self.0.state.lock();
        (s.full || s.settled()) && !s.failed()
    }

    /// A second reader over the bytes at hand, which neither moves what is fetched nor waits, and whether it was asked for
    /// others.
    pub(crate) fn held_reader(self: &Arc<Self>) -> (HeldReader, Arc<AtomicBool>) {
        let missed = Arc::new(AtomicBool::new(false));
        (HeldReader { loaded: self.0.clone(), kept: Some(self.clone()), pos: 0, missed: missed.clone() }, missed)
    }

    /// The whole song is at hand, in memory or on disk.
    pub fn complete(&self) -> bool {
        self.0.fetching.look();
        let s = self.0.state.lock();
        (s.data.base == 0 || s.disk.is_some()) && s.at_end() && !s.failed()
    }

    /// Some of the bytes at hand are read back by the loader's thread as a reader comes to them: whoever must not wait for
    /// that opens the song on another thread.
    pub(crate) fn reads_back(&self) -> bool {
        let s = self.0.state.lock();
        s.disk.is_none() && s.data.spilled()
    }

    /// An opening's thread starts: the clock counts it as taking bytes in while it is not blocked on them,
    /// until the [`Opener`] is dropped.
    pub(crate) fn opener(&self) -> Opener {
        self.0.fetching.loading(true);
        Opener(self.0.fetching.clone())
    }

    /// Wakes `engine` through the clock.
    pub(crate) fn wake(&self, engine: &Thread) {
        self.0.fetching.wake(engine);
    }

    /// Blocks an opening's thread until the whole song is in memory. False when it never will be
    /// (failed, or larger than one burst).
    pub(crate) fn wait_whole(&self) -> bool {
        let l = &*self.0;
        let mut s = l.state.lock();
        loop {
            if let Some(whole) = s.whole() {
                return whole;
            }
            l.wait_reader(&mut s, None, Some(Awaits::Whole));
        }
    }

    /// Blocks an opening's thread until the first answer; whether it said the song's length (a whole
    /// file, where a transcode made as it is sent says none).
    pub(crate) fn wait_sized(&self) -> bool {
        let l = &*self.0;
        let mut s = l.state.lock();
        loop {
            if let Some(sized) = s.sized() {
                return sized;
            }
            l.wait_reader(&mut s, None, Some(Awaits::Sized));
        }
    }

    /// [`Loader::wait_sized`] without waiting: None until the first answer or the fetch's end, when
    /// `engine` is woken once the song is ready.
    pub(crate) fn sized_or_wake(&self, engine: &Thread) -> Option<bool> {
        self.0.fetching.look();
        let mut s = self.0.state.lock();
        let sized = s.sized();
        if sized.is_none() {
            s.waiter = Some((engine.clone(), ReadAhead::Container));
        }
        sized
    }

    /// [`Loader::wait_whole`] without waiting: None until known, when `engine` is woken.
    pub(crate) fn whole_or_wake(&self, engine: &Thread) -> Option<bool> {
        self.0.fetching.look();
        let mut s = self.0.state.lock();
        let whole = s.whole();
        if whole.is_none() {
            s.waiter = Some((engine.clone(), ReadAhead::Container));
        }
        whole
    }

    /// Whether a read from `at` would find its bytes; if not, `engine` is woken when the loader is ready.
    pub(crate) fn ready_from_or_wake(&self, at: u64, engine: &Thread) -> bool {
        self.0.fetching.look();
        let mut s = self.0.state.lock();
        if s.ready_from(at, self.0.now()) {
            return true;
        }
        s.waiter = Some((engine.clone(), ReadAhead::Container));
        false
    }


    /// A song opening on a pushed loader waits to read from `at`: the window goes on where the bytes
    /// held from there stop, whatever its tries read since.
    pub(crate) fn want_from(&self, at: u64) {
        let mut s = self.0.state.lock();
        if s.ready_from(at, self.0.now()) {
            return;
        }
        let gap = at + s.held_from(at);
        if s.far(gap, self.0.now()) {
            s.restart = Some(gap);
        }
        (s.reader_at, s.in_piece) = (gap, None);
        self.0.stir(&mut s);
    }

    pub(crate) fn can_skip_tag(&self) -> bool {
        self.0.state.lock().ranges == Ranges::Allowed
    }

    /// The platform fetches it ([`ByteSource::push`]): nothing reading it may block.
    pub(crate) fn pushed(&self) -> bool {
        self.0.state.lock().pushed
    }

    /// A song opens on a pushed loader (`on`), or is open or let go: while any opens, what it read is
    /// kept wherever the window moves.
    pub(crate) fn opening(&self, on: bool) {
        let mut s = self.0.state.lock();
        if on {
            s.opening += 1;
        } else {
            s.opening = s.opening.saturating_sub(1);
        }
    }

    /// The source's cache held a copy cut short: it drops it ([`ByteSource::forget`]) and the song is
    /// fetched again from its start. False when the source had no copy to drop.
    pub(crate) fn refetch(&self) -> bool {
        if !self.1.forget(&self.2) {
            return false;
        }
        let mut s = self.0.state.lock();
        (s.restart, s.len, s.disk, s.window, s.before) = (Some(0), None, None, None, None);
        self.0.stir(&mut s);
        true
    }

    /// Times the length turned out shorter than promised: a demuxer re-reads the end when this moves.
    pub fn shortened(&self) -> u32 {
        self.0.state.lock().shortened
    }

    /// The server's copy of the song changed while it was read (its file replaced by a tagged copy, say):
    /// what is held belongs to the old one, and the song is opened again from scratch.
    pub fn changed(&self) -> bool {
        matches!(self.0.state.lock().outcome, Outcome::Failed(_, Failure::Changed))
    }

    /// The length in bytes, if known.
    pub fn length(&self) -> Option<u64> {
        self.0.state.lock().len
    }

    /// Why the loader gave up, if it did.
    pub fn error(&self) -> Option<String> {
        self.0.state.lock().error().map(str::to_owned)
    }

    /// What stopped the loader, with the diagnostic it recorded.
    pub(crate) fn playback_failure(&self) -> Option<(PlaybackError, String)> {
        let s = self.0.state.lock();
        let Outcome::Failed(why, by) = &s.outcome else { return None };
        let kind = match by {
            Failure::Network => PlaybackError::Network,
            Failure::Missing => PlaybackError::MissingFile,
            Failure::Login => PlaybackError::SignIn,
            Failure::Blocked => PlaybackError::Blocked,
            Failure::Server | Failure::Loader | Failure::Changed => PlaybackError::Source,
        };
        Some((kind, why.clone()))
    }

    /// Whether a read would not block; if not, `engine` is woken when it would not.
    pub(crate) fn ready_or_wake(&self, engine: &Thread, read: ReadAhead) -> bool {
        self.0.fetching.look();
        let mut s = self.0.state.lock();
        if s.ready(self.0.now(), read) {
            return true;
        }
        s.waiter = Some((engine.clone(), read));
        // Reading an earlier window, the window may have to go on after it.
        if s.in_piece.is_some() {
            self.0.stir(&mut s);
        }
        false
    }

    pub fn reader(self: &Arc<Self>) -> LoadedReader {
        self.new_reader(None, None)
    }

    /// A reader for a try at opening a song on a pushed loader: its reads fail from the first that finds
    /// no bytes, noted in `tried`, until it is [`Tried::Open`].
    pub(crate) fn trying_reader(self: &Arc<Self>, tried: Arc<Mutex<Tried>>) -> LoadedReader {
        self.new_reader(None, Some(tried))
    }

    /// An opening's reader ([`Loader::opener`]), which fails once `stop` is set, for an opening nobody
    /// wants any more (it would otherwise keep moving the fetch against the wanted reader).
    pub(crate) fn reader_until(self: &Arc<Self>, stop: Arc<AtomicBool>) -> LoadedReader {
        self.new_reader(Some(stop), None)
    }

    fn new_reader(self: &Arc<Self>, stop: Option<Arc<AtomicBool>>, trying: Option<Arc<Mutex<Tried>>>) -> LoadedReader {
        let mut s = self.0.state.lock();
        s.next_reader += 1;
        let id = s.next_reader;
        s.readers.push((id, None));
        LoadedReader { loader: self.clone(), id, pos: 0, stop, trying }
    }

    /// Wakes blocked readers to check `stop`.
    pub(crate) fn nudge(&self) {
        self.0.notify(&mut self.0.state.lock());
    }

    /// Blocks until `n` readers wait for bytes (a reader that blocks signals the loader's condvar).
    #[cfg(test)]
    pub(crate) fn wait_blocked(&self, n: u32) {
        let until = Instant::now() + nori_testdir::STUCK;
        let mut s = self.0.state.lock();
        while s.blocked < n {
            assert!(!self.0.fetch.wait_until(&mut s, until).timed_out() || s.blocked >= n, "{} readers wait, not {n}", s.blocked);
        }
    }
}

impl Loader {
    /// The song's bytes for someone beside the player, whose reads the loader does not follow; None until all are here.
    pub(crate) fn beside(&self) -> Option<Box<dyn MediaSource>> {
        let s = self.0.state.lock();
        (s.whole() == Some(true) && s.disk.is_none()).then(|| Box::new(HeldReader { loaded: self.0.clone(), kept: None, pos: 0, missed: Arc::default() }) as _)
    }
}

impl Drop for Loader {
    /// Stops the loader and cancels its request at once.
    fn drop(&mut self) {
        let mut s = self.0.state.lock();
        s.closed = true;
        self.0.stir(&mut s);
        self.0.call_back(&mut s);
        drop(s);
        self.0.cancel.close();
    }
}

impl Loaded {
    fn new(fetching: &Arc<Fetching>, state: State, waits: Waits) -> Loaded {
        let cancel = Cancel::stalling_after(fetching, waits.stall_ms);
        if state.fail_fast {
            cancel.local_fallback();
        }
        Loaded { state: Mutex::new(state), readers: Condvar::new(), fetch: Condvar::new(), back: Condvar::new(), cancel, retry_ms: waits.retry_ms, read_timeout: waits.read_ms.map(Duration::from_millis), fetching: fetching.clone() }
    }

    fn now(&self) -> Instant {
        self.fetching.now()
    }

    /// The rest before the retry after `failures` failures in a row: 2, 4, 8 times `retry_ms`.
    fn resting(&self, failures: u32) -> Duration {
        Duration::from_millis(self.retry_ms << failures)
    }

    /// Waits `d` before a retry; false once the song is let go.
    fn rest(&self, d: Duration) -> bool {
        if self.fetching.rest(d) {
            return !self.state.lock().closed;
        }
        let until = Instant::now() + d;
        let mut s = self.state.lock();
        while !s.closed && !self.fetch.wait_for(&mut s, until.saturating_duration_since(Instant::now())).timed_out() {}
        !s.closed
    }

    /// Something that moves the fetching changed: wakes the loader's thread, or the platform pushing.
    fn stir(&self, s: &mut State) {
        self.working(s);
        self.fetch.notify_all();
        if let Some(w) = s.pusher.take() {
            w.wake();
        }
    }

    /// The loader's thread takes bytes in again (or looks whether it should): the clock is told before
    /// the thread wakes.
    fn working(&self, s: &mut State) {
        if std::mem::take(&mut s.idle) {
            self.fetching.loading(true);
        }
    }

    /// Wakes every thread waiting on the song; the clock is first told of the openings among them that
    /// go on.
    fn notify(&self, s: &mut State) {
        for a in [Awaits::Whole, Awaits::Sized, Awaits::Bytes] {
            if s.goes_on(a) {
                for _ in 0..s.openings.go_on(a) {
                    self.fetching.loading(true);
                }
            }
        }
        let _woken = self.readers.notify_all();
        #[cfg(test)]
        {
            s.readers_woken += _woken;
        }
        self.fetch.notify_all();
    }

    /// Blocks a reader on the song, at most `limit`; whether that ran out. An opening's thread, blocked on
    /// what it `awaits`, is not counted by the clock meanwhile.
    fn wait_reader(&self, s: &mut parking_lot::MutexGuard<State>, limit: Option<Duration>, awaits: Option<Awaits>) -> bool {
        s.blocked += 1;
        let opening = awaits.map(|a| (a, s.openings.block(a)));
        if opening.is_some() {
            self.fetching.loading(false);
        }
        let timed_out = match limit {
            Some(d) => self.readers.wait_for(s, d).timed_out(),
            None => {
                self.readers.wait(s);
                false
            }
        };
        // Woken without being counted (the limit, or a change it does not await): counted again here.
        if opening.is_some_and(|(a, seen)| s.openings.woke(a, seen)) {
            self.fetching.loading(true);
        }
        s.blocked -= 1;
        timed_out
    }

    /// The loader's thread waits for the reader.
    fn wait_idle(&self, s: &mut parking_lot::MutexGuard<State>) {
        if !s.idle {
            s.idle = true;
            self.fetching.loading(false);
        }
        self.fetch.wait(s);
    }

    /// The next bytes of the song came and are written: the taker hears them, and what a file has of them leaves memory.
    fn kept(self: &Arc<Self>, run: &mut Run, bytes: &[u8]) {
        let (source, url) = &run.source;
        let keep = run.keep.as_ref();
        // Asking may cost a call into the platform: once for both.
        let asked = std::cell::OnceCell::new();
        let written = || asked.get_or_init(|| keep.map_or_else(|| source.written(url, None), Writer::file)).clone();
        if let Some(t) = run.taker.as_mut() {
            t.take_written(bytes, written);
        }
        run.unasked += bytes.len();
        if run.unasked < WAKE {
            return;
        }
        run.unasked = 0;
        {
            let s = self.state.lock();
            if s.pushed || s.back.distrusted || s.data.base >= APART {
                return;
            }
        }
        let Some(w) = written() else { return };
        let had = run.file.as_ref().filter(|(had, _)| (&had.path, had.from) == (&w.path, w.from)).map(|(_, f)| f.clone());
        // Opened now: it may be moved or dropped from the cache before a reader gets there.
        let new = if had.is_none() { File::open(&w.path).ok().map(Arc::new) } else { None };
        let Some(file) = had.or_else(|| new.clone()) else { return };
        // As long as it is, whatever is said: the client's cache may have failed to write, which stops nothing else.
        let len = |f: &File| f.metadata().map_or(0, |m| m.len());
        let before = run.file.as_ref().filter(|_| new.is_some()).map_or(0, |(_, f)| len(f));
        let now = len(&file);
        let mut s = self.state.lock();
        s.data.filed(w.from, now, w.late, new, before);
        run.file = Some((w, file));
        self.spill(&mut s);
    }

    /// Leaves to the files what they have and no reader is near, once there is a thread to read it back.
    fn spill(self: &Arc<Self>, s: &mut State) {
        let places: Vec<u64> = s.places().collect();
        s.data.trim(&places);
        if s.data.overflows(&places) && (s.back.runs || self.start_reading_back(s)) {
            s.data.spill(&places);
        }
        self.look_back(s);
    }

    fn start_reading_back(self: &Arc<Self>, s: &mut State) -> bool {
        let l = self.clone();
        self.fetching.loading(true);
        let run = move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l.read_back())).is_err() {
                l.state.lock().back.runs = false;
                l.gave_up("reading the song back failed");
                l.fetching.loading(false);
            }
        };
        s.back.runs = std::thread::Builder::new().name("nori-back".into()).spawn(run).is_ok();
        if !s.back.runs {
            self.fetching.loading(false);
        }
        s.back.runs
    }

    /// Wakes the thread that reads back when a reader comes near what is in the file alone.
    fn look_back(&self, s: &mut State) {
        if s.back.runs && s.back.idle && s.missing(span::LOW).is_some() {
            self.call_back(s);
        }
    }

    fn call_back(&self, s: &mut State) {
        if std::mem::take(&mut s.back.idle) {
            self.fetching.loading(true);
            self.back.notify_one();
        }
    }

    /// A thread's whole work: keeps what each reader comes to in memory, read back from the files, until the song is let go
    /// or read from the disk. Neither the thread that fetches (it waits on the network) nor a reader (it plays) can do that.
    fn read_back(&self) {
        let mut chunk = vec![0u8; span::BACK];
        let mut want = span::LOW;
        let mut s = self.state.lock();
        loop {
            if std::mem::take(&mut s.back.clears) && s.opening == 0 && s.in_piece.is_none() {
                let gone = std::mem::take(&mut s.pieces);
                parking_lot::MutexGuard::unlocked(&mut s, || drop(gone));
            }
            if s.closed || s.disk.is_some() {
                s.back.runs = false;
                self.fetching.loading(false);
                return;
            }
            let places: Vec<u64> = s.places().collect();
            s.data.trim(&places);
            s.pieces.iter_mut().for_each(|p| p.trim(&places));
            let Some((reader, m)) = s.missing(want) else {
                // Filled up: again once a reader has used half of it.
                if std::mem::replace(&mut want, span::LOW) != span::LOW {
                    continue;
                }
                s.back.idle = true;
                self.fetching.loading(false);
                while s.back.idle {
                    self.back.wait(&mut s);
                }
                continue;
            };
            want = span::AHEAD;
            let got = parking_lot::MutexGuard::unlocked(&mut s, || read_at(&m.file, &mut chunk[..m.len], m.at - m.from));
            let State { data, pieces, .. } = &mut *s;
            let spans = std::iter::once(data).chain(pieces);
            match got {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Ok(n @ 1..) => spans.for_each(|p| p.put(&m, &chunk[..n])),
                // Not in the file after all: asked of the server again, as a seek outside what is kept is.
                Ok(_) | Err(_) => {
                    spans.for_each(|p| p.lost(&m.file, m.at));
                    s.back.distrusted = true;
                    if !s.failed() {
                        self.want_again(&mut s, reader);
                    }
                }
            }
            self.wake(&mut s);
        }
    }

    /// A reader at `at` needs bytes that are not at hand: the fetching goes on from there.
    fn want_again(&self, s: &mut State, at: u64) {
        s.restart = Some(at);
        // A pushed request can be interrupted even while it waits for headers or its first byte.
        if s.burst_from.is_some() || (s.pushed && s.asked.is_some()) {
            self.cancel.call_off(false);
        }
        self.stir(s);
    }

    /// Reads the song from the source's files instead of memory when they hold exactly as many bytes as
    /// came; else the memory copy stays (the files were evicted, or a write failed).
    fn onto_disk(&self, source: &dyn ByteSource, url: &str) {
        let Some(parts) = source.files(url).and_then(|f| crate::pieces::open_all(&f).ok()) else { return };
        let mut s = self.state.lock();
        if s.all_came() && Some(parts.iter().map(|(_, len)| len).sum::<u64>()) == s.len {
            s.data.let_go();
            s.disk = Some(parts.into());
            self.call_back(&mut s);
            self.wake(&mut s);
        }
    }

    /// The loader's thread ends.
    fn ended(&self) {
        let mut s = self.state.lock();
        if !std::mem::replace(&mut s.idle, true) {
            self.fetching.loading(false);
        }
    }

    /// The fetching's next step, with the lock held. Closes `run`'s body at the high mark and the end.
    fn next(&self, s: &mut State, run: &mut Run) -> Next {
        if s.closed {
            return Next::Stop;
        }
        if s.moved {
            run.let_go(s);
            return Next::Wait;
        }
        let low = s.window(run.load, run.duration_ms).low;
        // An opening reading on its own thread asks for what it misses itself, wherever it jumps next.
        if s.restart.is_none() && (s.pushed || s.opening == 0) {
            s.restart = s.piece_running_out(low);
        }
        if let Some(at) = s.restart.take() {
            run.let_go(s);
            if s.opening > 0 && !s.data.is_empty() {
                let data = std::mem::take(&mut s.data);
                s.pieces.push(data);
            }
            // Wanted from there, whatever an opening's try read since.
            if s.pushed {
                self.cancel.resume_pushed();
                s.reader_at = at;
            }
            s.data.restart(at);
            s.outcome = Outcome::Fetching;
            // A gap: neither the cache entry nor the taker can continue.
            run.keep = None;
            run.taker = None;
            (run.file, run.unasked) = (None, WAKE);
        }
        let w = s.window(run.load, run.duration_ms);
        s.full = false;
        if s.at_end() {
            run.let_go(s);
            s.ended();
            if let (Some(k), Some(len), false) = (run.keep.take(), s.len, s.failed()) {
                // Whole in the entry (it took every byte from the first, or a gap would have dropped it): read
                // from there and drop the memory copy, all of the song or a window of one over its cap.
                if let Some(file) = k.finish_open(len) {
                    s.data.let_go();
                    s.disk = Some(Arc::new([(file, len)]));
                    self.call_back(s);
                }
            }
            if let Some(t) = run.taker.take() {
                t.end(!s.failed());
            }
            self.wake(s);
            return Next::Wait;
        }
        if (run.open && s.ahead() < w.high) || (!run.open && (run.go_on || s.needs_refill(w.low))) {
            // A whole-file request can still be catching up to a seek when
            // the budget shrinks. Only drop bytes that actually arrived.
            let keep_from = s.reader_at.min(s.end()).saturating_sub(FAR);
            if s.data.in_memory() as u64 > w.cap && keep_from > s.data.base {
                s.data.drop_before(keep_from);
            }
            if run.open {
                return Next::Read(s.end());
            }
            s.asked = Some((self.now(), s.end()));
            return Next::Open(s.end());
        }
        // At the high mark: closed until the reader nears the low mark.
        run.let_go(s);
        s.full = true;
        Next::Wait
    }

    /// A request from `from` answered: its body's length, or why there is none. The rest to take before
    /// the next step, if any.
    fn opened(&self, run: &mut Run, from: u64, answer: Result<Option<u64>, OpenError>) -> Option<Duration> {
        if answer.is_err() {
            self.state.lock().asked = None;
        }
        match answer {
            // Another way to the song: opened at once before any bytes came; after, not spliced on.
            Err(OpenError::Moved) => {
                let mut s = self.state.lock();
                // A segment's own bytes are of the playlist that is gone, whatever came.
                if s.came || from >= APART {
                    s.moved = true;
                    self.wake(&mut s);
                }
                None
            }
            Err(OpenError::Locked) if run.locked < LOCKED_TRIES && !self.cancel.closed() => {
                run.locked += 1;
                Some(LOCKED_REST)
            }
            Ok(len) => {
                run.go_on = false;
                run.brought = false;
                run.locked = 0;
                let mut s = self.state.lock();
                s.first_sized.get_or_insert(len.is_some());
                let promised = len.filter(|&l| s.before.is_none_or(|b| l < b));
                if s.changed_to(promised) {
                    run.let_go(&mut s);
                    s.mark_changed();
                    self.wake(&mut s);
                    return None;
                }
                match (s.len, promised) {
                    (None, l) => s.len = l,
                    // An earlier end than first promised: that was an estimate.
                    (Some(had), Some(l)) if l < had && l >= s.end() => s.ends_at(l),
                    _ => {}
                }
                s.window = Some(Window::for_song(run.load, run.duration_ms, s.len));
                s.per_ms = s.len.zip(run.duration_ms.filter(|&d| d > 0)).map(|(l, d)| l as f64 / d as f64);
                s.burst_from = None;
                s.bursts += 1;
                let high = s.window(run.load, run.duration_ms).high;
                if s.pushed {
                    s.reserve(high, 0);
                }
                run.open = true;
                None
            }
            // A probe or a resume can reveal the real end of a transcode.
            Err(OpenError::PastEnd { len }) => {
                let mut s = self.state.lock();
                if s.end() == from && s.restart.is_none() {
                    match len.filter(|&l| l <= from) {
                        // A seek can land past the real end. Bytes already read past it belong to another copy.
                        Some(l) if l < from && !s.data.is_empty() => s.mark_changed(),
                        Some(l) => s.ends_at(l),
                        None if !s.data.is_empty() => s.ends_at(from),
                        // Somewhere before `from`: unknown until the bytes run out.
                        None => s.not_at(from),
                    }
                    s.ended();
                    run.failures = 0;
                    run.go_on = false;
                }
                self.wake(&mut s);
                None
            }
            Err(_) if self.cancel.closed() => None,
            Err(e) => {
                run.failures += 1;
                self.state.lock().failed_try(&e.to_string());
                // A timeout or a refusal fails at once: retrying a server that never answers (octo-fiesta
                // fetching an unobtainable song), or one that said no, only keeps the player waiting. A
                // request past the start reads on a song the server gave, from the network or the cache.
                let fail_fast = from == 0 && self.state.lock().fail_fast;
                let retries = match e {
                    OpenError::TimedOut | OpenError::Refused(_) | OpenError::SignIn | OpenError::Blocked | OpenError::Locked => 0,
                    _ if fail_fast => 0,
                    OpenError::Status(status) if passes(status) && (from > 0 || self.state.lock().patience == Patience::Full) => RETRIES,
                    OpenError::Status(_) => ANSWERED_RETRIES,
                    _ => RETRIES,
                };
                if run.failures > retries {
                    let mut s = self.state.lock();
                    let by = match e {
                        OpenError::Status(404 | 410) => Failure::Missing,
                        OpenError::SignIn => Failure::Login,
                        OpenError::Blocked => Failure::Blocked,
                        OpenError::Status(_) | OpenError::Refused(_) | OpenError::Locked => Failure::Server,
                        OpenError::TimedOut if s.timeout_is_the_songs() => Failure::Server,
                        _ => Failure::Network,
                    };
                    s.outcome = Outcome::Failed(e.to_string(), by);
                    self.wake(&mut s);
                    return None;
                }
                Some(self.resting(run.failures))
            }
        }
    }

    /// The open body, read from `from`, brought `got` (empty at its end). The rest to take before the
    /// next step, if any.
    fn took(self: &Arc<Self>, run: &mut Run, from: u64, got: Result<&[u8], String>) -> Option<Duration> {
        let mut s = self.state.lock();
        let mut kept: &[u8] = &[];
        match got {
            // A clean end is the real end, whatever was promised.
            Ok([]) => {
                run.let_go(&mut s);
                if s.end() == from && s.restart.is_none() {
                    s.ended();
                    s.ends_at(from);
                }
            }
            Ok(bytes) => {
                run.failures = 0;
                run.brought = true;
                s.fail_fast = false;
                s.came = true;
                if s.end() == from && s.restart.is_none() {
                    let high = s.window(run.load, run.duration_ms).high;
                    s.reserve(high, bytes.len());
                    s.data.push(bytes);
                    kept = bytes;
                    if s.burst_from.is_none() {
                        let now = self.now();
                        if s.asked.is_some_and(|a| a.1 == from) {
                            s.answer_ms = s.asked.map(|a| now.saturating_duration_since(a.0).as_secs_f64() * 1000.0);
                        }
                        s.burst_from = Some((now, s.end()));
                    }
                }
            }
            // Broken after bytes came: fetched again from there at once. Broken before any, or stalled,
            // it is a failure, so a server that answers and then breaks or never sends gives up after a
            // few.
            Err(e) => {
                run.let_go(&mut s);
                let stalled = self.cancel.timed_out();
                s.failed_try(&e);
                if stalled || !run.brought {
                    run.failures += 1;
                    let retries = if !run.brought && s.fail_fast { 0 } else { RETRIES };
                    if stalled && s.timeout_is_the_songs() {
                        s.outcome = Outcome::Failed(OpenError::TimedOut.to_string(), Failure::Server);
                    } else if run.failures > retries {
                        s.outcome = Outcome::Failed(if stalled { OpenError::TimedOut.to_string() } else { e }, Failure::Network);
                    } else if !stalled {
                        return Some(self.resting(run.failures));
                    }
                }
            }
        }
        self.wake(&mut s);
        drop(s);
        if !kept.is_empty() {
            // Written without the lock, so the demuxer reads on.
            if run.keep.as_mut().is_some_and(|k| !k.write(from, kept)) {
                run.keep = None;
            }
            self.kept(run, kept);
        }
        None
    }

    /// The loader's thread: [`Filling`]'s steps over the source's blocking bodies.
    fn run(&self, mut fill: Filling, source: &dyn ByteSource) {
        fill.begin();
        let mut body: Option<Box<dyn Read + Send>> = None;
        let mut chunk = None;
        let mut asked_files = false;
        loop {
            let next = {
                let mut s = self.state.lock();
                loop {
                    let next = fill.next_locked(&mut s);
                    if !fill.open() {
                        body = None;
                    }
                    if next != Next::Wait {
                        self.working(&mut s);
                        break next;
                    }
                    // Asked once its body is closed, so the client's cache has written all of it.
                    let came = s.all_came();
                    if came && body.is_none() && !std::mem::replace(&mut asked_files, true) {
                        parking_lot::MutexGuard::unlocked(&mut s, || self.onto_disk(source, &fill.url));
                        continue;
                    }
                    // A complete song can idle here for minutes. Only a refetch of a bad
                    // cache entry needs the transfer buffer again.
                    if s.disk.is_some() {
                        chunk = None;
                    }
                    asked_files &= came;
                    self.wait_idle(&mut s);
                }
            };
            let rest = match next {
                Next::Open(from) => match open_watched(source, &fill.url, None, from, &self.cancel) {
                    Ok(b) => {
                        body = Some(b.reader);
                        fill.opened(from, Ok((b.start, b.len)))
                    }
                    Err(e) => fill.opened(from, Err(e)),
                },
                Next::Read(from) => {
                    let chunk = chunk.get_or_insert_with(|| vec![0u8; CHUNK]);
                    let got = body.as_mut().expect("a body is open").read(chunk);
                    fill.took(from, got.as_ref().map(|&n| &chunk[..n]).map_err(|e| e.to_string()))
                }
                Next::Wait | Next::Stop => return,
            };
            if !fill.open() {
                body = None;
            }
            if rest.is_some_and(|d| !self.rest(d)) {
                return;
            }
        }
    }

    /// A live stream's thread: [`Tuning`]'s steps over the source's blocking bodies.
    fn run_live(&self, mut tuning: Tuning, source: &dyn ByteSource) {
        let mut body: Option<Box<dyn Read + Send>> = None;
        let mut chunk = vec![0u8; LIVE_CHUNK];
        loop {
            let next = {
                let mut s = self.state.lock();
                loop {
                    let next = tuning.next_locked(&mut s);
                    if next != Next::Wait {
                        self.working(&mut s);
                        break next;
                    }
                    self.wait_idle(&mut s);
                }
            };
            let rest = match next {
                Next::Open(_) => tuning.opened(open_live_watched(source, &tuning.url, &self.cancel).map(|(b, every)| {
                    body = Some(b.reader);
                    every
                })),
                Next::Read(_) => {
                    let got = body.as_mut().expect("a body is open").read(&mut chunk);
                    tuning.took(got.as_ref().map(|&n| &chunk[..n]).map_err(|e| e.to_string()))
                }
                Next::Wait | Next::Stop => return,
            };
            if !tuning.open() {
                body = None;
            }
            if rest.is_some_and(|d| !self.rest(d)) {
                return;
            }
        }
    }

    /// The loader thread died (panicked): readers are told the song failed and the engine is woken.
    fn gave_up(&self, why: &str) {
        let mut s = self.state.lock();
        if s.at_end() {
            s.ended();
        } else {
            s.outcome = Outcome::Failed(why.to_string(), Failure::Loader);
        }
        s.restart = None;
        self.notify(&mut s);
        self.wake(&mut s);
    }

    /// Wakes blocked readers, and the waiting engine once ready.
    fn wake(&self, s: &mut State) {
        if s.blocked > 0 {
            self.notify(s);
        }
        if s.waiter.as_ref().is_some_and(|(_, read)| s.ready(self.now(), *read)) {
            if let Some((t, _)) = s.waiter.take() {
                self.fetching.wake(&t);
            }
        }
        if s.settle_waiter.is_some() && s.settled() {
            if let Some(t) = s.settle_waiter.take() {
                self.fetching.wake(&t);
            }
        }
    }
}

/// A song's bytes as a seekable stream for the demuxer; reads block until the bytes are there.
pub struct LoadedReader {
    loader: Arc<Loader>,
    /// Which of the loader's readers it is.
    id: u64,
    pos: u64,
    /// Set once nobody wants this read: an opening's reader ([`Loader::reader_until`]).
    stop: Option<Arc<AtomicBool>>,
    trying: Option<Arc<Mutex<Tried>>>,
}

/// A try at opening a song on a pushed loader ([`Loader::trying_reader`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tried {
    Reading,
    /// A read found no bytes here: every read after it fails too, so the try ends there.
    Dry(u64),
    /// Opened: read as any reader.
    Open,
}

impl Drop for LoadedReader {
    fn drop(&mut self) {
        let mut s = self.loader.0.state.lock();
        s.readers.retain(|r| r.0 != self.id);
        // What was read back for it goes.
        self.loader.0.call_back(&mut s);
    }
}

impl State {
    /// Reader `id` reads from `at` on.
    fn reads(&mut self, id: u64, at: u64) {
        if let Some(r) = self.readers.iter_mut().find(|r| r.0 == id) {
            r.1 = Some(at);
        }
    }
}

impl Read for LoadedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.trying.as_ref().is_some_and(|t| matches!(*t.lock(), Tried::Dry(_))) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let l = &*self.loader.0;
        let mut s = l.state.lock();
        loop {
            if self.stop.as_ref().is_some_and(|s| s.load(Ordering::Acquire)) {
                return Err(io::Error::other("the song is no longer wanted"));
            }
            let end = s.end();
            if let Some(parts) = s.disk.clone() {
                if self.pos >= end {
                    return Ok(0);
                }
                s.reader_at = self.pos;
                drop(s);
                let want = buf.len().min((end - self.pos) as usize);
                let n = read_parts_at(&parts, &mut buf[..want], self.pos)?;
                self.pos += n as u64;
                return Ok(n);
            }
            s.reads(self.id, self.pos);
            if let Some(n) = s.data.holds(self.pos).then(|| s.data.copy(self.pos, buf)).flatten() {
                self.pos += n as u64;
                s.reads(self.id, self.pos);
                s.reader_at = self.pos;
                s.in_piece = None;
                // Read on in the window: the earlier ones are behind.
                if s.opening == 0 && !s.pieces.is_empty() {
                    if s.back.runs {
                        s.back.clears = true;
                        l.call_back(&mut s);
                    } else {
                        s.pieces.clear();
                    }
                }
                l.look_back(&mut s);
                // Wake the loader at the same threshold it uses to start the next burst.
                if !s.at_end() && (s.window.is_some_and(|w| s.needs_refill(w.low)) || (s.live && s.ahead() < LIVE_AHEAD)) {
                    l.stir(&mut s);
                }
                return Ok(n);
            }
            if let Some(n) = s.piece_at(self.pos).filter(|_| !s.data.holds(self.pos)).and_then(|p| p.copy(self.pos, buf)) {
                self.pos += n as u64;
                s.reads(self.id, self.pos);
                s.in_piece = Some(self.pos);
                l.look_back(&mut s);
                if s.piece_running_out(s.window.map_or(READY, |w| w.low)).is_some() {
                    l.stir(&mut s);
                }
                return Ok(n);
            }
            // At hand, but not in memory: read back by the loader's thread.
            if let Some(filed) = s.span(self.pos).map(|p| p.is_filed(self.pos)) {
                if s.data.holds(self.pos) {
                    (s.reader_at, s.in_piece) = (self.pos, None);
                } else {
                    s.in_piece = Some(self.pos);
                }
                if filed {
                    l.call_back(&mut s);
                } else if s.restart.is_none() {
                    if let Some(e) = s.error() {
                        return Err(io::Error::other(e.to_owned()));
                    }
                    l.want_again(&mut s, self.pos);
                }
                if l.wait_reader(&mut s, l.read_timeout, self.stop.is_some().then_some(Awaits::Bytes)) {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "the song's bytes were not read back"));
                }
                continue;
            }
            if s.at_end() && self.pos >= end && s.restart.is_none() {
                if let Some(e) = s.error() {
                    return Err(io::Error::other(e.to_owned()));
                }
                return Ok(0);
            }
            // At or past the known end: nothing to fetch.
            if !s.live && s.len.is_some_and(|l| self.pos >= l) {
                return Ok(0);
            }
            if s.live && self.pos < s.data.base {
                return Err(io::Error::other("a live stream cannot be read again from further back"));
            }
            if !s.live && s.far(self.pos, l.now()) {
                l.want_again(&mut s, self.pos);
            }
            s.reader_at = self.pos;
            s.in_piece = None;
            l.stir(&mut s);
            if s.pushed {
                if let Some(t) = &self.trying {
                    let mut t = t.lock();
                    if *t == Tried::Reading {
                        *t = Tried::Dry(self.pos);
                    }
                }
                return Err(io::ErrorKind::WouldBlock.into());
            }
            if l.wait_reader(&mut s, l.read_timeout, self.stop.is_some().then_some(Awaits::Bytes)) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "the song's bytes did not come"));
            }
        }
    }
}

/// A song's bytes as far as its loader holds them ([`Loader::held_reader`], [`Loader::beside`]). Reads those that left memory
/// from their file itself: it is never the player's reader.
pub(crate) struct HeldReader {
    loaded: Arc<Loaded>,
    /// Without it, the bytes go once the player lets them go.
    #[expect(dead_code, reason = "held, not read")]
    kept: Option<Arc<Loader>>,
    pos: u64,
    missed: Arc<AtomicBool>,
}

impl Read for HeldReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let s = self.loaded.state.lock();
        let n = if let Some(parts) = s.disk.clone() {
            drop(s);
            read_parts_at(&parts, buf, self.pos)?
        } else if let Some(n) = (!s.closed && s.data.holds(self.pos)).then(|| s.data.copy(self.pos, buf)).flatten() {
            n
        } else if let Some(m) = (!s.closed && s.data.holds(self.pos)).then(|| s.data.in_file(self.pos, buf.len())).flatten() {
            drop(s);
            match read_at(&m.file, &mut buf[..m.len], m.at - m.from)? {
                0 if m.len > 0 => {
                    self.missed.store(true, Ordering::Release);
                    return Err(io::Error::other("the song's file is short"));
                }
                n => n,
            }
        } else if s.closed {
            return Err(io::Error::other("the song was let go"));
        } else if s.len.is_some_and(|len| self.pos >= len) || (s.at_end() && !s.failed() && self.pos >= s.end()) {
            0
        } else {
            self.missed.store(true, Ordering::Release);
            // They never come here: nobody is to wait for them.
            return Err(io::Error::other("not at hand"));
        };
        self.pos += n as u64;
        Ok(n)
    }
}

/// Reads from byte `at` of the pieces, within the piece holding it.
fn read_parts_at(parts: &[(File, u64)], buf: &mut [u8], mut at: u64) -> io::Result<usize> {
    for (file, len) in parts {
        if at < *len {
            let n = buf.len().min((len - at) as usize);
            return read_at(file, &mut buf[..n], at);
        }
        at -= len;
    }
    Ok(0)
}

/// Reads at `at` without moving a file position: several readers share one entry.
fn read_at(file: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buf, at);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buf, at);
    #[cfg(not(any(unix, windows)))]
    {
        let mut f = file;
        f.seek(SeekFrom::Start(at))?;
        f.read(buf)
    }
}

/// A part of a live stream's bytes.
enum Aired<'a> {
    Music(&'a [u8]),
    /// What it announces from here on, not said again while it repeats it.
    Title(Announced),
}

/// Takes the ICY metadata out of a live stream's bytes, however they are cut: every `every` bytes comes a
/// length byte (in units of 16) and that much of `StreamTitle='...';StreamUrl='...';`.
struct Icy {
    every: Option<usize>,
    /// Music bytes before the next metadata block.
    left: usize,
    /// The metadata block being read, and its length; None between blocks.
    block: Option<(Vec<u8>, usize)>,
    /// What the station announced last; repeated, it is not said again.
    sent: Option<Announced>,
}

impl Icy {
    fn new(every: Option<usize>) -> Icy {
        let every = every.filter(|&n| n > 0);
        Icy { every, left: every.unwrap_or(0), block: None, sent: None }
    }

    /// Hands `part` each part of `bytes`, in order.
    fn split(&mut self, mut bytes: &[u8], mut part: impl FnMut(Aired)) {
        let Some(every) = self.every else { return part(Aired::Music(bytes)) };
        while !bytes.is_empty() {
            if self.left > 0 {
                let (music, rest) = bytes.split_at(self.left.min(bytes.len()));
                self.left -= music.len();
                bytes = rest;
                part(Aired::Music(music));
                continue;
            }
            let (block, len) = match &mut self.block {
                Some(b) => (&mut b.0, b.1),
                None => {
                    let len = bytes[0] as usize * 16;
                    bytes = &bytes[1..];
                    let b = self.block.insert((Vec::with_capacity(len), len));
                    (&mut b.0, len)
                }
            };
            let (text, rest) = bytes.split_at((len - block.len()).min(bytes.len()));
            block.extend_from_slice(text);
            bytes = rest;
            if block.len() < len {
                continue;
            }
            if let Some(t) = announced(block).filter(|t| self.sent.as_ref() != Some(t)) {
                self.sent = Some(t.clone());
                part(Aired::Title(t));
            }
            (self.block, self.left) = (None, every);
        }
    }
}

/// What a live stream announces: what is on, and the address of a picture of it, where it sends one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Announced {
    pub title: String,
    pub picture: Option<String>,
}

/// What an ICY block (`StreamTitle='Artist - Song';StreamUrl='';`, NUL padded) announces. Non-UTF-8 is
/// read as Latin-1, which stations use as often. `StreamUrl` is the song's cover at some stations, and a
/// page or anything else at others: only an address that names a picture is one.
pub fn announced(text: &[u8]) -> Option<Announced> {
    let text = match std::str::from_utf8(text) {
        Ok(t) => t.to_string(),
        Err(_) => text.iter().map(|&b| b as char).collect(),
    };
    let field = |name: &str| {
        let rest = &text[text.find(name)? + name.len()..];
    // Ends at the field's closing quote; quotes inside are kept.
    let end = rest.find("';").or_else(|| rest.rfind('\'')).unwrap_or(rest.len());
        Some(rest[..end].trim_matches(char::from(0)).trim()).filter(|v| !v.is_empty())
    };
    let picture = field("StreamUrl='").filter(|url| {
        let path = url.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();
        (path.starts_with("https://") || path.starts_with("http://")) && [".jpg", ".jpeg", ".png", ".webp"].iter().any(|end| path.ends_with(end))
    });
    Some(Announced { title: field("StreamTitle='")?.into(), picture: picture.map(String::from) })
}

impl Seek for HeldReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let len = self.byte_len();
        self.pos = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(d) => len.and_then(|l| l.checked_add_signed(d)),
        }
        .ok_or_else(|| io::Error::other("no such place in the song"))?;
        Ok(self.pos)
    }
}

impl MediaSource for HeldReader {
    fn is_seekable(&self) -> bool {
        self.byte_len().is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        let s = self.loaded.state.lock();
        s.len.or_else(|| (s.whole() == Some(true)).then(|| s.end()))
    }
}

impl Seek for LoadedReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let len = self.loader.0.state.lock().len;
        self.pos = match to {
            SeekFrom::Start(p) => p,
            SeekFrom::Current(d) => self.pos.checked_add_signed(d).ok_or_else(|| io::Error::other("seek before the start"))?,
            SeekFrom::End(d) => len.ok_or_else(|| io::Error::other("length unknown"))?.checked_add_signed(d).ok_or_else(|| io::Error::other("seek before the start"))?,
        };
        Ok(self.pos)
    }
}

impl MediaSource for LoadedReader {
    fn is_seekable(&self) -> bool {
        self.loader.0.state.lock().len.is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.loader.0.state.lock().len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Still, Virtual};
    use nori_testdir::STUCK;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn an_answer_says_where_its_body_starts() {
        for (status, range, length, span) in [
            (200, None, Some(5_000), Ok((0, Some(5_000)))),
            (206, Some("bytes 1000-4999/5000"), Some(4_000), Ok((1_000, Some(5_000)))),
            (206, Some("bytes 1000-4999/*"), Some(4_000), Ok((1_000, None))),
            // A browser hid the range: the byte asked for, and the length from there.
            (206, None, Some(4_000), Ok((1_000, Some(5_000)))),
            (206, None, None, Ok((1_000, None))),
            (416, Some("bytes */900"), None, Err(OpenError::PastEnd { len: Some(900) })),
            (416, None, None, Err(OpenError::PastEnd { len: None })),
            (503, None, None, Err(OpenError::Status(503))),
        ] {
            assert_eq!(answer_span(1_000, status, range, length), span, "{status} {range:?} {length:?}");
        }
    }

    /// A count a test waits on.
    #[derive(Default)]
    struct Signal(Mutex<u64>, Condvar);

    impl Signal {
        fn bump(&self) {
            *self.0.lock() += 1;
            self.1.notify_all();
        }

        fn reach(&self, n: u64) {
            let until = Instant::now() + STUCK;
            let mut c = self.0.lock();
            while *c < n {
                assert!(!self.1.wait_until(&mut c, until).timed_out() || *c >= n, "{} of {n}", *c);
            }
        }
    }

    /// Waits as a blocked reader (counted in `blocked`) until `f` holds of the loader.
    fn until(l: &Loader, what: &str, f: impl Fn(&State) -> bool) {
        let until = Instant::now() + STUCK;
        let mut s = l.0.state.lock();
        s.blocked += 1;
        while !f(&s) {
            assert!(!l.0.fetch.wait_until(&mut s, until).timed_out() || f(&s), "{what}");
        }
        s.blocked -= 1;
    }

    /// Fetches on a clock that never moves ([`Still`]).
    fn still() -> Arc<Fetching> {
        Arc::new(Fetching::timed(Still))
    }

    /// Starts loading `url` on a still clock: only the test ends a request or a read's wait.
    fn start(source: Arc<dyn ByteSource>, url: &str, load: [i64; 5], duration_ms: Option<i64>) -> Arc<Loader> {
        Loader::start_within(&still(), source, url.into(), load, duration_ms, None, None, None, Still.waits(), Patience::Full, false)
    }

    /// Fetches on a clock of their own, moved to each time a loader rests until by a thread of its own
    /// until dropped: nothing waits for real time.
    struct Driven {
        fetching: Arc<Fetching>,
        clock: Virtual,
        stop: Arc<AtomicBool>,
        driver: Option<std::thread::JoinHandle<()>>,
    }

    impl Driven {
        fn new() -> Driven {
            let clock = Virtual::default();
            let stop = Arc::new(AtomicBool::new(false));
            let (c, s) = (clock.clone(), stop.clone());
            let driver = std::thread::spawn(move || {
                while let Some(t) = c.next_due(|| s.load(Ordering::Acquire)) {
                    c.move_to(t);
                }
            });
            Driven { fetching: Arc::new(Fetching::timed(clock.clone())), clock, stop, driver: Some(driver) }
        }
    }

    impl Drop for Driven {
        /// Loaders still resting go on at once.
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(d) = self.driver.take() {
                d.join().unwrap();
            }
            self.clock.move_to(i64::MAX);
        }
    }

    /// Retries a moment apart; reads wait for their bytes however long they take.
    const RETRYING: Waits = Waits { stall_ms: 20_000, retry_ms: 1, read_ms: None };

    /// Bytes served and connections closed.
    #[derive(Default)]
    struct Served {
        bytes: AtomicU64,
        closed: Signal,
    }

    /// Serves `len` made-up bytes (byte `i` is `i as u8`) and counts requests.
    struct Counting {
        len: u64,
        opens: Mutex<Vec<u64>>,
        served: Arc<Served>,
    }

    struct Made {
        at: u64,
        len: u64,
        served: Arc<Served>,
    }

    impl Drop for Made {
        fn drop(&mut self) {
            self.served.closed.bump();
        }
    }

    impl Read for Made {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min((self.len - self.at) as usize);
            for (k, b) in buf[..n].iter_mut().enumerate() {
                *b = (self.at + k as u64) as u8;
            }
            self.at += n as u64;
            self.served.bytes.fetch_add(n as u64, Ordering::Relaxed);
            Ok(n)
        }
    }

    impl ByteSource for Counting {
        fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
            self.opens.lock().push(from);
            Ok(Body { start: from, len: Some(self.len), reader: Box::new(Made { at: from, len: self.len, served: self.served.clone() }) })
        }
    }

    fn server(len: u64) -> Arc<Counting> {
        Arc::new(Counting { len, opens: Mutex::new(Vec::new()), served: Arc::default() })
    }

    /// Bytes served once `bursts` connections are closed.
    fn settled(s: &Counting, bursts: u64) -> u64 {
        s.served.closed.reach(bursts);
        s.served.bytes.load(Ordering::Relaxed)
    }

    fn read(r: &mut LoadedReader, n: usize) -> Vec<u8> {
        let mut out = vec![0u8; n];
        r.read_exact(&mut out).unwrap();
        out
    }

    /// 100 bytes/ms for a 10 s, 1 MB song: a 1-4 s window is 100-400 kB.
    const LOAD: [i64; 5] = [1_000, 4_000, 0, 0, 1 << 30];

    /// An opening a change counted back is not counted again when it wakes after another blocked again:
    /// the clock would count that one working while it waits for bytes, and wait for it forever.
    #[test]
    fn an_opening_is_counted_back_once() {
        let mut o = Openings::default();
        let first = o.block(Awaits::Bytes);
        let second = o.block(Awaits::Bytes);
        assert_eq!(o.go_on(Awaits::Bytes), 2, "both go on");
        assert!(!o.woke(Awaits::Bytes, second));
        let again = o.block(Awaits::Bytes);
        assert!(!o.woke(Awaits::Bytes, first), "the first was counted by the change, not by taking the second's place");
        assert!(o.woke(Awaits::Bytes, again), "the second, woken with no change, counts itself");
        assert_eq!(o.blocked, [0; 3]);
    }

    #[test]
    fn fetches_to_high_waits_for_low() {
        let s = server(1_000_000);
        let l = start(s.clone(), "song", LOAD, Some(10_000));
        let mut r = l.reader();
        let first = settled(&s, 1);
        assert!((400_000..400_000 + CHUNK as u64).contains(&first), "one burst to the high mark: {first}");
        assert_eq!(*s.opens.lock(), vec![0]);
        // More than the low mark ahead: nothing fetched.
        let got = read(&mut r, 250_000);
        assert!(got.iter().enumerate().all(|(i, &b)| b == i as u8), "the bytes are the song's");
        assert!(l.at_rest(), "between the marks too");
        // Within the low mark: the next burst, from where the last stopped.
        let at = first as usize - 90_000;
        read(&mut r, at - 250_000);
        let second = settled(&s, 2);
        assert_eq!(s.opens.lock().clone(), vec![0, first], "one more request, picking up where the first stopped");
        assert!(second - first >= 300_000, "a whole burst, not a top-up: {}", second - first);
        let rest = read(&mut r, 1_000_000 - at);
        assert!(rest.iter().enumerate().all(|(i, &b)| b == (at + i) as u8));
        assert_eq!(r.read(&mut [0u8; 16]).unwrap(), 0, "and then the end");
        assert_eq!(l.bursts() as usize, s.opens.lock().len());
    }

    #[test]
    fn small_song_fetched_in_one_request() {
        let s = server(300_000);
        let l = start(s.clone(), "song", LOAD, Some(3_000));
        assert_eq!(settled(&s, 1), 300_000);
        let mut r = l.reader();
        let all = read(&mut r, 300_000);
        assert!(all.iter().enumerate().all(|(i, &b)| b == i as u8));
        assert_eq!(*s.opens.lock(), vec![0]);
    }

    #[test]
    fn start_follows_the_rate() {
        // A 4-minute song of 128 kbit/s (16 bytes per ms): 3.84 MB.
        let (per_ms, len) = (16.0, 3_840_000u64);
        let ready = |ahead: u64, rate: f64| arrives_in_time(ahead, len - ahead, per_ms, rate, START_MS);
        // 400 kbit/s (50 bytes per ms): faster than the music, so a second of it is enough.
        assert!(ready(16_384, 50.0));
        assert!(!ready(15_000, 50.0), "less than its header and first packets");
        // As fast as the music: the margin is waited for first.
        assert!(!ready(100_000, 16.0));
        let enough = len as f64 * (1.0 - 1.0 / RATE_MARGIN);
        assert!(ready(enough as u64 + 1, 16.0) && !ready(enough as u64 - 16_000, 16.0));
        // A FLAC at the same 400 kbit/s (about 110 bytes per ms) is not ready on rate alone.
        assert!(!arrives_in_time(256 * 1024, 26_000_000, 110.0, 50.0, START_MS));
        // A second of a song that comes fast: more than the floor of bytes.
        assert!(!arrives_in_time(100_000, 30_000_000, 110.0, 10_000.0, START_MS) && arrives_in_time(110_000, 30_000_000, 110.0, 10_000.0, START_MS));
    }

    #[test]
    fn song_ready_once_its_rate_is_known() {
        let at = Instant::now();
        let s = |pushed: bool, live: bool, ahead: usize, came_ms: u64| State {
            pushed,
            live,
            len: Some(3_840_000),
            per_ms: Some(16.0),
            data: vec![0u8; ahead].into(),
            burst_from: Some((at, 4096)),
            ..State::default()
        }
        .ready(at + Duration::from_millis(came_ms), ReadAhead::Container);
        for pushed in [true, false] {
            assert!(s(pushed, false, 32 * 1024, 600), "28 KB in 600 ms: 47 bytes per ms, ahead of the music");
            assert!(!s(pushed, false, 4096, 200), "the first read says nothing about the rate");
            assert!(s(pushed, false, 32 * 1024, 50), "the bytes past the first read already pay for a full sample");
            assert!(!s(pushed, false, 32 * 1024, 5_000), "6 bytes per ms: behind the music");
            assert!(s(pushed, false, READY as usize, 5_000), "READY is always enough");
        }
        let mut flac = State {
            len: Some(26_000_000),
            per_ms: Some(110.0),
            data: vec![0u8; 40 * 1024].into(),
            burst_from: Some((at, 4096)),
            answer_ms: Some(65.0),
            ..State::default()
        };
        let early = at + Duration::from_millis(50);
        let frame = |first| ReadAhead::Frame { first, bytes: 24_000 };
        assert!(!flac.ready(early, ReadAhead::Container), "a page-based format still needs a full second");
        assert!(!flac.ready(early, ReadAhead::Frame { first: false, bytes: 64_000 }), "a large frame still has to fit");
        assert!(flac.ready(early, frame(true)), "a full rate sample ahead, even counting no more bytes for another 200 ms");
        flac.answer_ms = Some(500.0);
        assert!(!flac.ready(early, frame(true)), "wait for enough music to cover the time to the first byte");
        assert!(flac.ready(early, frame(false)), "a running decoder can draw on the reserve");
        flac.answer_ms = Some(65.0);
        flac.burst_from = Some((at, 39 * 1024));
        assert!(!flac.ready(early, frame(true)), "one large read and a trickle do not establish the rate");
        assert!(!s(false, true, 30 * 1024, 600), "a live stream waits for its own amount");
        // A song opening reads from where it ran dry: the same there.
        let opening = State { pushed: true, len: Some(3_840_000), per_ms: Some(16.0), data: vec![0u8; 32 * 1024].into(), burst_from: Some((at, 4096)), ..State::default() };
        let later = at + Duration::from_millis(600);
        assert!(opening.ready_from(0, later) && !opening.ready_from(20 * 1024, later), "the floor from where the opening reads");
        let station = State { pushed: true, live: true, data: vec![0u8; 40 * 1024].into(), ..State::default() };
        assert!(station.ready_from(8 * 1024, later) && !station.ready_from(9 * 1024, later), "a station opening waits for its own amount too");
    }

    #[test]
    fn ahead_holds_budget_then_rest() {
        let s = server(600_000);
        let l = Loader::start_within(&still(), s.clone(), "song".into(), LOAD, Some(6_000), None, Some(200_000), None, Still.waits(), Patience::Full, false);
        let ahead = settled(&s, 1);
        assert!(ahead <= 200_000 + CHUNK as u64, "no more than its budget while it waits: {ahead}");
        assert!(l.held() >= 100_000, "but its start is at hand: {}", l.held());
        assert_eq!(l.holding(), 200_000);
        // Now playing: the whole cap; the rest comes as the reader nears the end.
        l.limit(None);
        let mut r = l.reader();
        let all = read(&mut r, 600_000);
        assert!(all.iter().enumerate().all(|(i, &b)| b == i as u8), "every byte, in order");
        assert_eq!(*s.opens.lock(), vec![0, ahead], "one more request, from where the budget stopped it");
    }

    #[test]
    fn song_over_its_cap_read_through() {
        // Bursts of 400 kB within 500 kB: what the reader left behind goes as new bytes come.
        let load = [1_000, 4_000, 0, 0, 500_000];
        let s = server(3_000_000);
        let l = start(s.clone(), "song", load, Some(30_000));
        let mut r = l.reader();
        let all = read(&mut r, 3_000_000);
        assert!(all.iter().enumerate().all(|(i, &b)| b == i as u8), "every byte, in order");
        assert!(l.held() <= 500_000 + CHUNK + FAR as usize, "within its cap: {}", l.held());
    }

    #[test]
    fn whole_cached_song_read_from_disk() {
        let d = nori_testdir::TempDir::new("source-disk");
        let store = Arc::new(crate::store::Store::open(d.path(), 1 << 22).unwrap());
        let s = server(300_000);
        let fetching = still();
        let keep = store.writer("song:0").map(|w| Box::new(move || Some(w)) as Keep);
        let l = Loader::start_within(&fetching, s.clone(), "song".into(), LOAD, Some(3_000), keep, None, None, Still.waits(), Patience::Full, false);
        let mut r = l.reader();
        let all = read(&mut r, 300_000);
        assert!(all.iter().enumerate().all(|(i, &b)| b == i as u8));
        assert_eq!(r.read(&mut [0u8; 16]).unwrap(), 0, "the end");
        // Dropped on the loader thread, a moment after the last bytes.
        until(&l, "read from the disk", |s| s.disk.is_some());
        assert_eq!((l.held(), l.holding()), (0, 0), "nothing kept in memory");
        assert!(l.complete());
        // Readable from anywhere.
        let mut again = l.reader();
        again.seek(SeekFrom::Start(123_456)).unwrap();
        assert_eq!(read(&mut again, 10), (123_456..123_466).map(|i| i as u8).collect::<Vec<_>>());
        assert_eq!(*s.opens.lock(), vec![0], "and the network was asked once");
        assert_eq!(fetching.held(), Held { songs: 1, bytes: 0, on_disk: 1 });
    }

    #[test]
    fn bytes_reserved() {
        let s = server(300_000);
        let l = start(s.clone(), "song", LOAD, Some(3_000));
        settled(&s, 1);
        assert_eq!(l.0.state.lock().data.allocated(), 300_000, "made once, not grown by doubling");

        // Later burst reserves its bytes.
        // 100 bytes/ms: bursts of 4 MB, the next once 1 MB is left.
        let load = [10_000, 40_000, 0, 0, 1 << 30];
        let s = server(10_000_000);
        let l = start(s.clone(), "song", load, Some(100_000));
        let first = settled(&s, 1);
        read(&mut l.reader(), first as usize - 900_000);
        settled(&s, 2);
        let st = l.0.state.lock();
        assert!(st.data.allocated() - st.data.in_memory() < CHUNK, "{} held in {}: not doubled", st.data.in_memory(), st.data.allocated());
    }

    #[test]
    fn seek_past_loaded_fetches_from_there() {
        let s = server(5_000_000);
        let l = start(s.clone(), "song", LOAD, Some(50_000));
        settled(&s, 1);
        let mut r = l.reader();
        r.seek(SeekFrom::Start(4_000_000)).unwrap();
        let got = read(&mut r, 1000);
        assert!(got.iter().enumerate().all(|(i, &b)| b == (4_000_000 + i) as u8));
        assert_eq!(*s.opens.lock(), vec![0, 4_000_000], "not the megabytes in between");
    }

    /// A transcoding server: promises `promised` bytes, sends `real`, answers 416 past `real` (with the
    /// length when `says`). The first body breaks after `cut` bytes.
    struct Estimating {
        real: u64,
        promised: u64,
        says: bool,
        cut: Mutex<Option<u64>>,
        /// The body ends with an error, as OkHttp reads one shorter than its Content-Length.
        breaks_at_end: bool,
        opens: Mutex<Vec<u64>>,
    }

    struct Cut {
        made: Made,
        cut: Option<u64>,
        breaks_at_end: bool,
    }

    impl Read for Cut {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let stop = self.cut.unwrap_or(self.made.len);
            if self.made.at >= stop && (self.cut.is_some() || self.breaks_at_end) {
                return Err(io::Error::new(io::ErrorKind::ConnectionReset, "reset"));
            }
            let n = buf.len().min((stop - self.made.at) as usize);
            self.made.read(&mut buf[..n])
        }
    }

    impl ByteSource for Estimating {
        fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
            self.opens.lock().push(from);
            if from >= self.real {
                return Err(OpenError::PastEnd { len: self.says.then_some(self.real) });
            }
            let made = Made { at: from, len: self.real, served: Arc::default() };
            let reader = Cut { made, cut: self.cut.lock().take(), breaks_at_end: self.breaks_at_end };
            Ok(Body { start: from, len: Some(self.promised), reader: Box::new(reader) })
        }
    }

    fn estimating(real: u64, promised: u64, says: bool) -> Estimating {
        Estimating { real, promised, says, cut: Mutex::new(None), breaks_at_end: false, opens: Mutex::new(Vec::new()) }
    }

    #[test]
    fn a_resume_past_the_new_end_discards_the_cached_prefix() {
        for (real, says, changed) in [(900, true, true), (1_000, true, false), (1_000, false, false)] {
            let dir = nori_testdir::TempDir::new("resume-past-end");
            let store = crate::store::Store::open(dir.path(), 1 << 22).unwrap();
            let mut entry = store.writer("song:0").unwrap();
            assert!(entry.write(0, &[7; 1_000]));
            entry.leave();

            let s = Arc::new(estimating(real, real, says));
            let cache = store.clone();
            let keep: Keep = Box::new(move || cache.writer_for_player("song:0"));
            let l = Loader::start_within(&still(), s.clone(), "song".into(), LOAD, None, Some(keep), None, None, Still.waits(), Patience::Full, false);
            until(&l, "the cache entry settled", |s| s.done() && !store.writing("song:0"));
            assert_eq!(*s.opens.lock(), [1_000]);
            assert_eq!(l.changed(), changed, "length {real}, says {says}");
            assert_eq!(l.complete(), !changed);
            assert_eq!(store.peek("song:0").is_some(), !changed);
        }
    }

    #[test]
    fn ends_found() {
        let s = Arc::new(estimating(300_000, 320_000, true));
        let l = start(s.clone(), "song", LOAD, Some(3_000));
        let mut r = l.reader();
        let all = read(&mut r, 300_000);
        assert!(all.iter().enumerate().all(|(i, &b)| b == i as u8));
        assert_eq!(r.read(&mut [0u8; 16]).unwrap(), 0, "the end");
        assert_eq!(l.length(), Some(300_000), "the real length, not the estimate");
        assert_eq!(l.shortened(), 1);
        assert_eq!(r.seek(SeekFrom::End(0)).unwrap(), 300_000);
        assert!(l.complete() && l.error().is_none());
        assert_eq!(*s.opens.lock(), vec![0], "nothing asked for past the end");

        // Read past real end is end.
        for says in [true, false] {
            let s = Arc::new(estimating(3_000_000, 3_200_000, says));
            let l = start(s.clone(), "song", LOAD, Some(30_000));
            let mut r = l.reader();
            read(&mut r, 1000);
            // Where an Ogg reader looks for the last page.
            let probe = 3_200_000 - 65_307;
            r.seek(SeekFrom::Start(probe)).unwrap();
            assert_eq!(r.read(&mut [0u8; 16]).unwrap(), 0, "nothing there: the end (says {says})");
            assert!(l.error().is_none(), "not a failure: {:?}", l.error());
            assert_eq!(l.length(), says.then_some(3_000_000), "the real length, or none known (says {says})");
            assert_eq!(l.shortened(), 1);
            let opens = s.opens.lock().clone();
            assert_eq!(opens.iter().filter(|&&o| o == probe).count(), 1, "asked once: {opens:?}");

            r.seek(SeekFrom::Start(2_999_000)).unwrap();
            let tail = read(&mut r, 1000);
            assert!(tail.iter().enumerate().all(|(i, &b)| b == (2_999_000 + i) as u8));
            assert_eq!(r.read(&mut [0u8; 16]).unwrap(), 0);
            assert_eq!(l.length(), Some(3_000_000), "the end found where the bytes stop (says {says})");
        }

        // Broken body at end learns end.
        let mut e = estimating(300_000, 320_000, false);
        e.breaks_at_end = true;
        let s = Arc::new(e);
        let l = start(s.clone(), "song", LOAD, Some(3_000));
        let mut r = l.reader();
        read(&mut r, 300_000);
        assert_eq!(r.read(&mut [0u8; 16]).unwrap(), 0);
        assert_eq!(l.length(), Some(300_000));
        assert!(l.error().is_none());
        assert_eq!(*s.opens.lock(), vec![0, 300_000], "asked again where it broke, and told that is the end");

        // Rangeless short answer is end.
        struct Whole(u64, Mutex<Vec<u64>>);
        impl ByteSource for Whole {
            fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
                self.1.lock().push(from);
                Ok(Body { start: 0, len: Some(self.0 + 50_000), reader: Box::new(Made { at: 0, len: self.0, served: Arc::default() }) })
            }
        }
        let s = Arc::new(Whole(2_000_000, Mutex::new(Vec::new())));
        let l = start(s.clone(), "song", LOAD, Some(20_000));
        let mut r = l.reader();
        read(&mut r, 1000);
        r.seek(SeekFrom::Start(2_020_000)).unwrap();
        assert_eq!(r.read(&mut [0u8; 16]).unwrap(), 0);
        assert_eq!(l.length(), Some(2_000_000), "where the whole answer ended");
        assert!(l.error().is_none());
    }

    #[test]
    fn dropped_connection_resumes() {
        let e = estimating(600_000, 640_000, true);
        *e.cut.lock() = Some(150_000);
        let s = Arc::new(e);
        let l = start(s.clone(), "song", LOAD, Some(6_000));
        let mut r = l.reader();
        let all = read(&mut r, 600_000);
        assert!(all.iter().enumerate().all(|(i, &b)| b == i as u8), "every byte, in order");
        assert_eq!(r.read(&mut [0u8; 16]).unwrap(), 0);
        assert_eq!(s.opens.lock()[..2], [0, 150_000], "asked again from where it broke");
        assert_eq!(l.length(), Some(600_000), "ended where the bytes did, not where the network dropped");
        assert!(l.error().is_none());
    }

    #[test]
    fn a_low_bitrate_song_resumes_when_the_decoder_needs_more_bytes() {
        // Four minutes at 32 kbps: the low mark is 240,000 bytes, below the decoder's 256 KiB.
        let s = Arc::new(estimating(960_000, 960_000, true));
        *s.cut.lock() = Some(320_000);
        let d = Driven::new();
        let load = nori_player::transport::load_control(256);
        let l = Loader::start_within(&d.fetching, s.clone(), "song".into(), load, Some(240_000), None, None, None, RETRYING, Patience::Full, false);
        let ready = || l.ready_or_wake(&std::thread::current(), ReadAhead::Container);
        assert!(ready());
        assert_eq!(*s.opens.lock(), [0], "enough buffered after the connection dropped");

        let mut r = l.reader();
        read(&mut r, 70_000);
        assert!(ready(), "the loader must refill before the decoder gets stuck at 250,000 bytes");
        assert_eq!(*s.opens.lock(), [0, 320_000]);
        let rest = read(&mut r, 890_000);
        assert!(rest.iter().enumerate().all(|(i, &b)| b == (70_000 + i) as u8));
    }

    /// Answers only when let, so all readers are waiting.
    struct Late(Arc<Counting>, Arc<Signal>);

    impl ByteSource for Late {
        fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
            self.1.reach(1);
            self.0.open(url, from)
        }
    }

    /// Readers waiting for bytes that do not come sleep: one asking for its bytes wakes the loader's
    /// thread, not the others.
    #[test]
    fn waiting_readers_sleep() {
        let answer = Arc::new(Signal::default());
        let l = start(Arc::new(Late(server(2_000_000), answer.clone())), "song", LOAD, Some(20_000));
        let stop = Arc::new(AtomicBool::new(false));
        let (gave, gave_up) = std::sync::mpsc::channel();
        for _ in 0..8 {
            let (mut r, gave) = (l.reader_until(stop.clone()), gave.clone());
            std::thread::spawn(move || gave.send(r.read(&mut [0u8; 16]).is_err()));
        }
        until(&l, "eight readers wait on the bytes", |s| s.blocked == 9);
        assert_eq!(l.0.state.lock().readers_woken, 0, "no reader was woken while no bytes came");
        stop.store(true, Ordering::Release);
        l.nudge();
        assert!((0..8).all(|_| gave_up.recv_timeout(STUCK).expect("the nudge wakes the readers")));
        // Not woken by the song failing: the held source fails at its own deadline.
        assert_eq!(l.error(), None, "the readers gave up before the song failed");
        answer.bump();
    }

    #[test]
    fn abandoned_readers() {
        // Regression: readers giving up left the wanted one asleep until its timeout (music stopped at a
        // song's end).
        let blocked = |l: &Loader| l.0.state.lock().blocked;
        let answer = Arc::new(Signal::default());
        let l = start(Arc::new(Late(server(2_000_000), answer.clone())), "song", LOAD, Some(20_000));
        let mut wanted = l.reader();
        let (said, player) = std::sync::mpsc::channel();
        std::thread::spawn(move || said.send(wanted.read(&mut [0u8; 16]).ok()));
        let stop = Arc::new(AtomicBool::new(false));
        let (gave, gave_up) = std::sync::mpsc::channel();
        for _ in 0..8 {
            let (mut r, gave) = (l.reader_until(stop.clone()), gave.clone());
            std::thread::spawn(move || gave.send(r.read(&mut [0u8; 16]).is_err()));
        }
        // Ten with this wait.
        until(&l, "the player's reader and eight opened for nothing all wait on the bytes", |s| s.blocked == 10);
        stop.store(true, Ordering::Release);
        l.nudge();
        let gave_up = (0..8).filter(|_| gave_up.recv_timeout(STUCK).expect("the readers nobody wants wake")).count();
        assert_eq!(gave_up, 8, "the readers nobody wants give up");
        assert_eq!(blocked(&l), 1, "the player's reader still waits, and is counted as waiting");
        answer.bump();
        assert_eq!(player.recv_timeout(STUCK).expect("the bytes wake the wanted reader"), Some(16), "read as the bytes came");

        // Unwanted reader stops waiting.
        /// Answers from past the start only when let; says when it is asked.
        struct Slow(Arc<Counting>, Arc<Signal>, Signal);
        impl ByteSource for Slow {
            fn open(&self, url: &str, from: u64) -> Result<Body, OpenError> {
                if from > 0 {
                    self.2.bump();
                    self.1.reach(1);
                }
                self.0.open(url, from)
            }
        }
        let answer = Arc::new(Signal::default());
        let s = Arc::new(Slow(server(5_000_000), answer.clone(), Signal::default()));
        let l = start(s.clone(), "song", LOAD, Some(50_000));
        let stop = Arc::new(AtomicBool::new(false));
        let mut r = l.reader_until(stop.clone());
        read(&mut r, 1000);
        r.seek(SeekFrom::Start(4_000_000)).unwrap();
        let (said, reading) = std::sync::mpsc::channel();
        std::thread::spawn(move || said.send([r.read(&mut [0u8; 16]).is_err(), r.read(&mut [0u8; 16]).is_err()]));
        // The loader waits on the server: only the nudge wakes the reader.
        s.2.reach(1);
        until(&l, "the reader waits", |s| s.blocked == 2);
        stop.store(true, Ordering::Release);
        l.nudge();
        assert_eq!(reading.recv_timeout(STUCK).expect("the nudge wakes the reader"), [true, true], "given up, and for good");
        assert_eq!(l.0.state.lock().bursts, 1, "given up before the bytes came");
        answer.bump();
    }

    /// A seek far from what is loaded calls off the request still running, though its server sends
    /// nothing more: the bytes come from the new request at once.
    #[test]
    fn far_seek_calls_off_a_hung_request() {
        /// Sends its first 1000 bytes, then holds until called off; answers from further on whole.
        struct Stops(Arc<Counting>, Arc<Signal>);
        /// Holds until its request is called off, saying so first.
        struct Hold(Arc<Signal>, Arc<Signal>);
        impl Read for Hold {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                self.0.bump();
                self.1.reach(1);
                Err(io::Error::other("Canceled"))
            }
        }
        impl ByteSource for Stops {
            fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
                unreachable!("asked as a request that may be called off")
            }

            fn open_cancellable(&self, url: &str, _: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
                let body = self.0.open(url, from)?;
                if from > 0 {
                    return Ok(body);
                }
                let off = Arc::new(Signal::default());
                let o = off.clone();
                cancel.on_cancel(move || o.bump());
                Ok(Body { reader: Box::new(body.reader.take(1000).chain(Hold(self.1.clone(), off))), ..body })
            }
        }
        let held = Arc::new(Signal::default());
        let s = Arc::new(Stops(server(5_000_000), held.clone()));
        let l = start(s.clone(), "song", LOAD, Some(50_000));
        let mut r = l.reader();
        read(&mut r, 1000);
        held.reach(1);
        r.seek(SeekFrom::Start(4_000_000)).unwrap();
        let (said, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || said.send(read(&mut r, 1000)));
        let got = got.recv_timeout(STUCK).expect("the far seek calls the held request off");
        assert!(got.iter().enumerate().all(|(i, &b)| b == (4_000_000 + i) as u8), "the bytes from there");
        assert_eq!(*s.0.opens.lock(), vec![0, 4_000_000]);
    }

    #[test]
    fn a_far_seek_cancels_only_the_old_pushed_request() {
        #[derive(Default)]
        struct Takes(Mutex<Option<Filling>>);
        impl ByteSource for Takes {
            fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
                unreachable!("the platform asks for it")
            }
            fn push(&self, fill: Filling) -> Option<Filling> {
                *self.0.lock() = Some(fill);
                None
            }
        }
        let (off, called) = std::sync::mpsc::channel();
        let source = Arc::new(Takes::default());
        let l = start(source.clone(), "song", LOAD, Some(50_000));
        let mut fill = source.0.lock().take().unwrap();
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(fill.poll_next(&mut cx), Poll::Ready(Next::Open(0)));
        let first = off.clone();
        fill.cancel().on_cancel(move || first.send(0).unwrap());
        fill.opened(0, Ok((0, Some(5_000_000))));
        fill.took(0, Ok(&[1; 1000]));
        assert_eq!(fill.poll_next(&mut cx), Poll::Ready(Next::Read(1000)));

        let mut reader = l.reader();
        reader.seek(SeekFrom::Start(4_000_000)).unwrap();
        assert_eq!(reader.read(&mut [0]).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(called.try_recv(), Ok(0));
        assert_eq!(fill.poll_next(&mut cx), Poll::Ready(Next::Open(4_000_000)));
        let second = off.clone();
        fill.cancel().on_cancel(move || second.send(1).unwrap());
        assert!(called.try_recv().is_err(), "the new range is still wanted");

        reader.seek(SeekFrom::Start(2_000_000)).unwrap();
        assert_eq!(reader.read(&mut [0]).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(called.try_recv(), Ok(1), "cancel the open before its headers arrive");
        assert_eq!(fill.poll_next(&mut cx), Poll::Ready(Next::Open(2_000_000)));
        fill.cancel().on_cancel(move || off.send(2).unwrap());
        assert!(called.try_recv().is_err(), "the new range is still wanted");
        drop(reader);
        drop(l);
        assert_eq!(called.try_recv(), Ok(2));
    }

    // ---- requests called off ----

    /// Never answers (or never sends a byte) until cancelled; counts requests and cancellations. A
    /// cancellation is counted as the client's hook runs: a request called off before its body was
    /// read is never read.
    struct Silent {
        headers: bool,
        asked: Arc<Signal>,
        reading: Arc<Signal>,
        called_off: Arc<Signal>,
        gone: Arc<Signal>,
    }

    impl Silent {
        fn new(headers: bool) -> Self {
            Self { headers, asked: Arc::default(), reading: Arc::default(), called_off: Arc::default(), gone: Arc::default() }
        }
    }

    impl Drop for Silent {
        fn drop(&mut self) {
            self.gone.bump();
        }
    }

    /// A body that blocks until its request is called off.
    struct Nothing {
        reading: Arc<Signal>,
        off: Arc<Signal>,
    }

    impl Read for Nothing {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            self.reading.bump();
            self.off.reach(1);
            Err(io::Error::other("Canceled"))
        }
    }

    impl ByteSource for Silent {
        fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
            unreachable!("asked as a request that may be called off")
        }

        fn open_cancellable(&self, _: &str, _: Option<&str>, from: u64, cancel: &Cancel) -> Result<Body, OpenError> {
            self.asked.bump();
            let off = Arc::new(Signal::default());
            let (o, counted) = (off.clone(), self.called_off.clone());
            cancel.on_cancel(move || {
                counted.bump();
                o.bump();
            });
            if self.headers {
                off.reach(1);
                return Err("Canceled".into());
            }
            Ok(Body { start: from, len: Some(1_000_000), reader: Box::new(Nothing { reading: self.reading.clone(), off }) })
        }
    }

    /// Moves `clock` to `ms`, past the stalls due by then, and has `fetching`'s stall watch look.
    fn stall_out(fetching: &Fetching, clock: &Virtual, ms: i64) {
        clock.move_to(ms * 1_000_000);
        let _watch = fetching.watch.lock();
        fetching.watch_cv.notify_all();
    }

    #[test]
    fn download_fallback_limits_the_initial_stall() {
        let clock = Virtual::default();
        let fetching = Arc::new(Fetching::timed(clock.clone()));
        let server = Arc::new(Silent::new(true));
        let l = Loader::start_with(&fetching, server.clone(), "song".into(), LOAD, Some(3_000), None, None, None, RETRYING, Patience::Full, false, true);
        server.asked.reach(1);
        stall_out(&fetching, &clock, 2_000);
        server.called_off.reach(1);
        until(&l, "the local copy can take over", State::failed);
        assert_eq!(*server.asked.0.lock(), 1);
    }

    #[test]
    fn timeouts() {
        // Headers that never come: called off once the stall runs out on the fetches' clock.
        let clock = Virtual::default();
        let fetching = Arc::new(Fetching::timed(clock.clone()));
        let s = Arc::new(Silent::new(true));
        let cancel = Cancel::stalling_after(&fetching, 100);
        let (asked, called) = (s.clone(), cancel.clone());
        let opening = std::thread::spawn(move || open_watched(&*asked, "ext-1", None, 0, &called).err());
        s.asked.reach(1);
        stall_out(&fetching, &clock, 100);
        assert_eq!(opening.join().unwrap(), Some(OpenError::TimedOut));
        // A body whose bytes stop fails its read as timed out.
        let s = Silent::new(false);
        let cancel = Cancel::stalling_after(&fetching, 100);
        let Ok(mut b) = open_watched(&s, "ext-1", None, 0, &cancel) else { panic!("the headers came") };
        let reading = std::thread::spawn(move || b.reader.read(&mut [0u8; 16]).unwrap_err().kind());
        s.reading.reach(1);
        stall_out(&fetching, &clock, 200);
        assert_eq!(reading.join().unwrap(), io::ErrorKind::TimedOut);

        // Timeout fails song at once.
        struct Late(Mutex<u32>);
        impl ByteSource for Late {
            fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
                *self.0.lock() += 1;
                Err(OpenError::TimedOut)
            }
        }
        let s = Arc::new(Late(Mutex::new(0)));
        let l = start(s.clone(), "ext-1", LOAD, Some(3_000));
        let mut r = l.reader();
        assert!(r.read(&mut [0u8; 16]).is_err());
        assert_eq!(l.error(), Some(OpenError::TimedOut.to_string()));
        assert_eq!(l.playback_failure(), Some((PlaybackError::Network, OpenError::TimedOut.to_string())));
        assert_eq!(*s.0.lock(), 1, "asked once");
    }

    #[test]
    fn a_refusal_fails_at_once_and_not_on_the_network() {
        struct No(Mutex<u32>, OpenError);
        impl ByteSource for No {
            fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
                *self.0.lock() += 1;
                Err(self.1.clone())
            }
        }
        for (refusal, kind) in [(OpenError::Refused("a preview only".into()), PlaybackError::Source), (OpenError::SignIn, PlaybackError::SignIn), (OpenError::Blocked, PlaybackError::Blocked)] {
            let s = Arc::new(No(Mutex::new(0), refusal.clone()));
            let l = start(s.clone(), "addr:1", LOAD, Some(3_000));
            assert!(l.reader().read(&mut [0u8; 16]).is_err());
            assert_eq!(l.playback_failure(), Some((kind, refusal.to_string())));
            assert_eq!(*s.0.lock(), 1, "asked once");
        }
    }

    /// A song of an account the server has locked for a moment is asked for until it comes, however short its
    /// patience: no try counts as a failure.
    #[test]
    fn a_locked_account_is_waited_for() {
        struct Locked {
            clock: Virtual,
            unlock_ms: Option<i64>,
            asked_ms: Mutex<Vec<i64>>,
        }
        impl ByteSource for Locked {
            fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
                let now = self.clock.now_ms();
                self.asked_ms.lock().push(now);
                if self.unlock_ms.is_none_or(|unlock| now < unlock) {
                    return Err(OpenError::Locked);
                }
                Ok(Body { start: 0, len: Some(4), reader: Box::new(std::io::Cursor::new([7u8; 4])) })
            }
        }
        for (unlock_ms, last_try) in [(Some(20_000), 20), (None, 25)] {
            let d = Driven::new();
            let s = Arc::new(Locked { clock: d.clock.clone(), unlock_ms, asked_ms: Mutex::default() });
            let l = Loader::start_within(&d.fetching, s.clone(), "song".into(), LOAD, Some(3_000), None, None, None, RETRYING, Patience::Short, false);
            until(&l, "the song comes or fails", State::done);
            let expected = (0i64..=last_try).map(|second| second * 1_000).collect::<Vec<_>>();
            assert_eq!(*s.asked_ms.lock(), expected, "one request per second, unlock_ms = {unlock_ms:?}");
            if unlock_ms.is_none() {
                assert_eq!(l.playback_failure(), Some((PlaybackError::Source, OpenError::Locked.to_string())));
            } else {
                assert_eq!(l.playback_failure(), None);
                assert_eq!(read(&mut l.reader(), 4), [7; 4]);
            }
        }
    }

    /// A server that answers with an error status is asked again: one that may pass (a gateway failing,
    /// a rate limit) as often as a dropped connection when the song is opened with full patience, once
    /// with short; any other (a login refused, a song gone) once. Then the song is the server's failure
    /// (missing for 404 and 410), not the network's.
    #[test]
    fn an_error_status_is_asked_again_as_patience_says() {
        struct Answers(u16, Mutex<u32>);
        impl ByteSource for Answers {
            fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
                *self.1.lock() += 1;
                Err(OpenError::Status(self.0))
            }
        }
        let (full, short) = (RETRIES + 1, ANSWERED_RETRIES + 1);
        for (status, patience, asked, kind) in [
            (502, Patience::Full, full, PlaybackError::Source),
            (503, Patience::Full, full, PlaybackError::Source),
            (429, Patience::Full, full, PlaybackError::Source),
            (408, Patience::Full, full, PlaybackError::Source),
            (502, Patience::Short, short, PlaybackError::Source),
            (401, Patience::Full, short, PlaybackError::Source),
            (403, Patience::Full, short, PlaybackError::Source),
            (404, Patience::Full, short, PlaybackError::MissingFile),
            (410, Patience::Full, short, PlaybackError::MissingFile),
        ] {
            let s = Arc::new(Answers(status, Mutex::new(0)));
            let d = Driven::new();
            let l = Loader::start_within(&d.fetching, s.clone(), "song".into(), LOAD, Some(3_000), None, None, None, RETRYING, patience, false);
            until(&l, "the song fails", State::done);
            assert_eq!(l.playback_failure(), Some((kind, format!("HTTP {status}"))));
            assert_eq!(*s.1.lock(), asked, "{status} with {patience:?}");
        }
    }

    /// A song refused where it was sought and sought back is fetched again; the network failing that
    /// fetch is the network's failure, whatever the server said before.
    #[test]
    fn a_failure_after_a_refusal_and_a_seek_is_the_networks() {
        struct NoThereThenDown(Mutex<Vec<u64>>);
        struct Zeros;
        impl Read for Zeros {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                buf.fill(0);
                Ok(buf.len())
            }
        }
        struct Reset;
        impl Read for Reset {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::ConnectionReset, "reset"))
            }
        }
        impl ByteSource for NoThereThenDown {
            fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
                let mut opens = self.0.lock();
                opens.push(from);
                match opens.len() {
                    1 => Ok(Body { start: from, len: None, reader: Box::new(Zeros) }),
                    2 => Err(OpenError::Refused("a preview only".into())),
                    _ => Ok(Body { start: from, len: None, reader: Box::new(Reset) }),
                }
            }
        }
        let s = Arc::new(NoThereThenDown(Mutex::new(Vec::new())));
        let d = Driven::new();
        let l = Loader::start_within(&d.fetching, s.clone(), "song".into(), LOAD, Some(3_000), None, None, None, RETRYING, Patience::Full, false);
        let mut r = l.reader();
        read(&mut r, 16);
        let far = 1 << 40;
        r.seek(SeekFrom::Start(far)).unwrap();
        assert!(r.read(&mut [0u8; 16]).is_err());
        assert_eq!(l.playback_failure().map(|f| f.0), Some(PlaybackError::Source));
        r.seek(SeekFrom::Start(0)).unwrap();
        assert!(r.read(&mut [0u8; 16]).is_err());
        assert_eq!(s.0.lock()[..3], [0, far, 0], "fetched again from the start");
        assert_eq!(l.playback_failure().map(|f| f.0), Some(PlaybackError::Network));
    }

    #[test]
    fn let_go_songs_stop() {
        struct Down(Signal, Arc<Signal>);
        impl ByteSource for Down {
            fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
                self.0.bump();
                Err("down".into())
            }
        }
        impl Drop for Down {
            fn drop(&mut self) {
                self.1.bump();
            }
        }
        let gone = Arc::new(Signal::default());
        let s = Arc::new(Down(Signal::default(), gone.clone()));
        // A rest far longer than the test waits: only letting go ends it.
        let waits = Waits { retry_ms: 3_600_000, ..Still.waits() };
        let l = Loader::start_within(&still(), s.clone(), "song".into(), LOAD, Some(3_000), None, None, None, waits, Patience::Full, false);
        s.0.reach(1);
        drop((s, l));
        gone.reach(1);

        // Dropped song cancels hung request.
        for headers in [true, false] {
            let s = Arc::new(Silent::new(headers));
            let l = start(s.clone(), "ext-1", LOAD, Some(3_000));
            if headers {
                s.asked.reach(1);
            } else {
                s.reading.reach(1);
            }
            let (asked, called_off, gone) = (s.asked.clone(), s.called_off.clone(), s.gone.clone());
            drop((l, s));
            called_off.reach(1);
            // The cancel hook wakes the loader. Only once it exits can we rule out a retry.
            gone.reach(1);
            assert_eq!(*asked.0.lock(), 1, "and not asked again (headers {headers})");
        }
    }

    /// A server that answers and breaks every body before a byte fails the song after a few tries,
    /// resting between them, rather than being asked again and again at once.
    #[test]
    fn broken_body_fails_after_retries() {
        struct Resets(Mutex<u32>);
        struct Reset;
        impl Read for Reset {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::ConnectionReset, "reset"))
            }
        }
        impl ByteSource for Resets {
            fn open(&self, _: &str, from: u64) -> Result<Body, OpenError> {
                *self.0.lock() += 1;
                Ok(Body { start: from, len: Some(1_000), reader: Box::new(Reset) })
            }
        }
        let s = Arc::new(Resets(Mutex::new(0)));
        let d = Driven::new();
        let l = Loader::start_within(&d.fetching, s.clone(), "song".into(), LOAD, Some(3_000), None, None, None, RETRYING, Patience::Full, false);
        until(&l, "the song fails", State::done);
        assert!(l.error().is_some(), "failed");
        assert_eq!(*s.0.lock(), RETRIES + 1, "asked once and again {RETRIES} times");
    }

    /// A station that answers and closes or breaks every connection before it gives enough to play fails after a few
    /// tries, resting between them, rather than being asked again and again at once.
    #[test]
    fn live_body_closing_at_once_fails_after_retries() {
        struct Closes(Mutex<u32>, usize, bool);
        /// Gives its bytes, then closes or is reset.
        struct Short(usize, bool);
        impl Read for Short {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0 > 0 {
                    let n = self.0.min(buf.len());
                    buf[..n].fill(0);
                    self.0 -= n;
                    return Ok(n);
                }
                if self.1 { Err(io::Error::new(io::ErrorKind::ConnectionReset, "reset")) } else { Ok(0) }
            }
        }
        impl ByteSource for Closes {
            fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
                Err("live only".into())
            }

            fn open_live(&self, _: &str, _: &Cancel) -> Result<(Body, Option<usize>), String> {
                *self.0.lock() += 1;
                Ok((Body { start: 0, len: None, reader: Box::new(Short(self.1, self.2)) }, None))
            }
        }
        // Closed, reset, or closed after a byte: none of them a connection to play on.
        for (bytes, breaks) in [(0, false), (0, true), (1, false)] {
            let s = Arc::new(Closes(Mutex::new(0), bytes, breaks));
            let d = Driven::new();
            let l = Loader::live(&d.fetching, s.clone(), "radio".into(), RETRYING);
            until(&l, "the station fails", State::done);
            assert!(l.error().is_some(), "failed ({bytes} bytes, breaks {breaks})");
            assert_eq!(*s.0.lock(), RETRIES + 1, "asked once and again {RETRIES} times ({bytes} bytes, breaks {breaks})");
        }
    }

    /// A title the station repeats in every block is said once.
    #[test]
    fn repeated_icy_title_is_said_once() {
        let block = |title: &str| {
            let text = format!("StreamTitle='{title}';");
            let mut b = vec![(text.len().div_ceil(16)) as u8];
            b.extend(text.bytes());
            b.resize(1 + text.len().div_ceil(16) * 16, 0);
            b
        };
        let mut bytes = Vec::new();
        for title in ["A - One", "A - One", "B - Two", "B - Two"] {
            bytes.extend([7u8; 4]);
            bytes.extend(block(title));
        }
        bytes.extend([7u8; 4]);
        // However the network cuts them.
        for cut in [1, 3, 7, bytes.len()] {
            let (mut icy, mut said, mut music) = (Icy::new(Some(4)), Vec::new(), Vec::new());
            for chunk in bytes.chunks(cut) {
                icy.split(chunk, |part| match part {
                    Aired::Music(m) => music.extend_from_slice(m),
                    Aired::Title(t) => said.push(t.title),
                });
            }
            assert_eq!(
                (said, music),
                (vec!["A - One".to_string(), "B - Two".into()], vec![7u8; 20]),
                "cut every {cut} bytes"
            );
        }
    }

    /// A platform that takes the station (the web) runs its connection on its own events: opened, read, held
    /// open while the reader is behind, and opened again once closed.
    #[test]
    fn a_pushed_station_plays_on_the_platforms_events() {
        #[derive(Default)]
        struct Takes(Mutex<Option<Tuning>>);
        impl ByteSource for Takes {
            fn open(&self, _: &str, _: u64) -> Result<Body, OpenError> {
                unreachable!("the platform asks for it")
            }
            fn push_live(&self, tuning: Tuning) -> Option<Tuning> {
                *self.0.lock() = Some(tuning);
                None
            }
        }
        let source = Arc::new(Takes::default());
        let l = Loader::live(&Arc::default(), source.clone(), "station".into(), RETRYING);
        let mut t = source.0.lock().take().expect("handed over");
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert!(l.pushed());
        assert_eq!((t.at().unwrap(), t.poll_next(&mut cx)),
            ("station".into(), Poll::Ready(Next::Open(0))));
        assert_eq!(
            l.reader().read(&mut [0; 4]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "a read never waits"
        );
        assert_eq!(t.opened(Ok(Some(4))), None);
        assert_eq!(t.took(Ok(b"abcd\x01StreamTitle='A';efgh")), None);
        let mut got = [0; 8];
        l.reader().read_exact(&mut got).unwrap();
        assert_eq!((&got, l.announced()), (b"abcdefgh", Some(Announced { title: "A".into(), picture: None })));
        assert!(
            t.took(Ok(&[])).is_some() && !t.open(),
            "closed too soon: rested, then asked again"
        );
        assert_eq!(t.poll_next(&mut cx), Poll::Ready(Next::Open(8)));
        t.opened(Ok(None));
        t.took(Ok(&vec![1; LIVE_AHEAD as usize]));
        assert!(
            t.poll_next(&mut cx).is_pending() && t.open(),
            "enough at hand: the connection waits"
        );
        drop(l);
        assert_eq!(t.poll_next(&mut cx), Poll::Ready(Next::Stop));

        // The web may need a second request if the station didn't offer ICY metadata.
        let l = Loader::live(&Arc::default(), source.clone(), "station".into(), RETRYING);
        let mut t = source.0.lock().take().unwrap();
        assert_eq!(t.poll_next(&mut cx), Poll::Ready(Next::Open(0)));
        assert!(!t.open() && !t.stopped(), "still tuning");
        let (off, called) = std::sync::mpsc::channel();
        t.cancel().on_cancel(move || off.send(()).unwrap());
        drop(l);
        assert_eq!(called.try_recv(), Ok(()), "interrupt the outstanding station request");
        assert!(t.stopped(), "no second request after leaving during setup");
        assert_eq!(t.poll_next(&mut cx), Poll::Ready(Next::Stop));
    }

    #[test]
    fn crowding_cancels_oldest_per_source() {
        let asking = Fetching::default();
        let off = Arc::new(Mutex::new(Vec::new()));
        let ask = |source: usize, k: usize| {
            let c = Cancel::new();
            let o = off.clone();
            c.on_cancel(move || o.lock().push(k));
            asking.asking(source, &c);
            c
        };
        let calls: Vec<Cancel> = (0..MAX_ASKING + 2).map(|k| ask(1, k)).collect();
        assert_eq!(*off.lock(), [0, 1], "the two oldest called off");
        assert!(calls[2..].iter().all(|c| !c.cancelled()), "the newest go on");
        let other = ask(2, 99);
        assert!(!other.cancelled() && off.lock().len() == 2, "another source has its own cap");
        // An answer makes room.
        asking.answered(&calls[5]);
        ask(1, 100);
        assert_eq!(off.lock().len(), 2);
    }
}
