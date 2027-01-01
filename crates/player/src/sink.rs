//! media3's AudioSink with nori's sound chain ([`Chain`]) over a [`Track`]. The input the chain was given is
//! kept while the track may still play what came of it ([`Kept`]), so a sound change is made from the first
//! frame the track can still replace: a new chain with the new settings goes on from the last place the old
//! one was at before there. Nothing is decoded again and no position is guessed.

use std::collections::VecDeque;
use std::ops::Range;

use crate::automix::resample::Tables;
use crate::chain::{Kept, Mark};
use crate::dsp::{Band, Effects, Equalizer};
use crate::engine::Downstream;
use crate::pcm::{Depth, Encoding, Format, Output};
use crate::policy::sound_on;
use crate::render::{Chain, Place};
use crate::speed::speed_active;
use crate::stage::{no_facts, Around, SongFacts, StageSpec};
use std::sync::Arc;

/// A buffer this far from its expected timestamp resyncs the clock (media3).
const PTS_TOLERANCE_US: i64 = 200_000;
const LIMITER_RELEASE_MS: f64 = 120.0;
const LIMITER_LOOKAHEAD_MS: f64 = 5.0;
/// Pace changes tracked in flight (a post-mix ramp changes pace every buffer).
const PACES: usize = 512;
/// Input kept before the oldest place still needed: what a chain made again warms up on.
const WARM_UP_US: i64 = 1_000_000;
/// With no more than this ahead of the ear a change goes into the chain as it is, instead of making what is
/// ahead again: a slider being dragged over a short buffer.
const SHORT_AHEAD_US: i64 = 150_000;
/// Kept input reaches this far behind what has played, so a track that replaces from a little before
/// its play head (one that drops what its device holds) finds a kept state there.
const KEPT_BEHIND_US: i64 = 500_000;
/// The most input frames one buffer brings, as decoders make them (a FLAC block, the largest its subset
/// allows): kept beyond what the track reaches back to, with the room a ring leaves unused where it wraps.
const BUFFER_FRAMES_MOST: u64 = 16_384;

/// How long a splice blends what the track held into what replaces it, µs.
pub const BLEND_US: i64 = 5_000;

/// Frame `k` of an `n`-frame blend from `old` into `new`.
pub fn blended(old: f32, new: f32, k: usize, n: usize) -> f32 {
    old + (new - old) * (k + 1) as f32 / (n + 1) as f32
}

/// Sound settings for the equalizer and effects.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    /// Parametric bands; empty is off.
    pub bands: Vec<Band>,
    /// Graphic equalizer sliders (dB, one per band of a `graphic::LAYOUTS` layout), used instead of
    /// `bands`; empty is off.
    pub graphic: Vec<f64>,
    pub effects: Effects,
    pub preamp_db: f64,
    pub crossfeed_db: f64,
    pub balance: f64,
    pub mono: bool,
    pub limiter: bool,
    pub threshold_db: f64,
}

impl Default for Sound {
    fn default() -> Self {
        Sound {
            bands: Vec::new(),
            graphic: Vec::new(),
            effects: Effects::default(),
            preamp_db: 0.0,
            crossfeed_db: 0.0,
            balance: 0.0,
            mono: false,
            limiter: false,
            threshold_db: -1.0,
        }
    }
}

impl Sound {
    /// Whether anything here touches the samples.
    pub fn on(&self) -> bool {
        let eq = !self.bands.is_empty() || !self.graphic.is_empty() || self.preamp_db != 0.0;
        sound_on(eq, self.crossfeed_db as f32, self.balance as f32, self.mono, self.limiter, self.effects.on())
    }

    /// Configures `eq`. Anything that boosts the level also enables the limiter.
    pub fn apply(&self, eq: &mut Equalizer) {
        if self.graphic.is_empty() {
            eq.configure(&self.bands, self.preamp_db, self.crossfeed_db);
        } else {
            eq.configure_graphic(&self.graphic, self.preamp_db, self.crossfeed_db);
        }
        eq.configure_effects(&self.effects);
        let lookahead = if self.limiter || self.effects.guard() { LIMITER_LOOKAHEAD_MS } else { 0.0 };
        eq.configure_output(self.balance, self.mono, self.threshold_db, LIMITER_RELEASE_MS, lookahead);
    }
}

/// What the chain does to the samples.
#[derive(Debug, Clone, PartialEq)]
pub struct ChainSettings {
    pub sound: Sound,
    pub speed: f32,
    pub pitch: f32,
    pub skip_silence: bool,
    /// The equalizer is in the chain even while flat (all but bit-perfect output).
    pub keep_eq: bool,
    /// Plugins' master-slot stages after the equalizer, in order.
    pub stages: Vec<StageSpec>,
    /// The volume and route the stages read.
    pub around: Around,
}

impl Default for ChainSettings {
    fn default() -> Self {
        ChainSettings { sound: Sound::default(), speed: 1.0, pitch: 1.0, skip_silence: false, keep_eq: false, stages: Vec::new(), around: Around::default() }
    }
}

impl ChainSettings {
    /// With stages the equalizer stays in too: it applies the song's gain.
    fn eq_in(&self) -> bool {
        self.keep_eq || self.sound.on() || !self.stages.is_empty()
    }
}

