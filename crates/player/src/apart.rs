//! The next song's opening without its singer ([`Part::Voice`](crate::types::Part)), or the old one's ending
//! ([`TransitionPlan::out_unsung_from_ms`]), worked out ahead of the mix that needs it: telling a singer from the band takes
//! far more work than the thread that mixes has time for, and a good network needs seconds of what is still to come.
//!
//! The player asks for a passage once the mix is planned and near ([`Songs::apart`](crate::pipeline::Songs::apart)), the
//! platform works it out ([`Work`]) from a reading of its own, on a thread or between turns, and the mix takes it if it is
//! there ([`Quiet`]). If not, the next singer is only turned down (`mixer::duck`), and the old song's mix is planned without
//! it, before it begins ([`crate::transitions::Parting`]).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use crate::automix::{plan::MAX_MS, resample::MOST_HZ, stretch::MAX_CHANNELS};
use crate::pcm::Encoding;
use crate::pipeline::Reading;
use crate::types::{Edge, Part, TransitionPlan};

/// The singer comes in over this long, maybe in the middle of a word.
const IN_MS: f64 = 400.0;
/// And goes over this long just before the first one.
pub(crate) const OUT_MS: f64 = 200.0;
/// Worked out beyond both ends: a plan made again a little differently still finds its passage there.
const SPARE_MS: i64 = 500;
/// A passage is confined to the minute of the song we analyzed.
const EDGE_MS: i64 = Edge::LEVEL_MS * Edge::LEVELS as i64;
/// Room for a 40 s stereo mix at 192 kHz, including the spare on
/// either side. A longer multichannel passage can keep its singer.
const MAX_SAMPLES: usize = 32 * 1024 * 1024 / size_of::<i16>();
/// Music the network hears before the passage, to know the song by.
const BEFORE_MS: i64 = 1_000;
/// A song that leaves out more than this is not followed over the hole.
const GAP_MS: i64 = 100;
/// Frames of the song a step takes in at most.
const STEP: usize = 512;
/// The passage is kept at half its level: without its singer a loud song may go over full scale.
const KEPT: f64 = 16_384.0;

/// Where a song goes over to itself without its singer and back, ms of the song.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Spans {
    out: [f64; 2],
    /// Never within the mix for an ending, which is over before.
    back: [f64; 2],
}

impl Spans {
    /// A jam can bring a plan from another device. Reject bad timestamps
    /// before converting to samples or asking for memory on its behalf.
    fn checked(out: [f64; 2], back: [f64; 2]) -> Option<Self> {
        let valid = 0.0 <= out[0] && out[0] <= out[1] && out[1] <= back[0] && back[0] <= back[1]
            && back[1] <= MAX_MS && back[1] - out[0] <= EDGE_MS as f64;
        valid.then_some(Self { out, back })
    }

    /// Those of a mix's outgoing song; None where its singer stays.
    pub fn ending(m: &TransitionPlan) -> Option<Spans> {
        let from = m.out_unsung_from_ms? as f64;
        let end = m.out_start_ms as f64 + m.out_held_ms();
        if !(m.out_start_ms as f64..end).contains(&from) {
            return None;
        }
        Self::checked([from, from + OUT_MS], [end.max(from + OUT_MS); 2])
    }

    /// Those of a mix's incoming song; None where no singer waits in it.
    pub fn of(m: &TransitionPlan) -> Option<Spans> {
        let h = m.held_back.filter(|h| h.part == Part::Voice && h.db < 0.0 && h.at_ms > 0)?;
        let at = |ms: f64| m.in_start_ms as f64 + m.in_song_ms(ms.max(0.0));
        let (from, to) = (h.from_ms as f64, h.at_ms as f64);
        let (mut out, mut back) = ([at(from - OUT_MS), at(from)], [at(to - IN_MS), at(to)]);
        // An opening that goes round goes round without the singer: the song waits at its end meanwhile.
        if let Some(l) = m.in_loop {
            let first = m.in_delay_ms.max(0) as f64 + l.ms as f64;
            let end = at(first);
            if to > first && back[0] <= end {
                back = [end, end + IN_MS];
            }
        }
        out[1] = out[1].min(back[0]);
        out[0] = out[0].min(out[1]);
        Self::checked(out, back)
    }

    /// Whether they have begun before `us` of the song.
    pub fn begin_by(&self, us: i64) -> bool {
        us as f64 / 1000.0 > self.out[0]
    }

