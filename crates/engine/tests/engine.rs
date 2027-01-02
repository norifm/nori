//! The engine end to end on the virtual clock: WAV songs from a counting fake server, a recording card,
//! and `nori_player::sim` as the reference it must match sample for sample. Tests wait with
//! [`Rig::wait_for`] and [`Rig::run`], never real sleeps.

use nori_player::key::ItemKey;
use crate::common;

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::{Signal, Stepper, Virtual};
use nori_engine::{App, AudioOutput, Body, ByteSource, Config, Device, DeviceWatch, Engine, Event, Feed, Library, Located, OutputFacts, OutputFormat, OutputKind, Settings, Source, State, Store};
use nori_player::automix::analysis::Analyzer;
use nori_player::automix::eval::Rng;
use nori_player::automix::ANALYSIS_VERSION;
use nori_player::engine::{Host, Plan};
use nori_player::playlist::Playlist;
use nori_player::sim::{self, prefs_off, Audio};
use nori_player::compressor::CompressorPreset;
use nori_player::dsp::Effects;
use nori_player::pipeline::ChainSettings;
use common::reference::{self, Change};
use nori_player::transitions::{TransitionPrefs, WindowSong};
use nori_player::types::TrackAnalysis;
use parking_lot::Mutex;

#[cfg(feature = "plugins")]
#[path = "receiver.rs"]
mod receiver;

const RATE: u32 = 44_100;

/// Music-like samples unique per seed (partials and noise), made once per length and seed.
fn music(secs: f64, seed: u64) -> Vec<i16> {
    type Made = Vec<((u64, u64), Arc<Vec<i16>>)>;
    static MADE: std::sync::Mutex<Made> = std::sync::Mutex::new(Vec::new());
    let key = (secs.to_bits(), seed);
    if let Some((_, m)) = MADE.lock().unwrap().iter().find(|(k, _)| *k == key) {
        return m.to_vec();
    }
    let m = Arc::new(make_music(secs, seed));
    MADE.lock().unwrap().push((key, m.clone()));
    m.to_vec()
}

fn make_music(secs: f64, seed: u64) -> Vec<i16> {
    let mut r = Rng(seed);
    let hz = [110.0, 331.0, 1250.0].map(|h| h * (1.0 + seed as f64 * 0.01));
    // Each partial's (cos, sin), turned by its step each frame: a sine without computing one per frame.
    let turn = hz.map(|h| (std::f64::consts::TAU * h / RATE as f64).sin_cos());
    let mut phase = [(1.0f64, 0.0f64); 3];
    let n = (secs * RATE as f64) as usize;
    let mut out = Vec::with_capacity(n * 2);
    for _ in 0..n {
        let mut v = 0.0;
        for (k, ((c, s), (ds, dc))) in phase.iter_mut().zip(turn).enumerate() {
            v += *s * 0.2 / (k + 1) as f64;
            (*c, *s) = (*c * dc - *s * ds, *s * dc + *c * ds);
        }
        out.push(((v + 0.02 * r.signed()) * 32767.0) as i16);
        out.push(((v * 0.8 - 0.02 * r.signed()) * 32767.0) as i16);
    }
    out
}

fn wav(samples: &[i16]) -> Vec<u8> {
    common::wav(RATE, samples)
}

fn wav24(samples: &[i32]) -> Vec<u8> {
    common::wav_bits(RATE, 24, samples)
}

/// A file's bytes, shared between requests.
struct Bytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

type ProgressLog = Arc<Mutex<Vec<(i64, nori_player::pipeline::ProgressState)>>>;

/// A server with ranges that records each request and its offset.
#[derive(Default)]
struct Server {
    progress: Mutex<Option<ProgressLog>>,
    resume: Mutex<Option<u64>>,
    playback_copy: Mutex<Option<(String, String)>>,
    files: Mutex<Vec<(String, Arc<Vec<u8>>)>>,
    requests: Mutex<Vec<(String, u64)>>,
    /// The next song for which a disk prefetch plan is active.
    ahead: Mutex<Option<ItemKey>>,
    /// Songs whose answer is delayed this long on the rig's clock.
    slow: Mutex<Vec<(String, Duration)>>,
    clock: Mutex<Option<Virtual>>,
    /// Songs whose connection breaks at this byte, for good.
    cut: Mutex<Vec<(String, u64)>>,
    /// Songs whose first answer breaks at this byte and whose later answers come this long after.
    gap: Mutex<Vec<(String, u64, Duration)>>,
    /// Plain answers the loader let go of (read whole, or given up).
    let_go: Arc<Signal>,
    /// Songs whose bytes arrive at a rate on the rig's clock: from each byte on, so many a second.
    paced: Mutex<Vec<(String, Rates)>>,
    /// Songs transcoded on request (16-bit stereo WAV at [`RATE`]): `&timeOffset=<s>` starts one there,
    /// with no length, unless the server ignores it and sends the whole file.
    transcodes: Mutex<Vec<String>>,
    ignores_offsets: AtomicBool,
    /// Songs the library cannot locate: their source left the profile.
    gone: Mutex<Vec<String>>,
    /// Every stream is answered with this HTTP status (a failing gateway, a refused login) until this time
    /// on the rig's clock, ns.
    refusing: Mutex<Option<(u16, i64)>>,
    /// This song's first answer breaks at the byte, and its next request starts [`Server::refusing`] with
    /// the status for the time.
    outage: Mutex<Option<(String, u64, u16, Duration)>>,
    /// This song's first answer breaks at the byte, and its next request is answered as a jam guest's
    /// resolver answers when that way is refused and another is left ([`nori_engine::OpenError::Moved`]).
    moves: Mutex<Option<(String, u64)>>,
    /// Requests answered with an error status, and when, ms on the rig's clock.
    refused: Mutex<Vec<(String, i64)>>,
    /// Songs streamed from another address now (another quality chosen): id, address.
    moved: Mutex<Vec<(String, String)>>,
    /// URLs answered 403 for good, as YouTube answers the stream URL of a visitor it serves only a
    /// minute of.
    forbidden: Mutex<Vec<String>>,
    /// How a request from a later byte is answered.
    ranges: Mutex<Ranges>,
    /// Songs fetched whole from their start ([`ByteSource::whole`]).
    whole: Mutex<Vec<String>>,
}

/// How a server answers a request for a song from a later byte.
#[derive(Debug, Clone, Copy, Default)]
enum Ranges {
    /// With the song from there.
    #[default]
    Kept,
    /// With the whole song.
    Ignored,
    /// With the song from there, labeled as the whole file (octo-fiesta in front of Navidrome).
    PartAsWhole,
}

impl Server {
    /// Every stream answered with `status` for good.
    fn refuse(&self, status: u16) {
        *self.refusing.lock() = Some((status, i64::MAX));
    }

    /// When song `id` was refused, ms on the rig's clock.
    fn refused_at(&self, id: &str) -> Vec<i64> {
        self.refused.lock().iter().filter(|(u, _)| u == id).map(|r| r.1).collect()
    }
}

/// From each byte on, so many bytes a second.
type Rates = Vec<(u64, u64)>;

/// A body arriving at the rates `steps` set (from a byte on, bytes a second of the clock) in reads of
/// [`PACED_READ`], timed from when it opened.
struct Paced {
    inner: Cursor<Bytes>,
    delivery: common::Delivery,
    steps: Rates,
    /// When the bytes so far came, ns.
    at_ns: i64,
}

const PACED_READ: usize = 16 * 1024;

impl std::io::Read for Paced {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let at = self.inner.position();
        let rate = self.steps.iter().rev().find(|(from, _)| *from <= at).map_or(u64::MAX, |s| s.1);
        let n = buf.len().min(PACED_READ);
        let got = self.inner.read(&mut buf[..n])?;
        self.at_ns += (got as u128 * 1_000_000_000 / rate as u128) as i64;
        self.delivery.at(self.at_ns);
        Ok(got)
    }
}

/// A plain answer, telling the server when it is let go of.
struct Answer(Cursor<Bytes>, Arc<Signal>);

impl std::io::Read for Answer {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        self.1.bump();
    }
}

/// A body that errors at the cut.
struct Broken(Cursor<Bytes>, u64);

impl std::io::Read for Broken {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.1.saturating_sub(self.0.position());
        if left == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "reset"));
        }
        let n = buf.len().min(left as usize);
        self.0.read(&mut buf[..n])
    }
}

impl ByteSource for Server {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        self.requests.lock().push((url.to_string(), from));
        let first = self.requests.lock().iter().filter(|(u, _)| u == url).count() == 1;
        let now_ns = self.clock.lock().as_ref().map_or(0, |c| c.now_ns());
        let outage = self.outage.lock().clone().filter(|o| o.0 == url);
        if let Some((_, _, status, d)) = outage.clone().filter(|_| !first) {
            *self.outage.lock() = None;
            *self.refusing.lock() = Some((status, now_ns + d.as_nanos() as i64));
        }
        let moves = self.moves.lock().clone().filter(|m| m.0 == url);
        if moves.is_some() && !first {
            *self.moves.lock() = None;
            return Err(nori_engine::OpenError::Moved);
        }
        if let Some((status, _)) = self.refusing.lock().filter(|r| now_ns < r.1) {
            self.refused.lock().push((url.to_string(), now_ns / 1_000_000));
            return Err(nori_engine::OpenError::Status(status));
        }
        if self.forbidden.lock().iter().any(|u| u == url) {
            self.refused.lock().push((url.to_string(), now_ns / 1_000_000));
            return Err(nori_engine::OpenError::Status(403));
        }
        let gap = self.gap.lock().iter().find(|(u, ..)| u == url).map(|g| (g.1, g.2));
        let slow = match gap {
            Some((_, d)) if !first => Some(d),
            _ => self.slow.lock().iter().find(|(u, _)| u == url).map(|s| s.1),
        };
        let clock = self.clock.lock().clone();
        if let (Some(d), Some(clock)) = (slow, clock) {
            clock.wait_until(clock.now_ns() + d.as_nanos() as i64);
        }
        if let Some((id, secs)) = url.split_once("&timeOffset=").filter(|(id, _)| self.transcodes.lock().iter().any(|t| t == id)) {
            let file = self.files.lock().iter().find(|(u, _)| u == id).map(|(_, f)| f.clone()).ok_or("404")?;
            if self.ignores_offsets.load(Ordering::Relaxed) {
                let mut c = Cursor::new(Bytes(file.clone()));
                c.set_position(from);
                let len = Some(file.len() as u64);
                if let (Some(steps), Some(clock)) = (self.paced.lock().iter().find(|(u, _)| u == id).map(|p| p.1.clone()), self.clock.lock().clone()) {
                    return Ok(Body { start: from, len, reader: Box::new(Paced { inner: c, delivery: clock.delivery(), steps, at_ns: clock.now_ns() }) });
                }
                return Ok(Body { start: from, len, reader: Box::new(c) });
            }
            let skip = secs.parse::<usize>().map_err(|e| e.to_string())? * RATE as usize * 4;
            let samples: Vec<i16> = file[44 + skip..].as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b)).collect();
            let started = Arc::new(wav(&samples));
            let mut c = Cursor::new(Bytes(started));
            c.set_position(from);
            return Ok(Body { start: from, len: None, reader: Box::new(c) });
        }
        let file = self.files.lock().iter().find(|(u, _)| u == url).map(|(_, f)| f.clone()).ok_or("404")?;
        let len = file.len() as u64;
        let mut c = Cursor::new(Bytes(file));
        // Where the body starts in the song, and the length the answer says.
        let (start, said) = match *self.ranges.lock() {
            Ranges::Kept => (from, len),
            Ranges::Ignored => (0, len),
            Ranges::PartAsWhole => (0, len - from),
        };
        c.set_position(if matches!(*self.ranges.lock(), Ranges::Ignored) { 0 } else { from });
        if let (Some(steps), Some(clock)) = (self.paced.lock().iter().find(|(u, _)| u == url).map(|p| p.1.clone()), self.clock.lock().clone()) {
            let reader = Paced { inner: c, delivery: clock.delivery(), steps, at_ns: clock.now_ns() };
            return Ok(Body { start, len: Some(said), reader: Box::new(reader) });
        }
        if start != from {
            return Ok(Body { start, len: Some(said), reader: Box::new(c) });
        }
        if let Some(at) = gap.map(|g| g.0).or(outage.map(|o| o.1)).or(moves.map(|m| m.1)).filter(|_| first) {
            return Ok(Body { start: from, len: Some(len), reader: Box::new(Broken(c, at)) });
        }
        if let Some(at) = self.cut.lock().iter().find(|(u, _)| u == url).map(|s| s.1) {
            if from >= at {
                return Err("connection refused".into());
            }
            return Ok(Body { start: from, len: Some(len), reader: Box::new(Broken(c, at)) });
        }
        Ok(Body { start: from, len: Some(len), reader: Box::new(Answer(c, self.let_go.clone())) })
    }

    fn whole(&self, url: &str) -> bool {
        self.whole.lock().iter().any(|w| w == url)
    }
}

/// A shared playlist the test edits, and the songs skipped on arrival (explicit ones).
struct TestQueue {
    list: Arc<Mutex<Playlist>>,
    skip: Vec<String>,
}

impl nori_engine::Queue for TestQueue {
    fn read<R>(&self, f: impl FnOnce(&Playlist) -> R) -> R {
        f(&self.list.lock())
    }

    fn moved_to(&mut self, index: usize) {
        self.list.lock().moved_to(index);
    }

    fn skips(&self, list: &Playlist, index: usize) -> bool {
        self.skip.contains(&list.ids()[index].id) && list.next_of(index, list.repeat()).is_some()
    }
}

/// What a test sets up beyond the songs.
#[derive(Default)]
struct Extra {
    float: bool,
    skip: Vec<String>,
    server: Arc<Server>,
    /// A stream cache for the songs.
    store: Option<Arc<Store>>,
    /// The songs are on disk, each cut into [`PIECES`] files.
    on_disk: bool,
    /// Idle release, ms.
    idle_release_ms: Option<i64>,
    /// Music seconds per [`Rig::wait_for`] second (default 20).
    pace: Option<f64>,
    /// Memory class, MB (default 256).
    memory_mb: Option<u32>,
    /// The ring is filled this far ahead, µs (default: what the card asks for).
    ahead_us: Option<i64>,
    watch: Option<Arc<dyn nori_engine::watch::Watch>>,
    /// The device holds this much music taken from the ring before it plays it, ms, as a phone's
    /// AudioTrack does; [`SHALLOW_MS`] at most while shallow.
    hold_ms: Option<usize>,
    /// The device takes 16-bit samples from a 48 kHz mixer, as a phone's AudioTrack does.
    phone: bool,
    /// The engine writes the device itself, 12 s of it, as it does an AudioTrack ([`LongTrack`]).
    direct: bool,
    /// The songs' file type (default WAV).
    hint: Option<&'static str>,
    /// The device pulls this many frames a period and plays each pull this many µs later, as a cpal
    /// stream does.
    periods: Option<(usize, u64)>,
    /// A provider resolving the songs' ids, as their addresses, to the URLs the server answers, as a
    /// plugin's songs are.
    #[cfg(feature = "core")]
    resolver: Option<Arc<dyn nori_core::providers::ResolveStream>>,
}

/// Files each song is cut into with [`Extra::on_disk`].
const PIECES: usize = 3;

struct Songs {
    server: Arc<Server>,
    #[cfg(feature = "core")]
    resolver: Option<Arc<dyn nori_core::providers::ResolveStream>>,
    lengths: Vec<(String, i64)>,
    store: Option<Arc<Store>>,
    pieces: Option<Arc<nori_testdir::TempDir>>,
    hint: &'static str,
}

impl Library for Songs {
    fn request_resume(&self, _: &ItemKey, request: &mut dyn FnMut() -> nori_player::pipeline::Resume) {
        if let Some(ms) = *self.server.resume.lock() {
            request().answer(Some(ms));
        }
    }

    fn progress_writer(&self, _: &ItemKey) -> Option<nori_engine::library::ProgressWriter> {
        let saved = self.server.progress.lock().clone()?;
        Some(Box::new(move |ms, state| saved.lock().push((ms, state))))
    }

    fn playback_copy(&mut self, id: &ItemKey) -> Option<Located> {
        let (original, other) = self.server.playback_copy.lock().clone()?;
        if original != id.id { return None }
        #[cfg(feature = "core")]
        if let Some(resolver) = &self.resolver {
            return Some(nori_engine::core::lookup_stream(self.server.clone(), other, resolver.clone()));
        }
        self.locate(&ItemKey::own(other)).ok()
    }

    fn locate(&mut self, id_key: &ItemKey) -> Result<Located, String> {
        let id = id_key.id.as_str();
        if self.server.gone.lock().iter().any(|g| g == id) {
            return Err(format!("{id}: its source is not the profile's"));
        }
        let duration_ms = self.lengths.iter().find(|(i, _)| i == id).map(|s| s.1);
        #[cfg(feature = "core")]
        let bytes: Arc<dyn ByteSource> = match &self.resolver {
            Some(r) => Arc::new(nori_engine::core::Resolving::new(self.server.clone(), r.clone())),
            None => self.server.clone(),
        };
        #[cfg(not(feature = "core"))]
        let bytes: Arc<dyn ByteSource> = self.server.clone();
        let url = self.server.moved.lock().iter().find(|(i, _)| i == id).map_or(id.to_string(), |m| m.1.clone());
        let source = match (&self.store, &self.pieces) {
            (_, Some(dir)) => Source::File((0..PIECES).map(|k| dir.join(format!("{id}.{k}"))).collect()),
            (Some(store), None) => Source::Cached { key: format!("{url}:0"), url, bytes, store: store.clone() },
            (None, None) => Source::Url { url, bytes },
        };
        let from_second = self.server.transcodes.lock().iter().any(|t| t == id).then(|| nori_engine::FromSecond { url: id.to_string(), bytes: self.server.clone() });
        Ok(Located { source, hint: Some(self.hint.into()), duration_ms, estimated: false, from_second })
    }

    fn ahead(&mut self, next: &ItemKey) {
        *self.server.ahead.lock() = Some(next.clone());
    }

    fn cancel_ahead(&mut self) {
        *self.server.ahead.lock() = None;
    }

    fn about(&self, id_key: &ItemKey) -> WindowSong {
        let id = id_key.id.as_str();
        let duration_ms = self.lengths.iter().find(|(i, _)| i == id).map_or(0, |s| s.1);
        WindowSong { id: ItemKey::own(id), title: id.into(), duration_ms, ..Default::default() }
    }
}

/// The card's puller: what it pulls from and everything it played; `underruns` counts short pulls.
struct Card {
    device: Option<String>,
    disconnected: Option<String>,
    feed: Option<Feed>,
    /// The rate of an output written directly, which has no feed here.
    rate: Option<u32>,
    /// Pulling began (once a block was there).
    started: bool,
    playing: bool,
    /// Takes float, recorded in `heard_f`.
    float: bool,
    /// [`Extra::phone`].
    phone: bool,
    due_ns: i64,
    heard: Arc<Mutex<Vec<i16>>>,
    heard_f: Arc<Mutex<Vec<f32>>>,
    underruns: Arc<AtomicU64>,
    /// Set by a test: the device dies at its next pull, reporting `failure`.
    die: Arc<AtomicBool>,
    failure: Arc<Mutex<Option<String>>>,
    warning: Option<String>,
    block: Vec<i16>,
    floats: Vec<f32>,
    /// Frames it holds before playing them deep ([`Extra::hold_ms`]) and now, and those it holds.
    deep: usize,
    hold: usize,
    held: std::collections::VecDeque<i16>,
    /// Pulls as a cpal stream does ([`Extra::periods`]), saying in `said` when each pull is heard.
    periods: Option<(usize, u64)>,
    said: Arc<nori_engine::Heard>,
    now_us: u64,
    /// With [`Extra::periods`]: when the last music louder than a whisper is heard, and when the device
    /// last paused.
    loud_until_us: u64,
    paused_us: u64,
    /// With [`Extra::periods`]: each pull's frames and when it is heard, µs.
    pulls: Vec<(u64, usize)>,
}

/// Frames the card pulls at a time.
const BLOCK: usize = 128;
/// What a holding card holds while shallow, ms: a phone's track over Bluetooth.
const SHALLOW_MS: usize = 400;

impl common::Device for Card {
    fn due_ns(&self) -> i64 {
        self.due_ns
    }

    fn tick(&mut self, now_ns: i64) -> bool {
        let rate = self.feed.as_ref().map_or(RATE, |f| f.format().rate);
        self.now_us = (now_ns / 1000) as u64;
        if let Some((frames, delay_us)) = self.periods {
            self.due_ns = now_ns + (frames as i64 * 1_000_000_000) / rate as i64;
            let Some(feed) = self.feed.as_mut().filter(|_| self.playing) else { return false };
            let waits = feed.engine_waits();
            self.block.resize(frames * feed.format().channels, 0);
            let got = feed.pull_i16(&mut self.block);
            self.said.pulled(self.now_us + delay_us, got, rate, feed.taken());
            self.pulls.push((self.now_us + delay_us, got));
            let ch = feed.format().channels;
            if let Some(last) = self.block[..got * ch].iter().rposition(|v| v.abs() >= 100) {
                self.loud_until_us = self.now_us + delay_us + (last / ch) as u64 * 1_000_000 / rate as u64;
            }
            self.heard.lock().extend_from_slice(&self.block[..got * feed.format().channels]);
            return waits && !feed.engine_waits();
        }
        self.due_ns = now_ns + (BLOCK as i64 * 1_000_000_000) / rate as i64;
        let Some(feed) = self.feed.as_mut() else { return false };
        if self.die.swap(false, Ordering::AcqRel) {
            self.disconnected = self.device.clone();
            *self.failure.lock() = Some("the sound server died".into());
            feed.wake_engine();
            self.feed = None;
            return true;
        }
        if !self.playing || (!self.started && feed.available() < BLOCK) {
            return false;
        }
        self.started = true;
        // A device holding music plays on from it, whatever the ring holds; it counts its own underruns.
        if self.deep > 0 {
            return self.held_tick();
        }
        // Short of a block: count an underrun rather than record silence.
        if feed.available() < BLOCK && !feed.ending() {
            self.underruns.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let ch = feed.format().channels;
        let waits = feed.engine_waits();
        if self.float {
            self.floats.resize(BLOCK * ch, 0.0);
            let got = feed.pull(&mut self.floats);
            let n = if feed.ending() { got } else { BLOCK };
            self.heard_f.lock().extend_from_slice(&self.floats[..n * ch]);
        } else {
            self.block.resize(BLOCK * ch, 0);
            let got = feed.pull_i16(&mut self.block);
            let n = if feed.ending() { got } else { BLOCK };
            self.heard.lock().extend_from_slice(&self.block[..n * ch]);
        }
        waits && !feed.engine_waits()
    }
}

impl Card {
    /// A device holding music: keeps [`Card::hold`] frames taken ahead, plays a block of them. On a
    /// flush it drops what it holds and gives back what it did not play.
    fn held_tick(&mut self) -> bool {
        let Some(feed) = self.feed.as_mut() else { return false };
        let ch = feed.format().channels;
        // The engine sleeps through the tick: only a pull clears its wait.
        let waits = feed.engine_waits();
        // An empty pull surfaces a flush the device was told of, as Android's writer does on each wake.
        feed.pull_i16(&mut []);
        if feed.flushed() {
            feed.rewind((self.held.len() / ch) as u64);
            self.held.clear();
        }
        while self.held.len() / ch < self.hold && feed.available() > 0 {
            self.block.resize(BLOCK * ch, 0);
            let got = feed.pull_i16(&mut self.block);
            if feed.flushed() {
                let back = self.held.len() / ch + got;
                self.held.clear();
                feed.rewind(back as u64);
                continue;
            }
            self.held.extend(&self.block[..got * ch]);
        }
        let n = (BLOCK * ch).min(self.held.len());
        if n < BLOCK * ch && !feed.ending() {
            self.underruns.fetch_add(1, Ordering::Relaxed);
        }
        self.heard.lock().extend(self.held.drain(..n));
        waits && !feed.engine_waits()
    }
}

/// The recording output ([`Card`]).
struct Recorder {
    wanted: Option<String>,
    card: Arc<Mutex<Card>>,
    /// Opens and closes.
    opened: Arc<AtomicU64>,
    shut: Arc<AtomicU64>,
    /// The engine's device watcher.
    watch: Arc<Mutex<Option<DeviceWatch>>>,
    /// Flushes.
    flushes: Arc<AtomicU64>,
    /// The device is kept shallow (tuning).
    shallow: Arc<AtomicBool>,
    ahead_us: Option<i64>,
}

impl Recorder {
    fn new(card: Arc<Mutex<Card>>) -> Self {
        Self { wanted: None, card, opened: Arc::default(), shut: Arc::default(), watch: Arc::default(), flushes: Arc::default(), shallow: Arc::default(), ahead_us: None }
    }
}

impl AudioOutput for Recorder {
    fn select_output(&mut self, device: Option<&str>) -> bool {
        let changed = self.wanted.as_deref() != device;
        self.wanted = device.map(str::to_owned);
        changed
    }

    fn watch(&mut self, changed: DeviceWatch) {
        *self.watch.lock() = Some(changed);
    }

    fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
        self.opened.fetch_add(1, Ordering::Relaxed);
        let mut card = self.card.lock();
        if let Some(name) = self.wanted.as_ref().filter(|n| Some(*n) == card.disconnected.as_ref()) {
            return Err(format!("disconnected: {name}"));
        }
        card.device = self.wanted.clone();
        Ok(want)
    }

    fn start(&mut self, feed: Feed) -> Result<(), String> {
        let mut c = self.card.lock();
        c.said.follow(feed.pulled());
        c.feed = Some(feed);
        c.started = false;
        Ok(())
    }

    fn pause(&mut self) {
        let mut c = self.card.lock();
        c.playing = false;
        c.paused_us = c.now_us;
    }

    fn resume(&mut self) {
        self.card.lock().playing = true;
    }

    fn latency_us(&self) -> u64 {
        let c = self.card.lock();
        if c.periods.is_some() {
            return c.said.left_us(c.now_us);
        }
        (c.held.len() / 2) as u64 * 1_000_000 / RATE as u64
    }

    fn rewind_us(&self) -> u64 {
        self.card.lock().deep as u64 * 1_000_000 / RATE as u64
    }

    fn ahead_us(&self) -> i64 {
        let deep = self.card.lock().deep > 0;
        self.ahead_us.unwrap_or(if deep { nori_player::burst::BUFFER_US } else { nori_player::burst::SHORT_BUFFER_US })
    }

    fn depth_us(&self) -> i64 {
        let c = self.card.lock();
        if c.phone { c.deep as i64 * 1_000_000 / RATE as i64 } else { 0 }
    }

    fn holding(&self) -> bool {
        let c = self.card.lock();
        if c.periods.is_some() {
            return c.said.left_us(c.now_us) > 0;
        }
        !c.held.is_empty()
    }

    fn takes_float(&mut self) -> bool {
        self.card.lock().float
    }

    fn mixer_rate(&self) -> u32 {
        if self.card.lock().phone { 48_000 } else { 0 }
    }

    fn take_warning(&mut self) -> Option<String> {
        self.card.lock().warning.take()
    }

    fn failed(&mut self) -> Option<String> {
        self.card.lock().failure.lock().take()
    }

    fn flush(&mut self) {
        self.flushes.fetch_add(1, Ordering::Relaxed);
    }

    /// Shallow, it takes no more until it has played down to [`SHALLOW_MS`].
    fn shallow(&mut self, on: bool) {
        self.shallow.store(on, Ordering::Relaxed);
        let mut c = self.card.lock();
        c.hold = if on { c.deep.min(SHALLOW_MS * RATE as usize / 1000) } else { c.deep };
    }

    fn close(&mut self) {
        self.shut.fetch_add(1, Ordering::Relaxed);
        self.card.lock().feed = None;
    }
}

struct Rig {
    engine: Arc<Engine>,
    /// Each state the engine said, with the place its status held as it said it: what a client reads.
    states: Arc<Mutex<Vec<(State, i64)>>>,
    time: Stepper<Card>,
    pace: f64,
    opened: Arc<AtomicU64>,
    shut: Arc<AtomicU64>,
    watch: Arc<Mutex<Option<DeviceWatch>>>,
    heard: Arc<Mutex<Vec<i16>>>,
    heard_f: Arc<Mutex<Vec<f32>>>,
    underruns: Arc<AtomicU64>,
    server: Arc<Server>,
    events: Arc<Mutex<Vec<Event>>>,
    die: Arc<AtomicBool>,
    flushes: Arc<AtomicU64>,
    shallow: Arc<AtomicBool>,
    card: Arc<Mutex<Card>>,
    /// The queue: edit, then [`Engine::queue_changed`].
    queue: Arc<Mutex<Playlist>>,
}

impl Rig {
    fn new(songs: &[(&str, &[i16])], prefs: TransitionPrefs, settings: Settings) -> Rig {
        let mut app = sim::App::new();
        app.prefs = prefs;
        Rig::with_app(songs, app, settings)
    }

    fn with_app(songs: &[(&str, &[i16])], app: impl App + Send + 'static, settings: Settings) -> Rig {
        let files = songs.iter().map(|(id, s)| (id.to_string(), wav(s), (s.len() / 2) as i64 * 1000 / RATE as i64)).collect();
        Rig::build(files, app, settings, Extra::default())
    }

    /// Songs as (id, file, length ms).
    fn build(files: Vec<(String, Vec<u8>, i64)>, app: impl App + Send + 'static, settings: Settings, extra: Extra) -> Rig {
        let Extra { float, skip, server, store, on_disk, idle_release_ms, pace, memory_mb, ahead_us, watch: watching, hold_ms, phone, direct, hint, periods, #[cfg(feature = "core")] resolver } = extra;
        for (id, f, _) in &files {
            server.files.lock().push((id.clone(), Arc::new(f.clone())));
        }
        let pieces = on_disk.then(|| Arc::new(nori_testdir::TempDir::new("pieces")));
        for (dir, (id, f, _)) in pieces.iter().flat_map(|d| files.iter().map(move |f| (d, f))) {
            for (k, piece) in f.chunks(f.len().div_ceil(PIECES)).enumerate() {
                std::fs::write(dir.join(format!("{id}.{k}")), piece).unwrap();
            }
        }
        let lengths = files.iter().map(|(id, _, ms)| (id.clone(), *ms)).collect();
        let mut list = Playlist::default();
        list.set(files.iter().map(|(id, _, _)| id.clone()).map(ItemKey::own).collect(), Some(0), false, 0);
        let list = Arc::new(Mutex::new(list));
        let queue = TestQueue { list: list.clone(), skip };
        let heard = Arc::new(Mutex::new(Vec::new()));
        let heard_f = Arc::new(Mutex::new(Vec::new()));
        let underruns = Arc::new(AtomicU64::new(0));
        let die = Arc::new(AtomicBool::new(false));
        let card = Arc::new(Mutex::new(Card {
            device: None,
            disconnected: None,
            feed: None,
            rate: None,
            started: false,
            playing: false,
            float,
            phone,
            due_ns: 0,
            heard: heard.clone(),
            heard_f: heard_f.clone(),
            underruns: underruns.clone(),
            die: die.clone(),
            failure: Arc::default(),
            warning: None,
            block: Vec::new(),
            floats: Vec::new(),
            deep: hold_ms.unwrap_or(0) * RATE as usize / 1000,
            hold: hold_ms.unwrap_or(0) * RATE as usize / 1000,
            held: Default::default(),
            periods,
            said: Arc::default(),
            now_us: 0,
            loud_until_us: 0,
            paused_us: 0,
            pulls: Vec::new(),
        }));
        let out = Recorder { ahead_us, ..Recorder::new(card.clone()) };
        let (opened, shut, watch, flushes, shallow) = (out.opened.clone(), out.shut.clone(), out.watch.clone(), out.flushes.clone(), out.shallow.clone());
        let clock = Virtual::default();
        *server.clock.lock() = Some(clock.clone());
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let states = Arc::new(Mutex::new(Vec::new()));
        let (me, said) = (Arc::new(std::sync::OnceLock::<std::sync::Weak<Engine>>::new()), states.clone());
        let reader = me.clone();
        let library = Songs { server: server.clone(), #[cfg(feature = "core")] resolver, lengths, store, pieces, hint: hint.unwrap_or("wav") };
        let mut config = Config { memory_mb: memory_mb.unwrap_or(256), settings, watch: watching.map(nori_engine::watch::Watcher), ..Config::default() };
        config.idle_release_ms = idle_release_ms.unwrap_or(config.idle_release_ms);
        let out: Box<dyn AudioOutput> = if direct { Box::new(LongTrack::new(card.clone(), clock.clone())) } else { Box::new(out) };
        let engine = Engine::start_on(library, app, queue, out, None, config, clock.clone(), move |e| {
            if let (Event::State(s), Some(engine)) = (&e, reader.get().and_then(std::sync::Weak::upgrade)) {
                said.lock().push((*s, engine.status().position_ms));
            }
            seen.lock().push(e)
        });
        let engine = Arc::new(engine);
        me.set(Arc::downgrade(&engine)).ok();
        let time = Stepper::new(clock, card.clone());
        Rig { engine, states, time, pace: pace.unwrap_or(20.0), opened, shut, watch, heard, heard_f, underruns, server, events, die, flushes, shallow, card, queue: list }
    }

    /// Underruns so far.
    fn waits(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    /// Runs until `done`, at most `secs` scaled by [`Extra::pace`].
    fn wait_for(&self, secs: u64, mut done: impl FnMut(&Rig) -> bool) -> bool {
        self.time.until(Duration::from_secs_f64(secs as f64 * self.pace), || done(self))
    }

    /// Runs for `ms`.
    fn run(&self, ms: u64) {
        self.time.run(Duration::from_millis(ms));
    }

    /// The clock, ms.
    fn now_ms(&self) -> i64 {
        self.time.clock.now_ns() / 1_000_000
    }

    fn ended(&self) -> bool {
        self.events.lock().contains(&Event::State(State::Ended))
    }
}

/// What `sim::Player` plays of the same songs.
fn simulated(songs: &[(&str, &[i16])], prefs: TransitionPrefs) -> Vec<i16> {
    let tracks = songs.iter().map(|(id, s)| sim::Track::new(id, Audio::pcm(RATE, 2, s))).collect();
    let mut p = sim::Player::with_prefs(tracks, prefs);
    p.play_from(0);
    assert!(p.run_to_end(600_000));
    p.sink.heard_samples()
}

fn crossfade(secs: i32) -> TransitionPrefs {
    TransitionPrefs { crossfade_s: secs, keep_albums: true, ..prefs_off() }
}

#[test]
fn indexed_skip_is_prompt() {
    let (a, b) = (music(20.0, 91), music(20.0, 92));
    let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    let from = rig.heard.lock().len();
    rig.engine.skip_to(1, 0);
    assert!(rig.time.until(Duration::from_millis(80), || {
        rig.heard.lock()[from..].windows(128).any(|samples| samples == &b[..128])
    }), "the next song is audible within 80 ms with fades off");
}

#[test]
fn paused_jump_fetches_nothing() {
    let (a, b, c) = (music(20.0, 91), music(20.0, 92), music(20.0, 93));
    let rig = Rig::new(&[("a", &a), ("b", &b), ("c", &c)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    let asked = rig.server.requests.lock().len();
    rig.engine.go_to(1, 0);
    rig.engine.seek(5_000);
    assert!(rig.wait_for(5, |r| { let s = r.engine.status(); s.index == Some(1) && s.position_ms == 5_000 }), "the screen is told the place at once: {:?}", rig.engine.status());
    rig.run(6_000);
    assert_eq!(rig.engine.status().state, State::Paused, "still paused");
    assert_eq!(rig.server.requests.lock().len(), asked, "nothing fetched for a place nobody listens to yet");
    let heard = rig.heard.lock().len();
    rig.engine.play();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > heard + 2 * RATE as usize), "play goes there");
    let played = rig.heard.lock()[heard..heard + 2 * RATE as usize].to_vec();
    let from = 5 * RATE as usize * 2;
    assert!(b[from..from + 2 * RATE as usize] == played[..], "b from five seconds in");
    // Paused, a skip also plays.
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    rig.engine.next();
    assert!(rig.wait_for(5, |r| { let s = r.engine.status(); s.state == State::Playing && s.index == Some(2) }), "{:?}", rig.engine.status());
}

#[test]
fn paused_skips_wrap_under_repeat_one() {
    let (a, b) = (music(20.0, 91), music(20.0, 92));
    for next in [true, false] {
        let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings::default());
        rig.engine.set_repeat(nori_player::playlist::REPEAT_ONE);
        rig.engine.park_at(usize::from(next), 0);
        let (want, song) = if next {
            rig.engine.next();
            (0, &a)
        } else {
            rig.engine.previous();
            (1, &b)
        };
        assert!(rig.wait_for(5, |r| r.heard.lock().len() > RATE as usize));
        assert_eq!(rig.engine.status().index, Some(want));
        assert!(rig.heard.lock().starts_with(&song[..RATE as usize]));
    }
}

/// Well into a song, previous restarts it, or goes to the song before with "previous always skips";
/// playing or paused.
#[test]
fn previous_follows_the_setting() {
    let (a, b) = (music(20.0, 97), music(20.0, 98));
    let mut wrong = Vec::new();
    for (always_skips, paused, want) in [(false, false, 1), (true, false, 0), (false, true, 1), (true, true, 0)] {
        let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings { previous_always_skips: always_skips, ..Settings::default() });
        rig.engine.play_at(1, 0);
        assert!(rig.wait_for(10, |r| r.engine.status().position_ms > 5_000));
        if paused {
            rig.engine.pause();
            assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
        }
        rig.engine.previous();
        if !rig.wait_for(5, |r| { let s = r.engine.status(); s.index == Some(want) && s.position_ms < 3_000 }) {
            wrong.push(format!("always skips {always_skips}, paused {paused}: {:?}", rig.engine.status()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn pause_at_end_waits_on_next_song() {
    let (a, b) = (music(30.0, 95), music(4.0, 96));
    let rig = Rig::new(&[("a", &a), ("b", &b)], crossfade(2), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| !r.heard.lock().is_empty()));
    rig.engine.pause_at_end(true);
    assert!(rig.wait_for(10, |r| r.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. }))), "{:?}", rig.events.lock());
    assert!(rig.wait_for(5, |r| { let s = r.engine.status(); s.state == State::Paused && s.index == Some(1) && s.position_ms == 0 }), "{:?}", rig.engine.status());
    let heard = rig.heard.lock().clone();
    // The recorder may miss a frame as the output pauses.
    assert!(heard.len() <= a.len() && heard.len() + 8 >= a.len() && heard[..] == a[..heard.len()], "a to its end, nothing of b and no mix into it: {} of {} samples", heard.len(), a.len());
    rig.engine.play();
    assert!(rig.wait_for(10, Rig::ended), "play goes on with b");
    assert!(rig.heard.lock()[heard.len()..] == b[..], "b from its start");
}

#[test]
fn slow_song_reports_buffering() {
    let a = music(10.0, 81);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let extra = Extra::default();
    extra.server.slow.lock().push(("a".into(), Duration::from_millis(1_500)));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(1, |r| r.engine.status().buffering));
    let mut waiting = rig.engine.status();
    // A redraw between network replies sees the same held position as a controller.
    waiting.at = waiting.at - Duration::from_millis(750);
    assert_eq!(waiting.screen_now().0, waiting.position_now());
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize), "the song plays in the end");
    assert!(rig.wait_for(5, |r| r.events.lock().contains(&Event::Buffering(false))), "{:?}", rig.events.lock());
    let events = rig.events.lock().clone();
    let on = events.iter().position(|e| *e == Event::Buffering(true)).unwrap_or_else(|| panic!("said while it waits: {events:?}"));
    let off = events.iter().position(|e| *e == Event::Buffering(false)).unwrap_or_else(|| panic!("and when it comes: {events:?}"));
    assert!(on < off, "{events:?}");
}

