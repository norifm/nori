//! From a song's own samples to finished sound in one go: gain, equalizer and effects, plugins' stages, silence
//! skipping, speed, the output's channels and rate, all in float, then [`Finish`], the only step that rounds.
//!
//! No filter state is kept to change a setting. The caller keeps the raw input it gave (its tape) and a
//! [`Place`] now and then. [`Chain::again`] builds a new chain for any settings that goes on from one: it is
//! given a second or so of input before the frame wanted ([`Chain::next_input`]), and what it writes begins
//! with exactly that output frame.
//!
//! ```ignore
//! let mut chain = Chain::new(song_format, output, &settings, &facts, &mut tables)?;
//! chain.run(input, gain, &facts, &mut out);            // appends finished frames
//! let place = chain.place();                           // kept beside the tape
//! // Another setting, heard from output frame `at` on; `place` is the last that `serves` it.
//! let mut chain = Chain::again(song_format, output, &changed, &facts, &place, at, tape.start(), &mut tables)?;
//! for piece in tape.from(chain.next_input()) {
//!     chain.run(piece.bytes, piece.gain, &piece.facts, &mut out); // `out` starts with frame `at`
//! }
//! ```
//!
//! An output that still changes samples after the chain (a jam's slip, a blend) asks for [`Depth::Float`] and
//! ends in a [`Finish`] of its own.

use std::sync::Arc;

use crate::automix::resample::{Resampler, Tables, TAPS};
use crate::dsp::Equalizer;
use crate::pcm::{Encoding, Finish, Fold, Format, Output};
#[cfg(doc)]
use crate::pcm::Depth;
use crate::silence::SilenceSkipper;
use crate::sink::ChainSettings;
use crate::sonic::Paused;
use crate::speed::{speed_active, SpeedPitch};
use crate::stage::{SongFacts, Stages};

/// The least a new chain is run over before it is heard, and the most any stage gets, ms.
const WARM_LEAST_MS: u64 = 1_000;
const WARM_MOST_MS: u64 = 4_000;
/// Input frames run at a time up to the first frame heard, where the speed may change: a whole number of the
/// compressor's gain runs. Counted from the start of the input, so that a new speed begins at the same frame
/// whichever place the chain went on from.
const APPROACH_FRAMES: usize = 256;

/// Where a chain is between two inputs: all another needs to go on from there besides the input itself. Small,
/// and free to copy.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Place {
    /// The first input frame that is not in the output yet.
    input: u64,
    /// Frames made of the input before it, at the song's rate.
    made: u64,
    /// Frames right before it that are in the output one for one.
    straight: u64,
    speed: Option<Paused>,
}

impl Place {
    /// Input frame `input`, heard at `made` frames of the song's rate since the output began: where nothing
    /// is known of the chain but that it ran at 1x and skipped no silence.
    pub fn at(input: u64, made: u64) -> Place {
        Place { input, made, straight: input.min(made), speed: None }
    }

    pub fn input(&self) -> u64 {
        self.input
    }

    /// Frames of the song's rate made of the input before it.
    pub fn made(&self) -> u64 {
        self.made
    }

    /// Song frames per frame right after it.
    pub fn speed(&self) -> f64 {
        self.speed.as_ref().map_or(1.0, |s| s.speed().into())
    }

    /// Whether output frame `at`, on an output at `to` Hz of a song at `from` Hz, can be made from here just
    /// as it was: it is late enough for the rate conversion to know the music before it.
    pub fn serves(&self, at: u64, from: u32, to: u32) -> bool {
        let lead = if from == to { 0 } else { lead_frames(from, to).min(self.made) };
        output_frame(self.made + lead.saturating_sub(self.straight), from, to) <= at
    }

    /// The output frame it is heard at, on an output at `to` Hz of a song at `from` Hz.
    pub fn output(&self, from: u32, to: u32) -> u64 {
        output_frame(self.made, from, to)
    }
}

/// The first output frame at or after song frame `made`.
fn output_frame(made: u64, from: u32, to: u32) -> u64 {
    (made as u128 * to as u128).div_ceil(from.max(1) as u128) as u64
}

/// Song frames the rate conversion reads before the one an output frame falls on, at most.
fn lead_frames(from: u32, to: u32) -> u64 {
    (TAPS as u64 / 2 * from.max(to) as u64).div_ceil(to.max(1) as u64) + 1
}

