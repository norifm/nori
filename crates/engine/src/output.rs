//! The sound card side. A platform implements [`AudioOutput`] and calls [`Feed::pull`] from the device
//! thread. The feed reads a lock-free ring of float samples (device rate and channels) that the engine
//! fills in bursts: pulling never blocks, allocates or locks. [`RingTrack`] converts the chain's audio
//! into the ring, resampling only when the device will not take the stream's rate, and maps ring frames
//! back to song time for the playhead.

use nori_player::key::ItemKey;
use std::cell::UnsafeCell;
use std::collections::VecDeque;
use std::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::Thread;

pub use nori_player::outputs::OutputKind;

use nori_player::automix::resample::{Resampler, Tables};
use nori_player::burst::{BUFFER_US, LOW_US};
use nori_player::pcm::{Encoding, Fold, Format};
use nori_player::pipeline::{Remake, Track};

/// What a device plays: float samples, interleaved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputFormat {
    pub rate: u32,
    pub channels: usize,
    /// Bit-perfect output: the song's own bits per sample, for a device that can take them. 0 otherwise.
    pub bits: u32,
}

/// The device the music goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub kind: OutputKind,
    pub name: String,
}

/// Told the new device whenever it changes (from any thread).
pub type DeviceWatch = Box<dyn Fn(Device) + Send + Sync>;

/// A sound card, or anything that takes music like one (a file). Called only on the engine's thread;
/// the device thread only calls [`Feed::pull`].
pub trait AudioOutput: Send {
    /// Picks a named device (None for the system default) for the next open. Returns true if the
    /// choice changed, leaving the current stream intact until the engine records its place and closes it.
    fn select_output(&mut self, _device: Option<&str>) -> bool {
        false
    }
    /// Registers `changed`, told the device now and whenever the system moves the music (headphones,
    /// Bluetooth), so each device can have its own sound. Optional.
    fn watch(&mut self, _changed: DeviceWatch) {}
    /// Picks the device format closest to `want`. Nothing plays yet.
    fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String>;
    /// The device pulls from `feed` from now on; it starts paused.
    fn start(&mut self, feed: Feed) -> Result<(), String>;
    /// Stops pulling; the device may sleep.
    fn pause(&mut self);
    fn resume(&mut self);
    /// How long a sample pulled now takes to be heard, µs.
    fn latency_us(&self) -> u64;
    /// Expected time from the first resume to hearing its first sample, µs,
    /// if the route can tell before playback. Excludes music queued ahead.
    fn start_latency_us(&self) -> u64 {
        0
    }
    /// The next resume follows a host. The engine can correct the first burst
    /// once the device has reported a presentation timestamp.
    fn prepare_guest_start(&mut self) {}
    /// How long before its first sample is to be heard a resume wants to come, µs, for an output that can
    /// be told that moment ([`AudioOutput::start_at`]); 0: it starts as soon as it can.
    fn start_lead_us(&self) -> i64 {
        0
    }
    /// The first sample after the next resume is to be heard `in_us` from now.
    fn start_at(&mut self, _in_us: i64) {}
    /// Whether the device can tell when a sample is heard: a start with a moment to keep waits until it
    /// can, where a device just opened reads its own clock wrong for a moment.
    fn keeps_time(&self) -> bool {
        true
    }
    /// Of [`AudioOutput::latency_us`], what the device has mixed already and sends on to the ear (a
    /// Bluetooth link's): a sound change comes no sooner for dropping it.
    fn mixed_us(&self) -> u64 {
        0
    }
    /// Whether the device takes float ([`Feed::pull`]) rather than 16-bit ([`Feed::pull_i16`]). With
    /// high quality output, songs are then decoded and carried in float.
    fn takes_float(&mut self) -> bool {
        false
    }
    /// The device as opened pulls only 16-bit samples ([`Feed::pull_i16`]) and runs the fades itself
    /// ([`AudioOutput::fades`]): the ring then holds 16-bit samples, half the memory, never converted.
    fn takes_short(&self) -> bool {
        false
    }
    /// High quality output switched: a device opening in either format opens in float from its next
    /// opening only while on (the engine reopens it at the next song).
    fn float(&mut self, _on: bool) {}
    /// The ring's music was dropped (seek, jump) or made again from before what the device took (a sound
    /// change): an output with a buffer of seconds drops its own too and gives back what it did not play
    /// ([`Feed::rewind`]); [`Feed::flushed`] marks where the new music starts.
    fn flush(&mut self) {}
    /// The device fades itself ([`AudioOutput::ramp`]), on its volume, where a fade is heard at once: an
    /// output holding seconds. Otherwise the ring's pulls run fades, heard the device's latency later.
    fn fades(&self) -> bool {
        false
    }
    /// Fades from `from` (or where it is) to `target` over `ms`, where [`AudioOutput::fades`].
    fn ramp(&mut self, _from: Option<f32>, _target: f32, _ms: i64) {}
    /// The device still holds unplayed music taken from the ring.
    fn holding(&self) -> bool {
        false
    }
    /// The device pulls in bursts of seconds: the engine sleeps until the pull that crosses the low
    /// mark wakes it, with no timer.
    fn bursts(&self) -> bool {
        false
    }
    /// Hold only a fraction of a second (a sound page tuned), so a sound change is heard soon without the
    /// device dropping what it holds, or the deep buffer again. Also told before starting.
    fn shallow(&mut self, _on: bool) {}
    /// A recoverable output warning, collected on the engine thread for the playback log.
    fn take_warning(&mut self) -> Option<String> {
        None
    }
    /// The device stopped and could not reopen (a dead sound server); the engine checks after
    /// [`Feed::wake_engine`], stops, reports it and releases the output.
    fn failed(&mut self) -> Option<String> {
        None
    }
    /// The device takes a new format in its stream, after what it holds of the last (a deep cast sink):
    /// opening for another format waits only for the ring to be taken, not for the device to play it, and
    /// the place heard counts what it still plays of the stream before.
    fn takes_formats(&self) -> bool {
        false
    }
    /// Said before closing for a new format the device takes in its stream: the next opening goes on
    /// after what it holds. Any other closing lets that go.
    fn goes_on(&mut self) {}
    /// What the device holds at most beyond the ring, µs: the input kept to make a sound change again
    /// reaches back that far.
    fn depth_us(&self) -> i64 {
        0
    }
    /// How far a device can give back unplayed frames with [`Feed::rewind`], in µs. A device
    /// that keeps the unchanged part in its own buffer needs no history here.
    fn rewind_us(&self) -> u64 {
        0
    }
    /// The engine wrote music into the ring this turn (at its end): a device waiting for music takes it.
    fn wrote(&mut self) {}
    /// Whether the device is told where each song starts ([`AudioOutput::song_at`]).
    fn marks_songs(&self) -> bool {
        false
    }
    /// Song `id` starts at ring frame `frame` (frames written since the ring was made), `at_ms` into it;
    /// told before that frame is in the ring. A flush drops the marks at or past the frames it replaces.
    fn song_at(&mut self, _frame: u64, _id: &ItemKey, _at_ms: i64) {}
    /// Song `id` is loaded, `at_ms` into it, and nothing plays yet (a cast picked while paused): a
    /// device that shows songs shows it now.
    fn shows(&mut self, _id: &ItemKey, _at_ms: i64) {}
    fn close(&mut self);
}

/// Ring fill at which the engine is woken: a little under the burst's low mark, so the burst's own
/// count (which includes the device) agrees it is time.
pub const WAKE_LOW_US: i64 = LOW_US - 250_000;
/// Reserve after trimming a guest's late start, whether primed or blended in.
pub(crate) const READY_US: i64 = 100_000;
/// A device holding more than this takes too long to play out for a new ending or sound to wait: it
/// drops what it holds and the change starts where it is.
const HELD_US: i64 = 250_000;
/// How far before the device's play head such a change starts: what its clock reading may be ahead
/// of it. The device gives back exactly what it did not play ([`Feed::rewind`]).
const REWIND_EARLY_US: i64 = 100_000;

/// Music written this much faster or slower than the pace said moves the place in a jump
/// ([`RingTrack::leaves`]).
const RUSH: f64 = 0.5;
/// Ring room beyond the deep buffer: resampler rounding and a device's first pull.
const SLACK_US: i64 = 2_000_000;
/// A flush reaches the device ([`AudioOutput::flush`]) once this much new music is in the ring, or at
/// the turn's end: told at once, a deep device found the ring empty and waited a tick (a phone's track
/// waits for a quarter second of music before starting).
const TELL_FLUSH_US: i64 = 300_000;

/// A sample as the ring holds it or a device takes it.
trait Slot: Copy + Default {
    fn of(v: f32) -> Self;
    fn of_short(v: i16) -> Self;
    fn float(self) -> f32;
    /// Between equal types, as it is.
    fn to<S: Slot>(self) -> S;
}

impl Slot for f32 {
    fn of(v: f32) -> f32 {
        v
    }
    fn of_short(v: i16) -> f32 {
        v as f32 / 32768.0
    }
    fn float(self) -> f32 {
        self
    }
    fn to<S: Slot>(self) -> S {
        S::of(self)
    }
}

impl Slot for i16 {
    fn of(v: f32) -> i16 {
        (v * 32768.0).round().clamp(-32768.0, 32767.0) as i16
    }
    fn of_short(v: i16) -> i16 {
        v
    }
    fn float(self) -> f32 {
        f32::of_short(self)
    }
    fn to<S: Slot>(self) -> S {
        S::of_short(self)
    }
}

/// The ring's samples, interleaved.
enum Slots {
    Float(Box<[UnsafeCell<f32>]>),
    /// [`AudioOutput::takes_short`].
    Short(Box<[UnsafeCell<i16>]>),
}

fn cells<T: Slot>(n: usize) -> Box<[UnsafeCell<T>]> {
    (0..n).map(|_| UnsafeCell::new(T::default())).collect()
}

/// Cells to read.
///
/// # Safety
/// Nothing may write them while the slice lives (see [`Ring`]).
unsafe fn shared<T>(cells: &[UnsafeCell<T>]) -> &[T] {
    // SAFETY: `UnsafeCell<T>` is a `T`; no writer is the caller's promise.
    unsafe { std::slice::from_raw_parts(UnsafeCell::raw_get(cells.as_ptr()), cells.len()) }
}

/// Cells to write.
///
/// # Safety
/// Nothing else may read or write them while the slice lives (see [`Ring`]).
#[allow(clippy::mut_from_ref)]
unsafe fn unique<T>(cells: &[UnsafeCell<T>]) -> &mut [T] {
    // SAFETY: `UnsafeCell<T>` is a `T`; exclusive use is the caller's promise.
    unsafe { std::slice::from_raw_parts_mut(UnsafeCell::raw_get(cells.as_ptr()), cells.len()) }
}

/// Shared by the engine thread (sole writer) and the device thread (sole reader). The writer writes only
/// slots past `write`, and stores it after; the reader reads only slots before it. Where a pull under way
/// may still read slots the writer is about to reuse (a flush, or music made again from before what the
/// device took), the writer first waits for that pull to end ([`Ring::quiet`]).
pub(crate) struct Ring {
    slots: Slots,
    frames: u64,
    channels: usize,
    rate: u32,
    bits: u32,
    /// Frames written and read since creation. `write` goes back when music not yet taken is replaced.
    write: AtomicU64,
    read: AtomicU64,
    /// The furthest frame the reader's pull may take, stored before it looks at `write`: music before
    /// it may be in the device already, music after it can still be replaced.
    limit: AtomicU64,
    /// Flush: frames before this are dropped; a pull finding it moved says so ([`Feed::flushed`]).
    discard: AtomicU64,
    flushes: AtomicU64,
    /// The engine sleeps until the ring falls to `low` frames; the reader wakes it once.
    waiting: AtomicBool,
    low: AtomicU64,
    engine: Thread,
    /// A fade run per sample by the reader: from (NaN: current), to, length, and a generation bumped
    /// per request.
    gain_from: AtomicU32,
    gain_target: AtomicU32,
    ramp_frames: AtomicU32,
    ramp_gen: AtomicU32,
    /// The music is over: running dry is not an underrun.
    ended: AtomicBool,
    underruns: AtomicU64,
    /// A pull is reading slots.
    pulling: AtomicBool,
    /// Frames pulls handed to the device: unlike `read`, never moved by a flush's discard.
    taken: AtomicU64,
    /// The earliest ring frame a flush made again since a pull last looked (`u64::MAX`: none), and
    /// whether one dropped everything taken (a seek): [`Feed::kept`].
    cut_from: AtomicU64,
    dropped: AtomicBool,
}

