//! The track heard sample by sample: AudioTracks on an output on a virtual clock ([`Air`]) that mixes them
//! as AudioFlinger does, fed by a ring whose music the engine makes again at a sound change ([`Tape`]),
//! against what the music is.
//!
//! The ring's frame `i` is `[amp(i) * sin(2π 100 Hz i), i + 1]`: the left channel is the music (its
//! level the sound setting it was made with), the right numbers the frame, so what the device presents
//! says which frame it is, also as the sum of two tracks.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;

use super::*;

pub(super) const RATE: u32 = 48_000;
pub(super) const MS: i64 = 1_000_000;

/// Reads the clock the output runs on, ns.
pub(super) type Now = Arc<dyn Fn() -> i64 + Send + Sync>;
const TONE_HZ: f64 = 100.0;

pub(super) fn frames_of(ns: i64) -> u64 {
    (ns as i128 * RATE as i128 / 1_000_000_000) as u64
}

fn ns_of(frames: u64) -> i64 {
    (frames as i128 * 1_000_000_000 / RATE as i128) as i64
}

/// An AudioTrack as AudioFlinger plays it: written frames queue; the mixer takes a period of them at a
/// time once it has started (a start threshold after a start or flush), at the volume ramped over that
/// period from the one before.
#[derive(Default)]
pub(super) struct Wire {
    /// Its frames to one of the output\'s: its rate is that many times higher.
    every: usize,
    /// Which track it is, from 0, mixes it was in, and when it was let go, ns.
    number: u64,
    mixes_done: u64,
    released_ns: i64,
    pub opened: u64,
    size: u64,
    threshold: u64,
    queue: VecDeque<[f32; 2]>,
    started: bool,
    /// Mixes it is passed over for after a start, as a track joining the mixer late is.
    joins_in: u32,
    ready: bool,
    pub released: bool,
    volume: f32,
    applied: f32,
    /// Frames the mixer took since the last flush, and each period's: (presented from, taken before,
    /// taken).
    consumed: u64,
    mixes: VecDeque<(i64, u64, u64)>,
    started_ns: i64,
    /// The play head shows the last mix only from this read of one on ([`Air::reads`]).
    shows_at: u64,
    /// Each frame's number as the device presented it, by device frame since the last flush.
    trace: Option<Vec<(u64, f32)>>,
    flushes: usize,
    written: u64,
}

impl Wire {
    fn new(frames: u64) -> Wire {
        Wire { every: 1, opened: frames, size: frames, threshold: (RATE as u64 / 4).min(frames), volume: 1.0, applied: 1.0, ..Wire::default() }
    }

    /// Takes a period starting at device frame `first`, at `at`, into `heard`.
    fn mix(&mut self, at: i64, first: usize, heard: &mut [[f64; 2]]) {
        if !self.started || self.released {
            return;
        }
        if self.joins_in > 0 {
            self.joins_in -= 1;
            return;
        }
        let need = self.threshold.min(self.size) as usize;
        self.ready |= self.queue.len() >= need.max(1);
        if !self.ready {
            return;
        }
        let p = heard.len();
        let n = p.min(self.queue.len() / self.every);
        let (from, to) = (f64::from(self.applied), f64::from(self.volume));
        if let Some(trace) = &mut self.trace {
            trace.reserve(n);
        }
        let samples = self.queue.drain(..n * self.every).step_by(self.every);
        for (j, (h, s)) in heard.iter_mut().zip(samples).enumerate() {
            let g = from + (to - from) * (j + 1) as f64 / p as f64;
            h[0] += f64::from(s[0]) * g;
            h[1] += f64::from(s[1]) * g;
            if let Some(trace) = &mut self.trace {
                trace.push(((first + j) as u64, s[1]));
            }
        }
        self.mixes.push_back((at, self.consumed, (n * self.every) as u64));
        self.consumed += (n * self.every) as u64;
        self.mixes_done += 1;
        if self.mixes.len() > 64 {
            self.mixes.pop_front();
        }
        self.applied = self.volume;
    }
}

/// The output: every `period` the mixer takes a period from each track and presents their sum `delay` later.
pub(super) struct Air {
    period: u64,
    delay: i64,
    pub next_mix: i64,
    origin: i64,
    pub wires: Arc<Mutex<Vec<Arc<Mutex<Wire>>>>>,
    reads: Arc<AtomicU64>,
    /// What the ear hears, by device frame from `origin`.
    pub heard: Vec<[f64; 2]>,
    /// The phone's own decoder, on the same output.
    pub chip: Option<super::chip::Chip>,
}

impl Air {
    /// An output on the clock `now`, and what opens tracks on it.
    pub fn new(out: Output, now: Now) -> (Air, AirOpener) {
        let start = now();
        let period = frames_of(out.period_ms * MS);
        let air = Air { period, delay: out.delay_ms * MS, next_mix: start + ns_of(period), origin: start, wires: Arc::default(), reads: Arc::default(), heard: Vec::new(), chip: None };
        let opener = AirOpener { out, now, trace: false, wires: air.wires.clone(), reads: air.reads.clone(), late: vec![0], most: 3, largest: u64::MAX, starts_full: false, memory: u64::MAX, back_ms: 0, heads: Heads::Exact, beside: None, asked: Arc::default() };
        (air, opener)
    }

    /// True when the decoder asks for more.
    pub fn mix(&mut self, now: i64) -> bool {
        let at = now + self.delay;
        let first = frames_of(at - self.origin) as usize;
        let p = self.period as usize;
        if self.heard.len() < first + p {
            self.heard.resize(first + p, [0.0; 2]);
        }
        self.next_mix = now + ns_of(self.period);
        let reads = self.reads.load(Ordering::Relaxed);
        for (k, mut w) in self.wires.lock().iter().map(|w| w.lock()).filter(|w| !w.released).enumerate() {
            w.mix(at, first, &mut self.heard[first..first + p]);
            // The heads are seen to move one after another.
            w.shows_at = reads + k as u64 * 2;
        }
        let Air { chip, heard, origin, .. } = self;
        chip.as_ref().is_some_and(|c| c.play(now, *origin, p, heard))
    }
}

/// What the play heads say of what the mixer took.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Heads {
    Exact,
    /// To a whole frame, as a track of another rate than the mixer's does.
    Rounded,
    Unsteady,
}