/// The chain from a song's format to the output's. Allocation-free once its buffers have grown.
pub struct Chain {
    from: Format,
    to: Output,
    eq: Equalizer,
    stages: Stages,
    silence: Option<SilenceSkipper>,
    speed: Option<SpeedPitch>,
    fold: Option<Fold>,
    resampler: Option<Resampler>,
    finish: Finish,
    /// Input frames given.
    taken: u64,
    /// Input before this only warms the equalizer and the stages up.
    begins: u64,
    /// Frames made before the output's rate.
    made: u64,
    /// Output frames made, the first of them not wanted.
    frame: u64,
    wanted: u64,
    /// The speed and pitch from frame `wanted` on, while they are to change there.
    turns: Option<(f32, f32)>,
    /// Frames passed one for one since silence skipping last changed any.
    straight: u64,
    skipped: u64,
    place: Place,
    /// Where the speed changed since last asked ([`Chain::turned`]).
    turned: Option<Place>,
    /// What silence skipping held as it was turned off.
    left: Vec<u8>,
    a: Vec<u8>,
    b: Vec<u8>,
    meter_db: f32,
}

impl Chain {
    /// A chain at the start of its input and of its output. None between rates that cannot be converted.
    pub fn new(from: Format, to: Output, settings: &ChainSettings, song: &Arc<SongFacts>, tables: &mut Tables) -> Option<Chain> {
        Chain::again(from, to, settings, song, &Place::default(), 0, 0, tables)
    }

    /// A chain with `settings` whose output begins with frame `at`, made of the input an earlier one was
    /// given: `place` is one that chain was at, the last that [`Place::serves`] `at` (each frame between them
    /// is made for nothing). The input goes on from [`Chain::next_input`], never before `kept_from`, the first frame
    /// there still is. A new speed and pitch start at `at`; up to there the old ones play on, so the music
    /// stays where it was. None if the input at `place` is gone, or the rates cannot be converted.
    #[expect(clippy::too_many_arguments, reason = "two formats, the settings and their song, and where to start")]
    pub fn again(from: Format, to: Output, settings: &ChainSettings, song: &Arc<SongFacts>, place: &Place, at: u64, kept_from: u64, tables: &mut Tables) -> Option<Chain> {
        Chain::with_stages(from, to, settings, song, place, at, kept_from, tables, Stages::default())
    }

    /// Plugins' stages, for the chain that takes this one's place ([`Chain::with_stages`]).
    pub(crate) fn into_stages(self) -> Stages {
        self.stages
    }

    /// [`Chain::again`] with the `stages` of the chain before it, begun anew where they are those asked for:
    /// making a plugin's costs more than all else here.
    #[expect(clippy::too_many_arguments, reason = "as Chain::again")]
    pub(crate) fn with_stages(from: Format, to: Output, settings: &ChainSettings, song: &Arc<SongFacts>, place: &Place, at: u64, kept_from: u64, tables: &mut Tables, mut stages: Stages) -> Option<Chain> {
        if kept_from > place.input || from.channels == 0 || to.channels == 0 {
            return None;
        }
        let mut eq = Equalizer::new(from.rate, from.channels);
        settings.sound.apply(&mut eq);
        if stages.are(&settings.stages) {
            stages.apply(&settings.stages, settings.around, song, from.rate, from.channels);
            stages.reset();
        } else {
            stages.build(&settings.stages, settings.around, song, from.rate, from.channels);
        }
        let turns = speed_active(settings.speed, settings.pitch) || place.speed.is_some();
        // The converter takes one or two channels: more are folded to two before it.
        let converts = from.rate != to.rate || from.channels != to.channels;
        let mut resampler = match converts {
            true => Some(Resampler::new(tables, from.rate as i32, from.channels.min(2) as i32, to.rate as i32, to.channels.min(2) as i32)?),
            false => None,
        };
        // The conversion hears the music before `place`, where it is known.
        let back = if from.rate == to.rate { 0 } else { lead_frames(from.rate, to.rate) };
        let back = back.min(place.straight).min(place.made).min(place.input - kept_from);
        let (begins, made) = (place.input - back, place.made - back);
        // It starts on a song frame that an output frame falls on, which each `whole` one is: silence from there.
        let whole = (from.rate / gcd(from.rate, to.rate)) as u64;
        let lead_in = made % whole;
        let mut frame = output_frame(made - lead_in, from.rate, to.rate);
        if let Some(rs) = resampler.as_mut().filter(|_| lead_in > 0) {
            let channels = from.channels.min(2);
            let silence = vec![0u8; lead_in as usize * channels * 2];
            let mut gone = vec![0u8; (output_frame(lead_in, from.rate, to.rate) as usize + 4) * to.channels.min(2) * 4];
            let (_, n) = rs.process(&silence, Encoding::Pcm16, &mut gone, Encoding::Float)?;
            frame += (n / (to.channels.min(2) * 4)) as u64;
        }
        let wanted = at.max(place.output(from.rate, to.rate));
        let warm = [WARM_LEAST_MS, eq.warm_up_ms().into(), stages.warm_up_ms().into()].into_iter().max().unwrap_or(0).min(WARM_MOST_MS);
        let warm = if eq.is_identity() && !stages.any_on() { 0 } else { warm * from.rate as u64 / 1000 };
        let taken = begins.saturating_sub(warm).max(kept_from);
        Some(Chain {
            from,
            to,
            eq,
            stages,
            silence: settings.skip_silence.then(|| SilenceSkipper::new(from.rate, from.channels, true)),
            speed: place.speed.as_ref().map(|s| SpeedPitch::resumed(from.rate, from.channels, s)),
            fold: converts.then(|| Fold::new(from.channels)).flatten(),
            resampler,
            finish: Finish::new(to.depth, to.channels, wanted),
            taken,
            begins,
            made,
            frame,
            wanted,
            turns: turns.then_some((settings.speed, settings.pitch)),
            straight: place.straight - back,
            skipped: 0,
            place: *place,
            turned: None,
            left: Vec::new(),
            a: Vec::new(),
            b: Vec::new(),
            meter_db: 0.0,
        })
    }