// SAFETY: the slots are the only unsynchronised state; the writer and the reader never touch the same
// slot at once (see `Ring`), every other field is atomic.
unsafe impl Sync for Ring {}

impl Ring {
    fn new(format: OutputFormat, engine: Thread, rewind_us: u64, short: bool) -> Ring {
        // A whole burst can arrive while the device still holds the previous one.
        let frames = format.rate as u64 * ((BUFFER_US + SLACK_US) as u64 + rewind_us) / 1_000_000;
        let n = frames as usize * format.channels;
        let slots = if short { Slots::Short(cells(n)) } else { Slots::Float(cells(n)) };
        Ring {
            slots,
            frames,
            channels: format.channels,
            rate: format.rate,
            bits: format.bits,
            write: AtomicU64::new(0),
            read: AtomicU64::new(0),
            limit: AtomicU64::new(0),
            discard: AtomicU64::new(0),
            flushes: AtomicU64::new(0),
            waiting: AtomicBool::new(false),
            low: AtomicU64::new(0),
            engine,
            gain_from: AtomicU32::new(f32::NAN.to_bits()),
            gain_target: AtomicU32::new(1f32.to_bits()),
            ramp_frames: AtomicU32::new(0),
            ramp_gen: AtomicU32::new(0),
            ended: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
            pulling: AtomicBool::new(false),
            taken: AtomicU64::new(0),
            cut_from: AtomicU64::new(u64::MAX),
            dropped: AtomicBool::new(false),
        }
    }

    /// After `write` or `discard` moved back: waits out a pull that read them before, which may still be
    /// reading slots the writer is about to reuse. A pull is a copy of moments, and rarely under way.
    fn quiet(&self) {
        // Pairs with the fence in `Feed::pull_as`: either that pull sees the new marks, or this sees it.
        fence(Ordering::SeqCst);
        while self.pulling.load(Ordering::Acquire) {
            std::hint::spin_loop();
        }
    }

    /// The reader's position, after any flush.
    fn read_at(&self) -> u64 {
        self.read.load(Ordering::Acquire).max(self.discard.load(Ordering::Acquire))
    }

    /// Frames written and not yet read.
    fn filled(&self) -> u64 {
        self.write.load(Ordering::Acquire).saturating_sub(self.read_at())
    }

    /// Frames written the reader may still take, for the writer: from where it reads, or after music was
    /// made again from before that, from as far back as it may be taken back to ([`Feed::rewind`]). A
    /// device holding more than the ring would otherwise leave the writer room to overrun it.
    fn unread(&self) -> u64 {
        let w = self.write.load(Ordering::Acquire);
        let read = self.read_at();
        let from = if w < read { self.discard.load(Ordering::Acquire) } else { read };
        w.saturating_sub(from)
    }

    fn ramp(&self, from: Option<f32>, target: f32, ms: i64) {
        self.gain_from.store(from.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
        self.gain_target.store(target.to_bits(), Ordering::Relaxed);
        self.ramp_frames.store((ms.max(0) as u64 * self.rate as u64 / 1000) as u32, Ordering::Relaxed);
        self.ramp_gen.fetch_add(1, Ordering::Release);
    }
}

/// The device thread's end of the ring.
pub struct Feed {
    ring: Arc<Ring>,
    gain: f32,
    target: f32,
    step: f32,
    gen: u32,
    /// The fade is one down to silence: the music after its bottom waits there for what replaces it (a
    /// switch, a pause), so a device pulling ahead of the engine's clock takes no silence meanwhile.
    rests: bool,
    /// The last flush seen, and whether one happened since [`Feed::flushed`] was asked.
    seen: u64,
    flushed: bool,
    /// What the flushes seen since [`Feed::kept`] was asked kept of the music taken.
    kept: Kept,
}

/// What flushes kept of the music a device took ([`Feed::kept`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// No flush since last asked.
    Unflushed,
    /// Everything taken was dropped (a seek, a jump): the new music starts the stream again.
    Nothing,
    /// Music was made again from this ring frame on: what was taken before it stands.
    Before(u64),
}

impl Feed {
    fn new(ring: Arc<Ring>) -> Feed {
        Feed { ring, gain: 1.0, target: 1.0, step: 0.0, gen: 0, rests: false, seen: 0, flushed: false, kept: Kept::Unflushed }
    }

    /// What the flushes since last asked kept of what the device took: a device that keeps its own
    /// buffer drops only what follows ([`Kept::Before`]) and pulls on from there ([`Feed::rewind_to`]).
    pub fn kept(&mut self) -> Kept {
        std::mem::replace(&mut self.kept, Kept::Unflushed)
    }

    /// The ring frame the next pull starts at.
    pub fn position(&self) -> u64 {
        self.ring.read_at()
    }

    /// Pulls on from ring frame `frame`, back from where the pulls got to (never before what the last
    /// flush kept for the device).
    pub fn rewind_to(&mut self, frame: u64) {
        let r = &*self.ring;
        r.read.store(frame.max(r.discard.load(Ordering::Acquire)).min(r.read_at()), Ordering::Release);
    }

    /// Whether a pull found a flush since last asked: the last pull's frames are new music, and what the
    /// device held before should go. A pull never mixes the two.
    pub fn flushed(&mut self) -> bool {
        std::mem::take(&mut self.flushed)
    }

    pub fn format(&self) -> OutputFormat {
        OutputFormat { rate: self.ring.rate, channels: self.ring.channels, bits: self.ring.bits }
    }

    /// Fills `out` (interleaved) with music, then silence. Returns the frames of music. Lock- and
    /// allocation-free, for a real-time thread.
    pub fn pull(&mut self, out: &mut [f32]) -> usize {
        self.pull_as(out)
    }

    /// [`Feed::pull`] into 16-bit samples, for a device that takes nothing else.
    pub fn pull_i16(&mut self, out: &mut [i16]) -> usize {
        self.pull_as(out)
    }

    fn pull_as<S: Slot>(&mut self, out: &mut [S]) -> usize {
        let ring = self.ring.clone();
        let r = &*ring;
        let ch = r.channels;
        let want = (out.len() / ch) as u64;
        r.pulling.store(true, Ordering::Relaxed);
        fence(Ordering::SeqCst);
        // Said before `write` is read: the engine replaces nothing this pull may take ([`RingTrack::freeze`]).
        let limit = r.read.load(Ordering::Acquire).max(r.discard.load(Ordering::Acquire)) + want;
        r.limit.store(limit, Ordering::SeqCst);
        let w = r.write.load(Ordering::SeqCst);
        // Read after `write`, so music written after a flush comes with the flush.
        let flushes = r.flushes.load(Ordering::Acquire);
        if flushes != self.seen {
            self.seen = flushes;
            self.flushed = true;
            self.rests = false;
            let (dropped, cut) = (r.dropped.swap(false, Ordering::AcqRel), r.cut_from.swap(u64::MAX, Ordering::AcqRel));
            self.kept = match (self.kept, dropped, cut) {
                (_, true, _) | (Kept::Nothing, _, _) => Kept::Nothing,
                (Kept::Before(a), false, b) => Kept::Before(a.min(b)),
                // Seen with the flush before it.
                (Kept::Unflushed, false, u64::MAX) => self.kept,
                (Kept::Unflushed, false, b) => Kept::Before(b),
            };
        }
        let discard = r.discard.load(Ordering::Acquire);
        let at = r.read.load(Ordering::Acquire).max(discard);
        let n = w.saturating_sub(at).min(limit.saturating_sub(at));
        let gen = r.ramp_gen.load(Ordering::Acquire);
        if gen != self.gen {
            self.gen = gen;
            let from = f32::from_bits(r.gain_from.load(Ordering::Relaxed));
            if !from.is_nan() {
                self.gain = from;
            }
            self.target = f32::from_bits(r.gain_target.load(Ordering::Relaxed));
            let frames = r.ramp_frames.load(Ordering::Relaxed);
            self.step = if frames == 0 { self.target - self.gain } else { (self.target - self.gain) / frames as f32 };
            self.rests = self.target == 0.0 && frames > 0;
        }
        // Before `write`, which the writer goes behind only once no pull is under way.
        let (n, resting) = match &ring.slots {
            Slots::Float(c) => self.give(c, at, n, out),
            Slots::Short(c) => self.give(c, at, n, out),
        };
        out[n as usize * ch..].fill(S::default());
        r.read.store(at + n, Ordering::Release);
        r.limit.store(at + n, Ordering::Release);
        r.taken.fetch_add(n, Ordering::Release);
        r.pulling.store(false, Ordering::Release);
        // A seek discards the old audio. As at startup, playback can run dry only
        // after the first frames of the new stream have been written.
        if n < want && !resting && !r.ended.load(Ordering::Relaxed) && w > discard {
            r.underruns.fetch_add(1, Ordering::Relaxed);
        }
        // At the low mark: wake the engine for the next burst, once. `waiting` is read first so `low` is the value stored before it.
        if r.waiting.load(Ordering::Acquire) && w.saturating_sub(at + n) <= r.low.load(Ordering::Relaxed) && r.waiting.swap(false, Ordering::AcqRel) {
            r.engine.unpark();
        }
        n as usize
    }

    /// Frames `at..at + n` of the ring's `cells` at the fade's level into `out`: the frames given, and whether
    /// a fade down rests there.
    fn give<T: Slot, S: Slot>(&mut self, cells: &[UnsafeCell<T>], at: u64, n: u64, out: &mut [S]) -> (u64, bool) {
        let (ch, frames) = (self.ring.channels, self.ring.frames);
        let slot = |f: u64| (f % frames) as usize * ch;
        let mut i = 0;
        // A fade, frame by frame.
        while i < n && self.gain != self.target {
            self.gain += self.step;
            if (self.step > 0.0 && self.gain > self.target) || (self.step < 0.0 && self.gain < self.target) || self.step == 0.0 {
                self.gain = self.target;
            }
            // SAFETY: the caller's frames, before `write`, with the pull said to be under way.
            let frame = unsafe { shared(&cells[slot(at + i)..][..ch]) };
            for (o, &v) in out[i as usize * ch..].iter_mut().zip(frame) {
                *o = S::of(v.float() * self.gain);
            }
            i += 1;
        }
        let resting = self.rests && self.gain == 0.0;
        let n = if resting { i } else { n };
        // Then at one level, up to the ring's end and from its start.
        let g = self.gain;
        while i < n {
            let o = i as usize * ch;
            let run = (n - i).min(frames - (at + i) % frames) as usize * ch;
            // SAFETY: as above.
            let music = unsafe { shared(&cells[slot(at + i)..][..run]) };
            let out = out[o..o + run].iter_mut().zip(music);
            if g == 1.0 {
                out.for_each(|(o, &m)| *o = m.to());
            } else {
                out.for_each(|(o, &m)| *o = S::of(m.float() * g));
            }
            i += (run / ch) as u64;
        }
        (n, resting)
    }

    /// Takes back `frames` of the music pulled (a device that dropped what it held and did not play),
    /// never before what the last flush kept for it.
    pub fn rewind(&mut self, frames: u64) {
        let r = &*self.ring;
        let back = r.read.load(Ordering::Acquire).saturating_sub(frames).max(r.discard.load(Ordering::Acquire));
        r.read.store(back, Ordering::Release);
    }