/// The app's side of a [`Wire`].
struct WireSink {
    /// Bytes per sample.
    width: usize,
    period: u64,
    wire: Arc<Mutex<Wire>>,
    staging: Vec<f32>,
    now: Now,
    /// getTimestamp's first readings come this long after a start; its times are off by up to `jitter` ns,
    /// as the output reported the period presented.
    stamp_after: i64,
    jitter: i64,
    /// Bluetooth: the output says what it presented once per packet of this many ns, not per period; a
    /// reading with no new packet since the last is the last one's frames at the current time (Android's
    /// "device stall time corrected using current time").
    packet: i64,
    last_packet: i64,
    reads: Arc<AtomicU64>,
    starts_at: bool,
    heads: Heads,
}

impl WireSink {
    fn now(&self) -> i64 {
        (self.now)()
    }

    fn stamp(&mut self) -> Option<(u64, i64)> {
        let now = self.now();
        let w = self.wire.lock();
        if !w.started || now < w.started_ns + self.stamp_after {
            return None;
        }
        let off = |at: i64| ((at as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 33) as i64 % (2 * self.jitter + 1) - self.jitter;
        if self.packet == 0 {
            // The first frame of the period presented last, and when, off by a little.
            let &(at, before, _) = w.mixes.iter().rev().find(|m| m.0 <= now)?;
            return Some((before, at + off(at)));
        }
        let at = now / self.packet * self.packet;
        let &(mixed, before, n) = w.mixes.iter().rev().find(|m| m.0 <= at)?;
        let frames = before + (frames_of(at - mixed) * w.every as u64).min(n);
        if std::mem::replace(&mut self.last_packet, at) == at {
            return Some((frames, now));
        }
        Some((frames, (at + off(at)).min(now)))
    }
}

impl Sink for WireSink {
    fn staging(&mut self) -> &mut [f32] {
        &mut self.staging
    }
    fn write(&mut self, from: usize, len: usize) -> Result<usize, i32> {
        let mut w = self.wire.lock();
        assert!(!w.released, "a released track is not written");
        let fb = self.width * 2;
        let frames = (w.size as usize).saturating_sub(w.queue.len()).min(len / fb);
        // SAFETY: the staging floats' memory, read as bytes, inside its length.
        let bytes = unsafe { std::slice::from_raw_parts(self.staging.as_ptr() as *const u8, CHUNK_BYTES) };
        let data = &bytes[from..from + frames * fb];
        match self.width {
            2 => {
                let sample = |a, b| f32::from(i16::from_le_bytes([a, b])) / 32_768.0;
                w.queue.extend(data.as_chunks::<4>().0.iter().map(|&[a, b, c, d]| [sample(a, b), sample(c, d)]));
            }
            3 => {
                let sample = |a, b, c| (i32::from_le_bytes([0, a, b, c]) >> 8) as f32 / 8_388_608.0;
                w.queue.extend(data.as_chunks::<6>().0.iter().map(|&[a, b, c, d, e, f]| [sample(a, b, c), sample(d, e, f)]));
            }
            4 => {
                let samples = data.as_chunks::<4>().0;
                w.queue.extend(samples.as_chunks::<2>().0.iter().map(|frame| frame.map(f32::from_le_bytes)));
            }
            _ => unreachable!(),
        }
        w.written += frames as u64;
        Ok(frames * fb)
    }
    fn play(&mut self) {
        let mut w = self.wire.lock();
        if !w.started {
            w.started = true;
            w.started_ns = self.now();
        }
    }
    fn pause(&mut self) {
        let mut w = self.wire.lock();
        w.started = false;
        w.ready = false;
    }
    fn flush(&mut self) {
        let mut w = self.wire.lock();
        assert!(!w.started, "a track is only flushed paused");
        w.queue.clear();
        w.consumed = 0;
        w.mixes.clear();
        if let Some(trace) = &mut w.trace {
            trace.clear();
        }
        w.flushes += 1;
    }
    fn set_volume(&mut self, volume: f32) {
        self.wire.lock().volume = volume;
    }
    /// As the real one: the timestamp while playing, else the play head.
    fn heard(&mut self, playing: bool) -> Option<(u64, i64, bool)> {
        let now = self.now();
        if playing {
            if let Some(s) = self.stamp() {
                return Some((s.0, s.1, true));
            }
        }
        Some((self.wire.lock().consumed, now, false))
    }
    /// Keeps what it holds past a smaller size, as `setBufferSizeInFrames` does.
    fn resize(&mut self, frames: u64) -> u64 {
        let mut w = self.wire.lock();
        w.size = frames.clamp(16, w.opened);
        w.threshold = if self.starts_at { (RATE as u64 / 4).min(w.size) } else { w.size };
        w.size
    }
    fn consumed(&mut self) -> Option<u64> {
        let read = self.reads.fetch_add(1, Ordering::Relaxed);
        let w = self.wire.lock();
        let last = w.mixes.back().filter(|_| read < w.shows_at).map_or((0, 0), |m| (m.2, 1));
        let (consumed, tick) = (w.consumed - last.0, w.mixes_done - last.1);
        // Each track of its own phase, rounded down; and heads that never hold a distance.
        let round = |t: u64| ((t * 37 + 30 * w.number) % 100 + 30 * (w.number % 2)) / 100;
        Some(match self.heads {
            Heads::Exact => consumed,
            _ if consumed == 0 => 0,
            Heads::Rounded => consumed + round(tick),
            Heads::Unsteady => consumed + w.number * (tick * 5 % 11) * 3,
        })
    }
    fn starts_at(&mut self, frames: u64) -> bool {
        if self.starts_at {
            self.wire.lock().threshold = frames;
        }
        self.starts_at
    }
    /// `getMinBufferSize` is two periods.
    fn route(&mut self) -> Route {
        Route { min_frames: Some(self.period * 2), latency_frames: None, name: Some("the output") }
    }
    fn release(&mut self) {
        let mut w = self.wire.lock();
        assert!(!w.started || w.volume == 0.0 && w.applied == 0.0 || w.ready || w.queue.is_empty(), "let go while heard");
        w.released = true;
        w.released_ns = (self.now)();
    }
}

/// Opens [`Wire`]s on the [`Air`].
pub(super) struct AirOpener {
    trace: bool,
    out: Output,
    now: Now,
    wires: Arc<Mutex<Vec<Arc<Mutex<Wire>>>>>,
    reads: Arc<AtomicU64>,
    /// The mixes each track is passed over for after a start, in turn, and how many it opens at a time.
    late: Vec<u32>,
    pub most: usize,
    /// The largest track it gives.
    largest: u64,
    /// Before Android 12.
    starts_full: bool,
    /// Frames of memory for all tracks, and how long after one is let go its part is back, ms.
    memory: u64,
    back_ms: i64,
    heads: Heads,
    /// Refuses a track beside this one.
    pub beside: Option<super::chip::Chip>,
    /// Times a track was asked for.
    pub asked: Arc<AtomicU64>,
}

impl Opener for AirOpener {
    fn open(&mut self, format: OutputFormat, samples: Samples, frames: u64) -> Result<Opened, String> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        let mut wires = self.wires.lock();
        if wires.iter().filter(|w| !w.lock().released).count() >= self.most {
            return Err("no more tracks".into());
        }
        if self.beside.as_ref().is_some_and(|c| c.tracks().1) {
            return Err("not beside that one".into());
        }
        if !wires.is_empty() && frames > self.largest {
            return Err("no memory for it".into());
        }
        let now = (self.now)();
        let taken: u64 = wires.iter().map(|w| w.lock()).filter(|w| !w.released || now < w.released_ns + self.back_ms * MS).map(|w| w.opened).sum();
        if frames > self.memory.saturating_sub(taken) {
            return Err("no memory yet".into());
        }
        let mut wire = Wire::new(frames);
        wire.trace = self.trace.then(Vec::new);
        wire.number = wires.len() as u64;
        wire.every = (format.rate / RATE) as usize;
        wire.joins_in = self.late[wires.len() % self.late.len()];
        if self.starts_full {
            wire.threshold = frames;
        }
        let wire = Arc::new(Mutex::new(wire));
        wires.push(wire.clone());
        let out = self.out;
        let sink = WireSink { width: samples.width(), period: frames_of(out.period_ms * MS), wire, staging: vec![0.0; CHUNK_BYTES / 4], now: self.now.clone(), stamp_after: out.stamp_after_ms * MS, jitter: out.jitter_us * 1_000, packet: out.packet_us * 1_000, last_packet: -1, reads: self.reads.clone(), starts_at: !self.starts_full, heads: self.heads };
        Ok(Opened { sink: Box::new(sink), frames, starts_full: self.starts_full, samples, deep: true })
    }

