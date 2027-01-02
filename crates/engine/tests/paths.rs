//! The engine's other paths on the virtual clock: audio offload to a simulated offload AudioTrack
//! ([`Fake`]), bit-perfect output, a live stream with ICY titles, the offline bridge, and repeat-one
//! loops. Compressed songs come from ffmpeg; tests needing it pass trivially without it.

use nori_player::key::ItemKey;
use crate::common;

use std::collections::VecDeque;
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::Arc;
use std::thread::Thread;
use std::time::Duration;

use common::{Stepper, Virtual};
use nori_engine::{AudioOutput, Body, ByteSource, Coded, Coding, Config, Engine, Event, Feed, Library, Located, OffloadOutput, OutputFacts, OutputFormat, Settings, SharedQueue, Source, State, Support, REMAKE_LEAD_MS};
use nori_player::dsp::Band;
use nori_player::types::EqKind;
use nori_player::engine::{Host, Plan};
use nori_player::automix::analysis::Analyzer;
use nori_player::decode::{Fault, Platform, PlatformAac, PlatformDecoder};
use nori_player::pipeline::{App, Sound};
use nori_player::playlist::{REPEAT_ALL, REPEAT_ONE};
use nori_player::queue::{OnError, PlaybackError};
use nori_player::sim;
use nori_player::transitions::WindowSong;
use nori_player::types::TransitionPlan;
use parking_lot::Mutex;

// ---- songs ----

use common::ffmpeg;

/// A tone encoded by ffmpeg with `codec` as `ext`, made once per tone and codec.
fn made(dir: &Path, name: &str, secs: u32, hz: u32, codec: &[&str], ext: &str) -> Vec<u8> {
    type Made = Vec<((u32, u32, String), Arc<Vec<u8>>)>;
    static MADE: std::sync::Mutex<Made> = std::sync::Mutex::new(Vec::new());
    let key = (secs, hz, format!("{} .{ext}", codec.join(" ")));
    if let Some((_, m)) = MADE.lock().unwrap().iter().find(|(k, _)| *k == key) {
        return m.to_vec();
    }
    let m = Arc::new(encode(dir, name, secs, hz, codec, ext));
    MADE.lock().unwrap().push((key, m.clone()));
    m.to_vec()
}

fn encode(_dir: &Path, name: &str, secs: u32, hz: u32, codec: &[&str], ext: &str) -> Vec<u8> {
    let input = format!("sine=frequency={hz}:sample_rate=44100:duration={secs}");
    let mut args = vec!["-f", "lavfi", "-i", &input, "-ac", "2"];
    args.extend_from_slice(codec);
    common::ffmpeg_cached(ext, &[], None, &args).unwrap_or_else(|| panic!("ffmpeg made {name}"))
}

/// A temporary directory.
fn dir() -> nori_testdir::TempDir {
    nori_testdir::TempDir::new("paths")
}

/// A temporary directory for songs ffmpeg encodes; None without ffmpeg.
fn encoder() -> Option<nori_testdir::TempDir> {
    ffmpeg().then(dir)
}

fn mp3(dir: &Path, name: &str, secs: u32, hz: u32) -> Vec<u8> {
    made(dir, name, secs, hz, &["-c:a", "libmp3lame", "-b:a", "128k"], "mp3")
}

/// [`mp3`] at 320 kbps (32 KB is 819 ms).
fn mp3_320(dir: &Path, name: &str, secs: u32, hz: u32) -> Vec<u8> {
    made(dir, name, secs, hz, &["-c:a", "libmp3lame", "-b:a", "320k"], "mp3")
}

fn flac(dir: &Path, name: &str, secs: u32, hz: u32) -> Vec<u8> {
    made(dir, name, secs, hz, &["-c:a", "flac"], "flac")
}

use common::wav_bits as wav;

/// Distinct sample values across the whole range of `bits`.
fn ramp(frames: usize, bits: u32, seed: i64) -> Vec<i32> {
    let max = (1i64 << (bits - 1)) - 1;
    (0..frames * 2).map(|i| (((i as i64 * 7919 + seed * 104_729) % (2 * max)) - max) as i32).collect()
}

// ---- where songs come from ----

#[derive(Default)]
struct Server {
    resume_ms: Option<u64>,
    playback_copy: Option<Located>,
    download: Mutex<Option<std::path::PathBuf>>,
    /// Switch b to this download just after its first reader selects the Wi-Fi URL.
    switch: Mutex<Option<(std::path::PathBuf, bool)>>,
    files: Mutex<Vec<(String, Arc<Vec<u8>>)>>,
    /// Unreachable songs.
    down: Mutex<Vec<String>>,
    /// Songs refused with an error status.
    refused: Mutex<Vec<(String, u16)>>,
    /// Each song asked for, in order, and the byte it was asked from.
    asked: Mutex<Vec<(String, u64)>>,
    /// Songs whose first answer breaks at the byte, once the rig's clock reached the time.
    breaks: Mutex<Vec<(String, u64, Duration)>>,
    /// From this song's second request on, it is refused with the status (None: unreachable) for the time
    /// on the rig's clock.
    outage: Mutex<Option<(String, Option<u16>, Duration)>>,
    /// The song refused until this time, ns, set by [`Server::outage`].
    refusing: Mutex<Option<(String, Option<u16>, i64)>>,
    clock: Mutex<Option<Virtual>>,
    /// The first bytes arrive at this time on the rig's clock.
    delay_until_ns: Option<i64>,
    /// From the song's second request on, its file is this one: the server's copy changed.
    replaced: Mutex<Vec<(String, Arc<Vec<u8>>)>>,
}

impl Server {
    /// How many times song `id` was asked for.
    fn asked(&self, id: &str) -> usize {
        self.asked.lock().iter().filter(|(u, _)| u == id).count()
    }
}

impl ByteSource for Server {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        self.asked.lock().push((url.to_string(), from));
        if let Some(ns) = self.delay_until_ns {
            let clock = self.clock.lock().clone().unwrap();
            clock.wait_until(ns);
        }
        if self.down.lock().iter().any(|d| d == url) {
            return Err("the network is gone".into());
        }
        if let Some((_, status)) = self.refused.lock().iter().find(|(u, _)| u == url) {
            return Err(nori_engine::OpenError::Status(*status));
        }
        let now_ns = self.clock.lock().as_ref().map_or(0, Virtual::now_ns);
        let outage = self.outage.lock().clone().filter(|o| o.0 == url);
        if let Some((_, status, d)) = outage.filter(|_| self.asked(url) > 1) {
            *self.outage.lock() = None;
            *self.refusing.lock() = Some((url.to_string(), status, now_ns + d.as_nanos() as i64));
        }
        if let Some((_, status, _)) = self.refusing.lock().as_ref().filter(|r| r.0 == url && now_ns < r.2) {
            return Err(status.map_or("the network is gone".into(), nori_engine::OpenError::Status));
        }
        let replaced = self.replaced.lock().iter().find(|(u, _)| u == url && self.asked(url) > 1).map(|(_, f)| f.clone());
        let f = replaced.or_else(|| self.files.lock().iter().find(|(u, _)| u == url).map(|(_, f)| f.clone())).ok_or("404")?;
        let len = f.len() as u64;
        let body = Cursor::new(f[from as usize..].to_vec());
        if let Some((_, at, when)) = self.breaks.lock().iter().find(|b| b.0 == url && self.asked(url) == 1).cloned() {
            let clock = self.clock.lock().clone().expect("the rig's clock");
            let when_ns = when.as_nanos() as i64;
            return Ok(Body { start: from, len: Some(len), reader: Box::new(Breaks { body, at: at - from, clock, when_ns }) });
        }
        Ok(Body { start: from, len: Some(len), reader: Box::new(body) })
    }
}

/// A body that breaks after `at` bytes, once the clock reached `when_ns`.
struct Breaks {
    body: Cursor<Vec<u8>>,
    at: u64,
    clock: Virtual,
    when_ns: i64,
}

impl Read for Breaks {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.at.saturating_sub(self.body.position());
        if left == 0 {
            if self.clock.now_ns() < self.when_ns {
                self.clock.wait_until(self.when_ns);
            }
            return Err(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "reset"));
        }
        let n = buf.len().min(left as usize);
        self.body.read(&mut buf[..n])
    }
}

/// Songs (id, container, length ms) and album memberships (id, album, track).
struct Songs(Arc<Server>, Vec<(String, String, i64)>, Vec<(String, String, i32)>);

impl Library for Songs {
    fn request_resume(&self, _: &ItemKey, request: &mut dyn FnMut() -> nori_player::pipeline::Resume) {
        if let Some(ms) = self.0.resume_ms {
            request().answer(Some(ms));
        }
    }

    fn playback_copy(&mut self, _id: &ItemKey) -> Option<Located> {
        self.0.playback_copy.clone()
    }

    fn locate(&mut self, id_key: &ItemKey) -> Result<Located, String> {
        let id = id_key.id.as_str();
        let (_, hint, ms) = self.1.iter().find(|(i, _, _)| i == id).cloned().ok_or("no such song")?;
        if id == "b" {
            if let Some((path, true)) = self.0.switch.lock().as_ref() {
                return Ok(Located { source: Source::File(vec![path.clone()]), hint: Some(hint), duration_ms: Some(ms), estimated: false, from_second: None });
            }
        }
        Ok(Located { source: Source::Url { url: id.to_string(), bytes: self.0.clone() }, hint: Some(hint), duration_ms: Some(ms), estimated: false, from_second: None })
    }

    fn fallback(&self, _id: &ItemKey) -> Option<Vec<std::path::PathBuf>> {
        self.0.download.lock().clone().map(|file| vec![file])
    }

    fn source_key(&self, id: &ItemKey) -> Option<String> {
        if id.id != "b" { return None }
        self.0.switch.lock().as_ref().map(|(_, mobile)| if *mobile { "download".into() } else { "wifi".into() })
    }

    fn target_kbps(&self, id: &ItemKey) -> Option<u32> {
        // Called for an actual reader, after locate, never for a speculative prefetch.
        if id.id == "b" {
            if let Some((_, mobile)) = self.0.switch.lock().as_mut() {
                *mobile = true;
            }
        }
        None
    }

    fn about(&self, id_key: &ItemKey) -> WindowSong {
        let id = id_key.id.as_str();
        let ms = self.1.iter().find(|(i, _, _)| i == id).map_or(0, |s| s.2);
        let (album_id, track) = self.2.iter().find(|(i, _, _)| i == id).map_or((None, 0), |a| (Some(a.1.clone()), a.2));
        WindowSong { id: ItemKey::own(id), title: id.into(), duration_ms: ms, album_id: album_id.map(ItemKey::own), disc: 1, track, ..Default::default() }
    }
}

// ---- the CPU's output ----

/// The CPU card's puller.
#[derive(Default)]
struct Pull {
    feed: Option<Feed>,
    playing: bool,
    due_ns: i64,
    heard: Arc<Mutex<Vec<f32>>>,
    block: Vec<f32>,
    /// The offload track, advanced on the same clock when it runs on its own ([`Fake::runs`]).
    chip: Option<Fake>,
}

/// Frames the card pulls at a time.
const BLOCK: usize = 512;

impl common::Device for Pull {
    fn due_ns(&self) -> i64 {
        self.due_ns
    }

    fn tick(&mut self, now_ns: i64) -> bool {
        let rate = self.feed.as_ref().map_or(44_100, |f| f.format().rate);
        self.due_ns = now_ns + (BLOCK as i64 * 1_000_000_000) / rate as i64;
        // The offload track's request for more wakes the engine too.
        let asked = self.chip.as_ref().is_some_and(|c| c.0.lock().sync(now_ns));
        let Some(feed) = self.feed.as_mut() else { return asked };
        if !self.playing || (feed.available() < BLOCK && !feed.ending()) {
            return asked;
        }
        let ch = feed.format().channels;
        self.block.resize(BLOCK * ch, 0.0);
        let waits = feed.engine_waits();
        let got = feed.pull(&mut self.block);
        self.heard.lock().extend_from_slice(&self.block[..got * ch]);
        asked || waits && !feed.engine_waits()
    }
}

/// A card recording what it plays (float) and every format it opened in.
#[derive(Clone, Default)]
struct Card {
    heard: Arc<Mutex<Vec<f32>>>,
    opened: Arc<Mutex<Vec<OutputFormat>>>,
    pull: Arc<Mutex<Pull>>,
}

impl Card {
    fn new() -> Card {
        let heard: Arc<Mutex<Vec<f32>>> = Arc::default();
        Card { heard: heard.clone(), opened: Arc::default(), pull: Arc::new(Mutex::new(Pull { heard, ..Pull::default() })) }
    }
}

impl AudioOutput for Card {
    fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
        self.opened.lock().push(want);
        Ok(want)
    }

    fn start(&mut self, feed: Feed) -> Result<(), String> {
        self.pull.lock().feed = Some(feed);
        Ok(())
    }

    fn pause(&mut self) {
        self.pull.lock().playing = false;
    }

    fn resume(&mut self) {
        self.pull.lock().playing = true;
    }

    fn latency_us(&self) -> u64 {
        0
    }

    fn takes_float(&mut self) -> bool {
        true
    }

    fn close(&mut self) {
        self.pull.lock().feed = None;
    }
}

// ---- the offload output ----

#[derive(Debug, Clone, PartialEq)]
enum Call {
    Open(Coded),
    DelayPadding(u32, u32),
    Write(usize, u64),
    EndOfStream,
    Play,
    Pause,
    Flush,
    Volume(f32),
    Close,
}

/// A simulated offload AudioTrack: buffers what fits, plays as far as the test says, can be torn down.
#[derive(Default)]
struct Chip {
    support: Vec<(Coding, Support)>,
    calls: Vec<Call>,
    capacity: usize,
    /// Unplayed bytes and their frames.
    held: VecDeque<(usize, u64)>,
    written: u64,
    bytes: Vec<u8>,
    head: u64,
    /// Frames written up to the last end of stream.
    ended_at: Option<u64>,
    torn: bool,
    open: bool,
    engine: Option<Thread>,
    /// The engine is woken through the clock so the test waits for it.
    clock: Option<Virtual>,
    /// Playing (an end of stream is accepted only then).
    playing: bool,
    /// Head readings given before the true count, one per call (None: a failed call).
    readings: VecDeque<Option<u64>>,
    /// Frames played when the count restarted from zero (standby).
    offset: u64,
    /// Claims everything was presented regardless (a late signal about another song).
    stale_presented: bool,
    /// Speed limit of the play head relative to real time (None: unlimited).
    pace: Option<f64>,
    /// Multiple of the requested size it grants.
    takes: usize,
    /// Perf notes.
    notes: Vec<String>,
    /// Ends of stream refused while playing (still stopping from the previous one).
    refuse_eos: u32,
    /// Plays by itself at real-time pace on the clock (None: the test moves it).
    runs: bool,
    /// Last advance, ns, and the fractional frame owed.
    synced_ns: Option<i64>,
    owed: f64,
    /// Bytes granted per track, whatever was asked (64 KB on a Galaxy S22).
    grant: Option<usize>,
    /// The play head always reads zero (as on a Galaxy S22).
    head_stuck: bool,
    /// Gives timestamps: the true count, or this fixed value.
    stamps: bool,
    frozen_stamp: Option<u64>,
    /// Asked for more since the engine looked, and whether it will ask again below half its buffer.
    requested: bool,
    armed: bool,
    /// Frames it ran dry while playing, before the end of what it was given.
    starved: u64,
    /// Galaxy S22 timestamp behaviour ([`Fake::jittery`]).
    jittery: bool,
    /// Timestamp readings queued before the true count (a start glitch, or stale values after a flush).
    stamp_script: VecDeque<u64>,
    /// Floor of the timestamp during the start glitch.
    stamp_floor: u64,
    /// The last timestamp and the jitter RNG state.
    last_stamp: u64,
    seed: u64,
    /// Flushes.
    flushes: u32,
    /// Frames played across tracks.
    played: u64,
    /// Extra bytes the DSP buffers beyond the granted track.
    dsp: usize,
    /// `onDataRequest` count.
    requests: u64,
    /// Stalled: plays and asks for nothing.
    stalled: bool,
    /// Plays on, its asks lost (a callback the platform missed).
    unheard: bool,
    /// Invalidated without a word: writes fail as a dead track's do, and it never says it was torn down.
    dead: bool,
    /// Final frames held back until more is written or an end of stream is said.
    holds_back: u64,
    /// The play head frozen at this value.
    frozen_head: Option<u64>,
    /// Where its count started from nought again: at each end of stream, on a track that restarts it at
    /// gapless joins as Android's offloaded AudioTrack does (None: one count from the open).
    joins: Option<Vec<u64>>,
    /// A timestamp the platform stopped giving, run on by the clock from (count, head) as the app's
    /// offload output runs its last one on (crates/android/src/player.rs): past a join, as it restarts.
    stale_stamp: Option<(u64, u64)>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Chip>>);

impl Chip {
    /// Plays up to `frames`; returns the frames played.
    fn play_frames(&mut self, frames: u64) -> u64 {
        if self.stalled {
            return 0;
        }
        let presentable = if self.ended_at == Some(self.written) { self.written } else { self.written.saturating_sub(self.holds_back) };
        let to = (self.head + frames).min(presentable).max(self.head);
        let played = to - self.head;
        self.played += played;
        let mut n = played;
        self.head = to;
        while n > 0 {
            let Some((bytes, f)) = self.held.front_mut() else { break };
            if *f <= n {
                n -= *f;
                self.held.pop_front();
            } else {
                let part = (*bytes as u128 * n as u128 / *f as u128) as usize;
                *bytes -= part;
                *f -= n;
                n = 0;
            }
        }
        played
    }

    /// Timestamp readings at a track start, after `stale` twice.
    fn start_script(&mut self, stale: Option<u64>) {
        self.stamp_script.clear();
        if !self.jittery {
            return;
        }
        if let Some(s) = stale {
            self.stamp_script.extend([s, s]);
        }
        self.stamp_script.extend([10, 6, 5, 4, 4, 6, 7_074, 7_066, 7_065, 7_067, 7_065, 7_066, 7_064]);
        self.stamp_floor = 7_056;
        self.last_stamp = 0;
    }

    /// A jittery timestamp reading.
    fn jittery_stamp(&mut self) -> u64 {
        let truth = self.counted();
        // Start glitches last 300 ms.
        if truth > 13_230 {
            self.stamp_script.clear();
        }
        if self.playing {
            if let Some(s) = self.stamp_script.pop_front() {
                self.last_stamp = s;
                return s;
            }
        }
        if truth >= self.stamp_floor {
            self.stamp_floor = 0;
        }
        // xorshift64
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        let back = if self.seed.is_multiple_of(3) { 1 + (self.seed >> 8) % 80 } else { 0 };
        // Step back from the previous reading, or lag the true count.
        let stamp = match back {
            0 => truth.max(self.stamp_floor),
            _ if self.last_stamp + 1_024 >= truth => self.last_stamp.saturating_sub(back),
            _ => (truth - back).max(self.stamp_floor),
        };
        self.last_stamp = stamp;
        stamp
    }

    /// The platform's count: frames played since the count last started from nought.
    fn counted(&self) -> u64 {
        let join = self.joins.iter().flatten().copied().filter(|&j| j < self.head).max().unwrap_or(0);
        self.head - self.offset.max(join)
    }

    fn held_bytes(&self) -> usize {
        self.held.iter().map(|h| h.0).sum()
    }

    /// Advances a self-running track to `now_ns`, counting dry frames; true when it asks for more.
    fn sync(&mut self, now_ns: i64) -> bool {
        if !self.runs {
            return false;
        }
        let last = self.synced_ns.replace(now_ns).unwrap_or(now_ns);
        if !self.open || !self.playing || self.torn {
            self.owed = 0.0;
            return false;
        }
        let due = (now_ns - last).max(0) as f64 * 44_100.0 / 1e9 + self.owed;
        let frames = due as u64;
        self.owed = due - frames as f64;
        let played = self.play_frames(frames);
        // Ran dry before the last end of stream.
        if played < frames && self.ended_at != Some(self.written) {
            self.starved += frames - played;
        }
        if self.armed && !self.stalled && !self.unheard && self.held_bytes() < self.capacity / 2 {
            self.armed = false;
            self.requested = true;
            self.requests += 1;
            return true;
        }
        false
    }

    /// [`Chip::sync`] to the clock from the engine's calls.
    fn sync_now(&mut self) {
        let Some(now) = self.clock.as_ref().map(Virtual::now_ns) else { return };
        if self.sync(now) {
            self.wake();
        }
    }

    /// Wakes the engine, as the platform does.
    fn wake(&self) {
        match (&self.clock, &self.engine) {
            (Some(c), _) => c.woke_engine(),
            (None, Some(t)) => t.unpark(),
            (None, None) => {}
        }
    }
}

impl Fake {
    fn new(support: &[(Coding, Support)]) -> Fake {
        let f = Fake::default();
        f.0.lock().support = support.to_vec();
        f
    }

    /// Plays `frames` and wakes the engine.
    fn advance(&self, frames: u64) {
        self.play_on(frames, true);
    }

    /// Plays `frames` without waking the engine.
    fn advance_quietly(&self, frames: u64) {
        self.play_on(frames, false);
    }

    fn play_on(&self, frames: u64, wake: bool) {
        let mut c = self.0.lock();
        c.play_frames(frames);
        if wake {
            c.wake();
        }
    }

    /// A Galaxy S22's offload track: 64 KB granted, self-running, asks below half, head stuck at zero,
    /// true timestamps.
    fn phone(&self, stamps: bool, head_stuck: bool) {
        let mut c = self.0.lock();
        c.runs = true;
        c.pace = Some(1.0);
        c.grant = Some(64 * 1024);
        c.stamps = stamps;
        c.head_stuck = head_stuck;
    }

    /// Galaxy S22 timestamps (perf10): 10, 6, 5, 4, 4, 6 frames at a track start, then 160 ms ahead until
    /// the true count passes; about a third of readings step back 1-80 frames; the first two after a
    /// flush are stale.
    fn jittery(&self) {
        let mut c = self.0.lock();
        c.jittery = true;
        c.seed = 0x9e37_79b9_7f4a_7c15;
        c.start_script(None);
    }

    fn starved_ms(&self) -> u64 {
        self.0.lock().starved * 1000 / 44_100
    }

    fn tear_down(&self) {
        let mut c = self.0.lock();
        c.torn = true;
        c.wake();
    }

    fn calls(&self) -> Vec<Call> {
        self.0.lock().calls.iter().filter(|c| !matches!(c, Call::Volume(_))).cloned().collect()
    }

    fn written(&self) -> u64 {
        self.0.lock().written
    }

    /// Queues head readings before the true count.
    fn read_as(&self, readings: &[Option<u64>]) {
        let mut c = self.0.lock();
        c.readings.extend(readings.iter().copied());
        c.wake();
    }

    /// Counts from nought again at every gapless join, as Android's offloaded AudioTrack does.
    fn restart_counts_at_joins(&self) {
        self.0.lock().joins = Some(Vec::new());
    }

    /// Restarts the count from zero here.
    fn count_again(&self) {
        let mut c = self.0.lock();
        c.offset = c.head;
    }

    fn pace(&self, pace: Option<f64>) {
        self.0.lock().pace = pace;
    }

    fn notes(&self) -> Vec<String> {
        self.0.lock().notes.clone()
    }
}

impl OffloadOutput for Fake {
    fn supports(&mut self, coded: Coded) -> Support {
        self.0.lock().support.iter().find(|(c, _)| *c == coded.coding).map_or(Support::No, |s| s.1)
    }

    fn open(&mut self, coded: Coded, bytes: usize) -> Result<usize, String> {
        let mut c = self.0.lock();
        c.calls.push(Call::Open(coded));
        let bytes = c.grant.unwrap_or(bytes);
        c.capacity = bytes * c.takes.max(1) + c.dsp;
        c.armed = true;
        c.requested = false;
        c.held.clear();
        c.written = 0;
        c.head = 0;
        c.offset = 0;
        c.ended_at = None;
        c.torn = false;
        c.open = true;
        c.playing = false;
        c.engine = Some(std::thread::current());
        c.start_script(None);
        Ok(bytes)
    }

    fn write(&mut self, data: &[u8], frames: u64) -> Result<usize, i32> {
        let mut c = self.0.lock();
        c.sync_now();
        if c.torn || c.dead {
            return Err(-6);
        }
        let held: usize = c.held.iter().map(|h| h.0).sum();
        let n = data.len().min(c.capacity.saturating_sub(held));
        if n > 0 {
            let f = if n == data.len() { frames } else { (frames as u128 * n as u128 / data.len() as u128) as u64 };
            c.held.push_back((n, f));
            c.written += f;
            c.calls.push(Call::Write(n, f));
            c.bytes.extend_from_slice(&data[..n]);
        }
        if c.held_bytes() >= c.capacity / 2 {
            c.armed = true;
        }
        Ok(n)
    }

    fn delay_padding(&mut self, delay: u32, padding: u32) {
        self.0.lock().calls.push(Call::DelayPadding(delay, padding));
    }

    fn end_of_stream(&mut self) -> bool {
        let mut c = self.0.lock();
        if !c.playing {
            return false;
        }
        if c.refuse_eos > 0 {
            c.refuse_eos -= 1;
            return false;
        }
        c.calls.push(Call::EndOfStream);
        c.ended_at = Some(c.written);
        let written = c.written;
        if let Some(joins) = c.joins.as_mut() {
            joins.push(written);
        }
        c.stale_presented = false;
        true
    }

    fn play(&mut self) {
        let mut c = self.0.lock();
        c.sync_now();
        c.calls.push(Call::Play);
        c.playing = true;
    }

    fn pause(&mut self) {
        let mut c = self.0.lock();
        c.sync_now();
        c.calls.push(Call::Pause);
        c.playing = false;
    }

    fn flush(&mut self) {
        let mut c = self.0.lock();
        c.calls.push(Call::Flush);
        let stale = c.head - c.offset;
        c.start_script(Some(stale));
        c.flushes += 1;
        c.held.clear();
        c.written = 0;
        c.head = 0;
        c.offset = 0;
        c.ended_at = None;
    }

    fn set_volume(&mut self, volume: f32) {
        self.0.lock().calls.push(Call::Volume(volume));
    }

    fn head(&mut self) -> Option<u64> {
        let mut c = self.0.lock();
        c.sync_now();
        match c.readings.pop_front() {
            Some(r) => r,
            None if c.frozen_head.is_some() => c.frozen_head,
            None if c.head_stuck => Some(0),
            None => Some(c.counted()),
        }
    }

    fn timestamp(&mut self) -> Option<u64> {
        let mut c = self.0.lock();
        c.sync_now();
        if let Some(f) = c.frozen_stamp {
            return Some(f);
        }
        if let Some((v, h0)) = c.stale_stamp {
            return Some(v + (c.head - h0));
        }
        if c.jittery {
            return Some(c.jittery_stamp());
        }
        c.stamps.then(|| c.counted())
    }

    fn timestamp_anchor(&self) -> Option<u64> {
        self.0.lock().stale_stamp.map(|(frames, _)| frames)
    }

    fn data_requested(&mut self) -> bool {
        let mut c = self.0.lock();
        c.sync_now();
        std::mem::take(&mut c.requested)
    }

    fn presented(&mut self) -> bool {
        let c = self.0.lock();
        c.stale_presented || c.ended_at.is_some_and(|e| c.head >= e)
    }

    fn note(&mut self, what: &str) {
        self.0.lock().notes.push(what.to_string());
    }

    fn restarts_at_joins(&self) -> bool {
        self.0.lock().joins.is_some()
    }

    fn pace(&self) -> f64 {
        self.0.lock().pace.unwrap_or(1e6)
    }

    fn torn_down(&mut self) -> bool {
        self.0.lock().torn
    }

    fn close(&mut self) {
        let mut c = self.0.lock();
        c.calls.push(Call::Close);
        c.open = false;
        c.playing = false;
    }
}

/// A song that has not opened, as a radio station that does not answer, has no format: not that of the song
/// it took the place of, wherever that was in its queue.
#[test]
fn a_song_that_never_opens_shows_no_format() {
    let d = dir();
    let (a, b) = (mp3(&d, "a", 5, 440), mp3(&d, "b", 5, 660));
    for at in [0, 1] {
        let server = Arc::new(Server::default());
        serve(&server, &[("a", &a), ("b", &b)]);
        server.down.lock().push("x".into());
        let songs = ["a", "b", "x"].map(|id| (id.to_string(), "mp3".to_string(), 5_000)).to_vec();
        let rig = Rig::new(server, songs, app(), None, Settings::default());
        rig.queue.0.lock().set(["a", "b"].map(ItemKey::own).to_vec(), Some(0), false, 0);
        rig.engine.queue_changed();
        rig.engine.play_at(at, 0);
        let was = ItemKey::own(["a", "b"][at]);
        assert!(rig.wait(5, |r| r.engine.file_quality_of(&was).is_some()), "{:?}", rig.engine.status());
        rig.queue.0.lock().set(vec![ItemKey::own("x")], Some(0), false, 0);
        rig.engine.queue_changed();
        rig.engine.play_at(0, 0);
        let x = ItemKey::own("x");
        assert!(rig.wait(5, |r| r.engine.status().id.as_ref() == Some(&x)), "{:?}", rig.engine.status());
        assert_eq!(rig.engine.file_quality_of(&x), None, "after song {at}");
        rig.run(200);
        assert_eq!(rig.engine.file_quality_of(&x), None, "after song {at}, later");
        rig.engine.stop();
    }
}