/// A song of 32 KB a second of music (8 kHz stereo) on a link three times as fast, with a round trip of
/// 150 ms.
fn on_a_slow_link(secs: f64, steps: Rates) -> (Rig, Vec<i16>) {
    let a: Vec<i16> = music(secs * 8_000.0 / RATE as f64, 83);
    let extra = Extra::default();
    extra.server.slow.lock().push(("a".into(), Duration::from_millis(150)));
    extra.server.paced.lock().push(("a".into(), steps));
    let file = common::wav(8_000, &a);
    let rig = Rig::build(vec![("a".into(), file, (secs * 1000.0) as i64)], sim::App::new(), Settings::default(), extra);
    (rig, a)
}

#[test]
fn slow_link_plays_once_its_bytes_come_in_time() {
    let (rig, a) = on_a_slow_link(10.0, vec![(0, 100_000)]);
    rig.engine.play_at(0, 0);
    rig.run(2_500);
    // 256 KB would take 2.6 s; a second of music and the rate take well under one.
    let heard_ms = rig.heard.lock().len() as u64 / 2 * 1000 / 8_000;
    assert!(heard_ms >= 600, "{heard_ms} ms of music heard in the first 2.5 s");
    assert!(rig.wait_for(20, Rig::ended));
    assert!(*rig.heard.lock() == a, "all of it, in order");
    assert_eq!(rig.waits(), 0, "never short once it plays");
    let events = rig.events.lock().clone();
    assert_eq!(events.iter().filter(|e| **e == Event::Buffering(true)).count(), 1, "buffering only before the start: {events:?}");
}

#[test]
fn slow_link_fetches_the_next_song_once_this_one_came() {
    let (a, b) = (music(10.0 * 8_000.0 / RATE as f64, 83), music(2.0, 84));
    let extra = Extra::default();
    extra.server.paced.lock().push(("a".into(), vec![(0, 100_000)]));
    let files = vec![("a".into(), common::wav(8_000, &a), 10_000), ("b".into(), wav(&b), 2_000)];
    let rig = Rig::build(files, sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.server.requests.lock().iter().any(|(u, _)| u == "b")));
    // a's 320 KB take 3.2 s.
    assert!(rig.now_ms() >= 3_200, "b fetched at {} ms, while a still came", rig.now_ms());
    assert!(rig.wait_for(20, Rig::ended));
    assert!(rig.heard.lock()[..a.len()] == a[..], "a whole");
}

#[test]
fn slow_link_seek_ahead_asks_from_there() {
    let (rig, a) = on_a_slow_link(30.0, vec![(0, 100_000)]);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > 8_000 * 2));
    // 20 s in is 640 KB, some 500 KB past what came: five seconds of the burst, a request answers in 150 ms.
    rig.engine.seek(20_000);
    let (at, from) = (rig.now_ms(), 20 * 8_000 * 2);
    assert!(rig.wait_for(10, |r| r.heard.lock().windows(256).any(|w| w == &a[from..from + 256])));
    assert!(rig.now_ms() - at < 2_500, "heard from 20 s after {} ms", rig.now_ms() - at);
    assert!(rig.server.requests.lock().iter().any(|(u, f)| u == "a" && *f > 500_000), "{:?}", rig.server.requests.lock());
}

/// A constant-bitrate MP3 of the test tone's frames `copies` times over (about a second each), its LAME
/// Info header made to say the new length, as an encoder writes it.
fn long_mp3(copies: usize) -> Vec<u8> {
    let tone = include_bytes!("../../player/testdata/tone440.mp3");
    let (head, frames) = tone.split_at(417);
    let mut head = head.to_vec();
    let at = head.windows(4).position(|w| w == b"Info").expect("an Info header") + 8;
    let count = u32::from_be_bytes(head[at..at + 4].try_into().unwrap()) as usize * copies;
    let len = head.len() + frames.len() * copies;
    head[at..at + 4].copy_from_slice(&(count as u32).to_be_bytes());
    head[at + 4..at + 8].copy_from_slice(&(len as u32).to_be_bytes());
    for (k, b) in head[at + 8..at + 108].iter_mut().enumerate() {
        *b = (k * 256 / 100) as u8;
    }
    let mut mp3 = head;
    for _ in 0..copies {
        mp3.extend_from_slice(frames);
    }
    mp3
}

/// Jellyfin can send the header while FFmpeg is still encoding the song. The
/// frame and byte counts in the first response are placeholders.
#[test]
fn mp3_transcode_plays_before_the_xing_count_is_known() {
    let mut mp3 = long_mp3(4);
    let tag = mp3.windows(4).position(|w| w == b"Info").unwrap();
    mp3[tag..tag + 4].copy_from_slice(b"Xing");
    mp3[tag + 8..tag + 16].fill(0);
    for from in [0, 1_000] {
        let extra = Extra { hint: Some("mp3"), ..Extra::default() };
        let rig = Rig::build(vec![("a".into(), mp3.clone(), 4_000)], sim::App::new(), Settings::default(), extra);
        rig.engine.play_at(0, from);
        assert!(rig.wait_for(10, |r| r.heard.lock().iter().any(|s| s.unsigned_abs() > 100)), "silent from {from} ms");
    }
}

/// An MP3 not here yet, started mid-way (music handed over from another device, or a seek past what
/// came): its bytes are asked for from about there, not read from the start up to there.
#[test]
fn mp3_opened_mid_way_streams_from_there() {
    let mp3 = long_mp3(30);
    for cached in [false, true] {
        let dir = nori_testdir::TempDir::new("mp3-mid-way");
        let store = cached.then(|| Store::open(dir.path(), 64 << 20).unwrap());
        let extra = Extra { hint: Some("mp3"), store, ..Extra::default() };
        // 128 kbps on a link six times as fast: the 20 s before the place would take 3.2 s to come.
        extra.server.paced.lock().push(("a".into(), vec![(0, 100_000)]));
        let rig = Rig::build(vec![("a".into(), mp3.clone(), 31_000)], sim::App::new(), Settings::default(), extra);
        rig.engine.play_at(0, 20_000);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize), "heard (stream cache: {cached})");
        assert!(rig.now_ms() < 2_000, "heard {} ms after the press (stream cache: {cached})", rig.now_ms());
        let s = rig.engine.status();
        assert!((20_000..22_000).contains(&s.position_ms), "plays from about 20 s: {s:?}");
        assert!(rig.server.requests.lock().iter().any(|(_, f)| *f > 250_000), "asked from about there: {:?}", rig.server.requests.lock());
    }
}

/// A song opened mid-way (a jam's guest joining mid-song) plays from there however its server answers a
/// request from a later byte. One fetched whole, from a server that labels a part as the whole file, is
/// only ever asked for from its start.
#[test]
fn a_song_opened_mid_way_plays_from_there_however_ranges_are_answered() {
    let a = music(24.0, 93);
    for (ranges, whole) in [(Ranges::Kept, false), (Ranges::Ignored, false), (Ranges::PartAsWhole, true)] {
        let extra = Extra::default();
        *extra.server.ranges.lock() = ranges;
        // 16 s of the song take 1.4 s to come.
        extra.server.paced.lock().push(("a".into(), vec![(0, 2_000_000)]));
        if whole {
            extra.server.whole.lock().push("a".into());
        }
        let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), extra);
        rig.engine.play_at(0, 16_000);
        let second = 2 * RATE as usize;
        assert!(rig.wait_for(20, |r| r.heard.lock().len() > 2 * second), "{ranges:?}");
        let from = 16 * second;
        let heard = rig.heard.lock().clone();
        let asked = rig.server.requests.lock().clone();
        assert!(heard[second..2 * second] == a[from + second..from + 2 * second], "{ranges:?}: the song from 16 s");
        if whole {
            assert_eq!(asked, [("a".to_string(), 0)], "{ranges:?}: keep the one request from the start");
        }
    }
}

#[test]
fn transcode_opened_mid_way_streams_from_there() {
    let a = music(60.0, 87);
    for ignored in [false, true] {
        let extra = Extra::default();
        extra.server.transcodes.lock().push("a".into());
        extra.server.ignores_offsets.store(ignored, Ordering::Relaxed);
        // The whole file comes on the clock, so the reader's seek always finds its place still to come.
        extra.server.paced.lock().push(("a".into(), vec![(0, 2_000_000)]));
        let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), extra);
        rig.engine.play_at(0, 40_500);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > 2 * RATE as usize * 2));
        let from = 40_500 * RATE as usize / 1000 * 2;
        let heard = rig.heard.lock().clone();
        assert!(heard[RATE as usize..2 * RATE as usize] == a[from + RATE as usize..from + 2 * RATE as usize], "the song from 40.5 s (offset ignored: {ignored})");
        let s = rig.engine.status();
        assert!((40_500..43_000).contains(&s.position_ms), "the place is the song's: {s:?}");
        let asked = rig.server.requests.lock().clone();
        assert!(asked.iter().all(|r| r.0 == "a&timeOffset=40"), "asked to start at the whole second before: {asked:?}");
        // A server that ignores the offset sends the whole file: the reader seeks in it.
        assert_eq!(asked.len(), if ignored { 2 } else { 1 }, "{asked:?}");
        assert!(rig.wait_for(30, Rig::ended), "and plays to the song's end");
        let heard = rig.heard.lock().len();
        assert!(heard.abs_diff(a.len() - from) <= 2 * BLOCK, "the rest of it: {heard} of {}", a.len() - from);
    }
}

/// The share answers a range with just that part labeled as the whole file.
/// A seek over a large FLAC metadata block must not skip the same bytes twice.
#[cfg(feature = "core")]
#[test]
fn a_guest_opens_flac_mid_song_on_a_whole_only_share() {
    struct Share;
    impl nori_core::providers::ResolveStream for Share {
        fn whole(&self, address: &str) -> bool {
            address == "jam-song:0/a"
        }

        fn resolve(&self, _: &str) -> Option<nori_core::client::NetResult<String>> {
            Some(Ok("a".into()))
        }

        fn refused(&self, _: &str) -> bool {
            false
        }
    }
    let a = music(6.0, 85);
    let mut file = nori_engine::testing::flac(RATE, &a, Some(1));
    // Two MiB of padding between STREAMINFO and the seek table.
    file.splice(42..42, [1, 32, 0, 0].into_iter().chain(std::iter::repeat_n(0, 2 << 20)));
    let extra = Extra { resolver: Some(Arc::new(Share)), hint: Some("flac"), ..Extra::default() };
    extra.server.moved.lock().push(("a".into(), "jam-song:0/a".into()));
    *extra.server.ranges.lock() = Ranges::PartAsWhole;
    extra.server.paced.lock().push(("a".into(), vec![(0, 1_000_000)]));
    let rig = Rig::build(vec![("a".into(), file, 6_000)], sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 3_000);
    assert!(rig.wait_for(10, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(*rig.server.requests.lock(), [("a".into(), 0)]);
    assert!(rig.heard.lock()[..] == a[3 * RATE as usize * 2..]);
}

/// A handoff near a frame's end has very little of its first packet left to
/// play. The following packets must be usable even during a late network read.
#[test]
fn flac_handover_on_a_paced_link() {
    let a = music(30.0, 85);
    // A seek point nearly two seconds back is also too early to read from.
    for (at, rate, points) in [(0, 300_000, None), (15_046, 300_000, None), (15_046, 225_000, None), (11_900, 300_000, Some(10))] {
        let file = nori_engine::testing::flac(RATE, &a, points);
        let extra = Extra { hint: Some("flac"), ..Extra::default() };
        extra.server.slow.lock().push(("a".into(), Duration::from_millis(65)));
        // A 110 ms delay on the seventh read at the beginning of the file.
        let chunk = PACED_READ as u64;
        let steps = if at == 0 { vec![(0, rate), (6 * chunk, 100_000), (7 * chunk, rate)] } else { vec![(0, rate)] };
        extra.server.paced.lock().push(("a".into(), steps));
        let rig = Rig::build(vec![("a".into(), file, 30_000)], sim::App::new(), Settings::default(), extra);
        rig.engine.play_at(0, at);
        assert!(rig.wait_for(10, |r| !r.heard.lock().is_empty()));
        let start = rig.now_ms();
        assert!(rig.wait_for(20, Rig::ended));
        let from = at as usize * RATE as usize / 1000 * 2;
        assert!(rig.heard.lock()[..] == a[from..]);
        assert_eq!(rig.waits(), 0, "from {at} ms at {rate} bytes/s, heard after {start} ms");
        assert!(start < if rate == 300_000 { 580 } else { 750 }, "heard after {start} ms at {rate} bytes/s");
        assert_eq!(rig.server.requests.lock().len(), if at == 0 { 1 } else { 2 });
    }
}

#[test]
fn flac_seek_asks_for_a_range_or_two() {
    // Half silence, half music: the first guess from the bitrate misses, the second lands.
    let a: Vec<i16> = std::iter::repeat_n(0, 30 * RATE as usize * 2).chain(music(30.0, 85)).collect();
    let extra = Extra { hint: Some("flac"), ..Extra::default() };
    extra.server.paced.lock().push(("a".into(), vec![(0, 2_000_000)]));
    let file = nori_engine::testing::flac(RATE, &a, None);
    let rig = Rig::build(vec![("a".into(), file, 60_000)], sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 35_000);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > 2 * RATE as usize * 2));
    let from = 35 * RATE as usize * 2;
    let heard = rig.heard.lock().clone();
    assert!(heard[RATE as usize..2 * RATE as usize] == a[from + RATE as usize..from + 2 * RATE as usize], "the song from 35 s");
    let asked: Vec<u64> = rig.server.requests.lock().iter().filter(|(u, _)| u == "a").map(|r| r.1).collect();
    assert!(asked.len() <= 3, "the start, a guess and one more: {asked:?}");
}

#[test]
fn slow_link_slowing_down_buffers_and_plays_on() {
    // A quarter of the song at three times the music's rate, then at half of it.
    let (rig, a) = on_a_slow_link(10.0, vec![(0, 100_000), (80_000, 16_000)]);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(40, Rig::ended));
    assert!(*rig.heard.lock() == a, "all of it, in order");
    let events = rig.events.lock().clone();
    let said: Vec<_> = events.iter().filter_map(|e| if let Event::Buffering(on) = e { Some(*on) } else { None }).collect();
    assert!(said.len() >= 4 && said.chunks(2).all(|pair| pair == [true, false]), "each wait ended, including the one when the bytes fell behind: {said:?}");
}

#[test]
fn playing_is_said_once_the_music_is_heard() {
    // A device holding half a second before it plays, as a phone's track does.
    let a = music(10.0, 86);
    let mut wrong = Vec::new();
    for at in [0, 4_000] {
        let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), Extra { hold_ms: Some(500), ..Extra::default() });
        rig.engine.play_at(0, at);
        // Neither the events nor the status (which a client may read at any time) say playing early.
        let early = |r: &Rig| {
            let s = r.engine.status();
            r.heard.lock().is_empty() && s.state == State::Playing && !s.buffering
        };
        assert!(rig.wait_for(5, |r| early(r) || r.events.lock().contains(&Event::Buffering(false))), "{:?}", rig.events.lock());
        if rig.heard.lock().is_empty() {
            wrong.push(format!("from {at} ms: said playing before a sample was heard: {:?}, {:?}", rig.events.lock(), rig.engine.status()));
        }
        assert!(rig.wait_for(5, |r| r.heard.lock().len() > RATE as usize), "it plays");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_output_warning_is_logged_without_interrupting_the_song() {
    let a = music(15.0, 71);
    let live = Live::new(prefs_off());
    let rig = playing(&[("a", &a)], live.clone(), Settings::default());
    rig.card.lock().warning = Some("late callback".into());
    assert!(rig.wait_for(20, Rig::ended));
    assert_eq!(live.0.lock().log.iter().filter(|l| l.contains("late callback")).count(), 1);
    assert_eq!(rig.opened.load(Ordering::Relaxed), 1);
    assert_eq!(rig.heard.lock().len(), a.len());
}

#[test]
fn dead_device_stops_and_play_reopens() {
    let a = music(90.0, 71);
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2), "music is heard");
    rig.die.store(true, Ordering::Release);
    let stopped = |r: &Rig| {
        let e = r.events.lock();
        e.iter().any(|e| matches!(e, Event::Error { message, kind: nori_player::queue::PlaybackError::Output, .. } if message.contains("Audio output stopped: the sound server died"))) && e.last() == Some(&Event::State(State::Idle))
    };
    assert!(rig.wait_for(10, stopped), "the engine stops and says so: {:?}", rig.events.lock());
    assert!(rig.wait_for(5, |r| r.shut.load(Ordering::Relaxed) >= 1), "and lets the dead device go");
    let (opened, heard) = (rig.opened.load(Ordering::Relaxed), rig.heard.lock().len());
    rig.engine.play();
    assert!(rig.wait_for(10, |r| r.opened.load(Ordering::Relaxed) > opened && r.heard.lock().len() > heard + RATE as usize), "play opens another and the music goes on");
}

#[test]
fn gapless_join_and_one_fetch_each() {
    let whole = music(50.0, 1);
    let cut = RATE as usize * 2 * 23 + 2 * 317;
    let songs: [(&str, &[i16]); 2] = [("a", &whole[..cut]), ("b", &whole[cut..])];
    let rig = Rig::new(&songs, prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "played to the end: {:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    assert_eq!(heard.len(), whole.len(), "not a sample more or less ({} waits)", rig.waits());
    assert!(heard == whole, "the join is exact");
    // a's and b's loaders start together; either may ask first.
    let mut requests = rig.server.requests.lock().clone();
    requests.sort();
    assert_eq!(requests, vec![("a".to_string(), 0), ("b".to_string(), 0)], "one request per song, the whole song in one burst");
    let events = rig.events.lock().clone();
    assert!(events.iter().any(|e| matches!(e, Event::Song { index: 1, id, .. } if id.id == "b")), "{events:?}");
}

#[test]
fn crossfade_matches_simulation() {
    let (a, b) = (music(40.0, 2), music(40.0, 3));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let expected = simulated(&songs, crossfade(6));
    let rig = Rig::new(&songs, crossfade(6), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "played to the end: {:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    assert_eq!(heard.len(), expected.len(), "80 s less the 6 s overlap ({} waits)", rig.waits());
    assert_eq!(heard.len(), a.len() + b.len() - RATE as usize * 2 * 6);
    let first = heard.iter().zip(&expected).position(|(x, y)| x != y);
    assert_eq!(first, None, "the mix starts at the planned sample and sounds the same");
}

/// The next song is said when its mix takes over whether or not a screen asks for positions (the
/// notification, a car's display and scrobbling follow it with the screen off). In a crossfade and in
/// an AutoMix: milliseconds of the clock at which `b` was said.
#[test]
fn mixed_song_said_on_time() {
    let (a, b) = (music(30.0, 61), music(30.0, 62));
    let said_at = |prefs: TransitionPrefs, settings: Settings, screen: bool| {
        let mut app = sim::App::new();
        app.prefs = prefs;
        app.analyses.insert("a".into(), measured("a", 120.0, 30_000));
        app.analyses.insert("b".into(), measured("b", 120.0, 30_000));
        let rig = Rig::with_app(&[("a", &a), ("b", &b)], app, settings);
        if screen {
            rig.engine.position_updates(Some(Duration::from_millis(250)));
        }
        rig.engine.play_at(0, 0);
        let said = |r: &Rig| r.events.lock().iter().any(|e| matches!(e, Event::Song { id, .. } if id.id == "b"));
        assert!(rig.wait_for(60, said), "{:?}", rig.events.lock());
        rig.now_ms()
    };
    let automix = TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() };
    for (name, prefs, settings) in [("crossfade", crossfade(6), Settings { crossfade_s: 6, ..Settings::default() }), ("automix", automix, Settings { auto_mix: true, ..Settings::default() })] {
        let (on, off) = (said_at(prefs, settings.clone(), true), said_at(prefs, settings, false));
        assert!((on - off).abs() <= 10, "{name}: said at {on} ms with the screen on, {off} ms with it off");
    }
}

/// The device and the ring can hold more than one transition. A car or
/// notification still needs the boundary at the speakers with the screen off.
#[test]
fn short_songs_are_announced_at_the_audible_handoff() {
    let sample = music(15.0, 61);
    for screen in [false, true] {
        let files = ["a", "b", "c"].map(|id| (id.to_string(), wav(&sample), 15_000));
        let mut app = sim::App::new();
        app.prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: 5, ..prefs_off() };
        let rig = Rig::build(files.into(), app, Settings { auto_mix: true, ..Settings::default() }, Extra { hold_ms: Some(7000), ..Extra::default() });
        if screen {
            rig.engine.position_updates(Some(Duration::from_millis(250)));
        }
        rig.engine.play_at(0, 0);
        for (next, at) in [("b", 12_500), ("c", 22_500)] {
            assert!(rig.wait_for(30, |r| r.events.lock().iter().any(|e| matches!(e, Event::Song { id, .. } if id.id == next))));
            let heard = (rig.heard.lock().len() / 2) as i64 * 1000 / RATE as i64;
            assert!(heard.abs_diff(at) < 60, "screen {screen}, {next} at {heard} ms, expected {at}");
        }
    }
}

fn long_dj_run_up() -> Rig {
    let files = [("a", 61), ("b", 62)].map(|(id, seed)| (id.to_string(), wav(&music(46.0, seed)), 46_000));
    let mut app = sim::App::new();
    app.prefs = TransitionPrefs { auto_mix: true, style: nori_player::types::MixStyle::Dj, auto_mix_max_s: 36, max_tempo_change_pct: 10.0, keep_albums: false, ..prefs_off() };
    app.analyses.insert("a".into(), measured("a", 100.0, 46_000));
    // Both decks have to move. The outgoing tempo ramp starts while
    // the card is holding the end and the listener is still on song A.
    app.analyses.insert("b".into(), measured("b", 116.0, 46_000));
    let rig = Rig::build(files.into(), app, Settings { auto_mix: true, ..Settings::default() }, Extra { hold_ms: Some(11_500), ..Extra::default() });
    rig.engine.position_updates(Some(Duration::from_millis(250)));
    rig.engine.play_at(0, 0);
    rig
}

/// A long tempo change starts on the outgoing deck alone. The read position
/// stands still while the speakers catch up with the held ending.
#[test]
fn a_long_dj_run_up_is_not_a_stall() {
    let rig = long_dj_run_up();
    assert!(rig.wait_for(100, Rig::ended));
    let events = rig.events.lock();
    assert!(events.iter().any(|e| matches!(e, Event::Mixes { out: Some(span), .. } if span.length_ms > 20_000)));
    if let Some(error) = events.iter().find(|e| matches!(e, Event::Error { .. })) {
        panic!("{error:?}");
    }
    assert_eq!(rig.waits(), 0);
}

#[test]
fn a_stalled_output_restarts_at_the_audible_place_during_a_hold() {
    let rig = long_dj_run_up();
    assert!(rig.wait_for(30, |r| r.heard.lock().len() >= RATE as usize * 2 * 13));
    rig.card.lock().playing = false;
    assert!(rig.wait_for(40, |r| r.opened.load(Ordering::Relaxed) > 1));
    assert!(rig.wait_for(5, |r| r.heard.lock().len() >= RATE as usize * 2 * 14));
    assert_eq!(rig.engine.status().index, Some(0));
    let played = (rig.heard.lock().len() / 2) as i64 * 1000 / RATE as i64;
    let at = heard_in(&rig, &Placed::new(&music(46.0, 61))).expect("the outgoing song resumed");
    assert!(at.abs_diff(played) <= 2, "heard {played} ms of music, now at {at} ms");
}

/// Once the next song is said, the status names it and runs on from where it is heard, until the next
/// wake and past it: a seek bar drawn from it never shows the song before's place. Gapless, in a
/// crossfade and in an AutoMix, at its natural end and on a skip.
#[test]
fn place_follows_the_new_song() {
    let (a, b) = (music(30.0, 61), music(60.0, 62));
    let automix = TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() };
    let cases = [
        ("gapless", prefs_off(), Settings::default()),
        ("crossfade", crossfade(6), Settings { crossfade_s: 6, ..Settings::default() }),
        ("automix", automix, Settings { auto_mix: true, ..Settings::default() }),
    ];
    let runs: Vec<_> = cases.iter().flat_map(|(n, p, s)| [false, true].map(move |skip| (*n, *p, s.clone(), skip))).collect();
    let (placed_a, placed_b) = (Placed::new(&a), Placed::new(&b));
    common::par_each(&runs, |(name, prefs, settings, skip)| {
        let mut app = sim::App::new();
        app.prefs = *prefs;
        app.analyses.insert("a".into(), measured("a", 120.0, 30_000));
        app.analyses.insert("b".into(), measured("b", 120.0, 60_000));
        let rig = Rig::with_app(&[("a", &a), ("b", &b)], app, settings.clone());
        rig.engine.play_at(0, 0);
        if *skip {
            assert!(rig.wait_for(30, |r| heard_in(r, &placed_a).is_some_and(|ms| ms >= 10_000)), "{name}: a heard");
            rig.engine.next();
        }
        let said = |r: &Rig| r.events.lock().iter().any(|e| matches!(e, Event::Song { id, .. } if id.id == "b"));
        assert!(rig.wait_for(60, said), "{name}: b said: {:?}", rig.events.lock());
        let mut compared = 0;
        // The status's reading and the rig's clock when it was first seen: `Status::position_now` runs
        // on the real clock, the rig on its own, so the place a screen runs on to is reckoned here.
        let mut read: Option<(nori_time::Moment, i64)> = None;
        for _ in 0..240 {
            rig.run(50);
            let s = rig.engine.status();
            assert!(s.index == Some(1) && s.id.as_ref().is_some_and(|k| k.id == "b"), "{name}, skip {skip}: the status names b: {s:?}");
            if read.is_none_or(|(at, _)| at != s.at) {
                read = Some((s.at, rig.now_ms()));
            }
            // While the two still sound together the ear can't be read as b's place.
            let Some(ear) = heard_in(&rig, &placed_b) else { continue };
            compared += 1;
            let since = read.map_or(0, |(_, ms)| rig.now_ms() - ms);
            let shown = s.position_ms + if s.state == State::Playing && !s.buffering { (since as f32 * s.pace) as i64 } else { 0 };
            assert!((shown - ear).abs() < 250, "{name}, skip {skip}: the status at {shown} ms, b heard at {ear} ms: {s:?}");
        }
        assert!(compared > 100, "{name}, skip {skip}: b heard alone for {compared} steps");
    });
}

#[test]
fn seeks_land() {
    let a = music(30.0, 4);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let rig = Rig::new(&songs, prefs_off(), Settings::default());
    rig.engine.play_at(0, 20_000);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    assert!(heard[..] == a[RATE as usize * 2 * 20..], "from 20 s to the end");

    // Every seek lands, however the engine is busy when it is asked: `ask` runs once the rig plays (or
    // not, per case) and returns the song and place asked for; the ear must be there.
    let (a, b, c) = (music(30.0, 61), music(30.0, 62), music(30.0, 63));
    type Ask = fn(&Rig) -> (usize, i64);
    let fade = Settings { fade_ms: 400, ..Settings::default() };
    let cases: [(&str, TransitionPrefs, Settings, bool, Ask); 9] = [
        ("while opening", prefs_off(), Settings::default(), false, |r| { r.engine.play_at(0, 0); r.engine.go_to(0, 12_000); (0, 12_000) }),
        ("before the first bytes", prefs_off(), Settings::default(), false, |r| {
            r.server.slow.lock().push(("a".into(), Duration::from_millis(1_500)));
            r.engine.play_at(0, 0);
            r.run(300);
            r.engine.go_to(0, 12_000);
            (0, 12_000)
        }),
        ("by seek while opening", prefs_off(), Settings::default(), false, |r| { r.engine.play_at(0, 0); r.engine.seek(12_000); (0, 12_000) }),
        ("playing", prefs_off(), Settings::default(), true, |r| { r.engine.go_to(0, 12_000); (0, 12_000) }),
        ("in a dip", prefs_off(), fade.clone(), true, |r| { r.engine.go_to(0, 5_000); r.run(100); r.engine.go_to(0, 12_000); (0, 12_000) }),
        ("after a skip in its dip", prefs_off(), fade.clone(), true, |r| { r.engine.next(); r.engine.go_to(1, 7_000); (1, 7_000) }),
        ("paused", prefs_off(), Settings::default(), true, |r| {
            r.engine.pause();
            r.run(100);
            r.engine.go_to(0, 12_000);
            r.run(500);
            r.engine.play();
            (0, 12_000)
        }),
        ("in a mix", crossfade(6), Settings::default(), true, |r| {
            assert!(r.wait_for(20, |r| r.engine.status().mixing));
            let shown = place(r).0.expect("a song shown");
            r.engine.go_to(shown, 3_000);
            (shown, 3_000)
        }),
        ("with the queue edited in its dip", prefs_off(), fade.clone(), true, |r| {
            r.engine.go_to(0, 8_000);
            r.run(50);
            r.queue.lock().insert(0, vec![ItemKey::own("c")], nori_player::playlist::Hand::No);
            r.engine.queue_changed();
            (1, 8_000)
        }),
    ];
    for (name, prefs, settings, play_first, ask) in cases {
        let rig = Rig::new(&[("a", &a), ("b", &b), ("c", &c)], prefs, settings);
        if play_first {
            rig.engine.play_at(0, 0);
            assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2), "{name}: plays");
        }
        let (index, ms) = ask(&rig);
        let id = rig.queue.lock().ids()[index].clone();
        let song = match id.id.as_str() { "a" => &a, "b" => &b, _ => &c };
        let heard = rig.heard.lock().len();
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > heard + 3 * RATE as usize * 2), "{name}: music after the seek");
        let at = heard_in(&rig, &Placed::new(song)).unwrap_or_else(|| panic!("{name}: {id} is not what plays: {:?}", rig.events.lock()));
        assert!((ms + 1_000..ms + 4_000).contains(&at), "{name}: {id} plays at {at} ms, the seek asked for {ms}");
        assert_eq!(place(&rig).0, Some(index), "{name}: shown on its song");
    }
}

/// A song streamed from another address while its bytes are kept (another quality chosen): a seek in it
/// reads the new stream.
#[test]
fn a_seek_after_the_stream_moved_reads_the_new_one() {
    let (a, low) = (music(20.0, 91), music(20.0, 92));
    let rig = Rig::new(&[("a", &a), ("a-low", &low)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    rig.server.moved.lock().push(("a".into(), "a-low".into()));
    rig.engine.seek(8_000);
    let heard = rig.heard.lock().len();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > heard + 3 * RATE as usize * 2));
    assert!(heard_in(&rig, &Placed::new(&low)).is_some(), "the new stream plays: {:?}", rig.server.requests.lock());
}

#[test]
fn a_seek_after_a_quality_change_uses_the_cached_copy() {
    let (a, low) = (music(20.0, 91), music(20.0, 92));
    let dir = nori_testdir::TempDir::new("cached-quality");
    let store = Store::open(dir.path(), 64 << 20).unwrap();
    let file = wav(&low);
    let mut entry = store.writer("a-low:0").unwrap();
    assert!(entry.write(0, &file) && entry.finish(file.len() as u64));
    let extra = Extra { store: Some(store), ..Extra::default() };
    let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    rig.server.moved.lock().push(("a".into(), "a-low".into()));
    rig.engine.seek(8_000);
    let heard = rig.heard.lock().len();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > heard + 3 * RATE as usize * 2), "{:?}", rig.server.requests.lock());
    assert!(heard_in(&rig, &Placed::new(&low)).is_some());
    assert_eq!(&*rig.server.requests.lock(), &[("a".into(), 0)]);
}

/// A seek's place is the status's at once, and through the switch's dip.
/// A jump to another song says the song before it says it landed, however it is asked: Android counts the
/// landing as the jump's arrival, so a song said after it would read as the jumped song played to its end.
#[test]
fn a_jump_says_its_song_before_it_lands() {
    let (a, b, c) = (music(20.0, 64), music(20.0, 65), music(20.0, 66));
    type Jump = fn(&Engine) -> u64;
    let cases: [(&str, bool, Jump); 5] = [
        ("a skip playing", false, |e| e.skip_to(2, 0)),
        ("a skip paused", true, |e| e.skip_to(2, 0)),
        ("a tap", false, |e| e.go_to(2, 0)),
        ("a play at", false, |e| e.play_at(2, 0)),
        ("a skip to a song waiting for the network", false, |e| e.skip_to(2, 0)),
    ];
    for (i, (what, paused, jump)) in cases.into_iter().enumerate() {
        let rig = Rig::new(&[("a", &a), ("b", &b), ("c", &c)], prefs_off(), Settings::default());
        let waits = i == 4;
        if waits {
            rig.server.cut.lock().push(("c".into(), 0));
        }
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2), "{what}");
        if paused {
            rig.engine.pause();
            assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused), "{what}");
        }
        let n = jump(&rig.engine);
        if waits {
            assert!(rig.wait_for(30, |r| r.engine.status().waiting), "{what}: {:?}", rig.events.lock());
            rig.server.cut.lock().clear();
            rig.engine.network_back();
        }
        let landing = |e: &Event| matches!(e, Event::Position { jumps, .. } if *jumps == n);
        assert!(rig.wait_for(10, |r| r.events.lock().iter().any(landing)), "{what}: landed: {:?}", rig.events.lock());
        let events = rig.events.lock();
        let song = events.iter().position(|e| matches!(e, Event::Song { index: 2, jumps, .. } if *jumps == n));
        let landed = events.iter().position(landing);
        assert!(song.is_some_and(|s| Some(s) < landed), "{what}: the song before the landing: {events:?}");
    }
}

#[test]
fn a_seek_shows_its_place_at_once() {
    let a = music(30.0, 22);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let rig = Rig::new(&songs, prefs_off(), Settings { fade_ms: 400, ..Settings::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    rig.engine.seek(20_000);
    assert_eq!(rig.engine.status().position_ms, 20_000, "asked");
    let assert_held = |s: nori_engine::Status| {
        assert_eq!(s.positions_at(s.at + Duration::from_millis(75), s.buffering).0, 20_000,
            "the new place must not advance during the old song's dip");
        assert!(!s.runs_now());
    };
    assert_held(rig.engine.status());
    assert!(rig.wait_for(5, |r| r.engine.status().switching), "the dip is on");
    assert_eq!(rig.engine.status().position_ms, 20_000, "and the place is the one asked for");
    assert_held(rig.engine.status());
    assert!(rig.wait_for(5, |r| !r.engine.status().switching && r.engine.status().position_ms >= 20_000), "then the music is there");
    assert!(rig.wait_for(2, |r| r.engine.status().runs_now() && r.engine.status().position_ms > 20_000));
}

#[test]
fn pause_and_resume_keep_place() {
    let a = music(30.0, 5);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let rig = Rig::new(&songs, prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 5));
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. })), "a pause asked for is not one the engine made by itself");
    rig.run(2_000);
    let at = rig.heard.lock().len();
    rig.run(6_000);
    assert_eq!(rig.heard.lock().len(), at, "nothing plays while paused");
    // The place is where playback stopped, though the engine slept before.
    let heard_ms = (at / 2) as i64 * 1000 / RATE as i64;
    let place = rig.engine.status().position_now();
    assert!((place - heard_ms).abs() < 300, "paused at {place} ms, the ear at {heard_ms} ms");
    rig.engine.play();
    assert!(rig.wait_for(30, Rig::ended));
    let heard = rig.heard.lock().clone();
    assert!(heard == a, "every sample once, in order");
}

/// Playing, the engine wakes once per burst: the ring drained to its low mark.
#[test]
fn plain_playback_wakes_once_per_burst() {
    let a = vec![8000i16; RATE as usize * 2 * 90];
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 10));
    // The song is in memory, as a network faster than playback has it: no burst waits for its bytes.
    rig.server.let_go.reach(1);
    let sleeps = rig.time.clock.sleeps();
    rig.run(60_000);
    let bursts = 60_000_000 / (nori_player::burst::SHORT_BUFFER_US - nori_engine::output::WAKE_LOW_US) as u64 + 1;
    assert!(rig.time.clock.sleeps() - sleeps <= bursts, "{} wakes in a minute", rig.time.clock.sleeps() - sleeps);
}

/// Work riding on the engine's wakes (sync's keep-alive) is called once per wake and adds none.
#[test]
fn a_wake_hook_rides_on_the_bursts() {
    let a = vec![8000i16; RATE as usize * 2 * 90];
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 10));
    rig.server.let_go.reach(1);
    let called = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counted = called.clone();
    rig.engine.on_wake(Some(Box::new(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    })));
    rig.run(1_000);
    let (sleeps, calls) = (rig.time.clock.sleeps(), called.load(std::sync::atomic::Ordering::Relaxed));
    rig.run(60_000);
    let (woke, hooked) = (rig.time.clock.sleeps() - sleeps, called.load(std::sync::atomic::Ordering::Relaxed) - calls);
    let bursts = 60_000_000 / (nori_player::burst::SHORT_BUFFER_US - nori_engine::output::WAKE_LOW_US) as u64 + 1;
    assert!(woke <= bursts, "{woke} wakes in a minute: the hook woke the engine");
    assert!(hooked > 0 && hooked.abs_diff(woke) <= 1, "{hooked} calls for {woke} wakes: once each");
    rig.engine.on_wake(None);
    rig.run(1_000);
    let calls = called.load(std::sync::atomic::Ordering::Relaxed);
    rig.run(30_000);
    assert_eq!(called.load(std::sync::atomic::Ordering::Relaxed), calls, "let go, it is called no more");
}

/// The status is as old as the last wake; `look` refreshes it at once.
#[test]
fn look_refreshes_place_between_bursts() {
    let a = vec![8000i16; RATE as usize * 2 * 90];
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 5));
    let heard_ms = |r: &Rig| (r.heard.lock().len() / 2) as i64 * 1000 / RATE as i64;
    // Between two wakes the status lags a second or more.
    let mut behind = 0;
    for _ in 0..400 {
        rig.run(50);
        behind = heard_ms(&rig) - rig.engine.status().position_ms;
        if behind >= 1_000 {
            break;
        }
    }
    assert!(behind >= 1_000, "the engine sleeps between bursts: {behind} ms behind at most");
    rig.engine.look();
    // Within 20 ms, not at the next burst.
    assert!(rig.time.until(Duration::from_millis(20), || (heard_ms(&rig) - rig.engine.status().position_ms).abs() < 100), "the ear at {} ms, the status {:?}", heard_ms(&rig), rig.engine.status());
    assert_eq!(rig.engine.status().state, State::Playing, "and nothing else changed");
}

fn placed(rig: &Rig) -> Vec<i64> {
    rig.events.lock().iter().filter_map(|e| if let Event::Placed { ms, .. } = e { Some(*ms) } else { None }).collect()
}