    /// As a phone from Android 12 on.
    fn wide(&mut self) -> bool {
        !self.starts_full
    }
}

/// The engine's ring, its music a function of the frame and the sound it was made with.
struct Tape {
    read: u64,
    written: u64,
    /// From which frame each sound was made, its level, and whether it was blended in over
    /// [`nori_player::pipeline::BLEND_US`] from what the ring held there.
    sounds: Vec<(u64, f32, bool)>,
    /// The last frame there is.
    end: u64,
}

impl Tape {
    fn amp(&self, i: u64) -> f32 {
        self.amp_of(self.sounds.len(), i)
    }

    /// The level of frame `i` as the first `n` sounds made it.
    fn amp_of(&self, n: usize, i: u64) -> f32 {
        let blend = (RATE as i64 * nori_player::pipeline::BLEND_US / 1_000_000) as u64;
        let k = self.sounds[..n].iter().rposition(|s| s.0 <= i).expect("the first sound is from frame 0");
        match self.sounds[k] {
            (from, amp, true) if i - from < blend => nori_player::pipeline::blended(self.amp_of(k, i), amp, (i - from) as usize, blend as usize),
            (_, amp, _) => amp,
        }
    }

    fn frame(&self, i: u64) -> [f32; 2] {
        let v = (std::f64::consts::TAU * TONE_HZ * i as f64 / RATE as f64).sin() as f32;
        [self.amp(i) * v, (i + 1) as f32]
    }

    /// Music from `at` on is made again at level `amp` (`nori_engine` `RingTrack::cut`): blended from what
    /// was there where the ring still holds it.
    fn change(&mut self, at: u64, amp: f32) {
        let held = at >= self.read;
        self.sounds.retain(|s| s.0 < at);
        self.sounds.push((at, amp, held));
        self.read = self.read.min(at);
    }

    /// A jump: the ring's music goes, the next starts where it was written to.
    fn jump(&mut self) {
        self.read = self.written;
    }
}

impl Ring for Arc<Mutex<Tape>> {
    fn available(&self) -> usize {
        let t = self.lock();
        t.written.saturating_sub(t.read) as usize
    }
    fn pull(&mut self, out: &mut [f32]) -> usize {
        let mut t = self.lock();
        let at = t.read;
        let n = ((out.len() / 2) as u64).min(t.written.saturating_sub(at));
        for k in 0..n {
            let f = t.frame(at + k);
            out[k as usize * 2..k as usize * 2 + 2].copy_from_slice(&f);
        }
        t.read = at + n;
        n as usize
    }
    fn ending(&self) -> bool {
        let t = self.lock();
        t.written == t.end
    }
    fn position(&self) -> u64 {
        self.lock().read
    }
    fn skip(&mut self, frames: u64) -> u64 {
        let mut t = self.lock();
        let n = frames.min(t.written - t.read);
        t.read += n;
        n
    }
    fn peek(&mut self, out: &mut [f32]) -> usize {
        let n = self.pull(out);
        self.lock().read -= n as u64;
        n
    }
}

/// How the output behaves.
#[derive(Clone, Copy, Debug)]
pub(super) struct Output {
    pub period_ms: i64,
    pub delay_ms: i64,
    stamp_after_ms: i64,
    jitter_us: i64,
    packet_us: i64,
}

impl Output {
    pub fn stamp_after_ms(&self) -> i64 {
        self.stamp_after_ms
    }
}

pub(super) const SPEAKER: Output = Output { period_ms: 20, delay_ms: 40, stamp_after_ms: 60, jitter_us: 50, packet_us: 0 };
/// A2DP on a Galaxy S22: a long way to the ear, no timestamp for a while after a start, then one per
/// packet with milliseconds of jitter, stall-corrected between packets.
pub(super) const BLUETOOTH: Output = Output { period_ms: 20, delay_ms: 250, stamp_after_ms: 400, jitter_us: 3_000, packet_us: 23_220 };
const OUTPUTS: [Output; 5] = [SPEAKER, Output { period_ms: 5, delay_ms: 10, ..SPEAKER }, Output { period_ms: 40, delay_ms: 80, ..SPEAKER }, Output { delay_ms: 150, ..BLUETOOTH }, BLUETOOTH];

struct Rig {
    writer: Writer<Arc<Mutex<Tape>>>,
    tape: Arc<Mutex<Tape>>,
    air: Air,
    control: Control,
    now: Arc<AtomicI64>,
    next: Option<i64>,
    wakes: u32,
    /// Bursts the engine made.
    bursts: u32,
    /// The engine makes no music until then, ns.
    stalled: i64,
    /// Once checked: the worst difference, frames, between the engine's play head and what was presented.
    head_error: Option<u64>,
}