/// The client edits the queue, then tells the engine: until told, the engine plays on in the list it knew.
#[test]
fn an_untold_edit_leaves_the_known_list() {
    let d = dir();
    let (a, b, c, x) = (mp3(&d, "a", 5, 440), mp3(&d, "b", 5, 660), mp3(&d, "c", 5, 330), mp3(&d, "x", 5, 550));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b), ("c", &c), ("x", &x)]);
    // x is a song the library knows; the queue starts as a, b, c.
    let songs = ["a", "b", "c", "x"].map(|id| (id.to_string(), "mp3".to_string(), 5_000)).to_vec();
    let rig = Rig::new(server, songs, app(), None, Settings::default());
    rig.queue.0.lock().set(["a", "b", "c"].map(ItemKey::own).to_vec(), Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(1, 0);
    assert!(rig.wait(5, |r| r.heard_song("b")), "{:?}", rig.events.lock());
    rig.queue.0.lock().set(vec![ItemKey::own("x")], Some(0), false, 0);
    assert!(rig.wait(5, |r| r.heard_song("c")), "{:?}", rig.events.lock());
    rig.engine.queue_changed();
    rig.engine.play_at(0, 0);
    assert!(rig.wait(5, |r| r.heard_song("x")), "{:?}", rig.events.lock());
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Error { .. })), "{:?}", rig.events.lock());
    rig.engine.stop();
}

// ---- the rig ----

struct Rig {
    engine: Engine,
    time: Stepper<Pull>,
    card: Card,
    queue: SharedQueue,
    events: Arc<Mutex<Vec<Event>>>,
}

impl Rig {
    fn new(server: Arc<Server>, songs: Vec<(String, String, i64)>, app: impl App + Send + 'static, fake: Option<Fake>, settings: Settings) -> Rig {
        Rig::albums(server, songs, Vec::new(), app, fake, settings)
    }

    /// [`Rig::new`] with album memberships (id, album, track).
    fn albums(server: Arc<Server>, songs: Vec<(String, String, i64)>, albums: Vec<(String, String, i32)>, app: impl App + Send + 'static, fake: Option<Fake>, settings: Settings) -> Rig {
        Rig::on(server, songs, albums, app, fake, Config { memory_mb: 256, settings, ..Config::default() })
    }

    /// [`Rig::albums`] with the engine's whole config.
    fn on(server: Arc<Server>, songs: Vec<(String, String, i64)>, albums: Vec<(String, String, i32)>, app: impl App + Send + 'static, fake: Option<Fake>, config: Config) -> Rig {
        let queue = SharedQueue::default();
        queue.0.lock().set(songs.iter().map(|s| s.0.clone()).map(ItemKey::own).collect(), Some(0), false, 0);
        let card = Card::new();
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let clock = Virtual::default();
        *server.clock.lock() = Some(clock.clone());
        if let Some(f) = &fake {
            f.0.lock().clock = Some(clock.clone());
            card.pull.lock().chip = Some(f.clone());
        }
        let offload = fake.map(|f| Box::new(f) as Box<dyn OffloadOutput>);
        let engine = Engine::start_on(Songs(server, songs, albums), app, queue.clone(), Box::new(card.clone()), offload, config, clock.clone(), move |e| seen.lock().push(e));
        engine.queue_changed();
        Rig { engine, time: Stepper::new(clock, card.pull.clone()), card, queue, events }
    }

    /// Runs until `done`, at most `secs` times 20 of clock time.
    fn wait(&self, secs: u64, mut done: impl FnMut(&Rig) -> bool) -> bool {
        self.time.until(Duration::from_secs(secs * 20), || done(self))
    }

    /// Runs for `ms`.
    fn run(&self, ms: u64) {
        self.time.run(Duration::from_millis(ms));
    }

    fn now_ms(&self) -> i64 {
        self.time.clock.now_ns() / 1_000_000
    }

    fn heard_song(&self, id: &str) -> bool {
        self.events.lock().iter().any(|e| matches!(e, Event::Song { id: i, .. } if i.id == id))
    }
}

fn app() -> sim::App {
    let mut a = sim::App::new();
    a.prefs = sim::prefs_off();
    a
}

/// [`app`] shared so a test can read the engine's log.
#[derive(Clone)]
struct Logged(Arc<Mutex<sim::App>>);

impl Logged {
    fn new() -> Logged {
        Logged(Arc::new(Mutex::new(app())))
    }

    fn log(&self) -> Vec<String> {
        self.0.lock().log.clone()
    }
}

impl Host for Logged {
    fn plan_for(&mut self, id_key: &ItemKey, seq: u64) -> Option<Plan> {
        let id = id_key.id.as_str();
        self.0.lock().plan_for(&ItemKey::own(id), seq)
    }
    fn wants_analysis(&mut self, id_key: &ItemKey) -> Option<u64> {
        let id = id_key.id.as_str();
        self.0.lock().wants_analysis(&ItemKey::own(id))
    }
    fn analysed(&mut self, id_key: &ItemKey, a: Analyzer, channels: usize, frames: u64, rate: u32) {
        let id = id_key.id.as_str();
        self.0.lock().analysed(&ItemKey::own(id), a, channels, frames, rate)
    }
    fn log(&mut self, message: &str) {
        self.0.lock().log(message)
    }
    fn now_ms(&self) -> i64 {
        self.0.lock().now_ms()
    }
}

impl App for Logged {
    fn clock(&mut self, now_ms: i64) {
        self.0.lock().clock(now_ms)
    }
    fn auto_mix(&self) -> bool {
        self.0.lock().auto_mix()
    }
    fn window<S: nori_player::pipeline::Songs>(&mut self, songs: &S, ids: &[ItemKey], seqs: &[u64], shuffling: bool) {
        self.0.lock().window(songs, ids, seqs, shuffling)
    }
    fn measure_ahead<S: nori_player::pipeline::Songs>(&mut self, songs: &mut S, ids: &[ItemKey]) {
        self.0.lock().measure_ahead(songs, ids)
    }
    fn transitions_off(&mut self, off: bool) {
        self.0.lock().transitions_off(off)
    }
    fn gain(&mut self, list: &nori_player::playlist::Playlist, index: usize) -> f32 {
        self.0.lock().gain(list, index)
    }
}

fn offload() -> Settings {
    Settings { offload: true, ..Settings::default() }
}

/// Rising zero crossings of the left channel in a stereo recording.
fn left_cycles(samples: &[f32]) -> usize {
    samples.windows(3).step_by(2).filter(|w| w[0] <= 0.0 && w[2] > 0.0).count()
}

fn serve(server: &Server, files: &[(&str, &[u8])]) {
    for (id, f) in files {
        server.files.lock().push((id.to_string(), Arc::new(f.to_vec())));
    }
}

const MP3_ONLY: &[(Coding, Support)] = &[(Coding::Mp3, Support::Gapless)];

/// Offload tracks opened.
fn opens(fake: &Fake) -> usize {
    fake.calls().iter().filter(|c| matches!(c, Call::Open(_))).count()
}

/// Calls on the last opened offload track.
fn after_last_open(calls: &[Call]) -> Vec<&Call> {
    let from = calls.iter().rposition(|c| matches!(c, Call::Open(_))).unwrap_or(0);
    calls[from..].iter().collect()
}

#[test]
fn offload_hands_the_download_to_the_cpu_without_retrying_the_server() {
    let dir = dir();
    let local = dir.join("saved.opus");
    std::fs::write(&local, include_bytes!("../../player/testdata/tone440.opus")).unwrap();
    let server = Arc::new(Server::default());
    *server.download.lock() = Some(local);
    server.down.lock().push("a".into());
    let mut app = app();
    app.gains.insert("a".into(), 1.5);
    let songs = vec![("a".into(), "flac".into(), 1_000)];
    let rig = Rig::new(server.clone(), songs, app, Some(Fake::new(MP3_ONLY)), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(5, |r| !r.card.heard.lock().is_empty()), "{:?}", rig.events.lock());
    assert_eq!(server.asked("a"), 1, "the packet reader already selected the saved copy");
    assert!(!rig.engine.status().offloaded());
}

#[test]
fn next_reader_rechecks_the_download_before_output() {
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 12, 440);
    let wifi = mp3_320(&d, "wifi", 12, 550);
    let local = mp3(&d, "local", 12, 660);
    let path = d.join("local.mp3");
    std::fs::write(&path, &local).unwrap();
    for chip in [false, true] {
        let server = Arc::new(Server::default());
        serve(&server, &[("a", &a), ("b", &wifi)]);
        *server.switch.lock() = Some((path.clone(), false));
        let songs = vec![("a".into(), "mp3".into(), 12_000), ("b".into(), "mp3".into(), 12_000)];
        let fake = Fake::new(MP3_ONLY);
        let rig = Rig::new(server, songs, app(), chip.then(|| fake.clone()), offload());
        rig.engine.play_at(0, 0);
        if chip {
            assert!(rig.wait(5, |_| fake.written() == 24 * 44_100), "{:?}", fake.calls());
            fake.advance(12 * 44_100 + 100);
        }
        assert!(rig.wait(5, |r| r.heard_song("b")), "{:?}", rig.events.lock());
        assert_eq!(rig.engine.status().offloaded(), chip);
        let quality = rig.engine.file_quality_of(&ItemKey::own("b")).unwrap();
        assert_eq!(quality.size as usize, local.len(), "offload={chip}: {quality:?}");
    }
}

// ---- offload ----

/// Probing a song for the chip and prefetching while it plays both open real streams.
#[cfg(feature = "core")]
#[test]
fn offload_never_requests_a_skipped_provider_song() {
    let Some(d) = encoder() else { return };
    let (core, _client) = common::own_core(&d, |p| p.skip_explicit = true);
    let ids = ["a", "ext-skip", "b"];
    core.session.register(vec![nori_core::Song { id: ids[1].into(), explicit_status: nori_core::ExplicitStatus::Explicit, ..Default::default() }]);
    let b = mp3(&d, "b", 10, 660);
    // The short FLAC fits in one CPU burst. The edit needs a longer song so the
    // engine can arm the handover before we remove the preceding entry.
    for (on_cpu, edit, seconds) in [(false, false, 10), (true, false, 2), (true, false, 10), (true, true, 12)] {
        let mut queue = ids.map(ItemKey::own).to_vec();
        if edit {
            queue.insert(0, ItemKey::own("x"));
        }
        core.session.set(queue, Some(u32::from(edit)), false, None);
        let server = Arc::new(Server::default());
        let a = if on_cpu { flac(&d, "a", seconds, 440) } else { mp3(&d, "a", seconds, 440) };
        serve(&server, &[("a", &a), ("ext-skip", &b), ("b", &b)]);
        let songs = ids.map(|id| {
            let suffix = if on_cpu && id == "a" { "flac" } else { "mp3" };
            let ms = if id == "a" { i64::from(seconds) * 1_000 } else { 10_000 };
            (id.into(), suffix.into(), ms)
        }).to_vec();
        let (clock, card, chip) = (Virtual::default(), Card::new(), Fake::new(MP3_ONLY));
        chip.phone(true, false);
        chip.0.lock().clock = Some(clock.clone());
        card.pull.lock().chip = Some(chip.clone());
        *server.clock.lock() = Some(clock.clone());
        let config = Config { settings: offload(), ..Config::default() };
        let app = Logged::new();
        let engine = Engine::start_on(Songs(server.clone(), songs, vec![]), app.clone(), nori_engine::core::CoreQueue(core.session.clone()), Box::new(card.clone()), Some(Box::new(chip.clone())), config, clock.clone(), |_| {});
        let time = Stepper::new(clock, card.pull.clone());
        engine.queue_changed();
        engine.play_at(usize::from(edit), 0);
        if edit {
            // Moving a while the CPU is waiting to hand b to the chip must not turn that stop into a sleep timer.
            assert!(time.until(Duration::from_secs(5), || app.log().iter().any(|s| s.contains("offload takes over at the next song"))), "{:?}", app.log());
            core.session.remove(0, 1);
            engine.queue_changed();
        }
        assert!(time.until(Duration::from_secs(25), || {
            engine.status_with(|s| s.index == Some(2) && s.position_ms > 1_000 && s.offloaded())
        }), "cpu {on_cpu}, edit {edit}, {seconds} s: {:?}, {:?}", engine.status(), app.log());
        assert!(chip.0.lock().played > 0);
        if on_cpu {
            // Allow the switch fade, but not a whole extra second waiting for a timer.
            let frames = card.heard.lock().len() / 2;
            assert!(frames.abs_diff(seconds as usize * 44_100) < 44_100 / 2, "{seconds} s FLAC, {frames} frames on CPU, {:?}", app.log());
        }
        // A paused button press walks past the explicit entry even when one song repeats.
        engine.pause();
        assert!(time.until(Duration::from_secs(5), || engine.status().state == State::Paused));
        engine.go_to(0, 0);
        engine.set_repeat(REPEAT_ONE);
        engine.next();
        engine.play();
        assert!(time.until(Duration::from_secs(5), || engine.status().state == State::Playing && engine.status().index == Some(2)));
        assert_eq!(server.asked("ext-skip"), 0, "started on CPU: {on_cpu}, {:?}", server.asked.lock());
    }
}

#[cfg(feature = "core")]
#[test]
fn offload_scrobble_waits_for_the_first_frame() {
    use nori_core::{queue::Session, scrobble::TrackChange, Song};

    let Some(d) = encoder() else { return };
    let server = Arc::new(Server { delay_until_ns: Some(2_000_000_000), ..Default::default() });
    serve(&server, &[("a", &mp3(&d, "a", 20, 440))]);
    let fake = Fake::new(MP3_ONLY);
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 20_000)], app(), Some(fake.clone()), offload());
    let session = Session::default();
    let key = ItemKey::own("a");
    session.register(vec![Song { id: "a".into(), duration: 20, ..Default::default() }]);
    rig.engine.park_at(0, 5_000);
    rig.run(100);
    assert!(rig.heard_song("a"));
    assert!(session.scrobble_track(Some(key.clone()), TrackChange::Moved, false, 0, 1_000, 0).playing.is_none());
    let announcements = || {
        let now = rig.now_ms();
        rig.events.lock().drain(..).filter_map(|e| match e {
            Event::OutputPlaying { playing, credit_ms, .. } => {
                let credit = if playing { credit_ms.max(0) } else { 0 };
                session.scrobble_playing(playing, now - credit, 10_000 + now - credit)?.playing
            }
            _ => None,
        }).map(|song| song.id).collect::<Vec<_>>()
    };
    rig.engine.play();
    rig.run(500);
    // Media3 can already say Playing while the offload path is still opening.
    let s = rig.engine.status();
    assert_eq!((s.state, s.buffering, opens(&fake)), (State::Playing, false, 0));
    assert!(announcements().is_empty());
    rig.engine.pause_now();
    rig.run(500);
    assert!(announcements().is_empty());
    assert!(session.hand_listen(1, &key, rig.now_ms()).is_none());

    rig.engine.play();
    rig.run(1_000);
    assert!(rig.engine.status().offloaded());
    assert!(fake.0.lock().written > 0);
    assert_eq!(fake.0.lock().played, 0, "queued on the chip, still silent");
    assert!(announcements().is_empty());
    rig.engine.pause_now();
    rig.run(100);
    assert!(announcements().is_empty());
    assert!(session.hand_listen(2, &key, rig.now_ms()).is_none());

    // The entire song fits on the chip. No wake from it or a visible seek bar.
    rig.engine.play();
    rig.run(100);
    assert!(announcements().is_empty());
    fake.advance_quietly(4_410);
    rig.run(200);
    assert_eq!(fake.0.lock().played, 4_410);
    assert_eq!(announcements(), ["a"]);
    // 4,410 frames at 44,100 Hz = 100 ms already presented before observation.
    let started = 10_000 + rig.now_ms() - 100;
    rig.engine.pause_now();
    rig.run(100);
    rig.engine.play();
    rig.run(100);
    assert!(announcements().is_empty());
    assert_eq!(session.hand_listen(3, &key, rig.now_ms()).unwrap().started_ms, started);
    rig.engine.stop();
}

/// The entire song fits on the chip. Its play head can stay at zero through the first second.
#[test]
fn offload_scrobble_after_a_slow_chip_start() {
    let Some(d) = encoder() else { return };
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &mp3(&d, "a", 15, 440))]);
    let fake = Fake::new(MP3_ONLY);
    {
        let mut chip = fake.0.lock();
        chip.runs = true;
        chip.stalled = true;
        chip.unheard = true;
        chip.pace = Some(1.0);
    }
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 15_000)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    rig.run(1_050);
    let starts = || rig.events.lock().iter().filter(|e| matches!(e, Event::OutputPlaying { playing: true, .. })).count();
    let credited = || rig.events.lock().iter().find_map(|e| match e {
        Event::OutputPlaying { playing: true, credit_ms, .. } => Some(*credit_ms),
        _ => None,
    }).unwrap_or(0);
    assert_eq!(fake.0.lock().written, 15 * 44_100);
    assert_eq!(fake.0.lock().played, 0);
    assert_eq!(starts(), 0);
    assert!(rig.engine.status().awake, "CPU stays awake during startup first-frame window");

    // No position updates, platform requests or other wakes.
    fake.0.lock().stalled = false;
    rig.run(2_000);
    let started = starts();
    let credit_ms = credited();
    assert!(credit_ms >= 900, "expected pre-observation offload audio credited, got {credit_ms} ms");
    let sleeps = rig.time.clock.sleeps();
    rig.run(10_000);
    let extra = rig.time.clock.sleeps() - sleeps;
    rig.run(5_000);
    assert_eq!(fake.0.lock().requests, 0);
    let played = fake.0.lock().played;
    assert!(played > 14 * 44_100, "played {played} frames");
    assert_eq!((started, starts(), extra), (1, 1, 0), "played {played} frames, events {:?}, sleeps {:?}", rig.events.lock(), rig.time.clock.naps());
    rig.engine.stop();
}

#[test]
fn offload_joins_songs_on_one_track() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 20, 440), mp3(&d, "b", 20, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    let mut app = app();
    app.gains.insert("b".into(), 0.5);
    let songs = vec![("a".into(), "mp3".into(), 20_000), ("b".into(), "mp3".into(), 20_000)];
    let rig = Rig::new(server, songs, app, Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    // Both songs fit the track: written at once, closed by the end of the queue.
    assert!(rig.wait(10, |_| fake.calls().iter().filter(|c| **c == Call::EndOfStream).count() == 2), "{:?}", fake.calls());
    let calls = fake.calls();
    let opens: Vec<&Call> = calls.iter().filter(|c| matches!(c, Call::Open(_))).collect();
    assert_eq!(opens.len(), 1, "one track for both: {calls:?}");
    assert!(matches!(opens[0], Call::Open(Coded { coding: Coding::Mp3, rate: 44_100, channels: 2, .. })));
    // Delay and padding before each song, end of stream between.
    let marks: Vec<&Call> = calls.iter().filter(|c| matches!(c, Call::DelayPadding(..) | Call::EndOfStream)).collect();
    assert_eq!(marks.len(), 4, "{marks:?}");
    let (Call::DelayPadding(d1, p1), Call::EndOfStream, Call::DelayPadding(d2, p2), Call::EndOfStream) = (marks[0], marks[1], marks[2], marks[3]) else { panic!("{marks:?}") };
    // LAME's delay (576) and padding, as media3 passes them.
    assert_eq!((*d1, *d2), (576, 576), "the LAME tag's delay");
    assert!(*p1 > 0 && *p2 > 0);
    let frames = fake.written();
    assert_eq!(frames, 2 * 20 * 44_100, "the music, delay and padding cut: {frames}");
    // The second song is said, at its own volume.
    fake.advance(20 * 44_100 + 100);
    assert!(rig.wait(5, |r| r.heard_song("b")), "{:?}", rig.events.lock());
    assert!(rig.wait(5, |_| fake.0.lock().calls.contains(&Call::Volume(0.5))), "b plays at its ReplayGain volume");
    assert!(rig.engine.status().offloaded());
    let at = rig.engine.status().position_ms;
    assert!((0..100).contains(&at), "at the start of b: {at}");
    fake.advance(20 * 44_100);
    assert!(rig.wait(5, |r| r.events.lock().contains(&Event::State(State::Ended))), "{:?}", rig.events.lock());
    assert!(rig.card.opened.lock().is_empty(), "the CPU's output was never opened");
    rig.engine.stop();
}

#[test]
fn torn_down_track_hands_to_cpu() {
    check_torn_down_track(REPEAT_ALL);
}

#[test]
fn repeat_one_retries_offload_after_tear_down() {
    check_torn_down_track(REPEAT_ONE);
}

fn check_torn_down_track(repeat: u8) {
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 20, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(MP3_ONLY);
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 20_000)], app(), Some(fake.clone()), offload());
    if repeat == REPEAT_ONE {
        rig.engine.set_repeat(repeat);
    }
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.written() > 0));
    fake.advance(5 * 44_100);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= 4_900), "{:?}", rig.engine.status());
    fake.tear_down();
    assert!(rig.wait(10, |r| r.card.heard.lock().len() > 44_100), "the CPU took over");
    assert!(fake.calls().contains(&Call::Close), "the torn track was let go");
    let s = rig.engine.status();
    assert!(!s.offloaded() && s.position_ms >= 5_000, "{s:?}");

    // One tear-down still allows offload when this single-song queue wraps.
    if repeat == REPEAT_ALL {
        rig.engine.set_repeat(repeat);
    }
    assert!(rig.time.until(Duration::from_secs(20), || rig.engine.status().offloaded() && fake.written() > 0), "{:?}", rig.engine.status());
    let heard = rig.card.heard.lock().len() / 2;
    assert!(heard.abs_diff(15 * 44_100) < 44_100 / 2, "the CPU finished the interrupted pass: {heard} frames");
    assert_eq!(opens(&fake), 2, "the chip takes the next pass");
    rig.engine.stop();
}

/// Offload is wanted again while the CPU plays: it keeps the song, which goes on offloaded after a pause.
fn back_on_the_chip(rig: &Rig) {
    rig.run(1_000);
    assert!(!rig.engine.status().offloaded(), "the CPU keeps the song: {:?}", rig.engine.status());
    rig.engine.pause();
    assert!(rig.wait(5, |r| r.engine.status().state == State::Paused));
    rig.engine.play();
    assert!(rig.wait(10, |r| r.engine.status().offloaded()), "back on the chip: {:?}", rig.engine.status().pcm_why);
}

#[test]
fn offload_follows_settings_both_ways() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 120, 440), mp3(&d, "b", 60, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    let songs = vec![("a".into(), "mp3".into(), 120_000), ("b".into(), "mp3".into(), 60_000)];
    // Offload on with the equalizer: the CPU plays.
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), Settings { sound: eq.clone(), ..offload() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.card.heard.lock().len() > 2 * 44_100), "the CPU plays a");
    // The position from what the card played.
    let (before, asked) = ((rig.card.heard.lock().len() / 2) as i64 * 1000 / 44_100, rig.now_ms());
    rig.engine.set_settings(offload());
    // The CPU plays on till a pause.
    back_on_the_chip(&rig);
    let s = rig.engine.status();
    // The offload track starts at the packet the position lands in (a few frames early for the
    // decoder's reservoir).
    let moved = rig.now_ms() - asked + 500;
    assert!(s.index == Some(0) && s.position_ms >= before - 200 && s.position_ms <= before + moved, "a from where it was ({before} ms): {s:?}");
    let calls = fake.calls();
    assert!(matches!(calls.iter().find(|c| matches!(c, Call::DelayPadding(..))), Some(Call::DelayPadding(0, _))), "a from part way in, no delay to cut: {calls:?}");
    // Equalizer on: off offload at once.
    let at = s.position_ms;
    fake.advance(10 * 44_100);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= at + 9_900));
    let heard = rig.card.heard.lock().len();
    rig.engine.set_settings(Settings { sound: eq, ..offload() });
    assert!(rig.wait(10, |r| r.card.heard.lock().len() > heard + 44_100), "the CPU plays a on");
    assert!(fake.calls().contains(&Call::Close));
    assert!(rig.wait(5, |r| !r.engine.status().offloaded()), "the status follows once the burst is in");
    // The CPU resumes where the offload track was.
    let s = rig.engine.status();
    assert!(s.index == Some(0) && s.position_ms >= at + 9_990, "{s:?}");
    rig.engine.stop();
}

/// Offload allowed while a pause fades out on the CPU: the fade is heard to its end, and the pause holds.
#[test]
fn offload_allowed_while_a_pause_fades_keeps_the_fade() {
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 60, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(MP3_ONLY);
    let songs = vec![("a".into(), "mp3".into(), 60_000)];
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
    let fading = Settings { fade_ms: 2_000, ..offload() };
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), Settings { sound: eq, ..fading.clone() });
    let secs = |r: &Rig| r.card.opened.lock().last().map_or(0.0, |f| r.card.heard.lock().len() as f64 / f.channels as f64 / f.rate as f64);
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| secs(r) > 4.0), "the CPU plays a");
    rig.engine.pause();
    rig.run(200);
    let heard = secs(&rig);
    rig.engine.set_settings(fading);
    rig.run(4_000);
    let more = secs(&rig) - heard;
    assert!(more > 1.5, "the fade plays out: {more:.2} s more of it");
    assert_eq!(rig.engine.status().state, State::Paused);
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. })), "{:?}", rig.events.lock());
}

#[test]
fn cpu_song_between_offloaded() {
    let Some(d) = encoder() else { return };
    let (a, b, c) = (mp3(&d, "a", 10, 440), flac(&d, "b", 30, 550), mp3(&d, "c", 10, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b), ("c", &c)]);
    let fake = Fake::new(MP3_ONLY);
    let songs = vec![("a".into(), "mp3".into(), 10_000), ("b".into(), "flac".into(), 30_000), ("c".into(), "mp3".into(), 10_000)];
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.calls().contains(&Call::EndOfStream)), "{:?}", fake.calls());
    assert_eq!(fake.calls().iter().filter(|c| matches!(c, Call::DelayPadding(..))).count(), 1, "the FLAC song is not written to the chip");
    // The FLAC song on the CPU.
    fake.advance(10 * 44_100);
    assert!(rig.wait(10, |r| r.heard_song("b") && !r.card.heard.lock().is_empty()), "{:?}", rig.events.lock());
    assert!(fake.calls().contains(&Call::Close));
    // Offloaded again for c after b.
    assert!(rig.wait(20, |r| r.heard_song("c")), "{:?}", rig.events.lock());
    assert!(rig.wait(5, |r| r.engine.status().offloaded()), "c is the chip's");
    let heard = rig.card.heard.lock().len() / 2;
    assert!(heard + 44_100 / 2 >= 30 * 44_100, "b whole on the CPU: {heard}");
    rig.engine.stop();

    // Boosted song plays on cpu between.
    let d = dir();
    // At about 0.67 full scale, b crosses the limiter's ceiling only when boosted.
    let b = made(&d, "b", 20, 550, &["-af", "volume=8", "-c:a", "libmp3lame", "-b:a", "128k"], "mp3");
    let (a, c) = (mp3(&d, "a", 10, 440), mp3(&d, "c", 10, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b), ("c", &c)]);
    let fake = Fake::new(MP3_ONLY);
    let app = Logged::new();
    // b is boosted 6 dB (needs samples); c is turned down (a volume can).
    app.0.lock().gains.insert("b".into(), 2.0);
    app.0.lock().gains.insert("c".into(), 0.5);
    let songs = vec![("a".into(), "mp3".into(), 10_000), ("b".into(), "mp3".into(), 20_000), ("c".into(), "mp3".into(), 10_000)];
    let rig = Rig::new(server, songs, app.clone(), Some(fake.clone()), Settings { gain_boost_db: 6.0, ..offload() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.calls().contains(&Call::EndOfStream)), "{:?}", fake.calls());
    assert_eq!(fake.calls().iter().filter(|c| matches!(c, Call::DelayPadding(..))).count(), 1, "b is not written to the chip after a: {:?}", fake.calls());
    fake.advance(10 * 44_100);
    assert!(rig.wait(10, |r| r.heard_song("b") && !r.card.heard.lock().is_empty()), "{:?}", rig.events.lock());
    let log = app.log();
    let why = log.iter().filter_map(|l| l.strip_prefix("playing on the CPU: ")).next().unwrap_or_default();
    assert!(why.contains("ReplayGain turns it up"), "{why}: {log:?}");
    // Offloaded again for c, at its volume.
    assert!(rig.wait(30, |r| r.heard_song("c")), "{:?}", rig.events.lock());
    assert!(rig.wait(5, |r| r.engine.status().offloaded()), "c is the chip's");
    assert!(rig.wait(5, |_| fake.0.lock().calls.contains(&Call::Volume(0.5))), "c at its ReplayGain volume");
    // b louder than the file, under the limiter's ceiling.
    let heard = rig.card.heard.lock().clone();
    let peak = heard.iter().map(|v| (*v as f64).abs()).fold(0.0, f64::max);
    assert!(peak > 0.8 && peak <= 10f64.powf(-1.0 / 20.0) + 1.0 / 32768.0, "boosted and limited: {peak}");
    assert!(heard.len() / 2 + 44_100 / 2 >= 20 * 44_100, "b whole on the CPU: {}", heard.len() / 2);
    rig.engine.stop();
}

