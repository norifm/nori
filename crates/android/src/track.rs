//! nori-engine's Android output (`AudioOutput`): the engine writes its music into an AudioTrack itself
//! ([`nori_engine::Direct`]), the one buffer that holds finished music.
//!
//! In the background the track is deep: a burst and what is left as the engine wakes for the next
//! ([`TRACK_US`]). The engine's ring only holds what is on its way in. [`Writer::step`] runs on the engine's
//! thread, as music is written and when it asked to be back: fades (every `FADE_TICK_MS`; they run at the
//! track volume since seconds sit in the track), two clock readings after a start ([`SETTLE_MS`]), a handover
//! under way.
//!
//! What the track holds cannot be changed. A change of the music in it is made again from just past the
//! play head into a second track, silent beside the first, and handed over to in step ([`Second`]): heard
//! without a dip, click or gap. With no second track to be had the change waits for what the track holds;
//! paused or bit-perfect the track is emptied and starts again from the ear. A jump crosses over to other
//! music the same way, with nothing to be in step with ([`Writer::jump`]); with no second track, what is heard
//! fades before the track is emptied for it ([`Emptying`]).
//!
//! While a sound page is tuned (`AudioOutput::shallow`) the track holds a fraction of a second, sized for
//! the route ([`shallow_marks`]: latency, min buffer, wake lateness) and grown when the writer sees more
//! latency or underruns ([`Needs`]), so a sound change is heard soon in what is written next. It is resized
//! in place with `setBufferSizeInFrames` ([`Sink::resize`]); a deep one full of music is handed over to a
//! small one.
//!
//! A track that fails a write is dead: another is opened and the music made again from the ear; if that
//! fails the engine is told ([`AudioOutput::failed`]).
//!
//! A track that takes less than it claims is re-sized to what it held when it refused a write
//! ([`Writer::refused`]); writes are timed by what the track holds, not by what was pulled.
//!
//! No JNI here: the AudioTrack is a [`Sink`] (player.rs has the real one), so the tests run on a
//! simulated track and virtual clock.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use nori_engine::{AudioOutput, Beside, DeviceWatch, Direct, Feed, OutputFormat};
use nori_player::burst::{BUFFER_US, LOW_US};
use nori_player::pcm::{Depth as Samples, Finish};
use nori_player::transport::{fade_step, FADE_TICK_MS};
use parking_lot::Mutex;

/// Track size: a burst, and what is left as the engine wakes for the next.
pub(crate) const TRACK_US: i64 = BUFFER_US + LOW_US;
/// Shallow track size on the speaker: 80-120 ms (its latency included) is how soon a change made with the
/// sound page tuned is heard.
pub(crate) const SHALLOW_TRACK_US: i64 = 120_000;
/// What a shallow track takes per top-up.
const SHALLOW_TOP_US: i64 = 40_000;
/// Wake lateness allowed for while shallow.
const SHALLOW_LATE_US: i64 = 40_000;
/// Largest a shallow track grows.
const SHALLOW_MOST_US: i64 = 1_500_000;
/// Observed latency this far above plan makes the shallow track deeper.
const LAG_STEP_US: i64 = 20_000;
/// Bytes per write (three JNI calls): what the ring holds of float stereo at most rates.
pub(crate) const CHUNK_BYTES: usize = 128 * 1024;
/// How long a track that took nothing is left alone.
const FILL_TICK_MS: u64 = 20;
/// Clock re-reads after a start (the device's first timestamps are late).
const SETTLE_MS: [i64; 2] = [250, 1_000];
/// Start threshold (`RustPlayer.openTrack`, `JavaTrack::resize`).
const START_US: i64 = 250_000;
/// Size a starts-when-full track (pre-Android 12) gets after a flush until it starts, so it starts as
/// soon as a 12+ track would instead of after filling eleven seconds.
const PRIMING_US: i64 = 250_000;

/// The AudioTrack as the writer uses it.
pub(crate) trait Sink: Send {
    /// Staging memory, [`CHUNK_BYTES`] long, fixed for the sink's life.
    fn staging(&mut self) -> &mut [f32];
    /// Non-blocking write of staging bytes `from..from + len`: bytes taken, or the error code (the track
    /// is dead).
    fn write(&mut self, from: usize, len: usize) -> Result<usize, i32>;
    fn play(&mut self);
    fn pause(&mut self);
    /// Drops unplayed data. Only while paused or stopped.
    fn flush(&mut self);
    fn set_volume(&mut self, volume: f32);
    /// Frames presented since the last flush, the CLOCK_MONOTONIC ns of that reading, and whether the device
    /// said so; else they are those the mixer took.
    fn heard(&mut self, playing: bool) -> Option<(u64, i64, bool)>;
    /// `setBufferSizeInFrames` (up to the opened size); keeps playing and drops nothing. Returns the size
    /// given.
    fn resize(&mut self, frames: u64) -> u64;
    /// The driver's estimate of the delay beyond the track before its first timestamp.
    fn route_latency_us(&self) -> Option<u64> {
        None
    }
    /// The current output route.
    fn route(&mut self) -> Route {
        Route::default()
    }
    /// `getUnderrunCount`.
    fn underruns(&mut self) -> Option<u64> {
        None
    }
    /// `getBufferSizeInFrames`: what [`Sink::resize`] set, or the whole buffer once the platform made the
    /// track again (a route change).
    fn size(&mut self) -> Option<u64> {
        None
    }
    /// Frames the mixer took since the last flush (the play head, ahead of presentation by the output's
    /// latency).
    fn consumed(&mut self) -> Option<u64> {
        None
    }
    /// `setStartThresholdInFrames` (Android 12 on): a new track plays once it holds this much. False where it
    /// waits to be full.
    fn starts_at(&mut self, _frames: u64) -> bool {
        false
    }
    fn release(&mut self);
}

/// What an output route reports, for [`shallow_marks`].
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    /// `getMinBufferSize` in frames: roughly the output's pull size.
    pub min_frames: Option<u64>,
    /// Output latency past the track (`getLatency` minus the track buffer), frames.
    pub latency_frames: Option<u64>,
    /// For the log: "Bluetooth", "the phone speaker".
    pub name: Option<&'static str>,
}

/// What the shallow track needs on the current output, reported and observed, in frames.
#[derive(Default, Clone, Copy, Debug)]
struct Needs {
    /// Output latency: counted as in the track by the writer's clock.
    lag: u64,
    /// Output pull size, grown on every underrun.
    pull: u64,
    /// Output name; a new name resets the needs.
    name: Option<&'static str>,
    /// Underrun count at the last reading.
    underruns: Option<u64>,
    /// Times grown for underruns.
    grown: u32,
}

/// `(low, capacity)` of the shallow track for an output with latency `lag` and pull size `pull`
/// (frames): low covers lag + pull + wake lateness (at least [`SHALLOW_TRACK_US`] less a top-up, at most
/// [`SHALLOW_MOST_US`]); capacity adds a top-up ([`SHALLOW_TOP_US`], or a quarter of low on a slow
/// output). An output reporting nothing gets 80/120 ms.
pub(crate) fn shallow_marks(rate: u32, lag: u64, pull: u64) -> (u64, u64) {
    let f = |us: i64| (rate as i64 * us / 1_000_000) as u64;
    let low = (lag + pull + f(SHALLOW_LATE_US)).max(f(SHALLOW_TRACK_US - SHALLOW_TOP_US)).min(f(SHALLOW_MOST_US));
    (low, low + f(SHALLOW_TOP_US).max(low / 4))
}

/// An opened sink, its buffer in frames, and whether it starts only when full (pre-Android 12).
pub(crate) struct Opened {
    pub sink: Box<dyn Sink>,
    pub frames: u64,
    pub starts_full: bool,
    pub samples: Samples,
    /// Mixed by the output's deep, power saving mixer.
    pub deep: bool,
}

/// Opens a track with a buffer of `frames`.
pub(crate) trait Opener: Send {
    fn open(&mut self, format: OutputFormat, samples: Samples, frames: u64) -> Result<Opened, String>;
    /// Whether music is to go out in 24 bits where 16 would do ([`samples_for`]).
    fn wide(&mut self) -> bool {
        false
    }
    /// The device takes no 24 bits, or not as deep a track of them: 16 from now on.
    fn not_wide(&mut self) {}
    /// The rate the mixer of the music's output runs at, Hz (0: unknown).
    fn mixer_rate(&mut self) -> u32 {
        0
    }
}

/// Smallest track [`open_fitting`] tries.
const FITTING_MIN_US: i64 = 1_000_000;

/// Opens a track of `frames`, halving on failure down to [`FITTING_MIN_US`]: the sound server has a few
/// MB per app, and 11.5 s of 96 kHz float (8.8 MB) fails with -12.
pub(crate) fn open_fitting(opener: &mut dyn Opener, format: OutputFormat, samples: Samples, frames: u64) -> Result<Opened, String> {
    let least = (format.rate as i64 * FITTING_MIN_US / 1_000_000) as u64;
    let mut ask = frames;
    loop {
        match opener.open(format, samples, ask) {
            Ok(o) => return Ok(o),
            Err(e) if ask / 2 >= least => {
                log(&format!("the AudioTrack would not open at {} ms ({e}): asking for half", ask * 1000 / format.rate.max(1) as u64));
                ask /= 2;
            }
            Err(e) => return Err(e),
        }
    }
}

/// What the track takes: float with the high quality setting, a bit-perfect song's own bits, else 24 bits where
/// `wide`, else 16.
pub(crate) fn samples_for(format: OutputFormat, float: bool, wide: bool) -> Samples {
    if float {
        Samples::Float
    } else if format.bits > 16 || format.bits == 0 && wide {
        Samples::Bits24
    } else {
        Samples::Bits16
    }
}

/// Opens the first track of an output, in 16 bits where only those are mixed deep, or where the device does not give a
/// 24-bit one all of `frames`: a smaller one is filled more often. What it opened in holds for every track beside it,
/// wherever the music goes by then.
fn open_music(opener: &mut dyn Opener, format: OutputFormat, float: bool, frames: u64) -> Result<Opened, String> {
    let samples = samples_for(format, float, opener.wide());
    if samples != Samples::Bits24 || format.bits > 0 {
        return open_fitting(opener, format, samples, frames);
    }
    let why = match opener.open(format, samples, frames) {
        Ok(o) if o.deep && o.frames >= frames / 10 * 9 => return Ok(o),
        Ok(mut o) => {
            o.sink.release();
            if o.deep {
                format!("it holds {} of {frames} frames", o.frames)
            } else {
                "it is not mixed deep".into()
            }
        }
        Err(e) => e,
    };
    let opened = open_fitting(opener, format, Samples::Bits16, frames);
    // An output that mixes nothing deep (Bluetooth, often) says nothing of the next one.
    if opened.as_ref().is_ok_and(|o| o.deep) {
        log(&format!("no 24-bit AudioTrack ({why}): 16-bit from now on"));
        opener.not_wide();
    }
    opened
}

/// The ring's read end: `nori_engine::Feed`, or a fake in tests.
pub(crate) trait Ring: Send {
    fn available(&self) -> usize;
    fn pull(&mut self, out: &mut [f32]) -> usize;
    /// [`Ring::pull`] of up to `n` samples, frames of `channels`, into the start of `staging` as `to` has them.
    fn pull_as(&mut self, staging: &mut [f32], n: usize, channels: usize, to: Samples) -> usize {
        let at = self.position();
        let got = self.pull(&mut staging[..n]);
        round_in_place(staging, got * channels, channels, at, to);
        got
    }
    fn ending(&self) -> bool;
    /// The frame the next pull starts at.
    fn position(&self) -> u64;
    /// Lets go of up to `frames` not pulled yet; returns how many.
    fn skip(&mut self, frames: u64) -> u64;
    /// What the next pull gives, left in place; returns the frames.
    fn peek(&mut self, _out: &mut [f32]) -> usize {
        0
    }
}

impl Ring for Feed {
    fn available(&self) -> usize {
        Feed::available(self)
    }
    fn pull(&mut self, out: &mut [f32]) -> usize {
        Feed::pull(self, out)
    }
    fn pull_as(&mut self, staging: &mut [f32], n: usize, _channels: usize, to: Samples) -> usize {
        let staging = &mut staging[..n];
        let base = staging.as_mut_ptr();
        // SAFETY: `n` samples of either size end inside the memory of `n` floats, aligned for them, which
        // nothing else borrows; any bytes are floats.
        unsafe {
            match to {
                Samples::Float => Feed::pull(self, staging),
                Samples::Bits24 => self.pull_i24(std::slice::from_raw_parts_mut(base.cast(), n)),
                Samples::Bits16 => self.pull_i16(std::slice::from_raw_parts_mut(base.cast(), n)),
            }
        }
    }
    fn ending(&self) -> bool {
        Feed::ending(self)
    }
    fn position(&self) -> u64 {
        Feed::position(self)
    }
    fn skip(&mut self, frames: u64) -> u64 {
        Feed::skip(self, frames)
    }
    fn peek(&mut self, out: &mut [f32]) -> usize {
        let at = Feed::position(self);
        let got = Feed::pull(self, out);
        self.rewind_to(at);
        got
    }
}

/// CLOCK_MONOTONIC ns, the clock of AudioTimestamp (`System.nanoTime`).
#[allow(clippy::unnecessary_cast)] // 32-bit fields on 32-bit ABIs.
pub(crate) fn mono_ns() -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a plain system call writing into the struct handed to it.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as i64 * 1_000_000_000 + t.tv_nsec as i64
}

/// Unwraps a 32-bit play head or timestamp position (wraps after 6 h at 192 kHz). Reset at every flush. One near the top
/// coming round to near zero wrapped; anything else that goes back is a new count (an offloaded track's
/// gapless join).
#[derive(Default, Clone, Copy)]
pub(crate) struct HeadCount {
    last: u32,
    wraps: u64,
}

impl HeadCount {
    pub(crate) fn read(&mut self, raw: u32) -> u64 {
        if raw < self.last {
            self.wraps = if self.last >= 1 << 31 && raw < 1 << 30 { self.wraps + 1 } else { 0 };
        }
        self.last = raw;
        self.wraps << 32 | raw as u64
    }
}

/// Frame counts of a track since its last flush.
#[derive(Default, Clone, Copy)]
struct Counts {
    rate: u32,
    /// Taken by the track.
    given: u64,
    /// Presented at `at_ns`; extrapolated from there while `running`. Below zero for a second track whose first
    /// frames are still on their way to the ear.
    heard: i64,
    at_ns: i64,
    running: bool,
    /// Taken by the mixer and not yet presented: the output's own latency.
    mixed: u64,
}

impl Counts {
    /// The frame presented at `now_ns`.
    fn heard_at(&self, now_ns: i64) -> i64 {
        let moved = if self.running && self.rate > 0 { ((now_ns - self.at_ns) as i128 * self.rate as i128 / 1_000_000_000) as i64 } else { 0 };
        (self.heard + moved).min(self.given as i64)
    }

    /// Frames in the track, not yet presented.
    fn in_track(&self, now_ns: i64) -> u64 {
        (self.given as i64 - self.heard_at(now_ns)) as u64
    }

    /// Resets all counts to zero at `now_ns`, stopped (after a flush or reopen).
    fn reset(&mut self, now_ns: i64) {
        *self = Counts { rate: self.rate, at_ns: now_ns, mixed: self.mixed, ..Counts::default() };
    }

    /// Extrapolates from now on (started) or no longer (paused).
    fn run(&mut self, now_ns: i64, running: bool) {
        self.heard = self.heard_at(now_ns);
        self.at_ns = now_ns;
        self.running = running;
    }

    /// Adopts the device's presented count, unless it exceeds what was given.
    fn anchor(&mut self, frames: i64, at_ns: i64, running: bool) {
        if frames <= self.given as i64 {
            (self.heard, self.at_ns, self.running) = (frames, at_ns, running);
        }
    }
}

/// The engine's commands to the writer.
#[derive(Default)]
pub(crate) struct Control {
    pub playing: bool,
    guest_start: bool,
    /// A fade: (from, or the current volume; to; ms).
    pub ramp: Option<(Option<f32>, f32, i64)>,
    pub shallow: bool,
    /// Counts the routes so far.
    route: u32,
    /// The mixer is known to run at another rate than the track.
    resampled: bool,
}

/// Track size in frames, deep or shallow.
pub(crate) fn track_frames(rate: u32, shallow: bool) -> u64 {
    (rate as i64 * if shallow { SHALLOW_TRACK_US } else { TRACK_US } / 1_000_000) as u64
}

#[derive(Clone, Copy)]
struct Fade {
    from: f32,
    to: f32,
    start_ms: i64,
    ms: i32,
}

/// What the writer does with the track next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fill {
    /// Filling to full after a start or flush.
    Filling,
    /// Filled once.
    Steady,
    /// All the music is in the track, made as small as it goes so that it plays without waiting for more.
    PlayedOut,
    /// The track failed and no other would open: nothing more is done.
    Dead,
}

/// How much the track holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Depth {
    /// All it was opened with.
    Deep {
        /// Underrun count at the last top-up ([`Writer::watch_deep`]).
        underruns: Option<u64>,
    },
    /// Deep, a starts-when-full track made small after a flush or pause until it starts: until more than
    /// `from` frames of it are heard.
    Priming { from: u64 },
    /// A fraction of a second, sized by [`Needs`].
    Shallow,
}

impl Depth {
    const DEEP: Depth = Depth::Deep { underruns: None };
}

/// The clock re-reads after a start ([`SETTLE_MS`]).
#[derive(Clone, Copy)]
struct Settle {
    started_ns: i64,
    /// Readings done.
    done: usize,
}

/// How a top-up ended.
enum TopUp {
    Full,
    /// The ring had no more to give.
    RingEmpty,
    /// The track failed: another was opened, or none would.
    Failed,
}

/// An AudioTrack and how far it got.
struct Voice {
    sink: Box<dyn Sink>,
    /// Frames the track was opened with; resizes stay within it.
    allocated: u64,
    /// The size last set ([`Voice::size_to`]).
    sized: u64,
    /// Frames it holds: its size, or less once it refused a write it had room for.
    capacity: u64,
    starts_full: bool,
    /// Frames flushed from it and not yet let go by the platform: AudioFlinger applies a flush of a
    /// track holding music only at the mixer's next period, and until then they take room a write finds
    /// ([`Writer::refused`]). Gone once music written after the flush is heard.
    stale: u64,
    /// (offset, len) of staged bytes not yet taken.
    staged: (usize, usize),
    /// The ring frame of its first frame since the flush, once there is one (below zero for a second track's,
    /// which starts with silence).
    origin: Option<i64>,
    /// What is heard of it was worked out from the track it took over from.
    carried: bool,
    counts: Counts,
}

impl Voice {
    fn new(o: Opened, rate: u32) -> Voice {
        Voice { sink: o.sink, allocated: o.frames, sized: o.frames, capacity: o.frames.max(1), starts_full: o.starts_full, stale: 0, staged: (0, 0), origin: None, carried: false, counts: Counts { rate, ..Counts::default() } }
    }

    /// Sets the track's size; returns the frames the platform gave it.
    fn size_to(&mut self, frames: u64) -> u64 {
        self.sized = self.sink.resize(frames);
        self.sized
    }

    /// Resized to `frames`, holding as much.
    fn holds(&mut self, frames: u64) -> u64 {
        let got = self.size_to(frames.min(self.allocated));
        self.capacity = got.max(1);
        got
    }

    /// The ring frame after the last staged or given.
    fn next(&self, frame_bytes: usize) -> Option<i64> {
        self.origin.map(|o| o + (self.counts.given + (self.staged.1 / frame_bytes) as u64) as i64)
    }

    fn drop_track(&mut self) {
        self.sink.pause();
        self.sink.flush();
        self.sink.release();
    }
}

/// A second track taking the music over from the first ([`Writer::hand_over`]): it runs silent beside it
/// until the distance between their play heads is known, is given the music that belongs at its own frames
/// and, that at the mixer, swaps volumes with it. AudioFlinger ramps both over the same mix, so they sum to one.
struct Second {
    voice: Voice,
    /// The ring frame its music starts at, once that is settled.
    from: Option<u64>,
    /// Other music (a skip, a seek): it need not run in step with the first.
    jump: bool,
    /// Frames of silence it starts with, and how much of it is kept ahead of the mixer.
    silence: u64,
    pad: u64,
    opened_ns: i64,
    /// Given its size: one that starts only when full is small until it runs.
    sized: bool,
    /// The first track's head less its own, over the clean readings so far.
    seen: Distance,
    /// The last reading of when it is heard (ns), and its frame then heard at [`Writer::due`].
    due_at: Option<(i64, i64)>,
    /// Its music being at the mixer, the first track's head as then read: the swap comes just after it moves.
    head: Option<u64>,
}

impl Second {
    /// Writes `frames` more of silence.
    fn write_silence(&mut self, frames: u64, frame_bytes: usize) -> Result<(), i32> {
        let n = (frames as usize * frame_bytes).min(CHUNK_BYTES);
        self.voice.sink.staging()[..n.div_ceil(4)].fill(0.0);
        self.voice.counts.given += (self.voice.sink.write(0, n)? / frame_bytes) as u64;
        self.silence = self.voice.counts.given;
        Ok(())
    }

    fn aligned(&self) -> bool {
        self.voice.origin.is_some()
    }
}

/// How far apart two play heads are. Tracks of another rate than the mixer's have their heads rounded to a
/// frame each, so that the distance goes between two next to each other: the one seen more often is meant.
#[derive(Clone, Copy, Default)]
struct Distance {
    low: i64,
    /// Readings of `low` and of one more.
    times: (u32, u32),
    /// The head the last was read at.
    at: u64,
}

impl Distance {
    /// Another reading, of a head at `at`; false when it does not fit the ones before, which are forgotten.
    fn read(&mut self, distance: i64, at: u64) -> bool {
        if self.times != (0, 0) && at == self.at {
            return true;
        }
        self.at = at;
        match distance - self.low {
            _ if self.times == (0, 0) => (self.low, self.times) = (distance, (1, 0)),
            0 => self.times.0 += 1,
            1 => self.times.1 += 1,
            -1 if self.times.1 == 0 => (self.low, self.times) = (distance, (1, self.times.0)),
            _ => {
                (self.low, self.times) = (distance, (1, 0));
                return false;
            }
        }
        true
    }