    /// The song's ms to work out for it.
    pub fn passage(&self) -> (i64, i64) {
        ((self.out[0] as i64 - SPARE_MS).max(0), self.back[1].ceil() as i64 + SPARE_MS)
    }
}

/// A passage of a song asked for without its singer. The player's thread and the one that works it out share it without
/// waiting for each other. Once only the latter holds it nobody wants it, and the work ends.
#[derive(Debug)]
pub struct Passage {
    from_ms: i64,
    to_ms: i64,
    dropped: AtomicBool,
    /// None: it cannot be had.
    made: OnceLock<Option<Unsung>>,
}

impl Passage {
    /// From one ms of the song to another.
    pub fn new((from_ms, to_ms): (i64, i64)) -> Arc<Passage> {
        Arc::new(Passage { from_ms, to_ms, dropped: AtomicBool::new(false), made: OnceLock::new() })
    }

    pub fn from_ms(&self) -> i64 {
        self.from_ms
    }

    /// Begin decoding here or earlier so the network can hear the lead-in.
    /// An estimated seek would put the result out of step with playback.
    pub fn decode_from_ms(&self) -> i64 {
        self.from_ms.saturating_sub(BEFORE_MS).max(0)
    }

    /// Whether it holds what `spans` need.
    pub(crate) fn holds(&self, spans: &Spans) -> bool {
        self.from_ms as f64 <= spans.out[0] && spans.back[1] <= self.to_ms as f64
    }

    /// It is not to be played, whoever holds it.
    pub fn drop_it(&self) {
        self.dropped.store(true, Ordering::Release);
    }

    /// Whether it is there and holds what `spans` need.
    pub(crate) fn serves(&self, spans: &Spans) -> bool {
        self.holds(spans) && self.unsung().is_some()
    }

    /// Whether it is there, once that is known.
    pub fn done(&self) -> Option<bool> {
        self.made.get().map(|_| self.unsung().is_some())
    }

    /// Whether nobody but the one that works it out would have it.
    fn unwanted(self: &Arc<Self>) -> bool {
        self.dropped.load(Ordering::Acquire) || Arc::strong_count(self) == 1
    }

    pub(crate) fn unsung(&self) -> Option<&Unsung> {
        self.made.get().filter(|_| !self.dropped.load(Ordering::Acquire))?.as_ref()
    }
}

/// A song without its singer, from its frame `from` on.
pub(crate) struct Unsung {
    rate: u32,
    channels: usize,
    from: i64,
    samples: Vec<i16>,
}

impl std::fmt::Debug for Unsung {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} samples from frame {} at {} Hz", self.samples.len(), self.from, self.rate)
    }
}

/// The song frame that begins at `us`.
fn frame_at(us: i64, rate: u32) -> i64 {
    (us * i64::from(rate) + 500_000).div_euclid(1_000_000)
}

/// What a mix takes from a passage: the incoming song goes over to it and back.
#[derive(Debug)]
pub(crate) struct Quiet {
    passage: Arc<Passage>,
    out: [i64; 2],
    back: [i64; 2],
}

impl Quiet {
    /// None where the passage is not there, or not of this mix.
    pub fn new(passage: Arc<Passage>, spans: Option<Spans>, rate: u32, channels: usize) -> Option<Quiet> {
        let spans = spans.filter(|s| passage.holds(s))?;
        passage.unsung().filter(|u| (u.rate, u.channels) == (rate, channels))?;
        let frames = |span: [f64; 2]| span.map(|ms| (ms * f64::from(rate) / 1000.0).round() as i64);
        Some(Quiet { passage, out: frames(spans.out), back: frames(spans.back) })
    }

    /// The singer stays away: an ending is over before they are back.
    pub fn for_good(mut self) -> Quiet {
        self.back = [i64::MAX / 2; 2];
        self
    }

    /// The singer who went [`Quiet::for_good`] comes back from `us` of the song on.
    pub fn let_back(&mut self, us: i64, rate: u32) {
        if self.back[0] == i64::MAX / 2 {
            let at = frame_at(us, rate);
            self.back = [at, at + frame_at(IN_MS as i64 * 1000, rate)];
        }
    }

    /// Whether the singer is back at `us` of the song.
    pub fn over(&self, us: i64, rate: u32) -> bool {
        frame_at(us, rate) >= self.back[1]
    }

    /// Whether anything of `frames` from `us` on is to be changed.
    pub fn touches(&self, us: i64, frames: usize, rate: u32) -> bool {
        let at = frame_at(us, rate);
        at + frames as i64 > self.out[0] && at < self.back[1]
    }