#[test]
fn offload_volume_restored() {
    // Regression (0.4.6, "muted mid-track"): after a pause offloaded and a CPU song, the next offloaded song
    // played at the pause's silence.
    let Some(d) = encoder() else { return };
    let (a, b, c) = (mp3(&d, "a", 10, 440), flac(&d, "b", 10, 550), mp3(&d, "c", 10, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b), ("c", &c)]);
    // b is FLAC: the CPU plays it.
    let fake = Fake::new(MP3_ONLY);
    let songs = vec![("a".into(), "mp3".into(), 10_000), ("b".into(), "flac".into(), 10_000), ("c".into(), "mp3".into(), 10_000)];
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), Settings { fade_ms: 300, ..offload() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().offloaded()), "a is the chip's: {:?}", rig.engine.status());
    rig.run(1_200);
    fake.advance(44_100);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= 990), "{:?}", rig.engine.status());
    rig.engine.pause();
    assert!(rig.wait(5, |r| r.engine.status().state == State::Paused));
    rig.run(1_000);
    rig.engine.next();
    rig.engine.play();
    assert!(rig.wait(10, |r| r.heard_song("b") && !r.card.heard.lock().is_empty()), "b on the CPU: {:?}", rig.events.lock());
    assert!(rig.wait(30, |r| r.heard_song("c")), "{:?}", rig.events.lock());
    assert!(rig.wait(5, |r| r.engine.status().offloaded()), "c is the chip's: {:?}", rig.engine.status());
    rig.run(1_000);
    // Volume calls since c's track opened.
    let raw = fake.0.lock().calls.clone();
    let opened = raw.iter().rposition(|c| matches!(c, Call::Open(_))).expect("c's track");
    let volumes: Vec<f32> = raw[opened..].iter().filter_map(|c| if let Call::Volume(v) = c { Some(*v) } else { None }).collect();
    assert!(volumes.last().is_none_or(|v| *v == 1.0), "c is heard at full volume on the chip, not silent: {volumes:?}");
    rig.engine.stop();

    // Regression: after an idle release while paused offloaded, the new track stayed at the pause's silence.
    let d = dir();
    let Some((rig, fake)) = two_on_the_chip(&d, 20) else { return };
    rig.engine.set_settings(Settings { fade_ms: 300, ..offload() });
    rig.run(200);
    rig.engine.pause();
    assert!(rig.wait(5, |r| r.engine.status().state == State::Paused));
    rig.run(6 * 60_000);
    assert!(rig.engine.status().releases > 0, "the track was let go: {:?}", rig.engine.status());
    rig.engine.play();
    assert!(rig.wait(10, |r| r.engine.status().offloaded() && r.engine.status().state == State::Playing), "{:?}", rig.engine.status());
    rig.run(1_000);
    let raw = fake.0.lock().calls.clone();
    let opened = raw.iter().rposition(|c| matches!(c, Call::Open(_))).expect("a track");
    let volumes: Vec<f32> = raw[opened..].iter().filter_map(|c| if let Call::Volume(v) = c { Some(*v) } else { None }).collect();
    assert!(volumes.last().is_none_or(|v| *v == 1.0), "heard at full volume on the new track: {volumes:?} {raw:?}");
    rig.engine.stop();

    // Regression: back on offload after a CPU takeover, the track stayed at the takeover's silence.
    let d = dir();
    let Some((rig, fake)) = two_on_the_chip(&d, 20) else { return };
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
    let heard = rig.card.heard.lock().len();
    rig.engine.set_settings(Settings { sound: eq, ..offload() });
    assert!(rig.wait(10, |r| r.card.heard.lock().len() > heard + 44_100), "the CPU plays a on");
    assert!(rig.wait(5, |r| !r.engine.status().offloaded()));
    rig.engine.set_settings(offload());
    assert!(rig.wait(10, |r| r.engine.status().offloaded()), "back on the chip: {:?}", rig.engine.status().pcm_why);
    rig.run(1_000);
    let raw = fake.0.lock().calls.clone();
    let opened = raw.iter().rposition(|c| matches!(c, Call::Open(_))).expect("a track");
    let volumes: Vec<f32> = raw[opened..].iter().filter_map(|c| if let Call::Volume(v) = c { Some(*v) } else { None }).collect();
    assert!(volumes.last().is_none_or(|v| *v == 1.0), "heard at full volume on the chip again: {volumes:?} {raw:?}");
    rig.engine.stop();
}

#[test]
fn offloaded_song_boosted_moves_to_cpu() {
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 20, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(MP3_ONLY);
    let app = Logged::new();
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 20_000)], app.clone(), Some(fake.clone()), Settings { gain_boost_db: 6.0, ..offload() });
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().offloaded()), "a is the chip's: {:?}", rig.engine.status());
    fake.advance(5 * 44_100);
    // a now wants +6 dB.
    app.0.lock().gains.insert("a".into(), 2.0);
    rig.engine.gain_changed();
    let asked = rig.now_ms();
    assert!(rig.wait(10, |r| !r.engine.status().offloaded()), "the CPU took over: {:?}", rig.engine.status());
    // Regression: the song opened ahead was first looked at a second later.
    assert!(rig.now_ms() - asked <= REMAKE_LEAD_MS + 50, "took over {} ms after", rig.now_ms() - asked);
    assert!(rig.wait(10, |r| r.card.heard.lock().len() > 44_100));
    let s = rig.engine.status();
    assert!(s.position_ms >= 4_000 && s.position_ms < 20_000, "from where the ear was: {s:?}");
    let log = app.log();
    assert!(log.iter().any(|l| l.contains("ReplayGain turns it up")), "{log:?}");
    rig.engine.stop();
}

#[test]
fn offload_provider_position_applies_to_the_first_and_next_stream() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 20, 440), mp3(&d, "b", 20, 660));
    let server = Arc::new(Server { resume_ms: Some(8_000), ..Default::default() });
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    let songs = vec![("a".into(), "mp3".into(), 20_000), ("b".into(), "mp3".into(), 20_000)];
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.calls().iter().filter(|c| **c == Call::EndOfStream).count() == 2));
    // A packet seek can land a little early. Check the duration from the actual
    // landing and move the chip just over the first stream's audible boundary.
    let first = rig.engine.status().position_ms;
    assert!((7900..=8000).contains(&first), "{first}");
    let frames: u64 = fake.calls().iter().take_while(|c| **c != Call::EndOfStream)
        .filter_map(|c| match c { Call::Write(_, frames) => Some(*frames), _ => None }).sum();
    assert!((frames as i64 + first * 44_100 / 1000 - 20 * 44_100).abs() <= 1152, "{frames} frames from {first} ms");
    fake.advance(frames + 100);
    assert!(rig.wait(5, |r| r.heard_song("b")));
    let second = rig.engine.status().position_ms;
    assert!((7900..=8010).contains(&second), "{second}");
    let remaining = (fake.written() - frames) as i64;
    assert!((remaining + second * 44_100 / 1000 - 20 * 44_100).abs() <= 1152, "{remaining} frames from {second} ms");
    rig.engine.seek(0);
    assert!(rig.wait(5, |r| r.events.lock().iter().any(|e| matches!(e, Event::Position { ms: 0, seek: true, .. }))));
    rig.engine.stop();
}

#[test]
fn offload_seek_restarts_at_packet() {
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 30, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(MP3_ONLY);
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 30_000)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    // All written with its end of stream said (the track is stopping).
    assert!(rig.wait(10, |_| fake.calls().contains(&Call::EndOfStream)), "{:?}", fake.calls());
    rig.engine.seek(12_000);
    // So the seek opens a new track rather than flushing, as media3 does.
    assert!(rig.wait(5, |_| opens(&fake) == 2 && fake.written() > 0), "{:?}", fake.calls());
    let calls = fake.calls();
    assert!(!calls.contains(&Call::Flush), "a stopped track is not flushed: {calls:?}");
    let closed = calls.iter().position(|c| *c == Call::Close).expect("the stopped track closed");
    let reopened = calls.iter().rposition(|c| matches!(c, Call::Open(_))).expect("a new track opened");
    assert!(closed < reopened, "{calls:?}");
    let after = after_last_open(&calls);
    assert!(matches!(after.iter().find(|c| matches!(c, Call::DelayPadding(..))), Some(Call::DelayPadding(0, _))), "no delay to cut part way in: {after:?}");
    // The position is the packet the seek landed in; written from there.
    let at = rig.engine.status().position_ms;
    assert!((11_800..=12_000).contains(&at), "{at}");
    let frames = fake.written() as i64;
    assert!((frames + at * 44_100 / 1000 - 30 * 44_100).abs() <= 1152, "{frames} frames from {at} ms");
    rig.engine.stop();
}

#[test]
fn offload_follows_queue_edits() {
    let Some(d) = encoder() else { return };
    let (a, b, c, x) = (mp3(&d, "a", 5, 440), mp3(&d, "b", 5, 550), mp3(&d, "c", 5, 660), mp3(&d, "x", 5, 770));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b), ("c", &c), ("x", &x)]);
    let fake = Fake::new(MP3_ONLY);
    let songs = ["a", "b", "c"].map(|id| (id.to_string(), "mp3".to_string(), 5_000)).to_vec();
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    let delays = |f: &Fake| f.calls().iter().filter(|c| matches!(c, Call::DelayPadding(..))).count();
    assert!(rig.wait(10, |_| delays(&fake) == 3), "all three on the track: {:?}", fake.calls());
    fake.advance(44_100);
    rig.run(100);
    // A song put before them: what is written stays.
    let opened = opens(&fake);
    rig.queue.0.lock().insert(0, vec![ItemKey::own("x")], nori_player::playlist::Hand::No);
    rig.engine.queue_changed();
    rig.run(100);
    assert_eq!(opens(&fake), opened, "no track opened again: {:?}", fake.calls());
    assert!(rig.wait(5, |r| r.engine.status().index == Some(1)), "a is at 1 now: {:?}", rig.engine.status());
    // The song written after a taken out: the track starts again where the ear is, without it.
    rig.queue.0.lock().remove(2, 3);
    rig.engine.queue_changed();
    assert!(rig.wait(5, |_| fake.calls().iter().rposition(|c| matches!(c, Call::Flush | Call::Open(_))).is_some_and(|k| k + 1 < fake.calls().len())), "{:?}", fake.calls());
    for _ in 0..3 {
        fake.advance(5 * 44_100);
        rig.run(100);
    }
    let songs: Vec<String> = rig.events.lock().iter().filter_map(|e| if let Event::Song { id, .. } = e { Some(id.id.clone()) } else { None }).collect();
    assert!(songs.iter().all(|id| id != "b") && songs.iter().any(|id| id == "c"), "b went, c followed a: {songs:?}");
    rig.engine.stop();
}

#[test]
fn a_late_offload_refill_respects_the_sleep_timer_and_an_immediate_pause() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 5, 440), mp3(&d, "b", 3, 660));
    for stop in ["timer", "pause", "natural"] {
        let server = Arc::new(Server::default());
        serve(&server, &[("a", &a), ("b", &b)]);
        let fake = Fake::new(MP3_ONLY);
        let songs = vec![("a".into(), "mp3".into(), 5_000), ("b".into(), "mp3".into(), 3_000)];
        let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
        rig.queue.0.lock().set(vec![ItemKey::own("a")], Some(0), false, 0);
        rig.engine.queue_changed();
        rig.engine.play_at(0, 0);
        if stop == "timer" {
            rig.engine.pause_at_end(true);
        }
        assert!(rig.wait(5, |_| fake.calls().contains(&Call::EndOfStream)));
        let left = if stop == "pause" { 44_100 / 20 } else { 0 };
        if stop == "pause" {
            fake.advance_quietly(fake.written() - left);
            rig.engine.pause_now();
        } else {
            fake.advance(fake.written());
        }
        assert!(rig.wait(5, |r| r.engine.status().state == State::Ended));
        let end = rig.queue.0.lock().seqs()[0];
        let written = fake.written();
        rig.queue.0.lock().insert(1, vec![ItemKey::own("b")], nori_player::playlist::Hand::Auto);
        rig.engine.queue_changed();
        rig.engine.resume_after_refill(end);
        rig.run(2_000);
        if stop != "natural" {
            assert_eq!(rig.engine.status().state, State::Ended);
            assert_eq!(fake.written(), written, "nothing joined the stopped track");
            assert!(!rig.heard_song("b"));
            rig.engine.next();
        }
        assert!(rig.wait(5, |r| r.heard_song("b") && fake.0.lock().playing && fake.written() == 3 * 44_100));
        fake.advance(3 * 44_100);
        assert!(rig.wait(5, |r| r.engine.status().state == State::Ended));
        assert_eq!(fake.0.lock().played, 8 * 44_100 - left);
    }
}

#[test]
fn offload_sleep_timer_survives_a_seek() {
    restart_with_sleep_timer(false);
}

#[test]
fn offload_sleep_timer_survives_idle_release() {
    restart_with_sleep_timer(true);
}

fn restart_with_sleep_timer(pause: bool) {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 10, 440), mp3(&d, "b", 3, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    let songs = vec![("a".into(), "mp3".into(), 10_000), ("b".into(), "mp3".into(), 3_000)];
    let config = Config { settings: offload(), idle_release_ms: 300, ..Config::default() };
    let rig = Rig::on(server, songs, vec![], app(), Some(fake.clone()), config);
    rig.engine.play_at(0, 0);
    rig.engine.pause_at_end(true);
    assert!(rig.wait(5, |_| fake.calls().contains(&Call::EndOfStream)));
    fake.advance(2 * 44_100);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= 1_900));
    if pause {
        rig.engine.pause();
        assert!(rig.wait(5, |r| r.engine.status().releases == 1));
        rig.engine.play();
    } else {
        rig.engine.seek(6_000);
    }
    assert!(rig.wait(5, |_| opens(&fake) == 2 && after_last_open(&fake.calls()).contains(&&Call::EndOfStream)), "{:?}", fake.calls());
    let frames = fake.written();
    let seconds = if pause { 8 } else { 4 };
    assert!(frames.abs_diff(seconds * 44_100) <= 4 * 1152, "only the remaining packets of a: {frames} frames");
    fake.advance(frames);
    assert!(rig.wait(5, |r| r.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. }))));
    let s = rig.engine.status();
    assert_eq!((s.state, s.index, s.position_ms), (State::Paused, Some(1), 0));
    assert!(rig.card.heard.lock().is_empty());
    rig.engine.play();
    assert!(rig.wait(5, |_| fake.written() == 3 * 44_100));
    fake.advance(3 * 44_100);
    assert!(rig.wait(5, |r| r.engine.status().state == State::Ended));
}

#[test]
fn offload_sleep_timer() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 10, 440), mp3(&d, "b", 10, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    let songs = vec![("a".into(), "mp3".into(), 10_000), ("b".into(), "mp3".into(), 10_000)];
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.written() == 20 * 44_100), "both written: {}", fake.written());
    fake.advance(3 * 44_100);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= 2_900));
    rig.engine.pause_at_end(true);
    // b cannot be unwritten: a restarts alone on a new track.
    assert!(rig.wait(5, |_| opens(&fake) == 2 && fake.written() > 0), "{:?}", fake.calls());
    let after_flush = |f: &Fake| after_last_open(&f.calls()).into_iter().filter(|c| matches!(c, Call::EndOfStream | Call::DelayPadding(..))).cloned().collect::<Vec<_>>();
    assert!(rig.wait(5, |_| after_flush(&fake).contains(&Call::EndOfStream)), "{:?}", fake.calls());
    assert_eq!(after_flush(&fake).len(), 2, "a's rest, closed: {:?}", after_flush(&fake));
    let frames = fake.written() as i64;
    // From the packet the position lands in.
    assert!((frames - 7 * 44_100).abs() <= 4 * 1152, "the rest of a only: {frames}");
    fake.advance(frames as u64);
    assert!(rig.wait(5, |r| r.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. }))), "{:?}", rig.events.lock());
    assert!(rig.wait(5, |r| { let s = r.engine.status(); s.state == State::Paused && s.index == Some(1) && s.position_ms == 0 }), "{:?}", rig.engine.status());
    // Stopped by the timer, a seek in b moves the place and plays nothing.
    rig.run(2_000);
    rig.engine.seek(3_000);
    rig.run(2_000);
    let s = rig.engine.status();
    assert!(s.state == State::Paused && s.index == Some(1) && (2_900..=3_100).contains(&s.position_ms), "{s:?}");
    rig.engine.stop();

    // Offload sleep timer follows its song through an edit.
    let d = dir();
    let (a, b) = (mp3(&d, "a", 10, 440), mp3(&d, "b", 10, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    let songs = vec![("a".into(), "mp3".into(), 10_000), ("b".into(), "mp3".into(), 10_000)];
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.written() == 20 * 44_100), "both written: {}", fake.written());
    rig.engine.pause_at_end(true);
    assert!(rig.wait(5, |_| after_last_open(&fake.calls()).contains(&&Call::EndOfStream)), "a alone: {:?}", fake.calls());
    rig.queue.0.lock().insert(0, vec![ItemKey::own("b")], nori_player::playlist::Hand::No);
    rig.engine.queue_changed();
    rig.run(100);
    let written = fake.written();
    fake.advance(written);
    assert!(rig.wait(5, |r| r.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. }))), "{:?}", rig.events.lock());
    assert_eq!(fake.written(), written, "nothing after a: {:?}", fake.calls());
    rig.engine.stop();
}

/// The song heard taken out plays on until the client's jump, as on the CPU: the queue's edit alone
/// starts and says nothing.
#[test]
fn offload_heard_song_taken_out() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 5, 440), mp3(&d, "b", 5, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    let songs = vec![("a".into(), "mp3".into(), 5_000), ("b".into(), "flac".into(), 5_000)];
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
    rig.engine.play_at(1, 0);
    assert!(rig.wait(10, |_| fake.calls().contains(&Call::EndOfStream)), "{:?}", fake.calls());
    fake.advance(44_100);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= 900), "{:?}", rig.engine.status());
    let from = rig.events.lock().len();
    rig.queue.0.lock().remove(1, 2);
    rig.engine.queue_changed();
    rig.time.clock.settle();
    fake.advance(44_100);
    rig.run(200);
    assert_eq!(rig.engine.status().id.map(|k| k.id).as_deref(), Some("b"), "b plays on: {:?}", rig.events.lock());
    assert!(!rig.events.lock()[from..].iter().any(|e| matches!(e, Event::Song { .. })), "{:?}", &rig.events.lock()[from..]);
    // The client's jump to the song now in its place.
    rig.engine.go_to(0, 0);
    assert!(rig.wait(5, |r| r.engine.status().index == Some(0) && r.engine.status().id.map(|k| k.id).as_deref() == Some("a")), "{:?}", rig.engine.status());
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. } | Event::Error { .. })), "{:?}", rig.events.lock());
    rig.engine.stop();
}

/// Offloaded, a new queue says only the song it starts with, the edit taken and played over a while
/// before the start, wherever the song heard went (`engine.rs` `new_queue_says_only_its_first_song`).
#[test]
fn offload_new_queue_says_only_its_first_song() {
    let Some(d) = encoder() else { return };
    let ids = ["a", "b", "c", "d", "e"];
    let tones: Vec<Vec<u8>> = ids.iter().zip([440, 550, 660, 770, 880]).map(|(id, hz)| mp3(&d, id, 5, hz)).collect();
    // The song heard in [a, b, c], the new queue and its start.
    let cases: [(usize, &[&str], usize); 5] = [
        (2, &["c", "d"], 1),
        (0, &["d", "e", "a"], 1),
        (2, &["d", "e", "a"], 0),
        (2, &["d", "e"], 0),
        (0, &["d", "e", "b"], 2),
    ];
    for (heard, new, start) in cases {
        let server = Arc::new(Server::default());
        serve(&server, &ids.iter().zip(&tones).map(|(id, t)| (*id, t.as_slice())).collect::<Vec<_>>());
        let fake = Fake::new(MP3_ONLY);
        let songs = ids.iter().map(|id| (id.to_string(), "mp3".to_string(), 5_000)).collect();
        let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
        rig.queue.0.lock().set(["a", "b", "c"].map(ItemKey::own).to_vec(), Some(heard), false, 0);
        rig.engine.queue_changed();
        rig.engine.play_at(heard, 0);
        assert!(rig.wait(10, |r| { fake.advance(441); r.engine.status().position_ms >= 900 }), "{:?}", rig.engine.status());
        let from = rig.events.lock().len();
        rig.queue.0.lock().set(new.iter().map(|&id| ItemKey::own(id)).collect(), Some(start), false, 0);
        rig.engine.queue_changed();
        rig.time.clock.settle();
        fake.advance(44_100);
        rig.run(500);
        rig.engine.play_at(start, 0);
        let said = |r: &Rig| r.events.lock()[from..].iter().filter_map(|e| if let Event::Song { index, id, .. } = e { Some((*index, id.id.clone())) } else { None }).collect::<Vec<_>>();
        assert!(rig.wait(5, |r| { fake.advance(441); !said(r).is_empty() }), "{:?}", fake.calls());
        fake.advance(44_100);
        rig.run(500);
        assert_eq!(said(&rig), [(start, new[start].to_string())], "{heard} of [a, b, c] heard, {new:?} from {start}");
        rig.engine.stop();
    }
}

/// A platform AAC decoder that decodes 40 units (as silence) and then cannot go on.
struct Breaking(u32);

impl PlatformDecoder for Breaking {
    fn decode(&mut self, _: &[u8], out: &mut Vec<f32>) -> Result<(usize, u32), Fault> {
        self.0 += 1;
        if self.0 > 40 {
            return Err(Fault::Broken);
        }
        out.resize(out.len() + 2 * 2048, 0.0);
        Ok((2, 44_100))
    }
    fn drain(&mut self, _: &mut Vec<f32>) -> Result<(usize, u32), Fault> {
        Ok((2, 44_100))
    }
    fn reset(&mut self) {}
}

/// A song that fails part way, then another: its container damaged, on the CPU and offloaded alike, or
/// its decoder failing (only the CPU decodes it), the song is said to have failed for its audio, with the
/// reason, and the queue skips to the next.
#[test]
fn a_damaged_song_fails_alike_offloaded_or_not() {
    let whole = include_bytes!("../testdata/tone440.webm").to_vec();
    let mut damaged = whole.clone();
    damaged[5417..5421].fill(0xFF);
    let he_aac = include_bytes!("../testdata/he-aac-32k.aac").to_vec();
    let breaking: PlatformAac = |_| Some(Box::new(Breaking(0)));
    let container = "The audio container has invalid or unsupported data";
    let decoder = "The audio decoder could not continue";
    for (a, suffix, offloaded, why) in [(&damaged, "webm", false, container), (&damaged, "webm", true, container), (&he_aac, "aac", false, decoder)] {
        let what = format!("{suffix}, offloaded {offloaded}");
        let server = Arc::new(Server::default());
        serve(&server, &[("a", a), ("b", &whole)]);
        let fake = Fake::new(&[(Coding::Opus, Support::Gapless)]);
        fake.phone(true, false);
        let songs = vec![("a".into(), suffix.into(), 6_000), ("b".into(), "webm".into(), 1_008)];
        let settings = if offloaded { offload() } else { Settings::default() };
        let config = Config { memory_mb: 256, settings, platform: Platform { aac: Some(breaking), later: None }, ..Config::default() };
        let rig = Rig::on(server, songs, Vec::new(), app(), offloaded.then(|| fake.clone()), config);
        rig.engine.play_at(0, 0);
        assert!(rig.time.until(Duration::from_secs(60), || rig.events.lock().contains(&Event::State(State::Ended))), "{what}: {:?} {:?}", rig.engine.status(), rig.events.lock());
        let events = rig.events.lock().clone();
        let failed: Vec<(&str, PlaybackError, &str)> = events.iter().filter_map(|e| if let Event::Error { id, kind, message } = e { Some((id.as_ref().map_or("", |k| k.id.as_str()), *kind, message.as_str())) } else { None }).collect();
        assert_eq!(failed, [("a", PlaybackError::Audio, why)], "{what}: {events:?}");
        assert!(rig.heard_song("b"), "{what}: b after a: {events:?}");
        assert_eq!(fake.calls().iter().any(|c| matches!(c, Call::Open(_))), offloaded, "{what}: {:?}", fake.notes());
        rig.engine.stop();
    }
}

/// The alternate delivers all its bytes and plays a few hundred milliseconds before
/// the damaged block. Only the remainder of the original should follow those frames.
#[test]
fn a_damaged_playback_copy_continues_on_the_original() {
    let mut damaged = include_bytes!("../testdata/tone440.webm").to_vec();
    damaged[5417..5421].fill(0xFF);
    let dir = dir();
    let path = dir.join("copy.webm");
    std::fs::write(&path, &damaged).unwrap();
    let other = Arc::new(Server::default());
    serve(&other, &[("copy", &damaged)]);
    let stream = Source::Url { url: "copy".into(), bytes: other };
    let original = common::wav(48_000, &vec![16_384; 96_000]);
    for (source, offloaded, ms, sleep) in [
        (stream.clone(), false, 0, false),
        (stream.clone(), false, 0, true),
        (stream, true, 0, false),
        (Source::File(vec![path]), false, 100, false),
    ] {
        let copy = Located { source, hint: Some("webm".into()), duration_ms: Some(1000), estimated: false, from_second: None };
        let server = Arc::new(Server { playback_copy: Some(copy), ..Default::default() });
        serve(&server, &[("a", &original)]);
        let fake = Fake::new(&[(Coding::Opus, Support::Gapless)]);
        fake.phone(true, false);
        let settings = if offloaded { offload() } else { Settings::default() };
        let mut songs = vec![("a".into(), "wav".into(), 1000)];
        if sleep {
            songs.push(("b".into(), "wav".into(), 1000));
        }
        let rig = Rig::new(server.clone(), songs, app(), offloaded.then(|| fake.clone()), settings);
        if ms > 0 {
            rig.engine.park_at(0, 0);
            rig.engine.seek(ms);
            rig.engine.play();
        } else {
            rig.engine.play_at(0, 0);
        }
        if sleep {
            assert!(rig.wait(5, |r| !r.card.heard.lock().is_empty()));
            rig.engine.pause_at_end(true);
            assert!(rig.wait(5, |r| {
                let s = r.engine.status();
                s.state == State::Paused && s.index == Some(1) && s.position_ms == 0
            }), "{:?}", rig.events.lock());
        } else {
            assert!(rig.wait(5, |r| r.engine.status().state == State::Ended), "{:?}", rig.events.lock());
        }
        assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Error { .. })));
        assert_eq!(server.asked("a"), 1);
        let heard = rig.card.heard.lock();
        let chip = fake.0.lock().played as usize;
        assert_eq!(chip > 0, offloaded);
        assert!(chip > 0 || left_cycles(&heard[..9_600]) > 10, "the alternate played first");
        assert!(heard.ends_with(&[0.5; 9_600]), "the original finished the song");
        let frames = chip + heard.len() / 2;
        assert!(frames.abs_diff(48_000 - ms as usize * 48) <= 48, "heard {frames} frames from {ms} ms");
        drop(heard);
        rig.engine.stop();
    }
}