/// Why music is made again from the first frame a track can still replace ([`Track::freeze`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remake {
    /// The sound changed: heard at once, a device holding seconds drops them.
    Sound,
    /// The same music made again (a follower's slip): a device holding seconds plays them first.
    Same,
    /// The ending changed: another song follows, or another mix.
    Ending,
}

/// The device buffer the sink writes into (an AudioTrack, a desktop ring, a simulated track). Data has
/// the sink's rate and channels, as float where the chain changed it; the track converts if its device needs
/// another, and is what rounds it. Frames count sink frames
/// written since the last flush.
pub trait Track {
    /// The sink's format from now on.
    fn open(&mut self, format: Format);
    /// Bytes of the sink's format written and not played yet.
    fn queued_bytes(&self) -> usize;
    /// Takes `data`, its samples in `encoding` (the sink never exceeds the room), covering `media` song frames (speed and silence
    /// skipping make them differ). Returns the bytes taken: all of it, unless the device held less than it
    /// said; whole frames, their share of `media` with them.
    fn write(&mut self, data: &[u8], encoding: Encoding, media: f64) -> usize;
    /// Song frames played since the last flush.
    fn played_media(&mut self) -> f64;
    /// Frames played since the last flush.
    fn played(&mut self) -> u64;
    /// The first frame that can still be replaced for `why`; the device takes nothing past it until the
    /// next [`Track::cut`].
    fn freeze(&mut self, why: Remake) -> u64;
    /// The first frame the device was not given yet, for a track that cannot take back part of what it was
    /// given: music cut anywhere before it is made again from the frozen frame. None where any frame past
    /// the frozen one can be cut.
    fn given(&self) -> Option<u64> {
        None
    }
    /// Drops what was written from frame `at` (at least the frozen frame) on; returns the song frames
    /// written before it. What is written next replaces it: blended in over [`BLEND_US`] where the
    /// device plays on from what was dropped.
    fn cut(&mut self, at: u64) -> f64;
    /// Nothing written is left to play.
    fn is_empty(&self) -> bool;
    /// Drops everything written; the playhead restarts at 0.
    fn flush(&mut self);
    fn play(&mut self);
    fn pause(&mut self);
    /// Bits per sample of the next configured stream's file (0 unknown).
    fn source_bits(&mut self, _bits: u32) {}
    /// What is written is the last of the music (the queue's end), or no longer: running dry then is
    /// the end, not a gap.
    fn ends(&mut self, _ended: bool) {}
    /// Whether the track must reopen for `format` (and the last bits), after everything written has
    /// played: for tracks that play each song in its own format (bit-perfect).
    fn must_reopen(&mut self, _format: Format) -> bool {
        false
    }
    /// Whether the track may open for the next format ([`Track::must_reopen`]): everything written has
    /// played, or (a device that takes the new format in its stream) was handed to it.
    fn ready_to_reopen(&self) -> bool {
        self.is_empty()
    }
    /// What the device holds at most beyond the track, µs: a sound change made again reaches back that
    /// far.
    fn depth_us(&self) -> i64 {
        0
    }
    /// How far ahead the open track is filled, µs, where the device decides that.
    fn ahead_us(&self) -> Option<i64> {
        None
    }
    /// Whether the track is told where each song starts ([`Track::song_starts`]).
    fn marks_songs(&self) -> bool {
        false
    }
    /// Song `id`'s first frame is the next written, `at_ms` into it.
    fn song_starts(&mut self, _id: &crate::key::ItemKey, _at_ms: i64) {}
}

/// The end of the queue through the chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// Not reached.
    Open,
    /// Reached, and the chain is drained once the kept input has all been run (again, after a splice).
    Due,
    /// The chain has drained, but its final frames may still be waiting for room.
    Writing,
    Drained,
}

/// The song time of the track's first frame, as the buffers' timestamps set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// The next buffer sets it (a new track, or a flush).
    Unknown,
    /// A buffer more than [`PTS_TOLERANCE_US`] off moves it.
    At(i64),
    /// A discontinuity was announced: the next buffer moves it to its own time.
    Moved(i64),
}