    /// The distance, once read often enough. `rounds`: the heads of this output are known to be rounded.
    fn known(&self, rounds: bool) -> Option<i64> {
        let (a, b) = self.times;
        let enough = if rounds || (a > 0 && b > 0) { ROUNDED_READS } else { 2 };
        (a + b >= enough).then_some(self.low + i64::from(b > a))
    }
}

/// What the ring held past the first track's end before that was made again: the old sound, which the new
/// blends in from where it comes after the first track's music.
struct Tail {
    at: u64,
    frames: usize,
    channels: usize,
    samples: Vec<f32>,
}

impl Tail {
    fn new(format: OutputFormat) -> Tail {
        let most = (i64::from(format.rate) * nori_player::pipeline::BLEND_US / 1_000_000) as usize;
        Tail { at: 0, frames: 0, channels: format.channels, samples: vec![0.0; most * format.channels] }
    }

    /// Frame `at + i` of the ring, which gives `new` there.
    fn blend(&self, at: u64, sample: usize, new: f32) -> f32 {
        let i = (at - self.at) as usize * self.channels + sample;
        match self.samples[..self.frames * self.channels].get(i) {
            Some(&old) => nori_player::pipeline::blended(old, new, i / self.channels, self.frames),
            None => new,
        }
    }

    fn covers(&self, at: u64) -> bool {
        (self.at..self.at + self.frames as u64).contains(&at)
    }
}

/// A second track asked for and not had yet ([`Writer::ask_second`]).
#[derive(Clone, Copy)]
struct Asked {
    since_ns: i64,
    /// For other music ([`Second::jump`]).
    jump: bool,
    /// Only one as large as the first will do: to grow back from a smaller one.
    whole: bool,
    /// [`Second::from`].
    from: Option<u64>,
}

/// The track is to be emptied for other music, with no second track to be had: what it plays fades first.
#[derive(Clone, Copy)]
struct Emptying {
    since_ns: i64,
    /// Told to be silent at a time (ns), its head being there: a mix after that is one that ends silent.
    told: Option<(i64, Option<u64>)>,
}

/// How the music from [`Writer::replaceable`]'s frame on is put in place.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Plan {
    /// The track goes on with it: nothing it holds is replaced.
    InPlace,
    /// The track is emptied and starts with it: paused, dead or bit-perfect.
    Restart,
    /// After all the track holds, with no second track to be had: heard late, without a gap ([`Tail`]).
    After,
    /// By a second track.
    Second,
}

/// The track's state machine; [`Writer::step`] runs on the engine's thread, when it wrote music and when
/// the last step asked to be back.
pub(crate) struct Writer<R: Ring> {
    ring: R,
    voice: Voice,
    second: Option<Second>,
    /// The track handed over from, silent, and when the mixer is done with it: by a time (ns), or once the head
    /// of the one heard is past where it was.
    old: Option<(Box<dyn Sink>, i64, u64)>,
    /// Opens another track.
    opener: Box<dyn Opener>,
    format: OutputFormat,
    /// Frames requested at open.
    asked: u64,
    /// Why the track could not be reopened, for [`AudioOutput::failed`].
    failure: Option<String>,
    bytes: Arc<AtomicU64>,
    channels: usize,
    rate: u32,
    float: bool,
    /// What its tracks take, all the same.
    samples: Samples,
    playing: bool,
    fill: Fill,
    depth: Depth,
    volume: f32,
    fade: Option<Fade>,
    /// Clock re-reads still due since the last start.
    settle: Option<Settle>,
    /// A guest's start: the track is kept from filling whole until its clock settled.
    guest: bool,
    /// What a shallow track needs on this output; kept while deep.
    needs: Needs,
    /// Tracks opened in place of a dead one since a write was last taken, and until when (ns) the last one
    /// is left alone.
    reopens: u32,
    rest_ns: i64,
    plan: Plan,
    /// The music is to be made again from [`Writer::replaceable`]; the ring is left alone till then.
    again: bool,
    /// The ring frame heard as the track died.
    died_at: Option<u64>,
    /// A second track asked for, and when to ask again.
    opening: Option<Asked>,
    emptying: Option<Emptying>,
    /// The track was emptied while heard, and its new music, not in it yet, is to fade in ([`Tail`]).
    fades_in: bool,
    /// Second tracks in a row that failed or were refused on this route: past [`MOST_SECONDS`] none is tried till it changes.
    failed_seconds: u32,
    route: u32,
    /// The play heads are rounded here ([`Distance`]).
    rounds: bool,
    /// The size a track has with none beside it, and when to try for one again from a smaller one, ns.
    whole: u64,
    grow_at: Option<i64>,
    growing: bool,
    /// The change at hand goes after what the first track holds: no second was to be had for it.
    without: bool,
    tail: Tail,
    /// Since when (ns) the track heard holds music jumped away from.
    left_ns: Option<i64>,
    /// That music is silent: what follows it takes too long to come.
    muted: bool,
    /// The track heard is of the format before, only to be crossed over from.
    foreign: bool,
    /// It is another output ([`Elsewhere`]), and the ring frame heard there at a time (ns) if it plays the same.
    beside: bool,
    due: Option<(u64, i64)>,
}

/// Another output, playing beside the track to come: it stands in for the track crossed over from.
struct Elsewhere {
    /// Set once it is to be silent.
    quiet: Arc<AtomicBool>,
}

impl Sink for Elsewhere {
    fn staging(&mut self) -> &mut [f32] {
        &mut []
    }
    fn write(&mut self, _: usize, len: usize) -> Result<usize, i32> {
        Ok(len)
    }
    fn play(&mut self) {}
    fn pause(&mut self) {}
    fn flush(&mut self) {}
    fn set_volume(&mut self, volume: f32) {
        if volume == 0.0 {
            self.quiet.store(true, Ordering::Relaxed);
        }
    }
    fn heard(&mut self, _: bool) -> Option<(u64, i64, bool)> {
        None
    }
    fn resize(&mut self, frames: u64) -> u64 {
        frames
    }
    fn route(&mut self) -> Route {
        Route::default()
    }
    fn release(&mut self) {
        self.quiet.store(true, Ordering::Relaxed);
    }
}

/// Tracks that open and take nothing before the output counts as failed: one is opened each
/// [`FILL_TICK_MS`], so a sound server has over a second to come back.
const MOST_REOPENS: u32 = 100;
/// Second tracks that fail in a row before the route is taken not to do it: changes then wait for what the
/// first holds to play out, and a jump empties it.
const MOST_SECONDS: u32 = 2;
/// How long a second track refused is asked for whole, ns, and how often, ms: the memory of the one let go
/// before comes back late. Then a smaller one will do.
const REFUSED_NS: i64 = 200_000_000;
const REFUSED_TICK_MS: u64 = 15;
/// After taking over with a smaller track than the first was, how long until a whole one is tried for.
const GROW_NS: i64 = 1_000_000_000;
/// Readings of two rounded play heads that settle their distance.
const ROUNDED_READS: u32 = 9;
/// How far past the first track's play head music made again starts: about what a second track needs to
/// start, be measured and be filled. Later than that, it skips the frames it missed.
const LEAD_US: i64 = 120_000;
/// Silence a second track starts with, played while its distance from the first is measured.
const SILENCE_US: i64 = 80_000;
/// Before other music, with nothing to measure: a small first track has little left to play meanwhile.
const JUMP_SILENCE_US: i64 = 40_000;
/// A replacement in a track with this little left goes after it instead.
const HELD_US: i64 = 500_000;
/// Music a second track holds before it takes over.
const TAKEN_US: i64 = 100_000;
/// A second track that has not started, or a first standing still, for this long: let go. The music plays on
/// meanwhile; after a jump there is none to play on, so it is sooner.
const STUCK_NS: i64 = 1_500_000_000;
const JUMP_STUCK_NS: i64 = 500_000_000;
/// With this little left in the first track, a second given its music and not there yet is let go for it.
const DRY_US: i64 = 200_000;
/// How long the music jumped away from plays on while the new is on its way.
const LEAVE_NS: i64 = 300_000_000;
/// How long the mixer may still ramp the first track down once silent.
const RAMP_NS: i64 = 150_000_000;
/// How long the music of a track to be emptied fades, ns: the mixer ramps over a whole mix, or a few short ones.
const EMPTY_FADE_NS: i64 = 20_000_000;
/// A track told to be silent whose head stands still for this long plays nothing, ns.
const EMPTY_MOST_NS: i64 = 80_000_000;
/// Two readings of when a track is heard agree within this, ns.
const IN_STEP_NS: i64 = 10_000_000;
/// How long after its music is at the mixer a track beside another output is heard, ns, at most: the rest of
/// the way (Bluetooth) is the other's too. And how much sooner that one is told, to be silent by then.
const NEAR_EAR_NS: i64 = 50_000_000;
const QUIET_NS: i64 = 20_000_000;
/// Between looks at a second track starting, ms.
const LOOK_MS: u64 = 4;
/// How long before a jump's music is at the mixer its track is looked at each ms: over one mix.
const NEAR_MS: u64 = 45;
/// Reads of two play heads tried at once for one between two mixes.
const READS: u32 = 8;
/// What a guest's track holds past the last clock reading after its start, µs.
const GUEST_US: i64 = 2_000_000;

impl<R: Ring> Writer<R> {
    pub(crate) fn new(ring: R, opened: Opened, opener: Box<dyn Opener>, asked: u64, format: OutputFormat, float: bool, bytes: Arc<AtomicU64>) -> Writer<R> {
        log_if_smaller(opened.frames, asked, format.rate);
        let (whole, samples) = (opened.frames, opened.samples);
        Writer {
            ring,
            voice: Voice::new(opened, format.rate),
            second: None,
            old: None,
            opener,
            format,
            asked,
            failure: None,
            bytes,
            channels: format.channels,
            rate: format.rate,
            float,
            samples,
            playing: false,
            fill: Fill::Filling,
            depth: Depth::DEEP,
            volume: 1.0,
            fade: None,
            settle: None,
            guest: false,
            needs: Needs::default(),
            reopens: 0,
            rest_ns: 0,
            plan: Plan::InPlace,
            again: false,
            died_at: None,
            opening: None,
            emptying: None,
            fades_in: false,
            failed_seconds: 0,
            route: 0,
            rounds: false,
            whole,
            grow_at: None,
            growing: false,
            without: false,
            tail: Tail::new(format),
            left_ns: None,
            muted: false,
            foreign: false,
            beside: false,
            due: None,
        }
    }

    /// Comes in beside another output, which is told by `quiet` to be silent; `due`: with the same music.
    #[allow(clippy::too_many_arguments)]
    fn beside(ring: R, quiet: Arc<AtomicBool>, due: Option<i64>, opener: Box<dyn Opener>, asked: u64, format: OutputFormat, float: bool, bytes: Arc<AtomicU64>) -> Writer<R> {
        let mut opener = opener;
        let samples = samples_for(format, float, opener.wide());
        let due = due.map(|ns| (ring.position(), ns));
        let other = Opened { sink: Box::new(Elsewhere { quiet }), frames: asked, starts_full: false, samples, deep: true };
        let mut w = Writer::new(ring, other, opener, asked, format, float, bytes);
        // As far as this knows it plays for ever.
        w.voice.counts.given = 1 << 40;
        (w.foreign, w.beside, w.due) = (true, true, due);
        w
    }

    /// Frames of the ring to write now: the last of them stay in it for a [`Tail`], till more come or it ends.
    /// A track that holds little is not handed over from.
    fn on_hand(&self) -> usize {
        let small = self.voice.capacity < 2 * self.frames(HELD_US);
        let kept = if small || self.exact() || self.ring.ending() { 0 } else { self.tail.samples.len() / self.channels };
        self.ring.available().saturating_sub(kept)
    }

    fn frame_bytes(&self) -> usize {
        self.channels * self.samples.width()
    }

    fn ms(&self, frames: u64) -> u64 {
        frames * 1000 / self.rate.max(1) as u64
    }

    fn frames(&self, us: i64) -> u64 {
        (self.rate as i64 * us / 1_000_000) as u64
    }

    /// The ring frame heard.
    pub(crate) fn heard(&self, now_ns: i64) -> u64 {
        if let Some(at) = self.died_at {
            return at;
        }
        match self.voice.origin {
            _ if self.jumping() => self.second.as_ref().and_then(|s| s.from).unwrap_or(self.ring.position()),
            Some(o) if self.voice.counts.given > 0 => (o + self.voice.counts.heard_at(now_ns)).max(0) as u64,
            _ => self.ring.position().saturating_sub((self.voice.staged.1 / self.frame_bytes()) as u64),
        }
    }

    /// Frames the ring gave that are not heard yet.
    pub(crate) fn held(&self, now_ns: i64) -> u64 {
        self.ring.position().saturating_sub(self.heard(now_ns))
    }

    pub(crate) fn mixed_us(&self) -> u64 {
        self.voice.counts.mixed * 1_000_000 / self.rate.max(1) as u64
    }

    /// Frames the track takes from the ring now.
    pub(crate) fn room(&self, now_ns: i64) -> u64 {
        if !self.playing || self.fill == Fill::Dead || self.again || now_ns < self.rest_ns {
            return 0;
        }
        let v = match &self.second {
            _ if self.opening.is_some_and(|o| o.jump) || self.emptying.is_some() => return 0,
            Some(s) if !s.aligned() => return 0,
            None if self.opening.is_some() => return 0,
            Some(s) => return s.voice.capacity.saturating_sub(s.voice.counts.in_track(now_ns)),
            None => &self.voice,
        };
        // A starts-when-full track filling plays only once full, and the clock counts what the output
        // past it took as still in it: written until it refuses.
        let room = if v.starts_full && self.fill == Fill::Filling { v.capacity } else { v.capacity.saturating_sub(v.counts.in_track(now_ns)) };
        if self.guest && self.settle.is_some() && !v.starts_full && matches!(self.depth, Depth::Deep { .. }) {
            // The first readings tell a guest how late it is: what is put right soon after goes in after little.
            let through = self.frames(SETTLE_MS[SETTLE_MS.len() - 1] * 1000 + GUEST_US);
            return room.min(through.saturating_sub(v.counts.given));
        }
        room
    }

    fn us(&self, frames: u64) -> i64 {
        (frames * 1_000_000 / self.rate.max(1) as u64) as i64
    }

    pub(crate) fn wants_again(&self, now_ns: i64) -> bool {
        self.again && now_ns >= self.rest_ns
    }

    /// Other music is on its way to the ear, in a second track or this one once it is emptied.
    fn jumping(&self) -> bool {
        self.emptying.is_some() || self.opening.is_some_and(|o| o.jump) || self.second.as_ref().is_some_and(|s| s.jump)
    }

    /// Whether a jump now crosses over from the music heard to the new, with no fade out and in.
    pub(crate) fn crosses(&self, now_ns: i64) -> bool {
        if self.emptying.is_some() {
            // Its own fade is under way.
            return true;
        }
        self.playing && !self.exact() && self.plays_on(now_ns) && self.volume > 0.0 && self.fill != Fill::Dead && self.died_at.is_none() && self.failed_seconds < MOST_SECONDS
    }

    /// The track holds music the mixer is still to take.
    fn plays_on(&self, now_ns: i64) -> bool {
        self.voice.counts.given > 0 && self.voice.counts.in_track(now_ns) > self.voice.counts.mixed
    }

    pub(crate) fn replacing(&self) -> bool {
        self.emptying.is_some() || self.second.is_some() || self.opening.is_some() || self.again
    }

    /// Resizes in place to shallow ([`shallow_marks`]) or deep. What is buffered plays on; a deep track
    /// going shallow has the music made again into a small one, which is heard soon.
    fn resize(&mut self, now_ns: i64, shallow: bool) {
        if self.jumping() {
            self.depth = if shallow { Depth::Shallow } else { Depth::DEEP };
            self.size_second();
            return;
        }
        if shallow {
            self.depth = Depth::Shallow;
            self.look_at_route();
            let (_, holds) = shallow_marks(self.rate, self.needs.lag, self.needs.pull);
            if !self.exact() && self.voice.counts.in_track(now_ns) > holds + self.frames(HELD_US) {
                self.let_second_go();
                (self.opening, self.again) = (None, true);
            } else {
                self.make_shallow(None);
            }
            return;
        }
        self.depth = Depth::DEEP;
        let got = self.voice.holds(self.voice.allocated);
        log(&format!("deep again in place: {} ms of the {} ms opened", self.ms(got), self.ms(self.voice.allocated)));
    }

    /// Bit-perfect: one track at a time.
    fn exact(&self) -> bool {
        self.format.bits > 0
    }

    /// Merges the route's report and the latency seen into `needs` (reset on a new output, otherwise only
    /// grown) and restarts underrun counting.
    fn look_at_route(&mut self) {
        let (route, underruns) = (self.voice.sink.route(), self.voice.sink.underruns());
        self.needs_of(route, underruns);
    }

    fn needs_of(&mut self, route: Route, underruns: Option<u64>) {
        let said_lag = route.latency_frames.unwrap_or(0).min(self.frames(SHALLOW_MOST_US));
        let said_pull = route.min_frames.unwrap_or(0).min(self.frames(SHALLOW_MOST_US));
        if route.name != self.needs.name {
            self.needs = Needs { name: route.name, ..Needs::default() };
        }
        // The latency seen while deep counts too: an output may report none.
        let seen_lag = self.voice.counts.mixed.min(self.frames(SHALLOW_MOST_US));
        self.needs.lag = self.needs.lag.max(said_lag).max(seen_lag);
        self.needs.pull = self.needs.pull.max(said_pull);
        self.needs.underruns = underruns;
    }

    /// Resizes to the shallow marks for `needs`; `why` (for the log) is what made it grow.
    fn make_shallow(&mut self, why: Option<String>) {
        let (_, capacity) = shallow_marks(self.rate, self.needs.lag, self.needs.pull);
        let got = self.voice.holds(capacity);
        let to = self.needs.name.map_or(String::new(), |n| format!(" for {n}"));
        let line = match why {
            Some(why) => format!("shallow {} ms{to}, grown: {why}", self.ms(got)),
            None => {
                let mut parts = Vec::new();
                if self.needs.lag > 0 {
                    parts.push(format!("its latency is {} ms", self.ms(self.needs.lag)));
                }
                if self.needs.pull > 0 {
                    parts.push(format!("its pulls are {} ms", self.ms(self.needs.pull)));
                }
                let because = if parts.is_empty() { String::new() } else { format!(": {}", parts.join(", ")) };
                format!("shallow {} ms{to}{because}", self.ms(got))
            }
        };
        log(&format!("{line} (topped up at {} ms, of the {} ms opened)", self.ms(self.low()), self.ms(self.voice.allocated)));
        nori_perf::invariants::shallow_said(&line);
    }

    /// What a shallow track is topped up at.
    fn low(&self) -> u64 {
        let (low, _) = shallow_marks(self.rate, self.needs.lag, self.needs.pull);
        low.min(self.voice.sized * 4 / 5)
    }

    /// Shallow: grows the track for new underruns or for observed latency (consumed - presented) above
    /// plan. Never shrinks on the same output.
    fn watch_output(&mut self, now_ns: i64) {
        if let Some(n) = self.voice.sink.underruns() {
            match self.needs.underruns.replace(n) {
                Some(was) if n > was => {
                    self.needs.grown += 1;
                    let more = (self.needs.pull / 2).max(self.frames(SHALLOW_TRACK_US / 2));
                    self.needs.pull = (self.needs.pull + more).min(self.frames(SHALLOW_MOST_US));
                    let why = format!("it ran dry {} more time{}, its pulls are counted as {} ms", n - was, if n - was == 1 { "" } else { "s" }, self.ms(self.needs.pull));
                    self.make_shallow(Some(why));
                    return;
                }
                _ => {}
            }
        }
        if let Some(consumed) = self.voice.sink.consumed() {
            let heard = self.voice.counts.heard_at(now_ns);
            let lag = ((consumed as i64 - heard).max(0) as u64).min(self.frames(SHALLOW_MOST_US));
            if lag > self.needs.lag + self.frames(LAG_STEP_US) {
                self.needs.lag = lag;
                let why = format!("its latency is seen to be {} ms", self.ms(lag));
                self.make_shallow(Some(why));
            }
        }
    }

    /// Deep: logs underruns since the last top-up (not counting fills after a start or flush).
    fn watch_deep(&mut self, now_ns: i64) {
        let Depth::Deep { underruns } = &mut self.depth else { return };
        let now = self.voice.sink.underruns();
        let was = std::mem::replace(underruns, now);
        if self.fill == Fill::Filling {
            return;
        }
        if let (Some(n), Some(was)) = (now, was) {
            if n > was {
                let fill = self.voice.counts.in_track(now_ns);
                log(&format!("the AudioTrack ran dry {} more time{} (it holds {} ms now, {} ms in the ring): the engine is late", n - was, if n - was == 1 { "" } else { "s" }, self.ms(fill), self.ms(self.ring.available() as u64)));
            }
        }
    }