    /// Wakes the engine, e.g. for [`AudioOutput::failed`].
    pub fn wake_engine(&self) {
        self.ring.engine.unpark();
    }

    /// The engine's thread, to wake it from where the feed itself may be gone.
    pub fn waker(&self) -> std::thread::Thread {
        self.ring.engine.clone()
    }

    /// The engine waits for the low mark (a pull that clears this woke it). For test devices.
    pub fn engine_waits(&self) -> bool {
        self.ring.waiting.load(Ordering::Acquire)
    }

    /// The frames pulled since the ring was made, readable from any thread (0 once the ring is gone): a
    /// device's count of what it took that a reading never finds apart from the ring's own. What a flush
    /// drops is not in it: the device never took it.
    pub fn pulled(&self) -> impl Fn() -> u64 + Send + Sync + 'static {
        let ring = Arc::downgrade(&self.ring);
        move || ring.upgrade().map_or(0, |r| r.taken.load(Ordering::Acquire))
    }

    /// The frames pulled since the ring was made, as [`Feed::pulled`] reads them.
    pub fn taken(&self) -> u64 {
        self.ring.taken.load(Ordering::Acquire)
    }

    /// Frames of music waiting in the ring.
    pub fn available(&self) -> usize {
        self.ring.filled() as usize
    }

    /// The music is over: the ring holds the last of it.
    pub fn ending(&self) -> bool {
        self.ring.ended.load(Ordering::Acquire)
    }

    /// The music is over and all pulled.
    pub fn finished(&self) -> bool {
        self.ring.ended.load(Ordering::Acquire) && self.ring.filled() == 0
    }
}

/// When the last frame a device pulled in a callback will have been heard: the device's own delay from
/// its last callback, plus that callback's frames, plus what the ring gave since. Written by the callback,
/// read by the engine for [`AudioOutput::latency_us`]. What was pulled is the ring's own count: the engine
/// reads the place heard as what the ring gave less what the device holds, and a pull wakes it before the
/// callback has said when that is heard. Times are µs on the output's own clock. The callback never waits
/// on the engine: it writes the last pull lock-free, and the engine reads it again if a pull lands meanwhile.
#[derive(Default)]
pub struct Heard {
    /// Odd while the callback writes the fields below.
    seq: AtomicU64,
    until_us: AtomicU64,
    /// The ring's count after the last pull.
    taken: AtomicU64,
    rate: AtomicU32,
    /// The ring's count of frames pulled ([`Feed::pulled`]), read by the engine only.
    ring: parking_lot::Mutex<Option<Box<dyn Fn() -> u64 + Send + Sync>>>,
}

/// The last callback's music: heard until `until_us`, the ring's count `taken` after it.
#[derive(Clone, Copy)]
struct Last {
    until_us: u64,
    taken: u64,
    rate: u32,
}

impl Heard {
    /// Counts what the ring behind `pulled` ([`Feed::pulled`]) gives from now on.
    pub fn follow(&self, pulled: impl Fn() -> u64 + Send + Sync + 'static) {
        *self.ring.lock() = Some(Box::new(pulled));
    }

    /// A callback took `frames` of music at `rate`, the first of them heard at `heard_us`; the ring's
    /// count is `taken` after it ([`Feed::taken`]). Called by one callback at a time.
    pub fn pulled(&self, heard_us: u64, frames: usize, rate: u32, taken: u64) {
        // Silent pulls may discard a skipped song; those frames never reach the device.
        let until_us = if frames == 0 { self.until_us.load(Ordering::Relaxed) } else { heard_us + frames as u64 * 1_000_000 / rate.max(1) as u64 };
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        self.until_us.store(until_us, Ordering::Relaxed);
        self.taken.store(taken, Ordering::Relaxed);
        self.rate.store(rate, Ordering::Relaxed);
        self.seq.store(seq + 2, Ordering::Release);
    }

    /// Moves with every pull, silent ones too.
    pub fn pulls(&self) -> u64 {
        self.seq.load(Ordering::Relaxed)
    }

    fn last(&self) -> Last {
        loop {
            let seq = self.seq.load(Ordering::Acquire);
            let last = Last { until_us: self.until_us.load(Ordering::Relaxed), taken: self.taken.load(Ordering::Relaxed), rate: self.rate.load(Ordering::Relaxed) };
            fence(Ordering::Acquire);
            if seq.is_multiple_of(2) && self.seq.load(Ordering::Relaxed) == seq {
                return last;
            }
            std::hint::spin_loop();
        }
    }

    /// How long until what was pulled has been heard.
    pub fn left_us(&self, now_us: u64) -> u64 {
        // The callback's word first: a pull after it counts as held.
        let last = self.last();
        let taken = self.ring.lock().as_ref().map_or(0, |r| r());
        let since = taken.saturating_sub(last.taken) * 1_000_000 / last.rate.max(1) as u64;
        last.until_us.saturating_sub(now_us) + since
    }
}

/// Where a written stretch ends: ring frames and sink frames since the flush, song time, the ring
/// frames slipped in (less those left out, [`Slipper`]), and how far they put the place back, song ms.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Stretch {
    ring: u64,
    sink: u64,
    media: f64,
    slipped: f64,
    back_ms: f64,
}

/// The point at ring frame `ring` between stretch ends `a` and `b`.
fn between(a: Stretch, b: Stretch, ring: u64) -> Stretch {
    let span = b.ring.saturating_sub(a.ring);
    let k = if span > 0 { (ring.clamp(a.ring, b.ring) - a.ring) as f64 / span as f64 } else { 0.0 };
    let on = |a: f64, b: f64| a + (b - a) * k;
    Stretch { ring, sink: a.sink + ((b.sink - a.sink) as f64 * k).round() as u64, media: on(a.media, b.media), slipped: on(a.slipped, b.slipped), back_ms: on(a.back_ms, b.back_ms) }
}

/// Plays a little slower or faster than the music written without touching it otherwise: one frame in
/// so many is slipped in (the midpoint of its neighbours) or left out (merged into the next), spread
/// evenly. A frame in a thousand is a millisecond a second, which no ear hears. The song's time stays
/// exact: the frames slipped count in the ring's map ([`Stretch::slipped`]).
#[derive(Default)]
struct Slipper {
    /// Frames slipped in per frame written (left out when below zero).
    rate: f64,
    /// Frames to slip in besides (left out when below zero), at most `close` more per frame.
    owed: f64,
    close: f64,
    due: f64,
    /// The last frame put in the ring, and a frame left out to merge into the next.
    last: Vec<f32>,
    left: Vec<f32>,
    leaving: bool,
    out: Vec<f32>,
}

impl Slipper {
    fn active(&self) -> bool {
        self.rate != 0.0 || self.owed != 0.0 || self.leaving
    }

    /// What decides how often frames are slipped: written at one pattern, the ring's map is a line.
    fn pattern(&self) -> (f64, bool) {
        (self.rate, self.owed != 0.0)
    }

    fn restart(&mut self) {
        self.due = 0.0;
        self.leaving = false;
        self.last.fill(0.0);
    }

    /// Runs `samples` (whole frames of `ch`, each sample's float by `value`) into `self.out`; the frames
    /// slipped in less those left out.
    fn run<T: Copy>(&mut self, samples: &[T], ch: usize, value: impl Fn(T) -> f32) -> i64 {
        self.out.clear();
        self.last.resize(ch, 0.0);
        self.left.resize(ch, 0.0);
        let mut slipped = 0;
        for frame in samples.chunks_exact(ch) {
            let paid = self.owed.clamp(-self.close, self.close);
            self.owed -= paid;
            self.due += self.rate + paid;
            if self.due <= -1.0 && !self.leaving {
                self.due += 1.0;
                slipped -= 1;
                for (l, &v) in self.left.iter_mut().zip(frame) {
                    *l = value(v);
                }
                self.leaving = true;
                continue;
            }
            let slip = self.due >= 1.0;
            if slip {
                self.due -= 1.0;
                slipped += 1;
            }
            let leaving = std::mem::take(&mut self.leaving);
            let (left, last) = (&self.left, &mut self.last);
            let v = |c: usize| if leaving { (left[c] + value(frame[c])) / 2.0 } else { value(frame[c]) };
            if slip {
                for (c, l) in last.iter().enumerate() {
                    self.out.push((l + v(c)) / 2.0);
                }
            }
            for (c, l) in last.iter_mut().enumerate() {
                *l = v(c);
                self.out.push(*l);
            }
        }
        slipped
    }
}

/// How far [`Slipper`] put the place back (on when below zero), song ms ([`RingTrack::slipped`]): in
/// what the device played since the flush, in what is written and not heard yet, and still owed to
/// what is written next; and how long until what is written now is heard, ms.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Slipped {
    pub heard_ms: f64,
    pub ahead_ms: f64,
    pub owed_ms: f64,
    pub written_ms: f64,
}

/// The [`Track`] under the engine's sink: the ring, the device, and the map from ring frames to sink
/// frames and song time.
pub(crate) struct RingTrack {
    output: Box<dyn AudioOutput>,
    /// Where the output's device changes go; each output put in tells it too.
    watch: Option<Arc<dyn Fn(Device) + Send + Sync>>,
    card: Card,
    tables: Tables,
    converted: Vec<u8>,
    /// A surround song's samples folded to stereo, on their way to the resampler.
    folded: Vec<u8>,
    engine: Thread,
    /// The ring's write position at the last flush.
    base: u64,
    /// End of each written stretch at its pace (at 1x without resampling a song is one), the start of
    /// the first still ahead of the playhead, and the end of what was written.
    marks: VecDeque<Stretch>,
    from: Stretch,
    written: Stretch,
    /// After a cut: ring frames blended so far from what was there into what is written, of how many.
    blend: Option<(u64, u64)>,
    slipper: Slipper,
    /// A late guest start: frames to skip at the next blended cut, if ready.
    catch_up: u64,
    /// How the last mark's stretch was slipped ([`Slipper::pattern`]).
    marked_slip: (f64, bool),
    /// Song ms a ring frame carried in what was last written.
    frame_ms: f64,
    /// Where the last cut's blend starts (ring frames since the flush), and what the slots held there
    /// before it: a cut at the same frame blends from that, not from the blend.
    blend_at: Option<u64>,
    blended_from: Vec<f32>,
    /// Played, or paused: the device follows it as it opens.
    playing: bool,
    /// Whether the device takes float, once asked.
    float: Option<bool>,
    /// Why the device would not open, until reported.
    pub failed: Option<String>,
    /// Bit-perfect: the device opens at each song's own format and bits, reopening between songs that
    /// differ (`Track::must_reopen`).
    pub(crate) exact: bool,
    /// Bits per sample of the next stream.
    bits: u32,
    /// Highest device rate, Hz (0: the song's own); ignored when bit-perfect.
    pub(crate) max_rate: u32,
    /// High quality output is on.
    float_on: bool,
    /// As last told to [`AudioOutput::shallow`].
    shallow: bool,
    /// A song starting at the next frame written, and where in it ([`Track::song_starts`]).
    starts: Option<(ItemKey, i64)>,
    /// Music was written since the device was last told ([`AudioOutput::wrote`]).
    wrote: bool,
}

/// A flush the device has not been told of yet.
#[derive(Default)]
struct Untold {
    /// Frames written since.
    written: u64,
    /// A fade asked for since, applied with the flush.
    ramp: Option<Ramp>,
}

/// A fade: from a level (or where it is) to a level, over ms.
type Ramp = (Option<f32>, f32, i64);

/// The device under the track.
// One per engine, inline as its fields were: boxed, each opening would allocate.
#[allow(clippy::large_enum_variant)]
enum Card {
    /// Closed (never opened, released, or it would not open); a fade asked for meanwhile is applied as
    /// it opens.
    Closed { ramp: Option<Ramp> },
    Open(Open),
}