    /// The input frame it is to be given next.
    pub fn next_input(&self) -> u64 {
        self.taken
    }

    /// The output frame it writes next.
    pub fn next_output(&self) -> u64 {
        self.finish.frame()
    }

    /// The last place another chain can go on from, up to the input run: now, but within a silence being
    /// shortened, where it is the one before it.
    pub fn place(&self) -> Place {
        self.place
    }

    /// Where a new speed began, once: places before it are of the old one.
    pub fn turned(&mut self) -> Option<Place> {
        self.turned.take()
    }

    /// Whether the first frame wanted is reached: the next input is heard whole.
    pub fn heard(&self) -> bool {
        self.frame >= self.wanted
    }

    /// Whether the next input at `gain` would be written just as it is, but for the output's rate and depth.
    pub fn passes(&self, gain: f32) -> bool {
        !self.processing(gain) && self.heard()
    }

    /// `frames` of input went to an output of the song's rate without this chain, which would have passed
    /// them on ([`Chain::passes`]).
    pub fn passed(&mut self, frames: u64) {
        debug_assert!(self.resampler.is_none());
        self.taken += frames;
        self.finish.skip(frames);
        self.frame += frames;
        self.made += frames;
        self.straight += frames;
        self.place = Place { input: self.taken, made: self.made, straight: self.straight, speed: None };
    }

    /// Input frames dropped as silence.
    pub fn skipped_frames(&self) -> u64 {
        self.skipped
    }

    /// The limiter's largest reduction in the last input, dB.
    pub fn meter_db(&self) -> f32 {
        self.meter_db
    }

    /// The compressor's largest reduction in the last input, dB.
    pub fn compression_db(&self) -> f32 {
        self.eq.compression_db()
    }

    /// Whether input at `gain` is changed before it is written (converted to what the output takes it may be
    /// all the same).
    pub fn processing(&self, gain: f32) -> bool {
        gain != 1.0 || !self.eq.is_identity() || self.stages.any_on() || self.silence.is_some() || self.speed.is_some() || self.turns.is_some() || !self.left.is_empty()
    }

    /// Goes on with `settings` from the next input, faded in by the equalizer: for a change heard soon
    /// enough without making anything again (a short output).
    pub fn change(&mut self, settings: &ChainSettings, song: &Arc<SongFacts>) {
        self.eq.continuing();
        settings.sound.apply(&mut self.eq);
        self.stages.apply(&settings.stages, settings.around, song, self.from.rate, self.from.channels);
        match (settings.skip_silence, self.silence.is_some()) {
            (true, false) => self.silence = Some(SilenceSkipper::new(self.from.rate, self.from.channels, true)),
            (false, true) => {
                if let Some(s) = &mut self.silence {
                    s.end_of_stream(&mut self.left);
                }
                self.silence = None;
            }
            _ => {}
        }
        if self.speed.is_some() || speed_active(settings.speed, settings.pitch) {
            self.turns = Some((settings.speed, settings.pitch));
            self.turn();
        }
    }