    /// Applies the engine's commands, moves a fade and a handover on, and tops the track up from the ring.
    /// Returns ms until the next step; None when nothing is due before the engine writes or asks more.
    pub(crate) fn step(&mut self, now_ns: i64, c: &mut Control) -> Option<u64> {
        if self.fill == Fill::Dead {
            return None;
        }
        let now_ms = now_ns / 1_000_000;
        let mut wake: Option<u64> = None;
        let mut at = |ms: u64| wake = Some(wake.map_or(ms, |w| w.min(ms)));
        let ms_to = |ns: i64| ((ns - now_ns).max(0) as u64).div_ceil(1_000_000);
        if self.route != c.route {
            // Another output: what the last could not do says nothing.
            (self.route, self.failed_seconds, self.rounds) = (c.route, 0, false);
        }
        self.rounds |= c.resampled;
        if (self.depth == Depth::Shallow) != c.shallow {
            self.resize(now_ns, c.shallow);
            // All the music is in it: as small as it goes still, or a resume waits to hold more than is left.
            if self.fill == Fill::PlayedOut {
                self.voice.size_to(1);
            }
        }
        if let Some((mut sink, ..)) = self.old.take_if(|o| now_ns >= o.1) {
            sink.pause();
            sink.flush();
            sink.release();
        }
        if let Some((from, to, ms)) = c.ramp.take() {
            self.fade = Some(Fade { from: from.unwrap_or(self.volume), to, start_ms: now_ms, ms: ms.clamp(0, i32::MAX as i64) as i32 });
        }
        if let Some(f) = self.fade {
            let (v, done) = fade_step(f.from, f.to, f.start_ms, now_ms, f.ms);
            if v != self.volume || done {
                self.set_volume(v);
            }
            if done {
                self.fade = None;
            } else {
                at(FADE_TICK_MS as u64);
            }
        }
        if self.playing && !c.playing {
            self.pause(now_ns);
        }
        if !self.playing && c.playing {
            self.playing = true;
            self.guest = std::mem::take(&mut c.guest_start);
            log("plays");
            self.start(now_ns);
            if self.beside && !self.replacing() {
                self.jump(now_ns);
            }
        }
        if !self.playing {
            if let Some(until) = self.old.as_ref().map(|o| o.1) {
                at(ms_to(until));
            }
            return wake;
        }
        if now_ns < self.rest_ns {
            at(ms_to(self.rest_ns));
            return wake;
        }
        if self.again {
            at(0);
            return wake;
        }
        if let Some(ms) = self.fade_away(now_ns) {
            at(ms);
            return wake;
        }
        if let Some(mut settle) = self.settle {
            if now_ns >= settle.started_ns + SETTLE_MS[settle.done] * 1_000_000 {
                settle.done += 1;
                self.read_clock(now_ns);
            }
            self.settle = SETTLE_MS.get(settle.done).map(|ms| {
                at(ms_to(settle.started_ns + ms * 1_000_000));
                settle
            });
            self.guest &= self.settle.is_some();
        }
        if self.grow_at.is_some_and(|t| now_ns >= t) && self.second.is_none() && self.opening.is_none() {
            self.grow_at = None;
            if self.depth != Depth::Shallow && self.fill == Fill::Steady {
                (self.again, self.growing) = (true, true);
            }
        }
        if self.opening.is_some() {
            if let Some(ms) = self.try_second(now_ns) {
                at(ms);
            }
        }
        if self.second.is_some() {
            if let Some(ms) = self.hand_over(now_ns) {
                at(ms);
            }
        }
        if let Some(ms) = self.leave(now_ns) {
            at(ms);
        }
        if self.second.is_none() && self.opening.is_none() && !self.again {
            if let Some(ms) = self.feed(now_ns) {
                at(ms);
            }
        }
        if self.again {
            at(ms_to(self.rest_ns));
        }
        if let Some(t) = self.grow_at {
            at(ms_to(t));
        }
        if let Some(until) = self.old.as_ref().map(|o| o.1) {
            at(ms_to(until));
        }
        wake
    }

    fn pause(&mut self, now_ns: i64) {
        self.playing = false;
        log("pauses");
        // The engine pauses when its clock ends the fade, which may be a step ahead of this one: the track
        // pauses at the fade's target, not a step short.
        if let Some(f) = self.fade.take() {
            self.set_volume(f.to);
        }
        self.voice.sink.pause();
        self.voice.counts.run(now_ns, false);
        if let Some((frames, ns, _)) = self.voice.sink.heard(false) {
            self.voice.counts.anchor(frames as i64, ns, false);
        }
        self.grow_at = None;
        if self.emptying.is_some() || self.opening.is_some_and(|o| o.jump) {
            self.empty(now_ns);
        } else if self.jumping() {
            // The new music alone goes on.
            let Some(mut s) = self.second.take() else { return };
            s.voice.sink.pause();
            s.voice.sink.set_volume(self.volume);
            s.voice.counts.run(now_ns, false);
            std::mem::replace(&mut self.voice, s.voice).drop_track();
            (self.left_ns, self.muted, self.foreign, self.fill) = (None, false, false, Fill::Filling);
            (self.beside, self.due) = (false, None);
        } else if self.second.is_some() || self.opening.is_some() {
            // Not taken over yet: the first track goes on, with the music made again, on resume.
            self.let_second_go();
            self.again = true;
        }
    }

    /// Plays, fills to full (a played out track has nothing more to take), and schedules the settle
    /// readings.
    fn start(&mut self, now_ns: i64) {
        let left = self.voice.counts.in_track(now_ns).saturating_sub(self.voice.counts.mixed);
        if self.voice.starts_full && left > 0 && self.fill != Fill::PlayedOut && self.depth != Depth::Shallow {
            // It would wait to be full again, with more music than there may be ahead of the engine (#219).
            let from = self.voice.sink.heard(false).map_or(0, |h| h.0);
            self.voice.holds(self.frames(PRIMING_US).min(left / 2));
            self.depth = Depth::Priming { from };
        }
        self.voice.sink.play();
        self.voice.counts.run(now_ns, true);
        if self.fill == Fill::Steady {
            self.fill = Fill::Filling;
        }
        self.settle = Some(Settle { started_ns: now_ns, done: 0 });
    }

    /// Music that starts anew: what the ring gives next. It crosses over from the music heard in a second
    /// track; else the track is emptied for it.
    fn restart(&mut self, now_ns: i64) {
        if self.emptying.is_none() && self.crosses(now_ns) {
            self.jump(now_ns);
        } else {
            self.make_way(now_ns);
        }
    }

    /// Empties the track, once what is heard of it has faded ([`Writer::fade_away`]).
    fn make_way(&mut self, now_ns: i64) {
        (self.again, self.died_at) = (false, None);
        if self.emptying.is_some() {
            return;
        }
        let heard = self.playing && self.fill != Fill::Dead && !self.muted && self.plays_on(now_ns);
        if !heard || self.exact() || self.beside {
            return self.empty(now_ns);
        }
        self.let_second_go();
        self.opening = None;
        self.emptying = Some(Emptying { since_ns: now_ns, told: None });
    }

    /// Fades the track to be emptied and empties it once the mixer took its last of it; ms until it is looked at
    /// next, None when there is none, or no more.
    fn fade_away(&mut self, now_ns: i64) -> Option<u64> {
        let e = self.emptying?;
        let Some((told_ns, head)) = e.told else {
            // The level as of the next look.
            let left = 1.0 - (now_ns - e.since_ns + LOOK_MS as i64 * 1_000_000) as f32 / EMPTY_FADE_NS as f32;
            if left > 0.0 && self.volume > 0.0 {
                self.voice.sink.set_volume(self.volume * left);
                return Some(LOOK_MS);
            }
            self.voice.sink.set_volume(0.0);
            // Read after that: a mix from here on takes it. The head may be seen to move a little late.
            let head = (0..READS).filter_map(|_| self.voice.sink.consumed()).max();
            self.emptying = Some(Emptying { told: Some((now_ns, head)), ..e });
            return Some(LOOK_MS);
        };
        let mixed = head.zip(self.voice.sink.consumed()).is_some_and(|(was, now)| now > was);
        if !mixed && now_ns - told_ns < EMPTY_MOST_NS {
            return Some(LOOK_MS);
        }
        self.empty(now_ns);
        None
    }

    /// The ring's music into a second track beside the one heard.
    fn jump(&mut self, now_ns: i64) {
        if self.second.as_ref().is_some_and(|s| s.voice.counts.given > s.silence) {
            self.let_second_go();
        }
        (self.again, self.died_at) = (false, None);
        self.left_ns.get_or_insert(now_ns);
        if self.second.is_some() {
            self.aim_jump();
        } else {
            self.ask_second(now_ns, true);
        }
    }

    /// Has a second track opened, now or as soon as there is memory for it; false where there is to be none.
    fn ask_second(&mut self, now_ns: i64, jump: bool) -> bool {
        if self.exact() || self.failed_seconds >= MOST_SECONDS {
            return false;
        }
        if self.second.is_none() {
            let since_ns = self.opening.map_or(now_ns, |o| o.since_ns);
            self.opening = Some(Asked { since_ns, jump, whole: std::mem::take(&mut self.growing), from: None });
            self.grow_at = None;
            self.try_second(now_ns);
        }
        self.second.is_some() || self.opening.is_some()
    }

    /// Opens the second track asked for; ms until it is tried again.
    fn try_second(&mut self, now_ns: i64) -> Option<u64> {
        let asked = self.opening?;
        if !asked.jump && self.dry(now_ns) {
            (self.opening, self.again, self.without) = (None, true, true);
            return Some(0);
        }
        // A third beside the last two would take the sound server's memory.
        self.spare_old();
        let refused = now_ns - asked.since_ns >= REFUSED_NS;
        let silence = if asked.jump && self.due.is_none() { JUMP_SILENCE_US } else { SILENCE_US };
        let opened = match self.open_second(now_ns, self.whole, silence) {
            Err(_) if refused && !asked.whole => self.open_second(now_ns, self.whole / 2, silence),
            o => o,
        };
        match opened {
            Ok(s) => {
                (self.second, self.opening) = (Some(Second { from: asked.from, ..s }), None);
                if asked.jump {
                    self.aim_jump();
                }
                return None;
            }
            Err(_) if !refused => return Some(REFUSED_TICK_MS),
            Err(e) if self.beside && !self.muted => {
                // Not beside the other output: once that is gone.
                log(&format!("no track beside the output's decoder, which stops first: {e}"));
                self.muted = true;
                self.due = None;
                self.voice.sink.set_volume(0.0);
                self.opening = Some(Asked { since_ns: now_ns, ..asked });
                return Some(REFUSED_TICK_MS);
            }
            Err(e) => {
                log(&format!("no second track: {e}"));
                // One to grow back into may be too much where another will do.
                self.failed_seconds += u32::from(!asked.whole && !self.beside);
            }
        }
        self.opening = None;
        if asked.jump {
            self.make_way(now_ns);
        } else {
            (self.again, self.without) = (true, true);
        }
        Some(0)
    }

    /// Little is left in the first track.
    fn dry(&self, now_ns: i64) -> bool {
        self.voice.counts.in_track(now_ns) < self.voice.counts.mixed + self.frames(DRY_US)
    }

    /// Silences the music jumped away from once what follows has taken [`LEAVE_NS`]; ms until then.
    fn leave(&mut self, now_ns: i64) -> Option<u64> {
        if !self.jumping() || self.emptying.is_some() || self.muted || self.due.is_some() {
            return None;
        }
        let left = (self.left_ns? + LEAVE_NS - now_ns).max(0) as u64;
        if left == 0 {
            self.muted = true;
            self.voice.sink.set_volume(0.0);
            return None;
        }
        Some(left.div_ceil(1_000_000))
    }

    /// The second track, silent so far, takes the ring's music from here, whatever it is.
    fn aim_jump(&mut self) {
        let from = self.ring.position();
        if let Some(s) = self.second.as_mut() {
            (s.from, s.jump, s.head) = (Some(from), true, None);
            // Music due at a time is placed once the track's own time is known.
            s.voice.origin = self.due.is_none().then(|| from as i64 - s.voice.counts.given as i64);
        }
    }

    /// The second track at the size it plays on with.
    fn size_second(&mut self) {
        if self.beside || self.foreign {
            // The first said nothing of what this one needs.
            if let Some((route, underruns)) = self.second.as_mut().map(|s| (s.voice.sink.route(), s.voice.sink.underruns())) {
                self.needs_of(route, underruns);
            }
        }
        let holds = match self.depth {
            Depth::Shallow => Some(shallow_marks(self.rate, self.needs.lag, self.needs.pull).1),
            _ => None,
        };
        if let Some(s) = self.second.as_mut() {
            s.voice.holds(holds.unwrap_or(s.voice.allocated));
        }
    }

    /// This writer with the ring of another format, crossing over to its music from the track heard, which plays
    /// on till the new is at the mixer. For a jump alone ([`Writer::jumping`]).
    pub(crate) fn go_over(&mut self, ring: R, asked: u64, format: OutputFormat, float: bool, now_ns: i64) {
        self.let_second_go();
        self.opening = None;
        if let Some((mut sink, ..)) = self.old.take() {
            sink.release();
        }
        (self.ring, self.foreign, self.needs, self.tail, self.due) = (ring, true, Needs::default(), Tail::new(format), None);
        self.takes(format, asked, float);
        self.whole = asked;
        if self.emptying.is_none() && !self.ask_second(now_ns, true) {
            self.make_way(now_ns);
        }
    }

    fn takes(&mut self, format: OutputFormat, asked: u64, float: bool) {
        (self.format, self.asked, self.float) = (format, asked, float);
        (self.channels, self.rate, self.samples) = (format.channels, format.rate, samples_for(format, float, self.opener.wide()));
    }

    /// Lets go of the track handed over from, if the mixer is done with it.
    fn spare_old(&mut self) {
        let head = self.voice.sink.consumed();
        if let Some((mut sink, ..)) = self.old.take_if(|o| head.is_some_and(|h| h > o.2)) {
            sink.release();
        }
    }

    /// Empties the track. A starts-when-full one is primed to [`PRIMING_US`].
    fn empty(&mut self, now_ns: i64) {
        self.let_second_go();
        let faded = self.emptying.take().is_some();
        self.fades_in = self.playing && (faded || self.fades_in && self.voice.counts.given == 0);
        (self.opening, self.left_ns, self.without, self.growing, self.tail.frames) = (None, None, false, false, 0);
        (self.again, self.died_at) = (false, None);
        if self.fill == Fill::Dead {
            return;
        }
        self.due = None;
        if self.fades_in {
            self.tail.samples.fill(0.0);
            (self.tail.at, self.tail.frames) = (self.ring.position(), self.tail.samples.len() / self.channels);
        }
        if std::mem::take(&mut self.foreign) {
            self.beside = false;
            self.voice.drop_track();
            self.muted = false;
            return self.open_first(now_ns);
        }
        let v = &mut self.voice;
        v.staged = (0, 0);
        if v.counts.given > 0 {
            log("emptied for the music that follows");
            v.sink.pause();
            if let Some((frames, ns, _)) = v.sink.heard(false) {
                v.counts.anchor(frames as i64, ns, false);
            }
            v.stale += v.counts.in_track(now_ns);
            v.sink.flush();
            if self.fill == Fill::PlayedOut {
                v.size_to(v.capacity);
            }
            if v.starts_full && self.depth != Depth::Shallow {
                v.holds((self.rate as i64 * PRIMING_US / 1_000_000) as u64);
                self.depth = Depth::Priming { from: 0 };
            }
            v.counts.reset(now_ns);
            if std::mem::take(&mut self.muted) || faded {
                v.sink.set_volume(self.volume);
            }
            self.fill = Fill::Filling;
            if self.depth == Depth::Shallow {
                self.make_shallow(None);
            }
            if self.playing {
                self.start(now_ns);
            }
        }
        self.voice.origin = None;
    }

    /// The first ring frame that can be replaced, and how ([`Plan`]); a second track opens for it.
    pub(crate) fn replaceable(&mut self, now_ns: i64) -> u64 {
        self.plan = Plan::InPlace;
        let next = self.ring.position();
        if self.fill == Fill::Dead {
            return next;
        }
        if self.died_at.is_some() || self.jumping() || !self.playing && self.voice.counts.given > 0 {
            // Of a jump on its way, all is made again.
            self.plan = Plan::Restart;
            return self.heard(now_ns);
        }
        if self.second.as_ref().is_some_and(Second::aligned) {
            // Given music already, which stands in the way.
            self.let_second_go();
            self.again = true;
        }
        if self.opening.is_some() || self.second.is_some() {
            // Still silent: what the ring holds for it is made again.
            return next;
        }
        let left = self.voice.counts.in_track(now_ns).saturating_sub(self.voice.counts.mixed);
        let Some(origin) = self.voice.origin.filter(|_| left > self.frames(HELD_US) || self.again) else { return next };
        if self.exact() {
            self.plan = Plan::Restart;
            return self.heard(now_ns);
        }
        let after = self.voice.next(self.frame_bytes()).map_or(next, |n| n.max(0) as u64);
        // One that fails too is not to leave the first dry.
        let time = self.failed_seconds == 0 || self.us(left) > STUCK_NS / 1000 + HELD_US;
        let without = std::mem::take(&mut self.without) || !time;
        if let Some(head) = self.voice.sink.consumed().filter(|_| !without) {
            if self.ask_second(now_ns, false) {
                if after == next {
                    self.tail.at = after;
                    self.tail.frames = self.ring.peek(&mut self.tail.samples);
                }
                self.plan = Plan::Second;
                return (origin + head as i64).max(0) as u64 + self.frames(LEAD_US);
            }
        }
        // After what the track holds: behind that, the ring's music is skipped up to there ([`Writer::top_up`]).
        self.plan = Plan::After;
        log(&format!("a change is heard {} ms late: no second track took over", self.ms(left)));
        after.min(next)
    }

    /// The ring gives the music made again from `from` next.
    pub(crate) fn replace(&mut self, now_ns: i64, from: u64) {
        match self.plan {
            Plan::InPlace => self.unreplaced(now_ns),
            Plan::Restart => self.restart(now_ns),
            Plan::After => {
                (self.again, self.growing) = (false, false);
                if self.depth == Depth::Shallow && self.voice.sized == self.voice.allocated {
                    // With no small track to go to it plays down to its size.
                    self.make_shallow(None);
                }
            }
            Plan::Second => {
                self.again = false;
                if let Some(o) = self.opening.as_mut() {
                    o.from = Some(from);
                }
                if let Some(s) = self.second.as_mut() {
                    s.from = Some(from);
                }
            }
        }
    }

    /// Nothing the ring gave is made again after [`Writer::replaceable`]: what it still holds goes on.
    pub(crate) fn unreplaced(&mut self, now_ns: i64) {
        if self.plan == Plan::After {
            return self.replace(now_ns, 0);
        }
        if self.again {
            // A second track let go had taken over the ring already: another goes on where it left.
            let late = self.heard(now_ns).saturating_sub(self.ring.position());
            if self.plan == Plan::Restart {
                self.ring.skip(late);
            }
            if self.plan != Plan::InPlace {
                return self.replace(now_ns, self.ring.position());
            }
        }
        if self.second.as_ref().is_some_and(|s| s.from.is_none()) || self.opening.is_some_and(|o| !o.jump && o.from.is_none()) {
            self.let_second_go();
            self.opening = None;
        }
    }

    /// Nothing is there to make the music it wants again of: it goes on with the ring's.
    pub(crate) fn go_on(&mut self, now_ns: i64) {
        self.restart(now_ns);
    }

    fn let_second_go(&mut self) {
        if let Some(mut s) = self.second.take() {
            s.voice.drop_track();
        }
    }

    /// A second track that did not make it: the music is to be made again for another.
    fn second_failed(&mut self, now_ns: i64, why: &str) -> Option<u64> {
        self.failed_seconds += 1;
        log(&format!("the second track is let go: {why}"));
        if self.jumping() {
            // Its music, from its start, into the first, emptied: silent already, it is not to wait again.
            self.died_at = self.second.as_ref().and_then(|s| s.from);
            self.again = true;
            self.let_second_go();
            return Some(0);
        }
        self.let_second_go();
        self.again = true;
        // The platform may be moving to another output.
        self.rest_ns = now_ns + FILL_TICK_MS as i64 * 1_000_000;
        Some(FILL_TICK_MS)
    }

    /// Another track beside the first, silent and running.
    fn open_second(&mut self, now_ns: i64, frames: u64, silence_us: i64) -> Result<Second, String> {
        let opened = match frames == self.whole {
            // The first of its kind: nothing says yet what this output mixes deep.
            true if self.foreign => open_music(&mut *self.opener, self.format, self.float, frames)?,
            true => self.opener.open(self.format, self.samples, frames)?,
            false => open_fitting(&mut *self.opener, self.format, self.samples, frames)?,
        };
        self.samples = opened.samples;
        let mut voice = Voice::new(opened, self.rate);
        voice.sink.set_volume(0.0);
        let silence = self.frames(silence_us);
        // It starts with so little in it; one that starts only when full is made that small until it runs.
        if !voice.sink.starts_at(silence) {
            voice.size_to(silence);
        }
        let mut s = Second { silence: 0, pad: silence, voice, from: None, jump: false, opened_ns: now_ns, sized: false, seen: Distance::default(), due_at: None, head: None };
        s.write_silence(silence, self.frame_bytes()).map_err(|code| format!("it took no silence: {code}"))?;
        s.voice.sink.play();
        Ok(s)
    }

    /// Both play heads as of one mix: the first track's and the second's.
    fn heads(&mut self) -> Option<(u64, u64)> {
        let (a, b) = (&mut self.voice.sink, &mut self.second.as_mut()?.voice.sink);
        let mut first = a.consumed()?;
        for _ in 0..READS {
            let second = b.consumed()?;
            let (a2, b2) = (a.consumed()?, b.consumed()?);
            if a2 == first && b2 == second {
                return Some((first, second));
            }
            first = a2;
        }
        None
    }

    /// Moves a jump on: once the new music is at the mixer, the two swap volumes.
    fn cross_over(&mut self, now_ns: i64) -> Option<u64> {
        let s = self.second.as_mut()?;
        let own = s.voice.sink.consumed().unwrap_or(0);
        s.voice.counts.anchor(own as i64, now_ns, true);
        if own == 0 {
            if now_ns - s.opened_ns > JUMP_STUCK_NS {
                self.failed_seconds = MOST_SECONDS;
                return self.second_failed(now_ns, "it does not start");
            }
            return Some(LOOK_MS);
        }
        if !std::mem::replace(&mut s.sized, true) {
            self.size_second();
        }
        if let Some(due) = self.due.filter(|_| self.second.as_ref().is_some_and(|s| !s.aligned())) {
            return self.place_due(now_ns, own, due);
        }
        if matches!(self.top_up(now_ns), TopUp::Failed) {
            return Some(FILL_TICK_MS);
        }
        let (taken, over) = (self.frames(TAKEN_US), self.ring.ending() && self.ring.available() == 0);
        let (rate, muted) = (self.rate as u64, self.muted);
        let s = self.second.as_mut()?;
        let start = s.from.unwrap_or(0) as i64 - s.voice.origin.unwrap_or(0);
        let (given, silence) = (s.voice.counts.given, s.silence.max(start.max(0) as u64));
        if given < silence + taken && !over {
            // Its bytes are on their way; the engine steps as it writes them.
            return None;
        }
        let was = s.head.replace(own);
        if own < silence {
            // Looked at closely from a few mixes before: the swap comes just after one, so both take it at the next.
            let ms = (silence - own) * 1000 / rate;
            return Some(ms.saturating_sub(NEAR_MS).max(1));
        }
        if !muted && was == Some(own) && !over {
            return Some(1);
        }
        self.swap(now_ns, own);
        None
    }