/// Behind an output holding seconds of music (a phone's track), the place is the one heard, not the one
/// written: a device mirroring this one shows what the listener hears.
#[test]
fn a_deep_output_says_the_place_heard() {
    let a = vec![8000i16; RATE as usize * 2 * 60];
    let files = vec![("a".to_string(), wav(&a), 60_000)];
    let rig = Rig::build(files, sim::App::new(), Settings::default(), Extra { hold_ms: Some(2_000), ..Extra::default() });
    rig.engine.play_at(0, 0);
    let heard_ms = |r: &Rig| (r.heard.lock().len() / 2) as i64 * 1000 / RATE as i64;
    assert!(rig.wait_for(10, |r| heard_ms(r) > 10_000));
    rig.engine.look();
    assert!(rig.time.until(Duration::from_millis(20), || (heard_ms(&rig) - rig.engine.status().position_ms).abs() < 30), "{} ms heard, the status {:?}", heard_ms(&rig), rig.engine.status());
    assert_eq!(placed(&rig), [0; 0], "the place heard ran on as said");
}

/// The output holding the music back a moment (a glitch, a slow clock) takes the place heard away from
/// where the one said runs on to: it is said again, so a client running it on follows.
#[test]
fn a_place_heard_away_from_the_one_said_is_said_again() {
    let a = vec![8000i16; RATE as usize * 2 * 60];
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    let heard_ms = |r: &Rig| (r.heard.lock().len() / 2) as i64 * 1000 / RATE as i64;
    assert!(rig.wait_for(10, |r| heard_ms(r) > 5_000));
    rig.card.lock().playing = false;
    rig.run(300);
    rig.card.lock().playing = true;
    rig.engine.look();
    assert!(rig.time.until(Duration::from_millis(50), || !placed(&rig).is_empty()), "{:?}", rig.events.lock());
    let said = placed(&rig)[0];
    assert!((said - heard_ms(&rig)).abs() < 30, "said again at {said} ms, {} ms heard", heard_ms(&rig));
}

#[test]
fn pause_fades() {
    let a = vec![8000i16; RATE as usize * 2 * 20];
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let rig = Rig::new(&songs, prefs_off(), Settings { fade_ms: 400, ..Settings::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 4));
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    rig.run(4_000);
    let at = rig.heard.lock().len();
    let heard = rig.heard.lock().clone();
    // Faded, not cut: quiet at the end, with levels between full and silent.
    assert!(heard[at - 2].abs() < 100, "faded to silence: {}", heard[at - 2]);
    assert!(heard.iter().any(|&v| v > 2000 && v < 6000), "a ramp down, not a cut");
    rig.engine.play();
    assert!(rig.wait_for(30, Rig::ended));
    let heard = rig.heard.lock().clone();
    assert!(heard[at..at + 200].iter().all(|&v| v < 8000), "back in from silence");
    assert_eq!(*heard.last().unwrap(), 8000);

    // Fade setting applies to next pause.
    let a = vec![8000i16; RATE as usize * 2 * 20];
    let rig = playing(&[("a", &a)], sim::App::new(), Settings::default());
    // Nothing happens until the next pause.
    rig.engine.set_settings(Settings { fade_ms: 400, ..Settings::default() });
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    rig.run(4_000);
    let heard = rig.heard.lock().clone();
    assert!(heard[heard.len() - 2].abs() < 100, "faded to silence: {}", heard[heard.len() - 2]);
    assert!(heard.iter().any(|&v| v > 2000 && v < 6000), "a ramp down, not a cut");
}

/// A device that plays each pull later, as a cpal stream does, stops only once the fade's bottom is
/// heard, so the fade is not cut off before it reaches the ear.
#[test]
fn pause_fades_to_silence_heard() {
    let a = vec![8000i16; RATE as usize * 2 * 20];
    // A pull every 10 ms, each heard 150 ms later.
    let extra = Extra { periods: Some((RATE as usize / 100, 150_000)), ..Extra::default() };
    let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings { fade_ms: 150, ..Settings::default() }, extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 2));
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    rig.run(2_000);
    // The card reads the time at its pulls: the pause is known to a period.
    let c = rig.card.lock();
    assert!(c.paused_us + 10_000 >= c.loud_until_us, "paused at {} µs, music heard until {} µs", c.paused_us, c.loud_until_us);
    assert!(rig.heard.lock().iter().any(|&v| v > 2000 && v < 6000), "a ramp down, not a cut");
}

/// A seek while a pause still fades lands where asked and stands there: the fade heard is of the music
/// before it. A place said to run on from the seek would be sent to the other devices and never heard.
#[test]
fn a_seek_while_a_pause_fades_stands_where_asked() {
    let a = vec![8000i16; RATE as usize * 2 * 60];
    let extra = Extra { periods: Some((RATE as usize / 100, 250_000)), ..Extra::default() };
    let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings { fade_ms: 150, ..Settings::default() }, extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
    rig.engine.pause();
    rig.run(20);
    let s = rig.engine.status();
    assert!(s.positions_at(s.at + Duration::from_secs(10), s.buffering).0 > s.position_ms, "the pause still fades: {s:?}");
    rig.engine.seek(30_000);
    let stands = |what: &str| {
        let s = rig.engine.status();
        assert_eq!(s.positions_at(s.at + Duration::from_secs(10), s.buffering).0, 30_000, "{what}: {s:?}");
    };
    stands("pressed");
    rig.run(20);
    stands("taken");
}

/// Behind a device that plays each pull later (a cpal stream over Bluetooth), the place said follows the
/// ear through a pause and play: it runs on through the fade still heard, stops where the music stops,
/// and moves again only once the music is heard again.
#[test]
fn the_place_said_follows_the_ear_through_a_pause() {
    let a = vec![8000i16; RATE as usize * 2 * 30];
    let extra = Extra { periods: Some((RATE as usize / 100, 250_000)), ..Extra::default() };
    let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings { fade_ms: 150, ..Settings::default() }, extra);
    // What the ear has heard by now, ms.
    let ear = |r: &Rig| {
        let c = r.card.lock();
        c.pulls.iter().filter(|p| p.0 <= c.now_us).map(|p| p.1).sum::<usize>() as i64 * 1000 / RATE as i64
    };
    // Paused before a sample is heard: no fade is heard, so the place does not run on.
    rig.engine.play_at(0, 0);
    rig.engine.pause();
    rig.run(20);
    let s = rig.engine.status();
    assert_eq!(s.positions_at(s.at + Duration::from_secs(10), s.buffering).0, s.position_ms, "paused unheard: {s:?}");
    rig.engine.play();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
    rig.engine.pause();
    rig.run(20);
    let s = rig.engine.status();
    let runs_to = s.positions_at(s.at + Duration::from_secs(10), s.buffering).0;
    rig.run(1_000);
    let (stopped, heard) = (rig.engine.status().position_ms, ear(&rig));
    assert!((runs_to - heard).abs() < 30, "said during the fade to run on to {runs_to} ms, the music stopped at {heard} ms");
    assert!((stopped - heard).abs() < 30, "stopped at {stopped} ms, the music at {heard} ms");
    rig.engine.play();
    let mut early = Vec::new();
    for _ in 0..100 {
        rig.run(5);
        let s = rig.engine.status();
        let moving = s.state == State::Playing && !s.buffering;
        if s.position_ms < stopped - 30 || (moving && (ear(&rig) <= heard || s.position_ms > ear(&rig) + 30)) {
            early.push((s.position_ms, s.buffering, ear(&rig)));
        }
    }
    assert!(early.is_empty(), "said moving before the music is heard again, or back before the pause (place, held, ear): {early:?}");
    let s = rig.engine.status();
    assert!(s.state == State::Playing && !s.buffering && ear(&rig) > stopped + 200, "and plays on: {s:?}, the ear at {} ms", ear(&rig));

    // Sent back before the music is heard again: the place from the seek on is heard.
    rig.engine.pause();
    rig.run(1_000);
    rig.engine.play();
    rig.engine.seek(1_000);
    assert!(rig.wait_for(2, |r| !r.engine.status().buffering && r.engine.status().position_ms < 2_000), "plays from 1 s: {:?}", rig.engine.status());
}

/// A pause says where the music stopped: the place a client reads as it hears of the pause is the one
/// the output reached, not the one last read a burst before.
#[test]
fn a_pause_says_the_place_heard() {
    let a = music(30.0, 71);
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings { fade_ms: 150, ..Settings::default() });
    rig.engine.play_at(0, 0);
    // Well into a burst: the ring was filled seconds ago.
    assert!(rig.wait_for(20, |r| r.heard.lock().len() > RATE as usize * 2 * 7));
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    rig.run(2_000);
    let stopped = rig.engine.status().position_ms;
    let heard = rig.heard.lock().len() as i64 * 1000 / (RATE as i64 * 2);
    assert!((stopped - heard).abs() < 300, "stopped at {stopped} ms, heard {heard} ms");
    let said = rig.states.lock().iter().rev().find(|(s, _)| *s == State::Paused).map(|p| p.1);
    assert!(said.is_some_and(|ms| (ms - stopped).abs() < 300), "said paused at {said:?} ms, stopped at {stopped} ms");
}

#[test]
fn replacement_queue_waits_while_paused_and_cancels_the_old_disk_plan() {
    let a = music(12.0, 61);
    let rig = Rig::new(&[("a", &a), ("b", &a), ("c", &a)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(5, |r| r.heard.lock().len() > RATE as usize * 2));
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    assert_eq!(*rig.server.ahead.lock(), Some(ItemKey::own("b")));
    rig.queue.lock().clear_upcoming();
    rig.engine.queue_changed();
    rig.time.clock.settle();
    assert_eq!(*rig.server.ahead.lock(), None, "cleared all entries after a");
    rig.queue.lock().restore_all_taken();
    rig.engine.queue_changed();
    rig.time.clock.settle();
    assert_eq!(*rig.server.ahead.lock(), Some(ItemKey::own("b")));
    rig.queue.lock().set(vec![ItemKey::own("c")], Some(0), false, 0);
    rig.engine.queue_changed();
    rig.time.clock.settle();
    assert_eq!(*rig.server.ahead.lock(), None);
}

#[test]
fn replacement_queue_waits_for_its_reader_through_the_switch_fade() {
    let (a, b) = (music(12.0, 61), music(12.0, 62));
    let rig = Rig::new(&[("a", &a), ("b", &b), ("c", &a), ("d", &a)], prefs_off(), Settings { fade_ms: 150, ..Settings::default() });
    rig.queue.lock().set(vec![ItemKey::own("a")], Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(5, |r| r.heard.lock().len() > RATE as usize * 2));
    rig.queue.lock().set(["b", "c", "d"].map(ItemKey::own).to_vec(), Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(0, 0);
    rig.run(50);
    assert!(rig.engine.status().switching);
    assert_eq!(*rig.server.ahead.lock(), None);
    assert_eq!(&*rig.server.requests.lock(), &[("a".into(), 0)], "only the outgoing song during the fade");
    assert!(rig.wait_for(5, |r| r.server.requests.lock().len() >= 3));
    assert_eq!(&*rig.server.requests.lock(), &[("a".into(), 0), ("b".into(), 0), ("c".into(), 0)]);
    assert_eq!(*rig.server.ahead.lock(), Some(ItemKey::own("c")));
    rig.run(1_000);
    assert!(heard_in(&rig, &Placed::new(&b)).is_some(), "b plays after the fade");
}

/// A new queue started at the same index says its song with the jump to it, playing and paused, the
/// edit taken in a turn before the jump.
#[test]
fn new_queue_at_same_index_says_song() {
    for paused in [false, true] {
        let (a, b, c) = (music(30.0, 61), music(20.0, 62), music(20.0, 63));
        let rig = Rig::new(&[("a", &a), ("b", &b), ("c", &c)], prefs_off(), Settings::default());
        rig.queue.lock().set(vec![ItemKey::own("a")], Some(0), false, 0);
        rig.engine.queue_changed();
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
        if paused {
            rig.engine.pause();
            assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
        }
        let from = rig.events.lock().len();
        rig.queue.lock().set(vec![ItemKey::own("b"), ItemKey::own("c")], Some(0), false, 0);
        rig.engine.queue_changed();
        rig.time.clock.settle();
        let jump = rig.engine.go_to(0, 0);
        let said = |r: &Rig| r.events.lock()[from..].iter().any(|e| matches!(e, Event::Song { index: 0, id, jumps, .. } if id.id == "b" && *jumps >= jump));
        assert!(rig.wait_for(5, said), "paused {paused}: {:?}", &rig.events.lock()[from..]);
        assert_eq!(rig.engine.status().id.map(|k| k.id).as_deref(), Some("b"), "paused {paused}");
        rig.engine.play();
        rig.run(2_000);
        let songs = rig.events.lock()[from..].iter().filter(|e| matches!(e, Event::Song { .. })).count();
        assert_eq!(songs, 1, "said once, paused {paused}: {:?}", &rig.events.lock()[from..]);
        rig.engine.stop();
    }
}

#[test]
fn removing_the_current_entry_announces_its_duplicate_once() {
    let a = music(12.0, 61);
    for paused in [false, true] {
        let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
        rig.queue.lock().set(vec![ItemKey::own("a"); 2], Some(0), false, 0);
        let entries = rig.queue.lock().seqs().clone();
        rig.engine.queue_changed();
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(5, |r| r.heard.lock().len() >= RATE as usize * 2 * 3));
        if paused {
            rig.engine.pause_now();
            rig.time.clock.settle();
        }

        // The edit alone leaves the old audio in place until the controller's jump.
        rig.queue.lock().remove(0, 1);
        rig.engine.queue_changed();
        rig.time.clock.settle();
        assert_eq!(song_events(&rig), [0]);
        assert_eq!(rig.engine.status().seq, Some(entries[0]), "the old position still belongs to the first copy");
        let jump = if paused { rig.engine.go_to(0, 0) } else { rig.engine.play_at(0, 0) };
        assert!(rig.wait_for(5, |r| r.events.lock().iter().any(|e| matches!(e,
            Event::Song { index: 0, seq: Some(seq), jumps, .. } if *seq == entries[1] && *jumps == jump
        ))), "paused {paused}: {:?}", rig.events.lock());
        assert_eq!(rig.engine.status().seq, Some(entries[1]));
        if paused {
            rig.engine.play();
        }
        rig.run(2_000);
        let heard = heard_in(&rig, &Placed::new(&a)).unwrap();
        assert!((1_000..3_000).contains(&heard), "the second copy restarted at the beginning: {heard} ms");
        assert_eq!(song_events(&rig), [0, 0]);
    }
}

/// A new queue says only the song it starts with, the edit taken in a turn before the start, wherever
/// the song heard went: kept at a lower or higher index, or gone, its index in the new queue or past it.
#[test]
fn new_queue_says_only_its_first_song() {
    let tones: Vec<Vec<i16>> = (61..66).map(|seed| music(20.0, seed)).collect();
    let songs: Vec<(&str, &[i16])> = ["a", "b", "c", "d", "e"].into_iter().zip(tones.iter().map(Vec::as_slice)).collect();
    // The song heard in [a, b, c], the new queue and its start.
    let cases: [(usize, &[&str], usize); 5] = [
        (2, &["c", "d"], 1),
        (0, &["d", "e", "a"], 1),
        (2, &["d", "e", "a"], 0),
        (2, &["d", "e"], 0),
        (0, &["d", "e", "b"], 2),
    ];
    for (heard, new, start) in cases {
        let rig = Rig::new(&songs, prefs_off(), Settings::default());
        rig.queue.lock().set(["a", "b", "c"].map(ItemKey::own).to_vec(), Some(heard), false, 0);
        rig.engine.queue_changed();
        rig.engine.play_at(heard, 0);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
        let from = rig.events.lock().len();
        rig.queue.lock().set(new.iter().map(|&id| ItemKey::own(id)).collect(), Some(start), false, 0);
        rig.engine.queue_changed();
        rig.time.clock.settle();
        rig.engine.play_at(start, 0);
        let said = |r: &Rig| r.events.lock()[from..].iter().filter_map(|e| if let Event::Song { index, id, .. } = e { Some((*index, id.id.clone())) } else { None }).collect::<Vec<_>>();
        assert!(rig.wait_for(5, |r| !said(r).is_empty()));
        rig.run(2_000);
        assert_eq!(said(&rig), [(start, new[start].to_string())], "{heard} of [a, b, c] heard, {new:?} from {start}");
        rig.engine.stop();
    }
}

#[test]
fn a_new_song_plays_during_a_pause_fade() {
    let a = vec![8000i16; RATE as usize * 2 * 20];
    let b = vec![-8000i16; RATE as usize * 2 * 20];
    let choose_then_play: fn(&Engine) = |e| {
        e.go_to(1, 0);
        e.play();
    };
    let play_directly: fn(&Engine) = |e| { e.play_at(1, 0); };
    let actions = [
        ("choose then play", 0, 1, choose_then_play),
        ("play directly", 100, 2, play_directly),
    ];
    for (action, delay, heard_seconds, play) in actions {
        let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings { fade_ms: 400, ..Settings::default() });
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
        rig.engine.pause();
        rig.run(delay);
        play(&rig.engine);
        let at = rig.heard.lock().len();
        rig.run(3_000);
        let state = rig.engine.status();
        assert_eq!((state.index, state.state), (Some(1), State::Playing), "{action}: {:?}", rig.events.lock());
        assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. })), "{action}: {:?}", rig.events.lock());
        let heard = rig.heard.lock();
        assert_eq!(heard.last(), Some(&-8000), "{action}: b is heard at its level");
        assert!(heard.len() > at + RATE as usize * 2 * heard_seconds, "{action}: it plays on");
    }
}

/// A seek into bytes not yet fetched says it waits, holds the place it was sent to while nothing is
/// heard, and plays on from there once they come.
#[test]
fn seek_waiting_for_bytes_holds_the_place() {
    let a = music(60.0, 83);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let extra = Extra::default();
    extra.server.gap.lock().push(("a".into(), 10 * RATE as u64 * 4, Duration::from_secs(3)));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    let before = rig.events.lock().len();
    rig.engine.seek(40_000);
    assert!(rig.wait_for(5, |r| r.events.lock()[before..].contains(&Event::Buffering(true))), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().len();
    rig.run(1_000);
    assert_eq!(rig.heard.lock().len(), heard, "nothing is heard while the bytes are on their way");
    assert_eq!(rig.engine.status().position_ms, 40_000, "the place stands where it was sent");
    assert!(rig.wait_for(30, |r| r.heard.lock().len() > heard + RATE as usize), "{:?}", rig.events.lock());
    assert!(rig.events.lock()[before..].contains(&Event::Buffering(false)), "and says it waits no more");
    assert!(rig.engine.status().position_ms >= 40_000, "{:?}", rig.engine.status());
}

/// Buffering(true) is ended when the music stops waiting another way (held elsewhere, released).
#[test]
fn buffering_ends_on_move() {
    let (a, b) = (music(20.0, 71), music(20.0, 72));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let extra = Extra::default();
    extra.server.slow.lock().push(("a".into(), Duration::from_secs(60)));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(5, |r| r.events.lock().contains(&Event::Buffering(true))), "{:?}", rig.events.lock());
    rig.engine.pause();
    rig.engine.go_to(1, 0);
    assert!(rig.wait_for(5, |r| r.events.lock().contains(&Event::Buffering(false))), "{:?}", rig.events.lock());
    rig.engine.stop();
}

/// Play fades in from silence by the fade setting, whether the song's first bytes came before the device
/// opened or after.
#[test]
fn play_fades_in() {
    let a = vec![8000i16; RATE as usize * 2 * 10];
    for (case, on_disk, late) in [("bytes at once", true, false), ("bytes late", false, true)] {
        let extra = Extra { on_disk, ..Extra::default() };
        if late {
            extra.server.slow.lock().push(("a".into(), Duration::from_millis(500)));
        }
        let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings { fade_ms: 1_000, ..Settings::default() }, extra);
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 2));
        let heard = rig.heard.lock().clone();
        let half = RATE as usize;
        assert!(heard[0] < 100 && (3_000..5_000).contains(&heard[half]), "{case}: up from silence, halfway at half a second: {} then {}", heard[0], heard[half]);
        assert!(heard[RATE as usize * 2 * 11 / 10..].iter().all(|&v| v == 8000), "{case}: then the song as it is");
    }
}

#[test]
fn pause_now_cuts() {
    // Headphones out: pause at once, whatever the fade setting.
    let a = vec![8000i16; RATE as usize * 2 * 20];
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let rig = Rig::new(&songs, prefs_off(), Settings { fade_ms: 1_000, ..Settings::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 4));
    rig.engine.pause_now();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    rig.run(4_000);
    let heard = rig.heard.lock().clone();
    // Past the fade in from play.
    assert!(heard[RATE as usize * 2 * 11 / 10..].iter().all(|&v| v == 8000), "cut, not faded: no sample on the way down");
    rig.engine.stop();

    // Headphones out during a pause fade stop it there.
    let a = vec![8000i16; RATE as usize * 2 * 20];
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let rig = Rig::new(&songs, prefs_off(), Settings { fade_ms: 3_000, ..Settings::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 4));
    rig.engine.pause();
    let from = rig.heard.lock().len();
    rig.run(300);
    rig.engine.pause_now();
    rig.run(4_000);
    let heard = rig.heard.lock().len() - from;
    assert!(heard < RATE as usize * 2 * 2, "stopped well before the 3 s fade was over: {} ms", heard / 2 * 1000 / RATE as usize);
}

#[test]
fn replay_gain_per_song() {
    let (a, b) = (music(12.0, 7), music(12.0, 8));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let mut app = sim::App::new();
    app.gains.insert("a".into(), 0.5);
    let rig = Rig::with_app(&songs, app, Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    assert_eq!(heard.len(), a.len() + b.len(), "the volume leaves the timing alone");
    // The level changes on b's first sample; turned down, a is dithered back to 16 bits.
    let off = heard[..a.len()].iter().zip(&a).position(|(h, s)| (*h as i32 - (*s as f64 / 2.0).round() as i32).abs() > 1);
    assert_eq!(off, None, "a at half its level, -6 dB");
    assert!(heard[a.len()..] == b[..], "b untouched at full volume");

    // Replay gain per song through crossfade.
    let (a, b) = (music(40.0, 2), music(40.0, 3));
    // Each song at its own gain, then mixed. Regression: one output volume put a's gain on b.
    let ideal = simulated(&[("a", &at(&a, 0.5)), ("b", &b)], crossfade(6));
    let mut app = sim::App::new();
    app.prefs = crossfade(6);
    app.gains.insert("a".into(), 0.5);
    let rig = Rig::with_app(&[("a", &a), ("b", &b)], app, Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    assert_eq!(heard.len(), ideal.len());
    assert_eq!(beyond_dither(&heard, &ideal), None, "every sample as a at half its level mixed into b");

    // Replay gain per song through automix.
    // A stretched AutoMix between songs at 0.5 and 0.8 gain: each at its own gain before mixing.
    let (a, b) = (music(40.0, 44), music(40.0, 45));
    let run = |songs: &[(&str, &[i16])], gains: &[(&str, f32)]| {
        let live = Live::new(TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() });
        {
            let mut app = live.0.lock();
            for t in [measured("a", 120.0, 40_000), measured("b", 123.0, 40_000)] {
                app.analyses.insert(t.song_id.clone(), t);
            }
            for (id, g) in gains {
                app.gains.insert(id.to_string(), *g);
            }
        }
        let rig = Rig::with_app(songs, live.clone(), Settings::default());
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
        let log = live.0.lock().log.clone();
        assert!(log.iter().any(|l| l.contains("transition a -> b: BeatMatched") && l.contains("tempo x0.976")), "{log:?}");
        let heard = rig.heard.lock().clone();
        heard
    };
    let (qa, qb) = (at(&a, 0.5), at(&b, 0.8));
    let ideal = run(&[("a", &qa), ("b", &qb)], &[]);
    let heard = run(&[("a", &a), ("b", &b)], &[("a", 0.5), ("b", 0.8)]);
    assert_eq!(heard.len(), ideal.len());
    // Sample-exact up to the stretch (dither may move its splices); after, by level every 100 ms.
    let stretch = beyond_dither(&heard, &ideal).unwrap_or(heard.len());
    assert!(stretch > RATE as usize * 2 * 25, "every sample as a at half its level up to the mix: {} s", stretch as f64 / 2.0 / RATE as f64);
    let db = |x: &[i16]| 10.0 * (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).log10();
    let w = RATE as usize / 5;
    let worst = heard.chunks(w).zip(ideal.chunks(w)).map(|(h, i)| (db(h) - db(i)).abs()).fold(0.0, f64::max);
    assert!(worst < 0.1, "every tenth of a second at the gain-then-mix level: {worst:.3} dB off");
}

fn rms(s: &[i16]) -> f64 {
    (s.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / s.len().max(1) as f64).sqrt()
}

#[test]
fn gain_boost_uses_float_limiter() {
    // Peaks near 0.4; a turned up 9 dB (to 1.1), b down 6 dB.
    let (a, b) = (music(12.0, 51), music(12.0, 52));
    let up = 10f32.powf(9.0 / 20.0);
    let mut app = sim::App::new();
    app.gains.insert("a".into(), up);
    app.gains.insert("b".into(), 0.5);
    let rig = Rig::with_app(&[("a", &a), ("b", &b)], app, Settings { gain_boost_db: nori_player::gain::BOOST_MAX_DB, ..Settings::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert!(rig.engine.status().chain(), "the limiter is in the path");
    let heard = rig.heard.lock().clone();
    // The limiter's look-ahead delays the music by 5 ms.
    let delay = 220 * 2;
    assert_eq!(heard.len(), a.len() + b.len() + delay);
    let ceiling = 10f64.powf(-1.0 / 20.0) * 32768.0;
    let peak = heard.iter().map(|v| (*v as f64).abs()).fold(0.0, f64::max);
    assert!(peak <= ceiling + 1.0, "nothing past the -1 dB ceiling: {peak} of {ceiling}");
    let (ha, hb) = (&heard[delay..delay + a.len()], &heard[delay + a.len()..]);
    let louder = 20.0 * (rms(ha) / rms(&a)).log10();
    assert!(louder > 5.0 && louder < 6.1, "a {louder:.2} dB louder: held to the 6 dB a song may be turned up, less what the limiter took off its peaks");
    let quieter = 20.0 * (rms(hb) / rms(&b)).log10();
    assert!((quieter + 6.02).abs() < 0.05, "b 6 dB quieter: {quieter:.2}");
    // Without a boost cap, a plays at its own level.
    let mut app = sim::App::new();
    app.gains.insert("a".into(), up);
    let rig = Rig::with_app(&[("a", &a)], app, Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert!(*rig.heard.lock() == a, "every sample as it is");
}

/// 24-bit music: 16-bit music with its own low byte.
fn music24(secs: f64, seed: u64) -> Vec<i32> {
    music(secs, seed).iter().enumerate().map(|(i, v)| ((*v as i32) << 8) | ((i as i32 * 37) & 0xFF)).collect()
}

fn loud_eq() -> Settings {
    let bands = vec![nori_player::dsp::Band { kind: nori_player::types::EqKind::Peaking, freq: 1000.0, gain_db: 6.0, q: 1.0, channel: 0 }];
    Settings { sound: nori_engine::Sound { bands, ..Default::default() }, ..Settings::default() }
}

#[test]
fn hi_res_keeps_24_bits() {
    let a = music24(8.0, 9);
    let files = vec![("a".to_string(), wav24(&a), 8_000)];
    // Nothing in the chain: samples pass as they are.
    let rig = Rig::build(files, sim::App::new(), Settings { hi_res: true, ..Settings::default() }, Extra { float: true, ..Extra::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard_f.lock().clone();
    assert_eq!(heard.len(), a.len());
    let off = heard.iter().zip(&a).position(|(h, s)| *h != *s as f32 / 8_388_608.0);
    assert_eq!(off, None, "every one of the 24 bits, in float");

    // Hi-res with the equalizer runs the chain on all 24 bits (the 16-bit chain lost the low byte).
    let a = music24(8.0, 9);
    let files = vec![("a".to_string(), wav24(&a), 8_000)];
    let rig = Rig::build(files, sim::App::new(), Settings { hi_res: true, ..loud_eq() }, Extra { float: true, ..Extra::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard_f.lock().clone();
    assert!(rig.engine.status().chain(), "{:?}", rig.engine.status());
    // The chain over 24 bits, and over the song cut to 16 bits.
    let chain = |x: &[f32]| {
        let mut eq = nori_player::dsp::Equalizer::new(RATE, 2);
        loud_eq().sound.apply(&mut eq);
        let mut y = vec![0f32; x.len()];
        eq.process_f32(x, &mut y);
        y
    };
    let want = chain(&a.iter().map(|s| *s as f32 / 8_388_608.0).collect::<Vec<_>>());
    let cut = chain(&a.iter().map(|s| (*s as f32 / 256.0).round_ties_even() / 32768.0).collect::<Vec<_>>());
    assert_eq!(heard.len(), want.len());
    let worst = |x: &[f32]| x.iter().zip(&heard).map(|(w, h)| (w - h).abs()).fold(0.0f32, f32::max) * 8_388_608.0;
    assert!(worst(&want) <= 1.0, "to the 24-bit step: {} steps off", worst(&want));
    assert!(worst(&cut) > 64.0, "the low byte is heard: {} 24-bit steps from the 16-bit song's", worst(&cut));
}

fn wav_at(samples: &[i16], rate: u32) -> Vec<u8> {
    common::wav(rate, samples)
}

/// Regression: a 48 kHz song with a 44.1 kHz one read ahead (the device waiting to open again at its
/// rate) went on at 44.1 kHz after previous restarted it, a seek or a jump to it: too slow; with a
/// device holding music, nothing played at all. Through the dip or not; a jump to the next song too.
#[test]
fn moves_while_the_next_rate_waits() {
    let (a, b) = (common::sine(48_000, 440.0, 30.0, 8_000.0), common::sine(RATE, 660.0, 30.0, 8_000.0));
    let files = || vec![("a".to_string(), wav_at(&a, 48_000), 30_000), ("b".to_string(), wav(&b), 30_000)];
    // What is done, and the rate and tone heard after it.
    let moves = [
        ("previous", (|e: &Engine| _ = e.previous()) as fn(&Engine), 48_000, 440.0),
        ("a seek to 0", |e| e.seek(0), 48_000, 440.0),
        ("a jump to a", |e| _ = e.go_to(0, 0), 48_000, 440.0),
        ("a jump to b", |e| _ = e.go_to(1, 0), RATE, 660.0),
    ];
    let mut wrong = Vec::new();
    for (what, mv, want_rate, want_hz) in moves {
        for (fade_ms, hold_ms) in [(0, None), (150, None), (0, Some(1_500))] {
            let case = format!("{what}, a {fade_ms} ms dip, the device holding {hold_ms:?} ms");
            let rig = Rig::build(files(), sim::App::new(), Settings { fade_ms, ..Settings::default() }, Extra { hold_ms, ..Extra::default() });
            rig.engine.play_at(0, 0);
            // Read on into b well before a ends.
            assert!(rig.wait_for(60, |r| r.engine.status().position_ms > 24_000), "{case}");
            mv(&rig.engine);
            // The device's rate, the tone of the last half second heard at it, and the frames heard.
            let heard = |rig: &Rig| {
                let rate = rig.card.lock().feed.as_ref().map_or(0, |f| f.format().rate);
                let left: Vec<f64> = rig.heard.lock().iter().step_by(2).map(|&v| v as f64).collect();
                let last = &left[left.len().saturating_sub(rate as usize / 2)..];
                let ups = last.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
                (rate, ups as f64 * 2.0, left.len())
            };
            if !rig.wait_for(10, |r| (2_000..10_000).contains(&r.engine.status().position_ms)) {
                let s = rig.engine.status();
                wrong.push(format!("{case}: stuck on {:?} at {} ms", s.id, s.position_ms));
                continue;
            }
            let before = heard(&rig);
            rig.engine.pause();
            rig.run(1_000);
            rig.engine.play();
            rig.run(3_000);
            let after = heard(&rig);
            for (when, (rate, hz, _)) in [("", before), (" after a pause", after)] {
                if rate != want_rate || (hz - want_hz).abs() > 4.0 {
                    wrong.push(format!("{case}{when}: {hz} Hz at {rate} Hz"));
                }
            }
            if after.2 < before.2 + want_rate as usize * 2 {
                wrong.push(format!("{case}: {} frames heard in the 3 s after the pause", after.2 - before.2));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Regression: the device was told the music ends where a song at another rate was read ahead (it plays
/// out before opening again), and kept being told so when another song at its own rate came to follow
/// instead: a starts-when-full AudioTrack was stopped whenever the ring ran empty between bursts.
#[test]
fn music_goes_on_where_the_next_rate_no_longer_follows() {
    let (a, b, x) = (common::sine(48_000, 440.0, 30.0, 8_000.0), common::sine(RATE, 660.0, 30.0, 8_000.0), common::sine(48_000, 550.0, 30.0, 8_000.0));
    let files = vec![("a".to_string(), wav_at(&a, 48_000), 30_000), ("b".to_string(), wav(&b), 30_000), ("x".to_string(), wav_at(&x, 48_000), 30_000)];
    let rig = Rig::build(files, sim::App::new(), Settings::default(), Extra::default());
    rig.queue.lock().set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(60, |r| r.card.lock().feed.as_ref().is_some_and(|f| f.ending())), "b is read ahead: the device plays a out");
    rig.queue.lock().insert(1, vec![ItemKey::own("x")], nori_player::playlist::Hand::No);
    rig.engine.queue_changed();
    rig.engine.replan();
    rig.run(200);
    let mut told_ending_ms = None;
    assert!(rig.wait_for(60, |r| {
        let s = r.engine.status();
        if told_ending_ms.is_none() && s.index == Some(0) && r.card.lock().feed.as_ref().is_some_and(|f| f.ending()) {
            told_ending_ms = Some(s.position_ms);
        }
        s.index == Some(1) && s.position_ms > 2_000
    }), "{:?}", rig.engine.status());
    assert_eq!(told_ending_ms, None, "the device was told the music ends in a, with x to follow");
    assert_eq!(rig.card.lock().feed.as_ref().map(|f| f.format().rate), Some(48_000));
    let left: Vec<f64> = rig.heard.lock().iter().step_by(2).map(|&v| v as f64).collect();
    let ups = left[left.len() - 48_000..].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    assert!((ups as i64 - 550).abs() <= 2, "x at its pitch: {ups} Hz");
}

/// A song added after the last one was read to its end follows it, and the device is no longer told
/// the music ends (the web's worklet would play it unbuffered).
#[test]
fn a_song_added_after_the_last_was_read_ends_the_end() {
    let (a, b) = (common::sine(RATE, 440.0, 30.0, 8_000.0), common::sine(RATE, 660.0, 30.0, 8_000.0));
    let files = vec![("a".to_string(), wav(&a), 30_000), ("b".to_string(), wav(&b), 30_000)];
    let rig = Rig::build(files, sim::App::new(), Settings::default(), Extra::default());
    rig.queue.lock().set(vec![ItemKey::own("a")], Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(60, |r| r.card.lock().feed.as_ref().is_some_and(|f| f.ending())), "a is read to its end");
    rig.queue.lock().insert(1, vec![ItemKey::own("b")], nori_player::playlist::Hand::No);
    rig.engine.queue_changed();
    assert!(rig.wait_for(60, |r| r.engine.status().index == Some(1) && r.engine.status().position_ms > 2_000), "{:?}", rig.engine.status());
    assert!(!rig.card.lock().feed.as_ref().is_some_and(|f| f.ending()), "b plays with the end no longer told");
}

/// A 16-bit mono WAV file of `samples` at [`RATE`].
fn wav_mono(samples: &[i16]) -> Vec<u8> {
    let mut w = wav(samples);
    w[22..24].copy_from_slice(&1u16.to_le_bytes());
    w[28..32].copy_from_slice(&(RATE * 2).to_le_bytes());
    w[32..34].copy_from_slice(&2u16.to_le_bytes());
    w
}

/// A mono song after a stereo one: the device opens again for one channel, and the mono song is heard
/// whole after the stereo one, as is a stereo one after it.
#[test]
fn songs_of_other_channels_are_heard_after_the_device_opens_again() {
    let (a, b, c) = (music(3.0, 66), music(1.5, 67), music(3.0, 68));
    let files = vec![("a".to_string(), wav(&a), 3_000), ("b".to_string(), wav_mono(&b), 3_000), ("c".to_string(), wav(&c), 3_000)];
    let rig = Rig::build(files, sim::App::new(), Settings::default(), Extra::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?} {:?}", rig.engine.status(), rig.events.lock());
    assert_eq!(rig.opened.load(Ordering::Relaxed), 3, "opened for two channels, one, and two again");
    let heard = rig.heard.lock().clone();
    let want: Vec<i16> = a.iter().chain(&b).chain(&c).copied().collect();
    assert!(heard == want, "a, b and c whole: {} of {} samples", heard.len(), want.len());
}

#[test]
fn device_format_choices() {
    // A gapless join into another rate reopens the device at that rate instead of resampling.
    let (a, b) = (music(6.0, 51), music(6.0, 52));
    let files = vec![("a".to_string(), wav(&a), 6_000), ("b".to_string(), wav_at(&b, 48_000), (b.len() / 2) as i64 * 1000 / 48_000)];
    let rig = Rig::build(files, sim::App::new(), Settings::default(), Extra::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    assert_eq!(rig.opened.load(Ordering::Relaxed), 2, "opened again for b");
    assert_eq!(rig.card.lock().feed.as_ref().map(|f| f.format().rate), Some(48_000));
    assert!(heard[..a.len()] == a[..], "a whole");
    assert!(heard[a.len()..] == b[..], "b sample for sample, at 48 kHz");

    // With a 48 kHz maximum, 96 kHz is halved at its own pitch and level; 44.1 kHz passes.
    let secs = 3.0;
    let tone: Vec<i16> = (0..(96_000.0 * secs) as usize).flat_map(|i| [((i as f64 * 1000.0 * std::f64::consts::TAU / 96_000.0).sin() * 16000.0).round() as i16; 2]).collect();
    let files = vec![("hi".to_string(), wav_at(&tone, 96_000), 3_000)];
    let rig = Rig::build(files, sim::App::new(), Settings { max_rate: 48_000, ..Settings::default() }, Extra::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(rig.card.lock().feed.as_ref().map(|f| f.format().rate), Some(48_000), "opened at 48 kHz");
    let heard: Vec<f64> = rig.heard.lock().as_chunks::<2>().0.iter().map(|c| c[0] as f64).collect();
    assert!((heard.len() as f64 - 48_000.0 * secs).abs() < 200.0, "three seconds at 48 kHz: {} frames", heard.len());
    // Fitted over 1500 cycles: level kept, only 16-bit rounding left.
    let mid = &heard[12_000..12_000 + 48 * 1_500];
    let w = 1000.0 * std::f64::consts::TAU / 48_000.0;
    let (mut s, mut c) = (0.0, 0.0);
    for (i, v) in mid.iter().enumerate() {
        s += v * (w * i as f64).sin();
        c += v * (w * i as f64).cos();
    }
    let amp = 2.0 * (s * s + c * c).sqrt() / mid.len() as f64;
    assert!((amp - 16000.0).abs() < 16.0, "at its level: {amp:.1}");
    let (a, b) = ((s * 2.0 / mid.len() as f64), (c * 2.0 / mid.len() as f64));
    let resid = (mid.iter().enumerate().map(|(i, v)| (v - a * (w * i as f64).sin() - b * (w * i as f64).cos()).powi(2)).sum::<f64>() / mid.len() as f64).sqrt();
    assert!(resid < 1.0, "the tone and the rounding: {resid:.2} left");

    let a = music(4.0, 53);
    let rig = Rig::build(vec![("a".to_string(), wav(&a), 4_000)], sim::App::new(), Settings { max_rate: 48_000, ..Settings::default() }, Extra::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert!(*rig.heard.lock() == a, "44.1 kHz, under the maximum: as it is");

    // Device 16 bit gets 16 bit chain.
    let a = music24(8.0, 10);
    let files = vec![("a".to_string(), wav24(&a), 8_000)];
    let rig = Rig::build(files, sim::App::new(), Settings { hi_res: true, ..Settings::default() }, Extra::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    let expected: Vec<i16> = a.iter().map(|v| (*v as f32 / 256.0).round_ties_even() as i16).collect();
    assert!(heard == expected, "rounded to 16 bits as the decoder rounds");
    assert!(rig.heard_f.lock().is_empty());
}

fn files(songs: &[(&str, &[i16])]) -> Vec<(String, Vec<u8>, i64)> {
    songs.iter().map(|(id, s)| (id.to_string(), wav(s), (s.len() / 2) as i64 * 1000 / RATE as i64)).collect()
}

#[test]
fn failed_songs() {
    let (a, b) = (music(10.0, 11), music(6.0, 12));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let extra = Extra::default();
    // Four seconds of a come, then the connection breaks.
    extra.server.cut.lock().push(("a".into(), 44 + RATE as u64 * 4 * 4));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(40, |r| r.engine.status().waiting), "{:?}", rig.events.lock());
    let events = rig.events.lock().clone();
    assert!(events.iter().any(|e| matches!(e, Event::Error { id, .. } if id.as_ref().is_some_and(|k| k.id == "a"))), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, Event::Stopped { .. })), "it waits, not stops: {events:?}");
    let st = rig.engine.status();
    assert_eq!((st.state, st.buffering, st.index), (State::Playing, true, Some(0)), "still playing a, as far as anyone can tell");
    let heard = rig.heard.lock().len();
    // b needs the same network: the player stays on a rather than skip to fail again.
    assert!((1..=4 * RATE as usize * 2).contains(&heard), "only the first four seconds of a were available: {heard} samples heard");
    // The network comes back: a goes on from where it broke, at the next try.
    rig.server.cut.lock().clear();
    assert!(rig.wait_for(40, Rig::ended), "{:?}", rig.events.lock());
    let after = rig.heard.lock().clone();
    assert!(after[..heard] == a[..heard], "what came of a first");
    let tail = &after[heard..];
    assert!(tail.len() >= b.len() && tail[tail.len() - b.len()..] == b[..], "then b, whole");
    let resumed = &tail[..tail.len() - b.len()];
    let remaining = a.len() - heard;
    assert!(resumed.len().abs_diff(remaining) <= RATE as usize / 5, "a resumed within 100 ms of the break: {} samples, expected {remaining}", resumed.len());
    assert!(a.ends_with(resumed), "a played through to its end in order");
    assert!(rig.events.lock().contains(&Event::Waiting(false)));

    // A pause ends the wait; play tries the song at once.
    let a = music(3.0, 21);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let extra = Extra::default();
    extra.server.cut.lock().push(("a".into(), 0));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, |r| r.engine.status().waiting), "{:?}", rig.events.lock());
    rig.engine.pause();
    assert!(rig.wait_for(10, |r| r.engine.status().state == State::Paused && !r.engine.status().waiting), "{:?}", rig.events.lock());
    rig.server.cut.lock().clear();
    rig.engine.play();
    assert!(rig.wait_for(20, Rig::ended), "{:?}", rig.events.lock());
    assert!(*rig.heard.lock() == a, "a, whole, not the clock run over nothing");

    // Told the network is back, the song is tried before its time.
    let extra = Extra::default();
    extra.server.cut.lock().push(("a".into(), 0));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, |r| r.engine.status().waiting), "{:?}", rig.events.lock());
    rig.server.cut.lock().clear();
    rig.engine.network_back();
    rig.run(4_000);
    assert!(rig.ended(), "played before the first retry at 5 s: {:?}", rig.events.lock());
    assert!(*rig.heard.lock() == a, "the whole song played once the network came back");
}

/// A cast's device taking the songs during a network wait ends the wait: the device plays on from
/// where the song waited, and nothing is tried here.
#[test]
fn a_cast_taking_the_songs_ends_a_network_wait() {
    let a = music(10.0, 22);
    let extra = Extra::default();
    extra.server.cut.lock().push(("a".into(), 44 + RATE as u64 * 4 * 2));
    let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, |r| r.engine.status().waiting), "{:?}", rig.events.lock());
    let asked = rig.server.requests.lock().len();
    rig.engine.play_elsewhere(None, None);
    rig.run(100);
    let st = rig.engine.status();
    assert_eq!((st.state, st.index, st.waiting, st.buffering), (State::Playing, Some(0), false, false), "the device plays a");
    assert!(rig.events.lock().contains(&Event::Waiting(false)));
    rig.run(10_000);
    assert_eq!(rig.server.requests.lock().len(), asked, "nothing is tried here");
    rig.engine.look();
    rig.run(10);
    assert!(rig.engine.status().position_ms > 10_000, "the place runs on as the device plays");
}

/// Another card put in during a network wait plays the song as soon as it comes.
#[test]
fn a_card_put_in_during_a_network_wait_plays_the_song() {
    let a = music(10.0, 23);
    let extra = Extra::default();
    extra.server.cut.lock().push(("a".into(), 44 + RATE as u64 * 4 * 2));
    let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, |r| r.engine.status().waiting), "{:?}", rig.events.lock());
    rig.server.cut.lock().clear();
    let heard = rig.heard.lock().len();
    let next = Recorder::new(rig.card.clone());
    rig.engine.set_card(Box::new(next), None, false);
    assert!(rig.time.until(Duration::from_secs(4), || rig.heard.lock().len() > heard + RATE as usize * 2), "played before the first retry at 5 s");
    rig.engine.look();
    rig.run(10);
    let st = rig.engine.status();
    assert_eq!((st.state, st.waiting, st.buffering), (State::Playing, false, false));
    assert!(st.position_ms > 2_500, "the place moves with the music: {}", st.position_ms);
}

#[test]
fn loading_song_does_not_block_engine() {
    let (slow, a) = (music(6.0, 13), music(6.0, 14));
    let songs: [(&str, &[i16]); 2] = [("slow", &slow), ("a", &a)];
    let extra = Extra::default();
    // Slower than the test's limit: an engine that waited would fail.
    extra.server.slow.lock().push(("slow".into(), Duration::from_secs(60)));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    rig.engine.next();
    assert!(rig.wait_for(40, Rig::ended), "next was taken while slow was opening: {:?}", rig.events.lock());
    assert!(*rig.heard.lock() == a, "a, whole");
}

#[test]
fn skipped_explicit_song_never_heard() {
    let (a, x, b) = (music(5.0, 15), music(5.0, 16), music(5.0, 17));
    let songs: [(&str, &[i16]); 3] = [("a", &a), ("x", &x), ("b", &b)];
    let extra = Extra { skip: vec!["x".into()], ..Extra::default() };
    let server = extra.server.clone();
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert!(*rig.heard.lock() == [a.clone(), b.clone()].concat(), "a joined straight to b");
    assert!(!server.requests.lock().iter().any(|(u, _)| u == "x"), "x not even fetched");

    // When every song is explicit, Repeat One stays on the selected song.
    let extra = Extra { skip: vec!["a".into(), "x".into()], ..Extra::default() };
    let rig = Rig::build(files(&songs[..2]), sim::App::new(), Settings::default(), extra);
    rig.queue.lock().set_repeat(nori_player::playlist::REPEAT_ONE);
    rig.engine.set_repeat(nori_player::playlist::REPEAT_ONE);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(15, |r| r.heard.lock().len() >= 2 * a.len()));
    assert!(rig.heard.lock().starts_with(&a.repeat(2)), "a plays twice");
    assert!(!rig.server.requests.lock().iter().any(|(u, _)| u == "x"), "x never fetched on repeat");
    assert_eq!(*rig.server.ahead.lock(), None);
}

#[test]
fn cached_song_replays_without_network() {
    let a = music(8.0, 18);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let dir = nori_testdir::TempDir::new("cache");
    let store = Store::open(dir.path(), 64 << 20).unwrap();
    let first = Extra { store: Some(store.clone()), ..Extra::default() };
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), first);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(rig.server.requests.lock().len(), 1);
    drop(rig);
    assert!(store.cached("a:0").is_some(), "kept as it loaded");
    let again = Extra { store: Some(store.clone()), ..Extra::default() };
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), again);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert!(rig.server.requests.lock().is_empty(), "{:?}", rig.server.requests.lock());
    assert!(*rig.heard.lock() == a, "the same song, from the disk");
}