/// media3's AudioSink with nori's processors, over a [`Track`]. Its clock is media3's: the first
/// buffer's timestamp after a flush, shifted when a buffer arrives more than [`PTS_TOLERANCE_US`] off
/// (or after a discontinuity), plus the song time the track has played. The transition engine relies
/// on this: a mix is stamped in the next song's time and the clock jumps when it is offered.
///
/// Allocation-free once its buffers have grown.
pub struct Sink<T: Track> {
    pub format: Option<Format>,
    /// Outputs opened.
    pub opens: u32,
    /// Format changes after the first open.
    pub rebuilds: usize,
    /// Buffer depth.
    pub capacity_us: i64,
    settings: ChainSettings,
    chain: Option<Chain>,
    tables: Tables,
    /// What the chain made last.
    out: Vec<u8>,
    /// The chain applies the songs' gain ([`Downstream::applies_gain`]). Once in it stays until the next flush.
    eq_in: bool,
    kept: Kept,
    /// The input frame the chain is given next: behind the kept input's end after a splice, until
    /// [`Sink::fill`] has run the rest again.
    run: u64,
    /// Input before this only warms the chain up; its song time is in `run_media` already.
    counts_from: u64,
    /// Song frames of the input up to there and to `run`.
    run_media: f64,
    /// Output frames made since the flush (written or pending).
    made: u64,
    end: End,
    start: Start,
    /// Song frames submitted since the clock's reference ([`Downstream::media_pace`] weighted).
    submitted_frames: f64,
    /// Current song frames per frame.
    pace: f64,
    /// The gain the chain applies to what is offered ([`Downstream::song_gain`]).
    gain: f32,
    /// What the stages read of the song offered ([`Downstream::song_facts`]).
    song: Arc<SongFacts>,
    /// The song the track was last told starts ([`Track::song_starts`]).
    told: Arc<SongFacts>,
    /// (submitted song frame, pace) where each pace began, for [`Sink::pace_heard`].
    paces: VecDeque<(f64, f64)>,
    /// Buffers more than [`PTS_TOLERANCE_US`] off (each a stutter on a phone).
    pub timestamp_jumps: usize,
    /// Bytes left of a partly taken buffer, whose rest must be offered next (media3 throws otherwise).
    /// The rest may come from other memory (the transition engine copies what was not taken).
    owed: Option<usize>,
    /// Format to reopen the track with once it has drained.
    reopen: Option<Format>,
    /// Audio the chain made waiting for room (from `pending_pos`), its song time, and song time not yet
    /// attached to output.
    pending: Vec<u8>,
    pending_pos: usize,
    pending_media: f64,
    carry: f64,
    /// Largest limiter reduction seen, dB.
    pub gain_reduction_db: f32,
    pub track: T,
}

impl<T: Track> Sink<T> {
    pub fn new(capacity_us: i64, settings: ChainSettings, track: T) -> Sink<T> {
        Sink {
            format: None,
            opens: 0,
            rebuilds: 0,
            capacity_us,
            settings,
            chain: None,
            tables: Tables::default(),
            out: Vec::new(),
            eq_in: false,
            kept: Kept::default(),
            run: 0,
            counts_from: 0,
            run_media: 0.0,
            made: 0,
            end: End::Open,
            start: Start::Unknown,
            submitted_frames: 0.0,
            pace: 1.0,
            gain: 1.0,
            song: no_facts(),
            told: no_facts(),
            paces: VecDeque::with_capacity(PACES),
            timestamp_jumps: 0,
            owed: None,
            reopen: None,
            pending: Vec::new(),
            pending_pos: 0,
            pending_media: 0.0,
            carry: 0.0,
            gain_reduction_db: 0.0,
            track,
        }
    }

    /// Back to no format over the same track: the next configure opens it and builds the chain.
    pub fn reset(&mut self) {
        self.format = None;
        self.opens = 0;
        self.rebuilds = 0;
        self.chain = None;
        self.flush();
        // Seconds of input, megabytes at a high rate; the next format makes its own room.
        self.kept = Kept::default();
        self.timestamp_jumps = 0;
        self.gain_reduction_db = 0.0;
    }

    /// The output frame heard now and the output's rate.
    pub fn ear(&mut self) -> Option<(u64, u32)> {
        Some((self.track.played(), self.format?.rate))
    }

    pub fn settings(&self) -> &ChainSettings {
        &self.settings
    }

    /// Song frames per frame at the playhead ([`Downstream::media_pace`]).
    pub fn pace_heard(&mut self) -> f64 {
        if self.paces.len() < 2 {
            return self.paces.front().map_or(1.0, |p| p.1);
        }
        let played = self.track.played_media();
        while self.paces.len() >= 2 && self.paces[1].0 <= played {
            self.paces.pop_front();
        }
        self.paces[0].1
    }

    fn note_pace(&mut self) {
        if self.paces.back().is_some_and(|p| p.1 == self.pace) {
            return;
        }
        if self.paces.len() == PACES {
            self.paces.pop_front();
        }
        self.paces.push_back((self.submitted_frames, self.pace));
    }

    pub fn queued_us(&self) -> i64 {
        self.format.map_or(0, |f| f.us(self.track.queued_bytes()))
    }

    fn open_track(&mut self, f: Format) {
        self.track.open(f);
        self.capacity_us = self.track.ahead_us().unwrap_or(self.capacity_us);
    }

    /// A chain for the format and settings, from the next input on.
    fn build_chain(&mut self) {
        self.eq_in = self.settings.eq_in();
        self.start_chain(&Place::at(self.run, self.made), self.made, self.run);
    }

    /// A chain with the settings now that goes on from `place` and is heard from output frame `at` on, the
    /// input kept from frame `kept_from`.
    fn start_chain(&mut self, place: &Place, at: u64, kept_from: u64) {
        let Some(f) = self.format else {
            self.chain = None;
            return;
        };
        let stages = self.chain.take().map(Chain::into_stages).unwrap_or_default();
        let to = Output { rate: f.rate, channels: f.channels, depth: Depth::Float };
        self.chain = Chain::with_stages(f, to, &self.settings, &self.song, place, at, kept_from, &mut self.tables, stages);
        self.run = self.chain.as_ref().map_or(place.input(), Chain::next_input);
        self.counts_from = place.input();
    }

    /// Whether the chain applies the songs' gain.
    pub fn chain_in(&self) -> bool {
        self.eq_in && self.chain.is_some()
    }

    /// Limiter reduction on the last buffer, dB.
    pub fn meter_db(&self) -> f32 {
        self.chain.as_ref().map_or(0.0, Chain::meter_db)
    }