    /// Runs the next `input` (whole frames of the song's format) at `gain`, `song` telling of it, and appends
    /// what comes of it to `out`.
    pub fn run(&mut self, input: &[u8], gain: f32, song: &Arc<SongFacts>, out: &mut Vec<u8>) {
        self.stages.song(song);
        self.meter_db = 0.0;
        let fb = self.from.frame_bytes();
        let mut rest = &input[..input.len() / fb * fb];
        while !rest.is_empty() {
            if self.taken == self.begins || self.taken.is_multiple_of(APPROACH_FRAMES as u64) {
                self.turn();
            }
            let frames = rest.len() / fb;
            let n = if self.taken < self.begins {
                frames.min((self.begins - self.taken) as usize)
            } else if self.turns.is_some() || self.frame < self.wanted {
                frames.min(APPROACH_FRAMES - (self.taken % APPROACH_FRAMES as u64) as usize)
            } else {
                frames
            };
            let (now, later) = rest.split_at(n * fb);
            rest = later;
            self.piece(now, gain, out);
        }
    }

    fn piece(&mut self, input: &[u8], gain: f32, out: &mut Vec<u8>) {
        let frames = (input.len() / self.from.frame_bytes()) as u64;
        let warming = self.taken < self.begins;
        self.taken += frames;
        if !self.processing(gain) && self.resampler.is_none() && self.frame >= self.wanted {
            // As the song has it.
            self.finish.write_bytes(input, self.from.encoding, out);
            self.frame += frames;
            self.made += frames;
            self.straight += frames;
            self.place = Place { input: self.taken, made: self.made, straight: self.straight, speed: None };
            return;
        }
        let (mut a, mut b) = (std::mem::take(&mut self.a), std::mem::take(&mut self.b));
        if !self.processing(gain) && !warming {
            // Only converted: the converter reads the song's samples itself.
            self.made += frames;
            self.straight += frames;
            self.output(input, self.from.encoding, &mut b, out);
            self.place = Place { input: self.taken, made: self.made, straight: self.straight, speed: None };
            (self.a, self.b) = (a, b);
            return;
        }
        self.sound(input, gain, &mut a, &mut b);
        if !warming {
            self.timing(&mut a, &mut b, false);
            self.output(&a, Encoding::Float, &mut b, out);
            self.note_place();
        }
        (self.a, self.b) = (a, b);
    }

    /// `input` in float through the equalizer and the stages, into `a`.
    fn sound(&mut self, input: &[u8], gain: f32, a: &mut Vec<u8>, b: &mut Vec<u8>) {
        match self.from.encoding {
            Encoding::Float => {
                a.clear();
                a.extend_from_slice(input);
            }
            Encoding::Pcm16 => {
                let samples = input.as_chunks::<2>().0;
                a.resize(samples.len() * 4, 0);
                for (d, &s) in a.as_chunks_mut::<4>().0.iter_mut().zip(samples) {
                    *d = (i16::from_le_bytes(s) as f32 / 32768.0).to_le_bytes();
                }
            }
        }
        if !self.eq.is_identity() {
            b.resize(a.len(), 0);
            self.eq.process_bytes(a, b, true, gain);
            self.meter_db = self.meter_db.max(self.eq.gain_reduction_db());
            std::mem::swap(a, b);
        } else if gain != 1.0 {
            for v in a.as_chunks_mut::<4>().0 {
                *v = (f32::from_le_bytes(*v) * gain).to_le_bytes();
            }
        }
        if self.stages.any_on() {
            self.stages.run(a, true, self.from.channels);
        }
    }

    /// `a` through silence skipping and speed; at the `end`, what they hold too.
    fn timing(&mut self, a: &mut Vec<u8>, b: &mut Vec<u8>, end: bool) {
        let fb = self.from.channels * 4;
        if let Some(s) = &mut self.silence {
            b.clear();
            s.process(a, b);
            if end {
                s.end_of_stream(b);
            }
            std::mem::swap(a, b);
            let changed = s.skipped_frames() != self.skipped || s.shortening();
            self.skipped = s.skipped_frames();
            self.straight = if changed { 0 } else { self.straight + (a.len() / fb) as u64 };
        } else {
            self.straight += (a.len() / fb) as u64;
        }
        if !self.left.is_empty() {
            b.clear();
            b.append(&mut self.left);
            b.extend_from_slice(a);
            std::mem::swap(a, b);
        }
        if let Some(s) = &mut self.speed {
            b.clear();
            s.process(a, b);
            if end {
                s.end_of_stream(b);
            }
            std::mem::swap(a, b);
        }
        self.made += (a.len() / fb) as u64;
    }