    /// Places the music where it is heard as the other output plays it, `due` (its ring frame, at a time), once
    /// the second track's own time is known by two readings that agree; silence runs till then.
    fn place_due(&mut self, now_ns: i64, own: u64, (frame, due_ns): (u64, i64)) -> Option<u64> {
        let (rate, fb) = (self.rate, self.frame_bytes());
        let frames_in = |ns: i64| (ns as i128 * rate as i128 / 1_000_000_000) as i64;
        let s = self.second.as_mut()?;
        let left = s.voice.counts.given.saturating_sub(own);
        if left < s.pad / 2 {
            s.pad = (2 * s.pad).min(rate as u64 / 2);
            if s.voice.starts_full {
                s.voice.size_to(s.pad);
            }
            if let Err(code) = s.write_silence(s.pad - left, fb) {
                return self.second_failed(now_ns, &format!("it failed a write ({code})"));
            }
        }
        let read = s.voice.sink.heard(true).filter(|r| r.2);
        // The frame of it heard when the music is due.
        let at = match read {
            Some((frames, ns, _)) => {
                let at = frames as i64 + frames_in(due_ns - ns);
                match s.due_at.replace((ns, at)) {
                    Some((before, was)) if before == ns => {
                        s.due_at = Some((ns, was));
                        return Some(LOOK_MS);
                    }
                    Some((_, was)) if (at - was).abs() <= frames_in(IN_STEP_NS) => (at + was) / 2,
                    _ => return Some(LOOK_MS),
                }
            }
            // It does not say: as far from the ear as a deep track mostly is.
            None if now_ns - s.opened_ns > STUCK_NS => {
                log("the second track does not say when it is heard: guessed");
                own as i64 + frames_in(due_ns - now_ns - NEAR_EAR_NS)
            }
            None => return Some(LOOK_MS),
        };
        s.voice.origin = Some(frame as i64 - at);
        // From the mixer to the ear.
        self.voice.counts.mixed = (own as i64 - (at - frames_in(due_ns - now_ns))).max(0) as u64;
        Some(0)
    }

    /// Moves the handover on; ms until it is looked at next.
    fn hand_over(&mut self, now_ns: i64) -> Option<u64> {
        if self.jumping() {
            return self.cross_over(now_ns);
        }
        let Some((head, own)) = self.heads() else {
            let stuck = self.second.as_ref().is_some_and(|s| now_ns - s.opened_ns > STUCK_NS);
            return if stuck { self.second_failed(now_ns, "the play heads do not read") } else { Some(1) };
        };
        let distance = head as i64 - own as i64;
        let (fb, rounds) = (self.frame_bytes(), self.rounds);
        let taken = self.frames(TAKEN_US);
        if self.dry(now_ns) {
            self.without = true;
            return self.second_failed(now_ns, "the first is about to run dry");
        }
        let first = self.voice.origin.unwrap_or(0);
        let s = self.second.as_mut().expect("handing over");
        if !s.aligned() {
            if own == 0 || s.from.is_none() {
                return if now_ns - s.opened_ns > STUCK_NS { self.second_failed(now_ns, "it does not start") } else { Some(LOOK_MS) };
            }
            s.seen.read(distance, own);
            let known = s.seen.known(rounds);
            let left = s.voice.counts.given.saturating_sub(own);
            if known.is_none() && left < s.pad / 2 {
                // This output pulls more at once than it holds (Bluetooth catching up): run dry, it falls behind.
                s.pad = (2 * s.pad).min(self.rate as u64 / 2);
                if s.voice.starts_full {
                    s.voice.size_to(s.pad);
                }
                if let Err(code) = s.write_silence(s.pad - left, fb) {
                    return self.second_failed(now_ns, &format!("it failed a write ({code})"));
                }
            }
            let Some(known) = known else {
                return if now_ns - s.opened_ns > STUCK_NS { self.second_failed(now_ns, "it does not keep in step") } else { Some(LOOK_MS) };
            };
            s.voice.origin = Some(first + known);
            self.size_second();
        }
        let s = self.second.as_mut().expect("handing over");
        s.voice.counts.anchor(own as i64, now_ns, true);
        if matches!(self.top_up(now_ns), TopUp::Failed) {
            return None;
        }
        let over = self.ring.ending() && self.ring.available() == 0;
        let s = self.second.as_mut().expect("handing over");
        let given = s.voice.counts.given;
        let start = s.from.unwrap_or(0) as i64 - s.voice.origin.unwrap_or(0);
        let need = (start.max(0) as u64).max(s.silence);
        if given < need + taken && !over {
            // The engine is still making it.
            return if now_ns - s.opened_ns > 2 * STUCK_NS { self.second_failed(now_ns, "the music for it does not come") } else { Some(LOOK_MS) };
        }
        let need = need.min(given);
        if own < need {
            return Some(((need - own) * 1000).div_ceil(self.rate as u64).max(1));
        }
        match s.head {
            // Just after a mix, the most time there is before the next takes both volumes.
            Some(was) if was != head => {}
            Some(_) => return if now_ns - s.opened_ns > 2 * STUCK_NS { self.second_failed(now_ns, "the first stands still") } else { Some(1) },
            None => {
                s.head = Some(head);
                return Some(1);
            }
        }
        // A frame off is rounding ([`Distance`]), if it was seen so before; else it is measured for longer.
        let off = (s.voice.origin.unwrap_or(0) - first - distance).abs();
        if off > i64::from(rounds || s.seen.times.1 > 0) {
            if off == 1 {
                self.rounds = true;
                self.failed_seconds = self.failed_seconds.saturating_sub(1);
            }
            return self.second_failed(now_ns, "the two are out of step");
        }
        self.swap(now_ns, own);
        None
    }

    /// The second track's music is at the mixer in step with the first's: it is the one heard from now on.
    fn swap(&mut self, now_ns: i64, own: u64) {
        let Some(mut s) = self.second.take() else { return };
        if self.beside && self.due.is_none() {
            // What was heard till now was another output: only this one can say how far from the ear it is.
            if let Some((frames, ns, _)) = s.voice.sink.heard(true).filter(|h| h.2) {
                let gone = (now_ns - ns) as i128 * self.rate as i128 / 1_000_000_000;
                self.voice.counts.mixed = (own as i64 - frames as i64 - gone as i64).max(0) as u64;
            }
        } else if s.jump && !self.beside {
            // As of this mix: read between two it is up to a mix less.
            let first = &mut self.voice;
            if let Some(head) = first.sink.consumed().filter(|&h| h < first.counts.given) {
                first.counts.mixed = (head as i64 - first.counts.heard_at(now_ns)).max(0) as u64;
            }
        }
        let mixed = self.voice.counts.mixed * self.rate as u64 / self.voice.counts.rate.max(1) as u64;
        let heard = match s.jump {
            true => s.voice.origin.unwrap_or(0) + own as i64 - mixed as i64,
            false => self.heard(now_ns) as i64,
        };
        let mut first = std::mem::replace(&mut self.voice, s.voice);
        (self.left_ns, self.muted, self.foreign, self.beside, self.due) = (None, false, false, false, None);
        self.voice.sink.set_volume(self.volume);
        first.sink.set_volume(0.0);
        let v = &mut self.voice;
        // Where the ear is stays: the way from the mixer to it is the same.
        v.counts.mixed = mixed;
        v.counts.anchor(heard - v.origin.unwrap_or(0), now_ns, true);
        v.carried = true;
        if let Some((mut sink, ..)) = self.old.replace((first.sink, now_ns + RAMP_NS, own)) {
            sink.release();
        }
        log(&format!("{} a second track after {} ms", if s.jump { "crossed over to" } else { "handed over to" }, (now_ns - s.opened_ns) / 1_000_000));
        self.tail.frames = 0;
        self.failed_seconds = 0;
        self.grow_at = (self.voice.allocated < self.whole).then_some(now_ns + GROW_NS);
        self.fill = Fill::Steady;
        if self.depth == Depth::Shallow {
            self.needs.underruns = self.voice.sink.underruns();
            self.make_shallow(None);
        } else {
            // Out of sight since it was given its size, it is small.
            if self.voice.sized < self.voice.allocated {
                self.voice.holds(self.voice.allocated);
            }
            self.depth = Depth::DEEP;
        }
        self.settle = Some(Settle { started_ns: now_ns, done: 0 });
    }

    fn read_clock(&mut self, now_ns: i64) {
        let v = &mut self.voice;
        if let Some((frames, ns, said)) = v.sink.heard(self.playing) {
            if !said && v.carried && self.playing {
                // Known from the track before till the device says it itself.
                return;
            }
            v.carried = false;
            let frames = if said || !self.playing { frames } else { frames.saturating_sub(v.counts.mixed) };
            // Post-flush music is being heard: the platform has applied the flush.
            if frames > 0 && frames <= v.counts.given {
                v.stale = 0;
            }
            v.counts.anchor(frames as i64, ns, self.playing);
            if let Some(head) = v.sink.consumed().filter(|_| self.playing && said) {
                v.counts.mixed = (head as i64 - v.counts.heard_at(now_ns)).max(0) as u64;
            }
            self.report_to_perf_watch(frames);
        }
    }

    /// Perf build: reports presented vs given frames (nori_perf::invariants).
    fn report_to_perf_watch(&self, presented: u64) {
        if nori_perf::invariants::on() {
            nori_perf::invariants::track_seen(mono_ns() / 1_000_000, self.playing && self.fill != Fill::Dead, self.voice.counts.given, presented, self.rate);
        }
    }

    /// Tops the track up with what the ring holds; returns ms until it must be again.
    fn feed(&mut self, now_ns: i64) -> Option<u64> {
        if self.on_hand() == 0 && self.voice.staged.1 == 0 {
            if self.fill != Fill::PlayedOut && self.ring.ending() {
                // All music is in the track. Started or resumed, it waits to hold its size (from Android 12 its
                // start threshold, capped by its size); the mixer reads all it holds whatever the size. Made as
                // small as it goes, it plays the last of the music and pauses as ever, where a stopped track
                // plays out whatever it is told.
                self.voice.size_to(1);
                self.fill = Fill::PlayedOut;
            }
            return None;
        }
        if let Depth::Priming { from } = self.depth {
            if self.voice.sink.heard(true).is_none_or(|h| h.0 <= from) {
                if matches!(self.top_up(now_ns), TopUp::Failed) {
                    return None;
                }
                return Some(FILL_TICK_MS);
            }
            // Started: back to the full size.
            self.voice.holds(self.voice.allocated);
            self.depth = Depth::DEEP;
            self.fill = Fill::Filling;
        }
        let fill = self.voice.counts.in_track(now_ns);
        if self.fill == Fill::PlayedOut {
            // Music came after the end was written (the queue grew): it goes after the last of it, the
            // track its size again, filled as after a start (a resume waits for that much).
            self.voice.size_to(self.voice.capacity);
            self.fill = Fill::Filling;
        }
        let full = if self.depth == Depth::Shallow { self.low() } else { self.voice.capacity - self.voice.capacity / 32 };
        if self.fill == Fill::Steady && fill > full {
            return self.back_in(fill);
        }
        self.read_clock(now_ns);
        // A route change makes the track again in the same AudioTrack, of its whole buffer: before Android
        // 12 it then waits to hold all of it.
        if self.voice.sized < self.voice.allocated && self.voice.sink.size().is_some_and(|size| size != self.voice.sized) {
            log("the AudioTrack was made again at its whole size: made smaller again");
            self.voice.size_to(self.voice.sized);
        }
        match (self.depth, self.fill) {
            // Underruns while filling from empty don't count.
            (Depth::Shallow, Fill::Filling) => self.needs.underruns = self.voice.sink.underruns(),
            (Depth::Shallow, _) => self.watch_output(now_ns),
            _ => self.watch_deep(now_ns),
        }
        match self.top_up(now_ns) {
            TopUp::Failed => return None,
            TopUp::Full => self.fill = Fill::Steady,
            TopUp::RingEmpty => return self.feed(now_ns),
        }
        self.back_in(self.voice.counts.in_track(now_ns))
    }

    /// When a track that takes no more is due the rest the ring holds, ms: at its low mark, at least a fill
    /// tick on, or a "full" track below it would spin. A deep one is left till the engine writes again, unless
    /// that is the last of it or the track runs dry before that.
    fn back_in(&self, fill: u64) -> Option<u64> {
        let low = if self.depth == Depth::Shallow { self.low() } else { self.voice.capacity / 2 };
        let waits = self.depth == Depth::Shallow || self.ring.ending() || fill < low || self.voice.capacity < self.frames(LOW_US);
        waits.then(|| (self.ms(fill.saturating_sub(low)) + 1).max(FILL_TICK_MS))
    }

    /// The track music goes into: the second once it is in step, else the first.
    fn out(&mut self) -> &mut Voice {
        match &mut self.second {
            Some(s) if s.aligned() => &mut s.voice,
            _ => &mut self.voice,
        }
    }

    /// Moves as much of the ring into the track as fits.
    fn top_up(&mut self, now_ns: i64) -> TopUp {
        let fb = self.frame_bytes();
        // Pulled as floats and rounded in place: a chunk is as many frames as floats fit.
        let chunk_frames = CHUNK_BYTES / (self.channels * 4);
        loop {
            if self.out().staged.1 > 0 {
                if let Some(ended) = self.write_staged(now_ns) {
                    return ended;
                }
            }
            let room = self.room(now_ns) as usize;
            if room == 0 {
                return TopUp::Full;
            }
            let (next, given) = (self.ring.position() as i64, self.out().next(fb));
            let handing = self.second.as_ref().is_some_and(Second::aligned);
            let n = match given {
                // Its music starts later: silence up to there.
                Some(at) if handing && next > at => {
                    let n = ((next - at) as usize).min(room).min(chunk_frames);
                    self.out().sink.staging()[..(n * fb).div_ceil(4)].fill(0.0);
                    n
                }
                // Those frames are past already: the first track played them, or holds them still.
                Some(at) if next < at => {
                    if self.ring.skip((at - next) as u64) == 0 {
                        return TopUp::RingEmpty;
                    }
                    continue;
                }
                Some(at) if next != at => {
                    log(&format!("the ring goes on at {next}, the track at {at}"));
                    self.restart(now_ns);
                    continue;
                }
                _ => {
                    let n = room.min(self.on_hand()).min(chunk_frames);
                    let got = if n == 0 { 0 } else { self.pull(n) };
                    if got == 0 {
                        return TopUp::RingEmpty;
                    }
                    self.out().origin.get_or_insert(next);
                    got
                }
            };
            self.out().staged = (0, n * fb);
        }
    }

    /// Pulls up to `n` frames into staging; returns the frames pulled.
    fn pull(&mut self, n: usize) -> usize {
        let ch = self.channels;
        let Writer { ring, voice, second, samples, tail, .. } = self;
        let at = ring.position();
        let (sink, joins) = match second {
            Some(s) if s.aligned() => (&mut s.voice.sink, false),
            _ => (&mut voice.sink, tail.covers(at)),
        };
        let staging = sink.staging();
        if !joins {
            return ring.pull_as(staging, n * ch, ch, *samples);
        }
        let got = ring.pull(&mut staging[..n * ch]);
        for (i, v) in staging[..got * ch].iter_mut().enumerate() {
            *v = tail.blend(at, i, *v);
        }
        round_in_place(staging, got * ch, ch, at, *samples);
        got
    }

    fn set_volume(&mut self, v: f32) {
        self.volume = v;
        if !self.muted && self.emptying.is_none() {
            self.voice.sink.set_volume(v);
        }
    }

    fn release(&mut self) {
        self.let_second_go();
        if let Some((mut sink, ..)) = self.old.take() {
            sink.release();
        }
        self.voice.sink.release();
    }

    /// Writes what is staged; how the top-up ends when the track took less than all of it or failed.
    fn write_staged(&mut self, now_ns: i64) -> Option<TopUp> {
        let fb = self.frame_bytes();
        let v = self.out();
        let (from, len) = v.staged;
        let taken = match v.sink.write(from, len) {
            Ok(n) => n.min(len),
            Err(code) => {
                if self.second.as_ref().is_some_and(Second::aligned) {
                    self.second_failed(now_ns, &format!("it failed a write ({code})"));
                } else {
                    self.reopen(now_ns, code);
                }
                return Some(TopUp::Failed);
            }
        };
        v.counts.given += (taken / fb) as u64;
        v.staged = if taken < len { (from + taken, len - taken) } else { (0, 0) };
        if taken > 0 {
            self.reopens = 0;
        }
        self.bytes.fetch_add(taken as u64, Ordering::Relaxed);
        if taken < len {
            self.refused(now_ns);
            return Some(TopUp::Full);
        }
        None
    }

    /// The track refused data it claimed room for: it holds less than it says. Its current fill becomes
    /// its capacity (small differences are clock error and ignored), floored at the start threshold so
    /// it can still start.
    ///
    /// Frames a flush dropped still take room until the platform lets them go ([`Voice::stale`]):
    /// counting them out once shrank a track below its start threshold, and it never played again (fast
    /// skipping on a Galaxy S22).
    fn refused(&mut self, now_ns: i64) {
        let least = self.frames(START_US);
        let rate = self.rate as u64;
        let v = self.out();
        let fill = v.counts.in_track(now_ns);
        let holds = fill.max(least.min(v.capacity));
        if fill + v.stale + v.capacity / 8 < v.capacity {
            log(&format!("the AudioTrack took no more at {} ms of the {} ms it said it holds: counted as {} ms", holds * 1000 / rate, v.capacity * 1000 / rate, holds * 1000 / rate));
            v.capacity = holds.max(1);
        }
    }

    /// A write failed with `code`: the track is dead. Opens a new one, deep or shallow as before, and has the
    /// music made again from the frame after the last one heard; if that fails, tells the engine.
    fn reopen(&mut self, now_ns: i64, code: i32) {
        log(&format!("the AudioTrack failed a write ({code}): opening another"));
        let heard = self.heard(now_ns);
        self.voice.sink.release();
        self.reopens += 1;
        self.muted = false;
        self.let_second_go();
        (self.opening, self.emptying) = (None, None);
        if self.reopens > MOST_REOPENS {
            self.failure = Some(format!("{MOST_REOPENS} tracks in a row took nothing, the last with {code}"));
            self.fill = Fill::Dead;
            return;
        }
        self.open_first(now_ns);
        if self.fill != Fill::Dead {
            (self.again, self.died_at) = (true, Some(heard));
            self.rest_ns = now_ns + FILL_TICK_MS as i64 * 1_000_000;
        }
    }

    /// Opens a track in place of the one let go, deep or shallow as before; if that fails, tells the engine.
    fn open_first(&mut self, now_ns: i64) {
        match open_music(&mut *self.opener, self.format, self.float, self.asked) {
            Ok(o) => {
                self.samples = o.samples;
                log_if_smaller(o.frames, self.asked, self.rate);
                self.whole = o.frames;
                self.voice = Voice::new(o, self.rate);
                self.voice.sink.set_volume(self.volume);
                self.fill = Fill::Filling;
                // A new track: opened deep, its underruns counted afresh, unprimed.
                if self.depth == Depth::Shallow {
                    self.look_at_route();
                    self.make_shallow(None);
                } else {
                    self.depth = Depth::DEEP;
                }
                if self.playing {
                    self.start(now_ns);
                }
            }
            Err(e) => {
                log(&format!("the AudioTrack would not open again: {e}"));
                self.failure = Some(e);
                self.fill = Fill::Dead;
            }
        }
    }
}

/// State shared by the output (engine thread) and the natives.
#[derive(Default)]
pub(crate) struct Shared {
    /// Bytes written since creation, for the test bridge.
    pub bytes: Arc<AtomicU64>,
    /// Called on route changes.
    pub watch: Mutex<Option<DeviceWatch>>,
    /// [`Opener::mixer_rate`], asked of the system once per route.
    mixer_rate: Mutex<Option<u32>>,
    /// The music goes to a USB output: its tracks keep the song's own 16 bits, by which a DAC's mode is picked.
    pub usb: AtomicBool,
    /// Route changes so far.
    routes: AtomicU32,
    /// The output's time.
    ticks: Ticks,
}

/// The output's time: the machine's, or a test's.
pub(crate) trait Tick: Send + Sync {
    fn now_ns(&self) -> i64;
}

/// [`mono_ns`].
struct Mono;

impl Tick for Mono {
    fn now_ns(&self) -> i64 {
        mono_ns()
    }
}

struct Ticks(Arc<dyn Tick>);

impl Default for Ticks {
    fn default() -> Self {
        Ticks(Arc::new(Mono))
    }
}

impl Shared {
    fn now_ns(&self) -> i64 {
        self.ticks.0.now_ns()
    }

    /// The music goes somewhere else, where the mixer may run at another rate.
    pub(crate) fn rerouted(&self) {
        *self.mixer_rate.lock() = None;
        self.routes.fetch_add(1, Ordering::Relaxed);
    }
}

/// The engine's output over an AudioTrack.
pub(crate) struct TrackOutput {
    opener: Arc<Mutex<Box<dyn Opener>>>,
    float: bool,
    shared: Arc<Shared>,
    format: Option<OutputFormat>,
    start_latency_us: u64,
    control: Control,
    writer: Option<Writer<Feed>>,
    /// Closing for another format only: a track being jumped away from plays on into it ([`Writer::go_over`]).
    goes_on: bool,
    leaving: Option<Writer<Feed>>,
    /// Another output plays, and the next track comes in beside it: with the same music, heard there at a time
    /// (ns); and what tells it to be silent.
    beside: Option<Option<i64>>,
    quiet: Arc<AtomicBool>,
    /// When the writer's next step is due, ns.
    next_ns: Option<i64>,
}

/// The opener, lent to each writer.
struct Lent(Arc<Mutex<Box<dyn Opener>>>);