#[test]
fn cached_server_error_is_replaced_with_audio() {
    let a = music(8.0, 18);
    let dir = nori_testdir::TempDir::new("cached-server-error");
    let store = Store::open(dir.path(), 64 << 20).unwrap();
    let answer = br#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"data not found"}}}"#;
    let mut entry = store.writer("a:0").unwrap();
    assert!(entry.write(0, answer));
    assert!(entry.finish(answer.len() as u64));

    let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), Extra { store: Some(store.clone()), ..Extra::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert!(*rig.heard.lock() == a, "the fetched song is heard");
    assert_eq!(&*rig.server.requests.lock(), &[("a".into(), 0)]);
    assert!(std::fs::read(store.cached("a:0").unwrap()).unwrap().starts_with(b"RIFF"));
}

#[test]
fn idle_release_and_reopen() {
    let a = music(12.0, 19);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let extra = Extra { idle_release_ms: Some(300), ..Extra::default() };
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.shut.load(Ordering::Relaxed) == 1), "let go after the idle time");
    assert_eq!(rig.engine.status().releases, 1);
    assert_eq!(rig.engine.status().state, State::Paused);
    assert_eq!(rig.events.lock().iter().filter(|e| **e == Event::LongPause).count(), 1, "said once");
    rig.engine.play();
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(rig.opened.load(Ordering::Relaxed), 2, "opened again on play");
    let heard = rig.heard.lock().clone();
    // Resumed at the millisecond it stopped.
    let again = heard.len() - a.len();
    assert!(again <= RATE as usize * 2 / 1000, "{again} samples heard again");
    let (head, tail) = (RATE as usize * 2 * 3, a.len() - RATE as usize * 2 * 6);
    assert!(heard[..head] == a[..head] && heard[heard.len() - tail..] == a[a.len() - tail..], "from the start, and on to the end");
}

/// The platform's audio focus: granted or not, asked for and given back.
#[derive(Clone, Default)]
struct FocusDoor(Arc<Mutex<(bool, u32, u32)>>);

impl nori_engine::FocusRequest for FocusDoor {
    fn request(&mut self) -> bool {
        let mut d = self.0.lock();
        d.1 += 1;
        d.0
    }

    fn abandon(&mut self) {
        self.0.lock().2 += 1;
    }
}

/// A call (a loss of the focus for a while) holds the music and its end plays it again; play pressed
/// during it stays silent; a pause during it is not undone by its end and gives the focus back; a loss
/// for good never plays again by itself.
#[test]
fn the_audio_focus_holds_the_music_in_order() {
    use nori_player::focus::{Focus, Hold};
    let a = music(60.0, 19);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), Extra::default());
    let door = FocusDoor::default();
    door.0.lock().0 = true;
    rig.engine.ask_focus_of(Box::new(door.clone()));
    let heard = |r: &Rig| r.heard.lock().len();
    let holds = |r: &Rig| r.events.lock().iter().filter_map(|e| if let Event::Focus { hold, .. } = e { Some(*hold) } else { None }).collect::<Vec<_>>();
    rig.engine.go_to(0, 0);
    rig.engine.play();
    assert!(rig.wait_for(10, |r| heard(r) > RATE as usize * 2));
    assert_eq!(door.0.lock().1, 1, "asked for before playing");

    rig.engine.focus(Focus::LostTransient);
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    door.0.lock().0 = false;
    rig.engine.play();
    rig.run(2_000);
    let silent = heard(&rig);
    rig.run(2_000);
    assert_eq!(heard(&rig), silent, "refused during the call");
    assert_eq!(holds(&rig), [Hold::Held, Hold::Held], "held, and said again for the refused play");
    door.0.lock().0 = true;
    rig.engine.focus(Focus::Gained);
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Playing && heard(r) > silent), "the call over: plays on");

    rig.engine.focus(Focus::LostTransient);
    rig.engine.pause();
    rig.engine.focus(Focus::Gained);
    rig.run(2_000);
    assert_eq!(rig.engine.status().state, State::Paused, "the listener's pause stands");
    assert_eq!(door.0.lock().2, 1, "the focus given back");

    rig.engine.play();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Playing));
    rig.engine.focus(Focus::Lost);
    rig.engine.focus(Focus::Gained);
    rig.run(2_000);
    assert_eq!(rig.engine.status().state, State::Paused, "lost for good");
    assert_eq!(holds(&rig).last(), Some(&Hold::Lost));
}

/// Every press that would start the music asks for the focus first: refused, it moves the place and
/// stays silent.
#[test]
fn presses_that_play_ask_for_the_focus() {
    type Press = fn(&Rig);
    let paused: [(&str, Press); 3] = [
        ("play at", |r| _ = r.engine.play_at(1, 0)),
        ("next", |r| _ = r.engine.next()),
        ("previous", |r| _ = r.engine.previous()),
    ];
    let ended: [(&str, Press); 2] = [("seek", |r| r.engine.seek(1_000)), ("go to", |r| _ = r.engine.go_to(0, 0))];
    for (after_end, presses) in [(false, &paused[..]), (true, &ended[..])] {
        for (name, press) in presses {
            let (a, b) = (music(3.0, 70), music(3.0, 71));
            let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings::default());
            let door = FocusDoor::default();
            door.0.lock().0 = true;
            rig.engine.ask_focus_of(Box::new(door.clone()));
            rig.engine.go_to(0, 0);
            rig.engine.play();
            if after_end {
                assert!(rig.wait_for(20, Rig::ended), "{name}: {:?}", rig.events.lock());
            } else {
                assert!(rig.wait_for(10, |r| !r.heard.lock().is_empty()));
                rig.engine.pause();
                assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
            }
            let heard = rig.heard.lock().len();
            door.0.lock().0 = false;
            press(&rig);
            rig.run(2_000);
            assert_eq!(rig.heard.lock().len(), heard, "{name}: silent when the focus is refused");
            assert_eq!(door.0.lock().1, 2, "{name}: the focus asked for");
            assert_ne!(rig.engine.status().state, State::Playing, "{name}");
        }
    }
}

/// A focus hold said before a later play is that play's past: a client applying it to the play would
/// show paused over the music; one said for the play itself (refused) stands.
#[test]
fn a_play_supersedes_an_older_focus_hold() {
    use nori_player::focus::{Focus, Hold};
    let a = music(10.0, 19);
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    let door = FocusDoor::default();
    door.0.lock().0 = true;
    rig.engine.ask_focus_of(Box::new(door.clone()));
    let last_hold = |r: &Rig| r.events.lock().iter().rev().find(|e| matches!(e, Event::Focus { .. })).cloned();
    rig.engine.go_to(0, 0);
    rig.engine.play();
    assert!(rig.wait_for(5, |r| !r.heard.lock().is_empty()));
    rig.engine.focus(Focus::LostTransient);
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| matches!(last_hold(r), Some(Event::Focus { hold: Hold::Lost, .. }))));
    let lost = last_hold(&rig).unwrap();
    rig.engine.play();
    assert!(rig.engine.superseded(&lost), "the pause's hold is over once play is asked for");
    assert!(rig.wait_for(5, |r| matches!(last_hold(r), Some(Event::Focus { hold: Hold::Free, .. }))));

    rig.engine.focus(Focus::LostTransient);
    door.0.lock().0 = false;
    rig.engine.play();
    assert!(rig.wait_for(5, |r| r.events.lock().iter().filter(|e| matches!(e, Event::Focus { hold: Hold::Held, .. })).count() == 3));
    assert!(!rig.engine.superseded(&last_hold(&rig).unwrap()), "the refused play's own hold stands");
}

/// A call outlasting the long pause: the client stops the music it let go, and the call's end must not
/// read as the focus back to play on (Android's player went on wanting to play, stopped).
#[test]
fn music_let_go_during_a_call_stays_paused() {
    use nori_player::focus::{Focus, Hold};
    let a = music(60.0, 19);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), Extra { idle_release_ms: Some(300), ..Extra::default() });
    let door = FocusDoor::default();
    door.0.lock().0 = true;
    rig.engine.ask_focus_of(Box::new(door.clone()));
    rig.engine.go_to(0, 0);
    rig.engine.play();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    rig.engine.focus(Focus::LostTransient);
    assert!(rig.wait_for(5, |r| r.events.lock().contains(&Event::LongPause)));
    rig.engine.pause();
    rig.run(500);
    let holds: Vec<Hold> = rig.events.lock().iter().filter_map(|e| if let Event::Focus { hold, .. } = e { Some(*hold) } else { None }).collect();
    assert_eq!(holds, [Hold::Held, Hold::Lost], "held by the call, then over for good");
    assert_eq!(door.0.lock().2, 1, "the focus given back");
}

#[test]
fn released_at_once_when_the_music_moves_away() {
    let a = music(12.0, 19);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), Extra::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
    rig.engine.release_now();
    assert!(rig.wait_for(5, |r| r.shut.load(Ordering::Relaxed) == 1), "let go without the idle time");
    assert_eq!((rig.engine.status().releases, rig.engine.status().state), (1, State::Paused));
    rig.engine.play();
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(rig.opened.load(Ordering::Relaxed), 2, "opened again on play");
}

#[test]
fn idle_release_after_queue_ends() {
    let a = music(2.0, 19);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let extra = Extra { idle_release_ms: Some(300), ..Extra::default() };
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert!(rig.wait_for(5, |r| r.shut.load(Ordering::Relaxed) == 1), "let go after the idle time");
    assert_eq!(rig.engine.status().releases, 1);
    assert!(rig.wait_for(5, |r| r.engine.held().songs == 0), "the song's bytes let go: {:?}", rig.engine.held());
    assert!(!rig.events.lock().contains(&Event::LongPause), "ended is no pause");
    rig.heard.lock().clear();
    rig.engine.play();
    assert!(rig.wait_for(30, |r| r.heard.lock().len() >= a.len() && r.engine.status().state == State::Ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    let head = RATE as usize * 2;
    assert!(heard[..head] == a[..head], "played again from its start");
}

#[test]
fn playback_copy_changes_audio_but_keeps_both_queue_positions() {
    let (a, b) = (music(4.0, 19), music(4.0, 20));
    for (alternative, expected) in [("b", &b), ("unplugged", &a)] {
        let extra = Extra { on_disk: true, ..Extra::default() };
        *extra.server.playback_copy.lock() = Some(("a".into(), alternative.into()));
        let rig = Rig::build(files(&[("a", &a), ("b", &b)]), sim::App::new(), Settings::default(), extra);
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
        assert_eq!(song_events(&rig), [0, 1]);
        assert!(*rig.heard.lock() == [expected.as_slice(), b.as_slice()].concat());
        assert!(rig.server.requests.lock().is_empty());
    }
}

#[cfg(feature = "core")]
#[test]
fn plugin_playback_copy_opens_only_the_resolved_song_or_the_original_on_a_miss() {
    struct Lookup(bool);
    impl nori_core::providers::ResolveStream for Lookup {
        fn resolve(&self, address: &str) -> Option<nori_core::client::NetResult<String>> {
            (address == "nori-recording:1").then(|| if self.0 { Ok("b".into()) } else { Err(nori_core::providers::nowhere("unique recording")) })
        }

        fn refused(&self, _: &str) -> bool { false }
    }

    let (a, b) = (music(4.0, 19), music(4.0, 20));
    for hit in [true, false] {
        let extra = Extra { resolver: Some(Arc::new(Lookup(hit))), ..Extra::default() };
        *extra.server.playback_copy.lock() = Some(("a".into(), "nori-recording:1".into()));
        let rig = Rig::build(files(&[("a", &a), ("b", &b)]), sim::App::new(), Settings::default(), extra);
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
        let first = if hit { &b } else { &a };
        assert!(rig.heard.lock().as_slice() == [first.as_slice(), b.as_slice()].concat());
        assert_eq!(song_events(&rig), [0, 1]);
        assert!(rig.server.requests.lock().iter().all(|(url, _)| url == "b" || (!hit && url == "a")));
    }
}

#[cfg(feature = "core")]
#[test]
fn a_playback_copy_miss_prefetches_the_original_for_gapless_mix_and_seek() {
    struct Miss(std::sync::Weak<Server>, bool);
    impl nori_core::providers::ResolveStream for Miss {
        fn resolve(&self, address: &str) -> Option<nori_core::client::NetResult<String>> {
            if address != "nori-recording:miss" { return None }
            // The core remembers a definitive miss for this entry.
            if self.1 { self.0.upgrade()?.playback_copy.lock().take(); }
            Some(Err(nori_core::providers::nowhere("unique recording")))
        }
        fn refused(&self, _: &str) -> bool { false }
    }
    let (a, b) = (music(46.0, 31), music(20.0, 32));
    let songs = [("a", a.as_slice()), ("b", b.as_slice())];
    for (fade, seek, definitive) in [(0, false, true), (4, false, true), (0, true, true), (4, false, false), (0, true, false)] {
        let mut extra = Extra::default();
        extra.resolver = Some(Arc::new(Miss(Arc::downgrade(&extra.server), definitive)));
        *extra.server.playback_copy.lock() = Some(("b".into(), "nori-recording:miss".into()));
        let mut app = sim::App::new();
        app.prefs = crossfade(fade);
        let rig = Rig::build(files(&songs), app, Settings { crossfade_s: fade, ..Settings::default() }, extra);
        rig.engine.play_at(0, 0);
        rig.run(32_000);
        let requests = || rig.server.requests.lock().iter().filter(|(url, _)| url == "b").count();
        assert_eq!(requests(), 1, "the original must be buffering before handoff");
        if seek {
            assert!(rig.wait_for(10, |r| song_events(r).contains(&1)));
            rig.engine.go_to(1, 10_000);
        }
        assert!(rig.wait_for(30, Rig::ended));
        assert_eq!(requests(), 1, "reuse the buffered original");
        if seek {
            assert!(rig.heard.lock().ends_with(&b[RATE as usize * 2 * 11..]));
        } else {
            assert!(rig.heard.lock().as_slice() == simulated(&songs, crossfade(fade)));
        }
    }
}

#[test]
fn play_original_restarts_the_same_entry_without_the_playback_copy() {
    let (a, b) = (music(6.0, 19), music(6.0, 20));
    let extra = Extra { on_disk: true, ..Extra::default() };
    *extra.server.playback_copy.lock() = Some(("a".into(), "b".into()));
    let rig = Rig::build(files(&[("a", &a), ("b", &b)]), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize));
    assert!(rig.heard.lock().starts_with(&b[..RATE as usize]));
    *rig.server.playback_copy.lock() = None;
    rig.engine.go_to(0, 0);
    assert!(rig.wait_for(30, Rig::ended));
    // Allow the short volume ramp at the switch. The rest of the original and the
    // following song must reach the card sample for sample in their original order.
    assert!(rig.heard.lock().ends_with(&[&a[2 * RATE as usize..], &b[..]].concat()));
}

#[test]
fn refused_playback_copy_falls_back_to_the_selected_song() {
    let a = music(4.0, 19);
    for (ms, refused) in [(0, "refused"), (1000, "refused"), (1500, "refused&timeOffset=1")] {
        let extra = Extra::default();
        *extra.server.playback_copy.lock() = Some(("a".into(), "refused".into()));
        if refused.contains("timeOffset") {
            extra.server.transcodes.lock().push("refused".into());
        }
        extra.server.forbidden.lock().push(refused.into());
        let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), extra);
        rig.engine.play_at(0, ms);
        assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
        assert!(!rig.server.refused_at(refused).is_empty());
        assert_eq!(song_events(&rig), [0]);
        assert!(*rig.heard.lock() == a[(ms as usize * 2 * RATE as usize / 1000)..]);
    }
}

#[test]
fn song_in_pieces_plays_from_disk() {
    let (a, b) = (music(6.0, 19), music(4.0, 20));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let extra = Extra { on_disk: true, ..Extra::default() };
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    assert_eq!(rig.engine.held(), nori_engine::Held::default(), "no song's bytes in memory");
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let joined = [a, b].concat();
    assert!(*rig.heard.lock() == joined, "both songs whole, across their pieces");
    assert!(rig.server.requests.lock().is_empty(), "nothing asked of the network");
}

#[test]
fn device_gets_own_sound() {
    let a = vec![8000i16; RATE as usize * 2 * 16];
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let mut app = sim::App::new();
    // Headphones with a -6 dB profile.
    let quieter = nori_engine::Sound { preamp_db: -6.0206, ..Default::default() };
    app.device_sounds.insert("Wired headphones".into(), quieter);
    let rig = Rig::with_app(&songs, app, Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 2));
    // Paused, so the new chain applies at once.
    rig.engine.pause();
    assert!(rig.wait_for(10, |r| r.engine.status().state == State::Paused));
    let at = rig.heard.lock().len();
    let watch = rig.watch.lock();
    watch.as_ref().expect("the engine watches the output")(Device { kind: OutputKind::Wired, name: "Jack".into() });
    drop(watch);
    assert!(rig.wait_for(10, |r| r.events.lock().contains(&Event::Output { name: "Wired headphones".into() })));
    rig.engine.play();
    assert!(rig.wait_for(60, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    assert!(heard[..at].iter().all(|&v| v == 8000), "the speaker's sound up to the pause");
    // Faded in over the chain's 10 ms.
    let off = heard[at + 2 * RATE as usize / 50..].iter().position(|&v| (v - 4000).abs() > 1);
    assert_eq!(off, None, "the headphones' sound from then on");
}

/// A song that can be read in ranges leaves a large cover tag unread, even at the start.
#[test]
fn a_song_skips_its_tag_at_the_start_or_part_way() {
    let a: Vec<i16> = music(30.0 * 8_000.0 / RATE as f64, 83);
    let syncsafe = |n: usize| [(n >> 21) as u8 & 0x7f, (n >> 14) as u8 & 0x7f, (n >> 7) as u8 & 0x7f, n as u8 & 0x7f];
    // A 500 KB cover: five seconds on this link.
    let tag = 500_000;
    let mut file = [b"ID3".as_slice(), &[3, 0, 0], &syncsafe(tag)].concat();
    file.resize(10 + tag, 0);
    file.extend_from_slice(&common::wav(8_000, &a));
    let dir = nori_testdir::TempDir::new("cached-tag");
    let store = Store::open(dir.path(), 64 << 20).unwrap();
    for (secs, caching) in [(20, false), (0, false), (0, true)] {
        let extra = Extra { store: caching.then(|| store.clone()), ..Extra::default() };
        extra.server.slow.lock().push(("a".into(), Duration::from_millis(150)));
        extra.server.paced.lock().push(("a".into(), vec![(0, 100_000)]));
        let rig = Rig::build(vec![("a".into(), file.clone(), 30_000)], sim::App::new(), Settings::default(), extra);
        rig.engine.play_at(0, secs * 1000);
        let from = secs as usize * 8_000 * 2;
        assert!(rig.wait_for(10, |r| r.heard.lock().windows(256).any(|w| w == &a[from..from + 256])), "heard from {secs} s");
        if caching {
            assert!(rig.wait_for(30, Rig::ended));
            assert_eq!(rig.server.requests.lock().len(), 1);
            assert!(std::fs::read(store.cached("a:0").unwrap()).unwrap() == file, "the cache still gets the complete file");
        } else {
            assert!(rig.now_ms() < 2_000, "heard from {secs} s after {} ms", rig.now_ms());
        }
    }
}

#[test]
fn id3_tag_is_skipped() {
    // A cover-sized tag full of valid-looking MPEG layer I frames.
    let frames: Vec<u8> = (0..40_000).flat_map(|_| [[0xff, 0xff, 0x10, 0x00].as_slice(), &[0; 28]].concat()).collect();
    let syncsafe = |n: usize| [(n >> 21) as u8 & 0x7f, (n >> 14) as u8 & 0x7f, (n >> 7) as u8 & 0x7f, n as u8 & 0x7f];
    let a = music(1.0, 1);
    let mut file = [b"ID3".as_slice(), &[3, 0, 0], &syncsafe(frames.len())].concat();
    file.extend_from_slice(&frames);
    file.extend_from_slice(&wav(&a));
    let mut d = nori_engine::demux::Demuxed::open(Box::new(Cursor::new(file)), None, 0, None, nori_player::pcm::Encoding::Pcm16, Default::default()).unwrap();
    let mut out = Vec::new();
    while nori_player::pipeline::Reading::fill(&mut d) {
        out.extend(nori_player::pipeline::Reading::buffer(&d).as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b)));
    }
    assert!(out == a, "the song after the tag, sample for sample: {} of {} samples", out.len(), a.len());
}

#[test]
fn a_refill_keeps_a_pause_that_faded_into_the_end() {
    let a = music(1.0, 23);
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings { fade_ms: 150, ..Settings::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(5, |r| r.heard.lock().len() >= a.len() * 95 / 100));
    rig.engine.pause();
    rig.run(500);
    let before = rig.heard.lock().len();
    let end = rig.queue.lock().seqs()[0];
    rig.queue.lock().insert(1, vec![ItemKey::own("a")], nori_player::playlist::Hand::Auto);
    rig.engine.queue_changed();
    rig.engine.resume_after_refill(end);
    rig.run(2_000);
    assert_eq!(rig.heard.lock().len(), before, "the pause still stands after the fade");
    rig.engine.next();
    assert!(rig.wait_for(5, |r| r.heard.lock().len() >= before + a.len()));
}

#[test]
fn a_refill_respects_a_pause_or_refused_replay_at_the_end() {
    let a = music(1.0, 23);
    for action in ["pause", "play", "seek"] {
        let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(5, Rig::ended));
        let before = rig.heard.lock().len();
        if action == "pause" {
            rig.engine.pause();
        } else {
            let door = FocusDoor::default();
            rig.engine.ask_focus_of(Box::new(door.clone()));
            if action == "play" {
                rig.engine.play();
            } else {
                rig.engine.go_to(0, 0);
            }
            assert!(rig.wait_for(5, |_| door.0.lock().1 == 1));
            door.0.lock().0 = true;
        }
        let end = rig.queue.lock().seqs()[0];
        rig.queue.lock().insert(1, vec![ItemKey::own("a")], nori_player::playlist::Hand::Auto);
        rig.engine.queue_changed();
        rig.engine.resume_after_refill(end);
        rig.run(2_000);
        assert_eq!(rig.heard.lock().len(), before, "{action}");
        assert_eq!(rig.engine.status().state, State::Ended);
    }
}

#[test]
fn a_refill_does_not_skip_or_strand_a_replay_after_the_timer() {
    let (a, b) = (music(2.0, 23), music(1.0, 24));
    for during_replay in [true, false] {
        let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings::default());
        rig.queue.lock().remove(1, 2);
        rig.engine.queue_changed();
        let end = rig.queue.lock().seqs()[0];
        rig.engine.play_at(0, 0);
        rig.engine.pause_at_end(true);
        assert!(rig.wait_for(5, Rig::ended));
        let before = rig.heard.lock().len();

        // Android can still see Ended after sending the jump, or take the timer's
        // Stopped after sending it and still show paused at the replay's natural end.
        let replay = if during_replay {
            rig.events.lock().clear();
            rig.engine.go_to(0, 0)
        } else {
            let jump = rig.engine.skip_to(0, 0);
            assert!(rig.events.lock().contains(&Event::Stopped { plays: 0 }));
            assert!(rig.wait_for(5, |r| r.heard.lock().len() >= before + a.len() && r.engine.status().state == State::Ended));
            jump
        };
        rig.queue.lock().insert(1, vec![ItemKey::own("b")], nori_player::playlist::Hand::Auto);
        rig.engine.queue_changed();
        rig.engine.resume_after_refill(end);
        assert!(rig.wait_for(5, |r| { let s = r.engine.status(); s.index == Some(1) && s.state == State::Ended }));
        let heard = rig.heard.lock();
        assert!(heard[before..] == [&a[..], &b[..]].concat(), "heard {} samples after replay", heard.len() - before);
        assert!(rig.events.lock().iter().any(|e| matches!(e, Event::Song { index: 1, jumps, .. } if *jumps == replay)),
            "an automatic continuation must not consume the next Android jump number");
    }
}

#[test]
fn sleep_timer_survives_a_paused_seek() {
    resume_with_sleep_timer(|rig| rig.engine.seek(5_000), 1);
}

#[test]
fn sleep_timer_follows_a_parked_entry_past_another_copy() {
    resume_with_sleep_timer(|rig| {
        // Android sends even a seek within the current song as a queue index and position.
        rig.engine.go_to(0, 5_000);
        rig.queue.lock().insert(0, vec![ItemKey::own("a")], nori_player::playlist::Hand::No);
        rig.engine.queue_changed();
    }, 2);
}

#[test]
fn sleep_timer_survives_idle_release() {
    resume_with_sleep_timer(|rig| assert!(rig.wait_for(5, |r| r.engine.status().releases == 1)), 1);
}

fn resume_with_sleep_timer(while_paused: impl FnOnce(&Rig), next: usize) {
    let (a, b) = (music(8.0, 23), music(2.0, 24));
    let extra = Extra { idle_release_ms: Some(300), ..Extra::default() };
    let rig = Rig::build(files(&[("a", &a), ("b", &b)]), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(5, |r| r.heard.lock().len() >= RATE as usize * 2));
    rig.engine.pause_at_end(true);
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.events.lock().contains(&Event::State(State::Paused))));
    let paused = rig.heard.lock().len();
    while_paused(&rig);
    let from = rig.engine.status().position_ms as usize * RATE as usize / 1000 * 2;
    let plays = rig.engine.play();
    assert!(rig.wait_for(10, |r| r.ended() || r.events.lock().contains(&Event::Stopped { plays })));
    let heard = rig.heard.lock().clone();
    assert!(a.ends_with(&heard[paused..]), "only the rest of a, heard {} samples after Play", heard.len() - paused);
    assert!((heard.len() - paused).abs_diff(a.len() - from) <= RATE as usize * 2 / 1000, "resumed within a millisecond of the parked place");
    assert!(rig.events.lock().contains(&Event::Stopped { plays }));
    let s = rig.engine.status();
    assert_eq!((s.state, s.index, s.position_ms), (State::Paused, Some(next), 0));
    rig.engine.play();
    assert!(rig.wait_for(5, Rig::ended));
    assert!(rig.heard.lock()[heard.len()..] == b[..], "b starts on the next Play");
}

#[test]
fn sleep_timer_can_be_canceled_or_skipped_past_another_copy() {
    let (a, b) = (music(4.0, 23), music(2.0, 24));
    for skip in [true, false] {
        let rig = Rig::new(&[("a", &a), ("a", &a), ("b", &b)], prefs_off(), Settings::default());
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(5, |r| !r.heard.lock().is_empty()));
        rig.engine.pause_at_end(true);
        rig.engine.pause();
        rig.engine.seek(2_000);
        if skip {
            rig.engine.next();
        } else {
            rig.engine.pause_at_end(false);
            rig.engine.play();
        }
        assert!(rig.wait_for(10, Rig::ended), "skip {skip}: {:?}", rig.events.lock());
        assert!(rig.heard.lock().ends_with(&[&a[..], &b[..]].concat()), "the second copy plays straight through to b");
        assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. })));
    }
}

#[test]
fn sleep_timer_parks_without_place_checks() {
    let a = music(2.0, 23);
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &a)];
    let extra = Extra { idle_release_ms: Some(10_000), ..Extra::default() };
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    rig.engine.pause_at_end(true);
    assert!(rig.wait_for(5, |r| r.engine.status().index == Some(1) && r.engine.status().state == State::Paused));
    assert_eq!(rig.heard.lock().len(), a.len());
    let sleeps = rig.time.clock.sleeps();
    rig.run(8_000);
    assert_eq!(rig.time.clock.sleeps(), sleeps, "asleep until idle release");
    rig.run(4_000);
    assert_eq!(rig.engine.status().releases, 1);
    let sleeps = rig.time.clock.sleeps();
    rig.run(60_000);
    assert_eq!(rig.time.clock.sleeps(), sleeps, "asleep after idle release");
}

/// A stop from before a later play is superseded, and that play plays on. Regression: a client
/// honouring the stale stop showed paused over playing music.
#[test]
fn stop_before_play_superseded() {
    let (a, b) = (music(8.0, 23), music(6.0, 24));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), Extra::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 2));
    // The sleep timer stops at a's end.
    rig.engine.pause_at_end(true);
    let first = rig.engine.play();
    assert!(rig.wait_for(30, |r| r.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. }))), "{:?}", rig.events.lock());
    let stop = rig.events.lock().iter().find(|e| matches!(e, Event::Stopped { .. })).cloned().expect("said");
    assert_eq!(stop, Event::Stopped { plays: first }, "said after the tap's play was taken");
    assert!(!rig.engine.superseded(&stop), "no play asked for since: the stop stands");
    let second = rig.engine.play();
    assert!(second > first);
    assert!(rig.engine.superseded(&stop), "a play was asked for after it: the stop is over");
    assert!(rig.wait_for(20, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    assert!(heard.len() >= b.len() && heard[heard.len() - b.len()..] == b[..], "b, whole, after the stop");
    let events = rig.events.lock().clone();
    let at = events.iter().position(|e| *e == stop).expect("said");
    assert!(events[at..].contains(&Event::State(State::Playing)), "playing again after the stop: {events:?}");
    // A stop after the last play is not superseded.
    assert!(!rig.engine.superseded(&Event::Stopped { plays: second }));
    assert!(!rig.engine.superseded(&Event::Bridge { plays: second }));
}

/// `s` scaled by `gain`, rounded as the player rounds.
fn at(s: &[i16], gain: f32) -> Vec<i16> {
    s.iter().map(|&v| (v as f32 * gain).round() as i16).collect()
}

/// The first sample of `heard` further than dither allows from `ideal`.
fn beyond_dither(heard: &[i16], ideal: &[i16]) -> Option<usize> {
    heard.iter().zip(ideal).position(|(h, i)| (*h as i32 - *i as i32).abs() > 2)
}

// ---- settings changed while music plays ----

/// A shared `sim::App` the test changes while the engine plays, and the plan every transition takes
/// instead of the planner's, if any.
#[derive(Clone)]
struct Live(Arc<Mutex<sim::App>>, Option<Plan>);

impl Live {
    fn new(prefs: TransitionPrefs) -> Live {
        let mut app = sim::App::new();
        app.prefs = prefs;
        Live(Arc::new(Mutex::new(app)), None)
    }
}

impl Host for Live {
    fn plan_for(&mut self, outgoing_id: &ItemKey, seq: u64) -> Option<Plan> {
        self.1.clone().or_else(|| self.0.lock().plan_for(outgoing_id, seq))
    }

    fn wants_analysis(&mut self, song_id_key: &ItemKey) -> Option<u64> {
        let song_id = song_id_key.id.as_str();
        self.0.lock().wants_analysis(&ItemKey::own(song_id))
    }

    fn analysed(&mut self, song_id_key: &ItemKey, analyzer: Analyzer, channels: usize, frames: u64, rate: u32) {
        let song_id = song_id_key.id.as_str();
        self.0.lock().analysed(&ItemKey::own(song_id), analyzer, channels, frames, rate);
    }

    fn log(&mut self, message: &str) {
        self.0.lock().log(message);
    }

    fn now_ms(&self) -> i64 {
        self.0.lock().now_ms()
    }
}

impl App for Live {
    fn clock(&mut self, now_ms: i64) {
        self.0.lock().clock(now_ms);
    }

    fn auto_mix(&self) -> bool {
        self.0.lock().auto_mix()
    }

    fn window<S: nori_player::pipeline::Songs>(&mut self, songs: &S, ids: &[ItemKey], seqs: &[u64], shuffling: bool) {
        self.0.lock().window(songs, ids, seqs, shuffling);
    }

    fn transitions_off(&mut self, off: bool) {
        self.0.lock().transitions_off(off);
    }

    fn gain(&mut self, list: &nori_player::playlist::Playlist, index: usize) -> f32 {
        self.0.lock().gain(list, index)
    }

    fn spliced(&mut self, what: &str, at: nori_player::pipeline::Splice) {
        self.0.lock().spliced(what, at);
    }
}

/// Plays `songs` until two seconds were heard.
fn playing(songs: &[(&str, &[i16])], app: impl App + Send + 'static, settings: Settings) -> Rig {
    let rig = Rig::with_app(songs, app, settings);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 2));
    rig
}