#[test]
fn offload_opus_in_ogg_pages() {
    let Some(d) = encoder() else { return };
    let a = made(&d, "a", 3, 440, &["-c:a", "libopus", "-b:a", "96k"], "opus");
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(&[(Coding::Opus, Support::Gapless)]);
    let rig = Rig::new(server, vec![("a".into(), "opus".into(), 3_000)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.calls().contains(&Call::EndOfStream)), "{:?}", fake.calls());
    assert!(matches!(fake.calls()[0], Call::Open(Coded { coding: Coding::Opus, rate: 48_000, channels: 2 })));
    let bytes = fake.0.lock().bytes.clone();
    // OpusHead, OpusTags, then one packet per page with its granule.
    let mut at = 0;
    let mut pages = Vec::new();
    while at < bytes.len() {
        assert_eq!(&bytes[at..at + 4], b"OggS", "a page at {at}");
        let segments = bytes[at + 26] as usize;
        let body: usize = bytes[at + 27..at + 27 + segments].iter().map(|&s| s as usize).sum();
        let granule = u64::from_le_bytes(bytes[at + 6..at + 14].try_into().unwrap());
        let start = at + 27 + segments;
        pages.push((granule, bytes[start..start + body].to_vec()));
        at = start + body;
    }
    assert!(pages[0].1.starts_with(b"OpusHead") && pages[1].1.starts_with(b"OpusTags"));
    assert!(pages[2..].windows(2).all(|w| w[1].0 > w[0].0), "the stamps only grow");
    // Three seconds plus the pre-skip (told in the header).
    let last = pages.last().unwrap().0;
    let skip = u16::from_le_bytes([pages[0].1[10], pages[0].1[11]]) as u64;
    assert!(last >= 3 * 48_000 + skip && last < 3 * 48_000 + skip + 960 * 3, "{last}");
    assert_eq!(fake.written(), 3 * 48_000, "the frames heard, pre-skip and padding cut");
    rig.engine.stop();
}

/// An MP4's track length in frames of `rate`, priming and padding included: its `mdhd` duration.
fn track_frames(m4a: &[u8], rate: u64) -> u64 {
    let mdhd = mp4_box(m4a, &[b"moov", b"trak", b"mdia", b"mdhd"]);
    let be = |at: usize, n: usize| mdhd[at..at + n].iter().fold(0u64, |v, &b| v << 8 | b as u64);
    let (timescale, duration) = match mdhd[0] {
        0 => (be(12, 4), be(16, 4)),
        _ => (be(20, 4), be(24, 8)),
    };
    duration * rate / timescale
}

/// The body of the box at `path` in `mp4`, each name one level further in; the first of that name.
fn mp4_box<'a>(mut mp4: &'a [u8], path: &[&[u8; 4]]) -> &'a [u8] {
    for name in path {
        loop {
            assert!(mp4.len() >= 8, "a {} box", String::from_utf8_lossy(&name[..]));
            let size = u32::from_be_bytes(mp4[..4].try_into().unwrap()) as usize;
            let (head, size) = match size {
                0 => (8, mp4.len()),
                1 => (16, u64::from_be_bytes(mp4[8..16].try_into().unwrap()) as usize),
                n => (8, n),
            };
            let (this, rest) = mp4.split_at(size);
            if this[4..8] == name[..] {
                mp4 = &this[head..];
                break;
            }
            mp4 = rest;
        }
    }
    mp4
}

#[test]
fn offload_mp4_edit_list() {
    let Some(d) = encoder() else { return };
    let a = made(&d, "a", 3, 440, &["-c:a", "aac", "-b:a", "128k"], "m4a");
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(&[(Coding::Aac, Support::Gapless)]);
    let rig = Rig::new(server, vec![("a".into(), "m4a".into(), 3_000)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.calls().contains(&Call::EndOfStream)), "{:?}", fake.calls());
    let calls = fake.calls();
    assert!(matches!(calls[0], Call::Open(Coded { coding: Coding::Aac, rate: 44_100, channels: 2 })), "{calls:?}");
    let Some(Call::DelayPadding(delay, padding)) = calls.iter().find(|c| matches!(c, Call::DelayPadding(..))) else { panic!("{calls:?}") };
    // ffmpeg primes 1024 frames (the edit's start); the padding is what the track holds past the edit's
    // end, as media3 reads it: none where ffmpeg trims the last block, the rest of that block where not.
    assert_eq!((*delay, *padding), (1024, (track_frames(&a, 44_100) - 1024 - 3 * 44_100) as u32));
    assert_eq!(fake.written(), 3 * 44_100, "the frames heard");
    rig.engine.stop();
}

// ---- bit-perfect ----

#[test]
fn bit_perfect_is_exact() {
    let a = ramp(44_100, 24, 1);
    let b = ramp(48_000, 16, 2);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &wav(44_100, 24, &a)), ("b", &wav(48_000, 16, &b))]);
    let mut app = app();
    app.gains.insert("a".into(), 0.5);
    app.gains.insert("b".into(), 0.25);
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 6.0, q: 1.0, channel: 0 }], ..Sound::default() };
    let songs = vec![("a".into(), "wav".into(), 1_000), ("b".into(), "wav".into(), 1_000)];
    let rig = Rig::new(server, songs, app, None, Settings { sound: eq, ..Settings::default() });
    rig.engine.set_output(OutputFacts { usb: true, bit_perfect: true });
    rig.run(50);
    rig.engine.play_at(0, 0);
    assert!(rig.wait(20, |r| r.events.lock().contains(&Event::State(State::Ended))), "{:?}", rig.events.lock());
    let opened = rig.card.opened.lock().clone();
    assert_eq!(opened.iter().map(|f| (f.rate, f.bits)).collect::<Vec<_>>(), [(44_100, 24), (48_000, 16)], "a device for each song's own format");
    let heard = rig.card.heard.lock().clone();
    let (first, second) = heard.split_at(a.len());
    assert!(first.iter().zip(&a).all(|(v, s)| (v * 8_388_608.0) as i32 == *s), "the 24-bit song, bit for bit");
    assert!(second.iter().zip(&b).all(|(v, s)| (v * 32_768.0) as i32 == *s), "the 16-bit song, bit for bit");
    assert_eq!(second.len(), b.len(), "every sample of it");
    rig.engine.stop();
}

// ---- a live stream ----

/// An endless WAV stream with ICY blocks every 4 KB. Only the first station sends a title.
struct Station(bool);

struct Live {
    at: u64,
    since: usize,
    header: Vec<u8>,
    announces: bool,
    /// An ICY block still being handed over.
    meta: Vec<u8>,
}

const EVERY: usize = 4096;

impl Read for Live {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.meta.is_empty() {
            let n = buf.len().min(self.meta.len());
            buf[..n].copy_from_slice(&self.meta[..n]);
            self.meta.drain(..n);
            return Ok(n);
        }
        if !self.header.is_empty() {
            let n = buf.len().min(self.header.len()).min(EVERY - self.since);
            buf[..n].copy_from_slice(&self.header[..n]);
            self.header.drain(..n);
            self.since += n;
            return Ok(n);
        }
        if self.since == EVERY {
            self.since = 0;
            let music = self.at;
            let text = if self.announces && (60_000..60_000 + EVERY as u64 * 2).contains(&music) {
                b"StreamTitle='Artist - Song';".to_vec()
            } else {
                Vec::new()
            };
            let blocks = text.len().div_ceil(16);
            self.meta = vec![blocks as u8];
            self.meta.extend_from_slice(&text);
            self.meta.resize(1 + blocks * 16, 0);
            return self.read(buf);
        }
        let n = buf.len().min(EVERY - self.since).min(4096) & !3;
        for (k, b) in buf[..n].iter_mut().enumerate() {
            *b = ((self.at + k as u64) / 4) as u8;
        }
        self.at += n as u64;
        self.since += n;
        Ok(n)
    }
}

impl ByteSource for Station {
    fn open(&self, _: &str, _: u64) -> Result<Body, nori_engine::OpenError> {
        Err("a live stream is opened live".into())
    }

    fn open_live(&self, _: &str, _: &nori_engine::Cancel) -> Result<(Body, Option<usize>), String> {
        let mut header = wav(44_100, 16, &[]);
        // Endless: the largest WAV length.
        header[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        header[40..44].copy_from_slice(&(u32::MAX - 36).to_le_bytes());
        let reader = Live { at: 0, since: 0, header, announces: self.0, meta: Vec::new() };
        Ok((Body { start: 0, len: None, reader: Box::new(reader) }, Some(EVERY)))
    }
}

#[derive(Default)]
struct Radio {
    titled: bool,
}

impl Library for Radio {
    fn locate(&mut self, id_key: &ItemKey) -> Result<Located, String> {
        let id = id_key.id.as_str();
        // The first station sends a title on the initial connection only.
        let announces = id == "radio:1" && !self.titled;
        self.titled |= announces;
        Ok(Located { source: Source::Live { url: id.into(), bytes: Arc::new(Station(announces)) }, hint: Some("wav".into()), duration_ms: None, estimated: false, from_second: None })
    }

    fn about(&self, id_key: &ItemKey) -> WindowSong {
        let id = id_key.id.as_str();
        WindowSong { id: ItemKey::own(id), title: id.into(), radio: true, ..Default::default() }
    }
}

#[test]
fn discarding_the_stream_drops_its_buffered_title() {
    for retune in [true, false] {
        let queue = SharedQueue::default();
        queue.0.lock().set(vec![ItemKey::own("radio:1"), ItemKey::own("radio:2")], Some(0), false, 0);
        let card = common::card::Card::new();
        card.pull.lock().latency_us = 1_000_000;
        let clock = Virtual::default();
        let time = Stepper::new(clock.clone(), card.pull.clone());
        let engine = common::Running(Engine::start_on(Radio::default(), app(), queue, Box::new(card.clone()), None, Config::default(), clock, |_| {}));
        engine.play_at(0, 0);
        assert!(time.until(Duration::from_secs(5), || card.secs() >= 0.5));
        assert_eq!(engine.status().announced, None);
        if retune {
            engine.play_at(1, 0);
            assert!(time.until(Duration::from_secs(1), || engine.status().index == Some(1)));
            engine.play_at(0, 0);
        } else {
            engine.release_now();
        }
        time.run(Duration::from_secs(15));
        assert_eq!(engine.status().index, Some(0));
        assert_eq!(engine.status().announced, None, "retune: {retune}");
    }
}

/// A pending title follows the station if it moves, and never appears on a replacement at its old index.
#[test]
fn a_buffered_title_stays_with_its_station() {
    for keep in [false, true] {
        let queue = SharedQueue::default();
        queue.0.lock().set(vec![ItemKey::own("radio:1")], Some(0), false, 0);
        let card = common::card::Card::new();
        card.pull.lock().latency_us = 1_000_000;
        let clock = Virtual::default();
        let time = Stepper::new(clock.clone(), card.pull.clone());
        let engine = common::Running(Engine::start_on(Radio::default(), app(), queue.clone(), Box::new(card.clone()), None, Config::default(), clock, |_| {}));
        engine.play_at(0, 0);
        // Half a second of stereo PCM takes the card past both title blocks, still inside its latency.
        assert!(time.until(Duration::from_secs(5), || card.secs() >= 0.5));
        assert_eq!(engine.status().announced, None);
        card.pull.lock().latency_us = 0;

        let mut stations = vec![ItemKey::own("radio:2")];
        if keep {
            stations.push(ItemKey::own("radio:1"));
        }
        let at = stations.len() - 1;
        queue.0.lock().set(stations, Some(at), false, 0);
        engine.queue_changed();
        if !keep {
            engine.play_at(0, 0);
        }
        // Play past even a full output buffer and the original device delay.
        assert!(time.until(Duration::from_secs(20), || card.secs() >= 15.0));
        let now = engine.status();
        assert_eq!(now.index, Some(at));
        assert_eq!(now.id, Some(ItemKey::own(if keep { "radio:1" } else { "radio:2" })));
        assert_eq!(now.announced.as_ref().map(|t| t.title.as_str()), keep.then_some("Artist - Song"));
    }
}

#[test]
fn an_announced_title_follows_only_its_queue_entry() {
    let queue = SharedQueue::default();
    queue.0.lock().set(vec![ItemKey::own("radio:1")], Some(0), false, 0);
    let card = Card::new();
    let clock = Virtual::default();
    let time = Stepper::new(clock.clone(), card.pull.clone());
    let engine = common::Running(Engine::start_on(Radio::default(), app(), queue.clone(), Box::new(card.clone()), None, Config::default(), clock, |_| {}));
    engine.play_at(0, 0);
    assert!(time.until(Duration::from_secs(20), || engine.status().announced.is_some()));
    let title = engine.status().announced;
    // The playing entry moves behind another copy of the same station.
    queue.0.lock().set(vec![ItemKey::own("radio:1"), ItemKey::own("radio:1")], Some(1), false, 0);
    engine.queue_changed();
    time.run(Duration::from_secs(2));
    assert_eq!(engine.status().index, Some(1));
    assert_eq!(engine.status().announced, title, "the current stream kept playing");
    // Its replacement at the same index is silent until the controller's jump.
    {
        let mut list = queue.0.lock();
        list.insert(2, vec![ItemKey::own("radio:1")], nori_player::playlist::Hand::No);
        list.remove(1, 2);
    }
    engine.queue_changed();
    time.clock.settle();
    assert_eq!(engine.status().announced, title, "the original stream is still audible");
    engine.play_at(1, 0);
    time.run(Duration::from_secs(5));
    assert_eq!(engine.status().index, Some(1));
    assert_eq!(engine.status().announced, None, "the new stream never announced a title");
}

#[test]
fn stream_titles() {
    let on = |title: &str, picture: Option<&str>| nori_engine::source::Announced { title: title.into(), picture: picture.map(String::from) };
    let queue = SharedQueue::default();
    queue.0.lock().set(vec![ItemKey::own("radio:1")], Some(0), false, 0);
    let card = Card::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    let clock = Virtual::default();
    let engine = Engine::start_on(Radio::default(), app(), queue, Box::new(card.clone()), None, Config::default(), clock.clone(), move |e| seen.lock().push(e));
    let time = Stepper::new(clock, card.pull.clone());
    engine.queue_changed();
    engine.play_at(0, 0);
    time.until(Duration::from_secs(400), || card.heard.lock().len() >= 200_000);
    let heard = card.heard.lock().clone();
    assert!(heard.len() >= 200_000, "it plays: {} samples", heard.len());
    // No ICY bytes in the music.
    for (k, v) in heard.iter().enumerate().take(200_000) {
        let at = k as u64 * 2;
        let byte = |i: u64| (i / 4) as u8;
        let want = i16::from_le_bytes([byte(at), byte(at + 1)]) as f32 / 32768.0;
        assert_eq!(*v, want, "sample {k}");
    }
    // Said once playback reaches it.
    time.until(Duration::from_secs(400), || events.lock().contains(&Event::Title(on("Artist - Song", None))));
    assert!(events.lock().contains(&Event::Title(on("Artist - Song", None))), "{:?}", events.lock());
    assert_eq!(engine.status_with(|s| s.announced.clone()), Some(on("Artist - Song", None)), "a client opened later reads it too");
    assert_eq!(engine.status().state, State::Playing, "it goes on");
    engine.stop();

    // What a block announces.
    let said = nori_engine::source::announced;
    assert_eq!(said(b"StreamTitle='Muse - Uprising';StreamUrl='';\0\0"), Some(on("Muse - Uprising", None)));
    assert_eq!(said(b"StreamTitle='';\0"), None);
    assert_eq!(said(b"StreamTitle='Sigur R\xf3s - Hopp\xedpolla';"), Some(on("Sigur R\u{f3}s - Hopp\u{ed}polla", None)), "Latin-1");
    assert_eq!(said(b"StreamTitle='Guns N' Roses - Patience';"), Some(on("Guns N' Roses - Patience", None)));
    // As Radio Paradise and KEXP send it.
    assert_eq!(said(b"StreamTitle='A - B';StreamUrl='http://img.example/covers/l/17588.jpg';"), Some(on("A - B", Some("http://img.example/covers/l/17588.jpg"))));
    assert_eq!(said(b"StreamTitle='A - B';StreamUrl='B';"), Some(on("A - B", None)), "no address");
    assert_eq!(said(b"StreamTitle='A - B';StreamUrl='https://radio.example/now';"), Some(on("A - B", None)), "a page");
}

// ---- the offline bridge ----

/// `sim::App` with its own rule for a song that will not play.
struct Ruled(sim::App, fn(PlaybackError) -> OnError);

/// Hands unreachable songs to the bridge, skips the rest.
fn bridging(kind: PlaybackError) -> OnError {
    if kind == PlaybackError::Network { OnError::Bridge } else { OnError::Skip }
}

impl Host for Ruled {
    fn plan_for(&mut self, id_key: &ItemKey, seq: u64) -> Option<Plan> {
        let id = id_key.id.as_str();
        self.0.plan_for(&ItemKey::own(id), seq)
    }
    fn wants_analysis(&mut self, id_key: &ItemKey) -> Option<u64> {
        let id = id_key.id.as_str();
        self.0.wants_analysis(&ItemKey::own(id))
    }
    fn analysed(&mut self, id_key: &ItemKey, a: Analyzer, channels: usize, frames: u64, rate: u32) {
        let id = id_key.id.as_str();
        self.0.analysed(&ItemKey::own(id), a, channels, frames, rate)
    }
    fn now_ms(&self) -> i64 {
        self.0.now_ms()
    }
}

impl App for Ruled {
    fn clock(&mut self, now_ms: i64) {
        self.0.clock(now_ms)
    }
    fn auto_mix(&self) -> bool {
        false
    }
    fn window<S: nori_player::pipeline::Songs>(&mut self, songs: &S, ids: &[ItemKey], seqs: &[u64], shuffling: bool) {
        self.0.window(songs, ids, seqs, shuffling)
    }
    fn measure_ahead<S: nori_player::pipeline::Songs>(&mut self, _: &mut S, _: &[ItemKey]) {}
    fn on_error(&mut self, kind: PlaybackError, _: bool) -> Option<OnError> {
        Some((self.1)(kind))
    }
}

/// Stops at every song that will not play.
fn stopping(_: PlaybackError) -> OnError {
    OnError::Stop
}

/// A song whose server replaces its file while it plays (octo-fiesta streaming a download, then serving
/// the tagged copy the library took): it is opened again from scratch on the new copy where it was, never
/// read on from the old one's bytes, plays to its end and the queue goes on.
#[test]
fn a_song_whose_server_copy_changes_is_opened_again() {
    let (a, tagged, b) = (ramp(30 * 44_100, 16, 3), ramp(31 * 44_100, 16, 7), ramp(3 * 44_100, 16, 5));
    let server = Arc::new(Server::default());
    let a = wav(44_100, 16, &a);
    serve(&server, &[("a", &a), ("b", &wav(44_100, 16, &b))]);
    server.replaced.lock().push(("a".into(), Arc::new(wav(44_100, 16, &tagged))));
    server.breaks.lock().push(("a".into(), a.len() as u64 / 3, Duration::from_secs(1)));
    let songs = vec![("a".into(), "wav".into(), 30_000), ("b".into(), "wav".into(), 3_000)];
    let rig = Rig::new(server.clone(), songs, app(), None, Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(60, |r| r.heard_song("b")), "{:?} {:?}", rig.engine.status(), rig.events.lock());
    let asked: Vec<u64> = server.asked.lock().iter().filter(|(u, _)| u == "a").map(|(_, from)| *from).collect();
    assert_eq!(asked.iter().filter(|&&from| from == 0).count(), 2, "asked again from its start: {asked:?}");
    let errors: Vec<Event> = rig.events.lock().iter().filter(|e| matches!(e, Event::Error { .. })).cloned().collect();
    assert!(errors.is_empty(), "{errors:?}");
    rig.engine.stop();
}

/// On the CPU, the next song refused by its server (a 403, asked twice) while opened ahead in the first
/// song's last seconds; the first paused before its end, the server back, and played again two minutes
/// later: the next song is asked again at its turn and plays.
#[test]
fn a_song_that_failed_ahead_before_a_pause_plays_after_it() {
    let (a, b) = (ramp(30 * 44_100, 16, 3), ramp(3 * 44_100, 16, 5));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &wav(44_100, 16, &a)), ("b", &wav(44_100, 16, &b))]);
    server.refused.lock().push(("b".into(), 403));
    let songs = vec![("a".into(), "wav".into(), 30_000), ("b".into(), "wav".into(), 3_000)];
    let rig = Rig::new(server.clone(), songs, app(), None, Settings::default());
    rig.engine.play_at(0, 0);
    // Read to its end within the output's ten seconds, a opens b by 20 s; b fails within a second.
    let late_in_a = |r: &Rig| {
        r.engine.look();
        let s = r.engine.status();
        s.index == Some(0) && s.position_ms >= 27_000
    };
    assert!(rig.time.until(Duration::from_secs(40), || late_in_a(&rig)), "{:?}", rig.engine.status());
    rig.engine.pause_now();
    assert!(rig.wait(10, |r| r.engine.status().state == State::Paused), "{:?}", rig.engine.status());
    let s = rig.engine.status();
    assert!(s.index == Some(0) && s.position_ms < 29_500, "paused in a: {s:?}");
    assert!(server.asked("b") >= 2 && !rig.heard_song("b"), "b refused ahead: {:?}", server.asked.lock());
    server.refused.lock().clear();
    rig.run(120_000);
    rig.engine.play();
    let failed = |r: &Rig| r.events.lock().iter().any(|e| matches!(e, Event::Error { .. }));
    assert!(rig.time.until(Duration::from_secs(60), || rig.heard_song("b") || failed(&rig)), "{:?} {:?}", rig.engine.status(), rig.events.lock());
    assert!(rig.heard_song("b") && !failed(&rig), "b plays: {:?}", rig.events.lock());
    rig.engine.stop();
}

/// A song that failed while opened ahead of the one playing, where the failure rules stop: Next goes on
/// from the failed song. With nothing after it, nothing is asked for; the song after it waits for its
/// server as briefly as a skip (a 502: asked twice); with repeat all, the first song plays again.
#[test]
fn next_after_a_song_failed_ahead_goes_on_from_it() {
    let a = ramp(3 * 44_100, 16, 3);
    for (ids, repeat) in [(&["a", "b"][..], 0), (&["a", "b", "c"][..], 0), (&["a", "b"][..], REPEAT_ALL)] {
        let why = format!("{ids:?}, repeat {repeat}");
        let server = Arc::new(Server::default());
        serve(&server, &[("a", &wav(44_100, 16, &a))]);
        server.refused.lock().extend([("b".to_string(), 401), ("c".to_string(), 502)]);
        let songs = ids.iter().map(|id| (id.to_string(), "wav".to_string(), 3_000)).collect();
        let rig = Rig::new(server.clone(), songs, Ruled(app(), stopping), None, Settings::default());
        rig.engine.set_repeat(repeat);
        rig.engine.play_at(0, 0);
        let stopped = |r: &Rig| r.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. }));
        assert!(rig.wait(10, stopped), "{why}: {:?}", rig.events.lock());
        assert!(rig.events.lock().iter().any(|e| matches!(e, Event::Error { id: Some(k), .. } if k.id == "b")), "{why}: {:?}", rig.events.lock());
        let asked = server.asked.lock().len();
        let b = server.asked("b");
        let heard = rig.card.heard.lock().len();
        rig.engine.next();
        match (ids.len(), repeat) {
            (2, 0) => {
                rig.run(20_000);
                let now = server.asked.lock().clone();
                assert_eq!(now.len(), asked, "{why}: nothing asked for: {now:?}");
                assert_eq!(rig.engine.status().state, State::Paused, "{why}");
            }
            (3, _) => {
                rig.run(20_000);
                assert_eq!((server.asked("b"), server.asked("c")), (b, 2), "{why}: c asked twice, b not again");
            }
            _ => assert!(rig.wait(10, |r| r.card.heard.lock().len() > heard + 44_100), "{why}: a heard again: {:?}", rig.events.lock()),
        }
        rig.engine.stop();
    }
}

#[test]
fn unplayable_songs() {
    let a = ramp(44_100, 16, 3);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &wav(44_100, 16, &a))]);
    server.down.lock().push("b".into());
    let songs = vec![("a".into(), "wav".into(), 1_000), ("b".into(), "wav".into(), 1_000)];
    let rig = Rig::new(server, songs, Ruled(app(), bridging), None, Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(30, |r| r.events.lock().iter().any(|e| matches!(e, Event::Bridge { .. }))), "{:?}", rig.events.lock());
    let events = rig.events.lock().clone();
    assert!(!events.iter().any(|e| matches!(e, Event::Stopped { .. })), "the bridge takes over: not a stop: {events:?}");
    assert!(rig.wait(5, |r| r.engine.status().state == State::Paused));
    // The bridge's jump plays at once.
    rig.queue.0.lock().set(vec![ItemKey::own("a"), ItemKey::own("b"), ItemKey::own("a")], Some(1), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(2, 0);
    assert!(rig.wait(5, |r| r.engine.status().state == State::Playing));
    rig.engine.stop();

    // A server error status is the song's failure: skipped, not handed to the bridge.
    let a = ramp(44_100, 16, 3);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &wav(44_100, 16, &a)), ("c", &wav(44_100, 16, &a))]);
    server.refused.lock().push(("b".into(), 404));
    let songs = vec![("a".into(), "wav".into(), 1_000), ("b".into(), "wav".into(), 1_000), ("c".into(), "wav".into(), 1_000)];
    let rig = Rig::new(server, songs, Ruled(app(), bridging), None, Settings::default());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(30, |r| r.heard_song("c")), "c after b is skipped: {:?}", rig.events.lock());
    let events = rig.events.lock().clone();
    assert!(!events.iter().any(|e| matches!(e, Event::Bridge { .. })), "not the bridge's: {events:?}");
    assert!(events.iter().any(|e| matches!(e, Event::Error { id, message, kind: nori_player::queue::PlaybackError::MissingFile } if id.as_ref().is_some_and(|k| k.id == "b") && message.contains("404"))), "b failed with the server's answer: {events:?}");
    rig.engine.stop();
}

/// Offload allowed, a restored queue whose songs cannot be located: the output's decoder hands each
/// to the CPU, which skips through them and stops, each said once. Regression: the CPU played on
/// nothing, the engine saying "playing" and opening the song again every ten seconds.
#[test]
fn offload_songs_that_cannot_be_located_stop() {
    let fake = Fake::new(MP3_ONLY);
    let rig = Rig::new(Arc::new(Server::default()), Vec::new(), app(), Some(fake.clone()), offload());
    rig.queue.0.lock().set(["v", "w", "x", "y", "z"].map(ItemKey::own).to_vec(), Some(1), false, 0);
    rig.engine.queue_changed();
    rig.engine.go_to(1, 1_900);
    let play = rig.engine.play();
    assert!(rig.wait(5, |r| r.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. }))), "{:?}", rig.events.lock());
    assert!(rig.wait(5, |r| r.engine.status().state == State::Paused), "{:?}", rig.engine.status().state);
    rig.run(30_000);
    let events = rig.events.lock().clone();
    let failed: Vec<&str> = events.iter().filter_map(|e| if let Event::Error { id, kind: PlaybackError::Source, .. } = e { id.as_ref().map(|k| k.id.as_str()) } else { None }).collect();
    assert_eq!(failed, ["w", "x", "y", "z"], "{events:?}");
    let said: Vec<&Event> = events.iter().filter(|e| matches!(e, Event::Error { .. } | Event::Stopped { .. })).collect();
    assert_eq!(said.len(), 5, "each failure once, then the stop: {said:?}");
    assert_eq!(said[4], &Event::Stopped { plays: play });
    assert_eq!(rig.engine.status().state, State::Paused);
    assert!(rig.card.heard.lock().is_empty() && fake.written() == 0, "nothing was heard");
    rig.engine.stop();
}

/// Offload allowed, a server refusing every stream: the output's decoder asks for each song (the first
/// over seconds, each after it once more), and the CPU says its failure without asking again; the queue
/// skips through them to a stop.
#[test]
fn offload_songs_a_server_refuses_are_asked_for_once() {
    let fake = Fake::new(MP3_ONLY);
    let server = Arc::new(Server::default());
    let ids = ["v", "w", "x", "y"];
    server.refused.lock().extend(ids.map(|id| (id.to_string(), 502)));
    let songs = ids.map(|id| (id.to_string(), "mp3".to_string(), 3_000)).to_vec();
    let rig = Rig::new(server.clone(), songs, app(), Some(fake.clone()), offload());
    let play = rig.engine.play();
    assert!(rig.wait(5, |r| r.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. }))), "{:?}", rig.events.lock());
    rig.run(30_000);
    let events = rig.events.lock().clone();
    let failed: Vec<&str> = events.iter().filter_map(|e| if let Event::Error { id, kind: PlaybackError::Source, .. } = e { id.as_ref().map(|k| k.id.as_str()) } else { None }).collect();
    assert_eq!(failed, ids, "{events:?}");
    assert!(events.contains(&Event::Stopped { plays: play }), "{events:?}");
    assert_eq!(ids.map(|id| server.asked(id)), [4, 2, 2, 2], "{:?}", server.asked.lock());
    assert!(rig.card.heard.lock().is_empty() && fake.written() == 0, "nothing was heard");
    rig.engine.stop();
}