    /// The compressor's largest gain reduction in the last buffer, dB; 0 without one.
    pub fn compression_db(&self) -> f32 {
        self.chain.as_ref().map_or(0.0, Chain::compression_db)
    }

    /// New settings, heard from the first frame the track can still replace. Returns where they start:
    /// input frame and output frame since the flush.
    pub fn change(&mut self, to: ChainSettings) -> Option<(u64, u64)> {
        if to == self.settings {
            return None;
        }
        self.eq_in |= to.eq_in();
        self.settings = to;
        let f = self.format?;
        // Faster, more input is kept: room for it now, not on the buffer path.
        self.kept.make_room(self.kept_frames(f));
        if !self.kept.has_marks() {
            self.start_chain(&Place::at(self.run, self.made), self.made, self.run);
            return None;
        }
        if self.short_ahead(f) {
            if let Some(chain) = &mut self.chain {
                chain.change(&self.settings, &self.song);
                let place = chain.place();
                self.mark_at(place);
                return Some((self.run, self.made));
            }
        }
        self.splice(Remake::Sound)
    }

    /// Whether so little is ahead of the ear that a change may come after it, and nothing is left to run.
    fn short_ahead(&mut self, f: Format) -> bool {
        let ahead = self.made.saturating_sub(self.track.played()) as i64 * 1_000_000 / f.rate.max(1) as i64;
        ahead <= SHORT_AHEAD_US && self.end == End::Open && !self.pending() && self.chain.as_ref().is_some_and(Chain::heard)
    }

    /// Makes the output again, the same, from the first frame the track can still replace: what the
    /// track does to it from there on changed. Returns where it starts, as [`Sink::change`].
    pub fn remake(&mut self) -> Option<(u64, u64)> {
        self.splice(Remake::Same)
    }

    /// Makes the output again from the ear, as soon as the track can: it lost what it was given, or holds it
    /// otherwise than it should.
    pub fn again(&mut self) -> Option<(u64, u64)> {
        self.splice(Remake::Sound)
    }

    /// Scales the gain of the input kept in each timeline range by its ratio (ReplayGain changed), heard from
    /// the first frame the track can still replace.
    pub fn rescale(&mut self, ranges: &[(Range<i64>, f32)]) -> Option<(u64, u64)> {
        for (pts, ratio) in ranges {
            self.kept.rescale(pts.clone(), *ratio);
        }
        self.splice(Remake::Sound)
    }

    /// The song `was` tells of is told of by `now` from the first frame the track can still replace
    /// (its prepared data came). Returns where it starts, as [`Sink::change`].
    pub fn retell(&mut self, was: &Arc<SongFacts>, now: &Arc<SongFacts>) -> Option<(u64, u64)> {
        if Arc::ptr_eq(&self.song, was) {
            self.song = now.clone();
        }
        // The same song told again: the track is not told it starts there.
        if Arc::ptr_eq(&self.told, was) {
            self.told = now.clone();
        }
        self.kept.retell(was, now);
        self.splice(Remake::Sound)
    }

    /// Makes the output again from the first frame the track can replace, with the settings now;
    /// [`Sink::fill`] runs the kept input for it.
    fn splice(&mut self, why: Remake) -> Option<(u64, u64)> {
        let written = self.written()?;
        // Nothing kept of this stream yet (its first buffer is still to come): nothing to make again,
        // and the track is left as it is.
        if !self.kept.has_marks() {
            return None;
        }
        let from = self.track.freeze(why).min(written);
        self.restart(from, written)
    }

    /// The track drops what it holds from output frame `at` on, and a new chain with the settings now makes
    /// it again, going on from the last place kept before there. Returns the input frame heard at `at`, and `at`.
    fn restart(&mut self, at: u64, written: u64) -> Option<(u64, u64)> {
        let m = self.kept.mark_where(|m| m.place.made() <= at)?;
        // The kept input starts later than that only if the track reaches back further than it said.
        let at = at.max(m.place.made());
        self.kept.forget_after(at);
        if matches!(self.end, End::Writing | End::Drained) {
            self.track.ends(false);
            self.end = End::Due;
        }
        let written_media = self.track.cut(at.min(written));
        self.pending.clear();
        self.pending_pos = 0;
        self.pending_media = 0.0;
        self.carry = m.media - written_media;
        // The track forgets the starts it was told from there on: told again as the input is run again.
        if let Some((piece, _)) = self.kept.piece(m.place.input().saturating_sub(1)).or_else(|| self.kept.piece(m.place.input())) {
            self.told = piece.song;
        }
        self.start_chain(&m.place, at, self.kept.first().min(m.place.input()));
        self.run_media = m.media;
        self.made = at;
        Some((m.place.input() + ((at - m.place.made()) as f64 * m.place.speed()).round() as u64, at))
    }