/// A start an output plays seconds late (a Bluetooth headset taken by another device) is logged with what
/// the engine holds, and once heard, after how long.
#[test]
fn a_start_heard_late_is_logged() {
    let a = vec![8000i16; RATE as usize * 2 * 30];
    let live = Live::new(prefs_off());
    let extra = Extra { periods: Some((RATE as usize / 100, 5_000_000)), ..Extra::default() };
    let rig = Rig::build(files(&[("a", &a)]), live.clone(), Settings::default(), extra);
    let said = |what: &str| live.0.lock().log.iter().any(|l| l.contains(what));
    rig.engine.play_at(0, 0);
    rig.run(2_500);
    assert!(!said("no music heard"), "not yet: {:?}", live.0.lock().log);
    rig.run(1_000);
    assert!(said("playing, and no music heard for 3") && said("ring "), "{:?}", live.0.lock().log);
    assert!(rig.wait_for(10, |r| !r.engine.status().buffering), "heard in the end");
    assert!(said("music heard after "), "{:?}", live.0.lock().log);
}

#[test]
fn bit_perfect_drops_replay_gain() {
    let (a, b) = (music(20.0, 32), music(10.0, 33));
    let mut app = sim::App::new();
    app.gains.insert("a".into(), 0.5);
    app.gains.insert("b".into(), 0.5);
    let rig = playing(&[("a", &a), ("b", &b)], app, Settings::default());
    rig.engine.set_output(OutputFacts { bit_perfect: true, ..OutputFacts::default() });
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    assert!(heard[heard.len() - b.len()..] == b[..], "b untouched, at its own level");
}

#[test]
fn crossfade_setting_changes() {
    let (a, b) = (music(30.0, 36), music(10.0, 37));
    let live = Live::new(crossfade(6));
    let rig = playing(&[("a", &a), ("b", &b)], live.clone(), Settings::default());
    live.0.lock().prefs = prefs_off();
    rig.engine.replan();
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().clone();
    assert!(heard.len() == a.len() + b.len() && heard[..a.len()] == a[..] && heard[a.len()..] == b[..], "a then b, every sample");

    // Longer crossfade applies to next mix.
    let (a, b) = (music(30.0, 34), music(20.0, 35));
    let live = Live::new(crossfade(2));
    let rig = playing(&[("a", &a), ("b", &b)], live.clone(), Settings::default());
    live.0.lock().prefs = crossfade(6);
    rig.engine.replan();
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(rig.heard.lock().len(), a.len() + b.len() - RATE as usize * 2 * 6, "six seconds of overlap, not two");
}

/// An analysis of steady music at `bpm`.
fn measured(id: &str, bpm: f64, ms: i64) -> TrackAnalysis {
    TrackAnalysis {
        song_id: id.into(),
        analysis_version: ANALYSIS_VERSION,
        duration_ms: ms,
        bpm,
        bpm_confidence: 1.0,
        beat_offset_ms: 250.0,
        stability: 1.0,
        downbeat_confidence: 1.0,
        lufs: -14.0,
        silence_end_ms: ms,
        mixramp_end_ms: ms,
        intro_end_ms: 250,
        outro_start_ms: ms - 16_000,
        outro_bpm: bpm,
        outro_bpm_confidence: 1.0,
        outro_beat_offset_ms: 250.0,
        outro_stability: 1.0,
        intro_bpm: bpm,
        intro_bpm_confidence: 1.0,
        intro_beat_offset_ms: 250.0,
        intro_stability: 1.0,
        ..Default::default()
    }
}

#[test]
fn automix_switched_on() {
    let (a, b) = (music(40.0, 38), music(40.0, 39));
    let live = Live::new(prefs_off());
    let rig = playing(&[("a", &a), ("b", &b)], live.clone(), Settings::default());
    {
        let mut app = live.0.lock();
        app.analyses.insert("a".into(), measured("a", 120.0, 40_000));
        app.analyses.insert("b".into(), measured("b", 120.0, 40_000));
        app.prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() };
    }
    rig.engine.replan();
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let log = live.0.lock().log.clone();
    assert!(log.iter().any(|l| l.contains("transition a -> b: BeatMatched")), "{log:?}");
    assert!(log.iter().any(|l| l.contains("mixing: the next track arrived")), "{log:?}");
    assert!(rig.heard.lock().len() < a.len() + b.len(), "the songs overlap");

    // Automix on near end mixes.
    let (a, b) = (music(40.0, 54), music(40.0, 55));
    let live = Live::new(prefs_off());
    // At 26 s (mix at 28 s) the ring holds a's end and b.
    let rig = playing_until(&[("a", &a), ("b", &b)], live.clone(), Settings::default(), 26.0);
    {
        let mut app = live.0.lock();
        app.analyses.insert("a".into(), measured("a", 120.0, 40_000));
        app.analyses.insert("b".into(), measured("b", 120.0, 40_000));
        app.prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() };
    }
    rig.engine.set_settings(Settings { auto_mix: true, ..Settings::default() });
    rig.engine.replan();
    assert!(rig.wait_for(60, Rig::ended), "{:?} {:?} {:?}", rig.events.lock(), rig.engine.status(), live.0.lock().log);
    let log = live.0.lock().log.clone();
    assert!(log.iter().any(|l| l.contains("transition a -> b: BeatMatched")), "{log:?}");
    assert!(log.iter().any(|l| l.contains("mixing: the next track arrived")), "{log:?}");
    assert!(rig.heard.lock().len() < a.len() + b.len() - RATE as usize * 2 * 4, "the songs overlap: {log:?}");
}

// ---- the sound changed while music plays: heard as rendered offline ----

/// The chain the engine builds from `s` (not bit-perfect, no turned-up gain).
fn chain_of(s: &Settings) -> ChainSettings {
    ChainSettings { sound: s.sound.clone(), speed: s.speed, pitch: s.pitch, skip_silence: s.skip_silence, keep_eq: true, stages: s.stages.clone(), around: Default::default() }
}

/// Plays `raw` as the one song (or the songs `songs` whose chain input `raw` is), changing the settings
/// to each of `steps` once the card has heard its ms, and returns the rig and its log.
fn stepped(songs: &[(&str, &[i16])], prefs: TransitionPrefs, first: Settings, steps: &[(i64, Settings)]) -> (Rig, Live, Vec<usize>) {
    let live = Live::new(prefs);
    let rig = Rig::with_app(songs, live.clone(), first);
    rig.engine.play_at(0, 0);
    let mut asked = Vec::new();
    for (ms, s) in steps {
        let frames = (*ms * RATE as i64 / 1000) as usize;
        assert!(rig.wait_for(60, |r| r.heard.lock().len() >= frames * 2), "{ms} ms heard");
        asked.push(rig.heard.lock().len() / 2);
        rig.engine.set_settings(s.clone());
        // Apart by more than the engine gathers changes.
        rig.run(150);
    }
    assert!(rig.wait_for(120, Rig::ended), "{:?}", rig.events.lock());
    (rig, live, asked)
}

/// `s` from where the engine said it starts.
fn change_at(at: &nori_player::pipeline::Splice, s: &Settings) -> Change {
    Change { input: at.input as usize, output: at.output as usize, settings: chain_of(s), gain: 1.0 }
}

/// What the card heard is `raw` through the chain as first set, then as each step set it from where the
/// engine said the step started, spliced in there; each started within `late_ms` of the ear (the chain
/// is run again in steps, and a stage holding input makes output in bursts).
fn heard_as_rendered(rig: &Rig, live: &Live, raw: &[i16], first: &Settings, steps: &[(i64, Settings)], asked: &[usize], late_ms: usize) {
    let splices = live.0.lock().splices.clone();
    assert_eq!(splices.len(), steps.len(), "one splice per change: {splices:?}");
    let mut changes = vec![Change::start(chain_of(first))];
    let mut want = reference::render(raw, RATE, &changes);
    for ((splice, (_, s)), asked) in splices.iter().zip(steps).zip(asked) {
        assert!(splice.output as usize >= *asked && splice.output as usize <= asked + late_ms * RATE as usize / 1000, "the change starts at the ear ({asked}): {splice:?}");
        changes.push(change_at(splice, s));
        want = reference::spliced(&want, &reference::render(raw, RATE, &changes), splice.output as usize, RATE);
    }
    let want = reference::rounded(&want);
    let heard = rig.heard.lock().clone();
    // The compressor interpolates its gain over runs that end with each buffer, and the engine's buffers
    // are not the rendering's: the gain may differ a little where they split differently.
    let compressed = std::iter::once(first).chain(steps.iter().map(|(_, s)| s)).any(|s| s.sound.effects.compressor.is_some());
    if let Some(at) = reference::first_difference(&heard, &want, if compressed { 32 } else { 1 }) {
        panic!("heard is not what was rendered, {}", reference::describe(&heard, &want, at, RATE));
    }
    assert_eq!(rig.waits(), 0, "the card never found too little to play");
}

fn with_sound(sound: nori_engine::Sound) -> Settings {
    Settings { sound, ..Settings::default() }
}

/// Each change is heard from the ear on, as the chain renders it offline, and none fetches the song
/// again: (song, first settings, steps, how late a change may start in ms).
#[test]
fn sound_changes_seamlessly() {
    let squeeze = |preset: CompressorPreset| with_sound(nori_engine::Sound { effects: Effects { compressor: Some(preset.settings()), ..Effects::default() }, limiter: true, ..Default::default() });
    let mut gaps = music(30.0, 45);
    gaps[RATE as usize * 2 * 8..RATE as usize * 2 * 12].fill(0);
    gaps[RATE as usize * 2 * 20..RATE as usize * 2 * 23].fill(0);
    type Case = (&'static str, Vec<i16>, Settings, Vec<(i64, Settings)>, usize);
    let cases: Vec<Case> = vec![
        ("equalizer", music(20.0, 42), Settings::default(), vec![(3_000, loud_eq()), (7_000, with_sound(nori_engine::Sound { preamp_db: -6.0, limiter: true, mono: true, ..Default::default() })), (12_000, Settings::default())], 6),
        ("compressor", music(15.0, 43), Settings::default(), vec![(3_000, squeeze(CompressorPreset::Car)), (8_000, squeeze(CompressorPreset::Light))], 6),
        ("speed", music(20.0, 44), Settings::default(), vec![(3_000, Settings { speed: 1.5, ..Settings::default() }), (6_000, Settings { speed: 0.8, pitch: 1.1, ..Settings::default() }), (9_000, Settings::default())], 20),
        // On before the first silence, off in the middle of the second.
        ("silence skipping", gaps, loud_eq(), vec![(3_000, Settings { skip_silence: true, ..loud_eq() }), (17_500, loud_eq())], 120),
        ("all at once", music(20.0, 50), Settings::default(), vec![(2_000, loud_eq()), (4_000, Settings { speed: 1.3, ..loud_eq() }), (6_000, Settings { skip_silence: true, ..loud_eq() }), (8_000, quieter(-6.0))], 120),
    ];
    for (what, a, first, steps, late_ms) in cases {
        let (rig, live, asked) = stepped(&[("a", &a)], prefs_off(), first.clone(), &steps);
        heard_as_rendered(&rig, &live, &a, &first, &steps, &asked, late_ms);
        let requests = rig.server.requests.lock().clone();
        assert_eq!(requests.len(), 1, "{what}: {requests:?}");
        if what == "silence skipping" {
            assert!(rig.heard.lock().len() < a.len() - RATE as usize * 2 * 3, "the first silence mostly skipped");
        }
    }
}

#[test]
fn eq_change_in_a_mix() {
    let (a, b) = (music(20.0, 46), music(20.0, 47));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    // The crossfade runs from 14 s to 20 s of what is heard.
    let raw = simulated(&songs, crossfade(6));
    let steps = [(16_000, loud_eq())];
    let (rig, live, asked) = stepped(&songs, crossfade(6), Settings::default(), &steps);
    heard_as_rendered(&rig, &live, &raw, &Settings::default(), &steps, &asked, 6);

    // Equalizer changes seamlessly in a stretched automix.
    let (a, b) = (music(40.0, 44), music(40.0, 45));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() };
    let run = |steps: &[(i64, Settings)]| {
        let live = Live::new(prefs);
        for t in [measured("a", 120.0, 40_000), measured("b", 123.0, 40_000)] {
            live.0.lock().analyses.insert(t.song_id.clone(), t);
        }
        let rig = Rig::with_app(&songs, live.clone(), Settings::default());
        rig.engine.play_at(0, 0);
        let mut asked = Vec::new();
        for (ms, s) in steps {
            let frames = (*ms * RATE as i64 / 1000) as usize;
            assert!(rig.wait_for(60, |r| r.heard.lock().len() >= frames * 2));
            asked.push(rig.heard.lock().len() / 2);
            assert!(rig.engine.status().mixing, "changed in the mix");
            rig.engine.set_settings(s.clone());
        }
        assert!(rig.wait_for(120, Rig::ended));
        let log = live.0.lock().log.clone();
        assert!(log.iter().any(|l| l.contains("transition a -> b: BeatMatched") && l.contains("tempo x0.976")), "{log:?}");
        (rig, live, asked)
    };
    // What the chain is given, as a run without a change hears it.
    let (plain, _, _) = run(&[]);
    let raw = plain.heard.lock().clone();
    // In the middle of the mix, the incoming song stretched.
    let steps = [(33_000, loud_eq())];
    let (rig, live, asked) = run(&steps);
    heard_as_rendered(&rig, &live, &raw, &Settings::default(), &steps, &asked, 6);
}