/// Offloaded, a song whose connection drops a third of the way while the server fails with a 502: for
/// five seconds (a gateway restarting) it waits for the server and is played to its end; for good, it
/// fails there as the server's failure and the queue skips to the next song.
#[test]
fn offloaded_song_cut_by_a_failing_server_waits_or_fails() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 30, 440), mp3(&d, "b", 3, 660));
    for (outage, heard_whole) in [(Duration::from_secs(5), true), (Duration::from_secs(3_600), false)] {
        let server = Arc::new(Server::default());
        serve(&server, &[("a", &a), ("b", &b)]);
        server.breaks.lock().push(("a".into(), a.len() as u64 / 3, Duration::from_secs(1)));
        *server.outage.lock() = Some(("a".into(), Some(502), outage));
        let fake = Fake::new(MP3_ONLY);
        fake.phone(true, false);
        let songs = vec![("a".into(), "mp3".into(), 30_000), ("b".into(), "mp3".into(), 3_000)];
        let rig = Rig::new(server.clone(), songs, app(), Some(fake.clone()), offload());
        rig.engine.play_at(0, 0);
        assert!(rig.time.until(Duration::from_secs(120), || rig.events.lock().contains(&Event::State(State::Ended))), "{outage:?}: {:?} {:?}", rig.engine.status(), rig.events.lock());
        let events = rig.events.lock().clone();
        let failed: Vec<(&str, PlaybackError, &str)> = events.iter().filter_map(|e| if let Event::Error { id, kind, message } = e { Some((id.as_ref().map_or("", |k| k.id.as_str()), *kind, message.as_str())) } else { None }).collect();
        if heard_whole {
            assert!(failed.is_empty(), "{outage:?}: {failed:?}");
            assert_eq!(server.asked("a"), 1 + 4, "{outage:?}: refused over 1 + 2 s, then served: {:?}", server.asked.lock());
            assert_eq!(fake.written(), (30 + 3) * 44_100, "{outage:?}: every frame of a, then b: {:?}", fake.notes());
        } else {
            assert_eq!(failed, [("a", PlaybackError::Source, "HTTP 502")], "{outage:?}");
            assert_eq!(server.asked("a"), 1 + 4, "{outage:?}: asked again over 1 + 2 + 4 s: {:?}", server.asked.lock());
            assert!(rig.heard_song("b"), "{outage:?}: b after a failed: {events:?}");
        }
        assert!(!events.iter().any(|e| matches!(e, Event::Stopped { .. })), "{outage:?}: {events:?}");
        rig.engine.stop();
    }
}

/// Offloaded, the next song refused by its server (a 503) through its retries while opened ahead, long
/// before it plays: with the server back by then, it plays at its turn; still refusing, it is asked once
/// more there, fails with the server's reason and the queue skips on.
#[test]
fn offload_song_refused_ahead_is_asked_again_at_its_turn() {
    let d = encoder().expect("ffmpeg makes the songs");
    let (a, b) = (mp3(&d, "a", 30, 440), mp3(&d, "b", 3, 660));
    for back in [true, false] {
        let server = Arc::new(Server::default());
        serve(&server, &[("a", &a), ("b", &b), ("c", &b)]);
        server.refused.lock().push(("b".into(), 503));
        let fake = Fake::new(MP3_ONLY);
        fake.phone(true, false);
        fake.0.lock().grant = None;
        let songs = vec![("a".into(), "mp3".into(), 30_000), ("b".into(), "mp3".into(), 3_000), ("c".into(), "mp3".into(), 3_000)];
        let rig = Rig::new(server.clone(), songs, app(), Some(fake.clone()), offload());
        rig.engine.play_at(0, 0);
        assert!(rig.time.until(Duration::from_secs(20), || server.asked("b") >= 4), "back {back}: b asked ahead over 1 + 2 + 4 s: {:?}", server.asked.lock());
        rig.run(1_000);
        assert!(fake.0.lock().head < 20 * 44_100 && !rig.heard_song("b"), "back {back}: a still plays: {:?}", rig.events.lock());
        let ahead = server.asked("b");
        if back {
            server.refused.lock().clear();
        }
        assert!(rig.time.until(Duration::from_secs(120), || rig.events.lock().contains(&Event::State(State::Ended))), "back {back}: {:?} {:?}", rig.engine.status(), rig.events.lock());
        let events = rig.events.lock().clone();
        let failed: Vec<(&str, PlaybackError, &str)> = events.iter().filter_map(|e| if let Event::Error { id, kind, message } = e { Some((id.as_ref().map_or("", |k| k.id.as_str()), *kind, message.as_str())) } else { None }).collect();
        if back {
            assert!(failed.is_empty(), "back {back}: {failed:?}");
            assert!(rig.heard_song("b") && rig.heard_song("c"), "back {back}: {events:?}");
            assert_eq!(fake.written(), (3 + 3) * 44_100, "back {back}: b and c offloaded on a track of their own: {:?}", fake.notes());
        } else {
            assert_eq!(failed, [("b", PlaybackError::Source, "HTTP 503")], "back {back}");
            assert_eq!(server.asked("b"), ahead + 2, "back {back}: asked once more at its turn: {:?}", server.asked.lock());
            assert!(!rig.heard_song("b") && rig.heard_song("c"), "back {back}: c after b failed: {events:?}");
        }
        rig.engine.stop();
    }
}

/// Offloaded, the last song cut short a third of the way by a server failing for good: once what the
/// track holds has played, it stops and says why, at once; with the sleep timer set to the end of that
/// song, the song after it does not start.
#[test]
fn offloaded_last_song_cut_by_a_failing_server_stops_at_once() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 30, 440), mp3(&d, "b", 3, 660));
    for sleep in [false, true] {
        let server = Arc::new(Server::default());
        serve(&server, &[("a", &a), ("b", &b)]);
        server.breaks.lock().push(("a".into(), a.len() as u64 / 3, Duration::from_secs(1)));
        *server.outage.lock() = Some(("a".into(), Some(502), Duration::from_secs(3_600)));
        let fake = Fake::new(MP3_ONLY);
        fake.phone(true, false);
        let mut songs = vec![("a".into(), "mp3".into(), 30_000)];
        if sleep {
            songs.push(("b".into(), "mp3".into(), 3_000));
        }
        let rig = Rig::new(server.clone(), songs, app(), Some(fake.clone()), offload());
        rig.engine.play_at(0, 0);
        if sleep {
            rig.engine.pause_at_end(true);
        }
        assert!(rig.time.until(Duration::from_secs(60), || fake.written() > 0), "sleep {sleep}: {:?}", rig.engine.status());
        let started = rig.now_ms();
        let stopped = |r: &Rig| r.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. }));
        assert!(rig.time.until(Duration::from_secs(60), || stopped(&rig)), "sleep {sleep}: {:?} {:?}", rig.engine.status(), rig.events.lock());
        // The third of the song at hand plays out ten seconds after it started.
        let took = rig.now_ms() - started;
        assert!(took < 10_500, "sleep {sleep}: stopped {took} ms after it started");
        let events = rig.events.lock().clone();
        assert!(events.iter().any(|e| matches!(e, Event::Error { id: Some(k), kind: PlaybackError::Source, .. } if k.id == "a")), "sleep {sleep}: {events:?}");
        assert_eq!(rig.engine.status().state, State::Paused, "sleep {sleep}");
        rig.run(10_000);
        assert!(!rig.heard_song("b") && rig.card.heard.lock().is_empty(), "sleep {sleep}: nothing after a: {:?}", rig.events.lock());
        rig.engine.stop();
    }
}

/// Offloaded, the sleep timer's song cut short by a failing server stops playback; a new queue played
/// after it, its first song refused, skips on to the next as usual.
#[test]
fn a_new_queue_after_the_sleep_timers_failed_song_skips_on() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 30, 440), mp3(&d, "b", 3, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b), ("c", &b), ("e", &b)]);
    server.breaks.lock().push(("a".into(), a.len() as u64 / 3, Duration::from_secs(1)));
    *server.outage.lock() = Some(("a".into(), Some(502), Duration::from_secs(3_600)));
    server.refused.lock().push(("c".into(), 502));
    let fake = Fake::new(MP3_ONLY);
    fake.phone(true, false);
    let mut songs = vec![("a".into(), "mp3".into(), 30_000)];
    songs.extend(["b", "c", "e"].map(|id| (id.to_string(), "mp3".to_string(), 3_000)));
    let rig = Rig::new(server.clone(), songs, app(), Some(fake.clone()), offload());
    rig.queue.0.lock().set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(0, 0);
    rig.engine.pause_at_end(true);
    let stopped = |r: &Rig| r.events.lock().iter().any(|e| matches!(e, Event::Stopped { .. }));
    assert!(rig.time.until(Duration::from_secs(60), || stopped(&rig)), "{:?} {:?}", rig.engine.status(), rig.events.lock());
    rig.run(5_000);
    assert!(!rig.heard_song("b"), "nothing after a: {:?}", rig.events.lock());

    rig.queue.0.lock().set(vec![ItemKey::own("c"), ItemKey::own("e")], Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(0, 0);
    assert!(rig.wait(5, |r| r.heard_song("e")), "c failed, e plays: {:?}", rig.events.lock());
    rig.engine.stop();
}

/// Offloaded, a seek past the bytes at hand while the network is down: the song waits for the network at
/// the place it was sent to, and is asked for from there once the network is back.
#[test]
fn offloaded_seek_while_the_network_is_down_waits_at_the_place() {
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 120, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    // Its first 36 seconds come, then the network goes.
    server.breaks.lock().push(("a".into(), a.len() as u64 * 3 / 10, Duration::from_secs(1)));
    *server.outage.lock() = Some(("a".into(), None, Duration::from_secs(3_600)));
    let fake = Fake::new(MP3_ONLY);
    fake.phone(true, false);
    let rig = Rig::new(server.clone(), vec![("a".into(), "mp3".into(), 120_000)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().offloaded() && r.engine.status().position_ms > 1_000), "{:?}", rig.engine.status());
    rig.engine.seek(90_000);
    assert!(rig.wait(10, |r| r.engine.status().waiting), "{:?} {:?}", rig.engine.status(), rig.events.lock());
    assert_eq!(rig.engine.status().position_ms, 90_000, "waits where it was sent");
    let before = rig.events.lock().len();
    *server.refusing.lock() = None;
    let placed = |r: &Rig| r.events.lock()[before..].iter().find_map(|e| if let Event::Placed { ms, .. } = e { Some(*ms) } else { None });
    assert!(rig.wait(30, |r| placed(r).is_some()), "{:?} {:?}", rig.engine.status(), rig.events.lock());
    let ms = placed(&rig).expect("placed");
    assert!((89_000..=90_000).contains(&ms), "played on from there: {ms} ms");
    rig.engine.stop();
}

/// Offloaded, the next song refused by its server while the first plays: it is asked for within its
/// budget, once more at its turn, said as failed then, and the queue skips to the song after it.
#[test]
fn offloaded_next_song_a_server_refuses_is_asked_again_at_its_turn() {
    let Some(d) = encoder() else { return };
    let (a, c) = (mp3(&d, "a", 3, 440), mp3(&d, "c", 3, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("c", &c)]);
    server.refused.lock().push(("b".into(), 502));
    let fake = Fake::new(MP3_ONLY);
    fake.phone(true, false);
    let songs = ["a", "b", "c"].map(|id| (id.to_string(), "mp3".to_string(), 3_000)).to_vec();
    let rig = Rig::new(server.clone(), songs, app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.time.until(Duration::from_secs(60), || rig.events.lock().contains(&Event::State(State::Ended))), "{:?} {:?}", rig.engine.status(), rig.events.lock());
    let events = rig.events.lock().clone();
    let failed: Vec<&str> = events.iter().filter_map(|e| if let Event::Error { id, kind: PlaybackError::Source, .. } = e { id.as_ref().map(|k| k.id.as_str()) } else { None }).collect();
    assert_eq!(failed, ["b"], "{events:?}");
    assert_eq!(server.asked("b"), 6, "asked over 1 + 2 + 4 s, then twice at its turn: {:?}", server.asked.lock());
    assert!(rig.heard_song("a") && rig.heard_song("c"), "{events:?}");
    rig.engine.stop();
}

// ---- repeat one on the CPU ----

#[test]
fn repeat_one_reports_loops() {
    let a = ramp(22_050, 16, 4);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &wav(44_100, 16, &a))]);
    let rig = Rig::new(server, vec![("a".into(), "wav".into(), 500)], app(), None, Settings::default());
    rig.engine.set_repeat(REPEAT_ONE);
    rig.engine.play_at(0, 0);
    assert!(rig.wait(20, |r| r.events.lock().iter().filter(|e| matches!(e, Event::Looped { index: 0, .. })).count() >= 3), "{:?}", rig.events.lock());
    let songs = rig.events.lock().iter().filter(|e| matches!(e, Event::Song { .. })).count();
    assert_eq!(songs, 1, "the song itself is said once; each time round is a loop");
    rig.engine.stop();

    // Offload repeat one reports loops.
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 5, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(MP3_ONLY);
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 5_000)], app(), Some(fake.clone()), offload());
    rig.engine.set_repeat(REPEAT_ONE);
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.calls().iter().filter(|c| matches!(c, Call::DelayPadding(..))).count() >= 2), "{:?} {:?}", fake.calls().iter().filter(|c| !matches!(c, Call::Write(..))).collect::<Vec<_>>(), rig.events.lock());
    for _ in 0..2 {
        fake.advance(5 * 44_100);
        rig.run(100);
    }
    assert!(rig.wait(5, |r| r.events.lock().iter().filter(|e| matches!(e, Event::Looped { index: 0, .. })).count() == 2), "{:?}", rig.events.lock());
    rig.engine.stop();
}

// ---- why the CPU plays ----

#[test]
fn cpu_song_reports_why_not_offloaded() {
    let Some(d) = encoder() else { return };
    let (lame, fl) = (mp3(&d, "lame", 10, 440), flac(&d, "fl", 10, 550));
    type Case<'a> = (&'a [u8], &'a str, &'a [(Coding, Support)], Settings, &'a str);
    let cases: [Case; 3] = [
        (&fl, "flac", MP3_ONLY, offload(), "the output does not decode FLAC at 44100 Hz x2"),
        (&lame, "mp3", &[], offload(), "the output does not decode MP3 at 44100 Hz x2"),
        (&lame, "mp3", MP3_ONLY, Settings::default(), "offload is off in the settings"),
    ];
    for (song, ext, support, settings, why) in cases {
        let server = Arc::new(Server::default());
        serve(&server, &[("a", song)]);
        let fake = Fake::new(support);
        let rig = Rig::new(server, vec![("a".into(), ext.into(), 10_000)], app(), Some(fake.clone()), settings);
        rig.engine.play_at(0, 0);
        assert!(rig.wait(10, |r| r.engine.status().pcm_why.is_some_and(|w| w.contains(why))), "{why}: {:?}", rig.engine.status().pcm_why);
        assert!(!rig.engine.status().offloaded());
        assert!(fake.calls().iter().all(|c| !matches!(c, Call::Open(_))), "no track for the chip: {:?}", fake.calls());
        rig.engine.stop();
    }
}

#[test]
fn plain_offload_takes_songs() {
    let Some(d) = encoder() else { return };
    // No LAME tag: no gap to cut.
    let a = made(&d, "a", 10, 440, &["-c:a", "libmp3lame", "-b:a", "128k", "-write_xing", "0"], "mp3");
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(&[(Coding::Mp3, Support::Plain)]);
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 10_000)], self::app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().offloaded()), "{:?}", rig.engine.status().pcm_why);
    assert!(fake.calls().contains(&Call::DelayPadding(0, 0)), "{:?}", fake.calls());
    assert_eq!(rig.engine.status().pcm_why, None);
    rig.engine.stop();

    // Plain offload takes unrelated songs.
    let d = dir();
    let server = Arc::new(Server::default());
    let songs = lame_songs(&d, &server, &["x", "y", "z"]);
    let fake = Fake::new(PLAIN_MP3);
    // Shuffled albums: no album neighbours adjacent.
    let rig = Rig::albums(server, songs, on(&[("x", "X", 3), ("y", "Y", 7), ("z", "Z", 1)]), app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().offloaded()), "{:?}", rig.engine.status().pcm_why);
    let why = rig.engine.status().pcm_why.unwrap_or_default();
    assert!(why.contains("near silence at its ends") && why.contains("does not do gapless offload"), "{why}");
    // Each next song on the same track from its start.
    for next in ["y", "z"] {
        assert!(rig.wait(10, |_| fake.written() > 0));
        fake.advance(1 << 40);
        let ended = rig.now_ms();
        assert!(rig.wait(10, |r| r.heard_song(next) && r.engine.status().offloaded()), "{next}: {:?}", rig.events.lock());
        // Regression: the song opened after the turn that started it, so it waited for the next wake.
        assert!(rig.now_ms() - ended < 100, "{next} began {} ms after the last ended", rig.now_ms() - ended);
    }
    let calls = fake.calls();
    assert_eq!(calls.iter().filter(|c| matches!(c, Call::Open(_))).count(), 1, "one track: {calls:?}");
    assert_eq!(calls.iter().filter(|c| matches!(c, Call::DelayPadding(576, _))).count(), 3, "every song from its start: {calls:?}");
    assert!(rig.card.opened.lock().is_empty(), "the CPU's output was never opened");
    rig.engine.stop();
}

// ---- offload without gapless support ----

const PLAIN_MP3: &[(Coding, Support)] = &[(Coding::Mp3, Support::Plain)];

/// Half-minute LAME MP3s (tagged with delay and padding) served under `ids`.
fn lame_songs(d: &Path, server: &Server, ids: &[&str]) -> Vec<(String, String, i64)> {
    for (k, id) in ids.iter().enumerate() {
        let f = mp3(d, id, 30, 440 + 110 * k as u32);
        serve(server, &[(id, &f)]);
    }
    ids.iter().map(|id| (id.to_string(), "mp3".to_string(), 30_000)).collect()
}

fn on(albums: &[(&str, &str, i32)]) -> Vec<(String, String, i32)> {
    albums.iter().map(|(id, album, track)| (id.to_string(), album.to_string(), *track)).collect()
}

#[test]
fn album_stays_on_cpu() {
    let Some(d) = encoder() else { return };
    let server = Arc::new(Server::default());
    let songs = lame_songs(&d, &server, &["a1", "a2"]);
    let fake = Fake::new(PLAIN_MP3);
    let rig = Rig::albums(server, songs, on(&[("a1", "A", 1), ("a2", "A", 2)]), app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    let why = "joins a song of its album without a gap, which needs gapless offload, and the output does not do it";
    assert!(rig.wait(10, |r| r.engine.status().pcm_why.is_some_and(|w| w.starts_with("MP3 with an encoder delay of 576") && w.contains(why))), "{:?}", rig.engine.status().pcm_why);
    assert!(rig.wait(30, |r| r.heard_song("a2")));
    assert!(!rig.engine.status().offloaded());
    assert!(fake.calls().iter().all(|c| !matches!(c, Call::Open(_))), "no track for the chip: {:?}", fake.calls());
    rig.engine.stop();

    // Automix off keeps album on cpu.
    let d = dir();
    let server = Arc::new(Server::default());
    let songs = lame_songs(&d, &server, &["a1", "a2"]);
    let fake = Fake::new(PLAIN_MP3);
    let app = Watched::automix();
    let rig = Rig::albums(server, songs, on(&[("a1", "A", 1), ("a2", "A", 2)]), app.clone(), Some(fake.clone()), automix());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.card.heard.lock().len() > 2 * 44_100), "the CPU plays a1");
    app.0.lock().prefs = sim::prefs_off();
    rig.engine.set_settings(offload());
    rig.engine.replan();
    // Offload wanted again, but a1 joins a2 gaplessly, which this track cannot: the CPU plays on.
    let why = "joins a song of its album without a gap";
    assert!(rig.wait(10, |r| r.engine.status().pcm_why.is_some_and(|w| w.contains(why))), "{:?}", rig.engine.status().pcm_why);
    assert!(rig.engine.status().offload_wanted && !rig.engine.status().offloaded());
    assert!(fake.calls().iter().all(|c| !matches!(c, Call::Open(_))), "no track for the chip: {:?}", fake.calls());
    rig.engine.stop();
}

#[test]
fn plain_offload_album_handover() {
    let Some(d) = encoder() else { return };
    let server = Arc::new(Server::default());
    let songs = lame_songs(&d, &server, &["x", "a1", "a2", "y"]);
    let fake = Fake::new(PLAIN_MP3);
    let albums = on(&[("x", "X", 5), ("a1", "A", 1), ("a2", "A", 2), ("y", "Y", 9)]);
    let rig = Rig::albums(server, songs, albums, app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().offloaded() && fake.written() > 0), "x on the chip: {:?}", rig.engine.status().pcm_why);
    fake.advance(1 << 40);
    // a1 joins a2 gaplessly: the CPU from a1's start.
    assert!(rig.wait(10, |r| r.heard_song("a1") && !r.engine.status().offloaded() && !r.card.heard.lock().is_empty()), "{:?}", rig.events.lock());
    assert_eq!(fake.calls().iter().filter(|c| matches!(c, Call::DelayPadding(..))).count(), 1, "only x went to the chip: {:?}", fake.calls());
    assert_eq!(fake.written(), 0, "and nothing of a1 after x");
    // After a2, y is offloaded again from its start.
    assert!(rig.wait(20, |r| r.heard_song("y") && r.engine.status().offloaded()), "{:?}", rig.events.lock());
    let heard = rig.card.heard.lock().len() / 2;
    assert!(heard + 44_100 / 2 >= 2 * 30 * 44_100, "a1 and a2 whole on the CPU: {heard} frames");
    assert_eq!(fake.calls().iter().filter(|c| matches!(c, Call::DelayPadding(576, _))).count(), 2, "x and y from their starts: {:?}", fake.calls());
    rig.engine.stop();
}

// ---- a play head that makes no sense ----

/// Two songs of `secs` on one gapless track, both written, a second played; head moved at clock pace.
fn two_on_the_chip(d: &Path, secs: u32) -> Option<(Rig, Fake)> {
    two_on_the_chip_with(d, secs, app(), false)
}

/// `restarts`: the track's counts start from nought at each join, as Android's offloaded track does.
fn two_on_the_chip_with(d: &Path, secs: u32, app: impl App + Send + 'static, restarts: bool) -> Option<(Rig, Fake)> {
    if !ffmpeg() {
        return None;
    }
    let (a, b) = (mp3(d, "a", secs, 440), mp3(d, "b", secs, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    if restarts {
        fake.restart_counts_at_joins();
    }
    fake.pace(Some(1.0));
    let ms = secs as i64 * 1000;
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), ms), ("b".into(), "mp3".into(), ms)], app, Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    let both = 2 * secs as u64 * 44_100;
    assert!(written_up_to(&rig, &fake, both), "both written: {}", fake.written());
    assert_eq!(fake.written(), both, "both written, not a frame more");
    rig.run(1_200);
    fake.advance(44_100);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= 990), "{:?}", rig.engine.status());
    Some((rig, fake))
}

/// Runs the clock until `frames` were written to the offload track, within its first minute.
fn written_up_to(rig: &Rig, fake: &Fake, frames: u64) -> bool {
    rig.time.until(Duration::from_secs(60).saturating_sub(Duration::from_millis(rig.now_ms() as u64)), || fake.written() >= frames)
}

/// Waits until the engine read the queued head values.
fn read_all(rig: &Rig, fake: &Fake) {
    assert!(rig.wait(5, |_| fake.0.lock().readings.is_empty()), "the engine read the play head");
    rig.run(400);
}

#[test]
fn bad_head_skips_no_song() {
    // On Android's track: a reading back away from a join is a bad read or a restart, not a correction.
    let d = dir();
    let Some((rig, fake)) = two_on_the_chip_with(&d, 20, app(), true) else { return };
    // A failed call, zero, another failure: a second into a, b after it on the track.
    fake.read_as(&[None, Some(0), None]);
    read_all(&rig, &fake);
    let s = rig.engine.status();
    assert!(!rig.heard_song("b") && s.index == Some(0) && s.offloaded(), "still a, on the chip: {s:?} {:?}", rig.events.lock());
    assert!((990..=1_100).contains(&s.position_ms), "where the ear was: {s:?}");
    let notes = fake.notes();
    assert!(notes.iter().any(|n| n.contains("could not be read")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("read 0 after 44100, not at a join")), "{notes:?}");
    // With the true count back, b starts where a ends.
    fake.pace(None);
    fake.advance(19 * 44_100 + 100);
    assert!(rig.wait(5, |r| r.heard_song("b")), "{:?}", rig.events.lock());
    let at = rig.engine.status().position_ms;
    assert!((0..100).contains(&at), "at the start of b: {at}");
    rig.engine.stop();

    // Head restart after pause skips no song.
    let d = dir();
    let Some((rig, fake)) = two_on_the_chip_with(&d, 20, app(), true) else { return };
    rig.engine.pause();
    assert!(rig.wait(5, |r| r.engine.status().state == State::Paused));
    // Standby while paused restarts the count.
    fake.count_again();
    rig.engine.play();
    assert!(rig.wait(5, |r| r.engine.status().state == State::Playing));
    rig.run(400);
    fake.advance(13_230);
    rig.run(400);
    fake.read_as(&[]);
    rig.run(100);
    let s = rig.engine.status();
    assert!(!rig.heard_song("b") && s.index == Some(0) && s.offloaded(), "still a: {s:?} {:?}", rig.events.lock());
    assert!((1_250..=1_450).contains(&s.position_ms), "a second and 300 ms into a: {s:?}");
    assert!(fake.notes().iter().any(|n| n.contains("counts again from nought")), "{:?}", fake.notes());
    fake.pace(None);
    fake.advance(19 * 44_100 - 13_230 + 100);
    assert!(rig.wait(5, |r| r.heard_song("b")), "{:?}", rig.events.lock());
    let at = rig.engine.status().position_ms;
    assert!((0..100).contains(&at), "at the start of b: {at}");
    rig.engine.stop();
}

#[test]
fn bad_chip_hands_to_cpu() {
    let d = dir();
    let app = Logged::new();
    let Some((rig, fake)) = two_on_the_chip_with(&d, 20, app.clone(), false) else { return };
    // A 10 s jump, a failed call, the jump again.
    fake.read_as(&[Some(11 * 44_100), None, Some(11 * 44_100)]);
    assert!(rig.wait(10, |r| !r.engine.status().offloaded() && r.card.heard.lock().len() > 44_100), "the CPU took over: {:?}", rig.engine.status());
    let s = rig.engine.status();
    assert!(!rig.heard_song("b") && s.index == Some(0), "a, on the CPU: {s:?} {:?}", rig.events.lock());
    assert!(s.position_ms >= 990 && s.position_ms < 11_000, "from where the ear was, not where the head said: {s:?}");
    // Why the CPU took over.
    let log = app.log();
    let why = log.iter().filter_map(|l| l.strip_prefix("playing on the CPU: ")).next().unwrap_or_default();
    assert!(why.contains("could not be followed") && why.contains("ahead of the clock"), "{why}: {log:?}");
    assert!(fake.notes().iter().any(|n| n.starts_with("offload given up")), "{:?}", fake.notes());
    rig.engine.stop();

    // Counts stuck at zero while the platform keeps asking: after the slack, the CPU takes over at the
    // clock's position.
    let d = dir();
    let Some((rig, fake)) = two_on_a_phone(&d, 30, false, true) else { return };
    let took = rig.time.until(Duration::from_secs(30), || !rig.engine.status().offloaded() && rig.card.heard.lock().len() > 2 * 44_100);
    assert!(took, "the CPU took over: {:?} {:?}", rig.engine.status(), fake.notes());
    let s = rig.engine.status();
    assert!(s.index == Some(0) && !rig.heard_song("b"), "a, on the CPU: {s:?}");
    // About 12 s in: the slack plus what the CPU played since.
    assert!((10_000..=14_000).contains(&s.position_ms), "where the clock puts the ear, not at nought: {s:?}");
    let notes = fake.notes();
    let given_up = notes.iter().find(|n| n.starts_with("offload given up, the CPU plays on from")).cloned().unwrap_or_default();
    assert!(given_up.contains("play head stood at 0") && given_up.contains("asked for more") && given_up.contains("where the clock puts the ear"), "{notes:?}");
    // No silence before the takeover.
    assert_eq!(fake.starved_ms(), 0, "{notes:?}");
    rig.engine.stop();

    // A real stall is given up; the CPU takes over at the last count, never ahead of it.
    let d = dir();
    let Some((rig, fake)) = two_on_a_small_grant(&d, 60, KB32, DSP) else { return };
    assert!(rig.time.until(Duration::from_secs(40), || fake.0.lock().head >= 20 * 44_100), "on the chip: {:?}", fake.notes());
    rig.run(300);
    let stopped_ms = {
        let mut c = fake.0.lock();
        c.stalled = true;
        (c.head * 1000 / 44_100) as i64
    };
    let took = rig.time.until(Duration::from_secs(60), || !rig.engine.status().offloaded());
    let notes = fake.notes();
    assert!(took, "the CPU took over: {:?} {notes:?}", rig.engine.status());
    let s = rig.engine.status();
    assert_eq!(s.index, Some(0), "{s:?}");
    // At the track's position or just before, not the clock's.
    assert!(s.position_ms <= stopped_ms + 50 && s.position_ms >= stopped_ms - 1_000, "the CPU at {} ms, the chip stopped at {stopped_ms} ms: {notes:?}", s.position_ms);
    let given_up = notes.iter().find(|n| n.starts_with("offload given up")).cloned().unwrap_or_default();
    assert!(given_up.contains("asked for nothing") && given_up.contains("where the chip"), "{notes:?}");
    rig.engine.stop();

    // Refused end of stream hands to cpu.
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 10, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(MP3_ONLY);
    fake.0.lock().refuse_eos = 100;
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 10_000)], self::app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| !r.engine.status().offloaded() && r.card.heard.lock().len() > 44_100), "the CPU took over: {:?}", rig.engine.status());
    let why = rig.engine.status().pcm_why.unwrap_or_default();
    assert!(why.contains("would not take the end of stream"), "{why}");
    assert!(!fake.calls().contains(&Call::EndOfStream));
    rig.engine.stop();
}