/// An open device and the ring it pulls.
struct Open {
    ring: Arc<Ring>,
    warned_underrun: bool,
    /// What it gave, and what it was asked for (it may have given something else).
    device: OutputFormat,
    asked: OutputFormat,
    /// High quality output was on as it opened.
    float: bool,
    /// The stream written to it, and its resampler to the device's format where they differ: of two channels
    /// at most, a surround song folded to stereo before it and stereo spread over a device of more after it.
    format: Format,
    fold: Option<Fold>,
    resampler: Option<Resampler>,
    /// A flush not yet told to the device ([`TELL_FLUSH_US`]).
    untold: Option<Untold>,
    /// The device still plays the stream before this ring, opened for another format while it held
    /// that ([`AudioOutput::takes_formats`]): the place heard is in it until the ring's music is reached.
    lead: bool,
}

impl Open {
    /// Count frames taken since the flush and those still on their way to the ear.
    fn taken_and_held(&self, base: u64, output: &dyn AudioOutput) -> (u64, u64) {
        let before = self.ring.read_at();
        let mut delay = output.latency_us();
        let taken = self.ring.read_at();
        // A pull during the reading can add a period to the delay without it being
        // in `before`. Read the delay again once, without waiting for the callback.
        if taken != before {
            delay = output.latency_us();
        }
        (taken.saturating_sub(base), delay * self.device.rate as u64 / 1_000_000)
    }

    /// Flushed, the device not told yet. A fade asked for since a flush still untold waits for this one.
    fn flushed(&mut self) {
        let ramp = self.untold.take().and_then(|u| u.ramp);
        (self.untold, self.lead) = (Some(Untold { ramp, ..Untold::default() }), false);
    }
}

impl RingTrack {
    pub(crate) fn new(output: Box<dyn AudioOutput>) -> RingTrack {
        RingTrack {
            output,
            watch: None,
            card: Card::Closed { ramp: None },
            tables: Tables::default(),
            converted: Vec::new(),
            folded: Vec::new(),
            engine: std::thread::current(),
            base: 0,
            marks: VecDeque::with_capacity(64),
            from: Stretch::default(),
            written: Stretch::default(),
            blend: None,
            blend_at: None,
            blended_from: Vec::new(),
            slipper: Slipper::default(),
            catch_up: 0,
            marked_slip: (0.0, false),
            frame_ms: 0.0,
            playing: false,
            float: None,
            failed: None,
            exact: false,
            bits: 0,
            max_rate: 0,
            float_on: false,
            shallow: false,
            starts: None,
            wrote: false,
        }
    }

    /// The device format for `format`: as is (with bits) when bit-perfect, else the rate capped within its
    /// family.
    fn wanted(&self, format: Format) -> OutputFormat {
        if self.exact {
            return OutputFormat { rate: format.rate, channels: format.channels, bits: self.bits };
        }
        OutputFormat { rate: nori_player::policy::capped_rate(format.rate, self.max_rate), channels: format.channels, bits: 0 }
    }

    /// Whether the device is open.
    pub(crate) fn opened(&self) -> bool {
        matches!(self.card, Card::Open(_))
    }

    fn open_card(&self) -> Option<&Open> {
        match &self.card {
            Card::Open(o) => Some(o),
            Card::Closed { .. } => None,
        }
    }

    fn open_card_mut(&mut self) -> Option<&mut Open> {
        match &mut self.card {
            Card::Open(o) => Some(o),
            Card::Closed { .. } => None,
        }
    }

    /// What the output shows of the song loaded, playing nothing yet ([`AudioOutput::shows`]).
    pub(crate) fn output_shows(&mut self, id: &ItemKey, at_ms: i64) {
        self.output.shows(id, at_ms);
    }

    pub(crate) fn select_output(&mut self, device: Option<&str>) -> bool {
        if !self.output.select_output(device) {
            return false;
        }
        self.float = None;
        true
    }

    /// Takes `output` as the device from now on, the old one released.
    pub(crate) fn replace(&mut self, output: Box<dyn AudioOutput>) {
        self.release();
        self.output = output;
        self.float = None;
        if let Some(changed) = self.watch.clone() {
            self.output.watch(Box::new(move |d| changed(d)));
        }
    }

    /// Sends the output's device changes, and those of each output put in after it, to `changed`.
    pub(crate) fn watch(&mut self, changed: Arc<dyn Fn(Device) + Send + Sync>) {
        let to = changed.clone();
        self.output.watch(Box::new(move |d| to(d)));
        self.watch = Some(changed);
    }

    /// Releases the device; the next stream reopens it.
    pub(crate) fn release(&mut self) {
        if let Card::Open(_) = std::mem::replace(&mut self.card, Card::Closed { ramp: None }) {
            self.output.close();
        }
        self.restart_map();
    }

    /// The device is told of music written this turn, at its end.
    pub(crate) fn turned(&mut self) {
        if std::mem::take(&mut self.wrote) {
            self.output.wrote();
        }
    }

    /// Ring frames the device still plays of the stream before this ring, while it does.
    fn lead_frames(&mut self) -> Option<u64> {
        let Card::Open(o) = &mut self.card else { return None };
        if !o.lead {
            return None;
        }
        let (taken, held) = o.taken_and_held(self.base, self.output.as_ref());
        if held > taken {
            return Some(held - taken);
        }
        o.lead = false;
        None
    }

    fn restart_map(&mut self) {
        self.catch_up = 0;
        self.marks.clear();
        self.from = Stretch::default();
        self.written = Stretch::default();
        self.blend = None;
        self.blend_at = None;
    }

    /// Starts the resampler and the slipper afresh (after a flush or cut).
    fn restart_resampler(&mut self) {
        if let Some(r) = self.open_card_mut().and_then(|o| o.resampler.as_mut()) {
            r.reset();
        }
        self.slipper.restart();
    }

    /// Frames slipped in per frame written from now on (left out when below zero), and as many more as
    /// put the place back by `owed_ms` (song ms), at most `close` more per frame: the music plays that
    /// much slower, its song time kept exact. What is written already keeps its own.
    pub(crate) fn set_slip(&mut self, rate: f64, owed_ms: f64, close: f64) {
        self.catch_up = 0;
        self.slipper.rate = rate;
        // Nothing written yet, nothing is owed to it.
        self.slipper.owed = if self.frame_ms > 0.0 { owed_ms / self.frame_ms } else { 0.0 };
        self.slipper.close = close;
    }

    /// Let the next remake blend past the frames owed, instead of taking
    /// seconds to catch up with small slips while the start plays late.
    pub(crate) fn catch_up(&mut self) {
        self.catch_up = (-self.slipper.owed).round() as u64;
    }

    /// What is slipped in (less what is left out), ms: of what the device has played since the flush, and
    /// of what is written and not heard yet; and how long until all that is written is heard, ms.
    pub(crate) fn slipped(&mut self) -> Slipped {
        let Some(d) = self.open_card().map(|o| o.device) else { return Slipped::default() };
        let now = self.played_at();
        let ms = |frames: f64| frames * 1000.0 / d.rate as f64;
        Slipped { heard_ms: now.back_ms, ahead_ms: self.written.back_ms - now.back_ms, owed_ms: self.slipper.owed * self.frame_ms, written_ms: ms(self.written.ring.saturating_sub(now.ring) as f64) }
    }

    /// Tells the device of a pending flush, with the fade asked for since (at the end of the engine's turn).
    pub(crate) fn tell_flush(&mut self) {
        let Some(untold) = self.open_card_mut().and_then(|o| o.untold.take()) else { return };
        self.output.flush();
        if let Some((from, target, ms)) = untold.ramp {
            self.ramp_now(from, target, ms);
        }
    }

    /// High quality output on or off, from the device's next opening ([`Track::must_reopen`]).
    pub(crate) fn set_float(&mut self, on: bool) {
        self.float_on = on;
        self.output.float(on);
    }

    /// The device holds a fraction of a second or the deep buffer ([`AudioOutput::shallow`]).
    pub(crate) fn shallow(&mut self, on: bool) {
        if on != self.shallow {
            self.shallow = on;
            self.output.shallow(on);
        }
    }

    /// Whether the device must reopen for `format`: another rate, channels or (bit-perfect) bits than it
    /// was asked for, or opened 16-bit before high quality output was switched on. A device that gave
    /// another format than asked is fed through the resampler instead.
    fn reopens(&self, format: Format) -> bool {
        self.open_card().is_some_and(|o| o.asked != self.wanted(format) || (self.float_on && !o.float))
    }

    /// Whether the device takes float; asked once.
    pub(crate) fn takes_float(&mut self) -> bool {
        *self.float.get_or_insert_with(|| self.output.takes_float())
    }

    /// Music in the ring, µs.
    pub(crate) fn filled_us(&self) -> i64 {
        self.open_card().map_or(0, |o| (o.ring.unread() as i128 * 1_000_000 / o.device.rate as i128) as i64)
    }

    /// Skip only the expired prefix of the primed audio before releasing the output.
    /// The frame map still includes that time. False if a new start is needed instead.
    pub(crate) fn trim_start(&mut self, late_us: i64) -> bool {
        if late_us <= 0 { return true }
        let Some(o) = self.open_card() else { return false };
        let r = &o.ring;
        let frames = (late_us as u64 * r.rate as u64 + 500_000) / 1_000_000;
        if frames == 0 { return true }
        if self.playing || r.read_at() != self.base || frames >= r.filled() { return false }
        r.discard.store(self.base + frames, Ordering::Release);
        // As in flush, the writer can now reuse the bytes before discard.
        r.quiet();
        true
    }

    pub(crate) fn latency_us(&self) -> i64 {
        self.output.latency_us() as i64
    }

    pub(crate) fn start_latency_us(&self) -> u64 {
        self.output.start_latency_us()
    }

    pub(crate) fn start_lead_us(&self) -> i64 {
        self.output.start_lead_us()
    }

    pub(crate) fn keeps_time(&self) -> bool {
        self.output.keeps_time()
    }

    /// The next resume follows a host, its first sample to be heard `in_us` from now.
    pub(crate) fn prepare_guest_start(&mut self, in_us: i64) {
        self.output.prepare_guest_start();
        self.output.start_at(in_us);
    }

    /// The device pulls in bursts ([`AudioOutput::bursts`]).
    pub(crate) fn bursts(&self) -> bool {
        self.output.bursts()
    }

    /// Whether the output takes another format in its stream, with no need to play out first.
    pub(crate) fn takes_formats(&self) -> bool {
        self.output.takes_formats()
    }

    /// The engine sleeps until the ring holds `us` or less.
    pub(crate) fn wake_at(&self, us: i64) {
        if let Some(r) = self.open_card().map(|o| &o.ring) {
            r.low.store(us.max(0) as u64 * r.rate as u64 / 1_000_000, Ordering::Relaxed);
            r.waiting.store(true, Ordering::Release);
        }
    }

    /// Fades from `from` (or where it is) to `target` over `ms`, on the device if it fades itself, else
    /// in the pulls. Returns how long until the fade's end is heard, ms.
    pub(crate) fn ramp(&mut self, from: Option<f32>, target: f32, ms: i64) -> i64 {
        match self.open_card_mut().and_then(|o| o.untold.as_mut()) {
            // The device still plays pre-flush music: the fade goes with the flush; a start level
            // applies at once.
            Some(u) => {
                u.ramp = Some((None, target, ms));
                if let Some(v) = from {
                    self.ramp_now(Some(v), v, 0);
                }
            }
            None => self.ramp_now(from, target, ms),
        }
        ms + self.ramp_delay_ms()
    }

    pub(crate) fn ramp_delay_ms(&self) -> i64 {
        if !self.opened() || self.output.fades() { 0 } else { self.latency_us() / 1000 }
    }