#[test]
fn eq_change_after_seek_or_pause() {
    let a = music(20.0, 48);
    let live = Live::new(prefs_off());
    let rig = Rig::with_app(&[("a", &a)], live.clone(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    rig.engine.seek(10_000);
    assert!(rig.wait_for(5, |r| r.engine.status().position_ms >= 10_000));
    let heard = rig.heard.lock().len();
    assert!(rig.wait_for(5, |r| r.heard.lock().len() >= heard + 2 * 2 * BLOCK));
    let asked = rig.heard.lock().len();
    rig.engine.set_settings(loud_eq());
    assert!(rig.wait_for(30, Rig::ended));
    // The seek flushed the output: the chain's input starts at 10 s.
    let raw = &a[RATE as usize * 2 * 10..];
    let heard = rig.heard.lock().windows(256).position(|w| *w == raw[..256]).expect("the seek landed");
    let played: Vec<i16> = rig.heard.lock()[heard..].to_vec();
    let splices = live.0.lock().splices.clone();
    assert_eq!(splices.len(), 1, "{splices:?}");
    let s = splices[0];
    assert!((s.output as usize) * 2 + heard >= asked && (s.output as usize) * 2 + heard <= asked + 4 * BLOCK, "{s:?}");
    let start = Change::start(chain_of(&Settings::default()));
    let want = reference::spliced(&reference::render(raw, RATE, std::slice::from_ref(&start)), &reference::render(raw, RATE, &[start, change_at(&s, &loud_eq())]), s.output as usize, RATE);
    let want = reference::rounded(&want);
    // The noise of other frames: these were counted from the seek.
    if let Some(at) = reference::first_difference(&played, &want, 2) {
        panic!("{}", reference::describe(&played, &want, at, RATE));
    }

    // Equalizer change while paused heard on play.
    let a = music(15.0, 49);
    let live = Live::new(prefs_off());
    let rig = Rig::with_app(&[("a", &a)], live.clone(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    rig.run(1_000);
    let asked = rig.heard.lock().len() / 2;
    rig.engine.set_settings(loud_eq());
    rig.run(1_000);
    rig.engine.play();
    assert!(rig.wait_for(30, Rig::ended));
    heard_as_rendered(&rig, &live, &a, &Settings::default(), &[(0, loud_eq())], &[asked], 6);
}

#[test]
fn replay_gain_change_heard_at_once() {
    let a = music(15.0, 31);
    let live = Live::new(prefs_off());
    let rig = Rig::with_app(&[("a", &a)], live.clone(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
    live.0.lock().gains.insert("a".into(), 0.5);
    let asked = rig.heard.lock().len() / 2;
    rig.engine.gain_changed();
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let splices = live.0.lock().splices.clone();
    assert_eq!(splices.len(), 1, "{splices:?}");
    let s = splices[0];
    assert!(s.output as usize >= asked && s.output as usize <= asked + 2 * BLOCK, "{s:?}");
    // From there, every sample at its new level; before it as it was.
    let start = Change::start(chain_of(&Settings::default()));
    let quieter = Change { gain: 0.5, ..change_at(&s, &Settings::default()) };
    let want = reference::spliced(&reference::render(&a, RATE, std::slice::from_ref(&start)), &reference::render(&a, RATE, &[start, quieter]), s.output as usize, RATE);
    let want = reference::rounded(&want);
    let heard = rig.heard.lock().clone();
    if let Some(at) = reference::first_difference(&heard, &want, 1) {
        panic!("{}", reference::describe(&heard, &want, at, RATE));
    }
}

#[test]
fn replay_gain_change_heard_at_once_through_the_equalizer() {
    // The equalizer applies the song's gain: from the change on it is as if it had always been the new one.
    let a = music(15.0, 32);
    let live = Live::new(prefs_off());
    live.0.lock().gains.insert("a".into(), 0.7);
    let rig = Rig::with_app(&[("a", &a)], live.clone(), loud_eq());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
    live.0.lock().gains.insert("a".into(), 0.5);
    let asked = rig.heard.lock().len() / 2;
    rig.engine.gain_changed();
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let splices = live.0.lock().splices.clone();
    assert_eq!(splices.len(), 1, "{splices:?}");
    let s = splices[0];
    assert!(s.output as usize >= asked && s.output as usize <= asked + 2 * BLOCK, "{s:?}");
    let start = Change { gain: 0.7, ..Change::start(chain_of(&loud_eq())) };
    let quieter = Change { gain: 0.5, ..change_at(&s, &loud_eq()) };
    let want = reference::spliced(&reference::render(&a, RATE, std::slice::from_ref(&start)), &reference::render(&a, RATE, &[start, quieter]), s.output as usize, RATE);
    let want = reference::rounded(&want);
    let heard = rig.heard.lock().clone();
    if let Some(at) = reference::first_difference(&heard, &want, 1) {
        panic!("{}", reference::describe(&heard, &want, at, RATE));
    }
}

/// What the app does while music plays on a device holding seconds.
#[derive(Clone, Debug)]
enum Step {
    /// The app came in sight (the device shallow) or left it.
    Shallow(bool),
    Sound(Box<Settings>),
}

fn eq_at(db: f64) -> Settings {
    let bands = vec![nori_player::dsp::Band { kind: nori_player::types::EqKind::Peaking, freq: 1000.0, gain_db: db, q: 1.0, channel: 0 }];
    with_sound(nori_engine::Sound { bands, ..Default::default() })
}

/// On a device holding seconds (a phone's AudioTrack, 2 s deep and [`SHALLOW_MS`] shallow here) every
/// sound change is heard at once and as the chain renders it offline, nothing heard twice: deep, shallow,
/// while it drains from deep to shallow, deep again, one change after another (each landing in the blend
/// of the one before while the device takes nothing), in a mix. A device holding more than a quarter
/// second drops it and plays on from the ear, blended into the new sound there.
#[test]
fn changes_on_a_holding_device() {
    use Step::*;
    let graphic = |s: Vec<f64>| with_sound(nori_engine::Sound { graphic: s, ..Default::default() });
    let (a, b) = (music(20.0, 46), music(20.0, 47));
    let one: Vec<(&str, &[i16])> = vec![("a", &a)];
    let two: Vec<(&str, &[i16])> = vec![("a", &a), ("b", &b)];
    // The crossfade runs from 14 s to 20 s of what is heard.
    let mixed = simulated(&two, crossfade(6));
    // (what, the songs, what the chain is given, transitions, steps at ms heard)
    type Case<'a> = (&'static str, &'a [(&'a str, &'a [i16])], &'a [i16], TransitionPrefs, Vec<(i64, Step)>);
    let cases: Vec<Case> = vec![
        ("deep", &one, &a, prefs_off(), vec![(3_000, Sound(Box::new(loud_eq()))), (7_000, Sound(Box::default()))]),
        ("shallow", &one, &a, prefs_off(), vec![(1_000, Shallow(true)), (4_000, Sound(Box::new(loud_eq()))), (6_000, Sound(Box::new(eq_at(-4.0)))), (8_000, Sound(Box::default()))]),
        ("draining", &one, &a, prefs_off(), vec![(3_000, Shallow(true)), (3_100, Sound(Box::new(loud_eq()))), (7_000, Sound(Box::default()))]),
        ("back to back while draining", &one, &a, prefs_off(), vec![(3_000, Shallow(true)), (3_100, Sound(Box::new(eq_at(3.0)))), (3_250, Sound(Box::new(eq_at(6.0)))), (3_400, Sound(Box::new(eq_at(-6.0))))]),
        ("back to back shallow", &one, &a, prefs_off(), vec![(1_000, Shallow(true)), (4_000, Sound(Box::new(eq_at(3.0)))), (4_000, Sound(Box::new(eq_at(6.0)))), (4_000, Sound(Box::new(eq_at(-2.0)))), (4_000, Sound(Box::new(eq_at(9.0))))]),
        ("toggled", &one, &a, prefs_off(), vec![(1_000, Shallow(true)), (4_000, Sound(Box::new(loud_eq()))), (5_000, Sound(Box::default())), (6_000, Sound(Box::new(loud_eq()))), (6_200, Sound(Box::default()))]),
        ("preamp and mode", &one, &a, prefs_off(), vec![(1_000, Shallow(true)), (4_000, Sound(Box::new(quieter(-6.0)))), (5_000, Sound(Box::new(graphic(vec![6.0, -3.0, 0.0, 4.0, -6.0])))), (6_000, Sound(Box::new(eq_at(4.0)))), (7_000, Sound(Box::new(graphic(vec![0.0, 2.0, 0.0, 2.0, 0.0]))))]),
        ("deep again", &one, &a, prefs_off(), vec![(1_000, Shallow(true)), (4_000, Shallow(false)), (4_100, Sound(Box::new(loud_eq()))), (9_000, Shallow(true)), (9_100, Sound(Box::default()))]),
        ("in a mix, shallow", &two, &mixed, crossfade(6), vec![(1_000, Shallow(true)), (15_000, Sound(Box::new(loud_eq()))), (17_000, Sound(Box::new(eq_at(-3.0))))]),
        ("in a mix, draining", &two, &mixed, crossfade(6), vec![(15_000, Shallow(true)), (15_200, Sound(Box::new(loud_eq()))), (18_500, Sound(Box::default()))]),
    ];
    for (what, songs, raw, prefs, steps) in cases {
        let live = Live::new(prefs);
        let files = songs.iter().map(|(id, s)| (id.to_string(), wav(s), (s.len() / 2) as i64 * 1000 / RATE as i64)).collect();
        let rig = Rig::build(files, live.clone(), Settings::default(), Extra { hold_ms: Some(2_000), ..Extra::default() });
        rig.engine.play_at(0, 0);
        // Each change: the ear when it was asked, and what the device held then, frames.
        let mut asked = Vec::new();
        let mut sounds = Vec::new();
        for (ms, step) in &steps {
            let frames = (*ms * RATE as i64 / 1000) as usize;
            assert!(rig.wait_for(60, |r| r.heard.lock().len() >= frames * 2), "{what}: {ms} ms heard");
            match step {
                Shallow(on) => rig.engine.set_shallow(*on),
                Sound(s) => {
                    let held = rig.card.lock().held.len() / 2;
                    asked.push((rig.heard.lock().len() / 2, held));
                    sounds.push(*s.clone());
                    rig.engine.set_settings(*s.clone());
                }
            }
            // Apart by more than the engine gathers changes.
            rig.run(110);
        }
        assert!(rig.wait_for(120, Rig::ended), "{what}: {:?}", rig.events.lock());
        let splices = live.0.lock().splices.clone();
        assert_eq!(splices.len(), sounds.len(), "{what}: one splice per change: {splices:?}");
        let mut changes = vec![Change::start(chain_of(&Settings::default()))];
        let mut want = reference::render(raw, RATE, &changes);
        // What was there before the last splice, and where it was: one made at the same place blends
        // from that.
        let mut before = (usize::MAX, want.clone());
        // A device holding more than a quarter second drops it; the change starts up to 100 ms before
        // the ear, and the device plays on from where it got to.
        let (soon, early) = (RATE as usize / 4, RATE as usize / 10);
        for ((splice, s), &(ear, held)) in splices.iter().zip(&sounds).zip(&asked) {
            let at = splice.output as usize;
            assert!(at + early >= ear && at <= ear + held.min(soon) + 2 * BLOCK, "{what}: heard at once from the ear ({ear}), the device holding {held}: {splice:?}");
            changes.push(change_at(splice, s));
            if before.0 != at {
                before = (at, want);
            }
            want = reference::spliced(&before.1, &reference::render(raw, RATE, &changes), at, RATE);
        }
        let want = reference::rounded(&want);
        let heard = rig.heard.lock().clone();
        if let Some(at) = reference::first_difference(&heard, &want, 1) {
            panic!("{what}: heard is not what was rendered, {}", reference::describe(&heard, &want, at, RATE));
        }
        let dropped = asked.iter().filter(|&&(_, held)| held > soon).count() as u64;
        assert_eq!((rig.waits(), rig.flushes.load(Ordering::Relaxed)), (0, dropped), "{what}: never ran dry, dropped only what was held too long");
    }
}

/// A slider dragged: ten changes in 100 ms are made at most every 100 ms, the music never stops or
/// clicks, and it ends at the last.
#[test]
fn slider_drag_changes_seamlessly() {
    let a = common::sine(RATE, 440.0, 8.0, 12_000.0);
    let files = vec![("a".to_string(), wav(&a), 8_000)];
    let live = Live::new(prefs_off());
    let rig = Rig::build(files, live.clone(), quieter(-3.0), Extra { pace: Some(1.0), ..Extra::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    let started = rig.now_ms();
    for k in 0..10 {
        rig.engine.set_settings(quieter(-4.0 - k as f64));
        rig.run(10);
    }
    let took = rig.now_ms() - started;
    assert!(rig.wait_for(30, Rig::ended));
    let splices = live.0.lock().splices.clone().len() as i64;
    assert!(splices >= 2 && splices <= took / 100 + 2, "{splices} changes made for {took} ms of dragging");
    let heard = rig.heard.lock().clone();
    assert_eq!(heard.len(), a.len(), "not a sample more or less");
    assert_eq!(reference::clicks(&heard, RATE, 4.0), Vec::<usize>::new(), "no clicks");
    let loud = |s: &[i16]| (s.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
    let end = heard.len() - RATE as usize;
    let ratio = loud(&heard[end - RATE as usize..end]) / loud(&a[end - RATE as usize..end]);
    assert!((ratio - 10f64.powf(-13.0 / 20.0)).abs() < 0.01, "at the last step's level: {ratio}");
    assert_eq!(rig.waits(), 0);
}

/// Settings with a pre-amp of `db` (the chain on, only turning down).
fn quieter(db: f64) -> Settings {
    Settings { sound: nori_engine::Sound { preamp_db: db, ..Default::default() }, ..Settings::default() }
}

#[test]
fn hi_res_on_takes_next_song_untouched() {
    // a is long enough that b opens well after the change.
    let (a, b) = (music24(30.0, 43), music24(8.0, 44));
    let files = vec![("a".to_string(), wav24(&a), 30_000), ("b".to_string(), wav24(&b), 8_000)];
    let rig = Rig::build(files, sim::App::new(), Settings::default(), Extra { float: true, ..Extra::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard_f.lock().len() > RATE as usize * 2 * 2));
    rig.engine.set_settings(Settings { hi_res: true, ..Settings::default() });
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard_f.lock().clone();
    let tail = &heard[heard.len() - b.len()..];
    let off = tail.iter().zip(&b).position(|(h, s)| *h != *s as f32 / 8_388_608.0);
    assert_eq!(off, None, "b in all its 24 bits, in float");
    assert!(heard[..RATE as usize * 2].iter().zip(&a).all(|(h, s)| *h == (*s as f32 / 256.0).round_ties_even() / 32768.0), "a as 16 bits before");
}

#[test]
fn shallow_changes_nothing() {
    let a = music(12.0, 47);
    let files = vec![("a".to_string(), wav(&a), 12_000)];
    let rig = Rig::build(files, sim::App::new(), Settings::default(), Extra { pace: Some(1.0), hold_ms: Some(2_000), ..Extra::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 3));
    for on in [true, false, true, false] {
        rig.engine.set_shallow(on);
        assert!(rig.wait_for(2, |r| r.shallow.load(Ordering::Relaxed) == on), "shallow {on} at once");
        rig.run(1_500);
    }
    assert!(rig.wait_for(30, Rig::ended));
    assert!(*rig.heard.lock() == a, "every sample once, in order");
    assert_eq!((rig.waits(), rig.flushes.load(Ordering::Relaxed)), (0, 0), "never ran dry, nothing dropped");
}

// ---- skips pressed in a hurry ----

/// `n` songs of `secs`, named a, b, c...
fn many(n: usize, secs: f64, seed: u64) -> Vec<(String, Vec<i16>)> {
    (0..n).map(|k| (((b'a' + k as u8) as char).to_string(), music(secs, seed + k as u64))).collect()
}

fn listed(songs: &[(String, Vec<i16>)]) -> Vec<(&str, &[i16])> {
    songs.iter().map(|(id, s)| (id.as_str(), s.as_slice())).collect()
}

/// Plays the songs from `from_ms` into the first, at real-time pace.
fn at_pace(songs: &[(&str, &[i16])], app: impl App + Send + 'static, from_ms: i64) -> Rig {
    let files = songs.iter().map(|(id, s)| (id.to_string(), wav(s), (s.len() / 2) as i64 * 1000 / RATE as i64)).collect();
    let rig = Rig::build(files, app, Settings::default(), Extra { pace: Some(1.0), ..Extra::default() });
    rig.engine.play_at(0, from_ms);
    assert!(rig.wait_for(10, |r| !r.heard.lock().is_empty()), "it plays");
    rig
}

/// A client's shown song: moves on a press, then follows song events taken late ([`Shown::take`]).
#[derive(Default)]
struct Shown {
    current: usize,
    expecting: Option<usize>,
    sent: u64,
    taken: usize,
    /// Every change of the shown song.
    changes: Vec<usize>,
}

impl Shown {
    fn press(&mut self, to: usize, jump: u64) {
        if to != self.current {
            self.expecting = Some(to);
            self.current = to;
            self.changes.push(to);
        }
        self.sent = jump;
    }

    fn take(&mut self, events: &[Event]) {
        for e in &events[self.taken..] {
            let Event::Song { index, jumps, .. } = e else { continue };
            // From before the last jump.
            if *jumps < self.sent {
                continue;
            }
            self.expecting = None;
            if *index != self.current {
                self.current = *index;
                self.changes.push(*index);
            }
        }
        self.taken = events.len();
    }
}

/// The position in `song` at the end of what was heard, ms; None if another song.
fn heard_in(rig: &Rig, song: &Placed) -> Option<i64> {
    let tail = 2 * RATE as usize / 10;
    let probe = {
        let heard = rig.heard.lock();
        let end = heard.len() - heard.len() % 2;
        heard.get(end.checked_sub(tail)?..end)?.to_vec()
    };
    let at = song.find(&probe)?;
    Some(((at + tail) / 2) as i64 * 1000 / RATE as i64)
}

/// A stereo song, and where each of its frames a multiple of [`Placed::EVERY`] frames in is, to find a
/// stretch in it without comparing at every frame.
struct Placed<'a> {
    song: &'a [i16],
    at: HashMap<[i16; 2], Vec<usize>>,
}

impl<'a> Placed<'a> {
    const EVERY: usize = 64;

    fn new(song: &'a [i16]) -> Self {
        let mut at: HashMap<[i16; 2], Vec<usize>> = HashMap::new();
        for k in (0..song.len() / 2).step_by(Self::EVERY) {
            at.entry([song[2 * k], song[2 * k + 1]]).or_default().push(2 * k);
        }
        Placed { song, at }
    }

    /// The first sample where `probe`, whole frames and more than [`Placed::EVERY`] of them, is in the
    /// song: one of its first [`Placed::EVERY`] frames is an indexed one wherever it is.
    fn find(&self, probe: &[i16]) -> Option<usize> {
        (0..Self::EVERY)
            .flat_map(|o| self.at.get(&[probe[2 * o], probe[2 * o + 1]]).into_iter().flatten().filter_map(move |&j| j.checked_sub(2 * o)))
            .filter(|&k| self.song.get(k..k + probe.len()) == Some(probe))
            .min()
    }
}

#[test]
fn nexts_move_one_song_each() {
    let songs = many(6, 60.0, 400);
    for gap in [0u64, 30, 130, 200] {
        let rig = at_pace(&listed(&songs), sim::App::new(), 0);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
        let mut shown = Shown::default();
        shown.take(&rig.events.lock());
        for k in 1..=3 {
            // Next after the shown song, as media3's seekToNext.
            let to = shown.current + 1;
            shown.press(to, rig.engine.go_to(to, 0));
            rig.run(gap);
            if gap >= 200 && k == 2 {
                shown.take(&rig.events.lock());
            }
        }
        assert!(rig.wait_for(5, |r| r.engine.status().index == Some(3)), "gap {gap}: the engine ends on the third song after: {:?}", rig.events.lock());
        rig.run(500);
        shown.take(&rig.events.lock());
        assert_eq!(shown.changes, vec![1, 2, 3], "gap {gap}: one change per press, never back: {:?}", rig.events.lock());
        let said: Vec<usize> = rig.events.lock().iter().filter_map(|e| if let Event::Song { index, .. } = e { Some(*index) } else { None }).collect();
        assert!(said.windows(2).all(|w| w[0] < w[1]) && said.last() == Some(&3), "gap {gap}: the engine went forwards only: {said:?}");
        let ms = heard_in(&rig, &Placed::new(&songs[3].1)).unwrap_or_else(|| panic!("gap {gap}: the ear is on d"));
        assert!(ms < 3_000, "gap {gap}: d from its start, {ms} ms in");
        assert!(heard_in(&rig, &Placed::new(&songs[4].1)).is_none(), "gap {gap}: never on to e");
        rig.engine.stop();
    }

    // Engine next moves one song per press.
    let songs = many(6, 60.0, 410);
    let rig = at_pace(&listed(&songs), sim::App::new(), 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
    for _ in 0..3 {
        rig.engine.next();
        rig.run(40);
    }
    assert!(rig.wait_for(5, |r| r.engine.status().index == Some(3)), "{:?}", rig.events.lock());
    rig.run(1_000);
    assert_eq!(rig.engine.status().index, Some(3), "{:?}", rig.events.lock());
    let ms = heard_in(&rig, &Placed::new(&songs[3].1)).expect("the ear is on d");
    assert!(ms < 3_000, "d from its start, {ms} ms in");
    rig.engine.stop();
}

/// The planned mix start out of `a` into `b`, ms.
fn planned(live: &Live) -> Option<i64> {
    let log = live.0.lock().log.clone();
    let line = log.iter().find(|l| l.starts_with("transition a -> b"))?;
    line.split(" at ").nth(1)?.split(',').next()?.trim().parse().ok()
}

/// Next pressed just before the planned end: one change, to the next song's start, and nothing of the
/// planned ending after it.
fn next_before_the_end(prefs: TransitionPrefs, measured_songs: bool, name: &str) {
    let songs = many(3, 40.0, 420);
    for lead in [500i64, 300, 100] {
        let live = Live::new(prefs);
        if measured_songs {
            let mut app = live.0.lock();
            for (id, _) in &songs {
                app.analyses.insert(id.clone(), measured(id, 120.0, 40_000));
            }
        }
        let from = 22_000;
        let rig = at_pace(&listed(&songs), live.clone(), from);
        let end = if prefs.auto_mix || prefs.crossfade_s > 0 {
            assert!(rig.wait_for(10, |_| planned(&live).is_some()), "{name}: a mix is planned: {:?}", live.0.lock().log);
            planned(&live).expect("checked")
        } else {
            40_000
        };
        assert!(end > from + 1_000, "{name}: planned at {end}");
        let ear = |r: &Rig| from + (r.heard.lock().len() / 2) as i64 * 1000 / RATE as i64;
        assert!(rig.wait_for(30, |r| ear(r) >= end - lead), "{name}: reaches the press");
        let mut shown = Shown::default();
        shown.take(&rig.events.lock());
        assert_eq!(rig.engine.status().index, Some(0), "{name} lead {lead}: still on a");
        let jump = rig.engine.go_to(1, 0);
        shown.press(1, jump);
        // Past a's planned ending, into b.
        rig.run(lead as u64 + 3_000);
        shown.take(&rig.events.lock());
        let events = rig.events.lock().clone();
        let after: Vec<usize> = events.iter().filter_map(|e| if let Event::Song { index, jumps, .. } = e { (*jumps >= jump).then_some(*index) } else { None }).collect();
        assert!(after.is_empty() || after == [1], "{name} lead {lead}: at most b said after the press: {events:?}");
        assert_eq!(shown.changes, vec![1], "{name} lead {lead}: one change of song: {events:?}");
        assert!(!events.iter().any(|e| matches!(e, Event::Song { index: 2, .. })), "{name} lead {lead}: never on to c: {events:?}");
        assert_eq!(rig.engine.status().index, Some(1), "{name} lead {lead}");
        let ms = heard_in(&rig, &Placed::new(&songs[1].1)).unwrap_or_else(|| panic!("{name} lead {lead}: the ear is on b"));
        assert!((2_000..6_000).contains(&ms), "{name} lead {lead}: b from its start, {ms} ms in");
        rig.engine.stop();
    }
}

#[test]
fn next_before_end_changes_once() {
    next_before_the_end(prefs_off(), false, "gapless");

    // Next before crossfade changes once.
    next_before_the_end(crossfade(6), false, "crossfade");

    // Next before automix changes once.
    let prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() };
    next_before_the_end(prefs, true, "automix");
}

// ---- settings changed with the song's ending already made ----

/// Plays `songs` until `secs` of the first were heard (the ring holding ten seconds more).
fn playing_until(songs: &[(&str, &[i16])], app: impl App + Send + 'static, settings: Settings, secs: f64) -> Rig {
    let files = songs.iter().map(|(id, s)| (id.to_string(), wav(s), (s.len() / 2) as i64 * 1000 / RATE as i64)).collect();
    let rig = Rig::build(files, app, settings, Extra { pace: Some(5.0), ahead_us: Some(nori_player::burst::BUFFER_US), ..Extra::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(20, |r| r.heard.lock().len() >= (secs * RATE as f64) as usize * 2), "{:?}", rig.engine.status());
    rig
}

#[test]
fn crossfade_switched_late() {
    let (a, b) = (music(30.0, 50), music(20.0, 51));
    let live = Live::new(prefs_off());
    // At 20 s the ring holds a's end joined gaplessly to b.
    let rig = playing_until(&[("a", &a), ("b", &b)], live.clone(), Settings::default(), 20.0);
    live.0.lock().prefs = crossfade(6);
    rig.engine.set_settings(Settings { crossfade_s: 6, ..Settings::default() });
    rig.engine.replan();
    assert!(rig.wait_for(60, Rig::ended), "{:?} {:?} {:?}", rig.events.lock(), rig.engine.status(), live.0.lock().log);
    let log = live.0.lock().log.clone();
    let heard = rig.heard.lock().len();
    let overlap = (a.len() + b.len()).saturating_sub(heard) as f64 / 2.0 / RATE as f64;
    assert!((overlap - 6.0).abs() < 0.2, "six seconds of overlap, not {overlap:.2}: {log:?}");

    // Crossfade off after mix made joins gaplessly.
    let (a, b) = (music(30.0, 52), music(20.0, 53));
    let live = Live::new(crossfade(6));
    // At 20 s a's ending from 24 s is held or already mixed.
    let rig = playing_until(&[("a", &a), ("b", &b)], live.clone(), Settings { crossfade_s: 6, ..Settings::default() }, 20.0);
    live.0.lock().prefs = prefs_off();
    rig.engine.set_settings(Settings::default());
    rig.engine.replan();
    assert!(rig.wait_for(60, Rig::ended), "{:?} {:?} {:?}", rig.events.lock(), rig.engine.status(), live.0.lock().log);
    let log = live.0.lock().log.clone();
    let heard = rig.heard.lock().clone();
    // Made again from where the mix began: a whole, then b whole, every sample once.
    // The mix's first frames blend into a's own over the splice's blend.
    let mut whole: Vec<i16> = a.iter().chain(&b).copied().collect();
    let blend = 2 * (RATE as i64 * nori_player::pipeline::BLEND_US / 1_000_000) as usize;
    let at = 2 * 24 * RATE as usize;
    assert!(heard[at..at + blend].iter().zip(&whole[at..at + blend]).all(|(h, w)| (h - w).abs() <= 8), "{log:?}");
    whole[at..at + blend].copy_from_slice(&heard[at..at + blend]);
    if let Some(at) = reference::first_difference(&heard, &whole, 0) {
        panic!("{}: {log:?}", reference::describe(&heard, &whole, at, RATE));
    }
    assert!(log.iter().any(|l| l.contains("the ending of a is made again from 24000 ms: gapless now")), "{log:?}");
    assert_eq!(rig.waits(), 0);
}

// ---- a song queued while another plays ----

/// [`Live`] with a background measurer (steady 120 BPM, [`measured`]); the engine replans on
/// [`App::measured`].
#[derive(Clone)]
struct Measuring {
    live: Live,
    /// Asked for, not measured yet.
    asked: Arc<Mutex<Vec<String>>>,
}

impl Measuring {
    fn new(prefs: TransitionPrefs) -> Measuring {
        Measuring { live: Live::new(prefs), asked: Arc::default() }
    }

    fn log(&self) -> Vec<String> {
        self.live.0.lock().log.clone()
    }
}

impl Host for Measuring {
    fn plan_for(&mut self, outgoing_id_key: &ItemKey, seq: u64) -> Option<Plan> {
        let outgoing_id = outgoing_id_key.id.as_str();
        self.live.plan_for(&ItemKey::own(outgoing_id), seq)
    }

    fn wants_analysis(&mut self, _song_id: &ItemKey) -> Option<u64> {
        None
    }

    fn analysed(&mut self, song_id_key: &ItemKey, analyzer: Analyzer, channels: usize, frames: u64, rate: u32) {
        let song_id = song_id_key.id.as_str();
        self.live.analysed(&ItemKey::own(song_id), analyzer, channels, frames, rate);
    }

    fn log(&mut self, message: &str) {
        self.live.log(message);
    }

    fn now_ms(&self) -> i64 {
        self.live.now_ms()
    }
}

impl App for Measuring {
    fn clock(&mut self, now_ms: i64) {
        self.live.clock(now_ms);
    }

    fn auto_mix(&self) -> bool {
        self.live.auto_mix()
    }

    fn window<S: nori_player::pipeline::Songs>(&mut self, songs: &S, ids: &[ItemKey], seqs: &[u64], shuffling: bool) {
        self.live.window(songs, ids, seqs, shuffling);
    }

    fn measure_ahead<S: nori_player::pipeline::Songs>(&mut self, _songs: &mut S, ids: &[ItemKey]) {
        let mut app = self.live.0.lock();
        if ids.is_empty() {
            app.log.push("measurement window cleared".into());
        }
        let mut asked = self.asked.lock();
        for id in ids {
            if !app.analyses.contains_key(&id.id) && !asked.contains(&id.id) {
                asked.push(id.id.clone());
            }
        }
    }

    fn measured(&mut self) -> bool {
        let asked = std::mem::take(&mut *self.asked.lock());
        let mut app = self.live.0.lock();
        for id in &asked {
            let ms = app.window.iter().find(|s| s.id.id == **id).map_or(0, |s| s.duration_ms);
            app.analyses.insert(id.clone(), measured(id, 120.0, ms));
            app.log.push(format!("measured {id} ahead"));
        }
        !asked.is_empty()
    }

    fn transitions_off(&mut self, off: bool) {
        self.live.transitions_off(off);
    }

    fn gain(&mut self, list: &nori_player::playlist::Playlist, index: usize) -> f32 {
        self.live.gain(list, index)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Queued {
    /// Play next.
    PlayNext,
    /// Add to queue: after earlier manual additions, before the rest of the list.
    AddToQueue,
    /// At the very end, as a controller inserts.
    AtTheEnd,
}

/// Plays `a` (a minute, AutoMix on; `c` after it if `with_c`) and queues `b` at fraction `at` as `how`
/// says. Returns the rig, the app and the songs in the order heard.
fn queued_while_playing(at: f64, with_c: bool, how: Queued) -> (Rig, Measuring, Vec<String>) {
    queued_while_playing_with(TransitionPrefs { auto_mix: true, auto_mix_max_s: 8, ..prefs_off() }, at, with_c, how)
}

fn queued_while_playing_with(prefs: TransitionPrefs, at: f64, with_c: bool, how: Queued) -> (Rig, Measuring, Vec<String>) {
    let (a, b, c) = (music(60.0, 80), music(30.0, 81), music(30.0, 82));
    let app = Measuring::new(prefs);
    let files = [("a", &a), ("b", &b), ("c", &c)].iter().map(|(id, s)| (id.to_string(), wav(s), (s.len() / 2) as i64 * 1000 / RATE as i64)).collect();
    let rig = Rig::build(files, app.clone(), Settings { auto_mix: prefs.auto_mix, ..Settings::default() }, Extra { pace: Some(5.0), ahead_us: Some(nori_player::burst::BUFFER_US), ..Extra::default() });
    let first: Vec<ItemKey> = if with_c { vec![ItemKey::own("a"), ItemKey::own("c")] } else { vec![ItemKey::own("a")] };
    rig.queue.lock().set(first, Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(0, 0);
    let ms = (at * 60_000.0) as i64;
    assert!(rig.wait_for(30, |r| r.engine.status().position_ms >= ms), "{:?}", rig.engine.status());
    let flushes = rig.flushes.load(Ordering::Relaxed);
    {
        let mut q = rig.queue.lock();
        match how {
            Queued::PlayNext => drop(q.add(vec![ItemKey::own("b")], nori_player::playlist::Hand::Next)),
            Queued::AddToQueue => drop(q.add(vec![ItemKey::own("b")], nori_player::playlist::Hand::Last)),
            Queued::AtTheEnd => {
                let end = q.len();
                q.insert(end, vec![ItemKey::own("b")], nori_player::playlist::Hand::No);
            }
        }
    }
    rig.engine.queue_changed();
    assert!(rig.wait_for(120, Rig::ended), "{:?} {:?} {:?}", rig.events.lock(), rig.engine.status(), app.log());
    let order = rig.events.lock().iter().filter_map(|e| if let Event::Song { id, .. } = e { Some(id.id.clone()) } else { None }).collect();
    assert_eq!(rig.flushes.load(Ordering::Relaxed), flushes, "an ending made again replaces what is ahead of the ear, the output is not emptied");
    assert_eq!(rig.waits(), 0, "and never runs dry");
    (rig, app, order)
}

/// Asserts `from -> to` was beat-matched with `to` measured first.
fn mixed(app: &Measuring, from: &str, to: &str) {
    let log = app.log();
    let line = format!("transition {from} -> {to}: BeatMatched");
    let planned = log.iter().rposition(|l| l.contains(&format!("transition {from} -> ")));
    assert!(planned.is_some_and(|k| log[k].contains(&line)), "the last plan out of {from} is a mix into {to}: {log:?}");
    let measured_at = log.iter().position(|l| l == &format!("measured {to} ahead"));
    let first_mix = log.iter().position(|l| l.contains(&line));
    assert!(measured_at.is_some() && measured_at < first_mix, "{to} measured before the mix was planned: {log:?}");
}

fn made_again(app: &Measuring) -> bool {
    app.log().iter().any(|l| l.contains("the ending of a is made again"))
}

#[test]
fn automix_refreshes_measurements_without_a_queue_change() {
    let (a, b) = (music(40.0, 38), music(40.0, 39));
    let app = Measuring::new(prefs_off());
    let rig = playing(&[("a", &a), ("b", &b)], app.clone(), Settings::default());
    let toggle = |auto_mix| {
        app.live.0.lock().prefs = TransitionPrefs { auto_mix, auto_mix_max_s: 12, ..prefs_off() };
        rig.engine.set_settings(Settings { auto_mix, ..Settings::default() });
    };
    assert!(app.live.0.lock().analyses.is_empty());
    toggle(true);
    assert!(rig.wait_for(1, |_| app.live.0.lock().analyses.len() == 2), "{:?}", app.log());
    toggle(false);
    assert!(rig.wait_for(1, |_| app.log().iter().any(|l| l == "measurement window cleared")), "{:?}", app.log());

    // The same songs can need another pass when AutoMix returns.
    app.live.0.lock().analyses.clear();
    toggle(true);
    assert!(rig.wait_for(1, |_| app.live.0.lock().analyses.len() == 2), "{:?}", app.log());
    assert!(rig.wait_for(30, Rig::ended), "{:?}", app.log());
    mixed(&app, "a", "b");
    assert!(rig.heard.lock().len() < a.len() + b.len(), "the songs overlap");
}

#[test]
fn automix_measurements_follow_a_parked_queue() {
    let app = Measuring::new(prefs_off());
    let rig = Rig::with_app(&[("b", &[]), ("c", &[]), ("d", &[]), ("a", &[])], app.clone(), Settings::default());
    let take_measured = || {
        let mut ids = app.live.0.lock().analyses.drain().map(|(id, _)| id).collect::<Vec<_>>();
        ids.sort();
        ids
    };
    let clears = || app.log().iter().filter(|l| *l == "measurement window cleared").count();
    rig.engine.go_to(3, 0);
    app.live.0.lock().prefs.auto_mix = true;
    rig.engine.set_settings(Settings { auto_mix: true, ..Settings::default() });
    rig.time.clock.settle();
    assert_eq!(take_measured(), ["a"]);

    rig.engine.go_to(0, 0);
    rig.time.clock.settle();
    assert_eq!(take_measured(), ["b", "c", "d"]);
    rig.queue.lock().set_shuffle(true, 7);
    assert!(rig.queue.lock().reorder(vec![0, 3, 1, 2]));
    rig.engine.queue_changed();
    rig.time.clock.settle();
    assert_eq!(take_measured(), ["a", "b", "c"]);

    rig.queue.lock().set(vec![ItemKey::own("b")], Some(0), false, 0);
    rig.engine.queue_changed();
    rig.time.clock.settle();
    assert_eq!(take_measured(), ["b"]);
    assert_eq!(clears(), 0);

    rig.queue.lock().set(Vec::new(), None, false, 0);
    rig.engine.queue_changed();
    rig.time.clock.settle();
    assert_eq!(clears(), 1);
    app.live.0.lock().prefs.auto_mix = false;
    rig.engine.set_settings(Settings::default());
    rig.time.clock.settle();
    assert_eq!(clears(), 1);
    assert!(rig.server.requests.lock().is_empty());
}

#[test]
fn parked_shuffle_refreshes_the_selected_pair() {
    let a = music(30.0, 17);
    let app = Measuring::new(TransitionPrefs { auto_mix: true, ..prefs_off() });
    let rig = playing(&[("a", &a), ("b", &a), ("c", &a), ("d", &a), ("e", &a), ("f", &a)], app.clone(),
        Settings { auto_mix: true, ..Settings::default() });
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    rig.engine.go_to(2, 0);
    rig.time.clock.settle();
    assert!(app.live.0.lock().analyses.contains_key("d"));
    app.live.0.lock().analyses.clear();
    // The audible reader still has A followed by B. The paused selection is C.
    rig.queue.lock().set_shuffle(true, 7);
    assert!(rig.queue.lock().reorder(vec![0, 1, 2, 5, 4, 3]));
    rig.engine.queue_changed();
    rig.time.clock.settle();
    let live = app.live.0.lock();
    assert!(live.analyses.contains_key("f") && !live.analyses.contains_key("d"));
}

#[test]
fn songs_queued_near_end() {
    // At 30 % nothing of a's ending is made: replanned, nothing remade.
    for (how, with_c) in [(Queued::PlayNext, false), (Queued::PlayNext, true), (Queued::AddToQueue, false), (Queued::AddToQueue, true)] {
        let (_rig, app, order) = queued_while_playing(0.3, with_c, how);
        mixed(&app, "a", "b");
        assert_eq!(order, if with_c { vec!["a", "b", "c"] } else { vec!["a", "b"] }, "{:?}", app.log());
        if with_c {
            mixed(&app, "b", "c");
        }
        assert!(!made_again(&app), "{:?}", app.log());
    }

    // Song queued late remakes ending.
    // At 80 % a's ending is made as the end of music: remade into b.
    for how in [Queued::PlayNext, Queued::AddToQueue] {
        let (_rig, app, order) = queued_while_playing(0.8, false, how);
        mixed(&app, "a", "b");
        assert_eq!(order, vec!["a", "b"], "{:?}", app.log());
        assert!(made_again(&app), "the ending in the output was made for nothing after a: {:?}", app.log());
    }

    // Song queued ahead of next is mixed into.
    // Before a's mix into c is made: b takes c's place.
    for how in [Queued::PlayNext, Queued::AddToQueue] {
        let (_rig, app, order) = queued_while_playing(0.65, true, how);
        mixed(&app, "a", "b");
        mixed(&app, "b", "c");
        assert_eq!(order, vec!["a", "b", "c"], "{:?}", app.log());
    }

    // Song queued behind next keeps ending.
    // a's mix into c is made; b goes after c, nothing remade.
    let (_rig, app, order) = queued_while_playing(0.72, true, Queued::AtTheEnd);
    mixed(&app, "a", "c");
    mixed(&app, "c", "b");
    assert_eq!(order, vec!["a", "c", "b"], "{:?}", app.log());
    assert!(!made_again(&app), "{:?}", app.log());
    assert!(app.log().iter().any(|l| l.contains("holding the ending")), "{:?}", app.log());
}

/// An ending made again while a device holds seconds of it (a phone's AudioTrack holds 10 s): the music
/// goes on into the new ending and the device never runs dry.
#[test]
fn an_ending_made_again_on_a_deep_output_never_runs_dry() {
    for hold_ms in [2_000, 10_000] {
        let (a, b) = (music(60.0, 80), music(30.0, 81));
        let app = Measuring::new(TransitionPrefs { auto_mix: true, auto_mix_max_s: 8, ..prefs_off() });
        let files = [("a", &a), ("b", &b)].iter().map(|(id, s)| (id.to_string(), wav(s), (s.len() / 2) as i64 * 1000 / RATE as i64)).collect();
        let rig = Rig::build(files, app.clone(), Settings { auto_mix: true, ..Settings::default() }, Extra { pace: Some(5.0), hold_ms: Some(hold_ms), ..Extra::default() });
        rig.queue.lock().set(vec![ItemKey::own("a")], Some(0), false, 0);
        rig.engine.queue_changed();
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(30, |r| r.engine.status().position_ms >= 48_000), "{hold_ms}: {:?}", rig.engine.status());
        let _ = rig.queue.lock().add(vec![ItemKey::own("b")], nori_player::playlist::Hand::Next);
        rig.engine.queue_changed();
        assert!(rig.wait_for(120, Rig::ended), "{hold_ms}: {:?} {:?}", rig.events.lock(), app.log());
        assert!(made_again(&app), "{hold_ms}: the ending held was made for nothing after a: {:?}", app.log());
        let order: Vec<String> = rig.events.lock().iter().filter_map(|e| if let Event::Song { id, .. } = e { Some(id.id.clone()) } else { None }).collect();
        assert_eq!(order, ["a", "b"], "{hold_ms}");
        assert_eq!(rig.waits(), 0, "{hold_ms} ms held: never runs dry");
    }
}

#[test]
fn play_next_after_read_on_is_played() {
    // Gapless at 55 s the output holds a's end and c's start; play next remakes c's start as b's.
    let (rig, app, order) = queued_while_playing_with(prefs_off(), 55.0 / 60.0, true, Queued::PlayNext);
    assert_eq!(order, vec!["a", "b", "c"], "{:?}", app.log());
    assert!(app.log().iter().any(|l| l.contains("the ending of a is made again from 60000 ms: another song follows it now")), "{:?}", app.log());
    let heard = rig.heard.lock().len() as f64 / 2.0 / RATE as f64;
    assert!((heard - 120.0).abs() < 0.2, "every song whole, one after the other: {heard:.2} s");
}

/// Next pressed 10-15 times, 0-200 ms apart (sometimes inside a held mix ending), with the equalizer
/// and AutoMix on and songs cached whole, partly, or slow: the last song pressed to plays on.
#[test]
fn next_spam_keeps_playing() {
    const SECS: f64 = 40.0;
    let songs = many(16, SECS, 900);
    let ms = (SECS * 1000.0) as i64;
    let wavs: Vec<(String, Vec<u8>)> = songs.iter().map(|(id, s)| (id.clone(), wav(s))).collect();
    let rounds = [0u64, 1, 2, 3];
    common::par_each(&rounds, |&round| {
        let mut rng = Rng(0x9E37_79B9 + round * 7919);
        let mut roll = |max: u64| ((rng.signed() + 1.0) / 2.0 * max as f64) as u64;
        let dir = nori_testdir::TempDir::new("skips");
        let store = Store::open(dir.path(), 256 << 20).unwrap();
        let extra = Extra { store: Some(store.clone()), ..Extra::default() };
        for (k, (id, bytes)) in wavs.iter().enumerate() {
            match k % 3 {
                0 => {
                    let mut w = store.writer(&format!("{id}:0")).unwrap();
                    assert!(w.write(0, bytes));
                    assert!(w.finish(bytes.len() as u64));
                }
                // Partly cached.
                1 => {
                    let mut w = store.writer(&format!("{id}:0")).unwrap();
                    assert!(w.write(0, &bytes[..bytes.len() / 3]));
                    w.leave();
                }
                _ => extra.server.slow.lock().push((id.clone(), Duration::from_millis(200))),
            }
        }
        let mut app = sim::App::new();
        app.prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, keep_albums: false, ..prefs_off() };
        for (id, _) in &wavs {
            app.analyses.insert(id.clone(), measured(id, 120.0, ms));
        }
        let files = wavs.iter().map(|(id, b)| (id.clone(), b.clone(), ms)).collect();
        let rig = Rig::build(files, app, Settings { auto_mix: true, ..loud_eq() }, extra);
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 2), "round {round}: a plays");
        if round % 2 == 1 {
            // Start inside a held mix ending.
            rig.engine.seek(ms - 18_000);
            rig.run(300 + roll(1_500));
        }
        let presses = 10 + roll(5) as usize;
        for k in 1..=presses {
            // As the app skips: to the song after the shown one.
            rig.engine.go_to(k, 0);
            rig.run(5 + roll(195));
        }
        let heard = rig.heard.lock().len();
        let plays = |r: &Rig| r.heard.lock().len() > heard + RATE as usize * 2 * 3;
        assert!(rig.wait_for(1, plays), "round {round}, {presses} presses: music after them: {:?} {:?}", rig.engine.status(), rig.events.lock());
        assert!(rig.wait_for(1, |r| r.engine.status().index == Some(presses)), "round {round}: on the song the last press asked for: {:?}", rig.engine.status());
        let at = rig.engine.status().position_ms;
        assert!(rig.wait_for(1, |r| r.engine.status().position_ms >= at + 2_000), "round {round}: and the place moves on from {at} ms: {:?}", rig.engine.status());
        rig.engine.stop();
    });
}

#[test]
fn seek_near_end_plays_through_fade() {
    // A seek 15 s before the end with AutoMix unmeasured and slow songs: the next song must still play
    // (regression: its reader slept out its timeout). Rounds side by side vary which reader wakes last
    // (source.rs `abandoned_readers_leave_waiter_woken` pins the order).
    std::thread::scope(|s| {
        let rounds: Vec<_> = (0..4).map(|_| s.spawn(seek_near_the_end_through_the_fade)).collect();
        for r in rounds {
            if let Err(e) = r.join() {
                std::panic::resume_unwind(e);
            }
        }
    });
}

fn seek_near_the_end_through_the_fade() {
    let songs: Vec<Vec<i16>> = (0..3).map(|k| music(40.0, 90 + k)).collect();
    let files: Vec<(String, Vec<u8>, i64)> = ["a", "b", "c"].iter().zip(&songs).map(|(id, s)| (id.to_string(), wav(s), 40_000)).collect();
    let mut app = sim::App::new();
    app.prefs = TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, keep_albums: false, ..prefs_off() };
    let extra = Extra::default();
    for id in ["a", "b", "c"] {
        extra.server.slow.lock().push((id.into(), Duration::from_millis(300)));
    }
    let rig = Rig::build(files, app, Settings { auto_mix: true, ..Settings::default() }, extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 2), "a plays: {:?} {:?}", rig.engine.status(), rig.events.lock());
    rig.engine.go_to(0, 25_000);
    let heard_b = |r: &Rig| r.events.lock().iter().any(|e| matches!(e, Event::Song { id, .. } if id.id == "b"));
    // The fade reports mixing.
    assert!(rig.wait_for(10, |r| r.engine.status().mixing), "the fade is said to be mixing: {:?} {:?}", rig.engine.status(), rig.events.lock());
    assert!(rig.wait_for(10, heard_b), "b is heard out of the fade: {:?} {:?}", rig.engine.status(), rig.events.lock());
    assert!(rig.wait_for(10, |r| r.engine.status().index == Some(1) && r.engine.status().position_ms > 5_000), "b plays on: {:?}", rig.engine.status());
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Error { .. })), "nothing failed: {:?}", rig.events.lock());
}

#[test]
fn a_seek_before_or_into_a_mix_still_mixes() {
    // The mix starts at 26.25 s and b is read once a is 10 s from the end.
    for (seek, seed, inside_mix) in [(25_250, 62, false), (27_000, 60, true)] {
        let (a, b) = (music(40.0, seed), music(40.0, seed + 1));
        let live = Live::new(TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() });
        for id in ["a", "b"] {
            live.0.lock().analyses.insert(id.into(), measured(id, 120.0, 40_000));
        }
        let rig = playing(&[("a", &a), ("b", &b)], live.clone(), Settings { auto_mix: true, ..Settings::default() });
        let before = rig.heard.lock().len();
        rig.engine.seek(seek);
        assert!(rig.wait_for(30, Rig::ended), "{seek}: {:?} {:?}", rig.engine.status(), live.0.lock().log);
        let log = live.0.lock().log.clone();
        assert!(log.iter().any(|l| l.contains("mixing: the next track arrived")), "{seek}: {log:?}");
        if inside_mix {
            assert!(log.iter().any(|l| l.contains("late hold")), "{seek}: {log:?}");
        } else {
            assert!(!log.iter().any(|l| l.contains("no runway")), "{seek}: {log:?}");
            heard_from(&rig, before, &a, seek, RATE as usize / 2).unwrap();
        }
    }
}

#[test]
fn same_plan_again_changes_nothing() {
    let (a, b) = (music(30.0, 56), music(20.0, 57));
    let live = Live::new(crossfade(6));
    let rig = playing_until(&[("a", &a), ("b", &b)], live.clone(), Settings { crossfade_s: 6, ..Settings::default() }, 20.0);
    let flushes = rig.flushes.load(Ordering::Relaxed);
    // A new analysis yields the same plan: nothing remade.
    rig.engine.replan();
    rig.engine.replan();
    assert!(rig.wait_for(60, Rig::ended), "{:?} {:?} {:?}", rig.events.lock(), rig.engine.status(), live.0.lock().log);
    assert_eq!(rig.flushes.load(Ordering::Relaxed), flushes, "{:?}", live.0.lock().log);
    assert_eq!(rig.heard.lock().len(), a.len() + b.len() - RATE as usize * 2 * 6, "six seconds of overlap");
}

#[test]
fn crossfade_on_paused_mixes_later() {
    let (a, b) = (music(30.0, 58), music(20.0, 59));
    let live = Live::new(prefs_off());
    let rig = playing_until(&[("a", &a), ("b", &b)], live.clone(), Settings::default(), 16.0);
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused));
    live.0.lock().prefs = crossfade(6);
    rig.engine.set_settings(Settings { crossfade_s: 6, ..Settings::default() });
    rig.engine.replan();
    rig.run(500);
    rig.engine.play();
    assert!(rig.wait_for(60, Rig::ended), "{:?} {:?} {:?}", rig.events.lock(), rig.engine.status(), live.0.lock().log);
    let heard = rig.heard.lock().len();
    let overlap = (a.len() + b.len()).saturating_sub(heard) as f64 / 2.0 / RATE as f64;
    assert!((overlap - 6.0).abs() < 0.2, "six seconds of overlap, not {overlap:.2}: {:?}", live.0.lock().log);
}

/// A watcher: whether it wants reports, and those received.
#[derive(Default)]
struct Watching {
    on: AtomicBool,
    seen: Mutex<Vec<nori_engine::watch::Seen>>,
}

impl nori_engine::watch::Watch for Watching {
    fn wanted(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    fn seen(&self, seen: &nori_engine::watch::Seen) {
        self.seen.lock().push(seen.clone());
    }
}

#[test]
fn watch_reports_only_when_wanted() {
    let a = music(90.0, 71);
    let files = vec![("a".to_string(), wav(&a), 90_000)];
    let watching = Arc::new(Watching::default());
    let mut app = sim::App::new();
    app.prefs = prefs_off();
    let rig = Rig::build(files, app, Settings::default(), Extra { watch: Some(watching.clone()), ..Extra::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 2));
    watching.on.store(true, Ordering::Relaxed);
    // A minute of music is several bursts.
    assert!(rig.wait_for(30, |r| r.heard.lock().len() > RATE as usize * 2 * 60));
    watching.on.store(false, Ordering::Relaxed);
    let mine = || watching.seen.lock().clone();
    let played: Vec<_> = mine().into_iter().filter(|s| s.playing && s.index == Some(0) && !s.offloaded).collect();
    assert!(played.windows(2).all(|w| w[1].now_ms >= w[0].now_ms), "in the engine's own time: {played:?}");
    let moved = played.len() >= 2 && played.last().unwrap().position_ms > played[0].position_ms && played.iter().any(|s| s.in_output_ms > 0);
    assert!(moved, "the ear moved on between wakes, with music waiting in the output: {played:?}");
    let state = &played.last().unwrap().state;
    assert!(state.starts_with("Playing; playing on 0 (a) at ") && state.contains("reading 0 (a)") && state.contains("transition engine passing") && state.contains("loaders: a: "), "and says where it stands: {state}");
    let told = mine().len();
    rig.run(3_000);
    assert_eq!(mine().len(), told, "not wanted, nothing is made or told");
}

/// With the equalizer on, the chain stays in the path whatever else changes (AutoMix, hi-res, bands).
#[test]
fn eq_chain_stays_through_changes() {
    let a = music(60.0, 71);
    let files = vec![("a".to_string(), wav(&a), 60_000)];
    let rig = Rig::build(files, sim::App::new(), loud_eq(), Extra { float: true, ..Extra::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard_f.lock().len() > RATE as usize * 2 * 2));
    assert!(rig.engine.status().chain() && rig.engine.status().on_cpu(), "{:?}", rig.engine.status());
    let steps = [
        Settings { auto_mix: true, ..loud_eq() },
        Settings { auto_mix: true, crossfade_s: 6, ..loud_eq() },
        Settings { auto_mix: true, hi_res: true, ..loud_eq() },
        Settings { auto_mix: true, ..loud_eq() },
        Settings { auto_mix: true, offload: true, ..loud_eq() },
        Settings { auto_mix: false, ..loud_eq() },
    ];
    for (k, s) in steps.into_iter().enumerate() {
        rig.engine.set_settings(s);
        rig.run(1_000);
        let st = rig.engine.status();
        assert!(st.state == State::Playing && st.index == Some(0) && st.on_cpu(), "{k}: {st:?}");
        // Hi-res keeps it too, in float.
        assert!(st.chain(), "{k}: a second after the change the chain is in the path: {st:?}");
    }
    rig.engine.stop();
}

/// The status already says each event, and a seek says its place. Resumed, its place runs on from the
/// moment it plays again, not from the pause.
#[test]
fn status_current_on_events() {
    let (a, b) = (music(4.0, 90), music(4.0, 91));
    let server = Arc::new(Server::default());
    for (id, s) in [("a", &a), ("b", &b)] {
        server.files.lock().push((id.into(), Arc::new(wav(s))));
    }
    let mut list = Playlist::default();
    list.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
    let queue = TestQueue { list: Arc::new(Mutex::new(list)), skip: Vec::new() };
    let library = Songs { server, #[cfg(feature = "core")] resolver: None, lengths: vec![("a".into(), 4_000), ("b".into(), 4_000)], store: None, pieces: None, hint: "wav" };
    let card = common::card::Card::new();
    let clock = Virtual::default();
    let cell: Arc<std::sync::OnceLock<Arc<Engine>>> = Arc::default();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (engine_of, said) = (cell.clone(), seen.clone());
    let engine = Arc::new(Engine::start_on(library, sim::App::new(), queue, Box::new(card.clone()), None, Config::default(), clock.clone(), move |e| {
        if let Some(engine) = engine_of.get() {
            let (state, index, at) = engine.status_with(|s| (s.state, s.index, s.at));
            said.lock().push((e, state, index, at));
        }
    }));
    let _ = cell.set(engine.clone());
    let time = Stepper::new(clock, card.pull.clone());
    engine.play_at(0, 0);
    assert!(time.until(Duration::from_secs(10), || engine.status().index == Some(0) && card.secs() > 1.0));
    engine.pause();
    assert!(time.until(Duration::from_secs(5), || engine.status().state == State::Paused));
    let resumed = nori_time::Moment::now();
    engine.play();
    assert!(time.until(Duration::from_secs(5), || engine.status().state == State::Playing));
    engine.seek(2_000);
    assert!(time.until(Duration::from_secs(20), || engine.status().state == State::Ended), "{:?}", seen.lock());
    engine.stop();
    let seen = seen.lock();
    let (_, _, _, at) = seen.iter().rev().find(|(e, ..)| *e == Event::State(State::Playing)).expect("resumed");
    assert!(*at >= resumed, "the place reads from when it plays again");
    for (e, state, index, _) in seen.iter() {
        match e {
            Event::State(s) => assert_eq!(s, state, "{seen:?}"),
            Event::Song { index: i, .. } => assert_eq!(Some(*i), *index, "{seen:?}"),
            _ => {}
        }
    }
    assert!(seen.iter().any(|(e, ..)| matches!(e, Event::Position { index: 0, ms: 2_000, .. })), "the seek said its place: {seen:?}");
    assert!(seen.iter().any(|(e, ..)| matches!(e, Event::Song { index: 1, .. })), "{seen:?}");
}

// ---- the same song twice in a row (issue #19) ----

/// `a` queued twice with AutoMix on, played from `from_ms` in real-time pace.
fn twice(secs: f64, from_ms: i64) -> (Rig, Live) {
    let a = music(secs, 77);
    let ms = (secs * 1000.0) as i64;
    let live = Live::new(TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() });
    live.0.lock().analyses.insert("a".into(), measured("a", 120.0, ms));
    let rig = at_pace(&[("a", &a), ("a", &a)], live.clone(), from_ms);
    (rig, live)
}

/// The planned mix start out of `a` into its second copy, ms.
fn planned_into_itself(live: &Live) -> Option<i64> {
    let log = live.0.lock().log.clone();
    let line = log.iter().find(|l| l.starts_with("transition a -> a"))?;
    line.split(" at ").nth(1)?.split(',').next()?.trim().parse().ok()
}

fn song_events(rig: &Rig) -> Vec<usize> {
    rig.events.lock().iter().filter_map(|e| if let Event::Song { index, .. } = e { Some(*index) } else { None }).collect()
}

/// The song and position read afresh.
fn place(rig: &Rig) -> (Option<usize>, i64) {
    rig.engine.look();
    rig.run(1);
    rig.engine.status_with(|s| (s.index, s.position_ms))
}

#[test]
fn same_song_twice() {
    let (rig, live) = twice(60.0, 30_000);
    assert!(rig.wait_for(10, |_| planned_into_itself(&live).is_some()), "a mix is planned: {:?}", live.0.lock().log);
    let at = planned_into_itself(&live).expect("checked");
    let ear = |r: &Rig| 30_000 + (r.heard.lock().len() / 2) as i64 * 1000 / RATE as i64;
    assert!(rig.wait_for(60, |r| ear(r) >= at - 1_000), "reaches the mix");
    assert_eq!(song_events(&rig), [0], "still on the first copy a second before the mix");
    assert!(rig.wait_for(60, |r| r.engine.status().index == Some(1)), "on to the second copy: {:?}", rig.events.lock());
    let switched = ear(&rig);
    assert!(switched >= at, "the second copy is said once the mix is heard ({switched} ms), not before the plan ({at} ms)");
    let (i1, p1) = place(&rig);
    rig.run(5_000);
    let (i2, p2) = place(&rig);
    assert_eq!((i1, i2), (Some(1), Some(1)), "{:?}", rig.events.lock());
    assert!(p1 < 20_000 && (4_500..5_500).contains(&(p2 - p1)), "the second copy plays on from its start: {p1} -> {p2}");
    assert_eq!(song_events(&rig), [0, 1], "one change of song");
    rig.engine.stop();

    // Same song twice seek stays in first copy.
    let (rig, live) = twice(90.0, 20_000);
    assert!(rig.wait_for(10, |_| planned_into_itself(&live).is_some()), "a mix is planned: {:?}", live.0.lock().log);
    // A seek bar at -0:50.
    rig.engine.seek(40_000);
    rig.run(3_000);
    let (index, ms) = place(&rig);
    assert_eq!(index, Some(0), "still the first copy: {:?}", rig.events.lock());
    assert!((42_500..43_500).contains(&ms), "plays on from the seek: {ms}");
    assert_eq!(song_events(&rig), [0], "no change of song");
    assert!(rig.wait_for(60, |r| r.engine.status().index == Some(1)), "on to the second copy: {:?}", rig.events.lock());
    let (_, p1) = place(&rig);
    rig.run(3_000);
    let (_, p2) = place(&rig);
    assert!(p1 < 20_000 && p2 >= p1 + 2_500, "the second copy plays on: {p1} -> {p2}");
    rig.engine.stop();
}

#[test]
fn repeat_one_with_automix_plays_on() {
    let a = music(60.0, 78);
    let live = Live::new(TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() });
    live.0.lock().analyses.insert("a".into(), measured("a", 120.0, 60_000));
    let rig = at_pace(&[("a", &a)], live.clone(), 30_000);
    rig.engine.set_repeat(nori_player::playlist::REPEAT_ONE);
    assert!(rig.wait_for(60, |r| r.events.lock().iter().any(|e| matches!(e, Event::Looped { .. }))), "loops: {:?}", rig.events.lock());
    // Past the mix, playing on from near the start.
    rig.run(15_000);
    let (i1, p1) = place(&rig);
    rig.run(3_000);
    let (i2, p2) = place(&rig);
    assert_eq!((i1, i2), (Some(0), Some(0)));
    assert!(p1 < 30_000 && p2 >= p1 + 2_500, "plays on from the start: {p1} -> {p2}");
    let events = rig.events.lock().clone();
    assert_eq!(events.iter().filter(|e| matches!(e, Event::Looped { .. })).count(), 1, "one loop: {events:?}");
    assert!(!rig.ended());
    rig.engine.stop();
}

#[test]
fn same_song_before_keeps_entry() {
    let (a, b) = (music(4.0, 79), music(4.0, 80));
    let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings::default());
    rig.queue.lock().set(vec![ItemKey::own("a"), ItemKey::own("b"), ItemKey::own("a")], Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(2, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2), "the second a plays");
    // Another a, before everything: the one playing is now the fourth entry, the last.
    rig.queue.lock().insert(0, vec![ItemKey::own("a")], nori_player::playlist::Hand::No);
    rig.engine.queue_changed();
    assert!(rig.wait_for(20, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(rig.engine.status().index, Some(3));
    // Its event, said before the edit, names the entry now last.
    let seq = rig.events.lock().iter().find_map(|e| match e { Event::Song { index: 2, seq, .. } => *seq, _ => None });
    assert_eq!(seq.and_then(|s| rig.queue.lock().index_of(s)), Some(3));
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Song { id, .. } if id.id == "b")), "nothing after the last entry: {:?}", rig.events.lock());
}

#[test]
fn new_list_around_song_plays_on() {
    let (a, b, c) = (music(4.0, 81), music(4.0, 82), music(4.0, 83));
    let rig = Rig::new(&[("a", &a), ("b", &b), ("c", &c)], prefs_off(), Settings::default());
    rig.queue.lock().set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2), "a plays");
    // Its album's list, tapped on a: a goes on as the second of [c, a, b].
    rig.queue.lock().set(vec![ItemKey::own("c"), ItemKey::own("a"), ItemKey::own("b")], Some(1), false, 0);
    rig.engine.queue_changed();
    assert!(rig.wait_for(20, Rig::ended), "{:?}", rig.events.lock());
    let songs: Vec<(usize, String)> = rig.events.lock().iter().filter_map(|e| match e { Event::Song { index, id, .. } => Some((*index, id.id.clone())), _ => None }).collect();
    assert_eq!(songs, [(0, "a".to_string()), (2, "b".to_string())]);
}

// ---- seeks at the edges ----

/// The heard samples from `from` on are `song` from `ms` on, sample exact for `frames` frames.
fn heard_from(rig: &Rig, from: usize, song: &[i16], ms: i64, frames: usize) -> Result<(), String> {
    let heard = rig.heard.lock();
    let at = (ms * RATE as i64 / 1000) as usize * 2;
    let got = heard.get(from..from + frames * 2).ok_or_else(|| format!("{} samples heard after the seek", heard.len() - from))?;
    let want = &song[at..at + frames * 2];
    match reference::first_difference(got, want, 0) {
        None => Ok(()),
        Some(k) => Err(reference::describe(got, want, k, RATE)),
    }
}