/// What the ring holds past a full track, as the engine leaves it.
const STAGED: i64 = 500 * MS;

impl Rig {
    fn new(out: Output) -> Rig {
        Rig::with(out, |_| {})
    }

    fn with(out: Output, set: impl FnOnce(&mut AirOpener)) -> Rig {
        let start = 1_000 * MS;
        let now = Arc::new(AtomicI64::new(start));
        let tape = Arc::new(Mutex::new(Tape { read: 0, written: 0, sounds: vec![(0, 0.5, false)], end: u64::MAX }));
        let frames = track_frames(RATE, false);
        let clock = now.clone();
        let (air, mut opener) = Air::new(out, Arc::new(move || clock.load(Ordering::Relaxed)));
        opener.trace = true;
        set(&mut opener);
        let format = OutputFormat { rate: RATE, channels: 2, bits: 0 };
        let opened = opener.open(format, Samples::Float, frames).expect("opens");
        let writer = Writer::new(tape.clone(), opened, Box::new(opener), frames, format, true, Arc::new(AtomicU64::new(0)));
        Rig { writer, tape, air, control: Control::default(), now, next: Some(start), wakes: 0, bursts: 0, stalled: 0, head_error: None }
    }

    fn now(&self) -> i64 {
        self.now.load(Ordering::Relaxed)
    }

    /// Frames before the engine must write more.
    fn left(&self) -> u64 {
        let heard = self.writer.heard(self.now());
        self.tape.lock().written.saturating_sub(heard)
    }

    /// A turn of the engine: the writer's step, music made again if it wants that, and a burst when little
    /// is left or music was made again.
    fn wake(&mut self) {
        self.wakes += 1;
        let now = self.now();
        let mut due = self.writer.step(now, &mut self.control);
        if self.writer.wants_again(now) {
            let amp = self.tape.lock().sounds.last().expect("the first").1;
            self.make_again(amp);
            due = self.writer.step(now, &mut self.control);
        }
        let low = frames_of(1_750 * MS).min((self.writer.voice.capacity + frames_of(STAGED)) / 2);
        if now >= self.stalled {
            let mut made = 0;
            loop {
                let (room, heard, replacing) = (self.writer.room(now), self.writer.heard(now), self.writer.replacing());
                let more = {
                    let mut t = self.tape.lock();
                    let to = (t.read + room + frames_of(STAGED)).min(t.end).max(t.written);
                    // Only what little is left, or a track that has room for more: not a bit at each wake.
                    let more = to - t.written;
                    if more > 0 && (made > 0 || replacing || t.written.saturating_sub(heard) <= low) { t.written = to; more } else { 0 }
                };
                if more == 0 {
                    break;
                }
                made += more;
                due = self.writer.step(now, &mut self.control);
            }
            self.bursts += u32::from(made > frames_of(1_000 * MS));
        }
        let wait = self.left().saturating_sub(low);
        let write = self.control.playing.then(|| now.max(self.stalled) + ns_of(wait) + MS);
        self.next = [due.map(|ms| now + (ms as i64).max(1) * MS), write.filter(|_| !self.tape.ending())].into_iter().flatten().min();
    }

    /// Runs the clock for `ms`: the mixer every period, the engine when it is due.
    fn run(&mut self, ms: i64) {
        let end = self.now() + ms * MS;
        loop {
            let to = [self.next, Some(self.air.next_mix), Some(end)].into_iter().flatten().min().expect("the end").max(self.now());
            self.now.store(to, Ordering::Relaxed);
            if self.air.next_mix == to {
                self.air.mix(to);
                self.check_head(to);
            }
            if self.next.is_some_and(|n| n <= to) {
                self.wake();
            }
            if to >= end {
                break;
            }
        }
    }

    /// The engine's play head against the frame presented now.
    fn check_head(&mut self, now: i64) {
        if !self.control.playing || self.head_error.is_none() {
            return;
        }
        let d = frames_of(now - self.air.origin) as usize;
        let Some(&[_, number]) = self.air.heard.get(d) else { return };
        if number < 1.0 || number.fract() != 0.0 {
            return;
        }
        self.head_error = self.head_error.max(Some(self.writer.heard(now).abs_diff(number as u64 - 1)));
    }

    fn play(&mut self) {
        self.control.playing = true;
        self.wake();
    }

    /// The music from the first frame the track can replace made at level `amp`, as `RingTrack::freeze` and
    /// `cut` do it.
    fn make_again(&mut self, amp: f32) {
        let now = self.now();
        let at = self.writer.replaceable(now);
        let behind = at < self.tape.lock().read;
        self.tape.lock().change(at, amp);
        if behind {
            self.writer.replace(now, at);
        } else {
            self.writer.unreplaced(now);
        }
    }

    fn change(&mut self, amp: f32) {
        self.make_again(amp);
        self.wake();
    }

    /// A sound page started tuning (`Engine::set_shallow`) or stopped.
    fn in_sight(&mut self, on: bool) {
        self.control.shallow = on;
        self.wake();
    }

    /// Paused with the engine's fade, and resumed after `ms`.
    fn pause_for(&mut self, ms: i64) {
        self.control.ramp = Some((None, 0.0, 100));
        self.wake();
        self.run(100);
        self.control.playing = false;
        self.wake();
        self.run(ms);
        self.control.playing = true;
        self.control.ramp = Some((Some(0.0), 1.0, 100));
        self.wake();
    }

    fn jump(&mut self) -> u64 {
        let to = {
            let mut t = self.tape.lock();
            t.jump();
            t.read
        };
        self.writer.restart(self.now());
        self.wake();
        to
    }

    /// The track heard: the one last opened and not let go.
    fn wire(&self) -> Arc<Mutex<Wire>> {
        let wires = self.air.wires.lock();
        wires.iter().rfind(|w| !w.lock().released).expect("a track").clone()
    }

    /// Tracks opened so far, and those not let go.
    fn tracks(&self) -> (usize, usize) {
        let wires = self.air.wires.lock();
        (wires.len(), wires.iter().filter(|w| !w.lock().released).count())
    }

    /// Times a track was emptied to play on.
    fn flushes(&self) -> usize {
        self.air.wires.lock().iter().map(|w| w.lock()).filter(|w| !w.released).map(|w| w.flushes).sum()
    }
}

