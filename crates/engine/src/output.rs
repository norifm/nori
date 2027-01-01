//! The sound card side. A platform implements [`AudioOutput`] and calls [`Feed::pull`] from the device
//! thread. The feed reads a lock-free ring of float samples (device rate and channels) that the engine
//! fills in bursts: pulling never blocks, allocates or locks. [`RingTrack`] converts the chain's audio
//! into the ring, resampling only when the device will not take the stream's rate, and maps ring frames
//! back to song time for the playhead.

use nori_player::key::ItemKey;
use std::cell::UnsafeCell;
use std::collections::VecDeque;
use std::sync::atomic::{fence, AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::Thread;

pub use nori_player::outputs::OutputKind;

use nori_player::automix::resample::{Resampler, Tables};
use nori_player::burst::{BUFFER_US, LOW_US, SHORT_BUFFER_US};
use nori_player::pcm::{Encoding, Finish, Fold, Format};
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
    /// The rate the system mixes at, Hz, where it converts a slower stream itself, all the time it plays
    /// (0: unknown, or no such cost). Such a stream is converted here instead, within the bursts.
    fn mixer_rate(&self) -> u32 {
        0
    }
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
    /// Music the device still holds, µs, without the time a sample takes from there to the ear.
    fn held_us(&self) -> u64 {
        self.latency_us()
    }
    /// Said before closing for a new format: a device that takes it in its stream goes on after what it
    /// holds at the next opening, one jumped away from music crosses over. Any other closing lets that go.
    fn goes_on(&mut self) {}
    /// Another output plays: the next opening comes in beside it, silent until its own music is at the ear
    /// ([`Direct::came_in_ms`]), as [`Beside`] says; None: it no longer does. False where one cannot.
    fn beside(&mut self, _how: Option<Beside>) -> bool {
        false
    }
    /// How far ahead the ring is filled, µs: a few seconds, unless the device's own side of the ring sleeps
    /// longer than that.
    fn ahead_us(&self) -> i64 {
        SHORT_BUFFER_US
    }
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
    /// The output as one the engine moves the music into itself, if it is one.
    fn direct(&self) -> Option<&dyn Direct> {
        None
    }
    fn direct_mut(&mut self) -> Option<&mut dyn Direct> {
        None
    }
    fn close(&mut self);
}

/// An output holding seconds that has no thread of its own: the engine writes a few buffers into the ring
/// and has the output take them ([`Direct::step`]), so the only finished music is in the device. What the
/// device took cannot be read back: music to be replaced is made again from the frame it says
/// ([`Direct::replaceable`]), which the engine then starts the ring at ([`Direct::replace`]). Frames are
/// ring frames.
pub trait Direct {
    /// Does what is due: takes music from the ring, moves a fade or a handover on.
    fn step(&mut self);
    /// When the next step is due, ms from now.
    fn step_in_ms(&self) -> Option<i64>;
    /// The frame heard now.
    fn heard(&self) -> u64;
    /// Frames it takes now, besides what the ring holds.
    fn room(&self) -> u64;
    /// What it holds full, µs, and the most it was opened with.
    fn holds_us(&self) -> i64;
    fn opened_us(&self) -> i64;
    /// The first frame that can be replaced, getting ready to (a second track opens).
    fn replaceable(&mut self) -> u64;
    /// The ring starts again at `frame`, the first the last [`Direct::replaceable`] said, or one after it.
    fn replace(&mut self, frame: u64);
    /// Nothing is replaced after [`Direct::replaceable`].
    fn unreplaced(&mut self);
    /// What it was given is gone or to be made again: from [`Direct::replaceable`], it takes nothing till then.
    fn wants_again(&self) -> bool;
    /// What it wants again cannot be made: it goes on with what the ring gives next.
    fn go_on(&mut self);
    /// A replacement is on its way to the ear: the next would start it over.
    fn replacing(&self) -> bool;
    /// A flush now crosses over from the music heard to what is written next: a jump needs no fade around it.
    fn crosses(&self) -> bool;
    /// Opened beside another output ([`AudioOutput::beside`]): that one is to be silent from now on, in so
    /// many ms, as this one is heard then or has long been waited for.
    fn came_in_ms(&self) -> Option<i64> {
        None
    }
}

/// How an output opened beside another takes the music over from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beside {
    /// With other music, as soon as it can be heard.
    Soon,
    /// With the same music: its first frame is heard so many µs from now there.
    Heard(i64),
}

/// Music a device still holds as the next song's packets follow it in its stream, µs: opening that song takes less.
const HAND_ON_US: i64 = 250_000;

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
/// Ring room beyond what it is filled to and what the device gives back ([`AudioOutput::rewind_us`]):
/// resampler rounding, and the route's own latency (a Bluetooth link's), as a sound change blends in from
/// the music at the ear.
const SLACK_US: i64 = 1_000_000;
/// About how soon a replacement is heard on a [`Direct`] output, µs.
const HANDED_US: i64 = 300_000;
/// The ring of an output the engine moves its music into ([`Direct`]), µs and frames besides: what is on its
/// way to the device, and past a full one.
const STAGE_US: i64 = 500_000;
const STAGE_FRAMES: u64 = 8_192;
/// Frames of a song written at a time into such a ring.
const STAGE_PIECE: usize = 4_096;
/// A flush reaches the device ([`AudioOutput::flush`]) once this much new music is in the ring, or at
/// the turn's end: told at once, a deep device found the ring empty and waited a tick (a phone's track
/// waits for a quarter second of music before starting).
const TELL_FLUSH_US: i64 = 300_000;

/// How often the music in a ring changes between 16-bit and float samples at most ([`Ring::hold`]).
const TURNS: usize = 8;

/// Room for a ring's samples in one of the types it holds, there only while music of that type is.
struct Store<T> {
    cells: AtomicPtr<UnsafeCell<T>>,
    len: usize,
}

impl<T: Copy + Default> Store<T> {
    fn new(len: usize) -> Store<T> {
        Store { cells: AtomicPtr::new(std::ptr::null_mut()), len }
    }