    /// Takes the singer out of `buf`, the song's PCM from `us` on, played at `gain`.
    pub fn apply(&self, buf: &mut [u8], us: i64, gain: f32, enc: Encoding) {
        let Some(u) = self.passage.unsung() else { return };
        let gain = f64::from(gain);
        match enc {
            Encoding::Pcm16 => self.blend(u, buf.as_chunks_mut::<2>().0, us, |b| i16::from_le_bytes(b).into(), |v| (v.round() as i16).to_le_bytes(), gain * 32_768.0 / KEPT),
            Encoding::Float => self.blend(u, buf.as_chunks_mut::<4>().0, us, |b| f32::from_le_bytes(b).into(), |v| (v as f32).to_le_bytes(), gain / KEPT),
        }
    }

    fn blend<const W: usize>(&self, u: &Unsung, buf: &mut [[u8; W]], us: i64, load: impl Fn([u8; W]) -> f64, store: impl Fn(f64) -> [u8; W], gain: f64) {
        let first = frame_at(us, u.rate);
        let through = |[from, to]: [i64; 2], at: i64| if at >= to { 1.0 } else { ((at - from) as f64 / (to - from) as f64).max(0.0) };
        for (k, frame) in buf.chunks_exact_mut(u.channels).enumerate() {
            let at = first + k as i64;
            let unsung = through(self.out, at) - through(self.back, at);
            if unsung <= 0.0 {
                continue;
            }
            let Some(kept) = usize::try_from(at - u.from).ok().and_then(|i| u.samples.get(i * u.channels..(i + 1) * u.channels)) else { continue };
            // Both are the same recording in phase, so the weights add up to one.
            for (x, &y) in frame.iter_mut().zip(kept) {
                let was = load(*x);
                *x = store(was + unsung * (f64::from(y) * gain - was));
            }
        }
    }
}

#[cfg(any(test, feature = "voice-mute"))]
use crate::automix::solo::Solo;

/// Where no singer is told from the band there is nothing to work with.
#[cfg(not(any(test, feature = "voice-mute")))]
enum Solo {}

#[cfg(not(any(test, feature = "voice-mute")))]
impl Solo {
    fn new(_rate: f64, _ch: usize, _len: usize) -> Option<Self> {
        None
    }
    fn delay(&self) -> usize {
        match *self {}
    }
    fn feed(&mut self, _frame: &mut [f64]) -> bool {
        match *self {}
    }
    fn step(&mut self) -> bool {
        match *self {}
    }
}

/// How far [`Work::step`] came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    More,
    /// The song's decoder has yet to answer: step again once it did.
    Waiting,
    Done,
}

/// A passage being worked out, a few milliseconds at a time.
pub struct Work<R> {
    passage: Arc<Passage>,
    reading: R,
    solo: Option<Solo>,
    /// The solo has a block to work on before it takes the next frame.
    busy: bool,
    /// Frames of the buffer read that are taken in, and the song's frame the solo hears next.
    taken: usize,
    next: i64,
    /// The first frame kept, and the one behind the last.
    from: i64,
    to: i64,
    /// Frames until the buffer read begins: a damaged packet left them out.
    gap: i64,
    ended: bool,
    samples: Vec<i16>,
}

impl<R: Reading> Work<R> {
    /// Open a sample-accurate reading by [`Passage::decode_from_ms`], with all bytes at hand.
    /// Give up the passage if this is impossible.
    pub fn new(passage: Arc<Passage>, open: impl FnOnce() -> Option<R>) -> Option<Self> {
        let valid = passage.from_ms >= 0 && passage.to_ms <= MAX_MS as i64 + SPARE_MS
            && (1..=EDGE_MS + 2 * SPARE_MS + 1).contains(&passage.to_ms.saturating_sub(passage.from_ms));
        let made = (valid && !passage.unwanted()).then(open).flatten().and_then(|mut reading| {
            if !reading.ready() || reading.error().is_some() || !reading.in_step() {
                return None;
            }
            let f = reading.format();
            if !(1..=MAX_CHANNELS).contains(&f.channels) || !(1..=MOST_HZ as u32).contains(&f.rate) {
                return None;
            }
            let frame = |ms: i64| frame_at(ms * 1000, f.rate);
            let (next, from, to) = (frame(passage.decode_from_ms()), frame(passage.from_ms), frame(passage.to_ms));
            let count = usize::try_from(to - from).ok()?.checked_mul(f.channels)?;
            if !(1..=MAX_SAMPLES).contains(&count) {
                return None;
            }
            let solo = Solo::new(f64::from(f.rate), f.channels, (to - next) as usize)?;
            let mut samples = Vec::new();
            samples.try_reserve_exact(count).ok()?;
            Some((reading, solo, [next, from, to], samples))
        });
        let Some((reading, solo, [next, from, to], samples)) = made else {
            let _ = passage.made.set(None);
            return None;
        };
        Some(Work { passage, reading, solo: Some(solo), busy: false, taken: 0, next, from, to, gap: 0, ended: false, samples })
    }