#[test]
fn seek_after_the_end_plays_there() {
    let (a, b) = (music(4.0, 70), music(6.0, 71));
    let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(20, Rig::ended), "{:?}", rig.events.lock());
    let heard = rig.heard.lock().len();
    rig.engine.seek(2_000);
    assert!(rig.wait_for(10, |r| r.engine.status().state == State::Playing), "a seek after the end plays: {:?} {:?}", rig.engine.status(), rig.events.lock());
    assert!(rig.wait_for(10, |r| r.heard.lock().len() >= heard + 3 * RATE as usize * 2), "and is heard: {:?}", rig.engine.status());
    heard_from(&rig, heard, &b, 2_000, 3 * RATE as usize).unwrap();
    assert!(rig.wait_for(10, |r| r.events.lock().iter().filter(|e| **e == Event::State(State::Ended)).count() == 2), "and ends again: {:?}", rig.events.lock());
    assert_eq!(rig.engine.status().index, Some(1));
}

#[test]
fn seek_in_mix_plays_shown_song() {
    let (a, b) = (music(20.0, 72), music(20.0, 73));
    let rig = Rig::new(&[("a", &a), ("b", &b)], crossfade(6), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(20, |r| r.engine.status().mixing), "{:?}", rig.events.lock());
    rig.run(1_000);
    let (shown, _) = place(&rig);
    let song = if shown == Some(0) { &a } else { &b };
    let heard = rig.heard.lock().len();
    rig.engine.seek(3_000);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() >= heard + 2 * RATE as usize * 2), "{:?}", rig.engine.status());
    heard_from(&rig, heard, song, 3_000, 2 * RATE as usize).unwrap();
    let (index, ms) = place(&rig);
    assert_eq!(index, shown, "the seek bar stays on the song it showed: {:?}", rig.events.lock());
    let at = heard_in(&rig, &Placed::new(song)).expect("the shown song plays on");
    assert!((ms - at).abs() < 150, "the seek bar at {ms}, the ear at {at}");
    assert!(!rig.engine.status().mixing, "the mix is gone");

    // Seek paused in a mix plays the shown song.
    let (a, b) = (music(20.0, 72), music(20.0, 73));
    let rig = Rig::new(&[("a", &a), ("b", &b)], crossfade(6), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(20, |r| r.engine.status().mixing), "{:?}", rig.events.lock());
    rig.run(1_000);
    let (shown, _) = place(&rig);
    rig.engine.pause();
    rig.engine.seek(3_000);
    assert!(rig.wait_for(5, |r| r.engine.status().position_ms == 3_000), "{:?}", rig.engine.status());
    assert_eq!(rig.engine.status().index, shown, "the seek bar stays on the song it showed");
    let heard = rig.heard.lock().len();
    rig.engine.play();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() >= heard + 2 * RATE as usize * 2), "{:?}", rig.engine.status());
    heard_from(&rig, heard, if shown == Some(0) { &a } else { &b }, 3_000, 2 * RATE as usize).unwrap();
}

#[test]
fn seek_after_queue_edit() {
    let (a, b, c) = (music(20.0, 74), music(20.0, 75), music(20.0, 76));
    let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings { fade_ms: 400, ..Settings::default() });
    rig.engine.play_at(1, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2), "b plays");
    rig.engine.seek(8_000);
    assert!(rig.wait_for(5, |r| r.engine.status().switching), "the dip is on");
    // A song put before b while the seek waits in its dip.
    rig.server.files.lock().push(("c".into(), Arc::new(wav(&c))));
    rig.queue.lock().insert(0, vec![ItemKey::own("c")], nori_player::playlist::Hand::No);
    rig.engine.queue_changed();
    assert!(rig.wait_for(5, |r| !r.engine.status().switching), "the seek lands");
    let heard = rig.heard.lock().len();
    rig.run(2_000);
    assert!(rig.heard.lock().len() > heard + RATE as usize * 2);
    let at = heard_in(&rig, &Placed::new(&b)).expect("b plays on");
    assert!((9_800..10_500).contains(&at), "b from the seek on: {at}");
    let (index, ms) = place(&rig);
    assert_eq!(index, Some(2), "b is at 2 now: {:?}", rig.events.lock());
    assert!((ms - at).abs() < 150, "the seek bar at {ms}, the ear at {at}");

    // Seek after its song went plays what took its place.
    let (a, b) = (music(20.0, 77), music(20.0, 78));
    let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings { fade_ms: 400, ..Settings::default() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2), "a plays");
    rig.engine.seek(8_000);
    assert!(rig.wait_for(5, |r| r.engine.status().switching), "the dip is on");
    rig.queue.lock().remove(0, 1);
    rig.engine.queue_changed();
    assert!(rig.wait_for(5, |r| !r.engine.status().switching), "the dip ends");
    rig.run(2_000);
    let (index, ms) = place(&rig);
    // What is heard and what is shown agree on one song and place.
    match (index, heard_in(&rig, &Placed::new(&a)), heard_in(&rig, &Placed::new(&b))) {
        (Some(0), None, Some(at)) => assert!((ms - at).abs() < 150, "b at {at}, shown {ms}"),
        (Some(0), Some(at), None) => panic!("a, gone from the queue, plays on at {at} while b is shown at {ms}"),
        other => panic!("heard and shown disagree: {other:?} {:?}", rig.events.lock()),
    }
}

include!("perf_bench.rs");
include!("perf_stage.rs");

/// Songs never heard before, the equalizer on: the ending is held for a blind fade, and the songs'
/// analyses come in while it is held (the playing song's from its own tap, the next measured as it is
/// fetched), with the hold just begun, the next song queued as the mix and the mix under way. The
/// ending is planned again; however it goes, both songs are heard together, never one jumping to the
/// other.
#[test]
fn analyses_mid_hold_still_mix() {
    let (a, b) = (music(40.0, 70), music(40.0, 71));
    for at_s in [16.0, 20.0, 26.0, 29.0] {
        let live = Live::new(TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..prefs_off() });
        let rig = playing_until(&[("a", &a), ("b", &b)], live.clone(), Settings { auto_mix: true, ..loud_eq() }, at_s);
        {
            let mut app = live.0.lock();
            app.analyses.insert("a".into(), measured("a", 120.0, 40_000));
            app.analyses.insert("b".into(), measured("b", 120.0, 40_000));
        }
        rig.engine.replan();
        assert!(rig.wait_for(60, Rig::ended), "{at_s} s: {:?}", live.0.lock().log);
        let log = live.0.lock().log.clone();
        assert!(log.iter().any(|l| l.contains("mixing: the next track arrived")), "{at_s} s: {log:?}");
        assert!(!log.iter().any(|l| l.contains("letting the ending play") || l.contains("abandon")), "{at_s} s: {log:?}");
        let heard = rig.heard.lock().len();
        assert!(heard < a.len() + b.len() - RATE as usize * 2 * 4, "{at_s} s: the songs overlap, {} s heard: {log:?}", heard / 2 / RATE as usize);
    }
}

#[test]
fn shuffle_near_mix_keeps_audio() {
    let songs = [("a", 200.0), ("b", 900.0), ("c", 1400.0)];
    let base_files: Vec<(String, Vec<u8>, i64)> = songs.iter().map(|(id, hz)| (id.to_string(), wav(&common::sine(RATE, *hz, 40.0, 6_000.0)), 40_000)).collect();
    // Seed 1 keeps b next, 129 moves c ahead of it.
    let cases: Vec<_> = [-100, 10, 50, 90, 110, 1_500]
        .into_iter()
        .flat_map(|when| [0, 2_000, 10_000].into_iter().flat_map(move |hold| [1, 129].into_iter().flat_map(move |seed| [0, 150].map(move |delay| (when, hold, seed, delay)))))
        .collect();
    common::par_each(&cases, |&(when_ms, hold_ms, seed, delay_ms)| {
        let what = format!("shuffle {when_ms} ms from the mix, holding {hold_ms} ms, seed {seed}, notification delayed {delay_ms} ms");
        let live = Live::new(TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, keep_albums: false, ..prefs_off() });
        for (id, _) in songs {
            live.0.lock().analyses.insert(id.into(), gridless(id, 40_000, if id == "a" { 30_000 } else { 0 }, 0));
        }
        let rig = Rig::build(base_files.clone(), live.clone(), Settings { auto_mix: true, ..Settings::default() }, Extra { pace: Some(5.0), hold_ms: Some(hold_ms), ..Extra::default() });
        rig.engine.play_at(0, 15_000);
        assert!(rig.wait_for(30, |_| live.0.lock().log.iter().any(|l| l.contains("transition a -> b"))), "{what}");
        let plan = live.0.lock().log.iter().find(|l| l.contains("transition a -> b")).cloned().expect("planned");
        let num = |after: &str| plan.split(after).nth(1).and_then(|s| s.split([' ', ',']).next()).and_then(|n| n.parse::<i64>().ok()).expect("a number");
        let (dur, start) = (num("MixRampFade "), num(" ms at "));
        let heard_ms = |ms: i64| (ms * RATE as i64 / 1000) as usize * 2;
        assert!(rig.wait_for(60, |r| r.heard.lock().len() >= heard_ms(start - 15_000 + when_ms)), "{what}");
        rig.queue.lock().set_shuffle(true, seed);
        rig.run(delay_ms);
        rig.engine.queue_changed();
        assert!(rig.wait_for(60, |r| r.heard.lock().len() >= heard_ms(start - 15_000 + dur + 2_000)), "{what}");
        let heard = rig.heard.lock().clone();
        let tail = &heard[heard.len() - heard_ms(1_000)..];
        let power = |hz| levels(tail, hz).iter().sum::<f64>();
        let incoming = if power(900.0) > power(1400.0) { 900.0 } else { 1400.0 };
        fades_through(&heard, heard_ms(start - 15_000 - 1_000), 200.0, incoming, dur, &what);
    });
}

// ---- a MixRamp fade out of a song with no beat grid, left before its end ----

/// An analysis with no beat at all, so nothing but a MixRamp fade fits (no move can be timed on it): leaving at
/// `exit_ms` (0: at the end), a quiet head of `head_ms`.
fn gridless(id: &str, ms: i64, exit_ms: i64, head_ms: i64) -> TrackAnalysis {
    TrackAnalysis { bpm: 0.0, outro_bpm: 0.0, intro_bpm: 0.0, bpm_confidence: 0.0, stability: 0.0, exit_ms, mixramp_start_ms: head_ms, mixramp_end_ms: ms - 1_000, ..measured(id, 108.0, ms) }
}

/// The level of `hz` in each 20 ms of the left channel of `heard`.
fn levels(heard: &[i16], hz: f64) -> Vec<f64> {
    let w = RATE as usize / 50;
    let tau = std::f64::consts::TAU;
    let mut sum = 0.0;
    let basis: Vec<(f64, f64)> = (0..w)
        .map(|i| {
            let h = 0.5 - 0.5 * (tau * i as f64 / w as f64).cos();
            let t = tau * hz * i as f64 / RATE as f64;
            sum += h;
            let s = h / 32768.0;
            (s * t.cos(), s * t.sin())
        })
        .collect();
    let scale = 2.0 / sum;
    heard
        .chunks_exact(2 * w)
        .map(|c| {
            let (mut re, mut im) = (0.0, 0.0);
            for (v, &(hc, hs)) in c.iter().step_by(2).zip(&basis) {
                let x = *v as f64;
                re += x * hc;
                im += x * hs;
            }
            (re * re + im * im).sqrt() * scale
        })
        .collect()
}

/// What the card heard from sample `from` on, the outgoing song a tone at `out_hz` mixing into the
/// incoming one at `in_hz` over `dur_ms`: the outgoing steady, then falling smoothly to silence, never
/// cut; the incoming rising and staying; the two heard together for most of the mix; no click.
fn fades_through(heard: &[i16], from: usize, out_hz: f64, in_hz: f64, dur_ms: i64, what: &str) {
    let heard = &heard[from & !1..];
    let (a, b) = (levels(heard, out_hz), levels(heard, in_hz));
    let full = a[..25].iter().copied().fold(0.0, f64::max);
    assert!(full > 0.05, "{what}: the outgoing song heard after the seek: {:?}", &a[..25]);
    let first_b = b.iter().position(|&v| v > 0.02 * full).unwrap_or_else(|| panic!("{what}: the incoming song is heard"));
    let last_a = a.iter().rposition(|&v| v > 0.02 * full).expect("the outgoing song is heard");
    for (w, pair) in a[..=last_a + 1].windows(2).enumerate() {
        let near = &a[w.saturating_sub(10)..(w + 10).min(a.len())];
        assert!(pair[1] >= pair[0] - 0.06 * full, "{what}: the outgoing song cut {:.2} s after the seek ({:.3} -> {:.3} of {full:.3}), the mix from {:.2} s: {near:?}", (w + 1) as f64 / 50.0, pair[0], pair[1], first_b as f64 / 50.0);
    }
    let overlap_ms = (last_a as i64 - first_b as i64) * 20;
    assert!(overlap_ms >= dur_ms * 8 / 10, "{what}: heard together {overlap_ms} ms of a {dur_ms} ms mix (from {:.2} s)", first_b as f64 / 50.0);
    let after = &b[last_a + 5..b.len() - 5];
    let top = after.iter().copied().fold(0.0, f64::max);
    assert!(top > 0.02 * full && after.iter().all(|&v| v > 0.9 * top), "{what}: the incoming song audible and steady after the mix");
    assert_eq!(reference::clicks(heard, RATE, 4.0), Vec::<usize>::new(), "{what}: no clicks");
}

/// What comes while an ending is ahead, held or mixed ([`mixes_keep_their_length`]).
#[derive(Debug, Clone, Copy)]
enum Meddle {
    /// A seek to so many ms from the mix's start.
    Seek(i64),
    /// The ending planned again, to the same plan.
    Replan,
    /// AutoMix switched off and, so many ms later, on again.
    AutoMixOffOn(i64),
}

/// A seek, a replan or AutoMix switched off and on again, before the mix, while its ending is held or in
/// the mix, on a device holding nothing or seconds, never makes the engine think the outgoing song ended
/// early: the mix is never made to fit, and runs its whole length from where it was heard.
#[test]
fn mixes_keep_their_length() {
    let base_files = vec![("a".to_string(), wav(&common::sine(RATE, 200.0, 40.0, 6_000.0)), 40_000), ("b".to_string(), wav(&common::sine(RATE, 900.0, 40.0, 6_000.0)), 40_000)];
    let automix = |on: bool| TransitionPrefs { auto_mix: on, auto_mix_max_s: 12, keep_albums: false, ..prefs_off() };
    use Meddle::*;
    // (ms heard from the mix's start when it comes (before it: negative), what comes, what the device holds)
    let cases = [
        (-6_000, Replan, 0),
        (-1_000, Replan, 2_000),
        (1_500, Replan, 0),
        (1_500, Replan, 2_000),
        (-6_000, AutoMixOffOn(300), 0),
        (-6_000, AutoMixOffOn(300), 2_000),
        (-1_000, AutoMixOffOn(300), 0),
        (-1_000, AutoMixOffOn(300), 2_000),
        (-3_000, AutoMixOffOn(1_500), 2_000),
        (1_500, AutoMixOffOn(300), 0),
        (1_500, AutoMixOffOn(300), 2_000),
        (-6_000, Seek(-3_000), 0),
        (-1_000, Seek(-4_000), 2_000),
        (-3_000, Seek(1_000), 0),
        (1_500, Seek(-2_000), 0),
        (1_500, Seek(2_500), 2_000),
    ];
    common::par_each(&cases, |&(when_ms, meddle, hold_ms)| {
        let what = format!("{meddle:?} {when_ms} ms from the mix, the device holding {hold_ms} ms");
        let live = Live::new(automix(true));
        {
            let mut app = live.0.lock();
            app.analyses.insert("a".into(), gridless("a", 40_000, 30_000, 0));
            app.analyses.insert("b".into(), gridless("b", 40_000, 0, 0));
        }
        let rig = Rig::build(base_files.clone(), live.clone(), Settings { auto_mix: true, ..Settings::default() }, Extra { pace: Some(5.0), hold_ms: Some(hold_ms), ..Extra::default() });
        rig.engine.play_at(0, 15_000);
        assert!(rig.wait_for(30, |_| live.0.lock().log.iter().any(|l| l.contains("transition a -> b"))), "{what}: {:?}", live.0.lock().log);
        let plan = live.0.lock().log.iter().find(|l| l.contains("transition a -> b")).cloned().expect("planned");
        let num = |after: &str| plan.split(after).nth(1).and_then(|s| s.split([' ', ',']).next()).and_then(|n| n.parse::<i64>().ok()).expect("a number");
        let (dur, start) = (num("MixRampFade "), num(" ms at "));
        let heard_ms = |ms: i64| (ms * RATE as i64 / 1000) as usize * 2;
        assert!(rig.wait_for(60, |r| r.heard.lock().len() >= heard_ms(start - 15_000 + when_ms)), "{what}");
        // Where the outgoing song is heard steady a second before the mix, and how much of the mix is heard.
        let mut from = heard_ms(start - 15_000 - 1_000);
        let mut mixed = dur - when_ms.max(0);
        match meddle {
            Replan => rig.engine.replan(),
            AutoMixOffOn(gap) => {
                live.0.lock().prefs = automix(false);
                rig.engine.set_settings(Settings::default());
                rig.run(gap as u64);
                live.0.lock().prefs = automix(true);
                rig.engine.set_settings(Settings { auto_mix: true, ..Settings::default() });
            }
            Seek(to) => {
                let asked = rig.heard.lock().len();
                rig.engine.seek(start + to);
                assert!(rig.wait_for(10, |r| r.heard.lock().len() > asked + heard_ms(500)), "{what}");
                from = asked + heard_ms((-to - 1_000).max(0));
                // In the mix the seek is in the song the bar shows, which may be the incoming one.
                mixed = if when_ms > 0 { 0 } else { dur - to.max(0) };
            }
        }
        assert!(rig.wait_for(60, Rig::ended), "{what}: {:?}", live.0.lock().log);
        let log = live.0.lock().log.clone();
        assert!(!log.iter().any(|l| l.contains("made to fit")), "{what}: the outgoing song did not end early: {log:?}");
        assert!(log.iter().any(|l| l.contains("mixing: the next track arrived")), "{what}: {log:?}");
        if !matches!(meddle, Seek(_)) {
            assert_eq!(rig.heard.lock().len(), heard_ms(start - 15_000 + 40_000), "{what}: a to the mix, then the whole of b, nothing skipped");
        }
        if mixed < dur {
            return;
        }
        assert!(from < rig.heard.lock().len(), "{what}: playback reached the mix");
        fades_through(&rig.heard.lock(), from, 200.0, 900.0, mixed, &what);
    });
}

/// What happens while a MixRamp fade is under way ([`mixramp_fades_out_after_seek`]), so many ms after
/// the seek lands.
#[derive(Debug, Clone, Copy)]
enum Meanwhile {
    Nothing,
    /// The equalizer changed.
    Eq(i64),
    /// The incoming song turns out to start loud (a shorter fade), the ending planned again.
    Analysis(i64),
    /// The app came in sight: the output turns shallow.
    Shallow(i64),
}

/// The phone's Go Slowly into Black Star: no reliable grid, an exit before the end, a MixRamp fade;
/// the songs at 48 kHz into an output a 44.1 kHz song opened, a seek landing before or in the mix, a
/// device holding music or not, and changes while the ending plays. The outgoing song fades out over
/// the mix as the incoming one fades in.
#[test]
fn mixramp_fades_out_after_seek() {
    let x_wav = wav(&common::sine(RATE, 3_000.0, 12.0, 6_000.0));
    let a = common::sine(48_000, 200.0, 40.0, 6_000.0);
    let b_wav = wav_at(&common::sine(48_000, 900.0, 40.0, 6_000.0), 48_000);
    let gentler = || {
        let bands = vec![nori_player::dsp::Band { kind: nori_player::types::EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }];
        Settings { auto_mix: true, sound: nori_engine::Sound { bands, ..Default::default() }, ..Settings::default() }
    };
    use Meanwhile::*;
    // (the incoming song's quiet head, where the seek lands before the mix, what the device holds, where
    // the outgoing song's music really ends (it says 40 s), ms; what happens meanwhile)
    let cases = [
        (8_600, 6_600, 0, 40_000, Nothing),
        (0, 6_600, 0, 40_000, Nothing),
        (8_600, 2_000, 0, 40_000, Nothing),
        (8_600, -3_000, 0, 40_000, Nothing),
        (8_600, 6_600, 1_500, 40_000, Nothing),
        (8_600, 6_600, 0, 26_000, Nothing),
        (8_600, -2_000, 0, 26_000, Nothing),
        (8_600, 6_600, 0, 40_000, Eq(3_000)),
        (8_600, 6_600, 0, 40_000, Eq(9_000)),
        (8_600, 6_600, 0, 40_000, Analysis(3_000)),
        (8_600, 6_600, 0, 40_000, Analysis(9_000)),
        (8_600, 6_600, 1_500, 40_000, Analysis(9_000)),
        (8_600, 6_600, 0, 40_000, Shallow(3_000)),
        (8_600, 6_600, 1_500, 40_000, Shallow(9_000)),
    ];
    common::par_each(&cases, |&(head_ms, before_ms, hold_ms, end_ms, meanwhile)| {
        let what = format!("head {head_ms} ms, seek {before_ms} ms before the mix, the device holding {hold_ms} ms, the music to {end_ms} ms, {meanwhile:?}");
        let live = Live::new(TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, keep_albums: false, ..prefs_off() });
        {
            let mut app = live.0.lock();
            app.analyses.insert("a".into(), gridless("a", 40_000, 30_000, 0));
            app.analyses.insert("b".into(), gridless("b", 40_000, 0, head_ms));
        }
        let a = wav_at(&a[..end_ms as usize * 48 * 2], 48_000);
        let files = vec![("x".to_string(), x_wav.clone(), 12_000), ("a".to_string(), a, 40_000), ("b".to_string(), b_wav.clone(), 40_000)];
        let rig = Rig::build(files, live.clone(), Settings { auto_mix: true, ..loud_eq() }, Extra { pace: Some(5.0), hold_ms: Some(hold_ms), ..Extra::default() });
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(30, |r| r.engine.status().index == Some(1) && r.engine.status().position_ms > 3_000), "{what}: {:?}", live.0.lock().log);
        let plan = live.0.lock().log.iter().find(|l| l.contains("transition a -> b")).cloned().unwrap_or_else(|| panic!("{what}: {:?}", live.0.lock().log));
        assert!(plan.contains("MixRampFade"), "{what}: {plan}");
        let num = |after: &str| plan.split(after).nth(1).and_then(|s| s.split([' ', ',']).next()).and_then(|n| n.parse::<i64>().ok()).expect("a number");
        let (dur, start) = (num("MixRampFade "), num(" ms at "));
        assert_eq!(start + dur, 30_000, "{what}: leaves at the exit: {plan}");
        rig.engine.go_to(1, start - before_ms);
        assert!(rig.wait_for(10, |r| (start - before_ms..start - before_ms + 1_000).contains(&r.engine.status().position_ms)), "{what}: {:?}", rig.engine.status());
        let landed = rig.heard.lock().len();
        let from = landed + RATE as usize;
        let at = |ms: i64| assert!(rig.wait_for(30, |r| r.heard.lock().len() >= landed + (ms * RATE as i64 / 1000) as usize * 2), "{what}");
        match meanwhile {
            Nothing => {}
            Eq(ms) => {
                at(ms);
                rig.engine.set_settings(gentler());
            }
            Analysis(ms) => {
                at(ms);
                live.0.lock().analyses.insert("b".into(), gridless("b", 40_000, 0, 0));
                rig.engine.replan();
            }
            Shallow(ms) => {
                at(ms);
                rig.engine.set_shallow(true);
            }
        }
        assert!(rig.wait_for(60, Rig::ended), "{what}: {:?}", live.0.lock().log);
        let log = live.0.lock().log.clone();
        assert!(log.iter().any(|l| l.contains("mixing: the next track arrived")), "{what}: {log:?}");
        let mixed_ms = if matches!(meanwhile, Analysis(_)) { 5_000 } else { (start + dur).min(end_ms) - start.max(start - before_ms + 500) };
        fades_through(&rig.heard.lock(), from, 200.0, 900.0, mixed_ms, &what);
    });
}

/// A seek near the end, as Android sends it (a jump, with or without a dip): into the music before an
/// ending held with a long runway, into the mix, or past where the mix leaves. Its landing is said with
/// its number at once, and the place moves on from there through the held ending.
#[test]
fn seek_into_ending_lands() {
    let (a, b) = (music(40.0, 80), music(40.0, 81));
    for (to_ms, fade_ms) in [(4_100, 0), (4_100, 150), (12_000, 150), (24_000, 0), (24_000, 150), (31_000, 150)] {
        let what = format!("to {to_ms} ms, a {fade_ms} ms dip");
        let live = Live::new(TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, keep_albums: false, ..prefs_off() });
        {
            let mut app = live.0.lock();
            app.analyses.insert("a".into(), gridless("a", 40_000, 30_000, 0));
            app.analyses.insert("b".into(), gridless("b", 40_000, 0, 8_600));
        }
        let rig = Rig::build(files(&[("a", &a), ("b", &b)]), live.clone(), Settings { auto_mix: true, fade_ms, ..loud_eq() }, Extra { pace: Some(5.0), ..Extra::default() });
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(10, |r| r.engine.status().position_ms > 2_000), "{what}");
        let n = rig.engine.go_to(0, to_ms);
        let asked = rig.now_ms();
        assert!(rig.wait_for(5, |r| r.events.lock().iter().any(|e| matches!(e, Event::Position { jumps, .. } if *jumps == n))), "{what}: the seek said it landed: {:?} {:?}", rig.events.lock(), live.0.lock().log);
        let took = rig.now_ms() - asked;
        assert!(took < 1_000, "{what}: said {took} ms after it was asked");
        let place = |r: &Rig| (r.engine.status().index, r.engine.status().position_ms);
        let (_, mut ms) = place(&rig);
        assert!((to_ms - 100..to_ms + 1_500).contains(&ms), "{what}: {:?}", rig.engine.status());
        let mut places = vec![ms];
        while rig.engine.status().index == Some(0) && ms < 40_000 {
            rig.run(1_000);
            rig.engine.look();
            rig.run(1);
            let (index, now) = place(&rig);
            places.push(now);
            assert!(index != Some(0) || (now - ms - 1_000).abs() < 300, "{what}: the place moves on, {places:?}: {:?}", live.0.lock().log);
            ms = now;
        }
    }
}

/// Played again after a pause, the song is heard at once, shallow or deep, faded or not, and played
/// again during the fade or after it.
#[test]
fn heard_again_after_pause() {
    for shallow in [false, true] {
        for fade_ms in [0, 400] {
            for wait_ms in [100, 3_000, 6 * 60_000] {
                let a = vec![8000i16; RATE as usize * 2 * 60];
                let rig = Rig::new(&[("a", &a)], prefs_off(), Settings { fade_ms, ..Settings::default() });
                rig.engine.set_shallow(shallow);
                rig.engine.play_at(0, 0);
                assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 5));
                rig.engine.pause();
                rig.run(wait_ms);
                rig.engine.play();
                rig.run(3_000);
                let heard = rig.heard.lock().clone();
                let what = format!("shallow {shallow}, fade {fade_ms} ms, played again after {wait_ms} ms: {:?}", rig.engine.status());
                assert!(heard.len() > RATE as usize * 2 * 7, "it plays on: {what}");
                assert_eq!(heard[heard.len() - 2..], [8000, 8000], "at full level: {what}");
            }
        }
    }
}

#[test]
fn a_queue_returned_after_release_is_heard() {
    let (a, b) = (music(12.0, 19), music(12.0, 20));
    for fade_ms in [0, 350] {
        let rig = Rig::build(files(&[("a", &a), ("b", &b)]), sim::App::new(), Settings { fade_ms, ..Settings::default() }, Extra::default());
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2));
        rig.engine.release_now();
        assert!(rig.wait_for(5, |r| r.shut.load(Ordering::Relaxed) == 1));
        let before = rig.heard.lock().len();
        rig.engine.queue_changed();
        rig.engine.play_at(1, 3_000);
        assert!(rig.wait_for(10, |r| r.heard.lock().len() > before + RATE as usize * 2), "fade {fade_ms}: {:?}", rig.events.lock());
        let heard = rig.heard.lock();
        assert!(heard[before..].iter().any(|&v| v.abs() > 1000), "fade {fade_ms}: the returned queue must be audible");
        assert_eq!(rig.engine.status().index, Some(1));
    }
}

/// A device that says when each pull is heard, as a cpal stream does, paused while the place moves: the
/// music from the new place is said to play once it is heard, and the place runs on from there.
#[test]
fn seek_while_paused_plays_on_from_there() {
    let a = music(20.0, 86);
    let extra = Extra { periods: Some((RATE as usize / 10, 150_000)), ..Extra::default() };
    let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    rig.run(2_000);
    rig.engine.pause();
    rig.run(1_000);
    rig.engine.seek(9_000);
    rig.run(500);
    rig.engine.play();
    let at = rig.now_ms();
    assert!(rig.wait_for(5, |r| {
        let s = r.engine.status();
        !s.buffering && s.position_ms > 9_000
    }));
    assert!(rig.now_ms() - at < 1_000, "playing from 9 s said after {} ms", rig.now_ms() - at);
}

/// A song that holds no audio fails as unplayable, alone on repeat: playback gives up rather than
/// looping it without end.
#[test]
fn a_song_without_audio_on_repeat_fails() {
    for repeat in [nori_player::playlist::REPEAT_ONE, nori_player::playlist::REPEAT_ALL] {
        let rig = Rig::new(&[("e", &[])], prefs_off(), Settings::default());
        rig.queue.lock().set(vec![ItemKey::own("e")], Some(0), false, 0);
        rig.queue.lock().set_repeat(repeat);
        rig.engine.queue_changed();
        rig.engine.play_at(0, 0);
        assert!(rig.wait_for(10, |r| r.events.lock().iter().any(|e| matches!(e, Event::Error { id, .. } if id.as_ref().is_some_and(|k| k.id == "e")))), "repeat {repeat}: {:?}", rig.events.lock());
        rig.run(30_000);
        let events = rig.events.lock();
        assert!(events.iter().any(|e| matches!(e, Event::Stopped { .. })), "gives up: repeat {repeat}: {events:?}");
        assert!(!events.iter().any(|e| matches!(e, Event::Looped { .. })), "repeat {repeat}: {events:?}");
        drop(events);
        rig.engine.stop();
    }
}

/// The songs the engine said would not play, in order, and the stops it made by itself.
fn failures(rig: &Rig) -> (Vec<String>, Vec<Event>) {
    let events = rig.events.lock();
    let failed = events.iter().filter_map(|e| if let Event::Error { id, .. } = e { Some(id.as_ref().map(|k| k.id.clone()).unwrap_or_default()) } else { None }).collect();
    (failed, events.iter().filter(|e| matches!(e, Event::Stopped { .. })).cloned().collect())
}

/// A queue of songs that cannot be located (their source left the profile): play skips through them
/// and stops, each said once with its reason. Regression: the engine played on nothing, saying
/// "playing", and opened the first song again every ten seconds.
#[test]
fn play_on_songs_that_cannot_be_located_stops() {
    let a = music(2.0, 61);
    let songs: [(&str, &[i16]); 4] = [("a", &a), ("b", &a), ("c", &a), ("d", &a)];
    let extra = Extra { idle_release_ms: Some(2_000), ..Extra::default() };
    extra.server.gone.lock().extend(["a", "b", "c", "d"].map(String::from));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    let play = rig.engine.play();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused), "{:?} {:?}", rig.engine.status().state, rig.events.lock());
    let said = failures(&rig);
    assert_eq!(said, (["a", "b", "c", "d"].map(String::from).to_vec(), vec![Event::Stopped { plays: play }]));
    let events = rig.events.lock().clone();
    assert!(events.iter().all(|e| !matches!(e, Event::Error { kind, message, .. } if *kind != nori_player::queue::PlaybackError::Source || !message.contains("its source is not the profile's"))), "each with its reason: {events:?}");
    // Stopped, with the output let go after the pause, nothing wakes the engine.
    rig.run(5_000);
    let sleeps = rig.time.clock.sleeps();
    rig.run(60_000);
    assert_eq!(rig.time.clock.sleeps() - sleeps, 0, "wakes in a minute stopped");
    assert_eq!(failures(&rig), said, "nothing more is said");
    assert_eq!(rig.engine.status().state, State::Paused);
    assert!(rig.heard.lock().is_empty(), "nothing was heard");
}

/// A playable song, then songs that cannot be located to the end of the queue: played into or skipped
/// into, they are passed over, each said once, and playback stops with nothing heard after the song.
#[test]
fn songs_that_cannot_be_located_after_a_playable_one_stop() {
    for skip in [false, true] {
        let a = music(4.0, 62);
        let songs: [(&str, &[i16]); 3] = [("a", &a), ("b", &a), ("c", &a)];
        let extra = Extra::default();
        extra.server.gone.lock().extend(["b", "c"].map(String::from));
        let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
        let play = rig.engine.play();
        if skip {
            assert!(rig.wait_for(5, |r| r.heard.lock().len() > RATE as usize * 2));
            rig.engine.next();
        }
        assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused), "skip {skip}: {:?} {:?}", rig.engine.status().state, rig.events.lock());
        let said = failures(&rig);
        assert_eq!(said, (["b", "c"].map(String::from).to_vec(), vec![Event::Stopped { plays: play }]), "skip {skip}");
        let heard = rig.heard.lock().clone();
        assert!(heard.len() <= a.len() && heard[..] == a[..heard.len()] && (heard.len() < a.len()) == skip, "skip {skip}: a from its start, whole unless skipped out of: {} of {} samples", heard.len(), a.len());
        rig.run(30_000);
        assert_eq!(failures(&rig), said, "skip {skip}: nothing more is said");
        assert_eq!(rig.engine.status().state, State::Paused, "skip {skip}");
        assert_eq!(rig.heard.lock().len(), heard.len(), "skip {skip}: nothing more is heard");
        rig.engine.stop();
    }
}

/// Play after a long pause opens the song again where it was. It and the rest cannot be located any
/// more: each is said once. Regression: the song stopped at was tried a second time in the same play.
#[test]
fn play_after_a_long_pause_says_each_failure_once() {
    let (a, b) = (music(8.0, 63), music(2.0, 64));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let extra = Extra { idle_release_ms: Some(2_000), ..Extra::default() };
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(5, |r| r.heard.lock().len() > RATE as usize * 2));
    rig.engine.pause();
    assert!(rig.wait_for(5, |r| r.engine.status().releases == 1), "{:?}", rig.engine.status());
    rig.server.gone.lock().extend(["a", "b"].map(String::from));
    let play = rig.engine.play();
    assert!(rig.wait_for(5, |r| failures(r).1 == [Event::Stopped { plays: play }]), "{:?}", rig.events.lock());
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused), "{:?}", rig.engine.status().state);
    rig.run(30_000);
    assert_eq!(failures(&rig), (["a", "b"].map(String::from).to_vec(), vec![Event::Stopped { plays: play }]));
}

/// Gaps between one song's requests, ms.
fn gaps(at: &[i64]) -> Vec<i64> {
    at.windows(2).map(|w| w[1] - w[0]).collect()
}

/// Asserts the gaps between song `id`'s refused requests are `want`, within the few ms the test clock
/// steps over.
#[track_caller]
fn refused_with_gaps(rig: &Rig, id: &str, want: &[i64], why: &str) {
    let got = gaps(&rig.server.refused_at(id));
    assert!(got.len() == want.len() && got.iter().zip(want).all(|(g, w)| g.abs_diff(*w) <= 25), "{why}: {id} refused at gaps of {got:?} ms, not {want:?}");
}

#[cfg(feature = "core")]
/// A provider whose song `a` resolves to `a?visitor=<n>`, `n` counting the refusals it was told of plus one:
/// a new visitor asked for each refused stream, as the YouTube Music plugin does.
#[derive(Default)]
struct Visitors(Mutex<u32>);

#[cfg(feature = "core")]
impl nori_core::providers::ResolveStream for Visitors {
    fn resolve(&self, address: &str) -> Option<nori_core::client::NetResult<String>> {
        Some(Ok(format!("{address}?visitor={}", *self.0.lock() + 1)))
    }

    fn refused(&self, _: &str) -> bool {
        *self.0.lock() += 1;
        false
    }
}

/// A provider's stream refused (the 403 YouTube answers a visitor it serves only a minute of) is told
/// to the provider and asked once more, at the URL the provider resolves next, and plays from there
/// with nothing said.
#[cfg(feature = "core")]
#[test]
fn a_refused_provider_stream_plays_from_the_url_resolved_next() {
    let a = music(2.0, 65);
    let songs = files(&[("a", &a)]);
    let extra = Extra { resolver: Some(Arc::new(Visitors::default())), ..Extra::default() };
    extra.server.forbidden.lock().push("a?visitor=1".into());
    extra.server.files.lock().push(("a?visitor=2".into(), Arc::new(songs[0].1.clone())));
    let rig = Rig::build(songs, sim::App::new(), Settings::default(), extra);
    rig.engine.play();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize), "{:?}", rig.events.lock());
    let asked: Vec<String> = rig.server.requests.lock().iter().map(|(u, _)| u.clone()).collect();
    assert_eq!(asked.first().map(String::as_str), Some("a?visitor=1"), "{asked:?}");
    assert!(asked.iter().skip(1).all(|u| u == "a?visitor=2") && asked.len() > 1, "asked again at the new URL only: {asked:?}");
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Error { .. })), "nothing said: {:?}", rig.events.lock());
}