#[test]
fn late_presented_ends_no_song() {
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 20, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(MP3_ONLY);
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 20_000)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.calls().contains(&Call::EndOfStream)), "{:?}", fake.calls());
    // A seek near the end: the new track accepts its end of stream on the third try, and meanwhile
    // "presented" arrives about the previous track.
    fake.0.lock().refuse_eos = 2;
    rig.engine.seek(18_000);
    assert!(rig.wait(5, |_| opens(&fake) == 2 && fake.written() > 0), "{:?}", fake.calls());
    fake.0.lock().stale_presented = true;
    fake.read_as(&[]);
    rig.run(300);
    assert!(!rig.events.lock().contains(&Event::State(State::Ended)), "not ended by a word about another end of stream");
    assert!(rig.wait(5, |_| fake.calls().iter().filter(|c| **c == Call::EndOfStream).count() == 2), "said again until taken: {:?}", fake.calls());
    rig.run(200);
    let s = rig.engine.status();
    assert!(s.state == State::Playing && s.offloaded(), "{s:?}");
    // Ended, with a perf note saying how.
    fake.advance(3 * 44_100);
    assert!(rig.wait(5, |r| r.events.lock().contains(&Event::State(State::Ended))), "{:?}", rig.events.lock());
    let notes = fake.notes();
    assert!(notes.iter().any(|n| n.contains("would not take the end of stream while its track played (2 of 3)")), "{notes:?}");
    assert!(notes.iter().any(|n| n.starts_with("a ended by the play head")), "{notes:?}");
    rig.engine.stop();
}

#[test]
fn track_holds_at_most_four_minutes() {
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 300, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(MP3_ONLY);
    // A track granting four times the request: a whole five-minute song at once.
    fake.0.lock().takes = 4;
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 300_000)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |_| fake.written() >= 240 * 44_100), "{}", fake.written());
    rig.run(300);
    let written = fake.written();
    // Four minutes plus the last 256 KB write.
    assert!(written <= 257 * 44_100, "four minutes ahead at most: {} s", written / 44_100);
    assert!(!fake.calls().contains(&Call::EndOfStream), "the song is not written to its end yet");
    // Under 30 s left: the rest is written.
    fake.advance(written - 20 * 44_100);
    assert!(rig.wait(5, |_| fake.written() == 300 * 44_100), "{}", fake.written());
    assert!(rig.wait(5, |_| fake.calls().contains(&Call::EndOfStream)));
    rig.engine.stop();
}

/// Offloaded, the engine sleeps for minutes; `look` reads the offload track's position at once.
#[test]
fn look_reads_offload_place() {
    let d = dir();
    let Some((rig, fake)) = two_on_the_chip(&d, 20) else { return };
    // Ten seconds play without waking the engine.
    rig.run(10_000);
    fake.advance_quietly(10 * 44_100);
    let stale = rig.engine.status();
    assert!(stale.offloaded() && stale.position_ms < 2_000, "the engine has not looked: {stale:?}");
    rig.engine.look();
    // Within 20 ms, not at the next wake.
    assert!(rig.time.until(Duration::from_millis(20), || rig.engine.status().position_ms >= 10_990), "{:?}", rig.engine.status());
    let s = rig.engine.status();
    assert!(s.offloaded() && s.index == Some(0) && s.position_ms <= 11_400, "eleven seconds into a, on the chip: {s:?}");
    assert!(!fake.notes().iter().any(|n| n.contains("ahead of the clock")), "{:?}", fake.notes());
    rig.engine.stop();
}

#[test]
fn pause_after_sleep_keeps_place() {
    let d = dir();
    let Some((rig, fake)) = two_on_the_chip(&d, 20) else { return };
    // Paused before the engine looked again.
    rig.run(1_500);
    fake.advance_quietly(44_100);
    rig.engine.pause();
    assert!(rig.wait(5, |r| r.engine.status().state == State::Paused));
    rig.run(300);
    rig.engine.play();
    fake.read_as(&[]);
    read_all(&rig, &fake);
    let s = rig.engine.status();
    assert!(s.offloaded() && s.index == Some(0) && s.position_ms >= 1_990, "two seconds into a, still on the chip: {s:?}");
    assert!(!fake.notes().iter().any(|n| n.contains("ahead of the clock")), "{:?}", fake.notes());
    rig.engine.stop();
}

/// Two songs of `secs` on a Galaxy S22 offload track ([`Fake::phone`]).
fn two_on_a_phone(d: &Path, secs: u32, stamps: bool, head_stuck: bool) -> Option<(Rig, Fake)> {
    two_on_a_phone_with(d, secs, stamps, head_stuck, false)
}

/// [`two_on_a_phone`], with [`Fake::jittery`] timestamps if `jittery`.
fn two_on_a_phone_with(d: &Path, secs: u32, stamps: bool, head_stuck: bool, jittery: bool) -> Option<(Rig, Fake)> {
    if !ffmpeg() {
        return None;
    }
    let (a, b) = (mp3(d, "a", secs, 440), mp3(d, "b", secs, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    fake.phone(stamps, head_stuck);
    if jittery {
        fake.jittery();
    }
    let ms = secs as i64 * 1000;
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), ms), ("b".into(), "mp3".into(), ms)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    Some((rig, fake))
}

/// Both songs play through on the small track, offloaded, with no silence.
fn plays_through_on_the_phone(rig: &Rig, fake: &Fake, secs: u32) {
    let ended = rig.time.until(Duration::from_secs(2 * secs as u64 + 10), || rig.events.lock().contains(&Event::State(State::Ended)));
    assert!(ended, "{:?} {:?} {:?}", rig.engine.status(), fake.notes(), rig.events.lock());
    assert!(rig.heard_song("b"), "{:?}", rig.events.lock());
    assert_eq!(fake.written(), 2 * secs as u64 * 44_100, "every frame of both songs: {:?} {:?}", fake.notes(), fake.calls().iter().filter(|c| !matches!(c, Call::Write(..))).collect::<Vec<_>>());
    let head = fake.0.lock().head;
    assert_eq!(head, fake.written(), "all of it played");
    assert_eq!(fake.starved_ms(), 0, "never out of music: {:?}", fake.notes());
    assert_eq!(opens(fake), 1, "one track for both");
    assert!(rig.card.opened.lock().is_empty(), "the CPU's output was never opened");
    let notes = fake.notes();
    assert!(!notes.iter().any(|n| n.contains("given up")), "{notes:?}");
    // The grant note for the perf report.
    assert!(notes.iter().any(|n| n.contains("granted a track of 64 KB of the") && n.contains("topped up when the platform asks")), "{notes:?}");
}

/// Android's offloaded track counts from nought again at every gapless join. Holding both songs, it
/// lets the CPU sleep through the first, so the engine reads the count again only once the second plays:
/// that count is the second song's place, not the first's. A count that runs on is read as before.
#[test]
fn count_read_after_a_join_is_the_next_songs() {
    if !ffmpeg() {
        return;
    }
    let secs = 20;
    let join = secs as u64 * 44_100;
    for (stamps, restarts) in [(true, true), (false, true), (true, false), (false, false)] {
        let what = format!("timestamps {stamps}, count restarts at joins {restarts}");
        let d = dir();
        let (a, b) = (mp3(&d, "a", secs, 440), mp3(&d, "b", secs, 660));
        let server = Arc::new(Server::default());
        serve(&server, &[("a", &a), ("b", &b)]);
        let fake = Fake::new(MP3_ONLY);
        fake.phone(stamps, false);
        fake.0.lock().grant = None;
        if restarts {
            fake.restart_counts_at_joins();
        }
        let ms = secs as i64 * 1000;
        let rig = Rig::new(server, vec![("a".into(), "mp3".into(), ms), ("b".into(), "mp3".into(), ms)], app(), Some(fake.clone()), offload());
        rig.engine.play_at(0, 0);
        assert!(rig.time.until(Duration::from_secs(30), || fake.0.lock().head >= join - 44_100), "{what}");
        assert!(rig.engine.status().position_ms < 1_000, "{what}: the engine slept through a: {:?}", rig.engine.status());
        assert!(rig.time.until(Duration::from_secs(30), || fake.0.lock().head >= join + 3 * 44_100), "{what}");
        assert!(rig.heard_song("b"), "{what}: b is said: {:?}", rig.events.lock());
        rig.engine.look();
        rig.run(10);
        let s = rig.engine.status();
        assert!(s.offloaded() && s.index == Some(1) && (2_800..=3_300).contains(&s.position_ms), "{what}: three seconds into b: {s:?}");
        rig.engine.stop();
    }
}

/// A Pixel 8 playing Opus reset its timestamp about two seconds before the expected join.
/// The previous reading can be much older. A later handoff must not replay that song.
#[test]
fn early_opus_join_keeps_the_song_the_chip_is_playing() {
    let Some(d) = encoder() else { return };
    let opus = |name, hz| made(&d, name, 12, hz, &["-c:a", "libopus", "-b:a", "96k"], "opus");
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &opus("a", 440)), ("b", &opus("b", 660))]);
    let fake = Fake::new(&[(Coding::Opus, Support::Gapless)]);
    fake.restart_counts_at_joins();
    fake.pace(Some(1.0));
    fake.0.lock().stamps = true;
    let songs = ["b", "a", "b"].map(|id| (id.into(), "opus".into(), 12_000));
    let rig = Rig::new(server, songs.into(), app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(written_up_to(&rig, &fake, 30 * 48_000));
    let joins = fake.0.lock().joins.clone().unwrap();
    // One zero near the join, first held and then extrapolated until the real count returns.
    rig.run(8_500);
    fake.advance(8_500 * 48);
    rig.run(100);
    fake.0.lock().frozen_stamp = Some(0);
    fake.advance(100 * 48);
    rig.run(100);
    {
        let mut c = fake.0.lock();
        c.frozen_stamp = None;
        c.stale_stamp = Some((0, c.head));
    }
    for _ in 0..2 {
        fake.advance(100 * 48);
        rig.run(100);
    }
    fake.0.lock().stale_stamp = None;
    fake.advance(200 * 48);
    rig.run(10);
    assert!(!rig.heard_song("a") && rig.engine.status().position_ms == 9_000);

    // The chip starts the next song early, first by 2 s and then by 3.6 s.
    for (i, early_ms) in [2_000, 3_600].into_iter().enumerate() {
        let in_song = fake.0.lock().counted();
        rig.run(12_000 - in_song / 48 - early_ms);
        let head = fake.0.lock().head;
        fake.advance(joins[i] - head + 40 * 48);
        rig.run(100);
        fake.advance(100 * 48);
        rig.run(10);
        let s = rig.engine.status();
        assert!(s.offloaded() && s.index == Some(i + 1) && (130..=160).contains(&s.position_ms), "{s:?} {:?}", fake.notes());
        rig.run(5_860);
        fake.advance(5_860 * 48);
        rig.run(10);
    }
    fake.tear_down();
    assert!(rig.wait(5, |r| r.card.heard.lock().len() >= 48_000));
    assert!(rig.events.lock().contains(&Event::Placed { index: 2, ms: 6_000 }), "{:?}", rig.events.lock());
    rig.engine.look();
    rig.run(10);
    let s = rig.engine.status();
    let played_ms = rig.card.heard.lock().len() as i64 / (2 * 48);
    assert!(s.index == Some(2) && s.position_ms.abs_diff(6_000 + played_ms) <= 10, "{s:?} after {played_ms} ms on the CPU");
    // Count rising zero crossings on the left channel in the first half second on the CPU.
    let crossings = left_cycles(&rig.card.heard.lock()[..48_000]);
    assert!((320..=340).contains(&crossings), "expected half a second of b at 660 Hz, got {crossings} cycles");
    rig.engine.stop();
}

/// A count that runs on from the open but lags the clock (the output stood still a while and plays on
/// from where it stopped, as a cast device rebuffering does) is where the output is: the first song plays
/// on there, though counted from the join it lags by it would be on the next song.
#[test]
fn a_lagging_count_near_a_join_stays_on_its_song() {
    let d = encoder().expect("ffmpeg makes the songs");
    let (a, b) = (mp3(&d, "a", 3, 440), mp3(&d, "b", 3, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    fake.phone(false, false);
    fake.0.lock().grant = None;
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 3_000), ("b".into(), "mp3".into(), 3_000)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.time.until(Duration::from_secs(30), || fake.0.lock().head >= 44_100), "{:?}", fake.notes());
    rig.engine.look();
    rig.run(10);
    fake.0.lock().stalled = true;
    rig.run(3_000);
    fake.0.lock().stalled = false;
    let resumed = fake.0.lock().head;
    assert!(rig.time.until(Duration::from_secs(30), || fake.0.lock().head >= resumed + 22_050), "{:?}", fake.notes());
    rig.engine.look();
    rig.run(10);
    let heard_ms = (fake.0.lock().head * 1000 / 44_100) as i64;
    let s = rig.engine.status();
    assert!(s.index == Some(0) && (heard_ms - 100..=heard_ms + 50).contains(&s.position_ms), "a at {heard_ms} ms: {s:?} {:?}", fake.notes());
    assert!(!rig.heard_song("b"), "{:?}", rig.events.lock());
    rig.engine.stop();
}

/// A count that never restarts, read near the join and then corrected back past the jitter (a cast's
/// count extrapolated, then re-anchored by a late status): the first song plays on, and the next is
/// counted from its join once the output reaches it.
#[test]
fn a_count_corrected_back_near_a_join_stays_on_its_song() {
    let d = encoder().expect("ffmpeg makes the songs");
    let (a, b) = (mp3(&d, "a", 3, 440), mp3(&d, "b", 3, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    fake.phone(false, false);
    fake.0.lock().grant = None;
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 3_000), ("b".into(), "mp3".into(), 3_000)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.time.until(Duration::from_secs(30), || fake.0.lock().head >= 123_480), "{:?}", fake.notes());
    rig.engine.look();
    rig.run(10);
    fake.read_as(&[Some(4_410)]);
    rig.engine.look();
    rig.run(10);
    let s = rig.engine.status();
    assert!(s.index == Some(0) && !rig.heard_song("b"), "still a: {s:?} {:?}", fake.notes());
    assert!(rig.time.until(Duration::from_secs(30), || fake.0.lock().head >= 176_400), "{:?}", fake.notes());
    rig.engine.look();
    rig.run(10);
    let s = rig.engine.status();
    assert!(s.index == Some(1) && (900..=1_100).contains(&s.position_ms), "a second into b: {s:?} {:?}", fake.notes());
    rig.engine.stop();
}

#[test]
fn small_track_place() {
    let d = dir();
    let secs = 30;
    let Some((rig, fake)) = two_on_a_phone(&d, secs, true, true) else { return };
    // At 10 s the position follows the timestamp, not the stuck head.
    assert!(rig.time.until(Duration::from_secs(20), || fake.0.lock().head >= 10 * 44_100));
    rig.run(100);
    let s = rig.engine.status();
    // As of the last wake (about two per track fill).
    assert!(s.offloaded() && s.index == Some(0) && (7_000..=10_200).contains(&s.position_ms), "{s:?}");
    plays_through_on_the_phone(&rig, &fake, secs);
    rig.engine.stop();

    // Small track without timestamps uses head.
    let d = dir();
    let secs = 30;
    let Some((rig, fake)) = two_on_a_phone(&d, secs, false, false) else { return };
    plays_through_on_the_phone(&rig, &fake, secs);
    rig.engine.stop();
}

#[test]
fn still_timestamp_gives_way_to_head() {
    let d = dir();
    let secs = 30;
    let Some((rig, fake)) = two_on_a_phone(&d, secs, true, false) else { return };
    assert!(rig.time.until(Duration::from_secs(10), || fake.0.lock().head >= 3 * 44_100));
    // The timestamp freezes; the play head moves on.
    let at = fake.0.lock().head;
    fake.0.lock().frozen_stamp = Some(at);
    plays_through_on_the_phone(&rig, &fake, secs);
    assert!(fake.notes().iter().any(|n| n.contains("the play head is followed instead")), "{:?}", fake.notes());
    rig.engine.stop();
}

#[test]
fn jittery_timestamp_keeps_place() {
    let d = dir();
    let secs = 20;
    let Some((rig, fake)) = two_on_a_phone_with(&d, secs, true, true, true) else { return };
    // The reported position never runs ahead of what was presented. Regression: jitter taken as a
    // restart put it 160-320 ms ahead.
    let mut ahead_ms = 0i64;
    let mut looked = 0;
    let mut watch = |rig: &Rig| {
        // The engine reads the count every step.
        fake.0.lock().wake();
        let s = rig.engine.status();
        let (head, flushes) = {
            let c = fake.0.lock();
            (c.head, c.flushes)
        };
        // a before the skip, b from zero after the flush.
        if s.offloaded() && !s.switching && s.state == State::Playing && s.index == Some(flushes as usize) {
            let truth = (head * 1000 / 44_100) as i64;
            ahead_ms = ahead_ms.max(s.position_ms - truth);
            looked += 1;
        }
    };
    assert!(rig.time.until(Duration::from_secs(20), || {
        watch(&rig);
        fake.0.lock().head >= 5 * 44_100
    }));
    let at = rig.engine.status().position_ms;
    assert!((4_000..=5_100).contains(&at), "five seconds into a, not further: {at} {:?} {:?}", fake.notes(), rig.engine.status());
    // A skip: after the flush the first timestamps are a's stale count.
    rig.engine.go_to(1, 0);
    let ended = rig.time.until(Duration::from_secs(secs as u64 + 10), || {
        watch(&rig);
        rig.events.lock().contains(&Event::State(State::Ended))
    });
    let notes = fake.notes();
    assert!(ended, "{:?} {notes:?}", rig.engine.status());
    assert!(looked > 20, "the ear was looked at often: {looked}");
    assert!(ahead_ms <= 20, "the ear {ahead_ms} ms ahead of the chip: {notes:?}");
    assert!(rig.heard_song("b"));
    let c = fake.0.lock();
    // b ends within the 100 ms end slack, not earlier.
    assert!(c.flushes == 1 && c.head + 4_410 >= secs as u64 * 44_100, "all of b played on the flushed track: {}", c.head);
    drop(c);
    assert_eq!(fake.starved_ms(), 0, "never out of music: {notes:?}");
    assert!(rig.card.opened.lock().is_empty(), "the CPU's output was never opened");
    assert!(!notes.iter().any(|n| n.contains("given up") || n.contains("counts again from nought")), "no count taken as started again: {notes:?}");
    // The stale readings are noted; the steps back only once, at the song's end.
    let of_count: Vec<&String> = notes.iter().filter(|n| !n.contains("granted a track") && !n.contains(" ended ")).collect();
    assert!(of_count.len() <= 2 && of_count.iter().all(|n| n.contains("ahead of the clock")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains(" ended ") && n.contains("a moment back")), "{notes:?}");
    rig.engine.stop();
}

#[test]
fn offload_next_one_song_per_press() {
    let Some(d) = encoder() else { return };
    let ids = ["a", "b", "c", "d", "e"];
    let files: Vec<Vec<u8>> = ids.iter().enumerate().map(|(k, id)| mp3(&d, id, 10, 440 + 110 * k as u32)).collect();
    for gap in [0u64, 150] {
        let server = Arc::new(Server::default());
        serve(&server, &ids.iter().zip(&files).map(|(id, f)| (*id, f.as_slice())).collect::<Vec<_>>());
        let fake = Fake::new(MP3_ONLY);
        let songs = ids.iter().map(|id| (id.to_string(), "mp3".to_string(), 10_000)).collect();
        let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
        rig.engine.play_at(0, 0);
        assert!(rig.wait(10, |_| fake.written() > 0));
        fake.advance(2 * 44_100);
        assert!(rig.wait(5, |r| r.engine.status().position_ms >= 1_900));
        let mut last = 0;
        for to in 1..=3 {
            last = rig.engine.go_to(to, 0);
            rig.run(gap);
        }
        assert!(rig.wait(5, |r| r.engine.status().index == Some(3)), "gap {gap}: {:?}", rig.events.lock());
        // A second into d.
        assert!(rig.wait(5, |_| fake.written() > 0));
        fake.advance(44_100);
        rig.run(300);
        let events = rig.events.lock().clone();
        let said: Vec<(usize, u64)> = events.iter().filter_map(|e| if let Event::Song { index, jumps, .. } = e { Some((*index, *jumps)) } else { None }).collect();
        let after: Vec<usize> = said.iter().filter(|s| s.1 >= last).map(|s| s.0).collect();
        assert_eq!(after, vec![3], "gap {gap}: d once after the last press: {said:?}");
        assert!(said.windows(2).all(|w| w[0].0 < w[1].0), "gap {gap}: forwards only: {said:?}");
        let s = rig.engine.status();
        assert_eq!(s.index, Some(3), "gap {gap}");
        assert!((900..2_000).contains(&s.position_ms), "gap {gap}: a second into d: {}", s.position_ms);
        rig.engine.stop();
    }
}

// ---- the transition settings and offload, changed while music plays ----

/// A shared `sim::App` the test changes and reads while playing.
#[derive(Clone)]
/// The second field, above 0, is where every plan enters its incoming song, µs.
struct Watched(Arc<Mutex<sim::App>>, Arc<Mutex<i64>>);

impl Watched {
    fn automix() -> Watched {
        let mut a = sim::App::new();
        a.prefs = nori_player::transitions::TransitionPrefs { auto_mix: true, auto_mix_max_s: 6, ..sim::prefs_off() };
        Watched(Arc::new(Mutex::new(a)), Arc::default())
    }

    fn log(&self) -> Vec<String> {
        self.0.lock().log.clone()
    }
}

impl Host for Watched {
    fn plan_for(&mut self, id_key: &ItemKey, seq: u64) -> Option<Plan> {
        let id = id_key.id.as_str();
        let skip = *self.1.lock();
        self.0.lock().plan_for(&ItemKey::own(id), seq).map(|p| if skip > 0 { Plan { mixer: TransitionPlan { in_start_ms: skip / 1000, ..p.mixer }, ..p } } else { p })
    }
    fn wants_analysis(&mut self, id_key: &ItemKey) -> Option<u64> {
        let id = id_key.id.as_str();
        self.0.lock().wants_analysis(&ItemKey::own(id))
    }
    fn analysed(&mut self, id_key: &ItemKey, a: Analyzer, channels: usize, frames: u64, rate: u32) {
        let id = id_key.id.as_str();
        self.0.lock().analysed(&ItemKey::own(id), a, channels, frames, rate)
    }
    fn log(&mut self, message: &str) {
        self.0.lock().log(message)
    }
    fn now_ms(&self) -> i64 {
        self.0.lock().now_ms()
    }
}

impl App for Watched {
    fn clock(&mut self, now_ms: i64) {
        self.0.lock().clock(now_ms)
    }
    fn auto_mix(&self) -> bool {
        false
    }
    fn window<S: nori_player::pipeline::Songs>(&mut self, songs: &S, ids: &[ItemKey], seqs: &[u64], shuffling: bool) {
        self.0.lock().window(songs, ids, seqs, shuffling)
    }
    fn measure_ahead<S: nori_player::pipeline::Songs>(&mut self, _: &mut S, _: &[ItemKey]) {}
}

fn automix() -> Settings {
    Settings { auto_mix: true, ..offload() }
}

#[test]
fn webm_pair_plays_through_its_mix() {
    let d = dir();
    let encoder = ["-c:a", "libopus", "-b:a", "128k"];
    let (a, b) = (made(&d, "a", 40, 440, &encoder, "webm"), made(&d, "b", 30, 660, &encoder, "webm"));
    let server = Arc::new(Server::default());
    serve(&server, &[("yt-a", &a), ("yt-b", &b)]);
    let app = Watched::automix();
    let songs = vec![("yt-a".into(), String::new(), 40_000), ("yt-b".into(), String::new(), 30_000)];
    let rig = Rig::new(server, songs, app.clone(), None, automix());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(80, |r| r.events.lock().contains(&Event::State(State::Ended))), "{:?}", app.log());
    let heard = rig.card.heard.lock();
    let format = rig.card.opened.lock()[0];
    let seconds = heard.len() as f64 / format.channels as f64 / format.rate as f64;
    assert!((62.0..70.5).contains(&seconds), "both songs heard with only the mix overlapping: {seconds} s");
    assert!(app.log().iter().any(|l| l.contains("mixing: the next track arrived")), "{:?}", app.log());
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Error { .. })), "{:?}", rig.events.lock());
    rig.engine.stop();
}

#[test]
fn automix_toggles_offload() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 40, 440), mp3(&d, "b", 30, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    let app = Watched::automix();
    let songs = vec![("a".into(), "mp3".into(), 40_000), ("b".into(), "mp3".into(), 30_000)];
    let rig = Rig::new(server, songs, app.clone(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().offloaded() && fake.written() > 0), "{:?}", rig.engine.status().pcm_why);
    fake.advance(5 * 44_100);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= 4_900), "{:?}", rig.engine.status());
    // The offload track cannot mix: the CPU takes over at once, not at the next song.
    rig.engine.set_settings(automix());
    rig.engine.replan();
    assert!(rig.wait(10, |r| !r.engine.status().offloaded() && r.card.heard.lock().len() > 2 * 44_100), "the CPU took over: {:?}", rig.engine.status());
    assert!(fake.calls().contains(&Call::Close), "the chip's track was let go");
    assert_eq!(rig.engine.status().pcm_why.as_deref(), Some("AutoMix is on"));
    let s = rig.engine.status();
    assert!(s.index == Some(0) && s.position_ms >= 5_000, "a from where the ear was: {s:?}");
    assert!(rig.wait(20, |r| r.events.lock().contains(&Event::State(State::Ended))), "{:?}", app.log());
    let log = app.log();
    assert!(log.iter().any(|l| l.contains("transition a -> b")), "{log:?}");
    assert!(log.iter().any(|l| l.contains("mixing: the next track arrived")), "{log:?}");
    rig.engine.stop();

    // Automix off returns to offload with the next song.
    let d = dir();
    let (a, b) = (mp3(&d, "a", 60, 440), mp3(&d, "b", 30, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    let app = Watched::automix();
    let songs = vec![("a".into(), "mp3".into(), 60_000), ("b".into(), "mp3".into(), 30_000)];
    let rig = Rig::new(server, songs, app.clone(), Some(fake.clone()), automix());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.card.heard.lock().len() > 2 * 44_100), "the CPU plays a");
    assert!(!rig.engine.status().offloaded());
    app.0.lock().prefs = sim::prefs_off();
    rig.engine.set_settings(offload());
    rig.engine.replan();
    assert!(rig.wait(70, |r| r.engine.status().offloaded()), "{:?}", rig.engine.status().pcm_why);
    assert_eq!(rig.engine.status().index, Some(1), "the CPU played a to its end");
    let heard = rig.card.heard.lock().len() / 2;
    assert!(heard.abs_diff(60 * 44_100) < 44_100 / 2, "a whole, and none of b: {heard} frames");
    rig.engine.stop();
}

/// Offloaded with AutoMix off; the equalizer goes on (CPU takeover), then AutoMix a few seconds later.
#[test]
fn automix_on_after_equalizer_mixes() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 40, 440), mp3(&d, "b", 30, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    let app = Watched::automix();
    app.0.lock().prefs = sim::prefs_off();
    let songs = vec![("a".into(), "mp3".into(), 40_000), ("b".into(), "mp3".into(), 30_000)];
    let rig = Rig::new(server, songs, app.clone(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().offloaded() && fake.written() > 0), "{:?}", rig.engine.status().pcm_why);
    fake.advance(5 * 44_100);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= 4_900), "{:?}", rig.engine.status());
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
    rig.engine.set_settings(Settings { sound: eq.clone(), ..offload() });
    assert!(rig.wait(10, |r| !r.engine.status().offloaded() && r.card.heard.lock().len() > 2 * 44_100), "the CPU took over: {:?}", rig.engine.status());
    rig.run(1_000);
    app.0.lock().prefs = Watched::automix().0.lock().prefs;
    rig.engine.set_settings(Settings { sound: eq, ..automix() });
    rig.engine.replan();
    assert!(rig.wait(40, |r| r.events.lock().contains(&Event::State(State::Ended))), "{:?}", app.log());
    let log = app.log();
    assert!(log.iter().any(|l| l.contains("transition a -> b")), "{log:?}");
    assert!(log.iter().any(|l| l.contains("mixing: the next track arrived")), "{log:?}");
    rig.engine.stop();
}