    /// Drops the output from the input at timeline position `pts` on, if it is kept, unstretched, and
    /// the track can still replace it; the chain is left there and the input after it forgotten, for
    /// other input to follow.
    pub fn cut_at(&mut self, pts: i64) -> bool {
        let (Some(f), Some(written)) = (self.format, self.written()) else { return false };
        let Some(at) = self.kept.frame_at(pts, f.rate) else { return false };
        let Some(m) = self.kept.mark_where(|m| m.place.input() <= at) else { return false };
        // The output frame it is heard at.
        let heard = m.place.made() + (at.saturating_sub(m.place.input()) as f64 / m.place.speed()).round() as u64;
        // In input still to be run (after a splice) nothing was made of it yet.
        let mut again = None;
        if at < self.run || heard < self.made {
            if m.place.input() > at {
                return false;
            }
            // No further than what was written: input before the cut not written yet is run by `fill`.
            let to = heard.min(written);
            let given = self.track.given();
            // Not with the device yet: nothing there is replaced.
            let from = if given.is_some_and(|g| to >= g) { to } else { self.track.freeze(Remake::Ending).min(written) };
            if to < from {
                // Already played, or about to be.
                self.track.cut(written);
                return false;
            }
            // A device given it whole makes it again from the first frame it can replace, the same up to the cut.
            again = Some(if given.is_some() { from } else { to });
        }
        self.submitted_frames -= self.kept.media_from(at);
        while self.paces.back().is_some_and(|p| p.0 > self.submitted_frames) {
            self.paces.pop_back();
        }
        self.kept.forget_from(at);
        if let Some(from) = again {
            self.restart(from, written);
        }
        // The offer partly taken is dropped with the input after the cut, and the clock is as `pts` is
        // stamped there (a mix dropped here had moved it to the next song's time).
        self.owed = None;
        self.start = Start::At(pts - (self.submitted_frames * 1_000_000.0 / f.rate as f64) as i64);
        self.open_end();
        true
    }

    /// Output frames given to the track since the flush.
    fn written(&self) -> Option<u64> {
        let fb = self.format?.channels * Encoding::Float.width();
        Some(self.made - ((self.pending.len() - self.pending_pos) / fb) as u64)
    }

    /// Runs kept input through the chain that has not been run since the last splice, writing as
    /// the track takes it. True once everything is written.
    pub fn fill(&mut self) -> bool {
        let Some(f) = self.format else { return true };
        loop {
            if !self.write_pending() {
                return false;
            }
            let Some((piece, end)) = self.kept.piece(self.run) else {
                if self.end == End::Due {
                    self.end = End::Writing;
                    self.drain();
                    continue;
                }
                if self.end == End::Writing {
                    // A device can stop on the first short pull after this signal.
                    self.end = End::Drained;
                    self.track.ends(true);
                }
                return true;
            };
            self.mark();
            let Some(chain) = &mut self.chain else { return true };
            let media = end.saturating_sub(self.run.max(self.counts_from)) as f64 * piece.pace;
            let (skipped, heard) = (chain.skipped_frames(), chain.heard());
            self.out.clear();
            chain.run(self.kept.frames(self.run, end), piece.gain, &piece.song, &mut self.out);
            self.carry += media;
            self.run_media += media;
            self.run = end;
            // What a stage holds back (speed's input, silence it is still judging) is song time not
            // heard yet: the output carries its own frames at the speed, and the silence dropped.
            let speed = if speed_active(self.settings.speed, self.settings.pitch) { self.settings.speed as f64 } else { 1.0 };
            let made = (self.out.len() / (f.channels * Encoding::Float.width())) as f64 * speed + (chain.skipped_frames() - skipped) as f64;
            // Places of the settings before are not gone on from past where these began.
            let began = chain.turned().or((!heard && chain.heard()).then(|| chain.place()));
            if let Some(place) = began {
                self.mark_at(place);
            }
            if heard {
                self.tell_song(&piece.song);
            } else {
                // It began before the first frame made again: the track knows.
                self.told = piece.song;
            }
            self.made_output(Some(made * piece.pace));
        }
    }

    /// Tells the track `song` starts at the next frame written, if it is another than the last told.
    fn tell_song(&mut self, song: &Arc<SongFacts>) {
        if Arc::ptr_eq(&self.told, song) || !self.track.marks_songs() {
            return;
        }
        self.told = song.clone();
        if let Some(id) = &song.id {
            self.track.song_starts(id, song.from_ms);
        }
    }

    /// Keeps the chain's place before the next input, now and then, and lets go of what has played.
    fn mark(&mut self) {
        let (Some(f), Some(place)) = (self.format, self.chain.as_ref().map(Chain::place)) else { return };
        if self.kept.wants_mark(place.input()) {
            self.mark_at(place);
            let frames = |us: i64| (f.rate as i64 * us / 1_000_000) as u64;
            self.kept.trim(self.track.played().saturating_sub(frames(KEPT_BEHIND_US)), frames(WARM_UP_US));
        }
    }

    /// Keeps `place`, at or before the input run.
    fn mark_at(&mut self, place: Place) {
        let media = self.run_media - self.kept.media_between(place.input(), self.run);
        self.kept.mark(Mark { place, media });
    }

    /// Counts the chain's last output and writes it with the song time carried (at most `up_to` of it, the
    /// rest left for later output): straight from the chain as far as the track has room, the rest queued.
    fn made_output(&mut self, up_to: Option<f64>) {
        let fb = self.format.map_or(1, |f| f.channels * Encoding::Float.width());
        let later = up_to.map_or(0.0, |u| (self.carry - u).max(0.0));
        self.carry -= later;
        let out = std::mem::take(&mut self.out);
        self.made += (out.len() / fb) as u64;
        let mut from = 0;
        if !self.pending_left() && !out.is_empty() {
            from = (self.room_frames() * fb).min(out.len());
            if from > 0 {
                let media = self.carry * from as f64 / out.len() as f64;
                let taken = self.track.write(&out[..from], Encoding::Float, media);
                self.carry -= media * taken as f64 / from as f64;
                from = taken;
            }
        }
        if from < out.len() {
            self.push_pending(&out[from..]);
        }
        self.out = out;
        self.gain_reduction_db = self.gain_reduction_db.max(self.meter_db());
        self.carry += later;
    }