/// A server that answers every stream with an error status: the first song waits for one that may pass
/// (a gateway's 502) over 1 + 2 + 4 seconds, and one that will not (401, 403) once more; each song after
/// it, tried because the one before just failed, is asked once more after a second. Each is said as the
/// source's failure with the status, and the queue skips three songs to a stop. Next while stopped asks
/// its song once more. A new queue played while a 502 lasts five seconds more waits for it over seconds
/// again; once a server refusing for good serves again, play plays at once.
#[test]
fn a_server_refusing_every_stream_stops_and_says_why() {
    for (status, first) in [(502, vec![1_000, 2_000, 4_000]), (401, vec![1_000]), (403, vec![1_000])] {
        let a = music(2.0, 65);
        let songs: [(&str, &[i16]); 6] = [("a", &a), ("b", &a), ("c", &a), ("d", &a), ("e", &a), ("f", &a)];
        let extra = Extra::default();
        extra.server.refuse(status);
        let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
        let play = rig.engine.play();
        assert!(rig.wait_for(5, |r| failures(r).1.len() == 1), "{status}: {:?}", rig.events.lock());
        assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused), "{status}: {:?}", rig.engine.status());
        assert_eq!(failures(&rig), (["a", "b", "c", "d"].map(String::from).to_vec(), vec![Event::Stopped { plays: play }]), "{status}");
        let events = rig.events.lock().clone();
        let words = format!("HTTP {status}");
        assert!(events.iter().all(|e| !matches!(e, Event::Error { kind, message, .. } if *kind != nori_player::queue::PlaybackError::Source || !message.contains(&words))), "{status}: the source's failure, with the status: {events:?}");
        assert!(!events.contains(&Event::Waiting(true)), "{status}: not waiting for the network: {events:?}");
        let why = format!("{status}");
        refused_with_gaps(&rig, "a", &first, &why);
        for id in ["b", "c", "d"] {
            refused_with_gaps(&rig, id, &[1_000], &why);
        }
        let took = rig.server.refused_at("d")[1] - rig.server.refused_at("a")[0];
        assert!(took.abs_diff(first.iter().sum::<i64>() + 3_000) <= 100, "{status}: {took} ms from the first request to the last");

        // Next fails the next song the same way and stays stopped.
        rig.engine.next();
        assert!(rig.wait_for(5, |r| failures(r).0.len() == 5), "{status}: {:?}", rig.events.lock());
        rig.run(30_000);
        assert_eq!(failures(&rig).0.last().map(String::as_str), Some("e"), "{status}");
        refused_with_gaps(&rig, "e", &[1_000], &why);
        assert_eq!(rig.engine.status().state, State::Paused, "{status}");
        assert!(rig.heard.lock().is_empty(), "{status}: nothing was heard");

        if first.len() > 1 {
            // A new queue while the 502 lasts five seconds more: asked over 1 + 2 s, served at the next ask.
            *rig.server.refusing.lock() = Some((status, (rig.now_ms() + 5_000) * 1_000_000));
            rig.queue.lock().set(vec![ItemKey::own("f")], Some(0), false, 0);
            rig.engine.queue_changed();
            rig.engine.play_at(0, 0);
            assert!(rig.wait_for(5, |r| !r.heard.lock().is_empty()), "{status}: f plays once the server serves: {:?}", rig.events.lock());
            refused_with_gaps(&rig, "f", &[1_000, 2_000], &why);
        } else {
            // The server serves again: play plays at once.
            *rig.server.refusing.lock() = None;
            let from = rig.now_ms();
            rig.engine.play();
            assert!(rig.wait_for(5, |r| !r.heard.lock().is_empty()), "{status}: plays once the server serves: {:?}", rig.events.lock());
            assert!(rig.now_ms() - from < 500, "{status}: at once: {} ms", rig.now_ms() - from);
        }
        rig.engine.stop();
    }
}

/// Next while a song waits for the network (the songs after it unreachable too): once the network is
/// back and the server fails with a 502 for five seconds, the song after it waits for its server over
/// seconds and plays.
#[test]
fn next_while_waiting_for_the_network_waits_for_the_next_songs_server() {
    let (a, b) = (music(10.0, 71), music(2.0, 72));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let extra = Extra::default();
    extra.server.cut.lock().extend([("a".into(), 44 + RATE as u64 * 4 * 4), ("b".into(), 0)]);
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(40, |r| r.engine.status().waiting), "{:?}", rig.events.lock());
    rig.server.cut.lock().clear();
    *rig.server.refusing.lock() = Some((502, (rig.now_ms() + 5_000) * 1_000_000));
    rig.engine.next();
    assert!(rig.wait_for(20, Rig::ended), "{:?}", rig.events.lock());
    assert!(failures(&rig).0.iter().all(|id| id != "b"), "{:?}", rig.events.lock());
    assert!(!rig.server.refused_at("b").is_empty(), "the 502 was met");
    let heard = rig.heard.lock();
    assert!(heard.len() >= b.len() && heard[heard.len() - b.len()..] == b[..], "b whole, last");
}

/// Play/pause pressed while a song waits for the network (shown as playing): it pauses, and stays paused
/// once the network is back.
#[test]
fn toggle_while_waiting_for_the_network_pauses() {
    let a = music(10.0, 74);
    let extra = Extra::default();
    extra.server.cut.lock().push(("a".into(), 44 + RATE as u64 * 4 * 4));
    let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), extra);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(40, |r| r.engine.status().waiting), "{:?}", rig.events.lock());
    rig.server.cut.lock().clear();
    rig.engine.toggle();
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused), "{:?}", rig.engine.status());
    let heard = rig.heard.lock().len();
    rig.run(5_000);
    assert_eq!(rig.heard.lock().len(), heard, "nothing more heard: {:?}", rig.events.lock());
    assert_eq!(rig.engine.status().state, State::Paused);
}

/// Next on the last song, stopped at for failing: there is no song after it, so nothing is asked for and
/// playback stays stopped.
#[test]
fn next_on_the_last_song_stopped_at_for_failing_stays_stopped() {
    let a = music(2.0, 73);
    let extra = Extra::default();
    extra.server.refuse(401);
    let rig = Rig::build(files(&[("a", &a)]), sim::App::new(), Settings::default(), extra);
    rig.engine.play();
    assert!(rig.wait_for(5, |r| failures(r).1.len() == 1), "{:?}", rig.events.lock());
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused), "{:?}", rig.engine.status());
    let asked = rig.server.requests.lock().len();
    rig.engine.next();
    rig.run(30_000);
    let requests = rig.server.requests.lock().clone();
    assert_eq!(requests.len(), asked, "nothing asked for: {requests:?}");
    assert_eq!(rig.engine.status().state, State::Paused);
    assert_eq!(failures(&rig).1.len(), 1, "{:?}", rig.events.lock());
}

/// A server failing with a 502 for five seconds as play starts (a gateway restarting): the first song
/// waits for it and plays from its start once it serves; nothing is skipped.
#[test]
fn a_server_failing_for_seconds_at_the_start_plays_the_first_song() {
    let (a, b) = (music(4.0, 66), music(2.0, 67));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let extra = Extra::default();
    *extra.server.refusing.lock() = Some((502, 5_000_000_000));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play();
    assert!(rig.wait_for(20, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(failures(&rig), (vec![], vec![]), "nothing failed");
    refused_with_gaps(&rig, "a", &[1_000, 2_000], "asked over 1 + 2 s, served at the next ask");
    let heard = rig.heard.lock();
    assert!(heard.len() == a.len() + b.len() && heard[..a.len()] == a[..] && heard[a.len()..] == b[..], "a from its start, then b: {} samples", heard.len());
}

/// A song whose source changes part way (a jam guest's way to it refused, another left) is not spliced
/// onto the next source's bytes: it opens again from scratch where the ear was, and is heard to its end.
#[test]
fn a_song_whose_source_changes_part_way_opens_again_from_scratch() {
    let a = music(20.0, 71);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let extra = Extra::default();
    let cut = 44 + 6 * RATE as u64 * 4;
    *extra.server.moves.lock() = Some(("a".into(), cut));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play();
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(failures(&rig), (vec![], vec![]), "nothing failed");
    let asked: Vec<u64> = rig.server.requests.lock().iter().filter(|(u, _)| u == "a").map(|r| r.1).collect();
    assert_eq!(asked[..3], [0, cut, 0], "the next way, refused past bytes that came, opens the song again from its start");
    let heard = rig.heard.lock();
    let tail = RATE as usize * 4;
    assert!(heard.len() >= a.len() - RATE as usize && heard[heard.len() - tail..] == a[a.len() - tail..], "heard on to its end: {} of {} samples", heard.len(), a.len());
}

/// A song cut short by a server failing for good, the last in the queue: playback stops there, and play,
/// once the server serves again, plays it from its start.
#[test]
fn play_after_a_song_failed_part_way_plays_it_from_its_start() {
    let a = music(20.0, 69);
    let songs: [(&str, &[i16]); 1] = [("a", &a)];
    let extra = Extra::default();
    *extra.server.outage.lock() = Some(("a".into(), 44 + 6 * RATE as u64 * 4, 502, Duration::from_secs(3_600)));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play();
    assert!(rig.wait_for(20, |r| failures(r).1.len() == 1), "{:?}", rig.events.lock());
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Paused), "{:?}", rig.engine.status());
    let left = rig.heard.lock().len();
    *rig.server.refusing.lock() = None;
    rig.engine.play();
    assert!(rig.wait_for(5, |r| r.heard.lock().len() > left + RATE as usize * 2), "{:?}", rig.events.lock());
    let heard = rig.heard.lock();
    assert!(heard[left..left + RATE as usize * 2] == a[..RATE as usize * 2], "a again from its start, after {} ms heard", left * 500 / RATE as usize);
}

/// A song whose connection drops a fifth of the way while the server fails with a 502 for five seconds (a
/// gateway restarting): it waits for the server, without skipping, and is heard to its end, though it
/// was opened because the song before it failed.
#[test]
fn a_song_cut_by_a_server_failing_for_seconds_is_heard_to_its_end() {
    let a = music(30.0, 68);
    let songs: [(&str, &[i16]); 2] = [("x", &a), ("a", &a)];
    let extra = Extra::default();
    extra.server.gone.lock().push("x".into());
    *extra.server.outage.lock() = Some(("a".into(), 44 + 6 * RATE as u64 * 4, 502, Duration::from_secs(5)));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play();
    assert!(rig.wait_for(40, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(failures(&rig), (vec!["x".to_string()], vec![]), "only x failed");
    refused_with_gaps(&rig, "a", &[1_000, 2_000], "asked again over 1 + 2 s, served at the next ask");
    assert!(*rig.heard.lock() == a, "a whole: {} of {} samples", rig.heard.lock().len(), a.len());
}

/// A song whose first third the stream cache holds, opened because the song before it failed, while the
/// server fails with a 502 for five seconds: the rest is waited for over seconds, and it is heard whole.
#[test]
fn a_partly_cached_song_waits_for_a_server_failing_for_seconds() {
    let a = music(30.0, 70);
    let songs: [(&str, &[i16]); 2] = [("x", &a), ("a", &a)];
    let dir = nori_testdir::TempDir::new("partly-cached");
    let store = Store::open(dir.path(), 64 << 20).unwrap();
    let file = wav(&a);
    let mut entry = store.writer("a:0").unwrap();
    assert!(entry.write(0, &file[..44 + 10 * RATE as usize * 4]));
    entry.leave();
    let extra = Extra { store: Some(store), ..Extra::default() };
    extra.server.gone.lock().push("x".into());
    *extra.server.refusing.lock() = Some((502, 5_000_000_000));
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), extra);
    rig.engine.play();
    assert!(rig.wait_for(40, Rig::ended), "{:?}", rig.events.lock());
    assert_eq!(failures(&rig), (vec!["x".to_string()], vec![]), "only x failed");
    refused_with_gaps(&rig, "a", &[1_000, 2_000], "asked over 1 + 2 s, served at the next ask");
    assert!(*rig.heard.lock() == a, "a whole: {} of {} samples", rig.heard.lock().len(), a.len());
}

#[test]
fn another_card_plays_on_from_where_the_music_was() {
    let a = music(20.0, 94);
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 4));
    // The same card's recording, through an output of its own.
    let next = Recorder::new(rig.card.clone());
    let (opened, shut, watched) = (next.opened.clone(), rig.shut.clone(), next.watch.clone());
    let left = rig.heard.lock().len();
    rig.engine.set_card(Box::new(next), None, false);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > left + RATE as usize * 4));
    assert_eq!((shut.load(Ordering::Relaxed), opened.load(Ordering::Relaxed)), (1, 1), "the old one closed, the new one opened");
    assert!(watched.lock().is_some(), "the new one tells of its device's changes");
    assert_eq!(rig.engine.status().state, State::Playing);
    assert_continues(&rig, &a, left);
}

fn assert_continues(rig: &Rig, a: &[i16], left: usize) {
    let heard = rig.heard.lock();
    let at = (0..a.len() - 256).step_by(2).find(|&k| heard[left..left + 256] == a[k..k + 256]).expect("the song, heard on");
    assert!(at.abs_diff(left) < RATE as usize / 5, "within 100 ms of where it was: {} ms", (at as i64 - left as i64) * 500 / RATE as i64);
}

#[test]
fn selecting_an_output_keeps_the_entry_place_and_pause() {
    let a = music(20.0, 94);
    let rig = Rig::new(&[("a", &a), ("a", &a)], prefs_off(), Settings::default());
    let seqs = rig.queue.lock().seqs().clone();
    rig.engine.play_at(1, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 4));
    let left = rig.heard.lock().len();
    rig.engine.select_output(Some("phones".into()));
    assert!(rig.wait_for(5, |r| r.heard.lock().len() > left + RATE as usize));
    assert_eq!(rig.card.lock().device.as_deref(), Some("phones"));
    assert_continues(&rig, &a, left);
    assert_eq!(rig.engine.status().index, Some(1));
    assert_eq!(rig.queue.lock().seqs(), &seqs);
    assert!(!rig.events.lock().contains(&Event::State(State::Paused)));

    rig.engine.pause_now();
    rig.run(100);
    let left = rig.heard.lock().len();
    rig.engine.select_output(None);
    rig.run(500);
    assert_eq!(rig.engine.status().state, State::Paused);
    assert_eq!(rig.heard.lock().len(), left);
    rig.engine.play();
    assert!(rig.wait_for(5, |r| r.heard.lock().len() > left + RATE as usize));
    assert_eq!(rig.card.lock().device, None);
    assert_continues(&rig, &a, left);
}

#[test]
fn a_disconnected_output_stays_pinned_until_changed() {
    let a = music(20.0, 94);
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    rig.engine.select_output(Some("phones".into()));
    rig.engine.play();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 4));
    rig.die.store(true, Ordering::Release);
    assert!(rig.wait_for(5, |r| r.engine.status().state == State::Idle));
    let left = rig.heard.lock().len();
    rig.engine.play();
    assert!(rig.wait_for(5, |r| r.events.lock().iter().any(|e| matches!(e, Event::Error { kind: nori_player::queue::PlaybackError::Output, message, .. } if message.contains("disconnected: phones")))));
    assert_eq!(rig.engine.status().state, State::Idle);
    assert_eq!(rig.heard.lock().len(), left);
    rig.engine.select_output(None);
    rig.engine.play();
    assert!(rig.wait_for(5, |r| r.heard.lock().len() > left + RATE as usize));
    assert_eq!(rig.card.lock().device, None);
    assert_continues(&rig, &a, left);
}

#[test]
fn selecting_a_local_output_waits_for_the_cast_to_end() {
    let a = music(20.0, 94);
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    let cast = Recorder::new(rig.card.clone());
    let shut = cast.shut.clone();
    rig.engine.set_card(Box::new(cast), None, true);
    rig.engine.play();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize));
    rig.engine.select_output(Some("phones".into()));
    rig.run(500);
    assert_eq!(shut.load(Ordering::Relaxed), 0);
    assert_eq!(rig.card.lock().device, None);
    rig.engine.set_card(Box::new(Recorder::new(rig.card.clone())), None, false);
    assert!(rig.wait_for(5, |r| r.card.lock().device.as_deref() == Some("phones")));
    assert_eq!(rig.engine.status().state, State::Playing);
}

#[test]
fn a_cast_playing_the_songs_moves_the_queue_and_comes_back_where_it_was() {
    let (a, b) = (music(20.0, 94), music(60.0, 95));
    let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 4));
    rig.engine.play_elsewhere(None, None);
    assert!(rig.wait_for(5, |r| r.shut.load(Ordering::Relaxed) == 1), "the output here is let go");
    assert_eq!(rig.engine.status().state, State::Playing, "the music plays on there");
    let heard = rig.heard.lock().len();
    rig.engine.next();
    rig.engine.seek(30_000);
    rig.engine.pause();
    rig.engine.play();
    rig.run(3_000);
    assert_eq!(rig.heard.lock().len(), heard, "nothing is heard here");
    assert_eq!(rig.opened.load(Ordering::Relaxed), 1, "nor opened");
    rig.engine.look();
    rig.run(10);
    let st = rig.engine.status();
    assert_eq!((st.index, st.state), (Some(1), State::Playing), "the queue moved for the device");
    assert!((32_000..34_000).contains(&st.position_ms), "and runs on as it plays there: {}", st.position_ms);

    rig.engine.play_elsewhere(Some(false), Some(39_000));
    rig.run(100);
    let paused = rig.engine.status();
    assert_eq!(paused.state, State::Paused);
    assert_eq!(paused.positions_at(paused.at + Duration::from_secs(1), paused.buffering).0, 39_000);

    rig.engine.play_elsewhere(Some(true), Some(40_000));
    rig.run(100);
    let st = rig.engine.status();
    let later = st.positions_at(st.at + Duration::from_secs(1), st.buffering).0;
    assert_eq!(later, st.position_ms + 1_000, "after a seek the screen advances between device reports");
    rig.engine.come_back();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > heard + RATE as usize * 4));
    let heard = rig.heard.lock();
    let first = heard.len() - RATE as usize * 4;
    let at = (0..b.len() - 256).step_by(2).find(|&k| heard[first..first + 256] == b[k..k + 256]).expect("song b, heard on");
    // Played on from 40 s, said 100 ms before it came back.
    let ms = at as i64 * 500 / RATE as i64;
    assert!((40_000..40_500).contains(&ms), "on from where the device was: {ms} ms");
}

#[test]
fn a_cast_paused_at_zero_comes_back_at_zero_despite_a_provider_bookmark() {
    let a = music(20.0, 94);
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    *rig.server.resume.lock() = Some(8_000);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 4));
    let song = Placed::new(&a);
    assert!(heard_in(&rig, &song).unwrap() >= 8_000);

    rig.engine.play_elsewhere(None, None);
    // The listener rewinds on the device while paused.
    rig.engine.play_elsewhere(Some(false), Some(0));
    rig.run(100);
    rig.engine.come_back();
    rig.run(100);
    assert_eq!(rig.engine.status().state, State::Paused);
    let heard = rig.heard.lock().len();
    rig.engine.play();
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > heard + RATE as usize * 4));
    let ms = heard_in(&rig, &song).unwrap();
    assert!((2_000..2_500).contains(&ms), "played from the device's zero: {ms} ms");
}

/// A song that stops a second before its file ends glows into the next one: the mix, its reverb ringing on, runs its
/// whole length past the song's end, never made to fit; the next song takes over where the plan has it and plays on
/// sample for sample, and the place shown runs on through the mix.
#[test]
fn a_glow_runs_on_past_the_song() {
    let (a, b) = (common::sine(RATE, 200.0, 30.0, 6_000.0), common::sine(RATE, 900.0, 40.0, 6_000.0));
    let live = Live::new(TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, beat_match: false, ..prefs_off() });
    {
        let mut app = live.0.lock();
        app.analyses.insert("a".into(), TrackAnalysis { stop_ms: 29_000, vocal_start_ms: 5_000, vocal_end_ms: 29_100, ..measured("a", 128.0, 30_000) });
        app.analyses.insert("b".into(), measured("b", 150.0, 40_000));
    }
    let files = vec![("a".to_string(), wav(&a), 30_000), ("b".to_string(), wav(&b), 40_000)];
    let rig = Rig::build(files, live.clone(), Settings { auto_mix: true, ..Settings::default() }, Extra { pace: Some(5.0), ..Extra::default() });
    rig.engine.play_at(0, 20_000);
    let line = |l: &str| l.contains("transition a -> b: ReverbWash") && l.contains("glowing");
    assert!(rig.wait_for(30, |_| live.0.lock().log.iter().any(|l| line(l))), "{:?}", live.0.lock().log);
    let plan = live.0.lock().log.iter().find(|l| line(l)).cloned().expect("planned");
    let num = |after: &str| plan.split(after).nth(1).and_then(|s| s.split([' ', ',']).next()).and_then(|n| n.parse::<i64>().ok()).expect("a number");
    let (dur, start, delay) = (num("ReverbWash "), num(" ms at "), num("heard from "));
    assert!(start + dur > 30_000 + 1_000, "the mix runs on past the song's end: {plan}");
    let frames = |ms: i64| (ms * RATE as i64 / 1000) as usize;
    assert_place_follows(&places_through(&rig, start - 1_000, start + dur + 3_000), start, delay, start + dur);
    assert!(rig.wait_for(60, Rig::ended), "{:?}", live.0.lock().log);
    let log = live.0.lock().log.clone();
    assert!(!log.iter().any(|l| l.contains("made to fit")), "{log:?}");
    // After the mix b alone, from where the plan has it then (it came in `delay` into the mix), to its end.
    let heard = rig.heard.lock().clone();
    let after = 2 * frames(start - 20_000 + dur);
    let from = 2 * frames(dur - delay);
    let n = heard.len() - after;
    assert!(n.abs_diff(b.len() - from) <= 2, "b takes over on time, to the frame the plan's ms allow: {n} against {}: {plan}", b.len() - from);
    assert_eq!(beyond_dither(&heard[after..], &b[b.len() - n..]), None, "b sample for sample after the mix, to its end");
}

/// A fade from a (30 s, played from 20 s) into b, `start` ms into a for `dur` ms with b coming in `delay` ms
/// into it: ending at a's end or running on past it, b in at once or late.
#[test]
fn the_place_follows_the_ear_through_a_mix() {
    use nori_player::automix::plan;
    use nori_player::types::AutoMixSettings;
    for (start, dur, delay) in [(24_000, 6_000, 0), (24_000, 6_000, 1_500), (26_000, 6_000, 0), (26_000, 6_000, 1_500)] {
        let (a, b) = (common::sine(RATE, 200.0, 30.0, 6_000.0), common::sine(RATE, 900.0, 40.0, 6_000.0));
        let s = AutoMixSettings { max_transition_s: dur as f32 / 1000.0, ..Default::default() };
        let mut t = plan::plan(None, None, 30_000, 40_000, &s);
        assert_eq!(t.duration_ms, dur);
        (t.out_start_ms, t.in_start_ms, t.tempo_ratio, t.keep_pitch, t.tempo_ramp_ms, t.out_loop, t.in_delay_ms) = (start, 0, 1.0, true, 0, None, delay);
        // A runs on to its end and no further; b fades in from its first sample.
        (t.out_fade_start_ms, t.out_fade_end_ms, t.in_fade_start_ms, t.in_fade_end_ms) = (0, (30_000 - start).min(dur), delay, dur);
        let mut live = Live::new(TransitionPrefs { auto_mix: true, beat_match: false, ..prefs_off() });
        live.1 = Some(Plan { incoming_id: ItemKey::own("b"), mixer: t, awaits_analysis: false, parted: None });
        let files = vec![("a".to_string(), wav(&a), 30_000), ("b".to_string(), wav(&b), 40_000)];
        let rig = Rig::build(files, live.clone(), Settings { auto_mix: true, ..Settings::default() }, Extra { pace: Some(5.0), ..Extra::default() });
        rig.engine.play_at(0, 20_000);
        assert_place_follows(&places_through(&rig, start - 2_000, start + dur + 3_000), start, delay, start + dur);
        assert!(!live.0.lock().log.iter().any(|l| l.contains("made to fit")), "{start} {dur} {delay}: {:?}", live.0.lock().log);
    }
}

/// The place shown each 40 ms from when a (played from 20 s) is heard at `from_ms` until `to_ms` of its time
/// (run on past its end), each with a's time heard then.
fn places_through(rig: &Rig, from_ms: i64, to_ms: i64) -> Vec<(i64, (Option<usize>, i64))> {
    let ear = |r: &Rig| 20_000 + (r.heard.lock().len() / 2) as i64 * 1000 / RATE as i64;
    assert!(rig.wait_for(60, |r| ear(r) >= from_ms));
    let mut places = vec![(ear(rig), place(rig))];
    let deadline = rig.now_ms() + 60_000;
    while places.last().is_some_and(|&(at, _)| at < to_ms) {
        assert!(rig.now_ms() < deadline, "playback stalled before {to_ms} ms: {:?}", rig.engine.status());
        rig.run(40);
        places.push((ear(rig), place(rig)));
    }
    places
}

/// The place shown is a's as heard until the mix starts at `start`, b's from where it came in (`delay` into the mix)
/// once it ends at `end`; between them it never goes back, leaps ahead or runs past a's 30 s.
fn assert_place_follows(places: &[(i64, (Option<usize>, i64))], start: i64, delay: i64, end: i64) {
    let near = |shown: i64, heard: i64| (shown - heard).abs() <= 120;
    for w in places.windows(2) {
        let ((t0, (i, from)), (t1, (j, to))) = (w[0], w[1]);
        assert!(j >= i && (i != j || (0..=t1 - t0 + 120).contains(&(to - from))), "the place runs on: {w:?} in {places:?}");
    }
    for &(at, shown) in places {
        assert!(shown.0 != Some(0) || shown.1 <= 30_000, "a no further than its end: {shown:?} in {places:?}");
        if at < start {
            assert!(shown.0 == Some(0) && near(shown.1, at), "a as heard at {at} ms: {shown:?} in {places:?}");
        } else if at > end {
            assert!(shown.0 == Some(1) && near(shown.1, at - start - delay), "b as heard at a's {at} ms: {shown:?} in {places:?}");
        }
    }
}

/// A start past its song's end (a place kept from another queue) plays the next song, and that song is
/// heard as music, not loading until the clock reaches the place asked for.
#[test]
fn start_past_the_end_is_heard() {
    let (a, b) = (music(2.0, 81), music(20.0, 82));
    let songs: [(&str, &[i16]); 2] = [("a", &a), ("b", &b)];
    let rig = Rig::build(files(&songs), sim::App::new(), Settings::default(), Extra::default());
    rig.engine.play_at(0, 5_000);
    assert!(rig.wait_for(5, |r| r.engine.status().index == Some(1) && r.heard.lock().len() > RATE as usize * 2), "{:?}", rig.engine.status());
    rig.run(1_000);
    let s = rig.engine.status();
    assert!(s.state == State::Playing && !s.buffering, "b is heard: {s:?}, {:?}", rig.events.lock());
    rig.engine.stop();
}

#[test]
fn left_reports_outgoing_position_on_skip_dip_and_queue_replacement() {
    let (a, b) = (music(12.0, 95), music(12.0, 96));
    let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings::default());
    let seqs = rig.queue.lock().seqs().clone();
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() >= RATE as usize * 2 * 3));

    // A manual seek reports seek: true on Position and must not emit Event::Left.
    rig.engine.seek(1_500);
    assert!(rig.wait_for(5, |r| r.events.lock().iter().any(|e| matches!(e, Event::Position { index: 0, seek: true, .. }))));
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Left { .. })), "seek does not leave the song: {:?}", rig.events.lock());

    // Advance ~2s after the seek (to ~3.5s) and skip to b.
    let (base_a_ms, heard_after_seek) = (rig.engine.status().position_ms, rig.heard.lock().len());
    assert!(rig.wait_for(10, |r| r.heard.lock().len() >= heard_after_seek + RATE as usize * 2 * 2));
    let expected_a_ms = base_a_ms + ((rig.heard.lock().len() - heard_after_seek) / 2) as i64 * 1000 / RATE as i64;
    let jump = rig.engine.skip_to(1, 0);
    assert!(rig.wait_for(10, |r| r.events.lock().iter().any(|e| matches!(e, Event::Song { index: 1, jumps, .. } if *jumps == jump))));
    {
        let events = rig.events.lock();
        let pos = events.iter().position(|e| matches!(e, Event::Song { index: 1, jumps, .. } if *jumps == jump)).expect("song b");
        match events[pos - 1] {
            Event::Left { index: 0, seq, ms, ended: false } => {
                assert_eq!(seq, Some(seqs[0]));
                assert!((ms - expected_a_ms).abs() <= 250, "outgoing a position {ms} ms vs expected {expected_a_ms} ms: {events:?}");
            }
            ref other => panic!("expected Event::Left for a right before Song(b), got {other:?} in {events:?}"),
        }
    }

    // Play b for ~2s, replace the queue with fresh entries, and jump to index 0.
    let (base_b_ms, heard_b) = (rig.engine.status().position_ms, rig.heard.lock().len());
    assert!(rig.wait_for(10, |r| r.heard.lock().len() >= heard_b + RATE as usize * 2 * 2));
    let expected_b_ms = base_b_ms + ((rig.heard.lock().len() - heard_b) / 2) as i64 * 1000 / RATE as i64;
    rig.queue.lock().set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
    let replaced_seqs = rig.queue.lock().seqs().clone();
    assert_ne!(replaced_seqs[0], seqs[0]);
    rig.engine.queue_changed();
    let jump2 = rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.events.lock().iter().any(|e| matches!(e, Event::Song { index: 0, seq, jumps, .. } if *seq == Some(replaced_seqs[0]) && *jumps == jump2))));
    {
        let events = rig.events.lock();
        let pos = events.iter().position(|e| matches!(e, Event::Song { index: 0, seq, jumps, .. } if *seq == Some(replaced_seqs[0]) && *jumps == jump2)).expect("new song a");
        match events[pos - 1] {
            Event::Left { seq, ms, ended: false, .. } => {
                assert_eq!(seq, Some(seqs[1]), "must preserve outgoing entry seq across queue replacement");
                assert!((ms - expected_b_ms).abs() <= 250, "outgoing b position {ms} ms vs expected {expected_b_ms} ms: {events:?}");
            }
            ref other => panic!("expected Event::Left for old b right before replacement Song(a), got {other:?} in {events:?}"),
        }
    }

    // With a fade dip on skip, Event::Left reflects the position at the bottom of the dip.
    rig.engine.set_settings(Settings { fade_ms: 200, ..Settings::default() });
    let (base_dip_ms, heard_dip) = (rig.engine.status().position_ms, rig.heard.lock().len());
    assert!(rig.wait_for(10, |r| r.heard.lock().len() >= heard_dip + RATE as usize * 2 * 2));
    let before_dip_ms = base_dip_ms + ((rig.heard.lock().len() - heard_dip) / 2) as i64 * 1000 / RATE as i64;
    let jump3 = rig.engine.next();
    assert!(rig.wait_for(10, |r| r.events.lock().iter().any(|e| matches!(e, Event::Song { index: 1, jumps, .. } if *jumps == jump3))));
    {
        let events = rig.events.lock();
        let pos = events.iter().position(|e| matches!(e, Event::Song { index: 1, jumps, .. } if *jumps == jump3)).expect("song b after dip");
        match events[pos - 1] {
            Event::Left { index: 0, seq, ms, ended: false } => {
                assert_eq!(seq, Some(replaced_seqs[0]));
                assert!(ms >= before_dip_ms - 150 && ms <= before_dip_ms + 500, "dip outgoing position {ms} ms vs before dip {before_dip_ms} ms");
            }
            ref other => panic!("expected Event::Left before dipped Song(b), got {other:?} in {events:?}"),
        }
    }
    rig.engine.stop();
}

#[test]
fn left_reports_natural_advance_loop_end_without_polling() {
    let (a, b) = (music(4.0, 97), music(4.0, 98));
    let rig = Rig::new(&[("a", &a), ("b", &b)], prefs_off(), Settings::default());
    let seqs = rig.queue.lock().seqs().clone();
    let wakes = Arc::new(AtomicU64::new(0));
    let count = wakes.clone();
    rig.engine.on_wake(Some(Box::new(move || {
        count.fetch_add(1, Ordering::Relaxed);
    })));

    rig.queue.lock().set_repeat(nori_player::playlist::REPEAT_ONE);
    rig.engine.set_repeat(nori_player::playlist::REPEAT_ONE);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(15, |r| r.events.lock().iter().any(|e| matches!(e, Event::Looped { index: 0, .. }))));

    rig.queue.lock().set_repeat(nori_player::playlist::REPEAT_OFF);
    rig.engine.set_repeat(nori_player::playlist::REPEAT_OFF);
    assert!(rig.wait_for(20, Rig::ended), "{:?}", rig.events.lock());

    let before_stop = rig.events.lock().len();
    rig.engine.stop();

    let events = rig.events.lock();
    // Loop on a: Left immediately before Looped.
    let loop_pos = events.iter().position(|e| matches!(e, Event::Looped { index: 0, .. })).expect("looped");
    match events[loop_pos - 1] {
        Event::Left { index: 0, seq, ms, ended: true } => {
            assert_eq!(seq, Some(seqs[0]));
            assert!((3_900..=4_100).contains(&ms), "loop outgoing ms={ms}: {events:?}");
        }
        ref other => panic!("expected Event::Left right before Looped, got {other:?} in {events:?}"),
    }

    // Gapless a -> b: Left immediately before Song(1).
    let song_b_pos = events.iter().position(|e| matches!(e, Event::Song { index: 1, .. })).expect("song b");
    match events[song_b_pos - 1] {
        Event::Left { index: 0, seq, ms, ended: true } => {
            assert_eq!(seq, Some(seqs[0]));
            assert!((3_900..=4_100).contains(&ms), "gapless outgoing ms={ms}: {events:?}");
        }
        ref other => panic!("expected Event::Left right before Song(b), got {other:?} in {events:?}"),
    }

    // Natural queue end on b: Left immediately before State(Ended).
    let end_pos = events.iter().position(|e| *e == Event::State(State::Ended)).expect("ended");
    match events[end_pos - 1] {
        Event::Left { index: 1, seq, ms, ended: true } => {
            assert_eq!(seq, Some(seqs[1]));
            assert!((3_900..=4_100).contains(&ms), "natural end outgoing ms={ms}: {events:?}");
        }
        ref other => panic!("expected Event::Left right before State(Ended), got {other:?} in {events:?}"),
    }

    // Shutdown after State(Ended) must not emit a duplicate Event::Left.
    assert!(!events[before_stop..].iter().any(|e| matches!(e, Event::Left { .. })), "no duplicate Left on shutdown after end: {:?}", &events[before_stop..]);
    // No periodic position polling occurred (only the initial jump landing).
    let positions = events.iter().filter(|e| matches!(e, Event::Position { .. })).count();
    assert!(positions <= 2, "no polling positions: {positions} in {events:?}");
    let total_wakes = wakes.load(Ordering::Relaxed);
    assert!(total_wakes < 40, "no extra wakes for Left tracking: {total_wakes} wakes over 12s");
}

#[test]
fn left_reports_outgoing_position_on_shutdown() {
    let a = music(10.0, 99);

    // Idle shutdown emits no Event::Left.
    let idle = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    idle.engine.stop();
    assert!(!idle.events.lock().iter().any(|e| matches!(e, Event::Left { .. })), "{:?}", idle.events.lock());

    // Shutdown while playing reports accurate live output clock position.
    let playing = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    let seq_a = playing.queue.lock().seqs()[0];
    playing.engine.play_at(0, 0);
    assert!(playing.wait_for(10, |r| r.heard.lock().len() >= RATE as usize * 2 * 2 + RATE as usize));
    let expected_ms = (playing.heard.lock().len() / 2) as i64 * 1000 / RATE as i64;
    playing.engine.stop();
    let left: Vec<_> = playing.events.lock().iter().filter(|e| matches!(e, Event::Left { .. })).cloned().collect();
    assert_eq!(left.len(), 1, "one Left on playing shutdown: {left:?}");
    match left[0] {
        Event::Left { index: 0, seq, ms, ended: false } => {
            assert_eq!(seq, Some(seq_a));
            assert!((ms - expected_ms).abs() <= 200, "shutdown position {ms} ms vs heard {expected_ms} ms");
        }
        ref other => panic!("unexpected Left: {other:?}"),
    }

    // Shutdown while paused after a seek reports the paused seek position.
    let paused = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    let seq_p = paused.queue.lock().seqs()[0];
    paused.engine.play_at(0, 0);
    assert!(paused.wait_for(10, |r| r.heard.lock().len() >= RATE as usize * 2 * 2));
    paused.engine.pause_now();
    assert!(paused.wait_for(5, |r| r.engine.status().state == State::Paused));
    paused.engine.seek(6_500);
    assert!(paused.wait_for(5, |r| r.events.lock().iter().any(|e| matches!(e, Event::Position { index: 0, ms: 6_500, seek: true, .. }))));
    paused.engine.stop();
    let left: Vec<_> = paused.events.lock().iter().filter(|e| matches!(e, Event::Left { .. })).cloned().collect();
    assert_eq!(left, vec![Event::Left { index: 0, seq: Some(seq_p), ms: 6_500, ended: false }]);
}

#[test]
fn left_reports_outgoing_position_on_crossfade_handoff() {
    let (a, b) = (music(10.0, 101), music(10.0, 102));
    let rig = Rig::new(&[("a", &a), ("b", &b)], crossfade(4), Settings { crossfade_s: 4, ..Settings::default() });
    let seqs = rig.queue.lock().seqs().clone();
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(30, Rig::ended), "{:?}", rig.events.lock());
    rig.engine.stop();

    let events = rig.events.lock();
    let song_b_pos = events.iter().position(|e| matches!(e, Event::Song { index: 1, .. })).expect("song b");
    match events[song_b_pos - 1] {
        Event::Left { index: 0, seq, ms, ended: true } => {
            assert_eq!(seq, Some(seqs[0]));
            assert!((6_000..=10_000).contains(&ms), "crossfade outgoing ms={ms}: {events:?}");
        }
        ref other => panic!("expected Event::Left right before crossfaded Song(b), got {other:?} in {events:?}"),
    }
    let end_pos = events.iter().position(|e| *e == Event::State(State::Ended)).expect("ended");
    match events[end_pos - 1] {
        Event::Left { index: 1, seq, ms, ended: true } => {
            assert_eq!(seq, Some(seqs[1]));
            assert!((9_800..=10_200).contains(&ms), "crossfade final song end ms={ms}: {events:?}");
        }
        ref other => panic!("expected Event::Left right before State(Ended), got {other:?} in {events:?}"),
    }
}

#[test]
fn provider_progress_uses_existing_wakes_and_an_explicit_zero_seek_wins() {
    use nori_player::pipeline::ProgressState::*;
    let a = vec![8000i16; RATE as usize * 2 * 90];
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    let saved = Arc::new(Mutex::new(Vec::new()));
    *rig.server.progress.lock() = Some(saved.clone());
    *rig.server.resume.lock() = Some(8_000);
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, |r| r.heard.lock().len() > RATE as usize * 2 * 10));
    assert!(matches!(saved.lock().as_slice(), [(8000..=8500, Playing)]));
    rig.server.let_go.reach(1);
    let sleeps = rig.time.clock.sleeps();
    rig.run(60_000);
    let bursts = 60_000_000 / (nori_player::burst::SHORT_BUFFER_US - nori_engine::output::WAKE_LOW_US) as u64 + 1;
    assert!(rig.time.clock.sleeps() - sleeps <= bursts, "{} wakes in a minute", rig.time.clock.sleeps() - sleeps);
    assert_eq!(saved.lock().len(), 2);
    rig.engine.pause_now();
    rig.run(100);
    assert!(matches!(saved.lock().last(), Some((77500..=79500, Paused))));
    rig.engine.seek(0);
    rig.run(100);
    assert_eq!(saved.lock().last(), Some(&(0, Paused)));
    rig.engine.play();
    rig.run(1_000);
    rig.engine.stop();
    assert!(matches!(saved.lock().last(), Some((500..=1500, Stopped))));
}

#[test]
fn provider_progress_restarts_when_play_replays_the_last_entry() {
    use nori_player::pipeline::ProgressState::*;
    let a = music(8.0, 101);
    let rig = Rig::new(&[("a", &a)], prefs_off(), Settings::default());
    let saved = Arc::new(Mutex::new(Vec::new()));
    *rig.server.progress.lock() = Some(saved.clone());
    rig.engine.play_at(0, 0);
    assert!(rig.wait_for(10, Rig::ended));
    assert!(matches!(saved.lock().last(), Some((_, Ended))));
    saved.lock().clear();

    let before = rig.heard.lock().len();
    rig.engine.play();
    assert!(rig.wait_for(5, |r| r.heard.lock().len() >= before + RATE as usize * 2));
    let heard_ms = ((rig.heard.lock().len() - before) / 2) as i64 * 1000 / RATE as i64;
    rig.engine.stop();
    let reports = saved.lock();
    assert!(matches!(reports.first(), Some((_, Playing))), "{reports:?}");
    assert!(matches!(reports.last(), Some((ms, Stopped)) if (ms - heard_ms).abs() <= 200), "{reports:?} vs {heard_ms} ms heard");
}