impl Opener for Lent {
    fn open(&mut self, format: OutputFormat, samples: Samples, frames: u64) -> Result<Opened, String> {
        self.0.lock().open(format, samples, frames)
    }
    fn wide(&mut self) -> bool {
        self.0.lock().wide()
    }
    fn not_wide(&mut self) {
        self.0.lock().not_wide()
    }
}

impl TrackOutput {
    /// `float`: the high quality setting (float samples, else [`samples_for`]).
    pub(crate) fn new(opener: Box<dyn Opener>, float: bool, shared: Arc<Shared>) -> TrackOutput {
        TrackOutput { opener: Arc::new(Mutex::new(opener)), float, shared, format: None, start_latency_us: 0, control: Control::default(), writer: None, goes_on: false, leaving: None, beside: None, quiet: Arc::default(), next_ns: None }
    }

    /// Frames the writer says, in µs.
    fn us_of(&self, frames: impl Fn(&Writer<Feed>, i64) -> u64) -> u64 {
        self.writer.as_ref().map_or(0, |w| frames(w, self.shared.now_ns()) * 1_000_000 / w.rate.max(1) as u64)
    }

    fn tell(&mut self, f: impl FnOnce(&mut Control)) {
        f(&mut self.control);
        self.step();
    }
}

impl Direct for TrackOutput {
    fn step(&mut self) {
        let now = self.shared.now_ns();
        self.control.route = self.shared.routes.load(Ordering::Relaxed);
        let mixer = self.shared.mixer_rate.lock().unwrap_or(0);
        self.control.resampled = mixer > 0 && self.format.is_some_and(|f| f.rate != mixer);
        self.next_ns = self.writer.as_mut().and_then(|w| w.step(now, &mut self.control)).map(|ms| now + ms as i64 * 1_000_000);
    }

    fn step_in_ms(&self) -> Option<i64> {
        self.next_ns.map(|at| ((at - self.shared.now_ns()).max(0) as u64).div_ceil(1_000_000) as i64)
    }

    fn heard(&self) -> u64 {
        self.writer.as_ref().map_or(0, |w| w.heard(self.shared.now_ns()))
    }

    fn room(&self) -> u64 {
        self.writer.as_ref().map_or(0, |w| w.room(self.shared.now_ns()))
    }

    fn holds_us(&self) -> i64 {
        self.writer.as_ref().map_or(TRACK_US, |w| w.us(w.voice.capacity))
    }

    fn opened_us(&self) -> i64 {
        self.writer.as_ref().map_or(TRACK_US, |w| w.us(w.voice.allocated))
    }

    fn replaceable(&mut self) -> u64 {
        let now = self.shared.now_ns();
        self.writer.as_mut().map_or(0, |w| w.replaceable(now))
    }

    fn replace(&mut self, frame: u64) {
        let now = self.shared.now_ns();
        if let Some(w) = &mut self.writer {
            w.replace(now, frame);
        }
        self.step();
    }

    fn unreplaced(&mut self) {
        let now = self.shared.now_ns();
        if let Some(w) = &mut self.writer {
            w.unreplaced(now);
        }
    }

    fn wants_again(&self) -> bool {
        self.writer.as_ref().is_some_and(|w| w.wants_again(self.shared.now_ns()))
    }

    fn go_on(&mut self) {
        let now = self.shared.now_ns();
        if let Some(w) = &mut self.writer {
            w.go_on(now);
        }
    }

    fn replacing(&self) -> bool {
        self.writer.as_ref().is_some_and(Writer::replacing)
    }

    fn crosses(&self) -> bool {
        self.writer.as_ref().is_some_and(|w| w.crosses(self.shared.now_ns()))
    }

    fn came_in_ms(&self) -> Option<i64> {
        if !self.quiet.load(Ordering::Relaxed) {
            return None;
        }
        // Not known yet: as far as a deep track mostly is.
        let mixed_ns = self.writer.as_ref().map(|w| w.mixed_us() as i64 * 1000).filter(|&ns| ns > 0);
        Some((mixed_ns.unwrap_or(NEAR_EAR_NS).min(NEAR_EAR_NS) - QUIET_NS).max(0) / 1_000_000)
    }
}

impl AudioOutput for TrackOutput {
    fn watch(&mut self, changed: DeviceWatch) {
        *self.shared.watch.lock() = Some(changed);
    }

    /// The song's own rate (bit-perfect for DACs), mono or stereo.
    fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
        // Above 192 kHz: halved within its family (352.8 to 176.4 kHz), the ring resampling.
        let f = OutputFormat { rate: nori_player::policy::capped_rate(want.rate, 192_000).clamp(8_000, 192_000), channels: want.channels.clamp(1, 2), bits: want.bits };
        self.format = Some(f);
        Ok(f)
    }

    fn mixer_rate(&self) -> u32 {
        // Not asked under the lock: the main thread takes it as the route changes.
        if let Some(rate) = *self.shared.mixer_rate.lock() {
            return rate;
        }
        let rate = self.opener.lock().mixer_rate();
        *self.shared.mixer_rate.lock() = Some(rate);
        rate
    }

    fn start(&mut self, feed: Feed) -> Result<(), String> {
        let format = self.format.ok_or("the output was not opened")?;
        let leaving = self.leaving.take();
        let beside = self.beside.take().filter(|_| format.bits == 0);
        self.close();
        // Called on the engine's thread, which decodes for the track and writes it.
        audio_priority("the engine");
        // Always opened deep; made shallow in place before the first write if needed.
        let frames = track_frames(format.rate, false);
        if let Some(mut left) = leaving {
            if format.bits == 0 {
                left.go_over(feed, frames, format, self.float, self.shared.now_ns());
                self.writer = Some(left);
                self.step();
                return Ok(());
            }
            left.release();
        }
        if let Some(due) = beside {
            self.quiet = Arc::default();
            self.control = Control { shallow: self.control.shallow, ..Control::default() };
            self.writer = Some(Writer::beside(feed, self.quiet.clone(), due, Box::new(Lent(self.opener.clone())), frames, format, self.float, self.shared.bytes.clone()));
            return Ok(());
        }
        // Whatever plays beside it is not waited for.
        self.quiet.store(true, Ordering::Relaxed);
        let opened = open_music(&mut **self.opener.lock(), format, self.float, frames).inspect_err(|e| log(&format!("the AudioTrack would not open: {e}")))?;
        // Once at open. A Jam guest needs this estimate before the first timestamp can tell us the actual
        // presentation time.
        self.start_latency_us = opened.sink.route_latency_us().unwrap_or_default();
        self.control = Control { shallow: self.control.shallow, ..Control::default() };
        self.writer = Some(Writer::new(feed, opened, Box::new(Lent(self.opener.clone())), frames, format, self.float, self.shared.bytes.clone()));
        self.step();
        Ok(())
    }

    fn pause(&mut self) {
        self.tell(|c| c.playing = false);
    }

    fn resume(&mut self) {
        self.tell(|c| c.playing = true);
    }

    fn latency_us(&self) -> u64 {
        self.us_of(Writer::held)
    }

    fn start_latency_us(&self) -> u64 {
        self.start_latency_us
    }

    fn prepare_guest_start(&mut self) {
        self.control.guest_start = true;
    }

    fn mixed_us(&self) -> u64 {
        self.writer.as_ref().map_or(0, Writer::mixed_us)
    }

    fn takes_float(&mut self) -> bool {
        true
    }

    /// Applies to the next track opened.
    fn float(&mut self, on: bool) {
        self.float = on;
    }

    fn flush(&mut self) {
        let now = self.shared.now_ns();
        if let Some(w) = &mut self.writer {
            w.due = None;
            w.restart(now);
        }
        self.step();
    }

    fn fades(&self) -> bool {
        true
    }

    fn ramp(&mut self, from: Option<f32>, target: f32, ms: i64) {
        self.tell(|c| c.ramp = Some((from, target, ms)));
    }

    /// Resized in place ([`Sink::resize`]), or handed over to a small one.
    fn shallow(&mut self, on: bool) {
        self.tell(|c| c.shallow = on);
    }

    /// Unplayed music is still in the track.
    fn holding(&self) -> bool {
        self.us_of(Writer::held) > 0
    }

    fn failed(&mut self) -> Option<String> {
        self.writer.as_mut()?.failure.take()
    }

    fn direct(&self) -> Option<&dyn Direct> {
        Some(self)
    }

    fn direct_mut(&mut self) -> Option<&mut dyn Direct> {
        Some(self)
    }

    fn goes_on(&mut self) {
        self.goes_on = true;
    }

    fn beside(&mut self, how: Option<Beside>) -> bool {
        let now = self.shared.now_ns();
        self.beside = how.map(|h| match h {
            Beside::Soon => None,
            Beside::Heard(us) => Some(now + us * 1000),
        });
        true
    }

    fn close(&mut self) {
        if let Some(mut w) = self.leaving.take() {
            w.release();
        }
        if std::mem::take(&mut self.goes_on) && self.writer.as_ref().is_some_and(Writer::jumping) {
            self.leaving = self.writer.take();
        }
        if let Some(mut w) = self.writer.take() {
            w.release();
            log("released");
        }
        self.next_ns = None;
    }
}

impl Drop for TrackOutput {
    fn drop(&mut self) {
        self.goes_on = false;
        self.close();
    }
}

fn log(message: &str) {
    nori_core::alog::info(&format!("rust track: {message}"));
}

/// The first `count` floats of `staging`, frames of `channels` from the ring's `frame` on, in place as `to` has them:
/// the only rounding there is, dithered by the ring's frame ([`Finish`]).
fn round_in_place(staging: &mut [f32], count: usize, channels: usize, frame: u64, to: Samples) {
    if to == Samples::Float {
        return;
    }
    let count = count.min(staging.len()) / channels * channels;
    let mut block = [0f32; 512];
    let most = block.len() / channels * channels;
    let base = staging.as_mut_ptr();
    for at in (0..count).step_by(most) {
        let n = most.min(count - at);
        let block = &mut block[..n];
        // SAFETY: `at + n` is inside the staging memory, and nothing else borrows it.
        unsafe { std::ptr::copy_nonoverlapping(base.add(at), block.as_mut_ptr(), n) };
        let frame = frame + (at / channels) as u64;
        // SAFETY: what is written ends at byte 3 * (at + n) at most, before the floats still to be read, and is
        // aligned: the memory is for f32s.
        unsafe {
            match to {
                Samples::Bits16 => Finish::samples_16(block, channels, frame, std::slice::from_raw_parts_mut(base.cast::<i16>().add(at), n)),
                _ => Finish::samples_24(block, channels, frame, std::slice::from_raw_parts_mut(base.cast::<[u8; 3]>().add(at), n)),
            }
        }
    }
}

/// Logs a track opened smaller than asked (it will wake more often).
fn log_if_smaller(frames: u64, asked: u64, rate: u32) {
    if frames < asked {
        let ms = |f: u64| f * 1000 / rate.max(1) as u64;
        log(&format!("the AudioTrack holds {} ms of the {} ms asked: filled more often", ms(frames), ms(asked)));
    }
}

/// Sets the calling thread to `THREAD_PRIORITY_AUDIO` (a nice value, as `Process.setThreadPriority`).
/// No-op off Linux/Android.
#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn audio_priority(_who: &str) {}