    fn pending_left(&self) -> bool {
        self.pending_pos < self.pending.len()
    }

    fn push_pending(&mut self, data: &[u8]) {
        let media = std::mem::take(&mut self.carry);
        if self.pending_left() {
            self.pending.drain(..self.pending_pos);
            self.pending_pos = 0;
            self.pending.extend_from_slice(data);
            self.pending_media += media;
        } else {
            self.pending.clear();
            self.pending_pos = 0;
            self.pending.extend_from_slice(data);
            self.pending_media = media;
        }
    }

    /// Frames the track has room for.
    fn room_frames(&self) -> usize {
        let Some(f) = self.format else { return 0 };
        f.bytes(self.capacity_us).saturating_sub(self.track.queued_bytes()) / f.frame_bytes()
    }

    /// Writes pending audio as far as there is room; true when none is left.
    fn write_pending(&mut self) -> bool {
        if !self.pending_left() {
            return true;
        }
        let room = self.room_frames() * self.format.map_or(0, |f| f.channels * Encoding::Float.width());
        let left = self.pending.len() - self.pending_pos;
        let n = room.min(left);
        if n > 0 {
            let media = self.pending_media * n as f64 / left as f64;
            let taken = self.track.write(&self.pending[self.pending_pos..self.pending_pos + n], Encoding::Float, media);
            self.pending_media -= media * taken as f64 / n as f64;
            self.pending_pos += taken;
        }
        let done = !self.pending_left();
        if done {
            self.pending.clear();
            self.pending_pos = 0;
        }
        done
    }

    pub fn play(&mut self) {
        self.track.play();
    }

    pub fn pause(&mut self) {
        self.track.pause();
    }

    /// Drops everything queued, processed and kept; the clock restarts at the next buffer.
    pub fn flush(&mut self) {
        // A reopen waiting for the old format to play out stays: there is nothing left to play, so the next
        // buffer reopens at once (the transition engine already counts the output as in that format).
        self.track.flush();
        self.pending.clear();
        self.pending_pos = 0;
        self.pending_media = 0.0;
        self.carry = 0.0;
        self.owed = None;
        self.start = Start::Unknown;
        self.submitted_frames = 0.0;
        self.paces.clear();
        self.restart_counts();
        self.build_chain();
    }

    /// Input frames kept at `f`: what the track and its device hold and what they may reach back to, from
    /// what warms a chain up to the mark before it to the end of a buffer being run.
    fn kept_frames(&self, f: Format) -> u64 {
        let reach = (f.rate as i64 * (self.capacity_us + self.track.depth_us() + KEPT_BEHIND_US + WARM_UP_US) / 1_000_000) as u64;
        // Played faster, the same sound is made of more input.
        let reach = (reach as f64 * f64::from(self.settings.speed).max(1.0)) as u64;
        reach + crate::chain::MARK_FRAMES + 2 * BUFFER_FRAMES_MOST
    }

    /// The track counts from zero again.
    fn restart_counts(&mut self) {
        self.told = no_facts();
        let (frame_bytes, frames) = self.format.map_or((1, 0), |f| (f.frame_bytes(), self.kept_frames(f)));
        self.kept.restart(0, frame_bytes, frames);
        self.run = 0;
        self.run_media = 0.0;
        self.made = 0;
        self.open_end();
    }

    /// End of the queue: drains the chain once the kept input has all been run.
    pub fn end_of_stream(&mut self) {
        self.end = End::Due;
        self.fill();
    }

    /// The music goes on past the end it was told.
    fn open_end(&mut self) {
        if self.end != End::Open {
            self.end = End::Open;
            self.track.ends(false);
        }
    }

    /// The limiter's look-ahead pushed out with silence, then what silence skipping and speed hold.
    fn drain(&mut self) {
        let Some(chain) = &mut self.chain else { return };
        self.out.clear();
        chain.end(&mut self.out);
        let place = chain.place();
        self.mark_at(place);
        self.made_output(None);
    }

    /// Output is waiting for room in the track, or kept input to be run again.
    pub fn pending(&self) -> bool {
        self.pending_left() || self.run < self.kept.end() || self.end == End::Due
    }

    /// The source ended: running dry is the end, not a gap.
    pub fn source_ended(&self) -> bool {
        self.end != End::Open
    }

    /// Everything written has played.
    pub fn drained(&self) -> bool {
        self.track.is_empty() && !self.pending()
    }

    /// Waiting for the track to drain before reopening for the next stream.
    pub fn reopening(&self) -> bool {
        self.reopen.is_some()
    }

    /// Reopens the track for a waiting stream once the previous one has played out (the clock restarts,
    /// as with a new AudioTrack). False while it still plays.
    fn reopened(&mut self) -> bool {
        let Some(f) = self.reopen else { return true };
        self.fill();
        if !(self.track.ready_to_reopen() && !self.pending()) {
            return false;
        }
        self.reopen = None;
        self.rebuilds += 1;
        self.format = Some(f);
        self.open_track(f);
        self.start = Start::Unknown;
        self.submitted_frames = 0.0;
        self.paces.clear();
        self.restart_counts();
        self.build_chain();
        true
    }
}