#[test]
fn offload_setting_moves_song() {
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 60, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let fake = Fake::new(MP3_ONLY);
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 60_000)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().offloaded() && fake.written() > 0), "{:?}", rig.engine.status().pcm_why);
    assert!(rig.wait(5, |r| { fake.advance(4_410); r.engine.status().position_ms >= 4_900 }), "{:?}", rig.engine.status());
    rig.engine.set_settings(Settings::default());
    assert!(rig.wait(10, |r| !r.engine.status().offloaded() && r.card.heard.lock().len() > 44_100), "the CPU took over");
    assert_eq!(rig.engine.status().pcm_why.as_deref(), Some("offload is off in the settings"));
    assert!(rig.engine.status().position_ms >= 4_900, "{:?}", rig.engine.status());
    rig.engine.set_settings(offload());
    back_on_the_chip(&rig);
    rig.engine.stop();
}

// ---- CPU takeover at the offload track's real position ----

/// What happened offloaded before the equalizer went on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Before {
    Played,
    /// 5 s, 2 s paused, 5 s.
    PausedAndResumed,
    /// 5 s, a skip to b, the equalizer on 0.5 s into b.
    Skipped,
}

/// On a Galaxy S22 offload track (jittery timestamps if `jittery`) the equalizer goes on: the CPU takes
/// over at the track's position and plays on, status and events following.
fn equalizer_on_a_phone(jittery: bool, before: Before) {
    let d = dir();
    let secs = 30;
    let Some((rig, fake)) = two_on_a_phone_with(&d, secs, true, true, jittery) else { return };
    rig.engine.position_updates(Some(Duration::from_millis(250)));
    let head = || fake.0.lock().head;
    let played = |frames: u64| rig.time.until(Duration::from_secs(40), || head() >= frames);
    let song = match before {
        Before::Played => {
            assert!(played(10 * 44_100));
            0
        }
        Before::PausedAndResumed => {
            assert!(played(5 * 44_100));
            rig.engine.pause();
            rig.run(2_000);
            assert!(!fake.0.lock().playing, "paused");
            rig.engine.play();
            assert!(played(10 * 44_100));
            0
        }
        Before::Skipped => {
            assert!(played(5 * 44_100));
            rig.engine.go_to(1, 0);
            // Past the first 300 ms of start glitches.
            assert!(rig.time.until(Duration::from_secs(10), || fake.0.lock().flushes == 1 && head() >= 44_100 / 2), "b on the chip");
            1
        }
    };
    let s = rig.engine.status();
    assert!(s.offloaded() && s.index == Some(song), "{s:?} {:?}", fake.notes());
    let events_before = rig.events.lock().len();
    // The track moves with the clock: here is the position when the settings arrive.
    let chip_ms = (head() * 1000 / 44_100) as i64;
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
    let asked_at = rig.now_ms();
    rig.engine.set_settings(Settings { sound: eq, ..offload() });
    // The CPU plays at once, not at the next top-up.
    assert!(rig.time.until(Duration::from_secs(10), || !rig.engine.status().offloaded() && !rig.card.heard.lock().is_empty()));
    assert!(rig.now_ms() - asked_at <= 300, "the CPU played {} ms after the equalizer went on: {:?}", rig.now_ms() - asked_at, fake.notes());
    let took = rig.time.until(Duration::from_secs(10), || !rig.engine.status().offloaded() && rig.card.heard.lock().len() >= 2 * 44_100 / 2);
    assert!(took, "the CPU took over: {:?} {:?}", rig.engine.status(), fake.notes());
    assert!(fake.calls().contains(&Call::Close) && !fake.0.lock().playing);
    let s = rig.engine.status();
    let cpu_ms = (rig.card.heard.lock().len() / 2 * 1000 / 44_100) as i64;
    let notes = fake.notes();
    assert!(s.index == Some(song) && s.state == State::Playing, "{s:?}");
    // The takeover point in the perf note is where the track was (not the last read, nor the end of
    // what was written).
    let left = notes.iter().find(|n| n.starts_with("offload: left at ")).cloned().unwrap_or_default();
    assert!(left.contains("chip said") && left.contains("written"), "the handoff noted: {notes:?}");
    let left_ms: i64 = left["offload: left at ".len()..].split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(-1);
    let lead = nori_engine::REMAKE_LEAD_MS;
    assert!((left_ms - chip_ms - lead).abs() <= 50, "the CPU took {song} over from {left_ms} ms, the chip was at {chip_ms} ms {lead} ms before: {notes:?}");
    // The status runs on from there.
    assert!(s.position_ms <= left_ms + cpu_ms + 50 && s.position_ms >= left_ms + cpu_ms - 300, "from {left_ms} ms, {cpu_ms} ms played: {s:?}");
    rig.run(3_000);
    let later = rig.engine.status();
    assert!(later.index == Some(song) && later.state == State::Playing && !later.offloaded(), "{later:?}");
    assert!((later.position_ms - s.position_ms - 3_000).abs() <= 100, "three seconds on: {s:?} {later:?}");
    // No song change nor end; positions continue from the track's.
    let events: Vec<Event> = rig.events.lock()[events_before..].to_vec();
    assert!(!events.iter().any(|e| matches!(e, Event::Song { index, .. } if *index != song) || *e == Event::State(State::Ended)), "{events:?}");
    // The takeover position is said once, so clients running their own clock re-anchor.
    let placed: Vec<(usize, i64)> = events.iter().filter_map(|e| if let Event::Placed { index, ms } = e { Some((*index, *ms)) } else { None }).collect();
    assert!(placed.len() == 1 && placed[0].0 == song && (placed[0].1 - left_ms).abs() <= 50, "placed at {left_ms} ms: {placed:?}");
    let positions: Vec<i64> = events.iter().filter_map(|e| if let Event::Position { index, ms, .. } = e { assert_eq!(*index, song); Some(*ms) } else { None }).collect();
    assert!(positions.len() >= 8, "{events:?}");
    assert!(positions.windows(2).all(|w| w[1] >= w[0] - 20), "onwards: {positions:?}");
    assert!(positions.iter().all(|&ms| ms >= chip_ms - 300 && ms <= later.position_ms + 50), "from where the chip was ({chip_ms} ms): {positions:?}");
    rig.engine.stop();
}

#[test]
fn equalizer_on_hands_to_cpu() {
    equalizer_on_a_phone(false, Before::Played);

    // Equalizer on hands jittery offload to cpu.
    equalizer_on_a_phone(true, Before::Played);

    // Equalizer on after pause hands to cpu.
    equalizer_on_a_phone(true, Before::PausedAndResumed);
    equalizer_on_a_phone(false, Before::PausedAndResumed);

    // Equalizer on after skip hands to cpu.
    equalizer_on_a_phone(true, Before::Skipped);
    equalizer_on_a_phone(false, Before::Skipped);
}

/// Repeated handovers to the CPU (equalizer on, then off and a pause to go back): each fades out on one side and in on the other,
/// no gap longer than a track start, position continuous.
#[test]
fn leaving_offload_has_no_gap() {
    let d = dir();
    let Some((rig, fake)) = two_on_a_phone(&d, 30, true, true) else { return };
    rig.engine.position_updates(Some(Duration::from_millis(100)));
    let head = || fake.0.lock().played;
    assert!(rig.time.until(Duration::from_secs(40), || head() >= 3 * 44_100), "on the chip");
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
    for round in 0..3 {
        let (t0, chip0, cpu0, calls0, seen) = (rig.time.clock.now_ns(), head(), rig.card.heard.lock().len(), fake.0.lock().calls.len(), rig.events.lock().len());
        assert!(rig.engine.status().offloaded(), "round {round}: on the chip");
        rig.engine.set_settings(Settings { sound: eq.clone(), ..offload() });
        rig.run(1_000);
        let s = rig.engine.status();
        assert!(!s.offloaded() && s.index == Some(0), "round {round}: the CPU took over: {s:?}");
        // Every frame of the time was played, offloaded then by the CPU.
        let (chip, cpu) = (head() - chip0, (rig.card.heard.lock().len() - cpu0) as u64 / 2);
        let due = ((rig.time.clock.now_ns() - t0) as u128 * 44_100 / 1_000_000_000) as u64;
        let gap_ms = due.saturating_sub(chip + cpu) * 1000 / 44_100;
        assert!(gap_ms <= 5, "round {round}: {gap_ms} ms of silence between the chip ({chip} frames) and the CPU ({cpu})");
        // The offload track faded out before release.
        let calls = fake.0.lock().calls[calls0..].to_vec();
        let close = calls.iter().position(|c| *c == Call::Close).expect("the chip's track let go");
        let fade: Vec<f32> = calls[..close].iter().filter_map(|c| if let Call::Volume(v) = c { Some(*v) } else { None }).collect();
        assert!(fade.len() >= 2 && fade.windows(2).all(|w| w[1] <= w[0]) && fade.last() == Some(&0.0), "round {round}: faded out: {fade:?}");
        // The CPU faded in from silence.
        let heard = rig.card.heard.lock()[cpu0..].to_vec();
        let loud = |s: &[f32]| s.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!(loud(&heard[..88]) * 4.0 < loud(&heard[4_410..4_498]), "round {round}: faded in");
        let places: Vec<i64> = rig.events.lock()[seen..].iter().filter_map(|e| if let Event::Position { ms, .. } = e { Some(*ms) } else { None }).collect();
        assert!(places.len() >= 2, "round {round}: missing position updates: {places:?}");
        assert!(places.windows(2).all(|w| w[1] >= w[0] - 20 && w[1] - w[0] <= 250), "round {round}: the place runs on: {places:?}");
        rig.engine.set_settings(offload());
        back_on_the_chip(&rig);
        rig.run(1_000);
    }
    rig.engine.stop();
}

/// A server sending no length (chunked transcode): the first `hold` bytes at once, the rest once `gate`
/// opens.
struct Unsized {
    files: Vec<(String, Arc<Vec<u8>>)>,
    hold: usize,
    gate: Arc<common::Gate>,
    clock: Virtual,
}

struct Trickle {
    file: Arc<Vec<u8>>,
    at: usize,
    hold: usize,
    gate: Arc<common::Gate>,
    clock: Virtual,
}

impl Read for Trickle {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.at >= self.hold {
            self.gate.hold(&self.clock);
        }
        let n = buf.len().min(self.file.len() - self.at);
        buf[..n].copy_from_slice(&self.file[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl ByteSource for Unsized {
    fn open(&self, url: &str, from: u64) -> Result<Body, nori_engine::OpenError> {
        let f = self.files.iter().find(|(u, _)| u == url).map(|(_, f)| f.clone()).ok_or("404")?;
        Ok(Body { start: from, len: None, reader: Box::new(Trickle { file: f, at: from as usize, hold: self.hold, gate: self.gate.clone(), clock: self.clock.clone() }) })
    }
}

struct UnsizedSongs(Arc<Unsized>, Vec<(String, String, i64)>);

impl Library for UnsizedSongs {
    fn locate(&mut self, id_key: &ItemKey) -> Result<Located, String> {
        let id = id_key.id.as_str();
        let (_, hint, ms) = self.1.iter().find(|(i, _, _)| i == id).cloned().ok_or("no such song")?;
        Ok(Located { source: Source::Url { url: id.to_string(), bytes: self.0.clone() }, hint: Some(hint), duration_ms: Some(ms), estimated: false, from_second: None })
    }

    fn about(&self, id_key: &ItemKey) -> WindowSong {
        let id = id_key.id.as_str();
        let ms = self.1.iter().find(|(i, _, _)| i == id).map_or(0, |s| s.2);
        WindowSong { id: ItemKey::own(id), title: id.into(), duration_ms: ms, ..Default::default() }
    }
}

/// Two songs of `secs` from [`Unsized`], nine tenths sent before the gate. None without ffmpeg.
fn unsized_rig(d: &Path, secs: u32, fake: Option<Fake>, settings: Settings) -> Option<(Rig, Arc<common::Gate>)> {
    if !ffmpeg() {
        return None;
    }
    let (a, b) = (mp3(d, "a", secs, 440), mp3(d, "b", secs, 660));
    let gate = Arc::new(common::Gate::default());
    let hold = a.len() * 9 / 10;
    let clock = Virtual::default();
    let server = Arc::new(Unsized { files: vec![("a".into(), Arc::new(a)), ("b".into(), Arc::new(b))], hold, gate: gate.clone(), clock: clock.clone() });
    let songs = vec![("a".to_string(), "mp3".to_string(), secs as i64 * 1000), ("b".to_string(), "mp3".to_string(), secs as i64 * 1000)];
    let queue = SharedQueue::default();
    queue.0.lock().set(songs.iter().map(|s| s.0.clone()).map(ItemKey::own).collect(), Some(0), false, 0);
    let card = Card::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    if let Some(f) = &fake {
        f.0.lock().clock = Some(clock.clone());
        card.pull.lock().chip = Some(f.clone());
    }
    let config = Config { memory_mb: 256, settings, ..Config::default() };
    let offload = fake.map(|f| Box::new(f) as Box<dyn OffloadOutput>);
    let engine = Engine::start_on(UnsizedSongs(server, songs), app(), queue.clone(), Box::new(card.clone()), offload, config, clock.clone(), move |e| seen.lock().push(e));
    engine.queue_changed();
    Some((Rig { engine, time: Stepper::new(clock, card.pull.clone()), card, queue, events }, gate))
}

#[test]
fn equalizer_on_unsized_song() {
    // An unsized, still-arriving song offloaded; the equalizer goes on: the CPU takes over at the track's
    // position (seeked, not treated as an unseekable station).
    let d = dir();
    let secs = 60;
    let fake = Fake::new(MP3_ONLY);
    fake.phone(true, true);
    let Some((rig, gate)) = unsized_rig(&d, secs, Some(fake.clone()), offload()) else { return };
    // Status is at most 100 ms old.
    rig.engine.position_updates(Some(Duration::from_millis(100)));
    rig.engine.play_at(0, 0);
    assert!(rig.time.until(Duration::from_secs(40), || fake.0.lock().head >= 8 * 44_100), "a on the chip: {:?} {:?}", rig.engine.status(), fake.notes());
    let chip_ms = (fake.0.lock().head * 1000 / 44_100) as i64;
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
    rig.engine.set_settings(Settings { sound: eq, ..offload() });
    let took = rig.time.until(Duration::from_secs(10), || !rig.engine.status().offloaded() && rig.card.heard.lock().len() >= 44_100);
    let events = rig.events.lock().clone();
    assert!(took, "the CPU took over: {:?} {:?} {events:?}", rig.engine.status(), fake.notes());
    assert!(!events.iter().any(|e| matches!(e, Event::Error { .. })), "{events:?}");
    rig.run(2_000);
    let s = rig.engine.status();
    let cpu_ms = (rig.card.heard.lock().len() / 2 * 1000 / 44_100) as i64;
    assert!(s.index == Some(0) && s.state == State::Playing, "a plays on: {s:?} {:?}", rig.events.lock());
    let lead = { let h = rig.card.heard.lock(); h.iter().position(|x| x.abs() > 1e-3).unwrap_or(h.len()) / 2 };
    assert!((s.position_ms - chip_ms - cpu_ms).abs() <= 150, "from where the chip was ({chip_ms} ms), {cpu_ms} ms played, {lead} silent: {s:?} {:?}", fake.notes());
    gate.open();
    rig.engine.stop();

    // On the CPU, an unsized arriving song: the equalizer remakes it by a seek, which plays on.
    let d = dir();
    let Some((rig, gate)) = unsized_rig(&d, 60, None, Settings::default()) else { return };
    rig.engine.position_updates(Some(Duration::from_millis(100)));
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().position_ms >= 5_000), "{:?} {:?}", rig.engine.status(), rig.events.lock());
    let before = rig.engine.status().position_ms;
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
    let asked_at = rig.now_ms();
    rig.engine.set_settings(Settings { sound: eq, ..Settings::default() });
    assert!(rig.time.until(Duration::from_secs(10), || rig.engine.status().chain()), "{:?}", rig.engine.status());
    assert!(rig.now_ms() - asked_at <= 300, "the chain came in {} ms after", rig.now_ms() - asked_at);
    rig.run(2_000);
    let s = rig.engine.status();
    let events = rig.events.lock().clone();
    assert!(!events.iter().any(|e| matches!(e, Event::Error { .. }) || matches!(e, Event::Song { index, .. } if *index != 0)), "{events:?}");
    assert!(s.index == Some(0) && s.state == State::Playing && (s.position_ms - before - 2_000).abs() <= 400, "a plays on from {before} ms: {s:?}");
    gate.open();
    rig.engine.stop();
}

#[test]
fn equalizer_toggles_cleanly() {
    // The equalizer toggled rapidly while offloaded: no error, silence or position jump, the CPU
    // playing the song to its end and the next one offloaded.
    let d = dir();
    let secs = 30;
    let Some((rig, fake)) = two_on_a_phone_with(&d, secs, true, true, true) else { return };
    rig.engine.position_updates(Some(Duration::from_millis(100)));
    assert!(rig.time.until(Duration::from_secs(40), || fake.0.lock().head >= 5 * 44_100));
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
    let events_before = rig.events.lock().len();
    let started = rig.engine.status().position_ms;
    let t0 = rig.now_ms();
    for k in 0..8 {
        let on = k % 2 == 0;
        rig.engine.set_settings(if on { Settings { sound: eq.clone(), ..offload() } } else { offload() });
        rig.run(if k == 3 { 1_000 } else { 150 });
    }
    rig.run(2_000);
    let s = rig.engine.status();
    assert!(!s.offloaded(), "the CPU keeps the song: {s:?}");
    let elapsed = rig.now_ms() - t0;
    let events: Vec<Event> = rig.events.lock()[events_before..].to_vec();
    let notes = fake.notes();
    // No loop reported.
    assert!(!events.iter().any(|e| matches!(e, Event::Error { .. } | Event::Stopped { .. } | Event::Buffering(true) | Event::Looped { .. }) || matches!(e, Event::Song { index, .. } if *index != 0)), "{events:?}");
    assert!(s.index == Some(0) && s.state == State::Playing, "{s:?}");
    assert_eq!(s.underruns, 0, "the CPU's output never ran dry: {s:?}");
    assert_eq!(fake.starved_ms(), 0, "the chip never ran dry: {notes:?}");
    // Dips cost a little each, never a jump.
    let moved = s.position_ms - started;
    assert!(moved <= elapsed + 150 && moved >= elapsed - 8 * 150, "{moved} ms on in {elapsed} ms: {s:?} {notes:?}");
    let positions: Vec<i64> = events.iter().filter_map(|e| if let Event::Position { ms, .. } = e { Some(*ms) } else { None }).collect();
    assert!(positions.len() >= 2, "missing position updates: {positions:?}");
    assert!(positions.windows(2).all(|w| w[1] >= w[0] - 150 && w[1] <= w[0] + 400), "no jump: {positions:?}");
    // The one move to the CPU is said with its position, at most once more as its first sound is heard.
    let placed = events.iter().filter(|e| matches!(e, Event::Placed { index: 0, .. })).count();
    assert!(placed <= 2, "{placed}: {events:?}");
    assert!(rig.time.until(Duration::from_secs(40), || rig.engine.status().offloaded()), "{:?}", rig.engine.status());
    assert_eq!(rig.engine.status().index, Some(1), "the chip takes the next song");
    rig.engine.stop();

    // On the CPU with AutoMix: the equalizer takes effect at once, and rapid toggling never runs dry.
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 60, 440);
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a)]);
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), 60_000)], app(), None, Settings::default());
    rig.engine.position_updates(Some(Duration::from_millis(100)));
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.card.heard.lock().len() > 2 * 5 * 44_100), "the CPU plays a");
    let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
    let asked_at = rig.now_ms();
    rig.engine.set_settings(Settings { sound: eq.clone(), ..Settings::default() });
    assert!(rig.time.until(Duration::from_secs(10), || rig.engine.status().chain()), "{:?}", rig.engine.status());
    assert!(rig.now_ms() - asked_at <= 300, "the chain came in {} ms after the equalizer went on", rig.now_ms() - asked_at);
    let events_before = rig.events.lock().len();
    for k in 0..8 {
        rig.engine.set_settings(if k % 2 == 0 { Settings::default() } else { Settings { sound: eq.clone(), ..Settings::default() } });
        rig.run(if k == 3 { 1_000 } else { 150 });
    }
    rig.run(2_000);
    let s = rig.engine.status();
    let events: Vec<Event> = rig.events.lock()[events_before..].to_vec();
    assert!(!events.iter().any(|e| matches!(e, Event::Error { .. } | Event::Buffering(true))), "{events:?}");
    assert!(s.index == Some(0) && s.state == State::Playing && s.chain(), "{s:?}");
    assert_eq!(s.underruns, 0, "the output never ran dry: {s:?}");
    rig.engine.stop();
}

#[test]
fn offload_seeks() {
    // A seek while offloaded is not reported as a repeat-one loop (clients count loops as plays).
    let d = dir();
    let Some((rig, fake)) = two_on_a_phone(&d, 30, true, true) else { return };
    rig.engine.position_updates(Some(Duration::from_millis(100)));
    assert!(rig.time.until(Duration::from_secs(40), || fake.0.lock().head >= 3 * 44_100));
    rig.engine.seek(12_000);
    assert!(rig.time.until(Duration::from_secs(10), || fake.0.lock().flushes >= 1 && fake.0.lock().head >= 44_100));
    rig.run(500);
    let s = rig.engine.status();
    assert!(s.offloaded() && !s.on_cpu() && s.index == Some(0) && (13_000..14_000).contains(&s.position_ms), "{s:?}");
    let events = rig.events.lock().clone();
    assert!(!events.iter().any(|e| matches!(e, Event::Looped { .. })), "{events:?}");
    rig.engine.stop();

    // A seek sent as a jump (as Android sends it) lands offloaded, while the song opens and while it plays,
    // and says so with its jump's number.
    let d = dir();
    let Some((rig, fake)) = two_on_a_phone(&d, 30, true, true) else { return };
    let first = rig.engine.go_to(0, 9_000);
    assert!(rig.time.until(Duration::from_secs(40), || fake.0.lock().head >= 3 * 44_100));
    let s = rig.engine.status();
    assert!(s.offloaded() && (9_000..13_000).contains(&s.position_ms), "asked while opening: {s:?}");
    let second = rig.engine.go_to(0, 20_000);
    assert!(rig.time.until(Duration::from_secs(10), || rig.events.lock().iter().any(|e| matches!(e, Event::Position { jumps, .. } if *jumps == second))));
    rig.run(1_000);
    rig.engine.look();
    rig.run(1);
    let s = rig.engine.status();
    assert!(s.offloaded() && s.index == Some(0) && (20_500..21_500).contains(&s.position_ms), "{s:?}");
    let landed: Vec<u64> = rig.events.lock().iter().filter_map(|e| if let Event::Position { jumps, .. } = e { Some(*jumps) } else { None }).collect();
    assert!(landed.contains(&first), "{landed:?}");
    rig.engine.stop();
}

/// Through a mix, every read gives the position of the song reported, never the other song's.
#[test]
fn place_matches_song_through_mix() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 40, 440), mp3(&d, "b", 30, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let app = Watched::automix();
    let songs = vec![("a".into(), "mp3".into(), 40_000), ("b".into(), "mp3".into(), 30_000)];
    let rig = Rig::new(server, songs, app.clone(), None, automix());
    rig.engine.position_updates(Some(Duration::from_millis(100)));
    rig.engine.play_at(0, 0);
    rig.engine.replan();
    let mut last: Option<(Option<usize>, i64)> = None;
    let mut bad = Vec::new();
    let mut mixed = false;
    let ended = rig.time.until(Duration::from_secs(90), || {
        let s = rig.engine.status();
        mixed |= s.mixing;
        if s.state == State::Playing {
            // a's position within a; b's no further than the mix.
            match s.index {
                Some(0) if s.position_ms > 40_100 => bad.push((s.index, s.position_ms)),
                Some(1) if last.is_some_and(|l| l.0 == Some(0)) && s.position_ms > 8_000 => bad.push((s.index, s.position_ms)),
                _ => {}
            }
            if let Some((i, ms)) = last {
                // Within a song the position only advances, by at most a step.
                if i == s.index && (s.position_ms < ms - 50 || s.position_ms > ms + 2_000) {
                    bad.push((s.index, s.position_ms));
                }
            }
            last = Some((s.index, s.position_ms));
        }
        rig.events.lock().contains(&Event::State(State::Ended))
    });
    assert!(ended, "{:?}", app.log());
    assert!(mixed, "a mix was heard: {:?}", app.log());
    assert!(bad.is_empty(), "places read with the wrong song: {bad:?}");
    // Position events too.
    let events = rig.events.lock().clone();
    let mut song = None;
    for e in &events {
        match e {
            Event::Song { index, .. } => song = Some(*index),
            Event::Position { index, ms, .. } => {
                assert_eq!(Some(*index), song, "a position said for the song said heard: {events:?}");
                assert!(*index != 0 || *ms <= 40_100, "{events:?}");
            }
            _ => {}
        }
    }
    rig.engine.stop();
}

#[test]
fn place_after_mix() {
    // After a mix the incoming song's position is what was really played of it: a pause agrees, and the
    // remaining time equals what the card then plays.
    mixed_into_b_its_place_is_what_was_played(0);

    // [`place_after_mix`], b opening on 5 s of silence the mix may skip.
    mixed_into_b_its_place_is_what_was_played(5);
}

fn mixed_into_b_its_place_is_what_was_played(silent_s: u32) {
    let Some(d) = encoder() else { return };
    let a = mp3(&d, "a", 40, 440);
    let b = if silent_s == 0 { mp3(&d, "b", 30, 660) } else { quiet_start("b", silent_s, 30, 660) };
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let app = Watched::automix();
    let songs = vec![("a".into(), "mp3".into(), 40_000), ("b".into(), "mp3".into(), 30_000)];
    *app.1.lock() = silent_s as i64 * 1_000_000;
    let rig = Rig::new(server, songs, app.clone(), None, automix());
    rig.engine.position_updates(Some(Duration::from_millis(100)));
    rig.engine.play_at(0, 25_000);
    rig.engine.replan();
    assert!(rig.wait(40, |r| r.heard_song("b")), "{:?}", app.log());
    // Along b the position follows the clock.
    let (t0, p0) = (rig.now_ms(), rig.engine.status().position_ms);
    rig.run(4_000);
    let said = |r: &Rig| r.events.lock().iter().rev().find_map(|e| match e { Event::Position { index: 1, ms, .. } => Some(*ms), _ => None });
    let before = said(&rig).expect("b's place said");
    assert!((before - p0 - (rig.now_ms() - t0)).abs() <= 300, "b ran on from {p0} to {before} in {} ms", rig.now_ms() - t0);
    rig.engine.pause();
    assert!(rig.wait(5, |r| r.engine.status().state == State::Paused), "{:?}", rig.engine.status());
    let paused = rig.engine.status();
    assert_eq!(paused.index, Some(1));
    assert!((paused.position_ms - before).abs() <= 300, "a pause put b's place back or on: {before} ms before it, {} ms paused", paused.position_ms);
    // The rest of b matches the remaining time.
    let rate = rig.card.opened.lock().last().map_or(44_100, |f| f.rate as i64);
    let channels = rig.card.opened.lock().last().map_or(2, |f| f.channels as i64);
    let from = rig.card.heard.lock().len() as i64;
    rig.engine.play();
    assert!(rig.wait(40, |r| r.events.lock().contains(&Event::State(State::Ended))), "{:?}", app.log());
    let rest_ms = (rig.card.heard.lock().len() as i64 - from) / channels * 1000 / rate;
    assert!((paused.position_ms + rest_ms - 30_000).abs() <= 400, "b paused at {} ms, then {rest_ms} ms of it played to its end", paused.position_ms);
    rig.engine.stop();
}

/// MP3: `silent` s of silence, then a tone of `hz`, `secs` in all.
fn quiet_start(name: &str, silent: u32, secs: u32, hz: u32) -> Vec<u8> {
    let filter = format!("sine=frequency={hz}:sample_rate=44100:duration={},adelay={}:all=1", secs - silent, silent * 1000);
    common::ffmpeg_cached("mp3", &[], None, &["-f", "lavfi", "-i", &filter, "-ac", "2", "-t", &secs.to_string()]).unwrap_or_else(|| panic!("ffmpeg made {name}"))
}