    fn ramp_now(&mut self, from: Option<f32>, target: f32, ms: i64) {
        match &mut self.card {
            Card::Open(o) => {
                if self.output.fades() {
                    self.output.ramp(from, target, ms);
                } else {
                    o.ring.ramp(from, target, ms);
                }
            }
            // Nothing played yet: a fade from where it is starts where the one before would have.
            Card::Closed { ramp } => *ramp = Some((from.or(ramp.and_then(|r| r.0)), target, ms)),
        }
    }

    /// Marks the music over (no underruns counted past it).
    fn set_ended(&self, ended: bool) {
        if let Some(o) = self.open_card() {
            o.ring.ended.store(ended, Ordering::Release);
        }
    }

    pub(crate) fn take_warning(&mut self) -> Option<String> {
        if let Some(message) = self.output.take_warning() {
            return Some(message);
        }
        // A single stall can cause many short pulls. Report the first one per ring on the engine thread.
        let o = self.open_card_mut()?;
        if !o.warned_underrun && o.ring.underruns.load(Ordering::Relaxed) > 0 {
            o.warned_underrun = true;
            return Some("the playback buffer ran out of music, the output filled the gap with silence".into());
        }
        None
    }

    /// Why the device failed, once: it would not open, or stopped and would not reopen.
    pub(crate) fn take_failure(&mut self) -> Option<String> {
        self.failed.take().map(|e| format!("Could not open the audio output: {e}")).or_else(|| self.output.failed().map(|e| format!("Audio output stopped: {e}")))
    }

    pub(crate) fn underruns(&self) -> u64 {
        self.open_card().map_or(0, |o| o.ring.underruns.load(Ordering::Relaxed))
    }

    /// The written stretch at ring frame `p` (since the flush).
    fn at_ring(&self, p: u64) -> Stretch {
        let mut before = self.from;
        for &m in self.marks.iter() {
            if p <= m.ring {
                return between(before, m, p);
            }
            before = m;
        }
        Stretch { ring: p, ..before }
    }

    /// The stretch the device plays at, letting go of those before it but for [`REWIND_EARLY_US`].
    fn played_at(&mut self) -> Stretch {
        let (p, _) = self.heard();
        let early = self.open_card().map_or(0, |o| (REWIND_EARLY_US * o.device.rate as i64 / 1_000_000) as u64);
        while self.marks.front().is_some_and(|m| m.ring + early <= p) {
            self.from = self.marks.pop_front().expect("checked");
        }
        self.at_ring(p)
    }

    /// When the place heard, `off_ms` from one running on at `pace` now, will be more than `by_ms` from it,
    /// µs from now, within `within_us` and what is written: where it crosses, or past a jump (music
    /// written far faster than the pace, a silence skipped) where the place moves at about the pace again.
    pub(crate) fn leaves(&mut self, off_ms: f64, pace: f64, by_ms: f64, within_us: i64) -> Option<i64> {
        let (d, f) = self.open_card().map(|o| (o.device, o.format))?;
        let now = self.played_at();
        let us_of = |s: Stretch| (s.ring.saturating_sub(now.ring)) as i64 * 1_000_000 / d.rate as i64;
        let off = |s: Stretch| off_ms + (s.media - now.media) * 1000.0 / f.rate as f64 - us_of(s) as f64 / 1000.0 * pace;
        let rushing = |a: Stretch, b: Stretch| ((b.media - a.media) * d.rate as f64 / f.rate as f64 / (b.ring - a.ring).max(1) as f64 - pace).abs() > RUSH * pace;
        let (mut at, mut before) = (None, now);
        for m in self.marks.iter().copied().filter(|m| m.ring > now.ring).take_while(|m| us_of(*m) <= within_us) {
            match at {
                // Within a stretch at its own pace the place leaves gradually: where it crosses.
                None if off(m).abs() > by_ms && !rushing(before, m) => {
                    let (a, b) = (off(before), off(m));
                    let k = if b != a { ((by_ms.copysign(b) - a) / (b - a)).clamp(0.0, 1.0) } else { 1.0 };
                    return Some(us_of(before) + ((us_of(m) - us_of(before)) as f64 * k) as i64);
                }
                None if off(m).abs() > by_ms => at = Some(m),
                None => {}
                // Through a jump (a silence skipped): to where the place moves at about the pace again.
                Some(_) if rushing(before, m) => at = Some(m),
                Some(_) => break,
            }
            before = m;
        }
        at.map(us_of)
    }

    /// The ring frame (since the flush) sink frame `sink` was written to.
    fn ring_of(&self, sink: u64) -> u64 {
        let mut before = self.from;
        for &m in self.marks.iter() {
            if sink <= m.sink {
                let span = m.sink - before.sink;
                let k = if span > 0 { (sink.max(before.sink) - before.sink) as f64 / span as f64 } else { 0.0 };
                return before.ring + ((m.ring - before.ring) as f64 * k).round() as u64;
            }
            before = m;
        }
        self.written.ring
    }

    /// The ring frame (since the flush) the device has played to, and the frames it holds past it.
    fn heard(&self) -> (u64, u64) {
        let Some(o) = self.open_card() else { return (0, 0) };
        let (taken, held) = o.taken_and_held(self.base, self.output.as_ref());
        (taken.saturating_sub(held), held.min(taken))
    }
}

/// Copies `n` frames of `r` from frame `at` (past `write`) into `to`.
fn slots_into(r: &Ring, at: u64, n: u64, to: &mut Vec<f32>) {
    fn copy<T: Slot>(cells: &[UnsafeCell<T>], r: &Ring, frames: std::ops::Range<u64>, to: &mut Vec<f32>) {
        for f in frames {
            // SAFETY: past `write`, where only the writer goes (`Ring`).
            to.extend(unsafe { shared(&cells[(f % r.frames) as usize * r.channels..][..r.channels]) }.iter().map(|v| v.float()));
        }
    }
    to.clear();
    match &r.slots {
        Slots::Float(c) => copy(c, r, at..at + n, to),
        Slots::Short(c) => copy(c, r, at..at + n, to),
    }
}

/// Puts `from` ([`slots_into`]) back into `r` from frame `at` (past `write`).
fn slots_from(r: &Ring, at: u64, from: &[f32]) {
    put(r, at, None, from, |v| v);
}

/// Writes `samples` (whole frames, each sample by `value`) into `r` from frame `at`, the first frames of a
/// `blend` (done, of) blended into what the slots held; returns the frames written.
fn put<T: Copy, V: Slot>(r: &Ring, at: u64, blend: Option<(u64, u64)>, samples: &[T], value: impl Fn(T) -> V) -> u64 {
    match &r.slots {
        Slots::Float(c) => put_in(c, r, at, blend, samples, value),
        Slots::Short(c) => put_in(c, r, at, blend, samples, value),
    }
}

fn put_in<S: Slot, T: Copy, V: Slot>(cells: &[UnsafeCell<S>], r: &Ring, at: u64, blend: Option<(u64, u64)>, samples: &[T], value: impl Fn(T) -> V) -> u64 {
    let ch = r.channels;
    let frames = (samples.len() / ch) as u64;
    debug_assert!(at + frames <= r.read_at() + r.frames, "the ring overruns its reader");
    let slot = |f: u64| (f % r.frames) as usize * ch;
    let mut done = 0;
    if let Some((from, of)) = blend {
        // What the device would have played there, blended into what replaces it.
        while done < frames && from + done < of {
            // SAFETY: past `write`, where only the writer goes (`Ring`).
            let frame = unsafe { unique(&cells[slot(at + done)..][..ch]) };
            for (c, old) in frame.iter_mut().enumerate() {
                *old = S::of(nori_player::pipeline::blended(old.float(), value(samples[done as usize * ch + c]).float(), (from + done) as usize, of as usize));
            }
            done += 1;
        }
    }
    // Up to the ring's end, then from its start.
    while done < frames {
        let run = (frames - done).min(r.frames - (at + done) % r.frames) as usize * ch;
        let from = done as usize * ch;
        // SAFETY: as above.
        let slots = unsafe { unique(&cells[slot(at + done)..][..run]) };
        for (slot, &b) in slots.iter_mut().zip(&samples[from..from + run]) {
            *slot = value(b).to();
        }
        done += (run / ch) as u64;
    }
    frames
}

/// Moves the frames of `fed` channels at the start of `data` apart to `device` channels each, in place: the
/// first carry the song, the others are silent. From the last frame back, so none is written over before it
/// is read.
pub fn spread<T: Copy + Default>(data: &mut [T], fed: usize, device: usize) {
    for i in (0..data.len() / device).rev() {
        data.copy_within(i * fed..(i + 1) * fed, i * device);
        data[i * device + fed..(i + 1) * device].fill(T::default());
    }
}

impl Track for RingTrack {
    fn open(&mut self, format: Format) {
        let want = self.wanted(format);
        // Another format: a new device (the old one played out, `Track::must_reopen`), or the same one
        // told the format in its stream after what it holds.
        let lead = self.reopens(format) && {
            let lead = self.output.takes_formats();
            if lead {
                self.output.goes_on();
            }
            self.release();
            lead
        };
        if let Card::Closed { ramp } = self.card {
            // The stream picks the format; mixed songs arrive converted by the transition engine.
            let opened = self.output.open(want).and_then(|d| {
                let ring = Arc::new(Ring::new(d, self.engine.clone(), self.output.rewind_us(), self.output.takes_short()));
                self.output.start(Feed::new(ring.clone()))?;
                Ok((d, ring))
            });
            match opened {
                Ok((device, ring)) => {
                    self.card = Card::Open(Open { ring, warned_underrun: false, device, asked: want, float: self.float_on, format, fold: None, resampler: None, untold: None, lead });
                    self.base = 0;
                    if self.playing {
                        self.output.resume();
                    }
                    if let Some((from, target, ms)) = ramp {
                        self.ramp_now(from, target, ms);
                    }
                }
                Err(e) => self.failed = Some(e),
            }
        }
        let Card::Open(o) = &mut self.card else { return };
        let d = o.device;
        o.format = format;
        let converts = d.rate != format.rate || d.channels != format.channels;
        o.fold = converts.then(|| Fold::new(format.channels)).flatten();
        o.resampler = converts
            .then(|| Resampler::new(&mut self.tables, format.rate as i32, format.channels.min(2) as i32, d.rate as i32, d.channels.min(2) as i32))
            .flatten();
        // Written as it is, it would play at the wrong speed.
        if converts && o.resampler.is_none() {
            self.failed = Some(format!("a song at {} Hz can't be played on an output at {} Hz", format.rate, d.rate));
        }
    }

    fn queued_bytes(&self) -> usize {
        let Some(o) = self.open_card() else { return 0 };
        (o.ring.unread() as u128 * o.format.rate as u128 / o.device.rate as u128) as usize * o.format.frame_bytes()
    }