#[cfg(any(target_os = "android", target_os = "linux"))]
fn audio_priority(who: &str) {
    const THREAD_PRIORITY_AUDIO: libc::c_int = -16;
    // SAFETY: plain system calls on the calling thread.
    let set = unsafe { libc::setpriority(libc::PRIO_PROCESS as _, libc::gettid() as _, THREAD_PRIORITY_AUDIO) };
    if set != 0 {
        log(&format!("{who}'s thread kept its priority: {}", std::io::Error::last_os_error()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use nori_core::ItemKey;
    use nori_engine::testing::Stepper;
    use std::collections::VecDeque;
    use std::time::Duration;

    const RATE: u32 = 48_000;
    const MS: i64 = 1_000_000;

    /// An AudioTrack played on a virtual clock: what was written plays at the rate while it is started,
    /// once it is full when it starts only full.
    #[derive(Default)]
    struct Track {
        /// The buffer it was opened with, and the part of it that may be filled (`setBufferSizeInFrames`).
        capacity: u64,
        size: u64,
        starts_full: bool,
        buffered: u64,
        played: u64,
        started: bool,
        ready: bool,
        volume: f32,
        flushes: u32,
        underruns: u32,
        written_bytes: u64,
        /// The value of the last sample written, to tell the music before a flush from the music after.
        last: f32,
        /// The sound server died under it: every write is refused with ERROR_DEAD_OBJECT.
        dead: bool,
        /// Whether another may be opened.
        refuse_open: bool,
        released: bool,
        /// The tracks opened in its place are dead too.
        stays_dead: bool,
        /// Every frame written and not yet played, as the ring numbered it, while `record` is on; frames
        /// played out of their order, and the longest silence heard once music had started.
        record: bool,
        queued: VecDeque<f32>,
        last_played: Option<f32>,
        /// A flush keeps the order counted: the music after it goes on from before it.
        ordered_across_flush: bool,
        jumps: u32,
        heard_any: bool,
        silent_run: u64,
        longest_silence: u64,
        resizes: u32,
        /// The output past the track: what the device presents lags what it took by this many frames.
        latency: u64,
        /// What it says of itself.
        route: Route,
        /// The start threshold (Android 12 on, `setStartThresholdInFrames`): after a flush, and when new,
        /// it plays nothing until it holds this much (or its whole size, if that is less).
        threshold: u64,
        filling_up: bool,
        /// As AudioFlinger does it: a track paused while playing is let go only by the mixer's next period,
        /// and a flush made before then is done there. Until then the frames the flush dropped still count
        /// against the room a write finds (the client's count of what the server holds moves only when the
        /// server has looked), though none of them is played.
        defers: bool,
        pausing: bool,
        stale: u64,
        /// Frames the mixer takes between play() and the writer's next call to the track.
        mix_on_play: u64,
    }

    struct FakeSink {
        track: Arc<Mutex<Track>>,
        staging: Vec<f32>,
        float: bool,
        now: Arc<AtomicU64>,
    }

    impl Sink for FakeSink {
        fn staging(&mut self) -> &mut [f32] {
            &mut self.staging
        }
        fn write(&mut self, from: usize, len: usize) -> Result<usize, i32> {
            let mut t = self.track.lock();
            assert!(!t.released, "a released track is not written");
            if t.dead {
                return Err(-6);
            }
            let fb = if self.float { 8 } else { 4 };
            let frames = (t.size.saturating_sub(t.buffered + t.stale) as usize).min(len / fb);
            if t.record && self.float {
                let first = from / 4;
                for k in 0..frames {
                    let v = self.staging[first + k * 2];
                    t.queued.push_back(v);
                }
            }
            if frames > 0 {
                // SAFETY: the staging memory is f32s, aligned for i16, and `from` lies inside it.
                let sample: i16 = unsafe { *(self.staging.as_ptr() as *const i16).add(from / 2) };
                t.last = if self.float { self.staging[from / 4] } else { f32::from(sample) / 32767.0 };
            }
            t.buffered += frames as u64;
            t.written_bytes += (frames * fb) as u64;
            Ok(frames * fb)
        }
        fn play(&mut self) {
            let mut t = self.track.lock();
            t.started = true;
            t.ready = t.buffered >= t.need();
            if t.ready {
                t.filling_up = false;
            }
            let frames = t.mix_on_play;
            t.advance(frames);
        }
        fn pause(&mut self) {
            let mut t = self.track.lock();
            t.pausing = t.defers && t.started;
            t.started = false;
            t.ready = false;
            t.heard_any = false;
            t.silent_run = 0;
        }
        fn flush(&mut self) {
            let mut t = self.track.lock();
            assert!(!t.started, "a track is only flushed paused");
            if t.pausing {
                t.stale = t.buffered;
            }
            t.filling_up = true;
            t.buffered = 0;
            t.played = 0;
            t.queued.clear();
            if !t.ordered_across_flush {
                t.last_played = None;
            }
            t.flushes += 1;
        }
        fn set_volume(&mut self, volume: f32) {
            self.track.lock().volume = volume;
        }
        fn heard(&mut self, _playing: bool) -> Option<(u64, i64, bool)> {
            let t = self.track.lock();
            Some((t.played.saturating_sub(t.latency), self.now.load(Ordering::Relaxed) as i64, true))
        }
        fn route(&mut self) -> Route {
            self.track.lock().route
        }
        fn underruns(&mut self) -> Option<u64> {
            Some(self.track.lock().underruns as u64)
        }
        fn size(&mut self) -> Option<u64> {
            Some(self.track.lock().size)
        }
        fn consumed(&mut self) -> Option<u64> {
            Some(self.track.lock().played)
        }
        /// As the platform does it: at least 16 frames, at most the buffer opened.
        fn resize(&mut self, frames: u64) -> u64 {
            let mut t = self.track.lock();
            t.size = frames.clamp(16, t.capacity);
            t.resizes += 1;
            t.size
        }
        fn starts_at(&mut self, frames: u64) -> bool {
            let mut t = self.track.lock();
            if !t.starts_full {
                t.threshold = frames;
            }
            !t.starts_full
        }
        fn release(&mut self) {
            self.track.lock().released = true;
        }
    }

    impl Track {
        /// What it must hold before it plays: all of it when it starts only full, its start threshold after
        /// a flush, nothing more once it has started.
        fn need(&self) -> u64 {
            if self.starts_full {
                self.size
            } else if self.filling_up {
                self.threshold.min(self.size)
            } else {
                0
            }
        }

        /// The mixer's period came round: a pause asked for is done, and a flush waiting for it.
        fn mix(&mut self) {
            self.pausing = false;
            self.stale = 0;
        }

        fn advance(&mut self, frames: u64) {
            // A flush the mixer has not done yet: it has not looked at the track since, nor played from it.
            if !self.started || self.stale > 0 {
                return;
            }
            if !self.ready && self.buffered >= self.need() {
                self.ready = true;
                self.filling_up = false;
            }
            if !self.ready {
                self.silence(frames);
                return;
            }
            let n = frames.min(self.buffered);
            if n < frames {
                self.underruns += 1;
            }
            self.buffered -= n;
            self.played += n;
            for _ in 0..n.min(self.queued.len() as u64) {
                let v = self.queued.pop_front();
                if let (Some(was), Some(v)) = (self.last_played, v) {
                    // A second track starts with silence.
                    if was != 0.0 && v != was + 1.0 {
                        self.jumps += 1;
                    }
                }
                self.last_played = v;
            }
            if n > 0 {
                self.heard_any = true;
                self.silent_run = 0;
            }
            self.silence(frames - n);
        }

        /// `frames` of silence where music was due, once music had started.
        fn silence(&mut self, frames: u64) {
            if self.heard_any && frames > 0 {
                self.silent_run += frames;
                self.longest_silence = self.longest_silence.max(self.silent_run);
            }
        }
    }

    /// A small generator of numbers that look random, the same every run.
    struct Dice(u64);

    impl Dice {
        /// A number from 0 to `max`.
        fn roll(&mut self, max: i64) -> i64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            if max <= 0 {
                0
            } else {
                (self.0 % (max as u64 + 1)) as i64
            }
        }
    }

    /// The engine's ring, simulated: `left` frames of music are still to be made.
    struct FakeRing {
        /// The frame pulled next, and the one written next.
        read: u64,
        written: u64,
        left: u64,
        value: f32,
        /// Bursts made.
        refills: u32,
        /// Nothing more is made however low it runs: the engine kept from its work (bytes late from the
        /// network, its thread off the CPU).
        stalled: bool,
        /// Each frame carries its number (from 1) instead of `value`: for a float track that records what it
        /// plays.
        counting: bool,
    }

    impl FakeRing {
        /// A jump: what the ring held goes, and other music comes.
        fn flush(&mut self, value: f32) {
            self.read = self.written;
            self.value = value;
        }
    }

    impl Ring for Arc<Mutex<FakeRing>> {
        fn available(&self) -> usize {
            let r = self.lock();
            r.written.saturating_sub(r.read) as usize
        }
        fn pull(&mut self, out: &mut [f32]) -> usize {
            let n = self.available().min(out.len() / 2);
            let mut r = self.lock();
            for (k, f) in out[..n * 2].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                *f = [if r.counting { (r.read + k as u64 + 1) as f32 } else { r.value }; 2];
            }
            r.read += n as u64;
            n
        }
        fn ending(&self) -> bool {
            self.lock().left == 0
        }
        fn position(&self) -> u64 {
            self.lock().read
        }
        fn skip(&mut self, frames: u64) -> u64 {
            let n = frames.min(self.available() as u64);
            self.lock().read += n;
            n
        }
    }

    /// What the ring holds past a full track, as the engine leaves it, frames.
    const STAGED: u64 = RATE as u64 / 2;

    /// The sound server's mixer, reading the track `period` ns at a time, each read up to `late` ns
    /// after it was due: the jittery consumer a busy phone is.
    struct Mixer {
        period: i64,
        late: i64,
        due: i64,
        next: i64,
        dice: Dice,
        /// A Bluetooth output: every `every` ns or so it takes nothing for `stall` ns (a range), then all
        /// it missed at once.
        bursts: Option<Bursts>,
    }

    #[derive(Clone, Copy)]
    struct Bursts {
        every: (i64, i64),
        stall: (i64, i64),
        /// Taking nothing until then, and ns of music owed since.
        until: Option<i64>,
        owed: i64,
        next: i64,
    }

    impl Mixer {
        /// The ns of music the mixer takes from the track at its read at `now`.
        fn take(&mut self, now: i64) -> i64 {
            let Some(b) = self.bursts.as_mut() else { return self.period };
            if b.until.is_some_and(|u| now < u) {
                b.owed += self.period;
                return 0;
            }
            let took = self.period + std::mem::take(&mut b.owed);
            b.until = None;
            if now >= b.next {
                let stall = b.stall.0 + self.dice.roll(b.stall.1 - b.stall.0);
                b.until = Some(now + stall);
                b.next = now + stall + b.every.0 + self.dice.roll(b.every.1 - b.every.0);
            }
            took
        }
    }

    /// The writer and the engine around it, on an output's simulated tracks.
    struct Sim {
        writer: Writer<Arc<Mutex<FakeRing>>>,
        ring: Arc<Mutex<FakeRing>>,
        /// The track heard, and all opened.
        track: Arc<Mutex<Track>>,
        tracks: Arc<Mutex<Vec<Arc<Mutex<Track>>>>>,
        now: Arc<AtomicU64>,
        control: Control,
        wakes: u32,
        next: Option<i64>,
        /// The engine is woken up to this many ns after it asked to be (a busy phone).
        late: i64,
        dice: Dice,
        mixer: Option<Mixer>,
        /// The most music in the track heard, as the simulation went, frames.
        deepest: u64,
        /// The platform's mixer period, ns, and when it next comes round ([`Track::mix`]); none: a pause and a
        /// flush are done at once.
        period: Option<i64>,
        mix_at: i64,
    }

    fn of(float: bool) -> Samples {
        if float { Samples::Float } else { Samples::Bits16 }
    }

    /// Opens another simulated track, on the output the last one is on.
    struct FakeOpener {
        tracks: Arc<Mutex<Vec<Arc<Mutex<Track>>>>>,
        float: bool,
        now: Arc<AtomicU64>,
    }

    impl Opener for FakeOpener {
        fn open(&mut self, _format: OutputFormat, samples: Samples, frames: u64) -> Result<Opened, String> {
            assert_eq!(samples, of(self.float));
            let track = {
                let tracks = self.tracks.lock();
                let t = tracks.last().expect("the first").lock();
                if t.refuse_open {
                    return Err("no sound server".into());
                }
                Track { capacity: frames, size: frames, starts_full: t.starts_full, volume: 1.0, dead: t.stays_dead, stays_dead: t.stays_dead, record: t.record, latency: t.latency, route: t.route, threshold: t.threshold, defers: t.defers, filling_up: true, ..Track::default() }
            };
            let starts_full = track.starts_full;
            let track = Arc::new(Mutex::new(track));
            self.tracks.lock().push(track.clone());
            let sink = FakeSink { track, staging: vec![0.0; CHUNK_BYTES / 4], float: self.float, now: self.now.clone() };
            Ok(Opened { sink: Box::new(sink), frames, starts_full, samples, deep: true })
        }
    }

    /// A sound server with memory for tracks of at most `most` frames: anything bigger is refused.
    struct Cramped(FakeOpener, u64, Vec<u64>);

    impl Opener for Cramped {
        fn open(&mut self, format: OutputFormat, samples: Samples, frames: u64) -> Result<Opened, String> {
            self.2.push(frames);
            if frames > self.1 {
                return Err("not enough memory".into());
            }
            self.0.open(format, samples, frames)
        }
    }

    impl Sim {
        fn new(music_s: u64, float: bool, starts_full: bool) -> Sim {
            Sim::granted(music_s, float, starts_full, TRACK_US, TRACK_US)
        }

        /// A track that says it holds `said_us` of music and holds `holds_us`.
        fn granted(music_s: u64, float: bool, starts_full: bool, said_us: i64, holds_us: i64) -> Sim {
            let now = Arc::new(AtomicU64::new(1_000 * MS as u64));
            let ring = Arc::new(Mutex::new(FakeRing { read: 0, written: 0, left: music_s * RATE as u64, value: 0.5, refills: 0, stalled: false, counting: false }));
            let capacity = (RATE as i64 * said_us / 1_000_000) as u64;
            let holds = (RATE as i64 * holds_us / 1_000_000) as u64;
            let track = Arc::new(Mutex::new(Track { capacity: holds, size: holds, starts_full, volume: 1.0, filling_up: true, ..Track::default() }));
            let sink = FakeSink { track: track.clone(), staging: vec![0.0; CHUNK_BYTES / 4], float, now: now.clone() };
            let format = OutputFormat { rate: RATE, channels: 2, bits: 0 };
            let opened = Opened { sink: Box::new(sink), frames: capacity, starts_full, samples: of(float), deep: true };
            let tracks = Arc::new(Mutex::new(vec![track.clone()]));
            let opener = FakeOpener { tracks: tracks.clone(), float, now: now.clone() };
            let writer = Writer::new(ring.clone(), opened, Box::new(opener), track_frames(RATE, false), format, float, Arc::new(AtomicU64::new(0)));
            Sim { writer, ring, track, tracks, now, control: Control::default(), wakes: 0, next: Some(0), late: 0, dice: Dice(11), mixer: None, deepest: 0, period: None, mix_at: 0 }
        }

        /// Tracks opened besides the first.
        fn reopened(&self) -> u32 {
            self.tracks.lock().len() as u32 - 1
        }

        fn underruns(&self) -> u32 {
            self.tracks.lock().iter().map(|t| t.lock().underruns).sum()
        }

        /// Each track not let go plays on.
        fn advance(&self, frames: u64) {
            for t in self.tracks.lock().iter() {
                let mut t = t.lock();
                if !t.released {
                    t.advance(frames);
                }
            }
        }

        /// A jump to other music, told to the writer at once.
        fn jump(&mut self, value: f32) {
            self.ring.lock().flush(value);
            self.writer.restart(self.now());
        }

        fn now(&self) -> i64 {
            self.now.load(Ordering::Relaxed) as i64
        }

        /// The track is read by a mixer `period_ms` at a time, each read up to `late_ms` late.
        fn mixed(&mut self, period_ms: i64, late_ms: i64) {
            let at = self.now() + period_ms * MS;
            self.mixer = Some(Mixer { period: period_ms * MS, late: late_ms * MS, due: at, next: at, dice: Dice(5), bursts: None });
        }

        /// A Bluetooth output: read 20 ms at a time, but every 300 to 600 ms it takes nothing for 100 to
        /// 200 ms and then all of that at once; what it presents lags what it took by `latency_ms`; and
        /// it says so of itself, or nothing (`says`).
        fn bluetooth(&mut self, latency_ms: i64, says: bool) {
            self.mixed(20, 4);
            let now = self.now();
            if let Some(m) = self.mixer.as_mut() {
                m.bursts = Some(Bursts { every: (300 * MS, 600 * MS), stall: (100 * MS, 200 * MS), until: None, owed: 0, next: now + 300 * MS });
            }
            let mut t = self.track.lock();
            t.latency = (RATE as i64 * latency_ms / 1000) as u64;
            t.route = if says {
                // What getMinBufferSize gives for such an output: about its latency.
                Route { min_frames: Some(t.latency), latency_frames: Some(t.latency), name: Some("Bluetooth") }
            } else {
                Route::default()
            };
        }

        /// A turn of the engine: the writer's step, music made again if it wants that, and a burst when little
        /// is left.
        fn wake(&mut self) {
            self.wakes += 1;
            let now = self.now();
            let mut due = self.writer.step(now, &mut self.control);
            if self.writer.wants_again(now) {
                let at = self.writer.replaceable(now);
                if at < self.writer.ring.position() {
                    {
                        let mut r = self.ring.lock();
                        r.left += r.written - at;
                        (r.read, r.written) = (at, at);
                    }
                    self.writer.replace(now, at);
                } else {
                    self.writer.unreplaced(now);
                }
                due = self.writer.step(now, &mut self.control);
            }
            let low = (RATE as i64 * LOW_US / 1_000_000) as u64;
            let low = low.min((self.writer.voice.capacity + STAGED) / 2);
            let left = |s: &Sim| {
                let heard = s.writer.heard(now);
                s.ring.lock().written.saturating_sub(heard)
            };
            let mut made = 0;
            loop {
                let (room, replacing, left) = (self.writer.room(now), self.writer.replacing(), left(self));
                {
                    let mut r = self.ring.lock();
                    let more = (r.read + room + STAGED).saturating_sub(r.written).min(r.left);
                    if r.stalled || more == 0 || (made == 0 && !replacing && left > low) {
                        break;
                    }
                    r.written += more;
                    r.left -= more;
                    made += more;
                }
                due = self.writer.step(now, &mut self.control);
            }
            {
                let mut r = self.ring.lock();
                r.refills += u32::from(made > 0);
                if self.control.playing && r.left > 0 && !r.stalled {
                    drop(r);
                    let wait = left(self).saturating_sub(low);
                    let ms = (wait * 1000 / RATE as u64 + 1).min(due.unwrap_or(u64::MAX));
                    due = Some(ms);
                }
            }
            let late = self.dice.roll(self.late);
            self.next = due.map(|ms| now + ms.max(1) as i64 * MS + late);
            let tracks = self.tracks.lock();
            let heard = tracks.iter().rev().find(|t| { let t = t.lock(); !t.released && t.volume > 0.0 });
            if let Some(t) = heard.or(tracks.last()) {
                self.track = t.clone();
            }
        }

        /// Runs the virtual clock for `ms`, the engine waking whenever it asked to and the mixer reading the
        /// tracks.
        fn run(&mut self, ms: i64) {
            let end = self.now() + ms * MS;
            loop {
                let mix = self.mixer.as_ref().map(|m| m.next);
                let period = self.period.map(|_| self.mix_at);
                let to = [self.next, mix, period, Some(end)].into_iter().flatten().min().expect("the end at least");
                let step = (to - self.now()).max(0);
                if self.mixer.is_none() {
                    self.advance((step as u128 * RATE as u128 / 1_000_000_000) as u64);
                }
                self.now.store(to as u64, Ordering::Relaxed);
                if let Some(m) = self.mixer.as_mut().filter(|m| m.next == to) {
                    let took = m.take(to);
                    m.due += m.period;
                    m.next = m.due + m.dice.roll(m.late);
                    if took > 0 {
                        self.advance((took as u128 * RATE as u128 / 1_000_000_000) as u64);
                    }
                }
                if let Some(p) = self.period.filter(|_| self.mix_at == to) {
                    for t in self.tracks.lock().iter() {
                        t.lock().mix();
                    }
                    self.mix_at = to + p;
                }
                if self.next.is_some_and(|n| n <= to) {
                    self.wake();
                }
                // A sound change is heard once the track has played what it holds.
                let held = self.track.lock().buffered;
                self.deepest = self.deepest.max(held);
                if to >= end {
                    break;
                }
            }
        }

        fn play(&mut self) {
            self.control.playing = true;
            self.wake();
        }
    }

    #[test]
    fn guest_keeps_the_first_burst_correctable_until_the_start_clock_settles() {
        for starts_full in [false, true] {
            let mut s = Sim::new(120, true, starts_full);
            let capacity = s.track.lock().capacity;
            s.control.guest_start = true;
            s.play();
            s.run(850);
            {
                let t = s.track.lock();
                assert!(t.played > 0);
                assert_eq!(t.capacity, capacity);
                if starts_full {
                    assert_eq!(t.played + t.buffered, capacity);
                } else {
                    assert_eq!(t.played + t.buffered, 3 * RATE as u64);
                }
            }
            s.run(1_150);
            assert!(s.track.lock().buffered > 8 * RATE as u64);
            let wakes = s.wakes;
            s.run(60_000);
            assert_eq!(s.track.lock().underruns, 0);
            assert!(s.wakes - wakes <= 7, "it keeps sleeping between deep bursts");
        }
    }

    #[test]
    fn sleeps_between_bursts() {
        let mut s = Sim::new(600, false, false);
        s.play();
        s.run(5_000);
        let (wakes, refills) = (s.wakes, s.ring.lock().refills);
        s.run(120_000);
        let t = s.track.lock();
        assert_eq!(t.underruns, 0, "never runs dry");
        let wakes = s.wakes - wakes;
        let refills = s.ring.lock().refills - refills;
        assert!((11..=14).contains(&wakes), "{wakes} wakes in two minutes");
        assert!((11..=14).contains(&refills), "the engine decoded {refills} bursts in two minutes");
        assert_eq!(refills, wakes, "one burst decoded for every top-up");

        // Start fills then sleeps.
        let mut s = Sim::new(600, false, true);
        s.play();
        s.run(1_500);
        let t = s.track.lock();
        assert!(t.buffered + t.played >= t.capacity, "filled to full, so a track that waits for that starts");
        assert!(t.ready && t.played > 0, "and it plays");
        drop(t);
        // One fill wake and two settle readings.
        assert!(s.wakes <= 4, "the first second and a half took {} wakes", s.wakes);
        let next = s.next.unwrap() - s.now();
        assert!(next > 8_000 * MS, "then it sleeps until the track is low: {} ms", next / MS);

        // Paused writes nothing and sleeps.
        let mut s = Sim::new(600, false, false);
        s.play();
        s.run(2_000);
        s.control.playing = false;
        s.wake();
        assert_eq!(s.next, None, "paused, nothing is due");
        let (written, held) = (s.track.lock().written_bytes, s.writer.held(s.now()));
        s.now.fetch_add(60_000 * MS as u64, Ordering::Relaxed);
        assert_eq!(s.writer.held(s.now()), held, "the clock stands still");
        s.wake();
        assert_eq!(s.track.lock().written_bytes, written);
        assert_eq!(s.next, None);

        // Fade ticks only while running.
        let mut s = Sim::new(600, false, false);
        s.play();
        s.run(1_000);
        let wakes = s.wakes;
        s.control.ramp = Some((None, 0.0, 160));
        s.wake();
        s.run(400);
        assert_eq!(s.track.lock().volume, 0.0);
        let ticks = s.wakes - wakes;
        assert!((10..=13).contains(&ticks), "{ticks} wakes for a 160 ms fade");
        let next = s.next.unwrap() - s.now();
        assert!(next > 5_000 * MS, "and none after it");
    }

    #[test]
    fn writing_does_not_allocate() {
        for (float, shallow) in [(false, false), (true, false), (true, true)] {
            let mut s = Sim::new(600, float, false);
            s.control.shallow = shallow;
            s.play();
            s.run(5_000);
            let (mut allocated, mut steps) = (0, 0);
            for _ in 0..1_000 {
                s.now.fetch_add(20 * MS as u64, Ordering::Relaxed);
                s.advance(RATE as u64 / 50);
                let now = s.now();
                let room = s.writer.room(now);
                {
                    let mut r = s.ring.lock();
                    r.written = r.written.max(r.read + room);
                }
                allocated += crate::allocations(|| {
                    s.writer.step(now, &mut s.control);
                });
                steps += 1;
            }
            assert_eq!((allocated, s.underruns()), (0, 0), "float {float}, shallow {shallow}: {steps} steps");
        }
    }

    #[test]
    fn stalled_engine_is_logged() {
        let said = |what: &str| nori_core::alog::recent().iter().any(|(_, l)| l.starts_with("rust track: ") && l.contains(what));
        let mut s = Sim::new(600, false, false);
        s.play();
        s.run(30_000);
        assert_eq!(s.track.lock().underruns, 0);
        s.ring.lock().stalled = true;
        s.run(20_000);
        assert!(s.track.lock().underruns > 0, "the stalled engine let it run dry");
        s.ring.lock().stalled = false;
        s.wake();
        assert!(said("the AudioTrack ran dry"), "the gap said at the next top-up");
    }

    #[test]
    fn small_tracks() {
        // 300 ms granted of 11.5 s asked. Regression: timing by pulled frames woke every fill tick.
        let mut s = Sim::granted(600, false, false, 300_000, 300_000);
        s.play();
        s.run(5_000);
        let wakes = s.wakes;
        s.run(120_000);
        let wakes = s.wakes - wakes;
        assert_eq!(s.track.lock().underruns, 0, "never runs dry");
        assert!((240..=900).contains(&wakes), "what the buffer demands: {wakes} wakes in two minutes");

        // Track holding less than claimed is resized.
        // Claims 11.5 s, takes 0.5 s.
        let mut s = Sim::granted(600, true, false, TRACK_US, 500_000);
        s.play();
        s.run(5_000);
        let wakes = s.wakes;
        s.run(120_000);
        let wakes = s.wakes - wakes;
        assert_eq!(s.track.lock().underruns, 0, "never runs dry");
        assert!(wakes <= 600, "about once per quarter of a second once its size is known: {wakes} wakes in two minutes");

        // Open fitting halves until it fits.
        let tracks = Arc::new(Mutex::new(vec![Arc::new(Mutex::new(Track::default()))]));
        let fake = FakeOpener { tracks: tracks.clone(), float: true, now: Arc::new(AtomicU64::new(0)) };
        let format = OutputFormat { rate: 96_000, channels: 2, bits: 0 };
        let asked = track_frames(96_000, false);
        let mut o = Cramped(fake, asked / 3, Vec::new());
        let opened = open_fitting(&mut o, format, Samples::Float, asked).expect("opened smaller");
        assert_eq!(o.2, vec![asked, asked / 2, asked / 4]);
        assert_eq!(opened.frames, asked / 4);
        // Not below one second.
        let fake = FakeOpener { tracks, float: true, now: Arc::new(AtomicU64::new(0)) };
        let mut o = Cramped(fake, 1_000, Vec::new());
        assert!(open_fitting(&mut o, format, Samples::Float, asked).is_err());
        assert!(o.2.iter().all(|f| *f >= 96_000), "{:?}", o.2);
    }

    /// Gives 24-bit tracks of at most `.0` of what is asked, and notes what it was asked for. Mixes 16 and 24 bits deep as `.3`
    /// says.
    struct Wide(f64, bool, Vec<(Samples, u64)>, [bool; 2]);

    impl Opener for Wide {
        fn open(&mut self, _: OutputFormat, samples: Samples, frames: u64) -> Result<Opened, String> {
            self.2.push((samples, frames));
            let given = if samples == Samples::Bits24 { (frames as f64 * self.0) as u64 } else { frames };
            if given == 0 {
                return Err("no such format".into());
            }
            Ok(Opened { sink: Box::new(Elsewhere { quiet: Arc::default() }), frames: given, starts_full: false, samples, deep: self.3[usize::from(samples == Samples::Bits24)] })
        }
        fn wide(&mut self) -> bool {
            self.1
        }
        fn not_wide(&mut self) {
            self.1 = false;
        }
    }

    #[test]
    fn a_device_without_deep_24_bit_tracks_gets_16_bits_from_then_on() {
        let format = OutputFormat { rate: 48_000, channels: 2, bits: 0 };
        let asked = track_frames(48_000, false);
        let mut o = Wide(1.0, true, Vec::new(), [true; 2]);
        assert_eq!(open_music(&mut o, format, false, asked).unwrap().samples, Samples::Bits24);
        assert_eq!(o.2, [(Samples::Bits24, asked)]);
        for gives in [0.0, 0.5] {
            let mut o = Wide(gives, true, Vec::new(), [true; 2]);
            for _ in 0..2 {
                let opened = open_music(&mut o, format, false, asked).unwrap();
                assert_eq!((opened.samples, opened.frames), (Samples::Bits16, asked), "as deep as ever");
            }
            assert_eq!(o.2, [(Samples::Bits24, asked), (Samples::Bits16, asked), (Samples::Bits16, asked)], "asked for once");
        }
        let mut o = Wide(1.0, true, Vec::new(), [true, false]);
        assert_eq!(open_music(&mut o, format, false, asked).unwrap().samples, Samples::Bits16, "deep rather than fine");
        assert!(!o.1);
        // Bluetooth without a deep mixer: 24 bits are asked for again on the next output.
        let mut o = Wide(1.0, true, Vec::new(), [false; 2]);
        assert_eq!(open_music(&mut o, format, false, asked).unwrap().samples, Samples::Bits16);
        assert!(o.1);
    }

    #[test]
    fn counts() {
        let values = [0i32, 1, -1, 8_388_607, -8_388_608, 123_456, -654_321, 42];
        let mut staging: Vec<f32> = values.iter().map(|&v| v as f32 / 8_388_608.0).collect();
        staging.resize(16, 0.0);
        round_in_place(&mut staging, values.len(), 2, 0, Samples::Bits24);
        // SAFETY: the floats' memory, read as bytes, inside its length.
        let bytes = unsafe { std::slice::from_raw_parts(staging.as_ptr() as *const u8, values.len() * 3) };
        for (k, &v) in values.iter().enumerate() {
            let b = &bytes[k * 3..k * 3 + 3];
            assert_eq!(i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8, v, "sample {k}");
        }
        let song = |bits| OutputFormat { rate: 96_000, channels: 2, bits };
        assert_eq!([24, 16, 0].map(|bits| samples_for(song(bits), false, true)), [Samples::Bits24, Samples::Bits16, Samples::Bits24], "a bit-perfect song in its own");
        assert_eq!([24, 16, 0].map(|bits| samples_for(song(bits), false, false)), [Samples::Bits24, Samples::Bits16, Samples::Bits16]);
        assert_eq!(samples_for(song(24), true, true), Samples::Float, "float asked for: float");

        // Head count unwraps.
        let mut h = HeadCount::default();
        assert_eq!(h.read(10), 10);
        assert_eq!(h.read(u32::MAX - 5), u32::MAX as u64 - 5);
        assert_eq!(h.read(20), (1u64 << 32) + 20, "the wrap is counted, not read as the start again");
        assert_eq!(h.read(30), (1u64 << 32) + 30);
        assert_eq!(h.read(5), 5, "a head going back but not round counts anew (a gapless join)");
        assert_eq!(h.read(1_000_000), 1_000_000);

        // Latency is what the track holds.
        let mut s = Sim::new(600, true, false);
        s.play();
        s.run(3_333);
        let t = s.track.lock();
        let latency = s.writer.held(s.now());
        assert!(latency.abs_diff(t.buffered) <= RATE as u64 / 1000, "latency {latency} frames, {} in the track", t.buffered);
        assert_eq!(t.written_bytes, (t.buffered + t.played) * 8, "float stereo: eight bytes a frame");
    }

    #[test]
    fn dead_tracks() {
        let mut s = Sim::granted(600, true, false, TRACK_US, 500_000);
        s.ring.lock().counting = true;
        s.track.lock().record = true;
        s.play();
        s.now.fetch_add(300 * MS as u64, Ordering::Relaxed);
        let last = {
            let mut t = s.track.lock();
            t.advance(RATE as u64 * 3 / 10);
            t.dead = true;
            t.last_played.unwrap()
        };
        assert!(s.writer.voice.staged.1 > 0, "the last write left frames staged");
        let wakes = s.wakes;
        s.wake();
        s.run(30);
        assert_eq!(s.reopened(), 1, "one track opened in place of the dead one");
        let t = s.track.lock();
        assert!(t.buffered > 0 && t.started, "the new one is filled and playing: {} buffered, started {}", t.buffered, t.started);
        assert_eq!(t.queued.front().copied(), Some(last + 1.0 + t.played as f32), "the new track starts just after the last frame heard");
        assert!(s.wakes - wakes < 10, "no retrying every millisecond: {} wakes", s.wakes - wakes);
        assert!(s.writer.failure.is_none());

        // Dead track that wont reopen fails the output.
        let mut s = Sim::new(600, false, false);
        s.play();
        s.run(15_000);
        {
            let mut t = s.track.lock();
            t.dead = true;
            t.refuse_open = true;
        }
        s.run(15_000);
        assert!(s.writer.failure.is_some(), "the failure is kept for the engine");
        assert_eq!(s.writer.step(s.now(), &mut s.control), None, "nothing more is due");

        // Tracks that open but take nothing fail it too, in the end.
        let mut s = Sim::new(600, false, false);
        s.play();
        s.run(15_000);
        {
            let mut t = s.track.lock();
            (t.dead, t.stays_dead) = (true, true);
        }
        s.run(15_000);
        assert!(s.writer.failure.is_some(), "the failure is kept for the engine");
        assert_eq!((s.reopened(), s.writer.step(s.now(), &mut s.control)), (MOST_REOPENS, None), "and nothing more is opened");

        // Dead shallow track reopens shallow.
        let mut s = Sim::new(600, false, false);
        s.play();
        s.run(3_000);
        s.control.shallow = true;
        s.wake();
        s.run(2_000);
        assert_eq!(s.reopened(), 1, "a small one took over");
        s.track.lock().dead = true;
        s.run(12_000);
        assert_eq!(s.reopened(), 2);
        let t = s.track.lock();
        assert_eq!((t.capacity, t.size), (track_frames(RATE, false), track_frames(RATE, true)));
        drop(t);

        // A starts-when-full track that dies while primed is a new track: the next flush primes it.
        let mut s = Sim::new(600, false, true);
        s.play();
        s.run(4_000);
        s.jump(-0.25);
        s.track.lock().dead = true;
        s.wake();
        assert_eq!(s.reopened(), 1);
        s.run(40);
        s.jump(0.25);
        s.wake();
        let flushed = s.now();
        while s.track.lock().played == 0 && s.now() - flushed < 5_000 * MS {
            s.run(5);
        }
        let silent = (s.now() - flushed) / MS;
        assert!(silent <= 60, "heard again {silent} ms after the flush");
    }

    #[test]
    fn pause_holds_the_last_of_the_music() {
        let mut s = Sim::new(1, false, true);
        s.play();
        s.run(100);
        let heard = s.track.lock().played;
        assert!(heard > 0);
        s.control.playing = false;
        s.wake();
        s.run(300);
        assert_eq!(s.track.lock().played, heard, "nothing played while paused");
        assert_eq!(s.writer.heard(s.now()), heard, "the clock stayed at the pause");
        s.play();
        s.run(1_000);
        assert_eq!(s.track.lock().played, RATE as u64, "resuming played the rest");
    }

    #[test]
    fn short_tail_after_a_seek_plays() {
        let mut s = Sim::new(30, true, false);
        s.track.lock().refuse_open = true;
        s.track.lock().threshold = RATE as u64 / 4;
        s.play();
        s.run(1_000);
        let tail = RATE as u64 / 10;
        s.ring.lock().left = tail;
        s.jump(-0.25);
        s.wake();
        s.run(500);
        assert_eq!(s.track.lock().played, tail, "the whole tail was heard");

        // The queue grows after the end: the track takes its size back.
        s.ring.lock().left = 60 * RATE as u64;
        s.wake();
        s.run(2_000);
        let t = s.track.lock();
        assert_eq!(t.size, t.capacity, "deep again");
        assert!(t.played > tail + RATE as u64, "and plays: {}", t.played);
    }

    /// Music that comes once all of it is in the track (the queue grew near its end) goes after the last
    /// of it before that has played: nothing is flushed, the track never runs dry, and takes its size back.
    #[test]
    fn music_after_the_end_follows_the_tail() {
        for starts_full in [false, true] {
            let mut s = Sim::new(8, true, starts_full);
            s.play();
            s.run(3_000);
            assert_eq!(s.writer.fill, Fill::PlayedOut, "starts_full {starts_full}: all of it is in the track");
            let (flushes, underruns) = { let t = s.track.lock(); (t.flushes, t.underruns) };
            s.ring.lock().left = 60 * RATE as u64;
            s.wake();
            s.run(15_000);
            let t = s.track.lock();
            assert_eq!((t.flushes, t.underruns), (flushes, underruns), "starts_full {starts_full}: nothing flushed, never ran dry");
            assert_eq!(t.size, t.capacity, "starts_full {starts_full}: deep again");
            assert!(t.played >= 17 * RATE as u64, "starts_full {starts_full}: played on: {} ms", t.played * 1000 / RATE as u64);
        }
    }

    /// The equalizer's screen opened or closed while the last of the music plays: the track stays as
    /// small as it goes, and a resume plays the rest of it.
    #[test]
    fn resized_at_the_end_still_plays_out() {
        for shallow in [true, false] {
            let mut s = Sim::new(8, true, true);
            s.control.shallow = !shallow;
            s.play();
            for _ in 0..1_000 {
                if s.writer.fill == Fill::PlayedOut {
                    break;
                }
                s.run(10);
            }
            assert_eq!(s.writer.fill, Fill::PlayedOut, "shallow {shallow}");
            assert!(s.track.lock().buffered > 0, "shallow {shallow}: some left to play");
            s.control.shallow = shallow;
            s.wake();
            s.control.playing = false;
            s.wake();
            s.run(200);
            s.control.playing = true;
            s.wake();
            s.run(10_000);
            assert_eq!(s.track.lock().played, 8 * RATE as u64, "shallow {shallow}: all of it heard");
        }
    }

    #[test]
    fn resume_flushes_before_playing() {
        let mut s = Sim::new(30, true, false);
        {
            let mut t = s.track.lock();
            t.record = true;
            t.ordered_across_flush = true;
        }
        s.play();
        s.run(1_000);
        s.control.playing = false;
        s.wake();
        {
            let mut t = s.track.lock();
            t.last_played = None;
            t.mix_on_play = RATE as u64 / 100;
        }
        s.jump(-0.25);
        s.control.playing = true;
        s.wake();
        assert_ne!(s.track.lock().last_played, Some(0.5), "the music before the flush was not played again");
        s.run(100);
        assert_eq!(s.track.lock().last_played, Some(-0.25), "the mixer heard the new music after resuming");
    }

    #[test]
    fn with_no_second_track_a_jump_empties_the_first() {
        let mut s = Sim::new(600, false, false);
        s.track.lock().refuse_open = true;
        s.play();
        s.run(4_000);
        s.jump(-0.25);
        s.wake();
        while s.track.lock().flushes == 0 && s.now() < 10_000 * MS {
            s.run(5);
        }
        let t = s.track.lock();
        assert_eq!(t.flushes, 1);
        assert!(t.last < 0.0, "what the track holds now is the new music");
        // As of up to 5 ms ago.
        assert!(t.played <= 240, "counted again from the flush: {}", t.played);
        assert!(s.writer.held(s.now()).abs_diff(t.buffered) <= 240, "and the clock with it");

        // Pre-Android 12 track (starts when full): audible within 60 ms of a flush, then deep again.
        let mut s = Sim::new(600, false, true);
        s.track.lock().refuse_open = true;
        s.play();
        s.run(4_000);
        s.jump(-0.25);
        s.wake();
        let flushed = s.now();
        while s.track.lock().played == 0 && s.now() - flushed < 5_000 * MS {
            s.run(5);
        }
        let silent = (s.now() - flushed) / MS;
        assert!(silent <= 60, "heard again {silent} ms after the flush");
        s.run(30_000);
        let t = s.track.lock();
        assert_eq!(t.size, t.capacity, "deep again");
        assert_eq!(t.underruns, 0, "never ran dry");

        // A starts-when-full track plays the end of the music, shorter than it.
        let mut s = Sim::new(4, false, true);
        s.track.lock().refuse_open = true;
        s.play();
        s.run(10_000);
        let t = s.track.lock();
        assert_eq!(t.played, 4 * RATE as u64, "every frame heard");
        drop(t);
        assert_eq!(s.next, None, "and then nothing more to do");
    }

    #[test]
    fn fast_skips() {
        // Regression (Galaxy S22): fast skips flush a full track whose flush the platform applies only at the
        // next mixer period; the refused writes shrank the capacity below the start threshold and the track
        // never started again.
        for round in 0..40u64 {
            let mut s = Sim::new(600, false, false);
            let mut dice = Dice(1 + round * 7919);
            let period = (10 + dice.roll(30)) * MS;
            s.period = Some(period);
            s.mix_at = s.now() + period;
            {
                let mut t = s.track.lock();
                t.threshold = RATE as u64 / 4;
                t.defers = true;
            }
            s.play();
            s.run(3_000 + dice.roll(8_000));
            let presses = 10 + dice.roll(10);
            for k in 0..presses {
                // A cached song: its first burst is ready up to 3 ms later.
                s.jump(if k % 2 == 0 { -0.25 } else { 0.25 });
                let late = dice.roll(3) * MS;
                s.next = Some(s.now() + late);
                s.run(2 + dice.roll(200));
            }
            s.run(2_000);
            let (played, capacity) = (s.track.lock().played, s.writer.voice.capacity);
            s.run(6_000);
            let t = s.track.lock();
            assert!(
                t.played >= played + 5 * RATE as u64,
                "round {round}, {presses} presses: the music plays on after them ({} ms heard in six seconds; the writer counts the track as {} ms, {} buffered, playing {})",
                (t.played - played) * 1000 / RATE as u64,
                capacity * 1000 / RATE as u64,
                t.buffered * 1000 / RATE as u64,
                t.ready,
            );
            assert_eq!(capacity, t.capacity, "round {round}: the room a flush left for a moment is not the track's size");
        }

        // End to end regression for [`fast_skips_over_full_track_keep_playing`]: equalizer and AutoMix on,
        // 12-15 skips 5-200 ms apart (every fourth after the track refilled), on a phone-like track.
        const SECS: u32 = 30;
        let ms = SECS as i64 * 1000;
        let ids: Vec<String> = (0..20).map(|k| format!("s{k}")).collect();
        let files = Arc::new(Files { dir: nori_testdir::TempDir::new("nori-android-skips"), ms });
        // One file, hard-linked under every id.
        let first = files.dir.join("s0.wav");
        std::fs::write(&first, wav(&tone(SECS, 330.0))).expect("a song on the disk");
        for id in &ids[1..] {
            std::fs::hard_link(&first, files.dir.join(format!("{id}.wav"))).expect("the song under another name");
        }
        let queue = nori_engine::SharedQueue::default();
        queue.0.lock().set(ids.iter().map(ItemKey::own).collect(), Some(0), false, 0);
        let mut app = nori_player::sim::App::new();
        app.prefs = nori_player::transitions::TransitionPrefs { auto_mix: true, keep_albums: false, ..nori_player::sim::prefs_off() };
        // Pre-measured, so the simulated app doesn't analyse on the engine thread.
        for id in &ids {
            let a = nori_player::types::TrackAnalysis { song_id: id.clone(), analysis_version: nori_player::automix::ANALYSIS_VERSION, duration_ms: ms, bpm: 120.0, bpm_confidence: 1.0, lufs: -14.0, silence_end_ms: ms, mixramp_end_ms: ms, outro_start_ms: ms - 8_000, ..Default::default() };
            app.analyses.insert(id.clone(), a);
        }
        let bands = vec![nori_player::dsp::Band { kind: nori_player::types::EqKind::Peaking, freq: 1000.0, gain_db: 6.0, q: 1.0, channel: 0 }];
        let settings = nori_engine::Settings { sound: nori_engine::Sound { bands, ..Default::default() }, auto_mix: true, ..Default::default() };
        let config = nori_engine::Config { settings, ..Default::default() };
        let phone_like = |ticks| Live { bounded: true, threshold: RATE as u64 / 4, defer: 40_000_000, ..Live::new(ticks) };
        let (engine, time, live) = on_a_phone(OnDisk(files.clone()), app, queue, config, phone_like);
        let wait = |secs: u64, done: &mut dyn FnMut() -> bool| time.until(Duration::from_secs(secs), done);
        engine.queue_changed();
        // Position polled 4x/s, as the screen does.
        engine.position_updates(Some(Duration::from_millis(250)));
        engine.play_at(0, 0);
        let mut brim = || {
            let l = live.lock();
            l.buffered() + RATE as u64 / 10 >= l.size
        };
        assert!(wait(5, &mut brim), "the track filled to the brim");
        assert!(wait(5, &mut || live.lock().played() > 0), "and playing");
        let mut dice = Dice(0x5EED);
        let presses = 12 + dice.roll(4) as usize;
        for k in 1..=presses {
            engine.go_to(k, 0);
            if k % 4 == 0 {
                wait(3, &mut brim);
            } else {
                time.run(Duration::from_millis(5 + dice.roll(195) as u64));
            }
        }
        let plays = wait(8, &mut || live.lock().played() > 2 * RATE as u64);
        let (status, l) = (engine.status(), live.lock());
        assert!(
            plays,
            "{presses} presses: music after them ({} ms heard of {} ms written since the last flush, the track playing {}; the engine {:?} on {:?} at {} ms)",
            l.played() * 1000 / RATE as u64,
            l.written.len() as u64 / 2 * 1000 / RATE as u64,
            l.since.is_some(),
            status.state,
            status.index,
            status.position_ms,
        );
        drop(l);
        assert_eq!(status.index, Some(presses), "on the song the last press asked for");
        let at = status.position_ms;
        assert!(wait(5, &mut || engine.status().position_ms >= at + 1_000), "and the place moves on from {at} ms: {:?}", engine.status());
        engine.stop();
    }

    #[test]
    fn restored_track_keeps_its_size() {
        let mut s = Sim::new(30, true, true);
        s.control.shallow = true;
        s.play();
        s.run(400);
        let (size, position) = {
            let mut t = s.track.lock();
            assert!(t.played > 0);
            // AudioTrack::restoreTrack_l, after a route change: a new server track of the whole buffer,
            // empty, the position at the frames written.
            t.played += t.buffered;
            t.buffered = 0;
            let size = t.size;
            t.size = t.capacity;
            t.ready = false;
            t.filling_up = true;
            (size, t.played)
        };
        s.run(500);
        let t = s.track.lock();
        assert!(t.played > position, "the new track plays");
        assert_eq!(t.size, size, "shallow as before");
    }

    #[test]
    fn shallow_switches() {
        let mut s = Sim::new(600, false, false);
        // Mixer: 20 ms periods, up to 8 ms late; the engine up to 30 ms late.
        s.mixed(20, 8);
        s.late = 30 * MS;
        s.play();
        s.run(15_000);
        // Equalizer opened: a small track takes over.
        s.control.shallow = true;
        s.wake();
        s.run(1_000);
        {
            let t = s.track.lock();
            assert_eq!((s.reopened(), t.capacity, t.size), (1, track_frames(RATE, false), track_frames(RATE, true)), "small, with room to grow deep again");
        }
        let (wakes, underruns) = (s.wakes, s.underruns());
        s.deepest = 0;
        s.run(60_000);
        assert_eq!(s.underruns(), underruns, "never runs dry");
        let ms = s.deepest * 1000 / RATE as u64;
        assert!(ms <= 120, "a band moved is heard {ms} ms later at most");
        let wakes = s.wakes - wakes;
        assert!(wakes <= 60 * 28, "about once per 40 ms: {wakes} wakes in a minute");
        // Closed: deep again.
        s.control.shallow = false;
        s.wake();
        assert_eq!((s.reopened(), s.track.lock().size), (1, track_frames(RATE, false)), "deep again, in place");
        s.run(15_000);
        let wakes = s.wakes;
        s.run(60_000);
        assert_eq!(s.underruns(), underruns);
        assert!(s.wakes - wakes <= 8, "back to a wake every ten seconds or so: {}", s.wakes - wakes);

        // Shallow deep switches are seamless.
        for starts_full in [false, true] {
            tuned_back_and_forth(starts_full, 6);
        }
    }

    /// Toggles shallow/deep `rounds` times under jitter: each track plays its music in order and never runs dry.
    fn tuned_back_and_forth(starts_full: bool, rounds: u32) {
        let mut s = Sim::new(900, true, starts_full);
        s.ring.lock().counting = true;
        s.track.lock().record = true;
        s.mixed(20, 8);
        s.late = 30 * MS;
        s.play();
        s.run(15_000);
        let deep = track_frames(RATE, false);
        for round in 0..rounds {
            let what = format!("starts full {starts_full}, round {round}");
            s.control.shallow = true;
            s.wake();
            s.run(1_000);
            assert_eq!((s.reopened(), s.track.lock().size), (round + 1, track_frames(RATE, true)), "{what}: a small one took over");
            s.deepest = 0;
            s.run(5_000);
            let ms = s.deepest * 1000 / RATE as u64;
            assert!(ms <= 120, "{what}: a band moved is heard {ms} ms later at most");
            s.control.shallow = false;
            s.wake();
            assert_eq!(s.track.lock().size, deep, "{what}: deep at once");
            // Every other round, tuned again before the deep buffer refills.
            s.run(if round % 2 == 0 { 20_000 } else { 3_000 });
        }
        assert_eq!(s.underruns(), 0, "starts full {starts_full}: never run dry");
        for t in s.tracks.lock().iter().map(|t| t.lock()) {
            assert_eq!(t.flushes, u32::from(t.released), "starts full {starts_full}: only emptied to be let go");
            assert_eq!(t.jumps, 0, "starts full {starts_full}: every frame, in order");
        }
    }

    /// A track that starts only full needs to be full again to play after a pause, and frames the output
    /// past it took are no longer in it (Android 11 on a MediaTek phone, #219).
    #[test]
    fn starts_full_plays_again_after_pause() {
        for latency_ms in [0, 40, 250] {
            let mut s = Sim::new(600, false, true);
            s.mixed(20, 4);
            s.track.lock().latency = (RATE as i64 * latency_ms / 1000) as u64;
            s.play();
            s.run(15_000);
            s.control.playing = false;
            s.wake();
            s.run(3_000);
            let before = s.track.lock().played;
            s.control.playing = true;
            s.wake();
            s.run(2_000);
            let heard = (s.track.lock().played - before) * 1000 / RATE as u64;
            assert!(heard >= 1_500, "{latency_ms} ms of output latency: {heard} ms heard in the two seconds after play");
        }
    }

    /// 15 s deep over Bluetooth ([`Sim::bluetooth`]), then shallow; returns the sim.
    fn tuned_over_bluetooth(says: bool) -> Sim {
        let mut s = Sim::new(900, false, false);
        s.bluetooth(200, says);
        s.late = 30 * MS;
        s.play();
        s.run(15_000);
        assert_eq!(s.track.lock().underruns, 0, "deep, Bluetooth never runs it dry");
        s.control.shallow = true;
        s.wake();
        s.run(1_500);
        {
            let t = s.track.lock();
            assert_eq!((s.reopened(), t.capacity), (1, track_frames(RATE, false)), "a small one took over, with room to grow deep again");
            assert!(t.size < t.capacity / 10, "and shallow: {} ms", t.size * 1000 / RATE as u64);
        }
        s
    }

    #[test]
    fn shallow_sizes() {
        let mut s = tuned_over_bluetooth(true);
        let bt = RATE as u64 / 5;
        let (_, capacity) = shallow_marks(RATE, bt, bt);
        assert_eq!(s.track.lock().size, capacity, "sized for the output's latency and pulls");
        let (underruns, wakes) = (s.track.lock().underruns, s.wakes);
        s.deepest = 0;
        s.run(60_000);
        let t = s.track.lock();
        assert_eq!(t.underruns, underruns, "never runs dry, its 200 ms pulled at once and all");
        assert_eq!((s.reopened(), t.size), (1, capacity), "never opened again, never grown");
        drop(t);
        let ms = s.deepest * 1000 / RATE as u64;
        assert!(ms <= 700, "a band moved reaches the output {ms} ms later at most (and its own 200 ms after that)");
        let wakes = s.wakes - wakes;
        assert!(wakes <= 60 * 12, "{wakes} wakes in a minute");
        s.control.shallow = false;
        s.wake();
        assert_eq!(s.track.lock().size, track_frames(RATE, false));
        s.run(30_000);
        assert_eq!(s.track.lock().underruns, underruns);

        // Unreported latency: sized for the latency seen while deep, then grown for the pulls it misses.
        let mut s = tuned_over_bluetooth(false);
        let size = s.track.lock().size;
        assert!(size >= shallow_marks(RATE, bt, 0).1, "at once for the latency seen");
        s.run(40_000);
        let (underruns, size) = {
            let t = s.track.lock();
            (t.underruns, t.size)
        };
        assert!(underruns <= 10, "it grew within a few underruns: {underruns}");
        s.run(60_000);
        let t = s.track.lock();
        assert!(t.underruns <= underruns + 1, "and then hardly ever ran dry");
        assert!(s.reopened() == 1 && t.size >= size, "never shrunk, never opened again");

        // Shallow marks by route.
        let f = |ms: u64| ms * RATE as u64 / 1000;
        assert_eq!(shallow_marks(RATE, 0, 0), (f(80), f(120)), "the speaker's");
        assert_eq!(shallow_marks(RATE, f(10), f(20)), (f(80), f(120)));
        let (low, capacity) = shallow_marks(RATE, f(200), f(200));
        assert_eq!(low, f(440), "the latency, a pull and a late wake");
        assert_eq!(capacity, f(550));
        let (low, capacity) = shallow_marks(RATE, f(5_000), f(5_000));
        assert_eq!(low, f(1_500), "never past the most");
        assert!(capacity < f(2_000));
    }

    /// A fake AudioTrack on the test's clock, keeping every sample since the last flush.
    struct Live {
        /// A track is open: there is none beside it.
        open: bool,
        /// The test's clock.
        ticks: Arc<TestTicks>,
        written: Vec<i16>,
        played_before: u64,
        /// Playing since, ns.
        since: Option<i64>,
        flushes: u32,
        volumes: Vec<f32>,
        /// Phone-like behaviour: bounded buffer, start threshold after a flush, and a flush right after a
        /// pause applied only after `defer` (the dropped frames take room until then).
        bounded: bool,
        size: u64,
        threshold: u64,
        defer: i64,
        playing: bool,
        filling_up: bool,
        pausing_until: Option<i64>,
        stale: u64,
    }

    impl Live {
        fn new(ticks: Arc<TestTicks>) -> Live {
            Live { open: false, ticks, written: Vec::new(), played_before: 0, since: None, flushes: 0, volumes: Vec::new(), bounded: false, size: 0, threshold: 0, defer: 0, playing: false, filling_up: false, pausing_until: None, stale: 0 }
        }

        fn played(&self) -> u64 {
            let now = self.ticks.now_ns();
            let running = self.since.map_or(0, |t| ((now - t) as i128 * RATE as i128 / 1_000_000_000) as u64);
            (self.played_before + running).min(self.written.len() as u64 / 2)
        }

        fn buffered(&self) -> u64 {
            (self.written.len() as u64 / 2).saturating_sub(self.played())
        }

        /// Applies a deferred flush once its period has passed.
        fn mixed(&mut self) {
            if self.pausing_until.is_some_and(|t| self.ticks.now_ns() >= t) {
                self.pausing_until = None;
                self.stale = 0;
            }
        }

        /// Starts the clock once playing, flushed and above the threshold.
        fn start_if_filled(&mut self) {
            self.mixed();
            if self.playing && self.since.is_none() && self.stale == 0 && (!self.filling_up || self.buffered() >= self.threshold) {
                self.filling_up = false;
                self.since = Some(self.ticks.now_ns());
            }
        }
    }

    struct LiveSink(Arc<Mutex<Live>>, Vec<f32>);

    impl Sink for LiveSink {
        fn staging(&mut self) -> &mut [f32] {
            &mut self.1
        }
        fn write(&mut self, from: usize, len: usize) -> Result<usize, i32> {
            // SAFETY: the staging memory is f32s, aligned for i16, and the writer keeps the range inside it.
            let samples = unsafe { std::slice::from_raw_parts((self.1.as_ptr() as *const u8).add(from) as *const i16, len / 2) };
            let mut l = self.0.lock();
            l.mixed();
            let take = if l.bounded { (l.size.saturating_sub(l.buffered() + l.stale) as usize * 2).min(samples.len()) } else { samples.len() };
            l.written.extend_from_slice(&samples[..take]);
            l.start_if_filled();
            Ok(take * 2)
        }
        fn play(&mut self) {
            let mut l = self.0.lock();
            l.playing = true;
            l.start_if_filled();
        }
        fn pause(&mut self) {
            let mut l = self.0.lock();
            if l.since.is_some() && l.defer > 0 {
                l.pausing_until = Some(l.ticks.now_ns() + l.defer);
            }
            l.played_before = l.played();
            l.since = None;
            l.playing = false;
        }
        fn flush(&mut self) {
            let mut l = self.0.lock();
            if l.pausing_until.is_some_and(|t| l.ticks.now_ns() < t) {
                l.stale = l.buffered();
            }
            l.written.clear();
            l.played_before = 0;
            l.flushes += 1;
            l.filling_up = l.threshold > 0;
        }
        fn set_volume(&mut self, volume: f32) {
            self.0.lock().volumes.push(volume);
        }
        fn heard(&mut self, _playing: bool) -> Option<(u64, i64, bool)> {
            let mut l = self.0.lock();
            l.start_if_filled();
            Some((l.played(), l.ticks.now_ns(), true))
        }
        fn resize(&mut self, frames: u64) -> u64 {
            frames
        }
        fn release(&mut self) {
            self.0.lock().open = false;
        }
    }

    struct LiveOpener(Arc<Mutex<Live>>);

    impl Opener for LiveOpener {
        fn open(&mut self, format: OutputFormat, samples: Samples, frames: u64) -> Result<Opened, String> {
            assert_eq!((format.rate, format.channels, samples), (RATE, 2, Samples::Bits16));
            {
                let mut l = self.0.lock();
                if std::mem::replace(&mut l.open, true) {
                    return Err("one track only".into());
                }
                l.size = frames;
                l.filling_up = l.threshold > 0;
                // A fresh AudioTrack starts at full volume, even when replacing a faded one.
                l.volumes.push(1.0);
            }
            Ok(Opened { sink: Box::new(LiveSink(self.0.clone(), vec![0.0; CHUNK_BYTES / 4])), frames, starts_full: false, samples, deep: true })
        }
    }

    /// Songs as WAV files in memory, streamed through a byte source.
    pub(super) struct Wavs(pub Vec<(String, Arc<[u8]>)>);

    impl nori_engine::ByteSource for Wavs {
        fn open(&self, url: &str, from: u64) -> Result<nori_engine::Body, nori_engine::OpenError> {
            let f = self.0.iter().find(|(id, _)| id == url).ok_or("no such song")?.1.clone();
            let len = f.len() as u64;
            assert!(from <= len);
            let mut reader = std::io::Cursor::new(f);
            reader.set_position(from);
            Ok(nori_engine::Body { start: from, len: Some(len), reader: Box::new(reader) })
        }
    }

    pub(super) struct Songs(pub Arc<Wavs>);

    impl Songs {
        /// A song's length, from its 16-bit stereo WAV, or its MP3 at 320 kbps.
        fn ms(&self, id: &str) -> i64 {
            self.0 .0.iter().find(|(i, _)| i == id).map_or(0, |(_, f)| match f.starts_with(b"RIFF") {
                true => (f.len() as i64 - 44) * 1000 / i64::from(u32::from_le_bytes(f[28..32].try_into().expect("bytes a second"))),
                false => f.len() as i64 / 40,
            })
        }

        fn hint(&self, id: &str) -> &str {
            if self.0 .0.iter().any(|(i, f)| i == id && !f.starts_with(b"RIFF")) { "mp3" } else { "wav" }
        }
    }

    impl nori_engine::Library for Songs {
        fn locate(&mut self, id_key: &ItemKey) -> Result<nori_engine::Located, String> {
            let id = id_key.id.as_str();
            Ok(nori_engine::Located { source: nori_engine::Source::Url { url: id.to_string(), bytes: self.0.clone() }, hint: Some(self.hint(id).into()), duration_ms: Some(self.ms(id)), estimated: false, from_second: None })
        }
        fn about(&self, id_key: &ItemKey) -> nori_player::transitions::WindowSong {
            let id = id_key.id.as_str();
            nori_player::transitions::WindowSong { id: ItemKey::own(id), title: id.to_string(), duration_ms: self.ms(id), ..Default::default() }
        }
    }

    fn tone(secs: u32, hz: f64) -> Vec<i16> {
        (0..secs * RATE).flat_map(|i| {
            let v = ((std::f64::consts::TAU * hz * i as f64 / RATE as f64).sin() * 12_000.0) as i16;
            [v, v / 2]
        }).collect()
    }

    pub(super) fn wav(samples: &[i16]) -> Arc<[u8]> {
        wav_at(samples, RATE)
    }

    pub(super) fn wav_at(samples: &[i16], rate: u32) -> Arc<[u8]> {
        let data = samples.len() as u32 * 2;
        let mut w = Vec::with_capacity(44 + data as usize);
        for part in [&b"RIFF"[..], &(36 + data).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &2u16.to_le_bytes()] {
            w.extend_from_slice(part);
        }
        for part in [&rate.to_le_bytes()[..], &(rate * 4).to_le_bytes(), &4u16.to_le_bytes(), &16u16.to_le_bytes(), b"data", &data.to_le_bytes()] {
            w.extend_from_slice(part);
        }
        w.extend(samples.iter().flat_map(|v| v.to_le_bytes()));
        w.into()
    }

    /// The test's clock, as the output reads it.
    pub(super) struct TestTicks(pub nori_engine::testing::Virtual);

    impl Tick for TestTicks {
        fn now_ns(&self) -> i64 {
            self.0.now_ns()
        }
    }

    /// The engine writes the track itself: nothing pulls.
    struct NoDevice;

    impl nori_engine::testing::Device for NoDevice {
        fn due_ns(&self) -> i64 {
            i64::MAX / 2
        }

        fn tick(&mut self, _: i64) -> bool {
            false
        }
    }

    /// An engine over `library` playing through a phone-like `live` track, all on the test's clock.
    fn on_a_phone(library: impl nori_engine::Library, app: nori_player::sim::App, queue: nori_engine::SharedQueue, config: nori_engine::Config, live: impl FnOnce(Arc<TestTicks>) -> Live) -> (nori_engine::Engine, Stepper<NoDevice>, Arc<Mutex<Live>>) {
        let clock = nori_engine::testing::Virtual::default();
        let ticks = Arc::new(TestTicks(clock.clone()));
        let live = Arc::new(Mutex::new(live(ticks.clone())));
        let shared = Arc::new(Shared { ticks: Ticks(ticks), ..Shared::default() });
        let output = TrackOutput::new(Box::new(LiveOpener(live.clone())), false, shared);
        let engine = nori_engine::Engine::start_on(library, app, queue, Box::new(output), None, config, clock.clone(), |_| {});
        (engine, Stepper::new(clock, Arc::new(Mutex::new(NoDevice))), live)
    }

    #[test]
    fn engine_end_to_end_samples_seek_fade() {
        let songs = [tone(3, 440.0), tone(3, 660.0)];
        let wavs = Arc::new(Wavs(vec![("a".into(), wav(&songs[0])), ("b".into(), wav(&songs[1]))]));
        let queue = nori_engine::SharedQueue::default();
        queue.0.lock().set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
        let mut app = nori_player::sim::App::new();
        app.prefs = nori_player::sim::prefs_off();
        let settings = nori_engine::Settings { fade_ms: 200, ..Default::default() };
        let config = nori_engine::Config { settings, ..Default::default() };
        let (engine, time, live) = on_a_phone(Songs(wavs), app, queue, config, Live::new);
        let wait = |secs: u64, done: &mut dyn FnMut() -> bool| time.until(Duration::from_secs(secs), done);
        engine.queue_changed();
        engine.play_at(0, 0);

        assert!(wait(5, &mut || live.lock().played() > RATE as u64 / 2), "it plays");
        {
            let l = live.lock();
            assert!(l.written.len() >= songs[0].len(), "the whole of a short song went into the track at once");
            assert!(l.written[..songs[0].len()] == songs[0][..], "sample for sample, the song's own");
        }
        assert_eq!(engine.status().state, nori_engine::State::Playing, "the ring ran empty, the track did not: still playing");

        // Seek to song 2 at 1 s: the track holds only the new music.
        engine.play_at(1, 1_000);
        assert!(
            wait(5, &mut || {
                let l = live.lock();
                l.flushes == 1 && l.written.len() > RATE as usize
            }),
            "the jump empties the track"
        );
        {
            let l = live.lock();
            let from = RATE as usize * 2;
            // It fades in over the first 5 ms.
            let faded = RATE as usize / 200 * 2;
            assert!(l.written[faded..RATE as usize] == songs[1][from + faded..from + RATE as usize], "the new music from where it was asked");
            assert!(l.written[..faded].iter().zip(&songs[1][from..]).all(|(w, s)| w.unsigned_abs() <= s.unsigned_abs() + 1), "up from silence");
        }
        assert!(wait(5, &mut || engine.status().position_ms >= 1_200), "and the playhead follows the track's clock");
        let at = engine.status().position_ms;
        assert!(at < 2_500, "a second and a bit into the song, not further: {at}");

        // Pause fades the track volume, then pauses.
        live.lock().volumes.clear();
        engine.pause();
        assert!(wait(5, &mut || live.lock().since.is_none()), "paused");
        let l = live.lock();
        assert!(l.volumes.len() >= 2, "the fade out ran in steps: {:?}", l.volumes);
        assert!(l.volumes.windows(2).all(|w| w[1] <= w[0]), "only ever down: {:?}", l.volumes);
        assert_eq!(l.volumes.last(), Some(&0.0));
        drop(l);

        // Ended only once the track played its last frame.
        engine.play();
        assert!(wait(6, &mut || engine.status().state == nori_engine::State::Ended), "the queue ends");
        let l = live.lock();
        assert!(l.played() + RATE as u64 / 10 >= l.written.len() as u64 / 2, "{} of {} frames heard at the end", l.played(), l.written.len() / 2);
        drop(l);
        engine.stop();
    }

    /// Add to queue early and late in the last song: the new one reaches the AudioTrack while that still plays.
    #[test]
    fn extending_the_queue_fills_the_track_before_it_runs_dry() {
        let (a, b) = (tone(4, 440.0), tone(3, 660.0));
        let wavs = Arc::new(Wavs(vec![("a".into(), wav(&a)), ("b".into(), wav(&b))]));
        for at_ms in [3_500, 1_500] {
            let queue = nori_engine::SharedQueue::default();
            queue.0.lock().set(vec![ItemKey::own("a")], Some(0), false, 0);
            let mut app = nori_player::sim::App::new();
            app.prefs = nori_player::sim::prefs_off();
            let (engine, time, live) = on_a_phone(Songs(wavs.clone()), app, queue.clone(), nori_engine::Config::default(), Live::new);
            engine.queue_changed();
            engine.play_at(0, 0);
            assert!(time.until(Duration::from_secs(5), || live.lock().since.is_some()));
            time.run(Duration::from_millis(at_ms));
            assert_eq!(live.lock().written.len(), a.len());

            queue.0.lock().insert(1, vec![ItemKey::own("b")], nori_player::playlist::Hand::Last);
            engine.queue_changed();
            time.run(Duration::from_millis(3_750 - at_ms));
            {
                let l = live.lock();
                assert!(l.played() * 2 < a.len() as u64);
                assert!(l.written.get(a.len()..).is_some_and(|tail| tail.starts_with(&b[..1024])), "added at {at_ms} ms: the next song is already buffered");
            }
            let sleeps = time.clock.sleeps();
            time.run(Duration::from_secs(3));
            // The next song coming up is said on time.
            assert!(time.clock.sleeps() <= sleeps + 2, "asleep through the new tail: {:?}", &time.clock.naps()[sleeps as usize - 1..]);
            assert!(time.until(Duration::from_secs(3), || engine.status().state == nori_engine::State::Ended));
            assert_eq!(live.lock().played() * 2, (a.len() + b.len()) as u64);
            engine.stop();
        }
    }

    /// Paused and played again at once: it plays on.
    #[test]
    fn paused_and_played_at_once_plays_on() {
        let wavs = Arc::new(Wavs(vec![("a".into(), wav(&tone(60, 440.0)))]));
        let queue = nori_engine::SharedQueue::default();
        queue.0.lock().set(vec![ItemKey::own("a")], Some(0), false, 0);
        let mut app = nori_player::sim::App::new();
        app.prefs = nori_player::sim::prefs_off();
        let (engine, time, live) = on_a_phone(Songs(wavs), app, queue, nori_engine::Config::default(), Live::new);
        let wait = |secs: u64, done: &mut dyn FnMut() -> bool| time.until(Duration::from_secs(secs), done);
        engine.queue_changed();
        engine.play_at(0, 0);
        assert!(wait(5, &mut || live.lock().played() > 3 * RATE as u64), "it plays");
        engine.pause_now();
        engine.play();
        let played = live.lock().played();
        time.run(Duration::from_secs(30));
        let heard = live.lock().played() - played;
        assert!(heard >= 29 * RATE as u64, "thirty seconds on, {} ms heard", heard * 1000 / RATE as u64);
        engine.stop();
    }

    /// Played again after a pause, the track plays on at full volume: shallow or deep, faded or not,
    /// played again during the fade or after it.
    #[test]
    fn heard_again_after_pause() {
        for shallow in [false, true] {
            for fade_ms in [0, 300] {
                for wait_ms in [100, 3_000, 6 * 60_000] {
                    let wavs = Arc::new(Wavs(vec![("a".into(), wav(&tone(60, 440.0)))]));
                    let queue = nori_engine::SharedQueue::default();
                    queue.0.lock().set(vec![ItemKey::own("a")], Some(0), false, 0);
                    let mut app = nori_player::sim::App::new();
                    app.prefs = nori_player::sim::prefs_off();
                    let config = nori_engine::Config { settings: nori_engine::Settings { fade_ms, ..Default::default() }, ..Default::default() };
                    let (engine, time, live) = on_a_phone(Songs(wavs), app, queue, config, Live::new);
                    let wait = |secs: u64, done: &mut dyn FnMut() -> bool| time.until(Duration::from_secs(secs), done);
                    engine.set_shallow(shallow);
                    engine.queue_changed();
                    engine.play_at(0, 0);
                    assert!(wait(5, &mut || live.lock().played() > 3 * RATE as u64), "it plays");
                    engine.pause();
                    time.run(Duration::from_millis(wait_ms));
                    engine.play();
                    time.run(Duration::from_secs(1));
                    let played = live.lock().played();
                    time.run(Duration::from_secs(5));
                    let l = live.lock();
                    let what = format!("shallow {shallow}, fade {fade_ms} ms, played again after {wait_ms} ms");
                    assert!(l.played() - played >= 4 * RATE as u64, "{what}: {} ms heard in five seconds", (l.played() - played) * 1000 / RATE as u64);
                    assert_eq!(l.volumes.last(), Some(&1.0), "{what}: resumed at full volume");
                    drop(l);
                    engine.stop();
                }
            }
        }
    }

    /// The seek bar through an AutoMix with the player screen open: the screen asks for no periodic
    /// positions, runs the last reading on for at most two seconds and asks for a fresh one once it is a
    /// second old (`shown_ms`). The place it shows moves on all through the mix, to the next song.
    #[test]
    fn bar_moves_through_a_mix() {
        // Unmeasured (a blind fade), and measured at the same tempo and at another (stretched).
        for bpm in [None, Some((120.0, 120.0)), Some((120.0, 126.0))] {
            bar_through_a_mix(bpm);
        }
    }

    fn bar_through_a_mix(bpm: Option<(f64, f64)>) {
        let songs = [tone(30, 440.0), tone(30, 660.0)];
        let wavs = Arc::new(Wavs(vec![("a".into(), wav(&songs[0])), ("b".into(), wav(&songs[1]))]));
        let queue = nori_engine::SharedQueue::default();
        queue.0.lock().set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, 0);
        let mut app = nori_player::sim::App::new();
        app.prefs = nori_player::transitions::TransitionPrefs { auto_mix: true, auto_mix_max_s: 12, ..nori_player::sim::prefs_off() };
        // Measured only as given: measuring ahead on the engine's thread would measure the songs whose
        // loaders happened to finish first (the app's measurer, not the engine, measures ahead).
        app.measure_ahead = false;
        let measured = |id: &str, bpm: f64| nori_player::types::TrackAnalysis {
            song_id: id.into(),
            analysis_version: nori_player::automix::ANALYSIS_VERSION,
            duration_ms: 30_000,
            bpm,
            bpm_confidence: 1.0,
            beat_offset_ms: 250.0,
            stability: 1.0,
            downbeat_confidence: 1.0,
            lufs: -14.0,
            silence_end_ms: 30_000,
            mixramp_end_ms: 30_000,
            intro_end_ms: 250,
            outro_start_ms: 14_000,
            outro_bpm: bpm,
            outro_bpm_confidence: 1.0,
            outro_beat_offset_ms: 250.0,
            outro_stability: 1.0,
            intro_bpm: bpm,
            intro_bpm_confidence: 1.0,
            intro_beat_offset_ms: 250.0,
            intro_stability: 1.0,
            ..Default::default()
        };
        if let Some((a, b)) = bpm {
            app.analyses.insert("a".into(), measured("a", a));
            app.analyses.insert("b".into(), measured("b", b));
        }
        let config = nori_engine::Config { settings: nori_engine::Settings { auto_mix: true, ..Default::default() }, ..Default::default() };
        let (engine, time, _) = on_a_phone(Songs(wavs), app, queue, config, Live::new);
        engine.queue_changed();
        engine.play_at(0, 0);
        let now = || time.clock.now_ns() / 1_000_000;
        let (mut last_at, mut read_at, mut reading, mut pace) = (None, 0i64, 0i64, 1.0f32);
        let mut shown: Vec<(i64, i64)> = Vec::new();
        let mut mixed = false;
        while now() < 60_000 {
            time.run(Duration::from_millis(16));
            let t = now();
            if t - read_at >= nori_player::heard::LOOK_AFTER_MS {
                engine.look();
                time.clock.settle();
            }
            let s = engine.status();
            if s.index == Some(1) {
                break;
            }
            if Some(s.at) != last_at {
                last_at = Some(s.at);
                (read_at, reading, pace) = (t, s.position_ms, s.pace);
            }
            mixed |= s.mixing;
            if mixed {
                shown.push((t, nori_player::heard::screen_place(reading, t - read_at, pace, true).0));
            }
        }
        assert_eq!(engine.status().index, Some(1), "{bpm:?}: the mix reached the next queue entry");
        assert!(shown.len() > 100, "{bpm:?}: a mix was heard: {} places", shown.len());
        assert!(shown.last().unwrap().0 - shown[0].0 >= 2_000, "{bpm:?}: a full two-second interval to check");
        for (k, &(t0, p0)) in shown.iter().enumerate() {
            let Some(&(t1, p1)) = shown[k..].iter().find(|&&(t, _)| t >= t0 + 2_000) else { break };
            assert!(p1 - p0 >= 1_500, "{bpm:?}: the bar moved {} ms from {t0} to {t1} ms of the clock (at {p0} ms in a)", p1 - p0);
        }
        engine.stop();
    }

    /// Songs as WAV files on disk.
    struct Files {
        dir: nori_testdir::TempDir,
        ms: i64,
    }

    struct OnDisk(Arc<Files>);

    impl nori_engine::Library for OnDisk {
        fn locate(&mut self, id_key: &ItemKey) -> Result<nori_engine::Located, String> {
            let id = id_key.id.as_str();
            Ok(nori_engine::Located { source: nori_engine::Source::File(vec![self.0.dir.join(format!("{id}.wav"))]), hint: Some("wav".into()), duration_ms: Some(self.0.ms), estimated: false, from_second: None })
        }
        fn about(&self, id_key: &ItemKey) -> nori_player::transitions::WindowSong {
            let id = id_key.id.as_str();
            nori_player::transitions::WindowSong { id: ItemKey::own(id), title: id.to_string(), duration_ms: self.0.ms, ..Default::default() }
        }
    }

}

#[cfg(test)]
mod air;
#[cfg(test)]
mod chip;
#[cfg(test)]
mod whole;