// ---- small track grants ----

/// 32 KB (Galaxy S21 FE) and 64 KB (Galaxy S22) tracks.
const KB32: usize = 32 * 1024;
const KB64: usize = 64 * 1024;
/// A DSP buffering about 6 s of 320 kbps beyond the track.
const DSP: usize = 256 * 1024;

/// Two 320 kbps songs of `secs` on a [`Fake::phone`] granting `grant` bytes plus `dsp`, with working
/// timestamps and head.
fn two_on_a_small_grant(d: &Path, secs: u32, grant: usize, dsp: usize) -> Option<(Rig, Fake)> {
    if !ffmpeg() {
        return None;
    }
    let (a, b) = (mp3_320(d, "a", secs, 440), mp3_320(d, "b", secs, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    fake.phone(true, false);
    {
        let mut c = fake.0.lock();
        c.grant = Some(grant);
        c.dsp = dsp;
    }
    let ms = secs as i64 * 1000;
    let rig = Rig::new(server, vec![("a".into(), "mp3".into(), ms), ("b".into(), "mp3".into(), ms)], app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    Some((rig, fake))
}

/// Regression: a next song the chip cannot join, still opening at the first look, left the engine
/// waiting for bytes: awake and waking every second until the song ended.
#[test]
fn sleeps_before_unjoinable_next() {
    let Some(d) = encoder() else { return };
    let (a, b) = (mp3(&d, "a", 10, 440), flac(&d, "b", 5, 550));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let songs = vec![("a".into(), "mp3".into(), 10_000), ("b".into(), "flac".into(), 5_000)];
    // The chip plays on its own and asks for nothing. An unmoving count signals a pending start.
    let fake = Fake::new(MP3_ONLY);
    fake.0.lock().runs = true;
    fake.0.lock().unheard = true;
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    rig.run(1_000);
    assert!(fake.0.lock().played > 0);
    let sleeps = rig.time.clock.sleeps();
    rig.run(3_000);
    assert!(!rig.engine.status().awake, "{:?}", rig.engine.status());
    assert_eq!(rig.time.clock.sleeps() - sleeps, 0, "no wakes while the chip plays");
}

/// Engine wakes/s and platform requests/s over 40 s of steady playing.
fn wakes_on_a_small_grant(grant: usize, dsp: usize) -> Option<(f64, f64)> {
    let d = dir();
    let (rig, fake) = two_on_a_small_grant(&d, 60, grant, dsp)?;
    assert!(rig.time.until(Duration::from_secs(20), || fake.0.lock().head >= 5 * 44_100), "on the chip: {:?}", fake.notes());
    let (s0, r0, t0) = (rig.time.clock.sleeps(), fake.0.lock().requests, rig.now_ms());
    rig.run(40_000);
    let (s1, r1, t1) = (rig.time.clock.sleeps(), fake.0.lock().requests, rig.now_ms());
    let secs = (t1 - t0) as f64 / 1000.0;
    let (wakes, requests) = ((s1 - s0) as f64 / secs, (r1 - r0) as f64 / secs);
    let notes = fake.notes();
    eprintln!("grant {} KB, dsp {} KB: the engine woke {wakes:.2}/s, the platform asked {requests:.2}/s", grant / 1024, dsp / 1024);
    assert_eq!(fake.starved_ms(), 0, "never out of music: {notes:?}");
    assert!(!notes.iter().any(|n| n.contains("given up")), "{notes:?}");
    assert!(rig.engine.status().offloaded(), "{:?}", rig.engine.status());
    rig.engine.stop();
    Some((wakes, requests))
}

/// Offloaded, the engine wakes on the platform's requests, not a timer of its own.
#[test]
fn small_track_wakes_only_on_asks() {
    let mut measured = Vec::new();
    for (grant, dsp) in [(KB32, 0), (KB32, DSP), (KB64, 0), (KB64, DSP)] {
        let Some((wakes, requests)) = wakes_on_a_small_grant(grant, dsp) else { return };
        measured.push((grant, dsp, wakes, requests));
    }
    for (grant, dsp, wakes, requests) in measured {
        assert!(wakes <= requests * 1.1 + 0.05, "grant {grant}, dsp {dsp}: {wakes:.2} wakes/s for {requests:.2} requests/s");
        if dsp > 0 {
            assert!(wakes < 0.5, "grant {grant} with a DSP: {wakes:.2} wakes/s");
        }
    }
}

/// A count standing still for 5 s without requests (a Galaxy S21 FE, screen off, stood 2.8 s) is not
/// a stall. Regression: the engine gave up offload.
fn screen_off_on_a_32_kb_track(head_too: bool) {
    let d = dir();
    let secs = 40;
    let Some((rig, fake)) = two_on_a_small_grant(&d, secs, KB32, DSP) else { return };
    assert!(rig.time.until(Duration::from_secs(40), || fake.0.lock().head >= 20 * 44_100), "on the chip: {:?}", fake.notes());
    {
        let mut c = fake.0.lock();
        let at = c.head;
        c.frozen_stamp = Some(at);
        if head_too {
            c.frozen_head = Some(at);
        }
    }
    let requests = fake.0.lock().requests;
    rig.run(5_000);
    {
        let mut c = fake.0.lock();
        c.frozen_stamp = None;
        c.frozen_head = None;
    }
    let asked = fake.0.lock().requests - requests;
    let s = rig.engine.status();
    assert!(s.offloaded(), "still on the chip after the count stood 5 s ({asked} requests meanwhile): {s:?} {:?}", fake.notes());
    plays_through_on_a_small_grant(&rig, &fake, secs);
    rig.engine.stop();
}

#[test]
fn standing_is_no_stall() {
    screen_off_on_a_32_kb_track(false);

    // Standing counts are no stall.
    screen_off_on_a_32_kb_track(true);
}

/// Both songs play through a small track, offloaded all along.
fn plays_through_on_a_small_grant(rig: &Rig, fake: &Fake, secs: u32) {
    let ended = rig.time.until(Duration::from_secs(2 * secs as u64 + 20), || rig.events.lock().contains(&Event::State(State::Ended)));
    let notes = fake.notes();
    assert!(ended, "{:?} {notes:?}", rig.engine.status());
    assert!(rig.heard_song("b"), "{:?}", rig.events.lock());
    assert_eq!(fake.0.lock().head, 2 * secs as u64 * 44_100, "every frame of both songs played: {notes:?}");
    assert_eq!(fake.starved_ms(), 0, "never out of music: {notes:?}");
    assert_eq!(opens(fake), 1, "one track for both");
    assert!(rig.card.opened.lock().is_empty(), "the CPU's output was never opened");
    assert!(!notes.iter().any(|n| n.contains("given up")), "{notes:?}");
}

/// A track holding back its last frames until more comes (as an S21 FE seemed to): the next song is
/// written long before the end.
#[test]
fn next_song_written_before_needed() {
    let d = dir();
    let secs = 30;
    let Some((rig, fake)) = two_on_a_small_grant(&d, secs, KB32, DSP) else { return };
    fake.0.lock().holds_back = 38_235;
    plays_through_on_a_small_grant(&rig, &fake, secs);
    rig.engine.stop();
}

/// Offloaded, the CPU may sleep except at the start, a few seconds before the next song (whose event
/// comes on time), and the end.
#[test]
fn cpu_sleeps_while_offloaded() {
    let d = dir();
    let secs = 60;
    let Some((rig, fake)) = two_on_a_small_grant(&d, secs, KB32, DSP) else { return };
    // Awake spans, ms, and b's event time.
    let (mut awake_ms, mut last) = (0i64, (rig.now_ms(), rig.engine.status().awake));
    let mut b_said = None;
    let mut awake_at = Vec::new();
    let ended = rig.time.until(Duration::from_secs(2 * secs as u64 + 20), || {
        let now = rig.now_ms();
        let awake = rig.engine.status().awake;
        if last.1 {
            awake_ms += now - last.0;
        }
        if awake && !last.1 {
            awake_at.push(fake.0.lock().head * 1000 / 44_100);
        }
        last = (now, awake);
        if b_said.is_none() && rig.heard_song("b") {
            b_said = Some(fake.0.lock().head * 1000 / 44_100);
        }
        rig.events.lock().contains(&Event::State(State::Ended))
    });
    let notes = fake.notes();
    assert!(ended, "{:?} {notes:?}", rig.engine.status());
    assert_eq!(fake.starved_ms(), 0, "{notes:?}");
    assert!(!notes.iter().any(|n| n.contains("given up")), "{notes:?}");
    let total = rig.now_ms();
    eprintln!("the CPU kept awake {awake_ms} ms of {total} ms, from {awake_at:?} ms of the chip's music");
    // Awake only at the start, before b, and before the end.
    assert!(awake_ms * 100 / total <= 15, "awake {awake_ms} ms of {total} ms, from {awake_at:?} (ms of the chip's music)");
    assert!(awake_at.iter().any(|&ms| (secs as u64 * 1000 - 8_000..secs as u64 * 1000).contains(&ms)), "awake before b: {awake_at:?}");
    // b's event came on time.
    let b = b_said.expect("b said");
    assert!((secs as u64 * 1000..=secs as u64 * 1000 + 50).contains(&b), "b said at {b} ms of the chip's music");
    // Also as events, for platform wake locks.
    let said: Vec<bool> = rig.events.lock().iter().filter_map(|e| if let Event::Awake(a) = e { Some(*a) } else { None }).collect();
    assert!(said.len() >= 4 && said.windows(2).all(|w| w[0] != w[1]) && !said[0], "{said:?}");
    rig.engine.stop();
}

/// On the CPU the engine never allows sleep.
#[test]
fn cpu_awake_while_on_cpu() {
    let d = dir();
    let Some((rig, _fake)) = two_on_a_small_grant(&d, 20, KB32, DSP) else { return };
    rig.engine.set_settings(Settings::default());
    assert!(rig.wait(10, |r| !r.engine.status().offloaded() && r.card.heard.lock().len() > 44_100 * 2), "{:?}", rig.engine.status());
    rig.events.lock().clear();
    rig.run(5_000);
    assert!(rig.engine.status().awake);
    assert!(!rig.events.lock().iter().any(|e| matches!(e, Event::Awake(false))), "{:?}", rig.events.lock());
    rig.engine.stop();
}

// ---- a new queue around the current song ----

#[test]
fn replacing_the_queue_does_not_stream_the_old_slot() {
    // Switching albums while a download plays must not open the original of whatever
    // now occupies its index just to rebuild an ending we are leaving.
    let server = Arc::new(Server::default());
    let file = wav(44_100, 16, &ramp(20 * 44_100, 16, 5));
    let ids = ["a", "unused", "c"];
    for id in ids {
        serve(&server, &[(id, &file)]);
    }
    let songs = ids.map(|id| (id.into(), "wav".into(), 20_000)).to_vec();
    let rig = Rig::new(server.clone(), songs, app(), None, Settings::default());
    rig.queue.0.lock().set(vec![ItemKey::own("a")], Some(0), false, 0);
    rig.engine.queue_changed();
    rig.engine.play_at(0, 0);
    assert!(rig.wait(5, |r| r.heard_song("a")));
    rig.run(500);
    server.asked.lock().clear();
    rig.queue.0.lock().set(vec![ItemKey::own("unused"), ItemKey::own("c")], Some(1), false, 0);
    rig.engine.queue_changed();
    rig.run(100);
    rig.engine.go_to(1, 0);
    assert!(rig.wait(5, |r| r.heard_song("c")));
    assert_eq!(server.asked("unused"), 0, "{:?}", server.asked.lock());
}

#[test]
fn new_queue_around_current() {
    // A new queue around the playing song (Android's `keepPlaying`): it plays on without stop or end
    // events, though the read-ahead next song is gone.
    let file = wav(44_100, 16, &ramp(3 * 44_100, 16, 5));
    let replacement = common::wav(44_100, &common::sine(44_100, 660.0, 3.0, 8_000.0));
    for failed in [false, true] {
        let server = Arc::new(Server::default());
        serve(&server, &[("p1", &file), ("a", &file), ("p2", &file), ("c", &file), ("d", &replacement)]);
        if failed {
            server.down.lock().push("p2".into());
        }
        let songs = ["p1", "a", "p2", "c", "d"].iter().map(|id| (id.to_string(), "wav".to_string(), 3_000)).collect();
        // The equalizer on, as where it was seen.
        let eq = Sound { bands: vec![Band { kind: EqKind::Peaking, freq: 1000.0, gain_db: 3.0, q: 1.0, channel: 0 }], ..Sound::default() };
        let rig = Rig::new(server.clone(), songs, app(), None, Settings { sound: eq, ..Settings::default() });
        rig.queue.0.lock().set(["p1", "a", "p2"].map(ItemKey::own).to_vec(), Some(1), false, 0);
        rig.engine.queue_changed();
        rig.engine.play_at(1, 0);
        assert!(rig.wait(10, |r| r.heard_song("a")), "{:?}", rig.events.lock());
        rig.run(1_000);
        assert!(server.asked("p2") > 0, "the old next song was requested before the queue changed");
        let before = rig.events.lock().len();
        rig.queue.0.lock().set(["c", "a", "d"].map(ItemKey::own).to_vec(), Some(1), false, 0);
        rig.engine.queue_changed();
        assert!(rig.wait(10, |r| r.heard_song("d")), "d follows a: {:?}", rig.events.lock());
        rig.run(1_500);
        let after = rig.events.lock()[before..].to_vec();
        assert!(!after.iter().any(|e| matches!(e, Event::Stopped { .. } | Event::State(State::Paused | State::Ended | State::Idle))), "p2 failed={failed}: {after:?}");
        assert!(!after.iter().any(|e| matches!(e, Event::Song { id, .. } if id.id == "p2")), "the old queue's next song is not heard: {after:?}");
        let heard = rig.card.heard.lock();
        let cycles = left_cycles(&heard[heard.len() - 2 * 44_100..]);
        assert!((659..=661).contains(&cycles), "p2 failed={failed}: expected d at 660 Hz, got {cycles} cycles");
        drop(heard);
        rig.engine.stop();
    }
}

/// Host perf report for offload (run with `perf_report`, tools/perf-host.sh): MP3s on a phone-like
/// offload track (64 KB granted, asking below half), per minute of music the engine's wakes, CPU time
/// and allocations. Not a check.
#[test]
#[ignore]
fn offload_perf_report() {
    if !ffmpeg() {
        return;
    }
    crate::perf_alloc::exclude_this_thread();
    let d = dir();
    let (a, b) = (mp3_320(&d, "a", 120, 440), mp3_320(&d, "b", 120, 660));
    let server = Arc::new(Server::default());
    serve(&server, &[("a", &a), ("b", &b)]);
    let fake = Fake::new(MP3_ONLY);
    fake.phone(true, false);
    let songs = vec![("a".into(), "mp3".into(), 120_000), ("b".into(), "mp3".into(), 120_000)];
    let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
    rig.engine.play_at(0, 0);
    assert!(rig.wait(10, |r| r.engine.status().offloaded() && r.engine.status().position_ms > 1_000), "{:?}", rig.engine.status());
    let (wakes, cpu, allocs, at, naps) = (rig.time.clock.sleeps(), crate::engine::cpu_ms(), crate::perf_alloc::counts().0, rig.now_ms(), rig.time.clock.naps().len());
    rig.run(200_000);
    let minutes = (rig.now_ms() - at) as f64 / 60_000.0;
    let per = |v: f64| v / minutes;
    println!(
        "perf: offload    music {minutes:5.2} min | wakes/min {:7.1} | cpu ms/min {:8.1} | allocs/min {:9.0}",
        per((rig.time.clock.sleeps() - wakes) as f64),
        per(crate::engine::cpu_ms() - cpu),
        per((crate::perf_alloc::counts().0 - allocs) as f64),
    );
    if std::env::var_os("NORI_WAKES").is_some() {
        print!("{}", crate::engine::wake_report("offload", &rig.time.clock.naps()[naps..]));
    }
    assert!(rig.engine.status().offloaded(), "{:?}", rig.engine.status());
    rig.engine.stop();
}

/// Played again after a pause on the chip, the song is heard at full volume: faded or not, played again
/// during the fade or after it.
#[test]
fn offload_heard_again_after_pause() {
    for fade_ms in [0, 300] {
        for wait_ms in [100, 2_000, 6 * 60_000] {
            let d = dir();
            let Some((rig, fake)) = two_on_the_chip(&d, 20) else { return };
            rig.engine.set_settings(Settings { fade_ms, ..offload() });
            rig.run(200);
            rig.engine.pause();
            rig.run(wait_ms);
            rig.engine.play();
            assert!(rig.wait(5, |r| r.engine.status().state == State::Playing));
            rig.run(2_000);
            let raw = fake.0.lock().calls.clone();
            let played = raw.iter().rposition(|c| matches!(c, Call::Play)).expect("played again");
            let volume = raw.iter().rev().find_map(|c| if let Call::Volume(v) = c { Some(*v) } else { None });
            assert!(volume.is_none_or(|v| v == 1.0), "fade {fade_ms} ms, played again after {wait_ms} ms: {volume:?} {:?}", &raw[played.saturating_sub(10)..]);
            rig.engine.stop();
        }
    }
}

/// A track torn down just after a skip: the CPU carries on where the chip got to, read as it is let go,
/// not from the reading before (the start of the song, heard again).
#[test]
fn torn_down_after_skip_carries_on() {
    let d = dir();
    let Some((rig, fake)) = two_on_the_chip(&d, 20) else { return };
    rig.engine.next();
    assert!(rig.wait(5, |r| r.engine.status().offloaded() && r.engine.status().index == Some(1)), "{:?}", rig.engine.status());
    rig.run(100);
    // The chip plays 400 ms of b while the engine sleeps, then the platform takes the track away.
    let start = fake.0.lock().head;
    fake.advance_quietly(44_100 * 2 / 5);
    rig.run(400);
    assert_eq!(fake.0.lock().head - start, 44_100 * 2 / 5, "the chip played on");
    fake.tear_down();
    assert!(rig.wait(10, |r| !r.engine.status().offloaded() && !r.card.heard.lock().is_empty()), "the CPU took over");
    let s = rig.engine.status();
    assert!(s.index == Some(1) && s.position_ms >= 350, "b on from about 400 ms, not again from its start: {s:?}");
    rig.engine.stop();
}

/// A track torn down while paused (the route changed under it): play brings the song back, on the CPU
/// if it must, from where it was paused, not silence until the next song.
#[test]
fn torn_down_while_paused_plays_again() {
    let d = dir();
    let Some((rig, fake)) = two_on_the_chip(&d, 20) else { return };
    fake.advance(44_100 * 3);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= 2_900), "{:?}", rig.engine.status());
    rig.engine.pause();
    assert!(rig.wait(5, |r| r.engine.status().state == State::Paused));
    rig.run(2_000);
    fake.tear_down();
    rig.run(2_000);
    rig.engine.play();
    assert!(rig.wait(10, |r| r.card.heard.lock().len() > 44_100 * 2), "heard again: {:?} {:?}", rig.engine.status(), fake.calls());
    let s = rig.engine.status();
    assert!(s.index == Some(0) && s.position_ms >= 2_900, "a from where it was paused: {s:?}");
    rig.engine.stop();
}

/// The CPU takes over while a pause fades, the track torn down or offload turned off: play during the
/// fade plays the song on the CPU at once.
#[test]
fn cpu_taking_over_while_a_pause_fades_plays_again() {
    for torn in [true, false] {
        let d = dir();
        let Some((rig, fake)) = two_on_the_chip(&d, 20) else { return };
        let fading = Settings { fade_ms: 2_000, ..offload() };
        rig.engine.set_settings(fading.clone());
        fake.advance(44_100 * 3);
        assert!(rig.wait(5, |r| r.engine.status().position_ms >= 2_900), "{:?}", rig.engine.status());
        rig.engine.pause();
        rig.run(300);
        if torn {
            fake.tear_down();
        } else {
            rig.engine.set_settings(Settings { offload: false, ..fading });
        }
        assert!(rig.wait(1, |r| !r.engine.status().offloaded()), "torn {torn}: the CPU took over: {:?}", rig.engine.status());
        let before = rig.card.heard.lock().len();
        rig.engine.play();
        assert!(rig.wait(5, |r| r.card.heard.lock().len() > before + 44_100 * 2), "torn {torn}: heard again: {:?} {:?}", rig.engine.status(), rig.events.lock());
        assert_eq!(rig.engine.status().state, State::Playing, "torn {torn}");
        rig.engine.stop();
    }
}

/// A track that once asked for more and then never asks again, playing on: written to all the same as it
/// runs low, never run dry while the engine waits for an ask.
#[test]
fn asks_that_stop_coming_leave_no_silence() {
    let d = dir();
    let Some((rig, fake)) = two_on_a_small_grant(&d, 30, KB64, 0) else { return };
    assert!(rig.time.until(Duration::from_secs(20), || fake.0.lock().requests >= 2 && fake.0.lock().head >= 3 * 44_100), "asked on the chip: {:?}", fake.notes());
    let (head, starved) = {
        let mut c = fake.0.lock();
        c.unheard = true;
        (c.head, c.starved)
    };
    rig.run(10_000);
    let c = fake.0.lock();
    assert!(c.head - head >= 9 * 44_100, "played {} ms of the ten seconds, {} ms dry", (c.head - head) * 1000 / 44_100, (c.starved - starved) * 1000 / 44_100);
}

/// A track the platform let go of while paused without saying so (it never asks or tears down; only a write
/// finds it dead), and full before the pause: play brings the song back at once, on the CPU from where it
/// was paused, not silence until a seek.
#[test]
fn dead_while_paused_without_a_word_plays_again() {
    let d = dir();
    let Some((rig, fake)) = two_on_a_small_grant(&d, 30, KB64, 0) else { return };
    assert!(rig.time.until(Duration::from_secs(20), || fake.0.lock().requests >= 2 && fake.0.lock().head >= 3 * 44_100), "asked on the chip: {:?}", fake.notes());
    rig.engine.pause();
    assert!(rig.wait(5, |r| r.engine.status().state == State::Paused));
    let paused_ms = rig.engine.status().position_ms;
    {
        let mut c = fake.0.lock();
        c.dead = true;
        c.stalled = true;
    }
    rig.run(2_000);
    rig.engine.play();
    assert!(rig.time.until(Duration::from_secs(2), || rig.card.heard.lock().len() > 44_100), "heard again within 2 s: {:?} {:?}", rig.engine.status(), fake.notes());
    let s = rig.engine.status();
    assert!(s.index == Some(0) && (paused_ms - 500..paused_ms + 2_500).contains(&s.position_ms), "a from where it was paused ({paused_ms} ms): {s:?}");
    rig.engine.stop();
}

#[test]
fn timestamped_containers_seek_to_their_place() {
    // YouTube's WebM counts its stamps in milliseconds: a seek while it plays is placed where it
    // landed, not at those milliseconds read as frames.
    let d = dir();
    for (format, encoder) in [
        ("webm", vec!["-c:a", "libopus", "-b:a", "128k", "-cluster_time_limit", "1000"]),
        ("m4a", vec!["-c:a", "aac", "-b:a", "128k"]),
    ] {
        let a = made(&d, "a", 30, 440, &encoder, format);
        let b = mp3(&d, "b", 5, 660);
        let server = Arc::new(Server::default());
        serve(&server, &[("a", &a), ("b", &b)]);
        let songs = vec![("a".into(), format.into(), 30_000), ("b".into(), "mp3".into(), 5_000)];
        let rig = Rig::new(server, songs, app(), Some(Fake::new(MP3_ONLY)), offload());
        rig.engine.play_at(0, 0);
        assert!(rig.wait(10, |r| r.card.heard.lock().len() > 3 * 2 * 44_100), "a plays");
        rig.engine.go_to(0, 20_000);
        rig.run(1_000);
        let at = rig.engine.status().position_ms;
        // Opening can take part of that second. Jumping to a later WebM cluster runs ahead of it.
        assert!((20_000..=21_050).contains(&at), "one second after seeking to 20 s in {format}: {at} ms");
        assert!(rig.wait(30, |r| r.heard_song("b")), "{:?}", rig.events.lock());
        let placed: Vec<i64> = rig.events.lock().iter().filter_map(|e| match e { Event::Placed { ms, .. } => Some(*ms), _ => None }).collect();
        assert!(placed.iter().skip_while(|&&ms| ms < 20_000).all(|&ms| ms >= 20_000), "never placed back before the seek: {placed:?}");
        rig.engine.stop();
    }
}

/// Around a gapless join Android's offloaded track may give no new timestamp for seconds, and the app runs
/// the last one on by the clock past the join while the platform's count restarts there. The first new
/// reading after it is the next song's count, though the count run on is past that song's start already:
/// the song starts at its join, not where the count was last read (the bar then lagged the music by the
/// time run on, song after song), and the reading is not ahead of the clock (offload was given up).
#[test]
fn a_timestamp_run_on_past_a_join_restarts_at_it() {
    if !ffmpeg() {
        return;
    }
    let (secs, n) = (20u32, 4usize);
    let song_ms = secs as i64 * 1000;
    // Screen on, the engine read every 100 ms; off, every 2 s past the stale stretch.
    for (screen_on, before_ms, after_ms) in [(true, 3_000, 4_000), (false, 3_000, 4_000), (false, 500, 6_000)] {
        let what = format!("screen on {screen_on}, stale {before_ms} ms before each join to {after_ms} ms after");
        let d = dir();
        let server = Arc::new(Server::default());
        let names: Vec<String> = (0..n).map(|i| format!("s{i}")).collect();
        let files: Vec<Vec<u8>> = (0..n).map(|i| mp3(&d, &names[i], secs, 300 + 50 * i as u32)).collect();
        serve(&server, &names.iter().zip(&files).map(|(a, b)| (a.as_str(), b.as_slice())).collect::<Vec<_>>());
        let fake = Fake::new(MP3_ONLY);
        fake.phone(true, false);
        fake.0.lock().grant = None;
        fake.restart_counts_at_joins();
        let songs = names.iter().map(|s| (s.clone(), "mp3".to_string(), song_ms)).collect();
        let rig = Rig::new(server, songs, app(), Some(fake.clone()), offload());
        rig.engine.play_at(0, 0);
        let step = 100;
        for _ in 0..(n as i64 * song_ms / step - 30) {
            rig.run(step as u64);
            let (head, joins) = {
                let c = fake.0.lock();
                (c.head, c.joins.clone().unwrap_or_default())
            };
            let in_song = (head * 1000 / 44_100) as i64 % song_ms;
            let stale = (in_song >= song_ms - before_ms || in_song < after_ms) && head > 2 * 44_100;
            {
                let mut c = fake.0.lock();
                if !stale {
                    c.stale_stamp = None;
                } else if c.stale_stamp.is_none() {
                    c.stale_stamp = Some((c.counted(), c.head));
                }
            }
            let looks = screen_on || (!stale && in_song % 2_000 < step);
            if looks {
                rig.engine.look();
                rig.run(5);
            }
            if stale || !looks {
                continue;
            }
            let song = joins.iter().filter(|&&j| j <= head).count();
            let heard_ms = (fake.0.lock().counted() * 1000 / 44_100) as i64;
            let s = rig.engine.status();
            assert!(s.offloaded(), "{what}: still offloaded: {s:?} {:?}", fake.notes());
            assert!(s.index == Some(song) && (s.position_ms - heard_ms).abs() <= 50, "{what}: song {song} at {heard_ms} ms: {s:?} {:?}", fake.notes());
        }
        rig.engine.stop();
    }
}

#[test]
fn a_play_head_standing_ahead_after_a_seek_keeps_offload() {
    // A Pixel 8 after a seek to a song's start: the offloaded track's play head read 1965 ms, the same
    // at every look, before the chip played a frame. Three looks within 20 ms struck it out, and the CPU
    // took the song over.
    let d = dir();
    let Some((rig, fake)) = two_on_the_chip(&d, 20) else { return };
    rig.engine.go_to(0, 0);
    let tracks = || fake.notes().iter().filter(|n| n.contains("granted a track")).count();
    assert!(rig.time.until(Duration::from_secs(5), || tracks() == 2), "a track again for the seek: {:?}", fake.notes());
    fake.read_as(&[Some(4 * 44_100); 8]);
    rig.run(600);
    fake.advance(44_100);
    assert!(rig.wait(5, |r| r.engine.status().position_ms >= 990), "{:?} {:?}", rig.engine.status(), fake.notes());
    let s = rig.engine.status();
    assert!(s.offloaded() && s.index == Some(0), "a, still on the chip: {s:?} {:?}", fake.notes());
    assert!((990..=1_100).contains(&s.position_ms), "a second into a, not where the stale head said: {s:?}");
    let notes = fake.notes();
    assert!(!notes.iter().any(|n| n.contains("given up")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("the same since playing began")), "{notes:?}");
    rig.engine.stop();
}