    /// Its cells, none while it is not there.
    ///
    /// # Safety
    /// For the writer, or within a pull ([`Ring::pulling`] set before): the writer frees them only once no
    /// pull that saw them is under way.
    unsafe fn cells(&self) -> &[UnsafeCell<T>] {
        let cells = self.cells.load(Ordering::Acquire);
        if cells.is_null() {
            return &[];
        }
        // SAFETY: made of a slice this long by `make`, and not freed yet (the caller's promise).
        unsafe { std::slice::from_raw_parts(cells, self.len) }
    }

    /// The writer's: makes room, untouched pages of it costing nothing.
    fn make(&self) {
        if self.cells.load(Ordering::Relaxed).is_null() {
            let cells = Box::into_raw(vec![T::default(); self.len].into_boxed_slice());
            self.cells.store(cells.cast(), Ordering::Release);
        }
    }

    /// The writer's: gives the room back, after `quiet` waited out a pull that may read it.
    fn free(&self, quiet: impl FnOnce()) {
        let cells = self.cells.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !cells.is_null() {
            quiet();
            // SAFETY: the slice `make` let go of, which nobody can find any more. `UnsafeCell<T>` is a `T`.
            drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(cells.cast::<T>(), self.len)) });
        }
    }
}

impl<T> Drop for Store<T> {
    fn drop(&mut self) {
        let cells = *self.cells.get_mut();
        if !cells.is_null() {
            // SAFETY: as in `free`; nobody else has it.
            drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(cells.cast::<T>(), self.len)) });
        }
    }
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
    /// The samples, interleaved, frame `f` at `f % frames` of the store its music is in: 16-bit songs nothing
    /// changes as they are, all else in float whatever the device takes. Only what it pulls is rounded.
    short: Store<i16>,
    float: Store<f32>,
    /// The frames from which on the music is in the other store ([`turn`]), in no order.
    turns: [AtomicU64; TURNS],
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
    fn new(format: OutputFormat, engine: Thread, frames: u64) -> Ring {
        Ring {
            short: Store::new(frames as usize * format.channels),
            float: Store::new(frames as usize * format.channels),
            turns: [const { AtomicU64::new(NO_TURN) }; TURNS],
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

    /// Whether the music at `frame` is in float (None: none was written there or before), and the frame up to
    /// which it is.
    fn held(&self, frame: u64) -> (Option<bool>, u64) {
        let (mut last, mut until) = (None, u64::MAX);
        for t in &self.turns {
            let t = t.load(Ordering::Acquire);
            if t == NO_TURN {
                continue;
            }
            match t >> 1 {
                from if from > frame => until = until.min(from),
                _ => last = last.max(Some(t)),
            }
        }
        (last.map(|t| t & 1 == 1), until)
    }

    /// The writer's: music goes in from frame `at` on, in float or 16-bit samples. Returns whether it is to
    /// be written in float, which it may be all the same. Called before each write.
    fn hold(&self, at: u64, float: bool) -> bool {
        let turns = || self.turns.iter().map(|t| t.load(Ordering::Relaxed)).filter(|&t| t != NO_TURN);
        if turns().nth(1).is_some() {
            // Those before the one the oldest frame still in the ring is after.
            let oldest = at.saturating_sub(self.frames);
            let needed = turns().filter(|t| t >> 1 <= oldest).max().unwrap_or(0);
            self.turns.iter().filter(|t| t.load(Ordering::Relaxed) < needed).for_each(|t| t.store(NO_TURN, Ordering::Release));
        }
        let was = self.held(at).0;
        // Float holds all there is: one turn is kept free to go to it.
        let float = float || was == Some(true) && turns().count() + 2 > TURNS;
        if was != Some(float) {
            if float { self.float.make() } else { self.short.make() }
            let free = self.turns.iter().find(|t| t.load(Ordering::Relaxed) == NO_TURN).expect("one is kept free");
            free.store(turn(at, float), Ordering::Release);
        }
        if turns().all(|t| t & 1 == 1) {
            self.short.free(|| self.quiet());
        } else if turns().all(|t| t & 1 == 0) {
            self.float.free(|| self.quiet());
        }
        float
    }

    /// The writer's: the music from frame `at` on, which no pull may take, is written anew.
    fn forget_from(&self, at: u64) {
        self.turns.iter().filter(|t| t.load(Ordering::Relaxed) >> 1 >= at).for_each(|t| t.store(NO_TURN, Ordering::Release));
    }

    /// The writer's own call, the reader being on its thread ([`Direct`]): both go on from `frame`.
    fn start_at(&self, frame: u64) {
        self.forget_from(frame);
        self.write.store(frame, Ordering::Release);
        self.discard.store(frame, Ordering::Release);
        self.read.store(frame, Ordering::Release);
        self.limit.store(frame, Ordering::Release);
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

/// Samples rounded at a time.
const BLOCK: usize = 512;

/// An entry of [`Ring::turns`]: from `frame` on in float, or in 16 bits.
fn turn(frame: u64, float: bool) -> u64 {
    frame << 1 | float as u64
}

const NO_TURN: u64 = u64::MAX;

/// A sample as a device takes it, made of a run of the ring's: `music`, whole frames of `channels` from the
/// ring's `frame` on, times `gain`.
trait Taken: Copy + Default {
    fn short(music: &[i16], channels: usize, frame: u64, gain: f32, out: &mut [Self]);
    fn float(music: &[f32], channels: usize, frame: u64, gain: f32, out: &mut [Self]);
}

impl Taken for f32 {
    fn short(music: &[i16], _: usize, _: u64, gain: f32, out: &mut [f32]) {
        let unit = gain / 32768.0;
        out.iter_mut().zip(music).for_each(|(o, &m)| *o = m as f32 * unit);
    }

    fn float(music: &[f32], _: usize, _: u64, gain: f32, out: &mut [f32]) {
        if gain == 1.0 {
            out.copy_from_slice(music);
        } else {
            out.iter_mut().zip(music).for_each(|(o, &m)| *o = m * gain);
        }
    }
}

impl Taken for i16 {
    fn short(music: &[i16], channels: usize, frame: u64, gain: f32, out: &mut [i16]) {
        if gain == 1.0 {
            out.copy_from_slice(music);
        } else {
            leveled(music, |m| m as f32 / 32768.0 * gain, channels, frame, out, Finish::samples_16);
        }
    }

    fn float(music: &[f32], channels: usize, frame: u64, gain: f32, out: &mut [i16]) {
        if gain == 1.0 {
            Finish::samples_16(music, channels, frame, out);
        } else {
            leveled(music, |m| m * gain, channels, frame, out, Finish::samples_16);
        }
    }
}

impl Taken for [u8; 3] {
    fn short(music: &[i16], channels: usize, frame: u64, gain: f32, out: &mut [[u8; 3]]) {
        if gain == 1.0 {
            Finish::widened(music, out);
        } else {
            leveled(music, |m| m as f32 / 32768.0 * gain, channels, frame, out, Finish::samples_24);
        }
    }

    fn float(music: &[f32], channels: usize, frame: u64, gain: f32, out: &mut [[u8; 3]]) {
        if gain == 1.0 {
            Finish::samples_24(music, channels, frame, out);
        } else {
            leveled(music, |m| m * gain, channels, frame, out, Finish::samples_24);
        }
    }
}

/// `music` at another level, `finish`ed.
fn leveled<T: Copy, S>(music: &[T], level: impl Fn(T) -> f32, channels: usize, frame: u64, out: &mut [S], finish: fn(&[f32], usize, u64, &mut [S])) {
    let mut block = [0f32; BLOCK];
    let most = (BLOCK / channels).max(1) * channels;
    for (k, (music, out)) in music.chunks(most).zip(out.chunks_mut(most)).enumerate() {
        let block = &mut block[..music.len()];
        block.iter_mut().zip(music).for_each(|(b, &m)| *b = level(m));
        finish(block, channels, frame + (k * most / channels) as u64, out);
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

    /// Lets go of `frames` not pulled yet; returns how many there were.
    pub fn skip(&mut self, frames: u64) -> u64 {
        let r = &*self.ring;
        let n = frames.min(r.filled());
        r.read.store(r.read_at() + n, Ordering::Release);
        n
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

    /// [`Feed::pull`] in 16 bits: a 16-bit song nothing changed as it is, all else rounded and dithered
    /// ([`Finish`]).
    pub fn pull_i16(&mut self, out: &mut [i16]) -> usize {
        self.pull_as(out)
    }

    /// [`Feed::pull_i16`] in 24 bits, packed.
    pub fn pull_i24(&mut self, out: &mut [[u8; 3]]) -> usize {
        self.pull_as(out)
    }

    fn pull_as<S: Taken>(&mut self, out: &mut [S]) -> usize {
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
        let (n, resting) = self.give(at, n, out);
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

    /// Frames `at..at + n` of the ring, within a pull, at the fade's level into `out`: the frames given, and
    /// whether a fade down rests there.
    fn give<S: Taken>(&mut self, at: u64, n: u64, out: &mut [S]) -> (u64, bool) {
        let ring = self.ring.clone();
        let r = &*ring;
        let ch = r.channels;
        // SAFETY: within a pull.
        let (short, float) = unsafe { (r.short.cells(), r.float.cells()) };
        let mut i = 0;
        while i < n {
            // As far as it is of one type, up to the ring's end.
            let from = at + i;
            let (is_float, until) = r.held(from);
            let slot = (from % r.frames) as usize * ch;
            let run = (n - i).min(until - from).min(r.frames - from % r.frames) as usize * ch;
            let out = &mut out[i as usize * ch..][..run];
            // SAFETY: the caller's frames, before `write`, with the pull said to be under way.
            let given = unsafe {
                match (is_float, float.get(slot..slot + run), short.get(slot..slot + run)) {
                    (Some(true), Some(music), _) => self.at_level(shared(music), from, out, S::float),
                    (Some(false), _, Some(music)) => self.at_level(shared(music), from, out, S::short),
                    // Older than what the ring still holds.
                    _ => {
                        out.fill(S::default());
                        run
                    }
                }
            };
            i += (given / ch) as u64;
            if self.rests && self.gain == 0.0 {
                return (i, true);
            }
        }
        (n, false)
    }

    /// One run of the music, from the ring's `frame` on, at the fade's level into `out`; returns the samples
    /// given: all, unless a fade down came to rest.
    fn at_level<T, S>(&mut self, music: &[T], frame: u64, out: &mut [S], write: fn(&[T], usize, u64, f32, &mut [S])) -> usize {
        let ch = self.ring.channels;
        let mut i = 0;
        // A fade, frame by frame.
        while i < music.len() && self.gain != self.target {
            self.gain += self.step;
            if (self.step > 0.0 && self.gain > self.target) || (self.step < 0.0 && self.gain < self.target) || self.step == 0.0 {
                self.gain = self.target;
            }
            write(&music[i..i + ch], ch, frame + (i / ch) as u64, self.gain, &mut out[i..i + ch]);
            i += ch;
        }
        if self.rests && self.gain == 0.0 {
            return i;
        }
        write(&music[i..], ch, frame + (i / ch) as u64, self.gain, &mut out[i..]);
        music.len()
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
    /// Frames let go before a start ([`RingTrack::trim_start`]).
    trimmed: u64,
    /// The frame a [`Direct`] output last said can be replaced.
    frozen: u64,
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
    /// How far ahead the ring is filled ([`AudioOutput::ahead_us`]).
    ahead_us: i64,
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
            trimmed: 0,
            frozen: 0,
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
    /// family, and a slower one the system would convert at its mixer's rate ([`AudioOutput::mixer_rate`]).
    fn wanted(&self, format: Format) -> OutputFormat {
        if self.exact {
            return OutputFormat { rate: format.rate, channels: format.channels, bits: self.bits };
        }
        let rate = nori_player::policy::capped_rate(format.rate, self.max_rate);
        let mixer = self.output.mixer_rate();
        let mixed = rate < mixer && (self.max_rate == 0 || mixer <= self.max_rate);
        OutputFormat { rate: if mixed { mixer } else { rate }, channels: format.channels, bits: 0 }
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
        self.step();
        if std::mem::take(&mut self.wrote) {
            self.output.wrote();
        }
    }

    /// The open output, if the engine moves the music into it itself.
    fn direct(&self) -> Option<&dyn Direct> {
        self.output.direct().filter(|_| self.opened())
    }

    fn direct_mut(&mut self) -> Option<&mut dyn Direct> {
        if self.opened() { self.output.direct_mut() } else { None }
    }

    /// Has such an output do what is due.
    pub(crate) fn step(&mut self) {
        if let Some(d) = self.direct_mut() {
            d.step();
        }
    }

    /// When that is due next, ms from now.
    pub(crate) fn step_in_ms(&self) -> Option<i64> {
        self.direct()?.step_in_ms()
    }

    /// The device wants what it was given made again ([`Direct::wants_again`]).
    pub(crate) fn wants_again(&self) -> bool {
        self.direct().is_some_and(|d| d.wants_again())
    }

    /// Nothing is there to make it of ([`Direct::go_on`]).
    pub(crate) fn go_on(&mut self) {
        if let Some(d) = self.direct_mut() {
            d.go_on();
        }
    }

    /// A replacement is on its way to the ear ([`Direct::replacing`]).
    pub(crate) fn replacing(&self) -> bool {
        self.direct().is_some_and(|d| d.replacing())
    }

    /// [`Direct::crosses`].
    pub(crate) fn crosses(&self) -> bool {
        self.direct().is_some_and(|d| d.crosses())
    }

    /// [`AudioOutput::beside`].
    pub(crate) fn beside(&mut self, how: Option<Beside>) -> bool {
        self.output.beside(how)
    }

    /// [`Direct::came_in_ms`].
    pub(crate) fn came_in_ms(&self) -> Option<i64> {
        self.direct()?.came_in_ms()
    }

    /// Music left before the engine must write more, µs: in the ring, and in the device where the engine
    /// fills that itself.
    pub(crate) fn left_us(&self) -> i64 {
        let device = self.direct().map_or(0, |_| self.output.latency_us().saturating_sub(self.output.mixed_us()) as i64);
        self.filled_us() + device
    }

    /// How long until what is changed now is heard, µs: after what the device holds, or once it is replaced.
    pub(crate) fn reach_us(&self) -> i64 {
        if self.direct().is_some() { self.latency_us().min(HANDED_US) } else { self.latency_us() }
    }

    /// What is left as the engine wakes to write more ([`RingTrack::left_us`]): a shallow device (tuning) is
    /// topped up at half.
    pub(crate) fn low_us(&self) -> i64 {
        let ahead = self.direct().map(|d| d.holds_us() + STAGE_US).or(self.open_card().map(|o| o.ahead_us));
        WAKE_LOW_US.min(ahead.unwrap_or(BUFFER_US) / 2)
    }

    /// Whether the ring's reader wakes the engine as it runs low; else the engine wakes by its own clock.
    pub(crate) fn wakes_engine(&self) -> bool {
        self.direct().is_none()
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
        self.trimmed = 0;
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
        let from = self.base + self.trimmed;
        if self.playing || r.read_at() != from || frames >= r.filled() { return false }
        r.discard.store(from + frames, Ordering::Release);
        // As in flush, the writer can now reuse the bytes before discard.
        r.quiet();
        self.trimmed += frames;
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

    /// The next song's packets can follow in the device's stream ([`AudioOutput::takes_formats`]), once it has taken
    /// all of the ring: µs until they should ([`HAND_ON_US`]).
    pub(crate) fn hands_on_in_us(&self) -> Option<i64> {
        let taken = self.open_card().is_some_and(|o| o.ring.unread() == 0);
        (taken && self.output.takes_formats()).then(|| self.output.held_us() as i64 - HAND_ON_US)
    }

    /// Lets the device go for the next song's packets, which follow what it holds.
    pub(crate) fn hand_on(&mut self) {
        self.output.goes_on();
        self.output.close();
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

    /// The first sink frame written at or past ring frame `p` (since the flush).
    fn sink_from(&self, p: u64) -> u64 {
        let sink = self.at_ring(p).sink;
        if self.ring_of(sink) < p { sink + 1 } else { sink }
    }

    /// The ring frame (since the flush) the device has played to, and the frames it holds past it.
    fn heard(&self) -> (u64, u64) {
        let Some(o) = self.open_card() else { return (0, 0) };
        if let Some(d) = self.direct() {
            let heard = d.heard();
            return (heard.saturating_sub(self.base), o.ring.read_at().saturating_sub(heard));
        }
        let (taken, held) = o.taken_and_held(self.base, self.output.as_ref());
        (taken.saturating_sub(held), held.min(taken))
    }
}

/// What `r` held from frame `at` (past `write`) on is blended into what replaces it, `n` frames, in `old`: its
/// first `kept` frames, of a cut at the same place, stay.
fn slots_into(r: &Ring, at: u64, kept: u64, n: u64, old: &mut Vec<f32>) {
    old.truncate(kept.min(n) as usize * r.channels);
    for f in at + (old.len() / r.channels) as u64..at + n {
        let slots = (f % r.frames) as usize * r.channels..;
        // SAFETY: past `write`, where only the writer goes (`Ring`), which is the caller.
        unsafe {
            match r.held(f).0 {
                Some(true) => old.extend_from_slice(shared(&r.float.cells()[slots][..r.channels])),
                Some(false) => old.extend(shared(&r.short.cells()[slots][..r.channels]).iter().map(|&v| v as f32 / 32768.0)),
                None => old.resize(old.len() + r.channels, 0.0),
            }
        }
    }
}

/// A sample written into a ring, as the sink or the resampler has it.
trait Given: Copy {
    /// It is of 16 bits, which the ring may hold as they are.
    const SHORT: bool;
    fn float(self) -> f32;
    fn short(self) -> i16;
}

impl Given for [u8; 2] {
    const SHORT: bool = true;
    #[inline(always)]
    fn float(self) -> f32 {
        self.short() as f32 / 32768.0
    }
    #[inline(always)]
    fn short(self) -> i16 {
        i16::from_le_bytes(self)
    }
}

impl Given for [u8; 4] {
    const SHORT: bool = false;
    #[inline(always)]
    fn float(self) -> f32 {
        f32::from_le_bytes(self)
    }
    fn short(self) -> i16 {
        unreachable!("float is held in float")
    }
}

impl Given for f32 {
    const SHORT: bool = false;
    #[inline(always)]
    fn float(self) -> f32 {
        self
    }
    fn short(self) -> i16 {
        unreachable!("float is held in float")
    }
}

/// A blend under way: frames done, of how many, and what the slots held ([`slots_into`]).
type Blending<'a> = Option<(u64, u64, &'a [f32])>;

/// Writes `samples`, whole frames, into `r` from frame `at`, the first of them blended into what was there; returns the
/// frames written.
fn put<T: Given>(r: &Ring, at: u64, blend: Blending, samples: &[T]) -> u64 {
    let ch = r.channels;
    let frames = (samples.len() / ch) as u64;
    if frames == 0 {
        return 0;
    }
    debug_assert!(at + frames <= r.read_at() + r.frames, "the ring overruns its reader");
    // What was in float blends on in it.
    let in_float = r.hold(at, !T::SHORT || blend.is_some() && r.held(at).0 == Some(true));
    // SAFETY: the writer's own.
    let (shorts, floats) = unsafe { (r.short.cells(), r.float.cells()) };
    let mut done = 0;
    if let Some((from, of, old)) = blend {
        // What the device would have played there, blended into what replaces it.
        let mut mixed = [0f32; BLOCK];
        while done < frames && from + done < of {
            let slots = ((at + done) % r.frames) as usize * ch..;
            for (c, m) in mixed[..ch].iter_mut().enumerate() {
                let old = old[(from + done) as usize * ch + c];
                *m = nori_player::pipeline::blended(old, samples[done as usize * ch + c].float(), (from + done) as usize, of as usize);
            }
            // SAFETY: past `write`, where only the writer goes (`Ring`).
            unsafe {
                if in_float {
                    unique(&floats[slots][..ch]).copy_from_slice(&mixed[..ch]);
                } else {
                    Finish::samples_16(&mixed[..ch], ch, at + done, unique(&shorts[slots][..ch]));
                }
            }
            done += 1;
        }
    }
    let rest = &samples[done as usize * ch..frames as usize * ch];
    if in_float {
        lay(r, floats, at + done, rest, T::float);
    } else {
        lay(r, shorts, at + done, rest, T::short);
    }
    frames
}

/// `samples` into `cells` from frame `at`: up to the ring's end, then from its start.
fn lay<T: Copy, S>(r: &Ring, cells: &[UnsafeCell<S>], at: u64, samples: &[T], value: impl Fn(T) -> S) {
    let slot = (at % r.frames) as usize * r.channels;
    let (to_end, from_start) = samples.split_at(samples.len().min(r.frames as usize * r.channels - slot));
    for (slot, run) in [(slot, to_end), (0, from_start)] {
        if !run.is_empty() {
            // SAFETY: past `write`, where only the writer goes (`Ring`).
            let slots = unsafe { unique(&cells[slot..][..run.len()]) };
            slots.iter_mut().zip(run).for_each(|(slot, &b)| *slot = value(b));
        }
    }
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

impl RingTrack {
    /// [`Track::open`], with a ring filled `ahead_us` ahead if the device opens for it.
    pub(crate) fn open_ahead(&mut self, format: Format, ahead_us: i64) {
        let want = self.wanted(format);
        // Another format: a new device (the old one played out, `Track::must_reopen`), or the same one
        // told the format in its stream after what it holds.
        let lead = self.reopens(format) && {
            let lead = self.output.takes_formats();
            self.output.goes_on();
            self.release();
            lead
        };
        if let Card::Closed { ramp } = self.card {
            // The stream picks the format; mixed songs arrive converted by the transition engine.
            let opened = self.output.open(want).and_then(|d| {
                let us = |us: i64| d.rate as u64 * us as u64 / 1_000_000;
                let frames = match self.output.direct() {
                    Some(_) => us(STAGE_US) + STAGE_FRAMES,
                    // A whole burst can arrive while the device still holds the previous one.
                    None => us(ahead_us + SLACK_US + self.output.rewind_us() as i64),
                };
                let ring = Arc::new(Ring::new(d, self.engine.clone(), frames));
                self.output.start(Feed::new(ring.clone()))?;
                Ok((d, ring))
            });
            match opened {
                Ok((device, ring)) => {
                    let ahead_us = self.output.direct().map_or(ahead_us, |d| d.opened_us() + STAGE_US);
                    self.card = Card::Open(Open { ring, ahead_us, warned_underrun: false, device, asked: want, float: self.float_on, format, fold: None, resampler: None, untold: None, lead });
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
}

impl RingTrack {
    /// Writes `data` whole into the ring ([`Track::write`]), which has the room.
    fn put(&mut self, data: &[u8], encoding: Encoding, media: f64) {
        let Card::Open(o) = &mut self.card else { return };
        let (r, d, f) = (o.ring.clone(), o.device, o.format);
        let w = r.write.load(Ordering::Relaxed);
        let ch = d.channels;
        let blend = self.blend.map(|(done, of)| (done, of, &self.blended_from[..]));
        let slipping = self.slipper.active();
        let pattern = self.slipper.pattern();
        let in_frames = data.len() / (f.channels * encoding.width());
        let (frames, slipped) = match (o.resampler.as_mut(), encoding) {
            (None, Encoding::Pcm16) if slipping => (0, self.slipper.run(data.as_chunks::<2>().0, ch, Given::float)),
            (None, Encoding::Pcm16) => (put(&r, w, blend, data.as_chunks::<2>().0), 0),
            (None, Encoding::Float) if slipping => (0, self.slipper.run(data.as_chunks::<4>().0, ch, f32::from_le_bytes)),
            (None, Encoding::Float) => (put(&r, w, blend, data.as_chunks::<4>().0), 0),
            (Some(rs), _) => {
                let (data, encoding) = match &o.fold {
                    Some(fold) => {
                        fold.run(data, encoding, &mut self.folded);
                        (&self.folded[..], Encoding::Float)
                    }
                    None => (data, encoding),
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
                    (put(&r, w, blend, samples), 0)
                }
            }
        };
        let frames = if slipping { put(&r, w, blend, &self.slipper.out[..]) } else { frames };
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
        let sink = before.sink + in_frames as u64;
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
}

impl Track for RingTrack {
    fn open(&mut self, format: Format) {
        self.open_ahead(format, self.output.ahead_us());
    }

    fn ahead_us(&self) -> Option<i64> {
        self.open_card().map(|o| o.ahead_us)
    }

    fn queued_bytes(&self) -> usize {
        let Some(o) = self.open_card() else { return 0 };
        if let Some(d) = self.direct() {
            // The room there is, under what the sink was told the track is filled to.
            let room = d.room() + o.ring.frames.saturating_sub(o.ring.filled() + STAGE_FRAMES);
            let full = o.format.bytes(o.ahead_us);
            return full.saturating_sub((room as u128 * o.format.rate as u128 / o.device.rate as u128) as usize * o.format.frame_bytes());
        }
        (o.ring.unread() as u128 * o.format.rate as u128 / o.device.rate as u128) as usize * o.format.frame_bytes()
    }

    fn write(&mut self, data: &[u8], encoding: Encoding, media: f64) -> usize {
        let Some(o) = self.open_card() else { return data.len() };
        if self.direct().is_none() {
            self.put(data, encoding, media);
            return data.len();
        }
        let (r, fb) = (o.ring.clone(), o.format.channels * encoding.width());
        let most = |frames: usize| (frames as u64 * o.device.rate as u64).div_ceil(o.format.rate as u64) + 4 + frames as u64 / 16;
        let piece = (STAGE_PIECE * fb).min(data.len().max(fb));
        let need = most(piece / fb);
        let mut done = 0;
        while done < data.len() {
            if r.frames - r.filled() < need {
                self.step();
                if r.frames - r.filled() < need {
                    break;
                }
            }
            let to = (done + piece).min(data.len());
            self.put(&data[done..to], encoding, media * (to - done) as f64 / data.len() as f64);
            done = to;
        }
        done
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
        let ready = d.rate as u64 * READY_US as u64 / 1_000_000;
        let (catch_up, next) = (self.catch_up, r.read_at());
        if let Some(out) = self.direct_mut() {
            // The same music goes on after what the device holds, unless it is to skip to its place now.
            let at = if why == Remake::Same && catch_up == 0 { next } else { out.replaceable() };
            self.frozen = at;
            if at + catch_up + ready > self.base + self.written.ring {
                self.catch_up = 0;
            }
            return self.sink_from(at.saturating_sub(self.base) + self.catch_up);
        }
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
        if self.catch_up > 0 && end - at < self.catch_up.saturating_add(ready) {
            self.catch_up = 0;
        }
        self.sink_from(at - self.base + self.catch_up)
    }

    fn given(&self) -> Option<u64> {
        self.direct()?;
        let next = self.open_card().map_or(0, |o| o.ring.read_at().saturating_sub(self.base));
        Some(self.sink_from(next))
    }

    fn cut(&mut self, at: u64) -> f64 {
        let Some((r, d, rate)) = self.open_card().map(|o| (o.ring.clone(), o.device, o.format.rate)) else { return self.written.media };
        let end = self.written;
        let mut p = self.ring_of(at).min(end.ring);
        let mut cut = if p >= end.ring { end } else { self.at_ring(p) };
        let skip = std::mem::take(&mut self.catch_up);
        let direct = self.direct().is_some();
        let fence = if direct { self.frozen } else { r.write.load(Ordering::Acquire) };
        // The chain can reach the requested cut a little later, at the end of
        // a packet. Keep the same jump there, never writing behind the fence.
        let jumped = if skip > 0 && p < end.ring && p >= skip && self.base + p - skip >= fence {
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
        if direct && w < r.read_at() {
            // The device has it: made again from there, into it as it says. What it plays on from is not here
            // to blend with, its own crossfade does that.
            r.start_at(w);
            if let Some(out) = self.direct_mut() {
                out.replace(w);
            }
            (self.blend, self.blend_at) = (None, None);
            self.restart_resampler();
            return cut.media;
        }
        if let Some(out) = self.direct_mut() {
            out.unreplaced();
        }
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
        // Cut there before: blended from what was there first.
        let kept = if self.blend_at == Some(p) { u64::MAX } else { 0 };
        slots_into(&r, w, kept, n, &mut self.blended_from);
        r.forget_from(w);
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
        if self.direct().is_some() {
            self.tell_flush();
        }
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
    Feed::new(Arc::new(Ring::new(format, std::thread::current(), format.rate as u64 * (SHORT_BUFFER_US + SLACK_US) as u64 / 1_000_000)))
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

    /// A device whose system mixes at this rate, and nothing else.
    struct Mixed(u32);

    impl AudioOutput for Mixed {
        fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
            Ok(want)
        }
        fn start(&mut self, _feed: Feed) -> Result<(), String> {
            Ok(())
        }
        fn mixer_rate(&self) -> u32 {
            self.0
        }
        fn pause(&mut self) {}
        fn resume(&mut self) {}
        fn latency_us(&self) -> u64 {
            0
        }
        fn close(&mut self) {}
    }

    #[test]
    fn a_slower_song_is_converted_to_the_mixers_rate() {
        let at = |mixer: u32, max_rate: u32, exact: bool, rate: u32| {
            let mut t = RingTrack::new(Box::new(Mixed(mixer)));
            (t.max_rate, t.exact) = (max_rate, exact);
            t.wanted(Format { rate, ..F }).rate
        };
        assert_eq!(at(48_000, 0, false, 44_100), 48_000);
        assert_eq!(at(48_000, 0, false, 48_000), 48_000);
        assert_eq!(at(44_100, 0, false, 44_100), 44_100, "a Bluetooth link at 44.1 kHz: nothing to convert");
        assert_eq!(at(48_000, 0, false, 96_000), 96_000, "never down: the output may play it as it is");
        assert_eq!(at(48_000, 44_100, false, 44_100), 44_100, "within the listener's limit");
        assert_eq!(at(48_000, 0, true, 44_100), 44_100, "bit-perfect: the song's own");
        assert_eq!(at(0, 0, false, 44_100), 44_100, "unknown: the song's own");

        // Songs at both rates play on one device, opened once.
        let mut t = RingTrack::new(Box::new(Mixed(48_000)));
        t.open(Format { rate: 44_100, ..F });
        assert!(!t.must_reopen(Format { rate: 48_000, ..F }));
        t.open(Format { rate: 48_000, ..F });
        assert!(!t.must_reopen(Format { rate: 44_100, ..F }));
    }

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
        t.write(&pcm(&[1, 2, 3, 4, 5, 6]), F.encoding, 12.0);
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
        t.write(&pcm(&[1; 48]), F.encoding, 48.0);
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
        t.write(&pcm(&[1000; 100]), F.encoding, 100.0);
        t.write(&pcm(&[1000; 100]), F.encoding, 200.0);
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
            t.write(&pcm(&[0; 1]), F.encoding, 1.0);
            t.set_slip(rate, owed_ms, 0.02);
            // Each sample says which song frame it is.
            let song: Vec<i16> = (1..3001).collect();
            for chunk in song.chunks(100) {
                t.write(&pcm(chunk), F.encoding, 100.0);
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
        t.write(&pcm(&song), F.encoding, 500.0);
        assert_eq!(f.pull_i16(&mut [0; 100]), 100);
        held.store(30_000, Ordering::Relaxed);
        t.set_slip(0.0, -80.0, 0.005);
        t.catch_up();
        let at = t.freeze(Remake::Same);
        assert_eq!(at, 180);
        // The chain runs to the next packet boundary.
        assert_eq!(t.cut(at + 5), 185.0);
        t.write(&pcm(&song[185..]), F.encoding, 315.0);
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
        t.write(&pcm(&[1000; 100]), F.encoding, 100.0);
        let mut out = vec![0f32; 10];
        f.pull(&mut out);
        assert!(!f.flushed(), "nothing was dropped yet");
        t.flush();
        t.write(&pcm(&[-1000; 100]), F.encoding, 100.0);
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
            // 16-bit music blends in 16 bits: a step and a half off at most.
            assert!((out[k] - want).abs() < 1.6 / 32768.0, "blend frame {k}: {}, expected {want}", out[k]);
        }
        assert!(out[5..].iter().all(|&v| v == new), "then the new music");
    }

    #[test]
    fn cuts() {
        let (mut t, mut f, _) = by_hand();
        t.write(&pcm(&[16384; 200]), F.encoding, 200.0);
        let mut out = vec![0f32; 200];
        assert_eq!(f.pull(&mut out[..40]), 40);
        let at = t.freeze(Remake::Sound);
        assert_eq!(at, 40, "the first frame no pull took");
        assert_eq!(f.pull(&mut out[40..60]), 0, "and none takes it before the cut");
        assert_eq!(t.cut(at), 40.0, "the song time before it");
        t.write(&pcm(&[-16384; 100]), F.encoding, 100.0);
        assert_eq!(f.pull(&mut out[40..140]), 100);
        check_blend(&out[40..140], |_| 0.5, -0.5);
        assert!((t.played_media() - 140.0).abs() < 1e-9, "{}", t.played_media());

        // Cut behind device takes back what it did not play.
        let (mut t, mut f, held) = by_hand();
        t.write(&pcm(&[16384; 1000]), F.encoding, 1000.0);
        let mut out = vec![0f32; 600];
        assert_eq!(f.pull(&mut out), 600);
        // It played 300 of the 600 it took.
        held.store(300_000, Ordering::Relaxed);
        let at = t.freeze(Remake::Ending);
        assert!((150..=300).contains(&at), "from a little before what it played: {at}");
        t.cut(at);
        let new: Vec<i16> = (0..700).map(|k| k as i16).collect();
        t.write(&pcm(&new), F.encoding, 700.0);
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
        t.write(&pcm(&old), F.encoding, 1000.0);
        let mut out = vec![0f32; 600];
        assert_eq!(f.pull(&mut out), 600);
        held.store(300_000, Ordering::Relaxed);
        assert!(t.freeze(Remake::Ending) <= 300);
        t.cut(450);
        t.write(&pcm(&[-16384; 700]), F.encoding, 700.0);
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
        t.write(&pcm(&[16384; 1000]), F.encoding, 1000.0);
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
                t.write(&pcm(&[16384; 1000]), F.encoding, 1000.0);
                let mut out = vec![0f32; 600];
                assert_eq!(f.pull(&mut out), 600);
                held.store(300_000, Ordering::Relaxed);
                let at = t.freeze(why);
                assert!(from.contains(&at), "shallow {shallow}, {why:?}: {at}");
            }
        }

        // Pull after a cut behind waits for music.
        let (mut t, mut f, held) = by_hand();
        t.write(&pcm(&[16384; 1000]), F.encoding, 1000.0);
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
        t.write(&pcm(&[16384; 200]), F.encoding, 200.0);
        let mut out = vec![0f32; 100];
        assert_eq!(f.pull(&mut out[..40]), 40);
        for level in [-16384, 8192, -8192] {
            let at = t.freeze(Remake::Sound);
            assert_eq!(at, 40, "the first frame no pull took");
            t.cut(at);
            t.write(&pcm(&[level; 100]), F.encoding, 100.0);
        }
        assert_eq!(f.pull(&mut out[40..]), 60);
        check_blend(&out[40..], |_| 0.5, -0.25);
    }

    #[test]
    fn a_device_of_whole_numbers_gets_the_song_exactly_and_the_rest_dithered() {
        let format = OutputFormat { rate: 8_000, channels: 2, bits: 0 };
        let r = Arc::new(Ring::new(format, std::thread::current(), 60_000));
        let mut feed = Feed::new(r.clone());
        // Every 16-bit value, each channel its own.
        let every: Vec<i16> = (i16::MIN..=i16::MAX).collect();
        let frames = put(&r, 0, None, pcm(&every).as_chunks::<2>().0);
        r.write.store(frames, Ordering::Release);
        let mut out = vec![0i16; every.len()];
        assert_eq!(feed.pull_i16(&mut out) as u64, frames);
        assert!(out == every);
        feed.rewind(frames);
        let mut wide = vec![[0u8; 3]; every.len()];
        assert_eq!(feed.pull_i24(&mut wide) as u64, frames);
        assert!(wide.iter().zip(&every).all(|(w, v)| w[0] == 0 && w[1..] == v.to_le_bytes()));

        // Between two steps: their mix on average, the same samples pulled again in other pieces, and the
        // channels of a mono song the same.
        let quiet = [100.25 / 32768.0; 2 * 8_000];
        put(&r, frames, None, &quiet[..]);
        r.write.store(frames + 8_000, Ordering::Release);
        let mut whole = vec![0i16; quiet.len()];
        assert_eq!(feed.pull_i16(&mut whole), 8_000);
        let mean = whole.iter().map(|v| f64::from(*v)).sum::<f64>() / whole.len() as f64;
        assert!((mean - 100.25).abs() < 0.05, "{mean}");
        assert!(whole.as_chunks::<2>().0.iter().all(|f| f[0] == f[1]));
        feed.rewind(8_000);
        let mut pieces = vec![0i16; quiet.len()];
        for p in pieces.chunks_mut(2 * 777) {
            feed.pull_i16(p);
        }
        assert!(whole == pieces);
    }

    /// 16-bit music and float turn about in one ring, in runs of any length, cut and written anew: a pull
    /// hears each as it was written, and the room for a type is given back once none of it is left.
    #[test]
    fn a_ring_holds_each_run_as_it_came() {
        let r = Arc::new(Ring::new(OutputFormat { rate: 1_000, channels: 2, bits: 0 }, std::thread::current(), 1_000));
        let mut feed = Feed::new(r.clone());
        let there = |r: &Ring| [!r.short.cells.load(Ordering::Relaxed).is_null(), !r.float.cells.load(Ordering::Relaxed).is_null()];
        let value = |f: u64, c: u64| ((f * 2 + c) % 30_000) as i16;
        let write = |at: u64, n: u64, float: bool| {
            let samples: Vec<i16> = (at..at + n).flat_map(|f| [value(f, 0), value(f, 1)]).collect();
            if float {
                put(&r, at, None, &samples.iter().map(|&v| v as f32 / 32768.0).collect::<Vec<_>>()[..]);
            } else {
                put(&r, at, None, pcm(&samples).as_chunks::<2>().0);
            }
            r.write.store(at + n, Ordering::Release);
        };
        write(0, 300, false);
        assert_eq!(there(&r), [true, false], "a 16-bit song needs no float");
        let (mut w, mut read, mut x) = (300, 0, 7u64);
        let mut out = vec![0i16; 2_000];
        for k in 0..if cfg!(miri) { 100 } else { 5_000u64 } {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(k);
            let n = (1 + (x >> 40) % 90).min(1_000 - (w - read));
            // Now and then what is written last is written anew, otherwise.
            if k % 5 == 0 {
                w -= ((x >> 20) % 200).min(w - read);
                r.write.store(w, Ordering::Release);
                r.forget_from(w);
            }
            write(w, n, x >> 60 & 1 == 1);
            w += n;
            let want = ((x >> 30) % 100) as usize;
            let got = feed.pull_i16(&mut out[..want * 2]) as u64;
            assert!((0..got * 2).all(|i| out[i as usize] == value(read + i / 2, i % 2)), "round {k}");
            read += got;
        }
        for float in [false, true] {
            for _ in 0..12 {
                feed.pull_i16(&mut out);
                write(w, 200, float);
                w += 200;
            }
            assert_eq!(there(&r), [!float, float]);
        }
    }

    #[test]
    fn a_fresh_pacer_waits_for_the_limiters_last_frames() {
        use nori_player::engine::Downstream;
        use nori_player::pipeline::{ChainSettings, Sink, Sound};
        let feed = Arc::new(parking_lot::Mutex::new(None));
        let track = RingTrack::new(Box::new(Hand(feed.clone(), Arc::default(), Arc::default())));
        let settings = ChainSettings { sound: Sound { limiter: true, ..Sound::default() }, ..ChainSettings::default() };
        let mut sink = Sink::new(nori_player::burst::BUFFER_US, settings, track);
        sink.configure(Format { rate: 48_000, ..F });
        assert!(sink.handle_buffer(&pcm(&[1000; 480]), 0, 0).0);
        let mut pacer = crate::wav::Pacer::new(feed.lock().take().unwrap(), None, false, 1.0).unwrap();

        // Let the output pull between reaching the end and writing the limiter's tail.
        let capacity = sink.capacity_us;
        sink.capacity_us = 0;
        sink.end_of_stream();
        assert!(sink.pending());
        assert!(!pacer.pull().unwrap().finished);
        sink.capacity_us = capacity;
        assert!(sink.fill());
        let frames = sink.track.queued_bytes() / F.frame_bytes();
        assert!(pacer.pull().unwrap().finished);
        assert_eq!(pacer.frames(), frames as u64);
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
                match k % 11 {
                    0..4 => t.write(&pcm(&[k as i16; 300]), F.encoding, 300.0),
                    _ => t.write(&[(k as f32 / 32768.0).to_le_bytes(); 300].concat(), Encoding::Float, 300.0),
                };
            }
            match k % 7 {
                0 => t.flush(),
                3 | 5 => {
                    held.store(if k % 7 == 3 { 400_000 } else { 0 }, Ordering::Relaxed);
                    let at = t.freeze(Remake::Ending);
                    t.cut(at);
                    // Made again at once, over what a pull may be taking.
                    t.write(&pcm(&[-(k as i16); 600]), F.encoding, 600.0);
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
        t.write(&pcm(&[16384; 60]), F.encoding, 60.0);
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
        t.write(&pcm(&[8192; 100]), F.encoding, 100.0);
        assert_eq!(f.pull(&mut out), 100);
        assert!(out.iter().all(|&s| s == 0.25));
        assert_eq!(f.pull(&mut out), 0);
        assert_eq!(t.underruns(), 3, "a dry pull after the new music counts");
    }

    #[test]
    fn fade_runs_in_pulls() {
        let (mut t, mut f, _) = by_hand();
        t.write(&pcm(&[16384; 200]), F.encoding, 200.0);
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
        t.write(&pcm(&[16384; 300]), F.encoding, 300.0);
        t.ramp(None, 0.0, 100);
        let mut out = vec![1f32; 200];
        let down = f.pull(&mut out);
        assert!((100..=101).contains(&down), "the fade, then nothing: {down}");
        assert!(out[100..].iter().all(|&v| v == 0.0));
        assert_eq!(f.pull(&mut out), 0, "still at the bottom");
        assert_eq!(t.underruns(), 0, "waiting at the bottom is no underrun");
        // The switch: new music, and up again.
        t.flush();
        t.write(&pcm(&[8192; 100]), F.encoding, 100.0);
        t.ramp(None, 1.0, 0);
        t.tell_flush();
        assert_eq!(f.pull(&mut out), 100);
        assert!((out[0] - 0.25).abs() < 1e-6, "the new music, at once: {}", out[0]);
        // A pause's fade that comes back up plays on from its bottom.
        t.write(&pcm(&[16384; 200]), F.encoding, 200.0);
        t.ramp(None, 0.0, 50);
        let down = f.pull(&mut out);
        t.ramp(None, 1.0, 0);
        assert_eq!(f.pull(&mut out), 200 - down, "nothing of the music after the bottom was lost");
    }
}