impl<T: Track> Downstream for Sink<T> {
    fn configure(&mut self, f: Format) {
        self.opens += 1;
        // The stream announced last is the one that plays: a reopen waiting for another is dropped.
        self.reopen = None;
        // Input of the last format still to be run again (after a sound change) is run first.
        if self.format.is_some() && (self.run < self.kept.end() || self.track.must_reopen(f)) {
            self.reopen = Some(f);
            return;
        }
        if self.format != Some(f) {
            if self.format.is_some() {
                self.rebuilds += 1;
            }
            self.format = Some(f);
            self.open_track(f);
            // Frames of another format are not run again: the kept input starts here.
            self.kept.restart(self.run, f.frame_bytes(), self.kept_frames(f));
            self.build_chain();
        }
    }

    fn handle_buffer(&mut self, data: &[u8], from: usize, pts_us: i64) -> (bool, usize) {
        if !self.reopened() {
            return (false, 0);
        }
        // A song added after the queue's end was read.
        self.open_end();
        let f = self.format.expect("configured before the first buffer");
        let fb = f.frame_bytes();
        let key = data.len() - from;
        let continuing = self.owed.take();
        if let Some(owed) = continuing {
            assert_eq!(owed, key, "offered another buffer while one was only partly taken (media3 throws here)");
        }
        if continuing.is_none() {
            self.start = match self.start {
                Start::Unknown => Start::At(pts_us.max(0)),
                Start::At(s) | Start::Moved(s) => {
                    let expected = s + (self.submitted_frames * 1_000_000.0 / f.rate as f64) as i64;
                    let moved = matches!(self.start, Start::Moved(_));
                    let jumped = !moved && (expected - pts_us).abs() > PTS_TOLERANCE_US;
                    self.timestamp_jumps += jumped as usize;
                    Start::At(if moved || jumped { s + pts_us - expected } else { s })
                }
            };
        }
        if !self.fill() {
            self.owed = Some(key);
            return (false, 0);
        }
        let input = &data[from..];
        // Timeline position of the input's first frame.
        let pts = pts_us + ((from / fb) as f64 * self.pace * 1_000_000.0 / f.rate as f64) as i64;
        if self.chain.as_ref().is_some_and(|c| !c.passes(self.gain)) {
            self.note_pace();
            self.submitted_frames += (input.len() / fb) as f64 * self.pace;
            self.kept.keep(input, self.pace, pts, self.gain, &self.song);
            self.fill();
            return (true, input.len());
        }
        let mut n = (self.room_frames() * fb).min(input.len()) / fb * fb;
        if n > 0 {
            self.note_pace();
            let media = (n / fb) as f64 * self.pace;
            self.mark();
            let song = self.song.clone();
            self.tell_song(&song);
            let taken = self.track.write(&input[..n], f.encoding, media);
            let media = media * taken as f64 / n as f64;
            n = taken;
            if n > 0 {
                self.kept.keep(&input[..n], self.pace, pts, 1.0, &self.song);
            }
            self.submitted_frames += media;
            self.run += (n / fb) as u64;
            self.run_media += media;
            self.made += (n / fb) as u64;
            if let Some(chain) = &mut self.chain {
                chain.passed((n / fb) as u64);
            }
        }
        if n < input.len() {
            self.owed = Some(key - n);
            return (false, n);
        }
        (true, n)
    }

    fn handle_discontinuity(&mut self) {
        if let Start::At(s) = self.start {
            self.start = Start::Moved(s);
        }
    }

    fn media_pace(&mut self, pace: f64) {
        self.pace = if pace.is_finite() && pace > 0.0 { pace } else { 1.0 };
    }

    /// The chain applies it unless the output is to be bit-perfect; a waiting reopen builds the chain again.
    fn applies_gain(&self) -> bool {
        self.reopen.is_none() && self.chain_in()
    }

    fn song_gain(&mut self, gain: f32) {
        self.gain = gain;
    }

    fn song_facts(&mut self, song: &Arc<SongFacts>) {
        if !Arc::ptr_eq(&self.song, song) {
            self.song = song.clone();
        }
    }