/// What was heard, measured.
#[derive(Debug)]
struct Heard {
    /// The furthest a frame's number was from its count since the first, silence left out.
    slip: f64,
    /// The longest silence, frames.
    gap: u64,
    /// The level of each 10 ms against the music's lowest and highest, dB.
    level_db: (f64, f64),
    /// The largest jump in the music's slope (second difference), full scale.
    click: f64,
}

/// One full period of the test tone has RMS amplitude / √2.
fn tone_level(period: &[[f64; 2]]) -> f64 {
    let power = period.iter().map(|h| h[0].powi(2)).sum::<f64>() / period.len() as f64;
    power.sqrt() * std::f64::consts::SQRT_2
}

/// Measures the heard music from device frame `from` to `to` against the levels `amps` it may have.
fn measure(heard: &[[f64; 2]], from: usize, to: usize, amps: (f32, f32)) -> Heard {
    let heard = &heard[from..to];
    let silent = |h: &[f64; 2]| h[0] == 0.0 && h[1] == 0.0;
    // Each frame heard is the next one after the last, two tracks handing over included: their sum at the
    // same frame carries its number.
    let sounding: Vec<&[f64; 2]> = heard.iter().filter(|h| !silent(h)).collect();
    // A handover a frame off is spread over the mix it takes: only the count from the first on shows it whole.
    let first = sounding.first().map_or(0.0, |h| h[1]);
    let slip = sounding.iter().enumerate().map(|(i, h)| (h[1] - first - i as f64).abs()).fold(0.0, f64::max);
    let (mut gap, mut run) = (0, 0);
    for h in heard {
        run = if silent(h) { run + 1 } else { 0 };
        gap = gap.max(run);
    }
    // 10 ms is a whole period of the tone.
    let w = RATE as usize / 100;
    let (mut low, mut high) = (f64::MAX, f64::MIN);
    for k in (0..heard.len() - w).step_by(w / 4) {
        let level = tone_level(&heard[k..k + w]);
        low = low.min(20.0 * (level / amps.0 as f64).log10());
        high = high.max(20.0 * (level / amps.1 as f64).log10());
    }
    let click = heard.windows(3).map(|v| (v[2][0] - 2.0 * v[1][0] + v[0][0]).abs()).fold(0.0, f64::max);
    Heard { slip, gap, level_db: (low, high), click }
}

/// Plays 10 s deep, runs `script`, then 8 s more; measures from 1 s before the script.
fn heard_on(mut r: Rig, script: impl FnOnce(&mut Rig)) -> (Rig, Heard) {
    r.play();
    r.run(10_000);
    let from = frames_of(r.now() - r.air.origin) as usize - RATE as usize;
    r.head_error = Some(0);
    script(&mut r);
    r.run(8_000);
    let to = frames_of(r.now() - r.air.origin) as usize;
    let amps = {
        let t = r.tape.lock();
        let levels = t.sounds.iter().map(|s| s.1);
        (levels.clone().fold(0.5, f32::min), levels.fold(0.5, f32::max))
    };
    let h = measure(&r.air.heard, from, to, amps);
    (r, h)
}

fn heard_after(out: Output, script: impl FnOnce(&mut Rig)) -> (Rig, Heard) {
    heard_on(Rig::new(out), script)
}

/// Every frame heard once, in order, at its level, with no gap or click, the engine's play head where
/// the ear is, no track emptied, and one left.
fn assert_seamless(what: &str, out: Output, r: &Rig, h: &Heard) {
    assert!(h.slip < 1e-3, "{what}: every frame heard once, in order: {h:?}");
    assert_eq!(h.gap, 0, "{what}: no silence: {h:?}");
    assert!(h.level_db.0 > -0.5 && h.level_db.1 < 0.5, "{what}: no dip or bump: {h:?}");
    assert!(h.click < 1e-3, "{what}: no click: {h:?}");
    // As far off as the output's timestamps are (a packet, stall-corrected).
    let off = frames_of(MS / 10 + (out.jitter_us + out.packet_us) * 1_000);
    assert!(r.head_error.is_some_and(|e| e <= off), "{what}: the engine's play head is where the ear is: {:?} frames off", r.head_error);
    assert_eq!((r.flushes(), r.tracks().1), (0, 1), "{what}: never emptied, one track left");
    let w = r.wire();
    let w = w.lock();
    assert!(w.started && w.volume == 1.0, "{what}: playing");
}

/// Frames over which music fades in after the track was emptied while heard.
const FADED: usize = (RATE as i64 * nori_player::pipeline::BLEND_US / 1_000_000) as usize;

/// The first frame of music in the track heard.
fn first_played(r: &Rig) -> u64 {
    let wire = r.wire();
    let wire = wire.lock();
    let trace = wire.trace.as_ref().expect("traced");
    let music = trace.iter().position(|t| t.1 != 0.0).expect("music");
    // Its first frames may fade in, their numbers with them: counted back from after that.
    trace[music + FADED].1 as u64 - 1 - FADED as u64
}

/// The mixer is still presenting music, in order since the last flush (whatever its volume).
fn every_frame_once(r: &Rig) -> bool {
    let wire = r.wire();
    let wire = wire.lock();
    let trace = wire.trace.as_ref().expect("traced");
    let now = frames_of(r.now() - r.air.origin);
    // A second track's silence first.
    let music = trace.iter().position(|t| t.1 > 0.0).map_or(0, |at| (at + FADED).min(trace.len()));
    trace.last().is_some_and(|&(at, _)| at + r.air.period >= now) && trace[music..].windows(2).all(|p| p[1].1 == p[0].1 + 1.0)
}

/// Ms from `at_ns` until the ear hears the music halfway from level `old` to `new`.
fn heard_in_ms(r: &Rig, at_ns: i64, old: f32, new: f32) -> i64 {
    let w = RATE as usize / 100;
    let from = frames_of(at_ns - r.air.origin) as usize;
    let half = f64::from((old + new) / 2.0);
    let heard = &r.air.heard;
    let direction = f64::from((new - old).signum());
    // Each 10 ms window differs from the previous one by just two samples.
    let mut power = heard[from..from + w].iter().map(|h| h[0].powi(2)).sum::<f64>();
    let k = (from..heard.len() - w)
        .find(|&k| {
            let level = (power / w as f64).sqrt() * std::f64::consts::SQRT_2;
            power += heard[k + w][0].powi(2) - heard[k][0].powi(2);
            // At a tie, decide with the original window rather than accumulated rounding.
            let level = if (level - half).abs() < 1e-8 { tone_level(&heard[k..k + w]) } else { level };
            (level - half) * direction >= 0.0
        })
        .expect("heard");
    ns_of((k + w / 2 - from) as u64) / MS
}