    /// `made`, of the song's channels and rate, in the output's channels, rate and depth, from the frame wanted
    /// on, onto `out`.
    fn output(&mut self, made: &[u8], mut encoding: Encoding, b: &mut Vec<u8>, out: &mut Vec<u8>) {
        let mut made_channels = self.from.channels;
        let made = match &mut self.resampler {
            None => made,
            Some(rs) => {
                let mut folded = std::mem::take(&mut self.left);
                let input = match &self.fold {
                    Some(fold) => {
                        fold.run(made, encoding, &mut folded);
                        encoding = Encoding::Float;
                        &folded[..]
                    }
                    None => made,
                };
                made_channels = self.to.channels.min(2);
                let frames = input.len() as u64 / (self.from.channels.min(2) * encoding.width()) as u64;
                // Only a longer input grows it.
                let need = (output_frame(frames, self.from.rate, self.to.rate) as usize + 4) * made_channels * 4;
                if b.len() < need {
                    b.resize(need, 0);
                }
                let (_, n) = rs.process(input, encoding, b, Encoding::Float).expect("room for all of it");
                folded.clear();
                self.left = folded;
                encoding = Encoding::Float;
                &b[..n]
            }
        };
        let fb = made_channels * encoding.width();
        let frames = (made.len() / fb) as u64;
        let unwanted = self.wanted.saturating_sub(self.frame).min(frames);
        self.frame += frames;
        let made = &made[unwanted as usize * fb..];
        if made_channels == self.to.channels {
            self.finish.write_bytes(made, encoding, out);
            return;
        }
        // The first two of more channels, the others silent.
        self.left.clear();
        for f in made.chunks_exact(made_channels * 4) {
            self.left.extend_from_slice(f);
            self.left.resize(self.left.len() + (self.to.channels - made_channels) * 4, 0);
        }
        self.finish.write_bytes(&self.left, Encoding::Float, out);
        self.left.clear();
    }

    fn note_place(&mut self) {
        // Held till the next input: it is not in the output yet.
        if !self.left.is_empty() {
            return;
        }
        let judged = self.silence.as_ref().map_or(0, SilenceSkipper::held_frames) as u64;
        let (speed, held) = match self.speed.as_ref().map(SpeedPitch::pause) {
            Some((at, held)) if held > 0 || !at.idle() => (Some(at), held as u64),
            // Back at 1x: what comes after passes one for one, what came before did not.
            Some(_) => {
                self.straight = 0;
                (None, 0)
            }
            None => (None, 0),
        };
        // What speed holds came through silence skipping as it was given: it does so again.
        if self.silence.is_none() || self.straight >= held && !self.silence.as_ref().is_some_and(SilenceSkipper::shortening) {
            let straight = if speed.is_some() { 0 } else { self.straight };
            self.place = Place { input: self.taken - judged - held, made: self.made, straight, speed };
        }
    }

    /// The speed and pitch asked for, once the frame wanted is reached.
    fn turn(&mut self) {
        if self.frame < self.wanted {
            return;
        }
        let Some((speed, pitch)) = self.turns.take() else { return };
        if self.speed.is_none() && speed_active(speed, pitch) {
            self.speed = Some(SpeedPitch::new(self.from.rate, self.from.channels));
        }
        // At 1x it stays in, passing on what it holds and all after it as it is.
        if let Some(s) = &mut self.speed {
            s.set(speed, pitch);
        }
        self.note_place();
        self.turned = Some(self.place);
    }

    /// The end of the input: appends what the limiter, silence skipping, speed and the rate conversion hold.
    pub fn end(&mut self, out: &mut Vec<u8>) {
        let (mut a, mut b) = (std::mem::take(&mut self.a), std::mem::take(&mut self.b));
        a.clear();
        let held = if self.eq.is_identity() { 0 } else { self.eq.delay_frames() };
        if held > 0 {
            let silence = vec![0u8; held * self.from.frame_bytes()];
            self.sound(&silence, 1.0, &mut a, &mut b);
        }
        self.timing(&mut a, &mut b, true);
        if let Some(rs) = &self.resampler {
            a.resize(a.len() + rs.latency_frames() * self.from.channels * 4, 0);
        }
        self.output(&a, Encoding::Float, &mut b, out);
        (self.a, self.b) = (a, b);
        // What was held is out with silence behind it: music after this is behind by as much.
        self.straight = 0;
        self.note_place();
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a.max(1) } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests;