    /// A few milliseconds of it.
    pub fn step(&mut self) -> Step {
        let step = if self.passage.unwanted() { Step::Done } else { self.go_on() };
        if step == Step::Done {
            let f = self.reading.format();
            let whole = self.samples.len() == (self.to - self.from) as usize * f.channels;
            let samples = std::mem::take(&mut self.samples);
            let _ = self.passage.made.set(whole.then_some(Unsung { rate: f.rate, channels: f.channels, from: self.from, samples }));
        }
        step
    }

    fn go_on(&mut self) -> Step {
        let Some(solo) = &mut self.solo else { return Step::Done };
        if self.busy {
            self.busy = solo.step();
            return Step::More;
        }
        let f = self.reading.format();
        let (fb, delay) = (f.frame_bytes(), solo.delay() as i64);
        if !self.ended && self.gap == 0 && self.taken == self.reading.buffer().len() / fb {
            return self.read_on(fb, frame_at(SPARE_MS * 1000, f.rate), frame_at(GAP_MS * 1000, f.rate));
        }
        let mut frame = [0.0; MAX_CHANNELS];
        for _ in 0..STEP {
            if self.ended || self.gap > 0 {
                frame.fill(0.0);
                self.gap = (self.gap - 1).max(0);
            } else {
                let Some(bytes) = self.reading.buffer().get(self.taken * fb..(self.taken + 1) * fb) else { break };
                match f.encoding {
                    Encoding::Pcm16 => frame.iter_mut().zip(bytes.as_chunks::<2>().0).for_each(|(y, b)| *y = f64::from(i16::from_le_bytes(*b)) / 32_768.0),
                    Encoding::Float => frame.iter_mut().zip(bytes.as_chunks::<4>().0).for_each(|(y, b)| *y = f32::from_le_bytes(*b).into()),
                }
                self.taken += 1;
            }
            self.busy = solo.feed(&mut frame[..f.channels]);
            let made = self.next - delay;
            self.next += 1;
            if made >= self.from {
                self.samples.extend(frame[..f.channels].iter().map(|v| (v * KEPT).round() as i16));
            }
            if made + 1 >= self.to {
                return Step::Done;
            }
            if self.busy {
                break;
            }
        }
        Step::More
    }

    /// The next buffer, placed by its stamp as the player places it.
    fn read_on(&mut self, fb: usize, spare: i64, most: i64) -> Step {
        if !self.reading.ready() {
            return Step::Waiting;
        }
        if !self.reading.fill() {
            self.ended = true;
            if self.reading.error().is_some() { return Step::Done; }
            if self.next >= self.to - spare { return Step::More; }
            // The plan uses the nearest millisecond of music and
            // Spans::passage rounds a bent ending up. Allow the extra
            // millisecond only at the decoder's actual end of song.
            let end = self.reading.duration_us();
            let wanted = (self.passage.to_ms - SPARE_MS) * 1_000;
            let complete = end > 0 && (wanted - 1_500..wanted).contains(&end)
                && self.next >= frame_at(end, self.reading.format().rate);
            return if complete { Step::More } else { Step::Done };
        }
        let have = self.reading.buffer().len() / fb;
        // An empty one says nothing of its place.
        if have == 0 {
            self.taken = 0;
            return Step::More;
        }
        let at = frame_at(self.reading.at_us(), self.reading.format().rate);
        // What comes before the passage is only read.
        self.taken = usize::try_from(self.next - at).unwrap_or(0).min(have);
        self.gap = (at - self.next).max(0);
        if self.gap > most { Step::Done } else { Step::More }
    }
}

/// Given up on the way (its decoder broke), it will not be made.
impl<R> Drop for Work<R> {
    fn drop(&mut self) {
        let _ = self.passage.made.set(None);
    }
}

#[cfg(test)]
mod tests;