/// Measure the device's last complete period, independent of the ring and the writer's clock.
fn assert_heard_level(r: &Rig, expected: f64, what: &str) {
    let end = frames_of(r.now() - r.air.origin) as usize;
    let level = tone_level(&r.air.heard[end - RATE as usize / 100..end]);
    assert!((level - expected).abs() < 1e-6, "{what}: heard level {level}, expected {expected}");
}

/// What a change is heard after, past the output's own latency, ms: a second track started, measured and
/// filled, its silence played out.
const HANDED_MS: i64 = 260;

#[test]
fn deep_changes_are_handed_over() {
    // Out of sight, a change goes into a second track that takes over in step, wherever the change falls in
    // the mixer's period and however late the track joins it: one sum, frame for frame, soon.
    for out in OUTPUTS {
        for late in 0..=2 {
            for k in 0..5 {
                let mut at = 0;
                let what = format!("{out:?}, joining {late} mixes late, {k}");
                let (r, h) = heard_on(Rig::with(out, |o| o.late = vec![0, late]), |r| {
                    r.run(k * 7);
                    at = r.now();
                    r.change(0.6);
                });
                assert_seamless(&what, out, &r, &h);
                assert_eq!(r.tracks().0, 2, "{what}: the first try did");
                let ms = heard_in_ms(&r, at, 0.5, 0.6) - out.delay_ms - i64::from(late) * out.period_ms;
                assert!(ms <= HANDED_MS + out.period_ms, "{what}: heard {ms} ms after the output's own latency");
                assert_heard_level(&r, 0.6, &what);
            }
        }
    }
}

#[test]
fn changes_one_after_another_each_heard() {
    // Closer together than a handover takes: the engine holds a slider's changes for one
    // ([`Writer::replacing`]), others start it over. The last is heard, nothing between is.
    for out in OUTPUTS {
        for step_ms in [3, 30, 60, 100, 170, 400] {
            let what = format!("{step_ms} ms apart on {out:?}");
            let (r, h) = heard_after(out, |r| {
                for k in 1..=4 {
                    r.change(0.5 + 0.02 * k as f32);
                    r.run(step_ms);
                }
            });
            assert_seamless(&what, out, &r, &h);
            assert_heard_level(&r, 0.58, &what);
        }
    }
}

#[test]
fn a_second_track_refused_or_smaller() {
    // Refused, the change is heard after what the track holds: late, with no gap.
    for out in [SPEAKER, BLUETOOTH] {
        let what = format!("refused on {out:?}");
        let (r, h) = heard_on(Rig::with(out, |o| o.most = 1), |r| {
            r.change(0.6);
            r.run(8_000);
        });
        assert_seamless(&what, out, &r, &h);
        assert_eq!(r.tracks(), (1, 1), "{what}");
        assert_heard_level(&r, 0.6, &what);

        // One with memory for only three seconds more: that is what plays on, filled more often.
        let what = format!("smaller on {out:?}");
        let (mut r, h) = heard_on(Rig::with(out, |o| o.largest = 3 * RATE as u64), |r| r.change(0.6));
        assert_seamless(&what, out, &r, &h);
        let bursts = r.bursts;
        r.run(30_000);
        assert!(every_frame_once(&r) && r.bursts - bursts >= 14, "{what}: {} bursts", r.bursts - bursts);
    }
    // Before Android 12 a track starts only once full: the second is small until it runs.
    let (r, h) = heard_on(Rig::with(SPEAKER, |o| o.starts_full = true), |r| r.change(0.6));
    assert_seamless("starts full", SPEAKER, &r, &h);
}

#[test]
fn a_jump_with_no_second_track_fades() {
    for out in OUTPUTS {
        for (starts_full, exact_head) in [(false, true), (true, true), (false, false)] {
            let what = format!("starts full {starts_full}, exact head {exact_head}, on {out:?}");
            let asked: Arc<AtomicU64> = Arc::default();
            let count = asked.clone();
            let mut r = Rig::with(out, |o| {
                (o.most, o.starts_full, o.asked) = (1, starts_full, count);
                o.heads = if exact_head { Heads::Exact } else { Heads::Rounded };
            });
            r.play();
            r.run(5_000);
            for k in 0..6 {
                let before = asked.load(Ordering::Relaxed);
                let from = r.air.heard.len() - RATE as usize / 5;
                // At another place in the tone each time.
                r.run(17 * k + 1);
                let to = r.jump();
                if k == 3 {
                    // Another one while the first fades.
                    r.run(9);
                    r.jump();
                }
                r.run(2_500);
                let h = measure(&r.air.heard, from, r.air.heard.len() - 4_800, (0.5, 0.5));
                let step = r.air.heard[from..].windows(2).map(|w| (w[1][0] - w[0][0]).abs()).fold(0.0, f64::max);
                // The tone's own is 0.0065, a 5 ms fade's 0.0021 more.
                assert!(step < 0.009, "{what}, jump {k}: a step of {step}");
                // Silent for the mix that sees the track emptied and those it starts in.
                assert!(h.gap <= frames_of((3 * out.period_ms + 25) * MS), "{what}, jump {k}: {} ms silent", h.gap / 48);
                assert!(every_frame_once(&r) && first_played(&r) >= to, "{what}, jump {k}");
                assert_eq!(asked.load(Ordering::Relaxed) > before, k < 2, "{what}, jump {k}: asked for a second track only twice");
                assert_eq!(r.tracks(), (1, 1), "{what}");
            }
            r.control.route += 1;
            r.wake();
            let before = asked.load(Ordering::Relaxed);
            r.jump();
            r.run(1_000);
            assert!(asked.load(Ordering::Relaxed) > before, "{what}: asked on another route");
        }
    }
}