    fn write(&mut self, data: &[u8], media: f64) {
        let Card::Open(o) = &mut self.card else { return };
        let (r, d, f) = (o.ring.clone(), o.device, o.format);
        let w = r.write.load(Ordering::Relaxed);
        let ch = d.channels;
        let pcm16 = |b: [u8; 2]| i16::from_le_bytes(b) as f32 / 32768.0;
        let slipping = self.slipper.active();
        let pattern = self.slipper.pattern();
        let (frames, slipped) = match (o.resampler.as_mut(), f.encoding) {
            (None, Encoding::Pcm16) if slipping => (0, self.slipper.run(data.as_chunks::<2>().0, ch, pcm16)),
            (None, Encoding::Pcm16) => (put(&r, w, self.blend, data.as_chunks::<2>().0, i16::from_le_bytes), 0),
            (None, Encoding::Float) if slipping => (0, self.slipper.run(data.as_chunks::<4>().0, ch, f32::from_le_bytes)),
            (None, Encoding::Float) => (put(&r, w, self.blend, data.as_chunks::<4>().0, f32::from_le_bytes), 0),
            (Some(rs), _) => {
                let in_frames = data.len() / f.frame_bytes();
                let (data, encoding) = match &o.fold {
                    Some(fold) => {
                        fold.run(data, f.encoding, &mut self.folded);
                        (&self.folded[..], Encoding::Float)
                    }
                    None => (data, f.encoding),
                };
                let need = ((in_frames as u64 * d.rate as u64 / f.rate as u64) as usize + 4) * ch * 4;
                if self.converted.len() < need {
                    self.converted.resize(need, 0);
                }
                let Some((_, mut made)) = rs.process(data, encoding, &mut self.converted, Encoding::Float) else { return };
                if ch > 2 {
                    made = made / 2 * ch;
                    spread(self.converted[..made].as_chunks_mut::<4>().0, 2, ch);
                }
                let samples = self.converted[..made].as_chunks::<4>().0;
                if slipping {
                    (0, self.slipper.run(samples, ch, f32::from_le_bytes))
                } else {
                    (put(&r, w, self.blend, samples, f32::from_le_bytes), 0)
                }
            }
        };
        let frames = if slipping { put(&r, w, self.blend, &self.slipper.out, |v| v) } else { frames };
        self.blend = self.blend.and_then(|(done, of)| (done + frames < of).then_some((done + frames, of)));
        if frames > 0 {
            // Told before the frame is in the ring, so no pull takes it first.
            if let Some((id, at_ms)) = self.starts.take() {
                self.output.song_at(w, &id, at_ms);
            }
            self.wrote = true;
        }
        r.write.store(w + frames, Ordering::Release);
        let before = self.written;
        let sink = before.sink + (data.len() / f.frame_bytes()) as u64;
        // Song time per ring frame carrying it.
        let carried = frames as i64 - slipped;
        if carried > 0 && media > 0.0 {
            self.frame_ms = media * 1000.0 / f.rate as f64 / carried as f64;
        }
        let back_ms = before.back_ms + slipped as f64 * self.frame_ms;
        self.written = Stretch { ring: before.ring + frames, sink, media: before.media + media, slipped: before.slipped + slipped as f64, back_ms };
        if let Some(u) = self.open_card_mut().and_then(|o| o.untold.as_mut()) {
            u.written += frames;
            if u.written as i64 >= d.rate as i64 * TELL_FLUSH_US / 1_000_000 {
                self.tell_flush();
            }
        }
        // Merge stretches at the same pace and slip (at 1x without resampling a song is one mark).
        let pace = |a: Stretch, b: Stretch| (b.media - a.media) / ((b.ring - a.ring) as f64 - (b.slipped - a.slipped)).max(1.0);
        let start = self.marks.len().checked_sub(2).map_or(self.from, |i| self.marks[i]);
        let same = pattern == self.slipper.pattern() && pattern == std::mem::replace(&mut self.marked_slip, pattern);
        match self.marks.back_mut() {
            Some(last) if frames > 0 && same && last.ring > start.ring && (pace(start, *last) - pace(before, self.written)).abs() < 1e-3 => *last = self.written,
            _ => self.marks.push_back(self.written),
        }
    }

    /// Below zero while the device still plays the stream before this ring ([`RingTrack::lead`]): the
    /// place is before this stream's start by that much.
    fn played_media(&mut self) -> f64 {
        if let (Some(ahead), Some(o)) = (self.lead_frames(), self.open_card()) {
            return -(ahead as f64) * o.format.rate as f64 / o.device.rate as f64;
        }
        self.played_at().media
    }

    fn played(&mut self) -> u64 {
        self.played_at().sink
    }

    /// A device holding little plays on: the first frame no pull can have taken, fenced so none takes
    /// it before the cut. One holding more than [`HELD_US`] not yet mixed drops what it holds for a new
    /// ending: a little before what it has played.
    fn freeze(&mut self, why: Remake) -> u64 {
        if why != Remake::Same {
            self.catch_up = 0;
        }
        let Some((r, d)) = self.open_card().map(|o| (o.ring.clone(), o.device)) else { return self.written.sink };
        let (heard, held) = self.heard();
        let mixed = self.output.mixed_us() * d.rate as u64 / 1_000_000;
        if why != Remake::Same && held.saturating_sub(mixed) as i64 * 1_000_000 > HELD_US * d.rate as i64 {
            // An ending may start where the device already is (the music up to it is the same); a sound
            // starts at the ear and blends in there, the music before it kept for a device behind it.
            let early = if why == Remake::Ending { (REWIND_EARLY_US * d.rate as i64 / 1_000_000) as u64 } else { 0 };
            return self.at_ring(heard.saturating_sub(early)).sink;
        }
        // `write` lowered past any pull's reach, then checked against a pull that read it before: each
        // side stores before it loads, so one sees the other.
        let end = self.base + self.written.ring;
        let mut at = r.limit.load(Ordering::SeqCst).max(r.read_at());
        loop {
            let fence = at.clamp(self.base, end);
            r.write.store(fence, Ordering::SeqCst);
            let limit = r.limit.load(Ordering::SeqCst);
            if limit <= fence || fence == end {
                at = fence;
                break;
            }
            at = limit;
        }
        // The chain can replay from after the expired music. Keep the fence
        // where it is: the replacement will blend in there. A short tail
        // doesn't have enough music to splice, so just slip as usual.
        if self.catch_up > 0 && end - at < self.catch_up.saturating_add(d.rate as u64 * READY_US as u64 / 1_000_000) {
            self.catch_up = 0;
        }
        let p = at - self.base + self.catch_up;
        let sink = self.at_ring(p).sink;
        // The first sink frame written at or past the fence.
        if self.ring_of(sink) < p {
            sink + 1
        } else {
            sink
        }
    }

    fn cut(&mut self, at: u64) -> f64 {
        let Some((r, d, rate)) = self.open_card().map(|o| (o.ring.clone(), o.device, o.format.rate)) else { return self.written.media };
        let end = self.written;
        let mut p = self.ring_of(at).min(end.ring);
        let mut cut = if p >= end.ring { end } else { self.at_ring(p) };
        let skip = std::mem::take(&mut self.catch_up);
        // The chain can reach the requested cut a little later, at the end of
        // a packet. Keep the same jump there, never writing behind the fence.
        let jumped = if skip > 0 && p < end.ring && p >= skip && self.base + p - skip >= r.write.load(Ordering::Acquire) {
            p -= skip;
            let before = self.at_ring(p);
            let song_ms = (cut.media - before.media) * 1000.0 / rate as f64;
            cut.ring = p;
            cut.slipped = before.slipped - skip as f64;
            cut.back_ms = before.back_ms - song_ms;
            self.slipper.owed += song_ms / self.frame_ms;
            Some(before)
        } else {
            None
        };
        while self.marks.back().is_some_and(|m| m.ring >= p) {
            self.marks.pop_back();
        }
        // Both sides of the jump share a ring frame. Keep both marks so
        // neither the queued music nor later playback inherits its slope.
        if let Some(before) = jumped {
            self.marks.push_back(before);
        }
        if jumped.is_some() || p > self.from.ring {
            self.marks.push_back(cut);
        }
        self.written = cut;
        let w = self.base + p;
        r.write.store(w, Ordering::SeqCst);
        if w < r.read_at() {
            // Before what the device took: it drops what it holds and plays on from where it got to, the
            // music up to `w` kept for it (as early as its clock may be ahead of it).
            let (heard, _) = self.heard();
            let early = (REWIND_EARLY_US * d.rate as i64 / 1_000_000) as u64;
            r.discard.store(w.min(self.base + heard.saturating_sub(early)), Ordering::Release);
            r.cut_from.fetch_min(w, Ordering::AcqRel);
            r.flushes.fetch_add(1, Ordering::AcqRel);
            r.quiet();
            if let Some(o) = self.open_card_mut() {
                o.flushed();
            }
        }
        let n = (d.rate as i64 * nori_player::pipeline::BLEND_US / 1_000_000) as u64;
        let n = n.min(end.ring - p);
        if self.blend_at == Some(p) {
            slots_from(&r, w, &self.blended_from);
        }
        slots_into(&r, w, n, &mut self.blended_from);
        self.blend_at = Some(p);
        self.blend = (n > 0).then_some((0, n));
        self.restart_resampler();
        cut.media
    }

    fn is_empty(&self) -> bool {
        self.open_card().is_none_or(|o| o.ring.unread() == 0) && !self.output.holding()
    }

    fn flush(&mut self) {
        if let Card::Open(o) = &mut self.card {
            let r = &o.ring;
            let w = r.write.load(Ordering::Relaxed);
            r.discard.store(w, Ordering::Release);
            r.dropped.store(true, Ordering::Release);
            r.flushes.fetch_add(1, Ordering::AcqRel);
            r.ended.store(false, Ordering::Release);
            r.quiet();
            self.base = w;
            o.flushed();
        }
        self.restart_map();
        self.restart_resampler();
    }

    fn source_bits(&mut self, bits: u32) {
        self.bits = bits;
    }

    fn ends(&mut self, ended: bool) {
        self.set_ended(ended);
    }

    /// A stream needing a reopen waits for the device to play out: marked as the end, so it is played
    /// whole with no underrun counted. One that does not plays on from what is there.
    fn must_reopen(&mut self, format: Format) -> bool {
        let reopen = self.reopens(format);
        self.set_ended(reopen);
        reopen
    }

    fn ready_to_reopen(&self) -> bool {
        self.open_card().is_none_or(|o| o.ring.unread() == 0) && (self.output.takes_formats() || !self.output.holding())
    }

    fn depth_us(&self) -> i64 {
        self.output.depth_us()
    }

    fn marks_songs(&self) -> bool {
        self.output.marks_songs()
    }

    fn song_starts(&mut self, id: &ItemKey, at_ms: i64) {
        self.starts = Some((id.clone(), at_ms));
    }

    fn play(&mut self) {
        self.playing = true;
        if self.opened() {
            self.output.resume();
        }
    }

    fn pause(&mut self) {
        self.playing = false;
        if self.opened() {
            self.output.pause();
        }
    }
}

impl Drop for RingTrack {
    fn drop(&mut self) {
        self.output.close();
    }
}