    fn position_us(&mut self, _source_ended: bool) -> Option<i64> {
        let (Some(f), Start::At(s) | Start::Moved(s)) = (self.format, self.start) else { return None };
        Some(s + (self.track.played_media() * 1_000_000.0 / f.rate as f64) as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::AudioTrack;

    const F: Format = Format { rate: 1000, channels: 1, encoding: Encoding::Pcm16 };

    fn ramp(from: i16, n: i16) -> Vec<u8> {
        (from..from + n).flat_map(|v| v.to_le_bytes()).collect()
    }

    /// Made again from where the output held music of an earlier change still to be run: the part
    /// before the cut is run and written, the rest dropped.
    #[test]
    fn cut_within_input_still_to_run_again() {
        let mut sink = Sink::new(10_000_000, ChainSettings { keep_eq: true, ..ChainSettings::default() }, AudioTrack::new());
        sink.configure(F);
        let (a, b, c) = (ramp(0, 3000), ramp(3000, 3000), ramp(6000, 3000));
        for (k, buf) in [&a, &b, &c].into_iter().enumerate() {
            assert!(sink.handle_buffer(buf, 0, k as i64 * 3_000_000).0);
        }
        // All of it is to be run again, then all after 4.5 s dropped for other music.
        sink.change(ChainSettings { speed: 2.0, keep_eq: true, ..ChainSettings::default() });
        assert!(sink.cut_at(4_500_000));
        assert!(sink.fill());
        let written = sink.track.queued_bytes() / 2;
        assert!((2_200..=2_300).contains(&written), "4.5 s at twice the speed: {written} frames");
    }

    /// Regression: a flush dropped the wait to reopen for another rate, and that stream then played into
    /// the old format (too slow or too fast). Flushed, the track has nothing left to play out: it reopens.
    #[test]
    fn flush_reopens_for_the_waiting_format() {
        let mut sink = Sink::new(10_000_000, ChainSettings::default(), AudioTrack::new());
        sink.configure(F);
        assert!(sink.handle_buffer(&ramp(0, 3000), 0, 0).0);
        let other = Format { rate: 2000, ..F };
        sink.configure(other);
        assert!(sink.reopening(), "waits for the old rate to play out");
        sink.flush();
        assert!(sink.handle_buffer(&ramp(0, 100), 0, 0).0);
        assert_eq!(sink.format, Some(other), "the track is open at the new rate");
    }

    /// Let go (a long pause, or the song handed to offload), the input kept to run again is given back.
    #[test]
    fn reset_gives_back_the_kept_input() {
        let mut sink = Sink::new(10_000_000, ChainSettings::default(), AudioTrack::new());
        sink.configure(F);
        assert!(sink.handle_buffer(&ramp(0, 3000), 0, 0).0);
        assert!(sink.kept.held() > 0);
        sink.reset();
        assert_eq!(sink.kept.held(), 0);
    }

    /// Regression: the kept input had room for 1x only, so played faster it doubled its memory while playing.
    #[test]
    fn kept_input_has_room_for_the_speed() {
        let format = Format { rate: 48_000, ..F };
        let fast = ChainSettings { speed: 2.0, keep_eq: true, ..ChainSettings::default() };
        for changed_at in [0, 100] {
            let mut sink = Sink::new(10_000_000, ChainSettings { keep_eq: true, ..ChainSettings::default() }, AudioTrack::new());
            sink.configure(format);
            sink.track.play();
            let mut held = 0;
            let mut buffer = 0;
            for turn in 0..400 {
                if turn == changed_at {
                    sink.change(fast.clone());
                    held = sink.kept.held();
                }
                while sink.fill() && sink.handle_buffer(&[0; 4_800 * 2], 0, buffer * 100_000).0 {
                    buffer += 1;
                }
                sink.advance(100_000);
            }
            assert!(buffer > 700, "it played at twice the speed: {buffer} buffers");
            assert_eq!(sink.kept.held(), held, "changed at turn {changed_at}");
        }
    }

    /// A slider dragged over a short buffer: the change goes into the chain as it is, after what is written,
    /// and one that makes music again afterwards goes on from it.
    #[test]
    fn a_change_over_a_short_buffer_drops_nothing() {
        use crate::pipeline::Track;
        let quieter = |db: f64| ChainSettings { sound: Sound { preamp_db: db, ..Sound::default() }, keep_eq: true, ..ChainSettings::default() };
        let mut sink = Sink::new(10_000_000, quieter(0.0), AudioTrack::new());
        sink.configure(F);
        assert!(sink.handle_buffer(&[0, 64].repeat(100), 0, 0).0);
        assert_eq!(sink.change(quieter(-6.0)), Some((100, 100)), "from the next input on");
        assert_eq!(sink.track.queued_bytes(), 200, "what is written stays");
        assert!(sink.handle_buffer(&[0, 64].repeat(900), 0, 100_000).0);
        sink.track.play();
        sink.advance(500_000);
        assert_eq!(sink.change(quieter(-12.0)), Some((500, 500)), "from the ear on");
        assert!(sink.fill());
        sink.advance(500_000);
        let heard = sink.heard_samples();
        assert_eq!(heard.len(), 1000);
        assert!(heard[..100].iter().all(|v| *v == 16_384));
        assert!((heard[499] - 8_212).abs() < 4 && (heard[999] - 4_115).abs() < 4, "{} then {}", heard[499], heard[999]);
    }

    #[test]
    fn second_change_goes_on() {
        use crate::pipeline::Track;
        let mut sink = Sink::new(10_000_000, ChainSettings { keep_eq: true, ..ChainSettings::default() }, AudioTrack::new());
        sink.configure(F);
        for k in 0..3 {
            assert!(sink.handle_buffer(&ramp(k * 3000, 3000), 0, k as i64 * 3_000_000).0);
        }
        sink.track.play();
        sink.advance(2_000_000);
        sink.change(ChainSettings { speed: 2.0, keep_eq: true, ..ChainSettings::default() });
        assert!(sink.fill());
        // 1000 frames of input played in 500: 6000 left at 1x.
        sink.advance(500_000);
        sink.change(ChainSettings { keep_eq: true, ..ChainSettings::default() });
        assert!(sink.fill());
        let total = sink.track.played() + sink.track.queued_bytes() as u64 / 2;
        assert!((8_400..=8_600).contains(&total), "{total} frames made");
    }
}