#[test]
fn a_handover_disturbed() {
    for out in [SPEAKER, BLUETOOTH] {
        // The output moves mid-handover: the second track's head jumps. Let go, and another tried.
        for after in [30, 60, 90, 110] {
            let what = format!("moved after {after} ms on {out:?}");
            let (r, h) = heard_after(out, |r| {
                r.change(0.6);
                r.run(after);
                if r.writer.second.is_some() {
                    let w = r.wire();
                    let mut w = w.lock();
                    let n = w.queue.len().min(700);
                    w.queue.drain(..n);
                    w.consumed += n as u64;
                }
            });
            assert_seamless(&what, out, &r, &h);
            assert_heard_level(&r, 0.6, &what);
        }
        // Paused and played on at each moment of it.
        for after in [10, 60, 90, 130, 400] {
            let what = format!("paused after {after} ms on {out:?}");
            let (r, h) = heard_after(out, |r| {
                r.change(0.6);
                r.run(after);
                r.pause_for(1_000);
            });
            // What the last step of a fade out leaves, wherever in the mixer's period the pause falls.
            assert!(h.click < 3e-3, "{what}: no click: {h:?}");
            assert!(every_frame_once(&r) && r.tracks().1 == 1, "{what}");
            assert_heard_level(&r, 0.6, &what);
            // A jump at each moment of it: the new music alone.
            let what = format!("jumped after {after} ms on {out:?}");
            let mut to = 0;
            let (r, _) = heard_after(out, |r| {
                r.change(0.6);
                r.run(after);
                to = r.jump();
            });
            let first = first_played(&r);
            assert_eq!(first, to, "{what}: from its first frame");
            assert!(every_frame_once(&r) && r.tracks().1 == 1, "{what}");
        }
    }
}

#[test]
fn where_no_handover_works_the_music_plays_on() {
    // Second tracks that never start, or whose play heads never hold a distance: the old sound plays on, the
    // change follows it, and after two the route is known not to do it, until it changes.
    for out in [SPEAKER, BLUETOOTH] {
        for (what, set) in [("never starting", (|o| o.late = [vec![0], vec![u32::MAX; 40]].concat()) as fn(&mut AirOpener)), ("unsteady", |o| o.heads = Heads::Unsteady)] {
            let what = format!("{what} on {out:?}");
            let (mut r, h) = heard_on(Rig::with(out, set), |r| {
                r.change(0.6);
                r.run(18_000);
            });
            assert_seamless(&what, out, &r, &h);
            assert_heard_level(&r, 0.6, &what);
            let from = r.air.heard.len();
            r.change(0.55);
            r.run(16_000);
            assert_eq!(r.tracks(), (3, 1), "{what}: two tries in all");
            r.change(0.5);
            r.run(16_000);
            assert_eq!(r.tracks(), (3, 1), "{what}: not tried again");
            assert_heard_level(&r, 0.5, &what);
            let h = measure(&r.air.heard, from - RATE as usize, from + 31 * RATE as usize, (0.5, 0.6));
            assert!(h.gap == 0 && h.slip < 1e-3 && h.click < 1e-3, "{what}: {h:?}");
            r.control.route += 1;
            r.wake();
            r.change(0.6);
            r.run(500);
            assert_eq!(r.tracks().0, 4, "{what}: tried on another route");
        }
        // A jump there: silent for as long as a track may take to start, the next ones no longer than it
        // takes to empty the first.
        let mut r = Rig::with(out, |o| o.late = [vec![0], vec![u32::MAX; 40]].concat());
        r.play();
        r.run(5_000);
        for most_ms in [800, 100] {
            let from = r.air.heard.len();
            let to = r.jump();
            r.run(3_000);
            let h = measure(&r.air.heard, from - 4_800, r.air.heard.len() - 4_800, (0.5, 0.5));
            assert!(h.gap <= frames_of((most_ms + out.delay_ms) * MS), "{out:?}: {} ms silent", h.gap / 48);
            assert!(every_frame_once(&r) && first_played(&r) == to, "{out:?}: from its first frame");
        }
    }
}

#[test]
fn a_sound_page_closed_during_its_handover() {
    // The small track on its way takes over deep: no more wakes than ever, and no gap.
    for out in [SPEAKER, BLUETOOTH] {
        for after in [5, 40, 60, 80, 100, 130, 160, 200, 260] {
            let what = format!("closed after {after} ms on {out:?}");
            let mut wakes = 0;
            let (r, h) = heard_after(out, |r| {
                r.in_sight(true);
                r.run(after);
                r.in_sight(false);
                r.run(20_000);
                let woke = r.wakes;
                r.run(60_000);
                wakes = r.wakes - woke;
            });
            assert_seamless(&what, out, &r, &h);
            assert!(wakes <= 8, "{what}: {wakes} wakes a minute");
        }
    }
}

#[test]
fn memory_that_comes_back_late() {
    // Room for two whole tracks and a half; what one let go held is back only a while after (Galaxy S21 FE:
    // about 80 ms).
    let whole = track_frames(RATE, false);
    for out in [SPEAKER, BLUETOOTH] {
        for step_ms in [60, 100, 150, 200, 250, 400] {
            let what = format!("{step_ms} ms apart on {out:?}");
            let (r, h) = heard_on(Rig::with(out, |o| (o.memory, o.back_ms) = (whole * 5 / 2, 90)), |r| {
                for k in 1..=5 {
                    r.change(0.5 + 0.02 * k as f32);
                    r.run(step_ms);
                }
            });
            assert_seamless(&what, out, &r, &h);
            assert_heard_level(&r, 0.6, &what);
            assert_eq!(r.wire().lock().opened, whole, "{what}: a whole track");
        }
        // Later than is waited for: a smaller one, and a whole one once there is room.
        let what = format!("much later on {out:?}");
        let mut small = 0;
        let (r, h) = heard_on(Rig::with(out, |o| (o.memory, o.back_ms) = (whole * 5 / 2, 700)), |r| {
            r.change(0.55);
            r.run(500);
            r.change(0.6);
            r.run(700);
            small = r.wire().lock().opened;
        });
        assert_seamless(&what, out, &r, &h);
        assert_heard_level(&r, 0.6, &what);
        assert_eq!((small, r.wire().lock().opened), (whole / 2, whole), "{what}");
    }
}

#[test]
fn rounded_play_heads_are_in_step() {
    // A 48 kHz track on a 44.1 kHz mixer: the distance goes between two frames next to each other.
    for (out, told) in OUTPUTS.into_iter().flat_map(|o| [(o, false), (o, true)]) {
        let what = format!("rounded, told {told}, on {out:?}");
        let (r, h) = heard_on(Rig::with(out, |o| o.heads = Heads::Rounded), |r| {
            r.control.resampled = told;
            for k in 0..11 {
                let level = if k % 2 == 0 { 0.6 } else { 0.5 };
                let at = r.now();
                r.change(level);
                r.run(1_200 + 37 * k);
                let ms = heard_in_ms(r, at, 1.1 - level, level);
                // Not told, the first may have to show it.
                let again = if told || k > 0 { 0 } else { 300 };
                assert!(ms < 400 + again + 9 * out.period_ms + out.delay_ms, "{what}: heard after {ms} ms");
            }
        });
        assert_seamless(&what, out, &r, &h);
        assert_heard_level(&r, 0.6, &what);
        assert!(r.tracks().0 <= 13, "{what}: one try each, but one that shows it: {:?}", r.tracks());
    }
}