/// An empty ring's feed, for a test of an output.
#[cfg(test)]
pub(crate) fn testing_feed(format: OutputFormat) -> Feed {
    Feed::new(Arc::new(Ring::new(format, std::thread::current(), 0, false)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A [`Heard`] following a ring count the test moves.
    fn heard_from(taken: u64) -> (Heard, Arc<AtomicU64>) {
        let (heard, count) = (Heard::default(), Arc::new(AtomicU64::new(taken)));
        let ring = count.clone();
        heard.follow(move || ring.load(Ordering::Relaxed));
        (heard, count)
    }

    #[test]
    fn a_pull_counts_till_heard() {
        let (heard, _) = heard_from(0);
        heard.pulled(1_020_000, 4_410, 44_100, 0);
        assert_eq!(heard.left_us(1_000_000), 120_000, "the device's delay and the period it took");
        assert_eq!(heard.left_us(1_070_000), 50_000);
        assert_eq!(heard.left_us(1_130_000), 0, "all heard");
    }

    #[test]
    fn render_finishes_while_the_engine_reads() {
        use std::{sync::mpsc, thread};
        let (heard, _) = heard_from(0);
        let reading = heard.ring.lock();
        let finished = thread::scope(|s| {
            let (done, rendered) = mpsc::channel();
            let heard = &heard;
            s.spawn(move || {
                heard.pulled(1_020_000, 4_410, 44_100, 4_410);
                done.send(()).unwrap();
            });
            let finished = rendered.recv_timeout(nori_testdir::STUCK).is_ok();
            drop(reading);
            finished
        });
        assert!(finished);
    }

    /// The engine, woken by a pull, reads before the callback says when that pull is heard: the frames
    /// the ring gave since count as held.
    #[test]
    fn a_pull_not_yet_said_counts_as_held() {
        let (heard, taken) = heard_from(4_410);
        heard.pulled(1_020_000, 4_410, 44_100, 4_410);
        taken.store(8_820, Ordering::Relaxed);
        assert_eq!(heard.left_us(1_100_000), 120_000, "the delay left and the period pulled");
        heard.pulled(1_120_000, 4_410, 44_100, 8_820);
        assert_eq!(heard.left_us(1_100_000), 120_000, "as the callback then says");
    }

    #[test]
    fn a_silent_pull_holds_no_discarded_music() {
        let (heard, taken) = heard_from(4_410);
        heard.pulled(1_020_000, 4_410, 44_100, 4_410);
        // A skip discards ten seconds in the ring before new music is ready.
        taken.store(445_410, Ordering::Relaxed);
        heard.pulled(1_120_000, 0, 44_100, 445_410);
        assert_eq!(heard.left_us(1_100_000), 20_000);
        assert_eq!(heard.left_us(1_130_000), 0);
        taken.store(449_820, Ordering::Relaxed);
        heard.pulled(1_220_000, 4_410, 44_100, 449_820);
        assert_eq!(heard.left_us(1_200_000), 120_000);
    }

    /// Keeps the feed for pulling by hand; holds what the test says, µs, and has mixed what it says of it.
    struct Hand(Arc<parking_lot::Mutex<Option<Feed>>>, Arc<AtomicU64>, Arc<AtomicU64>);

    impl AudioOutput for Hand {
        fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
            Ok(want)
        }
        fn start(&mut self, feed: Feed) -> Result<(), String> {
            *self.0.lock() = Some(feed);
            Ok(())
        }
        fn pause(&mut self) {}
        fn resume(&mut self) {}
        fn latency_us(&self) -> u64 {
            self.1.load(Ordering::Relaxed)
        }
        fn mixed_us(&self) -> u64 {
            self.2.load(Ordering::Relaxed)
        }
        fn close(&mut self) {}
    }

    /// A track over a [`Hand`] and its feed.
    fn by_hand() -> (RingTrack, Feed, Arc<AtomicU64>) {
        let (t, f, held, _) = by_hand_mixing();
        (t, f, held)
    }

    fn by_hand_mixing() -> (RingTrack, Feed, Arc<AtomicU64>, Arc<AtomicU64>) {
        let (feed, held, mixed) = (Arc::new(parking_lot::Mutex::new(None)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let mut t = RingTrack::new(Box::new(Hand(feed.clone(), held.clone(), mixed.clone())));
        t.open(F);
        let f = feed.lock().take().expect("started");
        (t, f, held, mixed)
    }

    const F: Format = Format { rate: 1000, channels: 1, encoding: Encoding::Pcm16 };

    fn pcm(v: &[i16]) -> Vec<u8> {
        v.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn a_late_start_skips_only_expired_frames_of_unheard_music() {
        let (mut t, mut f, _) = by_hand();
        t.write(&pcm(&[1, 2, 3, 4, 5, 6]), 12.0);
        t.trim_start(6_000);
        assert_eq!(f.available(), 6, "a short ending is never discarded");
        t.trim_start(2_000);
        assert_eq!(t.played_media(), 4.0, "two frame periods at twice normal speed");
        t.play();
        t.trim_start(1_000);
        let mut out = [0; 4];
        assert_eq!(f.pull_i16(&mut out), 4);
        assert_eq!(out, [3, 4, 5, 6]);
        assert_eq!(t.played_media(), 12.0);
    }

    #[test]
    fn a_pull_during_a_position_read_does_not_move_the_playhead_back() {
        // The output pulls the second 24 ms period just as the engine asks for its delay.
        struct PullOnRead(parking_lot::Mutex<Feed>);
        impl AudioOutput for PullOnRead {
            fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> { Ok(want) }
            fn start(&mut self, _: Feed) -> Result<(), String> { unreachable!() }
            fn pause(&mut self) {}
            fn resume(&mut self) {}
            fn close(&mut self) {}
            fn latency_us(&self) -> u64 {
                let mut feed = self.0.lock();
                if feed.available() != 0 {
                    assert_eq!(feed.pull_i16(&mut [0; 24]), 24);
                }
                24_000
            }
        }
        let (mut t, mut f, _) = by_hand();
        t.write(&pcm(&[1; 48]), 48.0);
        t.play();
        assert_eq!(f.pull_i16(&mut [0; 24]), 24);
        t.output = Box::new(PullOnRead(parking_lot::Mutex::new(f)));
        assert_eq!(t.played_media(), 24.0, "only the first period has played");
        assert_eq!(t.played_media(), 24.0);
    }

    #[test]
    fn playhead_follows_pace_changes() {
        let (mut t, mut f, _) = by_hand();
        // 100 frames for 100 of song time, then 100 for 200 (2x speed).
        t.write(&pcm(&[1000; 100]), 100.0);
        t.write(&pcm(&[1000; 100]), 200.0);
        let mut out = vec![0f32; 150];
        assert_eq!(f.pull(&mut out), 150);
        assert!((t.played_media() - 200.0).abs() < 1e-9, "{}", t.played_media());
        assert!((out[0] - 1000.0 / 32768.0).abs() < 1e-6);
        t.flush();
        assert_eq!(t.played_media(), 0.0);
        assert!(t.is_empty(), "a flush drops what was unplayed");
        let mut out = vec![1f32; 10];
        assert_eq!(f.pull(&mut out), 0);
        assert!(out.iter().all(|&v| v == 0.0), "silence when there is nothing");
    }

    /// Frames slipped in or left out play the music slower or faster, and the place heard is the song
    /// frame the device plays, to the frame.
    #[test]
    fn slips_keep_the_place_heard_exact() {
        // (frames slipped per frame, ms owed, frames written for 3000 of song).
        for (rate, owed_ms, written) in [(0.01, 0.0, 3030), (-0.01, 0.0, 2970), (0.0, 50.0, 3050), (0.0, -50.0, 2950)] {
            let (mut t, mut f, _) = by_hand();
            t.write(&pcm(&[0; 1]), 1.0);
            t.set_slip(rate, owed_ms, 0.02);
            // Each sample says which song frame it is.
            let song: Vec<i16> = (1..3001).collect();
            for chunk in song.chunks(100) {
                t.write(&pcm(chunk), 100.0);
            }
            assert!(t.written.ring.abs_diff(written + 1) <= 1, "{rate} {owed_ms}: {} written", t.written.ring);
            let mut out = vec![0f32; 37];
            while f.pull(&mut out) == out.len() {
                let heard = out[out.len() - 1] * 32768.0;
                let off = t.played_media() - 1.0 - heard as f64;
                assert!(off.abs() <= 1.0, "{rate} {owed_ms}: at {heard} the place is {off} frames off");
            }
            let slipped = t.written.ring as f64 - 3001.0;
            assert!((t.slipped().heard_ms - slipped).abs() < 1e-6, "{rate} {owed_ms}: {:?}", t.slipped());
        }
    }

    /// Catching up an output's late start keeps the place of music the card
    /// holds. The jump first appears at the blend, and is not owed twice.
    #[test]
    fn a_late_start_blends_in_after_the_frames_the_card_took() {
        let (mut t, mut f, held) = by_hand();
        let song: Vec<i16> = (0..500).collect();
        t.write(&pcm(&song), 500.0);
        assert_eq!(f.pull_i16(&mut [0; 100]), 100);
        held.store(30_000, Ordering::Relaxed);
        t.set_slip(0.0, -80.0, 0.005);
        t.catch_up();
        let at = t.freeze(Remake::Same);
        assert_eq!(at, 180);
        // The chain runs to the next packet boundary.
        assert_eq!(t.cut(at + 5), 185.0);
        t.write(&pcm(&song[185..]), 315.0);
        assert_eq!(t.played_media(), 70.0);
        assert_eq!(t.slipped().ahead_ms, -80.0);
        held.store(0, Ordering::Relaxed);
        let mut out = [0; 20];
        assert_eq!(f.pull_i16(&mut out), 20);
        assert!(!f.flushed());
        assert_eq!(&out[..5], &song[100..105]);
        assert_eq!(&out[10..], &song[190..200]);
        assert_eq!(t.played_media(), 200.0);
        assert_eq!(t.slipped().heard_ms, -80.0);
        assert_eq!(t.slipped().owed_ms, 0.0);
    }

    #[test]
    fn pull_reports_flush() {
        let (mut t, mut f, _) = by_hand();
        t.write(&pcm(&[1000; 100]), 100.0);
        let mut out = vec![0f32; 10];
        f.pull(&mut out);
        assert!(!f.flushed(), "nothing was dropped yet");
        t.flush();
        t.write(&pcm(&[-1000; 100]), 100.0);
        assert_eq!(f.pull(&mut out), 10);
        assert!(f.flushed(), "the pull after a flush says so");
        assert!(out.iter().all(|&v| v < 0.0), "and holds only the new music");
        f.pull(&mut out);
        assert!(!f.flushed(), "once");
    }

    // At 1 kHz a five-millisecond blend has five intermediate samples.
    // The old and new endpoints are one more step away on either side.
    fn check_blend(out: &[f32], old: impl Fn(usize) -> f32, new: f32) {
        for (k, weight) in [1.0, 2.0, 3.0, 4.0, 5.0].into_iter().enumerate() {
            let want = ((6.0 - weight) * old(k) + weight * new) / 6.0;
            assert!((out[k] - want).abs() < 1e-6, "blend frame {k}: {}, expected {want}", out[k]);
        }
        assert!(out[5..].iter().all(|&v| v == new), "then the new music");
    }

    #[test]
    fn cuts() {
        let (mut t, mut f, _) = by_hand();
        t.write(&pcm(&[16384; 200]), 200.0);
        let mut out = vec![0f32; 200];
        assert_eq!(f.pull(&mut out[..40]), 40);
        let at = t.freeze(Remake::Sound);
        assert_eq!(at, 40, "the first frame no pull took");
        assert_eq!(f.pull(&mut out[40..60]), 0, "and none takes it before the cut");
        assert_eq!(t.cut(at), 40.0, "the song time before it");
        t.write(&pcm(&[-16384; 100]), 100.0);
        assert_eq!(f.pull(&mut out[40..140]), 100);
        check_blend(&out[40..140], |_| 0.5, -0.5);
        assert!((t.played_media() - 140.0).abs() < 1e-9, "{}", t.played_media());

        // Cut behind device takes back what it did not play.
        let (mut t, mut f, held) = by_hand();
        t.write(&pcm(&[16384; 1000]), 1000.0);
        let mut out = vec![0f32; 600];
        assert_eq!(f.pull(&mut out), 600);
        // It played 300 of the 600 it took.
        held.store(300_000, Ordering::Relaxed);
        let at = t.freeze(Remake::Ending);
        assert!((150..=300).contains(&at), "from a little before what it played: {at}");
        t.cut(at);
        let new: Vec<i16> = (0..700).map(|k| k as i16).collect();
        t.write(&pcm(&new), 700.0);
        let mut out = vec![0f32; 100];
        assert_eq!(f.pull(&mut out), 100);
        assert!(f.flushed(), "the device is told to drop what it holds");
        // 700 taken, 300 played.
        f.rewind(400);
        assert_eq!(f.pull(&mut out), 100);
        assert_eq!((out[0] * 32768.0).round() as u64, 300 - at, "and plays on from where it got to, in the new music");

        // A cut ahead of the ear in what the device holds (an ending planned again from there): it drops
        // what it holds and plays on from where it got to, the music up to the cut, then the new. It jumped
        // to the cut, the music between lost.
        let (mut t, mut f, held) = by_hand();
        let old: Vec<i16> = (0..1000).collect();
        t.write(&pcm(&old), 1000.0);
        let mut out = vec![0f32; 600];
        assert_eq!(f.pull(&mut out), 600);
        held.store(300_000, Ordering::Relaxed);
        assert!(t.freeze(Remake::Ending) <= 300);
        t.cut(450);
        t.write(&pcm(&[-16384; 700]), 700.0);
        let mut out = vec![0f32; 200];
        assert_eq!(f.pull(&mut out), 200);
        assert!(f.flushed(), "the device is told to drop what it holds");
        // 800 taken, 300 played.
        f.rewind(500);
        assert_eq!(f.pull(&mut out), 200);
        let got: Vec<i32> = out.iter().map(|v| (v * 32768.0).round() as i32).collect();
        assert_eq!(got[..150], (300..450).collect::<Vec<i32>>()[..], "from where it got to, the music up to the cut");
        check_blend(&out[150..], |k| (450 + k) as f32 / 32768.0, -0.5);

        // A device holding more than a quarter second, most of it mixed already (Bluetooth's way to the
        // ear), changes in place: dropping it would not be heard sooner.
        let (mut t, mut f, held, mixed) = by_hand_mixing();
        t.write(&pcm(&[16384; 1000]), 1000.0);
        let mut out = vec![0f32; 600];
        assert_eq!(f.pull(&mut out), 600);
        held.store(400_000, Ordering::Relaxed);
        mixed.store(300_000, Ordering::Relaxed);
        assert_eq!(t.freeze(Remake::Ending), 600, "the first frame no pull took");

        // On a device holding seconds, shallow (draining) or not, a sound change is heard from about where
        // it got to; the same music made again plays them first.
        for shallow in [false, true] {
            for (why, from) in [(Remake::Sound, 150..=300), (Remake::Same, 600..=600)] {
                let (mut t, mut f, held) = by_hand();
                t.shallow(shallow);
                t.write(&pcm(&[16384; 1000]), 1000.0);
                let mut out = vec![0f32; 600];
                assert_eq!(f.pull(&mut out), 600);
                held.store(300_000, Ordering::Relaxed);
                let at = t.freeze(why);
                assert!(from.contains(&at), "shallow {shallow}, {why:?}: {at}");
            }
        }

        // Pull after a cut behind waits for music.
        let (mut t, mut f, held) = by_hand();
        t.write(&pcm(&[16384; 1000]), 1000.0);
        let mut out = vec![0f32; 600];
        f.pull(&mut out);
        held.store(300_000, Ordering::Relaxed);
        let at = t.freeze(Remake::Ending);
        t.cut(at);
        assert_eq!(f.pull(&mut out), 0);
    }

    #[test]
    fn cuts_at_one_place_blend_from_what_was_there() {
        // Changes one after another with no pull between them are made at one frame: each blends from what
        // the device would have played there, not from the blend of the one before it, which compounded
        // into a click.
        let (mut t, mut f, _) = by_hand();
        t.write(&pcm(&[16384; 200]), 200.0);
        let mut out = vec![0f32; 100];
        assert_eq!(f.pull(&mut out[..40]), 40);
        for level in [-16384, 8192, -8192] {
            let at = t.freeze(Remake::Sound);
            assert_eq!(at, 40, "the first frame no pull took");
            t.cut(at);
            t.write(&pcm(&[level; 100]), 100.0);
        }
        assert_eq!(f.pull(&mut out[40..]), 60);
        check_blend(&out[40..], |_| 0.5, -0.25);
    }

    #[test]
    fn a_16_bit_ring_gives_the_same_samples() {
        // Every 16-bit value, float music beyond full scale, a blend and a wrap: what a 16-bit device
        // pulls is the same from either ring.
        let format = OutputFormat { rate: 8_000, channels: 1, bits: 0 };
        let rings = [false, true].map(|short| Arc::new(Ring::new(format, std::thread::current(), 0, short)));
        let every: Vec<i16> = (i16::MIN..=i16::MAX).collect();
        let loud: Vec<f32> = (0..9_000).map(|i| (i as f32 * 0.37).sin() * 1.2).collect();
        let got = rings.each_ref().map(|r| {
            let mut feed = Feed::new(r.clone());
            let mut out = Vec::new();
            let mut at = 0;
            let mut step = |frames: u64| {
                at += frames;
                r.write.store(at, Ordering::Release);
                let mut part = vec![0i16; frames as usize];
                assert_eq!(feed.pull_i16(&mut part) as u64, frames);
                out.extend(part);
                at
            };
            let w = step(put(r, 0, None, &every, |v| v));
            let w = step(put(r, w, None, &loud, |v| v));
            put(r, w, None, &every[..500], |v| v);
            let w = step(put(r, w, Some((0, 400)), &every[40_000..41_000], |v| v));
            assert!(put(r, w, None, &every, |v| v) as usize == every.len() && w + every.len() as u64 > r.frames, "wraps");
            step(every.len() as u64);
            out
        });
        assert_eq!(got[0][..every.len()], every[..]);
        assert!(got[0] == got[1]);
    }

    #[test]
    fn changes_keep_the_ring() {
        // A sound change between a new stream's announcement and its first buffer (the ring full) has
        // nothing of that stream to make again: what the ring holds of the one before plays on, whole.
        use nori_player::engine::Downstream;
        use nori_player::pipeline::{ChainSettings, Sink, Sound};
        let (feed, held) = (Arc::new(parking_lot::Mutex::new(None)), Arc::new(AtomicU64::new(0)));
        let mut track = RingTrack::new(Box::new(Hand(feed.clone(), held, Arc::default())));
        // Both streams on a device at 1 kHz: the second converts, the device stays.
        track.max_rate = 1000;
        let mut sink = Sink::new(nori_player::burst::BUFFER_US, ChainSettings::default(), track);
        sink.configure(Format { rate: 2000, ..F });
        assert_eq!(sink.handle_buffer(&pcm(&[1000; 2000]), 0, 0), (true, 4000));
        sink.configure(F);
        let f = feed.lock().take().expect("started");
        let held = f.available();
        assert!(held > 900, "the first stream, resampled to the device: {held}");
        sink.change(ChainSettings { sound: Sound { preamp_db: -6.0, ..Sound::default() }, ..ChainSettings::default() });
        assert_eq!(f.available(), held, "all of it still there");

        // New format after a change plays the input made again.
        let (feed, held) = (Arc::new(parking_lot::Mutex::new(None)), Arc::new(AtomicU64::new(0)));
        let mut track = RingTrack::new(Box::new(Hand(feed.clone(), held, Arc::default())));
        track.max_rate = 1000;
        let mut sink = Sink::new(nori_player::burst::BUFFER_US, ChainSettings::default(), track);
        sink.configure(F);
        assert_eq!(sink.handle_buffer(&pcm(&[1000; 3000]), 0, 0), (true, 6000));
        let mut f = feed.lock().take().expect("started");
        let mut out = vec![0f32; 1000];
        assert_eq!(f.pull(&mut out), 1000);
        sink.change(ChainSettings { speed: 2.0, ..ChainSettings::default() });
        // The next song, in another format the device converts.
        sink.configure(Format { rate: 2000, ..F });
        sink.fill();
        let mut out = vec![0f32; 3000];
        let rest = f.pull(&mut out);
        assert!((900..=1100).contains(&rest), "the last 2000 frames at twice the speed: {rest}");
    }

    /// A device pulling on its own thread while the engine writes, flushes and makes music again from
    /// before and after what it took. Under Miri (`cargo miri test -p nori-engine --lib pulls_and`) this
    /// checks the two never touch a slot at once.
    #[test]
    fn pulls_and_rewrites_never_meet() {
        let (mut t, mut f, held) = by_hand();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let (pulled, first_pull) = std::sync::mpsc::channel();
        let puller = std::thread::spawn(move || {
            let mut first = true;
            let mut out = [0f32; 300];
            while !done.load(Ordering::Relaxed) {
                let n = f.pull(&mut out);
                assert!(out[..n].iter().all(|v| v.abs() <= 1.0), "music as written: {out:?}");
                if first && n > 0 {
                    first = false;
                    pulled.send(()).unwrap();
                }
                if f.flushed() && n > 2 {
                    f.rewind(2);
                }
            }
        });
        let rounds = if cfg!(miri) { 60 } else { 20_000 };
        for k in 0..rounds {
            if t.queued_bytes() < 4_000 {
                t.write(&pcm(&[k as i16; 300]), 300.0);
            }
            match k % 7 {
                0 => t.flush(),
                3 | 5 => {
                    held.store(if k % 7 == 3 { 400_000 } else { 0 }, Ordering::Relaxed);
                    let at = t.freeze(Remake::Ending);
                    t.cut(at);
                    // Made again at once, over what a pull may be taking.
                    t.write(&pcm(&[-(k as i16); 600]), 600.0);
                    // The writer could otherwise finish every round before the puller ever runs.
                    if k == 3 && first_pull.recv_timeout(nori_testdir::STUCK).is_err() {
                        stop.store(true, Ordering::Relaxed);
                        panic!("the device never pulled music");
                    }
                }
                _ => {}
            }
        }
        stop.store(true, Ordering::Relaxed);
        puller.join().expect("the puller saw only whole samples");
    }

    #[test]
    fn a_dry_ring_warns_once_and_recovers() {
        let (mut t, mut f, _) = by_hand();
        let mut out = [0.0; 100];
        assert_eq!(f.pull(&mut out), 0);
        assert_eq!(t.take_warning(), None, "before the first write");
        t.write(&pcm(&[16384; 60]), 60.0);
        assert_eq!(f.pull(&mut out), 60);
        assert!(out[60..].iter().all(|&s| s == 0.0));
        assert!(t.take_warning().unwrap().contains("ran out of music"));
        assert_eq!(f.pull(&mut out), 0);
        assert_eq!(t.take_warning(), None);
        assert_eq!(t.underruns(), 2);
        t.flush();
        assert_eq!(f.pull(&mut out), 0);
        assert!(out.iter().all(|&s| s == 0.0));
        assert_eq!(t.underruns(), 2, "a seek is waiting for its first write");
        t.write(&pcm(&[8192; 100]), 100.0);
        assert_eq!(f.pull(&mut out), 100);
        assert!(out.iter().all(|&s| s == 0.25));
        assert_eq!(f.pull(&mut out), 0);
        assert_eq!(t.underruns(), 3, "a dry pull after the new music counts");
    }

    #[test]
    fn fade_runs_in_pulls() {
        let (mut t, mut f, _) = by_hand();
        t.write(&pcm(&[16384; 200]), 200.0);
        t.ramp(None, 0.0, 100);
        let mut out = vec![0f32; 200];
        f.pull(&mut out);
        assert!((out[0] - 0.5 * 0.99).abs() < 1e-3, "{}", out[0]);
        assert!((out[49] - 0.25).abs() < 1e-2, "half way down: {}", out[49]);
        assert!(out[100..].iter().all(|&v| v == 0.0), "down and staying down");
    }

    /// A device pulling ahead of the engine's clock stops at the bottom of a fade to silence: the music
    /// after it waits for the switch that replaces it, so no silence is taken past the fade.
    #[test]
    fn a_fade_to_silence_waits_at_its_bottom() {
        let (mut t, mut f, _) = by_hand();
        t.write(&pcm(&[16384; 300]), 300.0);
        t.ramp(None, 0.0, 100);
        let mut out = vec![1f32; 200];
        let down = f.pull(&mut out);
        assert!((100..=101).contains(&down), "the fade, then nothing: {down}");
        assert!(out[100..].iter().all(|&v| v == 0.0));
        assert_eq!(f.pull(&mut out), 0, "still at the bottom");
        assert_eq!(t.underruns(), 0, "waiting at the bottom is no underrun");
        // The switch: new music, and up again.
        t.flush();
        t.write(&pcm(&[8192; 100]), 100.0);
        t.ramp(None, 1.0, 0);
        t.tell_flush();
        assert_eq!(f.pull(&mut out), 100);
        assert!((out[0] - 0.25).abs() < 1e-6, "the new music, at once: {}", out[0]);
        // A pause's fade that comes back up plays on from its bottom.
        t.write(&pcm(&[16384; 200]), 200.0);
        t.ramp(None, 0.0, 50);
        let down = f.pull(&mut out);
        t.ramp(None, 1.0, 0);
        assert_eq!(f.pull(&mut out), 200 - down, "nothing of the music after the bottom was lost");
    }
}