#[test]
fn an_engine_held_up_does_not_stop_the_music() {
    // Held up for 1.7 s just as a burst is due: the track plays on. During a handover it only comes later.
    let (r, h) = heard_after(SPEAKER, |r| {
        r.stalled = r.now() + 1_700 * MS;
        r.run(30_000);
    });
    assert_seamless("at a burst", SPEAKER, &r, &h);
    let (r, h) = heard_after(SPEAKER, |r| {
        r.change(0.6);
        r.stalled = r.now() + 600 * MS;
    });
    assert_seamless("in a handover", SPEAKER, &r, &h);
}

#[test]
fn asleep_between_bursts() {
    for out in [SPEAKER, BLUETOOTH] {
        let mut r = Rig::new(out);
        r.play();
        r.run(15_000);
        let (wakes, bursts) = (r.wakes, r.bursts);
        r.run(120_000);
        let (wakes, bursts) = (r.wakes - wakes, r.bursts - bursts);
        assert!((10..=13).contains(&bursts) && wakes == bursts, "{out:?}: {wakes} wakes for {bursts} bursts in two minutes");
        assert!(every_frame_once(&r));
    }
}

#[test]
fn in_sight_changes_are_heard_soon() {
    // In sight and drained to shallow, a change at moments through the track's top-up cycle: in place,
    // seamless, heard within the output's own latency and a shallow track's 120 ms besides.
    for out in OUTPUTS {
        let mut worst = 0;
        for k in 0..8 {
            let mut at = 0;
            let (r, h) = heard_after(out, |r| {
                r.in_sight(true);
                r.run(12_000 + k * 17);
                at = r.now();
                r.change(0.6);
            });
            let what = format!("in sight on {out:?}, {k}");
            assert_seamless(&what, out, &r, &h);
            worst = worst.max(heard_in_ms(&r, at, 0.5, 0.6));
        }
        let late = worst - out.delay_ms - out.period_ms;
        assert!(late <= SHALLOW_TRACK_US / 1_000 + 2 * out.period_ms, "{out:?}: heard {late} ms after the output's own latency at worst");
    }

    // Changes one after another, faster than the track takes music (each made where the last was, in its
    // blend) and slower: every step heard, no click.
    for (out, step_ms) in [(SPEAKER, 2), (SPEAKER, 40), (BLUETOOTH, 3), (BLUETOOTH, 100)] {
        let what = format!("changed in {step_ms} ms steps on {out:?}");
        let (r, h) = heard_after(out, |r| {
            r.in_sight(true);
            r.run(12_000);
            for k in 1..=25 {
                r.change(0.5 + 0.01 * k as f32);
                r.run(step_ms);
            }
        });
        assert_seamless(&what, out, &r, &h);
        assert_heard_level(&r, 0.75, &what);
    }
}

#[test]
fn coming_in_sight_is_handed_over() {
    // Tuning starts with seconds in the track: a small one takes over, the same music, and each change after
    // that is heard soon.
    for out in OUTPUTS {
        let what = format!("{out:?}");
        let (mut first, mut later) = (0, 0);
        let (r, h) = heard_after(out, |r| {
            r.in_sight(true);
            r.run(100);
            first = r.now();
            r.change(0.6);
            r.run(2_000);
            assert!(r.left() < frames_of(3_000 * MS), "{what}: small");
            later = r.now();
            r.change(0.7);
        });
        assert_seamless(&what, out, &r, &h);
        let ms = heard_in_ms(&r, first, 0.5, 0.6);
        assert!(ms <= out.delay_ms + out.period_ms + 2 * HANDED_MS, "{what}: heard after {ms} ms");
        let ms = heard_in_ms(&r, later, 0.6, 0.7);
        assert!(ms <= out.delay_ms + 3 * out.period_ms + 120, "{what}: heard after {ms} ms");
        assert_heard_level(&r, 0.7, &what);
    }
}

#[test]
fn leaving_sight_fills_the_track() {
    // Out of sight again, shallow or still draining: the track is written further at once, with no gap,
    // then topped up once a burst.
    for (out, in_sight_ms) in [(SPEAKER, 15_000), (BLUETOOTH, 15_000), (SPEAKER, 3_000), (BLUETOOTH, 3_000)] {
        let what = format!("{out:?} after {in_sight_ms} ms in sight");
        let mut wakes = 0;
        let (r, h) = heard_after(out, |r| {
            r.in_sight(true);
            r.run(in_sight_ms);
            r.in_sight(false);
            r.run(100);
            assert!(r.left() > frames_of(9_000 * MS), "{what}: deep at once");
            r.run(15_000);
            let woke = r.wakes;
            r.run(60_000);
            wakes = r.wakes - woke;
        });
        assert_seamless(&what, out, &r, &h);
        assert!(wakes <= 8, "{what}: a wake every ten seconds or so: {wakes}");
    }
}

#[test]
fn pause_and_jump_in_each_state() {
    // Deep, in sight, just come in sight, filling again after leaving sight: a pause (the engine
    // fading out first) plays on from where it was; a jump empties the track for the new music, played
    // from its first frame.
    type Into = fn(&mut Rig);
    let states: [(&str, Into); 4] = [
        ("deep", |_| {}),
        ("shallow", |r| {
            r.in_sight(true);
            r.run(12_000);
        }),
        ("just come in sight", |r| {
            r.in_sight(true);
            r.run(1_000);
        }),
        ("filling", |r| {
            r.in_sight(true);
            r.run(12_000);
            r.in_sight(false);
            r.run(10);
        }),
    ];
    for out in [SPEAKER, BLUETOOTH] {
        for (state, into) in states {
            let what = format!("{state} on {out:?}");
            let (r, h) = heard_after(out, |r| {
                into(r);
                r.change(0.6);
                r.pause_for(2_000);
            });
            assert!(h.gap >= frames_of(1_900 * MS), "{what}: the two-second pause was silent: {h:?}");
            assert!(every_frame_once(&r), "{what}: paused, on from the frame it paused at");
            assert!(h.click < 2e-3, "{what}: no click: {h:?}");

            let mut jumped = 0;
            let (r, _) = heard_after(out, |r| {
                into(r);
                jumped = r.jump();
            });
            let first = first_played(&r);
            assert_eq!(first, jumped, "{what}: from its first frame");
            assert!(every_frame_once(&r), "{what}: and on, every frame once");
        }
    }
}
